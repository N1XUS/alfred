// i18n: strict
// Developer tools: "Explain with Alfred" questions and the template result type. Pure: unit-tested by `npm test`.
import { t } from "./i18n.ts";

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
