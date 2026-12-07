//! HAP accessory database: accessories → services → characteristics, with
//! Apple short type UUIDs, formats, permissions and metadata.

use serde_json::{json, Map, Value};

pub mod svc {
    pub const ACCESSORY_INFORMATION: &str = "3E";
    pub const PROTOCOL_INFORMATION: &str = "A2";
    pub const LIGHTBULB: &str = "43";
    pub const SWITCH: &str = "49";
    pub const OUTLET: &str = "47";
    pub const FAN: &str = "B7";
    pub const WINDOW_COVERING: &str = "8C";
    pub const GARAGE_DOOR: &str = "41";
    pub const LOCK: &str = "45";
    pub const THERMOSTAT: &str = "4A";
    pub const TEMPERATURE: &str = "8A";
    pub const HUMIDITY: &str = "82";
    pub const LIGHT_SENSOR: &str = "84";
    pub const CO2_SENSOR: &str = "97";
    pub const AIR_QUALITY: &str = "8D";
    pub const BATTERY: &str = "96";
    pub const MOTION: &str = "85";
    pub const CONTACT: &str = "80";
    pub const OCCUPANCY: &str = "86";
    pub const LEAK: &str = "83";
    pub const SMOKE: &str = "87";
    pub const CO_SENSOR: &str = "7F";
    pub const SECURITY_SYSTEM: &str = "7E";
    pub const TELEVISION: &str = "D8";
    pub const INPUT_SOURCE: &str = "D9";
    pub const TELEVISION_SPEAKER: &str = "113";
    pub const VALVE: &str = "D0";
}

pub mod ch {
    pub const IDENTIFY: &str = "14";
    pub const MANUFACTURER: &str = "20";
    pub const MODEL: &str = "21";
    pub const NAME: &str = "23";
    pub const SERIAL: &str = "30";
    pub const FIRMWARE: &str = "52";
    pub const VERSION: &str = "37";
    pub const ON: &str = "25";
    pub const BRIGHTNESS: &str = "8";
    pub const HUE: &str = "13";
    pub const SATURATION: &str = "2F";
    pub const COLOR_TEMPERATURE: &str = "CE";
    pub const OUTLET_IN_USE: &str = "26";
    pub const ACTIVE: &str = "B0";
    pub const ROTATION_SPEED: &str = "29";
    pub const ROTATION_DIRECTION: &str = "28";
    pub const SWING_MODE: &str = "B6";
    pub const CURRENT_POSITION: &str = "6D";
    pub const TARGET_POSITION: &str = "7C";
    pub const POSITION_STATE: &str = "72";
    pub const CURRENT_DOOR_STATE: &str = "E";
    pub const TARGET_DOOR_STATE: &str = "32";
    pub const OBSTRUCTION: &str = "24";
    pub const LOCK_CURRENT: &str = "1D";
    pub const LOCK_TARGET: &str = "1E";
    pub const CURRENT_HC: &str = "F";
    pub const TARGET_HC: &str = "33";
    pub const CURRENT_TEMPERATURE: &str = "11";
    pub const TARGET_TEMPERATURE: &str = "35";
    pub const DISPLAY_UNITS: &str = "36";
    pub const COOLING_THRESHOLD: &str = "D";
    pub const HEATING_THRESHOLD: &str = "12";
    pub const CURRENT_HUMIDITY: &str = "10";
    pub const LIGHT_LEVEL: &str = "6B";
    pub const CO2_LEVEL: &str = "93";
    pub const CO2_DETECTED: &str = "92";
    pub const AIR_QUALITY: &str = "95";
    pub const PM25: &str = "C6";
    pub const BATTERY_LEVEL: &str = "68";
    pub const CHARGING_STATE: &str = "8F";
    pub const LOW_BATTERY: &str = "79";
    pub const MOTION_DETECTED: &str = "22";
    pub const CONTACT_STATE: &str = "6A";
    pub const OCCUPANCY_DETECTED: &str = "71";
    pub const LEAK_DETECTED: &str = "70";
    pub const SMOKE_DETECTED: &str = "76";
    pub const CO_DETECTED: &str = "69";
    pub const SECURITY_CURRENT: &str = "66";
    pub const SECURITY_TARGET: &str = "67";
    pub const ACTIVE_IDENTIFIER: &str = "E7";
    pub const CONFIGURED_NAME: &str = "E3";
    pub const SLEEP_DISCOVERY: &str = "E8";
    pub const REMOTE_KEY: &str = "E1";
    pub const POWER_MODE_SELECTION: &str = "DF";
    pub const INPUT_SOURCE_TYPE: &str = "DB";
    pub const IS_CONFIGURED: &str = "D6";
    pub const CURRENT_VISIBILITY: &str = "135";
    pub const IDENTIFIER: &str = "E6";
    pub const MUTE: &str = "11A";
    pub const VOLUME: &str = "119";
    pub const VOLUME_CONTROL_TYPE: &str = "E9";
    pub const VOLUME_SELECTOR: &str = "EA";
    pub const IN_USE: &str = "D2";
    pub const VALVE_TYPE: &str = "D5";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Bool,
    U8,
    U32,
    Int,
    Float,
    Str,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Format::Bool => "bool",
            Format::U8 => "uint8",
            Format::U32 => "uint32",
            Format::Int => "int",
            Format::Float => "float",
            Format::Str => "string",
        }
    }
}

