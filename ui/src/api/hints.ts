// AI result hints (`ui_hint`, docs/mcp.md "UI hints"): types, kind guards, de-dupe. Pure (no imports) so the
// parsing is unit-tested under Node. Renderers: components/AiChips.tsx, components/chat/AnswerCards.tsx.

/** Rich hint attached to a tool result (`tool` stream events' `output.ui_hint`, `Reply.hints`, MCP `structuredContent.ui_hint`). */
export type UiHint =
  | { kind: "entities_changed"; entities: { entity_id: string; name: string; state: string }[] }
  | { kind: "automation_saved"; id: string; alias: string; created: boolean; undo_id: string | null }
  | { kind: "config_changed"; summary: string; undo_id: string | null }
  | { kind: "confirmation_required"; confirmation_id: string; summary: string; expires_at: string }
  | { kind: "undone"; summary: string }
  /** Assistant drafted (draft_id) or changed (draft_id null = stored plan) the house plan: show a preview card. */
  | { kind: "house_plan"; draft_id: string | null; floors?: number; rooms?: number }
  /** Setup journey step to finish in place (docs/journey.md): the offline chat's "connect an AI provider" card. */
  | { kind: "setup"; step: SetupStep }
  | AnswerHint;

/** Setup steps a `setup` hint may name (same ids as lib/journeySteps.ts; kept here so this file stays import-free). */
export const SETUP_STEPS = new Set(["house", "home_location", "zones", "ai", "secure_connection", "phone"]);
export type SetupStep = "house" | "home_location" | "zones" | "ai" | "secure_connection" | "phone";

/** Answer cards of read tools: parameters only (entity ids, ranges); the card fetches live data itself. */
export type AnswerHint =
  /** A few specific entities: live chips with their one control. */
  | { kind: "entities"; entities: { entity_id: string; name: string }[] }
  /** `get_history` (last `hours`) or `get_statistics` (period over start..end). */
  | { kind: "chart"; source: "history"; entity_ids: string[]; hours: number }
  | { kind: "chart"; source: "statistics"; entity_ids: string[]; period: "5minute" | "hour" | "day" | "week" | "month"; start: string; end: string }
  | { kind: "camera"; entity_id: string }
  | { kind: "agenda"; entity_id: string; start?: string | null; end?: string | null }
  | { kind: "weather"; entity_id: string; forecast_type?: string }
  | { kind: "firmware"; entity_ids: string[] }
  | { kind: "location"; entity_ids: string[] }
  | { kind: "prices"; entity_id: string; window?: { start: string; end: string } | null }
  | { kind: "media"; entity_id: string }
  | { kind: "diagnostics"; scope: "hub" | "config_entry" | "device"; id: string | null };

export const HINT_KINDS = new Set([
  "entities_changed",
  "automation_saved",
  "config_changed",
  "confirmation_required",
  "undone",
  "house_plan",
  "setup",
  "entities",
  "chart",
  "camera",
  "agenda",
  "weather",
  "firmware",
  "location",
  "prices",
  "media",
  "diagnostics",
]);

/** At most this many cards of one answer-card kind per message (charts, cameras, maps … stay compact). */
export const MAX_CARDS_PER_KIND = 2;
/** At most this many live entity chips per message. */
export const MAX_ENTITY_CHIPS = 6;

const isStr = (v: unknown): v is string => typeof v === "string" && v !== "";
const isIds = (v: unknown): v is string[] => Array.isArray(v) && v.length > 0 && v.every(isStr);
const STAT_PERIODS = new Set(["5minute", "hour", "day", "week", "month"]);
const DIAG_SCOPES = new Set(["hub", "config_entry", "device"]);

