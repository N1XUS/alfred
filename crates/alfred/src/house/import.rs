//! Plan importers: plan JSON, sketch JSON (rects), LLM-extracted JSON
//! (vision), Apple RoomPlan JSON, SVG floor plans (labelled shapes), the
//! ha-floorplan SVG convention, and Magicplan XML.

use super::geom::{self, Pt};
use super::model::*;
use super::xml::{self, Node};
use crate::brief::text::Text;
use anyhow::{anyhow, bail, Context as _, Result};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// SVG / pixel plans: pixels per metre.
    pub px_per_m: Option<f64>,
    /// Real length (m) of the reference measurement named in `needs_scale`.
    pub known_length_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NeedsScale {
    /// Length of the reference in plan units (pixels).
    pub px: f64,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct Imported {
    pub plan: HousePlan,
    pub notes: String,
    pub needs_scale: Option<NeedsScale>,
    /// `notes` for the UI: a text object (`brief::text`), `{parts, sep}` of them, or `None` (English only).
    pub notes_i18n: Option<Value>,
}

impl Imported {
    fn new(plan: HousePlan, key: &'static str) -> Self {
        let t = Text::new(key);
        Self { plan, notes: t.en(), needs_scale: None, notes_i18n: Some(t.json()) }
    }
    /// A plan with no notes.
    pub fn plain(plan: HousePlan) -> Self {
        Self { plan, notes: String::new(), needs_scale: None, notes_i18n: None }
    }
}

fn parts(parts: Vec<Value>, sep: &str) -> Value {
    serde_json::json!({ "parts": parts, "sep": sep })
}

pub fn import_text(format: &str, data: &str, opts: &Options) -> Result<Imported> {
    match format {
        "json" | "plan" => {
            let v: Value = serde_json::from_str(data).context("not JSON")?;
            let v = v.get("plan").cloned().unwrap_or(v);
            Ok(Imported::new(serde_json::from_value(v).context("not a house plan")?, "house.import.json"))
        }
        "sketch" => sketch(&serde_json::from_str(data).context("not JSON")?),
        "extracted" | "vision" => from_extracted(&serde_json::from_str(data).context("not JSON")?, opts),
        "roomplan" => roomplan(&serde_json::from_str(data).context("RoomPlan export must be the JSON (CapturedRoom / CapturedStructure) variant")?),
        "svg" => svg(data, opts, false),
        "ha_svg" => svg(data, opts, true),
        "magicplan" => magicplan(data),
        "image" | "pdf" => bail!("images and PDFs are read by the AI: use the upload button (POST /api/house/import)"),
        other => bail!("unknown format '{other}' (roomplan, svg, ha_svg, magicplan, sketch, json)"),
    }
}

/// Scale and translate all geometry of a plan.
pub fn transform_plan(plan: &mut HousePlan, k: f64, dx: f64, dy: f64) {
    let t = |p: &mut Pt| {
        p[0] = (p[0] + dx) * k;
        p[1] = (p[1] + dy) * k;
    };
    for f in plan.floors.iter_mut() {
        f.rooms.iter_mut().for_each(|r| r.polygon.iter_mut().for_each(t));
        for d in f.doors.iter_mut() {
            t(&mut d.at);
            d.width_m *= k;
        }
        for w in f.windows.iter_mut() {
            t(&mut w.at);
            w.width_m *= k;
        }
        f.stairs.iter_mut().for_each(|s| s.polygon.iter_mut().for_each(t));
        for e in f.emitters.iter_mut() {
            if let Some(a) = &mut e.at {
                t(a);
            }
            if let Some(p) = &mut e.polygon {
                p.iter_mut().for_each(t);
            }
        }
    }
    for p in plan.placements.iter_mut() {
        p.x = (p.x + dx) * k;
        p.y = (p.y + dy) * k;
    }
}

/// Move the plan so its bounding box starts at (0, 0).
fn to_origin(plan: &mut HousePlan) {
    let b = geom::bbox(plan.floors.iter().flat_map(|f| f.rooms.iter().flat_map(|r| r.polygon.iter().copied())));
    if b[0].abs() > 1e-9 || b[1].abs() > 1e-9 {
        transform_plan(plan, 1.0, -b[0], -b[1]);
    }
}

fn round_plan(plan: &mut HousePlan) {
    transform_plan(plan, 1.0, 0.0, 0.0);
    for f in plan.floors.iter_mut() {
        for r in f.rooms.iter_mut() {
            r.polygon = r.polygon.iter().map(|p| geom::round_pt(*p, 0.01)).collect();
        }
    }
}

fn pretty_label(l: &str) -> String {
    // camelCase / snake_case → "Living room"
    let mut s = String::new();
    for (i, c) in l.chars().enumerate() {
        if c == '_' || c == '-' {
            s.push(' ');
        } else if c.is_uppercase() && i > 0 {
            s.push(' ');
            s.extend(c.to_lowercase());
        } else if i == 0 {
            s.extend(c.to_uppercase());
        } else {
            s.push(c);
        }
    }
    s
}

pub fn kind_from_name(name: &str) -> Option<String> {
    let n = name.to_lowercase();
    let k = [
        ("living", "living"),
        ("lounge", "living"),
        ("kitchen", "kitchen"),
        ("dining", "living"),
        ("bath", "bathroom"),
        ("shower", "bathroom"),
        ("wc", "wc"),
        ("toilet", "wc"),
        ("bed", "bedroom"),
        ("kid", "bedroom"),
        ("nursery", "bedroom"),
        ("office", "office"),
        ("study", "office"),
        ("hall", "hall"),
        ("entr", "hall"),
        ("corridor", "hall"),
        ("landing", "landing"),
        ("garage", "garage"),
        ("balcony", "balcony"),
        ("terrace", "terrace"),
        ("boiler", "boiler"),
        ("utility", "boiler"),
        ("laundry", "boiler"),
        ("storage", "storage"),
        ("pantry", "storage"),
    ]
    .iter()
    .find(|(k, _)| n.contains(k))
    .map(|(_, v)| v.to_string());
    k
}

// ------------------------------------------------------------------ sketch JSON

/// `{floors:[{name, level|height, rooms:[{id, name, rect:[x0,z0,x1,z1]}], stairs:{rect}, balcony:{rect}}]}`.
pub fn sketch(v: &Value) -> Result<Imported> {
    let rect4 = |r: &Value| -> Option<Vec<Pt>> {
        let a = r.as_array()?;
        let (x0, y0, x1, y1) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?, a.get(3)?.as_f64()?);
        Some(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]])
    };
    let mut plan = HousePlan { version: VERSION, ..Default::default() };
    for (i, f) in v.get("floors").and_then(Value::as_array).ok_or_else(|| anyhow!("no floors"))?.iter().enumerate() {
        let mut fl = Floor {
            name: f.get("name").and_then(Value::as_str).unwrap_or("Floor").into(),
            level: i as i32,
            height_m: f.get("height").and_then(Value::as_f64).unwrap_or(2.8),
            ..Default::default()
        };
        for r in f.get("rooms").and_then(Value::as_array).into_iter().flatten() {
            let Some(poly) = r.get("rect").and_then(rect4).or_else(|| poly_of(r.get("polygon"))) else { continue };
            let name = r.get("name").and_then(Value::as_str).unwrap_or("Room").to_owned();
            fl.rooms.push(Room {
                id: r.get("id").and_then(Value::as_str).unwrap_or_default().into(),
                kind: kind_from_name(&name),
                name,
                polygon: poly,
                ..Default::default()
            });
        }
        if let Some(p) = f.pointer("/balcony/rect").and_then(rect4) {
            fl.rooms.push(Room { id: "balcony".into(), name: "Balcony".into(), polygon: p, kind: Some("balcony".into()), ..Default::default() });
        }
        if let Some(p) = f.pointer("/stairs/rect").and_then(rect4) {
            fl.stairs.push(Stairs { polygon: p, to_level: if i == 0 { 1 } else { i as i32 - 1 }, ..Default::default() });
        }
        plan.floors.push(fl);
    }
    Ok(Imported::new(plan, "house.import.sketch"))
}

