//! Auto-layout: a believable plan from a room list ("2 floors: kitchen, living room, hall; 3 bedrooms, bathroom").
//!
//! Used by the onboarding interview and `house.sketch`. Rooms get default sizes by kind and are packed with a
//! squarified treemap into one rectangular footprint shared by every floor, so walls line up and the 3D house
//! looks like a house. Every room is marked `assumed` (a guess to correct later: drag, resize, or import a real
//! plan).

use super::derive;
use super::edit;
use super::model::*;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomSpec {
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FloorSpec {
    pub name: String,
    #[serde(default)]
    pub level: i32,
    pub rooms: Vec<RoomSpec>,
}

/// How the rooms are heated (adds assumed emitters to heated rooms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Emitters {
    Radiators,
    Underfloor,
    /// Underfloor on the ground floor, radiators above.
    Mixed,
}

/// Room kind from a free-text name ("Kids' room" → bedroom, "Loo" → wc).
pub fn kind_of(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["balcony", "terrace", "patio"]) {
        "balcony"
    } else if has(&["kitchen"]) {
        "kitchen"
    } else if has(&["bath", "shower"]) {
        "bathroom"
    } else if has(&["wc", "toilet", "loo", "powder"]) {
        "wc"
    } else if has(&["bed", "kid", "child", "nursery", "guest", "master"]) {
        "bedroom"
    } else if has(&["landing"]) {
        "landing"
    } else if has(&["hall", "entr", "corridor", "foyer", "hallway"]) {
        "hall"
    } else if has(&["office", "study", "work"]) {
        "office"
    } else if has(&["garage", "carport"]) {
        "garage"
    } else if has(&["boiler", "utility", "laundry", "plant"]) {
        "boiler"
    } else if has(&["storage", "store", "pantry", "closet", "wardrobe", "attic"]) {
        "storage"
    } else if has(&["living", "lounge", "sitting", "family", "dining", "salon"]) {
        "living"
    } else {
        "other"
    }
}

/// Default footprint (width, depth) in metres.
fn default_size(kind: &str, name: &str) -> (f64, f64) {
    match kind {
        "living" if name.to_lowercase().contains("dining") => (3.6, 3.4),
        "living" => (5.2, 4.4),
        "kitchen" => (4.0, 3.5),
        "bedroom" => (3.8, 3.4),
        "bathroom" => (2.6, 2.4),
        "wc" => (1.5, 2.0),
        "hall" => (2.2, 4.0),
        "landing" => (2.0, 3.6),
        "office" => (3.2, 3.0),
        "garage" => (3.6, 6.0),
        "boiler" => (2.4, 2.2),
        "storage" => (2.0, 1.8),
        _ => (3.2, 3.2),
    }
}

const NUMBERS: [(&str, usize); 10] =
    [("a", 1), ("an", 1), ("one", 1), ("two", 2), ("three", 3), ("four", 4), ("five", 5), ("six", 6), ("seven", 7), ("eight", 8)];

fn capitalize(s: &str) -> String {
    if s.eq_ignore_ascii_case("wc") {
        return "WC".into();
    }
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Singular of a plural room word ("bedrooms" → "bedroom", "toilets" → "toilet"; "boxes" untouched is fine).
fn singular(w: &str) -> String {
    let lower = w.to_lowercase();
    if lower.ends_with("ies") && w.len() > 4 {
        format!("{}y", &w[..w.len() - 3])
    } else if lower.ends_with('s') && !lower.ends_with("ss") && w.len() >= 3 {
        w[..w.len() - 1].to_owned()
    } else {
        w.to_owned()
    }
}

/// Rooms from free text: "kitchen, living room, 2 bedrooms and a bathroom". Counts expand into numbered rooms
/// ("Bedroom 1", "Bedroom 2"). At most 30 rooms.
pub fn parse_rooms(text: &str) -> Vec<RoomSpec> {
    let mut out: Vec<RoomSpec> = vec![];
    let normalized = text.replace(['\n', ';', '+', '&', '/'], ",").replace(" and ", ",").replace(" with ", ",");
    for part in normalized.split(',') {
        let words: Vec<&str> = part.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let (count, rest) = match words[0].parse::<usize>() {
            Ok(n) => (n.clamp(1, 8), &words[1..]),
            Err(_) => match NUMBERS.iter().find(|(w, _)| w.eq_ignore_ascii_case(words[0])) {
                Some((_, n)) => (*n, &words[1..]),
                None => (1, &words[..]),
            },
        };
        if rest.is_empty() {
            continue;
        }
        let mut name_words: Vec<String> = rest.iter().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_owned()).collect();
        name_words.retain(|w| !w.is_empty());
        if name_words.is_empty() {
            continue;
        }
        if count > 1 {
            let last = name_words.len() - 1;
            name_words[last] = singular(&name_words[last]);
        }
        let base = capitalize(&name_words.join(" "));
        for i in 0..count {
            if out.len() >= 30 {
                return out;
            }
            let name = if count > 1 { format!("{base} {}", i + 1) } else { base.clone() };
            out.push(RoomSpec { kind: Some(kind_of(&name).to_owned()), name });
        }
    }
    out
}

