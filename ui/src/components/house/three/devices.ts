// Dynamic layer of the 3D house: heat emitters (radiators, underfloor / mats, AC, wall heating panels), the heat source,
// plant equipment (hot-water tanks, pumps, solar arrays, batteries), placed devices (glyph by domain / device_class)
// and energy lines from the boiler (amber) and the meter (blue). Built once per plan; `applyDevices` re-tints / toggles
// from a plain live snapshot, `tickDevices` runs the ambient animation (≤ 15 fps) only while something animates.
import {
  AdditiveBlending,
  BoxGeometry,
  BufferAttribute,
  BufferGeometry,
  CanvasTexture,
  CatmullRomCurve3,
  ConeGeometry,
  CylinderGeometry,
  EdgesGeometry,
  Group,
  LineSegments,
  Matrix4,
  Mesh,
  MeshBasicMaterial,
  OctahedronGeometry,
  PlaneGeometry,
  Points,
  PointsMaterial,
  RepeatWrapping,
  RingGeometry,
  Shape,
  ShapeGeometry,
  SphereGeometry,
  SRGBColorSpace,
  TubeGeometry,
  Vector3,
  type Material,
} from "three";
import { mergeGeometries } from "three/examples/jsm/utils/BufferGeometryUtils.js";
import type { DEquipment, EquipmentKind, HouseResponse, Pt, Wall } from "../../../api/house.ts";
import type { Mats } from "./materials.ts";
import { SLAB_T, WALL_T, INT_T, toWorld, type FloorObj } from "./build.ts";

export type Glyph =
  | "light"
  | "motion"
  | "contact"
  | "danger"
  | "sensor"
  | "temperature"
  | "temp_humidity"
  | "camera"
  | "media"
  | "router"
  | "plug"
  | "lock"
  | "cover"
  | "curtain"
  | "climate"
  | "thermostat"
  | "vacuum"
  | "meter"
  | "generic";

/** What the scene needs to know about an entity, resolved from its state by the component (no stores in here). */
export interface DevLive {
  glyph: Glyph;
  on: boolean;
  power?: number; // W, for energy lines
  /** Draw the device body (level of detail: active / alerting, focused room, zoomed in). Default true. */
  shown?: boolean;
  /** 0..1: curtain / blind position (1 = open). */
  level?: number | null;
  /** Thermostat dial: current / target temperature (°C). */
  current?: number | null;
  target?: number | null;
}
/** Live plant equipment: running / producing, power (W; battery + charge / − discharge), level 0..1 (battery charge). */
export interface EquipLive {
  on: boolean;
  power?: number;
  level?: number | null;
  /** Tank temperature (hot-water cylinder / buffer top), °C. */
  temp?: number | null;
}
export interface LiveSnap {
  tiles: Map<string, string>; // room id → css colour
  emitters: Map<string, "heat" | "cool" | null>; // emitter id → running
  windows: Map<string, boolean>; // window id → open
  draught: Set<string>; // window ids open while the room heats
  doors: Map<string, number>; // door id → 0..1 (open fraction / garage position)
  devices: Map<string, DevLive>; // entity id → live
  equipment?: Map<string, EquipLive>; // equipment id → live
  sourceOn: boolean;
  sourceKw: number; // boiler power
  meterKw: number; // grid power (0 = no meter)
  /** Zoomed in: show everything, including the meter's power lines. */
  detail?: boolean;
}

export interface DeviceObj {
  entityId: string;
  floorId: string;
  group: Group; // floor-local
  body: Mesh;
  fx: Group; // effect children (halo, rings, cone …)
  glyph: Glyph | null;
  /** Nearest wall (within 0.4 m): rotation that turns local +z into the room, offset onto the wall face, opening width. */
  wall: { rot: number; off: Vector3; width: number } | null;
  /** Vacuum cleaning: body circles the dock. */
  roaming: boolean;
}
export interface EquipObj {
  id: string;
  floorId: string;
  kind: EquipmentKind;
  group: Group; // floor-local; local x along the wall, +z into the room (solar: array frame)
  body: Mesh;
  fx: Mesh | null; // tank band glow, pump impeller, battery level bar
  height: number; // body top (floor-local, for the badge)
  spin: boolean;
}
export interface EmitterObj {
  id: string;
  floorId: string;
  kind: string;
  mesh: Mesh;
  fx: Mesh | Points | null;
  at: Vector3; // floor-local
}
export interface Dyn {
  root: Group; // children are added to floor groups; root only keeps energy lines (world space)
  devices: Map<string, DeviceObj>;
  emitters: EmitterObj[];
  equipment: EquipObj[];
  source: Mesh | null;
  sourceAt: Vector3 | null; // world
  sourceFloor: string | null;
  lines: { mesh: Mesh; kind: "heat" | "power"; target: string; mat: MeshBasicMaterial }[];
  stripe: CanvasTexture;
  own: Material[];
  ownGeo: BufferGeometry[]; // per-plan geometries that are not emitter meshes (solar arrays)
  animated: boolean; // anything to animate right now
}

const H_DEFAULT = 1.2;

function stripeTexture(): CanvasTexture {
  const c = document.createElement("canvas");
  c.width = 64;
  c.height = 4;
  const g = c.getContext("2d")!;
  const gr = g.createLinearGradient(0, 0, 64, 0);
  gr.addColorStop(0, "rgba(255,255,255,0.25)");
  gr.addColorStop(0.5, "rgba(255,255,255,1)");
  gr.addColorStop(1, "rgba(255,255,255,0.25)");
  g.fillStyle = gr;
  g.fillRect(0, 0, 64, 4);
  const t = new CanvasTexture(c);
  t.wrapS = t.wrapT = RepeatWrapping;
  t.colorSpace = SRGBColorSpace;
  return t;
}

