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
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, watch};

pub use serde_json;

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
}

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
        }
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
                stop_tx,
                stopping: AtomicBool::new(false),
                request_timeout: RwLock::new(Duration::from_secs(30)),
            }),
        }
    }

    /// Change the timeout for requests to the hub (default 30 s).
    pub fn set_request_timeout(&self, t: Duration) {
        *self.inner.request_timeout.write().unwrap() = t;
    }

    // ------------------------------------------------------------------ info

    /// User options (from `initialize` / `config_updated`).
    pub fn config(&self) -> Value {
        self.inner.config.read().unwrap().clone()
    }

    /// User options deserialized into `T`.
    pub fn config_as<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        Ok(serde_json::from_value(self.config())?)
    }

    /// Plugin id as known by the hub.
    pub fn plugin_id(&self) -> Option<String> {
        self.inner.plugin_id.read().unwrap().clone()
    }

    /// Writable per-plugin data directory.
    pub fn config_dir(&self) -> Option<String> {
        self.inner.config_dir.read().unwrap().clone()
    }

    /// Hub version.
    pub fn hub_version(&self) -> Option<String> {
        self.inner.hub_version.read().unwrap().clone()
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
        self.inner.services.write().unwrap().insert(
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
            .unwrap()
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
            .unwrap()
            .push(Arc::new(move || Box::pin(f())));
        self
    }

    // ------------------------------------------------------------------ hub API

    /// Register (or re-register) an entity.
    pub async fn register_entity(&self, cfg: EntityConfig) -> anyhow::Result<Entity> {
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
    /// Returns `{ "changed_states", "response" }`.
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

    /// Current state of any entity (`None` if unknown).
    pub async fn get_state(&self, entity_id: &str) -> anyhow::Result<Option<Value>> {
        let v = self
            .request("get_state", json!({ "entity_id": entity_id }))
            .await?;
        Ok((!v.is_null()).then_some(v))
    }

    /// All states, optionally filtered by domain.
    pub async fn get_states(&self, domain: Option<&str>) -> anyhow::Result<Vec<Value>> {
        let p = domain.map_or_else(|| json!({}), |d| json!({ "domain": d }));
        Ok(serde_json::from_value(
            self.request("get_states", p).await?,
        )?)
    }

    /// Fire an event on the hub bus.
    pub async fn fire_event(&self, event_type: &str, data: Value) -> anyhow::Result<()> {
        self.request(
            "fire_event",
            json!({ "event_type": event_type, "data": data }),
        )
        .await?;
        Ok(())
    }

    /// Subscribe to events (`None` = all types). The handler receives the full Event object.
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
                inner.subs.write().unwrap().insert(id, h);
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
            .unwrap()
            .insert(id, Pending { tx, on_result });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let timeout = *self.inner.request_timeout.read().unwrap();
        let res = tokio::time::timeout(timeout, rx).await;
        self.inner.pending.lock().unwrap().remove(&id);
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
        let hooks: Vec<HookFn> = self.inner.shutdown_hooks.read().unwrap().clone();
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
            .unwrap()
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
                        self.inner.pending.lock().unwrap().clear();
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
                    *self.inner.config.write().unwrap() =
                        params.get("config").cloned().unwrap_or_else(|| json!({}));
                    let s = |k: &str| params.get(k).and_then(Value::as_str).map(str::to_string);
                    *self.inner.plugin_id.write().unwrap() = s("plugin_id");
                    *self.inner.config_dir.write().unwrap() = s("config_dir");
                    *self.inner.hub_version.write().unwrap() = s("hub_version");
                    let services: Vec<ServiceDesc> = self
                        .inner
                        .services
                        .read()
                        .unwrap()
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
                (m, Some(id)) => {
                    let err = RpcError::new(METHOD_NOT_FOUND, format!("method not found: {m}"));
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "error": err }));
                }
                ("event", None) => {
                    let sub = params.get("subscription").and_then(Value::as_u64);
                    let h = sub.and_then(|s| self.inner.subs.read().unwrap().get(&s).cloned());
                    if let Some(h) = h {
                        let ev = params.get("event").cloned().unwrap_or(Value::Null);
                        tokio::spawn(h(ev));
                    }
                }
                ("config_updated", None) => {
                    let cfg = params.get("config").cloned().unwrap_or_else(|| json!({}));
                    *self.inner.config.write().unwrap() = cfg.clone();
                    let hooks: Vec<ConfigFn> = self.inner.config_hooks.read().unwrap().clone();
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
        let Some(p) = self.inner.pending.lock().unwrap().remove(&id) else {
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

    async fn dispatch_service(&self, params: Value) -> anyhow::Result<Value> {
        let mut call: ServiceCall = serde_json::from_value(params)
            .map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad call_service params: {e}")))?;
        if call.data.is_null() {
            call.data = json!({});
        }
        let handler = {
            let services = self.inner.services.read().unwrap();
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
            .unwrap()
            .values()
            .all(|e| !e.announce));
    }
}
