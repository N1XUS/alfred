//! Apple iBeacon (manufacturer 0x004C, `02 15` + UUID + major + minor + power).
//! One logical device per `uuid_major_minor`, with an RSSI-based distance estimate.

use super::{kind, ParseError, Update};
use crate::bluetooth::Advertisement;

pub const APPLE: u16 = 0x004c;

/// UUIDs that are not presence beacons (Tilt hydrometers).
fn banned(uuid: &str) -> bool {
    let u = uuid.replace('-', "");
    (u.starts_with("a495bb") && u.ends_with("0c5b14b44b5121370f02d74de")) || u == "1ca92e23f0874df7b9a2fd4b716a4bf6"
}

/// Distance in metres from measured power at 1 m and RSSI (ibeacon-ble formula).
pub fn distance(power: i16, rssi: i16) -> Option<f64> {
    if rssi == 0 || power == 0 {
        return None;
    }
    let ratio = f64::from(rssi) / f64::from(power);
    let d = if ratio < 1.0 { ratio.powi(10) } else { 0.89976 * ratio.powf(7.7095) + 0.111 };
    Some(d.min(400.0))
}

pub struct Beacon {
    pub uuid: String,
    pub major: u16,
    pub minor: u16,
    pub power: i8,
}

pub fn decode(a: &Advertisement) -> Option<Beacon> {
    let d = a.manufacturer_data.get(&APPLE)?;
    if d.len() < 23 || d[0] != 0x02 || d[1] != 0x15 {
        return None;
    }
    let h = hex::encode(&d[2..18]);
    let uuid = format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]);
    Some(Beacon { uuid, major: u16::from_be_bytes([d[18], d[19]]), minor: u16::from_be_bytes([d[20], d[21]]), power: d[22] as i8 })
}

pub fn parse(a: &Advertisement) -> Result<Update, ParseError> {
    let b = decode(a).ok_or(ParseError::Unsupported)?;
    if banned(&b.uuid) {
        return Err(ParseError::Unsupported);
    }
    let mut u = Update {
        device_key: format!("{}_{}_{}", b.uuid, b.major, b.minor),
        name: Some(a.name.clone().unwrap_or_else(|| format!("iBeacon {}.{}", b.major, b.minor))),
        model: Some("iBeacon".into()),
        ..Default::default()
    };
    if let Some(dist) = distance(i16::from(b.power), a.rssi) {
        u.sensor("estimated_distance", kind::ESTIMATED_DISTANCE, dist, 1);
    }
    u.sensor("power", kind::POWER_DBM, f64::from(b.power), 0);
    u.sensor_value("uuid", super::Kind { diagnostic: true, ..kind::TEXT }, serde_json::json!(b.uuid));
    u.sensor("major", super::Kind { diagnostic: true, name: "Major", ..kind::COUNT }, f64::from(b.major), 0);
    u.sensor("minor", super::Kind { diagnostic: true, name: "Minor", ..kind::COUNT }, f64::from(b.minor), 0);
    Ok(u)
}
