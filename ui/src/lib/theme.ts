// Theme, accent and light / dark mode (docs/themes.md). Precedence: this-device override > the user's
// choice (stored on the hub) > hub default > built-in; guests see the hub default. The resolved CSS
// variables of both modes are cached so public/theme-init.js applies them before first paint.
import { computed, effect, signal } from "@rivetjs/reactivity";
import { api } from "../api/client.ts";
import { user } from "../api/store.ts";
import type { ThemesInfo } from "../api/types.ts";
import { isDark, resolveAppearance, themeVars, type Appearance, type Mode, type Vars } from "./appearance.ts";

export type ThemeChoice = Mode;
/** A partial change; `null` removes the field (follow the next level). */
export type AppearancePatch = { [K in keyof Appearance]?: Appearance[K] | null };

const DEVICE_KEY = "appearance-device";
const CACHE_KEY = "appearance-cache";
/** Before themes: the device's mode only ("dark" / "system"; light = absent). */
const LEGACY_KEY = "theme";
const browser = typeof window !== "undefined";

interface Cache {
  mode: Mode;
  light: Vars;
  dark: Vars;
}

function readJson<T>(key: string): T | null {
  try {
    const v = localStorage.getItem(key);
    return v ? (JSON.parse(v) as T) : null;
  } catch {
    return null;
  }
}

function writeJson(key: string, value: unknown): void {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* private mode / quota: the choice lasts this visit */
  }
}

function readDevice(): Appearance | null {
  const d = readJson<Appearance>(DEVICE_KEY);
  if (d && typeof d === "object") return d;
  try {
    const legacy = localStorage.getItem(LEGACY_KEY);
    if (legacy === "dark" || legacy === "system") return { mode: legacy };
  } catch {
    /* ignore */
  }
  return null;
}

const cache = browser ? readJson<Cache>(CACHE_KEY) : null;

/** This device's own choice ("Use on this device only"); null = follow the user / hub. */
export const deviceOverride = signal<Appearance | null>(browser ? readDevice() : null);
/** Themes and hub default (`GET /api/themes`); null until loaded. */
export const themesInfo = signal<ThemesInfo | null>(null);
const systemDark = signal(false);

/** Guest links, kiosk dashboards and guest accounts see the hub default. */
export const isGuest = computed(() => {
  const u = user();
  return !!u?.session?.guest_link || u?.role === "guest";
});

/** The theme / accent / mode in effect. */
export const appearance = computed(() => {
  const u = user();
  const info = themesInfo();
  const device = deviceOverride();
  const r = resolveAppearance({ device, user: u?.appearance, hub: info?.default, guest: isGuest() });
  // Before the hub answered (or signed out): keep the mode this page started with.
  if (!info && !device?.mode && !u?.appearance?.mode && cache?.mode) r.mode = cache.mode;
  return r;
});
/** The light / dark / system choice in effect. */
export const theme = computed<ThemeChoice>(() => appearance().mode);
export const resolvedTheme = signal<"light" | "dark">("light");

/** Variables theme-init.js set before the app started (removed when they no longer apply). */
let applied: string[] = cache ? [...new Set([...Object.keys(cache.light ?? {}), ...Object.keys(cache.dark ?? {})])] : [];

function apply(): void {
  const r = appearance();
  const dark = isDark(r.mode, systemDark());
  const mode = dark ? "dark" : "light";
  resolvedTheme.set(mode);
  const html = document.documentElement;
  html.dataset.theme = mode;
  html.classList.toggle("dark", dark);
  html.classList.toggle("light", !dark);
  html.style.colorScheme = mode;
  const info = themesInfo();
  const vars = info ? themeVars(info.themes, r) : { light: cache?.light ?? {}, dark: cache?.dark ?? {} };
  const cur = vars[mode];
  for (const k of applied) if (!(k in cur)) html.style.removeProperty(`--${k}`);
  for (const [k, v] of Object.entries(cur)) html.style.setProperty(`--${k}`, v);
  applied = Object.keys(cur);
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", cur.background ?? (dark ? "#0b0d12" : "#f6f7f9"));
  writeJson(CACHE_KEY, { mode: r.mode, light: vars.light, dark: vars.dark } satisfies Cache);
}

/** Re-read the themes and hub default (after sign-in, after an admin changes them). */
export async function reloadThemes(): Promise<void> {
  const info = await api.themes().catch(() => null);
  if (info) themesInfo.set(info);
}

function merge(base: Appearance | null | undefined, patch: AppearancePatch): Appearance {
  const next: Record<string, unknown> = { ...(base ?? {}) };
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) delete next[k];
    else if (v !== undefined) next[k] = v;
  }
  return next as Appearance;
}

/** Whether this device keeps its own choice. */
export const deviceOnly = computed(() => !!deviceOverride());

/**
 * Change the theme / accent / mode: on this device when it keeps its own choice (or nobody is
 * signed in), else the user's (saved on the hub, applied at once). Throws when the hub refuses.
 */
export async function setAppearance(patch: AppearancePatch): Promise<void> {
  const u = user();
  if (deviceOverride() || !u || isGuest()) {
    const next = merge(deviceOverride() ?? appearanceSnapshot(), patch);
    deviceOverride.set(next);
    writeJson(DEVICE_KEY, next);
    return;
  }
  const before = u.appearance;
  const next = merge(before, patch);
  const empty = !Object.keys(next).length;
  user.set({ ...u, appearance: empty ? undefined : next });
  try {
    const me = await api.patchMe({ appearance: empty ? null : next });
    user.set(me);
  } catch (err) {
    const cur = user();
    if (cur) user.set({ ...cur, appearance: before });
    throw err;
  }
}

/** The choice in effect, as a complete appearance ("" accent = the theme's own). */
function appearanceSnapshot(): Appearance {
  const r = appearance();
  return { theme: r.theme, accent: r.accent ?? "", mode: r.mode };
}

/** "Use on this device only": on copies what is in effect to this device; off follows the user again. */
export function setDeviceOnly(on: boolean): void {
  const next = on ? appearanceSnapshot() : null;
  deviceOverride.set(next);
  writeJson(DEVICE_KEY, next);
  if (!on) writeJson(LEGACY_KEY, null);
}

/** Light / dark / system (Shell menu, Settings). */
export function setTheme(choice: ThemeChoice): Promise<void> {
  return setAppearance({ mode: choice });
}

let started = false;
export function initTheme(): void {
  if (started || !browser) return;
  started = true;
  const media = matchMedia("(prefers-color-scheme: dark)");
  systemDark.set(media.matches);
  media.addEventListener("change", () => systemDark.set(media.matches));
  effect(apply);
  // Load the themes once per signed-in user.
  let loadedFor = "";
  effect(() => {
    const id = user()?.id ?? "";
    if (id && id !== loadedFor) {
      loadedFor = id;
      void reloadThemes();
    }
  });
}
