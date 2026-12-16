//! Z-Wave via zwave-js-server (HA `zwave_js`): a WebSocket client; the Z-Wave
//! stack itself (node.js zwave-js + the USB stick) runs in the server, so the
//! hub stays small (fine for a Pi 2).
//!
//! - Protocol: server greets with `{type: "version", minSchemaVersion,
//!   maxSchemaVersion, …}`; we negotiate the schema with `initialize`
//!   (`set_api_schema` on old servers), then `start_listening` returns the full
//!   state (controller + nodes + values). After that node / controller events
//!   keep the model current.
//! - Entities: values mapped through [`discovery`] (switch, dimmer light /
//!   cover / fan by device class, color, sensors with device + state class for
//!   the Energy page, notification binary sensors, lock, climate, battery,
//!   garage door, siren). One device per node (manufacturer / model /
//!   firmware). Dead nodes and a disconnected server → unavailable.
//! - Events: Central Scene etc. value notifications fire
//!   `zwave_js_value_notification`, Notification CC events `zwave_js_notification`
//!   (HA's event shapes).
//! - Services: `zwave_js.set_config_parameter`, `refresh_value`, `ping`,
//!   `set_value`, `multicast_set_value`, `invoke_cc_api`.
//! - Controller actions (inclusion with S2 grant / DSK PIN, exclusion, route
//!   rebuild, remove failed node, node config parameters) go through the
//!   admin-only panel API (`/api/zwave_js/{entry_id}/…`), see [`panel`].
//! - Reconnects with backoff; a stopped server logs once.

pub mod discovery;
pub mod inclusion;
pub mod model;
#[cfg(test)]
mod tests;

use super::wsrpc::{self, args, Backoff, Client, Incoming, Protocol};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Context, EntityOwner, Event, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use discovery::Spec;
use inclusion::Inclusion;
use model::{Change, Network, Node, NodeStatus, ValueId};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::Notify;

pub const DOMAIN: &str = "zwave_js";
/// Oldest schema we speak (zwave-js-server ≥ 1.24) / newest we know.
pub const MIN_SCHEMA: u64 = 26;
pub const MAX_SCHEMA: u64 = 35;
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const SET_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub const EVENT_VALUE_NOTIFICATION: &str = "zwave_js_value_notification";
pub const EVENT_NOTIFICATION: &str = "zwave_js_notification";

// ------------------------------------------------------------------ protocol

pub struct ZwaveProto;

impl Protocol for ZwaveProto {
    fn request(&self, id: &str, command: &str, a: Map<String, Value>) -> Value {
        let mut m = a;
        m.insert("messageId".into(), json!(id));
        m.insert("command".into(), json!(command));
        Value::Object(m)
    }
    fn classify(&self, msg: Value) -> Incoming {
        match msg.get("type").and_then(Value::as_str) {
            Some("result") => {
                let id = msg.get("messageId").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).unwrap_or_default();
                let result = if msg.get("success").and_then(Value::as_bool).unwrap_or(false) {
                    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                } else {
                    Err(result_error(&msg))
                };
                Incoming::Result { id, result }
            }
            Some("event") => Incoming::Event(msg.get("event").cloned().unwrap_or(Value::Null)),
            _ => Incoming::Other(msg),
        }
    }
}

/// Error text of a failed result (`errorCode` + zwave-js message when present).
pub fn result_error(msg: &Value) -> String {
    let code = msg.get("errorCode").and_then(Value::as_str).unwrap_or("error");
    let detail = msg.get("zwaveErrorMessage").or_else(|| msg.get("message")).or_else(|| msg.get("args").and_then(|a| a.get("message"))).and_then(Value::as_str);
    match detail {
        Some(d) => format!("{code}: {d}"),
        None => code.to_owned(),
    }
}

/// Pick the schema to use from the server's `version` message.
pub fn negotiate_schema(version: &Value) -> Result<u64> {
    if version.get("type").and_then(Value::as_str) != Some("version") {
        bail!("not a zwave-js-server (unexpected greeting)");
    }
    let smin = version.get("minSchemaVersion").and_then(Value::as_u64).unwrap_or(0);
    let smax = version.get("maxSchemaVersion").and_then(Value::as_u64).unwrap_or(0);
    let schema = smax.min(MAX_SCHEMA);
    if schema < MIN_SCHEMA || schema < smin {
        let sv = version.get("serverVersion").and_then(Value::as_str).unwrap_or("?");
        bail!("zwave-js-server {sv} speaks schema {smin}..{smax}, Alfred needs {MIN_SCHEMA}..{MAX_SCHEMA}: update the server (or Alfred)");
    }
    Ok(schema)
}

/// `SetValueResult` (schema ≥ 29: `{result: {status}}`, older: `{success}`).
pub fn set_value_ok(r: &Value) -> Result<()> {
    if let Some(st) = r.get("result").and_then(|x| x.get("status")).and_then(Value::as_i64) {
        return match st {
            1 | 254 | 255 => Ok(()),
            0 => bail!("the device does not support this value"),
            3 => bail!("endpoint not found"),
            4 => bail!("not implemented"),
            5 => bail!("invalid value{}", r["result"].get("message").and_then(Value::as_str).map(|m| format!(": {m}")).unwrap_or_default()),
            _ => bail!("the device rejected the command{}", r["result"].get("message").and_then(Value::as_str).map(|m| format!(": {m}")).unwrap_or_default()),
        };
    }
    if r.get("success").and_then(Value::as_bool) == Some(false) {
        bail!("the device rejected the command");
    }
    Ok(())
}

// ------------------------------------------------------------------ runtime

#[derive(Debug, Clone)]
struct EntRef {
    node_id: u32,
    spec: Spec,
}

#[derive(Default)]
struct Inner {
    connected: bool,
    error: Option<String>,
    version: Value,
    schema: u64,
    net: Network,
    /// entity_id → entity.
    ents: BTreeMap<String, EntRef>,
    inclusion: Inclusion,
    heal_active: bool,
    heal_progress: BTreeMap<u32, String>,
}

impl Inner {
    fn node_entities(&self, node_id: u32) -> Vec<String> {
        self.ents.iter().filter(|(_, e)| e.node_id == node_id).map(|(id, _)| id.clone()).collect()
    }
}

pub struct Runtime {
    hub: Arc<Hub>,
    pub entry_id: String,
    url: String,
    me: Weak<Runtime>,
    alive: AtomicBool,
    client: Mutex<Option<Arc<Client>>>,
    inner: Mutex<Inner>,
    wake: Notify,
}

