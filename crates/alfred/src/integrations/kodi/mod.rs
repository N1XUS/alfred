//! Kodi (HA `kodi`): JSON-RPC over WebSocket (`ws://host:9090/jsonrpc`), with
//! HTTP (`http://host:8080/jsonrpc`, optional basic auth) as fallback.
//!
//! - Notifications (Player.OnPlay/OnPause/OnResume/OnStop/OnSeek/OnAVStart,
//!   Application.OnVolumeChanged, System.OnQuit/OnSleep/OnRestart) drive the
//!   state; while playing the player is also polled every 10 s. HTTP-only
//!   (WebSocket disabled in Kodi) polls every 10 s and retries the WebSocket
//!   every 5 minutes. Unreachable = `off`, reconnect with backoff, logged once.
//! - media_player: volume set / step / mute, play / pause / stop, next / prev,
//!   seek, shuffle, repeat, play_media (library ids from browse, Kodi library
//!   ids with a content type, http URLs and media-source ids), turn_off per
//!   option `turn_off_action` (quit / shutdown / suspend / hibernate / reboot;
//!   default none = not supported), browse_media (Movies, TV Shows → seasons →
//!   episodes, Music: artists → albums → songs; artwork via the Kodi image
//!   URL, proxied with the basic-auth header).
//! - Service `kodi.call_method` (method + params, returns the result).

#[cfg(test)]
mod tests;

use super::jellyfin::shared::{self, DownLog, Position, ProxyCache};
use super::media_source::{self, BrowseMedia};
use super::tvcommon::Backoff;
use super::{Integration, Meta, SetupCtx};
use crate::core::features::media_player as mf;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_tungstenite::tungstenite::Message;

pub const DOMAIN: &str = "kodi";
const OWNER_PREFIX: &str = "kodi:";
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_RETRY_WS: Duration = Duration::from_secs(300);
pub const ID_PREFIX: &str = "kodi://";
pub const TURN_OFF_ACTIONS: [&str; 6] = ["none", "quit", "shutdown", "suspend", "hibernate", "reboot"];

pub struct Kodi;

// ---------------------------------------------------------------- JSON-RPC

/// Request frame.
pub fn request(id: u64, method: &str, params: Option<&Value>) -> Value {
    let mut v = json!({"jsonrpc": "2.0", "method": method, "id": id});
    if let Some(p) = params.filter(|p| !p.is_null()) {
        v["params"] = p.clone();
    }
    v
}

/// One incoming frame.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    Response { id: u64, result: Result<Value, String> },
    Notification { method: String, data: Value },
    Other,
}

pub fn parse_incoming(t: &str) -> Incoming {
    let Ok(v) = serde_json::from_str::<Value>(t) else { return Incoming::Other };
    if let Some(id) = v["id"].as_u64() {
        if let Some(e) = v.get("error") {
            let msg = e["message"].as_str().unwrap_or("error");
            let detail = e["data"]["stack"]["message"].as_str().map(|d| format!(" ({d})")).unwrap_or_default();
            return Incoming::Response { id, result: Err(format!("{msg}{detail}")) };
        }
        return Incoming::Response { id, result: Ok(v.get("result").cloned().unwrap_or(Value::Null)) };
    }
    match v["method"].as_str() {
        Some(m) => Incoming::Notification { method: m.to_owned(), data: v["params"]["data"].clone() },
        None => Incoming::Other,
    }
}

struct Rpc {
    tx: mpsc::UnboundedSender<Message>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    next: AtomicU64,
    closed: AtomicBool,
}

