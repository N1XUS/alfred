//! Matter clusters → entities (HA `matter` discovery schemas, common subset),
//! state rendering and the device commands / attribute writes behind entity
//! services.

use super::model::*;
use crate::core::Attributes;
use crate::integrations::mqtt::discovery::{hs_to_rgb, rgb_to_hs, rgb_to_xy, xy_to_rgb};
use crate::integrations::zwave_js::discovery::fmt_num;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    Temperature,
    Humidity,
    Illuminance,
    Pressure,
    Flow,
    Power,
    Voltage,
    Current,
    Energy,
    Battery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinKind {
    Occupancy,
    Contact,
    Leak,
    Freeze,
    Rain,
    Generic,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MKind {
    Light,
    Switch { outlet: bool },
    Cover,
    Lock,
    Climate,
    Fan,
    Sensor(SensorKind),
    Binary(BinKind),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MSpec {
    /// Unique within the node: `{endpoint}-{kind}`.
    pub key: String,
    pub domain: &'static str,
    pub kind: MKind,
    pub endpoint: u16,
    pub name: String,
    /// Bridged endpoint that owns this entity (its own device), if any.
    pub bridged: Option<u16>,
}

/// A command or attribute write for python-matter-server.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Device { endpoint: u16, cluster: u32, command: &'static str, payload: Value, timed_ms: Option<u32> },
    Write { path: String, value: Value },
}

impl Cmd {
    /// (command, args) for the server.
    pub fn to_request(&self, node_id: u64) -> (&'static str, Map<String, Value>) {
        let mut a = Map::new();
        a.insert("node_id".into(), json!(node_id));
        match self {
            Cmd::Device { endpoint, cluster, command, payload, timed_ms } => {
                a.insert("endpoint_id".into(), json!(endpoint));
                a.insert("cluster_id".into(), json!(cluster));
                a.insert("command_name".into(), json!(command));
                a.insert("payload".into(), payload.clone());
                if let Some(t) = timed_ms {
                    a.insert("timed_request_timeout_ms".into(), json!(t));
                }
                ("device_command", a)
            }
            Cmd::Write { path, value } => {
                a.insert("attribute_path".into(), json!(path));
                a.insert("value".into(), value.clone());
                ("write_attribute", a)
            }
        }
    }
}

/// Device name for an endpoint (bridged endpoints have their own).
pub fn device_name(node: &MNode, bridged: Option<u16>) -> String {
    match bridged {
        Some(b) => node.str(b, CL_BRIDGED_INFO, 5).or_else(|| node.str(b, CL_BRIDGED_INFO, 3)).unwrap_or_else(|| format!("{} {b}", node.name())),
        None => node.name(),
    }
}

const LIGHT_TYPES: [u32; 4] = [DT_ON_OFF_LIGHT, DT_DIMMABLE_LIGHT, DT_COLOR_TEMP_LIGHT, DT_EXTENDED_COLOR_LIGHT];

pub fn discover(node: &MNode) -> Vec<MSpec> {
    let mut out = vec![];
    let eps = node.endpoints();
    let multi = eps.iter().filter(|e| **e > 0 && node.has_cluster(**e, CL_ON_OFF)).count() > 1;
    for ep in eps {
        let bridged = node.bridged_root(ep);
        let dev = device_name(node, bridged);
        let types = node.device_types(ep);
        let main = if multi && bridged.is_none() { format!("{dev} ({ep})") } else { dev.clone() };
        let sub = |s: &str| format!("{dev} {s}");
        let mut push = |domain: &'static str, kind: MKind, slug: &str, name: String| {
            out.push(MSpec { key: format!("{ep}-{slug}"), domain, kind, endpoint: ep, name, bridged });
        };
        if ep > 0 {
            let has = |c: u32| node.has_cluster(ep, c);
            if has(CL_THERMOSTAT) {
                push("climate", MKind::Climate, "climate", main.clone());
            } else if has(CL_FAN) {
                push("fan", MKind::Fan, "fan", main.clone());
            } else if has(CL_WINDOW_COVERING) {
                push("cover", MKind::Cover, "cover", main.clone());
            } else if has(CL_DOOR_LOCK) {
                push("lock", MKind::Lock, "lock", main.clone());
            } else if has(CL_ON_OFF) {
                let is_light = types.iter().any(|t| LIGHT_TYPES.contains(t)) || has(CL_COLOR) || (has(CL_LEVEL) && !types.iter().any(|t| [DT_ON_OFF_PLUG, DT_DIMMABLE_PLUG].contains(t)));
                if is_light {
                    push("light", MKind::Light, "light", main.clone());
                } else {
                    push("switch", MKind::Switch { outlet: types.iter().any(|t| [DT_ON_OFF_PLUG, DT_DIMMABLE_PLUG].contains(t)) }, "switch", main.clone());
                }
            }
            if has(CL_BOOLEAN_STATE) {
                let k = if types.contains(&DT_CONTACT_SENSOR) {
                    BinKind::Contact
                } else if types.contains(&DT_WATER_LEAK) {
                    BinKind::Leak
                } else if types.contains(&DT_WATER_FREEZE) {
                    BinKind::Freeze
                } else if types.contains(&DT_RAIN) {
                    BinKind::Rain
                } else {
                    BinKind::Generic
                };
                let n = match k {
                    BinKind::Contact => "Contact",
                    BinKind::Leak => "Water leak",
                    BinKind::Freeze => "Water freeze",
                    BinKind::Rain => "Rain",
                    _ => "State",
                };
                push("binary_sensor", MKind::Binary(k), "boolean", sub(n));
            }
            if has(CL_OCCUPANCY) {
                push("binary_sensor", MKind::Binary(BinKind::Occupancy), "occupancy", sub("Occupancy"));
            }
            let sensors: [(u32, u32, SensorKind, &str, &str); 9] = [
                (CL_TEMPERATURE, 0, SensorKind::Temperature, "temperature", "Temperature"),
                (CL_HUMIDITY, 0, SensorKind::Humidity, "humidity", "Humidity"),
                (CL_ILLUMINANCE, 0, SensorKind::Illuminance, "illuminance", "Illuminance"),
                (CL_PRESSURE, 0, SensorKind::Pressure, "pressure", "Pressure"),
                (CL_FLOW, 0, SensorKind::Flow, "flow", "Flow"),
                (CL_ELECTRICAL_POWER, 8, SensorKind::Power, "power", "Power"),
                (CL_ELECTRICAL_POWER, 4, SensorKind::Voltage, "voltage", "Voltage"),
                (CL_ELECTRICAL_POWER, 5, SensorKind::Current, "current", "Current"),
                (CL_ELECTRICAL_ENERGY, 1, SensorKind::Energy, "energy", "Energy"),
            ];
            for (cl, attr, k, slug, n) in sensors {
                // Thermostats expose their temperature as the climate entity.
                if has(cl) && node.attrs.contains_key(&(ep, cl, attr)) && !(cl == CL_TEMPERATURE && has(CL_THERMOSTAT)) {
                    push("sensor", MKind::Sensor(k), slug, sub(n));
                }
            }
        }
        if node.has_cluster(ep, CL_POWER_SOURCE) && node.attrs.contains_key(&(ep, CL_POWER_SOURCE, 12)) {
            push("sensor", MKind::Sensor(SensorKind::Battery), "battery", sub("Battery"));
        }
    }
    out
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Supported color modes of a light endpoint.
pub fn color_modes(node: &MNode, ep: u16) -> Vec<&'static str> {
    let mut m = vec![];
    if node.has_cluster(ep, CL_COLOR) {
        let caps = node.attr(ep, CL_COLOR, 16394).and_then(Value::as_u64).unwrap_or_else(|| node.feature_map(ep, CL_COLOR));
        let types = node.device_types(ep);
        let caps = if caps == 0 && types.contains(&DT_EXTENDED_COLOR_LIGHT) {
            0b11001
        } else if caps == 0 && types.contains(&DT_COLOR_TEMP_LIGHT) {
            0b10000
        } else {
            caps
        };
        if caps & 1 != 0 {
            m.push("hs");
        }
        if caps & 8 != 0 {
            m.push("xy");
        }
        if caps & 16 != 0 {
            m.push("color_temp");
        }
    }
    if m.is_empty() {
        m.push(if node.has_cluster(ep, CL_LEVEL) { "brightness" } else { "onoff" });
    }
    m
}

