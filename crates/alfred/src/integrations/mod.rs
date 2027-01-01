//! Built-in integrations and the config-entry manager.
//!
//! An [`Integration`] is set up once per [`ConfigEntry`]. During setup it
//! registers entities/services and spawns tasks through [`SetupCtx`]; unloading
//! an entry aborts those tasks and marks its entities unavailable.

use crate::core::{Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::task::JoinHandle;

pub mod calendar;
pub mod demo;
pub mod digest; // HTTP digest auth (cameras, ONVIF, FRITZ!Box, Shelly)
pub mod elevenlabs;
pub mod entsoe;
pub mod esphome;
pub mod heating; // whole-house heating planner (integrations/heating)
pub mod helpers;
pub mod helpers_ext;
pub mod image;
pub mod met;
pub mod netatmo;
pub mod nordpool;
pub mod oauth2;
pub mod octopus;
pub mod prices;
pub mod rainbird;
pub mod tado;
pub mod tenko;
pub mod tibber;
#[cfg(feature = "wifi-sensing")]
pub mod wifi_sensing; // Wi-Fi CSI presence + RSSI placement (integrations/wifi_sensing)
/// Stand-in when the `wifi-sensing` feature is off (keeps the API/AI gates compiling).
#[cfg(not(feature = "wifi-sensing"))]
pub mod wifi_sensing {
    pub const DOMAIN: &str = "wifi_sensing";
    pub fn needs_confirmation(_service: &str) -> bool {
        false
    }
}
pub mod command_line;
pub mod easee;
pub mod ev_charger;
pub mod go_e;
pub mod homekit;
pub mod hue;
pub mod matter;
pub mod mqtt;
pub mod notify;
pub mod ping;
pub mod rest;
pub mod samsungtv;
pub mod shelly;
pub mod solar;
pub mod sun;
pub mod system_monitor;
pub mod template;
pub mod time_date;
pub mod tracker; // shared consider_home logic (router / ping trackers)
pub mod tuya;
pub mod tvcommon;
pub mod wake_on_lan;
pub mod webostv;
pub mod wsrpc;
pub mod wyoming;
pub mod zigbee2mqtt;
pub mod zone;
pub mod zwave_js;
// Wi-Fi lights / plugs (local protocols).
pub mod fritz;
pub mod govee_light_local;
pub mod lifx;
pub mod light; // shared light.turn_on parsing + colour maths
pub mod nanoleaf;
pub mod openwrt;
pub mod router_presence; // shared by the router presence integrations below
pub mod tplink;
pub mod unifi;
pub mod wifi_common;
pub mod wiz;
pub mod wled;
pub mod xiaomi_miio;
pub mod xiaomi_miwifi; // router presence (always built: presence drives heating away)
pub mod yeelight;
// cameras
pub mod camera;
pub mod frigate;
pub mod generic_camera;
pub mod go2rtc;
pub mod mjpeg_camera;
pub mod onvif;

// media
pub mod apple_tv;
pub mod cast;
pub mod dlna_dmr;
pub mod dlna_dms;
pub mod jellyfin;
pub mod kodi;
pub mod media_source;
pub mod plex;
pub mod sonos;
pub mod spotify;
pub mod upnp;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConfigEntry {
    pub entry_id: String,
    pub domain: String,
    pub title: String,
    #[serde(default)]
    pub options: Map<String, Value>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryStatus {
    #[serde(flatten)]
    pub entry: ConfigEntry,
    pub state: &'static str,
    pub error: Option<String>,
}

/// Constant integration metadata; each integration declares one
/// `const META: Meta = Meta::new(..)` and returns it from [`Integration::meta`].
#[derive(Debug, Clone, Copy)]
pub struct Meta {
    pub domain: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Only one entry allowed.
    pub single_instance: bool,
    /// Create a default entry on first boot.
    pub auto_setup: bool,
    /// Offers an explicit one-shot LAN scan ("Scan network" in the add form;
    /// broadcast protocols only, never run periodically).
    pub can_scan: bool,
}

impl Meta {
    pub const fn new(domain: &'static str, name: &'static str, description: &'static str) -> Self {
        Self { domain, name, description, single_instance: false, auto_setup: false, can_scan: false }
    }
    pub const fn single(self) -> Self {
        Self { single_instance: true, ..self }
    }
    pub const fn auto_setup(self) -> Self {
        Self { auto_setup: true, ..self }
    }
    pub const fn scan(self) -> Self {
        Self { can_scan: true, ..self }
    }
}

#[async_trait]
pub trait Integration: Send + Sync + 'static {
    fn meta(&self) -> &Meta;
    fn domain(&self) -> &'static str {
        self.meta().domain
    }
    fn name(&self) -> &'static str {
        self.meta().name
    }
    fn description(&self) -> &'static str {
        self.meta().description
    }
    /// JSON Schema for entry options (UI renders a form).
    fn config_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    /// Only one entry allowed.
    fn single_instance(&self) -> bool {
        self.meta().single_instance
    }
    /// Create a default entry on first boot.
    fn auto_setup(&self) -> bool {
        self.meta().auto_setup
    }
    /// Static LAN discovery matchers (zeroconf / SSDP) for the shared watchers.
    fn discovery(&self) -> crate::discovery::Matchers {
        crate::discovery::Matchers::default()
    }
    /// Offers an explicit one-shot LAN scan ("Scan network" in the add form;
    /// broadcast protocols only, never run periodically).
    fn can_scan(&self) -> bool {
        self.meta().can_scan
    }
    async fn scan(&self) -> Result<Vec<wifi_common::ScanFound>> {
        bail!("{} has no network scan", self.name())
    }
    /// OAuth2 endpoints when the integration signs in with a cloud account
    /// (entries are created through Connect; see [`oauth2`]).
    fn oauth2(&self) -> Option<oauth2::Spec> {
        None
    }
    /// Brings its own multi-step setup flow ([`Integration::flow_step`]); else
    /// the default flow is one form from [`Integration::config_schema`].
    fn config_flow(&self) -> bool {
        false
    }
    /// One step of the setup flow (`step_id` `user` first; `input` is `None`
    /// when the step is shown, `Some` when it is submitted). See [`crate::flows`].
    async fn flow_step(&self, ctx: &mut crate::flows::FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<crate::flows::FlowResult> {
        crate::flows::default_step(&self.config_schema(), self.name(), ctx, step_id, input)
    }
    /// Entry flows (`reauth`, `reconfigure`, `options`) this integration answers
    /// itself in [`Integration::flow_step`] (first step id = the source; the
    /// entry is `ctx.entry`). Others fall back to the hub's defaults
    /// (docs/plugins.md § Entry flows).
    fn entry_flows(&self) -> &'static [&'static str] {
        &[]
    }
    /// `config_schema` keys the user may change after setup without
    /// reconnecting: the hub's default Options flow edits exactly these.
    fn option_keys(&self) -> &'static [&'static str] {
        &[]
    }
    /// Integration-specific support data for "Download diagnostics" (firmware,
    /// counters, last errors…). The hub adds the entry, its devices, entities
    /// and states, then redacts secrets; keep it cheap (one request at most).
    async fn diagnostics(&self, _hub: &Arc<Hub>, _entry: &ConfigEntry) -> Result<Value> {
        Ok(Value::Null)
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()>;
}

