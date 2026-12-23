// Live state for the house view: felt temperature / humidity per room, active emitters, open openings, devices.
// Sources: heating zones (GET /api/heating + live climate.heating_* entities) first, sensors of the room's area next.
import { computed } from "@rivetjs/reactivity";
import { heating, type ZoneStatus } from "../../api/heating.ts";
import type { DRoom, Emitter, Equipment, HouseResponse } from "../../api/house.ts";
import { domainOf, entityAreaId, registry, registryById } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import { allStates, entity } from "../../api/ws.ts";
import type { DevLive, EquipLive } from "./three/devices.ts";
import { zoneView } from "../heating/parts.tsx";

export type Action = "heating" | "cooling" | "idle" | "off";
export interface RoomLive {
  felt: number | null;
  humidity: number | null;
  action: Action;
  windowOpen: boolean;
  zone: ZoneStatus | null;
  /** Wi-Fi sensing room presence (`binary_sensor.<area>_occupancy`, attribute room_presence); null = no sensing. */
  occupied: boolean | null;
  /** ISO time the occupancy last flipped (for "empty for 25 min"); null without sensing. */
  occupiedSince: string | null;
}

const num = (v: unknown): number | null => {
  const n = typeof v === "number" ? v : typeof v === "string" && v.trim() !== "" ? Number(v) : NaN;
  return Number.isFinite(n) ? n : null;
};
const mean = (xs: number[]) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : null);

/** Device-internal readings (a relay's chip temperature, a hub's CPU): never a room's climate. */
const internal = (st: State) => st.attributes.entity_category === "diagnostic" || st.attributes.entity_category === "config";

function isTemp(st: State): boolean {
  const a = st.attributes;
  return domainOf(st.entity_id) === "sensor" && !internal(st) && (a.device_class === "temperature" || a.unit_of_measurement === "°C" || a.unit_of_measurement === "°F");
}
function isHumidity(st: State): boolean {
  return (
    domainOf(st.entity_id) === "sensor" &&
    !internal(st) &&
    (st.attributes.device_class === "humidity" || (st.attributes.unit_of_measurement === "%" && /humid/.test(st.entity_id)))
  );
}

export function zoneForArea(areaId: string | null): ZoneStatus | null {
  if (!areaId) return null;
  return heating()?.zones.find((z) => (z.area_id ?? null) === areaId) ?? null;
}

/** Per-room live climate (room id → RoomLive). Recomputes on entity changes; cheap for house-sized plans. */
export function roomLiveMap(h: () => HouseResponse | null) {
  // Placed entity ids per room: rebuilt when the house changes, not on every state change.
  const placedByRoom = computed(() => {
    const m = new Map<string, string[]>();
    for (const p of h()?.derived?.placements ?? []) {
      if (!p.room_id) continue;
      const list = m.get(p.room_id);
      if (list) list.push(p.entity_id);
      else m.set(p.room_id, [p.entity_id]);
    }
    return m;
  });
  return computed(() => {
    const out = new Map<string, RoomLive>();
    const d = h()?.derived;
    if (!d) return out;
    const byArea = new Map<string, State[]>();
    for (const st of allStates()) {
      const a = entityAreaId(st.entity_id);
      if (!a) continue;
      const list = byArea.get(a);
      if (list) list.push(st);
      else byArea.set(a, [st]);
    }
    for (const r of d.rooms)
      out.set(
        r.id,
        roomLive(
          r,
          byArea.get(r.area_id ?? "") ?? [],
          (placedByRoom().get(r.id) ?? []).map((id) => entity(id)()),
        ),
      );
    return out;
  });
}

/** Room presence from Wi-Fi sensing (its own entity only: generic motion sensors already show as badges). */
function occupancy(areaStates: State[]): { occupied: boolean | null; occupiedSince: string | null } {
  const s = areaStates.find((x) => x.attributes.room_presence === true && domainOf(x.entity_id) === "binary_sensor");
  if (!s || s.state === "unavailable" || s.state === "unknown") return { occupied: null, occupiedSince: null };
  return { occupied: s.state === "on", occupiedSince: s.last_changed ?? null };
}

