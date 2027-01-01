use super::*;
use crate::automation::model::Automation;
use crate::core::storage::Storage;

/// A hub with a controllable light (+ a lock) and the brief listening.
async fn setup() -> (Arc<Hub>, Arc<Engine>, Arc<Brief>, tempfile::TempDir) {
    let (st, dir) = Storage::temp();
    let hub = Hub::new(st, dir.path().to_path_buf()).unwrap();
    let mut a = crate::core::Attributes::new();
    a.insert("friendly_name".into(), json!("Hall light"));
    hub.states.set("light.hall", "off", a, false, Context::new());
    for (service, new_state) in [("turn_on", "on"), ("turn_off", "off")] {
        hub.register_service(
            "light",
            service,
            service,
            "test",
            json!({}),
            Arc::new(move |hub, call| {
                Box::pin(async move {
                    for e in &call.entity_ids {
                        let attrs = hub.states.get(e).map(|s| s.attributes).unwrap_or_default();
                        hub.states.set(e, new_state, attrs, false, call.context.clone());
                    }
                    Ok(Value::Null)
                })
            }),
        );
    }
    let engine = Engine::new(hub.clone());
    engine.start().await.unwrap();
    engine
        .save(
            serde_json::from_value::<Automation>(json!({
                "id": "hall_motion",
                "alias": "Hall motion light",
                "description": "Someone walked into the hall",
                "triggers": [{ "platform": "event", "event_type": "test_never" }],
                "actions": [{ "service": "light.turn_on", "target": { "entity_id": "light.hall" } }],
            }))
            .unwrap(),
        )
        .unwrap();
    let brief = Brief::start(hub.clone(), engine.clone());
    (hub, engine, brief, dir)
}

async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
}

async fn run(engine: &Engine, source: &str) {
    engine.trigger("hall_motion", json!({ "platform": "state", "description": source }), Context::new(), false);
    settle().await;
}

#[tokio::test]
async fn a_run_is_listed_with_why_and_can_be_undone() {
    let (hub, engine, brief, _d) = setup().await;
    let v = brief.view(Some("u1")).await;
    assert_eq!(v["total"], 0);
    assert!(v["headline"].as_str().unwrap().starts_with("Nothing to report"));
    assert_eq!(v["i18n"]["headline"], "brief.headline.empty");

    run(&engine, "state of binary_sensor.hall_motion").await;
    assert_eq!(hub.states.get("light.hall").unwrap().state, "on");
    let v = brief.view(Some("u1")).await;
    assert_eq!(v["total"], 1, "{v}");
    assert_eq!(v["new"], 1);
    let item = &v["items"][0];
    assert_eq!(item["name"], "Hall motion light");
    assert_eq!(item["text"], "Turned on Hall light");
    assert_eq!(item["why"], "Someone walked into the hall");
    assert_eq!(item["can_undo"], true);
    assert_eq!(v["headline"], "Alfred did 1 thing for you since yesterday.");
    assert_eq!(v["i18n"], json!({ "headline": "brief.headline.did", "params": { "n": 1, "asked": 0 } }));
    assert_eq!(item["i18n"]["text"], "brief.change.turned_on");
    assert_eq!(item["i18n"]["params"]["name"], "Hall light");
    assert!(item["i18n"].get("why").is_none(), "the automation's own description stays as written: {item}");

    // seen: still listed, no longer new
    brief.seen("u1").unwrap();
    assert_eq!(brief.view(Some("u1")).await["new"], 0);
    assert_eq!(brief.view(Some("u2")).await["new"], 1, "per user");

    // undo puts the light back
    let id = item["id"].as_str().unwrap().to_owned();
    brief.undo(&id, Context::user("u1")).await.unwrap();
    settle().await;
    assert_eq!(hub.states.get("light.hall").unwrap().state, "off");
    let v = brief.view(Some("u1")).await;
    assert_eq!(v["items"][0]["can_undo"], false);
    assert!(v["items"][0]["reverted"].is_null(), "our own undo isn't also a revert");
    assert!(brief.undo(&id, Context::user("u1")).await.is_err(), "only once");

    // the log survives a restart
    let again = Brief::start(hub.clone(), engine.clone());
    assert_eq!(again.view(Some("u1")).await["total"], 1);
}

