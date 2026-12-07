use super::model::*;
use super::*;
use crate::core::storage::Storage;
use crate::core::{features, Context, Target};
use crate::integrations::ConfigEntry;
use axum::extract::ws::{Message as AxMsg, WebSocket, WebSocketUpgrade};
use axum::extract::State as AxState;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::Map;
use tokio::sync::broadcast;

/// Real-shaped `/json` of a WLED 0.14 ESP32 with two segments.
fn fixture() -> Value {
    json!({
        "state": {"on": true, "bri": 128, "transition": 7, "ps": 2, "pl": -1,
            "nl": {"on": false, "dur": 60, "mode": 1, "tbri": 0, "rem": -1},
            "udpn": {"send": false, "recv": true}, "lor": 0, "mainseg": 0,
            "seg": [
                {"id": 0, "start": 0, "stop": 30, "len": 30, "grp": 1, "spc": 0, "of": 0, "on": true, "frz": false, "bri": 255, "cct": 127,
                 "col": [[255, 160, 0], [0, 0, 0], [0, 0, 0]], "fx": 0, "sx": 128, "ix": 100, "pal": 0, "sel": true, "rev": false, "mi": false},
                {"id": 1, "start": 30, "stop": 60, "len": 30, "on": false, "bri": 200, "col": [[0, 0, 255], [0, 0, 0], [0, 0, 0]], "fx": 2, "sx": 50, "ix": 50, "pal": 1}
            ]},
        "info": {"ver": "0.14.0", "vid": 2310130, "leds": {"count": 60, "pwr": 412, "fps": 42, "maxpwr": 850, "maxseg": 32, "rgbw": false, "wv": 0, "cct": 0},
            "str": false, "name": "Desk Strip", "udpport": 21324, "live": false, "fxcount": 3, "palcount": 3,
            "wifi": {"bssid": "AA:BB:CC:DD:EE:FF", "rssi": -61, "signal": 78, "channel": 6},
            "arch": "esp32", "core": "v3.3.6", "freeheap": 160000, "uptime": 1234, "brand": "WLED", "product": "FOSS", "mac": "a8032a1b2c3d", "ip": "192.168.1.60"},
        "effects": ["Solid", "Blink", "Breathe"],
        "palettes": ["Default", "* Random Cycle", "Rainbow"]
    })
}

fn presets() -> Value {
    json!({"0": {}, "1": {"n": "Warm", "on": true, "bri": 100}, "2": {"n": "Party", "seg": [{"fx": 2}]}, "3": {"n": "Evening", "playlist": {"ps": [1, 2], "dur": [100, 100]}}, "4": {"on": true}})
}

#[test]
fn parses_json_and_presets() {
    let mut d = parse_json(&fixture()).unwrap();
    (d.presets, d.playlists) = parse_presets(&presets());
    assert_eq!(d.presets, vec![(1, "Warm".into()), (2, "Party".into()), (4, "Preset 4".into())]);
    assert_eq!(d.playlists, vec![(3, "Evening".into())]);
    assert_eq!(d.mac().as_deref(), Some("a8:03:2a:1b:2c:3d"));
    assert_eq!(d.keys().len(), 11, "main + 1 segment + 3 selects + 2 numbers + nightlight + update + 2 sensors");
    let (st, a) = d.reading(Key::Main).unwrap();
    assert_eq!(st, "on");
    assert_eq!(a["brightness"], 128);
    assert_eq!(a["color_mode"], "rgb");
    assert_eq!(a["rgb_color"], json!([255, 160, 0]));
    assert!(a["hs_color"].is_array(), "3D glow needs hs too");
    assert_eq!(a["effect"], "Solid");
    assert_eq!(a["effect_list"], json!(["Solid", "Blink", "Breathe"]));
    assert_eq!(a["supported_features"], features::light::EFFECT | features::light::TRANSITION);
    let (st, a) = d.reading(Key::Segment(1)).unwrap();
    assert_eq!(st, "off");
    assert!(!a.contains_key("brightness"));
    assert_eq!(d.reading(Key::Preset).unwrap().0, "Party");
    assert_eq!(d.reading(Key::Playlist).unwrap().0, "unknown");
    assert_eq!(d.reading(Key::Palette).unwrap().0, "Default");
    assert_eq!(d.reading(Key::Intensity).unwrap().0, "100");
    assert_eq!(d.reading(Key::Speed).unwrap().1["max"], 255);
    assert_eq!(d.reading(Key::Current).unwrap().0, "412");
    assert_eq!(d.reading(Key::Signal).unwrap().0, "-61");
    let (st, a) = d.reading(Key::Update).unwrap();
    assert_eq!((st.as_str(), a["installed_version"].as_str()), ("off", Some("0.14.0")));
    d.latest = Some("0.15.0".into());
    assert_eq!(d.reading(Key::Update).unwrap().0, "on");
    assert!(version_newer("0.15.0", "0.14.4-b1") && !version_newer("0.14.0", "0.14.0") && !version_newer("", "1"));
    // A pushed bare state replaces the state.
    let mut s = fixture()["state"].clone();
    s["on"] = json!(false);
    d.apply(&s);
    assert_eq!(d.reading(Key::Main).unwrap().0, "off");
    assert!(parse_json(&json!({"foo": 1})).is_err());
}

