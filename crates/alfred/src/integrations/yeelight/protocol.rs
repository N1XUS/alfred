//! Yeelight LAN protocol: newline-delimited JSON over TCP 55443, the
//! SSDP-like discovery on 239.255.255.250:1982, model capabilities and the
//! built-in color flows (`start_cf` expressions).

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;

pub const PORT: u16 = 55443;
pub const DISCOVERY_PORT: u16 = 1982;
pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
pub const MSEARCH: &str = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1982\r\nMAN: \"ssdp:discover\"\r\nST: wifi_bulb\r\n";

/// Properties read with `get_prop` (unsupported ones come back as "").
pub const PROPS: [&str; 16] = [
    "power",
    "bright",
    "ct",
    "rgb",
    "hue",
    "sat",
    "color_mode",
    "flowing",
    "name",
    "nl_br",
    "active_mode",
    "bg_power",
    "bg_bright",
    "bg_ct",
    "bg_rgb",
    "bg_lmode",
];

pub type Props = BTreeMap<String, String>;

/// One request line (`\r\n` terminated).
pub fn encode(id: u64, method: &str, params: &[Value]) -> String {
    format!("{}\r\n", json!({"id": id, "method": method, "params": params}))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Reply {
        id: u64,
        result: Result<Vec<Value>, String>,
    },
    /// Unsolicited state change (`{"method":"props","params":{...}}`).
    Props(Props),
}

pub fn prop_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn decode(line: &str) -> Option<Msg> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v["method"] == "props" {
        let p = v["params"].as_object()?;
        // Ceiling lamps report the main light as `main_power`.
        return Some(Msg::Props(p.iter().map(|(k, v)| (if k == "main_power" { "power".into() } else { k.clone() }, prop_str(v))).collect()));
    }
    let id = v["id"].as_u64()?;
    let result = match v.get("error") {
        Some(e) => Err(e["message"].as_str().map(str::to_owned).unwrap_or_else(|| e.to_string())),
        None => Ok(v["result"].as_array().cloned().unwrap_or_default()),
    };
    Some(Msg::Reply { id, result })
}

/// `get_prop` result (values in request order) → map without empty values.
pub fn props_from_result(names: &[&str], result: &[Value]) -> Props {
    names.iter().zip(result).map(|(k, v)| ((*k).to_owned(), prop_str(v))).filter(|(_, v)| !v.is_empty()).collect()
}

// ---------------------------------------------------------------- models

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelCaps {
    pub color: bool,
    /// Has adjustable white (mono bulbs only dim).
    pub ct: bool,
    pub min_k: u32,
    pub max_k: u32,
    /// Moonlight / nightlight mode (`active_mode`, `set_power` mode 5).
    pub nightlight: bool,
}

/// Capabilities from the model name the bulb advertises (`color`, `color4`,
/// `stripe`, `strip1`, `bslamp2`, `ceiling4`, `mono1`, `ct_bulb`, ...).
pub fn model_caps(model: &str) -> ModelCaps {
    let m = model.to_ascii_lowercase();
    let color = ["color", "strip", "bslamp", "lamp15", "rgb"].iter().any(|p| m.starts_with(p));
    let mono = m.starts_with("mono");
    let (min_k, max_k) = if color { (1700, 6500) } else { (2700, 6500) };
    ModelCaps { color, ct: !mono, min_k, max_k, nightlight: m.starts_with("ceil") }
}

/// Model guessed from `get_prop` when the entry has no `model` option (the
/// TCP protocol doesn't report it; discovery/scan pre-fill it).
pub fn guess_model(p: &Props) -> &'static str {
    if p.contains_key("rgb") || p.contains_key("hue") {
        "color"
    } else if p.contains_key("active_mode") {
        "ceiling"
    } else if p.contains_key("ct") {
        "ct_bulb"
    } else {
        "mono"
    }
}

// ---------------------------------------------------------------- effects

/// One flow step: duration ms, mode (1 rgb, 2 ct, 7 sleep), value, brightness %.
type Step = (u32, u8, u32, u8);

