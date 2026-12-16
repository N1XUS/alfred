//! Matter via python-matter-server (HA `matter`): a WebSocket client; the
//! Matter controller (CHIP SDK, fabric, Thread / Wi-Fi commissioning) runs in
//! the server, so the hub stays small.
//!
//! - Protocol: the server greets with its `ServerInfo` (fabric, schema
//!   versions, credentials state); `start_listening` returns every node
//!   (`MatterNodeData`: flat `"ep/cluster/attr"` map), then events
//!   `attribute_updated`, `node_added` / `node_updated` / `node_removed`,
//!   `node_event`, `server_info_updated`.
//! - Entities: clusters mapped through [`mapping`] (OnOff / Level / Color →
//!   light, switch / plug; Thermostat, WindowCovering, DoorLock, FanControl,
//!   measurement clusters, occupancy / boolean state, battery). One device per
//!   node, one per bridged endpoint. Unavailable nodes / server down →
//!   unavailable.
//! - Generic Switch events (no `event` entity domain in Alfred yet) fire
//!   `matter_event` on the bus.
//! - Commissioning (setup code / QR payload), share (open commissioning
//!   window), remove, Wi-Fi / Thread credentials: admin panel API
//!   `/api/matter/{entry_id}/…`, see [`panel`]. Service `matter.device_command`
//!   for raw cluster commands.
//! - No mDNS for the server itself: the URL is entered by hand.

pub mod mapping;
pub mod model;
#[cfg(test)]
mod tests;

use super::wsrpc::{self, args, Backoff, Client, Incoming, Protocol};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Context, EntityOwner, Event, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use mapping::MSpec;
use model::MNode;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::Notify;

pub const DOMAIN: &str = "matter";
/// Client schema we implement / oldest server schema we accept.
pub const SCHEMA_VERSION: u64 = 11;
pub const MIN_SERVER_SCHEMA: u64 = 5;
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const COMMISSION_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const EVENT_MATTER: &str = "matter_event";

// ------------------------------------------------------------------ protocol

pub struct MatterProto;

fn error_name(code: i64) -> &'static str {
    match code {
        1 => "commissioning failed",
        2 => "interview failed",
        3 => "node not ready",
        4 => "node not resolving",
        5 => "node does not exist",
        6 => "version mismatch",
        7 => "Matter SDK error",
        8 => "invalid arguments",
        9 => "invalid command",
        10 => "update check failed",
        11 => "update failed",
        _ => "error",
    }
}

impl Protocol for MatterProto {
    fn request(&self, id: &str, command: &str, a: Map<String, Value>) -> Value {
        json!({ "message_id": id, "command": command, "args": a })
    }
    fn classify(&self, msg: Value) -> Incoming {
        if msg.get("event").and_then(Value::as_str).is_some() {
            return Incoming::Event(msg);
        }
        let Some(id) = msg.get("message_id").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())) else {
            return Incoming::Other(msg);
        };
        let result = match msg.get("error_code").filter(|c| !c.is_null()) {
            Some(code) => {
                let name = error_name(code.as_i64().unwrap_or(0));
                Err(match msg.get("details").and_then(Value::as_str).filter(|d| !d.is_empty()) {
                    Some(d) => format!("{name}: {d}"),
                    None => name.to_owned(),
                })
            }
            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
        };
        Incoming::Result { id, result }
    }
}

/// Check the server's greeting (`ServerInfo`).
pub fn check_server_info(info: &Value) -> Result<()> {
    let Some(schema) = info.get("schema_version").and_then(Value::as_u64) else {
        bail!("not a python-matter-server (unexpected greeting)");
    };
    let min = info.get("min_supported_schema_version").and_then(Value::as_u64).unwrap_or(0);
    if schema < MIN_SERVER_SCHEMA {
        bail!("python-matter-server schema {schema} is too old (need ≥ {MIN_SERVER_SCHEMA}): update the server");
    }
    if min > SCHEMA_VERSION {
        bail!("python-matter-server needs clients with schema ≥ {min}, Alfred speaks {SCHEMA_VERSION}: update Alfred");
    }
    Ok(())
}

// ------------------------------------------------------------------ runtime

#[derive(Debug, Clone)]
struct EntRef {
    node_id: u64,
    spec: MSpec,
}

