//! TP-Link Kasa / Tapo plugs, power strips, bulbs, light strips, dimmers
//! and Tapo hubs with their sub-GHz children (`hub.rs`) over the local
//! network (python-kasa / HA `tplink` equivalent).
//!
//! Transports (see `protocol.rs`): legacy Kasa XOR on TCP 9999, KLAP v1/v2
//! and Tapo AES securePassthrough over HTTP. Payloads: Kasa IOT JSON or
//! Tapo SMART JSON (`device.rs`). Polled every `scan_interval` s (10; hubs 5,
//! button trigger logs every 1.5 s while a button is paired).
//!
//! Options: `host` (IP, or `ip:port` = HTTP port for KLAP/AES — then XOR is
//! skipped in auto mode unless `port` is set), `port` (XOR TCP port, 9999),
//! `username` / `password` (TP-Link cloud account, used only to derive the
//! local auth hash), `protocol` (auto | xor | klap | aes), `name`,
//! `scan_interval`.

mod device;
mod hub;
mod protocol;
mod rsa;
#[cfg(test)]
mod tests;

use super::tvcommon::{clean_host, norm_mac, Backoff};
use super::wifi_common::{self, set_keep_name, Availability, ScanFound};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use device::{Family, Info, Reading, Target};
use parking_lot::Mutex;
use protocol::{Proto, Transport};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// Button (S200B / S200D) trigger-log poll interval.
const BUTTON_POLL: Duration = Duration::from_millis(1500);

struct Dev {
    t: Transport,
    family: Family,
    name: String,
    entry_id: String,
    /// Normalised MAC (unique-id base).
    mac: String,
    /// Registry id of the device itself (hub children point at it via `via_device`).
    device_id: String,
    info: Mutex<Option<Info>>,
    /// reading key → entity id.
    keys: Mutex<HashMap<String, String>>,
    /// entity id → command target.
    targets: Mutex<HashMap<String, Target>>,
    /// Entities registered after setup (hub children paired later).
    dynamic: Mutex<Vec<String>>,
    /// Hub child id → firmware last written to the registry.
    child_fw: Mutex<HashMap<String, Option<String>>>,
    /// Button child id → last trigger-log id seen.
    button_pos: Mutex<HashMap<String, Option<i64>>>,
    avail: Availability,
}

impl Dev {
    fn publish(&self, hub: &Arc<Hub>, info: &Info) {
        let keys = self.keys.lock().clone();
        let rs = device::readings(info, &self.name);
        for r in &rs {
            let Some(id) = keys.get(&r.key) else { continue };
            if r.domain == "event" && r.state != crate::core::STATE_UNAVAILABLE {
                // Event state = last event's time: only (re)set when it has none yet.
                let cur = hub.states.get(id);
                if cur.as_ref().is_some_and(|s| s.state != crate::core::STATE_UNAVAILABLE) {
                    continue;
                }
            }
            let (mut state, mut attrs) = (r.state.clone(), r.attrs.clone());
            if r.domain == "update" {
                crate::core::firmware::apply_skip(hub, id, &mut state, &mut attrs);
            }
            set_keep_name(hub, id, &state, attrs, &r.name);
        }
        if info.hub.is_some() {
            // Children no longer paired to the hub: unavailable (kept in the registry).
            let gone: Vec<String> = keys.iter().filter(|(k, _)| k.starts_with("hc_") && !rs.iter().any(|r| &r.key == *k)).map(|(_, id)| id.clone()).collect();
            wifi_common::mark_unavailable(hub, &gone);
        }
    }

    /// Registry device a reading belongs to (the device itself, or a hub child).
    fn device_for(&self, info: &Info, r: &Reading, own: &Device) -> Device {
        let Some(cid) = &r.child else { return own.clone() };
        let c = info.hub.as_ref().and_then(|h| h.children.iter().find(|c| c["device_id"].as_str() == Some(cid)));
        let c = c.cloned().unwrap_or(Value::Null);
        let model = c["model"].as_str().unwrap_or("Tapo").to_owned();
        Device {
            id: format!("tplink_{}", crate::core::slugify(cid)),
            name: hub::child_name(&c),
            manufacturer: Some("TP-Link".into()),
            model: Some(match c["hw_ver"].as_str() {
                Some(hw) if !hw.is_empty() => format!("{model} (hw {hw})"),
                _ => model,
            }),
            sw_version: hub::child_fw(&c),
            identifiers: vec![cid.clone()],
            via_device: Some(self.device_id.clone()),
            ..Default::default()
        }
    }

