//! WLED JSON API model: `/json` (state + info + effects + palettes),
//! `/presets.json`, entity readings and `/json/state` command bodies. Pure
//! functions (no I/O) so they are testable with real-shaped fixtures.

use super::super::wifi_common::{light_attrs, sensor_attrs, LightCaps, LightCmd, LightState};
use crate::core::{Attributes, STATE_OFF, STATE_ON, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

/// Everything known about one WLED device.
#[derive(Debug, Clone, Default)]
pub struct Data {
    pub state: Value,
    pub info: Value,
    pub effects: Vec<String>,
    pub palettes: Vec<String>,
    /// (id, name) of plain presets and of playlists.
    pub presets: Vec<(i64, String)>,
    pub playlists: Vec<(i64, String)>,
    /// Latest release (from GitHub, optional).
    pub latest: Option<String>,
}

/// Entity kinds of a WLED device. `Segment(n)` for n ≥ 1 (segment 0 is the main light).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Main,
    Segment(u32),
    Preset,
    Playlist,
    Palette,
    Intensity,
    Speed,
    Nightlight,
    Update,
    Current,
    Signal,
}

impl Key {
    pub fn domain(self) -> &'static str {
        match self {
            Key::Main | Key::Segment(_) => "light",
            Key::Preset | Key::Playlist | Key::Palette => "select",
            Key::Intensity | Key::Speed => "number",
            Key::Nightlight => "switch",
            Key::Update => "update",
            Key::Current | Key::Signal => "sensor",
        }
    }
    pub fn uid(self) -> String {
        match self {
            Key::Main => "light".into(),
            Key::Segment(n) => format!("segment_{n}"),
            Key::Preset => "preset".into(),
            Key::Playlist => "playlist".into(),
            Key::Palette => "palette".into(),
            Key::Intensity => "intensity".into(),
            Key::Speed => "speed".into(),
            Key::Nightlight => "nightlight".into(),
            Key::Update => "firmware".into(),
            Key::Current => "current".into(),
            Key::Signal => "wifi_signal".into(),
        }
    }
    /// Name suffix after the device name ("" for the main light).
    pub fn suffix(self) -> String {
        match self {
            Key::Main => String::new(),
            Key::Segment(n) => format!(" Segment {n}"),
            Key::Preset => " Preset".into(),
            Key::Playlist => " Playlist".into(),
            Key::Palette => " Color palette".into(),
            Key::Intensity => " Intensity".into(),
            Key::Speed => " Speed".into(),
            Key::Nightlight => " Nightlight".into(),
            Key::Update => " Firmware".into(),
            Key::Current => " Estimated current".into(),
            Key::Signal => " Wi-Fi signal".into(),
        }
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// Parse `/json` (full document).
pub fn parse_json(doc: &Value) -> Result<Data> {
    if !doc["state"].is_object() || !doc["info"].is_object() {
        bail!("not a WLED /json document");
    }
    Ok(Data {
        state: doc["state"].clone(),
        info: doc["info"].clone(),
        effects: names(&doc["effects"]),
        palettes: names(&doc["palettes"]),
        ..Default::default()
    })
}

/// (id, name) list.
pub type Presets = Vec<(i64, String)>;

/// Parse `/presets.json` into (presets, playlists), sorted by id. Preset 0 is the
/// internal default and skipped; unnamed presets get "Preset N".
pub fn parse_presets(v: &Value) -> (Presets, Presets) {
    let (mut pre, mut pl) = (vec![], vec![]);
    if let Some(o) = v.as_object() {
        for (k, p) in o {
            let Ok(id) = k.parse::<i64>() else { continue };
            if id <= 0 || p.as_object().is_none_or(|o| o.is_empty()) {
                continue;
            }
            let name = p["n"].as_str().filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| format!("Preset {id}"));
            if p.get("playlist").is_some() {
                pl.push((id, name));
            } else {
                pre.push((id, name));
            }
        }
    }
    pre.sort();
    pl.sort();
    (pre, pl)
}

impl Data {
    /// Apply a WebSocket / `/json/state` message (`{state, info}` or a bare state).
    pub fn apply(&mut self, msg: &Value) {
        if msg["state"].is_object() {
            self.state = msg["state"].clone();
        } else if msg.get("on").is_some() && msg.get("seg").is_some() {
            self.state = msg.clone();
        }
        if msg["info"].is_object() {
            self.info = msg["info"].clone();
        }
    }

    pub fn segment(&self, id: u32) -> Option<&Value> {
        self.state["seg"].as_array()?.iter().find(|s| s["id"].as_u64().unwrap_or(0) == id as u64)
    }

