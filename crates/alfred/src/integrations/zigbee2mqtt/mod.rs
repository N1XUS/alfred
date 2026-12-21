//! Zigbee2MQTT bridge, layered on the MQTT integration's broker connection.
//!
//! Entities of Zigbee devices come from HA MQTT discovery (the `mqtt`
//! integration). This integration adds what ZHA users expect on top:
//! bridge health entities (state, coordinator, version, permit join),
//! bridge request services with request/response correlation through
//! `transaction` ids, registry info for devices from `bridge/devices`,
//! per-device link quality / battery / OTA state for the Zigbee panel, and
//! `bridge/event` (pairing) events.
//!
//! Topics (`<base>` = `zigbee2mqtt` by default, auto-detected from
//! `+/bridge/info` when not configured):
//! `<base>/bridge/{info,state,devices,event}`, `<base>/bridge/request/<path>`
//! → `<base>/bridge/response/<path>`, `<base>/<friendly_name>[/availability]`.

#[cfg(test)]
mod tests;

use super::{FnOwner, Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Event, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::{oneshot, Notify};

pub const DOMAIN: &str = "zigbee2mqtt";
/// `bridge/event` messages: `{type, data}` (device_joined, device_interview,
/// device_announce, device_leave).
pub const EVENT_Z2M_EVENT: &str = "zigbee2mqtt_event";
/// Bridge / device info changed (debounced). Data: `{}`.
pub const EVENT_Z2M_UPDATED: &str = "zigbee2mqtt_updated";
const MAX_EVENTS: usize = 50;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const NETWORKMAP_TIMEOUT: Duration = Duration::from_secs(180);

static ACTIVE: Lazy<Mutex<Option<Weak<Bridge>>>> = Lazy::new(Default::default);

/// The loaded bridge (single instance).
pub fn active() -> Option<Arc<Bridge>> {
    ACTIVE.lock().as_ref().and_then(Weak::upgrade)
}

/// Where requests go: the live MQTT connection, or a test sink.
pub type Publisher = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<()>> + Send + Sync>;

fn mqtt_publisher() -> Publisher {
    Arc::new(|topic: String, payload: String| {
        Box::pin(async move { crate::integrations::mqtt::publish(&topic, &payload, 1, false).await }) as BoxFuture<'static, Result<()>>
    })
}

#[derive(Default)]
struct State {
    info: Option<Value>,
    bridge_state: Option<String>,
    devices: Vec<Value>,
    /// friendly name → merged last state message.
    dev_state: HashMap<String, Map<String, Value>>,
    /// friendly name → "online" / "offline".
    avail: HashMap<String, String>,
    events: VecDeque<Value>,
    /// Local deadline when Z2M 1.x only reports `permit_join_timeout`.
    permit_end_local: Option<i64>,
}

struct Pending {
    path: String,
    tx: oneshot::Sender<Value>,
}

/// Entity ids of the bridge health entities.
#[derive(Default, Clone)]
pub struct BridgeEntities {
    pub state: Option<String>,
    pub coordinator: Option<String>,
    pub version: Option<String>,
    pub permit_join: Option<String>,
}

pub struct Bridge {
    hub: Arc<Hub>,
    base: Mutex<Option<String>>,
    frontend_url: Option<String>,
    timeout: Duration,
    publisher: Publisher,
    st: Mutex<State>,
    pending: Mutex<HashMap<String, Pending>>,
    seq: AtomicU64,
    session: u32,
    ents: Mutex<BridgeEntities>,
    dirty: Notify,
}

fn val_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Plain `online` or JSON `{"state": "online"}`.
fn state_word(payload: &str) -> String {
    match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(o)) => o.get("state").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
        _ => payload.trim().trim_matches('"').to_owned(),
    }
}

/// Registry id of a Zigbee device; matches what MQTT discovery creates from
/// Zigbee2MQTT's `zigbee2mqtt_<ieee>` identifier.
pub fn registry_device_id(ieee: &str) -> String {
    format!("mqtt_{}", crate::core::slugify(&format!("zigbee2mqtt_{ieee}")))
}

/// An http(s) address with a host (never `javascript:` / `data:` / …).
fn web_link(u: &str) -> bool {
    url::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https") && p.host_str().is_some_and(|h| !h.is_empty()))
}

impl Bridge {
    pub fn new(hub: Arc<Hub>, base: Option<String>, frontend_url: Option<String>, timeout: Duration, publisher: Publisher) -> Arc<Self> {
        Arc::new(Self {
            hub,
            base: Mutex::new(base),
            frontend_url: frontend_url.map(|u| u.trim_end_matches('/').to_owned()).filter(|u| !u.is_empty()),
            timeout,
            publisher,
            st: Mutex::new(State::default()),
            pending: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(1),
            session: rand::random(),
            ents: Mutex::new(BridgeEntities::default()),
            dirty: Notify::new(),
        })
    }

