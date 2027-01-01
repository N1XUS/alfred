//! Tuya devices over the local network (protocol 3.1/3.3/3.4/3.5, TCP 6668).
//!
//! One persistent connection per device with heartbeat and push updates; UDP
//! discovery (listen 6666/6667/7000 + active 3.5 probe) fills in IPs and
//! versions. Device ids and local keys come from the options, optionally
//! imported once from a Tuya IoT cloud project and stored in the entry.

pub mod cloud;
pub mod conn;
pub mod discovery;
pub mod ir;
pub mod mapping;
pub mod protocol;
pub mod schema;
#[cfg(test)]
mod tests;

use super::{ConfigEntry, Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use conn::{Cmd, Event, RunCfg};
use discovery::Discovered;
use mapping::{Dps, IrLayout, Kind, Spec};
use parking_lot::Mutex;
use protocol::Version;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};

const HEARTBEAT: Duration = Duration::from_secs(10);
const CMD_TIMEOUT: Duration = Duration::from_secs(10);
/// Same key the integration manager uses for entries.
const K_ENTRY: &str = "config_entries/";
pub const DOMAIN: &str = "tuya";

// ------------------------------------------------------------------ device config

#[derive(Debug, Clone)]
pub struct DeviceConfig {
    pub id: String,
    pub local_key: [u8; 16],
    pub ip: Option<String>,
    pub port: u16,
    pub version: Option<Version>,
    pub name: String,
    pub model: Option<String>,
    pub device22: bool,
    pub poll: Option<Duration>,
    pub specs: Vec<Spec>,
}

fn sv(m: &Map<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(|v| match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

pub fn parse_device(m: &Map<String, Value>) -> Result<DeviceConfig> {
    let id = sv(m, "device_id").or_else(|| sv(m, "id")).ok_or_else(|| anyhow!("device_id is required"))?;
    let key = sv(m, "local_key").or_else(|| sv(m, "key")).ok_or_else(|| anyhow!("{id}: local_key is required"))?;
    let local_key = protocol::parse_local_key(&key).map_err(|e| anyhow!("{id}: {e}"))?;
    let version = match sv(m, "version").as_deref() {
        None | Some("auto") => None,
        Some(v) => Some(Version::parse(v).ok_or_else(|| anyhow!("{id}: unsupported version {v} (auto, 3.1, 3.3, 3.4, 3.5)"))?),
    };
    let (ip, port) = match sv(m, "ip").or_else(|| sv(m, "host")) {
        Some(h) => match h.rsplit_once(':') {
            Some((a, p)) if p.parse::<u16>().is_ok() => (Some(a.to_owned()), p.parse().unwrap_or(conn::DEFAULT_PORT)),
            _ => (Some(h), conn::DEFAULT_PORT),
        },
        None => (None, conn::DEFAULT_PORT),
    };
    let port = m.get("port").and_then(Value::as_u64).map(|p| p as u16).unwrap_or(port);
    let specs = mapping::device_specs(m).map_err(|e| anyhow!("{id}: {e}"))?;
    Ok(DeviceConfig {
        name: sv(m, "name").unwrap_or_else(|| format!("Tuya {id}")),
        model: sv(m, "product_name").or_else(|| sv(m, "product_id")).or_else(|| sv(m, "category")),
        device22: m.get("device22").and_then(Value::as_bool).unwrap_or(false),
        poll: m.get("poll_interval").and_then(Value::as_f64).filter(|s| *s >= 1.0).map(|s| crate::integrations::secs_clamped(s, 1.0, 86_400.0)),
        id,
        local_key,
        ip,
        port,
        version,
        specs,
    })
}

/// A list option given as an array, or as a JSON / YAML string (UI textarea).
pub fn list_option(v: Option<&Value>) -> Result<Vec<Map<String, Value>>> {
    let arr: Vec<Value> = match v {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) if s.trim().is_empty() => vec![],
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(a)) => a,
            Ok(_) => bail!("devices must be a list"),
            Err(_) => match serde_yaml_ng::from_str::<Value>(s).map_err(|e| anyhow!("devices: invalid JSON/YAML: {e}"))? {
                Value::Array(a) => a,
                Value::Null => vec![],
                _ => bail!("devices must be a list"),
            },
        },
        Some(_) => bail!("devices must be a list"),
    };
    arr.into_iter().map(|v| v.as_object().cloned().ok_or_else(|| anyhow!("devices[] items must be objects"))).collect()
}

