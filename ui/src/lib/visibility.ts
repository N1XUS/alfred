// i18n: strict
// Dashboard visibility conditions (docs/design/ui-polish.md §1b): when a card, badge or view shows. Pure (no app state;
// unit-tested in visibility.test.ts; descriptions read the `dashboards.visibility.*` catalog): the Overview passes live accessors in a VisibilityContext and evaluates inside a
// computed, so cards appear / disappear as states change. Shape = Home Assistant's `visibility` list (plus `role` and
// screen `min_width` / `max_width`), so HA dashboards import 1:1; HA's old `conditional` card maps to its inner card.
// Visibility is presentation only: what a user may see is enforced by the hub (entities outside a user's scope never
// reach the browser), and `visibleIds` hides cards / chips for entities the hub withheld.
import type { Dashboard, DashboardBadge, DashboardCard, DashboardView, Role, VisibilityCondition } from "../api/types.ts";
import { t, tOr } from "./i18n.ts";

/** What conditions read. Accessors, so an evaluation inside a computed tracks them. */
export interface VisibilityContext {
  /** Entity state; undefined when the entity is unknown or outside the user's scope. */
  state: (entityId: string) => string | undefined;
  userId: () => string | null;
  role: () => Role | null;
  /** Media query match; undefined while not measurable (then screen conditions pass). */
  media: (query: string) => boolean | undefined;
}

const list = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : v === undefined || v === null || v === "" ? [] : [String(v)]);

const num = (v: unknown): number | null => {
  if (v === undefined || v === null || v === "") return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
};

/** The media query of a `screen` condition (`media_query`, else built from `min_width` / `max_width`); "" when none. */
export function screenQuery(c: { media_query?: unknown; min_width?: unknown; max_width?: unknown }): string {
  if (typeof c.media_query === "string" && c.media_query.trim()) return c.media_query.trim();
  const parts: string[] = [];
  const min = num(c.min_width);
  const max = num(c.max_width);
  if (min !== null) parts.push(`(min-width: ${min}px)`);
  if (max !== null) parts.push(`(max-width: ${max}px)`);
  return parts.join(" and ");
}

/** HA's legacy condition shape `{ entity, state | state_not }` (no `condition` key) → a `state` condition. */
function normalizeCondition(c: unknown): VisibilityCondition | null {
  if (!c || typeof c !== "object") return null;
  const o = c as Record<string, unknown>;
  if (typeof o.condition === "string") return o as unknown as VisibilityCondition;
  if (typeof o.entity === "string") {
    if (o.above !== undefined || o.below !== undefined) return { ...o, condition: "numeric_state" } as unknown as VisibilityCondition;
    return { ...o, condition: "state" } as unknown as VisibilityCondition;
  }
  return null;
}

/** One condition. Unknown or malformed conditions fail (the card hides; the editor's "Shown when" line says why). */
export function checkCondition(raw: unknown, ctx: VisibilityContext): boolean {
  const c = normalizeCondition(raw);
  if (!c) return false;
  switch (c.condition) {
    case "state": {
      if (typeof c.entity !== "string") return false;
      const s = ctx.state(c.entity);
      if (s === undefined) return false;
      const is = list(c.state);
      const not = list(c.state_not);
      if (is.length && !is.includes(s)) return false;
      if (not.length && not.includes(s)) return false;
      return is.length > 0 || not.length > 0;
    }
    case "numeric_state": {
      if (typeof c.entity !== "string") return false;
      const v = num(ctx.state(c.entity));
      if (v === null) return false;
      const above = num(c.above);
      const below = num(c.below);
      if (above === null && below === null) return false;
      return (above === null || v > above) && (below === null || v < below);
    }
    case "screen": {
      const q = screenQuery(c);
      if (!q) return false;
      return ctx.media(q) ?? true;
    }
    case "user": {
      const users = list(c.users);
      const roles = list(c.roles);
      if (!users.length && !roles.length) return false;
      const id = ctx.userId();
      const role = ctx.role();
      return (id !== null && users.includes(id)) || (role !== null && roles.includes(role));
    }
    case "role": {
      const role = ctx.role();
      return role !== null && list(c.roles).includes(role);
    }
    case "and":
      return Array.isArray(c.conditions) && c.conditions.every((x) => checkCondition(x, ctx));
    case "or":
      return Array.isArray(c.conditions) && c.conditions.some((x) => checkCondition(x, ctx));
    default:
      return false;
  }
}

