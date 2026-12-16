//! `automation.explain`: plain-language summary of an automation — triggers,
//! conditions, actions, recent runs (from traces) and why it did or didn't
//! act the last time. Built for the assistant / MCP, not for a UI.

use super::conditions;
use super::model::{as_list, Automation};
use super::Engine;
use crate::core::{slugify, value_to_list, Hub, ServiceCall};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::sync::Arc;

/// Register `automation.explain` (unless something else already provides it).
pub fn register(hub: &Arc<Hub>, engine: &Arc<Engine>) {
    if hub.services.handler("automation", "explain").is_some() {
        return;
    }
    let eng = Arc::downgrade(engine);
    hub.register_service_access(
        crate::core::Access::Control,
        "automation",
        "explain",
        "Explain automation",
        "Plain-language summary of an automation: what triggers it, its conditions, what it does, when it last ran, the outcome of recent runs and why it did or didn't act last time (conditions are re-checked now). Response: {summary, triggers, conditions, actions, recent_runs, why_last_run, conditions_now}.",
        json!({ "automation_id": { "description": "Automation id or automation.* entity id.", "required": true, "example": "automation.hall_light" } }),
        Arc::new(move |hub: Arc<Hub>, call: ServiceCall| {
            let eng = eng.clone();
            Box::pin(async move {
                let e = eng.upgrade().ok_or_else(|| anyhow!("automation engine stopped"))?;
                let id = call.get_str("automation_id").map(str::to_owned).or_else(|| call.entity_ids.first().cloned()).ok_or_else(|| anyhow!("automation_id required"))?;
                explain(&hub, &e, &id)
            }) as futures::future::BoxFuture<'static, Result<Value>>
        }),
    );
}

fn names(hub: &Hub, v: Option<&Value>) -> String {
    let ids = value_to_list(v.unwrap_or(&Value::Null));
    let n: Vec<String> = ids.iter().map(|id| hub.states.get(id).map(|s| s.name()).unwrap_or_else(|| id.clone())).collect();
    match n.len() {
        0 => "(no entity)".into(),
        1 => n[0].clone(),
        _ => format!("{} or {}", n[..n.len() - 1].join(", "), n[n.len() - 1]),
    }
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(" or "),
        Some(Value::Null) | None => String::new(),
        Some(x) => x.to_string(),
    }
}

fn dur(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(x) => format!(" for {}", s(Some(x))),
    }
}

pub fn describe_trigger(hub: &Hub, t: &Value) -> String {
    let p = t.get("platform").or_else(|| t.get("trigger")).and_then(Value::as_str).unwrap_or("");
    let ent = || names(hub, t.get("entity_id"));
    match p {
        "state" => {
            let from = t.get("from").map(|f| format!(" from {}", s(Some(f)))).unwrap_or_default();
            let to = t.get("to").map(|f| format!(" to {}", s(Some(f)))).unwrap_or_default();
            format!("{} changes{from}{to}{}", ent(), dur(t.get("for")))
        }
        "numeric_state" => {
            let mut c = vec![];
            if let Some(a) = t.get("above") {
                c.push(format!("above {}", s(Some(a))));
            }
            if let Some(b) = t.get("below") {
                c.push(format!("below {}", s(Some(b))));
            }
            format!("{}{} goes {}{}", ent(), t.get("attribute").map(|a| format!(" ({})", s(Some(a)))).unwrap_or_default(), c.join(" and "), dur(t.get("for")))
        }
        "time" => format!("the time is {}", s(t.get("at"))),
        "calendar" => format!("an event of {} {}s", s(t.get("entity_id")), t.get("event").and_then(Value::as_str).unwrap_or("start")),
        "time_pattern" => format!("the clock matches hours={} minutes={} seconds={}", s(t.get("hours")), s(t.get("minutes")), s(t.get("seconds"))),
        "sun" => format!("{}{}", s(t.get("event")), t.get("offset").map(|o| format!(" (offset {})", s(Some(o)))).unwrap_or_default()),
        "event" => format!("event '{}' fires", s(t.get("event_type"))),
        "webhook" => format!("webhook '{}' is called", s(t.get("webhook_id"))),
        "homeassistant" | "start" => "Alfred starts".into(),
        "template" => "a template becomes true".into(),
        "mqtt" => format!("an MQTT message arrives on {}", s(t.get("topic"))),
        "zone" => {
            format!("{} {} {}", ent(), if t.get("event").and_then(Value::as_str) == Some("leave") { "leaves" } else { "enters" }, names(hub, t.get("zone")))
        }
        "device" => t
            .as_object()
            .and_then(|o| super::device::describe(hub, o, "trigger"))
            .unwrap_or_else(|| format!("{} sends {}", s(t.get("device_id")), s(t.get("subtype")).replace('_', " "))),
        "tag" => format!("tag {} is scanned{}", s(t.get("tag_id")), t.get("device_id").map(|d| format!(" by {}", s(Some(d)))).unwrap_or_default()),
        "conversation" => {
            let c: Vec<String> = as_list(t.get("command").unwrap_or(&Value::Null)).iter().map(|c| format!("\"{}\"", s(Some(c)))).collect();
            format!("someone says {}", c.join(" or "))
        }
        other => format!("a {other} trigger fires"),
    }
}

