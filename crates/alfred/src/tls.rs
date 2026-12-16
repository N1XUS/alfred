//! Local HTTPS with the hub's own certificate authority.
//!
//! Browsers only grant secure-context features (microphone, geolocation,
//! service workers, clipboard) to HTTPS pages, and no public CA will issue a
//! certificate for `alfred.local` or `192.168.x.x`. So the hub creates a small
//! CA of its own on first start, issues itself a server certificate for its
//! LAN names and addresses, and serves HTTPS next to plain HTTP. Each device
//! installs (trusts) the CA once: `GET /api/tls/ca.crt`, see docs/https.md.
//!
//! Safety: the CA is name-constrained to local names (`.local`, `.lan`,
//! `.home.arpa`, `.internal`, `localhost`) and private IP ranges, so even a
//! stolen CA key cannot impersonate public websites to devices that trust it.
//! The key never leaves the hub (`<config>/tls/ca-key.pem`, mode 0600).
//!
//! The server certificate is reissued in the background when the hub's
//! addresses change or it gets within 30 days of expiry; new connections pick
//! it up without a restart.

use anyhow::{Context, Result};
use once_cell::sync::OnceCell;
use parking_lot::RwLock;
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, NameConstraints, SanType, PKCS_ECDSA_P256_SHA256,
};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;

/// CA lifetime. Devices keep trusting it until it expires; ten years avoids a re-install chore.
const CA_DAYS: i64 = 3650;
/// Server certificate lifetime: Apple platforms reject TLS certificates valid for more than 398 days.
const LEAF_DAYS: i64 = 397;
/// Reissue the server certificate when it has less than this left.
const RENEW_BEFORE_DAYS: i64 = 30;

/// DNS suffixes the CA may vouch for (name constraints; a suffix also covers its subdomains).
pub const PERMITTED_DNS: &[&str] = &["local", "lan", "home.arpa", "internal", "localhost"];

fn permitted_ips() -> Vec<CidrSubnet> {
    vec![
        CidrSubnet::from_v4_prefix([10, 0, 0, 0], 8),
        CidrSubnet::from_v4_prefix([172, 16, 0, 0], 12),
        CidrSubnet::from_v4_prefix([192, 168, 0, 0], 16),
        CidrSubnet::from_v4_prefix([127, 0, 0, 0], 8),
        CidrSubnet::from_v4_prefix([100, 64, 0, 0], 10), // CGNAT / Tailscale
        CidrSubnet::from_addr_prefix(IpAddr::V6(Ipv6Addr::LOCALHOST), 128),
        CidrSubnet::from_addr_prefix(IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)), 7),
        CidrSubnet::from_addr_prefix(IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)), 10),
    ]
}

/// May the CA's name constraints cover this host name?
pub fn name_allowed(name: &str) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    PERMITTED_DNS.iter().any(|s| n == *s || n.ends_with(&format!(".{s}")))
}

/// Is this address inside the CA's permitted ranges?
pub fn ip_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || (v.octets()[0] == 100 && (v.octets()[1] & 0xc0) == 64),
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaMeta {
    common_name: String,
    created: String,
}

/// What a server certificate covers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Names {
    pub dns: BTreeSet<String>,
    pub ips: BTreeSet<IpAddr>,
}

impl Names {
    /// Host names and LAN addresses of this machine, plus configured extras (filtered to what the CA may sign).
    pub fn current(extra: &[String]) -> Self {
        let mut dns: BTreeSet<String> = ["localhost".to_owned(), "alfred.local".to_owned()].into();
        if let Some(h) = hostname() {
            let h = h.trim_end_matches(".local").to_ascii_lowercase();
            if !h.is_empty() && h != "localhost" {
                dns.insert(format!("{h}.local"));
            }
        }
        let mut ips: BTreeSet<IpAddr> = [IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)].into();
        for i in if_addrs::get_if_addrs().unwrap_or_default() {
            let ip = i.ip();
            // Link-local v6 needs a zone id in URLs; nobody types it.
            if ip_allowed(ip) && !matches!(ip, IpAddr::V6(v) if (v.segments()[0] & 0xffc0) == 0xfe80) {
                ips.insert(ip);
            }
        }
        for e in extra {
            let e = e.trim();
            match e.parse::<IpAddr>() {
                Ok(ip) if ip_allowed(ip) => {
                    ips.insert(ip);
                }
                Ok(ip) => tracing::warn!("https: {ip} is not a private address; the local CA cannot cover it"),
                Err(_) if name_allowed(e) => {
                    dns.insert(e.to_ascii_lowercase());
                }
                Err(_) => tracing::warn!("https: {e} is not a local name (.local, .lan, .home.arpa, .internal); the local CA cannot cover it"),
            }
        }
        Self { dns, ips }
    }
}

fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buf is valid for buf.len() bytes; gethostname NUL-terminates on success (truncation is handled below).
    let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let s = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
    // Only plain DNS labels make valid SANs.
    (!s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')).then_some(s)
}

struct Leaf {
    key: Arc<CertifiedKey>,
    names: Names,
    not_after: OffsetDateTime,
}

/// The hub's CA and current server certificate.
pub struct LocalTls {
    dir: PathBuf,
    ca_pem: String,
    ca_der: Vec<u8>,
    ca_key: KeyPair,
    ca_dn: DistinguishedName,
    ca_not_after: OffsetDateTime,
    extra: Vec<String>,
    leaf: RwLock<Leaf>,
    port: u16,
}

static CURRENT: OnceCell<Arc<LocalTls>> = OnceCell::new();

/// The running hub's local TLS (None when HTTPS is off or failed to start).
pub fn current() -> Option<Arc<LocalTls>> {
    CURRENT.get().cloned()
}

fn ca_dn(cn: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::OrganizationName, "Alfred");
    dn.push(DnType::CommonName, cn);
    dn
}

fn ca_params(cn: &str, now: OffsetDateTime) -> CertificateParams {
    let mut p = CertificateParams::default();
    p.distinguished_name = ca_dn(cn);
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    p.not_before = now - time::Duration::days(1);
    p.not_after = now + time::Duration::days(CA_DAYS);
    p.name_constraints = Some(NameConstraints {
        permitted_subtrees: PERMITTED_DNS
            .iter()
            .map(|d| GeneralSubtree::DnsName((*d).to_owned()))
            .chain(permitted_ips().into_iter().map(GeneralSubtree::IpAddress))
            .collect(),
        excluded_subtrees: vec![],
    });
    p
}

