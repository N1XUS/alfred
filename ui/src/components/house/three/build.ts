// Procedural static geometry of the house from the plan + derived data: slabs, temperature floor tiles, walls cut at
// doors/windows (exterior walls bucketed by facing so the camera-facing side can be cut away), window frames + panes
// pushed outside the wall surface, stairs, balcony railings, garage door, gable roof, ground + contact shadow.
// Static parts are merged per floor/material to keep draw calls low. World: x = plan x, z = plan y (metres), y up.
import {
  BoxGeometry,
  BufferAttribute,
  BufferGeometry,
  CanvasTexture,
  CircleGeometry,
  Color,
  EdgesGeometry,
  ExtrudeGeometry,
  Group,
  LineSegments,
  Matrix4,
  Mesh,
  MeshStandardMaterial,
  PlaneGeometry,
  Shape,
  ShapeGeometry,
  SRGBColorSpace,
  Vector3,
  type Material,
} from "three";
import { mergeGeometries } from "three/examples/jsm/utils/BufferGeometryUtils.js";
import type { DOpening, Floor, HouseResponse, Pt, Wall } from "../../../api/house.ts";
import type { Mats } from "./materials.ts";

export const WALL_T = 0.16;
export const INT_T = 0.1;
export const SLAB_T = 0.25;
const DOOR_H = 2.1;
const WIN_OUT = 0.13; // window frame plane offset from the wall centre line, outwards

export interface Bucket {
  mesh: Mesh;
  normal: Vector3; // outward, world xz
}
export interface WindowObj {
  id: string;
  entityId: string | null;
  roomId: string | null;
  hinge: Group; // rotates the pane outwards when open
  pane: Mesh;
  center: Vector3; // world, floor-local y
  normal: Vector3;
  width: number;
}
export interface DoorObj {
  id: string;
  entityId: string | null;
  leaf: Group | null; // swinging leaf (exterior doors with an entity)
  garage: Mesh | null; // rolling garage door panel
  height: number;
}
export interface FloorObj {
  id: string;
  level: number;
  baseY: number; // elevation
  height: number;
  group: Group;
  buckets: Bucket[];
  tiles: Map<string, Mesh>; // room id → floor tile (pickable)
  windows: WindowObj[];
  doors: DoorObj[];
  labelAt: Map<string, Vector3>; // room id → label anchor (floor-local)
  slab: Mesh | null; // merged floor slab (label occlusion of the floor below)
}
export interface Built {
  root: Group;
  floors: FloorObj[];
  roof: Group | null;
  center: Vector3;
  cx: number;
  cz: number;
  size: number;
  ground: Group;
}

export const toWorld = (p: Pt, cx: number, cz: number) => new Vector3(p[0] - cx, 0, p[1] - cz);

/** Merge geometries (non-indexed, same attributes) or return null for none. */
function merge(list: BufferGeometry[]): BufferGeometry | null {
  if (!list.length) return null;
  const norm = list.map((g) => (g.index ? g.toNonIndexed() : g));
  for (const g of norm) for (const k of Object.keys(g.attributes)) if (k !== "position" && k !== "normal" && k !== "uv") g.deleteAttribute(k);
  const m = mergeGeometries(norm, false);
  for (const g of list) g.dispose();
  return m;
}

/** A box spanning a→b (world xz) from y0 to y1 with thickness t, optionally offset along the normal. */
function wallBox(a: Vector3, b: Vector3, y0: number, y1: number, t: number, extend = 0): BufferGeometry {
  const d = new Vector3().subVectors(b, a);
  const len = d.length();
  const g = new BoxGeometry(len + extend * 2, Math.max(0.01, y1 - y0), t);
  const m = new Matrix4().makeRotationY(-Math.atan2(d.z, d.x));
  m.setPosition((a.x + b.x) / 2, (y0 + y1) / 2, (a.z + b.z) / 2);
  g.applyMatrix4(m);
  return g;
}

function shapeOf(poly: Pt[], cx: number, cz: number): Shape {
  // Shape in (x, -z): rotating the XY plane by -90° about X maps (x, y) → (x, 0, -y)
  const s = new Shape();
  poly.forEach((p, i) => (i === 0 ? s.moveTo(p[0] - cx, -(p[1] - cz)) : s.lineTo(p[0] - cx, -(p[1] - cz))));
  s.closePath();
  return s;
}

/** Facing bucket (8 compass-ish directions) of an exterior wall. */
function facingKey(w: Wall): number {
  return Math.round(Math.atan2(w.normal[1], w.normal[0]) / (Math.PI / 4)) & 7;
}

