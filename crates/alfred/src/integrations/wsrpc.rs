//! Small JSON-over-WebSocket RPC client shared by `zwave_js` and `matter`.
//!
//! Both servers speak "command with an id → result with the same id" plus
//! unsolicited events, and both greet the client with one info message right
//! after the handshake. The protocol differences (field names, error shape)
//! live in a [`Protocol`]; this module only does the plumbing: one reader /
//! writer task, pending requests keyed by id, an event channel, and keepalive
//! pings so a dead TCP connection is noticed.

use anyhow::{anyhow, bail, Result};
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Z-Wave state dumps of large networks are several MB.
const MAX_MESSAGE: usize = 32 << 20;
const PING_EVERY: Duration = Duration::from_secs(30);
/// No frame at all (not even a pong) for this long: the connection is dead.
const IDLE_LIMIT: Duration = Duration::from_secs(95);

/// One decoded incoming message.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Result { id: String, result: std::result::Result<Value, String> },
    Event(Value),
    Other(Value),
}

/// Protocol framing (pure functions, unit-tested per integration).
pub trait Protocol: Send + Sync + 'static {
    fn request(&self, id: &str, command: &str, args: Map<String, Value>) -> Value;
    fn classify(&self, msg: Value) -> Incoming;
}

/// Connect within `timeout` and read the server's greeting message.
pub async fn connect(url: &str, timeout: Duration) -> Result<(Ws, Value)> {
    let u = url::Url::parse(url).map_err(|_| anyhow!("invalid server URL"))?;
    if !matches!(u.scheme(), "ws" | "wss") {
        bail!("server URL must start with ws:// or wss://");
    }
    let cfg = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    let fut = tokio_tungstenite::connect_async_with_config(url, Some(cfg), false);
    let mut ws = match tokio::time::timeout(timeout, fut).await {
        Err(_) => bail!("connection timed out"),
        Ok(Err(e)) => bail!("{}", error_kind(&e)),
        Ok(Ok((ws, _))) => ws,
    };
    let first = tokio::time::timeout(timeout, async {
        while let Some(m) = ws.next().await {
            match m.map_err(|e| anyhow!("{}", error_kind(&e)))? {
                Message::Text(t) => return serde_json::from_str::<Value>(&t).map_err(|e| anyhow!("bad greeting: {e}")),
                Message::Close(_) => bail!("server closed the connection"),
                _ => continue,
            }
        }
        bail!("server closed the connection")
    })
    .await
    .map_err(|_| anyhow!("no greeting from the server"))??;
    Ok((ws, first))
}

fn error_kind(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error as E;
    match e {
        E::Io(io) => format!("io: {}", io.kind()),
        E::Tls(_) => "tls handshake failed".into(),
        E::Http(r) => format!("HTTP {}", r.status()),
        E::Url(_) => "invalid url".into(),
        E::ConnectionClosed | E::AlreadyClosed => "connection closed".into(),
        other => format!("{other}").chars().take(120).collect(),
    }
}

type Pending = Mutex<HashMap<String, oneshot::Sender<std::result::Result<Value, String>>>>;

pub struct Client {
    proto: Arc<dyn Protocol>,
    out: mpsc::UnboundedSender<Message>,
    pending: Arc<Pending>,
    next: AtomicU64,
    closed: Arc<AtomicBool>,
}

