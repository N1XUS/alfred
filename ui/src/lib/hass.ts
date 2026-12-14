// The `hass` object custom dashboard cards get (docs/custom-cards.md): a Home Assistant compatible subset built from
// Alfred's stores. Pure (dependencies passed in) so it is unit tested; `customCards.ts` wires it to the live stores.
//
// Scope: `states` / `entities` hold only what the signed-in user may see (the hub already sends only those states;
// `canSee` narrows further, e.g. hidden entities). `devices` / `areas` are limited to the ones those entities use
// (admins: all). `callService` / `callWS` go through the normal API, where the hub enforces the user's permissions.
import type { Area, Device, EntityEntry, State, User } from "../api/types.ts";
import { roleOf } from "./roles.ts";

export interface HassEntityEntry {
  entity_id: string;
  name: string | null;
  icon: string | null;
  area_id: string | null;
  device_id: string | null;
  platform: string;
  hidden: boolean;
  labels: string[];
}

export interface HassDevice {
  id: string;
  name: string;
  name_by_user: null;
  manufacturer: string | null;
  model: string | null;
  sw_version: string | null;
  area_id: string | null;
}

export interface HassArea {
  area_id: string;
  name: string;
  icon: string | null;
  floor_id: string | null;
}

export interface HassTarget {
  entity_id?: string | string[];
  device_id?: string | string[];
  area_id?: string | string[];
}

export interface Hass {
  states: Record<string, State>;
  entities: Record<string, HassEntityEntry>;
  devices: Record<string, HassDevice>;
  areas: Record<string, HassArea>;
  user: { id: string; name: string; is_admin: boolean; is_owner: boolean } | null;
  language: string;
  locale: { language: string; number_format: "language"; time_format: "language"; date_format: "language"; first_weekday: "language" };
  themes: { darkMode: boolean; theme: string };
  selectedTheme: null;
  config: { components: string[]; version: string; unit_system: Record<string, string> };
  /** Call a service; `target` merges into the data like Home Assistant's. Rejects with the hub's message. */
  callService: (domain: string, service: string, data?: Record<string, unknown>, target?: HassTarget) => Promise<unknown>;
  /** A WebSocket command (`{type, ...}`), as the signed-in user. */
  callWS: <T = unknown>(msg: { type: string; [k: string]: unknown }) => Promise<T>;
  /** An entity's state in the reader's language (unit included); `state` overrides the current one. */
  formatEntityState: (stateObj: State, state?: string) => string;
  /** Alfred has no frontend translation keys for cards: returns "" (cards fall back to their own text). */
  localize: (key: string, ...args: unknown[]) => string;
  /** An absolute URL on this hub. */
  hassUrl: (path?: string) => string;
}

export interface HassDeps {
  states: () => State[];
  canSee?: (entityId: string) => boolean;
  entities: () => EntityEntry[];
  devices: () => Device[];
  areas: () => Area[];
  user: () => User | null;
  language: () => string;
  darkMode: () => boolean;
  version?: () => string;
  callService: (domain: string, service: string, data: Record<string, unknown>) => Promise<unknown>;
  command: (type: string, payload: Record<string, unknown>) => Promise<unknown>;
  formatState: (st: State) => string;
  origin?: () => string;
}

/** `entity_id` / `device_id` / `area_id` of a HA `target` merged into service data (lists joined, duplicates dropped). */
export function mergeTarget(data: Record<string, unknown> | undefined, target: HassTarget | undefined): Record<string, unknown> {
  const out: Record<string, unknown> = { ...(data ?? {}) };
  if (!target) return out;
  for (const key of ["entity_id", "device_id", "area_id"] as const) {
    const add = target[key];
    if (add === undefined || add === null) continue;
    const list = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : v === undefined || v === null || v === "" ? [] : [String(v)]);
    const merged = [...new Set([...list(out[key]), ...list(add)])];
    out[key] = merged.length === 1 ? merged[0] : merged;
  }
  return out;
}

const SERVICE_PART = /^[a-z0-9_]+$/;

function labelsOf(e: EntityEntry): string[] {
  const l = (e as unknown as { labels?: unknown }).labels;
  return Array.isArray(l) ? l.map(String) : [];
}

