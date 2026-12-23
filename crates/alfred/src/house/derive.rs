//! Normalisation, validation and derived data (walls, openings, adjacency,
//! areas, heating priors) for a [`HousePlan`].

use super::geom::{self, Pt};
use super::model::*;
use crate::brief::text::{self, Text};
use crate::core::slugify;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Snap tolerance between rooms (m).
pub const SNAP_TOL: f64 = 0.15;
/// Grid the vertices are rounded to (m).
pub const GRID: f64 = 0.01;
/// Overlap between rooms tolerated before it is an error (m²).
pub const OVERLAP_TOL: f64 = 0.25;
/// Max distance of a door / window from a wall before it is reported (m).
pub const OPENING_TOL: f64 = 0.6;

// Thermal assumptions for priors (moderately insulated house).
pub const U_WALL: f64 = 0.35;
pub const U_WINDOW: f64 = 1.3;
pub const U_ROOF: f64 = 0.2;
pub const U_GROUND: f64 = 0.3;
pub const U_INTERNAL_WALL: f64 = 1.8;
pub const U_SLAB: f64 = 1.2;
pub const ACH: f64 = 0.5;
/// Effective heat capacity per m² of floor (air + furniture + surface layer), kJ/K.
pub const C_PER_M2: f64 = 15.0;
pub const RADIATOR_W_PER_M: f64 = 1000.0;
pub const UNDERFLOOR_W_PER_M2: f64 = 70.0;
pub const MAT_W_PER_M2: f64 = 150.0;
pub const AC_W: f64 = 2500.0;
/// Water wall heating: W per m² of heated wall panel, default panel height / bottom edge, default length.
pub const WALL_HEATING_W_PER_M2: f64 = 100.0;
pub const WALL_HEATING_H_M: f64 = 1.6;
pub const WALL_HEATING_BOTTOM_M: f64 = 0.3;
pub const WALL_HEATING_LEN_M: f64 = 2.0;
/// Radiators / AC hang this far in from the wall line; wall-heating panels lie on its face.
pub const RADIATOR_INSET_M: f64 = 0.08;
pub const WALL_PANEL_INSET_M: f64 = 0.03;
/// Solar transmittance of glazing.
pub const G_VALUE: f64 = 0.6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub level: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    /// `message` as a hub message key + params (`house.issue.*`), for the UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub i18n: Option<serde_json::Value>,
}

impl Issue {
    fn new(level: &str, msg: Text, floor: Option<&str>, room: Option<&str>) -> Self {
        Self {
            level: level.into(),
            message: msg.en(),
            floor_id: floor.map(str::to_owned),
            room_id: room.map(str::to_owned),
            i18n: text::fields(&[("message", &msg)]),
        }
    }
    fn error(msg: Text, floor: Option<&str>, room: Option<&str>) -> Self {
        Self::new("error", msg, floor, room)
    }
    fn warn(msg: Text, floor: Option<&str>, room: Option<&str>) -> Self {
        Self::new("warning", msg, floor, room)
    }
    pub fn is_error(&self) -> bool {
        self.level == "error"
    }
}

pub type PerCompass = BTreeMap<String, f64>;