fn poly_of(v: Option<&Value>) -> Option<Vec<Pt>> {
    v?.as_array()?.iter().map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).collect()
}

// ------------------------------------------------------------------ LLM extraction

/// Normalise the JSON a vision model extracted from a floor plan picture.
/// Accepts rooms as `polygon` or `rect: [x, y, w, h]`, sizes as `width` or
/// `width_m`, units `m` or `px` (+ `scale_reference {description, px}`).
pub fn from_extracted(v: &Value, opts: &Options) -> Result<Imported> {
    let v = v.get("plan").unwrap_or(v);
    let num = |o: &Value, ks: &[&str]| ks.iter().find_map(|k| o.get(*k).and_then(Value::as_f64));
    let pt = |o: &Value| -> Option<Pt> {
        let a = o.get("at").or_else(|| o.get("position"))?;
        if let Some(arr) = a.as_array() {
            return Some([arr.first()?.as_f64()?, arr.get(1)?.as_f64()?]);
        }
        Some([a.get("x")?.as_f64()?, a.get("y")?.as_f64()?])
    };
    let xywh = |o: &Value| -> Option<Vec<Pt>> {
        let a = o.get("rect")?.as_array()?;
        let (x, y, w, h) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?, a.get(3)?.as_f64()?);
        Some(super::edit::rect(x, y, w, h))
    };
    let mut plan = HousePlan { version: VERSION, north_deg: v.get("north_deg").and_then(Value::as_f64).unwrap_or(0.0), ..Default::default() };
    let floors = v.get("floors").and_then(Value::as_array).ok_or_else(|| anyhow!("no floors in the extracted plan"))?;
    for (i, f) in floors.iter().enumerate() {
        let mut fl = Floor {
            id: f.get("id").and_then(Value::as_str).unwrap_or_default().into(),
            name: f.get("name").and_then(Value::as_str).unwrap_or_default().into(),
            level: f.get("level").and_then(Value::as_i64).map(|l| l as i32).unwrap_or(i as i32),
            height_m: num(f, &["height_m", "height"]).unwrap_or(2.8),
            ..Default::default()
        };
        for r in f.get("rooms").and_then(Value::as_array).into_iter().flatten() {
            let Some(poly) = poly_of(r.get("polygon")).or_else(|| xywh(r)) else { continue };
            let name = r.get("name").and_then(Value::as_str).unwrap_or("Room").to_owned();
            let kind = r.get("kind").and_then(Value::as_str).map(str::to_owned).or_else(|| kind_from_name(&name));
            fl.rooms.push(Room {
                id: r.get("id").and_then(Value::as_str).unwrap_or_default().into(),
                name,
                polygon: poly,
                kind,
                ceiling_m: num(r, &["ceiling_m"]),
                area_id: r.get("area_id").and_then(Value::as_str).map(str::to_owned),
                assumed: false,
            });
        }
        for d in f.get("doors").and_then(Value::as_array).into_iter().flatten() {
            if let Some(at) = pt(d) {
                fl.doors.push(Door { at, width_m: num(d, &["width_m", "width"]).unwrap_or(0.9), ..Default::default() });
            }
        }
        for w in f.get("windows").and_then(Value::as_array).into_iter().flatten() {
            if let Some(at) = pt(w) {
                fl.windows.push(Window {
                    at,
                    width_m: num(w, &["width_m", "width"]).unwrap_or(1.2),
                    height_m: num(w, &["height_m", "height"]).unwrap_or(1.3),
                    sill_m: num(w, &["sill_m", "sill"]).unwrap_or(0.9),
                    ..Default::default()
                });
            }
        }
        for s in f.get("stairs").and_then(Value::as_array).into_iter().flatten() {
            if let Some(p) = poly_of(s.get("polygon")).or_else(|| xywh(s)) {
                fl.stairs.push(Stairs {
                    polygon: p,
                    to_level: s.get("to_level").and_then(Value::as_i64).map(|l| l as i32).unwrap_or(fl.level + 1),
                    ..Default::default()
                });
            }
        }
        plan.floors.push(fl);
    }
    let mut notes = v.get("notes").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut notes_i18n = None;
    let px = v.get("units").and_then(Value::as_str).is_some_and(|u| u.starts_with("px") || u.starts_with("pix"));
    let mut needs = None;
    if px {
        let reference = v.get("scale_reference");
        let ref_px = reference.and_then(|r| r.get("px").and_then(Value::as_f64));
        let k = match (opts.px_per_m, opts.known_length_m, ref_px) {
            (Some(ppm), _, _) if ppm > 0.0 => Some(1.0 / ppm),
            (_, Some(m), Some(p)) if p > 0.0 && m > 0.0 => Some(m / p),
            _ => None,
        };
        match k {
            Some(k) => transform_plan(&mut plan, k, 0.0, 0.0),
            None => {
                let (px, description) = match (ref_px, reference.and_then(|r| r.get("description").and_then(Value::as_str))) {
                    (Some(p), Some(d)) => (p, d.to_owned()),
                    _ => {
                        let b = geom::bbox(plan.floors.iter().flat_map(|f| f.rooms.iter().flat_map(|r| r.polygon.iter().copied())));
                        (b[2] - b[0], "the whole house, left to right".to_owned())
                    }
                };
                needs = Some(NeedsScale { px, description });
                notes_i18n = Some(parts(vec![Value::String(notes.trim().to_owned()), Text::new("house.import.no_dimensions").json()], " "));
                notes.push_str(" The picture has no readable dimensions: tell me one real length to scale it.");
            }
        }
    }
    to_origin(&mut plan);
    round_plan(&mut plan);
    Ok(Imported { plan, notes: notes.trim().to_owned(), needs_scale: needs, notes_i18n })
}

