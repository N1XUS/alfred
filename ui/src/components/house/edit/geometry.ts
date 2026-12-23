// Geometry for the hand editor of the house plan (rooms as polygons in metres, x right, y down). Pure functions,
// unit-tested in geometry.test.ts; the hub validates every saved plan again (house/derive.rs).

import type { HousePlan } from "../../../api/house.ts";

export type Pt = [number, number];
/** What the canvas shows: x, y, width, height in metres. */
export type View = [number, number, number, number];

/** Points closer than this are the same point (1 mm). */
const EPS = 1e-3;
/** Smallest room the editor accepts (m²). */
export const MIN_AREA = 0.5;

export const sub = (a: Pt, b: Pt): Pt => [a[0] - b[0], a[1] - b[1]];
export const add = (a: Pt, b: Pt): Pt => [a[0] + b[0], a[1] + b[1]];
const dot = (a: Pt, b: Pt) => a[0] * b[0] + a[1] * b[1];
const cross = (a: Pt, b: Pt) => a[0] * b[1] - a[1] * b[0];
const len = (a: Pt) => Math.hypot(a[0], a[1]);
export const dist = (a: Pt, b: Pt) => len(sub(a, b));
const same = (a: Pt, b: Pt) => dist(a, b) < EPS;
/** Round to millimetres (keeps saved plans tidy and makes equal points compare equal). */
export const tidy = (p: Pt): Pt => [Math.round(p[0] * 1000) / 1000 || 0, Math.round(p[1] * 1000) / 1000 || 0];

export function signedArea(poly: Pt[]): number {
  let s = 0;
  for (let i = 0; i < poly.length; i++) {
    const a = poly[i];
    const b = poly[(i + 1) % poly.length];
    s += a[0] * b[1] - b[0] * a[1];
  }
  return s / 2;
}
export const area = (poly: Pt[]) => Math.abs(signedArea(poly));

export function centroid(poly: Pt[]): Pt {
  const a = signedArea(poly);
  if (Math.abs(a) < 1e-9) {
    const n = poly.length || 1;
    return [poly.reduce((s, p) => s + p[0], 0) / n, poly.reduce((s, p) => s + p[1], 0) / n];
  }
  let cx = 0;
  let cy = 0;
  for (let i = 0; i < poly.length; i++) {
    const p = poly[i];
    const q = poly[(i + 1) % poly.length];
    const f = p[0] * q[1] - q[0] * p[1];
    cx += (p[0] + q[0]) * f;
    cy += (p[1] + q[1]) * f;
  }
  return [cx / (6 * a), cy / (6 * a)];
}

export function bbox(points: Iterable<Pt>): [number, number, number, number] {
  let b: [number, number, number, number] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const p of points) b = [Math.min(b[0], p[0]), Math.min(b[1], p[1]), Math.max(b[2], p[0]), Math.max(b[3], p[1])];
  return b[0] > b[2] ? [0, 0, 0, 0] : b;
}

export const rect = (x: number, y: number, w: number, d: number): Pt[] => [
  [x, y],
  [x + w, y],
  [x + w, y + d],
  [x, y + d],
];

/** Distance from `p` to segment ab and the position along it (0..1). */
export function segDist(p: Pt, a: Pt, b: Pt): { d: number; t: number } {
  const ab = sub(b, a);
  const l2 = dot(ab, ab);
  const t = l2 < 1e-12 ? 0 : Math.max(0, Math.min(1, dot(sub(p, a), ab) / l2));
  return { d: dist(p, [a[0] + ab[0] * t, a[1] + ab[1] * t]), t };
}

/** Even-odd point in polygon. */
export function contains(poly: Pt[], p: Pt): boolean {
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const a = poly[i];
    const b = poly[j];
    if (a[1] > p[1] !== b[1] > p[1] && p[0] < ((b[0] - a[0]) * (p[1] - a[1])) / (b[1] - a[1]) + a[0]) inside = !inside;
  }
  return inside;
}

/** Inside and not on the outline (within `tol`). */
function strictlyInside(poly: Pt[], p: Pt, tol = 0.01): boolean {
  if (!contains(poly, p)) return false;
  for (let i = 0; i < poly.length; i++) if (segDist(p, poly[i], poly[(i + 1) % poly.length]).d < tol) return false;
  return true;
}

