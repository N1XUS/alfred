//! Bluetooth LE (HA's `bluetooth` stack, passive side).
//!
//! Sources ("scanners") push [`Advertisement`]s into the per-hub [`Manager`]:
//! the local adapter (Linux kernel mgmt socket, see [`local`]) and ESPHome
//! Bluetooth proxies (`integrations::esphome::ble_proxy`). The manager keeps a
//! device table deduplicated by address (per-source RSSI, the best source wins
//! with hysteresis, stale devices time out) and fans advertisements out to
//! subscribers: the discovery watcher (static [`BluetoothMatcher`]s → the
//! "Discovered" inbox) and the device integrations (BTHome, Xiaomi, Govee,
//! SwitchBot, iBeacon, Inkbird, ThermoBeacon; [`devices`]), which parse the
//! payloads with [`parsers`].
//!
//! Everything is passive: no GATT connections (see docs/bluetooth.md).

pub mod adv;
pub mod ccm;
pub mod devices;
pub mod local;
#[cfg(any(target_os = "linux", test))]
pub mod mgmt;
pub mod parsers;
#[cfg(test)]
mod tests;

pub use adv::{compact_mac, mac_from_u64, normalize_mac, normalize_uuid, uuid16, Advertisement};

use crate::core::Hub;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// A device not heard from by any scanner for this long is dropped.
pub const DEVICE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The preferred source changes when its last advertisement is older than this …
pub const SOURCE_STALE: Duration = Duration::from_secs(60);
/// … or another source hears the device this much louder (dB).
pub const RSSI_SWITCH_THRESHOLD: i16 = 16;
const HISTORY: usize = 20;
const MAX_DEVICES: usize = 2048;

/// Static matcher (HA's manifest `bluetooth` matchers). Every given field must match.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BluetoothMatcher {
    /// Local name; a trailing `*` makes it a prefix match.
    pub local_name: Option<String>,
    pub manufacturer_id: Option<u16>,
    /// Manufacturer data must start with these bytes (needs `manufacturer_id`).
    pub manufacturer_data_start: Option<Vec<u8>>,
    /// Advertised service UUID (16-bit "fcd2" or full form).
    pub service_uuid: Option<String>,
    /// Service data UUID.
    pub service_data_uuid: Option<String>,
    pub connectable: Option<bool>,
}

impl BluetoothMatcher {
    pub fn service_data(u: u16) -> Self {
        Self { service_data_uuid: Some(uuid16(u)), ..Default::default() }
    }
    pub fn manufacturer(id: u16) -> Self {
        Self { manufacturer_id: Some(id), ..Default::default() }
    }
    pub fn local_name(n: &str) -> Self {
        Self { local_name: Some(n.into()), ..Default::default() }
    }
    pub fn with_data_start(mut self, d: &[u8]) -> Self {
        self.manufacturer_data_start = Some(d.to_vec());
        self
    }
    pub fn with_service_uuid(mut self, u: u16) -> Self {
        self.service_uuid = Some(uuid16(u));
        self
    }

    pub fn matches(&self, a: &Advertisement) -> bool {
        if self.local_name.is_none() && self.manufacturer_id.is_none() && self.service_uuid.is_none() && self.service_data_uuid.is_none() {
            return false;
        }
        if let Some(n) = &self.local_name {
            let Some(name) = &a.name else { return false };
            let ok = match n.strip_suffix('*') {
                Some(p) => name.starts_with(p),
                None => name == n,
            };
            if !ok {
                return false;
            }
        }
        if let Some(id) = self.manufacturer_id {
            let Some(d) = a.manufacturer_data.get(&id) else { return false };
            if self.manufacturer_data_start.as_ref().is_some_and(|s| !d.starts_with(s)) {
                return false;
            }
        }
        if let Some(u) = &self.service_uuid {
            if !a.service_uuids.contains(&normalize_uuid(u)) {
                return false;
            }
        }
        if let Some(u) = &self.service_data_uuid {
            if !a.service_data.contains_key(&normalize_uuid(u)) {
                return false;
            }
        }
        self.connectable != Some(true) || a.connectable
    }
}

