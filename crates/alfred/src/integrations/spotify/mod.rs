//! Spotify (HA `spotify`): Spotify Connect control through the Web API.
//!
//! - Auth: the generic OAuth2 flow ([`super::oauth2`], Authorization Code
//!   with PKCE): the user's own Spotify app (developer.spotify.com/dashboard)
//!   as application credentials (client id; no secret needed), Connect /
//!   Reconnect in the UI. Register the hub's redirect URI in the app:
//!   `/api/oauth2/callback`, or the older `/api/spotify/callback` (an alias,
//!   kept for apps registered before the move).
//! - Links made by the former Spotify-only flow (refresh token, client id in
//!   the entry options) are migrated on load into the generic token store,
//!   pinned to the client id they were issued to: no re-linking needed.
//! - Tokens: refreshed before expiry and on 401; rotated refresh tokens are
//!   persisted; a revoked grant asks to Reconnect. Never logged.
//! - Entity `media_player.spotify_<display name>`: state from
//!   `/v1/me/player` (playing / paused; idle without an active device),
//!   track metadata, album art, position, volume, shuffle / repeat, source =
//!   active Connect device, source_list = `/v1/me/player/devices`. Polls
//!   every 5 s while playing, 30 s otherwise; honours 429 Retry-After.
//! - Services: play / pause / next / previous / seek / volume_set /
//!   shuffle_set / repeat_set / select_source (transfer playback) /
//!   play_media (spotify URIs or open.spotify.com links; `enqueue: add` queues)
//!   / browse_media (playlists, liked songs, saved albums, recently played,
//!   top artists / tracks) / search_media (HA 2025: `/v1/search`, market
//!   from_token, ≤ 10 per type). Playback control needs Spotify Premium (403
//!   PREMIUM_REQUIRED is reported as such).
//! - Domain services: `spotify.play_on` (resolve a Connect device by name,
//!   Alfred media_player name / alias or room → transfer → volume → play),
//!   `get_queue`, `skip` (n tracks), `like` / `unlike` (tracks, albums,
//!   episodes, shows, audiobooks in the library; playlists followed).
//! - Scopes: library / playlist-modify scopes were added later; older links
//!   keep working and are asked to Reconnect only when a request is refused
//!   with "Insufficient client scope".
//! - Not used (unavailable to new developer apps): recommendations,
//!   audio-features, related-artists, featured / category playlists.

pub mod api;
pub mod model;
#[cfg(test)]
mod tests;

use super::oauth2::{self, Spec};
use super::tvcommon::Backoff;
use super::{Integration, Meta, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE, STATE_UNKNOWN};
use crate::integrations::media_source::{browse_response, BrowseMedia, MAX_CHILDREN};
use anyhow::{anyhow, bail, Result};
use api::{spotify_error, with_query, Client, Session, SpotifyError};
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
/// Search results per type: default / max (Development Mode apps get at most 10).
const SEARCH_LIMIT: u64 = 5;
const SEARCH_LIMIT_MAX: u64 = 10;
/// Internal data key: a non-Spotify media_player the `spotify.*` call targeted.
const HINT: &str = "_device_entity";

pub struct Spotify;

// ---------------------------------------------------------------- options

