// Settings → Voice: setup wizard (hardware + Wyoming discovery + presets), voice pipelines (create / edit /
// preferred), per-pipeline test (TTS, record, full run) and benchmark, closed-vocabulary grammar.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../components/Pick.tsx";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import {
  ArrowDown,
  ArrowUp,
  AudioLines,
  BookOpen,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  CircleX,
  Cpu,
  Gauge,
  Mic,
  Pencil,
  Plus,
  Radar,
  RefreshCw,
  Sparkles,
  Square,
  Star,
  Trash2,
  Volume2,
  Wand2,
  X,
} from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { isAdmin } from "../api/store.ts";
import {
  voiceApi,
  type BenchProvider,
  type BenchReport,
  type ConversationEngine,
  type GrammarInfo,
  type Pipeline,
  type PipelineInput,
  type PresetId,
  type Provider,
  type Providers,
  type Recommendation,
  type VoiceDiscovered,
  type VoicePreset,
} from "../api/voice.ts";
import { confirm } from "../components/confirm.tsx";
import { Empty, FIELD, LoadError, Loading, Panel, SectionTitle } from "../components/common.tsx";
import { bytes, dateTime } from "../lib/format.ts";
import { playTts, startVoiceRun, stopPlayback, type PipelineEvent, type VoiceRun, type VoiceRunResult } from "../lib/voice.ts";
import { Tip } from "../components/Tip.tsx";

const ENGINE_LABEL: Record<ConversationEngine, string> = {
  assistant: "AI assistant (offline fallback)",
  intents: "Offline intents only",
};

const pct = (v: number | null | undefined) => (v === null || v === undefined || Number.isNaN(v) ? "–" : `${(v * 100).toFixed(1)} %`);
const ms = (v: number | null | undefined) => (v === null || v === undefined ? "–" : `${Math.round(v)} ms`);

/** Language match: "en" matches "en-US" / "en_GB" and the other way round. */
function langMatches(a: string, b: string): boolean {
  if (!a || !b) return true;
  const x = a.toLowerCase().replace("_", "-");
  const y = b.toLowerCase().replace("_", "-");
  return x === y || x.startsWith(y + "-") || y.startsWith(x + "-") || x.split("-")[0] === y.split("-")[0];
}

function providerName(providers: Providers | null, id: string | null): string {
  if (!id) return "None";
  const all = providers ? [...providers.stt, ...providers.tts, ...providers.wake] : [];
  return all.find((p) => p.entity_id === id)?.name ?? id;
}

function toastHubError(title: string, err: unknown): void {
  toast.danger(title, { description: errorMessage(err), timeout: 9000 });
}

// ---------------------------------------------------------------------------------------------------------------

