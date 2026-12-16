//! Govee thermo-hygrometers (manufacturer data). Formats:
//! - 0xEC88, 6 bytes (H5072/H5075/H5129): packed temp/hum in 3 bytes + battery.
//! - 0xEC88, 7 bytes (H5074): `<hHB` temp/100, hum/100, battery.
//! - 0x0001, 6/8 bytes (H5100/H5101/H5102/H5103/H5104/H5105/H5174/H5177/GV5179 …): packed at [2..6].
//! - 0x8801, 9 bytes (H5179): `<hHB` at [4..9].

use super::{kind, le_i, le_u, ParseError, Update};
use crate::bluetooth::Advertisement;

const MIN_TEMP: f64 = -40.0;
const MAX_TEMP: f64 = 100.0;

/// Packed 3-byte temperature+humidity (+ battery byte with error bit).
fn packed(u: &mut Update, b: &[u8]) -> Result<(), ParseError> {
    let base = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let neg = base & 0x80_0000 != 0;
    let v = base & 0x7F_FFFF;
    let mut temp = f64::from(v / 1000) / 10.0;
    if neg {
        temp = -temp;
    }
    let hum = f64::from(v % 1000) / 10.0;
    let batt = b[3] & 0x7f;
    let err = b[3] & 0x80 != 0;
    if !err && (MIN_TEMP..=MAX_TEMP).contains(&temp) {
        u.sensor("temperature", kind::TEMPERATURE, temp, 1);
        u.sensor("humidity", kind::HUMIDITY, hum, 1);
    }
    u.sensor("battery", kind::BATTERY, f64::from(batt), 0);
    Ok(())
}

fn hhb(u: &mut Update, b: &[u8]) {
    let temp = le_i(&b[0..2]) as f64 / 100.0;
    let hum = le_u(&b[2..4]) as f64 / 100.0;
    if (MIN_TEMP..=MAX_TEMP).contains(&temp) {
        u.sensor("temperature", kind::TEMPERATURE, temp, 2);
        u.sensor("humidity", kind::HUMIDITY, hum, 2);
    }
    u.sensor("battery", kind::BATTERY, f64::from(b[4]), 0);
}

/// "GVH5075_2762" → "H5075"; "Govee_H5074_5FF4" → "H5074"; "GV5179_6319" → "H5179".
fn model_from_name(n: &str) -> Option<String> {
    let s = n
        .strip_prefix("Govee_")
        .or_else(|| n.strip_prefix("GVH"))
        .map(|s| s.trim_start_matches('H'))
        .or_else(|| n.strip_prefix("GV"))
        .or_else(|| n.strip_prefix("B"))?;
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    (digits.len() == 4).then(|| format!("H{digits}"))
}

pub fn parse(a: &Advertisement) -> Result<Update, ParseError> {
    let mut u = Update { name: a.name.clone(), manufacturer: Some("Govee"), ..Default::default() };
    let name_model = a.name.as_deref().and_then(model_from_name);
    for (id, raw) in &a.manufacturer_data {
        if *id == 76 {
            continue;
        }
        // Some models append an iBeacon-like "INTELLI_ROCKS" block: drop the last 25 bytes.
        let d: &[u8] = if raw.len() > 25 && raw.windows(13).any(|w| w == b"INTELLI_ROCKS") { &raw[..raw.len() - 25] } else { raw };
        match (*id, d.len()) {
            (0xEC88, 6) => {
                u.model = Some(name_model.clone().unwrap_or_else(|| "H5075".into()));
                packed(&mut u, &d[1..5])?;
            }
            (0xEC88, 7) => {
                u.model = Some("H5074".into());
                hhb(&mut u, &d[1..6]);
            }
            (0x8801, 9) => {
                u.model = Some("H5179".into());
                hhb(&mut u, &d[4..9]);
            }
            (0x0001, 6 | 8) if name_model.is_some() || a.name.as_deref().is_some_and(|n| n.starts_with("GV")) => {
                u.model = Some(name_model.clone().unwrap_or_else(|| "H5101".into()));
                packed(&mut u, &d[2..6])?;
            }
            _ => continue,
        }
        return Ok(u);
    }
    Err(ParseError::Unsupported)
}
