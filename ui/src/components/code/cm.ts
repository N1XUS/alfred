// CodeMirror 6 editor behind <CodeEditor> (components/code/CodeEditor.tsx). Loaded lazily: only pages that show an
// editor download this chunk (and the language chunk they need: jinja.ts, or @codemirror/lang-yaml).
// Theme: the app's CSS tokens (light + dark follow the page). Content is always left to right.
import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab, temporarilySetTabFocusMode } from "@codemirror/commands";
import { bracketMatching, HighlightStyle, indentOnInput, syntaxHighlighting } from "@codemirror/language";
import { setDiagnostics, type Diagnostic } from "@codemirror/lint";
import { Compartment, EditorState, type Extension } from "@codemirror/state";
import { drawSelection, EditorView, highlightActiveLine, highlightActiveLineGutter, keymap, lineNumbers } from "@codemirror/view";
import { tags } from "@lezer/highlight";

export type EditorLanguage = "template" | "yaml" | "plain";

export interface EditorDiagnostic {
  from: number;
  to: number;
  message: string;
  severity?: "error" | "warning" | "info";
}

export interface EditorOptions {
  doc: string;
  language: EditorLanguage;
  readOnly: boolean;
  /** Accessible name / description of the editing area. */
  label: string;
  labelledBy?: string;
  describedBy?: string;
  /** Id of the editing area (so a <label for> / aria-describedby can point at it). */
  contentId?: string;
  onChange: (doc: string) => void;
}

export interface EditorHandle {
  /** Replace the selection with `text`, cursor `cursor` characters into it. */
  insert(text: string, cursor?: number): void;
  select(from: number, to: number): void;
  focus(): void;
}

export interface EditorInstance {
  handle: EditorHandle;
  getValue(): string;
  setValue(doc: string): void;
  setDiagnostics(d: readonly EditorDiagnostic[]): void;
  setReadOnly(readOnly: boolean): void;
  destroy(): void;
}

const theme = EditorView.theme({
  "&": {
    color: "var(--field-foreground)",
    backgroundColor: "var(--field-background)",
    border: "1px solid var(--border)",
    borderRadius: "0.75rem",
    fontSize: "0.75rem",
    height: "100%",
  },
  "&.cm-focused": { outline: "2px solid var(--focus)", outlineOffset: "1px" },
  ".cm-scroller": { fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace", lineHeight: "1.6", overflow: "auto" },
  ".cm-content": { caretColor: "var(--foreground)", padding: "0.5rem 0" },
  ".cm-cursor": { borderLeftColor: "var(--foreground)" },
  ".cm-gutters": { backgroundColor: "transparent", color: "var(--muted)", border: "none", borderRadius: "0.75rem 0 0 0.75rem" },
  ".cm-activeLine": { backgroundColor: "color-mix(in oklab, var(--foreground) 4%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--foreground)" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "color-mix(in oklab, var(--accent) 22%, transparent) !important" },
  ".cm-matchingBracket": { backgroundColor: "color-mix(in oklab, var(--accent) 25%, transparent)", outline: "none" },
  ".cm-nonmatchingBracket": { color: "var(--danger)" },
  ".cm-tooltip": {
    backgroundColor: "var(--overlay)",
    color: "var(--overlay-foreground)",
    border: "1px solid var(--border)",
    borderRadius: "0.75rem",
    boxShadow: "var(--overlay-shadow)",
    overflow: "hidden",
  },
  ".cm-tooltip-autocomplete > ul": { fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace", maxHeight: "16rem" },
  ".cm-tooltip-autocomplete > ul > li": { padding: "0.2rem 0.6rem !important" },
  ".cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--accent)", color: "var(--accent-foreground)" },
  ".cm-completionDetail": { color: "inherit", opacity: "0.7", fontStyle: "normal", marginInlineStart: "0.75rem" },
  ".cm-completionInfo": { padding: "0.5rem 0.75rem", maxWidth: "22rem" },
  ".cm-hint": { padding: "0.5rem 0.75rem", maxWidth: "24rem", fontSize: "0.75rem", lineHeight: "1.5" },
  ".cm-hint-sig": { fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace", fontWeight: "600" },
  ".cm-hint-muted": { color: "var(--muted)" },
  ".cm-hint pre": { margin: "0.35rem 0 0", padding: "0.35rem 0.5rem", borderRadius: "0.5rem", backgroundColor: "var(--surface-secondary)", whiteSpace: "pre-wrap" },
  ".cm-diagnostic": { padding: "0.35rem 0.6rem" },
  ".cm-diagnostic-error": { borderInlineStart: "3px solid var(--danger)" },
  ".cm-lintRange-error": { backgroundImage: "none", textDecoration: "underline wavy var(--danger)", textUnderlineOffset: "3px" },
  ".cm-panels": { backgroundColor: "var(--surface-secondary)", color: "var(--foreground)" },
});

/** Token colours from the app tokens (readable in light and dark). */
const highlight = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword, tags.definitionKeyword], color: "var(--accent)", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--success)" },
  { tag: [tags.number, tags.bool, tags.null, tags.atom], color: "var(--home-cool)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "var(--muted)", fontStyle: "italic" },
  { tag: [tags.function(tags.variableName), tags.function(tags.propertyName)], color: "var(--home-heat)" },
  { tag: [tags.special(tags.variableName), tags.standard(tags.variableName)], color: "var(--home-heat)", fontStyle: "italic" },
  { tag: [tags.brace, tags.processingInstruction, tags.meta], color: "var(--muted)", fontWeight: "600" },
  { tag: [tags.propertyName, tags.definition(tags.propertyName)], color: "var(--home-warn)" },
  { tag: tags.operator, color: "var(--muted)" },
  { tag: tags.invalid, color: "var(--danger)" },
]);