export function VoiceSection() {
  const providers = signal<Providers | null>(null);
  const pipelines = signal<Pipeline[] | null>(null);
  const preferred = signal<string | null>(null);
  const loadError = signal("");
  const editorOpen = signal(false);
  const editing = signal<Pipeline | null>(null);

  const reload = async () => {
    try {
      const [prov, pl] = await Promise.all([voiceApi.providers(), voiceApi.pipelines()]);
      providers.set(prov);
      pipelines.set(pl.pipelines);
      preferred.set(pl.preferred);
      loadError.set("");
    } catch (err) {
      loadError.set(errorMessage(err));
    }
  };

  clientEffect(() => {
    void reload();
  });

  const openEditor = (p: Pipeline | null) => {
    editing.set(p);
    editorOpen.set(true);
  };

  return (
    <div class="flex flex-col gap-6">
      {isAdmin() && <SetupWizard onChanged={reload} />}

      <Panel>
        <SectionTitle
          title="Voice pipelines"
          icon={AudioLines}
          count={pipelines()?.length}
          actions={
            isAdmin() ? (
              <Button size="sm" variant="secondary" isDisabled={!providers()} onPress={() => openEditor(null)}>
                <Icon icon={Plus} size={14} />
                New pipeline
              </Button>
            ) : undefined
          }
        />
        {() =>
          loadError() ? (
            <LoadError message={loadError()} onRetry={() => void reload()} />
          ) : pipelines() === null ? (
            <Loading />
          ) : !pipelines()!.length ? (
            <Empty
              icon={Mic}
              title="No voice pipeline yet"
              description={isAdmin() ? "Use “Set up voice” above, or create a pipeline by hand." : "Ask an administrator to set up voice."}
            />
          ) : (
            <div class="flex flex-col gap-3">
              <For each={pipelines()!} by={(p) => p.id}>
                {(p) => (
                  <PipelineCard pipeline={p()} providers={providers()} preferred={preferred() === p().id} onEdit={() => openEditor(p())} onChanged={reload} />
                )}
              </For>
            </div>
          )
        }
        {!isAdmin() && <p class="mt-3 text-xs text-muted">Only administrators can change voice pipelines.</p>}
      </Panel>

      {isAdmin() && <GrammarPanel />}

      {isAdmin() && <PipelineEditor isOpen={editorOpen} pipeline={editing()} providers={providers()} onSaved={reload} />}
    </div>
  );
}

// ---------- setup wizard ----------

interface Step {
  label: string;
  status: "running" | "ok" | "error";
  detail?: string;
}

