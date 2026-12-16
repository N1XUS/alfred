//! First-run interview: a short, scripted conversation that turns a fresh hub into a home that runs itself.
//!
//! Floors → rooms per floor → heating → emitters → devices into rooms → starter automations. Every answer is
//! applied immediately (the house plan is rebuilt with [`crate::house::layout`] and saved, so the 3D house
//! builds itself live). Works without any AI provider; the assistant / MCP drive the same steps through the
//! `onboarding.*` services. State lives at `onboarding/interview`.
//!
//! The interview starts on its own only on a hub without a house plan; `onboarding.restart` starts it again
//! (an existing plan is kept: the house steps are skipped).

use crate::core::{Context, Hub, Target};
use crate::house::{self, layout, layout::Emitters, layout::FloorSpec, layout::RoomSpec};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

mod describe;
pub use describe::Described;
/// Prompt pieces for the AI reader (used by [`crate::ai::Assistant::read_home_description`]).
pub mod describe_ai {
    pub use super::describe::{ai_prompt, AI_SYSTEM};
}

const K_STATE: &str = "onboarding/interview";
/// Serializes read-modify-write of the interview (UI + assistant may answer at once).
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Interview {
    /// active | done | skipped
    pub status: String,
    /// floors | rooms:N | heating | emitters | devices | ideas | done
    pub step: String,
    /// Previous steps (for back).
    #[serde(default)]
    pub history: Vec<String>,
    #[serde(default)]
    pub floors: Vec<FloorSpec>,
    /// boiler | heat_pump | electric | district | unknown
    #[serde(default)]
    pub heating: Option<String>,
    #[serde(default)]
    pub emitters: Option<Emitters>,
    /// The house plan was built by this interview (so later answers may rebuild it).
    #[serde(default)]
    pub owns_plan: bool,
    /// Areas this interview created (removed again when their room goes away).
    #[serde(default)]
    pub areas_created: Vec<String>,
    /// (device id, room name) the user confirmed.
    #[serde(default)]
    pub placed: Vec<(String, String)>,
    /// Automations created from starter ideas.
    #[serde(default)]
    pub automations: Vec<String>,
    pub started: DateTime<Utc>,
    #[serde(default)]
    pub first_automation: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished: Option<DateTime<Utc>>,
}

impl Interview {
    fn new(has_plan: bool) -> Self {
        Self {
            status: "active".into(),
            step: if has_plan { "heating".into() } else { "floors".into() },
            history: vec![],
            floors: vec![],
            heating: None,
            emitters: None,
            owns_plan: false,
            areas_created: vec![],
            placed: vec![],
            automations: vec![],
            started: Utc::now(),
            first_automation: None,
            finished: None,
        }
    }
}

/// An answer: one choice, several choices (rooms / devices / ideas by id) and/or free text.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub choice: Option<String>,
    #[serde(default)]
    pub choices: Option<Vec<String>>,
    #[serde(default)]
    pub text: Option<String>,
    /// Devices step: devices given a room by hand.
    #[serde(default)]
    pub assign: Option<Vec<Assign>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Assign {
    pub id: String,
    pub room: String,
}

fn load(hub: &Hub) -> Option<Interview> {
    hub.storage.get::<Interview>(K_STATE).ok().flatten()
}

fn store(hub: &Hub, iv: &Interview) -> Result<()> {
    hub.storage.set(K_STATE, iv)
}

/// Current interview; a hub with no house plan and no interview yet gets a fresh one.
fn current(hub: &Hub) -> Option<Interview> {
    load(hub).or_else(|| house::load(hub).is_none().then(|| Interview::new(false)))
}

const FLOOR_NAMES: [&str; 4] = ["Ground floor", "First floor", "Second floor", "Third floor"];

/// "Which rooms are on the first floor?": a default floor name by its number, else the name.
fn floor_question(iv: &Interview, i: usize) -> Msg {
    let name = iv.floors.get(i).map(|f| f.name.clone()).unwrap_or_default();
    let floor = if FLOOR_NAMES.get(i).is_some_and(|d| *d == name) { i.to_string() } else { "other".into() };
    Msg::new("interview.rooms.question_floor").p("floor", floor).p("name", name.to_lowercase())
}

/// Default room chips for a floor (pre-selected = typical).
fn room_defaults(floors: usize, i: usize) -> Vec<(&'static str, bool)> {
    if floors <= 1 {
        vec![
            ("Living room", true),
            ("Kitchen", true),
            ("Hall", true),
            ("Bedroom", true),
            ("Bathroom", true),
            ("Bedroom 2", false),
            ("Office", false),
            ("WC", false),
            ("Dining room", false),
            ("Storage", false),
        ]
    } else if i == 0 {
        vec![
            ("Living room", true),
            ("Kitchen", true),
            ("Hall", true),
            ("WC", true),
            ("Dining room", false),
            ("Office", false),
            ("Utility room", false),
            ("Garage", false),
            ("Bedroom", false),
            ("Bathroom", false),
        ]
    } else {
        vec![
            ("Bedroom", true),
            ("Bedroom 2", true),
            ("Bathroom", true),
            ("Landing", true),
            ("Bedroom 3", false),
            ("Office", false),
            ("WC", false),
            ("Storage", false),
        ]
    }
}

fn heated_by_water(h: Option<&str>) -> bool {
    matches!(h, Some("boiler" | "heat_pump" | "district"))
}

