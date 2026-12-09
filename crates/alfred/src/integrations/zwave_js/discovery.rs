//! Z-Wave value → entity mapping (the subset of HA's `zwave_js` discovery
//! schemas covering common devices), state rendering and the `set_value`
//! commands that implement entity services.

use super::model::*;
use crate::core::Attributes;
use crate::integrations::mqtt::discovery::{hs_to_rgb, rgb_to_hs, xy_to_rgb};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnRule {
    /// Notification variables: anything but 0 ("idle").
    NonZero,
    /// Door state: 22 = "Window/door is open".
    Equals(i64),
    /// Booleans.
    Truthy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Switch,
    Light { rgb: bool, white: bool },
    Cover,
    Fan,
    Garage,
    Lock,
    Climate,
    Siren,
    Sensor { device_class: Option<&'static str>, unit: Option<String>, state_class: Option<&'static str>, diagnostic: bool },
    /// A notification variable without a binary meaning: state = state label.
    EnumSensor,
    Binary { device_class: Option<&'static str>, on: OnRule, diagnostic: bool },
}

/// One entity of a node.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    /// Unique within the node (the primary value key).
    pub key: String,
    pub domain: &'static str,
    pub kind: Kind,
    pub endpoint: u16,
    /// Key of the primary value in `Node::values`.
    pub primary: String,
    pub name: String,
}

/// A `node.set_value` to send.
#[derive(Debug, Clone, PartialEq)]
pub struct SetValue {
    pub id: ValueId,
    pub value: Value,
    pub options: Option<Value>,
}

fn sv(id: &ValueId, value: Value) -> SetValue {
    SetValue { id: id.clone(), value, options: None }
}

fn lc(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// Multilevel Switch on this endpoint drives a cover / fan / light?
fn multilevel_domain(node: &Node, ep: u16) -> &'static str {
    let c = node.class_of(ep);
    let (g, s) = (lc(&c.generic), lc(&c.specific));
    if g.contains("window covering") || s.contains("motor") || s.contains("blind") || s.contains("shade") || s.contains("curtain") {
        "cover"
    } else if s.contains("fan") || g.contains("fan") {
        "fan"
    } else {
        "light"
    }
}

pub fn norm_unit(u: &str) -> String {
    match u {
        "Lux" | "lux" => "lx".into(),
        "Watt" => "W".into(),
        "m3" => "m³".into(),
        other => other.to_owned(),
    }
}

/// Device class + state class for a sensor value.
pub fn sensor_class(z: &ZValue) -> (Option<&'static str>, Option<&'static str>) {
    let unit = z.unit().map(norm_unit).unwrap_or_default();
    let label = lc(&format!("{} {}", z.id.prop(), z.label()));
    if z.id.cc == CC_METER {
        let meter_type = z.cc_specific("meterType").unwrap_or(1);
        return match unit.as_str() {
            "kWh" | "Wh" => (Some("energy"), Some("total_increasing")),
            "W" => (Some("power"), Some("measurement")),
            "V" => (Some("voltage"), Some("measurement")),
            "A" => (Some("current"), Some("measurement")),
            "m³" | "ft³" | "US gallons" if meter_type == 2 => (Some("gas"), Some("total_increasing")),
            "m³" | "ft³" | "US gallons" => (Some("water"), Some("total_increasing")),
            "" => (None, Some("measurement")),
            _ => (None, Some("total_increasing")),
        };
    }
    let dc = match unit.as_str() {
        "°C" | "°F" if label.contains("temperature") => Some("temperature"),
        "°C" | "°F" => Some("temperature"),
        "%" if label.contains("humidity") => Some("humidity"),
        "%" if label.contains("battery") => Some("battery"),
        "lx" => Some("illuminance"),
        "W" => Some("power"),
        "V" => Some("voltage"),
        "A" => Some("current"),
        "kWh" => Some("energy"),
        "ppm" if label.contains("co2") || label.contains("carbon dioxide") => Some("carbon_dioxide"),
        "ppm" if label.contains("carbon monoxide") => Some("carbon_monoxide"),
        "kPa" | "hPa" | "Pa" | "inHg" | "mbar" => Some("pressure"),
        "dB" | "dBA" => Some("sound_pressure"),
        "µg/m³" if label.contains("pm2") => Some("pm25"),
        "µg/m³" if label.contains("pm10") => Some("pm10"),
        _ if label.contains("ultraviolet") || label.contains("uv") => None,
        _ => None,
    };
    let sc = if dc == Some("energy") { Some("total_increasing") } else { Some("measurement") };
    (dc, sc)
}

