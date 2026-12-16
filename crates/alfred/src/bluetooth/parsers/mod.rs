//! Passive advertisement parsers. Each turns one [`Advertisement`] into
//! [`Update`]s: sensor readings, binary sensors and events, with HA device
//! classes / units.

pub mod atc;
pub mod bthome;
pub mod govee;
pub mod ibeacon;
pub mod inkbird;
pub mod switchbot;
pub mod thermobeacon;
pub mod xiaomi;

use super::Advertisement;
use serde_json::{Map, Value};

/// How a sensor is presented (HA sensor description).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kind {
    pub name: &'static str,
    pub device_class: Option<&'static str>,
    pub unit: Option<&'static str>,
    pub state_class: Option<&'static str>,
    pub diagnostic: bool,
}

const fn k(name: &'static str, device_class: Option<&'static str>, unit: Option<&'static str>) -> Kind {
    Kind { name, device_class, unit, state_class: Some("measurement"), diagnostic: false }
}

pub mod kind {
    use super::{k, Kind};
    pub const TEMPERATURE: Kind = k("Temperature", Some("temperature"), Some("°C"));
    pub const DEWPOINT: Kind = k("Dew point", Some("temperature"), Some("°C"));
    pub const HUMIDITY: Kind = k("Humidity", Some("humidity"), Some("%"));
    pub const MOISTURE: Kind = k("Moisture", Some("moisture"), Some("%"));
    pub const BATTERY: Kind = Kind { diagnostic: true, ..k("Battery", Some("battery"), Some("%")) };
    pub const VOLTAGE: Kind = Kind { diagnostic: true, ..k("Voltage", Some("voltage"), Some("V")) };
    pub const SIGNAL: Kind = Kind { diagnostic: true, ..k("Signal strength", Some("signal_strength"), Some("dBm")) };
    pub const PRESSURE: Kind = k("Pressure", Some("pressure"), Some("hPa"));
    pub const ILLUMINANCE: Kind = k("Illuminance", Some("illuminance"), Some("lx"));
    pub const CONDUCTIVITY: Kind = k("Conductivity", Some("conductivity"), Some("µS/cm"));
    pub const MASS_KG: Kind = k("Mass", Some("weight"), Some("kg"));
    pub const MASS_LB: Kind = k("Mass", Some("weight"), Some("lb"));
    pub const COUNT: Kind = k("Count", None, None);
    pub const ENERGY: Kind = Kind { state_class: Some("total_increasing"), ..k("Energy", Some("energy"), Some("kWh")) };
    pub const POWER: Kind = k("Power", Some("power"), Some("W"));
    pub const ELEC_VOLTAGE: Kind = k("Voltage", Some("voltage"), Some("V"));
    pub const CURRENT: Kind = k("Current", Some("current"), Some("A"));
    pub const PM25: Kind = k("PM2.5", Some("pm25"), Some("µg/m³"));
    pub const PM10: Kind = k("PM10", Some("pm10"), Some("µg/m³"));
    pub const CO2: Kind = k("Carbon dioxide", Some("carbon_dioxide"), Some("ppm"));
    pub const TVOC: Kind = k("VOC", Some("volatile_organic_compounds"), Some("µg/m³"));
    pub const ROTATION: Kind = k("Rotation", None, Some("°"));
    pub const DISTANCE_MM: Kind = k("Distance", Some("distance"), Some("mm"));
    pub const DISTANCE_M: Kind = k("Distance", Some("distance"), Some("m"));
    pub const ESTIMATED_DISTANCE: Kind = k("Estimated distance", Some("distance"), Some("m"));
    pub const DURATION: Kind = k("Duration", Some("duration"), Some("s"));
    pub const SPEED: Kind = k("Speed", Some("speed"), Some("m/s"));
    pub const UV_INDEX: Kind = k("UV index", None, None);
    pub const VOLUME_L: Kind = k("Volume", Some("volume"), Some("L"));
    pub const VOLUME_ML: Kind = k("Volume", Some("volume"), Some("mL"));
    pub const VOLUME_STORAGE: Kind = k("Volume storage", Some("volume_storage"), Some("L"));
    pub const VOLUME_FLOW: Kind = k("Volume flow rate", Some("volume_flow_rate"), Some("m³/h"));
    pub const GAS: Kind = Kind { state_class: Some("total_increasing"), ..k("Gas", Some("gas"), Some("m³")) };
    pub const WATER: Kind = Kind { state_class: Some("total_increasing"), ..k("Water", Some("water"), Some("L")) };
    pub const VOLUME_TOTAL: Kind = Kind { state_class: Some("total_increasing"), ..k("Volume", Some("volume"), Some("L")) };
    pub const TIMESTAMP: Kind = Kind { state_class: None, ..k("Timestamp", Some("timestamp"), None) };
    pub const ACCELERATION: Kind = k("Acceleration", None, Some("m/s²"));
    pub const GYROSCOPE: Kind = k("Gyroscope", None, Some("°/s"));
    pub const TEXT: Kind = Kind { state_class: None, ..k("Text", None, None) };
    pub const RAW: Kind = Kind { state_class: None, ..k("Raw", None, None) };
    pub const DIRECTION: Kind = k("Direction", None, Some("°"));
    pub const PRECIPITATION: Kind = k("Precipitation", Some("precipitation"), Some("mm"));
    pub const CHANNEL: Kind = k("Channel", None, None);
    pub const ROTATIONAL_SPEED: Kind = k("Rotational speed", None, Some("rpm"));
    pub const LIGHT_LEVEL: Kind = k("Light level", None, None);
    pub const SETTINGS_REVISION: Kind = Kind { diagnostic: true, ..k("Settings revision", None, None) };
    pub const FREQUENCY: Kind = k("Frequency", Some("frequency"), Some("Hz"));
    pub const PROGRESS: Kind = k("Progress", None, Some("%"));
    pub const POSITION: Kind = k("Position", None, Some("%"));
    pub const BUTTON_COUNT: Kind = Kind { state_class: Some("total_increasing"), ..k("Button presses", None, None) };
    pub const POWER_DBM: Kind = Kind { diagnostic: true, ..k("Transmit power", Some("signal_strength"), Some("dBm")) };
    pub const NO_MOTION: Kind = Kind { diagnostic: false, ..k("No motion time", Some("duration"), Some("s")) };
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Unique per device: "temperature", "temperature_2", "battery" …
    pub key: String,
    pub kind: Kind,
    pub value: Value,
    /// Display precision (decimals).
    pub precision: Option<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Binary {
    pub key: String,
    pub name: &'static str,
    pub device_class: Option<&'static str>,
    pub on: bool,
}

/// A stateless event (button press, dimmer rotation): fired on the bus and
/// usable as a device trigger (type = `key`, subtype = `event`).
#[derive(Debug, Clone, PartialEq)]
pub struct DevEvent {
    /// "button", "button_2", "dimmer" …
    pub key: String,
    /// "press", "long_press", "rotate_left" …
    pub event: String,
    pub data: Map<String, Value>,
}

/// One parsed advertisement for one logical device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Update {
    /// Logical device within the entry (empty = the entry's device; iBeacon:
    /// "uuid_major_minor").
    pub device_key: String,
    pub name: Option<String>,
    pub manufacturer: Option<&'static str>,
    pub model: Option<String>,
    pub sw_version: Option<String>,
    pub sensors: Vec<Reading>,
    pub binary: Vec<Binary>,
    pub events: Vec<DevEvent>,
    pub encrypted: bool,
    /// Trigger-based device: do not mark it unavailable when silent.
    pub sleepy: bool,
    /// Packet counter (same counter twice = repeated packet, skipped).
    pub packet_id: Option<u64>,
}

