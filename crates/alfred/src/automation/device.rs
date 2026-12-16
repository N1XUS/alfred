//! Device automations (HA `device` triggers, conditions and actions):
//! ready-made "Hall sensor detects motion" / "Lamp is on" / "Turn on Lamp"
//! steps for a picked device, listed from its entities.
//!
//! One table per entity domain drives both sides: [`catalog`] lists what a
//! device offers (with the extra fields each needs), and [`trigger`] /
//! [`condition`] / [`action`] turn a saved step into the plain state /
//! numeric_state / service-call form the engine already runs. A device step
//! is `{platform|condition: device, device_id, domain, entity_id, type, ...}`
//! (HA's shape), so automations imported from HA keep working.
//!
//! MQTT (`device_automation` discovery) and Bluetooth button triggers stay
//! event-based ([`super::model::parse_trigger`]); MQTT ones are listed here too.

use super::model::{parse_duration, NumRef, Trigger};
use crate::core::{Hub, State};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

/// Domains that switch on and off.
const TOGGLE: &[&str] = &["light", "switch", "fan", "input_boolean", "siren", "humidifier", "remote"];

/// (trigger type, condition type, state, trigger phrase, condition phrase)
type Row = (&'static str, &'static str, &'static str, &'static str, &'static str);

const ON_OFF: &[Row] = &[("turned_on", "is_on", "on", "turns on", "is on"), ("turned_off", "is_off", "off", "turns off", "is off")];
const COVER: &[Row] = &[
    ("opened", "is_open", "open", "opens", "is open"),
    ("closed", "is_closed", "closed", "closes", "is closed"),
    ("opening", "is_opening", "opening", "starts opening", "is opening"),
    ("closing", "is_closing", "closing", "starts closing", "is closing"),
];
const LOCK: &[Row] = &[
    ("locked", "is_locked", "locked", "locks", "is locked"),
    ("unlocked", "is_unlocked", "unlocked", "unlocks", "is unlocked"),
    ("locking", "is_locking", "locking", "starts locking", "is locking"),
    ("unlocking", "is_unlocking", "unlocking", "starts unlocking", "is unlocking"),
    ("jammed", "is_jammed", "jammed", "jams", "is jammed"),
    ("opened", "is_open", "open", "opens", "is open"),
];
const MEDIA: &[Row] = &[
    ("turned_on", "is_on", "on", "turns on", "is on"),
    ("turned_off", "is_off", "off", "turns off", "is off"),
    ("playing", "is_playing", "playing", "starts playing", "is playing"),
    ("paused", "is_paused", "paused", "pauses", "is paused"),
    ("idle", "is_idle", "idle", "goes idle", "is idle"),
    ("buffering", "is_buffering", "buffering", "starts buffering", "is buffering"),
];
const VACUUM: &[Row] = &[
    ("cleaning", "is_cleaning", "cleaning", "starts cleaning", "is cleaning"),
    ("docked", "is_docked", "docked", "docks", "is docked"),
    ("returning", "is_returning", "returning", "heads back to the dock", "is heading back"),
];
const MOWER: &[Row] = &[
    ("mowing", "is_mowing", "mowing", "starts mowing", "is mowing"),
    ("docked", "is_docked", "docked", "docks", "is docked"),
    ("error", "is_error", "error", "reports an error", "has an error"),
];
const ALARM: &[Row] = &[
    ("disarmed", "is_disarmed", "disarmed", "is disarmed", "is disarmed"),
    ("armed_home", "is_armed_home", "armed_home", "is armed (home)", "is armed (home)"),
    ("armed_away", "is_armed_away", "armed_away", "is armed (away)", "is armed (away)"),
    ("armed_night", "is_armed_night", "armed_night", "is armed (night)", "is armed (night)"),
    ("armed_vacation", "is_armed_vacation", "armed_vacation", "is armed (vacation)", "is armed (vacation)"),
    ("triggered", "is_triggered", "triggered", "goes off", "is going off"),
];
const TRACKER: &[Row] = &[("enters", "is_home", "home", "arrives home", "is home"), ("leaves", "is_not_home", "not_home", "leaves home", "is away")];

fn rows(domain: &str) -> &'static [Row] {
    match domain {
        d if TOGGLE.contains(&d) => ON_OFF,
        "cover" | "valve" => COVER,
        "lock" => LOCK,
        "media_player" => MEDIA,
        "vacuum" => VACUUM,
        "lawn_mower" => MOWER,
        "alarm_control_panel" => ALARM,
        "device_tracker" | "person" => TRACKER,
        _ => &[],
    }
}

