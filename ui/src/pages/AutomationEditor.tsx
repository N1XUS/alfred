// i18n: strict
// Automation editor: visual form (triggers / conditions / actions), raw JSON, traces and an "Ask AI" draft box.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Disclosure } from "@rivetjs/ui/disclosure";
import { Pick } from "../components/Pick.tsx";
import { Switch } from "@rivetjs/ui/switch";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowLeft, LayoutTemplate, Play, Save, Sparkles, Trash2, Unplug, X } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { TraceTimeline } from "../components/TraceTimeline.tsx";
import type { Automation, Trace } from "../api/types.ts";
import { BlueprintForm, cleanInputs, validateInputs } from "../components/BlueprintForm.tsx";
import { LoadError, Loading, Panel, SectionTitle, FIELD, Loaded, useLoad } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { StepDatalists, StepList } from "../components/StepEditor.tsx";
import { NumInput } from "../components/DateTimeInputs.tsx";
import { dateTime, duration, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { guardLeave, navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { JsonPane, createJsonMode } from "../components/JsonPane.tsx";
import { createAutomationDraft, EMPTY } from "./automationDraft.ts";

// ---------- editor ----------

export function AutomationEditor(props: { id: string | null }) {
  const q = untrack(route).query;
  const loading = signal(!!props.id || !!q.get("copy"));
  const loadError = signal("");
  const saving = signal(false);
  const running = signal(false);

  const {
    alias,
    description,
    mode,
    enabled,
    catchUpMin,
    resumeMin,
    retryCount,
    retryEvery,
    retryUnit,
    lastTriggered,
    triggers,
    conditions,
    actions,
    version,
    bpPath,
    bpInputs,
    bpErrors,
    blueprint,
    bpError,
    loadBlueprint,
    loadInto,
    build,
  } = createAutomationDraft({
    id: () => props.id,
    onBlueprint: (bp) => {
      if (alias()) return;
      // Prefilling the name is not an edit of the user's.
      const clean = base !== null && !isDirty();
      alias.set(bp.name);
      if (clean) markClean();
    },
  });

  const tab = signal<string>(q.get("tab") === "traces" && props.id ? "traces" : "visual");
  const json = createJsonMode<Automation>({
    build: () => {
      const { id: _id, ...rest } = build();
      return rest;
    },
    apply: (parsed) => loadInto({ ...parsed, last_triggered: lastTriggered() }),
    validate: (raw) => {
      const v = raw as Automation;
      if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error(t("automations.editor.err_object"));
      for (const k of ["triggers", "conditions", "actions"] as const) {
        if (v[k] !== undefined && !Array.isArray(v[k])) throw new Error(t("automations.editor.err_array", { key: k }));
      }
      return { ...EMPTY, ...v };
    },
  });

  const aiOpen = signal(q.get("ai") === "1");
  const aiPrompt = signal("");
  const aiBusy = signal(false);
  const aiExplanation = signal("");

  // ---------- unsaved changes ----------
  /** `build()` as loaded / last saved; null until loaded (nothing to lose yet). */
  let base: string | null = null;
  const markClean = () => {
    base = JSON.stringify(build());
    // JSON tab edits reach `build()` only when the tab is left: count them as changes until then.
    json.markClean();
  };
  const isDirty = (): boolean => {
    if (base === null) return false;
    if (tab() === "json" && json.edited()) return true;
    return JSON.stringify(build()) !== base;
  };
  const confirmDiscard = () =>
    confirm({
      title: t("automations.ss.discard_q"),
      body: t("automations.editor.discard_body"),
      confirmLabel: t("automations.ss.discard"),
    });
  clientEffect(() => {
    const off = guardLeave(() => !isDirty() || confirmDiscard());
    const onUnload = (e: BeforeUnloadEvent) => {
      if (!isDirty()) return;
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onUnload);
    return () => {
      off();
      window.removeEventListener("beforeunload", onUnload);
    };
  });

  const fetchAutomation = async () => {
    const src = props.id ?? q.get("copy");
    if (!src) {
      const bp = q.get("blueprint");
      loadInto(bp ? { ...EMPTY, use_blueprint: { path: bp, input: {} } } : EMPTY);
      markClean();
      loading.set(false);
      return;
    }
    loading.set(true);
    loadError.set("");
    try {
      const a = await api.automation(src);
      if (props.id) loadInto(a);
      else
        loadInto({
          ...a,
          id: undefined,
          alias: t("automations.editor.copy_name", { name: a.alias }),
          last_triggered: null,
        });
      markClean();
    } catch (err) {
      loadError.set(errorMessage(err));
    }
    loading.set(false);
  };

  // Untracked: the load reads signals (e.g. `blueprint()` in loadBlueprint) that must not re-run it.
  clientEffect(() => {
    untrack(() => void fetchAutomation());
  });

  const selectTab = (key: string | number) => {
    const next = String(key);
    const prev = tab();
    if (prev === next) return;
    if (next === "json") json.open();
    if (prev === "json" && !json.leave()) return;
    tab.set(next);
  };

  const save = async () => {
    if (tab() === "json" && !json.leave(t("automations.editor.invalid_json"))) return;
    const a = build();
    if (!a.alias) {
      toast.danger(t("automations.editor.need_name"));
      return;
    }
    if (bpPath()) {
      const bp = blueprint();
      const errs = bp ? validateInputs(bp, bpInputs()) : {};
      bpErrors.set(errs);
      if (Object.keys(errs).length) {
        toast.danger(t("automations.editor.need_inputs"));
        return;
      }
    } else if (!a.triggers.length)
      toast.warning(t("automations.list.no_triggers"), {
        description: t("automations.editor.no_triggers_hint"),
      });
    const saved = await attempt(() => (props.id ? api.saveAutomation(props.id, a) : api.createAutomation(a)), t("automations.editor.save_failed"), t("automations.editor.saved"), saving);
    if (saved) markClean();
    if (saved && !props.id && saved.id)
      navigate(`/automations/edit/${encodeURIComponent(saved.id)}`, {
        replace: true,
      });
  };

  /** Detach from the blueprint: load the instantiated triggers / conditions / actions as a plain automation. */
  const takeControl = async () => {
    const path = bpPath();
    if (!path) return;
    const yes = await confirm({
      title: t("automations.editor.take_control_q"),
      body: t("automations.editor.take_control_body"),
      confirmLabel: t("automations.smart.take_control"),
    });
    if (!yes) return;
    const r = await attempt(() => api.validateBlueprint("automation", path, cleanInputs(bpInputs())), t("automations.editor.instantiate_failed"));
    if (!r) return;
    if (!r.valid || !r.resolved) {
      toast.danger(t("automations.editor.fix_inputs"), { description: r.error });
      return;
    }
    const res = r.resolved as Automation;
    loadInto({
      ...res,
      use_blueprint: undefined,
      id: props.id ?? undefined,
      alias: alias(),
      description: description() || res.description,
      enabled: enabled(),
      last_triggered: lastTriggered(),
    });
    toast.success(t("automations.editor.converted"));
  };

  const runNow = async () => {
    if (!props.id) return;
    await attempt(() => api.triggerAutomation(props.id!), t("automations.list.run_failed"), t("automations.editor.triggered"), running);
  };

  const BlueprintInputs = () => (
    <Panel>
      <div class="mb-4 flex flex-wrap items-start justify-between gap-3">
        <div class="min-w-0">
          <p class="flex items-center gap-2 text-sm font-semibold">
            <Icon icon={LayoutTemplate} size={16} class="text-accent" />
            {blueprint()?.name ?? t("automations.list.blueprint")}
          </p>
          <p class="font-mono text-xs text-muted">{bpPath()}</p>
          {blueprint()?.description && <p class="mt-1 whitespace-pre-line text-sm text-muted">{blueprint()!.description}</p>}
        </div>
        {isAdmin() && (
          <Button size="sm" variant="secondary" onPress={takeControl}>
            <Icon icon={Unplug} size={14} />
            {t("automations.smart.take_control")}
          </Button>
        )}
      </div>
      {() =>
        bpError() ? (
          <LoadError message={bpError()} onRetry={() => void loadBlueprint(bpPath()!)} />
        ) : !blueprint() ? (
          <Loading label={t("automations.editor.loading_blueprint")} />
        ) : (
          untrack(() => <BlueprintForm blueprint={blueprint()!} values={bpInputs} errors={bpErrors} idPrefix="auto-bp" />)
        )
      }
    </Panel>
  );

  const remove = async () => {
    if (!props.id) return;
    const yes = await confirm({
      title: t("automations.list.delete_q", { name: alias() }),
      body: t("automations.ss.delete_body"),
    });
    if (!yes) return;
    const ok = await attempt(() => api.deleteAutomation(props.id!), t("automations.list.delete_failed"), t("automations.list.deleted"));
    if (!ok) return;
    base = null;
    navigate("/automations");
  };

  const askAi = async () => {
    const prompt = aiPrompt().trim();
    if (!prompt) return;
    const hasSteps = !!bpPath() || triggers().length > 0 || conditions().length > 0 || actions().length > 0;
    if (
      hasSteps &&
      !(await confirm({
        title: t("automations.editor.replace_q"),
        body: t("automations.editor.replace_body"),
        confirmLabel: t("automations.editor.replace"),
      }))
    )
      return;
    aiBusy.set(true);
    aiExplanation.set("");
    try {
      const draft = await api.aiAutomation(prompt);
      loadInto({
        ...EMPTY,
        ...draft.automation,
        id: undefined,
        last_triggered: lastTriggered(),
      });
      if (tab() === "json") json.open();
      aiExplanation.set(draft.explanation || t("automations.editor.draft_loaded_hint"));
    } catch (err) {
      toast.danger(t("automations.editor.ai_failed"), {
        description: errorMessage(err),
        timeout: 8000,
      });
    }
    aiBusy.set(false);
  };

  return (
    <div>
      <StepDatalists />

      <div class="mb-5 flex flex-wrap items-center justify-between gap-3">
        <div class="flex min-w-0 items-center gap-2">
          <Tip label={t("automations.editor.back")}>
            <Button isIconOnly variant="ghost" size="sm" aria-label={t("automations.editor.back")} onPress={() => navigate("/automations")}>
              <Icon icon={ArrowLeft} size={18} class="rtl:-scale-x-100" />
            </Button>
          </Tip>
          <div class="min-w-0">
            <h1 class="truncate text-xl font-semibold tracking-tight">{alias() || (props.id ? t("automations.editor.automation") : t("automations.list.new"))}</h1>
            {props.id && <p class="text-xs text-muted">{lastTriggered() ? t("automations.editor.last_triggered", { when: relativeTime(lastTriggered()) }) : t("automations.list.never_triggered")}</p>}
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          {isAdmin() && (
            <Button variant={aiOpen() ? "secondary" : "tertiary"} onPress={() => aiOpen.update((v) => !v)}>
              <Icon icon={Sparkles} size={16} />
              {t("automations.list.ask_ai")}
            </Button>
          )}
          {props.id && (
            <>
              <Button variant="secondary" isPending={running()} onPress={runNow}>
                <Icon icon={Play} size={16} />
                {t("automations.list.run")}
              </Button>
              <Tip label={t("automations.editor.delete")}>
                <Button variant="danger-soft" isIconOnly aria-label={t("automations.editor.delete")} onPress={remove}>
                  <Icon icon={Trash2} size={16} />
                </Button>
              </Tip>
            </>
          )}
          <Button variant="primary" isPending={saving()} isDisabled={loading()} onPress={save}>
            <Icon icon={Save} size={16} />
            {t("common.action.save")}
          </Button>
        </div>
      </div>

      {aiOpen() && isAdmin() && (
        <Panel class="mb-5 border-accent/30 bg-accent-soft/30">
          <div class="flex items-start justify-between gap-2">
            <div class="mb-3 flex items-center gap-2 text-sm font-medium">
              <Icon icon={Sparkles} size={16} class="text-accent" />
              {t("automations.editor.ai_intro")}
            </div>
            <Tip label={t("automations.editor.ai_close")}>
              <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.editor.ai_close")} onPress={() => aiOpen.set(false)}>
                <Icon icon={X} size={14} />
              </Button>
            </Tip>
          </div>
          <form
            class="flex flex-col gap-2 sm:flex-row sm:items-end"
            onSubmit={(e) => {
              e.preventDefault();
              void askAi();
            }}
          >
            <TextArea
              variant={FIELD}
              aria-label={t("automations.editor.ai_describe")}
              class="min-h-[4.5rem] w-full flex-1"
              placeholder={t("automations.editor.ai_placeholder")}
              value={() => aiPrompt()}
              onInput={(e) => aiPrompt.set(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                  e.preventDefault();
                  void askAi();
                }
              }}
            />
            <Button type="submit" variant="primary" isPending={aiBusy()} isDisabled={!aiPrompt().trim()}>
              <Icon icon={Sparkles} size={16} />
              {t("automations.editor.ai_draft")}
            </Button>
          </form>
          {aiExplanation() && (
            <Alert status="accent" class="mt-3">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("automations.editor.draft_loaded")}</Alert.Title>
                <Alert.Description>{aiExplanation()}</Alert.Description>
              </Alert.Content>
            </Alert>
          )}
        </Panel>
      )}

      {() =>
        loading() ? (
          <Loading label={t("automations.editor.loading")} />
        ) : loadError() ? (
          <LoadError message={loadError()} onRetry={fetchAutomation} />
        ) : (
          untrack(() => (
            <Tabs class="w-full" selectedKey={tab()} onSelectionChange={selectTab}>
              <Tabs.List aria-label={t("automations.ss.editor_mode")}>
                <Tabs.Tab id="visual">{t("automations.ss.visual")}</Tabs.Tab>
                <Tabs.Tab id="json">JSON</Tabs.Tab>
                {props.id ? <Tabs.Tab id="traces">{t("automations.list.traces")}</Tabs.Tab> : null}
              </Tabs.List>
              <Tabs.Panel id="visual" class="pt-5">
                {() => (
                  <div class="flex flex-col gap-5">
                    <Panel>
                      <div class="grid gap-4 md:grid-cols-2">
                        <TextField variant={FIELD} label={t("automations.bp.name")} value={alias} placeholder={t("automations.editor.name_placeholder")} isRequired />
                        {!bpPath() && (
                          <Pick
                            variant={FIELD}
                            label={t("automations.ss.mode")}
                            value={mode}
                            items={["single", "restart", "queued", "parallel"].map((m) => ({ value: m, label: t(`automations.editor.mode_${m}`) }))}
                          />
                        )}
                        <div class="md:col-span-2">
                          <TextField variant={FIELD} label={t("automations.ss.description")} value={description} placeholder={t("automations.ss.optional")} />
                        </div>
                        <Switch isSelected={enabled} label={t("automations.editor.enabled")} />
                      </div>
                    </Panel>
                    {() => {
                      version();
                      if (bpPath()) return untrack(() => <BlueprintInputs />);
                      return untrack(() => (
                        <>
                          <StepSection title={t("automations.editor.when")} hint={t("automations.editor.when_hint")} count={triggers().length}>
                            <StepList kind="trigger" value={triggers} onChange={(l) => triggers.set(l)} />
                          </StepSection>
                          <StepSection title={t("automations.editor.and_if")} hint={t("automations.editor.and_if_hint")} count={conditions().length}>
                            <StepList kind="condition" value={conditions} onChange={(l) => conditions.set(l)} />
                          </StepSection>
                          <StepSection title={t("automations.editor.then_do")} hint={t("automations.editor.then_do_hint")} count={actions().length}>
                            <StepList kind="action" value={actions} onChange={(l) => actions.set(l)} />
                          </StepSection>
                        </>
                      ));
                    }}
                    {() => {
                      version();
                      return untrack(() => (
                        <RecoverySettings catchUpMin={catchUpMin} resumeMin={resumeMin} retryCount={retryCount} retryEvery={retryEvery} retryUnit={retryUnit} />
                      ));
                    }}
                  </div>
                )}
              </Tabs.Panel>
              <Tabs.Panel id="json" class="pt-5">
                {() => <JsonPane mode={json} label={t("automations.editor.json")} class="min-h-[28rem]" status={t("automations.editor.json_status")} />}
              </Tabs.Panel>
              {props.id ? (
                <Tabs.Panel id="traces" class="pt-5">
                  {() => <Traces id={props.id!} />}
                </Tabs.Panel>
              ) : null}
            </Tabs>
          ))
        )
      }
    </div>
  );
}

