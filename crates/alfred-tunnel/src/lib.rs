//! Hub side of the Alfred relay tunnel.
//!
//! The hub keeps one outbound WebSocket to an `alfred-relay` server. The relay forwards
//! HTTP requests and WebSocket sessions for `https://<relay>/h/<hub_id>/…` over that
//! socket; this crate executes them against the hub's own local listener
//! (`TunnelConfig::local_base`) so behaviour is identical to direct access.
//! Protocol: `docs/remote.md` ("Relay tunnel protocol (v1)").

pub mod proto;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context as _};
use futures::{SinkExt as _, StreamExt as _};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::{
    self,
    client::IntoClientRequest as _,
    http::{HeaderName, HeaderValue},
    Message,
};

use proto::{b64_decode, b64_encode, is_hop_by_hop, is_ws_handshake, Frame, Headers};

/// Connection is considered dead after this long without any frame from the relay
/// (the relay pings every 20 s).
const SILENCE_TIMEOUT: Duration = Duration::from_secs(60);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// A session that lasted at least this long resets the backoff.
const STABLE_SESSION: Duration = Duration::from_secs(10);
/// Responses without content-length, or larger than this, are streamed in chunks.
const STREAM_THRESHOLD: u64 = 1024 * 1024;
/// Maximum payload of a single `res_chunk` frame (before base64).
const MAX_CHUNK: usize = 256 * 1024;
const TUNNEL_MAX_MESSAGE: usize = 64 * 1024 * 1024;
/// Messages buffered per tunneled WebSocket towards the local socket; a stream that
/// falls further behind is closed instead of buffering without bound.
const WS_BUFFER: usize = 256;
/// The same in KiB: room for two messages of the largest size.
const WS_BUFFER_KIB: usize = 8 * 1024;

/// A tunneled WebSocket's queue towards the local socket, limited by count and by size.
#[derive(Clone)]
struct WsQueue {
    tx: mpsc::Sender<(Message, OwnedSemaphorePermit)>,
    room: Arc<Semaphore>,
}

impl WsQueue {
    /// False when the local socket cannot keep up.
    fn push(&self, m: Message) -> bool {
        let Ok(kib) = u32::try_from(m.len().div_ceil(1024)) else { return false };
        let Ok(held) = self.room.clone().try_acquire_many_owned(kib) else { return false };
        !matches!(self.tx.try_send((m, held)), Err(mpsc::error::TrySendError::Full(_)))
    }
}

#[derive(Clone, Debug)]
pub struct TunnelConfig {
    /// Relay base URL, e.g. `https://relay.example.com` (http/https/ws/wss accepted).
    pub relay_url: String,
    /// 16 lowercase hex chars, see [`generate_credentials`].
    pub hub_id: String,
    /// 64 lowercase hex chars, see [`generate_credentials`].
    pub hub_secret: String,
    /// Hub's local listener, e.g. `http://127.0.0.1:8123`.
    pub local_base: String,
    /// Sent as `X-Alfred-Registration-Token` (relays started with `--registration-token`
    /// require it to claim a new hub id).
    pub registration_token: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TunnelStatus {
    Disabled,
    Connecting,
    Connected,
    Disconnected { error: String },
}

/// Public URL of a hub behind a relay in path mode: `https://relay/h/<hub_id>/`. Prefer the
/// URL the relay advertises on connect ([`run_with_public_url`]): relays with a domain
/// serve each hub on its own origin `https://<hub_id>.<domain>/`.
pub fn public_url(relay_url: &str, hub_id: &str) -> String {
    format!("{}/h/{}/", relay_url.trim_end_matches('/'), hub_id)
}

/// Fresh `(hub_id, hub_secret)`: 8 random bytes hex (16 chars), 32 random bytes hex (64 chars).
pub fn generate_credentials() -> (String, String) {
    let id: [u8; 8] = rand::random();
    let secret: [u8; 32] = rand::random();
    (hex::encode(id), hex::encode(secret))
}

/// `https://relay.example.com` -> `wss://relay.example.com/_tunnel`.
fn tunnel_url(relay_url: &str) -> anyhow::Result<String> {
    let base = relay_url.trim().trim_end_matches('/');
    let ws = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if base.starts_with("wss://") || base.starts_with("ws://") {
        base.to_string()
    } else {
        bail!("relay_url must start with http://, https://, ws:// or wss://: {relay_url:?}");
    };
    Ok(format!("{ws}/_tunnel"))
}

/// `http://127.0.0.1:8123` -> `ws://127.0.0.1:8123`.
fn local_ws_base(local_base: &str) -> String {
    let base = local_base.trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    }
}