async function languageExtension(language: EditorLanguage): Promise<Extension> {
  if (language === "template") return (await import("./jinja.ts")).templateLanguage();
  if (language === "yaml") return (await import("@codemirror/lang-yaml")).yaml();
  return [];
}

/** Create an editor in `parent`. */
export async function createEditor(parent: HTMLElement, opts: EditorOptions): Promise<EditorInstance> {
  const lang = await languageExtension(opts.language);
  const ro = new Compartment();
  const readOnlyExt = (on: boolean) => [EditorState.readOnly.of(on), EditorView.editable.of(!on)];
  let applying = false;
  const attrs: Record<string, string> = { "aria-label": opts.label, "aria-multiline": "true", spellcheck: "false", autocorrect: "off", autocapitalize: "off", dir: "ltr" };
  if (opts.labelledBy) attrs["aria-labelledby"] = opts.labelledBy;
  if (opts.describedBy) attrs["aria-describedby"] = opts.describedBy;
  if (opts.contentId) attrs.id = opts.contentId;
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc: opts.doc,
      extensions: [
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightActiveLine(),
        drawSelection(),
        history(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        autocompletion({ activateOnTyping: true, icons: false }),
        syntaxHighlighting(highlight),
        // Escape, then Tab, moves focus out of the editor (Tab indents otherwise). Escape stops
        // propagating so a surrounding Modal does not close (and drop unsaved edits).
        keymap.of([...closeBracketsKeymap, ...completionKeymap, { key: "Escape", run: temporarilySetTabFocusMode, stopPropagation: true }, ...defaultKeymap, ...historyKeymap, indentWithTab]),
        EditorView.lineWrapping,
        EditorView.contentAttributes.of(attrs),
        theme,
        lang,
        ro.of(readOnlyExt(opts.readOnly)),
        EditorView.updateListener.of((u) => {
          if (u.docChanged && !applying) opts.onChange(u.state.doc.toString());
        }),
      ],
    }),
  });
  return {
    handle: {
      insert(text, cursor = text.length) {
        const { from, to } = view.state.selection.main;
        view.dispatch({ changes: { from, to, insert: text }, selection: { anchor: from + cursor }, scrollIntoView: true });
        view.focus();
      },
      select(from, to) {
        const len = view.state.doc.length;
        view.dispatch({ selection: { anchor: Math.min(from, len), head: Math.min(to, len) }, scrollIntoView: true });
        view.focus();
      },
      focus: () => view.focus(),
    },
    getValue: () => view.state.doc.toString(),
    setValue(doc) {
      if (doc === view.state.doc.toString()) return;
      applying = true;
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: doc } });
      applying = false;
    },
    setDiagnostics(d) {
      const len = view.state.doc.length;
      const list: Diagnostic[] = d
        .filter((x) => x.from <= len)
        .map((x) => ({ from: Math.min(x.from, len), to: Math.min(Math.max(x.to, x.from), len), message: x.message, severity: x.severity ?? "error" }));
      view.dispatch(setDiagnostics(view.state, list));
    },
    setReadOnly(readOnly) {
      view.dispatch({ effects: ro.reconfigure(readOnlyExt(readOnly)) });
    },
    destroy: () => view.destroy(),
  };
}