/// Handed to integrations during setup; tracks everything to tear down.
pub struct SetupCtx {
    pub hub: Arc<Hub>,
    pub entry: ConfigEntry,
    tasks: Vec<JoinHandle<()>>,
    entities: Vec<String>,
    services: Vec<(String, String)>,
}

/// `x_*` options are test overrides (e.g. `x_base_url` points a cloud integration at a
/// mock server). A release hub ignores them, so an admin cannot send a stored API key
/// or password to another server; tests and `ALFRED_DEV_OVERRIDES=1` honour them.
fn dev_override_allowed(key: &str) -> bool {
    option_allowed(key, cfg!(test) || std::env::var("ALFRED_DEV_OVERRIDES").is_ok_and(|v| v == "1"))
}

fn option_allowed(key: &str, dev: bool) -> bool {
    !key.starts_with("x_") || dev
}

#[cfg(test)]
#[test]
fn test_overrides_are_ignored_outside_tests() {
    assert!(!option_allowed("x_base_url", false));
    assert!(!option_allowed("x_auth_url", false));
    assert!(option_allowed("x_base_url", true));
    assert!(option_allowed("api_key", false));
}

impl SetupCtx {
    pub fn new(hub: Arc<Hub>, entry: ConfigEntry) -> Self {
        Self { hub, entry, tasks: vec![], entities: vec![], services: vec![] }
    }

    fn opt_value(&self, key: &str) -> Option<&Value> {
        self.entry.options.get(key).filter(|_| dev_override_allowed(key))
    }

    pub fn opt_str(&self, key: &str) -> Option<String> {
        self.opt_value(key).and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    }
    pub fn opt_f64(&self, key: &str) -> Option<f64> {
        self.opt_value(key).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).filter(|v| v.is_finite())
    }
    /// A seconds option as a `Duration`, clamped to `[min, max]` (a missing,
    /// non-finite or out-of-range value can never overflow `Duration`).
    pub fn opt_secs(&self, key: &str, default: f64, min: f64, max: f64) -> std::time::Duration {
        secs_clamped(self.opt_f64(key).unwrap_or(default), min, max)
    }
    pub fn opt_bool(&self, key: &str) -> Option<bool> {
        self.opt_value(key).and_then(|v| v.as_bool())
    }

    pub fn spawn<F>(&mut self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.tasks.push(tokio::spawn(fut));
    }

    /// Register an entity owned by this entry. Returns entity id.
    pub fn add_entity(
        &mut self,
        unique_id: &str,
        domain: &str,
        name: &str,
        device: Option<crate::core::registry::Device>,
        area: Option<&str>,
        owner: Option<Arc<dyn EntityOwner>>,
    ) -> String {
        let platform = self.entry.domain.clone();
        let device_id = device.map(|d| self.hub.registry.upsert_device(crate::core::registry::Device { platform: platform.clone(), ..d }).id);
        let uid = format!("{}:{}", self.entry.entry_id, unique_id);
        let id = self.hub.register_entity(&platform, Some(&uid), domain, name, device_id, area, owner);
        self.entities.push(id.clone());
        id
    }

    pub fn track_entity(&mut self, entity_id: &str) {
        self.entities.push(entity_id.to_owned());
    }

    /// Register an admin-only service owned by this entry (deny by default; see
    /// [`SetupCtx::add_service_access`]).
    pub fn add_service(&mut self, domain: &str, service: &str, name: &str, description: &str, fields: Value, f: crate::core::ServiceFn) {
        self.add_service_access(crate::core::Access::Admin, domain, service, name, description, fields, f)
    }

    /// Register a service owned by this entry with its access level.
    #[allow(clippy::too_many_arguments)]
    pub fn add_service_access(
        &mut self,
        access: crate::core::Access,
        domain: &str,
        service: &str,
        name: &str,
        description: &str,
        fields: Value,
        f: crate::core::ServiceFn,
    ) {
        self.hub.register_service_access(access, domain, service, name, description, fields, f);
        self.services.push((domain.into(), service.into()));
    }
}

struct Loaded {
    tasks: Vec<JoinHandle<()>>,
    entities: Vec<String>,
    services: Vec<(String, String)>,
}

pub struct IntegrationManager {
    hub: Arc<Hub>,
    integrations: HashMap<&'static str, Arc<dyn Integration>>,
    loaded: Mutex<HashMap<String, Loaded>>,
    errors: Mutex<HashMap<String, String>>,
    /// Failed entries waiting for an automatic retry: (attempts so far, next try).
    retries: Mutex<HashMap<String, (u32, std::time::Instant)>>,
    /// Plugin config entries (repairs, retries); attached by the flow manager.
    plugins: std::sync::OnceLock<std::sync::Weak<crate::plugins::PluginManager>>,
}

