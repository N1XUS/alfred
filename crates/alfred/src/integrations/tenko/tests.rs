use super::*;
use crate::integrations::helpers_ext::testutil::*;
use axum::extract::{Form, Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use std::collections::HashMap;

#[derive(Default)]
struct Mock {
    smart: bool,
    /// Valid token; changing it expires the old one.
    token: String,
    logins: u32,
    posts: Vec<(String, Value)>,
    use_: String,
    cot: Value,
}

type S = Arc<Mutex<Mock>>;

fn authed(s: &S, h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {}", s.lock().token))
}

async fn server(smart: bool) -> (String, S) {
    let cot = if smart { json!({"x": "22", "y": "0.31"}) } else { json!({"status": "On", "temp": "21"}) };
    let st: S = Arc::new(Mutex::new(Mock { smart, token: "t1".into(), use_: "WChart".into(), cot, ..Default::default() }));
    let auth = |State(s): State<S>, Form(f): Form<HashMap<String, String>>| async move {
        let mut m = s.lock();
        m.logins += 1;
        if f.get("login").map(String::as_str) == Some("me") && f.get("password").map(String::as_str) == Some("pw") {
            axum::Json(json!({"status": "ok", "token": m.token}))
        } else {
            axum::Json(json!({"status": "error", "message": "Wrong login or password"}))
        }
    };
    let state_v1 = json!({"SN": "demo", "VER": "4.3w1.1", "AT": "15.4", "HE1": "On", "HE2": "Off", "WFT": "23.4", "RWFT": "19.0", "PMP": "Off", "PRS": "2.35", "STAT": {"days": "30", "kWt": "791"}, "POW": 15});
    let state_smart = json!({"SN": "pine", "VER": "v0.63", "AT": "27", "WFT": "23.6", "RWFT": "0", "PMP": ["On", ["NC"]], "PRS": "2.8", "STAT": 276, "POW": 0, "DSTAT": 23});
    let get_v1 = move |State(s): State<S>, h: HeaderMap, Path(p): Path<String>| {
        let state_v1 = state_v1.clone();
        async move {
            if !authed(&s, &h) {
                return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({"status": "error", "message": "Unauthorized"})));
            }
            let m = s.lock();
            let v = match p.as_str() {
                "total_state" if !m.smart => state_v1,
                "used_chart_type" => json!({"USE": m.use_}),
                "const_temp" => json!({"COT": m.cot}),
                _ => return (axum::http::StatusCode::NOT_FOUND, axum::Json(json!({}))),
            };
            (axum::http::StatusCode::OK, axum::Json(v))
        }
    };
    let full = move |State(s): State<S>, h: HeaderMap| {
        let state_smart = state_smart.clone();
        async move {
            if !authed(&s, &h) {
                return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({"status": "error", "message": "Unauthorized"})));
            }
            let m = s.lock();
            if !m.smart {
                return (axum::http::StatusCode::NOT_FOUND, axum::Json(json!({})));
            }
            (axum::http::StatusCode::OK, axum::Json(json!({"state": state_smart, "settings": {}, "charts": {"USE": m.use_, "COT": m.cot, "VALTYPE": "float"}, "user_data": {}, "weather": {}})))
        }
    };
    let write = |State(s): State<S>, h: HeaderMap, Path(p): Path<String>, axum::Json(b): axum::Json<Value>| async move {
        if !authed(&s, &h) {
            return axum::Json(json!({"status": "error", "message": "Unauthorized"}));
        }
        let mut m = s.lock();
        let name = p.rsplit('/').next().unwrap_or_default().to_owned();
        match name.as_str() {
            "used_chart_type" => m.use_ = b["USE"].as_str().unwrap().to_owned(),
            "const_temp" => m.cot = b["COT"].clone(),
            _ => {}
        }
        m.posts.push((p, b));
        axum::Json(json!({"status": "ok", "message": "updated"}))
    };
    let app = axum::Router::new()
        .route("/api/v1/auth", post(auth))
        .route("/api/v1.2/smart/full_data", get(full))
        .route("/api/v1/{name}", get(get_v1).post(move |s, h, Path(n): Path<String>, b| write(s, h, Path(format!("v1/{n}")), b)))
        .route("/api/v1.2/smart/{name}", post(move |s, h, Path(n): Path<String>, b| write(s, h, Path(format!("v1.2/smart/{n}")), b)))
        .with_state(st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, st)
}

