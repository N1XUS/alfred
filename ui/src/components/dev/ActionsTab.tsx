// i18n: strict
// Developer tools › Actions: pick a service, a target (entities / areas / devices) and data (form, YAML or JSON),
// run it through the hub's normal service-call path (permission gate, step-up, audit) and show the response.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Label } from "@rivetjs/ui/label";
import { Segment } from "@rivetjs/ui/segment";
import { toast } from "@rivetjs/ui/toast";
import { Eraser, Play } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { areas, devices } from "../../api/store.ts";
import type { Dict, ServiceDesc } from "../../api/types.ts";
import { allStates, applyStates } from "../../api/ws.ts";
import { buildCallBody, coerceFormData, emptyTarget, formValues, serviceOptions, serviceSchema, splitService, targetDomains, type TargetPick } from "../../lib/devServices.ts";
import { stateDomains } from "../../lib/devStates.ts";
import { formatData, parseData } from "../../lib/devYaml.ts";
import { Loaded, Panel, useLoad } from "../common.tsx";
import { EntityField } from "../EntityField.tsx";
import { SchemaForm, validateSchema } from "../SchemaForm.tsx";
import { SuggestInput } from "../SuggestInput.tsx";
import { t } from "../../lib/i18n.ts";
import { CodeResult, DataEditor, dataFormat, ExplainButton } from "./shared.tsx";

type Mode = "form" | "text";

interface RunResult {
  service: string;
  body: Dict;
  ms: number;
  response?: unknown;
  changed?: string[];
  error?: string;
}

// Kept while the app runs (switching tabs keeps the call being built and its last result).
const serviceText = signal("");
const mode = signal<Mode>("form");
const formVals = signal<Dict>({});
const dataText = signal("");
const target = signal<TargetPick>(emptyTarget());
const result = signal<RunResult | null>(null);

export function ActionsTab() {
  const services = useLoad(() => api.services());
  return (
    <Loaded of={services} label={t("developer.actions.loading")}>
      {(list) => <ActionsView services={list()} />}
    </Loaded>
  );
}