const K_ENTRY: &str = "config_entries/";
/// Build an HTTP client. If the builder fails (TLS backend, bad option) fall
/// back to `fallback` and log it: never silently to `Client::default()`,
/// which has no timeout at all (a hung device would block its poller forever).
pub fn http_client_or(b: reqwest::ClientBuilder, fallback: reqwest::ClientBuilder) -> reqwest::Client {
    match b.build() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("HTTP client setup failed ({e}); using a minimal client");
            // Same failure again (no TLS backend at all) has no working client:
            // `Client::new` then fails loudly, as before.
            fallback.build().unwrap_or_else(|_| reqwest::Client::new())
        }
    }
}

/// [`http_client_or`] with a minimal fallback that keeps `timeout` (overall;
/// `None` for long-lived streams), a connect timeout and no redirects.
pub fn http_client(b: reqwest::ClientBuilder, timeout: Option<std::time::Duration>) -> reqwest::Client {
    let connect = timeout.map_or(std::time::Duration::from_secs(5), |t| t.min(std::time::Duration::from_secs(5)));
    let mut f = reqwest::Client::builder().connect_timeout(connect).redirect(reqwest::redirect::Policy::none());
    if let Some(t) = timeout {
        f = f.timeout(t);
    }
    http_client_or(b, f)
}

/// One pooled client for ordinary public HTTPS APIs (cloud services, prices,
/// weather): a single connection pool and root store instead of one per
/// integration. It has no overall timeout, so callers set one per request with
/// `.timeout()`. LAN devices, self-signed certificates, `net_guard`-checked
/// user URLs and anything needing its own redirect / proxy / cookie handling
/// keep a client of their own.
pub fn public_http() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        let connect = std::time::Duration::from_secs(10);
        let ua = concat!("alfred-hub/", env!("CARGO_PKG_VERSION"), " (self-hosted home hub)");
        http_client_or(
            reqwest::Client::builder().connect_timeout(connect).user_agent(ua).pool_idle_timeout(std::time::Duration::from_secs(60)),
            reqwest::Client::builder().connect_timeout(connect).user_agent(ua).timeout(std::time::Duration::from_secs(60)),
        )
    });
    &CLIENT
}