/// Cloud-imported devices overlaid by the user's own device entries (by id).
/// Sub-devices (zigbee/BLE children, IR virtual remotes) have no LAN socket of
/// their own and are skipped unless listed explicitly.
pub fn merge_devices(user: &[Map<String, Value>], cloud: &[Map<String, Value>], auto_add: bool) -> Vec<Map<String, Value>> {
    let id_of = |m: &Map<String, Value>| sv(m, "device_id").or_else(|| sv(m, "id")).unwrap_or_default();
    let mut out: Vec<Map<String, Value>> = vec![];
    for c in cloud {
        let id = id_of(c);
        let user_entry = user.iter().find(|u| id_of(u) == id);
        let is_sub = c.get("sub").and_then(Value::as_bool) == Some(true) || c.contains_key("parent");
        if user_entry.is_none() && (!auto_add || is_sub) {
            continue;
        }
        let mut m = c.clone();
        if let Some(u) = user_entry {
            m.extend(u.clone());
        }
        out.push(m);
    }
    for u in user {
        if !out.iter().any(|o| id_of(o) == id_of(u)) {
            out.push(u.clone());
        }
    }
    out
}

// ------------------------------------------------------------------ runtime device

pub struct TuyaDevice {
    pub cfg: DeviceConfig,
    tx: mpsc::Sender<Cmd>,
    local_key: Arc<Mutex<[u8; 16]>>,
    dps: Mutex<Dps>,
    available: AtomicBool,
    /// entity id → spec index
    entities: Mutex<Vec<(String, usize)>>,
    ir_layout: Mutex<Option<IrLayout>>,
    updates: broadcast::Sender<Dps>,
}

impl TuyaDevice {
    fn remote_spec(&self) -> Option<IrLayout> {
        self.cfg.specs.iter().find_map(|s| match s.kind {
            Kind::Remote(l) => Some(l),
            _ => None,
        })
    }