    pub fn base_topic(&self) -> Option<String> {
        self.base.lock().clone()
    }

    pub fn set_base(&self, base: &str) {
        *self.base.lock() = Some(base.trim_end_matches('/').to_owned());
    }

    pub fn set_entities(&self, e: BridgeEntities) {
        *self.ents.lock() = e;
        self.publish_entities();
    }

    fn version_major(&self) -> u64 {
        let st = self.st.lock();
        st.info.as_ref().and_then(|i| i.get("version")).and_then(Value::as_str).and_then(|v| v.split('.').next()?.parse().ok()).unwrap_or(2)
    }

    // ------------------------------------------------------------ incoming

    /// Feed one MQTT message (any topic; others than `<base>/...` are ignored).
    pub fn handle(&self, topic: &str, payload: &str) {
        let Some(base) = self.base_topic() else { return };
        let Some(rel) = topic.strip_prefix(&base).and_then(|r| r.strip_prefix('/')) else { return };
        if let Some(path) = rel.strip_prefix("bridge/response/") {
            self.on_response(path, payload);
            return;
        }
        let changed = match rel {
            "bridge/info" => {
                let Ok(v) = serde_json::from_str::<Value>(payload) else { return };
                let mut st = self.st.lock();
                st.permit_end_local = v.get("permit_join_timeout").and_then(Value::as_i64).filter(|t| *t > 0).map(|t| Utc::now().timestamp_millis() + t * 1000);
                st.info = Some(v);
                drop(st);
                self.publish_entities();
                self.sync_bridge_device();
                true
            }
            "bridge/state" => {
                self.st.lock().bridge_state = Some(state_word(payload));
                self.publish_entities();
                true
            }
            "bridge/devices" => {
                let Ok(Value::Array(devs)) = serde_json::from_str::<Value>(payload) else { return };
                self.st.lock().devices = devs;
                self.sync_registry();
                true
            }
            "bridge/event" => {
                let Ok(v) = serde_json::from_str::<Value>(payload) else { return };
                let ty = v.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
                let data = v.get("data").cloned().unwrap_or(Value::Null);
                {
                    let mut st = self.st.lock();
                    st.events.push_front(json!({ "time": Utc::now(), "type": ty, "data": data }));
                    st.events.truncate(MAX_EVENTS);
                }
                self.hub.bus.fire(Event::new(EVENT_Z2M_EVENT, json!({ "type": ty, "data": data }), Context::new()));
                true
            }
            r if r.starts_with("bridge/") => false,
            r => self.on_device_message(r, payload),
        };
        if changed {
            self.dirty.notify_one();
        }
    }

    fn known(&self, name: &str) -> bool {
        self.st.lock().devices.iter().any(|d| d.get("friendly_name").and_then(Value::as_str) == Some(name))
    }

    fn on_device_message(&self, rel: &str, payload: &str) -> bool {
        if let Some(name) = rel.strip_suffix("/availability") {
            if self.known(name) {
                self.st.lock().avail.insert(name.to_owned(), state_word(payload));
                return true;
            }
        }
        if !self.known(rel) {
            return false;
        }
        let Ok(Value::Object(o)) = serde_json::from_str::<Value>(payload) else { return false };
        let mut st = self.st.lock();
        let entry = st.dev_state.entry(rel.to_owned()).or_default();
        // Only what the panel shows; the full state lives in the entities.
        let mut changed = false;
        for k in ["linkquality", "battery", "last_seen", "update", "update_available"] {
            if let Some(v) = o.get(k) {
                if entry.get(k) != Some(v) {
                    entry.insert(k.to_owned(), v.clone());
                    changed = true;
                }
            }
        }
        changed
    }

    fn on_response(&self, path: &str, payload: &str) {
        let v: Value = serde_json::from_str(payload).unwrap_or_else(|_| json!({ "status": "ok", "data": payload }));
        let mut pending = self.pending.lock();
        let key = match v.get("transaction").and_then(val_str) {
            Some(t) => Some(t),
            // Old Zigbee2MQTT without transaction echo: oldest request on that path.
            None => pending.iter().filter(|(_, p)| p.path == path).map(|(k, _)| k.clone()).min(),
        };
        if let Some(p) = key.and_then(|k| pending.remove(&k)) {
            let _ = p.tx.send(v);
        }
        drop(pending);
        if path == "permit_join" || path == "device/rename" || path == "device/remove" {
            self.dirty.notify_one();
        }
    }

    // ------------------------------------------------------------ requests

    fn next_transaction(&self) -> String {
        format!("alfred-{:08x}-{}", self.session, self.seq.fetch_add(1, Ordering::Relaxed))
    }

