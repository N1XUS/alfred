//! `light` entities: attributes, features, incoming state and commands
//! (default and JSON schema).

use super::*;
use crate::integrations::light::color::{self, hs_to_rgb, kelvin_to_mired, rgb_to_hs, rgb_to_xy, xy_to_rgb};
use crate::integrations::light::LightCmd;

impl Disc {
    pub(super) fn light_static_attrs(&self, a: &mut Attributes) {
        let modes = self.color_modes();
        if self.color_temp_kelvin() {
            a.insert("min_color_temp_kelvin".into(), json!(self.f("min_kelvin").unwrap_or(2000.0).round() as i64));
            a.insert("max_color_temp_kelvin".into(), json!(self.f("max_kelvin").unwrap_or(6535.0).round() as i64));
        } else if modes.iter().any(|m| m == "color_temp") {
            let (minm, maxm) = (self.f("min_mireds").unwrap_or(153.0).max(1.0), self.f("max_mireds").unwrap_or(500.0).max(1.0));
            a.insert("min_color_temp_kelvin".into(), json!(color::mired_to_kelvin(maxm).round() as i64));
            a.insert("max_color_temp_kelvin".into(), json!(color::mired_to_kelvin(minm).round() as i64));
        }
        if let [only] = modes.as_slice() {
            // Single-mode lights have a fixed color mode (HA does the same).
            a.insert("color_mode".into(), json!(only));
        }
        a.insert("supported_color_modes".into(), json!(modes));
        let feat = self.supported_features();
        if feat & features::light::EFFECT != 0 {
            let fx = self.list("effect_list");
            if !fx.is_empty() {
                a.insert("effect_list".into(), json!(fx));
            }
        }
        a.insert("supported_features".into(), json!(feat));
    }

    pub(super) fn light_features(&self) -> u64 {
        let mut f = 0;
        use features::light as l;
        if self.json_schema() {
            // JSON schema: `effect` defaults off, `flash` / `transition` on.
            if self.b("effect").unwrap_or(false) {
                f |= l::EFFECT;
            }
            if self.b("flash").unwrap_or(true) {
                f |= l::FLASH;
            }
            if self.b("transition").unwrap_or(true) {
                f |= l::TRANSITION;
            }
        } else if self.has("effect_command_topic") {
            f |= l::EFFECT;
        }
        f
    }

    pub(super) fn color_temp_kelvin(&self) -> bool {
        self.b("color_temp_kelvin").unwrap_or(false)
    }

    pub(super) fn brightness_scale(&self) -> f64 {
        self.f("brightness_scale").filter(|s| *s > 0.0).unwrap_or(255.0)
    }

    /// Supported color modes of a light.
    pub fn color_modes(&self) -> Vec<String> {
        let explicit = self.list("supported_color_modes");
        if !explicit.is_empty() {
            return explicit;
        }
        let mut m = vec![];
        if self.json_schema() {
            for k in ["rgb", "xy", "hs", "color_temp"] {
                if self.b(k).unwrap_or(false) {
                    m.push(k.to_owned());
                }
            }
            if m.is_empty() && self.b("brightness").unwrap_or(false) {
                m.push("brightness".into());
            }
        } else {
            for (k, mode) in [("rgb_command_topic", "rgb"), ("xy_command_topic", "xy"), ("hs_command_topic", "hs"), ("color_temp_command_topic", "color_temp")]
            {
                if self.s(k).is_some() {
                    m.push(mode.to_owned());
                }
            }
            if m.is_empty() && self.s("brightness_command_topic").is_some() {
                m.push("brightness".into());
            }
        }
        if m.is_empty() {
            m.push("onoff".into());
        }
        m
    }

    pub(super) fn mired_to_kelvin(&self, v: f64) -> f64 {
        if self.color_temp_kelvin() || v > 1000.0 {
            v
        } else if v > 0.0 {
            color::mired_to_kelvin(v)
        } else {
            0.0
        }
    }

