// Pure geometry + colour helpers for the house renderer (no signals, no DOM).
// Plan space: metres, x right, y down. Screen space: SVG user units (also metres, so stroke widths read naturally).
import type { DerivedHouse, DOpening, DFloor, HousePlan, Pt, Wall } from "../../api/house.ts";

export type ViewMode = "iso" | "plan";

/** Oblique "2.5D" projection: rotate the plan by θ, squash depth by k, lift by z·h. θ = 0, k = 1, h = 0 is a flat plan. */
export interface Proj {
  c: number;
  s: number;
  k: number;
  h: number;
}
export const ISO: Proj = { c: Math.cos((32 * Math.PI) / 180), s: Math.sin((32 * Math.PI) / 180), k: 0.56, h: 0.82 };
export const FLAT: Proj = { c: 1, s: 0, k: 1, h: 0 };

export function proj(p: Proj, x: number, y: number, z = 0): Pt {
  return [x * p.c - y * p.s, (x * p.s + y * p.c) * p.k - z * p.h];
}
/** Screen point → plan point on the plane at height z. */
export function unproj(p: Proj, X: number, Y: number, z = 0): Pt {
  const Yp = (Y + z * p.h) / p.k;
  return [X * p.c + Yp * p.s, -X * p.s + Yp * p.c];
}
/** SVG `matrix()` that maps plan coordinates onto the plane at height z. */
export function planMatrix(p: Proj, z = 0): string {
  return `matrix(${p.c} ${p.s * p.k} ${-p.s} ${p.c * p.k} 0 ${-z * p.h})`;
}
/** Depth (bigger = closer to the viewer, drawn later). */
export const depth = (p: Proj, x: number, y: number) => x * p.s + y * p.c;

export const pts = (list: Pt[]) => list.map((q) => `${q[0].toFixed(3)},${q[1].toFixed(3)}`).join(" ");

export function polyArea(p: Pt[]): number {
  let s = 0;
  for (let i = 0; i < p.length; i++) {
    const a = p[i];
    const b = p[(i + 1) % p.length];
    s += a[0] * b[1] - b[0] * a[1];
  }
  return s / 2;
}

export function inside(pt: Pt, p: Pt[]): boolean {
  let c = false;
  for (let i = 0, j = p.length - 1; i < p.length; j = i++) {
    const [xi, yi] = p[i];
    const [xj, yj] = p[j];
    if (yi > pt[1] !== yj > pt[1] && pt[0] < ((xj - xi) * (pt[1] - yi)) / (yj - yi) + xi) c = !c;
  }
  return c;
}

/** Projection of pt onto segment a-b: parameter in metres along the wall and the distance. */
export function along(pt: Pt, a: Pt, b: Pt): { t: number; d: number; len: number } {
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const len = Math.hypot(dx, dy) || 1e-9;
  const t = ((pt[0] - a[0]) * dx + (pt[1] - a[1]) * dy) / len;
  const qx = a[0] + (dx * t) / len;
  const qy = a[1] + (dy * t) / len;
  return { t, d: Math.hypot(pt[0] - qx, pt[1] - qy), len };
}

/** Unit normal of the wall through `at` (angle in plan degrees) that points towards `toward`. */
export function inwardNormal(angleDeg: number, at: Pt, toward: Pt | null): Pt {
  const r = (angleDeg * Math.PI) / 180;
  const n: Pt = [-Math.sin(r), Math.cos(r)];
  if (!toward) return n;
  return (toward[0] - at[0]) * n[0] + (toward[1] - at[1]) * n[1] >= 0 ? n : [-n[0], -n[1]];
}

// ---------- walls with openings ----------

export interface WallPiece {
  a: Pt;
  b: Pt;
  z0: number; // relative to floor
  z1: number;
  kind: "wall" | "glass";
  exterior: boolean;
  openingId?: string;
}

