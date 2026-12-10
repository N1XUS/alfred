//! `fan` entities: attributes, features, incoming state and commands.

use super::*;

impl Disc {
    pub(super) fn fan_static_attrs(&self, a: &mut Attributes) {
        let feat = self.supported_features();
        a.insert("percentage_step".into(), json!(100.0 / (self.speed_max() - self.speed_min() + 1.0)));
        if feat & features::fan::PRESET_MODE != 0 {
            a.insert("preset_modes".into(), json!(self.list("preset_modes")));
        }
        a.insert("supported_features".into(), json!(feat));
    }

    pub(super) fn fan_features(&self) -> u64 {
        let mut f = 0;
        use features::fan as fa;
        if self.has("command_topic") {
            f |= fa::TURN_ON | fa::TURN_OFF;
        }
        if self.has("percentage_command_topic") {
            f |= fa::SET_SPEED;
        }
        if self.has("oscillation_command_topic") {
            f |= fa::OSCILLATE;
        }
        if self.has("direction_command_topic") {
            f |= fa::DIRECTION;
        }
        if self.has("preset_mode_command_topic") && !self.list("preset_modes").is_empty() {
            f |= fa::PRESET_MODE;
        }
        f
    }

    pub(super) fn speed_min(&self) -> f64 {
        self.f("speed_range_min").unwrap_or(1.0)
    }

    pub(super) fn speed_max(&self) -> f64 {
        self.f("speed_range_max").unwrap_or(100.0).max(self.speed_min())
    }

    pub(super) fn fan_preset_cmd(&self, hub: &Arc<Hub>, mode: &str) -> Result<(String, String)> {
        let t = self.s("preset_mode_command_topic").ok_or_else(|| anyhow!("fan has no preset_mode_command_topic"))?;
        if !self.list("preset_modes").iter().any(|m| m == mode) {
            bail!("preset_mode '{mode}' not in preset_modes");
        }
        Ok((t, self.cmd_template(hub, "preset_mode_command_template", json!(mode))?))
    }

    pub(super) fn apply_fan(&self, key: &str, value: &str, rt: &mut Rt) -> Result<()> {
        let v = value.trim();
        let num = || v.parse::<f64>().ok();
        match (self.component.as_str(), key) {
            ("fan", "state_topic") => self.apply_on_off(v, rt)?,
            ("fan", "percentage_state_topic") if v == self.s_or("payload_reset_percentage", "None") || v.is_empty() => {
                rt.attrs.insert("percentage".into(), Value::Null);
            }
            ("fan", "preset_mode_state_topic") => {
                if v == self.s_or("payload_reset_preset_mode", "None") || v.is_empty() {
                    rt.attrs.insert("preset_mode".into(), Value::Null);
                } else {
                    let modes = self.list("preset_modes");
                    if !modes.iter().any(|m| m == v) {
                        bail!("fan preset mode '{v}' not in preset_modes");
                    }
                    rt.attrs.insert("preset_mode".into(), json!(v));
                }
            }
            ("fan", "oscillation_state_topic") => {
                let osc = if v == self.s_or("payload_oscillation_on", "oscillate_on") {
                    true
                } else if v == self.s_or("payload_oscillation_off", "oscillate_off") {
                    false
                } else {
                    bail!("oscillation payload '{v}' not recognised");
                };
                rt.attrs.insert("oscillating".into(), json!(osc));
            }
            ("fan", "direction_state_topic") => {
                if v != "forward" && v != "reverse" {
                    bail!("fan direction '{v}' invalid");
                }
                rt.attrs.insert("direction".into(), json!(v));
            }
            ("fan", "percentage_state_topic") => {
                let s = num().ok_or_else(|| anyhow!("percentage '{v}' not numeric"))?;
                let (lo, hi) = (self.speed_min(), self.speed_max());
                let pct = if s <= 0.0 { 0.0 } else { ((s - lo + 1.0) / (hi - lo + 1.0) * 100.0).clamp(0.0, 100.0) };
                rt.attrs.insert("percentage".into(), json!(pct.round() as i64));
            }
            _ => bail!("{}: unhandled topic key {key}", self.component),
        }
        Ok(())
    }

