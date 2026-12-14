//! SDK for writing [Alfred](../../docs/plugins.md) process plugins in Rust.
//!
//! A plugin is a child process of the hub speaking JSON-RPC 2.0 over stdio,
//! one JSON object per line. This crate hides the protocol: register entities,
//! publish states, handle service calls, call hub services, subscribe to
//! events — everything is `async` and concurrent in both directions.
//!
//! ```no_run
//! use alfred_plugin::{EntityConfig, Plugin};
//! use serde_json::json;
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let plugin = Plugin::new();
//!
//!     // Service handlers are registered before `run` so they can be announced in `initialize`.
//!     plugin.on_service("switch", "turn_on", {
//!         let p = plugin.clone();
//!         move |call| {
//!             let p = p.clone();
//!             async move {
//!                 for id in &call.entity_ids {
//!                     p.set_state(id, "on", json!({})).await?;
//!                 }
//!                 Ok(json!({}))
//!             }
//!         }
//!     });
//!
//!     plugin
//!         .run(|p, config| async move {
//!             p.info(format!("started with {config}"));
//!             let sw = p
//!                 .register_entity(EntityConfig::new("switch", "demo", "Demo switch").state("off"))
//!                 .await?;
//!             sw.set("off", json!({ "icon": "toggle-switch" })).await?;
//!             p.call_service("notify.notify", json!({ "message": "hello from Rust" })).await?;
//!             Ok(())
//!         })
//!         .await
//! }
//! ```
//!
//! Scope: the hub lets a plugin write only entities it registered. Everything
//! else must be declared in `plugin.toml` (`call_services`, `fire_events`,
//! `subscribe_events`, `read_states`); undeclared requests fail with an error
//! naming the missing entry. The example above needs
//! `call_services = ["notify.notify"]`. See docs/plugins.md.
//!
//! stdout carries the protocol only — use `eprintln!` (captured into the
//! plugin log by the hub) or [`Plugin::info`] & friends for logging. Never
//! `println!`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io::BufRead;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, watch};

pub use serde_json;

/// Plugin protocol major this SDK speaks (manifest `api = "2"`).
pub const API_VERSION: u32 = 2;

/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC "invalid params".
pub const INVALID_PARAMS: i64 = -32602;
/// Generic server error used by the hub protocol.
pub const SERVER_ERROR: i64 = -32000;

/// Domains whose services are routed to the owning plugin automatically.
/// [`Plugin::on_service`] does not announce services in these domains.
pub const ENTITY_DOMAINS: &[&str] = &[
    "light",
    "switch",
    "fan",
    "cover",
    "climate",
    "lock",
    "media_player",
    "sensor",
    "binary_sensor",
    "button",
    "number",
    "select",
    "input_boolean",
    "scene",
    "script",
    "automation",
    "camera",
    "weather",
    "sun",
    "person",
    "device_tracker",
    "siren",
    "vacuum",
    "water_heater",
    "humidifier",
    "text",
];

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type ServiceFn = Arc<dyn Fn(ServiceCall) -> BoxFut<anyhow::Result<Value>> + Send + Sync>;
type EventFn = Arc<dyn Fn(Value) -> BoxFut<()> + Send + Sync>;
type ConfigFn = Arc<dyn Fn(Value) -> BoxFut<()> + Send + Sync>;
type HookFn = Arc<dyn Fn() -> BoxFut<()> + Send + Sync>;
type EntryFn = Arc<dyn Fn(Entry) -> BoxFut<anyhow::Result<()>> + Send + Sync>;
type FlowFn = Arc<dyn Fn(Flow) -> BoxFut<anyhow::Result<FlowResult>> + Send + Sync>;
/// Per-flow (source, discovery, context).
type FlowState = (String, Map<String, Value>, Arc<Mutex<Map<String, Value>>>, Option<Entry>);
type DiagFn = Arc<dyn Fn(Option<Entry>) -> BoxFut<anyhow::Result<Value>> + Send + Sync>;
type ResultHook = Box<dyn FnOnce(&Value) + Send>;

/// A JSON-RPC error (from the hub, or returned by a handler to the hub).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    /// Error code (`-32000` for generic errors).
    pub code: i64,
    /// Human-readable message.
    pub message: String,
    /// Optional extra data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Build an error with a code and message.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rpc error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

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

/// A config entry (v2 multi-entry plugins), passed to [`Plugin::on_setup_entry`].
#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    /// Entry id (stable).
    pub entry_id: String,
    /// User-visible title.
    #[serde(default)]
    pub title: String,
    /// Options (schema defaults applied by the hub).
    #[serde(default)]
    pub options: Map<String, Value>,
}

impl Entry {
    /// Typed option.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.options.get(key).and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

/// One setup-flow step (v2, [`Plugin::on_flow`]).
///
/// `user` / `discovery` flows start at step `user`. Entry flows (`reauth`,
/// `reconfigure`, `options`; declared in `plugin.toml` `entry_flows`) start at
/// the step named like the source and carry [`Flow::entry`]; their
/// `create_entry` result is merged into that entry's options (same id).
#[derive(Debug, Clone)]
pub struct Flow {
    /// Flow id.
    pub flow_id: String,
    /// `user`, `discovery`, `reauth`, `reconfigure`, `options`.
    pub source: String,
    /// Step to run (`user` first; entry flows: the source).
    pub step_id: String,
    /// `None` when the step is shown, the submitted values when submitted.
    pub input: Option<Map<String, Value>>,
    /// Pre-filled values (discovery).
    pub discovery: Map<String, Value>,
    /// Existing entries of this plugin: `[{entry_id, title, options}]`.
    pub entries: Vec<Value>,
    /// Scratch state kept between the steps of this flow.
    pub context: Arc<Mutex<Map<String, Value>>>,
    /// Entry flows: the entry being changed.
    pub entry: Option<Entry>,
}

/// Error for rejected credentials: the hub marks the entry
/// `reauth_required` (no retries) and asks the user to Reconnect.
pub fn auth_failed(message: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("reauth required: {message}")
}

fn token_of(v: Value) -> anyhow::Result<String> {
    v.get("access_token").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| anyhow::anyhow!("hub returned no access_token"))
}

impl Flow {
    /// An existing entry has `options[key] == value`.
    pub fn configured(&self, key: &str, value: &Value) -> bool {
        self.entries.iter().any(|e| e["options"].get(key) == Some(value))
    }
}

