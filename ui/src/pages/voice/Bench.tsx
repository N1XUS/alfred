// Settings → Voice: per-pipeline benchmark and its report.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { TextField } from "@rivetjs/ui/textfield";
import { ChevronDown, ChevronRight, CircleCheck, CircleX, Gauge } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { voiceApi, type BenchProvider, type BenchReport, type Pipeline } from "../../api/voice.ts";
import { FIELD, Loading } from "../../components/common.tsx";
import { ms, pct } from "./shared.ts";

export function BenchPanel(props: { pipeline: Pipeline }) {
  const count = signal("10");
  const running = signal(false);
  const report = signal<BenchReport | null>(null);
  const error = signal("");

  const run = async () => {
    const n = Math.max(1, Math.min(100, Math.round(Number(count()) || 10)));
    running.set(true);
    error.set("");
    try {
      report.set(await voiceApi.bench({ pipeline: props.pipeline.id, generate: n }));
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      running.set(false);
    }
  };

  return (
    <div class="flex flex-col gap-3 border-t border-separator bg-surface-secondary/40 p-3">
      <div class="flex flex-wrap items-end gap-2">
        <div class="w-40">
          <TextField variant={FIELD} label="Generated clips" value={count} inputMode="numeric" />
        </div>
        <Button variant="primary" isPending={running()} onPress={() => void run()}>
          <Icon icon={Gauge} size={16} />
          Run benchmark
        </Button>
        <p class="basis-full text-xs text-muted">
          Synthesises phrases for your own devices with the pipeline's text-to-speech and runs them through every speech-to-text engine. Timings reflect the
          machine running the hub.
        </p>
      </div>
      {error() && <p class="break-words text-sm text-danger">{error()}</p>}
      {running() && !report() && <Loading label="Benchmarking… this can take a minute" />}
      {report() && <BenchReportView report={report()!} />}
    </div>
  );
}

export function BenchReportView(props: { report: BenchReport }) {
  return (
    <div class="flex flex-col gap-3">
      <p class="text-xs text-muted">
        {props.report.clips} clip{props.report.clips === 1 ? "" : "s"}
        {props.report.generated ? " (generated)" : ""}. Results reflect the machine running the hub.
        {props.report.note ? ` ${props.report.note}` : ""}
      </p>
      {props.report.chain && (
        <div class="flex flex-wrap gap-x-5 gap-y-1 rounded-xl bg-accent-soft/40 px-3 py-2 text-sm">
          <span class="font-medium">Configured fallback chain</span>
          <span>p50 {ms(props.report.chain.latency_ms_p50)}</span>
          <span>p95 {ms(props.report.chain.latency_ms_p95)}</span>
          <span>WER {pct(props.report.chain.wer)}</span>
          <span>Intent match {pct(props.report.chain.intent_match_rate)}</span>
          {props.report.chain.false_command_rate != null && <span>False commands {pct(props.report.chain.false_command_rate)}</span>}
        </div>
      )}
      <div class="overflow-x-auto">
        <table class="w-full min-w-[640px] text-left text-sm">
          <thead class="text-xs uppercase tracking-wide text-muted">
            <tr class="whitespace-nowrap border-b border-separator">
              <th class="py-2 pr-3 font-medium">Engine</th>
              <th class="py-2 pr-3 text-right font-medium">p50</th>
              <th class="py-2 pr-3 text-right font-medium">p95</th>
              <th class="py-2 pr-3 text-right font-medium">WER</th>
              <th class="py-2 pr-3 text-right font-medium">Intent match</th>
              <th class="py-2 pr-3 text-right font-medium">No match</th>
              <th class="py-2 pr-3 text-right font-medium">Hub CPU</th>
              <th class="py-2 text-right font-medium">Service CPU</th>
            </tr>
          </thead>
          <tbody>
            <For each={props.report.providers} by={(p) => p.engine}>
              {(p) => <ProviderRows provider={p()} />}
            </For>
          </tbody>
        </table>
      </div>
    </div>
  );
}

function ProviderRows(props: { provider: BenchProvider }) {
  const open = signal(false);
  return (
    <>
      <tr class="whitespace-nowrap border-b border-separator/60 tabular-nums">
        <td class="py-2 pr-3 font-medium">
          <button
            type="button"
            class="flex items-center gap-1 rounded outline-none hover:text-accent focus-visible:ring-2 focus-visible:ring-focus"
            aria-expanded={open()}
            onClick={() => open.update((v) => !v)}
          >
            <Icon icon={open() ? ChevronDown : ChevronRight} size={14} />
            {props.provider.engine}
          </button>
        </td>
        <td class="py-2 pr-3 text-right">{ms(props.provider.latency_ms_p50)}</td>
        <td class="py-2 pr-3 text-right">{ms(props.provider.latency_ms_p95)}</td>
        <td class="py-2 pr-3 text-right">{pct(props.provider.wer)}</td>
        <td class="py-2 pr-3 text-right">{pct(props.provider.intent_match_rate)}</td>
        <td class="py-2 pr-3 text-right">{pct(props.provider.no_match_rate)}</td>
        <td class="py-2 pr-3 text-right">{ms(props.provider.cpu_ms_hub)}</td>
        <td class="py-2 text-right">{ms(props.provider.cpu_ms_service)}</td>
      </tr>
      {open() &&
        props.provider.results.map((r) => (
          <tr class="border-b border-separator/40 bg-surface-secondary/50 text-xs">
            <td class="py-1.5 pl-6 pr-3" colSpan={2}>
              <span class="block text-muted">{r.name}</span>
              <span class="block">“{r.label}”</span>
            </td>
            <td class="py-1.5 pr-3" colSpan={3}>
              <span class={r.wer > 0 ? "text-warning" : ""}>“{r.transcript}”</span>
            </td>
            <td class="whitespace-nowrap py-1.5 pr-3 text-right tabular-nums">{ms(r.latency_ms)}</td>
            <td class="whitespace-nowrap py-1.5 pr-3 text-right tabular-nums">WER {pct(r.wer)}</td>
            <td class="py-1.5 text-right">
              <span class="inline-flex items-center gap-1">
                <Icon icon={r.intent_match ? CircleCheck : CircleX} size={13} class={r.intent_match ? "text-success" : "text-danger"} />
                {r.confidence !== null ? pct(r.confidence) : ""}
              </span>
            </td>
          </tr>
        ))}
    </>
  );
}