/** Cut each wall at its doors / windows: solid pieces, low sills + glass bands for windows, gaps for doors. */
export function wallPieces(walls: Wall[], doors: DOpening[], windows: DOpening[], plan: HousePlan, floorId: string, cut: number): WallPiece[] {
  const winById = new Map(plan.floors.find((f) => f.id === floorId)?.windows.map((w) => [w.id, w]) ?? []);
  const out: WallPiece[] = [];
  for (const w of walls) {
    const holes: { t0: number; t1: number; kind: "door" | "window"; sill: number; id: string }[] = [];
    const len = Math.hypot(w.b[0] - w.a[0], w.b[1] - w.a[1]);
    for (const o of [...doors, ...windows]) {
      if (o.floor_id !== floorId) continue;
      const r = along(o.at, w.a, w.b);
      if (r.d > 0.08 || r.t < -0.01 || r.t > len + 0.01) continue;
      const isWin = windows.includes(o);
      const sill = isWin ? Math.min(winById.get(o.id)?.sill_m ?? 0.9, cut * 0.6) : 0;
      holes.push({ t0: Math.max(0, r.t - o.width_m / 2), t1: Math.min(len, r.t + o.width_m / 2), kind: isWin ? "window" : "door", sill, id: o.id });
    }
    holes.sort((x, y) => x.t0 - y.t0);
    const at = (t: number): Pt => [w.a[0] + ((w.b[0] - w.a[0]) * t) / len, w.a[1] + ((w.b[1] - w.a[1]) * t) / len];
    let t = 0;
    for (const hole of holes) {
      if (hole.t0 > t + 0.01) out.push({ a: at(t), b: at(hole.t0), z0: 0, z1: cut, kind: "wall", exterior: w.exterior });
      if (hole.kind === "window") {
        out.push({ a: at(hole.t0), b: at(hole.t1), z0: 0, z1: hole.sill, kind: "wall", exterior: w.exterior });
        out.push({ a: at(hole.t0), b: at(hole.t1), z0: hole.sill, z1: cut, kind: "glass", exterior: w.exterior, openingId: hole.id });
      }
      t = Math.max(t, hole.t1);
    }
    if (len > t + 0.01) out.push({ a: at(t), b: at(len), z0: 0, z1: cut, kind: "wall", exterior: w.exterior });
  }
  return out;
}

export interface Face {
  points: string;
  shade: "top" | "lit" | "dim" | "glass";
  depth: number;
  openingId?: string;
  exterior: boolean;
}

/** Extrude wall pieces into prism faces (visible sides + top), sorted back-to-front. */
export function wallFaces(p: Proj, pieces: WallPiece[], elev: number, thick: number): Face[] {
  const faces: Face[] = [];
  for (const pc of pieces) {
    const dx = pc.b[0] - pc.a[0];
    const dy = pc.b[1] - pc.a[1];
    const l = Math.hypot(dx, dy) || 1e-9;
    const u: Pt = [dx / l, dy / l];
    const n: Pt = [-u[1], u[0]];
    const ht = pc.kind === "glass" ? thick * 0.25 : thick / 2;
    const ext = pc.kind === "glass" ? 0 : thick / 2; // overlap corners
    const a: Pt = [pc.a[0] - u[0] * ext, pc.a[1] - u[1] * ext];
    const b: Pt = [pc.b[0] + u[0] * ext, pc.b[1] + u[1] * ext];
    const foot: Pt[] = [
      [a[0] + n[0] * ht, a[1] + n[1] * ht],
      [b[0] + n[0] * ht, b[1] + n[1] * ht],
      [b[0] - n[0] * ht, b[1] - n[1] * ht],
      [a[0] - n[0] * ht, a[1] - n[1] * ht],
    ];
    const z0 = elev + pc.z0;
    const z1 = elev + pc.z1;
    const d = depth(p, (pc.a[0] + pc.b[0]) / 2, (pc.a[1] + pc.b[1]) / 2);
    const cx = (foot[0][0] + foot[2][0]) / 2;
    const cy = (foot[0][1] + foot[2][1]) / 2;
    if (p.h > 0) {
      for (let i = 0; i < 4; i++) {
        const e0 = foot[i];
        const e1 = foot[(i + 1) % 4];
        const mx = (e0[0] + e1[0]) / 2 - cx;
        const my = (e0[1] + e1[1]) / 2 - cy;
        const facing = mx * p.s + my * p.c; // outward normal · view direction
        if (facing <= 1e-6) continue;
        const q = [proj(p, e0[0], e0[1], z0), proj(p, e1[0], e1[1], z0), proj(p, e1[0], e1[1], z1), proj(p, e0[0], e0[1], z1)];
        const lit = Math.abs(mx * p.c - my * p.s) > Math.abs(facing) ? "dim" : "lit";
        faces.push({ points: pts(q), shade: pc.kind === "glass" ? "glass" : lit, depth: d, openingId: pc.openingId, exterior: pc.exterior });
      }
    }
    if (pc.kind !== "glass" || p.h === 0)
      faces.push({ points: pts(foot.map((q) => proj(p, q[0], q[1], z1))), shade: pc.kind === "glass" ? "glass" : "top", depth: d + 0.001, openingId: pc.openingId, exterior: pc.exterior });
  }
  faces.sort((x, y) => x.depth - y.depth);
  return faces;
}

