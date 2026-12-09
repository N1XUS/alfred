//! Yeelight bulbs, strips, bedside and ceiling lamps over the LAN control
//! protocol (JSON lines on TCP 55443; "LAN Control" must be enabled per
//! device in the Yeelight / Mi Home app).
//!
//! One persistent connection per device: commands and `get_prop` replies
//! share it and the bulb pushes `props` notifications on every change, so
//! state is live without polling. Bulbs allow few connections and ~60
//! commands/minute, hence only an occasional `get_prop` (60 s,
//! `scan_interval` option). Dropped connections reconnect with backoff.
//!
//! Entities: the main light (brightness, color temperature, hs on color
//! models, built-in color-flow effects, flash, transition), the background
//! "Ambilight" of ceiling lamps that have one (`bg_*` commands), and a
//! "Nightlight" switch for lamps with a moonlight mode (`set_power` mode 5 /
//! back to mode 1; HA models it as a second light). Music mode is not used.
//!
//! Unique id: the bulb's `id` (from discovery / scan, option `device_id`),
//! else the ARP MAC of its IP, else the host (the protocol carries no MAC).

mod protocol;
#[cfg(test)]
mod tests;

pub use protocol::{parse_advert, Advert};

use super::tvcommon::{self, Backoff};
use super::wifi_common::{self as wc, Availability, LightCaps, LightCmd, LightState, ScanFound};
use super::{Integration, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use crate::discovery::{Found, Source};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use protocol::{decode, effect_list, effect_params, encode, flash_params, model_caps, props_from_result, Msg, Props, PORT, PROPS, STOP};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

const POLL: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(5);

type Reply = Result<Vec<Value>, String>;

#[derive(Default)]
struct Ents {
    /// (entity id, default name, caps) for the main light and the ambilight.
    lights: [Option<(String, String, LightCaps)>; 2],
    night: Option<(String, String)>,
}

struct Dev {
    addr: String,
    hub: Arc<Hub>,
    avail: Availability,
    writer: tokio::sync::Mutex<Option<OwnedWriteHalf>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    props: Mutex<Props>,
    effect: Mutex<[Option<String>; 2]>,
    ents: Mutex<Ents>,
}

async fn connect(addr: &str) -> Result<TcpStream> {
    match tokio::time::timeout(TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(anyhow!("connect: {e}")),
        Err(_) => Err(anyhow!("connect timed out")),
    }
}

/// Current state of the main light (`pre` = "") or the background light (`bg_`).
fn light_state(p: &Props, pre: &str) -> LightState {
    let g = |k: &str| p.get(&format!("{pre}{k}")).map(String::as_str).unwrap_or("");
    let n = |k: &str| g(k).parse::<f64>().ok();
    let mut st = LightState { on: g("power") == "on", brightness: n("bright").map(|b| wc::pct_to_255(b).max(1)), ..Default::default() };
    if pre.is_empty() && g("active_mode") == "1" {
        st.brightness = n("nl_br").map(|b| wc::pct_to_255(b).max(1)).or(st.brightness);
    }
    let rgb = n("rgb").map(|v| {
        let v = v as u32;
        [(v >> 16) as u8, (v >> 8) as u8, v as u8]
    });
    match g(if pre.is_empty() { "color_mode" } else { "lmode" }) {
        "1" => (st.rgb, st.mode) = (rgb, Some("hs")),
        "2" => (st.kelvin, st.mode) = (n("ct").map(|k| k as u32), Some("color_temp")),
        "3" => {
            st.hs = n("hue").zip(n("sat"));
            st.rgb = if st.hs.is_some() { None } else { rgb };
            st.mode = Some("hs");
        }
        _ => {}
    }
    st
}

fn mode_key(pre: &str) -> &'static str {
    if pre.is_empty() {
        "color_mode"
    } else {
        "bg_lmode"
    }
}

impl Dev {
    fn ids(&self) -> Vec<String> {
        let e = self.ents.lock();
        e.lights.iter().flatten().map(|l| l.0.clone()).chain(e.night.iter().map(|n| n.0.clone())).collect()
    }

    fn fail(&self, err: &anyhow::Error) {
        self.avail.fail(&self.hub, self.ids().iter(), err);
    }