/** Proper crossing of segments ab and cd (touching ends or collinear overlap don't count). */
function crosses(a: Pt, b: Pt, c: Pt, d: Pt): boolean {
  const d1 = cross(sub(b, a), sub(c, a));
  const d2 = cross(sub(b, a), sub(d, a));
  const d3 = cross(sub(d, c), sub(a, c));
  const d4 = cross(sub(d, c), sub(b, c));
  const tol = 1e-9;
  return ((d1 > tol && d2 < -tol) || (d1 < -tol && d2 > tol)) && ((d3 > tol && d4 < -tol) || (d3 < -tol && d4 > tol));
}

export function selfIntersects(poly: Pt[]): boolean {
  const n = poly.length;
  for (let i = 0; i < n; i++)
    for (let j = i + 1; j < n; j++) {
      if (j === i + 1 || (i === 0 && j === n - 1)) continue;
      if (crosses(poly[i], poly[(i + 1) % n], poly[j], poly[(j + 1) % n])) return true;
    }
  // a corner lying on a non-adjacent wall (pinched outline)
  for (let i = 0; i < n; i++)
    for (let j = 0; j < n; j++) {
      if (j === i || (j + 1) % n === i) continue;
      if (segDist(poly[i], poly[j], poly[(j + 1) % n]).d < EPS) return true;
    }
  return false;
}

/** Drop repeated points and corners on a straight wall. */
export function clean(poly: Pt[]): Pt[] {
  let out = poly.map(tidy).filter((p, i, all) => !same(p, all[(i + 1) % all.length]));
  let changed = true;
  while (changed && out.length > 3) {
    changed = false;
    for (let i = 0; i < out.length; i++) {
      const a = out[(i + out.length - 1) % out.length];
      const b = out[i];
      const c = out[(i + 1) % out.length];
      // collinear, whether b lies between a and c or folds back
      if (Math.abs(cross(sub(b, a), sub(c, b))) < 1e-6) {
        out = out.filter((_, k) => k !== i);
        changed = true;
        break;
      }
    }
  }
  return out;
}

/** Does `a` overlap `b` by more than touching walls? */
export function overlaps(a: Pt[], b: Pt[]): boolean {
  for (let i = 0; i < a.length; i++)
    for (let j = 0; j < b.length; j++) if (crosses(a[i], a[(i + 1) % a.length], b[j], b[(j + 1) % b.length])) return true;
  const probes = (p: Pt[]) => [...p, ...p.map((q, i) => mid(q, p[(i + 1) % p.length])), centroid(p)];
  return probes(a).some((q) => strictlyInside(b, q)) || probes(b).some((q) => strictlyInside(a, q));
}
const mid = (a: Pt, b: Pt): Pt => [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];

export type PolygonProblem = "corners" | "small" | "crosses" | "overlap" | "small_zone" | "outside";

/** Why a room outline can't be saved (null = fine): too few corners, too small, walls crossing, or overlapping
 * one of `others` (the other rooms on its floor). */
export function problem(poly: Pt[], others: Pt[][] = []): PolygonProblem | null {
  if (poly.length < 3) return "corners";
  if (selfIntersects(poly)) return "crosses";
  if (area(poly) < MIN_AREA) return "small";
  if (others.some((o) => o.length >= 3 && overlaps(poly, o))) return "overlap";
  return null;
}

// ---------------------------------------------------------------- snapping

export interface SnapOpts {
  /** Grid step, metres (0 = off). */
  grid: number;
  /** How close counts as "at" another wall or corner, metres (a few pixels at the current zoom). */
  tol: number;
}

/** Snap a dragged corner: onto a corner of another room, else onto another room's wall, else line it up with
 * other corners (each axis), else onto the grid. */