/// Notification CC variable → binary sensor meaning (HA's notification schemas, simplified).
pub fn notification_binary(z: &ZValue) -> Option<(Option<&'static str>, OnRule)> {
    let ty = lc(&z.id.prop());
    let var = lc(&format!("{} {}", z.property_key_name, z.id.pkey()));
    if var.contains("door state") {
        return Some((Some("door"), OnRule::Equals(22)));
    }
    if var.contains("motion sensor") {
        return Some((Some("motion"), OnRule::NonZero));
    }
    if var.contains("cover status") || var.contains("tamper") {
        return Some((Some("tamper"), OnRule::NonZero));
    }
    let dc = match ty.as_str() {
        "water alarm" if var.contains("sensor status") || var.contains("leak") => Some("moisture"),
        "smoke alarm" if var.contains("sensor status") || var.contains("alarm status") => Some("smoke"),
        "co alarm" if var.contains("sensor status") => Some("carbon_monoxide"),
        "co2 alarm" if var.contains("sensor status") => Some("gas"),
        "heat alarm" if var.contains("sensor status") || var.contains("alarm status") => Some("heat"),
        "home security" if var.contains("sensor status") => Some("safety"),
        "gas alarm" => Some("gas"),
        _ => return None,
    };
    Some((dc, OnRule::NonZero))
}

fn binary_sensor_class(prop: &str) -> Option<&'static str> {
    let p = lc(prop);
    Some(match () {
        _ if p.contains("motion") => "motion",
        _ if p.contains("door") || p.contains("window") => "door",
        _ if p.contains("water") => "moisture",
        _ if p.contains("smoke") => "smoke",
        _ if p.contains("co2") => "gas",
        _ if p.contains("co") => "carbon_monoxide",
        _ if p.contains("tamper") => "tamper",
        _ if p.contains("heat") => "heat",
        _ if p.contains("freeze") => "cold",
        _ => return None,
    })
}

fn ep_suffix(node: &Node, ep: u16) -> String {
    let multi = node.values.values().any(|v| v.id.endpoint > 0);
    if ep > 0 && multi {
        format!(" ({ep})")
    } else {
        String::new()
    }
}