#[cfg(test)]
fn opt(o: &Map<String, Value>, k: &str) -> Option<String> {
    o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub const SCOPES: &[&str] = &[
    "user-read-playback-state",
    "user-modify-playback-state",
    "user-read-currently-playing",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-library-read",
    "user-read-recently-played",
    "user-top-read",
    "user-read-private",
    // Added with search / queue / library: links made before ask to Reconnect
    // only when a request needs them (403 "Insufficient client scope").
    "user-library-modify",
    "playlist-modify-public",
    "playlist-modify-private",
];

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

fn spec(o: &Map<String, Value>) -> Spec {
    let (accounts, _) = bases(o);
    Spec {
        authorize_url: format!("{accounts}/authorize"),
        token_url: format!("{accounts}/api/token"),
        scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        pkce: true,
        console_url: "https://developer.spotify.com/dashboard".into(),
        ..Default::default()
    }
}

/// Set / remove options of the stored entry.
fn update_options(hub: &Arc<Hub>, entry_id: &str, set: Map<String, Value>, remove: &[&str]) -> Result<()> {
    let key = format!("config_entries/{entry_id}");
    let Some(mut e) = hub.storage.get::<super::ConfigEntry>(&key)? else { return Ok(()) };
    for k in remove {
        e.options.remove(*k);
    }
    e.options.extend(set);
    hub.storage.set(&key, &e)
}

/// Options of the former Spotify-only flow, dropped by [`migrate_legacy_link`].
const LEGACY_OPTIONS: &[&str] = &["refresh_token", "client_id", "client_secret", "redirect_uri", "authorization_response"];

/// Move a link made by the former Spotify-only flow (refresh token and client
/// id in the entry options) into the generic OAuth2 token store. The token is
/// pinned to the client it was issued to; that client also becomes the
/// domain's application credentials when there are none yet, so Reconnect
/// works without asking for them.
fn migrate_legacy_link(ctx: &mut SetupCtx) -> Result<()> {
    if !LEGACY_OPTIONS.iter().any(|k| ctx.entry.options.contains_key(*k)) {
        return Ok(());
    }
    let id = ctx.entry.entry_id.clone();
    let client_id = ctx.opt_str("client_id");
    if let (Some(refresh), None) = (ctx.opt_str("refresh_token"), oauth2::token(&ctx.hub, &id)) {
        // Expired at once: the first request refreshes.
        oauth2::store_token(&ctx.hub, &id, &oauth2::Token { refresh_token: Some(refresh), expires_at: 1, client_id: client_id.clone(), ..Default::default() })?;
        tracing::info!("spotify: entry {id} moved to the generic OAuth2 token store");
    }
    if let (Some(cid), None) = (&client_id, oauth2::credential(&ctx.hub, DOMAIN)) {
        oauth2::set_credential(
            &ctx.hub,
            DOMAIN,
            &oauth2::AppCredential { client_id: cid.clone(), client_secret: ctx.opt_str("client_secret").unwrap_or_default() },
        )?;
    }
    for (k, _) in ctx.hub.storage.scan::<Value>("spotify/pending/").unwrap_or_default() {
        let _ = ctx.hub.storage.delete(&k);
    }
    for k in LEGACY_OPTIONS {
        ctx.entry.options.remove(*k);
    }
    update_options(&ctx.hub, &id, Map::new(), LEGACY_OPTIONS)
}

fn display_name(me: &Value) -> String {
    me["display_name"].as_str().filter(|s| !s.trim().is_empty()).or_else(|| me["id"].as_str()).unwrap_or("Spotify").trim().to_owned()
}

// ---------------------------------------------------------------- player

struct Player {
    hub: Arc<Hub>,
    entry_id: String,
    entity_id: String,
    name: String,
    session: Session,
    snap: Mutex<Snapshot>,
    /// (user id, product) from `/v1/me`.
    account: Mutex<Option<(String, String)>>,
    error: Mutex<Option<String>>,
    polled: AtomicBool,
    devices_dirty: AtomicBool,
    wake: Notify,
}

impl Player {
    fn publish(&self) {
        let mut a = Attributes::new();
        let state = if let Some(e) = self.error.lock().clone() {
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
                Err(e) if oauth2::link_state(&self.hub, &self.entry_id) == "reauth_required" => {
                    // The OAuth2 session posted a notification; Reconnect reloads the entry.
                    tracing::warn!("spotify {}: {e:#}", self.name);
                    *self.error.lock() = Some(format!("{e:#}"));
                    self.publish();
                    return;
                }
                Err(e) => match spotify_error(&e).cloned() {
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
        if oauth2::link_state(&self.hub, &self.entry_id) == "reauth_required" {
            bail!("the Spotify sign-in expired or was revoked: use Reconnect");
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
            "search_media" => return self.search(data).await,
            other => bail!("media_player.{other} is not supported by Spotify"),
        }
        Ok(Value::Null)
    }

    /// `media_player.search_media` (HA 2025): `/v1/search` across the asked
    /// types; response `{entity_id: {result: [BrowseMedia…]}}`.
    async fn search(&self, data: &Map<String, Value>) -> Result<Value> {
        let query =
            data.get("search_query").and_then(Value::as_str).map(str::trim).filter(|q| !q.is_empty()).ok_or_else(|| anyhow!("search_query is required"))?;
        let mut wanted: Vec<String> = vec![];
        for k in ["media_content_type", "media_filter_classes"] {
            match data.get(k) {
                Some(Value::String(x)) => wanted.extend(x.split(',').map(str::to_owned)),
                Some(Value::Array(a)) => wanted.extend(a.iter().filter_map(Value::as_str).map(str::to_owned)),
                _ => {}
            }
        }
        let types = model::search_types(&wanted)?;
        let limit = data.get("limit").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_LIMIT_MAX);
        let q: String = query.chars().take(200).collect();
        let (t, l) = (types.join(","), limit.to_string());
        let v = self
            .session
            .get(&with_query("/v1/search", &[("q", q.as_str()), ("type", t.as_str()), ("market", "from_token"), ("limit", l.as_str())]))
            .await?
            .unwrap_or_default();
        Ok(model::search_response(&self.entity_id, &model::search_results(&v, &types), &types))
    }

    /// `spotify.*` services (see [`register_services`]). `hint`: a non-Spotify
    /// media_player the call targeted (the speaker to play on).
    async fn spotify(&self, service: &str, data: &Map<String, Value>, hint: Option<String>) -> Result<Value> {
        if oauth2::link_state(&self.hub, &self.entry_id) == "reauth_required" {
            bail!("the Spotify sign-in expired or was revoked: use Reconnect");
        }
        let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let out = match service {
            "play_on" => {
                let want = s("device").or(hint).ok_or_else(|| anyhow!("device is required: a speaker, TV or room name (or a media_player entity id)"))?;
                let volume = num("volume_level").or_else(|| num("volume_pct").map(|p| p / 100.0));
                let shuffle = data.get("shuffle").and_then(Value::as_bool);
                self.play_on(&want, s("media_content_id").as_deref(), volume, shuffle).await?
            }
            "get_queue" => {
                let max = num("limit").map(|n| n.clamp(1.0, 50.0) as usize).unwrap_or(10);
                let v = self.session.get("/v1/me/player/queue").await?.unwrap_or_default();
                self.per_entity(model::parse_queue(&v, max))
            }
            "skip" => {
                let n = num("count").unwrap_or(1.0).clamp(1.0, 20.0) as usize;
                for _ in 0..n {
                    self.cmd(Method::POST, "/v1/me/player/next", &[], None).await?;
                }
                self.tweak(|_| {});
                self.per_entity(json!({ "skipped": n }))
            }
            "like" | "unlike" => {
                let save = service == "like";
                let uri = match s("media_content_id") {
                    Some(id) => id,
                    None => self.current_uri(s("item").as_deref().unwrap_or("track"))?,
                };
                let (kind, id) = model::parse_media_id(&uri)?;
                let (method, path) = model::library_request(&kind, &id, save)?;
                self.session.request(method, &path, None).await?;
                self.per_entity(json!({ "uri": format!("spotify:{kind}:{id}"), "saved": save }))
            }
            other => bail!("spotify.{other} is not a Spotify service"),
        };
        Ok(out)
    }

    /// `{entity_id: v}` (per-entity responses merge across players).
    fn per_entity(&self, v: Value) -> Value {
        let mut m = Map::new();
        m.insert(self.entity_id.clone(), v);
        Value::Object(m)
    }

    /// URI of what is playing: the track / episode, its album, or the playlist it plays from.
    fn current_uri(&self, item: &str) -> Result<String> {
        let s = self.snap.lock();
        let p = s.player.as_ref().ok_or_else(|| anyhow!("nothing is playing on Spotify: pass media_content_id"))?;
        let uri = match item {
            "track" | "episode" | "" => p["item"]["uri"].as_str(),
            "album" => p["item"]["album"]["uri"].as_str(),
            "playlist" => p["context"]["uri"].as_str().filter(|u| u.contains(":playlist:")),
            other => bail!("item must be track, album or playlist, not '{other}'"),
        };
        uri.map(str::to_owned).ok_or_else(|| anyhow!("nothing to save: no current {item} on Spotify"))
    }

    /// Transfer playback to the Connect device named `want` (a device, an
    /// Alfred media_player / alias, or a room) and start `uri` there (resume
    /// without one), optionally at a volume and with shuffle.
    async fn play_on(&self, want: &str, uri: Option<&str>, volume: Option<f64>, shuffle: Option<bool>) -> Result<Value> {
        let body = uri.map(model::parse_media_id).transpose()?.map(|(k, id)| model::play_body(&k, &id));
        let devices = self.fetch_devices().await?;
        self.snap.lock().devices = devices.clone();
        let names = hub_names(&self.hub, want);
        let dev = match model::resolve_device(&devices, &names) {
            model::Resolve::Found(d) => d.clone(),
            model::Resolve::Ambiguous(n) => bail!("'{want}' matches several Spotify Connect devices: {}; say which one", n.join(", ")),
            model::Resolve::NotFound if devices.is_empty() => {
                bail!("'{want}' is off or not available to Spotify Connect: no Connect device is visible right now (open Spotify on the speaker or wake it)")
            }
            model::Resolve::NotFound => {
                let visible: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
                bail!("'{want}' is off or not available to Spotify Connect; visible devices: {}", visible.join(", "))
            }
        };
        let q = [("device_id", dev.id.as_str())];
        if !dev.is_active {
            self.cmd(Method::PUT, "/v1/me/player", &[], Some(json!({ "device_ids": [dev.id], "play": false }))).await?;
        }
        let pct = volume.map(|v| ((v.clamp(0.0, 1.0)) * 100.0).round() as u64).filter(|_| dev.supports_volume);
        // Volume first so music never starts loud; a device still waking up
        // may refuse it, then it is set again once playing.
        let mut volume_pending = false;
        if let Some(p) = pct {
            let p = p.to_string();
            volume_pending = self.cmd(Method::PUT, "/v1/me/player/volume", &[("volume_percent", p.as_str()), q[0]], None).await.is_err();
        }
        self.cmd(Method::PUT, "/v1/me/player/play", &q, body).await?;
        if let (true, Some(p)) = (volume_pending, pct) {
            let p = p.to_string();
            self.cmd(Method::PUT, "/v1/me/player/volume", &[("volume_percent", p.as_str()), q[0]], None).await?;
        }
        if let Some(on) = shuffle {
            self.cmd(Method::PUT, "/v1/me/player/shuffle", &[("state", if on { "true" } else { "false" }), q[0]], None).await?;
        }
        self.devices_dirty.store(true, Ordering::Relaxed);
        self.tweak(|_| {});
        Ok(self.per_entity(json!({ "device": dev.name, "device_id": dev.id, "volume_level": pct.map(|p| p as f64 / 100.0) })))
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
                model::LIB_PLAYLISTS => {
                    model::items(&page(self.pages("/v1/me/playlists", 50, 200, &[]).await?), None).into_iter().filter_map(model::playlist_node).collect()
                }
                model::LIB_TRACKS => model::items(&page(self.pages("/v1/me/tracks", 50, 200, &[]).await?), Some("track"))
                    .into_iter()
                    .filter_map(|t| model::track_node(t, None))
                    .collect(),
                model::LIB_ALBUMS => {
                    model::items(&page(self.pages("/v1/me/albums", 50, 200, &[]).await?), Some("album")).into_iter().filter_map(model::album_node).collect()
                }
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
                let node = model::playlist_node(&meta)
                    .unwrap_or_else(|| BrowseMedia::dir("Playlist", format!("spotify:playlist:{sid}"), "playlist").class("playlist").playable(true));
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
                let albums = self
                    .session
                    .get(&with_query(&format!("/v1/artists/{sid}/albums"), &[("include_groups", "album,single"), ("limit", "50")]))
                    .await?
                    .unwrap_or_default();
                Ok(node.with_children(model::items(&albums, None).into_iter().filter_map(model::album_node).collect()))
            }
            "track" | "episode" => bail!("{kind}s can't be expanded"),
            other => bail!("browsing {other}s is not supported"),
        }
    }
}