static RUNTIMES: Lazy<Mutex<Vec<Weak<Runtime>>>> = Lazy::new(|| Mutex::new(vec![]));

/// Running entries of `hub`.
fn runtimes(hub: &Arc<Hub>) -> Vec<Arc<Runtime>> {
    let mut g = RUNTIMES.lock();
    g.retain(|w| w.strong_count() > 0);
    g.iter().filter_map(Weak::upgrade).filter(|r| Arc::ptr_eq(&r.hub, hub) && r.alive.load(Ordering::Relaxed)).collect()
}

fn runtime(hub: &Arc<Hub>, entry_id: &str) -> Result<Arc<Runtime>> {
    runtimes(hub).into_iter().find(|r| r.entry_id == entry_id).ok_or_else(|| anyhow!("Z-Wave entry not found or not loaded"))
}

fn owner_name(entry_id: &str) -> String {
    format!("{DOMAIN}:{entry_id}")
}

struct ZwOwner(Weak<Runtime>);

#[async_trait]
impl EntityOwner for ZwOwner {
    fn owner_name(&self) -> String {
        self.0.upgrade().map(|r| owner_name(&r.entry_id)).unwrap_or_else(|| format!("{DOMAIN}:gone"))
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let rt = self.0.upgrade().ok_or_else(|| anyhow!("Z-Wave entry unloaded"))?;
        for id in &call.entity_ids {
            rt.entity_service(id, &call.service, &call.data).await?;
        }
        Ok(Value::Null)
    }
}

/// Marks entities unavailable and drops owners when the run task ends (unload).
struct Guard(Arc<Runtime>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.alive.store(false, Ordering::Relaxed);
        let ids: Vec<String> = self.0.inner.lock().ents.keys().cloned().collect();
        for id in ids {
            self.0.hub.services.remove_owner(&id);
            if let Some(s) = self.0.hub.states.get(&id) {
                self.0.hub.set_state(&id, STATE_UNAVAILABLE, s.attributes, Context::new());
            }
        }
    }
}

fn device_id(home: u64, node: u32) -> String {
    format!("zwave_js_{home}_{node}")
}

impl Runtime {
    fn client(&self) -> Result<Arc<Client>> {
        self.client.lock().clone().filter(|c| !c.is_closed()).ok_or_else(|| anyhow!("not connected to zwave-js-server"))
    }

    async fn call(&self, command: &str, a: Map<String, Value>) -> Result<Value> {
        self.client()?.call(command, a, CALL_TIMEOUT).await
    }

    fn schema(&self) -> u64 {
        self.inner.lock().schema
    }

    // ---------------- entities