#[derive(Default)]
struct Inner {
    connected: bool,
    error: Option<String>,
    info: Value,
    nodes: BTreeMap<u64, MNode>,
    ents: BTreeMap<String, EntRef>,
    last_share: Option<Value>,
}

impl Inner {
    fn node_entities(&self, node_id: u64) -> Vec<String> {
        self.ents.iter().filter(|(_, e)| e.node_id == node_id).map(|(id, _)| id.clone()).collect()
    }
    fn fabric(&self) -> String {
        self.info.get("compressed_fabric_id").map(|v| v.as_u64().map(|n| format!("{n:016X}")).unwrap_or_else(|| v.to_string())).unwrap_or_else(|| "0".into())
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

fn runtimes(hub: &Arc<Hub>) -> Vec<Arc<Runtime>> {
    let mut g = RUNTIMES.lock();
    g.retain(|w| w.strong_count() > 0);
    g.iter().filter_map(Weak::upgrade).filter(|r| Arc::ptr_eq(&r.hub, hub) && r.alive.load(Ordering::Relaxed)).collect()
}

fn runtime(hub: &Arc<Hub>, entry_id: &str) -> Result<Arc<Runtime>> {
    runtimes(hub).into_iter().find(|r| r.entry_id == entry_id).ok_or_else(|| anyhow!("Matter entry not found or not loaded"))
}

struct MtOwner(Weak<Runtime>);

#[async_trait]
impl EntityOwner for MtOwner {
    fn owner_name(&self) -> String {
        self.0.upgrade().map(|r| format!("{DOMAIN}:{}", r.entry_id)).unwrap_or_else(|| format!("{DOMAIN}:gone"))
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let rt = self.0.upgrade().ok_or_else(|| anyhow!("Matter entry unloaded"))?;
        for id in &call.entity_ids {
            rt.entity_service(id, &call.service, &call.data).await?;
        }
        Ok(Value::Null)
    }
}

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

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn device_id(fabric: &str, node: u64, bridged: Option<u16>) -> String {
    match bridged {
        Some(ep) => format!("matter_{}_{node:016x}_{ep}", fabric.to_ascii_lowercase()),
        None => format!("matter_{}_{node:016x}", fabric.to_ascii_lowercase()),
    }
}

/// Is a bridged endpoint reachable (Bridged Device Basic Information `Reachable`)?
fn reachable(n: &MNode, bridged: Option<u16>) -> bool {
    bridged.and_then(|b| n.attr(b, model::CL_BRIDGED_INFO, 17)).and_then(Value::as_bool).unwrap_or(true)
}

impl Runtime {
    fn client(&self) -> Result<Arc<Client>> {
        self.client.lock().clone().filter(|c| !c.is_closed()).ok_or_else(|| anyhow!("not connected to python-matter-server"))
    }

    async fn call(&self, command: &str, a: Map<String, Value>, timeout: Duration) -> Result<Value> {
        self.client()?.call(command, a, timeout).await
    }

    fn sync_node(&self, node_id: u64) {
        let (node, fabric, old) = {
            let inner = self.inner.lock();
            let Some(n) = inner.nodes.get(&node_id) else { return };
            (n.clone(), inner.fabric(), inner.node_entities(node_id))
        };
        let specs = mapping::discover(&node);
        let hub = &self.hub;
        let mut devices: BTreeMap<Option<u16>, String> = BTreeMap::new();
        let mut dev_for = |bridged: Option<u16>| -> String {
            if let Some(d) = devices.get(&bridged) {
                return d.clone();
            }
            let id = device_id(&fabric, node_id, bridged);
            let (manufacturer, model, sw) = match bridged {
                Some(b) => (node.str(b, model::CL_BRIDGED_INFO, 1), node.str(b, model::CL_BRIDGED_INFO, 3), node.str(b, model::CL_BRIDGED_INFO, 10)),
                None => (node.vendor(), node.product(), node.sw_version()),
            };
            let existing_area = hub.registry.device(&id).and_then(|d| d.area_id);
            hub.registry.upsert_device(Device {
                id: id.clone(),
                name: mapping::device_name(&node, bridged),
                manufacturer,
                model,
                sw_version: sw,
                area_id: existing_area,
                platform: DOMAIN.into(),
                identifiers: vec![match bridged {
                    Some(b) => format!("{fabric}-{node_id:016X}-{b}"),
                    None => format!("{fabric}-{node_id:016X}"),
                }],
                ..Default::default()
            });
            devices.insert(bridged, id.clone());
            id
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(MtOwner(self.me.clone()));
        let mut now: BTreeMap<String, EntRef> = BTreeMap::new();
        for spec in specs {
            let uid = format!("{fabric}-{node_id:016X}-{}", spec.key);
            let dev = dev_for(spec.bridged);
            let id = hub.register_entity(DOMAIN, Some(&uid), spec.domain, &spec.name, Some(dev), None, Some(owner.clone()));
            now.insert(id, EntRef { node_id, spec });
        }
        if now.is_empty() {
            dev_for(None);
        }
        {
            let mut inner = self.inner.lock();
            inner.ents.retain(|_, e| e.node_id != node_id);
            inner.ents.extend(now.clone());
        }
        for id in old.iter().filter(|id| !now.contains_key(*id)) {
            hub.services.remove_owner(id);
            hub.states.remove(id, Context::new());
            hub.registry.remove_entity(id);
        }
        self.publish_node(node_id);
    }

    fn remove_node(&self, node_id: u64) {
        let ids = {
            let mut inner = self.inner.lock();
            inner.nodes.remove(&node_id);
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

    fn publish_node(&self, node_id: u64) {
        let out: Vec<(String, String, crate::core::Attributes)> = {
            let inner = self.inner.lock();
            let node = inner.nodes.get(&node_id);
            inner
                .ents
                .iter()
                .filter(|(_, e)| e.node_id == node_id)
                .map(|(id, e)| match node {
                    Some(n) => {
                        let (s, a) = mapping::render(n, &e.spec);
                        let up = inner.connected && n.available && reachable(n, e.spec.bridged);
                        (id.clone(), if up { s } else { STATE_UNAVAILABLE.to_owned() }, a)
                    }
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
        let ids: Vec<u64> = self.inner.lock().nodes.keys().copied().collect();
        for n in ids {
            self.publish_node(n);
        }
    }

    async fn run_cmd(&self, node_id: u64, cmd: &mapping::Cmd) -> Result<Value> {
        let (c, a) = cmd.to_request(node_id);
        self.call(c, a, CALL_TIMEOUT).await
    }

    async fn entity_service(&self, entity_id: &str, service: &str, data: &Map<String, Value>) -> Result<()> {
        let (node, spec) = {
            let inner = self.inner.lock();
            let e = inner.ents.get(entity_id).ok_or_else(|| anyhow!("{entity_id} is not a Matter entity"))?;
            let n = inner.nodes.get(&e.node_id).ok_or_else(|| anyhow!("node {} is gone", e.node_id))?;
            if !inner.connected {
                bail!("not connected to python-matter-server");
            }
            if !n.available {
                bail!("{} is unavailable", e.spec.name);
            }
            (n.clone(), e.spec.clone())
        };
        for cmd in mapping::command(&node, &spec, service, data)? {
            self.run_cmd(node.node_id, &cmd).await?;
        }
        Ok(())
    }

    fn fire_node_event(&self, d: &Value) {
        let Some(node_id) = d.get("node_id").and_then(Value::as_u64) else { return };
        let fabric = self.inner.lock().fabric();
        let ep = d.get("endpoint_id").and_then(Value::as_u64).unwrap_or(0) as u16;
        let cluster = d.get("cluster_id").and_then(Value::as_u64).unwrap_or(0);
        let event_id = d.get("event_id").and_then(Value::as_u64).unwrap_or(0);
        let bridged = self.inner.lock().nodes.get(&node_id).and_then(|n| n.bridged_root(ep));
        let name = if cluster == model::CL_SWITCH as u64 { mapping::switch_event_name(event_id) } else { None };
        let data = json!({
            "domain": DOMAIN,
            "node_id": node_id,
            "device_id": device_id(&fabric, node_id, bridged),
            "endpoint_id": ep,
            "cluster_id": cluster,
            "event_id": event_id,
            "event_type": name,
            "event_number": d.get("event_number"),
            "data": d.get("data"),
        });
        self.hub.bus.fire(Event::new(EVENT_MATTER, data, Context::new()));
    }

    fn handle_event(&self, msg: &Value) {
        let event = msg.get("event").and_then(Value::as_str).unwrap_or_default();
        let data = msg.get("data").unwrap_or(&Value::Null);
        match event {
            "attribute_updated" => {
                let Some(a) = data.as_array().filter(|a| a.len() == 3) else { return };
                let (Some(node_id), Some(path)) = (a[0].as_u64(), a[1].as_str()) else { return };
                let (changed, structural) = {
                    let mut inner = self.inner.lock();
                    match inner.nodes.get_mut(&node_id) {
                        Some(n) => {
                            let had = model::parse_path(path).is_some_and(|k| n.attrs.contains_key(&k));
                            (n.set_attr(path, a[2].clone()), !had)
                        }
                        None => (false, false),
                    }
                };
                if structural {
                    self.sync_node(node_id);
                } else if changed {
                    self.publish_node(node_id);
                }
            }
            "node_added" | "node_updated" => {
                if let Some(n) = MNode::from_json(data) {
                    let id = n.node_id;
                    self.inner.lock().nodes.insert(id, n);
                    self.sync_node(id);
                    if event == "node_added" {
                        tracing::info!("matter: node {id} added");
                    }
                }
            }
            "node_removed" => {
                if let Some(id) = data.as_u64().or_else(|| data.get("node_id").and_then(Value::as_u64)) {
                    self.remove_node(id);
                    tracing::info!("matter: node {id} removed");
                }
            }
            "node_event" => self.fire_node_event(data),
            "server_info_updated" => {
                if data.is_object() {
                    self.inner.lock().info = data.clone();
                }
            }
            "server_shutdown" => tracing::info!("matter: server is shutting down"),
            _ => {}
        }
    }

    async fn session(&self) -> Result<()> {
        let (ws, info) = wsrpc::connect(&self.url, CONNECT_TIMEOUT).await?;
        check_server_info(&info)?;
        let (c, mut events, io) = Client::start(ws, Arc::new(MatterProto));
        let _io = AbortOnDrop(io);
        let r = c.call("start_listening", Map::new(), Duration::from_secs(120)).await?;
        let nodes: BTreeMap<u64, MNode> = r.as_array().into_iter().flatten().filter_map(MNode::from_json).map(|n| (n.node_id, n)).collect();
        let ids: Vec<u64> = nodes.keys().copied().collect();
        {
            let mut inner = self.inner.lock();
            inner.connected = true;
            inner.error = None;
            inner.info = info.clone();
            inner.nodes = nodes;
        }
        *self.client.lock() = Some(c.clone());
        let fabric = self.inner.lock().fabric();
        let mut o = Map::new();
        o.insert("fabric_id".into(), json!(fabric));
        let _ = super::tvcommon::persist_options(&self.hub, &self.entry_id, o);
        let known: BTreeSet<u64> = self.inner.lock().ents.values().map(|e| e.node_id).collect();
        for n in known.iter().filter(|n| !ids.contains(n)) {
            self.remove_node(*n);
        }
        for n in &ids {
            self.sync_node(*n);
        }
        tracing::info!("matter: connected to {} ({} nodes)", self.url, ids.len());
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
                    tracing::warn!("matter: cannot reach {}: {e:#} (retrying quietly)", self.url);
                    logged = true;
                }
                Ok(()) if !logged => {
                    tracing::warn!("matter: {} closed the connection (retrying quietly)", self.url);
                    logged = true;
                }
                Err(e) => tracing::debug!("matter: {e:#}"),
                Ok(()) => {}
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff.next_delay()) => {}
                _ = self.wake.notified() => { backoff.reset(); }
            }
        }
    }
}

// ------------------------------------------------------------------ panel API

fn node_json(n: &MNode, fabric: &str, ents: &[String]) -> Value {
    let mut types: Vec<&str> = vec![];
    for ep in n.endpoints().into_iter().filter(|e| *e > 0) {
        for t in n.device_types(ep) {
            let name = model::device_type_name(t);
            if !types.contains(&name) && !matches!(t, 0x0011 | 0x0013 | 0x000E) {
                types.push(name);
            }
        }
    }
    let bridged: Vec<Value> = n
        .endpoints()
        .into_iter()
        .filter(|e| n.has_cluster(*e, model::CL_BRIDGED_INFO))
        .map(|e| json!({ "endpoint": e, "name": mapping::device_name(n, Some(e)), "reachable": reachable(n, Some(e)) }))
        .collect();
    json!({
        "node_id": n.node_id,
        "name": n.name(),
        "vendor": n.vendor(),
        "product": n.product(),
        "sw_version": n.sw_version(),
        "serial": n.serial(),
        "available": n.available,
        "is_bridge": n.is_bridge,
        "bridged": bridged,
        "date_commissioned": n.date_commissioned,
        "last_interview": n.last_interview,
        "device_types": types,
        "network_type": n.network_type(),
        "thread": if n.has_cluster(0, model::CL_THREAD_DIAG) {
            json!({
                "role": n.thread_role(),
                "network_name": n.str(0, model::CL_THREAD_DIAG, 2),
                "channel": n.num(0, model::CL_THREAD_DIAG, 0),
                "pan_id": n.num(0, model::CL_THREAD_DIAG, 3).map(|p| format!("{:04x}", p as u64)),
                "ext_pan_id": n.attr(0, model::CL_THREAD_DIAG, 4).and_then(Value::as_u64).map(|p| format!("{p:016x}")),
            })
        } else { Value::Null },
        "device_id": device_id(fabric, n.node_id, None),
        "entities": ents,
    })
}

/// Thread networks seen through the nodes' Thread Network Diagnostics.
fn thread_networks(nodes: &BTreeMap<u64, MNode>) -> Vec<Value> {
    let mut nets: BTreeMap<String, (Value, Vec<u64>, Vec<u64>)> = BTreeMap::new();
    for n in nodes.values() {
        let Some(name) = n.str(0, model::CL_THREAD_DIAG, 2) else { continue };
        let ext = n.attr(0, model::CL_THREAD_DIAG, 4).and_then(Value::as_u64).map(|p| format!("{p:016x}"));
        let key = ext.clone().unwrap_or_else(|| name.clone());
        let e = nets.entry(key).or_insert_with(|| {
            (json!({ "network_name": name, "ext_pan_id": ext, "channel": n.num(0, model::CL_THREAD_DIAG, 0), "pan_id": n.num(0, model::CL_THREAD_DIAG, 3).map(|p| format!("{:04x}", p as u64)) }), vec![], vec![])
        });
        e.1.push(n.node_id);
        if matches!(n.thread_role(), Some("router" | "leader")) {
            e.2.push(n.node_id);
        }
    }
    nets.into_values()
        .map(|(mut v, nodes, routers)| {
            v["nodes"] = json!(nodes);
            v["routers"] = json!(routers);
            v
        })
        .collect()
}

fn node_arg(body: &Value) -> Result<u64> {
    body.get("node_id").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("node_id is required"))
}

/// Normalise a setup code: QR payload (`MT:…`) as-is, manual pairing code
/// digits only (11 or 21 digits).
pub fn clean_code(raw: &str) -> Result<String> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix("MT:").or_else(|| s.strip_prefix("mt:")) {
        if rest.len() < 19 || !rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ' ' | '$' | '%' | '*' | '+' | '/' | ':')) {
            bail!("not a Matter QR code payload");
        }
        return Ok(format!("MT:{rest}"));
    }
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if s.chars().any(|c| !(c.is_ascii_digit() || c == '-' || c == ' ')) || !(digits.len() == 11 || digits.len() == 21) {
        bail!("enter the 11-digit pairing code (1234-567-8901) or the QR payload (MT:…)");
    }
    Ok(digits)
}

