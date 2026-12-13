// Alfred template (Jinja, Home Assistant flavour) support for the code editor: highlighting of {{ }}, {% %}, {# #},
// strings, filters and calls; completion of the hub's functions / filters / tests (GET /api/template/help) and of
// the entities, attributes, areas and domains the signed-in user can see; hints on hover (or Ctrl/Cmd+I at the cursor).
// Lazy: part of the editor chunk, only loaded where a template editor is shown.
import { type Completion, type CompletionContext as CmContext, type CompletionResult } from "@codemirror/autocomplete";
import { StreamLanguage, type StringStream } from "@codemirror/language";
import { EditorState, Prec, StateEffect, StateField, type Extension } from "@codemirror/state";
import { EditorView, hoverTooltip, keymap, showTooltip, type Tooltip } from "@codemirror/view";
import { areas, domainOf, entityName } from "../../api/store.ts";
import { loadTemplateHelp, templateHelp } from "../../api/templateHelp.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { relativeTime } from "../../lib/format.ts";
import { hubText, t } from "../../lib/i18n.ts";
import { completionContext, helpFor, snippetFor, tokenAt, type TemplateHelpEntry } from "../../lib/templateEditor.ts";

// ---------------------------------------------------------------- highlighting

const KEYWORDS = new Set(
  "if elif else endif for endfor in not and or is set endset macro endmacro call endcall filter endfilter with endwith raw endraw block endblock include import from as recursive break continue do".split(" "),
);
const ATOMS = new Set(["true", "false", "none", "True", "False", "None"]);
const GLOBALS = new Set(["states", "trigger", "loop", "this"]);

interface JinjaState {
  /** "{{", "{%", "{#" inside a tag, null in plain text. */
  tag: string | null;
  /** The previous significant token was `|` (a filter name follows) / `.` (a member) / `is` (a test). */
  after: "pipe" | "dot" | "is" | null;
}