function roomLive(r: DRoom, areaStates: State[], placed: (State | undefined)[]): RoomLive {
  const zone = zoneForArea(r.area_id);
  const occ = occupancy(areaStates);
  if (zone) {
    const v = zoneView(zone, entity(zone.entity_id)());
    const action: Action = v.off ? "off" : v.action === "heating" ? "heating" : v.action === "cooling" ? "cooling" : "idle";
    return { felt: v.felt, humidity: v.humidity, action, windowOpen: v.windowOpen, zone, ...occ };
  }
  const states = [...placed.filter((s): s is State => !!s), ...areaStates];
  const seen = new Set<string>();
  const uniq = states.filter((s) => (seen.has(s.entity_id) ? false : (seen.add(s.entity_id), true)));
  const climates = uniq.filter((s) => domainOf(s.entity_id) === "climate");
  let felt = mean(
    uniq
      .filter(isTemp)
      .map((s) => num(s.state))
      .filter((n): n is number => n !== null),
  );
  if (felt === null) felt = mean(climates.map((c) => num(c.attributes.current_temperature)).filter((n): n is number => n !== null));
  let humidity = mean(
    uniq
      .filter(isHumidity)
      .map((s) => num(s.state))
      .filter((n): n is number => n !== null),
  );
  if (humidity === null) humidity = mean(climates.map((c) => num(c.attributes.current_humidity)).filter((n): n is number => n !== null));
  const actions = climates.map((c) => String(c.attributes.hvac_action ?? ""));
  const action: Action = actions.includes("heating")
    ? "heating"
    : actions.includes("cooling")
      ? "cooling"
      : climates.length && climates.every((c) => c.state === "off")
        ? "off"
        : "idle";
  return { felt, humidity, action, windowOpen: false, zone: null, ...occ };
}

/** Can have several valves (one per pipe loop) that work together. */
export const hasValves = (kind: Emitter["kind"]) => kind === "underfloor" || kind === "wall_heating";

/** Every entity linked to an emitter: `entity_id`, then its further valves. */
export const emitterEntities = (e: { entity_id?: string | null; extra_valves?: string[] }): string[] => [...(e.entity_id ? [e.entity_id] : []), ...(e.extra_valves ?? [])];

/** "heat" / "cool" when the emitter is running (any of its valves open), else null. */
export function emitterState(e: Emitter, room: RoomLive | undefined): "heat" | "cool" | null {
  const isAc = e.kind === "ac";
  const ids = emitterEntities(e);
  if (ids.length) {
    for (const id of ids) {
      const st = entity(id)();
      if (!st) continue;
      if (domainOf(id) === "climate") {
        const a = String(st.attributes.hvac_action ?? "");
        if (a === "heating") return "heat";
        if (a === "cooling" && isAc) return "cool";
      } else if (st.state === "on" || st.state === "open" || st.state === "opening") return isAc ? "cool" : "heat";
    }
    for (const z of heating()?.zones ?? [])
      for (const s of z.emitters ?? []) if (s.on && emitterEntities(s).some((id) => ids.includes(id))) return isAc && z.hvac_action !== "heating" ? "cool" : "heat";
    return null;
  }
  if (room?.action === "heating") return "heat";
  if (room?.action === "cooling" && isAc) return "cool";
  return null;
}

/** Contact / lock open? (binary_sensor on, lock unlocked/open, cover open). */
export function isOpen(entityId: string | null): boolean {
  if (!entityId) return false;
  const s = entity(entityId)()?.state;
  return s === "on" || s === "open" || s === "unlocked" || s === "opening";
}

type DeviceKind = "light-on" | "light" | "motion-on" | "motion" | "temp" | "other";
export function deviceKind(entityId: string): DeviceKind {
  const st = entity(entityId)();
  const d = domainOf(entityId);
  if (d === "light") return st?.state === "on" ? "light-on" : "light";
  if (d === "binary_sensor" && /motion|occupancy|presence/.test(String(st?.attributes.device_class ?? entityId)))
    return st?.state === "on" ? "motion-on" : "motion";
  if (st && (isTemp(st) || isHumidity(st))) return "temp";
  return "other";
}

