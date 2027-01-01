//! Which steps of a run need a fresh step-up from away (unlock, disarm, open an entry):
//! checked before a caller's script / scene / manual automation run starts, so the app
//! can ask for the password instead of the run failing halfway (#44), and before such
//! steps are saved. What a template picks is only known at run time, so a templated
//! target or service counts whenever it could unlock, disarm or open something.

use super::blueprint::{self, Blueprint};
use super::engine::{scene_calls, Engine, EVENT_TAG_SCANNED};
use super::model::{parse_trigger, Trigger};
use crate::auth::perm::{acting_service, call_targets, opening, step_up_action, with_members};
use crate::core::{slugify, split_entity_id, value_to_list, Target, EVENT_STATE_CHANGED};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

impl Engine {
    /// The first step in `steps` (nested blocks, called scripts, scenes and automations
    /// included) that needs step-up from away, as `domain.service`.
    pub fn first_step_up(&self, steps: &[Value]) -> Option<String> {
        let mut seen = HashSet::new();
        steps.iter().find_map(|s| self.step_up_in(s, &mut seen))
    }

    /// The first call of scene `id` that needs step-up from away.
    pub fn scene_step_up(&self, id: &str) -> Option<String> {
        self.scene_in(id, &mut HashSet::new())
    }

    /// The first call these scene entities (`id → state`) make that needs step-up.
    pub fn entities_step_up(&self, entities: &Map<String, Value>) -> Option<String> {
        self.entities_in(entities, &mut HashSet::new())
    }

    /// The first step needing step-up among the automations / scripts using this
    /// blueprint's path, were it replaced by `bp`.
    pub fn blueprint_step_up(&self, bp: &Blueprint) -> Option<String> {
        let users = self.blueprint_users(&bp.domain, &bp.path);
        let (autos, scripts) = self.stored();
        let autos = autos.iter().filter(|a| bp.domain == "automation" && users.contains(&a.id));
        let scripts = scripts.iter().filter(|s| bp.domain != "automation" && users.contains(&s.id));
        autos
            .filter_map(|a| blueprint::instantiate_automation(Some(&self.hub), bp, a).ok())
            .map(|a| a.actions)
            .chain(scripts.filter_map(|s| blueprint::instantiate_script(Some(&self.hub), bp, s).ok()).map(|s| s.sequence))
            .find_map(|steps| self.first_step_up(&steps))
    }

    fn scene_in(&self, id: &str, seen: &mut HashSet<String>) -> Option<String> {
        let id = id.trim_start_matches("scene.");
        if !seen.insert(format!("scene.{id}")) {
            return None;
        }
        let scene = self.scenes().into_iter().find(|s| s.id == id || slugify(&s.id) == id)?;
        self.entities_in(&scene.entities, seen)
    }

    fn entities_in(&self, entities: &Map<String, Value>, seen: &mut HashSet<String>) -> Option<String> {
        for (e, _) in entities.iter().filter(|(_, v)| has_template(v)) {
            if could_open(domain_of(e), "") {
                return Some(format!("scene state of {e}"));
            }
            if let Some(r) = self.started(e, seen) {
                return Some(r);
            }
        }
        scene_calls(&self.hub, entities).into_iter().find_map(|(domain, service, eid, _)| {
            if self.opens(std::slice::from_ref(&eid), &domain, &service) {
                return Some(format!("{domain}.{service}"));
            }
            // A scene can also start scripts, other scenes and automations.
            matches!(service.as_str(), "turn_on" | "toggle" | "trigger").then(|| self.started(&eid, seen)).flatten()
        })
    }

    /// Does `service` on one of `ids` unlock, disarm or open something? Members of a group
    /// count: its services fan out to them, whatever the group itself looks like.
    fn opens(&self, ids: &[String], domain: &str, service: &str) -> bool {
        with_members(&self.hub, ids).iter().any(|e| step_up_action(e, acting_service(domain, service, e), self.hub.states.get(e).as_ref()))
    }

    /// What starting the script, scene or automation `entity_id` runs.
    fn started(&self, entity_id: &str, seen: &mut HashSet<String>) -> Option<String> {
        match split_entity_id(entity_id)? {
            ("script", id) => self.script_step_up(id, seen),
            ("scene", id) => self.scene_in(id, seen),
            ("automation", id) => self.automation_step_up(id, seen),
            _ => None,
        }
    }