function SetupWizard(props: { onChanged: () => Promise<void> }) {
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
    try {
      await api.createEntry("wyoming", { title: d.name, options: { host: d.host, ...(d.port ? { port: d.port } : {}) } });
      toast.success(`Added ${d.name}`);
      await Promise.all([load(), props.onChanged()]);
    } catch (err) {
      toastHubError(`Could not add ${d.name}`, err);
    } finally {
      adding.set(null);
    }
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

// ---------- pipelines ----------

function PipelineCard(props: { pipeline: Pipeline; providers: Providers | null; preferred: boolean; onEdit: () => void; onChanged: () => Promise<void> }) {
  const panel = signal<"none" | "test" | "bench">("none");
  const busy = signal(false);

  const setPreferred = async () => {
    busy.set(true);
    try {
      await voiceApi.setPreferred(props.pipeline.id);
      await props.onChanged();
    } catch (err) {
      toastHubError("Could not set the preferred pipeline", err);
    } finally {
      busy.set(false);
    }
  };

  const remove = async () => {
    const ok = await confirm({
      title: `Delete “${props.pipeline.name}”?`,
      body: "Devices and the Assistant that use it fall back to the preferred pipeline.",
      confirmLabel: "Delete",
      danger: true,
    });
    if (!ok) return;
    try {
      await voiceApi.deletePipeline(props.pipeline.id);
      await props.onChanged();
    } catch (err) {
      toastHubError("Could not delete the pipeline", err);
    }
  };

  const toggle = (p: "test" | "bench") => panel.update((v) => (v === p ? "none" : p));

  return (
    <div class="rounded-xl border border-separator">
      <div class="flex flex-wrap items-start gap-3 p-3">
        <div class="min-w-[18rem] flex-1">
          <p class="flex items-center gap-2 font-medium">
            <span class="truncate">{props.pipeline.name}</span>
            {props.preferred && (
              <Chip size="sm" variant="soft" color="accent">
                <Icon icon={Star} size={11} />
                Preferred
              </Chip>
            )}
            <Chip size="sm" variant="soft">
              {props.pipeline.language || "auto"}
            </Chip>
          </p>
          <div class="mt-1.5 grid gap-x-4 gap-y-0.5 text-xs text-muted sm:grid-cols-2">
            <span>
              <span class="text-foreground/80">Speech-to-text:</span>{" "}
              {props.pipeline.stt_engines.length ? props.pipeline.stt_engines.map((id) => providerName(props.providers, id)).join(" → ") : "Auto"}
            </span>
            <span>
              <span class="text-foreground/80">Conversation:</span> {ENGINE_LABEL[props.pipeline.conversation_engine] ?? props.pipeline.conversation_engine}
            </span>
            <span>
              <span class="text-foreground/80">Text-to-speech:</span> {providerName(props.providers, props.pipeline.tts_engine)}
              {props.pipeline.tts_voice ? ` · ${props.pipeline.tts_voice}` : ""}
              {props.pipeline.tts_speaker ? ` (${props.pipeline.tts_speaker})` : ""}
            </span>
            <span>
              <span class="text-foreground/80">Wake word:</span> {providerName(props.providers, props.pipeline.wake_word_engine)}
              {props.pipeline.wake_word_id ? ` · ${props.pipeline.wake_word_id}` : ""}
            </span>
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-1">
          <Button size="sm" variant={panel() === "test" ? "secondary" : "ghost"} onPress={() => toggle("test")}>
            <Icon icon={Volume2} size={14} />
            Test
          </Button>
          {isAdmin() && (
            <>
              <Button size="sm" variant={panel() === "bench" ? "secondary" : "ghost"} onPress={() => toggle("bench")}>
                <Icon icon={Gauge} size={14} />
                Benchmark
              </Button>
              {!props.preferred && (
                <Button size="sm" variant="ghost" isPending={busy()} onPress={() => void setPreferred()}>
                  <Icon icon={Star} size={14} />
                  Make preferred
                </Button>
              )}
              <Tip label="Edit pipeline">
                <Button size="sm" variant="ghost" isIconOnly aria-label={`Edit ${props.pipeline.name}`} onPress={() => props.onEdit()}>
                  <Icon icon={Pencil} size={14} />
                </Button>
              </Tip>
              <Tip label="Delete pipeline">
                <Button size="sm" variant="ghost" isIconOnly aria-label={`Delete ${props.pipeline.name}`} onPress={() => void remove()}>
                  <Icon icon={Trash2} size={14} class="text-danger" />
                </Button>
              </Tip>
            </>
          )}
        </div>
      </div>
      {panel() === "test" && <TestPanel pipeline={props.pipeline} />}
      {panel() === "bench" && <BenchPanel pipeline={props.pipeline} />}
    </div>
  );
}

// ---------- test panel ----------

function TestPanel(props: { pipeline: Pipeline }) {
  const text = signal("Turn on the kitchen lights");
  const speaking = signal(false);
  const mode = signal<"idle" | "record" | "full">("idle");
  const recording = signal(false);
  const level = signal(0);
  const stages = signal<string[]>([]);
  const result = signal<VoiceRunResult | null>(null);
  let run: VoiceRun | null = null;

  clientEffect(() => () => {
    run?.cancel();
    stopPlayback();
  });

  const speak = async () => {
    const t = text().trim();
    if (!t) return;
    speaking.set(true);
    try {
      const out = await voiceApi.tts({ text: t, pipeline: props.pipeline.id });
      await playTts(out);
    } catch (err) {
      toastHubError("Text-to-speech failed", err);
    } finally {
      speaking.set(false);
    }
  };

  const record = async (full: boolean) => {
    if (recording()) {
      run?.stop();
      return;
    }
    if (mode() !== "idle") return;
    mode.set(full ? "full" : "record");
    result.set(null);
    stages.set([]);
    try {
      run = await startVoiceRun({
        pipeline: props.pipeline.id,
        startStage: "stt",
        endStage: full ? "tts" : "stt",
        onLevel: (l) => level.set(l),
        onRecordingEnd: () => {
          recording.set(false);
          level.set(0);
        },
        onEvent: (ev: PipelineEvent) => stages.update((l) => [...l, ev.type]),
      });
      recording.set(true);
      const r = await run.done;
      if (r.error?.code !== "cancelled") result.set(r);
      if (full && r.tts && !r.error) playTts(r.tts).catch((err: Error) => toast.warning("Could not play the reply", { description: err.message }));
    } catch (err) {
      toast.danger("Microphone", { description: errorMessage(err), timeout: 7000 });
    } finally {
      run = null;
      recording.set(false);
      level.set(0);
      mode.set("idle");
    }
  };

  return (
    <div class="flex flex-col gap-4 border-t border-separator bg-surface-secondary/40 p-3">
      <div class="flex flex-wrap items-end gap-2">
        <div class="min-w-48 flex-1">
          <TextField variant={FIELD} label="Speak this text" value={text} />
        </div>
        <Button variant="secondary" isPending={speaking()} onPress={() => void speak()}>
          <Icon icon={Volume2} size={16} />
          Speak
        </Button>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <Button
          variant={recording() && mode() === "record" ? "danger" : "secondary"}
          isDisabled={mode() === "full" || (mode() === "record" && !recording())}
          onPress={() => void record(false)}
        >
          <Icon icon={recording() && mode() === "record" ? Square : Mic} size={16} />
          {recording() && mode() === "record" ? "Stop" : mode() === "record" ? "Recognising…" : "Record (speech-to-text)"}
        </Button>
        <Button
          variant={recording() && mode() === "full" ? "danger" : "ghost"}
          isDisabled={mode() === "record" || (mode() === "full" && !recording())}
          onPress={() => void record(true)}
        >
          <Icon icon={recording() && mode() === "full" ? Square : AudioLines} size={16} />
          {recording() && mode() === "full" ? "Stop" : mode() === "full" ? "Running…" : "Run full pipeline"}
        </Button>
        {recording() && (
          <span class="flex items-center gap-2 text-xs text-danger">
            <span class="h-1.5 w-24 overflow-hidden rounded-full bg-danger/15">
              <span class="block h-full rounded-full bg-danger" style={{ width: `${Math.min(100, Math.round(level() * 800))}%` }} />
            </span>
            Listening…
          </span>
        )}
      </div>
      {stages().length > 0 && <p class="break-words font-mono text-[11px] text-muted">{stages().join(" → ")}</p>}
      {result() && (
        <div class="flex flex-col gap-1 text-sm">
          {result()!.error && <p class="text-danger">{result()!.error!.message}</p>}
          {result()!.stt && (
            <p>
              <span class="text-muted">Heard:</span> <span class="font-medium">“{result()!.stt!.text || "(nothing)"}”</span>{" "}
              <span class="text-xs text-muted">
                · {result()!.stt!.engine || "?"}
                {result()!.stt!.confidence !== null ? ` · confidence ${pct(result()!.stt!.confidence)}` : ""}
              </span>
            </p>
          )}
          {result()!.reply !== undefined && (
            <p>
              <span class="text-muted">Answer:</span> {result()!.reply || "(empty)"}
              {result()!.processedLocally ? <span class="text-xs text-muted"> · offline</span> : null}
            </p>
          )}
        </div>
      )}
    </div>
  );
}

// ---------- benchmark ----------

function BenchPanel(props: { pipeline: Pipeline }) {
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

function BenchReportView(props: { report: BenchReport }) {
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

// ---------- pipeline editor ----------

const NONE = "";

function PipelineEditor(props: {
  isOpen: ReturnType<typeof signal<boolean>>;
  pipeline: Pipeline | null;
  providers: Providers | null;
  onSaved: () => Promise<void>;
}) {
  const name = signal("");
  const language = signal("en");
  const stt = signal<string[]>([]);
  const sttToAdd = signal(NONE);
  const minConfidence = signal("0");
  const conversation = signal<string>("assistant");
  const ttsEngine = signal(NONE);
  const ttsVoice = signal(NONE);
  const ttsSpeaker = signal(NONE);
  const wakeEngine = signal(NONE);
  const wakeWord = signal(NONE);
  const saving = signal(false);

  // Fill the form each time the dialog opens.
  clientEffect(() => {
    if (!props.isOpen()) return;
    const p = untrack(() => props.pipeline);
    name.set(p?.name ?? "Voice assistant");
    language.set(p?.language ?? (navigator.language || "en").split("-")[0]);
    stt.set(p?.stt_engines ?? []);
    sttToAdd.set(NONE);
    minConfidence.set(String(p?.stt_min_confidence ?? 0));
    conversation.set(p?.conversation_engine ?? "assistant");
    ttsEngine.set(p?.tts_engine ?? NONE);
    ttsVoice.set(p?.tts_voice ?? NONE);
    ttsSpeaker.set(p?.tts_speaker ?? NONE);
    wakeEngine.set(p?.wake_word_engine ?? NONE);
    wakeWord.set(p?.wake_word_id ?? NONE);
  });

  const sttProviders = computed(() => props.providers?.stt ?? []);
  const ttsProvider = computed<Provider | undefined>(() => props.providers?.tts.find((p) => p.entity_id === ttsEngine()));
  const wakeProvider = computed<Provider | undefined>(() => props.providers?.wake.find((p) => p.entity_id === wakeEngine()));
  const voices = computed(() => (ttsProvider()?.voices ?? []).filter((v) => !v.languages.length || v.languages.some((l) => langMatches(l, language()))));
  const speakers = computed(() => ttsProvider()?.voices.find((v) => v.name === ttsVoice())?.speakers ?? []);
  const wakeModels = computed(() => wakeProvider()?.models ?? []);
  const languages = computed(() => {
    const set = new Set<string>();
    for (const p of [...(props.providers?.stt ?? []), ...(props.providers?.tts ?? [])]) for (const l of p.languages) set.add(l);
    return [...set].sort();
  });

  const addStt = () => {
    const id = sttToAdd();
    if (id && !stt().includes(id)) stt.set([...stt(), id]);
    sttToAdd.set(NONE);
  };
  const move = (i: number, d: -1 | 1) => {
    const l = [...stt()];
    const j = i + d;
    if (j < 0 || j >= l.length) return;
    [l[i], l[j]] = [l[j], l[i]];
    stt.set(l);
  };

  const save = async () => {
    if (!name().trim()) {
      toast.warning("Give the pipeline a name");
      return;
    }
    const conf = Number(minConfidence());
    const body: PipelineInput = {
      name: name().trim(),
      language: language().trim(),
      stt_engines: stt(),
      stt_min_confidence: Number.isFinite(conf) ? Math.max(0, Math.min(1, conf)) : 0,
      conversation_engine: conversation() as ConversationEngine,
      tts_engine: ttsEngine() || null,
      tts_voice: (ttsEngine() && ttsVoice()) || null,
      tts_speaker: (ttsEngine() && ttsVoice() && ttsSpeaker()) || null,
      wake_word_engine: wakeEngine() || null,
      wake_word_id: (wakeEngine() && wakeWord()) || null,
    };
    saving.set(true);
    try {
      const p = props.pipeline;
      if (p) await voiceApi.savePipeline({ ...body, id: p.id });
      else await voiceApi.createPipeline(body);
      await props.onSaved();
      props.isOpen.set(false);
      toast.success(p ? "Pipeline saved" : "Pipeline created");
    } catch (err) {
      toastHubError("Could not save the pipeline", err);
    } finally {
      saving.set(false);
    }
  };

  return (
    <Modal.Content isOpen={props.isOpen} size="lg" scroll="inside">
      <Modal.Header>
        <Modal.Heading>{props.pipeline ? `Edit “${props.pipeline.name}”` : "New voice pipeline"}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <div class="flex flex-col gap-5">
          <div class="grid gap-4 sm:grid-cols-2">
            <TextField variant={FIELD} label="Name" value={name} isRequired />
            <TextField
              variant={FIELD}
              label="Language"
              value={language}
              placeholder="en"
              description={
                languages().length ? `Providers offer: ${languages().slice(0, 12).join(", ")}${languages().length > 12 ? "…" : ""}` : "e.g. en, de, en-US"
              }
            />
          </div>

          <div>
            <p class="mb-1 text-sm font-medium">Speech-to-text engines</p>
            <p class="mb-2 text-xs text-muted">
              Tried in order: a later engine is used when an earlier one is unavailable or below the confidence threshold. Empty = automatic.
            </p>
            {stt().length ? (
              <ol class="mb-2 flex flex-col gap-1.5">
                {stt().map((id, i) => (
                  <li class="flex items-center gap-2 rounded-lg border border-separator px-2 py-1.5 text-sm">
                    <span class="w-5 text-center text-xs text-muted tabular-nums">{i + 1}</span>
                    <span class="min-w-0 flex-1 truncate">
                      {providerName(props.providers, id)}
                      {sttProviders().find((p) => p.entity_id === id)?.closed_vocabulary && <span class="ml-1.5 text-xs text-muted">(closed vocabulary)</span>}
                      {sttProviders().find((p) => p.entity_id === id)?.available === false && <span class="ml-1.5 text-xs text-warning">(unavailable)</span>}
                    </span>
                    <Tip label="Move up">
                      <Button size="sm" variant="ghost" isIconOnly aria-label="Move up" isDisabled={i === 0} onPress={() => move(i, -1)}>
                        <Icon icon={ArrowUp} size={14} />
                      </Button>
                    </Tip>
                    <Tip label="Move down">
                      <Button size="sm" variant="ghost" isIconOnly aria-label="Move down" isDisabled={i === stt().length - 1} onPress={() => move(i, 1)}>
                        <Icon icon={ArrowDown} size={14} />
                      </Button>
                    </Tip>
                    <Tip label="Remove">
                      <Button size="sm" variant="ghost" isIconOnly aria-label="Remove" onPress={() => stt.set(stt().filter((x) => x !== id))}>
                        <Icon icon={X} size={14} />
                      </Button>
                    </Tip>
                  </li>
                ))}
              </ol>
            ) : (
              <p class="mb-2 rounded-lg border border-dashed border-separator px-3 py-2 text-xs text-muted">
                Automatic (first available engine for the language)
              </p>
            )}
            <div class="flex items-end gap-2">
              <div class="min-w-0 flex-1">
                <Pick
                  variant={FIELD}
                  fullWidth
                  aria-label="Add a speech-to-text engine"
                  items={[
                    { value: NONE, label: sttProviders().length ? "Add an engine…" : "No speech-to-text providers configured" },
                    ...sttProviders()
                      .filter((p) => !stt().includes(p.entity_id))
                      .map((p) => ({
                        value: p.entity_id,
                        label: `${p.name}${p.closed_vocabulary ? " (closed vocabulary)" : ""}${p.available ? "" : " (unavailable)"}`,
                      })),
                  ]}
                  value={sttToAdd}
                />
              </div>
              <Button variant="secondary" isDisabled={!sttToAdd()} onPress={addStt}>
                <Icon icon={Plus} size={14} />
                Add
              </Button>
            </div>
            <div class="mt-3 max-w-xs">
              <TextField
                variant={FIELD}
                label="Minimum confidence"
                value={minConfidence}
                inputMode="decimal"
                description="0–1; below it the next engine is tried. 0 = off."
              />
            </div>
          </div>

          <Pick
            variant={FIELD}
            fullWidth
            label="Conversation"
            items={[
              { value: "assistant", label: ENGINE_LABEL.assistant },
              { value: "intents", label: ENGINE_LABEL.intents },
            ]}
            value={conversation}
          />

          <div class="grid gap-4 sm:grid-cols-2">
            <Pick
              variant={FIELD}
              fullWidth
              label="Text-to-speech"
              items={[{ value: NONE, label: "None (no spoken reply)" }, ...(props.providers?.tts ?? []).map((p) => ({ value: p.entity_id, label: p.name }))]}
              value={ttsEngine}
              onChange={() => {
                ttsVoice.set(NONE);
                ttsSpeaker.set(NONE);
              }}
            />
            {ttsEngine() && (
              <Pick
                variant={FIELD}
                fullWidth
                label="Voice"
                items={[{ value: NONE, label: "Default for the language" }, ...voices().map((v) => ({ value: v.name, label: v.name }))]}
                value={ttsVoice}
                onChange={() => ttsSpeaker.set(NONE)}
              />
            )}
            {ttsEngine() && speakers().length > 0 && (
              <Pick
                variant={FIELD}
                fullWidth
                label="Speaker"
                items={[{ value: NONE, label: "Default" }, ...speakers().map((s) => ({ value: s, label: s }))]}
                value={ttsSpeaker}
              />
            )}
          </div>

          <div class="grid gap-4 sm:grid-cols-2">
            <Pick
              variant={FIELD}
              fullWidth
              label="Wake word engine"
              items={[{ value: NONE, label: "None" }, ...(props.providers?.wake ?? []).map((p) => ({ value: p.entity_id, label: p.name }))]}
              value={wakeEngine}
              onChange={() => wakeWord.set(NONE)}
            />
            {wakeEngine() && (
              <Pick
                variant={FIELD}
                fullWidth
                label="Wake word"
                items={[
                  { value: NONE, label: "Default" },
                  ...wakeModels().map((m) => ({ value: m.name, label: m.phrase ? `${m.phrase} (${m.name})` : m.name })),
                ]}
                value={wakeWord}
              />
            )}
          </div>
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" isPending={saving()} onPress={() => void save()}>
          Save
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

// ---------- grammar ----------

function GrammarPanel() {
  const info = signal<GrammarInfo | null>(null);
  const error = signal("");
  const busy = signal(false);

  const load = async () => {
    try {
      info.set(await voiceApi.grammar());
      error.set("");
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

  const regenerate = async () => {
    busy.set(true);
    try {
      info.set(await voiceApi.regenerateGrammar());
      error.set("");
      toast.success("Grammar regenerated");
    } catch (err) {
      toastHubError("Could not regenerate the grammar", err);
    } finally {
      busy.set(false);
    }
  };

  return (
    <Panel>
      <SectionTitle
        title="Closed-vocabulary grammar"
        icon={BookOpen}
        actions={
          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => void regenerate()}>
            <Icon icon={RefreshCw} size={14} />
            Regenerate
          </Button>
        }
      />
      <p class="mb-3 text-xs text-muted">
        Sentences built from your entities, areas and intents for sentence-restricted speech-to-text (wyoming-vosk). Regenerate after renaming devices or areas.
      </p>
      {() =>
        error() ? (
          <Alert status="warning">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        ) : !info() ? (
          <Loading />
        ) : (
          <div class="flex flex-col gap-3">
            <div class="flex flex-wrap gap-x-5 gap-y-1 text-sm">
              <span>
                <span class="text-muted">Language:</span> {info()!.language}
              </span>
              <span>
                <span class="text-muted">Sentences:</span> <span class="tabular-nums">{info()!.sentences}</span>
              </span>
              <span>
                <span class="text-muted">Updated:</span> {info()!.updated_at ? dateTime(info()!.updated_at) : "never"}
              </span>
              <span class="min-w-0">
                <span class="text-muted">File:</span> <code class="break-all font-mono text-xs">{info()!.path}</code>
              </span>
            </div>
            {info()!.preview && (
              <pre class="max-h-64 overflow-auto rounded-xl bg-surface-secondary p-3 font-mono text-xs leading-relaxed">{info()!.preview}</pre>
            )}
          </div>
        )
      }
    </Panel>
  );
}