    pub(super) fn apply_json_light(&self, payload: &str, rt: &mut Rt) -> Result<()> {
        let j: Value = serde_json::from_str(payload).map_err(|e| anyhow!("light JSON payload: {e}"))?;
        let o = j.as_object().ok_or_else(|| anyhow!("light JSON payload not an object"))?;
        if let Some(s) = o.get("state").and_then(Value::as_str) {
            rt.state = Some(match s {
                "ON" | "on" => "on".into(),
                "OFF" | "off" => "off".into(),
                _ => crate::core::STATE_UNKNOWN.into(),
            });
        }
        if let Some(b) = o.get("brightness").and_then(Value::as_f64) {
            rt.attrs.insert("brightness".into(), json!((b / self.brightness_scale() * 255.0).round().clamp(0.0, 255.0) as i64));
        }
        if let Some(m) = o.get("color_mode").and_then(Value::as_str) {
            rt.attrs.insert("color_mode".into(), json!(m));
        }
        let mode = o.get("color_mode").and_then(Value::as_str);
        if let Some(t) = o.get("color_temp").and_then(Value::as_f64) {
            if mode.is_none() || mode == Some("color_temp") {
                rt.attrs.insert("color_temp_kelvin".into(), json!(self.mired_to_kelvin(t).round() as i64));
                if mode.is_none() {
                    rt.attrs.insert("color_mode".into(), json!("color_temp"));
                }
            }
        }
        if let Some(c) = o.get("color").and_then(Value::as_object) {
            if mode != Some("color_temp") {
                let g = |k: &str| c.get(k).and_then(Value::as_f64);
                let rgb = if let (Some(r), Some(gg), Some(b)) = (g("r"), g("g"), g("b")) {
                    Some([r, gg, b].map(|x| x.round().clamp(0.0, 255.0) as i64))
                } else if let (Some(x), Some(y)) = (g("x"), g("y")) {
                    rt.attrs.insert("xy_color".into(), json!([x, y]));
                    Some(xy_to_rgb(x, y))
                } else if let (Some(h), Some(s)) = (g("h").or_else(|| g("hue")), g("s").or_else(|| g("saturation"))) {
                    rt.attrs.insert("hs_color".into(), json!([h, s]));
                    Some(hs_to_rgb(h, s))
                } else {
                    None
                };
                if let Some(rgb) = rgb {
                    rt.attrs.insert("rgb_color".into(), json!(rgb));
                    if mode.is_none() {
                        rt.attrs.insert("color_mode".into(), json!("rgb"));
                    }
                }
            }
        }
        if let Some(e) = o.get("effect").and_then(Value::as_str) {
            rt.attrs.insert("effect".into(), json!(e));
        }
        Ok(())
    }

    /// JSON-schema light `flash`: `short`/`long` → flash_time_short/long.
    pub(super) fn json_flash(&self, data: &Map<String, Value>, o: &mut Map<String, Value>) {
        if self.supported_features() & features::light::FLASH == 0 {
            return;
        }
        match data.get("flash").and_then(Value::as_str) {
            Some("short") => o.insert("flash".into(), json!(self.f("flash_time_short").unwrap_or(2.0) as i64)),
            Some("long") => o.insert("flash".into(), json!(self.f("flash_time_long").unwrap_or(10.0) as i64)),
            _ => None,
        };
    }

    pub(super) fn apply_light(&self, key: &str, value: &str, rt: &mut Rt) -> Result<()> {
        let v = value.trim();
        let num = || v.parse::<f64>().ok();
        match (self.component.as_str(), key) {
            ("light", "state_topic") if !self.json_schema() => self.apply_on_off(v, rt)?,
            ("light", "state_topic") => self.apply_json_light(v, rt)?,
            ("light", "brightness_state_topic") => {
                let b = num().ok_or_else(|| anyhow!("brightness '{v}' not numeric"))?;
                rt.attrs.insert("brightness".into(), json!((b / self.brightness_scale() * 255.0).round().clamp(0.0, 255.0) as i64));
            }
            ("light", "color_temp_state_topic") => {
                let t = num().ok_or_else(|| anyhow!("color_temp '{v}' not numeric"))?;
                rt.attrs.insert("color_temp_kelvin".into(), json!(self.mired_to_kelvin(t).round() as i64));
                rt.attrs.insert("color_mode".into(), json!("color_temp"));
            }
            ("light", "rgb_state_topic") => {
                let c: Vec<i64> = v.split(',').filter_map(|x| x.trim().parse::<f64>().ok()).map(|x| x.round().clamp(0.0, 255.0) as i64).collect();
                if c.len() != 3 {
                    bail!("rgb payload '{v}' invalid");
                }
                rt.attrs.insert("rgb_color".into(), json!(c));
                rt.attrs.insert("color_mode".into(), json!("rgb"));
            }
            ("light", "xy_state_topic") => {
                let c: Vec<f64> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if c.len() != 2 {
                    bail!("xy payload '{v}' invalid");
                }
                rt.attrs.insert("xy_color".into(), json!(c));
                rt.attrs.insert("rgb_color".into(), json!(xy_to_rgb(c[0], c[1])));
                rt.attrs.insert("color_mode".into(), json!("xy"));
            }
            ("light", "hs_state_topic") => {
                let c: Vec<f64> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if c.len() != 2 {
                    bail!("hs payload '{v}' invalid");
                }
                rt.attrs.insert("hs_color".into(), json!(c));
                rt.attrs.insert("rgb_color".into(), json!(hs_to_rgb(c[0], c[1])));
                rt.attrs.insert("color_mode".into(), json!("hs"));
            }
            ("light", "effect_state_topic") => {
                rt.attrs.insert("effect".into(), json!(v));
            }
            _ => bail!("{}: unhandled topic key {key}", self.component),
        }
        Ok(())
    }

