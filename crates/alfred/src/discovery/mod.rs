//! Shared LAN discovery (HA-style) feeding a "Discovered" inbox.
//!
//! One set of watchers runs for the whole hub: zeroconf (mdns-sd), SSDP
//! (NOTIFY listener + periodic M-SEARCH) and a passive Tuya UDP broadcast
//! listener. Integrations and plugin manifests declare static [`Matchers`];
//! matches land in a [`Store`] deduplicated by `domain:unique_id`. Items that
//! are already configured are hidden, ignored ones are persisted, stale ones
//! expire. Nothing is ever set up automatically: the UI asks for a pre-filled
//! config flow ([`Discovery::flow`]) and the admin confirms it.

mod bluetooth;
pub mod matchers;
pub mod mdns;
mod mqtt;
mod ssdp;
#[cfg(test)]
mod tests;
mod tuya;

pub use matchers::{Matchers, MdnsMatcher, MqttMatcher, Owner, SsdpMatcher};

use crate::core::{Context, Event, Hub};
use crate::integrations::IntegrationManager;
use crate::plugins::PluginManager;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// Fired (debounced) whenever the inbox changes. Data: `{ "count": n }` only
/// (hosts/names need the admin-only REST endpoint).
pub const EVENT_DISCOVERY_UPDATED: &str = "discovery_updated";
const K_IGNORED: &str = "discovery/ignored";
/// Upper bound on tracked items (a flood of announcements cannot grow memory).
const MAX_ITEMS: usize = 512;
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// `[discovery]` in alfred.toml.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DiscoveryConfig {
    pub enabled: bool,
    pub mdns: bool,
    pub ssdp: bool,
    /// Passive Tuya broadcast listener (UDP 6666/6667). Never sends anything.
    pub tuya: bool,
    /// Seconds between SSDP M-SEARCH queries; 0 = passive (NOTIFY only).
    pub ssdp_search_interval_secs: u64,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self { enabled: true, mdns: true, ssdp: true, tuya: true, ssdp_search_interval_secs: 600 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Mdns,
    Ssdp,
    Tuya,
    /// A (retained) message on the MQTT broker of the MQTT integration.
    Mqtt,
    /// A Bluetooth LE advertisement (local adapter or ESPHome proxy).
    Bluetooth,
}

/// One match produced by a watcher.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub domain: String,
    pub unique_id: String,
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub source: Source,
    pub properties: BTreeMap<String, String>,
    /// Pre-filled config-entry options.
    pub options: Map<String, Value>,
    /// Extra identifiers (hostname, `name.local`) for the "already configured" check.
    pub aliases: Vec<String>,
    /// None: valid until the watcher reports removal.
    pub ttl: Option<Duration>,
}

impl Found {
    pub fn key(&self) -> String {
        format!("{}:{}", self.domain, self.unique_id)
    }
}

#[derive(Debug, Clone)]
pub struct Item {
    pub found: Found,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    /// Per source: expiry (None = until removed).
    sources: BTreeMap<Source, Option<Instant>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Ignored {
    pub domain: String,
    pub name: String,
    pub at: DateTime<Utc>,
}

/// In-memory inbox (pure; the manager adds persistence and events).
#[derive(Default)]
pub struct Store {
    items: HashMap<String, Item>,
    pub ignored: BTreeMap<String, Ignored>,
}

/// Longest time a find stays without being seen again.
const MAX_TTL: Duration = Duration::from_secs(7 * 86_400);

impl Store {
    /// Insert or refresh. Returns true when the visible content changed.
    pub fn upsert(&mut self, f: Found, now: Instant) -> bool {
        let key = f.key();
        // Lifetimes come from the network: bounded, so a huge one cannot overflow the clock.
        let exp = f.ttl.map(|t| now + t.min(MAX_TTL));
        let ts = Utc::now();
        if let Some(it) = self.items.get_mut(&key) {
            it.sources.insert(f.source, exp);
            it.last_seen = ts;
            let changed = it.found.host != f.host || it.found.name != f.name || it.found.port != f.port;
            let mut merged = f;
            // Keep what other sources contributed (aliases, properties, options).
            for (k, v) in std::mem::take(&mut it.found.properties) {
                merged.properties.entry(k).or_insert(v);
            }
            for (k, v) in std::mem::take(&mut it.found.options) {
                merged.options.entry(k).or_insert(v);
            }
            for a in std::mem::take(&mut it.found.aliases) {
                if !merged.aliases.contains(&a) {
                    merged.aliases.push(a);
                }
            }
            // mDNS names are nicer than SSDP fallbacks: keep the first non-SSDP name.
            if merged.source == Source::Ssdp && it.found.source != Source::Ssdp {
                merged.name = std::mem::take(&mut it.found.name);
                merged.source = it.found.source;
            }
            it.found = merged;
            return changed;
        }
        if self.items.len() >= MAX_ITEMS {
            return false;
        }
        self.items.insert(key, Item { found: f.clone(), first_seen: ts, last_seen: ts, sources: BTreeMap::from([(f.source, exp)]) });
        true
    }

