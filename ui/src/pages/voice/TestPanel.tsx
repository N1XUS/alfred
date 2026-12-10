// i18n: strict
// Settings → Voice: per-pipeline test (TTS, record, full run).
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { AudioLines, Mic, Square, Volume2 } from "lucide";
import { attempt } from "../../api/store.ts";
import { voiceApi, type Pipeline } from "../../api/voice.ts";
import { FIELD } from "../../components/common.tsx";
import { t } from "../../lib/i18n.ts";
import { playTts, startVoiceRun, stopPlayback, type PipelineEvent, type VoiceRun, type VoiceRunResult } from "../../lib/voice.ts";
import { pct, quoted } from "./shared.ts";

export function TestPanel(props: { pipeline: Pipeline }) {
  const text = signal(t("voice.test.default_text"));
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
    const phrase = text().trim();
    if (!phrase) return;
    await attempt(
      async () => {
        const out = await voiceApi.tts({ text: phrase, pipeline: props.pipeline.id });
        await playTts(out);
      },
      t("voice.test.tts_failed"),
      undefined,
      speaking,
    );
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
    await attempt(async () => {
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
      if (full && r.tts && !r.error) playTts(r.tts).catch((err: Error) => toast.warning(t("voice.test.play_failed"), { description: err.message }));
    }, t("voice.test.microphone"));
    run = null;
    recording.set(false);
    level.set(0);
    mode.set("idle");
  };

  return (
    <div class="flex flex-col gap-4 border-t border-separator bg-surface-secondary/40 p-3">
      <div class="flex flex-wrap items-end gap-2">
        <div class="min-w-48 flex-1">
          <TextField variant={FIELD} label={t("voice.test.speak_label")} value={text} />
        </div>
        <Button variant="secondary" isPending={speaking()} onPress={() => void speak()}>
          <Icon icon={Volume2} size={16} />
          {t("voice.test.speak")}
        </Button>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <Button
          variant={recording() && mode() === "record" ? "danger" : "secondary"}
          isDisabled={mode() === "full" || (mode() === "record" && !recording())}
          onPress={() => void record(false)}
        >
          <Icon icon={recording() && mode() === "record" ? Square : Mic} size={16} />
          {recording() && mode() === "record" ? t("voice.test.stop") : mode() === "record" ? t("voice.test.recognising") : t("voice.test.record")}
        </Button>
        <Button
          variant={recording() && mode() === "full" ? "danger" : "ghost"}
          isDisabled={mode() === "record" || (mode() === "full" && !recording())}
          onPress={() => void record(true)}
        >
          <Icon icon={recording() && mode() === "full" ? Square : AudioLines} size={16} />
          {recording() && mode() === "full" ? t("voice.test.stop") : mode() === "full" ? t("voice.test.running") : t("voice.test.run_full")}
        </Button>
        {recording() && (
          <span class="flex items-center gap-2 text-xs text-danger">
            <span class="h-1.5 w-24 overflow-hidden rounded-full bg-danger/15">
              <span class="block h-full rounded-full bg-danger" style={{ width: `${Math.min(100, Math.round(level() * 800))}%` }} />
            </span>
            {t("voice.test.listening")}
          </span>
        )}
      </div>
      {stages().length > 0 && (
        <p dir="ltr" class="break-words font-mono text-[11px] text-muted">
          {stages().join(" → ")}
        </p>
      )}
      {result() && (
        <div class="flex flex-col gap-1 text-sm">
          {result()!.error && <p class="text-danger">{result()!.error!.message}</p>}
          {result()!.stt && (
            <p>
              <span class="text-muted">{t("voice.test.heard")}</span> <span class="font-medium">{quoted(result()!.stt!.text || t("voice.test.nothing"))}</span>{" "}
              <span class="text-xs text-muted">
                · {result()!.stt!.engine || "?"}
                {result()!.stt!.confidence !== null ? ` · ${t("voice.test.confidence", { value: pct(result()!.stt!.confidence) })}` : ""}
              </span>
            </p>
          )}
          {result()!.reply !== undefined && (
            <p>
              <span class="text-muted">{t("voice.test.answer")}</span> {result()!.reply || t("voice.test.empty")}
              {result()!.processedLocally ? <span class="text-xs text-muted"> · {t("voice.test.offline")}</span> : null}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
