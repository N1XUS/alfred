//! Google Cast (HA `cast`): CASTV2 over TLS (port 8009, self-signed).
//!
//! - Namespaces: connection (virtual connections to `receiver-0` and the
//!   running app's transport), heartbeat (PING / PONG every 5 s, 30 s idle =
//!   dead), receiver (status, volume, launch / stop apps), media (status,
//!   LOAD / PLAY / PAUSE / STOP / SEEK / QUEUE_UPDATE), multizone (cast group
//!   members).
//! - `media_player`: off (idle screen) / on (app without media) / idle /
//!   playing / paused / unavailable (unreachable); volume set / mute, app
//!   launch (`play_media` with `media_content_type: app`) / quit
//!   (`turn_off`), `play_media` of URLs and `media-source://` ids through the
//!   Default Media Receiver (so `tts.speak` works), metadata + artwork.
//! - Cast groups are cast devices on their own port (mDNS `md` = "Google
//!   Cast Group"); members come from the multizone namespace.
//! - Discovery: mDNS `_googlecast._tcp`.

pub mod proto;
#[cfg(test)]
mod tests;

use super::tvcommon::{self, Backoff};
use super::{Integration, Meta, SetupCtx};
use crate::core::features::media_player as mf;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use proto::*;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, Notify as TokioNotify};

pub const DOMAIN: &str = "cast";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

/// One TLS connection: writer queue + pending requests by requestId.
pub struct Conn {
    tx: mpsc::UnboundedSender<CastMessage>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

impl Conn {
    fn send(&self, dst: &str, ns: &str, payload: &Value) -> Result<()> {
        if self.closed.load(Ordering::Relaxed) {
            bail!("connection closed");
        }
        self.tx.send(CastMessage::json(SENDER, dst, ns, payload)).map_err(|_| anyhow!("connection closed"))
    }
    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
    /// Send with a fresh requestId and wait for the reply carrying it.
    async fn request(&self, dst: &str, ns: &str, mut payload: Value) -> Result<Value> {
        let id = match payload.get("requestId").and_then(Value::as_u64) {
            Some(i) => i,
            None => {
                let i = self.id();
                payload["requestId"] = json!(i);
                i
            }
        };
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);
        if let Err(e) = self.send(dst, ns, &payload) {
            self.pending.lock().remove(&id);
            return Err(e);
        }
        let r = tokio::time::timeout(REQUEST_TIMEOUT, rx).await;
        self.pending.lock().remove(&id);
        let v = r.map_err(|_| anyhow!("no answer from the cast device"))?.map_err(|_| anyhow!("connection closed"))?;
        match v["type"].as_str().unwrap_or("") {
            t @ ("LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST" | "LAUNCH_ERROR" | "INVALID_PLAYER_STATE") => {
                bail!("{t}{}", v["reason"].as_str().map(|r| format!(": {r}")).unwrap_or_default())
            }
            _ => Ok(v),
        }
    }
    /// Route a reply to its waiter. Returns true when someone waited.
    fn resolve(&self, p: &Value) -> bool {
        let Some(id) = p["requestId"].as_u64().filter(|i| *i > 0) else { return false };
        match self.pending.lock().remove(&id) {
            Some(tx) => tx.send(p.clone()).is_ok(),
            None => false,
        }
    }
}

/// TLS connect + reader / writer tasks. Incoming messages go to `events`.
async fn connect(host: &str, port: u16) -> Result<(Arc<Conn>, mpsc::UnboundedReceiver<CastMessage>, Vec<tokio::task::JoinHandle<()>>)> {
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("connection timed out"))?
        .map_err(|e| anyhow!("io: {}", e.kind()))?;
    let _ = tcp.set_nodelay(true);
    let cfg = tvcommon::insecure_tls()?;
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| anyhow!("invalid host"))?;
    let tls = tokio::time::timeout(CONNECT_TIMEOUT, tokio_rustls::TlsConnector::from(cfg).connect(name, tcp))
        .await
        .map_err(|_| anyhow!("tls handshake timed out"))?
        .map_err(|_| anyhow!("tls handshake failed"))?;
    let (mut rd, mut wr) = tokio::io::split(tls);
    let (tx, mut wrx) = mpsc::unbounded_channel::<CastMessage>();
    let (etx, erx) = mpsc::unbounded_channel();
    let conn = Arc::new(Conn { tx, pending: Mutex::new(HashMap::new()), next_id: AtomicU64::new(1), closed: AtomicBool::new(false) });
    let c2 = conn.clone();
    let writer = tokio::spawn(async move {
        while let Some(m) = wrx.recv().await {
            if wr.write_all(&encode(&m)).await.is_err() {
                break;
            }
        }
        c2.closed.store(true, Ordering::Relaxed);
    });
    let c3 = conn.clone();
    let reader = tokio::spawn(async move {
        while let Ok(m) = read_frame(&mut rd).await {
            if m.namespace == NS_HEARTBEAT {
                if m.payload()["type"] == "PING" {
                    let _ = c3.send(&m.source_id, NS_HEARTBEAT, &json!({"type": "PONG"}));
                }
            } else {
                c3.resolve(&m.payload());
            }
            if etx.send(m).is_err() {
                break;
            }
        }
        c3.closed.store(true, Ordering::Relaxed);
        c3.pending.lock().clear();
    });
    Ok((conn, erx, vec![writer, reader]))
}

