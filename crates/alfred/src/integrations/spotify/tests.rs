use super::api::*;
use super::model::*;
use super::oauth::*;
use super::*;
use crate::core::Hub;
use axum::http::{HeaderMap, Method as HMethod, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::sync::atomic::AtomicUsize;
use tokio::net::TcpListener;

const ME: &str = include_str!("fixtures/me.json");
const PLAYER: &str = include_str!("fixtures/player.json");
const PLAYER_EPISODE: &str = include_str!("fixtures/player_episode.json");
const DEVICES: &str = include_str!("fixtures/devices.json");
const PLAYLISTS: &str = include_str!("fixtures/playlists.json");
const PLAYLIST_TRACKS: &str = include_str!("fixtures/playlist_tracks.json");
const TOKEN: &str = include_str!("fixtures/token.json");
const TOKEN_REFRESH: &str = include_str!("fixtures/token_refresh.json");
const TOKEN_INVALID_GRANT: &str = include_str!("fixtures/token_invalid_grant.json");
const E401: &str = include_str!("fixtures/error_401.json");
const E403: &str = include_str!("fixtures/error_403_premium.json");
const E404: &str = include_str!("fixtures/error_404_no_device.json");
const E429: &str = include_str!("fixtures/error_429.json");

fn j(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

fn test_hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    (hub, d)
}

// ---------------------------------------------------------------- PKCE / OAuth

#[test]
fn pkce_rfc7636_test_vector() {
    // RFC 7636 appendix B.
    assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    let v = new_verifier();
    assert_eq!(v.len(), 64);
    assert!(v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)));
    assert_ne!(v, new_verifier());
    let s = new_state();
    assert_eq!(s.len(), 32);
    assert!(s.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[test]
fn authorize_url_has_all_parameters() {
    let u = url::Url::parse(&authorize_url("https://accounts.spotify.com", "cid123", DEFAULT_REDIRECT_URI, "CHAL", "st8")).unwrap();
    assert_eq!(u.host_str(), Some("accounts.spotify.com"));
    assert_eq!(u.path(), "/authorize");
    let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "cid123");
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:8123/api/spotify/callback");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["code_challenge"], "CHAL");
    assert_eq!(q["state"], "st8");
    let scopes: Vec<&str> = q["scope"].split(' ').collect();
    for s in ["user-read-playback-state", "user-modify-playback-state", "user-read-currently-playing", "playlist-read-private", "playlist-read-collaborative", "user-library-read", "user-read-recently-played", "user-top-read", "user-read-private"] {
        assert!(scopes.contains(&s), "{s}");
    }
}

#[test]
fn redirect_uri_rules() {
    assert!(check_redirect_uri("http://127.0.0.1:8123/api/spotify/callback").is_ok());
    assert!(check_redirect_uri("http://[::1]:8123/api/spotify/callback").is_ok());
    assert!(check_redirect_uri("https://home.example.com/api/spotify/callback").is_ok());
    assert!(check_redirect_uri("http://localhost:8123/api/spotify/callback").is_err());
    assert!(check_redirect_uri("http://192.168.1.10:8123/api/spotify/callback").is_err());
    assert!(check_redirect_uri("https://x/cb#frag").is_err());
    assert!(check_redirect_uri("nope").is_err());
}

#[test]
fn pasted_redirect_urls() {
    let (c, s) = parse_authorization_response(" http://127.0.0.1:8123/api/spotify/callback?code=AQB%2Bx&state=abc ").unwrap();
    assert_eq!((c.as_str(), s.as_str()), ("AQB+x", "abc"));
    let (c, s) = parse_authorization_response("?state=s1&code=c1").unwrap();
    assert_eq!((c.as_str(), s.as_str()), ("c1", "s1"));
    assert!(parse_authorization_response("http://127.0.0.1/cb?error=access_denied&state=x").unwrap_err().to_string().contains("refused"));
    assert!(parse_authorization_response("http://127.0.0.1/cb?code=x").is_err());
    assert!(parse_authorization_response("").is_err());
}

