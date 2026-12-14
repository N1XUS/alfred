//! In-memory state machine. Single source of truth for current entity states.

use super::bus::EventBus;
use super::types::*;
use chrono::Utc;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub struct StateMachine {
    /// States are shared with the `state_changed` events that carry them.
    states: RwLock<HashMap<String, Arc<State>>>,
    bus: EventBus,
    /// Bumped on every change (set / remove / restore): lets periodic work
    /// (the recorder's snapshot) skip when nothing changed.
    changes: AtomicU64,
}

impl StateMachine {
    pub fn new(bus: EventBus) -> Self {
        Self { states: RwLock::new(HashMap::new()), bus, changes: AtomicU64::new(0) }
    }

    pub fn get(&self, entity_id: &str) -> Option<State> {
        self.states.read().get(entity_id).map(|s| State::clone(s))
    }

    /// Read one state in place, without cloning it.
    pub fn with<R>(&self, entity_id: &str, f: impl FnOnce(&State) -> R) -> Option<R> {
        self.states.read().get(entity_id).map(|s| f(s))
    }

    /// A state's numeric value (`None`: missing or not a number), without cloning.
    pub fn get_f64(&self, entity_id: &str) -> Option<f64> {
        self.with(entity_id, State::as_f64).flatten()
    }

    /// Clones of the states matching `pred` (the rest are never copied).
    pub fn filter(&self, pred: impl Fn(&State) -> bool) -> Vec<State> {
        self.states.read().values().filter(|s| pred(s)).map(|s| State::clone(s)).collect()
    }

    /// Map every state in place (no clones of the states themselves).
    pub fn filter_map<R>(&self, f: impl FnMut(&State) -> Option<R>) -> Vec<R> {
        let map = self.states.read();
        let mut f = f;
        map.values().filter_map(|s| f(s)).collect()
    }

    /// Counter bumped on every change; equal values mean nothing changed in between.
    pub fn change_count(&self) -> u64 {
        self.changes.load(Ordering::Relaxed)
    }

    pub fn all(&self) -> Vec<State> {
        let mut v: Vec<State> = self.states.read().values().map(|s| State::clone(s)).collect();
        v.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        v
    }

    /// Every state, shared (no copies), sorted by entity id.
    pub fn snapshot(&self) -> Vec<Arc<State>> {
        let mut v: Vec<Arc<State>> = self.states.read().values().cloned().collect();
        v.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        v
    }

    pub fn domain(&self, domain: &str) -> Vec<State> {
        self.filter(|s| s.domain() == domain)
    }

    /// Some entity of `domain` exists (no cloning).
    pub fn has_domain(&self, domain: &str) -> bool {
        self.states.read().keys().any(|k| k.split_once('.').is_some_and(|(d, _)| d == domain))
    }

    /// The distinct domains of the current entities, sorted.
    pub fn domains(&self) -> Vec<String> {
        let map = self.states.read();
        let set: std::collections::BTreeSet<&str> = map.keys().map(|k| split_entity_id(k).map_or("", |(d, _)| d)).collect();
        set.into_iter().map(str::to_owned).collect()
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
        let old = map.get(entity_id);
        if let Some(o) = old {
            if !force_update && o.state == new_state && o.attributes == attributes {
                return State::clone(o);
            }
        }
        let last_changed = match old {
            Some(o) if o.state == new_state => o.last_changed,
            _ => now,
        };
        let st = Arc::new(State {
            entity_id: entity_id.to_owned(),
            state: truncate_state(new_state),
            attributes,
            last_changed,
            last_updated: now,
            context: context.clone(),
        });
        let old = map.insert(entity_id.to_owned(), st.clone());
        self.changes.fetch_add(1, Ordering::Relaxed);
        // Fire while still holding the lock (the broadcast send does not
        // block): concurrent sets of one entity then publish their
        // `state_changed` events in the order the states were applied. The
        // event carries the shared states; its JSON is built lazily, off the lock.
        self.bus.fire(Event::state_changed(StateChange { entity_id: entity_id.to_owned(), old_state: old, new_state: Some(st.clone()) }, context));
        drop(map);
        State::clone(&st)
    }