    /// Send `<base>/bridge/request/<path>` and wait for the matching
    /// response (same `transaction`). Returns `data`, or Z2M's error.
    pub async fn request(&self, path: &str, payload: Value, timeout: Option<Duration>) -> Result<Value> {
        let base = self.base_topic().ok_or_else(|| anyhow!("Zigbee2MQTT bridge not found yet (no {}/bridge/info)", "<base>"))?;
        let txn = self.next_transaction();
        let mut obj = match payload {
            Value::Object(o) => o,
            Value::Null => Map::new(),
            other => {
                let mut m = Map::new();
                m.insert("value".into(), other);
                m
            }
        };
        obj.insert("transaction".into(), json!(txn));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(txn.clone(), Pending { path: path.to_owned(), tx });
        let topic = format!("{base}/bridge/request/{path}");
        if let Err(e) = (self.publisher)(topic, Value::Object(obj).to_string()).await {
            self.pending.lock().remove(&txn);
            return Err(e);
        }
        let wait = timeout.unwrap_or(self.timeout);
        let resp = match tokio::time::timeout(wait, rx).await {
            Ok(Ok(v)) => v,
            _ => {
                self.pending.lock().remove(&txn);
                bail!("Zigbee2MQTT did not answer {path} within {}s", wait.as_secs());
            }
        };
        if resp.get("status").and_then(Value::as_str) == Some("ok") {
            Ok(resp.get("data").cloned().unwrap_or(Value::Null))
        } else {
            bail!("{}", resp.get("error").and_then(Value::as_str).unwrap_or("Zigbee2MQTT request failed"))
        }
    }

    /// Open (or close with 0) the network for joining.
    pub async fn permit_join(&self, seconds: u64, device: Option<&str>) -> Result<Value> {
        let seconds = seconds.min(254);
        let mut p = json!({ "time": seconds });
        if self.version_major() < 2 {
            p["value"] = json!(seconds > 0);
        }
        if let Some(d) = device.filter(|d| !d.is_empty()) {
            p["device"] = json!(d);
        }
        self.request("permit_join", p, None).await
    }

    /// Number of requests waiting for a response.
    pub fn pending_count(&self) -> usize {
        self.pending.lock().len()
    }

    // ------------------------------------------------------------ entities / registry

    fn permit_end(&self, st: &State) -> Option<i64> {
        let info = st.info.as_ref()?;
        if !info.get("permit_join").and_then(Value::as_bool).unwrap_or(false) {
            return None;
        }
        info.get("permit_join_end").and_then(Value::as_i64).or(st.permit_end_local)
    }

    fn publish_entities(&self) {
        let e = self.ents.lock().clone();
        let st = self.st.lock();
        let info = st.info.clone().unwrap_or(Value::Null);
        let attrs = |name: &str, icon: &str| -> Attributes {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            a.insert("icon".into(), json!(icon));
            a
        };
        let mut out: Vec<(String, String, Attributes)> = vec![];
        if let Some(id) = e.state {
            let mut a = attrs("Zigbee2MQTT bridge state", "router-wireless");
            a.insert("device_class".into(), json!("enum"));
            a.insert("options".into(), json!(["online", "offline"]));
            a.insert("base_topic".into(), json!(self.base_topic()));
            out.push((id, st.bridge_state.clone().unwrap_or_else(|| "unknown".into()), a));
        }
        if let Some(id) = e.coordinator {
            let c = &info["coordinator"];
            let mut a = attrs("Zigbee2MQTT coordinator", "zigbee");
            a.insert("ieee_address".into(), c.get("ieee_address").cloned().unwrap_or(Value::Null));
            a.insert("revision".into(), json!(c.get("meta").and_then(|m| m.get("revision")).and_then(val_str)));
            a.insert("channel".into(), info["network"].get("channel").cloned().unwrap_or(Value::Null));
            a.insert("pan_id".into(), info["network"].get("pan_id").cloned().unwrap_or(Value::Null));
            out.push((id, c.get("type").and_then(val_str).unwrap_or_else(|| "unknown".into()), a));
        }
        if let Some(id) = e.version {
            let mut a = attrs("Zigbee2MQTT version", "information-outline");
            a.insert("commit".into(), info.get("commit").cloned().unwrap_or(Value::Null));
            out.push((id, info.get("version").and_then(val_str).unwrap_or_else(|| "unknown".into()), a));
        }
        if let Some(id) = e.permit_join {
            let end = self.permit_end(&st);
            let mut a = attrs("Zigbee2MQTT permit join", "link-plus");
            a.insert("permit_join_end".into(), json!(end));
            a.insert("ends_at".into(), json!(end.and_then(DateTime::<Utc>::from_timestamp_millis).map(|t| t.to_rfc3339())));
            let on = st.info.is_some() && info.get("permit_join").and_then(Value::as_bool).unwrap_or(false);
            let state = if st.info.is_none() {
                "unknown"
            } else if on {
                "on"
            } else {
                "off"
            };
            out.push((id, state.into(), a));
        }
        drop(st);
        for (id, s, a) in out {
            self.hub.set_state(&id, &s, a, Context::new());
        }
    }