/// Built-in effects (subset of HA's yeelight list): name, repeat count
/// (0 = forever), action after the flow (0 recover, 1 stay, 2 off), steps.
const EFFECTS: &[(&str, u32, u8, &[Step])] = &[
    (
        "Disco",
        0,
        0,
        &[
            (250, 1, 0xFF0000, 100),
            (250, 1, 0xFF0000, 1),
            (250, 1, 0x80FF00, 100),
            (250, 1, 0x80FF00, 1),
            (250, 1, 0x00FFFF, 100),
            (250, 1, 0x00FFFF, 1),
            (250, 1, 0x8000FF, 100),
            (250, 1, 0x8000FF, 1),
        ],
    ),
    ("Temp", 0, 0, &[(40000, 2, 1700, 100), (40000, 2, 6500, 100)]),
    ("Strobe", 0, 0, &[(50, 2, 6500, 100), (50, 2, 6500, 1)]),
    (
        "Strobe color",
        0,
        0,
        &[(50, 1, 0xFF0000, 100), (50, 1, 0x00FF00, 100), (50, 1, 0x0000FF, 100), (50, 1, 0xFFFF00, 100), (50, 1, 0xFF00FF, 100), (50, 1, 0x00FFFF, 100)],
    ),
    ("Alarm", 0, 0, &[(250, 1, 0xFF0000, 100), (250, 1, 0xFF0000, 60)]),
    ("Police", 0, 0, &[(300, 1, 0xFF0000, 100), (300, 1, 0x0000FF, 100)]),
    (
        "Police2",
        0,
        0,
        &[
            (200, 1, 0xFF0000, 100),
            (200, 1, 0xFF0000, 1),
            (200, 1, 0xFF0000, 100),
            (200, 7, 0, 0),
            (200, 1, 0x0000FF, 100),
            (200, 1, 0x0000FF, 1),
            (200, 1, 0x0000FF, 100),
            (200, 7, 0, 0),
        ],
    ),
    ("Christmas", 0, 0, &[(500, 1, 0xFF0000, 100), (3000, 7, 0, 0), (500, 1, 0x00FF00, 100), (3000, 7, 0, 0)]),
    ("RGB", 0, 0, &[(1000, 1, 0xFF0000, 100), (1000, 1, 0x00FF00, 100), (1000, 1, 0x0000FF, 100)]),
    (
        "Random Loop",
        0,
        0,
        &[(750, 1, 0xE91E63, 100), (750, 1, 0x3F51B5, 100), (750, 1, 0x4CAF50, 100), (750, 1, 0xFF9800, 100), (750, 1, 0x9C27B0, 100), (750, 1, 0x00BCD4, 100)],
    ),
    ("Romance", 0, 0, &[(4000, 1, 0x591515, 50), (4000, 1, 0x66142A, 50), (4000, 1, 0x8B1A1A, 50)]),
    (
        "Candle Flicker",
        0,
        0,
        &[
            (800, 2, 2700, 50),
            (800, 2, 2700, 30),
            (1200, 2, 2700, 80),
            (800, 2, 2700, 60),
            (1200, 2, 2700, 90),
            (2400, 2, 2700, 50),
            (1200, 2, 2700, 80),
            (800, 2, 2700, 60),
            (400, 2, 2700, 70),
        ],
    ),
    ("Sunrise", 1, 1, &[(50, 1, 0xFF4D00, 1), (180000, 1, 0xFFA700, 10), (420000, 2, 5000, 100)]),
    ("Sunset", 1, 2, &[(50, 2, 2700, 10), (180000, 1, 0xFF4D00, 5), (420000, 1, 0xFF4D00, 1)]),
    ("Home", 1, 1, &[(500, 2, 3200, 80)]),
    ("Night Mode", 1, 1, &[(500, 1, 0xFF9900, 1)]),
];

pub const STOP: &str = "Stop";

/// `"duration,mode,value,brightness,..."`.
pub fn flow_expr(steps: &[Step]) -> String {
    steps.iter().map(|(d, m, v, b)| format!("{d},{m},{v},{b}")).collect::<Vec<_>>().join(",")
}

/// `start_cf` params for an effect: [count × steps, action, expression].
pub fn effect_params(name: &str) -> Option<[Value; 3]> {
    let (_, count, action, steps) = EFFECTS.iter().find(|e| e.0.eq_ignore_ascii_case(name))?;
    Some([json!(count * steps.len() as u32), json!(action), json!(flow_expr(steps))])
}

/// Effect names usable on a light (color flows only on color lights).
pub fn effect_list(color: bool) -> Vec<String> {
    let mut v: Vec<String> = EFFECTS.iter().filter(|e| color || e.3.iter().all(|s| s.1 != 1)).map(|e| e.0.to_owned()).collect();
    v.push(STOP.into());
    v
}

/// Flash (`flash: short|long`): blink 1 or 3 times, then restore.
pub fn flash_params(long: bool) -> [Value; 3] {
    let n = if long { 3 } else { 1 };
    [json!(2 * n), json!(0), json!(flow_expr(&[(250, 2, 6500, 100), (250, 2, 6500, 1)]))]
}

// ---------------------------------------------------------------- discovery

/// One discovery answer / NOTIFY advertisement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Advert {
    /// `0x000000000015243f` as sent (lower-cased).
    pub id: String,
    pub host: String,
    pub port: u16,
    pub model: String,
    pub fw_ver: String,
    pub name: String,
    pub support: Vec<String>,
    /// `Cache-Control: max-age=N` seconds (at most a day: anyone on the network can send one).
    pub max_age: Option<u64>,
}

/// Parse a `NOTIFY * HTTP/1.1` advertisement or an `HTTP/1.1 200 OK` search reply.
pub fn parse_advert(text: &str) -> Option<Advert> {
    let mut lines = text.lines();
    let first = lines.next()?.trim();
    if !(first.starts_with("NOTIFY") || first.starts_with("HTTP/1.1 200")) {
        return None;
    }
    let mut a = Advert::default();
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "location" => {
                let hp = v.strip_prefix("yeelight://")?;
                let (h, p) = hp.rsplit_once(':').map(|(h, p)| (h, p.trim_end_matches('/').parse().ok())).unwrap_or((hp, None));
                a.host = h.to_owned();
                a.port = p.unwrap_or(PORT);
            }
            "id" => a.id = v.to_ascii_lowercase(),
            "model" => a.model = v.to_owned(),
            "fw_ver" => a.fw_ver = v.to_owned(),
            "name" => a.name = v.to_owned(),
            "support" => a.support = v.split_whitespace().map(str::to_owned).collect(),
            "cache-control" => a.max_age = v.split(',').find_map(|p| p.trim().strip_prefix("max-age=")?.trim().parse().ok()).map(|s: u64| s.min(86_400)),
            _ => {}
        }
    }
    (!a.id.is_empty() && !a.host.is_empty()).then_some(a)
}

/// `host` option value: plain IP, `ip:port` when not the default port.
pub fn host_opt(a: &Advert) -> String {
    if a.port == PORT {
        a.host.clone()
    } else {
        format!("{}:{}", a.host, a.port)
    }
}

pub fn display_name(a: &Advert) -> String {
    if !a.name.is_empty() {
        a.name.clone()
    } else if a.model.is_empty() {
        "Yeelight".into()
    } else {
        format!("Yeelight {}", a.model)
    }
}