/// Steps from `from` onward, given the answers so far (for progress + next).
fn plan_steps(iv: &Interview) -> Vec<String> {
    let mut s = vec![];
    // house steps only when this interview builds the plan (it started at floors)
    let house_steps = iv.history.iter().any(|h| h == "floors") || iv.step == "floors" || iv.step.starts_with("rooms:");
    if house_steps {
        s.push("floors".to_owned());
        for i in 0..iv.floors.len().max(1) {
            s.push(format!("rooms:{i}"));
        }
    }
    s.push("heating".into());
    if heated_by_water(iv.heating.as_deref()) || iv.heating.is_none() {
        s.push("emitters".into());
    }
    s.push("devices".into());
    s.push("ideas".into());
    s
}

fn next_step(iv: &Interview) -> String {
    let steps = plan_steps(iv);
    let i = steps.iter().position(|x| *x == iv.step);
    match i {
        Some(i) => steps.get(i + 1).cloned().unwrap_or_else(|| "done".into()),
        None => "done".into(),
    }
}

// ---------------------------------------------------------------- devices + ideas

/// Does a device name mention a room? Whole words only, and a numbered room in the name must be that room
/// ("Bedroom 4 Radiator" is not in "Bedroom"; "Bedroom 2 Lamp" is in "Bedroom 2").
fn names_room(device: &str, room: &str) -> bool {
    let d = device.to_lowercase();
    let r = room.to_lowercase();
    if r.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(i) = d[start..].find(&r) {
        let a = start + i;
        let b = a + r.len();
        let before = d[..a].chars().last().is_none_or(|c| !c.is_alphanumeric());
        let rest = &d[b..];
        let after = rest.chars().next().is_none_or(|c| !c.is_alphanumeric());
        let numbered = rest.starts_with(' ') && rest.trim_start().chars().next().is_some_and(|c| c.is_ascii_digit());
        if before && after && !numbered {
            return true;
        }
        start = b;
    }
    false
}

/// The hub's own devices (host monitor, sun …): not something to put in a room.
const INTERNAL_PLATFORMS: [&str; 5] = ["system_monitor", "sun", "backup", "update", "alfred"];

/// Devices without an area, matched to a room by name ("Kitchen ceiling" → Kitchen). Unmatched ones are
/// counted only.
fn device_proposals(hub: &Hub) -> (Vec<Value>, Vec<Value>) {
    let Some(plan) = house::load(hub) else { return (vec![], vec![]) };
    let mut rooms: Vec<String> = plan.rooms().filter(|(_, r)| !r.outdoor()).map(|(_, r)| r.name.clone()).collect();
    // longest names first: "Bedroom 2" before "Bedroom"
    rooms.sort_by_key(|r| std::cmp::Reverse(r.len()));
    let mut out = vec![];
    let mut unplaced = vec![];
    for d in hub.registry.devices().into_iter().filter(|d| d.area_id.is_none() && !INTERNAL_PLATFORMS.contains(&d.platform.as_str())) {
        match rooms.iter().find(|r| names_room(&d.name, r)) {
            Some(room) => out.push(json!({ "id": d.id, "label": d.name, "room": room, "selected": true })),
            None => unplaced.push(json!({ "id": d.id, "label": d.name })),
        }
    }
    (out, unplaced)
}

/// A free spot for one more device in a room: around (not on) the room's label, away from devices already
/// there, inside the outline. (floor index, point)
fn spot(plan: &house::HousePlan, room: &str) -> Option<(usize, house::geom::Pt)> {
    let (fi, ri) = house::edit::find_room(plan, room)?;
    let f = &plan.floors[fi];
    let poly = &f.rooms[ri].polygon;
    let c = house::geom::label_point(poly);
    let b = house::geom::bbox(poly.iter().copied());
    let (w, d) = (b[2] - b[0], b[3] - b[1]);
    let taken: Vec<house::geom::Pt> = plan.placements.iter().filter(|p| p.floor_id == f.id).map(|p| [p.x, p.y]).collect();
    let free = |q: house::geom::Pt| taken.iter().all(|t| house::geom::dist(*t, q) > 0.5);
    let ring = [[0.3, 0.3], [-0.3, 0.3], [0.3, -0.3], [-0.3, -0.3], [0.0, 0.38], [0.38, 0.0], [-0.38, 0.0], [0.0, -0.38]];
    for k in [1.0, 0.6] {
        for o in ring {
            let q = [c[0] + o[0] * w * k, c[1] + o[1] * d * k];
            if house::geom::contains(poly, q) && free(q) {
                return Some((fi, q));
            }
        }
    }
    Some((fi, c))
}

/// Room names of the plan (for picking a room by hand).
fn room_names(hub: &Hub) -> Vec<String> {
    house::load(hub).map(|p| p.rooms().filter(|(_, r)| !r.outdoor()).map(|(_, r)| r.name.clone()).collect()).unwrap_or_default()
}