    fn sync_bridge_device(&self) {
        let st = self.st.lock();
        let Some(info) = &st.info else { return };
        let model = info["coordinator"].get("type").and_then(val_str);
        let version = info.get("version").and_then(val_str);
        drop(st);
        self.hub.registry.update_device("zigbee2mqtt_bridge", |d| {
            d.model = model;
            d.sw_version = version;
        });
    }

    /// Registry: create devices Z2M knows but discovery didn't (yet)
    /// announce; fill manufacturer / model / firmware gaps of the others.
    fn sync_registry(&self) {
        let devices = self.st.lock().devices.clone();
        for d in devices.iter().filter(|d| d.get("type").and_then(Value::as_str) != Some("Coordinator")) {
            let Some(ieee) = d.get("ieee_address").and_then(Value::as_str) else { continue };
            let name = d.get("friendly_name").and_then(val_str).unwrap_or_else(|| ieee.to_owned());
            let def = d.get("definition");
            let vendor = def.and_then(|x| x.get("vendor")).and_then(val_str).or_else(|| d.get("manufacturer").and_then(val_str));
            let model = def.and_then(|x| x.get("model")).and_then(val_str).or_else(|| d.get("model_id").and_then(val_str));
            let fw = d.get("software_build_id").and_then(val_str);
            let id = registry_device_id(ieee);
            let found = self.hub.registry.update_device(&id, |r| {
                if r.manufacturer.is_none() {
                    r.manufacturer = vendor.clone();
                }
                if r.model.is_none() {
                    r.model = model.clone();
                }
                if fw.is_some() && r.sw_version != fw {
                    r.sw_version = fw.clone();
                }
            });
            if found.is_none() {
                self.hub.registry.upsert_device(Device {
                    id,
                    name,
                    manufacturer: vendor,
                    model,
                    sw_version: fw,
                    area_id: None,
                    platform: "mqtt".into(),
                    identifiers: vec![format!("zigbee2mqtt_{ieee}")],
                    ..Default::default()
                });
            }
        }
    }

    // ------------------------------------------------------------ API snapshot

    fn device_link(&self, st: &State, ieee: &str) -> Option<String> {
        self.frontend(st).map(|u| format!("{u}/#/device/{ieee}/info"))
    }

    /// The frontend address (setting, else what the bridge reports over MQTT): http(s) only,
    /// since the UI opens it as a link.
    fn frontend(&self, st: &State) -> Option<String> {
        let reported = || {
            let u = st.info.as_ref()?.get("config")?.get("frontend")?.get("url").and_then(val_str)?;
            Some(u.trim_end_matches('/').to_owned())
        };
        self.frontend_url.clone().filter(|u| web_link(u)).or_else(|| reported().filter(|u| web_link(u)))
    }

