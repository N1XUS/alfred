// The one place for date / number formatting. Instants (ISO strings, ms, Date) are shown in the house time zone
// (config.time_zone), not the browser's: via the remote relay the two can differ. Locale: the browser's (undefined).
import { signal } from "@rivetjs/reactivity";
import { config } from "../api/store.ts";
import type { State } from "../api/types.ts";

/** The house's IANA time zone; undefined (the browser's) until config loads. */
export function houseTimeZone(): string | undefined {
  return config()?.time_zone || undefined;
}

const formatters = new Map<string, Intl.DateTimeFormat>();

/** Cached `Intl.DateTimeFormat` (an unknown zone falls back to the browser's). */
function dtf(opts: Intl.DateTimeFormatOptions, timeZone: string | undefined): Intl.DateTimeFormat {
  const key = `${timeZone ?? ""}|${JSON.stringify(opts)}`;
  let f = formatters.get(key);
  if (!f) {
    try {
      f = new Intl.DateTimeFormat(undefined, { ...opts, timeZone });
    } catch {
      f = new Intl.DateTimeFormat(undefined, opts);
    }
    formatters.set(key, f);
  }
  return f;
}

function toTime(v: string | number | Date): number {
  return typeof v === "number" ? v : typeof v === "string" ? Date.parse(v) : v.getTime();
}

/** An instant in the house time zone with the given fields; the input itself when unparsable. */
export function formatInstant(v: string | number | Date, opts: Intl.DateTimeFormatOptions): string {
  const t = toTime(v);
  return Number.isNaN(t) ? String(v) : dtf(opts, houseTimeZone()).format(t);
}

/** A calendar date built from local fields (`new Date(y, m, d)`, a picked day): formatted without a zone shift. */
export function formatCalendarDate(d: Date, opts: Intl.DateTimeFormatOptions): string {
  return dtf(opts, undefined).format(d);
}

/** `YYYY-MM-DD` of an instant in the house time zone ("" when unparsable). */
export function houseDay(v: string | number | Date): string {
  const t = toTime(v);
  if (Number.isNaN(t)) return "";
  const parts = dtf({ year: "numeric", month: "2-digit", day: "2-digit" }, houseTimeZone()).formatToParts(t);
  const get = (k: string) => parts.find((p) => p.type === k)?.value ?? "";
  return `${get("year")}-${get("month")}-${get("day")}`;
}

/** "Today", "Tomorrow", "Yesterday" or "Monday, 12 Jan" for a `YYYY-MM-DD` day, relative to `ref` in the house zone. */
export function dayLabel(day: string, ref: number = Date.now()): string {
  const d = Date.parse(`${day}T00:00:00Z`);
  if (Number.isNaN(d)) return day;
  const diff = Math.round((d - Date.parse(`${houseDay(ref)}T00:00:00Z`)) / 86_400_000);
  if (diff === 0) return "Today";
  if (diff === 1) return "Tomorrow";
  if (diff === -1) return "Yesterday";
  return dtf({ weekday: "long", day: "numeric", month: "short" }, "UTC").format(d);
}

/** Weekday of an instant in the house zone ("Mon"; `long`: "Monday"). */
export function weekday(v: string | number | Date, style: "short" | "long" = "short"): string {
  return formatInstant(v, { weekday: style });
}

/** "UTC+02:00" for an IANA zone right now ("UTC" for zero offset, "" for an unknown zone). */
export function zoneOffsetLabel(tz: string): string {
  try {
    const part = new Intl.DateTimeFormat("en-US", { timeZone: tz, timeZoneName: "longOffset" })
      .formatToParts(Date.now())
      .find((p) => p.type === "timeZoneName")?.value;
    return part === "GMT" ? "UTC" : (part ?? "").replace("GMT", "UTC");
  } catch {
    return "";
  }
}

/** A whole count with digit grouping ("12,345"). */
export function count(n: number): string {
  return Number.isFinite(n) ? new Intl.NumberFormat(undefined, { maximumFractionDigits: 0 }).format(n) : String(n);
}

/** Ticks every 30 s so relative times stay fresh. */
export const now = signal(Date.now());
if (typeof window !== "undefined") setInterval(() => now.set(Date.now()), 30_000);

