//! Core data model: states, events, contexts, service calls.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

pub type Attributes = Map<String, Value>;

/// Origin of a change: who/what caused it. Propagated through automations so
/// loops and audit trails can be reconstructed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Context {
    pub id: String,
    pub user_id: Option<String>,
    pub parent_id: Option<String>,
}

impl Context {
    pub fn new() -> Self {
        Self { id: ulid::Ulid::new().to_string(), user_id: None, parent_id: None }
    }
    pub fn user(user_id: impl Into<String>) -> Self {
        Self { user_id: Some(user_id.into()), ..Self::new() }
    }
    /// A child context: new id, parent = this context, same user.
    pub fn child(&self) -> Self {
        Self { id: ulid::Ulid::new().to_string(), user_id: self.user_id.clone(), parent_id: Some(self.id.clone()) }
    }
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub entity_id: String,
    pub state: String,
    #[serde(default)]
    pub attributes: Attributes,
    pub last_changed: DateTime<Utc>,
    pub last_updated: DateTime<Utc>,
    #[serde(default)]
    pub context: Context,
}

impl State {
    pub fn domain(&self) -> &str {
        split_entity_id(&self.entity_id).map(|(d, _)| d).unwrap_or("")
    }
    pub fn object_id(&self) -> &str {
        split_entity_id(&self.entity_id).map(|(_, o)| o).unwrap_or("")
    }
    pub fn name(&self) -> String {
        self.attributes
            .get("friendly_name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| self.object_id().replace('_', " "))
    }
    pub fn attr_f64(&self, key: &str) -> Option<f64> {
        self.attributes.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
    }
    pub fn as_f64(&self) -> Option<f64> {
        self.state.parse().ok()
    }
    pub fn is_unavailable(&self) -> bool {
        self.state == STATE_UNAVAILABLE || self.state == STATE_UNKNOWN
    }
}

pub const STATE_ON: &str = "on";
pub const STATE_OFF: &str = "off";
pub const STATE_UNAVAILABLE: &str = "unavailable";
pub const STATE_UNKNOWN: &str = "unknown";

pub const EVENT_STATE_CHANGED: &str = "state_changed";
pub const EVENT_CALL_SERVICE: &str = "call_service";
pub const EVENT_STARTED: &str = "homeassistant_started";
pub const EVENT_STOP: &str = "homeassistant_stop";
pub const EVENT_AUTOMATION_TRIGGERED: &str = "automation_triggered";
/// An agent (the built-in assistant or an MCP client) is about to act; context = the actions' context.
pub const EVENT_AGENT_ACTION: &str = "agent_action";
pub const EVENT_SERVICE_REGISTERED: &str = "service_registered";
pub const EVENT_NOTIFICATION: &str = "persistent_notification";
pub const EVENT_MQTT_MESSAGE: &str = "mqtt_message_received";
pub const EVENT_WEBHOOK: &str = "webhook";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub event_type: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default = "default_origin")]
    pub origin: String,
    pub time_fired: DateTime<Utc>,
    #[serde(default)]
    pub context: Context,
    /// In-process only: the caller whose action fired this event (a phone answering a
    /// notification). Automations it triggers run as them ([`crate::auth::Actor`], #44).
    #[serde(skip)]
    pub actor: Option<std::sync::Arc<crate::auth::Actor>>,
}

fn default_origin() -> String {
    "local".into()
}