/// Put a device in a room: its area, and its main entity on the plan.
fn place(hub: &Hub, iv: &mut Interview, id: &str, room: &str, ctx: Context) {
    let area = house::load(hub).and_then(|p| p.rooms().find(|(_, r)| r.name == room).and_then(|(_, r)| r.area_id.clone()));
    let Some(area) = area else { return };
    if hub.registry.update_device(id, |d| d.area_id = Some(area.clone())).is_none() {
        return;
    }
    if let Some(entity) = primary_entity(hub, id) {
        let at = house::load(hub).and_then(|p| spot(&p, room).map(|(fi, at)| (p.floors[fi].id.clone(), at)));
        let v = match at {
            Some((floor, at)) => json!({ "entity_id": entity, "floor_id": floor, "x": at[0], "y": at[1] }),
            None => json!({ "entity_id": entity, "room": room }),
        };
        if let Err(e) = house::edit::place_device(hub, &v, ctx, false) {
            tracing::warn!("onboarding: placing {entity} failed: {e:#}");
        }
    }
    iv.placed.retain(|(d, _)| d != id);
    iv.placed.push((id.to_owned(), room.to_owned()));
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value, ctx: Context) -> Result<Value> {
    let data: Map<String, Value> = data.as_object().cloned().unwrap_or_default();
    Ok(hub.call_service(domain, service, Target::default(), data, ctx).await?.response)
}

/// Starter ideas: the learning engine's device templates (motion → lights, window → heating, leak → valve …),
/// refreshed now so the rooms just created count.
async fn ideas(hub: &Arc<Hub>, ctx: Context) -> Vec<Value> {
    if !hub.services.has("learning", "retrain") {
        return vec![];
    }
    if let Err(e) = call(hub, "learning", "retrain", json!({}), ctx.clone()).await {
        tracing::warn!("onboarding: refreshing suggestions failed: {e:#}");
    }
    let r = call(hub, "learning", "get_suggestions", json!({ "state": "new", "limit": 6, "include_draft": false }), ctx).await.unwrap_or_default();
    r.get("suggestions")
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter(|s| s.get("kind").and_then(Value::as_str) == Some("device"))
                .take(3)
                .map(|s| json!({ "id": s["id"], "label": s["title"], "why": s["why"], "selected": true }))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- house

fn heat_kind(h: Option<&str>) -> Option<&'static str> {
    match h {
        Some("boiler" | "district") => Some("boiler"),
        Some("heat_pump") => Some("heat_pump"),
        Some("electric") => Some("electric"),
        _ => None,
    }
}

/// Rebuild + save the plan from the answers (only a plan this interview owns), keep confirmed device
/// placements, and drop areas whose room went away.
fn rebuild(hub: &Hub, iv: &mut Interview, ctx: Context) -> Result<()> {
    if !iv.owns_plan && house::load(hub).is_some() {
        // A plan the user brought: only fill in a missing heat source.
        if let (Some(mut plan), Some(kind)) = (house::load(hub), heat_kind(iv.heating.as_deref())) {
            if plan.heat_source.is_none() {
                if let Some(built) = layout_heat_source(&plan, kind) {
                    plan.heat_source = Some(built);
                    house::save(hub, plan, true, ctx)?;
                }
            }
        }
        return Ok(());
    }
    if !iv.floors.iter().any(|f| !f.rooms.is_empty()) {
        return Ok(());
    }
    let mut plan = layout::build(&iv.floors, iv.emitters, heat_kind(iv.heating.as_deref()))?;
    for (device, room) in &iv.placed {
        if let Some(entity) = primary_entity(hub, device) {
            if let Some((fi, at)) = spot(&plan, room) {
                let floor_id = plan.floors[fi].id.clone();
                plan.placements.push(house::Placement { entity_id: entity, floor_id, x: at[0], y: at[1], height_m: 1.5 });
            }
        }
    }
    let before: BTreeSet<String> = hub.registry.areas().into_iter().map(|a| a.id).collect();
    let (saved, _) = house::save(hub, plan, true, ctx)?;
    iv.owns_plan = true;
    for a in hub.registry.areas() {
        if !before.contains(&a.id) && !iv.areas_created.contains(&a.id) {
            iv.areas_created.push(a.id);
        }
    }
    let used: BTreeSet<String> = saved.rooms().filter_map(|(_, r)| r.area_id.clone()).collect();
    iv.areas_created.retain(|a| {
        if used.contains(a) {
            return true;
        }
        hub.registry.delete_area(a);
        false
    });
    Ok(())
}

fn layout_heat_source(plan: &house::HousePlan, kind: &str) -> Option<house::HeatSource> {
    let specs: Vec<FloorSpec> = plan
        .floors
        .iter()
        .map(|f| FloorSpec {
            name: f.name.clone(),
            level: f.level,
            rooms: f.rooms.iter().map(|r| RoomSpec { name: r.name.clone(), kind: r.kind.clone() }).collect(),
        })
        .collect();
    let built = layout::build(&specs, None, Some(kind)).ok()?;
    let hs = built.heat_source?;
    // Same room name on the real plan: its label point.
    let room = built.floors.iter().find_map(|f| f.rooms.iter().find(|r| house::geom::contains(&r.polygon, hs.at)).map(|r| r.name.clone()))?;
    let (pfi, pri) = house::edit::find_room(plan, &room)?;
    let f = &plan.floors[pfi];
    Some(house::HeatSource { floor_id: f.id.clone(), at: house::geom::label_point(&f.rooms[pri].polygon), ..hs })
}

/// The entity drawn for a device on the plan: a light / climate / sensor before diagnostics.
fn primary_entity(hub: &Hub, device_id: &str) -> Option<String> {
    let mut ents = hub.registry.entities_of_device(device_id);
    let rank = |e: &str| match e.split('.').next().unwrap_or("") {
        "light" | "climate" | "cover" | "lock" | "fan" | "media_player" => 0,
        "switch" | "binary_sensor" => 1,
        "sensor" => 2,
        _ => 3,
    };
    ents.sort_by_key(|e| rank(e));
    ents.into_iter().next()
}

