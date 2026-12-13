// Template editor helpers (Developer tools › Template): what to complete / explain at the cursor, and where a hub
// render error points. Pure (no DOM, no CodeMirror): unit-tested by `npm test`, used by components/code/jinja.ts.

/** One entry of the hub's template reference (`GET /api/template/help`, crates/alfred/src/template/help.rs). */
export interface TemplateHelpEntry {
  kind: "function" | "filter" | "test" | "global" | "property" | "method";
  name: string;
  signature: string;
  example: string;
  returns: string;
  /** Added by Alfred (Home Assistant flavour), not a Jinja builtin. */
  hub: boolean;
  alias_of?: string;
  /** English description; `i18n.description` is its `hub.*` catalog key. */
  description: string;
  i18n?: { description?: string };
}

/** Functions whose first argument is an entity id (`expand` takes ids in every argument). */
const ENTITY_ARG0 = new Set(["states", "is_state", "state_attr", "is_state_attr", "has_value", "area_name"]);
/** Functions whose second argument is an attribute of the first argument's entity. */
const ATTR_ARG1 = new Set(["state_attr", "is_state_attr"]);
/** Functions whose first argument is an area id / name. */
const AREA_ARG0 = new Set(["area_entities"]);

/** What the cursor is completing. `from`: where the replaced text starts; `prefix`: what is typed so far. */
export type CompletionContext =
  | { kind: "entity"; from: number; prefix: string }
  | { kind: "attribute"; from: number; prefix: string; entityId: string }
  | { kind: "area"; from: number; prefix: string }
  | { kind: "domain"; from: number; prefix: string }
  | { kind: "object"; from: number; prefix: string; domain: string }
  | { kind: "state_field"; from: number; prefix: string }
  | { kind: "member"; from: number; prefix: string }
  | { kind: "filter"; from: number; prefix: string }
  | { kind: "test"; from: number; prefix: string }
  | { kind: "name"; from: number; prefix: string };

/** Start of the Jinja tag (`{{` / `{%`) the position is in, or -1 (plain text or a `{# comment #}`). */
export function tagStart(text: string, pos: number): number {
  let open = -1;
  let comment = false;
  let i = 0;
  while (i < pos) {
    const two = text.slice(i, i + 2);
    if (open < 0) {
      if (two === "{{" || two === "{%" || two === "{#") {
        open = i;
        comment = two === "{#";
        i += 2;
        continue;
      }
    } else if ((!comment && (two === "}}" || two === "%}")) || (comment && two === "#}")) {
      open = -1;
      comment = false;
      i += 2;
      continue;
    }
    i++;
  }
  return open >= 0 && !comment ? open : -1;
}

interface Call {
  fn: string;
  arg: number;
  /** The string literal given as the first argument (entity id of `state_attr`). */
  first: string | null;
}

interface Scan {
  calls: Call[];
  /** Index of the opening quote when `pos` is inside a string literal, else -1. */
  stringStart: number;
}

/** Walk a tag from `start` to `pos`: open calls / brackets and whether `pos` is inside a string. */
function scan(text: string, start: number, pos: number): Scan {
  const calls: Call[] = [];
  let i = start + 2;
  while (i < pos) {
    const c = text[i];
    if (c === "'" || c === '"') {
      let j = i + 1;
      while (j < pos && text[j] !== c) j += text[j] === "\\" ? 2 : 1;
      if (j >= pos) return { calls, stringStart: i };
      const top = calls[calls.length - 1];
      if (top && top.arg === 0 && top.first === null) top.first = text.slice(i + 1, j);
      i = j + 1;
      continue;
    }
    if (c === "(") {
      const m = /([A-Za-z_]\w*)\s*$/.exec(text.slice(start + 2, i));
      calls.push({ fn: m ? m[1] : "", arg: 0, first: null });
    } else if (c === "[") calls.push({ fn: "[", arg: 0, first: null });
    else if (c === ")" || c === "]") calls.pop();
    else if (c === ",") {
      const top = calls[calls.length - 1];
      if (top) top.arg++;
    }
    i++;
  }
  return { calls, stringStart: -1 };
}

/** What to complete at `pos`, or null (plain text, a comment, or a string that takes no ids). */
export function completionContext(text: string, pos: number): CompletionContext | null {
  const start = tagStart(text, pos);
  if (start < 0) return null;
  const { calls, stringStart } = scan(text, start, pos);
  if (stringStart >= 0) {
    const from = stringStart + 1;
    const prefix = text.slice(from, pos);
    let call = calls[calls.length - 1];
    // `expand(['a', '…'])`, `is_state(x, ['on', …])`: a list inside the call.
    if (call?.fn === "[") call = calls[calls.length - 2];
    if (!call) return null;
    if (call.fn === "expand") return { kind: "entity", from, prefix };
    if (call.arg === 0 && ENTITY_ARG0.has(call.fn)) return { kind: "entity", from, prefix };
    if (call.arg === 0 && AREA_ARG0.has(call.fn)) return { kind: "area", from, prefix };
    if (call.arg === 1 && ATTR_ARG1.has(call.fn) && call.first) return { kind: "attribute", from, prefix, entityId: call.first };
    return null;
  }
  const word = /[A-Za-z_]\w*$/.exec(text.slice(start + 2, pos))?.[0] ?? "";
  const from = pos - word.length;
  const before = text.slice(start + 2, from);
  if (before.endsWith(".")) {
    if (/(?:^|[^\w.])states\.$/.test(before)) return { kind: "domain", from, prefix: word };
    const obj = /(?:^|[^\w.])states\.([a-z_]+)\.$/.exec(before);
    if (obj) return { kind: "object", from, prefix: word, domain: obj[1] };
    if (/(?:^|[^\w.])states\.[a-z_]+\.[a-z0-9_]+\.$/.test(before) || /(?:to_state|from_state)\.$/.test(before)) return { kind: "state_field", from, prefix: word };
    return { kind: "member", from, prefix: word };
  }
  const trimmed = before.trimEnd();
  if (trimmed.endsWith("|")) return { kind: "filter", from, prefix: word };
  if (/(?:^|\W)is(?:\s+not)?$/.test(trimmed) && before !== trimmed) return { kind: "test", from, prefix: word };
  if (/\d$/.test(before)) return null;
  return { kind: "name", from, prefix: word };
}

