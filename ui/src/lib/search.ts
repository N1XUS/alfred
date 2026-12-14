// ⌘K search ranking (pure: no app state, unit-tested in search.test.ts). The index itself is built from what the app
// already holds in lib/searchIndex.ts. Ranking: text match (prefix > word start > substring > fuzzy) plus a recency /
// frequency boost from a small use history (localStorage, capped, decays by age). Groups are ordered by their best hit
// and capped at 5 rows. An empty query shows recent picks first, then commands and pages.
import { signal } from "@rivetjs/reactivity";

export const searchOpen = signal(false);
/** Opened from the keyboard (⌘K): show at once, no enter animation (a typed shortcut should feel instant). */
export const searchInstant = signal(false);

export type SearchGroup = "Recent" | "Commands" | "Entities" | "Rooms" | "Automations" | "Scripts & scenes" | "Pages" | "Settings";

/** What happens on Enter: a hash route, an entity to open, a command, or a question for Alfred. */
export type SearchAction =
  | { kind: "route"; path: string }
  | { kind: "entity"; entityId: string }
  | { kind: "command"; command: "new-chat" | "add-device" }
  | { kind: "ask"; query: string };

export interface SearchDoc {
  /** Unique key (also the Menu item id). */
  id: string;
  group: SearchGroup;
  label: string;
  detail?: string;
  /** Extra words that match (ids, areas, hints); weaker than the label. */
  terms: string[];
  action: SearchAction;
}

export interface SearchHit {
  id: string;
  group: SearchGroup;
  label: string;
  detail?: string;
  action: SearchAction;
  score: number;
}

/** One remembered pick: `weight` is the use count decayed to `last` (ms epoch). */
export interface UseEntry {
  id: string;
  group: SearchGroup;
  label: string;
  detail?: string;
  action: SearchAction;
  weight: number;
  last: number;
}

export const PER_GROUP = 5;
/** Remembered picks (the least valuable is dropped past this). */
export const MAX_HISTORY = 30;
/** Rows in the "Recent" group of an empty query. */
export const RECENT_LIMIT = 6;
/** A use counts half after a week. */
export const HALF_LIFE_MS = 7 * 24 * 3600 * 1000;
/** Most a history can add to a text score (an exact match is 100, a prefix 80). */
export const MAX_BOOST = 25;
const ORDER: SearchGroup[] = ["Recent", "Commands", "Entities", "Rooms", "Automations", "Scripts & scenes", "Pages", "Settings"];
const STORAGE_KEY = "alfred.search.history";

function norm(s: string): string {
  return s
    .toLowerCase()
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "");
}

/** 0 = no match; higher is better. */
export function score(query: string, ...fields: (string | undefined)[]): number {
  const q = norm(query.trim());
  if (!q) return 0;
  let best = 0;
  for (const f of fields) {
    if (!f) continue;
    const t = norm(f);
    if (t === q) return 100;
    if (t.startsWith(q)) best = Math.max(best, 80);
    else if (t.split(/[\s._\-/&]+/).some((w) => w.startsWith(q))) best = Math.max(best, 60);
    else if (t.includes(q)) best = Math.max(best, 40);
    else if (q.length >= 3 && subsequence(q, t)) best = Math.max(best, 10);
  }
  return best;
}

function subsequence(q: string, t: string): boolean {
  let i = 0;
  for (const c of t) if (c === q[i] && ++i === q.length) return true;
  return false;
}

/** The entry's use count decayed to `now`. */
export function decayed(e: UseEntry, now: number): number {
  return e.weight * 0.5 ** (Math.max(0, now - e.last) / HALF_LIFE_MS);
}

/** Score added for past use: grows with the log of the decayed count, capped at MAX_BOOST (0 without history). */
export function boost(e: UseEntry | undefined, now: number): number {
  if (!e) return 0;
  return Math.min(MAX_BOOST, Math.round(10 * Math.log2(1 + decayed(e, now))));
}

/** The history after picking `doc` at `now`: its entry first, weight +1; capped by dropping the least valuable. */
export function recordUse(history: UseEntry[], doc: Pick<SearchDoc, "id" | "group" | "label" | "detail" | "action">, now: number): UseEntry[] {
  const prev = history.find((e) => e.id === doc.id);
  const entry: UseEntry = {
    id: doc.id,
    group: doc.group === "Recent" ? (prev?.group ?? "Commands") : doc.group,
    label: doc.label,
    detail: doc.detail,
    action: doc.action,
    weight: (prev ? decayed(prev, now) : 0) + 1,
    last: now,
  };
  const rest = history.filter((e) => e.id !== doc.id);
  while (rest.length >= MAX_HISTORY) {
    let worst = 0;
    for (let i = 1; i < rest.length; i++) if (decayed(rest[i]!, now) < decayed(rest[worst]!, now)) worst = i;
    rest.splice(worst, 1);
  }
  return [entry, ...rest];
}

