use super::*;
use crate::integrations::ConfigEntry;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use std::sync::atomic::AtomicUsize;

const IDENTITY: &str = include_str!("fixtures/identity.json");
const SECTIONS: &str = include_str!("fixtures/sections.json");
const SECTION_SIZE: &str = include_str!("fixtures/section_size.json");
const SECTION_ALL: &str = include_str!("fixtures/section_all.json");
const SHOW_CHILDREN: &str = include_str!("fixtures/show_children.json");
const METADATA_MOVIE: &str = include_str!("fixtures/metadata_movie.json");
const SESSIONS: &str = include_str!("fixtures/sessions.json");
const SESSIONS_EMPTY: &str = include_str!("fixtures/sessions_empty.json");
const PIN_CREATED: &str = include_str!("fixtures/pin_created.json");
const PIN_AUTHORIZED: &str = include_str!("fixtures/pin_authorized.json");

fn fx(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

// ---------------- fixtures ----------------

#[test]
fn session_mapping() {
    let v = fx(SESSIONS);
    let s = list(&v, "Metadata");
    let (pid, st, a, pos, thumb) = session_attrs(&s[0]).unwrap();
    assert_eq!((pid.as_str(), st.as_str()), ("player-tv-1", "playing"));
    assert_eq!(a["media_title"], "Pilot");
    assert_eq!(a["media_series_title"], "Example Show");
    assert_eq!(a["media_season"], 1);
    assert_eq!(a["media_episode"], 2);
    assert_eq!(a["media_content_type"], "episode");
    assert_eq!(a["media_content_id"], "301");
    assert_eq!(a["media_duration"], json!(2700.0));
    assert_eq!(a["app_name"], "Plex for Android (TV)");
    assert_eq!(a["user"], "bob");
    assert_eq!(pos, Some(60.0));
    assert_eq!(thumb.as_deref(), Some("/library/metadata/301/thumb/1700000001"));
    assert!(a["supported_features"].as_u64().unwrap() & mf::BROWSE_MEDIA != 0);

    let (pid, st, a, pos, thumb) = session_attrs(&s[1]).unwrap();
    assert_eq!((pid.as_str(), st.as_str()), ("player-web-2", "paused"));
    assert_eq!(a["media_artist"], "Miles Davis");
    assert_eq!(a["media_album_name"], "Kind of Blue");
    assert_eq!(a["media_content_type"], "music");
    assert_eq!(pos, Some(30.0), "string offsets parse too");
    assert_eq!(thumb.as_deref(), Some("/library/metadata/400/thumb/1"));
    assert!(session_attrs(&json!({"title": "x"})).is_none());
    assert!(list(&fx(SESSIONS_EMPTY), "Metadata").is_empty());

    let secs = fx(SECTIONS);
    assert_eq!(list(&secs, "Directory").len(), 3);
    assert_eq!(fx(SECTION_SIZE)["MediaContainer"]["totalSize"], 42);
    assert_eq!(type_info("show"), ("tv_show", "tvshow", true, false));
    assert!(type_info("track").3);
    assert!(is_rating_key("101") && !is_rating_key("1/../2") && !is_rating_key(""));
    assert_eq!(list(&fx(METADATA_MOVIE), "Metadata")[0]["Media"][0]["Part"][0]["container"], "mp4");
}

#[test]
fn pin_and_identity_helpers() {
    let p = fx(PIN_CREATED);
    assert!(p["authToken"].is_null());
    assert_eq!(fx(PIN_AUTHORIZED)["authToken"], "PLEXTOKEN");
    assert_eq!(client_identifier("e1"), client_identifier("e1"));
    assert_ne!(client_identifier("e1"), client_identifier("e2"));
    assert_eq!(auth_link("alfred-1", "abc"), "https://app.plex.tv/auth#?clientID=alfred-1&code=abc&context%5Bdevice%5D%5Bproduct%5D=Alfred");
}

#[test]
fn discovery_matcher() {
    use crate::discovery::matchers::{match_mdns, MdnsRecord, Owner};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "Plex".into(), kind: "builtin" }, Plex.discovery())];
    let rec = MdnsRecord {
        service_type: "_plexmediasvr._tcp.local.".into(),
        instance: "nas".into(),
        hostname: "nas.local.".into(),
        host: "192.168.1.10".into(),
        port: 32400,
        txt: Default::default(),
    };
    let f = match_mdns(&owners, &rec);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].options["url"], "http://192.168.1.10:32400");
}

// ---------------- fake server (+ fake plex.tv) ----------------