    /// Register a node's device + entities (after the dump, `node added`, or
    /// when its values change shape) and publish their states.
    fn sync_node(&self, node_id: u32) {
        let (node, home, old) = {
            let inner = self.inner.lock();
            let Some(n) = inner.net.nodes.get(&node_id) else { return };
            (n.clone(), inner.net.home_id.unwrap_or(0), inner.node_entities(node_id))
        };
        let specs = discovery::discover(&node);
        let hub = &self.hub;
        let dev = if node.is_controller {
            None
        } else {
            let mut model = node.product_label.clone();
            if !node.product_description.is_empty() && !model.is_empty() && node.product_description != model {
                model = format!("{} ({model})", node.product_description);
            }
            let existing = hub.registry.device(&device_id(home, node_id));
            Some(hub.registry.upsert_device(Device {
                id: device_id(home, node_id),
                name: node.display_name(),
                manufacturer: Some(node.manufacturer.clone()).filter(|m| !m.is_empty()),
                model: Some(model).filter(|m| !m.is_empty()),
                sw_version: Some(node.firmware_version.clone()).filter(|v| !v.is_empty()),
                area_id:
                    existing.and_then(|d| d.area_id).or_else(|| Some(node.location.trim()).filter(|l| !l.is_empty()).map(|l| hub.registry.ensure_area(l).id)),
                platform: DOMAIN.into(),
                identifiers: vec![format!("{home}-{node_id}")],
                ..Default::default()
            }))
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(ZwOwner(self.me.clone()));
        let mut now: BTreeMap<String, EntRef> = BTreeMap::new();
        for spec in specs {
            let uid = format!("{home}.{node_id}.{}.{}", spec.key, spec.domain);
            let is_new = hub.registry.entity_by_unique_id(DOMAIN, &uid).is_none();
            let id = hub.register_entity(DOMAIN, Some(&uid), spec.domain, &spec.name, dev.as_ref().map(|d| d.id.clone()), None, Some(owner.clone()));
            if is_new && matches!(spec.kind, discovery::Kind::EnumSensor) && spec.name.to_ascii_lowercase().contains("alarm") {
                // Raw "Alarm" variables are noise by default (as in HA).
                hub.registry.update_entity(&id, |e| e.disabled = true);
            }
            now.insert(id, EntRef { node_id, spec });
        }
        // While a node is (re-)interviewing its values come and go (fresh driver cache, re-interview,
        // value_removed); keep entities that vanished (unavailable) and only prune once it is ready.
        let prune = node.ready;
        {
            let mut inner = self.inner.lock();
            let stale: Vec<(String, EntRef)> = if prune {
                vec![]
            } else {
                inner.ents.iter().filter(|(id, e)| e.node_id == node_id && !now.contains_key(*id)).map(|(id, e)| (id.clone(), e.clone())).collect()
            };
            inner.ents.retain(|_, e| e.node_id != node_id);
            inner.ents.extend(now.clone());
            inner.ents.extend(stale);
        }
        if prune {
            for id in old.iter().filter(|id| !now.contains_key(*id)) {
                hub.services.remove_owner(id);
                hub.states.remove(id, Context::new());
                hub.registry.remove_entity(id);
            }
        }
        self.publish_node(node_id);
    }

    fn remove_node(&self, node_id: u32) {
        let ids = {
            let mut inner = self.inner.lock();
            inner.net.nodes.remove(&node_id);
            let ids = inner.node_entities(node_id);
            inner.ents.retain(|_, e| e.node_id != node_id);
            ids
        };
        for id in ids {
            self.hub.services.remove_owner(&id);
            self.hub.states.remove(&id, Context::new());
            self.hub.registry.remove_entity(&id);
        }
    }

    fn publish_node(&self, node_id: u32) {
        let out: Vec<(String, String, crate::core::Attributes)> = {
            let inner = self.inner.lock();
            let node = inner.net.nodes.get(&node_id);
            inner
                .ents
                .iter()
                .filter(|(_, e)| e.node_id == node_id)
                .map(|(id, e)| match node {
                    Some(n) if inner.connected && n.status != NodeStatus::Dead && n.values.contains_key(&e.spec.primary) => {
                        let (s, a) = discovery::render(n, &e.spec);
                        (id.clone(), s, a)
                    }
                    Some(n) => (id.clone(), STATE_UNAVAILABLE.to_owned(), discovery::render(n, &e.spec).1),
                    None => {
                        let mut a = crate::core::Attributes::new();
                        a.insert("friendly_name".into(), json!(e.spec.name));
                        (id.clone(), STATE_UNAVAILABLE.to_owned(), a)
                    }
                })
                .collect()
        };
        for (id, s, a) in out {
            self.hub.set_state(&id, &s, a, Context::new());
        }
    }

    fn publish_all(&self) {
        let ids: Vec<u32> = self.inner.lock().net.nodes.keys().copied().collect();
        for n in ids {
            self.publish_node(n);
        }
    }

    async fn set_value(&self, node_id: u32, sv: &discovery::SetValue) -> Result<()> {
        let mut a = args([("nodeId", json!(node_id)), ("valueId", sv.id.to_json()), ("value", sv.value.clone())]);
        if let Some(o) = &sv.options {
            a.insert("options".into(), o.clone());
        }
        let r = self.client()?.call("node.set_value", a, SET_TIMEOUT).await?;
        set_value_ok(&r)
    }

    async fn entity_service(&self, entity_id: &str, service: &str, data: &Map<String, Value>) -> Result<()> {
        let (node, spec) = {
            let inner = self.inner.lock();
            let e = inner.ents.get(entity_id).ok_or_else(|| anyhow!("{entity_id} is not a Z-Wave entity"))?;
            let n = inner.net.nodes.get(&e.node_id).ok_or_else(|| anyhow!("node {} is gone", e.node_id))?;
            if !inner.connected {
                bail!("not connected to zwave-js-server");
            }
            (n.clone(), e.spec.clone())
        };
        for sv in discovery::command(&node, &spec, service, data)? {
            self.set_value(node.node_id, &sv).await?;
        }
        Ok(())
    }

    // ---------------- events

    fn fire_value_notification(&self, node_id: u32, ev: &Value) {
        let a = ev.get("args").unwrap_or(&Value::Null);
        let (home, label, value) = {
            let inner = self.inner.lock();
            // Notification-only values (Central Scene) carry their metadata in the event.
            let z = ValueId::from_args(a).and_then(|id| inner.net.nodes.get(&node_id)?.values.get(&id.key()).cloned()).or_else(|| model::ZValue::from_json(a));
            let raw = a.get("value").cloned().unwrap_or(Value::Null);
            let label = z.as_ref().map(|z| z.label()).unwrap_or_else(|| a.get("propertyName").and_then(Value::as_str).unwrap_or_default().to_owned());
            let value = z.as_ref().and_then(|z| raw.as_i64().and_then(|r| z.state_label(r))).map(Value::String).unwrap_or_else(|| raw.clone());
            (inner.net.home_id.unwrap_or(0), label, value)
        };
        let data = json!({
            "domain": DOMAIN,
            "node_id": node_id,
            "home_id": home,
            "endpoint": a.get("endpoint").cloned().unwrap_or(json!(0)),
            "device_id": device_id(home, node_id),
            "command_class": a.get("commandClass"),
            "command_class_name": a.get("commandClassName"),
            "label": label,
            "property": a.get("property"),
            "property_name": a.get("propertyName"),
            "property_key": a.get("propertyKey"),
            "property_key_name": a.get("propertyKeyName"),
            "value": value,
            "value_raw": a.get("value"),
        });
        self.hub.bus.fire(Event::new(EVENT_VALUE_NOTIFICATION, data, Context::new()));
    }

    fn fire_notification(&self, node_id: u32, ev: &Value) {
        let home = self.inner.lock().net.home_id.unwrap_or(0);
        let a = ev.get("args").cloned().unwrap_or(Value::Null);
        let mut data = json!({
            "domain": DOMAIN,
            "node_id": node_id,
            "home_id": home,
            "endpoint": ev.get("endpointIndex").cloned().unwrap_or(json!(0)),
            "device_id": device_id(home, node_id),
            "command_class": ev.get("ccId"),
        });
        if let (Some(o), Value::Object(extra)) = (data.as_object_mut(), a) {
            for (k, v) in extra {
                let key = match k.as_str() {
                    "eventLabel" => "event_label".to_owned(),
                    other => other.to_owned(),
                };
                o.entry(key).or_insert(v);
            }
        }
        self.hub.bus.fire(Event::new(EVENT_NOTIFICATION, data, Context::new()));
    }

    fn handle_event(&self, ev: &Value) {
        let source = ev.get("source").and_then(Value::as_str).unwrap_or_default();
        let event = ev.get("event").and_then(Value::as_str).unwrap_or_default();
        match source {
            "node" => {
                let Some(node_id) = ev.get("nodeId").and_then(Value::as_u64).map(|n| n as u32) else { return };
                match event {
                    "value notification" => return self.fire_value_notification(node_id, ev),
                    "notification" => return self.fire_notification(node_id, ev),
                    _ => {}
                }
                let change = {
                    let mut inner = self.inner.lock();
                    match inner.net.nodes.get_mut(&node_id) {
                        Some(n) => n.apply(event, ev),
                        None => Change::None,
                    }
                };
                match change {
                    Change::None | Change::Info => {}
                    Change::Value(_) | Change::Status => self.publish_node(node_id),
                    Change::Structure => self.sync_node(node_id),
                }
            }
            "controller" => {
                let changed = self.inner.lock().inclusion.on_event(event, ev);
                if changed {
                    let st = serde_json::to_value(&self.inner.lock().inclusion).unwrap_or_default();
                    self.hub.bus.fire(Event::new("zwave_js_inclusion", json!({ "entry_id": self.entry_id, "inclusion": st }), Context::new()));
                }
                match event {
                    "node added" => {
                        if let Some(n) = ev.get("node").and_then(Node::from_json) {
                            let id = n.node_id;
                            self.inner.lock().net.nodes.insert(id, n);
                            self.sync_node(id);
                            tracing::info!("zwave_js: node {id} added");
                        }
                    }
                    "node removed" => {
                        if let Some(id) = ev.get("node").and_then(|n| n.get("nodeId")).and_then(Value::as_u64) {
                            self.remove_node(id as u32);
                            tracing::info!("zwave_js: node {id} removed");
                        }
                    }
                    "heal network progress" | "rebuild routes progress" => {
                        let mut inner = self.inner.lock();
                        inner.heal_active = true;
                        if let Some(p) = ev.get("progress").and_then(Value::as_object) {
                            inner.heal_progress = p.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str().unwrap_or_default().to_owned()))).collect();
                        }
                    }
                    "heal network done" | "rebuild routes done" => {
                        let mut inner = self.inner.lock();
                        inner.heal_active = false;
                        if let Some(p) = ev.get("result").and_then(Value::as_object) {
                            inner.heal_progress = p.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str().unwrap_or_default().to_owned()))).collect();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // ---------------- connection

    /// One connected session; returns when the connection drops.
    async fn session(&self) -> Result<()> {
        let (ws, version) = wsrpc::connect(&self.url, CONNECT_TIMEOUT).await?;
        let schema = negotiate_schema(&version)?;
        let (c, mut events, io) = Client::start(ws, Arc::new(ZwaveProto));
        let _io = AbortOnDrop(io);
        let ua = json!({ "alfred": env!("CARGO_PKG_VERSION") });
        if let Err(e) = c.call("initialize", args([("schemaVersion", json!(schema)), ("additionalUserAgent", ua)]), CALL_TIMEOUT).await {
            tracing::debug!("zwave_js: initialize failed ({e:#}), trying set_api_schema");
            c.call("set_api_schema", args([("schemaVersion", json!(schema))]), CALL_TIMEOUT).await?;
        }
        let r = c.call("start_listening", Map::new(), Duration::from_secs(120)).await?;
        let net = Network::from_state(r.get("state").unwrap_or(&Value::Null));
        let home = net.home_id;
        let node_ids: Vec<u32> = net.nodes.keys().copied().collect();
        {
            let mut inner = self.inner.lock();
            inner.connected = true;
            inner.error = None;
            inner.version = version.clone();
            inner.schema = schema;
            inner.net = net;
            inner.inclusion = Inclusion::Idle;
        }
        *self.client.lock() = Some(c.clone());
        if let Some(h) = home {
            let mut o = Map::new();
            o.insert("home_id".into(), json!(h.to_string()));
            let _ = super::tvcommon::persist_options(&self.hub, &self.entry_id, o);
        }
        // Nodes that vanished while we were away.
        let known: BTreeSet<u32> = self.inner.lock().ents.values().map(|e| e.node_id).collect();
        for n in known.iter().filter(|n| !node_ids.contains(n)) {
            self.remove_node(*n);
        }
        for n in &node_ids {
            self.sync_node(*n);
        }
        tracing::info!("zwave_js: connected to {} (schema {schema}, {} nodes)", self.url, node_ids.len());
        while let Some(ev) = events.recv().await {
            self.handle_event(&ev);
        }
        Ok(())
    }

    async fn run(self: Arc<Self>) {
        let _guard = Guard(self.clone());
        let mut backoff = Backoff::default();
        let mut logged = false;
        loop {
            let res = self.session().await;
            let was_up = self.client.lock().take().is_some();
            {
                let mut inner = self.inner.lock();
                inner.connected = false;
                inner.heal_active = false;
                if inner.inclusion.is_active() {
                    inner.inclusion = Inclusion::Failed { reason: "connection to the server lost".into() };
                }
                inner.error = Some(match &res {
                    Ok(()) => "connection closed by the server".into(),
                    Err(e) => format!("{e:#}"),
                });
            }
            self.publish_all();
            if was_up {
                backoff.reset();
                logged = false;
            }
            match &res {
                Err(e) if !logged => {
                    tracing::warn!("zwave_js: cannot reach {}: {e:#} (retrying quietly)", self.url);
                    logged = true;
                }
                Ok(()) if !logged => {
                    tracing::warn!("zwave_js: {} closed the connection (retrying quietly)", self.url);
                    logged = true;
                }
                Err(e) => tracing::debug!("zwave_js: {e:#}"),
                Ok(()) => {}
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff.next_delay()) => {}
                _ = self.wake.notified() => { backoff.reset(); }
            }
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// ------------------------------------------------------------------ panel API

fn node_json(n: &Node, home: u64, ents: &[String]) -> Value {
    json!({
        "node_id": n.node_id,
        "name": n.display_name(),
        "user_name": n.name,
        "location": n.location,
        "manufacturer": n.manufacturer,
        "product": n.product_description,
        "product_label": n.product_label,
        "firmware_version": n.firmware_version,
        "status": n.status.as_str(),
        "ready": n.ready,
        "interview_stage": n.interview_stage,
        "security": n.security(),
        "is_controller": n.is_controller,
        "is_listening": n.is_listening,
        "is_routing": n.is_routing,
        "device_class": n.device_class.generic,
        "device_id": if n.is_controller { Value::Null } else { json!(device_id(home, n.node_id)) },
        "entities": ents,
    })
}

/// Configuration CC parameters of a node.
pub fn config_params(n: &Node) -> Vec<Value> {
    n.values
        .values()
        .filter(|v| v.id.cc == model::CC_CONFIGURATION)
        .map(|v| {
            let states: Vec<Value> = v.states().into_iter().map(|(k, l)| json!({ "value": k, "label": l })).collect();
            json!({
                "key": v.id.key(),
                "parameter": v.id.property,
                "bitmask": v.id.property_key,
                "label": v.label(),
                "description": v.metadata.get("description"),
                "type": v.mtype(),
                "value": v.value,
                "min": v.min(),
                "max": v.max(),
                "default": v.metadata.get("default"),
                "unit": v.unit(),
                "writeable": v.writeable(),
                "readable": v.readable(),
                "states": states,
                "allow_manual_entry": v.metadata.get("allowManualEntry").and_then(Value::as_bool).unwrap_or(true),
            })
        })
        .collect()
}

fn node_arg(body: &Value) -> Result<u32> {
    body.get("node_id").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).map(|n| n as u32).ok_or_else(|| anyhow!("node_id is required"))
}

/// Find a configuration value by parameter number (+ bitmask) or label.
fn config_value<'a>(n: &'a Node, parameter: &Value, bitmask: Option<&Value>) -> Result<&'a model::ZValue> {
    let mask = bitmask.filter(|b| !b.is_null()).map(|b| match b {
        Value::String(s) if s.starts_with("0x") => i64::from_str_radix(s.trim_start_matches("0x"), 16).map(|x| json!(x)).unwrap_or(json!(s)),
        other => other.clone(),
    });
    let cfg = n.values.values().filter(|v| v.id.cc == model::CC_CONFIGURATION);
    let found = match parameter {
        Value::String(s) if s.parse::<i64>().is_err() => cfg.filter(|v| v.label().eq_ignore_ascii_case(s)).collect::<Vec<_>>(),
        p => {
            let num = p.as_i64().or_else(|| p.as_str()?.parse().ok()).ok_or_else(|| anyhow!("parameter must be a number or label"))?;
            cfg.filter(|v| v.id.property.as_i64() == Some(num) && mask.as_ref().is_none_or(|m| v.id.property_key.as_i64() == m.as_i64())).collect()
        }
    };
    match found.as_slice() {
        [] => bail!("node {} has no configuration parameter {parameter}", n.node_id),
        [one] => Ok(*one),
        many => many.iter().find(|v| v.id.property_key.is_null()).copied().ok_or_else(|| anyhow!("parameter {parameter} is partial: give a bitmask")),
    }
}