fn mireds_to_k(m: f64) -> i64 {
    (1e6 / m.max(1.0)).round() as i64
}

pub fn system_mode(raw: i64) -> Option<&'static str> {
    Some(match raw {
        0 => "off",
        1 => "heat_cool",
        3 | 6 => "cool",
        4 | 5 => "heat",
        7 => "fan_only",
        8 => "dry",
        _ => return None,
    })
}

fn system_mode_raw(m: &str) -> Option<i64> {
    Some(match m {
        "off" => 0,
        "heat_cool" | "auto" => 1,
        "cool" => 3,
        "heat" => 4,
        "fan_only" => 7,
        "dry" => 8,
        _ => return None,
    })
}

fn hvac_modes(node: &MNode, ep: u16) -> Vec<&'static str> {
    let f = node.feature_map(ep, CL_THERMOSTAT);
    let (heat, cool, auto) = if f != 0 {
        (f & 1 != 0, f & 2 != 0, f & 32 != 0)
    } else {
        match node.num(ep, CL_THERMOSTAT, 27).map(|v| v as i64) {
            Some(0 | 1) => (false, true, false),
            Some(2 | 3) => (true, false, false),
            _ => (true, true, true),
        }
    };
    let mut m = vec!["off"];
    if heat {
        m.push("heat");
    }
    if cool {
        m.push("cool");
    }
    if auto || (heat && cool && f == 0) {
        m.push("heat_cool");
    }
    m
}

