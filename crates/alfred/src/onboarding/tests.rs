use super::*;
use crate::core::registry::Device;

use crate::testkit::hub;

fn pick(c: &str) -> Answer {
    Answer { choice: Some(c.into()), ..Default::default() }
}

fn rooms(list: &[&str], text: Option<&str>) -> Answer {
    Answer { choices: Some(list.iter().map(|s| s.to_string()).collect()), text: text.map(str::to_owned), ..Default::default() }
}

fn room_names(hub: &Hub, floor: usize) -> Vec<String> {
    house::load(hub).unwrap().floors[floor].rooms.iter().map(|r| r.name.clone()).collect()
}

#[tokio::test]
async fn interview_builds_the_house_live_and_places_devices() {
    let (h, _d) = hub();
    let ctx = Context::new();
    // A fresh hub (no plan) starts at floors.
    let v = get(&h, ctx.clone()).await;
    assert_eq!(v["active"], true);
    assert_eq!(v["step"], "floors");
    assert_eq!(v["kind"], "choice");
    assert_eq!(v["question"], "Let's sketch your home. How many floors does it have?");
    assert_eq!(v["i18n"]["question"], "interview.floors.question");
    assert_eq!(v["i18n"]["hint"], "interview.floors.hint");
    assert_eq!(v["choices"][0]["label"], "One (a flat or bungalow)");
    assert_eq!(v["choices"][0]["i18n"]["label"], "interview.floors.one");

    // A device that names its room, and one that doesn't.
    h.registry.upsert_device(Device { id: "dev_k".into(), name: "Kitchen ceiling".into(), ..Default::default() });
    h.registry.get_or_create_entity("test", Some("k1"), "light.kitchen_ceiling", Some("dev_k".into()), None);
    h.registry.get_or_create_entity("test", Some("k2"), "sensor.kitchen_ceiling_rssi", Some("dev_k".into()), None);
    h.registry.upsert_device(Device { id: "dev_x".into(), name: "Plug 7".into(), ..Default::default() });
    // the hub's own host monitor is never proposed for a room
    h.registry.upsert_device(Device { id: "host".into(), name: "Kitchen server".into(), platform: "system_monitor".into(), ..Default::default() });

    let v = answer(&h, pick("2"), ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "rooms:0");
    assert_eq!(v["question"], "Which rooms are on the ground floor?");
    assert_eq!(v["i18n"]["question"], "interview.rooms.question_floor");
    assert_eq!(v["i18n"]["params"]["floor"], "0");
    assert_eq!(v["i18n"]["placeholder"], "interview.rooms.placeholder");
    assert_eq!(v["placeholder"], "Other rooms…");
    assert!(v["choices"].as_array().unwrap().iter().any(|c| c["id"] == "Kitchen" && c["selected"] == true));
    assert!(house::load(&h).is_none(), "no rooms yet = no plan");

    // Ground floor: the house appears after the first rooms answer.
    let v = answer(&h, rooms(&["Living room", "Kitchen", "Hall"], Some("a wc and 2 offices")), ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "rooms:1");
    assert_eq!(room_names(&h, 0), ["Living room", "Kitchen", "Hall", "WC", "Office 1", "Office 2"]);
    assert!(h.registry.area_by_name("Kitchen").is_some(), "rooms become areas");

    let v = answer(&h, rooms(&["Bedroom", "Bedroom 2", "Bathroom"], None), ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "heating");
    assert_eq!(house::load(&h).unwrap().floors.len(), 2);

    // Back to the ground floor: the previous answer is shown, and changing it rebuilds the plan and drops the
    // area of the room that went away.
    let v = back(&h, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "rooms:1");
    let v = back(&h, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "rooms:0");
    assert!(v["choices"].as_array().unwrap().iter().any(|c| c["id"] == "Office 2" && c["selected"] == true));
    answer(&h, rooms(&["Living room", "Kitchen", "Hall", "Office 1"], None), ctx.clone()).await.unwrap();
    assert!(h.registry.area_by_name("Office 2").is_none(), "interview-made area removed with its room");
    assert!(h.registry.area_by_name("WC").is_none());
    answer(&h, rooms(&["Bedroom", "Bedroom 2", "Bathroom"], None), ctx.clone()).await.unwrap();

    let v = answer(&h, pick("boiler"), ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "emitters");
    assert!(v["choices"].as_array().unwrap().iter().any(|c| c["id"] == "mixed"));
    assert_eq!(house::load(&h).unwrap().heat_source.unwrap().kind, "boiler");
    assert!(answer(&h, pick("lava"), ctx.clone()).await.is_err());
    let v = answer(&h, pick("mixed"), ctx.clone()).await.unwrap();
    let plan = house::load(&h).unwrap();
    assert!(plan.floors[0].emitters.iter().all(|e| e.kind == house::EmitterKind::Underfloor));
    assert!(!plan.floors[1].emitters.is_empty());

    // Devices: only the one whose name fits a room is proposed; the other is counted.
    assert_eq!(v["step"], "devices");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["room"], "Kitchen");
    assert_eq!(v["unmatched"], 1);
    assert_eq!(v["unplaced"], json!([{ "id": "dev_x", "label": "Plug 7" }]));
    assert!(v["rooms"].as_array().unwrap().iter().any(|r| r == "Office 1"));
    let bad = Answer { assign: Some(vec![Assign { id: "dev_x".into(), room: "Attic".into() }]), ..Default::default() };
    assert!(answer(&h, bad, ctx.clone()).await.is_err(), "unknown room refused");
    let v = answer(
        &h,
        Answer { choices: Some(vec!["dev_k".into()]), assign: Some(vec![Assign { id: "dev_x".into(), room: "office 1".into() }]), ..Default::default() },
        ctx.clone(),
    )
    .await
    .unwrap();
    let office = h.registry.area_by_name("Office 1").unwrap().id;
    assert_eq!(h.registry.device("dev_x").unwrap().area_id.as_deref(), Some(office.as_str()), "room picked by hand");
    let kitchen = h.registry.area_by_name("Kitchen").unwrap().id;
    assert_eq!(h.registry.device("dev_k").unwrap().area_id.as_deref(), Some(kitchen.as_str()));
    let plan = house::load(&h).unwrap();
    assert_eq!(plan.placements.len(), 1);
    assert_eq!(plan.placements[0].entity_id, "light.kitchen_ceiling", "the light, not the diagnostic sensor");
    let kitchen_room = plan.rooms().find(|(_, r)| r.name == "Kitchen").unwrap().1.clone();
    let at = [plan.placements[0].x, plan.placements[0].y];
    assert!(house::geom::contains(&kitchen_room.polygon, at), "inside its room");
    assert!(house::geom::dist(at, house::geom::label_point(&kitchen_room.polygon)) > 0.3, "not hidden under the room label");

    // No learning engine in this hub: no ideas, finish.
    assert_eq!(v["step"], "ideas");
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
    let v = answer(&h, Answer::default(), ctx.clone()).await.unwrap();
    assert_eq!(v["kind"], "done");
    assert_eq!(v["active"], false);
    assert_eq!(v["summary"]["rooms"], 7);
    assert_eq!(v["summary"]["devices"], 2);
    assert!(answer(&h, pick("1"), ctx.clone()).await.is_err());

    // A finished interview stays finished; restart keeps the plan and starts at heating.
    assert_eq!(get(&h, ctx.clone()).await["active"], false);
    let v = restart(&h, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "heating");
    answer(&h, pick("heat_pump"), ctx.clone()).await.unwrap();
    assert_eq!(house::load(&h).unwrap().floors[0].rooms.len(), 4, "a restarted interview never rebuilds a plan it did not make");
}