#[test]
fn command_bodies() {
    let mut d = parse_json(&fixture()).unwrap();
    (d.presets, d.playlists) = parse_presets(&presets());
    let m = |v: Value| v.as_object().cloned().unwrap();
    assert_eq!(command(&d, Key::Main, "turn_on", &m(json!({"brightness": 200, "rgb_color": [255, 0, 0], "transition": 1.5}))).unwrap(), json!({"on": true, "bri": 200, "tt": 15, "seg": [{"id": 0, "col": [[255, 0, 0]]}], "v": true}));
    assert_eq!(command(&d, Key::Main, "turn_off", &Map::new()).unwrap(), json!({"on": false, "v": true}));
    assert_eq!(command(&d, Key::Main, "turn_on", &m(json!({"effect": "breathe"}))).unwrap()["seg"], json!([{"id": 0, "fx": 2}]));
    assert!(command(&d, Key::Main, "turn_on", &m(json!({"effect": "Nope"}))).is_err());
    assert_eq!(command(&d, Key::Segment(1), "turn_on", &m(json!({"brightness_pct": 100}))).unwrap(), json!({"on": true, "seg": [{"id": 1, "on": true, "bri": 255}], "v": true}));
    assert_eq!(command(&d, Key::Segment(1), "turn_off", &Map::new()).unwrap(), json!({"seg": [{"id": 1, "on": false}], "v": true}));
    assert_eq!(command(&d, Key::Preset, "select_option", &m(json!({"option": "Warm"}))).unwrap(), json!({"ps": 1, "v": true}));
    assert_eq!(command(&d, Key::Playlist, "select_option", &m(json!({"option": "Evening"}))).unwrap()["ps"], 3);
    assert_eq!(command(&d, Key::Palette, "select_option", &m(json!({"option": "Rainbow"}))).unwrap()["seg"], json!([{"id": 0, "pal": 2}]));
    assert_eq!(command(&d, Key::Speed, "set_value", &m(json!({"value": 300}))).unwrap()["seg"], json!([{"id": 0, "sx": 255}]));
    assert_eq!(command(&d, Key::Intensity, "set_value", &m(json!({"value": 7}))).unwrap()["seg"], json!([{"id": 0, "ix": 7}]));
    assert_eq!(command(&d, Key::Nightlight, "turn_on", &Map::new()).unwrap(), json!({"nl": {"on": true}, "v": true}));
    assert!(command(&d, Key::Update, "install", &Map::new()).is_err());
}

// ---------------------------------------------------------------- fake device

#[derive(Clone)]
struct Fake {
    doc: Arc<Mutex<Value>>,
    posts: Arc<Mutex<Vec<Value>>>,
    push: broadcast::Sender<()>,
}

/// Merge a `/json/state` body into the fake state (top level + segments by id).
fn merge(state: &mut Value, body: &Value) {
    for (k, v) in body.as_object().unwrap() {
        match k.as_str() {
            "v" | "tt" => {}
            "seg" => {
                for s in v.as_array().unwrap() {
                    let id = s["id"].as_u64().unwrap_or(0) as usize;
                    for (sk, sv) in s.as_object().unwrap() {
                        state["seg"][id][sk] = sv.clone();
                    }
                }
            }
            "nl" => state["nl"]["on"] = v["on"].clone(),
            _ => state[k] = v.clone(),
        }
    }
}

async fn ws_handler(ws: WebSocketUpgrade, AxState(f): AxState<Fake>) -> axum::response::Response {
    ws.on_upgrade(move |mut sock: WebSocket| async move {
        let mut rx = f.push.subscribe();
        let msg = |f: &Fake| {
            let d = f.doc.lock();
            json!({"state": d["state"], "info": d["info"]}).to_string()
        };
        if sock.send(AxMsg::Text(msg(&f).into())).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                r = rx.recv() => {
                    if r.is_err() || f.doc.lock().get("dead").is_some() ||  sock.send(AxMsg::Text(msg(&f).into())).await.is_err() { return; }
                }
                m = sock.recv() => match m {
                    Some(Ok(AxMsg::Text(_))) => { if sock.send(AxMsg::Text(msg(&f).into())).await.is_err() { return; } }
                    Some(Ok(_)) => {}
                    _ => return,
                }
            }
        }
    })
}

