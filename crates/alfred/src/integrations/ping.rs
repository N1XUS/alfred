//! `ping`: presence of one host by ICMP echo (unprivileged datagram socket,
//! or raw with CAP_NET_RAW), falling back to TCP connects: a refused
//! connection also proves the host is up. One `device_tracker.<name>` with
//! the shared `consider_home` grace period ([`super::tracker`]).

use super::tracker::{base_attrs, last_seen_attr, verdict, DEFAULT_CONSIDER_HOME_S};
use super::tvcommon::clean_host;
use super::{Integration, SetupCtx};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration as CDuration, Utc};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

const DEFAULT_PORTS: &[u16] = &[62078, 443, 80, 22];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Auto,
    Icmp,
    Tcp,
}

/// Internet checksum (RFC 1071).
pub fn checksum(b: &[u8]) -> u16 {
    let mut sum: u32 = b.chunks(2).map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))).sum();
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// ICMP echo request (type 8) with id / seq and a small payload.
pub fn echo_request(id: u16, seq: u16) -> Vec<u8> {
    let mut p = vec![8u8, 0, 0, 0];
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(b"alfred-presence!");
    let c = checksum(&p);
    p[2..4].copy_from_slice(&c.to_be_bytes());
    p
}

/// Is `pkt` (with or without an IPv4 header) an echo reply for `seq`?
pub fn is_echo_reply(pkt: &[u8], seq: u16) -> bool {
    let icmp = if pkt.first().is_some_and(|b| b >> 4 == 4) { pkt.get(usize::from(pkt[0] & 0x0f) * 4..).unwrap_or(&[]) } else { pkt };
    icmp.len() >= 8 && icmp[0] == 0 && u16::from_be_bytes([icmp[6], icmp[7]]) == seq
}

/// Blocking ICMP echo; Err when no ICMP socket can be opened (no permission).
fn icmp_blocking(ip: Ipv4Addr, timeout: Duration) -> Result<bool> {
    use socket2::{Domain, Protocol, Socket, Type};
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4)).or_else(|_| Socket::new(Domain::IPV4, Type::RAW, Some(Protocol::ICMPV4)))?;
    // Plain fd: std's datagram API reads into an initialised buffer (no unsafe).
    let sock: std::net::UdpSocket = sock.into();
    sock.set_read_timeout(Some(Duration::from_millis(200)))?;
    let seq: u16 = rand::random();
    sock.send_to(&echo_request(std::process::id() as u16, seq), SocketAddr::new(IpAddr::V4(ip), 0))?;
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 512];
    while Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if from.ip() == IpAddr::V4(ip) && is_echo_reply(&buf[..n], seq) {
                    return Ok(true);
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(false)
}

/// Any port accepting or actively refusing (RST) proves the host is up.
pub async fn tcp_alive(ip: IpAddr, ports: &[u16], timeout: Duration) -> bool {
    for p in ports {
        match tokio::time::timeout(timeout, tokio::net::TcpStream::connect(SocketAddr::new(ip, *p))).await {
            Ok(Ok(_)) => return true,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => return true,
            _ => {}
        }
    }
    false
}

/// One probe: (alive, method used).
pub async fn probe(ip: IpAddr, method: Method, ports: &[u16], timeout: Duration) -> (bool, &'static str) {
    if method != Method::Tcp {
        if let IpAddr::V4(v4) = ip {
            match tokio::task::spawn_blocking(move || icmp_blocking(v4, timeout)).await {
                Ok(Ok(true)) => return (true, "icmp"),
                Ok(Ok(false)) if method == Method::Icmp => return (false, "icmp"),
                Ok(Err(e)) if method == Method::Icmp => {
                    tracing::debug!("ping {ip}: icmp unavailable: {e:#}");
                    return (false, "icmp");
                }
                _ => {}
            }
        }
    }
    (tcp_alive(ip, ports, timeout).await, "tcp")
}

pub struct Ping;