    pub(super) fn fan_commands(&self, c: &mut Call) -> Result<Then> {
        let (hub, service, data, rt) = (c.hub, c.service, c.data, c.rt);
        let num = |k: &str| arg_num(data, k);
        let cmd_topic = self.s("command_topic");
        let need = |t: &Option<String>| self.need(t);
        let topic = |k: &str| self.topic(k);
        let str_arg = |k: &str| str_arg(data, k);
        let out = &mut c.out;
        let new = &mut c.new;
        match (self.component.as_str(), service) {
            ("fan", "turn_on" | "set_percentage") => {
                let pct = num("percentage");
                if service == "turn_on" || pct.is_some_and(|p| p > 0.0) {
                    if let Some(t) = &cmd_topic {
                        if service == "turn_on" || rt.state.as_deref() != Some("on") {
                            out.push((t.clone(), self.s_or("payload_on", "ON")));
                        }
                    }
                    new.state = Some("on".into());
                }
                if let Some(p) = pct {
                    if p <= 0.0 && service == "set_percentage" {
                        out.push((need(&cmd_topic)?, self.s_or("payload_off", "OFF")));
                        new.state = Some("off".into());
                    } else if let Some(t) = self.s("percentage_command_topic") {
                        let (lo, hi) = (self.speed_min(), self.speed_max());
                        let speed = (p.clamp(0.0, 100.0) / 100.0 * (hi - lo + 1.0) + lo - 1.0).ceil().max(lo) as i64;
                        out.push((t, self.cmd_template(hub, "percentage_command_template", json!(speed))?));
                    }
                    new.attrs.insert("percentage".into(), json!(p.round() as i64));
                }
                if let (true, Some(m)) = (service == "turn_on", data.get("preset_mode").and_then(Value::as_str)) {
                    out.push(self.fan_preset_cmd(hub, m)?);
                    new.attrs.insert("preset_mode".into(), json!(m));
                }
                if out.is_empty() {
                    bail!("fan has no command topic");
                }
            }
            ("fan", "set_preset_mode") => {
                let m = str_arg("preset_mode")?;
                out.push(self.fan_preset_cmd(hub, m)?);
                new.attrs.insert("preset_mode".into(), json!(m));
                c.attr_opt = !self.has("preset_mode_state_topic");
            }
            ("fan", "oscillate") => {
                let osc = data.get("oscillating").and_then(Value::as_bool).ok_or_else(|| anyhow!("oscillating required"))?;
                let p = if osc { self.s_or("payload_oscillation_on", "oscillate_on") } else { self.s_or("payload_oscillation_off", "oscillate_off") };
                out.push((topic("oscillation_command_topic")?, self.cmd_template(hub, "oscillation_command_template", json!(p))?));
                new.attrs.insert("oscillating".into(), json!(osc));
                c.attr_opt = !self.has("oscillation_state_topic");
            }
            ("fan", "set_direction") => {
                let d = str_arg("direction")?;
                if d != "forward" && d != "reverse" {
                    bail!("direction must be forward or reverse");
                }
                out.push((topic("direction_command_topic")?, self.cmd_template(hub, "direction_command_template", json!(d))?));
                new.attrs.insert("direction".into(), json!(d));
                c.attr_opt = !self.has("direction_state_topic");
            }
            ("fan", "turn_off") => {
                out.push((need(&cmd_topic)?, self.s_or("payload_off", "OFF")));
                new.state = Some("off".into());
            }
            (c, s) => bail!("{c}.{s} not supported by MQTT entity"),
        }
        Ok(Then::Optimistic)
    }
}
