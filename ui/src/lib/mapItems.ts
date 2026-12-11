// What the Map panel and map cards draw, from the states the user can see (the hub filters them by role / scope):
// zones (`zone.*`), people (`person.*`) and device trackers with GPS. A tracker a visible person follows is shown as
// that person, not twice. Pure: `npm test` (mapItems.test.ts).
import type { State } from "../api/types.ts";

export interface ZoneItem {
  entityId: string;
  /** Stored zone id (`attributes.id`; none for `zone.home`). */
  id: string | null;
  name: string;
  lat: number;
  lon: number;
  radius: number;
  passive: boolean;
  home: boolean;
  icon?: string;
}

export interface PersonItem {
  entityId: string;
  name: string;
  /** Raw state: `home`, `not_home`, a zone name, `unknown`… */
  state: string;
  lat: number | null;
  lon: number | null;
  accuracy: number | null;
  lastUpdated: string;
  kind: "person" | "tracker";
}

const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : typeof v === "string" && v.trim() !== "" && Number.isFinite(Number(v)) ? Number(v) : null);

function nameOf(s: State): string {
  const n = s.attributes.friendly_name;
  return typeof n === "string" && n.trim() ? n : s.entity_id.split(".")[1].replace(/_/g, " ");
}

export function zonesOf(states: State[]): ZoneItem[] {
  const out: ZoneItem[] = [];
  for (const s of states) {
    if (!s.entity_id.startsWith("zone.")) continue;
    const lat = num(s.attributes.latitude);
    const lon = num(s.attributes.longitude);
    if (lat === null || lon === null) continue;
    const home = s.entity_id === "zone.home";
    out.push({
      entityId: s.entity_id,
      id: typeof s.attributes.id === "string" ? s.attributes.id : null,
      name: nameOf(s),
      lat,
      lon,
      radius: num(s.attributes.radius) ?? 100,
      passive: s.attributes.passive === true,
      home,
      icon: typeof s.attributes.icon === "string" ? s.attributes.icon : undefined,
    });
  }
  return out.sort((a, b) => Number(b.home) - Number(a.home) || a.name.localeCompare(b.name));
}

/**
 * People and trackers (`only`: limit to these entity ids, e.g. a map card's list). Trackers followed by a listed
 * person are left out; trackers without GPS are kept only when `only` names them.
 */
export function peopleOf(states: State[], only?: string[]): PersonItem[] {
  const want = only?.length ? new Set(only) : null;
  const persons = states.filter((s) => s.entity_id.startsWith("person.") && (!want || want.has(s.entity_id)));
  const followed = new Set<string>();
  for (const p of persons) {
    const list = p.attributes.device_trackers;
    if (Array.isArray(list)) for (const t of list) if (typeof t === "string") followed.add(t);
    if (typeof p.attributes.source === "string") followed.add(p.attributes.source);
  }
  const item = (s: State, kind: PersonItem["kind"]): PersonItem => {
    const lat = num(s.attributes.latitude);
    const lon = num(s.attributes.longitude);
    const ok = lat !== null && lon !== null && Math.abs(lat) <= 90 && Math.abs(lon) <= 180;
    return {
      entityId: s.entity_id,
      name: nameOf(s),
      state: s.state,
      lat: ok ? lat : null,
      lon: ok ? lon : null,
      accuracy: ok ? num(s.attributes.gps_accuracy) : null,
      lastUpdated: s.last_updated ?? s.last_changed,
      kind,
    };
  };
  const out = persons.map((p) => item(p, "person"));
  for (const s of states) {
    if (!s.entity_id.startsWith("device_tracker.") || followed.has(s.entity_id)) continue;
    if (want && !want.has(s.entity_id)) continue;
    const it = item(s, "tracker");
    if (it.lat === null && !want) continue;
    out.push(it);
  }
  return out.sort((a, b) => Number(b.kind === "person") - Number(a.kind === "person") || a.name.localeCompare(b.name));
}

/** One or two letters for a marker. */
export function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (!parts.length) return "?";
  const first = [...parts[0]][0] ?? "";
  const second = parts.length > 1 ? ([...parts[parts.length - 1]][0] ?? "") : "";
  return (first + second).toUpperCase();
}
