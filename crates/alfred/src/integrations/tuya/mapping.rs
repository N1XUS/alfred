//! DP (data point) ⇄ entity mapping: built-in device types plus explicit
//! per-entity configuration.

use crate::core::Attributes;
use crate::integrations::demo::fmt_num;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

pub type Dps = Map<String, Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    /// `HHHHSSSSVVVV` hex: h 0–360, s/v 0–1000 (current firmwares, dp 24).
    Hsv12,
    /// `rrggbb0hhhssvv` hex (legacy firmwares, dp 5).
    Rgb14,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightCfg {
    pub switch: Option<String>,
    pub mode: Option<String>,
    pub brightness: Option<String>,
    pub color_temp: Option<String>,
    pub color: Option<String>,
    pub brightness_min: f64,
    pub brightness_max: f64,
    pub color_temp_max: f64,
    pub kelvin_min: f64,
    pub kelvin_max: f64,
    pub color_format: ColorFormat,
    /// Raw `work_mode` values exposed as effects.
    pub effects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoverCfg {
    pub control: Option<String>,
    pub set_position: Option<String>,
    pub position: Option<String>,
    pub open: Value,
    pub close: Value,
    pub stop: Value,
    pub invert: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClimateCfg {
    pub switch: Option<String>,
    pub target: Option<String>,
    pub current: Option<String>,
    pub mode: Option<String>,
    pub temp_scale: f64,
    pub current_temp_scale: f64,
    pub min_temp: f64,
    pub max_temp: f64,
    /// (hvac mode, raw device value)
    pub modes: Vec<(String, Value)>,
    /// Raw mode values exposed as presets.
    pub presets: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FanCfg {
    pub switch: Option<String>,
    pub speed: Option<String>,
    pub speed_min: f64,
    pub speed_max: f64,
    pub levels: Option<Vec<Value>>,
}

/// IR DP layout (see `ir.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrLayout {
    Auto,
    /// dp 201 JSON command, learned code on dp 202.
    Legacy,
    /// dp 1 mode enum, dp 7 key_study, dp 13 type, learned code on dp 2.
    New,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Switch { dp: String },
    Sensor { dps: Vec<String>, scale: f64, precision: Option<i32>, attrs: Attributes },
    BinarySensor { dp: String, on: Vec<Value>, attrs: Attributes },
    Light(LightCfg),
    Cover(CoverCfg),
    Climate(ClimateCfg),
    Fan(FanCfg),
    Remote(IrLayout),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    /// Unique within the device (`switch:1`, `light`, `sensor:19`...).
    pub key: String,
    /// Name suffix (None: entity takes the device name).
    pub name: Option<String>,
    pub kind: Kind,
}

impl Spec {
    pub fn domain(&self) -> &'static str {
        match self.kind {
            Kind::Switch { .. } => "switch",
            Kind::Sensor { .. } => "sensor",
            Kind::BinarySensor { .. } => "binary_sensor",
            Kind::Light(_) => "light",
            Kind::Cover(_) => "cover",
            Kind::Climate(_) => "climate",
            Kind::Fan(_) => "fan",
            Kind::Remote(_) => "remote",
        }
    }

    /// DPs this entity reads (used for device22 queries).
    pub fn dps(&self) -> Vec<String> {
        let o = |v: &[&Option<String>]| v.iter().filter_map(|x| (*x).clone()).collect::<Vec<_>>();
        match &self.kind {
            Kind::Switch { dp } | Kind::BinarySensor { dp, .. } => vec![dp.clone()],
            Kind::Sensor { dps, .. } => dps.clone(),
            Kind::Light(l) => o(&[&l.switch, &l.mode, &l.brightness, &l.color_temp, &l.color]),
            Kind::Cover(c) => o(&[&c.control, &c.set_position, &c.position]),
            Kind::Climate(c) => o(&[&c.switch, &c.target, &c.current, &c.mode]),
            Kind::Fan(f) => o(&[&f.switch, &f.speed]),
            Kind::Remote(_) => vec![],
        }
    }
}

// ------------------------------------------------------------------ config parsing

/// DP id from a number or string; null/absent → None.
pub fn dp_of(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        _ => None,
    }
}

fn f(m: &Map<String, Value>, k: &str, d: f64) -> f64 {
    m.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(d)
}

fn s(m: &Map<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(Value::as_str).map(str::to_owned)
}

