// What stands in the house, for the hand editor: radiators, heated floors and walls, AC, the boiler, tanks, pumps,
// batteries, solar panels, and devices. One shape for all of them, plus the changes to the plan behind placing and
// moving them. Pure functions, unit-tested in things.test.ts. Positions follow the hub (house/edit.rs, derive.rs).

import type { Emitter, Equipment, EquipmentKind, Floor, HouseEmitterKind, HousePlan, Placement, Room } from "../../../api/house.ts";
import { add, bbox, centroid, clipToRect, contains, dist, innerPoint, inset, rect, segDist, tidy, wallSpot, within, zoneProblem, type Pt } from "./geometry.ts";

export type HeatSource = NonNullable<HousePlan["heat_source"]>;
export type ThingKind = HouseEmitterKind | EquipmentKind | "source" | "device";
/** `id`: emitter / equipment id, entity id of a device, "source" for the one heat source. */
export interface ThingRef {
  type: "emitter" | "equipment" | "source" | "device";
  id: string;
}
export type NewThing = { type: "emitter"; kind: HouseEmitterKind } | { type: "equipment"; kind: EquipmentKind } | { type: "source" } | { type: "device"; entity_id: string };

export interface Thing {
  ref: ThingRef;
  key: string;
  kind: ThingKind;
  /** Name given by the user (a device shows its entity's). */
  name: string | null;
  entity_id: string | null;
  room: Room | null;
  /** Centre. */
  at: Pt;
  angle: number;
  /** Size along and across the wall, metres (0 = a dot). */
  width: number;
  depth: number;
  /** Heated floor, mat, solar array. */
  polygon: Pt[] | null;
}

export const keyOf = (r: ThingRef) => `${r.type}:${r.id}`;
export const isZone = (k: ThingKind) => k === "underfloor" || k === "mat" || k === "solar_panels";
/** Must stay inside one room (solar panels go on the roof or in the garden). */
export const inRoom = (k: ThingKind) => k === "underfloor" || k === "mat";

/** Gap between a heated floor and the walls when it covers the whole room. */
const COVER_GAP = 0.1;
/** Same as the hub: how close to a wall equipment and the boiler hang on it, and how far inside emitters sit. */
const WALL_REACH = 0.8;
const EMITTER_INSET = 0.08;
const PANEL_INSET = 0.03;
/** A device this close to a wall hangs on it. */
const DEVICE_REACH = 0.2;
const DEVICE_INSET = 0.05;
const GRID = 0.1;

export const cover = (room: Pt[]): Pt[] => inset(room, COVER_GAP);
export const samePolygon = (a: Pt[], b: Pt[]) => a.length === b.length && a.every((p) => b.some((q) => dist(p, q) < 0.02));
const onGrid = (p: Pt): Pt => tidy([Math.round(p[0] / GRID) * GRID, Math.round(p[1] / GRID) * GRID]);
export const roomAt = (f: Floor, p: Pt): Room | null => f.rooms.find((r) => contains(r.polygon, p)) ?? null;
/** The room an outline lies in (an L-shape's centre can be outside it), else the one under its centre. */
export const roomOf = (f: Floor, poly: Pt[]): Room | null => f.rooms.find((r) => within(r.polygon, poly)) ?? roomAt(f, innerPoint(poly));
const outdoor = (r: Room) => r.kind === "balcony" || r.kind === "terrace" || r.kind === "patio";
const wallDist = (r: Room, p: Pt) => Math.min(...r.polygon.map((q, i) => segDist(p, q, r.polygon[(i + 1) % r.polygon.length]).d));
/** The room at `p`, else the nearest one within `reach` of its walls. */
function roomNear(rooms: Room[], p: Pt, reach: number): Room | null {
  const at = rooms.find((r) => contains(r.polygon, p));
  if (at) return at;
  const [best] = rooms.map((r) => ({ r, d: wallDist(r, p) })).sort((a, b) => a.d - b.d);
  return best && best.d <= reach ? best.r : null;
}