export function snapPoint(p: Pt, others: Pt[][], o: SnapOpts): Pt {
  let best: Pt | null = null;
  let bestD = o.tol;
  for (const poly of others)
    for (const q of poly) {
      const d = dist(p, q);
      if (d <= bestD) {
        best = q;
        bestD = d;
      }
    }
  if (best) return tidy(best);
  for (const poly of others)
    for (let i = 0; i < poly.length; i++) {
      const a = poly[i];
      const b = poly[(i + 1) % poly.length];
      const { d, t } = segDist(p, a, b);
      if (d <= bestD) {
        bestD = d;
        best = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
      }
    }
  if (best) {
    // on a wall: keep the grid along it when the wall is straight across or up
    const g = o.grid > 0 ? (v: number) => Math.round(v / o.grid) * o.grid : (v: number) => v;
    const wall = nearestWall(best, others);
    if (wall && Math.abs(wall[0][1] - wall[1][1]) < EPS) return tidy([g(best[0]), best[1]]);
    if (wall && Math.abs(wall[0][0] - wall[1][0]) < EPS) return tidy([best[0], g(best[1])]);
    return tidy(best);
  }
  return tidy([alignAxis(p[0], others, 0, o), alignAxis(p[1], others, 1, o)]);
}

function nearestWall(p: Pt, others: Pt[][]): [Pt, Pt] | null {
  for (const poly of others)
    for (let i = 0; i < poly.length; i++) if (segDist(p, poly[i], poly[(i + 1) % poly.length]).d < EPS) return [poly[i], poly[(i + 1) % poly.length]];
  return null;
}

function alignAxis(v: number, others: Pt[][], k: 0 | 1, o: SnapOpts): number {
  let best: number | null = null;
  let bestD = o.tol;
  for (const poly of others)
    for (const q of poly) {
      const d = Math.abs(q[k] - v);
      if (d <= bestD) {
        best = q[k];
        bestD = d;
      }
    }
  if (best !== null) return best;
  return o.grid > 0 ? Math.round(v / o.grid) * o.grid : v;
}

/** Snap a move of `moving` points by `delta`: per axis, the smallest nudge that lines a moved corner up with a corner
 * of another room (within tol), else the delta on the grid. */
export function snapDelta(moving: Pt[], delta: Pt, others: Pt[][], o: SnapOpts): Pt {
  const axis = (k: 0 | 1): number => {
    let best: number | null = null;
    let bestD = o.tol;
    for (const p of moving) {
      const v = p[k] + delta[k];
      for (const poly of others)
        for (const q of poly) {
          const d = Math.abs(q[k] - v);
          if (d <= bestD) {
            bestD = d;
            best = delta[k] + (q[k] - v);
          }
        }
    }
    if (best !== null) return best;
    return o.grid > 0 ? Math.round(delta[k] / o.grid) * o.grid : delta[k];
  };
  return [axis(0), axis(1)];
}

/** Outward unit normal of edge i (from corner i to i+1), whatever the polygon's winding. */
export function edgeNormal(poly: Pt[], i: number): Pt {
  const a = poly[i];
  const b = poly[(i + 1) % poly.length];
  const d = sub(b, a);
  const l = len(d) || 1;
  // y down: for a positive signed area (clockwise on screen) the outside is on the left of a→b
  const s = signedArea(poly) >= 0 ? 1 : -1;
  return [(s * d[1]) / l, (-s * d[0]) / l];
}

/** Mouse cursor for dragging wall i: it only moves across itself. */
export function resizeCursor(poly: Pt[], i: number): "ew" | "ns" | "nwse" | "nesw" {
  const n = edgeNormal(poly, i);
  const deg = ((Math.atan2(n[1], n[0]) * 180) / Math.PI + 180) % 180;
  return deg < 22.5 || deg >= 157.5 ? "ew" : deg < 67.5 ? "nwse" : deg < 112.5 ? "ns" : "nesw";
}

/** Move wall i (corners i and i+1) outward by `by` metres (negative = inward). */
export function moveEdge(poly: Pt[], i: number, by: number): Pt[] {
  const n = edgeNormal(poly, i);
  const j = (i + 1) % poly.length;
  return poly.map((p, k) => (k === i || k === j ? tidy([p[0] + n[0] * by, p[1] + n[1] * by]) : p));
}