struct Player {
    hub: Arc<Hub>,
    entry_id: String,
    host: String,
    port: u16,
    name: String,
    model: Option<String>,
    is_group: bool,
    conn: Mutex<Option<Arc<Conn>>>,
    receiver: Mutex<Receiver>,
    media: Mutex<Media>,
    media_at: Mutex<Option<chrono::DateTime<chrono::Utc>>>,
    /// Transport we hold a virtual connection to.
    transport: Mutex<Option<String>>,
    members: Mutex<Vec<String>>,
    entity_id: String,
    wake: TokioNotify,
}

fn features() -> u64 {
    mf::PAUSE
        | mf::SEEK
        | mf::VOLUME_SET
        | mf::VOLUME_MUTE
        | mf::VOLUME_STEP
        | mf::PREVIOUS_TRACK
        | mf::NEXT_TRACK
        | mf::TURN_ON
        | mf::TURN_OFF
        | mf::PLAY_MEDIA
        | mf::STOP
        | mf::PLAY
}

impl Player {
    fn conn(&self) -> Result<Arc<Conn>> {
        self.conn.lock().clone().filter(|c| !c.closed.load(Ordering::Relaxed)).ok_or_else(|| anyhow!("{} is not connected", self.name))
    }

    /// (state, attributes).
    fn attributes(&self) -> (String, Attributes) {
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("supported_features".into(), json!(features()));
        a.insert(
            "cast_type".into(),
            json!(if self.is_group {
                "group"
            } else if self.model.as_deref().is_some_and(|m| m.contains("Home") || m.contains("Nest") || m.contains("Audio")) {
                "audio"
            } else {
                "cast"
            }),
        );
        if let Some(m) = &self.model {
            a.insert("model".into(), json!(m));
        }
        let members = self.members.lock().clone();
        if !members.is_empty() {
            a.insert("cast_group_members".into(), json!(members));
        }
        let connected = self.conn().is_ok();
        a.insert("playing".into(), json!(false));
        if !connected {
            return (STATE_UNAVAILABLE.into(), a);
        }
        let r = self.receiver.lock().clone();
        if let Some(v) = r.volume {
            a.insert("volume_level".into(), json!(v));
        }
        if let Some(m) = r.muted {
            a.insert("is_volume_muted".into(), json!(m));
        }
        let app = r.app.filter(|x| !x.idle_screen);
        let Some(app) = app else { return ("off".into(), a) };
        a.insert("app_id".into(), json!(app.app_id));
        a.insert("app_name".into(), json!(app.display_name));
        let has_media = self.transport.lock().is_some();
        let m = self.media.lock().clone();
        if !has_media || m.session_id.is_none() {
            return ("on".into(), a);
        }
        let state = match m.player_state.as_str() {
            "PLAYING" | "BUFFERING" => "playing",
            "PAUSED" => "paused",
            _ => "idle",
        };
        a.insert("playing".into(), json!(state == "playing"));
        if state != "idle" {
            let mut put = |k: &str, v: Option<Value>| {
                if let Some(v) = v {
                    a.insert(k.into(), v);
                }
            };
            put("media_title", m.title.clone().map(Value::from));
            put("media_artist", m.artist.clone().map(Value::from));
            put("media_album_name", m.album.clone().map(Value::from));
            put("media_series_title", m.series_title.clone().map(Value::from));
            put("media_season", m.season.map(Value::from));
            put("media_episode", m.episode.map(Value::from));
            put("media_content_id", m.content_id.clone().map(Value::from));
            put("media_duration", m.duration.map(Value::from));
            put("entity_picture", m.image.clone().map(Value::from));
            let ct = match m.metadata_type {
                1 => "movie",
                2 => "tvshow",
                3 => "music",
                4 => "image",
                _ if m.content_type.as_deref().is_some_and(|c| c.starts_with("audio/")) => "music",
                _ => "video",
            };
            a.insert("media_content_type".into(), json!(ct));
            if let (Some(p), Some(at)) = (m.current_time, *self.media_at.lock()) {
                a.insert("media_position".into(), json!(p));
                a.insert("media_position_updated_at".into(), json!(at.to_rfc3339()));
            }
        }
        (state.into(), a)
    }

