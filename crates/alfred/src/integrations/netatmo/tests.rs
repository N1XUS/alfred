use super::*;
use crate::integrations::helpers_ext::testutil::*;
use crate::integrations::oauth2;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};

#[derive(Default)]
struct Mock {
    /// room id → (mode, setpoint)
    rooms: Mutex<HashMap<String, (String, f64)>>,
    home_mode: Mutex<String>,
    calls: Mutex<Vec<(String, HashMap<String, String>)>>,
    /// getstationsdata answers 500.
    stations_down: std::sync::atomic::AtomicBool,
}

fn ok(h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer tok")
}

async fn homesdata(h: HeaderMap) -> Response {
    if !ok(&h) {
        return (StatusCode::FORBIDDEN, axum::Json(json!({"error": {"code": 3, "message": "Access token expired"}}))).into_response();
    }
    axum::Json(json!({"body": {"homes": [{
        "id": "home1", "name": "House",
        "rooms": [
            {"id": "r1", "name": "Living room", "type": "livingroom", "module_ids": ["therm1"]},
            {"id": "r2", "name": "Bedroom", "type": "bedroom", "module_ids": ["valve1"]},
            {"id": "r3", "name": "Hall", "type": "corridor", "module_ids": ["camera1"]}
        ],
        "modules": [
            {"id": "relay", "type": "NAPlug", "name": "Relay"},
            {"id": "therm1", "type": "NATherm1", "name": "Thermostat", "room_id": "r1"},
            {"id": "valve1", "type": "NRV", "name": "Valve", "room_id": "r2"},
            {"id": "camera1", "type": "NACamera", "name": "Camera", "room_id": "r3"}
        ]
    }]}})).into_response()
}

