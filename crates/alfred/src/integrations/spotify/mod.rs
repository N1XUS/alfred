//! Spotify (HA `spotify`): Spotify Connect control through the Web API.
//!
//! - Auth: OAuth2 Authorization Code with PKCE (S256) using the user's own
//!   Spotify app (option `client_id`; no client secret needed). Register the
//!   redirect URI (option `redirect_uri`, default
//!   `http://127.0.0.1:8123/api/spotify/callback`) in the app at
//!   developer.spotify.com: Spotify only accepts `https://` or loopback-IP
//!   redirects. Without a `refresh_token` setup creates a pending
//!   authorization (see [`oauth`]), posts the authorize link as a
//!   notification and shows it as the `authorize_url` attribute of a
//!   placeholder player. `GET /api/spotify/callback` →
//!   [`complete_authorization`] stores the tokens and reloads the entry. When
//!   the browser can't reach the hub, paste the redirected URL into the
//!   option `authorization_response`.
//! - Tokens: refreshed before expiry and on 401; rotated refresh tokens are
//!   persisted. Credentials only live in entry options (`format: password`
//!   → redacted for non-admins) and are never logged.
//! - Entity `media_player.spotify_<display name>`: state from
//!   `/v1/me/player` (playing / paused; idle without an active device),
//!   track metadata, album art, position, volume, shuffle / repeat, source =
//!   active Connect device, source_list = `/v1/me/player/devices`. Polls
//!   every 5 s while playing, 30 s otherwise; honours 429 Retry-After.
//! - Services: play / pause / next / previous / seek / volume_set /
//!   shuffle_set / repeat_set / select_source (transfer playback) /
//!   play_media (spotify URIs or open.spotify.com links; `enqueue: add` queues)
//!   / browse_media (playlists, liked songs, saved albums, recently played,
//!   top artists / tracks). Playback control needs Spotify Premium (403
//!   PREMIUM_REQUIRED is reported as such).

pub mod api;
pub mod model;
pub mod oauth;
#[cfg(test)]
mod tests;

use super::tvcommon::Backoff;
use super::{ConfigEntry, Integration, IntegrationManager, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE, STATE_UNKNOWN};
use crate::integrations::media_source::{browse_response, BrowseMedia, MAX_CHILDREN};
use anyhow::{anyhow, bail, Result};
use api::{spotify_error, with_query, Client, Session, SpotifyError, TokenSet};
use async_trait::async_trait;
use model::Snapshot;
use parking_lot::Mutex;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

pub const DOMAIN: &str = "spotify";
const POLL_PLAYING: Duration = Duration::from_secs(5);
const POLL_IDLE: Duration = Duration::from_secs(30);
const WAKE_DELAY: Duration = Duration::from_millis(1000);
/// Devices are refreshed every n-th poll (and after source changes).
const DEVICES_EVERY: u32 = 4;

pub struct Spotify;

// ---------------------------------------------------------------- options

fn opt(o: &Map<String, Value>, k: &str) -> Option<String> {
    o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// (accounts base, api base). Overridable only in tests.
fn bases(_o: &Map<String, Value>) -> (String, String) {
    #[cfg(test)]
    {
        if let (Some(a), Some(b)) = (opt(_o, "_test_accounts_url"), opt(_o, "_test_api_url")) {
            return (a, b);
        }
    }
    (api::ACCOUNTS_URL.to_owned(), api::API_URL.to_owned())
}

fn client_for(o: &Map<String, Value>) -> Result<Client> {
    let id = opt(o, "client_id").ok_or_else(|| anyhow!("client_id is required: create an app at developer.spotify.com/dashboard and copy its Client ID"))?;
    if id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        bail!("client_id must be the 32-character Client ID of your Spotify app");
    }
    let (a, b) = bases(o);
    Ok(Client::new(&a, &b, &id, opt(o, "client_secret")))
}