#[derive(Default)]
struct Fake {
    log: Mutex<Vec<Value>>,
    sessions: Mutex<Value>,
    pin_checks: AtomicUsize,
}

async fn handle(f: Arc<Fake>, req: Request) -> Response {
    let method = req.method().clone();
    let pq = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
    let path = req.uri().path().to_owned();
    let h = |k: &str| req.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let (token, target, client) = (h("x-plex-token"), h("x-plex-target-client-identifier"), h("x-plex-client-identifier"));
    f.log.lock().push(json!({"method": method.as_str(), "path": pq, "target": target, "client": client}));
    // Fake plex.tv.
    if path == "/api/v2/pins" && method == Method::POST {
        return (StatusCode::CREATED, axum::Json(fx(PIN_CREATED))).into_response();
    }
    if path == "/api/v2/pins/987654" {
        let n = f.pin_checks.fetch_add(1, Ordering::SeqCst);
        return axum::Json(fx(if n == 0 { PIN_CREATED } else { PIN_AUTHORIZED })).into_response();
    }
    if path == "/identity" {
        return axum::Json(fx(IDENTITY)).into_response();
    }
    if token != "PLEXTOKEN" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if path.starts_with("/player/") {
        return StatusCode::OK.into_response();
    }
    let v = match path.as_str() {
        "/library/sections" => fx(SECTIONS),
        "/status/sessions" => f.sessions.lock().clone(),
        p if p.ends_with("/all") && pq.contains("X-Plex-Container-Size=0") => fx(SECTION_SIZE),
        "/library/sections/1/all" => fx(SECTION_ALL),
        "/library/metadata/200/children" => fx(SHOW_CHILDREN),
        "/library/metadata/101" => fx(METADATA_MOVIE),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(v).into_response()
}

async fn fake_server() -> (String, Arc<Fake>) {
    let f = Arc::new(Fake::default());
    *f.sessions.lock() = fx(SESSIONS);
    let f2 = f.clone();
    let app = axum::Router::new().fallback(move |req: Request| handle(f2.clone(), req));
    let addr = crate::testkit::serve(app).await;
    (format!("http://{addr}"), f)
}

fn entry(options: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "p1".into(), domain: DOMAIN.into(), title: "Basement".into(), options: options.as_object().unwrap().clone(), enabled: true }
}

fn hub_with(e: &ConfigEntry) -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    hub.storage.set(&format!("config_entries/{}", e.entry_id), e).unwrap();
    (hub, d)
}

async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not met");
}

async fn call(hub: &Arc<Hub>, service: &str, data: Value) -> Result<Value> {
    hub.call_service("media_player", service, crate::core::Target::default(), data.as_object().unwrap().clone(), Context::new()).await.map(|r| r.response)
}

fn player_calls(f: &Fake) -> Vec<(String, String)> {
    f.log
        .lock()
        .iter()
        .filter(|v| v["path"].as_str().unwrap().starts_with("/player/"))
        .map(|v| (v["path"].as_str().unwrap().to_owned(), v["target"].as_str().unwrap().to_owned()))
        .collect()
}

const TV: &str = "media_player.plex_for_android_tv_living_room_tv";
const WEB: &str = "media_player.plex_web_firefox";