pub fn describe_condition(hub: &Hub, c: &Value) -> String {
    if let Some(t) = c.as_str() {
        return format!("template {t} is true");
    }
    let kind = c.get("condition").and_then(Value::as_str).unwrap_or("");
    let subs = |sep: &str| as_list(c.get("conditions").unwrap_or(&Value::Null)).iter().map(|x| describe_condition(hub, x)).collect::<Vec<_>>().join(sep);
    match kind {
        "state" => format!("{} is {}{}", names(hub, c.get("entity_id")), s(c.get("state")), dur(c.get("for"))),
        "numeric_state" => {
            let mut parts = vec![];
            if let Some(a) = c.get("above") {
                parts.push(format!("above {}", s(Some(a))));
            }
            if let Some(b) = c.get("below") {
                parts.push(format!("below {}", s(Some(b))));
            }
            format!("{} is {}", names(hub, c.get("entity_id")), parts.join(" and "))
        }
        "time" => {
            let mut p = vec![];
            if let Some(a) = c.get("after") {
                p.push(format!("after {}", s(Some(a))));
            }
            if let Some(b) = c.get("before") {
                p.push(format!("before {}", s(Some(b))));
            }
            if let Some(w) = c.get("weekday") {
                p.push(format!("on {}", s(Some(w))));
            }
            format!("it is {}", p.join(", "))
        }
        "sun" => format!(
            "the sun is {}{}",
            c.get("after").map(|a| format!("after {}", s(Some(a)))).unwrap_or_default(),
            c.get("before").map(|a| format!(" before {}", s(Some(a)))).unwrap_or_default()
        ),
        "template" => "a template is true".into(),
        "trigger" => format!("it was triggered by trigger id {}", s(c.get("id"))),
        "zone" => format!("{} is in {}", names(hub, c.get("entity_id")), s(c.get("zone"))),
        "device" => c
            .as_object()
            .and_then(|o| super::device::describe(hub, o, "condition"))
            .map(|d| format!("{d}{}", dur(c.get("for"))))
            .unwrap_or_else(|| "a device condition holds".into()),
        "learned" => format!(
            "the learned {} is {} (confidence ≥ {})",
            c.get("entity_id").and_then(Value::as_str).unwrap_or("house state"),
            s(c.get("state")),
            c.get("min_confidence").and_then(Value::as_f64).unwrap_or(0.0)
        ),
        "and" => format!("({})", subs(" and ")),
        "or" => format!("({})", subs(" or ")),
        "not" => format!("not ({})", subs(" or ")),
        other => format!("{other} condition"),
    }
}