#[test]
fn pending_authorizations_are_reused_single_use_and_expire() {
    let (hub, _d) = test_hub();
    let (s1, p1) = pending_for_entry(&hub, "e1", DEFAULT_REDIRECT_URI).unwrap();
    let (s2, p2) = pending_for_entry(&hub, "e1", DEFAULT_REDIRECT_URI).unwrap();
    assert_eq!((s1.as_str(), &p1), (s2.as_str(), &p2), "fresh pending is reused");
    let (s3, _) = pending_for_entry(&hub, "e2", DEFAULT_REDIRECT_URI).unwrap();
    assert_ne!(s1, s3);
    let (s4, _) = pending_for_entry(&hub, "e1", "https://other/cb").unwrap();
    assert_ne!(s1, s4, "redirect change makes a new one");
    assert_eq!(take_pending(&hub, &s1).unwrap().entry_id, "e1");
    assert!(take_pending(&hub, &s1).is_err(), "single use");
    assert!(take_pending(&hub, "../config_entries/x").is_err());
    let old = Pending { entry_id: "e3".into(), verifier: "v".into(), redirect_uri: DEFAULT_REDIRECT_URI.into(), created: chrono::Utc::now().timestamp() - PENDING_TTL_SECS - 5 };
    insert_pending(&hub, "0123456789abcdef0123456789abcdef", &old);
    assert!(take_pending(&hub, "0123456789abcdef0123456789abcdef").is_err(), "expired");
    clear_entry(&hub, "e2");
    assert!(take_pending(&hub, &s3).is_err());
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
    for bit in [crate::core::features::media_player::BROWSE_MEDIA, crate::core::features::media_player::SEEK, crate::core::features::media_player::SHUFFLE_SET, crate::core::features::media_player::REPEAT_SET, crate::core::features::media_player::SELECT_SOURCE, crate::core::features::media_player::VOLUME_SET] {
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
    assert_eq!(d[1], Device { id: "dev-living".into(), name: "Living Room TV".into(), kind: "TV".into(), is_active: false, volume_percent: Some(20.0), supports_volume: true });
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
    assert_eq!(map_api_error(403, None, r#"{"error":{"status":403,"message":"Restricted","reason":"VOLUME_CONTROL_DISALLOW"}}"#), SpotifyError::Http(403, "Restricted (VOLUME_CONTROL_DISALLOW)".into()));
    assert_eq!(map_token_error(400, TOKEN_INVALID_GRANT), SpotifyError::AuthRevoked("Refresh token revoked".into()));
    assert!(matches!(map_token_error(400, r#"{"error":"invalid_client","error_description":"Invalid redirect URI"}"#), SpotifyError::Token(m) if m.contains("redirect")));
    let t: TokenSet = serde_json::from_str(TOKEN).unwrap();
    assert_eq!((t.access_token.as_str(), t.expires_in, t.refresh_token.as_deref()), ("at-1", 3600, Some("rt-1")));
    let t: TokenSet = serde_json::from_str(TOKEN_REFRESH).unwrap();
    assert_eq!(t.refresh_token.as_deref(), Some("rt-2"));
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
    challenge: Mutex<Option<String>>,
    valid_refresh: Mutex<String>,
    refreshes: AtomicUsize,
    fail_next_401: AtomicBool,
    premium: AtomicBool,
    rate_limit_once: AtomicBool,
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
            Some("authorization_code") => {
                let ch = f.challenge.lock().clone();
                let ok = form.get("code").map(String::as_str) == Some("good-code") && form.get("redirect_uri").map(String::as_str) == Some(DEFAULT_REDIRECT_URI) && form.get("code_verifier").map(|v| challenge(v)) == ch;
                f.log.lock().push(format!("token code ok={ok}"));
                if !ok {
                    return json_resp(400, r#"{"error":"invalid_grant","error_description":"Invalid authorization code"}"#);
                }
                *f.valid_refresh.lock() = "rt-1".into();
                return json_resp(200, TOKEN);
            }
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
        ("GET", "/v1/playlists/37i9dQZF1DXcBWIGoYBM5M") => json_resp(200, r#"{"name":"Today's Top Hits","uri":"spotify:playlist:37i9dQZF1DXcBWIGoYBM5M","images":[{"url":"https://i.scdn.co/image/pl1"}]}"#),
        ("GET", "/v1/playlists/37i9dQZF1DXcBWIGoYBM5M/tracks") => json_resp(200, PLAYLIST_TRACKS),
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
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (fake, format!("http://{addr}"))
}

fn options(base: &str) -> Map<String, Value> {
    serde_json::from_value(json!({"client_id": "abc123", "redirect_uri": DEFAULT_REDIRECT_URI, "_test_accounts_url": format!("{base}/acc"), "_test_api_url": base})).unwrap()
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
    owner.handle_service(hub.clone(), ServiceCall { domain: "media_player".into(), service: service.into(), entity_ids: vec![id.into()], data: data.as_object().cloned().unwrap_or_default(), context: Context::new() }).await
}

/// The pending entity's authorize URL → (state, challenge).
fn link_params(hub: &Arc<Hub>, base: &str) -> (String, String, String) {
    let st = hub.states.get("media_player.spotify_link_account").expect("pending entity");
    assert_eq!(st.state, "unavailable");
    assert_eq!(st.attributes["link_required"], true);
    let url = st.attributes["authorize_url"].as_str().unwrap().to_owned();
    assert!(url.starts_with(&format!("{base}/acc/authorize?")));
    let u = url::Url::parse(&url).unwrap();
    let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    (q["state"].clone(), q["code_challenge"].clone(), url)
}

fn entry_options(hub: &Arc<Hub>, entry_id: &str) -> Map<String, Value> {
    hub.storage.get::<ConfigEntry>(&format!("config_entries/{entry_id}")).unwrap().unwrap().options
}

#[tokio::test]
async fn e2e_link_poll_control_browse() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    let entry = mgr.create_entry(DOMAIN, "Spotify", options(&base)).await.unwrap();

    // Pending authorization: link on the placeholder entity.
    let (state, chal, _) = link_params(&hub, &base);
    *fake.challenge.lock() = Some(chal);
    assert!(call(&hub, "media_player.spotify_link_account", "media_play", json!({})).await.unwrap_err().to_string().contains("not linked"));
    assert!(complete_authorization(&hub, &mgr, &state, "bad-code").await.is_err());
    assert!(complete_authorization(&hub, &mgr, &state, "good-code").await.is_err(), "state is single-use");

    // New link (the failed attempt consumed the pending one).
    mgr.update_entry(&entry.entry_id, None, None, None).await.unwrap();
    let (state, chal, _) = link_params(&hub, &base);
    *fake.challenge.lock() = Some(chal);
    let name = complete_authorization(&hub, &mgr, &state, "good-code").await.unwrap();
    assert_eq!(name, "Jane Doe");
    assert!(hub.states.get("media_player.spotify_link_account").is_none(), "placeholder removed");

    let id = "media_player.spotify_jane_doe";
    let st = wait_state(&hub, id, "playing").await;
    assert_eq!(st.attributes["media_title"], "Bohemian Rhapsody");
    assert_eq!(st.attributes["source_list"], json!(["Kitchen Speaker", "Living Room TV"]));
    assert_eq!(st.attributes["user"], "janedoe");
    assert_eq!(st.attributes["product"], "premium");
    assert_eq!(st.attributes["friendly_name"], "Spotify Jane Doe");
    // The reload refreshed with rt-1; the rotated token is persisted.
    let o = entry_options(&hub, &entry.entry_id);
    assert_eq!(o["refresh_token"], "rt-2");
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
    assert_eq!(root.children.as_ref().unwrap().iter().filter(|c| c.media_content_id.starts_with("spotify://library/")).count(), 6, "plus the generic media sources child");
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
async fn e2e_pasted_redirect_url_links_the_entry() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    let entry = mgr.create_entry(DOMAIN, "Spotify", options(&base)).await.unwrap();
    let (state, chal, _) = link_params(&hub, &base);
    *fake.challenge.lock() = Some(chal);
    let mut o = options(&base);
    o.insert("authorization_response".into(), json!(format!("{DEFAULT_REDIRECT_URI}?code=good-code&state={state}")));
    mgr.update_entry(&entry.entry_id, None, Some(o), None).await.unwrap();
    let st = mgr.entry_status(&mgr.entries().into_iter().find(|e| e.entry_id == entry.entry_id).unwrap());
    assert_eq!(st.state, "loaded", "{:?}", st.error);
    let o = entry_options(&hub, &entry.entry_id);
    assert!(o.get("authorization_response").is_none(), "pasted URL is cleared");
    assert_eq!(o["display_name"], "Jane Doe");
    wait_state(&hub, "media_player.spotify_jane_doe", "playing").await;
    // The access token from the code exchange was used: no refresh needed yet.
    assert_eq!(fake.refreshes.load(Ordering::SeqCst), 0);

    // A stale pasted URL fails clearly and is cleared too.
    let mut o = entry_options(&hub, &entry.entry_id);
    o.insert("authorization_response".into(), json!(format!("{DEFAULT_REDIRECT_URI}?code=good-code&state={state}")));
    mgr.update_entry(&entry.entry_id, None, Some(o), None).await.unwrap();
    let e = mgr.entries().into_iter().find(|e| e.entry_id == entry.entry_id).unwrap();
    let st = mgr.entry_status(&e);
    assert_eq!(st.state, "failed");
    assert!(st.error.unwrap().contains("expired"));
    assert!(e.options.get("authorization_response").is_none());
}

#[tokio::test]
async fn e2e_revoked_refresh_token_posts_a_new_link() {
    let (fake, base) = fake_spotify().await;
    let (hub, _d) = test_hub();
    let mgr = IntegrationManager::new(hub.clone());
    *fake.valid_refresh.lock() = "rt-good".into();
    let mut o = options(&base);
    o.insert("refresh_token".into(), json!("rt-revoked"));
    o.insert("display_name".into(), json!("Bob"));
    mgr.create_entry(DOMAIN, "Spotify", o).await.unwrap();
    let st = wait_state(&hub, "media_player.spotify_bob", "unavailable").await;
    for _ in 0..50 {
        if hub.states.get("media_player.spotify_bob").is_some_and(|s| s.attributes.contains_key("authorize_url")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let st = hub.states.get("media_player.spotify_bob").unwrap_or(st);
    assert_eq!(st.attributes["link_required"], true);
    assert!(st.attributes["authorize_url"].as_str().unwrap().contains("code_challenge="));
    assert!(call(&hub, "media_player.spotify_bob", "media_play", json!({})).await.unwrap_err().to_string().contains("linked again"));
}

#[tokio::test]
async fn rate_limit_is_surfaced_with_retry_after() {
    let (fake, base) = fake_spotify().await;
    let c = Client::new(&format!("{base}/acc"), &base, "abc123", None);
    fake.rate_limit_once.store(true, Ordering::SeqCst);
    let e = c.call("at-1", Method::GET, "/v1/me/player", None).await.unwrap_err();
    assert_eq!(spotify_error(&e), Some(&SpotifyError::RateLimited(Duration::from_secs(1))));
    assert_eq!(c.call("at-1", Method::GET, "/v1/me/player", None).await.unwrap().unwrap()["is_playing"], true);
    assert!(c.call("at-1", Method::PUT, "/v1/me/player/pause", None).await.unwrap().is_none(), "204 → None");
    let e = c.refresh("whatever").await.unwrap_err();
    assert!(matches!(spotify_error(&e), Some(SpotifyError::AuthRevoked(_))));
    assert!(!format!("{e:#}").contains("whatever"), "token not in error");
}

#[test]
fn schema_marks_secrets() {
    let s = Spotify.config_schema();
    for k in ["refresh_token", "client_secret", "authorization_response"] {
        assert_eq!(s["properties"][k]["format"], "password", "{k}");
    }
    assert_eq!(s["properties"]["redirect_uri"]["default"], DEFAULT_REDIRECT_URI);
}