    /// A watcher saw the device leave (mDNS goodbye/expiry, SSDP byebye).
    pub fn remove_source(&mut self, key: &str, src: Source) -> bool {
        let Some(it) = self.items.get_mut(key) else { return false };
        it.sources.remove(&src);
        if it.sources.is_empty() {
            self.items.remove(key);
            return true;
        }
        false
    }

    /// Drop sources whose TTL passed; items without sources go. Returns whether anything was removed.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.items.len();
        self.items.retain(|_, it| {
            it.sources.retain(|_, e| e.is_none_or(|e| e > now));
            !it.sources.is_empty()
        });
        self.items.len() != before
    }

    pub fn get(&self, key: &str) -> Option<&Item> {
        self.items.get(key)
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.items.values()
    }

    pub fn ignore(&mut self, key: &str) -> Result<()> {
        let it = self.items.get(key).ok_or_else(|| anyhow!("discovery not found"))?;
        self.ignored.insert(key.to_owned(), Ignored { domain: it.found.domain.clone(), name: it.found.name.clone(), at: Utc::now() });
        Ok(())
    }

    pub fn unignore(&mut self, key: &str) -> bool {
        self.ignored.remove(key).is_some()
    }

    pub fn is_ignored(&self, key: &str) -> bool {
        self.ignored.contains_key(key)
    }
}

/// Lowercased tokens of every string in an options map (YAML/JSON text
/// included), split on anything that is not part of a host / id. `host:port`
/// yields `host` too.
pub fn option_tokens(options: &Map<String, Value>, out: &mut BTreeSet<String>) {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::String(s) => {
                for t in s.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))) {
                    let t = t.trim_matches(|c| c == '.' || c == ':').to_ascii_lowercase();
                    if t.is_empty() {
                        continue;
                    }
                    if let Some((h, p)) = t.rsplit_once(':') {
                        if p.chars().all(|c| c.is_ascii_digit()) && !h.contains(':') {
                            out.insert(h.to_owned());
                        }
                    }
                    out.insert(t);
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    for v in options.values() {
        walk(v, out);
    }
}

/// Whether a discovery matches something already configured.
pub fn is_configured(f: &Found, tokens: &BTreeSet<String>) -> bool {
    if tokens.is_empty() {
        return false;
    }
    std::iter::once(&f.unique_id).chain(std::iter::once(&f.host)).chain(f.aliases.iter()).any(|c| !c.is_empty() && tokens.contains(&c.to_ascii_lowercase()))
}

/// Pre-filled config flow for one discovery.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Flow {
    pub discovery_id: String,
    pub domain: String,
    pub kind: &'static str,
    pub title: String,
    pub options: Map<String, Value>,
    /// Set when the flow edits an existing entry (single-instance integrations).
    pub entry_id: Option<String>,
}