impl Update {
    pub fn sensor(&mut self, key: &str, kind: Kind, v: f64, precision: u8) {
        self.sensors.push(Reading { key: key.into(), kind, value: num(v, precision), precision: Some(precision) });
    }
    pub fn sensor_value(&mut self, key: &str, kind: Kind, v: Value) {
        self.sensors.push(Reading { key: key.into(), kind, value: v, precision: None });
    }
    pub fn binary(&mut self, key: &str, name: &'static str, device_class: Option<&'static str>, on: bool) {
        self.binary.push(Binary { key: key.into(), name, device_class, on });
    }
    pub fn event(&mut self, key: &str, event: &str, data: Map<String, Value>) {
        self.events.push(DevEvent { key: key.into(), event: event.into(), data });
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.sensors.iter().find(|r| r.key == key).map(|r| &r.value)
    }
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Value::as_f64)
    }
    pub fn get_bin(&self, key: &str) -> Option<bool> {
        self.binary.iter().find(|b| b.key == key).map(|b| b.on)
    }
}

/// Round to `precision` decimals as a JSON number (integers stay integers).
pub fn num(v: f64, precision: u8) -> Value {
    let p = 10f64.powi(i32::from(precision));
    let r = (v * p).round() / p;
    if precision == 0 {
        Value::from(r as i64)
    } else {
        serde_json::Number::from_f64(r).map(Value::Number).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// Encrypted, no bindkey configured.
    NeedsKey,
    /// Decryption failed (wrong bindkey).
    BadKey,
    /// Not a payload this parser handles.
    Unsupported,
    Invalid(String),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::NeedsKey => write!(f, "encrypted advertisement: a bindkey is required"),
            ParseError::BadKey => write!(f, "decryption failed: wrong bindkey?"),
            ParseError::Unsupported => write!(f, "unsupported advertisement"),
            ParseError::Invalid(s) => write!(f, "invalid advertisement: {s}"),
        }
    }
}

