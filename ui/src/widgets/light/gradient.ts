// i18n: strict
// Gradient lights (Hue lightstrips, Play gradient, Festavia …): pure helpers for the gradient editor.
// Attributes: gradient_points_capable (max stops), gradient ([[r,g,b], …] in strip order), gradient_mode, gradient_modes.
// WiZ has no local gradient command: multicolor_effects lists its multi-colour scenes instead.
import type { State } from "../../api/types.ts";
import { num } from "../caps.ts";
import { type RGB, rgbCss } from "./color.ts";

export const MIN_STOPS = 2;

/** Max stops the light takes (0 = not a gradient light). */
export function gradientCapable(st: State | undefined): number {
  const n = num(st?.attributes.gradient_points_capable) ?? 0;
  return n >= MIN_STOPS ? Math.floor(n) : 0;
}

function isRgb(v: unknown): v is RGB {
  return Array.isArray(v) && v.length === 3 && v.every((c) => typeof c === "number" && Number.isFinite(c));
}

/** Current gradient from the `gradient` attribute (empty when the light shows one colour). */
export function gradientOf(st: State | undefined): RGB[] {
  const g = st?.attributes.gradient;
  return Array.isArray(g) ? g.filter(isRgb).map((c) => c.map((v) => Math.max(0, Math.min(255, Math.round(v)))) as RGB) : [];
}

const FALLBACK: RGB[] = [
  [255, 59, 48],
  [255, 149, 0],
  [88, 86, 214],
];

/** Starting stops for the editor: the light's gradient, else its colour + a contrast, else a default pair; within 2..cap. */
export function initialStops(st: State | undefined): RGB[] {
  const cap = Math.max(MIN_STOPS, gradientCapable(st));
  const g = gradientOf(st);
  if (g.length >= MIN_STOPS) return g.slice(0, cap);
  const c = st?.attributes.rgb_color;
  if (isRgb(c)) return [c, FALLBACK[2]];
  return FALLBACK.slice(0, MIN_STOPS);
}

export const canAddStop = (stops: RGB[], cap: number) => stops.length < cap;
export const canRemoveStop = (stops: RGB[]) => stops.length > MIN_STOPS;

/** Add a stop after `at` (default: the end) coloured as the midpoint of its neighbours; no-op at `cap`. */
export function addStop(stops: RGB[], cap: number, at = stops.length - 1): RGB[] {
  if (!canAddStop(stops, cap)) return stops;
  const i = Math.max(0, Math.min(stops.length - 1, at));
  const a = stops[i];
  const b = stops[i + 1] ?? stops[0];
  const mid = a.map((v, k) => Math.round((v + b[k]) / 2)) as RGB;
  return [...stops.slice(0, i + 1), mid, ...stops.slice(i + 1)];
}

/** Remove stop `i`; never below two stops. */
export function removeStop(stops: RGB[], i: number): RGB[] {
  if (!canRemoveStop(stops) || i < 0 || i >= stops.length) return stops;
  return stops.filter((_, k) => k !== i);
}

/** Move stop `i` by `by` (-1 = towards the strip start, +1 = towards its end); clamped to the ends. */
export function moveStop(stops: RGB[], i: number, by: number): RGB[] {
  const j = i + by;
  if (i < 0 || i >= stops.length || j < 0 || j >= stops.length || by === 0) return stops;
  const out = stops.slice();
  const [s] = out.splice(i, 1);
  out.splice(j, 0, s);
  return out;
}

export function setStop(stops: RGB[], i: number, c: RGB): RGB[] {
  return stops.map((s, k) => (k === i ? c : s));
}

/** CSS preview in strip order (first stop = start of the strip). Mirrored mode reflects around the centre. */
export function gradientCss(stops: RGB[], mode?: string): string {
  if (!stops.length) return "transparent";
  const list = mode === "interpolated_palette_mirrored" ? [...stops.slice().reverse(), ...stops.slice(1)] : stops;
  if (mode === "random_pixelated") {
    const w = 100 / list.length;
    return `linear-gradient(to right, ${list.map((c, k) => `${rgbCss(c)} ${(k * w).toFixed(2)}% ${((k + 1) * w).toFixed(2)}%`).join(", ")})`;
  }
  return list.length === 1 ? rgbCss(list[0]) : `linear-gradient(to right, ${list.map(rgbCss).join(", ")})`;
}

/** Gradient modes the light offers (`gradient_modes`), else none (no mode picker). */
export function gradientModes(st: State | undefined): string[] {
  const m = st?.attributes.gradient_modes;
  return Array.isArray(m) ? m.filter((x): x is string => typeof x === "string") : [];
}

/** WiZ: multi-colour scenes (shown where a gradient picker would be). */
export function multicolorEffects(st: State | undefined): string[] {
  const m = st?.attributes.multicolor_effects;
  return Array.isArray(m) ? m.filter((x): x is string => typeof x === "string") : [];
}

/** service data for hue.set_gradient. */
export function gradientServiceData(entityId: string, stops: RGB[], mode?: string | null): Record<string, unknown> {
  const d: Record<string, unknown> = { entity_id: entityId, colors: stops.map((c) => [c[0], c[1], c[2]]) };
  if (mode) d.mode = mode;
  return d;
}