/** A `visibility` list: every condition holds (no list / empty list = always shown). */
export function isVisible(conditions: unknown, ctx: VisibilityContext): boolean {
  if (conditions === undefined || conditions === null) return true;
  if (!Array.isArray(conditions)) return false;
  return conditions.every((c) => checkCondition(c, ctx));
}

/** HA's `conditional` card → its inner card with the conditions as `visibility` (nested ones unwrap too). */
export function normalizeCard(card: DashboardCard): DashboardCard {
  if ((card.type as string) !== "conditional") return card;
  const inner = card.card;
  if (!inner || typeof inner !== "object" || Array.isArray(inner)) return card;
  const conds = Array.isArray(card.conditions) ? card.conditions.map(normalizeCondition).filter((c): c is VisibilityCondition => !!c) : [];
  const base = normalizeCard(inner as DashboardCard);
  return { ...base, visibility: [...conds, ...(base.visibility ?? [])] };
}

/** The dashboard's views; a dashboard saved with top-level `cards` (older AI saves) reads as one view. */
export function dashboardViews(d: Dashboard): DashboardView[] {
  if (Array.isArray(d.views)) return d.views;
  const cards = (d as { cards?: unknown }).cards;
  return [{ title: d.title || "Home", cards: Array.isArray(cards) ? (cards as DashboardCard[]) : [] }];
}

export interface Badge {
  entity: string;
  name?: string;
  icon?: string;
  visibility?: VisibilityCondition[];
}

/** A badge entry (id string or object) as an object; null when it names no entity. */
export function normalizeBadge(b: DashboardBadge | unknown): Badge | null {
  if (typeof b === "string") return b.trim() ? { entity: b.trim() } : null;
  if (!b || typeof b !== "object") return null;
  const o = b as Record<string, unknown>;
  if (typeof o.entity !== "string" || !o.entity) return null;
  return o as unknown as Badge;
}

/** Badges as the editor's entity list. */
export function badgeIds(badges: unknown): string[] {
  return (Array.isArray(badges) ? badges : []).map(normalizeBadge).flatMap((b) => (b ? [b.entity] : []));
}

/** New badge list from the editor's ids: entries that stay keep their overrides (name, icon, visibility). */
export function badgesFromIds(ids: string[], previous: unknown): DashboardBadge[] {
  const prev = new Map<string, DashboardBadge>();
  for (const b of Array.isArray(previous) ? (previous as DashboardBadge[]) : []) {
    const n = normalizeBadge(b);
    if (n && !prev.has(n.entity)) prev.set(n.entity, b);
  }
  return ids.map((id) => prev.get(id) ?? id);
}

/**
 * Entities a card shows to this user. `has(id)` = the hub sent its state (in scope). Admins see every id (a missing one is
 * shown as missing, which is worth fixing); everyone else sees only what they may see.
 */
export function visibleIds(ids: readonly string[], has: (id: string) => boolean, showMissing: boolean): string[] {
  return showMissing ? [...ids] : ids.filter(has);
}

// ---------- plain-language description (editor) ----------

export interface DescribeNames {
  entity: (id: string) => string;
  user: (id: string) => string;
  /** Entity state in words ("on" → "On"); default: as stored. */
  state?: (entityId: string, state: string) => string;
}

/** A role as the object of "the viewer is …" (`dashboards.visibility.role.<role>`); unknown roles as stored. */
const roleWord = (r: string): string => tOr(`dashboards.visibility.role.${r}`, r);

/** "a, b or c" / "a and b and c" from catalog connectors. */
const or = (xs: string[]): string => {
  if (xs.length <= 1) return xs[0] ?? "";
  const head = xs.slice(0, -1).reduce((a, b) => t("dashboards.visibility.comma", { a, b }));
  return t("dashboards.visibility.or", { a: head, b: xs[xs.length - 1] });
};
const joinWith = (xs: string[], key: "and" | "or"): string => xs.reduce((a, b) => t(`dashboards.visibility.${key}`, { a, b }));

