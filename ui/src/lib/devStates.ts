// i18n: strict
// Developer tools › States: filtering the state list. Pure: unit-tested by `npm test`.
import type { State } from "../api/types.ts";

/** At most this many rows render at once (the filter narrows the rest). */
export const STATE_ROWS = 200;

const lc = (v: unknown) => (typeof v === "string" ? v : JSON.stringify(v) ?? "").toLowerCase();

/**
 * Whether a state matches every whitespace-separated token. A plain token matches the entity id, the friendly name
 * or the state (substring, case-insensitive). `key=value` matches an attribute (`state=on` the state itself);
 * `key=` alone: the attribute exists.
 */
export function stateMatches(st: State, query: string): boolean {
  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return tokens.every((tok) => {
    const eq = tok.indexOf("=");
    if (eq > 0) {
      const key = tok.slice(0, eq);
      const want = tok.slice(eq + 1);
      if (key === "state") return st.state.toLowerCase().includes(want);
      const entry = Object.entries(st.attributes ?? {}).find(([k]) => k.toLowerCase() === key);
      return !!entry && (want === "" || lc(entry[1]).includes(want));
    }
    return st.entity_id.toLowerCase().includes(tok) || lc(st.attributes?.friendly_name ?? "").includes(tok) || st.state.toLowerCase().includes(tok);
  });
}

/** Matching states sorted by entity id; `domain` ("" = all) limits the domain. */
export function filterStates(states: readonly State[], query: string, domain = ""): State[] {
  return states
    .filter((s) => (!domain || s.entity_id.startsWith(domain + ".")) && stateMatches(s, query))
    .sort((a, b) => a.entity_id.localeCompare(b.entity_id));
}

/** Distinct domains, sorted. */
export function stateDomains(states: readonly State[]): string[] {
  return [...new Set(states.map((s) => s.entity_id.split(".")[0]!))].sort();
}

/** One line of attributes for a list row: `key: value · …`, cut to `max` characters. */
export function attributesLine(attrs: Record<string, unknown>, max = 120): string {
  const s = Object.entries(attrs)
    .filter(([k]) => k !== "friendly_name")
    .map(([k, v]) => `${k}: ${typeof v === "string" ? v : JSON.stringify(v)}`)
    .join(" · ");
  return s.length > max ? s.slice(0, max - 1) + "…" : s;
}