pub const PR: u8 = 1;
pub const PW: u8 = 2;
pub const EV: u8 = 4;

/// What a characteristic reads from / writes to. Interpreted by `mapping`.
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    /// Constant value (accessory info, metadata characteristics).
    Const(Value),
    /// Write-only, accepted and ignored (Identify, PowerModeSelection …).
    Ignore,
    /// Mapping-defined role.
    Role(&'static str),
}

#[derive(Debug, Clone)]
pub struct Char {
    pub iid: u64,
    pub ty: &'static str,
    pub format: Format,
    pub perms: u8,
    pub bind: Bind,
    pub unit: Option<&'static str>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub valid: Option<Vec<u8>>,
}

impl Char {
    pub fn new(ty: &'static str, format: Format, perms: u8, bind: Bind) -> Self {
        Self { iid: 0, ty, format, perms, bind, unit: None, min: None, max: None, step: None, valid: None }
    }
    pub fn unit(mut self, u: &'static str) -> Self {
        self.unit = Some(u);
        self
    }
    pub fn range(mut self, min: f64, max: f64, step: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self.step = Some(step);
        self
    }
    pub fn valid(mut self, v: &[u8]) -> Self {
        self.valid = Some(v.to_vec());
        self
    }

    pub fn readable(&self) -> bool {
        self.perms & PR != 0
    }
    pub fn writable(&self) -> bool {
        self.perms & PW != 0
    }
    pub fn notifies(&self) -> bool {
        self.perms & EV != 0
    }

    /// Clamp/convert a value into this characteristic's format and range.
    pub fn coerce(&self, v: &Value) -> Value {
        let num = || v.as_f64().or_else(|| v.as_bool().map(|b| if b { 1.0 } else { 0.0 })).or_else(|| v.as_str().and_then(|s| s.parse().ok()));
        let clamp = |x: f64| {
            let x = self.min.map_or(x, |m| x.max(m));
            self.max.map_or(x, |m| x.min(m))
        };
        match self.format {
            Format::Bool => json!(v.as_bool().unwrap_or_else(|| num().unwrap_or(0.0) != 0.0)),
            Format::U8 | Format::U32 | Format::Int => json!(clamp(num().unwrap_or(self.min.unwrap_or(0.0))).round() as i64),
            Format::Float => {
                let x = clamp(num().unwrap_or(self.min.unwrap_or(0.0)));
                let x = match self.step {
                    Some(s) if s > 0.0 => ((x / s).round() * s * 1e6).round() / 1e6,
                    _ => x,
                };
                json!(x)
            }
            Format::Str => match v {
                Value::String(s) => json!(s.chars().take(64).collect::<String>()),
                Value::Null => json!(""),
                other => json!(other.to_string()),
            },
        }
    }

    /// Validate a controller write; `None` = invalid value (status -70410).
    pub fn accept(&self, v: &Value) -> Option<Value> {
        let ok = match self.format {
            Format::Bool => v.is_boolean() || v.as_u64().is_some_and(|n| n <= 1),
            Format::Str => v.is_string(),
            _ => v.is_number(),
        };
        if !ok {
            return None;
        }
        if let (Some(valid), Some(n)) = (&self.valid, v.as_u64()) {
            if !valid.contains(&(n as u8)) {
                return None;
            }
        }
        Some(self.coerce(v))
    }

    pub fn perms_json(&self) -> Value {
        let mut p = vec![];
        if self.readable() {
            p.push("pr");
        }
        if self.writable() {
            p.push("pw");
        }
        if self.notifies() {
            p.push("ev");
        }
        json!(p)
    }

    /// Metadata keys of `/accessories` and `meta=1`.
    pub fn meta(&self, o: &mut Map<String, Value>) {
        o.insert("format".into(), json!(self.format.name()));
        if let Some(u) = self.unit {
            o.insert("unit".into(), json!(u));
        }
        if let Some(m) = self.min {
            o.insert("minValue".into(), json!(m));
        }
        if let Some(m) = self.max {
            o.insert("maxValue".into(), json!(m));
        }
        if let Some(m) = self.step {
            o.insert("minStep".into(), json!(m));
        }
        if let Some(v) = &self.valid {
            o.insert("valid-values".into(), json!(v));
        }
        if self.format == Format::Str {
            o.insert("maxLen".into(), json!(64));
        }
    }
}

