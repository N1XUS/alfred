//! Heating zones vs the house plan (`heating.check_plan`, `heating.match_rooms`).
//!
//! The house view shows a room's heating when the zone and the room share an area, or when one
//! of the plan's radiators / heated floors is linked to a valve of the zone. A zone with neither
//! heats, but nothing on the plan shows it (a new plan, a renamed room, demo heating).

use super::config::{HouseConfig, ZoneCfg};
use super::runtime::zone_entity;
use crate::core::Hub;
use crate::house::model::HousePlan;
use anyhow::{anyhow, bail, ensure, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// A zone the plan does not show.
pub struct OffPlan {
    pub id: String,
    pub name: String,
    pub area_id: Option<String>,
    /// Every device of the zone comes from the demo house.
    pub demo: bool,
    /// Room id with a similar name that no other zone has.
    pub suggested_room: Option<String>,
}

fn room_areas(plan: &HousePlan) -> HashSet<&str> {
    plan.rooms().filter_map(|(_, r)| r.area_id.as_deref()).collect()
}

/// Entities linked to the plan's emitters.
fn linked(plan: &HousePlan) -> HashSet<&str> {
    plan.floors.iter().flat_map(|f| &f.emitters).flat_map(|e| e.entity_id.iter().chain(&e.extra_valves)).map(String::as_str).collect()
}

fn is_demo(hub: &Hub, z: &ZoneCfg) -> bool {
    let mut ids = z.emitters.iter().flat_map(|e| e.entities()).chain(z.sensors.iter().map(|s| s.entity_id.as_str())).peekable();
    ids.peek().is_some() && ids.all(|id| hub.registry.entity(id).is_some_and(|r| r.platform == "demo"))
}

/// Words of a name or id: lower case, letters and digits apart ("hall2" = "Hall 2").
fn words(s: &str) -> BTreeSet<String> {
    let mut out: Vec<String> = vec![String::new()];
    let mut digit = None;
    for c in s.to_lowercase().chars() {
        if !c.is_alphanumeric() {
            out.push(String::new());
            digit = None;
            continue;
        }
        if digit.is_some_and(|d| d != c.is_numeric()) {
            out.push(String::new());
        }
        digit = Some(c.is_numeric());
        out.last_mut().expect("never empty").push(c);
    }
    out.into_iter().filter(|w| !w.is_empty() && !matches!(w.as_str(), "room" | "floor" | "the" | "and")).collect()
}

/// 0..1: shared words of two names; a shared number alone is no match.
fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (words(a), words(b));
    let shared: Vec<&String> = a.intersection(&b).collect();
    if !shared.iter().any(|w| w.chars().any(char::is_alphabetic)) {
        return 0.0;
    }
    shared.len() as f64 / a.union(&b).count() as f64
}

/// Zones the plan does not show, each with a likely room.
pub fn off_plan(hub: &Hub, cfg: &HouseConfig, plan: &HousePlan) -> Vec<OffPlan> {
    let areas = room_areas(plan);
    let linked = linked(plan);
    let missing: Vec<&ZoneCfg> = cfg
        .zones
        .iter()
        .filter(|z| {
            let by_area = z.area_id.as_deref().is_some_and(|a| areas.contains(a));
            let by_valve = linked.contains(zone_entity(&z.id).as_str()) || z.emitters.iter().flat_map(|e| e.entities()).any(|id| linked.contains(id));
            !by_area && !by_valve
        })
        .collect();
    let taken: HashSet<&str> = cfg.zones.iter().filter_map(|z| z.area_id.as_deref()).collect();
    let mut pairs: Vec<(f64, usize, &str, &str)> = vec![];
    for (i, z) in missing.iter().enumerate() {
        for (_, r) in plan.rooms() {
            let Some(area) = r.area_id.as_deref().filter(|a| !taken.contains(a)) else { continue };
            let score = [&z.name, &z.id].iter().flat_map(|a| [r.name.as_str(), r.id.as_str(), area].map(|b| similarity(a, b))).fold(0.0, f64::max);
            if score >= 0.3 {
                pairs.push((score, i, r.id.as_str(), area));
            }
        }
    }
    // Best names first; a room (and its area) goes to one zone only.
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut rooms: BTreeMap<usize, &str> = BTreeMap::new();
    let mut used: HashSet<&str> = HashSet::new();
    for (_, i, room, area) in pairs {
        if !rooms.contains_key(&i) && used.insert(area) {
            rooms.insert(i, room);
        }
    }
    missing
        .iter()
        .enumerate()
        .map(|(i, z)| OffPlan {
            id: z.id.clone(),
            name: if z.name.is_empty() { z.id.clone() } else { z.name.clone() },
            area_id: z.area_id.clone(),
            demo: is_demo(hub, z),
            suggested_room: rooms.get(&i).map(|r| (*r).to_owned()),
        })
        .collect()
}

