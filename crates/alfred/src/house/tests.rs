use super::derive::{self, derive, normalize};
use super::edit::rect;
use super::geom;
use super::import::{self, Options};
use super::model::*;
use super::vision::{self, VisionModel};
use crate::core::Context;
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::testkit::hub;

fn room(id: &str, poly: Vec<[f64; 2]>) -> Room {
    Room { id: id.into(), name: id.into(), polygon: poly, ..Default::default() }
}

fn two_rooms() -> HousePlan {
    HousePlan {
        floors: vec![Floor {
            id: "g".into(),
            name: "Ground".into(),
            height_m: 2.8,
            rooms: vec![room("living", rect(0.0, 0.0, 5.0, 4.0)), room("kitchen", rect(5.0, 0.0, 3.0, 4.0))],
            doors: vec![
                Door { at: [5.0, 2.0], width_m: 0.9, ..Default::default() },
                Door { at: [2.0, 4.05], width_m: 1.0, entity_id: Some("binary_sensor.front".into()), ..Default::default() },
            ],
            windows: vec![
                Window { at: [2.5, 0.0], width_m: 2.0, height_m: 1.5, sill_m: 0.8, ..Default::default() },
                Window { at: [8.0, 2.0], width_m: 1.0, height_m: 1.0, ..Default::default() },
            ],
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn polygon_basics() {
    let sq = rect(0.0, 0.0, 4.0, 3.0);
    assert!((geom::area(&sq) - 12.0).abs() < 1e-9);
    assert!((geom::perimeter(&sq) - 14.0).abs() < 1e-9);
    assert_eq!(geom::centroid(&sq), [2.0, 1.5]);
    let l = vec![[0.0, 0.0], [4.0, 0.0], [4.0, 1.0], [1.0, 1.0], [1.0, 3.0], [0.0, 3.0]];
    assert!((geom::area(&l) - 6.0).abs() < 1e-9);
    assert!(geom::contains(&l, geom::label_point(&l)), "label point lies inside an L shape");
    assert!((geom::intersection_area(&l, &rect(0.5, 0.5, 4.0, 4.0)) - 2.75).abs() < 1e-6);
    assert!(geom::self_intersects(&[[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]]));
    // Closing duplicate + collinear points are removed.
    assert_eq!(geom::clean(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0], [0.0, 0.0]]).len(), 4);
}

#[test]
fn validation_snaps_and_reports() {
    // Kitchen drawn 6 cm off the living room wall: snapped together.
    let mut p = two_rooms();
    p.floors[0].rooms[1].polygon = rect(5.06, 0.04, 3.0, 4.0);
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?}");
    let k = &p.floors[0].rooms[1].polygon;
    assert!(k.iter().filter(|v| (v[0] - 5.0).abs() < 1e-6).count() == 2, "kitchen west edge snapped onto x=5: {k:?}");
    let d = derive(&p);
    assert_eq!(d.adjacency.iter().filter(|e| e.kind == "wall").count(), 1);

    // Real overlap is an error; open outline and self-crossing too.
    let mut bad = two_rooms();
    bad.floors[0].rooms[1].polygon = rect(4.0, 0.0, 3.0, 4.0);
    let issues = normalize(&mut bad);
    let o = issues.iter().find(|i| i.is_error() && i.message.contains("overlap")).expect("overlap");
    let i18n = o.i18n.as_ref().unwrap();
    assert_eq!(i18n["message"], "house.issue.overlap");
    assert!(i18n["params"]["area"].as_f64().unwrap() > 0.0);
    assert!(o.message.ends_with(" m²") && o.message.starts_with('\''), "{}", o.message);
    let mut bad = two_rooms();
    bad.floors[0].rooms.push(room("bow", vec![[10.0, 0.0], [12.0, 2.0], [12.0, 0.0], [10.0, 2.0]]));
    assert!(normalize(&mut bad).iter().any(|i| i.is_error() && i.message.contains("crosses")));
    let mut bad = two_rooms();
    bad.floors[0].rooms.push(room("line", vec![[10.0, 0.0], [12.0, 0.0]]));
    assert!(normalize(&mut bad).iter().any(|i| i.is_error()));
    let mut bad = two_rooms();
    bad.floors.push(Floor { id: "x".into(), level: 0, ..Default::default() });
    assert!(normalize(&mut bad).iter().any(|i| i.is_error() && i.message.contains("level")));
}

#[test]
fn walls_adjacency_orientation_areas() {
    let mut p = two_rooms();
    normalize(&mut p);
    let d = derive(&p);
    let f = &d.floors[0];
    let interior: Vec<_> = f.walls.iter().filter(|w| !w.exterior).collect();
    assert_eq!(interior.len(), 1);
    assert!((geom::dist(interior[0].a, interior[0].b) - 4.0).abs() < 1e-6);
    let ext_len: f64 = f.walls.iter().filter(|w| w.exterior).map(|w| geom::dist(w.a, w.b)).sum();
    assert!((ext_len - 24.0).abs() < 1e-6, "outer perimeter 2×(8+4)");
    let living = d.room("living").unwrap();
    assert_eq!(living.area_m2, 20.0);
    assert_eq!(living.ceiling_m, 2.55);
    assert!((living.volume_m3 - 51.0).abs() < 0.01);
    // north = 0: y=0 wall faces north, y=4 faces south, x=0 west.
    assert_eq!(living.exterior_wall_m["N"], 5.0);
    assert_eq!(living.exterior_wall_m["S"], 5.0);
    assert_eq!(living.exterior_wall_m["W"], 4.0);
    assert_eq!(living.exterior_wall_m["E"], 0.0);
    assert_eq!(living.window_m2["N"], 3.0);
    // Doors: interior between the rooms, the other exterior (snapped onto the wall).
    let inner = d.doors.iter().find(|x| !x.exterior).unwrap();
    assert_eq!(inner.rooms.len(), 2);
    let front = d.doors.iter().find(|x| x.exterior).unwrap();
    assert_eq!(front.at, [2.0, 4.0]);
    assert_eq!(front.orientation.as_deref(), Some("S"));
    assert!(d.adjacency.iter().any(|e| e.kind == "door" && e.shared == 0.9));
    // Priors are sane and positive.
    assert!(living.priors.ua_w_k > 10.0 && living.priors.ua_w_k < 80.0, "{:?}", living.priors);
    assert!(living.priors.loss_per_h > 0.03 && living.priors.loss_per_h < 0.5);
    assert!(living.roof_m2 == 20.0 && living.ground_m2 == 20.0, "single storey: roof and ground");
}

#[test]
fn orientation_follows_north_angle() {
    assert_eq!(derive::orientation(0.0, [0.0, -1.0]), "N");
    assert_eq!(derive::orientation(0.0, [1.0, 0.0]), "E");
    assert_eq!(derive::orientation(90.0, [0.0, -1.0]), "E", "plan-up points east");
    assert_eq!(derive::orientation(90.0, [0.0, 1.0]), "W");
    assert_eq!(derive::orientation(180.0, [1.0, 0.0]), "W");
    assert_eq!(derive::orientation(30.0, [0.0, -1.0]), "N");
    assert_eq!(derive::orientation(50.0, [0.0, -1.0]), "E");
    let mut p = two_rooms();
    p.north_deg = 90.0;
    normalize(&mut p);
    let d = derive(&p);
    let w = d.windows.iter().find(|w| w.at == [2.5, 0.0]).unwrap();
    assert_eq!(w.orientation.as_deref(), Some("E"));
    assert_eq!(d.room("living").unwrap().window_m2["E"], 3.0);
}

#[test]
fn plan_json_round_trip() {
    let mut p = super::demo::plan();
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?}");
    let s = serde_json::to_string(&p).unwrap();
    let back: HousePlan = serde_json::from_str(&s).unwrap();
    assert_eq!(back, p);
    // Normalizing again is a no-op.
    let mut again = back.clone();
    normalize(&mut again);
    assert_eq!(again, p);
    // Missing optional fields get defaults.
    let minimal: HousePlan = serde_json::from_value(
        json!({"floors": [{"name": "G", "rooms": [{"name": "A", "polygon": [[0,0],[3,0],[3,3],[0,3]]}], "windows": [{"at": [1.5, 0]}]}]}),
    )
    .unwrap();
    assert_eq!(minimal.floors[0].height_m, 2.8);
    assert_eq!(minimal.floors[0].windows[0].width_m, 1.2);
    // Derived data serializes with the field names the UI uses.
    let d = serde_json::to_value(derive(&p)).unwrap();
    for k in ["floors", "rooms", "doors", "windows", "emitters", "placements", "adjacency", "totals"] {
        assert!(d.get(k).is_some(), "{k}");
    }
    assert!(d.pointer("/rooms/0/priors/loss_per_h").is_some());
    assert!(d.pointer("/floors/0/walls/0/normal").is_some());
}

