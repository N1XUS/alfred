use super::*;

/// Match one bus event against an event-driven trigger, ignoring `for:`.
/// Used by the `wait_for_trigger` action. `tmpl_last` tracks template edges;
/// `refs` ([`trigger_entities`], computed once per wait) are the entities a
/// template reads: other state changes are skipped without rendering.
pub(crate) fn match_wait_trigger(
    hub: &Arc<Hub>,
    t: &Trigger,
    refs: Option<&std::collections::HashSet<String>>,
    ev: &crate::core::Event,
    tmpl_last: &mut bool,
) -> Option<Value> {
    if let (Some(r), Some(eid)) = (refs, ev.changed_entity_id()) {
        if !r.contains(eid) {
            return None;
        }
    }
    match t {
        Trigger::State { entity_ids, from, to, attribute, .. } if ev.event_type == EVENT_STATE_CHANGED => {
            let ch = ev.state_change()?;
            if !entity_ids.contains(&ch.entity_id) {
                return None;
            }
            let new = ch.new_state.as_ref()?;
            let val = |s: &State| match attribute {
                Some(a) => s.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
                None => Some(s.state.clone()),
            };
            let (oldv, newv) = (ch.old_state.as_deref().and_then(val), val(new));
            (oldv != newv && list_match(from, oldv.as_deref()) && list_match(to, newv.as_deref()))
                .then(|| json!({ "platform": "state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()) }))
        }
        Trigger::NumericState { entity_ids, attribute, above, below, value_template, .. } if ev.event_type == EVENT_STATE_CHANGED => {
            let ch = ev.state_change()?;
            if !entity_ids.contains(&ch.entity_id) {
                return None;
            }
            let nv = numeric_value(hub, ch.new_state.as_ref()?, attribute, value_template)?;
            let was = ch.old_state.as_ref().and_then(|o| numeric_value(hub, o, attribute, value_template)).is_some_and(|ov| in_range(hub, ov, above, below));
            (!was && in_range(hub, nv, above, below)).then(|| json!({ "platform": "numeric_state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()) }))
        }
        Trigger::Event { event_type, event_data } => (event_type.iter().any(|t| t == &ev.event_type || t == "*")
            && event_data.iter().all(|(k, v)| ev.data.get(k) == Some(v)))
        .then(|| json!({ "platform": "event", "event": { "event_type": ev.event_type, "data": ev.data } })),
        Trigger::Webhook { webhook_id, allowed_methods, local_only } if ev.event_type == EVENT_WEBHOOK => {
            crate::automation::webhook::matches(&ev.data, webhook_id, allowed_methods, *local_only).then(|| {
                let mut v = ev.data.to_value();
                v["platform"] = json!("webhook");
                v
            })
        }
        Trigger::Mqtt { topic, payload } if ev.event_type == EVENT_MQTT_MESSAGE => {
            let tp = ev.data.get("topic").and_then(Value::as_str).unwrap_or("");
            let pl = ev.data.get("payload").and_then(Value::as_str).unwrap_or("");
            (mqtt_match(topic, tp) && payload.as_deref().is_none_or(|p| p == pl)).then(|| {
                let mut v = ev.data.to_value();
                v["platform"] = json!("mqtt");
                v
            })
        }
        Trigger::Zone { entity_ids, zone, event } if ev.event_type == EVENT_STATE_CHANGED => zone_match(hub, entity_ids, zone, event, ev),
        Trigger::Tag { tag_ids, device_ids } if ev.event_type == EVENT_TAG_SCANNED => tag_match(tag_ids, device_ids, ev),
        Trigger::EntityEvent { entity_id, event_types } if ev.event_type == EVENT_STATE_CHANGED => entity_event_match(entity_id, event_types, ev),
        Trigger::Template { value_template, .. } if ev.event_type == EVENT_STATE_CHANGED => {
            let now = template::render_bool(hub, value_template, &Map::new()).unwrap_or(false);
            let fire = now && !*tmpl_last;
            *tmpl_last = now;
            fire.then(|| json!({ "platform": "template" }))
        }
        _ => None,
    }
}

/// Zone trigger: `entity_ids` crossing into (`enter`) or out of (`leave`) `zone`.
pub(super) fn zone_match(hub: &Arc<Hub>, entity_ids: &[String], zone: &str, event: &str, ev: &Event) -> Option<Value> {
    let ch = ev.state_change()?;
    if !entity_ids.contains(&ch.entity_id) {
        return None;
    }
    let (old, new) = (ch.old_state.as_ref()?, ch.new_state.as_ref()?);
    let z = hub.states.get(zone)?;
    let (was, is) = (crate::integrations::zone::in_zone(old, &z), crate::integrations::zone::in_zone(new, &z));
    let fire = if event == "leave" { was && !is } else { !was && is };
    fire.then(|| {
        json!({
            "platform": "zone", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()),
            "zone": serde_json::to_value(&z).unwrap_or(Value::Null), "event": event,
            "description": format!("{} {} {}", ch.entity_id, if event == "leave" { "leaving" } else { "entering" }, z.name()),
        })
    })
}

/// Tag trigger: a `tag_scanned` event for one of `tag_ids` (from one of `device_ids`).
/// A new event on an `event.*` entity (its state is the event's time, so
/// every press changes it) whose `event_type` is wanted.
pub(super) fn entity_event_match(entity_id: &str, event_types: &[String], ev: &Event) -> Option<Value> {
    let ch = ev.state_change()?;
    if ch.entity_id != entity_id {
        return None;
    }
    let new = ch.new_state.as_ref()?;
    if matches!(new.state.as_str(), "unavailable" | "unknown") || ch.old_state.as_ref().is_some_and(|o| o.state == new.state) {
        return None;
    }
    let et = new.attributes.get("event_type").and_then(Value::as_str).unwrap_or_default();
    if !event_types.is_empty() && !event_types.iter().any(|t| t == et) {
        return None;
    }
    Some(
        json!({ "platform": "device", "entity_id": entity_id, "event_type": et, "to_state": state_json(ch.new_state.as_deref()), "description": format!("{entity_id} {et}") }),
    )
}

pub(super) fn tag_match(tag_ids: &[String], device_ids: &Option<Vec<String>>, ev: &Event) -> Option<Value> {
    let tag = ev.data.get("tag_id").and_then(Value::as_str)?;
    let dev = ev.data.get("device_id").and_then(Value::as_str);
    (tag_ids.iter().any(|t| t == tag) && device_ids.as_ref().is_none_or(|d| dev.is_some_and(|dev| d.iter().any(|x| x == dev))))
        .then(|| json!({ "platform": "tag", "tag_id": tag, "device_id": dev, "event": { "event_type": ev.event_type, "data": ev.data }, "description": format!("tag {tag} scanned") }))
}

pub(super) fn state_json(s: Option<&State>) -> Value {
    s.map(|s| serde_json::to_value(s).unwrap_or(Value::Null)).unwrap_or(Value::Null)
}

pub(super) fn list_match(list: &Option<Vec<String>>, v: Option<&str>) -> bool {
    match list {
        None => true,
        Some(l) => v.is_some_and(|v| l.iter().any(|x| x == v)),
    }
}

pub(super) fn in_range(hub: &Arc<Hub>, v: f64, above: &Option<NumRef>, below: &Option<NumRef>) -> bool {
    let r = |n: &NumRef| match n {
        NumRef::Num(x) => Some(*x),
        NumRef::Entity(e) => hub.states.get(e).and_then(|s| s.as_f64()),
    };
    above.as_ref().is_none_or(|a| r(a).is_some_and(|a| v > a)) && below.as_ref().is_none_or(|b| r(b).is_some_and(|b| v < b))
}

pub(super) fn numeric_value(hub: &Arc<Hub>, s: &State, attribute: &Option<String>, tmpl: &Option<String>) -> Option<f64> {
    if let Some(t) = tmpl {
        let mut vars = Map::new();
        vars.insert("state".into(), serde_json::to_value(s).ok()?);
        return template::render(hub, t, &vars).ok()?.trim().parse().ok();
    }
    match attribute {
        Some(a) => s.attr_f64(a),
        None => s.as_f64(),
    }
}

/// Entities whose `state_changed` events can matter to `t`: `Some(set)`, or
/// `None` for any entity (and for triggers that never look at state changes).
pub(crate) fn trigger_entities(t: &Trigger) -> Option<std::collections::HashSet<String>> {
    match t {
        Trigger::State { entity_ids, .. } | Trigger::NumericState { entity_ids, .. } | Trigger::Zone { entity_ids, .. } => {
            Some(entity_ids.iter().cloned().collect())
        }
        Trigger::EntityEvent { entity_id, .. } => Some([entity_id.clone()].into()),
        Trigger::Template { value_template, .. } => {
            Some(template::referenced_entities(value_template).into_iter().collect::<std::collections::HashSet<_>>()).filter(|r| !r.is_empty())
        }
        _ => None,
    }
}
