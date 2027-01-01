//! House model: real floors, room outlines, walls, doors, windows, stairs,
//! emitters and device placements, plus derived facts (areas, volumes,
//! exterior walls per orientation, adjacency, heating priors).
//!
//! - Persisted in kv storage under `house/plan` (one JSON document).
//! - Edited through `house.*` services (exposed to the assistant / MCP
//!   automatically) and `/api/house` (UI upload + preview + confirm).
//! - Read API for other modules (heating): [`facts`], [`area_facts`],
//!   [`entity_facts`].
//! - See `docs/house.md`.

pub mod demo;
pub mod derive;
pub mod edit;
pub mod geom;
pub mod import;
pub mod layout;
pub mod model;
pub mod render;
pub mod replace;
pub mod vision;
mod xml;

#[cfg(test)]
mod tests;

pub use derive::{Derived, Issue};
pub use model::*;

use crate::core::{Context, Event, Hub};
use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const K_PLAN: &str = "house/plan";
const K_DEMO_SEED: &str = "house/demo_seed";
pub const EVENT_HOUSE_UPDATED: &str = "house_updated";

/// Stored plan (already normalized).
const K_DRAFT: &str = "house/drafts/";
const K_DRAFT_INDEX: &str = "house/drafts_index";
/// Unsaved plans the assistant drafted, kept so chat can show a preview of them.
const MAX_DRAFTS: usize = 10;

/// Keep a draft plan for chat previews; returns its id. Oldest drafts beyond [`MAX_DRAFTS`] are dropped.
pub fn put_draft(hub: &Hub, plan: &HousePlan) -> Result<String> {
    let id = ulid::Ulid::new().to_string().to_lowercase();
    hub.storage.set(&format!("{K_DRAFT}{id}"), plan)?;
    let mut idx: Vec<String> = hub.storage.get(K_DRAFT_INDEX).ok().flatten().unwrap_or_default();
    idx.push(id.clone());
    while idx.len() > MAX_DRAFTS {
        let old = idx.remove(0);
        let _ = hub.storage.delete(&format!("{K_DRAFT}{old}"));
    }
    hub.storage.set(K_DRAFT_INDEX, &idx)?;
    Ok(id)
}

fn load_draft(hub: &Hub, id: &str) -> Result<Option<HousePlan>> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(None);
    }
    hub.storage.get::<HousePlan>(&format!("{K_DRAFT}{id}"))
}

/// A stored draft with derived data, like the import preview: {plan, derived, issues, areas, saved:false}.
pub fn draft_preview(hub: &Hub, id: &str) -> Result<Option<Value>> {
    let Some(plan) = load_draft(hub, id)? else { return Ok(None) };
    preview_or_apply(hub, import::Imported::plain(plan), false, Context::new()).map(Some)
}

/// `ui_hint` for chat: a preview card of a draft (`draft_id`) or of the stored plan (`draft_id` null).
fn plan_hint(plan: &HousePlan, draft_id: Option<&str>) -> Value {
    json!({ "kind": "house_plan", "draft_id": draft_id, "floors": plan.floors.len(), "rooms": plan.rooms().count() })
}

/// Add the chat preview hint to a service response (best effort: a storage error only drops the preview).
fn with_plan_hint(hub: &Hub, mut out: Value, plan: &HousePlan, draft: bool) -> Value {
    let id = if draft {
        match put_draft(hub, plan) {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::warn!("house: keeping draft for preview failed: {e:#}");
                return out;
            }
        }
    } else {
        None
    };
    if let Some(o) = out.as_object_mut() {
        o.insert("ui_hint".into(), plan_hint(plan, id.as_deref()));
    }
    out
}

pub fn load(hub: &Hub) -> Option<HousePlan> {
    hub.storage.get::<HousePlan>(K_PLAN).ok().flatten()
}

/// Plan + derived data + (warning-level) issues, as served by `GET /api/house`.
pub fn snapshot(hub: &Hub) -> Value {
    snapshot_for(hub, |_| true)
}

/// [`snapshot`] with only the placed devices `visible` keeps (callers without a
/// whole-home scope see the rooms, not where every device is).
pub fn snapshot_for(hub: &Hub, visible: impl Fn(&str) -> bool) -> Value {
    match load(hub) {
        Some(mut p) => {
            p.placements.retain(|x| visible(&x.entity_id));
            let issues = derive::normalize(&mut p);
            let d = derive::derive(&p);
            json!({ "plan": p, "derived": d, "issues": issues, "can_undo": replace::can_undo(hub) })
        }
        None => json!({ "plan": null, "derived": null, "issues": [], "can_undo": replace::can_undo(hub) }),
    }
}

/// Room id → area it maps to; `created` = no such area yet.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AreaMatch {
    pub area_id: String,
    pub name: String,
    pub created: bool,
}

