// Raw dashboard config editor helpers (docs/dashboards.md): the line of a hub error path (`views[1].sections[0].cards[2]`)
// in block-style YAML, and the start offset of a line. Pure (unit-tested in rawConfig.test.ts). Flow style / JSON text
// gives no line (the error still shows its path).

/** `views[1].cards[0].type` → ["views", 1, "cards", 0, "type"]. */
export function parsePath(path: string): (string | number)[] {
  const out: (string | number)[] = [];
  for (const m of path.matchAll(/([^.[\]]+)|\[(\d+)\]/g)) out.push(m[2] !== undefined ? Number(m[2]) : m[1]);
  return out;
}

interface Line {
  /** Column of the first non-space character; -1 for blank / comment lines. */
  first: number;
  /** Starts with a sequence dash ("- "). */
  dash: boolean;
  /** Column of the content after any dash. */
  col: number;
  /** Mapping key on this line (after a dash), if any. */
  key: string | null;
}

function lex(text: string): Line[] {
  return text.split("\n").map((raw) => {
    const first = raw.search(/\S/);
    if (first < 0 || raw[first] === "#") return { first: -1, dash: false, col: -1, key: null };
    let col = first;
    let rest = raw.slice(first);
    const dash = /^-(\s|$)/.test(rest);
    while (/^-(\s|$)/.test(rest)) {
      const skip = rest.match(/^-\s*/)![0].length;
      col += skip;
      rest = rest.slice(skip);
    }
    const m = rest.match(/^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#:'"][^:#]*?)\s*:(\s|$)/);
    const key = m ? m[1].replace(/^["']|["']$/g, "") : null;
    return { first, dash, col, key };
  });
}

/** The 1-based line of `path` in block-style YAML `text`, or null when it cannot be found. */
export function yamlLineOf(text: string, path: string): number | null {
  const lines = lex(text);
  const segs = parsePath(path);
  if (segs[0] === "dashboard") return 1;
  let from = 0;
  let to = lines.length;
  /** Column of the current mapping's keys (-1 = take the first content line's). */
  let col = -1;
  let at = -1;
  for (const seg of segs) {
    if (typeof seg === "string") {
      let found = -1;
      for (let i = from; i < to; i++) {
        const l = lines[i];
        if (l.first < 0) continue;
        if (col < 0) col = l.col;
        if (l.key === seg && l.col === col) {
          found = i;
          break;
        }
      }
      if (found < 0) return null;
      at = found;
      // The value: following lines indented deeper (or a sequence at the key's own indent).
      const keyCol = lines[found].col;
      let end = found + 1;
      while (end < to) {
        const l = lines[end];
        if (l.first >= 0 && (l.first < keyCol || (l.first === keyCol && !l.dash))) break;
        end++;
      }
      from = found + 1;
      to = end;
      col = -1;
    } else {
      let dashCol = -1;
      let n = -1;
      let found = -1;
      for (let i = from; i < to; i++) {
        const l = lines[i];
        if (l.first < 0) continue;
        if (dashCol < 0) {
          if (!l.dash) return null;
          dashCol = l.first;
        }
        if (l.dash && l.first === dashCol && ++n === seg) {
          found = i;
          break;
        }
      }
      if (found < 0) return null;
      at = found;
      let end = found + 1;
      while (end < to) {
        const l = lines[end];
        if (l.first >= 0 && l.first <= dashCol) break;
        end++;
      }
      // The item's mapping starts on the dash line itself.
      from = found;
      to = end;
      col = lines[found].col;
    }
  }
  return at < 0 ? null : at + 1;
}

/** Character offsets [start, end) of 1-based `line` in `text` (clamped). */
export function lineRange(text: string, line: number): [number, number] {
  let start = 0;
  for (let i = 1; i < line; i++) {
    const nl = text.indexOf("\n", start);
    if (nl < 0) return [text.length, text.length];
    start = nl + 1;
  }
  const nl = text.indexOf("\n", start);
  return [start, nl < 0 ? text.length : nl];
}