    async fn call(&self, method: &str, params: Vec<Value>) -> Result<Vec<Value>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);
        let sent = match self.writer.lock().await.as_mut() {
            Some(w) => w.write_all(encode(id, method, &params).as_bytes()).await.map_err(|e| anyhow!("write: {e}")),
            None => Err(anyhow!("not connected")),
        };
        if let Err(e) = sent {
            self.pending.lock().remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(TIMEOUT, rx).await {
            Ok(Ok(Ok(r))) => Ok(r),
            Ok(Ok(Err(e))) => bail!("{method}: {e}"),
            Ok(Err(_)) => bail!("{method}: connection lost"),
            Err(_) => {
                self.pending.lock().remove(&id);
                bail!("{method}: no reply")
            }
        }
    }

    async fn refresh(&self) -> Result<()> {
        let r = self.call("get_prop", PROPS.iter().map(|p| json!(p)).collect()).await?;
        *self.props.lock() = props_from_result(&PROPS, &r);
        self.avail.ok();
        self.publish();
        Ok(())
    }

    async fn attach(&self, s: TcpStream) -> OwnedReadHalf {
        let (r, w) = s.into_split();
        *self.writer.lock().await = Some(w);
        r
    }

    /// Connection loop: reads replies / notifications, reconnects with backoff.
    async fn run(self: Arc<Self>, mut first: Option<OwnedReadHalf>) {
        let mut backoff = Backoff::default();
        loop {
            let r = match first.take() {
                Some(r) => Ok(r),
                None => match connect(&self.addr).await {
                    Ok(s) => {
                        let r = self.attach(s).await;
                        let d = self.clone();
                        tokio::spawn(async move {
                            let _ = d.refresh().await;
                        });
                        Ok(r)
                    }
                    Err(e) => Err(e),
                },
            };
            match r {
                Ok(r) => {
                    backoff.reset();
                    let err = self.read_loop(r).await;
                    *self.writer.lock().await = None;
                    self.pending.lock().clear();
                    self.fail(&err);
                }
                Err(e) => self.fail(&e),
            }
            tokio::time::sleep(backoff.next_delay()).await;
        }
    }

    async fn read_loop(&self, r: OwnedReadHalf) -> anyhow::Error {
        let mut lines = BufReader::new(r).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(l)) => match decode(&l) {
                    Some(Msg::Reply { id, result }) => {
                        if let Some(tx) = self.pending.lock().remove(&id) {
                            let _ = tx.send(result);
                        }
                    }
                    Some(Msg::Props(p)) => {
                        {
                            let mut eff = self.effect.lock();
                            for (i, k) in ["flowing", "bg_flowing"].iter().enumerate() {
                                if p.get(*k).map(String::as_str) == Some("0") {
                                    eff[i] = None;
                                }
                            }
                        }
                        self.props.lock().extend(p);
                        self.publish();
                    }
                    None => tracing::debug!("yeelight {}: unparsed line {l:?}", self.addr),
                },
                Ok(None) => return anyhow!("connection closed"),
                Err(e) => return anyhow!("read: {e}"),
            }
        }
    }

    fn publish(&self) {
        let p = self.props.lock().clone();
        let eff = self.effect.lock().clone();
        let e = self.ents.lock();
        for (i, l) in e.lights.iter().enumerate() {
            let Some((id, name, caps)) = l else { continue };
            let pre = if i == 0 { "" } else { "bg_" };
            let mut st = light_state(&p, pre);
            st.effect = eff[i].clone();
            wc::set_keep_name(&self.hub, id, if st.on { "on" } else { "off" }, wc::light_attrs(caps, &st), name);
        }
        if let Some((id, name)) = &e.night {
            let on = p.get("power").map(String::as_str) == Some("on") && p.get("active_mode").map(String::as_str) == Some("1");
            wc::set_keep_name(&self.hub, id, if on { "on" } else { "off" }, Default::default(), name);
        }
    }

    /// Optimistic update after an acknowledged command (the bulb also pushes `props`).
    fn apply(&self, kv: &[(String, String)]) {
        self.props.lock().extend(kv.iter().cloned());
        self.publish();
    }

    async fn light_cmd(&self, idx: usize, service: &str, data: &Map<String, Value>) -> Result<()> {
        let pre = if idx == 0 { "" } else { "bg_" };
        let k = |s: &str| format!("{pre}{s}");
        let (cur, is_on) = {
            let p = self.props.lock();
            (light_state(&p, pre).brightness, p.get(&k("power")).map(String::as_str) == Some("on"))
        };
        let caps = self.ents.lock().lights[idx].as_ref().map(|l| l.2.clone()).unwrap_or_default();
        let c = LightCmd::parse(service, data, cur)?;
        let (fx, dur) = match c.transition {
            Some(t) if t <= 0.0 => ("sudden", 0),
            Some(t) => ("smooth", ((t * 1000.0) as u64).max(30)),
            None => ("smooth", 300),
        };
        if !c.on {
            self.call(&k("set_power"), vec![json!("off"), json!(fx), json!(dur)]).await?;
            self.effect.lock()[idx] = None;
            self.apply(&[(k("power"), "off".into())]);
            return Ok(());
        }
        if !is_on || c.is_plain_on() {
            self.call(&k("set_power"), vec![json!("on"), json!(fx), json!(dur)]).await?;
            self.apply(&[(k("power"), "on".into())]);
        }
        if let Some(f) = &c.flash {
            self.call(&k("start_cf"), flash_params(f == "long").to_vec()).await?;
            return Ok(());
        }
        if let Some(e) = &c.effect {
            if e.eq_ignore_ascii_case(STOP) {
                self.call(&k("stop_cf"), vec![]).await?;
                self.effect.lock()[idx] = None;
            } else {
                let name = caps.effects.iter().find(|x| x.eq_ignore_ascii_case(e)).ok_or_else(|| anyhow!("unknown effect {e:?}"))?;
                let params = effect_params(name).ok_or_else(|| anyhow!("unknown effect {e:?}"))?;
                self.call(&k("start_cf"), params.to_vec()).await?;
                self.effect.lock()[idx] = Some(name.clone());
            }
            self.apply(&[]);
            return Ok(());
        }
        let mut changed = false;
        if let Some(kv) = c.kelvin.filter(|_| caps.modes.contains(&"color_temp")) {
            let kv = crate::integrations::clamp_between(kv, caps.min_kelvin, caps.max_kelvin);
            self.call(&k("set_ct_abx"), vec![json!(kv), json!(fx), json!(dur)]).await?;
            self.apply(&[(k("ct"), kv.to_string()), (mode_key(pre).into(), "2".into())]);
            changed = true;
        } else if let (Some((h, sat)), true) = (c.hs, caps.modes.contains(&"hs")) {
            if let (Some([r, g, b]), true) = (c.rgb, data.contains_key("rgb_color") || !pre.is_empty()) {
                let v = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                self.call(&k("set_rgb"), vec![json!(v), json!(fx), json!(dur)]).await?;
                self.apply(&[(k("rgb"), v.to_string()), (mode_key(pre).into(), "1".into())]);
            } else {
                let (h, sat) = (h.round() as u32 % 360, sat.round() as u32);
                self.call(&k("set_hsv"), vec![json!(h), json!(sat), json!(fx), json!(dur)]).await?;
                self.apply(&[(k("hue"), h.to_string()), (k("sat"), sat.to_string()), (mode_key(pre).into(), "3".into())]);
            }
            changed = true;
        }
        if let Some(pct) = c.brightness_pct() {
            self.call(&k("set_bright"), vec![json!(pct), json!(fx), json!(dur)]).await?;
            self.apply(&[(k("bright"), pct.to_string())]);
            changed = true;
        }
        if changed {
            self.effect.lock()[idx] = None;
            self.publish();
        }
        Ok(())
    }
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("yeelight:{}", self.0.addr)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        for id in &call.entity_ids {
            let (light, night) = {
                let e = self.0.ents.lock();
                (e.lights.iter().position(|l| l.as_ref().is_some_and(|l| &l.0 == id)), e.night.as_ref().is_some_and(|n| &n.0 == id))
            };
            if let Some(idx) = light {
                self.0.light_cmd(idx, &call.service, &call.data).await?;
            } else if night {
                let mode = match call.service.as_str() {
                    "turn_on" => 5,
                    "turn_off" => 1,
                    s => bail!("switch.{s} is not supported"),
                };
                self.0.call("set_power", vec![json!("on"), json!("smooth"), json!(500), json!(mode)]).await?;
                self.0.apply(&[("power".into(), "on".into()), ("active_mode".into(), if mode == 5 { "1" } else { "0" }.into())]);
            }
        }
        Ok(Value::Null)
    }
}

