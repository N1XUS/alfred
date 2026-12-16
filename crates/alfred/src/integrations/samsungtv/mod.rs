//! Samsung Tizen TV (HA `samsungtv`, local only).
//!
//! - Info / power: REST `http://<host>:8001/api/v2/` (model, `wifiMac`,
//!   `PowerState`), polled every 10 s; unreachable or `standby` = `off`.
//! - Remote control: WebSocket `wss://<host>:8002/api/v2/channels/samsung.remote.control?name=<b64 "Alfred">&token=…`
//!   (self-signed cert), fallback `ws://<host>:8001`. Pairing = the first
//!   connection: the TV shows a prompt, the token it returns is persisted
//!   (secret, never logged). Keys (`KEY_*`, click or hold), app list
//!   (`ed.installedApp.get`) and launch (`ed.apps.launch`, REST
//!   `POST /api/v2/applications/<id>` as a fallback).
//! - Volume: KEY_VOLUP / KEY_VOLDOWN / KEY_MUTE; absolute volume and mute
//!   state through UPnP RenderingControl (`http://<host>:9197/dmr`) when it answers.
//! - turn_on: Wake-on-LAN (MAC from REST); turn_off: KEY_POWER, only when the
//!   TV is known to be on (KEY_POWER toggles).

pub mod proto;
#[cfg(test)]
mod tests;

use super::tvcommon::{self, Backoff, Ws};
use super::webostv::{commands, device_for, register_domain_services};
use super::{Integration, Meta, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use proto::{Event, TvState};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message;

pub const DOMAIN: &str = "samsungtv";
const POLL: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Waiting for `ms.channel.connect` with a stored token (no prompt expected).
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const PAIRING_TIMEOUT: Duration = Duration::from_secs(60);
/// After a refused / unanswered connection, don't retry (= re-prompt) for this long.
const WS_RETRY_AFTER: Duration = Duration::from_secs(600);

pub struct SamsungTv;

/// Endpoints (overridable in tests).
#[derive(Clone)]
struct Endpoints {
    rest: String,
    upnp: String,
    /// Test only: fixed WebSocket URL.
    ws: Option<String>,
}

struct Conn {
    out: mpsc::UnboundedSender<String>,
    task: tokio::task::JoinHandle<()>,
}

struct Tv {
    hub: Arc<Hub>,
    entry_id: String,
    host: String,
    name: String,
    ep: Endpoints,
    token: Mutex<Option<String>>,
    mac: Mutex<Option<String>>,
    broadcast: Option<String>,
    state: Mutex<TvState>,
    conn: tokio::sync::Mutex<Option<Conn>>,
    ws_blocked_until: Mutex<Option<Instant>>,
    rendering_url: Mutex<Option<Option<String>>>,
    last_app: Mutex<Option<String>>,
    paused: AtomicBool,
    attempted: AtomicBool,
    wake: Notify,
    media_id: String,
    remote_id: String,
}

/// Connect + wait for `ms.channel.connect`. Returns the socket and the token
/// the TV handed out (if any). Errors never contain the URL.
async fn open_channel(url: &str, wait: Duration, on_prompt: impl FnOnce()) -> Result<(Ws, Option<String>)> {
    let mut ws = tvcommon::ws_connect(url, CONNECT_TIMEOUT).await?;
    // A prompt is on screen whenever the TV does not answer right away.
    let quick = tokio::time::timeout(Duration::from_millis(1500), ws.next()).await;
    let mut first = match quick {
        Ok(m) => Some(m),
        Err(_) => {
            on_prompt();
            None
        }
    };
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let m = match first.take() {
            Some(m) => m,
            None => match tokio::time::timeout_at(deadline, ws.next()).await {
                Ok(m) => m,
                Err(_) => bail!("pairing timed out: the prompt on the TV was not accepted"),
            },
        };
        let t = match m {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => bail!("TV closed the connection (prompt denied?)"),
            Some(Ok(Message::Text(t))) => t,
            Some(Ok(_)) => continue,
        };
        match proto::parse_event(&t) {
            Event::Connect { token } => return Ok((ws, token)),
            Event::Unauthorized => bail!("pairing rejected on the TV"),
            Event::Timeout => bail!("pairing timed out: the prompt on the TV was not accepted"),
            _ => {}
        }
    }
}