    pub async fn set(&self, dps: Dps) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Cmd::Set(dps, tx)).await.map_err(|_| anyhow!("device {} is not running", self.cfg.id))?;
        tokio::time::timeout(CMD_TIMEOUT, rx)
            .await
            .map_err(|_| anyhow!("device {} did not accept the command in time", self.cfg.id))?
            .map_err(|_| anyhow!("device {} connection dropped", self.cfg.id))?
    }

    fn on_event(&self, hub: &Arc<Hub>, ev: Event) {
        match ev {
            Event::Connected(_) => self.available.store(true, Ordering::SeqCst),
            Event::Disconnected(_) => {
                self.available.store(false, Ordering::SeqCst);
            }
            Event::Dps(m) => {
                self.dps.lock().extend(m.clone());
                if self.remote_spec() == Some(IrLayout::Auto) && self.ir_layout.lock().is_none() {
                    if let Some(l) = ir::detect_layout(&self.dps.lock()) {
                        tracing::info!("tuya {}: IR layout {l:?}", self.cfg.id);
                        *self.ir_layout.lock() = Some(l);
                    }
                }
                let _ = self.updates.send(m);
            }
        }
        self.publish(hub);
    }

    fn publish(&self, hub: &Arc<Hub>) {
        let avail = self.available.load(Ordering::SeqCst);
        let dps = self.dps.lock().clone();
        for (eid, idx) in self.entities.lock().clone() {
            let spec = &self.cfg.specs[idx];
            let name = hub.states.get(&eid).and_then(|s| s.attributes.get("friendly_name").cloned()).unwrap_or_else(|| json!(entity_name(&self.cfg, spec)));
            let (st, mut a) = if !avail {
                let mut a = mapping::static_attrs(spec);
                a.extend(hub.states.get(&eid).map(|s| s.attributes).unwrap_or_default());
                (STATE_UNAVAILABLE.to_owned(), a)
            } else {
                mapping::state(spec, &dps).unwrap_or_else(|| (STATE_UNKNOWN.into(), Attributes::new()))
            };
            if let Kind::Remote(_) = spec.kind {
                a.insert("ir_layout".into(), json!(self.ir_layout.lock().map(|l| format!("{l:?}").to_lowercase())));
                // HA-style list of learned commands per device, for UI button grids.
                let book = load_codes(hub, &self.cfg.id);
                let cmds: serde_json::Map<String, Value> = book.iter().map(|(d, m)| (d.clone(), json!(m.keys().collect::<Vec<_>>()))).collect();
                a.insert("commands".into(), Value::Object(cmds));
            }
            a.insert("friendly_name".into(), name);
            hub.set_state(&eid, &st, a, Context::new());
        }
    }

    fn layout(&self) -> Option<IrLayout> {
        match self.remote_spec()? {
            IrLayout::Auto => *self.ir_layout.lock(),
            l => Some(l),
        }
    }

    /// IR layout, querying the device once if it is not known yet.
    async fn ensure_layout(&self) -> Result<IrLayout> {
        if let Some(l) = self.layout() {
            return Ok(l);
        }
        let mut rx = self.updates.subscribe();
        let _ = self.tx.send(Cmd::Query).await;
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while rx.recv().await.is_ok() {
                if self.layout().is_some() {
                    break;
                }
            }
        })
        .await;
        if let Some(l) = self.layout() {
            return Ok(l);
        }
        // IR blasters keep no state, so status queries often come back empty
        // (seen on a real S06 over 3.5). Legacy (dp 201/202) is by far the most
        // common layout; fall back to it and remember the choice.
        tracing::info!("tuya {}: IR layout not reported by the device; assuming legacy (override with \"ir_layout\")", self.cfg.id);
        *self.ir_layout.lock() = Some(IrLayout::Legacy);
        Ok(IrLayout::Legacy)
    }
}

fn entity_name(cfg: &DeviceConfig, spec: &Spec) -> String {
    match &spec.name {
        Some(n) => format!("{} {n}", cfg.name),
        None => cfg.name.clone(),
    }
}

fn load_codes(hub: &Hub, dev: &str) -> ir::CodeBook {
    hub.storage.get::<ir::CodeBook>(&ir::storage_key(dev)).ok().flatten().unwrap_or_default()
}

fn save_codes(hub: &Hub, dev: &str, book: &ir::CodeBook) -> Result<()> {
    hub.storage.set(&ir::storage_key(dev), book)
}

struct TuyaOwner(Arc<TuyaDevice>);

#[async_trait]
impl EntityOwner for TuyaOwner {
    fn owner_name(&self) -> String {
        format!("tuya:{}", self.0.cfg.id)
    }

    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let dev = &self.0;
        let specs: Vec<Spec> = {
            let ents = dev.entities.lock();
            call.entity_ids.iter().filter_map(|id| ents.iter().find(|(e, _)| e == id).map(|(_, i)| dev.cfg.specs[*i].clone())).collect()
        };
        if call.domain == "remote" {
            for s in &specs {
                if matches!(s.kind, Kind::Remote(_)) {
                    return remote_service(dev, &hub, &call).await;
                }
            }
            return Ok(Value::Null);
        }
        let cur = dev.dps.lock().clone();
        let mut out = Dps::new();
        for s in &specs {
            out.extend(mapping::command(s, &call.service, &call.data, &cur)?);
        }
        if !out.is_empty() {
            dev.set(out).await?;
        }
        Ok(Value::Null)
    }
}

