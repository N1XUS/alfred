//! WiZ (Signify) local protocol: JSON over UDP 38899, replies to the sender.
//! `{"method":…,"params":{…}}` → `{"method":…,"env":"pro","result":{…}}` or
//! `{"error":{"code":…,"message":…}}`. Pure (no I/O), tested.
//!
//! Bulb class from `moduleName` (`ESP01_SHRGB1C_31` → `SHRGB1C` → RGB), like
//! pywizlight's `BulbType.from_data`; kelvin range from `getModelConfig`
//! `cctRange`, else `getUserConfig` `extRange` / `whiteRange`, else defaults.

use crate::integrations::wifi_common::{pct_to_255, LightCaps, LightCmd, LightState};
use serde_json::{json, Map, Value};

pub const PORT: u16 = 38899;
pub const PUSH_PORT: u16 = 38900;
/// Fake phone MAC the hub registers with (any 12 hex digits; pywizlight uses a random one).
pub const HUB_MAC: &str = "a1fed0000001";

pub fn request(method: &str, params: Value) -> Vec<u8> {
    json!({"method": method, "params": params}).to_string().into_bytes()
}

/// Push registration (`register: false` = the discovery probe).
pub fn registration(phone_ip: &str, register: bool) -> Vec<u8> {
    request("registration", json!({"phoneIp": phone_ip, "register": register, "phoneMac": HUB_MAC}))
}

/// A decoded datagram.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub method: String,
    /// `result` (replies) or `params` (pushed `syncPilot` / `firstBeat`).
    pub body: Value,
    pub error: Option<String>,
}

pub fn parse(b: &[u8]) -> Option<Reply> {
    let mut v: Value = serde_json::from_slice(b).ok()?;
    let method = v["method"].as_str().unwrap_or_default().to_owned();
    let error = v.get("error").filter(|e| !e.is_null()).map(|e| e["message"].as_str().map(str::to_owned).unwrap_or_else(|| e.to_string()));
    let body = if v.get("result").is_some() { v["result"].take() } else { v["params"].take() };
    (!method.is_empty() || error.is_some()).then_some(Reply { method, body, error })
}

// ---------------------------------------------------------------- bulb type

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Dimmable white (brightness only).
    Dw,
    /// Tunable white.
    Tw,
    Rgb,
    Socket,
    /// Ceiling fan with a dimmable light.
    FanDim,
}

impl Class {
    pub fn label(self) -> &'static str {
        match self {
            Class::Dw => "Dimmable White",
            Class::Tw => "Tunable White",
            Class::Rgb => "RGB Light",
            Class::Socket => "Smart Plug",
            Class::FanDim => "Fan",
        }
    }
    pub fn is_light(self) -> bool {
        !matches!(self, Class::Socket)
    }
}

/// What one device is (from `getSystemConfig` + optional model / user config).
#[derive(Debug, Clone, PartialEq)]
pub struct BulbType {
    pub class: Class,
    pub module: String,
    pub fw: Option<String>,
    pub min_kelvin: u32,
    pub max_kelvin: u32,
    /// White LEDs next to RGB (1 = RGBW, 2 = RGBWW).
    pub white_channels: u8,
    pub fan_speeds: u8,
}

/// `getSystemConfig` result → (mac `aa:bb:…`, module name, fw).
pub fn system_config(r: &Value) -> Option<(String, String, Option<String>)> {
    let mac = crate::integrations::tvcommon::norm_mac(r["mac"].as_str()?)?;
    Some((mac, r["moduleName"].as_str().unwrap_or_default().to_owned(), r["fwVersion"].as_str().map(str::to_owned)))
}

/// pywizlight's table: the module name's second part (`SHRGB1C`, `SHTW3`,
/// `SOCKET`, `FANDIMS`…); anything else (or no name) = dimmable white.
pub fn class_of(module: &str) -> Class {
    let ident = module.split('_').nth(1).unwrap_or_default().to_uppercase();
    if ident.contains("RGB") {
        Class::Rgb
    } else if ident.contains("TW") {
        Class::Tw
    } else if ident.contains("SOCKET") {
        Class::Socket
    } else if ident.contains("FANDIM") {
        Class::FanDim
    } else {
        Class::Dw
    }
}

fn kelvin_list(v: &Value) -> Option<(u32, u32)> {
    let l: Vec<u32> = v.as_array()?.iter().filter_map(Value::as_u64).filter(|k| (1000..=10000).contains(k)).map(|k| k as u32).collect();
    Some((*l.iter().min()?, *l.iter().max()?))
}

