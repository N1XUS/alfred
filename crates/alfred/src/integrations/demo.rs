//! Demo integration: a virtual house, plus the generic "virtual entity" service
//! semantics reused by helpers and plugins that want default behaviour.

use super::{FnOwner, Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Hub, ServiceCall};
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct Demo;

/// Apply a standard domain service to a virtual entity's state.
/// Returns the new (state, attributes).
pub fn apply_virtual(domain: &str, service: &str, state: &str, attrs: &Attributes, data: &serde_json::Map<String, Value>) -> Result<(String, Attributes)> {
    let mut a = attrs.clone();
    let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let s = match (domain, service) {
        ("humidifier", "set_mode") => {
            let m = data.get("mode").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("mode required"))?;
            check_option(&a, "available_modes", m)?;
            a.insert("mode".into(), json!(m));
            state.into()
        }
        ("water_heater", "turn_on") => {
            if state != "off" {
                state.into()
            } else {
                a.get("last_operation_mode").and_then(Value::as_str).unwrap_or("eco").to_owned()
            }
        }
        ("water_heater", "turn_off") => {
            if state != "off" {
                a.insert("last_operation_mode".into(), json!(state));
            }
            a.insert("operation_mode".into(), json!("off"));
            "off".into()
        }
        ("water_heater", "set_operation_mode" | "set_temperature") => {
            if let Some(t) = num("temperature") {
                let (min, max) = (a.get("min_temp").and_then(Value::as_f64).unwrap_or(f64::MIN), a.get("max_temp").and_then(Value::as_f64).unwrap_or(f64::MAX));
                if t < min || t > max {
                    bail!("temperature {t} out of range [{min}, {max}]");
                }
                a.insert("temperature".into(), json!(t));
            } else if service == "set_temperature" {
                bail!("temperature required");
            }
            match data.get("operation_mode").and_then(Value::as_str) {
                Some(m) => {
                    check_option(&a, "operation_list", m)?;
                    a.insert("operation_mode".into(), json!(m));
                    m.to_owned()
                }
                None if service == "set_operation_mode" => bail!("operation_mode required"),
                None => state.into(),
            }
        }
        ("lawn_mower", "start_mowing") => "mowing".into(),
        ("lawn_mower", "pause") => "paused".into(),
        ("lawn_mower", "dock") => "docked".into(),
        (_, "turn_on") => {
            if domain == "light" {
                if let Some(b) = num("brightness") {
                    a.insert("brightness".into(), json!(b.clamp(0.0, 255.0).round() as i64));
                } else if let Some(p) = num("brightness_pct") {
                    a.insert("brightness".into(), json!((p.clamp(0.0, 100.0) * 255.0 / 100.0).round() as i64));
                } else if !a.contains_key("brightness") || a.get("brightness") == Some(&json!(0)) {
                    a.insert("brightness".into(), json!(255));
                }
                if let Some(k) = num("color_temp_kelvin") {
                    a.insert("color_temp_kelvin".into(), json!(k.round() as i64));
                    a.insert("color_mode".into(), json!("color_temp"));
                }
                if let Some(rgb) = data.get("rgb_color") {
                    let m = color_mode(&a, "rgb");
                    a.insert("rgb_color".into(), rgb.clone());
                    a.insert("color_mode".into(), m);
                }
                if let Some(xy) = data.get("xy_color") {
                    let m = color_mode(&a, "xy");
                    a.insert("xy_color".into(), xy.clone());
                    a.insert("color_mode".into(), m);
                }
                if let Some(hs) = data.get("hs_color") {
                    let m = color_mode(&a, "hs");
                    a.insert("hs_color".into(), hs.clone());
                    a.insert("color_mode".into(), m);
                }
                if let Some(fx) = data.get("effect").and_then(Value::as_str) {
                    let valid = a.get("effect_list").and_then(Value::as_array).ok_or_else(|| anyhow::anyhow!("light does not support effects"))?;
                    if !valid.iter().any(|x| x.as_str() == Some(fx)) {
                        bail!("unknown effect '{fx}'");
                    }
                    a.insert("effect".into(), json!(fx));
                }
                if let Some(f) = data.get("flash").and_then(Value::as_str) {
                    if !matches!(f, "short" | "long") {
                        bail!("flash must be 'short' or 'long'");
                    }
                }
                if num("brightness") == Some(0.0) || num("brightness_pct") == Some(0.0) {
                    return Ok(("off".into(), a));
                }
            }
            if domain == "fan" {
                if let Some(pm) = data.get("preset_mode").and_then(Value::as_str) {
                    check_option(&a, "preset_modes", pm)?;
                    a.insert("preset_mode".into(), json!(pm));
                }
                let p = num("percentage").unwrap_or_else(|| a.get("percentage").and_then(Value::as_f64).filter(|p| *p > 0.0).unwrap_or(100.0));
                a.insert("percentage".into(), json!(p.round() as i64));
            }
            match domain {
                "climate" => {
                    let m = a.get("last_hvac_mode").and_then(Value::as_str).unwrap_or("heat").to_owned();
                    set_hvac_action(&mut a, &m);
                    m
                }
                "media_player" => "idle".into(),
                _ => "on".into(),
            }
        }
        (_, "turn_off") => {
            if domain == "climate" {
                if state != "off" {
                    a.insert("last_hvac_mode".into(), json!(state));
                }
                set_hvac_action(&mut a, "off");
            }
            "off".into()
        }
        ("fan", "set_percentage") => {
            let p = num("percentage").unwrap_or(0.0);
            a.insert("percentage".into(), json!(p.round() as i64));
            if p > 0.0 { "on" } else { "off" }.into()
        }
        ("cover", "open_cover") => {
            a.insert("current_position".into(), json!(100));
            "open".into()
        }
        ("cover", "close_cover") => {
            a.insert("current_position".into(), json!(0));
            "closed".into()
        }
        ("cover", "stop_cover") => state.into(),
        ("cover", "set_cover_position") => {
            let p = num("position").unwrap_or(0.0).clamp(0.0, 100.0);
            a.insert("current_position".into(), json!(p.round() as i64));
            if p > 0.0 { "open" } else { "closed" }.into()
        }
        ("climate", "set_temperature") => {
            let (min, max) = (a.get("min_temp").and_then(Value::as_f64).unwrap_or(f64::MIN), a.get("max_temp").and_then(Value::as_f64).unwrap_or(f64::MAX));
            for k in ["temperature", "target_temp_low", "target_temp_high"] {
                if let Some(t) = num(k) {
                    if t < min || t > max {
                        bail!("{k} {t} out of range [{min}, {max}]");
                    }
                    a.insert(k.into(), json!(t));
                }
            }
            let m = data.get("hvac_mode").and_then(Value::as_str).unwrap_or(state).to_owned();
            set_hvac_action(&mut a, &m);
            m
        }
        ("climate", "set_hvac_mode") => {
            let m = data.get("hvac_mode").and_then(Value::as_str).unwrap_or("off").to_owned();
            check_option(&a, "hvac_modes", &m)?;
            set_hvac_action(&mut a, &m);
            m
        }
        ("climate", "set_preset_mode") => {
            let p = data.get("preset_mode").and_then(Value::as_str).unwrap_or("none");
            check_option(&a, "preset_modes", p)?;
            a.insert("preset_mode".into(), json!(p));
            state.into()
        }
        ("climate", "set_fan_mode") => {
            let p = data.get("fan_mode").and_then(Value::as_str).unwrap_or_default();
            check_option(&a, "fan_modes", p)?;
            a.insert("fan_mode".into(), json!(p));
            state.into()
        }
        ("climate", "set_swing_mode") => {
            let p = data.get("swing_mode").and_then(Value::as_str).unwrap_or_default();
            check_option(&a, "swing_modes", p)?;
            a.insert("swing_mode".into(), json!(p));
            state.into()
        }
        ("climate" | "humidifier", "set_humidity") => {
            let h = num("humidity").ok_or_else(|| anyhow::anyhow!("humidity required"))?;
            let (min, max) = (a.get("min_humidity").and_then(Value::as_f64).unwrap_or(0.0), a.get("max_humidity").and_then(Value::as_f64).unwrap_or(100.0));
            a.insert("humidity".into(), json!(super::clamp_between(h, min, max)));
            state.into()
        }
        ("fan", "set_preset_mode") => {
            let p = data.get("preset_mode").and_then(Value::as_str).unwrap_or_default();
            check_option(&a, "preset_modes", p)?;
            a.insert("preset_mode".into(), json!(p));
            "on".into()
        }
        ("fan", "oscillate") => {
            a.insert("oscillating".into(), json!(data.get("oscillating").and_then(Value::as_bool).unwrap_or(true)));
            state.into()
        }
        ("fan", "set_direction") => {
            let d = data.get("direction").and_then(Value::as_str).unwrap_or("forward");
            if !matches!(d, "forward" | "reverse") {
                bail!("direction must be 'forward' or 'reverse'");
            }
            a.insert("direction".into(), json!(d));
            state.into()
        }
        ("cover", "open_cover_tilt") => {
            a.insert("current_tilt_position".into(), json!(100));
            state.into()
        }
        ("cover", "close_cover_tilt") => {
            a.insert("current_tilt_position".into(), json!(0));
            state.into()
        }
        ("cover", "stop_cover_tilt") => state.into(),
        ("cover", "set_cover_tilt_position") => {
            a.insert("current_tilt_position".into(), json!(num("tilt_position").unwrap_or(0.0).clamp(0.0, 100.0).round() as i64));
            state.into()
        }
        ("media_player", "media_stop") => "idle".into(),
        ("media_player", "volume_up" | "volume_down") => {
            let step = a.get("volume_step").and_then(Value::as_f64).unwrap_or(0.05);
            let cur = a.get("volume_level").and_then(Value::as_f64).unwrap_or(0.5);
            let v = if service == "volume_up" { cur + step } else { cur - step };
            a.insert("volume_level".into(), json!((v.clamp(0.0, 1.0) * 100.0).round() / 100.0));
            state.into()
        }
        ("media_player", "select_source") => {
            let src = data.get("source").and_then(Value::as_str).unwrap_or_default();
            check_option(&a, "source_list", src)?;
            a.insert("source".into(), json!(src));
            state.into()
        }
        ("media_player", "shuffle_set") => {
            a.insert("shuffle".into(), json!(data.get("shuffle").and_then(Value::as_bool).unwrap_or(false)));
            state.into()
        }
        ("media_player", "repeat_set") => {
            let r = data.get("repeat").and_then(Value::as_str).unwrap_or("off");
            if !matches!(r, "off" | "all" | "one") {
                bail!("repeat must be off, all or one");
            }
            a.insert("repeat".into(), json!(r));
            state.into()
        }
        ("lock", "lock") => "locked".into(),
        ("lock", "unlock") => "unlocked".into(),
        ("media_player", "media_play") => "playing".into(),
        ("media_player", "media_pause") => "paused".into(),
        ("media_player", "media_play_pause") => if state == "playing" { "paused" } else { "playing" }.into(),
        ("media_player", "volume_set") => {
            a.insert("volume_level".into(), json!(num("volume_level").unwrap_or(0.5).clamp(0.0, 1.0)));
            state.into()
        }
        ("media_player", "volume_mute") => {
            a.insert("is_volume_muted".into(), data.get("is_volume_muted").cloned().unwrap_or(json!(true)));
            state.into()
        }
        ("media_player", "media_next_track" | "media_previous_track" | "play_media") => {
            if let Some(id) = data.get("media_content_id") {
                a.insert("media_title".into(), id.clone());
            }
            "playing".into()
        }
        ("number" | "input_number", "set_value") => {
            let v = num("value").ok_or_else(|| anyhow::anyhow!("value required"))?;
            let min = a.get("min").and_then(Value::as_f64).unwrap_or(f64::MIN);
            let max = a.get("max").and_then(Value::as_f64).unwrap_or(f64::MAX);
            if v < min || v > max {
                bail!("value {v} out of range [{min}, {max}]");
            }
            fmt_num(v)
        }
        ("select" | "input_select", "select_option") => {
            let o = data.get("option").and_then(Value::as_str).unwrap_or_default();
            let valid = a.get("options").and_then(Value::as_array).is_none_or(|opts| opts.iter().any(|x| x.as_str() == Some(o)));
            if !valid {
                bail!("invalid option '{o}'");
            }
            o.to_owned()
        }
        ("input_text", "set_value") => data.get("value").and_then(Value::as_str).unwrap_or_default().to_owned(),
        ("button" | "input_button", "press") => chrono::Utc::now().to_rfc3339(),
        ("vacuum", "start" | "clean_spot") => "cleaning".into(),
        ("vacuum", "pause") => "paused".into(),
        ("vacuum", "stop") => "idle".into(),
        ("vacuum", "return_to_base") => "returning".into(),
        ("vacuum", "start_pause") => if state == "cleaning" { "paused" } else { "cleaning" }.into(),
        ("vacuum", "locate" | "send_command") => state.into(),
        ("vacuum", "set_fan_speed") => {
            let f = data.get("fan_speed").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("fan_speed required"))?;
            let ok = a.get("fan_speed_list").and_then(Value::as_array).is_none_or(|l| l.iter().any(|x| x.as_str() == Some(f)));
            if !ok {
                bail!("fan_speed '{f}' not in fan_speed_list");
            }
            a.insert("fan_speed".into(), json!(f));
            state.into()
        }
        ("siren" | "humidifier", _) => "on".into(),
        ("valve", "open_valve" | "close_valve" | "set_valve_position") => {
            let p = match service {
                "open_valve" => 100.0,
                "close_valve" => 0.0,
                _ => num("position").ok_or_else(|| anyhow::anyhow!("position required"))?.clamp(0.0, 100.0),
            };
            if a.contains_key("current_position") || service == "set_valve_position" {
                a.insert("current_position".into(), json!(p.round() as i64));
            }
            if p > 0.0 { "open" } else { "closed" }.into()
        }
        ("valve", "stop_valve") => state.into(),
        ("text", "set_value") => {
            let v = data.get("value").and_then(Value::as_str).unwrap_or_default();
            let len = v.chars().count() as f64;
            let (min, max) = (a.get("min").and_then(Value::as_f64).unwrap_or(0.0), a.get("max").and_then(Value::as_f64).unwrap_or(255.0));
            if len < min || len > max {
                bail!("value must be {min}–{max} characters");
            }
            if let Some(p) = a.get("pattern").and_then(Value::as_str).filter(|p| !p.is_empty()) {
                let re = regex::Regex::new(&format!("^(?:{p})$")).map_err(|e| anyhow::anyhow!("invalid pattern: {e}"))?;
                if !re.is_match(v) {
                    bail!("value does not match the pattern {p}");
                }
            }
            v.to_owned()
        }
        ("date", "set_value") => {
            let v = data.get("date").and_then(Value::as_str).unwrap_or_default();
            chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").map_err(|_| anyhow::anyhow!("date must be YYYY-MM-DD"))?;
            v.to_owned()
        }
        ("time", "set_value") => {
            let v = data.get("time").and_then(Value::as_str).unwrap_or_default();
            let t = chrono::NaiveTime::parse_from_str(v, "%H:%M:%S")
                .or_else(|_| chrono::NaiveTime::parse_from_str(v, "%H:%M"))
                .map_err(|_| anyhow::anyhow!("time must be HH:MM:SS"))?;
            t.format("%H:%M:%S").to_string()
        }
        ("datetime", "set_value") => {
            let v = data.get("datetime").and_then(Value::as_str).unwrap_or_default();
            let t =
                chrono::DateTime::parse_from_rfc3339(v).map_err(|_| anyhow::anyhow!("datetime must include a time zone, e.g. 2026-12-24T18:00:00+01:00"))?;
            t.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        }
        ("alarm_control_panel", "alarm_arm_home") => "armed_home".into(),
        ("alarm_control_panel", "alarm_arm_away") => "armed_away".into(),
        ("alarm_control_panel", "alarm_disarm") => "disarmed".into(),
        _ => bail!("{domain}.{service} not supported by virtual entity"),
    };
    Ok((s, a))
}