impl Rpc {
    async fn call(&self, method: &str, params: Option<&Value>) -> Result<Value> {
        if self.closed.load(Ordering::Relaxed) {
            bail!("connection closed");
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);
        if self.tx.send(Message::text(request(id, method, params).to_string())).is_err() {
            self.pending.lock().remove(&id);
            bail!("connection closed");
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Err(_) => {
                self.pending.lock().remove(&id);
                bail!("{method}: no response")
            }
            Ok(Err(_)) => bail!("connection closed"),
            Ok(Ok(Err(e))) => bail!("{method}: {e}"),
            Ok(Ok(Ok(v))) => Ok(v),
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.pending.lock().clear();
    }
}

// ---------------------------------------------------------------- state

/// Kodi `{hours, minutes, seconds, milliseconds}` → seconds.
pub fn time_secs(t: &Value) -> Option<f64> {
    if !t.is_object() {
        return None;
    }
    let n = |k: &str| t[k].as_f64().unwrap_or(0.0);
    Some(n("hours") * 3600.0 + n("minutes") * 60.0 + n("seconds") + (n("milliseconds") / 1000.0).floor())
}

/// Seconds → Kodi time object.
pub fn time_obj(secs: f64) -> Value {
    let s = secs.max(0.0);
    let total = s.floor() as i64;
    json!({"hours": total / 3600, "minutes": (total % 3600) / 60, "seconds": total % 60, "milliseconds": ((s - total as f64) * 1000.0).round() as i64})
}

#[derive(Debug, Default, Clone)]
pub struct KState {
    pub on: bool,
    /// (playerid, type: video/audio/picture)
    pub player: Option<(i64, String)>,
    pub item: Value,
    pub props: Value,
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    pub app: Option<String>,
}

impl KState {
    pub fn playing(&self) -> bool {
        self.on && self.player.is_some() && self.props["speed"].as_f64().unwrap_or(0.0) != 0.0
    }
}

/// Item type → HA content type.
pub fn content_type(item: &Value, player_type: &str) -> &'static str {
    match item["type"].as_str().unwrap_or("") {
        "movie" => "movie",
        "episode" => "episode",
        "song" => "music",
        "channel" => "channel",
        "musicvideo" => "video",
        _ if player_type == "audio" => "music",
        _ => "video",
    }
}

/// (state, attributes without picture / position, position s, thumbnail).
pub fn media_attrs(st: &KState, name: &str, features: u64) -> (String, Attributes, Option<f64>, Option<String>) {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(name));
    a.insert("supported_features".into(), json!(features));
    if !st.on {
        return ("off".into(), a, None, None);
    }
    if let Some(v) = st.volume {
        a.insert("volume_level".into(), json!((v / 100.0).clamp(0.0, 1.0)));
    }
    if let Some(m) = st.muted {
        a.insert("is_volume_muted".into(), json!(m));
    }
    if let Some(app) = &st.app {
        a.insert("app_name".into(), json!(app));
    }
    let Some((_, ptype)) = &st.player else { return ("idle".into(), a, None, None) };
    let state = if st.props["speed"].as_f64().unwrap_or(0.0) == 0.0 { "paused" } else { "playing" };
    let it = &st.item;
    let mut put = |k: &str, v: Value| {
        let empty = v.is_null() || v.as_str() == Some("") || v.as_i64() == Some(-1) || v.as_array().is_some_and(Vec::is_empty);
        if !empty {
            a.insert(k.into(), v);
        }
    };
    put("media_content_id", it["id"].clone());
    put("media_content_type", json!(content_type(it, ptype)));
    let title = it["title"].as_str().filter(|s| !s.is_empty()).or(it["label"].as_str()).map(|s| json!(s)).unwrap_or(Value::Null);
    put("media_title", title);
    let artists: Vec<&str> = it["artist"].as_array().map(|v| v.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !artists.is_empty() {
        put("media_artist", json!(artists.join(", ")));
    }
    put("media_album_name", it["album"].clone());
    put("media_series_title", it["showtitle"].clone());
    if it["type"] == "episode" {
        put("media_season", it["season"].clone());
        put("media_episode", it["episode"].clone());
    }
    if let Some(d) = time_secs(&st.props["totaltime"]).filter(|d| *d > 0.0) {
        put("media_duration", json!(d));
    }
    let pos = time_secs(&st.props["time"]);
    let thumb = it["thumbnail"].as_str().filter(|s| !s.is_empty()).or(it["fanart"].as_str().filter(|s| !s.is_empty())).map(str::to_owned);
    (state.into(), a, pos, thumb)
}

// ---------------------------------------------------------------- browse ids

/// Library ids handed out by browse (`kodi://movie/12` …) → Player.Open item.
pub fn open_item(id: &str, content_type: Option<&str>) -> Option<Value> {
    let int = |s: &str| s.parse::<i64>().ok();
    if let Some(rest) = id.strip_prefix(ID_PREFIX) {
        let mut p = rest.split('/');
        let (kind, n) = (p.next()?, p.next().and_then(int)?);
        return Some(match kind {
            "movie" => json!({"movieid": n}),
            "episode" => json!({"episodeid": n}),
            "song" => json!({"songid": n}),
            "album" => json!({"albumid": n}),
            "artist" => json!({"artistid": n}),
            "channel" => json!({"channelid": n}),
            "musicvideo" => json!({"musicvideoid": n}),
            _ => return None,
        });
    }
    // HA style: numeric library id + media_content_type.
    let n = int(id)?;
    Some(match content_type? {
        "movie" => json!({"movieid": n}),
        "episode" | "tvshow" => json!({"episodeid": n}),
        "music" | "song" | "track" => json!({"songid": n}),
        "album" => json!({"albumid": n}),
        "artist" => json!({"artistid": n}),
        "channel" => json!({"channelid": n}),
        "playlist" => json!({"playlistid": n}),
        _ => return None,
    })
}

