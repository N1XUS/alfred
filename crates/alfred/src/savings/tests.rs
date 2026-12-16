use super::*;
use crate::integrations::helpers_ext::testutil::{call, hub};
use crate::integrations::prices::Slot;
use chrono::TimeZone;

fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn heat_day(d: &str, cost: f64, baseline: f64) -> Day {
    let mut zones = BTreeMap::new();
    zones.insert("living".to_owned(), ZoneDay { name: "Living room".into(), kwh: 10.0, cost, target: 21.0, n: 100, outdoor: 1.0, n_out: 100 });
    Day { date: d.into(), heating: Some(HeatDay { kwh: 10.0, cost, baseline, unit: "€".into(), zones }), moves: BTreeMap::new() }
}

fn mv(domain: &str, saved: Vec<Amount>) -> Move {
    let t = Utc.with_ymd_and_hms(2026, 1, 5, 2, 0, 0).unwrap();
    Move { domain: domain.into(), subject: "x".into(), from: t, to: t + Duration::hours(1), text: String::new(), saved, i18n: None }
}

#[test]
fn the_report_adds_heating_against_a_plain_thermostat_to_every_other_features_moves() {
    let mut d = heat_day("2026-01-05", 2.0, 3.0);
    // Heating moves are already inside the heating saving: counted, not added.
    fold_moves(
        &mut d,
        &[
            mv("heating", vec![Amount::money(0.4, "€")]),
            mv("ev", vec![Amount::money(0.5, "€")]),
            mv("irrigation", vec![Amount::new(900.0, "L"), Amount::money(1.8, "€")]),
        ],
    );
    let older = heat_day("2025-12-20", 5.0, 9.0); // outside the week
    let days = vec![older, d];
    let r = report(&days, date("2026-01-06"), 7, "week");
    assert_eq!(r["money"], json!(3.3));
    assert_eq!(r["unit"], "€");
    assert_eq!(r["days_tracked"], 1);
    assert_eq!(r["days"].as_array().unwrap().len(), 7);
    assert_eq!(r["days"][5], json!({"date": "2026-01-05", "money": 3.3, "has_data": true, "heating_cost": 2.0, "heating_baseline": 3.0}));
    assert_eq!(r["days"][6]["has_data"], false);
    let doms: Vec<&str> = r["by_domain"].as_array().unwrap().iter().map(|x| x["domain"].as_str().unwrap()).collect();
    assert_eq!(doms, ["irrigation", "heating", "ev"]);
    assert_eq!(r["by_domain"][1]["count"], 1);
    assert_eq!(r["by_domain"][1]["baseline"], 3.0);
    assert_eq!(r["by_domain"][1]["text"], "Cost €2.00 instead of €3.00 for a plain thermostat");
    assert_eq!(r["text"], "Saved €3.30, 900 L this week: heating €1.00, car charging €0.50, watering 900 L, €1.80.");
    assert_eq!(r["tracked_since"], "2025-12-20");

    let empty = report(&[], date("2026-01-06"), 30, "month");
    assert_eq!(empty["money"], 0.0);
    assert!(empty["text"].as_str().unwrap().starts_with("No savings tracked yet"));
}

#[test]
fn heating_is_folded_only_for_the_same_day_with_running_means() {
    let st = |date: &str, target: f64, outdoor: f64| {
        json!({"configured": true, "outdoor": outdoor, "price": {"unit": "€/kWh"},
            "today": {"date": date, "kwh": 4.0, "cost": 1.2, "baseline_cost": 1.5},
            "zones": [{"id": "living", "name": "Living room", "target": target, "today_kwh": 4.0, "today_cost": 1.2}]})
    };
    let mut d = Day { date: "2026-01-05".into(), ..Default::default() };
    fold_heating(&mut d, &st("2026-01-04", 21.0, 0.0)); // heating has not rolled over yet
    assert!(d.heating.is_none());
    fold_heating(&mut d, &st("2026-01-05", 20.0, 2.0));
    fold_heating(&mut d, &st("2026-01-05", 22.0, 4.0));
    let h = d.heating.as_ref().unwrap();
    assert_eq!((h.cost, h.baseline, h.unit.as_str()), (1.2, 1.5, "€"));
    let z = &h.zones["living"];
    assert_eq!((z.target, z.outdoor, z.n, z.n_out), (21.0, 3.0, 2, 2));
    assert!((h.saved() - 0.3).abs() < 1e-9);

    let mut days = vec![];
    upsert(&mut days, d.clone());
    upsert(&mut days, Day { date: "2026-01-03".into(), ..Default::default() });
    upsert(&mut days, d);
    assert_eq!(days.iter().map(|d| d.date.as_str()).collect::<Vec<_>>(), ["2026-01-03", "2026-01-05"]);
}