    fn publish(&self) {
        let (s, a) = self.attributes();
        self.hub.set_state(&self.entity_id, &s, a, Context::new());
    }

    fn on_receiver(&self, c: &Conn, p: &Value) {
        let r = parse_receiver(p);
        let app = r.app.clone().filter(|a| !a.idle_screen && a.namespaces.iter().any(|n| n == NS_MEDIA) && !a.transport_id.is_empty());
        *self.receiver.lock() = r;
        let want = app.map(|a| a.transport_id);
        let mut cur = self.transport.lock();
        if *cur != want {
            if let Some(t) = &want {
                let _ = c.send(t, NS_CONNECTION, &json!({"type": "CONNECT", "userAgent": "Alfred"}));
                let _ = c.send(t, NS_MEDIA, &json!({"type": "GET_STATUS", "requestId": c.id()}));
            }
            *self.media.lock() = Media::default();
            *cur = want;
        }
    }

    fn on_media(&self, p: &Value) {
        let prev = self.media.lock().clone();
        if let Some(m) = apply_media_status(&prev, p) {
            if m.current_time != prev.current_time || m.player_state != prev.player_state {
                *self.media_at.lock() = Some(chrono::Utc::now());
            }
            *self.media.lock() = m;
        }
    }

    async fn session(self: &Arc<Self>) -> Result<()> {
        let (c, mut events, tasks) = connect(&self.host, self.port).await?;
        let _abort = AbortAll(tasks);
        c.send(RECEIVER, NS_CONNECTION, &json!({"type": "CONNECT", "userAgent": "Alfred"}))?;
        *self.conn.lock() = Some(c.clone());
        let st = c.request(RECEIVER, NS_RECEIVER, json!({"type": "GET_STATUS"})).await?;
        self.on_receiver(&c, &st);
        if self.is_group {
            let _ = c.send(RECEIVER, NS_MULTIZONE, &json!({"type": "GET_STATUS", "requestId": c.id()}));
        }
        self.publish();
        let mut ping = tokio::time::interval(Duration::from_secs(5));
        let mut last_rx = Instant::now();
        loop {
            tokio::select! {
                m = events.recv() => {
                    let Some(m) = m else { bail!("connection closed") };
                    last_rx = Instant::now();
                    let p = m.payload();
                    match (m.namespace.as_str(), p["type"].as_str().unwrap_or("")) {
                        (NS_RECEIVER, "RECEIVER_STATUS") => self.on_receiver(&c, &p),
                        (NS_MEDIA, "MEDIA_STATUS") => self.on_media(&p),
                        (NS_MULTIZONE, "MULTIZONE_STATUS") => *self.members.lock() = parse_multizone(&p),
                        (NS_CONNECTION, "CLOSE") if m.source_id == RECEIVER => bail!("device closed the connection"),
                        (NS_CONNECTION, "CLOSE") => { *self.transport.lock() = None; *self.media.lock() = Media::default(); }
                        _ => continue,
                    }
                    self.publish();
                }
                _ = ping.tick() => {
                    if last_rx.elapsed() > Duration::from_secs(30) { bail!("heartbeat lost"); }
                    c.send(RECEIVER, NS_HEARTBEAT, &json!({"type": "PING"}))?;
                }
                _ = self.wake.notified() => {}
            }
        }
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = Backoff::default();
        let mut logged = false;
        loop {
            let res = self.session().await;
            let was = self.conn.lock().take().is_some();
            *self.transport.lock() = None;
            *self.media.lock() = Media::default();
            self.publish();
            if was {
                backoff.reset();
                logged = false;
            }
            if let Err(e) = res {
                if !logged {
                    tracing::info!("cast {}: not reachable: {e:#}", self.name);
                    logged = true;
                } else {
                    tracing::debug!("cast {}: {e:#}", self.name);
                }
            }
            tokio::time::sleep(backoff.next_delay()).await;
        }
    }

