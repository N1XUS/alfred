//! LIFX bulbs and strips over the LAN protocol (binary UDP on port 56700,
//! no cloud account).
//!
//! Per device: unicast requests with up to 3 tries (1 s each), a `LightGet`
//! poll every 10 s (`scan_interval` option), quiet unavailable handling.
//! One light entity per device (brightness, hs on color models, color
//! temperature in the product's kelvin range, transition, flash, effects
//! "Pulse" / "Breathe" via `SetWaveform` and "Stop"). Multizone strips (Z,
//! Beam) are one light set as a whole (`SetColor` applies to every zone),
//! with the zone count as the `zones` attribute. Unique id: the MAC from
//! the reply header.

mod protocol;
#[cfg(test)]
mod tests;

use super::tvcommon;
use super::wifi_common::{self as wc, Availability, LightCaps, LightCmd, LightState, ScanFound};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use protocol::*;
use serde_json::{json, Map, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

const POLL: Duration = Duration::from_secs(10);
const TRY_TIMEOUT: Duration = Duration::from_secs(1);
const TRIES: usize = 3;

/// Unicast request/response channel to one device.
struct Conn {
    sock: UdpSocket,
    source: u32,
    seq: AtomicU8,
    target: Mutex<[u8; 6]>,
    busy: tokio::sync::Mutex<()>,
}

impl Conn {
    async fn new(addr: &str) -> Result<Self> {
        let sock = UdpSocket::bind("0.0.0.0:0").await?;
        sock.connect(addr).await.map_err(|e| anyhow!("{addr}: {e}"))?;
        Ok(Self { sock, source: rand::random::<u32>() | 1, seq: AtomicU8::new(0), target: Mutex::new([0; 6]), busy: Default::default() })
    }

    /// Send `typ` and wait for one of `want` (ACK for `ack_required` sets).
    async fn request(&self, typ: u16, payload: &[u8], want: &[u16]) -> Result<(Header, Vec<u8>)> {
        let _g = self.busy.lock().await;
        let mut buf = vec![0u8; 1500];
        for _ in 0..TRIES {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let target = *self.target.lock();
            let ack = want == [ACK];
            let h = Header { tagged: target == [0; 6], source: self.source, target, ack, res: !ack, seq, typ };
            if let Err(e) = self.sock.send(&packet(&h, payload)).await {
                tracing::debug!("lifx send: {e}");
            }
            let deadline = Instant::now() + TRY_TIMEOUT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let n = match tokio::time::timeout(left, self.sock.recv(&mut buf)).await {
                    Ok(Ok(n)) => n,
                    Ok(Err(_)) => continue,
                    Err(_) => break,
                };
                let Some((rh, p)) = parse(&buf[..n]) else { continue };
                if rh.source == self.source && rh.seq == seq && want.contains(&rh.typ) {
                    if target == [0; 6] && rh.target != [0; 6] {
                        *self.target.lock() = rh.target;
                    }
                    return Ok((rh, p.to_vec()));
                }
            }
        }
        bail!("no reply")
    }

    async fn set(&self, typ: u16, payload: &[u8]) -> Result<()> {
        self.request(typ, payload, &[ACK]).await.map(|_| ())
    }

    fn mac(&self) -> Option<String> {
        let t = *self.target.lock();
        tvcommon::norm_mac(&t.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
    }
}

struct Dev {
    conn: Conn,
    hub: Arc<Hub>,
    avail: Availability,
    entity: OnceLock<(String, String)>,
    caps: LightCaps,
    zones: Option<u32>,
    state: Mutex<LightMsg>,
}

impl Dev {
    async fn refresh(&self) -> Result<()> {
        let (_, p) = self.conn.request(LIGHT_GET, &[], &[LIGHT_STATE]).await?;
        *self.state.lock() = light_state(&p).ok_or_else(|| anyhow!("short LightState"))?;
        self.avail.ok();
        self.publish();
        Ok(())
    }

    fn fail(&self, e: &anyhow::Error) {
        if let Some((id, _)) = self.entity.get() {
            self.avail.fail(&self.hub, [id], e);
        }
    }

    fn publish(&self) {
        let Some((id, name)) = self.entity.get() else { return };
        let m = self.state.lock().clone();
        let white = m.color.sat == 0 || !self.caps.modes.contains(&"hs");
        let st = LightState {
            on: m.power > 0,
            brightness: Some(m.color.bri255().max(1)),
            mode: Some(if white { "color_temp" } else { "hs" }),
            hs: Some(m.color.hs()),
            kelvin: Some(m.color.kelvin as u32),
            ..Default::default()
        };
        let mut a = wc::light_attrs(&self.caps, &st);
        if let Some(z) = self.zones {
            a.insert("zones".into(), json!(z));
        }
        wc::set_keep_name(&self.hub, id, if st.on { "on" } else { "off" }, a, name);
    }

    async fn command(&self, service: &str, data: &Map<String, Value>) -> Result<()> {
        let cur = self.state.lock().clone();
        let c = LightCmd::parse(service, data, Some(cur.color.bri255()))?;
        let dur = c.transition.map(|t| (t * 1000.0).round() as u32).unwrap_or(0);
        if !c.on {
            self.conn.set(LIGHT_SET_POWER, &light_set_power(false, dur)).await?;
            self.state.lock().power = 0;
            self.publish();
            return Ok(());
        }
        let mut color = cur.color;
        if let (Some((h, s)), true) = (c.hs, self.caps.modes.contains(&"hs")) {
            (color.hue, color.sat) = (hue_u16(h), sat_u16(s));
        }
        if let Some(k) = c.kelvin {
            (color.kelvin, color.sat) = (crate::integrations::clamp_between(k, self.caps.min_kelvin, self.caps.max_kelvin) as u16, 0);
        }
        if let Some(b) = c.brightness {
            color.bri = bri_u16(b);
        }
        if color.bri == 0 {
            color.bri = 65535;
        }
        let off = cur.power == 0;
        let wave = match (c.effect.as_deref().map(str::to_ascii_lowercase).as_deref(), c.flash.as_deref()) {
            (Some("stop"), _) => {
                self.conn.set(SET_COLOR, &set_color(&cur.color, 0)).await?;
                return Ok(());
            }
            (Some("pulse"), _) => Some((WAVE_PULSE, 1000, 3.0)),
            (Some("breathe"), _) => Some((WAVE_SINE, 2000, 3.0)),
            (Some(e), _) => bail!("unknown effect {e:?}"),
            (None, Some("long")) => Some((WAVE_PULSE, 1000, 3.0)),
            (None, Some(_)) => Some((WAVE_PULSE, 500, 1.0)),
            (None, None) => None,
        };
        if let Some((form, period, cycles)) = wave {
            if off {
                self.conn.set(LIGHT_SET_POWER, &light_set_power(true, 0)).await?;
                self.state.lock().power = 65535;
            }
            // Requested color, else the current one with brightness toggled.
            let w = if color != cur.color { color } else { Hsbk { bri: if cur.color.bri > 32767 { 0 } else { 65535 }, ..cur.color } };
            self.conn.set(SET_WAVEFORM, &set_waveform(true, &w, period, cycles, 0, form)).await?;
            self.publish();
            return Ok(());
        }
        if color != cur.color {
            self.conn.set(SET_COLOR, &set_color(&color, if off { 0 } else { dur })).await?;
        }
        if off || c.is_plain_on() {
            self.conn.set(LIGHT_SET_POWER, &light_set_power(true, dur)).await?;
        }
        {
            let mut s = self.state.lock();
            (s.color, s.power) = (color, 65535);
        }
        self.publish();
        Ok(())
    }
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("lifx:{}", self.0.entity.get().map(|e| e.0.as_str()).unwrap_or_default())
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        self.0.command(&call.service, &call.data).await?;
        Ok(Value::Null)
    }
}