/// Names to look a Connect device up by, best first: `want` itself, then
/// what Alfred knows the speaker as when `want` names a media_player (entity
/// id, name or alias: its names, device name and room), or the speakers of a
/// room when `want` names an area (their names, then the room name).
fn hub_names(hub: &Hub, want: &str) -> Vec<String> {
    let w = model::norm(want);
    let mut names = vec![want.to_owned()];
    let entity_names = |id: &str| -> Vec<String> {
        let mut v = vec![];
        if let Some(e) = hub.registry.entity(id) {
            v.extend(e.name.clone());
            v.extend(e.aliases.clone());
            if let Some(d) = e.device_id.as_deref().and_then(|d| hub.registry.device(d)) {
                v.push(d.name);
            }
        }
        if let Some(st) = hub.states.get(id) {
            v.push(st.name());
        }
        v
    };
    let players: Vec<String> = hub
        .states
        .all()
        .into_iter()
        .map(|s| s.entity_id)
        .filter(|id| id.starts_with("media_player.") && hub.registry.entity(id).is_none_or(|e| e.platform != DOMAIN))
        .collect();
    let area_name = |id: &str| hub.registry.entity_area(id).and_then(|a| hub.registry.area(&a)).map(|a| a.name);
    for id in &players {
        let own = entity_names(id);
        if id == want.trim() || own.iter().any(|n| model::norm(n) == w) {
            names.extend(own);
            names.extend(area_name(id));
        }
    }
    for a in hub.registry.areas() {
        if a.id == want.trim() || model::norm(&a.name) == w {
            for id in players.iter().filter(|id| hub.registry.entity_area(id).as_deref() == Some(a.id.as_str())) {
                names.extend(entity_names(id));
            }
            names.push(a.name);
        }
    }
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(model::norm(n)));
    names
}

