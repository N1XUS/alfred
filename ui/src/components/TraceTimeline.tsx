// Trace timeline: inputs, then each step with its time offset from the start, waits between steps
// (delays, wait_for_trigger) made visible, what it did in plain words and the variables it changed.
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { api } from "../api/client.ts";
import type { Dict, Trace, TraceStep } from "../api/types.ts";
import { dateTime } from "../lib/format.ts";

const fmtMs = (ms: number) => (ms < 1000 ? `${Math.round(ms)} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : ms < 3_600_000 ? `${Math.round(ms / 60_000)} min` : `${(ms / 3_600_000).toFixed(1)} h`);

const short = (v: unknown) => {
  const s = typeof v === "string" ? v : JSON.stringify(v);
  return s.length > 60 ? `${s.slice(0, 57)}…` : s;
};

/** `sequence/1/then/0` → `2 › then › 1` (1-based action numbers). */
export function stepLabel(path: string): string {
  const parts = path.split("/").filter((p, i) => !(i === 0 && (p === "sequence" || p === "actions" || p === "action")));
  return parts.map((p) => (/^\d+$/.test(p) ? String(Number(p) + 1) : p.replace(/_/g, " "))).join(" › ") || path;
}

/** What a step did, in a few words (from the engine's step result). */
export function stepSummary(s: TraceStep): string {
  if (s.error) return s.error;
  const r = s.result as Dict | null | undefined;
  if (!r || typeof r !== "object") return r === undefined || r === null ? "" : short(r);
  if (typeof r.service === "string") {
    const n = Array.isArray(r.changed) ? r.changed.length : 0;
    return `Called ${r.service}${n ? ` · ${n} change${n === 1 ? "" : "s"}` : ""}`;
  }
  if (typeof r.delay_s === "number") return `Wait ${fmtMs(r.delay_s * 1000)}`;
  if ("skipped" in r) return `Skipped: ${short(r.skipped)}`;
  if ("stop" in r) return `Stopped: ${short(r.stop)}`;
  if ("if" in r) return r.if ? "Condition passed" : "Condition failed";
  if ("variables" in r) return "Set variables";
  if ("event" in r) return `Fired event ${short(r.event)}`;
  if ("scene" in r) return `Activated ${short(r.scene)}`;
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
          <p class="mb-1 text-xs font-medium text-muted">Inputs</p>
          <Vars vars={props.trace.variables} label="Inputs" />
        </div>
      )}
      <p class="-mb-2 text-xs font-medium text-muted">Steps</p>
      <ol class="flex flex-col" aria-label="Steps">
        {steps.map((s, i) => {
          const at = s.at ? Date.parse(s.at) : NaN;
          const prev = i === 0 ? t0 : steps[i - 1].at ? Date.parse(steps[i - 1].at!) : NaN;
          const gap = at - prev;
          return (
            <>
              {gap >= 1000 && (
                <li class="flex items-center gap-3 py-1 text-[11px] text-muted">
                  <span class="w-14 shrink-0" />
                  <span class="ml-[0.2rem] h-5 border-l-2 border-dashed border-separator" aria-hidden="true" />
                  <span>waited {fmtMs(gap)}</span>
                </li>
              )}
              <li class="flex items-start gap-3 py-1">
                <span class="w-14 shrink-0 pt-0.5 text-right font-mono text-[11px] tabular-nums text-muted">{Number.isNaN(at) ? "" : `+${fmtMs(at - t0)}`}</span>
                <span class={["mt-1.5 size-2.5 shrink-0 rounded-full", s.error ? "bg-danger" : "bg-accent"]} aria-hidden="true" />
                <div class="min-w-0 flex-1">
                  <p class="text-xs">
                    <span class="font-medium">{stepLabel(s.path)}</span>
                    <span class={s.error ? "text-danger" : "text-muted"}> · {stepSummary(s)}</span>
                  </p>
                  {s.changed && <Vars vars={s.changed} label="Changed variables" />}
                  {!s.error && s.result !== null && typeof s.result === "object" && !PLAIN.some((k) => k in (s.result as Dict)) && (
                    <details class="mt-0.5">
                      <summary class="cursor-pointer text-[11px] text-muted">Details</summary>
                      <pre class="mt-1 overflow-x-auto rounded-lg bg-surface-secondary p-2 font-mono text-[11px] text-muted">{JSON.stringify(s.result, null, 2)}</pre>
                    </details>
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
      .then((t) => traces.set(t.slice(0, 5)))
      .catch(() => traces.set([]));
  });
  return (
    <>
      {() =>
        traces() === null ? (
          <p class="text-xs text-muted">Loading…</p>
        ) : !traces()!.length ? (
          <p class="text-xs text-muted">No runs yet.</p>
        ) : (
          <ul class="flex flex-col gap-2">
            {traces()!.map((t) => (
              <li class="rounded-xl border border-separator px-3 py-2">
                <details>
                  <summary class="flex cursor-pointer items-center gap-2 text-xs">
                    <span class={["size-2 shrink-0 rounded-full", t.error ? "bg-danger" : t.finished ? "bg-success" : "bg-warning"]} aria-hidden="true" />
                    <span class="font-medium">{dateTime(t.started)}</span>
                    <span class="truncate text-muted">{t.error ? `Failed: ${t.error}` : (t.outcome ?? "")}</span>
                  </summary>
                  <div class="mt-2">
                    <TraceTimeline trace={t} />
                  </div>
                </details>
              </li>
            ))}
          </ul>
        )
      }
    </>
  );
}
