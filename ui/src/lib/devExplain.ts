// Developer tools: "Explain with Alfred" questions and the template result type. Pure: unit-tested by `npm test`.

/** Longest JSON block sent to the chat; longer payloads are cut (the assistant can look the rest up). */
export const EXPLAIN_MAX = 3000;

export type ExplainKind = "state" | "response" | "template" | "event";

const INTRO: Record<ExplainKind, string> = {
  state: "Explain this entity state from my hub's developer tools: what it means and anything that looks wrong.",
  response: "Explain this action call and its response from my hub's developer tools.",
  template: "Explain this template and the result it rendered in my hub's developer tools.",
  event: "Explain this event from my hub's event bus: what fired it and what it means.",
};

/** Pretty JSON of `v`, cut to `max` characters. */
export function clippedJson(v: unknown, max = EXPLAIN_MAX): string {
  const s = typeof v === "string" ? v : (JSON.stringify(v, null, 2) ?? "null");
  return s.length > max ? `${s.slice(0, max)}\n… (cut, ${s.length - max} more characters)` : s;
}

/** The chat question for a developer-tools result: an intro, a subject line and the payload in a code block. */
export function explainPrompt(kind: ExplainKind, subject: string, payload: unknown): string {
  const lang = typeof payload === "string" ? "" : "json";
  return `${INTRO[kind]}\n\n${subject}\n\n\`\`\`${lang}\n${clippedJson(payload)}\n\`\`\``;
}

/** What a rendered template reads as (templates render to text; numbers, booleans, lists and mappings are parsed). */
export function templateResultType(result: string): "number" | "boolean" | "list" | "mapping" | "none" | "text" {
  const t = result.trim();
  if (t === "") return "text";
  if (t === "None" || t === "null") return "none";
  if (t === "True" || t === "False" || t === "true" || t === "false") return "boolean";
  if (/^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/.test(t)) return "number";
  if ((t.startsWith("[") && t.endsWith("]")) || (t.startsWith("{") && t.endsWith("}"))) {
    try {
      const v: unknown = JSON.parse(t);
      return Array.isArray(v) ? "list" : "mapping";
    } catch {
      return "text";
    }
  }
  return "text";
}