/** Snap a wall move: the wall lines up with a parallel wall of another room within tol, else moves by grid steps. */
export function snapEdgeOffset(poly: Pt[], i: number, by: number, others: Pt[][], o: SnapOpts): number {
  const n = edgeNormal(poly, i);
  const a = poly[i];
  const pos = dot(a, n) + by;
  let best: number | null = null;
  let bestD = o.tol;
  for (const other of others)
    for (const q of other) {
      const d = Math.abs(dot(q, n) - pos);
      if (d <= bestD) {
        bestD = d;
        best = by + (dot(q, n) - pos);
      }
    }
  if (best !== null) return best;
  return o.grid > 0 ? Math.round(by / o.grid) * o.grid : by;
}

/** Insert a corner in wall i: at `at`, else in its middle (to bend a straight wall). */
export function insertCorner(poly: Pt[], i: number, at?: Pt): Pt[] {
  const out = poly.slice();
  out.splice(i + 1, 0, tidy(at ?? mid(poly[i], poly[(i + 1) % poly.length])));
  return out;
}

/** What of an outline is at `p`: a corner within `tol`, else the nearest wall, with the spot on it for a new corner
 * (whole grid steps from the wall's start, clear of its ends). `d` = distance from `p`. */
export function outlineAt(poly: Pt[], p: Pt, tol: number, grid: number): { corner: number; d: number } | { wall: number; at: Pt; d: number } {
  let corner = 0;
  poly.forEach((q, i) => {
    if (dist(p, q) < dist(p, poly[corner])) corner = i;
  });
  if (dist(p, poly[corner]) <= tol) return { corner, d: dist(p, poly[corner]) };
  let best = { wall: 0, d: Infinity, t: 0 };
  poly.forEach((q, i) => {
    const s = segDist(p, q, poly[(i + 1) % poly.length]);
    if (s.d < best.d) best = { wall: i, ...s };
  });
  const a = poly[best.wall];
  const b = poly[(best.wall + 1) % poly.length];
  const l = dist(a, b);
  const along = grid > 0 && l > 2 * grid ? Math.min(l - grid, Math.max(grid, Math.round((best.t * l) / grid) * grid)) : l / 2;
  return { wall: best.wall, at: tidy([a[0] + ((b[0] - a[0]) * along) / l, a[1] + ((b[1] - a[1]) * along) / l]), d: best.d };
}

/** Like moveEdge, but where wall i goes straight on into the next one (a corner added to a straight wall), the corner
 * becomes a right-angled step instead of slanting the neighbour. Wall i keeps its number. */
export function pushEdge(poly: Pt[], i: number, by: number): Pt[] {
  if (Math.abs(by) < EPS) return poly;
  const n = poly.length;
  const j = (i + 1) % n;
  const moved = moveEdge(poly, i, by);
  const straight = (k: number) => {
    const [u, v] = [sub(poly[k], poly[(k + n - 1) % n]), sub(poly[(k + 1) % n], poly[k])];
    return dot(u, v) > 0 && Math.abs(cross(u, v)) < 0.01 * len(u) * len(v);
  };
  const seq = [moved[i], moved[j]];
  if (straight(j)) seq.push(poly[j]);
  for (let k = 2; k < n; k++) seq.push(poly[(i + k) % n]);
  if (straight(i)) seq.push(poly[i]);
  return seq.map((_, k) => seq[(k - i + seq.length) % seq.length]);
}

/** The part of `poly` inside the upright rectangle with opposite corners `a` and `b` (fewer than 3 points = nothing). */
export function clipToRect(poly: Pt[], a: Pt, b: Pt): Pt[] {
  let out = poly;
  for (const k of [0, 1] as const)
    for (const [limit, sign] of [
      [Math.min(a[k], b[k]), 1],
      [Math.max(a[k], b[k]), -1],
    ]) {
      const side = (p: Pt) => (p[k] - limit) * sign;
      out = out.flatMap((p, i) => {
        const q = out[(i + 1) % out.length];
        const [sp, sq] = [side(p), side(q)];
        const cut: Pt[] = (sp > 0 && sq < 0) || (sp < 0 && sq > 0) ? [add(p, [((q[0] - p[0]) * sp) / (sp - sq), ((q[1] - p[1]) * sp) / (sp - sq)])] : [];
        return sp >= 0 ? [p, ...cut] : cut;
      });
    }
  return clean(out);
}

