use super::engine::{self, calibrate, Evidence, Kind, Node, Params};
use super::evidence;
use super::placement::{self, Fingerprint, Obs, ReceiverLoc};
use super::runtime::{parse_csi_payload, Runtime};
use crate::core::{Context, State};
use crate::integrations::helpers_ext::testutil::{attr, call, hub, state};
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 7, 12, 0, 0).unwrap()
}

fn at(s: i64) -> DateTime<Utc> {
    t0() + Duration::seconds(s)
}

/// Quiet room noise around 0.02.
fn quiet(i: i64) -> f64 {
    0.02 + ((i * 7919) % 13) as f64 * 0.0007
}

fn calibrated_node(p: &Params) -> Node {
    let mut n = Node::default();
    n.start_calibration(at(0), 60.0);
    for i in 0..=60 {
        n.sample(p, quiet(i), at(i), true);
    }
    assert!(n.baseline.calibrated(), "{:?}", n.last_result);
    n
}

#[test]
fn calibration_is_robust_and_rejects_a_busy_room() {
    let p = Params::default();
    let mut s: Vec<f64> = (0..60).map(quiet).collect();
    s[10] = 0.4; // someone peeked in once
    let r = calibrate(&p, &s);
    assert!(r.ok, "{r:?}");
    assert!((r.mean - 0.024).abs() < 0.01 && r.threshold > r.mean, "{r:?}");
    let busy: Vec<f64> = (0..60).map(|i| if i % 3 == 0 { 0.3 } else { quiet(i) }).collect();
    let r = calibrate(&p, &busy);
    assert!(!r.ok && r.message.contains("not empty"), "{r:?}");
    assert!(!calibrate(&p, &[0.1; 4]).ok);
}

#[test]
fn threshold_hysteresis_and_spikes() {
    let p = Params::default();
    let mut n = calibrated_node(&p);
    let (on, off) = n.thresholds(&p);
    assert!(on > off && off > n.baseline.mean);
    // One spike: not motion (needs on_samples = 2 in a row).
    n.sample(&p, 0.3, at(70), true);
    n.sample(&p, quiet(71), at(71), true);
    assert!(!n.active);
    // Sustained motion.
    for i in 72..80 {
        n.sample(&p, 0.25, at(i), false);
    }
    assert!(n.active);
    let e = n.evidence(&p, at(80)).unwrap();
    assert!(e.weight > 0.6, "{e:?}");
    // Between off and on: stays active (hysteresis).
    n.sample(&p, (on + off) / 2.0, at(81), false);
    assert!(n.active);
    n.sample(&p, n.baseline.mean, at(82), false);
    assert!(!n.active);
    // Fades over the hold time, gone after.
    let w = n.evidence(&p, at(82 + 60)).unwrap().weight;
    assert!(w > 0.2 && w < 0.5, "{w}");
    assert!(n.evidence(&p, at(82 + 130)).is_none());
    // Offline node says nothing.
    assert!(n.evidence(&p, at(82 + 1000)).is_none());
}

#[test]
fn auto_baseline_without_calibration() {
    let p = Params::default();
    let mut n = Node::default();
    // Starts while someone moves, then the room gets quiet: baseline falls to the quiet level.
    for i in 0..5 {
        n.sample(&p, 0.3, at(i), false);
    }
    for i in 5..120 {
        n.sample(&p, quiet(i), at(i), false);
    }
    assert!(n.baseline.mean < 0.04, "{:?}", n.baseline);
    assert!(!n.active);
    for i in 120..130 {
        n.sample(&p, 0.3, at(i), false);
    }
    assert!(n.active);
}

fn ev(kind: Kind, w: f64) -> Evidence {
    Evidence { kind, source: "x".into(), weight: w, text: String::new() }
}

#[test]
fn fusion_one_noisy_node_does_not_flip_a_room() {
    let p = Params::default();
    // Brief CSI blip alone: stays empty.
    assert!(!engine::decide(&[ev(Kind::Csi, 0.35)], false, &p).0);
    // Sustained CSI motion: occupied.
    assert!(engine::decide(&[ev(Kind::Csi, 0.65)], false, &p).0);
    // A PIR that has been clear for long argues against it.
    assert!(!engine::decide(&[ev(Kind::Csi, 0.65), ev(Kind::Motion, -0.35)], false, &p).0);
    // Everyone away: not occupied either.
    assert!(!engine::decide(&[ev(Kind::Csi, 0.65), ev(Kind::House, -0.6)], false, &p).0);
    // Two weak signals agree: occupied.
    assert!(engine::decide(&[ev(Kind::Csi, 0.35), ev(Kind::Media, 0.5)], false, &p).0);
    // Hysteresis: 0.4 keeps an occupied room occupied, but does not switch an empty one on.
    assert!(engine::decide(&[ev(Kind::Csi, 0.4)], true, &p).0);
    assert!(!engine::decide(&[ev(Kind::Csi, 0.4)], false, &p).0);
}

