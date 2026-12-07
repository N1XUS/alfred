use super::protocol::*;
use super::*;
use crate::core::storage::Storage;
use crate::core::Target;
use crate::integrations::ConfigEntry;
use axum::extract::{Path, State as AxState};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};

/// Real-shaped `GET /api/v1/<token>/` of a Shapes controller (trimmed layout).
fn shapes_info() -> Value {
    json!({
        "name": "Shapes 4D2A", "serialNo": "S19124C8036", "manufacturer": "Nanoleaf", "firmwareVersion": "9.2.4", "hardwareVersion": "1.2-4", "model": "NL42",
        "cloudHash": {}, "discovery": {}, "firmwareUpgrade": {}, "schedules": {},
        "effects": {"effectsList": ["Beatdrop", "Blaze", "Cocoa Beach", "Northern Lights", "Starlight"], "select": "*Solid*"},
        "panelLayout": {"globalOrientation": {"value": 120, "max": 360, "min": 0}, "layout": {"numPanels": 2, "sideLength": 0, "positionData": [{"panelId": 7397, "x": 111, "y": 64, "o": 180, "shapeType": 7}, {"panelId": 0, "x": 0, "y": 0, "o": 0, "shapeType": 12}]}},
        "state": {"brightness": {"value": 65, "max": 100, "min": 0}, "colorMode": "hs", "ct": {"value": 2700, "max": 6500, "min": 1200}, "hue": {"value": 120, "max": 360, "min": 0}, "on": {"value": true}, "sat": {"value": 80, "max": 100, "min": 0}}
    })
}

