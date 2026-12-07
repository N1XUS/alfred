//! Small 2D geometry kit for floor plans (metres, x right, y down).

pub type Pt = [f64; 2];

pub const EPS: f64 = 1e-6;

pub fn sub(a: Pt, b: Pt) -> Pt {
    [a[0] - b[0], a[1] - b[1]]
}
pub fn add(a: Pt, b: Pt) -> Pt {
    [a[0] + b[0], a[1] + b[1]]
}
pub fn scale(a: Pt, k: f64) -> Pt {
    [a[0] * k, a[1] * k]
}
pub fn dot(a: Pt, b: Pt) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
pub fn cross(a: Pt, b: Pt) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
pub fn len(a: Pt) -> f64 {
    dot(a, a).sqrt()
}
pub fn dist(a: Pt, b: Pt) -> f64 {
    len(sub(a, b))
}
pub fn lerp(a: Pt, b: Pt, t: f64) -> Pt {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}
pub fn round_pt(p: Pt, step: f64) -> Pt {
    if step <= 0.0 {
        return p;
    }
    [(p[0] / step).round() * step, (p[1] / step).round() * step].map(|v| (v * 1e6).round() / 1e6)
}

/// Signed shoelace area (positive = counter-clockwise in a y-up frame,
/// i.e. clockwise on screen with y down).
pub fn signed_area(poly: &[Pt]) -> f64 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    (0..n).map(|i| cross(poly[i], poly[(i + 1) % n])).sum::<f64>() / 2.0
}
pub fn area(poly: &[Pt]) -> f64 {
    signed_area(poly).abs()
}
pub fn perimeter(poly: &[Pt]) -> f64 {
    edges(poly).map(|(a, b)| dist(a, b)).sum()
}
pub fn edges(poly: &[Pt]) -> impl Iterator<Item = (Pt, Pt)> + '_ {
    let n = poly.len();
    (0..n).map(move |i| (poly[i], poly[(i + 1) % n]))
}
pub fn centroid(poly: &[Pt]) -> Pt {
    let a = signed_area(poly);
    if a.abs() < EPS {
        let n = poly.len().max(1) as f64;
        return [poly.iter().map(|p| p[0]).sum::<f64>() / n, poly.iter().map(|p| p[1]).sum::<f64>() / n];
    }
    let (mut cx, mut cy) = (0.0, 0.0);
    for (p, q) in edges(poly) {
        let c = cross(p, q);
        cx += (p[0] + q[0]) * c;
        cy += (p[1] + q[1]) * c;
    }
    [cx / (6.0 * a), cy / (6.0 * a)]
}
pub fn bbox(pts: impl IntoIterator<Item = Pt>) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in pts {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    if b[0] > b[2] {
        return [0.0; 4];
    }
    b
}

