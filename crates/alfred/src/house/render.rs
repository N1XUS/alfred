//! Plan → PNG sketch for the vision self-check loop: the model compares its
//! own transcription, drawn the same way as a floor plan sheet, with the
//! user's picture. Floors are laid out left to right; rooms carry their
//! number from the legend (digits only, no font needed).

use super::derive;
use super::geom::{self, Pt};
use super::model::{EmitterKind, EquipmentKind, Floor, HousePlan};
use anyhow::{anyhow, bail, Result};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};

type Rgb = (u8, u8, u8);

const MAX_PX: f64 = 1400.0;
const PAD: f64 = 40.0;

/// One numbered room on the render.
#[derive(Debug, Clone)]
pub struct LegendRow {
    pub n: usize,
    pub floor: String,
    pub name: String,
    pub area: f64,
}

pub struct Render {
    pub png: Vec<u8>,
    pub legend: Vec<LegendRow>,
}

/// 3×5 digit glyphs, row-major, top bit first.
const DIGITS: [u16; 10] = [
    0b111_101_101_101_111,
    0b010_110_010_010_111,
    0b111_001_111_100_111,
    0b111_001_111_001_111,
    0b101_101_111_001_001,
    0b111_100_111_001_111,
    0b111_100_111_101_111,
    0b111_001_001_001_001,
    0b111_101_111_101_111,
    0b111_101_111_001_111,
];

const FILLS: [(u8, u8, u8); 6] = [(255, 236, 200), (210, 236, 255), (220, 245, 215), (245, 220, 240), (255, 250, 205), (225, 225, 250)];

fn floor_points(f: &Floor) -> impl Iterator<Item = Pt> + '_ {
    f.rooms.iter().flat_map(|r| r.polygon.iter().copied()).chain(f.stairs.iter().flat_map(|s| s.polygon.iter().copied()))
}

fn poly_path(pts: &[Pt], map: &dyn Fn(Pt) -> (f32, f32)) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let (x, y) = map(*pts.first()?);
    pb.move_to(x, y);
    for p in &pts[1..] {
        let (x, y) = map(*p);
        pb.line_to(x, y);
    }
    pb.close();
    pb.finish()
}

fn paint(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p.anti_alias = true;
    p
}

fn draw_number(pm: &mut Pixmap, n: usize, cx: f32, cy: f32, cell: f32) {
    let s = n.to_string();
    let w = s.len() as f32 * 4.0 * cell - cell;
    let (x0, y0) = (cx - w / 2.0, cy - 2.5 * cell);
    if let Some(r) = Rect::from_xywh(x0 - cell, y0 - cell, w + 2.0 * cell, 7.0 * cell) {
        pm.fill_rect(r, &paint(255, 255, 255, 230), Transform::identity(), None);
    }
    let ink = paint(0, 0, 0, 255);
    for (i, ch) in s.bytes().enumerate() {
        let g = DIGITS[(ch - b'0') as usize];
        for bit in 0..15 {
            if g & (1 << (14 - bit)) != 0 {
                let (row, col) = (bit / 3, bit % 3);
                if let Some(r) = Rect::from_xywh(x0 + (i as f32 * 4.0 + col as f32) * cell, y0 + row as f32 * cell, cell, cell) {
                    pm.fill_rect(r, &ink, Transform::identity(), None);
                }
            }
        }
    }
}

/// Unit direction of the room edge nearest to `p` on this floor (doors/windows sit on walls).
fn wall_dir(f: &Floor, p: Pt) -> Pt {
    let mut best = (f64::MAX, [1.0, 0.0]);
    for r in &f.rooms {
        for (a, b) in geom::edges(&r.polygon) {
            let d = geom::sub(b, a);
            let l = geom::len(d);
            if l < 1e-9 {
                continue;
            }
            let t = (geom::dot(geom::sub(p, a), d) / (l * l)).clamp(0.0, 1.0);
            let dist = geom::dist(p, geom::lerp(a, b, t));
            if dist < best.0 {
                best = (dist, geom::scale(d, 1.0 / l));
            }
        }
    }
    best.1
}

