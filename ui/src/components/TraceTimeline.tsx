// i18n: strict
// Trace timeline: inputs, then each step with its time offset from the start, waits between steps
// (delays, wait_for_trigger) made visible, what it did in plain words and the variables it changed.
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Spinner } from "@rivetjs/ui/spinner";
import { Status } from "@rivetjs/ui/status";
import { api } from "../api/client.ts";
import type { Dict, Trace, TraceStep } from "../api/types.ts";
import { dateTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { More } from "./common.tsx";
import { Snippet } from "./Snippet.tsx";

const fmtMs = (ms: number) =>
  ms < 1000
    ? t("automations.trace.ms", { n: Math.round(ms) })
    : ms < 60_000
      ? t("automations.trace.s", { n: Math.round(ms / 100) / 10 })
      : ms < 3_600_000
        ? t("automations.trace.min", { n: Math.round(ms / 60_000) })
        : t("automations.trace.h", { n: Math.round(ms / 360_000) / 10 });

const short = (v: unknown) => {
  const s = typeof v === "string" ? v : JSON.stringify(v);
  return s.length > 60 ? `${s.slice(0, 57)}…` : s;
};

/** `sequence/1/then/0` → `2 › then › 1` (1-based action numbers). */
function stepLabel(path: string): string {
  const parts = path.split("/").filter((p, i) => !(i === 0 && (p === "sequence" || p === "actions" || p === "action")));
  return parts.map((p) => (/^\d+$/.test(p) ? String(Number(p) + 1) : p.replace(/_/g, " "))).join(" › ") || path;
}

/** What a step did, in a few words (from the engine's step result). */
function stepSummary(s: TraceStep): string {
  if (s.error) return s.error;
  const r = s.result as Dict | null | undefined;
  if (!r || typeof r !== "object") return r === undefined || r === null ? "" : short(r);
  if (typeof r.service === "string") {
    const n = Array.isArray(r.changed) ? r.changed.length : 0;
    return n ? t("automations.trace.called_changes", { service: r.service, n }) : t("automations.trace.called", { service: r.service });
  }
  if (typeof r.delay_s === "number") return t("automations.trace.wait", { time: fmtMs(r.delay_s * 1000) });
  if ("skipped" in r) return t("automations.trace.skipped", { why: short(r.skipped) });
  if ("stop" in r) return t("automations.trace.stopped", { why: short(r.stop) });
  if ("if" in r) return r.if ? t("automations.trace.condition_passed") : t("automations.trace.condition_failed");
  if ("variables" in r) return t("automations.trace.set_variables");
  if ("event" in r) return t("automations.trace.fired_event", { event: short(r.event) });
  if ("scene" in r) return t("automations.trace.activated", { scene: short(r.scene) });
  return short(r);
}

function Vars(props: { vars: Dict; label: string }) {
  return (
    <div class="flex flex-wrap items-center gap-1" aria-label={props.label}>
      {Object.entries(props.vars).map(([k, v]) => (
        <span class="max-w-full truncate rounded-md bg-surface-secondary px-1.5 py-0.5 font-mono text-[11px]" title={`${k} = ${JSON.stringify(v)}`}>
          {k} = {short(v)}
        </span>
      ))}
    </div>
  );
}

/** Results the one-line summary already says in full (no "Details" needed). */
const PLAIN = ["delay_s", "skipped", "stop", "if", "variables", "event", "scene"];

export function TraceTimeline(props: { trace: Trace }) {
  const t0 = Date.parse(props.trace.started);
  const steps = props.trace.steps;
  return (
    <div class="flex flex-col gap-3">
      {props.trace.variables && Object.keys(props.trace.variables).length > 0 && (
        <div>
          <p class="mb-1 text-xs font-medium text-muted">{t("automations.trace.inputs")}</p>
          <Vars vars={props.trace.variables} label={t("automations.trace.inputs")} />
        </div>
      )}
      <p class="-mb-2 text-xs font-medium text-muted">{t("automations.trace.steps")}</p>
      <ol class="flex flex-col" aria-label={t("automations.trace.steps")}>
        {steps.map((s, i) => {
          const at = s.at ? Date.parse(s.at) : NaN;
          const prev = i === 0 ? t0 : steps[i - 1].at ? Date.parse(steps[i - 1].at!) : NaN;
          const gap = at - prev;
          return (
            <>
              {gap >= 1000 && (
                <li class="flex items-center gap-3 py-1 text-[11px] text-muted">
                  <span class="w-14 shrink-0" />
                  <span class="ms-[0.2rem] h-5 border-s-2 border-dashed border-separator" aria-hidden="true" />
                  <span>{t("automations.trace.waited", { time: fmtMs(gap) })}</span>
                </li>
              )}
              <li class="flex items-start gap-3 py-1">
                <span class="w-14 shrink-0 pt-0.5 text-end font-mono text-[11px] tabular-nums text-muted">{Number.isNaN(at) ? "" : `+${fmtMs(at - t0)}`}</span>
                <Status color={s.error ? "danger" : "accent"} class="mt-1.5" aria-hidden="true" />
                <div class="min-w-0 flex-1">
                  <p class="text-xs">
                    <span class="font-medium">{stepLabel(s.path)}</span>
                    <span class={s.error ? "text-danger" : "text-muted"}> · {stepSummary(s)}</span>
                  </p>
                  {s.changed && <Vars vars={s.changed} label={t("automations.trace.changed_variables")} />}
                  {!s.error && s.result !== null && typeof s.result === "object" && !PLAIN.some((k) => k in (s.result as Dict)) && (
                    <More class="mt-0.5" summary={t("automations.trace.details")} triggerClass="text-[11px] font-normal" bodyClass="pt-1">
                      <Snippet code={JSON.stringify(s.result, null, 2)} language="json" label={t("automations.trace.details")} maxHeight="16rem" />
                    </More>
                  )}
                </div>
              </li>
            </>
          );
        })}
      </ol>
    </div>
  );
}

/** Last runs of a script (`script.<id>` traces), newest first; each expands into its timeline. */
export function RecentRuns(props: { traceKey: string }) {
  const traces = signal<Trace[] | null>(null);
  clientEffect(() => {
    const key = props.traceKey;
    api
      .traces(key)
      .then((list) => traces.set(list.slice(0, 5)))
      .catch(() => traces.set([]));
  });
  return (
    <>
      {() =>
        traces() === null ? (
          <p class="flex items-center gap-2 text-xs text-muted">
            <Spinner size="sm" />
            {t("common.status.loading")}
          </p>
        ) : !traces()!.length ? (
          <p class="text-xs text-muted">{t("automations.trace.no_runs")}</p>
        ) : (
          <ul class="flex flex-col gap-2">
            {traces()!.map((tr) => (
              <li class="rounded-xl border border-separator px-3 py-2">
                <More
                  summary={
                    <>
                      <Status color={tr.error ? "danger" : tr.finished ? "success" : "warning"} aria-hidden="true" />
                      <span class="font-medium text-foreground">{dateTime(tr.started)}</span>
                      <span class="min-w-0 truncate font-normal">{tr.error ? t("automations.trace.failed", { error: tr.error }) : (tr.outcome ?? "")}</span>
                    </>
                  }
                  triggerClass="gap-2"
                  bodyClass="pt-2"
                >
                  <TraceTimeline trace={tr} />
                </More>
              </li>
            ))}
          </ul>
        )
      }
    </>
  );
}
