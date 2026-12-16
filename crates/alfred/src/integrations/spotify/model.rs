//! Pure Spotify data mapping: player state → HA media_player attributes,
//! Connect devices (and resolving one by name), media ids / URIs, browse
//! tree nodes, search results, the play queue.

use crate::core::features::media_player as f;
use crate::core::Attributes;
use crate::integrations::media_source::BrowseMedia;
use anyhow::{bail, Result};
use serde_json::{json, Value};

/// Features of a Spotify player (control needs Premium; browsing does not).
pub const FEATURES: u64 = f::PAUSE
    | f::PLAY
    | f::SEEK
    | f::VOLUME_SET
    | f::PREVIOUS_TRACK
    | f::NEXT_TRACK
    | f::PLAY_MEDIA
    | f::SELECT_SOURCE
    | f::SHUFFLE_SET
    | f::REPEAT_SET
    | f::BROWSE_MEDIA
    | f::SEARCH_MEDIA;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub is_active: bool,
    pub volume_percent: Option<f64>,
    pub supports_volume: bool,
}

pub fn parse_device(v: &Value) -> Option<Device> {
    Some(Device {
        id: v["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
        name: v["name"].as_str().unwrap_or("Spotify device").to_owned(),
        kind: v["type"].as_str().unwrap_or_default().to_owned(),
        is_active: v["is_active"].as_bool().unwrap_or(false),
        volume_percent: v["volume_percent"].as_f64(),
        supports_volume: v["supports_volume"].as_bool().unwrap_or(true),
    })
}

/// `/v1/me/player/devices` → devices (restricted devices can't be controlled
/// but are still listed, like the Spotify apps do).
pub fn parse_devices(v: &Value) -> Vec<Device> {
    v["devices"].as_array().map(|a| a.iter().filter_map(parse_device).collect()).unwrap_or_default()
}

/// The image closest to 300 px wide (Spotify lists largest first).
pub fn pick_image(images: &Value) -> Option<String> {
    let a = images.as_array()?;
    let ok = |i: &&Value| i["url"].as_str().is_some_and(|u| u.starts_with("https://") || u.starts_with("http://"));
    let best = a.iter().filter(ok).min_by_key(|i| (i["width"].as_i64().unwrap_or(300) - 300).abs());
    best.and_then(|i| i["url"].as_str()).map(str::to_owned)
}

/// The largest image (entity picture).
fn largest_image(images: &Value) -> Option<String> {
    let a = images.as_array()?;
    a.iter()
        .filter(|i| i["url"].as_str().is_some_and(|u| u.starts_with("https://") || u.starts_with("http://")))
        .max_by_key(|i| i["width"].as_i64().unwrap_or(0))
        .and_then(|i| i["url"].as_str())
        .map(str::to_owned)
}

pub fn repeat_to_ha(s: &str) -> &'static str {
    match s {
        "context" => "all",
        "track" => "one",
        _ => "off",
    }
}

pub fn repeat_from_ha(s: &str) -> Result<&'static str> {
    Ok(match s {
        "off" => "off",
        "all" => "context",
        "one" => "track",
        _ => bail!("repeat must be off, all or one"),
    })
}

fn artists(v: &Value) -> Option<String> {
    let names: Vec<&str> = v.as_array()?.iter().filter_map(|a| a["name"].as_str()).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

/// What is shown for the player (`/v1/me/player`, None = no active device).
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub player: Option<Value>,
    pub devices: Vec<Device>,
    /// When `player` was fetched (RFC 3339).
    pub fetched_at: String,
}

impl Snapshot {
    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p["is_playing"].as_bool().unwrap_or(false))
    }
    pub fn active_device(&self) -> Option<Device> {
        self.player.as_ref().and_then(|p| parse_device(&p["device"]))
    }
    /// Remaining ms of the current item while playing.
    pub fn remaining_ms(&self) -> Option<i64> {
        let p = self.player.as_ref()?;
        let d = p["item"]["duration_ms"].as_i64()?;
        let pos = p["progress_ms"].as_i64()?;
        Some((d - pos).max(0))
    }
}

