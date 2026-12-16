use super::*;
use crate::integrations::helpers_ext::testutil::{call, hub, set, state, virtual_entity};
use chrono::TimeZone;

/// Monday 2026-06-01 08:00 UTC (the hub's time zone is UTC in tests).
fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, 8, 0, 0).unwrap()
}

/// Hourly forecast from 08:00: `rain[k]` mm in hour k, 15 °C.
fn hours(rain: &[f64]) -> Vec<Hour> {
    rain.iter()
        .enumerate()
        .map(|(k, mm)| Hour {
            start: t0() + Duration::hours(k as i64),
            mm: *mm,
            temp: Some(15.0),
            condition: if *mm > 0.0 { "rainy".into() } else { "cloudy".into() },
        })
        .collect()
}

/// (start, English reason, reason key) of a plan.
fn later(p: &Plan) -> (Option<DateTime<Utc>>, String, Option<&'static str>) {
    match p {
        Plan::Later { start, reason } => (Some(*start), reason.en(), reason.key()),
        Plan::Skip { reason } => (None, reason.en(), reason.key()),
        Plan::Now => (None, String::new(), None),
    }
}

fn mower() -> Mower {
    Mower { entity_id: "lawn_mower.garden".into(), name: "Garden".into(), ..Default::default() }
}

#[test]
fn plans_the_first_dry_block_after_rain_and_drying_time() {
    let m = mower(); // 3 h, dry 2 h, until 19:00
    let until = t0() + Duration::hours(11);
    let tz = chrono_tz::UTC;
    let none = t0() - Duration::hours(1);
    // Dry all day: now.
    assert_eq!(plan(&hours(&[0.0; 12]), &m, t0(), none, until, tz), Plan::Now);
    // Rain 08–10 → dry from 12:00.
    let p = plan(&hours(&[1.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), &m, t0(), none, until, tz);
    assert_eq!(later(&p), (Some(t0() + Duration::hours(4)), "3 mm of rain expected until 10:00".into(), Some("mow.reason.rain_mm")));
    if let Plan::Later { reason, .. } = &p {
        assert_eq!(reason.json()["params"], serde_json::json!({ "mm": 3.0, "until": "2026-06-01T10:00:00+00:00" }));
    }
    // A shower inside the first block pushes the block past it.
    let p = plan(&hours(&[0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), &m, t0(), none, until, tz);
    assert!(matches!(p, Plan::Later { start, .. } if start == t0() + Duration::hours(5)), "{p:?}");
    // Grass wet from earlier watering until 09:30.
    let p = plan(&hours(&[0.0; 12]), &m, t0(), t0() + Duration::minutes(90), until, tz);
    assert_eq!(later(&p), (Some(t0() + Duration::minutes(90)), "grass wet until 09:30".into(), Some("mow.reason.wet")));
    // Rain all afternoon too: no 3 h block before 19:00.
    let p = plan(&hours(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0]), &m, t0(), none, until, tz);
    assert_eq!(later(&p), (None, "5 mm of rain expected until 15:00".into(), Some("mow.reason.rain_mm")));
    // Frost.
    let mut cold = hours(&[0.0; 12]);
    cold.iter_mut().for_each(|h| h.temp = Some(2.0));
    assert_eq!(later(&plan(&cold, &m, t0(), none, until, tz)), (None, "too cold (below 4 °C)".into(), Some("mow.reason.cold")));
}

fn fake_weather(h: &Arc<Hub>, rain: Vec<f64>) {
    virtual_entity(h, "weather.home", "cloudy", json!({}));
    h.register_service(
        "weather",
        "get_forecasts",
        "Forecast",
        "test",
        json!({}),
        Arc::new(move |_hub, call| {
            let rain = rain.clone();
            Box::pin(async move {
                let list: Vec<Value> = rain.iter().enumerate().map(|(k, mm)| json!({"datetime": (t0() + Duration::hours(k as i64)).to_rfc3339(), "precipitation": mm, "temperature": 15.0, "condition": if *mm > 0.0 { "rainy" } else { "cloudy" }})).collect();
                Ok(json!({ call.entity_ids[0].clone(): {"forecast": list} }))
            })
        }),
    );
}

async fn rig(rain: Vec<f64>) -> (Arc<Hub>, Arc<SmartMow>, tempfile::TempDir) {
    let (h, d) = hub();
    virtual_entity(&h, "lawn_mower.garden", "docked", json!({"friendly_name": "Garden"}));
    fake_weather(&h, rain);
    let sm = SmartMow::start_with(h.clone(), false);
    call(&h, DOMAIN, "set", json!({"entity_id": "lawn_mower.garden", "start": "10:00", "until": "19:00", "hours": 3})).await.unwrap();
    (h, sm, d)
}

#[tokio::test]
async fn rain_in_the_morning_moves_mowing_to_the_afternoon_and_logs_it() {
    // Rain 10–12 (hours 2, 3), dry after.
    let (h, sm, _d) = rig(vec![0.0, 0.0, 1.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).await;
    sm.tick(t0()).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "docked", "before 10:00");
    sm.tick(t0() + Duration::hours(2)).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "docked", "raining: held");
    let v = call(&h, DOMAIN, "get", json!({})).await.unwrap().response;
    assert_eq!(v["mowers"][0]["today"]["status"], "held");
    assert_eq!(v["mowers"][0]["today"]["i18n"]["reason"]["key"], "mow.reason.rain_mm", "{v}");
    assert!(v["mowers"][0]["today"]["planned"].as_str().unwrap().contains("T14:00"), "{v}");
    sm.tick(t0() + Duration::hours(6)).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "mowing", "dry block from 14:00");
    let moves = crate::moves::load(&h);
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].domain, "mower");
    assert!(moves[0].text.contains("from 14:00 instead of 10:00: 2 mm of rain expected until 12:00"), "{}", moves[0].text);
    let i18n = moves[0].i18n.clone().unwrap();
    assert_eq!(i18n["key"], "mow.move.moved");
    assert_eq!(i18n["params"]["name"], "Garden");
    assert_eq!(i18n["params"]["start"], "10:00");
    assert_eq!(i18n["params"]["why"]["key"], "mow.reason.rain_mm");
    let listed = crate::moves::to_json(&moves[0], chrono_tz::UTC);
    assert_eq!(listed["i18n"]["text"]["key"], "mow.move.moved");
    assert_eq!(listed["i18n"]["summary"], "moves.summary");
    // Started once: later ticks change nothing.
    sm.tick(t0() + Duration::hours(7)).await;
    assert_eq!(crate::moves::load(&h).len(), 1);
}