fn host_opt(ip: &str, port: u16) -> String {
    if port == PORT {
        ip.to_owned()
    } else {
        format!("{ip}:{port}")
    }
}

pub struct Lifx;

const META: Meta = Meta::new("lifx", "LIFX", "LIFX bulbs and strips over the LAN protocol (no cloud)").scan();

#[async_trait]
impl Integration for Lifx {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.70"] },
                "name": { "type": "string", "title": "Name (default: the bulb's label)" },
                "mac": { "type": "string", "title": "MAC (filled by scan)" },
                "scan_interval": { "type": "number", "title": "Poll interval (s)", "default": 10, "minimum": 1 }
            }
        })
    }
    async fn scan(&self) -> Result<Vec<ScanFound>> {
        scan_with(&wc::broadcast_targets(PORT), Duration::from_secs(2)).await
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let addr = if host.contains(':') { host.clone() } else { format!("{host}:{PORT}") };
        let conn = Conn::new(&addr).await?;
        let (_, v) = conn.request(GET_VERSION, &[], &[STATE_VERSION]).await.map_err(|e| anyhow!("cannot reach LIFX at {host}: {e:#}"))?;
        let prod = product(state_version(&v).map(|v| v.1).unwrap_or(0));
        let label = conn.request(GET_LABEL, &[], &[STATE_LABEL]).await.ok().map(|(_, p)| label(&p)).filter(|l| !l.is_empty());
        let fw = conn.request(GET_HOST_FIRMWARE, &[], &[STATE_HOST_FIRMWARE]).await.ok().and_then(|(_, p)| firmware(&p));
        let zones = if prod.multizone {
            conn.request(GET_COLOR_ZONES, &[0, 255], &[STATE_ZONE, STATE_MULTI_ZONE]).await.ok().and_then(|(h, p)| zone_count(h.typ, &p))
        } else {
            None
        };
        let mac = conn.mac().or_else(|| ctx.opt_str("mac").and_then(|m| tvcommon::norm_mac(&m))).unwrap_or_else(|| host.clone());
        let name = ctx.opt_str("name").or(label).unwrap_or_else(|| prod.name.clone());
        let caps = if prod.color { LightCaps::new(&["color_temp", "hs"]) } else { LightCaps::new(&["color_temp"]) }
            .kelvin(prod.min_k, prod.max_k)
            .effects(vec!["Pulse".into(), "Breathe".into(), "Stop".into()])
            .transition()
            .flash();
        let dev = Arc::new(Dev {
            conn,
            hub: ctx.hub.clone(),
            avail: Availability::new(format!("lifx {host}")),
            entity: OnceLock::new(),
            caps,
            zones,
            state: Default::default(),
        });
        dev.refresh().await.map_err(|e| anyhow!("reading LIFX state at {host}: {e:#}"))?;
        let device = Device {
            id: format!("lifx_{}", crate::core::slugify(&mac)),
            name: name.clone(),
            manufacturer: Some("LIFX".into()),
            model: Some(prod.name.clone()),
            sw_version: fw,
            identifiers: vec![mac.clone()],
            ..Default::default()
        };
        let id = ctx.add_entity(&mac, "light", &name, Some(device), None, Some(Arc::new(Owner(dev.clone()))));
        let _ = dev.entity.set((id, name));
        dev.publish();
        tracing::info!("lifx {host}: {} ({mac})", prod.name);
        let every = ctx.opt_f64("scan_interval").filter(|s| *s > 0.0).map(|s| super::secs_clamped(s, 0.0, 86_400.0)).unwrap_or(POLL);
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                if let Err(e) = dev.refresh().await {
                    dev.fail(&e);
                }
            }
        });
        Ok(())
    }
}

