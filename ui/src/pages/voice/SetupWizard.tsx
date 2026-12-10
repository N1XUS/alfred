// Settings → Voice: setup wizard (hardware + Wyoming discovery + presets).
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import { BookOpen, CircleCheck, CircleX, Cpu, Plus, Radar, RefreshCw, Sparkles, Wand2 } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt } from "../../api/store.ts";
import { voiceApi, type BenchReport, type Pipeline, type PresetId, type Recommendation, type VoiceDiscovered, type VoicePreset } from "../../api/voice.ts";
import { LoadError, Loading, Panel, SectionTitle } from "../../components/common.tsx";
import { bytes } from "../../lib/format.ts";
import { playTts } from "../../lib/voice.ts";
import { BenchReportView } from "./Bench.tsx";

interface Step {
  label: string;
  status: "running" | "ok" | "error";
  detail?: string;
}

export function SetupWizard(props: { onChanged: () => Promise<void> }) {
  const rec = signal<Recommendation | null>(null);
  const error = signal("");
  const adding = signal<string | null>(null);
  const running = signal<PresetId | null>(null);
  const steps = signal<Step[]>([]);
  const report = signal<BenchReport | null>(null);

  const load = async () => {
    try {
      rec.set(await voiceApi.recommendation());
      error.set("");
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

  const add = async (d: VoiceDiscovered) => {
    adding.set(d.id);
    await attempt(async () => {
      await api.createEntry("wyoming", { title: d.name, options: { host: d.host, ...(d.port ? { port: d.port } : {}) } });
      toast.success(`Added ${d.name}`);
      await Promise.all([load(), props.onChanged()]);
    }, `Could not add ${d.name}`);
    adding.set(null);
  };

  const pushStep = (s: Step) => steps.update((l) => [...l, s]);
  const settleStep = (status: Step["status"], detail?: string) =>
    steps.update((l) => (l.length ? [...l.slice(0, -1), { ...l[l.length - 1], status, detail: detail ?? l[l.length - 1].detail }] : l));

  const choose = async (preset: VoicePreset) => {
    running.set(preset.id);
    report.set(null);
    steps.set([]);
    pushStep({ label: `Creating the “${preset.title}” pipeline`, status: "running" });
    let pipeline: Pipeline;
    try {
      pipeline = await voiceApi.setup({ preset: preset.id });
      settleStep("ok", `${pipeline.name} (now preferred)`);
      await props.onChanged();
    } catch (err) {
      settleStep("error", errorMessage(err));
      running.set(null);
      return;
    }
    pushStep({ label: "Speaking a test phrase", status: "running" });
    try {
      const tts = await voiceApi.tts({ text: "Voice assistant is ready", pipeline: pipeline.id });
      settleStep("ok", "“Voice assistant is ready”");
      playTts(tts).catch((err: Error) => toast.warning("Could not play the test phrase", { description: err.message }));
    } catch (err) {
      settleStep("error", errorMessage(err));
    }
    pushStep({ label: "Benchmarking speech recognition (5 generated clips)", status: "running" });
    try {
      const r = await voiceApi.bench({ pipeline: pipeline.id, generate: 5 });
      report.set(r);
      settleStep("ok", `${r.clips} clips · ${r.providers.length} engine${r.providers.length === 1 ? "" : "s"}`);
    } catch (err) {
      settleStep("error", errorMessage(err));
    }
    running.set(null);
    void load();
  };

  return (
    <Panel>
      <SectionTitle
        title="Set up voice"
        icon={Wand2}
        actions={
          <Button size="sm" variant="ghost" onPress={() => void load()}>
            <Icon icon={RefreshCw} size={14} />
            Refresh
          </Button>
        }
      />
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={() => void load()} />
        ) : !rec() ? (
          <Loading label="Checking the hub…" />
        ) : (
          <div class="flex flex-col gap-5">
            <div class="flex flex-wrap items-center gap-x-5 gap-y-2 rounded-xl bg-surface-secondary px-4 py-3 text-sm">
              <span class="flex items-center gap-2 font-medium">
                <Icon icon={Cpu} size={16} class="text-muted" />
                {rec()!.hardware.cpu_model || "Unknown CPU"}
              </span>
              <span class="text-muted">
                {rec()!.hardware.arch} · {rec()!.hardware.os}
              </span>
              <span class="text-muted">
                {rec()!.hardware.cores} core{rec()!.hardware.cores === 1 ? "" : "s"}
              </span>
              <span class="text-muted">{bytes(rec()!.hardware.ram_mb * 1024 * 1024)} RAM</span>
            </div>

            <div>
              <p class="mb-2 flex items-center gap-2 text-sm font-medium">
                <Icon icon={Radar} size={15} class="text-muted" />
                Wyoming services on your network
              </p>
              {rec()!.discovered.length ? (
                <div class="grid gap-2 md:grid-cols-2">
                  <For each={rec()!.discovered} by={(d) => d.id}>
                    {(d) => (
                      <div class="flex items-center gap-3 rounded-xl border border-dashed border-accent/40 px-3 py-2">
                        <div class="min-w-0 flex-1">
                          <p class="truncate text-sm font-medium">{d().name}</p>
                          <p class="truncate text-xs text-muted">
                            {d().host}
                            {d().port ? `:${d().port}` : ""}
                            {d().properties.program ? ` · ${d().properties.program}` : ""}
                          </p>
                        </div>
                        <Button size="sm" variant="primary" isPending={adding() === d().id} onPress={() => void add(d())}>
                          <Icon icon={Plus} size={14} />
                          Add
                        </Button>
                      </div>
                    )}
                  </For>
                </div>
              ) : (
                <p class="text-xs text-muted">
                  None found right now.{" "}
                  {rec()!.configured.stt.length + rec()!.configured.tts.length
                    ? `Configured: ${[...rec()!.configured.stt, ...rec()!.configured.tts, ...rec()!.configured.wake].join(", ")}.`
                    : "Start a Wyoming service (e.g. wyoming-vosk, wyoming-piper) or add one under Integrations → Wyoming."}
                </p>
              )}
            </div>

            <div class="grid gap-3 lg:grid-cols-3">
              <For each={rec()!.presets} by={(p) => p.id}>
                {(p) => <PresetCard preset={p()} running={running()} onChoose={() => void choose(p())} />}
              </For>
            </div>

            {steps().length > 0 && (
              <div class="flex flex-col gap-1.5 rounded-xl border border-separator p-3">
                <For each={steps()} by={(s) => s.label}>
                  {(s) => (
                    <div class="flex items-start gap-2 text-sm">
                      <span class="mt-0.5 flex size-4 shrink-0 items-center justify-center">
                        {s().status === "running" ? (
                          <Spinner size="sm" />
                        ) : (
                          <Icon icon={s().status === "ok" ? CircleCheck : CircleX} size={16} class={s().status === "ok" ? "text-success" : "text-danger"} />
                        )}
                      </span>
                      <div class="min-w-0">
                        <p class="font-medium">{s().label}</p>
                        {s().detail && <p class={["break-words text-xs", s().status === "error" ? "text-danger" : "text-muted"]}>{s().detail}</p>}
                      </div>
                    </div>
                  )}
                </For>
              </div>
            )}
            {report() && <BenchReportView report={report()!} />}
          </div>
        )
      }
    </Panel>
  );
}