impl Client {
    /// Start the IO task. Events arrive on the returned channel, which closes
    /// when the connection ends. Aborting the handle closes the connection.
    pub fn start(ws: Ws, proto: Arc<dyn Protocol>) -> (Arc<Client>, mpsc::UnboundedReceiver<Value>, JoinHandle<()>) {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Value>();
        let pending: Arc<Pending> = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let c = Arc::new(Client { proto: proto.clone(), out: out_tx, pending: pending.clone(), next: AtomicU64::new(1), closed: closed.clone() });
        let io = tokio::spawn(async move {
            let (mut sink, mut stream) = ws.split();
            let mut ping = tokio::time::interval(PING_EVERY);
            ping.tick().await;
            let mut last_rx = tokio::time::Instant::now();
            loop {
                tokio::select! {
                    m = out_rx.recv() => {
                        let Some(m) = m else { break };
                        if sink.send(m).await.is_err() { break; }
                    }
                    _ = ping.tick() => {
                        if last_rx.elapsed() > IDLE_LIMIT { break; }
                        if sink.send(Message::Ping(Vec::new().into())).await.is_err() { break; }
                    }
                    m = stream.next() => {
                        let Some(Ok(m)) = m else { break };
                        last_rx = tokio::time::Instant::now();
                        let text = match m {
                            Message::Text(t) => t.to_string(),
                            Message::Close(_) => break,
                            _ => continue,
                        };
                        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                        match proto.classify(v) {
                            Incoming::Result { id, result } => {
                                if let Some(tx) = pending.lock().remove(&id) {
                                    let _ = tx.send(result);
                                }
                            }
                            Incoming::Event(e) => { let _ = ev_tx.send(e); }
                            Incoming::Other(_) => {}
                        }
                    }
                }
            }
            closed.store(true, Ordering::Relaxed);
            let _ = sink.close().await;
            pending.lock().clear();
        });
        (c, ev_rx, io)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Send a command and wait for its result.
    pub async fn call(&self, command: &str, args: Map<String, Value>, timeout: Duration) -> Result<Value> {
        if self.is_closed() {
            bail!("not connected to the server");
        }
        let id = format!("alfred.{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id.clone(), tx);
        let msg = self.proto.request(&id, command, args);
        if self.out.send(Message::text(msg.to_string())).is_err() {
            self.pending.lock().remove(&id);
            bail!("not connected to the server");
        }
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => {
                self.pending.lock().remove(&id);
                bail!("{command}: no answer within {}s", timeout.as_secs())
            }
            Ok(Err(_)) => bail!("{command}: connection lost"),
            Ok(Ok(Err(e))) => bail!("{command}: {e}"),
            Ok(Ok(Ok(v))) => Ok(v),
        }
    }
}

/// `{"k": v, ...}` from pairs (args builder).
pub fn args<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

/// Exponential backoff with the shared TV policy (2 s doubling to 30 s), but
/// slower when the server keeps being down (60 s), so a stopped server does
/// not cost the Pi anything noticeable.
#[derive(Debug, Default)]
pub struct Backoff(u32);

impl Backoff {
    pub fn next_delay(&mut self) -> Duration {
        let s = match self.0 {
            n if n < 5 => (2u64 << n).min(30),
            n if n < 20 => 30,
            _ => 60,
        };
        self.0 = self.0.saturating_add(1);
        Duration::from_secs(s)
    }
    pub fn reset(&mut self) {
        self.0 = 0;
    }
}

/// Validate a server URL option (`ws://host:port/path`).
pub fn check_url(raw: &str, default_port: u16, default_path: &str) -> Result<String> {
    let mut s = raw.trim().to_owned();
    if s.is_empty() {
        bail!("url is required");
    }
    if !s.contains("://") {
        s = format!("ws://{s}");
    }
    let mut u = url::Url::parse(&s).map_err(|e| anyhow!("invalid url: {e}"))?;
    match u.scheme() {
        "ws" | "wss" => {}
        "http" => u.set_scheme("ws").map_err(|_| anyhow!("invalid url"))?,
        "https" => u.set_scheme("wss").map_err(|_| anyhow!("invalid url"))?,
        _ => bail!("url must start with ws://"),
    }
    if u.host_str().unwrap_or_default().is_empty() {
        bail!("url needs a host");
    }
    if !u.username().is_empty() || u.password().is_some() {
        bail!("url must not contain credentials");
    }
    if u.port().is_none() {
        u.set_port(Some(default_port)).map_err(|_| anyhow!("invalid url"))?;
    }
    if (u.path().is_empty() || u.path() == "/") && !default_path.is_empty() {
        u.set_path(default_path);
    }
    Ok(u.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(check_url("192.168.1.5", 3000, "").unwrap(), "ws://192.168.1.5:3000/");
        assert_eq!(check_url("ws://pi.local:3000", 3000, "").unwrap(), "ws://pi.local:3000/");
        assert_eq!(check_url("10.0.0.2", 5580, "/ws").unwrap(), "ws://10.0.0.2:5580/ws");
        assert_eq!(check_url("ws://10.0.0.2:5581/ws", 5580, "/ws").unwrap(), "ws://10.0.0.2:5581/ws");
        assert_eq!(check_url("http://h:1/", 5580, "/ws").unwrap(), "ws://h:1/ws");
        assert!(check_url("ftp://x", 1, "").is_err());
        assert!(check_url("ws://u:p@x", 1, "").is_err());
        assert!(check_url("", 1, "").is_err());
    }

    #[test]
    fn backoff_slows_down() {
        let mut b = Backoff::default();
        let v: Vec<u64> = (0..25).map(|_| b.next_delay().as_secs()).collect();
        assert_eq!(&v[..6], &[2, 4, 8, 16, 30, 30]);
        assert_eq!(v[24], 60);
        b.reset();
        assert_eq!(b.next_delay().as_secs(), 2);
    }
}