/// Spotify players (media_player entities of this integration with a live owner).
fn players(hub: &Hub) -> Vec<String> {
    let mut v: Vec<String> = hub
        .registry
        .entities()
        .into_iter()
        .filter(|e| e.platform == DOMAIN && e.entity_id.starts_with("media_player.") && hub.services.owner(&e.entity_id).is_some())
        .map(|e| e.entity_id)
        .collect();
    v.sort();
    v
}

/// `spotify.play_on` / `get_queue` / `skip` / `like` / `unlike`: domain
/// services on a Spotify player (entity_id; optional with a single linked
/// account). Registered once; handled by whichever entry owns the player.
pub(crate) fn register_services(hub: &Arc<Hub>) {
    if hub.services.handler(DOMAIN, "play_on").is_some() {
        return;
    }
    let handler = |service: &'static str| -> crate::core::ServiceFn {
        Arc::new(move |hub: Arc<Hub>, call: ServiceCall| {
            Box::pin(async move {
                let all = players(&hub);
                let (mine, other): (Vec<String>, Vec<String>) = call.entity_ids.iter().cloned().partition(|id| all.contains(id));
                // Targeting only other players would let a user who may control
                // those drive the Spotify account: the Spotify player must be
                // targeted (or nothing, which the permission gate keeps to
                // users who may control everything).
                if mine.is_empty() && !other.is_empty() {
                    bail!(
                        "target the Spotify player (entity_id: {}) and name the speaker in device",
                        if all.is_empty() { "media_player.spotify_…".to_owned() } else { all.join(" / ") }
                    );
                }
                let targets = match (mine.is_empty(), all.as_slice()) {
                    (false, _) => mine,
                    (true, []) => bail!("no Spotify account is linked"),
                    (true, [one]) => vec![one.clone()],
                    (true, many) => bail!("several Spotify accounts are linked: pass entity_id ({})", many.join(", ")),
                };
                let mut data = call.data.clone();
                if let Some(o) = other.iter().find(|id| id.starts_with("media_player.")) {
                    data.insert(HINT.into(), json!(o));
                }
                let mut merged = Map::new();
                for id in targets {
                    let owner = hub.services.owner(&id).ok_or_else(|| anyhow!("{id} is not loaded"))?;
                    let sub = ServiceCall {
                        domain: DOMAIN.into(),
                        service: service.into(),
                        entity_ids: vec![id.clone()],
                        data: data.clone(),
                        context: call.context.clone(),
                        actor: None,
                    };
                    if let Value::Object(o) = owner.handle_service(hub.clone(), sub).await? {
                        merged.extend(o);
                    }
                }
                Ok(Value::Object(merged))
            })
        })
    };
    let player = json!({ "description": "Spotify player (media_player.spotify_…); optional with one linked account", "required": false });
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "play_on",
        "Play on a speaker",
        "Play Spotify on a named speaker, TV or room: finds the Spotify Connect device (by its name, an Alfred media player's name / alias, or a room), transfers playback there and starts media_content_id (resumes without one). Fails clearly when the speaker is off or not visible to Spotify Connect. Needs Premium.",
        json!({
            "entity_id": player,
            "device": { "description": "Speaker / TV / room name, Connect device id, or a media_player entity id", "required": true, "example": "Kitchen" },
            "media_content_id": { "description": "spotify: URI or open.spotify.com link from search_media / browse_media; empty = resume", "example": "spotify:playlist:37i9dQZF1DX4WYpdgoIcn6" },
            "volume_level": { "description": "Start volume 0–1 (set before playback starts)", "example": 0.25 },
            "shuffle": { "description": "Shuffle on / off", "example": true }
        }),
        handler("play_on"),
    );
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "get_queue",
        "Get queue",
        "What is playing and the upcoming tracks (response: {entity_id: {currently_playing, queue: [{title, artist, album, media_content_id, duration}]}})",
        json!({ "entity_id": player, "limit": { "description": "Upcoming items to return (1–50, default 10)", "example": 10 } }),
        handler("get_queue"),
    );
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "skip",
        "Skip tracks",
        "Skip ahead n tracks (default 1)",
        json!({ "entity_id": player, "count": { "description": "Tracks to skip (1–20)", "example": 3 } }),
        handler("skip"),
    );
    let lib = json!({
        "entity_id": player,
        "media_content_id": { "description": "spotify: URI or open.spotify.com link (track, album, playlist, episode, podcast, audiobook); empty = what is playing", "required": false },
        "item": { "description": "Without media_content_id: track (default), album (of the current track) or playlist (the one playing)", "example": "track" }
    });
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "like",
        "Like / save",
        "Like the current track, or save an album / podcast / episode / audiobook to the library, or follow a playlist",
        lib.clone(),
        handler("like"),
    );
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "unlike",
        "Unlike / remove",
        "Remove a track, album, podcast, episode or audiobook from the library, or unfollow a playlist (default: the current track)",
        lib,
        handler("unlike"),
    );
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
            DOMAIN => {
                let hint = call.data.get(HINT).and_then(Value::as_str).map(str::to_owned);
                self.0.spotify(&call.service, &call.data, hint).await
            }
            d => bail!("{d}.{} is not supported by Spotify", call.service),
        }
    }
}