#[test]
fn demo_house_derived() {
    let mut p = super::demo::plan();
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?}");
    let d = derive(&p);
    assert_eq!(d.floors.len(), 2);
    assert_eq!(d.floors[1].elevation_m, 2.8);
    // Exactly the sketch (sketches/house.json): names and rectangles unchanged.
    let names: Vec<Vec<&str>> = p.floors.iter().map(|f| f.rooms.iter().map(|r| r.name.as_str()).collect()).collect();
    assert_eq!(names[0], ["Garage", "Entrance", "Boiler room", "WC", "Corridor", "Living + Kitchen"]);
    assert_eq!(names[1], ["Balcony", "Master bedroom", "Bedroom 2", "Landing", "Secondary bathroom", "Bedroom 4", "Bathroom"]);
    assert!(!p.floors[1].rooms[6].assumed, "bathroom position confirmed by the user");
    assert_eq!(p.floors[1].rooms[6].id, "bath2");
    assert!(
        p.floors.iter().flat_map(|f| &f.rooms).all(|r| r.outdoor() || r.area_id.as_deref() == Some(r.id.as_str())),
        "area ids = room ids = heating zone ids"
    );
    assert_eq!(geom::bbox(p.floors[0].rooms[0].polygon.iter().copied()), [0.0, 0.0, 3.0, 5.0], "garage front-left");
    assert_eq!(geom::bbox(p.floors[1].rooms[2].polygon.iter().copied()), [4.6, 0.4, 8.0, 5.4]);
    let living = d.room("living").unwrap();
    assert!((living.area_m2 - 44.0).abs() < 0.01, "{}", living.area_m2);
    // Upstairs rooms sit under the roof, living room is covered by the floor above.
    assert!(d.room("bath_sec").unwrap().roof_m2 > 10.0);
    assert!(living.roof_m2 < 5.0);
    // Wall-thickness gaps in the sketch still read as shared walls, and walls
    // facing the unassigned hall are inner walls, not outer ones.
    assert!(d.adjacency.iter().any(|e| e.kind == "wall" && e.a == "entrance" && e.b == "utility"), "{:?}", d.adjacency);
    let ext = |id: &str| d.room(id).unwrap().exterior_wall_m.values().sum::<f64>();
    assert!((ext("entrance") - 2.0).abs() < 0.01, "entrance: only the front wall is outside: {}", ext("entrance"));
    assert!((ext("master") - 4.3 - 4.4).abs() < 0.01, "master: west wall + front wall (balcony is outside): {}", ext("master"));
    // Balcony makes the master bedroom's front wall exterior; balcony door is exterior.
    let bd = d.doors.iter().find(|x| x.id == "balcony_door").unwrap();
    assert!(bd.exterior && bd.rooms.contains(&"balcony".to_string()));
    // The upstairs stairwell is a void beside the landing.
    assert!(d.adjacency.iter().any(|e| e.kind == "stairs" && [&e.a, &e.b].contains(&&"hall2".to_string())), "{:?}", d.adjacency);
    assert!(d.adjacency.iter().any(|e| e.kind == "floor" && (e.a == "living" || e.b == "living")));
    // Electric setup: slab underfloor + radiators downstairs, radiators upstairs, mat in the bathroom.
    assert_eq!(p.heat_source.as_ref().unwrap().kind, "electric_boiler");
    assert!(d.emitters.iter().filter(|e| e.floor_id == "first").all(|e| e.kind == EmitterKind::Radiator || e.kind == EmitterKind::Mat));
    assert!(d.emitters.iter().any(|e| e.kind == EmitterKind::Underfloor && e.room_id.as_deref() == Some("living")));
    let mat = d.emitters.iter().find(|e| e.id == "bath_mat").unwrap();
    assert!((mat.power_w - 150.0 * mat.coverage_m2).abs() < 0.5 && mat.coverage_m2 > 2.5, "{} m²", mat.coverage_m2);
    assert!(!d.room("garage").unwrap().heated);
    assert!(d.windows.iter().all(|w| w.room_id.as_deref() != Some("wc")), "the WC has no window");
    assert!(geom::contains(&p.floors[0].rooms[2].polygon, p.heat_source.as_ref().unwrap().at), "boiler in the boiler room");
    let mats: Vec<_> = d.emitters.iter().filter(|e| e.kind == EmitterKind::Mat).collect();
    assert_eq!(mats.iter().map(|e| e.room_id.as_deref().unwrap()).collect::<Vec<_>>(), ["bath_sec", "bath2"], "no mat on floor 1");
    assert!((mats[0].power_w - 750.0).abs() < 0.5, "assumed 150 W/m² × 5 m²: {}", mats[0].power_w);
    assert!(p.floors[1].emitters.iter().any(|e| e.id == "bath_sec_mat" && e.assumed));
    // Sensor roles from heights.
    let role = |e: &str| d.placements.iter().find(|p| p.entity_id == e).unwrap().sensor_role.clone();
    assert_eq!(role("climate.master_bedroom_radiator"), "near_heat_source");
    assert_eq!(role("sensor.master_bedroom_temperature"), "occupant_zone");
    assert_eq!(role("sensor.landing_temperature"), "room_air");
    assert_eq!(role("sensor.living_floor_temperature"), "floor_surface");
    // Every window and door lands on a wall.
    assert!(
        d.windows.iter().chain(d.doors.iter()).all(|o| o.wall.is_some()),
        "{:?}",
        d.windows.iter().chain(d.doors.iter()).filter(|o| o.wall.is_none()).map(|o| &o.id).collect::<Vec<_>>()
    );
    assert_eq!(d.windows.iter().find(|w| w.id == "bath_sec_back").unwrap().orientation.as_deref(), Some("S"));
}

#[test]
fn mat_power_from_coverage() {
    let mut p: HousePlan =
        serde_json::from_value(json!({"floors": [{"name": "G", "rooms": [{"id": "bath", "name": "Bath", "polygon": rect(0.0, 0.0, 3.0, 2.0)}],
        "emitters": [{"id": "mat", "kind": "mat", "room_id": "bath", "polygon": rect(0.5, 0.5, 2.2, 1.5), "w_per_m2": 150.0}]}]}))
        .unwrap();
    normalize(&mut p);
    let d = derive(&p);
    let mat = d.emitters.iter().find(|e| e.id == "mat").unwrap();
    assert!((mat.coverage_m2 - 3.3).abs() < 0.01 && (mat.power_w - 495.0).abs() < 0.5);
}

