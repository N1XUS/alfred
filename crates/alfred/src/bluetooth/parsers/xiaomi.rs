//! Xiaomi MiBeacon (service data UUID 0xFE95), frame versions 2–5,
//! unencrypted and encrypted: v4/v5 AES-CCM with a 16-byte bindkey, legacy
//! v2/v3 AES-CCM with a 12-byte bindkey (no tag check; validated by parsing).

use super::{kind, le_i, le_u, ParseError, Update};
use crate::bluetooth::{ccm, Advertisement};
use serde_json::{json, Map};

pub const UUID: u16 = 0xfe95;

/// Device id → model.
pub fn model(id: u16) -> Option<&'static str> {
    Some(match id {
        0x0098 => "HHCCJCY01",
        0x015D => "HHCCPOT002",
        0x01AA => "LYWSDCGQ",
        0x0347 => "CGG1",
        0x0B48 => "CGG1-ENCRYPTED",
        0x0387 => "MHO-C401",
        0x03B6 => "YLKG07YL/YLKG08YL",
        0x045B => "LYWSD02",
        0x055B => "LYWSD03MMC",
        0x0576 => "CGD1",
        0x066F => "CGDK2",
        0x0A8D => "RTCGQ02LM",
        0x098B => "MCCGQ02HL",
        0x0997 => "JTYJGD03MI",
        0x1203 => "XMWSDJ04MMC",
        0x16E4 | 0x2542 => "LYWSD02MMC",
        0x2832 | 0x4C47 => "MJWSD05MMC",
        0x55B5 | 0x5BEA => "MJWSD06MMC",
        0x07F6 => "MJYD02YL",
        0x0863 => "SJWS01LM",
        0x0083 => "YM-K1501",
        0x00DB => "MMC-T201-1",
        0x02DF => "JQJCY01YM",
        0x0153 => "YLYK01YL",
        0x0040 => "MCCGQ01LM",
        0x0BBF => "RTCGQ02LM",
        _ => return None,
    })
}

struct Frame<'a> {
    frctrl: u16,
    device_id: u16,
    packet_id: u8,
    /// Start of the object payload.
    i: usize,
    data: &'a [u8],
    version: u8,
}

fn frame(data: &[u8]) -> Result<Frame<'_>, ParseError> {
    if data.len() < 5 {
        return Err(ParseError::Unsupported);
    }
    let frctrl = u16::from_le_bytes([data[0], data[1]]);
    let version = (frctrl >> 12) as u8;
    if version < 2 || frctrl & 0x80 != 0 {
        return Err(ParseError::Unsupported);
    }
    let mut i = 5;
    if frctrl & 0x10 != 0 {
        i += 6;
    }
    if frctrl & 0x20 != 0 {
        let cap = *data.get(i).ok_or(ParseError::Unsupported)?;
        i += 1;
        if cap & 0x20 != 0 {
            i += 1;
        }
    }
    // The flags may announce more header than the packet holds.
    if i > data.len() {
        return Err(ParseError::Unsupported);
    }
    Ok(Frame { frctrl, device_id: u16::from_le_bytes([data[2], data[3]]), packet_id: data[4], i, data, version })
}

pub fn model_of(a: &Advertisement) -> Option<String> {
    let f = frame(a.service_data16(UUID)?).ok()?;
    Some(model(f.device_id).map(str::to_owned).unwrap_or_else(|| format!("Xiaomi 0x{:04X}", f.device_id)))
}

fn decrypt_v4v5(key: &[u8], mac: &[u8; 6], f: &Frame) -> Result<Vec<u8>, ParseError> {
    let d = f.data;
    if key.len() != 16 {
        return Err(ParseError::BadKey);
    }
    if d.len() < f.i + 7 {
        return Err(ParseError::Invalid("encrypted payload too short".into()));
    }
    let mut nonce: Vec<u8> = mac.iter().rev().copied().collect();
    nonce.extend_from_slice(&d[2..5]);
    nonce.extend_from_slice(&d[d.len() - 7..d.len() - 4]);
    ccm::decrypt(key, &nonce, &d[f.i..d.len() - 7], &d[d.len() - 4..], &[0x11]).ok_or(ParseError::BadKey)
}

fn decrypt_legacy(key: &[u8], mac: &[u8; 6], f: &Frame) -> Result<Vec<u8>, ParseError> {
    let d = f.data;
    if key.len() != 12 {
        return Err(ParseError::BadKey);
    }
    if d.len() < f.i + 4 {
        return Err(ParseError::Invalid("encrypted payload too short".into()));
    }
    let mut k = key[..6].to_vec();
    k.extend_from_slice(&[0x8d, 0x3d, 0x3c, 0x97]);
    k.extend_from_slice(&key[6..]);
    let mut nonce = d[0..5].to_vec();
    nonce.extend_from_slice(&d[d.len() - 4..d.len() - 1]);
    nonce.extend(mac.iter().rev().take(5));
    ccm::decrypt_unverified(&k, &nonce, &d[f.i..d.len() - 4]).ok_or(ParseError::BadKey)
}

