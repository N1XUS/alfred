//! BTHome v2 (bthome.io/format): service data UUID 0xFCD2, optional AES-CCM
//! encryption (bthome.io/encryption). Full object id table, packet ids,
//! button / dimmer events. Objects are ordered by id; parsing stops at the
//! first unknown id (as the spec requires).

use super::{kind, le_i, le_u, num, Kind, ParseError, Update};
use crate::bluetooth::{ccm, Advertisement};
use serde_json::{json, Map, Value};

pub const UUID: u16 = 0xfcd2;

#[derive(Clone, Copy)]
enum Obj {
    /// len, signed, factor, precision, key, kind
    Sensor(u8, bool, f64, u8, &'static str, Kind),
    Binary(&'static str, &'static str, Option<&'static str>),
    PacketId,
    Timestamp,
    Text,
    Raw,
    Button,
    Dimmer,
    Command,
    DeviceType,
    Firmware(u8),
}

use Obj::*;

fn obj(id: u8) -> Option<Obj> {
    use kind as k;
    Some(match id {
        0x00 => PacketId,
        0x01 => Sensor(1, false, 1.0, 0, "battery", k::BATTERY),
        0x02 => Sensor(2, true, 0.01, 2, "temperature", k::TEMPERATURE),
        0x03 => Sensor(2, false, 0.01, 2, "humidity", k::HUMIDITY),
        0x04 => Sensor(3, false, 0.01, 2, "pressure", k::PRESSURE),
        0x05 => Sensor(3, false, 0.01, 2, "illuminance", k::ILLUMINANCE),
        0x06 => Sensor(2, false, 0.01, 2, "mass", k::MASS_KG),
        0x07 => Sensor(2, false, 0.01, 2, "mass", k::MASS_LB),
        0x08 => Sensor(2, true, 0.01, 2, "dewpoint", k::DEWPOINT),
        0x09 => Sensor(1, false, 1.0, 0, "count", k::COUNT),
        0x0A => Sensor(3, false, 0.001, 3, "energy", k::ENERGY),
        0x0B => Sensor(3, false, 0.01, 2, "power", k::POWER),
        0x0C => Sensor(2, false, 0.001, 3, "voltage", k::ELEC_VOLTAGE),
        0x0D => Sensor(2, false, 1.0, 0, "pm25", k::PM25),
        0x0E => Sensor(2, false, 1.0, 0, "pm10", k::PM10),
        0x0F => Binary("generic", "Generic", None),
        0x10 => Binary("power", "Power", Some("power")),
        0x11 => Binary("opening", "Opening", Some("opening")),
        0x12 => Sensor(2, false, 1.0, 0, "carbon_dioxide", k::CO2),
        0x13 => Sensor(2, false, 1.0, 0, "volatile_organic_compounds", k::TVOC),
        0x14 => Sensor(2, false, 0.01, 2, "moisture", k::MOISTURE),
        0x15 => Binary("battery_low", "Battery low", Some("battery")),
        0x16 => Binary("battery_charging", "Battery charging", Some("battery_charging")),
        0x17 => Binary("carbon_monoxide", "Carbon monoxide", Some("carbon_monoxide")),
        0x18 => Binary("cold", "Cold", Some("cold")),
        0x19 => Binary("connectivity", "Connectivity", Some("connectivity")),
        0x1A => Binary("door", "Door", Some("door")),
        0x1B => Binary("garage_door", "Garage door", Some("garage_door")),
        0x1C => Binary("gas", "Gas", Some("gas")),
        0x1D => Binary("heat", "Heat", Some("heat")),
        0x1E => Binary("light", "Light", Some("light")),
        0x1F => Binary("lock", "Lock", Some("lock")),
        0x20 => Binary("moisture", "Moisture", Some("moisture")),
        0x21 => Binary("motion", "Motion", Some("motion")),
        0x22 => Binary("moving", "Moving", Some("moving")),
        0x23 => Binary("occupancy", "Occupancy", Some("occupancy")),
        0x24 => Binary("plug", "Plug", Some("plug")),
        0x25 => Binary("presence", "Presence", Some("presence")),
        0x26 => Binary("problem", "Problem", Some("problem")),
        0x27 => Binary("running", "Running", Some("running")),
        0x28 => Binary("safety", "Safety", Some("safety")),
        0x29 => Binary("smoke", "Smoke", Some("smoke")),
        0x2A => Binary("sound", "Sound", Some("sound")),
        0x2B => Binary("tamper", "Tamper", Some("tamper")),
        0x2C => Binary("vibration", "Vibration", Some("vibration")),
        0x2D => Binary("window", "Window", Some("window")),
        0x2E => Sensor(1, false, 1.0, 0, "humidity", k::HUMIDITY),
        0x2F => Sensor(1, false, 1.0, 0, "moisture", k::MOISTURE),
        0x3A => Button,
        0x3B => Command,
        0x3C => Dimmer,
        0x3D => Sensor(2, false, 1.0, 0, "count", k::COUNT),
        0x3E => Sensor(4, false, 1.0, 0, "count", k::COUNT),
        0x3F => Sensor(2, true, 0.1, 1, "rotation", k::ROTATION),
        0x40 => Sensor(2, false, 1.0, 0, "distance", k::DISTANCE_MM),
        0x41 => Sensor(2, false, 0.1, 1, "distance", k::DISTANCE_M),
        0x42 => Sensor(3, false, 0.001, 3, "duration", k::DURATION),
        0x43 => Sensor(2, false, 0.001, 3, "current", k::CURRENT),
        0x44 => Sensor(2, false, 0.01, 2, "speed", k::SPEED),
        0x45 => Sensor(2, true, 0.1, 1, "temperature", k::TEMPERATURE),
        0x46 => Sensor(1, false, 0.1, 1, "uv_index", k::UV_INDEX),
        0x47 => Sensor(2, false, 0.1, 1, "volume", k::VOLUME_L),
        0x48 => Sensor(2, false, 1.0, 0, "volume", k::VOLUME_ML),
        0x49 => Sensor(2, false, 0.001, 3, "volume_flow_rate", k::VOLUME_FLOW),
        0x4A => Sensor(2, false, 0.1, 1, "voltage", k::ELEC_VOLTAGE),
        0x4B => Sensor(3, false, 0.001, 3, "gas", k::GAS),
        0x4C => Sensor(4, false, 0.001, 3, "gas", k::GAS),
        0x4D => Sensor(4, false, 0.001, 3, "energy", k::ENERGY),
        0x4E => Sensor(4, false, 0.001, 3, "volume", k::VOLUME_TOTAL),
        0x4F => Sensor(4, false, 0.001, 3, "water", k::WATER),
        0x50 => Timestamp,
        0x51 => Sensor(2, false, 0.001, 3, "acceleration", k::ACCELERATION),
        0x52 => Sensor(2, false, 0.001, 3, "gyroscope", k::GYROSCOPE),
        0x53 => Text,
        0x54 => Raw,
        0x55 => Sensor(4, false, 0.001, 3, "volume_storage", k::VOLUME_STORAGE),
        0x56 => Sensor(2, false, 1.0, 0, "conductivity", k::CONDUCTIVITY),
        0x57 => Sensor(1, true, 1.0, 0, "temperature", k::TEMPERATURE),
        0x58 => Sensor(1, true, 0.35, 2, "temperature", k::TEMPERATURE),
        0x59 => Sensor(1, true, 1.0, 0, "count", k::COUNT),
        0x5A => Sensor(2, true, 1.0, 0, "count", k::COUNT),
        0x5B => Sensor(4, true, 1.0, 0, "count", k::COUNT),
        0x5C => Sensor(4, true, 0.01, 2, "power", k::POWER),
        0x5D => Sensor(2, true, 0.001, 3, "current", k::CURRENT),
        0x5E => Sensor(2, false, 0.01, 2, "direction", k::DIRECTION),
        0x5F => Sensor(2, false, 0.1, 1, "precipitation", k::PRECIPITATION),
        0x60 => Sensor(1, false, 1.0, 0, "channel", k::CHANNEL),
        0x61 => Sensor(2, false, 1.0, 0, "rotational_speed", k::ROTATIONAL_SPEED),
        0x62 => Sensor(4, true, 0.000001, 6, "speed", k::SPEED),
        0x63 => Sensor(4, true, 0.000001, 6, "acceleration", k::ACCELERATION),
        0x64 => Sensor(1, false, 1.0, 0, "light_level", k::LIGHT_LEVEL),
        0x65 => Sensor(1, false, 1.0, 0, "settings_revision", k::SETTINGS_REVISION),
        0x66 => Sensor(2, false, 0.01, 2, "frequency", k::FREQUENCY),
        0x67 => Sensor(1, false, 1.0, 0, "progress", k::PROGRESS),
        0xF0 => DeviceType,
        0xF1 => Firmware(4),
        0xF2 => Firmware(3),
        _ => return None,
    })
}

fn button_event(v: u8) -> Option<&'static str> {
    Some(match v {
        0x01 => "press",
        0x02 => "double_press",
        0x03 => "triple_press",
        0x04 => "long_press",
        0x05 => "long_double_press",
        0x06 => "long_triple_press",
        0x80 => "hold_press",
        0x81 => "hold_release",
        _ => return None,
    })
}

/// Decrypt an encrypted v2 payload. `mac` in display order.
pub fn decrypt(key: &[u8], mac: &[u8; 6], info: u8, payload: &[u8]) -> Result<Vec<u8>, ParseError> {
    if payload.len() < 9 {
        return Err(ParseError::Invalid("encrypted payload too short".into()));
    }
    if key.len() != 16 {
        return Err(ParseError::BadKey);
    }
    let n = payload.len();
    let (ct, counter, mic) = (&payload[..n - 8], &payload[n - 8..n - 4], &payload[n - 4..]);
    let mut nonce = Vec::with_capacity(13);
    nonce.extend_from_slice(mac);
    nonce.extend_from_slice(&UUID.to_le_bytes());
    nonce.push(info);
    nonce.extend_from_slice(counter);
    ccm::decrypt(key, &nonce, ct, mic, &[]).ok_or(ParseError::BadKey)
}

/// Encrypt a v2 payload (tests / fake devices): returns full service data.
pub fn encrypt(key: &[u8], mac: &[u8; 6], info: u8, plain: &[u8], counter: u32) -> Vec<u8> {
    let mut nonce = mac.to_vec();
    nonce.extend_from_slice(&UUID.to_le_bytes());
    nonce.push(info);
    nonce.extend_from_slice(&counter.to_le_bytes());
    let (ct, tag) = ccm::encrypt(key, &nonce, plain, 4, &[]).expect("valid key");
    let mut out = vec![info];
    out.extend(ct);
    out.extend(counter.to_le_bytes());
    out.extend(tag);
    out
}

pub fn parse(a: &Advertisement, key: Option<&[u8]>) -> Result<Update, ParseError> {
    let data = a.service_data16(UUID).ok_or(ParseError::Unsupported)?;
    let info = *data.first().ok_or(ParseError::Unsupported)?;
    if info >> 5 != 2 {
        return Err(ParseError::Unsupported);
    }
    let encrypted = info & 1 != 0;
    let mut mac = a.mac().unwrap_or_default();
    let mut start = 1;
    if info & 2 != 0 {
        let m = data.get(1..7).ok_or_else(|| ParseError::Invalid("MAC flag without MAC".into()))?;
        mac.iter_mut().zip(m.iter().rev()).for_each(|(d, s)| *d = *s);
        start = 7;
    }
    let payload = &data[start..];
    let plain = if encrypted {
        let key = key.ok_or(ParseError::NeedsKey)?;
        decrypt(key, &mac, info, payload)?
    } else {
        payload.to_vec()
    };
    let mut u = Update {
        name: a.name.clone(),
        model: Some(a.name.as_deref().and_then(|n| n.split(['_', '-']).next()).filter(|s| !s.is_empty()).unwrap_or("BTHome sensor").to_owned()),
        sw_version: Some(if encrypted { "BTHome BLE v2 (encrypted)" } else { "BTHome BLE v2" }.into()),
        encrypted,
        sleepy: info & 4 != 0,
        ..Default::default()
    };
    parse_objects(&plain, &mut u)?;
    Ok(u)
}

fn parse_objects(b: &[u8], u: &mut Update) -> Result<(), ParseError> {
    // (key, value) pairs before multi-instance renaming.
    let mut sensors: Vec<(&'static str, Kind, Value, u8)> = vec![];
    let mut binaries: Vec<(&'static str, &'static str, Option<&'static str>, bool)> = vec![];
    let mut buttons: Vec<Option<&'static str>> = vec![];
    let mut dimmers: Vec<Option<(&'static str, u8)>> = vec![];
    let mut i = 0;
    while i < b.len() {
        let id = b[i];
        let Some(o) = obj(id) else { break };
        i += 1;
        let take = |n: usize, i: &mut usize| -> Result<&[u8], ParseError> {
            let s = b.get(*i..*i + n).ok_or_else(|| ParseError::Invalid(format!("object 0x{id:02x} truncated")))?;
            *i += n;
            Ok(s)
        };
        match o {
            Sensor(len, signed, factor, prec, key, kind) => {
                let v = take(len as usize, &mut i)?;
                let raw = if signed { le_i(v) as f64 } else { le_u(v) as f64 };
                sensors.push((key, kind, num(raw * factor, prec), prec));
            }
            Binary(key, name, dc) => binaries.push((key, name, dc, take(1, &mut i)?[0] != 0)),
            PacketId => u.packet_id = Some(u64::from(take(1, &mut i)?[0])),
            Timestamp => {
                let t = le_u(take(4, &mut i)?) as i64;
                let ts = chrono::DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339()).unwrap_or_default();
                sensors.push(("timestamp", kind::TIMESTAMP, json!(ts), 0));
            }
            Text | Raw => {
                let n = take(1, &mut i)?[0] as usize;
                let v = take(n, &mut i)?;
                let (key, kind, val) =
                    if matches!(o, Text) { ("text", kind::TEXT, json!(String::from_utf8_lossy(v))) } else { ("raw", kind::RAW, json!(hex::encode(v))) };
                sensors.push((key, kind, val, 0));
            }
            Button => buttons.push(button_event(take(1, &mut i)?[0])),
            Dimmer => {
                let v = take(2, &mut i)?;
                dimmers.push(match v[0] {
                    1 => Some(("rotate_left", v[1])),
                    2 => Some(("rotate_right", v[1])),
                    _ => None,
                });
            }
            Command => {
                let n = (take(1, &mut i)?[0] & 0x1f) as usize;
                let op = take(1, &mut i)?[0];
                let args = take(n, &mut i)?;
                let ev = match op {
                    0 => "off",
                    1 => "on",
                    2 => "toggle",
                    3 => "step_up",
                    4 => "step_down",
                    _ => "unknown",
                };
                let mut d = Map::new();
                if !args.is_empty() {
                    d.insert("steps".into(), json!(le_u(args)));
                }
                u.event("command", ev, d);
            }
            DeviceType => {
                let _ = take(2, &mut i)?;
            }
            Firmware(n) => {
                let v = take(n as usize, &mut i)?;
                let parts: Vec<String> = v.iter().rev().map(|x| x.to_string()).collect();
                u.sw_version = Some(format!("{} ({})", u.sw_version.clone().unwrap_or_default(), parts.join(".")));
            }
        }
    }
    let count = |k: &str, keys: &[&str]| keys.iter().filter(|x| **x == k).count();
    let skeys: Vec<&str> = sensors.iter().map(|s| s.0).collect();
    let mut seen: std::collections::HashMap<&str, usize> = Default::default();
    for (key, kind, v, prec) in sensors {
        let n = seen.entry(key).or_insert(0);
        *n += 1;
        let k = if count(key, &skeys) > 1 { format!("{key}_{n}") } else { key.to_owned() };
        u.sensors.push(super::Reading { key: k, kind, value: v, precision: Some(prec) });
    }
    let bkeys: Vec<&str> = binaries.iter().map(|b| b.0).collect();
    seen.clear();
    for (key, name, dc, on) in binaries {
        let n = seen.entry(key).or_insert(0);
        *n += 1;
        let k = if count(key, &bkeys) > 1 { format!("{key}_{n}") } else { key.to_owned() };
        u.binary(&k, name, dc, on);
    }
    let multi = buttons.len() > 1;
    for (n, ev) in buttons.into_iter().enumerate() {
        if let Some(ev) = ev {
            u.event(&if multi { format!("button_{}", n + 1) } else { "button".into() }, ev, Map::new());
        }
    }
    let multi = dimmers.len() > 1;
    for (n, ev) in dimmers.into_iter().enumerate() {
        if let Some((ev, steps)) = ev {
            let mut d = Map::new();
            d.insert("steps".into(), json!(steps));
            u.event(&if multi { format!("dimmer_{}", n + 1) } else { "dimmer".into() }, ev, d);
        }
    }
    Ok(())
}
