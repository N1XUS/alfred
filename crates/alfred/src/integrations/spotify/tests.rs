use super::api::*;
use super::model::*;
use super::*;
use crate::core::Hub;
use crate::integrations::{ConfigEntry, IntegrationManager};
use axum::http::{HeaderMap, Method as HMethod, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::sync::atomic::AtomicUsize;

const ME: &str = include_str!("fixtures/me.json");
const PLAYER: &str = include_str!("fixtures/player.json");
const PLAYER_EPISODE: &str = include_str!("fixtures/player_episode.json");
const DEVICES: &str = include_str!("fixtures/devices.json");
const PLAYLISTS: &str = include_str!("fixtures/playlists.json");
const PLAYLIST_TRACKS: &str = include_str!("fixtures/playlist_tracks.json");
const TOKEN_REFRESH: &str = include_str!("fixtures/token_refresh.json");
const TOKEN_INVALID_GRANT: &str = include_str!("fixtures/token_invalid_grant.json");
const E401: &str = include_str!("fixtures/error_401.json");
const E403: &str = include_str!("fixtures/error_403_premium.json");
const E404: &str = include_str!("fixtures/error_404_no_device.json");
const E429: &str = include_str!("fixtures/error_429.json");
const E403_SCOPE: &str = include_str!("fixtures/error_403_scope.json");
const SEARCH: &str = include_str!("fixtures/search.json");
const QUEUE: &str = include_str!("fixtures/queue.json");

fn j(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

use crate::testkit::hub as test_hub;

// ---------------------------------------------------------------- OAuth2

const LEGACY_REDIRECT_URI: &str = "http://127.0.0.1:8123/api/spotify/callback";

#[test]
fn spotify_signs_in_through_the_generic_oauth2_flow() {
    let (hub, _d) = test_hub();
    let spec = Spotify.oauth2().unwrap();
    assert!(spec.pkce);
    assert_eq!(spec.token_url, "https://accounts.spotify.com/api/token");
    assert_eq!(spec.client_id, None, "the user's own Spotify app (application credentials)");
    oauth2::set_credential(&hub, DOMAIN, &oauth2::AppCredential { client_id: "cid123".into(), client_secret: String::new() }).unwrap();
    // The redirect URI registered for the former Spotify-only flow still works.
    let (url, state) = oauth2::authorize(&hub, DOMAIN, &spec, None, "Spotify".into(), Map::new(), LEGACY_REDIRECT_URI).unwrap();
    let u = url::Url::parse(&url).unwrap();
    assert_eq!(u.host_str(), Some("accounts.spotify.com"));
    assert_eq!(u.path(), "/authorize");
    let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "cid123");
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["redirect_uri"], LEGACY_REDIRECT_URI);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["state"], state);
    let scopes: Vec<&str> = q["scope"].split(' ').collect();
    for s in [
        "user-read-playback-state",
        "user-modify-playback-state",
        "user-read-currently-playing",
        "playlist-read-private",
        "playlist-read-collaborative",
        "user-library-read",
        "user-read-recently-played",
        "user-top-read",
        "user-read-private",
    ] {
        assert!(scopes.contains(&s), "{s}");
    }
}

// ---------------------------------------------------------------- mapping

#[test]
fn player_fixture_maps_to_attributes() {
    let snap = Snapshot { player: Some(j(PLAYER)), devices: parse_devices(&j(DEVICES)), fetched_at: "2024-12-06T10:00:00+00:00".into() };
    let (state, a) = player_attrs(&snap);
    assert_eq!(state, "playing");
    assert_eq!(a["media_title"], "Bohemian Rhapsody");
    assert_eq!(a["media_artist"], "Queen, Freddie Mercury");
    assert_eq!(a["media_album_name"], "A Night at the Opera");
    assert_eq!(a["media_album_artist"], "Queen");
    assert_eq!(a["entity_picture"], "https://i.scdn.co/image/large");
    assert_eq!(a["media_duration"], 354.0);
    assert_eq!(a["media_position"], 62.0);
    assert_eq!(a["media_position_updated_at"], "2024-12-06T10:00:00+00:00");
    assert_eq!(a["media_content_id"], "spotify:track:4u7EnebtmKWzUH433cf5Qv");
    assert_eq!(a["media_content_type"], "music");
    assert_eq!(a["media_playlist"], "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M");
    assert_eq!(a["volume_level"], 0.42);
    assert_eq!(a["shuffle"], true);
    assert_eq!(a["repeat"], "all");
    assert_eq!(a["source"], "Kitchen Speaker");
    assert_eq!(a["source_list"], json!(["Kitchen Speaker", "Living Room TV"]));
    let f = a["supported_features"].as_u64().unwrap();
    for bit in [
        crate::core::features::media_player::BROWSE_MEDIA,
        crate::core::features::media_player::SEEK,
        crate::core::features::media_player::SHUFFLE_SET,
        crate::core::features::media_player::REPEAT_SET,
        crate::core::features::media_player::SELECT_SOURCE,
        crate::core::features::media_player::VOLUME_SET,
    ] {
        assert!(f & bit != 0, "{bit}");
    }
    assert!(snap.is_playing());
    assert_eq!(snap.remaining_ms(), Some(354320 - 61500));
    assert_eq!(snap.active_device().unwrap().id, "dev-kitchen");
}

#[test]
fn episode_and_idle_players() {
    let snap = Snapshot { player: Some(j(PLAYER_EPISODE)), devices: vec![], fetched_at: String::new() };
    let (state, a) = player_attrs(&snap);
    assert_eq!(state, "paused");
    assert_eq!(a["media_content_type"], "podcast");
    assert_eq!(a["media_artist"], "Some Network");
    assert_eq!(a["media_album_name"], "Some Podcast");
    assert_eq!(a["entity_picture"], "https://i.scdn.co/image/ep");
    assert_eq!(a["repeat"], "off");
    assert!(a.get("volume_level").is_none());
    assert_eq!(a["supported_features"].as_u64().unwrap() & crate::core::features::media_player::VOLUME_SET, 0, "device without volume control");
    let (state, a) = player_attrs(&Snapshot::default());
    assert_eq!(state, "idle");
    assert!(a.get("media_title").is_none());
}

#[test]
fn devices_fixture() {
    let d = parse_devices(&j(DEVICES));
    assert_eq!(d.len(), 2, "device without id is dropped");
    assert_eq!(
        d[1],
        Device {
            id: "dev-living".into(),
            name: "Living Room TV".into(),
            kind: "TV".into(),
            is_active: false,
            volume_percent: Some(20.0),
            supports_volume: true
        }
    );
}