// ---------------------------------------------------------------- view

fn choice(id: &str, label: &str, selected: bool) -> Value {
    json!({ "id": id, "label": label, "selected": selected })
}

/// A choice whose label comes from the hub catalog (`label` English + `i18n`).
fn choice_msg(id: &str, label: &'static str, selected: bool) -> Value {
    let m = Msg::new(label);
    json!({ "id": id, "label": m.en(), "selected": selected, "i18n": crate::i18n::fields(&[("label", &m)]) })
}

/// `question`, `hint` (and `placeholder`) of a step: English fields + `i18n` (keys `interview.*`).
fn texts(question: Msg, hint: Msg, placeholder: Option<Msg>) -> Value {
    let mut pairs = vec![("question", &question), ("hint", &hint)];
    if let Some(p) = &placeholder {
        pairs.push(("placeholder", p));
    }
    let mut v = json!({ "question": question.en(), "hint": hint.en(), "i18n": crate::i18n::fields(&pairs) });
    if let Some(p) = &placeholder {
        v["placeholder"] = json!(p.en());
    }
    v
}

/// What the UI / assistant shows for the current step.
async fn view(hub: &Arc<Hub>, iv: &Interview, ctx: Context) -> Value {
    let steps = plan_steps(iv);
    let index = steps.iter().position(|s| *s == iv.step).unwrap_or(steps.len());
    let base = json!({
        "active": iv.status == "active",
        "status": iv.status,
        "step": iv.step,
        "index": index,
        "total": steps.len(),
        "can_back": !iv.history.is_empty() && iv.status == "active",
        "house_from_interview": iv.owns_plan,
        "elapsed_s": (iv.finished.unwrap_or_else(Utc::now) - iv.started).num_seconds(),
        // a free-form description can answer this step (onboarding.describe)
        "can_describe": iv.status == "active" && (["floors", "heating", "emitters"].contains(&iv.step.as_str()) || iv.step.starts_with("rooms:")),
    });
    let mut v = base;
    let set = |v: &mut Value, extra: Value| {
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
    };
    let step = iv.step.as_str();
    if iv.status != "active" || step == "done" {
        set(&mut v, json!({ "kind": "done", "summary": summary(hub, iv) }));
        return v;
    }
    match step {
        "floors" => {
            let n = iv.floors.len();
            set(&mut v, texts(Msg::new("interview.floors.question"), Msg::new("interview.floors.hint"), None));
            set(
                &mut v,
                json!({
                    "kind": "choice",
                    "choices": [
                        choice_msg("1", "interview.floors.one", n == 1),
                        choice_msg("2", "interview.floors.two", n == 2),
                        choice_msg("3", "interview.floors.three", n == 3),
                        choice_msg("4", "interview.floors.four", n == 4),
                    ],
                    "allow_text": false,
                }),
            );
        }
        s if s.starts_with("rooms:") => {
            let i: usize = s[6..].parse().unwrap_or(0);
            let have: Vec<String> = iv.floors.get(i).map(|f| f.rooms.iter().map(|r| r.name.clone()).collect()).unwrap_or_default();
            let mut choices: Vec<Value> = vec![];
            for (name, on) in room_defaults(iv.floors.len(), i) {
                let selected = if have.is_empty() { on } else { have.iter().any(|h| h.eq_ignore_ascii_case(name)) };
                choices.push(choice(name, name, selected));
            }
            for h in &have {
                if !choices.iter().any(|c| c["id"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(h))) {
                    choices.push(choice(h, h, true));
                }
            }
            let question = if iv.floors.len() <= 1 { Msg::new("interview.rooms.question") } else { floor_question(iv, i) };
            set(&mut v, texts(question, Msg::new("interview.rooms.hint"), Some(Msg::new("interview.rooms.placeholder"))));
            set(&mut v, json!({ "kind": "multi", "choices": choices, "allow_text": true }));
        }
        "heating" => {
            let h = iv.heating.as_deref();
            set(&mut v, texts(Msg::new("interview.heating.question"), Msg::new("interview.heating.hint"), None));
            set(
                &mut v,
                json!({
                    "kind": "choice",
                    "choices": [
                        choice_msg("boiler", "interview.heating.boiler", h == Some("boiler")),
                        choice_msg("heat_pump", "interview.heating.heat_pump", h == Some("heat_pump")),
                        choice_msg("electric", "interview.heating.electric", h == Some("electric")),
                        choice_msg("district", "interview.heating.district", h == Some("district")),
                        choice_msg("unknown", "interview.not_sure", h == Some("unknown")),
                    ],
                    "allow_text": false,
                }),
            );
        }
        "emitters" => {
            let e = iv.emitters;
            let mut choices = vec![
                choice_msg("radiators", "interview.emitters.radiators", e == Some(Emitters::Radiators)),
                choice_msg("underfloor", "interview.emitters.underfloor", e == Some(Emitters::Underfloor)),
            ];
            if iv.floors.len() > 1 {
                choices.push(choice_msg("mixed", "interview.emitters.mixed", e == Some(Emitters::Mixed)));
            }
            choices.push(choice_msg("unknown", "interview.not_sure", false));
            set(&mut v, texts(Msg::new("interview.emitters.question"), Msg::new("interview.emitters.hint"), None));
            set(&mut v, json!({ "kind": "choice", "choices": choices, "allow_text": false }));
        }
        "devices" => {
            let (items, unplaced) = device_proposals(hub);
            let unmatched = unplaced.len();
            let question = match (items.len(), unmatched) {
                (0, 0) => Msg::new("interview.devices.question_none"),
                (0, n) => Msg::new("interview.devices.question_unplaced").p("n", n),
                (n, _) => Msg::new("interview.devices.question_found").p("n", n),
            };
            let hint = Msg::new(match (items.len(), unmatched) {
                (0, 0) => "interview.devices.hint_none",
                (0, _) => "interview.devices.hint_pick",
                (_, 0) => "interview.devices.hint_untick",
                _ => "interview.devices.hint_untick_pick",
            });
            set(&mut v, texts(question, hint, None));
            set(
                &mut v,
                json!({
                    "kind": "devices",
                    "items": items,
                    "unmatched": unmatched,
                    // the rest, to give a room by hand (first 30)
                    "unplaced": unplaced.into_iter().take(30).collect::<Vec<_>>(),
                    "rooms": room_names(hub),
                }),
            );
        }
        "ideas" => {
            let items = ideas(hub, ctx).await;
            let (q, h) = if items.is_empty() {
                ("interview.ideas.question_none", "interview.ideas.hint_none")
            } else {
                ("interview.ideas.question", "interview.ideas.hint")
            };
            set(&mut v, texts(Msg::new(q), Msg::new(h), None));
            set(&mut v, json!({ "kind": "ideas", "items": items }));
        }
        _ => {}
    }
    v
}