export function relativeTime(iso: string | null | undefined, ref = now()): string {
  if (!iso) return "never";
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return iso;
  const diff = Math.round((ref - t) / 1000);
  const abs = Math.abs(diff);
  const fmt = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
  if (abs < 45) return "just now";
  if (abs < 3600) return fmt.format(-Math.round(diff / 60), "minute");
  if (abs < 86400) return fmt.format(-Math.round(diff / 3600), "hour");
  if (abs < 86400 * 30) return fmt.format(-Math.round(diff / 86400), "day");
  return formatInstant(t, { dateStyle: "medium" });
}

export function dateTime(iso: string | null | undefined): string {
  if (!iso) return "–";
  return formatInstant(iso, { dateStyle: "medium", timeStyle: "short" });
}

/** House clock time ("14:05", or "14:05:09" with seconds); "" for no time, the input when unparsable. */
export function timeOnly(iso: string | number | Date | null | undefined, seconds = false): string {
  if (iso === null || iso === undefined || iso === "") return "";
  return formatInstant(iso, { hour: "2-digit", minute: "2-digit", ...(seconds ? { second: "2-digit" } : {}) });
}

export function duration(seconds: number): string {
  const d = Math.floor(seconds / 86400);
  const h = Math.floor((seconds % 86400) / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (d) return `${d}d ${h}h`;
  if (h) return `${h}h ${m}m`;
  return `${m}m`;
}

const DURATION_KEYS = ["days", "hours", "minutes", "seconds", "milliseconds"];

/** Seconds of a Home Assistant duration: a number of seconds, "SS", "HH:MM", "HH:MM:SS",
 *  "N days, HH:MM:SS", or `{days, hours, minutes, seconds, milliseconds}`. null when it is none of these. */
export function parseDuration(v: unknown): number | null {
  if (typeof v === "number") return Number.isFinite(v) ? v : null;
  if (typeof v === "string") {
    if (!v.trim()) return null;
    const m = /^(\d+) days?, (.*)$/.exec(v.trim());
    const parts = (m ? m[2] : v).split(":").map(Number);
    if (parts.length > 3 || parts.some((p) => Number.isNaN(p))) return null;
    const [h, mi, s] = parts.length === 3 ? parts : parts.length === 2 ? [parts[0], parts[1], 0] : [0, 0, parts[0]];
    return (m ? Number(m[1]) : 0) * 86400 + h * 3600 + mi * 60 + s;
  }
  if (v && typeof v === "object" && !Array.isArray(v)) {
    const o = v as Record<string, unknown>;
    if (!Object.keys(o).every((k) => DURATION_KEYS.includes(k))) return null;
    const n = (k: string) => Number(o[k] ?? 0) || 0;
    return n("days") * 86400 + n("hours") * 3600 + n("minutes") * 60 + n("seconds") + n("milliseconds") / 1000;
  }
  return null;
}

/** A duration as `HH:MM:SS` (hours may pass 24); values that are not durations as JSON. */
export function durationText(v: unknown): string {
  const total = parseDuration(v);
  if (total === null) return JSON.stringify(v);
  const p = (x: number) => String(Math.floor(x)).padStart(2, "0");
  return `${p(total / 3600)}:${p((total % 3600) / 60)}:${p(total % 60)}`;
}

/** Clock-style length: 75 → "1:15", 3725 → "1:02:05". Fractions round down; negatives show 0:00. */
export function mmss(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}

/** Money with a unit such as "€", "€/kWh", "kr" or "SEK": "€3.30", "12.00 kr". A one-character
 *  symbol goes in front, anything else after; "/kWh"-style suffixes are dropped. */
export function money(value: number, unit = "€", digits = 2): string {
  const cur = unit.split("/")[0]!.trim() || "€";
  const n = new Intl.NumberFormat(undefined, { minimumFractionDigits: digits, maximumFractionDigits: digits }).format(value);
  return cur.length === 1 && !/\p{L}/u.test(cur) ? `${cur}${n}` : `${n} ${cur}`;
}

export function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 && i ? 1 : 0)} ${units[i]}`;
}

export function isNumeric(value: string): boolean {
  return value.trim() !== "" && Number.isFinite(Number(value));
}

export function formatNumber(value: string | number, maxFrac = 1): string {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return String(value);
  return new Intl.NumberFormat(undefined, {
    maximumFractionDigits: maxFrac,
  }).format(n);
}

const BINARY_LABELS: Record<string, [string, string]> = {
  door: ["Open", "Closed"],
  window: ["Open", "Closed"],
  garage_door: ["Open", "Closed"],
  opening: ["Open", "Closed"],
  motion: ["Detected", "Clear"],
  occupancy: ["Detected", "Clear"],
  presence: ["Home", "Away"],
  moisture: ["Wet", "Dry"],
  smoke: ["Detected", "Clear"],
  gas: ["Detected", "Clear"],
  lock: ["Unlocked", "Locked"],
  battery: ["Low", "Normal"],
  connectivity: ["Connected", "Disconnected"],
  plug: ["Plugged in", "Unplugged"],
  power: ["Power", "No power"],
  problem: ["Problem", "OK"],
  vibration: ["Detected", "Clear"],
};

/** Human-readable state of an entity (with unit for numeric sensors). */
export function formatState(st: State | undefined): string {
  if (!st) return "–";
  const s = st.state;
  if (s === "unavailable") return "Unavailable";
  if (s === "unknown") return "Unknown";
  const domain = st.entity_id.split(".")[0];
  const a = st.attributes;
  if (domain === "binary_sensor") {
    const labels = BINARY_LABELS[a.device_class ?? ""];
    if (labels) return s === "on" ? labels[0] : labels[1];
  }
  if (domain === "light" && s === "on" && typeof a.brightness === "number") return `${Math.round((a.brightness / 255) * 100)}%`;
  if (domain === "fan" && s === "on" && typeof a.percentage === "number") return `${a.percentage}%`;
  if (domain === "cover" && typeof a.current_position === "number" && s === "open") return `Open · ${a.current_position}%`;
  if (domain === "climate") {
    const mode = s === "heat_cool" ? "Heat/Cool" : s === "fan_only" ? "Fan" : cap(s.replace(/_/g, " "));
    const target = a.temperature ?? a.target_temperature;
    if (target !== undefined && target !== null) return `${mode} · ${formatNumber(target)}°`;
    if (typeof a.target_temp_low === "number" && typeof a.target_temp_high === "number")
      return `${mode} · ${formatNumber(a.target_temp_low)}–${formatNumber(a.target_temp_high)}°`;
    return mode;
  }
  if (domain === "todo" && isNumeric(s)) return s === "0" ? "All done" : `${s} to do`;
  if (domain === "update") return s === "on" ? `Update ${a.latest_version ?? ""} available` : "Up to date";
  if (domain === "button" || domain === "scene") return s && s !== "unknown" ? `Last ${relativeTime(s)}` : "Never";
  if (domain === "event") return `${cap(String(a.event_type ?? "Event").replace(/_/g, " "))} ${relativeTime(s)}`;
  if (domain === "image") return `Updated ${relativeTime(s)}`;
  if (domain === "notify") return `Last sent ${relativeTime(s)}`;
  if (isNumeric(s)) {
    const unit = a.unit_of_measurement;
    // Energy prices need cents and tenths of cents.
    const frac = typeof unit === "string" && /\/(kWh|MWh)$/.test(unit) ? 3 : 1;
    return unit ? `${formatNumber(s, frac)} ${unit}` : formatNumber(s, frac);
  }
  return cap(s.replace(/_/g, " "));
}

export function cap(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** Whether the entity is in its "active" state (drives tile highlighting). */
export function isActive(st: State | undefined): boolean {
  if (!st) return false;
  const s = st.state;
  const domain = st.entity_id.split(".")[0];
  switch (domain) {
    case "lock":
      return s === "unlocked" || s === "open";
    case "cover":
      return s === "open" || s === "opening";
    case "climate":
      return s !== "off";
    case "media_player":
      return s === "playing" || s === "on";
    case "person":
    case "device_tracker":
      return s === "home";
    case "alarm_control_panel":
      return s.startsWith("armed") || s === "triggered" || s === "pending" || s === "arming";
    case "timer":
      return s === "active";
    default:
      return s === "on" || s === "open" || s === "home" || s === "playing";
  }
}
