//! ESPHome native API (TCP 6053), plaintext or Noise encrypted.
//!
//! Flow: Hello → Connect → DeviceInfo → ListEntities → SubscribeStates (ESPHome
//! 2026.1+ has no password step and never answers Connect); pings
//! are answered (and sent every 20 s), reconnects back off 1 → 60 s and
//! entities are unavailable while disconnected.

mod badge;
pub mod ble_proxy;
pub mod firmware;
pub mod frame;
mod layout;
mod ota;
mod outlook;
mod pairing;
pub mod panel;
pub mod proto;
mod setup;
pub mod voice;

use super::light::color::{kelvin_to_mired, mired_to_kelvin};
use super::light::LightCmd;
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{features, slugify, Attributes, Context, EntityOwner, Hub, ServiceCall, State, STATE_UNAVAILABLE, STATE_UNKNOWN};
use crate::flows::{FlowCtx, FlowResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use frame::{Codec, FrameReader, FrameWriter};
use parking_lot::Mutex;
use prost::Message;
use proto::{color_cap as cap, id, *};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::io::BufReader;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

const STEP_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const PING_EVERY: Duration = Duration::from_secs(20);
const API_MAJOR: u32 = 1;
const API_MINOR: u32 = 10;

/// Entity description from ListEntities.
#[derive(Debug, Clone, PartialEq)]
pub enum Info {
    BinarySensor(ListEntitiesBinarySensorResponse),
    Sensor(ListEntitiesSensorResponse),
    TextSensor(ListEntitiesTextSensorResponse),
    Switch(ListEntitiesSwitchResponse),
    Light(ListEntitiesLightResponse),
    Fan(ListEntitiesFanResponse),
    Cover(ListEntitiesCoverResponse),
    Button(ListEntitiesButtonResponse),
    Number(ListEntitiesNumberResponse),
    Select(ListEntitiesSelectResponse),
    Lock(ListEntitiesLockResponse),
    Climate(ListEntitiesClimateResponse),
    Update(ListEntitiesUpdateResponse),
}

macro_rules! each_info {
    ($self:expr, $i:ident => $e:expr) => {
        match $self {
            Info::BinarySensor($i) => $e,
            Info::Sensor($i) => $e,
            Info::TextSensor($i) => $e,
            Info::Switch($i) => $e,
            Info::Light($i) => $e,
            Info::Fan($i) => $e,
            Info::Cover($i) => $e,
            Info::Button($i) => $e,
            Info::Number($i) => $e,
            Info::Select($i) => $e,
            Info::Lock($i) => $e,
            Info::Climate($i) => $e,
            Info::Update($i) => $e,
        }
    };
}

/// Decode a ListEntities* message. `None`: not an entity type we support.
pub fn decode_list(ty: u16, data: &[u8]) -> Option<Result<Info>> {
    fn d<M: Message + Default>(data: &[u8], f: fn(M) -> Info) -> Result<Info> {
        M::decode(data).map(f).map_err(|e| anyhow!("decode: {e}"))
    }
    Some(match ty {
        id::LIST_BINARY_SENSOR => d(data, Info::BinarySensor),
        id::LIST_SENSOR => d(data, Info::Sensor),
        id::LIST_TEXT_SENSOR => d(data, Info::TextSensor),
        id::LIST_SWITCH => d(data, Info::Switch),
        id::LIST_LIGHT => d(data, Info::Light),
        id::LIST_FAN => d(data, Info::Fan),
        id::LIST_COVER => d(data, Info::Cover),
        id::LIST_BUTTON => d(data, Info::Button),
        id::LIST_NUMBER => d(data, Info::Number),
        id::LIST_SELECT => d(data, Info::Select),
        id::LIST_LOCK => d(data, Info::Lock),
        id::LIST_CLIMATE => d(data, Info::Climate),
        id::LIST_UPDATE => d(data, Info::Update),
        _ => return None,
    })
}

/// The `object_id` of an entity whose firmware does not send one (ESPHome 2026+), by ESPHome's own
/// rule, so that entities keep their identity when a board is updated from older firmware.
fn derived_object_id(name: &str, dev: &DeviceInfoResponse) -> String {
    let name = [name, &dev.friendly_name, &dev.name].into_iter().find(|n| !n.is_empty()).unwrap_or_default();
    name.chars().map(|c| c.to_ascii_lowercase()).map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

fn f32_val(v: f32) -> f64 {
    // f32 Display is the shortest round-trip form ("0.1", not 0.100000001).
    format!("{v}").parse().unwrap_or(f64::from(v))
}

fn light_mode_name(m: i32) -> &'static str {
    if m & cap::RGB != 0 {
        if m & cap::COLD_WARM_WHITE != 0 {
            "rgbww"
        } else if m & cap::WHITE != 0 {
            "rgbw"
        } else {
            "rgb"
        }
    } else if m & (cap::COLOR_TEMPERATURE | cap::COLD_WARM_WHITE) != 0 {
        "color_temp"
    } else if m & cap::WHITE != 0 {
        "white"
    } else if m & cap::BRIGHTNESS != 0 {
        "brightness"
    } else {
        "onoff"
    }
}

impl Info {
    pub fn domain(&self) -> &'static str {
        match self {
            Info::BinarySensor(_) => "binary_sensor",
            Info::Sensor(_) | Info::TextSensor(_) => "sensor",
            Info::Switch(_) => "switch",
            Info::Light(_) => "light",
            Info::Fan(_) => "fan",
            Info::Cover(_) => "cover",
            Info::Button(_) => "button",
            Info::Number(_) => "number",
            Info::Select(_) => "select",
            Info::Lock(_) => "lock",
            Info::Climate(_) => "climate",
            Info::Update(_) => "update",
        }
    }
    /// ESPHome platform name (for unique ids).
    fn platform(&self) -> &'static str {
        match self {
            Info::TextSensor(_) => "text_sensor",
            other => other.domain(),
        }
    }
    pub fn key(&self) -> u32 {
        each_info!(self, i => i.key)
    }
    pub fn name(&self) -> &str {
        each_info!(self, i => &i.name)
    }
    pub fn object_id(&self) -> &str {
        each_info!(self, i => &i.object_id)
    }
    fn disabled_by_default(&self) -> bool {
        each_info!(self, i => i.disabled_by_default)
    }
    fn entity_category(&self) -> i32 {
        each_info!(self, i => i.entity_category)
    }
    fn icon(&self) -> &str {
        each_info!(self, i => &i.icon)
    }

    fn light_modes(l: &ListEntitiesLightResponse) -> Vec<i32> {
        if !l.supported_color_modes.is_empty() {
            return l.supported_color_modes.clone();
        }
        let mut m = cap::ON_OFF;
        if l.legacy_supports_brightness {
            m |= cap::BRIGHTNESS;
        }
        if l.legacy_supports_rgb {
            m |= cap::RGB;
        }
        if l.legacy_supports_color_temperature {
            m |= cap::COLOR_TEMPERATURE;
        }
        vec![m]
    }

    /// Attributes that come from the entity description.
    pub fn static_attrs(&self, friendly: &str) -> Attributes {
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(friendly));
        let icon = self.icon();
        if !icon.is_empty() {
            a.insert("icon".into(), json!(icon.strip_prefix("mdi:").unwrap_or(icon)));
        }
        match self.entity_category() {
            1 => {
                a.insert("entity_category".into(), json!("config"));
            }
            2 => {
                a.insert("entity_category".into(), json!("diagnostic"));
            }
            _ => {}
        }
        let mut put = |k: &str, v: &str| {
            if !v.is_empty() {
                a.insert(k.into(), json!(v));
            }
        };
        match self {
            Info::BinarySensor(i) => put("device_class", &i.device_class),
            Info::TextSensor(i) => put("device_class", &i.device_class),
            Info::Switch(i) => put("device_class", &i.device_class),
            Info::Button(i) => put("device_class", &i.device_class),
            Info::Update(i) => {
                put("device_class", if i.device_class.is_empty() { "firmware" } else { &i.device_class });
                if !a.contains_key("entity_category") {
                    a.insert("entity_category".into(), json!("config"));
                }
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            Info::Cover(i) => {
                put("device_class", &i.device_class);
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            Info::Sensor(i) => {
                put("device_class", &i.device_class);
                put("unit_of_measurement", &i.unit_of_measurement);
                match i.state_class {
                    1 => put("state_class", "measurement"),
                    2 => put("state_class", "total_increasing"),
                    3 => put("state_class", "total"),
                    _ => {}
                }
            }
            Info::Number(i) => {
                put("device_class", &i.device_class);
                put("unit_of_measurement", &i.unit_of_measurement);
                a.insert("min".into(), json!(f32_val(i.min_value)));
                a.insert("max".into(), json!(f32_val(i.max_value)));
                a.insert("step".into(), json!(if i.step > 0.0 { f32_val(i.step) } else { 1.0 }));
                a.insert(
                    "mode".into(),
                    json!(match i.mode {
                        1 => "box",
                        2 => "slider",
                        _ => "auto",
                    }),
                );
            }
            Info::Select(i) => {
                a.insert("options".into(), json!(i.options));
            }
            Info::Light(l) => {
                let modes = Self::light_modes(l);
                let mut names: Vec<&str> = vec![];
                for m in &modes {
                    let n = light_mode_name(*m);
                    if !names.contains(&n) {
                        names.push(n);
                    }
                }
                if let [only] = names.as_slice() {
                    // Fixed color mode until the first state arrives.
                    a.insert("color_mode".into(), json!(only));
                }
                a.insert("supported_color_modes".into(), json!(names));
                a.insert("supported_features".into(), json!(self.supported_features()));
                if modes.iter().any(|m| m & (cap::COLOR_TEMPERATURE | cap::COLD_WARM_WHITE) != 0) && l.min_mireds > 0.0 && l.max_mireds > 0.0 {
                    a.insert("min_color_temp_kelvin".into(), json!(mired_to_kelvin(f64::from(l.max_mireds)).round() as i64));
                    a.insert("max_color_temp_kelvin".into(), json!(mired_to_kelvin(f64::from(l.min_mireds)).round() as i64));
                }
                if !l.effects.is_empty() {
                    a.insert("effect_list".into(), json!(l.effects));
                }
            }
            Info::Fan(f) => {
                if f.supports_speed && f.supported_speed_count > 0 {
                    a.insert("percentage_step".into(), json!(100.0 / f64::from(f.supported_speed_count)));
                }
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            Info::Climate(c) => {
                let modes: Vec<&str> = c.supported_modes.iter().map(|m| climate_mode_name(*m)).collect();
                a.insert("hvac_modes".into(), json!(modes));
                a.insert("min_temp".into(), json!(f32_val(c.visual_min_temperature)));
                a.insert("max_temp".into(), json!(f32_val(c.visual_max_temperature)));
                a.insert(
                    "target_temp_step".into(),
                    json!(if c.visual_target_temperature_step > 0.0 { f32_val(c.visual_target_temperature_step) } else { 0.5 }),
                );
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            Info::Lock(_) => {}
        }
        a
    }

    /// HA `supported_features` for the entity, limited to what the native API
    /// messages in `proto.rs` can actually command (no flash, fan presets,
    /// climate fan/swing/preset/humidity: those fields aren't modelled).
    pub fn supported_features(&self) -> u64 {
        match self {
            Info::Light(l) => {
                use features::light as f;
                let mut x = 0;
                if Self::light_modes(l).iter().any(|m| m & cap::BRIGHTNESS != 0) {
                    x |= f::TRANSITION;
                }
                if !l.effects.is_empty() {
                    x |= f::EFFECT;
                }
                x
            }
            Info::Fan(i) => {
                use features::fan as f;
                let mut x = f::TURN_ON | f::TURN_OFF;
                if i.supports_speed {
                    x |= f::SET_SPEED;
                }
                if i.supports_oscillation {
                    x |= f::OSCILLATE;
                }
                if i.supports_direction {
                    x |= f::DIRECTION;
                }
                x
            }
            Info::Cover(i) => {
                use features::cover as f;
                let mut x = f::OPEN | f::CLOSE;
                if i.supports_stop {
                    x |= f::STOP;
                }
                if i.supports_position {
                    x |= f::SET_POSITION;
                }
                if i.supports_tilt {
                    x |= f::OPEN_TILT | f::CLOSE_TILT | f::SET_TILT_POSITION;
                    if i.supports_stop {
                        x |= f::STOP_TILT;
                    }
                }
                x
            }
            Info::Update(_) => crate::core::firmware::feat::INSTALL | crate::core::firmware::feat::PROGRESS,
            Info::Climate(c) => {
                use features::climate as f;
                let mut x = if c.supports_two_point_target_temperature { f::TARGET_TEMPERATURE_RANGE } else { f::TARGET_TEMPERATURE };
                let modes: Vec<&str> = c.supported_modes.iter().map(|m| climate_mode_name(*m)).collect();
                if modes.contains(&"off") {
                    x |= f::TURN_OFF;
                }
                if modes.iter().any(|m| *m != "off") {
                    x |= f::TURN_ON;
                }
                x
            }
            _ => 0,
        }
    }
}

/// A decoded state message.
#[derive(Debug, Clone, PartialEq)]
pub enum StateMsg {
    BinarySensor(BinarySensorStateResponse),
    Sensor(SensorStateResponse),
    TextSensor(TextSensorStateResponse),
    Switch(SwitchStateResponse),
    Light(LightStateResponse),
    Fan(FanStateResponse),
    Cover(CoverStateResponse),
    Number(NumberStateResponse),
    Select(SelectStateResponse),
    Lock(LockStateResponse),
    Climate(ClimateStateResponse),
    Update(UpdateStateResponse),
}

pub fn decode_state(ty: u16, data: &[u8]) -> Option<Result<StateMsg>> {
    fn d<M: Message + Default>(data: &[u8], f: fn(M) -> StateMsg) -> Result<StateMsg> {
        M::decode(data).map(f).map_err(|e| anyhow!("decode: {e}"))
    }
    Some(match ty {
        id::BINARY_SENSOR_STATE => d(data, StateMsg::BinarySensor),
        id::SENSOR_STATE => d(data, StateMsg::Sensor),
        id::TEXT_SENSOR_STATE => d(data, StateMsg::TextSensor),
        id::SWITCH_STATE => d(data, StateMsg::Switch),
        id::LIGHT_STATE => d(data, StateMsg::Light),
        id::FAN_STATE => d(data, StateMsg::Fan),
        id::COVER_STATE => d(data, StateMsg::Cover),
        id::NUMBER_STATE => d(data, StateMsg::Number),
        id::SELECT_STATE => d(data, StateMsg::Select),
        id::LOCK_STATE => d(data, StateMsg::Lock),
        id::CLIMATE_STATE => d(data, StateMsg::Climate),
        id::UPDATE_STATE => d(data, StateMsg::Update),
        _ => return None,
    })
}

impl StateMsg {
    pub fn key(&self) -> u32 {
        match self {
            StateMsg::BinarySensor(m) => m.key,
            StateMsg::Sensor(m) => m.key,
            StateMsg::TextSensor(m) => m.key,
            StateMsg::Switch(m) => m.key,
            StateMsg::Light(m) => m.key,
            StateMsg::Fan(m) => m.key,
            StateMsg::Cover(m) => m.key,
            StateMsg::Number(m) => m.key,
            StateMsg::Select(m) => m.key,
            StateMsg::Lock(m) => m.key,
            StateMsg::Climate(m) => m.key,
            StateMsg::Update(m) => m.key,
        }
    }
}

fn on_off(b: bool) -> String {
    if b { "on" } else { "off" }.into()
}

/// (state, attributes) for an entity after a state message. `None` if the
/// message type does not belong to the entity.
pub fn render_state(info: &Info, msg: &StateMsg, friendly: &str) -> Option<(String, Attributes)> {
    let mut a = info.static_attrs(friendly);
    let st = match (info, msg) {
        (Info::BinarySensor(_), StateMsg::BinarySensor(m)) => {
            if m.missing_state {
                STATE_UNKNOWN.into()
            } else {
                on_off(m.state)
            }
        }
        (Info::Sensor(i), StateMsg::Sensor(m)) => {
            if m.missing_state || !m.state.is_finite() {
                STATE_UNKNOWN.into()
            } else {
                let dec = i.accuracy_decimals.clamp(0, 6) as usize;
                let s = format!("{:.*}", dec, f64::from(m.state));
                if s == "-0" || s.starts_with("-0.") && s[3..].chars().all(|c| c == '0') {
                    s.trim_start_matches('-').to_owned()
                } else {
                    s
                }
            }
        }
        (Info::TextSensor(_), StateMsg::TextSensor(m)) => {
            if m.missing_state {
                STATE_UNKNOWN.into()
            } else {
                m.state.clone()
            }
        }
        (Info::Switch(_), StateMsg::Switch(m)) => on_off(m.state),
        (Info::Light(_), StateMsg::Light(m)) => {
            let mode = if m.color_mode != 0 { m.color_mode } else { cap::ON_OFF | cap::BRIGHTNESS };
            a.insert("color_mode".into(), json!(light_mode_name(mode)));
            if m.state {
                if mode & cap::BRIGHTNESS != 0 {
                    a.insert("brightness".into(), json!((f64::from(m.brightness) * 255.0).round().clamp(0.0, 255.0) as i64));
                }
                if mode & cap::RGB != 0 {
                    let c = |v: f32| (f64::from(v) * 255.0).round().clamp(0.0, 255.0) as i64;
                    a.insert("rgb_color".into(), json!([c(m.red), c(m.green), c(m.blue)]));
                }
                if mode & (cap::COLOR_TEMPERATURE | cap::COLD_WARM_WHITE) != 0 && m.color_temperature > 0.0 {
                    a.insert("color_temp_kelvin".into(), json!(mired_to_kelvin(f64::from(m.color_temperature)).round() as i64));
                }
                if !m.effect.is_empty() && m.effect != "None" {
                    a.insert("effect".into(), json!(m.effect));
                }
            }
            on_off(m.state)
        }
        (Info::Fan(i), StateMsg::Fan(m)) => {
            if i.supports_speed && i.supported_speed_count > 0 {
                let pct = if m.state { (f64::from(m.speed_level) / f64::from(i.supported_speed_count) * 100.0).round().clamp(0.0, 100.0) } else { 0.0 };
                a.insert("percentage".into(), json!(pct as i64));
            }
            if i.supports_oscillation {
                a.insert("oscillating".into(), json!(m.oscillating));
            }
            if i.supports_direction {
                a.insert("direction".into(), json!(if m.direction == 1 { "reverse" } else { "forward" }));
            }
            if !m.preset_mode.is_empty() {
                a.insert("preset_mode".into(), json!(m.preset_mode));
            }
            on_off(m.state)
        }
        (Info::Cover(i), StateMsg::Cover(m)) => {
            if i.supports_position {
                a.insert("current_position".into(), json!((f64::from(m.position) * 100.0).round().clamp(0.0, 100.0) as i64));
            }
            if i.supports_tilt {
                a.insert("current_tilt_position".into(), json!((f64::from(m.tilt) * 100.0).round().clamp(0.0, 100.0) as i64));
            }
            match m.current_operation {
                1 => "opening".into(),
                2 => "closing".into(),
                _ if m.position > 0.0 => "open".into(),
                _ => "closed".into(),
            }
        }
        (Info::Number(_), StateMsg::Number(m)) => {
            if m.missing_state || !m.state.is_finite() {
                STATE_UNKNOWN.into()
            } else {
                super::demo::fmt_num(f32_val(m.state))
            }
        }
        (Info::Select(_), StateMsg::Select(m)) => {
            if m.missing_state {
                STATE_UNKNOWN.into()
            } else {
                m.state.clone()
            }
        }
        (Info::Lock(_), StateMsg::Lock(m)) => match m.state {
            1 => "locked",
            2 => "unlocked",
            3 => "jammed",
            4 => "locking",
            5 => "unlocking",
            _ => STATE_UNKNOWN,
        }
        .into(),
        (Info::Update(_), StateMsg::Update(m)) => {
            let opt = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
            let mut features = info.supported_features();
            if !m.release_summary.is_empty() {
                features |= crate::core::firmware::feat::RELEASE_NOTES;
            }
            let fw = crate::core::firmware::Firmware {
                installed: opt(&m.current_version),
                latest: opt(&m.latest_version).or_else(|| opt(&m.current_version)),
                title: opt(&m.title),
                release_summary: opt(&m.release_summary),
                release_url: opt(&m.release_url),
                in_progress: m.in_progress,
                percentage: (m.in_progress && m.has_progress).then(|| f32_val(m.progress)),
                features,
            };
            a.extend(fw.attributes(None));
            info.static_attrs(friendly).into_iter().filter(|(k, _)| k == "device_class" || k == "entity_category").for_each(|(k, v)| {
                a.insert(k, v);
            });
            if m.missing_state { STATE_UNKNOWN } else { fw.state(None) }.into()
        }
        (Info::Climate(i), StateMsg::Climate(m)) => {
            if i.supports_current_temperature && m.current_temperature.is_finite() {
                a.insert("current_temperature".into(), json!(f32_val(m.current_temperature)));
            }
            if i.supports_two_point_target_temperature {
                a.insert("target_temp_low".into(), json!(f32_val(m.target_temperature_low)));
                a.insert("target_temp_high".into(), json!(f32_val(m.target_temperature_high)));
            } else if m.target_temperature.is_finite() {
                a.insert("temperature".into(), json!(f32_val(m.target_temperature)));
            }
            if i.supports_action {
                a.insert("hvac_action".into(), json!(climate_action_name(m.action)));
            }
            climate_mode_name(m.mode).into()
        }
        _ => return None,
    };
    Some((st, a))
}

/// Build the command message for an entity service call.
pub fn build_command(info: &Info, service: &str, data: &Map<String, Value>, current: Option<&State>) -> Result<(u16, Vec<u8>)> {
    let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let key = info.key();
    Ok(match (info, service) {
        (Info::Switch(_), "turn_on" | "turn_off") => (id::SWITCH_COMMAND, enc(&SwitchCommandRequest { key, state: service == "turn_on" })),
        (Info::Light(_), "turn_off") => {
            let mut c = LightCommandRequest { key, has_state: true, state: false, ..Default::default() };
            if let Some(t) = num("transition") {
                c.has_transition_length = true;
                c.transition_length = (t.max(0.0) * 1000.0).round() as u32;
            }
            (id::LIGHT_COMMAND, enc(&c))
        }
        (Info::Light(_), "turn_on") => {
            let cur = current.filter(|s| s.state == "on").and_then(|s| s.attributes.get("brightness")?.as_f64()).map(|b| b.round().clamp(0.0, 255.0) as u8);
            let l = LightCmd::parse(service, data, cur)?;
            let mut c = LightCommandRequest { key, has_state: true, state: l.on, ..Default::default() };
            if l.on {
                if let Some(b) = l.level {
                    c.has_brightness = true;
                    c.brightness = b as f32;
                }
                if let Some([r, g, b]) = l.rgb {
                    let ch = |v: u8| (f64::from(v) / 255.0) as f32;
                    c.has_rgb = true;
                    (c.red, c.green, c.blue) = (ch(r), ch(g), ch(b));
                }
                if let Some(k) = l.kelvin {
                    c.has_color_temperature = true;
                    c.color_temperature = kelvin_to_mired(f64::from(k)) as f32;
                }
                if let Some(e) = l.effect {
                    c.has_effect = true;
                    c.effect = e;
                }
            }
            if let Some(t) = l.transition {
                c.has_transition_length = true;
                c.transition_length = (t * 1000.0).round() as u32;
            }
            (id::LIGHT_COMMAND, enc(&c))
        }
        (Info::Fan(f), "turn_on" | "turn_off" | "set_percentage" | "oscillate" | "set_direction") => {
            let mut c = FanCommandRequest { key, ..Default::default() };
            match service {
                "turn_off" => {
                    c.has_state = true;
                }
                "oscillate" => {
                    c.has_oscillating = true;
                    c.oscillating = data.get("oscillating").and_then(Value::as_bool).ok_or_else(|| anyhow!("oscillating required"))?;
                }
                "set_direction" => {
                    c.has_direction = true;
                    c.direction = match data.get("direction").and_then(Value::as_str) {
                        Some("reverse") => 1,
                        Some("forward") => 0,
                        _ => bail!("direction must be forward or reverse"),
                    };
                }
                _ => {
                    let pct = num("percentage");
                    c.has_state = true;
                    c.state = pct.is_none_or(|p| p > 0.0) || service == "turn_on" && pct.is_none();
                    if let Some(p) = pct.filter(|p| *p > 0.0) {
                        if f.supported_speed_count > 0 {
                            c.has_speed_level = true;
                            c.speed_level =
                                ((p.clamp(0.0, 100.0) / 100.0 * f64::from(f.supported_speed_count)).ceil() as i32).clamp(1, f.supported_speed_count);
                        }
                    }
                }
            }
            (id::FAN_COMMAND, enc(&c))
        }
        (
            Info::Cover(_),
            "open_cover"
            | "close_cover"
            | "stop_cover"
            | "set_cover_position"
            | "open_cover_tilt"
            | "close_cover_tilt"
            | "set_cover_tilt_position"
            | "stop_cover_tilt",
        ) => {
            let mut c = CoverCommandRequest { key, ..Default::default() };
            match service {
                "open_cover" | "close_cover" => {
                    c.has_position = true;
                    c.position = if service == "open_cover" { 1.0 } else { 0.0 };
                }
                "stop_cover" | "stop_cover_tilt" => c.stop = true,
                "set_cover_position" => {
                    c.has_position = true;
                    c.position = (num("position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0) / 100.0) as f32;
                }
                "open_cover_tilt" | "close_cover_tilt" => {
                    c.has_tilt = true;
                    c.tilt = if service == "open_cover_tilt" { 1.0 } else { 0.0 };
                }
                _ => {
                    c.has_tilt = true;
                    c.tilt = (num("tilt_position").ok_or_else(|| anyhow!("tilt_position required"))?.clamp(0.0, 100.0) / 100.0) as f32;
                }
            }
            (id::COVER_COMMAND, enc(&c))
        }
        (Info::Button(_), "press") => (id::BUTTON_COMMAND, enc(&ButtonCommandRequest { key })),
        (Info::Number(n), "set_value") => {
            let v = num("value").ok_or_else(|| anyhow!("value required"))?;
            let (min, max) = (f64::from(n.min_value), f64::from(n.max_value));
            if max > min && (v < min - 1e-9 || v > max + 1e-9) {
                bail!("value {v} out of range [{}, {}]", f32_val(n.min_value), f32_val(n.max_value));
            }
            (id::NUMBER_COMMAND, enc(&NumberCommandRequest { key, state: v as f32 }))
        }
        (Info::Select(s), "select_option") => {
            let o = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
            if !s.options.is_empty() && !s.options.iter().any(|x| x == o) {
                bail!("invalid option '{o}'");
            }
            (id::SELECT_COMMAND, enc(&SelectCommandRequest { key, state: o.to_owned() }))
        }
        (Info::Lock(l), "lock" | "unlock" | "open") => {
            if service == "open" && !l.supports_open {
                bail!("lock does not support open");
            }
            let code = data.get("code").and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_i64().map(|i| i.to_string())));
            let command = match service {
                "unlock" => 0,
                "lock" => 1,
                _ => 2,
            };
            (id::LOCK_COMMAND, enc(&LockCommandRequest { key, command, has_code: code.is_some(), code: code.unwrap_or_default() }))
        }
        (Info::Climate(c), "set_hvac_mode" | "turn_on" | "turn_off" | "set_temperature") => {
            let mut cmd = ClimateCommandRequest { key, ..Default::default() };
            let mode = match service {
                "turn_off" => Some("off".to_owned()),
                "turn_on" => {
                    let last = current.and_then(|s| s.attributes.get("last_hvac_mode").and_then(Value::as_str).map(str::to_owned));
                    let supported: Vec<&str> = c.supported_modes.iter().map(|m| climate_mode_name(*m)).collect();
                    Some(
                        last.filter(|l| supported.contains(&l.as_str()))
                            .or_else(|| ["heat", "heat_cool", "auto", "cool"].iter().find(|m| supported.contains(m)).map(|s| (*s).to_owned()))
                            .unwrap_or_else(|| "heat".into()),
                    )
                }
                _ => data.get("hvac_mode").and_then(Value::as_str).map(str::to_owned),
            };
            if service == "set_hvac_mode" && mode.is_none() {
                bail!("hvac_mode required");
            }
            if let Some(m) = mode {
                cmd.has_mode = true;
                cmd.mode = climate_mode_from(&m).ok_or_else(|| anyhow!("unknown hvac_mode '{m}'"))?;
            }
            if service == "set_temperature" {
                if let Some(t) = num("temperature") {
                    cmd.has_target_temperature = true;
                    cmd.target_temperature = t as f32;
                }
                if let Some(t) = num("target_temp_low") {
                    cmd.has_target_temperature_low = true;
                    cmd.target_temperature_low = t as f32;
                }
                if let Some(t) = num("target_temp_high") {
                    cmd.has_target_temperature_high = true;
                    cmd.target_temperature_high = t as f32;
                }
                if !(cmd.has_target_temperature || cmd.has_target_temperature_low || cmd.has_target_temperature_high) {
                    bail!("temperature required");
                }
            }
            (id::CLIMATE_COMMAND, enc(&cmd))
        }
        (Info::Update(_), "install") => (id::UPDATE_COMMAND, enc(&UpdateCommandRequest { key, command: 1 })),
        (i, s) => bail!("{}.{s} not supported by ESPHome entity", i.domain()),
    })
}

// ---------------------------------------------------------------------------
// connection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Config {
    host: String,
    port: u16,
    password: Option<String>,
    psk: Option<[u8; 32]>,
    name: Option<String>,
    /// Room (area id) chosen when the board was added (`Some("")`: none); else the one named in its firmware.
    /// Only for a board Alfred does not know yet: after that its room is the device's.
    area: Option<String>,
    uses: setup::Use,
    /// Its touch screen.
    panel: panel::Wanted,
}

impl Config {
    fn from_options(o: &Map<String, Value>) -> Result<Self> {
        let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        let on = |k: &str| o.get(k).is_none_or(|v| v.as_bool().unwrap_or(false));
        let host = s("host").ok_or_else(|| anyhow!("host is required"))?;
        if host.contains('/') {
            bail!("host must be a hostname or IP");
        }
        let port = o.get("port").and_then(|p| p.as_f64().or_else(|| p.as_str()?.parse().ok())).map(|p| p as u16).filter(|p| *p > 0).unwrap_or(6053);
        Ok(Self {
            host,
            port,
            password: s("password"),
            psk: s("encryption_key").map(|k| frame::parse_psk(&k)).transpose()?,
            name: s("name"),
            area: o.get("area").and_then(Value::as_str).map(str::to_owned),
            uses: setup::Use { presence: on("presence"), voice: on("voice"), bluetooth: on("bluetooth"), screen: on("screen"), entities: on("entities") },
            panel: panel::Wanted {
                tiles: setup::tiles_of(o),
                // Saved ones are valid; one written by hand that is not must not stop the board.
                layout: layout::Layout::of(o.get("layout")).ok().flatten(),
                wake: o.get("screen_wake") == Some(&json!(true)),
                screen: setup::screen_of(o).unwrap_or_default(),
            },
        })
    }
}

/// What a board is known by: its MAC, or its address when it does not tell one.
fn board_mac(dev: &DeviceInfoResponse, cfg: &Config) -> String {
    if dev.mac_address.is_empty() {
        format!("{}:{}", cfg.host, cfg.port)
    } else {
        dev.mac_address.to_lowercase()
    }
}

struct Ent {
    info: Info,
    entity_id: String,
    friendly: String,
}

#[derive(Default)]
struct Inner {
    ents: HashMap<u32, Ent>,
    by_entity: HashMap<String, u32>,
}

struct Shared {
    hub: Arc<Hub>,
    entry_id: String,
    cfg: Config,
    inner: Mutex<Inner>,
    writer: tokio::sync::Mutex<Option<FrameWriter<OwnedWriteHalf>>>,
    connected: AtomicBool,
    me: Weak<Shared>,
    /// Voice assistant satellite (devices with the voice_assistant component).
    satellite: Mutex<Option<Arc<voice::Satellite>>>,
    /// Touch screen with device tiles, while connected.
    panel: Mutex<Option<Arc<panel::Panel>>>,
    /// It plays sounds of its own, one of them when it starts to listen.
    sounds: AtomicBool,
    /// Bluetooth proxy: (scanner id, feature flags).
    ble_scanner: Mutex<Option<(String, u32)>>,
    /// Alfred's own firmware on it: version and updates.
    firmware: Mutex<firmware::Slot>,
    /// Where it takes updates ([`ota::PORT`]; another one in tests).
    ota_port: u16,
}

/// Aborts a task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Reader = FrameReader<BufReader<OwnedReadHalf>>;
type Writer = FrameWriter<OwnedWriteHalf>;

fn time_now() -> Vec<u8> {
    enc(&GetTimeResponse { epoch_seconds: u32::try_from(chrono::Utc::now().timestamp()).unwrap_or(0) })
}

/// Wait for a message of type `want`, answering pings and questions about the time meanwhile.
/// (A board asks for the time as soon as it is connected, then only every 15 minutes.)
async fn expect(r: &mut Reader, w: &mut Writer, want: u16) -> Result<Vec<u8>> {
    let fut = async {
        loop {
            let (t, d) = r.recv().await?;
            match t {
                t if t == want => return Ok(d),
                id::PING_REQUEST => w.send(id::PING_RESPONSE, &[]).await?,
                id::GET_TIME_REQUEST => w.send(id::GET_TIME_RESPONSE, &time_now()).await?,
                id::DISCONNECT_REQUEST => {
                    let _ = w.send(id::DISCONNECT_RESPONSE, &[]).await;
                    bail!("device closed the connection");
                }
                // Not waited for: see `open`.
                id::CONNECT_RESPONSE if decode::<ConnectResponse>(&d)?.invalid_password => bail!("invalid password"),
                _ => {}
            }
        }
    };
    tokio::time::timeout(STEP_TIMEOUT, fut).await.map_err(|_| anyhow!("timeout waiting for message {want}"))?
}

fn decode<M: Message + Default>(d: &[u8]) -> Result<M> {
    M::decode(d).map_err(|e| anyhow!("decode: {e}"))
}

/// A board that answered: the connection, what it is and what it has.
struct Opened {
    r: Reader,
    w: Writer,
    dev: DeviceInfoResponse,
    list: Vec<Info>,
    actions: Vec<ListEntitiesServicesResponse>,
}

/// Connect, sign in and read what the board is and has.
async fn open(cfg: &Config) -> Result<Opened> {
    let mut stream =
        tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((cfg.host.as_str(), cfg.port))).await.map_err(|_| anyhow!("connect timeout"))??;
    stream.set_nodelay(true)?;
    let codec = match &cfg.psk {
        Some(psk) => {
            let (ts, _) = tokio::time::timeout(STEP_TIMEOUT, frame::client_handshake(&mut stream, psk)).await.map_err(|_| anyhow!("handshake timeout"))??;
            Codec::Noise(Arc::new(ts))
        }
        None => Codec::Plain,
    };
    let (rh, wh) = stream.into_split();
    let mut r = FrameReader::new(BufReader::new(rh), codec.clone());
    let mut w = FrameWriter::new(wh, codec);

    w.send(id::HELLO_REQUEST, &enc(&HelloRequest { client_info: "Alfred".into(), api_version_major: API_MAJOR, api_version_minor: API_MINOR })).await?;
    let hello: HelloResponse = decode(&expect(&mut r, &mut w, id::HELLO_RESPONSE).await?)?;
    if hello.api_version_major > API_MAJOR {
        bail!("device API version {}.{} is not supported", hello.api_version_major, hello.api_version_minor);
    }
    w.send(id::CONNECT_REQUEST, &enc(&ConnectRequest { password: cfg.password.clone().unwrap_or_default() })).await?;
    // ESPHome 2026.1 removed the password and ignores this message; older firmware answers it
    // before anything sent after it, so a wrong password shows up in the next `expect`.
    w.send(id::DEVICE_INFO_REQUEST, &[]).await?;
    let dev: DeviceInfoResponse = decode(&expect(&mut r, &mut w, id::DEVICE_INFO_RESPONSE).await?)?;
    w.send(id::LIST_ENTITIES_REQUEST, &[]).await?;
    let (mut list, mut actions) = (vec![], vec![]);
    let collect = async {
        loop {
            let (t, d) = r.recv().await?;
            match t {
                id::LIST_DONE => return Ok::<_, anyhow::Error>(()),
                id::PING_REQUEST => w.send(id::PING_RESPONSE, &[]).await?,
                id::GET_TIME_REQUEST => w.send(id::GET_TIME_RESPONSE, &time_now()).await?,
                id::LIST_SERVICES => actions.push(decode(&d)?),
                t => match decode_list(t, &d) {
                    Some(Ok(i)) => list.push(i),
                    Some(Err(e)) => tracing::debug!("esphome: bad entity description {t}: {e:#}"),
                    None => {}
                },
            }
        }
    };
    tokio::time::timeout(STEP_TIMEOUT, collect).await.map_err(|_| anyhow!("timeout listing entities"))??;
    Ok(Opened { r, w, dev, list, actions })
}