pub fn parse(a: &Advertisement, key: Option<&[u8]>) -> Result<Update, ParseError> {
    let data = a.service_data16(UUID).ok_or(ParseError::Unsupported)?;
    let f = frame(data)?;
    let mut mac = a.mac().unwrap_or_default();
    if f.frctrl & 0x10 != 0 {
        mac.iter_mut().zip(data[5..11].iter().rev()).for_each(|(d, s)| *d = *s);
    }
    let model_name = model(f.device_id).map(str::to_owned).unwrap_or_else(|| format!("Xiaomi 0x{:04X}", f.device_id));
    let encrypted = f.frctrl & 0x08 != 0;
    let mut u = Update {
        name: a.name.clone(),
        manufacturer: Some("Xiaomi"),
        model: Some(model_name.clone()),
        encrypted,
        packet_id: Some(u64::from(f.packet_id)),
        ..Default::default()
    };
    if f.frctrl & 0x40 == 0 {
        // No object: a pairing / identification beacon. Still a supported device.
        if model(f.device_id).is_none() {
            return Err(ParseError::Unsupported);
        }
        return Ok(u);
    }
    let payload = if encrypted {
        let key = key.ok_or(ParseError::NeedsKey)?;
        if f.version <= 3 {
            decrypt_legacy(key, &mac, &f)?
        } else {
            decrypt_v4v5(key, &mac, &f)?
        }
    } else {
        data[f.i..].to_vec()
    };
    let legacy = encrypted && f.version <= 3;
    let n = parse_objects(&payload, &model_name, &mut u);
    match n {
        Ok(0) if legacy => return Err(ParseError::BadKey),
        Err(e) if legacy => {
            tracing::trace!("xiaomi legacy decrypt produced garbage: {e}");
            return Err(ParseError::BadKey);
        }
        Err(e) => return Err(e),
        _ => {}
    }
    if model(f.device_id).is_none() && u.sensors.is_empty() && u.binary.is_empty() && u.events.is_empty() {
        return Err(ParseError::Unsupported);
    }
    Ok(u)
}

/// Returns the number of recognised objects.
fn parse_objects(p: &[u8], model: &str, u: &mut Update) -> Result<usize, ParseError> {
    let mut i = 0;
    let mut n = 0;
    while i + 3 <= p.len() {
        let ty = u16::from_le_bytes([p[i], p[i + 1]]);
        let len = p[i + 2] as usize;
        let v = p.get(i + 3..i + 3 + len).ok_or_else(|| ParseError::Invalid(format!("object 0x{ty:04x} truncated")))?;
        i += 3 + len;
        if obj(ty, v, model, u)? {
            n += 1;
        }
    }
    if i != p.len() {
        return Err(ParseError::Invalid("trailing bytes".into()));
    }
    Ok(n)
}

fn need(v: &[u8], n: usize) -> Result<(), ParseError> {
    if v.len() < n {
        return Err(ParseError::Invalid("object too short".into()));
    }
    Ok(())
}

