//! Philips Hue bridge.
//!
//! - **API v1** (`http://<host>/api/<user>`, always used): lights polled every
//!   5 s (`GET /lights`), commands via `PUT /lights/<id>/state` (on, bri, ct, xy,
//!   transition, `alert` for flash, `effect: colorloop|none`). Group scenes
//!   (`GET /groups` + `GET /scenes`, read at setup) become `scene.*` entities
//!   activated via `PUT /groups/<gid>/action {"scene": <sid>}`.
//! - **API v2** (`https://<host>/clip/v2`, optional, self-signed cert, header
//!   `hue-application-key`): probed once at setup; when available it is
//!   refreshed every 30 s and adds the v2 effects (candle, fire, …), timed
//!   effects (sunrise/sunset), gradients and dynamics speed. v2 lights are
//!   matched to v1 lights through their `id_v1`. If v2 is not reachable
//!   everything keeps working on v1 alone.
//! - **v2 eventstream** (`GET https://<host>/eventstream/clip/v2`, SSE): one
//!   long-lived connection when v2 is available; light `gradient` updates are
//!   applied at once (other state still comes from the 5 s v1 poll).
//!
//! Light attributes follow Home Assistant: `supported_features` (TRANSITION,
//! FLASH, EFFECT), `effect_list`, `effect`, plus from v2
//! `gradient_points_capable`, `gradient` (current colours as `[[r,g,b],…]`),
//! `gradient_mode`, `gradient_modes` and `dynamics_speed`. Service
//! `hue.set_gradient` sets gradient colours and/or mode.

use super::light::color::{kelvin_to_mired, mired_to_kelvin, rgb_to_xy, xy_to_rgb};
use super::light::LightCmd;
use super::{Integration, Meta, SetupCtx};
use crate::flows::{schema_with_defaults, FlowCtx, FlowResult};
use crate::core::features::light as lf;
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(5);
/// v2 data is refreshed every this many v1 polls (30 s).
const V2_EVERY: u32 = 6;
const TIMEOUT: Duration = Duration::from_secs(5);
const V2_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// An eventstream connection is re-opened after at most this long.
const EVENTSTREAM_MAX: Duration = Duration::from_secs(3600);

pub struct Hue;

/// Supported color modes of a Hue light (from capabilities, else type).
pub fn color_modes(light: &Value) -> Vec<&'static str> {
    let ctl = &light["capabilities"]["control"];
    let (has_ct, has_color) = if ctl.is_object() {
        (ctl.get("ct").is_some(), ctl.get("colorgamut").is_some() || ctl.get("colorgamuttype").is_some())
    } else {
        let t = light["type"].as_str().unwrap_or("").to_lowercase();
        (t.contains("extended") || t.contains("temperature"), t.contains("color light") && !t.contains("temperature"))
    };
    let st = &light["state"];
    let dimmable = st.get("bri").is_some();
    let mut m = vec![];
    if has_color {
        m.push("xy");
    }
    if has_ct {
        m.push("color_temp");
    }
    if m.is_empty() {
        m.push(if dimmable { "brightness" } else { "onoff" });
    }
    m
}

/// Data from API v2 for one light (keyed by its v1 id).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct V2Light {
    /// v2 resource id (UUID).
    pub id: String,
    /// `effects` / `effects_v2` values without `no_effect`.
    pub effects: Vec<String>,
    /// `timed_effects` values without `no_effect`.
    pub timed_effects: Vec<String>,
    /// Currently active effect or timed effect (None = no effect).
    pub effect: Option<String>,
    pub gradient_points: Option<u64>,
    /// Current gradient colours (CIE xy), strip order; empty = single colour.
    pub gradient: Vec<(f64, f64)>,
    /// Current gradient mode (`interpolated_palette`, …).
    pub gradient_mode: Option<String>,
    /// Gradient modes this light supports (`gradient.mode_values`).
    pub gradient_modes: Vec<String>,
    /// Colour gamut triangle (red, green, blue) from `color.gamut`.
    pub gamut: Option<Gamut>,
    pub dynamics_speed: Option<f64>,
}

/// A light's colour gamut: CIE xy of its red, green and blue corners.
pub type Gamut = [(f64, f64); 3];

/// Gradient modes known to the Hue API v2 (used when a light does not list its own).
pub const GRADIENT_MODES: [&str; 3] = ["interpolated_palette", "interpolated_palette_mirrored", "random_pixelated"];

fn xy_of(v: &Value) -> Option<(f64, f64)> {
    Some((v["x"].as_f64()?, v["y"].as_f64()?))
}

/// `gradient.points` → xy list (points without a colour are skipped).
fn gradient_points(g: &Value) -> Option<Vec<(f64, f64)>> {
    Some(g["points"].as_array()?.iter().filter_map(|p| xy_of(&p["color"]["xy"])).collect())
}

fn parse_gamut(c: &Value) -> Option<Gamut> {
    let g = &c["gamut"];
    Some([xy_of(&g["red"])?, xy_of(&g["green"])?, xy_of(&g["blue"])?])
}

/// Clamp `p` into the gamut triangle (closest point on its edge when outside).
pub fn clamp_to_gamut(p: (f64, f64), g: &Gamut) -> (f64, f64) {
    let cross = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let (r, gr, b) = (g[0], g[1], g[2]);
    let (d1, d2, d3) = (cross(r, gr, p), cross(gr, b, p), cross(b, r, p));
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    if !(neg && pos) {
        return p;
    }
    let closest = |a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx * dx + dy * dy;
        let t = if len == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0) };
        (a.0 + t * dx, a.1 + t * dy)
    };
    let d = |q: (f64, f64)| (q.0 - p.0).powi(2) + (q.1 - p.1).powi(2);
    let r4 = |v: f64| (v * 10000.0).round() / 10000.0;
    let best = [closest(r, gr), closest(gr, b), closest(b, r)].into_iter().min_by(|a, b| d(*a).total_cmp(&d(*b))).unwrap_or(p);
    (r4(best.0), r4(best.1))
}
impl V2Light {
    /// Apply a v2 light object (full resource or eventstream update) to the
    /// gradient fields. Returns true when the gradient or its mode changed.
    pub fn merge_gradient(&mut self, l: &Value) -> bool {
        let g = &l["gradient"];
        if !g.is_object() {
            return false;
        }
        let before = (self.gradient.clone(), self.gradient_mode.clone());
        if let Some(n) = g["points_capable"].as_u64().filter(|n| *n > 0) {
            self.gradient_points = Some(n);
        }
        if let Some(p) = gradient_points(g) {
            self.gradient = p;
        }
        if let Some(m) = g["mode"].as_str() {
            self.gradient_mode = Some(m.to_owned());
        }
        if let Some(ms) = g["mode_values"].as_array() {
            self.gradient_modes = ms.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        }
        before != (self.gradient.clone(), self.gradient_mode.clone())
    }

    fn is_timed(&self, effect: &str) -> bool {
        self.timed_effects.iter().any(|e| e == effect)
    }
    /// v2 body that stops the current effect (if any).
    fn clear_body(&self) -> Option<Value> {
        let cur = self.effect.as_deref()?;
        Some(if self.is_timed(cur) { json!({"timed_effects": {"effect": "no_effect"}}) } else { json!({"effects": {"effect": "no_effect"}}) })
    }
}

/// Resource ids end up in URL paths: only allow plain id characters.
fn safe_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Parse `GET /clip/v2/resource/light` into v1 light id → [`V2Light`].
pub fn parse_v2_lights(v: &Value) -> HashMap<String, V2Light> {
    let strs = |p: &Value| -> Vec<String> { p.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| *s != "no_effect").map(str::to_owned).collect() };
    let active = |p: &Value| p.as_str().filter(|s| *s != "no_effect").map(str::to_owned);
    let mut out = HashMap::new();
    for l in v["data"].as_array().into_iter().flatten() {
        let Some(lid) = l["id_v1"].as_str().and_then(|s| s.strip_prefix("/lights/")) else { continue };
        let Some(id) = l["id"].as_str().filter(|s| safe_id(s)) else { continue };
        let mut effects = strs(&l["effects"]["effect_values"]);
        for e in strs(&l["effects_v2"]["action"]["effect_values"]) {
            if !effects.contains(&e) {
                effects.push(e);
            }
        }
        let timed_effects = strs(&l["timed_effects"]["effect_values"]);
        let effect = active(&l["effects"]["status"]).or_else(|| active(&l["effects_v2"]["status"]["effect"])).or_else(|| active(&l["timed_effects"]["status"]));
        let dynamics_speed = l["dynamics"]["speed"].as_f64();
        let mut v = V2Light { id: id.to_owned(), effects, timed_effects, effect, dynamics_speed, gamut: parse_gamut(&l["color"]), ..Default::default() };
        v.merge_gradient(l);
        out.insert(lid.to_owned(), v);
    }
    out
}

/// (state, attributes) for a light object from `GET /lights` (+ optional v2 data).
pub fn light_state(light: &Value, v2: Option<&V2Light>) -> (String, Attributes) {
    let st = &light["state"];
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(light["name"].as_str().unwrap_or("Hue light")));
    let modes = color_modes(light);
    a.insert("supported_color_modes".into(), json!(modes));
    if let Some(ct) = light["capabilities"]["control"]["ct"].as_object() {
        if let (Some(min), Some(max)) = (ct.get("min").and_then(Value::as_f64), ct.get("max").and_then(Value::as_f64)) {
            if min > 0.0 && max > 0.0 {
                a.insert("min_color_temp_kelvin".into(), json!(mired_to_kelvin(max).round() as i64));
                a.insert("max_color_temp_kelvin".into(), json!(mired_to_kelvin(min).round() as i64));
            }
        }
    }
    // Capabilities: v1 `alert` works on every light; transitions on anything dimmable.
    let mut features = lf::FLASH;
    if modes != ["onoff"] {
        features |= lf::TRANSITION;
    }
    let mut effects: Vec<String> = vec![];
    if modes.contains(&"xy") {
        effects.push("colorloop".into());
    }
    if let Some(v) = v2 {
        for e in v.effects.iter().chain(&v.timed_effects) {
            if !effects.contains(e) {
                effects.push(e.clone());
            }
        }
        gradient_attrs(&mut a, v);
        if let Some(s) = v.dynamics_speed {
            a.insert("dynamics_speed".into(), json!(s));
        }
    }
    if !effects.is_empty() {
        features |= lf::EFFECT;
        let current = if st["effect"].as_str() == Some("colorloop") && effects.iter().any(|e| e == "colorloop") {
            "colorloop".to_owned()
        } else {
            v2.and_then(|v| v.effect.clone()).filter(|e| effects.contains(e)).unwrap_or_else(|| "none".into())
        };
        effects.insert(0, "none".into());
        a.insert("effect_list".into(), json!(effects));
        a.insert("effect".into(), json!(current));
    }
    a.insert("supported_features".into(), json!(features));

    let on = st["on"].as_bool().unwrap_or(false);
    if on {
        if let Some(b) = st["bri"].as_f64() {
            a.insert("brightness".into(), json!((b * 255.0 / 254.0).round().clamp(0.0, 255.0) as i64));
        }
    }
    match st["colormode"].as_str() {
        Some("ct") => {
            if let Some(ct) = st["ct"].as_f64().filter(|c| *c > 0.0) {
                a.insert("color_temp_kelvin".into(), json!(mired_to_kelvin(ct).round() as i64));
            }
            a.insert("color_mode".into(), json!("color_temp"));
        }
        Some("xy" | "hs") => {
            if let Some(xy) = st["xy"].as_array().filter(|x| x.len() == 2) {
                let (x, y) = (xy[0].as_f64().unwrap_or(0.0), xy[1].as_f64().unwrap_or(0.0));
                a.insert("xy_color".into(), json!([x, y]));
                a.insert("rgb_color".into(), json!(xy_to_rgb(x, y)));
            }
            a.insert("color_mode".into(), json!("xy"));
        }
        _ => {
            a.insert("color_mode".into(), json!(modes[0]));
        }
    }
    let reachable = st["reachable"].as_bool().unwrap_or(true);
    let s = if !reachable {
        STATE_UNAVAILABLE
    } else if on {
        "on"
    } else {
        "off"
    };
    (s.into(), a)
}