/** Width and depth of the drawn body (tank_dims / battery size / HEAT_SOURCE_DEPTH_M in the hub). */
function bodySize(kind: ThingKind, x: { length_m?: number | null; capacity_l?: number | null }): [number, number] {
  switch (kind) {
    case "radiator":
      return [x.length_m ?? 1, 0.12];
    case "wall_heating":
      return [x.length_m ?? 2, 0.13];
    case "ac":
      return [x.length_m ?? 0.9, 0.22];
    case "source":
      return [0.56, 0.3];
    case "battery":
      return [0.6, 0.24];
    case "water_pump":
      return [0.22, 0.18];
    case "hot_water_tank": {
      const l = x.capacity_l ?? 200;
      const d = l <= 250 ? 0.55 : l <= 400 ? 0.65 : 0.8;
      return [d, d];
    }
    default:
      return [0, 0];
  }
}

export interface Spot {
  at: Pt;
  /** Wall direction, or null when it doesn't hang on a wall. */
  angle: number | null;
  room: Room | null;
}
/** Where something of this kind goes when it is dropped at `p`; null = not there (emitters need a room). */
export function spotFor(f: Floor, kind: ThingKind, p: Pt, size: { length_m?: number | null; capacity_l?: number | null } = {}): Spot | null {
  const [width, depth] = bodySize(kind, size);
  if (kind === "radiator" || kind === "ac" || kind === "wall_heating") {
    const room = roomNear(f.rooms, p, 0.5);
    if (!room) return null;
    const w = wallSpot(room.polygon, p, kind === "wall_heating" ? PANEL_INSET : EMITTER_INSET, width);
    return { at: w.at, angle: w.angle, room };
  }
  if (kind === "device") {
    const room = roomAt(f, p);
    const w = room && wallSpot(room.polygon, p, DEVICE_INSET);
    return { at: w && w.d <= DEVICE_REACH ? w.at : onGrid(p), angle: null, room };
  }
  const room = roomNear(f.rooms.filter((r) => !outdoor(r)), p, WALL_REACH);
  const w = room && wallSpot(room.polygon, p, depth / 2, width);
  return w && w.d <= WALL_REACH ? { at: w.at, angle: w.angle, room } : { at: onGrid(p), angle: null, room: roomAt(f, p) };
}

/** Everything on a floor. */
export function thingsOn(plan: HousePlan, floorId: string): Thing[] {
  const f = plan.floors.find((x) => x.id === floorId);
  if (!f) return [];
  const out: Thing[] = [];
  const push = (t: Omit<Thing, "key">) => out.push({ ...t, key: keyOf(t.ref) });
  for (const e of f.emitters) {
    const ref: ThingRef = { type: "emitter", id: e.id };
    const base = { ref, kind: e.kind, name: e.name, entity_id: e.entity_id };
    const room = f.rooms.find((r) => r.id === e.room_id) ?? (e.at ? roomNear(f.rooms, e.at, 0.5) : e.polygon ? roomOf(f, e.polygon) : null);
    if (isZone(e.kind)) {
      const polygon = e.polygon?.length ? e.polygon : room ? cover(room.polygon) : null;
      if (polygon) push({ ...base, room, at: centroid(polygon), angle: 0, width: 0, depth: 0, polygon });
      continue;
    }
    const near = e.at ?? (room ? centroid(room.polygon) : null);
    if (!near) continue;
    const [width, depth] = bodySize(e.kind, e);
    // the hub puts it on the nearest wall of its room again whenever the room changes
    const w = room && wallSpot(room.polygon, near, e.kind === "wall_heating" ? PANEL_INSET : EMITTER_INSET, width);
    push({ ...base, room, at: w?.at ?? near, angle: w?.angle ?? 0, width, depth, polygon: null });
  }
  for (const q of f.equipment ?? []) {
    const polygon = q.kind === "solar_panels" ? solarOutline(q) : null;
    const at = polygon ? centroid(polygon) : q.at;
    const [width, depth] = bodySize(q.kind, q);
    push({ ref: { type: "equipment", id: q.id }, kind: q.kind, name: q.name ?? null, entity_id: q.entity_id ?? null, room: roomAt(f, at), at, angle: q.angle_deg ?? 0, width, depth, polygon });
  }
  const hs = plan.heat_source;
  if (hs && hs.floor_id === f.id) {
    const [width, depth] = bodySize("source", {});
    push({ ref: { type: "source", id: "source" }, kind: "source", name: hs.name, entity_id: hs.entity_id, room: roomAt(f, hs.at), at: hs.at, angle: hs.angle_deg ?? 0, width, depth, polygon: null });
  }
  for (const p of plan.placements) {
    if (p.floor_id !== f.id) continue;
    const at: Pt = [p.x, p.y];
    push({ ref: { type: "device", id: p.entity_id }, kind: "device", name: null, entity_id: p.entity_id, room: roomAt(f, at), at, angle: 0, width: 0, depth: 0, polygon: null });
  }
  return out;
}