/// State + attributes (besides friendly_name / account attributes).
pub fn player_attrs(s: &Snapshot) -> (String, Attributes) {
    let mut a = Attributes::new();
    let mut features = FEATURES;
    let source_list: Vec<&str> = s.devices.iter().map(|d| d.name.as_str()).collect();
    a.insert("source_list".into(), json!(source_list));
    let Some(p) = s.player.as_ref().filter(|p| !p["device"].is_null() || !p["item"].is_null()) else {
        a.insert("supported_features".into(), json!(features));
        return ("idle".into(), a);
    };
    let state = if p["is_playing"].as_bool().unwrap_or(false) { "playing" } else { "paused" };
    if let Some(d) = parse_device(&p["device"]) {
        a.insert("source".into(), json!(d.name));
        if let Some(v) = d.volume_percent {
            a.insert("volume_level".into(), json!((v / 100.0).clamp(0.0, 1.0)));
        }
        if !d.supports_volume {
            features &= !f::VOLUME_SET;
        }
    }
    if let Some(sh) = p["shuffle_state"].as_bool() {
        a.insert("shuffle".into(), json!(sh));
    }
    if let Some(r) = p["repeat_state"].as_str() {
        a.insert("repeat".into(), json!(repeat_to_ha(r)));
    }
    let item = &p["item"];
    if item.is_object() {
        let episode = item["type"] == "episode";
        if let Some(t) = item["name"].as_str() {
            a.insert("media_title".into(), json!(t));
        }
        if episode {
            if let Some(x) = item["show"]["publisher"].as_str() {
                a.insert("media_artist".into(), json!(x));
            }
            if let Some(x) = item["show"]["name"].as_str() {
                a.insert("media_album_name".into(), json!(x));
                a.insert("media_series_title".into(), json!(x));
            }
            let pic = largest_image(&item["images"]).or_else(|| largest_image(&item["show"]["images"]));
            if let Some(u) = pic {
                a.insert("entity_picture".into(), json!(u));
            }
            a.insert("media_content_type".into(), json!("podcast"));
        } else {
            if let Some(x) = artists(&item["artists"]) {
                a.insert("media_artist".into(), json!(x));
            }
            if let Some(x) = item["album"]["name"].as_str() {
                a.insert("media_album_name".into(), json!(x));
            }
            if let Some(x) = artists(&item["album"]["artists"]) {
                a.insert("media_album_artist".into(), json!(x));
            }
            if let Some(n) = item["track_number"].as_u64() {
                a.insert("media_track".into(), json!(n));
            }
            if let Some(u) = largest_image(&item["album"]["images"]) {
                a.insert("entity_picture".into(), json!(u));
            }
            a.insert("media_content_type".into(), json!("music"));
        }
        if let Some(u) = item["uri"].as_str() {
            a.insert("media_content_id".into(), json!(u));
        }
        if let Some(d) = item["duration_ms"].as_f64() {
            a.insert("media_duration".into(), json!((d / 1000.0).round()));
        }
        if let Some(pos) = p["progress_ms"].as_f64() {
            a.insert("media_position".into(), json!((pos / 1000.0).round()));
            a.insert("media_position_updated_at".into(), json!(s.fetched_at));
        }
    }
    if let Some(c) = p["context"]["uri"].as_str() {
        a.insert("media_playlist".into(), json!(c));
    }
    a.insert("supported_features".into(), json!(features));
    (state.into(), a)
}

// ---------------------------------------------------------------- media ids