interface Hole {
  t0: number;
  t1: number;
  y0: number; // bottom of the hole
  y1: number; // top of the hole
}

function holesOn(w: Wall, openings: { o: DOpening; bottom: number; top: number }[]): Hole[] {
  const ax = w.a[0];
  const ay = w.a[1];
  const dx = w.b[0] - ax;
  const dy = w.b[1] - ay;
  const len = Math.hypot(dx, dy) || 1e-9;
  const out: Hole[] = [];
  for (const { o, bottom, top } of openings) {
    const t = ((o.at[0] - ax) * dx + (o.at[1] - ay) * dy) / len;
    const qx = ax + (dx * t) / len;
    const qy = ay + (dy * t) / len;
    if (Math.hypot(o.at[0] - qx, o.at[1] - qy) > 0.1 || t < -0.05 || t > len + 0.05) continue;
    out.push({ t0: Math.max(0, t - o.width_m / 2), t1: Math.min(len, t + o.width_m / 2), y0: bottom, y1: top });
  }
  return out.sort((a, b) => a.t0 - b.t0);
}

/** Wall pieces (solid parts around the holes) as boxes. */
function wallGeoms(w: Wall, holes: Hole[], H: number, t: number, cx: number, cz: number): BufferGeometry[] {
  const a = toWorld(w.a, cx, cz);
  const b = toWorld(w.b, cx, cz);
  const len = a.distanceTo(b);
  const at = (s: number) => new Vector3().lerpVectors(a, b, len ? s / len : 0);
  const out: BufferGeometry[] = [];
  let s = 0;
  for (const h of holes) {
    if (h.t0 > s + 0.01) out.push(wallBox(at(s), at(h.t0), 0, H, t, s === 0 ? t / 2 : 0));
    if (h.y0 > 0.01) out.push(wallBox(at(h.t0), at(h.t1), 0, h.y0, t));
    if (h.y1 < H - 0.01) out.push(wallBox(at(h.t0), at(h.t1), h.y1, H, t));
    s = Math.max(s, h.t1);
  }
  if (len > s + 0.01) out.push(wallBox(at(s), at(len), 0, H, t, t / 2));
  return out;
}

function softShadowTexture(): CanvasTexture {
  const c = document.createElement("canvas");
  c.width = c.height = 128;
  const g = c.getContext("2d")!;
  const gr = g.createRadialGradient(64, 64, 10, 64, 64, 64);
  gr.addColorStop(0, "rgba(255,255,255,1)");
  gr.addColorStop(0.55, "rgba(255,255,255,0.55)");
  gr.addColorStop(1, "rgba(255,255,255,0)");
  g.fillStyle = gr;
  g.fillRect(0, 0, 128, 128);
  const t = new CanvasTexture(c);
  t.colorSpace = SRGBColorSpace;
  return t;
}

export function buildHouse(data: HouseResponse, mats: Mats, tileMat: (roomId: string) => Material): Built {
  const plan = data.plan!;
  const d = data.derived!;
  const all = d.floors.flatMap((f) => [f.bbox[0], f.bbox[2]]);
  const allY = d.floors.flatMap((f) => [f.bbox[1], f.bbox[3]]);
  const cx = (Math.min(...all) + Math.max(...all)) / 2;
  const cz = (Math.min(...allY) + Math.max(...allY)) / 2;
  const size = Math.max(Math.max(...all) - Math.min(...all), Math.max(...allY) - Math.min(...allY), 4);
  const root = new Group();
  const floors: FloorObj[] = [];
  const sorted = [...plan.floors].sort((a, b) => a.level - b.level);
  let z = 0;
  for (const pf of sorted) {
    const df = d.floors.find((f) => f.id === pf.id);
    if (!df) continue;
    const baseY = df.elevation_m ?? z;
    z = baseY + pf.height_m;
    floors.push(buildFloor(pf, df.walls, data, mats, tileMat, cx, cz, baseY));
  }
  for (const f of floors) root.add(f.group);
  const roof = buildRoof(data, mats, cx, cz, floors);
  if (roof) root.add(roof);
  // ground + contact shadow (no shadow maps)
  const ground = new Group();
  const disc = new Mesh(new CircleGeometry(size * 4, 48), mats.ground);
  disc.rotation.x = -Math.PI / 2;
  disc.position.y = -SLAB_T - 0.02;
  disc.renderOrder = -2;
  ground.add(disc);
  mats.shadow.map = softShadowTexture();
  const sh = new Mesh(new PlaneGeometry(size * 1.6, size * 1.6), mats.shadow);
  sh.rotation.x = -Math.PI / 2;
  sh.position.y = -SLAB_T - 0.01;
  sh.renderOrder = -1;
  ground.add(sh);
  root.add(ground);
  return { root, floors, roof, center: new Vector3(0, 0, 0), cx, cz, size, ground };
}