    pub fn segment_ids(&self) -> Vec<u32> {
        self.state["seg"].as_array().map(|a| a.iter().filter_map(|s| s["id"].as_u64().map(|i| i as u32)).collect()).unwrap_or_default()
    }

    pub fn mac(&self) -> Option<String> {
        self.info["mac"].as_str().and_then(super::super::tvcommon::norm_mac)
    }

    pub fn version(&self) -> String {
        self.info["ver"].as_str().unwrap_or("").to_owned()
    }

    fn caps(&self) -> LightCaps {
        LightCaps::new(&["rgb"]).effects(self.effects.clone()).transition()
    }

    /// Light state of segment `id`, `master` adds the global on/brightness.
    fn light_state(&self, id: u32, master: bool) -> LightState {
        let seg = self.segment(id).cloned().unwrap_or(Value::Null);
        let col = &seg["col"][0];
        let rgb = col.as_array().filter(|c| c.len() >= 3).map(|c| [0, 1, 2].map(|i| c[i].as_u64().unwrap_or(0).min(255) as u8));
        let effect = seg["fx"].as_u64().and_then(|i| self.effects.get(i as usize)).cloned();
        let global_on = self.state["on"].as_bool().unwrap_or(false);
        let seg_on = seg["on"].as_bool().unwrap_or(true);
        let (on, bri) = if master { (global_on, self.state["bri"].as_u64()) } else { (global_on && seg_on, seg["bri"].as_u64()) };
        LightState { on, brightness: bri.map(|b| b.clamp(1, 255) as u8), mode: Some("rgb"), rgb, effect, ..Default::default() }
    }

    /// (state, attributes) for one entity, None when the entity no longer exists.
    pub fn reading(&self, key: Key) -> Option<(String, Attributes)> {
        let onoff = |b: bool| if b { STATE_ON } else { STATE_OFF }.to_owned();
        let seg0 = self.segment(0).or_else(|| self.state["seg"].get(0)).cloned().unwrap_or(Value::Null);
        let select = |opts: &[(i64, String)], cur: Option<i64>| {
            let mut a = Attributes::new();
            a.insert("options".into(), json!(opts.iter().map(|o| &o.1).collect::<Vec<_>>()));
            let st = cur.and_then(|c| opts.iter().find(|o| o.0 == c)).map(|o| o.1.clone()).unwrap_or_else(|| STATE_UNKNOWN.into());
            (st, a)
        };
        Some(match key {
            Key::Main | Key::Segment(_) => {
                let (id, master) = if let Key::Segment(n) = key { (n, false) } else { (0, true) };
                self.segment(id).or(if master { Some(&Value::Null) } else { None })?;
                let st = self.light_state(id, master);
                let mut a = light_attrs(&self.caps(), &st);
                if master {
                    a.insert("segments".into(), json!(self.segment_ids().len()));
                    if let Some(p) = self.preset_id().filter(|p| *p > 0) {
                        a.insert("preset".into(), json!(p));
                    }
                }
                if let Some(pal) = (if master { seg0.clone() } else { self.segment(id).cloned().unwrap_or_default() })["pal"]
                    .as_u64()
                    .and_then(|i| self.palettes.get(i as usize))
                {
                    a.insert("palette".into(), json!(pal));
                }
                (onoff(st.on), a)
            }
            Key::Preset => select(&self.presets, self.preset_id()),
            Key::Playlist => select(&self.playlists, self.state["pl"].as_i64().filter(|p| *p > 0).or(self.preset_id())),
            Key::Palette => {
                let opts: Vec<(i64, String)> = self.palettes.iter().enumerate().map(|(i, n)| (i as i64, n.clone())).collect();
                select(&opts, seg0["pal"].as_i64())
            }
            Key::Intensity | Key::Speed => {
                let v = seg0[if key == Key::Speed { "sx" } else { "ix" }].as_u64()?;
                let a = json!({"min": 0, "max": 255, "step": 1, "mode": "slider", "icon": if key == Key::Speed { "mdi:speedometer" } else { "mdi:tune" }});
                (v.to_string(), a.as_object().cloned().unwrap_or_default())
            }
            Key::Nightlight => {
                let nl = &self.state["nl"];
                let a = json!({"duration": nl["dur"], "mode": nl["mode"], "target_brightness": nl["tbri"]});
                (onoff(nl["on"].as_bool().unwrap_or(false)), a.as_object().cloned().unwrap_or_default())
            }
            Key::Update => {
                let installed = self.version();
                let latest = self.latest.clone().unwrap_or_else(|| installed.clone());
                let a = json!({"installed_version": installed, "latest_version": latest, "title": "WLED", "release_url": format!("https://github.com/wled/WLED/releases/tag/v{latest}"), "supported_features": 0, "entity_category": "config"});
                (onoff(version_newer(&latest, &installed)), a.as_object().cloned().unwrap_or_default())
            }
            Key::Current => {
                let ma = self.info["leds"]["pwr"].as_f64()?;
                let mut a = Attributes::new();
                a.insert("unit_of_measurement".into(), json!("mA"));
                a.insert("device_class".into(), json!("current"));
                a.insert("state_class".into(), json!("measurement"));
                a.insert("entity_category".into(), json!("diagnostic"));
                a.insert("max_power".into(), self.info["leds"]["maxpwr"].clone());
                (format!("{}", ma.round() as i64), a)
            }
            Key::Signal => (self.info["wifi"]["rssi"].as_i64()?.to_string(), sensor_attrs("signal_strength")),
        })
    }