/// `v.clamp(a, b)` that never panics on device- or user-supplied bounds:
/// bounds may come in either order; unordered (NaN) bounds leave `v` as is.
pub fn clamp_between<T: PartialOrd + Copy>(v: T, a: T, b: T) -> T {
    let (lo, hi) = match a.partial_cmp(&b) {
        Some(std::cmp::Ordering::Greater) => (b, a),
        Some(_) => (a, b),
        None => return v,
    };
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// `Duration` from untrusted seconds, clamped to `[min, max]`; NaN → `min`.
pub fn secs_clamped(secs: f64, min: f64, max: f64) -> std::time::Duration {
    let s = if secs.is_nan() { min } else { secs.clamp(min, max) };
    std::time::Duration::try_from_secs_f64(s).unwrap_or(std::time::Duration::from_secs_f64(min.max(0.0)))
}

/// Consecutive failed polls of a device or cloud API. A few misses are
/// tolerated; the third in a row marks the data unavailable.
#[derive(Debug, Default)]
pub struct Misses(u32);

impl Misses {
    pub const LIMIT: u32 = 3;
    /// A successful poll resets the count.
    pub fn ok(&mut self) {
        self.0 = 0;
    }
    /// Count a failed poll; true exactly when this one reaches [`Self::LIMIT`].
    pub fn fail(&mut self) -> bool {
        self.0 = self.0.saturating_add(1);
        self.0 == Self::LIMIT
    }
    pub fn count(&self) -> u32 {
        self.0
    }
}

/// Back-off between automatic retries of an entry that failed to set up
/// (device or router still booting after a power cut, cloud briefly down…).
pub const RETRY_SECS: [u64; 7] = [30, 60, 120, 300, 600, 900, 1800];

/// Setup errors a retry cannot fix: the user must change credentials. Not retried
/// automatically (repeated bad logins can lock cloud accounts).
pub fn needs_user(error: &str) -> bool {
    let e = error.to_lowercase();
    ["401", "403", "unauthorized", "forbidden", "invalid_grant", "reauth", "password", "credentials", "token rejected", "invalid api key", "invalid key"]
        .iter()
        .any(|k| e.contains(k))
}

impl IntegrationManager {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        let mut m = Self {
            hub,
            integrations: HashMap::new(),
            loaded: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            retries: Mutex::new(HashMap::new()),
            plugins: Default::default(),
        };
        for i in builtin() {
            m.integrations.insert(i.domain(), i);
        }
        // Discovery / history services the assistant uses without a configured entry.
        onvif::register_global_services(&m.hub);
        frigate::register_global_services(&m.hub);
        Arc::new(m)
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// Let repairs / retries see plugin config entries too (first call wins).
    pub fn attach_plugins(&self, plugins: &Arc<crate::plugins::PluginManager>) {
        let _ = self.plugins.set(Arc::downgrade(plugins));
    }

    pub fn plugins(&self) -> Option<Arc<crate::plugins::PluginManager>> {
        self.plugins.get().and_then(std::sync::Weak::upgrade)
    }

    /// A manager with only the given integrations (tests).
    #[cfg(test)]
    pub fn with_integrations(hub: Arc<Hub>, list: Vec<Arc<dyn Integration>>) -> Arc<Self> {
        let integrations = list.into_iter().map(|i| (i.domain(), i)).collect();
        Arc::new(Self {
            hub,
            integrations,
            loaded: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            retries: Mutex::new(HashMap::new()),
            plugins: Default::default(),
        })
    }

    pub fn list(&self) -> Vec<Arc<dyn Integration>> {
        let mut v: Vec<_> = self.integrations.values().cloned().collect();
        v.sort_by_key(|i| i.name());
        v
    }

    pub fn get(&self, domain: &str) -> Option<Arc<dyn Integration>> {
        self.integrations.get(domain).cloned()
    }

    pub fn entries(&self) -> Vec<ConfigEntry> {
        self.hub.storage.scan::<ConfigEntry>(K_ENTRY).map(|v| v.into_iter().map(|(_, e)| e).collect()).unwrap_or_default()
    }

    pub fn entry_status(&self, e: &ConfigEntry) -> EntryStatus {
        let loaded = self.loaded.lock().contains_key(&e.entry_id);
        let error = self.errors.lock().get(&e.entry_id).cloned();
        // A revoked OAuth link waits for the user like a rejected password.
        let revoked = self.get(&e.domain).is_some_and(|i| i.oauth2().is_some()) && oauth2::link_state(&self.hub, &e.entry_id) == "reauth_required";
        let state = entry_state(e.enabled, loaded, error.as_deref(), revoked);
        EntryStatus { entry: e.clone(), state, error }
    }

    /// A fresh copy of a stored entry.
    pub fn entry(&self, entry_id: &str) -> Option<ConfigEntry> {
        self.hub.storage.get::<ConfigEntry>(&format!("{K_ENTRY}{entry_id}")).ok().flatten()
    }

    /// Entities of an entry: the ones it created while loaded, else (not
    /// loaded) the registry entities it created before (`<entry_id>:` unique ids).
    pub fn entry_entities(&self, e: &ConfigEntry) -> Vec<String> {
        if let Some(l) = self.loaded.lock().get(&e.entry_id) {
            return l.entities.clone();
        }
        let prefix = format!("{}:", e.entry_id);
        self.hub
            .registry
            .entities()
            .into_iter()
            .filter(|r| r.platform == e.domain && r.unique_id.as_deref().is_some_and(|u| u.starts_with(&prefix)))
            .map(|r| r.entity_id)
            .collect()
    }

    /// Redacted support bundle of one entry (Download diagnostics): entry,
    /// devices, entities with states, and the integration's own data.
    pub async fn diagnostics(&self, entry_id: &str) -> Result<Value> {
        let e = self.entry(entry_id).ok_or_else(|| anyhow!("entry not found"))?;
        let i = self.get(&e.domain).ok_or_else(|| anyhow!("integration {} not available", e.domain))?;
        let schema = i.config_schema();
        let data = match tokio::time::timeout(std::time::Duration::from_secs(20), i.diagnostics(&self.hub, &e)).await {
            Ok(Ok(v)) => v,
            Ok(Err(err)) => json!({ "error": format!("{err:#}") }),
            Err(_) => json!({ "error": "timed out collecting diagnostics" }),
        };
        let entities = self.entry_entities(&e);
        let mut out = diagnostics_bundle(&self.hub, json!({ "domain": i.domain(), "name": i.name() }), json!(self.entry_status(&e)), &entities, data);
        if let Some(t) = oauth2::token(&self.hub, entry_id) {
            out["oauth2"] = json!({ "linked": true, "reauth": t.reauth, "expires_at": t.expires_at, "scope": t.scope });
        }
        let secrets = secret_values(&e.options, Some(&schema));
        crate::plugins::entries::redact_diagnostics(&mut out, Some(&schema), &secrets);
        Ok(out)
    }

    /// Boot: create auto-setup entries (plus the demo house when `seed_demo`: a fresh
    /// data dir and [`demo_requested`]), then load all enabled entries.
    pub async fn start(self: &Arc<Self>, seed_demo: bool) {
        let existing = self.entries();
        for i in self.integrations.values() {
            let wants = i.auto_setup() || (seed_demo && i.domain() == "demo");
            if wants && !existing.iter().any(|e| e.domain == i.domain()) {
                if let Err(e) = self.create_entry(i.domain(), i.name(), Map::new()).await {
                    tracing::error!("auto setup {}: {e:#}", i.domain());
                }
            }
        }
        self.register_scan_services();
        for e in self.entries() {
            if e.enabled && !self.loaded.lock().contains_key(&e.entry_id) {
                self.load(&e).await;
            }
        }
        self.spawn_retries();
    }

    /// Retry failed entries with back-off until they load (or are fixed/removed).
    fn spawn_retries(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        let mut shutdown = self.hub.shutdown_signal();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                    _ = shutdown.changed() => break,
                }
                let Some(m) = me.upgrade() else { break };
                let now = std::time::Instant::now();
                let due: Vec<String> = m.retries.lock().iter().filter(|(_, (_, at))| *at <= now).map(|(id, _)| id.clone()).collect();
                for id in due {
                    m.retry_entry(&id).await;
                }
            }
        });
    }

    /// Try to set up a failed (or not loaded) enabled entry again now. True if it is loaded afterwards.
    pub async fn retry_entry(self: &Arc<Self>, entry_id: &str) -> bool {
        let Ok(Some(e)) = self.hub.storage.get::<ConfigEntry>(&format!("{K_ENTRY}{entry_id}")) else {
            self.retries.lock().remove(entry_id);
            return false;
        };
        if !e.enabled {
            self.retries.lock().remove(entry_id);
            return false;
        }
        if !self.loaded.lock().contains_key(entry_id) {
            self.load(&e).await;
        }
        self.loaded.lock().contains_key(entry_id)
    }

    /// The loaded entry that created `entity_id`.
    pub fn entry_of_entity(&self, entity_id: &str) -> Option<String> {
        self.loaded.lock().iter().find(|(_, l)| l.entities.iter().any(|e| e == entity_id)).map(|(id, _)| id.clone())
    }

    /// Attempts and seconds until the next automatic retry of a failed entry.
    pub fn retry_info(&self, entry_id: &str) -> Option<(u32, u64)> {
        self.retries.lock().get(entry_id).map(|(n, at)| (*n, at.saturating_duration_since(std::time::Instant::now()).as_secs()))
    }

    /// `<domain>.scan_network` for integrations with an explicit LAN scan
    /// (callable by automations / the assistant; response: found devices).
    pub(crate) fn register_scan_services(&self) {
        for i in self.integrations.values().filter(|i| i.can_scan()) {
            let i = i.clone();
            let desc = format!(
                "One-shot LAN scan for {} devices (never periodic); returns host / name / model / mac and pre-filled options for adding an entry",
                i.name()
            );
            self.hub.register_service(
                i.domain(),
                "scan_network",
                "Scan network",
                &desc,
                json!({}),
                Arc::new(move |_hub, _call| {
                    let i = i.clone();
                    Box::pin(async move { Ok(json!({ "devices": i.scan().await? })) })
                }),
            );
        }
    }

    pub async fn create_entry(self: &Arc<Self>, domain: &str, title: &str, options: Map<String, Value>) -> Result<ConfigEntry> {
        self.create_entry_with_id(&ulid::Ulid::new().to_string().to_lowercase(), domain, title, options).await
    }

    /// Create an entry with a chosen id (OAuth2 stores the token first).
    pub async fn create_entry_with_id(self: &Arc<Self>, entry_id: &str, domain: &str, title: &str, options: Map<String, Value>) -> Result<ConfigEntry> {
        let i = self.get(domain).ok_or_else(|| anyhow!("unknown integration {domain}"))?;
        if i.single_instance() && self.entries().iter().any(|e| e.domain == domain) {
            bail!("{} supports a single instance only", i.name());
        }
        validate_options(&i.config_schema(), &options)?;
        let entry = ConfigEntry { entry_id: entry_id.to_owned(), domain: domain.into(), title: title.into(), options, enabled: true };
        self.hub.storage.set(&format!("{K_ENTRY}{}", entry.entry_id), &entry)?;
        self.load(&entry).await;
        if let Some(err) = self.errors.lock().get(&entry.entry_id) {
            bail!("setup failed: {err}");
        }
        Ok(entry)
    }

    pub async fn update_entry(
        self: &Arc<Self>,
        entry_id: &str,
        title: Option<String>,
        options: Option<Map<String, Value>>,
        enabled: Option<bool>,
    ) -> Result<ConfigEntry> {
        let mut e: ConfigEntry = self.hub.storage.get(&format!("{K_ENTRY}{entry_id}"))?.ok_or_else(|| anyhow!("entry not found"))?;
        if let Some(t) = title {
            e.title = t;
        }
        if let Some(o) = options {
            if let Some(i) = self.get(&e.domain) {
                validate_options(&i.config_schema(), &o)?;
            }
            e.options = o;
        }
        if let Some(en) = enabled {
            e.enabled = en;
        }
        self.hub.storage.set(&format!("{K_ENTRY}{entry_id}"), &e)?;
        self.unload(entry_id, false);
        self.retries.lock().remove(entry_id);
        if e.enabled {
            self.load(&e).await;
        }
        Ok(e)
    }

    pub async fn delete_entry(self: &Arc<Self>, entry_id: &str) -> Result<()> {
        self.unload(entry_id, true);
        self.hub.storage.delete(&format!("{K_ENTRY}{entry_id}"))?;
        self.errors.lock().remove(entry_id);
        self.retries.lock().remove(entry_id);
        oauth2::remove_entry(&self.hub, entry_id);
        Ok(())
    }

    async fn load(self: &Arc<Self>, entry: &ConfigEntry) {
        let Some(i) = self.get(&entry.domain) else {
            self.errors.lock().insert(entry.entry_id.clone(), format!("integration {} not available", entry.domain));
            return;
        };
        let mut ctx = SetupCtx::new(self.hub.clone(), entry.clone());
        match i.setup(&mut ctx).await {
            Ok(()) => {
                tracing::info!("loaded {} ({})", entry.title, entry.domain);
                self.errors.lock().remove(&entry.entry_id);
                self.retries.lock().remove(&entry.entry_id);
                self.loaded.lock().insert(entry.entry_id.clone(), Loaded { tasks: ctx.tasks, entities: ctx.entities, services: ctx.services });
            }
            Err(e) => {
                tracing::error!("setting up {} ({}): {e:#}", entry.title, entry.domain);
                for t in ctx.tasks {
                    t.abort();
                }
                let msg = format!("{e:#}");
                let was_waiting = self.errors.lock().get(&entry.entry_id).is_some_and(|m| needs_user(m));
                if needs_user(&msg) && !was_waiting {
                    self.hub.notify_msg(
                        crate::i18n::Msg::new("notify.reauth.title").p("title", entry.title.clone()),
                        crate::i18n::Msg::new("notify.reauth.message"),
                    );
                }
                let mut r = self.retries.lock();
                if needs_user(&msg) {
                    r.remove(&entry.entry_id);
                } else {
                    let n = r.get(&entry.entry_id).map_or(0, |x| x.0) + 1;
                    let wait = RETRY_SECS[(n as usize - 1).min(RETRY_SECS.len() - 1)];
                    r.insert(entry.entry_id.clone(), (n, std::time::Instant::now() + std::time::Duration::from_secs(wait)));
                }
                drop(r);
                self.errors.lock().insert(entry.entry_id.clone(), msg);
            }
        }
    }

    /// Stop an entry. `remove` also deletes its entities from states + registry.
    fn unload(&self, entry_id: &str, remove: bool) {
        let Some(l) = self.loaded.lock().remove(entry_id) else { return };
        for t in l.tasks {
            t.abort();
        }
        for (d, s) in l.services {
            self.hub.services.unregister(&d, &s);
        }
        for id in l.entities {
            self.hub.services.remove_owner(&id);
            if remove {
                self.hub.states.remove(&id, Context::new());
                self.hub.registry.remove_entity(&id);
            } else if let Some(s) = self.hub.states.get(&id) {
                self.hub.states.set(&id, crate::core::STATE_UNAVAILABLE, s.attributes, false, Context::new());
            }
        }
    }

    /// Stop the loaded entries behind `entities` (registry entries), so nothing running keeps
    /// their entity ids; returns the stopped entry ids for [`Self::resume`]. An integration
    /// that registers entities while it runs (MQTT, ESPHome, Z-Wave…) does not say which
    /// entry they came from: then every loaded entry of that platform stops.
    pub fn suspend(&self, entities: &[crate::core::registry::EntityEntry]) -> Vec<String> {
        let domains: HashMap<String, String> = self.entries().into_iter().map(|e| (e.entry_id, e.domain)).collect();
        let mut stop: Vec<String> = vec![];
        {
            let loaded = self.loaded.lock();
            for e in entities {
                let mut ids: Vec<String> = loaded
                    .iter()
                    .filter(|(id, l)| {
                        let own = domains.get(*id).is_some_and(|d| *d == e.platform)
                            && e.unique_id.as_deref().and_then(|u| u.strip_prefix(id.as_str())).is_some_and(|r| r.starts_with(':'));
                        own || l.entities.contains(&e.entity_id)
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                if ids.is_empty() {
                    ids = loaded.keys().filter(|id| domains.get(*id).is_some_and(|d| *d == e.platform)).cloned().collect();
                }
                stop.extend(ids);
            }
        }
        stop.sort();
        stop.dedup();
        for id in &stop {
            self.unload(id, false);
        }
        stop
    }

    /// Set up entries stopped by [`Self::suspend`] again, side by side. Waits at most `wait`
    /// (a dead device may take long to time out); the rest finishes in the background, and
    /// entries that fail are retried like any other.
    pub async fn resume(self: &Arc<Self>, entry_ids: Vec<String>, wait: std::time::Duration) {
        let tasks: Vec<_> = entry_ids
            .into_iter()
            .map(|id| {
                let me = self.clone();
                tokio::spawn(async move {
                    me.retry_entry(&id).await;
                })
            })
            .collect();
        let _ = tokio::time::timeout(wait, futures::future::join_all(tasks)).await;
    }

    pub fn shutdown(&self) {
        let ids: Vec<String> = self.loaded.lock().keys().cloned().collect();
        for id in ids {
            self.unload(&id, false);
        }
    }
}

/// Entry state shown by the API: `disabled`, `reauth_required` (rejected
/// credentials or a revoked sign-in: waits for the user's Reconnect),
/// `loaded`, `failed` (retried automatically) or `not_loaded`.
pub fn entry_state(enabled: bool, loaded: bool, error: Option<&str>, revoked: bool) -> &'static str {
    if !enabled {
        "disabled"
    } else if revoked || error.is_some_and(needs_user) {
        "reauth_required"
    } else if loaded {
        "loaded"
    } else if error.is_some() {
        "failed"
    } else {
        "not_loaded"
    }
}