/// Writes ui/mock/house-demo.json from the demo plan when ALFRED_WRITE_HOUSE_DEMO is set.
#[test]
fn export_demo_for_ui_mock() {
    let Ok(path) = std::env::var("ALFRED_WRITE_HOUSE_DEMO") else { return };
    let mut p = super::demo::plan();
    let issues = normalize(&mut p);
    let d = derive(&p);
    std::fs::write(path, serde_json::to_string_pretty(&json!({ "plan": p, "derived": d, "issues": issues })).unwrap()).unwrap();
}

#[test]
fn roomplan_fixture_import() {
    let v: Value = serde_json::from_str(include_str!("fixtures/roomplan_structure.json")).unwrap();
    let imp = import::roomplan(&v).unwrap();
    let mut p = imp.plan;
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?}");
    let f = &p.floors[0];
    assert_eq!(f.rooms.len(), 2);
    let names: Vec<&str> = f.rooms.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Living room", "Bedroom"]);
    let areas: Vec<f64> = f.rooms.iter().map(|r| (geom::area(&r.polygon) * 10.0).round() / 10.0).collect();
    assert_eq!(areas, [14.0, 10.5]);
    assert_eq!(f.rooms[0].ceiling_m, Some(2.5));
    assert_eq!(f.doors.len(), 2);
    assert_eq!(f.windows.len(), 2);
    assert!((f.windows[0].sill_m - 0.85).abs() < 0.02, "sill from the window bottom: {}", f.windows[0].sill_m);
    let d = derive(&p);
    // Rotated 30°, still one shared wall between the two scanned rooms, door between them interior.
    assert!(d.adjacency.iter().any(|e| e.kind == "wall" && (e.shared - 3.5).abs() < 0.05), "{:?}", d.adjacency);
    assert_eq!(d.doors.iter().filter(|x| !x.exterior).count(), 1);
    assert!(imp.notes.contains("2 furniture objects"));
    let n = imp.notes_i18n.as_ref().unwrap();
    assert_eq!(n["parts"][0]["key"], "house.import.roomplan");
    assert!(n["parts"][1]["parts"].as_array().unwrap().iter().any(|p| p["key"] == "house.import.furniture" && p["params"]["n"] == 2), "{n}");
}

const SVG_PLAN: &str = r##"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 600" data-px-per-m="100">
  <rect id="outline" x="0" y="0" width="900" height="400" fill="none"/>
  <g id="ground-floor" transform="translate(20,10)">
    <rect id="living_room" x="0" y="0" width="500" height="400"><title>Living room</title></rect>
    <path d="M500 0 L800 0 L800 200 L500 200 Z" data-room="Kitchen"/>
    <polygon id="polygon12" points="500,200 800,200 800,400 500,400"/>
    <text x="650" y="300">Bathroom</text>
    <rect id="rect99" x="10" y="10" width="40" height="20"/>
  </g>
</svg>"##;

#[test]
fn svg_import() {
    let imp = import::svg(SVG_PLAN, &Options::default(), false).unwrap();
    let mut p = imp.plan;
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?} {:?}", p.floors);
    let names: Vec<&str> = p.floors[0].rooms.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Living room", "Kitchen", "Bathroom"]);
    assert_eq!(p.floors[0].name, "ground-floor");
    let a: Vec<f64> = p.floors[0].rooms.iter().map(|r| geom::area(&r.polygon)).collect();
    assert_eq!(a, [20.0, 6.0, 6.0]);
    assert_eq!(p.floors[0].rooms[2].kind.as_deref(), Some("bathroom"));
    // Without a scale the importer asks for one real length.
    let unscaled = SVG_PLAN.replace(r#" data-px-per-m="100""#, "");
    let imp = import::svg(&unscaled, &Options::default(), false).unwrap();
    let ns = imp.needs_scale.expect("needs a scale");
    assert_eq!(ns.px, 500.0);
    let imp = import::svg(&unscaled, &Options { known_length_m: Some(5.0), ..Default::default() }, false).unwrap();
    assert!(imp.needs_scale.is_none());
    assert_eq!(geom::area(&imp.plan.floors[0].rooms[0].polygon), 20.0);
}

#[test]
fn ha_floorplan_svg_import() {
    let src = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 400">
      <path id="area.living_room" d="M0,0 h400 v400 h-400 z"/>
      <path id="area.kitchen" d="M400,0 h400 v400 h-400 z"/>
      <circle id="light.ceiling" cx="200" cy="200" r="10"/>
      <rect id="binary_sensor.kitchen_window" x="790" y="150" width="10" height="100"/>
      <path id="wall_1" d="M0,0 L800,0"/>
    </svg>"#;
    let imp = import::svg(src, &Options { px_per_m: Some(100.0), ..Default::default() }, true).unwrap();
    let p = imp.plan;
    assert_eq!(p.floors[0].rooms.len(), 2);
    assert_eq!(p.floors[0].rooms[0].area_id.as_deref(), Some("living_room"));
    assert_eq!(p.floors[0].rooms[1].name, "Kitchen");
    assert_eq!(p.placements.len(), 2);
    let l = p.placements.iter().find(|x| x.entity_id == "light.ceiling").unwrap();
    assert_eq!((l.x, l.y), (2.0, 2.0));
}

#[test]
fn magicplan_and_sketch_import() {
    let xml = r#"<plan><floor floorType="0"><room type="Living Room"><point x="0" y="0"/><point x="5" y="0"/><point x="5" y="4"/><point x="0" y="4"/></room>
      <room type="Kitchen"><point snappedX="5" snappedY="0" x="5.02" y="0"/><point x="8" y="0"/><point x="8" y="4"/><point x="5" y="4"/></room></floor></plan>"#;
    let p = import::magicplan(xml).unwrap().plan;
    assert_eq!(p.floors[0].rooms.len(), 2);
    assert_eq!(p.floors[0].rooms[1].polygon[0], [5.0, 0.0]);
    let sk = import::import_text("sketch", include_str!("fixtures/sketch_house.json"), &Options::default()).unwrap().plan;
    assert_eq!(sk.floors.len(), 2);
    assert!(sk.floors[1].rooms.iter().any(|r| r.kind.as_deref() == Some("balcony")));
}

#[test]
fn device_placement_and_height_propagation() {
    let (h, _d) = hub();
    super::register_services(&h);
    super::save(&h, two_rooms(), true, Context::new()).unwrap();
    assert!(h.registry.area("living").is_some(), "rooms create areas");
    let e = h.register_entity("demo", Some("t1"), "sensor", "Hall Temp", None, None, None);
    let v = super::edit::place_device(&h, &json!({ "entity_id": e, "room": "kitchen", "height_m": 0.1 }), Context::new(), false).unwrap();
    assert_eq!(v["placement"]["sensor_role"], "floor_surface");
    assert_eq!(h.registry.entity(&e).unwrap().area_id.as_deref(), Some("kitchen"), "placement moves the entity into the room's area");
    // "the hall sensor hangs at 1.5 m"
    super::edit::place_device(&h, &json!({ "entity_id": e, "height_m": 1.5 }), Context::new(), true).unwrap();
    let ent = h.registry.entity(&e).unwrap();
    assert_eq!(ent.options["house"]["sensor_role"], "occupant_zone");
    assert_eq!(ent.options["house"]["height_m"], 1.5);
    // Move into the living room by coordinates.
    super::edit::place_device(&h, &json!({ "entity_id": e, "x": 1.0, "y": 1.0, "height_m": 2.5 }), Context::new(), true).unwrap();
    let ent = h.registry.entity(&e).unwrap();
    assert_eq!(ent.area_id.as_deref(), Some("living"));
    assert_eq!(ent.options["house"]["sensor_role"], "room_air");
    let f = super::entity_facts(&h, &e).unwrap();
    assert_eq!(f["placement"]["room_id"], "living");
    assert!(super::edit::place_device(&h, &json!({ "entity_id": "sensor.nope", "height_m": 1.0 }), Context::new(), true).is_err());
}