    /// Register one reading's entity (idempotent: re-attaches by unique id).
    fn register(self: &Arc<Self>, hub: &Arc<Hub>, info: &Info, r: &Reading, own: &Device) -> String {
        let uid = if r.key == "main" { self.mac.clone() } else { format!("{}_{}", self.mac, r.key) };
        let device = self.device_for(info, r, own);
        if let Some(cid) = &r.child {
            self.child_fw.lock().insert(cid.clone(), device.sw_version.clone());
        }
        let dev_id = hub.registry.upsert_device(Device { platform: "tplink".into(), ..device }).id;
        let owner: Option<Arc<dyn EntityOwner>> = r.target.is_some().then(|| Arc::new(Owner(self.clone())) as Arc<dyn EntityOwner>);
        let id = hub.register_entity("tplink", Some(&format!("{}:{uid}", self.entry_id)), r.domain, &r.name, Some(dev_id), None, owner);
        if let Some(t) = &r.target {
            self.targets.lock().insert(id.clone(), t.clone());
        }
        self.keys.lock().insert(r.key.clone(), id.clone());
        id
    }

    /// Register entities of hub children paired since setup; keep child firmware current.
    fn sync_children(self: &Arc<Self>, hub: &Arc<Hub>, info: &Info) {
        let Some(h) = &info.hub else { return };
        let own = hub.registry.device(&self.device_id).unwrap_or_default();
        let new: Vec<Reading> = {
            let keys = self.keys.lock();
            device::readings(info, &self.name).into_iter().filter(|r| !keys.contains_key(&r.key)).collect()
        };
        for r in new {
            tracing::info!("tplink {}: new hub child entity {}", self.t.addr, r.name);
            let id = self.register(hub, info, &r, &own);
            self.dynamic.lock().push(id);
        }
        for c in &h.children {
            let (cid, fw) = (hub::child_id(c), hub::child_fw(c));
            let mut seen = self.child_fw.lock();
            if seen.get(&cid).is_some_and(|old| *old != fw) && fw.is_some() {
                hub.registry.update_device(&format!("tplink_{}", crate::core::slugify(&cid)), |d| d.sw_version = fw.clone());
                seen.insert(cid, fw);
            }
        }
        if let Some(fw) = &info.fw {
            if own.sw_version.as_ref() != Some(fw) {
                hub.registry.update_device(&self.device_id, |d| d.sw_version = Some(fw.clone()));
            }
        }
    }

    async fn refresh(self: &Arc<Self>, hub: &Arc<Hub>) -> Result<()> {
        let prev = self.info.lock().clone();
        match device::fetch(&self.t, self.family, prev.as_ref(), hub.now_local()).await {
            Ok(mut info) => {
                if let Some(p) = &prev {
                    // Probed capabilities stick (a failed probe on one poll must not drop them).
                    info.has_emeter |= p.has_emeter;
                }
                self.avail.ok();
                self.sync_children(hub, &info);
                self.publish(hub, &info);
                *self.info.lock() = Some(info);
                Ok(())
            }
            Err(e) => {
                let ids: Vec<String> = self.keys.lock().values().cloned().collect();
                self.avail.fail(hub, &ids, &e);
                Err(e)
            }
        }
    }

    /// Poll every online button child's trigger log; fire `event` entities for new presses.
    async fn poll_buttons(&self, hub: &Arc<Hub>) {
        let buttons: Vec<String> = {
            let info = self.info.lock();
            let Some(h) = info.as_ref().and_then(|i| i.hub.as_ref()) else { return };
            h.children.iter().filter(|c| hub::kind(c) == hub::Kind::Button && hub::child_online(c)).map(hub::child_id).collect()
        };
        for cid in buttons {
            let logs = match self.t.query(&hub::trigger_logs_req(&cid)).await.and_then(|r| hub::parse_trigger_logs(&r)) {
                Ok(l) => l,
                Err(e) => {
                    tracing::debug!("tplink {}: trigger logs of {cid}: {e:#}", self.t.addr);
                    continue;
                }
            };
            let last = self.button_pos.lock().get(&cid).copied().flatten();
            let (new, pos) = hub::new_events(last, logs);
            self.button_pos.lock().insert(cid.clone(), pos);
            let Some(id) = self.keys.lock().get(&format!("{}button", hub::child_prefix(&cid))).cloned() else { continue };
            for ev in new {
                fire_event(hub, &id, &ev);
            }
        }
    }
}