/// Heating and thermostats switch what they are told to on their own, as the hub: devices
/// only, never something that runs steps, unlocks or opens a way in.
pub(crate) fn heat_source(entity_id: &str) -> bool {
    !matches!(
        crate::core::split_entity_id(entity_id).map(|x| x.0),
        None | Some("script" | "scene" | "automation" | "lock" | "alarm_control_panel" | "cover" | "button" | "input_button")
    )
}

/// Secret option values (to mask wherever they show up in diagnostics).
pub fn secret_values(options: &Map<String, Value>, schema: Option<&Value>) -> Vec<String> {
    crate::diagnostics::secret_values(options, schema)
}

/// The shared diagnostics shape (built-ins and plugin entries): who, the
/// entry, its devices, entities with their current states, and `data`.
pub fn diagnostics_bundle(hub: &Hub, integration: Value, entry: Value, entities: &[String], data: Value) -> Value {
    let mut devices: Vec<String> = Vec::new();
    let ents: Vec<Value> = entities
        .iter()
        .map(|id| {
            let reg = hub.registry.entity(id);
            if let Some(d) = reg.as_ref().and_then(|r| r.device_id.clone()) {
                if !devices.contains(&d) {
                    devices.push(d);
                }
            }
            let st = hub.states.get(id);
            json!({
                "entity_id": id,
                "disabled": reg.as_ref().is_some_and(|r| r.disabled),
                "device_id": reg.as_ref().and_then(|r| r.device_id.clone()),
                "state": st.as_ref().map(|s| s.state.clone()),
                "attributes": st.map(|s| Value::Object(s.attributes)),
            })
        })
        .collect();
    let devs: Vec<Value> = devices.iter().filter_map(|d| hub.registry.device(d)).map(|d| json!(d)).collect();
    json!({
        "generated_at": chrono::Utc::now(),
        "hub_version": hub.version,
        "integration": integration,
        "entry": entry,
        "devices": devs,
        "entities": ents,
        "data": data,
    })
}