#[test]
fn set_plan_moves_devices_into_their_rooms() {
    let (h, _d) = hub();
    let set = |p: &HousePlan| super::edit::set_plan(&h, p.clone(), true, Context::new()).unwrap().0;
    let mut p = set(&two_rooms());
    let e = h.register_entity("demo", Some("t1"), "climate", "Thermostat", None, None, None);
    let floor_id = p.floors[0].id.clone();
    p.placements.push(Placement { entity_id: e.clone(), floor_id, x: 1.0, y: 1.0, height_m: 1.5 });
    p = set(&p);
    let ent = h.registry.entity(&e).unwrap();
    assert_eq!(ent.area_id.as_deref(), Some("living"));
    assert_eq!(ent.options["house"]["sensor_role"], "occupant_zone");
    // An area chosen by hand stays while the device stays in its room.
    h.registry.update_entity(&e, |x| x.area_id = Some("kitchen".into()));
    p.placements[0].x = 1.2;
    p = set(&p);
    assert_eq!(h.registry.entity(&e).unwrap().area_id.as_deref(), Some("kitchen"));
    // Off the plan: no position left behind, the area stays.
    p.placements.clear();
    set(&p);
    let ent = h.registry.entity(&e).unwrap();
    assert!(!ent.options.contains_key("house"));
    assert_eq!(ent.area_id.as_deref(), Some("kitchen"));
}

#[test]
fn heated_floor_with_several_valves() {
    let (h, _d) = hub();
    super::save(&h, two_rooms(), true, Context::new()).unwrap();
    let floor = || super::facts(&h).unwrap().0.floors[0].emitters.iter().find(|e| e.kind == EmitterKind::Underfloor).cloned().unwrap();
    // Repeats and blanks are dropped.
    super::edit::apply(&h, Context::new(), |p| {
        super::edit::add_emitter(
            p,
            &json!({ "kind": "underfloor", "room": "living", "entity_id": "valve.a", "extra_valves": ["valve.b", "valve.a", " ", "valve.c", "valve.b"] }),
        )
    })
    .unwrap();
    assert_eq!(floor().entities().collect::<Vec<_>>(), ["valve.a", "valve.b", "valve.c"]);
    // Any of them finds the floor.
    let id = floor().id;
    for v in ["valve.a", "valve.c"] {
        assert_eq!(super::entity_facts(&h, v).unwrap()["emitters"][0]["id"], json!(id));
    }
    let (p, d) = super::facts(&h).unwrap();
    assert!(super::describe(&p, &d).contains("[valve.a, valve.b, valve.c]"));
    // Unlinking the first keeps the others; an empty list leaves one.
    super::edit::apply(&h, Context::new(), |p| super::edit::move_emitter(p, &json!({ "id": id, "entity_id": null }))).unwrap();
    assert_eq!(floor().entities().collect::<Vec<_>>(), ["valve.b", "valve.c"]);
    super::edit::apply(&h, Context::new(), |p| super::edit::move_emitter(p, &json!({ "id": id, "extra_valves": [] }))).unwrap();
    assert_eq!(floor().entities().collect::<Vec<_>>(), ["valve.b"]);
    assert!(serde_json::to_value(floor()).unwrap().get("extra_valves").is_none());
}

#[test]
fn conversational_edits() {
    let (h, _d) = hub();
    super::save(&h, two_rooms(), true, Context::new()).unwrap();
    let ctx = Context::new;
    // "the hall is 4 by 3.5 and it's north of the living room"
    super::edit::apply(&h, ctx(), |p| super::edit::update_room(p, &json!({ "room": "Hall", "size": [4, 3.5], "relative_to": "living", "side": "north" })))
        .unwrap();
    let (p, d) = super::facts(&h).unwrap();
    let hall = p.floors[0].rooms.iter().find(|r| r.name == "Hall").unwrap();
    assert_eq!(geom::bbox(hall.polygon.iter().copied()), [0.0, -3.5, 4.0, 0.0]);
    assert!(d.adjacency.iter().any(|e| e.kind == "wall" && e.shared == 4.0 && (e.a == "hall" || e.b == "hall")));
    // Windows and doors by side; radiator to the outer wall.
    super::edit::apply(&h, ctx(), |p| super::edit::add_opening(p, &json!({ "room": "kitchen", "side": "east", "entity_id": "binary_sensor.kw" }), true))
        .unwrap();
    super::edit::apply(&h, ctx(), |p| super::edit::add_opening(p, &json!({ "between": ["hall", "living"] }), false)).unwrap();
    super::edit::apply(&h, ctx(), |p| super::edit::add_emitter(p, &json!({ "kind": "radiator", "room": "kitchen", "at": [6.5, 0.2] }))).unwrap();
    super::edit::apply(&h, ctx(), |p| super::edit::move_emitter(p, &json!({ "room": "kitchen", "kind": "radiator", "to": "east" }))).unwrap();
    super::edit::apply(&h, ctx(), |p| super::edit::add_emitter(p, &json!({ "kind": "mat", "room": "kitchen", "w_per_m2": 150 }))).unwrap();
    let (_, d) = super::facts(&h).unwrap();
    let kw = d.windows.iter().find(|w| w.orientation.as_deref() == Some("E")).unwrap();
    assert_eq!(kw.at, [8.0, 2.0]);
    assert_eq!(d.doors.iter().filter(|x| x.rooms.contains(&"hall".to_string())).count(), 1);
    let rad = d.emitters.iter().find(|e| e.kind == EmitterKind::Radiator).unwrap();
    assert!((rad.at.unwrap()[0] - 7.92).abs() < 1e-6, "on the east wall, 8 cm in: {:?}", rad.at);
    let mat = d.emitters.iter().find(|e| e.kind == EmitterKind::Mat).unwrap();
    assert!(mat.power_w > 1000.0 && mat.room_id.as_deref() == Some("kitchen"));
    let f = super::area_facts(&h, "kitchen").unwrap();
    assert!(f.emitter_w > 2000.0 && f.neighbours.iter().any(|n| n.area_id == "living"));
    // Describe mentions rooms with sizes.
    let (p, d) = super::facts(&h).unwrap();
    let text = super::describe(&p, &d);
    assert!(text.contains("Hall") && text.contains("14.0 m²"), "{text}");
    // Overlapping edit is refused and leaves the plan unchanged.
    assert!(super::edit::apply(&h, ctx(), |p| super::edit::update_room(p, &json!({ "room": "kitchen", "at": [3.0, 0.0] }))).is_err());
    assert_eq!(super::facts(&h).unwrap().0, p);
}