#[tokio::test]
async fn sessions_control_browse_and_library_against_fake_server() {
    let (url, fake) = fake_server().await;
    let e = entry(json!({"url": url, "token": "PLEXTOKEN", "_test_poll_ms": 100, "_test_plex_tv": "http://127.0.0.1:9"}));
    let (hub, _d) = hub_with(&e);
    let mut ctx = SetupCtx::new(hub.clone(), e);
    Plex.setup(&mut ctx).await.unwrap();

    wait_for(|| hub.states.get(TV).is_some_and(|s| s.state == "playing") && hub.states.get(WEB).is_some_and(|s| s.state == "paused")).await;
    let st = hub.states.get(TV).unwrap();
    assert_eq!(st.attributes["friendly_name"], "Plex for Android (TV) (Living Room TV)");
    assert_eq!(st.attributes["media_series_title"], "Example Show");
    assert_eq!(st.attributes["media_position"], json!(60.0));
    let pic = st.attributes["entity_picture"].as_str().unwrap();
    assert!(pic.starts_with("/api/media_source/proxy/") && !pic.contains("PLEXTOKEN"));
    let media_source::ProxyRequest { url: u, headers: h, .. } = media_source::token_proxy(pic.rsplit('/').next().unwrap()).unwrap();
    assert_eq!(u, format!("{url}/library/metadata/301/thumb/1700000001"));
    assert_eq!(h, [("X-Plex-Token".to_owned(), "PLEXTOKEN".to_owned())]);
    let dev = hub.registry.entity(TV).unwrap().device_id.unwrap();
    assert_eq!(hub.registry.device(&dev).unwrap().name, "Living Room TV");
    assert!(fake.log.lock().iter().all(|v| v["client"].as_str().unwrap().starts_with("alfred-")));

    // Section sensors.
    wait_for(|| ["movies", "tv_shows", "music"].iter().all(|k| hub.states.get(&format!("sensor.basement_{k}")).is_some_and(|s| s.state == "42"))).await;
    assert_eq!(hub.states.get("sensor.basement_tv_shows").unwrap().attributes["state_class"], "measurement");
    assert!(hub.states.get("sensor.basement_music").is_some());

    // Remote control through the server.
    call(&hub, "media_pause", json!({"entity_id": TV})).await.unwrap();
    call(&hub, "media_seek", json!({"entity_id": TV, "seek_position": 90})).await.unwrap();
    call(&hub, "volume_set", json!({"entity_id": TV, "volume_level": 0.25})).await.unwrap();
    call(&hub, "media_play_pause", json!({"entity_id": WEB})).await.unwrap();
    call(&hub, "play_media", json!({"entity_id": TV, "media_content_id": "101", "media_content_type": "movie"})).await.unwrap();
    call(&hub, "play_media", json!({"entity_id": TV, "media_content_id": "media-source://plex/basement/102"})).await.unwrap();
    assert!(call(&hub, "play_media", json!({"entity_id": TV, "media_content_id": "http://example.invalid/a.mp3"}))
        .await
        .unwrap_err()
        .to_string()
        .contains("library"));
    let pc = player_calls(&fake);
    assert_eq!(pc[0], ("/player/playback/pause?type=video&commandID=1".to_owned(), "player-tv-1".to_owned()));
    assert_eq!(pc[1].0, "/player/playback/seekTo?offset=90000&type=video&commandID=2");
    assert_eq!(pc[2].0, "/player/playback/setParameters?volume=25&type=video&commandID=3");
    assert_eq!(pc[3], ("/player/playback/play?type=music&commandID=4".to_owned(), "player-web-2".to_owned()), "paused → play");
    let port = url.rsplit(':').next().unwrap();
    assert_eq!(pc[4].0, format!("/player/playback/playMedia?key=%2Flibrary%2Fmetadata%2F101&machineIdentifier=srv0123456789abcdef&address=127.0.0.1&port={port}&protocol=http&offset=0&token=PLEXTOKEN&type=video&commandID=5"));
    assert!(pc[5].0.starts_with("/player/playback/playMedia?key=%2Flibrary%2Fmetadata%2F102&"));

    // Browse a player: sections (+ media sources) → library → show.
    let root = media_source::browse(&hub, Some(TV), None, None).await.unwrap();
    assert_eq!(root.title, "Basement");
    let ids: Vec<&str> = root.children.as_ref().unwrap().iter().map(|c| c.media_content_id.as_str()).collect();
    assert_eq!(ids, ["section/1", "section/2", "section/3", "media-source://"]);
    assert_eq!(root.children.as_ref().unwrap()[1].media_class, "tv_show");
    let movies = media_source::browse(&hub, Some(TV), Some("section/1"), None).await.unwrap();
    assert_eq!(movies.title, "Movies");
    let m = movies.children.unwrap();
    assert_eq!((m[0].title.as_str(), m[0].media_content_id.as_str(), m[0].can_play), ("Big Buck Bunny (2008)", "101", true));
    assert!(m[0].thumbnail.as_deref().unwrap().starts_with("/api/media_source/proxy/"));
    let show = media_source::browse(&hub, Some(TV), Some("200"), None).await.unwrap();
    assert_eq!(show.title, "Example Show");
    let s1 = &show.children.as_ref().unwrap()[0];
    assert!(s1.can_expand && s1.media_class == "season" && s1.media_content_id == "201");
    assert!(media_source::browse(&hub, Some(TV), Some("../etc"), None).await.is_err());

    // Media source provider.
    let lib = media_source::browse_source(&hub, Some("media-source://plex/basement")).await.unwrap();
    assert_eq!(lib.children.as_ref().unwrap()[0].media_content_id, "media-source://plex/basement/section/1");
    let lm = media_source::browse_source(&hub, Some("media-source://plex/basement/section/1")).await.unwrap();
    assert_eq!(lm.children.as_ref().unwrap()[0].media_content_id, "media-source://plex/basement/101");
    let r = media_source::resolve(&hub, "media-source://plex/basement/101", None).await.unwrap();
    assert_eq!(r.url, format!("{url}/library/parts/11/1700000000/file.mp4?X-Plex-Token=PLEXTOKEN"));
    assert_eq!(r.mime_type.as_deref(), Some("video/mp4"));

    // Playback ends → idle.
    *fake.sessions.lock() = fx(SESSIONS_EMPTY);
    wait_for(|| hub.states.get(TV).is_some_and(|s| s.state == "idle")).await;
    assert!(hub.states.get(TV).unwrap().attributes.get("media_title").is_none());

    // Unload.
    for t in ctx.tasks.drain(..) {
        t.abort();
    }
    wait_for(|| {
        hub.states.get(TV).is_some_and(|s| s.state == "unavailable") && hub.states.get("sensor.basement_movies").is_some_and(|s| s.state == "unavailable")
    })
    .await;
    assert!(hub.services.owner(TV).is_none());
}