fn write_private(path: &Path, data: &str) -> Result<()> {
    std::fs::write(path, data).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn pem_to_der(pem: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    Ok(base64::engine::general_purpose::STANDARD.decode(body.trim())?)
}

/// `notAfter` of a DER certificate (scans for the validity UTCTime/GeneralizedTime pair; good enough for our own CA).
fn der_not_after(der: &[u8]) -> Option<OffsetDateTime> {
    // Validity = SEQUENCE { notBefore Time, notAfter Time }; find two consecutive time values.
    let mut times = vec![];
    let mut i = 0;
    while i + 2 < der.len() && times.len() < 2 {
        let (tag, len) = (der[i], der[i + 1] as usize);
        if (tag == 0x17 && len == 13) || (tag == 0x18 && len == 15) {
            if let Ok(s) = std::str::from_utf8(&der[i + 2..(i + 2 + len).min(der.len())]) {
                let s = if tag == 0x17 { format!("{}{s}", if s[..2].parse::<u8>().ok()? >= 50 { "19" } else { "20" }) } else { s.to_owned() };
                let fmt = time::macros::format_description!("[year][month][day][hour][minute][second]Z");
                if let Ok(t) = time::PrimitiveDateTime::parse(&s, &fmt) {
                    times.push(t.assume_utc());
                    i += 2 + len;
                    continue;
                }
            }
        }
        i += 1;
    }
    times.get(1).copied()
}

impl LocalTls {
    /// Load the CA from `dir` (create it on first use) and issue a server certificate.
    pub fn load_or_create(dir: &Path, extra: &[String], port: u16) -> Result<Arc<Self>> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let (key_p, cert_p, meta_p) = (dir.join("ca-key.pem"), dir.join("ca.pem"), dir.join("ca.json"));
        let now = OffsetDateTime::now_utc();
        let (ca_key, ca_pem, meta) = if key_p.exists() && cert_p.exists() && meta_p.exists() {
            let key = KeyPair::from_pem(&std::fs::read_to_string(&key_p)?).context("reading the local CA key")?;
            let meta: CaMeta = serde_json::from_str(&std::fs::read_to_string(&meta_p)?)?;
            (key, std::fs::read_to_string(&cert_p)?, meta)
        } else {
            let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
            let host = hostname().map(|h| h.trim_end_matches(".local").to_owned()).unwrap_or_else(|| "alfred".into());
            // Unique per hub so two hubs' CAs are told apart in a device's trust settings.
            let cn = format!("Alfred Local CA ({host} {})", hex::encode(rand::random::<[u8; 3]>()));
            let cert = ca_params(&cn, now).self_signed(&key)?;
            write_private(&key_p, &key.serialize_pem())?;
            std::fs::write(&cert_p, cert.pem())?;
            let meta = CaMeta { common_name: cn, created: now.date().to_string() };
            std::fs::write(&meta_p, serde_json::to_string_pretty(&meta)?)?;
            tracing::info!("https: created local CA {:?} in {}", meta.common_name, dir.display());
            (key, cert.pem(), meta)
        };
        let ca_der = pem_to_der(&ca_pem)?;
        let ca_not_after = der_not_after(&ca_der).unwrap_or(now + time::Duration::days(CA_DAYS));
        let ca_dn = ca_dn(&meta.common_name);
        let names = Names::current(extra);
        let leaf = issue(&ca_key, &ca_dn, &ca_der, &names, now)?;
        let me = Arc::new(Self { dir: dir.to_owned(), ca_pem, ca_der, ca_key, ca_dn, ca_not_after, extra: extra.to_vec(), leaf: RwLock::new(leaf), port });
        let _ = CURRENT.set(me.clone());
        Ok(me)
    }

    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }
    pub fn ca_der(&self) -> &[u8] {
        &self.ca_der
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// SHA-256 fingerprint of the CA (colon-separated hex), to compare with what a device shows.
    pub fn fingerprint(&self) -> String {
        sha2::Sha256::digest(&self.ca_der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
    }

    /// Status for the UI.
    pub fn status(&self) -> serde_json::Value {
        let leaf = self.leaf.read();
        let urls: Vec<String> = leaf
            .names
            .dns
            .iter()
            .filter(|d| *d != "localhost")
            .map(|d| format!("https://{d}:{}", self.port))
            .chain(leaf.names.ips.iter().filter(|ip| !ip.is_loopback()).map(|ip| match ip {
                IpAddr::V4(v) => format!("https://{v}:{}", self.port),
                IpAddr::V6(v) => format!("https://[{v}]:{}", self.port),
            }))
            .collect();
        serde_json::json!({
            "enabled": true,
            "port": self.port,
            "ca_name": self.ca_dn.get(&DnType::CommonName).map(|v| match v { rcgen::DnValue::Utf8String(s) => s.clone(), other => format!("{other:?}") }),
            "ca_fingerprint_sha256": self.fingerprint(),
            "ca_expires": self.ca_not_after.date().to_string(),
            "cert_expires": leaf.not_after.date().to_string(),
            "names": leaf.names.dns.iter().collect::<Vec<_>>(),
            "addresses": leaf.names.ips.iter().map(|i| i.to_string()).collect::<Vec<_>>(),
            "urls": urls,
        })
    }

    /// Reissue the server certificate if the addresses changed or it is close to expiry.
    pub fn refresh(&self) -> Result<bool> {
        let now = OffsetDateTime::now_utc();
        let names = Names::current(&self.extra);
        {
            let l = self.leaf.read();
            if l.names == names && l.not_after - now > time::Duration::days(RENEW_BEFORE_DAYS) {
                return Ok(false);
            }
        }
        let leaf = issue(&self.ca_key, &self.ca_dn, &self.ca_der, &names, now)?;
        tracing::info!("https: reissued the server certificate for {:?} {:?}", names.dns, names.ips);
        *self.leaf.write() = leaf;
        Ok(true)
    }

    /// Re-check addresses / expiry periodically (DHCP changes, long uptimes).
    pub fn spawn_refresh(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(15 * 60));
            t.tick().await;
            loop {
                t.tick().await;
                if let Err(e) = me.refresh() {
                    tracing::warn!("https: certificate refresh failed: {e:#}");
                }
            }
        });
    }

    /// rustls config serving the current certificate (HTTP/1.1 only: WebSockets stay simple).
    pub fn server_config(self: &Arc<Self>) -> Result<Arc<rustls::ServerConfig>> {
        let provider = Arc::new(ring_provider());
        let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Resolver(self.clone())));
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(cfg))
    }
}

