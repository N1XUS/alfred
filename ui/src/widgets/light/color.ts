// i18n: strict
// Color math for lights: HSV (V = 100 %) to / from RGB, Kelvin to approximate RGB for previews.
import type { State } from "../../api/types.ts";
import { num } from "../caps.ts";

export type HS = [number, number];
export type RGB = [number, number, number];

export function hsToRgb([h, s]: HS): RGB {
  const sat = Math.max(0, Math.min(100, s)) / 100;
  const f = (n: number) => {
    const k = (n + h / 60) % 6;
    return Math.round(255 * (1 - sat * Math.max(0, Math.min(k, 4 - k, 1))));
  };
  return [f(5), f(3), f(1)];
}

export function rgbToHs([r, g, b]: RGB): HS {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  let h = 0;
  if (d) {
    if (max === r) h = ((g - b) / d) % 6;
    else if (max === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
    h *= 60;
    if (h < 0) h += 360;
  }
  return [Math.round(h), max ? Math.round((d / max) * 100) : 0];
}

function hexToRgb(hex: string): RGB | null {
  const m = /^#?([0-9a-f]{6}|[0-9a-f]{3})$/i.exec(hex.trim());
  if (!m) return null;
  const x = m[1].length === 3 ? m[1].replace(/./g, (c) => c + c) : m[1];
  return [parseInt(x.slice(0, 2), 16), parseInt(x.slice(2, 4), 16), parseInt(x.slice(4, 6), 16)];
}

export const rgbHex = (c: RGB) => "#" + c.map((v) => v.toString(16).padStart(2, "0")).join("");
export const rgbCss = (c: RGB) => `rgb(${c[0]} ${c[1]} ${c[2]})`;

/** Tanner Helland's Kelvin approximation (1000 to 40000 K). */
export function kelvinToRgb(k: number): RGB {
  const t = k / 100;
  const clamp = (v: number) => Math.round(Math.max(0, Math.min(255, v)));
  const r = t <= 66 ? 255 : 329.698727446 * Math.pow(t - 60, -0.1332047592);
  const g = t <= 66 ? 99.4708025861 * Math.log(t) - 161.1195681661 : 288.1221695283 * Math.pow(t - 60, -0.0755148492);
  const b = t >= 66 ? 255 : t <= 19 ? 0 : 138.5177312231 * Math.log(t - 10) - 305.0447927307;
  return [clamp(r), clamp(g), clamp(b)];
}

/** Current color of a light as HS, from hs_color or rgb_color. */
export function lightHs(st: State | undefined): HS | undefined {
  const a = st?.attributes;
  if (!a) return undefined;
  if (Array.isArray(a.hs_color) && a.hs_color.length >= 2) return [Number(a.hs_color[0]) || 0, Number(a.hs_color[1]) || 0];
  if (Array.isArray(a.rgb_color) && a.rgb_color.length >= 3) return rgbToHs(a.rgb_color as RGB);
  return undefined;
}

/** CSS color of the light as it looks now (color, white temperature or plain warm white). */
export function lightCss(st: State | undefined): string {
  if (!st || st.state !== "on") return "var(--color-muted)";
  const mode = String(st.attributes.color_mode ?? "");
  const k = num(st.attributes.color_temp_kelvin);
  if ((mode === "color_temp" || !lightHs(st)) && k) return rgbCss(kelvinToRgb(k));
  const hs = lightHs(st);
  return hs ? rgbCss(hsToRgb(hs)) : "#ffcf7a";
}

const DEFAULT_FAVORITES = ["#ff3b30", "#ff9500", "#ffcc00", "#34c759", "#00c7be", "#007aff", "#5856d6", "#af52de", "#ff2d55", "#ffffff"];

export function favoritesFrom(v: unknown): RGB[] {
  const list = Array.isArray(v) ? v.map(String) : typeof v === "string" && v.trim() ? v.split(/[\s,;]+/) : DEFAULT_FAVORITES;
  const out = list.map(hexToRgb).filter((c): c is RGB => !!c);
  return out.length ? out.slice(0, 16) : DEFAULT_FAVORITES.map((x) => hexToRgb(x)!);
}
