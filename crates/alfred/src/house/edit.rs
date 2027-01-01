//! Conversational edits behind the `house.*` services.

use super::geom::{self, Pt};
use super::model::*;
use super::{derive, load, save};
use crate::core::{Context, Hub};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

/// Load (or start) the plan, run an edit, validate and save.
pub fn apply(hub: &Hub, ctx: Context, f: impl FnOnce(&mut HousePlan) -> Result<Value>) -> Result<Value> {
    let mut plan = load(hub).unwrap_or_else(empty_plan);
    let out = f(&mut plan)?;
    let (_, issues) = save(hub, plan, true, ctx)?;
    Ok(json!({ "ok": true, "result": out, "issues": issues }))
}

pub fn empty_plan() -> HousePlan {
    HousePlan {
        version: VERSION,
        floors: vec![Floor { id: "ground".into(), name: "Ground floor".into(), level: 0, height_m: 2.8, ..Default::default() }],
        ..Default::default()
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|x| !x.trim().is_empty())
}
fn n(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(|x| x.as_f64().or_else(|| x.as_str()?.trim().trim_end_matches('m').trim().parse().ok()))
}
fn pt(v: &Value, k: &str) -> Option<Pt> {
    let a = v.get(k)?.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
}
fn poly(v: &Value, k: &str) -> Option<Vec<Pt>> {
    v.get(k)?.as_array()?.iter().map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).collect()
}
/// A list of texts (one text counts as a list of one); None when the key is missing.
fn strings(v: &Value, k: &str) -> Option<Vec<String>> {
    match v.get(k)? {
        Value::Array(a) => Some(a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        Value::String(x) => Some(vec![x.clone()]),
        _ => Some(vec![]),
    }
}
fn norm(x: &str) -> String {
    x.trim().to_lowercase().replace(['-', ' '], "_")
}

/// Floor by id, name or level number ("1", "first", "ground").
pub fn find_floor(plan: &HousePlan, q: &str) -> Option<usize> {
    let k = norm(q);
    plan.floors.iter().position(|f| norm(&f.id) == k || norm(&f.name) == k).or_else(|| {
        let level = match k.as_str() {
            "ground" | "ground_floor" | "groundfloor" | "downstairs" => Some(0),
            "first" | "first_floor" | "upstairs" => Some(1),
            "second" | "second_floor" => Some(2),
            "basement" | "cellar" => Some(-1),
            _ => k.trim_start_matches("floor_").parse::<i32>().ok(),
        }?;
        plan.floors.iter().position(|f| f.level == level)
    })
}

/// (floor index, room index) by id, name or area id.
pub fn find_room(plan: &HousePlan, q: &str) -> Option<(usize, usize)> {
    let k = norm(q);
    for pass in 0..3 {
        for (fi, f) in plan.floors.iter().enumerate() {
            for (ri, r) in f.rooms.iter().enumerate() {
                let hit = match pass {
                    0 => norm(&r.id) == k || norm(&r.name) == k,
                    1 => r.area_id.as_deref().is_some_and(|a| norm(a) == k),
                    _ => norm(&r.name).contains(&k) || (k.len() > 3 && k.contains(&norm(&r.name))),
                };
                if hit {
                    return Some((fi, ri));
                }
            }
        }
    }
    None
}

fn floor_or_first(plan: &HousePlan, v: &Value) -> Result<usize> {
    match s(v, "floor").or_else(|| s(v, "floor_id")) {
        Some(q) => find_floor(plan, q).ok_or_else(|| anyhow!("no floor '{q}'")),
        None if !plan.floors.is_empty() => Ok(0),
        None => bail!("the plan has no floors"),
    }
}

/// Plan direction (unit vector) of a compass side, given the north angle.
pub fn side_dir(north_deg: f64, side: &str) -> Option<Pt> {
    let b = match norm(side).as_str() {
        "n" | "north" | "north_of" => 0.0,
        "e" | "east" | "east_of" => 90.0,
        "s" | "south" | "south_of" => 180.0,
        "w" | "west" | "west_of" => 270.0,
        _ => return None,
    };
    let t = (b - north_deg).to_radians();
    Some([t.sin(), -t.cos()])
}

pub fn set_north(p: &mut HousePlan, v: &Value) -> Result<Value> {
    p.north_deg = n(v, "north_deg").ok_or_else(|| anyhow!("north_deg required"))?;
    Ok(json!({ "north_deg": p.north_deg }))
}

pub fn set_floor(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let q = s(v, "floor").ok_or_else(|| anyhow!("floor required"))?;
    let i = match find_floor(p, q) {
        Some(i) => i,
        None => {
            let level = n(v, "level").map(|l| l as i32).unwrap_or_else(|| p.floors.iter().map(|f| f.level + 1).max().unwrap_or(0));
            p.floors.push(Floor { id: String::new(), name: q.to_owned(), level, height_m: 2.8, ..Default::default() });
            p.floors.len() - 1
        }
    };
    let f = &mut p.floors[i];
    if let Some(x) = s(v, "name") {
        f.name = x.into();
    }
    if let Some(x) = n(v, "level") {
        f.level = x as i32;
    }
    if let Some(x) = n(v, "height_m") {
        f.height_m = x;
    }
    Ok(json!({ "floor": f.name, "level": f.level }))
}

pub fn rect(x: f64, y: f64, w: f64, d: f64) -> Vec<Pt> {
    vec![[x, y], [x + w, y], [x + w, y + d], [x, y + d]]
}

/// Rectangle of `size` next to `reference` on `dir` (snapped to the closest plan axis).
pub fn rect_next_to(reference: &[Pt], dir: Pt, size: Pt, align: &str) -> Vec<Pt> {
    let b = geom::bbox(reference.iter().copied());
    let (w, d) = (size[0], size[1]);
    let horizontal = dir[0].abs() > dir[1].abs();
    let along = |lo: f64, hi: f64, len: f64| match align {
        "center" | "centre" | "middle" => (lo + hi - len) / 2.0,
        "end" => hi - len,
        _ => lo,
    };
    let (x, y) = if horizontal {
        let y = along(b[1], b[3], d);
        if dir[0] > 0.0 {
            (b[2], y)
        } else {
            (b[0] - w, y)
        }
    } else {
        let x = along(b[0], b[2], w);
        if dir[1] < 0.0 {
            (x, b[1] - d)
        } else {
            (x, b[3])
        }
    };
    rect(x, y, w, d)
}

pub fn update_room(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let q = s(v, "room").ok_or_else(|| anyhow!("room required"))?;
    let reference = s(v, "relative_to").map(|r| find_room(p, r).ok_or_else(|| anyhow!("no room '{r}'"))).transpose()?;
    let (fi, ri, created) = match find_room(p, q) {
        Some((fi, ri)) => (fi, ri, false),
        None => {
            let fi = match (s(v, "floor"), reference) {
                (Some(f), _) => find_floor(p, f).ok_or_else(|| anyhow!("no floor '{f}'"))?,
                (None, Some((rf, _))) => rf,
                _ => floor_or_first(p, v)?,
            };
            if poly(v, "polygon").is_none() && v.get("size").is_none() {
                bail!("new room '{q}' needs a polygon or a size");
            }
            p.floors[fi].rooms.push(Room { name: q.to_owned(), polygon: vec![], ..Default::default() });
            (fi, p.floors[fi].rooms.len() - 1, true)
        }
    };
    let ref_poly = reference.map(|(a, b)| p.floors[a].rooms[b].polygon.clone());
    let north = p.north_deg;
    let cur = p.floors[fi].rooms[ri].polygon.clone();
    let new_poly = if let Some(pl) = poly(v, "polygon") {
        Some(pl)
    } else if let Some(size) = pt(v, "size") {
        if size[0] <= 0.0 || size[1] <= 0.0 {
            bail!("size must be positive");
        }
        if let Some(rp) = &ref_poly {
            let side = s(v, "side").ok_or_else(|| anyhow!("side (north/south/east/west) required with relative_to"))?;
            let dir = side_dir(north, side).ok_or_else(|| anyhow!("unknown side '{side}'"))?;
            Some(rect_next_to(rp, dir, size, s(v, "align").unwrap_or("start")))
        } else if let Some(at) = pt(v, "at") {
            Some(rect(at[0], at[1], size[0], size[1]))
        } else if !cur.is_empty() {
            let b = geom::bbox(cur.iter().copied());
            Some(rect(b[0], b[1], size[0], size[1]))
        } else {
            // Place right of everything on the floor.
            let b = geom::bbox(p.floors[fi].rooms.iter().flat_map(|r| r.polygon.iter().copied()));
            Some(rect(b[2], b[1], size[0], size[1]))
        }
    } else if let Some(at) = pt(v, "at") {
        let b = geom::bbox(cur.iter().copied());
        Some(cur.iter().map(|q| [q[0] - b[0] + at[0], q[1] - b[1] + at[1]]).collect())
    } else {
        None
    };
    let r = &mut p.floors[fi].rooms[ri];
    if let Some(pl) = new_poly {
        r.polygon = pl;
    }
    if let Some(x) = s(v, "name") {
        r.name = x.into();
    }
    if let Some(x) = s(v, "kind") {
        r.kind = Some(x.into());
    }
    if let Some(x) = n(v, "ceiling_m") {
        r.ceiling_m = Some(x);
    }
    if let Some(x) = s(v, "area_id") {
        r.area_id = Some(x.into());
    }
    Ok(json!({ "room": r.name, "created": created, "area_m2": (geom::area(&r.polygon) * 100.0).round() / 100.0, "polygon": r.polygon }))
}

pub fn remove(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let id = s(v, "id").or_else(|| s(v, "entity_id")).ok_or_else(|| anyhow!("id required"))?;
    let before = p.placements.len();
    p.placements.retain(|x| x.entity_id != id);
    if p.placements.len() < before {
        return Ok(json!({ "removed": "placement" }));
    }
    if let Some((fi, ri)) =
        find_room(p, id).filter(|(fi, ri)| norm(&p.floors[*fi].rooms[*ri].id) == norm(id) || norm(&p.floors[*fi].rooms[*ri].name) == norm(id))
    {
        let r = p.floors[fi].rooms.remove(ri);
        return Ok(json!({ "removed": "room", "name": r.name }));
    }
    for f in p.floors.iter_mut() {
        let lens = (f.doors.len(), f.windows.len(), f.stairs.len(), f.emitters.len(), f.equipment.len());
        f.doors.retain(|x| x.id != id);
        f.windows.retain(|x| x.id != id);
        f.stairs.retain(|x| x.id != id);
        f.emitters.retain(|x| x.id != id);
        f.equipment.retain(|x| x.id != id);
        if lens != (f.doors.len(), f.windows.len(), f.stairs.len(), f.emitters.len(), f.equipment.len()) {
            return Ok(json!({ "removed": id }));
        }
    }
    if let Some(i) = find_floor(p, id).filter(|i| p.floors[*i].rooms.is_empty()) {
        p.floors.remove(i);
        return Ok(json!({ "removed": "floor" }));
    }
    bail!("nothing called '{id}'")
}

/// Wall of a room facing `side` (exterior first), as (a, b).
fn room_wall(p: &HousePlan, fi: usize, ri: usize, side: &str) -> Result<(Pt, Pt)> {
    let f = &p.floors[fi];
    let r = &f.rooms[ri];
    let tmp = HousePlan { north_deg: p.north_deg, floors: vec![f.clone()], ..Default::default() };
    let d = derive::derive(&tmp);
    let walls: Vec<&derive::Wall> = d.floors[0].walls.iter().filter(|w| w.rooms.contains(&r.id)).collect();
    let want = side_dir(p.north_deg, side);
    let exterior_only = norm(side) == "exterior" || norm(side) == "outer" || norm(side) == "outside";
    let mut best: Option<(f64, &derive::Wall)> = None;
    for w in walls {
        let len = geom::dist(w.a, w.b);
        let normal = if w.rooms[0] == r.id { w.normal } else { [-w.normal[0], -w.normal[1]] };
        let score = match want {
            Some(dv) => geom::dot(normal, dv) * 10.0 + if w.exterior { 1.0 } else { 0.0 } + len * 0.01,
            None if exterior_only => {
                if !w.exterior {
                    continue;
                }
                len
            }
            None => bail!("unknown side '{side}' (north/south/east/west/exterior)"),
        };
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, w));
        }
    }
    best.map(|(_, w)| (w.a, w.b)).ok_or_else(|| anyhow!("'{}' has no {side} wall", r.name))
}