pub const KINDS: &[&str] = &["track", "album", "playlist", "artist", "episode", "show", "audiobook"];

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `spotify:<kind>:<id>` (also legacy `spotify:user:<u>:playlist:<id>`) or an
/// `open.spotify.com` URL → `(kind, id)`.
pub fn parse_media_id(s: &str) -> Result<(String, String)> {
    let s = s.trim();
    let (kind, id) = if let Some(rest) = s.strip_prefix("spotify:") {
        let parts: Vec<&str> = rest.split(':').collect();
        match parts.as_slice() {
            [k, id] => (k.to_string(), id.to_string()),
            ["user", _, k, id] => (k.to_string(), id.to_string()),
            _ => bail!("not a Spotify URI: {}", clip(s)),
        }
    } else if let Ok(u) = url::Url::parse(s) {
        if u.host_str() != Some("open.spotify.com") || !matches!(u.scheme(), "https" | "http") {
            bail!("not a Spotify URI or open.spotify.com link");
        }
        let segs: Vec<&str> = u.path_segments().map(|p| p.filter(|x| !x.is_empty()).collect()).unwrap_or_default();
        // Optional locale prefix: /intl-de/track/<id>; legacy /user/<u>/playlist/<id>.
        let segs: Vec<&str> = segs.into_iter().skip_while(|x| x.starts_with("intl-")).collect();
        match segs.as_slice() {
            [k, id, ..] if KINDS.contains(k) => (k.to_string(), id.to_string()),
            ["user", _, k, id, ..] => (k.to_string(), id.to_string()),
            _ => bail!("unsupported open.spotify.com link"),
        }
    } else {
        bail!("media_content_id must be a Spotify URI (spotify:track:…) or an open.spotify.com link");
    };
    if !KINDS.contains(&kind.as_str()) {
        bail!("unsupported Spotify media type '{}' (track, album, playlist, artist, episode, show, audiobook)", clip(&kind));
    }
    if !valid_id(&id) {
        bail!("invalid Spotify id");
    }
    Ok((kind, id))
}

fn clip(s: &str) -> String {
    s.chars().take(80).collect()
}

/// Body for `PUT /v1/me/player/play`: tracks / episodes as `uris`, the rest as a context.
pub fn play_body(kind: &str, id: &str) -> Value {
    let uri = format!("spotify:{kind}:{id}");
    match kind {
        "track" | "episode" => json!({ "uris": [uri] }),
        _ => json!({ "context_uri": uri }),
    }
}

// ---------------------------------------------------------------- browse

pub const LIB_PLAYLISTS: &str = "spotify://library/playlists";
pub const LIB_TRACKS: &str = "spotify://library/tracks";
pub const LIB_ALBUMS: &str = "spotify://library/albums";
pub const LIB_RECENT: &str = "spotify://library/recent";
pub const LIB_TOP_ARTISTS: &str = "spotify://library/top_artists";
pub const LIB_TOP_TRACKS: &str = "spotify://library/top_tracks";

pub fn root(title: &str) -> BrowseMedia {
    BrowseMedia::dir(title, "", "library").with_children(vec![
        BrowseMedia::dir("Playlists", LIB_PLAYLISTS, "library"),
        BrowseMedia::dir("Liked songs", LIB_TRACKS, "library"),
        BrowseMedia::dir("Saved albums", LIB_ALBUMS, "library"),
        BrowseMedia::dir("Recently played", LIB_RECENT, "library"),
        BrowseMedia::dir("Top artists", LIB_TOP_ARTISTS, "library"),
        BrowseMedia::dir("Top tracks", LIB_TOP_TRACKS, "library"),
    ])
}

/// Library node for a `spotify://library/…` id.
pub fn library_title(id: &str) -> Option<&'static str> {
    Some(match id {
        LIB_PLAYLISTS => "Playlists",
        LIB_TRACKS => "Liked songs",
        LIB_ALBUMS => "Saved albums",
        LIB_RECENT => "Recently played",
        LIB_TOP_ARTISTS => "Top artists",
        LIB_TOP_TRACKS => "Top tracks",
        _ => return None,
    })
}

