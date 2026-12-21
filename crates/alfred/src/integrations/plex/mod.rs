//! Plex Media Server (HA `plex`): server REST API (JSON) with an `X-Plex-Token`.
//!
//! - Options: `url` (e.g. `http://192.168.1.10:32400`), `token` (secret,
//!   optional), `verify_ssl`. Without a token setup starts the plex.tv PIN
//!   login: a notification links to `app.plex.tv/auth`; a task polls the PIN
//!   (every 2 s, up to 5 min), stores the token in the entry and starts.
//! - Sessions (`/status/sessions`, polled every 5 s): one `media_player` per
//!   player (machineIdentifier), created on the fly; `idle` when it no longer
//!   plays. Metadata: title, show / season / episode, artist / album, duration,
//!   position, artwork (proxied: the token stays on the hub).
//! - Control (best effort): Plex Media Server relays `/player/playback/*` to
//!   the player named by `X-Plex-Target-Client-Identifier`. This works for
//!   players that advertise remote control to the server (Plex Web, most
//!   TV / mobile apps on the LAN with "Advertise as player"); others answer
//!   with an error. Mute is not part of the Plex remote API.
//! - Library: media source `plex/<name slug>` (sections → items → children;
//!   playable items resolve to the part file URL) and `browse_media` on each
//!   session player (play via `playMedia` with the item key).
//! - Sensors: one per library section (`sensor.<server>_<section>`, item count).

#[cfg(test)]
mod tests;