    // ------------------------------------------------------------ commands

    fn media_target(&self) -> Result<(String, i64)> {
        let t = self.transport.lock().clone().ok_or_else(|| anyhow!("nothing is playing on {}", self.name))?;
        let s = self.media.lock().session_id.ok_or_else(|| anyhow!("nothing is playing on {}", self.name))?;
        Ok((t, s))
    }

    async fn media_cmd(&self, mut p: Value) -> Result<()> {
        let c = self.conn()?;
        let (t, s) = self.media_target()?;
        p["mediaSessionId"] = json!(s);
        let r = c.request(&t, NS_MEDIA, p).await?;
        self.on_media(&r);
        self.publish();
        Ok(())
    }

    async fn launch(&self, app_id: &str) -> Result<proto::App> {
        let c = self.conn()?;
        let cur = self.receiver.lock().app.clone();
        if let Some(a) = cur.filter(|a| a.app_id == app_id && !a.transport_id.is_empty()) {
            return Ok(a);
        }
        let r = c.request(RECEIVER, NS_RECEIVER, json!({"type": "LAUNCH", "appId": app_id})).await?;
        self.on_receiver(&c, &r);
        if let Some(a) = parse_receiver(&r).app.filter(|a| a.app_id == app_id) {
            return Ok(a);
        }
        // Some devices answer before the app is up: wait for the status.
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Some(a) = self.receiver.lock().app.clone().filter(|a| a.app_id == app_id && !a.transport_id.is_empty()) {
                return Ok(a);
            }
        }
        bail!("app {app_id} did not start")
    }

    async fn volume(&self, v: Value) -> Result<()> {
        let c = self.conn()?;
        let r = c.request(RECEIVER, NS_RECEIVER, json!({"type": "SET_VOLUME", "volume": v})).await?;
        self.on_receiver(&c, &r);
        self.publish();
        Ok(())
    }

    async fn play_media(&self, data: &Map<String, Value>) -> Result<()> {
        let id = data.get("media_content_id").and_then(Value::as_str).ok_or_else(|| anyhow!("media_content_id is required"))?.trim().to_owned();
        let ctype = data.get("media_content_type").and_then(Value::as_str).unwrap_or("music");
        if ctype == "app" {
            self.launch(&id).await?;
            return Ok(());
        }
        let host: Option<std::net::IpAddr> = self.host.parse().ok();
        let res = super::media_source::resolve(&self.hub, &id, host).await?;
        let mime = super::media_source::mime_for(&res, ctype);
        let title = data.get("extra").and_then(|e| e.get("title")).and_then(Value::as_str).map(str::to_owned).or(res.title.clone());
        let app = self.launch(DEFAULT_MEDIA_RECEIVER).await?;
        let c = self.conn()?;
        if self.transport.lock().as_deref() != Some(app.transport_id.as_str()) {
            c.send(&app.transport_id, NS_CONNECTION, &json!({"type": "CONNECT", "userAgent": "Alfred"}))?;
            *self.transport.lock() = Some(app.transport_id.clone());
        }
        let rid = c.id();
        let r = c.request(&app.transport_id, NS_MEDIA, load(rid, &app.session_id, &res.url, &mime, title.as_deref(), res.thumbnail.as_deref())).await?;
        self.on_media(&r);
        self.publish();
        Ok(())
    }

    async fn media(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        match service {
            "play_media" => self.play_media(data).await?,
            "media_play" => self.media_cmd(json!({"type": "PLAY"})).await?,
            "media_pause" => self.media_cmd(json!({"type": "PAUSE"})).await?,
            "media_play_pause" => {
                let playing = self.media.lock().player_state == "PLAYING";
                self.media_cmd(json!({"type": if playing { "PAUSE" } else { "PLAY" }})).await?
            }
            "media_stop" => self.media_cmd(json!({"type": "STOP"})).await?,
            "media_seek" => {
                self.media_cmd(json!({"type": "SEEK", "currentTime": num("seek_position").ok_or_else(|| anyhow!("seek_position is required"))?})).await?
            }
            "media_next_track" => self.media_cmd(json!({"type": "QUEUE_UPDATE", "jump": 1})).await?,
            "media_previous_track" => self.media_cmd(json!({"type": "QUEUE_UPDATE", "jump": -1})).await?,
            "volume_set" => self.volume(json!({"level": num("volume_level").ok_or_else(|| anyhow!("volume_level is required"))?.clamp(0.0, 1.0)})).await?,
            "volume_up" | "volume_down" => {
                let cur = self.receiver.lock().volume.unwrap_or(0.5);
                let d = if service == "volume_up" { 0.05 } else { -0.05 };
                self.volume(json!({"level": (cur + d).clamp(0.0, 1.0)})).await?
            }
            "volume_mute" => {
                self.volume(json!({"muted": data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?}))
                    .await?
            }
            "turn_on" => drop(self.launch(DEFAULT_MEDIA_RECEIVER).await?),
            "turn_off" => {
                let c = self.conn()?;
                let app = self.receiver.lock().app.clone().filter(|a| !a.idle_screen);
                if let Some(a) = app {
                    let r = c.request(RECEIVER, NS_RECEIVER, json!({"type": "STOP", "sessionId": a.session_id})).await?;
                    self.on_receiver(&c, &r);
                    self.publish();
                }
            }
            other => bail!("media_player.{other} is not supported by {}", self.name),
        }
        Ok(Value::Null)
    }
}