/// Fake vision provider returning a canned extraction.
struct FakeVision(&'static str);

#[async_trait]
impl VisionModel for FakeVision {
    async fn read(&self, _system: &str, prompt: &str, images: &[crate::ai::provider::Attachment]) -> anyhow::Result<String> {
        assert!(prompt.contains("Schema"));
        assert_eq!(images.len(), 1);
        assert_eq!((images[0].media_type.as_str(), images[0].data.as_str()), ("image/jpeg", "AAAA"));
        Ok(self.0.to_owned())
    }
}

const FAKE_ANSWER: &str = r#"Here is the plan:
```json
{"units": "px", "scale_reference": {"description": "the bottom wall of the living room", "px": 420},
 "floors": [{"name": "Ground floor", "level": 0, "rooms": [
   {"name": "Living Room", "kind": "living", "polygon": [[100,100],[520,100],[520,400],[100,400]]},
   {"name": "Kitchen", "polygon": [[520,100],[760,100],[760,400],[521,400]]},
   {"name": "Hall", "rect": [100, 400, 300, 120]}],
   "doors": [{"at": [520, 250], "width": 75}, {"at": [250, 520], "width": 90}],
   "windows": [{"at": [300, 100], "width": 150}]}],
 "notes": "Kitchen door position is unclear."}
```"#;

/// Scripted answers: first transcription, then self-check rounds. Records what each call saw.
struct ScriptedVision {
    answers: std::sync::Mutex<Vec<&'static str>>,
    seen: std::sync::Mutex<Vec<(String, Vec<String>)>>,
}

#[async_trait]
impl VisionModel for ScriptedVision {
    async fn read(&self, _system: &str, prompt: &str, images: &[crate::ai::provider::Attachment]) -> anyhow::Result<String> {
        self.seen.lock().unwrap().push((prompt.to_owned(), images.iter().map(|i| i.media_type.clone()).collect()));
        let mut a = self.answers.lock().unwrap();
        anyhow::ensure!(!a.is_empty(), "no more answers");
        Ok(a.remove(0).to_owned())
    }
}

#[tokio::test]
async fn vision_self_check_scales_from_written_areas_and_applies_corrections() {
    // Pixel answer, no dimensions: 200×100 px living written as 20 m², hall drawn too small (50×100 px, written 10 m²).
    let first = r#"{"units": "px", "unit": "C", "floors": [{"name": "Ground", "rooms": [
        {"name": "Living", "area_m2": 20, "polygon": [[0,0],[200,0],[200,100],[0,100]]},
        {"name": "Hall", "area_m2": 10, "polygon": [[200,0],[250,0],[250,100],[200,100]]}]}], "notes": "Unit C."}"#;
    let fixed = r#"{"done": false, "changes": "Hall widened to match its area.", "plan": {"units": "px", "floors": [{"name": "Ground", "rooms": [
        {"name": "Living", "area_m2": 20, "polygon": [[0,0],[200,0],[200,100],[0,100]]},
        {"name": "Hall", "area_m2": 10, "polygon": [[200,0],[300,0],[300,100],[200,100]]}],
        "doors": [{"at": [200, 50], "width": 9}]}], "notes": "Unit C."}}"#;
    let model = ScriptedVision { answers: std::sync::Mutex::new(vec![first, fixed, r#"{"done": true, "changes": ""}"#]), seen: Default::default() };
    let imp = vision::extract(&model, "image/jpeg", "AAAA", &Options::default(), Some("unit C"), 3).await.unwrap();
    assert!(imp.needs_scale.is_none(), "written areas give the scale");
    let rooms: Vec<_> = imp.plan.floors[0].rooms.iter().map(|r| (r.name.clone(), (super::geom::area(&r.polygon) * 10.0).round() / 10.0)).collect();
    assert_eq!(rooms, vec![("Living".to_owned(), 20.0), ("Hall".to_owned(), 10.0)]);
    assert_eq!(imp.plan.floors[0].doors.len(), 1, "the correction was taken");
    assert!(imp.notes.contains("Hall widened") && imp.notes.contains("check 2: matches"), "{}", imp.notes);
    let seen = model.seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "stopped once the model said the drawing matches");
    assert!(seen[0].0.contains("User hint: unit C") && seen[0].0.contains("ONLY ONE dwelling"));
    assert_eq!(seen[1].1, vec!["image/jpeg".to_owned(), "image/png".to_owned()], "picture + hub drawing");
    assert!(seen[1].0.contains("Room 2 Hall: written 10.0 m²"), "area check names the off room: {}", seen[1].0);
    assert!(seen[1].0.contains("1: Living (Ground)"));
}

#[tokio::test]
async fn vision_pipeline_golden() {
    let (h, _d) = hub();
    h.registry.create_area("Living Room", None, None);
    let model = FakeVision(FAKE_ANSWER);
    // 1. No real length yet: the hub asks for one.
    let imp = vision::extract(&model, "image/jpeg", "AAAA", &Options::default(), None, 0).await.unwrap();
    let ns = imp.needs_scale.clone().unwrap();
    assert_eq!((ns.px, ns.description.as_str()), (420.0, "the bottom wall of the living room"));
    // 2. "it's 6 metres": scaled to metres, validated, areas matched / created.
    let imp = vision::extract(&model, "image/jpeg", "AAAA", &Options { known_length_m: Some(6.0), ..Default::default() }, None, 0).await.unwrap();
    assert!(imp.needs_scale.is_none());
    let preview = super::preview_or_apply(&h, imp.clone(), false, Context::new()).unwrap();
    assert!(preview["issues"].as_array().unwrap().iter().all(|i| i["level"] != "error"), "{}", preview["issues"]);
    assert_eq!(preview["areas"]["living_room"]["created"], false, "matched the existing area");
    assert_eq!(preview["areas"]["kitchen"]["created"], true);
    let living = &preview["derived"]["rooms"][0];
    assert_eq!(living["area_m2"], 25.74, "420×300 px at 6/420 m per px = 6 × 4.29 m (1 cm grid)");
    assert_eq!(preview["derived"]["doors"].as_array().unwrap().iter().filter(|d| d["exterior"] == true).count(), 1);
    assert_eq!(preview["notes"], "Kitchen door position is unclear.");
    assert!(h.registry.area("kitchen").is_none(), "preview creates nothing");
    // 3. Confirm: saved, areas created.
    super::preview_or_apply(&h, imp, true, Context::new()).unwrap();
    assert!(h.registry.area("kitchen").is_some() && h.registry.area("hall").is_some());
    let (p, _) = super::facts(&h).unwrap();
    assert_eq!(p.rooms().count(), 3);
    assert_eq!(p.floors[0].rooms[0].area_id.as_deref(), Some("living_room"));

    // Garbage answers fail cleanly after a retry.
    assert!(vision::extract(&FakeVision("sorry, I can't"), "image/jpeg", "AAAA", &Options::default(), None, 0).await.is_err());
}

#[tokio::test]
async fn services_registered_with_response() {
    let (h, _d) = hub();
    super::register_services(&h);
    let r = h.call_service("house", "set_plan", Default::default(), json!({ "plan": two_rooms() }).as_object().unwrap().clone(), Context::new()).await.unwrap();
    assert!(r.response["areas"]["living"].is_string());
    let r = h.call_service("house", "describe", Default::default(), Default::default(), Context::new()).await.unwrap();
    assert!(r.response["text"].as_str().unwrap().contains("kitchen"));
    let r = h.call_service("house", "get", Default::default(), Default::default(), Context::new()).await.unwrap();
    assert_eq!(r.response["derived"]["totals"]["area_m2"], 32.0);
    let svc: Vec<String> = h.describe_services().into_iter().filter(|d| d.domain == "house").map(|d| d.service).collect();
    for s in ["set_plan", "update_room", "add_door", "add_window", "place_device", "move_device", "describe", "validate", "import"] {
        assert!(svc.iter().any(|x| x == s), "{s}");
    }
}

/// Automations that open every cover of a room must not get a garage door because of a drawing.
#[tokio::test]
async fn placing_a_garage_door_leaves_its_room() {
    let (h, _d) = hub();
    super::register_services(&h);
    let call = |service: &'static str, data: Value| {
        let h = h.clone();
        async move { h.call_service("house", service, Default::default(), data.as_object().unwrap().clone(), Context::new()).await.unwrap() }
    };
    call("set_plan", json!({ "plan": two_rooms() })).await;
    for (e, class) in [("cover.garage", "garage"), ("cover.blind", "blind")] {
        h.set_state(e, "closed", json!({ "device_class": class }).as_object().cloned().unwrap(), Context::new());
        h.registry.get_or_create_entity("test", None, e, None, None);
        call("place_device", json!({ "entity_id": e, "room": "living" })).await;
        assert!(h.registry.entity(e).unwrap().options.contains_key("house"), "{e} is on the plan");
    }
    assert_eq!(h.registry.entity_area("cover.garage"), None);
    assert!(h.registry.entity_area("cover.blind").is_some());
}

