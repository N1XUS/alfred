// i18n: strict
// What a user's scope lets them see and do, evaluated in the browser for the scope editor's live summary. Pure (no app
// state; unit-tested in scope.test.ts). Mirrors the hub's check in crates/alfred/src/auth/perm.rs: deny wins over every
// allow; `all` / entity patterns (exact id or `domain.*`) / areas (id or name) / floors grant view; cameras and presence
// need an explicit entity match or a sensitive grant; view_only removes control; sensitive actions (unlock, disarm, open a
// garage door…) need a grant, which only members can hold. The hub stays the authority: "view as" asks it.
import type { Role, Scope } from "../api/types.ts";
import { durationPreset } from "./access.ts";
import { t } from "./i18n.ts";

/** An entity as the editor knows it (registry + live state). */
export interface ScopeEntity {
  entity_id: string;
  /** Effective area (own, else the device's). */
  area_id: string | null;
  /** Cover device class (garage / door / gate are sensitive to open). */
  device_class?: string | null;
}

export interface ScopeArea {
  id: string;
  name: string;
  floor?: string | number | null;
}

/** Always sensitive to operate (and the first three to see). */
const SENSITIVE_DOMAINS = ["camera", "person", "device_tracker", "lock", "alarm_control_panel", "siren"];
const VIEW_SENSITIVE_DOMAINS = ["camera", "person", "device_tracker"];
const ENTRY_COVER_CLASSES = ["garage", "door", "gate"];

/** Sensitive grants a member can hold, in plain words (the hub's migration list); `label` / `hint` read while rendering. */
export const SENSITIVE_GRANTS: readonly { domain: string; label: string; hint: string }[] = [
  "lock",
  "alarm_control_panel",
  "cover",
  "valve",
  "siren",
  "camera",
  "person",
  "device_tracker",
].map((domain) => ({
  domain,
  get label() {
    return t(`admin.scope.sensitive.${domain}`);
  },
  get hint() {
    return t(`admin.scope.sensitive.${domain}_hint`);
  },
}));

export function domainOf(id: string): string {
  const i = id.indexOf(".");
  return i < 0 ? id : id.slice(0, i);
}

export const isAdminRole = (r: Role): boolean => r === "owner" || r === "admin";
/** Restricted users and guests: explicit scope only, never sensitive. */
export const isScopedRole = (r: Role): boolean => r === "restricted" || r === "guest";

const clean = (v: string[] | undefined): string[] => [...new Set((v ?? []).map((x) => x.trim()).filter(Boolean))].sort();

/** The scope as the hub stores it for `role`: restricted users and guests never hold `all` or sensitive grants. */
export function normalizeScope(role: Role, s: Scope): Scope {
  const scoped = isScopedRole(role);
  const out: Scope = { all: scoped ? false : !!s.all };
  const lists = { areas: s.areas, floors: s.floors, entities: s.entities, deny: s.deny, view_only: s.view_only, sensitive: scoped ? [] : s.sensitive };
  for (const [k, v] of Object.entries(lists)) {
    const c = clean(v);
    if (c.length) (out as Record<string, unknown>)[k] = c;
  }
  return out;
}

/** A restricted user or guest whose scope grants nothing: they would see nothing at all. */
export function grantsNothing(role: Role, s: Scope | undefined): boolean {
  if (!isScopedRole(role)) return false;
  return !s || (!clean(s.areas).length && !clean(s.floors).length && !clean(s.entities).length);
}

function matcher(list: string[] | undefined, bareDomains: boolean): (id: string) => boolean {
  const ids = new Set<string>();
  const domains = new Set<string>();
  for (const x of clean(list)) {
    if (x.endsWith(".*")) domains.add(x.slice(0, -2));
    else if (bareDomains && !x.includes(".")) domains.add(x);
    else ids.add(x);
  }
  return (id) => ids.has(id) || domains.has(domainOf(id));
}

/** The entity has a sensitive action (unlock, disarm, open the garage, the water main…). */
export function isSensitive(e: ScopeEntity): boolean {
  const d = domainOf(e.entity_id);
  return SENSITIVE_DOMAINS.includes(d) || d === "valve" || (d === "cover" && ENTRY_COVER_CLASSES.includes(String(e.device_class ?? "")));
}