/// Color mode to report for a color command: `pref` if supported, else the
/// light's own color mode (e.g. an xy-only bulb given rgb_color).
fn color_mode(a: &Attributes, pref: &str) -> Value {
    let modes: Vec<&str> = a.get("supported_color_modes").and_then(Value::as_array).map(|m| m.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    json!(if modes.is_empty() || modes.contains(&pref) {
        pref
    } else {
        modes.iter().find(|m| matches!(**m, "rgb" | "xy" | "hs" | "rgbw" | "rgbww")).copied().unwrap_or(pref)
    })
}

/// Value must be one of the list attribute `key` (when the entity has one).
fn check_option(a: &Attributes, key: &str, v: &str) -> Result<()> {
    if a.get(key).and_then(Value::as_array).is_some_and(|l| !l.iter().any(|x| x.as_str() == Some(v))) {
        bail!("'{v}' is not one of {key}");
    }
    Ok(())
}

/// Keep `hvac_action` plausible for virtual thermostats that expose it.
fn set_hvac_action(a: &mut Attributes, mode: &str) {
    if !a.contains_key("hvac_action") {
        return;
    }
    let action = match mode {
        "off" => "off",
        "heat" => "heating",
        "cool" => "cooling",
        "dry" => "drying",
        "fan_only" => "fan",
        _ => "idle",
    };
    a.insert("hvac_action".into(), json!(action));
}

pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Owner that applies [`apply_virtual`] to its entities.
pub fn virtual_owner(name: &str) -> Arc<dyn crate::core::EntityOwner> {
    Arc::new(FnOwner {
        name: name.to_owned(),
        f: |hub: Arc<Hub>, call: ServiceCall| async move {
            for id in &call.entity_ids {
                let cur = hub.states.get(id);
                let (st, attrs) = cur.as_ref().map(|s| (s.state.clone(), s.attributes.clone())).unwrap_or_default();
                let (ns, na) = apply_virtual(&call.domain, &call.service, &st, &attrs, &call.data)?;
                hub.set_state(id, &ns, na, call.context.clone());
            }
            Ok(Value::Null)
        },
    })
}

/// Attributes describing what an entity can do (refreshed on every setup).
const CAPABILITY_KEYS: &[&str] = &[
    "supported_features",
    "supported_color_modes",
    "min_color_temp_kelvin",
    "max_color_temp_kelvin",
    "effect_list",
    "hvac_modes",
    "preset_modes",
    "fan_modes",
    "swing_modes",
    "min_temp",
    "max_temp",
    "target_temp_step",
    "min_humidity",
    "max_humidity",
    "percentage_step",
    "source_list",
    "device_class",
    "volume_step",
    "available_modes",
    "operation_list",
    "event_types",
];

/// Weekday mornings/evenings, weekends all day; 17 °C otherwise.
pub fn demo_trv_schedule() -> crate::core::climate_schedule::Schedule {
    let weekday = json!([{"from": "06:30", "to": "08:30", "temperature": 21}, {"from": "17:00", "to": "22:30", "temperature": 21}]);
    let weekend = json!([{"from": "08:00", "to": "23:00", "temperature": 20.5}]);
    crate::core::climate_schedule::Schedule::parse(&json!({
        "mon": weekday, "tue": weekday, "wed": weekday, "thu": weekday, "fri": weekday, "sat": weekend, "sun": weekend,
        "default": {"temperature": 17}, "enabled": true
    }))
    .expect("valid demo schedule")
}

/// Demo owner: the IR remote gets simulated send/learn/delete, everything else
/// the generic virtual-entity semantics.
fn demo_owner() -> Arc<dyn crate::core::EntityOwner> {
    let virt = virtual_owner("demo");
    Arc::new(FnOwner {
        name: "demo".into(),
        f: move |hub: Arc<Hub>, call: ServiceCall| {
            let virt = virt.clone();
            async move {
                if call.domain == "button" && call.service == "press" && call.entity_ids.iter().any(|i| i == "button.doorbell_chime") {
                    // The chime button doubles as the doorbell: fire the event entity.
                    if let Some(ev) = hub.states.get("event.doorbell") {
                        let mut a = ev.attributes.clone();
                        a.insert("event_type".into(), json!("ring"));
                        hub.set_state("event.doorbell", &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true), a, call.context.clone());
                    }
                }
                if call.domain == "remote" && matches!(call.service.as_str(), "send_command" | "learn_command" | "delete_command") {
                    for id in &call.entity_ids {
                        remote_service(&hub, id, &call)?;
                    }
                    return Ok(Value::Null);
                }
                virt.handle_service(hub, call).await
            }
        },
    })
}