type NumSignal = { (): number; set(v: number): void };

/** Advanced: what to do when the hub was off or a device did not answer. */
function RecoverySettings(props: { catchUpMin: NumSignal; resumeMin: NumSignal; retryCount: NumSignal; retryEvery: NumSignal; retryUnit: Signal<string> }) {
  const { catchUpMin, resumeMin, retryCount, retryEvery, retryUnit } = props;
  const catchUp = signal(catchUpMin() > 0);
  const resume = signal(resumeMin() > 0);
  const retry = signal(retryCount() > 0);
  const open = signal(catchUp() || resume() || retry());
  clientEffect(() => {
    if (catchUp() && catchUpMin() <= 0) catchUpMin.set(60);
    if (!catchUp() && catchUpMin() > 0) catchUpMin.set(0);
  });
  clientEffect(() => {
    if (resume() && resumeMin() <= 0) resumeMin.set(60);
    if (!resume() && resumeMin() > 0) resumeMin.set(0);
  });
  clientEffect(() => {
    if (retry() && retryCount() <= 0) retryCount.set(3);
    if (!retry() && retryCount() > 0) retryCount.set(0);
  });
  const summary = () =>
    [
      catchUp() && t("automations.recovery.sum_catch_up", { n: catchUpMin() }),
      resume() && t("automations.recovery.sum_resume", { n: resumeMin() }),
      retry() && t("automations.recovery.sum_retry", { count: retryCount(), every: retryEvery(), unit: retryUnit() }),
    ]
      .filter(Boolean)
      .join(" · ") || t("automations.recovery.sum_off");
  return (
    <Disclosure isExpanded={open} class="rounded-xl border border-separator/70 bg-surface px-4">
      <Disclosure.Heading>
        <Button slot="trigger" variant="ghost" class="-mx-2 w-[calc(100%+1rem)] justify-between font-normal">
          <span class="flex flex-col items-start text-start">
            <span class="font-medium">{t("automations.recovery.title")}</span>
            <span class="text-xs text-muted">{t("automations.recovery.subtitle", { summary: summary() })}</span>
          </span>
          <Disclosure.Indicator />
        </Button>
      </Disclosure.Heading>
      <Disclosure.Content>
        <Disclosure.Body class="flex flex-col gap-5 pb-4 pt-1">
          <div class="flex flex-col gap-2">
            <Switch isSelected={catchUp} label={t("automations.recovery.catch_up")} />
            <p class="text-xs text-muted">
              {t("automations.recovery.catch_up_hint")}
            </p>
            {() =>
              catchUp() && (
                <label class="flex items-center gap-2 text-sm">
                  <span>{t("automations.recovery.catch_up_before")}</span>
                  <NumInput
                    aria-label={t("automations.recovery.catch_up_window")}
                    class="w-24"
                    min={1}
                    max={1440}
                    value={() => catchUpMin()}
                    onChange={(v) => catchUpMin.set(Math.max(1, v ?? 1))}
                  />
                  <span>{t("automations.recovery.catch_up_after")}</span>
                </label>
              )
            }
          </div>
          <div class="flex flex-col gap-2">
            <Switch isSelected={resume} label={t("automations.recovery.resume")} />
            <p class="text-xs text-muted">
              {t("automations.recovery.resume_hint")}
            </p>
            {() =>
              resume() && (
                <label class="flex items-center gap-2 text-sm">
                  <span>{t("automations.recovery.resume_before")}</span>
                  <NumInput
                    aria-label={t("automations.recovery.resume_window")}
                    class="w-24"
                    min={1}
                    max={1440}
                    value={() => resumeMin()}
                    onChange={(v) => resumeMin.set(Math.max(1, v ?? 1))}
                  />
                  <span>{t("automations.recovery.resume_after")}</span>
                </label>
              )
            }
          </div>
          <div class="flex flex-col gap-2">
            <Switch isSelected={retry} label={t("automations.recovery.retry")} />
            <p class="text-xs text-muted">
              {t("automations.recovery.retry_hint")}
            </p>
            {() =>
              retry() && (
                <div class="flex flex-wrap items-center gap-2 text-sm">
                  <span>{t("automations.recovery.retry_before")}</span>
                  <NumInput
                    aria-label={t("automations.recovery.retry_count")}
                    class="w-20"
                    min={1}
                    max={100}
                    value={() => retryCount()}
                    onChange={(v) => retryCount.set(Math.min(100, Math.max(1, v ?? 1)))}
                  />
                  <span>{t("automations.recovery.retry_middle")}</span>
                  <NumInput
                    aria-label={t("automations.recovery.retry_every")}
                    class="w-20"
                    min={1}
                    max={retryUnit() === "min" ? 1440 : 86400}
                    value={() => retryEvery()}
                    onChange={(v) => retryEvery.set(Math.max(1, v ?? 1))}
                  />
                  <Pick
                    aria-label={t("automations.recovery.retry_unit")}
                    class="w-32"
                    value={retryUnit}
                    items={[
                      { value: "s", label: t("automations.bpf.unit_seconds") },
                      { value: "min", label: t("automations.bpf.unit_minutes") },
                    ]}
                  />
                </div>
              )
            }
          </div>
          <p class="text-xs text-muted">{t("automations.recovery.heating_note")}</p>
        </Disclosure.Body>
      </Disclosure.Content>
    </Disclosure>
  );
}