/// Set / remove options of the stored entry.
fn update_options(hub: &Arc<Hub>, entry_id: &str, set: Map<String, Value>, remove: &[&str]) -> Result<()> {
    let key = format!("config_entries/{entry_id}");
    let Some(mut e) = hub.storage.get::<ConfigEntry>(&key)? else { return Ok(()) };
    for k in remove {
        e.options.remove(*k);
    }
    e.options.extend(set);
    hub.storage.set(&key, &e)
}

fn display_name(me: &Value) -> String {
    me["display_name"].as_str().filter(|s| !s.trim().is_empty()).or_else(|| me["id"].as_str()).unwrap_or("Spotify").trim().to_owned()
}

/// Exchange `code` for the pending authorization, store the refresh token
/// and account info in the entry. Returns (display name, options set, tokens).
async fn link(hub: &Arc<Hub>, entry: &ConfigEntry, pending: &oauth::Pending, code: &str) -> Result<(String, Map<String, Value>, TokenSet)> {
    let c = client_for(&entry.options)?;
    let t = c.exchange_code(code, &pending.verifier, &pending.redirect_uri).await?;
    let refresh = t.refresh_token.clone().filter(|r| !r.is_empty()).ok_or_else(|| anyhow!("Spotify returned no refresh token"))?;
    let me = c.call(&t.access_token, Method::GET, "/v1/me", None).await?.unwrap_or_default();
    let name = display_name(&me);
    let mut set = Map::new();
    set.insert("refresh_token".into(), json!(refresh));
    set.insert("display_name".into(), json!(name));
    if let Some(id) = me["id"].as_str() {
        set.insert("user_id".into(), json!(id));
    }
    update_options(hub, &entry.entry_id, set.clone(), &["authorization_response"])?;
    oauth::clear_entry(hub, &entry.entry_id);
    tracing::info!("spotify: account linked for entry {}", entry.entry_id);
    Ok((name, set, t))
}

/// OAuth redirect (`GET /api/spotify/callback`): exchange the code for the
/// pending authorization identified by `state`; returns the account name.
pub async fn complete_authorization(hub: &std::sync::Arc<crate::core::Hub>, integrations: &std::sync::Arc<super::IntegrationManager>, state: &str, code: &str) -> Result<String> {
    if code.is_empty() || code.len() > 2048 {
        bail!("invalid authorization code");
    }
    let p = oauth::take_pending(hub, state)?;
    let entry: ConfigEntry = hub.storage.get(&format!("config_entries/{}", p.entry_id))?.ok_or_else(|| anyhow!("the Spotify entry was deleted"))?;
    if entry.domain != DOMAIN {
        bail!("not a Spotify entry");
    }
    let (name, _, _) = link(hub, &entry, &p, code).await?;
    reload(integrations, &p.entry_id).await?;
    Ok(name)
}

async fn reload(integrations: &Arc<IntegrationManager>, entry_id: &str) -> Result<()> {
    integrations.update_entry(entry_id, None, None, None).await.map(|_| ())
}

// ---------------------------------------------------------------- player

struct Player {
    hub: Arc<Hub>,
    entry_id: String,
    entity_id: String,
    name: String,
    session: Session,
    redirect_uri: String,
    snap: Mutex<Snapshot>,
    /// (user id, product) from `/v1/me`.
    account: Mutex<Option<(String, String)>>,
    auth_url: Mutex<Option<String>>,
    error: Mutex<Option<String>>,
    polled: AtomicBool,
    devices_dirty: AtomicBool,
    wake: Notify,
}

impl Player {
    fn publish(&self) {
        let mut a = Attributes::new();
        let state = if let Some(url) = self.auth_url.lock().clone() {
            a.insert("authorize_url".into(), json!(url));
            a.insert("link_required".into(), json!(true));
            a.insert("redirect_uri".into(), json!(self.redirect_uri));
            a.insert("supported_features".into(), json!(0));
            STATE_UNAVAILABLE.to_owned()
        } else if let Some(e) = self.error.lock().clone() {
            a.insert("error".into(), json!(e));
            a.insert("supported_features".into(), json!(model::FEATURES));
            STATE_UNAVAILABLE.to_owned()
        } else if !self.polled.load(Ordering::Relaxed) {
            a.insert("supported_features".into(), json!(model::FEATURES));
            STATE_UNKNOWN.to_owned()
        } else {
            let (s, attrs) = model::player_attrs(&self.snap.lock());
            a = attrs;
            s
        };
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("platform".into(), json!(DOMAIN));
        if let Some((user, product)) = self.account.lock().clone() {
            a.insert("user".into(), json!(user));
            a.insert("product".into(), json!(product));
            if product != "premium" {
                a.insert("premium_required".into(), json!(true));
            }
        }
        self.hub.set_state(&self.entity_id, &state, a, Context::new());
    }