const SHARED = {
  dot: new SphereGeometry(0.09, 16, 12),
  bulb: new SphereGeometry(0.12, 16, 12),
  halo: new RingGeometry(0.05, 1.1, 40).rotateX(-Math.PI / 2),
  pulse: new RingGeometry(0.22, 0.3, 32).rotateX(-Math.PI / 2),
  box: new BoxGeometry(0.22, 0.14, 0.22),
  screen: new BoxGeometry(0.9, 0.52, 0.04),
  cam: new BoxGeometry(0.16, 0.12, 0.22),
  cone: new ConeGeometry(1.1, 2.4, 24, 1, true).rotateX(Math.PI / 2).translate(0, 0, 1.2),
  ring: new RingGeometry(0.35, 0.4, 40),
  router: new BoxGeometry(0.28, 0.06, 0.18),
  lock: new CylinderGeometry(0.06, 0.06, 0.16, 12).rotateX(Math.PI / 2),
  generic: new OctahedronGeometry(0.11),
  boiler: new BoxGeometry(0.6, 0.9, 0.4),
  // wall glyphs face local +z (out of the wall)
  motion: new SphereGeometry(0.075, 16, 8, 0, Math.PI * 2, 0, Math.PI / 2).rotateX(Math.PI), // PIR dome, lens down
  dial: new CylinderGeometry(0.075, 0.075, 0.03, 28).rotateX(Math.PI / 2).translate(0, 0, 0.015),
  dialRing: new RingGeometry(0.082, 0.1, 40).translate(0, 0, 0.012),
  tick: new BoxGeometry(0.018, 0.04, 0.012).translate(0, 0.09, 0.03),
  puck: new CylinderGeometry(0.048, 0.048, 0.025, 20).rotateX(Math.PI / 2).translate(0, 0, 0.0125),
  puckSq: new BoxGeometry(0.11, 0.11, 0.025).translate(0, 0, 0.0125),
  stem: mergeGeometries([
    new CylinderGeometry(0.007, 0.007, 0.055, 8).translate(0, 0.008, 0),
    new SphereGeometry(0.014, 10, 8).translate(0, -0.026, 0),
  ]).translate(0, 0, 0.03),
  drop: mergeGeometries([new SphereGeometry(0.016, 12, 8), new ConeGeometry(0.0145, 0.026, 12).translate(0, 0.019, 0)]).translate(0, -0.004, 0.032),
  rail: new BoxGeometry(1, 0.03, 0.04).translate(0, 0, 0.08),
  curtainL: new PlaneGeometry(1, 1).translate(0.5, -0.5, 0.09), // anchored at its outer top corner
  curtainR: new PlaneGeometry(1, 1).translate(-0.5, -0.5, 0.09),
  blind: new PlaneGeometry(1, 1).translate(0, -0.5, 0.09), // anchored at the top edge
  vacuum: new CylinderGeometry(0.17, 0.17, 0.075, 32).translate(0, 0.0375, 0),
  vacuumTop: new CylinderGeometry(0.045, 0.045, 0.03, 16).translate(0.07, 0.09, 0),
  // equipment (unit sizes, scaled per object)
  unitCyl: new CylinderGeometry(0.5, 0.5, 1, 28).translate(0, 0.5, 0),
  band: new CylinderGeometry(0.53, 0.53, 0.08, 28, 1, true),
  unitBox: new BoxGeometry(1, 1, 1).translate(0, 0.5, 0),
  pump: mergeGeometries([
    new CylinderGeometry(0.06, 0.06, 0.16, 16).rotateZ(Math.PI / 2).translate(-0.08, 0, 0), // motor
    new CylinderGeometry(0.07, 0.07, 0.07, 16), // volute
    new CylinderGeometry(0.022, 0.022, 0.5, 8), // the pipe it sits on
  ]),
  impeller: mergeGeometries([new BoxGeometry(0.006, 0.1, 0.018), new BoxGeometry(0.006, 0.018, 0.1)]).translate(-0.165, 0, 0),
};

export function disposeShared(): void {
  // geometries are module singletons shared across mounts; nothing to do (kept for symmetry)
}

/** Nearest wall piece to a plan point: distance, foot point, unit direction and the unit normal pointing to `probe`. */
function nearestWall(walls: Wall[], p: Pt, probe: Pt | null): { w: Wall; d: number; q: Pt; dir: Pt; inward: Pt } | null {
  let best: { w: Wall; d: number; q: Pt; dir: Pt } | null = null;
  for (const w of walls) {
    const dx = w.b[0] - w.a[0];
    const dy = w.b[1] - w.a[1];
    const l2 = dx * dx + dy * dy;
    if (l2 < 1e-6) continue;
    const t = Math.max(0, Math.min(1, ((p[0] - w.a[0]) * dx + (p[1] - w.a[1]) * dy) / l2));
    const q: Pt = [w.a[0] + dx * t, w.a[1] + dy * t];
    const d = Math.hypot(p[0] - q[0], p[1] - q[1]);
    if (!best || d < best.d) best = { w, d, q, dir: [dx / Math.sqrt(l2), dy / Math.sqrt(l2)] };
  }
  if (!best) return null;
  const n: Pt = [-best.dir[1], best.dir[0]];
  const ref = best.d > 0.02 ? p : (probe ?? p);
  const side = (ref[0] - best.q[0]) * n[0] + (ref[1] - best.q[1]) * n[1];
  return { ...best, inward: side >= 0 ? n : [-n[0], -n[1]] };
}