/// ring, like the rest of the hub's TLS: aws-lc does not cross-compile to the Pi (armv7 musl) easily.
#[allow(deprecated)]
fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn issue(ca_key: &KeyPair, ca_dn: &DistinguishedName, ca_der: &[u8], names: &Names, now: OffsetDateTime) -> Result<Leaf> {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, names.dns.iter().find(|d| *d != "localhost").cloned().unwrap_or_else(|| "alfred.local".into()));
    p.distinguished_name = dn;
    p.subject_alt_names =
        names.dns.iter().filter_map(|d| d.clone().try_into().ok().map(SanType::DnsName)).chain(names.ips.iter().map(|ip| SanType::IpAddress(*ip))).collect();
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.use_authority_key_identifier_extension = true;
    p.not_before = now - time::Duration::hours(1);
    p.not_after = now + time::Duration::days(LEAF_DAYS);
    let mut serial = rand::random::<[u8; 16]>();
    serial[0] &= 0x7f;
    p.serial_number = Some(serial.to_vec().into());
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    // The issuer only needs the CA's name, key id method and usages; its own signature bytes are not reused.
    let mut ca = CertificateParams::default();
    ca.distinguished_name = ca_dn.clone();
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    let issuer = Issuer::new(ca, ca_key);
    let cert = p.signed_by(&key, &issuer)?;
    let provider = ring_provider();
    let signing = provider.key_provider.load_private_key(rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()))?;
    let chain = vec![cert.der().clone(), rustls::pki_types::CertificateDer::from(ca_der.to_vec())];
    Ok(Leaf { key: Arc::new(CertifiedKey::new(chain, signing)), names: names.clone(), not_after: p.not_after })
}

#[derive(Debug)]
struct Resolver(Arc<LocalTls>);

impl std::fmt::Debug for LocalTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalTls").field("dir", &self.dir).field("port", &self.port).finish_non_exhaustive()
    }
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.leaf.read().key.clone())
    }
}

// -------------------------------------------------------------------- listener