    fn step_up_in(&self, step: &Value, seen: &mut HashSet<String>) -> Option<String> {
        let o = match step {
            Value::Array(a) => return a.iter().find_map(|s| self.step_up_in(s, seen)),
            Value::Object(o) => o,
            _ => return None,
        };
        // Which key of a step counts is the runner's business: everything it could run is
        // judged, so a harmless key cannot hide another one.
        for svc in ["service", "action"].iter().filter_map(|k| o.get(*k)?.as_str()) {
            if let Some(r) = self.service_step_up(o, svc, seen) {
                return Some(r);
            }
        }
        match device_step(o) {
            Err(what) => return Some(what),
            Ok(Some(step)) => {
                if let Some(r) = self.step_up_in(&step, seen) {
                    return Some(r);
                }
            }
            Ok(None) => {}
        }
        if let Some(sc) = o.get("scene").and_then(Value::as_str) {
            if let Some(r) = if is_template(sc) { self.any_scene(seen) } else { self.scene_in(sc, seen) } {
                return Some(r);
            }
        }
        if let Some(r) = o.get("event").and_then(Value::as_str).and_then(|ev| self.event_step_up(ev, seen)) {
            return Some(r);
        }
        if let Some(r) = o.get("repeat").and_then(|r| r.get("sequence")).and_then(|s| self.step_up_in(s, seen)) {
            return Some(r);
        }
        // choose options are {conditions, sequence} objects: recursion reaches their sequence.
        ["choose", "default", "then", "else", "parallel", "sequence"].iter().filter_map(|k| o.get(*k)).find_map(|v| self.step_up_in(v, seen))
    }

    /// A service step `svc`: what it does itself, then what it starts.
    fn service_step_up(&self, o: &Map<String, Value>, svc: &str, seen: &mut HashSet<String>) -> Option<String> {
        let hub = &self.hub;
        let templated = templated_target(o);
        if is_template(svc) {
            // `light.turn_{{ … }}` stays in its domain; anything else could be any service.
            let fixed = svc.split('{').next().unwrap_or("");
            let Some((domain, _)) = fixed.split_once('.') else { return Some(svc.to_owned()) };
            if could_open(domain, "") || domain == "homeassistant" {
                return Some(svc.to_owned());
            }
            return match domain {
                "script" => self.any_script(seen),
                "scene" => self.any_scene(seen),
                "automation" => self.any_automation(seen),
                _ => None,
            };
        }
        let (domain, service) = svc.split_once('.')?;
        if templated && (could_open(domain, service) || (domain == "homeassistant" && matches!(service, "turn_on" | "turn_off" | "toggle"))) {
            return Some(svc.to_owned());
        }
        let mut target = literal_area_device(o);
        target.entity_id = literal_ids(o);
        let acted = call_targets(hub, domain, service, &target);
        if self.opens(&acted, domain, service) {
            return Some(svc.to_owned());
        }
        if (domain, service) == ("device", "replace") {
            let mut data = scopes(o);
            if o.get("data").is_some_and(has_template) || data.any(|d| !crate::auth::perm::replaced_entries(hub, domain, service, d).is_empty()) {
                return Some(svc.to_owned());
            }
        }
        if domain == "scene" && matches!(service, "apply" | "create") {
            return self.ad_hoc_scene(o, service, seen).map(|_| svc.to_owned());
        }
        let starts = matches!(service, "turn_on" | "toggle");
        // Scripts it starts run their own steps; scenes apply their states; automations
        // it triggers (or switches on, for their next trigger) run their actions.
        if domain == "script" && !matches!(service, "turn_on" | "turn_off" | "toggle" | "reload") {
            return self.script_step_up(service, seen);
        }
        if templated {
            match domain {
                "script" if starts => return self.any_script(seen),
                "scene" if starts => return self.any_scene(seen),
                "automation" if starts || service == "trigger" => return self.any_automation(seen),
                _ => {}
            }
        }
        acted.iter().find_map(|e| match split_entity_id(e)? {
            ("script" | "scene" | "automation", _) if starts => self.started(e, seen),
            ("automation", _) if domain == "automation" && service == "trigger" => self.started(e, seen),
            _ => None,
        })
    }

    fn script_step_up(&self, id: &str, seen: &mut HashSet<String>) -> Option<String> {
        if !seen.insert(format!("script.{id}")) {
            return None;
        }
        let sc = self.scripts().into_iter().find(|x| x.id == id)?;
        self.resolve_script(&sc).ok()?.sequence.iter().find_map(|s| self.step_up_in(s, seen))
    }

    fn automation_step_up(&self, object_id: &str, seen: &mut HashSet<String>) -> Option<String> {
        if !seen.insert(format!("automation.{object_id}")) {
            return None;
        }
        let a = self.list().into_iter().find(|a| slugify(&a.id) == object_id)?;
        self.resolve(&a).ok()?.actions.iter().find_map(|s| self.step_up_in(s, seen))
    }

    fn any_script(&self, seen: &mut HashSet<String>) -> Option<String> {
        self.scripts().iter().find_map(|s| self.script_step_up(&s.id, seen))
    }

    fn any_scene(&self, seen: &mut HashSet<String>) -> Option<String> {
        self.scenes().iter().find_map(|s| self.scene_in(&s.id, seen))
    }

    fn any_automation(&self, seen: &mut HashSet<String>) -> Option<String> {
        self.list().iter().find_map(|a| self.automation_step_up(&slugify(&a.id), seen))
    }

    /// An event step starts the automations listening for it.
    fn event_step_up(&self, event: &str, seen: &mut HashSet<String>) -> Option<String> {
        self.list().iter().filter(|a| a.triggers.iter().any(|t| hears(t, event))).find_map(|a| self.automation_step_up(&slugify(&a.id), seen))
    }