/** Rotation about y that turns local +z into plan direction n (world x = plan x, world z = plan y). */
const faceRot = (n: Pt) => Math.atan2(n[0], n[1]);

/** Point-in-polygon (plan). */
function inside(poly: Pt[], p: Pt): boolean {
  let c = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const [xi, yi] = poly[i];
    const [xj, yj] = poly[j];
    if (yi > p[1] !== yj > p[1] && p[0] < ((xj - xi) * (p[1] - yi)) / (yj - yi) + xi) c = !c;
  }
  return c;
}

/** Roof surface of the gable roof build.ts draws (same footprint, overhang and pitch): height (floor-local of the top
 * floor) and unit normal at a world xz point. */
function roofAt(data: HouseResponse, floors: FloorObj[], cx: number, cz: number, x: number, z: number): { y: number; n: Vector3; ridge: Vector3 } | null {
  const top = floors[floors.length - 1];
  const pf = data.plan!.floors.find((f) => f.id === top?.id);
  if (!top || !pf) return null;
  const pts = pf.rooms.filter((r) => r.kind !== "balcony").flatMap((r) => r.polygon);
  if (!pts.length) return null;
  const o = 0.35;
  const x0 = Math.min(...pts.map((p) => p[0])) - cx - o;
  const x1 = Math.max(...pts.map((p) => p[0])) - cx + o;
  const z0 = Math.min(...pts.map((p) => p[1])) - cz - o;
  const z1 = Math.max(...pts.map((p) => p[1])) - cz + o;
  const alongZ = z1 - z0 >= x1 - x0;
  const half = (alongZ ? x1 - x0 : z1 - z0) / 2;
  const rise = Math.min(2.4, half * 2 * 0.32);
  const mid = alongZ ? (x0 + x1) / 2 : (z0 + z1) / 2;
  const u = alongZ ? x : z;
  const sgn = u >= mid ? 1 : -1;
  const y = top.height + rise * Math.max(0, 1 - Math.abs(u - mid) / half);
  const k = (sgn * rise) / half;
  const n = (alongZ ? new Vector3(k, 1, 0) : new Vector3(0, 1, k)).normalize();
  return { y, n, ridge: alongZ ? new Vector3(0, 0, 1) : new Vector3(1, 0, 0) };
}

/** A solar array: panels (~1.0 × 1.7 m, portrait) laid in rows inside the footprint, merged; tilted per row on a
 * terrace, flat on the roof plane. Returns the group (floor-local) or null. */
function buildSolar(
  q: DEquipment,
  data: HouseResponse,
  floors: FloorObj[],
  f: FloorObj,
  mats: Mats,
  cx: number,
  cz: number,
  ownGeo: BufferGeometry[],
): { group: Group; mesh: Mesh } | null {
  const poly = q.polygon;
  if (!poly || poly.length < 3) return null;
  const c = toWorld(q.at, cx, cz);
  const roof = q.on_roof && f === floors[floors.length - 1] ? roofAt(data, floors, cx, cz, c.x, c.z) : null;
  const a = (q.angle_deg * Math.PI) / 180;
  // local frame: x along the array (or the ridge), y up (roof normal), z across
  const xAxis = roof ? roof.ridge.clone() : new Vector3(Math.cos(a), 0, Math.sin(a));
  const yAxis = roof ? roof.n.clone() : new Vector3(0, 1, 0);
  const zAxis = new Vector3().crossVectors(xAxis, yAxis).normalize();
  const zFlat = zAxis.clone().setY(0).normalize();
  const slope = roof ? Math.hypot(zAxis.x, zAxis.z) : 1; // across distance on the roof plane per plan metre
  const toLocal = (p: Pt) => {
    const dx = p[0] - q.at[0];
    const dz = p[1] - q.at[1];
    return [dx * xAxis.x + dz * xAxis.z, (dx * zFlat.x + dz * zFlat.z) / slope] as const;
  };
  const toPlan = (u: number, v: number): Pt => [q.at[0] + xAxis.x * u + zFlat.x * v * slope, q.at[1] + xAxis.z * u + zFlat.z * v * slope];
  const loc = poly.map(toLocal);
  const u0 = Math.min(...loc.map((l) => l[0]));
  const u1 = Math.max(...loc.map((l) => l[0]));
  const v0 = Math.min(...loc.map((l) => l[1]));
  const v1 = Math.max(...loc.map((l) => l[1]));
  const tilt = roof ? 0 : ((q.tilt_deg ?? 15) * Math.PI) / 180;
  const pw = 1.0;
  const ph = 1.7;
  const gap = 0.04;
  const rowStep = roof ? ph + gap : ph * Math.cos(tilt) + 0.5; // terrace rows keep a walkway / shadow gap
  const cols = Math.max(1, Math.floor((u1 - u0 + gap) / (pw + gap)));
  const rows = Math.max(1, Math.floor((v1 - v0 - ph * Math.cos(tilt) + rowStep) / rowStep));
  const parts: BufferGeometry[] = [];
  const su = u0 + (u1 - u0 - (cols * (pw + gap) - gap)) / 2 + pw / 2;
  const sv = v0 + (v1 - v0 - ((rows - 1) * rowStep + ph * Math.cos(tilt))) / 2 + (ph * Math.cos(tilt)) / 2;
  for (let r = 0; r < rows; r++)
    for (let k = 0; k < cols; k++) {
      const u = su + k * (pw + gap);
      const v = sv + r * rowStep;
      if (!inside(poly, toPlan(u, v))) continue;
      const g = new BoxGeometry(pw, 0.035, ph).rotateX(-tilt).translate(u, roof ? 0 : 0.3 + (ph / 2) * Math.sin(tilt), v);
      parts.push(g.toNonIndexed());
      g.dispose();
    }
  if (!parts.length) parts.push(new BoxGeometry(Math.max(0.4, u1 - u0), 0.035, Math.max(0.4, v1 - v0)).toNonIndexed());
  const geo = mergeGeometries(parts);
  for (const p of parts) p.dispose();
  const edges = new EdgesGeometry(geo, 30);
  ownGeo.push(geo, edges);
  const mesh = new Mesh(geo, mats.solar);
  mesh.add(new LineSegments(edges, mats.solarEdge));
  const group = new Group();
  group.quaternion.setFromRotationMatrix(new Matrix4().makeBasis(xAxis, yAxis, zAxis));
  group.position.set(c.x, roof ? roof.y + 0.08 : 0, c.z);
  group.add(mesh);
  return { group, mesh };
}