/// Entities of a node. The controller node has none.
pub fn discover(node: &Node) -> Vec<Spec> {
    if node.is_controller {
        return vec![];
    }
    let base = node.display_name();
    let mut out: Vec<Spec> = vec![];
    let mut push = |domain: &'static str, kind: Kind, z: &ZValue, name: String| {
        if out.iter().any(|s| s.domain == domain && s.endpoint == z.id.endpoint && s.key == z.id.key()) {
            return;
        }
        out.push(Spec { key: z.id.key(), domain, kind, endpoint: z.id.endpoint, primary: z.id.key(), name });
    };
    let mut climate_eps: Vec<u16> = vec![];
    for z in node.values.values() {
        let ep = z.id.endpoint;
        let prop = z.id.prop();
        let main_name = format!("{base}{}", ep_suffix(node, ep));
        let sub_name = |l: &str| format!("{base}{} {l}", ep_suffix(node, ep));
        match (z.id.cc, prop.as_str()) {
            (CC_BINARY_SWITCH, "currentValue") => push("switch", Kind::Switch, z, main_name),
            (CC_MULTILEVEL_SWITCH, "currentValue") => match multilevel_domain(node, ep) {
                "cover" => push("cover", Kind::Cover, z, main_name),
                "fan" => push("fan", Kind::Fan, z, main_name),
                _ => {
                    let color = node.get(CC_COLOR_SWITCH, ep, "currentColor").and_then(|c| c.value.as_object().cloned()).unwrap_or_default();
                    let rgb = ["red", "green", "blue"].iter().all(|k| color.contains_key(*k));
                    let white = color.contains_key("warmWhite") && color.contains_key("coldWhite");
                    push("light", Kind::Light { rgb, white }, z, main_name)
                }
            },
            (CC_BARRIER_OPERATOR, "currentState") => push("cover", Kind::Garage, z, main_name),
            (CC_DOOR_LOCK, "currentMode") => push("lock", Kind::Lock, z, main_name),
            (CC_LOCK, "locked") if !node.has_cc(CC_DOOR_LOCK, ep) => push("lock", Kind::Lock, z, main_name),
            (CC_THERMOSTAT_MODE, "mode") => {
                climate_eps.push(ep);
                push("climate", Kind::Climate, z, main_name)
            }
            (CC_THERMOSTAT_SETPOINT, "setpoint") if !node.has_cc(CC_THERMOSTAT_MODE, ep) && !climate_eps.contains(&ep) => {
                climate_eps.push(ep);
                push("climate", Kind::Climate, z, main_name)
            }
            (CC_SOUND_SWITCH, "toneId") => push("siren", Kind::Siren, z, main_name),
            (CC_MULTILEVEL_SENSOR, _) if z.readable() && z.mtype() == "number" => {
                let (dc, sc) = sensor_class(z);
                push("sensor", Kind::Sensor { device_class: dc, unit: z.unit().map(norm_unit), state_class: sc, diagnostic: false }, z, sub_name(&z.label()))
            }
            (CC_METER, "value") if z.readable() => {
                let (dc, sc) = sensor_class(z);
                push("sensor", Kind::Sensor { device_class: dc, unit: z.unit().map(norm_unit), state_class: sc, diagnostic: false }, z, sub_name(&z.label()))
            }
            (CC_BATTERY, "level") => {
                push("sensor", Kind::Sensor { device_class: Some("battery"), unit: Some("%".into()), state_class: Some("measurement"), diagnostic: true }, z, sub_name("Battery level"))
            }
            (CC_BATTERY, "isLow") => push("binary_sensor", Kind::Binary { device_class: Some("battery"), on: OnRule::Truthy, diagnostic: true }, z, sub_name("Low battery level")),
            (CC_BINARY_SENSOR, _) if z.mtype() == "boolean" => {
                let dc = binary_sensor_class(&format!("{} {}", prop, z.label()));
                push("binary_sensor", Kind::Binary { device_class: dc, on: OnRule::Truthy, diagnostic: false }, z, sub_name(&z.label()))
            }
            (CC_NOTIFICATION, p) if p != "alarmType" && p != "alarmLevel" && !z.states().is_empty() && z.readable() => match notification_binary(z) {
                Some((dc, on)) => {
                    let l = if z.property_key_name.is_empty() { z.label() } else { z.property_key_name.clone() };
                    push("binary_sensor", Kind::Binary { device_class: dc, on, diagnostic: dc == Some("tamper") }, z, sub_name(&l))
                }
                None => push("sensor", Kind::EnumSensor, z, sub_name(&z.label())),
            },
            _ => {}
        }
    }
    out
}

fn kelvin_from_white(ww: f64, cw: f64) -> f64 {
    if ww + cw <= 0.0 {
        return 4000.0;
    }
    (2700.0 + 3800.0 * cw / (ww + cw)).round()
}

pub const SETPOINT_HEAT: i64 = 1;
pub const SETPOINT_COOL: i64 = 2;

/// Thermostat mode raw value → HA hvac mode.
pub fn hvac_mode(raw: i64) -> Option<&'static str> {
    Some(match raw {
        0 => "off",
        1 | 4 | 7 => "heat",
        2 => "cool",
        3 => "heat_cool",
        6 => "fan_only",
        8 => "dry",
        10 => "auto",
        _ => return None,
    })
}

/// Raw mode → setpoint type used as its target temperature.
fn setpoint_for_mode(raw: i64) -> Option<i64> {
    Some(match raw {
        1 | 4 | 7 => SETPOINT_HEAT,
        2 => SETPOINT_COOL,
        8 => 8,
        10 => 10,
        11 => 11,
        12 => 12,
        _ => return None,
    })
}

