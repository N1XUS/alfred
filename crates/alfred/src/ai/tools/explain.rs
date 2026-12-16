//! Explain / plan tools: explain_automation, why, suggest_automations (offline,
//! deterministic: no LLM needed).

use super::{str_arg, Grant, Toolbox};
use crate::core::{slugify, value_to_list};
use anyhow::{anyhow, bail, Result};
use chrono::{Duration, Timelike, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub fn handles(name: &str) -> bool {
    matches!(name, "explain_automation" | "why" | "suggest_automations")
}

pub async fn run(t: &Arc<Toolbox>, grant: &Grant, name: &str, args: &Value) -> Result<Value> {
    match name {
        "explain_automation" => explain(t, grant, args),
        "why" => why(t, grant, args).await,
        "suggest_automations" => suggest(t, grant, args).await,
        other => bail!("unknown tool {other}"),
    }
}

fn ent_names(t: &Toolbox, v: &Value) -> String {
    let ids = value_to_list(v.get("entity_id").unwrap_or(&Value::Null));
    if ids.is_empty() {
        return "?".into();
    }
    ids.iter().map(|i| t.hub.states.get(i).map(|s| format!("{} ({i})", s.name())).unwrap_or_else(|| i.clone())).collect::<Vec<_>>().join(", ")
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn trigger_text(t: &Toolbox, tr: &Value) -> String {
    let p = s(tr, "platform").or_else(|| s(tr, "trigger")).unwrap_or("?");
    match p {
        "state" => {
            let mut x = format!("when {} changes", ent_names(t, tr));
            if let Some(f) = tr.get("from").filter(|v| !v.is_null()) {
                x.push_str(&format!(" from {f}"));
            }
            if let Some(to) = tr.get("to").filter(|v| !v.is_null()) {
                x.push_str(&format!(" to {to}"));
            }
            if let Some(f) = tr.get("for") {
                x.push_str(&format!(" for {f}"));
            }
            x
        }
        "numeric_state" => format!(
            "when {} goes{}{}",
            ent_names(t, tr),
            tr.get("above").map(|a| format!(" above {a}")).unwrap_or_default(),
            tr.get("below").map(|b| format!(" below {b}")).unwrap_or_default()
        ),
        "time" => format!("at {}", tr.get("at").map(|a| a.to_string()).unwrap_or_default()),
        "time_pattern" => format!("on the time pattern {}", json!({ "hours": tr.get("hours"), "minutes": tr.get("minutes"), "seconds": tr.get("seconds") })),
        "sun" => format!("at {}{}", s(tr, "event").unwrap_or("sun event"), s(tr, "offset").map(|o| format!(" (offset {o})")).unwrap_or_default()),
        "event" => format!("when the event {} fires", s(tr, "event_type").unwrap_or("?")),
        "webhook" => "when its webhook is called".into(),
        "template" => format!("when the template {} becomes true", s(tr, "value_template").unwrap_or("?")),
        "mqtt" => format!("when an MQTT message arrives on {}", s(tr, "topic").unwrap_or("?")),
        "homeassistant" => format!("when the hub {}", s(tr, "event").unwrap_or("starts")),
        "zone" => {
            format!("when {} {} {}", ent_names(t, tr), if s(tr, "event") == Some("leave") { "leaves" } else { "enters" }, s(tr, "zone").unwrap_or("zone.home"))
        }
        "tag" => format!("when tag {} is scanned", tr.get("tag_id").map(|v| v.to_string()).unwrap_or_default()),
        "conversation" => format!("when someone says {}", tr.get("command").map(|v| v.to_string()).unwrap_or_default()),
        other => format!("on a {other} trigger"),
    }
}

fn cond_text(t: &Toolbox, c: &Value) -> String {
    if let Some(tpl) = c.as_str() {
        return format!("the template {tpl} is true");
    }
    match s(c, "condition").unwrap_or("?") {
        "state" => format!("{} is {}", ent_names(t, c), c.get("state").map(|v| v.to_string()).unwrap_or_default()),
        "numeric_state" => format!(
            "{} is{}{}",
            ent_names(t, c),
            c.get("above").map(|a| format!(" above {a}")).unwrap_or_default(),
            c.get("below").map(|b| format!(" below {b}")).unwrap_or_default()
        ),
        "time" => format!(
            "time is{}{}{}",
            s(c, "after").map(|a| format!(" after {a}")).unwrap_or_default(),
            s(c, "before").map(|a| format!(" before {a}")).unwrap_or_default(),
            c.get("weekday").map(|w| format!(" on {w}")).unwrap_or_default()
        ),
        "sun" => format!(
            "sun is{}{}",
            s(c, "after").map(|a| format!(" after {a}")).unwrap_or_default(),
            s(c, "before").map(|a| format!(" before {a}")).unwrap_or_default()
        ),
        "template" => format!("the template {} is true", s(c, "value_template").unwrap_or("?")),
        k @ ("and" | "or" | "not") => {
            let inner: Vec<String> = c.get("conditions").and_then(Value::as_array).map(|a| a.iter().map(|x| cond_text(t, x)).collect()).unwrap_or_default();
            format!("{k}({})", inner.join("; "))
        }
        other => format!("a {other} condition"),
    }
}

fn action_text(t: &Toolbox, a: &Value) -> String {
    if let Some(svc) = s(a, "service").or_else(|| s(a, "action")) {
        let target =
            a.get("target").map(|tg| ent_names(t, tg)).filter(|x| x != "?").or_else(|| a.get("entity_id").map(|_| ent_names(t, a))).unwrap_or_default();
        let data = a.get("data").filter(|d| d.as_object().is_some_and(|o| !o.is_empty())).map(|d| format!(" with {d}")).unwrap_or_default();
        return format!("call {svc}{}{data}", if target.is_empty() { String::new() } else { format!(" on {target}") });
    }
    if let Some(d) = a.get("delay") {
        return format!("wait {d}");
    }
    if let Some(n) = s(a, "notify") {
        return format!("send a notification \"{n}\"");
    }
    if let Some(sc) = a.get("scene") {
        return format!("activate scene {sc}");
    }
    if a.get("choose").is_some() {
        return "choose between branches based on conditions".into();
    }
    if a.get("if").is_some() {
        return "run an if/then/else branch".into();
    }
    if a.get("repeat").is_some() {
        return "repeat a sequence".into();
    }
    if let Some(w) = s(a, "wait_template") {
        return format!("wait until {w}");
    }
    a.as_object().and_then(|o| o.keys().next().cloned()).map(|k| format!("a {k} step")).unwrap_or_else(|| "a step".into())
}

fn explain(t: &Arc<Toolbox>, grant: &Grant, args: &Value) -> Result<Value> {
    let id = str_arg(args, "id").ok_or_else(|| anyhow!("id required"))?;
    let id = id.strip_prefix("automation.").unwrap_or(&id).to_owned();
    if !grant.allows(&t.hub, &format!("automation.{}", slugify(&id))) {
        bail!("automation not found");
    }
    let a = t.engine.get(&id).or_else(|| t.engine.list().into_iter().find(|a| slugify(&a.id) == id)).ok_or_else(|| anyhow!("automation not found"))?;
    let r = t.engine.resolve(&a).unwrap_or(a.clone());
    let triggers: Vec<String> = r.triggers.iter().map(|x| trigger_text(t, x)).collect();
    let conditions: Vec<String> = r.conditions.iter().map(|x| cond_text(t, x)).collect();
    let actions: Vec<String> = r.actions.iter().map(|x| action_text(t, x)).collect();
    let mut text = format!("\"{}\" runs {}", a.alias, triggers.join(", or "));
    if !conditions.is_empty() {
        text.push_str(&format!(", but only if {}", conditions.join(" and ")));
    }
    text.push_str(&format!(". Then it will {}.", actions.join(", then ")));
    if !a.enabled {
        text.push_str(" It is currently DISABLED.");
    }
    let traces: Vec<Value> = t
        .engine
        .traces(&a.id)
        .into_iter()
        .take(5)
        .map(|tr| serde_json::to_value(tr).unwrap_or_default())
        .map(|v| if grant.narrowed() { crate::automation::redact::trace_for_viewer(v, |e| grant.allows(&t.hub, e)) } else { v })
        .map(|v| json!({ "started": v.get("started"), "finished": v.get("finished"), "error": v.get("error"), "trigger": v.get("trigger") }))
        .collect();
    Ok(json!({
        "id": a.id, "alias": a.alias, "enabled": a.enabled, "mode": r.mode, "last_triggered": a.last_triggered,
        "blueprint": a.use_blueprint.as_ref().map(|b| b.path.clone()),
        "explanation": text, "triggers": triggers, "conditions": conditions, "actions": actions, "recent_runs": traces,
    }))
}

async fn why(t: &Arc<Toolbox>, grant: &Grant, args: &Value) -> Result<Value> {
    let id = str_arg(args, "entity_id").ok_or_else(|| anyhow!("entity_id required"))?;
    if !grant.allows(&t.hub, &id) {
        bail!("entity not found");
    }
    let n = args.get("changes").and_then(Value::as_u64).unwrap_or(3).clamp(1, 10) as usize;
    let st = t.hub.states.get(&id).ok_or_else(|| anyhow!("entity not found"))?;
    let auth = t.ext().ok().map(|e| e.auth.clone());
    // Who acted: admins see everyone, others only themselves (as in the logbook).
    let sees_all = grant.who.as_ref().is_none_or(|p| p.is_admin());
    let me = grant.who.as_ref().and_then(|p| p.user_id.clone());
    let user_name = |uid: &Option<String>| {
        let u = uid.as_ref()?;
        if !sees_all && me.as_ref() != Some(u) {
            return Some("another household member".to_owned());
        }
        auth.as_ref().and_then(|a| a.user(u)).map(|u| u.name)
    };
    let explain_ctx = |ctx: &crate::core::Context| {
        let chain = t.contexts.chain(&ctx.id);
        let parent_chain = if chain.is_empty() { ctx.parent_id.as_deref().map(|p| t.contexts.chain(p)).unwrap_or_default() } else { vec![] };
        let all: Vec<_> = chain.into_iter().chain(parent_chain).collect();
        let cause = match all.last() {
            Some(o) if o.kind == "automation" => format!("automation: {}", o.label),
            Some(o) if o.kind == "agent" => format!("{} (on behalf of {})", o.label, user_name(&o.user_id).unwrap_or_else(|| "unknown user".into())),
            Some(o) => format!("{} by {}", o.label, user_name(&o.user_id).unwrap_or_else(|| "the system".into())),
            None if ctx.user_id.is_some() => format!("user {}", user_name(&ctx.user_id).unwrap_or_default()),
            None if ctx.parent_id.is_some() => "an automation or script (origin no longer tracked)".into(),
            None => "the device itself or its integration (no user/automation context)".into(),
        };
        json!({ "cause": cause, "chain": all, "user": user_name(&ctx.user_id) })
    };
    let current = explain_ctx(&st.context);
    let start = Utc::now() - Duration::days(2);
    let log = t.hub.storage.logbook(start, Utc::now(), Some(&id), n)?;
    let recent: Vec<Value> = log.iter().map(|e| json!({ "when": e.when, "message": e.message, "user": user_name(&e.context_user_id) })).collect();
    Ok(json!({
        "entity_id": id, "name": st.name(), "state": st.state, "last_changed": st.last_changed,
        "last_change_cause": current["cause"], "context_chain": current["chain"], "recent_changes": recent,
    }))
}

/// Offline pattern mining over the logbook.
async fn suggest(t: &Arc<Toolbox>, grant: &Grant, args: &Value) -> Result<Value> {
    let days = args.get("days").and_then(Value::as_i64).unwrap_or(14).clamp(2, 30);
    let start = Utc::now() - Duration::days(days);
    let st = t.hub.storage.clone();
    let log = tokio::task::spawn_blocking(move || st.logbook(start, Utc::now(), None, 20_000)).await??;
    let tz: chrono_tz::Tz = t.hub.core_config().time_zone.parse().unwrap_or(chrono_tz::UTC);
    let controllable = |id: &str| matches!(id.split('.').next(), Some("light" | "switch" | "cover" | "fan" | "climate" | "media_player"));
    // (entity, action word) → day → minute-of-day of first occurrence
    let mut by_time: BTreeMap<(String, String), HashMap<String, u32>> = BTreeMap::new();
    let mut events: Vec<(chrono::DateTime<Utc>, String, String)> = vec![];
    for e in log.iter().filter(|e| e.context_user_id.is_some() || e.domain.is_some()) {
        let Some(id) = e.entity_id.clone() else { continue };
        if !grant.allows(&t.hub, &id) {
            continue;
        }
        let word = if e.message.contains("turned on") || e.message.ends_with(" on") {
            "on"
        } else if e.message.contains("turned off") || e.message.ends_with(" off") {
            "off"
        } else {
            continue;
        };
        events.push((e.when, id.clone(), word.into()));
        if controllable(&id) && e.context_user_id.is_some() {
            let local = e.when.with_timezone(&tz);
            let day = local.format("%Y-%m-%d").to_string();
            let m = local.hour() * 60 + local.minute();
            by_time.entry((id, word.into())).or_default().entry(day).and_modify(|x| *x = (*x).min(m)).or_insert(m);
        }
    }
    let existing: Vec<String> = t.engine.list().iter().map(|a| serde_json::to_string(&a.actions).unwrap_or_default()).collect();
    let mut out = vec![];
    for ((id, word), days_map) in &by_time {
        if days_map.len() < 4 {
            continue;
        }
        let mut mins: Vec<u32> = days_map.values().copied().collect();
        mins.sort_unstable();
        let med = mins[mins.len() / 2];
        let close = mins.iter().filter(|m| m.abs_diff(med) <= 20).count();
        if close * 10 < days_map.len() * 7 || existing.iter().any(|a| a.contains(id.as_str())) {
            continue;
        }
        let domain = id.split('.').next().unwrap_or("homeassistant");
        let svc = if word == "on" { "turn_on" } else { "turn_off" };
        let name = t.hub.states.get(id).map(|s| s.name()).unwrap_or(id.clone());
        out.push(json!({
            "kind": "time_of_day",
            "reason": format!("{name} was turned {word} around {:02}:{:02} on {close} of {} days", med / 60, med % 60, days_map.len()),
            "confidence": close as f64 / days_map.len() as f64,
            "automation": { "alias": format!("{name} {word} at {:02}:{:02}", med / 60, med % 60), "triggers": [{ "platform": "time", "at": format!("{:02}:{:02}:00", med / 60, med % 60) }], "conditions": [], "actions": [{ "service": format!("{domain}.{svc}"), "target": { "entity_id": id } }] },
        }));
    }
    // Follow patterns: B changes within 2 min after A (on), at least 5 times.
    events.sort_by_key(|e| e.0);
    let mut follow: HashMap<(String, String), usize> = HashMap::new();
    for (i, a) in events.iter().enumerate() {
        if a.2 != "on" || !matches!(a.1.split('.').next(), Some("binary_sensor" | "switch" | "light" | "input_boolean")) {
            continue;
        }
        for b in events[i + 1..].iter().take_while(|b| b.0 - a.0 <= Duration::minutes(2)) {
            if b.1 != a.1 && controllable(&b.1) && b.2 == "on" {
                *follow.entry((a.1.clone(), b.1.clone())).or_default() += 1;
            }
        }
    }
    let mut pairs: Vec<_> = follow.into_iter().filter(|(_, n)| *n >= 5).collect();
    pairs.sort_by_key(|p| std::cmp::Reverse(p.1));
    for ((a, b), n) in pairs.into_iter().take(5) {
        if existing.iter().any(|x| x.contains(b.as_str())) {
            continue;
        }
        let dom = b.split('.').next().unwrap_or("homeassistant");
        let (an, bn) = (t.hub.states.get(&a).map(|s| s.name()).unwrap_or(a.clone()), t.hub.states.get(&b).map(|s| s.name()).unwrap_or(b.clone()));
        out.push(json!({
            "kind": "follows",
            "reason": format!("{bn} was turned on within 2 minutes after {an} turned on {n} times"),
            "confidence": (n as f64 / 10.0).min(1.0),
            "automation": { "alias": format!("{bn} on with {an}"), "triggers": [{ "platform": "state", "entity_id": a, "to": "on" }], "conditions": [], "actions": [{ "service": format!("{dom}.turn_on"), "target": { "entity_id": b } }] },
        }));
    }
    Ok(json!({ "days": days, "suggestions": out, "note": "Drafts only. Show them to the user and save with create_automation after they agree." }))
}
