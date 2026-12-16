//! Demo: simulated ESPectre CSI nodes in five rooms of the demo house, two
//! residents walking around (so occupancy changes realistically on the 3D
//! home), occasional noise spikes, and simulated Bluetooth signal strengths
//! for two devices without a place (placement proposals). Called from
//! `integrations/demo.rs`. The nodes look exactly like real ESPHome ones
//! (`sensor.<node>_movement` + `binary_sensor.<node>_motion`), so the
//! normal discovery path adopts them.

use super::placement::Obs;
use crate::core::registry::Device;
use crate::core::{Context, Hub};
use crate::integrations::SetupCtx;
use chrono::Utc;
use serde_json::{json, Value};
use std::sync::Arc;

/// (area, node name prefix, floor, x, y) — positions match the demo house plan placements.
pub const NODES: [(&str, &str, &str, f64, f64); 5] = [
    ("living", "Living", "ground", 7.6, 7.0),
    ("corridor", "Corridor", "ground", 2.5, 5.2),
    ("master", "Master Bedroom", "first", 4.2, 1.6),
    ("bed2", "Bedroom 2", "first", 7.7, 4.0),
    ("bed4", "Bedroom 4", "first", 7.7, 11.6),
];

/// Where residents can be (rooms without a node, and "out", included).
const SPOTS: [&str; 11] = ["living", "living", "living", "corridor", "master", "bed2", "bed4", "bath2", "wc", "out", "living"];

/// Devices with a known place (fingerprints) and two without (to be proposed): (entity, area, floor, x, y).
const KNOWN: [(&str, &str, &str, f64, f64); 5] = [
    ("sensor.master_bedroom_temperature", "master", "first", 3.8, 2.0),
    ("sensor.bedroom_2_temperature", "bed2", "first", 5.0, 4.8),
    ("sensor.bedroom_4_temperature", "bed4", "first", 5.0, 7.4),
    ("sensor.living_air_temperature", "living", "ground", 5.0, 7.0),
    ("sensor.corridor_temperature", "corridor", "ground", 4.9, 5.6),
];

/// (area, floor, x, y) of something in the demo house.
type Spot = (&'static str, &'static str, f64, f64);
/// (index, area, score entity, motion entity) of a simulated node.
type SimNode = (usize, String, String, String);

fn hash(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn unit(x: u64) -> f64 {
    (hash(x) % 10_000) as f64 / 10_000.0
}

/// Where resident `who` is during 3-minute slot `slot`.
pub fn spot(who: u64, slot: u64) -> &'static str {
    SPOTS[(hash(slot.wrapping_mul(31).wrapping_add(who * 7919)) % SPOTS.len() as u64) as usize]
}

/// Simulated motion score of the node in `area` at second `t`.
pub fn score(area: &str, t: u64, node: usize) -> f64 {
    let slot = t / 180;
    let here = (0..2).filter(|w| spot(*w, slot) == area).count();
    let noise = (unit(t * 13 + node as u64) - 0.5) * 0.012;
    let base = 0.02 + 0.004 * node as f64;
    if here > 0 {
        // Moving most of the time, still now and then (reading, sleeping).
        let moving = unit(t / 6 * 101 + node as u64 * 3) < 0.75;
        if moving {
            return base + 0.1 + 0.35 * unit(t * 7 + node as u64) + 0.08 * (here as f64 - 1.0);
        }
        return base + noise.abs();
    }
    // A rare one-sample spike (fan, curtain, microwave) that must not flip the room.
    if hash(t / 2 * 977 + node as u64) % 120 == 0 {
        return base + 0.22;
    }
    (base + noise).max(0.0)
}

fn rssi(from: Spot, to: Spot, t: u64, salt: u64) -> f64 {
    let d = ((from.2 - to.2).powi(2) + (from.3 - to.3).powi(2)).sqrt().max(0.5);
    let floor = if from.1 != to.1 { 14.0 } else { 0.0 };
    let wall = if from.0 != to.0 { 6.0 } else { 0.0 };
    (-42.0 - 22.0 * d.log10() - floor - wall + (unit(t / 30 * 17 + salt) - 0.5) * 4.0).round()
}

fn attrs(v: Value) -> crate::core::Attributes {
    v.as_object().cloned().unwrap_or_default()
}