impl Shared {
    async fn send(&self, ty: u16, data: &[u8]) -> Result<()> {
        let mut g = self.writer.lock().await;
        let w = g.as_mut().ok_or_else(|| anyhow!("ESPHome device not connected"))?;
        tokio::time::timeout(Duration::from_secs(10), w.send(ty, data)).await.map_err(|_| anyhow!("write timeout"))?
    }

    fn mark_unavailable(&self) {
        let mut ids: Vec<String> = self.inner.lock().ents.values().map(|e| e.entity_id.clone()).collect();
        {
            // It restarts during an update: the progress stays.
            let f = self.firmware.lock();
            if !f.busy() && !f.entity_id.is_empty() {
                ids.push(f.entity_id.clone());
            }
        }
        for id in ids {
            if let Some(s) = self.hub.states.get(&id) {
                self.hub.set_state(&id, STATE_UNAVAILABLE, s.attributes, Context::new());
            }
        }
    }

    /// Register the device and its entities after ListEntities.
    fn register(&self, dev: &DeviceInfoResponse, list: Vec<Info>) {
        let hub = &self.hub;
        let mac = board_mac(dev, &self.cfg);
        let dev_name = self.cfg.name.clone().or_else(|| Some(dev.friendly_name.clone()).filter(|s| !s.is_empty())).unwrap_or_else(|| dev.name.clone());
        let (manufacturer, model) = match dev.project_name.split_once('.') {
            Some((m, p)) => (m.to_owned(), p.to_owned()),
            None => (if dev.manufacturer.is_empty() { "Espressif".to_owned() } else { dev.manufacturer.clone() }, dev.model.clone()),
        };
        let mut sw = format!("ESPHome {}", dev.esphome_version);
        if !dev.project_version.is_empty() {
            sw = format!("{} ({sw})", dev.project_version);
        }
        let device_id = format!("esphome_{}", slugify(&mac));
        let area_id = match hub.registry.device(&device_id) {
            Some(known) => known.area_id,
            None => match &self.cfg.area {
                Some(id) => hub.registry.area(id).map(|a| a.id),
                None => Some(&dev.suggested_area).filter(|a| !a.is_empty()).map(|a| hub.registry.ensure_area(a).id),
            },
        };
        let device = hub.registry.upsert_device(Device {
            id: device_id,
            name: dev_name.clone(),
            manufacturer: Some(manufacturer),
            model: Some(model).filter(|m| !m.is_empty()),
            sw_version: Some(sw),
            area_id,
            platform: "esphome".into(),
            identifiers: vec![mac.clone()],
            ..Default::default()
        });

        let owner: Arc<dyn EntityOwner> = Arc::new(EsphomeOwner(self.me.clone()));
        let mut new_inner = Inner::default();
        let mut derived_ids = HashSet::new();
        let uses = self.cfg.uses;
        let presence = setup::Abilities::of(dev, &list, &[]).presence;
        for info in list {
            let wanted = uses.entities || (uses.presence && presence && setup::is_presence(&info));
            if !wanted {
                continue;
            }
            let friendly = if info.name().is_empty() {
                dev_name.clone()
            } else if info.name().starts_with(&dev_name) {
                info.name().to_owned()
            } else {
                format!("{dev_name} {}", info.name())
            };
            let mut uid = format!("{mac}-{}-{}", info.platform(), info.object_id());
            if info.object_id().is_empty() {
                uid.push_str(&derived_object_id(info.name(), dev));
                // Different names can reduce to the same id (any non-Latin letter becomes `_`).
                if !derived_ids.insert(uid.clone()) {
                    uid = format!("{uid}-{}", info.key());
                }
            }
            let is_new = hub.registry.entity_by_unique_id("esphome", &uid).is_none();
            let entity_id = hub.register_entity("esphome", Some(&uid), info.domain(), &friendly, Some(device.id.clone()), None, Some(owner.clone()));
            if is_new && info.disabled_by_default() {
                hub.registry.update_entity(&entity_id, |e| e.disabled = true);
            }
            let st = match &info {
                Info::Button(_) => hub.states.get(&entity_id).map(|s| s.state).filter(|s| s != STATE_UNAVAILABLE).unwrap_or_else(|| STATE_UNKNOWN.into()),
                _ => STATE_UNKNOWN.into(),
            };
            hub.set_state(&entity_id, &st, info.static_attrs(&friendly), Context::new());
            new_inner.by_entity.insert(entity_id.clone(), info.key());
            new_inner.ents.insert(info.key(), Ent { info, entity_id, friendly });
        }
        let removed: Vec<String> = {
            let mut inner = self.inner.lock();
            let old = std::mem::replace(&mut *inner, new_inner);
            old.by_entity.into_keys().filter(|id| !inner.by_entity.contains_key(id)).collect()
        };
        if !uses.entities {
            let updates = hub.registry.entity_by_unique_id("esphome", &firmware::unique_id(&mac)).map(|e| e.entity_id);
            let inner = self.inner.lock();
            setup::drop_entities(hub, &device.id, |id| {
                inner.by_entity.contains_key(id) || id.starts_with("assist_satellite.") || updates.as_deref() == Some(id)
            });
        }
        if presence && !uses.presence {
            if let Some(rt) = super::wifi_sensing::runtime() {
                rt.ignore_device(&device.id);
            }
        }
        // Entities removed from the firmware.
        for id in &removed {
            hub.services.remove_owner(id);
            if let Some(s) = hub.states.get(id) {
                hub.set_state(id, STATE_UNAVAILABLE, s.attributes, Context::new());
            }
        }
    }