pub fn track_node(t: &Value, album_images: Option<&Value>) -> Option<BrowseMedia> {
    let uri = t["uri"].as_str().filter(|u| u.starts_with("spotify:track:") || u.starts_with("spotify:episode:"))?;
    let name = t["name"].as_str().unwrap_or("Unknown");
    let title = match artists(&t["artists"]) {
        Some(a) => format!("{name} – {a}"),
        None => name.to_owned(),
    };
    let images = album_images.unwrap_or(&t["album"]["images"]);
    let images = if images.is_null() { &t["images"] } else { images };
    Some(BrowseMedia::item(title, uri, "track", "track").thumb(pick_image(images)))
}

pub fn playlist_node(p: &Value) -> Option<BrowseMedia> {
    let uri = p["uri"].as_str().filter(|u| u.contains(":playlist:"))?;
    let id = uri.rsplit(':').next()?;
    Some(
        BrowseMedia::dir(p["name"].as_str().unwrap_or("Playlist"), format!("spotify:playlist:{id}"), "playlist")
            .class("playlist")
            .playable(true)
            .thumb(pick_image(&p["images"])),
    )
}

pub fn album_node(a: &Value) -> Option<BrowseMedia> {
    let uri = a["uri"].as_str().filter(|u| u.starts_with("spotify:album:"))?;
    let name = a["name"].as_str().unwrap_or("Album");
    let title = match artists(&a["artists"]) {
        Some(x) => format!("{name} – {x}"),
        None => name.to_owned(),
    };
    Some(BrowseMedia::dir(title, uri, "album").class("album").playable(true).thumb(pick_image(&a["images"])))
}

pub fn artist_node(a: &Value) -> Option<BrowseMedia> {
    let uri = a["uri"].as_str().filter(|u| u.starts_with("spotify:artist:"))?;
    Some(BrowseMedia::dir(a["name"].as_str().unwrap_or("Artist"), uri, "artist").class("artist").playable(true).thumb(pick_image(&a["images"])))
}

/// `items` of a paging object, optionally unwrapping `{track: …}` / `{album: …}` wrappers.
pub fn items<'a>(page: &'a Value, wrap: Option<&str>) -> Vec<&'a Value> {
    page["items"].as_array().map(|a| a.iter().map(|i| wrap.map(|w| &i[w]).unwrap_or(i)).filter(|i| i.is_object()).collect()).unwrap_or_default()
}

/// Deduplicate by media id (recently played repeats tracks).
pub fn dedup(v: Vec<BrowseMedia>) -> Vec<BrowseMedia> {
    let mut seen = std::collections::HashSet::new();
    v.into_iter().filter(|b| seen.insert(b.media_content_id.clone())).collect()
}

// ---------------------------------------------------------------- search

/// Spotify `/v1/search` types.
pub const SEARCH_TYPES: &[&str] = &["track", "artist", "album", "playlist", "show", "episode", "audiobook"];
/// Types searched when the caller names none.
pub const DEFAULT_SEARCH_TYPES: &[&str] = &["track", "artist", "album", "playlist"];

/// HA media types / classes (`media_content_type`, `media_filter_classes`) or
/// Spotify type names → Spotify search types, in [`SEARCH_TYPES`] order.
pub fn search_types(wanted: &[String]) -> Result<Vec<&'static str>> {
    let mut out: Vec<&'static str> = vec![];
    for w in wanted.iter().map(|w| w.trim().to_ascii_lowercase()).filter(|w| !w.is_empty()) {
        let add: &[&'static str] = match w.trim_start_matches("spotify://") {
            "track" | "tracks" | "song" | "songs" => &["track"],
            "music" => DEFAULT_SEARCH_TYPES,
            "artist" | "artists" => &["artist"],
            "album" | "albums" => &["album"],
            "playlist" | "playlists" => &["playlist"],
            "show" | "shows" | "podcast" | "podcasts" => &["show"],
            "episode" | "episodes" => &["episode"],
            "audiobook" | "audiobooks" | "book" | "books" => &["audiobook"],
            other => bail!("can't search Spotify for '{}': use track, artist, album, playlist, podcast, episode or audiobook", clip(other)),
        };
        out.extend(add.iter().filter(|a| !out.contains(a)).copied().collect::<Vec<_>>());
    }
    if out.is_empty() {
        out = DEFAULT_SEARCH_TYPES.to_vec();
    }
    out.sort_by_key(|t| SEARCH_TYPES.iter().position(|x| x == t));
    Ok(out)
}