/// `heating.check_plan`: which zones the house view cannot show, and what each room has.
pub fn check(hub: &Hub, cfg: &HouseConfig) -> Value {
    let Some(plan) = crate::house::load(hub) else {
        return json!({ "has_plan": false, "off_plan": [], "rooms": [], "hint": "No house plan is saved, so there is nothing to show heating on." });
    };
    let off = off_plan(hub, cfg, &plan);
    let rooms: Vec<Value> = plan
        .rooms()
        .map(|(f, r)| {
            let emitters: Vec<_> = f.emitters.iter().filter(|e| e.room_id.as_deref() == Some(r.id.as_str())).collect();
            let zone = r.area_id.as_ref().and_then(|a| cfg.zones.iter().find(|z| z.area_id.as_ref() == Some(a)));
            let shares: Vec<&str> =
                plan.rooms().filter(|(_, o)| o.id != r.id && o.area_id.is_some() && o.area_id == r.area_id).map(|(_, o)| o.name.as_str()).collect();
            json!({
                "id": r.id, "name": r.name, "floor": f.name, "area_id": r.area_id, "zone": zone.map(|z| &z.id),
                "emitters": emitters.len(), "emitters_without_valve": emitters.iter().filter(|e| e.entity_id.is_none() && e.extra_valves.is_empty()).count(),
                "shares_area_with": shares,
            })
        })
        .collect();
    json!({
        "has_plan": true,
        "off_plan": off.iter().map(|z| json!({
            "zone": z.id, "name": z.name, "entity_id": zone_entity(&z.id), "area_id": z.area_id, "demo": z.demo, "suggested_room": z.suggested_room,
        })).collect::<Vec<_>>(),
        "rooms": rooms,
        "hint": "The house view shows a room's heating when its zone has the room's area, or when a radiator / heated floor there is linked to a valve (house.move_emitter entity_id). off_plan zones heat but show nowhere: agree on the rooms with the user, then heating.match_rooms. demo: true = simulated devices of the Demo house integration, not real heating. A room with emitters, no zone and no valves always looks off. Rooms that share an area show the same heating and temperature: give one its own area with house.update_room area_id.",
    })
}

/// `heating.match_rooms`: point zones at the areas of plan rooms (`room`), or set / clear an area
/// (`area_id`, null clears). Returns the new config and the matches that put the old areas back.
pub fn match_rooms(hub: &Hub, mut cfg: HouseConfig, matches: &[Value]) -> Result<(HouseConfig, Value)> {
    ensure!(!matches.is_empty(), "matches required: [{{zone, room}}]");
    let plan = crate::house::load(hub);
    let mut undo = vec![];
    let mut done = vec![];
    let mut touched = BTreeSet::new();
    for m in matches {
        let q = m["zone"].as_str().ok_or_else(|| anyhow!("each match needs a zone"))?;
        let known = cfg.zones.iter().map(|z| z.id.clone()).collect::<Vec<_>>().join(", ");
        let z = cfg
            .zones
            .iter_mut()
            .find(|z| z.id == q || z.name.eq_ignore_ascii_case(q) || zone_entity(&z.id) == q)
            .ok_or_else(|| anyhow!("unknown zone '{q}' (one of: {known})"))?;
        ensure!(touched.insert(z.id.clone()), "zone '{}' is listed twice", z.id);
        let area = match (m["room"].as_str(), m.get("area_id")) {
            (Some(room), _) => {
                let plan = plan.as_ref().ok_or_else(|| anyhow!("no house plan saved yet"))?;
                let (fi, ri) = crate::house::edit::find_room(plan, room).ok_or_else(|| anyhow!("unknown room '{room}' (see heating.check_plan)"))?;
                let r = &plan.floors[fi].rooms[ri];
                Some(r.area_id.clone().ok_or_else(|| anyhow!("room '{}' has no area: set one with house.update_room area_id", r.name))?)
            }
            (None, Some(Value::Null)) => None,
            (None, Some(Value::String(a))) if !a.is_empty() => Some(a.clone()),
            _ => bail!("zone '{q}' needs a room"),
        };
        undo.push(json!({ "zone": z.id, "area_id": z.area_id }));
        done.push(json!({ "zone": z.id, "name": z.name, "area_id": area }));
        z.area_id = area;
    }
    // The view shows one zone per area: a second one there would stay hidden.
    for z in cfg.zones.iter().filter(|z| touched.contains(&z.id) && z.area_id.is_some()) {
        if let Some(o) = cfg.zones.iter().find(|o| o.id != z.id && o.area_id == z.area_id) {
            bail!("zones '{}' and '{}' would both be in area '{}': match each to a different room", z.name, o.name, z.area_id.as_deref().unwrap_or_default());
        }
    }
    Ok((cfg, json!({ "matched": done, "undo": { "matches": undo } })))
}