/// Parse one entity definition (`platform` + platform-specific keys).
pub fn parse_entity(m: &Map<String, Value>) -> Result<Spec> {
    let platform = s(m, "platform").ok_or_else(|| anyhow!("entity needs a 'platform'"))?;
    let name = s(m, "name");
    let dp = || dp_of(m.get("dp")).ok_or_else(|| anyhow!("{platform} entity needs a 'dp'"));
    let (key, kind) = match platform.as_str() {
        "switch" => {
            let dp = dp()?;
            (format!("switch:{dp}"), Kind::Switch { dp })
        }
        "sensor" => {
            let dps: Vec<String> = match m.get("dp") {
                Some(Value::Array(a)) => a.iter().filter_map(|v| dp_of(Some(v))).collect(),
                v => dp_of(v).into_iter().collect(),
            };
            if dps.is_empty() {
                bail!("sensor entity needs a 'dp'");
            }
            let mut attrs = Attributes::new();
            for k in ["unit_of_measurement", "device_class", "state_class", "icon"] {
                if let Some(v) = m.get(k).filter(|v| v.is_string()) {
                    attrs.insert(k.into(), v.clone());
                }
            }
            if let Some(u) = m.get("unit").filter(|v| v.is_string()) {
                attrs.insert("unit_of_measurement".into(), u.clone());
            }
            if attrs.contains_key("unit_of_measurement") && !attrs.contains_key("state_class") {
                attrs.insert("state_class".into(), json!("measurement"));
            }
            let precision = m.get("precision").and_then(Value::as_i64).map(|p| p as i32);
            (format!("sensor:{}", dps[0]), Kind::Sensor { dps, scale: f(m, "scale", 1.0), precision, attrs })
        }
        "binary_sensor" => {
            let dp = dp()?;
            let on = match m.get("on_value") {
                None | Some(Value::Null) => vec![json!(true)],
                Some(Value::Array(a)) => a.clone(),
                Some(v) => vec![v.clone()],
            };
            let mut attrs = Attributes::new();
            if let Some(v) = m.get("device_class").filter(|v| v.is_string()) {
                attrs.insert("device_class".into(), v.clone());
            }
            (format!("binary_sensor:{dp}"), Kind::BinarySensor { dp, on, attrs })
        }
        "light" => {
            let fmt = match s(m, "color_format").as_deref() {
                None | Some("hsv12") => ColorFormat::Hsv12,
                Some("rgb14") => ColorFormat::Rgb14,
                Some(o) => bail!("unknown color_format {o} (hsv12 | rgb14)"),
            };
            let l = LightCfg {
                switch: dp_of(m.get("switch")),
                mode: dp_of(m.get("mode")),
                brightness: dp_of(m.get("brightness")),
                color_temp: dp_of(m.get("color_temp")),
                color: dp_of(m.get("color")),
                brightness_min: f(m, "brightness_min", 10.0),
                brightness_max: f(m, "brightness_max", 1000.0),
                color_temp_max: f(m, "color_temp_max", 1000.0),
                kelvin_min: f(m, "min_kelvin", 2700.0),
                kelvin_max: f(m, "max_kelvin", 6500.0),
                color_format: fmt,
                effects: match m.get("effect_list") {
                    Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
                    _ if dp_of(m.get("mode")).is_some() => ["white", "colour", "scene", "music"].map(str::to_owned).to_vec(),
                    _ => vec![],
                },
            };
            if l.brightness_max <= l.brightness_min {
                bail!("brightness_max must be greater than brightness_min");
            }
            ("light".into(), Kind::Light(l))
        }
        "cover" => (
            "cover".into(),
            Kind::Cover(CoverCfg {
                control: dp_of(m.get("control")),
                set_position: dp_of(m.get("set_position")),
                position: dp_of(m.get("position")),
                open: m.get("open_value").cloned().unwrap_or(json!("open")),
                close: m.get("close_value").cloned().unwrap_or(json!("close")),
                stop: m.get("stop_value").cloned().unwrap_or(json!("stop")),
                invert: m.get("invert_position").and_then(Value::as_bool).unwrap_or(false),
            }),
        ),
        "climate" => {
            let modes: Vec<(String, Value)> = match m.get("hvac_modes") {
                Some(Value::Object(o)) => o.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                _ => vec![("heat".into(), json!("hot")), ("cool".into(), json!("cold")), ("auto".into(), json!("auto")), ("fan_only".into(), json!("wind")), ("dry".into(), json!("wet"))],
            };
            let scale = f(m, "temp_scale", 1.0);
            (
                "climate".into(),
                Kind::Climate(ClimateCfg {
                    switch: dp_of(m.get("switch")),
                    target: dp_of(m.get("target_temperature")),
                    current: dp_of(m.get("current_temperature")),
                    mode: dp_of(m.get("mode")),
                    temp_scale: scale,
                    current_temp_scale: f(m, "current_temp_scale", scale),
                    min_temp: f(m, "min_temp", 5.0),
                    max_temp: f(m, "max_temp", 35.0),
                    modes,
                    presets: m.get("preset_modes").and_then(Value::as_array).cloned().unwrap_or_default(),
                }),
            )
        }
        "fan" => (
            "fan".into(),
            Kind::Fan(FanCfg {
                switch: dp_of(m.get("switch")),
                speed: dp_of(m.get("speed")),
                speed_min: f(m, "speed_min", 1.0),
                speed_max: f(m, "speed_max", 100.0),
                levels: m.get("speed_levels").and_then(Value::as_array).cloned().filter(|a| !a.is_empty()),
            }),
        ),
        "remote" => {
            let layout = match s(m, "ir_layout").as_deref() {
                None | Some("auto") => IrLayout::Auto,
                Some("legacy") | Some("201") => IrLayout::Legacy,
                Some("new") | Some("dp1") => IrLayout::New,
                Some(o) => bail!("unknown ir_layout {o} (auto | legacy | new)"),
            };
            ("remote".into(), Kind::Remote(layout))
        }
        p => bail!("unsupported platform '{p}'"),
    };
    let key = s(m, "key").unwrap_or(key);
    Ok(Spec { key, name, kind })
}