/// Set an `event` entity to a new event (state = event time, strictly increasing).
fn fire_event(hub: &Arc<Hub>, id: &str, ev: &hub::ButtonEvent) {
    let cur = hub.states.get(id);
    let mut at = chrono::Utc::now();
    if let Some(prev) = cur.as_ref().and_then(|s| chrono::DateTime::parse_from_rfc3339(&s.state).ok()) {
        let floor = prev.with_timezone(&chrono::Utc) + chrono::Duration::milliseconds(1);
        at = at.max(floor);
    }
    let mut attrs = cur.map(|s| s.attributes).unwrap_or_default();
    attrs.insert("event_type".into(), json!(ev.event_type));
    attrs.insert("event_types".into(), json!(hub::BUTTON_EVENTS));
    attrs.insert("device_class".into(), json!("button"));
    match ev.rotate_deg {
        Some(d) => attrs.insert("rotate_deg".into(), json!(d)),
        None => attrs.remove("rotate_deg"),
    };
    hub.set_state(id, &at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true), attrs, crate::core::Context::new());
}

/// Dropped with the entry's tasks: entities added after setup go unavailable
/// and lose their owner (setup-time ones are handled by the entry manager).
struct DynGuard(Arc<Hub>, Arc<Dev>);

impl Drop for DynGuard {
    fn drop(&mut self) {
        let ids = self.1.dynamic.lock().clone();
        for id in &ids {
            self.0.services.remove_owner(id);
        }
        wifi_common::mark_unavailable(&self.0, &ids);
    }
}

struct Owner(Arc<Dev>);

impl Owner {
    /// `update.*` on the hub firmware entity.
    async fn firmware(&self, hub: &Arc<Hub>, id: &str, call: &ServiceCall) -> Result<()> {
        if crate::core::firmware::skip(hub, id, &call.service, &call.context)? {
            return Ok(());
        }
        if call.service != "install" {
            bail!("update.{} is not supported by TP-Link hubs", call.service);
        }
        crate::core::firmware::check_install(hub, id, &call.data)?;
        let dev = &self.0;
        hub::smart_check(&dev.t.query(&device::smart_req("fw_download", Value::Null)).await?)?;
        if let Some(h) = dev.info.lock().as_mut().and_then(|i| i.hub.as_mut()) {
            h.fw.installing_since = Some(std::time::Instant::now());
        }
        crate::core::firmware::mark_installing(hub, id, &call.context);
        Ok(())
    }
}

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("tplink:{}", self.0.t.addr)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let dev = &self.0;
        for id in &call.entity_ids {
            let Some(target) = dev.targets.lock().get(id).cloned() else { continue };
            if target == Target::Firmware {
                self.firmware(&hub, id, &call).await?;
                continue;
            }
            let Some(mut info) = dev.info.lock().clone() else { bail!("{}: no state yet", dev.name) };
            let req = device::command(&mut info, &target, &call.service, &call.data)?;
            let resp = dev.t.query(&req).await?;
            match dev.family {
                Family::Iot => device::iot_check(&resp)?,
                Family::Smart => hub::smart_check(&resp).map_err(|e| anyhow!("{}: {e:#}", dev.name))?,
            }
            dev.publish(&hub, &info);
            *dev.info.lock() = Some(info);
        }
        let _ = dev.refresh(&hub).await;
        Ok(Value::Null)
    }
}

pub struct Tplink;

const META: Meta = Meta::new("tplink", "TP-Link Kasa / Tapo", "TP-Link Kasa and Tapo plugs, power strips, bulbs, light strips, dimmers and Tapo hubs (sensors, buttons, radiator valves) over the local network (no cloud)").scan();

