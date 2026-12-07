//! ThermoBeacon / Brifit / Oria hygrometers (service UUID 0xFFF0, the
//! manufacturer id is the device type). data = id (LE) + manufacturer data;
//! only 20-byte packets carry readings.

use super::{kind, le_i, le_u, ParseError, Update};
use crate::bluetooth::Advertisement;

const IDS: [u16; 7] = [0x10, 0x11, 0x14, 0x15, 0x18, 0x1b, 0x30];

fn battery(mv: f64) -> f64 {
    if mv >= 3000.0 {
        100.0
    } else if mv >= 2600.0 {
        60.0 + (mv - 2600.0) * 0.1
    } else if mv >= 2500.0 {
        40.0 + (mv - 2500.0) * 0.2
    } else if mv >= 2450.0 {
        20.0 + (mv - 2450.0) * 0.4
    } else {
        0.0
    }
}

pub fn parse(a: &Advertisement) -> Result<Update, ParseError> {
    if !a.has_service_uuid16(0xfff0) {
        return Err(ParseError::Unsupported);
    }
    for (id, m) in &a.manufacturer_data {
        if !IDS.contains(id) || m.len() != 18 {
            continue;
        }
        let mut d = id.to_le_bytes().to_vec();
        d.extend_from_slice(m);
        let mv = le_u(&d[10..12]) as f64;
        let mut u = Update { name: a.name.clone(), manufacturer: Some("ThermoBeacon"), model: Some(format!("ThermoBeacon {id}")), ..Default::default() };
        u.sensor("temperature", kind::TEMPERATURE, le_i(&d[12..14]) as f64 / 16.0, 2);
        u.sensor("humidity", kind::HUMIDITY, le_u(&d[14..16]) as f64 / 16.0, 2);
        u.sensor("voltage", kind::VOLTAGE, mv / 1000.0, 2);
        u.sensor("battery", kind::BATTERY, battery(mv), 0);
        u.binary("button", "Button", None, d[3] & 0x80 != 0);
        return Ok(u);
    }
    Err(ParseError::Unsupported)
}