/// Gradient attributes of a v2 light: `gradient_points_capable`, `gradient`
/// (`[[r,g,b],…]` at full brightness, only while ≥ 2 points are set),
/// `gradient_mode`, `gradient_modes`.
pub fn gradient_attrs(a: &mut Attributes, v: &V2Light) {
    for k in ["gradient_points_capable", "gradient", "gradient_mode", "gradient_modes"] {
        a.remove(k);
    }
    let Some(n) = v.gradient_points else { return };
    a.insert("gradient_points_capable".into(), json!(n));
    if v.gradient.len() >= 2 {
        let rgb: Vec<[i64; 3]> = v.gradient.iter().map(|(x, y)| xy_to_rgb(*x, *y)).collect();
        a.insert("gradient".into(), json!(rgb));
    }
    if let Some(m) = &v.gradient_mode {
        a.insert("gradient_mode".into(), json!(m));
    }
    if !v.gradient_modes.is_empty() {
        a.insert("gradient_modes".into(), json!(v.gradient_modes));
    }
}

/// Body for `PUT /lights/<id>/state` (effects are light specific, see [`effect_plan`]).
/// `current` is the light's brightness (0-255) for `brightness_step*`.
pub fn command_body(service: &str, data: &Map<String, Value>, current: Option<u8>) -> Result<Value> {
    let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let mut b = Map::new();
    match service {
        "turn_off" => {
            b.insert("on".into(), json!(false));
        }
        "turn_on" => {
            let c = LightCmd::parse(service, data, current)?;
            if !c.on {
                b.insert("on".into(), json!(false));
            } else {
                b.insert("on".into(), json!(true));
                if let Some(l) = c.level {
                    b.insert("bri".into(), json!((l * 254.0).round().clamp(1.0, 254.0) as i64));
                }
                if let Some(k) = c.kelvin {
                    b.insert("ct".into(), json!(kelvin_to_mired(f64::from(k)).round().clamp(153.0, 500.0) as i64));
                }
                if let Some(rgb) = c.rgb {
                    let (x, y) = c.xy.unwrap_or_else(|| rgb_to_xy(rgb.map(i64::from)));
                    b.insert("xy".into(), json!([x, y]));
                }
            }
        }
        s => bail!("light.{s} not supported by Hue"),
    }
    if let Some(t) = num("transition") {
        b.insert("transitiontime".into(), json!((t * 10.0).round().max(0.0) as i64));
    }
    match data.get("flash") {
        None | Some(Value::Null) => {}
        Some(f) => {
            let alert = match f.as_str() {
                Some("short") => "select",
                Some("long") => "lselect",
                _ => bail!("flash must be 'short' or 'long'"),
            };
            b.insert("alert".into(), json!(alert));
        }
    }
    Ok(Value::Object(b))
}

/// How to apply `effect` to a light: (v1 `effect` value, v2 light body).
/// `effect_list` is the light's list (incl. "none"); `current` its active effect.
pub fn effect_plan(effect: &str, effect_list: &[String], v2: Option<&V2Light>, current: &str) -> Result<(Option<&'static str>, Option<Value>)> {
    if effect_list.is_empty() {
        bail!("this light does not support effects");
    }
    if !effect_list.iter().any(|e| e == effect) {
        bail!("unknown effect '{effect}'; valid effects: {}", effect_list.join(", "));
    }
    let has_colorloop = effect_list.iter().any(|e| e == "colorloop");
    Ok(match effect {
        "colorloop" => (Some("colorloop"), v2.and_then(V2Light::clear_body)),
        "none" => (has_colorloop.then_some("none"), v2.and_then(V2Light::clear_body)),
        e => {
            let v = v2.ok_or_else(|| anyhow!("effect '{e}' needs the Hue API v2, which is not available"))?;
            let body = if v.is_timed(e) { json!({"timed_effects": {"effect": e}}) } else { json!({"effects": {"effect": e}}) };
            ((current == "colorloop").then_some("none"), Some(body))
        }
    })
}

/// v2 body for a gradient: `colors` `[[r,g,b], ...]` (2..=`capable`, strip
/// order, clamped into the light's gamut) and/or a `mode` (validated against
/// the light's `modes`, else [`GRADIENT_MODES`]).
pub fn gradient_body(colors: Option<&Value>, mode: Option<&str>, v: &V2Light) -> Result<Value> {
    let capable = v.gradient_points.unwrap_or(0);
    let mut g = Map::new();
    if let Some(colors) = colors.filter(|c| !c.is_null()) {
        let arr = colors.as_array().ok_or_else(|| anyhow!("colors must be a list of [r, g, b]"))?;
        if arr.len() < 2 || arr.len() as u64 > capable {
            bail!("colors must contain 2..={capable} entries (got {})", arr.len());
        }
        let mut points = vec![];
        for c in arr {
            let rgb: Vec<i64> = c
                .as_array()
                .filter(|a| a.len() == 3)
                .map(|a| a.iter().filter_map(|v| v.as_f64()).filter(|v| (0.0..=255.0).contains(v)).map(|v| v.round() as i64).collect())
                .filter(|v: &Vec<i64>| v.len() == 3)
                .ok_or_else(|| anyhow!("each colour must be [r, g, b] with values 0-255, got {c}"))?;
            let xy = rgb_to_xy([rgb[0], rgb[1], rgb[2]]);
            let (x, y) = v.gamut.as_ref().map_or(xy, |gm| clamp_to_gamut(xy, gm));
            points.push(json!({"color": {"xy": {"x": x, "y": y}}}));
        }
        g.insert("points".into(), json!(points));
    }
    if let Some(m) = mode {
        let known: Vec<&str> = if v.gradient_modes.is_empty() { GRADIENT_MODES.to_vec() } else { v.gradient_modes.iter().map(String::as_str).collect() };
        if !known.contains(&m) {
            bail!("unknown gradient mode '{m}'; valid modes: {}", known.join(", "));
        }
        g.insert("mode".into(), json!(m));
    }
    if g.is_empty() {
        bail!("colors or mode is required");
    }
    Ok(json!({ "gradient": g }))
}

/// Split one SSE stream into `data:` payloads (one per event).
#[derive(Default)]
pub struct SseParser {
    buf: String,
    data: String,
}

impl SseParser {
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut out = vec![];
        while let Some(i) = self.buf.find('\n') {
            let line = self.buf[..i].trim_end_matches('\r').to_owned();
            self.buf.drain(..=i);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        // Guard against a peer that never ends a line.
        if self.buf.len() > 1 << 20 {
            self.buf.clear();
        }
        out
    }
}

/// Light objects from one eventstream `data:` payload (`[{type: update, data: [...]}]`).
pub fn event_light_updates(payload: &str) -> Vec<Value> {
    let Ok(v) = serde_json::from_str::<Value>(payload) else { return vec![] };
    v.as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["type"].as_str() == Some("update"))
        .flat_map(|e| e["data"].as_array().cloned().unwrap_or_default())
        .filter(|d| d["type"].as_str() == Some("light") && d["id"].is_string())
        .collect()
}

/// Optimistic (state, attributes) after a successful v1 command.
fn optimistic(mut a: Attributes, body: &Value, effect: Option<&str>) -> (&'static str, Attributes) {
    let on = body["on"].as_bool().unwrap_or(true);
    if let Some(b) = body["bri"].as_f64() {
        a.insert("brightness".into(), json!((b * 255.0 / 254.0).round() as i64));
    }
    if let Some(ct) = body["ct"].as_f64().filter(|c| *c > 0.0) {
        a.insert("color_temp_kelvin".into(), json!(mired_to_kelvin(ct).round() as i64));
        a.insert("color_mode".into(), json!("color_temp"));
        a.remove("xy_color");
        a.remove("rgb_color");
    }
    if let Some(xy) = body["xy"].as_array().filter(|x| x.len() == 2) {
        let (x, y) = (xy[0].as_f64().unwrap_or(0.0), xy[1].as_f64().unwrap_or(0.0));
        a.insert("xy_color".into(), json!([x, y]));
        a.insert("rgb_color".into(), json!(xy_to_rgb(x, y)));
        a.insert("color_mode".into(), json!("xy"));
        a.remove("color_temp_kelvin");
    }
    if let Some(e) = effect {
        a.insert("effect".into(), json!(e));
    }
    if !on {
        a.remove("brightness");
    }
    (if on { "on" } else { "off" }, a)
}

/// A v1 group scene.
#[derive(Debug, Clone, PartialEq)]
pub struct HueScene {
    pub id: String,
    pub name: String,
    pub group_id: String,
    pub group_name: String,
    /// "room" | "zone" | "entertainment" | "light_group"
    pub group_type: &'static str,
    /// v1 light ids
    pub lights: Vec<String>,
}

