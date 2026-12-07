use super::*;
use crate::integrations::ConfigEntry;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::net::TcpListener;
use tokio::sync::broadcast;

const ACTIVE: &str = include_str!("fixtures/active_players.json");
const PROPS: &str = include_str!("fixtures/get_properties.json");
const ITEM_EPISODE: &str = include_str!("fixtures/get_item_episode.json");
const ITEM_SONG: &str = include_str!("fixtures/get_item_song.json");
const ITEM_URL: &str = include_str!("fixtures/get_item_url.json");
const N_PLAY: &str = include_str!("fixtures/notification_onplay.json");
const N_PAUSE: &str = include_str!("fixtures/notification_onpause.json");
const N_STOP: &str = include_str!("fixtures/notification_onstop.json");
const N_VOLUME: &str = include_str!("fixtures/notification_volume.json");
const N_QUIT: &str = include_str!("fixtures/notification_quit.json");
const ERR_METHOD: &str = include_str!("fixtures/error_method.json");
const ERR_PARAMS: &str = include_str!("fixtures/error_params.json");
const MOVIES: &str = include_str!("fixtures/get_movies.json");
const TVSHOWS: &str = include_str!("fixtures/get_tvshows.json");
const SEASONS: &str = include_str!("fixtures/get_seasons.json");
const EPISODES: &str = include_str!("fixtures/get_episodes.json");
const ARTISTS: &str = include_str!("fixtures/get_artists.json");
const ALBUMS: &str = include_str!("fixtures/get_albums.json");
const SONGS: &str = include_str!("fixtures/get_songs.json");

