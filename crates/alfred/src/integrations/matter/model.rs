//! python-matter-server node data: `MatterNodeData` with a flat attribute map
//! keyed `"endpoint/cluster/attribute"`; structs are objects keyed by field
//! tag (`{"0": 257, "1": 1}`).

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const CL_DESCRIPTOR: u32 = 29;
pub const CL_BASIC_INFO: u32 = 40;
pub const CL_POWER_SOURCE: u32 = 47;
pub const CL_NETWORK_COMMISSIONING: u32 = 49;
pub const CL_THREAD_DIAG: u32 = 53;
pub const CL_BRIDGED_INFO: u32 = 57;
pub const CL_SWITCH: u32 = 59;
pub const CL_ON_OFF: u32 = 6;
pub const CL_LEVEL: u32 = 8;
pub const CL_BOOLEAN_STATE: u32 = 69;
pub const CL_ELECTRICAL_POWER: u32 = 144;
pub const CL_ELECTRICAL_ENERGY: u32 = 145;
pub const CL_DOOR_LOCK: u32 = 257;
pub const CL_WINDOW_COVERING: u32 = 258;
pub const CL_THERMOSTAT: u32 = 513;
pub const CL_FAN: u32 = 514;
pub const CL_COLOR: u32 = 768;
pub const CL_ILLUMINANCE: u32 = 1024;
pub const CL_TEMPERATURE: u32 = 1026;
pub const CL_PRESSURE: u32 = 1027;
pub const CL_FLOW: u32 = 1028;
pub const CL_HUMIDITY: u32 = 1029;
pub const CL_OCCUPANCY: u32 = 1030;
pub const FEATURE_MAP: u32 = 65532;

// Device types.
pub const DT_ON_OFF_LIGHT: u32 = 0x0100;
pub const DT_DIMMABLE_LIGHT: u32 = 0x0101;
pub const DT_COLOR_TEMP_LIGHT: u32 = 0x010C;
pub const DT_EXTENDED_COLOR_LIGHT: u32 = 0x010D;
pub const DT_ON_OFF_PLUG: u32 = 0x010A;
pub const DT_DIMMABLE_PLUG: u32 = 0x010B;
pub const DT_CONTACT_SENSOR: u32 = 0x0015;
pub const DT_WATER_LEAK: u32 = 0x0043;
pub const DT_WATER_FREEZE: u32 = 0x0041;
pub const DT_RAIN: u32 = 0x0044;

pub fn device_type_name(t: u32) -> &'static str {
    match t {
        0x000A => "Door lock",
        0x000E => "Aggregator (bridge)",
        0x000F => "Generic switch",
        0x0011 => "Power source",
        0x0013 => "Bridged node",
        0x0015 => "Contact sensor",
        0x0016 => "Root node",
        0x002B => "Fan",
        0x0041 => "Water freeze detector",
        0x0043 => "Water leak detector",
        0x0044 => "Rain sensor",
        0x0100 => "On/off light",
        0x0101 => "Dimmable light",
        0x0103 => "On/off light switch",
        0x0104 => "Dimmer switch",
        0x0105 => "Color dimmer switch",
        0x0106 => "Light sensor",
        0x0107 => "Occupancy sensor",
        0x010A => "On/off plug-in unit",
        0x010B => "Dimmable plug-in unit",
        0x010C => "Color temperature light",
        0x010D => "Extended color light",
        0x0202 => "Window covering",
        0x0301 => "Thermostat",
        0x0302 => "Temperature sensor",
        0x0305 => "Pressure sensor",
        0x0306 => "Flow sensor",
        0x0307 => "Humidity sensor",
        0x0510 => "Electrical sensor",
        _ => "Other",
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MNode {
    pub node_id: u64,
    pub available: bool,
    pub is_bridge: bool,
    pub date_commissioned: String,
    pub last_interview: String,
    pub attrs: BTreeMap<(u16, u32, u32), Value>,
}

/// `"1/6/0"` → (1, 6, 0).
pub fn parse_path(p: &str) -> Option<(u16, u32, u32)> {
    let mut it = p.split('/');
    let e = it.next()?.parse().ok()?;
    let c = it.next()?.parse().ok()?;
    let a = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((e, c, a))
}

/// Struct field by tag (`"0"`) or name.
pub fn field<'a>(v: &'a Value, tag: u32, name: &str) -> Option<&'a Value> {
    v.get(tag.to_string()).or_else(|| v.get(name)).filter(|x| !x.is_null())
}