fn f32le(v: &[u8]) -> f64 {
    f64::from(f32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

fn battery(u: &mut Update, model: &str, b: u8) {
    u.sensor("battery", kind::BATTERY, f64::from(b), 0);
    let volt = if model == "LYWSDCGQ" || model == "CGDK2" { 0.8 + 0.8 * f64::from(b) / 100.0 } else { 2.2 + 0.9 * f64::from(b) / 100.0 };
    u.sensor("voltage", kind::VOLTAGE, volt, 3);
}

fn humidity(u: &mut Update, model: &str, raw: f64) {
    if matches!(model, "LYWSD03MMC" | "MHO-C401") {
        u.sensor("humidity", kind::HUMIDITY, (raw / 10.0).trunc(), 0);
    } else {
        u.sensor("humidity", kind::HUMIDITY, raw / 10.0, 1);
    }
}

fn motion_light(u: &mut Update, model: &str, illum: f64) {
    u.binary("motion", "Motion", Some("motion"), true);
    if matches!(model, "RTCGQ02LM" | "MJYD02YL") {
        u.binary("light", "Light", Some("light"), illum >= 100.0);
    } else {
        u.sensor("illuminance", kind::ILLUMINANCE, illum, 0);
    }
}

/// Decode one object. Ok(false): unknown type (ignored).
fn obj(ty: u16, v: &[u8], model: &str, u: &mut Update) -> Result<bool, ParseError> {
    match ty {
        0x1004 => {
            need(v, 2)?;
            u.sensor("temperature", kind::TEMPERATURE, le_i(&v[..2]) as f64 / 10.0, 1);
        }
        0x1006 => {
            need(v, 2)?;
            humidity(u, model, le_u(&v[..2]) as f64);
        }
        0x100D => {
            need(v, 4)?;
            u.sensor("temperature", kind::TEMPERATURE, le_i(&v[..2]) as f64 / 10.0, 1);
            humidity(u, model, le_u(&v[2..4]) as f64);
        }
        0x100A | 0x4803 | 0x4C03 => {
            need(v, 1)?;
            battery(u, model, v[0]);
        }
        0x1007 => {
            need(v, 3)?;
            let l = le_u(&v[..3]) as f64;
            if matches!(model, "MJYD02YL" | "MCCGQ02HL") {
                u.binary("light", "Light", Some("light"), l == 100.0);
            } else {
                u.sensor("illuminance", kind::ILLUMINANCE, l, 0);
            }
        }
        0x1008 => {
            need(v, 1)?;
            u.sensor("moisture", kind::MOISTURE, f64::from(v[0]), 0);
        }
        0x1009 => {
            need(v, 2)?;
            u.sensor("conductivity", kind::CONDUCTIVITY, le_u(&v[..2]) as f64, 0);
        }
        0x000F => {
            need(v, 3)?;
            motion_light(u, model, le_u(&v[..3]) as f64);
        }
        0x1017 => {
            need(v, 4)?;
            let secs = le_u(&v[..4]);
            u.binary("motion", "Motion", Some("motion"), secs <= 30);
            u.sensor("no_motion_time", kind::NO_MOTION, secs as f64, 0);
        }
        0x101B => {
            need(v, 4)?;
            let secs = le_u(&v[..4]);
            u.binary("motion", "Motion", Some("motion"), false);
            u.sensor("no_motion_time", kind::NO_MOTION, secs as f64, 0);
        }
        0x4818 => {
            need(v, 2)?;
            let secs = le_u(&v[..2]);
            u.binary("motion", "Motion", Some("motion"), secs <= 30);
            u.sensor("no_motion_time", kind::NO_MOTION, secs as f64, 0);
        }
        0x1018 => {
            need(v, 1)?;
            u.binary("light", "Light", Some("light"), v[0] != 0);
        }
        0x1019 => {
            need(v, 1)?;
            match v[0] {
                0 => u.binary("opening", "Opening", Some("opening"), true),
                1 => {
                    u.binary("opening", "Opening", Some("opening"), false);
                    u.binary("door_left_open", "Door left open", Some("problem"), false);
                }
                2 => {
                    u.binary("opening", "Opening", Some("opening"), true);
                    u.binary("door_left_open", "Door left open", Some("problem"), true);
                }
                3 => u.binary("device_forcibly_removed", "Device forcibly removed", Some("tamper"), true),
                _ => {}
            }
        }
        0x0007 => {
            need(v, 1)?;
            u.binary("opening", "Opening", Some("opening"), v[0] == 0);
        }
        0x4804 | 0x4A12 => {
            need(v, 1)?;
            match v[0] {
                1 => u.binary("opening", "Opening", Some("opening"), true),
                2 => u.binary("opening", "Opening", Some("opening"), false),
                _ => {}
            }
        }
        0x4805 => {
            need(v, 4)?;
            u.sensor("illuminance", kind::ILLUMINANCE, f32le(v), 0);
        }
        0x4A08 => {
            need(v, 4)?;
            motion_light(u, model, f32le(v));
        }
        0x4801 | 0x4C01 => {
            need(v, 4)?;
            u.sensor("temperature", kind::TEMPERATURE, f32le(v), 2);
        }
        0x4802 | 0x4C02 => {
            need(v, 1)?;
            u.sensor("humidity", kind::HUMIDITY, f64::from(v[0]), 0);
        }
        0x4808 | 0x4C08 => {
            need(v, 4)?;
            u.sensor("humidity", kind::HUMIDITY, f32le(v), 1);
        }
        0x1001 => {
            need(v, 3)?;
            button(u, model, v);
        }
        0x4E1C => {}
        _ => return Ok(false),
    }
    Ok(true)
}

/// Object 0x1001 (button / remote / dimmer events).
fn button(u: &mut Update, model: &str, v: &[u8]) {
    let (b0, b1, b2) = (v[0], v[1], v[2]);
    if model.starts_with("YLKG0") {
        // Dimmer: [sub, value, kind]. kind 3: press (sub 0: value = presses, sub 1: long press);
        // kind 4: rotation (value signed, negative = left; sub 1: while pressed).
        let steps = i8::from_le_bytes([b1]);
        let mut d = Map::new();
        match (b2, b0) {
            (3, 0) => {
                d.insert("number_of_presses".into(), json!(b1));
                u.event("dimmer", "press", d);
            }
            (3, _) => {
                d.insert("duration".into(), json!(b1));
                u.event("dimmer", "long_press", d);
            }
            (4, sub) => {
                let dir = if steps < 0 { "rotate_left" } else { "rotate_right" };
                let ev = if sub == 0 { dir.to_owned() } else { format!("{dir}_pressed") };
                d.insert("steps".into(), json!(steps.unsigned_abs()));
                u.event("dimmer", &ev, d);
            }
            _ => {}
        }
        return;
    }
    // Generic remotes: b0 = button index, b2 = press type.
    let ev = match b2 {
        0 => "press",
        1 => "double_press",
        2 => "long_press",
        3 => "triple_press",
        _ => "press",
    };
    let _ = b1;
    u.event(&format!("button_{}", u32::from(b0) + 1), ev, Map::new());
}
