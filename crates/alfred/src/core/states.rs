//! In-memory state machine. Single source of truth for current entity states.

use super::bus::EventBus;
use super::types::*;
use chrono::Utc;
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct StateMachine {
    states: RwLock<HashMap<String, State>>,
    bus: EventBus,
}

impl StateMachine {
    pub fn new(bus: EventBus) -> Self {
        Self { states: RwLock::new(HashMap::new()), bus }
    }

    pub fn get(&self, entity_id: &str) -> Option<State> {
        self.states.read().get(entity_id).cloned()
    }

    pub fn all(&self) -> Vec<State> {
        let mut v: Vec<State> = self.states.read().values().cloned().collect();
        v.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        v
    }

    pub fn domain(&self, domain: &str) -> Vec<State> {
        self.states.read().values().filter(|s| s.domain() == domain).cloned().collect()
    }

    /// Some entity of `domain` exists (no cloning).
    pub fn has_domain(&self, domain: &str) -> bool {
        self.states.read().keys().any(|k| k.split_once('.').is_some_and(|(d, _)| d == domain))
    }

    pub fn entity_ids(&self) -> Vec<String> {
        self.states.read().keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.states.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_state(&self, entity_id: &str, state: &str) -> bool {
        self.states.read().get(entity_id).is_some_and(|s| s.state == state)
    }

    /// Set a state. Fires `state_changed` only when state or attributes changed
    /// (or `force_update`). Returns the new state.
    pub fn set(&self, entity_id: &str, new_state: &str, attributes: Attributes, force_update: bool, context: Context) -> State {
        let mut map = self.states.write();
        // Timestamp under the lock so concurrent updates get ordered times.
        let now = Utc::now();
        let old = map.get(entity_id).cloned();
        if let Some(o) = &old {
            if !force_update && o.state == new_state && o.attributes == attributes {
                return o.clone();
            }
        }
        let last_changed = match &old {
            Some(o) if o.state == new_state => o.last_changed,
            _ => now,
        };
        let st = State {
            entity_id: entity_id.to_owned(),
            state: truncate_state(new_state),
            attributes,
            last_changed,
            last_updated: now,
            context: context.clone(),
        };
        map.insert(entity_id.to_owned(), st.clone());
        // Fire while still holding the lock (the broadcast send does not
        // block): concurrent sets of one entity then publish their
        // `state_changed` events in the order the states were applied.
        self.bus.fire(Event::new(EVENT_STATE_CHANGED, json!({ "entity_id": entity_id, "old_state": old, "new_state": st }), context));
        st
    }

    /// Restore without firing events (startup).
    pub fn restore(&self, states: Vec<State>) {
        let mut map = self.states.write();
        for s in states {
            map.insert(s.entity_id.clone(), s);
        }
    }

    pub fn remove(&self, entity_id: &str, context: Context) -> bool {
        let mut map = self.states.write();
        if let Some(old) = map.remove(entity_id) {
            // Under the lock, like `set`, to keep per-entity event order.
            self.bus.fire(Event::new(
                EVENT_STATE_CHANGED,
                json!({ "entity_id": entity_id, "old_state": old, "new_state": Value::Null }),
                context,
            ));
            true
        } else {
            false
        }
    }
}

/// HA limits states to 255 chars; keep the same guard so huge payloads don't bloat history.
fn truncate_state(s: &str) -> String {
    if s.len() <= 255 {
        return s.to_owned();
    }
    let mut end = 255;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_sets_publish_events_in_apply_order() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        let sm = std::sync::Arc::new(StateMachine::new(bus));
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let sm = sm.clone();
                std::thread::spawn(move || {
                    for i in 0..200 {
                        sm.set("sensor.x", &format!("{t}-{i}"), Default::default(), false, Context::new());
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        // Each event's old_state is the previous event's new_state, and the
        // last event carries the state the machine ended with.
        let mut prev: Option<String> = None;
        let mut n = 0;
        while let Ok(ev) = rx.try_recv() {
            let old = ev.data["old_state"]["state"].as_str().map(str::to_owned);
            assert_eq!(old, prev, "event {n} out of order");
            prev = ev.data["new_state"]["state"].as_str().map(str::to_owned);
            n += 1;
        }
        assert_eq!(n, 800);
        assert_eq!(prev, sm.get("sensor.x").map(|s| s.state));
    }

    #[tokio::test]
    async fn set_fires_only_on_change() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        let sm = StateMachine::new(bus);
        let a = sm.set("light.x", "on", Default::default(), false, Context::new());
        let b = sm.set("light.x", "on", Default::default(), false, Context::new());
        assert_eq!(a.last_updated, b.last_updated, "no-op set must not update");
        let mut attrs = Attributes::new();
        attrs.insert("brightness".into(), json!(10));
        let c = sm.set("light.x", "on", attrs, false, Context::new());
        assert_eq!(c.last_changed, a.last_changed, "attr change keeps last_changed");
        assert!(c.last_updated >= a.last_updated);
        let mut n = 0;
        while let Ok(ev) = rx.try_recv() {
            assert_eq!(ev.event_type, EVENT_STATE_CHANGED);
            n += 1;
        }
        assert_eq!(n, 2);
    }
}
