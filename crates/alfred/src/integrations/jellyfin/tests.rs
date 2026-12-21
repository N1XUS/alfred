use super::*;
use crate::integrations::ConfigEntry;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};

const SYSTEM_INFO: &str = include_str!("fixtures/system_info.json");
const USERS: &str = include_str!("fixtures/users.json");
const SESSIONS: &str = include_str!("fixtures/sessions.json");
const SESSION_AUDIO: &str = include_str!("fixtures/session_audio.json");
const VIEWS: &str = include_str!("fixtures/views.json");
const ITEMS_MOVIES: &str = include_str!("fixtures/items_movies.json");
const ITEM_VIEW_MOVIES: &str = include_str!("fixtures/item_view_movies.json");
const ITEM_MOVIE: &str = include_str!("fixtures/item_movie.json");
const ITEM_SONG: &str = include_str!("fixtures/item_song.json");
const COUNTS_JSON: &str = include_str!("fixtures/counts.json");

fn fx(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

// ---------------- fixtures ----------------

#[test]
fn session_mapping() {
    let all = fx(SESSIONS);
    let c = controllable(&all, "alfred-x");
    assert_eq!(c.len(), 2, "non-remote-controllable session skipped");
    assert!(controllable(&all, "dev-web-1").iter().all(|s| s["DeviceId"] != "dev-web-1"), "own session skipped");

    let (st, a, pos, img) = session_attrs(c[0]);
    assert_eq!(st, "playing");
    assert_eq!(a["media_title"], "Pilot");
    assert_eq!(a["media_series_title"], "Example Show");
    assert_eq!(a["media_season"], 1);
    assert_eq!(a["media_episode"], 2);
    assert_eq!(a["media_content_type"], "episode");
    assert_eq!(a["media_content_id"], "e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0");
    assert_eq!(a["media_duration"], json!(2700.0));
    assert_eq!(a["volume_level"], json!(0.8));
    assert_eq!(a["is_volume_muted"], false);
    assert_eq!(a["app_name"], "Jellyfin Web");
    assert_eq!(pos, Some(600.0));
    assert_eq!(img.as_deref(), Some("e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0"));
    let f = a["supported_features"].as_u64().unwrap();
    for b in [mf::PAUSE, mf::SEEK, mf::VOLUME_SET, mf::VOLUME_MUTE, mf::PLAY_MEDIA, mf::BROWSE_MEDIA, mf::NEXT_TRACK] {
        assert!(f & b != 0, "{b}");
    }

    let (st, a, pos, _) = session_attrs(c[1]);
    assert_eq!(st, "idle");
    assert!(a.get("media_title").is_none() && pos.is_none());
    assert_eq!(a["supported_features"].as_u64().unwrap() & mf::VOLUME_SET, 0, "no SetVolume command");

    let (st, a, pos, img) = session_attrs(&fx(SESSION_AUDIO));
    assert_eq!(st, "paused");
    assert_eq!(a["media_artist"], "Miles Davis, John Coltrane");
    assert_eq!(a["media_album_name"], "Kind of Blue");
    assert_eq!(a["media_content_type"], "music");
    assert_eq!(a["is_volume_muted"], true);
    assert_eq!(a["volume_level"], json!(0.35));
    assert_eq!(pos, Some(30.0));
    assert_eq!(img.as_deref(), Some("b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2"), "album art when the track has none");
}

#[test]
fn users_types_and_auth() {
    let u = fx(USERS);
    assert_eq!(pick_user(&u, None).unwrap().1, "Admin");
    assert_eq!(pick_user(&u, Some("KIDS")).unwrap().0, "aaaa0000aaaa0000aaaa0000aaaa0000");
    assert_eq!(pick_user(&u, Some("bbbb1111bbbb1111bbbb1111bbbb1111")).unwrap().1, "Admin");
    assert!(pick_user(&u, Some("nobody")).is_err());
    assert_eq!(media_class("CollectionFolder", Some("tvshows")), "tv_show");
    assert_eq!(media_class("MusicAlbum", None), "album");
    assert_eq!(content_type("Audio"), "music");
    assert!(is_item_id("c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1") && is_item_id("3fa85f64-5717-4562-b3fc-2c963f66afa6"));
    assert!(!is_item_id("../x") && !is_item_id("") && !is_item_id("http://x"));
    assert_eq!(auth_header("K", "D"), "MediaBrowser Token=\"K\", Client=\"Alfred\", Device=\"Alfred\", DeviceId=\"D\", Version=\"1\"");
    let c = fx(COUNTS_JSON);
    assert!(COUNTS.iter().all(|(_, _, f, _)| c[*f].is_i64()));
}

// ---------------- fake server ----------------

#[derive(Default)]
struct Fake {
    log: Mutex<Vec<Value>>,
    sessions: Mutex<Value>,
}

async fn handle(f: Arc<Fake>, req: Request) -> Response {
    let method = req.method().clone();
    let pq = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
    let path = req.uri().path().to_owned();
    let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
    f.log.lock().push(json!({"method": method.as_str(), "path": pq, "body": String::from_utf8_lossy(&body)}));
    if !auth.starts_with("MediaBrowser Token=\"KEY\"") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if method == Method::POST {
        return StatusCode::NO_CONTENT.into_response();
    }
    let v = match path.as_str() {
        "/System/Info" => fx(SYSTEM_INFO),
        "/Users" => fx(USERS),
        "/Sessions" => f.sessions.lock().clone(),
        "/Items/Counts" => fx(COUNTS_JSON),
        p if p.ends_with("/Views") => fx(VIEWS),
        p if p.ends_with("/Items") => fx(ITEMS_MOVIES),
        p if p.ends_with("/Items/c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1") => fx(ITEM_MOVIE),
        p if p.ends_with("/Items/a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1") => fx(ITEM_SONG),
        p if p.ends_with("/Items/f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1") => fx(ITEM_VIEW_MOVIES),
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
    ConfigEntry { entry_id: "j1".into(), domain: DOMAIN.into(), title: "Media Box".into(), options: options.as_object().unwrap().clone(), enabled: true }
}

use crate::testkit::hub as new_hub;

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

fn posted(f: &Fake) -> Vec<(String, String)> {
    f.log.lock().iter().filter(|v| v["method"] == "POST").map(|v| (v["path"].as_str().unwrap().to_owned(), v["body"].as_str().unwrap().to_owned())).collect()
}

#[tokio::test]
async fn sessions_control_browse_and_library_against_fake_server() {
    let (url, fake) = fake_server().await;
    let (hub, _d) = new_hub();
    let mut ctx = SetupCtx::new(hub.clone(), entry(json!({"url": url, "api_key": "KEY", "_test_poll_ms": 100})));
    Jellyfin.setup(&mut ctx).await.unwrap();

    let web = "media_player.jellyfin_web_firefox";
    let phone = "media_player.jellyfin_android_pixel";
    wait_for(|| hub.states.get(web).is_some_and(|s| s.state == "playing") && hub.states.get(phone).is_some_and(|s| s.state == "idle")).await;
    assert!(hub.states.get("media_player.kodi_nas_sync").is_none());
    let st = hub.states.get(web).unwrap();
    assert_eq!(st.attributes["friendly_name"], "Jellyfin Web (Firefox)");
    assert_eq!(st.attributes["media_title"], "Pilot");
    assert_eq!(st.attributes["media_position"], json!(600.0));
    assert!(st.attributes["media_position_updated_at"].as_str().unwrap().contains('T'));
    let pic = st.attributes["entity_picture"].as_str().unwrap();
    assert!(pic.starts_with("/api/media_source/proxy/") && !pic.contains("KEY"), "{pic}");
    let media_source::ProxyRequest { url: u, headers: h, .. } = media_source::token_proxy(pic.rsplit('/').next().unwrap()).unwrap();
    assert!(u.ends_with("/Items/e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0/Images/Primary?maxHeight=480"));
    assert!(h.iter().any(|(k, v)| k == "Authorization" && v.contains("Token=\"KEY\"")));
    let dev = hub.registry.entity(web).unwrap().device_id.unwrap();
    assert_eq!(hub.registry.device(&dev).unwrap().model.as_deref(), Some("Jellyfin Web"));

    // Library count sensors.
    wait_for(|| hub.states.get("sensor.media_box_movies").is_some_and(|s| s.state == "120")).await;
    assert_eq!(hub.states.get("sensor.media_box_songs").unwrap().state, "2048");
    assert_eq!(hub.states.get("sensor.media_box_episodes").unwrap().attributes["state_class"], "measurement");

    // Remote control.
    call(&hub, "media_pause", json!({"entity_id": web})).await.unwrap();
    call(&hub, "media_next_track", json!({"entity_id": web})).await.unwrap();
    call(&hub, "media_seek", json!({"entity_id": web, "seek_position": 30})).await.unwrap();
    call(&hub, "volume_set", json!({"entity_id": web, "volume_level": 0.5})).await.unwrap();
    call(&hub, "volume_mute", json!({"entity_id": web, "is_volume_muted": true})).await.unwrap();
    call(&hub, "play_media", json!({"entity_id": web, "media_content_id": "c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1", "media_content_type": "movie"})).await.unwrap();
    call(
        &hub,
        "play_media",
        json!({"entity_id": web, "media_content_id": "media-source://jellyfin/media_box/c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2", "enqueue": "add"}),
    )
    .await
    .unwrap();
    let err = call(&hub, "play_media", json!({"entity_id": web, "media_content_id": "http://example.invalid/a.mp3"})).await.unwrap_err();
    assert!(err.to_string().contains("library"), "{err}");
    let p = posted(&fake);
    let paths: Vec<&str> = p.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/Sessions/sess0001/Playing/Pause",
            "/Sessions/sess0001/Playing/NextTrack",
            "/Sessions/sess0001/Playing/Seek?seekPositionTicks=300000000",
            "/Sessions/sess0001/Command",
            "/Sessions/sess0001/Command/Mute",
            "/Sessions/sess0001/Playing?playCommand=PlayNow&itemIds=c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1",
            "/Sessions/sess0001/Playing?playCommand=PlayLast&itemIds=c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2",
        ]
    );
    let body: Value = serde_json::from_str(&p[3].1).unwrap();
    assert_eq!(body, json!({"Name": "SetVolume", "Arguments": {"Volume": "50"}}));

    // Browse the session player: views (+ media sources), then a view.
    let root = media_source::browse(&hub, Some(web), None, None).await.unwrap();
    assert_eq!(root.title, "Media Box");
    let kids: Vec<(&str, &str)> = root.children.as_ref().unwrap().iter().map(|c| (c.title.as_str(), c.media_content_id.as_str())).collect();
    assert_eq!(kids, [("Movies", "f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1"), ("Music", "f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2"), ("Media sources", "media-source://")]);
    assert_eq!(root.children.as_ref().unwrap()[0].media_class, "movie");
    assert!(root.children.as_ref().unwrap()[0].thumbnail.as_deref().unwrap().starts_with("/api/media_source/proxy/"));
    let movies = media_source::browse(&hub, Some(web), Some("f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1"), None).await.unwrap();
    assert_eq!(movies.title, "Movies");
    let m = movies.children.unwrap();
    assert_eq!(m.len(), 3);
    assert!(m[0].can_play && !m[0].can_expand && m[0].media_class == "movie");
    assert!(m[2].can_expand && !m[2].can_play);
    assert!(fake
        .log
        .lock()
        .iter()
        .any(|v| v["path"].as_str().unwrap().starts_with("/Users/bbbb1111bbbb1111bbbb1111bbbb1111/Items?ParentId=f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1&SortBy=")));

    // Media source provider: browse + resolve.
    let src = media_source::browse_source(&hub, None).await.unwrap();
    assert!(src.children.as_ref().unwrap().iter().any(|c| c.media_content_id == "media-source://jellyfin/media_box" && c.title == "Jellyfin: Media Box"));
    let lib = media_source::browse_source(&hub, Some("media-source://jellyfin/media_box")).await.unwrap();
    assert_eq!(lib.children.as_ref().unwrap()[0].media_content_id, "media-source://jellyfin/media_box/f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1");
    let lm = media_source::browse_source(&hub, Some("media-source://jellyfin/media_box/f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1")).await.unwrap();
    assert_eq!(lm.children.as_ref().unwrap()[0].media_content_id, "media-source://jellyfin/media_box/c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1");
    assert!(!lm.children.as_ref().unwrap()[2].can_play, "folders are not playable through the media source");
    let r = media_source::resolve(&hub, "media-source://jellyfin/media_box/c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1", None).await.unwrap();
    assert_eq!(r.url, format!("{url}/Items/c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1/Download?api_key=KEY"));
    assert_eq!(r.mime_type.as_deref(), Some("video/x-matroska"));
    assert_eq!(r.title.as_deref(), Some("Big Buck Bunny"));
    let r = media_source::resolve(&hub, "media-source://jellyfin/media_box/a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1", None).await.unwrap();
    assert!(r.url.starts_with(&format!("{url}/Audio/a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1/universal?")));
    assert!(media_source::resolve(&hub, "media-source://jellyfin/media_box/f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1", None).await.is_err());

    // The client goes away → unavailable; it comes back → same entity.
    *fake.sessions.lock() = json!([]);
    wait_for(|| hub.states.get(web).is_some_and(|s| s.state == "unavailable")).await;
    assert!(call(&hub, "media_pause", json!({"entity_id": web})).await.unwrap_err().to_string().contains("not connected"));
    *fake.sessions.lock() = fx(SESSIONS);
    wait_for(|| hub.states.get(web).is_some_and(|s| s.state == "playing")).await;

    // Unload (tasks aborted): dynamic players unavailable, owners and provider gone.
    for t in ctx.tasks.drain(..) {
        t.abort();
    }
    wait_for(|| hub.states.get(web).is_some_and(|s| s.state == "unavailable")).await;
    assert!(hub.services.owner(web).is_none());
    assert!(media_source::browse_source(&hub, Some("media-source://jellyfin/media_box")).await.is_err());
}