/// Keys of a device object that are not entity overrides.
const DEVICE_KEYS: &[&str] = &["device_id", "id", "local_key", "key", "ip", "host", "port", "version", "name", "type", "gangs", "entities", "poll_interval", "energy", "device22", "category", "product_id", "node_id", "parent", "sub", "ir_sensors", "ir_layout_override", "product_name", "uuid", "mac", "cloud_ip", "dp_schema"];

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// Default entity definitions for a built-in device type (category codes accepted too).
pub fn builtin_entities(ty: &str, gangs: u32, energy: Option<bool>, ir_sensors: bool) -> Result<Vec<Map<String, Value>>> {
    let energy_sensors = |a: &str, b: &str, c: &str| {
        vec![
            obj(json!({"platform": "sensor", "key": "current", "name": "Current", "dp": [a, "4"], "unit": "mA", "device_class": "current"})),
            obj(json!({"platform": "sensor", "key": "power", "name": "Power", "dp": [b, "5"], "scale": 0.1, "unit": "W", "device_class": "power"})),
            obj(json!({"platform": "sensor", "key": "voltage", "name": "Voltage", "dp": [c, "6"], "scale": 0.1, "unit": "V", "device_class": "voltage"})),
        ]
    };
    Ok(match ty {
        "switch" | "kg" | "tdq" => {
            let mut v = vec![obj(json!({"platform": "switch", "dp": 1}))];
            if energy == Some(true) {
                v.extend(energy_sensors("18", "19", "20"));
            }
            v
        }
        "plug" | "outlet" | "socket" | "cz" | "pc" => {
            let mut v = vec![obj(json!({"platform": "switch", "dp": 1}))];
            if energy != Some(false) {
                v.extend(energy_sensors("18", "19", "20"));
            }
            v
        }
        "multi_switch" | "multi_gang" => (1..=gangs.clamp(1, 8)).map(|i| obj(json!({"platform": "switch", "dp": i, "name": format!("Switch {i}")}))).collect(),
        "light" | "dj" | "dd" | "xdd" | "fwd" => vec![obj(json!({"platform": "light", "switch": 20, "mode": 21, "brightness": 22, "color_temp": 23, "color": 24}))],
        "light_v1" | "light_legacy" => vec![obj(json!({"platform": "light", "switch": 1, "mode": 2, "brightness": 3, "color_temp": 4, "color": 5, "brightness_min": 25, "brightness_max": 255, "color_temp_max": 255, "color_format": "rgb14"}))],
        "dimmer" | "tgq" | "tgkg" => vec![obj(json!({"platform": "light", "switch": 1, "brightness": 2}))],
        "cover" | "cl" | "clkg" => vec![obj(json!({"platform": "cover", "control": 1, "set_position": 2, "position": 3}))],
        "climate" | "thermostat" | "wk" | "wkf" | "kt" => vec![obj(json!({"platform": "climate", "switch": 1, "target_temperature": 2, "current_temperature": 3, "mode": 4}))],
        "fan" | "fs" | "fsd" => vec![obj(json!({"platform": "fan", "switch": 1, "speed": 3}))],
        "ir" | "ir_blaster" | "remote" | "wnykq" => {
            let mut v = vec![obj(json!({"platform": "remote"}))];
            if ir_sensors {
                v.push(obj(json!({"platform": "sensor", "key": "temperature", "name": "Temperature", "dp": 101, "scale": 0.1, "unit": "°C", "device_class": "temperature"})));
                v.push(obj(json!({"platform": "sensor", "key": "humidity", "name": "Humidity", "dp": 102, "unit": "%", "device_class": "humidity"})));
            }
            v
        }
        "sensor" | "binary_sensor" | "generic" | "" => vec![],
        o => bail!("unknown device type '{o}'"),
    })
}

