// i18n: strict
// Raw config editor (HA "YAML mode", docs/dashboards.md): the whole dashboard as YAML from the hub, saved back through
// the hub's checks. Errors show inline with their line (YAML syntax: from the parser; config errors: the error path
// looked up in the text) and a "Go to line" that selects it; the line is also marked in the code editor (YAML mode,
// lazy CodeMirror chunk). Closing with unsaved edits asks first. Admins only.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { toast } from "@rivetjs/ui/toast";
import { CircleAlert, Save } from "lucide";
import { api, errorBody, errorMessage } from "../../api/client.ts";
import type { Dashboard } from "../../api/types.ts";
import { t } from "../../lib/i18n.ts";
import { lineRange, yamlLineOf } from "../../lib/rawConfig.ts";
import { CodeEditor, type EditorHandle } from "../code/CodeEditor.tsx";
import { confirm } from "../confirm.tsx";

const AREA_ID = "dashboard-raw-config";

export function RawConfigModal(props: { dashboard: Dashboard; onClose: () => void; onSaved: (d: Dashboard) => void }) {
  const shown = signal(true);
  const text = signal("");
  const loaded = signal(false);
  const saving = signal(false);
  const error = signal<{ message: string; line: number | null; path: string | null } | null>(null);
  let base = "";
  let editor: EditorHandle | undefined;
  const dirty = () => loaded() && text() !== base;

  clientEffect(() => {
    api
      .rawDashboard(props.dashboard.id)
      .then((r) => {
        base = r.yaml;
        text.set(r.yaml);
        loaded.set(true);
      })
      .catch((err) => {
        toast.danger(t("dashboards.raw.load_failed"), { description: errorMessage(err) });
        props.onClose();
      });
  });
  // Leaving the page with unsaved text asks the browser's own question.
  clientEffect(() => {
    const warn = (e: BeforeUnloadEvent) => {
      if (dirty()) e.preventDefault();
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  });

  const close = async () => {
    if (dirty() && !(await confirm({ title: t("dashboards.raw.discard_title"), body: t("dashboards.raw.discard_body"), confirmLabel: t("dashboards.raw.discard"), danger: true })))
      return;
    shown.set(false);
    props.onClose();
  };

  const goToLine = (line: number) => {
    const [start, end] = lineRange(text(), line);
    editor?.select(start, end);
  };
  // The error's line, marked in the editor (squiggle + message on hover).
  const diagnostics = () => {
    const e = error();
    if (!e?.line) return [];
    const [from, to] = lineRange(text(), e.line);
    return [{ from, to: Math.max(to, from), message: e.message }];
  };

  const save = async () => {
    saving.set(true);
    error.set(null);
    try {
      const d = await api.saveRawDashboard(props.dashboard.id, text());
      base = text();
      toast.success(t("dashboards.raw.saved"));
      shown.set(false);
      props.onSaved(d);
    } catch (err) {
      const body = errorBody(err) ?? {};
      const path = typeof body.path === "string" ? body.path : null;
      const line = typeof body.line === "number" ? body.line : path ? yamlLineOf(text(), path) : null;
      error.set({ message: errorMessage(err), line, path });
    } finally {
      saving.set(false);
    }
  };

  return (
    <Modal.Content
      isOpen={() => shown()}
      onOpenChange={(open) => {
        if (!open) void close();
      }}
      size="lg"
      scroll="inside"
    >
      <Modal.Header>
        <Modal.Heading>{t("dashboards.raw.title", { name: props.dashboard.title })}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <div class="flex flex-col gap-3">
          <p class="text-sm text-muted">{t("dashboards.raw.hint")}</p>
          {() =>
            loaded() ? (
              <CodeEditor
                id={AREA_ID}
                label={t("dashboards.raw.label")}
                describedBy={error() ? `${AREA_ID}-error` : undefined}
                language="yaml"
                value={text}
                diagnostics={diagnostics}
                onReady={(h) => (editor = h)}
                class="h-[24rem]"
              />
            ) : (
              <p class="py-10 text-center text-sm text-muted">{t("dashboards.raw.loading")}</p>
            )
          }
          {() => {
            const e = error();
            if (!e) return null;
            return (
              <div id={`${AREA_ID}-error`} role="alert" class="flex items-start gap-2 rounded-xl border border-danger/40 bg-danger-soft px-3 py-2.5 text-sm text-danger-soft-foreground">
                <Icon icon={CircleAlert} size={16} class="mt-0.5 shrink-0" />
                <div class="min-w-0 flex-1">
                  <p class="font-medium">{e.line ? t("dashboards.raw.error_line", { line: e.line }) : t("dashboards.raw.error")}</p>
                  <p class="break-words font-mono text-xs" dir="auto">
                    {e.message}
                  </p>
                </div>
                {e.line ? (
                  <Button size="sm" variant="ghost" class="shrink-0" onPress={() => goToLine(e.line!)}>
                    {t("dashboards.raw.go_to_line")}
                  </Button>
                ) : null}
              </div>
            );
          }}
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" onPress={() => void close()}>
          {t("common.action.cancel")}
        </Button>
        <Button variant="primary" isPending={saving()} isDisabled={!loaded()} onPress={() => void save()}>
          <Icon icon={Save} size={16} />
          {t("common.action.save")}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}
