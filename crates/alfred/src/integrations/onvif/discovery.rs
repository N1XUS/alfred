//! WS-Discovery for ONVIF cameras.
//!
//! * [`scan`]: an explicit, admin-triggered multicast Probe (never periodic).
//! * [`start_hello_listener`]: passive; joins the multicast group and records
//!   Hello / Bye announcements without ever sending anything.

use super::soap::random_uuid;
use crate::util::xml::{self, Element};
use anyhow::{Context as _, Result};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const PORT: u16 = 3702;
const MAX_HELLO: usize = 64;
const MAX_SCAN: usize = 256;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DiscoveredDevice {
    pub endpoint: String,
    pub name: Option<String>,
    pub hardware: Option<String>,
    pub host: String,
    pub port: u16,
    pub xaddrs: Vec<String>,
    pub scopes: Vec<String>,
}

static HELLO: Lazy<Mutex<VecDeque<DiscoveredDevice>>> = Lazy::new(Default::default);
static LAST_SCAN: Lazy<Mutex<Vec<DiscoveredDevice>>> = Lazy::new(Default::default);
static LISTENING: AtomicBool = AtomicBool::new(false);

/// The Probe message for NetworkVideoTransmitters.
pub fn probe_message(message_id: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope" xmlns:w="http://schemas.xmlsoap.org/ws/2004/08/addressing" "#,
            r#"xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl">"#,
            "<e:Header><w:MessageID>{}</w:MessageID>",
            r#"<w:To e:mustUnderstand="true">urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To>"#,
            r#"<w:Action e:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action></e:Header>"#,
            "<e:Body><d:Probe><d:Types>dn:NetworkVideoTransmitter</d:Types></d:Probe></e:Body></e:Envelope>"
        ),
        message_id
    )
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn scope_value(scopes: &[String], kind: &str) -> Option<String> {
    let prefix = format!("onvif://www.onvif.org/{kind}/");
    scopes.iter().find_map(|s| s.strip_prefix(&prefix)).map(percent_decode).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn host_port(xaddrs: &[String]) -> Option<(String, u16)> {
    let parsed: Vec<url::Url> = xaddrs.iter().filter_map(|x| url::Url::parse(x).ok()).filter(|u| matches!(u.scheme(), "http" | "https")).collect();
    // Prefer IPv4 http endpoints (cameras often list a link-local IPv6 one too).
    let best = parsed
        .iter()
        .find(|u| matches!(u.host(), Some(url::Host::Ipv4(_))) && u.scheme() == "http")
        .or_else(|| parsed.iter().find(|u| matches!(u.host(), Some(url::Host::Ipv4(_)))))
        .or(parsed.first())?;
    let host = match best.host()? {
        url::Host::Ipv6(a) => a.to_string(),
        h => h.to_string(),
    };
    Some((host, best.port_or_known_default().unwrap_or(80)))
}

fn split_list(e: Option<&Element>) -> Vec<String> {
    e.map(|e| e.text().split_whitespace().map(str::to_owned).collect()).unwrap_or_default()
}

/// A ProbeMatch / Hello body element → device (None without a usable XAddr).
fn device_from(m: &Element) -> Option<DiscoveredDevice> {
    let endpoint = m.child("EndpointReference").and_then(|e| e.child("Address")).map(|a| a.text().to_owned()).filter(|s| !s.is_empty())?;
    let xaddrs = split_list(m.child("XAddrs"));
    let scopes = split_list(m.child("Scopes"));
    let types = m.child("Types").map(|t| t.text().to_owned()).unwrap_or_default();
    let is_onvif = types.contains("NetworkVideoTransmitter") || scopes.iter().any(|s| s.starts_with("onvif://www.onvif.org"));
    if !is_onvif {
        return None;
    }
    let (host, port) = host_port(&xaddrs)?;
    Some(DiscoveredDevice { endpoint, name: scope_value(&scopes, "name"), hardware: scope_value(&scopes, "hardware"), host, port, xaddrs, scopes })
}

/// Devices in a ProbeMatches message.
pub fn parse_probe_matches(xml: &str) -> Vec<DiscoveredDevice> {
    let Ok(doc) = xml::parse(xml) else {
        return vec![];
    };
    doc.find_all("ProbeMatch").into_iter().filter_map(device_from).collect()
}

/// The `RelatesTo` header of a message (to match Probe replies).
pub fn relates_to(xml: &str) -> Option<String> {
    xml::parse(xml).ok()?.find_text("RelatesTo")
}

/// The device announced by a Hello message (ONVIF devices only).
pub fn parse_hello(xml: &str) -> Option<DiscoveredDevice> {
    let doc = xml::parse(xml).ok()?;
    device_from(doc.find("Hello")?)
}

/// The endpoint address leaving in a Bye message.
pub fn parse_bye(xml: &str) -> Option<String> {
    let doc = xml::parse(xml).ok()?;
    doc.find("Bye")?.find_text("Address")
}

fn upsert(list: &mut Vec<DiscoveredDevice>, d: DiscoveredDevice) {
    match list.iter_mut().find(|x| x.endpoint == d.endpoint) {
        Some(x) => *x = d,
        None => list.push(d),
    }
}

/// Send one Probe and collect matches until `timeout`. Only for an explicit admin scan.
pub async fn scan(timeout: Duration) -> Result<Vec<DiscoveredDevice>> {
    let sock = tokio::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await.context("binding discovery socket")?;
    sock.set_multicast_ttl_v4(1).ok();
    let msg_id = format!("uuid:{}", random_uuid());
    let probe = probe_message(&msg_id);
    let dest = SocketAddr::V4(SocketAddrV4::new(GROUP, PORT));
    sock.send_to(probe.as_bytes(), dest).await.context("sending WS-Discovery probe")?;
    let deadline = Instant::now() + timeout.min(Duration::from_secs(30));
    let mut resent = false;
    let mut found: Vec<DiscoveredDevice> = Vec::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        // UDP is lossy: repeat the same Probe once (same MessageID, replies deduplicated).
        let wait = if resent { deadline - now } else { (deadline - now).min(Duration::from_millis(300)) };
        match tokio::time::timeout(wait, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, _from))) => {
                let text = String::from_utf8_lossy(&buf[..n]);
                if relates_to(&text).is_some_and(|r| r != msg_id) {
                    continue;
                }
                for d in parse_probe_matches(&text) {
                    if found.len() < MAX_SCAN {
                        upsert(&mut found, d);
                    }
                }
            }
            Ok(Err(e)) => tracing::debug!("ws-discovery recv: {e}"),
            Err(_) if !resent => {
                resent = true;
                let _ = sock.send_to(probe.as_bytes(), dest).await;
            }
            Err(_) => break,
        }
    }
    *LAST_SCAN.lock() = found.clone();
    Ok(found)
}

