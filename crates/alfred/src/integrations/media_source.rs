//! Media sources + the generic media browser (HA `media_source` /
//! `media_player.browse_media`).
//!
//! - [`BrowseMedia`]: the HA-shaped browse tree node (same JSON keys).
//! - Media source ids: `media-source://<provider id>[/<path>]`.
//!   Built-in providers: `media_source/local` (a folder under the data dir,
//!   option `folder`, default `media`) and `tts` (the TTS cache). Integrations
//!   (DLNA media servers, Jellyfin, Plex …) register more with [`register`].
//! - [`resolve`] turns a media id (media-source://…, `/api/…`, http(s)) into a
//!   URL a device on the LAN can fetch: local files and TTS audio get random,
//!   expiring tokens (`/api/media_source/local_file/<token>/<name>`), so no
//!   auth header is needed and URLs are unguessable.
//! - [`proxy_url`]: thumbnails that need credentials (Jellyfin / Plex) or that
//!   live on the LAN are served through `/api/media_source/proxy/<token>`.
//! - [`browse`]: entity browse (the owner handles `media_player.browse_media`)
//!   or media-source browse; a player root gets a "Media sources" child.

use super::{ConfigEntry, Integration, Meta, SetupCtx};
use crate::core::{Context, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub const DOMAIN: &str = "media_source";
pub const PREFIX: &str = "media-source://";
const LOCAL: &str = "media_source/local";
const TTS: &str = "tts";
/// Max children listed for one directory.
pub const MAX_CHILDREN: usize = 500;
const TOKEN_TTL: Duration = Duration::from_secs(6 * 3600);
const MAX_TOKENS: usize = 4000;

/// One node of a media browse tree (HA `BrowseMedia` JSON).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BrowseMedia {
    pub title: String,
    /// directory, music, video, image, playlist, album, artist, track, movie,
    /// tv_show, season, episode, channel, app, podcast, genre, url …
    pub media_class: String,
    pub media_content_id: String,
    pub media_content_type: String,
    pub can_play: bool,
    pub can_expand: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children_media_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<BrowseMedia>>,
    #[serde(default)]
    pub not_shown: u32,
}

impl BrowseMedia {
    /// An expandable directory.
    pub fn dir(title: impl Into<String>, id: impl Into<String>, content_type: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            media_class: "directory".into(),
            media_content_id: id.into(),
            media_content_type: content_type.into(),
            can_expand: true,
            ..Default::default()
        }
    }
    /// A playable leaf.
    pub fn item(title: impl Into<String>, id: impl Into<String>, content_type: impl Into<String>, class: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            media_class: class.into(),
            media_content_id: id.into(),
            media_content_type: content_type.into(),
            can_play: true,
            ..Default::default()
        }
    }
    pub fn class(mut self, c: &str) -> Self {
        self.media_class = c.into();
        self
    }
    pub fn playable(mut self, p: bool) -> Self {
        self.can_play = p;
        self
    }
    pub fn expandable(mut self, e: bool) -> Self {
        self.can_expand = e;
        self
    }
    pub fn thumb(mut self, t: Option<String>) -> Self {
        self.thumbnail = t.filter(|s| !s.is_empty());
        self
    }
    /// Set the children (truncated to [`MAX_CHILDREN`], the rest counted in `not_shown`).
    pub fn with_children(mut self, mut c: Vec<BrowseMedia>) -> Self {
        if c.len() > MAX_CHILDREN {
            self.not_shown += (c.len() - MAX_CHILDREN) as u32;
            c.truncate(MAX_CHILDREN);
        }
        if self.children_media_class.is_none() {
            let first = c.first().map(|x| x.media_class.clone());
            if let Some(f) = first.filter(|f| c.iter().all(|x| &x.media_class == f)) {
                self.children_media_class = Some(f);
            }
        }
        self.children = Some(c);
        self
    }
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// A playable URL for a media id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolved {
    pub url: String,
    pub mime_type: Option<String>,
    pub title: Option<String>,
    pub thumbnail: Option<String>,
}