#[tokio::test]
async fn smart_boiler_readings_and_controls() {
    let (base, st) = server(true).await;
    let (h, _d) = hub();
    let err = setup(&h, &Tenko, DOMAIN, "t0", json!({"login": "me", "password": "bad", "x_base_url": base})).await.err().unwrap();
    assert!(err.to_string().contains("login"), "{err:#}");
    let _c = setup(&h, &Tenko, DOMAIN, "t1", json!({"login": "me", "password": "pw", "x_base_url": base})).await.unwrap();
    assert_eq!(state(&h, "climate.boiler"), "auto");
    assert_eq!(attr(&h, "climate.boiler", "current_temperature"), json!(27.0));
    assert_eq!(attr(&h, "climate.boiler", "temperature"), json!(22.0));
    assert_eq!(attr(&h, "climate.boiler", "preset_mode"), json!("weekly"));
    assert_eq!(attr(&h, "climate.boiler", "hvac_action"), json!("idle"));
    assert_eq!(state(&h, "sensor.boiler_flow_temperature"), "23.6");
    assert_eq!(state(&h, "sensor.boiler_pressure"), "2.8");
    assert_eq!(state(&h, "sensor.boiler_energy_30_days"), "276");
    assert_eq!(state(&h, "sensor.boiler_energy_today"), "23");
    assert_eq!(state(&h, "binary_sensor.boiler_pump"), "on");

    // A setpoint keeps COT.y and switches to constant temperature.
    call(&h, "climate", "set_temperature", json!({"entity_id": "climate.boiler", "temperature": 23.4})).await.unwrap();
    let posts = st.lock().posts.clone();
    assert_eq!(posts[0], ("v1.2/smart/const_temp".to_owned(), json!({"COT": {"x": "23.5", "y": "0.31"}})));
    assert_eq!(posts[1], ("v1.2/smart/used_chart_type".to_owned(), json!({"USE": "Temp"})));
    assert_eq!(state(&h, "climate.boiler"), "heat");
    assert_eq!(attr(&h, "climate.boiler", "temperature"), json!(23.5));
    call(&h, "climate", "set_preset_mode", json!({"entity_id": "climate.boiler", "preset_mode": "daily"})).await.unwrap();
    assert_eq!(st.lock().use_, "DChart");
    assert!(call(&h, "climate", "set_temperature", json!({"entity_id": "climate.boiler", "temperature": 60})).await.is_err());
    assert!(call(&h, "climate", "set_hvac_mode", json!({"entity_id": "climate.boiler", "hvac_mode": "off"})).await.is_err());

    // An expired token: log in again once and carry on.
    st.lock().token = "t2".into();
    let logins = st.lock().logins;
    call(&h, "climate", "set_hvac_mode", json!({"entity_id": "climate.boiler", "hvac_mode": "heat"})).await.unwrap();
    assert_eq!(st.lock().logins, logins + 1);
    assert_eq!(st.lock().use_, "Temp");
}

#[tokio::test]
async fn older_controllers_use_the_v1_calls() {
    let (base, st) = server(false).await;
    let (h, _d) = hub();
    let _c = setup(&h, &Tenko, DOMAIN, "t1", json!({"login": "me", "password": "pw", "name": "Kotel", "x_base_url": base})).await.unwrap();
    assert_eq!(attr(&h, "climate.kotel", "current_temperature"), json!(15.4));
    assert_eq!(attr(&h, "climate.kotel", "temperature"), json!(21.0));
    assert_eq!(attr(&h, "climate.kotel", "hvac_action"), json!("heating"));
    assert_eq!(state(&h, "sensor.kotel_energy_30_days"), "791");
    assert_eq!(state(&h, "sensor.kotel_energy_today"), "<none>");
    assert_eq!(state(&h, "binary_sensor.kotel_pump"), "off");
    call(&h, "climate", "set_temperature", json!({"entity_id": "climate.kotel", "temperature": 20})).await.unwrap();
    assert_eq!(st.lock().posts[0], ("v1/const_temp".to_owned(), json!({"COT": {"status": "On", "temp": "20"}})));
}