fn fx(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

fn result_of(s: &str) -> Value {
    fx(s)["result"].clone()
}

// ---------------- protocol ----------------

#[test]
fn frames_and_parsing() {
    assert_eq!(request(3, "Player.GetActivePlayers", None), json!({"jsonrpc": "2.0", "method": "Player.GetActivePlayers", "id": 3}));
    assert_eq!(request(4, "Application.SetMute", Some(&json!({"mute": true})))["params"]["mute"], true);
    assert_eq!(parse_incoming(ACTIVE), Incoming::Response { id: 1, result: Ok(result_of(ACTIVE)) });
    assert_eq!(parse_incoming(ERR_METHOD), Incoming::Response { id: 6, result: Err("Method not found.".into()) });
    match parse_incoming(ERR_PARAMS) {
        Incoming::Response { result: Err(e), .. } => assert!(e.contains("Invalid params.") && e.contains("union type"), "{e}"),
        o => panic!("{o:?}"),
    }
    assert_eq!(parse_incoming(N_VOLUME), Incoming::Notification { method: "Application.OnVolumeChanged".into(), data: json!({"muted": true, "volume": 35}) });
    assert!(matches!(parse_incoming(N_PLAY), Incoming::Notification { ref method, .. } if method == "Player.OnPlay"));
    assert_eq!(parse_incoming("nope"), Incoming::Other);

    let p = result_of(PROPS);
    assert_eq!(time_secs(&p["time"]), Some(605.0));
    assert_eq!(time_secs(&p["totaltime"]), Some(2670.0));
    assert_eq!(time_secs(&Value::Null), None);
    assert_eq!(time_obj(75.5), json!({"hours": 0, "minutes": 1, "seconds": 15, "milliseconds": 500}));
    assert_eq!(time_obj(3723.0), json!({"hours": 1, "minutes": 2, "seconds": 3, "milliseconds": 0}));
}

#[test]
fn play_ids() {
    assert_eq!(open_item("kodi://movie/12", None), Some(json!({"movieid": 12})));
    assert_eq!(open_item("kodi://episode/42", Some("video")), Some(json!({"episodeid": 42})));
    assert_eq!(open_item("kodi://album/5", None), Some(json!({"albumid": 5})));
    assert_eq!(open_item("kodi://artist/3", None), Some(json!({"artistid": 3})));
    assert_eq!(open_item("kodi://movies", None), None);
    assert_eq!(open_item("kodi://movie/x", None), None);
    assert_eq!(open_item("9", Some("music")), Some(json!({"songid": 9})));
    assert_eq!(open_item("7", Some("channel")), Some(json!({"channelid": 7})));
    assert_eq!(open_item("7", None), None);
    assert_eq!(open_item("http://x/a.mp3", Some("music")), None);
}

#[test]
fn state_mapping() {
    let f = mf::PAUSE | mf::BROWSE_MEDIA;
    let mut st = KState { on: true, player: Some((1, "video".into())), item: result_of(ITEM_EPISODE)["item"].clone(), props: result_of(PROPS), volume: Some(60.0), muted: Some(false), app: Some("Kodi".into()) };
    let (s, a, pos, thumb) = media_attrs(&st, "Kodi", f);
    assert_eq!(s, "playing");
    assert_eq!(a["media_title"], "The Second One");
    assert_eq!(a["media_series_title"], "Example Show");
    assert_eq!((a["media_season"].clone(), a["media_episode"].clone()), (json!(1), json!(2)));
    assert_eq!(a["media_content_type"], "episode");
    assert_eq!(a["media_content_id"], 42);
    assert_eq!(a["media_duration"], json!(2670.0));
    assert_eq!(a["volume_level"], json!(0.6));
    assert!(a.get("media_album_name").is_none() && a.get("media_artist").is_none(), "empty values dropped");
    assert_eq!(pos, Some(605.0));
    assert_eq!(thumb.as_deref(), Some("image://%2fmnt%2ftv%2fs01e02-thumb.jpg/"));
    assert!(st.playing());

    st.item = result_of(ITEM_SONG)["item"].clone();
    st.player = Some((0, "audio".into()));
    st.props["speed"] = json!(0);
    let (s, a, _, thumb) = media_attrs(&st, "Kodi", f);
    assert_eq!(s, "paused");
    assert_eq!(a["media_artist"], "Miles Davis");
    assert_eq!(a["media_album_name"], "Kind of Blue");
    assert_eq!(a["media_content_type"], "music");
    assert_eq!(thumb, None);

    st.item = result_of(ITEM_URL)["item"].clone();
    assert_eq!(media_attrs(&st, "Kodi", f).1["media_title"], "stream.mp3", "label when there is no title");
    st.player = None;
    assert_eq!(media_attrs(&st, "Kodi", f).0, "idle");
    st.on = false;
    let (s, a, _, _) = media_attrs(&st, "Kodi", f);
    assert_eq!(s, "off");
    assert!(a.get("volume_level").is_none());
}

#[test]
fn discovery_matchers() {
    use crate::discovery::matchers::{match_mdns, MdnsRecord, Owner};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "Kodi".into(), kind: "builtin" }, Kodi.discovery())];
    let mut rec = MdnsRecord { service_type: "_xbmc-jsonrpc-h._tcp.local.".into(), instance: "Kodi (LibreELEC)".into(), hostname: "libreelec.local.".into(), host: "192.168.1.50".into(), port: 8080, txt: Default::default() };
    rec.txt.insert("uuid".into(), "0b6d-11".into());
    let f = match_mdns(&owners, &rec);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].options["host"], "192.168.1.50");
    assert_eq!(f[0].options["port"], 8080);
    rec.service_type = "_xbmc-jsonrpc._tcp".into();
    rec.port = 9090;
    let f = match_mdns(&owners, &rec);
    assert_eq!(f[0].options["ws_port"], 9090);
}

// ---------------- fake Kodi ----------------

struct FakeKodi {
    log: Mutex<Vec<Value>>,
    playing: AtomicBool,
    paused: AtomicBool,
    notify: broadcast::Sender<String>,
}