impl MNode {
    pub fn from_json(v: &Value) -> Option<Self> {
        let node_id = v.get("node_id").and_then(Value::as_u64)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let attrs = v
            .get("attributes")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter_map(|(k, val)| Some((parse_path(k)?, val.clone()))).collect())
            .unwrap_or_default();
        Some(Self {
            node_id,
            available: v.get("available").and_then(Value::as_bool).unwrap_or(false),
            is_bridge: v.get("is_bridge").and_then(Value::as_bool).unwrap_or(false),
            date_commissioned: s("date_commissioned"),
            last_interview: s("last_interview"),
            attrs,
        })
    }

    /// Attribute value (None when missing or null).
    pub fn attr(&self, ep: u16, cluster: u32, attr: u32) -> Option<&Value> {
        self.attrs.get(&(ep, cluster, attr)).filter(|v| !v.is_null())
    }
    pub fn num(&self, ep: u16, cluster: u32, attr: u32) -> Option<f64> {
        self.attr(ep, cluster, attr).and_then(Value::as_f64)
    }
    pub fn str(&self, ep: u16, cluster: u32, attr: u32) -> Option<String> {
        self.attr(ep, cluster, attr).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
    }
    pub fn has_cluster(&self, ep: u16, cluster: u32) -> bool {
        self.attrs.range((ep, cluster, 0)..=(ep, cluster, u32::MAX)).next().is_some()
    }
    pub fn feature_map(&self, ep: u16, cluster: u32) -> u64 {
        self.attr(ep, cluster, FEATURE_MAP).and_then(Value::as_u64).unwrap_or(0)
    }
    pub fn endpoints(&self) -> BTreeSet<u16> {
        self.attrs.keys().map(|k| k.0).collect()
    }
    pub fn device_types(&self, ep: u16) -> Vec<u32> {
        self.attr(ep, CL_DESCRIPTOR, 0)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|d| field(d, 0, "deviceType").and_then(Value::as_u64)).map(|d| d as u32).collect())
            .unwrap_or_default()
    }
    /// PartsList of an endpoint.
    pub fn parts(&self, ep: u16) -> Vec<u16> {
        self.attr(ep, CL_DESCRIPTOR, 3).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as u16).collect()).unwrap_or_default()
    }

    /// The bridged endpoint owning `ep` (itself or a parent with Bridged
    /// Device Basic Information), if any.
    pub fn bridged_root(&self, ep: u16) -> Option<u16> {
        if self.has_cluster(ep, CL_BRIDGED_INFO) {
            return Some(ep);
        }
        self.endpoints().into_iter().find(|b| self.has_cluster(*b, CL_BRIDGED_INFO) && self.parts(*b).contains(&ep))
    }

    pub fn vendor(&self) -> Option<String> {
        self.str(0, CL_BASIC_INFO, 1)
    }
    pub fn product(&self) -> Option<String> {
        self.str(0, CL_BASIC_INFO, 3)
    }
    pub fn name(&self) -> String {
        self.str(0, CL_BASIC_INFO, 5).or_else(|| self.product()).unwrap_or_else(|| format!("Matter node {}", self.node_id))
    }
    pub fn sw_version(&self) -> Option<String> {
        self.str(0, CL_BASIC_INFO, 10)
    }
    pub fn serial(&self) -> Option<String> {
        self.str(0, CL_BASIC_INFO, 15)
    }

    /// "thread" / "wifi" / "ethernet" from the Network Commissioning features.
    pub fn network_type(&self) -> Option<&'static str> {
        let eps = self.endpoints();
        let f = eps.iter().map(|e| self.feature_map(*e, CL_NETWORK_COMMISSIONING)).find(|f| *f != 0)?;
        Some(if f & 2 != 0 {
            "thread"
        } else if f & 1 != 0 {
            "wifi"
        } else {
            "ethernet"
        })
    }

    pub fn thread_role(&self) -> Option<&'static str> {
        Some(match self.num(0, CL_THREAD_DIAG, 1)? as i64 {
            2 => "sleepy end device",
            3 => "end device",
            4 => "REED",
            5 => "router",
            6 => "leader",
            1 => "unassigned",
            _ => "unspecified",
        })
    }

    /// Apply `attribute_updated` (`path`, value). Returns whether it changed.
    pub fn set_attr(&mut self, path: &str, value: Value) -> bool {
        let Some(k) = parse_path(path) else { return false };
        if self.attrs.get(&k) == Some(&value) {
            return false;
        }
        self.attrs.insert(k, value);
        true
    }
}