pub fn show_node(v: &Value) -> Option<BrowseMedia> {
    let uri = v["uri"].as_str().filter(|u| u.starts_with("spotify:show:"))?;
    let name = v["name"].as_str().unwrap_or("Podcast");
    let title = match v["publisher"].as_str().filter(|p| !p.is_empty()) {
        Some(p) => format!("{name} – {p}"),
        None => name.to_owned(),
    };
    Some(BrowseMedia::item(title, uri, "podcast", "podcast").thumb(pick_image(&v["images"])))
}

pub fn episode_node(v: &Value) -> Option<BrowseMedia> {
    let uri = v["uri"].as_str().filter(|u| u.starts_with("spotify:episode:"))?;
    let name = v["name"].as_str().unwrap_or("Episode");
    let title = match v["show"]["name"].as_str() {
        Some(s) => format!("{name} – {s}"),
        None => name.to_owned(),
    };
    let images = if v["images"].is_array() { &v["images"] } else { &v["show"]["images"] };
    Some(BrowseMedia::item(title, uri, "episode", "episode").thumb(pick_image(images)))
}

pub fn audiobook_node(v: &Value) -> Option<BrowseMedia> {
    let uri = v["uri"].as_str().filter(|u| u.starts_with("spotify:audiobook:"))?;
    let name = v["name"].as_str().unwrap_or("Audiobook");
    let by: Vec<&str> = v["authors"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect()).unwrap_or_default();
    let title = if by.is_empty() { name.to_owned() } else { format!("{name} – {}", by.join(", ")) };
    Some(BrowseMedia::item(title, uri, "audiobook", "podcast").thumb(pick_image(&v["images"])))
}

/// `/v1/search` answer → result nodes, grouped by type in `types` order.
/// Spotify pads result pages with `null`s (removed playlists): skipped.
pub fn search_results(v: &Value, types: &[&str]) -> Vec<BrowseMedia> {
    let mut out = vec![];
    for t in types {
        let page = &v[format!("{t}s")];
        let nodes = items(page, None).into_iter().filter_map(|i| match *t {
            "track" => track_node(i, None),
            "artist" => artist_node(i),
            "album" => album_node(i),
            "playlist" => playlist_node(i),
            "show" => show_node(i),
            "episode" => episode_node(i),
            _ => audiobook_node(i),
        });
        out.extend(nodes);
    }
    out
}

/// HA `media_player.search_media` response for one player:
/// `{entity_id: {result: [BrowseMedia…], result_media_class}}`.
pub fn search_response(entity_id: &str, results: &[BrowseMedia], types: &[&str]) -> Value {
    let class = match types {
        [one] => Some(match *one {
            "show" | "audiobook" => "podcast",
            t => t,
        }),
        _ => None,
    };
    let mut m = serde_json::Map::new();
    m.insert(entity_id.to_owned(), json!({ "result": results.iter().map(BrowseMedia::to_value).collect::<Vec<_>>(), "result_media_class": class }));
    Value::Object(m)
}

// ---------------------------------------------------------------- queue