/// Entity specs for a device object: built-in type entities (first one gets
/// device-level overrides) + explicit `entities`.
pub fn device_specs(dev: &Map<String, Value>) -> Result<Vec<Spec>> {
    let ty = s(dev, "type").or_else(|| s(dev, "category")).unwrap_or_else(|| "switch".into());
    let gangs = dev.get("gangs").and_then(Value::as_u64).unwrap_or(2) as u32;
    let energy = dev.get("energy").and_then(Value::as_bool);
    let ir_sensors = dev.get("ir_sensors").and_then(Value::as_bool).unwrap_or(true);
    let mut defs = builtin_entities(&ty, gangs, energy, ir_sensors)?;
    let overrides: Map<String, Value> = dev.iter().filter(|(k, _)| !DEVICE_KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    if let Some(first) = defs.first_mut() {
        for (k, v) in overrides {
            first.insert(k, v);
        }
    }
    if let Some(Value::Array(extra)) = dev.get("entities") {
        for e in extra {
            defs.push(e.as_object().cloned().ok_or_else(|| anyhow!("entities[] items must be objects"))?);
        }
    }
    let mut out: Vec<Spec> = vec![];
    for d in &defs {
        let mut sp = parse_entity(d)?;
        while out.iter().any(|o| o.key == sp.key) {
            sp.key.push('_');
        }
        out.push(sp);
    }
    Ok(out)
}

// ------------------------------------------------------------------ value helpers

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(s) => matches!(s.to_lowercase().as_str(), "true" | "on" | "1" | "open"),
        _ => false,
    }
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
}

fn values_eq(a: &Value, b: &Value) -> bool {
    a == b || value_str(a) == value_str(b)
}

fn value_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        o => o.to_string(),
    }
}

fn round_to(v: f64, digits: i32) -> f64 {
    let p = 10f64.powi(digits);
    (v * p).round() / p
}

/// Decimal places implied by a scale factor (0.1 → 1, 0.01 → 2, 1 → 0).
fn scale_digits(scale: f64) -> i32 {
    let mut d = 0;
    let mut s = scale.abs();
    while d < 6 && s > 0.0 && (s - s.round()).abs() > 1e-9 {
        s *= 10.0;
        d += 1;
    }
    d
}

/// Device brightness (`min..max`) → 1..255.
pub fn to_255(v: f64, min: f64, max: f64) -> i64 {
    (((v - min) / (max - min)) * 254.0 + 1.0).round().clamp(1.0, 255.0) as i64
}

/// 1..255 → device brightness (`min..max`).
pub fn from_255(b: f64, min: f64, max: f64) -> i64 {
    (min + (b.clamp(1.0, 255.0) - 1.0) / 254.0 * (max - min)).round() as i64
}

/// Parse a color string → (hue°, saturation 0..1, value 0..1).
pub fn parse_color(fmt: ColorFormat, s: &str) -> Option<(f64, f64, f64)> {
    let h = |a: usize, b: usize| s.get(a..b).and_then(|x| u32::from_str_radix(x, 16).ok()).map(f64::from);
    match fmt {
        ColorFormat::Hsv12 if s.len() == 12 => Some((h(0, 4)?.min(360.0), (h(4, 8)? / 1000.0).min(1.0), (h(8, 12)? / 1000.0).min(1.0))),
        ColorFormat::Rgb14 if s.len() == 14 => Some((h(6, 10)?.min(360.0), h(10, 12)? / 255.0, h(12, 14)? / 255.0)),
        _ => None,
    }
}