/** A point well inside the outline: its centroid, or for a shape bent around it (an L), the middle of its widest part. */
export function innerPoint(poly: Pt[]): Pt {
  const c = centroid(poly);
  if (poly.length < 3 || strictlyInside(poly, c)) return c;
  const [, y0, , y1] = bbox(poly);
  let best = { w: 0, p: c };
  for (let s = 1; s < 12; s++) {
    const y = y0 + ((y1 - y0) * s) / 12;
    const xs = poly
      .flatMap((a, i) => {
        const b = poly[(i + 1) % poly.length];
        return a[1] > y !== b[1] > y ? [a[0] + ((b[0] - a[0]) * (y - a[1])) / (b[1] - a[1])] : [];
      })
      .sort((u, v) => u - v);
    for (let k = 0; k + 1 < xs.length; k += 2) if (xs[k + 1] - xs[k] > best.w) best = { w: xs[k + 1] - xs[k], p: [(xs[k] + xs[k + 1]) / 2, y] };
  }
  return best.p;
}

// ---------------------------------------------------------------- things in a room

/** The outline moved inward by `by` metres; the outline itself when nothing sensible is left (a narrow room). */
export function inset(poly: Pt[], by: number): Pt[] {
  const n = poly.length;
  const out: Pt[] = [];
  for (let i = 0; i < n; i++) {
    // corner i: where the two walls that meet there cross after moving in
    const h = (i + n - 1) % n;
    const [n1, n2] = [edgeNormal(poly, h), edgeNormal(poly, i)];
    const k = 1 + dot(n1, n2);
    if (k < 0.05) return poly;
    out.push(tidy(sub(poly[i], [((n1[0] + n2[0]) / k) * by, ((n1[1] + n2[1]) / k) * by])));
  }
  const kept = out.every((p) => strictlyInside(poly, p, by * 0.5));
  return kept && !selfIntersects(out) ? out : poly;
}

export interface WallSpot {
  /** `inset` metres inside the room from the wall. */
  at: Pt;
  /** Direction of the wall, degrees. */
  angle: number;
  /** How far `p` was from the wall. */
  d: number;
}
/** The spot on the room's nearest wall for something `len` metres wide (kept clear of the corners when it fits). */
export function wallSpot(room: Pt[], p: Pt, into: number, len = 0): WallSpot {
  // same winding as the hub (geom::orient), so the angles agree
  const poly = signedArea(room) >= 0 ? room : room.slice().reverse();
  let best = { i: 0, d: Infinity, t: 0 };
  for (let i = 0; i < poly.length; i++) {
    const s = segDist(p, poly[i], poly[(i + 1) % poly.length]);
    if (s.d < best.d) best = { i, ...s };
  }
  const a = poly[best.i];
  const b = poly[(best.i + 1) % poly.length];
  const l = dist(a, b);
  const half = l > 0 ? len / 2 / l : 0;
  const t = half < 0.5 ? Math.max(half, Math.min(1 - half, best.t)) : 0.5;
  const n = edgeNormal(poly, best.i);
  const at = tidy([a[0] + (b[0] - a[0]) * t - n[0] * into, a[1] + (b[1] - a[1]) * t - n[1] * into]);
  return { at, angle: Math.round(((Math.atan2(b[1] - a[1], b[0] - a[0]) * 180) / Math.PI) * 10) / 10, d: best.d };
}

/** Is `poly` inside `room` (touching its walls is fine)? */
export function within(room: Pt[], poly: Pt[]): boolean {
  const on = (p: Pt) => contains(room, p) || room.some((q, i) => segDist(p, q, room[(i + 1) % room.length]).d < 0.02);
  for (let i = 0; i < poly.length; i++) {
    const [a, b] = [poly[i], poly[(i + 1) % poly.length]];
    if (!on(a) || !on(mid(a, b))) return false;
    // the walls of `room` that touch a corner of `poly` don't count as crossed
    for (let j = 0; j < room.length; j++) if (strictlyInside(poly, room[j], 0.02) || (crosses(a, b, room[j], room[(j + 1) % room.length]) && !near(a, b, room[j], room[(j + 1) % room.length]))) return false;
  }
  return true;
}
/** Does segment ab only graze cd (an end of ab lies on it)? */
const near = (a: Pt, b: Pt, c: Pt, d: Pt) => segDist(a, c, d).d < 0.02 || segDist(b, c, d).d < 0.02;