#[tokio::test]
async fn runs_that_change_nothing_or_run_by_hand_are_left_out() {
    let (hub, engine, brief, _d) = setup().await;
    engine.trigger("hall_motion", json!({ "platform": null, "description": "manual" }), Context::user("u1"), true);
    settle().await;
    assert_eq!(hub.states.get("light.hall").unwrap().state, "on");
    assert_eq!(brief.view(None).await["total"], 0, "run by hand = the user did it");

    run(&engine, "sunset").await;
    assert_eq!(brief.view(None).await["total"], 0, "light already on: nothing changed");
}

#[tokio::test]
async fn overriding_twice_asks_about_the_automation() {
    let (hub, engine, brief, _d) = setup().await;
    // 1: undone in the brief
    run(&engine, "sunset").await;
    let id = brief.view(None).await["items"][0]["id"].as_str().unwrap().to_owned();
    brief.undo(&id, Context::user("u1")).await.unwrap();
    settle().await;
    assert_eq!(brief.view(None).await["attention"].as_array().unwrap().len(), 0, "once is fine");

    // 2: switched back off by hand right after
    run(&engine, "sunset").await;
    hub.call_service("light", "turn_off", Target::entities(["light.hall"]), Map::new(), Context::user("u1")).await.unwrap();
    settle().await;
    let v = brief.view(None).await;
    assert!(v["items"][0]["reverted"].is_string(), "{v}");
    let att = v["attention"].as_array().unwrap();
    assert_eq!(att.len(), 1, "{v}");
    assert_eq!(att[0]["automation"], "automation.hall_motion");
    assert!(att[0]["text"].as_str().unwrap().contains("twice"));

    // keep: no more asking; pause: turns it off
    brief.keep("automation.hall_motion").unwrap();
    assert_eq!(brief.view(None).await["attention"].as_array().unwrap().len(), 0);
    brief.pause("automation.hall_motion").unwrap();
    assert!(!engine.get("hall_motion").unwrap().enabled);
    assert!(brief.pause("automation.nope").is_err());
}

#[test]
fn plain_language() {
    let c = |domain: &str, from: &str, to: &str, label: &str| Change {
        entity_id: format!("{domain}.x"),
        name: "Living room".into(),
        before: json!({}),
        from: from.into(),
        to: to.into(),
        to_label: label.into(),
    };
    assert_eq!(change_text(&c("climate", "heat", "heat", "19°")), "Set Living room to 19°");
    assert_eq!(change_text(&c("cover", "open", "closed", "")), "Closed Living room");
    assert_eq!(change_text(&c("light", "on", "on", "")), "Adjusted Living room");
    assert_eq!(change_text(&c("switch", "off", "on", "")), "Turned on Living room");
    let e = |changes: Vec<Change>| Entry {
        id: "x".into(),
        at: Utc::now(),
        automation: "automation.a".into(),
        name: "A".into(),
        why: String::new(),
        why_i18n: None,
        learned: false,
        changes,
        undone: None,
        reverted: None,
        by: String::new(),
        user_id: None,
        request: None,
    };
    let mut lamp = c("light", "off", "on", "");
    lamp.name = "Floor lamp".into();
    let mut spots = c("light", "off", "on", "");
    spots.name = "Kitchen spots".into();
    let mut blind = c("cover", "open", "closed", "");
    blind.name = "Blinds".into();
    assert_eq!(entry_text(&e(vec![lamp.clone(), spots.clone()])), "Turned on Floor lamp and Kitchen spots");
    assert_eq!(entry_text(&e(vec![lamp, blind, spots])), "Turned on Floor lamp and Kitchen spots, closed Blinds");
    assert_eq!(entry_text(&e(vec![])), "A");
    let (st, _d) = Storage::temp();
    let hub = Hub::new(st, _d.path().to_path_buf()).unwrap();
    assert_eq!(why(&hub, "", "time 07:00:00"), "Scheduled for 07:00");
    assert_eq!(why(&hub, "", "state of binary_sensor.door"), "binary_sensor.door changed");
    assert_eq!(why(&hub, "Lights off when everyone left", "sunset"), "Lights off when everyone left");
    assert_eq!(why_msg(&hub, "", "sunset").json(), json!({ "key": "brief.why.sunset" }));
    assert_eq!(why_msg(&hub, "Mine", "sunset").json(), json!("Mine"), "a description is the user's words");
    // the grouped text as the UI gets it: "{first}, {rest}" with the second part lower-cased
    let mut lamp = c("light", "off", "on", "");
    lamp.name = "Floor lamp".into();
    let mut blind = c("cover", "open", "closed", "");
    blind.name = "Blinds".into();
    let j = entry_msg(&e(vec![lamp, blind])).json();
    assert_eq!(j["key"], "brief.entry.join");
    assert_eq!(j["params"]["first"], json!({ "key": "brief.change.turned_on", "params": { "name": "Floor lamp" } }));
    assert_eq!(j["params"]["rest"], json!({ "key": "brief.change.closed", "params": { "name": "Blinds" }, "lower": true }));
}

