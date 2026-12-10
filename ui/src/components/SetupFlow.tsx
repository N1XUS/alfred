// Step-by-step setup flow (docs/api.md § Setup flows): form / menu / progress / external / create_entry / abort.
// Renders Modal.Body + Modal.Footer; put it inside a Modal.Content. Starts the flow when mounted, aborts it on Cancel.
// Entry flows (`entryId` + `source` reauth / reconfigure / options) change an existing entry instead of adding one.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Modal } from "@rivetjs/ui/modal";
import { Spinner } from "@rivetjs/ui/spinner";
import { ChevronRight, CircleCheck, ExternalLink } from "lucide";
import { errorMessage } from "../api/client.ts";
import { abortText, flowsApi, type EntryFlowSource, type FlowStep } from "../api/flows.ts";
import type { ConfigEntry, Dict } from "../api/types.ts";
import { FIELD } from "./common.tsx";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "./SchemaForm.tsx";

/** `{name}` placeholders in step descriptions. */
const fill = (text: string | undefined, values?: Record<string, unknown>) =>
  (text ?? "").replace(/\{(\w+)\}/g, (m, k: string) => (values && values[k] !== undefined ? String(values[k]) : m));

/** What a finished flow did, by source. */
const DONE_TEXT: Record<string, string> = { reauth: "reconnected", reconfigure: "updated", options: "saved" };
/** Title of a request error, by source (new entries: "Setup failed"). */
const FAIL_TITLE: Record<string, string> = { reauth: "Reconnect failed", reconfigure: "Reconfigure failed", options: "Could not save the options" };
/** Label of a last-step form's submit button in an entry flow. */
const SAVE_LABEL: Record<string, string> = { reauth: "Reconnect", reconfigure: "Save", options: "Save" };
/** The hub's OAuth sign-in step (external, provider consent page). */
const OAUTH_STEP = "oauth";

export function SetupFlow(props: {
  /** Integration or plugin domain (new entries). */
  handler?: string;
  /** Discovery values (source `discovery`). */
  prefill?: Dict;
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
    void run(() => (entryId && source ? flowsApi.startEntry(entryId, source, handler) : flowsApi.start(handler ?? "", untrack(() => props.prefill))));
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
    const server = s?.type === "form" ? { ...(s.errors ?? {}) } : {};
    delete server.base;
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
              <Alert.Title>{FAIL_TITLE[props.source ?? ""] ?? "Setup failed"}</Alert.Title>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        {() => {
          const s = step();
          if (!s)
            return error() ? null : (
              <div class="flex items-center justify-center gap-2 py-8 text-sm text-muted">
                <Spinner size="sm" />
                Starting…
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
                {s.description && <p class="text-sm text-muted">{fill(s.description, s.placeholders)}</p>}
                {s.errors?.base && (
                  <Alert status="danger">
                    <Alert.Indicator />
                    <Alert.Content>
                      <Alert.Description>{s.errors.base}</Alert.Description>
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
                {s.description && <p class="text-sm text-muted">{s.description}</p>}
                <ul class="-mx-2 flex flex-col">
                  <For each={s.options} by={(o) => o.id}>
                    {(o) => (
                      <li>
                        <button
                          type="button"
                          class="flex w-full items-center gap-3 rounded-xl px-2 py-2.5 text-left text-sm font-medium text-foreground transition-colors hover:bg-default focus-visible:bg-default focus-visible:outline-none disabled:opacity-50"
                          disabled={busy()}
                          onClick={() => pick(o().id)}
                        >
                          <span class="min-w-0 flex-1 truncate">{o().label}</span>
                          <Icon icon={ChevronRight} size={16} class="shrink-0 text-muted" />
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
                <p class="text-sm text-muted">{s.description ?? "Working…"}</p>
              </div>
            );
          if (s.type === "external")
            return (
              <div class="flex flex-col gap-3">
                <p class="text-sm text-muted">{s.description ?? "Finish this step on the page below, then continue."}</p>
                <a
                  href={s.url}
                  target="_blank"
                  rel="noopener noreferrer"
                  class="inline-flex items-center gap-2 self-start text-sm font-medium text-accent hover:underline"
                >
                  <Icon icon={ExternalLink} size={16} />
                  Open {new URL(s.url).host}
                </a>
                {s.step_id === OAUTH_STEP && (
                  <div class="flex flex-col gap-2">
                    <p class="text-xs text-muted">
                      If the sign-in ends on a page that can’t load (the provider could not reach Alfred at its address), copy that page’s full address here.
                    </p>
                    <div class="flex gap-2">
                      <Input
                        variant={FIELD}
                        class="min-w-0 flex-1"
                        aria-label="Address of the page after signing in"
                        placeholder="https://…/api/oauth2/callback?state=…&code=…"
                        value={() => pasted()}
                        onInput={(e) => pasted.set(e.currentTarget.value)}
                      />
                      <Button variant="secondary" isPending={busy()} isDisabled={!pasted().trim()} onPress={finishPasted}>
                        Finish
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
                  {s.entry?.title ?? s.title} {DONE_TEXT[s.source] ?? "added"}
                </p>
                {bad && (
                  <p class="text-xs text-danger">
                    {s.entry?.error ?? (s.entry?.state === "reauth_required" ? "The login was rejected: use Reconnect." : "It failed to load; Alfred retries in the background.")}
                  </p>
                )}
              </div>
            );
          }
          return (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{s.source in DONE_TEXT ? "Nothing changed" : "Not set up"}</Alert.Title>
                <Alert.Description>{abortText(s.reason, s.description)}</Alert.Description>
              </Alert.Content>
            </Alert>
          );
        }}
      </Modal.Body>
      <Modal.Footer>
        {done() ? (
          <Button variant="primary" onPress={finish}>
            Done
          </Button>
        ) : (
          <>
            <Button variant="secondary" onPress={cancel}>
              Cancel
            </Button>
            {(step()?.type === "form" || step()?.type === "external") && (
              <Button variant="primary" isPending={busy()} onPress={submit}>
                {step()?.type === "external"
                  ? "Continue"
                  : step()?.type === "form" && (step() as { last_step?: boolean }).last_step
                    ? props.source
                      ? (SAVE_LABEL[props.source] ?? "Save")
                      : "Add"
                    : "Next"}
              </Button>
            )}
          </>
        )}
      </Modal.Footer>
    </>
  );
}