/** Why a heated floor / solar array outline can't be saved. `room` = the room it must stay in (null = anywhere). */
export function zoneProblem(poly: Pt[], room: Pt[] | null): PolygonProblem | null {
  if (poly.length < 3) return "corners";
  if (selfIntersects(poly)) return "crosses";
  if (area(poly) < 0.2) return "small_zone";
  return room && !within(room, poly) ? "outside" : null;
}

// ---------------------------------------------------------------- split / merge

/** Split a room along a straight line x = at (axis "x") or y = at (axis "y"). Null when the line doesn't cut it
 * into exactly two pieces (misses it, or cuts an L-shape into three). */
export function splitPolygon(poly: Pt[], axis: "x" | "y", at: number): [Pt[], Pt[]] | null {
  const k = axis === "x" ? 0 : 1;
  // Which side each corner is on (corners on the line don't count): the line cuts the room into two pieces
  // when the outline crosses it exactly twice. A line along an outer wall never crosses; one along an inner
  // wall of an L-shape does, there.
  const sides = poly.map((p) => p[k] - at).filter((v) => Math.abs(v) > EPS).map(Math.sign);
  let cuts = 0;
  for (let i = 0; i < sides.length; i++) if (sides[i] !== sides[(i + 1) % sides.length]) cuts++;
  if (cuts !== 2) return null;
  const side = (keep: (v: number) => boolean): Pt[] => {
    const out: Pt[] = [];
    for (let i = 0; i < poly.length; i++) {
      const p = poly[i];
      const q = poly[(i + 1) % poly.length];
      const pin = keep(p[k] - at);
      const qin = keep(q[k] - at);
      if (pin) out.push(p);
      if (pin !== qin) {
        const t = (at - p[k]) / (q[k] - p[k]);
        const x: Pt = [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t];
        x[k] = at;
        out.push(x);
      }
    }
    return clean(out);
  };
  const lo = side((v) => v <= EPS);
  const hi = side((v) => v >= -EPS);
  if (lo.length < 3 || hi.length < 3 || area(lo) < MIN_AREA || area(hi) < MIN_AREA) return null;
  return [lo, hi];
}

/** Split across the room's longer side, in the middle (on the grid when there is one). */
export function splitInHalf(poly: Pt[], grid = 0.1): [Pt[], Pt[]] | null {
  const [x0, y0, x1, y1] = bbox(poly);
  const axis = x1 - x0 >= y1 - y0 ? "x" : "y";
  const [lo, hi] = axis === "x" ? [x0, x1] : [y0, y1];
  const m = (lo + hi) / 2;
  const at = grid > 0 ? Math.round(m / grid) * grid : m;
  return splitPolygon(poly, axis, at > lo + EPS && at < hi - EPS ? at : m);
}

/** Collinear overlap of segments ab and cd: the part of ab (as t-range) that cd covers, or null. */
function overlapOn(a: Pt, b: Pt, c: Pt, d: Pt, tol = 0.02): [number, number] | null {
  const ab = sub(b, a);
  const l = len(ab);
  if (l < EPS) return null;
  const off = (p: Pt) => Math.abs(cross(ab, sub(p, a))) / l;
  if (off(c) > tol || off(d) > tol) return null;
  const tc = dot(sub(c, a), ab) / (l * l);
  const td = dot(sub(d, a), ab) / (l * l);
  const lo = Math.max(0, Math.min(tc, td));
  const hi = Math.min(1, Math.max(tc, td));
  return hi - lo > EPS / l ? [lo, hi] : null;
}