/// Build the type from the three config replies (`model` / `user` = None when the bulb lacks the method).
pub fn bulb_type(sys: &Value, model: Option<&Value>, user: Option<&Value>) -> BulbType {
    let module = sys["moduleName"].as_str().unwrap_or_default().to_owned();
    let class = class_of(&module);
    let range =
        model.and_then(|m| kelvin_list(&m["cctRange"])).or_else(|| user.and_then(|u| kelvin_list(&u["extRange"]).or_else(|| kelvin_list(&u["whiteRange"]))));
    let (min_kelvin, max_kelvin) = range.unwrap_or(if class == Class::Rgb { (2200, 6500) } else { (2700, 6500) });
    let white_channels = model.and_then(|m| m["nowc"].as_u64()).map(|n| n.min(2) as u8).unwrap_or(1);
    let fan_speeds = model.and_then(|m| m["fanSpeed"].as_u64()).filter(|n| *n > 0).unwrap_or(6).min(20) as u8;
    BulbType { class, module, fw: sys["fwVersion"].as_str().map(str::to_owned), min_kelvin, max_kelvin, white_channels, fan_speeds }
}

impl BulbType {
    pub fn caps(&self) -> LightCaps {
        let modes: &[&'static str] = match self.class {
            Class::Rgb => &["color_temp", "rgb"],
            Class::Tw => &["color_temp"],
            Class::Socket => &["onoff"],
            Class::Dw | Class::FanDim => &["brightness"],
        };
        let mut c = LightCaps::new(modes).kelvin(self.min_kelvin, self.max_kelvin);
        c.effects = self.scenes().iter().map(|(_, n)| (*n).to_owned()).collect();
        c
    }

    /// Scenes this class supports (pywizlight `get_supported_scenes`).
    pub fn scenes(&self) -> Vec<(u16, &'static str)> {
        let ids: &[u16] = match self.class {
            Class::Rgb => return SCENES.to_vec(),
            Class::Tw => &TW_SCENES,
            Class::Dw => &DW_SCENES,
            Class::Socket | Class::FanDim => &[],
        };
        SCENES.iter().filter(|(id, _)| ids.contains(id)).copied().collect()
    }

    /// Scenes that show several colours at once (RGB lights only). WiZ has no
    /// local per-segment / gradient command, so these are what the UI offers
    /// in place of a gradient picker (`multicolor_effects` attribute).
    pub fn multicolor_effects(&self) -> Vec<&'static str> {
        if self.class != Class::Rgb {
            return vec![];
        }
        SCENES.iter().filter(|(id, _)| MULTICOLOR_SCENES.contains(id)).map(|(_, n)| *n).collect()
    }
}

/// Multi-colour dynamic scenes (Ocean, Romance, Sunset, Party, Fireplace,
/// Forest, Pastel Colors, Spring … Halloween).
const MULTICOLOR_SCENES: [u16; 16] = [1, 2, 3, 4, 5, 7, 8, 20, 21, 22, 23, 24, 25, 26, 27, 28];

/// Built-in scenes (WiZ app names, as pywizlight / HA).
pub const SCENES: [(u16, &str); 33] = [
    (1, "Ocean"),
    (2, "Romance"),
    (3, "Sunset"),
    (4, "Party"),
    (5, "Fireplace"),
    (6, "Cozy"),
    (7, "Forest"),
    (8, "Pastel Colors"),
    (9, "Wake up"),
    (10, "Bedtime"),
    (11, "Warm White"),
    (12, "Daylight"),
    (13, "Cool white"),
    (14, "Night light"),
    (15, "Focus"),
    (16, "Relax"),
    (17, "True colors"),
    (18, "TV time"),
    (19, "Plantgrowth"),
    (20, "Spring"),
    (21, "Summer"),
    (22, "Fall"),
    (23, "Deepdive"),
    (24, "Jungle"),
    (25, "Mojito"),
    (26, "Club"),
    (27, "Christmas"),
    (28, "Halloween"),
    (29, "Candlelight"),
    (30, "Golden white"),
    (31, "Pulse"),
    (32, "Steampunk"),
    (1000, "Rhythm"),
];
const TW_SCENES: [u16; 14] = [6, 9, 10, 11, 12, 13, 14, 15, 16, 18, 29, 30, 31, 32];
const DW_SCENES: [u16; 8] = [9, 10, 13, 14, 29, 30, 31, 32];

