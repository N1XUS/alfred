//! Shared plumbing for the smart-TV integrations (`webostv`, `samsungtv`):
//! WebSocket connect (TLS with the TVs' self-signed certificates), reconnect
//! backoff, ARP MAC lookup and persisting pairing secrets into the entry.
//!
//! Secrets (LG client key, Samsung token) are never logged: callers only log
//! host names and error kinds, never URLs carrying a token.

use crate::core::Hub;
use anyhow::{anyhow, Result};
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// TVs serve self-signed certificates for their LAN IP: there is nothing to
/// verify against, so the TLS layer only provides encryption.
#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS client config that accepts any certificate (TVs, Cast devices).
pub fn insecure_tls() -> Result<Arc<rustls::ClientConfig>> {
    static CFG: once_cell::sync::OnceCell<Arc<rustls::ClientConfig>> = once_cell::sync::OnceCell::new();
    CFG.get_or_try_init(|| {
        // ring is the provider already compiled in (no aws-lc on the Pi); TVs
        // don't offer post-quantum key exchange anyway.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| anyhow!("tls: {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    })
    .cloned()
}

/// Connect a WebSocket (`ws://` or `wss://`, any certificate) within `timeout`.
/// Errors never contain the URL (it may carry a token).
pub async fn ws_connect(url: &str, timeout: Duration) -> Result<Ws> {
    let connector = if url.starts_with("wss://") { Some(tokio_tungstenite::Connector::Rustls(insecure_tls()?)) } else { None };
    let cfg = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(4 << 20)).max_frame_size(Some(4 << 20));
    let fut = tokio_tungstenite::connect_async_tls_with_config(url, Some(cfg), false, connector);
    match tokio::time::timeout(timeout, fut).await {
        Err(_) => Err(anyhow!("connection timed out")),
        Ok(Err(e)) => Err(anyhow!("{}", ws_error_kind(&e))),
        Ok(Ok((ws, _))) => Ok(ws),
    }
}

fn ws_error_kind(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error as E;
    match e {
        E::Io(io) => format!("io: {}", io.kind()),
        E::Tls(_) => "tls handshake failed".into(),
        E::Http(r) => format!("HTTP {}", r.status()),
        E::Url(_) => "invalid url".into(),
        E::ConnectionClosed | E::AlreadyClosed => "connection closed".into(),
        other => format!("{}", other).chars().take(120).collect(),
    }
}

/// Exponential reconnect delay: 2 s doubling up to 30 s.
#[derive(Debug, Default)]
pub struct Backoff(u32);

impl Backoff {
    pub fn next_delay(&mut self) -> Duration {
        let s = (2u64 << self.0.min(4)).min(30);
        self.0 = self.0.saturating_add(1);
        Duration::from_secs(s)
    }
    pub fn reset(&mut self) {
        self.0 = 0;
    }
    pub fn failures(&self) -> u32 {
        self.0
    }
}

/// Store one option into the persisted config entry (pairing secrets, MAC).
/// The running task already holds the value; this keeps it across restarts.
pub fn persist_options(hub: &Arc<Hub>, entry_id: &str, values: Map<String, Value>) -> Result<()> {
    let key = format!("config_entries/{entry_id}");
    let Some(mut e) = hub.storage.get::<super::ConfigEntry>(&key)? else { return Ok(()) };
    let mut changed = false;
    for (k, v) in values {
        if e.options.get(&k) != Some(&v) {
            e.options.insert(k, v);
            changed = true;
        }
    }
    if changed {
        hub.storage.set(&key, &e)?;
    }
    Ok(())
}

/// Normalise a MAC to `aa:bb:cc:dd:ee:ff` (None when invalid / all zero).
pub fn norm_mac(s: &str) -> Option<String> {
    // ARP tables on macOS drop leading zeros ("e4:ae:e4:12:34:d").
    let parts: Vec<&str> = s.trim().split([':', '-']).collect();
    let bytes: Vec<u8> = if parts.len() == 6 {
        parts.iter().map(|p| u8::from_str_radix(p, 16).ok()).collect::<Option<Vec<u8>>>()?
    } else {
        super::wake_on_lan::parse_mac(s).ok()?.to_vec()
    };
    if bytes.iter().all(|b| *b == 0) || bytes.iter().all(|b| *b == 0xff) {
        return None;
    }
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
}

/// MAC of an IPv4 neighbour from the OS ARP cache (after we talked to it).
pub async fn arp_mac(ip: &str) -> Option<String> {
    let ip = ip.trim().to_owned();
    if ip.parse::<std::net::Ipv4Addr>().is_err() {
        return None;
    }
    if let Ok(t) = tokio::fs::read_to_string("/proc/net/arp").await {
        return parse_proc_arp(&t, &ip);
    }
    let out = tokio::process::Command::new("arp").arg("-n").arg(&ip).output().await.ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    s.split_whitespace().find_map(|w| (w.matches(':').count() == 5).then(|| norm_mac(w)).flatten())
}

pub fn parse_proc_arp(table: &str, ip: &str) -> Option<String> {
    table.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() >= 4 && f[0] == ip).then(|| norm_mac(f[3])).flatten()
    })
}

/// Host option sanity check: plain hostname / IP, no scheme or path.
pub fn clean_host(h: &str) -> Result<String> {
    let h = h.trim().trim_start_matches("http://").trim_start_matches("https://").trim_end_matches('/').to_owned();
    if h.is_empty() || h.contains('/') || h.contains(' ') || h.contains('?') || h.contains('@') {
        return Err(anyhow!("host must be a hostname or IP"));
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macs() {
        assert_eq!(norm_mac("e4:ae:e4:12:34:d").as_deref(), Some("e4:ae:e4:12:34:0d"));
        assert_eq!(norm_mac("AA-BB-CC-01-02-03").as_deref(), Some("aa:bb:cc:01:02:03"));
        assert_eq!(norm_mac("aabbcc010203").as_deref(), Some("aa:bb:cc:01:02:03"));
        assert_eq!(norm_mac("00:00:00:00:00:00"), None);
        assert_eq!(norm_mac("nope"), None);
        let t = "IP address       HW type     Flags       HW address            Mask     Device\n192.168.1.5      0x1         0x2         a8:23:fe:01:02:03     *        eth0\n";
        assert_eq!(parse_proc_arp(t, "192.168.1.5").as_deref(), Some("a8:23:fe:01:02:03"));
        assert_eq!(parse_proc_arp(t, "192.168.1.6"), None);
    }

    #[test]
    fn backoff_caps() {
        let mut b = Backoff::default();
        let v: Vec<u64> = (0..7).map(|_| b.next_delay().as_secs()).collect();
        assert_eq!(v, [2, 4, 8, 16, 30, 30, 30]);
        b.reset();
        assert_eq!(b.next_delay().as_secs(), 2);
    }

    #[test]
    fn hosts() {
        assert_eq!(clean_host(" http://10.0.0.5/ ").unwrap(), "10.0.0.5");
        assert!(clean_host("a/b").is_err());
        assert!(clean_host("").is_err());
    }
}