/// Try `wss:8002` (or `ws:8001` first when the TV has no token auth).
async fn open_any(
    host: &str,
    ep: &Endpoints,
    token: Option<&str>,
    token_auth: bool,
    wait: Duration,
    on_prompt: impl FnOnce() + Clone,
) -> Result<(Ws, Option<String>)> {
    if let Some(u) = &ep.ws {
        return open_channel(u, wait, on_prompt).await;
    }
    let order = if token_auth { [true, false] } else { [false, true] };
    let mut errs = vec![];
    for tls in order {
        match open_channel(&proto::ws_url(host, tls, token), wait, on_prompt.clone()).await {
            Ok(r) => return Ok(r),
            // A refusal / timeout is final: trying the other port would prompt again.
            Err(e) if e.to_string().contains("pairing") => return Err(e),
            Err(e) => errs.push(format!("{}: {e}", if tls { "wss" } else { "ws" })),
        }
    }
    bail!("{}", errs.join("; "))
}

async fn get_info(ep: &Endpoints) -> Result<proto::DeviceInfo> {
    let (status, body) = super::rest::request("GET", &format!("{}/api/v2/", ep.rest), &[], None, true, Some(HTTP_TIMEOUT)).await?;
    if status != 200 {
        bail!("HTTP {status}");
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| anyhow!("invalid JSON from the TV"))?;
    Ok(proto::parse_info(&v))
}

impl Tv {
    fn mac(&self) -> Option<String> {
        self.mac.lock().clone()
    }

    fn publish(&self) {
        if !self.attempted.load(Ordering::Relaxed) {
            return;
        }
        let st = self.state.lock().clone();
        let (s, a) = proto::media_attrs(&st, &self.name, self.mac().as_deref());
        self.hub.set_state(&self.media_id, &s, a, Context::new());
        let mut r = Attributes::new();
        r.insert("friendly_name".into(), json!(format!("{} Remote", self.name)));
        r.insert("layout".into(), json!("tv"));
        r.insert("platform".into(), json!(DOMAIN));
        r.insert("buttons".into(), json!(proto::KEYS));
        r.insert("supported_features".into(), json!(0));
        r.insert("media_player".into(), json!(self.media_id));
        self.hub.set_state(&self.remote_id, &s, r, Context::new());
    }

    /// Open (or reuse) the remote-control channel.
    async fn channel(self: &Arc<Self>) -> Result<mpsc::UnboundedSender<String>> {
        let mut g = self.conn.lock().await;
        if let Some(c) = g.as_ref().filter(|c| !c.out.is_closed()) {
            return Ok(c.out.clone());
        }
        let token = self.token.lock().clone();
        let token_auth = self.state.lock().info.token_auth || token.is_some();
        let host = self.host.clone();
        let (ws, new_token) = open_any(&self.host, &self.ep, token.as_deref(), token_auth, AUTH_TIMEOUT, move || {
            tracing::warn!("samsungtv {host}: the TV asks to allow Alfred again; accept the prompt on the TV");
        })
        .await?;
        if let Some(t) = new_token.filter(|t| Some(t) != token.as_ref()) {
            *self.token.lock() = Some(t.clone());
            let mut o = Map::new();
            o.insert("token".into(), json!(t));
            if let Err(e) = tvcommon::persist_options(&self.hub, &self.entry_id, o) {
                tracing::warn!("samsungtv {}: storing the new token: {e:#}", self.host);
            }
        }
        let (out, rx) = mpsc::unbounded_channel::<String>();
        let me = self.clone();
        let task = tokio::spawn(async move { me.io(ws, rx).await });
        let _ = out.send(proto::installed_apps_msg().to_string());
        *g = Some(Conn { out: out.clone(), task });
        self.state.lock().ws_connected = true;
        Ok(out)
    }

