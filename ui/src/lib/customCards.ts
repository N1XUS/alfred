// Custom dashboard cards (docs/custom-cards.md): load the hub-served resource modules once, on first need, after
// sign-in; feed every mounted card the shared `hass` object (throttled); list the cards modules registered in
// `window.customCards` for the card picker.
//
// Nothing loads when the hub is in safe mode, when the owner turned custom cards off, or when the page was opened with
// `?safe=1` (so a broken card can't lock the UI). Modules come only from URLs the hub serves itself.
import { computed, effect, signal } from "@rivetjs/reactivity";
import { api, errorMessage } from "../api/client.ts";
import { toast } from "@rivetjs/ui/toast";
import { areas, devices, registry, user } from "../api/store.ts";
import type { DashboardResources } from "../api/types.ts";
import { allStates, applyStates, command } from "../api/ws.ts";
import { formatState } from "./format.ts";
import { buildHass, safeRequested, throttleLatest, type Hass } from "./hass.ts";
import { locale, t } from "./i18n.ts";
import { resolvedTheme } from "./theme.ts";

export type LoadStatus = "idle" | "loading" | "ready" | "skipped";
export type SkipReason = "safe_url" | "safe_mode" | "disabled" | "error";

export interface ResourceLoad {
  status: LoadStatus;
  reason?: SkipReason;
  /** Names of the modules that loaded. */
  loaded: string[];
  /** Modules that failed to load (syntax error, 404…). */
  failed: { name: string; error: string }[];
}

/** One `window.customCards` entry (Home Assistant's card picker registry). */
export interface CustomCardInfo {
  type: string;
  name?: string;
  description?: string;
  preview?: boolean;
  documentationURL?: string;
}

/** A card element as Home Assistant's frontend drives it. */
export interface CustomCardElement extends HTMLElement {
  setConfig?: (config: Record<string, unknown>) => void;
  hass?: Hass;
  getCardSize?: () => number | Promise<number>;
  getGridOptions?: () => { columns?: number | "full"; rows?: number | "auto" };
}

/** A card class's static helpers. */
export interface CustomCardClass {
  getStubConfig?: (hass: Hass) => Record<string, unknown>;
  getConfigElement?: () => HTMLElement;
}

declare global {
  interface Window {
    customCards?: CustomCardInfo[];
  }
}

export const resourceLoad = signal<ResourceLoad>({ status: "idle", loaded: [], failed: [] });
/** Bumped when modules finish loading, so the picker re-reads `window.customCards`. */
const registryVersion = signal(0);

let loading: Promise<ResourceLoad> | null = null;

/** A hub URL (`/api/…`) resolved against the page, so a hub served under a path prefix works too. */
function hubUrl(url: string): string {
  const u = new URL(url.replace(/^\/+/, ""), location.href);
  u.hash = "";
  return u.href;
}

/** Load the enabled resource modules once (later calls share the result). Call only when signed in. */
export function ensureResources(): Promise<ResourceLoad> {
  if (loading) return loading;
  loading = (async (): Promise<ResourceLoad> => {
    window.customCards ??= [];
    const skip = (reason: SkipReason): ResourceLoad => {
      const r: ResourceLoad = { status: "skipped", reason, loaded: [], failed: [] };
      resourceLoad.set(r);
      return r;
    };
    if (safeRequested(location.href)) return skip("safe_url");
    resourceLoad.set({ status: "loading", loaded: [], failed: [] });
    let list: DashboardResources;
    try {
      list = await api.dashboardResources();
    } catch (err) {
      const r: ResourceLoad = { status: "skipped", reason: "error", loaded: [], failed: [{ name: "", error: errorMessage(err) }] };
      resourceLoad.set(r);
      loading = null; // try again next time
      return r;
    }
    if (list.safe_mode) return skip("safe_mode");
    if (list.disabled) return skip("disabled");
    const enabled = list.resources.filter((r) => r.enabled && r.url.startsWith("/api/dashboard_resources/"));
    const results = await Promise.allSettled(enabled.map((r) => import(/* @vite-ignore */ hubUrl(r.url))));
    const r: ResourceLoad = { status: "ready", loaded: [], failed: [] };
    results.forEach((res, i) => {
      if (res.status === "fulfilled") r.loaded.push(enabled[i].name);
      else r.failed.push({ name: enabled[i].name, error: String((res.reason as Error)?.message ?? res.reason) });
    });
    for (const f of r.failed) console.error(`[custom cards] ${f.name}: ${f.error}`);
    resourceLoad.set(r);
    registryVersion.update((n) => n + 1);
    return r;
  })();
  return loading;
}