    async fn poll(&self, with_devices: bool) -> Result<()> {
        if self.account.lock().is_none() {
            let me = self.session.get("/v1/me").await?.unwrap_or_default();
            let user = me["id"].as_str().unwrap_or_default().to_owned();
            let product = me["product"].as_str().unwrap_or("unknown").to_owned();
            *self.account.lock() = Some((user, product));
        }
        let player = self.session.get(&with_query("/v1/me/player", &[("additional_types", "episode")])).await?;
        let devices = if with_devices || self.snap.lock().devices.is_empty() { Some(self.fetch_devices().await?) } else { None };
        {
            let mut s = self.snap.lock();
            s.player = player.filter(|p| p.is_object());
            s.fetched_at = chrono::Utc::now().to_rfc3339();
            if let Some(d) = devices {
                s.devices = d;
            }
        }
        self.polled.store(true, Ordering::Relaxed);
        *self.error.lock() = None;
        self.publish();
        Ok(())
    }

    async fn fetch_devices(&self) -> Result<Vec<model::Device>> {
        Ok(self.session.get("/v1/me/player/devices").await?.map(|v| model::parse_devices(&v)).unwrap_or_default())
    }

    /// The refresh token is gone: show a new authorization link.
    fn reauth(&self, client: &Client) {
        match oauth::pending_for_entry(&self.hub, &self.entry_id, &self.redirect_uri) {
            Ok((state, p)) => {
                let url = oauth::authorize_url(&client.accounts, &client.client_id, &self.redirect_uri, &oauth::challenge(&p.verifier), &state);
                let fresh = self.auth_url.lock().replace(url.clone()).is_none();
                if fresh {
                    self.hub.notify("Spotify: link the account again", &format!("The Spotify authorization of {} is no longer valid. Open {url} to link the account again.", self.name));
                }
            }
            Err(e) => tracing::warn!("spotify: creating an authorization request: {e:#}"),
        }
        self.publish();
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = Backoff::default();
        let mut n: u32 = 0;
        let mut logged = false;
        loop {
            let with_devices = n % DEVICES_EVERY == 0 || self.devices_dirty.swap(false, Ordering::Relaxed);
            n = n.wrapping_add(1);
            let delay = match self.poll(with_devices).await {
                Ok(()) => {
                    backoff.reset();
                    logged = false;
                    let s = self.snap.lock().clone();
                    if s.is_playing() {
                        let rem = Duration::from_millis(s.remaining_ms().unwrap_or(0) as u64 + 800);
                        rem.clamp(Duration::from_secs(1), POLL_PLAYING)
                    } else {
                        POLL_IDLE
                    }
                }
                Err(e) => match spotify_error(&e).cloned() {
                    Some(SpotifyError::AuthRevoked(_)) => {
                        tracing::warn!("spotify {}: authorization revoked; a new link was posted", self.name);
                        loop {
                            self.reauth(&self.session.client);
                            tokio::time::sleep(Duration::from_secs(10 * 60)).await;
                        }
                    }
                    Some(SpotifyError::RateLimited(d)) => d,
                    _ => {
                        let msg = format!("{e:#}");
                        if !logged {
                            tracing::warn!("spotify {}: {msg}", self.name);
                            logged = true;
                        }
                        if backoff.failures() >= 1 {
                            *self.error.lock() = Some(msg);
                            self.publish();
                        }
                        backoff.next_delay()
                    }
                },
            };
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = self.wake.notified() => tokio::time::sleep(WAKE_DELAY).await,
            }
        }
    }

    /// Device to target when nothing is active (like HA: the first device).
    fn fallback_device(&self) -> Option<String> {
        let s = self.snap.lock();
        if s.active_device().is_some() {
            return None;
        }
        s.devices.first().map(|d| d.id.clone())
    }

    async fn cmd(&self, method: Method, path: &str, q: &[(&str, &str)], body: Option<Value>) -> Result<()> {
        self.session.request(method, &with_query(path, q), body.as_ref()).await?;
        Ok(())
    }

    /// Optimistic local change, then re-poll soon.
    fn tweak(&self, f: impl FnOnce(&mut Map<String, Value>)) {
        {
            let mut s = self.snap.lock();
            if let Some(Value::Object(p)) = s.player.as_mut() {
                f(p);
            }
        }
        self.publish();
        self.wake.notify_one();
    }

    async fn media(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        if self.auth_url.lock().is_some() {
            bail!("the Spotify account must be linked again: open the link in the notification");
        }
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
        let service = match service {
            "media_play_pause" if self.snap.lock().is_playing() => "media_pause",
            "media_play_pause" => "media_play",
            "media_stop" => "media_pause",
            other => other,
        };
        match service {
            "media_play" => {
                let dev = self.fallback_device();
                let q: Vec<(&str, &str)> = dev.as_deref().map(|d| vec![("device_id", d)]).unwrap_or_default();
                self.cmd(Method::PUT, "/v1/me/player/play", &q, None).await?;
                self.tweak(|p| drop(p.insert("is_playing".into(), json!(true))));
            }
            "media_pause" => {
                self.cmd(Method::PUT, "/v1/me/player/pause", &[], None).await?;
                self.tweak(|p| drop(p.insert("is_playing".into(), json!(false))));
            }
            "media_next_track" => {
                self.cmd(Method::POST, "/v1/me/player/next", &[], None).await?;
                self.tweak(|_| {});
            }
            "media_previous_track" => {
                self.cmd(Method::POST, "/v1/me/player/previous", &[], None).await?;
                self.tweak(|_| {});
            }
            "media_seek" => {
                let pos = num("seek_position").ok_or_else(|| anyhow!("seek_position (seconds) is required"))?;
                let ms = ((pos.max(0.0)) * 1000.0).round() as u64;
                self.cmd(Method::PUT, "/v1/me/player/seek", &[("position_ms", &ms.to_string())], None).await?;
                self.tweak(|p| drop(p.insert("progress_ms".into(), json!(ms))));
            }
            "volume_set" => {
                let v = num("volume_level").ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                let pct = (v.clamp(0.0, 1.0) * 100.0).round() as u64;
                self.cmd(Method::PUT, "/v1/me/player/volume", &[("volume_percent", &pct.to_string())], None).await?;
                self.tweak(|p| {
                    if let Some(Value::Object(d)) = p.get_mut("device") {
                        d.insert("volume_percent".into(), json!(pct));
                    }
                });
            }
            "shuffle_set" => {
                let on = data.get("shuffle").and_then(Value::as_bool).ok_or_else(|| anyhow!("shuffle (true/false) is required"))?;
                self.cmd(Method::PUT, "/v1/me/player/shuffle", &[("state", if on { "true" } else { "false" })], None).await?;
                self.tweak(|p| drop(p.insert("shuffle_state".into(), json!(on))));
            }
            "repeat_set" => {
                let r = model::repeat_from_ha(&s("repeat").unwrap_or_default())?;
                self.cmd(Method::PUT, "/v1/me/player/repeat", &[("state", r)], None).await?;
                self.tweak(|p| drop(p.insert("repeat_state".into(), json!(r))));
            }
            "select_source" => {
                let want = s("source").ok_or_else(|| anyhow!("source is required"))?;
                let find = |devs: &[model::Device]| devs.iter().find(|d| d.name.eq_ignore_ascii_case(&want) || d.id == want).map(|d| d.id.clone());
                let mut id = find(&self.snap.lock().devices);
                if id.is_none() {
                    let devs = self.fetch_devices().await?;
                    id = find(&devs);
                    self.snap.lock().devices = devs;
                }
                let id = id.ok_or_else(|| anyhow!("unknown Spotify device '{want}'"))?;
                let play = self.snap.lock().is_playing();
                self.cmd(Method::PUT, "/v1/me/player", &[], Some(json!({ "device_ids": [id], "play": play }))).await?;
                self.devices_dirty.store(true, Ordering::Relaxed);
                self.tweak(|_| {});
            }
            "play_media" => {
                let id = s("media_content_id").ok_or_else(|| anyhow!("media_content_id is required"))?;
                let (kind, sid) = model::parse_media_id(&id)?;
                let dev = self.fallback_device();
                let mut q: Vec<(&str, &str)> = dev.as_deref().map(|d| vec![("device_id", d)]).unwrap_or_default();
                match s("enqueue").as_deref() {
                    Some("add") | Some("next") => {
                        if !matches!(kind.as_str(), "track" | "episode") {
                            bail!("only tracks and episodes can be queued");
                        }
                        let uri = format!("spotify:{kind}:{sid}");
                        q.push(("uri", &uri));
                        self.cmd(Method::POST, "/v1/me/player/queue", &q, None).await?;
                    }
                    _ => self.cmd(Method::PUT, "/v1/me/player/play", &q, Some(model::play_body(&kind, &sid))).await?,
                }
                self.tweak(|_| {});
            }
            "browse_media" => {
                let node = self.browse(s("media_content_id").as_deref()).await?;
                return Ok(browse_response(&self.entity_id, &node));
            }
            other => bail!("media_player.{other} is not supported by Spotify"),
        }
        Ok(Value::Null)
    }

    /// Offset-paged list: up to `max` items.
    async fn pages(&self, path: &str, limit: usize, max: usize, extra: &[(&str, &str)]) -> Result<Vec<Value>> {
        let mut out = vec![];
        let mut offset = 0usize;
        while out.len() < max {
            let (l, o) = (limit.to_string(), offset.to_string());
            let mut q = vec![("limit", l.as_str()), ("offset", o.as_str())];
            q.extend_from_slice(extra);
            let page = self.session.get(&with_query(path, &q)).await?.unwrap_or_default();
            let items = page["items"].as_array().cloned().unwrap_or_default();
            let n = items.len();
            out.extend(items);
            offset += n;
            if n < limit || page["next"].is_null() {
                break;
            }
        }
        out.truncate(max);
        Ok(out)
    }

    async fn browse(&self, id: Option<&str>) -> Result<BrowseMedia> {
        let id = id.unwrap_or("").trim();
        if id.is_empty() {
            return Ok(model::root(&self.name));
        }
        let page = |items: Vec<Value>| json!({ "items": items });
        if let Some(title) = model::library_title(id) {
            let children: Vec<BrowseMedia> = match id {
                model::LIB_PLAYLISTS => model::items(&page(self.pages("/v1/me/playlists", 50, 200, &[]).await?), None).into_iter().filter_map(model::playlist_node).collect(),
                model::LIB_TRACKS => model::items(&page(self.pages("/v1/me/tracks", 50, 200, &[]).await?), Some("track")).into_iter().filter_map(|t| model::track_node(t, None)).collect(),
                model::LIB_ALBUMS => model::items(&page(self.pages("/v1/me/albums", 50, 200, &[]).await?), Some("album")).into_iter().filter_map(model::album_node).collect(),
                model::LIB_RECENT => {
                    let v = self.session.get("/v1/me/player/recently-played?limit=50").await?.unwrap_or_default();
                    model::dedup(model::items(&v, Some("track")).into_iter().filter_map(|t| model::track_node(t, None)).collect())
                }
                model::LIB_TOP_ARTISTS => {
                    let v = self.session.get("/v1/me/top/artists?limit=50").await?.unwrap_or_default();
                    model::items(&v, None).into_iter().filter_map(model::artist_node).collect()
                }
                _ => {
                    let v = self.session.get("/v1/me/top/tracks?limit=50").await?.unwrap_or_default();
                    model::items(&v, None).into_iter().filter_map(|t| model::track_node(t, None)).collect()
                }
            };
            return Ok(BrowseMedia::dir(title, id, "library").with_children(children));
        }
        let (kind, sid) = model::parse_media_id(id)?;
        match kind.as_str() {
            "playlist" => {
                let meta = self.session.get(&with_query(&format!("/v1/playlists/{sid}"), &[("fields", "name,uri,images")])).await?.unwrap_or_default();
                let tracks = self.pages(&format!("/v1/playlists/{sid}/tracks"), 100, MAX_CHILDREN, &[]).await?;
                let children = model::items(&page(tracks), Some("track")).into_iter().filter_map(|t| model::track_node(t, None)).collect();
                let node = model::playlist_node(&meta).unwrap_or_else(|| BrowseMedia::dir("Playlist", format!("spotify:playlist:{sid}"), "playlist").class("playlist").playable(true));
                Ok(node.with_children(children))
            }
            "album" => {
                let a = self.session.get(&format!("/v1/albums/{sid}")).await?.unwrap_or_default();
                let node = model::album_node(&a).ok_or_else(|| anyhow!("album not found"))?;
                let children = model::items(&a["tracks"], None).into_iter().filter_map(|t| model::track_node(t, Some(&a["images"]))).collect();
                Ok(node.with_children(children))
            }
            "artist" => {
                let a = self.session.get(&format!("/v1/artists/{sid}")).await?.unwrap_or_default();
                let node = model::artist_node(&a).ok_or_else(|| anyhow!("artist not found"))?;
                let albums = self.session.get(&with_query(&format!("/v1/artists/{sid}/albums"), &[("include_groups", "album,single"), ("limit", "50")])).await?.unwrap_or_default();
                Ok(node.with_children(model::items(&albums, None).into_iter().filter_map(model::album_node).collect()))
            }
            "track" | "episode" => bail!("{kind}s can't be expanded"),
            other => bail!("browsing {other}s is not supported"),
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
            d => bail!("{d}.{} is not supported by Spotify", call.service),
        }
    }
}