/** Length of wall `a` and `b` share (metres). */
export function sharedWall(a: Pt[], b: Pt[]): number {
  let s = 0;
  for (let i = 0; i < a.length; i++) {
    const p = a[i];
    const q = a[(i + 1) % a.length];
    for (let j = 0; j < b.length; j++) {
      const o = overlapOn(p, q, b[j], b[(j + 1) % b.length]);
      if (o) s += (o[1] - o[0]) * dist(p, q);
    }
  }
  return s;
}

/** Pieces of a's walls that b doesn't share. */
function unshared(a: Pt[], b: Pt[]): [Pt, Pt][] {
  const out: [Pt, Pt][] = [];
  for (let i = 0; i < a.length; i++) {
    const p = a[i];
    const q = a[(i + 1) % a.length];
    const cover: [number, number][] = [];
    for (let j = 0; j < b.length; j++) {
      const o = overlapOn(p, q, b[j], b[(j + 1) % b.length]);
      if (o) cover.push(o);
    }
    cover.sort((x, y) => x[0] - y[0]);
    let t = 0;
    const at = (s: number): Pt => tidy([p[0] + (q[0] - p[0]) * s, p[1] + (q[1] - p[1]) * s]);
    for (const [lo, hi] of cover) {
      if (lo > t + 1e-6) out.push([at(t), at(lo)]);
      t = Math.max(t, hi);
    }
    if (t < 1 - 1e-6) out.push([at(t), at(1)]);
  }
  return out.filter(([x, y]) => !same(x, y));
}

/** One outline for two rooms that share a wall (the shared part disappears). Null when they share no wall or
 * the result isn't one simple outline (they touch along two separate walls, say). */
export function mergePolygons(a: Pt[], b: Pt[]): Pt[] | null {
  if (sharedWall(a, b) < 0.05) return null;
  // same winding for both, so the outer walls chain head to tail
  const wa = signedArea(a) >= 0 ? a : a.slice().reverse();
  const wb = signedArea(b) >= 0 ? b : b.slice().reverse();
  const segs = [...unshared(wa, wb), ...unshared(wb, wa)];
  if (segs.length < 3) return null;
  const key = (p: Pt) => `${Math.round(p[0] * 100)},${Math.round(p[1] * 100)}`;
  const from = new Map<string, number[]>();
  segs.forEach((s, i) => from.set(key(s[0]), [...(from.get(key(s[0])) ?? []), i]));
  const used = new Set<number>();
  const out: Pt[] = [];
  let i = 0;
  for (;;) {
    used.add(i);
    out.push(segs[i][0]);
    const next = (from.get(key(segs[i][1])) ?? []).filter((j) => !used.has(j));
    if (next.length === 0) {
      if (key(segs[i][1]) !== key(segs[0][0])) return null;
      break;
    }
    if (next.length > 1) return null;
    i = next[0];
  }
  if (used.size !== segs.length) return null;
  const merged = clean(out);
  return merged.length >= 3 && !selfIntersects(merged) ? merged : null;
}

/** Rooms of `others` (index) sharing a wall with `poly`. */
export function neighbours(poly: Pt[], others: Pt[][]): number[] {
  return others.map((o, i) => (o !== poly && sharedWall(poly, o) >= 0.3 ? i : -1)).filter((i) => i >= 0);
}

/** The first name from number `n` on that isn't taken (ignoring case and outer spaces). */
export function freeName(taken: string[], n: number, make: (n: number) => string): string {
  const key = (s: string) => s.trim().toLowerCase();
  const used = new Set(taken.map(key));
  while (used.has(key(make(n)))) n++;
  return make(n);
}

/** Where a new w × d room goes: right of everything on the floor, top-aligned (at the origin on an empty floor). */
export function freeSpot(rooms: Pt[][], w: number, d: number): Pt[] {
  if (!rooms.some((r) => r.length)) return rect(0, 0, w, d);
  const [, y0, x1] = bbox(rooms.flat());
  return rect(x1, y0, w, d).map(tidy);
}

// ---------------------------------------------------------------- wall lengths

