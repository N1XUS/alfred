use super::*;
use crate::integrations::helpers_ext::testutil::*;
use crate::integrations::oauth2::{self, DevicePending, DevicePoll};
use crate::integrations::IntegrationManager;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Form;
use std::collections::HashMap;

/// Mock of tado's login server and API.
#[derive(Default)]
struct Mock {
    device_forms: Mutex<Vec<HashMap<String, String>>>,
    token_forms: Mutex<Vec<HashMap<String, String>>>,
    /// `deny` → access_denied instead of approval.
    deny: Mutex<bool>,
    n: Mutex<u32>,
    access: Mutex<String>,
    refresh: Mutex<String>,
    /// zone id → overlay setting + termination
    overlays: Mutex<HashMap<i64, Value>>,
    presence: Mutex<String>,
    /// (method, path, body)
    calls: Mutex<Vec<(String, String, Value)>>,
    rate_limited: Mutex<bool>,
}

fn err(code: &str) -> Response {
    (StatusCode::BAD_REQUEST, axum::Json(json!({"error": code}))).into_response()
}

async fn device_authorize(State(m): State<Arc<Mock>>, Form(f): Form<HashMap<String, String>>) -> Response {
    m.device_forms.lock().push(f);
    axum::Json(json!({
        "device_code": "dev1", "user_code": "ABCD-1234", "expires_in": 300, "interval": 5,
        "verification_uri": "https://login.tado.com/oauth2/device",
        "verification_uri_complete": "https://login.tado.com/oauth2/device?user_code=ABCD-1234"
    }))
    .into_response()
}

async fn token(State(m): State<Arc<Mock>>, Form(f): Form<HashMap<String, String>>) -> Response {
    m.token_forms.lock().push(f.clone());
    if f.get("client_id").map(String::as_str) != Some(CLIENT_ID) || f.contains_key("client_secret") {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({"error": "invalid_client"}))).into_response();
    }
    let issue = |m: &Mock| {
        let mut n = m.n.lock();
        *n += 1;
        *m.access.lock() = format!("a{n}");
        *m.refresh.lock() = format!("r{n}");
        axum::Json(json!({"access_token": format!("a{n}"), "refresh_token": format!("r{n}"), "expires_in": 599, "token_type": "bearer", "scope": "offline_access"})).into_response()
    };
    match f.get("grant_type").map(String::as_str) {
        Some("urn:ietf:params:oauth:grant-type:device_code") if f.get("device_code").map(String::as_str) == Some("dev1") => {
            // First poll: not approved yet.
            if m.token_forms.lock().iter().filter(|f| f.contains_key("device_code")).count() == 1 {
                return err("authorization_pending");
            }
            if *m.deny.lock() {
                return err("access_denied");
            }
            issue(&m)
        }
        // Rotation: only the latest refresh token works, once.
        Some("refresh_token") if f.get("refresh_token") == Some(&*m.refresh.lock()) => issue(&m),
        Some("refresh_token") => err("invalid_grant"),
        _ => err("invalid_request"),
    }
}

fn authed(m: &Mock, h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {}", m.access.lock()))
}

fn guard(m: &Mock, h: &HeaderMap) -> Option<Response> {
    if *m.rate_limited.lock() {
        return Some((StatusCode::TOO_MANY_REQUESTS, [("ratelimit", "\"perday\";r=0;t=600")], "").into_response());
    }
    (!authed(m, h)).then(|| (StatusCode::UNAUTHORIZED, axum::Json(json!({"errors": [{"code": "unauthorized", "title": "Unauthorized"}]}))).into_response())
}

async fn me(State(m): State<Arc<Mock>>, h: HeaderMap) -> Response {
    if let Some(r) = guard(&m, &h) {
        return r;
    }
    axum::Json(json!({"name": "Test", "homes": [{"id": 1, "name": "House"}]})).into_response()
}

async fn zones(State(m): State<Arc<Mock>>, h: HeaderMap, Path(home): Path<i64>) -> Response {
    if let Some(r) = guard(&m, &h) {
        return r;
    }
    assert_eq!(home, 1);
    axum::Json(json!([
        {"id": 1, "name": "Living room", "type": "HEATING", "devices": [{"deviceType": "RU02", "serialNo": "RU1"}]},
        {"id": 2, "name": "Bedroom", "type": "HEATING", "devices": [{"deviceType": "VA02", "serialNo": "VA1"}]},
        {"id": 0, "name": "Hot water", "type": "HOT_WATER", "devices": []}
    ]))
    .into_response()
}

