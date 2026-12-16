//! Every other component (switch, sensor, lock, number, select, text,
//! siren, valve, humidifier, water heater, lawn mower, vacuum, scene,
//! update, event, image, button): attributes, features, incoming state and
//! commands.

use super::*;

impl Disc {
    pub(super) fn misc_static_attrs(&self, a: &mut Attributes) {
        match self.component.as_str() {
            "number" => {
                a.insert("min".into(), json!(self.f("min").unwrap_or(1.0)));
                a.insert("max".into(), json!(self.f("max").unwrap_or(100.0)));
                a.insert("step".into(), json!(self.f("step").unwrap_or(1.0)));
                a.insert("mode".into(), json!(self.s_or("mode", "auto")));
            }
            "select" => {
                a.insert("options".into(), json!(self.list("options")));
            }
            "text" => {
                a.insert("min".into(), json!(self.f("min").unwrap_or(0.0)));
                a.insert("max".into(), json!(self.f("max").unwrap_or(255.0)));
                a.insert("mode".into(), json!(self.s_or("mode", "text")));
                a.insert("pattern".into(), json!(self.s("pattern")));
            }
            "event" => {
                a.insert("event_types".into(), json!(self.list("event_types")));
            }
            "update" => {
                a.insert("title".into(), json!(self.s("title")));
                a.insert("release_url".into(), json!(self.s("release_url")));
                a.insert("release_summary".into(), json!(self.s("release_summary")));
                a.insert("auto_update".into(), json!(false));
                a.insert("skipped_version".into(), Value::Null);
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "siren" => {
                let sf = self.supported_features();
                if sf & feat::SIREN_TONES != 0 {
                    a.insert("available_tones".into(), json!(self.list("available_tones")));
                }
                a.insert("supported_features".into(), json!(sf));
            }
            "valve" => {
                a.insert("supported_features".into(), json!(self.supported_features()));
                a.insert("reports_position".into(), json!(self.reports_position()));
            }
            "humidifier" => {
                let sf = self.supported_features();
                a.insert("supported_features".into(), json!(sf));
                a.insert("device_class".into(), json!(self.s_or("device_class", "humidifier")));
                a.insert("min_humidity".into(), json!(self.f("min_humidity").unwrap_or(0.0)));
                a.insert("max_humidity".into(), json!(self.f("max_humidity").unwrap_or(100.0)));
                if sf & features::humidifier::MODES != 0 {
                    a.insert("available_modes".into(), json!(self.list("modes")));
                }
            }
            "water_heater" => {
                let unit = self.s("temperature_unit").unwrap_or_else(|| "C".into());
                let celsius = !unit.to_uppercase().contains('F');
                a.insert("operation_list".into(), json!(self.list_or("modes", WATER_HEATER_MODES)));
                a.insert("min_temp".into(), json!(self.f("min_temp").unwrap_or(if celsius { 43.3 } else { 110.0 })));
                a.insert("max_temp".into(), json!(self.f("max_temp").unwrap_or(if celsius { 60.0 } else { 140.0 })));
                a.insert("target_temp_step".into(), json!(self.f("precision").unwrap_or(if celsius { 0.5 } else { 1.0 })));
                a.insert("unit_of_measurement".into(), json!(if celsius { "°C" } else { "°F" }));
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "lawn_mower" => {
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "vacuum" => {
                let sf = self.supported_features();
                a.insert("supported_features".into(), json!(sf));
                if sf & features::vacuum::FAN_SPEED != 0 {
                    a.insert("fan_speed_list".into(), json!(self.list("fan_speed_list")));
                }
            }
            _ => {}
        }
    }

    pub(super) fn misc_features(&self) -> u64 {
        let mut f = 0;
        match self.component.as_str() {
            "update" => {
                if self.has("command_topic") {
                    f |= feat::UPDATE_INSTALL | feat::UPDATE_PROGRESS;
                }
                if self.has("release_summary") {
                    f |= feat::UPDATE_RELEASE_NOTES;
                }
            }
            "siren" => {
                if self.has("command_topic") {
                    f |= feat::SIREN_TURN_ON | feat::SIREN_TURN_OFF;
                }
                if !self.list("available_tones").is_empty() {
                    f |= feat::SIREN_TONES;
                }
                if self.b("support_volume_set").unwrap_or(true) {
                    f |= feat::SIREN_VOLUME_SET;
                }
                if self.b("support_duration").unwrap_or(true) {
                    f |= feat::SIREN_DURATION;
                }
            }
            "vacuum" => {
                use features::vacuum as v;
                let list = self.list("supported_features");
                let names: Vec<&str> = if list.is_empty() {
                    vec!["start", "stop", "return_home", "status", "battery", "clean_spot"]
                } else {
                    list.iter().map(String::as_str).collect()
                };
                f |= v::STATE;
                for n in names {
                    f |= match n {
                        "start" => v::START,
                        "stop" => v::STOP,
                        "pause" => v::PAUSE,
                        "return_home" => v::RETURN_HOME,
                        "battery" => v::BATTERY,
                        "status" => v::STATUS,
                        "locate" => v::LOCATE,
                        "clean_spot" => v::CLEAN_SPOT,
                        "fan_speed" if self.has("set_fan_speed_topic") => v::FAN_SPEED,
                        "send_command" if self.has("send_command_topic") => v::SEND_COMMAND,
                        _ => 0,
                    };
                }
            }
            "humidifier" if self.has("mode_command_topic") && !self.list("modes").is_empty() => f |= features::humidifier::MODES,
            "water_heater" => {
                use features::water_heater as w;
                if self.has("temperature_command_topic") {
                    f |= w::TARGET_TEMPERATURE;
                }
                if self.has("mode_command_topic") {
                    f |= w::OPERATION_MODE;
                }
                if self.has("power_command_topic") {
                    f |= w::ON_OFF;
                }
            }
            "lawn_mower" => {
                use features::lawn_mower as m;
                for (k, bit) in [("start_mowing_command_topic", m::START_MOWING), ("pause_command_topic", m::PAUSE), ("dock_command_topic", m::DOCK)] {
                    if self.has(k) {
                        f |= bit;
                    }
                }
            }
            "valve" if self.has("command_topic") => {
                if self.reports_position() {
                    f |= feat::VALVE_SET_POSITION;
                }
                if self.payload_enabled("payload_open") {
                    f |= feat::VALVE_OPEN;
                }
                if self.payload_enabled("payload_close") {
                    f |= feat::VALVE_CLOSE;
                }
                if self.payload_enabled("payload_stop") && self.has("payload_stop") {
                    f |= feat::VALVE_STOP;
                }
            }
            _ => {}
        }
        f
    }

    pub(super) fn reports_position(&self) -> bool {
        self.b("reports_position").unwrap_or(false)
    }

    /// Valve raw (closed, open) position range.
    pub(super) fn valve_range(&self) -> (f64, f64) {
        (self.f("position_closed").unwrap_or(0.0), self.f("position_open").unwrap_or(100.0))
    }

    /// `update` entity: the state topic carries the installed version (plain)
    /// or a JSON object (`installed_version`, `latest_version`, `in_progress`,
    /// `update_percentage`, `title`, ...). Templates HA can render but ours
    /// can't (Zigbee2MQTT uses dict `.get`) fall back to the raw payload's
    /// `update` object, which is where Zigbee2MQTT keeps OTA state.
    pub(super) fn apply_update(&self, hub: &Arc<Hub>, key: &str, tk: Option<&str>, payload: &Payload, rt: &mut Rt) {
        let rendered = self.render(hub, tk, payload).ok();
        let raw_update = || payload.json().and_then(|j| j.get("update").and_then(Value::as_object).cloned());
        let parsed = rendered.as_deref().and_then(|r| serde_json::from_str::<Value>(r.trim()).ok()).and_then(|v| v.as_object().cloned());
        let version = |v: Option<&Value>| -> Option<Value> {
            let s = v.and_then(val_str)?;
            let s = s.trim();
            (!s.is_empty() && s != "None" && s != "null").then(|| json!(s))
        };
        match key {
            "json_attributes_topic" => {
                if let Some(o) = parsed.or_else(raw_update) {
                    rt.json_attrs = o;
                }
            }
            "latest_version_topic" => {
                let v = match &rendered {
                    Some(r) if !r.trim().is_empty() => version(Some(&json!(r.trim()))),
                    _ => raw_update().and_then(|u| version(u.get("latest_version"))),
                };
                if let Some(v) = v {
                    rt.attrs.insert("latest_version".into(), v);
                }
            }
            _ => {
                let obj = match (&parsed, &rendered) {
                    (Some(o), _) => Some(o.clone()),
                    (None, Some(r)) if !r.trim().is_empty() && !r.contains('{') => {
                        if let Some(v) = version(Some(&json!(r.trim()))) {
                            rt.attrs.insert("installed_version".into(), v);
                        }
                        None
                    }
                    _ => raw_update(),
                };
                if let Some(o) = obj {
                    if let Some(v) = version(o.get("installed_version")) {
                        rt.attrs.insert("installed_version".into(), v);
                    }
                    if let Some(v) = version(o.get("latest_version")) {
                        rt.attrs.insert("latest_version".into(), v);
                    }
                    for k in ["title", "release_summary", "release_url", "entity_picture"] {
                        if let Some(v) = o.get(k).filter(|v| !v.is_null()) {
                            rt.attrs.insert(k.into(), v.clone());
                        }
                    }
                    let in_progress = o.get("in_progress").and_then(Value::as_bool).or_else(|| o.get("state").and_then(Value::as_str).map(|s| s == "updating"));
                    if let Some(p) = in_progress {
                        rt.attrs.insert("in_progress".into(), json!(p));
                    }
                    let pct = o.get("update_percentage").or_else(|| o.get("progress")).and_then(Value::as_f64);
                    rt.attrs.insert("update_percentage".into(), if in_progress == Some(true) { json!(pct) } else { Value::Null });
                }
            }
        }
        let get = |k: &str| rt.attrs.get(k).and_then(val_str);
        rt.state = match (get("installed_version"), get("latest_version")) {
            (Some(i), Some(l)) => Some(if i != l && get("skipped_version").as_deref() != Some(l.as_str()) { "on" } else { "off" }.into()),
            (Some(_), None) => Some("off".into()),
            _ => None,
        };
    }

    /// `event` entity: the template should yield `{"event_type": ..., ...}`.
    /// Zigbee2MQTT's template needs HA-only Jinja (regex_findall,
    /// dict.from_keys), so when it doesn't render to that, fall back to the
    /// payload's `action` / `event_type`. Messages without one are ignored.
    pub(super) fn apply_event(&self, hub: &Arc<Hub>, tk: Option<&str>, payload: &Payload, rt: &mut Rt) -> Result<()> {
        let rendered = self.render(hub, tk, payload).ok();
        let mut attrs = Map::new();
        let from_template = rendered
            .as_deref()
            .and_then(|r| serde_json::from_str::<Value>(r.trim()).ok())
            .and_then(|v| v.as_object().cloned())
            .filter(|o| o.get("event_type").and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        let event_type = if let Some(o) = from_template {
            for (k, v) in o {
                attrs.insert(k, v);
            }
            attrs.get("event_type").and_then(Value::as_str).map(str::to_owned)
        } else {
            match payload.json() {
                Some(Value::Object(o)) => o.get("event_type").or_else(|| o.get("action")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
                Some(_) => None,
                None => rendered.map(|r| r.trim().to_owned()).filter(|s| !s.is_empty() && s != "None"),
            }
        };
        let Some(et) = event_type else { return Ok(()) };
        let types = self.list("event_types");
        if !types.is_empty() && !types.contains(&et) {
            bail!("event type '{et}' not in event_types");
        }
        attrs.insert("event_type".into(), json!(et));
        rt.attrs = attrs;
        rt.state = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        Ok(())
    }

    /// `image_topic` payload: raw bytes, or base64 with `image_encoding: b64`.
    /// Returns `(content_type, bytes)`.
    pub fn image_payload(&self, payload: &[u8]) -> Result<(String, Vec<u8>)> {
        use base64::Engine;
        let bytes = if self.s("image_encoding").as_deref() == Some("b64") {
            let text = std::str::from_utf8(payload).map_err(|_| anyhow!("b64 image payload is not text"))?;
            base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|e| anyhow!("b64 image payload: {e}"))?
        } else {
            payload.to_vec()
        };
        if bytes.is_empty() {
            bail!("empty image payload");
        }
        Ok((self.s_or("content_type", "image/jpeg"), bytes))
    }

    /// `valve` state: a state word, a position (`reports_position`) or a
    /// JSON object `{"state": ..., "position": ...}`.
    pub(super) fn apply_valve(&self, v: &str, rt: &mut Rt) -> Result<()> {
        let (state, pos) = match serde_json::from_str::<Value>(v) {
            Ok(Value::Object(o)) => (o.get("state").and_then(val_str), o.get("position").and_then(Value::as_f64)),
            Ok(Value::Number(n)) if self.reports_position() => (None, n.as_f64()),
            _ => (Some(v.to_owned()), None),
        };
        if let Some(p) = pos {
            let (closed, open) = self.valve_range();
            let span = open - closed;
            let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((p - closed) / span * 100.0).clamp(0.0, 100.0) };
            rt.attrs.insert("current_position".into(), json!(pct.round() as i64));
            rt.state = Some(if pct > 0.0 { "open" } else { "closed" }.into());
        }
        if let Some(st) = state.filter(|s| !s.is_empty() && s != "None") {
            let mapped = [
                ("state_open", "open", "open"),
                ("state_opening", "opening", "opening"),
                ("state_closed", "closed", "closed"),
                ("state_closing", "closing", "closing"),
            ]
            .iter()
            .find(|(k, d, _)| st == self.s_or(k, d))
            .map(|(_, _, s)| *s)
            .ok_or_else(|| anyhow!("valve state '{st}' not recognised"))?;
            rt.state = Some(mapped.into());
        } else if pos.is_none() {
            rt.state = Some(crate::core::STATE_UNKNOWN.into());
        }
        Ok(())
    }

    pub(super) fn apply_misc(&self, key: &str, value: &str, rt: &mut Rt) -> Result<()> {
        let v = value.trim();
        let num = || v.parse::<f64>().ok();
        match (self.component.as_str(), key) {
            // Empty template output (e.g. a key missing from a partial JSON
            // message) is ignored, like HA does; "None" resets to unknown.
            ("sensor" | "binary_sensor", "state_topic") if v.is_empty() => {}
            ("sensor", "state_topic") => {
                rt.state = Some(if v == "None" { crate::core::STATE_UNKNOWN.to_owned() } else { value.to_owned() });
            }
            ("binary_sensor", "state_topic") => {
                if payload_matches(v, &self.s_or("payload_on", "ON")) {
                    rt.state = Some("on".into());
                } else if payload_matches(v, &self.s_or("payload_off", "OFF")) {
                    rt.state = Some("off".into());
                } else if v == "None" {
                    rt.state = Some(crate::core::STATE_UNKNOWN.into());
                } else {
                    bail!("binary_sensor payload '{v}' matches neither payload_on nor payload_off");
                }
            }
            ("switch" | "siren" | "humidifier", "state_topic") => self.apply_on_off(v, rt)?,
            ("lock", "state_topic") => {
                let st = [
                    ("state_locked", "LOCKED", "locked"),
                    ("state_unlocked", "UNLOCKED", "unlocked"),
                    ("state_locking", "LOCKING", "locking"),
                    ("state_unlocking", "UNLOCKING", "unlocking"),
                    ("state_jammed", "JAMMED", "jammed"),
                ]
                .iter()
                .find(|(k, d, _)| v == self.s_or(k, d))
                .map(|(_, _, s)| *s)
                .ok_or_else(|| anyhow!("lock state '{v}' not recognised"))?;
                rt.state = Some(st.into());
            }
            ("number", "state_topic") => {
                let n = num().ok_or_else(|| anyhow!("number '{v}' not numeric"))?;
                rt.state = Some(crate::integrations::demo::fmt_num(n));
            }
            ("select", "state_topic") => {
                let opts = self.list("options");
                if !opts.is_empty() && !opts.iter().any(|o| o == v) {
                    bail!("select option '{v}' not in options");
                }
                rt.state = Some(v.to_owned());
            }
            ("text", "state_topic") => {
                let max = self.f("max").unwrap_or(255.0);
                if value.chars().count() as f64 > max {
                    bail!("text value longer than max {max}");
                }
                rt.state = Some(value.to_owned());
            }
            ("valve", "state_topic") => self.apply_valve(v, rt)?,
            ("humidifier", "target_humidity_state_topic" | "current_humidity_topic") => {
                let attr = if key == "current_humidity_topic" { "current_humidity" } else { "humidity" };
                if v.is_empty() || v == "None" {
                    rt.attrs.insert(attr.into(), Value::Null);
                } else {
                    rt.attrs.insert(attr.into(), json!(num().ok_or_else(|| anyhow!("{attr} '{v}' not numeric"))?));
                }
            }
            ("humidifier", "mode_state_topic") => {
                let modes = self.list("modes");
                if v == "None" || v.is_empty() {
                    rt.attrs.insert("mode".into(), Value::Null);
                } else if !modes.iter().any(|m| m == v) {
                    bail!("humidifier mode '{v}' not in modes");
                } else {
                    rt.attrs.insert("mode".into(), json!(v));
                }
            }
            ("humidifier", "action_topic") => {
                if !matches!(v, "off" | "humidifying" | "drying" | "idle") {
                    bail!("humidifier action '{v}' not recognised");
                }
                rt.attrs.insert("action".into(), json!(v));
            }
            ("water_heater", "mode_state_topic") => {
                if !self.list_or("modes", WATER_HEATER_MODES).iter().any(|m| m == v) {
                    bail!("water_heater mode '{v}' not in modes");
                }
                rt.state = Some(v.to_owned());
                rt.attrs.insert("operation_mode".into(), json!(v));
            }
            ("water_heater", "temperature_state_topic" | "current_temperature_topic") => {
                let attr = if key == "current_temperature_topic" { "current_temperature" } else { "temperature" };
                rt.attrs.insert(attr.into(), json!(num().ok_or_else(|| anyhow!("{attr} '{v}' not numeric"))?));
            }
            ("lawn_mower", "activity_state_topic") => {
                if v.is_empty() || v == "None" {
                    rt.state = Some(crate::core::STATE_UNKNOWN.into());
                } else if !LAWN_MOWER_STATES.contains(&v) {
                    bail!("lawn_mower activity '{v}' not recognised");
                } else {
                    rt.state = Some(v.to_owned());
                }
            }
            ("image", "url_topic") => {
                if v.is_empty() {
                    bail!("empty image url");
                }
                rt.attrs.insert("url".into(), json!(v));
                rt.state = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            }
            ("vacuum", "state_topic") => {
                let j: Value = serde_json::from_str(value).map_err(|e| anyhow!("vacuum state JSON: {e}"))?;
                let o = j.as_object().ok_or_else(|| anyhow!("vacuum state is not a JSON object"))?;
                if let Some(s) = o.get("state").and_then(Value::as_str) {
                    if !VACUUM_STATES.contains(&s) {
                        bail!("vacuum state '{s}' not recognised");
                    }
                    rt.state = Some(s.to_owned());
                }
                if let Some(b) = o.get("battery_level").and_then(Value::as_f64) {
                    rt.attrs.insert("battery_level".into(), json!(b.round() as i64));
                }
                if let Some(f) = o.get("fan_speed") {
                    rt.attrs.insert("fan_speed".into(), f.clone());
                }
            }
            _ => bail!("{}: unhandled topic key {key}", self.component),
        }
        Ok(())
    }

    pub(super) fn misc_commands(&self, c: &mut Call) -> Result<Then> {
        let (hub, service, data, rt) = (c.hub, c.service, c.data, c.rt);
        let num = |k: &str| arg_num(data, k);
        let cmd_topic = self.s("command_topic");
        let need = |t: &Option<String>| self.need(t);
        let topic = |k: &str| self.topic(k);
        let str_arg = |k: &str| str_arg(data, k);
        let out = &mut c.out;
        let new = &mut c.new;
        match (self.component.as_str(), service) {
            ("switch", "turn_on" | "turn_off") => {
                let on = service == "turn_on";
                let p = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                out.push((need(&cmd_topic)?, p));
                new.state = Some(if on { "on" } else { "off" }.into());
            }
            ("lock", "lock" | "unlock") => {
                let lock = service == "lock";
                let p = if lock { self.s_or("payload_lock", "LOCK") } else { self.s_or("payload_unlock", "UNLOCK") };
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(p))?));
                new.state = Some(if lock { "locked" } else { "unlocked" }.into());
            }
            ("button", "press") => {
                let p = self.s_or("payload_press", "PRESS");
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(p))?));
                new.state = Some(chrono::Utc::now().to_rfc3339());
            }
            ("number", "set_value") => {
                let v = num("value").ok_or_else(|| anyhow!("value required"))?;
                let (min, max) = (self.f("min").unwrap_or(1.0), self.f("max").unwrap_or(100.0));
                if v < min || v > max {
                    bail!("value {v} out of range [{min}, {max}]");
                }
                let jv = if v.fract() == 0.0 { json!(v as i64) } else { json!(v) };
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", jv)?));
                new.state = Some(crate::integrations::demo::fmt_num(v));
            }
            ("select", "select_option") => {
                let o = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
                let opts = self.list("options");
                if !opts.is_empty() && !opts.iter().any(|x| x == o) {
                    bail!("invalid option '{o}'");
                }
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(o))?));
                new.state = Some(o.to_owned());
            }
            ("text", "set_value") => {
                let v = data.get("value").and_then(val_str).ok_or_else(|| anyhow!("value required"))?;
                let len = v.chars().count() as f64;
                let (min, max) = (self.f("min").unwrap_or(0.0), self.f("max").unwrap_or(255.0));
                if len < min || len > max {
                    bail!("value must be {min}–{max} characters");
                }
                if let Some(p) = self.s("pattern") {
                    let re = regex::Regex::new(&format!("^(?:{p})$")).map_err(|e| anyhow!("invalid pattern: {e}"))?;
                    if !re.is_match(&v) {
                        bail!("value does not match the pattern {p}");
                    }
                }
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(v))?));
                new.state = Some(v);
            }
            ("siren", "turn_on" | "turn_off" | "toggle") => {
                let on = match service {
                    "toggle" => rt.state.as_deref() != Some("on"),
                    s => s == "turn_on",
                };
                let payload = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                let mut extra: Vec<(&str, Value)> = vec![];
                if on {
                    if let Some(t) = data.get("tone") {
                        let tones = self.list("available_tones");
                        if !tones.is_empty() && !t.as_str().is_some_and(|t| tones.iter().any(|x| x == t)) {
                            bail!("tone {t} not in available_tones");
                        }
                    }
                    for k in ["tone", "duration", "volume_level"] {
                        if let Some(v) = data.get(k) {
                            extra.push((k, v.clone()));
                            new.attrs.insert(k.into(), v.clone());
                        }
                    }
                }
                let tpl = if on {
                    "command_template"
                } else if self.has("command_off_template") {
                    "command_off_template"
                } else {
                    "command_template"
                };
                out.push((need(&cmd_topic)?, self.cmd_template_vars(hub, tpl, json!(payload), &extra)?));
                new.state = Some(if on { "on" } else { "off" }.into());
            }
            ("valve", "open_valve" | "close_valve" | "stop_valve" | "set_valve_position" | "toggle") => {
                let (closed, open) = self.valve_range();
                let service = match service {
                    "toggle" if matches!(rt.state.as_deref(), Some("open" | "opening")) => "close_valve",
                    "toggle" => "open_valve",
                    s => s,
                };
                let pct = match service {
                    "open_valve" => Some(100.0),
                    "close_valve" => Some(0.0),
                    "set_valve_position" => Some(num("position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0)),
                    _ => None,
                };
                let payload = match (service, pct) {
                    ("stop_valve", _) => json!(self.s_or("payload_stop", "STOP")),
                    (_, Some(p)) if self.reports_position() => json!((closed + (open - closed) * p / 100.0).round() as i64),
                    ("set_valve_position", _) => bail!("valve does not report a position"),
                    ("open_valve", _) => json!(self.s_or("payload_open", "OPEN")),
                    _ => json!(self.s_or("payload_close", "CLOSE")),
                };
                out.push((need(&cmd_topic)?, self.cmd_template_vars(hub, "command_template", payload.clone(), &[("position", payload)])?));
                if let Some(p) = pct {
                    if self.reports_position() {
                        new.attrs.insert("current_position".into(), json!(p.round() as i64));
                    }
                    new.state = Some(if p > 0.0 { "open" } else { "closed" }.into());
                }
            }
            ("humidifier", "turn_on" | "turn_off" | "toggle") => {
                let on = match service {
                    "toggle" => rt.state.as_deref() != Some("on"),
                    s => s == "turn_on",
                };
                let p = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(p))?));
                new.state = Some(if on { "on" } else { "off" }.into());
            }
            ("humidifier", "set_humidity") => {
                let h = num("humidity").ok_or_else(|| anyhow!("humidity required"))?;
                let (min, max) = (self.f("min_humidity").unwrap_or(0.0), self.f("max_humidity").unwrap_or(100.0));
                if h < min || h > max {
                    bail!("humidity {h} out of range [{min}, {max}]");
                }
                let jv = if h.fract() == 0.0 { json!(h as i64) } else { json!(h) };
                out.push((topic("target_humidity_command_topic")?, self.cmd_template(hub, "target_humidity_command_template", jv.clone())?));
                new.attrs.insert("humidity".into(), jv);
                c.attr_opt = !self.has("target_humidity_state_topic");
            }
            ("humidifier", "set_mode") => {
                let m = str_arg("mode")?;
                if !self.list("modes").iter().any(|x| x == m) {
                    bail!("mode '{m}' not in modes");
                }
                out.push((topic("mode_command_topic")?, self.cmd_template(hub, "mode_command_template", json!(m))?));
                new.attrs.insert("mode".into(), json!(m));
                c.attr_opt = !self.has("mode_state_topic");
            }
            ("water_heater", "set_temperature" | "set_operation_mode" | "turn_on" | "turn_off") => {
                let mode_cmd = |m: &str, out: &mut Vec<(String, String)>, new: &mut Rt| -> Result<()> {
                    if !self.list_or("modes", WATER_HEATER_MODES).iter().any(|x| x == m) {
                        bail!("operation_mode '{m}' not in modes");
                    }
                    out.push((topic("mode_command_topic")?, self.cmd_template(hub, "mode_command_template", json!(m))?));
                    new.state = Some(m.to_owned());
                    new.attrs.insert("operation_mode".into(), json!(m));
                    Ok(())
                };
                match service {
                    "set_temperature" => {
                        let t = num("temperature").ok_or_else(|| anyhow!("temperature required"))?;
                        let unit = self.s("temperature_unit").unwrap_or_else(|| "C".into());
                        let celsius = !unit.to_uppercase().contains('F');
                        let (min, max) = (
                            self.f("min_temp").unwrap_or(if celsius { 43.3 } else { 110.0 }),
                            self.f("max_temp").unwrap_or(if celsius { 60.0 } else { 140.0 }),
                        );
                        if t < min || t > max {
                            bail!("temperature {t} out of range [{min}, {max}]");
                        }
                        let jv = if t.fract() == 0.0 { json!(t as i64) } else { json!(t) };
                        out.push((topic("temperature_command_topic")?, self.cmd_template(hub, "temperature_command_template", jv.clone())?));
                        new.attrs.insert("temperature".into(), jv);
                        c.attr_opt = !self.has("temperature_state_topic");
                        if let Some(m) = data.get("operation_mode").and_then(Value::as_str) {
                            mode_cmd(m, out, new)?;
                        }
                    }
                    "set_operation_mode" => mode_cmd(str_arg("operation_mode")?, out, new)?,
                    _ => {
                        let on = service == "turn_on";
                        let p = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                        out.push((topic("power_command_topic")?, self.cmd_template(hub, "power_command_template", json!(p))?));
                        if !on {
                            new.state = Some("off".into());
                        }
                    }
                }
            }
            ("lawn_mower", "start_mowing" | "pause" | "dock") => {
                let (key, tpl, st) = match service {
                    "start_mowing" => ("start_mowing_command_topic", "start_mowing_command_template", "mowing"),
                    "pause" => ("pause_command_topic", "pause_command_template", "paused"),
                    _ => ("dock_command_topic", "dock_command_template", "docked"),
                };
                out.push((topic(key)?, self.cmd_template(hub, tpl, json!(service))?));
                new.state = Some(st.into());
            }
            ("vacuum", "start" | "pause" | "stop" | "return_to_base" | "clean_spot" | "locate" | "start_pause") => {
                use features::vacuum as v;
                let sf = self.supported_features();
                let service = match service {
                    "start_pause" if rt.state.as_deref() == Some("cleaning") => "pause",
                    "start_pause" => "start",
                    s => s,
                };
                let (bit, key, default) = match service {
                    "start" => (v::START, "payload_start", "start"),
                    "pause" => (v::PAUSE, "payload_pause", "pause"),
                    "stop" => (v::STOP, "payload_stop", "stop"),
                    "return_to_base" => (v::RETURN_HOME, "payload_return_to_base", "return_to_base"),
                    "clean_spot" => (v::CLEAN_SPOT, "payload_clean_spot", "clean_spot"),
                    _ => (v::LOCATE, "payload_locate", "locate"),
                };
                if sf & bit == 0 {
                    bail!("this vacuum does not support {service}");
                }
                out.push((need(&cmd_topic)?, self.s_or(key, default)));
                return Ok(Then::NoState);
            }
            ("vacuum", "set_fan_speed") => {
                let speed = str_arg("fan_speed")?;
                let list = self.list("fan_speed_list");
                if !list.is_empty() && !list.iter().any(|x| x == speed) {
                    bail!("fan_speed '{speed}' not in fan_speed_list");
                }
                out.push((topic("set_fan_speed_topic")?, speed.to_owned()));
                return Ok(Then::NoState);
            }
            ("vacuum", "send_command") => {
                let command = str_arg("command")?;
                let payload = match data.get("params") {
                    Some(p) if !p.is_null() => {
                        let mut o = p.as_object().cloned().unwrap_or_default();
                        o.insert("command".into(), json!(command));
                        Value::Object(o).to_string()
                    }
                    _ => command.to_owned(),
                };
                out.push((topic("send_command_topic")?, payload));
                return Ok(Then::NoState);
            }
            ("scene", "turn_on") => {
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(self.s_or("payload_on", "ON")))?));
                new.state = Some(chrono::Utc::now().to_rfc3339());
            }
            ("update", "install") => {
                let p = self.s("payload_install").ok_or_else(|| anyhow!("update has no payload_install"))?;
                out.push((need(&cmd_topic)?, p));
                return Ok(Then::NoState);
            }
            ("update", "skip" | "clear_skipped") => {
                let latest = rt.attrs.get("latest_version").cloned().unwrap_or(Value::Null);
                if service == "skip" {
                    new.attrs.insert("skipped_version".into(), latest);
                    new.state = Some("off".into());
                } else {
                    new.attrs.remove("skipped_version");
                    let get = |k: &str| new.attrs.get(k).and_then(val_str);
                    if let (Some(i), Some(l)) = (get("installed_version"), get("latest_version")) {
                        new.state = Some(if i != l { "on" } else { "off" }.into());
                    }
                }
                return Ok(Then::NewState);
            }
            (c, s) => bail!("{c}.{s} not supported by MQTT entity"),
        }
        Ok(Then::Optimistic)
    }
}