fn summary(hub: &Hub, iv: &Interview) -> Value {
    let plan = house::load(hub);
    let floors = plan.as_ref().map(|p| p.floors.len()).unwrap_or(0);
    let rooms = plan.as_ref().map(|p| p.rooms().filter(|(_, r)| !r.outdoor()).count()).unwrap_or(0);
    let heating = match iv.heating.as_deref() {
        Some("boiler") => "a boiler",
        Some("heat_pump") => "a heat pump",
        Some("electric") => "electric heaters",
        Some("district") => "district heating",
        _ => "",
    };
    json!({
        "floors": floors,
        "rooms": rooms,
        "heating": heating,
        // boiler | heat_pump | electric | district (for the UI's own wording)
        "heating_kind": iv.heating.as_deref().filter(|h| !heating.is_empty() && *h != "unknown"),
        "devices": iv.placed.len(),
        "automations": iv.automations.len(),
        "minutes_to_first_automation": iv.first_automation.map(|t| ((t - iv.started).num_seconds() as f64 / 60.0 * 10.0).round() / 10.0),
    })
}

// ---------------------------------------------------------------- answers

fn rooms_from(a: &Answer) -> Vec<RoomSpec> {
    let mut out: Vec<RoomSpec> = a
        .choices
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .map(|c| RoomSpec { kind: Some(layout::kind_of(&c).to_owned()), name: c.trim().to_owned() })
        .collect();
    if let Some(t) = a.text.as_deref() {
        for r in layout::parse_rooms(t) {
            if !out.iter().any(|o| o.name.eq_ignore_ascii_case(&r.name)) {
                out.push(r);
            }
        }
    }
    out.truncate(30);
    out
}

fn set_floors(iv: &mut Interview, n: usize) {
    iv.floors.truncate(n);
    while iv.floors.len() < n {
        let i = iv.floors.len();
        iv.floors.push(FloorSpec { name: FLOOR_NAMES[i].into(), level: i as i32, rooms: vec![] });
    }
    if n == 1 {
        iv.floors[0].name = "Ground floor".into();
    }
}

/// Rooms changed: a device confirmed for a room that is gone loses its spot.
fn forget_lost_rooms(iv: &mut Interview) {
    let names: BTreeSet<String> = iv.floors.iter().flat_map(|f| f.rooms.iter().map(|r| r.name.to_lowercase())).collect();
    iv.placed.retain(|(_, r)| names.contains(&r.to_lowercase()));
}

fn one_choice(a: &Answer) -> Option<String> {
    a.choice
        .clone()
        .or_else(|| a.choices.as_ref().and_then(|c| c.first().cloned()))
        .or_else(|| a.text.clone())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
}

