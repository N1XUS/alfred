//! Govee Wi-Fi lights over the Govee LAN API (enable "LAN Control" per
//! device in the Govee Home app). JSON over UDP: commands go to the device
//! on port 4003, and every device replies to the hub's IP on UDP 4002, so
//! one shared listener socket per reply port dispatches replies to the
//! entries by source IP. Each entry polls `devStatus` every `scan_interval`
//! seconds (default 10); 3 unanswered polls → unavailable. Commands update
//! the state optimistically. Scenes / segments are not supported.

mod protocol;
#[cfg(test)]
mod tests;

use super::wifi_common::{self, light_attrs, set_keep_name, Availability, LightCaps, LightCmd, ScanFound};
use super::{tvcommon, Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use protocol::Status;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::broadcast;

const DOMAIN: &str = "govee_light_local";
const SCAN_ADDR: &str = "239.255.255.250:4001";
const SCAN_PORT: u16 = 4001;
const CONTROL_PORT: u16 = 4003;
const REPLY_PORT: u16 = 4002;

// ---------------------------------------------------------------- shared reply listener

#[derive(Debug, Clone)]
struct Reply {
    ip: IpAddr,
    cmd: String,
    data: Value,
}

/// The one socket bound to the reply port. Commands are sent from it too.
/// Entries hold an `Arc`; when the last one goes the receive task stops.
struct Listener {
    sock: Arc<UdpSocket>,
    tx: broadcast::Sender<Reply>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

static LISTENERS: Lazy<Mutex<HashMap<u16, Weak<Listener>>>> = Lazy::new(Default::default);

fn listener(port: u16) -> Result<Arc<Listener>> {
    let mut m = LISTENERS.lock();
    if let Some(l) = m.get(&port).and_then(Weak::upgrade) {
        return Ok(l);
    }
    let sock = Arc::new(wifi_common::udp_socket(port).map_err(|e| anyhow!("cannot listen for Govee replies on UDP {port}: {e:#}"))?);
    let (tx, _) = broadcast::channel(64);
    let (s, t) = (sock.clone(), tx.clone());
    let task = tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        loop {
            match s.recv_from(&mut buf).await {
                Ok((n, from)) => {
                    if let Some((cmd, data)) = protocol::parse(&buf[..n]) {
                        let _ = t.send(Reply { ip: from.ip(), cmd, data });
                    }
                }
                Err(e) => {
                    tracing::debug!("govee listener {port}: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
    let l = Arc::new(Listener { sock, tx, task });
    m.retain(|_, w| w.strong_count() > 0);
    m.insert(port, Arc::downgrade(&l));
    Ok(l)
}

/// Send one scan request to `target` and collect `scan` replies arriving on
/// `listen_port` for `wait` (deduplicated by IP).
async fn scan_with(target: SocketAddr, listen_port: u16, wait: Duration) -> Result<Vec<ScanFound>> {
    let l = listener(listen_port)?;
    let mut rx = l.tx.subscribe();
    l.sock.send_to(&protocol::scan(), target).await.map_err(|e| anyhow!("sending Govee scan: {e}"))?;
    let deadline = Instant::now() + wait;
    let mut out: Vec<ScanFound> = vec![];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let r = match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(r)) => r,
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            _ => break,
        };
        let Some(i) = (r.cmd == "scan").then(|| protocol::scan_info(&r.data)).flatten() else { continue };
        let ip = if i.ip.is_empty() { r.ip.to_string() } else { i.ip.clone() };
        if out.iter().any(|f| f.host == ip) {
            continue;
        }
        let mac = protocol::mac_of(&i.device);
        let mut f = ScanFound::new(format!("Govee {}", i.sku), ip)
            .model(Some(i.sku.clone()))
            .mac(mac.clone())
            .option("device_id", json!(i.device))
            .option("model", json!(i.sku));
        if let Some(m) = mac {
            f = f.option("mac", json!(m));
        }
        if !i.wifi_soft.is_empty() {
            f = f.option("sw_version", json!(i.wifi_soft));
        }
        out.push(f);
    }
    Ok(out)
}

// ---------------------------------------------------------------- device

struct Dev {
    hub: Arc<Hub>,
    host: String,
    ctl: SocketAddr,
    listener: Arc<Listener>,
    name: String,
    entity_id: String,
    st: Mutex<Status>,
    avail: Availability,
}

fn caps() -> LightCaps {
    LightCaps::new(&["color_temp", "rgb"]).kelvin(protocol::MIN_KELVIN, protocol::MAX_KELVIN)
}

impl Dev {
    async fn send(&self, p: &[u8]) -> Result<()> {
        self.listener.sock.send_to(p, self.ctl).await.map(|_| ()).map_err(|e| anyhow!("govee {}: send: {e}", self.host))
    }

    fn publish(&self) {
        let st = self.st.lock().clone();
        set_keep_name(&self.hub, &self.entity_id, if st.on { "on" } else { "off" }, light_attrs(&caps(), &st.light_state()), &self.name);
    }

    async fn run(self: Arc<Self>, mut rx: broadcast::Receiver<Reply>, interval: Duration) {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut answered, mut missed) = (true, 0u32);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if !answered {
                        missed += 1;
                        if missed >= 3 {
                            self.avail.fail(&self.hub, [&self.entity_id], &anyhow!("no reply to {missed} status polls"));
                        }
                    }
                    answered = false;
                    if let Err(e) = self.send(&protocol::dev_status()).await {
                        tracing::debug!("{e:#}");
                    }
                }
                r = rx.recv() => match r {
                    Ok(r) if r.ip == self.ctl.ip() && r.cmd == "devStatus" => {
                        (answered, missed) = (true, 0);
                        self.avail.ok();
                        *self.st.lock() = protocol::status(&r.data);
                        self.publish();
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                },
            }
        }
    }
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("govee {}", self.0.host)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let d = &self.0;
        let st = d.st.lock().clone();
        let cmd = LightCmd::parse(&call.service, &call.data, st.light_state().brightness.filter(|_| st.on))?;
        for p in protocol::commands(&cmd, st.on) {
            d.send(&p).await?;
        }
        d.st.lock().apply(&cmd);
        d.publish();
        Ok(Value::Null)
    }
}