/// binary_sensor device class → (on type, off type, on/off trigger phrase, on/off condition phrase).
type BinRow = (&'static str, &'static str, &'static str, &'static str, &'static str, &'static str, &'static str);
const BINARY: &[BinRow] = &[
    ("motion", "motion", "no_motion", "starts detecting motion", "stops detecting motion", "detects motion", "detects no motion"),
    ("occupancy", "occupied", "not_occupied", "becomes occupied", "becomes clear", "is occupied", "is clear"),
    ("presence", "present", "not_present", "detects presence", "detects nobody", "detects presence", "detects nobody"),
    ("door", "opened", "not_opened", "opens", "closes", "is open", "is closed"),
    ("garage_door", "opened", "not_opened", "opens", "closes", "is open", "is closed"),
    ("window", "opened", "not_opened", "opens", "closes", "is open", "is closed"),
    ("opening", "opened", "not_opened", "opens", "closes", "is open", "is closed"),
    ("moisture", "moist", "not_moist", "detects water", "becomes dry", "detects water", "is dry"),
    ("smoke", "smoke", "no_smoke", "detects smoke", "stops detecting smoke", "detects smoke", "detects no smoke"),
    ("gas", "gas", "no_gas", "detects gas", "stops detecting gas", "detects gas", "detects no gas"),
    ("carbon_monoxide", "co", "no_co", "detects carbon monoxide", "stops detecting carbon monoxide", "detects carbon monoxide", "detects no carbon monoxide"),
    ("battery", "bat_low", "not_bat_low", "reports a low battery", "reports a normal battery", "has a low battery", "has a normal battery"),
    ("battery_charging", "charging", "not_charging", "starts charging", "stops charging", "is charging", "is not charging"),
    ("cold", "cold", "not_cold", "becomes cold", "stops being cold", "is cold", "is not cold"),
    ("heat", "hot", "not_hot", "becomes hot", "stops being hot", "is hot", "is not hot"),
    ("connectivity", "connected", "not_connected", "connects", "disconnects", "is connected", "is disconnected"),
    ("light", "light", "no_light", "detects light", "detects darkness", "detects light", "detects darkness"),
    ("lock", "not_locked", "locked", "unlocks", "locks", "is unlocked", "is locked"),
    ("moving", "moving", "not_moving", "starts moving", "stops moving", "is moving", "is still"),
    ("plug", "plugged_in", "not_plugged_in", "is plugged in", "is unplugged", "is plugged in", "is unplugged"),
    ("power", "powered", "not_powered", "gets power", "loses power", "has power", "has no power"),
    ("problem", "problem", "no_problem", "reports a problem", "reports no problem", "has a problem", "has no problem"),
    ("running", "running", "not_running", "starts running", "stops running", "is running", "is not running"),
    ("safety", "unsafe", "not_unsafe", "becomes unsafe", "becomes safe", "is unsafe", "is safe"),
    ("sound", "sound", "no_sound", "detects sound", "stops detecting sound", "detects sound", "detects no sound"),
    ("tamper", "tampered", "not_tampered", "detects tampering", "stops detecting tampering", "is tampered with", "is not tampered with"),
    ("update", "update", "no_update", "has an update", "is up to date", "has an update", "is up to date"),
    ("vibration", "vibration", "no_vibration", "detects vibration", "stops detecting vibration", "detects vibration", "detects no vibration"),
];
const BINARY_DEFAULT: BinRow = ("", "turned_on", "turned_off", "turns on", "turns off", "is on", "is off");

fn binary_row(st: Option<&State>) -> BinRow {
    let dc = st.and_then(|s| s.attributes.get("device_class")).and_then(Value::as_str).unwrap_or("");
    BINARY.iter().find(|r| r.0 == dc).copied().unwrap_or(BINARY_DEFAULT)
}

/// Binary sensor type → `on` / `off`, across all device classes.
fn binary_state(kind: &str) -> Option<&'static str> {
    let k = kind.strip_prefix("is_").unwrap_or(kind);
    for r in BINARY.iter().chain(std::iter::once(&BINARY_DEFAULT)) {
        if r.1 == k {
            return Some("on");
        }
        if r.2 == k {
            return Some("off");
        }
    }
    None
}

/// Numeric sensor device class → (type, noun).
const NUMERIC: &[(&str, &str, &str)] = &[
    ("temperature", "temperature", "temperature"),
    ("humidity", "humidity", "humidity"),
    ("battery", "battery_level", "battery level"),
    ("illuminance", "illuminance", "light level"),
    ("power", "power", "power"),
    ("energy", "energy", "energy"),
    ("pressure", "pressure", "pressure"),
    ("atmospheric_pressure", "pressure", "pressure"),
    ("carbon_dioxide", "carbon_dioxide", "CO₂ level"),
    ("pm25", "pm25", "PM2.5 level"),
    ("voltage", "voltage", "voltage"),
    ("current", "current", "current"),
    ("moisture", "moisture", "moisture"),
    ("signal_strength", "signal_strength", "signal strength"),
    ("gas", "gas", "gas level"),
    ("volatile_organic_compounds", "volatile_organic_compounds", "VOC level"),
];

fn numeric_noun(st: &State) -> (&'static str, &'static str) {
    let dc = st.attributes.get("device_class").and_then(Value::as_str).unwrap_or("");
    NUMERIC.iter().find(|r| r.0 == dc).map(|r| (r.1, r.2)).unwrap_or(("value", "value"))
}