    /// `scene.apply` (states given in the step) and `scene.create` (a snapshot, applied later).
    fn ad_hoc_scene(&self, o: &Map<String, Value>, service: &str, seen: &mut HashSet<String>) -> Option<String> {
        for data in ["data", "data_template"].iter().filter_map(|k| o.get(*k)) {
            if data.is_string() && has_template(data) {
                return Some("scene".into());
            }
            if service == "create" {
                let ids = data.get("snapshot_entities").map(value_to_list).unwrap_or_default();
                let opens = |e: &String| {
                    let st = self.hub.states.get(e);
                    is_template(e) || ["unlock", "disarm", "open_cover"].iter().any(|s| step_up_action(e, s, st.as_ref()))
                };
                if ids.iter().any(opens) {
                    return Some("scene".into());
                }
            }
            match data.get("entities") {
                Some(Value::Object(m)) => {
                    if let Some(r) = self.entities_in(m, seen) {
                        return Some(r);
                    }
                }
                Some(v) if has_template(v) => return Some("scene".into()),
                _ => {}
            }
        }
        None
    }
}

/// Would an event of this type start this trigger? State and system events can only be
/// told apart by their data, so a step firing one counts for every other kind.
fn hears(trigger: &Value, event: &str) -> bool {
    let any = is_template(event);
    match parse_trigger(trigger) {
        Ok(Trigger::Event { event_type, .. }) => any || event_type.iter().any(|t| t == "*" || t == event),
        Ok(Trigger::Tag { .. }) => any || event == EVENT_TAG_SCANNED,
        Ok(_) => any || [EVENT_STATE_CHANGED, crate::core::EVENT_WEBHOOK, crate::core::EVENT_MQTT_MESSAGE].contains(&event),
        Err(_) => false,
    }
}

fn domain_of(entity_id: &str) -> &str {
    split_entity_id(entity_id).map_or("", |(d, _)| d)
}

/// Could `service` of `domain` unlock, disarm or open something, whatever it acts on?
/// (An empty service: one only known at run time.)
fn could_open(domain: &str, service: &str) -> bool {
    match domain {
        "lock" => service != "lock",
        "alarm_control_panel" => !service.starts_with("alarm_arm"),
        "cover" | "valve" => opening(service),
        _ => false,
    }
}

/// The service step a device action (`{device_id, type, entity_id?, …}`) amounts to, worked
/// out as the runner does: from the entity or the device, never from its `domain`, which is
/// only a label. `Err(what)`: it could open something, known only when it runs.
pub(crate) fn device_step(o: &Map<String, Value>) -> Result<Option<Value>, String> {
    let (Some(device), Some(kind)) = (o.get("device_id"), o.get("type").and_then(Value::as_str)) else { return Ok(None) };
    let label = o.get("domain").and_then(Value::as_str).unwrap_or("device");
    let unknown = || Err(format!("{label}.{kind}"));
    let may_open = ["open", "unlock", "disarm", "position"].iter().any(|k| kind.contains(k));
    if is_template(kind) || is_template(label) {
        return unknown();
    }
    if kind == "notify" {
        return Ok(Some(json!({ "action": "notify.notify" })));
    }
    if let Some(entity) = o.get("entity_id") {
        return match super::device::action(o) {
            _ if has_template(entity) => may_open.then(unknown).unwrap_or(Ok(None)),
            Ok((domain, service, id, data)) => Ok(Some(json!({ "action": format!("{domain}.{service}"), "target": { "entity_id": id }, "data": data }))),
            Err(_) => may_open.then(unknown).unwrap_or(Ok(None)),
        };
    }
    match kind {
        "turn_on" | "turn_off" | "toggle" => Ok(Some(json!({ "action": format!("homeassistant.{kind}"), "target": { "device_id": device } }))),
        _ => may_open.then(unknown).unwrap_or(Ok(None)),
    }
}

fn is_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

/// Keys that pick what a step acts on.
const TARGET_KEYS: [&str; 5] = ["entity_id", "device_id", "area_id", "floor_id", "label_id"];

/// Any string inside `v` is a Jinja template.
pub(crate) fn has_template(v: &Value) -> bool {
    match v {
        Value::String(s) => is_template(s),
        Value::Array(a) => a.iter().any(has_template),
        Value::Object(o) => o.values().any(has_template),
        _ => false,
    }
}

/// The step's target (`target`, top-level or `data` entity / device / area / floor /
/// label ids, or a whole templated `data`) is a template, so what it acts on is only
/// known at run time.
pub(crate) fn templated_target(o: &Map<String, Value>) -> bool {
    let keys = |m: &Value| TARGET_KEYS.iter().any(|k| m.get(*k).is_some_and(has_template));
    o.get("target").is_some_and(has_template)
        || TARGET_KEYS.iter().any(|k| o.get(*k).is_some_and(has_template))
        || ["data", "data_template"].iter().filter_map(|k| o.get(*k)).any(|d| (d.is_string() && has_template(d)) || keys(d))
}

fn literal(v: &Value) -> Vec<String> {
    value_to_list(v).into_iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty() && !is_template(x)).collect()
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