pub fn add_opening(p: &mut HousePlan, v: &Value, window: bool) -> Result<Value> {
    let (fi, at) = if let Some(at) = pt(v, "at") {
        (floor_or_first(p, v)?, at)
    } else if let Some(b) = v.get("between").and_then(Value::as_array) {
        let names: Vec<&str> = b.iter().filter_map(Value::as_str).collect();
        if names.len() != 2 {
            bail!("between needs two rooms");
        }
        let (fa, ra) = find_room(p, names[0]).ok_or_else(|| anyhow!("no room '{}'", names[0]))?;
        let (fb, rb) = find_room(p, names[1]).ok_or_else(|| anyhow!("no room '{}'", names[1]))?;
        if fa != fb {
            bail!("rooms are on different floors");
        }
        let (ida, idb) = (p.floors[fa].rooms[ra].id.clone(), p.floors[fb].rooms[rb].id.clone());
        let tmp = HousePlan { north_deg: p.north_deg, floors: vec![p.floors[fa].clone()], ..Default::default() };
        let d = derive::derive(&tmp);
        let w = d.floors[0]
            .walls
            .iter()
            .filter(|w| !w.exterior && w.rooms.contains(&ida) && w.rooms.contains(&idb))
            .max_by(|a, b| geom::dist(a.a, a.b).total_cmp(&geom::dist(b.a, b.b)))
            .ok_or_else(|| anyhow!("{} and {} share no wall", names[0], names[1]))?;
        (fa, geom::lerp(w.a, w.b, 0.5))
    } else if let Some(room) = s(v, "room") {
        let (fi, ri) = find_room(p, room).ok_or_else(|| anyhow!("no room '{room}'"))?;
        let (a, b) = room_wall(p, fi, ri, s(v, "side").unwrap_or("exterior"))?;
        (fi, geom::lerp(a, b, n(v, "offset").unwrap_or(0.5).clamp(0.05, 0.95)))
    } else {
        bail!("give at [x,y], between [room, room] or room + side");
    };
    let entity_id = s(v, "entity_id").map(str::to_owned);
    let name = s(v, "name").map(str::to_owned);
    let f = &mut p.floors[fi];
    if window {
        f.windows.push(Window {
            id: String::new(),
            at,
            width_m: n(v, "width_m").unwrap_or(1.2),
            height_m: n(v, "height_m").unwrap_or(1.3),
            sill_m: n(v, "sill_m").unwrap_or(0.9),
            entity_id,
            name,
        });
    } else {
        f.doors.push(Door { id: String::new(), at, width_m: n(v, "width_m").unwrap_or(0.9), entity_id, name });
    }
    Ok(json!({ "floor": f.id, "at": at }))
}