#[async_trait]
impl Integration for Tplink {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": {"type": "string", "title": "Host / IP (ip:port = HTTP port for KLAP/AES)", "examples": ["192.168.1.60"]},
                "username": {"type": "string", "title": "TP-Link account e-mail (KLAP / Tapo)"},
                "password": {"type": "string", "title": "TP-Link account password", "format": "password"},
                "protocol": {"type": "string", "title": "Protocol", "enum": ["auto", "xor", "klap", "aes"], "default": "auto",
                    "description": "aes is only for Tapo devices with old firmware: the device then receives your TP-Link password."},
                "name": {"type": "string", "title": "Device name (default: from the device)"},
                "port": {"type": "integer", "title": "Legacy Kasa TCP port", "default": 9999},
                "scan_interval": {"type": "number", "title": "Poll interval (seconds)", "minimum": 0.1}
            }
        })
    }
    async fn scan(&self) -> Result<Vec<ScanFound>> {
        scan_with(&wifi_common::broadcast_targets(9999), &wifi_common::broadcast_targets(20002), Duration::from_secs(3)).await
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let (ip, http_port) = match host.rsplit_once(':') {
            Some((ip, p)) if !ip.contains(':') => (ip.to_owned(), Some(p.parse::<u16>().map_err(|_| anyhow!("invalid port in host"))?)),
            _ => (host.clone(), None),
        };
        let xor_port = ctx.opt_f64("port").map(|p| p as u16);
        let xor_addr = format!("{ip}:{}", xor_port.unwrap_or(9999));
        let http_addr = format!("{ip}:{}", http_port.unwrap_or(80));
        let creds = protocol::candidates(ctx.opt_str("username"), ctx.opt_str("password"));
        let proto = ctx.opt_str("protocol").unwrap_or_else(|| "auto".into());
        let t = match proto.as_str() {
            "xor" => Transport::new(Proto::Xor, xor_addr, creds),
            "klap" => Transport::new(Proto::Klap, http_addr, creds),
            "aes" => Transport::new(Proto::Aes, http_addr, creds),
            "auto" => {
                let try_xor = http_port.is_none() || xor_port.is_some();
                Transport::detect(try_xor.then_some(xor_addr), http_addr, creds).await.map_err(|e| anyhow!("cannot reach TP-Link device at {host}: {e:#}"))?
            }
            other => bail!("unknown protocol {other:?} (auto, xor, klap, aes)"),
        };
        t.connect().await.map_err(|e| anyhow!("cannot reach TP-Link device at {host}: {e:#}"))?;
        let family = device::detect_family(&t).await;
        let info = device::fetch(&t, family, None, ctx.hub.now_local()).await.map_err(|e| anyhow!("cannot read TP-Link device at {host}: {e:#}"))?;
        let mac = norm_mac(&info.mac).unwrap_or_else(|| ip.clone());
        let name = ctx.opt_str("name").unwrap_or_else(|| info.name.clone());
        let device = Device {
            id: format!("tplink_{}", crate::core::slugify(&mac)),
            name: name.clone(),
            manufacturer: Some("TP-Link".into()),
            model: Some(match &info.hw {
                Some(hw) => format!("{} (hw {hw})", info.model),
                None => info.model.clone(),
            }),
            sw_version: info.fw.clone(),
            identifiers: vec![mac.clone()],
            ..Default::default()
        };
        let is_hub = info.hub.is_some();
        let interval = ctx.opt_secs("scan_interval", if is_hub { 5.0 } else { 10.0 }, 0.1, 86_400.0);
        let device_id = device.id.clone();
        let dev = Arc::new(Dev {
            t,
            family,
            name: name.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            mac: mac.clone(),
            device_id,
            info: Mutex::new(None),
            keys: Default::default(),
            targets: Default::default(),
            dynamic: Default::default(),
            child_fw: Default::default(),
            button_pos: Default::default(),
            avail: Availability::new(format!("tplink {host}")),
        });
        for r in device::readings(&info, &name) {
            let id = dev.register(&ctx.hub, &info, &r, &device);
            ctx.track_entity(&id);
        }
        dev.publish(&ctx.hub, &info);
        tracing::info!("tplink {host}: {} {} over {} ({:?}), {} entities", info.model, name, dev.t.proto.as_str(), family, dev.keys.lock().len());
        *dev.info.lock() = Some(info);
        let hub = ctx.hub.clone();
        let (d2, h2) = (dev.clone(), hub.clone());
        ctx.spawn(async move {
            let _guard = DynGuard(hub.clone(), dev.clone());
            let mut backoff = Backoff::default();
            loop {
                let delay = if dev.avail.is_failing() { backoff.next_delay().max(interval) } else { interval };
                tokio::time::sleep(delay).await;
                if dev.refresh(&hub).await.is_ok() {
                    backoff.reset();
                }
            }
        });
        if is_hub {
            // Buttons: trigger logs on a short interval (only queried while a button is paired).
            let every = interval.min(BUTTON_POLL);
            ctx.spawn(async move {
                d2.poll_buttons(&h2).await; // remember the log positions (fires nothing)
                loop {
                    tokio::time::sleep(every).await;
                    if !d2.avail.is_failing() {
                        d2.poll_buttons(&h2).await;
                    }
                }
            });
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- discovery

/// CRC-32 (IEEE, as zlib.crc32).
fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for b in data {
        c ^= *b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// TDP v2 probe for port 20002 (python-kasa `_AesDiscoveryQuery`): 16-byte
/// header (version 2, probe, flags 0x11, random secret, CRC32) + RSA key JSON.
pub fn tdp_query(pem: &str) -> Vec<u8> {
    let body = json!({"params": {"rsa_key": pem}}).to_string().into_bytes();
    let mut q = vec![2u8, 0, 0, 1];
    q.extend((body.len() as u16).to_be_bytes());
    q.extend([0x11, 0]);
    q.extend(rand::random::<u32>().to_be_bytes());
    q.extend(0x5A6B_7C8Du32.to_be_bytes());
    q.extend(body);
    let crc = crc32(&q);
    q[12..16].copy_from_slice(&crc.to_be_bytes());
    q
}

/// Parse one discovery reply. `tdp` = reply from port 20002 (16-byte header + JSON).
fn parse_reply(from: SocketAddr, data: &[u8], tdp: bool) -> Option<ScanFound> {
    let ip = from.ip().to_string();
    if !tdp {
        let v: Value = serde_json::from_slice(&protocol::xor_decrypt(data)).ok()?;
        let info = device::parse_iot(v.pointer("/system/get_sysinfo")?);
        return Some(
            ScanFound::new(info.name, ip)
                .model(Some(info.model.clone()))
                .mac(Some(info.mac.clone()))
                .option("protocol", json!("xor"))
                .option("model", json!(info.model)),
        );
    }
    let v: Value = serde_json::from_slice(data.get(16..)?).ok()?;
    let r = v.get("result")?;
    let model = r["device_model"].as_str().unwrap_or("TP-Link").to_owned();
    let enc = r.pointer("/mgt_encrypt_schm/encrypt_type").and_then(Value::as_str).unwrap_or("");
    let port = r.pointer("/mgt_encrypt_schm/http_port").and_then(Value::as_u64).unwrap_or(80);
    let ip = r["ip"].as_str().unwrap_or(&ip).to_owned();
    let host = if port == 80 { ip.clone() } else { format!("{ip}:{port}") };
    let mut f =
        ScanFound::new(format!("{model} ({ip})"), host).model(Some(model.clone())).mac(r["mac"].as_str().map(str::to_owned)).option("model", json!(model));
    f.host = ip;
    // "AES" is not taken over: that protocol hands the device the account password, and
    // anyone on the network can send this reply.
    if enc.eq_ignore_ascii_case("KLAP") {
        f = f.option("protocol", json!("klap"));
    }
    if let Some(t) = r["device_type"].as_str() {
        f = f.option("device_type", json!(t));
    }
    if let Some(m) = f.mac.clone() {
        f = f.option("mac", json!(m));
    }
    Some(f)
}

/// One-shot discovery: XOR `get_sysinfo` to `xor_targets` (port 9999) and the
/// TDP probe to `tdp_targets` (port 20002); replies collected for `wait`.
pub async fn scan_with(xor_targets: &[SocketAddr], tdp_targets: &[SocketAddr], wait: Duration) -> Result<Vec<ScanFound>> {
    let pem = protocol::rsa_key().await?.public_pem();
    let (s1, s2) = (wifi_common::udp_socket(0)?, wifi_common::udp_socket(0)?);
    let xor_payload = protocol::xor_encrypt(br#"{"system":{"get_sysinfo":{}}}"#);
    let tdp = tdp_query(&pem);
    let (a, b) = tokio::join!(wifi_common::udp_collect(&s1, xor_targets, &xor_payload, wait), wifi_common::udp_collect(&s2, tdp_targets, &tdp, wait));
    let mut out: Vec<ScanFound> = vec![];
    let replies = wifi_common::dedup_by_ip(a).into_iter().map(|r| (r, false)).chain(wifi_common::dedup_by_ip(b).into_iter().map(|r| (r, true)));
    for ((from, data), is_tdp) in replies {
        if let Some(f) = parse_reply(from, &data, is_tdp) {
            if !out.iter().any(|o| o.host == f.host) {
                out.push(f);
            }
        }
    }
    Ok(out)
}
