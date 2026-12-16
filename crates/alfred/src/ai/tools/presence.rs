//! Presence tools: `presence_status` (who is home and why) and
//! `assign_tracker` (link a device tracker to a person; creates the person
//! when needed). Router-specific discovery lives in the integration's
//! services (`<router>.list_clients` / `track` / `untrack` for xiaomi_miwifi,
//! unifi, fritz and openwrt).

use super::{str_arg, CallOpts, Grant, Toolbox};
use crate::core::{slugify, value_to_list, Context, State};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;

pub fn handles(name: &str) -> bool {
    matches!(name, "presence_status" | "assign_tracker")
}

pub async fn run(t: &Arc<Toolbox>, grant: &Grant, name: &str, args: &Value, ctx: &Context, opts: &CallOpts) -> Result<Value> {
    match name {
        "presence_status" => Ok(status(t, grant, args)),
        "assign_tracker" => assign(t, grant, args, ctx, opts).await,
        other => bail!("unknown tool {other}"),
    }
}

fn tracker_json(s: &State) -> Value {
    let a = &s.attributes;
    json!({
        "entity_id": s.entity_id, "name": s.name(), "state": s.state,
        "source_type": a.get("source_type"), "why": a.get("reason"), "last_seen": a.get("last_seen"),
        "connection": a.get("connection"), "mac": a.get("mac"), "ip": a.get("ip"),
    })
}

/// Plain-language reason for a person's state from its trackers.
pub fn person_why(person: &State, trackers: &[State]) -> String {
    let src = person.attributes.get("source").and_then(Value::as_str);
    let line =
        |s: &State| format!("{} is {}{}", s.name(), s.state, s.attributes.get("reason").and_then(Value::as_str).map(|r| format!(" ({r})")).unwrap_or_default());
    match person.state.as_str() {
        _ if trackers.is_empty() => "no device trackers linked: use assign_tracker".into(),
        "home" => src.and_then(|e| trackers.iter().find(|t| t.entity_id == e)).map(|t| format!("home because {}", line(t))).unwrap_or_else(|| "home".into()),
        "unknown" | "unavailable" => format!("unknown: no tracker has a usable state ({})", trackers.iter().map(line).collect::<Vec<_>>().join("; ")),
        st => format!("{st}: {}", trackers.iter().map(line).collect::<Vec<_>>().join("; ")),
    }
}

fn status(t: &Toolbox, grant: &Grant, args: &Value) -> Value {
    let hub = &t.hub;
    let want = str_arg(args, "person").map(|p| p.trim_start_matches("person.").to_lowercase());
    let mut linked: Vec<String> = vec![];
    let mut persons = vec![];
    for p in hub.states.domain("person") {
        let ids: Vec<String> = p.attributes.get("device_trackers").map(value_to_list).unwrap_or_default();
        linked.extend(ids.iter().cloned());
        if !grant.allows(hub, &p.entity_id)
            || want.as_ref().is_some_and(|w| *w != slugify(&p.name()) && *w != p.entity_id.trim_start_matches("person.") && *w != p.name().to_lowercase())
        {
            continue;
        }
        let trackers: Vec<State> = ids.iter().filter(|i| grant.allows(hub, i)).filter_map(|i| hub.states.get(i)).collect();
        persons.push(json!({
            "entity_id": p.entity_id, "name": p.name(), "state": p.state, "since": p.last_changed.to_rfc3339(),
            "why": person_why(&p, &trackers), "source": p.attributes.get("source"),
            "trackers": trackers.iter().map(tracker_json).collect::<Vec<_>>(),
        }));
    }
    let unassigned: Vec<Value> =
        hub.states.domain("device_tracker").iter().filter(|s| !linked.contains(&s.entity_id) && grant.allows(hub, &s.entity_id)).map(tracker_json).collect();
    let home = hub.states.get("zone.home").filter(|z| grant.allows(hub, &z.entity_id)).map(|z| z.state);
    json!({
        "people_home": home,
        "persons": persons,
        "unassigned_trackers": unassigned,
        "notes": [
            "Heating auto-away and the learning engine use person.* (or device_tracker.*) home/not_home; unknown/unavailable counts as 'maybe home' for heating.",
            "Router trackers stay home for consider_home seconds after a phone drops off Wi-Fi (sleep).",
        ],
    })
}