    /// The Zigbee panel's data (see docs/zigbee.md / the UI client).
    pub fn snapshot(&self) -> Value {
        let st = self.st.lock();
        let info = st.info.clone().unwrap_or(Value::Null);
        let c = &info["coordinator"];
        let bridge = json!({
            "base_topic": self.base_topic(),
            "state": st.bridge_state.clone().unwrap_or_else(|| "unknown".into()),
            "version": info.get("version").and_then(val_str),
            "commit": info.get("commit").and_then(val_str),
            "coordinator": {
                "type": c.get("type").and_then(val_str),
                "ieee_address": c.get("ieee_address").and_then(val_str),
                "revision": c.get("meta").and_then(|m| m.get("revision")).and_then(val_str),
            },
            "network": info.get("network").cloned().unwrap_or(Value::Null),
            "log_level": info.get("log_level").and_then(val_str),
            "permit_join": info.get("permit_join").and_then(Value::as_bool).unwrap_or(false),
            "permit_join_end": self.permit_end(&st),
            "restart_required": info.get("restart_required").and_then(Value::as_bool).unwrap_or(false),
            "frontend_url": self.frontend(&st),
        });
        let devices: Vec<Value> = st
            .devices
            .iter()
            .filter(|d| d.get("type").and_then(Value::as_str) != Some("Coordinator"))
            .map(|d| {
                let g = |k: &str| d.get(k).cloned().unwrap_or(Value::Null);
                let ieee = d.get("ieee_address").and_then(Value::as_str).unwrap_or_default();
                let name = d.get("friendly_name").and_then(Value::as_str).unwrap_or_default();
                let def = d.get("definition").cloned().unwrap_or(Value::Null);
                let s = st.dev_state.get(name);
                let sv = |k: &str| s.and_then(|m| m.get(k)).cloned().unwrap_or(Value::Null);
                let interview = d.get("interview_state").and_then(val_str).unwrap_or_else(|| {
                    if d.get("interviewing").and_then(Value::as_bool).unwrap_or(false) {
                        "IN_PROGRESS".into()
                    } else if d.get("interview_completed").and_then(Value::as_bool).unwrap_or(false) {
                        "SUCCESSFUL".into()
                    } else {
                        "PENDING".into()
                    }
                });
                let last_seen = match sv("last_seen") {
                    Value::Number(n) => n.as_i64().and_then(DateTime::<Utc>::from_timestamp_millis).map(|t| json!(t.to_rfc3339())).unwrap_or(Value::Null),
                    v => v,
                };
                let update = match sv("update") {
                    Value::Object(u) => Value::Object(u),
                    _ if sv("update_available") == json!(true) => json!({ "state": "available" }),
                    _ => Value::Null,
                };
                let dev_id = registry_device_id(ieee);
                let in_registry = self.hub.registry.device(&dev_id).is_some();
                let triggers: Vec<Value> = if in_registry {
                    crate::integrations::mqtt::device_triggers(&dev_id).into_iter().map(|t| json!({ "type": t["type"], "subtype": t["subtype"] })).collect()
                } else {
                    vec![]
                };
                json!({
                    "ieee_address": ieee,
                    "friendly_name": name,
                    "type": g("type"),
                    "network_address": g("network_address"),
                    "model": def.get("model").cloned().unwrap_or(Value::Null),
                    "vendor": def.get("vendor").cloned().unwrap_or(Value::Null),
                    "description": def.get("description").cloned().unwrap_or(Value::Null),
                    "model_id": g("model_id"),
                    "manufacturer": g("manufacturer"),
                    "power_source": g("power_source"),
                    "software_build_id": g("software_build_id"),
                    "date_code": g("date_code"),
                    "supported": d.get("supported").and_then(Value::as_bool).unwrap_or(!def.is_null()),
                    "disabled": d.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                    "interview_state": interview,
                    "lqi": sv("linkquality"),
                    "battery": sv("battery"),
                    "last_seen": last_seen,
                    "availability": st.avail.get(name),
                    "update": update,
                    "device_id": in_registry.then_some(dev_id),
                    "frontend_url": self.device_link(&st, ieee),
                    "triggers": triggers,
                })
            })
            .collect();
        json!({
            "configured": true,
            "mqtt_connected": crate::integrations::mqtt::is_connected(),
            "bridge": bridge,
            "devices": devices,
            "events": st.events.iter().cloned().collect::<Vec<_>>(),
        })
    }

    /// Diagnostics: the bridge snapshot plus counts that point at trouble.
    pub fn diagnostics(&self) -> Value {
        let mut v = self.snapshot();
        let devs = v["devices"].as_array().cloned().unwrap_or_default();
        let count = |f: &dyn Fn(&Value) -> bool| devs.iter().filter(|d| f(d)).count();
        v["summary"] = json!({
            "devices": devs.len(),
            "unsupported": count(&|d| d["supported"] == json!(false)),
            "offline": count(&|d| d["availability"] == json!("offline")),
            "not_interviewed": count(&|d| d["interview_state"] != json!("SUCCESSFUL")),
            "not_in_registry": count(&|d| d["device_id"].is_null()),
            "pending_requests": self.pending_count(),
        });
        v
    }

    /// Raw network map (`bridge/response/networkmap` `data.value`).
    pub async fn networkmap(&self, routes: bool) -> Result<Value> {
        let d = self.request("networkmap", json!({ "type": "raw", "routes": routes }), Some(NETWORKMAP_TIMEOUT)).await?;
        Ok(d.get("value").cloned().unwrap_or(d))
    }
}

/// Snapshot for the API (`configured: false` when not set up).
pub fn snapshot() -> Value {
    match active() {
        Some(b) => b.snapshot(),
        None => json!({ "configured": false, "mqtt_connected": crate::integrations::mqtt::is_connected(), "bridge": null, "devices": [], "events": [] }),
    }
}

// ---------------------------------------------------------------- services

fn device_arg(call: &ServiceCall) -> Result<String> {
    call.get_str("device")
        .or_else(|| call.get_str("id"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("device required (friendly name or IEEE address)"))
}

fn bool_arg(call: &ServiceCall, k: &str) -> Option<bool> {
    call.data.get(k).and_then(|v| v.as_bool().or_else(|| v.as_str().map(crate::template::truthy)))
}

fn obj_arg(call: &ServiceCall, k: &str) -> Result<Value> {
    match call.data.get(k) {
        Some(Value::Object(o)) => Ok(Value::Object(o.clone())),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s).or_else(|_| serde_yaml_ng::from_str::<Value>(s)) {
            Ok(v @ Value::Object(_)) => Ok(v),
            _ => bail!("{k} must be an object"),
        },
        _ => bail!("{k} required"),
    }
}