/// How long simulated IR learning takes.
const LEARN_DELAY: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(3) };

fn remote_service(hub: &Arc<Hub>, id: &str, call: &ServiceCall) -> Result<()> {
    let cur = hub.states.get(id).ok_or_else(|| anyhow::anyhow!("{id} unavailable"))?;
    let mut a = cur.attributes.clone();
    let commands = crate::core::value_to_list(call.data.get("command").unwrap_or(&Value::Null));
    let device = call.get_str("device").map(str::to_owned);
    let known = |dev: Option<&str>, cmd: &str| {
        let all = a.get("commands").and_then(Value::as_object);
        match dev {
            Some(d) => all.and_then(|m| m.get(d)).and_then(Value::as_array).is_some_and(|l| l.iter().any(|x| x.as_str() == Some(cmd))),
            None => all.is_some_and(|m| m.values().filter_map(Value::as_array).any(|l| l.iter().any(|x| x.as_str() == Some(cmd)))),
        }
    };
    match call.service.as_str() {
        "send_command" => {
            if cur.state == "off" {
                bail!("{id} is off");
            }
            if commands.is_empty() {
                bail!("command required");
            }
            for c in &commands {
                let raw = ["b64:", "pronto:", "raw:"].iter().any(|p| c.starts_with(p));
                if !raw && !known(device.as_deref(), c) {
                    bail!("unknown command '{c}'{}", device.as_deref().map(|d| format!(" for device '{d}'")).unwrap_or_default());
                }
            }
            let repeats = call.get_f64("num_repeats").unwrap_or(1.0).clamp(1.0, 20.0) as i64;
            a.insert("last_command".into(), json!({"device": device, "command": commands, "num_repeats": repeats, "at": chrono::Utc::now().to_rfc3339()}));
            hub.set_state(id, &cur.state, a, call.context.clone());
        }
        "learn_command" => {
            let dev = device.ok_or_else(|| anyhow::anyhow!("device required"))?;
            if commands.is_empty() {
                bail!("command required");
            }
            if a.get("learning").is_some_and(|l| !l.is_null()) {
                bail!("already learning");
            }
            a.insert("learning".into(), json!({"device": dev, "command": commands}));
            hub.set_state(id, &cur.state, a, call.context.clone());
            let (hub, id, ctx) = (hub.clone(), id.to_owned(), call.context.clone());
            tokio::spawn(async move {
                tokio::time::sleep(LEARN_DELAY).await;
                let Some(cur) = hub.states.get(&id) else { return };
                let mut a = cur.attributes.clone();
                let mut all = a.get("commands").and_then(Value::as_object).cloned().unwrap_or_default();
                let list = all.entry(dev.clone()).or_insert_with(|| json!([]));
                if let Some(l) = list.as_array_mut() {
                    for c in &commands {
                        if !l.iter().any(|x| x.as_str() == Some(c)) {
                            l.push(json!(c));
                        }
                    }
                }
                a.insert("commands".into(), Value::Object(all));
                a.insert("learning".into(), Value::Null);
                hub.set_state(&id, &cur.state, a, ctx);
                hub.notify_msg(
                    crate::i18n::Msg::new("integrations.demo.ir_learned.title"),
                    crate::i18n::Msg::new("integrations.demo.ir_learned.message").p("commands", commands.join(", ")).p("device", dev.clone()),
                );
            });
        }
        _ => {
            let dev = device.ok_or_else(|| anyhow::anyhow!("device required"))?;
            let mut all = a.get("commands").and_then(Value::as_object).cloned().unwrap_or_default();
            if commands.is_empty() {
                all.remove(&dev);
            } else if let Some(l) = all.get_mut(&dev).and_then(Value::as_array_mut) {
                l.retain(|x| !x.as_str().is_some_and(|s| commands.iter().any(|c| c == s)));
                if l.is_empty() {
                    all.remove(&dev);
                }
            }
            a.insert("commands".into(), Value::Object(all));
            hub.set_state(id, &cur.state, a, call.context.clone());
        }
    }
    Ok(())
}