fn fake_state() -> Arc<FakeKodi> {
    Arc::new(FakeKodi { log: Mutex::new(vec![]), playing: AtomicBool::new(true), paused: AtomicBool::new(false), notify: broadcast::channel(16).0 })
}

fn answer(f: &FakeKodi, req: &Value, transport: &str) -> Value {
    let mut logged = req.clone();
    logged["transport"] = json!(transport);
    f.log.lock().push(logged);
    let id = req["id"].clone();
    let ok = |r: Value| json!({"id": id, "jsonrpc": "2.0", "result": r});
    let err = |s: &str| {
        let mut e = fx(s);
        e["id"] = id.clone();
        e
    };
    match req["method"].as_str().unwrap_or("") {
        "JSONRPC.Ping" => ok(json!("pong")),
        "Player.GetActivePlayers" => ok(if f.playing.load(Ordering::SeqCst) { result_of(ACTIVE) } else { json!([]) }),
        "Player.GetProperties" => {
            let mut r = result_of(PROPS);
            if f.paused.load(Ordering::SeqCst) {
                r["speed"] = json!(0);
            }
            ok(r)
        }
        "Player.GetItem" => ok(result_of(ITEM_EPISODE)),
        "Application.GetProperties" => ok(json!({"volume": 60, "muted": false, "name": "Kodi"})),
        "VideoLibrary.GetMovies" => ok(result_of(MOVIES)),
        "VideoLibrary.GetTVShows" => ok(result_of(TVSHOWS)),
        "VideoLibrary.GetSeasons" => ok(result_of(SEASONS)),
        "VideoLibrary.GetEpisodes" => ok(result_of(EPISODES)),
        "AudioLibrary.GetArtists" => ok(result_of(ARTISTS)),
        "AudioLibrary.GetAlbums" => ok(result_of(ALBUMS)),
        "AudioLibrary.GetSongs" => ok(result_of(SONGS)),
        "Bad.Method" => err(ERR_METHOD),
        "Player.Open" if req["params"]["item"].get("bogus").is_some() => err(ERR_PARAMS),
        _ => ok(json!("OK")),
    }
}

/// WebSocket JSON-RPC server; a broadcast "CLOSE" drops the connection.
async fn fake_ws(f: Arc<FakeKodi>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { return };
            let f = f.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else { return };
                let mut nrx = f.notify.subscribe();
                loop {
                    tokio::select! {
                        m = ws.next() => match m {
                            Some(Ok(Message::Text(t))) => {
                                let req: Value = serde_json::from_str(&t).unwrap();
                                let r = answer(&f, &req, "ws");
                                if ws.send(Message::text(r.to_string())).await.is_err() { return; }
                            }
                            Some(Ok(_)) => {}
                            _ => return,
                        },
                        n = nrx.recv() => {
                            let Ok(n) = n else { return };
                            if n == "CLOSE" {
                                let _ = ws.close(None).await;
                                return;
                            }
                            if ws.send(Message::text(n)).await.is_err() { return; }
                        }
                    }
                }
            });
        }
    });
    format!("ws://{addr}/jsonrpc")
}

/// HTTP JSON-RPC (+ image) server with basic auth kodi:pw.
async fn fake_http(f: Arc<FakeKodi>) -> String {
    let app = axum::Router::new().fallback(move |req: Request| {
        let f = f.clone();
        async move {
            let ok_auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()) == Some("Basic a29kaTpwdw==");
            let path = req.uri().path().to_owned();
            let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
            if !ok_auth {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            if path != "/jsonrpc" {
                return StatusCode::NOT_FOUND.into_response();
            }
            let req: Value = serde_json::from_slice(&body).unwrap_or_default();
            let r: Response = axum::Json(answer(&f, &req, "http")).into_response();
            r
        }
    });
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    format!("http://{addr}")
}

async fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port()
}