/** What a hover / focus hint describes at `pos`. */
export type TokenInfo =
  | { kind: "entity"; id: string; from: number; to: number }
  | { kind: "filter" | "test" | "member" | "name"; name: string; from: number; to: number };

const ENTITY_ID = /^[a-z_]+\.[a-z0-9_]+$/;

/** The token under `pos` inside a Jinja tag: an entity id (in quotes or `states.domain.id`) or a name. */
export function tokenAt(text: string, pos: number): TokenInfo | null {
  const start = tagStart(text, pos);
  if (start < 0) return null;
  const { stringStart } = scan(text, start, pos);
  if (stringStart >= 0) {
    const q = text[stringStart];
    const end = text.indexOf(q, pos);
    const value = text.slice(stringStart + 1, end < 0 ? pos : end);
    return ENTITY_ID.test(value) ? { kind: "entity", id: value, from: stringStart + 1, to: stringStart + 1 + value.length } : null;
  }
  let from = pos;
  let to = pos;
  while (from > start && /\w/.test(text[from - 1])) from--;
  while (to < text.length && /\w/.test(text[to])) to++;
  if (from === to || /^\d/.test(text.slice(from, to))) return null;
  const name = text.slice(from, to);
  const before = text.slice(start + 2, from);
  // `states.light.kitchen` (on either of the last two parts) is the entity.
  const path = /(?:^|[^\w.])states\.([a-z_]+)\.$/.exec(before);
  if (path) return { kind: "entity", id: `${path[1]}.${name}`, from: from - path[1].length - 1, to };
  const after = /^\.([a-z0-9_]+)/.exec(text.slice(to));
  if (after && /(?:^|[^\w.])states\.$/.test(before)) return { kind: "entity", id: `${name}.${after[1]}`, from, to: to + after[0].length };
  if (before.endsWith(".")) return { kind: "member", name, from, to };
  const trimmed = before.trimEnd();
  if (trimmed.endsWith("|")) return { kind: "filter", name, from, to };
  if (/(?:^|\W)is(?:\s+not)?$/.test(trimmed)) return { kind: "test", name, from, to };
  return { kind: "name", name, from, to };
}

/** The reference entry a token names (`name` = function or global, `member` = property or method). */
export function helpFor(help: readonly TemplateHelpEntry[], token: { kind: string; name: string }): TemplateHelpEntry | undefined {
  const kinds: Record<string, TemplateHelpEntry["kind"][]> = {
    name: ["function", "global"],
    filter: ["filter"],
    test: ["test"],
    member: ["property", "method"],
  };
  const want = kinds[token.kind] ?? [];
  return help.find((e) => want.includes(e.kind) && e.name === token.name);
}

/** UTF-16 index in `text` of a UTF-8 byte offset (the hub reports byte ranges). */
export function byteToIndex(text: string, byte: number): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    if (bytes >= byte) return i;
    const c = text.codePointAt(i)!;
    bytes += c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    if (c >= 0x10000) i++;
  }
  return text.length;
}

/** Where a hub render error points, as `[from, to)` in `text`: its byte range, else its line, else null. */
export function errorRange(text: string, err: { line?: number | null; start?: number | null; end?: number | null; message?: string }): [number, number] | null {
  if (typeof err.start === "number" && typeof err.end === "number") {
    const from = Math.min(byteToIndex(text, err.start), text.length);
    let to = Math.min(byteToIndex(text, err.end), text.length);
    if (to <= from) to = Math.min(text.length, from + 1);
    if (to > from) return [from, to];
  }
  let line = typeof err.line === "number" ? err.line : null;
  if (line === null && err.message) {
    const m = /\(in [^:()]*:(\d+)\)/.exec(err.message);
    if (m) line = Number(m[1]);
  }
  if (!line || line < 1) return null;
  const lines = text.split("\n");
  if (line > lines.length) return null;
  const from = lines.slice(0, line - 1).reduce((n, l) => n + l.length + 1, 0);
  return [from, from + Math.max(lines[line - 1].length, 0)];
}

/** Text inserted for a reference entry picked from the helpers line (`states('')`, `| float(0)`, `is defined`). */
export function snippetFor(e: Pick<TemplateHelpEntry, "kind" | "name" | "signature">): { text: string; cursor: number } {
  if (e.kind === "filter") return { text: ` | ${e.name}`, cursor: 3 + e.name.length };
  if (e.kind === "test") return { text: ` is ${e.name}`, cursor: 4 + e.name.length };
  if (e.kind === "function") {
    const quoted = ENTITY_ARG0.has(e.name) || AREA_ARG0.has(e.name) || e.name === "expand";
    const text = quoted ? `${e.name}('')` : `${e.name}()`;
    return { text, cursor: e.name.length + (quoted ? 2 : 1) };
  }
  return { text: e.name, cursor: e.name.length };
}