fn is_numeric(st: &State) -> bool {
    st.attributes.contains_key("unit_of_measurement") || st.attributes.get("state_class").is_some() || st.state.parse::<f64>().is_ok()
}

// ------------------------------------------------------------------ fields

fn f_for() -> Value {
    json!({ "name": "for", "label": "For at least", "kind": "duration" })
}
fn f_num(name: &str, label: &str, unit: Option<&Value>) -> Value {
    json!({ "name": name, "label": label, "kind": "number", "unit": unit })
}
fn f_select(name: &str, label: &str, options: Vec<Value>, required: bool) -> Value {
    json!({ "name": name, "label": label, "kind": "select", "options": options, "required": required })
}
fn f_pct(name: &str, label: &str) -> Value {
    json!({ "name": name, "label": label, "kind": "percent" })
}
fn opts(st: &State, attr: &str) -> Vec<Value> {
    st.attributes.get(attr).and_then(Value::as_array).cloned().unwrap_or_default()
}

// ------------------------------------------------------------------ catalog

fn display_name(hub: &Hub, entity_id: &str, st: Option<&State>) -> String {
    hub.registry
        .entity(entity_id)
        .and_then(|e| e.name)
        .or_else(|| st.and_then(|s| s.attributes.get("friendly_name")).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| entity_id.to_owned())
}

struct Entry {
    label: String,
    kind: String,
    extra: Map<String, Value>,
    fields: Vec<Value>,
}

fn entry(label: String, kind: impl Into<String>) -> Entry {
    Entry { label, kind: kind.into(), extra: Map::new(), fields: vec![] }
}

impl Entry {
    fn fields(mut self, f: Vec<Value>) -> Self {
        self.fields = f;
        self
    }
    fn sub(mut self, s: &str) -> Self {
        self.extra.insert("subtype".into(), json!(s));
        self
    }
}

fn entity_triggers(name: &str, domain: &str, st: Option<&State>) -> Vec<Entry> {
    let mut out = vec![];
    match domain {
        "binary_sensor" => {
            let r = binary_row(st);
            out.push(entry(format!("{name} {}", r.3), r.1).fields(vec![f_for()]));
            out.push(entry(format!("{name} {}", r.4), r.2).fields(vec![f_for()]));
        }
        "sensor" => match st {
            Some(s) if is_numeric(s) => {
                let (t, noun) = numeric_noun(s);
                let unit = s.attributes.get("unit_of_measurement");
                out.push(entry(format!("{name} {noun} changes"), t).fields(vec![f_num("above", "Above", unit), f_num("below", "Below", unit), f_for()]));
            }
            _ => {
                let mut f = vec![];
                if let Some(s) = st.filter(|s| s.attributes.get("options").is_some()) {
                    f.push(f_select("to", "Changes to", opts(s, "options"), false));
                }
                out.push(entry(format!("{name} changes"), "changed_states").fields(f));
            }
        },
        "climate" => {
            if let Some(s) = st {
                out.push(
                    entry(format!("{name} changes mode"), "hvac_mode_changed").fields(vec![f_select("to", "To mode", opts(s, "hvac_modes"), false), f_for()]),
                );
                let unit = json!("°");
                if s.attributes.contains_key("current_temperature") {
                    out.push(entry(format!("{name} room temperature changes"), "current_temperature_changed").fields(vec![
                        f_num("above", "Above", Some(&unit)),
                        f_num("below", "Below", Some(&unit)),
                        f_for(),
                    ]));
                }
                if s.attributes.contains_key("current_humidity") {
                    out.push(entry(format!("{name} room humidity changes"), "current_humidity_changed").fields(vec![
                        f_num("above", "Above", Some(&json!("%"))),
                        f_num("below", "Below", Some(&json!("%"))),
                        f_for(),
                    ]));
                }
            }
        }
        "button" | "input_button" => out.push(entry(format!("{name} is pressed"), "pressed")),
        "event" => {
            for t in st.map(|s| opts(s, "event_types")).unwrap_or_default().iter().filter_map(Value::as_str) {
                out.push(entry(format!("{name}: {}", t.replace('_', " ")), "event").sub(t));
            }
        }
        "device_tracker" | "person" => {
            for (t, _, _, p, _) in TRACKER {
                out.push(entry(format!("{name} {p}"), *t));
            }
        }
        d => {
            for (t, _, _, p, _) in rows(d) {
                out.push(entry(format!("{name} {p}"), *t).fields(vec![f_for()]));
            }
            if !rows(d).is_empty() {
                out.push(entry(format!("{name} changes"), "changed_states").fields(vec![f_for()]));
            }
        }
    }
    out
}