/// Placeholder player before the account is linked.
struct Unlinked(String);

#[async_trait]
impl EntityOwner for Unlinked {
    fn owner_name(&self) -> String {
        format!("{DOMAIN}:{}", self.0)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        bail!("{}.{}: the Spotify account is not linked yet: open the authorization link (notification / authorize_url attribute)", call.domain, call.service)
    }
}

fn remove_entity(hub: &Arc<Hub>, entity_id: &str) {
    hub.services.remove_owner(entity_id);
    hub.states.remove(entity_id, Context::new());
    hub.registry.remove_entity(entity_id);
}

#[async_trait]
impl Integration for Spotify {
    fn domain(&self) -> &'static str {
        DOMAIN
    }
    fn name(&self) -> &'static str {
        "Spotify"
    }
    fn description(&self) -> &'static str {
        "Control Spotify Connect playback and browse your library (Web API). Needs your own Spotify app (developer.spotify.com/dashboard) with the redirect URI registered; playback control needs Spotify Premium."
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["client_id"],
            "properties": {
                "client_id": { "type": "string", "title": "Client ID", "description": "Client ID of your app at developer.spotify.com/dashboard (Web API). Add the redirect URI below to the app's Redirect URIs." },
                "client_secret": { "type": "string", "title": "Client secret (optional)", "format": "password", "description": "Not needed: Alfred uses PKCE." },
                "redirect_uri": { "type": "string", "title": "Redirect URI", "default": oauth::DEFAULT_REDIRECT_URI, "description": "Must be registered exactly in your Spotify app. Spotify accepts https:// or loopback (http://127.0.0.1:…) URIs only." },
                "authorization_response": { "type": "string", "title": "Redirected URL (paste)", "format": "password", "description": "If the browser could not open the redirect after approving, paste the full URL from its address bar here and save." },
                "refresh_token": { "type": "string", "title": "Refresh token", "format": "password", "description": "Filled in by linking. Clear it to link again." },
                "display_name": { "type": "string", "title": "Account (filled in by linking)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let client = client_for(&ctx.entry.options)?;
        let redirect = oauth::check_redirect_uri(&ctx.opt_str("redirect_uri").unwrap_or_else(|| oauth::DEFAULT_REDIRECT_URI.to_owned()))?;
        let entry_id = ctx.entry.entry_id.clone();
        let mut seed = None;
        if let Some(resp) = ctx.opt_str("authorization_response") {
            // Single attempt: the pasted URL is cleared whatever happens.
            let res = async {
                let (code, state) = oauth::parse_authorization_response(&resp)?;
                let p = oauth::take_pending(&ctx.hub, &state)?;
                if p.entry_id != entry_id {
                    bail!("this authorization belongs to another Spotify entry");
                }
                link(&ctx.hub, &ctx.entry, &p, &code).await
            }
            .await;
            ctx.entry.options.remove("authorization_response");
            match res {
                Ok((_, set, tokens)) => {
                    ctx.entry.options.extend(set);
                    seed = Some(tokens);
                }
                Err(e) => {
                    update_options(&ctx.hub, &entry_id, Map::new(), &["authorization_response"])?;
                    return Err(e.context("linking with the pasted redirect URL failed (reload the entry for a new link)"));
                }
            }
        }

        let pending_uid = format!("{entry_id}:authorize");
        let Some(refresh) = ctx.opt_str("refresh_token") else {
            let (state, p) = oauth::pending_for_entry(&ctx.hub, &entry_id, &redirect)?;
            let url = oauth::authorize_url(&client.accounts, &client.client_id, &redirect, &oauth::challenge(&p.verifier), &state);
            ctx.hub.notify("Spotify: link your account", &format!("Open {url} and approve access. The browser is then sent to {redirect}; if that page can't load, copy its full URL into the entry option \"Redirected URL\"."));
            let owner: Arc<dyn EntityOwner> = Arc::new(Unlinked(entry_id.clone()));
            let eid = ctx.add_entity("authorize", "media_player", "Spotify (link account)", None, None, Some(owner));
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} (link account)", ctx.entry.title)));
            a.insert("authorize_url".into(), json!(url));
            a.insert("link_required".into(), json!(true));
            a.insert("redirect_uri".into(), json!(redirect));
            a.insert("supported_features".into(), json!(0));
            a.insert("platform".into(), json!(DOMAIN));
            ctx.hub.set_state(&eid, STATE_UNAVAILABLE, a, Context::new());
            return Ok(());
        };

        if let Some(old) = ctx.hub.registry.entity_by_unique_id(DOMAIN, &pending_uid) {
            remove_entity(&ctx.hub, &old.entity_id);
        }
        let account = ctx.opt_str("display_name").unwrap_or_else(|| ctx.entry.title.clone());
        let name = if account.to_lowercase().starts_with("spotify") { account.clone() } else { format!("Spotify {account}") };
        let ident = format!("spotify_{}", ctx.opt_str("user_id").unwrap_or_else(|| entry_id.clone()));
        let device = super::webostv::device_for(DOMAIN, &name, "Spotify AB", Some("Spotify Connect".into()), &ident);
        let entity_id = ctx.add_entity("media_player", "media_player", &name, Some(device), None, None);
        let session = Session::new(client, ctx.hub.clone(), &entry_id, &refresh);
        if let Some(t) = &seed {
            session.seed(t).await;
        }
        let player = Arc::new(Player {
            hub: ctx.hub.clone(),
            entry_id,
            entity_id: entity_id.clone(),
            name,
            session,
            redirect_uri: redirect,
            snap: Mutex::new(Snapshot::default()),
            account: Mutex::new(None),
            auth_url: Mutex::new(None),
            error: Mutex::new(None),
            polled: AtomicBool::new(false),
            devices_dirty: AtomicBool::new(false),
            wake: Notify::new(),
        });
        ctx.hub.services.set_owner(&entity_id, Arc::new(Owner(player.clone())));
        player.publish();
        ctx.spawn(player.run());
        Ok(())
    }
}
