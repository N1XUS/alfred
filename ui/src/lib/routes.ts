// Pure routing helpers shared by the page switch (pages/index.tsx) and the nav model (lib/nav.ts): legacy URLs that
// moved, and the role filter of the nav tree. No imports, so `npm test` can run them under plain Node.

/**
 * Where an old URL lives now (bookmarks, deep links, links in hub messages), or null when it is current.
 * `path` is the hash path without the query (`/ai-mcp`, `/settings/ai/models`); the caller keeps the query.
 */
export function legacyRedirect(path: string): string | null {
  const segs = path.split("/").filter(Boolean);
  const [a, b, ...rest] = segs;
  // History was a bare alias of the Logbook's second tab: it is now that tab's own URL.
  if (a === "history" && segs.length === 1) return "/logbook/history";
  // "AI & MCP" (a Devices page) and Settings › AI are one Settings › Assistant section.
  if (a === "ai-mcp") return "/settings/assistant";
  if (a === "settings" && b === "ai") return ["/settings/assistant", ...rest.map(encodeURIComponent)].join("/");
  return null;
}

/** A nav entry as far as visibility goes: admin-only entries are hidden from members, restricted users and guests. */
export interface NavNode {
  admin?: boolean;
  items?: NavNode[];
}

/**
 * The entries one user sees: admin-only ones dropped (also inside groups), groups left empty dropped. A group with a
 * single child left keeps it (the caller renders that as a plain link).
 */
export function visibleNav<T extends NavNode>(nodes: T[], admin: boolean): T[] {
  const out: T[] = [];
  for (const n of nodes) {
    if (n.admin && !admin) continue;
    if (!n.items) {
      out.push(n);
      continue;
    }
    const items = visibleNav(n.items, admin);
    if (items.length) out.push(withItems(n, items));
  }
  return out;
}

/** A copy of `n` with other `items`, keeping its getters (translated labels are read when rendering, not now). */
function withItems<T extends NavNode>(n: T, items: NavNode[]): T {
  const copy = Object.create(Object.getPrototypeOf(n)) as T;
  Object.defineProperties(copy, Object.getOwnPropertyDescriptors(n));
  Object.defineProperty(copy, "items", { value: items, enumerable: true, configurable: true, writable: true });
  return copy;
}