/// An assistant grant for user `u1` acting for one chat message.
fn chat(text: &str) -> crate::ai::tools::Grant {
    use crate::ai::tools::{Grant, Level, Source};
    Grant {
        user_id: Some("u1".into()),
        user_name: None,
        level: Level::Control,
        allow_sensitive: false,
        entities: vec![],
        areas: vec![],
        source: Source::Assistant,
        principal: "assistant:u1".into(),
        call_ctx: Some(Context::user("u1")),
        request: Some(text.into()),
        who: None,
        step_up_ok: false,
    }
}

async fn tool(t: &Arc<crate::ai::tools::Toolbox>, g: &crate::ai::tools::Grant, service: &str, entity: &str) {
    let args = json!({ "domain": "light", "service": service, "entity_id": entity });
    let out = t.call(g, "call_service", args, Default::default()).await;
    assert!(out.into_result().is_ok());
}

#[tokio::test]
async fn what_the_assistant_did_is_one_entry_per_message_with_undo() {
    let (hub, engine, brief, _d) = setup().await;
    let mut a = crate::core::Attributes::new();
    a.insert("friendly_name".into(), json!("Porch light"));
    hub.states.set("light.porch", "off", a, false, Context::new());
    hub.storage.set("auth/users/u1", &json!({ "name": "Dana" })).unwrap();
    let t = crate::ai::tools::Toolbox::new(hub.clone(), engine.clone());

    // two tool calls for one message → one entry; the words never go on the bus
    let mut bus = hub.bus.subscribe();
    let g = chat("turn on the hall and porch lights");
    tool(&t, &g, "turn_on", "light.hall").await;
    tool(&t, &g, "turn_on", "light.porch").await;
    settle().await;
    while let Ok(ev) = bus.try_recv() {
        assert!(!serde_json::to_string(&*ev).unwrap().contains("porch lights"), "{ev:?}");
    }
    let v = brief.view(Some("u1")).await;
    assert_eq!(v["total"], 1, "{v}");
    let item = &v["items"][0];
    assert_eq!(item["by"], "assistant");
    assert_eq!(item["text"], "Turned on Hall light and Porch light");
    assert_eq!(item["why"], "You asked: \u{201c}turn on the hall and porch lights\u{201d}");
    assert_eq!(item["i18n"]["why"], "brief.why.you_asked_said");
    assert_eq!(item["i18n"]["params"]["request"], "turn on the hall and porch lights");
    assert_eq!(item["i18n"]["params"]["name"], json!({ "key": "brief.list.two", "params": { "a": "Hall light", "b": "Porch light" } }));
    assert_eq!(item["mine"], true);
    assert_eq!(v["headline"], "Alfred did 1 thing you asked for since yesterday.");

    // someone else sees who asked, not the words
    let other = brief.view(Some("u2")).await;
    assert_eq!(other["items"][0]["why"], "Dana asked Alfred");
    assert_eq!(other["items"][0]["i18n"]["why"], "brief.why.user_asked");
    assert_eq!(other["items"][0]["i18n"]["params"]["user"], "Dana");
    assert_eq!(other["items"][0]["mine"], false);

    // undo puts both back, and is not itself listed
    let id = item["id"].as_str().unwrap().to_owned();
    brief.undo(&id, Context::user("u1")).await.unwrap();
    settle().await;
    assert_eq!(hub.states.get("light.hall").unwrap().state, "off");
    assert_eq!(hub.states.get("light.porch").unwrap().state, "off");
    let v = brief.view(Some("u1")).await;
    assert_eq!(v["total"], 1);
    assert!(v["items"][0]["undone"].is_string());
    assert!(v["attention"].as_array().unwrap().is_empty(), "agent entries never ask about an automation");
}