#[tokio::test]
async fn setup_errors_are_clear() {
    let (url, _fake) = fake_server().await;
    let (hub, _d) = new_hub();
    let err = Jellyfin.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"url": url, "api_key": "WRONG"})))).await.unwrap_err().to_string();
    assert!(err.contains("rejected the API key"), "{err}");
    assert!(!err.contains("WRONG"));
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let err = Jellyfin
        .setup(&mut SetupCtx::new(hub.clone(), entry(json!({"url": format!("http://127.0.0.1:{port}"), "api_key": "KEY"}))))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot connect"), "{err}");
    let err = Jellyfin.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"url": url, "api_key": "KEY", "user": "ghost"})))).await.unwrap_err().to_string();
    assert!(err.contains("ghost"), "{err}");
    assert!(Jellyfin.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"url": "ftp://x", "api_key": "KEY"})))).await.is_err());

    let schema = Jellyfin.config_schema();
    assert_eq!(schema["properties"]["api_key"]["format"], "password");
    assert_eq!(schema["required"], json!(["url", "api_key"]));
    let mut o = Map::new();
    o.insert("api_key".into(), json!("secret"));
    crate::api::redact_options(&mut o, Some(&schema));
    assert_ne!(o["api_key"], "secret");
}

/// Setup flow: server + API key (checked against the fake server), then the library user
/// picked from the server's users; Back keeps the address but not the key.
#[tokio::test]
async fn setup_flow_checks_the_key_then_picks_a_user() {
    use crate::flows::{FlowManager, FlowResult, StepInput};
    let (url, _fake) = fake_server().await;
    let (hub, _d) = new_hub();
    let im = crate::integrations::IntegrationManager::new(hub.clone());
    let fm = FlowManager::new(im.clone(), crate::plugins::PluginManager::new(hub.clone()));
    let step = |v: Value| StepInput { input: Some(v.as_object().cloned().unwrap()), next_step_id: None, back: false };

    let v = fm.start(DOMAIN, "user", Map::new()).await.unwrap();
    let FlowResult::Form { step_id, schema, total_steps, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!((step_id.as_str(), *total_steps), ("user", Some(2)));
    assert!(schema["properties"].get("user").is_none(), "the user is picked in step 2");
    let bad = fm.step(&v.flow_id, step(json!({"url": "ftp://x", "api_key": "KEY"}))).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors.contains_key("url")), "{bad:?}");
    let bad = fm.step(&v.flow_id, step(json!({"url": url, "api_key": "WRONG"}))).await.unwrap();
    let FlowResult::Form { errors, schema, .. } = &bad.result else { panic!("{bad:?}") };
    assert_eq!(errors["api_key"], "The server rejected this API key");
    assert_eq!(schema["properties"]["url"]["default"], json!(url));
    assert!(schema["properties"]["api_key"].get("default").is_none());

    let acc = fm.step(&v.flow_id, step(json!({"url": url, "api_key": "KEY"}))).await.unwrap();
    assert_eq!((acc.step, acc.can_go_back), (Some(2), true));
    let FlowResult::Form { step_id, schema, last_step, description, .. } = &acc.result else { panic!("{acc:?}") };
    assert_eq!((step_id.as_str(), *last_step), ("account", Some(true)));
    let user = &schema["properties"]["user"];
    assert_eq!((user["enum"].as_array().unwrap().len(), user["default"].as_str()), (2, Some("bbbb1111bbbb1111bbbb1111bbbb1111")), "the admin is the default");
    assert_eq!(user["enumNames"], json!(["kids", "Admin"]));
    assert!(description.as_deref().is_some_and(|d| d.starts_with("Connected to ")), "{description:?}");
    let nobody = fm.step(&v.flow_id, step(json!({"user": "ghost"}))).await.unwrap();
    assert!(matches!(&nobody.result, FlowResult::Form { errors, .. } if errors.contains_key("user")), "{nobody:?}");

    let back = fm.step(&v.flow_id, StepInput { input: None, next_step_id: None, back: true }).await.unwrap();
    let FlowResult::Form { step_id, schema, .. } = &back.result else { panic!("{back:?}") };
    assert_eq!((step_id.as_str(), &schema["properties"]["url"]["default"]), ("user", &json!(url)));
    assert!(schema["properties"]["api_key"].get("default").is_none(), "the key is typed again");
    fm.step(&v.flow_id, step(json!({"url": url, "api_key": "KEY", "name": "Media Box"}))).await.unwrap();
    let done = fm.step(&v.flow_id, step(json!({"user": "aaaa0000aaaa0000aaaa0000aaaa0000"}))).await.unwrap();
    let e = done.entry.expect("entry").entry;
    assert_eq!(
        (e.title.as_str(), e.options["user"].as_str(), e.options["url"].as_str()),
        ("Media Box", Some("aaaa0000aaaa0000aaaa0000aaaa0000"), Some(url.as_str()))
    );
    assert_eq!(im.entry_status(&im.entry(&e.entry_id).unwrap()).state, "loaded");

    // The same server again: aborted before contacting it.
    let again = fm.start(DOMAIN, "user", Map::new()).await.unwrap();
    let dup = fm.step(&again.flow_id, step(json!({"url": format!("{url}/"), "api_key": "KEY"}))).await.unwrap();
    assert!(matches!(&dup.result, FlowResult::Abort { reason, .. } if reason == "already_configured"), "{dup:?}");
}