#[test]
fn a_room_one_degree_cooler_is_estimated_from_finished_days_only() {
    let today = date("2026-01-10");
    // 2 finished days are not enough.
    let few = vec![heat_day("2026-01-08", 2.0, 2.5), heat_day("2026-01-09", 2.0, 2.5), heat_day("2026-01-10", 2.0, 2.5)];
    assert!(setpoint_tips(&few, today).is_empty());
    let days: Vec<Day> = (4..=10).map(|d| heat_day(&format!("2026-01-{d:02}"), 2.0, 2.5)).collect();
    let t = setpoint_tips(&days, today);
    assert_eq!(t.len(), 1);
    // 2 €/day × 30 / (21 − 1)
    assert_eq!(t[0].monthly, Some(3.0));
    assert_eq!(t[0].id, "setpoint:living");
    assert_eq!(t[0].title, "Living room 1° cooler");
    assert_eq!(t[0].action["ask"], "Lower the target in Living room by 1°");
    assert!(t[0].why.contains("about 1/20"), "{}", t[0].why);
    // Mild weather (target close to outside) gives no tip rather than a wild one.
    let mut mild = days.clone();
    for d in &mut mild {
        d.heating.as_mut().unwrap().zones.get_mut("living").unwrap().outdoor = 19.0;
    }
    assert!(setpoint_tips(&mild, today).is_empty());
}

#[test]
fn smart_charging_tip_prices_the_cheapest_hours_against_the_daily_average() {
    let now = Utc.with_ymd_and_hms(2026, 1, 5, 18, 0, 0).unwrap();
    let slots: Vec<Slot> = (0..24)
        .map(|h| Slot { start: now + Duration::hours(h), end: now + Duration::hours(h + 1), value: if (7..10).contains(&h) { 0.10 } else { 0.30 } })
        .collect();
    let t = ev_tip("switch.garage_charging", "Garage", &slots, "€", now).unwrap();
    // average 0.275, window 0.10 → 0.175 × 11 kW × 3 h × 20
    assert_eq!(t.monthly, Some(115.5));
    assert_eq!(
        t.action,
        json!({"label": "Charge smartly", "service": "smart_charge.set", "data": {"switch": "switch.garage_charging"}, "i18n": {"label": "energy.tip.ev.action"}})
    );
    // English unchanged; the UI gets the message keys + params.
    assert_eq!(t.title, "Charge the car on Garage in the cheapest hours");
    assert_eq!(t.why, "The cheapest 3 hours of the next day cost 0.10 €/kWh against 0.27 on average. Estimate: about 20 charges a month of 3 h at 11 kW.");
    assert_eq!(t.i18n["title"], "energy.tip.ev.title");
    assert_eq!(t.i18n["why"], "energy.tip.ev.why");
    assert_eq!(t.i18n["params"]["name"], "Garage");
    assert_eq!(t.i18n["params"]["cheap"], json!(0.1));
    assert_eq!(t.i18n["params"]["hours"], json!(3.0));
    let flat: Vec<Slot> = slots.iter().map(|s| Slot { value: 0.3, ..s.clone() }).collect();
    assert!(ev_tip("switch.garage_charging", "Garage", &flat, "€", now).is_none());
}

#[tokio::test]
async fn the_report_service_lists_tips_and_hides_dismissed_ones() {
    let (h, _d) = hub();
    let now = Utc::now();
    let today = now.with_timezone(&h.core_config().tz()).date_naive();
    let days: Vec<Day> = (1..=6).rev().map(|k| heat_day(&(today - Duration::days(k)).to_string(), 2.0, 2.5)).collect();
    h.storage.set(K_DAYS, &days).unwrap();
    register_services(&h);
    let r = call(&h, DOMAIN, "report", json!({"period": "month"})).await.unwrap().response;
    assert_eq!(r["money"], 3.0);
    assert_eq!(r["tips"][0]["id"], "setpoint:living");
    assert_eq!(r["tips_monthly"], 3.0);
    assert!(call(&h, DOMAIN, "report", json!({"period": "decade"})).await.is_err());
    call(&h, DOMAIN, "dismiss_tip", json!({"id": "setpoint:living"})).await.unwrap();
    let r = call(&h, DOMAIN, "report", json!({})).await.unwrap().response;
    assert_eq!(r["period"], "week");
    assert_eq!(r["tips"], json!([]));
}

