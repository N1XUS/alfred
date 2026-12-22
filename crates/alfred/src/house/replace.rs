//! Replacing the whole plan (a new floor plan upload, an imported or drafted plan):
//! - devices keep their spot when the room they stood in has a namesake in the new plan (same relative
//!   position inside the room); the rest are left off the plan ("unplaced");
//! - the replaced plan is kept for one undo until the next save.

use super::geom::{self, Pt};
use super::model::*;
use super::{derive, load, save, Issue, EVENT_HOUSE_UPDATED, K_PLAN};
use crate::core::{Context, Event, Hub};
use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::json;

/// The plan a replacement overwrote (cleared by the next save).
pub const K_PREV: &str = "house/plan_prev";

/// What happened to the old plan's devices: entity ids that kept a spot / that are no longer on the plan.
#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct Carry {
    pub kept: Vec<String>,
    pub unplaced: Vec<String>,
}

fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The point at the same relative position in `to`'s bounding box as `p` in `from`'s; the room's label point
/// when that falls outside the new outline (an L-shaped room, say).
fn remap(p: Pt, from: &[Pt], to: &[Pt]) -> Pt {
    let [ax, ay, bx, by] = geom::bbox(from.iter().copied());
    let [cx, cy, dx, dy] = geom::bbox(to.iter().copied());
    let rel = |v: f64, lo: f64, hi: f64| if hi - lo > 1e-9 { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.5 };
    let q = [cx + rel(p[0], ax, bx) * (dx - cx), cy + rel(p[1], ay, by) * (dy - cy)];
    if geom::contains(to, q) {
        q
    } else {
        geom::label_point(to)
    }
}

/// Add `old`'s device placements to `new` by room name. Devices `new` already places are left as they are.
/// A name shared by rooms on several floors goes to the one on the device's old floor level.
pub fn carry_placements(old: &HousePlan, new: &mut HousePlan) -> Carry {
    let mut out = Carry::default();
    for p in &old.placements {
        if new.placements.iter().any(|x| x.entity_id == p.entity_id) {
            out.kept.push(p.entity_id.clone());
            continue;
        }
        let Some(of) = old.floor(&p.floor_id) else {
            out.unplaced.push(p.entity_id.clone());
            continue;
        };
        let here = [p.x, p.y];
        let Some(or) = of.rooms.iter().find(|r| geom::contains(&r.polygon, here)) else {
            out.unplaced.push(p.entity_id.clone());
            continue;
        };
        let name = key(&or.name);
        let target = new
            .floors
            .iter()
            .flat_map(|f| f.rooms.iter().map(move |r| (f, r)))
            .filter(|(_, r)| r.polygon.len() >= 3 && key(&r.name) == name)
            .min_by_key(|(f, _)| (f.level - of.level).abs());
        match target {
            Some((nf, nr)) => {
                let at = remap(here, &or.polygon, &nr.polygon);
                let floor_id = nf.id.clone();
                new.placements.push(Placement { entity_id: p.entity_id.clone(), floor_id, x: at[0], y: at[1], height_m: p.height_m });
                out.kept.push(p.entity_id.clone());
            }
            None => out.unplaced.push(p.entity_id.clone()),
        }
    }
    out
}

/// Save `plan` in place of the stored one: devices carried over by room name, the old plan kept for [`undo`].
pub fn replace(hub: &Hub, mut plan: HousePlan, create_areas: bool, ctx: Context) -> Result<(HousePlan, Vec<Issue>, Carry)> {
    let old = load(hub).map(|mut o| {
        let _ = derive::normalize(&mut o);
        o
    });
    let carry = match &old {
        Some(o) => {
            let _ = derive::normalize(&mut plan);
            carry_placements(o, &mut plan)
        }
        None => Carry::default(),
    };
    let (saved, issues) = save(hub, plan, create_areas, ctx)?;
    if let Some(o) = old {
        // after the save: a save clears the undo
        hub.storage.set(K_PREV, &o)?;
    }
    Ok((saved, issues, carry))
}

/// Is there a replaced plan to put back?
pub fn can_undo(hub: &Hub) -> bool {
    hub.storage.get::<HousePlan>(K_PREV).ok().flatten().is_some()
}

/// Put back the plan the last [`replace`] overwrote.
pub fn undo(hub: &Hub, ctx: Context) -> Result<HousePlan> {
    let Some(prev) = hub.storage.get::<HousePlan>(K_PREV)? else { bail!("nothing to undo: the plan was not replaced since the last change") };
    let plan = match save(hub, prev.clone(), true, ctx.clone()) {
        Ok((p, _)) => p,
        // stored by an older hub whose checks were looser: put it back as it was
        Err(_) => {
            hub.storage.set(K_PLAN, &prev)?;
            let _ = hub.storage.delete(K_PREV);
            hub.bus.fire(Event::new(EVENT_HOUSE_UPDATED, json!({ "floors": prev.floors.len(), "rooms": prev.rooms().count() }), ctx));
            prev
        }
    };
    Ok(plan)
}