pub async fn panel(hub: &Arc<Hub>, entry_id: &str, action: &str, body: Value) -> Result<Value> {
    let rt = runtime(hub, entry_id)?;
    match action {
        "" | "status" => {
            let inner = rt.inner.lock();
            let fabric = inner.fabric();
            let nodes: Vec<Value> = inner.nodes.values().map(|n| node_json(n, &fabric, &inner.node_entities(n.node_id))).collect();
            let i = &inner.info;
            Ok(json!({
                "entry_id": rt.entry_id,
                "url": rt.url,
                "connected": inner.connected,
                "error": if inner.connected { None } else { inner.error.clone() },
                "server": {
                    "sdk_version": i.get("sdk_version"),
                    "schema_version": i.get("schema_version"),
                    "fabric_id": i.get("fabric_id"),
                    "compressed_fabric_id": fabric,
                    "wifi_credentials_set": i.get("wifi_credentials_set"),
                    "thread_credentials_set": i.get("thread_credentials_set"),
                    "bluetooth_enabled": i.get("bluetooth_enabled"),
                },
                "thread": { "credentials_set": i.get("thread_credentials_set"), "networks": thread_networks(&inner.nodes) },
                "last_share": inner.last_share,
                "nodes": nodes,
            }))
        }
        "commission" => {
            let code = clean_code(body.get("code").and_then(Value::as_str).unwrap_or_default())?;
            let network_only = body.get("network_only").and_then(Value::as_bool).unwrap_or(true);
            let r = rt.call("commission_with_code", args([("code", json!(code)), ("network_only", json!(network_only))]), COMMISSION_TIMEOUT).await?;
            if let Some(n) = MNode::from_json(&r) {
                let id = n.node_id;
                rt.inner.lock().nodes.insert(id, n);
                rt.sync_node(id);
                return Ok(json!({ "node_id": id }));
            }
            Ok(json!({ "node_id": r.get("node_id") }))
        }
        "commission_on_network" => {
            let pin = body
                .get("pin")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()))
                .ok_or_else(|| anyhow!("pin (setup PIN code, 8 digits) is required"))?;
            let mut a = args([("setup_pin_code", json!(pin))]);
            if let Some(ip) = body.get("ip_addr").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                ip.parse::<std::net::IpAddr>().map_err(|_| anyhow!("ip_addr must be an IP address"))?;
                a.insert("ip_addr".into(), json!(ip));
            }
            let r = rt.call("commission_on_network", a, COMMISSION_TIMEOUT).await?;
            Ok(json!({ "node_id": r.get("node_id") }))
        }
        "open_commissioning_window" | "share" => {
            let n = node_arg(&body)?;
            let r = rt.call("open_commissioning_window", args([("node_id", json!(n))]), Duration::from_secs(60)).await?;
            // Newer servers: {setup_pin_code, setup_manual_code, setup_qr_code}; old: [pin, manual code].
            let share = match &r {
                Value::Array(a) if a.len() == 2 => json!({ "node_id": n, "setup_pin_code": a[0], "setup_manual_code": a[1], "setup_qr_code": Value::Null }),
                other => {
                    json!({ "node_id": n, "setup_pin_code": other.get("setup_pin_code"), "setup_manual_code": other.get("setup_manual_code"), "setup_qr_code": other.get("setup_qr_code") })
                }
            };
            rt.inner.lock().last_share = Some(share.clone());
            Ok(share)
        }
        "remove_node" => {
            let n = node_arg(&body)?;
            rt.call("remove_node", args([("node_id", json!(n))]), Duration::from_secs(60)).await?;
            rt.remove_node(n);
            Ok(json!({}))
        }
        "interview_node" => {
            rt.call("interview_node", args([("node_id", json!(node_arg(&body)?))]), Duration::from_secs(120)).await?;
            Ok(json!({}))
        }
        "ping_node" => Ok(rt.call("ping_node", args([("node_id", json!(node_arg(&body)?))]), Duration::from_secs(60)).await?),
        "set_wifi_credentials" => {
            let ssid = body.get("ssid").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("ssid is required"))?;
            let cred = body.get("credentials").and_then(Value::as_str).unwrap_or_default();
            rt.call("set_wifi_credentials", args([("ssid", json!(ssid)), ("credentials", json!(cred))]), CALL_TIMEOUT).await?;
            Ok(json!({}))
        }
        "set_thread_dataset" => {
            let ds = body.get("dataset").and_then(Value::as_str).map(str::trim).unwrap_or_default();
            if ds.len() < 16 || ds.len() % 2 != 0 || !ds.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("dataset must be the hex operational dataset (TLVs) of the Thread network");
            }
            rt.call("set_thread_dataset", args([("dataset", json!(ds))]), CALL_TIMEOUT).await?;
            Ok(json!({}))
        }
        "reconnect" => {
            rt.wake.notify_one();
            Ok(json!({}))
        }
        other => bail!("unknown Matter action '{other}'"),
    }
}

