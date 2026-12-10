//! `climate` entities: attributes, features, incoming state and commands.

use super::*;

impl Disc {
    pub(super) fn climate_static_attrs(&self, a: &mut Attributes) {
        let modes = self.list("modes");
        let modes = if modes.is_empty() { ["auto", "off", "cool", "heat", "dry", "fan_only"].map(str::to_owned).to_vec() } else { modes };
        a.insert("hvac_modes".into(), json!(modes));
        let unit = self.s("temperature_unit").unwrap_or_else(|| "C".into());
        let celsius = !unit.to_uppercase().contains('F');
        a.insert("min_temp".into(), json!(self.f("min_temp").unwrap_or(if celsius { 7.0 } else { 45.0 })));
        a.insert("max_temp".into(), json!(self.f("max_temp").unwrap_or(if celsius { 35.0 } else { 95.0 })));
        a.insert("target_temp_step".into(), json!(self.f("temp_step").or_else(|| self.f("precision")).unwrap_or(if celsius { 0.5 } else { 1.0 })));
        a.insert("unit_of_measurement".into(), json!(if celsius { "°C" } else { "°F" }));
        let feat = self.supported_features();
        use features::climate as cf;
        if feat & cf::TARGET_TEMPERATURE_RANGE != 0 {
            // Placeholders until the device reports (HA shows null too).
            a.insert("target_temp_low".into(), Value::Null);
            a.insert("target_temp_high".into(), Value::Null);
        }
        if feat & cf::FAN_MODE != 0 {
            a.insert("fan_modes".into(), json!(self.list_or("fan_modes", &["auto", "low", "medium", "high"])));
        }
        if feat & cf::SWING_MODE != 0 {
            a.insert("swing_modes".into(), json!(self.list_or("swing_modes", &["on", "off"])));
        }
        if feat & cf::SWING_HORIZONTAL_MODE != 0 {
            a.insert("swing_horizontal_modes".into(), json!(self.list_or("swing_horizontal_modes", &["on", "off"])));
        }
        if feat & cf::PRESET_MODE != 0 {
            a.insert("preset_modes".into(), json!(self.list("preset_modes")));
        }
        if feat & cf::TARGET_HUMIDITY != 0 {
            a.insert("min_humidity".into(), json!(self.f("min_humidity").unwrap_or(30.0)));
            a.insert("max_humidity".into(), json!(self.f("max_humidity").unwrap_or(99.0)));
        }
        a.insert("supported_features".into(), json!(feat));
    }

    pub(super) fn climate_features(&self) -> u64 {
        let mut f = 0;
        use features::climate as c;
        let any = |keys: &[&str]| keys.iter().any(|k| self.has(k));
        if any(&["temperature_command_topic", "temperature_state_topic"]) {
            f |= c::TARGET_TEMPERATURE;
        }
        if any(&["temperature_low_command_topic", "temperature_low_state_topic", "temperature_high_command_topic", "temperature_high_state_topic"]) {
            f |= c::TARGET_TEMPERATURE_RANGE;
        }
        if any(&["target_humidity_command_topic", "target_humidity_state_topic"]) {
            f |= c::TARGET_HUMIDITY;
        }
        if any(&["fan_mode_command_topic", "fan_mode_state_topic"]) {
            f |= c::FAN_MODE;
        }
        if any(&["swing_mode_command_topic", "swing_mode_state_topic"]) {
            f |= c::SWING_MODE;
        }
        if any(&["swing_horizontal_mode_command_topic", "swing_horizontal_mode_state_topic"]) {
            f |= c::SWING_HORIZONTAL_MODE;
        }
        if self.has("preset_mode_command_topic") && !self.list("preset_modes").is_empty() {
            f |= c::PRESET_MODE;
        }
        if any(&["mode_command_topic", "power_command_topic"]) {
            f |= c::TURN_ON | c::TURN_OFF;
        }
        f
    }

    pub(super) fn apply_climate(&self, key: &str, value: &str, rt: &mut Rt) -> Result<()> {
        let v = value.trim();
        let num = || v.parse::<f64>().ok();
        match (self.component.as_str(), key) {
            ("climate", "mode_state_topic") => {
                if v.is_empty() {
                    bail!("empty hvac mode");
                }
                rt.state = Some(v.to_owned());
            }
            ("climate", "current_temperature_topic") => {
                rt.attrs.insert("current_temperature".into(), json!(num().ok_or_else(|| anyhow!("temperature '{v}' not numeric"))?));
            }
            ("climate", "temperature_state_topic") => {
                rt.attrs.insert("temperature".into(), json!(num().ok_or_else(|| anyhow!("temperature '{v}' not numeric"))?));
            }
            ("climate", "action_topic") => {
                rt.attrs.insert("hvac_action".into(), json!(v));
            }
            ("climate", "temperature_low_state_topic" | "temperature_high_state_topic" | "target_humidity_state_topic" | "current_humidity_topic") => {
                let attr = match key {
                    "temperature_low_state_topic" => "target_temp_low",
                    "temperature_high_state_topic" => "target_temp_high",
                    "target_humidity_state_topic" => "humidity",
                    _ => "current_humidity",
                };
                rt.attrs.insert(attr.into(), json!(num().ok_or_else(|| anyhow!("{attr} '{v}' not numeric"))?));
            }
            ("climate", "fan_mode_state_topic" | "swing_mode_state_topic") => {
                let (attr, list) = if key == "fan_mode_state_topic" {
                    ("fan_mode", self.list_or("fan_modes", &["auto", "low", "medium", "high"]))
                } else {
                    ("swing_mode", self.list_or("swing_modes", &["on", "off"]))
                };
                if !list.iter().any(|m| m == v) {
                    bail!("{attr} '{v}' not in supported modes");
                }
                rt.attrs.insert(attr.into(), json!(v));
            }
            ("climate", "preset_mode_state_topic") => {
                if v.is_empty() {
                    bail!("empty preset mode");
                }
                let p = if v == self.s_or("payload_reset_preset_mode", "None") { "none" } else { v };
                rt.attrs.insert("preset_mode".into(), json!(p));
            }
            ("climate", "swing_horizontal_mode_state_topic") => {
                let list = self.list_or("swing_horizontal_modes", &["on", "off"]);
                if !list.iter().any(|m| m == v) {
                    bail!("swing_horizontal_mode '{v}' not in supported modes");
                }
                rt.attrs.insert("swing_horizontal_mode".into(), json!(v));
            }
            _ => bail!("{}: unhandled topic key {key}", self.component),
        }
        Ok(())
    }