fn per_compass() -> PerCompass {
    ["N", "E", "S", "W"].iter().map(|k| (k.to_string(), 0.0)).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wall {
    pub a: Pt,
    pub b: Pt,
    pub exterior: bool,
    pub rooms: Vec<String>,
    pub orientation: Option<String>,
    pub normal: Pt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DFloor {
    pub id: String,
    pub level: i32,
    pub elevation_m: f64,
    pub bbox: [f64; 4],
    pub area_m2: f64,
    pub walls: Vec<Wall>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RoomPriors {
    /// Total heat loss to outside/ground, W/K.
    pub ua_w_k: f64,
    /// Same as a first-order rate, 1/h (`ua / C`), the unit the heating model uses.
    pub loss_per_h: f64,
    pub heat_capacity_kj_k: f64,
    /// Effective solar aperture (window area × g × orientation factor), m².
    pub solar_aperture_m2: f64,
    /// Installed emitter power, W.
    pub emitter_w: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DRoom {
    pub id: String,
    pub floor_id: String,
    pub name: String,
    pub area_id: Option<String>,
    pub kind: Option<String>,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub perimeter_m: f64,
    pub centroid: Pt,
    pub label_at: Pt,
    pub ceiling_m: f64,
    pub exterior_wall_m: PerCompass,
    pub window_m2: PerCompass,
    pub roof_m2: f64,
    pub ground_m2: f64,
    pub heated: bool,
    pub priors: RoomPriors,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seg {
    pub a: Pt,
    pub b: Pt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DOpening {
    pub id: String,
    pub floor_id: String,
    pub room_id: Option<String>,
    pub rooms: Vec<String>,
    pub exterior: bool,
    pub at: Pt,
    pub wall: Option<Seg>,
    pub angle_deg: f64,
    pub width_m: f64,
    pub orientation: Option<String>,
    pub area_m2: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DEmitter {
    pub id: String,
    pub floor_id: String,
    pub room_id: Option<String>,
    pub kind: EmitterKind,
    pub at: Option<Pt>,
    pub angle_deg: f64,
    pub power_w: f64,
    pub coverage_m2: f64,
    /// Wall heating: effective panel length / height / bottom edge (defaults filled in), metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom_m: Option<f64>,
}

/// Plant equipment resolved for drawing: room, wall angle, solar footprint and mounting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DEquipment {
    pub id: String,
    pub floor_id: String,
    pub kind: EquipmentKind,
    pub room_id: Option<String>,
    pub at: Pt,
    pub angle_deg: f64,
    /// Solar: footprint polygon (from `polygon`, or `size` + `angle_deg` around `at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polygon: Option<Vec<Pt>>,
    /// Solar on the roof (over an indoor room of the top floor) rather than on a terrace / garden.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_roof: bool,
    /// Solar tilt (degrees), filled with the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt_deg: Option<f64>,
    /// Body size (width along the wall, depth, height), metres; solar: panel area m² in `width_m`.
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DPlacement {
    pub entity_id: String,
    pub floor_id: String,
    pub room_id: Option<String>,
    pub area_id: Option<String>,
    pub x: f64,
    pub y: f64,
    pub height_m: f64,
    pub sensor_role: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub a: String,
    pub b: String,
    /// wall | door | floor | stairs
    pub kind: String,
    /// m (wall / door) or m² (floor / stairs)
    pub shared: f64,
    pub coupling_w_k: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Totals {
    pub area_m2: f64,
    pub volume_m3: f64,
    pub window_m2: f64,
    pub ua_w_k: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Derived {
    pub floors: Vec<DFloor>,
    pub rooms: Vec<DRoom>,
    pub doors: Vec<DOpening>,
    pub windows: Vec<DOpening>,
    pub emitters: Vec<DEmitter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<DEquipment>,
    pub placements: Vec<DPlacement>,
    pub adjacency: Vec<Edge>,
    pub totals: Totals,
}

impl Derived {
    pub fn room(&self, id: &str) -> Option<&DRoom> {
        self.rooms.iter().find(|r| r.id == id)
    }
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub(crate) fn unique_id(base: &str, used: &mut HashSet<String>) -> String {
    let base = if base.is_empty() { "item".to_owned() } else { base.to_owned() };
    let mut id = base.clone();
    let mut n = 2;
    while used.contains(&id) {
        id = format!("{base}_{n}");
        n += 1;
    }
    used.insert(id.clone());
    id
}

/// Fill ids, clean / orient / snap polygons and check the plan. Returns
/// the issues; errors mean the plan must not be saved.
pub fn normalize(plan: &mut HousePlan) -> Vec<Issue> {
    let mut issues = vec![];
    plan.version = VERSION;
    plan.north_deg = ((plan.north_deg % 360.0) + 360.0) % 360.0;
    if plan.floors.is_empty() {
        issues.push(Issue::error(Text::new("house.issue.no_floors"), None, None));
    }
    // floor ids / levels
    let mut fids = HashSet::new();
    let mut levels = HashSet::new();
    for (i, f) in plan.floors.iter_mut().enumerate() {
        if f.name.trim().is_empty() {
            f.name = if f.level == 0 { "Ground floor".into() } else { format!("Floor {}", f.level) };
        }
        let base = if f.id.trim().is_empty() { slugify(&f.name) } else { slugify(&f.id) };
        f.id = unique_id(&base, &mut fids);
        if !levels.insert(f.level) {
            issues.push(Issue::error(Text::new("house.issue.shared_level").p("level", f.level).p("n", i + 1), Some(&f.id), None));
        }
        if !(1.8..=8.0).contains(&f.height_m) {
            issues.push(Issue::warn(Text::new("house.issue.floor_height").p("h", f.height_m), Some(&f.id), None));
        }
    }
    plan.floors.sort_by_key(|f| f.level);
    // room ids are unique across the house (they name heating zones / labels)
    let mut rids = HashSet::new();
    let mut oids = HashSet::new();
    for f in plan.floors.iter_mut() {
        let fid = f.id.clone();
        f.rooms.retain(|r| {
            if r.polygon.len() < 3 {
                issues.push(Issue::error(Text::new("house.issue.room_corners").p("name", r.name.clone()), Some(&fid), None));
                return false;
            }
            true
        });
        for r in f.rooms.iter_mut() {
            if r.name.trim().is_empty() {
                r.name = r.kind.clone().unwrap_or_else(|| "Room".into());
            }
            let base = if r.id.trim().is_empty() { slugify(&r.name) } else { slugify(&r.id) };
            r.id = unique_id(&base, &mut rids);
            r.polygon = r.polygon.iter().map(|p| geom::round_pt(*p, GRID)).collect();
            r.polygon = geom::clean(&r.polygon);
            geom::orient(&mut r.polygon);
            if let Some(c) = r.ceiling_m {
                if !(1.5..=12.0).contains(&c) {
                    issues.push(Issue::warn(Text::new("house.issue.ceiling").p("h", c), Some(&fid), Some(&r.id)));
                }
            }
        }
        snap_floor(&mut f.rooms);
        for r in &f.rooms {
            if r.polygon.len() < 3 {
                issues.push(Issue::error(Text::new("house.issue.collapsed").p("name", r.name.clone()), Some(&fid), Some(&r.id)));
                continue;
            }
            if geom::self_intersects(&r.polygon) {
                issues.push(Issue::error(Text::new("house.issue.crosses").p("name", r.name.clone()), Some(&fid), Some(&r.id)));
            }
            let a = geom::area(&r.polygon);
            if a < 0.5 {
                issues.push(Issue::warn(Text::new("house.issue.tiny").p("name", r.name.clone()).fixed("area", a, 2), Some(&fid), Some(&r.id)));
            } else if a > 400.0 {
                issues.push(Issue::warn(Text::new("house.issue.huge").p("name", r.name.clone()).fixed("area", a, 0), Some(&fid), Some(&r.id)));
            }
        }
        for i in 0..f.rooms.len() {
            for j in i + 1..f.rooms.len() {
                let o = geom::intersection_area(&f.rooms[i].polygon, &f.rooms[j].polygon);
                if o > OVERLAP_TOL {
                    issues.push(Issue::error(
                        Text::new("house.issue.overlap").p("a", f.rooms[i].name.clone()).p("b", f.rooms[j].name.clone()).fixed("area", o, 2),
                        Some(&fid),
                        Some(&f.rooms[i].id),
                    ));
                }
            }
        }
        for d in f.doors.iter_mut() {
            d.id = unique_id(if d.id.is_empty() { "door" } else { &d.id }, &mut oids);
        }
        for w in f.windows.iter_mut() {
            w.id = unique_id(if w.id.is_empty() { "window" } else { &w.id }, &mut oids);
            if w.width_m <= 0.0 || w.height_m <= 0.0 {
                issues.push(Issue::error(Text::new("house.issue.window_size").p("id", w.id.clone()), Some(&fid), None));
            }
        }
        for s in f.stairs.iter_mut() {
            s.id = unique_id(if s.id.is_empty() { "stairs" } else { &s.id }, &mut oids);
            s.polygon = geom::clean(&s.polygon);
            geom::orient(&mut s.polygon);
        }
        for e in f.emitters.iter_mut() {
            let base = match e.kind {
                EmitterKind::Radiator => "radiator",
                EmitterKind::Underfloor => "underfloor",
                EmitterKind::Mat => "mat",
                EmitterKind::Ac => "ac",
                EmitterKind::WallHeating => "wall_heating",
            };
            e.id = unique_id(if e.id.is_empty() { base } else { &e.id }, &mut oids);
            crate::util::tidy_valves(&mut e.entity_id, &mut e.extra_valves);
            if let Some(p) = &mut e.polygon {
                *p = geom::clean(p);
                geom::orient(p);
            }
            if e.kind == EmitterKind::WallHeating && (e.length_m.is_some_and(|l| l <= 0.0) || e.height_m.is_some_and(|h| h <= 0.0)) {
                issues.push(Issue::error(Text::new("house.issue.wall_heating").p("id", e.id.clone()), Some(&fid), None));
            }
        }
        for q in f.equipment.iter_mut() {
            q.id = unique_id(if q.id.is_empty() { q.kind.as_str() } else { &q.id }, &mut oids);
            if let Some(p) = &mut q.polygon {
                *p = geom::clean(p);
                geom::orient(p);
                if p.len() < 3 {
                    issues.push(Issue::error(Text::new("house.issue.polygon").p("id", q.id.clone()), Some(&fid), None));
                }
            }
            if q.size.is_some_and(|s| s[0] <= 0.0 || s[1] <= 0.0) {
                issues.push(Issue::error(Text::new("house.issue.size").p("id", q.id.clone()), Some(&fid), None));
            }
        }
    }
    for f in &plan.floors {
        for e in &f.emitters {
            if let Some(r) = &e.room_id {
                if !f.rooms.iter().any(|x| &x.id == r) {
                    issues.push(Issue::warn(Text::new("house.issue.emitter_room").p("id", e.id.clone()).p("room", r.clone()), Some(&f.id), None));
                }
            }
            if e.kind.on_wall() && e.at.is_none() && e.room_id.is_none() {
                issues.push(Issue::error(Text::new("house.issue.emitter_position").p("id", e.id.clone()), Some(&f.id), None));
            }
        }
    }
    let first_floor = plan.floors.first().map(|f| f.id.clone()).unwrap_or_default();
    let mut seen = HashSet::new();
    plan.placements.retain(|p| seen.insert(p.entity_id.clone()));
    for p in plan.placements.iter_mut() {
        if p.floor_id.is_empty() {
            p.floor_id = first_floor.clone();
        }
        if !plan.floors.iter().any(|f| f.id == p.floor_id) {
            issues.push(Issue::warn(Text::new("house.issue.unknown_floor").p("entity", p.entity_id.clone()).p("floor", p.floor_id.clone()), None, None));
        }
        if !(0.0..=12.0).contains(&p.height_m) {
            issues.push(Issue::warn(Text::new("house.issue.height").p("entity", p.entity_id.clone()).p("h", p.height_m), Some(&p.floor_id), None));
        }
    }
    if let Some(h) = &mut plan.heat_source {
        if h.floor_id.is_empty() {
            h.floor_id = first_floor.clone();
        }
        if h.name.is_empty() {
            h.name = "Boiler".into();
        }
        if h.kind.is_empty() {
            h.kind = "boiler".into();
        }
    }
    issues
}

/// Make shared walls coincide: vertices close to an earlier room's vertex
/// take it; vertices close to another room's edge are projected onto it.
fn snap_floor(rooms: &mut [Room]) {
    for i in 0..rooms.len() {
        for k in 0..rooms[i].polygon.len() {
            let v = rooms[i].polygon[k];
            let mut best: Option<(f64, Pt)> = None;
            for (j, other) in rooms.iter().enumerate() {
                if j == i {
                    continue;
                }
                for q in &other.polygon {
                    let d = geom::dist(v, *q);
                    if d <= SNAP_TOL && j < i && best.is_none_or(|b| d < b.0) {
                        best = Some((d, *q));
                    }
                }
            }
            if best.is_none() {
                // Earlier rooms are anchors: only later rooms move.
                for other in rooms.iter().take(i) {
                    for (a, b) in geom::edges(&other.polygon) {
                        let (d, t) = geom::seg_dist(v, a, b);
                        if d > 1e-4 && d <= SNAP_TOL && best.is_none_or(|x| d < x.0) {
                            best = Some((d, geom::round_pt(geom::lerp(a, b, t), GRID / 10.0)));
                        }
                    }
                }
            }
            if let Some((_, p)) = best {
                rooms[i].polygon[k] = p;
            }
        }
        let cleaned = geom::clean(&rooms[i].polygon);
        rooms[i].polygon = cleaned;
        geom::orient(&mut rooms[i].polygon);
    }
}

pub(crate) fn outward_normal(poly: &[Pt], a: Pt, b: Pt) -> Pt {
    let d = geom::sub(b, a);
    let l = geom::len(d).max(geom::EPS);
    let n = [d[1] / l, -d[0] / l];
    let probe = geom::add(geom::lerp(a, b, 0.5), geom::scale(n, 0.02));
    if geom::contains(poly, probe) {
        [-n[0], -n[1]]
    } else {
        n
    }
}

/// Compass label of an outward normal given the house north angle.
pub fn orientation(north_deg: f64, normal: Pt) -> &'static str {
    geom::compass(north_deg + geom::plan_bearing(normal))
}

/// Solar gain weighting by facade orientation (northern hemisphere).
pub fn solar_factor(o: &str) -> f64 {
    match o {
        "S" => 1.0,
        "E" | "W" => 0.6,
        _ => 0.15,
    }
}

/// Heating sensor role from the mounting height and the distance to emitters.
pub fn sensor_role(height_m: f64, ceiling_m: f64, near_emitter_m: Option<f64>) -> &'static str {
    if height_m <= 0.3 {
        "floor_surface"
    } else if near_emitter_m.is_some_and(|d| d <= 0.8) {
        "near_heat_source"
    } else if height_m >= ceiling_m - 0.5 {
        "room_air"
    } else if (0.9..=2.0).contains(&height_m) {
        "occupant_zone"
    } else {
        "room_air"
    }
}

/// Widest gap between two rooms' edges still read as one shared wall
/// (sketches and scans leave the wall thickness out of the rooms).
pub const WALL_GAP: f64 = 0.35;
/// How far an uncovered edge may look for another room before it counts
/// as an outer wall (unassigned halls and stairwells inside the house).
const INNER_REACH: f64 = 3.0;

/// Overlap of edge a→b of `rp` with edge c→d of `op` when the two face each
/// other across at most [`WALL_GAP`].
fn facing_overlap(rp: &[Pt], a: Pt, b: Pt, op: &[Pt], c: Pt, d: Pt) -> Option<(f64, f64)> {
    let n = outward_normal(rp, a, b);
    let m = outward_normal(op, c, d);
    if geom::dot(n, m) > -0.99 {
        return None;
    }
    let off = geom::dot(geom::sub(c, a), n);
    if !(-0.02..=WALL_GAP).contains(&off) {
        return None;
    }
    geom::collinear_overlap(a, b, c, d, WALL_GAP + 0.01)
}

/// Does a ray from `p` along `n` reach another indoor room within [`INNER_REACH`]?
fn faces_indoor(rooms: &[&Room], skip: usize, p: Pt, n: Pt) -> bool {
    (1..=(INNER_REACH / 0.1) as usize).any(|k| {
        let q = geom::add(p, geom::scale(n, k as f64 * 0.1));
        rooms.iter().enumerate().any(|(j, o)| j != skip && geom::contains(&o.polygon, q))
    })
}

/// Area of `poly` covered by another floor. A floor whose rooms and stairs
/// fill most of their bounding box is a plain rectangular storey: the wall
/// gaps, stairwell and unassigned hall between its rooms still count as covered.
fn covered_by(poly: &[Pt], f: &Floor) -> f64 {
    let indoor: Vec<&Vec<Pt>> = f.rooms.iter().filter(|x| !x.outdoor()).map(|x| &x.polygon).chain(f.stairs.iter().map(|s| &s.polygon)).collect();
    let b = geom::bbox(indoor.iter().flat_map(|p| p.iter().copied()));
    let boxed = vec![[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]];
    let filled: f64 =
        f.rooms.iter().filter(|x| !x.outdoor()).map(|x| geom::area(&x.polygon)).sum::<f64>() + f.stairs.iter().map(|s| geom::area(&s.polygon)).sum::<f64>();
    if !indoor.is_empty() && filled >= 0.85 * (b[2] - b[0]) * (b[3] - b[1]) {
        geom::intersection_area(poly, &boxed)
    } else {
        f.rooms.iter().filter(|x| !x.outdoor()).map(|x| geom::intersection_area(poly, &x.polygon)).sum()
    }
}

/// Room a staircase opens into: the one it overlaps, else the nearest one
/// it touches (an upper-floor stairwell is usually a void beside the landing).
fn stairs_room<'a>(rooms: &'a [Room], stairs: &[Pt]) -> Option<&'a Room> {
    rooms.iter().filter(|r| !r.outdoor()).find(|r| geom::intersection_area(&r.polygon, stairs) > 0.1).or_else(|| {
        let gap = |r: &Room| {
            let d1 = stairs.iter().flat_map(|p| geom::edges(&r.polygon).map(move |(a, b)| geom::seg_dist(*p, a, b).0)).fold(f64::MAX, f64::min);
            let d2 = r.polygon.iter().flat_map(|p| geom::edges(stairs).map(move |(a, b)| geom::seg_dist(*p, a, b).0)).fold(f64::MAX, f64::min);
            d1.min(d2)
        };
        rooms.iter().filter(|r| !r.outdoor()).map(|r| (gap(r), r)).filter(|(g, _)| *g <= WALL_GAP).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, r)| r)
    })
}

/// Compute everything derived from a normalized plan.
pub fn derive(plan: &HousePlan) -> Derived {
    let mut out = Derived::default();
    let nd = plan.north_deg;
    // ---- walls + rooms per floor
    for f in &plan.floors {
        let elevation = plan.elevation(&f.id);
        let indoor: Vec<&Room> = f.rooms.iter().filter(|r| !r.outdoor()).collect();
        let mut walls = vec![];
        for (i, r) in indoor.iter().enumerate() {
            for (a, b) in geom::edges(&r.polygon) {
                let mut cover = vec![];
                for (j, o) in indoor.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    for (c, d) in geom::edges(&o.polygon) {
                        if let Some((lo, hi)) = facing_overlap(&r.polygon, a, b, &o.polygon, c, d) {
                            cover.push((lo, hi));
                            if i < j {
                                let (pa, pb) = (geom::lerp(a, b, lo), geom::lerp(a, b, hi));
                                walls.push(Wall {
                                    a: pa,
                                    b: pb,
                                    exterior: false,
                                    rooms: vec![r.id.clone(), o.id.clone()],
                                    orientation: None,
                                    normal: outward_normal(&r.polygon, a, b),
                                });
                            }
                        }
                    }
                }
                let n = outward_normal(&r.polygon, a, b);
                for (lo, hi) in geom::interval_rest(&cover) {
                    let (pa, pb) = (geom::lerp(a, b, lo), geom::lerp(a, b, hi));
                    if geom::dist(pa, pb) < 0.01 {
                        continue;
                    }
                    // Facing another room across unassigned space (hall, stairwell)
                    // inside the house: an inner wall, not an outer one.
                    // A stub no longer than a wall thickness next to a shared stretch
                    // is the end of that partition wall, not facade.
                    let stub = geom::dist(pa, pb) <= WALL_GAP + 0.01 && (lo > 1e-6 || hi < 1.0 - 1e-6);
                    if stub || faces_indoor(&indoor, i, geom::lerp(pa, pb, 0.5), n) {
                        walls.push(Wall { a: pa, b: pb, exterior: false, rooms: vec![r.id.clone()], orientation: None, normal: n });
                        continue;
                    }
                    walls.push(Wall { a: pa, b: pb, exterior: true, rooms: vec![r.id.clone()], orientation: Some(orientation(nd, n).into()), normal: n });
                }
            }
        }
        for w in walls.iter_mut() {
            w.a = w.a.map(r3);
            w.b = w.b.map(r3);
            w.normal = w.normal.map(r3);
        }
        let all_pts = f.rooms.iter().flat_map(|r| r.polygon.iter().copied());
        out.floors.push(DFloor {
            id: f.id.clone(),
            level: f.level,
            elevation_m: r2(elevation),
            bbox: geom::bbox(all_pts).map(r2),
            area_m2: r2(indoor.iter().map(|r| geom::area(&r.polygon)).sum()),
            walls,
        });
    }
    let walls_of = |fid: &str| -> &[Wall] { out_floor_walls(&out, fid) };
    let _ = walls_of;

    // ---- openings
    let mut doors = vec![];
    let mut windows = vec![];
    for (fi, f) in plan.floors.iter().enumerate() {
        let walls = &out.floors[fi].walls;
        for d in &f.doors {
            doors.push(opening(&f.id, &d.id, d.at, d.width_m, 0.0, walls, nd, &f.rooms));
        }
        for w in &f.windows {
            windows.push(opening(&f.id, &w.id, w.at, w.width_m, w.width_m * w.height_m, walls, nd, &f.rooms));
        }
    }

    // ---- emitters
    let mut emitters = vec![];
    for f in &plan.floors {
        for e in &f.emitters {
            emitters.push(derive_emitter(f, e));
        }
    }

    // ---- equipment
    let top_level = plan.floors.iter().map(|f| f.level).max().unwrap_or(0);
    for f in &plan.floors {
        for q in &f.equipment {
            out.equipment.push(derive_equipment(f, q, f.level == top_level));
        }
    }

    // ---- rooms
    let floors_sorted: Vec<&Floor> = plan.floors.iter().collect();
    for (fi, f) in floors_sorted.iter().enumerate() {
        let above = floors_sorted.iter().find(|x| x.level == f.level + 1);
        let below = floors_sorted.iter().find(|x| x.level == f.level - 1);
        let walls = &out.floors[fi].walls;
        for r in &f.rooms {
            let area = geom::area(&r.polygon);
            let ceiling = r.ceiling_m.unwrap_or((f.height_m - 0.25).max(2.2));
            let heated = !r.unheated();
            let mut ext = per_compass();
            for w in walls.iter().filter(|w| w.exterior && w.rooms[0] == r.id) {
                *ext.get_mut(w.orientation.as_deref().unwrap_or("N")).unwrap() += geom::dist(w.a, w.b);
            }
            let mut win = per_compass();
            for w in windows.iter().filter(|w| w.floor_id == f.id && w.room_id.as_deref() == Some(&r.id) && w.exterior) {
                *win.get_mut(w.orientation.as_deref().unwrap_or("N")).unwrap() += w.area_m2;
            }
            let covered_above: f64 = above.map(|a| covered_by(&r.polygon, a)).unwrap_or(0.0);
            let covered_below: f64 = below.map(|a| covered_by(&r.polygon, a)).unwrap_or(0.0);
            let roof = if r.outdoor() { 0.0 } else { (area - covered_above).max(0.0) };
            let ground = if r.outdoor() || below.is_some() && covered_below > area - 0.5 { 0.0 } else { (area - covered_below).max(0.0) };
            let ground = if below.is_none() { area } else { ground };
            let win_total: f64 = win.values().sum();
            let wall_net = (ext.values().sum::<f64>() * ceiling - win_total).max(0.0);
            let volume = area * ceiling;
            let ua = if heated { U_WALL * wall_net + U_WINDOW * win_total + U_ROOF * roof + U_GROUND * ground + 0.34 * ACH * volume } else { 0.0 };
            let cap = 1.2 * volume + C_PER_M2 * area;
            let solar: f64 = win.iter().map(|(o, a)| a * G_VALUE * solar_factor(o)).sum();
            let emitter_w: f64 = emitters.iter().filter(|e| e.floor_id == f.id && e.room_id.as_deref() == Some(&r.id)).map(|e| e.power_w).sum();
            out.rooms.push(DRoom {
                id: r.id.clone(),
                floor_id: f.id.clone(),
                name: r.name.clone(),
                area_id: r.area_id.clone(),
                kind: r.kind.clone(),
                area_m2: r2(area),
                volume_m3: r2(volume),
                perimeter_m: r2(geom::perimeter(&r.polygon)),
                centroid: geom::centroid(&r.polygon).map(r2),
                label_at: geom::label_point(&r.polygon).map(r2),
                ceiling_m: r2(ceiling),
                exterior_wall_m: ext.into_iter().map(|(k, v)| (k, r2(v))).collect(),
                window_m2: win.into_iter().map(|(k, v)| (k, r2(v))).collect(),
                roof_m2: r2(roof),
                ground_m2: r2(ground),
                heated,
                priors: RoomPriors {
                    ua_w_k: r2(ua),
                    loss_per_h: if cap > 0.0 { r3(ua * 3.6 / cap) } else { 0.0 },
                    heat_capacity_kj_k: r2(cap),
                    solar_aperture_m2: r2(solar),
                    emitter_w: r2(emitter_w),
                },
            });
        }
    }

    // ---- adjacency
    let mut adj: BTreeMap<(String, String, String), f64> = BTreeMap::new();
    for fl in &out.floors {
        for w in fl.walls.iter().filter(|w| !w.exterior && w.rooms.len() == 2) {
            let key = pair(&w.rooms[0], &w.rooms[1]);
            *adj.entry((key.0, key.1, "wall".into())).or_default() += geom::dist(w.a, w.b);
        }
    }
    for d in &doors {
        if d.rooms.len() == 2 {
            let key = pair(&d.rooms[0], &d.rooms[1]);
            *adj.entry((key.0, key.1, "door".into())).or_default() += d.width_m;
        }
    }
    for (i, f) in floors_sorted.iter().enumerate() {
        let Some(up) = floors_sorted.get(i + 1).filter(|u| u.level == f.level + 1) else { continue };
        for r in f.rooms.iter().filter(|r| !r.outdoor()) {
            for u in up.rooms.iter().filter(|r| !r.outdoor()) {
                let o = geom::intersection_area(&r.polygon, &u.polygon);
                if o > 0.25 {
                    let key = pair(&r.id, &u.id);
                    *adj.entry((key.0, key.1, "floor".into())).or_default() += o;
                }
            }
        }
        for s in &f.stairs {
            let target = floors_sorted.iter().find(|x| x.level == s.to_level).copied().unwrap_or(up);
            // One flight drawn on both floors: count it once (from below), and
            // use the other floor's own outline of it for that floor's room.
            let twin = target.stairs.iter().find(|t| geom::intersection_area(&t.polygon, &s.polygon) > 0.1);
            if twin.is_some() && target.level < f.level {
                continue;
            }
            let from = stairs_room(&f.rooms, &s.polygon);
            let to = stairs_room(&target.rooms, twin.map_or(&s.polygon, |t| &t.polygon));
            if let (Some(a), Some(b)) = (from, to) {
                let key = pair(&a.id, &b.id);
                *adj.entry((key.0, key.1, "stairs".into())).or_default() += geom::area(&s.polygon);
            }
        }
    }
    let ceil_of = |id: &str| out.rooms.iter().find(|r| r.id == id).map(|r| r.ceiling_m).unwrap_or(2.5);
    out.adjacency = adj
        .into_iter()
        .map(|((a, b, kind), shared)| {
            let h = ceil_of(&a).min(ceil_of(&b));
            let coupling = match kind.as_str() {
                "wall" => U_INTERNAL_WALL * shared * h,
                "door" => 8.0 * shared,
                "floor" => U_SLAB * shared,
                _ => 40.0,
            };
            Edge { a, b, kind, shared: r2(shared), coupling_w_k: r2(coupling) }
        })
        .collect();

    // ---- placements
    for p in &plan.placements {
        let floor = plan.floor(&p.floor_id);
        let room = floor.and_then(|f| f.rooms.iter().find(|r| geom::contains(&r.polygon, [p.x, p.y])));
        let near = emitters
            .iter()
            .filter(|e| e.floor_id == p.floor_id && e.kind.on_wall())
            .filter_map(|e| e.at.map(|a| geom::dist(a, [p.x, p.y])))
            .fold(None, |m: Option<f64>, d| Some(m.map_or(d, |m| m.min(d))));
        let ceiling = room.and_then(|r| out.room(&r.id)).map(|r| r.ceiling_m).unwrap_or(2.5);
        out.placements.push(DPlacement {
            entity_id: p.entity_id.clone(),
            floor_id: p.floor_id.clone(),
            room_id: room.map(|r| r.id.clone()),
            area_id: room.and_then(|r| r.area_id.clone()),
            x: p.x,
            y: p.y,
            height_m: p.height_m,
            sensor_role: sensor_role(p.height_m, ceiling, near).into(),
        });
    }

    out.totals = Totals {
        area_m2: r2(out.rooms.iter().filter(|r| r.heated).map(|r| r.area_m2).sum()),
        volume_m3: r2(out.rooms.iter().filter(|r| r.heated).map(|r| r.volume_m3).sum()),
        window_m2: r2(windows.iter().filter(|w| w.exterior).map(|w| w.area_m2).sum()),
        ua_w_k: r2(out.rooms.iter().map(|r| r.priors.ua_w_k).sum()),
    };
    out.doors = doors;
    out.windows = windows;
    out.emitters = emitters;
    out
}

fn out_floor_walls<'a>(d: &'a Derived, fid: &str) -> &'a [Wall] {
    d.floors.iter().find(|f| f.id == fid).map(|f| f.walls.as_slice()).unwrap_or(&[])
}

fn pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

#[allow(clippy::too_many_arguments)]
fn opening(fid: &str, id: &str, at: Pt, width: f64, area: f64, walls: &[Wall], nd: f64, rooms: &[Room]) -> DOpening {
    let best = walls.iter().map(|w| (geom::seg_dist(at, w.a, w.b), w)).min_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
    match best {
        Some(((d, t), w)) if d <= OPENING_TOL => {
            let p = geom::lerp(w.a, w.b, t);
            let dir = geom::sub(w.b, w.a);
            // Outdoor neighbours (balcony) make the opening exterior.
            let outside_room = rooms.iter().find(|r| r.outdoor() && w.exterior && geom::contains(&r.polygon, geom::add(p, geom::scale(w.normal, 0.05))));
            let mut rs = w.rooms.clone();
            if let Some(o) = outside_room {
                rs.push(o.id.clone());
            }
            DOpening {
                id: id.into(),
                floor_id: fid.into(),
                room_id: w.rooms.first().cloned(),
                rooms: rs,
                exterior: w.exterior,
                at: p.map(r3),
                wall: Some(Seg { a: w.a, b: w.b }),
                angle_deg: r2(dir[1].atan2(dir[0]).to_degrees()),
                width_m: width,
                orientation: w.exterior.then(|| orientation(nd, w.normal).to_owned()),
                area_m2: r2(area),
            }
        }
        _ => DOpening {
            id: id.into(),
            floor_id: fid.into(),
            room_id: rooms.iter().find(|r| geom::contains(&r.polygon, at)).map(|r| r.id.clone()),
            rooms: vec![],
            exterior: false,
            at,
            wall: None,
            angle_deg: 0.0,
            width_m: width,
            orientation: None,
            area_m2: r2(area),
        },
    }
}

pub(crate) fn derive_emitter(f: &Floor, e: &Emitter) -> DEmitter {
    let room = e
        .room_id
        .as_ref()
        .and_then(|id| f.rooms.iter().find(|r| &r.id == id))
        .or_else(|| e.at.and_then(|p| f.rooms.iter().find(|r| geom::contains(&r.polygon, p))))
        .or_else(|| e.polygon.as_ref().and_then(|p| f.rooms.iter().find(|r| geom::contains(&r.polygon, geom::centroid(p)))))
        .or_else(|| {
            // Radiators sit on walls: take the room whose outline is closest.
            e.at.and_then(|p| {
                f.rooms
                    .iter()
                    .map(|r| (geom::edges(&r.polygon).map(|(a, b)| geom::seg_dist(p, a, b).0).fold(f64::MAX, f64::min), r))
                    .filter(|x| x.0 < 0.5)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|x| x.1)
            })
        });
    let (mut at, mut angle) = (e.at, 0.0);
    let mut coverage = 0.0;
    let (mut length, mut height, mut bottom) = (None, None, None);
    // Wall emitters: snap onto the nearest wall of the room (radiators / AC 8 cm in, wall panels on its face).
    let mut wall_len = None;
    let mut auto_len: Option<f64> = None;
    if e.kind.on_wall() {
        if let (Some(p), Some(r)) = (e.at, room) {
            if let Some(((d, t), (a, b))) = geom::edges(&r.polygon).map(|(a, b)| (geom::seg_dist(p, a, b), (a, b))).min_by(|x, y| x.0 .0.total_cmp(&y.0 .0)) {
                if d <= 0.8 {
                    let n = outward_normal(&r.polygon, a, b);
                    let inset = if e.kind == EmitterKind::WallHeating { WALL_PANEL_INSET_M } else { RADIATOR_INSET_M };
                    let l = geom::dist(a, b);
                    // A wall panel stays on its wall: keep its centre far enough from the corners for its length.
                    let t = match (e.kind, e.length_m) {
                        (EmitterKind::WallHeating, Some(len)) if l > len => t.clamp(len / 2.0 / l, 1.0 - len / 2.0 / l),
                        (EmitterKind::WallHeating, None) => {
                            // No length given: fill the free stretch of wall around the point, clear of doors and windows.
                            let (s0, s1) = free_span(f, a, b, t * l);
                            let len = (s1 - s0).min(4.0);
                            auto_len = Some(len);
                            let (lo, hi) = (s0 + len / 2.0, s1 - len / 2.0);
                            let c = if hi > lo { (t * l).clamp(lo, hi) } else { (s0 + s1) / 2.0 };
                            if l > 0.0 {
                                (c / l).clamp(0.0, 1.0)
                            } else {
                                0.5
                            }
                        }
                        _ => t,
                    };
                    at = Some(geom::sub(geom::lerp(a, b, t), geom::scale(n, inset)).map(r3));
                    let dir = geom::sub(b, a);
                    angle = r2(dir[1].atan2(dir[0]).to_degrees());
                    wall_len = Some(l);
                }
            }
        }
    }
    let power = match e.kind {
        EmitterKind::WallHeating => {
            let l = e.length_m.or(auto_len).unwrap_or_else(|| wall_len.map_or(WALL_HEATING_LEN_M, |w| (w - 0.4).clamp(0.5, 4.0)));
            let h = e.height_m.unwrap_or(WALL_HEATING_H_M);
            (length, height, bottom) = (Some(r2(l)), Some(r2(h)), Some(r2(e.bottom_m.unwrap_or(WALL_HEATING_BOTTOM_M))));
            coverage = l * h;
            e.power_w.unwrap_or(e.w_per_m2.unwrap_or(WALL_HEATING_W_PER_M2) * coverage)
        }
        EmitterKind::Radiator | EmitterKind::Ac => {
            if e.kind == EmitterKind::Ac {
                e.power_w.unwrap_or(AC_W)
            } else {
                e.power_w.unwrap_or(e.length_m.unwrap_or(1.0) * RADIATOR_W_PER_M)
            }
        }
        EmitterKind::Underfloor | EmitterKind::Mat => {
            let poly = e.polygon.clone().or_else(|| room.map(|r| geom::shrink_toward_centroid(&r.polygon, 0.15))).unwrap_or_default();
            coverage = geom::area(&poly);
            let wpm = e.w_per_m2.unwrap_or(if e.kind == EmitterKind::Mat { MAT_W_PER_M2 } else { UNDERFLOOR_W_PER_M2 });
            e.power_w.unwrap_or(wpm * coverage)
        }
    };
    DEmitter {
        id: e.id.clone(),
        floor_id: f.id.clone(),
        room_id: room.map(|r| r.id.clone()),
        kind: e.kind,
        at,
        angle_deg: angle,
        power_w: r2(power),
        coverage_m2: r2(coverage),
        length_m: length,
        height_m: height,
        bottom_m: bottom,
    }
}