pub fn render(plan: &HousePlan) -> Result<Render> {
    let floors: Vec<&Floor> = plan.floors.iter().filter(|f| !f.rooms.is_empty()).collect();
    if floors.is_empty() {
        bail!("nothing to draw");
    }
    let boxes: Vec<[f64; 4]> = floors.iter().map(|f| geom::bbox(floor_points(f))).collect();
    let widest = boxes.iter().map(|b| b[2] - b[0]).fold(0.0, f64::max);
    let gap = widest * 0.15;
    let total_w = boxes.iter().map(|b| b[2] - b[0]).sum::<f64>() + gap * (floors.len() - 1) as f64;
    let total_h = boxes.iter().map(|b| b[3] - b[1]).fold(0.0, f64::max);
    let extent = total_w.max(total_h);
    if !extent.is_finite() || extent <= 1e-9 {
        bail!("plan has no size");
    }
    let s = (MAX_PX - 2.0 * PAD) / extent;
    let (w, h) = ((total_w * s + 2.0 * PAD).ceil() as u32, (total_h * s + 2.0 * PAD).ceil() as u32);
    let mut pm = Pixmap::new(w.max(64), h.max(64)).ok_or_else(|| anyhow!("render size"))?;
    pm.fill(Color::WHITE);
    let cell = ((s * 0.09) as f32).clamp(3.0, 7.0);
    let wall = Stroke { width: ((s * 0.06) as f32).clamp(2.0, 5.0), ..Default::default() };
    let thin = Stroke { width: 1.5, ..Default::default() };
    let mut legend = vec![];
    let mut ox = 0.0;
    for (f, b) in floors.iter().zip(&boxes) {
        let x_off = ox;
        let map = move |p: Pt| (((p[0] - b[0] + x_off) * s + PAD) as f32, ((p[1] - b[1]) * s + PAD) as f32);
        for (i, r) in f.rooms.iter().enumerate() {
            if let Some(path) = poly_path(&r.polygon, &map) {
                let (cr, cg, cb) = if r.outdoor() { (235, 235, 235) } else { FILLS[i % FILLS.len()] };
                pm.fill_path(&path, &paint(cr, cg, cb, 255), FillRule::Winding, Transform::identity(), None);
            }
        }
        for st in &f.stairs {
            if let Some(path) = poly_path(&st.polygon, &map) {
                pm.fill_path(&path, &paint(150, 150, 150, 140), FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&path, &paint(80, 80, 80, 255), &thin, Transform::identity(), None);
            }
        }
        for r in &f.rooms {
            if let Some(path) = poly_path(&r.polygon, &map) {
                let line = if r.outdoor() { thin.clone() } else { wall.clone() };
                pm.stroke_path(&path, &paint(20, 20, 20, 255), &line, Transform::identity(), None);
            }
        }
        // Openings: doors red, windows blue, drawn along the nearest wall.
        let mut opening = |at: Pt, width: f64, rgb: (u8, u8, u8)| {
            let d = wall_dir(f, at);
            let (a, c) = (geom::add(at, geom::scale(d, -width / 2.0)), geom::add(at, geom::scale(d, width / 2.0)));
            let mut pb = PathBuilder::new();
            let (ax, ay) = map(a);
            let (cx, cy) = map(c);
            pb.move_to(ax, ay);
            pb.line_to(cx, cy);
            if let Some(path) = pb.finish() {
                let st = Stroke { width: wall.width * 2.2, ..Default::default() };
                pm.stroke_path(&path, &paint(rgb.0, rgb.1, rgb.2, 255), &st, Transform::identity(), None);
            }
        };
        for d in &f.doors {
            opening(d.at, d.width_m, (220, 40, 40));
        }
        for wi in &f.windows {
            opening(wi.at, wi.width_m, (40, 110, 230));
        }
        // Radiators / AC units: dark orange bars along their wall.
        for e in f.emitters.iter().filter(|e| matches!(e.kind, EmitterKind::Radiator | EmitterKind::Ac)) {
            if let Some(at) = e.at {
                let len = e.length_m.unwrap_or(if e.kind == EmitterKind::Ac { 0.9 } else { 1.0 });
                opening(at, len, (200, 110, 20));
            }
        }
        // Wall heating: a light orange band on the room side of its wall (radiator bars sit on the wall line).
        for e in f.emitters.iter().filter(|e| e.kind == EmitterKind::WallHeating) {
            let de = derive::derive_emitter(f, e);
            let (Some(at), Some(len)) = (de.at, de.length_m) else { continue };
            let a = de.angle_deg.to_radians();
            let d = [a.cos(), a.sin()];
            let mut nrm = [-d[1], d[0]];
            let room_c = de.room_id.as_ref().and_then(|id| f.rooms.iter().find(|r| &r.id == id)).map(|r| geom::centroid(&r.polygon));
            if room_c.is_some_and(|c| geom::dot(geom::sub(c, at), nrm) < 0.0) {
                nrm = geom::scale(nrm, -1.0);
            }
            let mid = geom::add(at, geom::scale(nrm, 0.1));
            let (p0, p1) = (map(geom::add(mid, geom::scale(d, -len / 2.0))), map(geom::add(mid, geom::scale(d, len / 2.0))));
            let mut pb = PathBuilder::new();
            pb.move_to(p0.0, p0.1);
            pb.line_to(p1.0, p1.1);
            if let Some(path) = pb.finish() {
                let st = Stroke { width: wall.width * 1.6, ..Default::default() };
                pm.stroke_path(&path, &paint(255, 150, 90, 220), &st, Transform::identity(), None);
            }
        }
        // Equipment: tanks teal circles, pumps purple diamonds, batteries green boxes, solar arrays dark-blue grids.
        let top_level = plan.floors.iter().map(|f| f.level).max().unwrap_or(0);
        for q in &f.equipment {
            let de = derive::derive_equipment(f, q, f.level == top_level);
            let a = de.angle_deg.to_radians();
            let (u, v) = ([a.cos(), a.sin()], [-a.sin(), a.cos()]);
            let quad = |c: Pt, w: f64, dp: f64| -> Vec<Pt> {
                [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                    .iter()
                    .map(|(sx, sy)| geom::add(c, geom::add(geom::scale(u, sx * w / 2.0), geom::scale(v, sy * dp / 2.0))))
                    .collect()
            };
            let (shape, fill, edge): (Vec<Pt>, Rgb, Rgb) = match q.kind {
                EquipmentKind::HotWaterTank => {
                    let r = de.width_m / 2.0;
                    (
                        (0..20).map(|i| geom::add(de.at, [r * (i as f64 * 0.314_159).cos(), r * (i as f64 * 0.314_159).sin()])).collect(),
                        (20, 160, 170),
                        (0, 70, 80),
                    )
                }
                EquipmentKind::WaterPump => (
                    vec![
                        geom::add(de.at, geom::scale(u, 0.16)),
                        geom::add(de.at, geom::scale(v, 0.16)),
                        geom::sub(de.at, geom::scale(u, 0.16)),
                        geom::sub(de.at, geom::scale(v, 0.16)),
                    ],
                    (170, 50, 180),
                    (70, 0, 80),
                ),
                EquipmentKind::Battery => (quad(de.at, de.width_m, de.depth_m.max(0.2)), (40, 170, 80), (0, 80, 30)),
                EquipmentKind::SolarPanels => (de.polygon.clone().unwrap_or_default(), (25, 50, 130), (120, 160, 230)),
            };
            let Some(path) = poly_path(&shape, &map) else { continue };
            pm.fill_path(&path, &paint(fill.0, fill.1, fill.2, 255), FillRule::Winding, Transform::identity(), None);
            pm.stroke_path(&path, &paint(edge.0, edge.1, edge.2, 255), &thin, Transform::identity(), None);
            if let (EquipmentKind::SolarPanels, Some(poly)) = (q.kind, &de.polygon) {
                // Panel grid: lines across the array every metre along its direction.
                let along: Vec<f64> = poly.iter().map(|p| geom::dot(geom::sub(*p, de.at), u)).collect();
                let across: Vec<f64> = poly.iter().map(|p| geom::dot(geom::sub(*p, de.at), v)).collect();
                let (a0, a1) = (along.iter().cloned().fold(f64::MAX, f64::min), along.iter().cloned().fold(f64::MIN, f64::max));
                let (c0, c1) = (across.iter().cloned().fold(f64::MAX, f64::min), across.iter().cloned().fold(f64::MIN, f64::max));
                let mut pb = PathBuilder::new();
                let mut t = a0 + 1.0;
                while t < a1 - 0.05 {
                    let (x0, y0) = map(geom::add(de.at, geom::add(geom::scale(u, t), geom::scale(v, c0))));
                    let (x1, y1) = map(geom::add(de.at, geom::add(geom::scale(u, t), geom::scale(v, c1))));
                    pb.move_to(x0, y0);
                    pb.line_to(x1, y1);
                    t += 1.0;
                }
                let (x0, y0) = map(geom::add(de.at, geom::add(geom::scale(u, a0), geom::scale(v, (c0 + c1) / 2.0))));
                let (x1, y1) = map(geom::add(de.at, geom::add(geom::scale(u, a1), geom::scale(v, (c0 + c1) / 2.0))));
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                if let Some(grid) = pb.finish() {
                    pm.stroke_path(&grid, &paint(edge.0, edge.1, edge.2, 255), &thin, Transform::identity(), None);
                }
            }
        }
        // Heat source: a filled box, 0.56 m along its wall × its depth, drawn as stored (angle_deg).
        if let Some(hs) = plan.heat_source.as_ref().filter(|h| h.floor_id == f.id) {
            let d = match hs.angle_deg {
                Some(a) => [a.to_radians().cos(), a.to_radians().sin()],
                None => [1.0, 0.0],
            };
            let nrm = [-d[1], d[0]];
            let half = geom::scale(d, 0.28);
            let deep = geom::scale(nrm, super::edit::HEAT_SOURCE_DEPTH_M / 2.0);
            let corners = [
                geom::sub(geom::sub(hs.at, half), deep),
                geom::sub(geom::add(hs.at, half), deep),
                geom::add(geom::add(hs.at, half), deep),
                geom::add(geom::sub(hs.at, half), deep),
            ];
            if let Some(path) = poly_path(&corners, &map) {
                pm.fill_path(&path, &paint(235, 90, 30, 255), FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&path, &paint(90, 30, 0, 255), &thin, Transform::identity(), None);
            }
        }
        for r in &f.rooms {
            let n = legend.len() + 1;
            let (cx, cy) = map(geom::label_point(&r.polygon));
            draw_number(&mut pm, n, cx, cy, cell);
            legend.push(LegendRow {
                n,
                floor: if f.name.is_empty() { format!("level {}", f.level) } else { f.name.clone() },
                name: r.name.clone(),
                area: geom::area(&r.polygon),
            });
        }
        ox += b[2] - b[0] + gap;
    }
    let png = pm.encode_png().map_err(|e| anyhow!("png: {e}"))?;
    Ok(Render { png, legend })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::house::model::{Door, Room};

    #[test]
    fn renders_numbered_rooms_as_png() {
        let room = |name: &str, x: f64, w: f64| Room { name: name.into(), polygon: vec![[x, 0.0], [x + w, 0.0], [x + w, 4.0], [x, 4.0]], ..Default::default() };
        let plan = HousePlan {
            floors: vec![
                Floor {
                    name: "Ground".into(),
                    rooms: vec![room("Living", 0.0, 5.0), room("Hall", 5.0, 2.0)],
                    doors: vec![Door { at: [5.0, 2.0], width_m: 0.9, ..Default::default() }],
                    ..Default::default()
                },
                Floor { name: "First".into(), level: 1, rooms: vec![room("Bed", 0.0, 4.0)], ..Default::default() },
            ],
            ..Default::default()
        };
        let r = render(&plan).unwrap();
        assert_eq!(&r.png[1..4], b"PNG");
        assert_eq!(r.legend.len(), 3);
        assert_eq!(r.legend[2].n, 3);
        assert_eq!(r.legend[2].floor, "First");
        assert!((r.legend[0].area - 20.0).abs() < 1e-9);
        assert!(render(&HousePlan::default()).is_err());
    }
}