/// Even-odd point in polygon (points on the boundary may go either way).
pub fn contains(poly: &[Pt], p: Pt) -> bool {
    let mut inside = false;
    for (a, b) in edges(poly) {
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if p[0] < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// Distance from p to segment ab and the parameter t of the closest point.
pub fn seg_dist(p: Pt, a: Pt, b: Pt) -> (f64, f64) {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    if l2 < EPS {
        return (dist(p, a), 0.0);
    }
    let t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    (dist(p, lerp(a, b, t)), t)
}

fn seg_intersect_proper(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    let d1 = cross(sub(b, a), sub(c, a));
    let d2 = cross(sub(b, a), sub(d, a));
    let d3 = cross(sub(d, c), sub(a, c));
    let d4 = cross(sub(d, c), sub(b, c));
    d1 * d2 < -EPS && d3 * d4 < -EPS
}

/// True when two non-adjacent edges cross.
pub fn self_intersects(poly: &[Pt]) -> bool {
    let n = poly.len();
    for i in 0..n {
        for j in i + 1..n {
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue;
            }
            if seg_intersect_proper(poly[i], poly[(i + 1) % n], poly[j], poly[(j + 1) % n]) {
                return true;
            }
        }
    }
    false
}

/// Remove duplicate consecutive points, a repeated closing point and collinear vertices.
pub fn clean(poly: &[Pt]) -> Vec<Pt> {
    let mut v: Vec<Pt> = vec![];
    for p in poly {
        if v.last().is_none_or(|q| dist(*q, *p) > 1e-4) {
            v.push(*p);
        }
    }
    while v.len() > 1 && dist(v[0], *v.last().unwrap()) <= 1e-4 {
        v.pop();
    }
    let mut changed = true;
    while changed && v.len() > 3 {
        changed = false;
        let n = v.len();
        for i in 0..n {
            let (a, b, c) = (v[(i + n - 1) % n], v[i], v[(i + 1) % n]);
            let (d, _) = seg_dist(b, a, c);
            if d < 1e-4 && dot(sub(b, a), sub(c, b)) > 0.0 {
                v.remove(i);
                changed = true;
                break;
            }
        }
    }
    v
}

/// Orient so the signed area is positive.
pub fn orient(poly: &mut [Pt]) {
    if signed_area(poly) < 0.0 {
        poly.reverse();
    }
}

/// Ear-clipping triangulation of a simple polygon.
pub fn triangulate(poly: &[Pt]) -> Vec<[Pt; 3]> {
    let mut v: Vec<Pt> = poly.to_vec();
    orient(&mut v);
    let mut out = vec![];
    let mut guard = 0;
    while v.len() > 3 && guard < 10_000 {
        guard += 1;
        let n = v.len();
        let mut clipped = false;
        for i in 0..n {
            let (a, b, c) = (v[(i + n - 1) % n], v[i], v[(i + 1) % n]);
            if cross(sub(b, a), sub(c, b)) <= EPS {
                continue;
            }
            let tri = [a, b, c];
            let blocked = v.iter().enumerate().any(|(j, p)| j != i && j != (i + n - 1) % n && j != (i + 1) % n && in_tri(*p, &tri));
            if !blocked {
                out.push(tri);
                v.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }
    if v.len() == 3 {
        out.push([v[0], v[1], v[2]]);
    }
    out
}

fn in_tri(p: Pt, t: &[Pt; 3]) -> bool {
    let d1 = cross(sub(t[1], t[0]), sub(p, t[0]));
    let d2 = cross(sub(t[2], t[1]), sub(p, t[1]));
    let d3 = cross(sub(t[0], t[2]), sub(p, t[2]));
    d1 > EPS && d2 > EPS && d3 > EPS
}

/// Sutherland–Hodgman clip of `subject` by a convex, positively oriented `clip`.
fn clip_convex(subject: &[Pt], clip: &[Pt]) -> Vec<Pt> {
    let mut out = subject.to_vec();
    for (a, b) in edges(clip) {
        if out.is_empty() {
            break;
        }
        let input = std::mem::take(&mut out);
        let inside = |p: Pt| cross(sub(b, a), sub(p, a)) >= -EPS;
        for i in 0..input.len() {
            let (p, q) = (input[i], input[(i + 1) % input.len()]);
            let (pi, qi) = (inside(p), inside(q));
            if pi {
                out.push(p);
            }
            if pi != qi {
                let d = sub(q, p);
                let den = cross(sub(b, a), d);
                if den.abs() > EPS {
                    let t = cross(sub(b, a), sub(a, p)) / den;
                    out.push(lerp(p, q, t.clamp(0.0, 1.0)));
                }
            }
        }
    }
    out
}

/// Area of the intersection of two simple polygons (via triangulation).
pub fn intersection_area(a: &[Pt], b: &[Pt]) -> f64 {
    let (ba, bb) = (bbox(a.iter().copied()), bbox(b.iter().copied()));
    if ba[2] <= bb[0] || bb[2] <= ba[0] || ba[3] <= bb[1] || bb[3] <= ba[1] {
        return 0.0;
    }
    let ta = triangulate(a);
    let tb = triangulate(b);
    let mut s = 0.0;
    for x in &ta {
        for y in &tb {
            s += area(&clip_convex(x, y));
        }
    }
    s
}

/// A point well inside the polygon (for labels): the centroid when inside,
/// otherwise the inside midpoint of the widest horizontal chord through the middle.
pub fn label_point(poly: &[Pt]) -> Pt {
    let c = centroid(poly);
    if contains(poly, c) {
        return c;
    }
    let b = bbox(poly.iter().copied());
    let mut best = (0.0, c);
    for k in 1..20 {
        let y = b[1] + (b[3] - b[1]) * k as f64 / 20.0;
        let mut xs: Vec<f64> = vec![];
        for (p, q) in edges(poly) {
            if (p[1] > y) != (q[1] > y) {
                xs.push(p[0] + (y - p[1]) * (q[0] - p[0]) / (q[1] - p[1]));
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for w in xs.chunks(2) {
            if w.len() == 2 && w[1] - w[0] > best.0 {
                best = (w[1] - w[0], [(w[0] + w[1]) / 2.0, y]);
            }
        }
    }
    best.1
}

/// Collinear overlap of segment cd onto ab, as a parameter interval on ab
/// (None when not collinear within `tol` or no overlap).
pub fn collinear_overlap(a: Pt, b: Pt, c: Pt, d: Pt, tol: f64) -> Option<(f64, f64)> {
    let ab = sub(b, a);
    let l = len(ab);
    if l < EPS {
        return None;
    }
    let n = [-ab[1] / l, ab[0] / l];
    if dot(sub(c, a), n).abs() > tol || dot(sub(d, a), n).abs() > tol {
        return None;
    }
    let tc = dot(sub(c, a), ab) / (l * l);
    let td = dot(sub(d, a), ab) / (l * l);
    let (lo, hi) = (tc.min(td).max(0.0), tc.max(td).min(1.0));
    ((hi - lo) * l > 1e-3).then_some((lo, hi))
}

/// Subtract intervals from [0,1]; returns the remaining pieces.
pub fn interval_rest(cover: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut c: Vec<(f64, f64)> = cover.to_vec();
    c.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = vec![];
    let mut cur = 0.0;
    for (lo, hi) in c {
        if lo > cur + 1e-6 {
            out.push((cur, lo));
        }
        cur = f64::max(cur, hi);
    }
    if cur < 1.0 - 1e-6 {
        out.push((cur, 1.0));
    }
    out
}

/// Bearing (degrees clockwise from plan-up) of a plan direction vector.
pub fn plan_bearing(v: Pt) -> f64 {
    let deg = v[0].atan2(-v[1]).to_degrees();
    (deg + 360.0) % 360.0
}

pub fn compass(bearing: f64) -> &'static str {
    let b = ((bearing % 360.0) + 360.0) % 360.0;
    if !(45.0..315.0).contains(&b) {
        "N"
    } else if b < 135.0 {
        "E"
    } else if b < 225.0 {
        "S"
    } else {
        "W"
    }
}

/// Inset of a rectangle-ish polygon toward its centroid (cheap, for coverage defaults).
pub fn shrink_toward_centroid(poly: &[Pt], by: f64) -> Vec<Pt> {
    let c = centroid(poly);
    poly.iter()
        .map(|p| {
            let d = sub(*p, c);
            let l = len(d);
            if l <= by * 2.0 {
                *p
            } else {
                add(c, scale(d, (l - by * std::f64::consts::SQRT_2) / l))
            }
        })
        .collect()
}