#[tokio::test]
async fn validate_keeps_a_draft_for_the_chat_preview() {
    let (h, _d) = hub();
    super::register_services(&h);
    let r = h.call_service("house", "validate", Default::default(), json!({ "plan": two_rooms() }).as_object().unwrap().clone(), Context::new()).await.unwrap();
    let hint = &r.response["ui_hint"];
    assert_eq!(hint["kind"], "house_plan");
    assert_eq!(hint["rooms"], 2);
    let id = hint["draft_id"].as_str().expect("draft id");
    let p = super::draft_preview(&h, id).unwrap().expect("draft stored");
    assert_eq!(p["saved"], false);
    assert_eq!(p["derived"]["totals"]["area_m2"], 32.0);
    assert!(super::load(&h).is_none(), "validating does not save");
    assert!(super::draft_preview(&h, "../plan").unwrap().is_none());
    // Only the newest drafts are kept.
    for _ in 0..super::MAX_DRAFTS {
        super::put_draft(&h, &two_rooms()).unwrap();
    }
    assert!(super::draft_preview(&h, id).unwrap().is_none());
}

#[test]
fn heat_source_hangs_on_nearest_wall() {
    let mut p = two_rooms();
    let fid = p.floors[0].id.clone();
    let x0 = p.floors[0].rooms[0].polygon.iter().map(|q| q[0]).fold(f64::MAX, f64::min);
    let ys: Vec<f64> = p.floors[0].rooms[0].polygon.iter().map(|q| q[1]).collect();
    let ymid = (ys.iter().cloned().fold(f64::MAX, f64::min) + ys.iter().cloned().fold(f64::MIN, f64::max)) / 2.0;
    // 0.4 m in from the left wall of the first room: snaps against it, turned along it (vertical wall → ±90°).
    let out = super::edit::set_heat_source(&mut p, &json!({ "floor": fid, "at": [x0 + 0.4, ymid] })).unwrap();
    assert_eq!(out["snapped_to_wall"], true);
    let hs = p.heat_source.clone().unwrap();
    assert!((hs.at[0] - (x0 + super::edit::HEAT_SOURCE_DEPTH_M / 2.0)).abs() < 1e-6, "{:?}", hs.at);
    assert!((hs.angle_deg.unwrap().abs() - 90.0).abs() < 1e-6, "{:?}", hs.angle_deg);
    // An explicit angle wins and leaves the point alone.
    super::edit::set_heat_source(&mut p, &json!({ "at": [x0 + 0.4, ymid], "angle_deg": -45 })).unwrap();
    let hs = p.heat_source.clone().unwrap();
    assert_eq!(hs.angle_deg, Some(315.0));
    assert!((hs.at[0] - (x0 + 0.4)).abs() < 1e-9);
    // The drawing for the assistant includes it.
    assert!(super::render::render(&p).is_ok());
}

#[test]
fn wall_heating_round_trip_snap_and_power() {
    // Old plans (no height_m / bottom_m / equipment) still load; new fields round-trip.
    let mut p: HousePlan =
        serde_json::from_value(json!({"floors": [{"name": "G", "rooms": [{"id": "liv", "name": "Living", "polygon": rect(0.0, 0.0, 5.0, 4.0)}],
        "emitters": [{"id": "wh", "kind": "wall_heating", "room_id": "liv", "at": [0.3, 2.0], "length_m": 3.0}]}]}))
        .unwrap();
    assert!(p.floors[0].equipment.is_empty());
    assert_eq!(p.floors[0].emitters[0].kind, EmitterKind::WallHeating);
    assert!(p.floors[0].emitters[0].height_m.is_none());
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?}");
    let back: HousePlan = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(back, p);
    assert!(!serde_json::to_string(&p).unwrap().contains("equipment"), "empty equipment is not written");
    let d = derive(&p);
    let e = d.emitters.iter().find(|e| e.id == "wh").unwrap();
    // Snapped onto the west wall (x = 0), 3 cm in, along it (vertical → ±90°), centre kept 1.5 m from the corners.
    let at = e.at.unwrap();
    assert!((at[0] - 0.03).abs() < 1e-6 && (at[1] - 2.0).abs() < 1e-6, "{at:?}");
    assert!((e.angle_deg.abs() - 90.0).abs() < 1e-6);
    assert_eq!((e.length_m, e.height_m, e.bottom_m), (Some(3.0), Some(1.6), Some(0.3)));
    // 3 m × 1.6 m × 100 W/m².
    assert!((e.coverage_m2 - 4.8).abs() < 1e-6 && (e.power_w - 480.0).abs() < 1e-6, "{e:?}");
    // A sensor next to it is near a heat source.
    p.placements.push(Placement { entity_id: "sensor.t".into(), floor_id: p.floors[0].id.clone(), x: 0.3, y: 2.2, height_m: 1.5 });
    assert_eq!(derive(&p).placements[0].sensor_role, "near_heat_source");
    // Near a corner: the centre slides so the panel stays on its wall.
    p.floors[0].emitters[0].at = Some([0.2, 0.5]);
    let at = derive(&p).emitters[0].at.unwrap();
    assert!((at[1] - 1.5).abs() < 1e-6, "{at:?}");
}

#[test]
fn wall_heating_added_by_service_on_a_wall() {
    let mut p = two_rooms();
    normalize(&mut p);
    super::edit::add_emitter(&mut p, &json!({ "kind": "underwall heating", "room": "living", "wall": "west", "height_m": 1.2, "w_per_m2": 120 })).unwrap();
    let e = &p.floors[0].emitters[0];
    assert_eq!(e.kind, EmitterKind::WallHeating);
    assert_eq!(e.at, Some([0.0, 2.0]));
    normalize(&mut p);
    let d = derive(&p);
    let de = &d.emitters[0];
    // Default length = west wall 4 m − 0.4 m; 3.6 × 1.2 × 120 W/m².
    assert_eq!(de.length_m, Some(3.6));
    assert!((de.power_w - 518.4).abs() < 0.01, "{de:?}");
    assert!(p.floors[0].emitters[0].id.starts_with("wall_heating"));
    assert!(super::render::render(&p).is_ok());
    assert!(super::edit::add_emitter(&mut p, &json!({ "kind": "lava", "room": "living" })).is_err());
}