/** Axis-aligned rectangle [x0, y0, x1, y1] in plan metres. */
type Rect = [number, number, number, number];

function bboxRect(poly: Pt[]): Rect {
  const xs = poly.map((p) => p[0]);
  const ys = poly.map((p) => p[1]);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
}

/** `a` minus `b` as up to four rectangles (b clipped to a). */
function rectMinus(a: Rect, b: Rect): Rect[] {
  const [x0, y0, x1, y1] = [Math.max(a[0], b[0]), Math.max(a[1], b[1]), Math.min(a[2], b[2]), Math.min(a[3], b[3])];
  if (x1 - x0 < 1e-3 || y1 - y0 < 1e-3) return [a];
  const out: Rect[] = [];
  if (y0 > a[1] + 1e-3) out.push([a[0], a[1], a[2], y0]);
  if (y1 < a[3] - 1e-3) out.push([a[0], y1, a[2], a[3]]);
  if (x0 > a[0] + 1e-3) out.push([a[0], y0, x0, y1]);
  if (x1 < a[2] - 1e-3) out.push([x1, y0, a[2], y1]);
  return out;
}

function rectMinusAll(a: Rect, holes: Rect[]): Rect[] {
  return holes.reduce<Rect[]>((acc, h) => acc.flatMap((r) => rectMinus(r, h)), [a]);
}

/** Floor tile of a rectangular room with the stair wells cut out; null = draw the room shape as is. */
function tileGeom(poly: Pt[], wells: Rect[], cx: number, cz: number): BufferGeometry | null {
  if (!wells.length || poly.length !== 4) return null;
  const r = bboxRect(poly);
  const rect = poly.every((p) => (Math.abs(p[0] - r[0]) < 1e-6 || Math.abs(p[0] - r[2]) < 1e-6) && (Math.abs(p[1] - r[1]) < 1e-6 || Math.abs(p[1] - r[3]) < 1e-6));
  if (!rect) return null;
  const parts = rectMinusAll(r, wells);
  if (parts.length === 1 && parts[0] === r) return null;
  return merge(parts.map(([x0, y0, x1, y1]) => new ShapeGeometry(shapeOf([[x0, y0], [x1, y0], [x1, y1], [x0, y1]], cx, cz)))) ?? new BufferGeometry();
}

const STEP_RISE = 0.18;
const MIN_GOING = 0.22; // shallower than this reads as a ladder
const WAIST = 0.16; // slab thickness under the steps

/** One flight occupying plan rect `r`, rising along axis direction `dir` from height `h0`, `n` steps of `rise`. */
function flightGeom(r: Rect, dir: "+x" | "-x" | "+y" | "-y", n: number, rise: number, h0: number, cx: number, cz: number): BufferGeometry {
  const alongX = dir === "+x" || dir === "-x";
  const run = alongX ? r[2] - r[0] : r[3] - r[1];
  const width = alongX ? r[3] - r[1] : r[2] - r[0];
  const go = run / n;
  const prof = new Shape();
  prof.moveTo(0, 0);
  for (let i = 0; i < n; i++) {
    prof.lineTo(go * i, rise * (i + 1));
    prof.lineTo(go * (i + 1), rise * (i + 1));
  }
  const slope = rise / go;
  const drop = WAIST * Math.sqrt(1 + slope * slope);
  prof.lineTo(run, rise * n - drop);
  prof.lineTo(drop / slope, 0);
  prof.closePath();
  const g = new ExtrudeGeometry(prof, { depth: width, bevelEnabled: false });
  // profile u → +x, extrusion → +z (= plan +y); rotate u onto `dir`, then put the origin at the matching corner
  const theta = { "+x": 0, "-x": Math.PI, "+y": -Math.PI / 2, "-y": Math.PI / 2 }[dir];
  g.rotateY(theta);
  // after rotation: u → (cos θ, −sin θ) in (x, z); extrusion → (sin θ, cos θ)
  const ux = Math.round(Math.cos(theta)), uz = Math.round(-Math.sin(theta)), ex = Math.round(Math.sin(theta)), ez = Math.round(Math.cos(theta));
  const ox = ux > 0 || ex > 0 ? r[0] : r[2];
  const oz = uz > 0 || ez > 0 ? r[1] : r[3];
  g.translate(ox - cx, h0, oz - cz);
  return g;
}