// ------------------------------------------------------------------ Apple RoomPlan

struct Surface {
    center: Pt,
    dir: Pt,
    width: f64,
    height: f64,
    y: f64,
    story: i32,
}

fn surface(v: &Value) -> Option<Surface> {
    let t: Vec<f64> = v.get("transform")?.as_array()?.iter().filter_map(Value::as_f64).collect();
    if t.len() != 16 {
        return None;
    }
    let d: Vec<f64> = v.get("dimensions")?.as_array()?.iter().filter_map(Value::as_f64).collect();
    let dl = (t[0] * t[0] + t[2] * t[2]).sqrt().max(1e-9);
    Some(Surface {
        // simd_float4x4 is encoded column by column: translation = column 3, local x axis = column 0.
        center: [t[12], t[14]],
        dir: [t[0] / dl, t[2] / dl],
        width: *d.first()?,
        height: d.get(1).copied().unwrap_or(0.0),
        y: t[13],
        story: v.get("story").and_then(Value::as_i64).unwrap_or(0) as i32,
    })
}

fn ends(s: &Surface) -> (Pt, Pt) {
    let h = geom::scale(s.dir, s.width / 2.0);
    (geom::sub(s.center, h), geom::add(s.center, h))
}

/// Chain wall segments into a closed outline (None when they don't close).
fn chain(walls: &[&Surface]) -> Option<Vec<Pt>> {
    if walls.len() < 3 {
        return None;
    }
    let segs: Vec<(Pt, Pt)> = walls.iter().map(|w| ends(w)).collect();
    let mut used = vec![false; segs.len()];
    used[0] = true;
    let mut pts = vec![segs[0].0];
    let mut cur = segs[0].1;
    for _ in 1..segs.len() {
        let mut best: Option<(f64, usize, bool)> = None;
        for (i, s) in segs.iter().enumerate() {
            if used[i] {
                continue;
            }
            for (rev, p) in [(false, s.0), (true, s.1)] {
                let d = geom::dist(cur, p);
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, i, rev));
                }
            }
        }
        let (d, i, rev) = best?;
        if d > 0.6 {
            return None;
        }
        used[i] = true;
        let (a, b) = if rev { (segs[i].1, segs[i].0) } else { segs[i] };
        pts.push(geom::lerp(cur, a, 0.5));
        cur = b;
    }
    if geom::dist(cur, pts[0]) > 0.6 {
        return None;
    }
    pts[0] = geom::lerp(cur, pts[0], 0.5);
    Some(pts)
}