fn d(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[test]
fn decode_info_fixture() {
    let i = parse_info(&shapes_info());
    assert_eq!((i.name.as_str(), i.serial.as_str(), i.model.as_str(), i.firmware.as_str()), ("Shapes 4D2A", "S19124C8036", "NL42", "9.2.4"));
    assert_eq!(model_name("NL42"), "Shapes (NL42)");
    assert_eq!(model_name("NL99"), "NL99");
    let s = &i.state;
    assert_eq!((s.on, s.brightness, s.hue, s.sat, s.ct, s.ct_min, s.ct_max), (true, 65, 120, 80, 2700, 1200, 6500));
    assert_eq!(s.effect(), None, "*Solid* is no effect");
    let a = light_attrs(&s.caps(), &s.light_state());
    assert_eq!(a["color_mode"], "hs");
    assert_eq!(a["brightness"], 166);
    assert_eq!(a["hs_color"], json!([120.0, 80.0]));
    assert_eq!(a["min_color_temp_kelvin"], 1200);
    assert_eq!(a["effect_list"].as_array().unwrap().len(), 5);
    assert!(!a.contains_key("effect"));
    // Canvas in ct mode running nothing, then an effect.
    let mut v = shapes_info();
    v["state"]["colorMode"] = json!("ct");
    let s = parse_info(&v).state;
    assert_eq!(light_attrs(&s.caps(), &s.light_state())["color_temp_kelvin"], 2700);
    v["state"]["colorMode"] = json!("effect");
    v["effects"]["select"] = json!("Blaze");
    assert_eq!(parse_info(&v).state.effect().as_deref(), Some("Blaze"));
}

#[test]
fn state_put_bodies() {
    let c = |s: &str, v: Value| LightCmd::parse(s, &d(v), Some(255)).unwrap();
    let r = (1200, 6500);
    assert_eq!(state_body(&c("turn_on", json!({})), r), json!({"on": {"value": true}}));
    assert_eq!(state_body(&c("turn_on", json!({"brightness_pct": 50, "transition": 2})), r), json!({"on": {"value": true}, "brightness": {"value": 50, "duration": 2}}));
    assert_eq!(state_body(&c("turn_on", json!({"hs_color": [240, 100]})), r), json!({"on": {"value": true}, "hue": {"value": 240}, "sat": {"value": 100}}));
    assert_eq!(state_body(&c("turn_on", json!({"color_temp_kelvin": 9000})), r), json!({"on": {"value": true}, "ct": {"value": 6500}}));
    assert_eq!(state_body(&c("turn_off", json!({})), r), json!({"on": {"value": false}}));
    assert_eq!(state_body(&c("turn_off", json!({"transition": 3})), r), json!({"brightness": {"value": 0, "duration": 3}}));
}

#[test]
fn sse_parsing() {
    let mut p = Sse::default();
    // Split mid-line, CRLF, keepalive comment, two events in one chunk.
    assert!(p.feed(b"id: 1\r\ndata: {\"events\":[{\"attr\":2,").is_empty());
    let ev = p.feed(b"\"value\":65}]}\r\n\r\n:keepalive\n\nid: 3\ndata: {\"events\":[{\"attr\":1,\"value\":\"Blaze\"}]}\n\nid: 4\ndata: {\"events\":\n");
    assert_eq!(ev, vec![(1, json!({"events": [{"attr": 2, "value": 65}]})), (3, json!({"events": [{"attr": 1, "value": "Blaze"}]}))]);
    // Multi-line data joined with "\n".
    let ev = p.feed(b"data: [{\"panelId\":7397,\"gesture\":0}]}\n\n");
    assert_eq!(ev, vec![(4, json!({"events": [{"panelId": 7397, "gesture": 0}]}))]);
    assert!(p.feed(b"data: no id\n\n").is_empty());
}

#[test]
fn events_and_gestures() {
    let mut s = parse_info(&shapes_info()).state;
    assert!(!s.apply_event(1, &json!({"events": [{"attr": 1, "value": false}, {"attr": 2, "value": 30}, {"attr": 5, "value": 3000}, {"attr": 6, "value": "ct"}]})));
    assert_eq!((s.on, s.brightness, s.ct, s.color_mode.as_str()), (false, 30, 3000, "ct"));
    assert!(!s.apply_event(3, &json!({"events": [{"attr": 1, "value": "Starlight"}]})));
    assert_eq!(s.effect().as_deref(), Some("Starlight"));
    assert!(s.apply_event(3, &json!({"events": [{"attr": 1, "value": "Brand New"}]})), "unknown effect → refetch list");
    assert!(!s.apply_event(3, &json!({"events": [{"attr": 1, "value": "*Dynamic*"}]})));
    assert_eq!(s.effect(), None);
    let t = touch_events(&json!({"events": [{"panelId": 7397, "gesture": 0}, {"panelId": -1, "gesture": 5}, {"panelId": 1, "gesture": 9}]}));
    assert_eq!(t, vec![(7397, "single_tap"), (-1, "swipe_right")]);
    let names: Vec<_> = (0..6).filter_map(gesture_name).collect();
    assert_eq!(names, ["single_tap", "double_tap", "swipe_up", "swipe_down", "swipe_left", "swipe_right"]);
}

// ---------------------------------------------------------------- fake device

#[derive(Clone)]
struct Fake {
    info: Arc<Mutex<Value>>,
    puts: Arc<Mutex<Vec<(String, Value)>>>,
    pair_calls: Arc<Mutex<u32>>,
    /// 403 for this many pairing attempts, then 200.
    pair_after: u32,
    down: Arc<Mutex<bool>>,
    tx: tokio::sync::broadcast::Sender<String>,
}

const TOKEN: &str = "QxbV2V3bFHz7Ckjd5WnMfp4Xe5qYv8uR";

async fn fake(pair_after: u32) -> (Fake, String) {
    let f = Fake { info: Arc::new(Mutex::new(shapes_info())), puts: Default::default(), pair_calls: Default::default(), pair_after, down: Default::default(), tx: tokio::sync::broadcast::channel(16).0 };
    let app = Router::new()
        .route(
            "/api/v1/new",
            post(|AxState(f): AxState<Fake>| async move {
                let mut n = f.pair_calls.lock();
                *n += 1;
                if *n <= f.pair_after {
                    StatusCode::FORBIDDEN.into_response()
                } else {
                    Json(json!({"auth_token": TOKEN})).into_response()
                }
            }),
        )
        .route(
            "/api/v1/{token}/",
            get(|AxState(f): AxState<Fake>, Path(t): Path<String>| async move {
                if t != TOKEN {
                    StatusCode::UNAUTHORIZED.into_response()
                } else if *f.down.lock() {
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                } else {
                    Json(f.info.lock().clone()).into_response()
                }
            }),
        )
        .route(
            "/api/v1/{token}/{what}",
            put(|AxState(f): AxState<Fake>, Path((_t, what)): Path<(String, String)>, Json(b): Json<Value>| async move {
                let mut info = f.info.lock();
                if what == "effects" {
                    info["effects"]["select"] = b["select"].clone();
                    info["state"]["colorMode"] = json!("effect");
                } else {
                    for (k, v) in b.as_object().unwrap() {
                        info["state"][k]["value"] = v["value"].clone();
                    }
                }
                f.puts.lock().push((what, b));
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/api/v1/{token}/events",
            get(|AxState(f): AxState<Fake>| async move {
                let mut rx = f.tx.subscribe();
                let s = async_stream::stream! {
                    yield Ok::<_, std::convert::Infallible>(":ok\n\n".to_string());
                    while let Ok(m) = rx.recv().await {
                        yield Ok(m);
                    }
                };
                ([("content-type", "text/event-stream")], axum::body::Body::from_stream(s))
            }),
        )
        .with_state(f.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (f, addr)
}

fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
}

fn entry(opts: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "e".into(), domain: DOMAIN.into(), title: "Nanoleaf".into(), options: d(opts), enabled: true }
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn pairing_setup_commands_and_events() {
    let (f, host) = fake(2).await;
    let (h, _d) = hub();
    let e = entry(json!({"host": host, "_pair_interval": 0.02, "_pair_timeout": 5, "scan_interval": 30}));
    h.storage.set("config_entries/e", &e).unwrap();
    let mut notes = h.bus.subscribe();
    let mut ctx = SetupCtx::new(h.clone(), e);
    Nanoleaf.setup(&mut ctx).await.unwrap();
    assert_eq!(*f.pair_calls.lock(), 3, "403 twice, then the token");
    let stored: ConfigEntry = h.storage.get("config_entries/e").unwrap().unwrap();
    assert_eq!(stored.options["token"], TOKEN);
    let n = std::iter::from_fn(|| notes.try_recv().ok()).find(|e| e.event_type == crate::core::EVENT_NOTIFICATION).unwrap();
    assert!(n.data["message"].as_str().unwrap().contains("power button"));

    let lights = h.states.domain("light");
    assert_eq!(lights.len(), 1);
    let id = lights[0].entity_id.clone();
    assert_eq!((lights[0].state.as_str(), lights[0].attributes["friendly_name"].as_str()), ("on", Some("Shapes 4D2A")));
    assert_eq!(lights[0].attributes["brightness"], 166);
    let dev = h.registry.devices().into_iter().find(|d| d.id == "nanoleaf_s19124c8036").expect("device by serial");
    assert_eq!((dev.model.as_deref(), dev.sw_version.as_deref()), (Some("Shapes (NL42)"), Some("9.2.4")));

    // turn_on brightness + hs → one PUT /state; effect → PUT /effects.
    h.call_service("light", "turn_on", Target::entities([id.clone()]), d(json!({"brightness": 128, "hs_color": [30, 50]})), Context::new()).await.unwrap();
    h.call_service("light", "turn_on", Target::entities([id.clone()]), d(json!({"effect": "Blaze"})), Context::new()).await.unwrap();
    assert!(h.call_service("light", "turn_on", Target::entities([id.clone()]), d(json!({"effect": "Nope"})), Context::new()).await.is_err());
    assert_eq!(
        f.puts.lock().clone(),
        vec![("state".to_owned(), json!({"on": {"value": true}, "brightness": {"value": 50}, "hue": {"value": 30}, "sat": {"value": 50}})), ("effects".to_owned(), json!({"select": "Blaze"}))]
    );
    let s = h.states.get(&id).unwrap();
    assert_eq!((s.attributes["brightness"].as_i64(), s.attributes["effect"].as_str()), (Some(128), Some("Blaze")));

    // SSE: state change, then a touch gesture.
    wait_for("event stream", || f.tx.receiver_count() > 0).await;
    let mut bus = h.bus.subscribe();
    f.tx.send("id: 1\ndata: {\"events\":[{\"attr\":1,\"value\":false}]}\n\n".into()).unwrap();
    wait_for("off via SSE", || h.states.get(&id).unwrap().state == "off").await;
    f.tx.send("id: 4\ndata: {\"events\":[{\"panelId\":7397,\"gesture\":1}]}\n\n".into()).unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = bus.recv().await.unwrap();
            if e.event_type == "nanoleaf_event" {
                return e;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(ev.data["gesture"], "double_tap");
    assert_eq!(ev.data["panel_id"], 7397);
    assert_eq!(ev.data["device_id"], "nanoleaf_s19124c8036");
}

#[tokio::test]
async fn poll_and_unavailable() {
    let (f, host) = fake(0).await;
    let (h, _d) = hub();
    let mut ctx = SetupCtx::new(h.clone(), entry(json!({"host": host, "token": TOKEN, "scan_interval": 0.1, "device_id": "2A:4B:1C:00:11:22"})));
    Nanoleaf.setup(&mut ctx).await.unwrap();
    let id = h.states.domain("light")[0].entity_id.clone();
    assert!(h.registry.devices().iter().any(|d| d.id == "nanoleaf_2a_4b_1c_00_11_22" || d.identifiers.contains(&"2A:4B:1C:00:11:22".to_owned())));
    f.info.lock()["state"]["brightness"]["value"] = json!(100);
    wait_for("poll picks up brightness", || h.states.get(&id).unwrap().attributes["brightness"] == 255).await;
    *f.down.lock() = true;
    wait_for("unavailable", || h.states.get(&id).unwrap().state == "unavailable").await;
}

#[tokio::test]
async fn bad_token_pair_timeout_and_unreachable() {
    let (_f, host) = fake(u32::MAX).await;
    let (h, _d) = hub();
    let err = Nanoleaf.setup(&mut SetupCtx::new(h.clone(), entry(json!({"host": host, "token": "wrong"})))).await.unwrap_err();
    assert!(format!("{err:#}").contains("clear the token"), "{err:#}");
    let err = Nanoleaf.setup(&mut SetupCtx::new(h.clone(), entry(json!({"host": host, "_pair_interval": 0.02, "_pair_timeout": 0.1})))).await.unwrap_err();
    assert!(format!("{err:#}").contains("did not enter pairing mode"), "{err:#}");
    let err = Nanoleaf.setup(&mut SetupCtx::new(h.clone(), entry(json!({"host": "127.0.0.1:1"})))).await.unwrap_err();
    assert!(format!("{err:#}").contains("cannot reach"), "{err:#}");
    let err = Nanoleaf.setup(&mut SetupCtx::new(h.clone(), entry(json!({"host": "127.0.0.1:1", "token": TOKEN})))).await.unwrap_err();
    assert!(format!("{err:#}").contains("cannot read"), "{err:#}");
    assert!(h.states.domain("light").is_empty());
}