// ------------------------------------------------------------------ services

async fn device_command(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    let d = &call.data;
    let rts = runtimes(&hub);
    let mut targets: Vec<(Arc<Runtime>, u64, u16)> = vec![];
    for id in &call.entity_ids {
        let hit = rts.iter().find_map(|rt| rt.inner.lock().ents.get(id).map(|e| (rt.clone(), e.node_id, e.spec.endpoint)));
        targets.push(hit.ok_or_else(|| anyhow!("{id} is not a Matter entity"))?);
    }
    if let Some(n) = d.get("node_id").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())) {
        let rt = match d.get("entry_id").and_then(Value::as_str) {
            Some(e) => rts.iter().find(|r| r.entry_id == e).cloned(),
            None if rts.len() == 1 => rts.first().cloned(),
            None => None,
        }
        .ok_or_else(|| anyhow!("give entry_id (no or several Matter entries loaded)"))?;
        targets.push((rt, n, 0));
    }
    if targets.is_empty() {
        bail!("target a Matter entity or give node_id");
    }
    let cluster = d.get("cluster_id").and_then(Value::as_u64).ok_or_else(|| anyhow!("cluster_id is required"))?;
    let command = d
        .get("command_name")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty() && c.len() < 64 && c.chars().all(|ch| ch.is_ascii_alphanumeric()))
        .ok_or_else(|| anyhow!("command_name is required"))?;
    let payload = d.get("payload").filter(|p| p.is_object()).cloned().unwrap_or(json!({}));
    let mut out = vec![];
    for (rt, node, ep) in targets {
        let ep = d.get("endpoint_id").and_then(Value::as_u64).map(|e| e as u16).unwrap_or(ep);
        let mut a = args([
            ("node_id", json!(node)),
            ("endpoint_id", json!(ep)),
            ("cluster_id", json!(cluster)),
            ("command_name", json!(command)),
            ("payload", payload.clone()),
        ]);
        if let Some(t) = d.get("timed_request_timeout_ms").and_then(Value::as_u64) {
            a.insert("timed_request_timeout_ms".into(), json!(t));
        }
        out.push(rt.call("device_command", a, CALL_TIMEOUT).await?);
    }
    Ok(if out.len() == 1 { out.pop().unwrap_or(Value::Null) } else { Value::Array(out) })
}