/// URL of a path from the relay on the hub's own listener (`base`, without a trailing
/// slash). The relay chooses only the path: one that would lead to another scheme, host or
/// port (`@other-host/…` turns `base` into user info) is refused.
fn local_url(base: &str, path: &str) -> anyhow::Result<reqwest::Url> {
    if !path.starts_with('/') {
        bail!("path does not start with '/'");
    }
    let own = reqwest::Url::parse(base).context("invalid local address")?;
    let url = reqwest::Url::parse(&format!("{base}{path}")).context("invalid path")?;
    let target = |u: &reqwest::Url| (u.scheme().to_string(), u.host_str().map(str::to_string), u.port_or_known_default());
    if target(&url) != target(&own) {
        bail!("path leads away from the hub");
    }
    Ok(url)
}

/// Runs forever, reconnecting with exponential backoff (1 s → 60 s) and publishing
/// the connection state on `status`. Cancel by aborting/dropping the task.
pub async fn run(cfg: TunnelConfig, status: watch::Sender<TunnelStatus>) {
    let (public_url, _rx) = watch::channel(None);
    run_with_public_url(cfg, status, public_url).await
}

/// Like [`run`], also publishing the hub's public URL as advertised by the relay
/// (`X-Alfred-Public-Url` on the tunnel handshake) once connected.
pub async fn run_with_public_url(cfg: TunnelConfig, status: watch::Sender<TunnelStatus>, public_url: watch::Sender<Option<String>>) {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("reqwest client");
    let mut backoff = BACKOFF_MIN;
    loop {
        status.send_replace(TunnelStatus::Connecting);
        let started = Instant::now();
        let err = match session(&cfg, &client, &status, &public_url).await {
            Ok(()) => "relay closed the tunnel".to_string(),
            Err(e) => format!("{e:#}"),
        };
        if started.elapsed() >= STABLE_SESSION {
            backoff = BACKOFF_MIN;
        }
        tracing::warn!(error = %err, retry_in = ?backoff, "relay tunnel disconnected");
        status.send_replace(TunnelStatus::Disconnected { error: err });
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

struct Ctx {
    tx: mpsc::Sender<Message>,
    client: reqwest::Client,
    local_base: String,
    /// In-flight request / ws tasks by stream id (for `cancel` and session teardown).
    tasks: Mutex<HashMap<u64, AbortHandle>>,
    /// Open tunneled WebSockets: messages from the relay to the local socket (bounded).
    ws: Mutex<HashMap<u64, WsQueue>>,
}

impl Ctx {
    async fn send(&self, f: Frame) -> bool {
        self.tx.send(Message::text(f.to_json())).await.is_ok()
    }

    fn finish(&self, id: u64) {
        self.tasks.lock().unwrap().remove(&id);
    }
}

async fn session(
    cfg: &TunnelConfig,
    client: &reqwest::Client,
    status: &watch::Sender<TunnelStatus>,
    public_url: &watch::Sender<Option<String>>,
) -> anyhow::Result<()> {
    let url = tunnel_url(&cfg.relay_url)?;
    let mut req = url.as_str().into_client_request().context("invalid relay url")?;
    req.headers_mut().insert(proto::HUB_ID_HEADER, HeaderValue::from_str(&cfg.hub_id).context("invalid hub_id")?);
    req.headers_mut().insert(proto::HUB_SECRET_HEADER, HeaderValue::from_str(&cfg.hub_secret).context("invalid hub_secret")?);
    if let Some(t) = cfg.registration_token.as_deref().filter(|t| !t.is_empty()) {
        req.headers_mut().insert(proto::REGISTRATION_TOKEN_HEADER, HeaderValue::from_str(t).context("invalid registration token")?);
    }
    // A 16 MiB request body is ~22 MiB once base64'd into one JSON frame.
    let ws_cfg = tungstenite::protocol::WebSocketConfig::default().max_frame_size(Some(TUNNEL_MAX_MESSAGE)).max_message_size(Some(TUNNEL_MAX_MESSAGE));
    let (ws, resp) = match tokio_tungstenite::connect_async_with_config(req, Some(ws_cfg), false).await {
        Ok(ok) => ok,
        Err(tungstenite::Error::Http(resp)) => {
            let code = resp.status();
            let msg: String =
                resp.body().as_deref().map(|b| String::from_utf8_lossy(b).chars().filter(|c| !c.is_control()).take(200).collect()).unwrap_or_default();
            if code == 403 {
                if msg.is_empty() {
                    bail!("relay rejected hub credentials (HTTP 403): hub id taken with a different secret");
                }
                bail!("relay rejected hub (HTTP 403): {msg}");
            }
            if msg.is_empty() {
                bail!("relay refused tunnel: HTTP {code}");
            }
            bail!("relay refused tunnel: HTTP {code}: {msg}");
        }
        Err(e) => return Err(anyhow!(e).context(format!("connecting to {url}"))),
    };
    tracing::info!(relay = %cfg.relay_url, hub_id = %cfg.hub_id, "relay tunnel connected");
    let advertised = resp
        .headers()
        .get(proto::PUBLIC_URL_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(str::to_string);
    public_url.send_if_modified(|cur| {
        if *cur != advertised {
            cur.clone_from(&advertised);
            true
        } else {
            false
        }
    });
    status.send_replace(TunnelStatus::Connected);

    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::channel::<Message>(256);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let ctx = Arc::new(Ctx {
        tx,
        client: client.clone(),
        local_base: cfg.local_base.trim_end_matches('/').to_string(),
        tasks: Mutex::new(HashMap::new()),
        ws: Mutex::new(HashMap::new()),
    });

    let result = async {
        loop {
            let msg = match tokio::time::timeout(SILENCE_TIMEOUT, stream.next()).await {
                Err(_) => bail!("no traffic from relay for {}s", SILENCE_TIMEOUT.as_secs()),
                Ok(None) => return Ok(()),
                Ok(Some(Err(e))) => return Err(anyhow!(e).context("tunnel read")),
                Ok(Some(Ok(m))) => m,
            };
            match msg {
                Message::Text(t) => match Frame::from_json(t.as_str()) {
                    Ok(f) => handle_frame(&ctx, f).await,
                    Err(e) => tracing::debug!(error = %e, "ignoring unknown tunnel frame"),
                },
                Message::Close(_) => return Ok(()),
                _ => {}
            }
        }
    }
    .await;

    // Teardown: abort everything in flight; dropping ws senders closes local sockets.
    for (_, h) in ctx.tasks.lock().unwrap().drain() {
        h.abort();
    }
    ctx.ws.lock().unwrap().clear();
    writer.abort();
    result
}

async fn handle_frame(ctx: &Arc<Ctx>, f: Frame) {
    match f {
        Frame::Ping => {
            ctx.send(Frame::Pong).await;
        }
        Frame::Req { id, method, path, headers, body } => {
            let c = ctx.clone();
            let mut tasks = ctx.tasks.lock().unwrap();
            let h = tokio::spawn(async move {
                http_request(&c, id, method, path, headers, body).await;
                c.finish(id);
            });
            tasks.insert(id, h.abort_handle());
        }
        Frame::WsOpen { id, path, headers } => {
            let (wtx, wrx) = mpsc::channel(WS_BUFFER);
            ctx.ws.lock().unwrap().insert(id, WsQueue { tx: wtx, room: Arc::new(Semaphore::new(WS_BUFFER_KIB)) });
            let c = ctx.clone();
            let mut tasks = ctx.tasks.lock().unwrap();
            let h = tokio::spawn(async move {
                ws_stream(&c, id, path, headers, wrx).await;
                c.finish(id);
            });
            tasks.insert(id, h.abort_handle());
        }
        Frame::WsMsg { id, text, bin } => {
            let msg = match (text, bin) {
                (Some(t), _) => Message::text(t),
                (None, Some(b)) => match b64_decode(&b) {
                    Ok(b) => Message::binary(b),
                    Err(_) => return,
                },
                (None, None) => return,
            };
            let overflow = {
                let mut ws = ctx.ws.lock().unwrap();
                match ws.get(&id).map(|q| q.push(msg)) {
                    Some(false) => {
                        // Local socket can't keep up: close it rather than buffer unboundedly.
                        ws.remove(&id);
                        true
                    }
                    _ => false,
                }
            };
            if overflow {
                tracing::warn!(id, "tunneled websocket too slow; closing");
                ctx.send(Frame::WsClose { id }).await;
            }
        }
        Frame::WsClose { id } => {
            // Dropping the sender makes the stream task close the local socket.
            ctx.ws.lock().unwrap().remove(&id);
        }
        Frame::Cancel { id } => {
            ctx.ws.lock().unwrap().remove(&id);
            if let Some(h) = ctx.tasks.lock().unwrap().remove(&id) {
                h.abort();
            }
        }
        _ => {}
    }
}

fn header_list(h: &reqwest::header::HeaderMap) -> Headers {
    h.iter().filter(|(k, _)| !is_hop_by_hop(k.as_str())).map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect()
}

fn error_res(id: u64, status: u16, msg: &str) -> Frame {
    Frame::Res { id, status, headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())], body: Some(b64_encode(msg.as_bytes())) }
}

async fn http_request(ctx: &Ctx, id: u64, method: String, path: String, headers: Headers, body: Option<String>) {
    let Ok(method) = reqwest::Method::from_bytes(method.as_bytes()) else {
        ctx.send(error_res(id, 400, "invalid method")).await;
        return;
    };
    let url = match local_url(&ctx.local_base, &path) {
        Ok(u) => u,
        Err(e) => {
            tracing::warn!(error = %e, ?path, "tunneled request refused");
            ctx.send(error_res(id, 400, "invalid path")).await;
            return;
        }
    };
    let body = match body.as_deref().map(b64_decode).transpose() {
        Ok(b) => b.unwrap_or_default(),
        Err(_) => {
            ctx.send(error_res(id, 400, "invalid body encoding")).await;
            return;
        }
    };
    let mut hm = reqwest::header::HeaderMap::new();
    for (k, v) in &headers {
        if is_hop_by_hop(k) || k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case(proto::VIA_HEADER) {
            continue;
        }
        if let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            hm.append(k, v);
        }
    }
    hm.insert(proto::VIA_HEADER, HeaderValue::from_static(proto::VIA_RELAY));
    let res = match ctx.client.request(method, url).headers(hm).body(body).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, %path, "tunneled request to local hub failed");
            ctx.send(error_res(id, 502, &format!("hub unreachable: {e}"))).await;
            return;
        }
    };
    let status = res.status().as_u16();
    let headers = header_list(res.headers());
    let is_sse = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.trim_start().to_ascii_lowercase().starts_with("text/event-stream"));
    let streaming = is_sse || res.content_length().is_none_or(|l| l > STREAM_THRESHOLD);

    if !streaming {
        let frame = match res.bytes().await {
            Ok(b) => Frame::Res { id, status, headers, body: (!b.is_empty()).then(|| b64_encode(&b)) },
            Err(e) => error_res(id, 502, &format!("reading hub response: {e}")),
        };
        ctx.send(frame).await;
        return;
    }

    if !ctx.send(Frame::ResStart { id, status, headers }).await {
        return;
    }
    let mut body = res.bytes_stream();
    while let Some(chunk) = body.next().await {
        match chunk {
            Ok(bytes) => {
                for piece in bytes.chunks(MAX_CHUNK) {
                    if !ctx.send(Frame::ResChunk { id, body: b64_encode(piece) }).await {
                        return;
                    }
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "hub response stream ended with error");
                break;
            }
        }
    }
    ctx.send(Frame::ResEnd { id }).await;
}