const jinja = StreamLanguage.define<JinjaState>({
  name: "jinja",
  startState: () => ({ tag: null, after: null }),
  copyState: (s) => ({ ...s }),
  token(stream: StringStream, state: JinjaState): string | null {
    if (!state.tag) {
      if (stream.match(/^\{[{%#]-?/)) {
        state.tag = stream.current().slice(0, 2);
        state.after = null;
        return state.tag === "{#" ? "comment" : "meta";
      }
      stream.next();
      while (!stream.eol() && !stream.match(/^\{[{%#]/, false)) stream.next();
      return null;
    }
    if (state.tag === "{#") {
      while (!stream.eol()) {
        if (stream.match(/^-?#\}/)) {
          state.tag = null;
          return "comment";
        }
        stream.next();
      }
      return "comment";
    }
    if (stream.eatSpace()) return null;
    if (stream.match(/^-?[}%]\}/)) {
      state.tag = null;
      return "meta";
    }
    const after = state.after;
    state.after = null;
    const ch = stream.peek();
    if (ch === "'" || ch === '"') {
      stream.next();
      let escaped = false;
      while (!stream.eol()) {
        const c = stream.next();
        if (c === ch && !escaped) break;
        escaped = c === "\\" && !escaped;
      }
      return "string";
    }
    if (stream.match(/^\d+(\.\d+)?/)) return "number";
    if (stream.match(/^[A-Za-z_]\w*/)) {
      const word = stream.current();
      if (after === "pipe") return "variableName.special";
      if (after === "is") return "variableName.special";
      if (after === "dot") return stream.match(/^\s*\(/, false) ? "propertyName.function" : "propertyName";
      if (word === "is") {
        state.after = "is";
        return "keyword";
      }
      if (KEYWORDS.has(word)) return "keyword";
      if (ATOMS.has(word)) return "atom";
      if (stream.match(/^\s*\(/, false)) return "variableName.function";
      if (GLOBALS.has(word)) return "variableName.standard";
      return "variableName";
    }
    const c = stream.next();
    if (c === "|") {
      state.after = "pipe";
      return "operator";
    }
    if (c === ".") {
      state.after = "dot";
      return null;
    }
    if (c === "(" || c === ")" || c === "[" || c === "]" || c === "{" || c === "}") return "bracket";
    return "operator";
  },
  languageData: { closeBrackets: { brackets: ["(", "[", "{", "'", '"'] }, commentTokens: { block: { open: "{#", close: "#}" } } },
});

// ---------------------------------------------------------------- hints (DOM)

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls: string, text?: string): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

/** Signature, description, return type and example of a reference entry. */
function entryHint(e: TemplateHelpEntry): HTMLElement {
  const box = el("div", "cm-hint");
  box.dir = "auto";
  const sig = el("div", "cm-hint-sig", e.signature);
  sig.dir = "ltr";
  box.append(sig, el("div", "", hubText(e, "description")), el("div", "cm-hint-muted", t("developer.template.hint_returns", { type: e.returns })));
  const ex = el("pre", "", e.example);
  ex.dir = "ltr";
  box.append(ex);
  return box;
}

/** Friendly name, state and last change of an entity (or "not found" for an id the user can't see). */
function entityHint(id: string): HTMLElement {
  const box = el("div", "cm-hint");
  box.dir = "auto";
  const st = entity(id)();
  const head = el("div", "cm-hint-sig", id);
  head.dir = "ltr";
  box.append(head);
  if (!st) {
    box.append(el("div", "cm-hint-muted", t("developer.template.hint_missing")));
    return box;
  }
  box.append(el("div", "", entityName(id, st)));
  box.append(el("div", "", t("developer.template.hint_state", { state: st.state })));
  box.append(el("div", "cm-hint-muted", t("developer.template.hint_changed", { when: relativeTime(st.last_changed) })));
  return box;
}

/** The hint for the token at `pos`, or null. */
function hintAt(state: EditorState, pos: number): Tooltip | null {
  const tok = tokenAt(state.doc.toString(), pos);
  if (!tok) return null;
  if (tok.kind === "entity") {
    return { pos: tok.from, end: tok.to, above: true, create: () => ({ dom: entityHint(tok.id) }) };
  }
  const entry = helpFor(templateHelp(), tok);
  if (!entry) return null;
  return { pos: tok.from, end: tok.to, above: true, create: () => ({ dom: entryHint(entry) }) };
}

const hover = hoverTooltip((view, pos) => hintAt(view.state, pos), { hoverTime: 350 });

// Keyboard: Ctrl/Cmd+I shows the hint at the cursor; any edit or cursor move hides it.
const toggleHint = StateEffect.define<boolean>();
const hintField = StateField.define<Tooltip | null>({
  create: () => null,
  update(value, tr) {
    for (const e of tr.effects) if (e.is(toggleHint)) return e.value ? hintAt(tr.state, tr.state.selection.main.head) : null;
    return tr.docChanged || tr.selection ? null : value;
  },
  provide: (f) => showTooltip.from(f),
});
const hintKeys = Prec.high(
  keymap.of([
    { key: "Mod-i", run: (view) => (view.dispatch({ effects: toggleHint.of(!view.state.field(hintField)) }), true) },
    { key: "Escape", run: (view) => (view.state.field(hintField) ? (view.dispatch({ effects: toggleHint.of(false) }), true) : false) },
  ]),
);

// ---------------------------------------------------------------- completion

const STATE_FIELDS = new Set(["state", "attributes", "entity_id", "last_changed", "last_updated"]);

function entryOption(e: TemplateHelpEntry, boost = 0): Completion {
  const type = e.kind === "filter" || e.kind === "test" ? "function" : e.kind === "global" ? "variable" : e.kind === "property" ? "property" : e.kind === "method" ? "method" : "function";
  const opt: Completion = { label: e.name, detail: e.signature, type, boost: (e.hub ? 2 : 0) + boost, info: () => entryHint(e) };
  if (e.kind === "function") {
    const s = snippetFor(e);
    opt.apply = (view, _c, from, to) => view.dispatch({ changes: { from, to, insert: s.text }, selection: { anchor: from + s.cursor } });
  } else if (e.kind === "method") {
    opt.apply = `${e.name}()`;
  }
  return opt;
}

function entityOption(id: string): Completion {
  const st = entity(id)();
  return { label: id, detail: st ? `${entityName(id, st)} · ${st.state}` : undefined, type: "variable", info: () => entityHint(id) };
}

function source(ctx: CmContext): CompletionResult | null {
  const text = ctx.state.doc.toString();
  const c = completionContext(text, ctx.pos);
  if (!c) return null;
  const help = templateHelp();
  const ids = entityIds();
  let options: Completion[] = [];
  switch (c.kind) {
    case "entity":
      options = ids.map(entityOption);
      break;
    case "attribute": {
      const st = entity(c.entityId)();
      options = Object.entries(st?.attributes ?? {}).map(([k, v]) => ({ label: k, type: "property", detail: typeof v === "object" ? JSON.stringify(v)?.slice(0, 40) : String(v) }));
      break;
    }
    case "area":
      options = areas().map((a) => ({ label: a.id, detail: a.name, type: "constant" }));
      break;
    case "domain":
      options = [...new Set(ids.map(domainOf))].map((d) => ({ label: d, type: "namespace", detail: t("developer.template.hint_count", { n: ids.filter((i) => domainOf(i) === d).length }) }));
      break;
    case "object":
      options = ids.filter((i) => domainOf(i) === c.domain).map((i) => ({ ...entityOption(i), label: i.slice(c.domain.length + 1) }));
      break;
    case "state_field":
      options = help.filter((e) => e.kind === "property" && STATE_FIELDS.has(e.name)).map((e) => entryOption(e));
      break;
    case "member":
      options = help.filter((e) => e.kind === "property" || e.kind === "method").map((e) => entryOption(e, STATE_FIELDS.has(e.name) ? 1 : 0));
      break;
    case "filter":
      options = help.filter((e) => e.kind === "filter").map((e) => entryOption(e));
      break;
    case "test":
      options = help.filter((e) => e.kind === "test").map((e) => entryOption(e));
      break;
    case "name":
      if (!c.prefix && !ctx.explicit) return null;
      options = help.filter((e) => e.kind === "function" || e.kind === "global").map((e) => entryOption(e));
      break;
  }
  if (!options.length) return null;
  return { from: c.from, options, validFor: c.kind === "entity" || c.kind === "object" ? /^[\w.]*$/ : /^\w*$/ };
}

/** The template language, its completion and hints. */
export function templateLanguage(): Extension {
  void loadTemplateHelp().catch(() => undefined);
  return [jinja, jinja.data.of({ autocomplete: source }), hover, hintField, hintKeys, EditorView.contentAttributes.of({ "aria-autocomplete": "list" })];
}
