//! Devices, entity registration, state updates and entity handles.

use crate::*;

/// Device info attached to an entity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Device {
    /// Stable device id (unique within the plugin).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Manufacturer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// Model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Firmware / software version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sw_version: Option<String>,
    /// Hardware revision (v2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hw_version: Option<String>,
    /// Serial number (v2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// Stable ids (v2), e.g. vendor serials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identifiers: Vec<String>,
    /// Network ids (v2): `("mac", "aa:bb:…")`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<(String, String)>,
    /// Parent device id (bridge / hub) of this plugin (v2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_device: Option<String>,
    /// Area name for a new device (v2; user changes win).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_area: Option<String>,
    /// Device web UI (v2, http/https).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_url: Option<String>,
}

impl Device {
    /// New device with an id (unique within the plugin) and a name.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), ..Default::default() }
    }
}

/// Parameters of `register_entity`. Build with [`EntityConfig::new`].
#[derive(Debug, Clone, Serialize)]
pub struct EntityConfig {
    /// Entity domain (`switch`, `sensor`, …).
    pub domain: String,
    /// Stable id, unique within the plugin.
    pub unique_id: String,
    /// Display name.
    pub name: String,
    /// Requested entity_id (hub picks `<domain>.<slug(name)>` if omitted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    /// Icon name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    /// Area name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    /// Static attributes.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub attributes: Map<String, Value>,
    /// Initial state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Config entry this entity belongs to (v2, multi-entry plugins).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    /// v2 metadata: `device_class`, `unit_of_measurement`, `state_class`,
    /// `entity_category`, `translation_key`, `supported_features`, … (sent as
    /// first-class fields to a v2 hub, as attributes to a v1 hub).
    #[serde(flatten)]
    pub meta: Map<String, Value>,
}

/// v2 entity metadata keys (see [`EntityConfig::meta`]).
pub const ENTITY_V2_FIELDS: &[&str] = &[
    "device_class",
    "unit_of_measurement",
    "state_class",
    "entity_category",
    "translation_key",
    "supported_features",
    "suggested_display_precision",
    "options",
    "has_entity_name",
    "suggested_object_id",
    "disabled_by_default",
];

impl EntityConfig {
    /// New entity config.
    pub fn new(
        domain: impl Into<String>,
        unique_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            domain: domain.into(),
            unique_id: unique_id.into(),
            name: name.into(),
            entity_id: None,
            icon: None,
            device: None,
            area: None,
            attributes: Map::new(),
            state: None,
            entry_id: None,
            meta: Map::new(),
        }
    }
    /// Attach to a config entry (v2).
    pub fn entry(mut self, entry_id: impl Into<String>) -> Self {
        self.entry_id = Some(entry_id.into());
        self
    }
    /// v2 metadata field (`device_class`, `unit_of_measurement`, …).
    pub fn meta(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.meta.insert(key.into(), value.into());
        self
    }
    /// `device_class` (v2).
    pub fn device_class(self, c: impl Into<String>) -> Self {
        self.meta("device_class", c.into())
    }
    /// `unit_of_measurement` (v2).
    pub fn unit(self, u: impl Into<String>) -> Self {
        self.meta("unit_of_measurement", u.into())
    }
    /// `state_class` (v2): `measurement`, `total`, `total_increasing`.
    pub fn state_class(self, c: impl Into<String>) -> Self {
        self.meta("state_class", c.into())
    }
    /// `entity_category` (v2): `config` or `diagnostic`.
    pub fn category(self, c: impl Into<String>) -> Self {
        self.meta("entity_category", c.into())
    }
    /// Friendly name = device name + entity name (v2).
    pub fn has_entity_name(self) -> Self {
        self.meta("has_entity_name", true)
    }
    /// Registered disabled; the user can enable it (v2).
    pub fn disabled_by_default(self) -> Self {
        self.meta("disabled_by_default", true)
    }
    /// Request a specific entity_id.
    pub fn entity_id(mut self, id: impl Into<String>) -> Self {
        self.entity_id = Some(id.into());
        self
    }
    /// Set the icon.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }
    /// Attach a device.
    pub fn device(mut self, device: Device) -> Self {
        self.device = Some(device);
        self
    }
    /// Suggest an area.
    pub fn area(mut self, area: impl Into<String>) -> Self {
        self.area = Some(area.into());
        self
    }
    /// Add an attribute.
    pub fn attr(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.attributes.insert(key.into(), value.into());
        self
    }
    /// Initial state.
    pub fn state(mut self, state: impl Into<String>) -> Self {
        self.state = Some(state.into());
        self
    }
}

/// One item of [`Plugin::set_states`].
#[derive(Debug, Clone, Serialize)]
pub struct StateUpdate {
    /// Entity id (registered by this plugin).
    pub entity_id: String,
    /// New state.
    pub state: String,
    /// Attributes (merged).
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub attributes: Map<String, Value>,
}

impl StateUpdate {
    /// New update without attributes.
    pub fn new(entity_id: impl Into<String>, state: impl ToString) -> Self {
        Self { entity_id: entity_id.into(), state: state.to_string(), attributes: Map::new() }
    }
    /// Add an attribute.
    pub fn attr(mut self, k: impl Into<String>, v: impl Into<Value>) -> Self {
        self.attributes.insert(k.into(), v.into());
        self
    }
}

/// Handle to an entity registered by this plugin.
#[derive(Clone)]
pub struct Entity {
    pub(crate) plugin: Plugin,
    /// The entity_id assigned by the hub.
    pub entity_id: String,
}

impl fmt::Debug for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entity")
            .field("entity_id", &self.entity_id)
            .finish()
    }
}

impl Entity {
    /// Publish a state; `attributes` (a JSON object or `Value::Null`) are merged.
    pub async fn set(&self, state: impl ToString, attributes: Value) -> anyhow::Result<Value> {
        self.plugin
            .set_state(&self.entity_id, state, attributes)
            .await
    }

    /// Remove the entity from the hub.
    pub async fn remove(&self) -> anyhow::Result<()> {
        self.plugin
            .request("remove_entity", json!({ "entity_id": self.entity_id }))
            .await?;
        Ok(())
    }
}