#[test]
fn equipment_round_trip_snap_and_remove() {
    let mut p = two_rooms();
    normalize(&mut p);
    // Tank 0.3 m from the kitchen east wall (x = 8): stands against it, half its diameter in.
    let out = super::edit::set_equipment(&mut p, &json!({ "kind": "DHW cylinder", "at": [7.7, 2.0], "capacity_l": 300, "entity_id": "switch.tank" })).unwrap();
    assert_eq!(out["snapped_to_wall"], true);
    let tank = p.floors[0].equipment[0].clone();
    let (dia, h) = tank_dims(Some(300.0));
    assert!((tank.at[0] - (8.0 - dia / 2.0)).abs() < 1e-6, "{:?}", tank.at);
    assert!((tank.angle_deg.unwrap().abs() - 90.0).abs() < 1e-6);
    assert!(h > 1.0 && h < 2.2);
    super::edit::set_equipment(&mut p, &json!({ "kind": "pump", "room": "kitchen", "wall": "north" })).unwrap();
    super::edit::set_equipment(&mut p, &json!({ "kind": "battery", "at": [0.2, 3.0], "capacity_kwh": 13.5, "entity_id": "sensor.battery_soc" })).unwrap();
    super::edit::set_equipment(&mut p, &json!({ "id": "pv", "kind": "solar", "at": [2.5, 2.0], "size": [4, 2], "angle_deg": 0, "peak_kw": 5 })).unwrap();
    assert!(super::edit::set_equipment(&mut p, &json!({ "kind": "reactor", "at": [1, 1] })).is_err());
    let issues = normalize(&mut p);
    assert!(issues.iter().all(|i| !i.is_error()), "{issues:?}");
    let ids: Vec<&str> = p.floors[0].equipment.iter().map(|q| q.id.as_str()).collect();
    assert_eq!(ids, ["hot_water_tank", "water_pump", "battery", "pv"]);
    // Round trip.
    let back: HousePlan = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(back, p);
    // Derived: rooms, solar footprint on the roof of a one-storey house, sizes.
    let d = derive(&p);
    let pv = d.equipment.iter().find(|q| q.id == "pv").unwrap();
    assert_eq!(pv.polygon.as_ref().unwrap().len(), 4);
    assert!((pv.width_m - 8.0).abs() < 1e-6 && pv.on_roof && pv.tilt_deg == Some(30.0), "{pv:?}");
    let bat = d.equipment.iter().find(|q| q.id == "battery").unwrap();
    assert_eq!(bat.room_id.as_deref(), Some("living"));
    assert!((bat.height_m - battery_height(Some(13.5))).abs() < 0.01);
    let pump = d.equipment.iter().find(|q| q.id == "water_pump").unwrap();
    assert_eq!(pump.room_id.as_deref(), Some("kitchen"));
    // Move by id keeps kind + links; null unlinks.
    super::edit::set_equipment(&mut p, &json!({ "id": "hot_water_tank", "at": [5.3, 2.0], "power_entity": "sensor.tank_power" })).unwrap();
    let tank = p.floors[0].equipment.iter().find(|q| q.id == "hot_water_tank").unwrap();
    assert!(tank.at[0] < 5.5 && tank.entity_id.as_deref() == Some("switch.tank") && tank.power_entity.is_some());
    super::edit::set_equipment(&mut p, &json!({ "id": "hot_water_tank", "entity_id": null })).unwrap();
    assert!(p.floors[0].equipment.iter().find(|q| q.id == "hot_water_tank").unwrap().entity_id.is_none());
    // Describe lists it; remove by id.
    let text = super::describe(&p, &derive(&p));
    assert!(text.contains("solar_panels pv") && text.contains("5.0 kWp") && text.contains("on the roof"), "{text}");
    super::edit::remove(&mut p, &json!({ "id": "water_pump" })).unwrap();
    assert_eq!(p.floors[0].equipment.len(), 3);
}

#[test]
fn render_draws_every_new_kind() {
    let mut p = two_rooms();
    normalize(&mut p);
    super::edit::add_emitter(&mut p, &json!({ "kind": "wall_heating", "room": "kitchen", "wall": "east", "length_m": 2 })).unwrap();
    for (k, extra) in [
        ("hot_water_tank", json!({ "at": [7.8, 1.0] })),
        ("water_pump", json!({ "at": [7.8, 3.0] })),
        ("battery", json!({ "at": [0.1, 1.0] })),
        ("solar_panels", json!({ "polygon": rect(1.0, 1.0, 3.0, 2.0) })),
    ] {
        let mut v = extra;
        v["kind"] = json!(k);
        super::edit::set_equipment(&mut p, &v).unwrap();
    }
    let with = super::render::render(&p).unwrap();
    let mut bare = p.clone();
    bare.floors[0].equipment.clear();
    bare.floors[0].emitters.clear();
    let without = super::render::render(&bare).unwrap();
    assert_eq!(&with.png[1..4], b"PNG");
    assert_ne!(with.png, without.png, "equipment and wall heating are drawn");
}

#[tokio::test]
async fn set_equipment_service_registered() {
    let (h, _d) = hub();
    super::register_services(&h);
    h.call_service("house", "set_plan", Default::default(), json!({ "plan": two_rooms() }).as_object().unwrap().clone(), Context::new()).await.unwrap();
    let r = h
        .call_service("house", "set_equipment", Default::default(), json!({ "kind": "battery", "room": "living" }).as_object().unwrap().clone(), Context::new())
        .await
        .unwrap();
    assert_eq!(r.response["result"]["snapped_to_wall"], true);
    let (p, d) = super::facts(&h).unwrap();
    assert_eq!(p.floors[0].equipment.len(), 1);
    assert_eq!(d.equipment[0].room_id.as_deref(), Some("living"));
}

#[test]
fn equipment_by_room_gets_ids_and_does_not_stack() {
    let mut p = two_rooms();
    normalize(&mut p);
    for k in ["tank", "pump", "battery", "pump"] {
        let out = super::edit::set_equipment(&mut p, &json!({ "kind": k, "room": "kitchen" })).unwrap();
        assert!(!out["equipment"]["id"].as_str().unwrap().is_empty(), "{out}");
    }
    let eq = &p.floors[0].equipment;
    let ids: std::collections::HashSet<_> = eq.iter().map(|q| q.id.as_str()).collect();
    assert_eq!(ids.len(), 4, "{ids:?}");
    for (i, a) in eq.iter().enumerate() {
        for b in &eq[i + 1..] {
            assert!(super::geom::dist(a.at, b.at) >= 0.6, "{} and {} overlap", a.id, b.id);
        }
    }
}

#[test]
fn wall_heating_default_length_avoids_openings() {
    let p = two_rooms();
    let f = &p.floors[0];
    // Living north wall (y = 0, x 0..5) has a 2 m window at x = 2.5: free stretches 0.2..1.4 and 3.6..4.8.
    let e = Emitter { kind: EmitterKind::WallHeating, room_id: Some("living".into()), at: Some([4.2, 0.2]), ..Default::default() };
    let d = derive::derive_emitter(f, &e);
    assert_eq!(d.length_m, Some(1.2), "{d:?}");
    let at = d.at.unwrap();
    assert!((at[0] - 4.2).abs() < 1e-6, "{d:?}");
    // A point inside the window's stretch falls back to the longest free stretch (here an exact fit: no panic).
    let e = Emitter { at: Some([2.5, 0.2]), ..e };
    let d = derive::derive_emitter(f, &e);
    assert_eq!(d.length_m, Some(1.2), "{d:?}");
}