/// A media source (DLNA server, Jellyfin / Plex library …).
#[async_trait]
pub trait Provider: Send + Sync {
    /// Id after `media-source://`, e.g. `dlna_dms/nas` (no trailing slash).
    fn id(&self) -> String;
    fn title(&self) -> String;
    fn thumbnail(&self) -> Option<String> {
        None
    }
    /// Browse `path` ("" = the provider root). Children ids must be full
    /// `media-source://<id>/…` ids (see [`source_id`]).
    async fn browse(&self, hub: &Arc<Hub>, path: &str) -> Result<BrowseMedia>;
    async fn resolve(&self, hub: &Arc<Hub>, path: &str, toward: Option<IpAddr>) -> Result<Resolved>;
}

type Providers = Vec<(Weak<Hub>, Arc<dyn Provider>)>;
static PROVIDERS: Lazy<Mutex<Providers>> = Lazy::new(Default::default);

/// Keeps a provider registered; dropping it (entry unload) removes it.
pub struct ProviderGuard(Weak<Hub>, String);

impl Drop for ProviderGuard {
    fn drop(&mut self) {
        let mut v = PROVIDERS.lock();
        v.retain(|(h, p)| h.strong_count() > 0 && !(h.ptr_eq(&self.0) && p.id() == self.1));
    }
}

/// Register a provider for `hub`. Keep the guard alive while the entry is loaded
/// (e.g. move it into a task spawned with `ctx.spawn`).
pub fn register(hub: &Arc<Hub>, p: Arc<dyn Provider>) -> ProviderGuard {
    let id = p.id();
    let w = Arc::downgrade(hub);
    let mut v = PROVIDERS.lock();
    v.retain(|(h, x)| h.strong_count() > 0 && !(h.ptr_eq(&w) && x.id() == id));
    v.push((w.clone(), p));
    ProviderGuard(w, id)
}

pub fn providers(hub: &Arc<Hub>) -> Vec<Arc<dyn Provider>> {
    let w = Arc::downgrade(hub);
    let mut v: Vec<Arc<dyn Provider>> = PROVIDERS.lock().iter().filter(|(h, _)| h.ptr_eq(&w)).map(|(_, p)| p.clone()).collect();
    v.sort_by_key(|p| p.title().to_lowercase());
    v
}

/// `media-source://<provider>/<path>`.
pub fn source_id(provider: &str, path: &str) -> String {
    if path.is_empty() {
        format!("{PREFIX}{provider}")
    } else {
        format!("{PREFIX}{provider}/{path}")
    }
}

/// Split a media-source id into (provider id, path) for a set of provider ids.
fn split_source<'a>(rest: &'a str, ids: &[String]) -> Option<(String, &'a str)> {
    ids.iter()
        .filter(|id| rest == id.as_str() || rest.starts_with(&format!("{id}/")))
        .max_by_key(|id| id.len())
        .map(|id| (id.clone(), rest[id.len()..].trim_start_matches('/')))
}

// ---------------------------------------------------------------- URLs + tokens

/// Base URL devices on the LAN reach the hub at (voice settings `internal_url`).
pub fn base_url(hub: &Arc<Hub>, toward: Option<IpAddr>) -> String {
    crate::voice::Voice::get(hub).base_url(toward)
}

#[derive(Clone)]
enum Token {
    File(PathBuf),
    Proxy { url: String, headers: Vec<(String, String)>, reach: crate::net_guard::Reach },
}

static TOKENS: Lazy<Mutex<HashMap<String, (Token, Instant)>>> = Lazy::new(Default::default);

