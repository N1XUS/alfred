// Automation editor draft: the form state of one automation, loading it from an Automation and building one back.
import { signal } from "@rivetjs/reactivity";
import { api, errorMessage } from "../api/client.ts";
import type { Action, Automation, AutomationMode, Blueprint, Condition, Dict, Recovery, Trigger } from "../api/types.ts";
import { cleanInputs } from "../components/BlueprintForm.tsx";
import { cleanStep } from "../components/StepEditor.tsx";

export const EMPTY: Automation = {
  alias: "",
  description: "",
  enabled: true,
  mode: "single",
  triggers: [],
  conditions: [],
  actions: [],
};

/**
 * Form state of the automation editor. `id` is the automation being edited (null for a new one);
 * `onBlueprint` runs when a blueprint instance's blueprint has loaded.
 */
export function createAutomationDraft(opts: { id: () => string | null; onBlueprint?: (bp: Blueprint) => void }) {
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
      opts.onBlueprint?.(bp);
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
          ...(opts.id() ? { id: opts.id()! } : {}),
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
    ...(opts.id() ? { id: opts.id()! } : {}),
    alias: alias().trim(),
    description: description().trim(),
    enabled: enabled(),
    mode: mode() as AutomationMode,
    triggers: cleanStep(triggers()) as Trigger[],
    conditions: cleanStep(conditions()) as Condition[],
    actions: cleanStep(actions()) as Action[],
    recovery: recovery(),
  });

  return {
    alias, description, mode, enabled, lastTriggered, triggers, conditions, actions, version,
    catchUpMin, resumeMin, retryCount, retryEvery, retryUnit,
    bpPath, bpInputs, bpErrors, blueprint, bpError, loadBlueprint,
    loadInto, build,
  };
}
