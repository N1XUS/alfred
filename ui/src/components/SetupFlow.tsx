// Step-by-step setup flow (docs/api.md § Setup flows): form / menu / progress / external / create_entry / abort.
// Renders Modal.Body + Modal.Footer; put it inside a Modal.Content. Starts the flow when mounted, aborts it on Cancel.
// Entry flows (`entryId` + `source` reauth / reconfigure / options) change an existing entry instead of adding one.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Modal } from "@rivetjs/ui/modal";
import { Spinner } from "@rivetjs/ui/spinner";
import { ChevronLeft, ChevronRight, CircleCheck, ExternalLink } from "lucide";
import { errorMessage } from "../api/client.ts";
import { flowsApi, type EntryFlowSource, type FlowStep } from "../api/flows.ts";
import type { ConfigEntry, Dict } from "../api/types.ts";
import { navigate } from "../router.ts";
import { hasKey, hubText, t, tOr, type HubI18n } from "../lib/i18n.ts";
import { FIELD } from "./common.tsx";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "./SchemaForm.tsx";
import { webUrl } from "../lib/links.ts";

/** `{name}` placeholders in step descriptions. */
const fill = (text: string | undefined, values?: Record<string, unknown>) =>
  (text ?? "").replace(/\{(\w+)\}/g, (m, k: string) => (values && values[k] !== undefined ? String(values[k]) : m));

/** Entry-flow sources (anything else creates a new entry). */
const ENTRY_SOURCES = new Set(["reauth", "reconfigure", "options"]);

/** A step's description in the reader's language: the hub's `i18n` key when sent, else its English text. */
const describe = (s: FlowStep): string | undefined => {
  const step = s as FlowStep & { description?: string; i18n?: HubI18n | null };
  return step.i18n?.description ? hubText(step, "description") : step.description;
};

/** A form error in the reader's language: `hub.<i18n.errors[field]>` when the hub sent a key, else its English text. */
const formError = (s: FlowStep, field: string, english: string): string => {
  const i18n = (s as { i18n?: HubI18n | null }).i18n;
  const key = (i18n?.errors as Record<string, string> | undefined)?.[field];
  return key ? tOr(`hub.${key}`, english, i18n?.params) : english;
};

/** A multi-step form's / menu's title in the reader's language (hub key `i18n.title`), if it has one. */
const stepTitle = (s: FlowStep): string | undefined => {
  if (s.type !== "form" && s.type !== "menu") return undefined;
  const step = s as FlowStep & { title?: string; i18n?: HubI18n | null };
  return step.title ? hubText(step, "title") : undefined;
};

/** A menu option's label: `hub.<i18n.options[id]>` when the hub sent a key (built-ins), else the label sent. */
const optionLabel = (s: FlowStep, o: { id: string; label: string }): string => {
  const i18n = (s as { i18n?: HubI18n | null }).i18n;
  const key = (i18n?.options as Record<string, string> | undefined)?.[o.id];
  return key ? tOr(`hub.${key}`, o.label, i18n?.params) : o.label;
};

/** "Step 2 of 3" when the handler said how many steps there are. */
const stepOf = (s: FlowStep): string | undefined => {
  if (s.type !== "form" && s.type !== "menu") return undefined;
  const total = s.total_steps;
  return total && total > 1 && s.step && s.step <= total ? t("devices.flow.step_of", { step: s.step, total }) : undefined;
};

/** Abort reasons without a `hub.flows.abort.*` key that the UI words itself. */
const ABORT_KEYS = new Set(["already_configured", "single_instance_allowed", "no_devices_found", "plugin_not_ready", "use_oauth_connect", "create_failed", "update_failed", "flow_error", "timeout"]);

/** Text of an abort step: hub key / description → `hub.flows.abort.<reason>` → known reasons → the raw reason. */
function abortMessage(s: Extract<FlowStep, { type: "abort" }>): string {
  const text = describe(s);
  if (text) return text;
  if (hasKey(`hub.flows.abort.${s.reason}`)) return t(`hub.flows.abort.${s.reason}`);
  if (ABORT_KEYS.has(s.reason)) return t(`devices.flow.abort.${s.reason}`);
  return s.reason.replace(/_/g, " ");
}
/** The hub's OAuth sign-in step (external, provider consent page). */
const OAUTH_STEP = "oauth";

