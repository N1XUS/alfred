//! Jellyfin (HA `jellyfin`): media server REST API with an API key.
//!
//! - Options: `url`, `api_key` (secret), optional `user` (name or id; default
//!   the first administrator). Setup checks `/System/Info` and fails with a
//!   clear message on a bad key / unreachable server.
//! - Auth: `Authorization: MediaBrowser Token="…", Client="Alfred", …` header
//!   (the key never appears in logged URLs or in artwork URLs sent to the
//!   browser: artwork goes through `media_source::proxy_url`).
//! - Sessions (`/Sessions`, polled every 5 s): one `media_player` per remote-
//!   controllable client, named "<Client> (<DeviceName>)", created on the fly
//!   (keyed by DeviceId) and unavailable while the client is gone. Control:
//!   `/Sessions/{id}/Playing/*`, `/Sessions/{id}/Command/*`, play_media with
//!   `PlayNow` for library item ids (from browse) and this server's
//!   media-source ids.
//! - Library: media source `jellyfin/<name slug>` (views → folders → items;
//!   playable items resolve to a stream URL) and `browse_media` on each
//!   session player with the same tree.
//! - Sensors: library counts (`/Items/Counts`) every 5 minutes.

pub(crate) mod shared;
#[cfg(test)]
mod tests;

use super::media_source::{self, BrowseMedia, Provider, Resolved};
use super::{Integration, Meta, SetupCtx};
use crate::core::features::media_player as mf;
use crate::core::registry::Device;
use crate::core::{slugify, Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNKNOWN};
use crate::flows::{schema_with_defaults, sub_schema, FlowCtx, FlowResult};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use shared::{DownLog, Position, ProxyCache, Tracked, TrackedGuard};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub const DOMAIN: &str = "jellyfin";
const OWNER_PREFIX: &str = "jellyfin:";
const TICKS: f64 = 10_000_000.0;
const COUNTS_EVERY: Duration = Duration::from_secs(300);
/// (key, label, /Items/Counts field, icon)
pub const COUNTS: [(&str, &str, &str, &str); 5] = [
    ("movies", "Movies", "MovieCount", "mdi:movie"),
    ("series", "Series", "SeriesCount", "mdi:television-classic"),
    ("episodes", "Episodes", "EpisodeCount", "mdi:television-play"),
    ("songs", "Songs", "SongCount", "mdi:music-note"),
    ("albums", "Albums", "AlbumCount", "mdi:album"),
];

pub struct Jellyfin;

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
    api_key: String,
    device_id: String,
    user_id: String,
    http: reqwest::Client,
    poll: Duration,
    /// DeviceId → player.
    players: Mutex<HashMap<String, Player>>,
    pos: Mutex<HashMap<String, Position>>,
    thumbs: ProxyCache,
    tracked: Arc<Tracked>,
    sensors: Vec<(usize, String)>,
    wake: Notify,
}

/// `Authorization` header value.
pub fn auth_header(api_key: &str, device_id: &str) -> String {
    format!("MediaBrowser Token=\"{api_key}\", Client=\"Alfred\", Device=\"Alfred\", DeviceId=\"{device_id}\", Version=\"1\"")
}

/// Jellyfin item type → HA media content type.
pub fn content_type(ty: &str) -> &'static str {
    match ty {
        "Movie" => "movie",
        "Episode" => "episode",
        "Series" => "tvshow",
        "Season" => "season",
        "Audio" | "AudioBook" => "music",
        "MusicAlbum" => "album",
        "MusicArtist" => "artist",
        "Playlist" => "playlist",
        "TvChannel" => "channel",
        "Photo" => "image",
        "MusicVideo" | "Video" | "Trailer" => "video",
        _ => "video",
    }
}

/// Jellyfin item type → HA media class.
pub fn media_class(ty: &str, collection: Option<&str>) -> &'static str {
    match ty {
        "Movie" => "movie",
        "Series" => "tv_show",
        "Season" => "season",
        "Episode" => "episode",
        "MusicAlbum" => "album",
        "MusicArtist" => "artist",
        "Audio" | "AudioBook" => "track",
        "Playlist" => "playlist",
        "TvChannel" => "channel",
        "Photo" => "image",
        "MusicVideo" | "Video" | "Trailer" => "video",
        "CollectionFolder" | "UserView" => match collection {
            Some("movies") => "movie",
            Some("tvshows") => "tv_show",
            Some("music") => "music",
            Some("playlists") => "playlist",
            _ => "directory",
        },
        _ => "directory",
    }
}