pub(crate) fn register_services(hub: &Arc<Hub>) {
    if hub.services.handler(DOMAIN, "device_command").is_some() {
        return;
    }
    // Raw Matter cluster commands, past entity permissions: sensitive.
    hub.register_service_access(
        crate::core::Access::Sensitive,
        DOMAIN,
        "device_command",
        "Device command",
        "Send a raw Matter cluster command to a node endpoint (advanced)",
        json!({
            "entity_id": { "description": "Matter entity (or node_id)", "example": "light.desk_lamp" },
            "node_id": { "description": "Node id instead of an entity", "example": 1 },
            "endpoint_id": { "description": "Endpoint (default: the entity's)", "example": 1 },
            "cluster_id": { "description": "Cluster id", "example": 6, "required": true },
            "command_name": { "description": "Command name (CHIP SDK)", "example": "Toggle", "required": true },
            "payload": { "description": "Command fields (object)", "example": {} },
            "timed_request_timeout_ms": { "description": "Timed request timeout (locks etc.)", "example": 1000 }
        }),
        Arc::new(|hub: Arc<Hub>, call: ServiceCall| Box::pin(device_command(hub, call)) as futures::future::BoxFuture<'static, Result<Value>>),
    );
}

// ------------------------------------------------------------------ integration

pub struct Matter;

const META: Meta = Meta::new(DOMAIN, "Matter", "Matter devices (Wi-Fi, Ethernet, Thread) through python-matter-server over WebSocket. The server is not announced on the network: enter its URL (ws://host:5580/ws). See docs/matter.md.");

#[async_trait]
impl Integration for Matter {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": { "type": "string", "title": "python-matter-server URL", "default": "ws://localhost:5580/ws", "examples": ["ws://192.168.1.10:5580/ws"], "description": "WebSocket address of python-matter-server (no auto-discovery: it does not announce itself)." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let url = wsrpc::check_url(&ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?, 5580, "/ws")?;
        if ctx.opt_str("fabric_id").is_none() {
            let (_ws, info) = wsrpc::connect(&url, CONNECT_TIMEOUT).await.map_err(|e| anyhow!("cannot connect to python-matter-server at {url}: {e:#}"))?;
            check_server_info(&info)?;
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
        if let Some(f) = ctx.opt_str("fabric_id") {
            let prefix = format!("{f}-");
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