/// TLS listener for `axum::serve`: accepts TCP, runs handshakes concurrently (a slow
/// client cannot stall others) and hands finished connections to the server.
pub struct TlsListener {
    rx: tokio::sync::mpsc::Receiver<(tokio_rustls::server::TlsStream<tokio::net::TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    pub fn new(tcp: tokio::net::TcpListener, cfg: Arc<rustls::ServerConfig>) -> Result<Self> {
        let local = tcp.local_addr()?;
        let acceptor = tokio_rustls::TlsAcceptor::from(cfg);
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let limit = Arc::new(tokio::sync::Semaphore::new(128));
        tokio::spawn(async move {
            loop {
                let (sock, addr) = match tcp.accept().await {
                    Ok(x) => x,
                    Err(e) => {
                        tracing::debug!("https: accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let Ok(permit) = limit.clone().try_acquire_owned() else {
                    continue; // too many handshakes in flight: drop the connection
                };
                if tx.is_closed() {
                    break;
                }
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(sock)).await {
                        Ok(Ok(s)) => {
                            let _ = tx.send((s, addr)).await;
                        }
                        // Browsers that do not trust the CA yet abort here; that is expected noise.
                        Ok(Err(e)) => tracing::debug!("https: handshake with {addr} failed: {e}"),
                        Err(_) => tracing::debug!("https: handshake with {addr} timed out"),
                    }
                });
            }
        });
        Ok(Self { rx, local })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(x) => x,
            // The accept task only ends with the process; park forever rather than spin.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

/// Peer address of an HTTPS connection. axum only provides `ConnectInfo<SocketAddr>` for plain TCP;
/// [`with_peer_addr`] turns this into the same `ConnectInfo<SocketAddr>` the HTTP handlers read.
#[derive(Debug, Clone, Copy)]
pub struct TlsPeer(pub SocketAddr);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, TlsListener>> for TlsPeer {
    fn connect_info(stream: axum::serve::IncomingStream<'_, TlsListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// Router for the HTTPS listener: exposes the TLS peer as `ConnectInfo<SocketAddr>` (auth, rate limits, loopback checks).
pub fn with_peer_addr(app: axum::Router) -> axum::Router {
    app.layer(axum::middleware::map_request(|mut req: axum::extract::Request| async move {
        if let Some(axum::extract::ConnectInfo(TlsPeer(a))) = req.extensions().get::<axum::extract::ConnectInfo<TlsPeer>>().copied() {
            req.extensions_mut().insert(axum::extract::ConnectInfo(a));
        }
        req
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constraints_cover_only_local_names_and_private_ips() {
        assert!(name_allowed("alfred.local") && name_allowed("pi.home.arpa") && name_allowed("localhost") && name_allowed("hub.lan"));
        assert!(!name_allowed("example.com") && !name_allowed("evil-local") && !name_allowed("local.example.com"));
        assert!(ip_allowed("192.168.31.202".parse().unwrap()) && ip_allowed("10.1.2.3".parse().unwrap()) && ip_allowed("100.101.1.1".parse().unwrap()));
        assert!(!ip_allowed("8.8.8.8".parse().unwrap()) && !ip_allowed("100.200.1.1".parse().unwrap()));
    }

    #[test]
    fn ca_is_created_once_and_reused() {
        let d = tempfile::tempdir().unwrap();
        let a = LocalTls::load_or_create(d.path(), &["hub.lan".into(), "example.com".into()], 8443).unwrap();
        let fp = a.fingerprint();
        let b = LocalTls::load_or_create(d.path(), &[], 8443).unwrap();
        assert_eq!(b.fingerprint(), fp, "the CA survives restarts");
        assert!(a.leaf.read().names.dns.contains("hub.lan"));
        assert!(!a.leaf.read().names.dns.contains("example.com"), "public names are never signed");
        let exp = der_not_after(a.ca_der()).unwrap();
        assert!(exp - OffsetDateTime::now_utc() > time::Duration::days(3600));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.path().join("ca-key.pem")).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn serves_https_that_verifies_against_the_ca() {
        let d = tempfile::tempdir().unwrap();
        let tls = LocalTls::load_or_create(d.path(), &[], 0).unwrap();
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let listener = TlsListener::new(tcp, tls.server_config().unwrap()).unwrap();
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "ok" }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let ca = reqwest::Certificate::from_pem(tls.ca_pem().as_bytes()).unwrap();
        let client = reqwest::Client::builder().tls_built_in_root_certs(false).add_root_certificate(ca).build().unwrap();
        let body = client.get(format!("https://localhost:{port}/")).send().await.unwrap().text().await.unwrap();
        assert_eq!(body, "ok");
        let body = client.get(format!("https://127.0.0.1:{port}/")).send().await.unwrap().text().await.unwrap();
        assert_eq!(body, "ok");
        // A client that does not trust the CA is refused.
        assert!(reqwest::Client::new().get(format!("https://localhost:{port}/")).send().await.is_err());
    }
}