pub fn describe_action(hub: &Hub, a: &Value) -> String {
    let o = match a.as_object() {
        Some(o) => o,
        None => return "an action".into(),
    };
    if let Some(svc) = o.get("service").or_else(|| o.get("action")).and_then(Value::as_str) {
        let target = o.get("target").and_then(|t| t.get("entity_id")).or_else(|| o.get("entity_id")).or_else(|| o.get("data").and_then(|d| d.get("entity_id")));
        let area = o.get("target").and_then(|t| t.get("area_id")).map(|a| format!(" in area {}", s(Some(a)))).unwrap_or_default();
        let data =
            o.get("data").and_then(Value::as_object).filter(|d| !d.is_empty()).map(|d| format!(" with {}", Value::Object(d.clone()))).unwrap_or_default();
        let who = if target.is_some() { format!(" on {}", names(hub, target).replace(" or ", " and ")) } else { String::new() };
        return format!("calls {svc}{who}{area}{data}");
    }
    if o.contains_key("device_id") && o.contains_key("type") {
        if let Some(d) = super::device::describe(hub, o, "action") {
            let mut c = d.chars();
            return c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or(d);
        }
    }
    if let Some(d) = o.get("delay") {
        return format!("waits {}", s(Some(d)));
    }
    if let Some(m) = o.get("notify") {
        return format!("sends a notification \"{}\"", s(Some(m)));
    }
    if let Some(sc) = o.get("scene") {
        return format!("activates scene {}", names(hub, Some(sc)));
    }
    if o.contains_key("wait_for_trigger") {
        let t: Vec<String> = as_list(&o["wait_for_trigger"]).iter().map(|t| describe_trigger(hub, t)).collect();
        return format!("waits until {}", t.join(" or "));
    }
    if let Some(ch) = o.get("choose").and_then(Value::as_array) {
        let opts: Vec<String> = ch
            .iter()
            .map(|opt| {
                let conds: Vec<String> = as_list(opt.get("conditions").unwrap_or(&Value::Null)).iter().map(|c| describe_condition(hub, c)).collect();
                let seq: Vec<String> = as_list(opt.get("sequence").unwrap_or(&Value::Null)).iter().map(|x| describe_action(hub, x)).collect();
                format!("if {} then {}", conds.join(" and "), seq.join(", then "))
            })
            .collect();
        return format!("chooses: {}", opts.join("; "));
    }
    if let Some(c) = o.get("if") {
        let conds: Vec<String> = as_list(c).iter().map(|c| describe_condition(hub, c)).collect();
        let then: Vec<String> = as_list(o.get("then").unwrap_or(&Value::Null)).iter().map(|x| describe_action(hub, x)).collect();
        return format!("if {} then {}", conds.join(" and "), then.join(", then "));
    }
    if o.contains_key("condition") {
        return format!("continues only if {}", describe_condition(hub, a));
    }
    if o.contains_key("repeat") {
        return "repeats a sequence".into();
    }
    if o.contains_key("event") {
        return format!("fires event {}", s(o.get("event")));
    }
    if o.contains_key("ai") {
        return "asks the AI assistant".into();
    }
    if o.contains_key("stop") {
        return "stops".into();
    }
    if let Some(r) = o.get("set_conversation_response") {
        return format!("answers \"{}\"", s(Some(r)));
    }
    "runs a step".into()
}

fn find(engine: &Engine, id: &str) -> Option<Automation> {
    engine.get(id).or_else(|| engine.list().into_iter().find(|a| format!("automation.{}", slugify(&a.id)) == id || a.alias.eq_ignore_ascii_case(id)))
}