/// Integrations whose options run commands on the hub: only the owner sets them up or
/// changes them (fresh step-up), never an agent.
pub const RUNS_CODE: &[&str] = &["command_line"];

/// Minimal JSON-Schema validation: required keys + primitive types + enums.
pub fn validate_options(schema: &Value, options: &Map<String, Value>) -> Result<()> {
    match options_error(schema, options) {
        Some(m) => bail!("{}", m.en()),
        None => Ok(()),
    }
}

/// [`validate_options`] as a hub message (`flows.error.*`; English via `Msg::en`).
pub fn options_error(schema: &Value, options: &Map<String, Value>) -> Option<crate::i18n::Msg> {
    use crate::i18n::Msg;
    if let Some(req) = schema.get("required").and_then(Value::as_array) {
        for r in req.iter().filter_map(Value::as_str) {
            match options.get(r) {
                None | Some(Value::Null) => return Some(Msg::new("flows.error.required").p("field", r)),
                Some(Value::String(s)) if s.is_empty() => return Some(Msg::new("flows.error.required").p("field", r)),
                _ => {}
            }
        }
    }
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (k, v) in options {
            let Some(p) = props.get(k) else { continue };
            let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
            let ok = match ty {
                "string" => v.is_string(),
                "number" => v.is_number(),
                "integer" => v.is_i64() || v.is_u64(),
                "boolean" => v.is_boolean(),
                "array" => v.is_array(),
                "object" => v.is_object(),
                _ => true,
            } || v.is_null();
            if !ok {
                return Some(Msg::new("flows.error.type").p("field", k.as_str()).p("type", ty));
            }
            if let Some(en) = p.get("enum").and_then(Value::as_array) {
                if !v.is_null() && !en.contains(v) {
                    return Some(Msg::new("flows.error.one_of").p("field", k.as_str()).p("values", Value::Array(en.clone()).to_string()));
                }
            }
        }
    }
    None
}