fn config_new_value(z: &model::ZValue, value: &Value) -> Result<Value> {
    let v = match value {
        Value::Number(_) => value.clone(),
        Value::Bool(b) => json!(*b as i64),
        Value::String(s) => match s.parse::<f64>() {
            Ok(n) => json!(n as i64),
            Err(_) => json!(z
                .states()
                .into_iter()
                .find(|(_, l)| l.eq_ignore_ascii_case(s))
                .map(|(k, _)| k)
                .ok_or_else(|| anyhow!("'{s}' is not an option of {}", z.label()))?),
        },
        _ => bail!("value is required"),
    };
    let n = v.as_f64().unwrap_or(0.0);
    if let (Some(lo), Some(hi)) = (z.min(), z.max()) {
        if n < lo || n > hi {
            bail!("{} must be between {lo} and {hi}", z.label());
        }
    }
    Ok(v)
}

/// Admin panel: `action` "" = overview; see the match for the rest.
pub async fn panel(hub: &Arc<Hub>, entry_id: &str, action: &str, body: Value) -> Result<Value> {
    let rt = runtime(hub, entry_id)?;
    let schema = rt.schema();
    match action {
        "" | "status" => {
            let inner = rt.inner.lock();
            let home = inner.net.home_id.unwrap_or(0);
            let nodes: Vec<Value> = inner.net.nodes.values().map(|n| node_json(n, home, &inner.node_entities(n.node_id))).collect();
            let c = &inner.net.controller;
            Ok(json!({
                "entry_id": rt.entry_id,
                "url": rt.url,
                "connected": inner.connected,
                "error": if inner.connected { None } else { inner.error.clone() },
                "server": {
                    "server_version": inner.version.get("serverVersion"),
                    "driver_version": inner.version.get("driverVersion"),
                    "schema": inner.schema,
                },
                "controller": {
                    "home_id": inner.net.home_id.map(|h| format!("{h:08x}")),
                    "own_node_id": inner.net.own_node_id,
                    "sdk_version": c.get("sdkVersion"),
                    "firmware_version": c.get("firmwareVersion"),
                    "manufacturer_id": c.get("manufacturerId"),
                    "product_id": c.get("productId"),
                    "rf_region": c.get("rfRegion"),
                    "supports_smart_start": c.get("supportsSmartStart").or_else(|| c.get("supportsTimers")).cloned().unwrap_or(json!(true)),
                },
                "inclusion": inner.inclusion,
                "heal": { "active": inner.heal_active, "progress": inner.heal_progress },
                "nodes": nodes,
            }))
        }
        "begin_inclusion" => {
            let name = body.get("strategy").and_then(Value::as_str).unwrap_or("default");
            let s = inclusion::strategy(name).ok_or_else(|| anyhow!("unknown strategy '{name}' (default, s2, s0, insecure)"))?;
            let mut opts = json!({ "strategy": s });
            if s == 0 && body.get("force_security").and_then(Value::as_bool) == Some(true) {
                opts["forceSecurity"] = json!(true);
            }
            let r = rt.call("controller.begin_inclusion", args([("options", opts)])).await?;
            if r.get("success").and_then(Value::as_bool) == Some(false) {
                bail!("the controller refused to start inclusion (busy?)");
            }
            let st = { rt.inner.lock().inclusion.clone() };
            if !matches!(st, Inclusion::Including { .. }) {
                rt.inner.lock().inclusion = Inclusion::Including { strategy: name.into() };
            }
            Ok(json!(rt.inner.lock().inclusion))
        }
        "stop_inclusion" => {
            let st = rt.inner.lock().inclusion.clone();
            if matches!(st, Inclusion::GrantSecurityClasses { .. } | Inclusion::ValidateDsk { .. }) {
                let _ = rt.call("controller.cancel_secure_bootstrap_s2", Map::new()).await;
            }
            let _ = rt.call("controller.stop_inclusion", Map::new()).await;
            rt.inner.lock().inclusion = Inclusion::Idle;
            Ok(json!(Inclusion::Idle))
        }
        "grant_security_classes" => {
            let classes: Vec<i64> =
                body.get("security_classes").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
            let csa = body.get("client_side_auth").and_then(Value::as_bool).unwrap_or(false);
            rt.inner.lock().inclusion.check_grant(&classes).map_err(|e| anyhow!(e))?;
            rt.call("controller.grant_security_classes", args([("inclusionGrant", json!({ "securityClasses": classes, "clientSideAuth": csa }))])).await?;
            let mut inner = rt.inner.lock();
            if matches!(inner.inclusion, Inclusion::GrantSecurityClasses { .. }) {
                inner.inclusion = Inclusion::Securing;
            }
            Ok(json!(inner.inclusion))
        }
        "validate_dsk" => {
            let pin = body.get("pin").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            rt.inner.lock().inclusion.check_pin(&pin).map_err(|e| anyhow!(e))?;
            rt.call("controller.validate_dsk_and_enter_pin", args([("pin", json!(pin))])).await?;
            let mut inner = rt.inner.lock();
            if matches!(inner.inclusion, Inclusion::ValidateDsk { .. }) {
                inner.inclusion = Inclusion::Securing;
            }
            Ok(json!(inner.inclusion))
        }
        "provision_smart_start" => {
            let qr = body
                .get("qr")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|q| q.starts_with("90") && q.len() >= 52 && q.chars().all(|c| c.is_ascii_digit()))
                .ok_or_else(|| anyhow!("not a Z-Wave SmartStart QR code (90… digits)"))?;
            rt.call("controller.provision_smart_start_node", args([("entry", json!(qr))])).await?;
            Ok(json!({}))
        }
        "reset_inclusion" => {
            let mut inner = rt.inner.lock();
            if !inner.inclusion.is_active() {
                inner.inclusion = Inclusion::Idle;
            }
            Ok(json!(inner.inclusion))
        }
        "begin_exclusion" => {
            let r = rt.call("controller.begin_exclusion", Map::new()).await?;
            if r.get("success").and_then(Value::as_bool) == Some(false) {
                bail!("the controller refused to start exclusion (busy?)");
            }
            rt.inner.lock().inclusion = Inclusion::Excluding;
            Ok(json!(Inclusion::Excluding))
        }
        "stop_exclusion" => {
            let _ = rt.call("controller.stop_exclusion", Map::new()).await;
            rt.inner.lock().inclusion = Inclusion::Idle;
            Ok(json!(Inclusion::Idle))
        }
        "heal_network" | "rebuild_routes" => {
            let cmd = if schema >= 32 { "controller.begin_rebuilding_routes" } else { "controller.begin_healing_network" };
            rt.call(cmd, Map::new()).await?;
            let mut inner = rt.inner.lock();
            inner.heal_active = true;
            inner.heal_progress.clear();
            Ok(json!({ "active": true }))
        }
        "stop_heal_network" | "stop_rebuild_routes" => {
            let cmd = if schema >= 32 { "controller.stop_rebuilding_routes" } else { "controller.stop_healing_network" };
            rt.call(cmd, Map::new()).await?;
            rt.inner.lock().heal_active = false;
            Ok(json!({ "active": false }))
        }
        "heal_node" | "rebuild_node_routes" => {
            let n = node_arg(&body)?;
            let cmd = if schema >= 32 { "controller.rebuild_node_routes" } else { "controller.heal_node" };
            let r = rt.client()?.call(cmd, args([("nodeId", json!(n))]), Duration::from_secs(120)).await?;
            Ok(json!({ "success": r.get("success").and_then(Value::as_bool).unwrap_or(true) }))
        }
        "remove_failed_node" => {
            let n = node_arg(&body)?;
            rt.client()?.call("controller.remove_failed_node", args([("nodeId", json!(n))]), Duration::from_secs(60)).await?;
            rt.remove_node(n);
            Ok(json!({}))
        }
        "refresh_node" | "reinterview_node" => {
            rt.call("node.refresh_info", args([("nodeId", json!(node_arg(&body)?))])).await?;
            Ok(json!({}))
        }
        "ping_node" => {
            let r = rt.call("node.ping", args([("nodeId", json!(node_arg(&body)?))])).await?;
            Ok(json!({ "responded": r.get("responded").and_then(Value::as_bool).unwrap_or(false) }))
        }
        "rename_node" => {
            let n = node_arg(&body)?;
            if let Some(name) = body.get("name").and_then(Value::as_str) {
                rt.call("node.set_name", args([("nodeId", json!(n)), ("name", json!(name.trim())), ("updateCC", json!(true))])).await?;
            }
            if let Some(loc) = body.get("location").and_then(Value::as_str) {
                rt.call("node.set_location", args([("nodeId", json!(n)), ("location", json!(loc.trim())), ("updateCC", json!(true))])).await?;
            }
            {
                let mut inner = rt.inner.lock();
                if let Some(node) = inner.net.nodes.get_mut(&n) {
                    if let Some(name) = body.get("name").and_then(Value::as_str) {
                        node.name = name.trim().to_owned();
                    }
                    if let Some(loc) = body.get("location").and_then(Value::as_str) {
                        node.location = loc.trim().to_owned();
                    }
                }
            }
            rt.sync_node(n);
            Ok(json!({}))
        }
        "get_config" => {
            let n = node_arg(&body)?;
            let inner = rt.inner.lock();
            let node = inner.net.nodes.get(&n).ok_or_else(|| anyhow!("node {n} not found"))?;
            Ok(json!({ "node_id": n, "status": node.status.as_str(), "params": config_params(node) }))
        }
        "set_config" => {
            let n = node_arg(&body)?;
            let (id, value) = {
                let inner = rt.inner.lock();
                let node = inner.net.nodes.get(&n).ok_or_else(|| anyhow!("node {n} not found"))?;
                let z = config_value(node, body.get("parameter").unwrap_or(&Value::Null), body.get("bitmask"))?;
                if !z.writeable() {
                    bail!("{} is read-only", z.label());
                }
                (z.id.clone(), config_new_value(z, body.get("value").unwrap_or(&Value::Null))?)
            };
            rt.set_value(n, &discovery::SetValue { id, value, options: None }).await?;
            Ok(json!({}))
        }
        "reconnect" => {
            rt.wake.notify_one();
            Ok(json!({}))
        }
        other => bail!("unknown Z-Wave action '{other}'"),
    }
}

