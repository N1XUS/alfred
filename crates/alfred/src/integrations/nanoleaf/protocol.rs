//! Nanoleaf OpenAPI (v1) encoding / decoding: the `GET /api/v1/<token>/`
//! info document, `PUT /state` bodies, and the `/events` server-sent-event
//! stream (state, effects and touch gestures). Pure, unit-tested.

use crate::integrations::wifi_common::{pct_to_255, LightCaps, LightCmd, LightState};
use serde_json::{json, Map, Value};

/// Pseudo effects reported in `effects.select` when no real effect runs.
const SPECIAL_EFFECTS: [&str; 3] = ["*Solid*", "*Dynamic*", "*ExtControl*"];

/// Event stream subscriptions: 1 state, 2 layout, 3 effects, 4 touch.
pub const EVENT_IDS: &str = "1,2,3,4";

/// The light's state in device units.
#[derive(Debug, Clone, PartialEq)]
pub struct NlState {
    pub on: bool,
    /// 0-100.
    pub brightness: u8,
    /// 0-360.
    pub hue: u16,
    /// 0-100.
    pub sat: u8,
    /// Kelvin.
    pub ct: u32,
    /// `hs` | `ct` | `effect`.
    pub color_mode: String,
    /// `effects.select` (may be a special `*Solid*` name).
    pub select: Option<String>,
    pub effects: Vec<String>,
    pub ct_min: u32,
    pub ct_max: u32,
}

impl Default for NlState {
    fn default() -> Self {
        Self { on: false, brightness: 100, hue: 0, sat: 0, ct: 4000, color_mode: "hs".into(), select: None, effects: vec![], ct_min: 1200, ct_max: 6500 }
    }
}

/// `GET /api/v1/<token>/` (device info + state).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub serial: String,
    pub manufacturer: String,
    pub model: String,
    pub firmware: String,
    pub state: NlState,
}

fn val(v: &Value, k: &str) -> Option<i64> {
    v[k]["value"].as_i64().or_else(|| v[k]["value"].as_f64().map(|f| f.round() as i64))
}