/// A simple owner backed by a closure (handy for integrations).
pub struct FnOwner<F> {
    pub name: String,
    pub f: F,
}

#[async_trait]
impl<F, Fut> EntityOwner for FnOwner<F>
where
    F: Fn(Arc<Hub>, ServiceCall) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<Value>> + Send,
{
    fn owner_name(&self) -> String {
        self.name.clone()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        (self.f)(hub, call).await
    }
}

/// Domains of the built-in integrations (plugins may not take them: native wins).
pub fn builtin_domains() -> &'static std::collections::HashSet<&'static str> {
    static D: std::sync::OnceLock<std::collections::HashSet<&'static str>> = std::sync::OnceLock::new();
    D.get_or_init(|| builtin().iter().map(|i| i.domain()).collect())
}

pub fn builtin() -> Vec<Arc<dyn Integration>> {
    let mut v: Vec<Arc<dyn Integration>> = vec![Arc::new(demo::Demo), Arc::new(helpers::Helpers)];
    v.extend(extra_builtin());
    #[cfg(feature = "wifi")]
    v.extend(wifi_builtin());
    v.extend(helpers_ext::all());
    v.push(Arc::new(calendar::local::LocalCalendar));
    v.push(Arc::new(calendar::feed::IcsCalendar));
    v.push(Arc::new(calendar::caldav::CalDav));
    v.push(Arc::new(calendar::google::GoogleCalendar));
    v.push(Arc::new(met::Met));
    v.push(Arc::new(nordpool::NordPool));
    v.push(Arc::new(entsoe::Entsoe));
    v.push(Arc::new(tibber::Tibber));
    v.push(Arc::new(octopus::OctopusEnergy));
    v.push(Arc::new(netatmo::Netatmo));
    v.push(Arc::new(tado::Tado));
    v.push(Arc::new(solar::fronius::Fronius));
    v.push(Arc::new(solar::enphase::Enphase));
    v.push(Arc::new(go_e::GoE));
    v.push(Arc::new(rainbird::RainBird));
    v.push(Arc::new(tenko::Tenko));
    v.push(Arc::new(easee::Easee));
    v.push(Arc::new(solar::solaredge::SolarEdge));
    v.extend(crate::bluetooth::integrations());
    v
}

/// Wi-Fi lights / plugs (cargo feature `wifi`, default on; off trims the Pi binary).
#[cfg(feature = "wifi")]
fn wifi_builtin() -> Vec<Arc<dyn Integration>> {
    vec![
        Arc::new(wled::Wled),
        Arc::new(tplink::Tplink),
        Arc::new(yeelight::Yeelight),
        Arc::new(lifx::Lifx),
        Arc::new(nanoleaf::Nanoleaf),
        Arc::new(govee_light_local::GoveeLightLocal),
        Arc::new(wiz::Wiz),
        Arc::new(xiaomi_miio::XiaomiMiio),
    ]
}

/// Further built-ins live in their own modules (registered here).
fn extra_builtin() -> Vec<Arc<dyn Integration>> {
    vec![
        Arc::new(mqtt::Mqtt),
        Arc::new(sun::Sun),
        Arc::new(time_date::TimeDate),
        Arc::new(system_monitor::SystemMonitor),
        Arc::new(template::Template),
        Arc::new(command_line::CommandLine),
        Arc::new(rest::Rest),
        Arc::new(rest::RestCommand),
        Arc::new(wake_on_lan::WakeOnLan),
        Arc::new(notify::Notify),
        Arc::new(zone::Zone),
        Arc::new(zone::Person),
        Arc::new(xiaomi_miwifi::XiaomiMiwifi),
        Arc::new(unifi::UnifiIntegration),
        Arc::new(fritz::FritzIntegration),
        Arc::new(openwrt::OpenwrtIntegration),
        Arc::new(ping::Ping),
        Arc::new(hue::Hue),
        Arc::new(shelly::Shelly),
        Arc::new(tuya::Tuya),
        Arc::new(esphome::Esphome),
        Arc::new(webostv::WebOsTv),
        Arc::new(samsungtv::SamsungTv),
        Arc::new(homekit::HomeKit),
        Arc::new(wyoming::Wyoming),
        Arc::new(elevenlabs::ElevenLabs),
        Arc::new(zwave_js::ZwaveJs),
        Arc::new(matter::Matter),
        Arc::new(zigbee2mqtt::Zigbee2Mqtt),
        Arc::new(generic_camera::GenericCamera),
        Arc::new(mjpeg_camera::MjpegCamera),
        Arc::new(onvif::Onvif),
        Arc::new(go2rtc::Go2rtcIntegration),
        Arc::new(frigate::Frigate),
        // media
        Arc::new(media_source::MediaSource),
        Arc::new(cast::Cast),
        Arc::new(sonos::Sonos),
        Arc::new(dlna_dmr::DlnaDmr),
        Arc::new(dlna_dms::DlnaDms),
        Arc::new(kodi::Kodi),
        Arc::new(jellyfin::Jellyfin),
        Arc::new(plex::Plex),
        Arc::new(spotify::Spotify),
        Arc::new(apple_tv::AppleTv),
        Arc::new(heating::Heating),
        #[cfg(feature = "wifi-sensing")]
        Arc::new(wifi_sensing::WifiSensing),
    ]
}

