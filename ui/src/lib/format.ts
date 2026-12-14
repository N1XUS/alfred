// The one place for date / number formatting (docs/i18n.md). Instants (ISO strings, ms, Date) are shown in the house
// time zone (config.time_zone), not the browser's: via the remote relay the two can differ. Locale: the active UI
// language (`locale()` from lib/i18n.ts), so every helper here re-renders on a language switch. Pure apart from the
// time-zone source, which api/store.ts sets (keeps this module free of app state for `node --test`).
import { signal } from "@rivetjs/reactivity";
import type { State } from "../api/types.ts";
import { locale, registerFormatter, t } from "./i18n.ts";

let zoneSource: () => string | undefined = () => undefined;
/** Where the house time zone comes from (api/store.ts: `config().time_zone`). */
export function setTimeZoneSource(fn: () => string | undefined): void {
  zoneSource = fn;
}

/** The house's IANA time zone; undefined (the browser's) until config loads. */
export function houseTimeZone(): string | undefined {
  return zoneSource() || undefined;
}

const formatters = new Map<string, Intl.DateTimeFormat>();

/** Cached `Intl.DateTimeFormat` in the active locale (an unknown zone falls back to the browser's). */
function dtf(opts: Intl.DateTimeFormatOptions, timeZone: string | undefined): Intl.DateTimeFormat {
  const loc = locale();
  const key = `${loc}|${timeZone ?? ""}|${JSON.stringify(opts)}`;
  let f = formatters.get(key);
  if (!f) {
    try {
      f = new Intl.DateTimeFormat(loc, { ...opts, timeZone });
    } catch {
      f = new Intl.DateTimeFormat(loc, opts);
    }
    formatters.set(key, f);
  }
  return f;
}