/// `ip` (control port 4003) or `ip:port`; returns (control addr, explicit port given).
async fn resolve(host: &str) -> Result<(SocketAddr, bool)> {
    let explicit = host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    let hp = if explicit { host.to_owned() } else { format!("{host}:{CONTROL_PORT}") };
    let a = tokio::net::lookup_host(&hp)
        .await
        .map_err(|e| anyhow!("cannot resolve {host}: {e}"))?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| anyhow!("{host} has no IPv4 address"))?;
    Ok((a, explicit))
}

pub struct GoveeLightLocal;

const META: Meta = Meta::new(DOMAIN, "Govee lights (LAN)", "Govee Wi-Fi lights over the local LAN API (enable \"LAN Control\" for the device in the Govee Home app). Use \"Scan network\" to find them; the hub listens on UDP 4002.").scan();

#[async_trait]
impl Integration for GoveeLightLocal {
    fn meta(&self) -> &Meta {
        &META
    }
    async fn scan(&self) -> Result<Vec<ScanFound>> {
        let target: SocketAddr = SCAN_ADDR.parse()?;
        scan_with(target, REPLY_PORT, Duration::from_secs(3)).await
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.23"], "description": "Filled in by Scan network. LAN Control must be enabled in the Govee Home app." },
                "name": { "type": "string", "title": "Name (default: entry title)" },
                "device_id": { "type": "string", "title": "Device id", "description": "Filled in by scan / learned at setup (8-byte id, e.g. 1F:80:C5:32:32:36:72:4E)." },
                "model": { "type": "string", "title": "Model (SKU)", "examples": ["H618A"] },
                "scan_interval": { "type": "number", "title": "Status poll interval (s)", "default": 10, "minimum": 2 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let (ctl, explicit) = resolve(&host).await?;
        #[cfg(test)]
        let listen_port = ctx.opt_f64("_listen_port").map_or(REPLY_PORT, |p| p as u16);
        #[cfg(not(test))]
        let listen_port = REPLY_PORT;
        let interval = ctx.opt_secs("scan_interval", 10.0, 0.05, 86_400.0);
        let l = listener(listen_port)?;
        let mut rx = l.tx.subscribe();

        // Status (required) and, without a known device id, a unicast scan
        // for the identity (id, SKU, firmware).
        let need_scan = ctx.opt_str("device_id").is_none();
        let send = |p: Vec<u8>, to: SocketAddr| {
            let s = l.sock.clone();
            async move { s.send_to(&p, to).await.map_err(|e| anyhow!("cannot send to Govee at {to}: {e}")) }
        };
        send(protocol::dev_status(), ctl).await?;
        if need_scan {
            let _ = send(protocol::scan(), SocketAddr::new(ctl.ip(), if explicit { ctl.port() } else { SCAN_PORT })).await;
        }
        let deadline = Instant::now() + Duration::from_secs_f64((interval.as_secs_f64() * 3.0).clamp(0.5, 3.0));
        let (mut status, mut info) = (None, None);
        while status.is_none() || (need_scan && info.is_none()) {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(r)) if r.ip == ctl.ip() => match r.cmd.as_str() {
                    "devStatus" => status = Some(protocol::status(&r.data)),
                    "scan" => info = protocol::scan_info(&r.data),
                    _ => {}
                },
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let Some(status) = status else {
            bail!("no reply from the Govee light at {host}: enable \"LAN Control\" for it in the Govee Home app and make sure the hub can receive UDP on port {listen_port}");
        };

        let device_id = ctx.opt_str("device_id").or_else(|| info.as_ref().map(|i| i.device.clone()));
        let sku = ctx.opt_str("model").or_else(|| info.as_ref().map(|i| i.sku.clone()).filter(|s| !s.is_empty()));
        let sw = ctx.opt_str("sw_version").or_else(|| info.as_ref().map(|i| i.wifi_soft.clone()).filter(|s| !s.is_empty()));
        if let (Some(i), true) = (&info, need_scan) {
            let mut o = Map::new();
            o.insert("device_id".into(), json!(i.device));
            if !i.sku.is_empty() {
                o.insert("model".into(), json!(i.sku));
            }
            tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o)?;
        }
        let uid = device_id.clone().unwrap_or_else(|| ctl.ip().to_string());
        let mac = device_id.as_deref().and_then(protocol::mac_of);
        let title = ctx.entry.title.trim();
        let name = ctx.opt_str("name").unwrap_or_else(|| {
            if title.is_empty() || title == self.name() {
                format!("Govee {}", sku.as_deref().unwrap_or(&host))
            } else {
                title.to_owned()
            }
        });
        let mut identifiers = vec![uid.clone()];
        identifiers.extend(mac);
        let device = Device {
            id: format!("govee_{}", crate::core::slugify(&uid)),
            name: name.clone(),
            manufacturer: Some("Govee".into()),
            model: sku,
            sw_version: sw,
            identifiers,
            ..Default::default()
        };
        let entity_id = ctx.add_entity(&uid, "light", &name, Some(device), None, None);
        let dev = Arc::new(Dev {
            hub: ctx.hub.clone(),
            host: host.clone(),
            ctl,
            listener: l,
            name,
            entity_id,
            st: Mutex::new(status),
            avail: Availability::new(format!("govee {host}")),
        });
        ctx.hub.services.set_owner(&dev.entity_id, Arc::new(Owner(dev.clone())));
        dev.publish();
        tracing::info!("govee {host}: {}", dev.name);
        ctx.spawn(dev.run(rx, interval));
        Ok(())
    }
}