pub fn add_stairs(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let fi = floor_or_first(p, v)?;
    let polygon = match (poly(v, "polygon"), pt(v, "at"), pt(v, "size")) {
        (Some(pl), _, _) => pl,
        (None, Some(a), Some(sz)) => rect(a[0], a[1], sz[0], sz[1]),
        _ => bail!("give polygon or at + size"),
    };
    let level = p.floors[fi].level;
    let to_level = n(v, "to_level").map(|x| x as i32).unwrap_or(level + 1);
    p.floors[fi].stairs.push(Stairs { id: String::new(), polygon, to_level, name: s(v, "name").map(str::to_owned) });
    Ok(json!({ "to_level": to_level }))
}

fn kind_of(x: &str) -> Result<EmitterKind> {
    let k = match norm(x).as_str() {
        "wall" | "underwall" | "underwall_heating" | "wall_heating" | "water_wall_heating" | "wall_panel" => "wall_heating".to_owned(),
        k => k.replace("underfloor_heating", "underfloor").replace("floor_heating", "underfloor").replace("electric_mat", "mat"),
    };
    serde_json::from_value(json!(k)).map_err(|_| anyhow!("kind must be radiator, underfloor, mat, ac or wall_heating"))
}

pub fn add_emitter(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let kind = kind_of(s(v, "kind").ok_or_else(|| anyhow!("kind required"))?)?;
    let room = s(v, "room").ok_or_else(|| anyhow!("room required"))?;
    let (fi, ri) = find_room(p, room).ok_or_else(|| anyhow!("no room '{room}'"))?;
    let at = match (pt(v, "at"), kind) {
        (Some(a), _) => Some(a),
        (None, k) if k.on_wall() => {
            let (a, b) = room_wall(p, fi, ri, s(v, "wall").unwrap_or("exterior")).or_else(|_| room_wall(p, fi, ri, "north"))?;
            Some(geom::lerp(a, b, 0.5))
        }
        _ => None,
    };
    let rid = p.floors[fi].rooms[ri].id.clone();
    let e = Emitter {
        id: s(v, "id").unwrap_or_default().to_owned(),
        kind,
        name: s(v, "name").map(str::to_owned),
        room_id: Some(rid),
        at,
        length_m: n(v, "length_m"),
        height_m: n(v, "height_m"),
        bottom_m: n(v, "bottom_m"),
        polygon: poly(v, "polygon"),
        circuit: s(v, "circuit").map(str::to_owned),
        entity_id: s(v, "entity_id").map(str::to_owned),
        extra_valves: strings(v, "extra_valves").unwrap_or_default(),
        power_w: n(v, "power_w"),
        w_per_m2: n(v, "w_per_m2"),
        assumed: v.get("assumed").and_then(Value::as_bool).unwrap_or(false),
    };
    p.floors[fi].emitters.push(e);
    Ok(json!({ "added": format!("{kind:?}").to_lowercase(), "room": room }))
}