fn zone_state(m: &Mock, id: i64) -> Value {
    let (inside, power, window) = if id == 1 { (20.5, 0, Value::Null) } else { (17.0, 40, json!({"detectedTime": "2026-12-08T10:00:00Z", "durationInSeconds": 900})) };
    let presence = m.presence.lock().clone();
    let mut s = json!({
        "tadoMode": if presence.is_empty() { "HOME" } else { presence.as_str() },
        "setting": {"type": "HEATING", "power": "ON", "temperature": {"celsius": 19.0}},
        "overlayType": null, "overlay": null, "openWindow": window,
        "link": {"state": "ONLINE"},
        "activityDataPoints": {"heatingPower": {"type": "PERCENTAGE", "percentage": power}},
        "sensorDataPoints": {"insideTemperature": {"celsius": inside}, "humidity": {"type": "PERCENTAGE", "percentage": 45.1}}
    });
    if let Some(o) = m.overlays.lock().get(&id) {
        s["setting"] = o["setting"].clone();
        s["overlayType"] = json!("MANUAL");
        s["overlay"] = json!({"type": "MANUAL", "setting": o["setting"], "termination": {"type": o["termination"]["typeSkillBasedApp"]}});
    }
    s
}

async fn zone_states(State(m): State<Arc<Mock>>, h: HeaderMap) -> Response {
    if let Some(r) = guard(&m, &h) {
        return r;
    }
    m.calls.lock().push(("GET".into(), "zoneStates".into(), Value::Null));
    axum::Json(json!({"zoneStates": {"1": zone_state(&m, 1), "2": zone_state(&m, 2)}})).into_response()
}

async fn one_state(State(m): State<Arc<Mock>>, h: HeaderMap, Path((_, z)): Path<(i64, i64)>) -> Response {
    if let Some(r) = guard(&m, &h) {
        return r;
    }
    axum::Json(zone_state(&m, z)).into_response()
}

async fn overlay(State(m): State<Arc<Mock>>, h: HeaderMap, method: axum::http::Method, Path((_, z)): Path<(i64, i64)>, body: String) -> Response {
    if let Some(r) = guard(&m, &h) {
        return r;
    }
    let b: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    m.calls.lock().push((method.to_string(), format!("zones/{z}/overlay"), b.clone()));
    if method == axum::http::Method::PUT {
        m.overlays.lock().insert(z, b.clone());
        axum::Json(b).into_response()
    } else {
        m.overlays.lock().remove(&z);
        StatusCode::NO_CONTENT.into_response()
    }
}

async fn presence(State(m): State<Arc<Mock>>, h: HeaderMap, method: axum::http::Method, body: String) -> Response {
    if let Some(r) = guard(&m, &h) {
        return r;
    }
    let b: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    m.calls.lock().push((method.to_string(), "presenceLock".into(), b.clone()));
    *m.presence.lock() = b["homePresence"].as_str().unwrap_or("HOME").to_owned();
    StatusCode::NO_CONTENT.into_response()
}