async fn assign(t: &Arc<Toolbox>, grant: &Grant, args: &Value, ctx: &Context, opts: &CallOpts) -> Result<Value> {
    let tracker = str_arg(args, "tracker").ok_or_else(|| anyhow!("tracker (entity id) required"))?;
    if !(tracker.starts_with("device_tracker.") || tracker.starts_with("binary_sensor.")) {
        bail!("{tracker} is not a device_tracker / binary_sensor");
    }
    if t.hub.states.get(&tracker).is_none() {
        bail!("{tracker} does not exist (track the device first, with the router integration's track service, e.g. unifi.track or fritz.track)");
    }
    let person = str_arg(args, "person").ok_or_else(|| anyhow!("person (name or person.* entity) required"))?;
    let remove = args.get("remove").and_then(Value::as_bool) == Some(true);
    let im = t.ext()?.integrations.clone();
    let key = slugify(person.trim_start_matches("person."));
    let entry = im.entries().into_iter().filter(|e| e.domain == "person").find(|e| {
        let uid = format!("{}:person", e.entry_id);
        let by_registry = t
            .hub
            .registry
            .entities()
            .into_iter()
            .any(|r| r.platform == "person" && r.unique_id.as_deref() == Some(uid.as_str()) && r.entity_id == format!("person.{key}"));
        by_registry || slugify(e.options.get("name").and_then(Value::as_str).unwrap_or(&e.title)) == key
    });
    match entry {
        Some(e) => {
            let mut list: Vec<String> = e.options.get("device_trackers").map(value_to_list).unwrap_or_default();
            let had = list.contains(&tracker);
            if remove {
                list.retain(|x| x != &tracker);
            } else if !had {
                list.push(tracker.clone());
            }
            if had != remove {
                return Ok(json!({ "unchanged": true, "person_entry": e.entry_id, "device_trackers": list }));
            }
            let a = json!({ "entry_id": e.entry_id, "options": { "device_trackers": list.join(", ") } });
            super::config::run(t, grant, "update_integration", &a, ctx, opts).await
        }
        None if remove => bail!("no person \"{person}\""),
        None => {
            let name = person.trim_start_matches("person.").trim().to_owned();
            let a = json!({ "domain": "person", "title": name, "options": { "name": name, "device_trackers": tracker }, "wait_seconds": 5 });
            super::config::run(t, grant, "add_integration", &a, ctx, opts).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn st(id: &str, s: &str, attrs: Value) -> State {
        State {
            entity_id: id.into(),
            state: s.into(),
            attributes: attrs.as_object().cloned().unwrap_or_default(),
            last_changed: Utc::now(),
            last_updated: Utc::now(),
            context: Context::new(),
        }
    }

    #[test]
    fn explains_person_state() {
        let tr = st("device_tracker.anna", "home", json!({"friendly_name": "Anna phone", "reason": "connected now"}));
        let p = st("person.anna", "home", json!({"source": "device_tracker.anna"}));
        assert_eq!(person_why(&p, std::slice::from_ref(&tr)), "home because Anna phone is home (connected now)");
        let gone = st("device_tracker.anna", "not_home", json!({"friendly_name": "Anna phone", "reason": "not seen for 12 min (grace period 3 min)"}));
        let p = st("person.anna", "not_home", json!({}));
        assert!(person_why(&p, &[gone]).starts_with("not_home: Anna phone is not_home (not seen for 12 min"));
        assert!(person_why(&p, &[]).contains("assign_tracker"));
    }
}