/** Ranked hits for `query` over `docs`, grouped (best group first), ≤5 per group. Past questions for Alfred in the
 *  history match like commands. Empty query: recent picks (newest first), then commands and pages. */
export function rank(query: string, docs: SearchDoc[], history: UseEntry[], now: number): { group: SearchGroup; hits: SearchHit[] }[] {
  const q = query.trim();
  const used = new Map(history.map((e) => [e.id, e]));
  const byId = new Map(docs.map((d) => [d.id, d]));
  const hit = (d: Pick<SearchDoc, "id" | "group" | "label" | "detail" | "action">, s: number): SearchHit => ({
    id: d.id,
    group: d.group,
    label: d.label,
    detail: d.detail,
    action: d.action,
    score: s,
  });

  if (!q) {
    // Live doc when it still exists (fresh label / detail); asks live only in the history; gone entities drop out.
    const recent = [...history]
      .sort((a, b) => b.last - a.last)
      .flatMap((e) => {
        const d = byId.get(e.id) ?? (e.action.kind === "ask" ? e : undefined);
        return d ? [{ ...hit(d, 1), group: "Recent" as const }] : [];
      })
      .slice(0, RECENT_LIMIT);
    const shown = new Set(recent.map((h) => h.id));
    const rest = docs
      .filter((d) => (d.group === "Commands" || d.group === "Pages") && !shown.has(d.id))
      .map((d) => hit(d, 1 + boost(used.get(d.id), now)));
    return group([...recent, ...rest], 20);
  }

  const asks: SearchDoc[] = history
    .filter((e) => e.action.kind === "ask" && !byId.has(e.id))
    .map((e) => ({ id: e.id, group: "Commands", label: e.label, detail: e.detail, terms: [e.action.kind === "ask" ? e.action.query : ""], action: e.action }));
  const scored = [...docs, ...asks].flatMap((d) => {
    // The name ranks first; ids, areas and hints only break ties below it.
    const s = Math.max(score(q, d.label), Math.floor(score(q, ...d.terms) * 0.6));
    return s ? [hit(d, s + boost(used.get(d.id), now))] : [];
  });
  return group(scored, PER_GROUP);
}

function group(hits: SearchHit[], cap: number): { group: SearchGroup; hits: SearchHit[] }[] {
  return ORDER.map((g) => ({
    group: g,
    hits: hits
      .filter((h) => h.group === g)
      // Recent keeps its order (newest first); elsewhere best score, then name.
      .sort((a, b) => (g === "Recent" ? 0 : b.score - a.score || a.label.localeCompare(b.label)))
      .slice(0, cap),
  }))
    .filter((g) => g.hits.length > 0)
    .map((g, i) => ({ ...g, order: i, best: g.hits[0]!.score }))
    .sort((a, b) => (a.group === "Recent" ? -1 : b.group === "Recent" ? 1 : b.best - a.best || a.order - b.order))
    .map(({ group: g, hits: h }) => ({ group: g, hits: h }));
}

/** History from its stored JSON; anything malformed is dropped. */
export function parseHistory(raw: string | null): UseEntry[] {
  if (!raw) return [];
  try {
    const v: unknown = JSON.parse(raw);
    if (!Array.isArray(v)) return [];
    return v
      .filter(
        (e): e is UseEntry =>
          !!e &&
          typeof e.id === "string" &&
          typeof e.label === "string" &&
          ORDER.includes(e.group) &&
          typeof e.weight === "number" &&
          Number.isFinite(e.weight) &&
          typeof e.last === "number" &&
          !!e.action &&
          typeof e.action.kind === "string",
      )
      .slice(0, MAX_HISTORY);
  } catch {
    return [];
  }
}

/** Browser only (handlers / effects): the stored history. */
export function loadHistory(): UseEntry[] {
  try {
    return parseHistory(localStorage.getItem(STORAGE_KEY));
  } catch {
    return [];
  }
}

/** Browser only: remember a pick (storage full / blocked: silently not remembered). */
export function rememberUse(doc: Pick<SearchDoc, "id" | "group" | "label" | "detail" | "action">): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(recordUse(loadHistory(), doc, Date.now())));
  } catch {
    /* private mode / quota */
  }
}
