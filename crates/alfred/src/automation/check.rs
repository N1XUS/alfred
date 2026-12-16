//! Save-time check of automations and scripts against the live home: every
//! service exists, every entity / device / area exists, a service is aimed
//! at entities of its own domain, and the entity supports what is asked
//! (a preset on a thermostat without presets, a position on a cover that
//! only opens and closes, an option a select does not have).
//!
//! [`super::model::validate`] checks the shape; this checks the home. It
//! runs only for saves a person or the assistant makes (editor, REST,
//! `create_automation` / `save_script`), never for imports, undo or the
//! built-in planners: an imported HA automation may name devices that are
//! not added yet, and it must still be kept. Templated values are skipped.

use crate::core::{value_to_list, Hub, State};
use anyhow::{bail, Result};
use serde_json::{Map, Value};

/// Domains whose services act on entities of that domain only.
const ENTITY_DOMAINS: &[&str] = &[
    "light",
    "switch",
    "fan",
    "cover",
    "climate",
    "lock",
    "media_player",
    "vacuum",
    "lawn_mower",
    "input_boolean",
    "input_number",
    "input_select",
    "input_text",
    "input_datetime",
    "input_button",
    "select",
    "number",
    "button",
    "siren",
    "humidifier",
    "water_heater",
    "valve",
    "alarm_control_panel",
    "camera",
    "remote",
    "text",
    "counter",
    "timer",
    "update",
    "scene",
    "automation",
];
/// Most problems listed in one error.
const MAX: usize = 8;

/// Check an automation as a person / the assistant saves it (blueprint resolved first).
pub fn saving(engine: &super::Engine, a: &super::Automation) -> Result<()> {
    let r = engine.resolve(a)?;
    automation(&engine.hub, &r.triggers, &r.conditions, &r.actions)
}

/// Check a script as a person / the assistant saves it (blueprint resolved first).
pub fn saving_script(engine: &super::Engine, s: &super::Script) -> Result<()> {
    let r = engine.resolve_script(s)?;
    script(&engine.hub, &r.sequence)
}

/// Problems in an automation (already resolved from its blueprint, if any).
pub fn automation(hub: &Hub, triggers: &[Value], conditions: &[Value], actions: &[Value]) -> Result<()> {
    let mut c = Checker { hub, problems: vec![] };
    for (i, t) in triggers.iter().enumerate() {
        c.trigger(t, &format!("trigger {}", i + 1));
    }
    for (i, x) in conditions.iter().enumerate() {
        c.condition(x, &format!("condition {}", i + 1));
    }
    c.actions(actions, "action");
    c.finish()
}

/// Problems in a script sequence.
pub fn script(hub: &Hub, sequence: &[Value]) -> Result<()> {
    let mut c = Checker { hub, problems: vec![] };
    c.actions(sequence, "step");
    c.finish()
}

struct Checker<'a> {
    hub: &'a Hub,
    problems: Vec<String>,
}

fn templated(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.contains("{{") || s.contains("{%")) || matches!(v, Value::Object(o) if o.contains_key("!input"))
}

fn as_list(v: Option<&Value>) -> Vec<Value> {
    match v {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(o) => vec![o.clone()],
    }
}

fn names(v: &Value) -> Vec<String> {
    if templated(v) {
        return vec![];
    }
    value_to_list(v).into_iter().filter(|s| !s.contains("{{") && !matches!(s.as_str(), "all" | "none" | "")).collect()
}

fn text(v: &Value) -> String {
    v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())
}