async fn remote_service(dev: &Arc<TuyaDevice>, hub: &Arc<Hub>, call: &ServiceCall) -> Result<Value> {
    let device = call.get_str("device").map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let cmds = ir::commands(call.data.get("command"));
    match call.service.as_str() {
        "turn_on" | "turn_off" => Ok(Value::Null),
        "send_command" => {
            if cmds.is_empty() {
                bail!("command required");
            }
            let layout = dev.ensure_layout().await?;
            let book = load_codes(hub, &dev.cfg.id);
            let learned = device.as_ref().and_then(|d| book.get(d));
            if device.is_some() && learned.is_none() && cmds.iter().any(|c| !c.contains(':') && !c.starts_with("0000 ")) {
                bail!("no learned commands for device '{}'", device.unwrap_or_default());
            }
            let codes: Vec<String> = cmds.iter().map(|c| ir::resolve_code(c, learned)).collect::<Result<_>>()?;
            let repeats = call.get_f64("num_repeats").unwrap_or(1.0).clamp(1.0, 50.0) as usize;
            let delay = Duration::from_secs_f64(call.get_f64("delay_secs").unwrap_or(0.4).clamp(0.0, 60.0));
            let mut first = true;
            for _ in 0..repeats {
                for code in &codes {
                    if !first {
                        tokio::time::sleep(delay).await;
                    }
                    first = false;
                    dev.set(ir::send_code(layout, code)).await?;
                }
            }
            Ok(Value::Null)
        }
        "learn_command" => {
            let device = device.ok_or_else(|| anyhow!("device required (name to store the codes under)"))?;
            if cmds.is_empty() {
                bail!("command required");
            }
            let layout = dev.ensure_layout().await?;
            let timeout = Duration::from_secs_f64(call.get_f64("timeout").unwrap_or(30.0).clamp(1.0, 300.0));
            let mut learned = Map::new();
            for c in &cmds {
                let mut rx = dev.updates.subscribe();
                dev.set(ir::study_start(layout)).await?;
                hub.notify_msg(
                    crate::i18n::Msg::new("integrations.tuya.learning.title"),
                    crate::i18n::Msg::new("integrations.tuya.learning.message")
                        .p("remote", dev.cfg.name.clone())
                        .p("command", c.clone())
                        .p("device", device.clone()),
                );
                let got = tokio::time::timeout(timeout, async {
                    loop {
                        match rx.recv().await {
                            Ok(m) => {
                                if let Some(code) = ir::learned_code(&m) {
                                    return Some(code);
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(_) => return None,
                        }
                    }
                })
                .await
                .ok()
                .flatten();
                let _ = dev.set(ir::study_exit(layout)).await;
                let code = got.ok_or_else(|| anyhow!("no IR code received for '{c}' within {}s", timeout.as_secs()))?;
                let mut book = load_codes(hub, &dev.cfg.id);
                book.entry(device.clone()).or_default().insert(c.clone(), code.clone());
                save_codes(hub, &dev.cfg.id, &book)?;
                learned.insert(c.clone(), json!(code));
            }
            dev.publish(hub);
            Ok(json!({ "device": device, "learned": learned }))
        }
        "delete_command" => {
            let device = device.ok_or_else(|| anyhow!("device required"))?;
            let mut book = load_codes(hub, &dev.cfg.id);
            if cmds.is_empty() {
                book.remove(&device);
            } else if let Some(m) = book.get_mut(&device) {
                for c in &cmds {
                    m.remove(c);
                }
                if m.is_empty() {
                    book.remove(&device);
                }
            }
            save_codes(hub, &dev.cfg.id, &book)?;
            dev.publish(hub);
            Ok(Value::Null)
        }
        s => bail!("remote.{s} is not supported by Tuya IR blasters"),
    }
}

// ------------------------------------------------------------------ integration

struct Inner {
    entry_id: String,
    devices: Mutex<HashMap<String, Arc<TuyaDevice>>>,
    disc: Arc<Discovered>,
    discovery: bool,
}

impl Inner {
    fn device_for(&self, hub: &Hub, call: &ServiceCall) -> Result<Arc<TuyaDevice>> {
        let devs = self.devices.lock();
        if let Some(id) = call.get_str("tuya_id").or_else(|| call.get_str("dev_id")) {
            return devs.get(id).cloned().ok_or_else(|| anyhow!("unknown Tuya device {id}"));
        }
        for eid in &call.entity_ids {
            if let Some(d) = devs.values().find(|d| d.entities.lock().iter().any(|(e, _)| e == eid)) {
                return Ok(d.clone());
            }
        }
        let _ = hub;
        bail!("target a Tuya entity / device, or pass tuya_id")
    }
}

/// Fetch devices (with local keys) from the cloud project in the entry options.
async fn cloud_fetch(opts: &Map<String, Value>, base_override: Option<&str>) -> Result<Vec<Map<String, Value>>> {
    let id = sv(opts, "cloud_client_id").ok_or_else(|| anyhow!("cloud_client_id is not set"))?;
    let secret = sv(opts, "cloud_client_secret").ok_or_else(|| anyhow!("cloud_client_secret is not set"))?;
    let base = match base_override.map(str::to_owned).or_else(|| sv(opts, "cloud_base_url")) {
        Some(b) => b,
        None => cloud::region_url(&sv(opts, "cloud_region").unwrap_or_else(|| "eu".into()))?.to_owned(),
    };
    let c = cloud::Cloud::login(&base, &id, &secret).await?;
    let mut devs = c.devices(sv(opts, "cloud_device_id").as_deref()).await?;
    c.attach_specs(&mut devs).await;
    Ok(devs.iter().filter_map(cloud::to_option).collect())
}

/// Store imported devices into the persisted entry options.
fn persist_cloud_devices(hub: &Hub, entry_id: &str, devices: &[Map<String, Value>]) -> Result<()> {
    let key = format!("{K_ENTRY}{entry_id}");
    let Some(mut e) = hub.storage.get::<ConfigEntry>(&key)? else { return Ok(()) };
    e.options.insert("cloud_devices".into(), json!(devices));
    hub.storage.set(&key, &e)
}

pub struct Tuya;

const META: Meta = Meta::new(
    "tuya",
    "Tuya (local)",
    "Tuya / Smart Life Wi-Fi devices over the LAN (protocol 3.1–3.5, no cloud at runtime). Needs each device's id and local key: \
         fill in the Tuya IoT cloud project fields once to import them, or list devices manually. See docs/tuya.md.",
)
.single();

#[async_trait]
impl Integration for Tuya {
    fn meta(&self) -> &Meta {
        &META
    }
    /// Passive broadcast listening only (see crate::discovery::tuya): no probes.
    fn discovery(&self) -> crate::discovery::Matchers {
        crate::discovery::Matchers { tuya: true, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "cloud_client_id": { "type": "string", "title": "Tuya IoT project Access ID (optional, one-time key import)" },
                "cloud_client_secret": { "type": "string", "title": "Tuya IoT project Access Secret", "format": "password" },
                "cloud_region": { "type": "string", "title": "Tuya data center", "enum": cloud::REGIONS, "default": "eu" },
                "cloud_device_id": { "type": "string", "title": "Any device id of the account (optional; only if account linking listing fails)" },
                "cloud_auto_add": { "type": "boolean", "title": "Add all imported devices automatically", "default": true },
                "devices": {
                    "title": "Devices (JSON or YAML list; overrides imported values)",
                    "format": "textarea",
                    "description": "[{\"device_id\": \"...\", \"local_key\": \"...\", \"ip\": \"192.168.1.50\", \"version\": \"auto\", \"name\": \"Desk lamp\", \"type\": \"light\"}] — types: switch, plug, multi_switch, light, light_v1, dimmer, cover, climate, fan, ir, generic (+ \"entities\": [...])",
                    "examples": ["- device_id: bf0123...\n  local_key: 0123456789abcdef\n  name: Kitchen plug\n  type: plug"]
                },
                "discovery": { "type": "boolean", "title": "LAN discovery (UDP 6666/6667/7000 + probe)", "default": true }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let hub = ctx.hub.clone();
        let opts = ctx.entry.options.clone();
        let user = list_option(opts.get("devices"))?;
        let mut cloud_devs = list_option(opts.get("cloud_devices")).unwrap_or_default();
        if cloud_devs.is_empty() && sv(&opts, "cloud_client_id").is_some() {
            match tokio::time::timeout(Duration::from_secs(30), cloud_fetch(&opts, None)).await {
                Ok(Ok(d)) => {
                    tracing::info!("tuya: imported {} devices from the cloud project", d.len());
                    persist_cloud_devices(&hub, &ctx.entry.entry_id, &d)?;
                    cloud_devs = d;
                }
                Ok(Err(e)) => tracing::warn!("tuya cloud import: {e:#}"),
                Err(_) => tracing::warn!("tuya cloud import timed out"),
            }
        }
        let auto_add = ctx.opt_bool("cloud_auto_add").unwrap_or(true);
        let merged = merge_devices(&user, &cloud_devs, auto_add);
        let mut configs = vec![];
        for m in &merged {
            match parse_device(m) {
                Ok(c) => configs.push(c),
                // Imported devices may lack a key (e.g. never paired locally): skip, don't fail.
                Err(e) if !user.iter().any(|u| sv(u, "device_id") == sv(m, "device_id")) => tracing::warn!("tuya: skipping imported device: {e:#}"),
                Err(e) => return Err(e),
            }
        }
        let discovery = ctx.opt_bool("discovery").unwrap_or(true);
        let inner =
            Arc::new(Inner { entry_id: ctx.entry.entry_id.clone(), devices: Mutex::new(HashMap::new()), disc: Arc::new(Discovered::default()), discovery });
        if discovery {
            let d = inner.disc.clone();
            ctx.spawn(discovery::run(d, Duration::from_secs(60)));
        }
        for cfg in configs {
            add_device(ctx, &inner, cfg);
        }
        // Discovered-devices sensor.
        let disc_id = ctx.add_entity("discovered", "sensor", "Tuya discovered devices", None, None, None);
        {
            let hub = hub.clone();
            let inner2 = inner.clone();
            let publish = move || {
                let inner = &inner2;
                let devs = inner.devices.lock();
                let list = inner.disc.to_json(&|id| devs.contains_key(id));
                let unconfigured = list.iter().filter(|d| d["configured"] == false).count();
                hub.set_state(
                    &disc_id,
                    &list.len().to_string(),
                    json!({"friendly_name": "Tuya discovered devices", "icon": "mdi:radar", "devices": list, "unconfigured": unconfigured})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    Context::new(),
                );
            };
            publish();
            let disc = inner.disc.clone();
            ctx.spawn(async move {
                loop {
                    let _ = tokio::time::timeout(Duration::from_secs(30), disc.changed.notified()).await;
                    publish();
                }
            });
        }
        register_services(ctx, inner);
        Ok(())
    }
}

fn add_device(ctx: &mut SetupCtx, inner: &Arc<Inner>, cfg: DeviceConfig) {
    let hub = ctx.hub.clone();
    let (tx, rx) = mpsc::channel(32);
    let local_key = Arc::new(Mutex::new(cfg.local_key));
    let ir_layout = cfg.specs.iter().find_map(|s| match s.kind {
        Kind::Remote(l) if l != IrLayout::Auto => Some(l),
        _ => None,
    });
    let dev = Arc::new(TuyaDevice {
        cfg: cfg.clone(),
        tx,
        local_key: local_key.clone(),
        dps: Mutex::new(Dps::new()),
        available: AtomicBool::new(false),
        entities: Mutex::new(vec![]),
        ir_layout: Mutex::new(ir_layout),
        updates: broadcast::channel(64).0,
    });
    let device = Device {
        id: format!("tuya_{}", crate::core::slugify(&cfg.id)),
        name: cfg.name.clone(),
        manufacturer: Some("Tuya".into()),
        model: cfg.model.clone(),
        identifiers: vec![cfg.id.clone()],
        ..Default::default()
    };
    let owner: Arc<dyn EntityOwner> = Arc::new(TuyaOwner(dev.clone()));
    for (i, spec) in cfg.specs.iter().enumerate() {
        let controllable = !matches!(spec.kind, Kind::Sensor { .. } | Kind::BinarySensor { .. });
        let name = entity_name(&cfg, spec);
        let id = ctx.add_entity(&format!("{}-{}", cfg.id, spec.key), spec.domain(), &name, Some(device.clone()), None, controllable.then(|| owner.clone()));
        dev.entities.lock().push((id, i));
    }
    dev.publish(&hub);
    let mut query_dps: Vec<String> = cfg.specs.iter().flat_map(|s| s.dps()).collect();
    query_dps.sort();
    query_dps.dedup();
    if query_dps.is_empty() {
        query_dps.push("1".into());
    }
    let run_cfg = RunCfg {
        id: cfg.id.clone(),
        local_key,
        ip: cfg.ip.clone(),
        port: cfg.port,
        version: cfg.version,
        device22: cfg.device22,
        query_dps,
        heartbeat: HEARTBEAT,
        poll: cfg.poll,
    };
    let d2 = dev.clone();
    let sink: conn::Sink = Arc::new(move |ev| d2.on_event(&hub, ev));
    ctx.spawn(conn::run(run_cfg, inner.disc.clone(), rx, sink));
    inner.devices.lock().insert(cfg.id.clone(), dev);
}

/// Service handler capturing a clone of `Inner` per call.
macro_rules! inner_fn {
    ($inner:ident, |$hub:ident, $call:ident| $body:expr) => {{
        let captured = $inner.clone();
        std::sync::Arc::new(move |$hub: Arc<Hub>, $call: ServiceCall| {
            let $inner = captured.clone();
            Box::pin(async move { $body }) as futures::future::BoxFuture<'static, Result<Value>>
        }) as crate::core::ServiceFn
    }};
}

fn register_services(ctx: &mut SetupCtx, inner: Arc<Inner>) {
    let i = inner.clone();
    ctx.add_service(
        "tuya",
        "set_dp",
        "Set data point",
        "Write raw DP value(s) to a Tuya device",
        json!({
            "entity_id": { "description": "Any entity of the device (or use device_id / tuya_id)" },
            "tuya_id": { "description": "Tuya device id" },
            "dp": { "description": "DP number", "example": 1 },
            "value": { "description": "Value (bool / number / string)", "example": true },
            "dps": { "description": "Several DPs at once: {\"1\": true, \"2\": 500}" }
        }),
        inner_fn!(i, |hub, call| {
            let dev = i.device_for(&hub, &call)?;
            let mut dps = Dps::new();
            if let Some(Value::Object(m)) = call.data.get("dps") {
                dps.extend(m.clone());
            }
            if let Some(dp) = mapping::dp_of(call.data.get("dp")) {
                dps.insert(dp, call.data.get("value").cloned().ok_or_else(|| anyhow!("value required"))?);
            }
            if dps.is_empty() {
                bail!("dp + value (or dps) required");
            }
            dev.set(dps).await?;
            Ok(Value::Null)
        }),
    );
    let i = inner.clone();
    ctx.add_service(
        "tuya",
        "discover",
        "Discover devices",
        "Probe the LAN for Tuya devices and list them (id, ip, version, product key)",
        json!({ "duration": { "description": "Seconds to listen", "example": 6 } }),
        inner_fn!(i, |_hub, call| {
            let dur = Duration::from_secs_f64(call.get_f64("duration").unwrap_or(6.0).clamp(1.0, 60.0));
            if i.discovery {
                // Listener already running: just probe more often meanwhile.
                let sock = discovery::bind_udp(0)?;
                let target = std::net::SocketAddr::from(([255, 255, 255, 255], discovery::PROBE_PORT));
                let end = tokio::time::Instant::now() + dur;
                while tokio::time::Instant::now() < end {
                    let _ = discovery::probe(&sock, target).await;
                    tokio::time::sleep(discovery::PROBE_EVERY.min(end.saturating_duration_since(tokio::time::Instant::now()))).await;
                }
            } else {
                let _ = tokio::time::timeout(dur, discovery::run(i.disc.clone(), dur)).await;
            }
            let devs = i.devices.lock();
            Ok(json!({ "devices": i.disc.to_json(&|id| devs.contains_key(id)) }))
        }),
    );
    let i = inner.clone();
    // Cloud calls return device local keys (and sign with the project secret): admins only.
    ctx.add_service_access(
        crate::core::Access::Admin,
        "tuya",
        "refresh_keys",
        "Refresh local keys",
        "Re-import device ids and local keys from the Tuya cloud project (needed after re-pairing a device) and store them in the entry",
        json!({}),
        inner_fn!(i, |hub, _call| {
            let key = format!("{K_ENTRY}{}", i.entry_id);
            let e: ConfigEntry = hub.storage.get(&key)?.ok_or_else(|| anyhow!("entry not found"))?;
            let devs = cloud_fetch(&e.options, None).await?;
            persist_cloud_devices(&hub, &i.entry_id, &devs)?;
            let (mut updated, mut new) = (vec![], vec![]);
            let running = i.devices.lock().clone();
            for d in &devs {
                let Some(id) = sv(d, "device_id") else { continue };
                match running.get(&id) {
                    Some(dev) => {
                        if let Some(k) = sv(d, "local_key").and_then(|k| protocol::parse_local_key(&k).ok()) {
                            if *dev.local_key.lock() != k {
                                *dev.local_key.lock() = k;
                                let _ = dev.tx.send(Cmd::Reconnect).await;
                                updated.push(id);
                            }
                        }
                    }
                    None => new.push(id),
                }
            }
            Ok(json!({ "devices": devs.len(), "keys_updated": updated, "new_devices": new, "note": if new.is_empty() { "" } else { "reload the Tuya entry to add new devices" } }))
        }),
    );
    let i = inner.clone();
    // Cloud calls return device local keys (and sign with the project secret): admins only.
    ctx.add_service_access(
        crate::core::Access::Admin,
        "tuya",
        "cloud_import",
        "Import from cloud (preview)",
        "List devices + local keys from a Tuya IoT cloud project without storing them (uses the entry's credentials unless given)",
        json!({
            "client_id": { "description": "Access ID" },
            "client_secret": { "description": "Access Secret" },
            "region": { "description": "eu | eu-w | us | us-e | cn | in | sg" },
            "device_id": { "description": "Any device id of the account (optional)" }
        }),
        inner_fn!(i, |hub, call| {
            let mut opts: Map<String, Value> = hub.storage.get::<ConfigEntry>(&format!("{K_ENTRY}{}", i.entry_id))?.map(|e| e.options).unwrap_or_default();
            // No base URL from call data: the request is signed with the project
            // secret, so it only goes to the region's endpoint (or the entry's).
            if call.data.get("region").is_some_and(Value::is_string) {
                opts.remove("cloud_base_url");
            }
            for (src, dst) in
                [("client_id", "cloud_client_id"), ("client_secret", "cloud_client_secret"), ("region", "cloud_region"), ("device_id", "cloud_device_id")]
            {
                if let Some(v) = call.data.get(src).filter(|v| v.is_string()) {
                    opts.insert(dst.into(), v.clone());
                }
            }
            let mut devs = cloud_fetch(&opts, None).await?;
            for d in devs.iter_mut() {
                if let Some(a) = sv(d, "device_id").and_then(|id| i.disc.get(&id)) {
                    d.insert("ip".into(), json!(a.ip));
                    d.insert("version".into(), json!(a.version));
                }
            }
            Ok(json!({ "devices": devs }))
        }),
    );
    let i = inner;
    ctx.add_service(
        "tuya",
        "list_ir_codes",
        "List learned IR codes",
        "Learned IR codes per blaster: {device: {command: code}}",
        json!({ "entity_id": { "description": "IR blaster remote entity (optional: all)" } }),
        inner_fn!(i, |hub, call| {
            let devs: Vec<Arc<TuyaDevice>> = if call.entity_ids.is_empty() && call.get_str("tuya_id").is_none() {
                i.devices.lock().values().filter(|d| d.remote_spec().is_some()).cloned().collect()
            } else {
                vec![i.device_for(&hub, &call)?]
            };
            let mut out = Map::new();
            for d in devs {
                out.insert(d.cfg.id.clone(), json!({ "name": d.cfg.name, "codes": load_codes(&hub, &d.cfg.id) }));
            }
            Ok(Value::Object(out))
        }),
    );
}