/// Whether `alfred run` seeds the demo house: off unless `--demo` or `ALFRED_DEMO=1`
/// (`true` / `yes` also accepted). Real installs start empty.
pub fn demo_requested(flag: bool, env: Option<&str>) -> bool {
    flag || env.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_is_off_by_default() {
        assert!(!demo_requested(false, None));
        assert!(!demo_requested(false, Some("0")));
        assert!(!demo_requested(false, Some("")));
        assert!(demo_requested(false, Some("1")));
        assert!(demo_requested(false, Some(" true ")));
        assert!(demo_requested(true, None));
    }

    #[tokio::test]
    async fn start_seeds_the_demo_house_only_when_asked() {
        let (hub, _d) = helpers_ext::testutil::hub();
        let im = IntegrationManager::with_integrations(hub.clone(), vec![Arc::new(demo::Demo)]);
        im.start(false).await;
        assert!(im.entries().is_empty(), "a fresh hub starts empty");
        let (hub, _d) = helpers_ext::testutil::hub();
        let im = IntegrationManager::with_integrations(hub, vec![Arc::new(demo::Demo)]);
        im.start(true).await;
        assert_eq!(im.entries().iter().map(|e| e.domain.as_str()).collect::<Vec<_>>(), ["demo"]);
        im.shutdown();
    }

    #[test]
    fn clamp_between_never_panics() {
        assert_eq!(clamp_between(5.0, 10.0, 1.0), 5.0);
        assert_eq!(clamp_between(50.0, 10.0, 1.0), 10.0);
        assert_eq!(clamp_between(0.0, 10.0, 1.0), 1.0);
        assert_eq!(clamp_between(3.0, f64::NAN, 1.0), 3.0);
        assert_eq!(clamp_between(7u32, 6500, 2700), 2700);
    }

    #[test]
    fn secs_clamped_never_panics() {
        assert_eq!(secs_clamped(1e30, 1.0, 60.0), std::time::Duration::from_secs(60));
        assert_eq!(secs_clamped(-1.0, 1.0, 60.0), std::time::Duration::from_secs(1));
        assert_eq!(secs_clamped(f64::NAN, 1.0, 60.0), std::time::Duration::from_secs(1));
        assert_eq!(secs_clamped(f64::INFINITY, 1.0, 60.0), std::time::Duration::from_secs(60));
    }

    #[test]
    fn misses_report_the_third_failure_once() {
        let mut m = Misses::default();
        assert!(!m.fail() && !m.fail());
        m.ok();
        assert_eq!(m.count(), 0);
        assert!(!m.fail() && !m.fail() && m.fail());
        assert!(!m.fail());
        assert_eq!(m.count(), 4);
    }

    #[test]
    fn validates_options() {
        let schema = json!({"type":"object","required":["host"],"properties":{"host":{"type":"string"},"port":{"type":"integer"},"mode":{"type":"string","enum":["a","b"]}}});
        let ok: Map<String, Value> = serde_json::from_value(json!({"host":"x","port":1883,"mode":"a"})).unwrap();
        assert!(validate_options(&schema, &ok).is_ok());
        let missing: Map<String, Value> = serde_json::from_value(json!({"port":1})).unwrap();
        assert!(validate_options(&schema, &missing).unwrap_err().to_string().contains("host"));
        let bad: Map<String, Value> = serde_json::from_value(json!({"host":"x","port":"no"})).unwrap();
        assert!(validate_options(&schema, &bad).is_err());
        let bad_enum: Map<String, Value> = serde_json::from_value(json!({"host":"x","mode":"z"})).unwrap();
        assert!(validate_options(&schema, &bad_enum).is_err());
    }

    struct Flaky(std::sync::atomic::AtomicU32, &'static str);

    const META: Meta = Meta::new("flaky", "Flaky", "fails a few times");

    #[async_trait]
    impl Integration for Flaky {
        fn meta(&self) -> &Meta {
            &META
        }
        async fn setup(&self, _ctx: &mut SetupCtx) -> Result<()> {
            if self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                bail!("{}", self.1);
            }
            Ok(())
        }
    }

    fn manager(fails: u32, error: &'static str) -> (Arc<IntegrationManager>, tempfile::TempDir) {
        let (h, d) = crate::integrations::helpers_ext::testutil::hub();
        let mut integrations: HashMap<&'static str, Arc<dyn Integration>> = HashMap::new();
        integrations.insert("flaky", Arc::new(Flaky(std::sync::atomic::AtomicU32::new(fails), error)));
        (
            Arc::new(IntegrationManager {
                hub: h,
                integrations,
                loaded: Mutex::new(HashMap::new()),
                errors: Mutex::new(HashMap::new()),
                retries: Mutex::new(HashMap::new()),
                plugins: Default::default(),
            }),
            d,
        )
    }

    #[tokio::test]
    async fn failed_entries_retry_with_backoff() {
        let (m, _d) = manager(2, "connection refused (router still booting)");
        assert!(m.create_entry_with_id("e1", "flaky", "Flaky", Map::new()).await.is_err());
        let e = m.entries().remove(0);
        assert_eq!(m.entry_status(&e).state, "failed");
        let (n, wait) = m.retry_info("e1").unwrap();
        assert_eq!(n, 1);
        assert!((25..=30).contains(&wait), "{wait}");
        assert!(!m.retry_entry("e1").await);
        assert_eq!(m.retry_info("e1").unwrap().0, 2);
        assert!(m.retry_info("e1").unwrap().1 >= 55);
        assert!(m.retry_entry("e1").await);
        assert_eq!(m.entry_status(&e).state, "loaded");
        assert!(m.retry_info("e1").is_none());
    }

    #[tokio::test]
    async fn auth_failures_wait_for_the_user() {
        let (m, _d) = manager(5, "HTTP 401 Unauthorized: token rejected");
        assert!(m.create_entry_with_id("e1", "flaky", "Flaky", Map::new()).await.is_err());
        let e = m.entries().remove(0);
        assert_eq!(m.entry_status(&e).state, "reauth_required");
        assert!(!m.retry_entry("e1").await);
        assert_eq!(m.hub.notifications.list().iter().filter(|n| n.title.contains("sign in again")).count(), 1, "one notice");
        assert!(m.retry_info("e1").is_none());
        assert!(needs_user("Invalid API key"));
        assert!(!needs_user("timed out connecting to 192.168.1.20:80"));
        // Disabling or deleting stops retries.
        let (m, _d) = manager(5, "timeout");
        assert!(m.create_entry_with_id("e2", "flaky", "Flaky", Map::new()).await.is_err());
        assert!(m.retry_info("e2").is_some());
        m.update_entry("e2", None, None, Some(false)).await.unwrap();
        assert!(m.retry_info("e2").is_none());
        assert!(!m.retry_entry("e2").await);
    }
}