pub fn move_emitter(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let room_q = s(v, "room").map(|r| find_room(p, r).ok_or_else(|| anyhow!("no room '{r}'"))).transpose()?;
    let kind = s(v, "kind").map(kind_of).transpose()?;
    let id = s(v, "id");
    let mut hit = None;
    for (fi, f) in p.floors.iter().enumerate() {
        for (ei, e) in f.emitters.iter().enumerate() {
            let ok = match id {
                Some(id) => e.id == id || e.entities().any(|x| x == id),
                None => {
                    let rid = room_q.map(|(rf, rr)| p.floors[rf].rooms[rr].id.clone());
                    rid.is_some() && e.room_id == rid && kind.is_none_or(|k| k == e.kind)
                }
            };
            if ok && hit.is_none() {
                hit = Some((fi, ei));
            }
        }
    }
    let (fi, ei) = hit.ok_or_else(|| anyhow!("no such emitter (give id, entity_id, or room + kind)"))?;
    let new_at = if let Some(a) = pt(v, "at") {
        Some(a)
    } else if let Some(to) = s(v, "to") {
        let rid = p.floors[fi].emitters[ei].room_id.clone().ok_or_else(|| anyhow!("emitter has no room"))?;
        let ri = p.floors[fi].rooms.iter().position(|r| r.id == rid).ok_or_else(|| anyhow!("room gone"))?;
        let (a, b) = room_wall(p, fi, ri, to)?;
        Some(geom::lerp(a, b, 0.5))
    } else {
        None
    };
    let e = &mut p.floors[fi].emitters[ei];
    if new_at.is_some() {
        e.at = new_at;
    }
    if let Some(x) = n(v, "power_w") {
        e.power_w = Some(x);
    }
    if let Some(x) = n(v, "length_m") {
        e.length_m = Some(x);
    }
    if let Some(x) = n(v, "height_m") {
        e.height_m = Some(x);
    }
    if let Some(x) = s(v, "circuit") {
        e.circuit = Some(x.into());
    }
    if let (Some(x), true) = (s(v, "entity_id"), id.is_some_and(|i| i != s(v, "entity_id").unwrap_or_default())) {
        e.entity_id = Some(x.into());
    }
    // entity_id: null unlinks (found by its emitter id).
    if id.is_some_and(|i| i == e.id) && v.get("entity_id").is_some_and(Value::is_null) {
        e.entity_id = None;
    }
    if let Some(x) = strings(v, "extra_valves") {
        e.extra_valves = x;
    }
    Ok(json!({ "id": e.id, "at": e.at }))
}

