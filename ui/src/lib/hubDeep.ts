// Hub texts built from parts (crates/alfred/src/brief/text.rs): daily brief items, smart moves, mowing reasons,
// house import notes. Like `hubText`, but a param may itself be a text:
//   node = "plain text" | { key, params?, lower? } | { parts: node[], sep }
// and `obj.i18n[field]` is either a key (params in `obj.i18n.params`, as for `hubText`) or a node.
import { locale, t, tOr, type HubI18n, type Params } from "./i18n.ts";

type Node = string | { key?: string; params?: Record<string, unknown>; lower?: boolean; parts?: unknown[]; sep?: string };

function lowerFirst(s: string): string {
  return s ? s.charAt(0).toLocaleLowerCase(locale()) + s.slice(1) : s;
}

function isNode(v: unknown): v is Exclude<Node, string> {
  return typeof v === "object" && v !== null && ("key" in v || "parts" in v);
}

/** Params with nested texts rendered. */
function resolve(params: Record<string, unknown> | undefined): Params | undefined {
  if (!params) return undefined;
  const out: Params = {};
  for (const [k, v] of Object.entries(params)) {
    out[k] = isNode(v) ? renderHubNode(v) : (v as Params[string]);
  }
  return out;
}

/** One text node in the reader's language (`fallback` when its key is unknown). */
export function renderHubNode(node: unknown, fallback = ""): string {
  if (typeof node === "string") return node;
  if (!isNode(node)) return fallback;
  if (node.parts) {
    return node.parts
      .map((p) => renderHubNode(p))
      .filter(Boolean)
      .join(node.sep ?? " ");
  }
  const p = resolve(node.params);
  const s = fallback ? tOr(`hub.${node.key}`, fallback, p) : t(`hub.${node.key}`, p);
  return node.lower ? lowerFirst(s) : s;
}

/** `obj[field]` in the reader's language: `obj.i18n[field]` (a key or a text node), else the English field. */
export function hubDeep(obj: object & { i18n?: HubI18n | Record<string, unknown> | null }, field: string): string {
  const english = String((obj as Record<string, unknown>)[field] ?? "");
  const i18n = obj.i18n as Record<string, unknown> | null | undefined;
  const v = i18n?.[field];
  if (typeof v === "string") return tOr(`hub.${v}`, english, resolve(i18n?.params as Record<string, unknown> | undefined));
  if (isNode(v)) return renderHubNode(v, english);
  return english;
}
