//! SwitchBot passive advertisements (service data 0xFD3D / legacy 0x0D00,
//! manufacturer data 0x0969). Read-only: Bot / Curtain control needs a GATT
//! connection, which Alfred does not make (see docs/bluetooth.md).

use super::{kind, ParseError, Update};
use crate::bluetooth::Advertisement;

pub const MFR_ID: u16 = 0x0969;

fn temp_hum(u: &mut Update, t: &[u8]) {
    let sign = if t[1] & 0x80 != 0 { 1.0 } else { -1.0 };
    let temp = sign * (f64::from(t[1] & 0x7f) + f64::from(t[0] & 0x0f) / 10.0);
    let hum = f64::from(t[2] & 0x7f);
    if temp == 0.0 && hum == 0.0 {
        return;
    }
    u.sensor("temperature", kind::TEMPERATURE, temp, 1);
    u.sensor("humidity", kind::HUMIDITY, hum, 0);
}

pub fn parse(a: &Advertisement) -> Result<Update, ParseError> {
    let svc = a.service_data16(0xfd3d).or_else(|| a.service_data16(0x0d00)).ok_or(ParseError::Unsupported)?;
    if svc.len() < 3 {
        return Err(ParseError::Unsupported);
    }
    let mfr: &[u8] = [2409u16, 741, 89].iter().find_map(|id| a.manufacturer_data.get(id)).map(Vec::as_slice).unwrap_or(&[]);
    let model = char::from(svc[0] & 0x7f);
    if svc[0] & 0x80 != 0 {
        return Err(ParseError::Invalid("encrypted SwitchBot models are not supported".into()));
    }
    let mut u = Update { name: a.name.clone(), manufacturer: Some("SwitchBot"), ..Default::default() };
    let battery = f64::from(svc[2] & 0x7f);
    match model {
        'T' | 'i' | 'w' => {
            u.model = Some(
                match model {
                    'T' => "Meter",
                    'i' => "Meter Plus",
                    _ => "Outdoor Meter",
                }
                .into(),
            );
            let t = if mfr.len() >= 11 {
                &mfr[8..11]
            } else if svc.len() >= 6 {
                &svc[3..6]
            } else {
                return Err(ParseError::Unsupported);
            };
            temp_hum(&mut u, t);
            u.sensor("battery", kind::BATTERY, battery, 0);
        }
        'd' => {
            u.model = Some("Contact Sensor".into());
            let (motion, open, timeout, light, buttons) = if mfr.len() >= 13 {
                (mfr[7] & 0x80 != 0, mfr[7] & 0x10 != 0, mfr[7] & 0x20 != 0, mfr[7] & 0x40 != 0, mfr[12] & 0x0f)
            } else if svc.len() >= 9 {
                (svc[1] & 0x40 != 0, svc[3] & 0x02 != 0, svc[3] & 0x04 != 0, svc[3] & 0x01 != 0, svc[8] & 0x0f)
            } else {
                return Err(ParseError::Unsupported);
            };
            u.binary("contact", "Contact", Some("door"), open || timeout);
            u.binary("motion", "Motion", Some("motion"), motion);
            u.binary("light", "Light", Some("light"), light);
            u.sensor("button_count", kind::BUTTON_COUNT, f64::from(buttons), 0);
            u.sensor("battery", kind::BATTERY, battery, 0);
        }
        's' => {
            u.model = Some("Motion Sensor".into());
            if svc.len() < 6 {
                return Err(ParseError::Unsupported);
            }
            let (mut motion, mut light) = (svc[1] & 0x40 != 0, svc[5] & 0x02 != 0);
            if mfr.len() >= 8 {
                motion = mfr[7] & 0x40 != 0;
                light = mfr[7] & 0x20 != 0;
            }
            u.binary("motion", "Motion", Some("motion"), motion);
            u.binary("light", "Light", Some("light"), light);
            u.sensor("battery", kind::BATTERY, battery, 0);
        }
        'H' => {
            u.model = Some("Bot".into());
            let switch_mode = svc[1] & 0x80 != 0;
            if switch_mode {
                u.binary("switch", "Switch", Some("power"), svc[1] & 0x40 == 0);
            }
            u.sensor("battery", kind::BATTERY, battery, 0);
        }
        'c' | '{' => {
            u.model = Some(if model == 'c' { "Curtain" } else { "Curtain 3" }.into());
            let (d, batt) = if mfr.len() >= 11 {
                (&mfr[8..11], if mfr.len() >= 13 { f64::from(mfr[12] & 0x7f) } else { battery })
            } else if svc.len() >= 6 {
                (&svc[3..6], battery)
            } else {
                return Err(ParseError::Unsupported);
            };
            let pos = f64::from((d[0] & 0x7f).min(100));
            u.sensor("position", kind::POSITION, 100.0 - pos, 0);
            u.binary("moving", "Moving", Some("moving"), d[0] & 0x80 != 0);
            u.sensor("light_level", kind::LIGHT_LEVEL, f64::from((d[1] >> 4) & 0x0f), 0);
            u.binary("calibrated", "Calibrated", None, svc[1] & 0x40 != 0);
            u.sensor("battery", kind::BATTERY, batt, 0);
        }
        _ => return Err(ParseError::Unsupported),
    }
    Ok(u)
}