pub fn set_heat_source(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let (fi, at) = match (pt(v, "at"), s(v, "room")) {
        (Some(a), _) => (floor_or_first(p, v)?, a),
        (None, Some(r)) => {
            let (fi, ri) = find_room(p, r).ok_or_else(|| anyhow!("no room '{r}'"))?;
            (fi, geom::label_point(&p.floors[fi].rooms[ri].polygon))
        }
        _ => match &p.heat_source {
            Some(h) => (find_floor(p, &h.floor_id).unwrap_or(0), h.at),
            None => bail!("give at [x,y] or room"),
        },
    };
    let prev = p.heat_source.clone().unwrap_or_default();
    // Hang it on the nearest wall (flat against it, just inside the room) unless an angle is given.
    let (at, angle, snapped) = match n(v, "angle_deg") {
        Some(a) => (at, Some(a.rem_euclid(360.0)), false),
        None => match snap_to_wall(&p.floors[fi], at, HEAT_SOURCE_DEPTH_M / 2.0) {
            Some((q, a)) => (q, Some(a), true),
            None => (at, prev.angle_deg, false),
        },
    };
    p.heat_source = Some(HeatSource {
        name: s(v, "name").map(str::to_owned).unwrap_or(prev.name),
        kind: s(v, "kind").map(str::to_owned).unwrap_or(prev.kind),
        floor_id: p.floors[fi].id.clone(),
        at,
        entity_id: s(v, "entity_id").map(str::to_owned).or(prev.entity_id),
        power_entity: s(v, "power_entity").map(str::to_owned).or(prev.power_entity),
        angle_deg: angle,
    });
    Ok(json!({ "heat_source": p.heat_source, "snapped_to_wall": snapped }))
}

