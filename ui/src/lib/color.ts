// Colour math for themes (docs/themes.md): sRGB ⇄ OKLCH, WCAG contrast, and accent shades that pass
// WCAG AA (4.5:1) for text on the accent and for accent-coloured text on the surfaces. Pure functions.

/** sRGB, channels 0…1 (gamma-encoded). */
export interface Rgb {
  r: number;
  g: number;
  b: number;
}
/** OKLCH: L 0…1, C ≥ 0, h in degrees. */
export interface Oklch {
  l: number;
  c: number;
  h: number;
}

/** WCAG AA for normal text. */
export const AA = 4.5;

const clamp01 = (x: number) => Math.min(1, Math.max(0, x));
const toLinear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const toGamma = (c: number) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);

/** `#rgb` / `#rrggbb` (alpha ignored) → sRGB, or null. */
export function parseHex(hex: string): Rgb | null {
  const m = /^#([0-9a-f]{3,8})$/i.exec(hex.trim());
  if (!m) return null;
  let h = m[1];
  if (h.length === 3 || h.length === 4) h = [...h.slice(0, 3)].map((c) => c + c).join("");
  else if (h.length === 6 || h.length === 8) h = h.slice(0, 6);
  else return null;
  const n = parseInt(h, 16);
  return { r: ((n >> 16) & 255) / 255, g: ((n >> 8) & 255) / 255, b: (n & 255) / 255 };
}

export function toHex(c: Rgb): string {
  const h = (x: number) =>
    Math.round(clamp01(x) * 255)
      .toString(16)
      .padStart(2, "0");
  return `#${h(c.r)}${h(c.g)}${h(c.b)}`;
}

/** Parses the colour forms themes use most: `#hex`, `oklch(L C H)` (L as 0…1 or %), `rgb(r g b)`. */
export function parseColor(s: string): Rgb | null {
  const v = s.trim().toLowerCase();
  if (v.startsWith("#")) return parseHex(v);
  const m = /^(oklch|rgba?)\(([^)]*)\)$/.exec(v);
  if (!m) return null;
  const parts = m[2].split(/[\s,/]+/).filter(Boolean);
  if (parts.length < 3) return null;
  const num = (p: string, pct: number) => (p.endsWith("%") ? (parseFloat(p) / 100) * pct : parseFloat(p));
  if (m[1] === "oklch") {
    const l = num(parts[0], 1);
    const c = num(parts[1], 0.4);
    const h = parseFloat(parts[2]);
    if (![l, c, h].every(Number.isFinite)) return null;
    return oklchToRgb({ l, c, h });
  }
  const [r, g, b] = parts.slice(0, 3).map((p) => num(p, 255) / 255);
  return [r, g, b].every(Number.isFinite) ? { r: clamp01(r), g: clamp01(g), b: clamp01(b) } : null;
}

/** sRGB → OKLCH. */
export function rgbToOklch(c: Rgb): Oklch {
  const r = toLinear(c.r);
  const g = toLinear(c.g);
  const b = toLinear(c.b);
  const l_ = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m_ = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s_ = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const L = 0.2104542553 * l_ + 0.793617785 * m_ - 0.0040720468 * s_;
  const A = 1.9779984951 * l_ - 2.428592205 * m_ + 0.4505937099 * s_;
  const B = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.808675766 * s_;
  const C = Math.hypot(A, B);
  const h = C < 1e-4 ? 0 : ((Math.atan2(B, A) * 180) / Math.PI + 360) % 360;
  return { l: L, c: C, h };
}