    fn handle_state(&self, ty: u16, data: &[u8]) {
        let Some(msg) = decode_state(ty, data) else { return };
        let msg = match msg {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!("esphome {}: bad state message {ty}: {e:#}", self.cfg.host);
                return;
            }
        };
        // Render under the lock, publish without it.
        let (entity_id, is_climate, mut st, mut attrs) = {
            let inner = self.inner.lock();
            let Some(ent) = inner.ents.get(&msg.key()) else { return };
            let Some((st, attrs)) = render_state(&ent.info, &msg, &ent.friendly) else { return };
            (ent.entity_id.clone(), matches!(ent.info, Info::Climate(_)), st, attrs)
        };
        if matches!(msg, StateMsg::Update(_)) {
            crate::core::firmware::apply_skip(&self.hub, &entity_id, &mut st, &mut attrs);
        }
        if let (true, Some(cur)) = (is_climate, self.hub.states.get(&entity_id)) {
            // Remember the last active mode for climate.turn_on.
            let last = if cur.state != "off" && cur.state != STATE_UNAVAILABLE && cur.state != STATE_UNKNOWN {
                Some(json!(cur.state))
            } else {
                cur.attributes.get("last_hvac_mode").cloned()
            };
            if let Some(l) = last {
                attrs.insert("last_hvac_mode".into(), l);
            }
        }
        self.hub.set_state(&entity_id, &st, attrs, Context::new());
    }

    /// One connection: handshake, discovery, then state streaming until the
    /// connection ends. `Ok` on a device-initiated disconnect.
    async fn session(self: &Arc<Self>) -> Result<()> {
        let cfg = &self.cfg;
        let Opened { mut r, mut w, dev, list, actions } = open(cfg).await?;
        tracing::info!("esphome {}: connected to {} ({} entities)", cfg.host, dev.name, list.len());
        self.register(&dev, list);
        w.send(id::SUBSCRIBE_STATES_REQUEST, &[]).await?;
        *self.writer.lock().await = Some(w);
        self.connected.store(true, Ordering::Relaxed);
        self.sounds.store(actions.iter().any(|a| a.name == "alfred_sound"), Ordering::Relaxed);
        let mac = board_mac(&dev, cfg);
        // Ties the entry to its device (the device page's settings, "already added").
        if let Err(e) = super::tvcommon::persist_options(&self.hub, &self.entry_id, [("mac".to_owned(), json!(mac))].into_iter().collect()) {
            tracing::debug!("esphome {}: remembering the board: {e:#}", cfg.host);
        }
        let device_id = format!("esphome_{}", slugify(&mac));
        voice::on_connected(self, &dev, Some(device_id.clone())).await?;
        ble_proxy::on_connected(self, &dev).await?;
        let _firmware = firmware::on_connected(self, &dev, &mac, &device_id);
        let _badge = badge::on_connected(self, &actions, &device_id);
        let _panel = panel::on_connected(self, panel::Actions::of(&actions), device_id).await?;

        let me = self.clone();
        let _keepalive = AbortOnDrop(tokio::spawn(async move {
            loop {
                tokio::time::sleep(PING_EVERY).await;
                if me.send(id::PING_REQUEST, &[]).await.is_err() {
                    return;
                }
            }
        }));
        loop {
            let (t, d) = tokio::time::timeout(READ_TIMEOUT, r.recv()).await.map_err(|_| anyhow!("no data for {}s", READ_TIMEOUT.as_secs()))??;
            match t {
                id::PING_REQUEST => self.send(id::PING_RESPONSE, &[]).await?,
                id::DISCONNECT_REQUEST => {
                    let _ = self.send(id::DISCONNECT_RESPONSE, &[]).await;
                    return Ok(());
                }
                id::GET_TIME_REQUEST => self.send(id::GET_TIME_RESPONSE, &time_now()).await?,
                t if voice::handle(self, t, &d).await => {}
                t if ble_proxy::handle(self, t, &d).await => {}
                t if panel::handle(self, t, &d) => {}
                _ => self.handle_state(t, &d),
            }
        }
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = 1u64;
        let mut last_error = String::new();
        loop {
            let res = self.session().await;
            *self.writer.lock().await = None;
            *self.panel.lock() = None;
            let was = self.connected.swap(false, Ordering::Relaxed);
            self.mark_unavailable();
            voice::on_disconnected(&self);
            ble_proxy::on_disconnected(&self);
            match res {
                Ok(()) => tracing::info!("esphome {}: device disconnected", self.cfg.host),
                Err(e) if was => tracing::warn!("esphome {}: connection lost: {e:#}", self.cfg.host),
                Err(e) => {
                    // Once per reason, not on every retry.
                    let e = format!("{e:#}");
                    if e == last_error {
                        tracing::debug!("esphome {}: {e}", self.cfg.host);
                    } else {
                        tracing::warn!("esphome {}: cannot connect: {e}", self.cfg.host);
                        last_error = e;
                    }
                }
            }
            if was {
                last_error.clear();
                backoff = 1;
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
        }
    }
}