// ---------------------------------------------------------------- scanners

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Slots {
    pub free: u32,
    pub limit: u32,
}

/// One advertisement source.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Scanner {
    pub id: String,
    pub name: String,
    /// "local" | "esphome_proxy".
    pub kind: &'static str,
    /// "scanning" | "starting" | "idle" | "failed" | "disconnected" | "unsupported".
    pub state: &'static str,
    /// "passive" | "active".
    pub mode: Option<&'static str>,
    pub error: Option<String>,
    pub connectable: bool,
    pub advertisements: u64,
    pub last_seen: Option<DateTime<Utc>>,
    pub slots: Option<Slots>,
    pub features: Vec<&'static str>,
    pub address: Option<String>,
}

impl Scanner {
    pub fn new(id: &str, name: &str, kind: &'static str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
            state: "starting",
            mode: None,
            error: None,
            connectable: false,
            advertisements: 0,
            last_seen: None,
            slots: None,
            features: vec![],
            address: None,
        }
    }
}

// ---------------------------------------------------------------- device table

#[derive(Debug, Clone)]
pub struct SourceSeen {
    pub rssi: i16,
    pub last: Instant,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct HistoryItem {
    pub at: DateTime<Utc>,
    pub adv: Advertisement,
}

/// One device as seen by all scanners.
#[derive(Debug, Clone)]
pub struct SeenDevice {
    /// Merged advertisement data (latest values per field).
    pub adv: Advertisement,
    /// Preferred source (scanner id).
    pub best: String,
    pub sources: BTreeMap<String, SourceSeen>,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    last: Instant,
    pub history: VecDeque<HistoryItem>,
}

impl SeenDevice {
    pub fn rssi(&self) -> i16 {
        self.sources.get(&self.best).map(|s| s.rssi).unwrap_or(self.adv.rssi)
    }
}

/// Pure device table (time is passed in, so it is easy to test).
#[derive(Default)]
pub struct Table {
    pub devices: HashMap<String, SeenDevice>,
}

impl Table {
    /// Record an advertisement. Returns whether it should be dispatched to
    /// subscribers: only advertisements from the device's preferred source
    /// are, so a device heard by three proxies is processed once.
    pub fn ingest(&mut self, a: &Advertisement, now: Instant, at: DateTime<Utc>) -> bool {
        if !self.devices.contains_key(&a.address) && self.devices.len() >= MAX_DEVICES {
            // Make room: drop the device heard least recently.
            if let Some(k) = self.devices.iter().min_by_key(|(_, d)| d.last).map(|(k, _)| k.clone()) {
                self.devices.remove(&k);
            }
        }
        let seen = SourceSeen { rssi: a.rssi, last: now, at };
        let d = self.devices.entry(a.address.clone()).or_insert_with(|| SeenDevice {
            adv: Advertisement { address: a.address.clone(), ..Default::default() },
            best: a.source.clone(),
            sources: BTreeMap::new(),
            first_seen: at,
            last_seen: at,
            last: now,
            history: VecDeque::new(),
        });
        let dispatch = if d.best == a.source {
            true
        } else {
            match d.sources.get(&d.best) {
                None => true,
                Some(b) => now.saturating_duration_since(b.last) > SOURCE_STALE || a.rssi > b.rssi + RSSI_SWITCH_THRESHOLD,
            }
        };
        d.sources.insert(a.source.clone(), seen);
        d.last = now;
        d.last_seen = at;
        d.history.push_front(HistoryItem { at, adv: a.clone() });
        d.history.truncate(HISTORY);
        if dispatch {
            d.best.clone_from(&a.source);
            d.adv.merge(a);
        } else {
            // Keep payload fields fresh, but the preferred source's RSSI.
            let rssi = d.adv.rssi;
            let src = d.adv.source.clone();
            d.adv.merge(a);
            d.adv.rssi = rssi;
            d.adv.source = src;
        }
        dispatch
    }