async fn ws_stream(ctx: &Ctx, id: u64, path: String, headers: Headers, mut from_relay: mpsc::Receiver<(Message, OwnedSemaphorePermit)>) {
    let local = async {
        let url = local_url(&local_ws_base(&ctx.local_base), &path)?;
        let mut req = url.as_str().into_client_request()?;
        for (k, v) in &headers {
            if is_hop_by_hop(k) || is_ws_handshake(k) || k.eq_ignore_ascii_case(proto::VIA_HEADER) {
                continue;
            }
            if let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                req.headers_mut().append(k, v);
            }
        }
        req.headers_mut().insert(proto::VIA_HEADER, HeaderValue::from_static(proto::VIA_RELAY));
        tokio_tungstenite::connect_async(req).await.map(|(ws, _)| ws).map_err(anyhow::Error::from)
    }
    .await;
    let ws = match local {
        Ok(ws) => ws,
        Err(e) => {
            tracing::warn!(error = %e, ?path, "tunneled websocket: local connect failed");
            ctx.ws.lock().unwrap().remove(&id);
            ctx.send(Frame::WsClose { id }).await;
            return;
        }
    };
    let (mut lsink, mut lstream) = ws.split();
    let mut notify_relay = true;
    loop {
        tokio::select! {
            cmd = from_relay.recv() => match cmd {
                Some((m, _room)) => {
                    if lsink.send(m).await.is_err() {
                        break;
                    }
                }
                None => {
                    // Relay side closed.
                    notify_relay = false;
                    let _ = lsink.send(Message::Close(None)).await;
                    break;
                }
            },
            m = lstream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    if !ctx.send(Frame::WsMsg { id, text: Some(t.as_str().to_string()), bin: None }).await {
                        break;
                    }
                }
                Some(Ok(Message::Binary(b))) => {
                    if !ctx.send(Frame::WsMsg { id, text: None, bin: Some(b64_encode(&b)) }).await {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    ctx.ws.lock().unwrap().remove(&id);
    if notify_relay {
        ctx.send(Frame::WsClose { id }).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn websocket_queue_is_limited_by_size_too() {
        let (tx, mut rx) = mpsc::channel(WS_BUFFER);
        let q = WsQueue { tx, room: Arc::new(Semaphore::new(WS_BUFFER_KIB)) };
        let big = || Message::binary(vec![0u8; 4 * 1024 * 1024]);
        assert!(q.push(big()) && q.push(big()));
        assert!(!q.push(big()));
        drop(rx.recv().await);
        assert!(q.push(big()), "room again after one was written");
    }

    #[test]
    fn urls() {
        assert_eq!(public_url("https://relay.example.com/", "abcd"), "https://relay.example.com/h/abcd/");
        assert_eq!(tunnel_url("https://r.example.com").unwrap(), "wss://r.example.com/_tunnel");
        assert_eq!(tunnel_url("http://127.0.0.1:9/").unwrap(), "ws://127.0.0.1:9/_tunnel");
        assert!(tunnel_url("ftp://x").is_err());
        assert_eq!(local_ws_base("http://127.0.0.1:8123/"), "ws://127.0.0.1:8123");
    }

    #[test]
    fn local_urls_stay_on_the_hub() {
        for base in ["http://127.0.0.1:8123", "ws://127.0.0.1:8123", "http://[::1]:8123", "http://localhost"] {
            for path in ["/", "/api/states?x=@1", "//192.168.1.20:8080/api", "/@192.168.1.20/", "/\\192.168.1.20/"] {
                let url = local_url(base, path).unwrap();
                assert!(url.as_str().starts_with(&format!("{base}/")), "{base}{path}: {url}");
            }
            for path in ["", "api", "@192.168.1.20:8080/api", ":x@192.168.1.20/", "0/", ".evil.test/", "\t/@192.168.1.20/"] {
                assert!(local_url(base, path).is_err(), "{base}{path}");
            }
        }
    }

    #[test]
    fn credentials_shape() {
        let (id, secret) = generate_credentials();
        assert_eq!(id.len(), 16);
        assert_eq!(secret.len(), 64);
        assert!(id.chars().chain(secret.chars()).all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(generate_credentials().0, id);
    }

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};

    type RelaySocket = tokio_tungstenite::WebSocketStream<TcpStream>;

    /// A fake relay with the hub's tunnel connected to it.
    async fn fake_relay(local_base: String) -> (RelaySocket, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (hub_id, hub_secret) = generate_credentials();
        let relay_url = format!("http://{}", listener.local_addr().unwrap());
        let cfg = TunnelConfig { relay_url, hub_id, hub_secret, local_base, registration_token: None };
        let task = tokio::spawn(run(cfg, watch::channel(TunnelStatus::Disabled).0));
        let (sock, _) = listener.accept().await.unwrap();
        (tokio_tungstenite::accept_async(sock).await.unwrap(), task)
    }

    /// Sends `f` and returns the hub's answer; panics when the hub connects to `other`.
    async fn ask(relay: &mut RelaySocket, f: Frame, other: &TcpListener) -> Frame {
        relay.send(Message::text(f.to_json())).await.unwrap();
        let answer = async {
            tokio::select! {
                m = relay.next() => Frame::from_json(m.unwrap().unwrap().to_text().unwrap()).unwrap(),
                _ = other.accept() => panic!("the hub connected to another host"),
            }
        };
        tokio::time::timeout(Duration::from_secs(5), answer).await.expect("no answer from the hub")
    }

    #[tokio::test]
    async fn relay_path_cannot_change_the_host() {
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = other.local_addr().unwrap();
        let (mut relay, _task) = fake_relay(format!("http://{}", hub.local_addr().unwrap())).await;
        for (id, path) in [format!("@{to}/api"), format!(":x@{to}/"), String::new(), "api".into()].into_iter().enumerate() {
            let id = id as u64;
            let got = ask(&mut relay, Frame::WsOpen { id, path: path.clone(), headers: vec![] }, &other).await;
            assert!(matches!(got, Frame::WsClose { id: i } if i == id), "{path}: {got:?}");
            let req = Frame::Req { id, method: "GET".into(), path: path.clone(), headers: vec![], body: None };
            let got = ask(&mut relay, req, &other).await;
            assert!(matches!(got, Frame::Res { status: 400, .. }), "{path}: {got:?}");
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = other.local_addr().unwrap();
        let base = format!("http://{}", hub.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = hub.accept().await {
                let _ = s.read(&mut [0u8; 4096]).await;
                let res = format!("HTTP/1.1 302 Found\r\nlocation: http://{to}/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                let _ = s.write_all(res.as_bytes()).await;
            }
        });
        let (mut relay, _task) = fake_relay(base).await;
        let got = ask(&mut relay, Frame::Req { id: 1, method: "GET".into(), path: "/a".into(), headers: vec![], body: None }, &other).await;
        assert!(matches!(got, Frame::Res { status: 302, .. }), "{got:?}");
        let got = ask(&mut relay, Frame::WsOpen { id: 2, path: "/a".into(), headers: vec![] }, &other).await;
        assert!(matches!(got, Frame::WsClose { id: 2 }), "{got:?}");
    }
}