export function buildDevices(data: HouseResponse, mats: Mats, floors: FloorObj[], cx: number, cz: number): Dyn {
  const plan = data.plan!;
  const d = data.derived!;
  const root = new Group();
  const own: Material[] = [];
  const devices = new Map<string, DeviceObj>();
  const emitters: EmitterObj[] = [];
  const fl = new Map(floors.map((f) => [f.id, f]));
  const walls = new Map(d.floors.map((f) => [f.id, f.walls]));
  const ownGeo: BufferGeometry[] = [];

  // emitters
  for (const pf of plan.floors) {
    const f = fl.get(pf.id);
    if (!f) continue;
    for (const e of pf.emitters) {
      const de = d.emitters.find((x) => x.id === e.id);
      if (e.kind === "radiator" && e.at) {
        const len = Math.max(0.4, e.length_m ?? 0.8);
        const mesh = new Mesh(new BoxGeometry(len, 0.55, 0.09), mats.radiatorOff);
        const p = toWorld(e.at, cx, cz);
        mesh.position.set(p.x, 0.15 + 0.275, p.z);
        mesh.rotation.y = -((de?.angle_deg ?? 0) * Math.PI) / 180;
        mesh.userData = { emitterId: e.id, entityId: e.entity_id, floorId: pf.id };
        f.group.add(mesh);
        emitters.push({ id: e.id, floorId: pf.id, kind: e.kind, mesh, fx: null, at: mesh.position.clone() });
      } else if (e.kind === "ac" && e.at) {
        const mesh = new Mesh(new BoxGeometry(0.9, 0.28, 0.2), mats.acOff);
        const p = toWorld(e.at, cx, cz);
        mesh.position.set(p.x, Math.min(f.height - 0.35, 2.3), p.z);
        mesh.rotation.y = -((de?.angle_deg ?? 0) * Math.PI) / 180;
        mesh.userData = { emitterId: e.id, entityId: e.entity_id, floorId: pf.id };
        f.group.add(mesh);
        // flow particles falling out of the unit
        const n = 40;
        const pos = new Float32Array(n * 3);
        for (let i = 0; i < n; i++) {
          pos[i * 3] = (Math.random() - 0.5) * 0.8;
          pos[i * 3 + 1] = -Math.random() * 1.6;
          pos[i * 3 + 2] = 0.1 + Math.random() * 0.8;
        }
        const g = new BufferGeometry();
        g.setAttribute("position", new BufferAttribute(pos, 3));
        const pm = new PointsMaterial({ size: 0.06, transparent: true, depthWrite: false, blending: AdditiveBlending, color: 0x5fd7ff, opacity: 0.85 });
        own.push(pm);
        const pts = new Points(g, pm);
        pts.visible = false;
        mesh.add(pts);
        emitters.push({ id: e.id, floorId: pf.id, kind: e.kind, mesh, fx: pts, at: mesh.position.clone() });
      } else if (e.kind === "wall_heating" && de?.at) {
        // thin panel on the wall face (the wall is built centred on the room outline)
        const len = Math.max(0.3, de.length_m ?? e.length_m ?? 2);
        const h = Math.max(0.2, de.height_m ?? 1.6);
        const bottom = de.bottom_m ?? 0.3;
        const dr = d.rooms.find((r) => r.id === de.room_id);
        const nw = nearestWall(walls.get(pf.id) ?? [], de.at, dr?.centroid ?? null);
        const half = nw ? (nw.w.exterior ? WALL_T : INT_T) / 2 : 0.05;
        const inward: Pt = nw?.inward ?? [0, 1];
        const foot = nw && nw.d < 0.3 ? nw.q : de.at;
        const mesh = new Mesh(new BoxGeometry(len, h, 0.025), mats.wallHeatOff);
        const p = toWorld([foot[0] + inward[0] * (half + 0.015), foot[1] + inward[1] * (half + 0.015)], cx, cz);
        mesh.position.set(p.x, bottom + h / 2, p.z);
        mesh.rotation.y = faceRot(inward);
        mesh.renderOrder = 3;
        mesh.userData = { emitterId: e.id, entityId: e.entity_id, floorId: pf.id };
        f.group.add(mesh);
        emitters.push({ id: e.id, floorId: pf.id, kind: e.kind, mesh, fx: null, at: mesh.position.clone().setY(bottom + h) });
      } else if ((e.kind === "underfloor" || e.kind === "mat") && e.polygon && e.polygon.length >= 3) {
        const s = new Shape();
        e.polygon.forEach((q: Pt, i) => (i ? s.lineTo(q[0] - cx, -(q[1] - cz)) : s.moveTo(q[0] - cx, -(q[1] - cz))));
        const g = new ShapeGeometry(s);
        g.rotateX(-Math.PI / 2);
        g.translate(0, 0.03, 0);
        const mesh = new Mesh(g, mats.heatFloor);
        mesh.visible = false;
        mesh.renderOrder = 4;
        mesh.userData = { emitterId: e.id, entityId: e.entity_id, floorId: pf.id };
        f.group.add(mesh);
        const xs = e.polygon.map((q) => q[0]);
        const ys = e.polygon.map((q) => q[1]);
        const at = toWorld([(Math.min(...xs) + Math.max(...xs)) / 2, (Math.min(...ys) + Math.max(...ys)) / 2], cx, cz);
        emitters.push({ id: e.id, floorId: pf.id, kind: e.kind, mesh, fx: null, at });
      }
    }
  }

  // heat source
  let source: Mesh | null = null;
  let sourceAt: Vector3 | null = null;
  const hs = plan.heat_source;
  const hf = hs ? fl.get(hs.floor_id) : undefined;
  if (hs && hf) {
    source = new Mesh(SHARED.boiler, mats.boiler);
    const p = toWorld(hs.at, cx, cz);
    source.position.set(p.x, 1.15, p.z);
    source.rotation.y = -((hs.angle_deg ?? 0) * Math.PI) / 180;
    source.userData = { entityId: hs.entity_id, kind: "source", floorId: hs.floor_id };
    hf.group.add(source);
    sourceAt = new Vector3(p.x, hf.baseY + 0.9, p.z);
  }

  // plant equipment: tank / pump / battery stand against their wall (local +z into the room), solar arrays
  const equipment: EquipObj[] = [];
  for (const q of d.equipment ?? []) {
    const f = fl.get(q.floor_id);
    if (!f) continue;
    const tag = { equipId: q.id, floorId: q.floor_id, kind: "equipment" };
    if (q.kind === "solar_panels") {
      const s = buildSolar(q, data, floors, f, mats, cx, cz, ownGeo);
      if (!s) continue;
      s.mesh.userData = tag;
      f.group.add(s.group);
      equipment.push({ id: q.id, floorId: q.floor_id, kind: q.kind, group: s.group, body: s.mesh, fx: null, height: s.group.position.y + 0.4, spin: false });
      continue;
    }
    const g = new Group();
    const w = toWorld(q.at, cx, cz);
    g.position.set(w.x, 0, w.z);
    const a = (q.angle_deg * Math.PI) / 180;
    const nw = nearestWall(walls.get(q.floor_id) ?? [], q.at, d.rooms.find((r) => r.id === q.room_id)?.centroid ?? null);
    g.rotation.y = nw && nw.d < 0.9 ? faceRot(nw.inward) : -a;
    let body: Mesh;
    let fx: Mesh | null = null;
    let height = q.height_m;
    if (q.kind === "hot_water_tank") {
      body = new Mesh(SHARED.unitCyl, mats.tank);
      body.scale.set(q.width_m, q.height_m, q.width_m);
      body.position.y = 0.05; // feet
      fx = new Mesh(SHARED.band, mats.equipGlow);
      fx.scale.set(q.width_m, 1, q.width_m);
      fx.position.y = 0.05 + q.height_m * 0.3;
      height += 0.05;
    } else if (q.kind === "water_pump") {
      body = new Mesh(SHARED.pump, mats.pump);
      body.position.y = 0.55;
      fx = new Mesh(SHARED.impeller, mats.equipGlow);
      fx.position.y = 0.55;
      height = 0.8;
    } else {
      body = new Mesh(SHARED.unitBox, mats.battery);
      body.scale.set(q.width_m, q.height_m, q.depth_m);
      fx = new Mesh(SHARED.unitBox, mats.batteryLevel);
      fx.position.set(q.width_m * 0.32, 0.1, q.depth_m / 2 + 0.006);
      fx.scale.set(0.05, 0.01, 0.01);
    }
    body.userData = tag;
    g.add(body);
    if (fx) g.add(fx);
    f.group.add(g);
    equipment.push({ id: q.id, floorId: q.floor_id, kind: q.kind, group: g, body, fx, height, spin: false });
  }

  // placed devices
  for (const p of d.placements) {
    const f = fl.get(p.floor_id);
    if (!f) continue;
    const g = new Group();
    const w = toWorld([p.x, p.y], cx, cz);
    g.position.set(w.x, p.height_m || H_DEFAULT, w.z);
    const body = new Mesh(SHARED.generic, mats.device);
    body.userData = { entityId: p.entity_id, floorId: p.floor_id, kind: "device" };
    g.add(body);
    const fx = new Group();
    g.add(fx);
    f.group.add(g);
    // wall-mounted glyphs (thermostat, climate puck, curtain) sit on the face of the nearest wall
    const dr = d.rooms.find((r) => r.id === p.room_id);
    const nw = nearestWall(walls.get(p.floor_id) ?? [], [p.x, p.y], dr?.centroid ?? null);
    let wall: DeviceObj["wall"] = null;
    if (nw && nw.d < 0.4) {
      const side = (p.x - nw.q[0]) * nw.inward[0] + (p.y - nw.q[1]) * nw.inward[1]; // ≥ 0: on the room side
      const face = (nw.w.exterior ? WALL_T : INT_T) / 2 - side;
      const win = d.windows.filter((o) => o.floor_id === p.floor_id).find((o) => Math.hypot(o.at[0] - p.x, o.at[1] - p.y) < 1.2);
      wall = { rot: faceRot(nw.inward), off: new Vector3(nw.inward[0] * face, 0, nw.inward[1] * face), width: win ? win.width_m + 0.3 : 1.4 };
    }
    devices.set(p.entity_id, { entityId: p.entity_id, floorId: p.floor_id, group: g, body, fx, glyph: null, wall, roaming: false });
  }

  return {
    root,
    devices,
    emitters,
    equipment,
    source,
    sourceAt,
    sourceFloor: hs?.floor_id ?? null,
    lines: [],
    stripe: stripeTexture(),
    own,
    ownGeo,
    animated: false,
  };
}

