// i18n: strict
// Developer tools › Template: a template on the left, its live render on the right (websocket `render_template`,
// REST `/api/template` while the socket is down), 300 ms after the last keystroke.
import { Chip } from "@rivetjs/ui/chip";
import { Alert } from "@rivetjs/ui/alert";
import { Label } from "@rivetjs/ui/label";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextArea } from "@rivetjs/ui/textarea";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { api, errorMessage } from "../../api/client.ts";
import { command, connection } from "../../api/ws.ts";
import { templateResultType } from "../../lib/devExplain.ts";
import { t } from "../../lib/i18n.ts";
import { FIELD, Panel } from "../common.tsx";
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

async function renderTemplate(template: string): Promise<string> {
  if (connection() === "connected") return String(await command<string>("render_template", { template }));
  return (await api.template(template)).result;
}

export function TemplateTab() {
  const result = signal<string | null>(null);
  const error = signal("");
  const busy = signal(false);
  const ms = signal(0);
  let seq = 0;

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
        ms.set(Math.round(performance.now() - t0));
      } catch (err) {
        if (my !== seq) return;
        error.set(errorMessage(err));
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
          <Label for="dev-template" class="text-sm font-semibold">
            {t("developer.template.label")}
          </Label>
          <TextArea
            variant={FIELD}
            id="dev-template"
            dir="ltr"
            class="min-h-[12rem] w-full font-mono xl:min-h-[22rem] text-xs leading-relaxed"
            spellCheck={false}
            value={() => text()}
            onInput={(e) => text.set(e.currentTarget.value)}
          />
          <p class="text-xs text-muted">
            {t("developer.template.helpers")}{" "}
            <bdi>
              {/* i18n-ignore: template functions */}
              <code>states('light.x')</code>, <code>state_attr(id, 'attr')</code>, <code>is_state(id, 'on')</code>, <code>now()</code>, <code>area_entities('kitchen')</code>, <code>expand(...)</code>
            </bdi>
            . {t("developer.template.as_you")}
          </p>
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