pub fn scene_name(id: u64) -> Option<&'static str> {
    SCENES.iter().find(|(i, _)| *i as u64 == id).map(|(_, n)| *n)
}

pub fn scene_id(name: &str) -> Option<u16> {
    SCENES.iter().find(|(_, n)| n.eq_ignore_ascii_case(name.trim())).map(|(i, _)| *i)
}

pub const MIN_SPEED: u8 = 10;
pub const MAX_SPEED: u8 = 200;

// ---------------------------------------------------------------- pilot (state)

/// `getPilot` result / `syncPilot` params.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pilot {
    pub on: bool,
    /// 10-100 (0 = not reported).
    pub dimming: u8,
    pub temp: Option<u32>,
    /// r, g, b, c (cool white), w (warm white).
    pub rgbcw: Option<[u8; 5]>,
    pub scene: u16,
    pub speed: Option<u8>,
    pub rssi: Option<i64>,
    pub fan_on: Option<bool>,
    /// 1-`fan_speeds`.
    pub fan_speed: Option<u8>,
    /// 1 = normal, 2 = breeze.
    pub fan_mode: Option<u8>,
    pub fan_reverse: Option<bool>,
}

fn byte(v: &Value) -> Option<u8> {
    v.as_u64().map(|n| n.min(255) as u8)
}

pub fn pilot(r: &Value) -> Pilot {
    let has = |k: &str| r.get(k).is_some_and(|v| !v.is_null());
    let rgbcw = (has("r") || has("g") || has("b") || has("c") || has("w")).then(|| ["r", "g", "b", "c", "w"].map(|k| byte(&r[k]).unwrap_or(0)));
    Pilot {
        on: r["state"].as_bool().unwrap_or(false),
        dimming: byte(&r["dimming"]).unwrap_or(0).min(100),
        temp: r["temp"].as_u64().filter(|t| *t > 0).map(|t| t as u32),
        rgbcw,
        scene: r["sceneId"].as_u64().unwrap_or(0).min(u16::MAX as u64) as u16,
        speed: byte(&r["speed"]),
        rssi: r["rssi"].as_i64(),
        fan_on: r["fanState"].as_u64().map(|v| v != 0),
        fan_speed: byte(&r["fanSpeed"]),
        fan_mode: byte(&r["fanMode"]),
        fan_reverse: r["fanRevrs"].as_u64().map(|v| v != 0),
    }
}

impl Pilot {
    /// Merge a push (`syncPilot` carries only the active mode's fields).
    pub fn merge_push(&mut self, r: &Value) {
        let p = pilot(r);
        let fan = (self.fan_on, self.fan_speed, self.fan_mode, self.fan_reverse);
        let speed = self.speed;
        *self = Pilot {
            speed: p.speed.or(speed),
            fan_on: p.fan_on.or(fan.0),
            fan_speed: p.fan_speed.or(fan.1),
            fan_mode: p.fan_mode.or(fan.2),
            fan_reverse: p.fan_reverse.or(fan.3),
            ..p
        };
    }

    /// RGB with the white channels folded back in (approximation for `rgb_color`).
    pub fn rgb(&self) -> Option<[u8; 3]> {
        let [r, g, b, c, w] = self.rgbcw?;
        let white = c.max(w) as u16;
        Some([r, g, b].map(|x| (x as u16 + white).min(255) as u8))
    }

    pub fn light_state(&self, t: &BulbType) -> LightState {
        let effect = (self.scene > 0).then(|| scene_name(self.scene as u64)).flatten().map(str::to_owned).filter(|e| t.scenes().iter().any(|(_, n)| n == e));
        let (mode, rgb, kelvin) = match (t.class, self.temp, self.rgb()) {
            (Class::Rgb | Class::Tw, Some(k), _) => (Some("color_temp"), None, Some(k)),
            (Class::Rgb, None, Some(rgb)) if self.scene == 0 => (Some("rgb"), Some(rgb), None),
            _ => (None, None, None),
        };
        LightState { on: self.on, brightness: (self.dimming > 0).then(|| pct_to_255(self.dimming as f64).max(1)), mode, hs: None, rgb, kelvin, effect }
    }