/// Build the bridge request (path, payload, wait for response) of a service.
pub fn service_request(service: &str, call: &ServiceCall) -> Result<(String, Value, Option<Duration>)> {
    let opt = |k: &str| call.data.get(k).filter(|v| !v.is_null()).cloned();
    let with_opts = |mut p: Value, keys: &[&str]| {
        for k in keys {
            if let Some(v) = opt(k) {
                p[*k] = v;
            }
        }
        p
    };
    Ok(match service {
        "rename" => {
            let to = call.get_str("name").or_else(|| call.get_str("to")).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("name required"))?;
            (
                "device/rename".into(),
                json!({ "from": device_arg(call)?, "to": to, "homeassistant_rename": bool_arg(call, "homeassistant_rename").unwrap_or(true) }),
                None,
            )
        }
        "remove" => (
            "device/remove".into(),
            json!({ "id": device_arg(call)?, "force": bool_arg(call, "force").unwrap_or(false), "block": bool_arg(call, "block").unwrap_or(false) }),
            Some(Duration::from_secs(60)),
        ),
        "reconfigure" => ("device/configure".into(), json!({ "id": device_arg(call)? }), Some(Duration::from_secs(60))),
        "interview" => ("device/interview".into(), json!({ "id": device_arg(call)? }), Some(Duration::from_secs(120))),
        "ota_check" => ("device/ota_update/check".into(), json!({ "id": device_arg(call)? }), Some(Duration::from_secs(120))),
        "ota_update" => ("device/ota_update/update".into(), json!({ "id": device_arg(call)? }), None),
        "set_options" => ("options".into(), json!({ "options": obj_arg(call, "options")? }), None),
        "device_options" => ("device/options".into(), json!({ "id": device_arg(call)?, "options": obj_arg(call, "options")? }), None),
        "bind" | "unbind" => {
            let from = call.get_str("from").or_else(|| call.get_str("device")).ok_or_else(|| anyhow!("from required"))?;
            let to = call.get_str("to").ok_or_else(|| anyhow!("to required"))?;
            (
                format!("device/{service}"),
                with_opts(json!({ "from": from, "to": to }), &["clusters", "from_endpoint", "to_endpoint", "skip_disable_reporting"]),
                Some(Duration::from_secs(60)),
            )
        }
        "group_add" => {
            let g = call.get_str("group").or_else(|| call.get_str("friendly_name")).ok_or_else(|| anyhow!("group required"))?;
            ("group/add".into(), with_opts(json!({ "friendly_name": g }), &["id"]), None)
        }
        "group_remove" => (
            "group/remove".into(),
            json!({ "id": call.get_str("group").ok_or_else(|| anyhow!("group required"))?, "force": bool_arg(call, "force").unwrap_or(false) }),
            None,
        ),
        "group_add_member" | "group_remove_member" => {
            let g = call.get_str("group").ok_or_else(|| anyhow!("group required"))?;
            let path = if service == "group_add_member" { "group/members/add" } else { "group/members/remove" };
            (path.into(), with_opts(json!({ "group": g, "device": device_arg(call)? }), &["endpoint", "skip_disable_reporting"]), None)
        }
        "health_check" => ("health_check".into(), json!({}), None),
        "restart" => ("restart".into(), json!({}), None),
        other => bail!("unknown zigbee2mqtt service {other}"),
    })
}

