// i18n: strict
// Pure config helpers for the Home Assistant style cards (history-graph, logbook, glance, picture-elements,
// media-control, iframe; docs/dashboard-cards.md). Unit-tested in haCards.test.ts; no DOM, no signals.
// The hub checks the same rules when a dashboard is saved (crates/alfred/src/core/dashboards.rs); the UI checks
// again before it renders, so an older / hand-edited save cannot reach an unsafe URL.

/** The HA card types this file serves, in picker order. */
export const HA_CARD_TYPES = ["history-graph", "logbook", "glance", "picture-elements", "media-control", "iframe"] as const;
export type HaCardType = (typeof HA_CARD_TYPES)[number];

const num = (v: unknown): number | null => {
  const n = typeof v === "number" ? v : typeof v === "string" && v.trim() ? Number(v) : NaN;
  return Number.isFinite(n) ? n : null;
};
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** `hours_to_show`: whole hours in 1…`max`, `def` when unset or not a number. */
export function hoursToShow(v: unknown, def = 24, max = 720): number {
  const n = num(v);
  return n === null || n <= 0 ? def : clamp(Math.round(n), 1, max);
}

// ---------------------------------------------------------------- entity rows (glance, history-graph, logbook)

/** HA tap actions this UI runs. `call-service` is the older name of `perform-action`. */
export type TapAction =
  | { action: "more-info" }
  | { action: "toggle" }
  | { action: "none" }
  | { action: "perform-action"; domain: string; service: string; data: Record<string, unknown> };

/** One entity row of a card: an id, or `{entity, name?, icon?, tap_action?}` (HA shape). */
export interface EntityRow {
  entity: string;
  name?: string;
  icon?: string;
  tap_action?: unknown;
}

/** Card `entities` as rows: strings and `{entity}` objects; anything else drops out. */
export function entityRows(v: unknown): EntityRow[] {
  if (!Array.isArray(v)) return [];
  const out: EntityRow[] = [];
  for (const e of v) {
    if (typeof e === "string" && e.trim()) out.push({ entity: e.trim() });
    else if (e && typeof e === "object" && typeof (e as EntityRow).entity === "string" && (e as EntityRow).entity.trim()) {
      const o = e as EntityRow;
      out.push({ ...o, entity: o.entity.trim(), name: typeof o.name === "string" ? o.name : undefined, icon: typeof o.icon === "string" ? o.icon : undefined });
    }
  }
  return out;
}

/** A `tap_action` (falling back to `def`); unknown / malformed actions read as `def`. */
export function tapAction(v: unknown, def: TapAction = { action: "more-info" }): TapAction {
  if (!v || typeof v !== "object") return def;
  const o = v as Record<string, unknown>;
  const a = o.action;
  if (a === "more-info" || a === "toggle" || a === "none") return { action: a };
  if (a === "perform-action" || a === "call-service") {
    const name = String(o.perform_action ?? o.service ?? "");
    const m = /^([a-z0-9_]+)\.([a-z0-9_]+)$/.exec(name);
    if (!m) return def;
    const data: Record<string, unknown> = {};
    for (const k of ["data", "service_data", "target"]) {
      const part = o[k];
      if (part && typeof part === "object" && !Array.isArray(part)) Object.assign(data, part);
    }
    return { action: "perform-action", domain: m[1], service: m[2], data };
  }
  return def;
}

// ---------------------------------------------------------------- history-graph

/** Split history-graph entities: numeric ones (a line chart) first, the others (a state timeline) after. */
export function splitHistoryEntities(
  ids: readonly string[],
  stateOf: (id: string) => { state: string; attributes?: Record<string, unknown> } | undefined,
): { numeric: string[]; timeline: string[] } {
  const numeric: string[] = [];
  const timeline: string[] = [];
  for (const id of ids) {
    const st = stateOf(id);
    const unit = st?.attributes?.unit_of_measurement;
    const isNum = !!st && ((typeof unit === "string" && unit !== "") || (st.state.trim() !== "" && Number.isFinite(Number(st.state))));
    (isNum ? numeric : timeline).push(id);
  }
  return { numeric, timeline };
}

// ---------------------------------------------------------------- logbook

export interface LogbookScope {
  entities: string[];
  areas: string[];
  devices: string[];
}

const ids = (v: unknown): string[] =>
  (Array.isArray(v) ? v : typeof v === "string" ? [v] : []).filter((x): x is string => typeof x === "string" && !!x.trim()).map((x) => x.trim());

/** What a logbook card shows: `entities` plus `target` ({entity_id, area_id, device_id}); all empty = everything. */
export function logbookScope(card: { entities?: unknown; target?: unknown }): LogbookScope {
  const target = card.target && typeof card.target === "object" ? (card.target as Record<string, unknown>) : {};
  return {
    entities: [...new Set([...entityRows(card.entities).map((r) => r.entity), ...ids(target.entity_id)])],
    areas: ids(target.area_id),
    devices: ids(target.device_id),
  };
}

/** Whether a logbook row about `entityId` is in scope (`area` / `device`: where that entity lives). */
export function inLogbookScope(scope: LogbookScope, entityId: string | null, area: string | null | undefined, device: string | null | undefined): boolean {
  if (!scope.entities.length && !scope.areas.length && !scope.devices.length) return true;
  if (!entityId) return false;
  return scope.entities.includes(entityId) || (!!area && scope.areas.includes(area)) || (!!device && scope.devices.includes(device));
}