function StepSection(props: { title: string; hint: string; count: number; children?: unknown }) {
  return (
    <section>
      <SectionTitle title={props.title} count={props.count} />
      <p class="-mt-2 mb-3 text-xs text-muted">{props.hint}</p>
      {props.children as never}
    </section>
  );
}

// ---------- traces ----------

function Traces(props: { id: string }) {
  const traces = useLoad(() => api.traces(props.id), { clear: true });
  return (
    <div>
      <Loaded of={traces} label={t("automations.editor.loading_traces")} empty={() => <p class="py-10 text-center text-sm text-muted">{t("automations.editor.no_traces")}</p>}>
        {(list) => (
          <div class="flex flex-col gap-3">
            <div class="flex justify-end">
              <Button size="sm" variant="ghost" onPress={traces.reload}>
                {t("automations.editor.refresh")}
              </Button>
            </div>
            <For each={list()} by={(t) => t.run_id}>
              {(t, i) => <TraceCard trace={t()} initiallyOpen={i() === 0} />}
            </For>
          </div>
        )}
      </Loaded>
    </div>
  );
}

function TraceCard(props: { trace: Trace; initiallyOpen: boolean }) {
  const open = signal(untrack(() => props.initiallyOpen));
  const took = computed(() => {
    const tr = props.trace;
    if (!tr.finished) return t("automations.editor.running_lower");
    const ms = Date.parse(tr.finished) - Date.parse(tr.started);
    return ms < 1000 ? t("automations.trace.ms", { n: ms }) : ms < 60_000 ? t("automations.trace.s", { n: Math.round(ms / 100) / 10 }) : duration(ms / 1000);
  });
  return (
    <div class="overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
      <button
        type="button"
        class="flex w-full items-center gap-3 px-4 py-3 text-start outline-none hover:bg-surface-secondary/60 focus-visible:ring-2 focus-visible:ring-focus"
        aria-expanded={open()}
        onClick={() => open.update((v) => !v)}
      >
        <span class={["size-2.5 shrink-0 rounded-full", props.trace.error ? "bg-danger" : props.trace.finished ? "bg-success" : "bg-warning"]} />
        <span class="min-w-0 flex-1">
          <span class="block text-sm font-medium">{dateTime(props.trace.started)}</span>
          <span class="block truncate text-xs text-muted">
            {props.trace.error ? t("automations.trace.failed", { error: props.trace.error }) : t("automations.editor.steps_took", { n: props.trace.steps.length, took: took() })}
          </span>
        </span>
        <Chip size="sm" variant="soft" color={props.trace.error ? "danger" : "success"}>
          {props.trace.error ? t("automations.editor.error") : props.trace.finished ? t("common.state.ok") : t("automations.ss.running")}
        </Chip>
      </button>
      {open() && (
        <div class="border-t border-separator px-4 py-3">
          <details class="mb-3">
            <summary class="cursor-pointer text-xs font-medium text-muted">{t("automations.editor.trigger")}</summary>
            <pre class="mt-1 overflow-x-auto rounded-lg bg-surface-secondary p-2 font-mono text-xs">{JSON.stringify(props.trace.trigger, null, 2)}</pre>
          </details>
          <TraceTimeline trace={props.trace} />
        </div>
      )}
    </div>
  );
}