pub struct Yeelight;

#[async_trait]
impl Integration for Yeelight {
    fn domain(&self) -> &'static str {
        "yeelight"
    }
    fn name(&self) -> &'static str {
        "Yeelight"
    }
    fn description(&self) -> &'static str {
        "Yeelight bulbs, strips and ceiling lamps over the LAN (enable \"LAN Control\" in the Yeelight app)"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.60"] },
                "name": { "type": "string", "title": "Name (default: from the device)" },
                "model": { "type": "string", "title": "Model (e.g. color4, ceiling4; filled by discovery, guessed when empty)" },
                "device_id": { "type": "string", "title": "Device id (0x…, filled by discovery)" },
                "scan_interval": { "type": "number", "title": "Full state refresh interval (s)", "default": 60, "minimum": 1 }
            }
        })
    }
    fn can_scan(&self) -> bool {
        true
    }
    async fn scan(&self) -> Result<Vec<ScanFound>> {
        scan_with(&[SocketAddr::V4(SocketAddrV4::new(protocol::GROUP, protocol::DISCOVERY_PORT))], Duration::from_secs(3)).await
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let addr = if host.contains(':') { host.clone() } else { format!("{host}:{PORT}") };
        let ip = addr.rsplit_once(':').map(|(h, _)| h.to_owned()).unwrap_or_default();
        let stream = connect(&addr).await.map_err(|e| anyhow!("cannot reach Yeelight at {host}: {e:#} (is \"LAN Control\" enabled in the Yeelight app?)"))?;
        let dev = Arc::new(Dev {
            addr: addr.clone(),
            hub: ctx.hub.clone(),
            avail: Availability::new(format!("yeelight {host}")),
            writer: Default::default(),
            pending: Default::default(),
            next_id: AtomicU64::new(1),
            props: Default::default(),
            effect: Default::default(),
            ents: Default::default(),
        });
        let r = dev.attach(stream).await;
        ctx.spawn(dev.clone().run(Some(r)));
        dev.refresh().await.map_err(|e| anyhow!("reading Yeelight state at {host}: {e:#}"))?;
        let p = dev.props.lock().clone();
        let model = ctx.opt_str("model").unwrap_or_else(|| protocol::guess_model(&p).to_owned());
        let mc = model_caps(&model);
        let uid = match ctx.opt_str("device_id") {
            Some(id) => id.to_ascii_lowercase(),
            None => tvcommon::arp_mac(&ip).await.unwrap_or_else(|| host.clone()),
        };
        let name = ctx.opt_str("name").or_else(|| p.get("name").cloned()).unwrap_or_else(|| format!("Yeelight {model}"));
        let device = Device {
            id: format!("yeelight_{}", crate::core::slugify(&uid)),
            name: name.clone(),
            manufacturer: Some("Yeelight".into()),
            model: Some(model.clone()),
            sw_version: ctx.opt_str("fw_ver"),
            identifiers: vec![uid.clone()],
            ..Default::default()
        };
        let main = if mc.color {
            LightCaps::new(&["color_temp", "hs"]).kelvin(mc.min_k, mc.max_k).effects(effect_list(true)).flash()
        } else if mc.ct {
            LightCaps::new(&["color_temp"]).kelvin(mc.min_k, mc.max_k).effects(effect_list(false)).flash()
        } else {
            LightCaps::new(&["brightness"])
        }
        .transition();
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(dev.clone()));
        let mut ents = Ents::default();
        let id = ctx.add_entity(&format!("{uid}-light"), "light", &name, Some(device.clone()), None, Some(owner.clone()));
        ents.lights[0] = Some((id, name.clone(), main));
        if p.contains_key("bg_power") {
            let n = format!("{name} Ambilight");
            let id = ctx.add_entity(&format!("{uid}-ambilight"), "light", &n, Some(device.clone()), None, Some(owner.clone()));
            ents.lights[1] = Some((id, n, LightCaps::new(&["color_temp", "hs"]).kelvin(1700, 6500).effects(effect_list(true)).flash().transition()));
        }
        if mc.nightlight || p.contains_key("active_mode") {
            let n = format!("{name} Nightlight");
            let id = ctx.add_entity(&format!("{uid}-nightlight"), "switch", &n, Some(device), None, Some(owner));
            ents.night = Some((id, n));
        }
        *dev.ents.lock() = ents;
        dev.publish();
        tracing::info!("yeelight {host}: model {model}, {} entities", dev.ids().len());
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