fn attrs(v: Value) -> Attributes {
    v.as_object().cloned().unwrap_or_default()
}

const META: Meta = Meta::new("demo", "Demo house", "Virtual devices to explore Alfred without hardware").single();

#[async_trait]
impl Integration for Demo {
    fn meta(&self) -> &Meta {
        &META
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let owner = demo_owner();
        let hub = ctx.hub.clone();
        // The demo house floor plan (house model), only when no plan exists yet.
        crate::house::seed_demo(&hub);
        let dev = |id: &str, name: &str, model: &str| {
            Some(Device {
                id: format!("demo_{id}"),
                name: name.into(),
                manufacturer: Some("Alfred Demo".into()),
                model: Some(model.into()),
                ..Default::default()
            })
        };
        use crate::core::features as f;

        let defs: Vec<(&str, &str, &str, &str, Option<Device>, &str, Value)> = vec![
            (
                "ceiling",
                "light",
                "Ceiling Light",
                "Living Room",
                dev("ceiling", "Ceiling Light", "RGB bulb"),
                "on",
                json!({"brightness": 180, "color_mode": "rgb", "rgb_color": [255, 180, 120], "supported_color_modes": ["rgb", "color_temp"], "min_color_temp_kelvin": 2000, "max_color_temp_kelvin": 6500, "supported_features": f::light::TRANSITION | f::light::FLASH}),
            ),
            // Hue-like colour bulb with dynamic effects.
            (
                "hue_go",
                "light",
                "Hue Go",
                "Office",
                dev("hue_go", "Hue Go", "LLC020"),
                "off",
                json!({"color_mode": "xy", "xy_color": [0.5, 0.41], "rgb_color": [255, 172, 89], "supported_color_modes": ["xy", "color_temp"], "min_color_temp_kelvin": 2000, "max_color_temp_kelvin": 6535, "effect_list": ["none", "colorloop", "candle", "fire", "prism", "sparkle", "opal", "glisten", "underwater", "cosmos", "sunbeam", "enchant", "sunrise", "sunset"], "effect": "none", "supported_features": f::light::EFFECT | f::light::FLASH | f::light::TRANSITION}),
            ),
            (
                "floor_lamp",
                "light",
                "Floor Lamp",
                "Living Room",
                None,
                "off",
                json!({"brightness": 0, "supported_color_modes": ["brightness"], "supported_features": f::light::TRANSITION}),
            ),
            (
                "kitchen",
                "light",
                "Kitchen Spots",
                "Kitchen",
                None,
                "off",
                json!({"brightness": 0, "color_temp_kelvin": 4000, "supported_color_modes": ["color_temp"], "min_color_temp_kelvin": 2700, "max_color_temp_kelvin": 6500, "supported_features": f::light::TRANSITION}),
            ),
            (
                "bedroom",
                "light",
                "Bedside",
                "Bedroom",
                None,
                "off",
                json!({"brightness": 0, "supported_color_modes": ["brightness"], "supported_features": f::light::TRANSITION}),
            ),
            ("coffee", "switch", "Coffee Machine", "Kitchen", dev("coffee", "Smart Plug", "Plug v2"), "off", json!({"icon": "coffee"})),
            (
                "ceiling_fan",
                "fan",
                "Ceiling Fan",
                "Bedroom",
                None,
                "off",
                json!({"percentage": 0, "percentage_step": 25, "preset_modes": ["auto", "smart", "sleep", "nature"], "preset_mode": null, "oscillating": false, "direction": "forward",
                "supported_features": f::fan::SET_SPEED | f::fan::OSCILLATE | f::fan::DIRECTION | f::fan::PRESET_MODE | f::fan::TURN_ON | f::fan::TURN_OFF}),
            ),
            (
                "garage",
                "cover",
                "Garage Door",
                "Garage",
                None,
                "closed",
                json!({"current_position": 0, "device_class": "garage", "supported_features": f::cover::OPEN | f::cover::CLOSE | f::cover::STOP}),
            ),
            (
                "blinds",
                "cover",
                "Living Room Blinds",
                "Living Room",
                None,
                "open",
                json!({"current_position": 100, "current_tilt_position": 50, "device_class": "blind",
                "supported_features": f::cover::OPEN | f::cover::CLOSE | f::cover::STOP | f::cover::SET_POSITION | f::cover::OPEN_TILT | f::cover::CLOSE_TILT | f::cover::STOP_TILT | f::cover::SET_TILT_POSITION}),
            ),
            // Nest-like thermostat: single target + heat_cool range, presets, fan, swing, humidity.
            (
                "thermostat",
                "climate",
                "Thermostat",
                "Living Room",
                dev("thermostat", "Thermostat", "T-1000"),
                "heat",
                json!({
                "temperature": 21.0, "target_temp_low": 19.0, "target_temp_high": 24.0, "current_temperature": 20.4,
                "hvac_modes": ["off", "heat", "cool", "heat_cool", "auto", "dry", "fan_only"], "hvac_action": "heating",
                "min_temp": 7, "max_temp": 30, "target_temp_step": 0.5, "unit_of_measurement": "°C",
                "preset_modes": ["none", "eco", "comfort", "away", "boost", "sleep"], "preset_mode": "comfort",
                "fan_modes": ["auto", "low", "medium", "high"], "fan_mode": "auto",
                "swing_modes": ["off", "vertical", "horizontal", "both"], "swing_mode": "off",
                "current_humidity": 46, "humidity": 45, "min_humidity": 30, "max_humidity": 70,
                "supported_features": f::climate::TARGET_TEMPERATURE | f::climate::TARGET_TEMPERATURE_RANGE | f::climate::TARGET_HUMIDITY | f::climate::FAN_MODE | f::climate::PRESET_MODE | f::climate::SWING_MODE | f::climate::TURN_ON | f::climate::TURN_OFF}),
            ),
            // Radiator valve driven by the hub's weekly schedule (seeded below).
            (
                "trv_bedroom",
                "climate",
                "Bedroom Radiator",
                "Bedroom",
                dev("trv_bedroom", "Bedroom Radiator", "TRV-2"),
                "heat",
                json!({
                "temperature": 19.0, "current_temperature": 18.6, "hvac_modes": ["off", "heat"], "hvac_action": "heating",
                "min_temp": 5, "max_temp": 30, "target_temp_step": 0.5, "unit_of_measurement": "°C",
                "preset_modes": ["none", "eco", "comfort", "boost"], "preset_mode": "none",
                "supported_features": f::climate::TARGET_TEMPERATURE | f::climate::PRESET_MODE | f::climate::TURN_ON | f::climate::TURN_OFF}),
            ),
            ("front_door", "lock", "Front Door", "Hallway", None, "locked", json!({"supported_features": 0})),
            (
                "speaker",
                "media_player",
                "Kitchen Speaker",
                "Kitchen",
                None,
                "paused",
                json!({"volume_level": 0.3, "volume_step": 0.05, "is_volume_muted": false, "media_title": "Morning Jazz", "media_artist": "Radio Alfred", "media_content_type": "music",
                "source_list": ["Radio", "Spotify", "AirPlay", "Line in"], "source": "Radio", "shuffle": false, "repeat": "off",
                "supported_features": f::media_player::PAUSE | f::media_player::PLAY | f::media_player::STOP | f::media_player::VOLUME_SET | f::media_player::VOLUME_MUTE | f::media_player::VOLUME_STEP
                    | f::media_player::PREVIOUS_TRACK | f::media_player::NEXT_TRACK | f::media_player::TURN_ON | f::media_player::TURN_OFF | f::media_player::PLAY_MEDIA
                    | f::media_player::SELECT_SOURCE | f::media_player::SHUFFLE_SET | f::media_player::REPEAT_SET}),
            ),
            (
                "ir_remote",
                "remote",
                "Demo IR",
                "Living Room",
                dev("ir_remote", "IR Blaster", "IR-1"),
                "on",
                json!({
                "commands": {"tv": ["power", "vol_up", "vol_down", "mute", "ch_up", "ch_down", "input", "ok", "back"], "ac": ["power", "temp_up", "temp_down", "mode", "fan"]},
                "learning": null, "last_command": null,
                "supported_features": f::remote::LEARN_COMMAND | f::remote::DELETE_COMMAND}),
            ),
            (
                "robot_vacuum",
                "vacuum",
                "Robot Vacuum",
                "Living Room",
                dev("robot_vacuum", "Robot Vacuum", "RV-1"),
                "docked",
                json!({
                "battery_level": 100, "fan_speed": "standard", "fan_speed_list": ["quiet", "standard", "strong", "max"],
                "supported_features": f::vacuum::START | f::vacuum::PAUSE | f::vacuum::STOP | f::vacuum::RETURN_HOME | f::vacuum::FAN_SPEED
                    | f::vacuum::BATTERY | f::vacuum::STATE | f::vacuum::LOCATE | f::vacuum::CLEAN_SPOT}),
            ),
            ("doorbell", "button", "Doorbell Chime", "Hallway", None, "unknown", json!({})),
            ("doorbell_press", "event", "Doorbell", "Hallway", None, "unknown", json!({"device_class": "doorbell", "event_types": ["ring"]})),
            (
                "dehumidifier",
                "humidifier",
                "Dehumidifier",
                "Bedroom",
                dev("dehumidifier", "Dehumidifier", "DH-20"),
                "off",
                json!({
                "device_class": "dehumidifier", "humidity": 50, "current_humidity": 58, "min_humidity": 30, "max_humidity": 80, "mode": "normal",
                "available_modes": ["normal", "eco", "sleep", "boost"], "action": "off", "supported_features": f::humidifier::MODES}),
            ),
            (
                "hot_water",
                "water_heater",
                "Hot Water",
                "Utility",
                dev("hot_water", "Hot Water Cylinder", "WH-150"),
                "eco",
                json!({
                "temperature": 55, "current_temperature": 51.5, "min_temp": 40, "max_temp": 65, "target_temp_step": 0.5, "unit_of_measurement": "°C",
                "operation_mode": "eco", "operation_list": ["off", "eco", "electric", "heat_pump", "performance"],
                "supported_features": f::water_heater::TARGET_TEMPERATURE | f::water_heater::OPERATION_MODE | f::water_heater::ON_OFF}),
            ),
            (
                "mower",
                "lawn_mower",
                "Lawn Mower",
                "Garden",
                dev("mower", "Robot Mower", "LM-500"),
                "docked",
                json!({
                "supported_features": f::lawn_mower::START_MOWING | f::lawn_mower::PAUSE | f::lawn_mower::DOCK}),
            ),
            ("scene_mode", "select", "House Mode", "Hallway", None, "home", json!({"options": ["home", "away", "night", "vacation"]})),
            ("target_humidity", "number", "Target Humidity", "Bedroom", None, "45", json!({"min": 30, "max": 70, "step": 1, "unit_of_measurement": "%"})),
        ];
        for (uid, domain, name, area, device, st, at) in defs {
            let id = ctx.add_entity(uid, domain, name, device, Some(area), Some(owner.clone()));
            let mut a = attrs(at);
            a.insert("friendly_name".into(), json!(name));
            if hub.states.get(&id).is_none_or(|s| s.is_unavailable()) {
                hub.set_state(&id, st, a, Default::default());
            } else if let Some(cur) = hub.states.get(&id) {
                // Restored from snapshot: keep state and dynamic attributes, but
                // capability attributes always come from the current definition.
                let mut merged = a.clone();
                merged.extend(cur.attributes);
                for k in CAPABILITY_KEYS {
                    if let Some(v) = a.get(*k) {
                        merged.insert((*k).into(), v.clone());
                    }
                }
                hub.set_state(&id, &cur.state, merged, Default::default());
            }
            if uid == "trv_bedroom" {
                if let Err(e) = crate::core::climate_schedule::seed_schedule(&hub, &id, &demo_trv_schedule()) {
                    tracing::warn!("demo: seeding TRV schedule: {e:#}");
                }
            }
        }

        // Sensors (read only) with simulated drift.
        let sensors: Vec<(&str, &str, &str, &str, Value)> = vec![
            (
                "temp_living",
                "Living Room Temperature",
                "Living Room",
                "20.6",
                json!({"unit_of_measurement": "°C", "device_class": "temperature", "state_class": "measurement"}),
            ),
            (
                "hum_living",
                "Living Room Humidity",
                "Living Room",
                "46",
                json!({"unit_of_measurement": "%", "device_class": "humidity", "state_class": "measurement"}),
            ),
            (
                "temp_outside",
                "Outside Temperature",
                "Garden",
                "7.5",
                json!({"unit_of_measurement": "°C", "device_class": "temperature", "state_class": "measurement"}),
            ),
            ("power", "Home Power", "Utility", "412", json!({"unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"})),
            ("energy", "Energy Today", "Utility", "6.42", json!({"unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"})),
        ];
        let mut sensor_ids = vec![];
        for (uid, name, area, st, at) in sensors {
            let id = ctx.add_entity(uid, "sensor", name, None, Some(area), None);
            let mut a = attrs(at);
            a.insert("friendly_name".into(), json!(name));
            hub.set_state(&id, st, a, Default::default());
            sensor_ids.push(id);
        }
        let binaries: Vec<(&str, &str, &str, &str)> = vec![
            ("motion_hall", "Hallway Motion", "Hallway", "motion"),
            ("door_back", "Back Door", "Kitchen", "door"),
            ("window_bed", "Bedroom Window", "Bedroom", "window"),
        ];
        let mut bin_ids = vec![];
        for (uid, name, area, class) in binaries {
            let id = ctx.add_entity(uid, "binary_sensor", name, None, Some(area), None);
            hub.set_state(&id, "off", attrs(json!({"friendly_name": name, "device_class": class})), Default::default());
            bin_ids.push(id);
        }

        super::heating::demo::setup(ctx); // heating reference house (integrations/heating/demo.rs)
        #[cfg(feature = "wifi-sensing")]
        super::wifi_sensing::demo::setup(ctx); // simulated CSI nodes + residents (integrations/wifi_sensing/demo.rs)
        let thermostat = format!("climate.{}", "thermostat");
        ctx.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            let mut n: u64 = 0;
            loop {
                tick.tick().await;
                n += 1;
                let jitter = |seed: u64| ((seed.wrapping_mul(2654435761) % 1000) as f64 / 1000.0) - 0.5;
                for (i, id) in sensor_ids.iter().enumerate() {
                    let Some(s) = hub.states.get(id) else { continue };
                    let Some(v) = s.as_f64() else { continue };
                    let nv = match i {
                        0 => {
                            // living temp follows thermostat
                            let target =
                                hub.states.get(&thermostat).and_then(|t| if t.state == "heat" { t.attr_f64("temperature") } else { None }).unwrap_or(18.0);
                            v + (target - v) * 0.05 + jitter(n + i as u64) * 0.1
                        }
                        1 => (v + jitter(n * 3) * 0.6).clamp(30.0, 70.0),
                        2 => v + jitter(n * 7) * 0.2,
                        3 => (v + jitter(n * 11) * 80.0).clamp(90.0, 3500.0),
                        _ => v + 0.002,
                    };
                    let rounded = (nv * 100.0).round() / 100.0;
                    hub.set_state(id, &format!("{rounded:.1}"), s.attributes.clone(), Default::default());
                    if i == 0 {
                        if let Some(t) = hub.states.get(&thermostat) {
                            let mut a = t.attributes.clone();
                            a.insert("current_temperature".into(), json!((rounded * 10.0).round() / 10.0));
                            hub.set_state(&thermostat, &t.state, a, Default::default());
                        }
                    }
                }
                // Motion every ~2 min for 30s.
                if let Some(motion) = bin_ids.first() {
                    let on = n % 8 < 2;
                    if let Some(s) = hub.states.get(motion) {
                        hub.set_state(motion, if on { "on" } else { "off" }, s.attributes, Default::default());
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

    #[test]
    fn virtual_light_semantics() {
        let a = Attributes::new();
        let mut d = serde_json::Map::new();
        d.insert("brightness_pct".into(), json!(50));
        let (s, na) = apply_virtual("light", "turn_on", "off", &a, &d).unwrap();
        assert_eq!(s, "on");
        assert_eq!(na["brightness"], json!(128));
        let (s, _) = apply_virtual("light", "turn_off", "on", &na, &Default::default()).unwrap();
        assert_eq!(s, "off");
    }

    #[test]
    fn virtual_select_validates() {
        let a = attrs(json!({"options": ["a", "b"]}));
        let mut d = serde_json::Map::new();
        d.insert("option".into(), json!("c"));
        assert!(apply_virtual("select", "select_option", "a", &a, &d).is_err());
        d.insert("option".into(), json!("b"));
        assert_eq!(apply_virtual("select", "select_option", "a", &a, &d).unwrap().0, "b");
    }

    #[test]
    fn virtual_capabilities() {
        let light = attrs(json!({"supported_color_modes": ["xy", "color_temp"], "effect_list": ["none", "candle"]}));
        let d = attrs(json!({"effect": "candle", "rgb_color": [255, 0, 0], "flash": "short"}));
        let (_, a) = apply_virtual("light", "turn_on", "off", &light, &d).unwrap();
        assert_eq!(a["effect"], "candle");
        assert_eq!(a["color_mode"], "xy", "xy-only light reports xy for rgb input");
        assert!(apply_virtual("light", "turn_on", "off", &light, &attrs(json!({"effect": "disco"}))).is_err());
        let th = attrs(
            json!({"min_temp": 7, "max_temp": 30, "preset_modes": ["none", "eco"], "fan_modes": ["auto", "low"], "hvac_modes": ["off", "heat", "heat_cool"], "hvac_action": "heating", "min_humidity": 30, "max_humidity": 70}),
        );
        let (s, a) =
            apply_virtual("climate", "set_temperature", "heat", &th, &attrs(json!({"target_temp_low": 18, "target_temp_high": 23, "hvac_mode": "heat_cool"})))
                .unwrap();
        assert_eq!((s.as_str(), a["target_temp_low"].clone(), a["hvac_action"].clone()), ("heat_cool", json!(18.0), json!("idle")));
        assert!(apply_virtual("climate", "set_temperature", "heat", &th, &attrs(json!({"temperature": 40}))).is_err());
        assert_eq!(apply_virtual("climate", "set_preset_mode", "heat", &th, &attrs(json!({"preset_mode": "eco"}))).unwrap().1["preset_mode"], "eco");
        assert!(apply_virtual("climate", "set_preset_mode", "heat", &th, &attrs(json!({"preset_mode": "party"}))).is_err());
        assert_eq!(apply_virtual("climate", "set_fan_mode", "heat", &th, &attrs(json!({"fan_mode": "low"}))).unwrap().1["fan_mode"], "low");
        assert_eq!(apply_virtual("climate", "set_humidity", "heat", &th, &attrs(json!({"humidity": 90}))).unwrap().1["humidity"], 70.0);
        assert!(apply_virtual("climate", "set_hvac_mode", "heat", &th, &attrs(json!({"hvac_mode": "dry"}))).is_err());
        let (_, a) = apply_virtual("cover", "set_cover_tilt_position", "open", &Attributes::new(), &attrs(json!({"tilt_position": 30}))).unwrap();
        assert_eq!(a["current_tilt_position"], 30);
        let (_, a) = apply_virtual("fan", "oscillate", "on", &Attributes::new(), &attrs(json!({"oscillating": true}))).unwrap();
        assert_eq!(a["oscillating"], true);
        let mp = attrs(json!({"source_list": ["Radio"], "volume_level": 0.5}));
        assert_eq!(apply_virtual("media_player", "volume_up", "playing", &mp, &Default::default()).unwrap().1["volume_level"], 0.55);
        assert!(apply_virtual("media_player", "select_source", "playing", &mp, &attrs(json!({"source": "TV"}))).is_err());
    }

    async fn setup_demo() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let entry =
            super::super::ConfigEntry { entry_id: "demo1".into(), domain: "demo".into(), title: "Demo".into(), options: Default::default(), enabled: true };
        let mut ctx = SetupCtx::new(hub.clone(), entry);
        Demo.setup(&mut ctx).await.unwrap();
        (hub, d)
    }

    #[tokio::test]
    async fn demo_showcases_capabilities() {
        use crate::core::features as f;
        let (hub, _d) = setup_demo().await;
        let t = hub.states.get("climate.thermostat").unwrap().attributes;
        let sf = t["supported_features"].as_u64().unwrap();
        assert_ne!(sf & f::climate::TARGET_TEMPERATURE_RANGE, 0);
        assert_ne!(sf & f::climate::TARGET_HUMIDITY, 0);
        assert!(t["hvac_modes"].as_array().unwrap().contains(&json!("heat_cool")));
        assert!(t["fan_modes"].is_array() && t["preset_modes"].is_array());
        let hue = hub.states.get("light.hue_go").unwrap().attributes;
        assert!(hue["effect_list"].as_array().unwrap().contains(&json!("candle")));
        assert_ne!(hue["supported_features"].as_u64().unwrap() & f::light::EFFECT, 0);
        assert!(hub.states.get("media_player.kitchen_speaker").unwrap().attributes["supported_features"].as_u64().unwrap() > 0);
        let sched = crate::core::climate_schedule::ClimateScheduler::new(hub.clone());
        assert_eq!(sched.schedule("climate.bedroom_radiator"), Some(demo_trv_schedule()));
    }

    #[tokio::test]
    async fn demo_ir_remote_send_and_learn() {
        let (hub, _d) = setup_demo().await;
        let r = "remote.demo_ir";
        let a = hub.states.get(r).unwrap().attributes;
        assert_eq!(a["commands"]["tv"][0], "power");
        let call = |svc: &'static str, data: Value| {
            let hub = hub.clone();
            async move { hub.call_service("remote", svc, crate::core::Target::entities([r]), data.as_object().cloned().unwrap(), Default::default()).await }
        };
        call("send_command", json!({"device": "tv", "command": ["power", "vol_up"]})).await.unwrap();
        assert_eq!(hub.states.get(r).unwrap().attributes["last_command"]["command"], json!(["power", "vol_up"]));
        assert!(call("send_command", json!({"device": "tv", "command": "eject"})).await.is_err());
        call("send_command", json!({"command": "b64:JgBQAAAB"})).await.unwrap();
        call("learn_command", json!({"device": "soundbar", "command": "power"})).await.unwrap();
        assert_eq!(hub.states.get(r).unwrap().attributes["learning"]["device"], "soundbar");
        assert!(call("learn_command", json!({"device": "soundbar", "command": "mute"})).await.is_err(), "one at a time");
        tokio::time::sleep(LEARN_DELAY + Duration::from_millis(100)).await;
        let a = hub.states.get(r).unwrap().attributes;
        assert!(a["learning"].is_null());
        assert_eq!(a["commands"]["soundbar"], json!(["power"]));
        call("send_command", json!({"device": "soundbar", "command": "power"})).await.unwrap();
        call("delete_command", json!({"device": "soundbar", "command": "power"})).await.unwrap();
        assert!(hub.states.get(r).unwrap().attributes["commands"].get("soundbar").is_none());
        call("turn_off", json!({})).await.unwrap();
        assert!(call("send_command", json!({"device": "tv", "command": "power"})).await.is_err());
    }

    #[test]
    fn vacuum_activities() {
        let a: Attributes = json!({"fan_speed_list": ["quiet", "max"]}).as_object().cloned().unwrap();
        let d = |v: Value| v.as_object().cloned().unwrap_or_default();
        assert_eq!(apply_virtual("vacuum", "start", "docked", &a, &d(json!({}))).unwrap().0, "cleaning");
        assert_eq!(apply_virtual("vacuum", "start_pause", "cleaning", &a, &d(json!({}))).unwrap().0, "paused");
        assert_eq!(apply_virtual("vacuum", "stop", "cleaning", &a, &d(json!({}))).unwrap().0, "idle");
        assert_eq!(apply_virtual("vacuum", "return_to_base", "idle", &a, &d(json!({}))).unwrap().0, "returning");
        let (st, at) = apply_virtual("vacuum", "set_fan_speed", "docked", &a, &d(json!({"fan_speed": "max"}))).unwrap();
        assert_eq!((st.as_str(), at["fan_speed"].clone()), ("docked", json!("max")));
        assert!(apply_virtual("vacuum", "set_fan_speed", "docked", &a, &d(json!({"fan_speed": "turbo"}))).is_err());
    }

    #[test]
    fn humidifier_water_heater_mower() {
        let d = |v: Value| v.as_object().cloned().unwrap_or_default();
        let h = d(json!({"available_modes": ["normal", "eco"], "min_humidity": 30, "max_humidity": 80}));
        assert_eq!(apply_virtual("humidifier", "set_mode", "on", &h, &d(json!({"mode": "eco"}))).unwrap().1["mode"], json!("eco"));
        assert!(apply_virtual("humidifier", "set_mode", "on", &h, &d(json!({"mode": "turbo"}))).is_err());
        assert_eq!(apply_virtual("humidifier", "set_humidity", "on", &h, &d(json!({"humidity": 95}))).unwrap().1["humidity"], json!(80.0));
        let w = d(json!({"operation_list": ["off", "eco", "electric"], "min_temp": 40, "max_temp": 65}));
        let (st, a) = apply_virtual("water_heater", "turn_off", "electric", &w, &Default::default()).unwrap();
        assert_eq!(st, "off");
        assert_eq!(apply_virtual("water_heater", "turn_on", "off", &a, &Default::default()).unwrap().0, "electric", "remembers the mode");
        let (st, a) = apply_virtual("water_heater", "set_temperature", "eco", &w, &d(json!({"temperature": 60, "operation_mode": "electric"}))).unwrap();
        assert_eq!((st.as_str(), a["temperature"].clone()), ("electric", json!(60.0)));
        assert!(apply_virtual("water_heater", "set_temperature", "eco", &w, &d(json!({"temperature": 90}))).is_err());
        assert!(apply_virtual("water_heater", "set_operation_mode", "eco", &w, &d(json!({"operation_mode": "gas"}))).is_err());
        assert_eq!(apply_virtual("lawn_mower", "start_mowing", "docked", &Attributes::new(), &Default::default()).unwrap().0, "mowing");
        assert_eq!(apply_virtual("lawn_mower", "dock", "mowing", &Attributes::new(), &Default::default()).unwrap().0, "docked");
    }

    #[tokio::test]
    async fn doorbell_chime_fires_event() {
        use crate::integrations::helpers_ext::testutil::{attr, call, hub, setup, state};
        let (h, _d) = hub();
        let _ctx = setup(&h, &Demo, "demo", "demo", json!({})).await.unwrap();
        assert_eq!(state(&h, "event.doorbell"), "unknown");
        call(&h, "button", "press", json!({"entity_id": "button.doorbell_chime"})).await.unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(&state(&h, "event.doorbell")).is_ok());
        assert_eq!(attr(&h, "event.doorbell", "event_type"), json!("ring"));
        call(&h, "lawn_mower", "start_mowing", json!({"entity_id": "lawn_mower.lawn_mower"})).await.unwrap();
        assert_eq!(state(&h, "lawn_mower.lawn_mower"), "mowing");
        call(&h, "water_heater", "set_operation_mode", json!({"entity_id": "water_heater.hot_water", "operation_mode": "performance"})).await.unwrap();
        assert_eq!(state(&h, "water_heater.hot_water"), "performance");
    }

    #[test]
    fn climate_remembers_mode() {
        let (s, a) = apply_virtual("climate", "turn_off", "cool", &Attributes::new(), &Default::default()).unwrap();
        assert_eq!(s, "off");
        assert_eq!(apply_virtual("climate", "turn_on", "off", &a, &Default::default()).unwrap().0, "cool");
    }
}