#[tokio::test]
async fn reading_or_brief_tools_are_not_listed() {
    let (hub, engine, brief, _d) = setup().await;
    let t = crate::ai::tools::Toolbox::new(hub.clone(), engine.clone());
    let g = chat("what is on?");
    assert!(t.call(&g, "get_state", json!({ "entity_id": "light.hall" }), Default::default()).await.into_result().is_ok());
    settle().await;
    assert_eq!(brief.view(Some("u1")).await["total"], 0);
}

#[tokio::test]
async fn asking_the_assistant_to_undo_an_automation_counts_as_overriding_it() {
    let (hub, engine, brief, _d) = setup().await;
    let t = crate::ai::tools::Toolbox::new(hub.clone(), engine.clone());
    for _ in 0..2 {
        run(&engine, "state of binary_sensor.hall_motion").await;
        tool(&t, &chat("hall light off"), "turn_off", "light.hall").await;
        settle().await;
    }
    let v = brief.view(Some("u1")).await;
    assert_eq!(v["total"], 4, "{v}");
    assert_eq!(v["headline"], "Alfred did 4 things since yesterday, 2 on request.");
    let runs: Vec<&Value> = v["items"].as_array().unwrap().iter().filter(|i| i["by"] == "automation").collect();
    assert!(runs.iter().all(|i| i["reverted"].is_string()), "{v}");
    assert_eq!(v["attention"][0]["automation"], "automation.hall_motion");
    assert_eq!(v["attention"][0]["i18n"]["text"], "brief.attention");
    assert_eq!(v["attention"][0]["i18n"]["params"]["n"], v["attention"][0]["overrides"]);
}

#[test]
fn the_evening_summary_is_due_once_a_day_and_not_hours_late() {
    use chrono::NaiveDate;
    let day = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let at = |h, m| day.and_hms_opt(h, m, 0).unwrap();
    let mut e = Evening::default();
    assert!(!e.due(at(19, 59)));
    assert!(e.due(at(20, 0)));
    assert!(e.due(at(22, 30)));
    assert!(!e.due(at(23, 30)), "hub was off: skip, don't wake anyone");
    e.last_sent = Some(day);
    assert!(!e.due(at(20, 5)), "once a day");
    e.last_sent = None;
    e.enabled = false;
    assert!(!e.due(at(20, 5)));
}

