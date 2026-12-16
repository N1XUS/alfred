//! WiZ (Signify) bulbs, strips, plugs and fans over the local UDP API (HA
//! `wiz` / pywizlight equivalent). No cloud, no account. See docs/wiz.md.
//!
//! - Requests: JSON to the device's UDP 38899 from a per-device connected
//!   socket; WiZ drops packets, so each request is re-sent up to 5 times with
//!   growing waits (~5 s in all) before the device counts as unreachable.
//! - Push: the hub registers with every device (`registration`, again every
//!   20 s like HA); devices then send `syncPilot` to the hub's UDP 38900 (one
//!   shared listener). Polling `getPilot` (+ `getPower` on metering plugs)
//!   every `scan_interval` s (15) is the fallback; skipped while pushes arrive.
//! - Setup: config flow by IP, or an empty address = one broadcast discovery
//!   and a pick list. One entry per device (keyed by MAC).

mod protocol;
#[cfg(test)]
mod tests;

use super::tvcommon::{self, clean_host};
use super::wifi_common::{self, light_attrs, num_str, sensor_attrs, set_keep_name, Availability, LightCmd, ScanFound};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{features, Attributes, EntityOwner, Hub, ServiceCall};
use crate::flows::{schema_with_defaults, FlowCtx, FlowResult};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use protocol::{BulbType, Class, Pilot};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::broadcast;

const DOMAIN: &str = "wiz";
/// Re-register for pushes this often (HA: 20 s).
const REGISTER_EVERY: Duration = Duration::from_secs(20);
/// Retry waits, as multiples of the base wait (300 ms on a real LAN).
const RETRY_STEPS: [u32; 5] = [1, 2, 3, 5, 7];
const BASE_WAIT: Duration = Duration::from_millis(if cfg!(test) { 30 } else { 300 });
const DISCOVERY_WAIT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 3000 });

// ---------------------------------------------------------------- transport

/// One device's request channel: a connected UDP socket (replies come from
/// the device's port 38899 to this socket's port).
struct Conn {
    addr: SocketAddr,
    sock: UdpSocket,
    busy: tokio::sync::Mutex<()>,
    base: Duration,
}

impl Conn {
    async fn open(addr: SocketAddr, base: Duration) -> Result<Self> {
        let sock = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await?;
        sock.connect(addr).await.map_err(|e| anyhow!("cannot reach {addr}: {e}"))?;
        Ok(Self { addr, sock, busy: tokio::sync::Mutex::new(()), base })
    }

    /// The hub's address as the device sees it (the push target).
    fn local_ip(&self) -> Option<IpAddr> {
        self.sock.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified())
    }

    /// Fire and forget (registration keep-alive).
    async fn send(&self, payload: &[u8]) {
        if let Err(e) = self.sock.send(payload).await {
            tracing::debug!("wiz {}: send: {e}", self.addr);
        }
    }

    /// Request with retries; the reply's `result`. A device `error` (e.g. an
    /// unknown method on old firmware) fails at once.
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let payload = protocol::request(method, params);
        let _g = self.busy.lock().await;
        let mut buf = vec![0u8; 2048];
        // Late replies of an earlier request.
        while self.sock.try_recv(&mut buf).is_ok() {}
        for step in RETRY_STEPS {
            let _ = self.sock.send(&payload).await;
            let deadline = tokio::time::Instant::now() + self.base * step;
            loop {
                match tokio::time::timeout_at(deadline, self.sock.recv(&mut buf)).await {
                    Ok(Ok(n)) => {
                        let Some(r) = protocol::parse(&buf[..n]) else { continue };
                        if r.method != method {
                            continue;
                        }
                        if let Some(e) = r.error {
                            bail!("WiZ {}: {method}: {e}", self.addr);
                        }
                        return Ok(r.body);
                    }
                    // ICMP unreachable etc.: wait out this attempt.
                    Ok(Err(_)) => tokio::time::sleep_until(deadline).await,
                    Err(_) => break,
                }
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
        }
        bail!("no reply from the WiZ device at {} ({method})", self.addr)
    }
}