/// The stretch of wall a→b (metres along it) around `s` that no door or window crosses, 0.2 m in from
/// the corners and 0.1 m clear of openings. Falls back to the longest free stretch when `s` is blocked,
/// and to the whole wall when nothing is free for at least 0.5 m.
fn free_span(f: &Floor, a: Pt, b: Pt, s: f64) -> (f64, f64) {
    let l = geom::dist(a, b);
    let mut blocked: Vec<(f64, f64)> = f
        .doors
        .iter()
        .map(|d| (d.at, d.width_m))
        .chain(f.windows.iter().map(|w| (w.at, w.width_m)))
        .filter_map(|(p, w)| {
            let (d, t) = geom::seg_dist(p, a, b);
            (d < 0.3).then(|| (t * l - w / 2.0 - 0.1, t * l + w / 2.0 + 0.1))
        })
        .collect();
    blocked.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut spans = vec![];
    let mut cur = 0.2;
    for (b0, b1) in blocked {
        if b0 > cur {
            spans.push((cur, b0.min(l - 0.2)));
        }
        cur = cur.max(b1);
    }
    if cur < l - 0.2 {
        spans.push((cur, l - 0.2));
    }
    spans.retain(|(x, y)| y - x >= 0.5);
    spans
        .iter()
        .find(|(x, y)| (*x..=*y).contains(&s))
        .or_else(|| spans.iter().max_by(|p, q| (p.1 - p.0).total_cmp(&(q.1 - q.0))))
        .copied()
        .unwrap_or((0.2_f64.min(l / 2.0), (l - 0.2).max(l / 2.0)))
}