#[test]
fn ai_answers_keep_only_well_formed_tips() {
    let ok = json!({"tips": [
        {"title": "Dehumidifier off at night", "why": "It draws 300 W from 23:00 to 07:00: 2.4 kWh × 0.35 × 30 ≈ €25.", "monthly": 25.2, "ask": "Turn the dehumidifier off from 23:00 to 07:00"},
        {"title": "", "why": "x", "monthly": 1, "ask": "y"},
        {"title": "No estimate", "why": "Because.", "monthly": null, "ask": "Do it"},
        {"title": "Bad money", "why": "Because.", "monthly": -3, "ask": "Do it"},
        {"title": "Missing ask", "why": "Because.", "monthly": 2}
    ]});
    let t = analyze::parse(&ok).unwrap();
    assert_eq!(t.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Dehumidifier off at night", "No estimate"]);
    assert_eq!(t[0].monthly, Some(25.2));
    assert_eq!(t[1].monthly, None);
    assert!(analyze::parse(&json!({"tips": []})).unwrap().is_empty());
    assert!(analyze::parse(&json!({"tips": [{"title": "x"}]})).is_err());
    assert!(analyze::parse(&json!({"advice": "turn things off"})).is_err());
}

#[tokio::test]
async fn ai_tips_come_from_a_data_summary_and_join_the_report() {
    let (h, _d) = hub();
    let now = Utc::now();
    let today = now.with_timezone(&h.core_config().tz()).date_naive();
    let days: Vec<Day> = (1..=6).rev().map(|k| heat_day(&(today - Duration::days(k)).to_string(), 2.0, 2.5)).collect();
    h.storage.set(K_DAYS, &days).unwrap();
    crate::integrations::helpers_ext::testutil::virtual_entity(
        &h,
        "sensor.dehumidifier_power",
        "310",
        json!({"friendly_name": "Dehumidifier power", "unit_of_measurement": "W"}),
    );
    register_services(&h);
    // A weather entity with only an hourly forecast: -2° at night, 6° by day, 1 mm of rain an hour on day 2.
    crate::integrations::helpers_ext::testutil::virtual_entity(&h, "weather.home", "cloudy", json!({"friendly_name": "Home"}));
    let start =
        h.now_local().date_naive().and_hms_opt(0, 0, 0).unwrap().and_local_timezone(h.core_config().tz()).unwrap().with_timezone(&Utc) + Duration::days(1);
    h.register_service(
        "weather",
        "get_forecasts",
        "Forecast",
        "test",
        json!({}),
        Arc::new(move |_hub, call| {
            Box::pin(async move {
                let hourly = call.data.get("type").and_then(Value::as_str) == Some("hourly");
                let list: Vec<Value> = if hourly {
                    (0..48).map(|k| json!({"datetime": (start + Duration::hours(k)).to_rfc3339(), "temperature": if k % 24 < 8 { -2.0 } else { 6.0 }, "precipitation": if k >= 24 { 1.0 } else { 0.0 }, "condition": "cloudy"})).collect()
                } else {
                    vec![]
                };
                Ok(json!({ call.entity_ids[0].clone(): {"forecast": list} }))
            })
        }),
    );

    analyze::clear_analyst();
    let err = call(&h, DOMAIN, "analyze", json!({})).await.unwrap_err();
    assert!(format!("{err:#}").contains("AI is not set up"), "{err:#}");

    let seen = Arc::new(parking_lot::Mutex::new(String::new()));
    let s2 = seen.clone();
    analyze::set_analyst(Arc::new(move |system: String, prompt: String| {
        *s2.lock() = format!("{system}\n{prompt}");
        Box::pin(async move {
            Ok(json!({"tips": [{"title": "Dehumidifier off at night", "why": "310 W all night.", "monthly": 20, "ask": "Turn the dehumidifier off at night"}]}))
        })
    }));
    let r = call(&h, DOMAIN, "analyze", json!({})).await.unwrap().response;
    assert_eq!(r["tips"][0]["title"], "Dehumidifier off at night");
    let sent = seen.lock().clone();
    // The summary carries the data the tips must rest on, and the rule tips so they are not repeated.
    assert!(sent.contains("\"room\":\"Living room\"") && sent.contains("\"cost_per_day\":2.0"), "{sent}");
    assert!(sent.contains("\"name\":\"Dehumidifier power\",\"watts\":310.0"), "{sent}");
    assert!(sent.contains("\"existing_tips\":[\"Living room 1° cooler\"]"), "{sent}");
    let day1 = (today + Duration::days(1)).to_string();
    assert!(sent.contains(&format!("{{\"condition\":\"cloudy\",\"date\":\"{day1}\",\"high_c\":6.0,\"low_c\":-2.0,\"rain_mm\":0.0")), "{sent}");
    assert!(sent.contains("\"rain_mm\":24.0"), "{sent}");
    assert!(sent.contains("Use `forecast`"), "{sent}");

    let rep = call(&h, DOMAIN, "report", json!({})).await.unwrap().response;
    let tips: Vec<&str> = rep["tips"].as_array().unwrap().iter().map(|t| t["kind"].as_str().unwrap()).collect();
    assert_eq!(tips, ["ai", "heating"]);
    assert_eq!(
        rep["tips"][0]["action"],
        json!({"label": "Ask Alfred", "ask": "Turn the dehumidifier off at night", "i18n": {"label": "energy.tip.ask_alfred"}})
    );
    // AI texts stay as written; the built-in tip carries its message keys.
    assert!(rep["tips"][0].get("i18n").is_none());
    assert_eq!(rep["tips"][1]["i18n"]["title"], "energy.tip.setpoint.title");
    assert_eq!(rep["tips"][1]["action"]["i18n"]["ask"], "energy.tip.setpoint.ask");
    assert!(rep["ai"]["at"].is_string());
    let id = rep["tips"][0]["id"].as_str().unwrap().to_owned();
    call(&h, DOMAIN, "dismiss_tip", json!({"id": id})).await.unwrap();
    let rep = call(&h, DOMAIN, "report", json!({})).await.unwrap().response;
    assert_eq!(rep["tips"].as_array().unwrap().len(), 1);
    analyze::clear_analyst();
}