function describeScreen(q: string): string {
  const min = /^\(min-width:\s*(\d+(?:\.\d+)?)px\)$/i.exec(q);
  const max = /^\(max-width:\s*(\d+(?:\.\d+)?)px\)$/i.exec(q);
  const both = /^\(min-width:\s*(\d+(?:\.\d+)?)px\)\s+and\s+\(max-width:\s*(\d+(?:\.\d+)?)px\)$/i.exec(q);
  if (both) return t("dashboards.visibility.screen_between", { min: Number(both[1]), max: Number(both[2]) });
  if (min) return t("dashboards.visibility.screen_at_least", { px: Number(min[1]) });
  if (max) return t("dashboards.visibility.screen_at_most", { px: Number(max[1]) });
  return t("dashboards.visibility.screen_matches", { query: q });
}

/** One condition in words ("Doorbell is On", "the screen is at least 768 px wide"). */
export function describeCondition(raw: unknown, names: DescribeNames): string {
  const c = normalizeCondition(raw);
  if (!c) return t("dashboards.visibility.unknown");
  const word = (id: string, s: string) => (names.state ? names.state(id, s) : s);
  switch (c.condition) {
    case "state": {
      const n = names.entity(String(c.entity));
      const is = list(c.state);
      const not = list(c.state_not);
      const parts: string[] = [];
      if (is.length) parts.push(t("dashboards.visibility.state_is", { entity: n, states: or(is.map((s) => word(String(c.entity), s))) }));
      if (not.length) parts.push(t("dashboards.visibility.state_is_not", { entity: n, states: or(not.map((s) => word(String(c.entity), s))) }));
      return parts.length ? joinWith(parts, "and") : t("dashboards.visibility.state_empty", { entity: n });
    }
    case "numeric_state": {
      const n = names.entity(String(c.entity));
      const above = num(c.above);
      const below = num(c.below);
      if (above !== null && below !== null) return t("dashboards.visibility.between", { entity: n, above, below });
      if (above !== null) return t("dashboards.visibility.above", { entity: n, above });
      if (below !== null) return t("dashboards.visibility.below", { entity: n, below });
      return t("dashboards.visibility.numeric_empty", { entity: n });
    }
    case "screen": {
      const q = screenQuery(c);
      return q ? describeScreen(q) : t("dashboards.visibility.screen_empty");
    }
    case "user": {
      const who = [...list(c.users).map(names.user), ...list(c.roles).map(roleWord)];
      return who.length ? t("dashboards.visibility.viewer_is", { who: or(who) }) : t("dashboards.visibility.user_empty");
    }
    case "role": {
      const roles = list(c.roles).map(roleWord);
      return roles.length ? t("dashboards.visibility.viewer_is", { who: or(roles) }) : t("dashboards.visibility.role_empty");
    }
    case "and":
    case "or": {
      const inner = Array.isArray(c.conditions) ? c.conditions.map((x) => describeCondition(x, names)) : [];
      if (!inner.length) return t("dashboards.visibility.group_empty", { kind: c.condition });
      return inner.length === 1 ? inner[0] : t("dashboards.visibility.group", { inner: joinWith(inner, c.condition) });
    }
    default:
      return t("dashboards.visibility.unknown_named", { kind: String((c as { condition: unknown }).condition) });
  }
}

/** A whole `visibility` list in words: "Always shown" or "Shown when … and …". */
export function describeVisibility(conditions: unknown, names: DescribeNames): string {
  if (conditions === undefined || conditions === null || (Array.isArray(conditions) && !conditions.length)) return t("dashboards.visibility.always");
  if (!Array.isArray(conditions)) return t("dashboards.visibility.not_list");
  return t("dashboards.visibility.shown_when", { conditions: joinWith(conditions.map((c) => describeCondition(c, names)), "and") });
}

/** Whether a card has any visibility condition. */
export function hasVisibility(card: { visibility?: unknown }): boolean {
  return Array.isArray(card.visibility) ? card.visibility.length > 0 : card.visibility !== undefined && card.visibility !== null;
}