fn issue(t: Token) -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    let key = hex::encode(b);
    let now = Instant::now();
    let mut m = TOKENS.lock();
    m.retain(|_, (_, exp)| *exp > now);
    if m.len() >= MAX_TOKENS {
        if let Some(oldest) = m.iter().min_by_key(|(_, (_, e))| *e).map(|(k, _)| k.clone()) {
            m.remove(&oldest);
        }
    }
    m.insert(key.clone(), (t, now + TOKEN_TTL));
    key
}

fn lookup(token: &str) -> Option<Token> {
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let m = TOKENS.lock();
    let (t, exp) = m.get(token)?;
    (*exp > Instant::now()).then(|| t.clone())
}

/// Path served at `/api/media_source/local_file/<token>/<name>` (relative to the hub).
pub fn file_url(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    format!("/api/media_source/local_file/{}/{}", issue(Token::File(path.to_owned())), urlencode(&name))
}

/// Token → local file (the API handler).
pub fn token_file(token: &str) -> Option<PathBuf> {
    match lookup(token)? {
        Token::File(p) => Some(p),
        Token::Proxy { .. } => None,
    }
}

/// A hub-relative URL (`/api/media_source/proxy/<token>`) that fetches `url`
/// with `headers` (credentials stay on the hub). Only http(s) URLs. For a media
/// server the admin configured (its own address may be on this machine).
pub fn proxy_url(url: &str, headers: Vec<(String, String)>) -> Option<String> {
    proxy_with(url, headers, crate::net_guard::Reach::Local)
}

/// [`proxy_url`] for art a LAN device reports (UPnP / DLNA / Sonos metadata, another
/// server's link): fetched from LAN or public addresses only, never from this machine.
pub fn proxy_device_url(url: &str) -> Option<String> {
    proxy_with(url, vec![], crate::net_guard::Reach::Lan)
}

fn proxy_with(url: &str, headers: Vec<(String, String)>, reach: crate::net_guard::Reach) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    Some(format!("/api/media_source/proxy/{}", issue(Token::Proxy { url: url.to_owned(), headers, reach })))
}

/// An upstream fetch the proxy handler makes.
pub struct ProxyRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub reach: crate::net_guard::Reach,
}

/// Token → upstream request (the API handler).
pub fn token_proxy(token: &str) -> Option<ProxyRequest> {
    match lookup(token)? {
        Token::Proxy { url, headers, reach } => Some(ProxyRequest { url, headers, reach }),
        Token::File(_) => None,
    }
}

pub fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20")
}

/// Media id → URL a device can play. `toward`: the device IP (picks the hub
/// interface for relative URLs).
pub async fn resolve(hub: &Arc<Hub>, id: &str, toward: Option<IpAddr>) -> Result<Resolved> {
    let id = id.trim();
    if let Some(rest) = id.strip_prefix(PREFIX) {
        let rest = rest.trim_end_matches('/');
        if rest == LOCAL || rest.starts_with(&format!("{LOCAL}/")) {
            let rel = rest[LOCAL.len()..].trim_start_matches('/');
            let path = local_path(hub, rel)?;
            if !path.is_file() {
                bail!("media file not found");
            }
            let (_, mime) = class_for(&path).ok_or_else(|| anyhow!("not a media file"))?;
            return Ok(Resolved {
                url: format!("{}{}", base_url(hub, toward), file_url(&path)),
                mime_type: Some(mime),
                title: path.file_stem().map(|s| s.to_string_lossy().into_owned()),
                thumbnail: None,
            });
        }
        if let Some(key) = rest.strip_prefix(&format!("{TTS}/")) {
            let v = crate::voice::Voice::get(hub);
            if !key.bytes().all(|b| b.is_ascii_hexdigit()) || v.tts_cache.get(key).is_none() {
                bail!("TTS audio not found in the cache");
            }
            let token = v.tts_cache.issue(key);
            return Ok(Resolved {
                url: format!("{}/api/tts_proxy/{token}.wav", base_url(hub, toward)),
                mime_type: Some("audio/wav".into()),
                title: Some("Text-to-speech".into()),
                thumbnail: None,
            });
        }
        let ps = providers(hub);
        let ids: Vec<String> = ps.iter().map(|p| p.id()).collect();
        let (pid, path) = split_source(rest, &ids).ok_or_else(|| anyhow!("unknown media source '{rest}'"))?;
        let p = ps.into_iter().find(|p| p.id() == pid).ok_or_else(|| anyhow!("unknown media source"))?;
        let mut r = p.resolve(hub, path, toward).await?;
        if r.url.starts_with('/') {
            r.url = format!("{}{}", base_url(hub, toward), r.url);
        }
        return Ok(r);
    }
    if id.starts_with("/api/") {
        return Ok(Resolved { url: format!("{}{id}", base_url(hub, toward)), ..Default::default() });
    }
    if id.starts_with("http://") || id.starts_with("https://") {
        let mime = url::Url::parse(id).ok().and_then(|u| mime_guess::from_path(u.path()).first()).map(|m| m.essence_str().to_owned());
        return Ok(Resolved { url: id.to_owned(), mime_type: mime, ..Default::default() });
    }
    bail!("cannot play '{id}': expected an http(s) URL or a media-source:// id")
}