/** `max_items`: 1…100, default 10. */
export function maxItems(v: unknown): number {
  const n = num(v);
  return n === null || n <= 0 ? 10 : clamp(Math.round(n), 1, 100);
}

// ---------------------------------------------------------------- glance

export interface GlanceLayout {
  columns: number;
  showName: boolean;
  showIcon: boolean;
  showState: boolean;
}

/** Glance grid: `columns` (1…12) or as many as entities up to 5; `show_*` default on. */
export function glanceLayout(card: Record<string, unknown>, count: number): GlanceLayout {
  const n = num(card.columns);
  const columns = n !== null && n >= 1 ? clamp(Math.round(n), 1, 12) : clamp(count, 1, 5);
  return { columns, showName: card.show_name !== false, showIcon: card.show_icon !== false, showState: card.show_state !== false };
}

// ---------------------------------------------------------------- picture-elements

export const PICTURE_ELEMENT_TYPES = ["state-badge", "state-icon", "state-label", "icon", "image"] as const;
export type PictureElementType = (typeof PICTURE_ELEMENT_TYPES)[number];

export interface PictureElement {
  type: PictureElementType;
  entity?: string;
  icon?: string;
  image?: string;
  camera_image?: string;
  title?: string;
  prefix?: string;
  suffix?: string;
  tap_action?: unknown;
  style?: Record<string, unknown>;
  [extra: string]: unknown;
}

/** A position in % of the picture (0…100); "40%", "40" and 40 read the same; else `def`. */
export function clampPercent(v: unknown, def = 50): number {
  const n = num(typeof v === "string" ? v.trim().replace(/%$/, "") : v);
  return n === null ? def : Math.round(clamp(n, 0, 100) * 10) / 10;
}

/** An element's centre in %, from `style.left` / `style.top`. */
export function elementPosition(el: { style?: unknown }): { left: number; top: number } {
  const s = el.style && typeof el.style === "object" ? (el.style as Record<string, unknown>) : {};
  return { left: clampPercent(s.left), top: clampPercent(s.top) };
}

/** The element moved to (`left`, `top`) % (clamped), other style keys kept. */
export function moveElement<T extends { style?: unknown }>(el: T, left: number, top: number): T {
  const s = el.style && typeof el.style === "object" ? (el.style as Record<string, unknown>) : {};
  return { ...el, style: { ...s, left: `${clampPercent(left)}%`, top: `${clampPercent(top)}%` } };
}

/** Elements this UI can draw (known type; state-* elements need an entity, `icon` an icon, `image` a picture). */
export function pictureElements(v: unknown): PictureElement[] {
  if (!Array.isArray(v)) return [];
  return v.filter((e): e is PictureElement => {
    if (!e || typeof e !== "object") return false;
    const o = e as PictureElement;
    if (!PICTURE_ELEMENT_TYPES.includes(o.type)) return false;
    if (o.type === "icon") return typeof o.icon === "string" && !!o.icon;
    if (o.type === "image") return typeof o.image === "string" || typeof o.camera_image === "string" || typeof o.entity === "string";
    return typeof o.entity === "string" && !!o.entity;
  });
}

/**
 * An image URL a card may load: a hub path (`/api/…`, made relative so it works behind the relay) or an http(s) URL
 * an admin put in the card. Anything else (`javascript:`, `data:`, protocol-relative `//host`) is refused (null).
 */
export function safeImageUrl(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const s = v.trim();
  if (!s || s.length > 2048 || /[\s\u0000-\u001f\u007f"'<>\\]/.test(s)) return null;
  if (s.startsWith("/")) return s.startsWith("//") ? null : s.replace(/^\/+/, "");
  return /^https?:\/\/[^/]/i.test(s) ? s : null;
}

// ---------------------------------------------------------------- iframe

/** An iframe URL: same rules as {@link safeImageUrl} (hub path made relative, or absolute http(s)); null otherwise. */
export const iframeUrl = safeImageUrl;

/**
 * The `sandbox` attribute for an iframe card. A page from another origin may run scripts in its own origin (it cannot
 * reach Alfred's storage or session). A page on Alfred's own origin gets scripts but never `allow-same-origin`: with
 * both it could remove its own sandbox and act with the viewer's session.
 */
export function iframeSandbox(url: string, pageOrigin: string): string {
  let same = true;
  try {
    same = new URL(url, pageOrigin).origin === pageOrigin;
  } catch {
    same = true;
  }
  return same ? "allow-scripts allow-forms allow-popups" : "allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox";
}

/**
 * `aspect_ratio` (HA): "50%" (height in % of the width), "16:9" / "16x9", or "1.78" (= 1.78:1). Returns the height
 * in % of the width, 10…300; default 50 %.
 */
export function aspectPercent(v: unknown): number {
  if (typeof v === "number") return v > 0 ? clamp(100 / v, 10, 300) : 50;
  if (typeof v !== "string" || !v.trim()) return 50;
  const s = v.trim();
  if (s.endsWith("%")) {
    const n = num(s.slice(0, -1));
    return n !== null && n > 0 ? clamp(n, 10, 300) : 50;
  }
  const [w, h = "1"] = s.split(/[:x]/i);
  const a = num(w);
  const b = num(h);
  return a !== null && b !== null && a > 0 && b > 0 ? Math.round(clamp((b / a) * 100, 10, 300) * 100) / 100 : 50;
}