    /// Drop stale sources and devices. Returns removed addresses.
    pub fn expire(&mut self, now: Instant, timeout: Duration) -> Vec<String> {
        let mut gone = vec![];
        self.devices.retain(|addr, d| {
            d.sources.retain(|_, s| now.saturating_duration_since(s.last) <= timeout);
            if d.sources.is_empty() {
                gone.push(addr.clone());
                return false;
            }
            if !d.sources.contains_key(&d.best) {
                // Fall back to the loudest remaining source.
                if let Some((k, s)) = d.sources.iter().max_by_key(|(_, s)| s.rssi) {
                    d.best = k.clone();
                    d.adv.rssi = s.rssi;
                }
            }
            true
        });
        gone
    }

    /// Forget everything a scanner contributed (scanner removed).
    pub fn remove_source(&mut self, source: &str) {
        for d in self.devices.values_mut() {
            d.sources.remove(source);
        }
        self.expire(Instant::now(), Duration::MAX);
    }
}

// ---------------------------------------------------------------- manager

/// Per-hub Bluetooth manager.
pub struct Manager {
    table: Mutex<Table>,
    scanners: Mutex<BTreeMap<String, Scanner>>,
    tx: broadcast::Sender<Arc<Advertisement>>,
}

impl Default for Manager {
    fn default() -> Self {
        Self { table: Mutex::new(Table::default()), scanners: Mutex::new(BTreeMap::new()), tx: broadcast::channel(1024).0 }
    }
}

impl Manager {
    /// Feed one advertisement from a scanner.
    pub fn ingest(&self, a: Advertisement) {
        let at = Utc::now();
        if let Some(s) = self.scanners.lock().get_mut(&a.source) {
            s.advertisements += 1;
            s.last_seen = Some(at);
            if s.state == "starting" {
                s.state = "scanning";
            }
        }
        let dispatch = self.table.lock().ingest(&a, Instant::now(), at);
        if dispatch {
            let _ = self.tx.send(Arc::new(a));
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Advertisement>> {
        self.tx.subscribe()
    }

    pub fn register_scanner(&self, s: Scanner) {
        self.scanners.lock().insert(s.id.clone(), s);
    }

    pub fn update_scanner(&self, id: &str, f: impl FnOnce(&mut Scanner)) {
        if let Some(s) = self.scanners.lock().get_mut(id) {
            f(s);
        }
    }

    pub fn remove_scanner(&self, id: &str) {
        self.scanners.lock().remove(id);
        self.table.lock().remove_source(id);
    }

    pub fn scanners(&self) -> Vec<Scanner> {
        self.scanners.lock().values().cloned().collect()
    }

    pub fn scanner(&self, id: &str) -> Option<Scanner> {
        self.scanners.lock().get(id).cloned()
    }

    pub fn devices(&self) -> Vec<SeenDevice> {
        self.table.lock().devices.values().cloned().collect()
    }

    pub fn device(&self, address: &str) -> Option<SeenDevice> {
        let a = normalize_mac(address)?;
        self.table.lock().devices.get(&a).cloned()
    }

    /// Last merged advertisement of a device (for integrations starting up).
    pub fn last_advertisement(&self, address: &str) -> Option<Advertisement> {
        self.device(address).map(|d| d.adv)
    }

    pub fn expire(&self) {
        self.table.lock().expire(Instant::now(), DEVICE_TIMEOUT);
    }

    /// Devices each scanner currently hears.
    pub fn device_counts(&self) -> HashMap<String, usize> {
        let mut m = HashMap::new();
        for d in self.table.lock().devices.values() {
            for s in d.sources.keys() {
                *m.entry(s.clone()).or_insert(0) += 1;
            }
        }
        m
    }
}

static MANAGERS: Mutex<Vec<(Weak<Hub>, Arc<Manager>)>> = Mutex::new(Vec::new());

/// The Bluetooth manager of a hub (created on first use; one per hub so
/// parallel tests stay isolated).
pub fn manager(hub: &Arc<Hub>) -> Arc<Manager> {
    let mut v = MANAGERS.lock();
    v.retain(|(h, _)| h.strong_count() > 0);
    if let Some((_, m)) = v.iter().find(|(h, _)| h.as_ptr() == Arc::as_ptr(hub)) {
        return m.clone();
    }
    let m = Arc::new(Manager::default());
    v.push((Arc::downgrade(hub), m.clone()));
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        let w = Arc::downgrade(&m);
        rt.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(m) = w.upgrade() else { return };
                m.expire();
            }
        });
    }
    m
}