#[tokio::test]
async fn existing_plan_means_no_interview_and_skip_ends_it() {
    let (h, _d) = hub();
    let ctx = Context::new();
    let plan = layout::build(&[FloorSpec { name: "Ground floor".into(), level: 0, rooms: layout::parse_rooms("kitchen, living room") }], None, None).unwrap();
    house::save(&h, plan, true, ctx.clone()).unwrap();
    assert_eq!(get(&h, ctx.clone()).await["active"], false);

    let (h, _d2) = hub();
    answer(&h, pick("1"), ctx.clone()).await.unwrap();
    assert!(skip(&h, false, ctx.clone()).await.is_err(), "house steps are not skippable one by one");
    let v = skip(&h, true, ctx.clone()).await.unwrap();
    assert_eq!(v["status"], "skipped");
    assert_eq!(get(&h, ctx.clone()).await["active"], false);
    // electric heating has no emitters question
    let v = restart(&h, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "floors", "nothing built yet: starts over");
    answer(&h, pick("one"), ctx.clone()).await.unwrap();
    answer(&h, rooms(&[], Some("studio, bathroom")), ctx.clone()).await.unwrap();
    let v = answer(&h, pick("electric"), ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "devices", "electric heating has no emitters question");
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_description_answers_several_questions_at_once() {
    let (h, _d) = hub();
    let ctx = Context::new();
    let v = get(&h, ctx.clone()).await;
    assert_eq!(v["can_describe"], true);

    // heating only: the house questions stay open, heating is remembered
    let v = describe(&h, "We have a gas combi boiler", ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "floors");
    assert_eq!(v["understood"]["heating"], "boiler");
    assert!(describe(&h, "hello there", ctx.clone()).await.is_err(), "nothing understood = an error, nothing changes");

    let v = describe(&h, "Two floors. Kitchen, living room and a WC downstairs; 3 bedrooms and a bathroom upstairs. Radiators.", ctx.clone()).await.unwrap();
    assert_eq!(v["understood"]["by"], "local");
    assert_eq!(v["understood"]["rooms"], 7);
    assert_eq!(v["step"], "devices", "every house + heating question was covered");
    assert_eq!(room_names(&h, 0), ["Kitchen", "Living room", "WC"]);
    assert_eq!(room_names(&h, 1), ["Bedroom 1", "Bedroom 2", "Bedroom 3", "Bathroom"]);
    let plan = house::load(&h).unwrap();
    assert!(plan.heat_source.is_some(), "boiler from the first description");
    assert!(h.registry.area_by_name("Bedroom 3").is_some());

    // back walks through the covered questions, showing the answers
    let v = back(&h, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "emitters");
    assert!(v["choices"].as_array().unwrap().iter().any(|c| c["id"] == "radiators" && c["selected"] == true));
    let v = back(&h, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "heating");

    // typed answers on a choice question
    let v = answer(&h, Answer { text: Some("air source heat pump".into()), ..Default::default() }, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "emitters");
    let v = answer(&h, Answer { text: Some("underfloor everywhere".into()), ..Default::default() }, ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "devices");
    assert_eq!(v["can_describe"], false);

    // only part of the rooms: the open floor is asked next
    let v = describe(&h, "Three floors. Downstairs kitchen and lounge, upstairs 2 bedrooms", ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "rooms:2");
    assert_eq!(room_names(&h, 0), ["Kitchen", "Lounge"]);
}

#[tokio::test]
async fn a_description_leaves_a_brought_plan_alone() {
    let (h, _d) = hub();
    let ctx = Context::new();
    let plan = layout::build(&[FloorSpec { name: "Ground floor".into(), level: 0, rooms: layout::parse_rooms("kitchen, hall") }], None, None).unwrap();
    house::save(&h, plan, true, ctx.clone()).unwrap();
    restart(&h, ctx.clone()).await.unwrap();
    let e = describe(&h, "a flat with 2 bedrooms", ctx.clone()).await.unwrap_err();
    assert!(e.to_string().contains("layout is already set"), "{e}");
    let v = describe(&h, "flat with 2 bedrooms and a heat pump", ctx.clone()).await.unwrap();
    assert_eq!(v["step"], "emitters");
    assert!(v["understood"].get("rooms").is_none());
    assert_eq!(room_names(&h, 0), ["Kitchen", "Hall"]);
}