fn entity_conditions(name: &str, domain: &str, st: Option<&State>) -> Vec<Entry> {
    let mut out = vec![];
    match domain {
        "binary_sensor" => {
            let r = binary_row(st);
            out.push(entry(format!("{name} {}", r.5), format!("is_{}", r.1)).fields(vec![f_for()]));
            out.push(entry(format!("{name} {}", r.6), format!("is_{}", r.2)).fields(vec![f_for()]));
        }
        "sensor" => {
            if let Some(s) = st.filter(|s| is_numeric(s)) {
                let (t, noun) = numeric_noun(s);
                let unit = s.attributes.get("unit_of_measurement");
                out.push(entry(format!("{name} {noun} is"), format!("is_{t}")).fields(vec![f_num("above", "Above", unit), f_num("below", "Below", unit)]));
            }
        }
        "climate" => {
            if let Some(s) = st {
                out.push(entry(format!("{name} is in mode"), "is_hvac_mode").fields(vec![f_select("hvac_mode", "Mode", opts(s, "hvac_modes"), true)]));
                if s.attributes.get("preset_modes").is_some() {
                    out.push(entry(format!("{name} is on preset"), "is_preset_mode").fields(vec![f_select(
                        "preset_mode",
                        "Preset",
                        opts(s, "preset_modes"),
                        true,
                    )]));
                }
            }
        }
        d => {
            for (_, c, _, _, p) in rows(d) {
                let f = if matches!(d, "device_tracker" | "person") { vec![] } else { vec![f_for()] };
                out.push(entry(format!("{name} {p}"), *c).fields(f));
            }
        }
    }
    out
}

fn entity_actions(name: &str, domain: &str, st: Option<&State>) -> Vec<Entry> {
    let mut out = vec![];
    let mut add = |label: String, t: &str, f: Vec<Value>| out.push(entry(label, t).fields(f));
    match domain {
        "light" => {
            add(format!("Turn on {name}"), "turn_on", vec![f_pct("brightness_pct", "Brightness")]);
            add(format!("Turn off {name}"), "turn_off", vec![]);
            add(format!("Toggle {name}"), "toggle", vec![]);
            add(format!("Brighten {name}"), "brightness_increase", vec![]);
            add(format!("Dim {name}"), "brightness_decrease", vec![]);
            add(format!("Flash {name}"), "flash", vec![]);
        }
        d if TOGGLE.contains(&d) => {
            add(format!("Turn on {name}"), "turn_on", vec![]);
            add(format!("Turn off {name}"), "turn_off", vec![]);
            add(format!("Toggle {name}"), "toggle", vec![]);
        }
        "cover" => {
            add(format!("Open {name}"), "open", vec![]);
            add(format!("Close {name}"), "close", vec![]);
            add(format!("Stop {name}"), "stop", vec![]);
            if st.is_some_and(|s| s.attributes.contains_key("current_position")) {
                add(format!("Move {name} to a position"), "set_position", vec![f_pct("position", "Position (100 = open)")]);
            }
        }
        "lock" => {
            add(format!("Lock {name}"), "lock", vec![]);
            add(format!("Unlock {name}"), "unlock", vec![]);
        }
        "climate" => {
            if let Some(s) = st {
                add(format!("Set {name} mode"), "set_hvac_mode", vec![f_select("hvac_mode", "Mode", opts(s, "hvac_modes"), true)]);
                if s.attributes.get("preset_modes").is_some() {
                    add(format!("Set {name} preset"), "set_preset_mode", vec![f_select("preset_mode", "Preset", opts(s, "preset_modes"), true)]);
                }
                add(
                    format!("Set {name} temperature"),
                    "set_temperature",
                    vec![json!({ "name": "temperature", "label": "Temperature", "kind": "number", "unit": "°", "required": true })],
                );
            }
        }
        "media_player" => {
            add(format!("Turn on {name}"), "turn_on", vec![]);
            add(format!("Turn off {name}"), "turn_off", vec![]);
            add(format!("Play {name}"), "play", vec![]);
            add(format!("Pause {name}"), "pause", vec![]);
            add(format!("Stop {name}"), "stop", vec![]);
            add(format!("Next track on {name}"), "next_track", vec![]);
            add(format!("Set {name} volume"), "set_volume", vec![f_pct("volume_pct", "Volume")]);
        }
        "vacuum" => {
            add(format!("Start {name}"), "clean", vec![]);
            add(format!("Send {name} to the dock"), "dock", vec![]);
        }
        "lawn_mower" => {
            add(format!("Start {name}"), "start_mowing", vec![]);
            add(format!("Send {name} to the dock"), "dock", vec![]);
        }
        "button" | "input_button" => add(format!("Press {name}"), "press", vec![]),
        "alarm_control_panel" => {
            let code = json!({ "name": "code", "label": "Code (if the panel needs one)", "kind": "text" });
            add(format!("Arm {name} (away)"), "arm_away", vec![code.clone()]);
            add(format!("Arm {name} (home)"), "arm_home", vec![code.clone()]);
            add(format!("Arm {name} (night)"), "arm_night", vec![code.clone()]);
            add(format!("Disarm {name}"), "disarm", vec![code]);
        }
        _ => {}
    }
    out
}

