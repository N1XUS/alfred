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
import type { Action, Automation, AutomationMode, Blueprint, Condition, Dict, Recovery, Trace, Trigger } from "../api/types.ts";
import { BlueprintForm, cleanInputs, validateInputs } from "../components/BlueprintForm.tsx";
import { LoadError, Loading, Panel, SectionTitle, FIELD } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { cleanStep, StepDatalists, StepList } from "../components/StepEditor.tsx";
import { NumInput } from "../components/DateTimeInputs.tsx";
import { dateTime, duration, relativeTime } from "../lib/format.ts";
import { guardLeave, navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";

const EMPTY: Automation = {
  alias: "",
  description: "",
  enabled: true,
  mode: "single",
  triggers: [],
  conditions: [],
  actions: [],
};

// ---------- editor ----------

export function AutomationEditor(props: { id: string | null }) {
  const q = untrack(route).query;
  const loading = signal(!!props.id || !!q.get("copy"));
  const loadError = signal("");
  const saving = signal(false);
  const running = signal(false);

  const alias = signal("");
  const description = signal("");
  const mode = signal<string>("single");
  const enabled = signal(true);
  // Recovery (outages): 0 = off.
  const catchUpMin = signal(0);
  const resumeMin = signal(0);
  const retryCount = signal(0);
  // Interval shown as a number + unit; stored in seconds.
  const retryEvery = signal(1);
  const retryUnit = signal<string>("min");
  const lastTriggered = signal<string | null>(null);
  const triggers = signal<Dict[]>([]);
  const conditions = signal<Dict[]>([]);
  const actions = signal<Dict[]>([]);
  /** Bumped on every full load (fetch, AI draft, JSON tab) so the step lists re-create with fresh keys. */
  const version = signal(0);

  const tab = signal<string>(q.get("tab") === "traces" && props.id ? "traces" : "visual");
  const jsonText = signal("");
  const jsonError = signal("");

  const aiOpen = signal(q.get("ai") === "1");
  const aiPrompt = signal("");
  const aiBusy = signal(false);
  const aiExplanation = signal("");

  // Blueprint instance (`use_blueprint`): inputs form instead of the step editors.
  const bpPath = signal<string | null>(null);
  const bpInputs = signal<Dict>({});
  const bpErrors = signal<Record<string, string>>({});
  const blueprint = signal<Blueprint | null>(null);
  const bpError = signal("");
  const loadBlueprint = async (path: string) => {
    if (blueprint()?.path === path) return;
    blueprint.set(null);
    bpError.set("");
    try {
      const bp = await api.blueprint("automation", path);
      blueprint.set(bp);
      if (!alias()) {
        // Prefilling the name is not an edit of the user's.
        const clean = base !== null && !isDirty();
        alias.set(bp.name);
        if (clean) markClean();
      }
    } catch (err) {
      bpError.set(errorMessage(err));
    }
  };

  // Fields the editor does not manage (e.g. `variables`) are kept and sent back on save.
  let extra: Dict = {};
  const loadInto = (a: Automation) => {
    const {
      id: _i,
      alias: _a,
      description: _d,
      mode: _m,
      enabled: _e,
      triggers: _t,
      conditions: _c,
      actions: _x,
      last_triggered: _l,
      use_blueprint: ub,
      recovery: rec,
      ...rest
    } = a;
    // Derived from the blueprint: not kept for blueprint instances.
    extra = rest as Dict;
    if (ub) {
      delete extra.variables;
      delete extra.trigger_variables;
    }
    bpPath.set(ub?.path ?? null);
    bpInputs.set({ ...(ub?.input ?? {}) });
    bpErrors.set({});
    if (ub) void loadBlueprint(ub.path);
    alias.set(a.alias ?? "");
    description.set(a.description ?? "");
    mode.set(a.mode ?? "single");
    enabled.set(a.enabled ?? true);
    catchUpMin.set(rec?.catch_up_within_min ?? 0);
    resumeMin.set(rec?.resume_within_min ?? 0);
    retryCount.set(rec?.retry_attempts ?? 0);
    const secs = rec?.retry_interval_s ?? 60;
    retryUnit.set(secs % 60 === 0 ? "min" : "s");
    retryEvery.set(secs % 60 === 0 ? secs / 60 : secs);
    lastTriggered.set(a.last_triggered ?? null);
    triggers.set((a.triggers ?? []) as Dict[]);
    conditions.set((a.conditions ?? []) as Dict[]);
    actions.set((a.actions ?? []) as Dict[]);
    version.update((n) => n + 1);
  };

  const recovery = (): Recovery | undefined => {
    const r: Recovery = {};
    if (catchUpMin() > 0) r.catch_up_within_min = Math.round(catchUpMin());
    if (resumeMin() > 0) r.resume_within_min = Math.round(resumeMin());
    if (retryCount() > 0) {
      r.retry_attempts = Math.round(retryCount());
      const secs = Math.round(retryEvery() * (retryUnit() === "min" ? 60 : 1));
      if (secs !== 60) r.retry_interval_s = secs;
    }
    return Object.keys(r).length ? r : undefined;
  };

  const build = (): Automation =>
    bpPath()
      ? {
          ...extra,
          ...(props.id ? { id: props.id } : {}),
          alias: alias().trim(),
          description: description().trim(),
          enabled: enabled(),
          mode: "single",
          triggers: [],
          conditions: [],
          actions: [],
          use_blueprint: { path: bpPath()!, input: cleanInputs(bpInputs()) },
          recovery: recovery(),
        }
      : buildPlain();

  const buildPlain = (): Automation => ({
    ...extra,
    ...(props.id ? { id: props.id } : {}),
    alias: alias().trim(),
    description: description().trim(),
    enabled: enabled(),
    mode: mode() as AutomationMode,
    triggers: cleanStep(triggers()) as Trigger[],
    conditions: cleanStep(conditions()) as Condition[],
    actions: cleanStep(actions()) as Action[],
    recovery: recovery(),
  });

  // ---------- unsaved changes ----------
  /** `build()` as loaded / last saved; null until loaded (nothing to lose yet). */
  let base: string | null = null;
  /** JSON tab text as it was when the tab opened (edits there reach `build()` only when the tab is left). */
  let jsonBase = "";
  const markClean = () => {
    base = JSON.stringify(build());
    jsonBase = jsonText();
  };
  const isDirty = (): boolean => {
    if (base === null) return false;
    if (tab() === "json" && jsonText() !== jsonBase) return true;
    return JSON.stringify(build()) !== base;
  };
  const confirmDiscard = () =>
    confirm({
      title: "Discard unsaved changes?",
      body: "This automation has changes that are not saved yet.",
      confirmLabel: "Discard",
      danger: true,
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
          alias: `${a.alias} (copy)`,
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

  const parseJson = (): Automation | null => {
    try {
      const v = JSON.parse(jsonText()) as Automation;
      if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("The automation must be a JSON object.");
      for (const k of ["triggers", "conditions", "actions"] as const) {
        if (v[k] !== undefined && !Array.isArray(v[k])) throw new Error(`"${k}" must be an array.`);
      }
      jsonError.set("");
      return { ...EMPTY, ...v };
    } catch (err) {
      jsonError.set(errorMessage(err));
      return null;
    }
  };

  const selectTab = (key: string | number) => {
    const next = String(key);
    const prev = tab();
    if (prev === next) return;
    if (next === "json") {
      const { id: _id, ...rest } = build();
      jsonText.set(JSON.stringify(rest, null, 2));
      jsonBase = jsonText();
      jsonError.set("");
    }
    if (prev === "json") {
      const parsed = parseJson();
      if (!parsed) {
        toast.danger("Fix the JSON first", { description: jsonError() });
        return;
      }
      loadInto({ ...parsed, last_triggered: lastTriggered() });
    }
    tab.set(next);
  };

  const save = async () => {
    if (tab() === "json") {
      const parsed = parseJson();
      if (!parsed) {
        toast.danger("Invalid JSON", { description: jsonError() });
        return;
      }
      loadInto({ ...parsed, last_triggered: lastTriggered() });
    }
    const a = build();
    if (!a.alias) {
      toast.danger("Give the automation a name");
      return;
    }
    if (bpPath()) {
      const bp = blueprint();
      const errs = bp ? validateInputs(bp, bpInputs()) : {};
      bpErrors.set(errs);
      if (Object.keys(errs).length) {
        toast.danger("Fill in the required blueprint inputs");
        return;
      }
    } else if (!a.triggers.length)
      toast.warning("No triggers", {
        description: "The automation will only run when started manually.",
      });
    saving.set(true);
    const saved = await attempt(() => (props.id ? api.saveAutomation(props.id, a) : api.createAutomation(a)), "Could not save automation", "Automation saved");
    saving.set(false);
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
      title: "Take control?",
      body: "The automation is converted to a regular automation with the blueprint's steps. It no longer follows blueprint updates.",
      confirmLabel: "Take control",
    });
    if (!yes) return;
    const r = await attempt(() => api.validateBlueprint("automation", path, cleanInputs(bpInputs())), "Could not instantiate the blueprint");
    if (!r) return;
    if (!r.valid || !r.resolved) {
      toast.danger("Fix the blueprint inputs first", { description: r.error });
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
    toast.success("Converted. Review the steps, then save.");
  };

  const runNow = async () => {
    if (!props.id) return;
    running.set(true);
    await attempt(() => api.triggerAutomation(props.id!), "Could not run automation", "Automation triggered");
    running.set(false);
  };

  const BlueprintInputs = () => (
    <Panel>
      <div class="mb-4 flex flex-wrap items-start justify-between gap-3">
        <div class="min-w-0">
          <p class="flex items-center gap-2 text-sm font-semibold">
            <Icon icon={LayoutTemplate} size={16} class="text-accent" />
            {blueprint()?.name ?? "Blueprint"}
          </p>
          <p class="font-mono text-xs text-muted">{bpPath()}</p>
          {blueprint()?.description && <p class="mt-1 whitespace-pre-line text-sm text-muted">{blueprint()!.description}</p>}
        </div>
        {isAdmin() && (
          <Button size="sm" variant="secondary" onPress={takeControl}>
            <Icon icon={Unplug} size={14} />
            Take control
          </Button>
        )}
      </div>
      {() =>
        bpError() ? (
          <LoadError message={bpError()} onRetry={() => void loadBlueprint(bpPath()!)} />
        ) : !blueprint() ? (
          <Loading label="Loading blueprint…" />
        ) : (
          untrack(() => <BlueprintForm blueprint={blueprint()!} values={bpInputs} errors={bpErrors} idPrefix="auto-bp" />)
        )
      }
    </Panel>
  );

  const remove = async () => {
    if (!props.id) return;
    const yes = await confirm({
      title: `Delete “${alias()}”?`,
      body: "This cannot be undone.",
      confirmLabel: "Delete",
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(() => api.deleteAutomation(props.id!), "Could not delete automation", "Automation deleted");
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
        title: "Replace the current steps?",
        body: "The draft replaces this automation's triggers, conditions and actions.",
        confirmLabel: "Replace",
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
      if (tab() === "json") {
        const { id: _id, ...rest } = build();
        jsonText.set(JSON.stringify(rest, null, 2));
        jsonBase = jsonText();
      }
      aiExplanation.set(draft.explanation || "Draft loaded. Review it, then save.");
    } catch (err) {
      toast.danger("The assistant could not draft this", {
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
          <Tip label="Back to automations">
            <Button isIconOnly variant="ghost" size="sm" aria-label="Back to automations" onPress={() => navigate("/automations")}>
              <Icon icon={ArrowLeft} size={18} />
            </Button>
          </Tip>
          <div class="min-w-0">
            <h1 class="truncate text-xl font-semibold tracking-tight">{alias() || (props.id ? "Automation" : "New automation")}</h1>
            {props.id && <p class="text-xs text-muted">{lastTriggered() ? `Last triggered ${relativeTime(lastTriggered())}` : "Never triggered"}</p>}
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          {isAdmin() && (
            <Button variant={aiOpen() ? "secondary" : "tertiary"} onPress={() => aiOpen.update((v) => !v)}>
              <Icon icon={Sparkles} size={16} />
              Ask AI
            </Button>
          )}
          {props.id && (
            <>
              <Button variant="secondary" isPending={running()} onPress={runNow}>
                <Icon icon={Play} size={16} />
                Run
              </Button>
              <Tip label="Delete automation">
                <Button variant="danger-soft" isIconOnly aria-label="Delete automation" onPress={remove}>
                  <Icon icon={Trash2} size={16} />
                </Button>
              </Tip>
            </>
          )}
          <Button variant="primary" isPending={saving()} isDisabled={loading()} onPress={save}>
            <Icon icon={Save} size={16} />
            Save
          </Button>
        </div>
      </div>

      {aiOpen() && isAdmin() && (
        <Panel class="mb-5 border-accent/30 bg-accent-soft/30">
          <div class="flex items-start justify-between gap-2">
            <div class="mb-3 flex items-center gap-2 text-sm font-medium">
              <Icon icon={Sparkles} size={16} class="text-accent" />
              Describe the automation and the assistant drafts it. Nothing is saved until you press Save.
            </div>
            <Tip label="Close AI helper">
              <Button isIconOnly size="sm" variant="ghost" aria-label="Close AI box" onPress={() => aiOpen.set(false)}>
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
              aria-label="Describe the automation"
              class="min-h-[4.5rem] w-full flex-1"
              placeholder="e.g. Turn on the porch light at sunset when someone is home, and off at 23:00"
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
              Draft
            </Button>
          </form>
          {aiExplanation() && (
            <Alert status="accent" class="mt-3">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>Draft loaded</Alert.Title>
                <Alert.Description>{aiExplanation()}</Alert.Description>
              </Alert.Content>
            </Alert>
          )}
        </Panel>
      )}

      {() =>
        loading() ? (
          <Loading label="Loading automation…" />
        ) : loadError() ? (
          <LoadError message={loadError()} onRetry={fetchAutomation} />
        ) : (
          untrack(() => (
            <Tabs class="w-full" selectedKey={tab()} onSelectionChange={selectTab}>
              <Tabs.List aria-label="Editor mode">
                <Tabs.Tab id="visual">Visual</Tabs.Tab>
                <Tabs.Tab id="json">JSON</Tabs.Tab>
                {props.id ? <Tabs.Tab id="traces">Traces</Tabs.Tab> : null}
              </Tabs.List>
              <Tabs.Panel id="visual" class="pt-5">
                {() => (
                  <div class="flex flex-col gap-5">
                    <Panel>
                      <div class="grid gap-4 md:grid-cols-2">
                        <TextField variant={FIELD} label="Name" value={alias} placeholder="Porch light at sunset" isRequired />
                        {!bpPath() && (
                          <Pick
                            variant={FIELD}
                            label="Mode"
                            value={mode}
                            items={[
                              {
                                value: "single",
                                label: "Single: ignore new runs while running",
                              },
                              {
                                value: "restart",
                                label: "Restart: stop the current run",
                              },
                              {
                                value: "queued",
                                label: "Queued: run one after another",
                              },
                              {
                                value: "parallel",
                                label: "Parallel: run side by side",
                              },
                            ]}
                          />
                        )}
                        <div class="md:col-span-2">
                          <TextField variant={FIELD} label="Description" value={description} placeholder="Optional" />
                        </div>
                        <Switch isSelected={enabled} label="Enabled" />
                      </div>
                    </Panel>
                    {() => {
                      version();
                      if (bpPath()) return untrack(() => <BlueprintInputs />);
                      return untrack(() => (
                        <>
                          <StepSection title="When" hint="Any of these triggers starts the automation." count={triggers().length}>
                            <StepList kind="trigger" value={triggers} onChange={(l) => triggers.set(l)} />
                          </StepSection>
                          <StepSection title="And if" hint="All conditions must pass (optional)." count={conditions().length}>
                            <StepList kind="condition" value={conditions} onChange={(l) => conditions.set(l)} />
                          </StepSection>
                          <StepSection title="Then do" hint="Actions run in order." count={actions().length}>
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
                {() => (
                  <div class="flex flex-col gap-3">
                    <TextArea
                      variant={FIELD}
                      aria-label="Automation JSON"
                      class="min-h-[28rem] w-full font-mono text-xs leading-relaxed"
                      spellCheck={false}
                      value={() => jsonText()}
                      onInput={(e) => {
                        jsonText.set(e.currentTarget.value);
                        parseJson();
                      }}
                    />
                    {jsonError() ? (
                      <p class="text-sm text-danger">{jsonError()}</p>
                    ) : (
                      <p class="text-xs text-muted">Valid JSON. Switching back to Visual applies these changes.</p>
                    )}
                  </div>
                )}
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
    [catchUp() && `catch up ≤ ${catchUpMin()} min`, resume() && `finish ≤ ${resumeMin()} min late`, retry() && `retry ${retryCount()}× every ${retryEvery()} ${retryUnit() === "min" ? "min" : "s"}`].filter(Boolean).join(" · ") || "off";
  return (
    <Disclosure isExpanded={open} class="rounded-xl border border-separator/70 bg-surface px-4">
      <Disclosure.Heading>
        <Button slot="trigger" variant="ghost" class="-mx-2 w-[calc(100%+1rem)] justify-between font-normal">
          <span class="flex flex-col items-start text-left">
            <span class="font-medium">Recovery</span>
            <span class="text-xs text-muted">Power cuts and devices that don't answer · {summary()}</span>
          </span>
          <Disclosure.Indicator />
        </Button>
      </Disclosure.Heading>
      <Disclosure.Content>
        <Disclosure.Body class="flex flex-col gap-5 pb-4 pt-1">
          <div class="flex flex-col gap-2">
            <Switch isSelected={catchUp} label="Run triggers missed while the hub was off" />
            <p class="text-xs text-muted">
              After a power cut or restart, a time or sun trigger that was due during the outage runs once, if it is not too late.
              Conditions are still checked.
            </p>
            {() =>
              catchUp() && (
                <label class="flex items-center gap-2 text-sm">
                  <span>If missed less than</span>
                  <NumInput
                    aria-label="Catch-up window in minutes"
                    class="w-24"
                    min={1}
                    max={1440}
                    value={() => catchUpMin()}
                    onChange={(v) => catchUpMin.set(Math.max(1, v ?? 1))}
                  />
                  <span>minutes ago</span>
                </label>
              )
            }
          </div>
          <div class="flex flex-col gap-2">
            <Switch isSelected={resume} label="Finish runs interrupted by a restart" />
            <p class="text-xs text-muted">
              A run waiting in a delay (for example "turn the light off after 30 minutes") continues after the hub restarts, unless the
              automation was changed meanwhile.
            </p>
            {() =>
              resume() && (
                <label class="flex items-center gap-2 text-sm">
                  <span>If less than</span>
                  <NumInput
                    aria-label="Resume window in minutes"
                    class="w-24"
                    min={1}
                    max={1440}
                    value={() => resumeMin()}
                    onChange={(v) => resumeMin.set(Math.max(1, v ?? 1))}
                  />
                  <span>minutes late</span>
                </label>
              )
            }
          </div>
          <div class="flex flex-col gap-2">
            <Switch isSelected={retry} label="Retry actions that fail" />
            <p class="text-xs text-muted">
              When a device is offline or the network is down, keep trying instead of giving up. A retry is skipped if the device got a
              newer command meanwhile, and a new trigger replaces a pending retry. Each attempt shows in the trace.
            </p>
            {() =>
              retry() && (
                <div class="flex flex-wrap items-center gap-2 text-sm">
                  <span>Try again</span>
                  <NumInput
                    aria-label="Number of retries"
                    class="w-20"
                    min={1}
                    max={100}
                    value={() => retryCount()}
                    onChange={(v) => retryCount.set(Math.min(100, Math.max(1, v ?? 1)))}
                  />
                  <span>times, every</span>
                  <NumInput
                    aria-label="Time between retries"
                    class="w-20"
                    min={1}
                    max={retryUnit() === "min" ? 1440 : 86400}
                    value={() => retryEvery()}
                    onChange={(v) => retryEvery.set(Math.max(1, v ?? 1))}
                  />
                  <Pick
                    aria-label="Unit of the time between retries"
                    class="w-32"
                    value={retryUnit}
                    items={[
                      { value: "s", label: "seconds" },
                      { value: "min", label: "minutes" },
                    ]}
                  />
                </div>
              )
            }
          </div>
          <p class="text-xs text-muted">Heating and climate schedules always recover on their own.</p>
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
  const traces = signal<Trace[] | null>(null);
  const error = signal("");
  const load = async () => {
    traces.set(null);
    error.set("");
    try {
      traces.set(await api.traces(props.id));
    } catch (err) {
      error.set(errorMessage(err));
      traces.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });
  return (
    <div>
      {() =>
        traces() === null ? (
          <Loading label="Loading traces…" />
        ) : error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : !traces()!.length ? (
          <p class="py-10 text-center text-sm text-muted">No runs recorded yet. Use Run to try it.</p>
        ) : (
          <div class="flex flex-col gap-3">
            <div class="flex justify-end">
              <Button size="sm" variant="ghost" onPress={load}>
                Refresh
              </Button>
            </div>
            <For each={traces()!} by={(t) => t.run_id}>
              {(t, i) => <TraceCard trace={t()} initiallyOpen={i() === 0} />}
            </For>
          </div>
        )
      }
    </div>
  );
}

function TraceCard(props: { trace: Trace; initiallyOpen: boolean }) {
  const open = signal(untrack(() => props.initiallyOpen));
  const took = computed(() => {
    const t = props.trace;
    if (!t.finished) return "running";
    const ms = Date.parse(t.finished) - Date.parse(t.started);
    return ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : duration(ms / 1000);
  });
  return (
    <div class="overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
      <button
        type="button"
        class="flex w-full items-center gap-3 px-4 py-3 text-left outline-none hover:bg-surface-secondary/60 focus-visible:ring-2 focus-visible:ring-focus"
        aria-expanded={open()}
        onClick={() => open.update((v) => !v)}
      >
        <span class={["size-2.5 shrink-0 rounded-full", props.trace.error ? "bg-danger" : props.trace.finished ? "bg-success" : "bg-warning"]} />
        <span class="min-w-0 flex-1">
          <span class="block text-sm font-medium">{dateTime(props.trace.started)}</span>
          <span class="block truncate text-xs text-muted">
            {props.trace.error ? `Failed: ${props.trace.error}` : `${props.trace.steps.length} step${props.trace.steps.length === 1 ? "" : "s"} · ${took()}`}
          </span>
        </span>
        <Chip size="sm" variant="soft" color={props.trace.error ? "danger" : "success"}>
          {props.trace.error ? "Error" : props.trace.finished ? "OK" : "Running"}
        </Chip>
      </button>
      {open() && (
        <div class="border-t border-separator px-4 py-3">
          <details class="mb-3">
            <summary class="cursor-pointer text-xs font-medium text-muted">Trigger</summary>
            <pre class="mt-1 overflow-x-auto rounded-lg bg-surface-secondary p-2 font-mono text-xs">{JSON.stringify(props.trace.trigger, null, 2)}</pre>
          </details>
          <TraceTimeline trace={props.trace} />
        </div>
      )}
    </div>
  );
}