/// Guess a MIME type for play_media: the resolved one, then the content type
/// when it already is a MIME type, then the class (`music` → audio/mpeg …).
pub fn mime_for(resolved: &Resolved, content_type: &str) -> String {
    if let Some(m) = &resolved.mime_type {
        return m.clone();
    }
    if content_type.contains('/') {
        return content_type.to_owned();
    }
    match content_type {
        "music" | "audio" | "track" | "podcast" => "audio/mpeg",
        "video" | "movie" | "episode" | "tvshow" => "video/mp4",
        "image" => "image/jpeg",
        _ => "audio/mpeg",
    }
    .to_owned()
}

// ---------------------------------------------------------------- local media

fn options(hub: &Arc<Hub>) -> Map<String, Value> {
    hub.storage
        .scan::<ConfigEntry>("config_entries/")
        .unwrap_or_default()
        .into_iter()
        .map(|(_, e)| e)
        .find(|e| e.domain == DOMAIN && e.enabled)
        .map(|e| e.options)
        .unwrap_or_default()
}

/// Safe relative folder name (no absolute paths, no `..`).
fn clean_rel(rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel.trim_matches('/'));
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(x) => out.push(x),
            Component::CurDir => {}
            _ => bail!("invalid media path"),
        }
    }
    if out.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
        bail!("invalid media path");
    }
    Ok(out)
}

const MEDIA: &str = "media";

/// The folder option: `media` or a folder inside it. Everything else in the data
/// directory is the hub's own (keys, plugin data, recordings).
fn media_folder(option: &str) -> Result<PathBuf> {
    let r = clean_rel(option)?;
    if !r.starts_with(MEDIA) {
        bail!("the folder must be '{MEDIA}' or a folder inside it");
    }
    Ok(r)
}

/// The local media folder: `<data dir>/<folder option, default media>`.
pub fn media_dir(hub: &Arc<Hub>) -> PathBuf {
    let folder = options(hub).get("folder").and_then(Value::as_str).and_then(|f| media_folder(f).ok());
    hub.config_dir.join(folder.unwrap_or_else(|| MEDIA.into()))
}