const numberFormats = new Map<string, Intl.NumberFormat>();
/** Cached `Intl.NumberFormat` in the active locale. */
function nf(opts: Intl.NumberFormatOptions): Intl.NumberFormat {
  const loc = locale();
  const key = `${loc}|${JSON.stringify(opts)}`;
  let f = numberFormats.get(key);
  if (!f) {
    f = new Intl.NumberFormat(loc, opts);
    numberFormats.set(key, f);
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
  if (diff === 0) return t("common.time.today");
  if (diff === 1) return t("common.time.tomorrow");
  if (diff === -1) return t("common.time.yesterday");
  return dtf({ weekday: "long", day: "numeric", month: "short" }, "UTC").format(d);
}

/** Weekday of an instant in the house zone ("Mon"; `long`: "Monday"). */
export function weekday(v: string | number | Date, style: "short" | "long" = "short"): string {
  return formatInstant(v, { weekday: style });
}

/** "UTC+02:00" for an IANA zone right now ("UTC" for zero offset, "" for an unknown zone). */
export function zoneOffsetLabel(tz: string): string {
  try {
    // Fixed en-US: the label is the technical "UTC±hh:mm" form in every language.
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
  return Number.isFinite(n) ? nf({ maximumFractionDigits: 0 }).format(n) : String(n);
}

const clock = signal(Date.now());
let clockStarted = false;
let clockTimer: ReturnType<typeof setInterval> | undefined;
const tick = () => clock.set(Date.now());

/** Start the 30 s clock on first use (browser only); it pauses while the tab is hidden and catches up on return. */
function startClock(): void {
  if (clockStarted || typeof document === "undefined") return;
  clockStarted = true;
  const sync = () => {
    if (document.hidden) {
      clearInterval(clockTimer);
      clockTimer = undefined;
    } else if (clockTimer === undefined) {
      tick();
      clockTimer = setInterval(tick, 30_000);
    }
  };
  document.addEventListener("visibilitychange", sync);
  // Not synchronously: the first read may happen inside a computed, which must not write a signal.
  queueMicrotask(sync);
}

/** Current time (ms), reactive: ticks every 30 s so relative times stay fresh. */
export function now(): number {
  startClock();
  return clock();
}

const relativeFormats = new Map<string, Intl.RelativeTimeFormat>();

export function relativeTime(iso: string | null | undefined, ref = now()): string {
  if (!iso) return t("common.time.never");
  const at = Date.parse(iso);
  if (Number.isNaN(at)) return iso;
  const diff = Math.round((ref - at) / 1000);
  const abs = Math.abs(diff);
  const loc = locale();
  let fmt = relativeFormats.get(loc);
  if (!fmt) {
    fmt = new Intl.RelativeTimeFormat(loc, { numeric: "auto" });
    relativeFormats.set(loc, fmt);
  }
  if (abs < 45) return t("common.time.just_now");
  if (abs < 3600) return fmt.format(-Math.round(diff / 60), "minute");
  if (abs < 86400) return fmt.format(-Math.round(diff / 3600), "hour");
  if (abs < 86400 * 30) return fmt.format(-Math.round(diff / 86400), "day");
  return formatInstant(at, { dateStyle: "medium" });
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
  if (d) return t("common.duration.dh", { d, h });
  if (h) return t("common.duration.hm", { h, m });
  return t("common.duration.m", { m });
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
  const n = nf({ minimumFractionDigits: digits, maximumFractionDigits: digits }).format(value);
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
  const digits = v < 10 && i ? 1 : 0;
  return `${nf({ minimumFractionDigits: digits, maximumFractionDigits: digits }).format(v)} ${units[i]}`;
}

export function isNumeric(value: string): boolean {
  return value.trim() !== "" && Number.isFinite(Number(value));
}

export function formatNumber(value: string | number, maxFrac = 1): string {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return String(value);
  return nf({ maximumFractionDigits: maxFrac }).format(n);
}

/** Binary sensor device class → [on, off] state keys (`common.state.<key>`). */
const BINARY_LABELS: Record<string, [string, string]> = {
  door: ["open", "closed"],
  window: ["open", "closed"],
  garage_door: ["open", "closed"],
  opening: ["open", "closed"],
  motion: ["detected", "clear"],
  occupancy: ["detected", "clear"],
  presence: ["home", "away"],
  moisture: ["wet", "dry"],
  smoke: ["detected", "clear"],
  gas: ["detected", "clear"],
  lock: ["unlocked", "locked"],
  battery: ["low", "normal"],
  connectivity: ["connected", "disconnected"],
  plug: ["plugged_in", "unplugged"],
  power: ["power", "no_power"],
  problem: ["problem", "ok"],
  vibration: ["detected", "clear"],
};

/** A raw entity state in words: `common.state.<state>` when the catalog has it ("on" → "On"), else prettified. */
export function stateWord(s: string): string {
  const key = `common.state.${s}`;
  const v = t(key);
  return v === key ? cap(s.replace(/_/g, " ")) : v;
}

/** Human-readable state of an entity (with unit for numeric sensors). */
export function formatState(st: State | undefined): string {
  if (!st) return "–";
  const s = st.state;
  if (s === "unavailable") return t("common.state.unavailable");
  if (s === "unknown") return t("common.state.unknown");
  const domain = st.entity_id.split(".")[0];
  const a = st.attributes;
  if (domain === "binary_sensor") {
    const labels = BINARY_LABELS[a.device_class ?? ""];
    if (labels) return t(`common.state.${s === "on" ? labels[0] : labels[1]}`);
  }
  if (domain === "light" && s === "on" && typeof a.brightness === "number") return `${Math.round((a.brightness / 255) * 100)}%`;
  if (domain === "fan" && s === "on" && typeof a.percentage === "number") return `${a.percentage}%`;
  if (domain === "cover" && typeof a.current_position === "number" && s === "open") return t("common.state.open_at", { pct: a.current_position });
  if (domain === "climate") {
    const mode = stateWord(s);
    const target = a.temperature ?? a.target_temperature;
    if (target !== undefined && target !== null) return `${mode} · ${formatNumber(target)}°`;
    if (typeof a.target_temp_low === "number" && typeof a.target_temp_high === "number")
      return `${mode} · ${formatNumber(a.target_temp_low)}–${formatNumber(a.target_temp_high)}°`;
    return mode;
  }
  if (domain === "todo" && isNumeric(s)) return t("common.state.todo", { n: Number(s) });
  if (domain === "update") return s === "on" ? t("common.state.update_available", { version: String(a.latest_version ?? "") }) : t("common.state.up_to_date");
  if (domain === "button" || domain === "scene") return s && s !== "unknown" ? t("common.state.last_pressed", { when: relativeTime(s) }) : t("common.time.never_cap");
  if (domain === "event") return t("common.state.event", { type: a.event_type ? cap(String(a.event_type).replace(/_/g, " ")) : t("common.state.event_default"), when: relativeTime(s) });
  if (domain === "image") return t("common.state.updated", { when: relativeTime(s) });
  if (domain === "notify") return t("common.state.last_sent", { when: relativeTime(s) });
  if (isNumeric(s)) {
    const unit = a.unit_of_measurement;
    // Energy prices need cents and tenths of cents.
    const frac = typeof unit === "string" && /\/(kWh|MWh)$/.test(unit) ? 3 : 1;
    return unit ? `${formatNumber(s, frac)} ${unit}` : formatNumber(s, frac);
  }
  return stateWord(s);
}

// `{x, date|time|datetime|ago}` in catalog messages (lib/i18n.ts).
const instant = (v: unknown) => (typeof v === "number" || typeof v === "string" ? v : String(v ?? ""));
registerFormatter("date", (v) => formatInstant(instant(v), { dateStyle: "medium" }));
registerFormatter("time", (v) => timeOnly(instant(v)));
registerFormatter("datetime", (v) => dateTime(String(v ?? "")));
registerFormatter("ago", (v) => relativeTime(v === null || v === undefined ? null : String(v)));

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