/// Answer to a flow step (wire shape `{"type": "form", ...}`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FlowResult {
    /// Show a JSON-Schema form; `errors`: field (or `base`) → message.
    Form {
        /// Step id.
        step_id: String,
        /// JSON Schema.
        schema: Value,
        /// Field errors.
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        errors: Map<String, Value>,
        /// Text above the form.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Submitting finishes the flow (button "Add" instead of "Next").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_step: Option<bool>,
        /// Step title (UI header).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Steps in all, when known ("Step 2 of 3").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_steps: Option<u32>,
    },
    /// Pick one option; its id becomes the next `step_id` (the hub calls that step with no input).
    Menu {
        /// Step id.
        step_id: String,
        /// Options (`"id"` or `{id, label}`).
        options: Vec<MenuOption>,
        /// Text above the options.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Step title (UI header).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Steps in all, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_steps: Option<u32>,
    },
    /// Working; the hub re-runs the step (no input) about every second.
    Progress {
        /// Step id.
        step_id: String,
        /// What is happening (`pairing`, …).
        progress_action: String,
    },
    /// Visit `url`; submitting continues the flow.
    External {
        /// Step id.
        step_id: String,
        /// http(s) URL.
        url: String,
    },
    /// Create the config entry.
    CreateEntry {
        /// Entry title.
        title: String,
        /// Entry options.
        data: Map<String, Value>,
    },
    /// End without an entry.
    Abort {
        /// `already_configured`, `no_devices_found`, …
        reason: String,
    },
}