#[async_trait]
impl Integration for Ping {
    fn domain(&self) -> &'static str {
        "ping"
    }
    fn name(&self) -> &'static str {
        "Ping (presence)"
    }
    fn description(&self) -> &'static str {
        "Home/away for one device by pinging its IP (give it a fixed address in the router). Phones sleep: prefer a router integration when there is one."
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "IP address (fixed / reserved in the router)", "examples": ["192.168.31.20"] },
                "name": { "type": "string", "title": "Name", "examples": ["Anna's phone"] },
                "consider_home": { "type": "number", "title": "Keep home this long after the last answer (seconds)", "default": DEFAULT_CONSIDER_HOME_S, "minimum": 0 },
                "scan_interval": { "type": "number", "title": "Interval (seconds)", "default": 30, "minimum": 10 },
                "method": { "type": "string", "title": "Probe", "enum": ["auto", "icmp", "tcp"], "default": "auto" },
                "tcp_ports": { "type": "string", "title": "TCP ports for the fallback (comma separated)", "default": "62078, 443, 80, 22" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let ip: IpAddr = match host.parse() {
            Ok(ip) => ip,
            Err(_) => tokio::net::lookup_host(format!("{host}:0")).await?.next().map(|a| a.ip()).ok_or_else(|| anyhow!("cannot resolve {host}"))?,
        };
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let ch = CDuration::seconds(ctx.opt_f64("consider_home").unwrap_or(DEFAULT_CONSIDER_HOME_S).max(0.0) as i64);
        let interval = Duration::from_secs_f64(ctx.opt_f64("scan_interval").unwrap_or(30.0).max(10.0));
        let method = match ctx.opt_str("method").as_deref() {
            Some("icmp") => Method::Icmp,
            Some("tcp") => Method::Tcp,
            _ => Method::Auto,
        };
        let ports: Vec<u16> = ctx.opt_str("tcp_ports").map(|s| s.split([',', ' ']).filter_map(|p| p.trim().parse().ok()).collect()).filter(|v: &Vec<u16>| !v.is_empty()).unwrap_or_else(|| DEFAULT_PORTS.to_vec());
        let id = ctx.add_entity("tracker", "device_tracker", &name, None, None, None);
        let hub = ctx.hub.clone();
        let mut last_seen: Option<DateTime<Utc>> = hub.states.get(&id).and_then(|s| last_seen_attr(&s.attributes));
        ctx.spawn(async move {
            loop {
                let started = Instant::now();
                let (alive, how) = probe(ip, method, &ports, Duration::from_secs(1)).await;
                let now = Utc::now();
                if alive {
                    last_seen = Some(now);
                }
                let v = verdict(last_seen, now, ch);
                let mut a = base_attrs(&name, "ping", &v, last_seen, ch);
                a.insert("ip".into(), json!(ip.to_string()));
                a.insert("method".into(), json!(how));
                if alive {
                    a.insert("round_trip_ms".into(), json!(started.elapsed().as_millis() as u64));
                }
                hub.set_state(&id, v.state, a, crate::core::Context::new());
                tokio::time::sleep(interval).await;
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_packet_and_reply() {
        let p = echo_request(0x1234, 7);
        assert_eq!(p[0], 8);
        assert_eq!(checksum(&p), 0, "checksum over a packet with its checksum is 0");
        let mut reply = p.clone();
        reply[0] = 0;
        assert!(is_echo_reply(&reply, 7));
        assert!(!is_echo_reply(&reply, 8));
        assert!(!is_echo_reply(&p, 7), "a request is not a reply");
        // With a 20-byte IPv4 header (raw sockets).
        let mut ip = vec![0x45u8; 1];
        ip.extend(std::iter::repeat_n(0, 19));
        ip.extend_from_slice(&reply);
        assert!(is_echo_reply(&ip, 7));
    }

    #[tokio::test]
    async fn tcp_fallback_counts_open_and_refused_ports() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = l.local_addr().unwrap().port();
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert!(tcp_alive(lo, &[open], Duration::from_secs(1)).await);
        // A closed port on a live host answers RST → still alive.
        let closed = {
            let t = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            t.local_addr().unwrap().port()
        };
        assert!(tcp_alive(lo, &[closed], Duration::from_secs(1)).await);
        let (alive, how) = probe(lo, Method::Tcp, &[open], Duration::from_secs(1)).await;
        assert!(alive);
        assert_eq!(how, "tcp");
    }

    #[tokio::test]
    async fn auto_probe_reaches_loopback() {
        // ICMP when the OS allows an unprivileged socket, else the TCP fallback.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (alive, _) = probe(IpAddr::V4(Ipv4Addr::LOCALHOST), Method::Auto, &[port], Duration::from_secs(1)).await;
        assert!(alive);
    }
}