/** Boiler power in kW from its power entity (W or kW), else null. */
export function powerKw(entityId: string | null): number | null {
  if (!entityId) return null;
  const st = entity(entityId)();
  const v = num(st?.state);
  if (v === null) return null;
  const u = String(st?.attributes.unit_of_measurement ?? "W");
  return u.toLowerCase() === "kw" ? v : u.toLowerCase() === "mw" ? v * 1000 : v / 1000;
}

/** Is the heat source running: its own entity, else any running source of the heating integration. */
export function sourceRunning(entityId: string | null): boolean {
  const st = entityId ? entity(entityId)()?.state : undefined;
  if (st !== undefined) return st === "on" || st === "heat" || st === "heating";
  return !!heating()?.sources?.some((s) => s.on);
}

/** Registry device id → its entity ids (temperature + humidity of one device = one climate puck). */
const entitiesByDevice = computed(() => {
  const m = new Map<string, string[]>();
  for (const e of registry()) {
    if (!e.device_id) continue;
    const l = m.get(e.device_id);
    if (l) l.push(e.entity_id);
    else m.set(e.device_id, [e.entity_id]);
  }
  return m;
});

/** Entities of the same device (registry device_id), else the same name with temperature ↔ humidity swapped. */
function siblings(id: string): string[] {
  const dev = registryById().get(id)?.device_id;
  const same = dev ? (entitiesByDevice().get(dev) ?? []).filter((x) => x !== id) : [];
  if (same.length) return same;
  const swap = /temperature|temp/.test(id)
    ? id.replace(/temperature|temp/, "humidity")
    : /humidity|humid/.test(id)
      ? id.replace(/humidity|humid/, "temperature")
      : null;
  return swap && entity(swap)() ? [swap] : [];
}

/** Climate entity that cools (split AC / air-to-air heat pump) rather than a heating thermostat / TRV. */
function isAc(id: string, st: State | undefined): boolean {
  const modes = st?.attributes.hvac_modes;
  if (Array.isArray(modes) && modes.some((m) => m === "cool" || m === "dry" || m === "fan_only")) return true;
  return /(^|[._])(ac|aircon|air_conditioner|airco|split)([._]|$)/.test(id);
}

/** Glyph + on/off for a placed entity (by domain / device_class). */
export function devLive(id: string, st: State | undefined): DevLive {
  const d = domainOf(id);
  const s = st?.state ?? "";
  const dc = String(st?.attributes.device_class ?? "");
  const on = s === "on";
  const hint = `${dc} ${id}`;
  if (d === "light") return { glyph: "light", on };
  if (d === "vacuum") return { glyph: "vacuum", on: s === "cleaning" };
  if (d === "binary_sensor") {
    if (/smoke|moisture|gas|carbon_monoxide|safety|leak/.test(hint)) return { glyph: "danger", on };
    if (/motion|occupancy|presence/.test(hint)) return { glyph: "motion", on };
    if (/door|window|opening|garage/.test(hint)) return { glyph: "contact", on };
    return { glyph: "sensor", on };
  }
  if (d === "device_tracker" || /router|wifi|access_point|mesh/.test(id)) return { glyph: "router", on: true };
  if (d === "sensor") {
    if ((dc === "power" || dc === "energy") && /grid|meter|mains|house_power|consumption/.test(id)) {
      const w = num(s);
      const u = String(st?.attributes.unit_of_measurement ?? "W").toLowerCase();
      return { glyph: "meter", on: true, power: w === null ? 0 : u === "kw" ? w * 1000 : w };
    }
    if (st && isTemp(st)) {
      const both = siblings(id).some((x) => {
        const o = entity(x)();
        return !!o && isHumidity(o);
      });
      return { glyph: both ? "temp_humidity" : "temperature", on: false, current: num(s) };
    }
    if (st && isHumidity(st)) return { glyph: "temp_humidity", on: false };
    return { glyph: "sensor", on: false };
  }
  if (d === "camera") return { glyph: "camera", on: s !== "unavailable" && s !== "off" };
  if (d === "media_player") return { glyph: "media", on: s === "playing" || s === "on" || s === "paused" || s === "idle" };
  if (d === "switch" || d === "fan" || d === "input_boolean") return { glyph: "plug", on };
  if (d === "lock") return { glyph: "lock", on: s === "unlocked" || s === "open" };
  if (d === "cover") {
    const open = s === "open" || s === "opening";
    if (/curtain|blind|shade|shutter|awning/.test(hint)) {
      const p = num(st?.attributes.current_position);
      return { glyph: "curtain", on: open, level: p !== null ? Math.max(0, Math.min(1, p / 100)) : open ? 1 : 0 };
    }
    return { glyph: "cover", on: open };
  }
  if (d === "climate" && !isAc(id, st))
    return {
      glyph: "thermostat",
      on: st?.attributes.hvac_action === "heating",
      current: num(st?.attributes.current_temperature),
      target: num(st?.attributes.temperature),
    };
  if (d === "climate" || d === "water_heater") return { glyph: "climate", on: st?.attributes.hvac_action === "heating" };
  return { glyph: "generic", on };
}