/// One menu choice (wire: `{"id", "label"}`; a plain `"id"` is accepted too).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(from = "MenuOptionWire")]
pub struct MenuOption {
    /// Next step id (a-z, 0-9, `_`, `-`).
    pub id: String,
    /// Shown text.
    pub label: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MenuOptionWire {
    Id(String),
    Full { id: String, label: Option<String> },
}

impl From<MenuOptionWire> for MenuOption {
    fn from(w: MenuOptionWire) -> Self {
        match w {
            MenuOptionWire::Id(id) => Self { label: id.clone(), id },
            MenuOptionWire::Full { id, label } => Self { label: label.unwrap_or_else(|| id.clone()), id },
        }
    }
}

impl From<&str> for MenuOption {
    fn from(id: &str) -> Self {
        Self { id: id.into(), label: id.into() }
    }
}

impl From<String> for MenuOption {
    fn from(id: String) -> Self {
        Self { label: id.clone(), id }
    }
}

impl From<(&str, &str)> for MenuOption {
    fn from((id, label): (&str, &str)) -> Self {
        Self { id: id.into(), label: label.into() }
    }
}

impl FlowResult {
    /// A form step.
    pub fn form(step_id: impl Into<String>, schema: Value) -> Self {
        Self::Form { step_id: step_id.into(), schema, errors: Map::new(), description: None, last_step: None, title: None, total_steps: None }
    }
    /// A menu step: `[("id", "Label")]`, `["id"]`…; the pick becomes the next step id.
    pub fn menu<O: Into<MenuOption>>(step_id: impl Into<String>, options: impl IntoIterator<Item = O>) -> Self {
        Self::Menu { step_id: step_id.into(), options: options.into_iter().map(Into::into).collect(), description: None, title: None, total_steps: None }
    }
    /// Mark a form as the final step.
    pub fn last_step(mut self) -> Self {
        if let Self::Form { last_step, .. } = &mut self {
            *last_step = Some(true);
        }
        self
    }
    /// Step title (forms and menus).
    pub fn title(mut self, text: impl Into<String>) -> Self {
        if let Self::Form { title, .. } | Self::Menu { title, .. } = &mut self {
            *title = Some(text.into());
        }
        self
    }
    /// Steps in all (forms and menus; "Step 2 of 3").
    pub fn total_steps(mut self, n: u32) -> Self {
        if let Self::Form { total_steps, .. } | Self::Menu { total_steps, .. } = &mut self {
            *total_steps = Some(n);
        }
        self
    }
    /// Add a field error (`base` for the whole form).
    pub fn error(mut self, field: &str, message: impl Into<String>) -> Self {
        if let Self::Form { errors, .. } = &mut self {
            errors.insert(field.into(), Value::String(message.into()));
        }
        self
    }
    /// Text above a form or menu.
    pub fn describe(mut self, text: impl Into<String>) -> Self {
        if let Self::Form { description, .. } | Self::Menu { description, .. } = &mut self {
            *description = Some(text.into());
        }
        self
    }
    /// Create the entry.
    pub fn create(title: impl Into<String>, data: Value) -> Self {
        Self::CreateEntry { title: title.into(), data: data.as_object().cloned().unwrap_or_default() }
    }
    /// Abort.
    pub fn abort(reason: impl Into<String>) -> Self {
        Self::Abort { reason: reason.into() }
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
    plugin: Plugin,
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

/// Log level for [`Plugin::log`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// debug
    Debug,
    /// info
    Info,
    /// warn
    Warn,
    /// error
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

enum Out {
    Line(String),
    Flush(oneshot::Sender<()>),
}

struct Pending {
    tx: oneshot::Sender<Result<Value, RpcError>>,
    on_result: Option<ResultHook>,
}

struct ServiceEntry {
    handler: ServiceFn,
    desc: ServiceDesc,
    announce: bool,
}

/// Locks recover from poisoning: a panicking user callback must not take the SDK down with it.
struct Inner {
    out_tx: mpsc::UnboundedSender<Out>,
    out_rx: Mutex<Option<mpsc::UnboundedReceiver<Out>>>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
    services: RwLock<HashMap<(String, String), ServiceEntry>>,
    subs: RwLock<HashMap<u64, EventFn>>,
    config: RwLock<Value>,
    plugin_id: RwLock<Option<String>>,
    config_dir: RwLock<Option<String>>,
    hub_version: RwLock<Option<String>>,
    config_hooks: RwLock<Vec<ConfigFn>>,
    shutdown_hooks: RwLock<Vec<HookFn>>,
    hub_api: RwLock<u32>,
    setup_entry: RwLock<Option<EntryFn>>,
    unload_entry: RwLock<Option<EntryFn>>,
    flow: RwLock<Option<FlowFn>>,
    diagnostics: RwLock<Option<DiagFn>>,
    entries: RwLock<HashMap<String, Entry>>,
    flows: Mutex<HashMap<String, FlowState>>,
    stop_tx: watch::Sender<Option<Result<(), String>>>,
    stopping: AtomicBool,
    request_timeout: RwLock<Duration>,
}

/// The plugin runtime. Cheap to clone (all clones share state).
#[derive(Clone)]
pub struct Plugin {
    inner: Arc<Inner>,
}

impl Default for Plugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin {
    /// Create the runtime. Messages sent before [`Plugin::run`] are queued.
    pub fn new() -> Self {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (stop_tx, _) = watch::channel(None);
        Self {
            inner: Arc::new(Inner {
                out_tx,
                out_rx: Mutex::new(Some(out_rx)),
                next_id: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                services: RwLock::new(HashMap::new()),
                subs: RwLock::new(HashMap::new()),
                config: RwLock::new(json!({})),
                plugin_id: RwLock::new(None),
                config_dir: RwLock::new(None),
                hub_version: RwLock::new(None),
                config_hooks: RwLock::new(Vec::new()),
                shutdown_hooks: RwLock::new(Vec::new()),
                hub_api: RwLock::new(1),
                setup_entry: RwLock::new(None),
                unload_entry: RwLock::new(None),
                flow: RwLock::new(None),
                diagnostics: RwLock::new(None),
                entries: RwLock::new(HashMap::new()),
                flows: Mutex::new(HashMap::new()),
                stop_tx,
                stopping: AtomicBool::new(false),
                request_timeout: RwLock::new(Duration::from_secs(30)),
            }),
        }
    }

    /// Change the timeout for requests to the hub (default 30 s).
    pub fn set_request_timeout(&self, t: Duration) {
        *self.inner.request_timeout.write().unwrap_or_else(PoisonError::into_inner) = t;
    }

    // ------------------------------------------------------------------ info

    /// User options (from `initialize` / `config_updated`).
    pub fn config(&self) -> Value {
        self.inner.config.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// User options deserialized into `T`.
    pub fn config_as<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        Ok(serde_json::from_value(self.config())?)
    }

    /// Plugin id as known by the hub.
    pub fn plugin_id(&self) -> Option<String> {
        self.inner.plugin_id.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Writable per-plugin data directory.
    pub fn config_dir(&self) -> Option<String> {
        self.inner.config_dir.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Hub version.
    pub fn hub_version(&self) -> Option<String> {
        self.inner.hub_version.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    // ------------------------------------------------------------------ handlers

    /// Handle `domain.service` (`service = "*"` matches any service of the domain).
    /// The handler's `Ok` value is serialized as the call's `response`; return
    /// an [`RpcError`] inside the `anyhow::Error` to choose the error code.
    ///
    /// Services outside [`ENTITY_DOMAINS`] are announced to the hub in the
    /// `initialize` result; use [`Plugin::on_service_with`] to control that.
    pub fn on_service<F, Fut, R>(&self, domain: &str, service: &str, handler: F) -> &Self
    where
        F: Fn(ServiceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<R>> + Send + 'static,
        R: Serialize + 'static,
    {
        let announce = !ENTITY_DOMAINS.contains(&domain) && service != "*";
        self.on_service_with(ServiceDesc::new(domain, service), announce, handler)
    }

    /// Like [`Plugin::on_service`] with an explicit description and announce flag.
    pub fn on_service_with<F, Fut, R>(&self, desc: ServiceDesc, announce: bool, handler: F) -> &Self
    where
        F: Fn(ServiceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<R>> + Send + 'static,
        R: Serialize + 'static,
    {
        let handler: ServiceFn = Arc::new(move |call| {
            let fut = handler(call);
            Box::pin(async move { Ok(serde_json::to_value(fut.await?)?) })
        });
        self.inner.services.write().unwrap_or_else(PoisonError::into_inner).insert(
            (desc.domain.clone(), desc.service.clone()),
            ServiceEntry {
                handler,
                desc,
                announce,
            },
        );
        self
    }

    /// Called with the new options when the user edits the plugin config.
    pub fn on_config_updated<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.inner
            .config_hooks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(move |v| Box::pin(f(v))));
        self
    }

    /// Called on `shutdown` / stdin EOF / SIGTERM before the process exits.
    pub fn on_shutdown<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.inner
            .shutdown_hooks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(move || Box::pin(f())));
        self
    }

    /// v2: set up one config entry (register its entities with
    /// [`EntityConfig::entry`]). An error reports the entry as failed; the hub
    /// retries with back-off unless it looks like bad credentials.
    pub fn on_setup_entry<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Entry) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        *self.inner.setup_entry.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    /// v2: an entry is unloaded (disabled, edited, deleted): stop its tasks.
    /// The hub marks its entities unavailable (or removes them) itself.
    pub fn on_unload_entry<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Entry) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        *self.inner.unload_entry.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    /// v2 (`config_flow = true`): answer every setup-flow step.
    pub fn on_flow<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Flow) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<FlowResult>> + Send + 'static,
    {
        *self.inner.flow.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |fl| Box::pin(f(fl))));
        self
    }

    /// v2: support data for "Download diagnostics" (the hub redacts secrets again).
    pub fn on_diagnostics<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Option<Entry>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<Value>> + Send + 'static,
    {
        *self.inner.diagnostics.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    /// Plugin API major announced by the hub in `initialize` (1 for old hubs).
    pub fn hub_api(&self) -> u32 {
        *self.inner.hub_api.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Config entries currently set up (v2).
    pub fn entries(&self) -> Vec<Entry> {
        self.inner.entries.read().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    // ------------------------------------------------------------------ hub API

    /// Publish many states in one call (v2 hub; one call each on a v1 hub).
    /// Returns `{ "count", "errors": [{entity_id, error}] }`.
    pub async fn set_states(&self, states: Vec<StateUpdate>) -> anyhow::Result<Value> {
        if self.hub_api() < 2 {
            let n = states.len();
            for s in states {
                self.set_state(&s.entity_id, &s.state, Value::Object(s.attributes)).await?;
            }
            return Ok(json!({ "count": n, "errors": [] }));
        }
        self.request("set_states", json!({ "states": states })).await
    }

    /// Fresh OAuth2 access token of one of this plugin's entries (manifest
    /// `[oauth2]`). The hub refreshes and stores tokens; the refresh token and
    /// client secret never reach the plugin. `force_refresh` after a 401.
    pub async fn oauth2_token(&self, entry_id: &str, force_refresh: bool) -> anyhow::Result<String> {
        let mut p = json!({ "entry_id": entry_id });
        if force_refresh {
            p["force_refresh"] = json!(true);
        }
        token_of(self.request("oauth2_token", p).await?)
    }

    /// Access token of a setup flow after the hub's sign-in step (to look up
    /// the account before creating the entry).
    pub async fn flow_oauth2_token(&self, flow: &Flow) -> anyhow::Result<String> {
        token_of(self.request("oauth2_token", json!({ "flow_id": flow.flow_id })).await?)
    }

    /// A running entry's credentials stopped working: the hub marks it
    /// `reauth_required` and asks the user to Reconnect.
    pub async fn request_reauth(&self, entry_id: &str, message: &str) -> anyhow::Result<()> {
        self.request("request_reauth", json!({ "entry_id": entry_id, "message": message })).await?;
        Ok(())
    }

    /// Register (or re-register) an entity.
    pub async fn register_entity(&self, mut cfg: EntityConfig) -> anyhow::Result<Entity> {
        if self.hub_api() < 2 {
            // v1 hub: metadata as plain attributes.
            for (k, v) in std::mem::take(&mut cfg.meta) {
                cfg.attributes.insert(k, v);
            }
            cfg.entry_id = None;
        }
        let r = self
            .request("register_entity", serde_json::to_value(&cfg)?)
            .await?;
        let entity_id = r
            .get("entity_id")
            .and_then(Value::as_str)
            .or_else(|| r.as_str())
            .ok_or_else(|| anyhow::anyhow!("register_entity: no entity_id in {r}"))?
            .to_string();
        Ok(Entity {
            plugin: self.clone(),
            entity_id,
        })
    }

    /// Publish a state. `attributes` (object or null) are merged into existing ones.
    /// Only entities this plugin registered; others are refused.
    pub async fn set_state(
        &self,
        entity_id: &str,
        state: impl ToString,
        attributes: Value,
    ) -> anyhow::Result<Value> {
        let mut p = json!({ "entity_id": entity_id, "state": state.to_string(), "merge": true });
        if attributes.as_object().is_some_and(|o| !o.is_empty()) {
            p["attributes"] = attributes;
        }
        self.request("set_state", p).await
    }

    /// Call a hub service without a target: `call_service("notify.notify", json!({"message": "hi"}))`.
    /// Returns `{ "changed_states", "response" }`. The service must be listed in
    /// `call_services` of `plugin.toml` (its own services need no entry).
    pub async fn call_service(&self, service: &str, data: Value) -> anyhow::Result<Value> {
        self.call_service_target(service, Value::Null, data).await
    }

    /// Call a hub service with a target, e.g. `json!({"entity_id": "switch.heater"})`.
    /// A plain string target is treated as an entity_id.
    pub async fn call_service_target(
        &self,
        service: &str,
        target: Value,
        data: Value,
    ) -> anyhow::Result<Value> {
        let (domain, svc) = service
            .split_once('.')
            .ok_or_else(|| anyhow::anyhow!("service must be 'domain.service', got {service:?}"))?;
        let mut p = json!({ "domain": domain, "service": svc, "data": if data.is_null() { json!({}) } else { data } });
        match target {
            Value::Null => {}
            Value::String(id) => p["target"] = json!({ "entity_id": id }),
            t => p["target"] = t,
        }
        self.request("call_service", p).await
    }

    /// Current state of an own entity or of a domain in `read_states` (`None` if unknown).
    pub async fn get_state(&self, entity_id: &str) -> anyhow::Result<Option<Value>> {
        let v = self
            .request("get_state", json!({ "entity_id": entity_id }))
            .await?;
        Ok((!v.is_null()).then_some(v))
    }

    /// States it may read (own entities + `read_states` domains), optionally filtered by domain.
    pub async fn get_states(&self, domain: Option<&str>) -> anyhow::Result<Vec<Value>> {
        let p = domain.map_or_else(|| json!({}), |d| json!({ "domain": d }));
        Ok(serde_json::from_value(
            self.request("get_states", p).await?,
        )?)
    }

    /// Fire an event on the hub bus. The type must be listed in `fire_events` (hub types like
    /// `state_changed` are never allowed).
    pub async fn fire_event(&self, event_type: &str, data: Value) -> anyhow::Result<()> {
        self.request(
            "fire_event",
            json!({ "event_type": event_type, "data": data }),
        )
        .await?;
        Ok(())
    }

    /// Subscribe to events (`None` = all types). The handler receives the full Event object.
    /// The type must be listed in `subscribe_events` (`"*"` for `None`); `state_changed`
    /// arrives only for entities it may read.
    /// Returns the subscription id.
    pub async fn subscribe<F, Fut>(
        &self,
        event_type: Option<&str>,
        handler: F,
    ) -> anyhow::Result<u64>
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let h: EventFn = Arc::new(move |v| Box::pin(handler(v)));
        let inner = self.inner.clone();
        // Bind the handler in the reader, before the response is delivered, so an
        // event that follows the response immediately is never dropped.
        let hook: ResultHook = Box::new(move |r: &Value| {
            if let Some(id) = sub_id(r) {
                inner.subs.write().unwrap_or_else(PoisonError::into_inner).insert(id, h);
            }
        });
        let p = event_type.map_or_else(|| json!({}), |t| json!({ "event_type": t }));
        let r = self
            .request_with_hook("subscribe_events", p, Some(hook))
            .await?;
        sub_id(&r).ok_or_else(|| anyhow::anyhow!("subscribe_events: bad result {r}"))
    }

    /// Register a service at runtime (after `initialize`).
    pub async fn register_service<F, Fut, R>(
        &self,
        desc: ServiceDesc,
        handler: F,
    ) -> anyhow::Result<()>
    where
        F: Fn(ServiceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<R>> + Send + 'static,
        R: Serialize + 'static,
    {
        let d = serde_json::to_value(&desc)?;
        self.on_service_with(desc, true, handler);
        self.request("register_service", d).await?;
        Ok(())
    }

    /// Read from the persistent per-plugin store.
    pub async fn store_get<T: DeserializeOwned>(&self, key: &str) -> anyhow::Result<Option<T>> {
        let mut v = self.request("store_get", json!({ "key": key })).await?;
        // The hub may answer with the raw value or `{ "value": ... }`.
        if let Some(o) = v.as_object() {
            if o.len() == 1 && o.contains_key("value") {
                v = o["value"].clone();
            }
        }
        if v.is_null() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_value(v)?))
    }

    /// Write to the persistent per-plugin store.
    pub async fn store_set<T: Serialize>(&self, key: &str, value: &T) -> anyhow::Result<()> {
        self.request("store_set", json!({ "key": key, "value": value }))
            .await?;
        Ok(())
    }

    /// Send a `log` notification to the hub.
    pub fn log(&self, level: Level, message: impl Into<String>) {
        self.notify(
            "log",
            json!({ "level": level.as_str(), "message": message.into() }),
        );
    }
    /// Log at debug level.
    pub fn debug(&self, m: impl Into<String>) {
        self.log(Level::Debug, m)
    }
    /// Log at info level.
    pub fn info(&self, m: impl Into<String>) {
        self.log(Level::Info, m)
    }
    /// Log at warn level.
    pub fn warn(&self, m: impl Into<String>) {
        self.log(Level::Warn, m)
    }
    /// Log at error level.
    pub fn error(&self, m: impl Into<String>) {
        self.log(Level::Error, m)
    }

    // ------------------------------------------------------------------ JSON-RPC core

    /// Send a raw request to the hub and await the result.
    pub async fn request(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.request_with_hook(method, params, None).await
    }

    async fn request_with_hook(
        &self,
        method: &str,
        params: Value,
        on_result: Option<ResultHook>,
    ) -> anyhow::Result<Value> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, Pending { tx, on_result });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let timeout = *self.inner.request_timeout.read().unwrap_or_else(PoisonError::into_inner);
        let res = tokio::time::timeout(timeout, rx).await;
        self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        match res {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(e.into()),
            Ok(Err(_)) => Err(anyhow::anyhow!("plugin is shutting down ({method})")),
            Err(_) => Err(anyhow::anyhow!("timeout waiting for hub reply to {method}")),
        }
    }

    /// Send a raw notification to the hub.
    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn send(&self, msg: Value) {
        let _ = self.inner.out_tx.send(Out::Line(msg.to_string()));
    }

    async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.inner.out_tx.send(Out::Flush(tx)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), rx).await;
        }
    }

    /// Trigger a graceful shutdown (runs `on_shutdown` hooks, then `run` returns).
    pub fn shutdown(&self) {
        let p = self.clone();
        tokio::spawn(async move { p.stop(Ok(())).await });
    }

    async fn stop(&self, result: Result<(), String>) {
        if self.inner.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        let hooks: Vec<HookFn> = self.inner.shutdown_hooks.read().unwrap_or_else(PoisonError::into_inner).clone();
        for h in hooks {
            let _ = tokio::time::timeout(Duration::from_secs(4), h()).await;
        }
        self.flush().await;
        self.inner.stop_tx.send_replace(Some(result));
    }

    /// Run the plugin: read requests from stdin until `shutdown`, EOF or SIGTERM.
    ///
    /// `init(plugin, config)` runs once, right after the `initialize` request
    /// has been answered — register your entities and start background tasks
    /// there. If it returns an error the plugin exits and `run` returns it.
    pub async fn run<F, Fut>(&self, init: F) -> anyhow::Result<()>
    where
        F: FnOnce(Plugin, Value) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let mut out_rx = self
            .inner
            .out_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(|| anyhow::anyhow!("Plugin::run called twice"))?;

        // Writer: the only place that touches stdout.
        tokio::spawn(async move {
            let mut stdout = tokio::io::stdout();
            while let Some(msg) = out_rx.recv().await {
                match msg {
                    Out::Line(mut l) => {
                        l.push('\n');
                        if stdout.write_all(l.as_bytes()).await.is_err() {
                            break;
                        }
                        let _ = stdout.flush().await;
                    }
                    Out::Flush(tx) => {
                        let _ = stdout.flush().await;
                        let _ = tx.send(());
                    }
                }
            }
        });

        // Reader: a plain thread so a blocked stdin read never keeps the
        // runtime alive after we are done.
        let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
        std::thread::Builder::new()
            .name("alfred-plugin-stdin".into())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
            })?;

        let mut stop_rx = self.inner.stop_tx.subscribe();
        let mut init = Some(init);

        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

        loop {
            #[cfg(unix)]
            let term = sigterm.recv();
            #[cfg(not(unix))]
            let term = std::future::pending::<Option<()>>();

            tokio::select! {
                line = line_rx.recv() => match line {
                    Some(line) if line.trim().is_empty() => {}
                    Some(line) => self.handle_line(&line, &mut init),
                    None => { // EOF: hub is gone
                        let p = self.clone();
                        tokio::spawn(async move { p.stop(Ok(())).await });
                    }
                },
                _ = term => {
                    let p = self.clone();
                    tokio::spawn(async move { p.stop(Ok(())).await });
                }
                _ = tokio::signal::ctrl_c() => {
                    let p = self.clone();
                    tokio::spawn(async move { p.stop(Ok(())).await });
                }
                r = stop_rx.changed() => {
                    if r.is_err() { break; }
                    let result = stop_rx.borrow().clone();
                    if let Some(result) = result {
                        // Fail pending requests so awaiting tasks don't hang.
                        self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).clear();
                        return result.map_err(anyhow::Error::msg);
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::type_complexity)]
    fn handle_line<F, Fut>(&self, line: &str, init: &mut Option<F>)
    where
        F: FnOnce(Plugin, Value) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                self.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }));
                return;
            }
        };
        let id = msg.get("id").cloned().filter(|v| !v.is_null());
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            match (method, id) {
                ("initialize", Some(id)) => {
                    *self.inner.config.write().unwrap_or_else(PoisonError::into_inner) =
                        params.get("config").cloned().unwrap_or_else(|| json!({}));
                    let s = |k: &str| params.get(k).and_then(Value::as_str).map(str::to_string);
                    *self.inner.plugin_id.write().unwrap_or_else(PoisonError::into_inner) = s("plugin_id");
                    *self.inner.config_dir.write().unwrap_or_else(PoisonError::into_inner) = s("config_dir");
                    *self.inner.hub_version.write().unwrap_or_else(PoisonError::into_inner) = s("hub_version");
                    *self.inner.hub_api.write().unwrap_or_else(PoisonError::into_inner) = params.get("api").and_then(Value::as_u64).unwrap_or(1) as u32;
                    let services: Vec<ServiceDesc> = self
                        .inner
                        .services
                        .read()
                        .unwrap_or_else(PoisonError::into_inner)
                        .values()
                        .filter(|e| e.announce)
                        .map(|e| e.desc.clone())
                        .collect();
                    // Answer first, then run init: registering entities inside
                    // init never depends on the hub accepting requests early.
                    self.send(
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "services": services } }),
                    );
                    if let Some(init) = init.take() {
                        let p = self.clone();
                        let config = self.config();
                        tokio::spawn(async move {
                            if let Err(e) = init(p.clone(), config).await {
                                p.error(format!("init failed: {e:#}"));
                                p.stop(Err(format!("init failed: {e:#}"))).await;
                            }
                        });
                    }
                }
                ("shutdown", Some(id)) => {
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                    let p = self.clone();
                    tokio::spawn(async move { p.stop(Ok(())).await });
                }
                ("call_service", Some(id)) => {
                    let p = self.clone();
                    tokio::spawn(async move {
                        let reply = match p.dispatch_service(params).await {
                            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                            Err(e) => {
                                let err = match e.downcast::<RpcError>() {
                                    Ok(r) => r,
                                    Err(e) => RpcError::new(SERVER_ERROR, format!("{e:#}")),
                                };
                                json!({ "jsonrpc": "2.0", "id": id, "error": err })
                            }
                        };
                        p.send(reply);
                    });
                }
                ("ping", Some(id)) => {
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                }
                (m @ ("setup_entry" | "unload_entry" | "flow_start" | "flow_step" | "diagnostics"), Some(id)) => {
                    let p = self.clone();
                    let m = m.to_owned();
                    tokio::spawn(async move {
                        let reply = match p.dispatch_v2(&m, params).await {
                            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                            Err(e) => {
                                let err = match e.downcast::<RpcError>() {
                                    Ok(r) => r,
                                    Err(e) => RpcError::new(SERVER_ERROR, format!("{e:#}")),
                                };
                                json!({ "jsonrpc": "2.0", "id": id, "error": err })
                            }
                        };
                        p.send(reply);
                    });
                }
                ("flow_abort", None) => {
                    if let Some(f) = params.get("flow_id").and_then(Value::as_str) {
                        self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).remove(f);
                    }
                }
                (m, Some(id)) => {
                    let err = RpcError::new(METHOD_NOT_FOUND, format!("method not found: {m}"));
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "error": err }));
                }
                ("event", None) => {
                    let sub = params.get("subscription").and_then(Value::as_u64);
                    let h = sub.and_then(|s| self.inner.subs.read().unwrap_or_else(PoisonError::into_inner).get(&s).cloned());
                    if let Some(h) = h {
                        let ev = params.get("event").cloned().unwrap_or(Value::Null);
                        tokio::spawn(h(ev));
                    }
                }
                ("config_updated", None) => {
                    let cfg = params.get("config").cloned().unwrap_or_else(|| json!({}));
                    *self.inner.config.write().unwrap_or_else(PoisonError::into_inner) = cfg.clone();
                    let hooks: Vec<ConfigFn> = self.inner.config_hooks.read().unwrap_or_else(PoisonError::into_inner).clone();
                    tokio::spawn(async move {
                        for h in hooks {
                            h(cfg.clone()).await;
                        }
                    });
                }
                _ => {}
            }
            return;
        }

        // Response to one of our requests.
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(p) = self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id) else {
            return;
        };
        let res = match msg.get("error").filter(|e| !e.is_null()) {
            Some(e) => Err(serde_json::from_value(e.clone())
                .unwrap_or_else(|_| RpcError::new(SERVER_ERROR, e.to_string()))),
            None => {
                let v = msg.get("result").cloned().unwrap_or(Value::Null);
                if let Some(hook) = p.on_result {
                    hook(&v);
                }
                Ok(v)
            }
        };
        let _ = p.tx.send(res);
    }

    async fn dispatch_v2(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let not_handled = |what: &str| RpcError::new(METHOD_NOT_FOUND, format!("plugin has no {what} handler"));
        match method {
            "setup_entry" => {
                let entry: Entry = serde_json::from_value(params).map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad setup_entry params: {e}")))?;
                let h = self.inner.setup_entry.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| not_handled("on_setup_entry"))?;
                h(entry.clone()).await?;
                self.inner.entries.write().unwrap_or_else(PoisonError::into_inner).insert(entry.entry_id.clone(), entry);
                Ok(json!({}))
            }
            "unload_entry" => {
                let id = params.get("entry_id").and_then(Value::as_str).unwrap_or_default();
                let entry = self.inner.entries.write().unwrap_or_else(PoisonError::into_inner).remove(id);
                let h = self.inner.unload_entry.read().unwrap_or_else(PoisonError::into_inner).clone();
                if let (Some(e), Some(h)) = (entry, h) {
                    h(e).await?;
                }
                Ok(json!({}))
            }
            "flow_start" | "flow_step" => {
                let h = self.inner.flow.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| not_handled("on_flow"))?;
                let flow_id = params.get("flow_id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let entries = params.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
                let (source, discovery, context, entry) = if method == "flow_start" {
                    let src = params.get("source").and_then(Value::as_str).unwrap_or("user").to_owned();
                    let disc = params.get("discovery").and_then(Value::as_object).cloned().unwrap_or_default();
                    let ctx = Arc::new(Mutex::new(Map::new()));
                    let entry = params.get("entry").filter(|e| e.is_object()).and_then(|e| serde_json::from_value::<Entry>(e.clone()).ok());
                    self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).insert(flow_id.clone(), (src.clone(), disc.clone(), ctx.clone(), entry.clone()));
                    (src, disc, ctx, entry)
                } else {
                    self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).get(&flow_id).cloned().ok_or_else(|| RpcError::new(INVALID_PARAMS, "unknown flow (plugin restarted?)"))?
                };
                let first = if method == "flow_start" { "user" } else { "" };
                let step_id = params.get("step_id").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(first).to_owned();
                let input = params.get("input").and_then(Value::as_object).cloned();
                let r = h(Flow { flow_id: flow_id.clone(), source, step_id, input, discovery, entries, context, entry }).await?;
                if matches!(r, FlowResult::CreateEntry { .. } | FlowResult::Abort { .. }) {
                    self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).remove(&flow_id);
                }
                Ok(serde_json::to_value(r)?)
            }
            "diagnostics" => {
                let entry = params.get("entry_id").and_then(Value::as_str).and_then(|id| self.inner.entries.read().unwrap_or_else(PoisonError::into_inner).get(id).cloned());
                let h = self.inner.diagnostics.read().unwrap_or_else(PoisonError::into_inner).clone();
                match h {
                    Some(h) => h(entry).await,
                    None => Ok(json!({})),
                }
            }
            m => Err(RpcError::new(METHOD_NOT_FOUND, format!("method not found: {m}")).into()),
        }
    }

    async fn dispatch_service(&self, params: Value) -> anyhow::Result<Value> {
        let mut call: ServiceCall = serde_json::from_value(params)
            .map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad call_service params: {e}")))?;
        if call.data.is_null() {
            call.data = json!({});
        }
        let handler = {
            let services = self.inner.services.read().unwrap_or_else(PoisonError::into_inner);
            services
                .get(&(call.domain.clone(), call.service.clone()))
                .or_else(|| services.get(&(call.domain.clone(), "*".to_string())))
                .map(|e| e.handler.clone())
        };
        let handler = handler.ok_or_else(|| {
            RpcError::new(
                METHOD_NOT_FOUND,
                format!(
                    "service not handled by plugin: {}.{}",
                    call.domain, call.service
                ),
            )
        })?;
        handler(call).await
    }
}

