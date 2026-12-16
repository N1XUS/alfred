//! API v2 (`https://<host>/clip/v2`): light data (effects, gradients, gamut,
//! dynamics), gradient attributes / bodies and the v2 client calls.

use super::*;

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

pub(super) fn xy_of(v: &Value) -> Option<(f64, f64)> {
    Some((v["x"].as_f64()?, v["y"].as_f64()?))
}

/// `gradient.points` → xy list (points without a colour are skipped).
pub(super) fn gradient_points(g: &Value) -> Option<Vec<(f64, f64)>> {
    Some(g["points"].as_array()?.iter().filter_map(|p| xy_of(&p["color"]["xy"])).collect())
}

pub(super) fn parse_gamut(c: &Value) -> Option<Gamut> {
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

    pub(super) fn is_timed(&self, effect: &str) -> bool {
        self.timed_effects.iter().any(|e| e == effect)
    }
    /// v2 body that stops the current effect (if any).
    pub(super) fn clear_body(&self) -> Option<Value> {
        let cur = self.effect.as_deref()?;
        Some(if self.is_timed(cur) { json!({"timed_effects": {"effect": "no_effect"}}) } else { json!({"effects": {"effect": "no_effect"}}) })
    }
}

/// Resource ids end up in URL paths: only allow plain id characters.
pub(super) fn safe_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Parse `GET /clip/v2/resource/light` into v1 light id → [`V2Light`].
pub fn parse_v2_lights(v: &Value) -> HashMap<String, V2Light> {
    let strs =
        |p: &Value| -> Vec<String> { p.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| *s != "no_effect").map(str::to_owned).collect() };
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

impl Bridge {
    pub(super) fn v2_headers(&self) -> Vec<(String, String)> {
        vec![("hue-application-key".into(), self.key.clone()), ("content-type".into(), "application/json".into())]
    }

    pub(super) async fn get_v2_lights(&self, timeout: Duration) -> Result<HashMap<String, V2Light>> {
        let url = format!("{}/resource/light", self.v2_base);
        let (status, body) = super::super::rest::request("GET", &url, &self.v2_headers(), None, false, Some(timeout)).await?;
        if status != 200 {
            bail!("HTTP {status}");
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| anyhow!("invalid JSON: {e}"))?;
        if !v["data"].is_array() {
            bail!("unexpected response");
        }
        Ok(parse_v2_lights(&v))
    }

    pub(super) async fn put_v2(&self, rid: &str, body: &Value) -> Result<()> {
        let url = format!("{}/resource/light/{rid}", self.v2_base);
        let (status, resp) = super::super::rest::request("PUT", &url, &self.v2_headers(), Some(body.to_string()), false, Some(TIMEOUT)).await?;
        let v: Value = serde_json::from_str(&resp).unwrap_or(Value::Null);
        if let Some(e) = v["errors"].as_array().and_then(|a| a.first()) {
            bail!("Hue bridge (v2): {}", e["description"].as_str().unwrap_or("error"));
        }
        if !(200..300).contains(&status) {
            bail!("Hue bridge (v2) HTTP {status}");
        }
        Ok(())
    }

    pub(super) fn v2_light(&self, lid: &str) -> Option<V2Light> {
        self.v2.lock().as_ref()?.get(lid).cloned()
    }
}