/** (Re)shape a device glyph when its kind changes. */
function shapeDevice(o: DeviceObj, g: Glyph, mats: Mats, room: Vector3 | null): void {
  o.glyph = g;
  for (const c of [...o.fx.children]) o.fx.remove(c);
  // only screens are drawn as screens; speakers / receivers are a small box (a lit slab read as "blue panel")
  const screen = /tv|television|screen|display|projector/i.test(o.entityId);
  o.body.geometry =
    {
      light: SHARED.bulb,
      camera: SHARED.cam,
      media: screen ? SHARED.screen : SHARED.box,
      router: SHARED.router,
      lock: SHARED.lock,
      plug: SHARED.box,
      cover: SHARED.box,
      climate: SHARED.box,
      meter: SHARED.box,
      motion: SHARED.motion,
      thermostat: SHARED.dial,
      temperature: SHARED.puck,
      temp_humidity: SHARED.puckSq,
      curtain: SHARED.rail,
      vacuum: SHARED.vacuum,
      generic: SHARED.generic,
    }[g as string] ?? SHARED.dot;
  o.body.rotation.set(0, 0, 0);
  o.body.position.set(0, 0, 0);
  o.body.scale.set(1, 1, 1);
  o.fx.position.set(0, 0, 0);
  o.fx.rotation.set(0, 0, 0);
  o.roaming = false;
  const onWall = g === "thermostat" || g === "temperature" || g === "temp_humidity" || g === "curtain";
  if (onWall && o.wall) {
    o.body.position.copy(o.wall.off);
    o.body.rotation.y = o.wall.rot;
    o.fx.position.copy(o.wall.off);
    o.fx.rotation.y = o.wall.rot;
  }
  const fxMesh = (geo: BufferGeometry, mat: Material, kind: string) => {
    const m = new Mesh(geo, mat);
    m.userData.fx = kind;
    o.fx.add(m);
    return m;
  };
  if (g === "thermostat") {
    fxMesh(SHARED.dialRing, mats.device, "ring");
    fxMesh(SHARED.tick, mats.thermoCurrent, "current");
    fxMesh(SHARED.tick, mats.thermoTarget, "target");
  } else if (g === "temperature") {
    fxMesh(SHARED.stem, mats.thermoTarget, "stem");
  } else if (g === "temp_humidity") {
    fxMesh(SHARED.stem, mats.thermoTarget, "stem").position.x = -0.025;
    fxMesh(SHARED.drop, mats.water, "drop").position.x = 0.025;
  } else if (g === "curtain") {
    const w = o.wall?.width ?? 1.4;
    o.body.scale.x = w;
    const drop = Math.max(0.5, Math.min(2.6, o.group.position.y - 0.1));
    if (/blind|shade|shutter|awning/.test(o.entityId)) {
      const b = fxMesh(SHARED.blind, mats.curtain, "blind");
      b.scale.set(w - 0.05, drop, 1);
      b.userData.drop = drop;
    } else {
      for (const [geo, side] of [
        [SHARED.curtainL, -1],
        [SHARED.curtainR, 1],
      ] as const) {
        const c = fxMesh(geo, mats.curtain, "curtain");
        c.position.x = (side * w) / 2;
        c.scale.set(w / 2, drop, 1);
        c.userData.half = w / 2;
      }
    }
  } else if (g === "vacuum") {
    o.body.position.y = -o.group.position.y + 0.01; // on the floor at its dock
    const top = fxMesh(SHARED.vacuumTop, mats.device, "vacuumTop");
    top.position.y = -o.group.position.y + 0.01;
  }
  if (g === "light") {
    const halo = new Mesh(SHARED.halo, mats.halo);
    halo.position.y = -o.group.position.y + 0.035;
    halo.userData.fx = "halo";
    o.fx.add(halo);
  } else if (g === "motion") {
    const ring = new Mesh(SHARED.pulse, mats.motion);
    ring.position.y = -o.group.position.y + 0.04;
    ring.userData.fx = "pulse";
    o.fx.add(ring);
  } else if (g === "camera") {
    const cone = new Mesh(SHARED.cone, mats.cone);
    cone.userData.fx = "cone";
    o.fx.add(cone);
    if (room) {
      const t = room.clone().setY(0.6);
      const here = o.group.position.clone();
      const ang = Math.atan2(t.x - here.x, t.z - here.z);
      o.fx.rotation.set(0, ang, 0);
      o.body.rotation.y = ang;
      o.fx.children[0].rotation.x = Math.atan2(o.group.position.y - 0.6, Math.hypot(t.x - here.x, t.z - here.z)) * 0.9;
    }
  } else if (g === "router") {
    for (let i = 0; i < 3; i++) {
      const r = new Mesh(SHARED.ring, mats.signal);
      r.rotation.x = -Math.PI / 2;
      r.userData = { fx: "signal", phase: i / 3 };
      o.fx.add(r);
    }
  }
}

