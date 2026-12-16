//! zwave-js-server data model: nodes and values as sent in the
//! `start_listening` state dump, kept up to date from node events.
//!
//! Parsing is lenient (unknown fields ignored, missing ones defaulted) so that
//! newer server schemas keep working.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const CC_BASIC: u16 = 0x20;
pub const CC_BINARY_SWITCH: u16 = 0x25;
pub const CC_MULTILEVEL_SWITCH: u16 = 0x26;
pub const CC_BINARY_SENSOR: u16 = 0x30;
pub const CC_MULTILEVEL_SENSOR: u16 = 0x31;
pub const CC_METER: u16 = 0x32;
pub const CC_COLOR_SWITCH: u16 = 0x33;
pub const CC_THERMOSTAT_MODE: u16 = 0x40;
pub const CC_THERMOSTAT_OPERATING_STATE: u16 = 0x42;
pub const CC_THERMOSTAT_SETPOINT: u16 = 0x43;
pub const CC_THERMOSTAT_FAN_MODE: u16 = 0x44;
pub const CC_CENTRAL_SCENE: u16 = 0x5b;
pub const CC_DOOR_LOCK: u16 = 0x62;
pub const CC_BARRIER_OPERATOR: u16 = 0x66;
pub const CC_CONFIGURATION: u16 = 0x70;
pub const CC_NOTIFICATION: u16 = 0x71;
pub const CC_LOCK: u16 = 0x76;
pub const CC_SOUND_SWITCH: u16 = 0x79;
pub const CC_BATTERY: u16 = 0x80;

/// zwave-js `NodeStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeStatus {
    #[default]
    Unknown,
    Asleep,
    Awake,
    Dead,
    Alive,
}

impl NodeStatus {
    pub fn from_value(v: &Value) -> Self {
        match v {
            Value::Number(n) => match n.as_u64() {
                Some(1) => Self::Asleep,
                Some(2) => Self::Awake,
                Some(3) => Self::Dead,
                Some(4) => Self::Alive,
                _ => Self::Unknown,
            },
            Value::String(s) => match s.to_ascii_lowercase().as_str() {
                "asleep" => Self::Asleep,
                "awake" => Self::Awake,
                "dead" => Self::Dead,
                "alive" => Self::Alive,
                _ => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Asleep => "asleep",
            Self::Awake => "awake",
            Self::Dead => "dead",
            Self::Alive => "alive",
        }
    }
}

/// zwave-js `SecurityClass` → label.
pub fn security_class_name(c: i64) -> &'static str {
    match c {
        0 => "S2 Unauthenticated",
        1 => "S2 Authenticated",
        2 => "S2 Access Control",
        7 => "S0 Legacy",
        _ => "None",
    }
}

/// Identifies one value of a node. `property` / `property_key` keep their
/// JSON type (numbers for configuration parameters, strings elsewhere).
#[derive(Debug, Clone, PartialEq)]
pub struct ValueId {
    pub cc: u16,
    pub endpoint: u16,
    pub property: Value,
    pub property_key: Value,
}

fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl ValueId {
    pub fn new(cc: u16, endpoint: u16, property: impl Into<Value>, property_key: Value) -> Self {
        Self { cc, endpoint, property: property.into(), property_key }
    }
    pub fn from_args(a: &Value) -> Option<Self> {
        let cc = a.get("commandClass")?.as_u64()? as u16;
        let property = a.get("property")?.clone();
        if property.is_null() {
            return None;
        }
        Some(Self {
            cc,
            endpoint: a.get("endpoint").and_then(Value::as_u64).unwrap_or(0) as u16,
            property,
            property_key: a.get("propertyKey").cloned().unwrap_or(Value::Null),
        })
    }
    /// Stable map key: `cc-endpoint-property[-propertyKey]` (as in HA's value ids).
    pub fn key(&self) -> String {
        let mut k = format!("{}-{}-{}", self.cc, self.endpoint, scalar(&self.property));
        if !self.property_key.is_null() {
            k.push('-');
            k.push_str(&scalar(&self.property_key));
        }
        k
    }
    pub fn prop(&self) -> String {
        scalar(&self.property)
    }
    pub fn pkey(&self) -> String {
        scalar(&self.property_key)
    }
    /// The `valueId` object the server expects in commands.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("commandClass".into(), json!(self.cc));
        m.insert("endpoint".into(), json!(self.endpoint));
        m.insert("property".into(), self.property.clone());
        if !self.property_key.is_null() {
            m.insert("propertyKey".into(), self.property_key.clone());
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZValue {
    pub id: ValueId,
    pub cc_name: String,
    pub property_name: String,
    pub property_key_name: String,
    pub metadata: Value,
    pub value: Value,
}

impl ZValue {
    pub fn from_json(v: &Value) -> Option<Self> {
        let id = ValueId::from_args(v)?;
        Some(Self {
            id,
            cc_name: v.get("commandClassName").and_then(Value::as_str).unwrap_or_default().to_owned(),
            property_name: v.get("propertyName").map(scalar).unwrap_or_default(),
            property_key_name: v.get("propertyKeyName").map(scalar).unwrap_or_default(),
            metadata: v.get("metadata").cloned().unwrap_or(Value::Null),
            value: v.get("value").or_else(|| v.get("newValue")).cloned().unwrap_or(Value::Null),
        })
    }
    pub fn label(&self) -> String {
        self.metadata.get("label").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| {
            if self.property_name.is_empty() {
                self.id.prop()
            } else {
                self.property_name.clone()
            }
        })
    }
    pub fn unit(&self) -> Option<&str> {
        self.metadata.get("unit").and_then(Value::as_str).filter(|u| !u.is_empty())
    }
    pub fn mtype(&self) -> &str {
        self.metadata.get("type").and_then(Value::as_str).unwrap_or("any")
    }
    pub fn readable(&self) -> bool {
        self.metadata.get("readable").and_then(Value::as_bool).unwrap_or(true)
    }
    pub fn writeable(&self) -> bool {
        self.metadata.get("writeable").and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn min(&self) -> Option<f64> {
        self.metadata.get("min").and_then(Value::as_f64)
    }
    pub fn max(&self) -> Option<f64> {
        self.metadata.get("max").and_then(Value::as_f64)
    }
    pub fn cc_specific(&self, k: &str) -> Option<i64> {
        self.metadata.get("ccSpecific")?.get(k)?.as_i64()
    }
    /// `metadata.states` as (raw value, label), sorted by raw value.
    pub fn states(&self) -> Vec<(i64, String)> {
        let mut v: Vec<(i64, String)> = self
            .metadata
            .get("states")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter_map(|(k, l)| Some((k.parse().ok()?, l.as_str()?.to_owned()))).collect())
            .unwrap_or_default();
        v.sort_by_key(|(k, _)| *k);
        v
    }
    pub fn state_label(&self, raw: i64) -> Option<String> {
        self.states().into_iter().find(|(k, _)| *k == raw).map(|(_, l)| l)
    }
    pub fn num(&self) -> Option<f64> {
        match &self.value {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceClass {
    pub basic: String,
    pub generic: String,
    pub specific: String,
}

impl DeviceClass {
    fn from_json(v: &Value) -> Self {
        let l = |k: &str| v.get(k).and_then(|x| x.get("label").and_then(Value::as_str).or_else(|| x.as_str())).unwrap_or_default().to_owned();
        Self { basic: l("basic"), generic: l("generic"), specific: l("specific") }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    pub node_id: u32,
    pub status: NodeStatus,
    pub ready: bool,
    pub is_controller: bool,
    pub is_listening: Option<bool>,
    pub is_routing: Option<bool>,
    pub is_secure: Option<bool>,
    pub highest_security_class: Option<i64>,
    pub interview_stage: String,
    pub name: String,
    pub location: String,
    pub manufacturer: String,
    pub product_label: String,
    pub product_description: String,
    pub firmware_version: String,
    pub manufacturer_id: Option<u64>,
    pub product_type: Option<u64>,
    pub product_id: Option<u64>,
    pub device_class: DeviceClass,
    /// Per-endpoint device classes (index → class).
    pub endpoint_classes: BTreeMap<u16, DeviceClass>,
    pub values: BTreeMap<String, ZValue>,
}

fn interview_stage(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_u64() {
            Some(0) => "None",
            Some(1) => "ProtocolInfo",
            Some(2) => "NodeInfo",
            Some(3) => "CommandClasses",
            Some(4) => "OverwriteConfig",
            Some(5) => "Complete",
            _ => "Unknown",
        }
        .to_owned(),
        _ => String::new(),
    }
}

impl Node {
    pub fn from_json(v: &Value) -> Option<Self> {
        let node_id = v.get("nodeId").and_then(Value::as_u64)? as u32;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let dc = v.get("deviceConfig").cloned().unwrap_or(Value::Null);
        let dcs = |k: &str| dc.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut n = Node {
            node_id,
            status: NodeStatus::from_value(v.get("status").unwrap_or(&Value::Null)),
            ready: v.get("ready").and_then(Value::as_bool).unwrap_or(false),
            is_controller: v.get("isControllerNode").and_then(Value::as_bool).unwrap_or(false),
            is_listening: v.get("isListening").and_then(Value::as_bool),
            is_routing: v.get("isRouting").and_then(Value::as_bool),
            is_secure: v.get("isSecure").and_then(Value::as_bool),
            highest_security_class: v.get("highestSecurityClass").and_then(Value::as_i64),
            interview_stage: interview_stage(v.get("interviewStage").unwrap_or(&Value::Null)),
            name: s("name"),
            location: s("location"),
            manufacturer: dcs("manufacturer"),
            product_label: if dcs("label").is_empty() { s("label") } else { dcs("label") },
            product_description: dcs("description"),
            firmware_version: s("firmwareVersion"),
            manufacturer_id: v.get("manufacturerId").and_then(Value::as_u64),
            product_type: v.get("productType").and_then(Value::as_u64),
            product_id: v.get("productId").and_then(Value::as_u64),
            device_class: DeviceClass::from_json(v.get("deviceClass").unwrap_or(&Value::Null)),
            endpoint_classes: BTreeMap::new(),
            values: BTreeMap::new(),
        };
        if let Some(eps) = v.get("endpoints").and_then(Value::as_array) {
            for e in eps {
                let idx = e.get("index").and_then(Value::as_u64).unwrap_or(0) as u16;
                if let Some(dc) = e.get("deviceClass").filter(|d| !d.is_null()) {
                    n.endpoint_classes.insert(idx, DeviceClass::from_json(dc));
                }
            }
        }
        // `values` is an array (schema ≥ 0) or an object keyed by value id (very old).
        let vals: Vec<&Value> = match v.get("values") {
            Some(Value::Array(a)) => a.iter().collect(),
            Some(Value::Object(m)) => m.values().collect(),
            _ => vec![],
        };
        for val in vals {
            if let Some(z) = ZValue::from_json(val) {
                n.values.insert(z.id.key(), z);
            }
        }
        Some(n)
    }

    /// Display name: user name, else product description / label.
    pub fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.trim().to_owned();
        }
        if !self.product_description.is_empty() {
            return self.product_description.clone();
        }
        if !self.product_label.is_empty() {
            return self.product_label.clone();
        }
        format!("Node {}", self.node_id)
    }

    pub fn class_of(&self, endpoint: u16) -> &DeviceClass {
        self.endpoint_classes.get(&endpoint).filter(|c| !c.generic.is_empty()).unwrap_or(&self.device_class)
    }

    pub fn security(&self) -> Option<&'static str> {
        match (self.highest_security_class, self.is_secure) {
            (Some(c), _) if c >= 0 => Some(security_class_name(c)),
            (_, Some(false)) | (Some(_), _) => Some("None"),
            _ => None,
        }
    }

    pub fn get(&self, cc: u16, endpoint: u16, property: &str) -> Option<&ZValue> {
        self.values.values().find(|v| v.id.cc == cc && v.id.endpoint == endpoint && v.id.prop() == property)
    }
    pub fn get_key(&self, cc: u16, endpoint: u16, property: &str, key: &str) -> Option<&ZValue> {
        self.values.values().find(|v| v.id.cc == cc && v.id.endpoint == endpoint && v.id.prop() == property && v.id.pkey() == key)
    }
    pub fn has_cc(&self, cc: u16, endpoint: u16) -> bool {
        self.values.values().any(|v| v.id.cc == cc && v.id.endpoint == endpoint)
    }

    /// Apply a node event. Returns what changed.
    pub fn apply(&mut self, event: &str, ev: &Value) -> Change {
        let args = ev.get("args").unwrap_or(&Value::Null);
        match event {
            "value updated" | "value added" => {
                let Some(id) = ValueId::from_args(args) else { return Change::None };
                let key = id.key();
                let new = args.get("newValue").cloned().unwrap_or(Value::Null);
                match self.values.get_mut(&key) {
                    Some(z) => {
                        if let Some(m) = args.get("metadata").filter(|m| !m.is_null()) {
                            z.metadata = m.clone();
                        }
                        if z.value == new {
                            return Change::None;
                        }
                        z.value = new;
                    }
                    None => {
                        let mut z = ZValue::from_json(args).expect("value id parsed");
                        z.value = new;
                        self.values.insert(key.clone(), z);
                        return Change::Structure;
                    }
                }
                Change::Value(key)
            }
            "metadata updated" => {
                let Some(id) = ValueId::from_args(args) else { return Change::None };
                let key = id.key();
                let meta = args.get("metadata").cloned().unwrap_or(Value::Null);
                match self.values.get_mut(&key) {
                    Some(z) => {
                        z.metadata = meta;
                        Change::Value(key)
                    }
                    None => {
                        let mut z = ZValue::from_json(args).expect("value id parsed");
                        z.metadata = meta;
                        self.values.insert(key, z);
                        Change::Structure
                    }
                }
            }
            "value removed" => {
                let Some(id) = ValueId::from_args(args) else { return Change::None };
                if self.values.remove(&id.key()).is_some() {
                    Change::Structure
                } else {
                    Change::None
                }
            }
            "alive" | "dead" | "sleep" | "wake up" => {
                self.status = match event {
                    "alive" => NodeStatus::Alive,
                    "dead" => NodeStatus::Dead,
                    "sleep" => NodeStatus::Asleep,
                    _ => NodeStatus::Awake,
                };
                Change::Status
            }
            "ready" => {
                let ns = ev.get("nodeState").or_else(|| args.get("nodeState"));
                if let Some(n) = ns.and_then(Node::from_json) {
                    *self = n;
                }
                self.ready = true;
                Change::Structure
            }
            "interview stage completed" => {
                let s = ev.get("stageName").or_else(|| args.get("stageName")).map(interview_stage).unwrap_or_default();
                if !s.is_empty() {
                    self.interview_stage = s;
                }
                Change::Info
            }
            "interview completed" => {
                self.interview_stage = "Complete".into();
                Change::Info
            }
            "interview started" => {
                // Re-interview: zwave-js drops and re-creates the node's values; not ready until "ready".
                self.interview_stage = "ProtocolInfo".into();
                self.ready = false;
                Change::Info
            }
            "interview failed" => Change::Info,
            _ => Change::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    None,
    /// One value (key) changed: re-render entities using it.
    Value(String),
    /// Values were added / removed: re-run discovery for the node.
    Structure,
    /// Availability changed.
    Status,
    /// Interview stage etc. (panel only).
    Info,
}

/// The `start_listening` result: driver + controller + nodes.
#[derive(Debug, Clone, Default)]
pub struct Network {
    pub home_id: Option<u64>,
    pub own_node_id: Option<u32>,
    pub controller: Value,
    pub nodes: BTreeMap<u32, Node>,
}

impl Network {
    pub fn from_state(state: &Value) -> Self {
        let controller = state.get("controller").cloned().unwrap_or(Value::Null);
        let mut nodes = BTreeMap::new();
        for n in state.get("nodes").and_then(Value::as_array).into_iter().flatten() {
            if let Some(node) = Node::from_json(n) {
                nodes.insert(node.node_id, node);
            }
        }
        let own = controller.get("ownNodeId").and_then(Value::as_u64).map(|x| x as u32);
        if let Some(o) = own {
            if let Some(n) = nodes.get_mut(&o) {
                n.is_controller = true;
            }
        }
        Self { home_id: controller.get("homeId").and_then(Value::as_u64), own_node_id: own, controller, nodes }
    }
}