/// Solar footprint: the polygon, else `size` [along, across] rotated by `angle_deg` around `at`.
pub fn solar_polygon(q: &Equipment) -> Option<Vec<Pt>> {
    if let Some(p) = q.polygon.as_ref().filter(|p| p.len() >= 3) {
        return Some(p.clone());
    }
    let [w, d] = q.size?;
    let a = q.angle_deg.unwrap_or(0.0).to_radians();
    let (u, v) = ([a.cos(), a.sin()], [-a.sin(), a.cos()]);
    let c = |sx: f64, sy: f64| geom::add(q.at, geom::add(geom::scale(u, sx * w / 2.0), geom::scale(v, sy * d / 2.0))).map(r3);
    Some(vec![c(-1.0, -1.0), c(1.0, -1.0), c(1.0, 1.0), c(-1.0, 1.0)])
}

pub(crate) fn derive_equipment(f: &Floor, q: &Equipment, top_floor: bool) -> DEquipment {
    let poly = if q.kind == EquipmentKind::SolarPanels { solar_polygon(q) } else { None };
    let probe = poly.as_ref().map_or(q.at, |p| geom::centroid(p));
    let room = f.rooms.iter().find(|r| geom::contains(&r.polygon, probe));
    let on_roof = q.kind == EquipmentKind::SolarPanels && top_floor && room.is_some_and(|r| !r.outdoor());
    let (width, depth, height) = match q.kind {
        EquipmentKind::HotWaterTank => {
            let (d, h) = tank_dims(q.capacity_l);
            (d, d, h)
        }
        EquipmentKind::WaterPump => (0.22, 0.18, 0.25),
        EquipmentKind::Battery => (0.6, 0.24, battery_height(q.capacity_kwh)),
        EquipmentKind::SolarPanels => (poly.as_ref().map_or(0.0, |p| geom::area(p)), 0.05, 0.05),
    };
    let angle = q.angle_deg.unwrap_or_else(|| {
        // Solar with a polygon: along its longest edge.
        poly.as_ref()
            .and_then(|p| geom::edges(p).max_by(|x, y| geom::dist(x.0, x.1).total_cmp(&geom::dist(y.0, y.1))))
            .map_or(0.0, |(a, b)| geom::sub(b, a)[1].atan2(geom::sub(b, a)[0]).to_degrees())
    });
    DEquipment {
        id: q.id.clone(),
        floor_id: f.id.clone(),
        kind: q.kind,
        room_id: room.map(|r| r.id.clone()),
        at: probe.map(r3),
        angle_deg: r2(angle),
        polygon: poly,
        on_roof,
        tilt_deg: (q.kind == EquipmentKind::SolarPanels).then(|| q.tilt_deg.unwrap_or(if on_roof { 30.0 } else { 15.0 })),
        width_m: r2(width),
        depth_m: r2(depth),
        height_m: r2(height),
    }
}