export interface ApplyCtx {
  mats: Mats;
  roomCenter: (floorId: string, at: Vector3) => Vector3 | null;
}

/** Apply a live snapshot to the dynamic layer. Returns true when anything animates. */
export function applyDevices(dyn: Dyn, live: LiveSnap, ctx: ApplyCtx, floors: FloorObj[]): void {
  const m = ctx.mats;
  let anim = false;
  for (const e of dyn.emitters) {
    const s = live.emitters.get(e.id) ?? null;
    if (e.kind === "radiator") e.mesh.material = s === "heat" ? m.radiatorOn : m.radiatorOff;
    else if (e.kind === "wall_heating") e.mesh.material = s === "heat" ? m.wallHeatOn : m.wallHeatOff;
    else if (e.kind === "ac") {
      e.mesh.material = s ? m.acOn : m.acOff;
      if (e.fx) {
        e.fx.visible = !!s;
        ((e.fx as Points).material as PointsMaterial).color.set(s === "heat" ? 0xff9a4d : 0x5fd7ff);
      }
      anim ||= !!s;
    } else e.mesh.visible = s === "heat";
  }
  if (dyn.source) dyn.source.material = m.boiler;
  for (const q of dyn.equipment) {
    const l = live.equipment?.get(q.id) ?? { on: false };
    q.spin = false;
    if (q.kind === "solar_panels") q.body.material = l.on ? m.solarOn : m.solar;
    else if (q.kind === "hot_water_tank") {
      if (q.fx) q.fx.visible = l.on; // heating band
    } else if (q.kind === "water_pump") {
      if (q.fx) q.fx.material = l.on ? m.deviceOn : m.device;
      q.spin = l.on;
      anim ||= l.on && q.group.visible;
    } else if (q.kind === "battery" && q.fx) {
      const lv = l.level;
      q.fx.visible = lv != null;
      if (lv != null) {
        const h = (q.body.scale.y - 0.2) * Math.max(0.03, lv);
        q.fx.scale.y = h;
        q.fx.material = lv <= 0.15 ? m.danger : m.batteryLevel;
      }
      q.body.material = m.battery;
    }
  }
  for (const o of dyn.devices.values()) {
    const l = live.devices.get(o.entityId) ?? { glyph: "generic" as Glyph, on: false };
    if (o.glyph !== l.glyph) shapeDevice(o, l.glyph, m, ctx.roomCenter(o.floorId, o.group.position));
    const on = l.on;
    o.group.visible = l.shown !== false;
    o.body.material =
      l.glyph === "thermostat"
        ? m.screenOff
        : l.glyph === "temperature" || l.glyph === "temp_humidity"
          ? m.puck
          : l.glyph === "curtain"
            ? m.frame
            : l.glyph === "vacuum"
              ? on
                ? m.deviceOn
                : m.vacuum
              : l.glyph === "light"
                ? on
                  ? m.lightOn
                  : m.device
                : l.glyph === "danger"
                  ? on
                    ? m.danger
                    : m.device
                  : l.glyph === "media"
                    ? on
                      ? m.screenOn
                      : m.screenOff
                    : l.glyph === "lock"
                      ? on
                        ? m.glassOpen
                        : m.deviceOn
                      : on
                        ? m.deviceOn
                        : m.device;
    for (const c of o.fx.children) {
      const k = c.userData.fx;
      c.visible = k === "halo" || k === "pulse" ? on : true;
      if (k === "ring") (c as Mesh).material = on ? m.radiatorOn : m.device;
      else if (k === "target" || k === "current") {
        // dial: 5 °C (left, −135°) … 30 °C (right, +135°); 17.5 °C points up
        const t = k === "target" ? l.target : l.current;
        c.visible = t != null;
        if (t != null) c.rotation.z = -((Math.max(5, Math.min(30, t)) - 17.5) / 12.5) * 2.36;
      } else if (k === "curtain") {
        const half = c.userData.half as number;
        c.scale.x = Math.max(0.12, half * (1 - 0.82 * (l.level ?? 0))); // gathered at the sides when open
      } else if (k === "blind") {
        c.scale.y = Math.max(0.08, (c.userData.drop as number) * (1 - 0.92 * (l.level ?? 0))); // rolled up when open
      }
    }
    // vacuum: circles its dock while cleaning, back on the dock otherwise
    const roam = l.glyph === "vacuum" && on && o.group.visible;
    if (o.roaming && !roam) {
      o.body.position.x = o.body.position.z = 0;
      o.body.rotation.y = 0;
      for (const c of o.fx.children) if (c.userData.fx === "vacuumTop") c.position.x = c.position.z = 0;
    }
    o.roaming = roam;
    if (o.group.visible && ((l.glyph === "motion" && on) || l.glyph === "router" || roam)) anim = true;
  }

  // energy lines: rebuild only when the set of targets changes
  const want: { kind: "heat" | "power"; target: string; from: Vector3; to: Vector3; w: number }[] = [];
  if (dyn.sourceAt && live.sourceOn) {
    for (const e of dyn.emitters) {
      if (live.emitters.get(e.id) !== "heat" || e.kind === "ac") continue;
      const f = floors.find((x) => x.id === e.floorId);
      if (!f) continue;
      want.push({ kind: "heat", target: e.id, from: dyn.sourceAt, to: e.at.clone().setY(f.baseY + 0.12), w: Math.max(0.3, live.sourceKw / 12) });
    }
  }
  const meter = [...dyn.devices.values()].find((o) => live.devices.get(o.entityId)?.glyph === "meter");
  if (meter && live.meterKw > 0 && live.detail) {
    const f = floors.find((x) => x.id === meter.floorId);
    const from = meter.group.position.clone().setY((f?.baseY ?? 0) + meter.group.position.y);
    for (const o of dyn.devices.values()) {
      const l = live.devices.get(o.entityId);
      if (!l?.on || o === meter || !(l.glyph === "light" || l.glyph === "media" || l.glyph === "plug" || l.glyph === "climate")) continue;
      const of = floors.find((x) => x.id === o.floorId);
      want.push({
        kind: "power",
        target: o.entityId,
        from,
        to: o.group.position.clone().setY((of?.baseY ?? 0) + o.group.position.y),
        w: Math.max(0.3, live.meterKw / 6),
      });
    }
  }
  const key = want.map((w) => `${w.kind}:${w.target}`).join("|");
  if (key !== dyn.root.userData.key) {
    dyn.root.userData.key = key;
    for (const l of dyn.lines) {
      dyn.root.remove(l.mesh);
      l.mesh.geometry.dispose();
      l.mat.dispose();
    }
    dyn.lines = want.map((w) => {
      // route: down/up the riser at the source, then along the floor below the ceiling, then to the target
      const yRun = w.to.y + (w.kind === "heat" ? -0.05 : 0.3);
      const path = [
        w.from.clone(),
        new Vector3(w.from.x, yRun, w.from.z),
        new Vector3(w.to.x, yRun, w.from.z),
        new Vector3(w.to.x, yRun, w.to.z),
        w.to.clone(),
      ];
      const curve = new CatmullRomCurve3(path, false, "catmullrom", 0.05);
      const geo = new TubeGeometry(curve, 64, w.kind === "heat" ? 0.035 : 0.022, 6, false);
      const len = curve.getLength();
      const tex = dyn.stripe.clone();
      tex.repeat.set(len / 0.6, 1);
      tex.needsUpdate = true;
      const mat = new MeshBasicMaterial({
        color: w.kind === "heat" ? m.pipeHeat.color : 0x60a5fa,
        map: tex,
        transparent: true,
        opacity: Math.min(1, 0.35 + w.w * 0.5),
        depthWrite: false,
        blending: m.pipeHeat.blending,
      });
      mat.userData.speed = 0.6 + w.w * 1.2;
      const mesh = new Mesh(geo, mat);
      mesh.renderOrder = 6;
      mesh.userData = { line: w.kind, target: w.target, floorY: w.to.y };
      dyn.root.add(mesh);
      return { mesh, kind: w.kind, target: w.target, mat };
    });
  } else {
    for (const l of dyn.lines) {
      if (l.kind === "heat") l.mat.color.copy(m.pipeHeat.color);
      l.mat.blending = m.pipeHeat.blending;
      l.mat.needsUpdate = true;
    }
  }
  dyn.animated = anim || dyn.lines.length > 0 || live.draught.size > 0;
}