fn hull(mut pts: Vec<Pt>) -> Vec<Pt> {
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let mut lower: Vec<Pt> = vec![];
    for p in &pts {
        while lower.len() >= 2 && geom::cross(geom::sub(lower[lower.len() - 1], lower[lower.len() - 2]), geom::sub(*p, lower[lower.len() - 2])) <= 0.0 {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<Pt> = vec![];
    for p in pts.iter().rev() {
        while upper.len() >= 2 && geom::cross(geom::sub(upper[upper.len() - 1], upper[upper.len() - 2]), geom::sub(*p, upper[upper.len() - 2])) <= 0.0 {
            upper.pop();
        }
        upper.push(*p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Apple RoomPlan export (the JSON variant of `CapturedRoom` or iOS 17
/// `CapturedStructure` with `rooms` / `sections`). USDZ is not parsed.
pub fn roomplan(v: &Value) -> Result<Imported> {
    let rooms: Vec<&Value> = match v.get("rooms").and_then(Value::as_array) {
        Some(r) if !r.is_empty() => r.iter().collect(),
        _ => vec![v],
    };
    let sections: Vec<(String, Pt)> = v
        .get("sections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(rooms.iter().flat_map(|r| r.get("sections").and_then(Value::as_array).into_iter().flatten()))
        .filter_map(|s| {
            let c: Vec<f64> = s.get("center")?.as_array()?.iter().filter_map(Value::as_f64).collect();
            Some((s.get("label").and_then(Value::as_str).unwrap_or("room").to_owned(), [*c.first()?, *c.get(2)?]))
        })
        .collect();
    let mut plan = HousePlan { version: VERSION, ..Default::default() };
    let mut notes = vec![];
    let mut notes_i18n = vec![];
    let mut objects = 0;
    let mut floor_y: std::collections::BTreeMap<i32, f64> = Default::default();
    for (ri, r) in rooms.iter().enumerate() {
        let walls: Vec<Surface> = r.get("walls").and_then(Value::as_array).into_iter().flatten().filter_map(surface).collect();
        if walls.is_empty() {
            continue;
        }
        let story = r.get("story").and_then(Value::as_i64).map(|s| s as i32).unwrap_or(walls[0].story);
        let base = walls.iter().map(|w| w.y - w.height / 2.0).fold(f64::MAX, f64::min);
        floor_y.entry(story).and_modify(|y| *y = y.min(base)).or_insert(base);
        let wr: Vec<&Surface> = walls.iter().collect();
        let poly = match chain(&wr) {
            Some(p) => p,
            None => {
                notes.push(format!("room {} walls don't close; used their outline hull", ri + 1));
                notes_i18n.push(Text::new("house.import.open_walls").p("n", ri + 1).json());
                hull(
                    walls
                        .iter()
                        .flat_map(|w| {
                            let (a, b) = ends(w);
                            [a, b]
                        })
                        .collect(),
                )
            }
        };
        let label = sections.iter().find(|(_, c)| geom::contains(&poly, *c)).map(|(l, _)| l.clone());
        let name = match label.as_deref() {
            Some("unidentified") | None => format!("Room {}", ri + 1),
            Some(l) => pretty_label(l),
        };
        let height = walls.iter().map(|w| w.height).fold(0.0, f64::max);
        let fi = match plan.floors.iter().position(|f| f.level == story) {
            Some(i) => i,
            None => {
                plan.floors.push(Floor {
                    name: if story == 0 { "Ground floor".into() } else { format!("Floor {story}") },
                    level: story,
                    height_m: (height + 0.3).max(2.5),
                    ..Default::default()
                });
                plan.floors.len() - 1
            }
        };
        plan.floors[fi].rooms.push(Room {
            kind: kind_from_name(&name),
            name,
            polygon: poly,
            ceiling_m: (height > 1.5).then_some((height * 100.0).round() / 100.0),
            ..Default::default()
        });
        for (key, window) in [("doors", false), ("openings", false), ("windows", true)] {
            for s in r.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(surface) {
                let bottom = s.y - s.height / 2.0 - floor_y.get(&story).copied().unwrap_or(base);
                if window {
                    plan.floors[fi].windows.push(Window {
                        at: s.center,
                        width_m: s.width,
                        height_m: s.height,
                        sill_m: (bottom * 100.0).round() / 100.0,
                        ..Default::default()
                    });
                } else {
                    plan.floors[fi].doors.push(Door {
                        at: s.center,
                        width_m: s.width,
                        name: (key == "openings").then(|| "Opening".into()),
                        ..Default::default()
                    });
                }
            }
        }
        objects += r.get("objects").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    }
    if plan.floors.is_empty() {
        bail!("no walls in this RoomPlan export");
    }
    to_origin(&mut plan);
    round_plan(&mut plan);
    if objects > 0 {
        notes.push(format!("{objects} furniture objects ignored"));
        notes_i18n.push(Text::new("house.import.furniture").p("n", objects).json());
    }
    let i18n = parts(vec![Text::new("house.import.roomplan").json(), parts(notes_i18n, "; ")], " ");
    Ok(Imported { plan, notes: format!("RoomPlan scan. {}", notes.join("; ")), needs_scale: None, notes_i18n: Some(i18n) })
}

// ------------------------------------------------------------------ SVG

type Affine = [f64; 6]; // a b c d e f

const IDENTITY: Affine = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn mul(m: Affine, n: Affine) -> Affine {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}
fn apply(m: Affine, p: Pt) -> Pt {
    [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]]
}

fn numbers(s: &str) -> Vec<f64> {
    let mut out = vec![];
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<f64>| {
        if let Ok(v) = cur.parse() {
            out.push(v);
        }
        cur.clear();
    };
    let mut prev = ' ';
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && (cur.is_empty() || prev == 'e' || prev == 'E')) || c == 'e' || c == 'E' {
            if c == '.' && cur.contains('.') && !cur.contains('e') {
                flush(&mut cur, &mut out);
            }
            cur.push(c);
        } else if c == '-' || c == '+' {
            flush(&mut cur, &mut out);
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
        }
        prev = c;
    }
    flush(&mut cur, &mut out);
    out
}

fn parse_transform(s: &str) -> Affine {
    let mut m = IDENTITY;
    for part in s.split(')') {
        let Some((name, args)) = part.split_once('(') else { continue };
        let a = numbers(args);
        let t = match name.trim().trim_start_matches(',').trim() {
            "translate" => [1.0, 0.0, 0.0, 1.0, a.first().copied().unwrap_or(0.0), a.get(1).copied().unwrap_or(0.0)],
            "scale" => {
                let sx = a.first().copied().unwrap_or(1.0);
                [sx, 0.0, 0.0, a.get(1).copied().unwrap_or(sx), 0.0, 0.0]
            }
            "matrix" if a.len() == 6 => [a[0], a[1], a[2], a[3], a[4], a[5]],
            "rotate" => {
                let r = a.first().copied().unwrap_or(0.0).to_radians();
                let (c, s) = (r.cos(), r.sin());
                let rot = [c, s, -s, c, 0.0, 0.0];
                match (a.get(1), a.get(2)) {
                    (Some(cx), Some(cy)) => mul(mul([1.0, 0.0, 0.0, 1.0, *cx, *cy], rot), [1.0, 0.0, 0.0, 1.0, -cx, -cy]),
                    _ => rot,
                }
            }
            _ => IDENTITY,
        };
        m = mul(m, t);
    }
    m
}

/// First subpath of an SVG path as a point list (curves reduced to their end points).
fn path_points(d: &str) -> Vec<Pt> {
    let mut out: Vec<Pt> = vec![];
    let mut cur: Pt = [0.0, 0.0];
    let mut toks: Vec<(char, Vec<f64>)> = vec![];
    let mut buf = String::new();
    let mut c0 = None;
    for ch in d.chars() {
        if ch.is_ascii_alphabetic() && ch != 'e' && ch != 'E' {
            if let Some(c) = c0 {
                toks.push((c, numbers(&buf)));
            }
            c0 = Some(ch);
            buf.clear();
        } else {
            buf.push(ch);
        }
    }
    if let Some(c) = c0 {
        toks.push((c, numbers(&buf)));
    }
    for (c, nums) in toks {
        let rel = c.is_ascii_lowercase();
        let up = c.to_ascii_uppercase();
        if up == 'Z' {
            break;
        }
        if up == 'M' && !out.is_empty() {
            break; // only the outer outline
        }
        let step = match up {
            'M' | 'L' | 'T' => 2,
            'H' | 'V' => 1,
            'C' => 6,
            'S' | 'Q' => 4,
            'A' => 7,
            _ => continue,
        };
        for chunk in nums.chunks(step) {
            if chunk.len() < step {
                break;
            }
            let base = if rel { cur } else { [0.0, 0.0] };
            cur = match up {
                'H' => [chunk[0] + if rel { cur[0] } else { 0.0 }, cur[1]],
                'V' => [cur[0], chunk[0] + if rel { cur[1] } else { 0.0 }],
                _ => [base[0] + chunk[step - 2], base[1] + chunk[step - 1]],
            };
            out.push(cur);
        }
    }
    out
}

struct Shape {
    pts: Vec<Pt>,
    label: Option<String>,
    id: Option<String>,
    floor: usize,
}

fn shape_points(n: &Node) -> Option<Vec<Pt>> {
    let f = |k: &str| n.attr(k).and_then(|v| numbers(v).first().copied());
    match n.local() {
        "rect" => {
            let (x, y, w, h) = (f("x").unwrap_or(0.0), f("y").unwrap_or(0.0), f("width")?, f("height")?);
            Some(super::edit::rect(x, y, w, h))
        }
        "polygon" | "polyline" => {
            let v = numbers(n.attr("points")?);
            Some(v.chunks(2).filter(|c| c.len() == 2).map(|c| [c[0], c[1]]).collect())
        }
        "path" => Some(path_points(n.attr("d")?)),
        "circle" | "ellipse" => {
            let (cx, cy) = (f("cx").unwrap_or(0.0), f("cy").unwrap_or(0.0));
            let r = f("r").or_else(|| f("rx")).unwrap_or(1.0);
            Some(super::edit::rect(cx - r, cy - r, 2.0 * r, 2.0 * r))
        }
        "line" => Some(vec![[f("x1")?, f("y1")?], [f("x2")?, f("y2")?]]),
        "use" | "image" => {
            let (x, y) = (f("x").unwrap_or(0.0), f("y").unwrap_or(0.0));
            let (w, h) = (f("width").unwrap_or(0.0), f("height").unwrap_or(0.0));
            Some(super::edit::rect(x, y, w.max(0.01), h.max(0.01)))
        }
        _ => None,
    }
}

fn generic_id(id: &str) -> bool {
    let l = id.to_lowercase();
    ["path", "rect", "polygon", "g", "svg", "layer", "use", "image", "circle", "text", "tspan", "line", "ellipse"]
        .iter()
        .any(|p| l.starts_with(p) && l[p.len()..].chars().all(|c| c.is_ascii_digit() || c == '-' || c == '_'))
}

fn is_entity_id(id: &str) -> bool {
    let Some((d, o)) = id.split_once('.') else { return false };
    const DOMAINS: &[&str] = &[
        "light",
        "switch",
        "sensor",
        "binary_sensor",
        "climate",
        "cover",
        "lock",
        "fan",
        "media_player",
        "camera",
        "vacuum",
        "alarm_control_panel",
        "valve",
        "water_heater",
        "humidifier",
        "button",
        "input_boolean",
        "device_tracker",
        "person",
        "remote",
        "siren",
        "number",
        "select",
    ];
    DOMAINS.contains(&d) && !o.is_empty() && o.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn label_of(n: &Node) -> Option<String> {
    n.attr("data-room")
        .or_else(|| n.attr("data-name"))
        .or_else(|| n.attr("inkscape:label"))
        .or_else(|| n.attr("aria-label"))
        .map(str::to_owned)
        .or_else(|| n.children.iter().find(|c| c.local() == "title").map(|t| t.all_text().trim().to_owned()))
        .filter(|s| !s.is_empty())
}

/// SVG floor plan: closed shapes with a label (data-room, inkscape:label,
/// <title>, a meaningful id, or a <text> inside them) are rooms. Top-level
/// groups labelled like floors become floors. `ha` = ha-floorplan
/// convention: `area.*` / `room.*` ids are rooms, entity ids are devices.
pub fn svg(src: &str, opts: &Options, ha: bool) -> Result<Imported> {
    let root = xml::parse(src).map_err(|e| anyhow!("bad SVG: {e}"))?;
    let svg_el = root.children.iter().find(|c| c.local() == "svg").ok_or_else(|| anyhow!("no <svg> element"))?;
    let mut ppm = opts.px_per_m.or_else(|| svg_el.attr("data-px-per-m").or_else(|| svg_el.attr("data-scale")).and_then(|v| numbers(v).first().copied()));
    let mut floors: Vec<String> = vec![];
    let mut shapes: Vec<Shape> = vec![];
    let mut texts: Vec<(String, Pt, usize)> = vec![];
    let mut devices: Vec<(String, Pt, usize)> = vec![];
    let floor_re = |s: &str| {
        let l = s.to_lowercase();
        l.contains("floor") || l.contains("level") || l.contains("storey") || l.contains("etage") || l.starts_with("story")
    };
    svg_el.walk(&mut |n, anc| {
        let mut m = IDENTITY;
        for a in anc.iter().chain(std::iter::once(&n)) {
            if let Some(t) = a.attr("transform") {
                m = mul(m, parse_transform(t));
            }
        }
        // Floor = nearest ancestor group (or self) labelled like a floor.
        let fl = anc
            .iter()
            .chain(std::iter::once(&n))
            .filter(|a| a.local() == "g")
            .filter_map(|a| label_of(a).or_else(|| a.attr("id").map(str::to_owned)).filter(|l| floor_re(l)))
            .next_back();
        let fi = match fl {
            Some(l) => match floors.iter().position(|x| *x == l) {
                Some(i) => i,
                None => {
                    floors.push(l);
                    floors.len() - 1
                }
            },
            None => usize::MAX,
        };
        if n.local() == "text" {
            let x = n.attr("x").and_then(|v| numbers(v).first().copied()).unwrap_or(0.0);
            let y = n.attr("y").and_then(|v| numbers(v).first().copied()).unwrap_or(0.0);
            let t = n.all_text().trim().to_owned();
            if !t.is_empty() {
                texts.push((t, apply(m, [x, y]), fi));
            }
            return;
        }
        let Some(pts) = shape_points(n) else { return };
        let pts: Vec<Pt> = pts.into_iter().map(|p| apply(m, p)).collect();
        let id = n.attr("id").map(str::to_owned);
        if ha {
            if let Some(id) = &id {
                if is_entity_id(id) {
                    let c = geom::centroid(&pts);
                    devices.push((id.clone(), c, fi));
                    return;
                }
            }
        }
        if pts.len() < 3 || geom::area(&pts) < 1e-6 {
            return;
        }
        let mut label = label_of(n);
        if ha {
            match id.as_deref() {
                Some(i) if i.starts_with("area.") || i.starts_with("room.") => label = label.or_else(|| Some(pretty_label(&i[5..]))),
                _ if n.attr("class").is_some_and(|c| c.split_whitespace().any(|c| c == "room")) => {}
                _ => {
                    if label.is_none() {
                        return;
                    }
                }
            }
        } else if label.is_none() {
            label = id.clone().filter(|i| !generic_id(i)).map(|i| pretty_label(&i));
        }
        shapes.push(Shape { pts, label, id, floor: fi });
    });
    // Unnamed shapes take the text inside them; drop the rest (walls, furniture).
    for s in shapes.iter_mut().filter(|s| s.label.is_none()) {
        if let Some((t, _, _)) = texts.iter().filter(|(_, p, f)| *f == s.floor && geom::contains(&s.pts, *p)).min_by(|a, b| a.0.len().cmp(&b.0.len())) {
            s.label = Some(t.lines().next().unwrap_or(t).trim().to_owned());
        }
    }
    shapes.retain(|s| s.label.is_some());
    // Drop shapes that contain another named shape entirely (outer house outline, floor groups).
    // Shapes outside any floor group (usize::MAX) land on the first floor.
    let same_floor = |a: usize, b: usize| a % usize::MAX == b % usize::MAX;
    let keep: Vec<bool> = (0..shapes.len())
        .map(|i| {
            !(0..shapes.len()).any(|j| {
                j != i
                    && same_floor(shapes[i].floor, shapes[j].floor)
                    && geom::area(&shapes[i].pts) > geom::area(&shapes[j].pts) * 1.5
                    && geom::intersection_area(&shapes[i].pts, &shapes[j].pts) > geom::area(&shapes[j].pts) * 0.9
            })
        })
        .collect();
    let mut idx = 0;
    shapes.retain(|_| {
        idx += 1;
        keep[idx - 1]
    });
    if shapes.is_empty() {
        bail!("no labelled rooms in this SVG (give rooms an id, a <title>, data-room or a text label inside)");
    }
    let mut plan = HousePlan { version: VERSION, ..Default::default() };
    let floor_count = floors.len().max(1);
    for i in 0..floor_count {
        let name = floors.get(i).cloned().unwrap_or_else(|| "Ground floor".into());
        plan.floors.push(Floor { name, level: i as i32, height_m: 2.8, ..Default::default() });
    }
    let fidx = |f: usize| if f == usize::MAX { 0 } else { f };
    for s in &shapes {
        let name = s.label.clone().unwrap();
        let area_id = s.id.as_deref().filter(|i| i.starts_with("area.")).map(|i| i[5..].to_owned());
        plan.floors[fidx(s.floor)].rooms.push(Room { kind: kind_from_name(&name), name, polygon: s.pts.clone(), area_id, ..Default::default() });
    }
    for (e, p, f) in &devices {
        plan.placements.push(Placement { entity_id: e.clone(), floor_id: String::new(), x: p[0], y: p[1], height_m: 1.5 });
        let _ = f;
    }
    let mut device_floors: Vec<usize> = devices.iter().map(|d| fidx(d.2)).collect();
    // Scale.
    let mut needs = None;
    if ppm.is_none() {
        let (longest, room) = shapes
            .iter()
            .flat_map(|s| geom::edges(&s.pts).map(move |(a, b)| (geom::dist(a, b), s.label.clone().unwrap_or_default())))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((1.0, String::new()));
        match opts.known_length_m {
            Some(m) if m > 0.0 => ppm = Some(longest / m),
            _ => {
                // Plans drawn in metres already (sizes like 4 × 3.5) need no scale.
                let b = geom::bbox(shapes.iter().flat_map(|s| s.pts.iter().copied()));
                if b[2] - b[0] <= 60.0 && b[3] - b[1] <= 60.0 {
                    ppm = Some(1.0);
                } else {
                    needs = Some(NeedsScale { px: (longest * 100.0).round() / 100.0, description: format!("the longest wall of {room}") });
                }
            }
        }
    }
    if let Some(p) = ppm.filter(|p| *p > 0.0) {
        let pls = std::mem::take(&mut plan.placements);
        transform_plan(&mut plan, 1.0 / p, 0.0, 0.0);
        plan.placements = pls
            .into_iter()
            .map(|mut x| {
                x.x /= p;
                x.y /= p;
                x
            })
            .collect();
    }
    let ids: Vec<String> = (0..plan.floors.len()).map(|i| format!("floor_{i}")).collect();
    for (i, f) in plan.floors.iter_mut().enumerate() {
        f.id = ids[i].clone();
    }
    for (p, f) in plan.placements.iter_mut().zip(device_floors.drain(..)) {
        p.floor_id = ids[f.min(ids.len() - 1)].clone();
    }
    to_origin(&mut plan);
    round_plan(&mut plan);
    let notes = format!(
        "SVG: {} rooms on {} floor(s){}",
        shapes.len(),
        floor_count,
        if devices.is_empty() { String::new() } else { format!(", {} devices", devices.len()) }
    );
    let notes_i18n = Some(Text::new("house.import.svg").p("rooms", shapes.len()).p("floors", floor_count).p("devices", devices.len()).json());
    Ok(Imported { plan, notes, needs_scale: needs, notes_i18n })
}

// ------------------------------------------------------------------ Magicplan

/// Magicplan XML export (best effort): `<floor>` elements with `<room>`s
/// made of `<point x y>` corners (metres).
pub fn magicplan(src: &str) -> Result<Imported> {
    let root = xml::parse(src).map_err(|e| anyhow!("bad XML: {e}"))?;
    let mut plan = HousePlan { version: VERSION, ..Default::default() };
    let mut floor_nodes: Vec<&Node> = vec![];
    root.walk(&mut |n, _| {
        if n.local().eq_ignore_ascii_case("floor") {
            floor_nodes.push(n);
        }
    });
    if floor_nodes.is_empty() {
        floor_nodes.push(&root);
    }
    for (i, f) in floor_nodes.iter().enumerate() {
        let level = f.attr("floorType").or_else(|| f.attr("level")).and_then(|v| v.parse::<i32>().ok()).unwrap_or(i as i32);
        let mut fl = Floor {
            name: f.attr("name").or_else(|| f.attr("title")).map(str::to_owned).unwrap_or_else(|| {
                if level == 0 {
                    "Ground floor".into()
                } else {
                    format!("Floor {level}")
                }
            }),
            level,
            height_m: 2.8,
            ..Default::default()
        };
        let mut rooms: Vec<&Node> = vec![];
        f.walk(&mut |n, _| {
            if n.local().eq_ignore_ascii_case("room") {
                rooms.push(n);
            }
        });
        for r in rooms {
            let mut pts = vec![];
            r.walk(&mut |n, _| {
                if n.local().eq_ignore_ascii_case("point") {
                    let g = |k: &str| n.attr(k).and_then(|v| v.parse::<f64>().ok());
                    if let (Some(x), Some(y)) = (g("snappedX").or_else(|| g("x")), g("snappedY").or_else(|| g("y"))) {
                        pts.push([x, y]);
                    }
                }
            });
            if pts.len() < 3 {
                continue;
            }
            let name = r.attr("name").or_else(|| r.attr("type")).or_else(|| r.attr("label")).unwrap_or("Room").to_owned();
            fl.rooms.push(Room { kind: kind_from_name(&name), name, polygon: pts, ..Default::default() });
        }
        if !fl.rooms.is_empty() {
            plan.floors.push(fl);
        }
    }
    if plan.floors.is_empty() {
        bail!("no rooms with <point> corners found (export the plan as XML from Magicplan)");
    }
    to_origin(&mut plan);
    round_plan(&mut plan);
    Ok(Imported::new(plan, "house.import.magicplan"))
}