/// Group scenes from `GET /groups` + `GET /scenes` (recycle/light scenes skipped), sorted by name.
pub fn parse_scenes(groups: &Value, scenes: &Value) -> Vec<HueScene> {
    let ids = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };
    let mut out = vec![];
    for (sid, s) in scenes.as_object().into_iter().flatten() {
        if s["type"].as_str() != Some("GroupScene") || s["recycle"].as_bool() == Some(true) || !safe_id(sid) {
            continue;
        }
        let Some(gid) = s["group"].as_str().filter(|g| safe_id(g)) else { continue };
        let g = &groups[gid];
        let group_type = match g["type"].as_str() {
            Some("Room") => "room",
            Some("Zone") => "zone",
            Some("Entertainment") => "entertainment",
            Some("LightGroup") => "light_group",
            _ => continue,
        };
        let group_name = g["name"].as_str().unwrap_or(gid).to_owned();
        let mut lights = ids(&s["lights"]);
        if lights.is_empty() {
            lights = ids(&g["lights"]);
        }
        out.push(HueScene { id: sid.clone(), name: s["name"].as_str().unwrap_or(sid).to_owned(), group_id: gid.to_owned(), group_name, group_type, lights });
    }
    out.sort_by(|a, b| (&a.group_name, &a.name, &a.id).cmp(&(&b.group_name, &b.name, &b.id)));
    out
}

/// Hue API errors come back as HTTP 200 with `[{"error": {...}}]`.
fn api_error(v: &Value) -> Option<String> {
    v.as_array()?.iter().find_map(|i| i.get("error")?.get("description")?.as_str().map(str::to_owned))
}

struct Bridge {
    /// `http://<host>/api/<user>`
    base: String,
    /// `https://<host>/clip/v2` (overridable in tests)
    v2_base: String,
    key: String,
    /// entity id → v1 light id
    lights: Mutex<HashMap<String, String>>,
    /// v1 light id → v2 data; `None` = API v2 not available.
    v2: Mutex<Option<HashMap<String, V2Light>>>,
    /// scene entity id → scene
    scenes: Mutex<HashMap<String, HueScene>>,
}

impl Bridge {
    async fn get_v1(&self, path: &str) -> Result<Value> {
        let (status, body) = super::rest::request("GET", &format!("{}/{path}", self.base), &[], None, true, Some(TIMEOUT)).await?;
        if status != 200 {
            bail!("HTTP {status}");
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| anyhow!("bridge returned invalid JSON: {e}"))?;
        if let Some(e) = api_error(&v) {
            bail!("bridge: {e}");
        }
        Ok(v)
    }

    async fn get_lights(&self) -> Result<Map<String, Value>> {
        self.get_v1("lights").await?.as_object().cloned().ok_or_else(|| anyhow!("unexpected bridge response"))
    }

    async fn put_v1(&self, path: &str, body: &Value) -> Result<()> {
        let url = format!("{}/{path}", self.base);
        let (status, resp) = super::rest::request("PUT", &url, &[], Some(body.to_string()), true, Some(TIMEOUT)).await?;
        if status != 200 {
            bail!("Hue bridge HTTP {status}");
        }
        if let Some(e) = api_error(&serde_json::from_str(&resp).unwrap_or(Value::Null)) {
            bail!("Hue bridge: {e}");
        }
        Ok(())
    }

    fn v2_headers(&self) -> Vec<(String, String)> {
        vec![("hue-application-key".into(), self.key.clone()), ("content-type".into(), "application/json".into())]
    }

    async fn get_v2_lights(&self, timeout: Duration) -> Result<HashMap<String, V2Light>> {
        let url = format!("{}/resource/light", self.v2_base);
        let (status, body) = super::rest::request("GET", &url, &self.v2_headers(), None, false, Some(timeout)).await?;
        if status != 200 {
            bail!("HTTP {status}");
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| anyhow!("invalid JSON: {e}"))?;
        if !v["data"].is_array() {
            bail!("unexpected response");
        }
        Ok(parse_v2_lights(&v))
    }

    async fn put_v2(&self, rid: &str, body: &Value) -> Result<()> {
        let url = format!("{}/resource/light/{rid}", self.v2_base);
        let (status, resp) = super::rest::request("PUT", &url, &self.v2_headers(), Some(body.to_string()), false, Some(TIMEOUT)).await?;
        let v: Value = serde_json::from_str(&resp).unwrap_or(Value::Null);
        if let Some(e) = v["errors"].as_array().and_then(|a| a.first()) {
            bail!("Hue bridge (v2): {}", e["description"].as_str().unwrap_or("error"));
        }
        if !(200..300).contains(&status) {
            bail!("Hue bridge (v2) HTTP {status}");
        }
        Ok(())
    }

    fn v2_light(&self, lid: &str) -> Option<V2Light> {
        self.v2.lock().as_ref()?.get(lid).cloned()
    }

    /// Merge a v2 light object (eventstream update or a sent body) into the
    /// cache and refresh the entity's gradient attributes when they changed.
    fn apply_v2_update(&self, hub: &Hub, rid: &str, upd: &Value) {
        let changed = {
            let mut g = self.v2.lock();
            let Some(m) = g.as_mut() else { return };
            let Some((lid, v)) = m.iter_mut().find(|(_, v)| v.id == rid) else { return };
            v.merge_gradient(upd).then(|| (lid.clone(), v.clone()))
        };
        let Some((lid, v)) = changed else { return };
        let eid = self.lights.lock().iter().find(|(_, l)| **l == lid).map(|(e, _)| e.clone());
        if let Some(s) = eid.and_then(|e| hub.states.get(&e)) {
            let mut a = s.attributes.clone();
            gradient_attrs(&mut a, &v);
            hub.set_state(&s.entity_id, &s.state, a, Context::new());
        }
    }

    /// Follow the v2 eventstream until it ends or fails.
    async fn eventstream(&self, hub: &Hub) -> Result<()> {
        use futures::StreamExt;
        let url = format!("{}/eventstream/clip/v2", self.v2_base.trim_end_matches("/clip/v2"));
        let resp = super::rest::client(false)
            .get(&url)
            .header("hue-application-key", &self.key)
            .header("accept", "text/event-stream")
            .timeout(EVENTSTREAM_MAX)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("HTTP {}", resp.status());
        }
        let mut stream = resp.bytes_stream();
        let mut sse = SseParser::default();
        while let Some(chunk) = stream.next().await {
            for payload in sse.push(&String::from_utf8_lossy(&chunk?)) {
                for upd in event_light_updates(&payload) {
                    if let Some(rid) = upd["id"].as_str() {
                        self.apply_v2_update(hub, rid, &upd);
                    }
                }
            }
        }
        Ok(())
    }
}

struct HueOwner(Arc<Bridge>);

impl HueOwner {
    async fn light_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let effect = match call.data.get("effect") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if call.service == "turn_on" => Some(s.as_str()),
            Some(Value::String(_)) => None,
            Some(_) => bail!("effect must be a string"),
        };
        for id in &call.entity_ids {
            let Some(lid) = self.0.lights.lock().get(id).cloned() else { continue };
            let attrs = hub.states.get(id).map(|s| s.attributes).unwrap_or_default();
            let v2l = self.0.v2_light(&lid);
            let on = hub.states.get(id).is_some_and(|s| s.state == "on");
            let cur = attrs.get("brightness").and_then(Value::as_f64).filter(|_| on).map(|b| b.round().clamp(0.0, 255.0) as u8);
            let mut body = command_body(&call.service, &call.data, cur)?;
            let mut v2_body = None;
            if let Some(e) = effect {
                let list: Vec<String> = attrs.get("effect_list").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                let current = attrs.get("effect").and_then(Value::as_str).unwrap_or("none");
                let (v1e, v2b) = effect_plan(e, &list, v2l.as_ref(), current).map_err(|err| anyhow!("{id}: {err}"))?;
                if let Some(x) = v1e {
                    body["effect"] = json!(x);
                }
                v2_body = v2b;
            }
            self.0.put_v1(&format!("lights/{lid}/state"), &body).await?;
            if let (Some(b), Some(v)) = (v2_body, v2l.as_ref()) {
                self.0.put_v2(&v.id, &b).await?;
                // Keep the cache in line so the next v1 poll doesn't revert the effect.
                if let Some(Some(c)) = self.0.v2.lock().as_mut().map(|m| m.get_mut(&lid)) {
                    c.effect = effect.filter(|e| *e != "none" && *e != "colorloop").map(str::to_owned);
                }
            }
            // Optimistic update; the next poll corrects it.
            if hub.states.get(id).is_some() {
                let (st, a) = optimistic(attrs, &body, effect);
                hub.set_state(id, st, a, call.context.clone());
            }
        }
        Ok(Value::Null)
    }

    async fn scene_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        if call.service != "turn_on" {
            bail!("scene.{} not supported by Hue", call.service);
        }
        let transition = call.data.get("transition").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        for id in &call.entity_ids {
            let Some(sc) = self.0.scenes.lock().get(id).cloned() else { continue };
            let mut body = json!({"scene": sc.id});
            if let Some(t) = transition {
                body["transitiontime"] = json!((t * 10.0).round().max(0.0) as i64);
            }
            self.0.put_v1(&format!("groups/{}/action", sc.group_id), &body).await?;
            let attrs = hub.states.get(id).map(|s| s.attributes).unwrap_or_default();
            hub.set_state(id, &chrono::Utc::now().to_rfc3339(), attrs, call.context.clone());
        }
        Ok(Value::Null)
    }

    async fn gradient_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let colors = call.data.get("colors");
        let mode = match call.data.get("mode") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => bail!("mode must be a string"),
        };
        for id in &call.entity_ids {
            let Some(lid) = self.0.lights.lock().get(id).cloned() else { bail!("{id} is not a Hue light") };
            if self.0.v2.lock().is_none() {
                bail!("gradients need the Hue API v2, which is not available on this bridge");
            }
            let v = self.0.v2_light(&lid).ok_or_else(|| anyhow!("{id}: light not found in Hue API v2"))?;
            if v.gradient_points.is_none() {
                bail!("{id} is not gradient capable");
            }
            let body = gradient_body(colors, mode, &v)?;
            self.0.put_v2(&v.id, &body).await?;
            // Optimistic: the eventstream / next v2 refresh confirms it.
            self.0.apply_v2_update(&hub, &v.id, &body);
        }
        Ok(Value::Null)
    }
}

#[async_trait]
impl EntityOwner for HueOwner {
    fn owner_name(&self) -> String {
        format!("hue:{}", self.0.base)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "scene" => self.scene_service(hub, call).await,
            "hue" if call.service == "set_gradient" => self.gradient_service(hub, call).await,
            _ => self.light_service(hub, call).await,
        }
    }
}

/// `hue.set_gradient`: dispatch to the owning bridge of each entity.
async fn set_gradient(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    if call.entity_ids.is_empty() {
        bail!("entity_id is required");
    }
    for id in &call.entity_ids {
        let owner = hub.services.owner(id).filter(|o| o.owner_name().starts_with("hue:")).ok_or_else(|| anyhow!("{id} is not a Hue light"))?;
        let c = ServiceCall { domain: "hue".into(), service: "set_gradient".into(), entity_ids: vec![id.clone()], data: call.data.clone(), context: call.context.clone(), actor: None };
        owner.handle_service(hub.clone(), c).await?;
    }
    Ok(Value::Null)
}