/// `ip` (port 38899) or `ip:port`.
async fn resolve(host: &str) -> Result<SocketAddr> {
    let explicit = host.rsplit_once(':').is_some_and(|(h, p)| !h.contains(':') && p.parse::<u16>().is_ok());
    let hp = if explicit { host.to_owned() } else { format!("{host}:{}", protocol::PORT) };
    let found = tokio::net::lookup_host(hp.as_str()).await.map_err(|e| anyhow!("cannot resolve {host}: {e}"))?.find(SocketAddr::is_ipv4);
    found.ok_or_else(|| anyhow!("{host} has no IPv4 address"))
}

// ---------------------------------------------------------------- push listener

#[derive(Debug, Clone)]
struct Push {
    ip: IpAddr,
    method: String,
    params: Value,
}

/// The one socket on the push port; entries hold an `Arc`, the task stops with the last.
struct Listener {
    tx: broadcast::Sender<Push>,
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
    let sock = wifi_common::udp_socket(port).map_err(|e| anyhow!("cannot listen for WiZ pushes on UDP {port}: {e:#}"))?;
    let (tx, _) = broadcast::channel(64);
    let t = tx.clone();
    let task = tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        loop {
            match sock.recv_from(&mut buf).await {
                Ok((n, from)) => {
                    if let Some(r) = protocol::parse(&buf[..n]).filter(|r| protocol::is_push(&r.method)) {
                        let _ = t.send(Push { ip: from.ip(), method: r.method, params: r.body });
                    }
                }
                Err(e) => {
                    tracing::debug!("wiz push listener {port}: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
    let l = Arc::new(Listener { tx, task });
    m.retain(|_, w| w.strong_count() > 0);
    m.insert(port, Arc::downgrade(&l));
    Ok(l)
}

// ---------------------------------------------------------------- discovery

#[cfg(test)]
static TEST_TARGETS: Lazy<Mutex<Vec<SocketAddr>>> = Lazy::new(Default::default);

/// Broadcast targets of a discovery (tests: only what they set, never the LAN).
fn scan_targets() -> Vec<SocketAddr> {
    #[cfg(test)]
    return TEST_TARGETS.lock().clone();
    #[cfg(not(test))]
    wifi_common::broadcast_targets(protocol::PORT)
}

/// Read a device's identity (MAC, module, firmware) and type.
async fn identify(conn: &Conn) -> Result<(String, BulbType)> {
    let sys = conn.call("getSystemConfig", json!({})).await?;
    let (mac, _, _) = protocol::system_config(&sys).ok_or_else(|| anyhow!("WiZ {}: getSystemConfig without a MAC", conn.addr))?;
    let model = conn.call("getModelConfig", json!({})).await.ok();
    let user = if model.as_ref().is_some_and(|m| m["cctRange"].is_array()) { None } else { conn.call("getUserConfig", json!({})).await.ok() };
    Ok((mac, protocol::bulb_type(&sys, model.as_ref(), user.as_ref())))
}

/// One-shot discovery: the `registration` probe (register = false) to
/// `targets`, replies collected for `wait`, then each device asked for its
/// module name (best effort).
async fn scan_with(targets: &[SocketAddr], wait: Duration, base: Duration) -> Result<Vec<ScanFound>> {
    if targets.is_empty() {
        return Ok(vec![]);
    }
    let sock = wifi_common::udp_socket(0)?;
    let replies = wifi_common::udp_collect(&sock, targets, &protocol::registration("1.2.3.4", false), wait).await;
    drop(sock);
    let mut seen: Vec<(SocketAddr, String)> = vec![];
    for (from, data) in wifi_common::dedup_by_ip(replies) {
        let Some(r) = protocol::parse(&data).filter(|r| r.method == "registration") else { continue };
        let Some(mac) = r.body["mac"].as_str().and_then(tvcommon::norm_mac) else { continue };
        if !seen.iter().any(|(_, m)| *m == mac) {
            seen.push((from, mac));
        }
    }
    let found = futures::future::join_all(seen.into_iter().map(|(addr, mac)| async move {
        let t = match Conn::open(addr, base).await {
            Ok(c) => identify(&c).await.ok().map(|(_, t)| t),
            Err(_) => None,
        };
        let host = if addr.port() == protocol::PORT { addr.ip().to_string() } else { addr.to_string() };
        let label = t.as_ref().map_or("Light", |t| t.class.label());
        let mut f = ScanFound::new(format!("WiZ {label} {}", mac_tail(&mac)), host)
            .model(t.as_ref().map(|t| t.module.clone()))
            .mac(Some(mac.clone()))
            .option("mac", json!(mac));
        if let Some(fw) = t.and_then(|t| t.fw) {
            f = f.option("sw_version", json!(fw));
        }
        f
    }))
    .await;
    Ok(found)
}

fn mac_tail(mac: &str) -> String {
    mac.replace(':', "")[6..].to_uppercase()
}

// ---------------------------------------------------------------- device

#[derive(Default)]
struct Ids {
    main: String,
    fan: Option<String>,
    power: Option<String>,
    speed: Option<String>,
}

impl Ids {
    fn all(&self) -> Vec<String> {
        std::iter::once(self.main.clone()).chain(self.fan.clone()).chain(self.power.clone()).chain(self.speed.clone()).collect()
    }
}

struct Dev {
    hub: Arc<Hub>,
    host: String,
    conn: Conn,
    t: BulbType,
    name: String,
    ids: Ids,
    pilot: Mutex<Pilot>,
    power_w: Mutex<Option<f64>>,
    /// Effect speed used for the next scene (10-200).
    speed: Mutex<u8>,
    last_push: Mutex<Option<Instant>>,
    avail: Availability,
    /// Keeps the shared push listener open while this entry runs.
    _push: Option<Arc<Listener>>,
}

impl Dev {
    fn publish(&self) {
        let p = self.pilot.lock().clone();
        let onoff = |b: bool| if b { "on" } else { "off" };
        if self.t.class.is_light() {
            let mut a = light_attrs(&self.t.caps(), &p.light_state(&self.t));
            let multi = self.t.multicolor_effects();
            if !multi.is_empty() {
                a.insert("multicolor_effects".into(), json!(multi));
            }
            set_keep_name(&self.hub, &self.ids.main, onoff(p.on), a, &self.name);
        } else {
            let a: Attributes = json!({"device_class": "outlet"}).as_object().cloned().unwrap_or_default();
            set_keep_name(&self.hub, &self.ids.main, onoff(p.on), a, &self.name);
        }
        if let Some(id) = &self.ids.fan {
            use features::fan as F;
            let steps = self.t.fan_speeds;
            let on = p.fan_on.unwrap_or(false);
            let mut a = Attributes::new();
            a.insert("supported_features".into(), json!(F::SET_SPEED | F::PRESET_MODE | F::DIRECTION | F::TURN_ON | F::TURN_OFF));
            a.insert("percentage_step".into(), json!(100.0 / steps as f64));
            a.insert("percentage".into(), json!(if on { protocol::speed_to_pct(p.fan_speed.unwrap_or(1), steps) } else { 0 }));
            a.insert("preset_modes".into(), json!(["breeze"]));
            a.insert("preset_mode".into(), if p.fan_mode == Some(2) { json!("breeze") } else { Value::Null });
            a.insert("direction".into(), json!(if p.fan_reverse == Some(true) { "reverse" } else { "forward" }));
            set_keep_name(&self.hub, id, onoff(on), a, &format!("{} Fan", self.name));
        }
        if let Some(id) = &self.ids.speed {
            let v = p.speed.unwrap_or(*self.speed.lock());
            let a: Attributes = json!({"min": protocol::MIN_SPEED, "max": protocol::MAX_SPEED, "step": 1, "mode": "slider", "unit_of_measurement": "%", "entity_category": "config", "icon": "mdi:speedometer"}).as_object().cloned().unwrap_or_default();
            set_keep_name(&self.hub, id, &v.to_string(), a, &format!("{} Effect speed", self.name));
        }
        if let (Some(id), Some(w)) = (&self.ids.power, *self.power_w.lock()) {
            set_keep_name(&self.hub, id, &num_str(w, 1), sensor_attrs("power"), &format!("{} Power", self.name));
        }
    }

    async fn refresh(&self, with_pilot: bool) -> Result<()> {
        if with_pilot {
            let r = self.conn.call("getPilot", json!({})).await?;
            let mut p = protocol::pilot(&r);
            let prev = self.pilot.lock().clone();
            p.speed = p.speed.or(prev.speed);
            *self.pilot.lock() = p;
        }
        if self.ids.power.is_some() {
            let r = self.conn.call("getPower", json!({})).await?;
            *self.power_w.lock() = r["power"].as_f64().map(|mw| mw / 1000.0);
        }
        self.avail.ok();
        self.publish();
        Ok(())
    }

    async fn register(&self) {
        if let Some(ip) = self.conn.local_ip() {
            self.conn.send(&protocol::registration(&ip.to_string(), true)).await;
        }
    }

    async fn set_pilot(&self, params: Map<String, Value>) -> Result<()> {
        let r = self.conn.call("setPilot", Value::Object(params.clone())).await?;
        if r.get("success").and_then(Value::as_bool) == Some(false) {
            bail!("WiZ {}: setPilot rejected {}", self.host, Value::Object(params));
        }
        self.avail.ok();
        self.pilot.lock().apply(&params);
        self.publish();
        Ok(())
    }

    async fn run(self: Arc<Self>, rx: Option<broadcast::Receiver<Push>>, interval: Duration) {
        let mut poll = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut reg = tokio::time::interval(REGISTER_EVERY);
        reg.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut rx = rx;
        loop {
            tokio::select! {
                _ = reg.tick(), if rx.is_some() => self.register().await,
                _ = poll.tick() => {
                    let pushed = self.last_push.lock().is_some_and(|t| t.elapsed() < interval) && !self.avail.is_failing();
                    if pushed && self.ids.power.is_none() {
                        continue;
                    }
                    if let Err(e) = self.refresh(!pushed).await {
                        self.avail.fail(&self.hub, &self.ids.all(), &e);
                    }
                }
                m = async { rx.as_mut().unwrap().recv().await }, if rx.is_some() => match m {
                    Ok(m) if m.ip == self.conn.addr.ip() => {
                        if m.method == "firstBeat" {
                            // Rebooted: register again right away.
                            self.register().await;
                            continue;
                        }
                        self.pilot.lock().merge_push(&m.params);
                        *self.last_push.lock() = Some(Instant::now());
                        self.avail.ok();
                        self.publish();
                    }
                    Err(broadcast::error::RecvError::Closed) => rx = None,
                    _ => {}
                },
            }
        }
    }
}

struct Owner(Arc<Dev>);

fn rgbw_of(data: &Map<String, Value>) -> Option<[u8; 4]> {
    let a = data.get("rgbw_color")?.as_array().filter(|a| a.len() >= 4)?;
    let v: Vec<u8> = a.iter().take(4).map(|x| x.as_f64().unwrap_or(0.0).round().clamp(0.0, 255.0) as u8).collect();
    Some([v[0], v[1], v[2], v[3]])
}

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("wiz {}", self.0.host)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let d = &self.0;
        for id in &call.entity_ids {
            let svc = call.service.as_str();
            let params = if *id == d.ids.main && d.t.class.is_light() {
                let p = d.pilot.lock().clone();
                let cur = (p.dimming > 0 && p.on).then(|| wifi_common::pct_to_255(p.dimming as f64));
                let mut cmd = LightCmd::parse(svc, &call.data, cur)?;
                let rgbw = rgbw_of(&call.data).filter(|_| cmd.on);
                if rgbw.is_some() {
                    (cmd.rgb, cmd.kelvin) = (None, None);
                }
                protocol::light_params(&d.t, &cmd, rgbw, Some(*d.speed.lock()))?
            } else if *id == d.ids.main {
                match svc {
                    "turn_on" | "turn_off" => [("state".to_owned(), json!(svc == "turn_on"))].into_iter().collect(),
                    other => bail!("switch.{other} is not supported"),
                }
            } else if Some(id) == d.ids.fan.as_ref() {
                fan_params(&d.t, svc, &call.data)?
            } else if Some(id) == d.ids.speed.as_ref() {
                if svc != "set_value" {
                    bail!("number.{svc} is not supported");
                }
                let v = call.data.get("value").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("value is required"))?;
                let v = v.round().clamp(protocol::MIN_SPEED as f64, protocol::MAX_SPEED as f64) as u8;
                *d.speed.lock() = v;
                let scene = d.pilot.lock().scene;
                if scene == 0 || scene == 1000 {
                    d.pilot.lock().speed = Some(v);
                    d.publish();
                    continue;
                }
                [("sceneId".to_owned(), json!(scene)), ("speed".to_owned(), json!(v))].into_iter().collect()
            } else {
                continue;
            };
            d.set_pilot(params).await?;
        }
        Ok(Value::Null)
    }
}

/// `setPilot` params for a fan service.
fn fan_params(t: &BulbType, svc: &str, data: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut p = Map::new();
    let pct = data.get("percentage").and_then(Value::as_f64);
    let preset = data.get("preset_mode").and_then(Value::as_str);
    match svc {
        "turn_off" => {
            p.insert("fanState".into(), json!(0));
        }
        "turn_on" | "set_percentage" | "set_preset_mode" => {
            if svc == "set_percentage" && pct.is_none() {
                bail!("percentage is required");
            }
            if svc == "set_preset_mode" && preset.is_none() {
                bail!("preset_mode is required");
            }
            if pct == Some(0.0) {
                p.insert("fanState".into(), json!(0));
                return Ok(p);
            }
            p.insert("fanState".into(), json!(1));
            if let Some(pct) = pct {
                p.insert("fanSpeed".into(), json!(protocol::pct_to_speed(pct, t.fan_speeds)));
                if preset.is_none() {
                    p.insert("fanMode".into(), json!(1));
                }
            }
            match preset {
                Some("breeze") => {
                    p.insert("fanMode".into(), json!(2));
                }
                Some(other) => bail!("unknown preset mode {other:?} (breeze)"),
                None => {}
            }
        }
        "set_direction" => {
            let dir = data.get("direction").and_then(Value::as_str).unwrap_or_default();
            let rev = match dir {
                "forward" => 0,
                "reverse" => 1,
                _ => bail!("direction must be forward or reverse"),
            };
            p.insert("fanRevrs".into(), json!(rev));
        }
        other => bail!("fan.{other} is not supported"),
    }
    Ok(p)
}

// ---------------------------------------------------------------- integration

pub struct Wiz;

const META: Meta = Meta::new(DOMAIN, "WiZ", "WiZ bulbs, light strips, smart plugs and fans over the local network (UDP, no cloud or account)").scan();

fn address_form(values: &Map<String, Value>) -> FlowResult {
    let schema = json!({
        "type": "object",
        "properties": {
            "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.50"], "description": "Leave empty to search the network." }
        }
    });
    FlowResult::form("user", schema_with_defaults(&schema, values)).with_title_msg(Msg::new("flows.step.address")).with_msg(Msg::new("flows.wiz.user"))
}

