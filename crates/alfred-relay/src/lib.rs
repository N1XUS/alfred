//! Alfred relay server: hubs keep one outbound WebSocket (`GET /_tunnel`); the relay
//! forwards HTTP requests and WebSocket sessions for `/h/<hub_id>/…` (or
//! `<hub_id>.<domain>` in subdomain mode) through it. Protocol: `docs/remote.md`.

mod stall;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alfred_tunnel::proto::{self, b64_decode, b64_encode, is_hop_by_hop, is_ws_handshake, Frame, Headers};
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::{header, request::Parts, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Extension, Router};
use futures::{SinkExt as _, StreamExt as _};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};

/// Max WebSocket frame/message on the tunnel: a 16 MiB body is ~22 MiB as base64 JSON.
pub const TUNNEL_MAX_MESSAGE: usize = 64 * 1024 * 1024;
const PENDING_CAPACITY: usize = 512;
const STORE_FILE: &str = "hubs.json";
/// Default max request body forwarded to a hub.
/// Largest WebSocket message taken from a client: the hub's own limit. Base64 or JSON
/// escapes included, it stays below what the hub accepts in one tunnel message.
const WS_MAX_MESSAGE: usize = 4 * 1024 * 1024;
/// Bytes of an answer a connection holds besides its body (also the limit for headers).
const WRITE_BUFFER: usize = 64 * 1024;
/// WebSocket messages from this size on count against the body budget.
const WS_COUNTED: usize = 64 * 1024;
pub const DEFAULT_MAX_BODY: usize = 4 * 1024 * 1024;
/// Default time for a whole request body to arrive (as on the hub).
pub const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(30);
/// Claimed ids whose hub never completed a tunnel session are released after this long.
const UNCONNECTED_TTL: Duration = Duration::from_secs(3600);
const REGISTRATION_WINDOW: Duration = Duration::from_secs(3600);
/// One hub, and one client address, may hold this fraction (1/n) of the body budget.
const BODY_BUDGET_SHARE: usize = 4;

#[derive(Clone, Debug)]
pub struct RelayConfig {
    /// Public base URL of the relay, e.g. `https://relay.example.com`.
    pub public_url: String,
    /// Directory holding `hubs.json` (claimed hub ids + sha256(secret)).
    pub data_dir: PathBuf,
    /// Enables subdomain routing: `Host: <hub_id>.<domain>`.
    pub domain: Option<String>,
    pub max_body: usize,
    /// Time to wait for the first response frame from the hub.
    pub request_timeout: Duration,
    /// Time a client has to send a request's headers when the relay serves itself; also
    /// closes connections idle for this long between requests.
    pub header_timeout: Duration,
    /// A connection whose client takes nothing for this long while an answer waits is
    /// closed, when the relay serves itself.
    pub write_timeout: Duration,
    /// Time for a whole request body to arrive (else 408).
    pub body_timeout: Duration,
    pub ping_interval: Duration,
    /// Tunnel is dropped after this long without any frame from the hub.
    pub silence_timeout: Duration,
    /// Max concurrent HTTP requests per hub (excess gets 429).
    pub max_concurrent_requests: usize,
    /// Max concurrent tunneled WebSockets per hub (excess gets 429).
    pub max_websockets: usize,
    /// Serve several hubs under `/h/<hub_id>/` on the relay's single origin. All those
    /// hubs share one browser origin (localStorage, service workers, cookies), so a
    /// hub owner can read other hubs' tokens: only for relays whose hub owners fully
    /// trust each other. Without it, path mode is single-tenant (one hub id) and with
    /// `domain` set, `/h/<id>/` redirects to `<id>.<domain>`.
    pub allow_path_mode: bool,
    /// Reverse proxies (e.g. Caddy) whose `X-Forwarded-For` is trusted for the client IP.
    pub trusted_proxies: Vec<IpAddr>,
    /// When set, claiming a *new* hub id requires this token
    /// (`X-Alfred-Registration-Token`). Known hubs reconnect with their secret only.
    pub registration_token: Option<String>,
    /// Max claimed hub ids (new claims beyond it get 503).
    pub max_hubs: usize,
    /// Max new hub-id claims per client IP (IPv6: per /64) per hour.
    pub registrations_per_ip_per_hour: u32,
    /// Max concurrent forwarded requests + websockets per client IP (IPv6: per /64; excess gets 429).
    pub max_streams_per_ip: usize,
    /// Global budget for buffered request bodies in flight (bytes; excess gets 503). One hub
    /// and one client address can each hold a quarter of it (at least one `max_body`).
    pub inflight_body_budget: usize,
}