/// (service, name, description, fields)
fn service_specs() -> Vec<(&'static str, &'static str, &'static str, Value)> {
    let dev = json!({ "description": "Friendly name or IEEE address", "example": "Hallway motion", "required": true });
    vec![
        (
            "permit_join",
            "Permit join",
            "Allow new Zigbee devices to join (0 closes the network)",
            json!({ "duration": { "description": "Seconds (0-254)", "example": 254 }, "device": { "description": "Only through this router (optional)" } }),
        ),
        (
            "rename",
            "Rename device",
            "Rename a Zigbee device in Zigbee2MQTT",
            json!({ "device": dev, "name": { "description": "New friendly name", "required": true }, "homeassistant_rename": { "description": "Also rename its entities", "example": true } }),
        ),
        (
            "remove",
            "Remove device",
            "Remove a device from the network",
            json!({ "device": dev, "force": { "description": "Remove from the database even if the device does not answer", "example": false }, "block": { "description": "Block it from joining again", "example": false } }),
        ),
        ("reconfigure", "Reconfigure device", "Re-run the device's reporting / binding configuration", json!({ "device": dev })),
        ("interview", "Interview device", "Interview the device again", json!({ "device": dev })),
        ("ota_check", "Check for firmware update", "Ask the device's OTA server for a newer firmware", json!({ "device": dev })),
        ("ota_update", "Update firmware", "Start an OTA firmware update (progress shows on the device)", json!({ "device": dev })),
        (
            "set_options",
            "Set bridge options",
            "Change Zigbee2MQTT options (object merged into configuration.yaml)",
            json!({ "options": { "description": "Options object", "example": { "advanced": { "last_seen": "ISO_8601" } }, "required": true } }),
        ),
        (
            "device_options",
            "Set device options",
            "Change a device's options",
            json!({ "device": dev, "options": { "description": "Options object", "example": { "transition": 1 }, "required": true } }),
        ),
        (
            "bind",
            "Bind",
            "Bind a device's clusters to a device or group",
            json!({ "from": dev, "to": { "description": "Target device or group", "required": true }, "clusters": { "description": "Clusters (optional)", "example": ["genOnOff"] }, "from_endpoint": {}, "to_endpoint": {} }),
        ),
        (
            "unbind",
            "Unbind",
            "Remove a binding",
            json!({ "from": dev, "to": { "description": "Target device or group", "required": true }, "clusters": { "description": "Clusters (optional)" }, "from_endpoint": {}, "to_endpoint": {} }),
        ),
        (
            "group_add",
            "Create group",
            "Create a Zigbee group",
            json!({ "group": { "description": "Group friendly name", "required": true }, "id": { "description": "Group id (optional)" } }),
        ),
        (
            "group_remove",
            "Delete group",
            "Delete a Zigbee group",
            json!({ "group": { "description": "Group friendly name or id", "required": true }, "force": {} }),
        ),
        ("group_add_member", "Add to group", "Add a device to a group", json!({ "group": { "required": true }, "device": dev, "endpoint": {} })),
        ("group_remove_member", "Remove from group", "Remove a device from a group", json!({ "group": { "required": true }, "device": dev, "endpoint": {} })),
        (
            "networkmap",
            "Network map",
            "Return Zigbee2MQTT's raw network map (can take a minute)",
            json!({ "routes": { "description": "Include routing tables", "example": false } }),
        ),
        ("health_check", "Health check", "Ask Zigbee2MQTT whether it is healthy", json!({})),
        ("restart", "Restart Zigbee2MQTT", "Restart the Zigbee2MQTT process", json!({})),
    ]
}

fn bridge_or_err() -> Result<Arc<Bridge>> {
    active().ok_or_else(|| anyhow!("Zigbee2MQTT is not set up"))
}

/// Run a zigbee2mqtt service (shared by the service registry and tests).
pub async fn run_service(b: &Bridge, service: &str, call: &ServiceCall) -> Result<Value> {
    match service {
        "permit_join" => {
            let secs = call.get_f64("duration").or_else(|| call.get_f64("time")).unwrap_or(254.0).clamp(0.0, 254.0) as u64;
            b.permit_join(secs, call.get_str("device")).await
        }
        "networkmap" => b.networkmap(bool_arg(call, "routes").unwrap_or(false)).await,
        "ota_update" => {
            // Z2M answers when the update finished (minutes); don't block the caller.
            let (path, payload, _) = service_request(service, call)?;
            let base = b.base_topic().ok_or_else(|| anyhow!("Zigbee2MQTT bridge not found yet"))?;
            let mut payload = payload;
            payload["transaction"] = json!(b.next_transaction());
            (b.publisher)(format!("{base}/bridge/request/{path}"), payload.to_string()).await?;
            Ok(json!({ "started": true }))
        }
        s => {
            let (path, payload, timeout) = service_request(s, call)?;
            b.request(&path, payload, timeout).await
        }
    }
}

// ---------------------------------------------------------------- integration

/// Clears [`ACTIVE`] when the entry unloads (its tasks are aborted).
struct Guard(Arc<Bridge>);

impl Drop for Guard {
    fn drop(&mut self) {
        let mut a = ACTIVE.lock();
        if a.as_ref().is_some_and(|w| w.ptr_eq(&Arc::downgrade(&self.0))) {
            *a = None;
        }
    }
}

pub struct Zigbee2Mqtt;

const META: Meta = Meta::new(DOMAIN, "Zigbee2MQTT", "Zigbee through a Zigbee2MQTT bridge (needs the MQTT integration on the same broker): bridge health, permit join, device management, OTA and the Zigbee panel.").single();