    /// Optimistic update after a successful `setPilot`.
    pub fn apply(&mut self, params: &Map<String, Value>) {
        if let Some(s) = params.get("state").and_then(Value::as_bool) {
            self.on = s;
        }
        if let Some(d) = params.get("dimming").and_then(byte) {
            self.dimming = d;
        }
        if let Some(k) = params.get("temp").and_then(Value::as_u64) {
            (self.temp, self.rgbcw, self.scene) = (Some(k as u32), None, 0);
        }
        if params.contains_key("r") {
            let g = |k: &str| params.get(k).and_then(byte).unwrap_or(0);
            (self.temp, self.rgbcw, self.scene) = (None, Some([g("r"), g("g"), g("b"), g("c"), g("w")]), 0);
        }
        if let Some(s) = params.get("sceneId").and_then(Value::as_u64) {
            (self.scene, self.temp, self.rgbcw) = (s as u16, None, None);
        }
        if let Some(s) = params.get("speed").and_then(byte) {
            self.speed = Some(s);
        }
        if let Some(v) = params.get("fanState").and_then(Value::as_u64) {
            self.fan_on = Some(v != 0);
        }
        if let Some(v) = params.get("fanSpeed").and_then(byte) {
            self.fan_speed = Some(v);
        }
        if let Some(v) = params.get("fanMode").and_then(byte) {
            self.fan_mode = Some(v);
        }
        if let Some(v) = params.get("fanRevrs").and_then(Value::as_u64) {
            self.fan_reverse = Some(v != 0);
        }
    }
}

// ---------------------------------------------------------------- commands

/// RGB → RGBW by moving the common part into the white channel (HA `color_rgb_to_rgbw`).
pub fn rgb_to_rgbw(rgb: [u8; 3]) -> [u8; 4] {
    let w = rgb.into_iter().min().unwrap_or(0);
    [rgb[0] - w, rgb[1] - w, rgb[2] - w, w]
}

/// `setPilot` params for `light.turn_on` / `turn_off`. `rgbw`: an explicit
/// `rgbw_color` from the call; `speed`: the effect speed for scenes.
pub fn light_params(t: &BulbType, c: &LightCmd, rgbw: Option<[u8; 4]>, speed: Option<u8>) -> anyhow::Result<Map<String, Value>> {
    let mut p = Map::new();
    p.insert("state".into(), json!(c.on));
    if !c.on {
        return Ok(p);
    }
    if let Some(pct) = c.brightness_pct().filter(|_| t.class != Class::Socket) {
        p.insert("dimming".into(), json!(pct.max(10)));
    }
    if let Some(e) = &c.effect {
        let id = scene_id(e)
            .filter(|id| t.scenes().iter().any(|(i, _)| i == id))
            .ok_or_else(|| anyhow::anyhow!("effect {e:?} is not supported by this WiZ light"))?;
        p.insert("sceneId".into(), json!(id));
        if let Some(s) = speed.filter(|_| id != 1000) {
            p.insert("speed".into(), json!(s.clamp(MIN_SPEED, MAX_SPEED)));
        }
        return Ok(p);
    }
    match (t.class, rgbw, c.rgb, c.kelvin) {
        (Class::Rgb, Some([r, g, b, w]), _, _) => {
            p.extend([("r", r), ("g", g), ("b", b), ("w", w)].map(|(k, v)| (k.to_owned(), json!(v))));
        }
        (Class::Rgb, None, Some(rgb), _) => {
            let [r, g, b, w] = if t.white_channels > 0 { rgb_to_rgbw(rgb) } else { [rgb[0], rgb[1], rgb[2], 0] };
            p.extend([("r", r), ("g", g), ("b", b)].map(|(k, v)| (k.to_owned(), json!(v))));
            if t.white_channels > 0 {
                p.insert("w".into(), json!(w));
            }
            if r == 0 && g == 0 && b == 0 && w == 0 {
                // All channels 0 is rejected by the firmware.
                p.insert("w".into(), json!(1));
            }
        }
        (Class::Rgb | Class::Tw, _, _, Some(k)) => {
            p.insert("temp".into(), json!(k.clamp(t.min_kelvin, t.max_kelvin)));
        }
        _ => {}
    }
    Ok(p)
}

/// Fan percentage → speed step (1-`steps`; 0 % = off).
pub fn pct_to_speed(pct: f64, steps: u8) -> u8 {
    ((pct.clamp(0.0, 100.0) * steps as f64 / 100.0).ceil() as u8).clamp(1, steps.max(1))
}

pub fn speed_to_pct(speed: u8, steps: u8) -> u8 {
    ((speed.min(steps) as f64) * 100.0 / steps.max(1) as f64).round() as u8
}

/// Messages a registered device sends to the push port.
pub fn is_push(method: &str) -> bool {
    matches!(method, "syncPilot" | "firstBeat")
}