/// Start the passive Hello/Bye listener (idempotent; never sends).
pub fn start_hello_listener() {
    if LISTENING.swap(true, Ordering::SeqCst) {
        return;
    }
    let sock = match hello_socket() {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("onvif: WS-Discovery hello listener unavailable: {e:#}");
            LISTENING.store(false, Ordering::SeqCst);
            return;
        }
    };
    let spawned = std::thread::Builder::new().name("onvif-hello".into()).spawn(move || {
        let mut buf = vec![0u8; 65536];
        loop {
            match sock.recv_from(&mut buf) {
                Ok((n, _)) => handle_announcement(&String::from_utf8_lossy(&buf[..n])),
                Err(e) => {
                    tracing::debug!("onvif hello recv: {e}");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    });
    if spawned.is_err() {
        LISTENING.store(false, Ordering::SeqCst);
    }
}

fn hello_socket() -> Result<std::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)?;
    Ok(s.into())
}

/// Record a Hello / Bye datagram (Probes from other hosts are ignored).
pub fn handle_announcement(text: &str) {
    if let Some(d) = parse_hello(text) {
        let mut l = HELLO.lock();
        l.retain(|x| x.endpoint != d.endpoint);
        if l.len() >= MAX_HELLO {
            l.pop_front();
        }
        l.push_back(d);
    } else if let Some(ep) = parse_bye(text) {
        HELLO.lock().retain(|x| x.endpoint != ep);
    }
}

/// Devices announced by Hello plus the last scan, deduplicated by endpoint.
pub fn seen() -> Vec<DiscoveredDevice> {
    let mut out: Vec<DiscoveredDevice> = HELLO.lock().iter().cloned().collect();
    for d in LAST_SCAN.lock().iter().cloned() {
        upsert(&mut out, d);
    }
    out
}
