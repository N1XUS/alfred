// i18n: strict
// A code editor (CodeMirror 6, lazy chunk) with line numbers, bracket matching, undo, completion and hints.
// Two-way `value` signal; `diagnostics` marks ranges (squiggle + message). Content always reads left to right.
// Keyboard: Tab indents; Esc then Tab leaves the editor (said in the hint under it, `describedBy`).
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { t } from "../../lib/i18n.ts";
import type { EditorDiagnostic, EditorHandle, EditorInstance, EditorLanguage } from "./cm.ts";

export type { EditorDiagnostic, EditorHandle };

export function CodeEditor(props: {
  /** Id of the editing area (target of a <Label for>). */
  id: string;
  /** Accessible name. */
  label: string;
  /** Id of a visible label element (takes precedence over `label` for screen readers). */
  labelledBy?: string;
  describedBy?: string;
  value: Signal<string>;
  language: EditorLanguage;
  readOnly?: boolean;
  diagnostics?: () => readonly EditorDiagnostic[];
  /** Called once the editor is ready (insert text, select a range, focus). */
  onReady?: (h: EditorHandle) => void;
  /** Height classes of the editor box. */
  class?: string;
}) {
  const host = ref<HTMLDivElement>();
  const ready = signal(false);
  const failed = signal(false);
  let ed: EditorInstance | undefined;

  clientEffect(() => {
    const parent = host();
    if (!parent) return;
    let dead = false;
    import("./cm.ts")
      .then((m) =>
        m.createEditor(parent, {
          doc: untrack(props.value),
          language: props.language,
          readOnly: !!props.readOnly,
          label: props.label,
          labelledBy: props.labelledBy,
          describedBy: props.describedBy,
          contentId: props.id,
          onChange: (doc) => props.value.set(doc),
        }),
      )
      .then((inst) => {
        if (dead) return inst.destroy();
        ed = inst;
        ready.set(true);
        props.onReady?.(inst.handle);
      })
      .catch(() => failed.set(true));
    return () => {
      dead = true;
      ed?.destroy();
      ed = undefined;
    };
  });
  // Outside changes of the value (reset, snippet from elsewhere) flow into the editor.
  clientEffect(() => {
    const v = props.value();
    if (ready()) ed?.setValue(v);
  });
  clientEffect(() => {
    const d = props.diagnostics?.() ?? [];
    if (ready()) ed?.setDiagnostics(d);
  });
  clientEffect(() => {
    const ro = !!props.readOnly;
    if (ready()) ed?.setReadOnly(ro);
  });

  return (
    <div dir="ltr" class={["relative min-w-0", props.class ?? "h-64"]}>
      <div ref={host} class="h-full" />
      {!ready() && (
        <p class="absolute inset-0 flex items-center justify-center rounded-xl border border-border text-xs text-muted" dir="auto">
          {failed() ? t("developer.editor.failed") : t("developer.editor.loading")}
        </p>
      )}
    </div>
  );
}
