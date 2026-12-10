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
//!   effects (sunrise/sunset), gradient capability and dynamics speed. v2
//!   lights are matched to v1 lights through their `id_v1`. If v2 is not
//!   reachable everything keeps working on v1 alone.
//!
//! Light attributes follow Home Assistant: `supported_features` (TRANSITION,
//! FLASH, EFFECT), `effect_list`, `effect`, plus `gradient_points_capable` and
//! `dynamics_speed` from v2. Service `hue.set_gradient` sets gradient colours.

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
    pub dynamics_speed: Option<f64>,
}

impl V2Light {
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
        let gradient_points = l["gradient"]["points_capable"].as_u64().filter(|n| *n > 0);
        let dynamics_speed = l["dynamics"]["speed"].as_f64();
        out.insert(lid.to_owned(), V2Light { id: id.to_owned(), effects, timed_effects, effect, gradient_points, dynamics_speed });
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
        if let Some(n) = v.gradient_points {
            a.insert("gradient_points_capable".into(), json!(n));
        }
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

/// v2 body for a gradient from `[[r,g,b], ...]` (2..=`capable` colours).
pub fn gradient_body(colors: &Value, capable: u64) -> Result<Value> {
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
        let (x, y) = rgb_to_xy([rgb[0], rgb[1], rgb[2]]);
        points.push(json!({"color": {"xy": {"x": x, "y": y}}}));
    }
    Ok(json!({"gradient": {"points": points}}))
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