/** A solar array's outline: its polygon, else its size turned around its centre. */
function solarOutline(q: Equipment): Pt[] {
  if (q.polygon && q.polygon.length >= 3) return q.polygon;
  const [w, d] = q.size ?? [2, 1.7];
  const a = ((q.angle_deg ?? 0) * Math.PI) / 180;
  const [c, s] = [Math.cos(a), Math.sin(a)];
  return rect(-w / 2, -d / 2, w, d).map(([x, y]) => tidy([q.at[0] + x * c - y * s, q.at[1] + x * s + y * c]));
}

/** The plan's own record of a thing. */
export function recordOf(plan: HousePlan, ref: ThingRef): Emitter | Equipment | HeatSource | Placement | null {
  if (ref.type === "source") return plan.heat_source;
  if (ref.type === "device") return plan.placements.find((p) => p.entity_id === ref.id) ?? null;
  for (const f of plan.floors) {
    const x = ref.type === "emitter" ? f.emitters.find((e) => e.id === ref.id) : f.equipment?.find((q) => q.id === ref.id);
    if (x) return x;
  }
  return null;
}

/** Height a device starts at: lights hang from the ceiling, the rest is at hand height. */
const startHeight = (f: Floor, entityId: string) => (entityId.startsWith("light.") ? Math.max(1.5, Math.round((f.height_m - 0.4) * 10) / 10) : 1.5);

/** The outline drawn by dragging from `a` to `b`. A heated floor stops at the walls of the room the drag started in
 * (null = no room there); solar panels are the plain rectangle. */
export function sketchZone(f: Floor, kind: ThingKind, a: Pt, b: Pt): Pt[] | null {
  const [p, q] = [onGrid(a), onGrid(b)];
  const box = rect(Math.min(p[0], q[0]), Math.min(p[1], q[1]), Math.abs(q[0] - p[0]), Math.abs(q[1] - p[1])).map(tidy);
  if (!inRoom(kind)) return box;
  const room = roomAt(f, a) ?? roomAt(f, b);
  if (!room) return null;
  const cut = clipToRect(cover(room.polygon), p, q);
  // two separate pieces (both legs of a U) can't be one outline: the rectangle shows what is wrong
  return cut.length >= 3 && zoneProblem(cut, room.polygon) !== "crosses" ? cut : box;
}

/** Put something new at `p`, or with the drawn `outline` (changes `plan`). A device or heat source that is on the plan already moves there. */
export function placeThing(plan: HousePlan, f: Floor, what: NewThing, p: Pt, id: string, sourceName: string, outline?: Pt[]): ThingRef | null {
  if (what.type === "emitter") {
    const e: Emitter = { id, kind: what.kind, name: null, room_id: null, at: null, length_m: null, polygon: null, circuit: null, entity_id: null, power_w: null, w_per_m2: null };
    if (isZone(what.kind)) {
      const room = outline ? roomOf(f, outline) : roomAt(f, p);
      if (!room) return null;
      // drawn; or a tap: the first one covers the room; another one starts as 1 m² where it was dropped
      const first = !f.emitters.some((x) => x.kind === what.kind && x.room_id === room.id);
      const [x, y] = onGrid([p[0] - 0.5, p[1] - 0.5]);
      e.polygon = outline ? outline.map(tidy) : first ? cover(room.polygon) : rect(x, y, 1, 1).map(tidy);
      if (!within(room.polygon, e.polygon)) return null;
      e.room_id = room.id;
    } else {
      const s = spotFor(f, what.kind, p);
      if (!s) return null;
      e.at = s.at;
      e.room_id = s.room?.id ?? null;
      if (what.kind === "radiator") e.length_m = 1;
    }
    f.emitters.push(e);
    return { type: "emitter", id };
  }
  if (what.type === "equipment") {
    const q: Equipment = { id, kind: what.kind, at: p };
    if (what.kind === "solar_panels") {
      const [x, y] = onGrid([p[0] - 1.55, p[1] - 1.7]);
      q.polygon = (outline ?? rect(x, y, 3.1, 3.4)).map(tidy);
      q.at = tidy(centroid(q.polygon));
      q.angle_deg = 0;
    } else {
      const s = spotFor(f, what.kind, p)!;
      q.at = s.at;
      if (s.angle !== null) q.angle_deg = s.angle;
    }
    f.equipment = [...(f.equipment ?? []), q];
    return { type: "equipment", id };
  }
  if (what.type === "source") {
    const s = spotFor(f, "source", p)!;
    const prev = plan.heat_source ?? { name: sourceName, kind: "boiler", entity_id: null, power_entity: null };
    plan.heat_source = { ...prev, floor_id: f.id, at: s.at, angle_deg: s.angle };
    return { type: "source", id: "source" };
  }
  const s = spotFor(f, "device", p)!;
  const prev = plan.placements.find((x) => x.entity_id === what.entity_id);
  plan.placements = [
    ...plan.placements.filter((x) => x !== prev),
    { entity_id: what.entity_id, floor_id: f.id, x: s.at[0], y: s.at[1], height_m: prev?.height_m ?? startHeight(f, what.entity_id) },
  ];
  return { type: "device", id: what.entity_id };
}

