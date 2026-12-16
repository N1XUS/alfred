//! UDP discovery: listen on 6666 (3.1 plain), 6667 (3.3/3.4, AES-ECB) and
//! 7000 (3.5, AES-GCM), and actively probe with a cmd-0x25 broadcast to 7000
//! (3.5 devices only answer probes; they do not broadcast on their own).

use super::protocol::{decode_discovery, discovery_probe, Announcement};
use anyhow::{Context as _, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::Notify;

pub const PORTS: [u16; 3] = [6666, 6667, 7000];
pub const PROBE_PORT: u16 = 7000;
pub const PROBE_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct Seen {
    pub ann: Announcement,
    pub last_seen: Instant,
}

/// Devices seen on the LAN, shared by the listener, device runners and services.
#[derive(Default)]
pub struct Discovered {
    map: Mutex<HashMap<String, Seen>>,
    pub changed: Notify,
}

impl Discovered {
    pub fn get(&self, id: &str) -> Option<Announcement> {
        self.map.lock().get(id).map(|s| s.ann.clone())
    }

    pub fn insert(&self, ann: Announcement) {
        let new = {
            let mut m = self.map.lock();
            let changed = m.get(&ann.id).map(|s| s.ann != ann).unwrap_or(true);
            m.insert(ann.id.clone(), Seen { ann, last_seen: Instant::now() });
            changed
        };
        if new {
            self.changed.notify_waiters();
        }
    }

    pub fn all(&self) -> Vec<Announcement> {
        let mut v: Vec<_> = self.map.lock().values().map(|s| s.ann.clone()).collect();
        v.sort_by(|a, b| a.ip.cmp(&b.ip));
        v
    }

    pub fn to_json(&self, configured: &dyn Fn(&str) -> bool) -> Vec<Value> {
        self.all()
            .into_iter()
            .map(|a| json!({"id": a.id, "ip": a.ip, "version": a.version, "product_key": a.product_key, "configured": configured(&a.id)}))
            .collect()
    }
}

/// UDP socket with SO_REUSEADDR/SO_REUSEPORT (so tinytuya & co. can coexist).
pub fn bind_udp(port: u16) -> Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).into()).with_context(|| format!("binding UDP {port}"))?;
    Ok(UdpSocket::from_std(s.into())?)
}

/// Our LAN address (route lookup, nothing is sent).
pub fn local_ip() -> Option<Ipv4Addr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

/// Receive loop for one socket.
pub async fn listen(sock: Arc<UdpSocket>, disc: Arc<Discovered>) {
    let mut buf = vec![0u8; 4096];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        match decode_discovery(&buf[..n]) {
            Ok(Some(a)) => {
                tracing::debug!("tuya discovery: {} at {} (v{}) from {from}", a.id, a.ip, a.version);
                disc.insert(a);
            }
            Ok(None) => {}
            Err(e) => tracing::trace!("tuya discovery: undecodable datagram from {from}: {e:#}"),
        }
    }
}

/// Send one probe to `target` (normally 255.255.255.255:7000).
pub async fn probe(sock: &UdpSocket, target: SocketAddr) -> Result<()> {
    let ip = local_ip().map(|i| i.to_string()).unwrap_or_default();
    let iv: [u8; 12] = rand::random();
    sock.send_to(&discovery_probe(&ip, &iv), target).await?;
    Ok(())
}

/// Bind all discovery ports, spawn listeners, and probe every [`PROBE_EVERY`]
/// during `fast_for`, every minute afterwards. Runs until aborted.
pub async fn run(disc: Arc<Discovered>, fast_for: Duration) {
    let mut probe_sock: Option<Arc<UdpSocket>> = None;
    let mut tasks = vec![];
    for port in PORTS {
        match bind_udp(port) {
            Ok(s) => {
                let s = Arc::new(s);
                if port == PROBE_PORT {
                    probe_sock = Some(s.clone());
                }
                tasks.push(tokio::spawn(listen(s, disc.clone())));
            }
            Err(e) => tracing::warn!("tuya discovery: {e:#}"),
        }
    }
    let _abort = AbortOnDrop(tasks);
    let start = Instant::now();
    let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, PROBE_PORT));
    loop {
        if let Some(s) = &probe_sock {
            if let Err(e) = probe(s, target).await {
                tracing::debug!("tuya discovery probe: {e:#}");
            }
        }
        tokio::time::sleep(if start.elapsed() < fast_for { PROBE_EVERY } else { Duration::from_secs(60) }).await;
    }
}

struct AbortOnDrop(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}