fn titlecase(id: &str) -> String {
    id.split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Match rooms to areas (by area id, then room name), optionally creating
/// missing areas and writing the ids back into the plan.
pub fn resolve_areas(hub: &Hub, plan: &mut HousePlan, create: bool) -> BTreeMap<String, AreaMatch> {
    let mut out = BTreeMap::new();
    // Area id → floor index of the first room using it. Rooms on one floor may share an area (an open plan
    // drawn as two outlines); a room on another floor never does (two bathrooms are two areas).
    let mut claimed: BTreeMap<String, usize> = BTreeMap::new();
    for (fi, f) in plan.floors.iter_mut().enumerate() {
        for r in f.rooms.iter_mut().filter(|r| !r.outdoor()) {
            let free = |a: &crate::core::registry::Area| claimed.get(&a.id).is_none_or(|&cf| cf == fi);
            let by_id = r.area_id.as_deref().and_then(|id| hub.registry.area(id).or_else(|| hub.registry.area_by_name(id)));
            let taken = by_id.as_ref().is_some_and(|a| !free(a));
            let found = by_id.filter(|a| free(a)).or_else(|| hub.registry.area_by_name(&r.name).filter(|a| free(a)));
            if taken {
                // Its area belongs to a room upstairs / downstairs: make one named after this room.
                r.area_id = None;
            }
            let m = match found {
                Some(a) => AreaMatch { area_id: a.id, name: a.name, created: false },
                None => {
                    // An explicit area id keeps its id (created from it, then named
                    // after the room); otherwise the area is named after the room.
                    let name = r.area_id.as_deref().map(titlecase).unwrap_or_else(|| r.name.clone());
                    if create {
                        let mut a = hub.registry.create_area(&name, None, Some(f.name.clone()));
                        if r.area_id.is_some() && a.name != r.name {
                            let room_name = r.name.clone();
                            a = hub.registry.update_area(&a.id, |x| x.name = room_name).unwrap_or(a);
                        }
                        AreaMatch { area_id: a.id, name: a.name, created: true }
                    } else {
                        AreaMatch { area_id: crate::core::slugify(&name), name, created: true }
                    }
                }
            };
            if create {
                if let Some(area) = hub.registry.area(&m.area_id) {
                    if area.floor.is_none() {
                        let floor = f.name.clone();
                        hub.registry.update_area(&area.id, |a| a.floor = Some(floor));
                    }
                }
            }
            claimed.entry(m.area_id.clone()).or_insert(fi);
            r.area_id = Some(m.area_id.clone());
            out.insert(r.id.clone(), m);
        }
    }
    out
}

/// Normalize, validate and store a plan. Errors (overlaps, broken outlines…) refuse the save.
pub fn save(hub: &Hub, mut plan: HousePlan, create_areas: bool, ctx: Context) -> Result<(HousePlan, Vec<Issue>)> {
    let issues = derive::normalize(&mut plan);
    let errors: Vec<&str> = issues.iter().filter(|i| i.is_error()).map(|i| i.message.as_str()).collect();
    if !errors.is_empty() {
        bail!("the plan has problems: {}", errors.join("; "));
    }
    resolve_areas(hub, &mut plan, create_areas);
    hub.storage.set(K_PLAN, &plan)?;
    // a replaced plan can be put back only until the next change
    let _ = hub.storage.delete(replace::K_PREV);
    hub.bus.fire(Event::new(EVENT_HOUSE_UPDATED, json!({ "floors": plan.floors.len(), "rooms": plan.rooms().count() }), ctx));
    Ok((plan, issues))
}

pub fn clear(hub: &Hub, ctx: Context) -> Result<bool> {
    let _ = hub.storage.delete(replace::K_PREV);
    let had = hub.storage.delete(K_PLAN)?;
    if had {
        hub.bus.fire(Event::new(EVENT_HOUSE_UPDATED, json!({ "floors": 0, "rooms": 0 }), ctx));
    }
    Ok(had)
}

/// Seed the demo plan when no plan exists (used by the demo integration).
/// A plan still equal to what was seeded is replaced when the demo changes;
/// one the user edited is kept.
pub fn seed_demo(hub: &Hub) {
    let mut plan = demo::plan();
    let _ = derive::normalize(&mut plan);
    if let Some(cur) = load(hub) {
        let seeded: Option<HousePlan> = hub.storage.get(K_DEMO_SEED).ok().flatten();
        // Seeds from before the marker: the old made-up upstairs (Office, Kids room…).
        let legacy = seeded.is_none() && cur.floors.iter().flat_map(|f| &f.rooms).any(|r| r.id == "bed3" && r.name == "Kids room");
        let untouched = seeded.as_ref().is_some_and(|s| *s == cur);
        if !(legacy || untouched) || seeded.as_ref() == Some(&plan) {
            return;
        }
    }
    resolve_areas(hub, &mut plan, true);
    if let Err(e) = hub.storage.set(K_PLAN, &plan).and_then(|_| hub.storage.set(K_DEMO_SEED, &plan)) {
        tracing::warn!("house: seeding demo plan: {e:#}");
    }
}

// ------------------------------------------------------------------ read API for heating

/// The stored plan and its derived data.
pub fn facts(hub: &Hub) -> Option<(HousePlan, Derived)> {
    let mut p = load(hub)?;
    let _ = derive::normalize(&mut p);
    let d = derive::derive(&p);
    Some((p, d))
}

/// What the house model knows about one area (summed over its rooms).
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct AreaFacts {
    pub area_id: String,
    pub rooms: Vec<String>,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub ua_w_k: f64,
    /// Prior for the heating model's `loss` (1/h).
    pub loss_per_h: f64,
    pub heat_capacity_kj_k: f64,
    /// Window area × g × orientation factor; multiply by irradiance (W/m²) for solar gain in W.
    pub solar_aperture_m2: f64,
    pub window_m2: BTreeMap<String, f64>,
    pub exterior_wall_m: BTreeMap<String, f64>,
    pub emitter_w: f64,
    /// Neighbouring areas: coupling prior in W/K and as a heating `ua` rate (1/h).
    pub neighbours: Vec<NeighbourFacts>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NeighbourFacts {
    pub area_id: String,
    pub kind: String,
    pub coupling_w_k: f64,
    pub coupling_per_h: f64,
}

pub fn area_facts_from(d: &Derived, area_id: &str) -> Option<AreaFacts> {
    let rooms: Vec<&derive::DRoom> = d.rooms.iter().filter(|r| r.area_id.as_deref() == Some(area_id)).collect();
    if rooms.is_empty() {
        return None;
    }
    let mut f = AreaFacts { area_id: area_id.into(), ..Default::default() };
    for r in &rooms {
        f.rooms.push(r.id.clone());
        f.floor_area_m2 += r.area_m2;
        f.volume_m3 += r.volume_m3;
        f.ua_w_k += r.priors.ua_w_k;
        f.heat_capacity_kj_k += r.priors.heat_capacity_kj_k;
        f.solar_aperture_m2 += r.priors.solar_aperture_m2;
        f.emitter_w += r.priors.emitter_w;
        for (k, v) in &r.window_m2 {
            *f.window_m2.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &r.exterior_wall_m {
            *f.exterior_wall_m.entry(k.clone()).or_default() += v;
        }
    }
    if f.heat_capacity_kj_k > 0.0 {
        f.loss_per_h = (f.ua_w_k * 3.6 / f.heat_capacity_kj_k * 1000.0).round() / 1000.0;
    }
    let area_of = |rid: &str| d.room(rid).and_then(|r| r.area_id.clone());
    let mut nb: BTreeMap<(String, String), f64> = BTreeMap::new();
    for e in &d.adjacency {
        let (aa, ab) = (area_of(&e.a), area_of(&e.b));
        let other = if aa.as_deref() == Some(area_id) && ab.as_deref() != Some(area_id) {
            ab
        } else if ab.as_deref() == Some(area_id) && aa.as_deref() != Some(area_id) {
            aa
        } else {
            None
        };
        if let Some(o) = other {
            *nb.entry((o, e.kind.clone())).or_default() += e.coupling_w_k;
        }
    }
    f.neighbours = nb
        .into_iter()
        .map(|((area_id, kind), w)| NeighbourFacts {
            area_id,
            kind,
            coupling_w_k: (w * 100.0).round() / 100.0,
            coupling_per_h: if f.heat_capacity_kj_k > 0.0 { (w * 3.6 / f.heat_capacity_kj_k * 1000.0).round() / 1000.0 } else { 0.0 },
        })
        .collect();
    Some(f)
}

/// Facts for one area of the stored plan (None without a plan or rooms in it).
pub fn area_facts(hub: &Hub, area_id: &str) -> Option<AreaFacts> {
    let (_, d) = facts(hub)?;
    area_facts_from(&d, area_id)
}

/// Placement / emitter facts for an entity: sensor role from its mounting
/// height, room, and emitter power (mat power = W/m² × coverage area).
pub fn entity_facts(hub: &Hub, entity_id: &str) -> Option<Value> {
    let (plan, d) = facts(hub)?;
    let p = d.placements.iter().find(|p| p.entity_id == entity_id);
    let ids: Vec<&str> = plan.floors.iter().flat_map(|f| f.emitters.iter()).filter(|x| x.entities().any(|y| y == entity_id)).map(|x| x.id.as_str()).collect();
    let emitters: Vec<&derive::DEmitter> = d.emitters.iter().filter(|e| ids.contains(&e.id.as_str())).collect();
    if p.is_none() && emitters.is_empty() {
        return None;
    }
    Some(json!({
        "placement": p,
        "emitter_power_w": emitters.iter().map(|e| e.power_w).sum::<f64>(),
        "coverage_m2": emitters.iter().map(|e| e.coverage_m2).sum::<f64>(),
        "emitters": emitters,
    }))
}

// ------------------------------------------------------------------ describe

/// Plain-text summary for the assistant.
pub fn describe(plan: &HousePlan, d: &Derived) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "House: {} floor(s), {:.0} m² heated, {:.0} m³, {:.1} m² windows, north at {:.0}° (plan-up bearing). Coordinates: metres, x right, y down.\n",
        plan.floors.len(),
        d.totals.area_m2,
        d.totals.volume_m3,
        d.totals.window_m2,
        plan.north_deg
    ));
    for f in &plan.floors {
        let df = d.floors.iter().find(|x| x.id == f.id);
        s.push_str(&format!(
            "\nFloor '{}' (id {}, level {}, {:.2} m high, elevation {:.2} m):\n",
            f.name,
            f.id,
            f.level,
            f.height_m,
            df.map(|x| x.elevation_m).unwrap_or(0.0)
        ));
        for r in &f.rooms {
            let Some(dr) = d.room(&r.id) else { continue };
            let b = geom::bbox(r.polygon.iter().copied());
            let ext: Vec<String> = dr.exterior_wall_m.iter().filter(|(_, v)| **v > 0.05).map(|(k, v)| format!("{k} {v:.1} m")).collect();
            let win: Vec<String> = dr.window_m2.iter().filter(|(_, v)| **v > 0.01).map(|(k, v)| format!("{k} {v:.1} m²")).collect();
            s.push_str(&format!(
                "- {} (id {}, area {}, {}): {:.1} m², ceiling {:.2} m, spans x {:.2}–{:.2}, y {:.2}–{:.2}; outer walls: {}; windows: {}; UA {:.0} W/K\n",
                r.name,
                r.id,
                r.area_id.as_deref().unwrap_or("none"),
                r.kind.as_deref().unwrap_or("room"),
                dr.area_m2,
                dr.ceiling_m,
                b[0],
                b[2],
                b[1],
                b[3],
                if ext.is_empty() { "none".into() } else { ext.join(", ") },
                if win.is_empty() { "none".into() } else { win.join(", ") },
                dr.priors.ua_w_k
            ));
        }
        for o in d.doors.iter().filter(|o| o.floor_id == f.id) {
            let ent = f.doors.iter().find(|x| x.id == o.id).and_then(|x| x.entity_id.clone());
            s.push_str(&format!(
                "  door {} at ({:.2},{:.2}) {} {}{}\n",
                o.id,
                o.at[0],
                o.at[1],
                if o.exterior { "exterior" } else { "between" },
                o.rooms.join(" / "),
                ent.map(|e| format!(" [{e}]")).unwrap_or_default()
            ));
        }
        for o in d.windows.iter().filter(|o| o.floor_id == f.id) {
            s.push_str(&format!(
                "  window {} in {} facing {} ({:.1} m²)\n",
                o.id,
                o.room_id.as_deref().unwrap_or("?"),
                o.orientation.as_deref().unwrap_or("inside"),
                o.area_m2
            ));
        }
        for st in &f.stairs {
            s.push_str(&format!("  stairs {} up to level {}\n", st.id, st.to_level));
        }
        for e in d.emitters.iter().filter(|e| e.floor_id == f.id) {
            let src = f.emitters.iter().find(|x| x.id == e.id);
            s.push_str(&format!(
                "  {:?} {} in {}: {:.0} W{}{}\n",
                e.kind,
                e.id,
                e.room_id.as_deref().unwrap_or("?"),
                e.power_w,
                src.and_then(|x| x.circuit.clone()).map(|c| format!(", circuit {c}")).unwrap_or_default(),
                src.map(|x| x.entities().collect::<Vec<_>>().join(", ")).filter(|c| !c.is_empty()).map(|c| format!(" [{c}]")).unwrap_or_default()
            ));
        }
        for q in d.equipment.iter().filter(|q| q.floor_id == f.id) {
            let Some(src) = f.equipment.iter().find(|x| x.id == q.id) else { continue };
            let size = match q.kind {
                EquipmentKind::HotWaterTank => src.capacity_l.map(|c| format!(", {c:.0} l")).unwrap_or_default(),
                EquipmentKind::Battery => src.capacity_kwh.map(|c| format!(", {c:.1} kWh")).unwrap_or_default(),
                EquipmentKind::SolarPanels => format!(
                    ", {:.1} m²{}{}",
                    q.width_m,
                    src.peak_kw.map(|k| format!(", {k:.1} kWp")).unwrap_or_default(),
                    if q.on_roof { ", on the roof" } else { "" }
                ),
                EquipmentKind::WaterPump => String::new(),
            };
            s.push_str(&format!(
                "  {} {}{} in {} at ({:.2},{:.2}){}{}{}\n",
                q.kind.as_str(),
                q.id,
                src.name.as_ref().map(|n| format!(" \"{n}\"")).unwrap_or_default(),
                q.room_id.as_deref().unwrap_or("?"),
                q.at[0],
                q.at[1],
                size,
                src.entity_id.as_ref().map(|c| format!(" [{c}]")).unwrap_or_default(),
                src.power_entity.as_ref().map(|c| format!(" power [{c}]")).unwrap_or_default()
            ));
        }
    }
    if !d.placements.is_empty() {
        s.push_str("\nDevices:\n");
        for p in &d.placements {
            s.push_str(&format!(
                "- {} on {} in {} at ({:.2},{:.2}), {:.2} m high → {}\n",
                p.entity_id,
                p.floor_id,
                p.room_id.as_deref().unwrap_or("?"),
                p.x,
                p.y,
                p.height_m,
                p.sensor_role
            ));
        }
    }
    if let Some(h) = &plan.heat_source {
        s.push_str(&format!("\nHeat source: {} ({}) on {} at ({:.2},{:.2})\n", h.name, h.kind, h.floor_id, h.at[0], h.at[1]));
    }
    s
}

