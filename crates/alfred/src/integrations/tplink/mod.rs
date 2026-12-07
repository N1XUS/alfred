//! TP-Link Kasa / Tapo plugs, power strips, bulbs, light strips and dimmers
//! over the local network (python-kasa / HA `tplink` equivalent).
//!
//! Transports (see `protocol.rs`): legacy Kasa XOR on TCP 9999, KLAP v1/v2
//! and Tapo AES securePassthrough over HTTP. Payloads: Kasa IOT JSON or
//! Tapo SMART JSON (`device.rs`). Polled every `scan_interval` s (10).
//!
//! Options: `host` (IP, or `ip:port` = HTTP port for KLAP/AES — then XOR is
//! skipped in auto mode unless `port` is set), `port` (XOR TCP port, 9999),
//! `username` / `password` (TP-Link cloud account, used only to derive the
//! local auth hash), `protocol` (auto | xor | klap | aes), `name`,
//! `scan_interval`.

mod device;
mod protocol;
mod rsa;
#[cfg(test)]
mod tests;

use super::tvcommon::{clean_host, norm_mac, Backoff};
use super::wifi_common::{self, set_keep_name, Availability, ScanFound};
use super::{Integration, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use device::{Family, Info, Target};
use parking_lot::Mutex;
use protocol::{Proto, Transport};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

struct Dev {
    t: Transport,
    family: Family,
    name: String,
    info: Mutex<Option<Info>>,
    /// reading key → entity id.
    keys: Mutex<HashMap<String, String>>,
    /// entity id → command target.
    targets: Mutex<HashMap<String, Target>>,
    avail: Availability,
}

impl Dev {
    fn publish(&self, hub: &Arc<Hub>, info: &Info) {
        let keys = self.keys.lock().clone();
        for r in device::readings(info, &self.name) {
            if let Some(id) = keys.get(&r.key) {
                set_keep_name(hub, id, &r.state, r.attrs, &r.name);
            }
        }
    }

    async fn refresh(&self, hub: &Arc<Hub>) -> Result<()> {
        let prev = self.info.lock().clone();
        match device::fetch(&self.t, self.family, prev.as_ref()).await {
            Ok(mut info) => {
                if let Some(p) = &prev {
                    // Probed capabilities stick (a failed probe on one poll must not drop them).
                    info.has_emeter |= p.has_emeter;
                }
                self.avail.ok();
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
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("tplink:{}", self.0.t.addr)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let dev = &self.0;
        for id in &call.entity_ids {
            let Some(target) = dev.targets.lock().get(id).cloned() else { continue };
            let Some(mut info) = dev.info.lock().clone() else { bail!("{}: no state yet", dev.name) };
            let req = device::command(&mut info, &target, &call.service, &call.data)?;
            let resp = dev.t.query(&req).await?;
            match dev.family {
                Family::Iot => device::iot_check(&resp)?,
                Family::Smart => {
                    if let Some(c) = resp["error_code"].as_i64().filter(|c| *c != 0) {
                        bail!("{}: device error {c}", dev.name);
                    }
                }
            }
            dev.publish(&hub, &info);
            *dev.info.lock() = Some(info);
        }
        let _ = dev.refresh(&hub).await;
        Ok(Value::Null)
    }
}

pub struct Tplink;

#[async_trait]
impl Integration for Tplink {
    fn domain(&self) -> &'static str {
        "tplink"
    }
    fn name(&self) -> &'static str {
        "TP-Link Kasa / Tapo"
    }
    fn description(&self) -> &'static str {
        "TP-Link Kasa and Tapo plugs, power strips, bulbs, light strips and dimmers over the local network (no cloud)"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": {"type": "string", "title": "Host / IP (ip:port = HTTP port for KLAP/AES)", "examples": ["192.168.1.60"]},
                "username": {"type": "string", "title": "TP-Link account e-mail (KLAP / Tapo; only used to derive the local auth hash)"},
                "password": {"type": "string", "title": "TP-Link account password", "format": "password"},
                "protocol": {"type": "string", "title": "Protocol", "enum": ["auto", "xor", "klap", "aes"], "default": "auto"},
                "name": {"type": "string", "title": "Device name (default: from the device)"},
                "port": {"type": "integer", "title": "Legacy Kasa TCP port", "default": 9999},
                "scan_interval": {"type": "number", "title": "Poll interval (seconds)", "default": 10, "minimum": 0.1}
            }
        })
    }
    fn can_scan(&self) -> bool {
        true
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
        let info = device::fetch(&t, family, None).await.map_err(|e| anyhow!("cannot read TP-Link device at {host}: {e:#}"))?;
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
        let interval = Duration::from_secs_f64(ctx.opt_f64("scan_interval").unwrap_or(10.0).max(0.1));
        let dev = Arc::new(Dev { t, family, name: name.clone(), info: Mutex::new(None), keys: Default::default(), targets: Default::default(), avail: Availability::new(format!("tplink {host}")) });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(dev.clone()));
        for r in device::readings(&info, &name) {
            let uid = if r.key == "main" { mac.clone() } else { format!("{mac}_{}", r.key) };
            let id = ctx.add_entity(&uid, r.domain, &r.name, Some(device.clone()), None, r.target.is_some().then(|| owner.clone()));
            if let Some(t) = r.target {
                dev.targets.lock().insert(id.clone(), t);
            }
            dev.keys.lock().insert(r.key, id);
        }
        dev.publish(&ctx.hub, &info);
        tracing::info!("tplink {host}: {} {} over {} ({:?}), {} entities", info.model, name, dev.t.proto.as_str(), family, dev.keys.lock().len());
        *dev.info.lock() = Some(info);
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let mut backoff = Backoff::default();
            loop {
                let delay = if dev.avail.is_failing() { backoff.next_delay().max(interval) } else { interval };
                tokio::time::sleep(delay).await;
                if dev.refresh(&hub).await.is_ok() {
                    backoff.reset();
                }
            }
        });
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
        return Some(ScanFound::new(info.name, ip).model(Some(info.model.clone())).mac(Some(info.mac.clone())).option("protocol", json!("xor")).option("model", json!(info.model)));
    }
    let v: Value = serde_json::from_slice(data.get(16..)?).ok()?;
    let r = v.get("result")?;
    let model = r["device_model"].as_str().unwrap_or("TP-Link").to_owned();
    let enc = r.pointer("/mgt_encrypt_schm/encrypt_type").and_then(Value::as_str).unwrap_or("");
    let port = r.pointer("/mgt_encrypt_schm/http_port").and_then(Value::as_u64).unwrap_or(80);
    let ip = r["ip"].as_str().unwrap_or(&ip).to_owned();
    let host = if port == 80 { ip.clone() } else { format!("{ip}:{port}") };
    let mut f = ScanFound::new(format!("{model} ({ip})"), host).model(Some(model.clone())).mac(r["mac"].as_str().map(str::to_owned)).option("model", json!(model));
    f.host = ip;
    if let Some(p) = match enc.to_uppercase().as_str() {
        "KLAP" => Some("klap"),
        "AES" => Some("aes"),
        _ => None,
    } {
        f = f.option("protocol", json!(p));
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