pub fn explain(hub: &Arc<Hub>, engine: &Engine, id: &str) -> Result<Value> {
    let a = find(engine, id).ok_or_else(|| anyhow!("no automation '{id}' (ids and automation.* entity ids are accepted)"))?;
    let r = engine.resolve(&a).unwrap_or_else(|_| a.clone());
    let triggers: Vec<String> = r.triggers.iter().map(|t| describe_trigger(hub, t)).collect();
    let conds: Vec<String> = r.conditions.iter().map(|c| describe_condition(hub, c)).collect();
    let actions: Vec<String> = r.actions.iter().map(|x| describe_action(hub, x)).collect();
    let mut summary = format!("When {}", if triggers.is_empty() { "(no trigger)".into() } else { triggers.join(", or when ") });
    if !conds.is_empty() {
        summary.push_str(&format!(", and only if {}", conds.join(" and ")));
    }
    summary.push_str(&format!(", it {}.", if actions.is_empty() { "does nothing".into() } else { actions.join(", then ") }));
    if !a.enabled {
        summary.push_str(" It is currently DISABLED.");
    }
    let vars = serde_json::Map::new();
    let conditions_now: Vec<Value> = r
        .conditions
        .iter()
        .map(|c| {
            let res = conditions::check(hub, c, &vars);
            json!({ "condition": describe_condition(hub, c), "true_now": res.as_ref().ok(), "error": res.err().map(|e| format!("{e:#}")) })
        })
        .collect();
    let traces = engine.traces(&a.id);
    let runs: Vec<Value> = traces
        .iter()
        .take(5)
        .map(|t| {
            json!({
                "started": t.started,
                "outcome": t.outcome,
                "trigger": t.trigger.get("description").and_then(Value::as_str).unwrap_or_else(|| t.trigger.get("platform").and_then(Value::as_str).unwrap_or("")),
                "steps": t.steps.len(),
                "error": t.error,
            })
        })
        .collect();
    let why = match traces.first() {
        None if !a.enabled => "It is disabled, so it does not run.".to_owned(),
        None => {
            let mut w = String::from("It has not run since Alfred started (the last 10 runs are kept in memory). ");
            if let Some(lt) = a.last_triggered {
                w.push_str(&format!("It last ran at {lt}. "));
            }
            let mut st = vec![];
            for t in &r.triggers {
                for e in value_to_list(t.get("entity_id").unwrap_or(&Value::Null)) {
                    if let Some(x) = hub.states.get(&e) {
                        st.push(format!("{} is {} since {}", x.name(), x.state, x.last_changed.format("%Y-%m-%d %H:%M")));
                    }
                }
            }
            if !st.is_empty() {
                w.push_str(&format!("Trigger entities now: {}.", st.join("; ")));
            }
            w
        }
        Some(t) => {
            let when = t.started.format("%Y-%m-%d %H:%M:%S UTC");
            let trig = t.trigger.get("description").and_then(Value::as_str).unwrap_or("its trigger");
            match t.outcome.as_str() {
                "conditions_failed" => {
                    let failing: Vec<String> =
                        conditions_now.iter().filter(|c| c["true_now"] == json!(false)).filter_map(|c| c["condition"].as_str().map(str::to_owned)).collect();
                    format!(
                        "Last triggered at {when} by {trig}, but its conditions were not met so it did nothing.{}",
                        if failing.is_empty() {
                            " All conditions are true right now.".to_owned()
                        } else {
                            format!(" Right now these are false: {}.", failing.join("; "))
                        }
                    )
                }
                "error" => format!("Last run at {when} (by {trig}) failed: {}.", t.error.clone().unwrap_or_default()),
                "running" => format!("It is running right now (started {when} by {trig})."),
                "stopped" => format!("Last run at {when} (by {trig}) was stopped by a stop step."),
                _ => format!("Last run at {when} (by {trig}) finished normally after {} steps.", t.steps.len()),
            }
        }
    };
    Ok(json!({
        "automation_id": a.id,
        "entity_id": format!("automation.{}", slugify(&a.id)),
        "alias": a.alias,
        "description": a.description,
        "enabled": a.enabled,
        "mode": r.mode,
        "blueprint": a.use_blueprint.as_ref().map(|b| b.path.clone()),
        "summary": summary,
        "triggers": triggers,
        "conditions": conds,
        "actions": actions,
        "last_triggered": a.last_triggered,
        "recent_runs": runs,
        "why_last_run": why,
        "conditions_now": conditions_now,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Context;

    #[test]
    fn describes_zone_tag_and_conversation_triggers() {
        let (st, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(st, d.path().to_owned()).unwrap();
        let mut a = crate::core::Attributes::new();
        a.insert("friendly_name".into(), json!("Anna"));
        hub.set_state("person.anna", "home", a, Context::new());
        assert_eq!(
            describe_trigger(&hub, &json!({"trigger": "zone", "entity_id": "person.anna", "zone": "zone.home", "event": "leave"})),
            "Anna leaves zone.home"
        );
        assert_eq!(describe_trigger(&hub, &json!({"trigger": "tag", "tag_id": "abc", "device_id": "phone"})), "tag abc is scanned by phone");
        assert_eq!(
            describe_trigger(&hub, &json!({"trigger": "conversation", "command": ["party time", "let's party"]})),
            "someone says \"party time\" or \"let's party\""
        );
        assert_eq!(describe_action(&hub, &json!({"set_conversation_response": "Done!"})), "answers \"Done!\"");
    }
}