fn sub_id(r: &Value) -> Option<u64> {
    r.get("subscription")
        .and_then(Value::as_u64)
        .or_else(|| r.as_u64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_config_serializes_minimal() {
        let v = serde_json::to_value(EntityConfig::new("switch", "a", "A")).unwrap();
        assert_eq!(
            v,
            json!({ "domain": "switch", "unique_id": "a", "name": "A" })
        );
        let v = serde_json::to_value(
            EntityConfig::new("sensor", "t", "T")
                .attr("unit_of_measurement", "°C")
                .state("1"),
        )
        .unwrap();
        assert_eq!(v["attributes"]["unit_of_measurement"], "°C");
        assert_eq!(v["state"], "1");
    }

    #[test]
    fn entity_config_v2_fields() {
        let v = serde_json::to_value(
            EntityConfig::new("sensor", "t", "Temperature")
                .entry("e1")
                .device_class("temperature")
                .unit("°C")
                .state_class("measurement")
                .category("diagnostic")
                .has_entity_name()
                .device(Device { connections: vec![("mac".into(), "aa:bb".into())], suggested_area: Some("Garage".into()), ..Device::new("d1", "Box") }),
        )
        .unwrap();
        assert_eq!(v["entry_id"], "e1");
        assert_eq!((v["device_class"].as_str(), v["unit_of_measurement"].as_str()), (Some("temperature"), Some("°C")));
        assert_eq!((v["state_class"].as_str(), v["entity_category"].as_str()), (Some("measurement"), Some("diagnostic")));
        assert_eq!(v["has_entity_name"], true);
        assert_eq!(v["device"]["connections"], json!([["mac", "aa:bb"]]));
        assert_eq!(v["device"]["suggested_area"], "Garage");
        assert!(v.get("attributes").is_none());
    }

    fn take_out(p: &Plugin) -> mpsc::UnboundedReceiver<Out> {
        p.inner.out_rx.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap()
    }

    async fn next_json(rx: &mut mpsc::UnboundedReceiver<Out>) -> Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap() {
                Out::Line(l) => return serde_json::from_str(&l).unwrap(),
                Out::Flush(tx) => {
                    let _ = tx.send(());
                }
            }
        }
    }

    #[tokio::test]
    async fn v2_entries_flows_and_diagnostics() {
        let p = Plugin::new();
        let mut rx = take_out(&p);
        p.on_setup_entry(|e| async move {
            if e.get::<String>("host").as_deref() == Some("bad") {
                anyhow::bail!("cannot reach bad");
            }
            Ok(())
        });
        p.on_flow(|f| async move {
            Ok(match (f.step_id.as_str(), &f.input) {
                ("user", None) => FlowResult::form("user", json!({"type": "object"})),
                ("user", Some(i)) => {
                    f.context.lock().unwrap_or_else(PoisonError::into_inner).insert("host".into(), i["host"].clone());
                    FlowResult::menu("user", [("go", "Go on"), ("stop", "Stop")]).title("How next").total_steps(2)
                }
                ("go", _) => {
                    let host = f.context.lock().unwrap_or_else(PoisonError::into_inner)["host"].clone();
                    FlowResult::create("Box", json!({ "host": host }))
                }
                _ => FlowResult::abort("unknown"),
            })
        });
        p.on_diagnostics(|e| async move { Ok(json!({ "entry": e.map(|e| e.title) })) });
        let mut init = None::<fn(Plugin, Value) -> std::future::Ready<anyhow::Result<()>>>;
        let mut send = |v: Value| p.handle_line(&v.to_string(), &mut init);

        send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"api": 2}}));
        next_json(&mut rx).await;
        assert_eq!(p.hub_api(), 2);
        send(json!({"jsonrpc": "2.0", "id": 2, "method": "setup_entry", "params": {"entry_id": "e1", "title": "One", "options": {"host": "h"}}}));
        assert_eq!(next_json(&mut rx).await["result"], json!({}));
        assert_eq!(p.entries().len(), 1);
        send(json!({"jsonrpc": "2.0", "id": 3, "method": "setup_entry", "params": {"entry_id": "e2", "title": "Two", "options": {"host": "bad"}}}));
        assert!(next_json(&mut rx).await["error"]["message"].as_str().unwrap().contains("cannot reach bad"));
        assert_eq!(p.entries().len(), 1, "failed entries are not kept");

        send(json!({"jsonrpc": "2.0", "id": 4, "method": "flow_start", "params": {"flow_id": "f1", "source": "user"}}));
        assert_eq!(next_json(&mut rx).await["result"]["type"], "form");
        send(json!({"jsonrpc": "2.0", "id": 5, "method": "flow_step", "params": {"flow_id": "f1", "step_id": "user", "input": {"host": "10.0.0.9"}}}));
        assert_eq!(
            next_json(&mut rx).await["result"],
            json!({"type": "menu", "step_id": "user", "options": [{"id": "go", "label": "Go on"}, {"id": "stop", "label": "Stop"}], "title": "How next", "total_steps": 2})
        );
        send(json!({"jsonrpc": "2.0", "id": 6, "method": "flow_step", "params": {"flow_id": "f1", "step_id": "go", "input": null}}));
        let r = next_json(&mut rx).await;
        assert_eq!(r["result"], json!({"type": "create_entry", "title": "Box", "data": {"host": "10.0.0.9"}}));
        send(json!({"jsonrpc": "2.0", "id": 7, "method": "flow_step", "params": {"flow_id": "f1", "step_id": "go"}}));
        assert_eq!(next_json(&mut rx).await["error"]["code"], INVALID_PARAMS, "finished flows are forgotten");

        send(json!({"jsonrpc": "2.0", "id": 8, "method": "diagnostics", "params": {"entry_id": "e1"}}));
        assert_eq!(next_json(&mut rx).await["result"], json!({"entry": "One"}));
        send(json!({"jsonrpc": "2.0", "id": 9, "method": "unload_entry", "params": {"entry_id": "e1"}}));
        next_json(&mut rx).await;
        assert!(p.entries().is_empty());
    }

    #[tokio::test]
    async fn entry_flows_and_oauth_tokens() {
        let p = Plugin::new();
        let mut rx = take_out(&p);
        p.on_flow(|f| async move {
            let title = f.entry.as_ref().map(|e| e.title.clone()).unwrap_or_default();
            Ok(match (f.source.as_str(), f.step_id.as_str()) {
                ("reconfigure", "reconfigure") => FlowResult::create(title, json!({ "host": "new" })),
                (s, st) => FlowResult::abort(format!("{s}/{st}")),
            })
        });
        let mut init = None::<fn(Plugin, Value) -> std::future::Ready<anyhow::Result<()>>>;
        p.handle_line(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"api": 2}}).to_string(), &mut init);
        next_json(&mut rx).await;
        let entry = json!({"entry_id": "e1", "title": "Box", "options": {"host": "old"}});
        p.handle_line(&json!({"jsonrpc": "2.0", "id": 2, "method": "flow_start", "params": {"flow_id": "f1", "source": "reconfigure", "step_id": "reconfigure", "entry": entry}}).to_string(), &mut init);
        assert_eq!(next_json(&mut rx).await["result"], json!({"type": "create_entry", "title": "Box", "data": {"host": "new"}}));
        // Older hubs send no step_id: `user`.
        p.handle_line(&json!({"jsonrpc": "2.0", "id": 3, "method": "flow_start", "params": {"flow_id": "f2", "source": "user"}}).to_string(), &mut init);
        assert_eq!(next_json(&mut rx).await["result"]["reason"], "user/user");

        // Token requests: entry (forced refresh) and flow; only the access token comes back.
        let q = p.clone();
        let t = tokio::spawn(async move { q.oauth2_token("e1", true).await });
        let req = next_json(&mut rx).await;
        assert_eq!((req["method"].as_str(), &req["params"]), (Some("oauth2_token"), &json!({"entry_id": "e1", "force_refresh": true})));
        p.handle_line(&json!({"jsonrpc": "2.0", "id": req["id"], "result": {"access_token": "a1", "token_type": "Bearer", "expires_at": 9}}).to_string(), &mut init);
        assert_eq!(t.await.unwrap().unwrap(), "a1");
        let q = p.clone();
        let flow = Flow { flow_id: "f9".into(), source: "user".into(), step_id: "user".into(), input: None, discovery: Map::new(), entries: vec![], context: Default::default(), entry: None };
        let t = tokio::spawn(async move { q.flow_oauth2_token(&flow).await });
        let req = next_json(&mut rx).await;
        assert_eq!(req["params"], json!({"flow_id": "f9"}));
        p.handle_line(&json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32000, "message": "flow f9 has no sign-in (yet)"}}).to_string(), &mut init);
        assert!(t.await.unwrap().unwrap_err().to_string().contains("no sign-in"));
        let q = p.clone();
        let t = tokio::spawn(async move { q.request_reauth("e1", "401 from cloud").await });
        let req = next_json(&mut rx).await;
        assert_eq!((req["method"].as_str(), &req["params"]), (Some("request_reauth"), &json!({"entry_id": "e1", "message": "401 from cloud"})));
        p.handle_line(&json!({"jsonrpc": "2.0", "id": req["id"], "result": {}}).to_string(), &mut init);
        t.await.unwrap().unwrap();
        assert!(auth_failed("bad key").to_string().starts_with("reauth required"));
    }

    #[test]
    fn flow_results_wire_shape() {
        assert_eq!(
            serde_json::to_value(FlowResult::form("user", json!({})).error("base", "nope").describe("hi")).unwrap(),
            json!({"type": "form", "step_id": "user", "schema": {}, "errors": {"base": "nope"}, "description": "hi"})
        );
        assert_eq!(serde_json::to_value(FlowResult::abort("x")).unwrap(), json!({"type": "abort", "reason": "x"}));
        // Multi-step: last step, title, total steps; menus from ids or (id, label).
        assert_eq!(
            serde_json::to_value(FlowResult::form("creds", json!({})).last_step().title("Sign in").total_steps(3)).unwrap(),
            json!({"type": "form", "step_id": "creds", "schema": {}, "last_step": true, "title": "Sign in", "total_steps": 3})
        );
        assert_eq!(serde_json::to_value(FlowResult::menu("m", ["a"]).describe("Pick")).unwrap(), json!({"type": "menu", "step_id": "m", "options": [{"id": "a", "label": "a"}], "description": "Pick"}));
        let r: FlowResult = serde_json::from_value(json!({"type": "menu", "step_id": "m", "options": ["a", {"id": "b", "label": "Bee"}, {"id": "c"}]})).unwrap();
        assert_eq!(r, FlowResult::menu("m", [("a", "a"), ("b", "Bee"), ("c", "c")]));
    }

    #[test]
    fn service_desc_name() {
        assert_eq!(ServiceDesc::new("x", "set_hvac_mode").name, "Set hvac mode");
    }

    #[tokio::test]
    async fn dispatch_and_announce() {
        let p = Plugin::new();
        p.on_service("switch", "turn_on", |c| async move {
            Ok(json!({ "ids": c.entity_ids }))
        });
        p.on_service("demo", "*", |c| async move { Ok(c.service) });
        let r = p
            .dispatch_service(
                json!({ "domain": "switch", "service": "turn_on", "entity_ids": ["switch.a"] }),
            )
            .await
            .unwrap();
        assert_eq!(r, json!({ "ids": ["switch.a"] }));
        let r = p
            .dispatch_service(json!({ "domain": "demo", "service": "zap" }))
            .await
            .unwrap();
        assert_eq!(r, json!("zap"));
        let e = p
            .dispatch_service(json!({ "domain": "nope", "service": "x" }))
            .await
            .unwrap_err();
        assert_eq!(e.downcast::<RpcError>().unwrap().code, METHOD_NOT_FOUND);
        // Entity-domain and wildcard services are not announced.
        assert!(p
            .inner
            .services
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .all(|e| !e.announce));
    }
}