impl RelayConfig {
    pub fn new(public_url: impl Into<String>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            public_url: public_url.into().trim_end_matches('/').to_string(),
            data_dir: data_dir.into(),
            domain: None,
            max_body: DEFAULT_MAX_BODY,
            request_timeout: Duration::from_secs(60),
            header_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(60),
            body_timeout: DEFAULT_BODY_TIMEOUT,
            ping_interval: Duration::from_secs(20),
            silence_timeout: Duration::from_secs(60),
            max_concurrent_requests: 64,
            max_websockets: 64,
            allow_path_mode: false,
            trusted_proxies: vec![],
            registration_token: None,
            max_hubs: 10_000,
            registrations_per_ip_per_hour: 10,
            max_streams_per_ip: 32,
            inflight_body_budget: 256 * 1024 * 1024,
        }
    }

    /// Public URL of a hub: `<scheme>://<hub_id>.<domain>[:port]/` with a domain, else
    /// the path form `<public_url>/h/<hub_id>/`.
    pub fn hub_url(&self, hub_id: &str) -> String {
        match &self.domain {
            Some(d) => {
                let authority = self.public_url.split_once("://").map_or(self.public_url.as_str(), |(_, r)| r);
                let authority = authority.split('/').next().unwrap_or("");
                let port = match authority.rsplit_once(':') {
                    Some((h, p)) if (!h.contains(':') || h.ends_with(']')) && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                        format!(":{p}")
                    }
                    _ => String::new(),
                };
                format!("{}://{hub_id}.{d}{port}/", self.scheme())
            }
            None => format!("{}/h/{hub_id}/", self.public_url),
        }
    }

    /// Several hubs on one origin is only allowed when explicitly enabled.
    fn single_tenant(&self) -> bool {
        self.domain.is_none() && !self.allow_path_mode
    }

    fn scheme(&self) -> &'static str {
        if self.public_url.starts_with("https://") {
            "https"
        } else {
            "http"
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct StoreFile {
    hubs: BTreeMap<String, HubRecord>,
}

#[derive(Clone, Serialize, Deserialize)]
struct HubRecord {
    secret_sha256: String,
    claimed_at: u64,
    /// Last time a tunnel session was established (absent: never connected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connected_at: Option<u64>,
}

pub struct Relay {
    cfg: RelayConfig,
    store: Mutex<StoreFile>,
    hubs: Mutex<HashMap<String, Arc<HubConn>>>,
    next_conn: AtomicU64,
    /// Store changed; the persister task writes it out (debounced, off the lock).
    dirty: Arc<Notify>,
    /// Without a runtime at construction time the store is written synchronously.
    async_persist: bool,
    /// New claims per client IP in the current window.
    registrations: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    /// Open forwarded streams per client (see [`client_key`]).
    ip_streams: Mutex<HashMap<IpAddr, IpUse>>,
    /// Global in-flight request-body budget, in KiB.
    inflight: Arc<Semaphore>,
}

/// What one client address is using right now.
struct IpUse {
    streams: usize,
    /// The address's share of the body budget, in KiB.
    bodies: Arc<Semaphore>,
}

#[derive(Debug)]
enum AuthError {
    Forbidden(&'static str),
    RateLimited,
    Full,
    Io(std::io::Error),
}

impl Relay {
    /// Loads (or creates) the hub store in `cfg.data_dir`.
    pub fn new(cfg: RelayConfig) -> anyhow::Result<Arc<Self>> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let path = cfg.data_dir.join(STORE_FILE);
        let store: StoreFile = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("corrupt {}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => StoreFile::default(),
            Err(e) => return Err(e.into()),
        };
        if cfg.single_tenant() && store.hubs.len() > 1 {
            anyhow::bail!(
                "{} hub ids are registered but path mode (/h/<id>/) puts every hub on one browser origin, \
                 letting one hub owner read the others' login tokens. Configure --domain (wildcard DNS, \
                 one origin per hub) or, only if all hub owners trust each other, pass --allow-path-mode",
                store.hubs.len()
            );
        }
        let budget_kib = (cfg.inflight_body_budget / 1024).clamp(1, u32::MAX as usize);
        let async_persist = tokio::runtime::Handle::try_current().is_ok();
        let relay = Arc::new(Self {
            cfg,
            store: Mutex::new(store),
            hubs: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            dirty: Arc::new(Notify::new()),
            async_persist,
            registrations: Mutex::new(HashMap::new()),
            ip_streams: Mutex::new(HashMap::new()),
            inflight: Arc::new(Semaphore::new(budget_kib)),
        });
        if async_persist {
            tokio::spawn(persister(Arc::downgrade(&relay), relay.dirty.clone()));
        }
        Ok(relay)
    }

    pub fn config(&self) -> &RelayConfig {
        &self.cfg
    }

    /// Body budget of one hub.
    fn hub_bodies(&self) -> Arc<Semaphore> {
        self.body_share(BODY_BUDGET_SHARE)
    }

    /// Body budget of one client address: a part of a hub's, so that one address cannot use
    /// up what a hub has.
    fn client_bodies(&self) -> Arc<Semaphore> {
        self.body_share(BODY_BUDGET_SHARE * BODY_BUDGET_SHARE)
    }

    fn body_share(&self, part: usize) -> Arc<Semaphore> {
        let bytes = (self.cfg.inflight_body_budget / part).max(self.cfg.max_body);
        Arc::new(Semaphore::new(bytes.div_ceil(1024).clamp(1, u32::MAX as usize)))
    }

    pub fn connected_hubs(&self) -> usize {
        self.hubs.lock().unwrap().len()
    }

    fn hub(&self, id: &str) -> Option<Arc<HubConn>> {
        self.hubs.lock().unwrap().get(id).cloned()
    }

    /// First use of an id claims it; later uses must present the same secret.
    fn authorize(&self, hub_id: &str, secret: &str, token: Option<&str>, client: IpAddr) -> Result<(), AuthError> {
        let digest = hex::encode(Sha256::digest(secret.as_bytes()));
        let now = unix_now();
        let mut store = self.store.lock().unwrap();
        if let Some(rec) = store.hubs.get(hub_id) {
            return if ct_eq(rec.secret_sha256.as_bytes(), digest.as_bytes()) { Ok(()) } else { Err(AuthError::Forbidden("hub id belongs to another secret")) };
        }
        // New claim.
        if let Some(want) = &self.cfg.registration_token {
            if !token.is_some_and(|t| ct_eq(t.as_bytes(), want.as_bytes())) {
                return Err(AuthError::Forbidden("this relay requires a registration token for new hubs"));
            }
        }
        let expired = |r: &HubRecord| r.connected_at.is_none() && now.saturating_sub(r.claimed_at) > UNCONNECTED_TTL.as_secs();
        let before = store.hubs.len();
        store.hubs.retain(|_, r| !expired(r));
        let changed = store.hubs.len() != before;
        if self.cfg.single_tenant() && !store.hubs.is_empty() {
            if changed {
                self.mark_dirty(&store);
            }
            return Err(AuthError::Forbidden("this relay runs in single-tenant path mode and already serves another hub (relay admin: configure --domain)"));
        }
        if store.hubs.len() >= self.cfg.max_hubs {
            if changed {
                self.mark_dirty(&store);
            }
            return Err(AuthError::Full);
        }
        {
            let mut regs = self.registrations.lock().unwrap();
            regs.retain(|_, (_, since)| since.elapsed() < REGISTRATION_WINDOW);
            let e = regs.entry(client_key(client)).or_insert((0, Instant::now()));
            if e.0 >= self.cfg.registrations_per_ip_per_hour {
                drop(regs);
                if changed {
                    self.mark_dirty(&store);
                }
                return Err(AuthError::RateLimited);
            }
            e.0 += 1;
        }
        store.hubs.insert(hub_id.to_string(), HubRecord { secret_sha256: digest, claimed_at: now, connected_at: None });
        if self.async_persist {
            self.dirty.notify_one();
        } else if let Err(e) = persist_file(&self.cfg.data_dir, &store) {
            store.hubs.remove(hub_id);
            return Err(AuthError::Io(e));
        }
        tracing::info!(hub_id, %client, "hub id claimed");
        Ok(())
    }

    fn mark_dirty(&self, store: &StoreFile) {
        if self.async_persist {
            self.dirty.notify_one();
        } else if let Err(e) = persist_file(&self.cfg.data_dir, store) {
            tracing::error!(error = %e, "cannot persist hub store");
        }
    }

    fn mark_connected(&self, hub_id: &str) {
        let mut store = self.store.lock().unwrap();
        if let Some(r) = store.hubs.get_mut(hub_id) {
            let first = r.connected_at.is_none();
            r.connected_at = Some(unix_now());
            // Only the first connection matters for expiry; avoid rewriting on every reconnect.
            if first {
                self.mark_dirty(&store);
            }
        }
    }

    /// Writes the hub store now (call on shutdown).
    pub async fn flush(&self) -> std::io::Result<()> {
        let snapshot = self.store.lock().unwrap().clone();
        let dir = self.cfg.data_dir.clone();
        tokio::task::spawn_blocking(move || persist_file(&dir, &snapshot)).await.map_err(std::io::Error::other)?
    }

    /// Client IP: the TCP peer, or the last `X-Forwarded-For` hop when the peer is a
    /// trusted proxy.
    fn client_ip(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
        let peer = peer.map(|p| p.ip().to_canonical())?;
        if self.cfg.trusted_proxies.contains(&peer) {
            let last = headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .map(str::trim)
                .rfind(|s| !s.is_empty())
                .and_then(|s| s.parse::<IpAddr>().ok());
            if let Some(ip) = last {
                return Some(ip.to_canonical());
            }
        }
        Some(peer)
    }

    fn acquire_ip_slot(self: &Arc<Self>, ip: Option<IpAddr>) -> Result<Option<IpSlot>, ()> {
        let Some(ip) = ip.map(client_key) else { return Ok(None) };
        let mut m = self.ip_streams.lock().unwrap();
        let used = m.entry(ip).or_insert_with(|| IpUse { streams: 0, bodies: self.client_bodies() });
        if used.streams >= self.cfg.max_streams_per_ip {
            return Err(());
        }
        used.streams += 1;
        Ok(Some(IpSlot { relay: self.clone(), ip, bodies: used.bodies.clone() }))
    }
}

/// The address a client is counted by in the limits: IPv6 clients usually own a whole /64,
/// so all of it counts as one.
fn client_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)).into(),
        v4 => v4,
    }
}