fn st(id: &str, state: &str, attrs: serde_json::Value, age_s: i64, user: bool, now: DateTime<Utc>) -> State {
    State {
        entity_id: id.into(),
        state: state.into(),
        attributes: attrs.as_object().cloned().unwrap_or_default(),
        last_changed: now - Duration::seconds(age_s),
        last_updated: now,
        context: if user { Context::user("u1") } else { Context::new() },
    }
}

#[test]
fn other_evidence_kinds() {
    let p = Params::default();
    let now = t0();
    let states = vec![
        st("binary_sensor.kitchen_pir", "on", json!({"device_class": "motion"}), 5, false, now),
        st("binary_sensor.fp2", "off", json!({"device_class": "occupancy"}), 900, false, now),
        st("binary_sensor.kitchen_door", "on", json!({"device_class": "door"}), 30, false, now),
        st("media_player.tv", "playing", json!({}), 100, false, now),
        st("light.spots", "on", json!({}), 60, true, now),
        st("light.auto", "on", json!({}), 60, false, now),
        st("sensor.kettle_power", "2000", json!({"device_class": "power"}), 10, false, now),
        st("binary_sensor.learned_kitchen_occupied", "on", json!({"device_class": "occupancy"}), 5, false, now),
        st("binary_sensor.kitchen_occupancy", "on", json!({"device_class": "occupancy", "room_presence": true}), 5, false, now),
    ];
    let jumps = HashMap::from([("sensor.kettle_power".to_owned(), now - Duration::seconds(20))]);
    let e = evidence::area_evidence(&states, &jumps, &p, now);
    let kinds: Vec<Kind> = e.iter().map(|x| x.kind).collect();
    assert!(
        kinds.contains(&Kind::Motion)
            && kinds.contains(&Kind::Door)
            && kinds.contains(&Kind::Media)
            && kinds.contains(&Kind::Manual)
            && kinds.contains(&Kind::Power),
        "{e:?}"
    );
    assert!(e.iter().any(|x| x.kind == Kind::Presence && x.weight < 0.0), "clear mmWave = negative: {e:?}");
    assert_eq!(e.iter().filter(|x| x.kind == Kind::Manual).count(), 1, "automatic light is not evidence");
    assert!(!e.iter().any(|x| x.source.contains("learned") || x.source == "binary_sensor.kitchen_occupancy"), "derived entities excluded");
    let away = vec![st("person.a", "not_home", json!({}), 10, false, now), st("person.b", "work", json!({}), 10, false, now)];
    assert!(evidence::house_evidence(&away).is_some());
    let home = vec![st("person.a", "home", json!({}), 10, false, now), st("person.b", "work", json!({}), 10, false, now)];
    assert!(evidence::house_evidence(&home).is_none());
    assert!(evidence::power_jump(
        Some(&json!({"state": "5", "attributes": {"device_class": "power"}})),
        &json!({"state": "60", "attributes": {"device_class": "power"}})
    ));
    assert!(!evidence::power_jump(
        Some(&json!({"state": "5", "attributes": {"unit_of_measurement": "W"}})),
        &json!({"state": "15", "attributes": {"unit_of_measurement": "W"}})
    ));
}

