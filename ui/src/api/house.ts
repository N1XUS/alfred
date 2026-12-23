// House model + floor plan (domain `house`). Contract with crates/alfred/src/house/ (docs/house.md).
// Plan coordinates are metres; x grows to the right, y grows DOWN (like images / SVG). `north_deg` is
// the compass bearing that plan-up (−y) points to (0 = up is north, 90 = up is east).
// REST: GET /api/house → HouseResponse; PUT /api/house {plan, create_areas?} (admin); DELETE /api/house (admin);
// POST /api/house/undo (admin): put back the plan a PUT / import replaced, until the next change;
// POST /api/house/preview {plan, scale?} → HousePreview (validate only, nothing saved);
// POST /api/house/import {format, data, media_type?, known_length_m?, hint?} → HousePreview (draft, nothing saved).
// Edits go through services: POST /api/services/house/<service> (place_device, move_device, update_room, ...).
// The hub fires a `house_updated` event after every change.
import { signal } from "@rivetjs/reactivity";
import { errorMessage, request } from "./client.ts";

export type Pt = [number, number];
export type Compass = "N" | "E" | "S" | "W";
export type HouseEmitterKind = "radiator" | "underfloor" | "mat" | "ac" | "wall_heating";
export type EquipmentKind = "hot_water_tank" | "water_pump" | "solar_panels" | "battery";
type SensorRole = "near_heat_source" | "room_air" | "occupant_zone" | "floor_surface";

export interface Room {
  id: string;
  name: string;
  area_id: string | null;
  polygon: Pt[];
  ceiling_m: number | null;
  kind: string | null; // living | kitchen | hall | bedroom | bathroom | boiler | office | landing | storage | other
  /** Not in the source plan (sketch/scan): a guess to confirm. Omitted when false. */
  assumed?: boolean;
}
export interface Door {
  id: string;
  at: Pt;
  width_m: number;
  entity_id: string | null;
  name: string | null;
}
export interface Window {
  id: string;
  at: Pt;
  width_m: number;
  height_m: number;
  sill_m: number;
  entity_id: string | null;
  name: string | null;
}
export interface Stairs {
  id: string;
  polygon: Pt[];
  to_level: number;
  name: string | null;
}
export interface Emitter {
  id: string;
  kind: HouseEmitterKind;
  name: string | null;
  room_id: string | null;
  at: Pt | null; // radiator / ac / wall heating (panel centre)
  length_m: number | null; // radiator / wall panel length
  /** Wall heating: panel height (default 1.6) and bottom edge above the floor (default 0.3). Absent = default. */
  height_m?: number | null;
  bottom_m?: number | null;
  polygon: Pt[] | null; // underfloor / mat coverage
  circuit: string | null;
  entity_id: string | null;
  /** Further valves of the same heated floor / wall panel; they work together with `entity_id`. Omitted when none. */
  extra_valves?: string[];
  power_w: number | null;
  w_per_m2: number | null;
  /** Size or power guessed; confirm with the user. Omitted when false. */
  assumed?: boolean;
}
export interface Floor {
  id: string;
  name: string;
  level: number;
  height_m: number;
  rooms: Room[];
  doors: Door[];
  windows: Window[];
  stairs: Stairs[];
  emitters: Emitter[];
  /** Plant equipment (absent when none). */
  equipment?: Equipment[];
}
/** Hot-water tank, circulation pump, solar array or home battery. */
export interface Equipment {
  id: string;
  kind: EquipmentKind;
  name?: string | null;
  at: Pt;
  angle_deg?: number | null;
  entity_id?: string | null; // state: heater / pump switch, inverter, battery charge %
  power_entity?: string | null; // power sensor (solar output, battery +charge / −discharge)
  capacity_l?: number | null;
  capacity_kwh?: number | null;
  peak_kw?: number | null;
  polygon?: Pt[] | null;
  size?: Pt | null;
  tilt_deg?: number | null;
}
export interface Placement {
  entity_id: string;
  floor_id: string;
  x: number;
  y: number;
  height_m: number;
}
interface HeatSource {
  name: string;
  kind: string; // boiler | heat_pump | electric
  floor_id: string;
  at: Pt;
  entity_id: string | null;
  power_entity: string | null;
  /** Wall direction, degrees (atan2 of the wall vector); null/absent = along x. */
  angle_deg?: number | null;
}
export interface HousePlan {
  version: number;
  north_deg: number;
  floors: Floor[];
  placements: Placement[];
  heat_source: HeatSource | null;
}

// ---------- derived (computed by the hub) ----------

