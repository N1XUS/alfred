// i18n: strict
// Threshold rules for value-driven colors/icons (sensor.big_icon), with presets per device class.
import {
  Battery,
  BatteryFull,
  BatteryLow,
  BatteryMedium,
  BatteryWarning,
  Check,
  CircleAlert,
  Cloud,
  Droplet,
  Droplets,
  Flame,
  Gauge,
  Leaf,
  Moon,
  Plug,
  Snowflake,
  Sun,
  SunDim,
  Thermometer,
  TriangleAlert,
  Wind,
  Zap,
} from "lucide";
import type { IconData } from "../../lib/icons.ts";

export interface ThresholdRule {
  /** Applies when value < below; null = otherwise (last rule). */
  below: number | null;
  color: ToneName;
  icon: string;
}

export const TONES = {
  blue: "#3b82f6",
  cyan: "#06b6d4",
  green: "#22c55e",
  yellow: "#eab308",
  orange: "#f97316",
  red: "#ef4444",
  purple: "#a855f7",
  gray: "var(--color-muted)",
} as const;
export type ToneName = keyof typeof TONES;
export const TONE_NAMES = Object.keys(TONES) as ToneName[];

export const RULE_ICONS: Record<string, IconData> = {
  snowflake: Snowflake,
  thermometer: Thermometer,
  flame: Flame,
  droplet: Droplet,
  droplets: Droplets,
  wind: Wind,
  leaf: Leaf,
  cloud: Cloud,
  sun: Sun,
  "sun-dim": SunDim,
  moon: Moon,
  zap: Zap,
  plug: Plug,
  gauge: Gauge,
  battery: Battery,
  "battery-low": BatteryLow,
  "battery-medium": BatteryMedium,
  "battery-full": BatteryFull,
  "battery-warning": BatteryWarning,
  check: Check,
  "circle-alert": CircleAlert,
  "triangle-alert": TriangleAlert,
};
export const RULE_ICON_NAMES = Object.keys(RULE_ICONS);

const r = (below: number | null, color: ToneName, icon: string): ThresholdRule => ({ below, color, icon });

export const PRESETS: Record<string, ThresholdRule[]> = {
  temperature: [r(18, "blue", "snowflake"), r(24, "green", "thermometer"), r(null, "orange", "flame")],
  humidity: [r(30, "orange", "droplet"), r(60, "green", "droplets"), r(null, "blue", "droplets")],
  moisture: [r(20, "orange", "droplet"), r(60, "green", "droplets"), r(null, "blue", "droplets")],
  carbon_dioxide: [r(800, "green", "leaf"), r(1200, "yellow", "cloud"), r(null, "red", "triangle-alert")],
  co2: [r(800, "green", "leaf"), r(1200, "yellow", "cloud"), r(null, "red", "triangle-alert")],
  pm25: [r(12, "green", "leaf"), r(35, "yellow", "wind"), r(null, "red", "triangle-alert")],
  pm10: [r(54, "green", "leaf"), r(154, "yellow", "wind"), r(null, "red", "triangle-alert")],
  battery: [r(15, "red", "battery-warning"), r(40, "orange", "battery-low"), r(80, "green", "battery-medium"), r(null, "green", "battery-full")],
  illuminance: [r(10, "purple", "moon"), r(500, "yellow", "sun-dim"), r(null, "orange", "sun")],
  power: [r(5, "gray", "plug"), r(1000, "green", "zap"), r(null, "orange", "zap")],
};

export function presetFor(deviceClass: string): ThresholdRule[] {
  return PRESETS[deviceClass] ?? [r(null, "blue", "gauge")];
}

/** Valid rules from stored options; falls back to the device-class preset. */
export function rulesFrom(value: unknown, deviceClass: string): ThresholdRule[] {
  if (!Array.isArray(value) || !value.length) return presetFor(deviceClass);
  const rules = value
    .filter((x): x is Record<string, unknown> => !!x && typeof x === "object")
    .map((x) => ({
      below: x.below === null || x.below === undefined || x.below === "" ? null : Number(x.below),
      color: (TONE_NAMES.includes(x.color as ToneName) ? x.color : "blue") as ToneName,
      icon: RULE_ICONS[String(x.icon)] ? String(x.icon) : "gauge",
    }))
    .filter((x) => x.below === null || Number.isFinite(x.below));
  return rules.length ? rules : presetFor(deviceClass);
}

/** First rule whose bound the value is below; the open-ended rule otherwise. */
export function matchRule(rules: ThresholdRule[], value: number | undefined): ThresholdRule {
  const bounded = rules.filter((x) => x.below !== null).sort((a, b) => a.below! - b.below!);
  const open = rules.find((x) => x.below === null) ?? rules[rules.length - 1];
  if (value === undefined) return open;
  return bounded.find((x) => value < x.below!) ?? open;
}