impl Checker<'_> {
    fn add(&mut self, at: &str, msg: String) {
        if !self.problems.iter().any(|p| p.ends_with(&msg)) {
            self.problems.push(format!("{at}: {msg}"));
        }
    }

    fn finish(self) -> Result<()> {
        if self.problems.is_empty() {
            return Ok(());
        }
        let more = self.problems.len().saturating_sub(MAX);
        let mut s = self.problems.into_iter().take(MAX).collect::<Vec<_>>().join("; ");
        if more > 0 {
            s.push_str(&format!("; and {more} more"));
        }
        bail!("{s}")
    }

    /// The entity exists (has a state or is registered) and is not disabled.
    fn entity(&mut self, id: &str, at: &str) -> Option<State> {
        if !id.contains('.') {
            self.add(at, format!("'{id}' is not an entity id (domain.name)"));
            return None;
        }
        let reg = self.hub.registry.entity(id);
        if reg.as_ref().is_some_and(|e| e.disabled) {
            self.add(at, format!("{id} is disabled"));
            return None;
        }
        let st = self.hub.states.get(id);
        if st.is_none() && reg.is_none() {
            self.add(at, format!("there is no {id}{}", self.suggest(id)));
        }
        st
    }

    /// " (did you mean light.kitchen_lamp?)" for a near miss in the same domain.
    fn suggest(&self, id: &str) -> String {
        let (domain, name) = id.split_once('.').unwrap_or(("", id));
        let words: Vec<&str> = name.split('_').filter(|w| w.len() > 2).collect();
        let best = self
            .hub
            .states
            .domain(domain)
            .into_iter()
            .map(|s| s.entity_id)
            .map(|e| (words.iter().filter(|w| e.contains(*w)).count(), e))
            .filter(|(n, _)| *n > 0)
            .max_by_key(|(n, e)| (*n, std::cmp::Reverse(e.len())));
        best.map(|(_, e)| format!(" (did you mean {e}?)")).unwrap_or_default()
    }

    fn entities_in(&mut self, v: Option<&Value>, at: &str) {
        for id in v.map(names).unwrap_or_default() {
            self.entity(&id, at);
        }
    }

    fn trigger(&mut self, t: &Value, at: &str) {
        let Some(o) = t.as_object() else { return };
        let platform = o.get("platform").or_else(|| o.get("trigger")).and_then(Value::as_str).unwrap_or("");
        match platform {
            "state" | "numeric_state" | "zone" | "calendar" => {
                self.entities_in(o.get("entity_id"), at);
                if platform == "zone" {
                    self.entities_in(o.get("zone"), at);
                }
            }
            "device" => self.device_step(o, at),
            _ => {}
        }
    }

    fn condition(&mut self, c: &Value, at: &str) {
        let Some(o) = c.as_object() else { return };
        match o.get("condition").and_then(Value::as_str).unwrap_or("") {
            "state" | "numeric_state" => self.entities_in(o.get("entity_id"), at),
            "zone" => {
                self.entities_in(o.get("entity_id"), at);
                self.entities_in(o.get("zone"), at);
            }
            "device" => self.device_step(o, at),
            "and" | "or" | "not" => {
                for (i, s) in as_list(o.get("conditions")).iter().enumerate() {
                    self.condition(s, &format!("{at}.{}", i + 1));
                }
            }
            _ => {}
        }
    }

    fn device_step(&mut self, o: &Map<String, Value>, at: &str) {
        if let Some(d) = o.get("device_id").and_then(Value::as_str).filter(|d| !d.contains("{{")) {
            if self.hub.registry.device(d).is_none() {
                self.add(at, format!("there is no device '{d}'"));
                return;
            }
            if let Some(e) = o.get("entity_id").and_then(Value::as_str).filter(|e| !e.contains("{{")) {
                if self.entity(e, at).is_some() || self.hub.registry.entity(e).is_some() {
                    let owner = self.hub.registry.entity(e).and_then(|x| x.device_id);
                    if owner.as_deref().is_some_and(|x| x != d) {
                        self.add(at, format!("{e} belongs to another device"));
                    }
                }
            }
        }
    }

    fn actions(&mut self, list: &[Value], path: &str) {
        for (i, a) in list.iter().enumerate() {
            self.action(a, &format!("{path} {}", i + 1));
        }
    }

    fn action(&mut self, a: &Value, at: &str) {
        let Some(o) = a.as_object() else { return };
        if let Some(svc) = o.get("service").or_else(|| o.get("action")).and_then(Value::as_str) {
            self.service(svc, o, at);
        } else if o.contains_key("device_id") && o.contains_key("type") {
            self.device_step(o, at);
            if o.contains_key("entity_id") && o.get("type").and_then(Value::as_str) != Some("notify") {
                if let Ok((domain, service, eid, data)) = super::device::action(o) {
                    if let Some(st) = self.hub.states.get(&eid) {
                        self.supports(&domain, &service, &st, &data, at);
                    }
                }
            }
        }
        if o.contains_key("condition") {
            self.condition(a, at);
        }
        if let Some(sc) = o.get("scene").and_then(Value::as_str).filter(|s| !s.contains("{{")) {
            self.entity(sc, at);
        }
        for (i, t) in as_list(o.get("wait_for_trigger")).iter().enumerate() {
            self.trigger(t, &format!("{at} wait {}", i + 1));
        }
        for (i, ch) in as_list(o.get("choose")).iter().enumerate() {
            for (j, c) in as_list(ch.get("conditions")).iter().enumerate() {
                self.condition(c, &format!("{at} option {} condition {}", i + 1, j + 1));
            }
            self.actions(&as_list(ch.get("sequence")), &format!("{at} option {}", i + 1));
        }
        for (j, c) in as_list(o.get("if")).iter().enumerate() {
            self.condition(c, &format!("{at} if {}", j + 1));
        }
        if let Some(r) = o.get("repeat").and_then(Value::as_object) {
            for k in ["while", "until"] {
                for (j, c) in as_list(r.get(k)).iter().enumerate() {
                    self.condition(c, &format!("{at} {k} {}", j + 1));
                }
            }
            self.actions(&as_list(r.get("sequence")), &format!("{at} repeat"));
        }
        for k in ["then", "else", "default", "sequence", "parallel"] {
            if let Some(v) = o.get(k) {
                self.actions(&as_list(Some(v)), &format!("{at} {k}"));
            }
        }
    }

    fn service(&mut self, svc: &str, o: &Map<String, Value>, at: &str) {
        if svc.contains("{{") {
            return;
        }
        let Some((domain, service)) = svc.split_once('.') else { return };
        // Handled inside the hub itself (fan-out / generic toggle), not registered.
        let built_in = (domain == "homeassistant" && matches!(service, "turn_on" | "turn_off" | "toggle"))
            || (service == "toggle" && crate::core::services::on_off_services(domain).is_some());
        if !built_in && !self.hub.services.has(domain, service) {
            self.add(at, format!("there is no service {svc}"));
            return;
        }
        let data = o.get("data").or_else(|| o.get("data_template")).and_then(Value::as_object).cloned().unwrap_or_default();
        let target = o.get("target").and_then(Value::as_object);
        let mut ids: Vec<String> = vec![];
        for src in [target.and_then(|t| t.get("entity_id")), data.get("entity_id"), o.get("entity_id")] {
            ids.extend(src.map(names).unwrap_or_default());
        }
        for d in target.and_then(|t| t.get("device_id")).map(names).unwrap_or_default() {
            if self.hub.registry.device(&d).is_none() {
                self.add(at, format!("there is no device '{d}'"));
            }
        }
        for a in target.and_then(|t| t.get("area_id")).map(names).unwrap_or_default() {
            if self.hub.registry.area(&a).is_none() {
                self.add(at, format!("there is no area '{a}'"));
            }
        }
        for id in ids {
            let st = self.entity(&id, at);
            let ed = id.split_once('.').map(|(d, _)| d).unwrap_or("");
            if ENTITY_DOMAINS.contains(&domain) && ed != domain && !id.contains("{{") {
                self.add(at, format!("{svc} cannot control {id} (use {ed}.{service} or homeassistant.{service})"));
                continue;
            }
            if let Some(st) = st {
                self.supports(domain, service, &st, &data, at);
            }
        }
    }

    /// The entity can do what the call asks (lists and feature flags it reports).
    fn supports(&mut self, domain: &str, service: &str, st: &State, data: &Map<String, Value>, at: &str) {
        use crate::core::features as f;
        let id = &st.entity_id;
        let feats = st.attributes.get("supported_features").and_then(Value::as_u64);
        let lacks = |bit: u64| feats.is_some_and(|x| x & bit == 0);
        // (data key, list attribute, what) for "value must be one of the entity's list".
        let listed: Option<(&str, &str, &str)> = match (domain, service) {
            ("climate", "set_hvac_mode") => Some(("hvac_mode", "hvac_modes", "mode")),
            ("climate", "set_preset_mode") | ("fan", "set_preset_mode") | ("humidifier", "set_mode") => Some((
                if service == "set_mode" { "mode" } else { "preset_mode" },
                if service == "set_mode" { "available_modes" } else { "preset_modes" },
                "preset",
            )),
            ("climate", "set_fan_mode") => Some(("fan_mode", "fan_modes", "fan mode")),
            ("climate", "set_swing_mode") => Some(("swing_mode", "swing_modes", "swing mode")),
            ("select" | "input_select", "select_option") => Some(("option", "options", "option")),
            ("media_player", "select_source") => Some(("source", "source_list", "source")),
            ("media_player", "select_sound_mode") => Some(("sound_mode", "sound_mode_list", "sound mode")),
            ("light", "turn_on") if data.contains_key("effect") => Some(("effect", "effect_list", "effect")),
            _ => None,
        };
        if let Some((key, list, what)) = listed {
            let opts: Option<Vec<String>> = st.attributes.get(list).and_then(Value::as_array).map(|a| a.iter().map(text).collect());
            let wants_list =
                matches!(list, "preset_modes" | "fan_modes" | "swing_modes" | "effect_list" | "source_list" | "sound_mode_list" | "available_modes");
            match (opts, data.get(key).filter(|v| !templated(v))) {
                (None, _) if wants_list => self.add(at, format!("{id} has no {what}s to pick from ({domain}.{service} will not work)")),
                (Some(o), Some(v)) if !o.contains(&text(v)) => self.add(at, format!("{id} has no {what} '{}' (it has: {})", text(v), o.join(", "))),
                _ => {}
            }
        }
        let missing = match (domain, service) {
            ("cover", "set_cover_position") if lacks(f::cover::SET_POSITION) || (feats.is_none() && !st.attributes.contains_key("current_position")) => {
                Some("cannot move to a position, only open and close")
            }
            ("cover", "set_cover_tilt_position")
                if lacks(f::cover::SET_TILT_POSITION) || (feats.is_none() && !st.attributes.contains_key("current_tilt_position")) =>
            {
                Some("cannot tilt")
            }
            ("cover", "stop_cover") if lacks(f::cover::STOP) => Some("cannot stop midway"),
            ("climate", "set_humidity") if lacks(f::climate::TARGET_HUMIDITY) => Some("cannot set a target humidity"),
            ("climate", "set_temperature") if lacks(f::climate::TARGET_TEMPERATURE) && lacks(f::climate::TARGET_TEMPERATURE_RANGE) => {
                Some("cannot set a target temperature")
            }
            ("climate", "turn_off")
                if lacks(f::climate::TURN_OFF) && !st.attributes.get("hvac_modes").and_then(Value::as_array).is_some_and(|m| m.iter().any(|x| x == "off")) =>
            {
                Some("cannot be turned off")
            }
            ("fan", "oscillate") if lacks(f::fan::OSCILLATE) => Some("cannot oscillate"),
            ("fan", "set_percentage") if lacks(f::fan::SET_SPEED) => Some("has no speed setting"),
            ("light", "turn_on") if data.contains_key("flash") && lacks(f::light::FLASH) => Some("cannot flash"),
            ("light", "turn_on")
                if ["brightness", "brightness_pct", "brightness_step", "brightness_step_pct"].iter().any(|k| data.contains_key(*k))
                    && dims(st) == Some(false) =>
            {
                Some("cannot dim (on/off only)")
            }
            ("light", "turn_on") if ["rgb_color", "hs_color", "xy_color", "color_name"].iter().any(|k| data.contains_key(*k)) && colours(st) == Some(false) => {
                Some("cannot change colour")
            }
            _ => None,
        };
        if let Some(m) = missing {
            self.add(at, format!("{id} {m}"));
        }
        if domain == "climate" && service == "set_temperature" {
            if let Some(t) = data.get("temperature").and_then(Value::as_f64) {
                let (lo, hi) = (st.attributes.get("min_temp").and_then(Value::as_f64), st.attributes.get("max_temp").and_then(Value::as_f64));
                if lo.is_some_and(|l| t < l) || hi.is_some_and(|h| t > h) {
                    self.add(
                        at,
                        format!(
                            "{t}° is outside what {id} accepts ({}–{}°)",
                            lo.map(|x| x.to_string()).unwrap_or_default(),
                            hi.map(|x| x.to_string()).unwrap_or_default()
                        ),
                    );
                }
            }
        }
    }
}