fn pick_form(ctx: &FlowCtx) -> FlowResult {
    let found: Vec<Value> = ctx.context.get("found").and_then(Value::as_array).cloned().unwrap_or_default();
    let ids: Vec<Value> = found.iter().map(|f| f["mac"].clone()).collect();
    let names: Vec<Value> = found
        .iter()
        .map(|f| {
            json!(format!(
                "{} ({}{})",
                f["name"].as_str().unwrap_or("WiZ"),
                f["host"].as_str().unwrap_or(""),
                f["model"].as_str().map(|m| format!(", {m}")).unwrap_or_default()
            ))
        })
        .collect();
    let schema = json!({ "type": "object", "required": ["device"], "properties": {
        "device": { "type": "string", "title": "Device", "enum": ids, "enumNames": names, "default": ids.first().cloned().unwrap_or(Value::Null) } } });
    FlowResult::form("pick_device", schema)
        .last_step()
        .with_title_msg(Msg::new("flows.wiz.pick_device"))
        .with_msg(Msg::new("flows.wiz.pick_device_hint").p("n", found.len()))
}

fn create(name: &str, host: &str, mac: &str) -> FlowResult {
    let data: Map<String, Value> = [("host".to_owned(), json!(host)), ("mac".to_owned(), json!(mac))].into_iter().collect();
    FlowResult::create(name, data)
}