fn entry(options: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "k1".into(), domain: DOMAIN.into(), title: "Living Room Kodi".into(), options: options.as_object().unwrap().clone(), enabled: true }
}

fn new_hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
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

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<Value> {
    hub.call_service(domain, service, crate::core::Target::default(), data.as_object().unwrap().clone(), Context::new()).await.map(|r| r.response)
}

fn sent(f: &FakeKodi, method: &str) -> Vec<Value> {
    f.log.lock().iter().filter(|v| v["method"] == method).cloned().collect()
}

const MP: &str = "media_player.living_room_kodi";

fn state(hub: &Arc<Hub>) -> String {
    hub.states.get(MP).map(|s| s.state).unwrap_or_default()
}

#[tokio::test]
async fn websocket_notifications_control_and_browse() {
    let f = fake_state();
    let ws = fake_ws(f.clone()).await;
    let http = fake_http(f.clone()).await;
    let (hub, _d) = new_hub();
    let opts = json!({"host": "127.0.0.1", "password": "pw", "turn_off_action": "quit", "_test_ws_url": ws, "_test_http_url": http, "_test_poll_ms": 200});
    let mut ctx = SetupCtx::new(hub.clone(), entry(opts));
    Kodi.setup(&mut ctx).await.unwrap();

    wait_for(|| state(&hub) == "playing").await;
    let st = hub.states.get(MP).unwrap();
    assert_eq!(st.attributes["media_title"], "The Second One");
    assert_eq!(st.attributes["media_series_title"], "Example Show");
    assert_eq!(st.attributes["volume_level"], json!(0.6));
    assert_eq!(st.attributes["media_position"], json!(605.0));
    assert_eq!(st.attributes["app_name"], "Kodi");
    let feats = st.attributes["supported_features"].as_u64().unwrap();
    assert!(feats & mf::TURN_OFF != 0 && feats & mf::BROWSE_MEDIA != 0 && feats & mf::TURN_ON == 0);
    let pic = st.attributes["entity_picture"].as_str().unwrap();
    let (u, h) = media_source::token_proxy(pic.rsplit('/').next().unwrap()).unwrap();
    assert_eq!(u, format!("{http}/image/image%3A%2F%2F%252fmnt%252ftv%252fs01e02-thumb.jpg%2F"));
    assert_eq!(h, [("Authorization".to_owned(), "Basic a29kaTpwdw==".to_owned())]);
    assert!(f.log.lock().iter().all(|v| v["transport"] == "ws"), "WebSocket preferred");
    assert!(hub.registry.entity(MP).unwrap().device_id.is_some());

    // Notifications drive the state.
    f.paused.store(true, Ordering::SeqCst);
    f.notify.send(N_PAUSE.to_owned()).unwrap();
    wait_for(|| state(&hub) == "paused").await;
    f.notify.send(N_VOLUME.to_owned()).unwrap();
    wait_for(|| hub.states.get(MP).unwrap().attributes["volume_level"] == json!(0.35)).await;
    assert_eq!(hub.states.get(MP).unwrap().attributes["is_volume_muted"], true);
    f.paused.store(false, Ordering::SeqCst);
    f.notify.send(N_PLAY.to_owned()).unwrap();
    wait_for(|| state(&hub) == "playing").await;

    // Control.
    call(&hub, "media_player", "volume_set", json!({"entity_id": MP, "volume_level": 0.25})).await.unwrap();
    assert_eq!(sent(&f, "Application.SetVolume")[0]["params"], json!({"volume": 25}));
    call(&hub, "media_player", "volume_mute", json!({"entity_id": MP, "is_volume_muted": true})).await.unwrap();
    assert_eq!(sent(&f, "Application.SetMute")[0]["params"], json!({"mute": true}));
    call(&hub, "media_player", "media_play_pause", json!({"entity_id": MP})).await.unwrap();
    assert_eq!(sent(&f, "Player.PlayPause")[0]["params"], json!({"playerid": 1, "play": "toggle"}));
    call(&hub, "media_player", "media_seek", json!({"entity_id": MP, "seek_position": 75.5})).await.unwrap();
    assert_eq!(sent(&f, "Player.Seek")[0]["params"]["value"]["time"], json!({"hours": 0, "minutes": 1, "seconds": 15, "milliseconds": 500}));
    call(&hub, "media_player", "media_next_track", json!({"entity_id": MP})).await.unwrap();
    assert_eq!(sent(&f, "Player.GoTo")[0]["params"], json!({"playerid": 1, "to": "next"}));
    call(&hub, "media_player", "media_stop", json!({"entity_id": MP})).await.unwrap();
    assert_eq!(sent(&f, "Player.Stop")[0]["params"], json!({"playerid": 1}));
    call(&hub, "media_player", "play_media", json!({"entity_id": MP, "media_content_id": "kodi://movie/12", "media_content_type": "movie"})).await.unwrap();
    call(&hub, "media_player", "play_media", json!({"entity_id": MP, "media_content_id": "42", "media_content_type": "episode"})).await.unwrap();
    call(&hub, "media_player", "play_media", json!({"entity_id": MP, "media_content_id": "http://example.invalid/stream.mp3", "media_content_type": "music"})).await.unwrap();
    let opens: Vec<Value> = sent(&f, "Player.Open").iter().map(|v| v["params"]["item"].clone()).collect();
    assert_eq!(opens, [json!({"movieid": 12}), json!({"episodeid": 42}), json!({"file": "http://example.invalid/stream.mp3"})]);
    assert!(call(&hub, "media_player", "play_media", json!({"entity_id": MP, "media_content_id": "nonsense"})).await.is_err());
    call(&hub, "media_player", "turn_off", json!({"entity_id": MP})).await.unwrap();
    assert_eq!(sent(&f, "Application.Quit").len(), 1);

    // kodi.call_method returns the result / the JSON-RPC error.
    assert_eq!(call(&hub, "kodi", "call_method", json!({"entity_id": MP, "method": "JSONRPC.Ping"})).await.unwrap(), json!("pong"));
    let e = call(&hub, "kodi", "call_method", json!({"entity_id": MP, "method": "Bad.Method", "params": {}})).await.unwrap_err();
    assert!(e.to_string().contains("Method not found"), "{e}");
    assert!(call(&hub, "kodi", "call_method", json!({"entity_id": MP, "method": "X", "params": 5})).await.is_err());

    // Browse: root (+ media sources), movies, show → season → episodes, music.
    let root = media_source::browse(&hub, Some(MP), None, None).await.unwrap();
    let ids: Vec<&str> = root.children.as_ref().unwrap().iter().map(|c| c.media_content_id.as_str()).collect();
    assert_eq!(ids, ["kodi://movies", "kodi://tvshows", "kodi://artists", "media-source://"]);
    let movies = media_source::browse(&hub, Some(MP), Some("kodi://movies"), None).await.unwrap();
    let m = movies.children.unwrap();
    assert_eq!((m[0].title.as_str(), m[0].media_content_id.as_str(), m[0].can_play), ("Big Buck Bunny (2008)", "kodi://movie/12", true));
    assert_eq!(m[1].title, "Sintel");
    assert!(m[0].thumbnail.as_deref().unwrap().starts_with("/api/media_source/proxy/") && m[1].thumbnail.is_none());
    let show = media_source::browse(&hub, Some(MP), Some("kodi://tvshow/7"), None).await.unwrap();
    assert_eq!(show.title, "Example Show");
    assert_eq!(show.children.as_ref().unwrap()[1].media_content_id, "kodi://season/7/2");
    let season = media_source::browse(&hub, Some(MP), Some("kodi://season/7/1"), None).await.unwrap();
    let e = season.children.unwrap();
    assert_eq!((e[0].title.as_str(), e[0].media_content_id.as_str()), ("1. Pilot", "kodi://episode/41"));
    assert_eq!(sent(&f, "VideoLibrary.GetEpisodes")[0]["params"]["season"], 1);
    let album = media_source::browse(&hub, Some(MP), Some("kodi://album/5"), None).await.unwrap();
    assert_eq!(album.title, "Kind of Blue");
    assert_eq!(album.children.as_ref().unwrap()[1].media_content_id, "kodi://song/10");
    let artist = media_source::browse(&hub, Some(MP), Some("kodi://artist/3"), None).await.unwrap();
    assert!(artist.children.as_ref().unwrap()[0].can_play && artist.children.as_ref().unwrap()[0].can_expand);
    assert!(media_source::browse(&hub, Some(MP), Some("kodi://nope/1"), None).await.is_err());

    // Stop → idle; quit → off (then it reconnects).
    f.playing.store(false, Ordering::SeqCst);
    f.notify.send(N_STOP.to_owned()).unwrap();
    wait_for(|| state(&hub) == "idle").await;
    assert!(hub.states.get(MP).unwrap().attributes.get("media_title").is_none());
    f.notify.send(N_QUIT.to_owned()).unwrap();
    wait_for(|| state(&hub) == "off").await;
    assert!(call(&hub, "media_player", "media_pause", json!({"entity_id": MP})).await.is_err());
}