async fn apply_answer(hub: &Arc<Hub>, iv: &mut Interview, a: &Answer, ctx: Context) -> Result<()> {
    let step = iv.step.clone();
    match step.as_str() {
        "floors" => {
            let c = one_choice(a).ok_or_else(|| anyhow!("how many floors? (1 to 4)"))?;
            let n: usize = c
                .split_whitespace()
                .find_map(|w| w.parse().ok().or_else(|| ["one", "two", "three", "four"].iter().position(|x| *x == w).map(|i| i + 1)))
                .ok_or_else(|| anyhow!("how many floors? (1 to 4)"))?;
            if !(1..=4).contains(&n) {
                bail!("Alfred handles 1 to 4 floors for now");
            }
            set_floors(iv, n);
            rebuild(hub, iv, ctx)?;
        }
        s if s.starts_with("rooms:") => {
            let i: usize = s[6..].parse().unwrap_or(0);
            let rooms = rooms_from(a);
            if rooms.is_empty() {
                bail!("name at least one room");
            }
            let f = iv.floors.get_mut(i).ok_or_else(|| anyhow!("no floor {i}"))?;
            f.rooms = rooms;
            forget_lost_rooms(iv);
            rebuild(hub, iv, ctx)?;
        }
        "heating" => {
            let mut c = one_choice(a).ok_or_else(|| anyhow!("pick how the home is heated"))?;
            if !["boiler", "heat_pump", "electric", "district", "unknown"].contains(&c.as_str()) {
                // typed: "gas combi", "air source heat pump"
                c = describe::heating_of(&c).unwrap_or(c);
            }
            if !["boiler", "heat_pump", "electric", "district", "unknown"].contains(&c.as_str()) {
                bail!("unknown heating '{c}' (boiler, heat_pump, electric, district or unknown)");
            }
            iv.heating = Some(c.clone());
            if !heated_by_water(Some(&c)) {
                iv.emitters = None;
            }
            rebuild(hub, iv, ctx)?;
        }
        "emitters" => {
            let mut c = one_choice(a).ok_or_else(|| anyhow!("pick what warms the rooms"))?;
            if !["radiators", "underfloor", "mixed", "unknown"].contains(&c.as_str()) {
                c = describe::emitters_of(&c).unwrap_or(c);
            }
            iv.emitters = match c.as_str() {
                "radiators" => Some(Emitters::Radiators),
                "underfloor" => Some(Emitters::Underfloor),
                "mixed" => Some(Emitters::Mixed),
                "unknown" => None,
                other => bail!("unknown emitters '{other}' (radiators, underfloor, mixed or unknown)"),
            };
            rebuild(hub, iv, ctx)?;
        }
        "devices" => {
            // check the hand-picked rooms first: a bad answer changes nothing
            let rooms = room_names(hub);
            let mut by_hand = vec![];
            for x in a.assign.clone().unwrap_or_default() {
                let Some(room) = rooms.iter().find(|r| r.eq_ignore_ascii_case(&x.room)) else { bail!("no room '{}'", x.room) };
                if hub.registry.device(&x.id).is_none() {
                    bail!("no device '{}'", x.id);
                }
                by_hand.push((x.id, room.clone()));
            }
            let (items, _) = device_proposals(hub);
            let chosen: BTreeSet<String> = a.choices.clone().unwrap_or_default().into_iter().collect();
            for it in items {
                let (Some(id), Some(room)) = (it["id"].as_str(), it["room"].as_str()) else { continue };
                if chosen.contains(id) {
                    place(hub, iv, id, room, ctx.clone());
                }
            }
            for (id, room) in by_hand {
                place(hub, iv, &id, &room, ctx.clone());
            }
        }
        "ideas" => {
            for id in a.choices.clone().unwrap_or_default() {
                let r = call(hub, "learning", "accept_suggestion", json!({ "id": id }), ctx.clone()).await?;
                if let Some(aid) = r.get("automation_id").and_then(Value::as_str) {
                    iv.automations.push(aid.to_owned());
                    iv.first_automation.get_or_insert_with(Utc::now);
                }
            }
        }
        _ => bail!("the interview is finished"),
    }
    Ok(())
}

fn advance(iv: &mut Interview) {
    let next = next_step(iv);
    iv.history.push(iv.step.clone());
    iv.step = next;
    if iv.step == "done" {
        iv.status = "done".into();
        iv.finished = Some(Utc::now());
    }
}

// ---------------------------------------------------------------- public API

/// Current question (`{active:false}` when there is no interview).
pub async fn get(hub: &Arc<Hub>, ctx: Context) -> Value {
    let _g = LOCK.lock().await;
    match current(hub) {
        Some(iv) => view(hub, &iv, ctx).await,
        None => json!({ "active": false, "status": "none" }),
    }
}

/// Answer the current step and move on.
pub async fn answer(hub: &Arc<Hub>, a: Answer, ctx: Context) -> Result<Value> {
    let _g = LOCK.lock().await;
    let mut iv = current(hub).ok_or_else(|| anyhow!("no interview running (onboarding.restart starts one)"))?;
    if iv.status != "active" {
        bail!("the interview is finished (onboarding.restart starts it again)");
    }
    apply_answer(hub, &mut iv, &a, ctx.clone()).await?;
    advance(&mut iv);
    store(hub, &iv)?;
    Ok(view(hub, &iv, ctx).await)
}

/// Skip the current step (`all`: end the interview; the house built so far stays).
pub async fn skip(hub: &Arc<Hub>, all: bool, ctx: Context) -> Result<Value> {
    let _g = LOCK.lock().await;
    let mut iv = current(hub).ok_or_else(|| anyhow!("no interview running"))?;
    if all {
        iv.status = if iv.automations.is_empty() && !iv.owns_plan { "skipped".into() } else { "done".into() };
        iv.history.push(iv.step.clone());
        iv.step = "done".into();
        iv.finished = Some(Utc::now());
    } else {
        if iv.step == "floors" || iv.step.starts_with("rooms:") {
            bail!("the house steps can't be skipped one by one; skip the whole interview instead");
        }
        advance(&mut iv);
    }
    store(hub, &iv)?;
    Ok(view(hub, &iv, ctx).await)
}