async fn homestatus(State(m): State<Arc<Mock>>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if !ok(&h) || q.get("home_id").map(String::as_str) != Some("home1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let rooms = m.rooms.lock().clone();
    let home_mode = m.home_mode.lock().clone();
    let room = |id: &str, measured: f64, power: u32| {
        let (mode, sp) = rooms.get(id).cloned().unwrap_or(("schedule".into(), 19.0));
        let mode = if home_mode == "schedule" || mode == "manual" || mode == "max" || mode == "off" { mode } else { home_mode.clone() };
        json!({"id": id, "reachable": true, "therm_measured_temperature": measured, "therm_setpoint_temperature": sp, "therm_setpoint_mode": mode, "heating_power_request": power, "open_window": false})
    };
    axum::Json(json!({"body": {"home": {"id": "home1", "rooms": [room("r1", 20.5, 0), room("r2", 17.0, 40)]}}})).into_response()
}

async fn stations(State(m): State<Arc<Mock>>, h: HeaderMap) -> Response {
    if !ok(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if m.stations_down.load(std::sync::atomic::Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    axum::Json(json!({"body": {"devices": [{
        "_id": "70:ee:50:00:00:01", "type": "NAMain", "station_name": "Home", "module_name": "Indoor", "reachable": true,
        "data_type": ["Temperature", "CO2", "Humidity", "Noise", "Pressure"],
        "dashboard_data": {"Temperature": 21.3, "CO2": 612, "Humidity": 44, "Noise": 38, "Pressure": 1012.4},
        "modules": [
            {"_id": "02:00:00:00:00:01", "type": "NAModule1", "module_name": "Outdoor", "reachable": true, "data_type": ["Temperature", "Humidity"], "dashboard_data": {"Temperature": 3.2, "Humidity": 88}},
            {"_id": "06:00:00:00:00:01", "type": "NAModule2", "module_name": "Wind", "reachable": false, "data_type": ["Wind"], "dashboard_data": {"WindStrength": 12}}
        ]
    }]}})).into_response()
}

async fn set(State(m): State<Arc<Mock>>, h: HeaderMap, uri: axum::http::Uri, Query(q): Query<HashMap<String, String>>) -> Response {
    if !ok(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    m.calls.lock().push((uri.path().to_owned(), q.clone()));
    if uri.path().ends_with("setthermmode") {
        *m.home_mode.lock() = q["mode"].clone();
    } else {
        let sp = q.get("temp").and_then(|t| t.parse().ok()).unwrap_or(19.0);
        let mode = match q["mode"].as_str() {
            "home" => "schedule",
            m => m,
        };
        m.rooms.lock().insert(q["room_id"].clone(), (mode.to_owned(), if mode == "max" { 30.0 } else { sp }));
    }
    axum::Json(json!({"status": "ok"})).into_response()
}

#[tokio::test]
async fn rooms_and_station() {
    let mock = Arc::new(Mock::default());
    *mock.home_mode.lock() = "schedule".into();
    let app = axum::Router::new()
        .route("/api/homesdata", axum::routing::get(homesdata))
        .route("/api/homestatus", axum::routing::get(homestatus))
        .route("/api/getstationsdata", axum::routing::get(stations))
        .route("/api/setroomthermpoint", axum::routing::post(set))
        .route("/api/setthermmode", axum::routing::post(set))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (h, _d) = hub();
    assert!(setup(&h, &Netatmo, "netatmo", "n1", json!({"x_base_url": base})).await.is_err(), "not connected");
    oauth2::store_token(&h, "n1", &oauth2::Token { access_token: "tok".into(), refresh_token: Some("r".into()), expires_at: 0, scope: None, reauth: false }).unwrap();
    let _c = setup(&h, &Netatmo, "netatmo", "n1", json!({"x_base_url": base})).await.unwrap();

    // Rooms with heating modules only.
    assert_eq!(state(&h, "climate.living_room"), "auto");
    assert_eq!(state(&h, "climate.bedroom"), "auto");
    assert_eq!(state(&h, "climate.hall"), "<none>");
    assert_eq!(attr(&h, "climate.living_room", "current_temperature"), json!(20.5));
    assert_eq!(attr(&h, "climate.living_room", "hvac_action"), json!("idle"));
    assert_eq!(attr(&h, "climate.bedroom", "hvac_action"), json!("heating"));
    assert_eq!(attr(&h, "climate.bedroom", "preset_mode"), json!("schedule"));

    // Station sensors; unreachable module → unavailable.
    assert_eq!(state(&h, "sensor.indoor_co2"), "612");
    assert_eq!(attr(&h, "sensor.indoor_co2", "device_class"), json!("carbon_dioxide"));
    assert_eq!(state(&h, "sensor.outdoor_temperature"), "3.2");
    assert_eq!(state(&h, "sensor.wind_wind"), "unavailable");

    // Manual setpoint (rounded to 0.5).
    call(&h, "climate", "set_temperature", json!({"entity_id": "climate.living_room", "temperature": 22.3})).await.unwrap();
    let (path, q) = mock.calls.lock().last().cloned().unwrap();
    assert_eq!(path, "/api/setroomthermpoint");
    assert_eq!((q["room_id"].as_str(), q["mode"].as_str(), q["temp"].as_str()), ("r1", "manual", "22.5"));
    assert_eq!(state(&h, "climate.living_room"), "heat");
    assert_eq!(attr(&h, "climate.living_room", "temperature"), json!(22.5));

    // Boost, then back to schedule.
    call(&h, "climate", "set_preset_mode", json!({"entity_id": "climate.living_room", "preset_mode": "boost"})).await.unwrap();
    assert_eq!(attr(&h, "climate.living_room", "preset_mode"), json!("boost"));
    call(&h, "climate", "set_hvac_mode", json!({"entity_id": "climate.living_room", "hvac_mode": "auto"})).await.unwrap();
    assert_eq!(state(&h, "climate.living_room"), "auto");

    // Home-wide away.
    call(&h, "climate", "set_preset_mode", json!({"entity_id": "climate.bedroom", "preset_mode": "away"})).await.unwrap();
    let (path, q) = mock.calls.lock().last().cloned().unwrap();
    assert_eq!((path.as_str(), q["mode"].as_str()), ("/api/setthermmode", "away"));
    assert_eq!(attr(&h, "climate.bedroom", "preset_mode"), json!("away"));

    // Off.
    call(&h, "climate", "turn_off", json!({"entity_id": "climate.bedroom"})).await.unwrap();
    assert_eq!(state(&h, "climate.bedroom"), "off");
    assert_eq!(attr(&h, "climate.bedroom", "hvac_action"), json!("off"));
    assert!(call(&h, "climate", "set_temperature", json!({"entity_id": "climate.bedroom", "temperature": 45})).await.is_err());
}

#[tokio::test]
async fn stations_go_unavailable_after_failed_polls() {
    let mock = Arc::new(Mock::default());
    *mock.home_mode.lock() = "schedule".into();
    let app = axum::Router::new()
        .route("/api/homesdata", axum::routing::get(homesdata))
        .route("/api/homestatus", axum::routing::get(homestatus))
        .route("/api/getstationsdata", axum::routing::get(stations))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (h, _d) = hub();
    oauth2::store_token(&h, "n2", &oauth2::Token { access_token: "tok".into(), refresh_token: Some("r".into()), expires_at: 0, scope: None, reauth: false }).unwrap();
    let _c = setup(&h, &Netatmo, "netatmo", "n2", json!({"x_base_url": base, "x_scan_ms": 30})).await.unwrap();
    assert_eq!(state(&h, "sensor.indoor_co2"), "612");
    mock.stations_down.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(state(&h, "sensor.indoor_co2"), "unavailable");
    assert_eq!(state(&h, "sensor.outdoor_temperature"), "unavailable");
    mock.stations_down.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(state(&h, "sensor.indoor_co2"), "612");
}
