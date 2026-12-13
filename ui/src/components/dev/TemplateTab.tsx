// i18n: strict
// Developer tools › Template: a template on the left (code editor with completion and hints from the hub's
// reference, docs/templates.md), its live render on the right (websocket `render_template`, REST `/api/template`
// while the socket is down), 300 ms after the last keystroke. Render errors with a position are marked in the editor.
import { Chip } from "@rivetjs/ui/chip";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Label } from "@rivetjs/ui/label";
import { Spinner } from "@rivetjs/ui/spinner";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { api, errorBody, errorMessage } from "../../api/client.ts";
import { domainOf, entityName } from "../../api/store.ts";
import { loadTemplateHelp, templateHelp } from "../../api/templateHelp.ts";
import { allStates, command, connection, entity } from "../../api/ws.ts";
import { templateExplainPrompt, templateResultType } from "../../lib/devExplain.ts";
import { localeInfo, locale, t } from "../../lib/i18n.ts";
import { errorRange, snippetFor, type TemplateHelpEntry } from "../../lib/templateEditor.ts";
import { CodeEditor, type EditorDiagnostic, type EditorHandle } from "../code/CodeEditor.tsx";
import { Panel } from "../common.tsx";
import { CodeResult, ExplainButton } from "./shared.tsx";

// A code sample: Jinja stays as written (English text in it is part of the example).
// i18n-ignore
const DEFAULT_TEMPLATE = `{# Jinja-style template: edit and the result updates. #}
It is {{ now().strftime('%H:%M') }}.
{{ states.light | selectattr('state', 'eq', 'on') | list | count }} lights on.
The sun is {{ states('sun.sun') }}.`;

/** Wait after the last keystroke before rendering. */
const DEBOUNCE_MS = 300;

/** Result type → catalog key of its chip. */
const TYPE_KEY: Record<ReturnType<typeof templateResultType>, string> = {
  number: "developer.template.type.number",
  boolean: "developer.template.type.boolean",
  list: "developer.template.type.list",
  mapping: "developer.template.type.mapping",
  none: "developer.template.type.none",
  text: "developer.template.type.text",
};

// Kept while the app runs.
const text = signal(DEFAULT_TEMPLATE);

/** Functions offered on the helpers line (click inserts them at the cursor). */
const HELPERS = ["states", "state_attr", "is_state", "now", "area_entities", "expand"];

/** Where a render error points (`line`, `start`, `end` from the hub: WS `detail` or the REST error body). */
function errorPosition(err: unknown): { line?: number; start?: number; end?: number } {
  const src = ((err as { detail?: unknown }).detail ?? errorBody(err) ?? {}) as Record<string, unknown>;
  const num = (v: unknown) => (typeof v === "number" ? v : undefined);
  return { line: num(src.line), start: num(src.start), end: num(src.end) };
}

async function renderTemplate(template: string): Promise<string> {
  if (connection() === "connected") return String(await command<string>("render_template", { template }));
  return (await api.template(template)).result;
}