/** Something the user should see without asking: on / playing / open / alarming / low battery. */
export function devImportant(id: string, st: State | undefined, v: DevLive): boolean {
  if (!st) return false;
  const d = domainOf(id);
  const battery = num(st.attributes.battery_level ?? (st.attributes.device_class === "battery" ? st.state : null));
  if (battery !== null && battery <= 15) return true;
  if (v.glyph === "danger" || v.glyph === "contact" || v.glyph === "lock") return v.on;
  if (d === "cover") return v.on && /garage|door|gate/.test(`${String(st.attributes.device_class ?? "")} ${id}`);
  if (v.glyph === "light" || v.glyph === "plug") return v.on;
  if (v.glyph === "media") return st.state === "playing" || st.state === "on";
  if (v.glyph === "climate" || v.glyph === "thermostat" || v.glyph === "vacuum") return v.on;
  return false;
}

/** Live state of plant equipment: on (heater / pump running, solar producing, battery charging or discharging), power in
 * W (power_entity; battery: + charge / − discharge), level 0..1 (battery state of charge from a % entity; tank charge),
 * temp (tank temperature). */
export function equipmentLive(q: Equipment): EquipLive {
  const st = q.entity_id ? entity(q.entity_id)() : undefined;
  // A tank bound to the heating's cylinder (water_heater.<id>) or buffer charge sensor (%): running = charging.
  if (q.kind === "hot_water_tank" && st && q.entity_id && (q.entity_id.startsWith("water_heater.") || st.attributes.unit_of_measurement === "%")) {
    const pk = powerKw(q.power_entity ?? null) ?? (num(st.attributes.power_w) ?? 0) / 1000;
    const heater = q.entity_id.startsWith("water_heater.");
    const pct = num(st.state);
    const lv = heater ? num(st.attributes.charge_level) : pct === null ? null : pct / 100;
    return {
      on: st.attributes.charging === true,
      power: pk ? pk * 1000 : undefined,
      level: lv === null ? null : Math.max(0, Math.min(1, lv)),
      temp: num(heater ? st.attributes.current_temperature : st.attributes.top),
    };
  }
  const pk = powerKw(q.power_entity ?? null);
  const power = pk === null ? undefined : pk * 1000;
  const pct = st && (st.attributes.unit_of_measurement === "%" || st.attributes.device_class === "battery") ? num(st.state) : null;
  const level = pct !== null ? Math.max(0, Math.min(1, pct / 100)) : null;
  const s = st?.state ?? "";
  const running = s === "on" || s === "heat" || s === "heating" || s === "running" || s === "eco" || s === "performance";
  switch (q.kind) {
    case "solar_panels":
      return { on: (power ?? 0) > 5 || (power === undefined && running), power, level };
    case "battery":
      return { on: Math.abs(power ?? 0) > 5, power, level };
    default:
      return { on: running || (power ?? 0) > 5, power, level };
  }
}