pub fn render(node: &MNode, spec: &MSpec) -> (String, Attributes) {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(spec.name));
    let ep = spec.endpoint;
    let unknown = || crate::core::STATE_UNKNOWN.to_owned();
    let on_off = |b: bool| if b { "on" } else { "off" }.to_owned();
    let st = match &spec.kind {
        MKind::Switch { outlet } => {
            if *outlet {
                a.insert("device_class".into(), json!("outlet"));
            }
            node.attr(ep, CL_ON_OFF, 0).and_then(Value::as_bool).map(on_off).unwrap_or_else(unknown)
        }
        MKind::Light => {
            let modes = color_modes(node, ep);
            a.insert("supported_color_modes".into(), json!(modes));
            a.insert("supported_features".into(), json!(32));
            if modes.contains(&"color_temp") {
                let lo = node.num(ep, CL_COLOR, 16395).filter(|v| *v > 0.0).unwrap_or(153.0);
                let hi = node.num(ep, CL_COLOR, 16396).filter(|v| *v > 0.0).unwrap_or(500.0);
                a.insert("min_color_temp_kelvin".into(), json!(mireds_to_k(hi)));
                a.insert("max_color_temp_kelvin".into(), json!(mireds_to_k(lo)));
            }
            match node.attr(ep, CL_ON_OFF, 0).and_then(Value::as_bool) {
                Some(true) => {
                    if let Some(l) = node.num(ep, CL_LEVEL, 0) {
                        a.insert("brightness".into(), json!(((l.clamp(1.0, 254.0)) * 255.0 / 254.0).round() as i64));
                    }
                    let cm = node.num(ep, CL_COLOR, 8).map(|v| v as i64);
                    let mode = match cm {
                        Some(0) if modes.contains(&"hs") => "hs",
                        Some(1) if modes.contains(&"xy") => "xy",
                        Some(2) if modes.contains(&"color_temp") => "color_temp",
                        _ => modes[0],
                    };
                    a.insert("color_mode".into(), json!(mode));
                    match mode {
                        "hs" => {
                            if let (Some(h), Some(s)) = (node.num(ep, CL_COLOR, 0), node.num(ep, CL_COLOR, 1)) {
                                let hs = [r1(h * 360.0 / 254.0), r1(s * 100.0 / 254.0)];
                                a.insert("hs_color".into(), json!(hs));
                                a.insert("rgb_color".into(), json!(hs_to_rgb(hs[0], hs[1])));
                            }
                        }
                        "xy" => {
                            if let (Some(x), Some(y)) = (node.num(ep, CL_COLOR, 3), node.num(ep, CL_COLOR, 4)) {
                                let (x, y) = ((x / 65536.0 * 10000.0).round() / 10000.0, (y / 65536.0 * 10000.0).round() / 10000.0);
                                a.insert("xy_color".into(), json!([x, y]));
                                let rgb = xy_to_rgb(x, y);
                                a.insert("rgb_color".into(), json!(rgb));
                                a.insert("hs_color".into(), json!(rgb_to_hs(rgb)));
                            }
                        }
                        "color_temp" => {
                            if let Some(m) = node.num(ep, CL_COLOR, 7).filter(|m| *m > 0.0) {
                                a.insert("color_temp_kelvin".into(), json!(mireds_to_k(m)));
                            }
                        }
                        _ => {}
                    }
                    "on".into()
                }
                Some(false) => "off".into(),
                None => unknown(),
            }
        }
        MKind::Cover => {
            let f = node.feature_map(ep, CL_WINDOW_COVERING);
            let positional = f & 4 != 0 || node.attr(ep, CL_WINDOW_COVERING, 14).is_some();
            a.insert("supported_features".into(), json!(if positional { 15 } else { 11 }));
            a.insert("device_class".into(), json!("shade"));
            let moving = node.num(ep, CL_WINDOW_COVERING, 10).map(|v| v as i64 & 3).unwrap_or(0);
            match node.num(ep, CL_WINDOW_COVERING, 14) {
                Some(p100) => {
                    let pos = (100.0 - p100 / 100.0).round().clamp(0.0, 100.0) as i64;
                    a.insert("current_position".into(), json!(pos));
                    match moving {
                        1 => "opening".into(),
                        2 => "closing".into(),
                        _ if pos > 0 => "open".into(),
                        _ => "closed".into(),
                    }
                }
                None => match moving {
                    1 => "opening".into(),
                    2 => "closing".into(),
                    _ => unknown(),
                },
            }
        }
        MKind::Lock => {
            a.insert("supported_features".into(), json!(0));
            match node.num(ep, CL_DOOR_LOCK, 0).map(|v| v as i64) {
                Some(1) => "locked".into(),
                Some(0) => "jammed".into(),
                Some(2 | 3) => "unlocked".into(),
                _ => unknown(),
            }
        }
        MKind::Climate => {
            let modes = hvac_modes(node, ep);
            a.insert("hvac_modes".into(), json!(modes));
            a.insert("temperature_unit".into(), json!("°C"));
            a.insert("target_temp_step".into(), json!(0.5));
            if let Some(t) = node.num(ep, CL_THERMOSTAT, 0) {
                a.insert("current_temperature".into(), json!(r1(t / 100.0)));
            }
            let mode = node.num(ep, CL_THERMOSTAT, 28).and_then(|m| system_mode(m as i64));
            let heat = node.num(ep, CL_THERMOSTAT, 18).map(|v| v / 100.0);
            let cool = node.num(ep, CL_THERMOSTAT, 17).map(|v| v / 100.0);
            let limit = |attr: u32, d: f64| node.num(ep, CL_THERMOSTAT, attr).map(|v| v / 100.0).unwrap_or(d);
            let (lo, hi) = match mode {
                Some("cool") => (limit(23, 16.0), limit(24, 32.0)),
                _ => (limit(21, 7.0), limit(22, 30.0)),
            };
            a.insert("min_temp".into(), json!(lo));
            a.insert("max_temp".into(), json!(hi));
            let mut features = 1 | 128 | 256;
            match mode {
                Some("heat_cool") => {
                    features |= 2;
                    if let Some(h) = heat {
                        a.insert("target_temp_low".into(), json!(h));
                    }
                    if let Some(c) = cool {
                        a.insert("target_temp_high".into(), json!(c));
                    }
                }
                Some("cool") => {
                    if let Some(c) = cool {
                        a.insert("temperature".into(), json!(c));
                    }
                }
                _ => {
                    if let Some(h) = heat.or(cool) {
                        a.insert("temperature".into(), json!(h));
                    }
                }
            }
            a.insert("supported_features".into(), json!(features));
            if let Some(rs) = node.num(ep, CL_THERMOSTAT, 41).map(|v| v as i64) {
                let act = if mode == Some("off") {
                    "off"
                } else if rs & 1 != 0 {
                    "heating"
                } else if rs & 2 != 0 {
                    "cooling"
                } else if rs & 4 != 0 {
                    "fan"
                } else {
                    "idle"
                };
                a.insert("hvac_action".into(), json!(act));
            }
            mode.map(str::to_owned).unwrap_or_else(unknown)
        }
        MKind::Fan => {
            a.insert("supported_features".into(), json!(1 | 16 | 32));
            let pct = node.num(ep, CL_FAN, 2).or_else(|| node.num(ep, CL_FAN, 3));
            if let Some(p) = pct {
                a.insert("percentage".into(), json!(p.round() as i64));
            }
            match node.num(ep, CL_FAN, 0).map(|v| v as i64) {
                Some(0) => "off".into(),
                Some(_) => "on".into(),
                None => pct.map(|p| on_off(p > 0.0)).unwrap_or_else(unknown),
            }
        }
        MKind::Sensor(k) => {
            let (dc, unit, sc): (&str, &str, &str) = match k {
                SensorKind::Temperature => ("temperature", "°C", "measurement"),
                SensorKind::Humidity => ("humidity", "%", "measurement"),
                SensorKind::Illuminance => ("illuminance", "lx", "measurement"),
                SensorKind::Pressure => ("pressure", "hPa", "measurement"),
                SensorKind::Flow => ("volume_flow_rate", "m³/h", "measurement"),
                SensorKind::Power => ("power", "W", "measurement"),
                SensorKind::Voltage => ("voltage", "V", "measurement"),
                SensorKind::Current => ("current", "A", "measurement"),
                SensorKind::Energy => ("energy", "kWh", "total_increasing"),
                SensorKind::Battery => ("battery", "%", "measurement"),
            };
            a.insert("device_class".into(), json!(dc));
            a.insert("unit_of_measurement".into(), json!(unit));
            a.insert("state_class".into(), json!(sc));
            if *k == SensorKind::Battery {
                a.insert("entity_category".into(), json!("diagnostic"));
            }
            let v = match k {
                SensorKind::Temperature => node.num(ep, CL_TEMPERATURE, 0).map(|v| r1(v / 100.0)),
                SensorKind::Humidity => node.num(ep, CL_HUMIDITY, 0).map(|v| r1(v / 100.0)),
                SensorKind::Illuminance => node.num(ep, CL_ILLUMINANCE, 0).map(|v| if v <= 0.0 { 0.0 } else { 10f64.powf((v - 1.0) / 10000.0).round() }),
                SensorKind::Pressure => node.num(ep, CL_PRESSURE, 0).map(r1),
                SensorKind::Flow => node.num(ep, CL_FLOW, 0).map(|v| r1(v / 10.0)),
                SensorKind::Power => node.num(ep, CL_ELECTRICAL_POWER, 8).map(|v| r1(v / 1000.0)),
                SensorKind::Voltage => node.num(ep, CL_ELECTRICAL_POWER, 4).map(|v| r1(v / 1000.0)),
                SensorKind::Current => node.num(ep, CL_ELECTRICAL_POWER, 5).map(|v| (v / 1000.0 * 1000.0).round() / 1000.0),
                SensorKind::Energy => node.attr(ep, CL_ELECTRICAL_ENERGY, 1).and_then(|s| field(s, 0, "energy")).and_then(Value::as_f64).map(|mwh| (mwh / 1e6 * 1000.0).round() / 1000.0),
                SensorKind::Battery => node.num(ep, CL_POWER_SOURCE, 12).map(|v| (v / 2.0).round()),
            };
            v.map(fmt_num).unwrap_or_else(unknown)
        }
        MKind::Binary(k) => {
            let dc = match k {
                BinKind::Occupancy => Some("occupancy"),
                BinKind::Contact => Some("door"),
                BinKind::Leak => Some("moisture"),
                BinKind::Freeze => Some("cold"),
                BinKind::Rain => Some("moisture"),
                BinKind::Generic => None,
            };
            if let Some(d) = dc {
                a.insert("device_class".into(), json!(d));
            }
            let v = match k {
                BinKind::Occupancy => node.num(ep, CL_OCCUPANCY, 0).map(|v| v as i64 & 1 != 0),
                // Contact sensors report true when the contact is closed.
                BinKind::Contact => node.attr(ep, CL_BOOLEAN_STATE, 0).and_then(Value::as_bool).map(|b| !b),
                _ => node.attr(ep, CL_BOOLEAN_STATE, 0).and_then(Value::as_bool),
            };
            v.map(on_off).unwrap_or_else(unknown)
        }
    };
    (st, a)
}