#[test]
fn rooms_on_different_floors_never_share_an_area() {
    let (h, _d) = hub();
    let mut a = room("baie", rect(0.0, 0.0, 2.0, 2.0));
    a.name = "Bathroom ground floor".into();
    a.area_id = Some("baie".into());
    let mut b = room("baie_2", rect(0.0, 0.0, 2.0, 2.0));
    b.name = "Bathroom first floor".into();
    b.area_id = Some("baie".into()); // wrongly points at the ground-floor bathroom's area
                                     // Same floor: an open plan drawn as two outlines may share one area.
    let mut c = room("kitchen", rect(2.0, 0.0, 2.0, 2.0));
    c.area_id = Some("baie".into());
    let mut p = HousePlan {
        floors: vec![
            Floor { id: "g".into(), level: 0, rooms: vec![a, c], ..Default::default() },
            Floor { id: "f1".into(), level: 1, rooms: vec![b], ..Default::default() },
        ],
        ..Default::default()
    };
    super::resolve_areas(&h, &mut p, true);
    let ground = p.floors[0].rooms[0].area_id.clone().unwrap();
    let upstairs = p.floors[1].rooms[0].area_id.clone().unwrap();
    assert_ne!(ground, upstairs);
    assert_eq!(p.floors[0].rooms[1].area_id.as_deref(), Some(ground.as_str()));
    assert_eq!(h.registry.area(&upstairs).unwrap().name, "Bathroom first floor");
}

// ------------------------------------------------------------------ replacing the plan

fn named(id: &str, name: &str, poly: Vec<[f64; 2]>) -> Room {
    Room { id: id.into(), name: name.into(), polygon: poly, ..Default::default() }
}

fn place(entity: &str, floor: &str, x: f64, y: f64) -> Placement {
    Placement { entity_id: entity.into(), floor_id: floor.into(), x, y, height_m: 1.5 }
}

#[test]
fn carry_keeps_devices_by_room_name() {
    use super::replace::carry_placements;
    let mut old = two_rooms();
    old.placements = vec![
        place("sensor.living", "g", 1.0, 1.0),  // 1/5, 1/4 of the living room
        place("sensor.kitchen", "g", 6.5, 2.0), // kitchen centre
        place("sensor.outside", "g", 20.0, 20.0),
    ];
    // New plan: the living room is twice as big and elsewhere, "KITCHEN " matches case- and space-insensitively,
    // and there is no room the third device stood in.
    let mut new = HousePlan {
        floors: vec![Floor {
            id: "f0".into(),
            name: "Ground".into(),
            rooms: vec![named("a", "Living", rect(10.0, 0.0, 10.0, 8.0)), named("b", "KITCHEN ", rect(20.0, 0.0, 4.0, 8.0))],
            ..Default::default()
        }],
        ..Default::default()
    };
    let c = carry_placements(&old, &mut new);
    assert_eq!(c.kept, vec!["sensor.living", "sensor.kitchen"]);
    assert_eq!(c.unplaced, vec!["sensor.outside"]);
    let at = |e: &str| new.placements.iter().find(|p| p.entity_id == e).map(|p| (p.floor_id.clone(), p.x, p.y, p.height_m)).unwrap();
    let (f, x, y, h) = at("sensor.living");
    assert_eq!(f, "f0");
    assert!((x - 12.0).abs() < 1e-9 && (y - 2.0).abs() < 1e-9, "same relative spot: {x},{y}");
    assert_eq!(h, 1.5, "mounting height kept");
    let (_, x, y, _) = at("sensor.kitchen");
    assert!((x - 22.0).abs() < 1e-9 && (y - 4.0).abs() < 1e-9);
}

#[test]
fn carry_prefers_same_level_and_keeps_new_placements() {
    use super::replace::carry_placements;
    let floor = |id: &str, level: i32| Floor {
        id: id.into(),
        name: id.into(),
        level,
        rooms: vec![named(id, "Bathroom", rect(0.0, 0.0, 3.0, 2.0))],
        ..Default::default()
    };
    let mut old = HousePlan { floors: vec![floor("g", 0), floor("u", 1)], ..Default::default() };
    old.placements = vec![place("sensor.up", "u", 1.5, 1.0), place("sensor.set", "g", 1.0, 1.0)];
    let mut new = HousePlan { floors: vec![floor("ground", 0), floor("upstairs", 1)], ..Default::default() };
    // the new plan already places this one: left where the new plan has it
    new.placements = vec![place("sensor.set", "ground", 2.5, 0.5)];
    let c = carry_placements(&old, &mut new);
    assert_eq!(c.kept, vec!["sensor.up", "sensor.set"]);
    assert!(c.unplaced.is_empty());
    let up = new.placements.iter().find(|p| p.entity_id == "sensor.up").unwrap();
    assert_eq!(up.floor_id, "upstairs", "upstairs bathroom, not the ground floor one");
    let set = new.placements.iter().find(|p| p.entity_id == "sensor.set").unwrap();
    assert_eq!((set.x, set.y), (2.5, 0.5));
    assert_eq!(new.placements.len(), 2);
}

#[test]
fn carry_falls_back_inside_odd_shapes() {
    use super::replace::carry_placements;
    let mut old = two_rooms();
    // top-right corner of the living room
    old.placements = vec![place("sensor.corner", "g", 4.8, 0.2)];
    // L-shaped namesake: the top-right of its bounding box is outside the room
    let l = vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [0.0, 4.0]];
    let mut new = HousePlan {
        floors: vec![Floor { id: "g".into(), name: "G".into(), rooms: vec![named("x", "living", l.clone())], ..Default::default() }],
        ..Default::default()
    };
    carry_placements(&old, &mut new);
    let p = &new.placements[0];
    assert!(geom::contains(&l, [p.x, p.y]), "moved inside the room: {},{}", p.x, p.y);
}

#[test]
fn replace_keeps_the_old_plan_for_one_undo() {
    use super::replace::{can_undo, replace, undo};
    let (h, _d) = hub();
    let mut first = two_rooms();
    first.placements = vec![place("sensor.kitchen", "g", 6.5, 2.0)];
    super::save(&h, first, true, Context::new()).unwrap();
    assert!(!can_undo(&h), "a first save has nothing to undo");

    let mut second = two_rooms();
    second.floors[0].rooms[0].name = "Lounge".into();
    second.floors[0].rooms[0].id = "lounge".into();
    let (saved, _, carry) = replace(&h, second, true, Context::new()).unwrap();
    assert_eq!(carry.kept, vec!["sensor.kitchen"]);
    assert_eq!(saved.placements.len(), 1);
    assert!(can_undo(&h));
    assert_eq!(super::snapshot(&h)["can_undo"], json!(true));

    let back = undo(&h, Context::new()).map(|_| ()).err();
    assert!(back.is_none());
    let now = super::load(&h).unwrap();
    assert!(now.floors[0].rooms.iter().any(|r| r.name == "living"), "old plan back");
    assert!(!can_undo(&h), "one undo only");
    assert!(undo(&h, Context::new()).is_err());

    // any later change ends the undo
    replace(&h, two_rooms(), true, Context::new()).unwrap();
    assert!(can_undo(&h));
    super::edit::apply(&h, Context::new(), |p| super::edit::set_north(p, &json!({ "north_deg": 90 }))).unwrap();
    assert!(!can_undo(&h));
}