#[test]
fn media_ids_and_play_bodies() {
    assert_eq!(parse_media_id("spotify:track:4u7EnebtmKWzUH433cf5Qv").unwrap(), ("track".into(), "4u7EnebtmKWzUH433cf5Qv".into()));
    assert_eq!(parse_media_id("spotify:user:jane:playlist:5Rrf7mqN8uus2AaQQQNdc1").unwrap(), ("playlist".into(), "5Rrf7mqN8uus2AaQQQNdc1".into()));
    assert_eq!(parse_media_id("https://open.spotify.com/album/1GbtB4zTqAsyfZEsm1RZfx?si=abc").unwrap(), ("album".into(), "1GbtB4zTqAsyfZEsm1RZfx".into()));
    assert_eq!(parse_media_id("https://open.spotify.com/intl-de/artist/1dfeR4HaWDbWqFHLkxsg1d").unwrap(), ("artist".into(), "1dfeR4HaWDbWqFHLkxsg1d".into()));
    assert_eq!(parse_media_id("https://open.spotify.com/episode/512ojhOuo1ktJprKbVcKyQ").unwrap().0, "episode");
    assert_eq!(parse_media_id("spotify:show:5CfCWKI5pZ28U0uOzXkDHe").unwrap().0, "show");
    for bad in ["spotify:local:::x:1", "spotify:track:../x", "https://evil.com/track/abc", "https://open.spotify.com/user/jane", "nonsense", "spotify:track:"] {
        assert!(parse_media_id(bad).is_err(), "{bad}");
    }
    assert_eq!(play_body("track", "abc"), json!({"uris": ["spotify:track:abc"]}));
    assert_eq!(play_body("episode", "abc"), json!({"uris": ["spotify:episode:abc"]}));
    assert_eq!(play_body("album", "abc"), json!({"context_uri": "spotify:album:abc"}));
    assert_eq!(play_body("playlist", "abc"), json!({"context_uri": "spotify:playlist:abc"}));
    assert_eq!(repeat_from_ha("all").unwrap(), "context");
    assert_eq!(repeat_from_ha("one").unwrap(), "track");
    assert!(repeat_from_ha("sometimes").is_err());
    assert_eq!(repeat_to_ha("track"), "one");
}