pub struct Discovery {
    hub: Arc<Hub>,
    integrations: Arc<IntegrationManager>,
    plugins: Arc<PluginManager>,
    pub cfg: DiscoveryConfig,
    store: Mutex<Store>,
    changed: Notify,
    /// Wakes the SSDP watcher for an immediate M-SEARCH.
    scan: Notify,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Discovery {
    pub fn new(hub: Arc<Hub>, integrations: Arc<IntegrationManager>, plugins: Arc<PluginManager>, cfg: DiscoveryConfig) -> Arc<Self> {
        let ignored = hub.storage.get::<BTreeMap<String, Ignored>>(K_IGNORED).ok().flatten().unwrap_or_default();
        Arc::new(Self {
            hub,
            integrations,
            plugins,
            cfg,
            store: Mutex::new(Store { items: HashMap::new(), ignored }),
            changed: Notify::new(),
            scan: Notify::new(),
            tasks: Mutex::new(vec![]),
        })
    }

    /// Start the shared watchers (once). Each is a single task blocked on its
    /// socket; the sweeper wakes once a minute.
    pub fn start(self: &Arc<Self>) {
        if !self.cfg.enabled {
            tracing::info!("discovery disabled");
            return;
        }
        let mut t = self.tasks.lock();
        if !t.is_empty() {
            return;
        }
        let owners = self.owners();
        self.load_dev_fixtures();
        if self.cfg.mdns {
            t.push(tokio::spawn(mdns::run(self.clone())));
        }
        if self.cfg.ssdp {
            t.push(tokio::spawn(ssdp::run(self.clone())));
        }
        if cfg!(feature = "wifi") && self.cfg.ssdp {
            // Yeelight NOTIFY adverts on 239.255.255.250:1982 (receive-only).
            let me = self.clone();
            t.push(tokio::spawn(async move {
                if let Err(e) = crate::integrations::yeelight::passive_listen(move |f| me.upsert(f)).await {
                    tracing::warn!("discovery: yeelight passive: {e:#}");
                }
            }));
        }
        if self.cfg.tuya && owners.iter().any(|(_, m)| m.tuya) {
            t.push(tokio::spawn(tuya::run(self.clone())));
        }
        if owners.iter().any(|(_, m)| !m.mqtt.is_empty()) {
            t.push(tokio::spawn(mqtt::run(self.clone())));
        }
        if owners.iter().any(|(_, m)| !m.bluetooth.is_empty()) {
            t.push(tokio::spawn(bluetooth::run(self.clone())));
        }
        let me = self.clone();
        t.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(SWEEP_EVERY).await;
                if me.store.lock().expire(Instant::now()) {
                    me.changed.notify_one();
                }
            }
        }));
        let me = self.clone();
        t.push(tokio::spawn(async move {
            loop {
                me.changed.notified().await;
                // Coalesce bursts (initial browse answers arrive together).
                tokio::time::sleep(Duration::from_millis(750)).await;
                let count = me.visible_count();
                me.hub.bus.fire(Event::new(EVENT_DISCOVERY_UPDATED, json!({ "count": count }), Context::new()));
            }
        }));
        tracing::info!("discovery started (mdns: {}, ssdp: {}, tuya passive: {})", self.cfg.mdns, self.cfg.ssdp, self.cfg.tuya);
    }

    pub fn shutdown(&self) {
        for t in self.tasks.lock().drain(..) {
            t.abort();
        }
    }

    /// Matchers of all built-in integrations and installed plugins.
    pub fn owners(&self) -> Vec<(Owner, Matchers)> {
        let mut v: Vec<(Owner, Matchers)> = self
            .integrations
            .list()
            .iter()
            .map(|i| (Owner { domain: i.domain().into(), name: i.name().into(), kind: "builtin" }, i.discovery()))
            .filter(|(_, m)| !m.is_empty())
            .collect();
        for (id, name, mut m) in self.plugins.discovery_matchers() {
            m.tuya = false;
            if !m.is_empty() {
                v.push((Owner { domain: id, name, kind: "plugin" }, m));
            }
        }
        v
    }

    /// Feed one match (from a watcher or a test).
    /// Development / demo aid: `ALFRED_DEV_DISCOVERY=<file.json>` adds the listed items as if a watcher had found
    /// them (`[{domain, unique_id, name, host, port?, options?, properties?}]`). Lets the setup flows be tried
    /// against local mock devices without touching the real network. Never set on real installs.
    fn load_dev_fixtures(&self) {
        let Ok(path) = std::env::var("ALFRED_DEV_DISCOVERY") else { return };
        let items: Vec<Value> = match std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str(&t)?)) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("discovery: ALFRED_DEV_DISCOVERY {path}: {e:#}");
                return;
            }
        };
        for it in items {
            let s = |k: &str| it.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            if s("domain").is_empty() || s("unique_id").is_empty() {
                continue;
            }
            let properties = it
                .get("properties")
                .and_then(Value::as_object)
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))).collect())
                .unwrap_or_default();
            self.upsert(Found {
                domain: s("domain"),
                unique_id: s("unique_id"),
                name: s("name"),
                host: s("host"),
                port: it.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()),
                source: Source::Mdns,
                properties,
                options: it.get("options").and_then(Value::as_object).cloned().unwrap_or_default(),
                aliases: vec![],
                ttl: None,
            });
        }
        tracing::warn!("discovery: loaded development fixtures from {path}");
    }

    pub fn upsert(&self, f: Found) {
        if self.store.lock().upsert(f, Instant::now()) {
            self.changed.notify_one();
        }
    }

    pub fn remove(&self, key: &str, src: Source) {
        if self.store.lock().remove_source(key, src) {
            self.changed.notify_one();
        }
    }

    /// Ask the active watchers to search now.
    pub fn rescan(&self) {
        self.scan.notify_one();
    }

    /// Tokens of configured entries / plugin options, per domain.
    fn configured_tokens(&self) -> HashMap<String, BTreeSet<String>> {
        let mut m: HashMap<String, BTreeSet<String>> = HashMap::new();
        for e in self.integrations.entries() {
            option_tokens(&e.options, m.entry(e.domain.clone()).or_default());
        }
        for p in self.plugins.list() {
            option_tokens(&p.options, m.entry(p.id.clone()).or_default());
        }
        m
    }

    fn owner_info(&self) -> HashMap<String, Owner> {
        let mut m: HashMap<String, Owner> = self
            .integrations
            .list()
            .iter()
            .map(|i| (i.domain().to_owned(), Owner { domain: i.domain().into(), name: i.name().into(), kind: "builtin" }))
            .collect();
        for p in self.plugins.list() {
            m.entry(p.id.clone()).or_insert(Owner { domain: p.id, name: p.name, kind: "plugin" });
        }
        m
    }

    /// Unconfigured, un-ignored discoveries.
    pub fn visible_count(&self) -> usize {
        let tokens = self.configured_tokens();
        let st = self.store.lock();
        st.items().filter(|it| !st.is_ignored(&it.found.key()) && !tokens.get(&it.found.domain).is_some_and(|t| is_configured(&it.found, t))).count()
    }

    /// Inbox for the API: unconfigured items (ignored ones flagged), newest first.
    pub fn list(&self) -> Vec<Value> {
        let tokens = self.configured_tokens();
        let owners = self.owner_info();
        let st = self.store.lock();
        let mut items: Vec<&Item> = st.items().filter(|it| !tokens.get(&it.found.domain).is_some_and(|t| is_configured(&it.found, t))).collect();
        items.sort_by(|a, b| b.first_seen.cmp(&a.first_seen).then_with(|| a.found.name.cmp(&b.found.name)));
        let mut out: Vec<Value> = items
            .into_iter()
            .map(|it| {
                let f = &it.found;
                let key = f.key();
                let o = owners.get(&f.domain);
                json!({
                    "id": key,
                    "domain": f.domain,
                    "integration": o.map(|o| o.name.as_str()).unwrap_or(f.domain.as_str()),
                    "kind": o.map(|o| o.kind).unwrap_or("builtin"),
                    "name": f.name,
                    "host": f.host,
                    "port": f.port,
                    "unique_id": f.unique_id,
                    "sources": it.sources.keys().collect::<Vec<_>>(),
                    "properties": f.properties,
                    "first_seen": it.first_seen,
                    "last_seen": it.last_seen,
                    "ignored": st.is_ignored(&key),
                })
            })
            .collect();
        // Ignored devices that are not currently seen stay listed so they can be un-ignored.
        for (key, ig) in &st.ignored {
            if st.get(key).is_none() {
                out.push(json!({ "id": key, "domain": ig.domain, "integration": owners.get(&ig.domain).map(|o| o.name.as_str()).unwrap_or(ig.domain.as_str()), "kind": owners.get(&ig.domain).map(|o| o.kind).unwrap_or("builtin"), "name": ig.name, "host": null, "port": null, "unique_id": key.split_once(':').map(|x| x.1).unwrap_or(key), "sources": [], "properties": {}, "first_seen": ig.at, "last_seen": null, "ignored": true }));
            }
        }
        out
    }

    fn persist_ignored(&self, ignored: &BTreeMap<String, Ignored>) -> Result<()> {
        self.hub.storage.set(K_IGNORED, ignored)
    }

    pub fn ignore(&self, key: &str) -> Result<()> {
        let snapshot = {
            let mut st = self.store.lock();
            st.ignore(key)?;
            st.ignored.clone()
        };
        self.persist_ignored(&snapshot)?;
        self.changed.notify_one();
        Ok(())
    }

    pub fn unignore(&self, key: &str) -> Result<()> {
        let snapshot = {
            let mut st = self.store.lock();
            if !st.unignore(key) {
                bail!("ignored discovery not found");
            }
            st.ignored.clone()
        };
        self.persist_ignored(&snapshot)?;
        self.changed.notify_one();
        Ok(())
    }

    /// Pre-filled config flow. Never creates anything: the UI shows the
    /// integration's form with these values and the admin submits it.
    pub fn flow(&self, key: &str) -> Result<Flow> {
        let f = self.store.lock().get(key).map(|it| it.found.clone()).ok_or_else(|| anyhow!("discovery not found"))?;
        if let Some(p) = self.plugins.info(&f.domain) {
            let mut options = p.options.clone();
            for (k, v) in f.options {
                options.insert(k, v);
            }
            return Ok(Flow { discovery_id: key.into(), domain: f.domain, kind: "plugin", title: p.name, options, entry_id: None });
        }
        let i = self.integrations.get(&f.domain).ok_or_else(|| anyhow!("integration {} not available", f.domain))?;
        let existing = self.integrations.entries().into_iter().find(|e| e.domain == f.domain);
        match existing {
            Some(e) if i.single_instance() => {
                if f.domain != "tuya" {
                    bail!("{} is already set up (single instance)", i.name());
                }
                let mut options = e.options.clone();
                tuya_merge_device(&mut options, &f)?;
                Ok(Flow { discovery_id: key.into(), domain: f.domain, kind: "builtin", title: e.title, options, entry_id: Some(e.entry_id) })
            }
            _ => Ok(Flow { discovery_id: key.into(), domain: f.domain.clone(), kind: "builtin", title: f.name.clone(), options: f.options, entry_id: None }),
        }
    }
}

/// Append a discovered Tuya device to an existing entry's `devices` option
/// (YAML/JSON text or array). The local key still has to be filled in.
pub fn tuya_merge_device(options: &mut Map<String, Value>, f: &Found) -> Result<()> {
    let dev = f.options.get("devices").and_then(|d| match d {
        Value::String(s) => serde_yaml_ng::from_str::<Vec<Value>>(s).ok().and_then(|v| v.into_iter().next()),
        Value::Array(a) => a.first().cloned(),
        _ => None,
    });
    let Some(dev) = dev else { bail!("nothing to add") };
    match options.get_mut("devices") {
        Some(Value::Array(a)) => a.push(dev),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let mut list: Vec<Value> = serde_yaml_ng::from_str(s).map_err(|e| anyhow!("existing devices option is not a YAML/JSON list: {e}"))?;
            list.push(dev);
            *s = serde_yaml_ng::to_string(&list)?;
        }
        _ => {
            options.insert("devices".into(), Value::String(serde_yaml_ng::to_string(&vec![dev])?));
        }
    }
    Ok(())
}

/// Aborts child tasks when the owning watcher task is aborted.
struct AbortOnDrop(Vec<JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}