fn scan_found(a: &Advert) -> ScanFound {
    let mut f = ScanFound::new(protocol::display_name(a), protocol::host_opt(a)).model(Some(a.model.clone())).option("device_id", json!(a.id));
    f.host = a.host.clone();
    if !a.model.is_empty() {
        f = f.option("model", json!(a.model));
    }
    if !a.fw_ver.is_empty() {
        f = f.option("fw_ver", json!(a.fw_ver));
    }
    f
}

/// One-shot discovery: M-SEARCH (`ST: wifi_bulb`) to `targets`, collect answers for `wait`.
pub async fn scan_with(targets: &[SocketAddr], wait: Duration) -> Result<Vec<ScanFound>> {
    let sock = wc::udp_socket(0)?;
    let replies = wc::udp_collect(&sock, targets, protocol::MSEARCH.as_bytes(), wait).await;
    let mut seen = HashSet::new();
    Ok(replies.iter().filter_map(|(_, d)| parse_advert(&String::from_utf8_lossy(d))).filter(|a| seen.insert(a.id.clone())).map(|a| scan_found(&a)).collect())
}

/// Discovery inbox entry for an advertisement (`ttl` = 2 × its max-age).
pub fn found(a: &Advert) -> Found {
    let mut options = Map::new();
    options.insert("host".into(), json!(protocol::host_opt(a)));
    options.insert("device_id".into(), json!(a.id));
    let mut properties = BTreeMap::from([("id".to_owned(), a.id.clone())]);
    for (k, v) in [("model", &a.model), ("fw_ver", &a.fw_ver)] {
        if !v.is_empty() {
            options.insert(k.into(), json!(v));
            properties.insert(k.into(), v.clone());
        }
    }
    Found {
        domain: "yeelight".into(),
        unique_id: crate::discovery::matchers::clean_uid(&a.id),
        name: protocol::display_name(a),
        host: a.host.clone(),
        port: Some(a.port),
        source: Source::Ssdp,
        properties,
        options,
        aliases: vec![],
        ttl: Some(Duration::from_secs(2 * a.max_age.unwrap_or(3600))),
    }
}

/// Passive, receive-only listener: joins 239.255.255.250 on UDP 1982 and
/// reports every Yeelight NOTIFY advertisement via `on_found`. Never sends.
/// Returns only when the socket can't be set up.
pub async fn passive_listen<F: Fn(Found) + Send + Sync + 'static>(on_found: F) -> Result<()> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, protocol::DISCOVERY_PORT)).into()).map_err(|e| anyhow!("binding UDP 1982: {e}"))?;
    let mut joined = 0;
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        if let IpAddr::V4(ip) = i.ip() {
            if !ip.is_loopback() && !ip.is_link_local() && s.join_multicast_v4(&protocol::GROUP, &ip).is_ok() {
                joined += 1;
            }
        }
    }
    if joined == 0 {
        s.join_multicast_v4(&protocol::GROUP, &Ipv4Addr::UNSPECIFIED).map_err(|e| anyhow!("joining 239.255.255.250: {e}"))?;
    }
    let sock = tokio::net::UdpSocket::from_std(s.into())?;
    let mut buf = vec![0u8; 2048];
    loop {
        let Ok((n, _)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        if let Some(a) = parse_advert(&String::from_utf8_lossy(&buf[..n])) {
            on_found(found(&a));
        }
    }
}
