//! SSDP watcher: NOTIFY listener on 239.255.255.250:1900 (SO_REUSEADDR +
//! SO_REUSEPORT so several hubs / apps coexist) plus a periodic M-SEARCH from
//! an ephemeral socket (answers are unicast to it, never stolen from others).

use super::matchers::{match_ssdp, ssdp_pre_ok, SsdpRecord};
use super::{Discovery, Source};
use anyhow::{Context as _, Result};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;

pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
pub const PORT: u16 = 1900;
const MAX_DESC_CACHE: usize = 256;

pub fn msearch(st: &str, mx: u8) -> String {
    format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: {mx}\r\nST: {st}\r\nUSER-AGENT: Alfred/1 UPnP/1.1 Alfred/1\r\n\r\n"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Alive,
    ByeBye,
    Response,
}

/// Parse a datagram. `None` for M-SEARCH requests and garbage.
pub fn parse(data: &[u8]) -> Option<(Kind, BTreeMap<String, String>)> {
    let text = std::str::from_utf8(data).ok()?;
    let mut lines = text.split("\r\n").flat_map(|l| l.split('\n'));
    let start = lines.next()?.trim().to_ascii_uppercase();
    let mut headers = BTreeMap::new();
    for l in lines {
        let l = l.trim_end_matches('\r');
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let kind = if start.starts_with("NOTIFY") {
        match headers.get("nts").map(|s| s.to_ascii_lowercase()) {
            Some(s) if s == "ssdp:byebye" => Kind::ByeBye,
            Some(s) if s == "ssdp:alive" || s == "ssdp:update" => Kind::Alive,
            _ => return None,
        }
    } else if start.starts_with("HTTP/") && start.contains(" 200") {
        Kind::Response
    } else {
        return None;
    };
    Some((kind, headers))
}

/// Pull the interesting fields out of a UPnP device description.
pub fn parse_description(xml: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for (tag, key) in [("friendlyName", "friendlyname"), ("manufacturer", "manufacturer"), ("modelName", "model"), ("serialNumber", "serial"), ("UDN", "udn")] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let Some(i) = xml.find(&open) {
            let rest = &xml[i + open.len()..];
            if let Some(j) = rest.find(&close) {
                let v = crate::util::xml_unescape(rest[..j].trim());
                if !v.is_empty() && v.len() <= 128 {
                    m.insert(key.to_owned(), v);
                }
            }
        }
    }
    m
}

fn bind_listener() -> Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).into()).context("binding UDP 1900")?;
    let mut joined = 0;
    for ip in lan_ipv4s() {
        if s.join_multicast_v4(&GROUP, &ip).is_ok() {
            joined += 1;
        }
    }
    if joined == 0 {
        s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED).context("joining 239.255.255.250")?;
    }
    Ok(UdpSocket::from_std(s.into())?)
}

fn lan_ipv4s() -> Vec<Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) if !a.is_loopback() && !a.is_link_local() => Some(a),
            _ => None,
        })
        .collect()
}

async fn search(sock: &UdpSocket) {
    let target = SocketAddr::V4(SocketAddrV4::new(GROUP, PORT));
    // ssdp:all is one query; every UPnP device answers it.
    if let Err(e) = sock.send_to(msearch("ssdp:all", 2).as_bytes(), target).await {
        tracing::debug!("discovery: ssdp M-SEARCH: {e}");
    }
}