fn local_path(hub: &Arc<Hub>, rel: &str) -> Result<PathBuf> {
    let rel = url::form_urlencoded::parse(format!("x={}", rel.replace('+', "%2B")).as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default();
    let root = media_dir(hub);
    let path = root.join(clean_rel(&rel)?);
    // A link inside the folder must not lead out of it.
    if let (Ok(real), Ok(root)) = (path.canonicalize(), root.canonicalize()) {
        if !real.starts_with(root) {
            bail!("invalid media path");
        }
    }
    Ok(path)
}

fn class_for(path: &Path) -> Option<(&'static str, String)> {
    let m = mime_guess::from_path(path).first()?;
    let class = match m.type_().as_str() {
        "audio" => "music",
        "video" => "video",
        "image" => "image",
        _ => return None,
    };
    Some((class, m.essence_str().to_owned()))
}

fn browse_local(hub: &Arc<Hub>, rel: &str) -> Result<BrowseMedia> {
    let dir = local_path(hub, rel)?;
    let clean = clean_rel(rel)?;
    let rel_s = clean.to_string_lossy().replace('\\', "/");
    let title = if rel_s.is_empty() { "Local media".to_owned() } else { clean.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() };
    let id = source_id(LOCAL, &rel_s);
    let mut node = BrowseMedia::dir(title, id, "directory");
    if rel_s.is_empty() && !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
    }
    let rd = std::fs::read_dir(&dir).map_err(|_| anyhow!("media folder not found"))?;
    let mut dirs = vec![];
    let mut files = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child_rel = if rel_s.is_empty() { name.clone() } else { format!("{rel_s}/{name}") };
        let cid = source_id(LOCAL, &child_rel);
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            dirs.push(BrowseMedia::dir(name, cid, "directory"));
        } else if ft.is_file() {
            if let Some((class, mime)) = class_for(&e.path()) {
                let thumb = (class == "image").then(|| file_url(&e.path()));
                files.push(BrowseMedia::item(name, cid, mime, class).thumb(thumb));
            }
        }
    }
    dirs.sort_by_key(|d| d.title.to_lowercase());
    files.sort_by_key(|d| d.title.to_lowercase());
    dirs.extend(files);
    node = node.with_children(dirs);
    Ok(node)
}