// ---------------------------------------------------------------- device

struct Device {
    hub: Arc<Hub>,
    entry_id: String,
    name: String,
    host: String,
    ws_url: String,
    http_url: String,
    image_base: String,
    auth: Option<String>,
    turn_off: Option<String>,
    http: reqwest::Client,
    poll: Duration,
    media_id: String,
    state: Mutex<KState>,
    rpc: Mutex<Option<Arc<Rpc>>>,
    pos: Mutex<Position>,
    thumbs: ProxyCache,
    attempted: AtomicBool,
    wake: Notify,
}

impl Device {
    fn features(&self) -> u64 {
        let mut f = mf::PAUSE
            | mf::SEEK
            | mf::VOLUME_SET
            | mf::VOLUME_MUTE
            | mf::PREVIOUS_TRACK
            | mf::NEXT_TRACK
            | mf::PLAY_MEDIA
            | mf::VOLUME_STEP
            | mf::STOP
            | mf::PLAY
            | mf::SHUFFLE_SET
            | mf::REPEAT_SET
            | mf::BROWSE_MEDIA;
        if self.turn_off.is_some() {
            f |= mf::TURN_OFF;
        }
        f
    }

    fn auth_headers(&self) -> Vec<(String, String)> {
        self.auth.iter().map(|a| ("Authorization".to_owned(), a.clone())).collect()
    }

    /// Kodi `image://…` → proxied `http://host:8080/image/<encoded>`.
    fn image(&self, thumb: &str) -> Option<String> {
        let url = format!("{}/image/{}", self.image_base, media_source::urlencode(thumb));
        self.thumbs.get(&url, || self.auth_headers())
    }

    fn publish(&self) {
        if !self.attempted.load(Ordering::Relaxed) {
            return;
        }
        let st = self.state.lock().clone();
        let (state, mut a, pos, thumb) = media_attrs(&st, &self.name, self.features());
        let (p, at) = self.pos.lock().update(pos, state == "playing");
        if let (Some(p), Some(at)) = (p, at) {
            a.insert("media_position".into(), json!(p));
            a.insert("media_position_updated_at".into(), json!(at));
        }
        if let Some(u) = thumb.and_then(|t| self.image(&t)) {
            a.insert("entity_picture".into(), json!(u));
        }
        self.hub.set_state(&self.media_id, &state, a, Context::new());
    }

    async fn http_call(&self, method: &str, params: Option<&Value>) -> Result<Value> {
        let mut req = self.http.post(&self.http_url).json(&request(1, method, params));
        if let Some(a) = &self.auth {
            req = req.header("Authorization", a);
        }
        let r = req.send().await.map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        match r.status().as_u16() {
            401 => bail!("Kodi rejected the username / password (HTTP 401)"),
            s if !(200..300).contains(&s) => bail!("HTTP {s}"),
            _ => {}
        }
        let t = r.text().await.map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        match parse_incoming(&t) {
            Incoming::Response { result: Ok(v), .. } => Ok(v),
            Incoming::Response { result: Err(e), .. } => bail!("{method}: {e}"),
            _ => bail!("{method}: invalid response"),
        }
    }

    /// JSON-RPC over the WebSocket when connected, else HTTP.
    async fn call(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let rpc = self.rpc.lock().clone().filter(|r| !r.closed.load(Ordering::Relaxed));
        match rpc {
            Some(r) => r.call(method, params.as_ref()).await,
            None => self.http_call(method, params.as_ref()).await,
        }
    }