/// Domains whose matchers match an advertisement.
pub fn matched_domains(owners: &[(crate::discovery::Owner, crate::discovery::Matchers)], a: &Advertisement) -> Vec<String> {
    owners.iter().filter(|(_, m)| m.bluetooth.iter().any(|b| b.matches(a))).map(|(o, _)| o.domain.clone()).collect()
}

/// Discovery items for one advertisement. Built-in domains with a parser
/// must also recognise the payload (rejects e.g. Xiaomi devices that are not
/// sensors).
pub fn discover(owners: &[(crate::discovery::Owner, crate::discovery::Matchers)], a: &Advertisement) -> Vec<crate::discovery::Found> {
    use crate::discovery::{Found, Source};
    let mut out = vec![];
    for (owner, m) in owners {
        if !m.bluetooth.iter().any(|b| b.matches(a)) {
            continue;
        }
        let desc = match parsers::describe(&owner.domain, a) {
            Some(Some(d)) => d,
            Some(None) => continue,
            None => parsers::Describe { title: a.name.clone().unwrap_or_else(|| format!("{} {}", owner.name, &a.address[9..])), ..Default::default() },
        };
        let mut properties = BTreeMap::new();
        properties.insert("address".to_owned(), a.address.clone());
        if let Some(model) = &desc.model {
            properties.insert("model".into(), model.clone());
        }
        if desc.encrypted {
            properties.insert("encrypted".into(), "yes".into());
        }
        let mut options = serde_json::Map::new();
        let (uid, host) = match &desc.unique_id {
            Some(u) => (u.clone(), u.clone()),
            None => {
                options.insert("address".into(), json!(a.address));
                (compact_mac(&a.address), a.address.to_ascii_lowercase())
            }
        };
        options.insert("name".into(), json!(desc.title));
        out.push(Found {
            domain: owner.domain.clone(),
            unique_id: uid.clone(),
            name: desc.title,
            host: host.clone(),
            port: None,
            source: Source::Bluetooth,
            properties,
            options,
            aliases: vec![host, uid],
            ttl: Some(DEVICE_TIMEOUT),
        });
    }
    out
}

/// API: one device as JSON.
pub fn device_json(d: &SeenDevice, scanners: &BTreeMap<String, Scanner>) -> Value {
    let name_of = |id: &str| scanners.get(id).map(|s| s.name.clone()).unwrap_or_else(|| id.to_owned());
    let mut m = d.adv.data_json();
    m.insert("address".into(), json!(d.adv.address));
    m.insert("name".into(), json!(d.adv.name));
    m.insert("rssi".into(), json!(d.rssi()));
    m.insert("source".into(), json!(d.best));
    m.insert("source_name".into(), json!(name_of(&d.best)));
    m.insert(
        "sources".into(),
        json!(d.sources.iter().map(|(k, s)| json!({"source": k, "name": name_of(k), "rssi": s.rssi, "last_seen": s.at})).collect::<Vec<_>>()),
    );
    m.insert("first_seen".into(), json!(d.first_seen));
    m.insert("last_seen".into(), json!(d.last_seen));
    m.insert("connectable".into(), json!(d.adv.connectable));
    m.insert("tx_power".into(), json!(d.adv.tx_power));
    Value::Object(m)
}

pub fn history_json(d: &SeenDevice) -> Value {
    json!(d
        .history
        .iter()
        .map(|h| {
            let mut m = h.adv.data_json();
            m.insert("time".into(), json!(h.at));
            m.insert("source".into(), json!(h.adv.source));
            m.insert("rssi".into(), json!(h.adv.rssi));
            Value::Object(m)
        })
        .collect::<Vec<_>>())
}

/// Built-in Bluetooth integrations (registered in `integrations::builtin`).
pub fn integrations() -> Vec<Arc<dyn crate::integrations::Integration>> {
    devices::integrations()
}