struct AbortAll(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortAll {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

struct Owner(Arc<Player>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{DOMAIN}:{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "media_player" => self.0.media(&call.service, &call.data).await,
            d => bail!("{d}.{} not supported", call.service),
        }
    }
}

pub struct Cast;

const META: Meta = Meta::new(
    DOMAIN,
    "Google Cast",
    "Chromecasts, Google / Nest speakers and displays, Cast-enabled TVs and Cast groups: playback, volume, apps, play URLs, media sources and text-to-speech.",
);

#[async_trait]
impl Integration for Cast {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::MdnsMatcher;
        let mut p = std::collections::BTreeMap::new();
        for (k, v) in [("host", "{host}"), ("port", "{port}"), ("name", "{txt:fn}"), ("uuid", "{txt:id}"), ("model", "{txt:md}")] {
            p.insert(k.to_owned(), v.to_owned());
        }
        let mdns = vec![MdnsMatcher {
            service_type: "_googlecast._tcp".into(),
            unique_id: Some("{txt:id|name}".into()),
            title: Some("{txt:fn|name}".into()),
            prefill: p,
            ..Default::default()
        }];
        crate::discovery::Matchers { mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.70"] },
                "port": { "type": "integer", "title": "Port", "default": 8009, "description": "Cast groups use their own port (from discovery)." },
                "name": { "type": "string", "title": "Name (default: entry title)" },
                "uuid": { "type": "string", "title": "Device id (from discovery)" },
                "model": { "type": "string", "title": "Model (from discovery)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let port = match ctx.opt_f64("port") {
            Some(p) if (1.0..=65535.0).contains(&p) => p as u16,
            Some(_) => bail!("invalid port"),
            None => 8009,
        };
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let model = ctx.opt_str("model");
        let is_group = model.as_deref() == Some("Google Cast Group");
        let ident = ctx.opt_str("uuid").unwrap_or_else(|| format!("{host}:{port}"));
        let device = super::webostv::device_for(DOMAIN, &name, "Google", model.clone(), &ident);
        let entity_id = ctx.add_entity("media_player", "media_player", &name, Some(device), None, None);
        let p = Arc::new(Player {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            host,
            port,
            name,
            model,
            is_group,
            conn: Mutex::new(None),
            receiver: Mutex::new(Receiver::default()),
            media: Mutex::new(Media::default()),
            media_at: Mutex::new(None),
            transport: Mutex::new(None),
            members: Mutex::new(vec![]),
            entity_id: entity_id.clone(),
            wake: TokioNotify::new(),
        });
        ctx.hub.services.set_owner(&entity_id, Arc::new(Owner(p.clone())));
        if ctx.hub.states.get(&entity_id).is_none() {
            let (_, a) = p.attributes();
            ctx.hub.set_state(&entity_id, crate::core::STATE_UNKNOWN, a, Context::new());
        }
        ctx.spawn(p.run());
        Ok(())
    }
}