pub fn format_color(fmt: ColorFormat, hue: f64, sat: f64, val: f64) -> String {
    let (hue, sat, val) = (hue.rem_euclid(360.0), sat.clamp(0.0, 1.0), val.clamp(0.0, 1.0));
    match fmt {
        ColorFormat::Hsv12 => format!("{:04x}{:04x}{:04x}", hue.round() as u32 % 361, (sat * 1000.0).round() as u32, (val * 1000.0).round() as u32),
        ColorFormat::Rgb14 => {
            let [r, g, b] = hsv_to_rgb(hue, sat, val);
            format!("{r:02x}{g:02x}{b:02x}{:04x}{:02x}{:02x}", hue.round() as u32 % 361, (sat * 255.0).round() as u32, (val * 255.0).round() as u32)
        }
    }
}

pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> [u8; 3] {
    let c = v * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [((r + m) * 255.0).round() as u8, ((g + m) * 255.0).round() as u8, ((b + m) * 255.0).round() as u8]
}

pub fn rgb_to_hs(rgb: [f64; 3]) -> (f64, f64) {
    let [r, g, b] = rgb.map(|c| c.clamp(0.0, 255.0) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s)
}

// ------------------------------------------------------------------ state

/// Attributes known without any data (units, device classes), so offline
/// entities still describe themselves.
pub fn static_attrs(spec: &Spec) -> Attributes {
    match &spec.kind {
        Kind::Sensor { attrs, .. } | Kind::BinarySensor { attrs, .. } => attrs.clone(),
        _ => Attributes::new(),
    }
}

/// Entity state from the device's DP cache. `None`: nothing known yet.
pub fn state(spec: &Spec, dps: &Dps) -> Option<(String, Attributes)> {
    let onoff = |b: bool| if b { "on" } else { "off" }.to_owned();
    match &spec.kind {
        Kind::Switch { dp } => Some((onoff(truthy(dps.get(dp)?)), Attributes::new())),
        Kind::BinarySensor { dp, on, attrs } => {
            let v = dps.get(dp)?;
            Some((onoff(on.iter().any(|o| values_eq(o, v))), attrs.clone()))
        }
        Kind::Sensor { dps: ids, scale, precision, attrs } => {
            let v = ids.iter().find_map(|d| dps.get(d))?;
            let st = match v {
                Value::Number(_) => {
                    let x = v.as_f64()? * scale;
                    fmt_num(round_to(x, precision.unwrap_or_else(|| scale_digits(*scale))))
                }
                Value::Bool(b) => onoff(*b),
                o => value_str(o),
            };
            Some((st, attrs.clone()))
        }
        Kind::Light(l) => light_state(l, dps),
        Kind::Cover(c) => {
            let pos = c.position.as_ref().and_then(|d| num(dps.get(d))).or_else(|| c.set_position.as_ref().and_then(|d| num(dps.get(d))));
            let ctl = c.control.as_ref().and_then(|d| dps.get(d));
            let mut a = Attributes::new();
            let st = match pos {
                Some(p) => {
                    let p = if c.invert { 100.0 - p } else { p }.clamp(0.0, 100.0);
                    a.insert("current_position".into(), json!(p.round() as i64));
                    if p <= 0.0 { "closed" } else { "open" }
                }
                None => match ctl {
                    Some(v) if values_eq(v, &c.close) => "closed",
                    Some(_) => "open",
                    None => return None,
                },
            };
            Some((st.into(), a))
        }
        Kind::Climate(c) => {
            let mut a = Attributes::new();
            let mut modes: Vec<String> = vec![];
            if c.switch.is_some() {
                modes.push("off".into());
            }
            if c.mode.is_some() {
                modes.extend(c.modes.iter().map(|m| m.0.clone()));
            } else {
                modes.push("heat".into());
            }
            a.insert("hvac_modes".into(), json!(modes));
            a.insert("min_temp".into(), json!(c.min_temp));
            a.insert("max_temp".into(), json!(c.max_temp));
            a.insert("target_temp_step".into(), json!(if c.temp_scale < 1.0 { c.temp_scale } else { 1.0 }));
            a.insert("temperature_unit".into(), json!("°C"));
            if !c.presets.is_empty() {
                a.insert("preset_modes".into(), json!(c.presets.iter().map(value_str).collect::<Vec<_>>()));
            }
            let digits = scale_digits(c.temp_scale).max(scale_digits(c.current_temp_scale));
            if let Some(t) = c.target.as_ref().and_then(|d| num(dps.get(d))) {
                a.insert("temperature".into(), json!(round_to(t * c.temp_scale, digits)));
            }
            if let Some(t) = c.current.as_ref().and_then(|d| num(dps.get(d))) {
                a.insert("current_temperature".into(), json!(round_to(t * c.current_temp_scale, digits)));
            }
            let raw_mode = c.mode.as_ref().and_then(|d| dps.get(d));
            if let Some(m) = raw_mode {
                a.insert("tuya_mode".into(), m.clone());
                if !c.presets.is_empty() {
                    a.insert("preset_mode".into(), json!(value_str(m)));
                }
            }
            let on = match &c.switch {
                Some(d) => truthy(dps.get(d)?),
                None => true,
            };
            let st = if !on {
                "off".to_owned()
            } else {
                raw_mode.and_then(|m| c.modes.iter().find(|(_, v)| values_eq(v, m)).map(|x| x.0.clone())).unwrap_or_else(|| "heat".into())
            };
            Some((st, a))
        }
        Kind::Fan(fc) => {
            let mut a = Attributes::new();
            let on = match &fc.switch {
                Some(d) => truthy(dps.get(d)?),
                None => true,
            };
            if let Some(v) = fc.speed.as_ref().and_then(|d| dps.get(d)) {
                if let Some(p) = fan_percentage(fc, v) {
                    a.insert("percentage".into(), json!(if on { p } else { 0 }));
                }
            }
            if let Some(l) = &fc.levels {
                a.insert("percentage_step".into(), json!(100.0 / l.len() as f64));
            }
            Some((onoff(on), a))
        }
        Kind::Remote(_) => Some(("on".into(), Attributes::new())),
    }
}