#[tokio::test]
async fn http_fallback_and_unreachable() {
    let f = fake_state();
    let http = fake_http(f.clone()).await;
    let closed = format!("ws://127.0.0.1:{}/jsonrpc", free_port().await);
    let (hub, _d) = new_hub();
    let mut ctx = SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "username": "kodi", "password": "pw", "_test_ws_url": closed, "_test_http_url": http, "_test_poll_ms": 100})));
    Kodi.setup(&mut ctx).await.unwrap();
    wait_for(|| state(&hub) == "playing").await;
    assert!(hub.states.get(MP).unwrap().attributes["supported_features"].as_u64().unwrap() & mf::TURN_OFF == 0);
    // Polled over HTTP.
    f.paused.store(true, Ordering::SeqCst);
    wait_for(|| state(&hub) == "paused").await;
    call(&hub, "media_player", "volume_set", json!({"entity_id": MP, "volume_level": 1.0})).await.unwrap();
    let sv = sent(&f, "Application.SetVolume");
    assert_eq!((sv[0]["params"]["volume"].clone(), sv[0]["transport"].clone()), (json!(100), json!("http")));
    assert!(call(&hub, "media_player", "turn_off", json!({"entity_id": MP})).await.unwrap_err().to_string().contains("turn_off_action"));

    // Wrong password over HTTP only → off. Nothing listening → off.
    let (hub, _d) = new_hub();
    let mut ctx = SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "password": "bad", "_test_ws_url": closed, "_test_http_url": http})));
    Kodi.setup(&mut ctx).await.unwrap();
    wait_for(|| state(&hub) == "off").await;
    let (hub, _d) = new_hub();
    let dead = format!("http://127.0.0.1:{}", free_port().await);
    let mut ctx = SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "_test_ws_url": closed, "_test_http_url": dead})));
    Kodi.setup(&mut ctx).await.unwrap();
    wait_for(|| state(&hub) == "off").await;
    assert!(call(&hub, "media_player", "media_pause", json!({"entity_id": MP})).await.unwrap_err().to_string().contains("off"));

    // Options.
    let (hub, _d) = new_hub();
    assert!(Kodi.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"host": "a/b"})))).await.is_err());
    assert!(Kodi.setup(&mut SetupCtx::new(hub, entry(json!({"host": "x", "turn_off_action": "explode"})))).await.is_err());
    let schema = Kodi.config_schema();
    assert_eq!(schema["properties"]["password"]["format"], "password");
    assert_eq!(schema["required"], json!(["host"]));
}