function PresetCard(props: { preset: VoicePreset; running: PresetId | null; onChoose: () => void }) {
  return (
    <div class={["flex flex-col gap-3 rounded-2xl border p-4", props.preset.recommended ? "border-accent/60 bg-accent-soft/30" : "border-separator"]}>
      <div class="flex items-start justify-between gap-2">
        <p class="font-semibold">{props.preset.title}</p>
        {props.preset.recommended && (
          <Chip size="sm" variant="soft" color="accent">
            <Icon icon={Sparkles} size={12} />
            Recommended
          </Chip>
        )}
      </div>
      <p class="text-sm text-muted">{props.preset.summary}</p>
      {props.preset.requirements.length > 0 && (
        <ul class="list-disc space-y-0.5 pl-5 text-xs">
          {props.preset.requirements.map((r) => (
            <li>{r}</li>
          ))}
        </ul>
      )}
      {props.preset.recommended && props.preset.reasons.length > 0 && (
        <ul class="space-y-0.5 text-xs text-accent">
          {props.preset.reasons.map((r) => (
            <li>{r}</li>
          ))}
        </ul>
      )}
      {props.preset.ready ? (
        <p class="flex items-center gap-1.5 text-xs text-success">
          <Icon icon={CircleCheck} size={13} />
          Required services are configured
        </p>
      ) : props.preset.missing.length ? (
        <p class="text-xs text-warning">Missing: {props.preset.missing.join(", ")}</p>
      ) : null}
      <p class="flex items-center gap-1.5 text-xs text-muted">
        <Icon icon={BookOpen} size={13} />
        <code class="break-all rounded bg-surface-secondary px-1 py-0.5 font-mono text-[11px]">{props.preset.docs}</code>
      </p>
      <div class="mt-auto pt-1">
        <Button
          size="sm"
          variant={props.preset.recommended ? "primary" : "secondary"}
          isPending={props.running === props.preset.id}
          isDisabled={(props.running !== null && props.running !== props.preset.id) || (!props.preset.ready && props.preset.missing.length > 0)}
          onPress={() => props.onChoose()}
        >
          {!props.preset.ready && props.preset.missing.length > 0 ? "Add the missing service first" : "Use this setup"}
        </Button>
      </div>
    </div>
  );
}