fn hvac_action(raw: i64) -> &'static str {
    match raw {
        0 => "idle",
        1 | 4 | 7 | 8 | 10 | 11 => "heating",
        2 | 5 | 9 => "cooling",
        3 | 6 => "fan",
        _ => "idle",
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn setpoint(node: &Node, ep: u16, kind: i64) -> Option<&ZValue> {
    node.get_key(CC_THERMOSTAT_SETPOINT, ep, "setpoint", &kind.to_string())
}

fn first_setpoint(node: &Node, ep: u16) -> Option<&ZValue> {
    node.values.values().filter(|v| v.id.cc == CC_THERMOSTAT_SETPOINT && v.id.endpoint == ep && v.id.prop() == "setpoint").min_by_key(|v| v.id.property_key.as_i64().unwrap_or(i64::MAX))
}

fn air_temperature(node: &Node, ep: u16) -> Option<&ZValue> {
    let is_air = |v: &&ZValue| v.id.cc == CC_MULTILEVEL_SENSOR && v.id.prop().to_ascii_lowercase().contains("temperature") && v.num().is_some();
    let air = |e: Option<u16>| node.values.values().filter(is_air).find(|v| e.is_none_or(|e| v.id.endpoint == e));
    air(Some(ep)).or_else(|| air(Some(0))).or_else(|| air(None))
}

fn is_fahrenheit(unit: Option<&str>) -> bool {
    unit.is_some_and(|u| u.contains('F'))
}

/// Climate (mode, target setpoint value).
fn climate_target(node: &Node, ep: u16) -> (Option<i64>, Option<&ZValue>) {
    let mode = node.get(CC_THERMOSTAT_MODE, ep, "mode").and_then(ZValue::num).map(|m| m as i64);
    let sp = match mode {
        Some(m) => setpoint_for_mode(m).and_then(|k| setpoint(node, ep, k)),
        None => first_setpoint(node, ep),
    };
    (mode, sp)
}

pub fn render(node: &Node, spec: &Spec) -> (String, Attributes) {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(spec.name));
    let Some(z) = node.values.get(&spec.primary) else {
        return (crate::core::STATE_UNKNOWN.into(), a);
    };
    let ep = spec.endpoint;
    let unknown = || crate::core::STATE_UNKNOWN.to_owned();
    let st = match &spec.kind {
        Kind::Switch => match z.value.as_bool() {
            Some(b) => on_off(b),
            None => unknown(),
        },
        Kind::Light { rgb, white } => {
            let mut modes: Vec<&str> = vec![];
            if *rgb {
                modes.push("hs");
            }
            if *white {
                modes.push("color_temp");
                a.insert("min_color_temp_kelvin".into(), json!(2700));
                a.insert("max_color_temp_kelvin".into(), json!(6500));
            }
            if modes.is_empty() {
                modes.push("brightness");
            }
            a.insert("supported_color_modes".into(), json!(modes));
            a.insert("supported_features".into(), json!(32)); // transition
            match z.num() {
                Some(level) if level > 0.0 => {
                    a.insert("brightness".into(), json!(((level.min(99.0)) * 255.0 / 99.0).round() as i64));
                    let color = node.get(CC_COLOR_SWITCH, ep, "currentColor").and_then(|c| c.value.as_object().cloned()).unwrap_or_default();
                    let ch = |k: &str| color.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                    let (r, g, b, ww, cw) = (ch("red"), ch("green"), ch("blue"), ch("warmWhite"), ch("coldWhite"));
                    if *rgb && r + g + b > 0.0 {
                        let rgbv = [r as i64, g as i64, b as i64];
                        let (h, s) = rgb_to_hs(rgbv);
                        a.insert("color_mode".into(), json!("hs"));
                        a.insert("hs_color".into(), json!([h, s]));
                        a.insert("rgb_color".into(), json!(rgbv));
                    } else if *white && ww + cw > 0.0 {
                        a.insert("color_mode".into(), json!("color_temp"));
                        a.insert("color_temp_kelvin".into(), json!(kelvin_from_white(ww, cw)));
                    } else {
                        a.insert("color_mode".into(), json!(modes[0]));
                    }
                    "on".to_owned()
                }
                Some(_) => "off".to_owned(),
                None => unknown(),
            }
        }
        Kind::Cover => {
            a.insert("supported_features".into(), json!(15));
            match z.num() {
                Some(level) => {
                    let pos = if level >= 99.0 { 100 } else { level.round() as i64 };
                    a.insert("current_position".into(), json!(pos));
                    if pos > 0 { "open" } else { "closed" }.to_owned()
                }
                None => unknown(),
            }
        }
        Kind::Garage => {
            a.insert("device_class".into(), json!("garage"));
            a.insert("supported_features".into(), json!(3));
            match z.num().map(|v| v as i64) {
                Some(0) => "closed".into(),
                Some(252) => "closing".into(),
                Some(254) => "opening".into(),
                Some(253 | 255) => "open".into(),
                _ => unknown(),
            }
        }
        Kind::Fan => {
            a.insert("supported_features".into(), json!(1 | 16 | 32));
            match z.num() {
                Some(level) => {
                    let pct = if level >= 99.0 { 100 } else { (level * 100.0 / 99.0).round() as i64 };
                    a.insert("percentage".into(), json!(pct));
                    on_off(level > 0.0)
                }
                None => unknown(),
            }
        }
        Kind::Lock => {
            a.insert("supported_features".into(), json!(0));
            match (&z.value, z.id.cc) {
                (Value::Bool(b), _) => if *b { "locked" } else { "unlocked" }.into(),
                (Value::Number(n), CC_DOOR_LOCK) => match n.as_i64() {
                    Some(255) => "locked".into(),
                    Some(254) => unknown(),
                    Some(_) => "unlocked".into(),
                    None => unknown(),
                },
                _ => unknown(),
            }
        }
        Kind::Siren => {
            let tones: Vec<String> = z.states().into_iter().filter(|(k, _)| *k > 0 && *k < 255).map(|(_, l)| l).collect();
            a.insert("available_tones".into(), json!(tones));
            a.insert("supported_features".into(), json!(1 | 2 | 4)); // turn_on, turn_off, tones
            match z.num() {
                Some(v) => on_off(v > 0.0),
                None => unknown(),
            }
        }
        Kind::Climate => {
            let (mode, target) = climate_target(node, ep);
            let mode_val = node.get(CC_THERMOSTAT_MODE, ep, "mode");
            let mut hvac_modes: Vec<&str> = vec![];
            let mut presets: Vec<String> = vec![];
            match mode_val {
                Some(mv) => {
                    for (raw, label) in mv.states() {
                        match hvac_mode(raw) {
                            Some(m) if !hvac_modes.contains(&m) => hvac_modes.push(m),
                            Some(_) => {}
                            None => presets.push(label),
                        }
                    }
                }
                None => hvac_modes.push("heat"),
            }
            a.insert("hvac_modes".into(), json!(hvac_modes));
            if !presets.is_empty() {
                presets.insert(0, "none".into());
                let cur = mode.and_then(|m| hvac_mode(m).is_none().then(|| mode_val.and_then(|v| v.state_label(m))).flatten()).unwrap_or_else(|| "none".into());
                a.insert("preset_modes".into(), json!(presets));
                a.insert("preset_mode".into(), json!(cur));
            }
            let unit_sp = target.or_else(|| first_setpoint(node, ep));
            let unit = unit_sp.and_then(ZValue::unit);
            // Everything on the entity (targets, current, limits) is in the
            // setpoint's unit; `unit_of_measurement` says which, so consumers
            // (HomeKit, the UI) convert correctly for °F thermostats.
            let fahrenheit = is_fahrenheit(unit);
            if let Some(u) = unit {
                a.insert("temperature_unit".into(), json!(u));
                a.insert("unit_of_measurement".into(), json!(u));
            }
            if let Some(v) = air_temperature(node, ep) {
                if let Some(t) = v.num() {
                    let t = match (fahrenheit, v.unit().map(|u| is_fahrenheit(Some(u)))) {
                        (true, Some(false)) => t * 9.0 / 5.0 + 32.0,
                        (false, Some(true)) if unit.is_some() => (t - 32.0) * 5.0 / 9.0,
                        _ => t,
                    };
                    a.insert("current_temperature".into(), json!(round1(t)));
                }
            }
            let (def_lo, def_hi, floor, lo_ok, hi_ok) = if fahrenheit { (45.0, 90.0, 41.0, -40.0..104.0, 50.0..122.0) } else { (7.0, 32.0, 5.0, -40.0..40.0, 10.0..50.0) };
            let (lo, hi) = unit_sp.map(|s| (s.min().unwrap_or(def_lo), s.max().unwrap_or(def_hi))).unwrap_or((def_lo, def_hi));
            // Many devices report a 0–100 or -128–127 range; clamp to something sane (in the device's unit).
            let lo = if lo_ok.contains(&lo) && lo > lo_ok.start { lo.max(floor) } else { def_lo };
            let hi = if hi_ok.contains(&hi) && hi > hi_ok.start { hi } else { def_hi };
            let (lo, hi) = if lo < hi { (lo, hi) } else { (def_lo, def_hi) };
            a.insert("min_temp".into(), json!(lo));
            a.insert("max_temp".into(), json!(hi));
            a.insert("target_temp_step".into(), json!(0.5));
            let mut features = 128 | 256; // turn_off / turn_on
            if mode == Some(3) {
                features |= 2;
                if let Some(v) = setpoint(node, ep, SETPOINT_HEAT).and_then(ZValue::num) {
                    a.insert("target_temp_low".into(), json!(v));
                }
                if let Some(v) = setpoint(node, ep, SETPOINT_COOL).and_then(ZValue::num) {
                    a.insert("target_temp_high".into(), json!(v));
                }
            } else if let Some(v) = target.and_then(ZValue::num) {
                a.insert("temperature".into(), json!(v));
            }
            if first_setpoint(node, ep).is_some() {
                features |= 1;
            }
            if !presets.is_empty() {
                features |= 16;
            }
            a.insert("supported_features".into(), json!(features));
            if let Some(s) = node.get(CC_THERMOSTAT_OPERATING_STATE, ep, "state").and_then(ZValue::num) {
                a.insert("hvac_action".into(), json!(if mode == Some(0) { "off" } else { hvac_action(s as i64) }));
            }
            match mode {
                Some(m) => hvac_mode(m).map(str::to_owned).unwrap_or_else(|| if m == 0 { "off".into() } else { "heat".into() }),
                None if mode_val.is_some() => unknown(),
                None => "heat".into(),
            }
        }
        Kind::Sensor { device_class, unit, state_class, diagnostic } => {
            if let Some(d) = device_class {
                a.insert("device_class".into(), json!(d));
            }
            if let Some(u) = unit {
                a.insert("unit_of_measurement".into(), json!(u));
            }
            if let Some(s) = state_class {
                a.insert("state_class".into(), json!(s));
            }
            if *diagnostic {
                a.insert("entity_category".into(), json!("diagnostic"));
            }
            match z.num() {
                Some(v) => fmt_num(v),
                None => unknown(),
            }
        }
        Kind::EnumSensor => {
            let opts: Vec<String> = z.states().into_iter().map(|(_, l)| l).collect();
            a.insert("device_class".into(), json!("enum"));
            a.insert("options".into(), json!(opts));
            match z.num() {
                Some(v) => z.state_label(v as i64).unwrap_or_else(|| fmt_num(v)),
                None => unknown(),
            }
        }
        Kind::Binary { device_class, on, diagnostic } => {
            if let Some(d) = device_class {
                a.insert("device_class".into(), json!(d));
            }
            if *diagnostic {
                a.insert("entity_category".into(), json!("diagnostic"));
            }
            let v = match (on, &z.value) {
                (_, Value::Null) => None,
                (OnRule::Truthy, Value::Bool(b)) => Some(*b),
                (OnRule::Truthy, v) => v.as_f64().map(|n| n != 0.0),
                (OnRule::NonZero, v) => v.as_f64().map(|n| n != 0.0).or(v.as_bool()),
                (OnRule::Equals(x), v) => v.as_i64().map(|n| n == *x),
            };
            match v {
                Some(b) => on_off(b),
                None => unknown(),
            }
        }
    };
    (st, a)
}