/// One open forwarded stream for a client IP; released on drop.
struct IpSlot {
    relay: Arc<Relay>,
    ip: IpAddr,
    bodies: Arc<Semaphore>,
}

impl Drop for IpSlot {
    fn drop(&mut self) {
        let mut m = self.relay.ip_streams.lock().unwrap();
        if let Some(used) = m.get_mut(&self.ip) {
            used.streams -= 1;
            if used.streams == 0 {
                m.remove(&self.ip);
            }
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn persist_file(dir: &std::path::Path, store: &StoreFile) -> std::io::Result<()> {
    let path = dir.join(STORE_FILE);
    let tmp = dir.join(format!("{STORE_FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(store).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

/// Writes the store after changes, debounced, outside the store lock.
async fn persister(relay: std::sync::Weak<Relay>, dirty: Arc<Notify>) {
    loop {
        dirty.notified().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Some(r) = relay.upgrade() else { return };
        if let Err(e) = r.flush().await {
            tracing::error!(error = %e, "cannot persist hub store");
        }
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Hub ids double as DNS labels in subdomain mode.
fn valid_hub_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 63
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// One live tunnel.
struct HubConn {
    conn_id: u64,
    /// Messages to the hub, with the budget they hold until they are written.
    tx: mpsc::Sender<(Message, Option<BodyBudget>)>,
    /// Streams waiting for hub frames, by stream id, with the hub's slot each one takes:
    /// free again once the hub is done, however slowly the client reads.
    pending: Mutex<HashMap<u64, (mpsc::Sender<Frame>, OwnedSemaphorePermit)>>,
    next_id: AtomicU64,
    http_slots: Arc<Semaphore>,
    ws_slots: Arc<Semaphore>,
    /// The hub's share of the body budget, in KiB.
    bodies: Arc<Semaphore>,
    shutdown: watch::Sender<bool>,
}

impl HubConn {
    async fn send(&self, f: Frame, budget: Option<BodyBudget>) -> bool {
        self.tx.send((Message::Text(f.to_json().into()), budget)).await.is_ok()
    }

    /// Queues a small control frame, unless the queue is full.
    fn try_send(&self, f: Frame) {
        let _ = self.tx.try_send((Message::Text(f.to_json().into()), None));
    }

    fn register(self: &Arc<Self>, slot: OwnedSemaphorePermit) -> (Pending, mpsc::Receiver<Frame>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(PENDING_CAPACITY);
        self.pending.lock().unwrap().insert(id, (tx, slot));
        (Pending { hub: self.clone(), id, on_drop: Some(Frame::Cancel { id }) }, rx)
    }

    /// Routes a hub frame to its waiting stream. Slow consumers are cut off rather than
    /// letting one stream stall the whole tunnel.
    fn dispatch(&self, id: u64, f: Frame, last: bool) {
        let mut pending = self.pending.lock().unwrap();
        let Some((s, _)) = pending.get(&id) else { return };
        match s.try_send(f) {
            Ok(()) if last => {
                pending.remove(&id);
            }
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                pending.remove(&id);
                tracing::warn!(id, "stream consumer too slow; cancelling");
                self.try_send(Frame::Cancel { id });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                pending.remove(&id);
            }
        }
    }
}

/// Registration of one stream; on drop unregisters and tells the hub (`cancel` / `ws_close`)
/// unless the hub already finished it.
struct Pending {
    hub: Arc<HubConn>,
    id: u64,
    on_drop: Option<Frame>,
}

impl Pending {
    fn finished(&mut self) {
        self.on_drop = None;
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.hub.pending.lock().unwrap().remove(&self.id);
        if let Some(f) = self.on_drop.take() {
            self.hub.try_send(f);
        }
    }
}

pub fn router(relay: Arc<Relay>) -> Router {
    Router::new().fallback(dispatch).with_state(relay)
}

/// Serves the relay on `listener` (plain HTTP; use a reverse proxy or the `tls` feature for TLS).
/// Like `axum::serve`, plus the header-read timeout (`RelayConfig::header_timeout`).
pub async fn serve(mut listener: tokio::net::TcpListener, relay: Arc<Relay>) -> std::io::Result<()> {
    let mut builder = Builder::new(TokioExecutor::new());
    builder.http1().timer(TokioTimer::new()).header_read_timeout(relay.cfg.header_timeout).max_buf_size(WRITE_BUFFER);
    let write_timeout = relay.cfg.write_timeout;
    let app = router(relay);
    loop {
        let (io, peer) = axum::serve::Listener::accept(&mut listener).await;
        let service = TowerToHyperService::new(app.clone().layer(Extension(ConnectInfo(peer))));
        let builder = builder.clone();
        tokio::spawn(async move {
            if let Err(e) = builder.serve_connection_with_upgrades(TokioIo::new(stall::StallGuard::new(io, write_timeout)), service).await {
                tracing::trace!(%peer, error = %e, "connection ended");
            }
        });
    }
}

fn request_host(req: &Request) -> Option<String> {
    let raw =
        req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(str::to_string).or_else(|| req.uri().authority().map(|a| a.as_str().to_string()))?;
    // Strip port (IPv6 literals keep their brackets).
    let host = match raw.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) && !h.ends_with(':') => h.to_string(),
        _ => raw,
    };
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

fn subdomain_hub(host: &str, domain: &str) -> Option<String> {
    let label = host.strip_suffix(domain.trim_end_matches('.').to_ascii_lowercase().as_str())?.strip_suffix('.')?;
    (!label.contains('.') && valid_hub_id(label)).then(|| label.to_string())
}

async fn dispatch(State(relay): State<Arc<Relay>>, req: Request) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    if let (Some(domain), Some(host)) = (&relay.cfg.domain, request_host(&req)) {
        if let Some(hub_id) = subdomain_hub(&host, domain) {
            let pq = req.uri().path_and_query().map_or("/".to_string(), |p| p.as_str().to_string());
            return forward(relay, hub_id, String::new(), pq, req, peer, Mode::Subdomain).await;
        }
    }
    let path = req.uri().path().to_string();
    match path.as_str() {
        "/_tunnel" => tunnel_endpoint(relay, req, peer).await,
        "/healthz" => "ok".into_response(),
        "/" => status_page(&relay).into_response(),
        p => {
            // OAuth discovery for a path-mode hub (RFC 8414 / RFC 9728 insert the issuer or
            // resource path after the well-known name): `/.well-known/<name>/h/<id>[/rest]`
            // → hub `/.well-known/<name>[/rest]` with the `/h/<id>` prefix.
            for name in ["/.well-known/oauth-authorization-server", "/.well-known/oauth-protected-resource", "/.well-known/openid-configuration"] {
                let Some(rest) = p.strip_prefix(name).and_then(|r| r.strip_prefix("/h/")) else { continue };
                let (hub_id, tail) = rest.split_once('/').map_or((rest, ""), |(h, t)| (h, t));
                if !valid_hub_id(hub_id) || (relay.cfg.domain.is_some() && !relay.cfg.allow_path_mode) {
                    return (StatusCode::NOT_FOUND, "not found").into_response();
                }
                let pq = if tail.is_empty() { name.to_string() } else { format!("{name}/{tail}") };
                return forward(relay.clone(), hub_id.to_string(), format!("/h/{hub_id}"), pq, req, peer, Mode::Path).await;
            }
            let Some(rest) = p.strip_prefix("/h/") else {
                return (StatusCode::NOT_FOUND, "not found").into_response();
            };
            let (hub_id, sub) = match rest.find('/') {
                Some(i) => (&rest[..i], Some(&rest[i..])),
                None => (rest, None),
            };
            if !valid_hub_id(hub_id) {
                return (StatusCode::NOT_FOUND, "not found").into_response();
            }
            let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
            if relay.cfg.domain.is_some() && !relay.cfg.allow_path_mode {
                // One origin per hub: send path-mode links to the hub's own subdomain.
                let base = relay.cfg.hub_url(hub_id);
                let sub = sub.unwrap_or("/");
                return Redirect::permanent(&format!("{}{}{query}", base.trim_end_matches('/'), sub)).into_response();
            }
            match sub {
                None => Redirect::permanent(&format!("/h/{hub_id}/{query}")).into_response(),
                Some(sub) => {
                    let pq = format!("{sub}{query}");
                    let prefix = format!("/h/{hub_id}");
                    forward(relay, hub_id.to_string(), prefix, pq, req, peer, Mode::Path).await
                }
            }
        }
    }
}

fn status_page(relay: &Relay) -> Html<String> {
    let connected = relay.connected_hubs();
    let claimed = relay.store.lock().unwrap().hubs.len();
    let mode = match &relay.cfg.domain {
        Some(d) if relay.cfg.allow_path_mode => format!(
            "<code>{}://&lt;hub_id&gt;.{}/</code> (and the shared-origin form <code>{}/h/&lt;hub_id&gt;/</code>)",
            relay.cfg.scheme(),
            html_escape(d),
            html_escape(&relay.cfg.public_url)
        ),
        Some(d) => format!("<code>{}://&lt;hub_id&gt;.{}/</code>", relay.cfg.scheme(), html_escape(d)),
        None => format!("<code>{}/h/&lt;hub_id&gt;/</code>", html_escape(&relay.cfg.public_url)),
    };
    Html(format!(
        "<!doctype html><html><head><meta charset=utf-8><title>Alfred relay</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:40rem;margin:3rem auto;padding:0 1rem;color:#222}}</style></head>\
         <body><h1>Alfred relay</h1><p>Hubs connected: <b>{connected}</b> &middot; registered: <b>{claimed}</b></p>\
         <p>Hubs are reachable at {mode}.</p></body></html>"
    ))
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

// ---------------------------------------------------------------------------------------
// Tunnel registration
// ---------------------------------------------------------------------------------------

async fn tunnel_endpoint(relay: Arc<Relay>, req: Request, peer: Option<SocketAddr>) -> Response {
    let (mut parts, _) = req.into_parts();
    let get = |h: &str| parts.headers.get(h).and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string());
    let (Some(hub_id), Some(secret)) = (get(proto::HUB_ID_HEADER), get(proto::HUB_SECRET_HEADER)) else {
        return (StatusCode::UNAUTHORIZED, "missing X-Alfred-Hub-Id / X-Alfred-Hub-Secret").into_response();
    };
    if !valid_hub_id(&hub_id) {
        return (StatusCode::BAD_REQUEST, "invalid hub id").into_response();
    }
    if secret.len() < 16 || secret.len() > 256 {
        return (StatusCode::BAD_REQUEST, "invalid hub secret").into_response();
    }
    let token = get(proto::REGISTRATION_TOKEN_HEADER);
    let client = relay.client_ip(&parts.headers, peer).unwrap_or(IpAddr::from([0, 0, 0, 0]));
    match relay.authorize(&hub_id, &secret, token.as_deref(), client) {
        Ok(()) => {}
        Err(AuthError::Forbidden(msg)) => {
            tracing::warn!(%hub_id, %client, msg, "tunnel rejected");
            return (StatusCode::FORBIDDEN, msg).into_response();
        }
        Err(AuthError::RateLimited) => {
            tracing::warn!(%hub_id, %client, "tunnel rejected: registration rate limit");
            return (StatusCode::TOO_MANY_REQUESTS, "too many new hub registrations from this address").into_response();
        }
        Err(AuthError::Full) => {
            tracing::warn!(%hub_id, "tunnel rejected: relay full");
            return (StatusCode::SERVICE_UNAVAILABLE, "relay is not accepting new hubs").into_response();
        }
        Err(AuthError::Io(e)) => {
            tracing::error!(error = %e, "cannot persist hub store");
            return (StatusCode::INTERNAL_SERVER_ERROR, "store error").into_response();
        }
    }
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    let public_url = relay.cfg.hub_url(&hub_id);
    let mut res = ws.max_message_size(TUNNEL_MAX_MESSAGE).max_frame_size(TUNNEL_MAX_MESSAGE).on_upgrade(move |sock| hub_session(relay, hub_id, sock));
    if let Ok(v) = header::HeaderValue::from_str(&public_url) {
        res.headers_mut().insert(proto::PUBLIC_URL_HEADER, v);
    }
    res
}

async fn hub_session(relay: Arc<Relay>, hub_id: String, sock: WebSocket) {
    let (mut sink, mut stream) = sock.split();
    let (tx, mut rx) = mpsc::channel::<(Message, Option<BodyBudget>)>(256);
    let (shutdown, mut shutdown_rx) = watch::channel(false);
    let conn = Arc::new(HubConn {
        conn_id: relay.next_conn.fetch_add(1, Ordering::Relaxed),
        tx,
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        http_slots: Arc::new(Semaphore::new(relay.cfg.max_concurrent_requests)),
        ws_slots: Arc::new(Semaphore::new(relay.cfg.max_websockets)),
        bodies: relay.hub_bodies(),
        shutdown,
    });
    if let Some(old) = relay.hubs.lock().unwrap().insert(hub_id.clone(), conn.clone()) {
        tracing::info!(%hub_id, "replacing previous tunnel for hub");
        old.shutdown.send_replace(true);
    }
    relay.mark_connected(&hub_id);
    tracing::info!(%hub_id, conn = conn.conn_id, "hub connected");

    let writer = tokio::spawn(async move {
        while let Some((m, _budget)) = rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    let mut ping = tokio::time::interval(relay.cfg.ping_interval);
    ping.tick().await;
    let mut deadline = tokio::time::Instant::now() + relay.cfg.silence_timeout;
    let reason = loop {
        tokio::select! {
            _ = shutdown_rx.changed() => break "replaced by newer connection",
            _ = ping.tick() => {
                conn.try_send(Frame::Ping);
            }
            _ = tokio::time::sleep_until(deadline) => break "silence timeout",
            m = stream.next() => {
                let m = match m {
                    Some(Ok(m)) => m,
                    Some(Err(_)) | None => break "connection closed",
                };
                deadline = tokio::time::Instant::now() + relay.cfg.silence_timeout;
                match m {
                    Message::Text(t) => match Frame::from_json(t.as_str()) {
                        Ok(f) => route_hub_frame(&conn, f),
                        Err(e) => tracing::debug!(error = %e, "ignoring unknown frame from hub"),
                    },
                    Message::Close(_) => break "hub closed tunnel",
                    _ => {}
                }
            }
        }
    };

    {
        let mut hubs = relay.hubs.lock().unwrap();
        if hubs.get(&hub_id).is_some_and(|c| c.conn_id == conn.conn_id) {
            hubs.remove(&hub_id);
        }
    }
    // Dropping senders fails every waiting request (502) and closes tunneled websockets.
    conn.pending.lock().unwrap().clear();
    writer.abort();
    tracing::info!(%hub_id, conn = conn.conn_id, reason, "hub disconnected");
}

fn route_hub_frame(conn: &HubConn, f: Frame) {
    match f {
        Frame::Res { id, .. } | Frame::ResEnd { id } | Frame::WsClose { id } => conn.dispatch(id, f, true),
        Frame::ResStart { id, .. } | Frame::ResChunk { id, .. } | Frame::WsMsg { id, .. } => conn.dispatch(id, f, false),
        Frame::Pong => {}
        _ => tracing::debug!("unexpected frame from hub"),
    }
}

// ---------------------------------------------------------------------------------------
// Forwarding
// ---------------------------------------------------------------------------------------

fn error(status: StatusCode, msg: &'static str) -> Response {
    (status, msg).into_response()
}

/// Headers sent to the hub. `X-Forwarded-For` carries exactly one address: the client
/// IP as determined by the relay (client-supplied values are never passed through, so
/// the hub can trust its last hop).
fn forwarded_headers(headers: &HeaderMap, client: Option<IpAddr>, prefix: &str, cfg: &RelayConfig) -> Headers {
    let mut out: Headers = Vec::with_capacity(headers.len() + 4);
    for (k, v) in headers {
        let name = k.as_str();
        if is_hop_by_hop(name) {
            continue;
        }
        if matches!(name, "x-forwarded-for" | "x-forwarded-proto" | "x-forwarded-host" | "x-forwarded-prefix" | "forwarded" | "x-real-ip") {
            continue;
        }
        out.push((name.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()));
    }
    if let Some(ip) = client {
        out.push(("x-forwarded-for".into(), ip.to_string()));
    }
    out.push(("x-forwarded-proto".into(), cfg.scheme().into()));
    if let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) {
        out.push(("x-forwarded-host".into(), host.to_string()));
    }
    if !prefix.is_empty() {
        out.push(("x-forwarded-prefix".into(), prefix.to_string()));
    }
    out
}

fn is_ws_upgrade(headers: &HeaderMap) -> bool {
    headers.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

/// How the hub is addressed; decides which response headers are safe to pass through.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// `/h/<hub_id>/…` on the relay's shared origin.
    Path,
    /// `<hub_id>.<domain>`: an origin of its own.
    Subdomain,
}

/// Memory reserved for one request body, from every pool it counts against (the relay's
/// budget, the hub's and the client's share); released on drop.
struct BodyBudget {
    pools: Vec<(Arc<Semaphore>, Option<OwnedSemaphorePermit>)>,
    kib: usize,
}

impl BodyBudget {
    fn new(pools: Vec<Arc<Semaphore>>) -> Self {
        Self { pools: pools.into_iter().map(|p| (p, None)).collect(), kib: 0 }
    }

    /// Grows the reservation to `bytes`; false when a pool is used up.
    fn grow_to(&mut self, bytes: usize) -> bool {
        let want = bytes.div_ceil(1024);
        let Ok(extra) = u32::try_from(want.saturating_sub(self.kib)) else { return false };
        if extra == 0 {
            return true;
        }
        for (pool, held) in &mut self.pools {
            let Ok(p) = pool.clone().try_acquire_many_owned(extra) else { return false };
            match held {
                Some(h) => h.merge(p),
                None => *held = Some(p),
            }
        }
        self.kib = want;
        true
    }
}

/// Buffers a request body, reserving budget as its bytes arrive: a body that is only
/// announced, or absent, holds none.
async fn read_body(body: Body, max: usize, budget: &mut BodyBudget) -> Result<Vec<u8>, Response> {
    let mut stream = body.into_data_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| error(StatusCode::BAD_REQUEST, "cannot read the request body"))?;
        let len = out.len() + chunk.len();
        if len > max {
            return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"));
        }
        if !budget.grow_to(len) {
            return Err(error(StatusCode::SERVICE_UNAVAILABLE, "relay is busy, retry later"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn forward(relay: Arc<Relay>, hub_id: String, prefix: String, path: String, req: Request, peer: Option<SocketAddr>, mode: Mode) -> Response {
    let Some(hub) = relay.hub(&hub_id) else {
        return error(StatusCode::BAD_GATEWAY, "hub is not connected to this relay");
    };
    let (mut parts, body) = req.into_parts();
    let client = relay.client_ip(&parts.headers, peer);
    let headers = forwarded_headers(&parts.headers, client, &prefix, &relay.cfg);
    tracing::debug!(%hub_id, method = %parts.method, %path, "forward");

    let Ok(ip_slot) = relay.acquire_ip_slot(client) else {
        return error(StatusCode::TOO_MANY_REQUESTS, "too many concurrent requests from this address");
    };

    let mut pools = vec![relay.inflight.clone(), hub.bodies.clone()];
    pools.extend(ip_slot.as_ref().map(|s| s.bodies.clone()));
    if is_ws_upgrade(&parts.headers) {
        return forward_ws(hub, &mut parts, path, headers, ip_slot, pools).await;
    }

    let declared = parts.headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|l| l > relay.cfg.max_body) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let mut budget = BodyBudget::new(pools);
    let body = match tokio::time::timeout(relay.cfg.body_timeout, read_body(body, relay.cfg.max_body, &mut budget)).await {
        Ok(Ok(b)) => b,
        Ok(Err(res)) => return res,
        Err(_) => return error(StatusCode::REQUEST_TIMEOUT, "request body took too long"),
    };
    // Taken only now, so that stalled uploads cannot use up the hub's slots.
    let Ok(permit) = hub.http_slots.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "too many concurrent requests for this hub");
    };
    let (mut pending, mut rx) = hub.register(permit);
    let frame = Frame::Req { id: pending.id, method: parts.method.as_str().to_string(), path, headers, body: (!body.is_empty()).then(|| b64_encode(&body)) };
    match tokio::time::timeout(relay.cfg.request_timeout, hub.send(frame, Some(budget))).await {
        Err(_) => return error(StatusCode::GATEWAY_TIMEOUT, "hub did not take the request in time"),
        Ok(false) => return error(StatusCode::BAD_GATEWAY, "hub disconnected"),
        Ok(true) => {}
    }
    let first = match tokio::time::timeout(relay.cfg.request_timeout, rx.recv()).await {
        Err(_) => return error(StatusCode::GATEWAY_TIMEOUT, "hub did not respond in time"),
        Ok(None) => return error(StatusCode::BAD_GATEWAY, "hub disconnected"),
        Ok(Some(f)) => f,
    };
    match first {
        Frame::Res { status, headers, body, .. } => {
            pending.finished();
            let body = match body.as_deref().map(b64_decode).transpose() {
                Ok(b) => b.unwrap_or_default(),
                Err(_) => return error(StatusCode::BAD_GATEWAY, "invalid body from hub"),
            };
            build_response(status, headers, held_body(body, ip_slot), mode)
        }
        Frame::ResStart { status, headers, .. } => {
            let st = StreamState { rx, pending, _ip_slot: ip_slot, done: false };
            let stream = futures::stream::unfold(st, |mut st| async move {
                if st.done {
                    return None;
                }
                loop {
                    match st.rx.recv().await {
                        Some(Frame::ResChunk { body, .. }) => match b64_decode(&body) {
                            Ok(b) => return Some((Ok(Bytes::from(b)), st)),
                            Err(_) => continue,
                        },
                        Some(Frame::ResEnd { .. }) => {
                            st.pending.finished();
                            return None;
                        }
                        Some(_) => continue,
                        None => {
                            st.done = true;
                            return Some((Err(std::io::Error::other("hub disconnected mid-stream")), st));
                        }
                    }
                }
            });
            build_response(status, headers, Body::from_stream(stream), mode)
        }
        _ => error(StatusCode::BAD_GATEWAY, "unexpected frame from hub"),
    }
}

/// An answer that keeps its address's slot until the client has taken it.
fn held_body(body: Vec<u8>, slot: Option<IpSlot>) -> Body {
    if body.len() <= WRITE_BUFFER {
        return Body::from(body);
    }
    let parts = futures::stream::unfold((Bytes::from(body), slot), |(mut rest, slot)| async move {
        if rest.is_empty() {
            return None;
        }
        let part = rest.split_to(rest.len().min(WRITE_BUFFER));
        Some((Ok::<_, std::io::Error>(part), (rest, slot)))
    });
    Body::from_stream(parts)
}

struct StreamState {
    rx: mpsc::Receiver<Frame>,
    pending: Pending,
    _ip_slot: Option<IpSlot>,
    done: bool,
}

/// Response headers a hub must not set on a shared origin: they would act on every
/// hub served from it (cookies, service-worker scope beyond the hub's path, wiping
/// other hubs' storage).
fn blocked_response_header(name: &str, value: &str, mode: Mode) -> bool {
    match mode {
        Mode::Path => {
            name.eq_ignore_ascii_case("set-cookie") || name.eq_ignore_ascii_case("service-worker-allowed") || name.eq_ignore_ascii_case("clear-site-data")
        }
        // Own origin, but a `Domain=` cookie would reach sibling hubs on the relay domain.
        Mode::Subdomain => name.eq_ignore_ascii_case("set-cookie") && value.split(';').skip(1).any(|a| a.trim().to_ascii_lowercase().starts_with("domain")),
    }
}

fn build_response(status: u16, headers: Headers, body: Body, mode: Mode) -> Response {
    let mut res = Response::new(body);
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let hm = res.headers_mut();
    for (k, v) in headers {
        if is_hop_by_hop(&k) || blocked_response_header(&k, &v, mode) {
            continue;
        }
        if let (Ok(k), Ok(v)) = (header::HeaderName::from_bytes(k.as_bytes()), header::HeaderValue::from_str(&v)) {
            hm.append(k, v);
        }
    }
    res
}

async fn forward_ws(hub: Arc<HubConn>, parts: &mut Parts, path: String, headers: Headers, ip_slot: Option<IpSlot>, pools: Vec<Arc<Semaphore>>) -> Response {
    let Ok(permit) = hub.ws_slots.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "too many websockets for this hub");
    };
    let ws = match WebSocketUpgrade::from_request_parts(parts, &()).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    // No end-to-end subprotocol negotiation: accept the client's first offer.
    let protocols: Vec<String> = parts
        .headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').map(|p| p.trim().to_string()).find(|p| !p.is_empty()))
        .into_iter()
        .collect();
    let headers: Headers = headers.into_iter().filter(|(k, _)| !is_ws_handshake(k)).collect();
    let ws = ws.protocols(protocols).max_message_size(WS_MAX_MESSAGE).max_frame_size(WS_MAX_MESSAGE);
    ws.on_upgrade(move |sock| ws_session(hub, path, headers, sock, permit, ip_slot, pools))
}

async fn ws_session(
    hub: Arc<HubConn>,
    path: String,
    headers: Headers,
    sock: WebSocket,
    permit: OwnedSemaphorePermit,
    _ip_slot: Option<IpSlot>,
    pools: Vec<Arc<Semaphore>>,
) {
    // `None`: the budget is used up.
    let budget = |len: usize| {
        let mut b = BodyBudget::new(if len < WS_COUNTED { vec![] } else { pools.clone() });
        b.grow_to(len).then_some(b)
    };
    let (mut pending, mut rx) = hub.register(permit);
    let id = pending.id;
    pending.on_drop = Some(Frame::WsClose { id });
    if !hub.send(Frame::WsOpen { id, path, headers }, None).await {
        return;
    }
    let (mut csink, mut cstream) = sock.split();
    loop {
        tokio::select! {
            f = rx.recv() => match f {
                Some(Frame::WsMsg { text: Some(t), .. }) => {
                    if csink.send(Message::Text(t.into())).await.is_err() { break; }
                }
                Some(Frame::WsMsg { bin: Some(b), .. }) => {
                    if let Ok(b) = b64_decode(&b) {
                        if csink.send(Message::Binary(b.into())).await.is_err() { break; }
                    }
                }
                Some(Frame::WsClose { .. }) | None => {
                    pending.finished();
                    let _ = csink.send(Message::Close(None)).await;
                    break;
                }
                Some(_) => {}
            },
            m = cstream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let Some(held) = budget(t.len()) else { break };
                    if !hub.send(Frame::WsMsg { id, text: Some(t.as_str().to_string()), bin: None }, Some(held)).await { break; }
                }
                Some(Ok(Message::Binary(b))) => {
                    let Some(held) = budget(b.len()) else { break };
                    if !hub.send(Frame::WsMsg { id, text: None, bin: Some(b64_encode(&b)) }, Some(held)).await { break; }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_id_validation() {
        assert!(valid_hub_id("0123456789abcdef"));
        assert!(!valid_hub_id(""));
        assert!(!valid_hub_id("ABC"));
        assert!(!valid_hub_id("a.b"));
        assert!(!valid_hub_id("-a"));
    }

    fn tmp() -> PathBuf {
        // The clock alone is too coarse: tests running in parallel got the same directory.
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("alfred-relay-unit-{}-{n}-{seq}", std::process::id()))
    }

    #[test]
    fn status_page_names_no_version() {
        let r = Relay::new(RelayConfig::new("https://r.test", tmp())).unwrap();
        let page = status_page(&r).0;
        assert!(page.contains("Alfred relay") && !page.contains(env!("CARGO_PKG_VERSION")) && !page.contains("Version"), "{page}");
    }

    #[test]
    fn registration_limits() {
        let mut cfg = RelayConfig::new("https://r.test", tmp());
        cfg.allow_path_mode = true;
        cfg.registrations_per_ip_per_hour = 2;
        cfg.max_hubs = 3;
        let r = Relay::new(cfg).unwrap();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let s = "s".repeat(32);
        r.authorize("a1", &s, None, ip).unwrap();
        r.authorize("a2", &s, None, ip).unwrap();
        assert!(matches!(r.authorize("a3", &s, None, ip), Err(AuthError::RateLimited)));
        // Known ids reconnect regardless of the limit.
        r.authorize("a1", &s, None, ip).unwrap();
        r.authorize("b1", &s, None, "10.0.0.2".parse().unwrap()).unwrap();
        assert!(matches!(r.authorize("c1", &s, None, "10.0.0.3".parse().unwrap()), Err(AuthError::Full)));
        // Never-connected claims expire.
        for rec in r.store.lock().unwrap().hubs.values_mut() {
            rec.claimed_at -= UNCONNECTED_TTL.as_secs() + 1;
        }
        r.mark_connected("a1");
        r.authorize("c1", &s, None, "10.0.0.3".parse().unwrap()).unwrap();
        let ids: Vec<String> = r.store.lock().unwrap().hubs.keys().cloned().collect();
        assert_eq!(ids, vec!["a1".to_string(), "c1".to_string()]);
    }

    #[test]
    fn registrations_count_ipv6_by_64() {
        let mut cfg = RelayConfig::new("https://r.test", tmp());
        cfg.allow_path_mode = true;
        cfg.registrations_per_ip_per_hour = 1;
        let r = Relay::new(cfg).unwrap();
        let s = "s".repeat(32);
        r.authorize("a1", &s, None, "2001:db8:1:2::a".parse().unwrap()).unwrap();
        assert!(matches!(r.authorize("a2", &s, None, "2001:db8:1:2:ffff::b".parse().unwrap()), Err(AuthError::RateLimited)));
        r.authorize("a3", &s, None, "2001:db8:1:3::a".parse().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn hub_that_stops_reading_does_not_hold_requests() {
        let mut cfg = RelayConfig::new("https://r.test", tmp());
        cfg.request_timeout = Duration::from_millis(50);
        let relay = Relay::new(cfg).unwrap();
        let (tx, _rx) = mpsc::channel(1);
        tx.try_send((Message::Text("queue is full".into()), None)).unwrap();
        let hub = HubConn {
            conn_id: 1,
            tx,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            http_slots: Arc::new(Semaphore::new(1)),
            ws_slots: Arc::new(Semaphore::new(1)),
            bodies: relay.hub_bodies(),
            shutdown: watch::channel(false).0,
        };
        relay.hubs.lock().unwrap().insert("ab".into(), Arc::new(hub));
        let req = Request::builder().uri("/h/ab/").body(Body::from("x")).unwrap();
        let res = tokio::time::timeout(Duration::from_secs(5), dispatch(State(relay.clone()), req)).await.expect("request held");
        assert_eq!(res.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(relay.inflight.available_permits(), relay.cfg.inflight_body_budget / 1024);
    }

    #[test]
    fn hub_urls() {
        let mut c = RelayConfig::new("https://relay.example.com/", tmp());
        assert_eq!(c.hub_url("ab"), "https://relay.example.com/h/ab/");
        c.domain = Some("relay.example.com".into());
        assert_eq!(c.hub_url("ab"), "https://ab.relay.example.com/");
        let mut c = RelayConfig::new("http://relay.test:8443", tmp());
        c.domain = Some("relay.test".into());
        assert_eq!(c.hub_url("ab"), "http://ab.relay.test:8443/");
    }

    #[test]
    fn subdomain_parsing() {
        assert_eq!(subdomain_hub("abc123.relay.example.com", "relay.example.com").as_deref(), Some("abc123"));
        assert_eq!(subdomain_hub("relay.example.com", "relay.example.com"), None);
        assert_eq!(subdomain_hub("x.y.relay.example.com", "relay.example.com"), None);
        assert_eq!(subdomain_hub("abcrelay.example.com", "relay.example.com"), None);
    }
}