fn equipment_kind(x: &str) -> Result<EquipmentKind> {
    let k = match norm(x).as_str() {
        "hot_water_tank" | "tank" | "water_tank" | "dhw" | "dhw_tank" | "dhw_cylinder" | "cylinder" | "hot_water_cylinder" | "boiler_tank" | "accumulator"
        | "buffer_tank" | "water_heater" => EquipmentKind::HotWaterTank,
        "water_pump" | "pump" | "circulation_pump" | "circulator" => EquipmentKind::WaterPump,
        "solar_panels" | "solar" | "pv" | "solar_array" | "photovoltaics" | "solar_panel" => EquipmentKind::SolarPanels,
        "battery" | "home_battery" | "storage_battery" | "powerwall" => EquipmentKind::Battery,
        _ => bail!("kind must be hot_water_tank, water_pump, solar_panels or battery"),
    };
    Ok(k)
}

/// `house.set_equipment`: add plant equipment, or change / move the one with this `id`. Tanks, pumps and
/// batteries stand against the nearest wall (within 0.8 m) unless `angle_deg` is given; solar arrays take a
/// polygon, or `size` [along, across] around `at` (or cover an outdoor room given by `room`).
pub fn set_equipment(p: &mut HousePlan, v: &Value) -> Result<Value> {
    let id = s(v, "id");
    let existing = id.and_then(|id| p.floors.iter().enumerate().find_map(|(fi, f)| f.equipment.iter().position(|q| q.id == id).map(|qi| (fi, qi))));
    let kind = match (s(v, "kind"), existing) {
        (Some(k), _) => equipment_kind(k)?,
        (None, Some((fi, qi))) => p.floors[fi].equipment[qi].kind,
        (None, None) => bail!("kind required (hot_water_tank, water_pump, solar_panels or battery)"),
    };
    let room = s(v, "room").map(|r| find_room(p, r).ok_or_else(|| anyhow!("no room '{r}'"))).transpose()?;
    // Position: at, else room (+ wall side), else keep the current one.
    let mut fi = match (room, s(v, "floor").or_else(|| s(v, "floor_id")), existing) {
        (Some((rf, _)), _, _) => rf,
        (None, Some(fq), _) => find_floor(p, fq).ok_or_else(|| anyhow!("no floor '{fq}'"))?,
        (None, None, Some((ef, _))) => ef,
        (None, None, None) => floor_or_first(p, v)?,
    };
    let mut new_poly = poly(v, "polygon");
    let at = if let Some(a) = pt(v, "at") {
        Some(a)
    } else if let Some((rf, ri)) = room {
        fi = rf;
        match (kind, s(v, "wall")) {
            (EquipmentKind::SolarPanels, _) => {
                let rp = &p.floors[rf].rooms[ri].polygon;
                if new_poly.is_none() && v.get("size").is_none() {
                    new_poly = Some(geom::shrink_toward_centroid(rp, 0.3));
                }
                Some(geom::label_point(rp))
            }
            (_, Some(side)) => {
                let (a, b) = room_wall(p, rf, ri, side)?;
                Some(geom::lerp(a, b, 0.5))
            }
            _ => {
                // The room's longest wall, near its middle (it snaps onto it below).
                let rp = &p.floors[rf].rooms[ri].polygon;
                let (a, b) =
                    geom::edges(rp).max_by(|x, y| geom::dist(x.0, x.1).total_cmp(&geom::dist(y.0, y.1))).ok_or_else(|| anyhow!("room has no walls"))?;
                Some(geom::lerp(a, b, 0.5))
            }
        }
    } else {
        new_poly.as_ref().map(|pl| geom::centroid(pl))
    };
    let mut q = match existing {
        Some((ef, qi)) => p.floors[ef].equipment.remove(qi),
        None => {
            Equipment { id: id.unwrap_or_default().to_owned(), kind, at: at.ok_or_else(|| anyhow!("give at [x,y], room or polygon"))?, ..Default::default() }
        }
    };
    q.kind = kind;
    if let Some(a) = at {
        q.at = a;
    }
    if let Some(x) = s(v, "name") {
        q.name = Some(x.into());
    }
    if let Some(x) = s(v, "entity_id") {
        q.entity_id = Some(x.into());
    }
    if let Some(x) = s(v, "power_entity") {
        q.power_entity = Some(x.into());
    }
    // null unlinks.
    if v.get("entity_id").is_some_and(Value::is_null) {
        q.entity_id = None;
    }
    if v.get("power_entity").is_some_and(Value::is_null) {
        q.power_entity = None;
    }
    if let Some(x) = n(v, "capacity_l") {
        q.capacity_l = Some(x);
    }
    if let Some(x) = n(v, "capacity_kwh") {
        q.capacity_kwh = Some(x);
    }
    if let Some(x) = n(v, "peak_kw") {
        q.peak_kw = Some(x);
    }
    if let Some(x) = n(v, "tilt_deg") {
        q.tilt_deg = Some(x);
    }
    if let Some(x) = pt(v, "size") {
        q.size = Some(x);
        q.polygon = None;
    }
    if let Some(pl) = new_poly {
        q.at = geom::centroid(&pl);
        q.polygon = Some(pl);
    }
    let mut snapped = false;
    match n(v, "angle_deg") {
        Some(a) => q.angle_deg = Some(a.rem_euclid(360.0)),
        None if kind.on_wall() => {
            if let Some((at, a)) = snap_to_wall(&p.floors[fi], q.at, q.depth_m() / 2.0) {
                (q.at, q.angle_deg, snapped) = (at, Some(a), true);
                // Placed by room (no exact point): slide along the wall past other wall-standing kit so items don't stack.
                if pt(v, "at").is_none() {
                    let others: Vec<Pt> = p.floors[fi].equipment.iter().filter(|o| o.kind.on_wall()).map(|o| o.at).collect();
                    let clear = |c: Pt| others.iter().all(|o| geom::dist(*o, c) >= 0.6);
                    if !clear(q.at) {
                        let rad = a.to_radians();
                        let dir = [rad.cos(), rad.sin()];
                        let found = (1..=8).flat_map(|k| [k as f64 * 0.65, -(k as f64) * 0.65]).find_map(|off| {
                            let c = geom::add(q.at, geom::scale(dir, off));
                            snap_to_wall(&p.floors[fi], c, q.depth_m() / 2.0).filter(|(sp, sa)| (sa - a).abs() < 0.5 && clear(*sp))
                        });
                        if let Some((sp, _)) = found {
                            q.at = sp;
                        }
                    }
                }
            }
        }
        None => {}
    }
    if q.id.is_empty() {
        let mut used: std::collections::HashSet<String> = p
            .floors
            .iter()
            .flat_map(|f| {
                f.rooms
                    .iter()
                    .map(|x| x.id.clone())
                    .chain(f.doors.iter().map(|x| x.id.clone()))
                    .chain(f.windows.iter().map(|x| x.id.clone()))
                    .chain(f.stairs.iter().map(|x| x.id.clone()))
                    .chain(f.emitters.iter().map(|x| x.id.clone()))
                    .chain(f.equipment.iter().map(|x| x.id.clone()))
            })
            .collect();
        q.id = derive::unique_id(q.kind.as_str(), &mut used);
    }
    let out = json!({ "equipment": q, "floor": p.floors[fi].id, "snapped_to_wall": snapped });
    p.floors[fi].equipment.push(q);
    Ok(out)
}