function ActionsView(props: { services: ServiceDesc[] }) {
  const running = signal(false);
  const options = computed(() => serviceOptions(props.services));
  const parts = computed(() => splitService(serviceText()));
  const desc = computed(() => {
    const p = parts();
    return p ? props.services.find((d) => d.domain === p[0] && d.service === p[1]) : undefined;
  });
  const schema = computed(() => serviceSchema(desc()));
  const hasFields = computed(() => Object.keys(schema().properties ?? {}).length > 0);
  const errors = signal<Record<string, string>>({});
  const entityDomains = computed(() => stateDomains(allStates()));

  // A different service starts with an empty form (its fields differ); text data is kept.
  let lastService = untrack(serviceText);
  clientEffect(() => {
    const id = desc() ? serviceText() : "";
    if (!id || id === lastService) return;
    lastService = id;
    untrack(() => {
      if (mode() === "form") formVals.set({});
      errors.set({});
    });
  });

  const setMode = (to: Mode) => {
    if (to === untrack(mode)) return;
    if (to === "text") {
      dataText.set(formatData(coerceFormData(schema(), formVals()), dataFormat()));
    } else {
      try {
        formVals.set(formValues(schema(), parseData(dataText())));
      } catch (err) {
        toast.danger(t("developer.data.fix_first"), { description: errorMessage(err) });
        return;
      }
    }
    mode.set(to);
  };

  const setTarget = (k: keyof TargetPick, v: string | string[] | undefined) =>
    target.update((cur) => ({ ...cur, [k]: Array.isArray(v) ? v : v ? [v] : [] }));

  const run = async () => {
    const p = parts();
    if (!p) return;
    let data: Dict;
    if (mode() === "form") {
      const errs = validateSchema(schema(), formVals());
      errors.set(errs);
      if (Object.keys(errs).length) return;
      data = coerceFormData(schema(), formVals());
    } else {
      try {
        data = parseData(dataText());
      } catch (err) {
        toast.danger(t("developer.data.fix_first"), { description: errorMessage(err) });
        return;
      }
    }
    const body = buildCallBody(data, target());
    const service = serviceText().trim();
    running.set(true);
    const t0 = performance.now();
    try {
      const r = await api.callService(p[0], p[1], body);
      applyStates(r.changed_states ?? []);
      result.set({ service, body, ms: Math.round(performance.now() - t0), response: r.response ?? null, changed: (r.changed_states ?? []).map((s) => s.entity_id) });
    } catch (err) {
      result.set({ service, body, ms: Math.round(performance.now() - t0), error: errorMessage(err) });
    } finally {
      running.set(false);
    }
  };

  const clear = () => {
    formVals.set({});
    dataText.set("");
    target.set(emptyTarget());
    errors.set({});
    result.set(null);
  };

  return (
    <div class="grid gap-5 xl:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
      <Panel class="min-w-0">
        <div class="flex flex-col gap-5">
          <div class="flex flex-col gap-1">
            <SuggestInput
              id="dev-action"
              label={t("developer.actions.action")}
              value={serviceText()}
              onChange={(v) => serviceText.set(v.trim())}
              options={options()}
              placeholder="light.turn_on"
              isInvalid={!!serviceText() && !parts()}
            />
            {desc() ? (
              <p class="text-sm text-muted">
                <span class="font-medium text-foreground">{desc()!.name || desc()!.service}</span>
                {desc()!.description ? ` · ${desc()!.description}` : ""}
              </p>
            ) : serviceText() && parts() ? (
              <p class="text-xs text-muted">{t("developer.actions.unknown")}</p>
            ) : serviceText() ? (
              <p class="text-xs text-danger">{t("developer.actions.bad_id")}</p>
            ) : null}
          </div>

          <fieldset class="flex flex-col gap-3">
            <legend class="mb-2 text-sm font-semibold">{t("developer.actions.target")}</legend>
            <div class="flex flex-col gap-1">
              <Label for="dev-target-entities" class="text-xs text-muted">
                {t("developer.actions.entities")}
              </Label>
              <EntityField
                id="dev-target-entities"
                multiple
                variant="chips"
                domains={targetDomains(parts()?.[0] ?? "", entityDomains())}
                value={() => target().entity_id}
                onChange={(v) => setTarget("entity_id", v)}
                emptyText={t("developer.actions.no_entities")}
              />
            </div>
            <div class="grid gap-3 sm:grid-cols-2">
              <div class="flex flex-col gap-1">
                <Label for="dev-target-areas" class="text-xs text-muted">
                  {t("developer.actions.areas")}
                </Label>
                <EntityField
                  id="dev-target-areas"
                  multiple
                  strict
                  variant="chips"
                  options={() => areas().map((a) => ({ id: a.id, label: a.name }))}
                  value={() => target().area_id}
                  onChange={(v) => setTarget("area_id", v)}
                  emptyText={t("developer.actions.no_areas")}
                  placeholder={t("developer.actions.add_area")}
                />
              </div>
              <div class="flex flex-col gap-1">
                <Label for="dev-target-devices" class="text-xs text-muted">
                  {t("developer.actions.devices")}
                </Label>
                <EntityField
                  id="dev-target-devices"
                  multiple
                  strict
                  variant="chips"
                  options={() => devices().map((d) => ({ id: d.id, label: d.name }))}
                  value={() => target().device_id}
                  onChange={(v) => setTarget("device_id", v)}
                  emptyText={t("developer.actions.no_devices")}
                  placeholder={t("developer.actions.add_device")}
                />
              </div>
            </div>
          </fieldset>

          <div class="flex flex-col gap-3">
            <div class="flex items-center justify-between gap-2">
              <span class="text-sm font-semibold">{t("developer.data.label")}</span>
              <Segment aria-label={t("developer.data.editor")} size="sm" selectedKey={mode()} onSelectionChange={(k) => setMode(k === "text" ? "text" : "form")}>
                <Segment.Item id="form">{t("developer.data.form")}</Segment.Item>
                {/* i18n-ignore: format names */}
                <Segment.Item id="text">YAML / JSON</Segment.Item>
              </Segment>
            </div>
            {() =>
              mode() === "form" ? (
                hasFields() ? (
                  <SchemaForm schema={schema()} values={formVals} errors={errors()} idPrefix="dev-field" />
                ) : (
                  <p class="text-sm text-muted">{desc() ? t("developer.actions.no_fields") : t("developer.actions.pick_action")} {t("developer.actions.switch_text")}</p>
                )
              ) : (
                <DataEditor
                  id="dev-action-data"
                  label={t("developer.data.label")}
                  labelHidden
                  text={dataText}
                  class="min-h-[10rem]"
                  // i18n-ignore: example data
                  placeholder={"brightness_pct: 40\ntransition: 2"}
                  hint={t("developer.actions.data_hint")}
                />
              )
            }
          </div>

          <div class="flex flex-wrap items-center justify-end gap-2">
            <Button size="sm" variant="ghost" onPress={clear}>
              <Icon icon={Eraser} size={14} />
              {t("developer.clear")}
            </Button>
            <Button isPending={running()} isDisabled={!parts()} onPress={() => void run()}>
              <Icon icon={Play} size={14} />
              {t("developer.actions.run")}
            </Button>
          </div>
        </div>
      </Panel>

      <div class="min-w-0">
        {() => {
          const r = result();
          if (!r) return <p class="rounded-2xl border border-dashed border-separator p-6 text-center text-sm text-muted">{t("developer.actions.empty_result")}</p>;
          return (
            <div class="flex flex-col gap-3">
              <div class="flex flex-wrap items-center justify-between gap-2">
                <h3 class="text-sm font-semibold">
                  <span class="font-mono">{r.service}</span> <span class="font-normal text-muted">· {t("developer.unit.ms", { n: r.ms })}</span>
                </h3>
                <ExplainButton kind="response" subject={() => t("developer.actions.explain_subject", { service: r.service })} payload={() => ({ sent: r.body, ...(r.error ? { error: r.error } : { response: r.response, changed_states: r.changed }) })} />
              </div>
              {r.error ? (
                <Alert status="danger">
                  <Alert.Indicator />
                  <Alert.Content>
                    <Alert.Title>{t("developer.actions.failed")}</Alert.Title>
                    <Alert.Description>{r.error}</Alert.Description>
                  </Alert.Content>
                </Alert>
              ) : (
                <>
                  <CodeResult label={t("developer.actions.response")} code={JSON.stringify(r.response, null, 2) ?? "null"} />
                  <p class="text-xs text-muted">{r.changed?.length ? t("developer.actions.changed", { list: r.changed.join(", ") }) : t("developer.actions.unchanged")}</p>
                </>
              )}
              <CodeResult label={t("developer.actions.sent")} language="yaml" code={formatData(r.body, "yaml") || "{}"} />
            </div>
          );
        }}
      </div>
    </div>
  );
}