const META: Meta = Meta::new("hue", "Philips Hue", "Philips Hue bridge (local API). Setup asks for the bridge address, then for a press of its round link button.");

/// Why pairing with the bridge failed.
#[derive(Debug)]
enum LinkError {
    /// Bridge answered `101 link button not pressed`.
    NotPressed,
    Other(String),
}

/// `POST /api {"devicetype"}`: the bridge hands out an API username while its
/// link button was pressed in the last 30 s.
async fn register_user(host: &str) -> std::result::Result<String, LinkError> {
    let client = super::http_client(reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)), Some(std::time::Duration::from_secs(10)));
    let r = client.post(format!("http://{host}/api")).json(&json!({ "devicetype": "alfred#hub" })).send().await.map_err(|e| LinkError::Other(e.to_string()))?;
    let v: Value = r.json().await.map_err(|e| LinkError::Other(format!("unexpected answer: {e}")))?;
    let first = v.as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    if let Some(u) = first["success"]["username"].as_str().filter(|u| !u.is_empty() && !u.contains('/')) {
        return Ok(u.to_owned());
    }
    match first["error"]["type"].as_i64() {
        Some(101) => Err(LinkError::NotPressed),
        Some(_) => Err(LinkError::Other(first["error"]["description"].as_str().unwrap_or("bridge refused pairing").to_owned())),
        None => Err(LinkError::Other("unexpected answer from the bridge".into())),
    }
}

/// Does the bridge at `host` (still) accept `user`? `Ok(false)` = it answers
/// but refuses the key ("unauthorized user": pair again with the link button).
async fn key_accepted(host: &str, user: &str) -> Result<bool> {
    let (status, body) = super::rest::request("GET", &format!("http://{host}/api/{user}/lights"), &[], None, true, Some(TIMEOUT)).await.map_err(|e| anyhow!("no Hue bridge answers at {host}: {e:#}"))?;
    if status != 200 {
        bail!("{host} answered HTTP {status}; is it a Hue bridge?");
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| anyhow!("{host} is not a Hue bridge (unexpected answer)"))?;
    let unauthorized = v.as_array().is_some_and(|a| a.iter().any(|i| i["error"]["type"].as_i64() == Some(1)));
    if !unauthorized && !v.is_object() {
        bail!("{host} is not a Hue bridge (unexpected answer)");
    }
    Ok(!unauthorized)
}

/// Entry flows end by updating the entry (same id, entities kept).
fn link_done(ctx: &FlowCtx, host: String, username: Option<String>) -> FlowResult {
    let title = match &ctx.entry {
        Some(e) => e.title.clone(),
        None => ctx.ctx_str("title").unwrap_or_else(|| format!("Philips Hue ({host})")),
    };
    let mut data = Map::new();
    data.insert("host".into(), json!(host));
    if let Some(u) = username {
        data.insert("username".into(), json!(u));
    }
    FlowResult::create(title, data)
}

fn link_form() -> FlowResult {
    FlowResult::form("link", json!({ "type": "object", "properties": {} }))
        .last_step()
        .with_msg(crate::i18n::Msg::new("flows.hue.link"))
}