// ------------------------------------------------------------------ services

fn data_value(call: &crate::core::ServiceCall) -> Value {
    let mut data = call.data.clone();
    // The hub takes `entity_id` out of the data as the call's target; here it is a field.
    if let [one] = call.entity_ids.as_slice() {
        data.entry("entity_id").or_insert_with(|| json!(one));
    }
    Value::Object(data)
}

fn sel_object(desc: &str, required: bool) -> Value {
    json!({ "description": desc, "required": required, "selector": { "object": {} } })
}
fn sel_text(desc: &str, required: bool) -> Value {
    json!({ "description": desc, "required": required, "selector": { "text": {} } })
}
fn sel_num(desc: &str, required: bool) -> Value {
    json!({ "description": desc, "required": required, "selector": { "number": {} } })
}

/// Register the `house.*` services.
pub fn register_services(hub: &Arc<Hub>) {
    type Op = fn(&Hub, &Value, Context) -> Result<Value>;
    let reg = |svc: &str, name: &str, desc: &str, fields: Value, op: Op| {
        // Reading the plan is for everyone; editing it is admin-only.
        let access = if matches!(svc, "get" | "describe" | "validate") { crate::core::Access::Home } else { crate::core::Access::Admin };
        hub.register_service_access(
            access,
            "house",
            svc,
            name,
            desc,
            fields,
            Arc::new(move |hub: Arc<Hub>, call: crate::core::ServiceCall| {
                Box::pin(async move { op(&hub, &data_value(&call), call.context.clone()) }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
    };
    reg(
        "get",
        "Get house plan",
        "The stored floor plan with derived data (walls, rooms m²/m³, windows by orientation, adjacency, heating priors). Response: {plan, derived, issues}.",
        json!({}),
        |h, _, _| Ok(snapshot(h)),
    );
    reg(
        "describe",
        "Describe house",
        "Text summary of the house (floors, rooms with sizes and positions, doors, windows, emitters, devices). Read this before editing. Response: {text}.",
        json!({}),
        |h, _, _| {
            Ok(match facts(h) {
                Some((p, d)) => json!({ "text": describe(&p, &d) }),
                None => {
                    json!({ "text": "No house plan yet. Ask the user for a floor plan photo (upload button on the Heating page) or build it with house.set_plan / house.update_room." })
                }
            })
        },
    );
    reg(
        "validate",
        "Validate plan",
        "Check a plan (or the stored one) without saving: closed outlines, overlaps, openings on walls. Response: {issues, plan (normalized), areas}.",
        json!({ "plan": sel_object("plan JSON (omit = stored plan)", false) }),
        |h, v, _| {
            let draft = v.get("plan").is_some();
            let mut plan: HousePlan = match v.get("plan") {
                Some(p) => serde_json::from_value(p.clone())?,
                None => load(h).ok_or_else(|| anyhow::anyhow!("no house plan"))?,
            };
            let issues = derive::normalize(&mut plan);
            let areas = resolve_areas(h, &mut plan, false);
            let out = json!({ "issues": issues, "plan": plan, "areas": areas });
            // A drafted plan gets a preview card in chat (the user can look before it is saved).
            Ok(if draft { with_plan_hint(h, out, &plan, true) } else { out })
        },
    );
    reg(
        "set_plan",
        "Set house plan",
        "Replace the whole plan. JSON: {north_deg, floors:[{id, name, level, height_m, rooms:[{id, name, area_id?, polygon:[[x,y]...] metres, x right y down, ceiling_m?, kind?}], doors:[{at:[x,y], width_m, entity_id?}], windows:[{at, width_m, height_m, sill_m, entity_id?}], stairs:[{polygon, to_level}], emitters:[{kind: radiator|underfloor|mat|ac|wall_heating, room_id, at?, length_m?, height_m?, bottom_m?, polygon?, circuit?, entity_id?, extra_valves?: [further valves of the same water-heated floor / wall], power_w?, w_per_m2?}], equipment:[{id, kind: hot_water_tank|water_pump|solar_panels|battery, name?, at, angle_deg?, entity_id?, power_entity?, capacity_l?, capacity_kwh?, peak_kw?, polygon?, size?, tilt_deg?}]}], placements:[{entity_id, floor_id, x, y, height_m}], heat_source?:{name, kind, floor_id, at, entity_id?, power_entity?}}. Rooms are matched to areas by name (missing areas are created). Response: {issues, areas}.",
        json!({ "plan": sel_object("the plan", true), "create_areas": { "description": "create missing areas (default true)", "selector": { "boolean": {} } } }),
        |h, v, ctx| {
            let plan: HousePlan = serde_json::from_value(v.get("plan").cloned().ok_or_else(|| anyhow::anyhow!("plan required"))?)?;
            let (p, issues) = edit::set_plan(h, plan, v.get("create_areas").and_then(Value::as_bool).unwrap_or(true), ctx)?;
            let areas: Map<String, Value> = p.rooms().filter_map(|(_, r)| Some((r.id.clone(), json!(r.area_id.clone()?)))).collect();
            Ok(json!({ "issues": issues, "areas": areas }))
        },
    );
    reg("clear", "Clear house plan", "Delete the stored floor plan.", json!({}), |h, _, ctx| Ok(json!({ "removed": clear(h, ctx)? })));
    reg(
        "undo_replace",
        "Undo plan replacement",
        "Put back the plan that the last whole-plan replacement (an import or a saved draft) overwrote. Only possible until the plan is changed again.",
        json!({}),
        |h, _, ctx| {
            let p = replace::undo(h, ctx)?;
            Ok(json!({ "ok": true, "floors": p.floors.len(), "rooms": p.rooms().count() }))
        },
    );
    reg(
        "set_north",
        "Set north",
        "Set the compass bearing plan-up points to (0 = up is north, 90 = up is east).",
        json!({ "north_deg": sel_num("degrees", true) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::set_north(p, v)),
    );
    reg(
        "set_floor",
        "Add / change floor",
        "Create or change a floor: {floor: id or name, name?, level?, height_m?}.",
        json!({ "floor": sel_text("floor id or name", true), "name": sel_text("new name", false), "level": sel_num("0 = ground, 1 = first, -1 = basement", false), "height_m": sel_num("floor-to-floor height", false) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::set_floor(p, v)),
    );
    reg(
        "update_room",
        "Add / change room",
        "Create or change a room. Either give polygon (metres), or size [x_extent, y_extent] (e.g. \"4 by 3.5\") with relative_to (another room) + side (north|south|east|west, uses the north angle) + align (start|center|end), or at [x, y] for the top-left corner. Also name, kind, ceiling_m, area_id, floor. Example: {room: \"Kitchen\", size: [4, 3.5], relative_to: \"Living room\", side: \"north\"}.",
        json!({
            "room": sel_text("room id or name (created when missing)", true),
            "floor": sel_text("floor id/name (new rooms)", false),
            "name": sel_text("rename", false),
            "polygon": sel_object("[[x,y],...] metres", false),
            "size": sel_object("[x_extent, y_extent] metres", false),
            "relative_to": sel_text("neighbour room", false),
            "side": { "description": "side of relative_to", "selector": { "select": { "options": ["north", "south", "east", "west"] } } },
            "align": { "description": "alignment along the shared wall", "selector": { "select": { "options": ["start", "center", "end"] } } },
            "at": sel_object("[x, y] top-left corner", false),
            "kind": sel_text("living, kitchen, bedroom, bathroom, hall, garage, balcony…", false),
            "ceiling_m": sel_num("ceiling height", false),
            "area_id": sel_text("area to link", false)
        }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::update_room(p, v)),
    );
    reg(
        "remove",
        "Remove item",
        "Remove a room, door, window, stairs, emitter or equipment (tank, pump, solar array, battery) by id, or a device placement by entity_id.",
        json!({ "id": sel_text("item id or entity_id", true) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::remove(p, v)),
    );
    reg(
        "add_door",
        "Add door",
        "Add a door: at [x,y] on a wall, or between [room_a, room_b] (centre of the shared wall), or room + side (exterior wall). width_m (default 0.9), entity_id of its contact sensor.",
        json!({ "floor": sel_text("floor", false), "at": sel_object("[x, y]", false), "between": sel_object("[room, room]", false), "room": sel_text("room", false), "side": sel_text("north|south|east|west", false), "offset": sel_num("0..1 along the wall (default 0.5)", false), "width_m": sel_num("width", false), "entity_id": sel_text("door binary_sensor / lock / cover", false), "name": sel_text("name", false) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::add_opening(p, v, false)),
    );
    reg(
        "add_window",
        "Add window",
        "Add a window: at [x,y] on a wall, or room + side (north|south|east|west exterior wall) + offset 0..1. width_m, height_m, sill_m, entity_id of its contact sensor. Orientation is derived from the north angle.",
        json!({ "floor": sel_text("floor", false), "at": sel_object("[x, y]", false), "room": sel_text("room", false), "side": sel_text("north|south|east|west", false), "offset": sel_num("0..1 along the wall (default 0.5)", false), "width_m": sel_num("width", false), "height_m": sel_num("height", false), "sill_m": sel_num("sill height", false), "entity_id": sel_text("window contact", false), "name": sel_text("name", false) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::add_opening(p, v, true)),
    );
    reg(
        "add_stairs",
        "Add stairs",
        "Add stairs {floor, polygon | at+size, to_level}.",
        json!({ "floor": sel_text("floor", true), "polygon": sel_object("[[x,y]...]", false), "at": sel_object("[x,y]", false), "size": sel_object("[w,d]", false), "to_level": sel_num("level it leads to", false) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::add_stairs(p, v)),
    );
    reg(
        "add_emitter",
        "Add emitter",
        "Add a heating/cooling emitter: kind radiator|underfloor|mat|ac|wall_heating, room, at [x,y] or wall: exterior|north|south|east|west (radiators, AC, wall heating: snapped onto that wall), polygon (underfloor/mat; default = room), circuit, entity_id, extra_valves (further valves of the same water-heated floor / wall, which open together with entity_id), power_w, w_per_m2, length_m. wall_heating = water pipes in a wall panel (\"underwall\" heating): length_m along the wall (default: the wall minus 0.4 m), height_m (default 1.6), bottom_m (default 0.3), 100 W/m² of panel unless w_per_m2 / power_w; it is on a hydronic circuit like underfloor. Check the result with view_house_plan.",
        json!({ "kind": { "description": "emitter kind", "required": true, "selector": { "select": { "options": ["radiator", "underfloor", "mat", "ac", "wall_heating"] } } }, "room": sel_text("room", true), "at": sel_object("[x,y]", false), "wall": sel_text("exterior | north | south | east | west", false), "polygon": sel_object("coverage", false), "circuit": sel_text("circuit name", false), "entity_id": sel_text("valve / switch / climate", false), "extra_valves": sel_object("[entity ids of further valves]", false), "power_w": sel_num("watts", false), "w_per_m2": sel_num("W/m² (mats, wall heating)", false), "length_m": sel_num("radiator / wall panel length", false), "height_m": sel_num("wall heating panel height (default 1.6)", false), "bottom_m": sel_num("wall heating bottom edge above the floor (default 0.3)", false), "name": sel_text("name", false) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::add_emitter(p, v)),
    );
    reg(
        "move_emitter",
        "Move emitter",
        "Move an emitter (id, or entity_id, or room + kind): at [x,y] or to: exterior | north | south | east | west wall of its room (e.g. \"move the bathroom radiator to the outer wall\"). Also updates power_w / circuit / entity_id / extra_valves (replaces the list; [] = none) / length_m / height_m when given.",
        json!({ "id": sel_text("emitter id or entity_id", false), "room": sel_text("room", false), "kind": sel_text("kind", false), "at": sel_object("[x,y]", false), "to": sel_text("exterior | north | south | east | west", false), "power_w": sel_num("watts", false), "circuit": sel_text("circuit", false), "entity_id": sel_text("entity", false), "extra_valves": sel_object("[entity ids of further valves]", false), "length_m": sel_num("length", false), "height_m": sel_num("wall panel height", false) }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::move_emitter(p, v)),
    );
    reg(
        "place_device",
        "Place device",
        "Put a device on the plan: entity_id, floor, x/y (metres) or room (centre), height_m above the floor (floor 0.1, wall sensor 1.5, ceiling 2.5). The height sets the heating sensor role; the entity is moved to the room's area.",
        json!({ "entity_id": { "description": "entity", "required": true, "selector": { "entity": {} } }, "floor": sel_text("floor (floor_id also accepted)", false), "x": sel_num("x metres", false), "y": sel_num("y metres", false), "room": sel_text("room (instead of x/y)", false), "height_m": sel_num("mounting height", false) }),
        |h, v, ctx| edit::place_device(h, v, ctx, false),
    );
    reg(
        "move_device",
        "Move device",
        "Move a placed device: entity_id + any of x, y, floor, room, height_m (e.g. \"the hall sensor hangs at 1.5 m\").",
        json!({ "entity_id": { "description": "entity", "required": true, "selector": { "entity": {} } }, "floor": sel_text("floor", false), "x": sel_num("x", false), "y": sel_num("y", false), "room": sel_text("room", false), "height_m": sel_num("mounting height", false) }),
        |h, v, ctx| edit::place_device(h, v, ctx, true),
    );
    reg(
        "set_heat_source",
        "Set heat source",
        "Where the boiler / heat pump is: {floor, at [x,y] or room, name?, kind boiler|heat_pump|electric, entity_id?, power_entity?, angle_deg?}. Within 0.8 m of a wall it is hung flat on that wall (snapped_to_wall: true) and turned to match it; call with no position to re-snap the current one. angle_deg sets the direction explicitly (degrees of the wall line, 0 = along +x). Check the result with view_house_plan.",
        json!({ "floor": sel_text("floor", false), "at": sel_object("[x,y]", false), "room": sel_text("room", false), "name": sel_text("name", false), "kind": sel_text("boiler | heat_pump | electric", false), "entity_id": sel_text("on/off entity", false), "power_entity": sel_text("power sensor", false), "angle_deg": { "type": "number", "description": "wall direction in degrees; omit to snap to the nearest wall" } }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::set_heat_source(p, v)),
    );
    reg(
        "set_equipment",
        "Add / change equipment",
        "Add plant equipment, or change / move it (give its id). kind: hot_water_tank (DHW cylinder / heated water accumulator; capacity_l), water_pump (circulation pump), solar_panels (PV array; polygon, or size [along, across] centred on at, angle_deg = rotation, tilt_deg, peak_kw; room = cover that terrace / outdoor room; over an indoor room of the top floor it is drawn on the roof), battery (home battery; capacity_kwh). Position: at [x,y] (+ floor), or room (+ wall: exterior|north|south|east|west). Tanks, pumps and batteries stand flat against the nearest wall within 0.8 m (snapped_to_wall: true) unless angle_deg is given. entity_id = state (heater / pump switch, inverter, battery charge % sensor); power_entity = power sensor (solar output, battery charge +/discharge −). Remove with house.remove {id}. Check the result with view_house_plan.",
        json!({
            "id": sel_text("equipment id (existing = change it; new = create with this id)", false),
            "kind": { "description": "equipment kind (required when adding)", "selector": { "select": { "options": ["hot_water_tank", "water_pump", "solar_panels", "battery"] } } },
            "name": sel_text("name", false),
            "floor": sel_text("floor", false),
            "at": sel_object("[x,y] centre", false),
            "room": sel_text("room", false),
            "wall": sel_text("exterior | north | south | east | west", false),
            "angle_deg": { "type": "number", "description": "wall direction / array rotation in degrees; omit to snap to the nearest wall" },
            "entity_id": sel_text("state entity (switch, inverter, battery %)", false),
            "power_entity": sel_text("power sensor", false),
            "capacity_l": sel_num("tank litres", false),
            "capacity_kwh": sel_num("battery kWh", false),
            "peak_kw": sel_num("solar kWp", false),
            "polygon": sel_object("solar footprint [[x,y]...]", false),
            "size": sel_object("solar [along, across] metres", false),
            "tilt_deg": sel_num("solar tilt (default 30 roof / 15 terrace)", false)
        }),
        |h, v, ctx| edit::apply(h, ctx, |p| edit::set_equipment(p, v)),
    );
    reg(
        "import",
        "Import plan",
        "Import a plan from text formats: format roomplan (Apple RoomPlan CapturedRoom/CapturedStructure JSON), svg (rooms = labelled paths/rects/polygons), ha_svg (ha-floorplan SVG: ids area.* / room.* and entity ids), magicplan (XML), sketch (rect-based JSON), json (plan JSON). data = file text; px_per_m / known_length_m for SVG scale. apply=true saves it, otherwise only a preview. Images and PDFs go through the upload button (vision). Response: {plan, issues, areas, notes}.",
        json!({ "format": { "description": "format", "required": true, "selector": { "select": { "options": ["roomplan", "svg", "ha_svg", "magicplan", "sketch", "json"] } } }, "data": sel_text("file content", true), "px_per_m": sel_num("SVG pixels per metre", false), "apply": { "description": "save (default false)", "selector": { "boolean": {} } } }),
        |h, v, ctx| {
            let format = v.get("format").and_then(Value::as_str).unwrap_or("");
            let data = v.get("data").and_then(Value::as_str).unwrap_or("");
            let opts = import::Options { px_per_m: v.get("px_per_m").and_then(Value::as_f64), known_length_m: v.get("known_length_m").and_then(Value::as_f64) };
            let imp = import::import_text(format, data, &opts)?;
            let apply = v.get("apply").and_then(Value::as_bool).unwrap_or(false);
            let out = preview_or_apply(h, imp, apply, ctx)?;
            let plan: Option<HousePlan> = out.get("plan").cloned().and_then(|p| serde_json::from_value(p).ok());
            Ok(match plan {
                Some(p) => with_plan_hint(h, out, &p, !apply),
                None => out,
            })
        },
    );
    reg(
        "apply_draft",
        "Save drafted plan",
        "Save a plan the assistant drafted (draft_id from a validate / import / read_floor_plan result) as the home's plan. Only the last 10 drafts are kept.",
        json!({ "draft_id": sel_text("draft id", true) }),
        |h, v, ctx| {
            let id = v.get("draft_id").and_then(Value::as_str).unwrap_or_default();
            let plan = load_draft(h, id)?.ok_or_else(|| anyhow::anyhow!("draft {id} not found (only the last 10 drafts are kept)"))?;
            preview_or_apply(h, import::Imported::plain(plan), true, ctx)
        },
    );
}

/// Preview of an imported plan, kept as a draft with the chat preview hint ({plan, derived, issues, areas, notes, ui_hint}).
pub fn draft_from_import(hub: &Hub, imp: import::Imported) -> Result<Value> {
    let out = preview_or_apply(hub, imp, false, Context::new())?;
    let plan: Option<HousePlan> = out.get("plan").cloned().and_then(|p| serde_json::from_value(p).ok());
    Ok(match plan {
        Some(p) => with_plan_hint(hub, out, &p, true),
        None => out,
    })
}

/// Turn an import result into a preview (or save it).
pub fn preview_or_apply(hub: &Hub, imp: import::Imported, apply: bool, ctx: Context) -> Result<Value> {
    let mut plan = imp.plan;
    if apply {
        let (p, issues, carry) = replace::replace(hub, plan, true, ctx)?;
        let d = derive::derive(&p);
        return Ok(
            json!({ "plan": p, "derived": d, "issues": issues, "saved": true, "carried": carry, "notes": imp.notes, "i18n": imp.notes_i18n.as_ref().map(|n| json!({ "notes": n })) }),
        );
    }
    let issues = derive::normalize(&mut plan);
    // Replacing a stored plan: show where its devices end up (the preview plan carries them, so saving it keeps them).
    let carried = load(hub).map(|mut old| {
        let _ = derive::normalize(&mut old);
        replace::carry_placements(&old, &mut plan)
    });
    let areas = resolve_areas(hub, &mut plan, false);
    let d = derive::derive(&plan);
    Ok(
        json!({ "plan": plan, "derived": d, "issues": issues, "areas": areas, "needs_scale": imp.needs_scale, "notes": imp.notes, "i18n": imp.notes_i18n.as_ref().map(|n| json!({ "notes": n })), "saved": false, "replaces": carried }),
    )
}
