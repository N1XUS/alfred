use super::*;
use crate::integrations::helpers_ext::testutil::{call, hub, set, state, virtual_entity};

/// 18:00 UTC on a winter day; prices: 0.30 until 23:00, 0.10 from 01:00 to 04:00, 0.20 after.
fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 18, 0, 0).unwrap()
}

fn price_attrs() -> Value {
    let slots: Vec<Value> = (0..20)
        .map(|h| {
            let s = t0() + Duration::hours(h);
            let v = match h {
                0..=4 => 0.30,
                7..=9 => 0.10,
                _ => 0.20,
            };
            json!({"start": s.to_rfc3339(), "end": (s + Duration::hours(1)).to_rfc3339(), "value": v})
        })
        .collect();
    json!({"raw_today": slots, "currency": "€", "unit_of_measurement": "€/kWh"})
}

async fn rig() -> (Arc<Hub>, Arc<SmartCharge>, tempfile::TempDir) {
    let (h, d) = hub();
    virtual_entity(&h, "switch.garage_charging", "on", json!({"friendly_name": "Garage Charging"}));
    virtual_entity(&h, "sensor.garage_status", "idle", json!({"friendly_name": "Garage Status"}));
    virtual_entity(&h, "sensor.power_price", "0.30", price_attrs());
    let sc = SmartCharge::start(h.clone());
    call(&h, DOMAIN, "set", json!({"switch": "switch.garage_charging", "ready_by": "07:00", "hours": 3, "power_kw": 10, "price_entity": "sensor.power_price"}))
        .await
        .unwrap();
    (h, sc, d)
}

#[test]
fn holds_only_for_a_real_saving_that_still_finishes_in_time() {
    let (h, _d) = hub();
    virtual_entity(&h, "sensor.p", "0.3", price_attrs());
    let slots = sensor_slots(&h.states.get("sensor.p").unwrap());
    let ready = t0() + Duration::hours(13); // 07:00
    let s = plan(&slots, t0(), ready, 3.0, "€").unwrap();
    assert_eq!((s.start, s.end), (t0() + Duration::hours(7), t0() + Duration::hours(10)));
    assert_eq!((s.now_avg, s.window_avg), (0.30, 0.10));
    // Not enough time before ready-by, or nothing cheaper ahead: charge now.
    assert!(plan(&slots, t0(), t0() + Duration::hours(2), 3.0, "€").is_none());
    assert!(plan(&slots, t0() + Duration::hours(8), t0() + Duration::hours(11), 3.0, "€").is_none());
    let m = session_move(&Charger { name: "Garage".into(), hours: 3.0, power_kw: 10.0, ..Default::default() }, &s, chrono_tz::UTC);
    assert_eq!((m.domain.as_str(), m.saved_in("€")), ("ev", 6.0), "30 kWh × 0.20 €/kWh");
    assert!(m.text.contains("01:00–04:00 at 0.10 €/kWh instead of 0.30 €/kWh"), "{}", m.text);
    let i18n = m.i18n.as_ref().unwrap();
    assert_eq!(i18n["key"], "moves.ev.held");
    assert_eq!((i18n["params"]["price"].as_f64(), i18n["params"]["now_price"].as_f64()), (Some(0.1), Some(0.3)));
    assert!(i18n["params"]["from"].as_str().unwrap().contains("T01:00"), "{i18n}");
}

#[tokio::test]
async fn a_plug_in_is_held_then_charged_in_the_cheapest_hours_and_logged() {
    let (h, sc, _d) = rig().await;
    sc.tick(t0()).await;
    assert_eq!(state(&h, "switch.garage_charging"), "on", "nothing plugged in");
    set(&h, "sensor.garage_status", "charging");
    sc.tick(t0() + Duration::minutes(1)).await;
    assert_eq!(state(&h, "switch.garage_charging"), "off", "held for the cheap window");
    set(&h, "sensor.garage_status", "awaiting_start");
    sc.tick(t0() + Duration::hours(3)).await;
    assert_eq!(state(&h, "switch.garage_charging"), "off");
    assert!(crate::moves::load(&h).is_empty());
    sc.tick(t0() + Duration::hours(7)).await;
    assert_eq!(state(&h, "switch.garage_charging"), "on", "charging in the window");
    let moves = crate::moves::load(&h);
    assert_eq!(moves.len(), 1);
    assert_eq!((moves[0].subject.as_str(), moves[0].saved_in("€")), ("Garage", 6.0));
    // Unplugged after: session over, no second move.
    set(&h, "sensor.garage_status", "idle");
    sc.tick(t0() + Duration::hours(11)).await;
    assert!(sc.sessions.lock().is_empty());
    assert_eq!(crate::moves::load(&h).len(), 1);
}

#[tokio::test]
async fn unplugging_or_switching_on_by_hand_ends_the_hold_without_a_move() {
    let (h, sc, _d) = rig().await;
    sc.tick(t0()).await;
    set(&h, "sensor.garage_status", "waiting_for_car");
    sc.tick(t0() + Duration::minutes(1)).await;
    assert_eq!(state(&h, "switch.garage_charging"), "off");
    // Someone wants to charge now.
    call(&h, "switch", "turn_on", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
    sc.tick(t0() + Duration::minutes(10)).await;
    assert!(sc.sessions.lock().is_empty(), "their call wins");
    sc.tick(t0() + Duration::hours(7)).await;
    assert!(crate::moves::load(&h).is_empty());

    // Next plug-in, then unplugged while held: the switch goes back on.
    set(&h, "sensor.garage_status", "idle");
    sc.tick(t0() + Duration::hours(8)).await;
    let t1 = t0() + Duration::hours(24);
    set(&h, "sensor.garage_status", "charging");
    virtual_price_shift(&h, Duration::hours(24));
    sc.tick(t1).await;
    assert_eq!(state(&h, "switch.garage_charging"), "off");
    set(&h, "sensor.garage_status", "idle");
    sc.tick(t1 + Duration::minutes(30)).await;
    assert_eq!(state(&h, "switch.garage_charging"), "on");
    assert!(sc.sessions.lock().is_empty());
    assert!(crate::moves::load(&h).is_empty());
}

#[tokio::test]
async fn a_restart_with_the_car_plugged_in_does_not_start_a_hold() {
    let (h, sc, _d) = rig().await;
    set(&h, "sensor.garage_status", "charging");
    sc.tick(t0()).await;
    assert_eq!(state(&h, "switch.garage_charging"), "on");
    assert!(call(&h, DOMAIN, "set", json!({"switch": "switch.nope"})).await.is_err());
    assert!(call(&h, DOMAIN, "set", json!({"switch": "switch.garage_charging", "ready_by": "7am"})).await.is_err());
    let v = call(&h, DOMAIN, "get", json!({})).await.unwrap().response;
    assert_eq!(v["chargers"][0]["charger"]["name"], "Garage");
    call(&h, DOMAIN, "remove", json!({"switch": "switch.garage_charging"})).await.unwrap();
    assert!(sc.chargers().is_empty());
}

fn virtual_price_shift(h: &Arc<Hub>, by: Duration) {
    let mut a = price_attrs();
    for s in a["raw_today"].as_array_mut().unwrap() {
        for k in ["start", "end"] {
            let t = DateTime::parse_from_rfc3339(s[k].as_str().unwrap()).unwrap().with_timezone(&Utc) + by;
            s[k] = json!(t.to_rfc3339());
        }
    }
    let st = h.states.get("sensor.power_price").unwrap();
    h.states.set("sensor.power_price", &st.state, a.as_object().cloned().unwrap(), false, Context::new());
}