/** A rectangle on the drawing: x0, y0, x1, y1. */
export type Box = [number, number, number, number];
export interface WallLabel {
  /** Wall i, from corner i to i+1. */
  i: number;
  /** Middle of the text. */
  at: Pt;
  /** Degrees, along the wall and never upside down. */
  angle: number;
  text: string;
}
export interface WallLabelOpts {
  /** Metres per screen pixel. */
  mpp: number;
  /** Label every wall, outside the room when there is no space inside; else equal parallel walls are labelled once. */
  all: boolean;
  format: (metres: number) => string;
}
/** Distance of the text from its wall, its height and the width of one character, screen pixels. */
const LABEL_OFF = 13;
const LABEL_H = 10;
const LABEL_CHAR = 6;

const boxesMeet = (a: Box, b: Box) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];

/** Where the lengths of a room's walls go. A wall too short for its text, or with no free spot beside it, gets none.
 * `taken` holds what is already drawn (room names, other labels); the new labels are added to it. */
export function wallLabels(poly: Pt[], taken: Box[], o: WallLabelOpts): WallLabel[] {
  const out: (WallLabel & { len: number })[] = [];
  for (let i = 0; i < poly.length; i++) {
    const a = poly[i];
    const b = poly[(i + 1) % poly.length];
    const l = dist(a, b);
    const text = o.format(l);
    const w = text.length * LABEL_CHAR * o.mpp;
    if (l < w + 4 * o.mpp) continue;
    let angle = (Math.atan2(b[1] - a[1], b[0] - a[0]) * 180) / Math.PI;
    if (angle > 89.9) angle -= 180;
    else if (angle < -90.1) angle += 180;
    if (!o.all && out.some((x) => Math.abs(x.len - l) < 0.005 && Math.abs(x.angle - angle) < 0.5)) continue;
    const n = edgeNormal(poly, i);
    const m = mid(a, b);
    const c = Math.abs(b[0] - a[0]) / l;
    const s = Math.abs(b[1] - a[1]) / l;
    const h = LABEL_H * o.mpp;
    const half: Pt = [(w * c + h * s) / 2, (w * s + h * c) / 2];
    for (const side of o.all ? [-1, 1] : [-1]) {
      const at: Pt = [m[0] + n[0] * side * LABEL_OFF * o.mpp, m[1] + n[1] * side * LABEL_OFF * o.mpp];
      if (side < 0 && !contains(poly, at)) continue;
      const box: Box = [at[0] - half[0], at[1] - half[1], at[0] + half[0], at[1] + half[1]];
      if (taken.some((t) => boxesMeet(t, box))) continue;
      taken.push(box);
      out.push({ i, at, angle, text, len: l });
      break;
    }
  }
  return out.map(({ len: _, ...label }) => label);
}

// ---------------------------------------------------------------- view, saved plan

/** Two fingers moved from `from` to `to` (screen pixels, `box` = the canvas's left, top, width, height): the view
 * that keeps the spot between them under them, zoomed by how far they spread. */
export function pinchView(view: View, box: View, from: [Pt, Pt], to: [Pt, Pt]): View {
  const spread = Math.max(1, dist(from[0], from[1])) / Math.max(1, dist(to[0], to[1]));
  const w = Math.min(200, Math.max(2, view[2] * spread));
  const h = (view[3] * w) / view[2];
  const at = (p: [Pt, Pt]): Pt => {
    const m = mid(p[0], p[1]);
    return [(m[0] - box[0]) / box[2], (m[1] - box[1]) / box[3]];
  };
  const a = at(from);
  const b = at(to);
  return [view[0] + a[0] * view[2] - b[0] * w, view[1] + a[1] * view[3] - b[1] * h, w, h];
}

/** The plan with the areas the hub gave to rooms that had none (same object when there is nothing to take). */
export function adoptAreas(plan: HousePlan, hub: HousePlan): HousePlan {
  const ids = new Map(hub.floors.flatMap((f) => f.rooms).map((r) => [r.id, r.area_id]));
  if (!plan.floors.some((f) => f.rooms.some((r) => !r.area_id && ids.get(r.id)))) return plan;
  return { ...plan, floors: plan.floors.map((f) => ({ ...f, rooms: f.rooms.map((r) => (r.area_id ? r : { ...r, area_id: ids.get(r.id) ?? null })) })) };
}