// ------------------------------------------------------------------ services

/// Nodes targeted by a domain service call: entities / devices (resolved by
/// the hub into entity ids) and/or `node_id` (+ `entry_id` with several entries).
/// (entry runtime, node id, targeted entity ids of that node).
type NodeTarget = (Arc<Runtime>, u32, Vec<String>);

fn targets(hub: &Arc<Hub>, call: &ServiceCall) -> Result<Vec<NodeTarget>> {
    let rts = runtimes(hub);
    let mut out: Vec<NodeTarget> = vec![];
    let mut add = |rt: &Arc<Runtime>, node: u32, ent: Option<String>| match out.iter_mut().find(|(r, n, _)| Arc::ptr_eq(r, rt) && *n == node) {
        Some((_, _, ents)) => ents.extend(ent),
        None => out.push((rt.clone(), node, ent.into_iter().collect())),
    };
    for id in &call.entity_ids {
        let hit = rts.iter().find_map(|rt| rt.inner.lock().ents.get(id).map(|e| (rt.clone(), e.node_id)));
        match hit {
            Some((rt, node)) => add(&rt, node, Some(id.clone())),
            None => bail!("{id} is not a Z-Wave entity"),
        }
    }
    let nodes: Vec<u32> = match call.data.get("node_id") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).map(|n| n as u32).collect(),
        Some(v) => v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| vec![n as u32]).unwrap_or_default(),
        None => vec![],
    };
    if !nodes.is_empty() {
        let rt = match call.data.get("entry_id").and_then(Value::as_str) {
            Some(e) => rts.iter().find(|r| r.entry_id == e).cloned().ok_or_else(|| anyhow!("Z-Wave entry {e} not loaded"))?,
            None if rts.len() == 1 => rts[0].clone(),
            None if rts.is_empty() => bail!("no Z-Wave entry is loaded"),
            None => bail!("several Z-Wave entries: give entry_id"),
        };
        for n in nodes {
            if !rt.inner.lock().net.nodes.contains_key(&n) {
                bail!("node {n} not found");
            }
            add(&rt, n, None);
        }
    }
    if out.is_empty() {
        bail!("target a Z-Wave entity / device or give node_id");
    }
    Ok(out)
}