impl Event {
    pub fn new(event_type: impl Into<String>, data: Value, context: Context) -> Self {
        Self { event_type: event_type.into(), data, origin: default_origin(), time_fired: Utc::now(), context, actor: None }
    }
    /// Automations this event triggers run as `actor` (see [`Event::actor`]).
    pub fn with_actor(mut self, actor: Option<std::sync::Arc<crate::auth::Actor>>) -> Self {
        self.actor = actor;
        self
    }
    /// For `state_changed` events, returns (entity_id, old, new).
    pub fn state_change(&self) -> Option<StateChange> {
        if self.event_type != EVENT_STATE_CHANGED {
            return None;
        }
        serde_json::from_value(self.data.clone()).ok()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateChange {
    pub entity_id: String,
    pub old_state: Option<State>,
    pub new_state: Option<State>,
}

pub type SharedEvent = Arc<Event>;

/// Split `light.kitchen` into ("light", "kitchen"). Validates the format.
pub fn split_entity_id(entity_id: &str) -> Option<(&str, &str)> {
    let (d, o) = entity_id.split_once('.')?;
    if d.is_empty() || o.is_empty() || o.contains('.') {
        return None;
    }
    Some((d, o))
}

pub fn valid_entity_id(entity_id: &str) -> bool {
    split_entity_id(entity_id).is_some_and(|(d, o)| {
        let ok = |s: &str| s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        ok(d) && ok(o)
    })
}

/// Turn an arbitrary name into a valid object id (`Living Room Lamp` → `living_room_lamp`).
pub fn slugify(name: &str) -> String {
    // Transliterate first (Cyrillic, Greek, CJK, accents …), like HA's unidecode.
    let ascii = deunicode::deunicode_with_tofu(name, " ");
    let mut out = String::with_capacity(ascii.len());
    let mut last_us = true;
    for c in ascii.chars().flat_map(char::to_lowercase) {
        let mapped = match c {
            'a'..='z' | '0'..='9' => Some(c),
            _ => None,
        };
        match mapped {
            Some(c) => {
                out.push(c);
                last_us = false;
            }
            None if !last_us => {
                out.push('_');
                last_us = true;
            }
            None => {}
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "unnamed".into()
    } else {
        out
    }
}

/// Service call target and payload, after target resolution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceCall {
    pub domain: String,
    pub service: String,
    /// Resolved entity ids (areas/devices expanded).
    #[serde(default)]
    pub entity_ids: Vec<String>,
    #[serde(default)]
    pub data: Map<String, Value>,
    #[serde(default)]
    pub context: Context,
    /// Who started this call when a person / token did (scripts, scenes and manual
    /// automation runs then authorize their steps as them); `None`: the hub itself.
    #[serde(skip)]
    pub actor: Option<std::sync::Arc<crate::auth::Actor>>,
}

impl ServiceCall {
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.data.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
    }
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Value::as_str)
    }
}

/// Target as given by a caller (API, automation): unresolved.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Target {
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "one_or_many")]
    pub entity_id: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "one_or_many")]
    pub area_id: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "one_or_many")]
    pub device_id: Vec<String>,
}

impl Target {
    pub fn is_empty(&self) -> bool {
        self.entity_id.is_empty() && self.area_id.is_empty() && self.device_id.is_empty()
    }
    pub fn entities(ids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { entity_id: ids.into_iter().map(Into::into).collect(), ..Default::default() }
    }
}

/// Accept `"a"`, `"a, b"`, `["a","b"]` or null.
pub fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(value_to_list(&v))
}

pub fn value_to_list(v: &Value) -> Vec<String> {
    match v {
        Value::Null => vec![],
        Value::String(s) => s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
        _ => vec![],
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ServiceField {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<Value>,
    #[serde(default)]
    pub required: bool,
}

/// Who may call a service, declared where it is registered (deny by default:
/// a registered service that declares nothing is admin-only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Operates the entities it targets: anyone who may control them. Untargeted
    /// calls need a whole-home scope (members by default).
    Control,
    /// Changes configuration (switching automations, reloads…): admins.
    Configure,
    /// Admins only. The default for every registered service.
    #[default]
    Admin,
    /// Reaches outside the home's entity model (network requests, raw MQTT, shell,
    /// device networks): admins; the assistant only with `ai.allow_sensitive`.
    Sensitive,
}

impl Access {
    /// Only owners / admins may call it.
    pub fn needs_admin(self) -> bool {
        self != Access::Control
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceDesc {
    pub domain: String,
    pub service: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub fields: Map<String, Value>,
    /// Who may call it (default: admins only).
    #[serde(default)]
    pub access: Access,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_names() {
        assert_eq!(slugify("Living Room Lamp"), "living_room_lamp");
        assert_eq!(slugify("  Küche -- Licht! "), "kuche_licht");
        assert_eq!(slugify("***"), "unnamed");
        assert_eq!(slugify("Термостат зал"), "termostat_zal");
        assert_eq!(slugify("Сходи"), "skhodi");
        assert_eq!(slugify("Café Straße"), "cafe_strasse");
    }

    #[test]
    fn entity_id_validation() {
        assert!(valid_entity_id("light.kitchen_1"));
        assert!(!valid_entity_id("light.Kitchen"));
        assert!(!valid_entity_id("light"));
        assert!(!valid_entity_id("a.b.c"));
    }

    #[test]
    fn target_accepts_string_or_list() {
        let t: Target = serde_json::from_value(serde_json::json!({"entity_id": "a.b, c.d", "area_id": ["x"]})).unwrap();
        assert_eq!(t.entity_id, vec!["a.b", "c.d"]);
        assert_eq!(t.area_id, vec!["x"]);
    }
}