/// What a device offers: `{triggers, conditions, actions}`, each
/// `[{label, entity_id, config, fields}]`. `config` is the step to save
/// (plus the user's `fields` values); entries follow the device's entities.
pub fn catalog(hub: &Hub, device_id: &str) -> Option<Value> {
    let dev = hub.registry.device(device_id)?;
    let mut ents: Vec<_> = hub.registry.entities_of_device(device_id).into_iter().filter_map(|id| hub.registry.entity(&id)).filter(|e| !e.disabled).collect();
    // Main entities first, diagnostic ones (battery, signal) after.
    ents.sort_by_key(|e| (e.hidden, e.entity_id.starts_with("sensor."), e.entity_id.clone()));
    let mut out = json!({ "device_id": device_id, "device": dev.name, "triggers": [], "conditions": [], "actions": [] });
    for e in &ents {
        let Some((domain, _)) = e.entity_id.split_once('.') else { continue };
        let st = hub.states.get(&e.entity_id);
        let name = display_name(hub, &e.entity_id, st.as_ref());
        // In the editor the device is already picked: options drop its name.
        let short = short_name(&dev.name, &name);
        for (key, list, opts, head) in [
            ("triggers", entity_triggers(&name, domain, st.as_ref()), entity_triggers(&short, domain, st.as_ref()), Some("platform")),
            ("conditions", entity_conditions(&name, domain, st.as_ref()), entity_conditions(&short, domain, st.as_ref()), Some("condition")),
            ("actions", entity_actions(&name, domain, st.as_ref()), entity_actions(&short, domain, st.as_ref()), None),
        ] {
            for (en, op) in list.into_iter().zip(opts) {
                let mut cfg = Map::new();
                if let Some(h) = head {
                    cfg.insert(h.into(), json!("device"));
                }
                cfg.insert("device_id".into(), json!(device_id));
                cfg.insert("domain".into(), json!(domain));
                cfg.insert("entity_id".into(), json!(e.entity_id));
                cfg.insert("type".into(), json!(en.kind));
                cfg.extend(en.extra);
                out[key]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({ "label": en.label, "option": tidy(&op.label), "entity_id": e.entity_id, "config": cfg, "fields": en.fields }));
            }
        }
    }
    // Remote / button presses announced over MQTT (Zigbee2MQTT and co.).
    for t in crate::integrations::mqtt::device_triggers(device_id) {
        let (ty, sub) = (t["type"].as_str().unwrap_or_default(), t["subtype"].as_str().unwrap_or_default());
        out["triggers"].as_array_mut().unwrap().push(json!({
            "label": format!("{} sends {}", dev.name, sub.replace('_', " ")),
            "entity_id": null,
            "config": { "platform": "device", "domain": "mqtt", "device_id": device_id, "type": ty, "subtype": sub },
            "fields": [],
        }));
    }
    // Phone notifications (mobile app).
    let notify = format!("mobile_app_{}", crate::core::slugify(&dev.name));
    if hub.services.has("notify", &notify) {
        out["actions"].as_array_mut().unwrap().push(json!({
            "label": format!("Send a notification to {}", dev.name),
            "entity_id": null,
            "config": { "device_id": device_id, "domain": "mobile_app", "type": "notify" },
            "fields": [{ "name": "message", "label": "Message", "kind": "text", "required": true }, { "name": "title", "label": "Title", "kind": "text" }],
        }));
    }
    Some(out)
}

/// Entity name without the device's name in front ("Hall sensor motion" on
/// "Hall sensor" → "motion"; the device's own main entity → "").
fn short_name(device: &str, entity: &str) -> String {
    let (d, e) = (device.trim(), entity.trim());
    match e.get(..d.len()) {
        Some(head) if head.eq_ignore_ascii_case(d) => e[d.len()..].trim_start_matches([' ', ':', '-']).trim().to_owned(),
        _ => e.to_owned(),
    }
}

/// Collapse the gaps an empty name leaves and capitalise ("Turn on ", " turns on" → "Turn on", "Turns on").
fn tidy(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

// ------------------------------------------------------------------ expansion

fn str_of<'a>(o: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    o.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn entity_of(o: &Map<String, Value>) -> Result<(String, String)> {
    let e = str_of(o, "entity_id").ok_or_else(|| anyhow!("device step needs entity_id (pick it again from the device)"))?;
    let (d, _) = e.split_once('.').ok_or_else(|| anyhow!("invalid entity_id '{e}'"))?;
    Ok((e.to_owned(), d.to_owned()))
}

fn num(v: Option<&Value>) -> Option<NumRef> {
    match v? {
        Value::Number(n) => n.as_f64().map(NumRef::Num),
        Value::String(s) if !s.trim().is_empty() => s.trim().parse().ok().map(NumRef::Num),
        _ => None,
    }
}