    /// Re-read players, item, position and volume.
    async fn refresh(&self) -> Result<()> {
        let players = self.call("Player.GetActivePlayers", None).await?;
        let player = players
            .as_array()
            .and_then(|p| p.iter().find(|p| p["type"] != "picture").or(p.first()))
            .and_then(|p| Some((p["playerid"].as_i64()?, p["type"].as_str().unwrap_or("video").to_owned())));
        let app = self.call("Application.GetProperties", Some(json!({"properties": ["volume", "muted", "name"]}))).await?;
        let (item, props) = match &player {
            Some((pid, _)) => {
                let props = self
                    .call("Player.GetProperties", Some(json!({"playerid": pid, "properties": ["time", "totaltime", "speed", "live", "shuffled", "repeat"]})))
                    .await?;
                let item = self.call("Player.GetItem", Some(json!({"playerid": pid, "properties": ["title", "album", "artist", "season", "episode", "duration", "showtitle", "tvshowid", "thumbnail", "fanart", "file"]}))).await?;
                (item["item"].clone(), props)
            }
            None => (Value::Null, Value::Null),
        };
        {
            let mut st = self.state.lock();
            st.on = true;
            st.player = player;
            st.item = item;
            st.props = props;
            st.volume = app["volume"].as_f64();
            st.muted = app["muted"].as_bool();
            st.app = app["name"].as_str().map(str::to_owned);
        }
        self.attempted.store(true, Ordering::Relaxed);
        self.publish();
        Ok(())
    }

    /// Apply one notification; returns false when Kodi is going away.
    async fn on_notification(&self, method: &str, data: &Value) -> bool {
        match method {
            "Application.OnVolumeChanged" => {
                {
                    let mut st = self.state.lock();
                    if let Some(v) = data["volume"].as_f64() {
                        st.volume = Some(v);
                    }
                    if let Some(m) = data["muted"].as_bool() {
                        st.muted = Some(m);
                    }
                }
                self.publish();
            }
            "Player.OnStop" => {
                {
                    let mut st = self.state.lock();
                    st.player = None;
                    st.item = Value::Null;
                    st.props = Value::Null;
                }
                self.publish();
                // Another player may still be active (e.g. a slideshow).
                let _ = self.refresh().await;
            }
            "System.OnQuit" | "System.OnSleep" | "System.OnRestart" => {
                *self.state.lock() = KState::default();
                self.publish();
                return false;
            }
            m if m.starts_with("Player.On") || m == "System.OnWake" => {
                if let Err(e) = self.refresh().await {
                    tracing::debug!("kodi {}: refresh: {e:#}", self.host);
                }
            }
            _ => {}
        }
        true
    }