/// Go back one step (answers are kept and shown pre-selected).
pub async fn back(hub: &Arc<Hub>, ctx: Context) -> Result<Value> {
    let _g = LOCK.lock().await;
    let mut iv = current(hub).ok_or_else(|| anyhow!("no interview running"))?;
    let prev = iv.history.pop().ok_or_else(|| anyhow!("already at the first question"))?;
    iv.step = prev;
    iv.status = "active".into();
    iv.finished = None;
    store(hub, &iv)?;
    Ok(view(hub, &iv, ctx).await)
}

/// Start again. An existing house plan is kept (the interview starts at heating).
pub async fn restart(hub: &Arc<Hub>, ctx: Context) -> Result<Value> {
    let _g = LOCK.lock().await;
    let iv = Interview::new(house::load(hub).is_some());
    store(hub, &iv)?;
    Ok(view(hub, &iv, ctx).await)
}

// ---------------------------------------------------------------- free-form answers

/// Reads a description with the configured AI provider (set by `main` once the assistant exists). Returns
/// the provider's JSON; it fails when no provider is set up, and the local reader takes over.
pub type Reader = Arc<dyn Fn(String) -> futures::future::BoxFuture<'static, Result<Value>> + Send + Sync>;
static READER: OnceLock<Reader> = OnceLock::new();

pub fn set_reader(r: Reader) {
    let _ = READER.set(r);
}

/// What a description says: the AI reader when it is set up and answers sensibly, else the local reader.
async fn understand(text: &str) -> (Described, &'static str) {
    if let Some(r) = READER.get() {
        match tokio::time::timeout(std::time::Duration::from_secs(45), r(text.to_owned())).await {
            Ok(Ok(v)) => match Described::from_ai(&v) {
                Ok(d) if !d.is_empty() => return (d, "ai"),
                Ok(_) => {}
                Err(e) => tracing::debug!("onboarding: AI description unusable: {e:#}"),
            },
            Ok(Err(e)) => tracing::debug!("onboarding: AI reader: {e:#}"),
            Err(_) => tracing::warn!("onboarding: AI reader timed out; using the local reader"),
        }
    }
    (describe::read(text), "local")
}

/// Is `step` answered (for jumping past what a description already covered)?
fn answered(iv: &Interview, step: &str) -> bool {
    match step {
        "floors" => !iv.floors.is_empty(),
        s if s.starts_with("rooms:") => s[6..].parse::<usize>().ok().and_then(|i| iv.floors.get(i)).is_some_and(|f| !f.rooms.is_empty()),
        "heating" => iv.heating.is_some(),
        "emitters" => iv.emitters.is_some() || iv.history.iter().any(|h| h == "emitters"),
        other => iv.history.iter().any(|h| h == other),
    }
}

/// Answer with a description in the user's own words ("two floors, kitchen and living room downstairs, 3
/// bedrooms upstairs, gas boiler with radiators"). Fills every answer it covers, rebuilds the house, and
/// moves to the first question still open. The reply adds `understood` ({by: ai | local, floors, rooms,
/// heating, emitters}) so the UI can say what it took from the text.
pub async fn describe(hub: &Arc<Hub>, text: &str, ctx: Context) -> Result<Value> {
    let text = text.trim();
    if text.is_empty() {
        bail!("tell me about your home first");
    }
    if text.chars().count() > 2000 {
        bail!("that's a lot; a few sentences are enough");
    }
    {
        let _g = LOCK.lock().await;
        let iv = current(hub).ok_or_else(|| anyhow!("no interview running (onboarding.restart starts one)"))?;
        if iv.status != "active" {
            bail!("the interview is finished (onboarding.restart starts it again)");
        }
    }
    // the AI call can take seconds: read first, then take the lock
    let (d, by) = understand(text).await;
    if d.is_empty() {
        bail!("I couldn't pick out floors, rooms or heating from that. Try something like \"Two floors: kitchen, living room and WC downstairs; 3 bedrooms and a bathroom upstairs. Gas boiler with radiators.\"");
    }
    let _g = LOCK.lock().await;
    let mut iv = current(hub).ok_or_else(|| anyhow!("no interview running"))?;
    if iv.status != "active" {
        bail!("the interview is finished");
    }
    let house_steps = plan_steps(&iv).iter().any(|s| s == "floors");
    let mut took = Map::new();
    if house_steps {
        if let Some(n) = d.floors {
            set_floors(&mut iv, n);
            took.insert("floors".into(), json!(n));
        }
        let mut count = 0;
        for (i, rooms) in d.rooms.iter().enumerate() {
            if let (false, Some(f)) = (rooms.is_empty(), iv.floors.get_mut(i)) {
                f.rooms = rooms.clone();
                count += rooms.len();
            }
        }
        if count > 0 {
            took.insert("rooms".into(), json!(count));
        }
        forget_lost_rooms(&mut iv);
    }
    if let Some(h) = &d.heating {
        iv.heating = Some(h.clone());
        if !heated_by_water(Some(h)) {
            iv.emitters = None;
        }
        took.insert("heating".into(), json!(h));
    }
    if let (Some(e), true) = (&d.emitters, iv.heating.is_none() || heated_by_water(iv.heating.as_deref())) {
        iv.emitters = match e.as_str() {
            "radiators" => Some(Emitters::Radiators),
            "underfloor" => Some(Emitters::Underfloor),
            _ if iv.floors.len() > 1 => Some(Emitters::Mixed),
            _ => Some(Emitters::Underfloor),
        };
        took.insert("emitters".into(), json!(e));
    }
    if took.is_empty() {
        bail!("this home's layout is already set; tell me about the heating instead (e.g. \"gas boiler with radiators\")");
    }
    rebuild(hub, &mut iv, ctx.clone())?;
    // go to the first open question; the ones before it become history (so back walks through them)
    let steps = plan_steps(&iv);
    let target = steps.iter().find(|s| !answered(&iv, s)).cloned().unwrap_or_else(|| "devices".into());
    let at = steps.iter().position(|s| *s == target).unwrap_or(0);
    iv.history = steps[..at].to_vec();
    iv.step = target;
    store(hub, &iv)?;
    took.insert("by".into(), json!(by));
    let mut v = view(hub, &iv, ctx).await;
    if let Some(o) = v.as_object_mut() {
        o.insert("understood".into(), Value::Object(took));
    }
    Ok(v)
}

