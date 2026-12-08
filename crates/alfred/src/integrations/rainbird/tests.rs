use super::*;
use crate::integrations::helpers_ext::testutil::*;
use chrono::TimeZone;

const PW: &str = "s3cret";

#[derive(Default)]
struct Mock {
    active: u8,
    rain: bool,
    delay: u32,
    runs: Vec<(u32, u32)>,
    stops: u32,
}

/// A controller with zones 1–3 and 5 that speaks the encrypted tunnelSip protocol.
async fn controller() -> (String, Arc<Mutex<Mock>>) {
    let st = Arc::new(Mutex::new(Mock::default()));
    let s = st.clone();
    let app = axum::Router::new().route(
        "/stick",
        axum::routing::post(move |body: axum::body::Bytes| {
            let s = s.clone();
            async move {
                let Ok(plain) = decrypt(PW, &body) else { return (axum::http::StatusCode::FORBIDDEN, vec![]) };
                let req: Value = serde_json::from_slice(&plain).unwrap();
                assert_eq!((req["jsonrpc"].as_str(), req["method"].as_str()), (Some("2.0"), Some("tunnelSip")));
                let data = req["params"]["data"].as_str().unwrap().to_owned();
                assert_eq!(req["params"]["length"].as_u64(), Some(data.len() as u64 / 2));
                let mut m = s.lock();
                let reply = match &data[..2] {
                    "02" => "82000703".to_owned(),
                    "05" => "850000000012345678".to_owned(),
                    "03" => "830017000000".to_owned(), // zones 1, 2, 3, 5
                    "3F" => format!("BF00{:02X}000000", m.active),
                    "3E" => format!("BE{:02X}", m.rain as u8),
                    "36" => format!("B6{:04X}", m.delay),
                    "37" => {
                        m.delay = u32::from_str_radix(&data[2..6], 16).unwrap();
                        "0137".into()
                    }
                    "39" => {
                        let (z, min) = (u32::from_str_radix(&data[2..6], 16).unwrap(), u32::from_str_radix(&data[6..8], 16).unwrap());
                        m.runs.push((z, min));
                        m.active = 1 << (z - 1);
                        "0139".into()
                    }
                    "40" => {
                        m.stops += 1;
                        m.active = 0;
                        "0140".into()
                    }
                    _ => format!("00{}02", &data[..2]),
                };
                let resp = json!({"id": req["id"], "jsonrpc": "2.0", "result": {"length": reply.len() / 2, "data": reply}});
                (axum::http::StatusCode::OK, encrypt(PW, resp.to_string().as_bytes(), rand::random()))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, st)
}

#[test]
fn framing_round_trips_and_masks_decode_low_bit_first() {
    let body = encrypt(PW, br#"{"a":1}"#, [7; 16]);
    assert_eq!(body.len(), 32 + 16 + 16);
    assert_eq!(&body[..32], Sha256::digest(br#"{"a":1}"#).as_slice());
    assert_eq!(decrypt(PW, &body).unwrap(), br#"{"a":1}"#);
    assert!(decrypt("wrong", &body).is_err());
    assert_eq!(zones_in("01000000"), vec![1]);
    assert_eq!(zones_in("04000000"), vec![3]);
    assert_eq!(zones_in("00010000"), vec![9]);
    assert_eq!(zones_in("17000000"), vec![1, 2, 3, 5]);
}

#[tokio::test]
async fn zones_rain_sensor_and_delay() {
    let (base, st) = controller().await;
    let (h, _d) = hub();
    assert!(setup(&h, &RainBird, DOMAIN, "r0", json!({"host": "192.0.2.40", "password": "nope", "x_base_url": base})).await.is_err(), "wrong password");
    let _c = setup(&h, &RainBird, DOMAIN, "r1", json!({"host": "192.0.2.40", "password": PW, "name": "Garden", "x_base_url": base})).await.unwrap();
    for z in [1, 2, 3, 5] {
        assert_eq!(state(&h, &format!("switch.garden_zone_{z}")), "off");
    }
    assert_eq!(state(&h, "switch.garden_zone_4"), "<none>");
    assert_eq!(state(&h, "binary_sensor.garden_rain_sensor"), "off");
    assert_eq!(state(&h, "number.garden_rain_delay"), "0");

    call(&h, "switch", "turn_on", json!({"entity_id": "switch.garden_zone_3"})).await.unwrap();
    assert_eq!(st.lock().runs, vec![(3, 6)], "default 6 minutes");
    assert_eq!(state(&h, "switch.garden_zone_3"), "on");
    call(&h, DOMAIN, "start_irrigation", json!({"entity_id": "switch.garden_zone_5", "duration": 15})).await.unwrap();
    assert_eq!(st.lock().runs.last(), Some(&(5, 15)));
    assert!(call(&h, DOMAIN, "start_irrigation", json!({"entity_id": "switch.garden_zone_5", "duration": 500})).await.is_err());
    call(&h, "switch", "turn_off", json!({"entity_id": "switch.garden_zone_5"})).await.unwrap();
    assert_eq!(st.lock().stops, 1);
    assert_eq!(state(&h, "switch.garden_zone_5"), "off");

    call(&h, "number", "set_value", json!({"entity_id": "number.garden_rain_delay", "value": 3})).await.unwrap();
    assert_eq!(st.lock().delay, 3);
    assert_eq!(state(&h, "number.garden_rain_delay"), "3");
    assert!(call(&h, "number", "set_value", json!({"entity_id": "number.garden_rain_delay", "value": 30})).await.is_err());
}

fn weather(h: &Arc<Hub>, mm_per_hour: f64) {
    virtual_entity(h, "weather.home", "rainy", json!({}));
    h.register_service(
        "weather",
        "get_forecasts",
        "Forecast",
        "test",
        json!({}),
        Arc::new(move |_hub, call| {
            Box::pin(async move {
                let start = Utc.with_ymd_and_hms(2026, 6, 1, 5, 0, 0).unwrap();
                let list: Vec<Value> = (0..48).map(|k| json!({"datetime": (start + CDuration::hours(k)).to_rfc3339(), "precipitation": mm_per_hour})).collect();
                Ok(json!({ call.entity_ids[0].clone(): {"forecast": list} }))
            })
        }),
    );
}

#[tokio::test]
async fn rain_in_the_forecast_skips_the_day_once_and_logs_the_water_saved() {
    let (base, st) = controller().await;
    let (h, _d) = hub();
    weather(&h, 0.5); // 12 mm in 24 h
    let _c = setup(&h, &RainBird, DOMAIN, "r1", json!({"host": "192.0.2.40", "password": PW, "name": "Garden", "x_base_url": base, "litres_per_day": 800, "water_price": 2.5})).await.unwrap();
    let ctl = {
        // The controller behind the zone switches.
        let o = h.services.owner("switch.garden_zone_1").unwrap();
        assert!(o.owner_name().starts_with("rainbird:"));
        drop(o);
        ctl_of(&h, &base).await
    };
    let t = |hh: u32| Utc.with_ymd_and_hms(2026, 6, 1, hh, 0, 0).unwrap();
    ctl.rain_skip(t(4)).await;
    assert_eq!(st.lock().delay, 0, "before the check time");
    ctl.rain_skip(t(5)).await;
    assert_eq!(st.lock().delay, 1, "skipped today");
    assert_eq!(state(&h, "number.garden_rain_delay"), "1");
    let moves = crate::moves::load(&h);
    assert_eq!(moves.len(), 1);
    assert_eq!((moves[0].domain.as_str(), moves[0].saved_in("L"), moves[0].saved_in("€")), ("irrigation", 800.0, 2.0));
    assert!(moves[0].text.contains("12 mm"), "{}", moves[0].text);
    // Once a day, and never over a delay someone else set.
    st.lock().delay = 0;
    ctl.rain_skip(t(9)).await;
    assert_eq!(st.lock().delay, 0);
    st.lock().delay = 2;
    ctl.refresh().await;
    ctl.rain_skip(t(5) + CDuration::days(1)).await;
    assert_eq!(st.lock().delay, 2);
    assert_eq!(crate::moves::load(&h).len(), 1);
}

#[tokio::test]
async fn a_dry_forecast_leaves_watering_alone() {
    let (base, st) = controller().await;
    let (h, _d) = hub();
    weather(&h, 0.1); // 2.4 mm
    let _c = setup(&h, &RainBird, DOMAIN, "r1", json!({"host": "192.0.2.40", "password": PW, "name": "Garden", "x_base_url": base})).await.unwrap();
    let ctl = ctl_of(&h, &base).await;
    ctl.rain_skip(Utc.with_ymd_and_hms(2026, 6, 1, 6, 0, 0).unwrap()).await;
    assert_eq!(st.lock().delay, 0);
    assert!(crate::moves::load(&h).is_empty());
}

/// A second controller handle on the same mock and hub (same entities), for driving `rain_skip` by hand.
async fn ctl_of(h: &Arc<Hub>, base: &str) -> Arc<Controller> {
    let zone = |z: u32| (z, format!("switch.garden_zone_{z}"));
    let opts = |mm: f64| Opts { default_minutes: 6, skip_rain_mm: mm, check_at: NaiveTime::from_hms_opt(5, 0, 0).unwrap(), litres_per_day: 800.0, water_price: 2.5, weather: None };
    let c = Arc::new(Controller {
        hub: h.clone(),
        client: Client::new(format!("{base}/stick"), PW.into()).unwrap(),
        name: "Garden".into(),
        key: "rainbird/test/skip".into(),
        opts: opts(5.0),
        ids: Mutex::new(Ids { zones: [1, 2, 3, 5].map(zone).to_vec(), rain: "binary_sensor.garden_rain_sensor".into(), delay: "number.garden_rain_delay".into() }),
        last: Mutex::new(None),
    });
    c.refresh().await;
    c
}