export function buildHass(d: HassDeps): Hass {
  const canSee = d.canSee ?? (() => true);
  const states: Record<string, State> = {};
  for (const st of d.states()) if (canSee(st.entity_id)) states[st.entity_id] = st;
  const u = d.user();
  const role = roleOf(u);
  const admin = role === "owner" || role === "admin";
  const entities: Record<string, HassEntityEntry> = {};
  const usedDevices = new Set<string>();
  const usedAreas = new Set<string>();
  for (const e of d.entities()) {
    if (!(e.entity_id in states)) continue;
    entities[e.entity_id] = {
      entity_id: e.entity_id,
      name: e.name,
      icon: e.icon,
      area_id: e.area_id,
      device_id: e.device_id,
      platform: e.platform,
      hidden: e.hidden,
      labels: labelsOf(e),
    };
    if (e.device_id) usedDevices.add(e.device_id);
    if (e.area_id) usedAreas.add(e.area_id);
  }
  const devices: Record<string, HassDevice> = {};
  for (const dev of d.devices()) {
    if (!admin && !usedDevices.has(dev.id)) continue;
    devices[dev.id] = { id: dev.id, name: dev.name, name_by_user: null, manufacturer: dev.manufacturer, model: dev.model, sw_version: dev.sw_version, area_id: dev.area_id };
    if (dev.area_id && usedDevices.has(dev.id)) usedAreas.add(dev.area_id);
  }
  const areas: Record<string, HassArea> = {};
  for (const a of d.areas()) {
    if (!admin && !usedAreas.has(a.id)) continue;
    areas[a.id] = { area_id: a.id, name: a.name, icon: a.icon, floor_id: a.floor === null || a.floor === undefined ? null : String(a.floor) };
  }
  const language = d.language();
  const dark = d.darkMode();
  const components = [...new Set(Object.keys(states).map((id) => id.split(".")[0]))].sort();
  return {
    states,
    entities,
    devices,
    areas,
    user: u ? { id: u.id, name: u.name || u.username, is_admin: admin, is_owner: role === "owner" } : null,
    language,
    locale: { language, number_format: "language", time_format: "language", date_format: "language", first_weekday: "language" },
    themes: { darkMode: dark, theme: "default" },
    selectedTheme: null,
    config: { components, version: d.version?.() ?? "", unit_system: {} },
    callService: (domain, service, data, target) => {
      if (!SERVICE_PART.test(String(domain)) || !SERVICE_PART.test(String(service))) return Promise.reject(new Error(`invalid service ${domain}.${service}`));
      return d.callService(domain, service, mergeTarget(data, target));
    },
    callWS: <T = unknown>(msg: { type: string; [k: string]: unknown }) => {
      if (!msg || typeof msg.type !== "string" || !msg.type) return Promise.reject(new Error("callWS: a message with a type"));
      const { type, id: _id, ...payload } = msg;
      return d.command(type, payload) as Promise<T>;
    },
    formatEntityState: (stateObj, state) => d.formatState(state === undefined ? stateObj : { ...stateObj, state }),
    localize: () => "",
    hassUrl: (path = "") => (d.origin?.() ?? "") + path,
  };
}

/**
 * Calls `fn` with the latest value at most once per `ms`: the first change goes out at once, later ones are
 * coalesced into one trailing call. `cancel()` drops a pending one.
 */
export function throttleLatest<T>(fn: (v: T) => void, ms: number, timers: { set: (f: () => void, ms: number) => unknown; clear: (h: unknown) => void; now?: () => number } = { set: (f, t) => setTimeout(f, t), clear: (h) => clearTimeout(h as ReturnType<typeof setTimeout>) }) {
  let last = -Infinity;
  let pending: { v: T } | null = null;
  let handle: unknown = null;
  const now = timers.now ?? (() => Date.now());
  const flush = () => {
    handle = null;
    if (!pending) return;
    const v = pending.v;
    pending = null;
    last = now();
    fn(v);
  };
  return {
    push(v: T) {
      pending = { v };
      if (handle !== null) return;
      const wait = last + ms - now();
      if (wait <= 0) flush();
      else handle = timers.set(flush, wait);
    },
    cancel() {
      if (handle !== null) timers.clear(handle);
      handle = null;
      pending = null;
    },
  };
}

/** Whether the page asked to skip custom cards (`?safe=1` in the query or in the hash route). */
export function safeRequested(href: string): boolean {
  try {
    const u = new URL(href);
    const hashQuery = u.hash.includes("?") ? u.hash.slice(u.hash.indexOf("?") + 1) : "";
    const on = (v: string | null) => v !== null && v !== "0" && v !== "false";
    return on(u.searchParams.get("safe")) || on(new URLSearchParams(hashQuery).get("safe"));
  } catch {
    return false;
  }
}

/** A custom card config's element tag (`custom:my-card` → `my-card`), or null when the type is not a valid one. */
export function customTag(type: unknown): string | null {
  if (typeof type !== "string" || !type.startsWith("custom:")) return null;
  const tag = type.slice(7);
  return /^[a-z][a-z0-9._-]*-[a-z0-9._-]*$/.test(tag) && tag.length <= 100 ? tag : null;
}