/// Squarified treemap: place `areas` (sorted descending, summing to w*h) into the rectangle. Returns rects
/// [x0, y0, x1, y1] in input order. Shared edges come from one cursor value, so neighbours meet exactly.
fn squarify(areas: &[f64], rect: [f64; 4]) -> Vec<[f64; 4]> {
    let mut out = vec![[0.0; 4]; areas.len()];
    let [mut x0, mut y0, x1, y1] = rect;
    let mut i = 0;
    let worst = |row: &[f64], side: f64| -> f64 {
        let s: f64 = row.iter().sum();
        let (mx, mn) = row.iter().fold((0.0f64, f64::MAX), |(a, b), &r| (a.max(r), b.min(r)));
        let s2 = s * s;
        let l2 = side * side;
        (l2 * mx / s2).max(s2 / (l2 * mn))
    };
    while i < areas.len() {
        let (w, h) = (x1 - x0, y1 - y0);
        let side = w.min(h);
        let mut j = i + 1;
        while j < areas.len() && worst(&areas[i..=j], side) <= worst(&areas[i..j], side) {
            j += 1;
        }
        let row = &areas[i..j];
        let s: f64 = row.iter().sum();
        let last_row = j == areas.len();
        if w >= h {
            // Column on the left, stacked top to bottom.
            let t = if last_row { w } else { s / h };
            let cx = if last_row { x1 } else { r2(x0 + t) };
            let mut cy = y0;
            for (k, a) in row.iter().enumerate() {
                let ny = if k + 1 == row.len() { y1 } else { r2(cy + a / t) };
                out[i + k] = [x0, cy, cx, ny];
                cy = ny;
            }
            x0 = cx;
        } else {
            // Row on top, left to right.
            let t = if last_row { h } else { s / w };
            let cy = if last_row { y1 } else { r2(y0 + t) };
            let mut cx = x0;
            for (k, a) in row.iter().enumerate() {
                let nx = if k + 1 == row.len() { x1 } else { r2(cx + a / t) };
                out[i + k] = [cx, y0, nx, cy];
                cx = nx;
            }
            y0 = cy;
        }
        i = j;
    }
    out
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Unique, readable room names across the house (two "Bathroom"s become "Bathroom" and "Bathroom 2").
fn unique_names(floors: &mut [FloorSpec]) {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for f in floors.iter_mut() {
        for r in f.rooms.iter_mut() {
            r.name = r.name.trim().to_owned();
            let key = r.name.to_lowercase();
            let n = seen.entry(key).or_insert(0);
            *n += 1;
            if *n > 1 {
                let mut k = *n;
                let mut candidate = format!("{} {k}", r.name);
                while seen.contains_key(&candidate.to_lowercase()) {
                    k += 1;
                    candidate = format!("{} {k}", r.name);
                }
                seen.insert(candidate.to_lowercase(), 1);
                r.name = candidate;
            }
        }
    }
}

/// Build a normalized plan from floors of rooms. Outdoor rooms (balconies) are skipped; empty floors dropped.
pub fn build(floors: &[FloorSpec], emitters: Option<Emitters>, heat_source_kind: Option<&str>) -> Result<HousePlan> {
    let mut floors: Vec<FloorSpec> = floors
        .iter()
        .map(|f| FloorSpec {
            name: f.name.clone(),
            level: f.level,
            rooms: f
                .rooms
                .iter()
                .filter(|r| !r.name.trim().is_empty())
                .map(|r| RoomSpec { name: r.name.clone(), kind: Some(r.kind.clone().unwrap_or_else(|| kind_of(&r.name).to_owned())) })
                .filter(|r| r.kind.as_deref() != Some("balcony"))
                .collect(),
        })
        .filter(|f| !f.rooms.is_empty())
        .collect();
    if floors.is_empty() {
        bail!("no rooms to lay out");
    }
    unique_names(&mut floors);
    let sized: Vec<Vec<(String, String, f64)>> = floors
        .iter()
        .map(|f| {
            f.rooms
                .iter()
                .map(|r| {
                    let k = r.kind.clone().unwrap_or_else(|| "other".into());
                    let (w, d) = default_size(&k, &r.name);
                    (r.name.clone(), k, w * d)
                })
                .collect()
        })
        .collect();
    let max_area = sized.iter().map(|rs| rs.iter().map(|r| r.2).sum::<f64>()).fold(0.0, f64::max);
    // A slightly wide footprint reads well in the isometric view.
    let width = ((max_area * 1.3).sqrt().clamp(4.0, 24.0) * 2.0).round() / 2.0;
    let depth = ((max_area / width) * 2.0).round().max(6.0) / 2.0;
    let mut plan = HousePlan::default();
    for (fi, (f, rooms)) in floors.iter().zip(&sized).enumerate() {
        let mut order: Vec<usize> = (0..rooms.len()).collect();
        order.sort_by(|a, b| rooms[*b].2.total_cmp(&rooms[*a].2));
        let total: f64 = rooms.iter().map(|r| r.2).sum();
        let scale = width * depth / total;
        let areas: Vec<f64> = order.iter().map(|&i| rooms[i].2 * scale).collect();
        let rects = squarify(&areas, [0.0, 0.0, width, depth]);
        let mut out_rooms = vec![Room::default(); rooms.len()];
        for (k, &i) in order.iter().enumerate() {
            let [x0, y0, x1, y1] = rects[k];
            out_rooms[i] = Room {
                name: rooms[i].0.clone(),
                kind: Some(rooms[i].1.clone()),
                polygon: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
                assumed: true,
                ..Default::default()
            };
        }
        plan.floors.push(Floor {
            name: f.name.clone(),
            level: if f.level == 0 && fi > 0 { fi as i32 } else { f.level },
            height_m: 2.8,
            rooms: out_rooms,
            ..Default::default()
        });
    }
    let issues = derive::normalize(&mut plan);
    if let Some(e) = issues.iter().find(|i| i.is_error()) {
        bail!("layout failed: {}", e.message);
    }
    if let Some(style) = emitters {
        let ground = plan.floors.iter().map(|f| f.level).filter(|l| *l >= 0).min().unwrap_or(0);
        let targets: Vec<(String, i32)> = plan
            .rooms()
            .filter(|(_, r)| !r.unheated() && !matches!(r.kind.as_deref(), Some("storage" | "hall" | "landing")))
            .map(|(f, r)| (r.id.clone(), f.level))
            .collect();
        for (room, level) in targets {
            let kind = match style {
                Emitters::Radiators => "radiator",
                Emitters::Underfloor => "underfloor",
                Emitters::Mixed if level == ground => "underfloor",
                Emitters::Mixed => "radiator",
            };
            let v = if kind == "radiator" { json!({ "kind": kind, "room": room, "wall": "exterior" }) } else { json!({ "kind": kind, "room": room }) };
            if edit::add_emitter(&mut plan, &v).is_ok() {
                if let Some(e) = plan.floors.iter_mut().flat_map(|f| f.emitters.iter_mut()).last() {
                    e.assumed = true;
                }
            }
        }
    }
    if let Some(kind) = heat_source_kind.filter(|k| matches!(*k, "boiler" | "heat_pump" | "electric")) {
        let ground = plan.floors.iter().filter(|f| f.level >= 0).min_by_key(|f| f.level).or(plan.floors.first()).cloned();
        if let Some(g) = ground {
            let pick =
                ["boiler", "garage", "kitchen", "hall", "wc"].iter().find_map(|k| g.rooms.iter().find(|r| r.kind.as_deref() == Some(k))).or(g.rooms.first());
            if let Some(r) = pick {
                let c = super::geom::centroid(&r.polygon);
                let name = match kind {
                    "heat_pump" => "Heat pump",
                    "electric" => "Electric boiler",
                    _ => "Boiler",
                };
                plan.heat_source = Some(HeatSource { name: name.into(), kind: kind.into(), floor_id: g.id.clone(), at: c, ..Default::default() });
            }
        }
    }
    derive::normalize(&mut plan);
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_counts_and_kinds() {
        let r = parse_rooms("Kitchen, living room, 2 bedrooms and a bathroom; two WCs");
        let names: Vec<&str> = r.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Kitchen", "Living room", "Bedroom 1", "Bedroom 2", "Bathroom", "WC 1", "WC 2"]);
        assert_eq!(r[2].kind.as_deref(), Some("bedroom"));
        assert_eq!(r[5].kind.as_deref(), Some("wc"));
        assert_eq!(kind_of("Kids' room"), "bedroom");
        assert_eq!(kind_of("Utility room"), "boiler");
        assert!(parse_rooms(" , and ,").is_empty());
    }

    #[test]
    fn packs_floors_into_one_footprint_without_overlap() {
        let specs = vec![
            FloorSpec { name: "Ground floor".into(), level: 0, rooms: parse_rooms("living room, kitchen, hall, wc, utility room, garage") },
            FloorSpec { name: "First floor".into(), level: 1, rooms: parse_rooms("3 bedrooms, bathroom, landing, bathroom") },
        ];
        let plan = build(&specs, Some(Emitters::Mixed), Some("boiler")).unwrap();
        assert_eq!(plan.floors.len(), 2);
        let d = derive::derive(&plan);
        let fp: Vec<[f64; 4]> = plan.floors.iter().map(|f| super::super::geom::bbox(f.rooms.iter().flat_map(|r| r.polygon.iter().copied()))).collect();
        assert_eq!(fp[0], fp[1], "floors share one footprint");
        for f in &plan.floors {
            let sum: f64 = f.rooms.iter().map(|r| super::super::geom::area(&r.polygon)).sum();
            let b = super::super::geom::bbox(f.rooms.iter().flat_map(|r| r.polygon.iter().copied()));
            assert!((sum - (b[2] - b[0]) * (b[3] - b[1])).abs() < 0.05, "rooms tile the footprint");
            assert!(f.rooms.iter().all(|r| r.assumed));
        }
        let mut issues_plan = plan.clone();
        assert!(derive::normalize(&mut issues_plan).iter().all(|i| !i.is_error()));
        // two bathrooms upstairs get distinct names; rooms stay recognisable
        let names: Vec<&str> = plan.floors[1].rooms.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"Bathroom") && names.contains(&"Bathroom 2"), "{names:?}");
        // underfloor downstairs, radiators upstairs, none in the garage / hall
        let g = &plan.floors[0];
        assert!(g.emitters.iter().all(|e| e.kind == EmitterKind::Underfloor && e.assumed));
        assert!(plan.floors[1].emitters.iter().all(|e| e.kind == EmitterKind::Radiator));
        let garage = g.rooms.iter().find(|r| r.kind.as_deref() == Some("garage")).unwrap();
        assert!(!g.emitters.iter().any(|e| e.room_id.as_deref() == Some(garage.id.as_str())));
        let hs = plan.heat_source.as_ref().unwrap();
        assert_eq!(hs.kind, "boiler");
        assert!(d.rooms.len() >= 11);
    }

    #[test]
    fn single_room_and_empty_input() {
        let p = build(&[FloorSpec { name: "Flat".into(), level: 0, rooms: parse_rooms("studio") }], None, None).unwrap();
        assert_eq!(p.floors[0].rooms.len(), 1);
        assert!(build(&[FloorSpec { name: "x".into(), level: 0, rooms: vec![] }], None, None).is_err());
    }
}