/// One-shot discovery: `GetService` (tagged, target 0) to `targets`, collect
/// `StateService` for `wait`, then `GetLabel` / `GetVersion` per responder.
pub async fn scan_with(targets: &[SocketAddr], wait: Duration) -> Result<Vec<ScanFound>> {
    let sock = wc::udp_socket(0)?;
    let source = rand::random::<u32>() | 1;
    let probe = packet(&Header { tagged: true, source, res: true, typ: GET_SERVICE, ..Default::default() }, &[]);
    let replies = wc::udp_collect(&sock, targets, &probe, wait).await;
    let mut found: Vec<(String, u16, [u8; 6])> = vec![];
    for (from, data) in replies {
        let Some((h, p)) = parse(&data) else { continue };
        let Some((1, port)) = (h.typ == STATE_SERVICE && h.source == source).then(|| state_service(p)).flatten() else { continue };
        let ip = from.ip().to_string();
        if !found.iter().any(|f| f.0 == ip) {
            found.push((ip, u16::try_from(port).unwrap_or(PORT), h.target));
        }
    }
    let infos = futures::future::join_all(found.into_iter().map(|(ip, port, mac)| async move {
        let host = host_opt(&ip, port);
        let conn = Conn::new(&format!("{ip}:{port}")).await.ok()?;
        *conn.target.lock() = mac;
        let label = conn.request(GET_LABEL, &[], &[STATE_LABEL]).await.ok().map(|(_, p)| label(&p)).filter(|l| !l.is_empty());
        let model = conn.request(GET_VERSION, &[], &[STATE_VERSION]).await.ok().and_then(|(_, p)| state_version(&p)).map(|v| product(v.1).name);
        let mut f = ScanFound::new(label.or_else(|| model.clone()).unwrap_or_else(|| "LIFX".into()), host).model(model).mac(conn.mac());
        f.host = ip;
        if let Some(m) = f.mac.clone() {
            f = f.option("mac", json!(m));
        }
        Some(f)
    }))
    .await;
    Ok(infos.into_iter().flatten().collect())
}
