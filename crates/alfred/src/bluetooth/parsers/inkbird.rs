//! Inkbird IBS-TH / IBS-TH2 ("sps" / "tps"): the temperature rides in the
//! manufacturer id field. data = id (LE) + manufacturer data.

use super::{kind, le_i, le_u, ParseError, Update};
use crate::bluetooth::Advertisement;

pub fn parse(a: &Advertisement) -> Result<Update, ParseError> {
    let name = a.name.as_deref().unwrap_or_default();
    let model = match name {
        "sps" => "IBS-TH",
        "tps" => "IBS-TH2/P01B",
        _ => return Err(ParseError::Unsupported),
    };
    // The last manufacturer entry is the current reading.
    let (id, m) = a.manufacturer_data.iter().next_back().ok_or(ParseError::Unsupported)?;
    if m.len() != 7 {
        return Err(ParseError::Unsupported);
    }
    let mut d = id.to_le_bytes().to_vec();
    d.extend_from_slice(m);
    let mut u = Update { name: a.name.clone(), manufacturer: Some("Inkbird"), model: Some(model.into()), ..Default::default() };
    u.sensor("temperature", kind::TEMPERATURE, le_i(&d[0..2]) as f64 / 100.0, 2);
    if model == "IBS-TH" {
        u.sensor("humidity", kind::HUMIDITY, le_u(&d[2..4]) as f64 / 100.0, 2);
    }
    u.sensor("battery", kind::BATTERY, f64::from(d[7]), 0);
    Ok(u)
}