fn light_state(l: &LightCfg, dps: &Dps) -> Option<(String, Attributes)> {
    let on = match &l.switch {
        Some(d) => truthy(dps.get(d)?),
        None => l.brightness.as_ref().and_then(|d| num(dps.get(d))).map(|b| b > 0.0)?,
    };
    let mut a = Attributes::new();
    let mut modes: Vec<&str> = vec![];
    if l.color_temp.is_some() {
        modes.push("color_temp");
    }
    if l.color.is_some() {
        modes.push("hs");
    }
    if modes.is_empty() {
        modes.push(if l.brightness.is_some() { "brightness" } else { "onoff" });
    }
    a.insert("supported_color_modes".into(), json!(modes));
    if l.color_temp.is_some() {
        a.insert("min_color_temp_kelvin".into(), json!(l.kelvin_min as i64));
        a.insert("max_color_temp_kelvin".into(), json!(l.kelvin_max as i64));
    }
    let mode = l.mode.as_ref().and_then(|d| dps.get(d)).and_then(Value::as_str).unwrap_or("white");
    let color = l.color.as_ref().and_then(|d| dps.get(d)).and_then(Value::as_str).and_then(|c| parse_color(l.color_format, c));
    let colour_mode = mode == "colour" && color.is_some();
    let cm = if colour_mode {
        "hs"
    } else if l.color_temp.is_some() {
        "color_temp"
    } else {
        modes[0]
    };
    a.insert("color_mode".into(), json!(cm));
    if !l.effects.is_empty() {
        a.insert("effect_list".into(), json!(l.effects));
        a.insert("effect".into(), json!(mode));
    }
    if let Some((h, s, v)) = color {
        a.insert("hs_color".into(), json!([round_to(h, 1), round_to(s * 100.0, 1)]));
        a.insert("rgb_color".into(), json!(hsv_to_rgb(h, s, 1.0)));
        if on && colour_mode {
            a.insert("brightness".into(), json!((v * 255.0).round().clamp(1.0, 255.0) as i64));
        }
    }
    if on && !colour_mode {
        if let Some(b) = l.brightness.as_ref().and_then(|d| num(dps.get(d))) {
            a.insert("brightness".into(), json!(to_255(b, l.brightness_min, l.brightness_max)));
        }
    }
    if let Some(ct) = l.color_temp.as_ref().and_then(|d| num(dps.get(d))) {
        let k = l.kelvin_min + (ct / l.color_temp_max).clamp(0.0, 1.0) * (l.kelvin_max - l.kelvin_min);
        a.insert("color_temp_kelvin".into(), json!(k.round() as i64));
    }
    Some((if on { "on" } else { "off" }.into(), a))
}