fn value_id_from(data: &Map<String, Value>, endpoint: u16) -> Result<ValueId> {
    let cc =
        data.get("command_class").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("command_class is required"))? as u16;
    let prop = data.get("property").cloned().filter(|p| !p.is_null()).ok_or_else(|| anyhow!("property is required"))?;
    let prop = match prop {
        Value::String(s) => s.parse::<i64>().map(|n| json!(n)).unwrap_or(json!(s)),
        p => p,
    };
    let key = match data.get("property_key").cloned().unwrap_or(Value::Null) {
        Value::String(s) => s.parse::<i64>().map(|n| json!(n)).unwrap_or(json!(s)),
        k => k,
    };
    Ok(ValueId::new(cc, endpoint, prop, key))
}

fn endpoint_of(data: &Map<String, Value>) -> u16 {
    data.get("endpoint").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0) as u16
}

async fn domain_service(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    let d = &call.data;
    match call.service.as_str() {
        "set_config_parameter" => {
            let param = d.get("parameter").cloned().ok_or_else(|| anyhow!("parameter is required"))?;
            let value = d.get("value").cloned().ok_or_else(|| anyhow!("value is required"))?;
            for (rt, node, _) in targets(&hub, &call)? {
                let (id, v) = {
                    let inner = rt.inner.lock();
                    let n = inner.net.nodes.get(&node).ok_or_else(|| anyhow!("node {node} not found"))?;
                    let z = config_value(n, &param, d.get("bitmask"))?;
                    (z.id.clone(), config_new_value(z, &value)?)
                };
                rt.set_value(node, &discovery::SetValue { id, value: v, options: None }).await?;
            }
            Ok(Value::Null)
        }
        "refresh_value" => {
            let all = d.get("refresh_all_values").and_then(Value::as_bool).unwrap_or(false);
            for (rt, node, ents) in targets(&hub, &call)? {
                if all || ents.is_empty() {
                    rt.call("node.refresh_values", args([("nodeId", json!(node))])).await?;
                    continue;
                }
                let ids: Vec<ValueId> = {
                    let inner = rt.inner.lock();
                    ents.iter()
                        .filter_map(|e| inner.ents.get(e))
                        .filter_map(|e| inner.net.nodes.get(&node)?.values.get(&e.spec.primary).map(|z| z.id.clone()))
                        .collect()
                };
                for id in ids {
                    rt.call("node.poll_value", args([("nodeId", json!(node)), ("valueId", id.to_json())])).await?;
                }
            }
            Ok(Value::Null)
        }
        "ping" => {
            let mut out = Map::new();
            for (rt, node, _) in targets(&hub, &call)? {
                let r = rt.call("node.ping", args([("nodeId", json!(node))])).await?;
                out.insert(node.to_string(), json!(r.get("responded").and_then(Value::as_bool).unwrap_or(false)));
            }
            Ok(Value::Object(out))
        }
        "set_value" => {
            let value = d.get("value").cloned().ok_or_else(|| anyhow!("value is required"))?;
            let id = value_id_from(d, endpoint_of(d))?;
            let opts = d.get("options").filter(|o| o.is_object()).cloned();
            let wait = d.get("wait_for_result").and_then(Value::as_bool).unwrap_or(true);
            for (rt, node, _) in targets(&hub, &call)? {
                let sv = discovery::SetValue { id: id.clone(), value: value.clone(), options: opts.clone() };
                if wait {
                    rt.set_value(node, &sv).await?;
                } else {
                    tokio::spawn(async move {
                        if let Err(e) = rt.set_value(node, &sv).await {
                            tracing::warn!("zwave_js.set_value on node {node}: {e:#}");
                        }
                    });
                }
            }
            Ok(Value::Null)
        }
        "multicast_set_value" => {
            let value = d.get("value").cloned().ok_or_else(|| anyhow!("value is required"))?;
            let id = value_id_from(d, endpoint_of(d))?;
            let broadcast = d.get("broadcast").and_then(Value::as_bool).unwrap_or(false);
            let mut a = args([("valueId", id.to_json()), ("value", value)]);
            if let Some(o) = d.get("options").filter(|o| o.is_object()) {
                a.insert("options".into(), o.clone());
            }
            if broadcast {
                let rts = runtimes(&hub);
                let rt = match d.get("entry_id").and_then(Value::as_str) {
                    Some(e) => rts.into_iter().find(|r| r.entry_id == e),
                    None => rts.into_iter().next(),
                }
                .ok_or_else(|| anyhow!("no Z-Wave entry is loaded"))?;
                let r = rt.client()?.call("broadcast_node.set_value", a, Duration::from_secs(65)).await?;
                set_value_ok(&r)?;
                return Ok(Value::Null);
            }
            let t = targets(&hub, &call)?;
            let rt = t[0].0.clone();
            if t.iter().any(|(r, _, _)| !Arc::ptr_eq(r, &rt)) {
                bail!("multicast targets must belong to one Z-Wave network");
            }
            let nodes: Vec<u32> = t.iter().map(|(_, n, _)| *n).collect();
            if nodes.len() < 2 {
                bail!("multicast needs at least two nodes (use set_value for one)");
            }
            a.insert("nodeIDs".into(), json!(nodes));
            let r = rt.client()?.call("multicast_group.set_value", a, Duration::from_secs(65)).await?;
            set_value_ok(&r)?;
            Ok(Value::Null)
        }
        "invoke_cc_api" => {
            let cc =
                d.get("command_class").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("command_class is required"))?;
            let method = d.get("method_name").and_then(Value::as_str).ok_or_else(|| anyhow!("method_name is required"))?;
            let params = match d.get("parameters") {
                Some(Value::Array(a)) => a.clone(),
                Some(Value::Null) | None => vec![],
                Some(v) => vec![v.clone()],
            };
            let mut out = Map::new();
            for (rt, node, _) in targets(&hub, &call)? {
                let r = rt
                    .call(
                        "endpoint.invoke_cc_api",
                        args([
                            ("nodeId", json!(node)),
                            ("endpoint", json!(endpoint_of(d))),
                            ("commandClass", json!(cc)),
                            ("methodName", json!(method)),
                            ("args", json!(params)),
                        ]),
                    )
                    .await?;
                out.insert(node.to_string(), r.get("response").cloned().unwrap_or(r));
            }
            Ok(if out.len() == 1 { out.into_iter().next().map(|(_, v)| v).unwrap_or(Value::Null) } else { Value::Object(out) })
        }
        other => bail!("{DOMAIN}.{other} not supported"),
    }
}