#[test]
fn error_fixtures_map() {
    assert_eq!(map_api_error(401, None, E401), SpotifyError::Unauthorized);
    assert_eq!(map_api_error(403, None, E403), SpotifyError::PremiumRequired);
    assert!(map_api_error(403, None, E403).to_string().contains("Premium"));
    assert_eq!(map_api_error(404, None, E404), SpotifyError::NoActiveDevice);
    assert_eq!(map_api_error(429, Some("7"), E429), SpotifyError::RateLimited(Duration::from_secs(7)));
    assert_eq!(map_api_error(429, None, E429), SpotifyError::RateLimited(Duration::from_secs(5)));
    assert_eq!(map_api_error(500, None, "<html>"), SpotifyError::Http(500, "request failed".into()));
    assert_eq!(
        map_api_error(403, None, r#"{"error":{"status":403,"message":"Restricted","reason":"VOLUME_CONTROL_DISALLOW"}}"#),
        SpotifyError::Http(403, "Restricted (VOLUME_CONTROL_DISALLOW)".into())
    );
}

#[test]
fn browse_nodes_from_fixtures() {
    let pl: Vec<BrowseMedia> = items(&j(PLAYLISTS), None).into_iter().filter_map(playlist_node).collect();
    assert_eq!(pl.len(), 2);
    assert_eq!(pl[0].media_content_id, "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M");
    assert_eq!(pl[0].thumbnail.as_deref(), Some("https://i.scdn.co/image/pl1"));
    assert!(pl[0].can_play && pl[0].can_expand);
    assert_eq!(pl[1].thumbnail, None);
    let tr: Vec<BrowseMedia> = items(&j(PLAYLIST_TRACKS), Some("track")).into_iter().filter_map(|t| track_node(t, None)).collect();
    assert_eq!(tr.len(), 2, "local files and removed tracks are skipped");
    assert_eq!(tr[0].title, "Bohemian Rhapsody – Queen");
    assert_eq!(tr[0].thumbnail.as_deref(), Some("https://i.scdn.co/image/medium"));
    assert_eq!(tr[1].title, "Under Pressure – Queen, David Bowie");
    assert!(tr[1].can_play && !tr[1].can_expand);
    let r = root("Spotify Jane");
    let ids: Vec<&str> = r.children.as_ref().unwrap().iter().map(|c| c.media_content_id.as_str()).collect();
    assert_eq!(ids, [LIB_PLAYLISTS, LIB_TRACKS, LIB_ALBUMS, LIB_RECENT, LIB_TOP_ARTISTS, LIB_TOP_TRACKS]);
    assert!(ids.iter().all(|i| library_title(i).is_some()));
}

// ---------------------------------------------------------------- fake Spotify

#[derive(Default)]
struct Fake {
    log: Mutex<Vec<String>>,
    valid_refresh: Mutex<String>,
    refreshes: AtomicUsize,
    fail_next_401: AtomicBool,
    premium: AtomicBool,
    rate_limit_once: AtomicBool,
    /// Library writes answer 403 "Insufficient client scope" (a link made before the scope was added).
    no_library_scope: AtomicBool,
}

fn json_resp(status: u16, body: &str) -> Response {
    (StatusCode::from_u16(status).unwrap(), [("content-type", "application/json")], body.to_owned()).into_response()
}

fn handle(f: &Fake, method: HMethod, uri: Uri, headers: HeaderMap, body: String) -> Response {
    let path = uri.path().to_owned();
    if path == "/acc/api/token" {
        let form: std::collections::HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
        assert_eq!(form.get("client_id").map(String::as_str), Some("abc123"));
        match form.get("grant_type").map(String::as_str) {
            Some("refresh_token") => {
                let rt = form.get("refresh_token").cloned().unwrap_or_default();
                if rt.is_empty() || rt != *f.valid_refresh.lock() {
                    f.log.lock().push("token refresh denied".into());
                    return json_resp(400, TOKEN_INVALID_GRANT);
                }
                let n = f.refreshes.fetch_add(1, Ordering::SeqCst) + 2;
                f.log.lock().push("token refresh".into());
                if n == 2 {
                    *f.valid_refresh.lock() = "rt-2".into();
                    return json_resp(200, TOKEN_REFRESH);
                }
                // Later refreshes don't rotate the refresh token.
                return json_resp(200, &json!({"access_token": format!("at-{n}"), "token_type": "Bearer", "expires_in": 3600}).to_string());
            }
            _ => return json_resp(400, r#"{"error":"unsupported_grant_type"}"#),
        }
    }
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !auth.starts_with("Bearer at-") || f.fail_next_401.swap(false, Ordering::SeqCst) {
        f.log.lock().push(format!("401 {path}"));
        return json_resp(401, E401);
    }
    let pq = uri.path_and_query().map(|p| p.as_str().to_owned()).unwrap_or_default();
    match (method.as_str(), path.as_str()) {
        ("GET", "/v1/me") => json_resp(200, ME),
        ("GET", "/v1/me/player") => {
            if f.rate_limit_once.swap(false, Ordering::SeqCst) {
                return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")], E429.to_owned()).into_response();
            }
            json_resp(200, PLAYER)
        }
        ("GET", "/v1/me/player/devices") => json_resp(200, DEVICES),
        ("GET", "/v1/me/playlists") => json_resp(200, PLAYLISTS),
        ("GET", "/v1/playlists/37i9dQZF1DXcBWIGoYBM5M") => {
            json_resp(200, r#"{"name":"Today's Top Hits","uri":"spotify:playlist:37i9dQZF1DXcBWIGoYBM5M","images":[{"url":"https://i.scdn.co/image/pl1"}]}"#)
        }
        ("GET", "/v1/playlists/37i9dQZF1DXcBWIGoYBM5M/tracks") => json_resp(200, PLAYLIST_TRACKS),
        ("GET", "/v1/search") => {
            f.log.lock().push(format!("GET {pq}"));
            json_resp(200, SEARCH)
        }
        ("GET", "/v1/me/player/queue") => json_resp(200, QUEUE),
        (m @ ("PUT" | "DELETE"), p)
            if p.starts_with("/v1/me/tracks")
                || p.starts_with("/v1/me/albums")
                || p.starts_with("/v1/me/episodes")
                || (p.starts_with("/v1/playlists/") && p.ends_with("/followers")) =>
        {
            f.log.lock().push(format!("{m} {pq}"));
            if f.no_library_scope.load(Ordering::SeqCst) {
                return json_resp(403, E403_SCOPE);
            }
            StatusCode::OK.into_response()
        }
        (m @ ("PUT" | "POST"), p) if p.starts_with("/v1/me/player") => {
            f.log.lock().push(format!("{m} {pq} {body}").trim_end().to_owned());
            if f.premium.load(Ordering::SeqCst) {
                return json_resp(403, E403);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        _ => json_resp(404, r#"{"error":{"status":404,"message":"Not found."}}"#),
    }
}

async fn fake_spotify() -> (Arc<Fake>, String) {
    let fake = Arc::new(Fake::default());
    let f = fake.clone();
    let app = axum::Router::new().fallback(move |m: HMethod, u: Uri, h: HeaderMap, b: String| {
        let f = f.clone();
        async move { handle(&f, m, u, h, b) }
    });
    let addr = crate::testkit::serve(app).await;
    (fake, format!("http://{addr}"))
}

/// Options of an entry linked through the generic flow.
fn options(base: &str) -> Map<String, Value> {
    serde_json::from_value(json!({"_test_accounts_url": format!("{base}/acc"), "_test_api_url": base})).unwrap()
}

/// Options of an entry linked by the former Spotify-only flow.
fn legacy_options(base: &str, refresh: &str) -> Map<String, Value> {
    let mut o = options(base);
    for (k, v) in [("client_id", "abc123"), ("redirect_uri", LEGACY_REDIRECT_URI), ("refresh_token", refresh), ("display_name", "Bob"), ("user_id", "bob")] {
        o.insert(k.into(), json!(v));
    }
    o
}

async fn wait_state(hub: &Arc<Hub>, id: &str, want: &str) -> crate::core::State {
    for _ in 0..80 {
        if let Some(s) = hub.states.get(id).filter(|s| s.state == want) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{id} never became {want}: {:?}", hub.states.get(id));
}

async fn call(hub: &Arc<Hub>, id: &str, service: &str, data: Value) -> Result<Value> {
    let owner = hub.services.owner(id).expect("owner");
    owner
        .handle_service(
            hub.clone(),
            ServiceCall {
                domain: "media_player".into(),
                service: service.into(),
                entity_ids: vec![id.into()],
                data: data.as_object().cloned().unwrap_or_default(),
                context: Context::new(),
                actor: None,
            },
        )
        .await
}

fn entry_options(hub: &Arc<Hub>, entry_id: &str) -> Map<String, Value> {
    hub.storage.get::<ConfigEntry>(&format!("config_entries/{entry_id}")).unwrap().unwrap().options
}

#[tokio::test]
async fn e2e_link_poll_control_browse() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    // Not signed in: setup asks to Connect.
    let e = mgr.create_entry(DOMAIN, "Spotify", options(&base)).await.unwrap_err();
    assert!(format!("{e:#}").contains("Connect"), "{e:#}");
    // What the generic OAuth2 flow leaves behind after the code exchange.
    oauth2::set_credential(&hub, DOMAIN, &oauth2::AppCredential { client_id: "abc123".into(), client_secret: String::new() }).unwrap();
    *fake.valid_refresh.lock() = "rt-1".into();
    let exp = chrono::Utc::now().timestamp() + 3600;
    oauth2::store_token(&hub, "sp1", &oauth2::Token { access_token: "at-1".into(), refresh_token: Some("rt-1".into()), expires_at: exp, ..Default::default() })
        .unwrap();
    let entry = mgr.create_entry_with_id("sp1", DOMAIN, "Spotify", options(&base)).await.unwrap();

    let id = "media_player.spotify_jane_doe";
    let st = wait_state(&hub, id, "playing").await;
    assert_eq!(st.attributes["media_title"], "Bohemian Rhapsody");
    assert_eq!(st.attributes["source_list"], json!(["Kitchen Speaker", "Living Room TV"]));
    assert_eq!(st.attributes["user"], "janedoe");
    assert_eq!(st.attributes["product"], "premium");
    assert_eq!(st.attributes["friendly_name"], "Spotify Jane Doe");
    // The account is remembered; the token from the code exchange is used as is.
    let o = entry_options(&hub, &entry.entry_id);
    assert_eq!(o["display_name"], "Jane Doe");
    assert_eq!(o["user_id"], "janedoe");

    // Services → requests seen by the fake.
    for (svc, data) in [
        ("media_pause", json!({})),
        ("media_next_track", json!({})),
        ("media_previous_track", json!({})),
        ("media_seek", json!({"seek_position": 30.5})),
        ("volume_set", json!({"volume_level": 0.5})),
        ("shuffle_set", json!({"shuffle": false})),
        ("repeat_set", json!({"repeat": "one"})),
        ("select_source", json!({"source": "living room tv"})),
        ("play_media", json!({"media_content_id": "https://open.spotify.com/intl-de/album/1GbtB4zTqAsyfZEsm1RZfx?si=x", "media_content_type": "music"})),
        ("play_media", json!({"media_content_id": "spotify:track:4u7EnebtmKWzUH433cf5Qv"})),
        ("play_media", json!({"media_content_id": "spotify:track:2fuCquhmrzHpu5xcA1ci9x", "enqueue": "add"})),
    ] {
        call(&hub, id, svc, data).await.unwrap_or_else(|e| panic!("{svc}: {e:#}"));
    }
    let log = fake.log.lock().clone();
    let cmds: Vec<&str> = log.iter().filter(|l| l.starts_with("PUT") || l.starts_with("POST")).map(String::as_str).collect();
    assert_eq!(
        cmds,
        [
            "PUT /v1/me/player/pause",
            "POST /v1/me/player/next",
            "POST /v1/me/player/previous",
            "PUT /v1/me/player/seek?position_ms=30500",
            "PUT /v1/me/player/volume?volume_percent=50",
            "PUT /v1/me/player/shuffle?state=false",
            "PUT /v1/me/player/repeat?state=track",
            r#"PUT /v1/me/player {"device_ids":["dev-living"],"play":false}"#,
            r#"PUT /v1/me/player/play {"context_uri":"spotify:album:1GbtB4zTqAsyfZEsm1RZfx"}"#,
            r#"PUT /v1/me/player/play {"uris":["spotify:track:4u7EnebtmKWzUH433cf5Qv"]}"#,
            "POST /v1/me/player/queue?uri=spotify%3Atrack%3A2fuCquhmrzHpu5xcA1ci9x",
        ]
    );
    assert!(call(&hub, id, "select_source", json!({"source": "Nope"})).await.unwrap_err().to_string().contains("unknown Spotify device"));
    assert!(call(&hub, id, "play_media", json!({"media_content_id": "https://evil.example/track/x"})).await.is_err());
    assert!(call(&hub, id, "turn_on", json!({})).await.is_err());

    // Expired access token: refresh + retry.
    let before = fake.refreshes.load(Ordering::SeqCst);
    fake.fail_next_401.store(true, Ordering::SeqCst);
    call(&hub, id, "media_play", json!({})).await.unwrap();
    // (A background poll may hit the 401 first; either way one refresh happens and the command goes through.)
    assert!(fake.refreshes.load(Ordering::SeqCst) > before);
    assert_eq!(oauth2::token(&hub, "sp1").unwrap().refresh_token.as_deref(), Some("rt-2"), "rotated refresh token stored");
    let log2 = fake.log.lock().clone();
    assert!(log2.iter().any(|l| l.starts_with("401 ")));
    assert_eq!(log2.iter().rev().find(|l| l.starts_with("PUT") || l.starts_with("POST")).unwrap(), "PUT /v1/me/player/play");

    // Premium required is reported clearly.
    fake.premium.store(true, Ordering::SeqCst);
    let e = call(&hub, id, "media_next_track", json!({})).await.unwrap_err();
    assert_eq!(spotify_error(&e), Some(&SpotifyError::PremiumRequired));
    assert!(e.to_string().contains("Premium"));
    fake.premium.store(false, Ordering::SeqCst);

    // Browse through the generic media browser.
    let root = crate::integrations::media_source::browse(&hub, Some(id), None, None).await.unwrap();
    assert_eq!(
        root.children.as_ref().unwrap().iter().filter(|c| c.media_content_id.starts_with("spotify://library/")).count(),
        6,
        "plus the generic media sources child"
    );
    let pls = crate::integrations::media_source::browse(&hub, Some(id), Some(LIB_PLAYLISTS), None).await.unwrap();
    assert_eq!(pls.title, "Playlists");
    assert_eq!(pls.children.as_ref().unwrap().len(), 2);
    let pl = crate::integrations::media_source::browse(&hub, Some(id), Some("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"), None).await.unwrap();
    assert_eq!(pl.title, "Today's Top Hits");
    assert!(pl.can_play);
    let tracks = pl.children.unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].media_content_id, "spotify:track:4u7EnebtmKWzUH433cf5Qv");
    assert!(log.iter().all(|l| !l.contains("at-") && !l.contains("rt-")), "no tokens in request logs");
}

#[tokio::test]
async fn legacy_link_is_migrated_and_keeps_working() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    // Stored by the former Spotify-only flow: refresh token + client in the options.
    *fake.valid_refresh.lock() = "rt-legacy".into();
    hub.storage
        .set(
            "spotify/pending/0123456789abcdef0123456789abcdef",
            &json!({"entry_id": "old", "verifier": "v", "redirect_uri": LEGACY_REDIRECT_URI, "created": 0}),
        )
        .unwrap();
    let entry = mgr.create_entry(DOMAIN, "Spotify", legacy_options(&base, "rt-legacy")).await.unwrap();
    assert!(mgr.entry_status(&entry).error.is_none(), "{:?}", mgr.entry_status(&entry).error);

    // Same entity as before; the first request refreshed with the legacy token.
    let st = wait_state(&hub, "media_player.spotify_bob", "playing").await;
    assert_eq!(st.attributes["media_title"], "Bohemian Rhapsody");
    assert_eq!(fake.refreshes.load(Ordering::SeqCst), 1);
    let t = oauth2::token(&hub, &entry.entry_id).unwrap();
    assert_eq!(t.refresh_token.as_deref(), Some("rt-2"), "rotated token stored in the generic store");
    assert_eq!(t.client_id.as_deref(), Some("abc123"), "pinned to the client it was issued to");
    assert_eq!(oauth2::link_state(&hub, &entry.entry_id), "linked");
    assert_eq!(oauth2::credential(&hub, DOMAIN).unwrap().client_id, "abc123", "Reconnect needs no new credentials");
    let o = entry_options(&hub, &entry.entry_id);
    for k in ["refresh_token", "client_id", "redirect_uri"] {
        assert!(!o.contains_key(k), "{k} left in the options");
    }
    assert_eq!(o["display_name"], "Bob");
    assert!(hub.storage.scan::<Value>("spotify/pending/").unwrap().is_empty());
    call(&hub, "media_player.spotify_bob", "media_pause", json!({})).await.unwrap();

    // A reload uses the migrated token as is.
    mgr.update_entry(&entry.entry_id, None, None, None).await.unwrap();
    wait_state(&hub, "media_player.spotify_bob", "playing").await;
    assert_eq!(fake.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn legacy_link_refreshes_with_its_own_client() {
    let (_fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    // Application credentials of another Spotify app are already stored: the
    // migrated token still refreshes with the client it was issued to (the
    // fake refuses any other client id).
    oauth2::set_credential(&hub, DOMAIN, &oauth2::AppCredential { client_id: "other999".into(), client_secret: "s".into() }).unwrap();
    *_fake.valid_refresh.lock() = "rt-legacy".into();
    mgr.create_entry(DOMAIN, "Spotify", legacy_options(&base, "rt-legacy")).await.unwrap();
    wait_state(&hub, "media_player.spotify_bob", "playing").await;
    assert_eq!(oauth2::credential(&hub, DOMAIN).unwrap().client_id, "other999", "stored credentials untouched");
}

#[tokio::test]
async fn legacy_migration_keeps_an_existing_generic_token() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    *fake.valid_refresh.lock() = "rt-new".into();
    let exp = chrono::Utc::now().timestamp() + 3600;
    oauth2::store_token(
        &hub,
        "sp2",
        &oauth2::Token { access_token: "at-9".into(), refresh_token: Some("rt-new".into()), expires_at: exp, ..Default::default() },
    )
    .unwrap();
    mgr.create_entry_with_id("sp2", DOMAIN, "Spotify", legacy_options(&base, "rt-stale")).await.unwrap();
    wait_state(&hub, "media_player.spotify_bob", "playing").await;
    let t = oauth2::token(&hub, "sp2").unwrap();
    assert_eq!((t.access_token.as_str(), t.refresh_token.as_deref()), ("at-9", Some("rt-new")));
    assert_eq!(fake.refreshes.load(Ordering::SeqCst), 0);
    assert!(!entry_options(&hub, "sp2").contains_key("refresh_token"));
}

#[tokio::test]
async fn e2e_revoked_refresh_token_asks_to_reconnect() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    *fake.valid_refresh.lock() = "rt-good".into();
    let entry = mgr.create_entry(DOMAIN, "Spotify", legacy_options(&base, "rt-revoked")).await.unwrap();
    let mut st = wait_state(&hub, "media_player.spotify_bob", "unavailable").await;
    for _ in 0..50 {
        if oauth2::link_state(&hub, &entry.entry_id) == "reauth_required" && st.attributes.contains_key("error") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        st = hub.states.get("media_player.spotify_bob").unwrap();
    }
    assert_eq!(oauth2::link_state(&hub, &entry.entry_id), "reauth_required");
    assert!(st.attributes["error"].as_str().unwrap().contains("Reconnect"));
    assert!(call(&hub, "media_player.spotify_bob", "media_play", json!({})).await.unwrap_err().to_string().contains("Reconnect"));
}

/// Reconnect of a revoked link runs the hub's reauth flow: it signs in again
/// with the redirect URI the user's Spotify app was registered with (the
/// legacy `/api/spotify/callback`), keeps the entry, and the player comes
/// back; the new grant then refreshes as usual.
#[tokio::test]
async fn e2e_reauth_flow_reconnects_a_revoked_link() {
    use crate::flows::{FlowManager, FlowResult};
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    let fm = FlowManager::new(mgr.clone(), crate::plugins::PluginManager::new(hub.clone()));
    *fake.valid_refresh.lock() = "rt-good".into();
    let entry = mgr.create_entry(DOMAIN, "Spotify", legacy_options(&base, "rt-revoked")).await.unwrap();
    let state = || mgr.entry_status(&mgr.entry(&entry.entry_id).unwrap()).state;
    for _ in 0..50 {
        if state() == "reauth_required" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(state(), "reauth_required");
    assert_eq!(fm.capabilities(DOMAIN)["reauth"], true, "Reconnect runs the reauth flow");

    // The migrated application credentials are reused: straight to the provider's page.
    let v = fm.start_entry(&entry.entry_id, "reauth", Some(LEGACY_REDIRECT_URI.into())).await.unwrap();
    let FlowResult::External { step_id, url, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!(step_id, crate::flows::OAUTH_STEP);
    let u = url::Url::parse(url).unwrap();
    assert_eq!(u.host_str(), Some("accounts.spotify.com"), "consent page URL only built, never fetched");
    let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    assert_eq!((q["client_id"].as_str(), q["redirect_uri"].as_str()), ("abc123", LEGACY_REDIRECT_URI));
    let pending = oauth2::take_pending(&hub, &q["state"]).unwrap();
    assert_eq!((pending.flow_id.as_deref(), pending.redirect_uri.as_str()), (Some(v.flow_id.as_str()), LEGACY_REDIRECT_URI));

    // The callback exchanged the code (new grant): the flow re-links the same entry.
    let exp = chrono::Utc::now().timestamp() + 3600;
    let grant = oauth2::Token { access_token: "at-new".into(), refresh_token: Some("rt-good".into()), expires_at: exp, ..Default::default() };
    let view = fm.oauth_done(&v.flow_id, DOMAIN, grant).await.unwrap();
    assert!(matches!(view.result, FlowResult::CreateEntry { .. }), "{view:?}");
    let done = fm.get(&v.flow_id).await.unwrap().entry.unwrap();
    assert_eq!((done.entry.entry_id.as_str(), done.state), (entry.entry_id.as_str(), "loaded"));
    assert_eq!(state(), "loaded");
    assert_eq!(mgr.entries().len(), 1);
    assert_eq!(oauth2::link_state(&hub, &entry.entry_id), "linked");
    wait_state(&hub, "media_player.spotify_bob", "playing").await;

    // The new grant expires: refreshed with its refresh token, still loaded.
    let mut t = oauth2::token(&hub, &entry.entry_id).unwrap();
    t.expires_at = 1;
    oauth2::store_token(&hub, &entry.entry_id, &t).unwrap();
    call(&hub, "media_player.spotify_bob", "media_pause", json!({})).await.unwrap();
    assert_eq!(fake.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(oauth2::token(&hub, &entry.entry_id).unwrap().refresh_token.as_deref(), Some("rt-2"));
    assert_eq!(state(), "loaded");
}

#[tokio::test]
async fn rate_limit_is_surfaced_with_retry_after() {
    let (fake, base) = fake_spotify().await;
    let c = Client::new(&base);
    fake.rate_limit_once.store(true, Ordering::SeqCst);
    let e = c.call("at-1", Method::GET, "/v1/me/player", None).await.unwrap_err();
    assert_eq!(spotify_error(&e), Some(&SpotifyError::RateLimited(Duration::from_secs(1))));
    assert_eq!(c.call("at-1", Method::GET, "/v1/me/player", None).await.unwrap().unwrap()["is_playing"], true);
    assert!(c.call("at-1", Method::PUT, "/v1/me/player/pause", None).await.unwrap().is_none(), "204 → None");
}

#[test]
fn schema_has_no_credentials() {
    let s = Spotify.config_schema();
    for k in ["refresh_token", "client_id", "client_secret", "authorization_response", "redirect_uri"] {
        assert!(s["properties"].get(k).is_none(), "{k}: credentials live in the OAuth2 stores");
    }
}

// ---------------------------------------------------------------- search, play_on, queue, library

#[test]
fn search_types_from_ha_types_and_classes() {
    let v = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(search_types(&[]).unwrap(), DEFAULT_SEARCH_TYPES);
    assert_eq!(search_types(&v(&["playlist"])).unwrap(), ["playlist"]);
    assert_eq!(search_types(&v(&["podcast", "episode", "track"])).unwrap(), ["track", "show", "episode"], "Spotify order, HA podcast = show");
    assert_eq!(search_types(&v(&["music", "playlist"])).unwrap(), ["track", "artist", "album", "playlist"]);
    assert_eq!(search_types(&v(&["book", "spotify://artist"])).unwrap(), ["artist", "audiobook"]);
    assert!(search_types(&v(&["movie"])).is_err());
}

#[test]
fn search_results_per_type() {
    let all = search_results(&j(SEARCH), SEARCH_TYPES);
    let got: Vec<(&str, &str, &str, bool, bool)> =
        all.iter().map(|b| (b.media_class.as_str(), b.media_content_type.as_str(), b.media_content_id.as_str(), b.can_play, b.can_expand)).collect();
    assert_eq!(
        got,
        [
            ("track", "track", "spotify:track:4vLYewWIvqHfKtJDk8c8tq", true, false),
            ("artist", "artist", "spotify:artist:0kbYTNQb4Pb1rPbbaF0pT4", true, true),
            ("album", "album", "spotify:album:1weenld61qoidwYuZ1GESA", true, true),
            ("playlist", "playlist", "spotify:playlist:37i9dQZF1DX4WYpdgoIcn6", true, true),
            ("podcast", "podcast", "spotify:show:5CfCWKI5pZ28U0uOzXkDHe", true, false),
            ("episode", "episode", "spotify:episode:512ojhOuo1ktJprKbVcKyQ", true, false),
            ("podcast", "audiobook", "spotify:audiobook:7iHfbu1YPACw6oZPAFJtqe", true, false),
        ],
        "null playlist entries skipped"
    );
    assert_eq!(all[0].title, "So What – Miles Davis");
    assert_eq!(all[0].thumbnail.as_deref(), Some("https://i.scdn.co/image/kob300"));
    assert_eq!(all[3].title, "Jazz for a Romantic Dinner");
    assert_eq!(all[4].title, "Jazz Talk – Some Network");
    assert_eq!(all[6].title, "Kind of Blue: The Story – A. Author");
    // Only the asked types are read.
    assert_eq!(search_results(&j(SEARCH), &["playlist"]).len(), 1);
    // Audiobooks play as a context.
    assert_eq!(parse_media_id("spotify:audiobook:7iHfbu1YPACw6oZPAFJtqe").unwrap().0, "audiobook");
    assert_eq!(play_body("audiobook", "x"), json!({"context_uri": "spotify:audiobook:x"}));

    let r = search_response("media_player.spotify_jane", &search_results(&j(SEARCH), &["playlist"]), &["playlist"]);
    let one = &r["media_player.spotify_jane"];
    assert_eq!(one["result_media_class"], "playlist");
    let item = &one["result"][0];
    assert_eq!(item["media_content_id"], "spotify:playlist:37i9dQZF1DX4WYpdgoIcn6");
    assert_eq!(item["title"], "Jazz for a Romantic Dinner");
    assert_eq!(item["thumbnail"], "https://i.scdn.co/image/romjazz");
    assert_eq!(item["can_play"], true);
    assert_eq!(search_response("x", &[], &["track", "album"])["x"]["result_media_class"], Value::Null);
}

#[test]
fn queue_parsing() {
    let q = parse_queue(&j(QUEUE), 10);
    assert_eq!(q["currently_playing"]["title"], "Bohemian Rhapsody");
    let items = q["queue"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["artist"], "Queen, David Bowie");
    assert_eq!(items[0]["album"], "Hot Space");
    assert_eq!(items[0]["duration"], 248.0);
    assert_eq!(items[0]["media_content_id"], "spotify:track:2fuCquhmrzHpu5xcA1ci9x");
    assert_eq!(items[1]["media_content_type"], "episode");
    assert_eq!(items[1]["artist"], "Jazz Talk");
    assert_eq!(items[1]["thumbnail"], "https://i.scdn.co/image/show");
    assert_eq!(items[2]["thumbnail"], Value::Null);
    assert_eq!(parse_queue(&j(QUEUE), 1)["queue"].as_array().unwrap().len(), 1);
    assert_eq!(parse_queue(&json!({}), 5), json!({"currently_playing": null, "queue": []}));
}

#[test]
fn library_requests() {
    let r = |k: &str, save: bool| library_request(k, "abc", save).map(|(m, p)| format!("{m} {p}"));
    assert_eq!(r("track", true).unwrap(), "PUT /v1/me/tracks?ids=abc");
    assert_eq!(r("track", false).unwrap(), "DELETE /v1/me/tracks?ids=abc");
    assert_eq!(r("album", true).unwrap(), "PUT /v1/me/albums?ids=abc");
    assert_eq!(r("show", true).unwrap(), "PUT /v1/me/shows?ids=abc");
    assert_eq!(r("playlist", true).unwrap(), "PUT /v1/playlists/abc/followers");
    assert_eq!(r("playlist", false).unwrap(), "DELETE /v1/playlists/abc/followers");
    assert!(r("artist", true).is_err());
}

#[test]
fn connect_device_resolution() {
    let devs = parse_devices(&j(DEVICES));
    let n = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let found = |names: &[&str]| match resolve_device(&devs, &n(names)) {
        Resolve::Found(d) => d.id.clone(),
        other => panic!("{names:?}: {other:?}"),
    };
    assert_eq!(found(&["living room tv"]), "dev-living", "name, any case");
    assert_eq!(found(&["Living-Room TV"]), "dev-living", "punctuation ignored");
    assert_eq!(found(&["dev-kitchen"]), "dev-kitchen", "device id");
    assert_eq!(found(&["Kitchen"]), "dev-kitchen", "room name inside the device name");
    assert_eq!(found(&["telly", "Living Room TV", "Lounge"]), "dev-living", "Alfred's name for the speaker");
    assert_eq!(found(&["the kitchen speaker please", "Kitchen"]), "dev-kitchen", "falls through to the next name");
    assert_eq!(resolve_device(&devs, &n(&["Bedroom"])), Resolve::NotFound);
    assert_eq!(resolve_device(&devs, &n(&["kit"])), Resolve::NotFound, "whole words only");
    let two = vec![
        Device { id: "a".into(), name: "Living Room TV".into(), ..Default::default() },
        Device { id: "b".into(), name: "Living Room Sonos".into(), ..Default::default() },
    ];
    assert_eq!(resolve_device(&two, &n(&["living room"])), Resolve::Ambiguous(vec!["Living Room TV".into(), "Living Room Sonos".into()]));
    assert!(matches!(resolve_device(&two, &n(&["living room", "Living Room Sonos"])), Resolve::Found(d) if d.id == "b"), "a later, exact name settles it");
}

#[test]
fn scope_error_maps() {
    assert_eq!(map_api_error(403, None, E403_SCOPE), SpotifyError::InsufficientScope);
    assert!(SpotifyError::InsufficientScope.to_string().contains("Reconnect"));
    for s in ["user-library-modify", "playlist-modify-public", "playlist-modify-private"] {
        assert!(SCOPES.contains(&s), "{s}");
    }
}

/// A linked account on the fake Web API (new-style link); returns the player id.
async fn linked(hub: &Arc<Hub>, base: &str, fake: &Fake) -> (Arc<IntegrationManager>, String) {
    let mgr = IntegrationManager::new(hub.clone());
    oauth2::set_credential(hub, DOMAIN, &oauth2::AppCredential { client_id: "abc123".into(), client_secret: String::new() }).unwrap();
    *fake.valid_refresh.lock() = "rt-1".into();
    let exp = chrono::Utc::now().timestamp() + 3600;
    oauth2::store_token(hub, "sp1", &oauth2::Token { access_token: "at-1".into(), refresh_token: Some("rt-1".into()), expires_at: exp, ..Default::default() })
        .unwrap();
    mgr.create_entry_with_id("sp1", DOMAIN, "Spotify", options(base)).await.unwrap();
    let id = "media_player.spotify_jane_doe".to_owned();
    wait_state(hub, &id, "playing").await;
    (mgr, id)
}

async fn svc(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<Value> {
    Ok(hub.call_service(domain, service, crate::core::Target::default(), data.as_object().cloned().unwrap_or_default(), Context::new()).await?.response)
}

fn commands(fake: &Fake, from: usize) -> Vec<String> {
    fake.log.lock()[from..].iter().filter(|l| ["PUT", "POST", "DELETE"].iter().any(|m| l.starts_with(m))).cloned().collect()
}

#[tokio::test]
async fn e2e_search_media() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let (_mgr, id) = linked(&hub, &base, &fake).await;
    let st = hub.states.get(&id).unwrap();
    assert_ne!(st.attributes["supported_features"].as_u64().unwrap() & crate::core::features::media_player::SEARCH_MEDIA, 0);

    let r =
        svc(&hub, "media_player", "search_media", json!({"entity_id": id, "search_query": "romantic jazz", "media_filter_classes": ["playlist"], "limit": 50}))
            .await
            .unwrap();
    let res = r[&id]["result"].as_array().unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res[0]["media_content_id"], "spotify:playlist:37i9dQZF1DX4WYpdgoIcn6");
    assert_eq!(res[0]["can_play"], true);
    let q = fake.log.lock().iter().rev().find(|l| l.starts_with("GET /v1/search")).cloned().unwrap();
    let u = url::Url::parse(&format!("http://x{}", q.trim_start_matches("GET "))).unwrap();
    let qp: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    assert_eq!(
        (qp["q"].as_str(), qp["type"].as_str(), qp["market"].as_str(), qp["limit"].as_str()),
        ("romantic jazz", "playlist", "from_token", "10"),
        "limit capped"
    );

    // Default types; a type string; errors.
    let r = svc(&hub, "media_player", "search_media", json!({"entity_id": id, "search_query": "miles"})).await.unwrap();
    assert_eq!(r[&id]["result"].as_array().unwrap().len(), 4, "track, album, artist, playlist");
    let r = svc(&hub, "media_player", "search_media", json!({"entity_id": id, "search_query": "jazz", "media_content_type": "podcast"})).await.unwrap();
    assert_eq!(r[&id]["result"][0]["media_content_id"], "spotify:show:5CfCWKI5pZ28U0uOzXkDHe");
    assert!(svc(&hub, "media_player", "search_media", json!({"entity_id": id})).await.unwrap_err().to_string().contains("search_query"));

    // Described for the assistant (list_services) with its response.
    let d = hub.describe_services();
    let s = d.iter().find(|x| x.domain == "media_player" && x.service == "search_media").unwrap();
    assert!(s.description.contains("media_content_id") && s.fields.contains_key("search_query"));
    for svc in ["play_on", "get_queue", "skip", "like", "unlike"] {
        assert!(d.iter().any(|x| x.domain == DOMAIN && x.service == svc), "{svc}");
    }
    // Searching is not a command (no "who changed it" attribution).
    assert!(hub.last_command(&id).is_none_or(|c| c.service != "media_player.search_media"));
}

#[tokio::test]
async fn e2e_play_on_named_speaker() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let (_mgr, id) = linked(&hub, &base, &fake).await;
    // Alfred knows the TV as "telly" (a cast media_player in the Lounge).
    let tv = hub.register_entity("cast", Some("tv1"), "media_player", "Living Room TV", None, Some("Lounge"), None);
    hub.registry.update_entity(&tv, |e| e.aliases = vec!["Telly".into()]);
    hub.set_state(&tv, "idle", Attributes::new(), Context::new());

    // By alias: transfer (the TV is not active) → volume → play.
    let n = fake.log.lock().len();
    let r = svc(&hub, DOMAIN, "play_on", json!({"device": "telly", "media_content_id": "spotify:playlist:37i9dQZF1DX4WYpdgoIcn6", "volume_level": 0.25}))
        .await
        .unwrap();
    assert_eq!(r[&id]["device"], "Living Room TV");
    assert_eq!(r[&id]["volume_level"], 0.25);
    assert_eq!(
        commands(&fake, n),
        [
            r#"PUT /v1/me/player {"device_ids":["dev-living"],"play":false}"#,
            "PUT /v1/me/player/volume?volume_percent=25&device_id=dev-living",
            r#"PUT /v1/me/player/play?device_id=dev-living {"context_uri":"spotify:playlist:37i9dQZF1DX4WYpdgoIcn6"}"#,
        ]
    );

    // By room (area): the Lounge's TV. The active kitchen speaker needs no transfer.
    let n = fake.log.lock().len();
    let r =
        svc(&hub, DOMAIN, "play_on", json!({"entity_id": id, "device": "lounge", "media_content_id": "spotify:track:4u7EnebtmKWzUH433cf5Qv"})).await.unwrap();
    assert_eq!(r[&id]["device"], "Living Room TV");
    let n2 = fake.log.lock().len();
    svc(&hub, DOMAIN, "play_on", json!({"device": "Kitchen", "shuffle": true})).await.unwrap();
    let all = commands(&fake, n);
    assert_eq!(all[1], r#"PUT /v1/me/player/play?device_id=dev-living {"uris":["spotify:track:4u7EnebtmKWzUH433cf5Qv"]}"#);
    assert_eq!(
        commands(&fake, n2),
        ["PUT /v1/me/player/play?device_id=dev-kitchen", "PUT /v1/me/player/shuffle?state=true&device_id=dev-kitchen"],
        "resume, no transfer"
    );

    // Not visible to Spotify Connect.
    let e =
        svc(&hub, DOMAIN, "play_on", json!({"device": "Bedroom", "media_content_id": "spotify:track:4u7EnebtmKWzUH433cf5Qv"})).await.unwrap_err().to_string();
    assert!(e.contains("off or not available to Spotify Connect") && e.contains("Kitchen Speaker, Living Room TV"), "{e}");
    assert!(svc(&hub, DOMAIN, "play_on", json!({})).await.unwrap_err().to_string().contains("device is required"));
    assert!(svc(&hub, DOMAIN, "play_on", json!({"device": "Kitchen", "media_content_id": "spotify:track:../x"})).await.is_err());
    // Targeting only another player is refused (it would bypass the permission gate).
    assert!(svc(&hub, DOMAIN, "play_on", json!({"entity_id": tv, "device": "Kitchen"})).await.unwrap_err().to_string().contains("target the Spotify player"));
    // With the Spotify player targeted too, the other player names the speaker.
    let r = svc(&hub, DOMAIN, "play_on", json!({"entity_id": [id.clone(), tv.clone()]})).await.unwrap();
    assert_eq!(r[&id]["device"], "Living Room TV");
}

#[tokio::test]
async fn e2e_queue_skip_and_library() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let (_mgr, id) = linked(&hub, &base, &fake).await;
    let r = svc(&hub, DOMAIN, "get_queue", json!({"limit": 2})).await.unwrap();
    assert_eq!(r[&id]["currently_playing"]["title"], "Bohemian Rhapsody");
    assert_eq!(r[&id]["queue"].as_array().unwrap().len(), 2);

    let n = fake.log.lock().len();
    svc(&hub, DOMAIN, "skip", json!({"count": 3})).await.unwrap();
    svc(&hub, DOMAIN, "like", json!({})).await.unwrap();
    svc(&hub, DOMAIN, "like", json!({"item": "album"})).await.unwrap();
    svc(&hub, DOMAIN, "like", json!({"item": "playlist"})).await.unwrap();
    let r = svc(&hub, DOMAIN, "unlike", json!({"media_content_id": "https://open.spotify.com/track/2fuCquhmrzHpu5xcA1ci9x"})).await.unwrap();
    assert_eq!(r[&id], json!({"uri": "spotify:track:2fuCquhmrzHpu5xcA1ci9x", "saved": false}));
    assert_eq!(
        commands(&fake, n),
        [
            "POST /v1/me/player/next",
            "POST /v1/me/player/next",
            "POST /v1/me/player/next",
            "PUT /v1/me/tracks?ids=4u7EnebtmKWzUH433cf5Qv",
            "PUT /v1/me/albums?ids=1GbtB4zTqAsyfZEsm1RZfx",
            "PUT /v1/playlists/37i9dQZF1DXcBWIGoYBM5M/followers",
            "DELETE /v1/me/tracks?ids=2fuCquhmrzHpu5xcA1ci9x",
        ]
    );
    assert!(svc(&hub, DOMAIN, "like", json!({"media_content_id": "spotify:artist:0kbYTNQb4Pb1rPbbaF0pT4"})).await.is_err());
}

#[tokio::test]
async fn e2e_missing_scope_asks_to_reconnect() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let (_mgr, id) = linked(&hub, &base, &fake).await;
    // Reads keep working with the old scopes: no re-link forced.
    svc(&hub, DOMAIN, "get_queue", json!({})).await.unwrap();
    assert_eq!(oauth2::link_state(&hub, "sp1"), "linked");
    // A library write is refused for the missing scope → Reconnect.
    fake.no_library_scope.store(true, Ordering::SeqCst);
    let e = svc(&hub, DOMAIN, "like", json!({})).await.unwrap_err();
    assert_eq!(spotify_error(&e), Some(&SpotifyError::InsufficientScope));
    assert_eq!(oauth2::link_state(&hub, "sp1"), "reauth_required");
    assert!(hub.notifications.list().iter().any(|n| n.message.contains("Reconnect") && n.message.contains("permission")));
    assert!(svc(&hub, DOMAIN, "like", json!({"entity_id": id})).await.unwrap_err().to_string().contains("Reconnect"));
}

/// A mood scene with music: source (Connect speaker) → volume → play_media.
#[tokio::test]
async fn e2e_scene_replays_music_on_a_speaker() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let (_mgr, id) = linked(&hub, &base, &fake).await;
    let n = fake.log.lock().len();
    let ents: Map<String, Value> = serde_json::from_value(
        json!({ &id: {"state": "playing", "media_content_id": "spotify:playlist:37i9dQZF1DX4WYpdgoIcn6", "source": "Living Room TV", "volume_level": 0.2} }),
    )
    .unwrap();
    crate::automation::engine::apply_scene_states(&hub, &ents, Context::new()).await;
    assert_eq!(
        commands(&fake, n),
        [
            r#"PUT /v1/me/player {"device_ids":["dev-living"],"play":true}"#,
            "PUT /v1/me/player/volume?volume_percent=20",
            r#"PUT /v1/me/player/play {"context_uri":"spotify:playlist:37i9dQZF1DX4WYpdgoIcn6"}"#,
        ]
    );
}