struct EsphomeOwner(Weak<Shared>);

#[async_trait]
impl EntityOwner for EsphomeOwner {
    fn owner_name(&self) -> String {
        self.0.upgrade().map(|s| format!("esphome:{}", s.cfg.host)).unwrap_or_else(|| "esphome".into())
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let sh = self.0.upgrade().ok_or_else(|| anyhow!("ESPHome integration not loaded"))?;
        for id in &call.entity_ids {
            let own = *id == sh.firmware.lock().entity_id;
            if own {
                firmware::handle(&sh, &call).await?;
                continue;
            }
            let info = {
                let inner = sh.inner.lock();
                inner.by_entity.get(id).and_then(|k| inner.ents.get(k)).map(|e| e.info.clone())
            };
            let Some(info) = info else { continue };
            if matches!(info, Info::Update(_)) {
                if crate::core::firmware::skip(&hub, id, &call.service, &call.context)? {
                    continue;
                }
                if call.service == "install" {
                    crate::core::firmware::check_install(&hub, id, &call.data)?;
                }
            }
            let (ty, bytes) = build_command(&info, &call.service, &call.data, hub.states.get(id).as_ref())?;
            sh.send(ty, &bytes).await?;
            if matches!(info, Info::Button(_)) {
                if let Some(s) = hub.states.get(id) {
                    hub.set_state(id, &chrono::Utc::now().to_rfc3339(), s.attributes, call.context.clone());
                }
            }
        }
        Ok(Value::Null)
    }
}