    pub(super) fn climate_commands(&self, c: &mut Call) -> Result<Then> {
        let (hub, service, data, rt) = (c.hub, c.service, c.data, c.rt);
        let num = |k: &str| arg_num(data, k);
        let topic = |k: &str| self.topic(k);
        let str_arg = |k: &str| str_arg(data, k);
        let out = &mut c.out;
        let new = &mut c.new;
        match (self.component.as_str(), service) {
            ("climate", "set_hvac_mode" | "turn_on" | "turn_off") => {
                let mode = match service {
                    "turn_off" => "off".to_owned(),
                    "turn_on" => {
                        let modes = self.list("modes");
                        rt.attrs
                            .get("last_hvac_mode")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| ["heat", "auto", "cool"].iter().find(|m| modes.is_empty() || modes.iter().any(|x| x == *m)).map(|s| (*s).to_owned()))
                            .unwrap_or_else(|| "heat".into())
                    }
                    _ => data.get("hvac_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("hvac_mode required"))?.to_owned(),
                };
                if service != "set_hvac_mode" {
                    if let Some(t) = self.s("power_command_topic") {
                        let p = if service == "turn_on" { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                        out.push((t, p));
                    }
                }
                if let Some(t) = self.s("mode_command_topic") {
                    out.push((t, self.cmd_template(hub, "mode_command_template", json!(mode))?));
                }
                if out.is_empty() {
                    bail!("climate has no mode_command_topic");
                }
                if let Some(cur) = rt.state.as_deref().filter(|s| *s != "off") {
                    new.attrs.insert("last_hvac_mode".into(), json!(cur));
                }
                new.state = Some(mode);
            }
            ("climate", "set_temperature") => {
                const TARGETS: [(&str, &str, &str); 3] = [
                    ("temperature", "temperature_command_topic", "temperature_state_topic"),
                    ("target_temp_low", "temperature_low_command_topic", "temperature_low_state_topic"),
                    ("target_temp_high", "temperature_high_command_topic", "temperature_high_state_topic"),
                ];
                if !TARGETS.iter().any(|(arg, _, _)| num(arg).is_some()) {
                    bail!("temperature or target_temp_low/target_temp_high required");
                }
                if let (Some(m), Some(mt)) = (data.get("hvac_mode").and_then(Value::as_str), self.s("mode_command_topic")) {
                    out.push((mt, self.cmd_template(hub, "mode_command_template", json!(m))?));
                    new.state = Some(m.to_owned());
                }
                for (arg, cmd_key, state_key) in TARGETS {
                    let Some(t) = num(arg) else { continue };
                    let tpl = cmd_key.replace("_topic", "_template");
                    out.push((topic(cmd_key)?, self.cmd_template(hub, &tpl, json!(t))?));
                    new.attrs.insert(arg.into(), json!(t));
                    c.attr_opt |= !self.has(state_key);
                }
            }
            ("climate", "set_fan_mode" | "set_swing_mode") => {
                let (arg, list) = if service == "set_fan_mode" {
                    ("fan_mode", self.list_or("fan_modes", &["auto", "low", "medium", "high"]))
                } else {
                    ("swing_mode", self.list_or("swing_modes", &["on", "off"]))
                };
                let m = str_arg(arg)?;
                if !list.iter().any(|x| x == m) {
                    bail!("{arg} '{m}' not supported");
                }
                out.push((topic(&format!("{arg}_command_topic"))?, self.cmd_template(hub, &format!("{arg}_command_template"), json!(m))?));
                new.attrs.insert(arg.into(), json!(m));
                c.attr_opt = !self.has(&format!("{arg}_state_topic"));
            }
            ("climate", "set_preset_mode") => {
                let m = str_arg("preset_mode")?;
                if m != "none" && !self.list("preset_modes").iter().any(|x| x == m) {
                    bail!("preset_mode '{m}' not supported");
                }
                out.push((topic("preset_mode_command_topic")?, self.cmd_template(hub, "preset_mode_command_template", json!(m))?));
                new.attrs.insert("preset_mode".into(), json!(m));
                c.attr_opt = !self.has("preset_mode_state_topic");
            }
            ("climate", "set_humidity") => {
                let h = num("humidity").ok_or_else(|| anyhow!("humidity required"))?;
                let (min, max) = (self.f("min_humidity").unwrap_or(30.0), self.f("max_humidity").unwrap_or(99.0));
                if h < min || h > max {
                    bail!("humidity {h} out of range [{min}, {max}]");
                }
                let jv = if h.fract() == 0.0 { json!(h as i64) } else { json!(h) };
                out.push((topic("target_humidity_command_topic")?, self.cmd_template(hub, "target_humidity_command_template", jv.clone())?));
                new.attrs.insert("humidity".into(), jv);
                c.attr_opt = !self.has("target_humidity_state_topic");
            }
            (c, s) => bail!("{c}.{s} not supported by MQTT entity"),
        }
        Ok(Then::Optimistic)
    }
}