fn num(d: &Map<String, Value>, k: &str) -> Option<f64> {
    d.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
}

fn pair(d: &Map<String, Value>, k: &str) -> Option<(f64, f64)> {
    let a: Vec<f64> = d.get(k)?.as_array()?.iter().filter_map(Value::as_f64).collect();
    (a.len() == 2).then(|| (a[0], a[1]))
}

fn dc(endpoint: u16, cluster: u32, command: &'static str, payload: Value) -> Cmd {
    Cmd::Device { endpoint, cluster, command, payload, timed_ms: None }
}

pub fn command(node: &MNode, spec: &MSpec, service: &str, data: &Map<String, Value>) -> Result<Vec<Cmd>> {
    let ep = spec.endpoint;
    let tt = num(data, "transition").map(|t| (t * 10.0).round().clamp(0.0, 65534.0) as i64).unwrap_or(0);
    let opts = |mut p: Value| {
        p["transitionTime"] = json!(tt);
        p["optionsMask"] = json!(0);
        p["optionsOverride"] = json!(0);
        p
    };
    let out = match (&spec.kind, service) {
        (MKind::Switch { .. }, "turn_on") => vec![dc(ep, CL_ON_OFF, "On", json!({}))],
        (MKind::Switch { .. }, "turn_off") => vec![dc(ep, CL_ON_OFF, "Off", json!({}))],
        (MKind::Light, "turn_on") => {
            let modes = color_modes(node, ep);
            let mut v = vec![];
            let rgb = data.get("rgb_color").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect::<Vec<_>>()).filter(|a| a.len() == 3).map(|a| [a[0], a[1], a[2]]);
            let hs = pair(data, "hs_color").or_else(|| rgb.map(rgb_to_hs));
            let xy = pair(data, "xy_color");
            if let Some((x, y)) = xy.filter(|_| modes.contains(&"xy")) {
                v.push(dc(ep, CL_COLOR, "MoveToColor", opts(json!({ "colorX": (x * 65536.0).round() as i64, "colorY": (y * 65536.0).round() as i64 }))));
            } else if let Some((h, s)) = hs.or_else(|| xy.map(|(x, y)| rgb_to_hs(xy_to_rgb(x, y)))) {
                if modes.contains(&"hs") {
                    v.push(dc(ep, CL_COLOR, "MoveToHueAndSaturation", opts(json!({ "hue": (h / 360.0 * 254.0).round().clamp(0.0, 254.0) as i64, "saturation": (s / 100.0 * 254.0).round().clamp(0.0, 254.0) as i64 }))));
                } else if modes.contains(&"xy") {
                    let (x, y) = rgb_to_xy(hs_to_rgb(h, s));
                    v.push(dc(ep, CL_COLOR, "MoveToColor", opts(json!({ "colorX": (x * 65536.0).round() as i64, "colorY": (y * 65536.0).round() as i64 }))));
                } else {
                    bail!("{} does not support color", spec.name);
                }
            } else if let Some(k) = num(data, "color_temp_kelvin").or_else(|| num(data, "kelvin")).or_else(|| num(data, "color_temp").map(|m| 1e6 / m.max(1.0))) {
                if !modes.contains(&"color_temp") {
                    bail!("{} does not support color temperature", spec.name);
                }
                let lo = node.num(ep, CL_COLOR, 16395).filter(|v| *v > 0.0).unwrap_or(153.0);
                let hi = node.num(ep, CL_COLOR, 16396).filter(|v| *v > 0.0).unwrap_or(500.0);
                let m = crate::integrations::clamp_between((1e6 / k.max(1.0)).round(), lo, hi) as i64;
                v.push(dc(ep, CL_COLOR, "MoveToColorTemperature", opts(json!({ "colorTemperatureMireds": m }))));
            }
            let bri = num(data, "brightness").or_else(|| num(data, "brightness_pct").map(|p| p * 2.55));
            match bri {
                Some(b) if b <= 0.0 => v.push(dc(ep, CL_ON_OFF, "Off", json!({}))),
                Some(b) if node.has_cluster(ep, CL_LEVEL) => {
                    let level = (b.min(255.0) * 254.0 / 255.0).round().clamp(1.0, 254.0) as i64;
                    v.push(dc(ep, CL_LEVEL, "MoveToLevelWithOnOff", opts(json!({ "level": level }))));
                }
                _ => v.push(dc(ep, CL_ON_OFF, "On", json!({}))),
            }
            v
        }
        (MKind::Light, "turn_off") => {
            if tt > 0 && node.has_cluster(ep, CL_LEVEL) {
                vec![dc(ep, CL_LEVEL, "MoveToLevelWithOnOff", opts(json!({ "level": 0 })))]
            } else {
                vec![dc(ep, CL_ON_OFF, "Off", json!({}))]
            }
        }
        (MKind::Cover, "open_cover") => vec![dc(ep, CL_WINDOW_COVERING, "UpOrOpen", json!({}))],
        (MKind::Cover, "close_cover") => vec![dc(ep, CL_WINDOW_COVERING, "DownOrClose", json!({}))],
        (MKind::Cover, "stop_cover") => vec![dc(ep, CL_WINDOW_COVERING, "StopMotion", json!({}))],
        (MKind::Cover, "set_cover_position") => {
            let p = num(data, "position").ok_or_else(|| anyhow!("position is required"))?.clamp(0.0, 100.0);
            vec![dc(ep, CL_WINDOW_COVERING, "GoToLiftPercentage", json!({ "liftPercent100thsValue": ((100.0 - p) * 100.0).round() as i64 }))]
        }
        (MKind::Lock, "lock" | "unlock") => {
            let mut payload = json!({});
            if let Some(code) = data.get("code").and_then(Value::as_str).filter(|c| !c.is_empty()) {
                // OctetString: python-matter-server takes base64 for bytes.
                use base64::Engine;
                payload["pinCode"] = json!(base64::engine::general_purpose::STANDARD.encode(code.as_bytes()));
            }
            vec![Cmd::Device { endpoint: ep, cluster: CL_DOOR_LOCK, command: if service == "lock" { "LockDoor" } else { "UnlockDoor" }, payload, timed_ms: Some(1000) }]
        }
        (MKind::Climate, "set_hvac_mode" | "turn_on" | "turn_off") => {
            let m = match service {
                "turn_off" => "off".to_owned(),
                "turn_on" => hvac_modes(node, ep).into_iter().find(|m| *m != "off").unwrap_or("heat").to_owned(),
                _ => data.get("hvac_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("hvac_mode is required"))?.to_owned(),
            };
            if !hvac_modes(node, ep).contains(&m.as_str()) {
                bail!("hvac_mode '{m}' not supported by {}", spec.name);
            }
            vec![Cmd::Write { path: format!("{ep}/{CL_THERMOSTAT}/28"), value: json!(system_mode_raw(&m).unwrap_or(0)) }]
        }
        (MKind::Climate, "set_temperature") => {
            let mut v = vec![];
            if let Some(m) = data.get("hvac_mode").and_then(Value::as_str) {
                let mut d = Map::new();
                d.insert("hvac_mode".into(), json!(m));
                v.extend(command(node, spec, "set_hvac_mode", &d)?);
            }
            let mode = data.get("hvac_mode").and_then(Value::as_str).map(str::to_owned).or_else(|| node.num(ep, CL_THERMOSTAT, 28).and_then(|m| system_mode(m as i64)).map(str::to_owned));
            let w = |attr: u32, t: f64| Cmd::Write { path: format!("{ep}/{CL_THERMOSTAT}/{attr}"), value: json!((t * 100.0).round() as i64) };
            if let (Some(lo), Some(hi)) = (num(data, "target_temp_low"), num(data, "target_temp_high")) {
                v.push(w(18, lo));
                v.push(w(17, hi));
            } else {
                let t = num(data, "temperature").ok_or_else(|| anyhow!("temperature is required"))?;
                v.push(w(if mode.as_deref() == Some("cool") { 17 } else { 18 }, t));
            }
            v
        }
        (MKind::Fan, "turn_on" | "set_percentage") => match num(data, "percentage") {
            Some(p) if p <= 0.0 => vec![Cmd::Write { path: format!("{ep}/{CL_FAN}/0"), value: json!(0) }],
            Some(p) => vec![Cmd::Write { path: format!("{ep}/{CL_FAN}/2"), value: json!(p.min(100.0).round() as i64) }],
            None if service == "set_percentage" => bail!("percentage is required"),
            None => vec![Cmd::Write { path: format!("{ep}/{CL_FAN}/0"), value: json!(3) }],
        },
        (MKind::Fan, "turn_off") => vec![Cmd::Write { path: format!("{ep}/{CL_FAN}/0"), value: json!(0) }],
        (_, s) => bail!("{}.{s} is not supported by {}", spec.domain, spec.name),
    };
    Ok(out)
}

/// Generic Switch (cluster 59) event names.
pub fn switch_event_name(id: u64) -> Option<&'static str> {
    Some(match id {
        0 => "switch_latched",
        1 => "initial_press",
        2 => "long_press",
        3 => "short_release",
        4 => "long_release",
        5 => "multi_press_ongoing",
        6 => "multi_press_complete",
        _ => return None,
    })
}