    /// Restore without firing events (startup).
    pub fn restore(&self, states: Vec<State>) {
        let mut map = self.states.write();
        for s in states {
            map.insert(s.entity_id.clone(), Arc::new(s));
        }
        self.changes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn remove(&self, entity_id: &str, context: Context) -> bool {
        let mut map = self.states.write();
        if let Some(old) = map.remove(entity_id) {
            self.changes.fetch_add(1, Ordering::Relaxed);
            // Under the lock, like `set`, to keep per-entity event order.
            self.bus.fire(Event::state_changed(StateChange { entity_id: entity_id.to_owned(), old_state: Some(old), new_state: None }, context));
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
    use serde_json::{json, Value};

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

    /// The JSON every consumer (websocket, REST, plugins, MCP, recorder) sees for a
    /// `state_changed` event is the same as when `data` was built eagerly with `json!`.
    #[test]
    fn state_changed_wire_format_is_pinned() {
        #[derive(serde::Serialize)]
        struct Legacy<'a> {
            event_type: &'a str,
            data: Value,
            origin: &'a str,
            time_fired: chrono::DateTime<Utc>,
            context: &'a Context,
        }
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        let sm = StateMachine::new(bus);
        let ctx = Context { id: "c1".into(), user_id: Some("u".into()), parent_id: None };
        let mut attrs = Attributes::new();
        attrs.insert("unit_of_measurement".into(), json!("°C"));
        attrs.insert("friendly_name".into(), json!("Hall \"temp\""));
        attrs.insert("nested".into(), json!({"z": [1, 2.5, null], "a": true}));
        let first = sm.set("sensor.t", "20.5", attrs.clone(), false, ctx.clone());
        attrs.insert("extra".into(), json!(1));
        let second = sm.set("sensor.t", "21", attrs, false, ctx.clone());
        sm.remove("sensor.t", ctx.clone());
        let evs: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(evs.len(), 3);
        let legacy = [
            json!({ "entity_id": "sensor.t", "old_state": Option::<State>::None, "new_state": first }),
            json!({ "entity_id": "sensor.t", "old_state": Some(&first), "new_state": second }),
            json!({ "entity_id": "sensor.t", "old_state": second, "new_state": Value::Null }),
        ];
        for (ev, data) in evs.iter().zip(legacy) {
            let legacy = Legacy { event_type: EVENT_STATE_CHANGED, data: data.clone(), origin: "local", time_fired: ev.time_fired, context: &ev.context };
            assert_eq!(serde_json::to_string(&**ev).unwrap(), serde_json::to_string(&legacy).unwrap());
            assert_eq!(&*ev.to_json(), json!(legacy).to_string());
            assert_eq!(json!(**ev), json!(legacy));
            assert_eq!(*ev.data, data);
            // An event built from JSON (plugins, tests) decodes to the same change.
            let back = Event::new(EVENT_STATE_CHANGED, data, ctx.clone());
            let (a, b) = (back.state_change().unwrap(), ev.state_change().unwrap());
            assert_eq!((&a.entity_id, &a.old_state, &a.new_state), (&b.entity_id, &b.old_state, &b.new_state));
            assert_eq!(back.changed_entity_id(), Some("sensor.t"));
            assert_eq!(ev.changed_entity_id(), Some("sensor.t"));
        }
        // Key order and number formatting, byte for byte.
        let ev = Event::state_changed(
            StateChange {
                entity_id: "light.a".into(),
                old_state: None,
                new_state: Some(std::sync::Arc::new(State {
                    entity_id: "light.a".into(),
                    state: "on".into(),
                    attributes: json!({"b": 1.0, "a": "x"}).as_object().cloned().unwrap(),
                    last_changed: "2026-01-02T03:04:05.123456Z".parse().unwrap(),
                    last_updated: "2026-01-02T03:04:05Z".parse().unwrap(),
                    context: Context { id: "c".into(), user_id: None, parent_id: Some("p".into()) },
                })),
            },
            Context { id: "e".into(), user_id: None, parent_id: None },
        );
        let mut ev = ev;
        ev.time_fired = "2026-01-02T03:04:06Z".parse().unwrap();
        assert_eq!(
            &*ev.to_json(),
            r#"{"context":{"id":"e","parent_id":null,"user_id":null},"data":{"entity_id":"light.a","new_state":{"attributes":{"a":"x","b":1.0},"context":{"id":"c","parent_id":"p","user_id":null},"entity_id":"light.a","last_changed":"2026-01-02T03:04:05.123456Z","last_updated":"2026-01-02T03:04:05Z","state":"on"},"old_state":null},"event_type":"state_changed","origin":"local","time_fired":"2026-01-02T03:04:06Z"}"#
        );
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"event_type":"state_changed","data":{"entity_id":"light.a","new_state":{"attributes":{"a":"x","b":1.0},"context":{"id":"c","parent_id":"p","user_id":null},"entity_id":"light.a","last_changed":"2026-01-02T03:04:05.123456Z","last_updated":"2026-01-02T03:04:05Z","state":"on"},"old_state":null},"origin":"local","time_fired":"2026-01-02T03:04:06Z","context":{"id":"e","user_id":null,"parent_id":null}}"#
        );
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