use super::jellyfin::shared::{self, DownLog, Position, ProxyCache, Tracked, TrackedGuard};
use super::media_source::{self, BrowseMedia, Provider, Resolved};
use super::{Integration, Meta, SetupCtx};
use crate::core::features::media_player as mf;
use crate::core::registry::Device;
use crate::core::{slugify, Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub const DOMAIN: &str = "plex";
const OWNER_PREFIX: &str = "plex:";
const PLEX_TV: &str = "https://plex.tv";
const SECTIONS_EVERY: Duration = Duration::from_secs(300);
const PIN_TIMEOUT: Duration = Duration::from_secs(300);

pub struct Plex;

struct Player {
    entity_id: String,
    name: String,
    session: Option<Value>,
}

struct Server {
    hub: Arc<Hub>,
    entry_id: String,
    name: String,
    provider_id: String,
    url: String,
    token: Mutex<Option<String>>,
    client_id: String,
    http: reqwest::Client,
    plex_tv: String,
    poll: Duration,
    pin_every: Duration,
    machine_id: Mutex<Option<String>>,
    device: Mutex<Option<Device>>,
    /// Player machineIdentifier → player.
    players: Mutex<HashMap<String, Player>>,
    /// Section key → sensor entity id.
    sections: Mutex<HashMap<String, String>>,
    pos: Mutex<HashMap<String, Position>>,
    thumbs: ProxyCache,
    tracked: Arc<Tracked>,
    command_id: AtomicU64,
    wake: Notify,
}

/// Stable per-entry client identifier (no secret in it).
/// Same scheme, host and port (default ports filled in): decides whether a URL is the
/// configured server's own and may carry its token. Compared parsed, never by string
/// prefix (`http://10.0.0.5:32400@other.host/` is `other.host`).
pub fn same_origin(base: &str, url: &str) -> bool {
    match (url::Url::parse(base), url::Url::parse(url)) {
        (Ok(a), Ok(b)) => {
            matches!(a.scheme(), "http" | "https")
                && a.scheme() == b.scheme()
                && a.host().is_some()
                && a.host() == b.host()
                && a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

pub fn client_identifier(entry_id: &str) -> String {
    let h = Sha256::digest(format!("alfred-plex-{entry_id}").as_bytes());
    format!("alfred-{}", hex::encode(&h[..12]))
}

/// The plex.tv sign-in page for a PIN.
pub fn auth_link(client_id: &str, code: &str) -> String {
    format!(
        "https://app.plex.tv/auth#?clientID={}&code={}&context%5Bdevice%5D%5Bproduct%5D=Alfred",
        media_source::urlencode(client_id),
        media_source::urlencode(code)
    )
}

/// `MediaContainer.Metadata` (or another list key) of a response.
pub fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v["MediaContainer"][key].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

/// Plex metadata type → (media class, content type, expandable, playable file).
pub fn type_info(ty: &str) -> (&'static str, &'static str, bool, bool) {
    match ty {
        "movie" => ("movie", "movie", false, true),
        "show" => ("tv_show", "tvshow", true, false),
        "season" => ("season", "season", true, false),
        "episode" => ("episode", "episode", false, true),
        "artist" => ("artist", "artist", true, false),
        "album" => ("album", "album", true, false),
        "track" => ("track", "music", false, true),
        "clip" => ("video", "video", false, true),
        "photo" => ("image", "image", false, false),
        "playlist" => ("playlist", "playlist", true, false),
        _ => ("directory", "directory", true, false),
    }
}

fn section_class(ty: &str) -> &'static str {
    match ty {
        "movie" => "movie",
        "show" => "tv_show",
        "artist" => "music",
        "photo" => "image",
        _ => "directory",
    }
}

/// (player id, state, attributes without picture / position, position s, thumb path).
pub type SessionAttrs = (String, String, Attributes, Option<f64>, Option<String>);

/// Session metadata → [`SessionAttrs`].
pub fn session_attrs(m: &Value) -> Option<SessionAttrs> {
    let player = &m["Player"];
    let pid = player["machineIdentifier"].as_str()?.to_owned();
    let state = match player["state"].as_str().unwrap_or("playing") {
        "paused" => "paused",
        _ => "playing",
    };
    let ty = m["type"].as_str().unwrap_or("");
    let mut a = Attributes::new();
    let mut put = |k: &str, v: Value| {
        if !v.is_null() {
            a.insert(k.into(), v);
        }
    };
    put("supported_features", json!(features()));
    put("app_name", player["product"].clone());
    put("user", m["User"]["title"].clone());
    put("media_content_id", m["ratingKey"].clone());
    put("media_content_type", json!(type_info(ty).1));
    put("media_title", m["title"].clone());
    match ty {
        "episode" => {
            put("media_series_title", m["grandparentTitle"].clone());
            put("media_season", num(&m["parentIndex"]).map(|n| json!(n as i64)).unwrap_or(Value::Null));
            put("media_episode", num(&m["index"]).map(|n| json!(n as i64)).unwrap_or(Value::Null));
        }
        "track" => {
            put("media_artist", m["originalTitle"].as_str().or(m["grandparentTitle"].as_str()).map(|s| json!(s)).unwrap_or(Value::Null));
            put("media_album_artist", m["grandparentTitle"].clone());
            put("media_album_name", m["parentTitle"].clone());
            put("media_track", num(&m["index"]).map(|n| json!(n as i64)).unwrap_or(Value::Null));
        }
        _ => {}
    }
    if let Some(d) = num(&m["duration"]) {
        put("media_duration", json!((d / 1000.0).round()));
    }
    let pos = num(&m["viewOffset"]).map(|o| o / 1000.0);
    let thumb = m["thumb"].as_str().or(m["parentThumb"].as_str()).or(m["grandparentThumb"].as_str()).map(str::to_owned);
    Some((pid, state.into(), a, pos, thumb))
}

fn features() -> u64 {
    mf::PAUSE | mf::PLAY | mf::STOP | mf::SEEK | mf::NEXT_TRACK | mf::PREVIOUS_TRACK | mf::VOLUME_SET | mf::PLAY_MEDIA | mf::BROWSE_MEDIA
}

/// Rating keys are numbers.
pub fn is_rating_key(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

impl Server {
    fn token(&self) -> Option<String> {
        self.token.lock().clone()
    }

    fn headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut req = req
            .header("Accept", "application/json")
            .header("X-Plex-Client-Identifier", &self.client_id)
            .header("X-Plex-Product", "Alfred")
            .header("X-Plex-Version", "1")
            .header("X-Plex-Device-Name", "Alfred");
        if let Some(t) = self.token() {
            req = req.header("X-Plex-Token", t);
        }
        req
    }

    fn token_headers(&self) -> Vec<(String, String)> {
        self.token().map(|t| vec![("X-Plex-Token".to_owned(), t)]).unwrap_or_default()
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let r = self.headers(req).send().await.map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        match r.status().as_u16() {
            401 | 403 => bail!("the Plex server rejected the token (HTTP {})", r.status().as_u16()),
            s if !(200..300).contains(&s) => bail!("HTTP {s}"),
            _ => Ok(r),
        }
    }

    async fn get(&self, path_q: &str) -> Result<Value> {
        let r = self.send(self.http.get(format!("{}{path_q}", self.url))).await?;
        let body = r.bytes().await.map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&body).map_err(|_| anyhow!("invalid JSON from Plex"))
    }

    fn thumb_url(&self, path: &str) -> Option<String> {
        if path.starts_with("http://") || path.starts_with("https://") {
            return Some(path.to_owned());
        }
        path.starts_with('/').then(|| format!("{}{path}", self.url))
    }

    fn thumb(&self, path: Option<&str>) -> Option<String> {
        let url = self.thumb_url(path?)?;
        self.proxy_thumb(&url)
    }

    /// Proxy path for a thumbnail: the Plex token only for this server's own address;
    /// any other address is fetched like device-reported art (never this machine).
    fn proxy_thumb(&self, url: &str) -> Option<String> {
        if same_origin(&self.url, url) {
            media_source::proxy_url(url, self.token_headers())
        } else {
            media_source::proxy_device_url(url)
        }
    }

    // ------------------------------------------------------------ PIN login

    async fn create_pin(&self) -> Result<(i64, String)> {
        let r = self
            .headers(self.http.post(format!("{}/api/v2/pins?strong=true", self.plex_tv)))
            .header("Content-Length", "0")
            .send()
            .await
            .map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status().as_u16());
        }
        let v: Value = r.json().await.map_err(|_| anyhow!("invalid response"))?;
        Ok((v["id"].as_i64().ok_or_else(|| anyhow!("no PIN id"))?, v["code"].as_str().ok_or_else(|| anyhow!("no PIN code"))?.to_owned()))
    }

    async fn check_pin(&self, id: i64) -> Result<Option<String>> {
        let r = self.headers(self.http.get(format!("{}/api/v2/pins/{id}", self.plex_tv))).send().await.map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status().as_u16());
        }
        let v: Value = r.json().await.map_err(|_| anyhow!("invalid response"))?;
        Ok(v["authToken"].as_str().filter(|t| !t.is_empty()).map(str::to_owned))
    }

    /// Poll the PIN until the user signed in; stores the token. False on timeout.
    async fn wait_for_pin(&self, id: i64) -> bool {
        let start = Instant::now();
        while start.elapsed() < PIN_TIMEOUT {
            tokio::time::sleep(self.pin_every).await;
            match self.check_pin(id).await {
                Ok(Some(tok)) => {
                    *self.token.lock() = Some(tok.clone());
                    let mut o = Map::new();
                    o.insert("token".into(), json!(tok));
                    if let Err(e) = super::tvcommon::persist_options(&self.hub, &self.entry_id, o) {
                        tracing::warn!("plex {}: storing the token: {e:#}", self.name);
                    }
                    tracing::info!("plex {}: signed in to plex.tv", self.name);
                    return true;
                }
                Ok(None) => {}
                Err(e) => tracing::debug!("plex {}: checking the sign-in PIN: {e:#}", self.name),
            }
        }
        false
    }

    // ------------------------------------------------------------ polling

    async fn identify(&self) -> Result<()> {
        if self.machine_id.lock().is_some() {
            return Ok(());
        }
        let v = self.get("/identity").await?;
        let mc = &v["MediaContainer"];
        let id = mc["machineIdentifier"].as_str().ok_or_else(|| anyhow!("not a Plex Media Server"))?.to_owned();
        let model = format!("Plex Media Server {}", mc["version"].as_str().unwrap_or("")).trim().to_owned();
        *self.device.lock() = Some(super::webostv::device_for(DOMAIN, &self.name, "Plex", Some(model), &id));
        *self.machine_id.lock() = Some(id);
        Ok(())
    }

    fn player_entity(self: &Arc<Self>, pid: &str, m: &Value) -> String {
        if let Some(p) = self.players.lock().get(pid) {
            return p.entity_id.clone();
        }
        let pl = &m["Player"];
        let title = pl["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("player");
        let product = pl["product"].as_str().unwrap_or("Plex");
        let name = format!("{product} ({title})");
        let device = Device {
            id: format!("{DOMAIN}_{}", slugify(&format!("{}_{pid}", self.entry_id))),
            name: title.to_owned(),
            manufacturer: Some("Plex".into()),
            model: Some(product.to_owned()),
            sw_version: pl["version"].as_str().map(str::to_owned),
            identifiers: vec![pid.to_owned()],
            ..Default::default()
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(self.clone()));
        let id = self.tracked.register(&format!("{}:player:{pid}", self.entry_id), "media_player", &name, Some(device), Some(owner));
        self.players.lock().insert(pid.to_owned(), Player { entity_id: id.clone(), name, session: None });
        id
    }

    fn publish(&self, pid: &str, available: bool) {
        let Some((id, name, s)) = self.players.lock().get(pid).map(|p| (p.entity_id.clone(), p.name.clone(), p.session.clone())) else { return };
        if !available {
            self.tracked.set_unavailable(&id);
            return;
        }
        let Some(m) = s else {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            a.insert("supported_features".into(), json!(mf::PLAY_MEDIA | mf::BROWSE_MEDIA));
            self.pos.lock().remove(&id);
            self.hub.set_state(&id, "idle", a, Context::new());
            return;
        };
        let Some((_, state, mut a, pos, thumb)) = session_attrs(&m) else { return };
        a.insert("friendly_name".into(), json!(name));
        let (p, at) = self.pos.lock().entry(id.clone()).or_default().update(pos, state == "playing");
        if let (Some(p), Some(at)) = (p, at) {
            a.insert("media_position".into(), json!(p));
            a.insert("media_position_updated_at".into(), json!(at));
        }
        if let Some(url) = thumb.as_deref().and_then(|t| self.thumb_url(t)) {
            if let Some(u) = self.thumbs.get_with(&url, || self.proxy_thumb(&url)) {
                a.insert("entity_picture".into(), json!(u));
            }
        }
        self.hub.set_state(&id, &state, a, Context::new());
    }

    async fn poll_sessions(self: &Arc<Self>) -> Result<()> {
        let v = self.get("/status/sessions").await?;
        let mut seen = HashSet::new();
        for m in list(&v, "Metadata") {
            let Some(pid) = m["Player"]["machineIdentifier"].as_str() else { continue };
            if seen.contains(pid) {
                continue;
            }
            self.player_entity(pid, m);
            if let Some(p) = self.players.lock().get_mut(pid) {
                p.session = Some(m.clone());
            }
            self.publish(pid, true);
            seen.insert(pid.to_owned());
        }
        let all: Vec<(String, bool)> =
            self.players.lock().iter_mut().filter(|(d, _)| !seen.contains(*d)).map(|(d, p)| (d.clone(), p.session.take().is_some())).collect();
        for (pid, changed) in all {
            let unavailable = self.hub.states.get(&self.players.lock()[&pid].entity_id).is_some_and(|s| s.state == crate::core::STATE_UNAVAILABLE);
            if changed || unavailable {
                self.publish(&pid, true);
            }
        }
        Ok(())
    }

    async fn update_sections(&self) -> Result<()> {
        let v = self.get("/library/sections").await?;
        for d in list(&v, "Directory") {
            let (Some(key), Some(title)) = (d["key"].as_str(), d["title"].as_str()) else { continue };
            let count = self
                .get(&format!("/library/sections/{key}/all?X-Plex-Container-Start=0&X-Plex-Container-Size=0"))
                .await
                .ok()
                .and_then(|c| num(&c["MediaContainer"]["totalSize"]).or_else(|| num(&c["MediaContainer"]["size"])));
            let name = format!("{} {title}", self.name);
            let known = self.sections.lock().get(key).cloned();
            let id = match known {
                Some(id) => id,
                None => {
                    let device = self.device.lock().clone();
                    let id = self.tracked.register(&format!("{}:section:{key}", self.entry_id), "sensor", &name, device, None);
                    self.sections.lock().insert(key.to_owned(), id.clone());
                    id
                }
            };
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            a.insert("state_class".into(), json!("measurement"));
            a.insert(
                "icon".into(),
                json!(match d["type"].as_str() {
                    Some("movie") => "mdi:movie",
                    Some("show") => "mdi:television-classic",
                    Some("artist") => "mdi:music",
                    Some("photo") => "mdi:image",
                    _ => "mdi:plex",
                }),
            );
            a.insert("library_type".into(), d["type"].clone());
            let st = count.map(|n| (n as i64).to_string()).unwrap_or_else(|| crate::core::STATE_UNKNOWN.into());
            self.hub.set_state(&id, &st, a, Context::new());
        }
        Ok(())
    }

    fn all_unavailable(&self) {
        let pids: Vec<String> = self.players.lock().keys().cloned().collect();
        for p in pids {
            self.publish(&p, false);
        }
        for id in self.sections.lock().values() {
            shared::set_unavailable(&self.hub, id);
        }
    }

    async fn run(self: Arc<Self>) {
        let mut down = DownLog::default();
        let mut backoff = super::tvcommon::Backoff::default();
        let mut sections_at: Option<Instant> = None;
        let what = format!("plex {}", self.name);
        loop {
            let res = match self.identify().await {
                Ok(()) => self.poll_sessions().await,
                Err(e) => Err(e),
            };
            let delay = match res {
                Ok(()) => {
                    down.ok(&what);
                    backoff.reset();
                    if sections_at.is_none_or(|t| t.elapsed() >= SECTIONS_EVERY) {
                        match self.update_sections().await {
                            Ok(()) => sections_at = Some(Instant::now()),
                            Err(e) => tracing::debug!("{what}: library sections: {e:#}"),
                        }
                    }
                    self.poll
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    if msg.contains("rejected the token") {
                        tracing::warn!("{what}: {msg}");
                    } else {
                        down.fail(&what, &msg);
                    }
                    self.all_unavailable();
                    sections_at = None;
                    backoff.next_delay().max(self.poll)
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = self.wake.notified() => { tokio::time::sleep(Duration::from_millis(300)).await; }
            }
        }
    }

    // ------------------------------------------------------------ browse

    fn item_node(&self, m: &Value, session: bool) -> Option<BrowseMedia> {
        let key = m["ratingKey"].as_str().map(str::to_owned).or_else(|| m["ratingKey"].as_i64().map(|n| n.to_string()))?;
        let ty = m["type"].as_str().unwrap_or("");
        let (class, ctype, expand, file) = type_info(ty);
        let mut title = m["title"].as_str().unwrap_or(&key).to_owned();
        if matches!(ty, "episode" | "track") {
            if let Some(n) = num(&m["index"]) {
                title = format!("{}. {title}", n as i64);
            }
        } else if ty == "movie" {
            if let Some(y) = num(&m["year"]) {
                title = format!("{title} ({})", y as i64);
            }
        }
        let playable = if session { file || matches!(ty, "album" | "season" | "show" | "artist" | "playlist") } else { file };
        let id = if session { key.clone() } else { media_source::source_id(&self.provider_id, &key) };
        let thumb = self.thumb(m["thumb"].as_str());
        Some(
            BrowseMedia {
                title,
                media_class: class.into(),
                media_content_id: id,
                media_content_type: ctype.into(),
                can_play: playable,
                can_expand: expand,
                ..Default::default()
            }
            .thumb(thumb),
        )
    }

    /// `""` = sections, `section/<key>` = a library, `<ratingKey>` = children.
    async fn browse(&self, path: &str, session: bool) -> Result<BrowseMedia> {
        let id_for = |p: &str| {
            if session {
                if p.is_empty() {
                    "root".to_owned()
                } else {
                    p.to_owned()
                }
            } else {
                media_source::source_id(&self.provider_id, p)
            }
        };
        let limit = media_source::MAX_CHILDREN + 1;
        if path.is_empty() {
            let v = self.get("/library/sections").await?;
            let kids = list(&v, "Directory")
                .iter()
                .filter_map(|d| {
                    let key = d["key"].as_str()?;
                    Some(
                        BrowseMedia::dir(d["title"].as_str().unwrap_or(key), id_for(&format!("section/{key}")), "directory")
                            .class(section_class(d["type"].as_str().unwrap_or("")))
                            .thumb(self.thumb(d["thumb"].as_str())),
                    )
                })
                .collect();
            return Ok(BrowseMedia::dir(self.name.clone(), id_for(""), "library").with_children(kids));
        }
        let (q, title_key) = if let Some(key) = path.strip_prefix("section/") {
            if !is_rating_key(key) {
                bail!("unknown Plex library");
            }
            (format!("/library/sections/{key}/all?X-Plex-Container-Start=0&X-Plex-Container-Size={limit}"), "title1")
        } else if is_rating_key(path) {
            (format!("/library/metadata/{path}/children?X-Plex-Container-Start=0&X-Plex-Container-Size={limit}"), "title2")
        } else {
            bail!("unknown Plex item '{path}'");
        };
        let v = self.get(&q).await?;
        let mc = &v["MediaContainer"];
        let title = mc[title_key].as_str().or(mc["title1"].as_str()).unwrap_or(&self.name).to_owned();
        let kids: Vec<BrowseMedia> = list(&v, "Metadata").iter().filter_map(|m| self.item_node(m, session)).collect();
        let shown = kids.len();
        let mut node = BrowseMedia::dir(title, id_for(path), "directory").thumb(self.thumb(mc["thumb"].as_str())).with_children(kids);
        if let Some(total) = num(&mc["totalSize"]) {
            let total = total as usize;
            if total > shown {
                node.not_shown = (total - shown.min(media_source::MAX_CHILDREN)) as u32;
            }
        }
        Ok(node)
    }

    /// A playable item → its file URL. The URL carries the token because the
    /// target is a LAN device that cannot send headers (HA does the same); it
    /// is never logged.
    async fn resolve_item(&self, key: &str) -> Result<Resolved> {
        if !is_rating_key(key) {
            bail!("unknown Plex item '{key}'");
        }
        let v = self.get(&format!("/library/metadata/{key}")).await?;
        let m = list(&v, "Metadata").first().ok_or_else(|| anyhow!("Plex item not found"))?;
        if !type_info(m["type"].as_str().unwrap_or("")).3 {
            bail!("this Plex item is not playable");
        }
        let part = &m["Media"][0]["Part"][0];
        let pkey = part["key"].as_str().filter(|k| k.starts_with('/')).ok_or_else(|| anyhow!("this Plex item has no media file"))?;
        let mut url = format!("{}{pkey}", self.url);
        if let Some(t) = self.token() {
            url.push_str(if url.contains('?') { "&" } else { "?" });
            url.push_str(&format!("X-Plex-Token={}", media_source::urlencode(&t)));
        }
        let mime = part["container"]
            .as_str()
            .or(m["Media"][0]["container"].as_str())
            .and_then(|c| mime_guess::from_ext(c).first())
            .map(|m| m.essence_str().to_owned());
        Ok(Resolved { url, mime_type: mime, title: m["title"].as_str().map(str::to_owned), thumbnail: None })
    }

    // ------------------------------------------------------------ control

    fn player_for(&self, entity_id: &str) -> Result<(String, Option<Value>)> {
        let players = self.players.lock();
        let (pid, p) = players.iter().find(|(_, p)| p.entity_id == entity_id).ok_or_else(|| anyhow!("{entity_id} is not a Plex player"))?;
        Ok((pid.clone(), p.session.clone()))
    }

    /// `/player/<path>` relayed by the server to the player.
    async fn player_cmd(&self, pid: &str, path: &str, params: &[(&str, String)], kind: &str) -> Result<()> {
        let cid = self.command_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut q: Vec<(String, String)> = params.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
        q.push(("type".into(), kind.into()));
        q.push(("commandID".into(), cid.to_string()));
        let qs = q.iter().map(|(k, v)| format!("{k}={}", media_source::urlencode(v))).collect::<Vec<_>>().join("&");
        let req = self.http.get(format!("{}/player/{path}?{qs}", self.url)).header("X-Plex-Target-Client-Identifier", pid);
        self.send(req).await.map_err(|e| anyhow!("the Plex server could not reach the player: {e:#}"))?;
        Ok(())
    }

    fn rating_key_from(&self, id: &str) -> Result<String> {
        let id = id.trim();
        let prefix = format!("{}{}/", media_source::PREFIX, self.provider_id);
        let k = id.strip_prefix(&prefix).unwrap_or(id).trim_start_matches("/library/metadata/");
        if is_rating_key(k) {
            return Ok(k.to_owned());
        }
        bail!("Plex players can only play items from the Plex library (browse the player to pick one)")
    }

    async fn media(&self, entity_id: &str, service: &str, data: &Map<String, Value>) -> Result<Value> {
        if service == "browse_media" {
            let id = data.get("media_content_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && *s != "root").unwrap_or("");
            let node = self.browse(id, true).await?;
            return Ok(media_source::browse_response(entity_id, &node));
        }
        let (pid, session) = self.player_for(entity_id)?;
        let kind = match session.as_ref().and_then(|s| s["type"].as_str()) {
            Some("track") => "music",
            Some("photo") => "photo",
            _ => "video",
        };
        let n = |k: &str| data.get(k).and_then(num);
        match service {
            "media_play" => self.player_cmd(&pid, "playback/play", &[], kind).await?,
            "media_pause" => self.player_cmd(&pid, "playback/pause", &[], kind).await?,
            "media_play_pause" => {
                let paused = session.as_ref().is_some_and(|s| s["Player"]["state"] == "paused");
                self.player_cmd(&pid, if paused { "playback/play" } else { "playback/pause" }, &[], kind).await?
            }
            "media_stop" => self.player_cmd(&pid, "playback/stop", &[], kind).await?,
            "media_next_track" => self.player_cmd(&pid, "playback/skipNext", &[], kind).await?,
            "media_previous_track" => self.player_cmd(&pid, "playback/skipPrevious", &[], kind).await?,
            "media_seek" => {
                let p = n("seek_position").ok_or_else(|| anyhow!("seek_position (seconds) is required"))?;
                self.player_cmd(&pid, "playback/seekTo", &[("offset", ((p.max(0.0) * 1000.0) as i64).to_string())], kind).await?
            }
            "volume_set" => {
                let v = n("volume_level").ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                self.player_cmd(&pid, "playback/setParameters", &[("volume", ((v.clamp(0.0, 1.0) * 100.0).round() as i64).to_string())], kind).await?
            }
            "play_media" => {
                let id = data.get("media_content_id").and_then(Value::as_str).ok_or_else(|| anyhow!("media_content_id is required"))?;
                let key = self.rating_key_from(id)?;
                let server = self.machine_id.lock().clone().ok_or_else(|| anyhow!("the Plex server is not connected"))?;
                let u = url::Url::parse(&self.url)?;
                let ctype = data.get("media_content_type").and_then(Value::as_str).unwrap_or("");
                let kind = if matches!(ctype, "music" | "track" | "album" | "artist" | "audio") { "music" } else { kind };
                let mut p = vec![
                    ("key", format!("/library/metadata/{key}")),
                    ("machineIdentifier", server),
                    ("address", u.host_str().unwrap_or_default().to_owned()),
                    ("port", u.port_or_known_default().unwrap_or(32400).to_string()),
                    ("protocol", u.scheme().to_owned()),
                    ("offset", "0".into()),
                ];
                if let Some(t) = self.token() {
                    // Sent to our own server, which hands it to the player so it can stream.
                    p.push(("token", t));
                }
                self.player_cmd(&pid, "playback/playMedia", &p, kind).await?
            }
            other => bail!("media_player.{other} is not supported by Plex players"),
        }
        self.wake.notify_one();
        Ok(Value::Null)
    }
}

struct Owner(Arc<Server>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{OWNER_PREFIX}{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        if call.domain != "media_player" {
            bail!("{}.{} not supported", call.domain, call.service);
        }
        let mut out = Map::new();
        for id in &call.entity_ids {
            let r = self.0.media(id, &call.service, &call.data).await?;
            out.insert(id.clone(), r);
        }
        Ok(if out.len() == 1 { out.into_iter().next().map(|(_, v)| v).unwrap_or(Value::Null) } else { Value::Object(out) })
    }
}

struct Library(Arc<Server>);

#[async_trait]
impl Provider for Library {
    fn id(&self) -> String {
        self.0.provider_id.clone()
    }
    fn title(&self) -> String {
        format!("Plex: {}", self.0.name)
    }
    async fn browse(&self, _hub: &Arc<Hub>, path: &str) -> Result<BrowseMedia> {
        if self.0.token().is_none() {
            bail!("Plex is waiting for sign-in");
        }
        self.0.browse(path, false).await
    }
    async fn resolve(&self, _hub: &Arc<Hub>, path: &str, _toward: Option<IpAddr>) -> Result<Resolved> {
        self.0.resolve_item(path).await
    }
}

const META: Meta = Meta::new(DOMAIN, "Plex Media Server", "Plex Media Server: now-playing sessions as media players (remote control where the player allows it), library browsing (media source) and library sizes. Leave the token empty to sign in with plex.tv (a notification shows the link).");

#[async_trait]
impl Integration for Plex {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::MdnsMatcher;
        let mdns = vec![MdnsMatcher {
            service_type: "_plexmediasvr._tcp".into(),
            title: Some("Plex ({name})".into()),
            prefill: [("url".to_owned(), "http://{host}:{port}".to_owned())].into_iter().collect(),
            ..Default::default()
        }];
        crate::discovery::Matchers { mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": { "type": "string", "title": "Server URL", "format": "uri", "examples": ["http://192.168.1.10:32400"] },
                "token": { "type": "string", "title": "Plex token", "format": "password", "description": "Leave empty to sign in with plex.tv after Add (follow the link in the notification)." },
                "verify_ssl": { "type": "boolean", "title": "Verify the TLS certificate (https)", "default": true },
                "name": { "type": "string", "title": "Name (default: entry title)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let url = shared::clean_url(&ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?)?;
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let token = ctx.opt_str("token");
        #[cfg(test)]
        let (plex_tv, poll, pin_every) = (
            ctx.opt_str("_test_plex_tv").unwrap_or_else(|| PLEX_TV.into()),
            ctx.opt_f64("_test_poll_ms").map(|m| Duration::from_millis(m as u64)).unwrap_or(Duration::from_secs(5)),
            ctx.opt_f64("_test_poll_ms").map(|m| Duration::from_millis(m as u64)).unwrap_or(Duration::from_secs(2)),
        );
        #[cfg(not(test))]
        let (plex_tv, poll, pin_every) = (PLEX_TV.to_owned(), Duration::from_secs(5), Duration::from_secs(2));
        let srv = Arc::new(Server {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            provider_id: format!("{DOMAIN}/{}", slugify(&name)),
            name: name.clone(),
            url: url.clone(),
            token: Mutex::new(token.clone()),
            client_id: client_identifier(&ctx.entry.entry_id),
            http: shared::http_client(ctx.opt_bool("verify_ssl") == Some(false)),
            plex_tv,
            poll,
            pin_every,
            machine_id: Mutex::new(None),
            device: Mutex::new(None),
            players: Mutex::new(HashMap::new()),
            sections: Mutex::new(HashMap::new()),
            pos: Mutex::new(HashMap::new()),
            thumbs: ProxyCache::default(),
            tracked: Tracked::new(ctx.hub.clone(), DOMAIN),
            command_id: AtomicU64::new(0),
            wake: Notify::new(),
        });
        let pin = match token {
            Some(_) => {
                // Check the server + token now so a typo fails the config flow.
                srv.identify().await.map_err(|e| anyhow!("cannot connect to Plex at {url}: {e:#}"))?;
                srv.get("/library/sections").await.map_err(|e| anyhow!("Plex at {url}: {e:#}"))?;
                None
            }
            None => {
                let (id, code) =
                    srv.create_pin().await.map_err(|e| anyhow!("cannot reach plex.tv to start the sign-in ({e:#}); enter a Plex token instead"))?;
                let link = auth_link(&srv.client_id, &code);
                ctx.hub.notify_msg(
                    crate::i18n::Msg::new("integrations.plex.sign_in.title"),
                    crate::i18n::Msg::new("integrations.plex.sign_in.message").p("link", link.clone()).p("name", name.clone()),
                );
                tracing::info!("plex {name}: waiting for plex.tv sign-in (see notification)");
                Some(id)
            }
        };
        let provider = media_source::register(&ctx.hub, Arc::new(Library(srv.clone())));
        let guard = TrackedGuard(srv.tracked.clone());
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let _keep = (guard, provider);
            if let Some(id) = pin {
                if !srv.wait_for_pin(id).await {
                    tracing::warn!("plex {}: plex.tv sign-in timed out", srv.name);
                    hub.notify_msg(
                        crate::i18n::Msg::new("integrations.plex.sign_in.title"),
                        crate::i18n::Msg::new("integrations.plex.sign_in_timeout.message").p("name", srv.name.clone()),
                    );
                    futures::future::pending::<()>().await;
                }
            }
            srv.run().await;
        });
        Ok(())
    }
}