    async fn io(self: Arc<Self>, mut ws: Ws, mut rx: mpsc::UnboundedReceiver<String>) {
        loop {
            tokio::select! {
                m = rx.recv() => {
                    let Some(m) = m else { break };
                    if ws.send(Message::text(m)).await.is_err() { break; }
                }
                m = ws.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        if let Event::Apps(apps) = proto::parse_event(&t) {
                            if !apps.is_empty() {
                                self.state.lock().apps = apps;
                                self.publish();
                            }
                        }
                    }
                    Some(Ok(Message::Ping(d))) => { let _ = ws.send(Message::Pong(d)).await; }
                    Some(Ok(_)) => {}
                    _ => break,
                }
            }
        }
        self.state.lock().ws_connected = false;
        let _ = ws.close(None).await;
    }

    async fn send(self: &Arc<Self>, msg: Value) -> Result<()> {
        let out = self.channel().await?;
        out.send(msg.to_string()).map_err(|_| anyhow!("connection to {} closed", self.name))
    }

    async fn key(self: &Arc<Self>, key: &str) -> Result<()> {
        self.send(proto::key_msg(key, "Click")).await
    }

    async fn hold(self: &Arc<Self>, key: &str, secs: f64) -> Result<()> {
        self.send(proto::key_msg(key, "Press")).await?;
        tokio::time::sleep(Duration::from_secs_f64(secs.clamp(0.1, 10.0))).await;
        self.send(proto::key_msg(key, "Release")).await
    }

    async fn launch(self: &Arc<Self>, app: &proto::App) -> Result<()> {
        let via_ws = self.send(proto::launch_msg(&app.id, app.app_type)).await;
        if via_ws.is_err() {
            if !proto::safe_app_id(&app.id) {
                bail!("invalid app id");
            }
            let (st, _) =
                super::rest::request("POST", &format!("{}/api/v2/applications/{}", self.ep.rest, app.id), &[], None, true, Some(HTTP_TIMEOUT)).await?;
            if !(200..300).contains(&st) {
                bail!("launching {} failed: HTTP {st}", app.name);
            }
        }
        *self.last_app.lock() = Some(app.id.clone());
        Ok(())
    }

    fn require_on(&self) -> Result<()> {
        if !self.state.lock().is_on() {
            bail!("{} is off", self.name);
        }
        Ok(())
    }

    async fn turn_on(&self) -> Result<()> {
        if self.state.lock().is_on() {
            return Ok(());
        }
        let mac =
            self.mac().ok_or_else(|| anyhow!("no MAC address known for {}: set one in the integration options to turn it on with Wake-on-LAN", self.name))?;
        super::wake_on_lan::send_magic_packet(&mac, self.broadcast.as_deref(), None).await?;
        self.wake.notify_one();
        Ok(())
    }

    async fn turn_off(self: &Arc<Self>) -> Result<()> {
        // KEY_POWER toggles: only send it when the TV is known to be on.
        if !self.state.lock().is_on() {
            return Ok(());
        }
        self.key("KEY_POWER").await?;
        {
            let mut st = self.state.lock();
            st.info.power_state = Some("standby".into());
        }
        self.publish();
        Ok(())
    }

    // ---------- UPnP RenderingControl ----------

    async fn rendering_url(&self) -> Option<String> {
        if let Some(u) = self.rendering_url.lock().clone() {
            return u;
        }
        let url = async {
            let (st, body) = super::rest::request("GET", &format!("{}/dmr", self.ep.upnp), &[], None, true, Some(HTTP_TIMEOUT)).await.ok()?;
            (st == 200).then(|| proto::rendering_control_url(&body, &self.ep.upnp)).flatten()
        }
        .await;
        *self.rendering_url.lock() = Some(url.clone());
        url
    }

    async fn soap(&self, action: &str, args: &[(&str, String)]) -> Result<String> {
        let url = self.rendering_url().await.ok_or_else(|| anyhow!("{} has no UPnP volume control", self.name))?;
        let headers = vec![("Content-Type".to_owned(), "text/xml; charset=\"utf-8\"".to_owned()), ("SOAPAction".to_owned(), proto::soap_action_header(action))];
        let (st, body) = super::rest::request("POST", &url, &headers, Some(proto::soap_envelope(action, args)), true, Some(HTTP_TIMEOUT)).await?;
        if st != 200 {
            bail!("UPnP {action}: HTTP {st}");
        }
        Ok(body)
    }

    async fn poll_volume(&self) {
        if self.rendering_url().await.is_none() {
            return;
        }
        let ch = [("Channel", "Master".to_owned())];
        let vol = self.soap("GetVolume", &ch).await.ok().and_then(|b| proto::xml_text(&b, "CurrentVolume")?.parse::<f64>().ok());
        let mute = self.soap("GetMute", &ch).await.ok().and_then(|b| proto::xml_text(&b, "CurrentMute")).map(|m| m == "1" || m.eq_ignore_ascii_case("true"));
        let mut st = self.state.lock();
        if vol.is_some() {
            st.volume = vol;
        }
        if mute.is_some() {
            st.muted = mute;
        }
    }

    async fn poll_source(&self) {
        let Some(id) = self.last_app.lock().clone() else { return };
        if !proto::safe_app_id(&id) {
            return;
        }
        let visible = match super::rest::request("GET", &format!("{}/api/v2/applications/{id}", self.ep.rest), &[], None, true, Some(HTTP_TIMEOUT)).await {
            Ok((200, body)) => serde_json::from_str::<Value>(&body).map(|v| proto::app_visible(&v)).unwrap_or(false),
            _ => false,
        };
        let mut st = self.state.lock();
        st.source = if visible { st.find_app(&id).map(|a| a.name.clone()) } else { None };
    }

    async fn media(self: &Arc<Self>, service: &str, data: &Map<String, Value>) -> Result<Value> {
        let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
        match service {
            "turn_on" => self.turn_on().await?,
            "turn_off" => self.turn_off().await?,
            "volume_up" => self.key("KEY_VOLUP").await?,
            "volume_down" => self.key("KEY_VOLDOWN").await?,
            "volume_mute" => {
                let want = data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?;
                if self.rendering_url().await.is_some() {
                    self.soap("SetMute", &[("Channel", "Master".into()), ("DesiredMute", if want { "1" } else { "0" }.into())]).await?;
                    self.state.lock().muted = Some(want);
                } else {
                    let cur = self.state.lock().muted;
                    if cur != Some(want) {
                        self.key("KEY_MUTE").await?;
                        self.state.lock().muted = Some(want);
                    }
                }
                self.publish();
            }
            "volume_set" => {
                let v = data
                    .get("volume_level")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
                    .ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                let v = (v.clamp(0.0, 1.0) * 100.0).round();
                self.soap("SetVolume", &[("Channel", "Master".into()), ("DesiredVolume", format!("{v}"))]).await?;
                self.state.lock().volume = Some(v);
                self.publish();
            }
            "select_source" => {
                let src = s("source").ok_or_else(|| anyhow!("source is required"))?;
                if let Some(k) = proto::source_key(&src) {
                    self.key(k).await?;
                } else {
                    let app = self.state.lock().find_app(&src).cloned().ok_or_else(|| anyhow!("unknown source '{src}'"))?;
                    self.launch(&app).await?;
                }
            }
            "media_play" => {
                self.key("KEY_PLAY").await?;
                self.paused.store(false, Ordering::Relaxed);
            }
            "media_pause" => {
                self.key("KEY_PAUSE").await?;
                self.paused.store(true, Ordering::Relaxed);
            }
            "media_play_pause" => {
                let p = self.paused.load(Ordering::Relaxed);
                self.key(if p { "KEY_PLAY" } else { "KEY_PAUSE" }).await?;
                self.paused.store(!p, Ordering::Relaxed);
            }
            "media_stop" => self.key("KEY_STOP").await?,
            "media_next_track" => self.key("KEY_CHUP").await?,
            "media_previous_track" => self.key("KEY_CHDOWN").await?,
            "play_media" => {
                let id = s("media_content_id").ok_or_else(|| anyhow!("media_content_id is required"))?;
                match s("media_content_type").as_deref().unwrap_or("channel") {
                    "channel" => {
                        for k in proto::channel_keys(&id)? {
                            self.key(&k).await?;
                            tokio::time::sleep(Duration::from_millis(300)).await;
                        }
                    }
                    "app" => {
                        let app = self.state.lock().find_app(&id).cloned().unwrap_or(proto::App { id: id.clone(), name: id.clone(), app_type: None });
                        self.launch(&app).await?;
                    }
                    "send_key" => self.key(&proto::key_name(&id)?).await?,
                    t => bail!("media_content_type '{t}' not supported (channel, app, send_key)"),
                }
            }
            other => bail!("media_player.{other} is not supported by {}", self.name),
        }
        Ok(Value::Null)
    }

    async fn remote(self: &Arc<Self>, service: &str, data: &Map<String, Value>) -> Result<Value> {
        match service {
            "turn_on" => self.turn_on().await?,
            "turn_off" => self.turn_off().await?,
            "send_command" => {
                let keys: Vec<String> = commands(data)?.iter().map(|c| proto::key_name(c)).collect::<Result<_>>()?;
                if keys.iter().any(|k| k == "KEY_POWER") {
                    self.require_on()?;
                }
                let repeats = data.get("num_repeats").and_then(Value::as_f64).unwrap_or(1.0).clamp(1.0, 50.0) as usize;
                let delay = Duration::from_secs_f64(data.get("delay_secs").and_then(Value::as_f64).unwrap_or(0.4).clamp(0.0, 10.0));
                let hold = data.get("hold_secs").and_then(Value::as_f64).filter(|h| *h > 0.0);
                for i in 0..repeats {
                    for (j, k) in keys.iter().enumerate() {
                        if i + j > 0 && !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        match hold {
                            Some(h) => self.hold(k, h).await?,
                            None => self.key(k).await?,
                        }
                    }
                }
            }
            other => bail!("remote.{other} is not supported by {}", self.name),
        }
        Ok(Value::Null)
    }

    async fn domain_service(self: &Arc<Self>, service: &str, data: &Map<String, Value>) -> Result<Value> {
        match service {
            "send_key" => {
                let k = proto::key_name(data.get("key").and_then(Value::as_str).ok_or_else(|| anyhow!("key is required"))?)?;
                if k == "KEY_POWER" {
                    self.require_on()?;
                }
                self.key(&k).await?;
                Ok(Value::Null)
            }
            "launch_app" => {
                let q = data.get("app").and_then(Value::as_str).ok_or_else(|| anyhow!("app (id or name) is required"))?;
                let app = self.state.lock().find_app(q).cloned().unwrap_or(proto::App { id: q.to_owned(), name: q.to_owned(), app_type: None });
                self.launch(&app).await?;
                Ok(Value::Null)
            }
            other => bail!("samsungtv.{other} is not supported"),
        }
    }

    async fn run(self: Arc<Self>) {
        // Unloading the entry aborts this task: close the remote channel with it.
        let _guard = CloseOnDrop(self.clone());
        let mut backoff = Backoff::default();
        let mut logged_down = false;
        loop {
            let info = get_info(&self.ep).await;
            let mut delay = POLL;
            match info {
                Ok(i) => {
                    backoff.reset();
                    logged_down = false;
                    if self.mac.lock().is_none() {
                        if let Some(m) = i.mac.clone() {
                            *self.mac.lock() = Some(m.clone());
                            let mut o = Map::new();
                            o.insert("mac".into(), json!(m));
                            let _ = tvcommon::persist_options(&self.hub, &self.entry_id, o);
                        }
                    }
                    let on = i.is_on();
                    {
                        let mut st = self.state.lock();
                        st.reachable = true;
                        st.info = i;
                    }
                    if on {
                        let blocked = self.ws_blocked_until.lock().is_some_and(|t| Instant::now() < t);
                        if !blocked {
                            if let Err(e) = self.channel().await {
                                tracing::info!("samsungtv {}: remote channel: {e:#}", self.host);
                                *self.ws_blocked_until.lock() = Some(Instant::now() + WS_RETRY_AFTER);
                            }
                        }
                        self.poll_volume().await;
                        self.poll_source().await;
                    } else {
                        self.drop_conn().await;
                    }
                }
                Err(e) => {
                    if !logged_down {
                        tracing::info!("samsungtv {}: not reachable (off?): {e:#}", self.host);
                        logged_down = true;
                    } else {
                        tracing::debug!("samsungtv {}: {e:#}", self.host);
                    }
                    {
                        let mut st = self.state.lock();
                        st.reachable = false;
                        st.source = None;
                    }
                    self.drop_conn().await;
                    delay = backoff.next_delay().max(POLL).min(Duration::from_secs(30));
                }
            }
            self.attempted.store(true, Ordering::Relaxed);
            self.publish();
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = self.wake.notified() => { backoff.reset(); tokio::time::sleep(Duration::from_secs(3)).await; }
            }
        }
    }

    async fn drop_conn(&self) {
        if let Some(c) = self.conn.lock().await.take() {
            c.task.abort();
        }
        self.state.lock().ws_connected = false;
        *self.ws_blocked_until.lock() = None;
    }
}