fn answer_from(call: &crate::core::ServiceCall) -> Answer {
    serde_json::from_value(Value::Object(call.data.clone())).unwrap_or_default()
}

/// Register `onboarding.*` (the assistant / MCP get them as tools).
pub fn register_services(hub: &Arc<Hub>) {
    type Fut = futures::future::BoxFuture<'static, Result<Value>>;
    let reg = |svc: &str, name: &str, desc: &str, fields: Value, op: fn(Arc<Hub>, crate::core::ServiceCall) -> Fut| {
        // Reading the interview is for everyone; answering it rebuilds the house plan.
        let access = if svc == "get" { crate::core::Access::Control } else { crate::core::Access::Admin };
        hub.register_service_access(
            access,
            "onboarding",
            svc,
            name,
            desc,
            fields,
            Arc::new(move |hub: Arc<Hub>, call: crate::core::ServiceCall| op(hub, call)),
        );
    };
    reg(
        "get",
        "Get setup interview",
        "The first-run setup interview's current question: {active, step (floors | rooms:N | heating | emitters | devices | ideas | done), question, hint, kind (choice | multi | devices | ideas | done), choices:[{id, label, selected}], items, summary}. Ask the user the question in your own words and answer with onboarding.answer.",
        json!({}),
        |hub, call| Box::pin(async move { Ok(get(&hub, call.context.clone()).await) }),
    );
    reg(
        "answer",
        "Answer setup interview",
        "Answer the current setup question and get the next one. choice = one choice id (floors: \"1\"-\"4\"; heating: boiler | heat_pump | electric | district | unknown; emitters: radiators | underfloor | mixed | unknown). choices = room names for a rooms step (the full list for that floor), device ids to place in their proposed rooms (devices), suggestion ids to turn on (ideas; only with the user's OK). text = free-text rooms (\"2 bedrooms, office\"). assign = [{id, room}] devices given a room by hand (devices step; ids from 'unplaced'). The house plan is rebuilt after each house answer.",
        json!({
            "choice": { "description": "one choice id", "selector": { "text": {} } },
            "choices": { "description": "list of choice ids / room names", "selector": { "object": {} } },
            "text": { "description": "free text (rooms)", "selector": { "text": {} } },
            "assign": { "description": "devices step: [{id, room}] for devices without a proposed room", "selector": { "object": {} } }
        }),
        |hub, call| Box::pin(async move { answer(&hub, answer_from(&call), call.context.clone()).await }),
    );
    reg(
        "describe",
        "Describe home in setup interview",
        "Answer several setup questions at once from the user's own words, e.g. \"two floors: kitchen, living room and WC downstairs, 3 bedrooms and a bathroom upstairs; gas boiler with radiators\". Fills floors, rooms per floor, heating and emitters where the text covers them, rebuilds the house and returns the next open question plus understood:{floors, rooms, heating, emitters, by}. Pass the user's text as they wrote it.",
        json!({ "text": { "description": "the user's description of their home", "required": true, "selector": { "text": { "multiline": true } } } }),
        |hub, call| {
            Box::pin(async move {
                let text = call.data.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
                describe(&hub, &text, call.context.clone()).await
            })
        },
    );
    reg("back", "Back in setup interview", "Go back to the previous setup question.", json!({}), |hub, call| {
        Box::pin(async move { back(&hub, call.context.clone()).await })
    });
    reg(
        "skip",
        "Skip setup step",
        "Skip the current setup question, or with all=true end the interview (the house built so far stays).",
        json!({ "all": { "description": "end the whole interview", "selector": { "boolean": {} } } }),
        |hub, call| Box::pin(async move { skip(&hub, call.data.get("all").and_then(Value::as_bool).unwrap_or(false), call.context.clone()).await }),
    );
    reg(
        "restart",
        "Restart setup interview",
        "Start the setup interview again. An existing house plan is kept (it starts at the heating question).",
        json!({}),
        |hub, call| Box::pin(async move { restart(&hub, call.context.clone()).await }),
    );
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod match_tests {
    #[test]
    fn device_names_match_rooms_by_whole_words() {
        use super::names_room as n;
        assert!(n("Kitchen Spots", "Kitchen"));
        assert!(n("Bedroom 2 Lamp", "Bedroom 2"));
        assert!(!n("Bedroom 4 Radiator", "Bedroom"));
        assert!(!n("Bedroom 2 Lamp", "Bedroom"));
        assert!(n("Master Bedroom Radiator", "Bedroom"));
        assert!(!n("Hallway sensor", "Hall"));
        assert!(!n("Kitchenette plug", "Kitchen"));
    }
}