    async fn gradient_service(&self, call: ServiceCall) -> Result<Value> {
        let colors = call.data.get("colors").ok_or_else(|| anyhow!("colors is required"))?;
        for id in &call.entity_ids {
            let Some(lid) = self.0.lights.lock().get(id).cloned() else { bail!("{id} is not a Hue light") };
            if self.0.v2.lock().is_none() {
                bail!("gradients need the Hue API v2, which is not available on this bridge");
            }
            let v = self.0.v2_light(&lid).ok_or_else(|| anyhow!("{id}: light not found in Hue API v2"))?;
            let cap = v.gradient_points.ok_or_else(|| anyhow!("{id} is not gradient capable"))?;
            let body = gradient_body(colors, cap)?;
            self.0.put_v2(&v.id, &body).await?;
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
            "hue" if call.service == "set_gradient" => self.gradient_service(call).await,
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
        let c = ServiceCall { domain: "hue".into(), service: "set_gradient".into(), entity_ids: vec![id.clone()], data: call.data.clone(), context: call.context.clone() };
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
        .with_description("Press the round link button on top of the Hue bridge, then press Add within 30 seconds.")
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
                Ok(link_form().with_description(format!("The bridge at {host} no longer accepts Alfred's key. Press its round link button, then press Add within 30 seconds.")))
            }
            "reconfigure" => {
                let Some(input) = input else {
                    let cur = ctx.entry.as_ref().map(|e| e.options.clone()).unwrap_or_default();
                    return Ok(FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &cur)).last_step().with_description("New address of the Hue bridge (its lights, rooms and automations stay as they are)."));
                };
                let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                let form = |msg: String| FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &input)).last_step().with_error("host", msg);
                if host.is_empty() || host.contains('/') || host.contains(' ') {
                    return Ok(form("Enter the bridge's IP address or host name".into()));
                }
                if ctx.configured("host", &host) {
                    return Ok(form(format!("Another Hue entry uses {host} already")));
                }
                let user = ctx.entry_str("username").unwrap_or_default();
                match key_accepted(&host, &user).await {
                    Ok(true) => Ok(link_done(ctx, host, None)),
                    // A different (replacement) bridge: pair with it.
                    Ok(false) => {
                        ctx.context.insert("host".into(), json!(host));
                        Ok(link_form().with_description(format!("The bridge at {host} does not know Alfred yet. Press its round link button, then press Add within 30 seconds.")))
                    }
                    Err(e) => Ok(form(format!("{e:#}"))),
                }
            }
            "user" => {
                let Some(input) = input else {
                    return Ok(FlowResult::form("user", schema_with_defaults(&host_schema, &ctx.discovery)).with_description("Address of the Hue bridge on your network. Next you press its link button."));
                };
                let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                if host.is_empty() || host.contains('/') || host.contains(' ') {
                    return Ok(FlowResult::form("user", schema_with_defaults(&host_schema, &input)).with_error("host", "Enter the bridge's IP address or host name"));
                }
                if ctx.configured("host", &host) {
                    return Ok(FlowResult::abort("already_configured").with_description(format!("The bridge at {host} is already set up.")));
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
                    Err(LinkError::NotPressed) => Ok(link_form().with_error("base", "The link button was not pressed. Press it, then Submit within 30 seconds.")),
                    Err(LinkError::Other(e)) => Ok(link_form().with_error("base", format!("Cannot pair with the bridge at {host}: {e}"))),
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

        ctx.add_service(
            "hue",
            "set_gradient",
            "Set gradient",
            "Set the colours of a Hue gradient light (needs Hue API v2)",
            json!({
                "entity_id": { "description": "Gradient-capable Hue light(s)", "example": "light.gradient_strip", "required": true },
                "colors": { "description": "2..gradient_points_capable colours as [r, g, b] (0-255)", "example": [[255, 0, 0], [0, 0, 255]], "required": true }
            }),
            crate::service_fn!(|hub, call| set_gradient(hub, call).await),
        );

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
             "gradient": {"points_capable": 5}, "dynamics": {"speed": 0.5, "speed_valid": true}},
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
        assert_eq!(v.dynamics_speed, Some(0.5));
        assert_eq!(m["2"], V2Light { id: "bbbb-2".into(), ..Default::default() });

        let l = json!({"name": "Strip", "type": "Extended color light", "state": {"on": true, "bri": 254, "colormode": "xy", "xy": [0.3, 0.3], "effect": "none"}});
        let mut v = v.clone();
        v.effect = Some("candle".into());
        let (_, a) = light_state(&l, Some(&v));
        assert_eq!(a["effect_list"], json!(["none", "colorloop", "candle", "fire", "sparkle", "sunrise", "sunset"]));
        assert_eq!(a["effect"], "candle");
        assert_eq!(a["gradient_points_capable"], 5);
        assert_eq!(a["dynamics_speed"], 0.5);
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

    #[test]
    fn builds_gradients() {
        let b = gradient_body(&json!([[255, 0, 0], [0, 0, 255]]), 5).unwrap();
        let pts = b["gradient"]["points"].as_array().unwrap();
        assert_eq!(pts.len(), 2);
        assert!(pts[0]["color"]["xy"]["x"].as_f64().unwrap() > 0.6);
        assert!(gradient_body(&json!([[255, 0, 0]]), 5).is_err());
        assert!(gradient_body(&json!([[1, 2, 3], [1, 2, 3], [1, 2, 3]]), 2).is_err());
        assert!(gradient_body(&json!([[256, 0, 0], [0, 0, 0]]), 5).is_err());
        assert!(gradient_body(&json!([[0, 0], [0, 0, 0]]), 5).is_err());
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
            /// Pairing attempts (`POST /api`): the first answers "link button not pressed".
            links: Arc<std::sync::atomic::AtomicU32>,
        }

        async fn handle(State(s): State<S>, method: Method, uri: Uri, body: String) -> (axum::http::StatusCode, String) {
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
            let log: Log = Arc::default();
            let app = Router::new().fallback(handle).with_state(S { log: log.clone(), v2, links: Arc::default() });
            let addr = crate::testkit::serve(app).await;
            (addr, log)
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
        let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None };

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
        let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None };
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
        let (addr, log) = fake::start(v2).await;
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
        (hub, log, d)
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