fn browse_tts(hub: &Arc<Hub>) -> BrowseMedia {
    let v = crate::voice::Voice::get(hub);
    let mut files: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(v.tts_cache.dir())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    (p.extension()? == "wav").then_some(())?;
                    Some((e.metadata().ok()?.modified().ok()?, p.file_stem()?.to_string_lossy().into_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let children = files
        .into_iter()
        .map(|(t, key)| {
            let when: chrono::DateTime<chrono::Utc> = t.into();
            let title = format!("{} ({})", when.with_timezone(&hub.core_config().tz()).format("%Y-%m-%d %H:%M"), &key[..key.len().min(8)]);
            BrowseMedia::item(title, source_id(TTS, &key), "audio/wav", "music")
        })
        .collect();
    BrowseMedia::dir("Text-to-speech cache", source_id(TTS, ""), "directory").with_children(children)
}

/// The media-source root: built-ins + registered providers.
fn sources_root(hub: &Arc<Hub>) -> BrowseMedia {
    let mut c =
        vec![BrowseMedia::dir("Local media", source_id(LOCAL, ""), "directory"), BrowseMedia::dir("Text-to-speech cache", source_id(TTS, ""), "directory")];
    for p in providers(hub) {
        c.push(BrowseMedia::dir(p.title(), source_id(&p.id(), ""), "directory").thumb(p.thumbnail()));
    }
    BrowseMedia::dir("Media sources", PREFIX, "directory").with_children(c)
}

/// Browse a media-source id (`None` / `media-source://` = root).
pub async fn browse_source(hub: &Arc<Hub>, id: Option<&str>) -> Result<BrowseMedia> {
    let id = id.unwrap_or("").trim();
    let rest = id.strip_prefix(PREFIX).unwrap_or(id).trim_end_matches('/');
    if rest.is_empty() {
        return Ok(sources_root(hub));
    }
    if rest == LOCAL || rest.starts_with(&format!("{LOCAL}/")) {
        return browse_local(hub, rest[LOCAL.len()..].trim_start_matches('/'));
    }
    if rest == TTS {
        return Ok(browse_tts(hub));
    }
    let ps = providers(hub);
    let ids: Vec<String> = ps.iter().map(|p| p.id()).collect();
    let (pid, path) = split_source(rest, &ids).ok_or_else(|| anyhow!("media source not found"))?;
    let p = ps.into_iter().find(|p| p.id() == pid).ok_or_else(|| anyhow!("media source not found"))?;
    p.browse(hub, path).await
}

/// `GET /api/media_source/browse`: a player's tree (its owner answers
/// `media_player.browse_media`), or media sources when no entity is given or
/// the id is a media-source id.
pub async fn browse(hub: &Arc<Hub>, entity_id: Option<&str>, id: Option<&str>, content_type: Option<&str>) -> Result<BrowseMedia> {
    let id = id.map(str::trim).filter(|s| !s.is_empty());
    let Some(entity_id) = entity_id.filter(|e| !e.is_empty()) else { return browse_source(hub, id).await };
    if id.is_some_and(|i| i.starts_with(PREFIX)) {
        return browse_source(hub, id).await;
    }
    let st = hub.states.get(entity_id).ok_or_else(|| anyhow!("entity {entity_id} not found"))?;
    if st.domain() != "media_player" {
        bail!("{entity_id} is not a media player");
    }
    let features = st.attr_f64("supported_features").unwrap_or(0.0) as u64;
    let can_play = features & crate::core::features::media_player::PLAY_MEDIA != 0;
    let owner = hub.services.owner(entity_id);
    let mut data = Map::new();
    if let Some(i) = id {
        data.insert("media_content_id".into(), json!(i));
    }
    if let Some(t) = content_type.filter(|t| !t.is_empty()) {
        data.insert("media_content_type".into(), json!(t));
    }
    let own = match owner.filter(|_| features & crate::core::features::media_player::BROWSE_MEDIA != 0) {
        Some(o) => {
            let call = ServiceCall {
                domain: "media_player".into(),
                service: "browse_media".into(),
                entity_ids: vec![entity_id.to_owned()],
                data,
                context: Context::new(),
                actor: None,
            };
            let v = o.handle_service(hub.clone(), call).await?;
            let v = v.get(entity_id).filter(|x| x.is_object() && v.get("title").is_none()).cloned().unwrap_or(v);
            Some(serde_json::from_value::<BrowseMedia>(v).map_err(|e| anyhow!("bad browse response: {e}"))?)
        }
        None if id.is_some() => bail!("{entity_id} does not support browsing"),
        None => None,
    };
    match own {
        Some(mut node) => {
            if id.is_none() && can_play {
                let src = BrowseMedia::dir("Media sources", PREFIX, "directory");
                node.children.get_or_insert_with(Vec::new).push(src);
            }
            Ok(node)
        }
        None if can_play => browse_source(hub, None).await,
        None => bail!("{entity_id} does not support browsing"),
    }
}

/// Assistant guidance for music and moods (system prompt of the built-in
/// assistant and the MCP server instructions). Generic: whichever music
/// source is set up (Spotify, Plex, Jellyfin, Sonos favorites, local media).
pub const ASSISTANT_GUIDANCE: &str = "Music: find what to play with media_player.search_media (Spotify) or browse_media and play results by their media_content_id; never invent media ids or spotify: URIs. \
To play on a named speaker or room with Spotify use spotify.play_on (device = speaker/room name). \
Moods (romantic, focus, party, relax, sleep…): set the lights to fit (warm and dim for romantic/relax/sleep, bright neutral for focus, colourful for party; lights with gradient_points_capable take several colours via hue.set_gradient, WiZ lights a multicolor_effects scene as effect), \
search the music source that is set up for a fitting playlist and start it at a low volume (20–30%) on the speaker in that room, \
then offer to save lights and music as a scene (save_scene; a media player entry {state: playing, media_content_id, source, volume_level} replays it).\n";

/// HA `media_player.browse_media` response shape for owners: `{entity_id: tree}`.
pub fn browse_response(entity_id: &str, node: &BrowseMedia) -> Value {
    let mut m = Map::new();
    m.insert(entity_id.to_owned(), node.to_value());
    Value::Object(m)
}

// ---------------------------------------------------------------- integration

/// The local media source (auto-created): folder option + browse root.
pub struct MediaSource;

const META: Meta = Meta::new(
    DOMAIN,
    "Media sources",
    "Local media (a folder under the data directory) and the text-to-speech cache, browsable in the media browser and playable on media players.",
)
.single()
.auto_setup();

#[async_trait]
impl Integration for MediaSource {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "folder": { "type": "string", "title": "Local media folder", "default": "media", "description": "media, or a folder inside it such as media/music. Audio, video and image files in it are listed." }
            }
        })
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        if let Some(f) = ctx.opt_str("folder") {
            media_folder(&f)?;
        }
        let dir = media_dir(&ctx.hub);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!("media_source: creating {}: {e}", dir.display());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testkit::hub;

    struct Fake;
    #[async_trait]
    impl Provider for Fake {
        fn id(&self) -> String {
            "fake/srv".into()
        }
        fn title(&self) -> String {
            "Fake server".into()
        }
        async fn browse(&self, _hub: &Arc<Hub>, path: &str) -> Result<BrowseMedia> {
            Ok(BrowseMedia::dir(format!("p={path}"), source_id("fake/srv", path), "directory"))
        }
        async fn resolve(&self, _hub: &Arc<Hub>, path: &str, _t: Option<IpAddr>) -> Result<Resolved> {
            Ok(Resolved { url: format!("/api/x/{path}"), mime_type: Some("audio/flac".into()), ..Default::default() })
        }
    }

    #[tokio::test]
    async fn local_tts_and_providers() {
        let (hub, d) = hub();
        let media = d.path().join("media");
        std::fs::create_dir_all(media.join("Albums/Jazz")).unwrap();
        std::fs::write(media.join("song one.mp3"), b"x").unwrap();
        std::fs::write(media.join("cover.jpg"), b"x").unwrap();
        std::fs::write(media.join("notes.txt"), b"x").unwrap();
        std::fs::write(media.join(".hidden.mp3"), b"x").unwrap();
        std::fs::write(media.join("Albums/Jazz/a.flac"), b"x").unwrap();

        let root = browse_source(&hub, None).await.unwrap();
        assert_eq!(root.media_content_id, "media-source://");
        let kids: Vec<&str> = root.children.as_ref().unwrap().iter().map(|c| c.media_content_id.as_str()).collect();
        assert_eq!(kids, ["media-source://media_source/local", "media-source://tts"]);

        let local = browse_source(&hub, Some("media-source://media_source/local")).await.unwrap();
        let names: Vec<(&str, &str, bool)> = local.children.as_ref().unwrap().iter().map(|c| (c.title.as_str(), c.media_class.as_str(), c.can_play)).collect();
        assert_eq!(names, [("Albums", "directory", false), ("cover.jpg", "image", true), ("song one.mp3", "music", true)]);
        let img = &local.children.as_ref().unwrap()[1];
        assert!(img.thumbnail.as_deref().unwrap().starts_with("/api/media_source/local_file/"));
        let jazz = browse_source(&hub, Some("media-source://media_source/local/Albums/Jazz")).await.unwrap();
        assert_eq!(jazz.title, "Jazz");
        assert_eq!(jazz.children.as_ref().unwrap()[0].media_content_id, "media-source://media_source/local/Albums/Jazz/a.flac");
        assert!(browse_source(&hub, Some("media-source://media_source/local/../etc")).await.is_err());

        let r = resolve(&hub, "media-source://media_source/local/song one.mp3", None).await.unwrap();
        assert_eq!(r.mime_type.as_deref(), Some("audio/mpeg"));
        assert!(r.url.starts_with("http://") && r.url.contains("/api/media_source/local_file/") && r.url.ends_with("/song%20one.mp3"), "{}", r.url);
        let token = r.url.split('/').rev().nth(1).unwrap();
        assert_eq!(token_file(token).unwrap(), media.join("song one.mp3"));
        assert!(token_file("00000000000000000000000000000000").is_none());
        assert!(resolve(&hub, "media-source://media_source/local/missing.mp3", None).await.is_err());

        // TTS cache.
        let v = crate::voice::Voice::get(&hub);
        v.tts_cache.put("abcdef0123", b"RIFF").unwrap();
        let tts = browse_source(&hub, Some("media-source://tts")).await.unwrap();
        assert_eq!(tts.children.as_ref().unwrap()[0].media_content_id, "media-source://tts/abcdef0123");
        let r = resolve(&hub, "media-source://tts/abcdef0123", None).await.unwrap();
        assert!(r.url.contains("/api/tts_proxy/") && r.url.ends_with(".wav"));
        assert!(resolve(&hub, "media-source://tts/zz", None).await.is_err());

        // Providers.
        let g = register(&hub, Arc::new(Fake));
        let root = browse_source(&hub, None).await.unwrap();
        assert_eq!(root.children.as_ref().unwrap().len(), 3);
        assert_eq!(browse_source(&hub, Some("media-source://fake/srv/a/b")).await.unwrap().title, "p=a/b");
        let r = resolve(&hub, "media-source://fake/srv/x", None).await.unwrap();
        assert!(r.url.starts_with("http://") && r.url.ends_with("/api/x/x"));
        drop(g);
        assert!(browse_source(&hub, Some("media-source://fake/srv/a")).await.is_err());

        // Plain URLs.
        assert_eq!(resolve(&hub, "http://x/a.mp3", None).await.unwrap().mime_type.as_deref(), Some("audio/mpeg"));
        assert!(resolve(&hub, "/api/tts_proxy/x.wav", None).await.unwrap().url.starts_with("http"));
        assert!(resolve(&hub, "file:///etc/passwd", None).await.is_err());
        assert_eq!(mime_for(&Resolved::default(), "video"), "video/mp4");
        assert_eq!(mime_for(&Resolved::default(), "audio/flac"), "audio/flac");

        // Proxy tokens.
        let p = proxy_url("http://10.0.0.2/img.jpg", vec![("X-Token".into(), "s".into())]).unwrap();
        let r = token_proxy(p.rsplit('/').next().unwrap()).unwrap();
        assert_eq!((r.url.as_str(), r.headers[0].1.as_str(), r.reach), ("http://10.0.0.2/img.jpg", "s", crate::net_guard::Reach::Local));
        let d = proxy_device_url("http://10.0.0.3:1400/art.jpg").unwrap();
        assert_eq!(token_proxy(d.rsplit('/').next().unwrap()).unwrap().reach, crate::net_guard::Reach::Lan);
        assert!(proxy_url("file:///x", vec![]).is_none());
    }

    #[test]
    fn browse_media_json_shape() {
        let n = BrowseMedia::dir("Root", "r", "library").with_children(vec![BrowseMedia::item("A", "a", "music", "track").thumb(Some("http://t".into()))]);
        let v = n.to_value();
        assert_eq!(v["children_media_class"], "track");
        assert_eq!(v["children"][0]["can_play"], true);
        assert_eq!(v["children"][0]["thumbnail"], "http://t");
        assert_eq!(v["can_expand"], true);
        assert_eq!(v["not_shown"], 0);
        let many: Vec<BrowseMedia> = (0..MAX_CHILDREN + 3).map(|i| BrowseMedia::item(i.to_string(), i.to_string(), "music", "track")).collect();
        assert_eq!(BrowseMedia::dir("x", "x", "x").with_children(many).not_shown, 3);
        assert_eq!(split_source("a/b/c", &["a".into(), "a/b".into()]), Some(("a/b".into(), "c")));
        assert_eq!(split_source("ab", &["a".into()]), None);
    }
}