async fn server() -> (Arc<Mock>, String) {
    use axum::routing::{get, post, put};
    let m = Arc::new(Mock::default());
    let app = axum::Router::new()
        .route("/oauth2/device_authorize", post(device_authorize))
        .route("/oauth2/token", post(token))
        .route("/api/v2/me", get(me))
        .route("/api/v2/homes/{h}/zones", get(zones))
        .route("/api/v2/homes/{h}/zoneStates", get(zone_states))
        .route("/api/v2/homes/{h}/zones/{z}/state", get(one_state))
        .route("/api/v2/homes/{h}/zones/{z}/overlay", put(overlay).delete(overlay))
        .route("/api/v2/homes/{h}/presenceLock", put(presence).delete(presence))
        .with_state(m.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (m, base)
}

fn manager(h: &Arc<Hub>) -> Arc<IntegrationManager> {
    let mut m = IntegrationManager::new(h.clone());
    Arc::get_mut(&mut m).unwrap().integrations.insert("tado", Arc::new(Tado));
    m
}

/// Let the next poll through now instead of after the provider's interval.
fn due(h: &Hub, flow_id: &str) {
    let key = format!("oauth2/device/{flow_id}");
    let mut p: DevicePending = h.storage.get(&key).unwrap().unwrap();
    p.next_poll = 0;
    h.storage.set(&key, &p).unwrap();
}

fn expire_soon(h: &Hub, id: &str) {
    let mut t = oauth2::token(h, id).unwrap();
    t.expires_at = chrono::Utc::now().timestamp() + 10;
    oauth2::store_token(h, id, &t).unwrap();
}

fn last_call(m: &Mock) -> (String, String, Value) {
    m.calls.lock().iter().rev().find(|c| c.1 != "zoneStates").cloned().unwrap()
}

#[tokio::test]
async fn device_flow_zones_commands_rotation() {
    let (h, _d) = hub();
    let (mock, base) = server().await;
    let m = manager(&h);
    let auth = format!("{base}/oauth2");
    let spec = spec(Some(&auth));
    let opts = json!({"x_base_url": format!("{base}/api/v2"), "x_auth_url": auth}).as_object().cloned().unwrap();

    // Device flow: code for the UI; the device code stays on the hub.
    let d = oauth2::device_start(&h, "tado", &spec, None, "My tado".into(), opts).await.unwrap();
    assert_eq!(d.user_code, "ABCD-1234");
    assert_eq!(d.verification_uri_complete.as_deref(), Some("https://login.tado.com/oauth2/device?user_code=ABCD-1234"));
    assert_eq!((d.interval, d.expires_in), (5, 300));
    assert!(!serde_json::to_string(&d).unwrap().contains("dev1"));
    let f = mock.device_forms.lock()[0].clone();
    assert_eq!((f["client_id"].as_str(), f["scope"].as_str()), (CLIENT_ID, "offline_access"));

    // Too early → pending without asking tado.
    assert!(matches!(oauth2::device_poll(&m, &d.flow_id).await.unwrap(), DevicePoll::Pending { .. }));
    assert!(mock.token_forms.lock().is_empty());
    // Not approved yet → pending.
    due(&h, &d.flow_id);
    assert!(matches!(oauth2::device_poll(&m, &d.flow_id).await.unwrap(), DevicePoll::Pending { interval: 5 }));
    assert_eq!(mock.token_forms.lock()[0]["grant_type"], "urn:ietf:params:oauth:grant-type:device_code");
    // Approved → entry created and loaded.
    due(&h, &d.flow_id);
    let DevicePoll::Done(entry) = oauth2::device_poll(&m, &d.flow_id).await.unwrap() else { panic!("not done") };
    assert_eq!(entry.title, "My tado");
    assert_eq!(m.entry_status(&entry).state, "loaded");
    let t = oauth2::token(&h, &entry.entry_id).unwrap();
    assert_eq!((t.access_token.as_str(), t.refresh_token.as_deref()), ("a1", Some("r1")));
    // Single use.
    assert!(oauth2::device_poll(&m, &d.flow_id).await.is_err());

    // Zones → climates (heating only) + window sensors.
    assert_eq!(state(&h, "climate.living_room"), "auto");
    assert_eq!(state(&h, "climate.bedroom"), "auto");
    assert_eq!(state(&h, "climate.hot_water"), "<none>");
    assert_eq!(attr(&h, "climate.living_room", "current_temperature"), json!(20.5));
    assert_eq!(attr(&h, "climate.living_room", "current_humidity"), json!(45.1));
    assert_eq!(attr(&h, "climate.living_room", "temperature"), json!(19.0));
    assert_eq!(attr(&h, "climate.living_room", "hvac_action"), json!("idle"));
    assert_eq!(attr(&h, "climate.bedroom", "hvac_action"), json!("heating"));
    assert_eq!(attr(&h, "climate.bedroom", "preset_mode"), json!("home"));
    assert_eq!(state(&h, "binary_sensor.living_room_window"), "off");
    assert_eq!(state(&h, "binary_sensor.bedroom_window"), "on");
    assert_eq!(attr(&h, "binary_sensor.bedroom_window", "device_class"), json!("window"));

    // Expiring access token → refresh with r1; the rotated r2 is stored.
    expire_soon(&h, &entry.entry_id);
    call(&h, "climate", "set_temperature", json!({"entity_id": "climate.living_room", "temperature": 21.34})).await.unwrap();
    assert_eq!(mock.token_forms.lock().last().unwrap()["refresh_token"], "r1");
    let t = oauth2::token(&h, &entry.entry_id).unwrap();
    assert_eq!((t.access_token.as_str(), t.refresh_token.as_deref()), ("a2", Some("r2")));
    assert!(t.expires_at > chrono::Utc::now().timestamp() + 500);
    // Setpoint = overlay until the next schedule block.
    let (method, path, body) = last_call(&mock);
    assert_eq!((method.as_str(), path.as_str()), ("PUT", "zones/1/overlay"));
    assert_eq!(body, json!({"setting": {"type": "HEATING", "power": "ON", "temperature": {"celsius": 21.3}}, "termination": {"typeSkillBasedApp": "NEXT_TIME_BLOCK"}}));
    assert_eq!(state(&h, "climate.living_room"), "heat");
    assert_eq!(attr(&h, "climate.living_room", "temperature"), json!(21.3));

    // Second rotation uses the persisted r2 (r1 is dead at tado).
    expire_soon(&h, &entry.entry_id);
    // auto → overlay deleted.
    call(&h, "climate", "set_hvac_mode", json!({"entity_id": "climate.living_room", "hvac_mode": "auto"})).await.unwrap();
    assert_eq!(mock.token_forms.lock().last().unwrap()["refresh_token"], "r2");
    assert_eq!(oauth2::token(&h, &entry.entry_id).unwrap().refresh_token.as_deref(), Some("r3"));
    let (method, path, _) = last_call(&mock);
    assert_eq!((method.as_str(), path.as_str()), ("DELETE", "zones/1/overlay"));
    assert_eq!(state(&h, "climate.living_room"), "auto");

    // Away: home-wide presence lock, every zone shows it.
    call(&h, "climate", "set_preset_mode", json!({"entity_id": "climate.bedroom", "preset_mode": "away"})).await.unwrap();
    let (method, path, body) = last_call(&mock);
    assert_eq!((method.as_str(), path.as_str(), body), ("PUT", "presenceLock", json!({"homePresence": "AWAY"})));
    assert_eq!(attr(&h, "climate.bedroom", "preset_mode"), json!("away"));
    assert_eq!(attr(&h, "climate.living_room", "preset_mode"), json!("away"));
    call(&h, "climate", "set_preset_mode", json!({"entity_id": "climate.bedroom", "preset_mode": "auto"})).await.unwrap();
    let (method, path, _) = last_call(&mock);
    assert_eq!((method.as_str(), path.as_str()), ("DELETE", "presenceLock"));
    assert_eq!(attr(&h, "climate.living_room", "preset_mode"), json!("home"));

    // Boost: 25 °C for 30 minutes.
    call(&h, "climate", "set_preset_mode", json!({"entity_id": "climate.bedroom", "preset_mode": "boost"})).await.unwrap();
    let (_, _, body) = last_call(&mock);
    assert_eq!(body["termination"], json!({"typeSkillBasedApp": "TIMER", "durationInSeconds": 1800}));
    assert_eq!(attr(&h, "climate.bedroom", "preset_mode"), json!("boost"));

    // Off.
    call(&h, "climate", "turn_off", json!({"entity_id": "climate.bedroom"})).await.unwrap();
    let (_, _, body) = last_call(&mock);
    assert_eq!(body["setting"], json!({"type": "HEATING", "power": "OFF"}));
    assert_eq!(state(&h, "climate.bedroom"), "off");
    assert_eq!(attr(&h, "climate.bedroom", "hvac_action"), json!("off"));
    assert!(call(&h, "climate", "set_temperature", json!({"entity_id": "climate.bedroom", "temperature": 30})).await.is_err());

    // Daily quota used up → paused, no further requests reach tado.
    *mock.rate_limited.lock() = true;
    assert!(call(&h, "climate", "turn_on", json!({"entity_id": "climate.bedroom"})).await.is_err());
    *mock.rate_limited.lock() = false;
    let n = mock.calls.lock().len();
    let e = call(&h, "climate", "turn_on", json!({"entity_id": "climate.bedroom"})).await.unwrap_err();
    assert!(format!("{e:#}").contains("limit"), "{e:#}");
    assert_eq!(mock.calls.lock().len(), n);
}

#[tokio::test]
async fn device_flow_declined() {
    let (h, _d) = hub();
    let (mock, base) = server().await;
    *mock.deny.lock() = true;
    let m = manager(&h);
    let spec = spec(Some(&format!("{base}/oauth2")));
    let d = oauth2::device_start(&h, "tado", &spec, None, String::new(), Default::default()).await.unwrap();
    due(&h, &d.flow_id);
    assert!(matches!(oauth2::device_poll(&m, &d.flow_id).await.unwrap(), DevicePoll::Pending { .. }));
    due(&h, &d.flow_id);
    assert!(format!("{:#}", oauth2::device_poll(&m, &d.flow_id).await.unwrap_err()).contains("declined"));
    assert!(m.entries().is_empty());
    assert!(oauth2::device_poll(&m, "../../config_entries/x").await.is_err());
    // Redirect-style authorize is refused for a device-code integration.
    assert!(oauth2::authorize(&h, "tado", &spec, None, String::new(), Default::default(), "https://hub/cb").is_err());
}

#[test]
fn ratelimit_header() {
    assert_eq!(parse_ratelimit("\"perday\";r=0;t=123"), (Some(0), Some(123)));
    assert_eq!(parse_ratelimit("\"perday\";r=87"), (Some(87), None));
    assert_eq!(parse_ratelimit("garbage"), (None, None));
}