fn remove_entity(hub: &Arc<Hub>, entity_id: &str) {
    hub.services.remove_owner(entity_id);
    hub.states.remove(entity_id, Context::new());
    hub.registry.remove_entity(entity_id);
}

const META: Meta = Meta::new(DOMAIN, "Spotify", "Control Spotify Connect playback and browse your library (Web API). Needs your own Spotify app (developer.spotify.com/dashboard) with the redirect URI registered; playback control needs Spotify Premium.");

#[async_trait]
impl Integration for Spotify {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "display_name": { "type": "string", "title": "Account (filled in after signing in)" }
            }
        })
    }
    fn oauth2(&self) -> Option<Spec> {
        Some(spec(&Map::new()))
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        migrate_legacy_link(ctx)?;
        let entry_id = ctx.entry.entry_id.clone();
        let auth = oauth2::Session::for_entry(&ctx.hub, &ctx.entry, spec(&ctx.entry.options))?;
        let session = Session::new(Client::new(&bases(&ctx.entry.options).1), auth);
        if ctx.opt_str("display_name").is_none() {
            // Freshly linked: name the player after the account.
            let me = session.get("/v1/me").await?.unwrap_or_default();
            let mut set = Map::new();
            set.insert("display_name".into(), json!(display_name(&me)));
            if let Some(id) = me["id"].as_str() {
                set.insert("user_id".into(), json!(id));
            }
            update_options(&ctx.hub, &entry_id, set.clone(), &[])?;
            ctx.entry.options.extend(set);
        }

        // Placeholder entity of the former Spotify-only link flow.
        let pending_uid = format!("{entry_id}:authorize");
        if let Some(old) = ctx.hub.registry.entity_by_unique_id(DOMAIN, &pending_uid) {
            remove_entity(&ctx.hub, &old.entity_id);
        }
        let account = ctx.opt_str("display_name").unwrap_or_else(|| ctx.entry.title.clone());
        let name = if account.to_lowercase().starts_with("spotify") { account.clone() } else { format!("Spotify {account}") };
        let ident = format!("spotify_{}", ctx.opt_str("user_id").unwrap_or_else(|| entry_id.clone()));
        let device = super::webostv::device_for(DOMAIN, &name, "Spotify AB", Some("Spotify Connect".into()), &ident);
        let entity_id = ctx.add_entity("media_player", "media_player", &name, Some(device), None, None);
        let player = Arc::new(Player {
            hub: ctx.hub.clone(),
            entry_id,
            entity_id: entity_id.clone(),
            name,
            session,
            snap: Mutex::new(Snapshot::default()),
            account: Mutex::new(None),
            error: Mutex::new(None),
            polled: AtomicBool::new(false),
            devices_dirty: AtomicBool::new(false),
            wake: Notify::new(),
        });
        ctx.hub.services.set_owner(&entity_id, Arc::new(Owner(player.clone())));
        register_services(&ctx.hub);
        player.publish();
        ctx.spawn(player.run());
        Ok(())
    }
}