/// A device trigger (entity based) → the engine's own trigger.
pub fn trigger(o: &Map<String, Value>) -> Result<Trigger> {
    let (eid, domain) = entity_of(o)?;
    let kind = str_of(o, "type").ok_or_else(|| anyhow!("device trigger needs type"))?;
    let r#for = o.get("for").filter(|v| !v.is_null() && v.as_str() != Some("")).map(parse_duration).transpose()?;
    let state = |to: Option<Vec<String>>, attribute: Option<String>| Trigger::State { entity_ids: vec![eid.clone()], from: None, to, attribute, r#for };
    let numeric = |attribute: Option<String>| -> Result<Trigger> {
        let (above, below) = (num(o.get("above")), num(o.get("below")));
        if above.is_none() && below.is_none() {
            return Ok(Trigger::State { entity_ids: vec![eid.clone()], from: None, to: None, attribute, r#for });
        }
        Ok(Trigger::NumericState { entity_ids: vec![eid.clone()], attribute, above, below, value_template: None, r#for })
    };
    let to_opt = str_of(o, "to").map(|t| vec![t.to_owned()]);
    Ok(match (domain.as_str(), kind) {
        ("binary_sensor", k) => state(Some(vec![binary_state(k).ok_or_else(|| anyhow!("unknown binary_sensor trigger '{k}'"))?.to_owned()]), None),
        ("sensor", "changed_states") => state(to_opt, None),
        ("sensor", _) => numeric(None)?,
        ("climate", "hvac_mode_changed") => state(to_opt, None),
        ("climate", "current_temperature_changed") => numeric(Some("current_temperature".into()))?,
        ("climate", "current_humidity_changed") => numeric(Some("current_humidity".into()))?,
        ("button" | "input_button", "pressed") => state(None, None),
        ("event", "event") => {
            Trigger::EntityEvent { entity_id: eid.clone(), event_types: str_of(o, "subtype").map(|s| vec![s.to_owned()]).unwrap_or_default() }
        }
        ("device_tracker" | "person", k @ ("enters" | "leaves")) => Trigger::Zone {
            entity_ids: vec![eid.clone()],
            zone: str_of(o, "zone").unwrap_or("zone.home").to_owned(),
            event: if k == "enters" { "enter" } else { "leave" }.into(),
        },
        (d, "changed_states") if !rows(d).is_empty() => state(None, None),
        (d, k) => {
            let row = rows(d).iter().find(|r| r.0 == k).ok_or_else(|| anyhow!("{d} devices have no '{k}' trigger"))?;
            state(Some(vec![row.2.to_owned()]), None)
        }
    })
}

/// A device condition → a plain `state` / `numeric_state` condition.
pub fn condition(o: &Map<String, Value>) -> Result<Value> {
    let (eid, domain) = entity_of(o)?;
    let kind = str_of(o, "type").ok_or_else(|| anyhow!("device condition needs type"))?;
    let mut c = Map::new();
    c.insert("entity_id".into(), json!(eid));
    if let Some(f) = o.get("for").filter(|v| !v.is_null() && v.as_str() != Some("")) {
        c.insert("for".into(), f.clone());
    }
    let state = |mut c: Map<String, Value>, s: &str| {
        c.insert("condition".into(), json!("state"));
        c.insert("state".into(), json!(s));
        Value::Object(c)
    };
    Ok(match (domain.as_str(), kind) {
        ("binary_sensor", k) => state(c, binary_state(k).ok_or_else(|| anyhow!("unknown binary_sensor condition '{k}'"))?),
        ("sensor", _) => {
            c.remove("for");
            c.insert("condition".into(), json!("numeric_state"));
            let mut any = false;
            for k in ["above", "below"] {
                if let Some(NumRef::Num(n)) = num(o.get(k)) {
                    c.insert(k.into(), json!(n));
                    any = true;
                }
            }
            if !any {
                bail!("sensor condition needs above or below");
            }
            Value::Object(c)
        }
        ("climate", "is_hvac_mode") => state(c, str_of(o, "hvac_mode").ok_or_else(|| anyhow!("pick a mode"))?),
        ("climate", "is_preset_mode") => {
            c.insert("attribute".into(), json!("preset_mode"));
            state(c, str_of(o, "preset_mode").ok_or_else(|| anyhow!("pick a preset"))?)
        }
        (d, k) => {
            let row = rows(d).iter().find(|r| r.1 == k).ok_or_else(|| anyhow!("{d} devices have no '{k}' condition"))?;
            state(c, row.2)
        }
    })
}

/// A device action → (domain, service, entity_id, data). `notify` (mobile
/// app) and entity-less turn_on/off stay in [`super::actions`].
pub fn action(o: &Map<String, Value>) -> Result<(String, String, String, Map<String, Value>)> {
    let (eid, domain) = entity_of(o)?;
    let kind = str_of(o, "type").ok_or_else(|| anyhow!("device action needs type"))?;
    let mut data = Map::new();
    let mut copy = |k: &str, to: &str| {
        if let Some(v) = o.get(k).filter(|v| !v.is_null() && v.as_str() != Some("")) {
            data.insert(to.into(), v.clone());
        }
    };
    let svc: &str = match (domain.as_str(), kind) {
        ("light", "turn_on") => {
            copy("brightness_pct", "brightness_pct");
            "turn_on"
        }
        ("light", "brightness_increase") => {
            data.insert("brightness_step_pct".into(), json!(10));
            "turn_on"
        }
        ("light", "brightness_decrease") => {
            data.insert("brightness_step_pct".into(), json!(-10));
            "turn_on"
        }
        ("light", "flash") => {
            data.insert("flash".into(), json!("short"));
            "turn_on"
        }
        (d, k @ ("turn_on" | "turn_off" | "toggle")) if TOGGLE.contains(&d) || d == "media_player" => k,
        ("cover", "open") => "open_cover",
        ("cover", "close") => "close_cover",
        ("cover", "stop") => "stop_cover",
        ("cover", "set_position") => {
            copy("position", "position");
            "set_cover_position"
        }
        ("lock", k @ ("lock" | "unlock" | "open")) => k,
        ("climate", "set_hvac_mode") => {
            copy("hvac_mode", "hvac_mode");
            "set_hvac_mode"
        }
        ("climate", "set_preset_mode") => {
            copy("preset_mode", "preset_mode");
            "set_preset_mode"
        }
        ("climate", "set_temperature") => {
            copy("temperature", "temperature");
            "set_temperature"
        }
        ("media_player", "play") => "media_play",
        ("media_player", "pause") => "media_pause",
        ("media_player", "stop") => "media_stop",
        ("media_player", "next_track") => "media_next_track",
        ("media_player", "set_volume") => {
            let pct = o.get("volume_pct").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("set a volume"))?;
            data.insert("volume_level".into(), json!((pct / 100.0).clamp(0.0, 1.0)));
            "volume_set"
        }
        ("vacuum", "clean") => "start",
        ("vacuum", "dock") | ("lawn_mower", "dock") => {
            if domain == "vacuum" {
                "return_to_base"
            } else {
                "dock"
            }
        }
        ("lawn_mower", "start_mowing") => "start_mowing",
        ("button" | "input_button", "press") => "press",
        ("alarm_control_panel", k @ ("arm_away" | "arm_home" | "arm_night" | "disarm")) => {
            copy("code", "code");
            match k {
                "arm_away" => "alarm_arm_away",
                "arm_home" => "alarm_arm_home",
                "arm_night" => "alarm_arm_night",
                _ => "alarm_disarm",
            }
        }
        (d, k) => bail!("{d} devices have no '{k}' action"),
    };
    Ok((domain, svc.to_owned(), eid, data))
}

/// Readable text for a device step ("Hall sensor detects motion").
pub fn describe(hub: &Hub, o: &Map<String, Value>, what: &str) -> Option<String> {
    let eid = str_of(o, "entity_id")?;
    let (domain, _) = eid.split_once('.')?;
    let kind = str_of(o, "type")?;
    let st = hub.states.get(eid);
    let name = display_name(hub, eid, st.as_ref());
    let list = match what {
        "trigger" => entity_triggers(&name, domain, st.as_ref()),
        "condition" => entity_conditions(&name, domain, st.as_ref()),
        _ => entity_actions(&name, domain, st.as_ref()),
    };
    let sub = str_of(o, "subtype");
    let e = list.into_iter().find(|e| e.kind == kind && e.extra.get("subtype").and_then(Value::as_str) == sub)?;
    let mut s = e.label;
    for (k, word) in [
        ("above", "above"),
        ("below", "below"),
        ("to", "to"),
        ("hvac_mode", ""),
        ("preset_mode", ""),
        ("brightness_pct", "at"),
        ("position", "to"),
        ("temperature", "to"),
    ] {
        if let Some(v) = o.get(k).filter(|v| !v.is_null() && v.as_str() != Some("")) {
            let v = v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string());
            let unit = if matches!(k, "brightness_pct" | "position") { "%" } else { "" };
            s = if word.is_empty() { format!("{s} {v}") } else { format!("{s} {word} {v}{unit}") };
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::registry::Device;
    use crate::core::storage::Storage;
    use crate::core::Context;

    fn o(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn expands_triggers_conditions_and_actions() {
        let t =
            trigger(&o(json!({"platform": "device", "domain": "binary_sensor", "entity_id": "binary_sensor.hall", "type": "no_motion", "for": "00:05:00"})))
                .unwrap();
        assert!(matches!(t, Trigger::State { ref to, r#for: Some(d), .. } if to.as_deref() == Some(&["off".to_owned()][..]) && d.as_secs() == 300));
        let t = trigger(&o(json!({"domain": "sensor", "entity_id": "sensor.t", "type": "temperature", "above": "21.5"}))).unwrap();
        assert!(matches!(t, Trigger::NumericState { above: Some(NumRef::Num(a)), below: None, .. } if a == 21.5));
        let t = trigger(&o(json!({"domain": "cover", "entity_id": "cover.c", "type": "opening"}))).unwrap();
        assert!(matches!(t, Trigger::State { ref to, .. } if to.as_deref() == Some(&["opening".to_owned()][..])));
        assert!(
            matches!(trigger(&o(json!({"domain": "device_tracker", "entity_id": "device_tracker.p", "type": "leaves"}))).unwrap(), Trigger::Zone { ref event, ref zone, .. } if event == "leave" && zone == "zone.home")
        );
        assert!(trigger(&o(json!({"domain": "light", "entity_id": "light.l", "type": "melts"}))).is_err());

        assert_eq!(
            condition(&o(json!({"domain": "light", "entity_id": "light.l", "type": "is_off"}))).unwrap(),
            json!({"condition": "state", "entity_id": "light.l", "state": "off"})
        );
        assert_eq!(
            condition(&o(json!({"domain": "binary_sensor", "entity_id": "binary_sensor.d", "type": "is_not_opened", "for": 60}))).unwrap()["state"],
            "off"
        );
        assert_eq!(
            condition(&o(json!({"domain": "sensor", "entity_id": "sensor.h", "type": "is_humidity", "below": 40}))).unwrap(),
            json!({"condition": "numeric_state", "entity_id": "sensor.h", "below": 40.0})
        );
        assert!(condition(&o(json!({"domain": "sensor", "entity_id": "sensor.h", "type": "is_humidity"}))).is_err());

        let (d, s, e, data) = action(&o(json!({"domain": "light", "entity_id": "light.l", "type": "turn_on", "brightness_pct": 40}))).unwrap();
        assert_eq!((d.as_str(), s.as_str(), e.as_str(), &data["brightness_pct"]), ("light", "turn_on", "light.l", &json!(40)));
        assert_eq!(action(&o(json!({"domain": "cover", "entity_id": "cover.c", "type": "set_position", "position": 30}))).unwrap().1, "set_cover_position");
        assert_eq!(action(&o(json!({"domain": "vacuum", "entity_id": "vacuum.v", "type": "dock"}))).unwrap().1, "return_to_base");
        assert_eq!(
            action(&o(json!({"domain": "media_player", "entity_id": "media_player.tv", "type": "set_volume", "volume_pct": 25}))).unwrap().3["volume_level"],
            0.25
        );
    }

    #[test]
    fn catalog_follows_the_device_entities() {
        let (s, d) = Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let dev = hub.registry.upsert_device(Device { id: "dev1".into(), name: "Hall sensor".into(), ..Default::default() });
        for (eid, uid, state, attrs) in [
            ("binary_sensor.hall_motion", "m", "off", json!({"friendly_name": "Hall motion", "device_class": "motion"})),
            ("sensor.hall_temperature", "t", "20.5", json!({"friendly_name": "Hall temperature", "device_class": "temperature", "unit_of_measurement": "°C"})),
        ] {
            hub.registry.get_or_create_entity("test", Some(uid), eid, Some(dev.id.clone()), None);
            hub.set_state(eid, state, attrs.as_object().unwrap().clone(), Context::new());
        }
        let c = catalog(&hub, "dev1").unwrap();
        let labels = |k: &str| c[k].as_array().unwrap().iter().map(|e| e["label"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(labels("triggers"), ["Hall motion starts detecting motion", "Hall motion stops detecting motion", "Hall temperature temperature changes"]);
        assert_eq!(labels("conditions"), ["Hall motion detects motion", "Hall motion detects no motion", "Hall temperature temperature is"]);
        assert!(labels("actions").is_empty());
        let opts: Vec<&str> = c["triggers"].as_array().unwrap().iter().map(|e| e["option"].as_str().unwrap()).collect();
        assert_eq!(
            opts,
            ["Hall motion starts detecting motion", "Hall motion stops detecting motion", "Hall temperature temperature changes"],
            "entity names do not start with the device name"
        );
        assert_eq!((short_name("Bedroom Radiator", "Bedroom Radiator"), short_name("Hall sensor", "Hall sensor motion")), (String::new(), "motion".to_owned()));
        assert_eq!(tidy(&format!("{} room temperature changes", "")), "Room temperature changes");
        assert_eq!(tidy("Turn on "), "Turn on");
        let t = &c["triggers"][0];
        assert_eq!(
            t["config"],
            json!({"platform": "device", "device_id": "dev1", "domain": "binary_sensor", "entity_id": "binary_sensor.hall_motion", "type": "motion"})
        );
        assert_eq!(c["triggers"][2]["fields"][0]["unit"], "°C");
        // Every listed step expands.
        for k in ["triggers", "conditions"] {
            for e in c[k].as_array().unwrap() {
                let mut cfg = e["config"].as_object().unwrap().clone();
                cfg.insert("above".into(), json!(1));
                if k == "triggers" {
                    trigger(&cfg).unwrap();
                } else {
                    condition(&cfg).unwrap();
                }
            }
        }
        let d = describe(&hub, &o(json!({"entity_id": "sensor.hall_temperature", "type": "temperature", "above": 22})), "trigger").unwrap();
        assert_eq!(d, "Hall temperature temperature changes above 22");
        assert!(catalog(&hub, "nope").is_none());
    }
}
