//! What the learning engine knows about the home: entities, their areas and
//! the role each one plays as evidence (motion, door, light, presence …).

use super::journal::EPOCH;
use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Motion,
    Presence,
    Door,
    Window,
    Moisture,
    Light,
    Switch,
    Fan,
    Cover,
    Media,
    Lock,
    Climate,
    Valve,
    Alarm,
    Power,
    Illuminance,
    Humidity,
    Temperature,
    Battery,
    Price,
    Other,
}

impl Role {
    /// Things people operate (candidates for learned actions).
    pub fn is_actuator(self) -> bool {
        matches!(self, Role::Light | Role::Switch | Role::Fan | Role::Cover | Role::Media | Role::Lock | Role::Climate | Role::Valve)
    }
    pub fn is_numeric(self) -> bool {
        matches!(self, Role::Power | Role::Illuminance | Role::Humidity | Role::Temperature | Role::Battery | Role::Price)
    }
    pub fn label(self) -> &'static str {
        match self {
            Role::Motion => "motion sensor",
            Role::Presence => "presence",
            Role::Door => "door contact",
            Role::Window => "window contact",
            Role::Moisture => "leak sensor",
            Role::Light => "light",
            Role::Switch => "switch",
            Role::Fan => "fan",
            Role::Cover => "cover",
            Role::Media => "media player",
            Role::Lock => "lock",
            Role::Climate => "thermostat",
            Role::Valve => "valve",
            Role::Alarm => "alarm panel",
            Role::Power => "power meter",
            Role::Illuminance => "light sensor",
            Role::Humidity => "humidity sensor",
            Role::Temperature => "temperature sensor",
            Role::Battery => "battery",
            Role::Price => "energy price",
            Role::Other => "entity",
        }
    }
}

#[derive(Debug, Clone)]
pub struct EntInfo {
    pub entity_id: String,
    pub name: String,
    pub area: Option<String>,
    pub device: Option<String>,
    pub role: Role,
}

#[derive(Debug, Clone)]
pub struct Topology {
    pub ents: HashMap<String, EntInfo>,
    /// area id → name
    pub areas: BTreeMap<String, String>,
    pub tz: Tz,
}

impl Default for Topology {
    fn default() -> Self {
        Self { ents: HashMap::new(), areas: BTreeMap::new(), tz: chrono_tz::UTC }
    }
}

/// Infer the evidence role of an entity from domain / device class / unit / name.
pub fn role_of(entity_id: &str, device_class: Option<&str>, unit: Option<&str>, name: &str) -> Role {
    let (domain, obj) = entity_id.split_once('.').unwrap_or(("", ""));
    let text = format!("{obj} {}", name.to_lowercase());
    let has = |w: &str| text.contains(w);
    match domain {
        "binary_sensor" => match device_class.unwrap_or("") {
            "motion" | "occupancy" | "presence" => Role::Motion,
            "door" | "garage_door" => Role::Door,
            "window" => Role::Window,
            "opening" if has("door") => Role::Door,
            "opening" => Role::Window,
            "moisture" => Role::Moisture,
            _ if has("motion") || has("occupancy") || has("pir") => Role::Motion,
            _ if has("door") => Role::Door,
            _ if has("window") => Role::Window,
            _ if has("leak") || has("water") => Role::Moisture,
            _ => Role::Other,
        },
        "person" | "device_tracker" => Role::Presence,
        "light" => Role::Light,
        "switch" | "input_boolean" => Role::Switch,
        "fan" => Role::Fan,
        "cover" => Role::Cover,
        "media_player" => Role::Media,
        "lock" => Role::Lock,
        "climate" => Role::Climate,
        "valve" => Role::Valve,
        "alarm_control_panel" => Role::Alarm,
        "sensor" => match (device_class.unwrap_or(""), unit.unwrap_or("")) {
            ("power", _) | (_, "W") | (_, "kW") => Role::Power,
            ("illuminance", _) | (_, "lx") => Role::Illuminance,
            ("humidity", _) => Role::Humidity,
            ("battery", _) => Role::Battery,
            ("temperature", _) | (_, "°C") | (_, "°F") => Role::Temperature,
            ("monetary", _) => Role::Price,
            (_, u) if u.contains("/kWh") => Role::Price,
            (_, "%") if has("battery") => Role::Battery,
            (_, "%") if has("humid") => Role::Humidity,
            _ => Role::Other,
        },
        _ => Role::Other,
    }
}

impl Topology {
    pub fn info(&self, entity_id: &str) -> Option<&EntInfo> {
        self.ents.get(entity_id)
    }

    pub fn add(&mut self, entity_id: &str, name: &str, area: Option<&str>, device_class: Option<&str>, unit: Option<&str>) -> Role {
        let role = role_of(entity_id, device_class, unit, name);
        if let Some(a) = area {
            self.areas.entry(a.to_owned()).or_insert_with(|| a.replace('_', " "));
        }
        self.ents.insert(
            entity_id.to_owned(),
            EntInfo { entity_id: entity_id.to_owned(), name: name.to_owned(), area: area.map(str::to_owned), device: None, role },
        );
        role
    }

    pub fn area_name(&self, id: &str) -> String {
        self.areas.get(id).cloned().unwrap_or_else(|| id.replace('_', " "))
    }

    pub fn name(&self, entity_id: &str) -> String {
        self.ents.get(entity_id).map(|e| e.name.clone()).unwrap_or_else(|| entity_id.to_owned())
    }

    pub fn persons(&self) -> Vec<String> {
        let mut v: Vec<String> =
            self.ents.values().filter(|e| e.role == Role::Presence && e.entity_id.starts_with("person.")).map(|e| e.entity_id.clone()).collect();
        if v.is_empty() {
            v = self.ents.values().filter(|e| e.role == Role::Presence).map(|e| e.entity_id.clone()).collect();
        }
        v.sort();
        v
    }

    pub fn in_area(&self, area: &str, role: Role) -> Vec<&EntInfo> {
        let mut v: Vec<&EntInfo> = self.ents.values().filter(|e| e.role == role && e.area.as_deref() == Some(area)).collect();
        v.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        v
    }

    pub fn local(&self, t: u32) -> DateTime<Tz> {
        Utc.timestamp_opt(t as i64 + EPOCH, 0).single().unwrap_or_else(Utc::now).with_timezone(&self.tz)
    }

    /// Minutes since local midnight.
    pub fn minute_of_day(&self, t: u32) -> u32 {
        let l = self.local(t);
        l.hour() * 60 + l.minute()
    }

    /// Local calendar day number (days since 1970-01-01 in local time).
    pub fn day(&self, t: u32) -> i32 {
        self.local(t).date_naive().num_days_from_ce()
    }

    /// 0 = Monday.
    pub fn weekday(&self, t: u32) -> usize {
        self.local(t).weekday().num_days_from_monday() as usize
    }

    /// Journal time of local midnight starting `day`.
    pub fn day_start(&self, day: i32) -> u32 {
        let d = chrono::NaiveDate::from_num_days_from_ce_opt(day).unwrap_or_default();
        let local = self.tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap_or_default()).earliest();
        local.map(|l| (l.with_timezone(&Utc).timestamp() - EPOCH).max(0) as u32).unwrap_or(0)
    }
}

pub fn fmt_minute(m: f32) -> String {
    let m = (m.round() as i64).rem_euclid(1440);
    format!("{:02}:{:02}", m / 60, m % 60)
}

pub const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