#[tokio::test]
async fn pin_login_against_fake_plex_tv() {
    let (url, fake) = fake_server().await;
    let e = entry(json!({"url": url, "_test_poll_ms": 100, "_test_plex_tv": url}));
    let (hub, _d) = hub_with(&e);
    let mut events = hub.bus.subscribe();
    let mut ctx = SetupCtx::new(hub.clone(), e);
    Plex.setup(&mut ctx).await.unwrap();

    let ev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events.recv().await.unwrap();
            if ev.event_type == crate::core::EVENT_NOTIFICATION {
                return ev;
            }
        }
    })
    .await
    .unwrap();
    let msg = ev.data["message"].as_str().unwrap();
    let cid = client_identifier("p1");
    assert!(msg.contains(&format!("https://app.plex.tv/auth#?clientID={cid}&code=abcd1234efgh5678ijkl9012&context%5Bdevice%5D%5Bproduct%5D=Alfred")), "{msg}");
    assert!(fake.log.lock().iter().any(|v| v["path"] == "/api/v2/pins?strong=true" && v["method"] == "POST" && v["client"] == cid));

    // The second PIN check returns the token: stored, then the server is polled with it.
    wait_for(|| hub.storage.get::<ConfigEntry>("config_entries/p1").unwrap().unwrap().options.get("token") == Some(&json!("PLEXTOKEN"))).await;
    wait_for(|| hub.states.get(TV).is_some_and(|s| s.state == "playing")).await;
    assert!(fake.pin_checks.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn setup_errors_are_clear() {
    let (url, _fake) = fake_server().await;
    let e = entry(json!({"url": url, "token": "WRONG"}));
    let (hub, _d) = hub_with(&e);
    let err = Plex.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap_err().to_string();
    assert!(err.contains("rejected the token") && !err.contains("WRONG"), "{err}");
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let e = entry(json!({"url": format!("http://127.0.0.1:{port}"), "token": "PLEXTOKEN"}));
    let err = Plex.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap_err().to_string();
    assert!(err.contains("cannot connect"), "{err}");
    // No token and plex.tv unreachable: a clear hint to enter a token.
    let e = entry(json!({"url": url, "_test_plex_tv": format!("http://127.0.0.1:{port}")}));
    let err = Plex.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap_err().to_string();
    assert!(err.contains("plex.tv") && err.contains("token"), "{err}");

    let schema = Plex.config_schema();
    assert_eq!(schema["properties"]["token"]["format"], "password");
    assert_eq!(schema["required"], json!(["url"]));
}

#[test]
fn token_only_for_the_servers_own_origin() {
    let base = "http://10.0.0.5:32400";
    assert!(same_origin(base, "http://10.0.0.5:32400/library/metadata/1/thumb/2"));
    assert!(same_origin("https://plex.lan", "https://plex.lan:443/photo"));
    // Userinfo trick: the host is other.host, not the server.
    assert!(!same_origin(base, "http://10.0.0.5:32400@other.host/x"));
    assert!(!same_origin(base, "http://10.0.0.5:324001/x"));
    assert!(!same_origin(base, "http://10.0.0.5:32400.evil.example/x"));
    assert!(!same_origin(base, "https://10.0.0.5:32400/x"), "scheme differs");
    assert!(!same_origin(base, "http://10.0.0.6:32400/x"));
    assert!(!same_origin(base, "not a url"));
}