#[derive(Debug, Clone)]
pub struct Service {
    pub iid: u64,
    pub ty: &'static str,
    pub primary: bool,
    pub hidden: bool,
    /// Indices (into the accessory's services) of linked services.
    pub links: Vec<usize>,
    pub chars: Vec<Char>,
}

impl Service {
    pub fn new(ty: &'static str, chars: Vec<Char>) -> Self {
        Self { iid: 0, ty, primary: false, hidden: false, links: vec![], chars }
    }
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Accessory {
    pub aid: u64,
    /// Entity behind it (`None` for the bridge itself).
    pub entity_id: Option<String>,
    pub kind: &'static str,
    pub category: u8,
    pub services: Vec<Service>,
    /// TVs: remote entity on the same device (RemoteKey → `remote.send_command`).
    pub remote: Option<String>,
    /// TVs: input sources in ActiveIdentifier order (1-based).
    pub sources: Vec<String>,
}

impl Accessory {
    /// Assign instance ids: 1 = accessory information service, then sequential.
    pub fn assign_iids(&mut self) {
        let mut next = 1;
        for s in &mut self.services {
            s.iid = next;
            next += 1;
            for c in &mut s.chars {
                c.iid = next;
                next += 1;
            }
        }
    }

    pub fn char(&self, iid: u64) -> Option<&Char> {
        self.services.iter().flat_map(|s| &s.chars).find(|c| c.iid == iid)
    }

    pub fn chars(&self) -> impl Iterator<Item = &Char> {
        self.services.iter().flat_map(|s| &s.chars)
    }

    /// Structure only (no values): used for the configuration hash (`c#`).
    pub fn signature(&self) -> String {
        let mut s = format!("{}:", self.aid);
        for sv in &self.services {
            s.push_str(&format!("[{}{}", sv.ty, sv.iid));
            for c in &sv.chars {
                s.push_str(&format!(",{}{}{}{:?}{:?}{:?}", c.ty, c.iid, c.perms, c.min, c.max, c.valid));
                if let Bind::Const(v) = &c.bind {
                    s.push_str(&v.to_string());
                }
            }
            s.push(']');
        }
        s
    }

    /// `/accessories` JSON; `value` provides current values.
    pub fn to_json(&self, value: &dyn Fn(&Char) -> Value) -> Value {
        let services: Vec<Value> = self
            .services
            .iter()
            .map(|s| {
                let chars: Vec<Value> = s
                    .chars
                    .iter()
                    .map(|c| {
                        let mut o = Map::new();
                        o.insert("iid".into(), json!(c.iid));
                        o.insert("type".into(), json!(c.ty));
                        o.insert("perms".into(), c.perms_json());
                        c.meta(&mut o);
                        if c.readable() {
                            o.insert("value".into(), value(c));
                        }
                        Value::Object(o)
                    })
                    .collect();
                let mut o = Map::new();
                o.insert("iid".into(), json!(s.iid));
                o.insert("type".into(), json!(s.ty));
                o.insert("characteristics".into(), json!(chars));
                if s.primary {
                    o.insert("primary".into(), json!(true));
                }
                if s.hidden {
                    o.insert("hidden".into(), json!(true));
                }
                if !s.links.is_empty() {
                    o.insert("linked".into(), json!(s.links.iter().filter_map(|i| self.services.get(*i)).map(|l| l.iid).collect::<Vec<_>>()));
                }
                Value::Object(o)
            })
            .collect();
        json!({ "aid": self.aid, "services": services })
    }
}

/// Accessory Information service (first service, iid 1).
pub fn info_service(name: &str, manufacturer: &str, model: &str, serial: &str, firmware: &str) -> Service {
    let s = |ty, v: &str| Char::new(ty, Format::Str, PR, Bind::Const(json!(v.chars().take(64).collect::<String>())));
    Service::new(
        svc::ACCESSORY_INFORMATION,
        vec![
            Char::new(ch::IDENTIFY, Format::Bool, PW, Bind::Ignore),
            s(ch::MANUFACTURER, manufacturer),
            s(ch::MODEL, model),
            s(ch::NAME, name),
            s(ch::SERIAL, serial),
            s(ch::FIRMWARE, firmware),
        ],
    )
}

pub mod category {
    pub const OTHER: u8 = 1;
    pub const BRIDGE: u8 = 2;
    pub const FAN: u8 = 3;
    pub const GARAGE_DOOR: u8 = 4;
    pub const LIGHTBULB: u8 = 5;
    pub const DOOR_LOCK: u8 = 6;
    pub const OUTLET: u8 = 7;
    pub const SWITCH: u8 = 8;
    pub const THERMOSTAT: u8 = 9;
    pub const SENSOR: u8 = 10;
    pub const ALARM_SYSTEM: u8 = 11;
    pub const WINDOW_COVERING: u8 = 14;
    pub const PROGRAMMABLE_SWITCH: u8 = 15;
    pub const SPRINKLER: u8 = 28;
    pub const FAUCET: u8 = 29;
    pub const TELEVISION: u8 = 31;
}