type PerCompass = Record<Compass, number>;
export interface Wall {
  a: Pt;
  b: Pt;
  exterior: boolean;
  rooms: string[];
  orientation: Compass | null; // exterior walls: the way the outside face looks
  normal: Pt; // unit outward normal (exterior) or from rooms[0] to rooms[1] (interior)
}
export interface DFloor {
  id: string;
  level: number;
  elevation_m: number;
  bbox: [number, number, number, number]; // minx, miny, maxx, maxy
  area_m2: number;
  walls: Wall[];
}
interface RoomPriors {
  ua_w_k: number;
  loss_per_h: number;
  heat_capacity_kj_k: number;
  solar_aperture_m2: number;
  emitter_w: number;
}
export interface DRoom {
  id: string;
  floor_id: string;
  name: string;
  area_id: string | null;
  kind: string | null;
  heated: boolean; // false for garage / balcony
  area_m2: number;
  volume_m3: number;
  perimeter_m: number;
  centroid: Pt;
  label_at: Pt; // a point well inside the room for the label
  ceiling_m: number;
  exterior_wall_m: PerCompass;
  window_m2: PerCompass;
  roof_m2: number;
  ground_m2: number;
  priors: RoomPriors;
}
export interface DOpening {
  id: string;
  floor_id: string;
  room_id: string | null;
  rooms: string[];
  exterior: boolean;
  at: Pt; // snapped onto the wall
  wall: { a: Pt; b: Pt } | null;
  angle_deg: number; // wall direction in plan coordinates (atan2(dy, dx))
  width_m: number;
  orientation: Compass | null; // windows / exterior doors
  area_m2: number;
}
export interface DEmitter {
  id: string;
  floor_id: string;
  room_id: string | null;
  kind: HouseEmitterKind;
  at: Pt | null;
  angle_deg: number;
  power_w: number;
  coverage_m2: number;
  /** Wall heating: effective panel length / height / bottom edge (defaults filled in). */
  length_m?: number;
  height_m?: number;
  bottom_m?: number;
}
export interface DEquipment {
  id: string;
  floor_id: string;
  kind: EquipmentKind;
  room_id: string | null;
  at: Pt; // tank / pump / battery: snapped against the wall; solar: footprint centre
  angle_deg: number; // wall direction / array rotation (atan2 of the direction)
  polygon?: Pt[]; // solar footprint
  on_roof?: boolean; // solar over an indoor room of the top floor
  tilt_deg?: number; // solar
  width_m: number; // along the wall (solar: panel area m²)
  depth_m: number;
  height_m: number;
}
interface DPlacement {
  entity_id: string;
  floor_id: string;
  room_id: string | null;
  area_id: string | null;
  x: number;
  y: number;
  height_m: number;
  sensor_role: SensorRole;
}
interface Edge {
  a: string;
  b: string;
  kind: "wall" | "door" | "floor" | "stairs";
  shared: number; // m (wall / door) or m² (floor / stairs)
  coupling_w_k: number;
}
export interface DerivedHouse {
  floors: DFloor[];
  rooms: DRoom[];
  doors: DOpening[];
  windows: DOpening[];
  emitters: DEmitter[];
  equipment?: DEquipment[];
  placements: DPlacement[];
  adjacency: Edge[];
  totals: { area_m2: number; volume_m3: number; window_m2: number; ua_w_k: number };
}
interface Issue {
  level: "error" | "warning";
  message: string;
  floor_id?: string | null;
  room_id?: string | null;
  /** `message` as a hub message key (render with `hubDeep`) */
  i18n?: Record<string, unknown> | null;
}
export interface HouseResponse {
  plan: HousePlan | null;
  derived: DerivedHouse | null;
  issues: Issue[];
  /** The plan was replaced as a whole and the old one can be put back (until the next change). */
  can_undo?: boolean;
}
/** Devices of the replaced plan: entity ids that kept a spot (room with the same name) / that are off the plan now. */
export interface Carried {
  kept: string[];
  unplaced: string[];
}
export interface HousePreview extends HouseResponse {
  plan: HousePlan;
  /** room id → area it maps to (created = would be created on save). */
  areas: Record<string, { area_id: string; name: string; created: boolean }>;
  /** Plan came out in pixels with no readable dimensions: ask the user for one real length. */
  needs_scale: { px: number; description: string } | null;
  notes: string;
  /** `notes` as a hub text (render with `hubDeep`) */
  i18n?: Record<string, unknown> | null;
  /** Set when a plan is stored already: saving replaces it, and this is where its devices go. */
  replaces?: Carried | null;
}
export type ImportFormat = "image" | "pdf" | "roomplan" | "svg" | "ha_svg" | "magicplan" | "json";

export const house = signal<HouseResponse | null>(null);
export const houseError = signal("");

export async function loadHouse(): Promise<void> {
  try {
    house.set(await request<HouseResponse>("house"));
    houseError.set("");
  } catch (e) {
    houseError.set(errorMessage(e));
  }
}

export function importHouse(body: { format: ImportFormat; data: string; media_type?: string; known_length_m?: number; hint?: string }): Promise<HousePreview> {
  return request<HousePreview>("house/import", { method: "POST", body });
}
export function previewHouse(plan: HousePlan, scale?: number): Promise<HousePreview> {
  return request<HousePreview>("house/preview", { method: "POST", body: { plan, scale } });
}
/** Save a whole plan in place of the stored one (devices carried over by room name; undo with `undoHouseReplace`). */
export async function saveHouse(plan: HousePlan, createAreas = true): Promise<Carried> {
  const r = await request<HouseResponse & { carried: Carried }>("house", { method: "PUT", body: { plan, create_areas: createAreas } });
  house.set(r);
  return r.carried;
}
/** Put back the plan the last replacement overwrote. */
export async function undoHouseReplace(): Promise<void> {
  house.set(await request<HouseResponse>("house/undo", { method: "POST" }));
}