/** OKLCH → sRGB, unclamped (channels outside 0…1 = out of gamut). */
function oklchToRgbRaw(o: Oklch): Rgb {
  const a = o.c * Math.cos((o.h * Math.PI) / 180);
  const b = o.c * Math.sin((o.h * Math.PI) / 180);
  const l_ = o.l + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = o.l - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = o.l - 0.0894841775 * a - 1.291485548 * b;
  const l = l_ ** 3;
  const m = m_ ** 3;
  const s = s_ ** 3;
  return {
    r: toGamma(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    g: toGamma(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    b: toGamma(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
  };
}

const inGamut = (c: Rgb) => [c.r, c.g, c.b].every((x) => x >= -1e-4 && x <= 1 + 1e-4);

/** OKLCH → sRGB; out-of-gamut colours keep L and h and lose chroma until they fit. */
export function oklchToRgb(o: Oklch): Rgb {
  const l = clamp01(o.l);
  let rgb = oklchToRgbRaw({ ...o, l });
  if (!inGamut(rgb)) {
    let lo = 0;
    let hi = o.c;
    for (let i = 0; i < 24; i++) {
      const mid = (lo + hi) / 2;
      if (inGamut(oklchToRgbRaw({ l, c: mid, h: o.h }))) lo = mid;
      else hi = mid;
    }
    rgb = oklchToRgbRaw({ l, c: lo, h: o.h });
  }
  return { r: clamp01(rgb.r), g: clamp01(rgb.g), b: clamp01(rgb.b) };
}

/** WCAG relative luminance. */
export function luminance(c: Rgb): number {
  return 0.2126 * toLinear(c.r) + 0.7152 * toLinear(c.g) + 0.0722 * toLinear(c.b);
}

/** WCAG contrast ratio (1…21). */
export function contrast(a: Rgb, b: Rgb): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** `a` blended over `b` (`t` = share of `a`), in sRGB: what `color-mix(… a t%, b)` looks like closely enough. */
export function mix(a: Rgb, b: Rgb, t: number): Rgb {
  return { r: a.r * t + b.r * (1 - t), g: a.g * t + b.g * (1 - t), b: a.b * t + b.b * (1 - t) };
}

/**
 * The colour closest to `base` in lightness (same hue, chroma kept where the gamut allows) whose
 * contrast against every colour in `against` is at least `min`. `dir` −1 darkens, +1 lightens.
 */
export function ensureContrast(base: Rgb, against: Rgb[], min: number, dir: -1 | 1): Rgb {
  const ok = (c: Rgb) => against.every((x) => contrast(c, x) >= min);
  if (ok(base)) return base;
  const o = rgbToOklch(base);
  for (let l = o.l; l >= 0 && l <= 1; l += dir * 0.005) {
    // Judge the colour as it will be written (#rrggbb), so rounding cannot drop it below `min`.
    const c = parseHex(toHex(oklchToRgb({ ...o, l })))!;
    if (ok(c)) return c;
  }
  return dir < 0 ? { r: 0, g: 0, b: 0 } : { r: 1, g: 1, b: 1 };
}

export interface AccentShades {
  /** Button / selection fill; also used as text and icons on the surfaces. */
  accent: string;
  /** Text and icons on the accent fill. */
  foreground: string;
  /** Focus ring. */
  focus: string;
  /** Text on the soft (tinted) accent background. */
  softForeground: string;
}

/**
 * Accent shades for one mode. `surfaces`: the backgrounds accent text sits on (background, surface …).
 * Light: white text on the accent, the accent darkened until both it and accent text on the surfaces
 * reach AA. Dark: dark text on the accent, the accent lightened likewise.
 */
export function deriveAccent(color: string, dark: boolean, surfaces: Rgb[]): AccentShades | null {
  const base = parseColor(color);
  if (!base || !surfaces.length) return null;
  const hue = rgbToOklch(base);
  const fg = dark ? oklchToRgb({ l: 0.18, c: Math.min(hue.c, 0.03), h: hue.h }) : { r: 1, g: 1, b: 1 };
  const dir = dark ? 1 : -1;
  const accent = ensureContrast(base, [fg, ...surfaces], AA, dir);
  // Soft fill: the accent at ~15 % over the main surface; its text must still read.
  const softBg = mix(accent, surfaces[0], 0.15);
  const soft = ensureContrast(accent, [softBg, ...surfaces], AA, dir);
  return { accent: toHex(accent), foreground: toHex(fg), focus: toHex(accent), softForeground: toHex(soft) };
}