/// Marks entities unavailable and drops owners when the entry unloads.
struct Guard(Arc<Shared>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.connected.store(false, Ordering::Relaxed);
        self.0.mark_unavailable();
        let mut ids: Vec<String> = self.0.inner.lock().by_entity.keys().cloned().collect();
        ids.push(self.0.firmware.lock().entity_id.clone());
        for id in ids {
            self.0.hub.services.remove_owner(&id);
        }
        voice::on_disconnected(&self.0);
        ble_proxy::on_unload(&self.0);
        if let Some(s) = self.0.satellite.lock().take() {
            self.0.hub.services.remove_owner(&s.entity_id);
        }
    }
}

// ---------------------------------------------------------------------------
// discovery + integration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Discovered {
    pub name: String,
    pub host: String,
    pub port: u16,
}

/// Browse mDNS (`_esphomelib._tcp`) for ESPHome devices for `timeout`.
pub async fn discover(timeout: Duration) -> Result<Vec<Discovered>> {
    let daemon = mdns_sd::ServiceDaemon::new().map_err(|e| anyhow!("mdns: {e}"))?;
    let rx = daemon.browse("_esphomelib._tcp.local.").map_err(|e| anyhow!("mdns: {e}"))?;
    let mut out: Vec<Discovered> = vec![];
    let deadline = tokio::time::Instant::now() + timeout;
    while let Ok(Ok(ev)) = tokio::time::timeout_at(deadline, rx.recv_async()).await {
        if let mdns_sd::ServiceEvent::ServiceResolved(info) = ev {
            let name = info.get_fullname().split('.').next().unwrap_or_default().to_owned();
            let host =
                info.get_addresses_v4().into_iter().next().map(|a| a.to_string()).unwrap_or_else(|| info.get_hostname().trim_end_matches('.').to_owned());
            if !out.iter().any(|d| d.name == name) {
                out.push(Discovered { name, host, port: info.get_port() });
            }
        }
    }
    let _ = daemon.shutdown();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub struct Esphome;

const META: Meta = Meta::new("esphome", "ESPHome", "ESPHome devices via the native API (encrypted or plaintext), no MQTT needed");

#[async_trait]
impl Integration for Esphome {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        crate::discovery::Matchers {
            mdns: vec![mdns("_esphomelib._tcp")
                .unique_id("{txt:mac|name}")
                .title("{txt:friendly_name|name}")
                .prefill("host", "{host}")
                .prefill("port", "{port}")],
            ..Default::default()
        }
    }
    fn config_schema(&self) -> Value {
        // The switches of `setup` are not here: they depend on the board, so the options flow shows them.
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["livingroom.local", "192.168.1.50"] },
                "port": { "type": "integer", "title": "Port", "default": 6053 },
                "encryption_key": { "type": "string", "title": "Encryption key (api: encryption: key)", "format": "password" },
                "password": { "type": "string", "title": "API password (legacy, plaintext only)", "format": "password" },
                "name": { "type": "string", "title": "Device name (default: from the device)" }
            }
        })
    }
    fn config_flow(&self) -> bool {
        true
    }
    fn entry_flows(&self) -> &'static [&'static str] {
        &["options"]
    }
    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        setup::step(&self.config_schema(), ctx, step_id, input).await
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let cfg = Config::from_options(&ctx.entry.options)?;
        let sh = Arc::new_cyclic(|me| Shared {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            cfg,
            inner: Mutex::new(Inner::default()),
            writer: tokio::sync::Mutex::new(None),
            connected: AtomicBool::new(false),
            me: me.clone(),
            satellite: Mutex::new(None),
            panel: Mutex::new(None),
            sounds: AtomicBool::new(false),
            ble_scanner: Mutex::new(None),
            firmware: Mutex::default(),
            ota_port: ctx.entry.options.get("ota_port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).unwrap_or(ota::PORT),
        });
        let guard = Guard(sh.clone());
        ctx.spawn(async move {
            let _guard = guard;
            sh.run().await;
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
