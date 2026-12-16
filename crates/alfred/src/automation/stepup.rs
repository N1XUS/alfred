//! Which steps of a run need a fresh step-up from away (unlock, disarm, open an entry):
//! checked before a caller's script / scene / manual automation run starts, so the app
//! can ask for the password instead of the run failing halfway (#44). Literal targets
//! only: a templated target is still checked when its step runs.

use super::engine::{scene_calls, Engine};
use crate::auth::perm::{acted_on, step_up_action};
use crate::core::{split_entity_id, value_to_list, Target};
use serde_json::{Map, Value};
use std::collections::HashSet;

impl Engine {
    /// The first step in `steps` (nested blocks, called scripts and scenes included)
    /// that needs step-up from away, as `domain.service`.
    pub fn first_step_up(&self, steps: &[Value]) -> Option<String> {
        let mut seen = HashSet::new();
        steps.iter().find_map(|s| self.step_up_in(s, &mut seen))
    }

    /// The first call of scene `id` that needs step-up from away.
    pub fn scene_step_up(&self, id: &str) -> Option<String> {
        let id = id.trim_start_matches("scene.");
        let scene = self.scenes().into_iter().find(|s| s.id == id)?;
        scene_calls(&self.hub, &scene.entities)
            .into_iter()
            .find(|(_, service, eid, _)| step_up_action(eid, service, self.hub.states.get(eid).as_ref()))
            .map(|(d, s, _, _)| format!("{d}.{s}"))
    }

    fn step_up_in(&self, step: &Value, seen: &mut HashSet<String>) -> Option<String> {
        let o = match step {
            Value::Array(a) => return a.iter().find_map(|s| self.step_up_in(s, seen)),
            Value::Object(o) => o,
            _ => return None,
        };
        let hub = &self.hub;
        if let Some(svc) = o.get("service").or_else(|| o.get("action")).and_then(Value::as_str) {
            let (domain, service) = svc.split_once('.')?;
            let explicit = literal_ids(o);
            let expanded = hub.resolve_target(&literal_area_device(o));
            let acted = acted_on(hub, domain, service, &explicit, &expanded);
            if acted.iter().any(|e| step_up_action(e, service, hub.states.get(e).as_ref())) {
                return Some(svc.to_owned());
            }
            let starts = matches!(service, "turn_on" | "toggle");
            // Scripts it starts run their own steps; scenes apply their states.
            let mut scripts: Vec<String> =
                acted.iter().filter(|_| starts || domain == "script").filter_map(|e| e.strip_prefix("script.")).map(str::to_owned).collect();
            if domain == "script" && !matches!(service, "turn_on" | "turn_off" | "toggle" | "reload") {
                scripts.push(service.to_owned());
            }
            for id in scripts {
                if seen.insert(id.clone()) {
                    let seq =
                        self.scripts().into_iter().find(|x| x.id == id).and_then(|x| self.resolve_script(&x).ok()).map(|x| x.sequence).unwrap_or_default();
                    if let Some(r) = seq.iter().find_map(|s| self.step_up_in(s, seen)) {
                        return Some(r);
                    }
                }
            }
            if starts || domain == "scene" {
                if let Some(r) = acted.iter().filter(|e| e.starts_with("scene.")).find_map(|e| self.scene_step_up(e)) {
                    return Some(r);
                }
            }
            return None;
        }
        // Device action {device_id, domain, type, entity_id?}.
        if let (Some(domain), Some(kind)) = (o.get("domain").and_then(Value::as_str), o.get("type").and_then(Value::as_str)) {
            if o.contains_key("device_id") {
                let ids = literal_ids(o);
                let ids = if ids.is_empty() { hub.resolve_target(&literal_area_device(o)) } else { ids };
                if ids.iter().filter(|e| split_entity_id(e).is_some_and(|(d, _)| d == domain)).any(|e| step_up_action(e, kind, hub.states.get(e).as_ref())) {
                    return Some(format!("{domain}.{kind}"));
                }
                return None;
            }
        }
        if let Some(sc) = o.get("scene").and_then(Value::as_str) {
            return self.scene_step_up(sc);
        }
        if let Some(r) = o.get("repeat").and_then(|r| r.get("sequence")).and_then(|s| self.step_up_in(s, seen)) {
            return Some(r);
        }
        // choose options are {conditions, sequence} objects: recursion reaches their sequence.
        ["choose", "default", "then", "else", "parallel", "sequence"].iter().filter_map(|k| o.get(*k)).find_map(|v| self.step_up_in(v, seen))
    }
}

fn literal(v: &Value) -> Vec<String> {
    value_to_list(v).into_iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty() && !x.contains("{{") && !x.contains("{%")).collect()
}

/// Scopes a step names its targets in: the step itself, `target`, `data`, `data_template`.
fn scopes(o: &Map<String, Value>) -> impl Iterator<Item = &Map<String, Value>> {
    std::iter::once(o).chain(["target", "data", "data_template"].into_iter().filter_map(|k| o.get(k).and_then(Value::as_object)))
}

fn literal_ids(o: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = scopes(o).filter_map(|m| m.get("entity_id")).flat_map(literal).collect();
    out.dedup();
    out
}

fn literal_area_device(o: &Map<String, Value>) -> Target {
    let mut t = Target::default();
    for m in scopes(o) {
        if let Some(v) = m.get("area_id") {
            t.area_id.extend(literal(v));
        }
        if let Some(v) = m.get("device_id") {
            t.device_id.extend(literal(v));
        }
    }
    t
}