struct CloseOnDrop(Arc<Tv>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if let Ok(mut g) = self.0.conn.try_lock() {
            if let Some(c) = g.take() {
                c.task.abort();
            }
        }
    }
}

struct Owner(Arc<Tv>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{DOMAIN}:{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "media_player" => self.0.media(&call.service, &call.data).await,
            "remote" => self.0.remote(&call.service, &call.data).await,
            DOMAIN => self.0.domain_service(&call.service, &call.data).await,
            d => bail!("{d}.{} not supported", call.service),
        }
    }
}

pub(crate) fn register_services(hub: &Arc<Hub>) {
    let target = json!({ "description": "Samsung TV media player or remote", "example": "media_player.samsung_tv", "required": true });
    register_domain_services(
        hub,
        DOMAIN,
        &[
            (
                "send_key",
                "Send key",
                "Send one KEY_* to a Samsung TV",
                json!({ "entity_id": target, "key": { "description": "Key", "example": "KEY_HOME", "required": true } }),
            ),
            (
                "launch_app",
                "Launch app",
                "Launch an app on a Samsung TV",
                json!({ "entity_id": target, "app": { "description": "App id or name", "example": "Netflix", "required": true } }),
            ),
        ],
    );
}

/// Pair: open the channel without a token; the TV prompts. Returns the token.
async fn pair(hub: &Arc<Hub>, host: &str, ep: &Endpoints, token_auth: bool) -> Result<Option<String>> {
    let h = host.to_owned();
    let hub2 = hub.clone();
    let (ws, token) = open_any(host, ep, None, token_auth, PAIRING_TIMEOUT, move || {
        tracing::info!("samsungtv {h}: pairing: accept the connection request on the TV (60 s)");
        hub2.notify_msg(
            crate::i18n::Msg::new("integrations.samsungtv.pairing.title"),
            crate::i18n::Msg::new("integrations.samsungtv.pairing.message").p("client", proto::CLIENT_NAME).p("host", h.clone()),
        );
    })
    .await?;
    drop(ws);
    Ok(token)
}