/** Cards the loaded modules registered for the picker (`custom:` + type). */
export function registeredCards(): CustomCardInfo[] {
  registryVersion();
  if (typeof window === "undefined") return [];
  const seen = new Set<string>();
  const out: CustomCardInfo[] = [];
  for (const c of window.customCards ?? []) {
    if (!c || typeof c.type !== "string") continue;
    const type = c.type.replace(/^custom:/, "");
    if (seen.has(type)) continue;
    seen.add(type);
    out.push({ ...c, type, name: typeof c.name === "string" ? c.name : undefined, description: typeof c.description === "string" ? c.description : undefined });
  }
  return out;
}

/** The live `hass` object (rebuilt when states, registries, user, language or theme change). */
export const currentHass = computed<Hass>(() =>
  buildHass({
    states: allStates,
    entities: registry,
    devices,
    areas,
    user,
    language: locale,
    darkMode: () => resolvedTheme() === "dark",
    callService: async (domain, service, data) => {
      // Errors reach the card (and a toast tells the user, like any other control).
      const res = await api.callService(domain, service, data).catch((err: unknown) => {
        toast.danger(t("common.toast.service_failed", { service: `${domain}.${service}` }), { description: errorMessage(err), timeout: 7000 });
        throw err;
      });
      applyStates(res?.changed_states ?? []);
      return res;
    },
    command: (type, payload) => command(type, payload),
    formatState,
    origin: () => location.origin,
  }),
);

/** Mounted cards' hass setters. One throttled feed for all of them. */
const listeners = new Set<(h: Hass) => void>();
let stopFeed: (() => void) | null = null;
const feed = throttleLatest((h: Hass) => {
  for (const fn of listeners) fn(h);
}, 250);

function subscribeHass(fn: (h: Hass) => void): () => void {
  listeners.add(fn);
  if (!stopFeed) stopFeed = effect(() => feed.push(currentHass()));
  return () => {
    listeners.delete(fn);
    if (!listeners.size && stopFeed) {
      stopFeed();
      stopFeed = null;
      feed.cancel();
    }
  };
}

/** How long a card element may take to be defined before the card shows an error. */
export const DEFINE_TIMEOUT_MS = 10_000;

export interface MountHandlers {
  onReady: () => void;
  /** `kind`: why it failed; `detail`: the thrown message. */
  onError: (kind: "skipped" | "undefined" | "config", detail: string) => void;
}

/**
 * Create `<tag>` inside `container`, give it its config and the hass object, and keep hass current. Returns a disposer.
 * Errors (resources skipped, element never defined, `setConfig` throws) go to `onError`; nothing is mounted then.
 */
export function mountCustomCard(container: HTMLElement, tag: string, config: Record<string, unknown>, h: MountHandlers): () => void {
  let disposed = false;
  let unsubscribe: (() => void) | null = null;
  let el: CustomCardElement | null = null;
  void (async () => {
    const res = await ensureResources();
    if (disposed) return;
    if (res.status === "skipped") return h.onError("skipped", res.reason ?? "");
    let timer: ReturnType<typeof setTimeout> | undefined;
    const defined = await Promise.race([
      customElements.whenDefined(tag).then(() => true),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), DEFINE_TIMEOUT_MS);
      }),
    ]);
    clearTimeout(timer);
    if (disposed) return;
    if (!defined) return h.onError("undefined", tag);
    try {
      el = document.createElement(tag) as CustomCardElement;
      // Cards may keep or mutate their config: give them their own copy.
      if (typeof el.setConfig === "function") el.setConfig(structuredClone(config));
      el.hass = currentHass();
    } catch (err) {
      el = null;
      return h.onError("config", String((err as Error)?.message ?? err));
    }
    container.replaceChildren(el);
    unsubscribe = subscribeHass((next) => {
      if (el) el.hass = next;
    });
    h.onReady();
  })();
  return () => {
    disposed = true;
    unsubscribe?.();
    el?.remove();
    el = null;
  };
}

/** A registered card's stub config (`static getStubConfig(hass)`), when its class has one. */
export async function stubConfig(type: string): Promise<Record<string, unknown> | null> {
  const ctor = customElements.get(type) as (CustomElementConstructor & CustomCardClass) | undefined;
  if (!ctor || typeof ctor.getStubConfig !== "function") return null;
  try {
    const c = ctor.getStubConfig(currentHass());
    return c && typeof c === "object" ? (c as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}
