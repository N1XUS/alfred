//! Service calls and service descriptions.

use crate::*;

/// An incoming `call_service` request routed to this plugin.
#[derive(Debug, Clone, Deserialize)]
pub struct ServiceCall {
    /// Service domain, e.g. `switch`.
    pub domain: String,
    /// Service name, e.g. `turn_on`.
    pub service: String,
    /// Target entities (owned by this plugin).
    #[serde(default)]
    pub entity_ids: Vec<String>,
    /// Service data.
    #[serde(default)]
    pub data: Value,
    /// Hub context of the call.
    #[serde(default)]
    pub context: Value,
}

impl ServiceCall {
    /// Typed accessor for a data field.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.data
            .get(key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

/// Description of a service (announced in `initialize` / `register_service`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceDesc {
    /// Domain.
    pub domain: String,
    /// Service.
    pub service: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Description.
    #[serde(default)]
    pub description: String,
    /// Field descriptions: `{ "brightness": { "description", "example", "required" } }`.
    #[serde(default)]
    pub fields: Value,
}

impl ServiceDesc {
    /// New description with a name derived from `service`.
    pub fn new(domain: impl Into<String>, service: impl Into<String>) -> Self {
        let service = service.into();
        let mut name = service.replace('_', " ");
        if let Some(c) = name.get(..1) {
            name = c.to_uppercase() + &name[1..];
        }
        Self {
            domain: domain.into(),
            service,
            name,
            description: String::new(),
            fields: json!({}),
        }
    }

    /// Set the description.
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = d.into();
        self
    }

    /// Set the field descriptions.
    pub fn fields(mut self, f: Value) -> Self {
        self.fields = f;
        self
    }
}