export interface Checker {
  view: (e: ScopeEntity) => boolean;
  /** Ordinary control (on / off, close…). */
  control: (e: ScopeEntity) => boolean;
  /** The entity's sensitive actions. */
  sensitiveControl: (e: ScopeEntity) => boolean;
}

/** Compile `scope` for `role` against the home's areas. */
export function compileScope(role: Role, scope: Scope, areas: readonly ScopeArea[]): Checker {
  if (isAdminRole(role)) return { view: () => true, control: () => true, sensitiveControl: () => true };
  const s = normalizeScope(role, scope);
  const allow = matcher(s.entities, false);
  const deny = matcher(s.deny, false);
  const viewOnly = matcher(s.view_only, false);
  const sensitive = role === "member" ? matcher(s.sensitive, true) : () => false;
  const wantAreas = new Set(s.areas ?? []);
  const floors = new Set(s.floors ?? []);
  const areaIds = new Set<string>();
  for (const a of areas) {
    if (wantAreas.has(a.id) || wantAreas.has(a.name) || (a.floor != null && floors.has(String(a.floor)))) areaIds.add(a.id);
  }
  const view = (e: ScopeEntity): boolean => {
    const id = e.entity_id;
    if (deny(id)) return false;
    if (!(s.all || allow(id) || (e.area_id != null && areaIds.has(e.area_id)))) return false;
    return !VIEW_SENSITIVE_DOMAINS.includes(domainOf(id)) || allow(id) || sensitive(id);
  };
  const operable = (e: ScopeEntity) => view(e) && !viewOnly(e.entity_id);
  return {
    view,
    control: (e) => operable(e) && (!SENSITIVE_DOMAINS.includes(domainOf(e.entity_id)) || sensitive(e.entity_id)),
    sensitiveControl: (e) => isSensitive(e) && operable(e) && sensitive(e.entity_id),
  };
}

export interface ScopeSummary {
  total: number;
  visible: number;
  controllable: number;
  /** Rooms holding at least one visible entity. */
  rooms: number;
  /** Entities whose sensitive actions are allowed (unlock, disarm, open…). */
  sensitive: string[];
}

export function summarizeScope(role: Role, scope: Scope, entities: readonly ScopeEntity[], areas: readonly ScopeArea[]): ScopeSummary {
  const c = compileScope(role, scope, areas);
  const rooms = new Set<string>();
  let visible = 0;
  let controllable = 0;
  const sensitive: string[] = [];
  for (const e of entities) {
    if (!c.view(e)) continue;
    visible++;
    if (e.area_id) rooms.add(e.area_id);
    if (c.control(e)) controllable++;
    if (c.sensitiveControl(e)) sensitive.push(e.entity_id);
  }
  return { total: entities.length, visible, controllable, rooms: rooms.size, sensitive: sensitive.sort() };
}

/** "Can see 23 devices in 2 rooms, can use 20; can unlock / open: none". `name` labels sensitive entities. */
export function summaryText(s: ScopeSummary, name: (id: string) => string = (id) => id): string {
  if (!s.visible) return t("admin.scope.summary.nothing");
  const ctl = s.controllable === s.visible ? "all" : s.controllable ? "some" : "none";
  const shown = s.sensitive.slice(0, 3).map(name).join(", ");
  const sens = !shown ? t("admin.scope.summary.none") : s.sensitive.length > 3 ? t("admin.scope.summary.more", { list: shown, n: s.sensitive.length - 3 }) : shown;
  return t("admin.scope.summary.text", { visible: s.visible, rooms: s.rooms, ctl, controllable: s.controllable, sensitive: sens });
}

/** `domain.*` patterns for the domains among `ids` (picker suggestions). */
export function domainPatterns(ids: readonly string[]): string[] {
  return [...new Set(ids.map(domainOf))].sort().map((d) => `${d}.*`);
}

/** End-date choices for guests and guest links (the hub caps links at 30 days). */
export const EXPIRY_PRESETS: readonly { value: string; label: string; hours: number }[] = [4, 24, 72, 168, 336, 720].map(durationPreset);

/** ISO time `hours` after `now` (ms). */
export function expiryAfter(hours: number, now: number): string {
  return new Date(now + hours * 3600_000).toISOString();
}