#[async_trait]
impl Integration for Zigbee2Mqtt {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "base_topic": { "type": "string", "title": "Base topic (empty = auto-detect)", "default": "zigbee2mqtt" },
                "frontend_url": { "type": "string", "title": "Zigbee2MQTT frontend URL", "format": "uri", "examples": ["http://192.168.1.20:8080"] },
                "request_timeout": { "type": "integer", "title": "Request timeout (seconds)", "default": 10 }
            }
        })
    }
    async fn diagnostics(&self, _hub: &Arc<Hub>, _entry: &super::ConfigEntry) -> Result<Value> {
        Ok(active().map_or_else(snapshot, |b| b.diagnostics()))
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        crate::discovery::Matchers {
            mqtt: vec![crate::discovery::MqttMatcher::new("+/bridge/info")
                .unique_id("{topic:0}")
                .title("Zigbee2MQTT ({topic:0})")
                .prefill("base_topic", "{topic:0}")
                .property("version", "{json:version}")
                .property("coordinator", "{json:coordinator.type}")],
            ..Default::default()
        }
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let base = ctx.opt_str("base_topic").map(|b| b.trim().trim_end_matches('/').to_owned()).filter(|b| !b.is_empty());
        if let Some(b) = &base {
            if b.contains(['+', '#']) {
                bail!("base_topic must not contain wildcards");
            }
        }
        let timeout = ctx.opt_f64("request_timeout").filter(|t| *t > 0.0).map(|t| Duration::from_secs_f64(t.min(600.0))).unwrap_or(DEFAULT_TIMEOUT);
        let bridge = Bridge::new(ctx.hub.clone(), base.clone(), ctx.opt_str("frontend_url"), timeout, mqtt_publisher());
        *ACTIVE.lock() = Some(Arc::downgrade(&bridge));

        let device = Device {
            id: "zigbee2mqtt_bridge".into(),
            name: "Zigbee2MQTT Bridge".into(),
            manufacturer: Some("Zigbee2MQTT".into()),
            model: None,
            sw_version: None,
            area_id: None,
            platform: DOMAIN.into(),
            identifiers: vec!["zigbee2mqtt_bridge".into()],
            ..Default::default()
        };
        let w = Arc::downgrade(&bridge);
        // Opening the network is an admin action, whatever the caller's scope (#1).
        let permit_owner: Arc<dyn EntityOwner> = Arc::new(crate::core::services::AdminOnlyOwner(Arc::new(FnOwner {
            name: DOMAIN.into(),
            f: move |_hub: Arc<Hub>, call: ServiceCall| {
                let w = w.clone();
                async move {
                    let b = w.upgrade().ok_or_else(|| anyhow!("Zigbee2MQTT not loaded"))?;
                    let on = match call.service.as_str() {
                        "turn_on" => true,
                        "turn_off" => false,
                        "toggle" => !b.st.lock().info.as_ref().and_then(|i| i.get("permit_join")).and_then(Value::as_bool).unwrap_or(false),
                        s => bail!("switch.{s} not supported"),
                    };
                    b.permit_join(if on { 254 } else { 0 }, None).await?;
                    Ok(Value::Null)
                }
            },
        })));
        let ents = BridgeEntities {
            state: Some(ctx.add_entity("bridge_state", "sensor", "Zigbee2MQTT bridge state", Some(device.clone()), None, None)),
            coordinator: Some(ctx.add_entity("coordinator", "sensor", "Zigbee2MQTT coordinator", Some(device.clone()), None, None)),
            version: Some(ctx.add_entity("version", "sensor", "Zigbee2MQTT version", Some(device.clone()), None, None)),
            permit_join: Some(ctx.add_entity("permit_join", "switch", "Zigbee2MQTT permit join", Some(device), None, Some(permit_owner))),
        };
        bridge.set_entities(ents);

        // Every bridge service is admin-only (the default): they pair, remove and
        // reflash devices; set_options rewrites configuration.yaml (MQTT server and
        // credentials, frontend auth).
        for (svc, name, desc, fields) in service_specs() {
            ctx.add_service(
                DOMAIN,
                svc,
                name,
                desc,
                fields,
                crate::service_fn!(|_hub, call| {
                    let b = bridge_or_err()?;
                    let svc = call.service.clone();
                    run_service(&b, &svc, &call).await
                }),
            );
        }

        // Debounced "updated" event for the panel.
        let b = bridge.clone();
        ctx.spawn(async move {
            loop {
                b.dirty.notified().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
                b.hub.bus.fire(Event::new(EVENT_Z2M_UPDATED, json!({}), Context::new()));
            }
        });

        let guard = Guard(bridge);
        ctx.spawn(async move {
            let b = &guard.0;
            let base = match b.base_topic() {
                Some(base) => base,
                None => {
                    let mut l = crate::integrations::mqtt::listen("+/bridge/info");
                    loop {
                        let Some(m) = l.rx.recv().await else { return };
                        if let Some(base) = m.topic.strip_suffix("/bridge/info") {
                            tracing::info!("zigbee2mqtt: found bridge at base topic '{base}'");
                            break base.to_owned();
                        }
                    }
                }
            };
            b.set_base(&base);
            b.publish_entities();
            let mut l = crate::integrations::mqtt::listen(&format!("{base}/#"));
            while let Some(m) = l.rx.recv().await {
                b.handle(&m.topic, &m.payload);
            }
        });
        Ok(())
    }
}