export function SetupFlow(props: {
  /** Integration or plugin domain (new entries). */
  handler?: string;
  /** Discovery values (source `discovery`). */
  prefill?: Dict;
  /** `prefill` answers the first form: send it at once. */
  skipFirst?: boolean;
  /** Entry flows: the entry to reconnect / reconfigure / change options of. */
  entryId?: string;
  source?: EntryFlowSource;
  /** Finished: the created / changed entry (null when aborted / closed). */
  onDone: (entry: ConfigEntry | null) => void;
}) {
  const step = signal<FlowStep | null>(null);
  const error = signal("");
  const busy = signal(false);
  const values = signal<Dict>({});
  const clientErrors = signal<Record<string, string>>({});
  /** Paste fallback of the OAuth step: the provider's final URL when it could not reach the hub. */
  const pasted = signal("");
  // Closed (Cancel / Done): a step that arrives afterwards (slow start) is aborted, not shown.
  let closed = false;

  const apply = (r: FlowStep) => {
    if (closed) {
      if (r.type !== "create_entry" && r.type !== "abort") void flowsApi.abort(r.flow_id).catch(() => undefined);
      return;
    }
    const prev = untrack(step);
    // New form (or same step re-shown with errors): keep what the user typed on errors.
    if (r.type === "form" && !(prev?.type === "form" && prev.step_id === r.step_id && prev.flow_id === r.flow_id)) {
      values.set(schemaDefaults(r.schema, untrack(() => props.prefill) ?? {}));
    }
    clientErrors.set({});
    step.set(r);
  };

  const run = async (fn: () => Promise<FlowStep>) => {
    busy.set(true);
    error.set("");
    try {
      apply(await fn());
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };

  clientEffect(() => {
    const entryId = untrack(() => props.entryId);
    const source = untrack(() => props.source);
    const handler = untrack(() => props.handler);
    const prefill = untrack(() => props.prefill);
    const skip = untrack(() => props.skipFirst);
    void run(async () => {
      if (entryId && source) return flowsApi.startEntry(entryId, source, handler);
      const first = await flowsApi.start(handler ?? "", prefill);
      return skip && first.type === "form" ? flowsApi.step(first.flow_id, cleanValues(schemaDefaults(first.schema, prefill ?? {}))) : first;
    });
  });

  // External (sign-in in another tab): the hub moves on when the provider redirects back; poll for it.
  clientEffect(() => {
    const s = step();
    if (s?.type !== "external") return;
    const id = setInterval(() => {
      flowsApi
        .get(s.flow_id)
        .then((r) => {
          if (untrack(step) === s && (r.type !== "external" || r.step_id !== s.step_id)) apply(r);
        })
        .catch(() => undefined);
    }, 2000);
    return () => clearInterval(id);
  });

  // Progress: the hub re-runs the step; poll for the result.
  clientEffect(() => {
    const s = step();
    if (s?.type !== "progress") return;
    const id = setTimeout(() => {
      flowsApi
        .get(s.flow_id)
        .then((r) => {
          if (untrack(step) === s) apply(r);
        })
        .catch((err) => error.set(errorMessage(err)));
    }, 1000);
    return () => clearTimeout(id);
  });

  const submit = () => {
    const s = step();
    if (!s || busy()) return;
    if (s.type === "form") {
      const errs = validateSchema(s.schema, values());
      clientErrors.set(errs);
      if (Object.keys(errs).length) return;
      void run(() => flowsApi.step(s.flow_id, cleanValues(values())));
    } else if (s.type === "external") {
      void run(() => flowsApi.step(s.flow_id, {}));
    }
  };

  // Back: the hub shows the previous step again with the values entered there.
  const goBack = () => {
    const s = step();
    if (s?.can_go_back && !busy()) void run(() => flowsApi.back(s.flow_id));
  };

  const pick = (option: string) => {
    const s = step();
    if (s?.type === "menu") void run(() => flowsApi.step(s.flow_id, null, option));
  };

  const cancel = () => {
    const s = step();
    closed = true;
    if (s && s.type !== "create_entry" && s.type !== "abort") void flowsApi.abort(s.flow_id).catch(() => undefined);
    props.onDone(null);
  };

  const finish = () => {
    const s = step();
    closed = true;
    props.onDone(s?.type === "create_entry" ? (s.entry ?? null) : null);
  };

  const calibrate = () => {
    finish();
    navigate("/wifi-sensing");
  };

  // The provider sent the browser to an address the hub can't be reached at: finish with the pasted URL.
  const finishPasted = () => {
    const s = step();
    const url = pasted().trim();
    if (s?.type !== "external" || !url || busy()) return;
    void run(async () => {
      await flowsApi.completeSignIn(url);
      pasted.set("");
      return flowsApi.get(s.flow_id);
    });
  };

  const fieldErrors = () => {
    const s = step();
    const server: Record<string, string> = {};
    if (s?.type === "form") for (const [k, v] of Object.entries(s.errors ?? {})) if (k !== "base") server[k] = formError(s, k, v);
    return { ...server, ...clientErrors() };
  };

  const done = () => step()?.type === "create_entry" || step()?.type === "abort";

  return (
    <>
      <Modal.Body class="flex flex-col gap-4">
        {error() && (
          <Alert status="danger">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Title>{t("devices.flow.failed", { source: props.source ?? "new" })}</Alert.Title>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        {() => {
          const s = step();
          const title = s ? stepTitle(s) : undefined;
          const of = s ? stepOf(s) : undefined;
          return title || of ? (
            <div class="flex items-baseline justify-between gap-3">
              <h3 class="min-w-0 truncate text-sm font-semibold text-foreground">{title}</h3>
              {of && <span class="shrink-0 text-xs text-muted">{of}</span>}
            </div>
          ) : null;
        }}
        {() => {
          const s = step();
          if (!s)
            return error() ? null : (
              <div class="flex items-center justify-center gap-2 py-8 text-sm text-muted">
                <Spinner size="sm" />
                {t("devices.flow.starting")}
              </div>
            );
          if (s.type === "form")
            return untrack(() => (
              <form
                class="flex flex-col gap-4"
                onSubmit={(e) => {
                  e.preventDefault();
                  submit();
                }}
              >
                {s.description && <p class="text-sm text-muted">{(s as { i18n?: HubI18n | null }).i18n?.description ? describe(s) : fill(s.description, s.placeholders)}</p>}
                {s.errors?.base && (
                  <Alert status="danger">
                    <Alert.Indicator />
                    <Alert.Content>
                      <Alert.Description>{formError(s, "base", s.errors.base)}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                <SchemaForm schema={s.schema} values={values} errors={fieldErrors()} idPrefix={`flow-${s.flow_id}-${s.step_id}`} emptyText={null} />
                <button type="submit" class="hidden" />
              </form>
            ));
          if (s.type === "menu")
            return untrack(() => (
              <div class="flex flex-col gap-2">
                {s.description && <p class="text-sm text-muted">{describe(s)}</p>}
                <ul class="-mx-2 flex flex-col">
                  <For each={s.options} by={(o) => o.id}>
                    {(o) => (
                      <li>
                        <button
                          type="button"
                          class="flex w-full items-center gap-3 rounded-xl px-2 py-2.5 text-start text-sm font-medium text-foreground transition-colors hover:bg-default focus-visible:bg-default focus-visible:outline-none disabled:opacity-50"
                          disabled={busy()}
                          onClick={() => pick(o().id)}
                        >
                          <span class="min-w-0 flex-1 truncate">{optionLabel(s, o())}</span>
                          <Icon icon={ChevronRight} size={16} class="shrink-0 text-muted rtl:-scale-x-100" />
                        </button>
                      </li>
                    )}
                  </For>
                </ul>
              </div>
            ));
          if (s.type === "progress")
            return (
              <div class="flex flex-col items-center gap-3 py-8 text-center">
                <Spinner />
                <p class="text-sm text-muted">{describe(s) ?? t("devices.flow.working")}</p>
              </div>
            );
          if (s.type === "external")
            return (
              <div class="flex flex-col gap-3">
                <p class="text-sm text-muted">{describe(s) ?? t("devices.flow.external_hint")}</p>
                <a
                  href={webUrl(s.url) ?? undefined}
                  target="_blank"
                  rel="noopener noreferrer"
                  class="inline-flex items-center gap-2 self-start text-sm font-medium text-accent hover:underline"
                >
                  <Icon icon={ExternalLink} size={16} />
                  {t("devices.flow.open_host", { host: new URL(s.url).host })}
                </a>
                {s.step_id === OAUTH_STEP && (
                  <div class="flex flex-col gap-2">
                    <p class="text-xs text-muted">{t("devices.flow.paste_hint")}</p>
                    <div class="flex gap-2">
                      <Input
                        variant={FIELD}
                        class="min-w-0 flex-1"
                        aria-label={t("devices.flow.paste_label")}
                        placeholder="https://…/api/oauth2/callback?state=…&code=…"
                        value={() => pasted()}
                        onInput={(e) => pasted.set(e.currentTarget.value)}
                      />
                      <Button variant="secondary" isPending={busy()} isDisabled={!pasted().trim()} onPress={finishPasted}>
                        {t("devices.flow.finish")}
                      </Button>
                    </div>
                  </div>
                )}
              </div>
            );
          if (s.type === "create_entry") {
            const bad = s.entry?.state === "failed" || s.entry?.state === "reauth_required";
            return (
              <div class="flex flex-col items-center gap-2 py-6 text-center">
                <Icon icon={CircleCheck} size={32} class={bad ? "text-warning" : "text-success"} />
                <p class="text-sm font-medium text-foreground">
                  {t("devices.flow.done", { title: s.entry?.title ?? s.title, source: s.source })}
                </p>
                {/* An ESPHome board that detects movement: the one step left needs an empty room, so it is not part of setup. */}
                {!bad && !ENTRY_SOURCES.has(s.source) && s.entry?.domain === "esphome" && s.entry.options.presence === true && (
                  <>
                    <p class="max-w-sm text-xs text-muted">{t("devices.flow.calibrate_hint")}</p>
                    <Button size="sm" variant="secondary" onPress={calibrate}>
                      {t("devices.flow.calibrate")}
                    </Button>
                  </>
                )}
                {bad && (
                  <p class="text-xs text-danger">
                    {s.entry?.error ?? (s.entry?.state === "reauth_required" ? t("devices.flow.login_rejected") : t("devices.flow.load_failed"))}
                  </p>
                )}
              </div>
            );
          }
          return (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{ENTRY_SOURCES.has(s.source) ? t("devices.flow.nothing_changed") : t("devices.flow.not_set_up")}</Alert.Title>
                <Alert.Description>{abortMessage(s)}</Alert.Description>
              </Alert.Content>
            </Alert>
          );
        }}
      </Modal.Body>
      <Modal.Footer>
        {done() ? (
          <Button variant="primary" onPress={finish}>
            {t("common.action.done")}
          </Button>
        ) : (
          <>
            <Button variant="secondary" onPress={cancel}>
              {t("common.action.cancel")}
            </Button>
            {step()?.can_go_back && (
              <Button variant="secondary" isDisabled={busy()} onPress={goBack}>
                <Icon icon={ChevronLeft} size={16} class="rtl:-scale-x-100" />
                {t("common.action.back")}
              </Button>
            )}
            {(step()?.type === "form" || step()?.type === "external") && (
              <Button variant="primary" isPending={busy()} onPress={submit}>
                {step()?.type === "external"
                  ? t("common.action.continue")
                  : step()?.type === "form" && (step() as { last_step?: boolean }).last_step
                    ? props.source === "reauth"
                      ? t("devices.flow.reconnect")
                      : props.source
                        ? t("common.action.save")
                        : t("common.action.add")
                    : t("common.action.next")}
              </Button>
            )}
          </>
        )}
      </Modal.Footer>
    </>
  );
}
