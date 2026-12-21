//! What a non-admin sees of an automation / script config and of its traces:
//! secrets and webhook ids are masked, and trace data about entities the viewer
//! cannot see (person GPS, camera tokens…) is dropped.

use serde_json::{Map, Value};

/// Keys masked in configs shown to non-admins, on top of [`crate::api::is_secret_key`]:
/// webhook ids (they are the webhook's only credential), alarm / lock codes, PINs,
/// NFC tag ids (anyone who knows one can report it scanned).
const CONFIG_SECRET_KEYS: &[&str] = &["webhook_id", "code", "pin", "pincode", "passcode", "tag_id", "tag_ids"];

fn mask(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, c) in m.iter_mut() {
                let secret = CONFIG_SECRET_KEYS.contains(&k.as_str()) || crate::api::is_secret_key(k);
                if secret && matches!(c, Value::String(_) | Value::Number(_)) {
                    *c = Value::String(crate::api::REDACTED.into());
                } else if let (true, Value::Array(a)) = (secret, &mut *c) {
                    for x in a.iter_mut().filter(|x| matches!(x, Value::String(_) | Value::Number(_))) {
                        *x = Value::String(crate::api::REDACTED.into());
                    }
                } else {
                    mask(c);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

/// A config (automation, script) as a non-admin sees it.
pub fn config_for_viewer(mut v: Value) -> Value {
    mask(&mut v);
    v
}

/// One trace as a non-admin sees it: the trigger keeps only its platform / ids
/// unless its entity is visible (then without state attributes); run variables
/// and step results are dropped (they may hold any entity's data).
pub fn trace_for_viewer(mut t: Value, can_view: impl Fn(&str) -> bool) -> Value {
    if let Some(trig) = t.get_mut("trigger").and_then(Value::as_object_mut) {
        let visible = trig.get("entity_id").and_then(Value::as_str).is_none_or(&can_view);
        let keep = ["platform", "id", "idx", "description", "entity_id", "event_type"];
        let mut out: Map<String, Value> = trig.iter().filter(|(k, _)| keep.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        if visible {
            for side in ["from_state", "to_state"] {
                if let Some(s) = trig.get(side).and_then(Value::as_object) {
                    out.insert(side.into(), serde_json::json!({ "state": s.get("state"), "last_changed": s.get("last_changed") }));
                }
            }
        } else {
            out.remove("entity_id");
        }
        *trig = out;
    }
    if let Some(o) = t.as_object_mut() {
        o.remove("variables");
        o.remove("conversation_response");
    }
    if let Some(steps) = t.get_mut("steps").and_then(Value::as_array_mut) {
        for s in steps.iter_mut().filter_map(Value::as_object_mut) {
            s.remove("result");
            s.remove("changed");
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn configs_mask_codes_and_webhook_ids() {
        let a = json!({ "triggers": [{ "platform": "webhook", "webhook_id": "front-door-open" }], "actions": [{ "action": "alarm_control_panel.alarm_disarm", "data": { "code": 1234 } }, { "action": "rest_command.x", "data": { "api_key": "k", "brightness": 3 } }] });
        let v = config_for_viewer(a).to_string();
        assert!(!v.contains("front-door-open") && !v.contains("1234") && !v.contains("\"k\""), "{v}");
        assert!(v.contains("\"brightness\":3"));
    }

    #[test]
    fn traces_drop_hidden_trigger_data_and_step_results() {
        let t = json!({ "trigger": { "platform": "state", "entity_id": "person.anna", "to_state": { "state": "home", "attributes": { "latitude": 52.1 } } }, "variables": { "x": 1 }, "steps": [{ "path": "action/0", "result": { "secret": 1 }, "changed": { "y": 2 } }] });
        let v = trace_for_viewer(t.clone(), |_| false).to_string();
        assert!(!v.contains("person.anna") && !v.contains("52.1") && !v.contains("secret") && !v.contains("\"x\""), "{v}");
        let v = trace_for_viewer(t, |_| true).to_string();
        assert!(v.contains("person.anna") && v.contains("\"home\"") && !v.contains("52.1"), "{v}");
    }
}