fn on_off(b: bool) -> String {
    if b { "on" } else { "off" }.to_owned()
}

pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn target_of(node: &Node, z: &ZValue, prop: &str) -> ValueId {
    node.get(z.id.cc, z.id.endpoint, prop).map(|t| t.id.clone()).unwrap_or_else(|| ValueId::new(z.id.cc, z.id.endpoint, prop, Value::Null))
}

fn num(data: &Map<String, Value>, k: &str) -> Option<f64> {
    data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
}

fn transition(data: &Map<String, Value>) -> Option<Value> {
    num(data, "transition").map(|t| json!({ "transitionDuration": format!("{}s", t.clamp(0.0, 7620.0).round() as i64) }))
}

/// Entity service → `set_value` commands.
pub fn command(node: &Node, spec: &Spec, service: &str, data: &Map<String, Value>) -> Result<Vec<SetValue>> {
    let z = node.values.get(&spec.primary).ok_or_else(|| anyhow!("value no longer exists"))?;
    let ep = spec.endpoint;
    let out = match (&spec.kind, service) {
        (Kind::Switch, "turn_on" | "turn_off") => vec![sv(&target_of(node, z, "targetValue"), json!(service == "turn_on"))],
        (Kind::Light { rgb, white }, "turn_on") => {
            let mut v = vec![];
            let color_id = || node.get(CC_COLOR_SWITCH, ep, "targetColor").map(|t| t.id.clone()).unwrap_or_else(|| ValueId::new(CC_COLOR_SWITCH, ep, "targetColor", Value::Null));
            let rgb_req = if let Some(c) = data.get("rgb_color").and_then(Value::as_array) {
                let c: Vec<i64> = c.iter().filter_map(Value::as_i64).collect();
                (c.len() == 3).then(|| [c[0], c[1], c[2]])
            } else if let Some(c) = data.get("hs_color").and_then(Value::as_array) {
                let c: Vec<f64> = c.iter().filter_map(Value::as_f64).collect();
                (c.len() == 2).then(|| hs_to_rgb(c[0], c[1]))
            } else if let Some(c) = data.get("xy_color").and_then(Value::as_array) {
                let c: Vec<f64> = c.iter().filter_map(Value::as_f64).collect();
                (c.len() == 2).then(|| xy_to_rgb(c[0], c[1]))
            } else {
                None
            };
            if let Some([r, g, b]) = rgb_req {
                if !*rgb {
                    bail!("{} does not support color", spec.name);
                }
                let mut c = json!({ "red": r, "green": g, "blue": b });
                if *white {
                    c["warmWhite"] = json!(0);
                    c["coldWhite"] = json!(0);
                }
                v.push(SetValue { id: color_id(), value: c, options: transition(data) });
            } else if let Some(k) = num(data, "color_temp_kelvin").or_else(|| num(data, "kelvin")).or_else(|| num(data, "color_temp").map(|m| 1e6 / m.max(1.0))) {
                if !*white {
                    bail!("{} does not support color temperature", spec.name);
                }
                let ratio = ((k - 2700.0) / 3800.0).clamp(0.0, 1.0);
                let cw = (ratio * 255.0).round() as i64;
                let mut c = json!({ "warmWhite": 255 - cw, "coldWhite": cw });
                if *rgb {
                    c["red"] = json!(0);
                    c["green"] = json!(0);
                    c["blue"] = json!(0);
                }
                v.push(SetValue { id: color_id(), value: c, options: transition(data) });
            }
            let bri = num(data, "brightness").map(|b| b / 255.0 * 99.0).or_else(|| num(data, "brightness_pct").map(|p| p * 0.99));
            let level = match bri {
                Some(l) if l <= 0.0 => 0,
                Some(l) => (l.round() as i64).clamp(1, 99),
                None => 255, // restore the previous level
            };
            v.push(SetValue { id: target_of(node, z, "targetValue"), value: json!(level), options: transition(data) });
            v
        }
        (Kind::Light { .. }, "turn_off") => vec![SetValue { id: target_of(node, z, "targetValue"), value: json!(0), options: transition(data) }],
        (Kind::Cover, "open_cover") => vec![sv(&target_of(node, z, "targetValue"), json!(99))],
        (Kind::Cover, "close_cover") => vec![sv(&target_of(node, z, "targetValue"), json!(0))],
        (Kind::Cover, "set_cover_position") => {
            let p = num(data, "position").ok_or_else(|| anyhow!("position is required"))?.clamp(0.0, 100.0);
            vec![sv(&target_of(node, z, "targetValue"), json!((p * 99.0 / 100.0).round() as i64))]
        }
        (Kind::Cover, "stop_cover") => {
            let b = ["Open", "Up", "On", "Close", "Down", "Off"].iter().find_map(|p| node.get(CC_MULTILEVEL_SWITCH, ep, p)).ok_or_else(|| anyhow!("{} cannot be stopped", spec.name))?;
            vec![sv(&b.id, json!(false))]
        }
        (Kind::Garage, "open_cover" | "close_cover") => vec![sv(&target_of(node, z, "targetState"), json!(if service == "open_cover" { 255 } else { 0 }))],
        (Kind::Fan, "turn_on" | "set_percentage") => {
            let level = match num(data, "percentage") {
                Some(p) if p <= 0.0 => 0,
                Some(p) => ((p.min(100.0) * 99.0 / 100.0).round() as i64).max(1),
                None if service == "set_percentage" => bail!("percentage is required"),
                None => 255,
            };
            vec![sv(&target_of(node, z, "targetValue"), json!(level))]
        }
        (Kind::Fan, "turn_off") => vec![sv(&target_of(node, z, "targetValue"), json!(0))],
        (Kind::Lock, "lock" | "unlock") => {
            let lock = service == "lock";
            if z.id.cc == CC_LOCK {
                vec![sv(&z.id, json!(lock))]
            } else {
                vec![sv(&target_of(node, z, "targetMode"), json!(if lock { 255 } else { 0 }))]
            }
        }
        (Kind::Siren, "turn_on") => {
            let tone = match data.get("tone") {
                Some(Value::Number(n)) => n.as_i64().unwrap_or(255),
                Some(Value::String(s)) => z.states().into_iter().find(|(_, l)| l.eq_ignore_ascii_case(s)).map(|(k, _)| k).or_else(|| s.parse().ok()).ok_or_else(|| anyhow!("unknown tone '{s}'"))?,
                _ => 255,
            };
            let opts = num(data, "volume_level").map(|v| json!({ "volume": (v.clamp(0.0, 1.0) * 100.0).round() as i64 }));
            vec![SetValue { id: z.id.clone(), value: json!(tone), options: opts }]
        }
        (Kind::Siren, "turn_off") => vec![sv(&z.id, json!(0))],
        (Kind::Climate, "set_hvac_mode" | "turn_off" | "turn_on") => {
            let mode_val = node.get(CC_THERMOSTAT_MODE, ep, "mode").ok_or_else(|| anyhow!("{} has a fixed mode", spec.name))?;
            let want = match service {
                "turn_off" => "off".to_owned(),
                "turn_on" => {
                    let states = mode_val.states();
                    ["heat", "heat_cool", "auto", "cool"].iter().find(|m| states.iter().any(|(r, _)| hvac_mode(*r) == Some(**m))).map(|m| (*m).to_owned()).unwrap_or_else(|| "heat".into())
                }
                _ => data.get("hvac_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("hvac_mode is required"))?.to_owned(),
            };
            let raw = mode_val.states().into_iter().map(|(r, _)| r).find(|r| hvac_mode(*r) == Some(want.as_str())).ok_or_else(|| anyhow!("hvac_mode '{want}' not supported"))?;
            vec![sv(&mode_val.id, json!(raw))]
        }
        (Kind::Climate, "set_preset_mode") => {
            let mode_val = node.get(CC_THERMOSTAT_MODE, ep, "mode").ok_or_else(|| anyhow!("no presets"))?;
            let p = data.get("preset_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("preset_mode is required"))?;
            let raw = if p == "none" {
                mode_val.states().into_iter().map(|(r, _)| r).find(|r| *r == 1).unwrap_or(1)
            } else {
                mode_val.states().into_iter().find(|(_, l)| l.eq_ignore_ascii_case(p)).map(|(r, _)| r).ok_or_else(|| anyhow!("unknown preset '{p}'"))?
            };
            vec![sv(&mode_val.id, json!(raw))]
        }
        (Kind::Climate, "set_temperature") => {
            let mut v = vec![];
            if let Some(m) = data.get("hvac_mode").and_then(Value::as_str) {
                let mut d = Map::new();
                d.insert("hvac_mode".into(), json!(m));
                v.extend(command(node, spec, "set_hvac_mode", &d)?);
            }
            let (mode, target) = climate_target(node, ep);
            if let (Some(lo), Some(hi)) = (num(data, "target_temp_low"), num(data, "target_temp_high")) {
                let l = setpoint(node, ep, SETPOINT_HEAT).ok_or_else(|| anyhow!("no heating setpoint"))?;
                let h = setpoint(node, ep, SETPOINT_COOL).ok_or_else(|| anyhow!("no cooling setpoint"))?;
                v.push(sv(&l.id, json!(lo)));
                v.push(sv(&h.id, json!(hi)));
            } else {
                let t = num(data, "temperature").ok_or_else(|| anyhow!("temperature is required"))?;
                let sp = match data.get("hvac_mode").and_then(Value::as_str) {
                    Some("cool") => setpoint(node, ep, SETPOINT_COOL),
                    Some("heat") => setpoint(node, ep, SETPOINT_HEAT),
                    _ => target.or_else(|| if mode == Some(3) { setpoint(node, ep, SETPOINT_HEAT) } else { None }).or_else(|| first_setpoint(node, ep)),
                };
                let sp = sp.ok_or_else(|| anyhow!("{} has no setpoint for the current mode", spec.name))?;
                v.push(sv(&sp.id, json!(t)));
            }
            v
        }
        (_, s) => bail!("{}.{s} is not supported by {}", spec.domain, spec.name),
    };
    Ok(out)
}
