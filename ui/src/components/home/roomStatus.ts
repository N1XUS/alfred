// Plain-language room status for the room card and the summary line: one honest sentence derived from the heating
// status (zone state, plan forecast, next schedule change) and Wi-Fi sensing occupancy. No invented numbers: when the
// plan has no forecast the line says what the zone is doing, not when it will be done.
import { fmtTemp, type HeatingStatus } from "../../api/heating.ts";
import { domainOf } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import type { RoomLive } from "../house/live.ts";
import { timeOnly } from "../../lib/format.ts";

export type StatusTone = "heat" | "cool" | "warn" | "calm" | "muted";
export interface RoomStatus {
  text: string;
  tone: StatusTone;
}

/** "25 min" / "3 h" / "2 d" since an ISO time (null when unknown or in the future). */
export function since(iso: string | null | undefined, now: number): string | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  if (!Number.isFinite(t) || t > now + 60_000) return null;
  const min = Math.max(1, Math.round((now - t) / 60_000));
  if (min < 60) return `${min} min`;
  const h = Math.round(min / 60);
  return h < 48 ? `${h} h` : `${Math.round(h / 24)} d`;
}

/** When the plan expects the zone to reach its target (first forecast step at / above target), else null. */
export function reachesAt(h: HeatingStatus | null, zoneId: string, target: number, now: number): string | null {
  const plan = h?.plan;
  const z = plan?.zones.find((x) => x.id === zoneId);
  if (!plan || !z) return null;
  for (let i = 0; i < z.operative.length && i < plan.times.length; i++) {
    const at = Date.parse(plan.times[i]!);
    if (!Number.isFinite(at) || at + 30 * 60_000 < now) continue;
    if (z.operative[i]! >= target - 0.05) return timeOnly(new Date(Math.max(at, now)).toISOString());
  }
  return null;
}

export function roomStatus(live: RoomLive | undefined, h: HeatingStatus | null, now: number): RoomStatus | null {
  if (!live) return null;
  const z = live.zone;
  const empty = live.occupied === false ? since(live.occupiedSince, now) : null;
  if (z) {
    const target = z.target;
    if (live.action === "off") return { text: "Heating off", tone: "muted" };
    if (live.windowOpen) return { text: "Window open — heating paused", tone: "warn" };
    if (live.action === "heating") {
      const eta = live.felt != null && live.felt >= target - 0.05 ? null : reachesAt(h, z.id, target, now);
      return { text: eta ? `Heating · reaches ${fmtTemp(target)} by ${eta}` : `Heating to ${fmtTemp(target)}`, tone: "heat" };
    }
    if (live.action === "cooling") return { text: `Cooling to ${fmtTemp(target)}`, tone: "cool" };
    if (z.state === "away") return { text: `Away · holding ${fmtTemp(target)}`, tone: "calm" };
    const next = z.next_change && Date.parse(z.next_change.at) - now < 12 * 3600_000 ? ` · ${fmtTemp(z.next_change.temperature)} at ${timeOnly(z.next_change.at)}` : "";
    if (empty) return { text: `Empty for ${empty} · holding ${fmtTemp(target)}`, tone: "calm" };
    return { text: `Comfortable · ${fmtTemp(target)} target${next}`, tone: "calm" };
  }
  if (live.action === "heating") return { text: "Heating", tone: "heat" };
  if (live.action === "cooling") return { text: "Cooling", tone: "cool" };
  if (empty) return { text: `Empty for ${empty}`, tone: "muted" };
  if (live.occupied) return { text: "Someone is here", tone: "calm" };
  return null;
}

// ---------- devices of a room ----------

export type DeviceGroup = "Lights" | "Climate" | "Doors & windows" | "Media" | "Sensors" | "Other";
const ORDER: DeviceGroup[] = ["Lights", "Climate", "Doors & windows", "Media", "Sensors", "Other"];

export function deviceGroup(id: string, st: State | undefined): DeviceGroup {
  const d = domainOf(id);
  const dc = String(st?.attributes.device_class ?? "");
  if (d === "light") return "Lights";
  if (d === "climate" || d === "water_heater" || d === "fan" || d === "humidifier") return "Climate";
  if (d === "cover" || d === "lock" || (d === "binary_sensor" && /door|window|opening|garage/.test(`${dc} ${id}`))) return "Doors & windows";
  if (d === "media_player" || d === "remote" || d === "camera") return "Media";
  if (d === "sensor" || d === "binary_sensor") return "Sensors";
  return "Other";
}

export function groupDevices(ids: string[], state: (id: string) => State | undefined): { group: DeviceGroup; ids: string[] }[] {
  const by = new Map<DeviceGroup, string[]>();
  for (const id of ids) {
    const g = deviceGroup(id, state(id));
    const l = by.get(g);
    if (l) l.push(id);
    else by.set(g, [id]);
  }
  return ORDER.filter((g) => by.has(g)).map((g) => ({ group: g, ids: by.get(g)! }));
}

/** "Living Radiator Shelf Temperature" in "Living + Kitchen" → "Radiator shelf temperature". */
export function stripRoom(name: string, ...roomNames: (string | null | undefined)[]): string {
  let out = name.trim();
  const words = new Set<string>();
  for (const r of roomNames) {
    if (!r) continue;
    const lower = r.toLowerCase();
    if (out.toLowerCase().startsWith(`${lower} `)) out = out.slice(r.length).trim();
    for (const w of lower.split(/[^a-z0-9]+/)) if (w.length > 2) words.add(w);
  }
  // first word repeats the room ("Living …" in "Living + Kitchen", "Bathroom …" in "Bathroom")
  const first = out.split(/\s+/)[0]?.toLowerCase() ?? "";
  if (words.has(first) && out.split(/\s+/).length > 1) out = out.slice(first.length).trim();
  return out ? out.charAt(0).toUpperCase() + out.slice(1) : name;
}