pub async fn run(d: Arc<Discovery>) {
    let listener = match bind_listener() {
        Ok(s) => Some(Arc::new(s)),
        Err(e) => {
            tracing::warn!("discovery: ssdp NOTIFY listener unavailable ({e:#}); M-SEARCH only");
            None
        }
    };
    let searcher = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        Ok(s) => {
            let _ = s.set_multicast_ttl_v4(2);
            Some(Arc::new(s))
        }
        Err(e) => {
            tracing::warn!("discovery: ssdp search socket: {e}");
            None
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr)>(64);
    let mut readers = vec![];
    for s in [listener.clone(), searcher.clone()].into_iter().flatten() {
        let tx = tx.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                match s.recv_from(&mut buf).await {
                    Ok((n, from)) => {
                        // Drop when the handler lags (a burst of answers) instead of queueing unboundedly.
                        let _ = tx.try_send((buf[..n].to_vec(), from));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
                }
            }
        }));
    }
    drop(tx);
    let _abort = super::AbortOnDrop(readers);
    let interval = Duration::from_secs(d.cfg.ssdp_search_interval_secs);
    let ttl_floor = interval.max(Duration::from_secs(1800));
    let http = reqwest::Client::builder().timeout(Duration::from_secs(3)).redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
    let mut desc_cache: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    let mut usn_keys: HashMap<String, Vec<String>> = HashMap::new();
    let mut next_search = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let wait = async {
            if interval.is_zero() {
                std::future::pending::<()>().await
            } else {
                tokio::time::sleep_until(next_search).await
            }
        };
        tokio::select! {
            msg = rx.recv() => {
                let Some((data, from)) = msg else { return };
                handle(&d, &http, &mut desc_cache, &mut usn_keys, &data, from, ttl_floor).await;
            }
            _ = wait => {
                if let Some(s) = &searcher { search(s).await; }
                next_search = tokio::time::Instant::now() + interval;
            }
            _ = d.scan.notified() => {
                if let Some(s) = &searcher { search(s).await; }
            }
        }
    }
}

pub(super) async fn handle(
    d: &Discovery,
    http: &reqwest::Client,
    cache: &mut HashMap<String, BTreeMap<String, String>>,
    usn_keys: &mut HashMap<String, Vec<String>>,
    data: &[u8],
    from: SocketAddr,
    ttl_floor: Duration,
) {
    let Some((kind, headers)) = parse(data) else { return };
    let SocketAddr::V4(from) = from else { return };
    let mut rec = SsdpRecord { host: from.ip().to_string(), headers, description: BTreeMap::new() };
    if kind == Kind::ByeBye {
        let uuid = rec.uuid();
        if let Some(keys) = usn_keys.remove(&uuid) {
            for k in keys {
                d.remove(&k, Source::Ssdp);
            }
        }
        return;
    }
    let owners = d.owners();
    let st = rec.header("st").or_else(|| rec.header("nt")).unwrap_or_default().to_owned();
    // The description XML is fetched only when a matcher needs it, the cheap
    // criteria already hold, and LOCATION points at the sender itself.
    let wants_desc = owners.iter().any(|(_, m)| m.ssdp.iter().any(|x| x.needs_description() && ssdp_pre_ok(x, &rec, &st)));
    if wants_desc {
        if let Some(loc) = rec.header("location").map(str::to_owned) {
            if let Some(desc) = cache.get(&loc) {
                rec.description = desc.clone();
            } else if url::Url::parse(&loc).ok().is_some_and(|u| u.scheme() == "http" && u.host_str() == Some(rec.host.as_str())) {
                let desc = fetch_description(http, &loc).await.unwrap_or_default();
                if cache.len() >= MAX_DESC_CACHE {
                    cache.clear();
                }
                cache.insert(loc, desc.clone());
                rec.description = desc;
            }
        }
    }
    let ttl = Duration::from_secs(rec.max_age().unwrap_or(1800)).max(ttl_floor) + Duration::from_secs(300);
    let found = match_ssdp(&owners, &rec, ttl);
    if found.is_empty() {
        return;
    }
    let uuid = rec.uuid();
    let keys = usn_keys.entry(uuid).or_default();
    for f in found {
        let k = f.key();
        if !keys.contains(&k) {
            keys.push(k);
        }
        d.upsert(f);
    }
    if usn_keys.len() > 1024 {
        usn_keys.clear();
    }
}

async fn fetch_description(http: &reqwest::Client, url: &str) -> Option<BTreeMap<String, String>> {
    let res = http.get(url).send().await.ok()?;
    if !res.status().is_success() || res.content_length().is_some_and(|l| l > 64 * 1024) {
        return None;
    }
    let body = res.bytes().await.ok()?;
    if body.len() > 64 * 1024 {
        return None;
    }
    Some(parse_description(&String::from_utf8_lossy(&body)))
}