/** Move a thing's centre to `p`, or give a heated floor / solar array a new outline (changes `plan`). */
export function moveThing(plan: HousePlan, f: Floor, ref: ThingRef, to: { at: Pt } | { polygon: Pt[] }): boolean {
  const x = recordOf(plan, ref);
  if (!x) return false;
  if ("polygon" in to) {
    const polygon = to.polygon.map(tidy);
    const at = tidy(centroid(polygon));
    if (ref.type === "emitter") {
      const e = x as Emitter;
      e.polygon = polygon;
      e.room_id = roomOf(f, polygon)?.id ?? e.room_id;
      delete e.assumed;
    } else {
      const q = x as Equipment;
      q.polygon = polygon;
      q.at = at;
    }
    return true;
  }
  const kind: ThingKind = ref.type === "source" || ref.type === "device" ? ref.type : (x as Emitter | Equipment).kind;
  const s = spotFor(f, kind, to.at, x as { length_m?: number | null });
  if (!s) return false;
  if (ref.type === "device") {
    [(x as Placement).x, (x as Placement).y] = s.at;
    return true;
  }
  (x as Equipment).at = s.at;
  if (ref.type === "emitter") {
    (x as Emitter).room_id = s.room?.id ?? null;
    delete (x as Emitter).assumed;
  } else (x as Equipment).angle_deg = s.angle;
  return true;
}

export function removeThing(plan: HousePlan, ref: ThingRef): void {
  if (ref.type === "source") plan.heat_source = null;
  else if (ref.type === "device") plan.placements = plan.placements.filter((p) => p.entity_id !== ref.id);
  else
    for (const f of plan.floors) {
      f.emitters = f.emitters.filter((e) => ref.type !== "emitter" || e.id !== ref.id);
      if (f.equipment && ref.type === "equipment") f.equipment = f.equipment.filter((q) => q.id !== ref.id);
    }
}

/** A room's outline changed: heated floors that covered it wall to wall cover the new outline. */
export function refitCovers(f: Floor, roomId: string, before: Pt[], after: Pt[]): void {
  const old = cover(before);
  for (const e of f.emitters) if (e.room_id === roomId && e.polygon && inRoom(e.kind) && samePolygon(e.polygon, old)) e.polygon = cover(after);
}

/** Move a heated floor's outline by `delta`. */
export const shiftBy = (poly: Pt[], delta: Pt): Pt[] => poly.map((q) => tidy(add(q, delta)));
/** Where the tappable badge of a thing goes: beside its body, on the room's side of the wall; under the room's name
 * for a floor covering. `px` = metres per screen pixel. */
export function badgeAt(t: Thing, px: number): Pt {
  if (t.polygon) {
    const [x0, y0, x1, y1] = bbox(t.polygon);
    const c = innerPoint(t.polygon);
    const low: Pt = [c[0], Math.min(c[1] + 34 * px, y1 - 14 * px)];
    return contains(t.polygon, low) && x1 - x0 > 0 && low[1] > y0 ? low : c;
  }
  if (!t.width || !t.room) return t.at;
  const s = wallSpot(t.room.polygon, t.at, 0);
  const n: Pt = [t.at[0] - s.at[0], t.at[1] - s.at[1]];
  const l = Math.hypot(n[0], n[1]);
  if (l < 1e-6 || s.d > 1) return t.at;
  const off = t.depth / 2 + 13 * px;
  return [t.at[0] + (n[0] / l) * off, t.at[1] + (n[1] / l) * off];
}