const META: Meta = Meta::new(
    DOMAIN,
    "Samsung Smart TV",
    "Samsung Tizen smart TVs (2016+) on the local network. After you press Add, allow Alfred on the TV within 60 seconds.",
);

#[async_trait]
impl Integration for SamsungTv {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::{MdnsMatcher, SsdpMatcher};
        let mut p: std::collections::BTreeMap<String, String> = [("host".to_owned(), "{host}".to_owned())].into_iter().collect();
        p.insert("device_uuid".into(), "{uuid}".into());
        let st = "urn:samsung.com:device:RemoteControlReceiver:1";
        let ssdp = vec![
            SsdpMatcher {
                st: Some(st.into()),
                manufacturer: Some("Samsung".into()),
                unique_id: Some("{uuid}".into()),
                title: Some("{friendly_name|model}".into()),
                prefill: p.clone(),
                ..Default::default()
            },
            SsdpMatcher { st: Some(st.into()), unique_id: Some("{uuid}".into()), title: Some("Samsung TV ({host})".into()), prefill: p, ..Default::default() },
        ];
        let mdns = ["Samsung", "Samsung Electronics"]
            .iter()
            .map(|m| MdnsMatcher {
                service_type: "_airplay._tcp".into(),
                txt: [("manufacturer".to_owned(), (*m).to_owned())].into_iter().collect(),
                unique_id: Some("{txt:deviceid|name}".into()),
                title: Some("{name}".into()),
                prefill: [("host".to_owned(), "{host}".to_owned())].into_iter().collect(),
                ..Default::default()
            })
            .collect();
        crate::discovery::Matchers { ssdp, mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.61"], "description": "The TV must be on. After Add, allow Alfred on the TV (60 s)." },
                "name": { "type": "string", "title": "Name (default: entry title)" },
                "mac": { "type": "string", "title": "Wake-on-LAN MAC", "description": "Read from the TV; set to override.", "examples": ["a8:23:fe:01:02:03"] },
                "broadcast_address": { "type": "string", "title": "Wake-on-LAN broadcast address", "default": "255.255.255.255" },
                "token": { "type": "string", "title": "Token", "format": "password", "description": "Filled in by pairing. Clear it (and Paired) to pair again." },
                "paired": { "type": "boolean", "title": "Paired", "description": "Set by pairing." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        #[allow(unused_mut)]
        let mut ep = Endpoints { rest: format!("http://{host}:{}", proto::REST_PORT), upnp: format!("http://{host}:{}", proto::UPNP_PORT), ws: None };
        #[cfg(test)]
        {
            if let Some(r) = ctx.opt_str("_test_rest") {
                ep.upnp = r.clone();
                ep.rest = r;
            }
            ep.ws = ctx.opt_str("_test_ws_url");
        }
        let mut mac = match ctx.opt_str("mac") {
            Some(m) => Some(tvcommon::norm_mac(&m).ok_or_else(|| anyhow!("invalid MAC address '{m}'"))?),
            None => None,
        };
        let mut token = ctx.opt_str("token");
        let paired = token.is_some() || ctx.opt_bool("paired") == Some(true);
        let info = get_info(&ep).await;
        if !paired {
            let i = info.as_ref().map_err(|e| anyhow!("cannot reach the Samsung TV at {host} ({e:#}). Turn the TV on and try again"))?;
            token = pair(&ctx.hub, &host, &ep, i.token_auth).await?;
            let mut o = Map::new();
            o.insert("paired".into(), json!(true));
            if let Some(t) = &token {
                o.insert("token".into(), json!(t));
            }
            if mac.is_none() {
                mac = i.mac.clone();
                if mac.is_none() {
                    mac = tvcommon::arp_mac(&host).await;
                }
                if let Some(m) = &mac {
                    o.insert("mac".into(), json!(m));
                }
            }
            tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o)?;
            tracing::info!("samsungtv {host}: paired");
        }
        register_services(&ctx.hub);
        let info = info.ok();
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let ident = mac.clone().or_else(|| info.as_ref().and_then(|i| i.uuid.clone())).or_else(|| ctx.opt_str("device_uuid")).unwrap_or_else(|| host.clone());
        let mut device = device_for(DOMAIN, &name, "Samsung Electronics", info.as_ref().and_then(|i| i.model.clone()), &ident);
        device.sw_version = info.as_ref().and_then(|i| i.firmware.clone());
        let media_id = ctx.add_entity("media_player", "media_player", &name, Some(device.clone()), None, None);
        let remote_id = ctx.add_entity("remote", "remote", &format!("{name} Remote"), Some(device), None, None);
        let tv = Arc::new(Tv {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            host,
            name,
            ep,
            token: Mutex::new(token),
            mac: Mutex::new(mac),
            broadcast: ctx.opt_str("broadcast_address"),
            state: Mutex::new(TvState { info: info.unwrap_or_default(), ..Default::default() }),
            conn: tokio::sync::Mutex::new(None),
            ws_blocked_until: Mutex::new(None),
            rendering_url: Mutex::new(None),
            last_app: Mutex::new(None),
            paused: AtomicBool::new(false),
            attempted: AtomicBool::new(false),
            wake: Notify::new(),
            media_id: media_id.clone(),
            remote_id: remote_id.clone(),
        });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(tv.clone()));
        for id in [&media_id, &remote_id] {
            ctx.hub.services.set_owner(id, owner.clone());
            if ctx.hub.states.get(id).is_none() {
                let mut a = Attributes::new();
                a.insert("friendly_name".into(), json!(if *id == media_id { tv.name.clone() } else { format!("{} Remote", tv.name) }));
                ctx.hub.set_state(id, STATE_UNKNOWN, a, Context::new());
            }
        }
        ctx.spawn(tv.run());
        Ok(())
    }
}