#[test]
fn payloads() {
    assert_eq!(parse_csi_payload("0.25"), (Some(0.25), None, None));
    assert_eq!(parse_csi_payload(r#"{"movement":0.3,"motion":true,"room":"Kitchen"}"#), (Some(0.3), Some(true), Some("Kitchen".into())));
    assert_eq!(parse_csi_payload(r#"{"detected":"ON"}"#), (None, Some(true), None));
    assert_eq!(parse_csi_payload("garbage"), (None, None, None));
}

fn loc(area: &str, floor: &str, x: f64, y: f64) -> ReceiverLoc {
    ReceiverLoc { area: area.into(), floor: Some(floor.into()), x: Some(x), y: Some(y) }
}

fn obs(r: &str, rssi: f64) -> Obs {
    Obs { receiver: r.into(), rssi, distance_m: None }
}

#[test]
fn placement_methods() {
    let none = |_: &str, _: f64, _: f64| -> Option<String> { None };
    let recv = HashMap::from([
        ("a".to_owned(), ReceiverLoc { area: "kitchen".into(), floor: None, x: None, y: None }),
        ("b".to_owned(), ReceiverLoc { area: "office".into(), floor: None, x: None, y: None }),
    ]);
    // Nearest receiver with a clear margin.
    let g = placement::guess(&[obs("a", -50.0), obs("b", -75.0)], &recv, &[], &none).unwrap();
    assert_eq!((g.area.as_str(), g.method), ("kitchen", "nearest"));
    assert!(g.confidence > 0.8, "{g:?}");
    // Close call → low confidence.
    let g = placement::guess(&[obs("a", -60.0), obs("b", -61.0)], &recv, &[], &none).unwrap();
    assert!(g.confidence < 0.45, "{g:?}");
    // Unknown receivers only → no guess.
    assert!(placement::guess(&[obs("zz", -40.0)], &recv, &[], &none).is_none());

    // Position from placed receivers: two rooms side by side (x < 4 = left, else right).
    let room_at = |_: &str, x: f64, _: f64| Some(if x < 4.0 { "left".to_owned() } else { "right".to_owned() });
    let recv = HashMap::from([
        ("l".to_owned(), loc("left", "g", 1.0, 1.0)),
        ("r".to_owned(), loc("right", "g", 7.0, 1.0)),
        ("r2".to_owned(), loc("right", "g", 7.0, 3.0)),
    ]);
    let g = placement::guess(&[obs("l", -70.0), obs("r", -52.0), obs("r2", -55.0)], &recv, &[], &room_at).unwrap();
    assert_eq!((g.area.as_str(), g.method), ("right", "position"), "{g:?}");
    // Measured distances (FTM) win over RSSI.
    let ranged = [
        Obs { receiver: "l".into(), rssi: -60.0, distance_m: Some(1.0) },
        Obs { receiver: "r".into(), rssi: -58.0, distance_m: Some(6.0) },
        Obs { receiver: "r2".into(), rssi: -59.0, distance_m: Some(6.5) },
    ];
    let g = placement::guess(&ranged, &recv, &[], &room_at).unwrap();
    assert_eq!(g.area, "left", "{g:?}");
    assert!(g.text.contains("measured"));

    // Fingerprints: devices with a known room.
    let fp =
        |area: &str, l: f64, r: f64, r2: f64| Fingerprint { area: area.into(), rssi: [("l".to_owned(), l), ("r".to_owned(), r), ("r2".to_owned(), r2)].into() };
    let fps = vec![fp("left", -50.0, -70.0, -72.0), fp("left", -52.0, -68.0, -70.0), fp("right", -70.0, -50.0, -55.0), fp("right", -72.0, -52.0, -53.0)];
    let recv_nopos = HashMap::from([
        ("l".to_owned(), ReceiverLoc { area: "left".into(), floor: None, x: None, y: None }),
        ("r".to_owned(), ReceiverLoc { area: "right".into(), floor: None, x: None, y: None }),
        ("r2".to_owned(), ReceiverLoc { area: "right".into(), floor: None, x: None, y: None }),
    ]);
    let g = placement::guess(&[obs("l", -51.0), obs("r", -69.0), obs("r2", -71.0)], &recv_nopos, &fps, &none).unwrap();
    assert_eq!((g.area.as_str(), g.method), ("left", "fingerprint"), "{g:?}");
    assert!(g.confidence > 0.7);
}

/// Simulated demo residents (an hour, 2 s samples): occupancy follows them,
/// noise spikes never flip an empty room.
#[test]
fn demo_simulation_tracks_residents() {
    let p = Params::default();
    let areas: Vec<&str> = super::demo::NODES.iter().map(|n| n.0).collect();
    let mut nodes: Vec<Node> = (0..areas.len()).map(|_| Node::default()).collect();
    let mut occ = vec![false; areas.len()];
    let start: u64 = 1_800_000_000;
    let (mut agree, mut total, mut false_on) = (0usize, 0usize, 0usize);
    for k in 0..1800u64 {
        let t = start + k * 2;
        let now = Utc.timestamp_opt(t as i64, 0).unwrap();
        for (i, a) in areas.iter().enumerate() {
            let s = super::demo::score(a, t, i);
            nodes[i].sample(&p, s, now, !occ[i]);
            let evs: Vec<Evidence> = nodes[i].evidence(&p, now).map(|e| ev(Kind::Csi, e.weight)).into_iter().collect();
            let was = occ[i];
            occ[i] = engine::decide(&evs, occ[i], &p).0;
            if k < 150 {
                continue; // warm-up: auto baseline
            }
            let slot = t / 180;
            let truth = (0..2).any(|w| super::demo::spot(w, slot) == *a);
            // Grace for the hold time after people leave.
            let left_recently = (0..2).any(|w| super::demo::spot(w, (t - p.hold_s as u64 - 10) / 180) == *a);
            if occ[i] == truth || (occ[i] && left_recently) {
                agree += 1;
            }
            total += 1;
            if occ[i] && !was && !truth && !left_recently {
                false_on += 1;
            }
        }
    }
    let acc = agree as f64 / total as f64;
    eprintln!("demo occupancy accuracy {acc:.3}, false switch-ons {false_on}");
    assert!(acc > 0.9, "accuracy {acc}");
    assert!(false_on <= 2, "false switch-ons {false_on}");
}

// ------------------------------------------------------------------ hub level

fn esphome_node(h: &Arc<crate::core::Hub>, name: &str, area: &str) -> (String, String) {
    let dev = crate::core::registry::Device {
        id: format!("esphome_{}", crate::core::slugify(name)),
        name: name.into(),
        platform: "esphome".into(),
        ..Default::default()
    };
    let dev = h.registry.upsert_device(dev);
    let score = h.register_entity("esphome", Some(&format!("{name}:movement")), "sensor", &format!("{name} Movement"), Some(dev.id.clone()), Some(area), None);
    let motion = h.register_entity("esphome", Some(&format!("{name}:motion")), "binary_sensor", &format!("{name} Motion"), Some(dev.id), Some(area), None);
    h.set_state(&score, "0.02", Default::default(), Context::new());
    h.set_state(&motion, "off", json!({"device_class": "motion"}).as_object().cloned().unwrap(), Context::new());
    (score, motion)
}

#[tokio::test]
async fn a_board_can_stop_and_resume_and_move() {
    let (h, _d) = hub();
    let rt = Runtime::new(h.clone());
    let (score, _) = esphome_node(&h, "Kitchen CSI", "Kitchen");
    let device = "esphome_kitchen_csi";
    assert_eq!(rt.adopt_discovered(), ["kitchen_csi"]);

    rt.ignore_device(device);
    rt.ignore_device(device);
    assert!(rt.config().nodes.is_empty());
    assert_eq!(rt.config().ignored, [score], "listed once");
    assert!(rt.adopt_discovered().is_empty(), "not taken back by itself");

    rt.allow_device(device);
    assert_eq!(rt.adopt_discovered(), ["kitchen_csi"]);

    rt.update_config(|c| {
        c.nodes[0].room = Some("office".into());
        Ok(())
    })
    .unwrap();
    rt.follow_device_room(device);
    assert_eq!(rt.node_area(&rt.config().nodes[0]), (Some("kitchen".into()), "device area"));
}

#[tokio::test]
async fn hub_flow_adopt_detect_explain_calibrate() {
    let (h, _d) = hub();
    let rt = Runtime::new(h.clone());
    let mut ctx = crate::integrations::SetupCtx::new(h.clone(), crate::integrations::helpers_ext::testutil::entry("wifi_sensing", "wifi_sensing", json!({})));
    super::services::register(&mut ctx, &rt);
    let (score, _motion) = esphome_node(&h, "Kitchen CSI", "Kitchen");
    let now = Utc::now();
    rt.tick(now);
    let list = call(&h, "wifi_sensing", "list_nodes", json!({})).await.unwrap().response;
    assert_eq!(list["nodes"][0]["id"], "kitchen_csi", "{list}");
    assert_eq!(list["nodes"][0]["area"], "kitchen");
    assert_eq!(list["nodes"][0]["score_entity"], score);
    // Quiet → empty room entity exists.
    for i in 0..30 {
        rt.feed_score("kitchen_csi", quiet(i), now + Duration::seconds(i));
    }
    rt.evaluate(now + Duration::seconds(30));
    assert_eq!(state(&h, "binary_sensor.kitchen_occupancy"), "off");
    assert_eq!(attr(&h, "binary_sensor.kitchen_occupancy", "device_class"), "occupancy");
    // Sustained motion → occupied with explanation.
    for i in 30..40 {
        rt.feed_score("kitchen_csi", 0.3, now + Duration::seconds(i));
    }
    rt.evaluate(now + Duration::seconds(40));
    assert_eq!(state(&h, "binary_sensor.kitchen_occupancy"), "on");
    assert!(h.states.get("sensor.kitchen_motion_score").and_then(|s| s.as_f64()).unwrap() >= 50.0);
    let pr = call(&h, "wifi_sensing", "presence", json!({"room": "Kitchen"})).await.unwrap().response;
    let why = pr["rooms"][0]["why"].as_str().unwrap();
    assert!(why.contains("occupied") && why.contains("Kitchen CSI"), "{why}");
    // Learning picks the room entity up as occupancy evidence (device_class + area).
    let e = h.registry.entity("binary_sensor.kitchen_occupancy").unwrap();
    assert_eq!(e.area_id.as_deref(), Some("kitchen"));
    // Guided calibration through the service.
    let r = call(&h, "wifi_sensing", "calibrate", json!({"node": "Kitchen CSI", "seconds": 10})).await.unwrap().response;
    assert!(r["message"].as_str().unwrap().contains("empty"), "{r}");
    let until: DateTime<Utc> = serde_json::from_value(r["until"].clone()).unwrap();
    for i in 0..=12 {
        rt.feed_score("kitchen_csi", quiet(i), until - Duration::seconds(12) + Duration::seconds(i));
    }
    let list = call(&h, "wifi_sensing", "list_nodes", json!({})).await.unwrap().response;
    assert_eq!(list["nodes"][0]["calibrated"], true, "{list}");
    // Room reassignment by name.
    h.registry.create_area("Office", None, None);
    call(&h, "wifi_sensing", "set_room", json!({"node": "kitchen_csi", "room": "Office"})).await.unwrap();
    rt.evaluate(Utc::now());
    assert_eq!(state(&h, "binary_sensor.kitchen_occupancy"), "unavailable");
    assert!(h.states.get("binary_sensor.office_occupancy").is_some());
    // Settings validation.
    assert!(call(&h, "wifi_sensing", "set_settings", json!({"nope": 1})).await.is_err());
    call(&h, "wifi_sensing", "set_settings", json!({"hold_s": 60, "auto_adopt": false})).await.unwrap();
    assert_eq!(rt.params().hold_s, 60.0);
}

#[tokio::test]
async fn mqtt_nodes_and_rssi() {
    let (h, _d) = hub();
    let rt = Runtime::new(h.clone());
    h.registry.create_area("Garage", None, None);
    let now = Utc::now();
    rt.on_mqtt_csi("alfred/csi/garage-node", r#"{"score":0.02,"room":"Garage"}"#, now);
    let c = rt.config();
    assert_eq!(c.nodes[0].id, "garage_node");
    assert!(c.nodes[0].mqtt);
    assert_eq!(c.nodes[0].room.as_deref(), Some("garage"));
    for i in 1..20 {
        rt.on_mqtt_csi("alfred/csi/garage-node", &format!("{}", if i > 10 { 0.4 } else { 0.02 }), now + Duration::seconds(i));
    }
    rt.evaluate(now + Duration::seconds(20));
    assert_eq!(state(&h, "binary_sensor.garage_occupancy"), "on");
    // RSSI over MQTT for a device known by MAC.
    h.registry.upsert_device(crate::core::registry::Device {
        id: "ble_x".into(),
        name: "Thermo".into(),
        identifiers: vec!["A4:C1:38:00:11:22".into()],
        ..Default::default()
    });
    rt.on_mqtt_rssi("alfred/rssi/garage_node", r#"[{"address":"a4c138001122","rssi":-48},{"address":"ff:ff:ff:ff:ff:ff","rssi":-50}]"#, now);
    assert!(rt.live.lock().rssi.contains_key("ble_x"));
    assert_eq!(rt.live.lock().rssi.len(), 1);
}

#[tokio::test]
async fn placement_flow_with_confirmation_gate() {
    let (h, _d) = hub();
    crate::house::seed_demo(&h);
    let rt = Runtime::new(h.clone());
    let mut ctx = crate::integrations::SetupCtx::new(h.clone(), crate::integrations::helpers_ext::testutil::entry("wifi_sensing", "wifi_sensing", json!({})));
    super::services::register(&mut ctx, &rt);
    // Two receivers in known rooms, a device nobody placed.
    call(&h, "wifi_sensing", "set_receiver", json!({"receiver": "proxy_bed2", "room": "Bedroom 2"})).await.unwrap();
    call(&h, "wifi_sensing", "set_receiver", json!({"receiver": "proxy_master", "room": "master"})).await.unwrap();
    h.registry.upsert_device(crate::core::registry::Device { id: "thermo".into(), name: "Desk Thermometer".into(), ..Default::default() });
    let e = h.register_entity("test", Some("thermo_t"), "sensor", "Desk Thermometer Temperature", Some("thermo".into()), None, None);
    h.set_state(&e, "21", json!({"device_class": "temperature"}).as_object().cloned().unwrap(), Context::new());
    call(&h, "wifi_sensing", "report_rssi", json!({"receiver": "proxy_bed2", "device": e, "rssi": -49})).await.unwrap();
    call(&h, "wifi_sensing", "report_rssi", json!({"receiver": "proxy_master", "device": "thermo", "rssi": -77})).await.unwrap();
    let p = call(&h, "wifi_sensing", "propose_placements", json!({})).await.unwrap().response;
    let prop = &p["proposals"][0];
    assert_eq!((prop["key"].as_str(), prop["area"].as_str()), (Some("thermo"), Some("bed2")), "{p}");
    assert!(prop["confidence"].as_f64().unwrap() > 0.7);
    // Nothing moved yet.
    assert!(h.registry.device("thermo").unwrap().area_id.is_none());
    // Agents need the user's confirmation; non-admins may not.
    assert!(crate::ai::ai_sensitive_action("wifi_sensing", "accept_placement", &[]));
    assert!(!crate::ai::ai_sensitive_action("wifi_sensing", "propose_placements", &[]));
    assert!(crate::auth::perm::service_admin_only(&h, "wifi_sensing", "accept_placement"));
    assert!(!crate::auth::perm::service_admin_only(&h, "wifi_sensing", "presence"));
    // Accept (as the confirmed call would) → area + house placement.
    let r = call(&h, "wifi_sensing", "accept_placement", json!({"device": "thermo"})).await.unwrap().response;
    assert_eq!(r["area"], "bed2", "{r}");
    assert_eq!(h.registry.device("thermo").unwrap().area_id.as_deref(), Some("bed2"));
    let plan = crate::house::load(&h).unwrap();
    assert!(plan.placements.iter().any(|x| x.entity_id == e), "placed on the plan");
    // Placed now: no longer proposed. Reject keeps others away.
    let p = call(&h, "wifi_sensing", "propose_placements", json!({})).await.unwrap().response;
    assert!(p["proposals"].as_array().unwrap().is_empty(), "{p}");
    call(&h, "wifi_sensing", "reject_placement", json!({"device": "other"})).await.unwrap();
    assert!(rt.config().dismissed.contains(&"other".to_owned()));
}

#[test]
fn heating_hook_names_and_vacancy() {
    use crate::integrations::heating::config::ZoneCfg;
    let z = ZoneCfg { id: "living".into(), area_id: Some("living".into()), ..Default::default() };
    assert_eq!(z.occupancy(), Some(("binary_sensor.living_occupancy".into(), false)));
    let z2 = ZoneCfg { occupancy_entity: Some("binary_sensor.fp2".into()), ..z.clone() };
    assert_eq!(z2.occupancy(), Some(("binary_sensor.fp2".into(), true)));
    let (h, _d) = hub();
    h.set_state("binary_sensor.living_occupancy", "off", json!({"sleep_room": false}).as_object().cloned().unwrap(), Context::new());
    let (s, sleep) = crate::integrations::heating::runtime::vacant_for(&h, "binary_sensor.living_occupancy", Utc::now() + Duration::minutes(25)).unwrap();
    assert!(s >= 25.0 * 60.0 - 2.0 && !sleep);
    h.set_state("binary_sensor.living_occupancy", "on", Default::default(), Context::new());
    assert!(crate::integrations::heating::runtime::vacant_for(&h, "binary_sensor.living_occupancy", Utc::now()).is_none());
}

/// Demo end to end: the demo integration creates nodes, wifi_sensing adopts
/// them, rooms on the demo house plan get occupancy entities.
#[tokio::test]
async fn demo_nodes_are_adopted_and_mapped_to_rooms() {
    let (h, _d) = hub();
    let mut demo_ctx = crate::integrations::helpers_ext::testutil::setup(&h, &crate::integrations::demo::Demo, "demo", "demo", json!({})).await.unwrap();
    let rt = Runtime::new(h.clone());
    rt.tick(Utc::now());
    let c = rt.config();
    assert_eq!(c.nodes.len(), 5, "{:?}", c.nodes.iter().map(|n| &n.id).collect::<Vec<_>>());
    let living = c.node("living_csi_node").unwrap().clone();
    assert_eq!(rt.node_area(&living), (Some("living".into()), "house plan"));
    let recv = rt.receivers();
    assert_eq!(recv.get("master_bedroom_csi_node").map(|r| r.area.as_str()), Some("master"));
    assert!(recv.get("master_bedroom_csi_node").unwrap().x.is_some());
    rt.evaluate(Utc::now());
    for a in ["living", "corridor", "master", "bed2", "bed4"] {
        assert!(h.states.get(&format!("binary_sensor.{a}_occupancy")).is_some(), "{a}");
    }
    assert_eq!(attr(&h, "binary_sensor.master_occupancy", "sleep_room"), true);
    assert_eq!(attr(&h, "binary_sensor.living_occupancy", "sleep_room"), false);
    // Simulated BLE strengths → proposals for the two unplaced demo devices.
    let now = Utc::now();
    for (dev, truth) in [("demo_ble_desk_thermo", ("bed2", "first", 6.2, 2.4)), ("demo_ble_plant", ("living", "ground", 1.4, 11.2))] {
        for (a, n, f, x, y) in super::demo::NODES {
            let d: f64 = ((truth.2 - x).powi(2) + (truth.3 - y).powi(2)).sqrt().max(0.5);
            let r = -42.0 - 22.0 * d.log10() - if truth.1 != f { 14.0 } else { 0.0 } - if truth.0 != a { 6.0 } else { 0.0 };
            rt.observe(dev, Obs { receiver: crate::core::slugify(&format!("{n} CSI Node")), rssi: r, distance_m: None }, now);
        }
    }
    let props = rt.propose(false);
    let by: HashMap<&str, &str> = props.iter().map(|p| (p.key.as_str(), p.area.as_str())).collect();
    assert_eq!(by.get("demo_ble_desk_thermo"), Some(&"bed2"), "{props:?}");
    assert_eq!(by.get("demo_ble_plant"), Some(&"living"), "{props:?}");
    crate::integrations::helpers_ext::testutil::stop(std::mem::replace(
        &mut demo_ctx,
        crate::integrations::SetupCtx::new(h.clone(), crate::integrations::helpers_ext::testutil::entry("demo", "x", json!({}))),
    ));
}

/// State-changed events of node entities reach the engine; power jumps are noted.
#[tokio::test]
async fn bus_events_feed_nodes() {
    let (h, _d) = hub();
    let rt = Runtime::new(h.clone());
    esphome_node(&h, "Hall CSI", "Hall");
    rt.tick(Utc::now());
    let ev = |id: &str, old: serde_json::Value, new: serde_json::Value| {
        crate::core::Event::new(crate::core::EVENT_STATE_CHANGED, json!({"entity_id": id, "old_state": old, "new_state": new}), Context::new())
    };
    rt.on_event(&ev("sensor.hall_csi_movement", json!(null), json!({"state": "0.021"})));
    rt.on_event(&ev("binary_sensor.hall_csi_motion", json!(null), json!({"state": "on"})));
    let n = rt.live.lock().nodes.get("hall_csi").cloned().unwrap();
    assert_eq!((n.last_score, n.device_motion), (Some(0.021), Some(true)));
    rt.on_event(&ev(
        "sensor.kettle",
        json!({"state": "0", "attributes": {"unit_of_measurement": "W"}}),
        json!({"state": "1800", "attributes": {"unit_of_measurement": "W"}}),
    ));
    rt.on_event(&ev(
        "sensor.kettle",
        json!({"state": "1800", "attributes": {"unit_of_measurement": "W"}}),
        json!({"state": "1801", "attributes": {"unit_of_measurement": "W"}}),
    ));
    let view = rt.node_view(&rt.config().nodes[0], Utc::now());
    assert_eq!(view["status"], "quiet");
}