#[async_trait]
impl Integration for Hue {
    fn meta(&self) -> &Meta {
        &META
    }
    /// Bridges answer zeroconf (`_hue._tcp`) and SSDP (`hue-bridgeid` header).
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        let ssdp = crate::discovery::SsdpMatcher {
            headers: [("hue-bridgeid".to_owned(), "*".to_owned())].into(),
            unique_id: Some("{header:hue-bridgeid}".into()),
            title: Some("Philips Hue Bridge".into()),
            ..Default::default()
        };
        crate::discovery::Matchers { mdns: vec![mdns("_hue._tcp").unique_id("{txt:bridgeid|name}").title("{name}").prefill("host", "{host}")], ssdp: vec![ssdp], ..Default::default() }
    }

    /// Address, then link button, then entry (no curl for the API username).
    fn config_flow(&self) -> bool {
        true
    }

    /// Reauth = press the link button again (the bridge forgot Alfred's key);
    /// reconfigure = a new bridge address (DHCP moved it, or a replacement bridge).
    fn entry_flows(&self) -> &'static [&'static str] {
        &["reauth", "reconfigure"]
    }

    /// Bridge identity and firmware (one request; the API key is masked by the hub).
    async fn diagnostics(&self, _hub: &Arc<Hub>, entry: &super::ConfigEntry) -> Result<Value> {
        let opt = |k: &str| entry.options.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let (host, user) = (opt("host"), opt("username"));
        if host.contains('/') || user.contains('/') {
            bail!("invalid host / username");
        }
        let (status, body) = super::rest::request("GET", &format!("http://{host}/api/{user}/config"), &[], None, true, Some(TIMEOUT)).await?;
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let pick = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
        Ok(json!({
            "http_status": status,
            "bridge": {
                "name": pick("name"), "modelid": pick("modelid"), "bridgeid": pick("bridgeid"), "swversion": pick("swversion"),
                "apiversion": pick("apiversion"), "datastoreversion": pick("datastoreversion"), "zigbeechannel": pick("zigbeechannel"),
                // Only answered with a valid key: the bridge still knows Alfred.
                "key_accepted": v.get("whitelist").is_some(),
            },
            "api_error": api_error(&v),
        }))
    }

    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        let host_schema = json!({
            "type": "object",
            "required": ["host"],
            "properties": { "host": { "type": "string", "title": "Bridge host / IP", "examples": ["192.168.1.30"] } }
        });
        match step_id {
            "reauth" => {
                let host = ctx.entry_str("host").ok_or_else(|| anyhow!("the entry has no bridge address"))?;
                ctx.context.insert("host".into(), json!(host));
                Ok(link_form().with_msg(crate::i18n::Msg::new("flows.hue.key_rejected").p("host", host.clone())))
            }
            "reconfigure" => {
                let Some(input) = input else {
                    let cur = ctx.entry.as_ref().map(|e| e.options.clone()).unwrap_or_default();
                    return Ok(FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &cur)).last_step().with_msg(crate::i18n::Msg::new("flows.hue.reconfigure")));
                };
                let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                let form = |msg: crate::i18n::Msg| FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &input)).last_step().with_error_msg("host", msg);
                if host.is_empty() || host.contains('/') || host.contains(' ') {
                    return Ok(form(crate::i18n::Msg::new("flows.hue.host_invalid")));
                }
                if ctx.configured("host", &host) {
                    return Ok(form(crate::i18n::Msg::new("flows.hue.host_in_use").p("host", host.clone())));
                }
                let user = ctx.entry_str("username").unwrap_or_default();
                match key_accepted(&host, &user).await {
                    Ok(true) => Ok(link_done(ctx, host, None)),
                    // A different (replacement) bridge: pair with it.
                    Ok(false) => {
                        ctx.context.insert("host".into(), json!(host));
                        Ok(link_form().with_msg(crate::i18n::Msg::new("flows.hue.unknown_app").p("host", host.clone())))
                    }
                    Err(e) => Ok(FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &input)).last_step().with_error("host", format!("{e:#}"))),
                }
            }
            "user" => {
                let Some(input) = input else {
                    return Ok(FlowResult::form("user", schema_with_defaults(&host_schema, &ctx.discovery)).with_msg(crate::i18n::Msg::new("flows.hue.user")));
                };
                let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                if host.is_empty() || host.contains('/') || host.contains(' ') {
                    return Ok(FlowResult::form("user", schema_with_defaults(&host_schema, &input)).with_error_msg("host", crate::i18n::Msg::new("flows.hue.host_invalid")));
                }
                if ctx.configured("host", &host) {
                    return Ok(FlowResult::abort("already_configured").with_msg(crate::i18n::Msg::new("flows.hue.already_configured").p("host", host.clone())));
                }
                ctx.context.insert("host".into(), json!(host));
                Ok(link_form())
            }
            "link" => {
                let host = ctx.ctx_str("host").ok_or_else(|| anyhow!("no bridge address yet"))?;
                if input.is_none() {
                    return Ok(link_form());
                }
                match register_user(&host).await {
                    Ok(username) => Ok(link_done(ctx, host, Some(username))),
                    Err(LinkError::NotPressed) => Ok(link_form().with_error_msg("base", crate::i18n::Msg::new("flows.hue.not_pressed"))),
                    Err(LinkError::Other(e)) => Ok(link_form().with_error_msg("base", crate::i18n::Msg::new("flows.hue.pair_failed").p("host", host.clone()).p("error", e))),
                }
            }
            other => bail!("unknown step '{other}'"),
        }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host", "username"],
            "properties": {
                "host": { "type": "string", "title": "Bridge host / IP", "examples": ["192.168.1.30"] },
                "username": { "type": "string", "title": "API username (key)", "format": "password", "description": "Filled in by setup (link button)." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let user = ctx.opt_str("username").ok_or_else(|| anyhow!("username is required (see description for the link procedure)"))?;
        if host.contains('/') || user.contains('/') {
            bail!("host and username must not contain '/'");
        }
        #[cfg(not(test))]
        let v2_base = format!("https://{host}/clip/v2");
        // Tests point v2 at a plain-http fake; never configurable in real builds.
        #[cfg(test)]
        let v2_base = ctx.opt_str("_test_v2_base").unwrap_or_else(|| format!("https://{host}/clip/v2"));
        let bridge = Arc::new(Bridge {
            base: format!("http://{host}/api/{user}"),
            v2_base,
            key: user.clone(),
            lights: Mutex::new(HashMap::new()),
            v2: Mutex::new(None),
            scenes: Mutex::new(HashMap::new()),
        });
        let lights = bridge.get_lights().await.map_err(|e| anyhow!("cannot reach Hue bridge at {host}: {e:#}"))?;
        match bridge.get_v2_lights(V2_PROBE_TIMEOUT).await {
            Ok(m) => *bridge.v2.lock() = Some(m),
            Err(e) => tracing::info!("hue: API v2 not available at {host} ({e:#}); using v1 only"),
        }
        let owner: Arc<dyn EntityOwner> = Arc::new(HueOwner(bridge.clone()));
        let hub = ctx.hub.clone();
        let mut by_lid: HashMap<String, String> = HashMap::new();
        for (lid, l) in &lights {
            let uid = l["uniqueid"].as_str().map(str::to_owned).unwrap_or_else(|| format!("{host}-{lid}"));
            let name = l["name"].as_str().unwrap_or("Hue light").to_owned();
            let s = |k: &str| l[k].as_str().map(str::to_owned);
            let device = Device {
                id: format!("hue_{}", crate::core::slugify(&uid)),
                name: name.clone(),
                manufacturer: s("manufacturername").or_else(|| Some("Signify".into())),
                model: s("productname").or_else(|| s("modelid")),
                sw_version: s("swversion"),
                identifiers: vec![uid.clone()],
                ..Default::default()
            };
            let id = ctx.add_entity(&uid, "light", &name, Some(device), None, Some(owner.clone()));
            let (st, a) = light_state(l, bridge.v2_light(lid).as_ref());
            hub.set_state(&id, &st, a, Context::new());
            bridge.lights.lock().insert(id.clone(), lid.clone());
            by_lid.insert(lid.clone(), id);
        }

        // Group scenes (rooms/zones); failures here don't fail the entry.
        let scenes = match (bridge.get_v1("groups").await, bridge.get_v1("scenes").await) {
            (Ok(g), Ok(s)) => parse_scenes(&g, &s),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!("hue: cannot read scenes from {host}: {e:#}");
                vec![]
            }
        };
        for sc in scenes {
            let name = format!("{} {}", sc.group_name, sc.name);
            let id = ctx.add_entity(&format!("scene_{}", sc.id), "scene", &name, None, None, Some(owner.clone()));
            let members: Vec<&String> = sc.lights.iter().filter_map(|l| by_lid.get(l)).collect();
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            a.insert("hue_group".into(), json!(sc.group_name));
            a.insert("hue_scene_id".into(), json!(sc.id));
            a.insert("hue_type".into(), json!(sc.group_type));
            a.insert("entity_id".into(), json!(members));
            // Keep a restored "last activated" timestamp.
            let st = hub.states.get(&id).map(|s| s.state).filter(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok()).unwrap_or_else(|| STATE_UNKNOWN.into());
            hub.set_state(&id, &st, a, Context::new());
            bridge.scenes.lock().insert(id, sc);
        }

        ctx.add_service_access(
            crate::core::Access::Control,
            "hue",
            "set_gradient",
            "Set gradient",
            "Set several colours along a Hue gradient light (lightstrip, Play gradient, Festavia); only lights with a gradient_points_capable attribute (needs Hue API v2)",
            json!({
                "entity_id": { "description": "Gradient-capable Hue light(s)", "example": "light.gradient_strip", "required": true },
                "colors": { "description": "2..gradient_points_capable colours as [r, g, b] (0-255), in strip order", "example": [[255, 0, 0], [0, 0, 255]] },
                "mode": { "description": "interpolated_palette (blend), interpolated_palette_mirrored (mirrored from the centre) or random_pixelated (see gradient_modes)", "example": "interpolated_palette" }
            }),
            crate::service_fn!(|hub, call| set_gradient(hub, call).await),
        );

        if bridge.v2.lock().is_some() {
            let (b, h) = (bridge.clone(), hub.clone());
            ctx.spawn(async move {
                let mut wait = Duration::from_secs(5);
                loop {
                    match b.eventstream(&h).await {
                        Ok(()) => wait = Duration::from_secs(5),
                        Err(e) => {
                            tracing::debug!("hue: eventstream: {e:#}");
                            wait = (wait * 2).min(Duration::from_secs(120));
                        }
                    }
                    tokio::time::sleep(wait).await;
                }
            });
        }

        ctx.spawn(async move {
            let mut failing = false;
            let mut n: u32 = 0;
            loop {
                tokio::time::sleep(POLL).await;
                n = n.wrapping_add(1);
                if n % V2_EVERY == 0 && bridge.v2.lock().is_some() {
                    match bridge.get_v2_lights(TIMEOUT).await {
                        Ok(m) => *bridge.v2.lock() = Some(m),
                        Err(e) => tracing::debug!("hue: v2 refresh: {e:#}"),
                    }
                }
                match bridge.get_lights().await {
                    Ok(lights) => {
                        failing = false;
                        let map = bridge.lights.lock().clone();
                        for (eid, lid) in map {
                            let (st, a) = match lights.get(&lid) {
                                Some(l) => light_state(l, bridge.v2_light(&lid).as_ref()),
                                None => (STATE_UNAVAILABLE.into(), hub.states.get(&eid).map(|s| s.attributes).unwrap_or_default()),
                            };
                            hub.set_state(&eid, &st, a, Context::new());
                        }
                    }
                    Err(e) => {
                        if !failing {
                            tracing::warn!("hue: {e:#}");
                            failing = true;
                            for eid in bridge.lights.lock().keys() {
                                if let Some(s) = hub.states.get(eid) {
                                    hub.set_state(eid, STATE_UNAVAILABLE, s.attributes, Context::new());
                                }
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn v2_fixture() -> Value {
        json!({"errors": [], "data": [
            {"id": "aaaa-1", "id_v1": "/lights/1", "type": "light",
             "effects": {"status": "no_effect", "status_values": ["no_effect", "candle"], "effect_values": ["no_effect", "candle", "fire"]},
             "effects_v2": {"action": {"effect_values": ["no_effect", "candle", "fire", "sparkle"]}, "status": {"effect": "no_effect"}},
             "timed_effects": {"status": "no_effect", "effect_values": ["no_effect", "sunrise", "sunset"]},
             "gradient": {"points_capable": 5, "mode": "interpolated_palette", "mode_values": ["interpolated_palette", "interpolated_palette_mirrored"],
                          "points": [{"color": {"xy": {"x": 0.6, "y": 0.32}}}, {"color": {"xy": {"x": 0.17, "y": 0.6}}}]},
             "color": {"xy": {"x": 0.3, "y": 0.3}, "gamut_type": "C",
                       "gamut": {"red": {"x": 0.6915, "y": 0.3083}, "green": {"x": 0.17, "y": 0.7}, "blue": {"x": 0.1532, "y": 0.0475}}},
             "dynamics": {"speed": 0.5, "speed_valid": true}},
            {"id": "bbbb-2", "id_v1": "/lights/2", "type": "light"},
            {"id": "bad/id", "id_v1": "/lights/9"},
            {"id": "cccc-3", "type": "light"}
        ]})
    }

    #[test]
    fn parses_light_states() {
        let l = json!({"name": "Desk", "type": "Extended color light", "state": {"on": true, "bri": 127, "ct": 250, "colormode": "ct", "xy": [0.4, 0.4], "reachable": true, "effect": "none"},
            "capabilities": {"control": {"ct": {"min": 153, "max": 500}, "colorgamuttype": "C"}}});
        let (s, a) = light_state(&l, None);
        assert_eq!(s, "on");
        assert_eq!(a["brightness"], 128);
        assert_eq!(a["color_temp_kelvin"], 4000);
        assert_eq!(a["color_mode"], "color_temp");
        assert_eq!(a["supported_color_modes"], json!(["xy", "color_temp"]));
        assert_eq!(a["min_color_temp_kelvin"], 2000);
        assert_eq!(a["effect_list"], json!(["none", "colorloop"]));
        assert_eq!(a["effect"], "none");
        assert_eq!(a["supported_features"], json!(lf::TRANSITION | lf::FLASH | lf::EFFECT));
        let mut looping = l.clone();
        looping["state"]["effect"] = json!("colorloop");
        assert_eq!(light_state(&looping, None).1["effect"], "colorloop");

        let off = json!({"name": "Plug", "type": "On/Off plug-in unit", "state": {"on": false, "reachable": true}});
        let (s, a) = light_state(&off, None);
        assert_eq!(s, "off");
        assert_eq!(a["supported_color_modes"], json!(["onoff"]));
        assert_eq!(a["supported_features"], json!(lf::FLASH));
        assert!(!a.contains_key("brightness"));
        assert!(!a.contains_key("effect_list"));
        let dim = json!({"name": "X", "type": "Dimmable light", "state": {"on": true, "bri": 10, "reachable": false}});
        let (s, a) = light_state(&dim, None);
        assert_eq!(s, "unavailable");
        assert_eq!(a["supported_features"], json!(lf::TRANSITION | lf::FLASH));
    }

    #[test]
    fn parses_v2_and_merges_into_state() {
        let m = parse_v2_lights(&v2_fixture());
        assert_eq!(m.len(), 2);
        let v = &m["1"];
        assert_eq!(v.id, "aaaa-1");
        assert_eq!(v.effects, vec!["candle", "fire", "sparkle"]);
        assert_eq!(v.timed_effects, vec!["sunrise", "sunset"]);
        assert_eq!(v.effect, None);
        assert_eq!(v.gradient_points, Some(5));
        assert_eq!(v.gradient, vec![(0.6, 0.32), (0.17, 0.6)]);
        assert_eq!(v.gradient_mode.as_deref(), Some("interpolated_palette"));
        assert_eq!(v.gradient_modes, vec!["interpolated_palette", "interpolated_palette_mirrored"]);
        assert_eq!(v.gamut, Some([(0.6915, 0.3083), (0.17, 0.7), (0.1532, 0.0475)]));
        assert_eq!(v.dynamics_speed, Some(0.5));
        assert_eq!(m["2"], V2Light { id: "bbbb-2".into(), ..Default::default() });

        let l = json!({"name": "Strip", "type": "Extended color light", "state": {"on": true, "bri": 254, "colormode": "xy", "xy": [0.3, 0.3], "effect": "none"}});
        let mut v = v.clone();
        v.effect = Some("candle".into());
        let (_, a) = light_state(&l, Some(&v));
        assert_eq!(a["effect_list"], json!(["none", "colorloop", "candle", "fire", "sparkle", "sunrise", "sunset"]));
        assert_eq!(a["effect"], "candle");
        assert_eq!(a["gradient_points_capable"], 5);
        assert_eq!(a["gradient"].as_array().unwrap().len(), 2);
        assert!(a["gradient"][0][0].as_i64().unwrap() > 200, "first point is red: {}", a["gradient"]);
        assert!(a["gradient"][1][1].as_i64().unwrap() > 200, "second point is green: {}", a["gradient"]);
        assert_eq!(a["gradient_mode"], "interpolated_palette");
        assert_eq!(a["gradient_modes"], json!(["interpolated_palette", "interpolated_palette_mirrored"]));
        assert_eq!(a["dynamics_speed"], 0.5);
        // A gradient light showing one colour (no points): capability only.
        let mut single = v.clone();
        single.gradient.clear();
        let (_, a) = light_state(&l, Some(&single));
        assert_eq!(a["gradient_points_capable"], 5);
        assert!(!a.contains_key("gradient"));
        // White-ambiance light with v2 effects only: EFFECT without colorloop.
        let ww = json!({"name": "W", "type": "Color temperature light", "state": {"on": true, "bri": 1, "ct": 300, "colormode": "ct"}});
        let only = V2Light { id: "x".into(), effects: vec!["candle".into()], ..Default::default() };
        let (_, a) = light_state(&ww, Some(&only));
        assert_eq!(a["effect_list"], json!(["none", "candle"]));
        assert_eq!(a["supported_features"].as_u64().unwrap() & lf::EFFECT, lf::EFFECT);
    }

    #[test]
    fn builds_commands() {
        let d = obj(json!({"brightness_pct": 100, "color_temp_kelvin": 2700, "transition": 1.5}));
        assert_eq!(command_body("turn_on", &d, None).unwrap(), json!({"on": true, "bri": 254, "ct": 370, "transitiontime": 15}));
        let d = obj(json!({"rgb_color": [255, 0, 0]}));
        let b = command_body("turn_on", &d, None).unwrap();
        assert!(b["xy"][0].as_f64().unwrap() > 0.6);
        assert_eq!(command_body("turn_off", &Map::new(), None).unwrap(), json!({"on": false}));
        assert_eq!(command_body("turn_on", &obj(json!({"flash": "short"})), None).unwrap(), json!({"on": true, "alert": "select"}));
        assert_eq!(command_body("turn_off", &obj(json!({"flash": "long"})), None).unwrap(), json!({"on": false, "alert": "lselect"}));
        assert!(command_body("turn_on", &obj(json!({"flash": "medium"})), None).is_err());
        assert!(command_body("toggle_party", &Map::new(), None).is_err());
        assert_eq!(api_error(&json!([{"error": {"type": 1, "description": "unauthorized user"}}])).as_deref(), Some("unauthorized user"));
    }

    #[test]
    fn builds_commands_from_shared_light_cmd() {
        // Gained via LightCmd: kelvin / mireds, hs, xy and brightness steps.
        assert_eq!(command_body("turn_on", &obj(json!({"kelvin": 4000})), None).unwrap()["ct"], 250);
        assert_eq!(command_body("turn_on", &obj(json!({"color_temp": 250})), None).unwrap()["ct"], 250);
        assert_eq!(command_body("turn_on", &obj(json!({"xy_color": [0.5, 0.4]})), None).unwrap()["xy"], json!([0.5, 0.4]));
        assert!(command_body("turn_on", &obj(json!({"hs_color": [0, 100]})), None).unwrap()["xy"][0].as_f64().unwrap() > 0.6);
        assert_eq!(command_body("turn_on", &obj(json!({"brightness_step": -28})), Some(128)).unwrap()["bri"], 100);
        assert_eq!(command_body("turn_on", &obj(json!({"brightness_step_pct": -100})), Some(128)).unwrap(), json!({"on": false}));
    }

    #[test]
    fn plans_effects() {
        let list: Vec<String> = ["none", "colorloop", "candle", "sunrise"].map(String::from).to_vec();
        let mut v = V2Light { id: "x".into(), effects: vec!["candle".into()], timed_effects: vec!["sunrise".into()], ..Default::default() };
        assert_eq!(effect_plan("colorloop", &list, Some(&v), "none").unwrap(), (Some("colorloop"), None));
        assert_eq!(effect_plan("candle", &list, Some(&v), "colorloop").unwrap(), (Some("none"), Some(json!({"effects": {"effect": "candle"}}))));
        assert_eq!(effect_plan("sunrise", &list, Some(&v), "none").unwrap(), (None, Some(json!({"timed_effects": {"effect": "sunrise"}}))));
        v.effect = Some("sunrise".into());
        assert_eq!(effect_plan("none", &list, Some(&v), "sunrise").unwrap(), (Some("none"), Some(json!({"timed_effects": {"effect": "no_effect"}}))));
        let e = effect_plan("disco", &list, Some(&v), "none").unwrap_err().to_string();
        assert!(e.contains("unknown effect 'disco'") && e.contains("none, colorloop, candle, sunrise"), "{e}");
        assert!(effect_plan("none", &[], None, "none").is_err());
        assert!(effect_plan("candle", &list, None, "none").is_err());
    }

    fn strip() -> V2Light {
        parse_v2_lights(&v2_fixture()).remove("1").unwrap()
    }

    #[test]
    fn builds_gradients() {
        let v = strip();
        let b = gradient_body(Some(&json!([[255, 0, 0], [0, 0, 255]])), None, &v).unwrap();
        let pts = b["gradient"]["points"].as_array().unwrap();
        assert_eq!(pts.len(), 2);
        assert!(pts[0]["color"]["xy"]["x"].as_f64().unwrap() > 0.6);
        assert!(b["gradient"].get("mode").is_none());
        let b = gradient_body(Some(&json!([[255, 0, 0], [0, 0, 255]])), Some("interpolated_palette_mirrored"), &v).unwrap();
        assert_eq!(b["gradient"]["mode"], "interpolated_palette_mirrored");
        assert_eq!(gradient_body(None, Some("interpolated_palette"), &v).unwrap(), json!({"gradient": {"mode": "interpolated_palette"}}));
        // This light does not list random_pixelated; a light without mode_values accepts the known ones.
        let e = gradient_body(None, Some("random_pixelated"), &v).unwrap_err().to_string();
        assert!(e.contains("valid modes: interpolated_palette, interpolated_palette_mirrored"), "{e}");
        let bare = V2Light { gradient_points: Some(3), ..Default::default() };
        assert!(gradient_body(None, Some("random_pixelated"), &bare).is_ok());
        assert!(gradient_body(None, Some("sparkle"), &bare).is_err());
        assert!(gradient_body(None, None, &v).is_err());
        assert!(gradient_body(Some(&json!([[255, 0, 0]])), None, &v).is_err());
        assert!(gradient_body(Some(&json!([[1, 2, 3], [1, 2, 3], [1, 2, 3]])), None, &V2Light { gradient_points: Some(2), ..Default::default() }).is_err());
        assert!(gradient_body(Some(&json!([[256, 0, 0], [0, 0, 0]])), None, &v).is_err());
        assert!(gradient_body(Some(&json!([[0, 0], [0, 0, 0]])), None, &v).is_err());
    }

    /// rgb → xy (gamut-clamped, as sent) → rgb (as read back) stays close for
    /// colours inside the gamut; out-of-gamut colours land on its edge.
    #[test]
    fn gradient_colours_round_trip() {
        let g = strip().gamut.unwrap();
        for rgb in [[80, 200, 190], [120, 40, 255], [255, 255, 255], [255, 60, 150], [90, 220, 90]] {
            let (x, y) = clamp_to_gamut(rgb_to_xy(rgb), &g);
            let back = xy_to_rgb(x, y);
            // Read-back is at full brightness: compare normalised channels.
            let norm = |c: [i64; 3]| {
                let m = *c.iter().max().unwrap() as f64;
                c.map(|v| v as f64 / m)
            };
            let (a, b) = (norm(rgb), norm(back));
            for i in 0..3 {
                assert!((a[i] - b[i]).abs() < 0.12, "{rgb:?} → ({x}, {y}) → {back:?}");
            }
        }
        // Inside: unchanged. Outside: the closest point on the triangle (pure
        // red is redder than gamut C's red corner, so it lands there).
        assert_eq!(clamp_to_gamut((0.3, 0.3), &g), (0.3, 0.3));
        assert_eq!(clamp_to_gamut(rgb_to_xy([255, 0, 0]), &g), (0.6915, 0.3083));
        let (x, y) = clamp_to_gamut((0.05, 0.9), &g);
        assert!((x - 0.17).abs() < 0.02 && (y - 0.7).abs() < 0.02, "({x}, {y})");
        let (x, y) = clamp_to_gamut((0.8, 0.1), &g);
        assert!(x <= 0.6915 && y >= 0.0475, "({x}, {y})");
    }

    #[test]
    fn parses_the_eventstream() {
        let mut p = SseParser::default();
        assert!(p.push(": hi\n\nid: 1:0\ndata: [{\"type\":\"upd").is_empty());
        let got = p.push("ate\",\"data\":[{\"id\":\"aaaa-1\",\"type\":\"light\",\"gradient\":{\"mode\":\"random_pixelated\"}},{\"id\":\"x\",\"type\":\"grouped_light\"}]}]\r\n\r\n");
        assert_eq!(got.len(), 1);
        let ups = event_light_updates(&got[0]);
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0]["id"], "aaaa-1");
        assert!(event_light_updates("[{\"type\":\"delete\",\"data\":[{\"id\":\"a\",\"type\":\"light\"}]}]").is_empty());
        assert!(event_light_updates("not json").is_empty());

        let mut v = strip();
        assert!(!v.merge_gradient(&json!({"on": {"on": true}})));
        assert!(v.merge_gradient(&ups[0]));
        assert_eq!((v.gradient_mode.as_deref(), v.gradient.len()), (Some("random_pixelated"), 2));
        assert!(v.merge_gradient(&json!({"gradient": {"points": []}})));
        assert!(v.gradient.is_empty());
    }

    #[test]
    fn parses_scenes() {
        let groups = json!({"1": {"name": "Living room", "type": "Room", "lights": ["1", "2"]}, "2": {"name": "Upstairs", "type": "Zone", "lights": ["2"]}, "0": {"name": "All", "type": "LightSource"}});
        let scenes = json!({
            "s1": {"name": "Relax", "type": "GroupScene", "group": "1", "lights": ["1", "2"]},
            "s2": {"name": "Bright", "type": "GroupScene", "group": "2"},
            "s3": {"name": "Old", "type": "LightScene", "lights": ["1"]},
            "s4": {"name": "Tmp", "type": "GroupScene", "group": "1", "recycle": true},
            "s5": {"name": "Ghost", "type": "GroupScene", "group": "7"}
        });
        let s = parse_scenes(&groups, &scenes);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].name.as_str(), s[0].group_name.as_str(), s[0].group_type, s[0].lights.clone()), ("Relax", "Living room", "room", vec!["1".to_owned(), "2".to_owned()]));
        assert_eq!((s[1].id.as_str(), s[1].group_type, s[1].lights.clone()), ("s2", "zone", vec!["2".to_owned()]));
    }

    // ---------------- fake bridge ----------------

    mod fake {
        use axum::extract::State;
        use axum::http::{Method, Uri};
        use axum::Router;
        use parking_lot::Mutex;
        use serde_json::{json, Value};
        use std::sync::Arc;

        pub type Log = Arc<Mutex<Vec<(String, String, Value)>>>;

        #[derive(Clone)]
        struct S {
            log: Log,
            v2: bool,
            /// Payloads sent to open `/eventstream/clip/v2` connections.
            events: tokio::sync::broadcast::Sender<String>,
            /// Pairing attempts (`POST /api`): the first answers "link button not pressed".
            links: Arc<std::sync::atomic::AtomicU32>,
        }

        async fn handle(State(s): State<S>, method: Method, uri: Uri, body: String) -> axum::response::Response {
            use axum::response::IntoResponse;
            if s.v2 && uri.path() == "/eventstream/clip/v2" {
                let rx = s.events.subscribe();
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    let d = rx.recv().await.ok()?;
                    Some((Ok::<_, std::convert::Infallible>(format!("id: 1:0\ndata: {d}\n\n")), rx))
                });
                return ([("content-type", "text/event-stream")], axum::body::Body::from_stream(stream)).into_response();
            }
            route(s, method, uri, body).await.into_response()
        }

        async fn route(s: S, method: Method, uri: Uri, body: String) -> (axum::http::StatusCode, String) {
            let path = uri.path().to_owned();
            if method == Method::POST && path == "/api" {
                s.log.lock().push((method.to_string(), path.clone(), serde_json::from_str(&body).unwrap_or(Value::Null)));
                if s.links.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    return (axum::http::StatusCode::OK, json!([{"error": {"type": 101, "address": "", "description": "link button not pressed"}}]).to_string());
                }
                return (axum::http::StatusCode::OK, json!([{"success": {"username": "user1"}}]).to_string());
            }
            if method == Method::PUT {
                s.log.lock().push((method.to_string(), path.clone(), serde_json::from_str(&body).unwrap_or(Value::Null)));
                if path.starts_with("/clip/v2/") {
                    return (axum::http::StatusCode::OK, json!({"data": [{"rid": "x"}], "errors": []}).to_string());
                }
                return (axum::http::StatusCode::OK, json!([{"success": {}}]).to_string());
            }
            let v = match path.as_str() {
                "/api/user1/lights" => json!({
                    "1": {"name": "Strip", "type": "Extended color light", "uniqueid": "00:17:88:01:aa", "modelid": "LCX004",
                          "state": {"on": true, "bri": 200, "colormode": "xy", "xy": [0.3, 0.3], "effect": "none", "reachable": true},
                          "capabilities": {"control": {"colorgamuttype": "C", "ct": {"min": 153, "max": 500}}}},
                    "2": {"name": "Bulb", "type": "Dimmable light", "uniqueid": "00:17:88:01:bb", "state": {"on": false, "bri": 10, "reachable": true}}
                }),
                "/api/user1/groups" => json!({"1": {"name": "Living room", "type": "Room", "lights": ["1", "2"]}}),
                "/api/user1/scenes" => json!({"abc123": {"name": "Relax", "type": "GroupScene", "group": "1", "lights": ["1", "2"]}}),
                "/clip/v2/resource/light" if s.v2 => super::v2_fixture(),
                "/api/user1/config" => json!({"name": "Hue Bridge", "modelid": "BSB002", "bridgeid": "001788FFFE000001", "swversion": "1967054020", "apiversion": "1.67.0", "zigbeechannel": 25, "whitelist": {"user1": {"name": "alfred#hub"}}}),
                p if p.starts_with("/api/") && p.ends_with("/lights") => json!([{"error": {"type": 1, "address": "/lights", "description": "unauthorized user"}}]),
                _ => return (axum::http::StatusCode::NOT_FOUND, "{}".into()),
            };
            (axum::http::StatusCode::OK, v.to_string())
        }

        /// Returns (addr, request log).
        pub async fn start(v2: bool) -> (std::net::SocketAddr, Log) {
            let (addr, log, _) = start_with_events(v2).await;
            (addr, log)
        }

        /// Also returns the eventstream sender.
        pub async fn start_with_events(v2: bool) -> (std::net::SocketAddr, Log, tokio::sync::broadcast::Sender<String>) {
            let log: Log = Arc::default();
            let (events, _) = tokio::sync::broadcast::channel(16);
            let app = Router::new().fallback(handle).with_state(S { log: log.clone(), v2, events: events.clone(), links: Arc::default() });
            let addr = crate::testkit::serve(app).await;
            (addr, log, events)
        }
    }

    /// Setup flow: address, link button (first press missed), entry created
    /// with the username the bridge handed out; a second flow for the same
    /// bridge aborts.
    #[tokio::test]
    async fn setup_flow_pairs_with_the_link_button() {
        use crate::flows::{FlowManager, FlowResult, StepInput};
        let (addr, log) = fake::start(false).await;
        let (s, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let im = crate::integrations::IntegrationManager::new(hub.clone());
        let fm = FlowManager::new(im.clone(), crate::plugins::PluginManager::new(hub.clone()));
        let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };

        let v = fm.start("hue", "discovery", obj(json!({"host": addr.to_string()}))).await.unwrap();
        let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
        assert_eq!((step_id.as_str(), &schema["properties"]["host"]["default"]), ("user", &json!(addr.to_string())), "discovered host pre-filled");
        let bad = fm.step(&v.flow_id, input(json!({"host": "a/b"}))).await.unwrap();
        assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors.contains_key("host")), "{bad:?}");

        let link = fm.step(&v.flow_id, input(json!({"host": addr.to_string()}))).await.unwrap();
        assert!(matches!(&link.result, FlowResult::Form { step_id, .. } if step_id == "link"), "{link:?}");
        let missed = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
        let FlowResult::Form { step_id, errors, .. } = &missed.result else { panic!("{missed:?}") };
        assert_eq!(step_id, "link");
        assert!(errors["base"].as_str().unwrap().contains("not pressed"));

        let done = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
        assert!(matches!(&done.result, FlowResult::CreateEntry { .. }), "{done:?}");
        let entry = done.entry.unwrap();
        assert_eq!((entry.entry.domain.as_str(), entry.entry.options["username"].as_str()), ("hue", Some("user1")));
        assert_eq!(entry.entry.options["host"], json!(addr.to_string()));
        assert_eq!(log.lock().iter().filter(|(m, p, b)| m == "POST" && p == "/api" && b["devicetype"] == "alfred#hub").count(), 2);
        assert!(fm.get(&v.flow_id).await.is_err(), "finished flows are gone");

        let again = fm.start("hue", "user", Map::new()).await.unwrap();
        let dup = fm.step(&again.flow_id, input(json!({"host": addr.to_string()}))).await.unwrap();
        assert!(matches!(&dup.result, FlowResult::Abort { reason, .. } if reason == "already_configured"), "{dup:?}");
    }

    /// Reauth (the bridge forgot the key → link button again) and reconfigure
    /// (new address; a bridge that does not know the key → link button) keep
    /// the entry id and its entities.
    #[tokio::test]
    async fn reauth_and_reconfigure_keep_the_entry() {
        use crate::flows::{FlowManager, FlowResult, StepInput};
        let (addr, _log) = fake::start(false).await;
        let (s, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let im = crate::integrations::IntegrationManager::new(hub.clone());
        let fm = FlowManager::new(im.clone(), crate::plugins::PluginManager::new(hub.clone()));
        let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };
        assert_eq!(fm.capabilities("hue"), json!({"reauth": true, "reconfigure": true, "options": false}));

        // The bridge does not know this key: setup waits for the user.
        let opts = obj(json!({"host": addr.to_string(), "username": "forgotten", "_test_v2_base": format!("http://{addr}/clip/v2")}));
        assert!(im.create_entry_with_id("e1", "hue", "Hue", opts).await.is_err());
        assert_eq!(im.entry_status(&im.entry("e1").unwrap()).state, "reauth_required");

        let v = fm.start_entry("e1", "reauth", None).await.unwrap();
        assert!(matches!(&v.result, FlowResult::Form { step_id, description: Some(d), .. } if step_id == "link" && d.contains("no longer accepts")), "{v:?}");
        let missed = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
        assert!(matches!(&missed.result, FlowResult::Form { errors, .. } if errors.contains_key("base")), "{missed:?}");
        let done = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
        let st = done.entry.unwrap_or_else(|| panic!("{:?}", done.result));
        assert_eq!((st.entry.entry_id.as_str(), st.state, st.entry.title.as_str()), ("e1", "loaded", "Hue"));
        assert_eq!(st.entry.options["username"], "user1");
        assert_eq!(im.entries().len(), 1, "no second entry");
        let strip = hub.registry.entity("light.strip").expect("entities created on reload");

        // Reconfigure: unreachable → field error; a second bridge that knows the key → address updated.
        let v = fm.start_entry("e1", "reconfigure", None).await.unwrap();
        let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
        assert_eq!((step_id.as_str(), &schema["properties"]["host"]["default"]), ("reconfigure", &json!(addr.to_string())));
        let bad = fm.step(&v.flow_id, input(json!({"host": "127.0.0.1:1"}))).await.unwrap();
        assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors["host"].as_str().unwrap().contains("no Hue bridge")), "{bad:?}");
        let (addr2, _log2) = fake::start(false).await;
        let moved = fm.step(&v.flow_id, input(json!({"host": addr2.to_string()}))).await.unwrap();
        let st = moved.entry.unwrap_or_else(|| panic!("{:?}", moved.result));
        assert_eq!((st.entry.entry_id.as_str(), st.state), ("e1", "loaded"));
        assert_eq!((st.entry.options["host"].as_str(), st.entry.options["username"].as_str()), (Some(addr2.to_string().as_str()), Some("user1")));
        assert_eq!(hub.registry.entity("light.strip").unwrap().unique_id, strip.unique_id, "same entity");
        assert!(fm.start_entry("e1", "options", None).await.unwrap_err().to_string().contains("no options flow"));

        // Diagnostics: bridge identity; the key never shows.
        let diag = im.diagnostics("e1").await.unwrap();
        assert_eq!(diag["data"]["bridge"]["bridgeid"], "001788FFFE000001", "{diag}");
        assert_eq!(diag["data"]["bridge"]["key_accepted"], true);
        assert_eq!(diag["entry"]["options"]["username"], crate::api::REDACTED);
        assert!(diag["entities"].as_array().unwrap().iter().any(|e| e["entity_id"] == "light.strip"));
        assert!(!diag["devices"].as_array().unwrap().is_empty());
        assert!(!diag.to_string().contains("user1\""), "{diag}");
    }

    async fn setup_hub(v2: bool) -> (Arc<Hub>, fake::Log, tempfile::TempDir) {
        let (hub, log, _, d) = setup_hub_events(v2).await;
        (hub, log, d)
    }

    async fn setup_hub_events(v2: bool) -> (Arc<Hub>, fake::Log, tokio::sync::broadcast::Sender<String>, tempfile::TempDir) {
        let (addr, log, events) = fake::start_with_events(v2).await;
        let (s, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let entry = super::super::ConfigEntry {
            entry_id: "e1".into(),
            domain: "hue".into(),
            title: "Hue".into(),
            options: obj(json!({"host": addr.to_string(), "username": "user1", "_test_v2_base": format!("http://{addr}/clip/v2")})),
            enabled: true,
        };
        let mut ctx = SetupCtx::new(hub.clone(), entry);
        Hue.setup(&mut ctx).await.unwrap();
        (hub, log, events, d)
    }

    async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<()> {
        hub.call_service(domain, service, crate::core::Target::default(), obj(data), Context::new()).await.map(|_| ())
    }

    fn last(log: &fake::Log) -> (String, Value) {
        let l = log.lock();
        let (_, p, b) = l.last().cloned().unwrap();
        (p, b)
    }

    #[tokio::test]
    async fn fake_bridge_v1_and_v2() {
        let (hub, log, _d) = setup_hub(true).await;
        let s = hub.states.get("light.strip").unwrap();
        assert_eq!(s.state, "on");
        assert_eq!(s.attributes["effect_list"], json!(["none", "colorloop", "candle", "fire", "sparkle", "sunrise", "sunset"]));
        assert_eq!(s.attributes["effect"], "none");
        assert_eq!(s.attributes["supported_features"], json!(lf::TRANSITION | lf::FLASH | lf::EFFECT));
        assert_eq!(s.attributes["gradient_points_capable"], 5);
        let bulb = hub.states.get("light.bulb").unwrap();
        assert_eq!(bulb.attributes["supported_features"], json!(lf::TRANSITION | lf::FLASH));
        assert!(!bulb.attributes.contains_key("effect_list"));

        call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "colorloop"})).await.unwrap();
        assert_eq!(last(&log), ("/api/user1/lights/1/state".into(), json!({"on": true, "effect": "colorloop"})));
        assert_eq!(hub.states.get("light.strip").unwrap().attributes["effect"], "colorloop");

        call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "candle"})).await.unwrap();
        {
            let l = log.lock();
            let n = l.len();
            assert_eq!((l[n - 2].1.as_str(), &l[n - 2].2), ("/api/user1/lights/1/state", &json!({"on": true, "effect": "none"})));
        }
        assert_eq!(last(&log), ("/clip/v2/resource/light/aaaa-1".into(), json!({"effects": {"effect": "candle"}})));
        assert_eq!(hub.states.get("light.strip").unwrap().attributes["effect"], "candle");

        call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "flash": "long", "rgb_color": [0, 0, 255]})).await.unwrap();
        let (p, b) = last(&log);
        assert_eq!((p.as_str(), &b["alert"], &b["on"]), ("/api/user1/lights/1/state", &json!("lselect"), &json!(true)));
        let a = hub.states.get("light.strip").unwrap().attributes;
        assert_eq!(a["color_mode"], "xy");
        assert_eq!(a["rgb_color"][2], 255);

        let n = log.lock().len();
        let e = call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "disco"})).await.unwrap_err().to_string();
        assert!(e.contains("unknown effect 'disco'") && e.contains("candle"), "{e}");
        let e = call(&hub, "light", "turn_on", json!({"entity_id": "light.bulb", "effect": "colorloop"})).await.unwrap_err().to_string();
        assert!(e.contains("does not support effects"), "{e}");
        assert_eq!(log.lock().len(), n, "invalid effects must not hit the bridge");

        // Scenes
        let sc = hub.states.get("scene.living_room_relax").unwrap();
        assert_eq!(sc.state, "unknown");
        assert_eq!(sc.attributes["friendly_name"], "Living room Relax");
        assert_eq!(sc.attributes["hue_group"], "Living room");
        assert_eq!(sc.attributes["hue_scene_id"], "abc123");
        assert_eq!(sc.attributes["hue_type"], "room");
        let mut members: Vec<String> = serde_json::from_value(sc.attributes["entity_id"].clone()).unwrap();
        members.sort();
        assert_eq!(members, vec!["light.bulb", "light.strip"]);
        call(&hub, "scene", "turn_on", json!({"entity_id": "scene.living_room_relax", "transition": 2})).await.unwrap();
        assert_eq!(last(&log), ("/api/user1/groups/1/action".into(), json!({"scene": "abc123", "transitiontime": 20})));
        assert!(chrono::DateTime::parse_from_rfc3339(&hub.states.get("scene.living_room_relax").unwrap().state).is_ok());

        // Gradient
        call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[255, 0, 0], [0, 255, 0], [0, 0, 255]]})).await.unwrap();
        let (p, b) = last(&log);
        assert_eq!(p, "/clip/v2/resource/light/aaaa-1");
        assert_eq!(b["gradient"]["points"].as_array().unwrap().len(), 3);
        assert!(b["gradient"]["points"][0]["color"]["xy"]["x"].is_f64());
        let e = call(&hub, "hue", "set_gradient", json!({"entity_id": "light.bulb", "colors": [[1, 2, 3], [4, 5, 6]]})).await.unwrap_err().to_string();
        assert!(e.contains("not found in Hue API v2") || e.contains("not gradient capable"), "{e}");
        assert!(call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[1, 2, 3]]})).await.is_err());
    }

    /// Read-back at setup, set_gradient with a mode (body + optimistic
    /// attributes), then an eventstream update changes the attributes at once.
    #[tokio::test]
    async fn gradient_read_back_set_and_eventstream() {
        let (hub, log, events, _d) = setup_hub_events(true).await;
        let a = hub.states.get("light.strip").unwrap().attributes;
        assert_eq!(a["gradient"].as_array().unwrap().len(), 2);
        assert_eq!(a["gradient_mode"], "interpolated_palette");
        assert!(!hub.states.get("light.bulb").unwrap().attributes.contains_key("gradient"));

        call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[255, 0, 0], [255, 160, 0], [0, 0, 255]], "mode": "interpolated_palette_mirrored"})).await.unwrap();
        let (p, b) = last(&log);
        assert_eq!(p, "/clip/v2/resource/light/aaaa-1");
        assert_eq!(b["gradient"]["mode"], "interpolated_palette_mirrored");
        assert_eq!(b["gradient"]["points"].as_array().unwrap().len(), 3);
        let a = hub.states.get("light.strip").unwrap().attributes;
        assert_eq!(a["gradient_mode"], "interpolated_palette_mirrored");
        let g = a["gradient"].as_array().unwrap();
        assert_eq!(g.len(), 3);
        assert!(g[0][0].as_i64().unwrap() > 200 && g[2][2].as_i64().unwrap() > 200, "{g:?}");
        // Mode alone.
        call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "mode": "interpolated_palette"})).await.unwrap();
        assert_eq!(last(&log).1, json!({"gradient": {"mode": "interpolated_palette"}}));
        let e = call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "mode": "disco"})).await.unwrap_err().to_string();
        assert!(e.contains("unknown gradient mode"), "{e}");

        // Eventstream: wait for the hub to connect, then push an update.
        for _ in 0..100 {
            if events.receiver_count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(events.receiver_count() > 0, "hub opened the eventstream");
        let upd = json!([{"type": "update", "id": "e1", "data": [{"id": "aaaa-1", "id_v1": "/lights/1", "type": "light",
            "gradient": {"mode": "interpolated_palette", "points": [{"color": {"xy": {"x": 0.17, "y": 0.6}}}, {"color": {"xy": {"x": 0.16, "y": 0.06}}}]}}]}]);
        events.send(upd.to_string()).unwrap();
        let mut ok = false;
        for _ in 0..100 {
            let a = hub.states.get("light.strip").unwrap().attributes;
            if a["gradient_mode"] == "interpolated_palette" && a["gradient"].as_array().is_some_and(|g| g.len() == 2) {
                assert!(a["gradient"][0][1].as_i64().unwrap() > 200 && a["gradient"][1][2].as_i64().unwrap() > 200, "{}", a["gradient"]);
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ok, "eventstream update applied");
    }

    /// A scene captures the strip's gradient (+ mode) and replays it with
    /// hue.set_gradient after light.turn_on; on a plain light the field is ignored.
    #[tokio::test]
    async fn scene_captures_and_replays_gradients() {
        let (hub, log, _d) = setup_hub(true).await;
        let eng = crate::automation::engine::Engine::new(hub.clone());
        let sc = eng.snapshot_scene("mood", "Mood", &["light.strip".into(), "light.bulb".into()]).unwrap();
        let strip = &sc.entities["light.strip"];
        assert_eq!(strip["gradient"].as_array().unwrap().len(), 2);
        assert_eq!(strip["gradient_mode"], "interpolated_palette");
        assert!(sc.entities["light.bulb"].get("gradient").is_none());

        let ents: Map<String, Value> = serde_json::from_value(json!({
            "light.strip": {"state": "on", "brightness": 128, "rgb_color": [1, 2, 3], "gradient": [[255, 0, 0], [0, 0, 255], [0, 255, 0]], "gradient_mode": "interpolated_palette_mirrored"},
            "light.bulb": {"state": "on", "brightness": 100, "gradient": [[255, 0, 0], [0, 0, 255]]}
        }))
        .unwrap();
        let n = log.lock().len();
        crate::automation::engine::apply_scene_states(&hub, &ents, Context::new()).await;
        let l: Vec<(String, Value)> = log.lock()[n..].iter().map(|(_, p, b)| (p.clone(), b.clone())).collect();
        let strip_v1 = l.iter().position(|(p, _)| p == "/api/user1/lights/1/state").expect("strip turned on");
        assert_eq!(l[strip_v1].1, json!({"on": true, "bri": 127}), "single colour dropped when a gradient follows");
        let grad = l.iter().position(|(p, _)| p == "/clip/v2/resource/light/aaaa-1").expect("gradient sent");
        assert!(grad > strip_v1, "gradient after turn_on");
        assert_eq!(l[grad].1["gradient"]["points"].as_array().unwrap().len(), 3);
        assert_eq!(l[grad].1["gradient"]["mode"], "interpolated_palette_mirrored");
        let bulb = l.iter().find(|(p, _)| p == "/api/user1/lights/2/state").expect("bulb turned on");
        assert_eq!(bulb.1["on"], true);
        assert_eq!(l.iter().filter(|(p, _)| p.starts_with("/clip/v2/")).count(), 1, "no gradient for the plain bulb");
    }

    #[tokio::test]
    async fn fake_bridge_v1_only() {
        let (hub, log, _d) = setup_hub(false).await;
        let a = hub.states.get("light.strip").unwrap().attributes;
        assert_eq!(a["effect_list"], json!(["none", "colorloop"]));
        assert!(!a.contains_key("gradient_points_capable"));
        let e = call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "candle"})).await.unwrap_err().to_string();
        assert!(e.contains("valid effects: none, colorloop"), "{e}");
        let e = call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[1, 2, 3], [4, 5, 6]]})).await.unwrap_err().to_string();
        assert!(e.contains("API v2"), "{e}");
        call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "none", "transition": 0.5})).await.unwrap();
        assert_eq!(last(&log), ("/api/user1/lights/1/state".into(), json!({"on": true, "effect": "none", "transitiontime": 5})));
    }
}