#[tokio::test]
async fn the_evening_summary_says_what_happened_and_goes_to_the_chosen_service() {
    let (hub, engine, brief, _d) = setup().await;
    let got: Arc<Mutex<Vec<Map<String, Value>>>> = Arc::default();
    let g = got.clone();
    hub.register_service(
        "notify",
        "phone",
        "Phone",
        "test",
        json!({}),
        Arc::new(move |_hub, call| {
            let g = g.clone();
            Box::pin(async move {
                g.lock().push(call.data.clone());
                Ok(Value::Null)
            })
        }),
    );
    // nothing happened: nothing is sent
    assert!(brief.digest().is_none());
    brief.set_evening(None, Some("21:30"), Some("notify.phone")).unwrap();
    assert_eq!(brief.send_evening().await.unwrap()["sent"], false);
    assert!(got.lock().is_empty());

    run(&engine, "state of binary_sensor.hall_motion").await;
    let v = brief.send_evening().await.unwrap();
    assert_eq!(v["sent"], true, "{v}");
    let sent = got.lock()[0].clone();
    assert_eq!(sent["title"], "Today at home");
    assert_eq!(sent["message"], "Alfred did 1 thing for you today.");

    // settings are checked
    assert!(brief.set_evening(None, Some("8pm"), None).is_err());
    assert!(brief.set_evening(None, None, Some("notify.nope")).is_err());
    assert!(brief.set_evening(None, None, Some("light.turn_on")).is_err());
    let e = brief.evening();
    assert_eq!((e.at.as_str(), e.service.as_str(), e.enabled), ("21:30", "notify.phone", true));
    let view = brief.view(None).await;
    assert_eq!(view["evening"]["preview"]["message"], "Alfred did 1 thing for you today.");
}

#[tokio::test]
async fn smart_moves_from_any_feature_show_with_the_best_one_in_words() {
    use crate::moves::{Amount, Move};
    let (hub, _engine, brief, _d) = setup().await;
    let now = Utc::now();
    let mv = |domain: &str, subject: &str, saved: Vec<Amount>| Move {
        domain: domain.into(),
        subject: subject.into(),
        from: now - Duration::minutes(1),
        to: now + Duration::hours(2),
        text: "why".into(),
        saved,
        i18n: None,
    };
    crate::moves::record_all(
        &hub,
        &[
            mv("heating", "Floor 1 underfloor", vec![Amount::money(0.4, "€")]),
            mv("ev", "Garage", vec![Amount::money(1.8, "€")]),
            mv("irrigation", "Lawn", vec![Amount::new(120.0, "L")]),
        ],
        now,
    )
    .unwrap();
    let v = brief.view(None).await;
    assert_eq!(v["headline"], "Alfred timed 3 things for a better price.");
    assert_eq!(v["moves"]["moves"].as_array().unwrap().len(), 3);
    assert_eq!(v["moves"]["saved"], json!([{"value": 2.2, "unit": "€", "money": true}, {"value": 120.0, "unit": "L", "money": false}]));
    let best = v["moves"]["best"].as_str().unwrap();
    assert!(best.starts_with("Garage charged the car ") && best.ends_with("in the cheapest hours, ≈1.80 € saved"), "{best}");
    let (_, message) = brief.digest().unwrap();
    assert_eq!(message, format!("Best move: {best}."));
}

#[tokio::test]
async fn evening_names_the_ai_cost_but_is_not_sent_for_it() {
    let (hub, _engine, brief, _d) = setup().await;
    let used = crate::ai::usage::Tokens { model: "claude-opus-5-5".into(), input: 30_000, ..Default::default() };
    crate::ai::usage::Meter::new(hub.clone()).record("Anthropic", "anthropic", true, &[used]);
    assert!(brief.digest().is_none(), "the cost alone is no news");
    let saved = vec![crate::moves::Amount::money(1.8, "€")];
    let (from, to) = (Utc::now() - Duration::minutes(1), Utc::now() + Duration::hours(2));
    let m = crate::moves::Move { domain: "ev".into(), subject: "Garage".into(), from, to, text: "why".into(), saved, i18n: None };
    crate::moves::record_all(&hub, &[m], Utc::now()).unwrap();
    let (_, message) = brief.digest().unwrap();
    assert!(message.contains("AI cost about $0.12 today, $0.12 this month."), "{message}");
}