/// Whether a light dims, from `supported_color_modes` (None: unknown).
fn dims(st: &State) -> Option<bool> {
    let m = st.attributes.get("supported_color_modes")?.as_array()?;
    Some(!m.iter().all(|x| x == "onoff"))
}

fn colours(st: &State) -> Option<bool> {
    let m = st.attributes.get("supported_color_modes")?.as_array()?;
    Some(m.iter().any(|x| matches!(x.as_str(), Some("hs" | "rgb" | "rgbw" | "rgbww" | "xy"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;
    use crate::core::Context;
    use serde_json::json;
    use std::sync::Arc;

    fn hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        let st = |h: &Hub, id: &str, state: &str, a: Value| h.set_state(id, state, a.as_object().cloned().unwrap(), Context::new());
        st(&h, "light.kitchen_lamp", "off", json!({"supported_color_modes": ["onoff"]}));
        st(&h, "switch.kettle", "off", json!({}));
        st(&h, "climate.bedroom_trv", "heat", json!({"hvac_modes": ["off", "heat"], "min_temp": 5, "max_temp": 30, "supported_features": 1 | 128}));
        st(&h, "cover.blind", "open", json!({"supported_features": 1 | 2}));
        st(&h, "binary_sensor.door", "off", json!({}));
        (h, d)
    }

    fn err(h: &Hub, actions: Value) -> String {
        automation(h, &[], &[], actions.as_array().unwrap()).err().map(|e| e.to_string()).unwrap_or_default()
    }

    #[test]
    fn catches_what_the_home_cannot_do() {
        let (h, _d) = hub();
        assert_eq!(err(&h, json!([{"service": "light.turn_on", "target": {"entity_id": "light.kitchen_lamp"}}])), "");
        let e = err(&h, json!([{"service": "climate.open_valve", "target": {"entity_id": "climate.bedroom_trv"}}]));
        assert_eq!(e, "action 1: there is no service climate.open_valve");
        let e = err(&h, json!([{"service": "climate.set_preset_mode", "target": {"entity_id": "climate.bedroom_trv"}, "data": {"preset_mode": "boost"}}]));
        assert!(e.contains("climate.bedroom_trv has no presets to pick from"), "{e}");
        let e = err(&h, json!([{"service": "climate.set_hvac_mode", "target": {"entity_id": "climate.bedroom_trv"}, "data": {"hvac_mode": "cool"}}]));
        assert!(e.contains("has no mode 'cool' (it has: off, heat)"), "{e}");
        let e = err(&h, json!([{"service": "climate.set_temperature", "entity_id": "climate.bedroom_trv", "data": {"temperature": 40}}]));
        assert!(e.contains("40° is outside what climate.bedroom_trv accepts (5–30°)"), "{e}");
        let e = err(&h, json!([{"service": "cover.set_cover_position", "target": {"entity_id": "cover.blind"}, "data": {"position": 50}}]));
        assert!(e.contains("cover.blind cannot move to a position"), "{e}");
        let e = err(&h, json!([{"service": "light.turn_on", "target": {"entity_id": "light.kitchen_lamp"}, "data": {"brightness_pct": 40}}]));
        assert!(e.contains("cannot dim"), "{e}");
        let e = err(&h, json!([{"service": "light.turn_on", "target": {"entity_id": "switch.kettle"}}]));
        assert!(e.contains("light.turn_on cannot control switch.kettle (use switch.turn_on or homeassistant.turn_on)"), "{e}");
        assert_eq!(err(&h, json!([{"service": "homeassistant.turn_on", "target": {"entity_id": ["switch.kettle", "light.kitchen_lamp"]}}])), "");
        let e = err(&h, json!([{"service": "light.turn_on", "target": {"entity_id": "light.kitchen"}}]));
        assert!(e.contains("there is no light.kitchen (did you mean light.kitchen_lamp?)"), "{e}");
        // Nested steps, templates skipped, triggers and conditions checked.
        let e = err(
            &h,
            json!([{"if": [{"condition": "state", "entity_id": "binary_sensor.window", "state": "on"}], "then": [{"service": "switch.turn_on", "entity_id": "{{ target }}"}]}]),
        );
        assert_eq!(e, "action 1 if 1: there is no binary_sensor.window");
        let e = automation(&h, &[json!({"platform": "state", "entity_id": "binary_sensor.dor"})], &[], &[]).unwrap_err().to_string();
        assert!(e.starts_with("trigger 1: there is no binary_sensor.dor"), "{e}");
        let e = script(&h, &[json!({"device_id": "nope", "domain": "light", "entity_id": "light.kitchen_lamp", "type": "turn_on"})]).unwrap_err().to_string();
        assert_eq!(e, "step 1: there is no device 'nope'");
    }
}
