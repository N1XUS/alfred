import { signal } from "@rivetjs/reactivity";
import type { State } from "../api/types.ts";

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
  return new Date(t).toLocaleDateString();
}

export function dateTime(iso: string | null | undefined): string {
  if (!iso) return "–";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

export function timeOnly(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

export function duration(seconds: number): string {
  const d = Math.floor(seconds / 86400);
  const h = Math.floor((seconds % 86400) / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (d) return `${d}d ${h}h`;
  if (h) return `${h}h ${m}m`;
  return `${m}m`;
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

/** ISO string of `hours` ago. */
export function hoursAgo(hours: number): string {
  return new Date(Date.now() - hours * 3600_000).toISOString();
}