export function TemplateTab() {
  const result = signal<string | null>(null);
  const error = signal("");
  const busy = signal(false);
  const ms = signal(0);
  const diagnostics = signal<EditorDiagnostic[]>([]);
  let editor: EditorHandle | undefined;
  let seq = 0;

  clientEffect(() => {
    void loadTemplateHelp().catch(() => undefined);
  });

  const helpers = computed(() =>
    HELPERS.map((name) => templateHelp().find((e) => e.name === name && (e.kind === "function" || e.kind === "global")) ?? ({ kind: "function", name, signature: `${name}()` } as Pick<TemplateHelpEntry, "kind" | "name" | "signature">)),
  );
  const insert = (e: Pick<TemplateHelpEntry, "kind" | "name" | "signature">) => {
    const s = snippetFor(e.kind === "global" ? { ...e, kind: "function" } : e);
    if (editor) editor.insert(s.text, s.cursor);
    else text.update((v) => v + s.text);
  };

  const explainPrompt = () =>
    templateExplainPrompt({
      template: text(),
      result: result(),
      error: error(),
      help: templateHelp(),
      language: localeInfo(locale()).name,
      home: {
        state: (id) => entity(id)(),
        domain: (d) => allStates().filter((s) => domainOf(s.entity_id) === d),
        name: (id, st) => entityName(id, st),
      },
    });

  clientEffect(() => {
    const tpl = text();
    const my = ++seq;
    const id = setTimeout(async () => {
      if (!tpl.trim()) {
        result.set("");
        error.set("");
        return;
      }
      busy.set(true);
      const t0 = performance.now();
      try {
        const r = await renderTemplate(tpl);
        if (my !== seq) return;
        result.set(r);
        error.set("");
        diagnostics.set([]);
        ms.set(Math.round(performance.now() - t0));
      } catch (err) {
        if (my !== seq) return;
        const message = errorMessage(err);
        error.set(message);
        const range = errorRange(tpl, { ...errorPosition(err), message });
        diagnostics.set(range ? [{ from: range[0], to: range[1], message }] : []);
      } finally {
        if (my === seq) busy.set(false);
      }
    }, DEBOUNCE_MS);
    return () => clearTimeout(id);
  });

  return (
    <div class="grid gap-5 xl:grid-cols-2">
      <Panel class="min-w-0">
        <div class="flex flex-col gap-2">
          <Label id="dev-template-label" for="dev-template" class="text-sm font-semibold">
            {t("developer.template.label")}
          </Label>
          <CodeEditor
            id="dev-template"
            label={t("developer.template.label")}
            labelledBy="dev-template-label"
            describedBy="dev-template-keys"
            language="template"
            value={text}
            diagnostics={() => diagnostics()}
            onReady={(h) => (editor = h)}
            class="h-[14rem] xl:h-[24rem]"
          />
          <p id="dev-template-keys" class="text-xs text-muted">
            {t("developer.template.editor_keys")}
          </p>
          <div class="flex flex-wrap items-center gap-1 text-xs text-muted">
            <span>{t("developer.template.helpers")}</span>
            {helpers().map((h) => (
              <Button size="sm" variant="ghost" class="h-6 px-1.5 font-mono text-xs" aria-label={t("developer.template.insert", { name: h.name })} onPress={() => insert(h)}>
                <bdi dir="ltr">{snippetFor(h.kind === "global" ? { ...h, kind: "function" } : h).text}</bdi>
              </Button>
            ))}
            <span>{t("developer.template.as_you")}</span>
          </div>
        </div>
      </Panel>
      <div class="flex min-w-0 flex-col gap-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <h3 class="text-sm font-semibold">{t("developer.template.result")}</h3>
            {result() !== null && !error() && (
              <Chip size="sm" variant="soft">
                {t(TYPE_KEY[templateResultType(result()!)])}
              </Chip>
            )}
            {busy() ? <Spinner size="sm" /> : result() !== null && !error() ? <span class="text-xs text-muted">{t("developer.unit.ms", { n: ms() })}</span> : null}
          </div>
          <ExplainButton
            kind="template"
            isDisabled={result() === null && !error()}
            subject={() => (error() ? t("developer.template.explain_failed", { error: error() }) : t("developer.template.explain_rendered", { result: result() ?? "" }))}
            payload={() => text()}
            prompt={explainPrompt}
          />
        </div>
        {() =>
          error() ? (
            <Alert status="danger">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("developer.template.error")}</Alert.Title>
                <Alert.Description>
                  <span dir="ltr" class="whitespace-pre-wrap font-mono text-xs">
                    {error()}
                  </span>
                </Alert.Description>
              </Alert.Content>
            </Alert>
          ) : result() === null ? (
            <p class="text-sm text-muted">{t("developer.template.rendering")}</p>
          ) : (
            <CodeResult label={t("developer.template.result_label")} language="plaintext" code={result() || " "} />
          )
        }
      </div>
    </div>
  );
}
