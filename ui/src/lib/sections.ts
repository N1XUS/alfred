// Dashboard layouts (docs/dashboards.md): view types (masonry / sections / panel), the sections grid (12 columns per
// section, `grid_options.columns` per card, `max_columns` sections side by side), responsive collapse, stack cards,
// and the editor's list operations. Pure (unit-tested in sections.test.ts).
import type { DashboardCard, DashboardSection, DashboardView, ViewType } from "../api/types.ts";

/** Columns of a section's grid. */
export const SECTION_COLUMNS = 12;
/** Sections side by side at most when a view sets no `max_columns` (HA's default). */
export const DEFAULT_MAX_COLUMNS = 4;
/** Narrowest a section gets before the view drops a column (px). */
export const MIN_SECTION_WIDTH = 320;
/** Below this section width (px) quarter / third cards widen to half. */
export const NARROW_SECTION = 420;
/** Card widths offered by the editor (of 12). */
export const COLUMN_CHOICES = [3, 4, 6, 8, 9, 12] as const;
/** Cards that hold other cards in `cards`. */
export const STACK_TYPES = ["vertical-stack", "horizontal-stack", "grid"] as const;
/** How deep stacks nest (the hub rejects deeper). */
export const MAX_DEPTH = 8;

export const isStack = (type: unknown): boolean => (STACK_TYPES as readonly string[]).includes(String(type));

/** The view's layout; unknown types (HA `sidebar`, `custom:`) render as masonry. */
export function viewType(v: Pick<DashboardView, "type"> & { panel?: unknown }): ViewType {
  if (v.type === "sections" || v.type === "panel") return v.type as ViewType;
  if (v.type === undefined && v.panel === true) return "panel";
  return "masonry";
}

/** Card width when `grid_options.columns` is unset: headings and stacks full width, single-entity cards half. */
export function defaultColumns(card: Pick<DashboardCard, "type">): number {
  return card.type === "widget" || card.type === "kpi" ? 6 : SECTION_COLUMNS;
}

/** The card's width on its section's 12-column grid. */
export function cardColumns(card: Pick<DashboardCard, "type" | "grid_options">): number {
  const c = card.grid_options?.columns;
  if (c === "full") return SECTION_COLUMNS;
  if (typeof c === "number" && Number.isFinite(c)) return Math.min(SECTION_COLUMNS, Math.max(1, Math.round(c)));
  return defaultColumns(card);
}

/** The card's height in rows, or null (auto). */
export function cardRows(card: Pick<DashboardCard, "grid_options">): number | null {
  const r = card.grid_options?.rows;
  return typeof r === "number" && Number.isFinite(r) && r >= 1 ? Math.min(12, Math.round(r)) : null;
}

/** Span of a card in a section `sectionWidth` px wide: narrow sections widen quarter / third cards to half. */
export function cardSpan(card: Pick<DashboardCard, "type" | "grid_options">, sectionWidth: number): number {
  const cols = cardColumns(card);
  return sectionWidth > 0 && sectionWidth < NARROW_SECTION && cols < 6 ? 6 : cols;
}

/** How many sections sit side by side in a view `width` px wide (at least 1, at most `maxColumns`). */
export function viewColumns(width: number, maxColumns: number | undefined, gap = 16): number {
  const max = Math.max(1, Math.min(10, Math.round(maxColumns ?? DEFAULT_MAX_COLUMNS)));
  if (!(width > 0)) return 1;
  return Math.max(1, Math.min(max, Math.floor((width + gap) / (MIN_SECTION_WIDTH + gap))));
}

/** Columns a section spans in a view of `columns` columns. */
export function sectionSpan(section: Pick<DashboardSection, "column_span">, columns: number): number {
  const n = typeof section.column_span === "number" && section.column_span >= 1 ? Math.round(section.column_span) : 1;
  return Math.min(n, Math.max(1, columns));
}

/** Width (px) of a section spanning `span` of `columns` view columns in a view `width` px wide. */
export function sectionWidth(width: number, columns: number, span: number, gap = 16): number {
  if (!(width > 0)) return 0;
  const col = (width - gap * (columns - 1)) / columns;
  return col * span + gap * (span - 1);
}

/** Size choice for the editor: "" = the card's default. */
export function columnsChoice(card: Pick<DashboardCard, "grid_options">): string {
  const c = card.grid_options?.columns;
  if (c === "full") return "12";
  return typeof c === "number" ? String(c) : "";
}

/** The card with a new width (null = default); an emptied `grid_options` is dropped. */
export function setCardColumns<T extends DashboardCard>(card: T, columns: number | null): T {
  const g = { ...(card.grid_options ?? {}) };
  if (columns === null) delete g.columns;
  else g.columns = Math.min(SECTION_COLUMNS, Math.max(1, Math.round(columns)));
  const out = { ...card, grid_options: g };
  if (!Object.keys(g).length) delete (out as DashboardCard).grid_options;
  return out;
}

// ------------------------------------------------------------------ editor operations

/** Swap items `i` and `i + d` (no-op out of range). */
export function move<T>(list: readonly T[], i: number, d: number): T[] {
  const j = i + d;
  if (i < 0 || i >= list.length || j < 0 || j >= list.length) return [...list];
  const out = [...list];
  [out[i], out[j]] = [out[j], out[i]];
  return out;
}

/** A new section, started with a heading card when a title is given. */
export function newSection(title?: string): DashboardSection {
  return { type: "grid", cards: title ? [{ type: "heading", title }] : [] };
}

/** Move card `index` of section `from` to the end of section `to`. Same objects (identity keeps editor rows). */
export function moveCardToSection(sections: readonly DashboardSection[], from: number, index: number, to: number): DashboardSection[] {
  const card = sections[from]?.cards?.[index];
  if (!card || from === to || !sections[to]) return [...sections];
  return sections.map((s, i) =>
    i === from ? { ...s, cards: s.cards.filter((_, k) => k !== index) } : i === to ? { ...s, cards: [...(s.cards ?? []), card] } : s,
  );
}

/**
 * The view switched to another layout, keeping every card: to `sections`, its cards become the first section; from
 * `sections`, the sections' cards append to `cards`. Masonry is the default (no `type` stored).
 */
export function setViewType(view: DashboardView, type: ViewType): DashboardView {
  const out: DashboardView = { ...view };
  delete out.panel;
  if (type === "sections") {
    const cards = Array.isArray(view.cards) ? view.cards : [];
    const sections = Array.isArray(view.sections) ? view.sections : [];
    out.type = "sections";
    out.sections = cards.length || !sections.length ? [{ ...newSection(), cards }, ...sections] : sections;
    out.cards = [];
    return out;
  }
  const flat = [...(Array.isArray(view.cards) ? view.cards : []), ...(Array.isArray(view.sections) ? view.sections.flatMap((s) => s.cards ?? []) : [])];
  out.cards = flat;
  delete out.sections;
  delete out.max_columns;
  if (type === "panel") out.type = "panel";
  else delete out.type;
  return out;
}

/** How many cards a list holds, stacks counted with what they hold. */
export function countCards(cards: readonly DashboardCard[] | undefined): number {
  return (cards ?? []).reduce((n, c) => n + 1 + (Array.isArray(c.cards) ? countCards(c.cards) : 0), 0);
}

/** Nesting depth of stack cards in a list (0 = no stacks). */
export function stackDepth(cards: readonly DashboardCard[] | undefined): number {
  return (cards ?? []).reduce((d, c) => Math.max(d, Array.isArray(c.cards) ? 1 + stackDepth(c.cards) : 0), 0);
}