    fn preset_id(&self) -> Option<i64> {
        self.state["ps"].as_i64().filter(|p| *p > 0)
    }

    /// Entities this device offers right now (segments ≥ 1 become extra lights).
    pub fn keys(&self) -> Vec<Key> {
        let mut v = vec![Key::Main];
        v.extend(self.segment_ids().into_iter().filter(|i| *i > 0).map(Key::Segment));
        v.extend([Key::Preset, Key::Playlist, Key::Palette, Key::Intensity, Key::Speed, Key::Nightlight, Key::Update]);
        if self.info["leds"]["pwr"].is_number() {
            v.push(Key::Current);
        }
        if self.info["wifi"]["rssi"].is_number() {
            v.push(Key::Signal);
        }
        v
    }
}

/// `a` > `b` comparing numeric dotted parts (`0.15.0-b3` → 0.15.0).
pub fn version_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim_start_matches('v')
            .split(['.', '-'])
            .take(3)
            .map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0))
            .collect()
    };
    !a.is_empty() && !b.is_empty() && parse(a) > parse(b)
}

/// `/json/state` body for a service call on `key`. `data` is the call data.
pub fn command(d: &Data, key: Key, service: &str, data: &Map<String, Value>) -> Result<Value> {
    let mut body = Map::new();
    match (key, service) {
        (Key::Main | Key::Segment(_), "turn_on" | "turn_off") => {
            let (id, master) = if let Key::Segment(n) = key { (n, false) } else { (0, true) };
            let cur = d.light_state(id, master).brightness;
            let c = LightCmd::parse(service, data, cur)?;
            if let Some(t) = c.transition {
                body.insert("tt".into(), json!((t * 10.0).round().min(65535.0) as u64));
            }
            let mut seg = Map::new();
            if let Some(rgb) = c.rgb {
                seg.insert("col".into(), json!([rgb]));
            }
            if let Some(name) = &c.effect {
                let fx = d.effects.iter().position(|e| e.eq_ignore_ascii_case(name)).ok_or_else(|| anyhow!("unknown WLED effect '{name}'"))?;
                seg.insert("fx".into(), json!(fx));
            }
            if master {
                body.insert("on".into(), json!(c.on));
                if let Some(b) = c.brightness {
                    body.insert("bri".into(), json!(b));
                }
            } else {
                // A segment can only light while the master is on.
                if c.on {
                    body.insert("on".into(), json!(true));
                }
                seg.insert("on".into(), json!(c.on));
                if let Some(b) = c.brightness {
                    seg.insert("bri".into(), json!(b));
                }
            }
            if !seg.is_empty() {
                seg.insert("id".into(), json!(id));
                body.insert("seg".into(), json!([seg]));
            }
        }
        (Key::Preset | Key::Playlist, "select_option") => {
            let opt = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
            let list = if key == Key::Preset { &d.presets } else { &d.playlists };
            let id = list.iter().find(|p| p.1 == opt).map(|p| p.0).or_else(|| opt.parse().ok()).ok_or_else(|| anyhow!("unknown preset '{opt}'"))?;
            body.insert("ps".into(), json!(id));
        }
        (Key::Palette, "select_option") => {
            let opt = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
            let pal = d.palettes.iter().position(|p| p == opt).ok_or_else(|| anyhow!("unknown palette '{opt}'"))?;
            body.insert("seg".into(), json!([{"id": 0, "pal": pal}]));
        }
        (Key::Intensity | Key::Speed, "set_value") => {
            let v = data.get("value").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("value required"))?;
            let k = if key == Key::Speed { "sx" } else { "ix" };
            body.insert("seg".into(), json!([{"id": 0, k: v.round().clamp(0.0, 255.0) as u64}]));
        }
        (Key::Nightlight, "turn_on" | "turn_off") => {
            body.insert("nl".into(), json!({"on": service == "turn_on"}));
        }
        (k, s) => bail!("{}.{s} is not supported by WLED", k.domain()),
    }
    body.insert("v".into(), json!(true));
    Ok(Value::Object(body))
}