    pub(super) fn light_commands(&self, c: &mut Call) -> Result<Then> {
        let (hub, service, data, rt) = (c.hub, c.service, c.data, c.rt);
        let num = |k: &str| arg_num(data, k);
        let cmd_topic = self.s("command_topic");
        let need = |t: &Option<String>| self.need(t);
        let out = &mut c.out;
        let new = &mut c.new;
        if let Some(e) = data.get("effect").and_then(Value::as_str) {
            let fx = self.list("effect_list");
            if self.component == "light" && service == "turn_on" && !fx.is_empty() && !fx.iter().any(|x| x == e) {
                bail!("effect '{e}' not in effect_list");
            }
        }
        match (self.component.as_str(), service) {
            ("light", "turn_off") if self.json_schema() => {
                let mut o = Map::new();
                o.insert("state".into(), json!("OFF"));
                if let Some(t) = num("transition") {
                    o.insert("transition".into(), json!(t));
                }
                self.json_flash(data, &mut o);
                out.push((need(&cmd_topic)?, Value::Object(o).to_string()));
                new.state = Some("off".into());
            }
            ("light", "turn_on") if self.json_schema() => {
                let c = LightCmd::parse(service, data, light_current(rt))?;
                let mut o = Map::new();
                o.insert("state".into(), json!("ON"));
                let modes = self.color_modes();
                if let Some(b) = if c.on { c.brightness.map(f64::from) } else { Some(0.0) } {
                    o.insert("brightness".into(), json!((b / 255.0 * self.brightness_scale()).round() as i64));
                    new.attrs.insert("brightness".into(), json!(b.round() as i64));
                }
                if let Some(k) = c.kelvin.map(f64::from) {
                    let v = if self.color_temp_kelvin() { k.round() } else { kelvin_to_mired(k).round() };
                    o.insert("color_temp".into(), json!(v as i64));
                    new.attrs.insert("color_temp_kelvin".into(), json!(k.round() as i64));
                    new.attrs.insert("color_mode".into(), json!("color_temp"));
                }
                let has = |m: &str| modes.iter().any(|x| x == m);
                let rgb = c.rgb.map(|x| x.map(i64::from));
                if let (Some(kind @ ("xy" | "hs")), Some(rgb)) = (c.color_input, rgb) {
                    let (a, b) = if kind == "xy" { c.xy.unwrap_or_default() } else { c.hs.unwrap_or_default() };
                    let color = if kind == "xy" && has("xy") {
                        json!({"x": a, "y": b})
                    } else if kind == "hs" && has("hs") {
                        json!({"h": a, "s": b})
                    } else if has("xy") {
                        let (x, y) = rgb_to_xy(rgb);
                        json!({"x": x, "y": y})
                    } else if has("hs") {
                        let (h, s) = rgb_to_hs(rgb);
                        json!({"h": h, "s": s})
                    } else {
                        json!({"r": rgb[0], "g": rgb[1], "b": rgb[2]})
                    };
                    o.insert("color".into(), color);
                    new.attrs.insert(format!("{kind}_color"), json!([a, b]));
                    new.attrs.insert("rgb_color".into(), json!(rgb));
                    new.attrs.insert("color_mode".into(), json!(kind));
                } else if let Some(rgb) = rgb {
                    let color = if modes.iter().any(|m| m == "rgb" || m == "rgbw" || m == "rgbww") {
                        json!({"r": rgb[0], "g": rgb[1], "b": rgb[2]})
                    } else if modes.iter().any(|m| m == "xy") {
                        let (x, y) = rgb_to_xy(rgb);
                        json!({"x": x, "y": y})
                    } else {
                        let (h, s) = rgb_to_hs(rgb);
                        json!({"h": h, "s": s})
                    };
                    o.insert("color".into(), color);
                    new.attrs.insert("rgb_color".into(), json!(rgb));
                    new.attrs.insert("color_mode".into(), json!("rgb"));
                }
                if let Some(t) = num("transition") {
                    o.insert("transition".into(), json!(t));
                }
                if let Some(e) = &c.effect {
                    o.insert("effect".into(), json!(e));
                    new.attrs.insert("effect".into(), json!(e));
                }
                self.json_flash(data, &mut o);
                out.push((need(&cmd_topic)?, Value::Object(o).to_string()));
                new.state = Some(if c.on { "on" } else { "off" }.into());
            }
            ("light", "turn_off") => {
                out.push((need(&cmd_topic)?, self.s_or("payload_off", "OFF")));
                new.state = Some("off".into());
            }
            ("light", "turn_on") => {
                let c = LightCmd::parse(service, data, light_current(rt))?;
                let mut extra: Vec<(String, String)> = vec![];
                let mut sent_brightness = false;
                if let Some(b) = if c.on { c.brightness.map(f64::from) } else { Some(0.0) } {
                    if let Some(t) = self.s("brightness_command_topic") {
                        let v = (b / 255.0 * self.brightness_scale()).round() as i64;
                        extra.push((t, self.cmd_template(hub, "brightness_command_template", json!(v))?));
                        sent_brightness = true;
                    }
                    new.attrs.insert("brightness".into(), json!(b.round() as i64));
                }
                if let (Some(k), Some(t)) = (c.kelvin.map(f64::from), self.s("color_temp_command_topic")) {
                    let v = if self.color_temp_kelvin() { k.round() } else { kelvin_to_mired(k).round() } as i64;
                    extra.push((t, self.cmd_template(hub, "color_temp_command_template", json!(v))?));
                    new.attrs.insert("color_temp_kelvin".into(), json!(k.round() as i64));
                    new.attrs.insert("color_mode".into(), json!("color_temp"));
                }
                if let Some(rgb) = c.rgb.map(|x| x.map(i64::from)) {
                    if let Some(t) = self.s("rgb_command_topic") {
                        let p = match self.s("rgb_command_template") {
                            Some(tpl) => {
                                let mut vars = Map::new();
                                vars.insert("red".into(), json!(rgb[0]));
                                vars.insert("green".into(), json!(rgb[1]));
                                vars.insert("blue".into(), json!(rgb[2]));
                                crate::template::render_from_device(hub, &tpl, &vars)?
                            }
                            None => format!("{},{},{}", rgb[0], rgb[1], rgb[2]),
                        };
                        extra.push((t, p));
                    } else if let Some(t) = self.s("xy_command_topic") {
                        let (x, y) = c.xy.unwrap_or_else(|| rgb_to_xy(rgb));
                        extra.push((t, format!("{x},{y}")));
                    } else if let Some(t) = self.s("hs_command_topic") {
                        let (h, s) = c.hs.unwrap_or_else(|| rgb_to_hs(rgb));
                        extra.push((t, format!("{h},{s}")));
                    }
                    let kind = c.color_input.unwrap_or("rgb");
                    match (kind, c.xy, c.hs) {
                        ("xy", Some((x, y)), _) => new.attrs.insert("xy_color".into(), json!([x, y])),
                        ("hs", _, Some((h, s))) => new.attrs.insert("hs_color".into(), json!([h, s])),
                        _ => None,
                    };
                    new.attrs.insert("rgb_color".into(), json!(rgb));
                    new.attrs.insert("color_mode".into(), json!(kind));
                }
                if let (Some(e), Some(t)) = (c.effect.as_deref(), self.s("effect_command_topic")) {
                    extra.push((t, self.cmd_template(hub, "effect_command_template", json!(e))?));
                    new.attrs.insert("effect".into(), json!(e));
                }
                let on = (need(&cmd_topic)?, self.s_or("payload_on", "ON"));
                match self.s_or("on_command_type", "last").as_str() {
                    "first" => {
                        out.push(on);
                        out.extend(extra);
                    }
                    "brightness" if sent_brightness => out.extend(extra),
                    "brightness" => {
                        // No brightness given: full brightness turns it on.
                        if let Some(t) = self.s("brightness_command_topic") {
                            out.push((t, (self.brightness_scale().round() as i64).to_string()));
                        }
                        out.extend(extra);
                    }
                    _ => {
                        out.extend(extra);
                        out.push(on);
                    }
                }
                new.state = Some("on".into());
            }
            (c, s) => bail!("{c}.{s} not supported by MQTT entity"),
        }
        Ok(Then::Optimistic)
    }
}

/// Current brightness (0-255) of a light that is on, for `brightness_step*`.
fn light_current(rt: &Rt) -> Option<u8> {
    rt.attrs.get("brightness").and_then(Value::as_f64).filter(|_| rt.state.as_deref() == Some("on")).map(|b| b.round().clamp(0.0, 255.0) as u8)
}