pub fn parse_info(v: &Value) -> Info {
    let s = &v["state"];
    let d = NlState::default();
    let st = NlState {
        on: s["on"]["value"].as_bool().unwrap_or(false),
        brightness: val(s, "brightness").map_or(d.brightness, |b| b.clamp(0, 100) as u8),
        hue: val(s, "hue").map_or(0, |h| h.clamp(0, 360) as u16),
        sat: val(s, "sat").map_or(0, |x| x.clamp(0, 100) as u8),
        ct: val(s, "ct").map_or(d.ct, |x| x.clamp(1000, 10000) as u32),
        color_mode: s["colorMode"].as_str().unwrap_or("hs").to_owned(),
        select: v["effects"]["select"].as_str().map(str::to_owned),
        effects: v["effects"]["effectsList"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
        ct_min: s["ct"]["min"].as_u64().map_or(d.ct_min, |x| x as u32),
        ct_max: s["ct"]["max"].as_u64().map_or(d.ct_max, |x| x as u32),
    };
    let str_of = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    Info {
        name: str_of("name"),
        serial: str_of("serialNo"),
        manufacturer: str_of("manufacturer"),
        model: str_of("model"),
        firmware: str_of("firmwareVersion"),
        state: st,
    }
}

/// Human model name for the common model codes.
pub fn model_name(code: &str) -> String {
    let n = match code {
        "NL22" => "Light Panels",
        "NL29" => "Canvas",
        "NL42" => "Shapes",
        "NL45" => "Essentials",
        "NL52" => "Elements",
        "NL59" => "Lines",
        _ => return code.to_owned(),
    };
    format!("{n} ({code})")
}

fn is_special(e: &str) -> bool {
    SPECIAL_EFFECTS.contains(&e)
}

impl NlState {
    pub fn caps(&self) -> LightCaps {
        let fx = self.effects.iter().filter(|e| !is_special(e)).cloned().collect();
        LightCaps::new(&["color_temp", "hs"]).kelvin(self.ct_min, self.ct_max).effects(fx).transition()
    }

    /// Current effect: only while the panels run one (not `*Solid*` & co).
    pub fn effect(&self) -> Option<String> {
        self.select.clone().filter(|e| self.color_mode == "effect" && !is_special(e))
    }

    pub fn light_state(&self) -> LightState {
        LightState {
            on: self.on,
            brightness: Some(pct_to_255(self.brightness as f64)),
            mode: Some(if self.color_mode == "ct" { "color_temp" } else { "hs" }),
            hs: Some((self.hue as f64, self.sat as f64)),
            rgb: None,
            kelvin: Some(self.ct),
            effect: self.effect(),
        }
    }

    /// Apply one `/events` message. Returns true when the effects list
    /// should be refetched (an effect we don't know yet was selected).
    pub fn apply_event(&mut self, id: u32, data: &Value) -> bool {
        let mut refetch = false;
        for ev in data["events"].as_array().into_iter().flatten() {
            let v = &ev["value"];
            let n = v.as_f64().map(|f| f.round() as i64);
            match (id, ev["attr"].as_u64().unwrap_or(0)) {
                (1, 1) => self.on = v.as_bool().unwrap_or(n.unwrap_or(0) != 0),
                (1, 2) => self.brightness = n.map_or(self.brightness, |b| b.clamp(0, 100) as u8),
                (1, 3) => self.hue = n.map_or(self.hue, |h| h.clamp(0, 360) as u16),
                (1, 4) => self.sat = n.map_or(self.sat, |s| s.clamp(0, 100) as u8),
                (1, 5) => self.ct = n.map_or(self.ct, |c| c.clamp(1000, 10000) as u32),
                (1, 6) => self.color_mode = v.as_str().unwrap_or(&self.color_mode).to_owned(),
                (3, 1) => {
                    if let Some(e) = v.as_str() {
                        refetch |= !is_special(e) && !self.effects.iter().any(|x| x == e);
                        if !is_special(e) {
                            self.color_mode = "effect".into();
                        }
                        self.select = Some(e.to_owned());
                    }
                }
                _ => {}
            }
        }
        refetch
    }

    /// Optimistic update after a command.
    pub fn apply_cmd(&mut self, c: &LightCmd) {
        self.on = c.on;
        if !c.on {
            return;
        }
        if let Some(p) = c.brightness_pct() {
            self.brightness = p;
        }
        if let Some((h, s)) = c.hs {
            (self.hue, self.sat, self.color_mode) = (h.round() as u16, s.round() as u8, "hs".into());
        } else if let Some(k) = c.kelvin {
            (self.ct, self.color_mode) = (crate::integrations::clamp_between(k, self.ct_min, self.ct_max), "ct".into());
        }
        if let Some(e) = &c.effect {
            (self.select, self.color_mode) = (Some(e.clone()), "effect".into());
        }
    }
}

/// `PUT /state` body for a parsed turn_on / turn_off (effects go to
/// `PUT /effects` separately). Durations are whole seconds.
pub fn state_body(c: &LightCmd, ct_range: (u32, u32)) -> Value {
    let dur = c.transition.map(|t| t.round() as u64);
    if !c.on {
        return match dur {
            // aionanoleaf: a fading turn_off is a brightness ramp to 0.
            Some(d) if d > 0 => json!({"brightness": {"value": 0, "duration": d}}),
            _ => json!({"on": {"value": false}}),
        };
    }
    let mut m = Map::new();
    m.insert("on".into(), json!({"value": true}));
    if let Some(p) = c.brightness_pct() {
        let mut b = json!({"value": p});
        if let Some(d) = dur.filter(|d| *d > 0) {
            b["duration"] = json!(d);
        }
        m.insert("brightness".into(), b);
    }
    if let Some((h, s)) = c.hs {
        m.insert("hue".into(), json!({"value": h.round() as i64}));
        m.insert("sat".into(), json!({"value": s.round() as i64}));
    } else if let Some(k) = c.kelvin {
        m.insert("ct".into(), json!({"value": crate::integrations::clamp_between(k, ct_range.0, ct_range.1)}));
    }
    Value::Object(m)
}

/// Touch gesture code → event name.
pub fn gesture_name(g: i64) -> Option<&'static str> {
    Some(match g {
        0 => "single_tap",
        1 => "double_tap",
        2 => "swipe_up",
        3 => "swipe_down",
        4 => "swipe_left",
        5 => "swipe_right",
        _ => return None,
    })
}

/// Touch events (`id: 4`): (panel id, gesture name).
pub fn touch_events(data: &Value) -> Vec<(i64, &'static str)> {
    data["events"].as_array().into_iter().flatten().filter_map(|e| Some((e["panelId"].as_i64().unwrap_or(-1), gesture_name(e["gesture"].as_i64()?)?))).collect()
}

/// Incremental `text/event-stream` parser (chunks may split anywhere).
#[derive(Debug, Default)]
pub struct Sse {
    buf: Vec<u8>,
    id: Option<u32>,
    data: Vec<String>,
}

impl Sse {
    /// Feed bytes; returns complete events as (id, parsed data JSON).
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<(u32, Value)> {
        self.buf.extend_from_slice(chunk);
        let mut out = vec![];
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let data = self.data.join("\n");
                    if let (Some(id), Ok(v)) = (self.id, serde_json::from_str::<Value>(&data)) {
                        out.push((id, v));
                    }
                }
                (self.id, self.data) = (None, vec![]);
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').map(|(f, v)| (f, v.strip_prefix(' ').unwrap_or(v))).unwrap_or((line, ""));
            match field {
                "id" => self.id = value.trim().parse().ok(),
                "data" => self.data.push(value.to_owned()),
                _ => {}
            }
        }
        // A runaway line without newlines must not grow without bound.
        if self.buf.len() > 1 << 16 {
            self.buf.clear();
        }
        out
    }
}