pub fn setup(ctx: &mut SetupCtx) {
    let hub = ctx.hub.clone();
    let mut nodes = vec![];
    for (i, (area, name, ..)) in NODES.iter().enumerate() {
        let dev = Device {
            id: format!("demo_csi_{area}"),
            name: format!("{name} CSI Node"),
            manufacturer: Some("Espressif".into()),
            model: Some("ESP32-C6 · ESPectre".into()),
            ..Default::default()
        };
        let score = ctx.add_entity(&format!("csi_{area}_movement"), "sensor", &format!("{name} CSI Movement"), Some(dev.clone()), Some(area), None);
        let motion = ctx.add_entity(&format!("csi_{area}_motion"), "binary_sensor", &format!("{name} CSI Motion"), Some(dev), Some(area), None);
        hub.set_state(
            &score,
            "0.02",
            attrs(json!({"friendly_name": format!("{name} CSI Movement"), "state_class": "measurement", "icon": "mdi:wifi"})),
            Context::new(),
        );
        hub.set_state(&motion, "off", attrs(json!({"friendly_name": format!("{name} CSI Motion"), "device_class": "motion"})), Context::new());
        nodes.push((i, area.to_string(), score, motion));
    }
    // Two devices nobody placed yet (a BLE thermometer upstairs, a plant sensor in the living room).
    let unplaced = [
        ("desk_thermo", "Desk Thermometer", "sensor", "21.4", json!({"unit_of_measurement": "°C", "device_class": "temperature"}), ("bed2", "first", 6.2, 2.4)),
        ("plant", "Plant Sensor", "sensor", "38", json!({"unit_of_measurement": "%", "device_class": "moisture"}), ("living", "ground", 1.4, 11.2)),
    ];
    let mut targets = vec![];
    for (uid, name, domain, st, a, truth) in unplaced {
        let dev = Device {
            id: format!("demo_ble_{uid}"),
            name: name.into(),
            manufacturer: Some("Xiaomi".into()),
            model: Some("BLE sensor".into()),
            identifiers: vec![],
            ..Default::default()
        };
        let id = ctx.add_entity(&format!("ble_{uid}"), domain, name, Some(dev), None, None);
        let mut at = attrs(a);
        at.insert("friendly_name".into(), json!(name));
        hub.set_state(&id, st, at, Context::new());
        targets.push((format!("demo_ble_{uid}"), truth));
    }
    ctx.spawn(feed(hub, nodes, targets));
}

async fn feed(hub: Arc<Hub>, nodes: Vec<SimNode>, targets: Vec<(String, Spot)>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
    let mut last_rssi = 0u64;
    loop {
        tick.tick().await;
        let t = Utc::now().timestamp().max(0) as u64;
        for (i, area, score_id, motion_id) in &nodes {
            let s = score(area, t, *i);
            if let Some(cur) = hub.states.get(score_id) {
                hub.set_state(score_id, &format!("{s:.3}"), cur.attributes, Context::new());
            }
            if let Some(cur) = hub.states.get(motion_id) {
                hub.set_state(motion_id, if s > 0.1 { "on" } else { "off" }, cur.attributes, Context::new());
            }
        }
        // Bluetooth signal strengths every 30 s (each CSI node doubles as a BLE proxy).
        if t >= last_rssi + 30 {
            last_rssi = t;
            let Some(rt) = super::runtime() else { continue };
            let now = Utc::now();
            let receivers: Vec<(String, Spot)> =
                NODES.iter().map(|(a, n, f, x, y)| (crate::core::slugify(&format!("{n} CSI Node")), (*a, *f, *x, *y))).collect();
            let subjects = KNOWN.iter().map(|(e, a, f, x, y)| (e.to_string(), (*a, *f, *x, *y))).chain(targets.iter().cloned());
            for (k, (key, truth)) in subjects.enumerate() {
                for (j, (rid, loc)) in receivers.iter().enumerate() {
                    let r = rssi(truth, *loc, t, (k * 10 + j) as u64);
                    if r > -95.0 {
                        rt.observe(&key, Obs { receiver: rid.clone(), rssi: r, distance_m: None }, now);
                    }
                }
            }
        }
    }
}