async fn serve(f: Fake) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/json", get(|AxState(f): AxState<Fake>| async move { Json(f.doc.lock().clone()) }))
        .route("/presets.json", get(|| async { Json(presets()) }))
        .route(
            "/json/state",
            post(|AxState(f): AxState<Fake>, Json(body): Json<Value>| async move {
                f.posts.lock().push(body.clone());
                let st = {
                    let mut d = f.doc.lock();
                    merge(&mut d["state"], &body);
                    d["state"].clone()
                };
                Json(st)
            }),
        )
        .route("/ws", get(ws_handler))
        .with_state(f);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let h = tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (addr, h)
}

async fn wait_for(f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not reached");
}

fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
}

fn entry(host: &str) -> ConfigEntry {
    ConfigEntry { entry_id: "w".into(), domain: "wled".into(), title: "WLED".into(), options: json!({"host": host, "update_check": false, "keepalive": 0.5}).as_object().cloned().unwrap(), enabled: true }
}

#[tokio::test]
async fn end_to_end_with_fake_wled() {
    let (push, _) = broadcast::channel(8);
    let fake = Fake { doc: Arc::new(Mutex::new(fixture())), posts: Default::default(), push };
    let (host, server) = serve(fake.clone()).await;
    let (h, _d) = hub();
    let mut ctx = SetupCtx::new(h.clone(), entry(&host));
    Wled.setup(&mut ctx).await.unwrap();

    let light = h.states.get("light.desk_strip").expect("main light");
    assert_eq!((light.state.as_str(), light.attributes["brightness"].as_i64()), ("on", Some(128)));
    assert!(h.states.get("light.desk_strip_segment_1").is_some());
    assert_eq!(h.states.get("select.desk_strip_preset").unwrap().state, "Party");
    assert_eq!(h.states.get("number.desk_strip_speed").unwrap().state, "128");
    assert_eq!(h.states.get("update.desk_strip_firmware").unwrap().attributes["installed_version"], "0.14.0");
    let dev = h.registry.devices().into_iter().find(|d| d.platform == "wled").unwrap();
    assert_eq!((dev.sw_version.as_deref(), dev.identifiers[0].as_str()), (Some("0.14.0"), "a8:03:2a:1b:2c:3d"));
    assert_eq!(dev.model.as_deref(), Some("DIY light (esp32)"));

    // Set brightness + color.
    let mut data = Map::new();
    data.insert("brightness".into(), json!(50));
    data.insert("rgb_color".into(), json!([0, 255, 0]));
    h.call_service("light", "turn_on", Target::entities(["light.desk_strip".to_owned()]), data, Context::new()).await.unwrap();
    assert_eq!(fake.posts.lock().last().unwrap(), &json!({"on": true, "bri": 50, "seg": [{"id": 0, "col": [[0, 255, 0]]}], "v": true}));
    let l = h.states.get("light.desk_strip").unwrap();
    assert_eq!((l.attributes["brightness"].as_i64(), l.attributes["rgb_color"].clone()), (Some(50), json!([0, 255, 0])));

    let mut data = Map::new();
    data.insert("option".into(), json!("Rainbow"));
    h.call_service("select", "select_option", Target::entities(["select.desk_strip_color_palette".to_owned()]), data, Context::new()).await.unwrap();
    assert_eq!(h.states.get("select.desk_strip_color_palette").unwrap().state, "Rainbow");

    // Device-side change pushed over the WebSocket.
    {
        let mut d = fake.doc.lock();
        d["state"]["on"] = json!(false);
        d["state"]["seg"][0]["fx"] = json!(1);
    }
    let _ = fake.push.send(());
    wait_for(|| h.states.get("light.desk_strip").is_some_and(|s| s.state == "off")).await;

    // Device gone → unavailable; back → available again.
    fake.doc.lock()["dead"] = json!(true);
    server.abort();
    let _ = fake.push.send(());
    wait_for(|| h.states.get("light.desk_strip").is_some_and(|s| s.state == "unavailable")).await;
    assert_eq!(h.states.get("number.desk_strip_intensity").unwrap().state, "unavailable");
}

#[tokio::test]
async fn unreachable_setup_fails() {
    let (h, _d) = hub();
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let mut ctx = SetupCtx::new(h, entry(&format!("127.0.0.1:{port}")));
    let err = Wled.setup(&mut ctx).await.unwrap_err().to_string();
    assert!(err.contains("cannot reach WLED"), "{err}");
}

#[test]
fn mdns_matcher() {
    use crate::discovery::matchers::{match_mdns, MdnsRecord, Owner};
    let owners = vec![(Owner { domain: "wled".into(), name: "WLED".into(), kind: "builtin" }, Wled.discovery())];
    let mut rec = MdnsRecord { service_type: "_wled._tcp.local.".into(), instance: "wled-desk".into(), host: "192.168.1.60".into(), port: 80, ..Default::default() };
    rec.txt.insert("mac".into(), "a8032a1b2c3d".into());
    let f = match_mdns(&owners, &rec);
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].unique_id.as_str(), f[0].options["host"].as_str()), ("a8032a1b2c3d", Some("192.168.1.60")));
}