#[async_trait]
impl Integration for Wiz {
    fn meta(&self) -> &Meta {
        &META
    }
    async fn scan(&self) -> Result<Vec<ScanFound>> {
        scan_with(&scan_targets(), DISCOVERY_WAIT, BASE_WAIT).await
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.50"] },
                "mac": { "type": "string", "title": "MAC address", "description": "Filled in at setup." },
                "name": { "type": "string", "title": "Device name (default: from the device)" },
                "scan_interval": { "type": "number", "title": "Poll interval (seconds)", "default": 15, "minimum": 5 }
            }
        })
    }
    fn option_keys(&self) -> &'static [&'static str] {
        &["scan_interval"]
    }
    fn config_flow(&self) -> bool {
        true
    }

    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        match (step_id, input) {
            ("user", None) => Ok(address_form(&ctx.discovery)),
            ("user", Some(input)) => {
                let typed = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default();
                if typed.is_empty() {
                    let found = self.scan().await.unwrap_or_default();
                    let fresh: Vec<Value> = found
                        .into_iter()
                        .filter(|f| !f.mac.as_deref().is_some_and(|m| ctx.configured("mac", m)) && !ctx.configured("host", &f.host))
                        .map(|f| json!({"mac": f.mac, "host": f.host, "name": f.name, "model": f.model}))
                        .collect();
                    if fresh.is_empty() {
                        return Ok(address_form(&input).with_error_msg("base", Msg::new("flows.wiz.none_found")));
                    }
                    ctx.context.insert("found".into(), Value::Array(fresh));
                    return Ok(pick_form(ctx));
                }
                let Ok(host) = clean_host(typed) else {
                    return Ok(address_form(&input).with_error_msg("host", Msg::new("flows.wiz.host_invalid")));
                };
                let probe = async {
                    let c = Conn::open(resolve(&host).await?, BASE_WAIT).await?;
                    identify(&c).await
                };
                match probe.await {
                    Ok((mac, t)) => {
                        if ctx.configured("mac", &mac) || ctx.configured("host", &host) {
                            return Ok(FlowResult::abort("already_configured").with_msg(Msg::new("flows.wiz.already_configured").p("host", host)));
                        }
                        Ok(create(&format!("WiZ {} {}", t.class.label(), mac_tail(&mac)), &host, &mac))
                    }
                    Err(e) => Ok(address_form(&input).with_error_msg("host", Msg::new("flows.wiz.unreachable").p("host", host).p("error", format!("{e:#}")))),
                }
            }
            ("pick_device", None) => Ok(pick_form(ctx)),
            ("pick_device", Some(input)) => {
                let mac = input.get("device").and_then(Value::as_str).unwrap_or_default();
                let found = ctx.context.get("found").and_then(Value::as_array).and_then(|l| l.iter().find(|f| f["mac"] == mac)).cloned();
                match found {
                    Some(f) => Ok(create(f["name"].as_str().unwrap_or("WiZ"), f["host"].as_str().unwrap_or_default(), mac)),
                    None => Ok(pick_form(ctx).with_error_msg("device", Msg::new("flows.wiz.pick_missing"))),
                }
            }
            (s, _) => bail!("unknown step '{s}'"),
        }
    }

    async fn diagnostics(&self, _hub: &Arc<Hub>, entry: &super::ConfigEntry) -> Result<Value> {
        let host = entry.options.get("host").and_then(Value::as_str).unwrap_or_default();
        let c = Conn::open(resolve(host).await?, BASE_WAIT).await?;
        Ok(json!({ "system_config": c.call("getSystemConfig", json!({})).await.ok(), "pilot": c.call("getPilot", json!({})).await.ok() }))
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let addr = resolve(&host).await?;
        #[cfg(test)]
        let push_port = ctx.opt_f64("_push_port").map_or(protocol::PUSH_PORT, |p| p as u16);
        #[cfg(not(test))]
        let push_port = protocol::PUSH_PORT;
        let interval = ctx.opt_secs("scan_interval", 15.0, 0.05, 3600.0);
        let conn = Conn::open(addr, BASE_WAIT).await?;
        let (mac, t) = identify(&conn).await.map_err(|e| anyhow!("cannot reach the WiZ device at {host}: {e:#}"))?;
        let pilot = protocol::pilot(&conn.call("getPilot", json!({})).await.map_err(|e| anyhow!("cannot read the WiZ device at {host}: {e:#}"))?);
        let power =
            if t.class == Class::Socket { conn.call("getPower", json!({})).await.ok().and_then(|r| r["power"].as_f64()).map(|mw| mw / 1000.0) } else { None };
        if ctx.opt_str("mac").is_none() {
            tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, [("mac".to_owned(), json!(mac))].into_iter().collect())?;
        }

        let title = ctx.entry.title.trim();
        let name = ctx.opt_str("name").unwrap_or_else(|| {
            if title.is_empty() || title == self.name() {
                format!("WiZ {} {}", t.class.label(), mac_tail(&mac))
            } else {
                title.to_owned()
            }
        });
        let device = Device {
            id: format!("wiz_{}", mac.replace(':', "")),
            name: name.clone(),
            manufacturer: Some("WiZ".into()),
            model: Some(t.module.clone()).filter(|m| !m.is_empty()),
            sw_version: t.fw.clone(),
            identifiers: vec![mac.clone()],
            ..Default::default()
        };
        // Entities first (ids), then the device that knows them, then its owner.
        let mut ids = Ids::default();
        let main_domain = if t.class.is_light() { "light" } else { "switch" };
        ids.main = ctx.add_entity(&mac, main_domain, &name, Some(device.clone()), None, None);
        if t.class == Class::FanDim {
            ids.fan = Some(ctx.add_entity(&format!("{mac}_fan"), "fan", &format!("{name} Fan"), Some(device.clone()), None, None));
        }
        if !t.scenes().is_empty() {
            ids.speed = Some(ctx.add_entity(&format!("{mac}_effect_speed"), "number", &format!("{name} Effect speed"), Some(device.clone()), None, None));
        }
        if power.is_some() {
            ids.power = Some(ctx.add_entity(&format!("{mac}_power"), "sensor", &format!("{name} Power"), Some(device.clone()), None, None));
        }
        let push = listener(push_port).map_err(|e| tracing::info!("wiz {host}: {e:#}; polling only")).ok();
        let rx = push.as_ref().map(|l| l.tx.subscribe());
        let speed = pilot.speed.unwrap_or(100).clamp(protocol::MIN_SPEED, protocol::MAX_SPEED);
        let dev = Arc::new(Dev {
            hub: ctx.hub.clone(),
            host: host.clone(),
            conn,
            t,
            name,
            ids,
            pilot: Mutex::new(pilot),
            power_w: Mutex::new(power),
            speed: Mutex::new(speed),
            last_push: Mutex::new(None),
            avail: Availability::new(format!("wiz {host}")),
            _push: push,
        });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(dev.clone()));
        for id in std::iter::once(&dev.ids.main).chain(&dev.ids.fan).chain(&dev.ids.speed) {
            ctx.hub.services.set_owner(id, owner.clone());
        }
        dev.publish();
        tracing::info!("wiz {host}: {} ({}, fw {})", dev.name, dev.t.module, dev.t.fw.as_deref().unwrap_or("?"));
        ctx.spawn(dev.run(rx, interval));
        Ok(())
    }
}