    /// One WebSocket session. Err when the connection could not be made.
    async fn ws_session(self: &Arc<Self>) -> Result<()> {
        let ws = super::tvcommon::ws_connect(&self.ws_url, Duration::from_secs(5)).await?;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        let rpc = Arc::new(Rpc { tx, pending: Mutex::new(HashMap::new()), next: AtomicU64::new(0), closed: AtomicBool::new(false) });
        let writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
        });
        let (ntx, mut nrx) = mpsc::unbounded_channel::<(String, Value)>();
        let r2 = rpc.clone();
        let reader = tokio::spawn(async move {
            while let Some(Ok(m)) = stream.next().await {
                let t = match m {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                match parse_incoming(&t) {
                    Incoming::Response { id, result } => {
                        if let Some(tx) = r2.pending.lock().remove(&id) {
                            let _ = tx.send(result);
                        }
                    }
                    Incoming::Notification { method, data } => {
                        let _ = ntx.send((method, data));
                    }
                    Incoming::Other => {}
                }
            }
            r2.close();
        });
        *self.rpc.lock() = Some(rpc.clone());
        let res = async {
            self.refresh().await?;
            tracing::info!("kodi {}: connected", self.host);
            let mut tick = tokio::time::interval(self.poll);
            tick.tick().await;
            loop {
                tokio::select! {
                    n = nrx.recv() => match n {
                        None => return Ok(()),
                        Some((m, d)) => if !self.on_notification(&m, &d).await { return Ok(()) },
                    },
                    _ = tick.tick() => {
                        if self.state.lock().playing() {
                            self.refresh().await?;
                        }
                    }
                }
            }
        }
        .await;
        rpc.close();
        *self.rpc.lock() = None;
        writer.abort();
        reader.abort();
        res
    }

    /// HTTP-only polling (WebSocket off in Kodi). Returns after a failure or
    /// [`HTTP_RETRY_WS`] (to try the WebSocket again).
    async fn http_session(&self) -> Result<()> {
        let start = Instant::now();
        self.refresh().await?;
        tracing::info!("kodi {}: connected over HTTP (enable \"Allow remote control from applications on other systems\" for instant updates)", self.host);
        while start.elapsed() < HTTP_RETRY_WS {
            tokio::select! {
                _ = tokio::time::sleep(self.poll) => {}
                _ = self.wake.notified() => {}
            }
            self.refresh().await?;
        }
        Ok(())
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = Backoff::default();
        let mut down = DownLog::default();
        let what = format!("kodi {}", self.host);
        loop {
            let ws = self.ws_session().await;
            let connected = ws.is_ok() || self.state.lock().on;
            let res = match ws {
                Ok(()) => Ok(()),
                Err(_) if connected => Ok(()),
                Err(ws_err) => self.http_session().await.map_err(|e| anyhow!("websocket: {ws_err:#}; http: {e:#}")),
            };
            let was_on = std::mem::take(&mut self.state.lock().on);
            *self.state.lock() = KState::default();
            self.attempted.store(true, Ordering::Relaxed);
            self.publish();
            match res {
                Ok(()) => {
                    backoff.reset();
                    down.ok(&what);
                    if was_on {
                        tracing::info!("{what}: disconnected");
                    }
                }
                Err(e) => {
                    if was_on {
                        backoff.reset();
                    }
                    down.fail(&what, &format!("{e:#}"));
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff.next_delay()) => {}
                _ = self.wake.notified() => { backoff.reset(); }
            }
        }
    }

    // ------------------------------------------------------------ services

    /// HTTP-only mode: refresh right after a command (the WebSocket gets
    /// notifications instead; a stored wake-up would skip the reconnect delay).
    fn poke(&self) {
        if self.rpc.lock().is_none() && self.state.lock().on {
            self.wake.notify_one();
        }
    }

    fn player_id(&self) -> Result<i64> {
        let st = self.state.lock();
        if !st.on {
            bail!("{} is off or not connected", self.name);
        }
        st.player.as_ref().map(|p| p.0).ok_or_else(|| anyhow!("nothing is playing on {}", self.name))
    }

    async fn media(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let _result = match service {
            "turn_off" => {
                let method = match self.turn_off.as_deref() {
                    Some("quit") => "Application.Quit",
                    Some("shutdown") => "System.Shutdown",
                    Some("suspend") => "System.Suspend",
                    Some("hibernate") => "System.Hibernate",
                    Some("reboot") => "System.Reboot",
                    _ => bail!("turning {} off is not configured (option turn_off_action)", self.name),
                };
                self.call(method, None).await?
            }
            "volume_set" => {
                let v = num("volume_level").ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                self.call("Application.SetVolume", Some(json!({"volume": (v.clamp(0.0, 1.0) * 100.0).round() as i64}))).await?
            }
            "volume_up" => self.call("Application.SetVolume", Some(json!({"volume": "increment"}))).await?,
            "volume_down" => self.call("Application.SetVolume", Some(json!({"volume": "decrement"}))).await?,
            "volume_mute" => {
                let m = data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?;
                self.call("Application.SetMute", Some(json!({"mute": m}))).await?
            }
            "media_play_pause" => self.call("Player.PlayPause", Some(json!({"playerid": self.player_id()?, "play": "toggle"}))).await?,
            "media_play" => self.call("Player.PlayPause", Some(json!({"playerid": self.player_id()?, "play": true}))).await?,
            "media_pause" => self.call("Player.PlayPause", Some(json!({"playerid": self.player_id()?, "play": false}))).await?,
            "media_stop" => self.call("Player.Stop", Some(json!({"playerid": self.player_id()?}))).await?,
            "media_next_track" => self.call("Player.GoTo", Some(json!({"playerid": self.player_id()?, "to": "next"}))).await?,
            "media_previous_track" => self.call("Player.GoTo", Some(json!({"playerid": self.player_id()?, "to": "previous"}))).await?,
            "media_seek" => {
                let p = num("seek_position").ok_or_else(|| anyhow!("seek_position (seconds) is required"))?;
                self.call("Player.Seek", Some(json!({"playerid": self.player_id()?, "value": {"time": time_obj(p)}}))).await?
            }
            "shuffle_set" => {
                let s = data.get("shuffle").and_then(Value::as_bool).ok_or_else(|| anyhow!("shuffle is required"))?;
                self.call("Player.SetShuffle", Some(json!({"playerid": self.player_id()?, "shuffle": s}))).await?
            }
            "repeat_set" => {
                let r = data
                    .get("repeat")
                    .and_then(Value::as_str)
                    .filter(|r| matches!(*r, "off" | "one" | "all"))
                    .ok_or_else(|| anyhow!("repeat must be off, one or all"))?;
                self.call("Player.SetRepeat", Some(json!({"playerid": self.player_id()?, "repeat": r}))).await?
            }
            "play_media" => {
                let id = data
                    .get("media_content_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("media_content_id is required"))?;
                let ctype = data.get("media_content_type").and_then(Value::as_str);
                let item = match open_item(id, ctype) {
                    Some(i) => i,
                    None => {
                        let toward = self.host.parse::<IpAddr>().ok();
                        let r = media_source::resolve(&self.hub, id, toward).await?;
                        json!({"file": r.url})
                    }
                };
                self.call("Player.Open", Some(json!({"item": item}))).await?
            }
            "browse_media" => {
                let id = data.get("media_content_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                return self.browse(id).await.map(|n| media_source::browse_response(&self.media_id, &n));
            }
            other => bail!("media_player.{other} is not supported by {}", self.name),
        };
        self.poke();
        Ok(Value::Null)
    }

    // ------------------------------------------------------------ browse

    fn thumb_of(&self, v: &Value) -> Option<String> {
        let t = v["thumbnail"].as_str().filter(|s| !s.is_empty())?;
        media_source::proxy_url(&format!("{}/image/{}", self.image_base, media_source::urlencode(t)), self.auth_headers())
    }

    fn list(&self, v: &Value, key: &str, f: impl Fn(&Value) -> Option<BrowseMedia>) -> Vec<BrowseMedia> {
        v[key].as_array().map(|a| a.iter().filter_map(|x| f(x).map(|b| b.thumb(self.thumb_of(x)))).collect()).unwrap_or_default()
    }

    async fn browse(&self, id: Option<&str>) -> Result<BrowseMedia> {
        let limits = json!({"start": 0, "end": media_source::MAX_CHILDREN + 1});
        let sort = json!({"method": "title", "ignorearticle": true});
        let id = id.unwrap_or("");
        let path = id.strip_prefix(ID_PREFIX).unwrap_or(id);
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let n = |i: usize| parts.get(i).and_then(|s| s.parse::<i64>().ok()).ok_or_else(|| anyhow!("invalid Kodi library id '{id}'"));
        let label = |x: &Value, k: &str| x[k].as_str().or(x["label"].as_str()).unwrap_or("").to_owned();
        let kid = |s: String| format!("{ID_PREFIX}{s}");
        Ok(match parts.as_slice() {
            [] | ["library"] => BrowseMedia::dir(self.name.clone(), kid("library".into()), "library").with_children(vec![
                BrowseMedia::dir("Movies", kid("movies".into()), "directory").class("movie"),
                BrowseMedia::dir("TV Shows", kid("tvshows".into()), "directory").class("tv_show"),
                BrowseMedia::dir("Music", kid("artists".into()), "directory").class("music"),
            ]),
            ["movies"] => {
                let v =
                    self.call("VideoLibrary.GetMovies", Some(json!({"properties": ["title", "year", "thumbnail"], "sort": sort, "limits": limits}))).await?;
                let kids = self.list(&v, "movies", |m| {
                    let t = match m["year"].as_i64().filter(|y| *y > 0) {
                        Some(y) => format!("{} ({y})", label(m, "title")),
                        None => label(m, "title"),
                    };
                    Some(BrowseMedia::item(t, kid(format!("movie/{}", m["movieid"].as_i64()?)), "movie", "movie"))
                });
                BrowseMedia::dir("Movies", id, "directory").class("movie").with_children(kids)
            }
            ["tvshows"] => {
                let v = self.call("VideoLibrary.GetTVShows", Some(json!({"properties": ["title", "thumbnail"], "sort": sort, "limits": limits}))).await?;
                let kids = self.list(&v, "tvshows", |m| {
                    Some(BrowseMedia::dir(label(m, "title"), kid(format!("tvshow/{}", m["tvshowid"].as_i64()?)), "tvshow").class("tv_show"))
                });
                BrowseMedia::dir("TV Shows", id, "directory").class("tv_show").with_children(kids)
            }
            ["tvshow", _] => {
                let show = n(1)?;
                let v = self
                    .call(
                        "VideoLibrary.GetSeasons",
                        Some(json!({"tvshowid": show, "properties": ["season", "showtitle", "thumbnail"], "sort": {"method": "season"}})),
                    )
                    .await?;
                let title = v["seasons"][0]["showtitle"].as_str().unwrap_or("TV Show").to_owned();
                let kids = self.list(&v, "seasons", |s| {
                    Some(BrowseMedia::dir(label(s, "label"), kid(format!("season/{show}/{}", s["season"].as_i64()?)), "season").class("season"))
                });
                BrowseMedia::dir(title, id, "tvshow").class("tv_show").with_children(kids)
            }
            ["season", _, _] => {
                let (show, season) = (n(1)?, n(2)?);
                let v = self.call("VideoLibrary.GetEpisodes", Some(json!({"tvshowid": show, "season": season, "properties": ["title", "episode", "season", "thumbnail", "showtitle"], "sort": {"method": "episode"}}))).await?;
                let title = format!("{} – Season {season}", v["episodes"][0]["showtitle"].as_str().unwrap_or("TV Show"));
                let kids = self.list(&v, "episodes", |e| {
                    Some(BrowseMedia::item(
                        format!("{}. {}", e["episode"].as_i64().unwrap_or(0), label(e, "title")),
                        kid(format!("episode/{}", e["episodeid"].as_i64()?)),
                        "episode",
                        "episode",
                    ))
                });
                BrowseMedia::dir(title, id, "season").class("season").with_children(kids)
            }
            ["artists"] => {
                let v = self.call("AudioLibrary.GetArtists", Some(json!({"properties": ["thumbnail"], "sort": sort, "limits": limits}))).await?;
                let kids = self.list(&v, "artists", |a| {
                    Some(BrowseMedia::dir(label(a, "artist"), kid(format!("artist/{}", a["artistid"].as_i64()?)), "artist").class("artist").playable(true))
                });
                BrowseMedia::dir("Music", id, "directory").class("music").with_children(kids)
            }
            ["artist", _] => {
                let artist = n(1)?;
                let v = self
                    .call(
                        "AudioLibrary.GetAlbums",
                        Some(json!({"filter": {"artistid": artist}, "properties": ["title", "year", "thumbnail", "artist"], "sort": {"method": "year"}})),
                    )
                    .await?;
                let title = v["albums"][0]["artist"][0].as_str().unwrap_or("Artist").to_owned();
                let kids = self.list(&v, "albums", |a| {
                    Some(BrowseMedia::dir(label(a, "title"), kid(format!("album/{}", a["albumid"].as_i64()?)), "album").class("album").playable(true))
                });
                BrowseMedia::dir(title, id, "artist").class("artist").playable(true).with_children(kids)
            }
            ["album", _] => {
                let album = n(1)?;
                let v = self.call("AudioLibrary.GetSongs", Some(json!({"filter": {"albumid": album}, "properties": ["title", "track", "duration", "thumbnail", "album"], "sort": {"method": "track"}}))).await?;
                let title = v["songs"][0]["album"].as_str().unwrap_or("Album").to_owned();
                let kids = self.list(&v, "songs", |s| {
                    let t = match s["track"].as_i64().filter(|t| *t > 0) {
                        Some(n) => format!("{n}. {}", label(s, "title")),
                        None => label(s, "title"),
                    };
                    Some(BrowseMedia::item(t, kid(format!("song/{}", s["songid"].as_i64()?)), "music", "track"))
                });
                BrowseMedia::dir(title, id, "album").class("album").playable(true).with_children(kids)
            }
            _ => bail!("unknown Kodi library id '{id}'"),
        })
    }

    async fn domain_service(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        match service {
            "call_method" => {
                let m = data
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|m| !m.is_empty() && m.len() < 128)
                    .ok_or_else(|| anyhow!("method is required"))?;
                let params = data.get("params").filter(|p| !p.is_null()).cloned();
                if params.as_ref().is_some_and(|p| !p.is_object() && !p.is_array()) {
                    bail!("params must be an object or a list");
                }
                let r = self.call(m, params).await?;
                self.poke();
                Ok(r)
            }
            other => bail!("kodi.{other} is not supported"),
        }
    }
}

