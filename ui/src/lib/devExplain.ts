// i18n: strict
// Developer tools: "Explain with Alfred" questions and the template result type. Pure: unit-tested by `npm test`.
import type { State } from "../api/types.ts";
import { t } from "./i18n.ts";
import type { TemplateHelpEntry } from "./templateEditor.ts";

/** Longest JSON block sent to the chat; longer payloads are cut (the assistant can look the rest up). */
export const EXPLAIN_MAX = 3000;

export type ExplainKind = "state" | "response" | "template" | "event";

/** The question's first sentence per kind (catalog keys; asked in the reader's language). */
const INTRO: Record<ExplainKind, string> = {
  state: "developer.explain.intro_state",
  response: "developer.explain.intro_response",
  template: "developer.explain.intro_template",
  event: "developer.explain.intro_event",
};

/** Pretty JSON of `v`, cut to `max` characters. */
export function clippedJson(v: unknown, max = EXPLAIN_MAX): string {
  const s = typeof v === "string" ? v : (JSON.stringify(v, null, 2) ?? "null");
  return s.length > max ? `${s.slice(0, max)}\n${t("developer.explain.cut", { n: s.length - max })}` : s;
}

/** The chat question for a developer-tools result: an intro, a subject line and the payload in a code block. */
export function explainPrompt(kind: ExplainKind, subject: string, payload: unknown): string {
  const lang = typeof payload === "string" ? "" : "json";
  return `${t(INTRO[kind])}\n\n${subject}\n\n\`\`\`${lang}\n${clippedJson(payload)}\n\`\`\``;
}

/** What a rendered template reads as (templates render to text; numbers, booleans, lists and mappings are parsed). */
export function templateResultType(result: string): "number" | "boolean" | "list" | "mapping" | "none" | "text" {
  const s = result.trim();
  if (s === "") return "text";
  if (s === "None" || s === "null") return "none";
  if (s === "True" || s === "False" || s === "true" || s === "false") return "boolean";
  if (/^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/.test(s)) return "number";
  if ((s.startsWith("[") && s.endsWith("]")) || (s.startsWith("{") && s.endsWith("}"))) {
    try {
      const v: unknown = JSON.parse(s);
      return Array.isArray(v) ? "list" : "mapping";
    } catch {
      return "text";
    }
  }
  return "text";
}

// ---------------------------------------------------------------- "Explain with Alfred" for templates

/** Most entities described in a template explanation (the rest are counted). */
export const EXPLAIN_ENTITY_CAP = 30;
/** Entities listed per `states.<domain>` the template loops over. */
const DOMAIN_SAMPLE = 8;

/** Entity-like id in a template: `'light.kitchen'` (`quoted`) or `states.light.kitchen`. Same rule as the hub's `referenced_entities`. */
export interface TemplateRef {
  id: string;
  quoted: boolean;
}

/** Entity ids a template names (quoted ids and `states.domain.object_id`) plus the domains it reads as a whole (`states.light`). */
export function templateRefs(template: string): { entities: TemplateRef[]; domains: string[] } {
  const seen = new Map<string, TemplateRef>();
  for (const m of template.matchAll(/(['"])([a-z_]+\.[a-z0-9_]+)\1/g)) if (!seen.has(m[2])) seen.set(m[2], { id: m[2], quoted: true });
  const domains = new Set<string>();
  for (const m of template.matchAll(/(?<![\w.])states\.([a-z_]+)(?:\.([a-z0-9_]+))?/g)) {
    // `states.light.kitchen.state`: the third part is a state field, not an object id.
    if (m[2] && !["state", "attributes", "entity_id", "last_changed", "last_updated"].includes(m[2])) {
      const id = `${m[1]}.${m[2]}`;
      if (!seen.has(id)) seen.set(id, { id, quoted: false });
    } else domains.add(m[1]);
  }
  return { entities: [...seen.values()], domains: [...domains] };
}

/** What the explanation may know about the home: only what the signed-in user can see (the UI's state store is filtered by the hub). */
export interface ExplainHome {
  state: (id: string) => State | undefined;
  domain: (domain: string) => State[];
  name: (id: string, st?: State) => string;
}

export interface TemplateExplainInput {
  template: string;
  result: string | null;
  error: string;
  help: readonly TemplateHelpEntry[];
  home: ExplainHome;
  /** Language the answer should be in (its own name, e.g. "Українська"). */
  language: string;
}

function stateLine(id: string, st: State | undefined, home: ExplainHome): string {
  if (!st) return `- ${id}: ${t("developer.explain.tpl_missing")}`;
  return `- ${id} "${home.name(id, st)}" = ${st.state} (last_changed ${st.last_changed})`;
}

/**
 * The chat question for "Explain with Alfred" on the Template tab: the template, the hub's result or error, the
 * entities it uses with their current state (only ones the user can see; capped), the reference of the Alfred
 * functions it calls, and what to answer (line by line in this home, mistakes, a fix, where to use it).
 */
export function templateExplainPrompt(input: TemplateExplainInput): string {
  const { template, home } = input;
  const out: string[] = [t("developer.explain.tpl_intro", { language: input.language }), ""];
  out.push("```jinja", clippedJson(template), "```", "");
  if (input.error) out.push(t("developer.template.explain_failed", { error: input.error }), "");
  else if (input.result !== null) out.push(t("developer.explain.tpl_result"), "```", clippedJson(input.result || " ", 1500), "```", "");

  const refs = templateRefs(template);
  const lines: string[] = [];
  let extra = 0;
  for (const r of refs.entities) {
    // Unquoted look-alikes (`ns.count`, `trigger.to_state`) are only listed when they are real entities.
    const st = home.state(r.id);
    if (!st && !r.quoted) continue;
    if (lines.length >= EXPLAIN_ENTITY_CAP) extra++;
    else lines.push(stateLine(r.id, st, home));
  }
  for (const d of refs.domains) {
    const all = home.domain(d);
    const counts = new Map<string, number>();
    for (const s of all) counts.set(s.state, (counts.get(s.state) ?? 0) + 1);
    const summary = [...counts].map(([s, n]) => `${n} ${s}`).join(", ");
    lines.push(`- states.${d}: ${t("developer.explain.tpl_domain", { n: all.length })}${summary ? ` (${summary})` : ""}`);
    for (const s of all.slice(0, DOMAIN_SAMPLE)) {
      if (lines.length >= EXPLAIN_ENTITY_CAP) {
        extra++;
        continue;
      }
      lines.push(`  ${stateLine(s.entity_id, s, home)}`);
    }
    extra += Math.max(0, all.length - DOMAIN_SAMPLE);
  }
  if (lines.length) {
    out.push(t("developer.explain.tpl_entities"), ...lines);
    if (extra > 0) out.push(t("developer.explain.tpl_more", { n: extra }));
    out.push("");
  }

  // Reference: the functions / filters / tests the template uses, with Alfred's own semantics.
  const used = input.help.filter((e) => !e.alias_of && new RegExp(`(?<![\\w.])${e.name}(?![\\w])`).test(template) && e.kind !== "property");
  if (used.length) {
    out.push(t("developer.explain.tpl_reference"));
    for (const e of used.slice(0, 25)) out.push(`- ${e.kind} ${e.signature}: ${e.description}`);
    out.push("");
  }
  const hubFns = input.help.filter((e) => e.hub && (e.kind === "function" || e.kind === "filter" || e.kind === "global")).map((e) => e.name);
  if (hubFns.length) out.push(t("developer.explain.tpl_available", { names: hubFns.join(", ") }), "");
  out.push(t("developer.explain.tpl_ask"));
  return out.join("\n");
}
