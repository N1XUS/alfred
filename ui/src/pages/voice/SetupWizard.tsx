// i18n: strict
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
import { hubText, t } from "../../lib/i18n.ts";
import { playTts } from "../../lib/voice.ts";
import type { HubText } from "../../api/types.ts";
import { BenchReportView } from "./Bench.tsx";
import { quoted } from "./shared.ts";

/** Clips the wizard's quick benchmark generates. */
const WIZARD_CLIPS = 5;

interface Step {
  /** Stable id (`For` key). */
  id: string;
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
    await attempt(
      async () => {
        await api.createEntry("wyoming", { title: d.name, options: { host: d.host, ...(d.port ? { port: d.port } : {}) } });
        toast.success(t("voice.wizard.added", { name: d.name }));
        await Promise.all([load(), props.onChanged()]);
      },
      t("voice.wizard.add_failed", { name: d.name }),
    );
    adding.set(null);
  };

  const pushStep = (s: Step) => steps.update((l) => [...l, s]);
  const settleStep = (status: Step["status"], detail?: string) =>
    steps.update((l) => (l.length ? [...l.slice(0, -1), { ...l[l.length - 1], status, detail: detail ?? l[l.length - 1].detail }] : l));

  const choose = async (preset: VoicePreset) => {
    running.set(preset.id);
    report.set(null);
    steps.set([]);
    pushStep({ id: "create", label: t("voice.wizard.step_create", { title: hubText(preset, "title") }), status: "running" });
    let pipeline: Pipeline;
    try {
      pipeline = await voiceApi.setup({ preset: preset.id });
      settleStep("ok", t("voice.wizard.step_create_ok", { name: pipeline.name }));
      await props.onChanged();
    } catch (err) {
      settleStep("error", errorMessage(err));
      running.set(null);
      return;
    }
    pushStep({ id: "speak", label: t("voice.wizard.step_speak"), status: "running" });
    try {
      const phrase = t("voice.wizard.test_phrase");
      const tts = await voiceApi.tts({ text: phrase, pipeline: pipeline.id });
      settleStep("ok", quoted(phrase));
      playTts(tts).catch((err: Error) => toast.warning(t("voice.wizard.play_failed"), { description: err.message }));
    } catch (err) {
      settleStep("error", errorMessage(err));
    }
    pushStep({ id: "bench", label: t("voice.wizard.step_bench", { n: WIZARD_CLIPS }), status: "running" });
    try {
      const r = await voiceApi.bench({ pipeline: pipeline.id, generate: WIZARD_CLIPS });
      report.set(r);
      settleStep("ok", t("voice.wizard.step_bench_ok", { clips: r.clips, engines: r.providers.length }));
    } catch (err) {
      settleStep("error", errorMessage(err));
    }
    running.set(null);
    void load();
  };

  return (
    <Panel>
      <SectionTitle
        title={t("voice.wizard.title")}
        icon={Wand2}
        actions={
          <Button size="sm" variant="ghost" onPress={() => void load()}>
            <Icon icon={RefreshCw} size={14} />
            {t("voice.wizard.refresh")}
          </Button>
        }
      />
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={() => void load()} />
        ) : !rec() ? (
          <Loading label={t("voice.wizard.checking")} />
        ) : (
          <div class="flex flex-col gap-5">
            <div class="flex flex-wrap items-center gap-x-5 gap-y-2 rounded-xl bg-surface-secondary px-4 py-3 text-sm">
              <span class="flex items-center gap-2 font-medium">
                <Icon icon={Cpu} size={16} class="text-muted" />
                {rec()!.hardware.cpu_model || t("voice.wizard.unknown_cpu")}
              </span>
              <span class="text-muted">
                {rec()!.hardware.arch} · {rec()!.hardware.os}
              </span>
              <span class="text-muted">{t("voice.wizard.cores", { n: rec()!.hardware.cores })}</span>
              <span class="text-muted">{t("voice.wizard.ram", { size: bytes(rec()!.hardware.ram_mb * 1024 * 1024) })}</span>
            </div>

            <div>
              <p class="mb-2 flex items-center gap-2 text-sm font-medium">
                <Icon icon={Radar} size={15} class="text-muted" />
                {t("voice.wizard.services")}
              </p>
              {rec()!.discovered.length ? (
                <div class="grid gap-2 md:grid-cols-2">
                  <For each={rec()!.discovered} by={(d) => d.id}>
                    {(d) => (
                      <div class="flex items-center gap-3 rounded-xl border border-dashed border-accent/40 px-3 py-2">
                        <div class="min-w-0 flex-1">
                          <p class="truncate text-sm font-medium">{d().name}</p>
                          <p class="truncate text-xs text-muted">
                            <bdi>
                              {d().host}
                              {d().port ? `:${d().port}` : ""}
                            </bdi>
                            {d().properties.program ? ` · ${d().properties.program}` : ""}
                          </p>
                        </div>
                        <Button size="sm" variant="primary" isPending={adding() === d().id} onPress={() => void add(d())}>
                          <Icon icon={Plus} size={14} />
                          {t("common.action.add")}
                        </Button>
                      </div>
                    )}
                  </For>
                </div>
              ) : (
                <p class="text-xs text-muted">
                  {t("voice.wizard.none_found")}{" "}
                  {rec()!.configured.stt.length + rec()!.configured.tts.length
                    ? t("voice.wizard.configured", { list: [...rec()!.configured.stt, ...rec()!.configured.tts, ...rec()!.configured.wake].join(", ") })
                    : t("voice.wizard.start_service")}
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
                <For each={steps()} by={(s) => s.id}>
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

/** A list the hub sends with message keys (`*_items`), else its English texts. */
function texts(items: HubText[] | undefined, english: string[]): string[] {
  return items ? items.map((x) => hubText(x, "text")) : english;
}

function PresetCard(props: { preset: VoicePreset; running: PresetId | null; onChoose: () => void }) {
  return (
    <div class={["flex flex-col gap-3 rounded-2xl border p-4", props.preset.recommended ? "border-accent/60 bg-accent-soft/30" : "border-separator"]}>
      <div class="flex items-start justify-between gap-2">
        <p class="font-semibold">{hubText(props.preset, "title")}</p>
        {props.preset.recommended && (
          <Chip size="sm" variant="soft" color="accent">
            <Icon icon={Sparkles} size={12} />
            {t("voice.wizard.recommended")}
          </Chip>
        )}
      </div>
      <p class="text-sm text-muted">{hubText(props.preset, "summary")}</p>
      {props.preset.requirements.length > 0 && (
        <ul class="list-disc space-y-0.5 ps-5 text-xs">
          {texts(props.preset.requirement_items, props.preset.requirements).map((r) => (
            <li>{r}</li>
          ))}
        </ul>
      )}
      {props.preset.recommended && props.preset.reasons.length > 0 && (
        <ul class="space-y-0.5 text-xs text-accent">
          {texts(props.preset.reason_items, props.preset.reasons).map((r) => (
            <li>{r}</li>
          ))}
        </ul>
      )}
      {props.preset.ready ? (
        <p class="flex items-center gap-1.5 text-xs text-success">
          <Icon icon={CircleCheck} size={13} />
          {t("voice.wizard.ready")}
        </p>
      ) : props.preset.missing.length ? (
        <p class="text-xs text-warning">{t("voice.wizard.missing", { list: texts(props.preset.missing_items, props.preset.missing).join(", ") })}</p>
      ) : null}
      <p class="flex items-center gap-1.5 text-xs text-muted">
        <Icon icon={BookOpen} size={13} />
        <code dir="ltr" class="break-all rounded bg-surface-secondary px-1 py-0.5 font-mono text-[11px]">
          {props.preset.docs}
        </code>
      </p>
      <div class="mt-auto pt-1">
        <Button
          size="sm"
          variant={props.preset.recommended ? "primary" : "secondary"}
          isPending={props.running === props.preset.id}
          isDisabled={(props.running !== null && props.running !== props.preset.id) || (!props.preset.ready && props.preset.missing.length > 0)}
          onPress={() => props.onChoose()}
        >
          {!props.preset.ready && props.preset.missing.length > 0 ? t("voice.wizard.add_missing") : t("voice.wizard.use")}
        </Button>
      </div>
    </div>
  );
}
