//! `cover` entities: attributes, features, incoming state and commands.

use super::*;

impl Disc {
    pub(super) fn cover_static_attrs(&self, a: &mut Attributes) {
        a.insert("supported_features".into(), json!(self.supported_features()));
    }

    pub(super) fn cover_features(&self) -> u64 {
        let mut f = 0;
        use features::cover as c;
        if self.has("command_topic") {
            if self.payload_enabled("payload_open") {
                f |= c::OPEN;
            }
            if self.payload_enabled("payload_close") {
                f |= c::CLOSE;
            }
            if self.payload_enabled("payload_stop") {
                f |= c::STOP;
            }
        }
        if self.has("set_position_topic") {
            f |= c::SET_POSITION;
        }
        if self.has("tilt_command_topic") {
            f |= c::OPEN_TILT | c::CLOSE_TILT | c::SET_TILT_POSITION;
            // stop_cover_tilt publishes payload_stop on command_topic.
            if self.has("command_topic") && self.payload_enabled("payload_stop") {
                f |= c::STOP_TILT;
            }
        }
        f
    }

    /// Raw (closed, opened) tilt range of a cover: `tilt_min`..`tilt_max`.
    pub(super) fn tilt_range(&self) -> (f64, f64) {
        (self.f("tilt_min").unwrap_or(0.0), self.f("tilt_max").unwrap_or(100.0))
    }

    pub(super) fn apply_cover(&self, key: &str, value: &str, rt: &mut Rt) -> Result<()> {
        let v = value.trim();
        let num = || v.parse::<f64>().ok();
        match (self.component.as_str(), key) {
            ("cover", "state_topic") => {
                let st = [
                    ("state_open", "open"),
                    ("state_closed", "closed"),
                    ("state_opening", "opening"),
                    ("state_closing", "closing"),
                    ("state_stopped", "stopped"),
                ]
                .iter()
                .find(|(k, d)| v == self.s_or(k, d))
                .map(|(_, s)| *s)
                .or_else(|| {
                    // Some devices report the command payloads as state.
                    if v == self.s_or("payload_open", "OPEN") {
                        Some("open")
                    } else if v == self.s_or("payload_close", "CLOSE") {
                        Some("closed")
                    } else {
                        None
                    }
                })
                .ok_or_else(|| anyhow!("cover state '{v}' not recognised"))?;
                rt.state = Some(match st {
                    // "stopped": open unless fully closed.
                    "stopped" => {
                        if rt.attrs.get("current_position").and_then(Value::as_i64) == Some(0) {
                            "closed".into()
                        } else {
                            "open".into()
                        }
                    }
                    s => s.to_owned(),
                });
            }
            ("cover", "position_topic") => {
                let p = num().ok_or_else(|| anyhow!("position '{v}' not numeric"))?;
                let (open, closed) = (self.f("position_open").unwrap_or(100.0), self.f("position_closed").unwrap_or(0.0));
                let span = open - closed;
                let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((p - closed) / span * 100.0).clamp(0.0, 100.0) };
                rt.attrs.insert("current_position".into(), json!(pct.round() as i64));
                if self.s("state_topic").is_none() {
                    rt.state = Some(if pct > 0.0 { "open" } else { "closed" }.into());
                }
            }
            ("cover", "tilt_status_topic") => {
                let p = num().ok_or_else(|| anyhow!("tilt '{v}' not numeric"))?;
                let (lo, hi) = self.tilt_range();
                let span = hi - lo;
                let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((p - lo) / span * 100.0).clamp(0.0, 100.0) };
                rt.attrs.insert("current_tilt_position".into(), json!(pct.round() as i64));
            }
            _ => bail!("{}: unhandled topic key {key}", self.component),
        }
        Ok(())
    }

    pub(super) fn cover_commands(&self, c: &mut Call) -> Result<Then> {
        let (hub, service, data) = (c.hub, c.service, c.data);
        let num = |k: &str| arg_num(data, k);
        let cmd_topic = self.s("command_topic");
        let need = |t: &Option<String>| self.need(t);
        let topic = |k: &str| self.topic(k);
        let out = &mut c.out;
        let new = &mut c.new;
        match (self.component.as_str(), service) {
            ("cover", "open_cover" | "close_cover" | "stop_cover") => {
                let (k, d, st) = match service {
                    "open_cover" => ("payload_open", "OPEN", Some("open")),
                    "close_cover" => ("payload_close", "CLOSE", Some("closed")),
                    _ => ("payload_stop", "STOP", None),
                };
                out.push((need(&cmd_topic)?, self.s_or(k, d)));
                if let Some(s) = st {
                    new.state = Some(s.into());
                    new.attrs.insert("current_position".into(), json!(if s == "open" { 100 } else { 0 }));
                }
            }
            ("cover", "set_cover_position") => {
                let p = num("position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0);
                let t = self.s("set_position_topic").ok_or_else(|| anyhow!("cover has no set_position_topic"))?;
                let (open, closed) = (self.f("position_open").unwrap_or(100.0), self.f("position_closed").unwrap_or(0.0));
                let raw = (closed + (open - closed) * p / 100.0).round() as i64;
                // HA exposes the raw position as `position` (Zigbee2MQTT uses it) and `value`.
                out.push((t, self.cmd_template_vars(hub, "set_position_template", json!(raw), &[("position", json!(raw))])?));
                new.attrs.insert("current_position".into(), json!(p.round() as i64));
                new.state = Some(if p > 0.0 { "open" } else { "closed" }.into());
            }
            ("cover", "open_cover_tilt" | "close_cover_tilt" | "set_cover_tilt_position") => {
                let (lo, hi) = self.tilt_range();
                let raw = match service {
                    "open_cover_tilt" => self.f("tilt_opened_value").unwrap_or(100.0),
                    "close_cover_tilt" => self.f("tilt_closed_value").unwrap_or(0.0),
                    _ => {
                        let p = num("tilt_position").ok_or_else(|| anyhow!("tilt_position required"))?.clamp(0.0, 100.0);
                        (lo + (hi - lo) * p / 100.0).round()
                    }
                };
                let t = topic("tilt_command_topic")?;
                let payload = match self.s("tilt_command_template") {
                    Some(tpl) => {
                        let mut vars = Map::new();
                        vars.insert("value".into(), json!(raw as i64));
                        vars.insert("tilt_position".into(), json!(raw as i64));
                        crate::template::render_from_device(hub, &tpl, &vars)?
                    }
                    None => (raw as i64).to_string(),
                };
                out.push((t, payload));
                let span = hi - lo;
                let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((raw - lo) / span * 100.0).clamp(0.0, 100.0) };
                new.attrs.insert("current_tilt_position".into(), json!(pct.round() as i64));
                c.attr_opt = self.b("tilt_optimistic").unwrap_or(!self.has("tilt_status_topic"));
            }
            ("cover", "stop_cover_tilt") => {
                out.push((need(&cmd_topic)?, self.s_or("payload_stop", "STOP")));
            }
            (c, s) => bail!("{c}.{s} not supported by MQTT entity"),
        }
        Ok(Then::Optimistic)
    }
}