/// Item ids are 32 hex digits (or a dashed GUID).
pub fn is_item_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Session JSON → (state, attributes without picture/position, position s, picture item id).
pub fn session_attrs(s: &Value) -> (String, Attributes, Option<f64>, Option<String>) {
    let item = &s["NowPlayingItem"];
    let ps = &s["PlayState"];
    let mut a = Attributes::new();
    let mut features = mf::PAUSE | mf::PLAY | mf::STOP | mf::SEEK | mf::NEXT_TRACK | mf::PREVIOUS_TRACK | mf::PLAY_MEDIA | mf::BROWSE_MEDIA;
    let cmds: Vec<&str> = s["Capabilities"]["SupportedCommands"].as_array().map(|v| v.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if cmds.contains(&"SetVolume") {
        features |= mf::VOLUME_SET;
    }
    if cmds.contains(&"Mute") || cmds.contains(&"ToggleMute") {
        features |= mf::VOLUME_MUTE;
    }
    a.insert("supported_features".into(), json!(features));
    if let Some(c) = s["Client"].as_str() {
        a.insert("app_name".into(), json!(c));
    }
    if let Some(u) = s["UserName"].as_str() {
        a.insert("user".into(), json!(u));
    }
    if let Some(v) = ps["VolumeLevel"].as_f64() {
        a.insert("volume_level".into(), json!((v / 100.0).clamp(0.0, 1.0)));
    }
    if let Some(m) = ps["IsMuted"].as_bool() {
        a.insert("is_volume_muted".into(), json!(m));
    }
    if !item.is_object() {
        return ("idle".into(), a, None, None);
    }
    let state = if ps["IsPaused"].as_bool().unwrap_or(false) { "paused" } else { "playing" };
    let ty = item["Type"].as_str().unwrap_or("");
    let mut put = |k: &str, v: Value| {
        if !v.is_null() {
            a.insert(k.into(), v);
        }
    };
    put("media_content_id", item["Id"].clone());
    put("media_content_type", json!(content_type(ty)));
    put("media_title", item["Name"].clone());
    let artists: Vec<&str> = item["Artists"].as_array().map(|v| v.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !artists.is_empty() {
        put("media_artist", json!(artists.join(", ")));
    } else {
        put("media_artist", item["AlbumArtist"].clone());
    }
    put("media_album_name", item["Album"].clone());
    put("media_album_artist", item["AlbumArtist"].clone());
    put("media_series_title", item["SeriesName"].clone());
    if ty == "Episode" {
        put("media_season", item["ParentIndexNumber"].clone());
        put("media_episode", item["IndexNumber"].clone());
    } else if ty == "Audio" {
        put("media_track", item["IndexNumber"].clone());
    }
    if let Some(t) = item["RunTimeTicks"].as_f64() {
        put("media_duration", json!((t / TICKS).round()));
    }
    let pos = ps["PositionTicks"].as_f64().map(|t| t / TICKS);
    let img = if item["ImageTags"]["Primary"].is_string() {
        item["Id"].as_str()
    } else {
        item["AlbumId"]
            .as_str()
            .filter(|_| item["AlbumPrimaryImageTag"].is_string())
            .or_else(|| item["SeriesId"].as_str().filter(|_| item["SeriesPrimaryImageTag"].is_string()))
            .or_else(|| item["ParentThumbItemId"].as_str())
    };
    (state.into(), a, pos, img.map(str::to_owned))
}

/// Sessions worth a player: remote-controllable, not ourselves.
pub fn controllable<'a>(sessions: &'a Value, own_device_id: &str) -> Vec<&'a Value> {
    sessions
        .as_array()
        .map(|v| {
            v.iter()
                .filter(|s| {
                    s["SupportsRemoteControl"].as_bool() == Some(true) && s["DeviceId"].as_str().is_some_and(|d| d != own_device_id) && s["Id"].is_string()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Pick the user: by name (case-insensitive) or id; default the first administrator.
pub fn pick_user(users: &Value, wanted: Option<&str>) -> Result<(String, String)> {
    let list = users.as_array().ok_or_else(|| anyhow!("unexpected /Users response"))?;
    let found = match wanted {
        Some(w) => list
            .iter()
            .find(|u| u["Name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(w)) || u["Id"].as_str() == Some(w))
            .ok_or_else(|| anyhow!("Jellyfin user '{w}' not found"))?,
        None => list
            .iter()
            .find(|u| u["Policy"]["IsAdministrator"].as_bool() == Some(true))
            .or_else(|| list.first())
            .ok_or_else(|| anyhow!("the Jellyfin server has no users"))?,
    };
    let id = found["Id"].as_str().ok_or_else(|| anyhow!("user without id"))?;
    Ok((id.to_owned(), found["Name"].as_str().unwrap_or("").to_owned()))
}

/// Why the setup flow could not talk to the server.
enum Probe {
    KeyRejected,
    Failed(String),
}

/// `/System/Info` and `/Users` with `api_key` (setup flow).
async fn probe(url: &str, api_key: &str) -> std::result::Result<(Value, Value), Probe> {
    let http = shared::http_client(false);
    let auth = auth_header(api_key, "alfred-setup");
    let mut out = Vec::new();
    for path in ["/System/Info", "/Users"] {
        let r = http
            .get(format!("{url}{path}"))
            .header("Authorization", &auth)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| Probe::Failed(shared::http_error(&e)))?;
        match r.status().as_u16() {
            401 | 403 => return Err(Probe::KeyRejected),
            s if !(200..300).contains(&s) => return Err(Probe::Failed(format!("HTTP {s}"))),
            _ => out.push(r.json::<Value>().await.map_err(|_| Probe::Failed("invalid JSON from Jellyfin".into()))?),
        }
    }
    let users = out.pop().unwrap_or_default();
    Ok((out.pop().unwrap_or_default(), users))
}

/// Setup flow, step `user`: server address and API key.
fn server_form(ctx: &FlowCtx, values: &Map<String, Value>) -> FlowResult {
    let schema = sub_schema(&Jellyfin.config_schema(), &["url".into(), "api_key".into(), "name".into()]);
    let mut prefill = ctx.discovery.clone();
    prefill.extend(values.iter().filter(|(k, _)| *k != "api_key").map(|(k, v)| (k.clone(), v.clone())));
    prefill.retain(|k, _| k == "url" || k == "name");
    FlowResult::form("user", schema_with_defaults(&schema, &prefill)).steps(2).with_title_msg(Msg::new("flows.step.server"))
}

/// Setup flow, step `account`: whose libraries to browse (servers with more than one user).
fn account_form(ctx: &FlowCtx) -> FlowResult {
    let users = ctx.context.get("users").and_then(Value::as_array).cloned().unwrap_or_default();
    let ids: Vec<Value> = users.iter().map(|u| u["id"].clone()).collect();
    let names: Vec<Value> = users.iter().map(|u| u["name"].clone()).collect();
    let default = users.iter().find(|u| u["admin"] == true).or(users.first()).map(|u| u["id"].clone()).unwrap_or(Value::Null);
    let schema = json!({ "type": "object", "required": ["user"], "properties": {
        "user": { "type": "string", "title": "User", "enum": ids, "enumNames": names, "default": default } } });
    FlowResult::form("account", schema)
        .last_step()
        .steps(2)
        .with_title_msg(Msg::new("flows.jellyfin.pick_user"))
        .with_msg(Msg::new("flows.jellyfin.pick_user_hint").p("server", ctx.ctx_str("server").unwrap_or_default()))
}

/// The entry from the flow's context (+ the picked user).
fn jellyfin_entry(ctx: &FlowCtx, user: Option<String>) -> FlowResult {
    let mut data = Map::new();
    for k in ["url", "api_key", "name"] {
        if let Some(v) = ctx.ctx_str(k) {
            data.insert(k.into(), json!(v));
        }
    }
    if let Some(u) = user {
        data.insert("user".into(), json!(u));
    }
    FlowResult::create(ctx.ctx_str("name").or_else(|| ctx.ctx_str("server")).unwrap_or_else(|| "Jellyfin".into()), data)
}

impl Server {
    fn auth(&self) -> String {
        auth_header(&self.api_key, &self.device_id)
    }

    fn image_url(&self, item_id: &str) -> String {
        format!("{}/Items/{item_id}/Images/Primary?maxHeight=480", self.url)
    }

    fn image_headers(&self) -> Vec<(String, String)> {
        vec![("Authorization".into(), self.auth())]
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let r =
            req.header("Authorization", self.auth()).header("Accept", "application/json").send().await.map_err(|e| anyhow!("{}", shared::http_error(&e)))?;
        match r.status().as_u16() {
            401 | 403 => bail!("the Jellyfin server rejected the API key (HTTP {})", r.status().as_u16()),
            s if !(200..300).contains(&s) => bail!("HTTP {s}"),
            _ => Ok(r),
        }
    }

    async fn get(&self, path_q: &str) -> Result<Value> {
        let r = self.send(self.http.get(format!("{}{path_q}", self.url))).await?;
        r.json().await.map_err(|_| anyhow!("invalid JSON from Jellyfin"))
    }

    async fn post(&self, path_q: &str, body: Option<Value>) -> Result<()> {
        let mut req = self.http.post(format!("{}{path_q}", self.url));
        req = match body {
            Some(b) => req.json(&b),
            None => req.header("Content-Length", "0"),
        };
        self.send(req).await?;
        Ok(())
    }

    // ------------------------------------------------------------ sessions

    fn player_entity(self: &Arc<Self>, s: &Value) -> String {
        let dev = s["DeviceId"].as_str().unwrap_or_default().to_owned();
        if let Some(p) = self.players.lock().get(&dev) {
            return p.entity_id.clone();
        }
        let client = s["Client"].as_str().unwrap_or("Jellyfin");
        let dname = s["DeviceName"].as_str().unwrap_or("client");
        let name = format!("{client} ({dname})");
        let device = Device {
            id: format!("{DOMAIN}_{}", slugify(&format!("{}_{dev}", self.entry_id))),
            name: dname.to_owned(),
            manufacturer: Some("Jellyfin".into()),
            model: Some(client.to_owned()),
            sw_version: s["ApplicationVersion"].as_str().map(str::to_owned),
            identifiers: vec![dev.clone()],
            ..Default::default()
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(self.clone()));
        let id = self.tracked.register(&format!("{}:session:{dev}", self.entry_id), "media_player", &name, Some(device), Some(owner));
        self.players.lock().insert(dev, Player { entity_id: id.clone(), name, session: None });
        id
    }

    fn publish(&self, dev: &str) {
        let Some((id, name, s)) = self.players.lock().get(dev).map(|p| (p.entity_id.clone(), p.name.clone(), p.session.clone())) else { return };
        let Some(s) = s else {
            self.tracked.set_unavailable(&id);
            return;
        };
        let (state, mut a, pos, img) = session_attrs(&s);
        a.insert("friendly_name".into(), json!(name));
        let (p, at) = self.pos.lock().entry(id.clone()).or_default().update(pos, state == "playing");
        if let (Some(p), Some(at)) = (p, at) {
            a.insert("media_position".into(), json!(p));
            a.insert("media_position_updated_at".into(), json!(at));
        }
        if let Some(img) = img {
            if let Some(u) = self.thumbs.get(&self.image_url(&img), || self.image_headers()) {
                a.insert("entity_picture".into(), json!(u));
            }
        }
        self.hub.set_state(&id, &state, a, Context::new());
    }

    async fn poll_sessions(self: &Arc<Self>) -> Result<()> {
        let v = self.get("/Sessions").await?;
        let mut seen = HashSet::new();
        for s in controllable(&v, &self.device_id) {
            let dev = s["DeviceId"].as_str().unwrap_or_default().to_owned();
            self.player_entity(s);
            if let Some(p) = self.players.lock().get_mut(&dev) {
                p.session = Some(s.clone());
            }
            self.publish(&dev);
            seen.insert(dev);
        }
        let gone: Vec<String> = self
            .players
            .lock()
            .iter_mut()
            .filter(|(d, p)| !seen.contains(*d) && p.session.is_some())
            .map(|(d, p)| {
                p.session = None;
                d.clone()
            })
            .collect();
        for d in gone {
            self.publish(&d);
        }
        Ok(())
    }

    fn all_unavailable(&self) {
        let devs: Vec<String> = self
            .players
            .lock()
            .iter_mut()
            .map(|(d, p)| {
                p.session = None;
                d.clone()
            })
            .collect();
        for d in devs {
            self.publish(&d);
        }
        for (_, id) in &self.sensors {
            shared::set_unavailable(&self.hub, id);
        }
    }

    async fn update_counts(&self) -> Result<()> {
        let c = self.get(&format!("/Items/Counts?UserId={}", self.user_id)).await?;
        for (i, id) in &self.sensors {
            let (_, label, field, icon) = COUNTS[*i];
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} {label}", self.name)));
            a.insert("state_class".into(), json!("measurement"));
            a.insert("icon".into(), json!(icon));
            let st = c[field].as_i64().map(|n| n.to_string()).unwrap_or_else(|| STATE_UNKNOWN.into());
            self.hub.set_state(id, &st, a, Context::new());
        }
        Ok(())
    }

    async fn run(self: Arc<Self>, guard: TrackedGuard, provider: media_source::ProviderGuard) {
        let _keep = (guard, provider);
        let mut down = DownLog::default();
        let mut backoff = super::tvcommon::Backoff::default();
        let mut counts_at: Option<Instant> = None;
        let what = format!("jellyfin {}", self.name);
        loop {
            let delay = match self.poll_sessions().await {
                Ok(()) => {
                    down.ok(&what);
                    backoff.reset();
                    if counts_at.is_none_or(|t| t.elapsed() >= COUNTS_EVERY) {
                        match self.update_counts().await {
                            Ok(()) => counts_at = Some(Instant::now()),
                            Err(e) => tracing::debug!("{what}: library counts: {e:#}"),
                        }
                    }
                    self.poll
                }
                Err(e) => {
                    down.fail(&what, &format!("{e:#}"));
                    self.all_unavailable();
                    counts_at = None;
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

    fn item_node(&self, it: &Value, session: bool) -> Option<BrowseMedia> {
        let id = it["Id"].as_str()?;
        let ty = it["Type"].as_str().unwrap_or("");
        let folder = it["IsFolder"].as_bool().unwrap_or(false);
        let class = media_class(ty, it["CollectionType"].as_str());
        let mut title = it["Name"].as_str().unwrap_or(id).to_owned();
        if matches!(ty, "Episode" | "Audio") {
            if let Some(n) = it["IndexNumber"].as_i64() {
                title = format!("{n}. {title}");
            }
        }
        let playable = if session {
            !folder || matches!(ty, "MusicAlbum" | "Playlist" | "Season" | "Series" | "BoxSet" | "MusicArtist")
        } else {
            !folder && matches!(it["MediaType"].as_str(), Some("Audio" | "Video"))
        };
        let cid = if session { id.to_owned() } else { media_source::source_id(&self.provider_id, id) };
        let ctype = if folder { "directory" } else { content_type(ty) };
        let thumb = it["ImageTags"]["Primary"].is_string().then(|| media_source::proxy_url(&self.image_url(id), self.image_headers())).flatten();
        Some(
            BrowseMedia {
                title,
                media_class: class.into(),
                media_content_id: cid,
                media_content_type: ctype.into(),
                can_play: playable,
                can_expand: folder,
                ..Default::default()
            }
            .thumb(thumb),
        )
    }

    /// Library tree: `None` = the user's views, else the children of an item.
    async fn browse(&self, item: Option<&str>, session: bool) -> Result<BrowseMedia> {
        let uid = &self.user_id;
        let Some(item) = item else {
            let v = self.get(&format!("/Users/{uid}/Views")).await?;
            let kids = v["Items"].as_array().map(|a| a.iter().filter_map(|i| self.item_node(i, session)).collect()).unwrap_or_default();
            let id = if session { "root".to_owned() } else { media_source::source_id(&self.provider_id, "") };
            return Ok(BrowseMedia::dir(self.name.clone(), id, "library").with_children(kids));
        };
        if !is_item_id(item) {
            bail!("unknown Jellyfin item '{item}'");
        }
        let q = format!("/Users/{uid}/Items?ParentId={item}&SortBy=ParentIndexNumber,IndexNumber,SortName&SortOrder=Ascending&Fields=PrimaryImageAspectRatio,MediaSources&Limit={}", media_source::MAX_CHILDREN + 1);
        let me_q = format!("/Users/{uid}/Items/{item}");
        let (me, kids) = tokio::join!(self.get(&me_q), self.get(&q));
        let me = me?;
        let kids = kids?;
        let mut node = self.item_node(&me, session).ok_or_else(|| anyhow!("unknown Jellyfin item"))?;
        node.can_expand = true;
        let children: Vec<BrowseMedia> = kids["Items"].as_array().map(|a| a.iter().filter_map(|i| self.item_node(i, session)).collect()).unwrap_or_default();
        let total = kids["TotalRecordCount"].as_u64().unwrap_or(0) as usize;
        let mut node = node.with_children(children);
        let shown = node.children.as_ref().map_or(0, Vec::len) + node.not_shown as usize;
        if total > shown {
            node.not_shown += (total - shown) as u32;
        }
        Ok(node)
    }

    /// A playable item → stream URL. The URL carries the API key because the
    /// target is a LAN device that cannot send headers (HA does the same);
    /// it is never logged and not shown in the UI.
    async fn resolve_item(&self, item: &str) -> Result<Resolved> {
        if !is_item_id(item) {
            bail!("unknown Jellyfin item '{item}'");
        }
        let it = self.get(&format!("/Users/{}/Items/{item}", self.user_id)).await?;
        let title = it["Name"].as_str().map(str::to_owned);
        let key = media_source::urlencode(&self.api_key);
        match it["MediaType"].as_str() {
            Some("Audio") => Ok(Resolved {
                url: format!("{}/Audio/{item}/universal?UserId={}&DeviceId={}&api_key={key}&Container=opus,webm|opus,mp3,aac,m4a|aac,m4b|aac,flac,webma,webm|webma,wav,ogg&TranscodingContainer=mp3&TranscodingProtocol=http&AudioCodec=mp3&MaxStreamingBitrate=140000000", self.url, self.user_id, self.device_id),
                mime_type: None,
                title,
                thumbnail: None,
            }),
            Some("Video") => {
                let mime = it["Container"].as_str().and_then(|c| c.split(',').next()).and_then(|c| mime_guess::from_ext(c).first()).map(|m| m.essence_str().to_owned());
                Ok(Resolved { url: format!("{}/Items/{item}/Download?api_key={key}", self.url), mime_type: mime, title, thumbnail: None })
            }
            _ => bail!("this Jellyfin item is not playable"),
        }
    }

    // ------------------------------------------------------------ control

    fn session_for(&self, entity_id: &str) -> Result<(String, Value)> {
        let players = self.players.lock();
        let p = players.values().find(|p| p.entity_id == entity_id).ok_or_else(|| anyhow!("{entity_id} is not a Jellyfin player"))?;
        let s = p.session.clone().ok_or_else(|| anyhow!("{entity_id} is not connected"))?;
        Ok((s["Id"].as_str().unwrap_or_default().to_owned(), s))
    }

    /// media_content_id → library item id (plain ids from browse, or this
    /// server's media-source ids).
    fn item_from_id(&self, id: &str) -> Result<String> {
        let id = id.trim();
        let prefix = format!("{}{}/", media_source::PREFIX, self.provider_id);
        let item = id.strip_prefix(&prefix).unwrap_or(id);
        if is_item_id(item) {
            return Ok(item.to_owned());
        }
        bail!("Jellyfin clients can only play items from the Jellyfin library (browse the player to pick one)")
    }

    async fn media(&self, entity_id: &str, service: &str, data: &Map<String, Value>) -> Result<Value> {
        if service == "browse_media" {
            let id = data.get("media_content_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && *s != "root");
            let node = self.browse(id, true).await?;
            return Ok(media_source::browse_response(entity_id, &node));
        }
        let (sid, s) = self.session_for(entity_id)?;
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let playing = |name: &str| format!("/Sessions/{sid}/Playing/{name}");
        match service {
            "media_play" => self.post(&playing("Unpause"), None).await?,
            "media_pause" => self.post(&playing("Pause"), None).await?,
            "media_play_pause" => self.post(&playing("PlayPause"), None).await?,
            "media_stop" => self.post(&playing("Stop"), None).await?,
            "media_next_track" => self.post(&playing("NextTrack"), None).await?,
            "media_previous_track" => self.post(&playing("PreviousTrack"), None).await?,
            "media_seek" => {
                let p = num("seek_position").ok_or_else(|| anyhow!("seek_position (seconds) is required"))?;
                self.post(&format!("{}?seekPositionTicks={}", playing("Seek"), (p.max(0.0) * TICKS) as i64), None).await?;
            }
            "volume_set" => {
                let v = num("volume_level").ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                let pct = (v.clamp(0.0, 1.0) * 100.0).round() as i64;
                self.post(&format!("/Sessions/{sid}/Command"), Some(json!({"Name": "SetVolume", "Arguments": {"Volume": pct.to_string()}}))).await?;
            }
            "volume_mute" => {
                let m = data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?;
                self.post(&format!("/Sessions/{sid}/Command/{}", if m { "Mute" } else { "Unmute" }), None).await?;
            }
            "play_media" => {
                let id = data.get("media_content_id").and_then(Value::as_str).ok_or_else(|| anyhow!("media_content_id is required"))?;
                let item = self.item_from_id(id)?;
                let cmd = match data.get("enqueue").and_then(Value::as_str) {
                    Some("add") => "PlayLast",
                    Some("next") => "PlayNext",
                    _ => "PlayNow",
                };
                self.post(&format!("/Sessions/{sid}/Playing?playCommand={cmd}&itemIds={item}"), None).await?;
            }
            other => bail!("media_player.{other} is not supported by {}", s["Client"].as_str().unwrap_or("this Jellyfin client")),
        }
        // Refresh soon so the state follows the command.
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
        format!("Jellyfin: {}", self.0.name)
    }
    async fn browse(&self, _hub: &Arc<Hub>, path: &str) -> Result<BrowseMedia> {
        self.0.browse(Some(path).filter(|p| !p.is_empty()), false).await
    }
    async fn resolve(&self, _hub: &Arc<Hub>, path: &str, _toward: Option<IpAddr>) -> Result<Resolved> {
        self.0.resolve_item(path).await
    }
}

fn poll_interval(_ctx: &SetupCtx) -> Duration {
    #[cfg(test)]
    if let Some(ms) = _ctx.opt_f64("_test_poll_ms") {
        return Duration::from_millis(ms as u64);
    }
    Duration::from_secs(5)
}

const META: Meta = Meta::new(DOMAIN, "Jellyfin", "Jellyfin media server: remote control of client sessions, library browsing (media source) and library counts. Create an API key in the Jellyfin dashboard (Administration → API Keys).");

#[async_trait]
impl Integration for Jellyfin {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_flow(&self) -> bool {
        true
    }

    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        match (step_id, input) {
            ("user", None) => Ok(server_form(ctx, &Map::new())),
            ("user", Some(input)) => {
                let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
                let Ok(url) = shared::clean_url(&s("url").unwrap_or_default()) else {
                    return Ok(server_form(ctx, &input).with_error_msg("url", Msg::new("flows.jellyfin.url_invalid")));
                };
                let Some(api_key) = s("api_key") else {
                    return Ok(server_form(ctx, &input).with_error_msg("api_key", Msg::new("flows.error.required").p("field", "api_key")));
                };
                if ctx.existing.iter().any(|e| e.options.get("url").and_then(Value::as_str).is_some_and(|u| u.trim_end_matches('/').eq_ignore_ascii_case(&url)))
                {
                    return Ok(FlowResult::abort("already_configured").with_msg(Msg::new("flows.jellyfin.already_configured").p("url", url)));
                }
                let (info, users) = match probe(&url, &api_key).await {
                    Ok(r) => r,
                    Err(Probe::KeyRejected) => return Ok(server_form(ctx, &input).with_error_msg("api_key", Msg::new("flows.jellyfin.key_rejected"))),
                    Err(Probe::Failed(e)) => {
                        return Ok(server_form(ctx, &input).with_error_msg("base", Msg::new("flows.jellyfin.unreachable").p("url", url).p("error", e)))
                    }
                };
                let list: Vec<Value> = users
                    .as_array()
                    .map(|a| a.iter().filter_map(|u| Some(json!({ "id": u["Id"].as_str()?, "name": u["Name"].as_str().unwrap_or("?"), "admin": u["Policy"]["IsAdministrator"].as_bool() == Some(true) }))).collect())
                    .unwrap_or_default();
                if list.is_empty() {
                    return Ok(server_form(ctx, &input).with_error_msg("base", Msg::new("flows.jellyfin.no_users")));
                }
                ctx.context.insert("url".into(), json!(url));
                ctx.context.insert("api_key".into(), json!(api_key));
                ctx.context.insert("server".into(), json!(info["ServerName"].as_str().unwrap_or("Jellyfin")));
                match s("name") {
                    Some(n) => ctx.context.insert("name".into(), json!(n)),
                    None => ctx.context.remove("name"),
                };
                if list.len() == 1 {
                    return Ok(jellyfin_entry(ctx, list[0]["id"].as_str().map(str::to_owned)));
                }
                ctx.context.insert("users".into(), Value::Array(list));
                Ok(account_form(ctx))
            }
            ("account", None) => Ok(account_form(ctx)),
            ("account", Some(input)) => {
                let picked = input.get("user").and_then(Value::as_str).unwrap_or_default();
                let known = ctx.context.get("users").and_then(Value::as_array).is_some_and(|l| l.iter().any(|u| u["id"] == picked));
                if !known {
                    return Ok(account_form(ctx).with_error_msg("user", Msg::new("flows.jellyfin.pick_user_missing")));
                }
                Ok(jellyfin_entry(ctx, Some(picked.to_owned())))
            }
            (s, _) => bail!("unknown step '{s}'"),
        }
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url", "api_key"],
            "properties": {
                "url": { "type": "string", "title": "Server URL", "format": "uri", "examples": ["http://192.168.1.10:8096"] },
                "api_key": { "type": "string", "title": "API key", "format": "password", "description": "Dashboard → API Keys" },
                "user": { "type": "string", "title": "User (name or id)", "description": "Library browsing as this user. Default: the first administrator." },
                "name": { "type": "string", "title": "Name (default: entry title)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let url = shared::clean_url(&ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?)?;
        let api_key = ctx.opt_str("api_key").ok_or_else(|| anyhow!("api_key is required"))?;
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let device_id = format!("alfred-{}", ctx.entry.entry_id);
        let mut srv = Server {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            provider_id: format!("{DOMAIN}/{}", slugify(&name)),
            name: name.clone(),
            url: url.clone(),
            api_key,
            device_id,
            user_id: String::new(),
            http: shared::http_client(false),
            poll: poll_interval(ctx),
            players: Mutex::new(HashMap::new()),
            pos: Mutex::new(HashMap::new()),
            thumbs: ProxyCache::default(),
            tracked: Tracked::new(ctx.hub.clone(), DOMAIN),
            sensors: vec![],
            wake: Notify::new(),
        };
        let info = srv.get("/System/Info").await.map_err(|e| anyhow!("cannot connect to Jellyfin at {url}: {e:#}"))?;
        let users = srv.get("/Users").await.map_err(|e| anyhow!("listing Jellyfin users: {e:#}"))?;
        let (uid, uname) = pick_user(&users, ctx.opt_str("user").as_deref())?;
        srv.user_id = uid;
        tracing::info!(
            "jellyfin {name}: connected to {} {} as {uname}",
            info["ServerName"].as_str().unwrap_or("server"),
            info["Version"].as_str().unwrap_or("")
        );
        let ident = info["Id"].as_str().map(str::to_owned).unwrap_or_else(|| url.clone());
        let device = super::webostv::device_for(DOMAIN, &name, "Jellyfin", Some(format!("Jellyfin Server {}", info["Version"].as_str().unwrap_or(""))), &ident);
        for (i, (key, label, _, icon)) in COUNTS.iter().enumerate() {
            let id = ctx.add_entity(&format!("count_{key}"), "sensor", &format!("{name} {label}"), Some(device.clone()), None, None);
            if ctx.hub.states.get(&id).is_none() {
                let mut a = Attributes::new();
                a.insert("friendly_name".into(), json!(format!("{name} {label}")));
                a.insert("state_class".into(), json!("measurement"));
                a.insert("icon".into(), json!(icon));
                ctx.hub.set_state(&id, STATE_UNKNOWN, a, Context::new());
            }
            srv.sensors.push((i, id));
        }
        let srv = Arc::new(srv);
        let provider = media_source::register(&ctx.hub, Arc::new(Library(srv.clone())));
        let guard = TrackedGuard(srv.tracked.clone());
        ctx.spawn(srv.run(guard, provider));
        Ok(())
    }
}