/** Slab edge faces under the exterior walls (the floor plate thickness), back-to-front. */
export function slabFaces(p: Proj, floor: DFloor, elev: number, thick: number): string[] {
  if (p.h === 0) return [];
  const out: { d: number; s: string }[] = [];
  for (const w of floor.walls) {
    if (!w.exterior) continue;
    const facing = w.normal[0] * p.s + w.normal[1] * p.c;
    if (facing <= 0) continue;
    const off = 0.06;
    const a: Pt = [w.a[0] + w.normal[0] * off, w.a[1] + w.normal[1] * off];
    const b: Pt = [w.b[0] + w.normal[0] * off, w.b[1] + w.normal[1] * off];
    out.push({ d: depth(p, (a[0] + b[0]) / 2, (a[1] + b[1]) / 2), s: pts([proj(p, a[0], a[1], elev), proj(p, b[0], b[1], elev), proj(p, b[0], b[1], elev - thick), proj(p, a[0], a[1], elev - thick)]) });
  }
  return out.sort((x, y) => x.d - y.d).map((x) => x.s);
}

/** Bounding box of projected points: [minX, minY, w, h]. */
export function bounds(list: Pt[], pad: number): [number, number, number, number] {
  if (!list.length) return [0, 0, 10, 10];
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const [x, y] of list) {
    x0 = Math.min(x0, x);
    y0 = Math.min(y0, y);
    x1 = Math.max(x1, x);
    y1 = Math.max(y1, y);
  }
  return [x0 - pad, y0 - pad, x1 - x0 + 2 * pad, y1 - y0 + 2 * pad];
}

/** Elevations used for drawing (the derived ones, or stacked heights when missing). */
export function floorElevations(plan: HousePlan, derived: DerivedHouse | null): Map<string, number> {
  const m = new Map<string, number>();
  let z = 0;
  for (const f of [...plan.floors].sort((a, b) => a.level - b.level)) {
    m.set(f.id, derived?.floors.find((d) => d.id === f.id)?.elevation_m ?? z);
    z += f.height_m;
  }
  return m;
}

// ---------- colour ----------

type Lab = [number, number, number];
const lab = (L: number, C: number, hDeg: number): Lab => [L, C * Math.cos((hDeg * Math.PI) / 180), C * Math.sin((hDeg * Math.PI) / 180)];
// Stops at 16 °C (cool blue), 21 °C (neutral) and 25 °C (warm amber); interpolated in OKLab so the middle stays grey.
const STOPS: Record<"light" | "dark", [number, Lab][]> = {
  light: [
    [16, lab(0.76, 0.12, 245)],
    [18.5, lab(0.85, 0.08, 238)],
    [20.4, lab(0.925, 0.035, 225)],
    [21.4, lab(0.95, 0.02, 85)],
    [23, lab(0.9, 0.085, 75)],
    [25, lab(0.83, 0.14, 58)],
  ],
  dark: [
    [16, lab(0.42, 0.1, 250)],
    [18.5, lab(0.39, 0.07, 248)],
    [20.4, lab(0.36, 0.035, 245)],
    [21.4, lab(0.35, 0.015, 70)],
    [23, lab(0.42, 0.075, 62)],
    [25, lab(0.5, 0.12, 52)],
  ],
};

export function tempColor(t: number | null, theme: "light" | "dark"): string {
  if (t === null || !Number.isFinite(t)) return theme === "dark" ? "oklab(0.3 0 0)" : "oklab(0.93 0 0)";
  const s = STOPS[theme];
  const v = Math.max(s[0][0], Math.min(s[s.length - 1][0], t));
  let i = 0;
  while (i < s.length - 2 && v > s[i + 1][0]) i++;
  const [ta, ca] = s[i];
  const [tb, cb] = s[i + 1];
  const f = (v - ta) / (tb - ta);
  const m = ca.map((c, j) => c + (cb[j] - c) * f);
  return `oklab(${m[0].toFixed(3)} ${m[1].toFixed(4)} ${m[2].toFixed(4)})`;
}

/** North arrow angle on screen (degrees clockwise from screen-up) for a projection. */
export function northScreenDeg(p: Proj, northDeg: number): number {
  const b = (northDeg * Math.PI) / 180;
  const v: Pt = [-Math.sin(b), -Math.cos(b)]; // north in plan coordinates
  const o = proj(p, 0, 0);
  const q = proj(p, v[0], v[1]);
  return (Math.atan2(q[0] - o[0], -(q[1] - o[1])) * 180) / Math.PI;
}