#[cfg(test)]
mod tests {
    use super::super::config::{EmitterCfg, SensorCfg};
    use super::*;
    use crate::core::Context;
    use crate::integrations::helpers_ext::testutil::hub;

    fn zone(id: &str, name: &str, area: &str) -> ZoneCfg {
        ZoneCfg { id: id.into(), name: name.into(), area_id: Some(area.into()), ..Default::default() }
    }

    /// A saved plan: Kitchen, Utility room, Hall 2 (areas made from the names).
    fn save_plan(h: &Hub) {
        let room = |id: &str, name: &str, x: f64| json!({"id": id, "name": name, "polygon": [[x, 0.0], [x + 4.0, 0.0], [x + 4.0, 4.0], [x, 4.0]]});
        let plan = serde_json::from_value(json!({"floors": [{"id": "g", "name": "Ground", "level": 0, "height_m": 2.6,
            "rooms": [room("kitchen", "Kitchen", 0.0), room("utility_room", "Utility room", 4.0), room("room_x", "Hall 2", 8.0)],
            "emitters": [{"id": "rad", "kind": "radiator", "room_id": "kitchen", "at": [1.0, 0.1]}]}]}))
        .unwrap();
        crate::house::save(h, plan, true, Context::new()).unwrap();
    }

    fn cfg() -> HouseConfig {
        HouseConfig {
            zones: vec![
                zone("living", "Living + Kitchen", "living"),
                zone("utility", "Boiler room", "utility"),
                zone("hall2", "Landing", "h2"),
                zone("wc", "WC", "wc"),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn finds_zones_the_plan_does_not_show_and_suggests_rooms() {
        let (h, _d) = hub();
        assert_eq!(check(&h, &cfg())["has_plan"], false);
        save_plan(&h);
        let v = check(&h, &cfg());
        let got: Vec<_> = v["off_plan"].as_array().unwrap().iter().map(|z| (z["zone"].as_str().unwrap(), z["suggested_room"].as_str())).collect();
        assert_eq!(got, [("living", Some("kitchen")), ("utility", Some("utility_room")), ("hall2", Some("room_x")), ("wc", None)]);
        assert_eq!(v["rooms"][0]["emitters_without_valve"], 1);
    }

    #[test]
    fn a_linked_valve_or_a_shared_area_counts_as_shown() {
        let (h, _d) = hub();
        save_plan(&h);
        let mut c = cfg();
        c.zones[0].emitters = vec![EmitterCfg { id: "r".into(), entity_id: Some("climate.trv".into()), ..Default::default() }];
        c.zones[1].area_id = Some("utility_room".into());
        let mut plan = crate::house::load(&h).unwrap();
        plan.floors[0].emitters[0].entity_id = Some("climate.trv".into());
        let off: Vec<String> = off_plan(&h, &c, &plan).into_iter().map(|z| z.id).collect();
        assert_eq!(off, ["hall2", "wc"]);
    }

    #[test]
    fn matching_sets_the_area_and_can_be_put_back() {
        let (h, _d) = hub();
        save_plan(&h);
        let (c, r) = match_rooms(&h, cfg(), &[json!({"zone": "living", "room": "kitchen"})]).unwrap();
        assert_eq!(c.zones[0].area_id.as_deref(), Some("kitchen"));
        assert_eq!(check(&h, &c)["off_plan"].as_array().unwrap().len(), 3);
        let (c, _) = match_rooms(&h, c, r["undo"]["matches"].as_array().unwrap()).unwrap();
        assert_eq!(c, cfg());
        let both = [json!({"zone": "living", "room": "kitchen"}), json!({"zone": "wc", "room": "kitchen"})];
        assert!(match_rooms(&h, cfg(), &both).is_err());
        assert!(match_rooms(&h, cfg(), &[json!({"zone": "living", "room": "attic"})]).is_err());
        assert!(match_rooms(&h, cfg(), &[json!({"zone": "living"})]).is_err());
    }

    #[test]
    fn demo_zones_are_told_apart() {
        let (h, _d) = hub();
        let mut z = zone("a", "A", "a");
        assert!(!is_demo(&h, &z));
        h.registry.get_or_create_entity("demo", Some("t"), "sensor.t", None, None);
        z.sensors = vec![SensorCfg { entity_id: "sensor.t".into(), ..Default::default() }];
        assert!(is_demo(&h, &z));
        z.emitters = vec![EmitterCfg { entity_id: Some("climate.real".into()), ..Default::default() }];
        assert!(!is_demo(&h, &z));
    }
}
