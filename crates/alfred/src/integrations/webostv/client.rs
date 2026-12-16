//! One SSAP connection: registration handshake, request/response correlation
//! and subscription updates. The socket is owned by a single I/O task; callers
//! talk to it through channels.

use super::ssap::{self, Incoming};
use crate::integrations::tvcommon::{ws_connect, Ws};
use anyhow::{anyhow, bail, Result};
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the user has to accept the pairing prompt on the TV.
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(60);

/// Connect: `wss://host:3001` first (newer firmware requires it), then `ws://host:3000`.
/// Returns the socket and whether it is TLS.
pub async fn connect(host: &str, test_url: Option<&str>) -> Result<(Ws, bool)> {
    if let Some(u) = test_url {
        return Ok((ws_connect(u, CONNECT_TIMEOUT).await?, u.starts_with("wss://")));
    }
    match ws_connect(&format!("wss://{host}:{}", ssap::WSS_PORT), CONNECT_TIMEOUT).await {
        Ok(ws) => Ok((ws, true)),
        Err(e1) => match ws_connect(&format!("ws://{host}:{}", ssap::WS_PORT), CONNECT_TIMEOUT).await {
            Ok(ws) => Ok((ws, false)),
            Err(e2) => Err(anyhow!("wss: {e1}; ws: {e2}")),
        },
    }
}

/// Register on an open socket. Without a valid key the TV shows a prompt;
/// `on_prompt` is called once when it does. Waits up to `prompt_timeout`.
/// Returns the client key to store (unchanged or new).
pub async fn register(ws: &mut Ws, key: Option<&str>, prompt_timeout: Duration, mut on_prompt: impl FnMut()) -> Result<String> {
    ws.send(Message::text(ssap::register_msg(key).to_string())).await.map_err(|e| anyhow!("send: {e}"))?;
    let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
    let mut deadline_prompt: Option<tokio::time::Instant> = None;
    loop {
        let until = deadline_prompt.unwrap_or(deadline);
        let msg = match tokio::time::timeout_at(until, ws.next()).await {
            Err(_) => {
                bail!(if deadline_prompt.is_some() { "pairing timed out: the prompt on the TV was not accepted" } else { "TV did not answer the registration" })
            }
            Ok(None) => bail!("TV closed the connection during registration"),
            Ok(Some(Err(e))) => bail!("registration: {e}"),
            Ok(Some(Ok(m))) => m,
        };
        let Message::Text(t) = msg else { continue };
        match ssap::parse_incoming(&t) {
            Some(Incoming::Registered { key: new }) => {
                let k = new.or_else(|| key.map(str::to_owned)).ok_or_else(|| anyhow!("TV registered without a client key"))?;
                return Ok(k);
            }
            Some(Incoming::Response { payload, .. }) if payload["pairingType"].as_str() == Some("PROMPT") => {
                if deadline_prompt.is_none() {
                    deadline_prompt = Some(tokio::time::Instant::now() + prompt_timeout);
                    on_prompt();
                }
            }
            Some(Incoming::Error { error, .. }) => {
                let e = error.to_lowercase();
                if e.contains("denied") || e.contains("cancel") || e.contains("reject") {
                    bail!("pairing rejected on the TV ({error})");
                }
                bail!("registration failed: {error}");
            }
            _ => {}
        }
    }
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value>>>>>;

/// A registered connection. Subscription updates (`sub:*` ids) arrive on the
/// receiver returned by [`Client::start`].
pub struct Client {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next: AtomicU64,
    pub tls: bool,
}

impl Client {
    pub fn start(mut ws: Ws, tls: bool) -> (Arc<Client>, mpsc::UnboundedReceiver<(String, Value)>, tokio::task::JoinHandle<()>) {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let p2 = pending.clone();
        let io = tokio::spawn(async move {
            loop {
                tokio::select! {
                    m = out_rx.recv() => {
                        let Some(m) = m else { break };
                        if ws.send(Message::text(m)).await.is_err() { break; }
                    }
                    m = ws.next() => {
                        let t = match m {
                            Some(Ok(Message::Text(t))) => t,
                            Some(Ok(Message::Ping(d))) => { let _ = ws.send(Message::Pong(d)).await; continue; }
                            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                            Some(Ok(_)) => continue,
                        };
                        match ssap::parse_incoming(&t) {
                            Some(Incoming::Response { id, payload }) => {
                                if id.starts_with("sub:") {
                                    let _ = ev_tx.send((id, payload));
                                } else if let Some(tx) = p2.lock().remove(&id) {
                                    let r = match ssap::payload_error(&payload) { Some(e) => Err(anyhow!("{e}")), None => Ok(payload) };
                                    let _ = tx.send(r);
                                }
                            }
                            Some(Incoming::Error { id, error, .. }) => {
                                if let Some(tx) = p2.lock().remove(&id) {
                                    let _ = tx.send(Err(anyhow!("{error}")));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            // Fail whatever is still waiting: no answer can arrive any more.
            for (_, tx) in p2.lock().drain() {
                let _ = tx.send(Err(anyhow!("connection closed")));
            }
            let _ = ws.close(None).await;
        });
        (Arc::new(Client { out: out_tx, pending, next: AtomicU64::new(1), tls }), ev_rx, io)
    }

    pub fn is_closed(&self) -> bool {
        self.out.is_closed()
    }

    /// Request and wait for the response payload.
    pub async fn request(&self, uri: &str, payload: Option<&Value>) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed).to_string();
        let msg = ssap::request_msg("request", &id, uri, payload)?;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id.clone(), tx);
        if self.out.send(msg.to_string()).is_err() {
            self.pending.lock().remove(&id);
            bail!("not connected");
        }
        match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => bail!("connection closed"),
            Err(_) => {
                self.pending.lock().remove(&id);
                bail!("TV did not answer {uri}")
            }
        }
    }

    /// Subscribe; updates arrive as `(sub_id, payload)` events.
    pub fn subscribe(&self, sub_id: &str, uri: &str, payload: Option<&Value>) -> Result<()> {
        let msg = ssap::request_msg("subscribe", sub_id, uri, payload)?;
        self.out.send(msg.to_string()).map_err(|_| anyhow!("not connected"))
    }

    pub fn unsubscribe(&self, sub_id: &str, uri: &str) -> Result<()> {
        let msg = ssap::request_msg("unsubscribe", sub_id, uri, None)?;
        self.out.send(msg.to_string()).map_err(|_| anyhow!("not connected"))
    }
}

/// Pointer input socket URL from `getPointerInputSocket`, upgraded to TLS
/// (port 3001) when the main connection is TLS.
pub fn pointer_url(payload: &Value, tls: bool) -> Result<String> {
    let p = payload["socketPath"].as_str().ok_or_else(|| anyhow!("TV returned no pointer socket"))?;
    if !(p.starts_with("ws://") || p.starts_with("wss://")) {
        bail!("unexpected pointer socket url");
    }
    Ok(if tls && p.starts_with("ws://") {
        p.replacen("ws://", "wss://", 1).replacen(&format!(":{}/", ssap::WS_PORT), &format!(":{}/", ssap::WSS_PORT), 1)
    } else {
        p.to_owned()
    })
}
