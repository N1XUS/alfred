// Appearance resolution (docs/themes.md): which theme / accent / mode applies, and the CSS variables
// that makes. Pure functions; lib/theme.ts applies them to the page.
import { deriveAccent, parseColor, type Rgb } from "./color.ts";

export type Mode = "system" | "light" | "dark";
/** A theme / accent / mode choice; a missing field falls through to the next level. */
export interface Appearance {
  theme?: string;
  /** `#rrggbb`; "" = the theme's own accent (explicitly); absent = next level. */
  accent?: string;
  mode?: Mode;
}
export interface Resolved {
  theme: string;
  accent: string | null;
  mode: Mode;
}
/** CSS variables of a theme (names without `--`). */
export type Vars = Record<string, string>;
export interface ThemeDef {
  id: string;
  builtin: boolean;
  light: Vars;
  dark: Vars;
}

export const DEFAULT_THEME = "default";
/** Light is the stock look (the white isometric house); "system" only when someone picks it. */
export const DEFAULT_MODE: Mode = "light";

/** Curated accents (`null` = the theme's own). `rust` is the stock clay colour, pinned. */
export const ACCENTS: { id: string; color: string }[] = [
  { id: "rust", color: "#b2532b" },
  { id: "blue", color: "#2563eb" },
  { id: "teal", color: "#0f8a80" },
  { id: "green", color: "#2f8a3e" },
  { id: "amber", color: "#c77d0a" },
  { id: "rose", color: "#d63864" },
  { id: "violet", color: "#7c4ddb" },
  { id: "graphite", color: "#57606a" },
];

/**
 * Precedence, field by field: this-device override > the user's choice > hub default > built-in.
 * Guests (guest links, kiosk dashboards, guest accounts) see the hub default only.
 */
export function resolveAppearance(o: { device?: Appearance | null; user?: Appearance | null; hub?: Appearance | null; guest?: boolean }): Resolved {
  const levels = (o.guest ? [o.hub] : [o.device, o.user, o.hub]).filter((x): x is Appearance => !!x);
  const pick = <K extends keyof Appearance>(k: K) => levels.find((l) => l[k] != null)?.[k];
  return { theme: pick("theme") ?? DEFAULT_THEME, accent: pick("accent") || null, mode: pick("mode") ?? DEFAULT_MODE };
}

export function isDark(mode: Mode, systemDark: boolean): boolean {
  return mode === "dark" || (mode === "system" && systemDark);
}

/** The stock surfaces (styles.css), for accent contrast when a theme does not set its own. */
const STOCK_SURFACES: Record<"light" | "dark", string[]> = {
  light: ["oklch(0.995 0.002 85)", "oklch(0.985 0.004 85)", "oklch(0.962 0.006 80)"],
  dark: ["oklch(0.2 0.022 268)", "oklch(0.155 0.018 268)", "oklch(0.23 0.024 268)"],
};
const SURFACE_VARS = ["surface", "background", "surface-secondary"] as const;

function surfacesOf(vars: Vars, mode: "light" | "dark"): Rgb[] {
  return SURFACE_VARS.map((k, i) => parseColor(vars[k] ?? "") ?? parseColor(STOCK_SURFACES[mode][i])).filter((c): c is Rgb => !!c);
}

/** Variables of one mode: the theme's overrides plus accent shades derived for that mode. */
export function modeVars(theme: ThemeDef | undefined, accent: string | null, mode: "light" | "dark"): Vars {
  const vars: Vars = { ...(theme?.[mode] ?? {}) };
  if (accent) {
    const s = deriveAccent(accent, mode === "dark", surfacesOf(vars, mode));
    if (s) {
      vars.accent = s.accent;
      vars["accent-foreground"] = s.foreground;
      vars.focus = s.focus;
      vars["accent-soft-foreground"] = s.softForeground;
      vars.link = s.softForeground;
    }
  }
  return vars;
}

/** Both modes' variables for a resolved choice (unknown theme ids fall back to the stock look). */
export function themeVars(themes: ThemeDef[], r: Resolved): { light: Vars; dark: Vars } {
  const theme = themes.find((t) => t.id === r.theme);
  return { light: modeVars(theme, r.accent, "light"), dark: modeVars(theme, r.accent, "dark") };
}