fn fan_percentage(fc: &FanCfg, v: &Value) -> Option<i64> {
    match &fc.levels {
        Some(levels) => {
            let i = levels.iter().position(|l| values_eq(l, v))?;
            Some(((i + 1) as f64 * 100.0 / levels.len() as f64).round() as i64)
        }
        None => {
            let x = num(Some(v))?;
            let span = fc.speed_max - fc.speed_min + 1.0;
            Some((((x - fc.speed_min + 1.0) / span) * 100.0).round().clamp(0.0, 100.0) as i64)
        }
    }
}

fn fan_value(fc: &FanCfg, pct: f64) -> Value {
    let pct = pct.clamp(1.0, 100.0);
    match &fc.levels {
        Some(levels) => {
            let i = ((pct / 100.0 * levels.len() as f64).ceil() as usize).clamp(1, levels.len()) - 1;
            levels[i].clone()
        }
        None => {
            let span = fc.speed_max - fc.speed_min + 1.0;
            json!(((pct / 100.0 * span).ceil() + fc.speed_min - 1.0).clamp(fc.speed_min, fc.speed_max) as i64)
        }
    }
}

// ------------------------------------------------------------------ commands

fn need(dp: &Option<String>, what: &str) -> Result<String> {
    dp.clone().ok_or_else(|| anyhow!("this entity has no {what} data point"))
}

fn dnum(data: &Map<String, Value>, k: &str) -> Option<f64> {
    num(data.get(k))
}