pub(crate) fn register_services(hub: &Arc<Hub>) {
    let target = json!({ "description": "Z-Wave entity or device (or node_id)", "example": "light.hall_dimmer" });
    let node = json!({ "description": "Node id(s) instead of a target", "example": 5 });
    let specs: Vec<(&str, &str, &str, Value)> = vec![
        (
            "set_config_parameter",
            "Set config parameter",
            "Change a configuration parameter of Z-Wave devices",
            json!({ "entity_id": target, "node_id": node, "parameter": { "description": "Parameter number or label", "example": 13, "required": true }, "bitmask": { "description": "Bitmask of a partial parameter", "example": "0xff" }, "value": { "description": "New value (number or option label)", "example": 1, "required": true } }),
        ),
        (
            "refresh_value",
            "Refresh value",
            "Poll the values of Z-Wave entities from the device",
            json!({ "entity_id": target, "refresh_all_values": { "description": "Refresh every value of the node", "example": false } }),
        ),
        ("ping", "Ping", "Ping Z-Wave nodes (wakes dead nodes)", json!({ "entity_id": target, "node_id": node })),
        (
            "set_value",
            "Set value",
            "Set any value of Z-Wave nodes (advanced)",
            json!({ "entity_id": target, "node_id": node, "command_class": { "description": "Command class id", "example": 112, "required": true }, "endpoint": { "description": "Endpoint", "example": 0 }, "property": { "description": "Property", "example": "targetValue", "required": true }, "property_key": { "description": "Property key" }, "value": { "description": "Value", "example": 99, "required": true }, "options": { "description": "set_value options (object)" }, "wait_for_result": { "description": "Wait for the device to confirm", "example": true } }),
        ),
        (
            "multicast_set_value",
            "Multicast set value",
            "Set a value on several nodes at once (multicast) or all nodes (broadcast)",
            json!({ "entity_id": target, "node_id": node, "broadcast": { "description": "Send to every node", "example": false }, "command_class": { "description": "Command class id", "example": 38, "required": true }, "endpoint": { "description": "Endpoint", "example": 0 }, "property": { "description": "Property", "example": "targetValue", "required": true }, "property_key": { "description": "Property key" }, "value": { "description": "Value", "example": 0, "required": true } }),
        ),
        (
            "invoke_cc_api",
            "Invoke CC API",
            "Call a zwave-js command-class API method on a node endpoint and return its response",
            json!({ "entity_id": target, "node_id": node, "command_class": { "description": "Command class id", "example": 132, "required": true }, "endpoint": { "description": "Endpoint", "example": 0 }, "method_name": { "description": "Method", "example": "setInterval", "required": true }, "parameters": { "description": "Arguments (list)", "example": [3600] } }),
        ),
    ];
    for (svc, name, desc, fields) in specs {
        if hub.services.handler(DOMAIN, svc).is_some() {
            continue;
        }
        // Raw Z-Wave commands and configuration parameters, past entity permissions: sensitive.
        hub.register_service_access(
            crate::core::Access::Sensitive,
            DOMAIN,
            svc,
            name,
            desc,
            fields,
            Arc::new(|hub: Arc<Hub>, call: ServiceCall| Box::pin(domain_service(hub, call)) as futures::future::BoxFuture<'static, Result<Value>>),
        );
    }
}

// ------------------------------------------------------------------ integration

pub struct ZwaveJs;

const META: Meta = Meta::new(DOMAIN, "Z-Wave", "Z-Wave devices through zwave-js-server (Z-Wave JS UI or the zwave-js-server add-on) over WebSocket. The USB stick is plugged into the server's host; see docs/zwave.md.");

#[async_trait]
impl Integration for ZwaveJs {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        crate::discovery::Matchers {
            mdns: vec![crate::discovery::matchers::mdns("_zwave-js-server._tcp")
                .unique_id("{txt:homeid|name}")
                .title("Z-Wave JS ({host})")
                .prefill("url", "ws://{host}:{port}")],
            ..Default::default()
        }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": { "type": "string", "title": "zwave-js-server URL", "default": "ws://localhost:3000", "examples": ["ws://192.168.1.10:3000"], "description": "WebSocket address of zwave-js-server (Z-Wave JS UI: Settings → Home Assistant → WS Server, port 3000)." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let url = wsrpc::check_url(&ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?, 3000, "")?;
        if ctx.opt_str("home_id").is_none() {
            // First setup: make sure the address is right (later boots tolerate a stopped server).
            let (_ws, version) = wsrpc::connect(&url, CONNECT_TIMEOUT).await.map_err(|e| anyhow!("cannot connect to zwave-js-server at {url}: {e:#}"))?;
            negotiate_schema(&version)?;
            if let Some(h) = version.get("homeId").and_then(Value::as_u64) {
                let mut o = Map::new();
                o.insert("home_id".into(), json!(h.to_string()));
                super::tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o)?;
            }
        }
        register_services(&ctx.hub);
        let rt = Arc::new_cyclic(|me| Runtime {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            url,
            me: me.clone(),
            alive: AtomicBool::new(true),
            client: Mutex::new(None),
            inner: Mutex::new(Inner::default()),
            wake: Notify::new(),
        });
        RUNTIMES.lock().push(Arc::downgrade(&rt));
        // Restored states of this network's entities stay unavailable until the dump arrives.
        if let Some(h) = ctx.opt_str("home_id") {
            let prefix = format!("{h}.");
            for e in ctx.hub.registry.entities().into_iter().filter(|e| e.platform == DOMAIN && e.unique_id.as_deref().is_some_and(|u| u.starts_with(&prefix)))
            {
                if let Some(s) = ctx.hub.states.get(&e.entity_id).filter(|s| s.state != STATE_UNAVAILABLE) {
                    ctx.hub.set_state(&e.entity_id, STATE_UNAVAILABLE, s.attributes, Context::new());
                }
            }
        }
        ctx.spawn(rt.run());
        Ok(())
    }
}
