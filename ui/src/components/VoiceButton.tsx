// i18n: strict
// Hub-voice mic button for the Assistant composer: records through lib/voice.ts, streams to the hub's pipeline
// (stt → intent → tts), reports transcript / reply to the page and plays the spoken answer.
import { Icon } from "@rivetjs/kit/icon";
import { signal, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { PromptInput } from "@rivetjs/ui/prompt-input";
import { toast } from "@rivetjs/ui/toast";
import { AudioLines, Square } from "lucide";
import { micSupport, playTts, startVoiceRun, type VoiceRun } from "../lib/voice.ts";
import { t } from "../lib/i18n.ts";

export interface VoiceReply {
  text: string;
  conversationId?: string;
  local?: boolean;
  sentTo?: string;
  error?: string;
}

export function VoiceButton(props: {
  /** Two-way: true while the microphone is open. */
  recording: Signal<boolean>;
  conversationId: () => string | null;
  pipeline?: string | null;
  isDisabled?: boolean;
  /** The hub recognised speech (the user message). */
  onTranscript: (text: string) => void;
  /** The run finished: the assistant's answer (or an error after a transcript). */
  onReply: (reply: VoiceReply) => void;
}) {
  const supported = signal(true);
  const reason = signal("");
  const busy = signal(false);
  const level = signal(0);
  let run: VoiceRun | null = null;
  /** Unmounted: a run that was still waiting for the microphone must stop as soon as it starts. */
  let disposed = false;

  clientEffect(() => {
    const s = micSupport();
    supported.set(s.ok);
    reason.set(s.reason ?? "");
    return () => {
      disposed = true;
      run?.cancel();
    };
  });

  const start = async () => {
    if (props.recording()) {
      run?.stop();
      return;
    }
    if (busy()) return;
    busy.set(true);
    let transcript = false;
    try {
      run = await startVoiceRun({
        pipeline: props.pipeline ?? null,
        conversationId: props.conversationId(),
        onLevel: (l) => level.set(l),
        onRecordingEnd: () => {
          props.recording.set(false);
          level.set(0);
        },
        onEvent: (ev) => {
          if (ev.type === "stt-end") {
            const text = String(ev.data?.stt_output?.text ?? "").trim();
            if (text) {
              transcript = true;
              props.onTranscript(text);
            }
          }
        },
      });
      if (disposed) {
        run.cancel();
        return;
      }
      props.recording.set(true);
      const r = await run.done;
      run = null;
      if (r.error && r.error.code !== "cancelled") {
        if (transcript) props.onReply({ text: r.reply ?? "", error: r.error.message, conversationId: r.conversationId });
        toast.danger(t("chat.voice.assistant"), { description: r.error.message, timeout: 7000 });
      } else if (transcript) {
        props.onReply({ text: r.reply ?? "", conversationId: r.conversationId, local: r.processedLocally, sentTo: r.sentTo });
        if (r.tts) playTts(r.tts).catch((err: Error) => toast.warning(t("chat.voice.play_spoken_failed"), { description: err.message }));
      } else if (!r.error) {
        toast.warning(t("chat.voice.no_speech"), { description: t("chat.voice.no_speech_hint") });
      }
    } catch (err) {
      if (!disposed) toast.danger(t("chat.voice.microphone"), { description: (err as Error).message, timeout: 7000 });
    } finally {
      props.recording.set(false);
      level.set(0);
      busy.set(false);
      run = null;
    }
  };

  const label = () =>
    !supported() ? t("chat.voice.unavailable") : props.recording() ? t("chat.voice.stop_recording") : busy() ? t("chat.voice.processing") : t("chat.voice.talk");

  return (
    <span title={supported() ? undefined : reason()} class="inline-flex">
      <PromptInput.Action
        aria-label={label()}
        tooltip={supported() ? label() : reason()}
        isDisabled={!supported() || (busy() && !props.recording()) || (!!props.isDisabled && !props.recording())}
        onPress={() => void start()}
      >
        {props.recording() ? (
          <span class="relative flex size-4 items-center justify-center">
            <span class="absolute inset-0 animate-ping rounded-full bg-danger/40" />
            <span class="absolute -inset-1 rounded-full bg-danger/20" style={{ opacity: Math.min(1, 0.2 + level() * 8) }} />
            <Icon icon={Square} size={12} class="relative fill-current text-danger" />
          </span>
        ) : (
          <Icon icon={AudioLines} size={16} class={busy() ? "animate-pulse text-accent" : ""} />
        )}
      </PromptInput.Action>
    </span>
  );
}