/// DPs to write for an entity service call. `dps` is the current cache.
pub fn command(spec: &Spec, service: &str, data: &Map<String, Value>, dps: &Dps) -> Result<Dps> {
    let mut out = Dps::new();
    match (&spec.kind, service) {
        (Kind::Switch { dp }, "turn_on" | "turn_off") => {
            out.insert(dp.clone(), json!(service == "turn_on"));
        }
        (Kind::Light(l), "turn_off") => match &l.switch {
            Some(d) => {
                out.insert(d.clone(), json!(false));
            }
            None => {
                out.insert(need(&l.brightness, "brightness")?, json!(0));
            }
        },
        (Kind::Light(l), "turn_on") => light_on(l, data, dps, &mut out)?,
        (Kind::Cover(c), "open_cover" | "close_cover" | "stop_cover") => {
            let v = match service {
                "open_cover" => &c.open,
                "close_cover" => &c.close,
                _ => &c.stop,
            };
            out.insert(need(&c.control, "control")?, v.clone());
        }
        (Kind::Cover(c), "set_cover_position") => {
            let p = dnum(data, "position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0);
            let p = if c.invert { 100.0 - p } else { p };
            out.insert(need(&c.set_position, "position")?, json!(p.round() as i64));
        }
        (Kind::Climate(c), "turn_on" | "turn_off") => {
            out.insert(need(&c.switch, "switch")?, json!(service == "turn_on"));
        }
        (Kind::Climate(c), "set_preset_mode") => {
            let p = data.get("preset_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("preset_mode required"))?;
            let raw = c.presets.iter().find(|v| value_str(v) == p).cloned().ok_or_else(|| anyhow!("unsupported preset_mode {p}"))?;
            out.insert(need(&c.mode, "mode")?, raw);
        }
        (Kind::Climate(c), "set_hvac_mode") => climate_mode(c, data.get("hvac_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("hvac_mode required"))?, &mut out)?,
        (Kind::Climate(c), "set_temperature") => {
            let t = dnum(data, "temperature").ok_or_else(|| anyhow!("temperature required"))?.clamp(c.min_temp, c.max_temp);
            out.insert(need(&c.target, "target temperature")?, json!((t / c.temp_scale).round() as i64));
            if let Some(m) = data.get("hvac_mode").and_then(Value::as_str) {
                climate_mode(c, m, &mut out)?;
            }
        }
        (Kind::Fan(fc), "turn_off") => {
            out.insert(need(&fc.switch, "switch")?, json!(false));
        }
        (Kind::Fan(fc), "turn_on" | "set_percentage") => {
            let pct = dnum(data, "percentage");
            if pct == Some(0.0) {
                out.insert(need(&fc.switch, "switch")?, json!(false));
            } else {
                if let Some(d) = &fc.switch {
                    out.insert(d.clone(), json!(true));
                }
                match (pct, &fc.speed) {
                    (Some(p), Some(d)) => {
                        out.insert(d.clone(), fan_value(fc, p));
                    }
                    (Some(_), None) => bail!("this fan has no speed data point"),
                    (None, _) if service == "set_percentage" => bail!("percentage required"),
                    _ => {}
                }
            }
        }
        (k, s) => bail!("{}.{s} is not supported by this Tuya entity", Spec { key: String::new(), name: None, kind: k.clone() }.domain()),
    }
    Ok(out)
}

fn climate_mode(c: &ClimateCfg, mode: &str, out: &mut Dps) -> Result<()> {
    if mode == "off" {
        out.insert(need(&c.switch, "switch")?, json!(false));
        return Ok(());
    }
    if let Some(d) = &c.switch {
        out.insert(d.clone(), json!(true));
    }
    if let Some(d) = &c.mode {
        let raw = c.modes.iter().find(|(m, _)| m == mode).map(|x| x.1.clone()).ok_or_else(|| anyhow!("unsupported hvac_mode {mode}"))?;
        out.insert(d.clone(), raw);
    }
    Ok(())
}

fn light_on(l: &LightCfg, data: &Map<String, Value>, dps: &Dps, out: &mut Dps) -> Result<()> {
    let bri = dnum(data, "brightness").or_else(|| dnum(data, "brightness_pct").map(|p| p * 2.55)).map(|b| b.clamp(0.0, 255.0));
    if bri.map(|b| b < 0.5) == Some(true) {
        return command(&Spec { key: String::new(), name: None, kind: Kind::Light(l.clone()) }, "turn_off", data, dps).map(|m| out.extend(m));
    }
    if let Some(d) = &l.switch {
        out.insert(d.clone(), json!(true));
    }
    let hs = data
        .get("hs_color")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 2)
        .map(|a| (num(a.first()).unwrap_or(0.0), num(a.get(1)).unwrap_or(0.0) / 100.0))
        .or_else(|| {
            let rgb = data.get("rgb_color").and_then(Value::as_array).filter(|a| a.len() == 3)?;
            Some(rgb_to_hs([num(rgb.first())?, num(rgb.get(1))?, num(rgb.get(2))?]))
        });
    let kelvin = dnum(data, "color_temp_kelvin").or_else(|| dnum(data, "kelvin")).or_else(|| dnum(data, "color_temp").filter(|m| *m > 0.0).map(|m| 1e6 / m));
    let cur_color = l.color.as_ref().and_then(|d| dps.get(d)).and_then(Value::as_str).and_then(|c| parse_color(l.color_format, c));
    let cur_mode = l.mode.as_ref().and_then(|d| dps.get(d)).and_then(Value::as_str).unwrap_or("white");
    let set_mode = |out: &mut Dps, m: &str| {
        if let Some(d) = &l.mode {
            out.insert(d.clone(), json!(m));
        }
    };
    if let Some(e) = data.get("effect").and_then(Value::as_str) {
        if !l.effects.iter().any(|x| x == e) {
            bail!("unsupported effect {e}");
        }
        set_mode(out, e);
        return Ok(());
    }
    if let (Some((h, s)), Some(cd)) = (hs, &l.color) {
        let v = bri.map(|b| b / 255.0).or(cur_color.map(|c| c.2)).unwrap_or(1.0).max(0.01);
        set_mode(out, "colour");
        out.insert(cd.clone(), json!(format_color(l.color_format, h, s, v)));
    } else if let (Some(k), Some(ctd)) = (kelvin, &l.color_temp) {
        let ct = ((k - l.kelvin_min) / (l.kelvin_max - l.kelvin_min)).clamp(0.0, 1.0) * l.color_temp_max;
        set_mode(out, "white");
        out.insert(ctd.clone(), json!(ct.round() as i64));
        if let (Some(b), Some(bd)) = (bri, &l.brightness) {
            out.insert(bd.clone(), json!(from_255(b, l.brightness_min, l.brightness_max)));
        }
    } else if let Some(b) = bri {
        match (cur_mode == "colour", cur_color, &l.color, &l.brightness) {
            (true, Some((h, s, _)), Some(cd), _) => {
                out.insert(cd.clone(), json!(format_color(l.color_format, h, s, (b / 255.0).max(0.01))));
            }
            (_, _, _, Some(bd)) => {
                out.insert(bd.clone(), json!(from_255(b, l.brightness_min, l.brightness_max)));
            }
            _ => {}
        }
    } else if hs.is_some() || kelvin.is_some() {
        bail!("this light does not support the requested color mode");
    }
    Ok(())
}