/** Is plan point `p` inside a room of `f` (a hall / landing counts double)? */
function arrivalScore(f: Floor, p: Pt): number {
  let best = 0;
  for (const r of f.rooms) {
    if (r.polygon.length < 3 || !pointIn(r.polygon, p)) continue;
    best = Math.max(best, r.kind === "hall" || /landing|hall|corridor/i.test(r.name) ? 2 : r.kind === "balcony" || r.kind === "terrace" ? 0 : 1);
  }
  return best;
}

function pointIn(poly: Pt[], p: Pt): boolean {
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const [xi, yi] = poly[i];
    const [xj, yj] = poly[j];
    if (yi > p[1] !== yj > p[1] && p[0] < ((xj - xi) * (p[1] - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

/** Geometry of the stairs in footprint `poly`, climbing `total` metres to floor `upper`. */
function stairGeoms(poly: Pt[], total: number, upper: Floor, cx: number, cz: number): BufferGeometry[] {
  const r = bboxRect(poly);
  const [x0, y0, x1, y1] = r;
  const n = Math.max(8, Math.round(total / STEP_RISE));
  const rise = total / n;
  const lx = x1 - x0;
  const ly = y1 - y0;
  const longX = lx >= ly;
  const run = longX ? lx : ly;
  const width = longX ? ly : lx;
  const out = 0.35; // probe this far beyond the top step
  type Plan = { score: number; build: () => BufferGeometry[] };
  const plans: Plan[] = [];
  const axes: ("+x" | "-x" | "+y" | "-y")[] = longX ? ["+x", "-x"] : ["+y", "-y"];
  const straightFits = run / n >= MIN_GOING || width < 1.5;
  if (straightFits) {
    for (const d of axes) {
      const top: Pt = { "+x": [x1 + out, (y0 + y1) / 2], "-x": [x0 - out, (y0 + y1) / 2], "+y": [(x0 + x1) / 2, y1 + out], "-y": [(x0 + x1) / 2, y0 - out] }[d] as Pt;
      plans.push({ score: arrivalScore(upper, top), build: () => [flightGeom(r, d, n, rise, 0, cx, cz)] });
    }
  } else {
    // U-stair: flight 1 up one half, half landing across the far end, flight 2 back down the other half
    const n1 = Math.ceil(n / 2);
    const n2 = n - n1;
    const land = Math.min(width / 2, 1.1);
    for (const d of axes) {
      const back = (d[0] === "+" ? "-" : "+") + d[1];
      for (const side of [0, 1]) {
        // halves across the width; flight 1 in `side`, flight 2 in the other
        const half = (k: number): [number, number] => (longX ? (k === 0 ? [y0, (y0 + y1) / 2] : [(y0 + y1) / 2, y1]) : k === 0 ? [x0, (x0 + x1) / 2] : [(x0 + x1) / 2, x1]);
        const [a0, a1] = half(side);
        const [b0, b1] = half(1 - side);
        // run without the landing, at the start end of flight 1
        const [s0, s1] = d[0] === "+" ? (longX ? [x0, x1 - land] : [y0, y1 - land]) : longX ? [x0 + land, x1] : [y0 + land, y1];
        const [l0, l1] = d[0] === "+" ? (longX ? [x1 - land, x1] : [y1 - land, y1]) : longX ? [x0, x0 + land] : [y0, y0 + land];
        const rect = (u0: number, u1: number, v0: number, v1: number): Rect => (longX ? [u0, v0, u1, v1] : [v0, u0, v1, u1]);
        const f1 = rect(s0, s1, a0, a1);
        const f2 = rect(s0, s1, b0, b1);
        const landing = rect(l0, l1, Math.min(a0, b0), Math.max(a1, b1));
        // arrival: beyond the start end, on flight 2's side
        const startEnd = d[0] === "+" ? (longX ? x0 : y0) - out : (longX ? x1 : y1) + out;
        const mid = (b0 + b1) / 2;
        const top: Pt = longX ? [startEnd, mid] : [mid, startEnd];
        plans.push({
          score: arrivalScore(upper, top) + 0.1 * side,
          build: () => {
            const h1 = n1 * rise;
            const lg = new BoxGeometry(landing[2] - landing[0], WAIST, landing[3] - landing[1]);
            lg.translate((landing[0] + landing[2]) / 2 - cx, h1 - WAIST / 2, (landing[1] + landing[3]) / 2 - cz);
            return [flightGeom(f1, d, n1, rise, 0, cx, cz), lg, flightGeom(f2, back as typeof d, n2, rise, h1, cx, cz)];
          },
        });
      }
    }
  }
  plans.sort((a, b) => b.score - a.score);
  return plans[0].build();
}

function buildFloor(pf: Floor, walls: Wall[], data: HouseResponse, mats: Mats, tileMat: (roomId: string) => Material, cx: number, cz: number, baseY: number): FloorObj {
  const d = data.derived!;
  const group = new Group();
  group.position.y = baseY;
  group.userData.floorId = pf.id;
  const H = pf.height_m;
  const balcony = new Set(pf.rooms.filter((r) => r.kind === "balcony").map((r) => r.id));
  const garageRooms = new Set(pf.rooms.filter((r) => r.kind === "garage").map((r) => r.id));
  // stair wells: openings in this floor above the flights that arrive from the floor below
  const wells: Rect[] = data
    .plan!.floors.filter((f) => f.level < pf.level)
    .flatMap((f) => f.stairs.filter((st) => st.to_level === pf.level).map((st) => bboxRect(st.polygon)));
  // slab (merged) + tiles (one per room, pickable)
  const slabs: BufferGeometry[] = [];
  const tiles = new Map<string, Mesh>();
  const labelAt = new Map<string, Vector3>();
  for (const r of pf.rooms) {
    if (r.polygon.length < 3) continue;
    const shape = shapeOf(r.polygon, cx, cz);
    if (balcony.has(r.id)) {
      const ex = new ExtrudeGeometry(shape, { depth: 0.16, bevelEnabled: false });
      ex.rotateX(-Math.PI / 2);
      ex.translate(0, -0.16, 0);
      slabs.push(ex);
    }
    const tg = tileGeom(r.polygon, wells, cx, cz) ?? new ShapeGeometry(shape);
    tg.rotateX(-Math.PI / 2);
    tg.translate(0, 0.012, 0);
    const tile = new Mesh(tg, tileMat(r.id));
    tile.userData = { roomId: r.id, floorId: pf.id };
    tiles.set(r.id, tile);
    group.add(tile);
    const dr = d.rooms.find((x) => x.id === r.id);
    if (dr) labelAt.set(r.id, new Vector3(dr.label_at[0] - cx, 0.9, dr.label_at[1] - cz));
  }
  // one slab under the whole floor (bounding box of the indoor rooms): sketched plans keep wall-thickness gaps and
  // unassigned strips between rooms, which would otherwise show as holes in the floor
  const indoor = pf.rooms.filter((r) => !balcony.has(r.id) && r.polygon.length >= 3).flatMap((r) => r.polygon);
  if (indoor.length) {
    const bx = indoor.map((p) => p[0]);
    const by = indoor.map((p) => p[1]);
    const [ax0, ax1, ay0, ay1] = [Math.min(...bx), Math.max(...bx), Math.min(...by), Math.max(...by)];
    for (const [rx0, ry0, rx1, ry1] of rectMinusAll([ax0, ay0, ax1, ay1], wells)) {
      const ex = new ExtrudeGeometry(shapeOf([[rx0, ry0], [rx1, ry0], [rx1, ry1], [rx0, ry1]], cx, cz), { depth: SLAB_T, bevelEnabled: false });
      ex.rotateX(-Math.PI / 2);
      ex.translate(0, -SLAB_T, 0);
      slabs.push(ex);
    }
  }
  const slabGeo = merge(slabs);
  let slab: Mesh | null = null;
  if (slabGeo) {
    slab = new Mesh(slabGeo, mats.slab);
    group.add(slab);
    const se = new LineSegments(new EdgesGeometry(slabGeo, 30), mats.slabEdge);
    group.add(se);
  }

  // openings: doors (full height up to the lintel), windows (sill → sill + height)
  const doorsD = d.doors.filter((o) => o.floor_id === pf.id);
  const winsD = d.windows.filter((o) => o.floor_id === pf.id);
  const openings = [
    ...doorsD.map((o) => {
      const big = (pf.doors.find((x) => x.id === o.id)?.width_m ?? o.width_m) >= 2.2;
      return { o, bottom: 0, top: Math.min(H - 0.05, big ? Math.min(2.3, H - 0.2) : DOOR_H) };
    }),
    ...winsD.map((o) => {
      const w = pf.windows.find((x) => x.id === o.id);
      const sill = w?.sill_m ?? 0.9;
      return { o, bottom: sill, top: Math.min(H - 0.1, sill + (w?.height_m ?? 1.2)) };
    }),
  ];

  // walls: exterior bucketed by facing (8 directions), interior merged; balcony-only walls become railings
  const extByDir = new Map<number, { geos: BufferGeometry[]; n: Vector3 }>();
  const intGeos: BufferGeometry[] = [];
  const railGeos: BufferGeometry[] = [];
  for (const w of walls) {
    const onlyBalcony = w.rooms.every((id) => balcony.has(id));
    if (onlyBalcony) {
      if (w.exterior) {
        const a = toWorld(w.a, cx, cz);
        const b = toWorld(w.b, cx, cz);
        railGeos.push(wallBox(a, b, 0.95, 1.0, 0.06), wallBox(a, b, 0.05, 0.95, 0.02));
      }
      continue;
    }
    const holes = holesOn(w, openings);
    if (w.exterior) {
      const key = facingKey(w);
      let b = extByDir.get(key);
      if (!b) extByDir.set(key, (b = { geos: [], n: new Vector3(Math.cos((key * Math.PI) / 4), 0, Math.sin((key * Math.PI) / 4)) }));
      b.geos.push(...wallGeoms(w, holes, H, WALL_T, cx, cz));
    } else intGeos.push(...wallGeoms(w, holes, H, INT_T, cx, cz));
  }
  const buckets: Bucket[] = [];
  const bucketOf = new Map<number, Mesh>();
  for (const [key, { geos, n }] of extByDir) {
    const g = merge(geos);
    if (!g) continue;
    const mesh = new Mesh(g, mats.wallExt);
    mesh.add(new LineSegments(new EdgesGeometry(g, 25), mats.wallEdge));
    mesh.renderOrder = 2;
    group.add(mesh);
    buckets.push({ mesh, normal: n });
    bucketOf.set(key, mesh);
  }
  // openings in an exterior wall hang off that wall's bucket, so they vanish with it when the wall is cut away
  const holderOf = (wall: Wall | undefined): Group | Mesh => (wall?.exterior ? (bucketOf.get(facingKey(wall)) ?? group) : group);
  const ig = merge(intGeos);
  if (ig) {
    const mesh = new Mesh(ig, mats.wallInt);
    mesh.add(new LineSegments(new EdgesGeometry(ig, 25), mats.wallEdgeInt));
    mesh.renderOrder = 1;
    group.add(mesh);
  }
  const rg = merge(railGeos);
  if (rg) group.add(new Mesh(rg, mats.rail));

  // window frames (merged) + panes (one hinge each so an open window can swing out)
  const frames = new Map<Group | Mesh, BufferGeometry[]>();
  const windows: WindowObj[] = [];
  for (const o of winsD) {
    const w = pf.windows.find((x) => x.id === o.id);
    const wall = walls.find((x) => holesOn(x, [{ o, bottom: 0, top: 1 }]).length > 0);
    const n = wall ? new Vector3(wall.normal[0], 0, wall.normal[1]) : new Vector3(0, 0, 1);
    if (wall && !wall.exterior) {
      // interior window: outward = away from the first room
      const r0 = d.rooms.find((r) => r.id === wall.rooms[0]);
      if (r0 && (o.at[0] - r0.centroid[0]) * n.x + (o.at[1] - r0.centroid[1]) * n.z < 0) n.negate();
    }
    const sill = w?.sill_m ?? 0.9;
    const hgt = Math.min(w?.height_m ?? 1.2, H - 0.1 - sill);
    const width = o.width_m;
    const c = toWorld(o.at, cx, cz).addScaledVector(n, WIN_OUT);
    c.y = sill + hgt / 2;
    const rotY = -Math.atan2(o.wall ? o.wall.b[1] - o.wall.a[1] : 0, o.wall ? o.wall.b[0] - o.wall.a[0] : 1);
    const m = new Matrix4().makeRotationY(rotY).setPosition(c);
    const fw = 0.05;
    const parts = [
      new BoxGeometry(width + fw, fw, 0.06).translate(0, hgt / 2, 0),
      new BoxGeometry(width + fw, fw * 1.4, 0.1).translate(0, -hgt / 2, 0.02),
      new BoxGeometry(fw, hgt, 0.06).translate(-width / 2, 0, 0),
      new BoxGeometry(fw, hgt, 0.06).translate(width / 2, 0, 0),
    ];
    if (width > 0.9) parts.push(new BoxGeometry(fw * 0.7, hgt, 0.05).translate(0, 0, 0));
    const holder = holderOf(wall);
    if (!frames.has(holder)) frames.set(holder, []);
    for (const p of parts) frames.get(holder)!.push(p.applyMatrix4(m));
    // pane on a hinge at the left jamb; the pane faces outwards along the normal
    const hinge = new Group();
    hinge.position.copy(c).add(new Vector3(-width / 2, 0, 0).applyAxisAngle(new Vector3(0, 1, 0), rotY));
    hinge.rotation.y = rotY;
    const pane = new Mesh(new PlaneGeometry(width - fw, hgt - fw), mats.glass);
    pane.position.x = width / 2;
    pane.renderOrder = 3;
    hinge.add(pane);
    holder.add(hinge);
    windows.push({ id: o.id, entityId: w?.entity_id ?? null, roomId: o.room_id, hinge, pane, center: c, normal: n, width });
  }
  for (const [holder, list] of frames) {
    const fg = merge(list);
    if (fg) holder.add(new Mesh(fg, mats.frame));
  }

  // doors with an entity: an exterior leaf (swings) or a garage door (rolls up)
  const doors: DoorObj[] = [];
  for (const o of doorsD) {
    const pd = pf.doors.find((x) => x.id === o.id);
    const ent = pd?.entity_id ?? null;
    const isGarage = (ent?.startsWith("cover.") ?? false) || (o.rooms.some((id) => garageRooms.has(id)) && o.exterior && o.width_m >= 2.2);
    const wall = walls.find((x) => holesOn(x, [{ o, bottom: 0, top: 1 }]).length > 0);
    const n = wall ? new Vector3(wall.normal[0], 0, wall.normal[1]) : new Vector3(0, 0, 1);
    const rotY = -Math.atan2(o.wall ? o.wall.b[1] - o.wall.a[1] : 0, o.wall ? o.wall.b[0] - o.wall.a[0] : 1);
    const c = toWorld(o.at, cx, cz);
    const top = openings.find((x) => x.o === o)?.top ?? DOOR_H;
    if (isGarage) {
      const geo = mergeGeometries([new BoxGeometry(o.width_m, top, 0.06), ...[1, 2, 3, 4].map((i) => new BoxGeometry(o.width_m, 0.025, 0.08).translate(0, -top / 2 + (i * top) / 5, 0))].map((g) => g.toNonIndexed()));
      const panel = new Mesh(geo, mats.garageDoor);
      panel.position.copy(c).addScaledVector(n, WALL_T / 2);
      panel.position.y = top / 2;
      panel.rotation.y = rotY;
      panel.userData = { garageTop: top, entityId: ent, kind: "garage" };
      holderOf(wall).add(panel);
      doors.push({ id: o.id, entityId: ent, leaf: null, garage: panel, height: top });
    } else if (ent && o.exterior) {
      const leafG = new Group();
      leafG.position.copy(c).addScaledVector(n, WALL_T / 2).add(new Vector3(-o.width_m / 2, 0, 0).applyAxisAngle(new Vector3(0, 1, 0), rotY));
      leafG.rotation.y = rotY;
      const leaf = new Mesh(new BoxGeometry(o.width_m - 0.04, top - 0.02, 0.05).translate(o.width_m / 2, top / 2, 0), mats.frame);
      leafG.add(leaf);
      leafG.userData = { rotY };
      holderOf(wall).add(leafG);
      doors.push({ id: o.id, entityId: ent, leaf: leafG, garage: null, height: top });
    }
  }

  // stairs: real-looking flights. A straight flight when the footprint is long enough for a comfortable pitch,
  // else a U-stair (two flights side by side with a half landing at the far end). The flight rises toward the
  // room it arrives in on the floor above; stairs to a level that does not exist are not drawn.
  const steps: BufferGeometry[] = [];
  const plan = data.plan!;
  for (const st of pf.stairs) {
    if (st.to_level <= pf.level) continue;
    const upper = plan.floors.find((f) => f.level === st.to_level);
    if (!upper) continue;
    steps.push(...stairGeoms(st.polygon, H + SLAB_T, upper, cx, cz));
  }
  const sg = merge(steps);
  if (sg) {
    const sm = new Mesh(sg, mats.stairs);
    sm.add(new LineSegments(new EdgesGeometry(sg, 30), mats.wallEdgeInt)); // step nosings read in both presets
    group.add(sm);
  }

  return { id: pf.id, level: pf.level, baseY, height: H, group, buckets, tiles, windows, doors, labelAt, slab };
}

function buildRoof(data: HouseResponse, mats: Mats, cx: number, cz: number, floors: FloorObj[]): Group | null {
  const plan = data.plan!;
  const top = floors[floors.length - 1];
  const pf = plan.floors.find((f) => f.id === top?.id);
  if (!top || !pf) return null;
  const pts = pf.rooms.filter((r) => r.kind !== "balcony").flatMap((r) => r.polygon);
  if (!pts.length) return null;
  const o = 0.35; // overhang
  const x0 = Math.min(...pts.map((p) => p[0])) - cx - o;
  const x1 = Math.max(...pts.map((p) => p[0])) - cx + o;
  const z0 = Math.min(...pts.map((p) => p[1])) - cz - o;
  const z1 = Math.max(...pts.map((p) => p[1])) - cz + o;
  const eaves = top.baseY + top.height;
  const ridgeAlongZ = z1 - z0 >= x1 - x0;
  const span = ridgeAlongZ ? x1 - x0 : z1 - z0;
  const ridge = eaves + Math.min(2.4, span * 0.32);
  const g = new Group();
  const P = (x: number, y: number, z: number) => new Vector3(x, y, z);
  const quads: Vector3[][] = ridgeAlongZ
    ? [
        [P(x0, eaves, z0), P((x0 + x1) / 2, ridge, z0), P((x0 + x1) / 2, ridge, z1), P(x0, eaves, z1)],
        [P(x1, eaves, z0), P((x0 + x1) / 2, ridge, z0), P((x0 + x1) / 2, ridge, z1), P(x1, eaves, z1)],
      ]
    : [
        [P(x0, eaves, z0), P(x0, ridge, (z0 + z1) / 2), P(x1, ridge, (z0 + z1) / 2), P(x1, eaves, z0)],
        [P(x0, eaves, z1), P(x0, ridge, (z0 + z1) / 2), P(x1, ridge, (z0 + z1) / 2), P(x1, eaves, z1)],
      ];
  const tris: Vector3[][] = ridgeAlongZ
    ? [
        [P(x0 + o, eaves, z0 + o), P((x0 + x1) / 2, ridge - 0.05, z0 + o), P(x1 - o, eaves, z0 + o)],
        [P(x0 + o, eaves, z1 - o), P((x0 + x1) / 2, ridge - 0.05, z1 - o), P(x1 - o, eaves, z1 - o)],
      ]
    : [
        [P(x0 + o, eaves, z0 + o), P(x0 + o, ridge - 0.05, (z0 + z1) / 2), P(x0 + o, eaves, z1 - o)],
        [P(x1 - o, eaves, z0 + o), P(x1 - o, ridge - 0.05, (z0 + z1) / 2), P(x1 - o, eaves, z1 - o)],
      ];
  const pos: number[] = [];
  for (const q of quads) for (const i of [0, 1, 2, 0, 2, 3]) pos.push(q[i].x, q[i].y, q[i].z);
  for (const t of tris) for (const v of t) pos.push(v.x, v.y, v.z);
  const geo = new BufferGeometry();
  geo.setAttribute("position", new BufferAttribute(new Float32Array(pos), 3));
  geo.computeVertexNormals();
  const mesh = new Mesh(geo, mats.roof);
  mesh.renderOrder = 5;
  g.add(mesh);
  g.add(new LineSegments(new EdgesGeometry(geo, 1), mats.roofEdge));
  // rafter ribs
  const rib: number[] = [];
  const n = 10;
  for (let i = 1; i < n; i++) {
    const f = i / n;
    for (const q of quads) {
      const a = new Vector3().lerpVectors(q[0], q[3], f);
      const b = new Vector3().lerpVectors(q[1], q[2], f);
      rib.push(a.x, a.y, a.z, b.x, b.y, b.z);
    }
  }
  const rg = new BufferGeometry();
  rg.setAttribute("position", new BufferAttribute(new Float32Array(rib), 3));
  g.add(new LineSegments(rg, mats.roofRib));
  g.userData.baseY = 0;
  return g;
}

/** sRGB hex for OKLab — used to tint floor tiles with the same perceptual scale as the 2D view. */
export function oklabToColor(L: number, a: number, b: number): Color {
  const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = L - 0.0894841775 * a - 1.291485548 * b;
  const l = l_ ** 3;
  const m = m_ ** 3;
  const s = s_ ** 3;
  const r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
  const g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
  const bl = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;
  const c = new Color();
  c.setRGB(Math.max(0, Math.min(1, r)), Math.max(0, Math.min(1, g)), Math.max(0, Math.min(1, bl))); // linear
  return c;
}

export function disposeTree(obj: { traverse: (fn: (o: unknown) => void) => void }): void {
  obj.traverse((o) => {
    const m = o as Mesh;
    m.geometry?.dispose?.();
    const mat = m.material as Material | Material[] | undefined;
    if (mat && !Array.isArray(mat) && (mat as MeshStandardMaterial).userData?.own) mat.dispose();
  });
}