#[tokio::test]
async fn a_wet_day_is_skipped_once_and_a_dry_day_mows_on_time() {
    let (h, sm, _d) = rig(vec![0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0]).await;
    sm.tick(t0() + Duration::hours(2)).await;
    sm.tick(t0() + Duration::hours(3)).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "docked");
    let moves = crate::moves::load(&h);
    assert_eq!(moves.len(), 1);
    assert!(moves[0].text.starts_with("Skipped mowing Garden today"), "{}", moves[0].text);
    assert_eq!(moves[0].i18n.as_ref().unwrap()["key"], "mow.move.skipped");
    assert_eq!(moves[0].saved_in("h"), 3.0);

    let (h, sm, _d) = rig(vec![0.0; 12]).await;
    sm.tick(t0() + Duration::hours(2)).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "mowing");
    assert!(crate::moves::load(&h).is_empty(), "on time: nothing to log");
}

#[tokio::test]
async fn rain_sends_a_mowing_mower_home_unless_someone_restarts_it() {
    // Mower runs its own schedule; Alfred only guards. Rain from 09:00.
    let (h, sm, _d) = rig(vec![0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).await;
    call(&h, DOMAIN, "set", json!({"entity_id": "lawn_mower.garden", "schedule": false})).await.unwrap();
    set(&h, "lawn_mower.garden", "mowing");
    sm.tick(t0()).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "mowing", "dry");
    sm.tick(t0() + Duration::minutes(70)).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "docked", "rain: sent home");
    let moves = crate::moves::load(&h);
    assert!(moves[0].text.starts_with("Sent Garden back to its dock: "), "{}", moves[0].text);
    assert_eq!(moves[0].i18n.as_ref().unwrap()["key"], "mow.move.docked");
    // Someone starts it again in the rain: theirs for the day.
    set(&h, "lawn_mower.garden", "mowing");
    sm.tick(t0() + Duration::minutes(80)).await;
    assert_eq!(state(&h, "lawn_mower.garden"), "mowing");
    assert_eq!(crate::moves::load(&h).len(), 1);
}

#[tokio::test]
async fn watering_keeps_the_grass_wet_for_the_drying_time() {
    let (h, sm, _d) = rig(vec![0.0; 12]).await;
    virtual_entity(&h, "valve.lawn", "open", json!({}));
    let m = sm.mowers()[0].clone();
    let now = Utc::now();
    assert_eq!(sm.wet_until(&m, now), now + Duration::hours(2), "open now");
    set(&h, "valve.lawn", "closed");
    assert!(sm.wet_until(&m, now) < now, "history is not recorded in this test hub, closed = dry");
}

#[tokio::test]
async fn settings_are_checked() {
    let (h, _sm, _d) = rig(vec![0.0; 12]).await;
    virtual_entity(&h, "switch.x", "off", json!({}));
    assert!(call(&h, DOMAIN, "set", json!({"entity_id": "switch.x"})).await.is_err());
    assert!(call(&h, DOMAIN, "set", json!({"entity_id": "lawn_mower.garden", "days": [0]})).await.is_err());
    assert!(call(&h, DOMAIN, "set", json!({"entity_id": "lawn_mower.garden", "start": "17:00", "until": "18:00"})).await.is_err(), "shorter than 3 h");
    call(&h, DOMAIN, "set", json!({"entity_id": "lawn_mower.garden", "days": [5, 1, 3, 3]})).await.unwrap();
    let v = call(&h, DOMAIN, "get", json!({})).await.unwrap().response;
    assert_eq!(v["mowers"][0]["mower"]["days"], json!([1, 3, 5]));
    call(&h, DOMAIN, "remove", json!({"entity_id": "lawn_mower.garden"})).await.unwrap();
    assert!(call(&h, DOMAIN, "remove", json!({"entity_id": "lawn_mower.garden"})).await.is_err());
}