/// A queue entry for `spotify.get_queue` (tracks and episodes).
pub fn queue_item(v: &Value) -> Option<Value> {
    let uri = v["uri"].as_str()?;
    let episode = v["type"] == "episode";
    let artist = if episode { v["show"]["name"].as_str().map(str::to_owned) } else { artists(&v["artists"]) };
    let images = if episode {
        if v["images"].is_array() {
            &v["images"]
        } else {
            &v["show"]["images"]
        }
    } else {
        &v["album"]["images"]
    };
    Some(json!({
        "title": v["name"].as_str().unwrap_or("Unknown"),
        "artist": artist,
        "album": if episode { Value::Null } else { v["album"]["name"].clone() },
        "media_content_id": uri,
        "media_content_type": if episode { "episode" } else { "track" },
        "duration": v["duration_ms"].as_f64().map(|d| (d / 1000.0).round()),
        "thumbnail": pick_image(images),
    }))
}

/// `/v1/me/player/queue` → `{currently_playing, queue: [..max]}`.
pub fn parse_queue(v: &Value, max: usize) -> Value {
    let queue: Vec<Value> = v["queue"].as_array().map(|a| a.iter().filter_map(queue_item).take(max).collect()).unwrap_or_default();
    json!({ "currently_playing": queue_item(&v["currently_playing"]), "queue": queue })
}

// ---------------------------------------------------------------- library

/// Save (`save` = true) or remove a Spotify item in the user's library:
/// (method, path). Tracks / albums / episodes / shows go to the library,
/// playlists are followed / unfollowed.
pub fn library_request(kind: &str, id: &str, save: bool) -> Result<(reqwest::Method, String)> {
    let m = if save { reqwest::Method::PUT } else { reqwest::Method::DELETE };
    let path = match kind {
        "track" | "album" | "episode" | "show" | "audiobook" => format!("/v1/me/{kind}s?ids={id}"),
        "playlist" => format!("/v1/playlists/{id}/followers"),
        other => bail!("{other}s can't be saved to the library (tracks, albums, playlists, episodes, podcasts, audiobooks)"),
    };
    Ok((m, path))
}

// ---------------------------------------------------------------- Connect device by name

/// Lowercase words of letters / digits ("Jane's Living-Room TV" → "janes living room tv").
pub fn norm(s: &str) -> String {
    s.to_lowercase().replace(['\'', '’'], "").split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

#[derive(Debug, PartialEq)]
pub enum Resolve<'a> {
    Found(&'a Device),
    /// Several devices fit equally well (names).
    Ambiguous(Vec<String>),
    NotFound,
}

/// Find the Connect device for `want`, trying `names` in order (the asked
/// name first, then what the hub knows the speaker / room as): a device id,
/// then an exact (normalized) name, then a name containing the other (whole
/// words). The first name with a single fitting device wins.
pub fn resolve_device<'a>(devices: &'a [Device], names: &[String]) -> Resolve<'a> {
    if let Some(d) = names.first().and_then(|w| devices.iter().find(|d| d.id == w.trim())) {
        return Resolve::Found(d);
    }
    let names: Vec<String> = names.iter().map(|n| norm(n)).filter(|n| !n.is_empty()).collect();
    for n in &names {
        if let Some(d) = devices.iter().find(|d| norm(&d.name) == *n) {
            return Resolve::Found(d);
        }
    }
    let has_words = |hay: &str, needle: &str| format!(" {hay} ").contains(&format!(" {needle} "));
    let mut ambiguous = None;
    for n in &names {
        let hits: Vec<&Device> = devices
            .iter()
            .filter(|d| {
                let dn = norm(&d.name);
                !dn.is_empty() && (has_words(&dn, n) || has_words(n, &dn))
            })
            .collect();
        match hits.as_slice() {
            [one] => return Resolve::Found(one),
            [] => {}
            many => {
                ambiguous.get_or_insert_with(|| many.iter().map(|d| d.name.clone()).collect());
            }
        }
    }
    ambiguous.map(Resolve::Ambiguous).unwrap_or(Resolve::NotFound)
}
