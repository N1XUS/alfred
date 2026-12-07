//! Device overview: what a device is, its entities, the automations / scripts /
//! scenes that use it, and its recent activity. Backs `GET /api/devices/{id}/related`
//! and the assistant's `get_device` tool.

use super::Engine;
use crate::core::Hub;
use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;

/// True when `id` occurs in `text` as a whole token (not as a prefix of a longer
/// entity id, e.g. `light.desk` inside `light.desk_lamp`).
pub fn mentions(text: &str, id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(pos) = text[from..].find(id) {
        let start = from + pos;
        let end = start + id.len();
        let before_ok = text[..start].chars().next_back().is_none_or(|c| !word(c) && c != '.');
        let after_ok = text[end..].chars().next().is_none_or(|c| !word(c));
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

fn uses(v: &impl serde::Serialize, ids: &[String]) -> Option<Vec<String>> {
    let text = serde_json::to_string(v).ok()?;
    let hit: Vec<String> = ids.iter().filter(|id| mentions(&text, id)).cloned().collect();
    (!hit.is_empty()).then_some(hit)
}

/// Overview of one device. `visible` filters entities (assistant grants); a device
/// with no visible entities is reported as not found by callers that restrict.
pub fn device_overview(hub: &Hub, engine: &Engine, device_id: &str, visible: &dyn Fn(&str) -> bool, logbook_hours: i64) -> Option<Value> {
    let dev = hub.registry.device(device_id)?;
    let mut entity_ids: Vec<String> = hub.registry.entities_of_device(device_id).into_iter().filter(|e| visible(e)).collect();
    entity_ids.sort();

    let entities: Vec<Value> = entity_ids
        .iter()
        .map(|id| match hub.states.get(id) {
            Some(st) => json!({
                "entity_id": id,
                "name": st.name(),
                "state": st.state,
                "unit": st.attributes.get("unit_of_measurement"),
                "device_class": st.attributes.get("device_class"),
                "state_class": st.attributes.get("state_class"),
                "last_changed": st.last_changed,
            }),
            None => json!({ "entity_id": id, "state": "unavailable" }),
        })
        .collect();

    // References: the device id itself (device triggers/actions) or any of its entities.
    let mut refs: Vec<String> = entity_ids.clone();
    refs.push(device_id.to_owned());

    let automations: Vec<Value> = engine
        .list()
        .iter()
        .filter_map(|a| {
            let hit = uses(&(&a.triggers, &a.conditions, &a.actions), &refs)?;
            Some(json!({ "id": a.id, "alias": a.alias, "enabled": a.enabled, "last_triggered": a.last_triggered, "uses": hit }))
        })
        .collect();
    let scripts: Vec<Value> = engine
        .scripts()
        .iter()
        .filter_map(|s| {
            let hit = uses(&s.sequence, &refs)?;
            Some(json!({ "id": s.id, "alias": s.alias, "uses": hit }))
        })
        .collect();
    let scenes: Vec<Value> = engine
        .scenes()
        .iter()
        .filter_map(|s| {
            let hit: Vec<String> = entity_ids.iter().filter(|e| s.entities.contains_key(*e)).cloned().collect();
            (!hit.is_empty()).then(|| json!({ "id": s.id, "name": s.name, "uses": hit }))
        })
        .collect();

    let set: HashSet<&str> = entity_ids.iter().map(String::as_str).collect();
    let now = Utc::now();
    let logbook: Vec<Value> = if set.is_empty() {
        vec![]
    } else {
        hub.storage
            .logbook(now - Duration::hours(logbook_hours.clamp(1, 24 * 7)), now, None, 5000)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.entity_id.as_deref().is_some_and(|id| set.contains(id)))
            .take(50)
            .map(|e| json!({ "when": e.when, "entity_id": e.entity_id, "name": e.name, "message": e.message, "user_id": e.context_user_id }))
            .collect()
    };

    let area = dev.area_id.as_deref().and_then(|a| hub.registry.area(a)).map(|a| json!({ "id": a.id, "name": a.name }));
    Some(json!({
        "device": dev,
        "area": area,
        "entities": entities,
        "automations": automations,
        "scripts": scripts,
        "scenes": scenes,
        "logbook": logbook,
    }))
}

#[cfg(test)]
mod tests {
    use super::mentions;

    #[test]
    fn whole_token_only() {
        assert!(mentions(r#"{"entity_id":"light.desk"}"#, "light.desk"));
        assert!(mentions("{{ states('light.desk') }}", "light.desk"));
        assert!(mentions(r#"["light.desk","light.hall"]"#, "light.hall"));
        assert!(!mentions(r#"{"entity_id":"light.desk_lamp"}"#, "light.desk"));
        assert!(!mentions(r#"{"entity_id":"xlight.desk"}"#, "light.desk"));
        assert!(!mentions(r#"{"a":"sensor.light.desk"}"#, "light.desk"));
        assert!(mentions("light.desk_lamp light.desk", "light.desk"));
        assert!(!mentions("", "light.desk"));
    }
}