/** Ambient animation step (t in seconds). */
export function tickDevices(dyn: Dyn, t: number): void {
  for (const l of dyn.lines) {
    const tex = l.mat.map!;
    tex.offset.x = -t * (l.mat.userData.speed as number);
  }
  for (const e of dyn.emitters) {
    if (e.kind !== "ac" || !e.fx?.visible) continue;
    const pos = (e.fx as Points).geometry.getAttribute("position") as BufferAttribute;
    for (let i = 0; i < pos.count; i++) {
      let y = pos.getY(i) - 0.04;
      if (y < -1.8) y = 0;
      pos.setY(i, y);
    }
    pos.needsUpdate = true;
  }
  for (const q of dyn.equipment) if (q.spin && q.fx) q.fx.rotation.x = t * 6;
  for (const o of dyn.devices.values()) {
    if (o.roaming) {
      // a slow loop around the dock (0.35 m), facing its way
      const a = t * 0.45;
      const x = Math.sin(a) * 0.35;
      const z = Math.cos(a) * 0.35 - 0.35;
      o.body.position.x = x;
      o.body.position.z = z;
      o.body.rotation.y = a + Math.PI / 2;
      for (const c of o.fx.children)
        if (c.userData.fx === "vacuumTop") {
          c.position.x = x;
          c.position.z = z;
          c.rotation.y = a + Math.PI / 2;
        }
    }
    for (const c of o.fx.children) {
      if (!c.visible) continue;
      if (c.userData.fx === "pulse") {
        const s = 1 + ((t * 0.9) % 1) * 1.2;
        c.scale.set(s, 1, s);
      } else if (c.userData.fx === "signal") {
        const k = (t * 0.5 + (c.userData.phase as number)) % 1;
        const s = 0.6 + k * 2.6;
        c.scale.set(s, s, 1);
      }
    }
  }
}

export function disposeDyn(dyn: Dyn): void {
  for (const l of dyn.lines) {
    l.mesh.geometry.dispose();
    l.mat.map?.dispose();
    l.mat.dispose();
  }
  for (const m of dyn.own) m.dispose();
  for (const g of dyn.ownGeo) g.dispose();
  for (const e of dyn.emitters) {
    e.mesh.geometry.dispose();
    if (e.fx) e.fx.geometry.dispose();
  }
  dyn.stripe.dispose();
}

export { SLAB_T };