/// Depth of the drawn boiler box, metres (it is 0.56 m wide).
pub const HEAT_SOURCE_DEPTH_M: f64 = 0.3;
/// How far from a wall a boiler still snaps onto it.
const WALL_SNAP_M: f64 = 0.8;

/// The nearest room wall within `WALL_SNAP_M` of `p`: the point `inset` metres inside the room from it,
/// and the wall's angle in degrees (rounded to 0.1°).
pub fn snap_to_wall(f: &Floor, p: Pt, inset: f64) -> Option<(Pt, f64)> {
    let rooms = f.rooms.iter().filter(|r| !r.outdoor());
    let ((d, t), (a, b), poly) = rooms
        .flat_map(|r| geom::edges(&r.polygon).map(move |(a, b)| (geom::seg_dist(p, a, b), (a, b), &r.polygon)))
        // Prefer the walls of the room the point is in: a shared wall has two rooms, pick the one holding `p`.
        .min_by(|x, y| {
            let key = |e: &((f64, f64), (Pt, Pt), &Vec<Pt>)| e.0 .0 + if geom::contains(e.2, p) { 0.0 } else { 0.01 };
            key(x).total_cmp(&key(y))
        })?;
    if d > WALL_SNAP_M {
        return None;
    }
    let normal = derive::outward_normal(poly, a, b);
    let at = geom::sub(geom::lerp(a, b, t), geom::scale(normal, inset));
    let dir = geom::sub(b, a);
    let angle = (dir[1].atan2(dir[0]).to_degrees() * 10.0).round() / 10.0;
    Some(([(at[0] * 1000.0).round() / 1000.0, (at[1] * 1000.0).round() / 1000.0], angle))
}