pub type ParseResult = Result<Vec<Update>, ParseError>;

/// Per-entry parser settings.
#[derive(Debug, Clone, Default)]
pub struct ParseCtx {
    pub bindkey: Option<Vec<u8>>,
}

/// Parse an advertisement for an integration domain. `None`: domain has no parser.
pub fn parse(domain: &str, a: &Advertisement, ctx: &ParseCtx) -> Option<ParseResult> {
    Some(match domain {
        "bthome" => bthome::parse(a, ctx.bindkey.as_deref()).map(|u| vec![u]),
        "xiaomi_ble" => {
            if a.service_data16(0x181a).is_some() && a.service_data16(0xfe95).is_none() {
                atc::parse(a, ctx.bindkey.as_deref()).map(|u| vec![u])
            } else {
                xiaomi::parse(a, ctx.bindkey.as_deref()).map(|u| vec![u])
            }
        }
        "govee_ble" => govee::parse(a).map(|u| vec![u]),
        "switchbot" => switchbot::parse(a).map(|u| vec![u]),
        "ibeacon" => ibeacon::parse(a).map(|u| vec![u]),
        "inkbird" => inkbird::parse(a).map(|u| vec![u]),
        "thermobeacon" => thermobeacon::parse(a).map(|u| vec![u]),
        _ => return None,
    })
}

/// Inbox description of a discovered device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Describe {
    pub title: String,
    pub model: Option<String>,
    pub encrypted: bool,
    /// Overrides the address as unique id (single-instance integrations).
    pub unique_id: Option<String>,
}

/// `None`: no parser for this domain; `Some(None)`: not a supported device.
pub fn describe(domain: &str, a: &Advertisement) -> Option<Option<Describe>> {
    let r = parse(domain, a, &ParseCtx::default())?;
    let suffix = a.address.replace(':', "");
    let suffix = &suffix[suffix.len().saturating_sub(4)..];
    Some(match r {
        Ok(u) => {
            let u = u.into_iter().next()?;
            if domain == "ibeacon" {
                return Some(Some(Describe {
                    title: "iBeacon Tracker".into(),
                    model: Some("iBeacon".into()),
                    encrypted: false,
                    unique_id: Some("ibeacon".into()),
                }));
            }
            let model = u.model.clone();
            let title = u.name.clone().or_else(|| a.name.clone()).unwrap_or_else(|| format!("{} {suffix}", model.as_deref().unwrap_or(domain)));
            Some(Describe { title, model, encrypted: u.encrypted, unique_id: None })
        }
        Err(ParseError::NeedsKey) => {
            let model = match domain {
                "xiaomi_ble" => xiaomi::model_of(a),
                _ => None,
            };
            let title = a.name.clone().unwrap_or_else(|| format!("{} {suffix}", model.as_deref().unwrap_or(domain)));
            Some(Describe { title, model, encrypted: true, unique_id: None })
        }
        Err(_) => None,
    })
}

/// Parse a hex bindkey (whitespace tolerated).
pub fn parse_bindkey(s: &str) -> anyhow::Result<Vec<u8>> {
    let h: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let k = hex::decode(&h).map_err(|_| anyhow::anyhow!("bindkey must be hexadecimal"))?;
    if k.len() != 16 && k.len() != 12 {
        anyhow::bail!("bindkey must be 32 hex characters (24 for legacy Xiaomi devices)");
    }
    Ok(k)
}

pub(crate) fn le_u(b: &[u8]) -> u64 {
    b.iter().rev().fold(0u64, |acc, x| (acc << 8) | u64::from(*x))
}

pub(crate) fn le_i(b: &[u8]) -> i64 {
    let u = le_u(b);
    let bits = b.len() * 8;
    if bits == 0 || bits >= 64 {
        return u as i64;
    }
    if u & (1 << (bits - 1)) != 0 {
        (u as i64) - (1i64 << bits)
    } else {
        u as i64
    }
}