/** Kind guard: a known kind with the fields its card needs (stored chats and MCP results may hold older shapes). */
export function isHint(v: unknown): v is UiHint {
  if (!v || typeof v !== "object") return false;
  const h = v as Record<string, unknown>;
  if (!HINT_KINDS.has(h.kind as string)) return false;
  switch (h.kind) {
    case "entities":
      return Array.isArray(h.entities) && h.entities.length > 0 && h.entities.every((e) => !!e && typeof e === "object" && isStr((e as { entity_id?: unknown }).entity_id));
    case "chart":
      if (!isIds(h.entity_ids)) return false;
      if (h.source === "history") return typeof h.hours === "number" && h.hours > 0;
      return h.source === "statistics" && STAT_PERIODS.has(h.period as string) && isStr(h.start) && isStr(h.end);
    case "camera":
    case "agenda":
    case "weather":
    case "media":
      return isStr(h.entity_id);
    case "prices":
      return isStr(h.entity_id) && (h.window == null || (typeof h.window === "object" && isStr((h.window as { start?: unknown }).start) && isStr((h.window as { end?: unknown }).end)));
    case "firmware":
    case "location":
      return isIds(h.entity_ids);
    case "diagnostics":
      return DIAG_SCOPES.has(h.scope as string) && (h.scope === "hub" || isStr(h.id));
    case "setup":
      return SETUP_STEPS.has(h.step as string);
    default:
      return true;
  }
}

/** Hints from tool calls (`output.ui_hint`, or `output.structuredContent.ui_hint`); unknown shapes are skipped. */
export function hintsFromTools(tools: readonly { output: unknown }[]): UiHint[] {
  const out: UiHint[] = [];
  for (const t of tools) {
    const o = t.output as { ui_hint?: unknown; structuredContent?: { ui_hint?: unknown } } | null | undefined;
    const h = o?.ui_hint ?? o?.structuredContent?.ui_hint;
    if (isHint(h)) out.push(h);
  }
  // Several plan edits in one answer: one preview of the latest state is enough.
  const lastPlan = out.findLastIndex((h) => h.kind === "house_plan");
  return out.filter((h, i) => h.kind !== "house_plan" || i === lastPlan);
}

/** Identity of a card: the same chart / camera / map asked twice in one answer shows once. */
function cardKey(h: UiHint): string {
  switch (h.kind) {
    case "chart":
      return `chart:${h.source}:${h.entity_ids.join(",")}:${h.source === "statistics" ? h.period : ""}`;
    case "camera":
    case "agenda":
    case "weather":
    case "media":
      return `${h.kind}:${h.entity_id}`;
    case "prices":
      return `prices:${h.entity_id}:${h.window?.start ?? ""}`;
    case "firmware":
    case "location":
      return `${h.kind}:${h.entity_ids.join(",")}`;
    case "diagnostics":
      return `diagnostics:${h.scope}:${h.id ?? ""}`;
    default:
      return JSON.stringify(h);
  }
}

const CAPPED = new Set(["chart", "camera", "agenda", "weather", "firmware", "location", "prices", "media", "diagnostics"]);

/** A message's hints: tool `ui_hint`s + reply `hints` (validated), de-duplicated, at most
 *  `MAX_CARDS_PER_KIND` answer cards of each kind, in order. */
export function answerHints(tools: readonly { output: unknown }[], extra: readonly unknown[] = []): UiHint[] {
  const seen = new Set<string>();
  const perKind = new Map<string, number>();
  return [...hintsFromTools(tools), ...extra.filter(isHint)].filter((h) => {
    const k = cardKey(h);
    if (seen.has(k)) return false;
    seen.add(k);
    if (!CAPPED.has(h.kind)) return true;
    const n = perKind.get(h.kind) ?? 0;
    perKind.set(h.kind, n + 1);
    return n < MAX_CARDS_PER_KIND;
  });
}

/** Live chips of a message, one per id: every changed entity, plus at most `MAX_ENTITY_CHIPS` answered ones. */
export function chipEntities(hints: readonly UiHint[]): { entity_id: string; name: string }[] {
  const out: { entity_id: string; name: string }[] = [];
  let answered = 0;
  for (const h of hints) {
    if (h.kind !== "entities_changed" && h.kind !== "entities") continue;
    for (const e of h.entities) {
      if (out.some((x) => x.entity_id === e.entity_id)) continue;
      if (h.kind === "entities" && answered++ >= MAX_ENTITY_CHIPS) continue;
      out.push({ entity_id: e.entity_id, name: e.name || e.entity_id });
    }
  }
  return out;
}