/// A placed device belongs to its room's area, and carries where it hangs (sensor role from the height).
/// Locks, garage doors, … keep the area they have: automations that act on the room would operate them,
/// so their room is changed only in their own settings (which ask for the password from away).
fn tell_registry(hub: &Hub, dp: &derive::DPlacement) {
    let opts = json!({ "floor_id": dp.floor_id, "room_id": dp.room_id, "height_m": dp.height_m, "sensor_role": dp.sensor_role });
    let moves = !crate::auth::perm::opener(hub, &dp.entity_id);
    hub.registry.update_entity(&dp.entity_id, |e| {
        if let Some(a) = dp.area_id.as_ref().filter(|_| moves) {
            e.area_id = Some(a.clone());
        }
        e.options.insert("house".into(), opts.clone());
    });
}

/// `house.set_plan`: save the whole plan, and do for the devices it places, moves to another room / height or
/// takes off what `house.place_device` does for one.
pub fn set_plan(hub: &Hub, plan: HousePlan, create_areas: bool, ctx: Context) -> Result<(HousePlan, Vec<derive::Issue>)> {
    let before = super::facts(hub).map(|(_, d)| d.placements).unwrap_or_default();
    let saved = super::save(hub, plan, create_areas, ctx)?;
    let after = super::facts(hub).map(|(_, d)| d.placements).unwrap_or_default();
    for dp in &after {
        let same = |x: &derive::DPlacement| {
            x.entity_id == dp.entity_id && x.floor_id == dp.floor_id && x.room_id == dp.room_id && x.height_m == dp.height_m && x.sensor_role == dp.sensor_role
        };
        if !before.iter().any(same) {
            tell_registry(hub, dp);
        }
    }
    for gone in before.iter().filter(|x| !after.iter().any(|y| y.entity_id == x.entity_id)) {
        hub.registry.update_entity(&gone.entity_id, |e| {
            e.options.remove("house");
        });
    }
    Ok(saved)
}

/// `house.place_device` / `house.move_device`; also propagates the room's
/// area and the sensor role (from the height) to the entity registry.
pub fn place_device(hub: &Hub, v: &Value, ctx: Context, moving: bool) -> Result<Value> {
    let entity_id = s(v, "entity_id").ok_or_else(|| anyhow!("entity_id required"))?.to_owned();
    let mut placed = None;
    let out = apply(hub, ctx, |p| {
        let existing = p.placements.iter().position(|x| x.entity_id == entity_id);
        if moving && existing.is_none() {
            bail!("{entity_id} is not on the plan yet (use house.place_device)");
        }
        let mut pl = existing.map(|i| p.placements[i].clone()).unwrap_or(Placement {
            entity_id: entity_id.clone(),
            floor_id: String::new(),
            x: 0.0,
            y: 0.0,
            height_m: 1.5,
        });
        let mut have_pos = existing.is_some();
        if let Some(room) = s(v, "room") {
            let (fi, ri) = find_room(p, room).ok_or_else(|| anyhow!("no room '{room}'"))?;
            let c = geom::label_point(&p.floors[fi].rooms[ri].polygon);
            pl.floor_id = p.floors[fi].id.clone();
            (pl.x, pl.y) = (c[0], c[1]);
            have_pos = true;
        }
        if let Some(fq) = s(v, "floor").or_else(|| s(v, "floor_id")) {
            pl.floor_id = p.floors[find_floor(p, fq).ok_or_else(|| anyhow!("no floor '{fq}'"))?].id.clone();
        }
        if let (Some(x), Some(y)) = (n(v, "x"), n(v, "y")) {
            (pl.x, pl.y) = (x, y);
            have_pos = true;
        } else if let Some(x) = n(v, "x") {
            pl.x = x;
        } else if let Some(y) = n(v, "y") {
            pl.y = y;
        }
        if !have_pos {
            bail!("give x/y or a room");
        }
        if pl.floor_id.is_empty() {
            pl.floor_id = p.floors.first().map(|f| f.id.clone()).ok_or_else(|| anyhow!("the plan has no floors"))?;
        }
        if let Some(h) = n(v, "height_m") {
            pl.height_m = h;
        }
        match existing {
            Some(i) => p.placements[i] = pl.clone(),
            None => p.placements.push(pl.clone()),
        }
        placed = Some(pl.clone());
        Ok(json!(pl))
    })?;
    // Propagate room area + height role.
    if let (Some(pl), Some((_, d))) = (placed, super::facts(hub)) {
        if let Some(dp) = d.placements.iter().find(|x| x.entity_id == pl.entity_id) {
            tell_registry(hub, dp);
            let mut o = out;
            o["placement"] = json!(dp);
            return Ok(o);
        }
    }
    Ok(out)
}
