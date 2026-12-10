// A small YAML subset for the developer tools (service data, event data, state attributes), so people can paste the
// YAML they know from Home Assistant docs. Pure: unit-tested by `npm test`.
//
// Supported: block mappings and sequences (any consistent indentation), `- key: value` items, plain / 'single' /
// "double" quoted scalars, null / true / false / numbers, flow collections (`[1, 2]`, `{a: 1}`), `#` comments and
// `|` / `>` block scalars. Not supported (an error, never a silent misread): anchors, aliases, tags, multi-document
// streams, complex keys.

export type DataFormat = "json" | "yaml";

export class YamlError extends Error {
  constructor(message: string, line?: number) {
    super(line === undefined ? message : `Line ${line}: ${message}`);
    this.name = "YamlError";
  }
}

interface Line {
  indent: number;
  text: string;
  /** 1-based line number in the source. */
  n: number;
}

/** Cut a `#` comment (at the start or after whitespace, outside quotes). */
function stripComment(text: string): string {
  let quote: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if (quote) {
      if (c === "\\" && quote === '"') i++;
      else if (c === quote) quote = null;
    } else if (c === '"' || c === "'") {
      // A quote opens a quoted scalar only at a token start (`it's` is plain text).
      if (i === 0 || /[\s:,[{-]/.test(text[i - 1]!)) quote = c;
    } else if (c === "#" && (i === 0 || /\s/.test(text[i - 1]!))) {
      return text.slice(0, i).trimEnd();
    }
  }
  return text.trimEnd();
}

function structuralLines(raw: string[]): Line[] {
  const out: Line[] = [];
  raw.forEach((r, idx) => {
    if (/^\s*\t/.test(r) && r.trim()) throw new YamlError("tabs are not allowed for indentation", idx + 1);
    const text = stripComment(r);
    if (!text.trim()) return;
    if (idx === 0 && text.trim() === "---") return;
    if (text.trim() === "---" || text.trim() === "...") throw new YamlError("only one document is supported", idx + 1);
    const indent = text.length - text.trimStart().length;
    out.push({ indent, text: text.trimStart(), n: idx + 1 });
  });
  return out;
}

const isSeqItem = (t: string) => t === "-" || t.startsWith("- ");

const KEY_RE = /^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#'"{[\]},&*!|>%@`?-][^#]*?|-[^\s#][^#]*?)\s*:(?:\s+(.*))?$/;

/** `key: rest` of a mapping line, or null. */
function mapEntry(text: string, n: number): { key: string; rest: string } | null {
  const m = KEY_RE.exec(text);
  if (!m) return null;
  const rawKey = m[1]!;
  let key: string;
  if (rawKey.startsWith('"')) key = parseDoubleQuoted(rawKey, n);
  else if (rawKey.startsWith("'")) key = rawKey.slice(1, -1).replace(/''/g, "'");
  else key = rawKey.trim();
  return { key, rest: (m[2] ?? "").trim() };
}

function parseDoubleQuoted(s: string, n: number): string {
  try {
    return JSON.parse(s.replace(/\\'/g, "'")) as string;
  } catch {
    throw new YamlError(`bad quoted string ${s}`, n);
  }
}

const NUM_RE = /^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/;

/** A plain (unquoted, non-flow) scalar. */
function plainScalar(s: string): unknown {
  const t = s.trim();
  if (t === "" || t === "~" || t === "null" || t === "Null" || t === "NULL") return null;
  if (t === "true" || t === "True" || t === "TRUE") return true;
  if (t === "false" || t === "False" || t === "FALSE") return false;
  // Leading zeros ("007", "08") stay text: ids and codes, not numbers.
  if (NUM_RE.test(t) && !/^[-+]?0\d/.test(t)) return Number(t);
  if (/^[&*!]/.test(t)) throw new YamlError(`anchors, aliases and tags are not supported (${t})`);
  return t;
}

/** An inline value: quoted, flow collection or plain scalar. */
function inlineValue(s: string, n: number): unknown {
  const t = s.trim();
  if (t.startsWith('"')) {
    const end = closingQuote(t, '"');
    if (end !== t.length - 1) throw new YamlError(`unexpected text after a quoted string`, n);
    return parseDoubleQuoted(t, n);
  }
  if (t.startsWith("'")) {
    const end = closingQuote(t, "'");
    if (end !== t.length - 1) throw new YamlError(`unexpected text after a quoted string`, n);
    return t.slice(1, -1).replace(/''/g, "'");
  }
  if (t.startsWith("[") || t.startsWith("{")) {
    const p = new FlowParser(t, n);
    const v = p.value();
    p.end();
    return v;
  }
  try {
    return plainScalar(t);
  } catch (e) {
    throw new YamlError((e as Error).message, n);
  }
}

/** Index of the quote closing the one at 0 (-1 when unclosed). */
function closingQuote(s: string, q: string): number {
  for (let i = 1; i < s.length; i++) {
    if (q === '"' && s[i] === "\\") {
      i++;
      continue;
    }
    if (s[i] === q) {
      if (q === "'" && s[i + 1] === "'") {
        i++;
        continue;
      }
      return i;
    }
  }
  return -1;
}

class FlowParser {
  i = 0;
  private s: string;
  private n: number;
  constructor(s: string, n: number) {
    this.s = s;
    this.n = n;
  }
  private ws() {
    while (this.i < this.s.length && /\s/.test(this.s[this.i]!)) this.i++;
  }
  private fail(msg: string): never {
    throw new YamlError(msg, this.n);
  }
  end() {
    this.ws();
    if (this.i < this.s.length) this.fail(`unexpected "${this.s.slice(this.i, this.i + 10)}"`);
  }
  value(): unknown {
    this.ws();
    const c = this.s[this.i];
    if (c === "[") return this.seq();
    if (c === "{") return this.map();
    if (c === '"' || c === "'") return this.quoted();
    return this.plain(false);
  }
  private quoted(): string {
    const rest = this.s.slice(this.i);
    const q = rest[0]!;
    const end = closingQuote(rest, q);
    if (end < 0) this.fail("unclosed quote");
    const tok = rest.slice(0, end + 1);
    this.i += end + 1;
    return q === '"' ? parseDoubleQuoted(tok, this.n) : tok.slice(1, -1).replace(/''/g, "'");
  }
  private plain(isKey: boolean): unknown {
    const start = this.i;
    while (this.i < this.s.length) {
      const c = this.s[this.i]!;
      if (c === "," || c === "]" || c === "}") break;
      if (isKey && c === ":" && /[\s,}]|$/.test(this.s[this.i + 1] ?? "")) break;
      this.i++;
    }
    const tok = this.s.slice(start, this.i).trim();
    if (isKey) return tok;
    try {
      return plainScalar(tok);
    } catch (e) {
      return this.fail((e as Error).message);
    }
  }
  private seq(): unknown[] {
    this.i++;
    const out: unknown[] = [];
    this.ws();
    if (this.s[this.i] === "]") {
      this.i++;
      return out;
    }
    for (;;) {
      out.push(this.value());
      this.ws();
      const c = this.s[this.i++];
      if (c === "]") return out;
      if (c !== ",") this.fail("expected , or ] in a list");
      this.ws();
      if (this.s[this.i] === "]") {
        this.i++;
        return out;
      }
    }
  }
  private map(): Record<string, unknown> {
    this.i++;
    const out: Record<string, unknown> = {};
    this.ws();
    if (this.s[this.i] === "}") {
      this.i++;
      return out;
    }
    for (;;) {
      this.ws();
      const c0 = this.s[this.i];
      const key = c0 === '"' || c0 === "'" ? this.quoted() : String(this.plain(true));
      if (!key) this.fail("empty key in a mapping");
      this.ws();
      let v: unknown = null;
      if (this.s[this.i] === ":") {
        this.i++;
        this.ws();
        v = this.s[this.i] === "," || this.s[this.i] === "}" ? null : this.value();
      }
      out[key] = v;
      this.ws();
      const c = this.s[this.i++];
      if (c === "}") return out;
      if (c !== ",") this.fail("expected , or } in a mapping");
      this.ws();
      if (this.s[this.i] === "}") {
        this.i++;
        return out;
      }
    }
  }
}

class BlockParser {
  i = 0;
  private lines: Line[];
  private raw: string[];
  constructor(lines: Line[], raw: string[]) {
    this.lines = lines;
    this.raw = raw;
  }

  done(): boolean {
    return this.i >= this.lines.length;
  }
  cur(): Line {
    return this.lines[this.i]!;
  }

  block(indent: number): unknown {
    const l = this.cur();
    if (isSeqItem(l.text)) return this.seq(indent);
    if (mapEntry(l.text, l.n)) return this.map(indent);
    this.i++;
    if (!this.done() && this.cur().indent > indent) throw new YamlError("multi-line plain text: quote it or use |", this.cur().n);
    return inlineValue(l.text, l.n);
  }

  /** The value after `key:` / `-` when it is empty on its own line: a nested block, or null. */
  private nested(parentIndent: number, allowSameIndentSeq: boolean): unknown {
    if (this.done()) return null;
    const next = this.cur();
    if (next.indent > parentIndent) return this.block(next.indent);
    if (allowSameIndentSeq && next.indent === parentIndent && isSeqItem(next.text)) return this.seq(parentIndent);
    return null;
  }

  private seq(indent: number): unknown[] {
    const out: unknown[] = [];
    while (!this.done() && this.cur().indent === indent && isSeqItem(this.cur().text)) {
      const l = this.cur();
      const rest = l.text === "-" ? "" : l.text.slice(1).trimStart();
      if (rest === "") {
        this.i++;
        out.push(this.nested(indent, false));
      } else if (isSeqItem(rest) || mapEntry(rest, l.n)) {
        // `- key: v` / `- - x`: the rest starts a block at its own column.
        const col = indent + (l.text.length - rest.length);
        this.lines[this.i] = { indent: col, text: rest, n: l.n };
        out.push(this.block(col));
      } else {
        out.push(this.scalarAt(rest, l, indent));
      }
    }
    if (!this.done() && this.cur().indent > indent) throw new YamlError("bad indentation", this.cur().n);
    return out;
  }

  private map(indent: number): Record<string, unknown> {
    const out: Record<string, unknown> = {};
    while (!this.done() && this.cur().indent === indent) {
      const l = this.cur();
      if (isSeqItem(l.text)) throw new YamlError("a list item where a key was expected", l.n);
      const e = mapEntry(l.text, l.n);
      if (!e) throw new YamlError(`expected "key: value", got "${l.text}"`, l.n);
      if (Object.prototype.hasOwnProperty.call(out, e.key)) throw new YamlError(`duplicate key "${e.key}"`, l.n);
      if (e.rest === "") {
        this.i++;
        out[e.key] = this.nested(indent, true);
      } else {
        out[e.key] = this.scalarAt(e.rest, l, indent);
      }
    }
    if (!this.done() && this.cur().indent > indent) throw new YamlError("bad indentation", this.cur().n);
    return out;
  }

  /** An inline value on line `l` (consumes it), or a `|` / `>` block scalar (consumes its body). */
  private scalarAt(rest: string, l: Line, indent: number): unknown {
    const bs = /^([|>])([+-]?)$/.exec(rest);
    if (!bs) {
      this.i++;
      if (!this.done() && this.cur().indent > indent && !isSeqItem(this.cur().text) && !mapEntry(this.cur().text, this.cur().n))
        throw new YamlError("multi-line plain text: quote it or use |", this.cur().n);
      return inlineValue(rest, l.n);
    }
    // Block scalar: raw lines after `l` that are blank or indented deeper than the key.
    const body: string[] = [];
    let r = l.n; // raw index of the next line (l.n is 1-based)
    while (r < this.raw.length) {
      const line = this.raw[r]!;
      if (line.trim() && line.length - line.trimStart().length <= indent) break;
      body.push(line);
      r++;
    }
    while (body.length && !body[body.length - 1]!.trim()) body.pop();
    const first = body.find((b) => b.trim());
    const bi = first ? first.length - first.trimStart().length : 0;
    const content = body.map((b) => b.slice(bi));
    let text = bs[1] === "|" ? content.join("\n") : foldLines(content);
    if (bs[2] !== "-" && text) text += "\n";
    // Skip the structural lines inside the block.
    this.i++;
    while (!this.done() && this.cur().n <= r) this.i++;
    return text;
  }
}

function foldLines(lines: string[]): string {
  let out = "";
  for (let k = 0; k < lines.length; k++) {
    const t = lines[k]!;
    if (!t.trim()) out += "\n";
    else out += (out && !out.endsWith("\n") ? " " : "") + t;
  }
  return out;
}

/** Parse YAML (the subset above). Empty text is null. */
export function parseYaml(src: string): unknown {
  const raw = src.replace(/\r\n?/g, "\n").split("\n");
  const lines = structuralLines(raw);
  if (!lines.length) return null;
  const p = new BlockParser(lines, raw);
  const v = p.block(lines[0]!.indent);
  if (!p.done()) throw new YamlError("bad indentation", p.cur().n);
  return v;
}

// ---------- dump ----------

const SPECIAL_START = /^[-?:,[\]{}#&*!|>'"%@`\s]/;

function needsQuotes(s: string): boolean {
  if (s === "") return true;
  if (SPECIAL_START.test(s) || /\s$/.test(s)) return true;
  if (/[\n\r\t]/.test(s) || s.includes(": ") || s.endsWith(":") || s.includes(" #")) return true;
  // Text that would read back as another type.
  return plainScalarSafe(s) !== s;
}

function plainScalarSafe(s: string): unknown {
  try {
    return plainScalar(s);
  } catch {
    return null;
  }
}

function scalarText(v: unknown): string {
  if (v === null || v === undefined) return "null";
  if (typeof v === "boolean") return String(v);
  if (typeof v === "number") return Number.isFinite(v) ? String(v) : "null";
  const s = String(v);
  return needsQuotes(s) ? JSON.stringify(s) : s;
}

const isScalar = (v: unknown) => v === null || typeof v !== "object";
const isPlainObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);

/** A short list of scalars in flow style (`[255, 0, 0]`), or null. */
function flowList(v: unknown[]): string | null {
  if (!v.every(isScalar)) return null;
  const s = `[${v.map(scalarText).join(", ")}]`;
  return s.length <= 60 ? s : null;
}

function dumpLines(v: unknown, indent: number): string[] {
  const pad = " ".repeat(indent);
  if (Array.isArray(v)) {
    if (!v.length) return [`${pad}[]`];
    const out: string[] = [];
    for (const item of v) {
      if (isScalar(item)) out.push(`${pad}- ${scalarText(item)}`);
      else if (Array.isArray(item) && (flowList(item) || !item.length)) out.push(`${pad}- ${flowList(item) ?? "[]"}`);
      else if (isPlainObject(item) && !Object.keys(item).length) out.push(`${pad}- {}`);
      else {
        const inner = dumpLines(item, indent + 2);
        out.push(`${pad}- ${inner[0]!.slice(indent + 2)}`, ...inner.slice(1));
      }
    }
    return out;
  }
  if (isPlainObject(v)) {
    const keys = Object.keys(v).filter((k) => v[k] !== undefined);
    if (!keys.length) return [`${pad}{}`];
    const out: string[] = [];
    for (const k of keys) {
      const val = v[k];
      const key = scalarText(k);
      if (isScalar(val)) out.push(`${pad}${key}: ${scalarText(val)}`);
      else if (Array.isArray(val) && (!val.length || flowList(val))) out.push(`${pad}${key}: ${flowList(val) ?? "[]"}`);
      else if (isPlainObject(val) && !Object.keys(val).length) out.push(`${pad}${key}: {}`);
      else out.push(`${pad}${key}:`, ...dumpLines(val, Array.isArray(val) ? indent + 2 : indent + 2));
    }
    return out;
  }
  return [`${pad}${scalarText(v)}`];
}

/** YAML text of a JSON value (block style, short scalar lists in flow style). */
export function dumpYaml(v: unknown): string {
  return dumpLines(v, 0).join("\n");
}

// ---------- data fields ----------

/** JSON when the text starts with `{` or `[`, otherwise YAML. */
export function detectFormat(text: string): DataFormat {
  const t = text.trimStart();
  return t.startsWith("{") || t.startsWith("[") ? "json" : "yaml";
}

/** Parse JSON or YAML text (auto-detected) into any value. Empty text is null. */
export function parseAny(text: string): unknown {
  if (!text.trim()) return null;
  if (detectFormat(text) === "json") {
    try {
      return JSON.parse(text);
    } catch (e) {
      // `{a: 1}` (unquoted keys) is YAML flow style, not JSON: read it as that. Quoted-key text stays JSON.
      if (/[{,]\s*[A-Za-z_][\w.-]*\s*:/.test(text)) return parseYaml(text);
      throw new YamlError(`Invalid JSON: ${(e as Error).message}`);
    }
  }
  return parseYaml(text);
}

/** Parse a data field (JSON or YAML) that must be a mapping; empty text is `{}`. */
export function parseData(text: string): Record<string, unknown> {
  const v = parseAny(text);
  if (v === null) return {};
  if (!isPlainObject(v)) throw new YamlError("Data must be a mapping (key: value pairs), not a list or a single value");
  return v;
}

/** The text of a mapping in a format ("" for an empty mapping). */
export function formatData(v: Record<string, unknown>, format: DataFormat): string {
  if (!Object.keys(v).length) return "";
  return format === "json" ? JSON.stringify(v, null, 2) : dumpYaml(v);
}