struct Owner(Arc<Device>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{OWNER_PREFIX}{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "media_player" => self.0.media(&call.service, &call.data).await,
            DOMAIN => self.0.domain_service(&call.service, &call.data).await,
            d => bail!("{d}.{} not supported", call.service),
        }
    }
}

const META: Meta = Meta::new(DOMAIN, "Kodi", "Kodi media center (JSON-RPC). In Kodi enable Settings → Services → Control: \"Allow remote control via HTTP\" and \"Allow remote control from applications on other systems\".");

#[async_trait]
impl Integration for Kodi {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::MdnsMatcher;
        let pre = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let mdns = vec![
            MdnsMatcher {
                service_type: "_xbmc-jsonrpc-h._tcp".into(),
                unique_id: Some("{txt:uuid|name}".into()),
                title: Some("{name}".into()),
                prefill: pre(&[("host", "{host}"), ("port", "{port}")]),
                ..Default::default()
            },
            MdnsMatcher {
                service_type: "_xbmc-jsonrpc._tcp".into(),
                unique_id: Some("{txt:uuid|name}".into()),
                title: Some("{name}".into()),
                prefill: pre(&[("host", "{host}"), ("ws_port", "{port}")]),
                ..Default::default()
            },
        ];
        crate::discovery::Matchers { mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.50"] },
                "port": { "type": "integer", "title": "HTTP port", "default": 8080 },
                "ws_port": { "type": "integer", "title": "WebSocket (JSON-RPC) port", "default": 9090 },
                "username": { "type": "string", "title": "HTTP username", "default": "kodi" },
                "password": { "type": "string", "title": "HTTP password", "format": "password" },
                "turn_off_action": { "type": "string", "title": "Turn off action", "enum": TURN_OFF_ACTIONS, "default": "none" },
                "name": { "type": "string", "title": "Name (default: entry title)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = super::tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let port = ctx.opt_f64("port").map(|p| p as u16).filter(|p| *p > 0).unwrap_or(8080);
        let ws_port = ctx.opt_f64("ws_port").map(|p| p as u16).filter(|p| *p > 0).unwrap_or(9090);
        let hp = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
        let ws_url = format!("ws://{hp}:{ws_port}/jsonrpc");
        let http_base = format!("http://{hp}:{port}");
        #[cfg(test)]
        let (ws_url, http_base) = (ctx.opt_str("_test_ws_url").unwrap_or(ws_url), ctx.opt_str("_test_http_url").unwrap_or(http_base));
        let auth = ctx.opt_str("password").map(|p| {
            let user = ctx.opt_str("username").unwrap_or_else(|| "kodi".into());
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{p}")))
        });
        let turn_off = ctx.opt_str("turn_off_action").filter(|a| a != "none");
        if let Some(a) = &turn_off {
            if !TURN_OFF_ACTIONS.contains(&a.as_str()) {
                bail!("turn_off_action must be one of {}", TURN_OFF_ACTIONS.join(", "));
            }
        }
        #[cfg(test)]
        let poll = ctx.opt_f64("_test_poll_ms").map(|m| Duration::from_millis(m as u64)).unwrap_or(Duration::from_secs(10));
        #[cfg(not(test))]
        let poll = Duration::from_secs(10);
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let device = super::webostv::device_for(DOMAIN, &name, "Kodi", None, &format!("{host}:{port}"));
        let media_id = ctx.add_entity("media_player", "media_player", &name, Some(device), None, None);
        let dev = Arc::new(Device {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            name: name.clone(),
            host,
            ws_url,
            http_url: format!("{http_base}/jsonrpc"),
            image_base: http_base,
            auth,
            turn_off,
            http: shared::http_client(false),
            poll,
            media_id: media_id.clone(),
            state: Mutex::new(KState::default()),
            rpc: Mutex::new(None),
            pos: Mutex::new(Position::default()),
            thumbs: ProxyCache::default(),
            attempted: AtomicBool::new(false),
            wake: Notify::new(),
        });
        ctx.hub.services.set_owner(&media_id, Arc::new(Owner(dev.clone())));
        if ctx.hub.states.get(&media_id).is_none() {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            ctx.hub.set_state(&media_id, STATE_UNKNOWN, a, Context::new());
        }
        let target = json!({ "description": "Kodi media player", "example": "media_player.kodi", "required": true });
        super::webostv::register_domain_services(
            &ctx.hub,
            DOMAIN,
            &[(
                "call_method",
                "Call JSON-RPC method",
                "Call a Kodi JSON-RPC method and return its result",
                json!({ "entity_id": target, "method": { "description": "JSON-RPC method", "example": "VideoLibrary.Scan", "required": true }, "params": { "description": "Parameters (object or list)", "example": {"directory": ""} } }),
            )],
        );
        ctx.spawn(dev.run());
        Ok(())
    }
}
