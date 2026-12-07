//! ATC1441 / pvvx custom firmware for Xiaomi LYWSD03MMC & co. (service data
//! UUID 0x181A), plain and encrypted. (The same firmware can also send
//! BTHome, handled by the `bthome` parser.)

use super::{kind, le_i, le_u, ParseError, Update};
use crate::bluetooth::{ccm, Advertisement};

pub const UUID: u16 = 0x181a;

fn decrypt(key: &[u8], mac: &[u8; 6], d: &[u8]) -> Result<Vec<u8>, ParseError> {
    if key.len() != 16 {
        return Err(ParseError::BadKey);
    }
    let mut nonce: Vec<u8> = mac.iter().rev().copied().collect();
    nonce.push((d.len() + 3) as u8);
    nonce.extend_from_slice(&[0x16, 0x1a, 0x18]);
    nonce.push(d[0]);
    ccm::decrypt(key, &nonce, &d[1..d.len() - 4], &d[d.len() - 4..], &[0x11]).ok_or(ParseError::BadKey)
}

pub fn parse(a: &Advertisement, key: Option<&[u8]>) -> Result<Update, ParseError> {
    let d = a.service_data16(UUID).ok_or(ParseError::Unsupported)?;
    let mac = a.mac().unwrap_or_default();
    let mut u = Update { name: a.name.clone(), manufacturer: Some("Xiaomi"), model: Some("LYWSD03MMC".into()), ..Default::default() };
    match d.len() {
        15 => {
            // pvvx custom: MAC (reversed), temp*100, hum*100, mV, batt%, counter, flags.
            u.sw_version = Some("pvvx".into());
            u.sensor("temperature", kind::TEMPERATURE, le_i(&d[6..8]) as f64 / 100.0, 2);
            u.sensor("humidity", kind::HUMIDITY, le_u(&d[8..10]) as f64 / 100.0, 2);
            u.sensor("voltage", kind::VOLTAGE, le_u(&d[10..12]) as f64 / 1000.0, 3);
            u.sensor("battery", kind::BATTERY, f64::from(d[12]), 0);
            u.packet_id = Some(u64::from(d[13]));
        }
        13 => {
            // atc1441: MAC, temp*10 (BE), hum%, batt%, mV (BE), counter.
            u.sw_version = Some("ATC1441".into());
            u.sensor("temperature", kind::TEMPERATURE, f64::from(i16::from_be_bytes([d[6], d[7]])) / 10.0, 1);
            u.sensor("humidity", kind::HUMIDITY, f64::from(d[8]), 0);
            u.sensor("battery", kind::BATTERY, f64::from(d[9]), 0);
            u.sensor("voltage", kind::VOLTAGE, f64::from(u16::from_be_bytes([d[10], d[11]])) / 1000.0, 3);
            u.packet_id = Some(u64::from(d[12]));
        }
        11 => {
            u.encrypted = true;
            u.sw_version = Some("pvvx (encrypted)".into());
            let p = decrypt(key.ok_or(ParseError::NeedsKey)?, &mac, d)?;
            if p.len() < 6 {
                return Err(ParseError::BadKey);
            }
            u.sensor("temperature", kind::TEMPERATURE, le_i(&p[0..2]) as f64 / 100.0, 2);
            u.sensor("humidity", kind::HUMIDITY, le_u(&p[2..4]) as f64 / 100.0, 2);
            u.sensor("battery", kind::BATTERY, f64::from(p[4]), 0);
            u.packet_id = Some(u64::from(d[0]));
        }
        8 => {
            u.encrypted = true;
            u.sw_version = Some("ATC1441 (encrypted)".into());
            let p = decrypt(key.ok_or(ParseError::NeedsKey)?, &mac, d)?;
            if p.len() < 3 {
                return Err(ParseError::BadKey);
            }
            u.sensor("temperature", kind::TEMPERATURE, f64::from(p[0]) / 2.0 - 40.0, 1);
            u.sensor("humidity", kind::HUMIDITY, f64::from(p[1]) / 2.0, 1);
            u.sensor("battery", kind::BATTERY, f64::from(p[2] & 0x7f), 0);
            u.packet_id = Some(u64::from(d[0]));
        }
        _ => return Err(ParseError::Unsupported),
    }
    Ok(u)
}
