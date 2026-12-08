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
    let e = |changes: Vec<Change>| Entry { id: "x".into(), at: Utc::now(), automation: "automation.a".into(), name: "A".into(), why: String::new(), learned: false, changes, undone: None, reverted: None };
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
}
