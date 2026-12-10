// The one chat composer (home screen + Chats page): prompt, attachments, optional hub voice and browser dictation.
// Text lives in the shared `draft` (lib/chat.ts), so a half-typed question follows the user between surfaces; sending
// goes through `ask` into the shared conversation.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { ChatAttachmentInput } from "@rivetjs/ui/chat-attachment";
import { PromptInput } from "@rivetjs/ui/prompt-input";
import { toast } from "@rivetjs/ui/toast";
import { Mic, MicOff } from "lucide";
import { ATTACH_ACCEPT, createAttachments } from "../lib/attachments.ts";
import { activeId, ask, busy, chatStatus, draft, stop, voiceReply, voiceTranscript } from "../lib/chat.ts";
import { PendingAttachments } from "./ChatAttachments.tsx";
import { VoiceButton } from "./VoiceButton.tsx";

type SpeechRec = {
  start(): void;
  stop(): void;
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((e: any) => void) | null;
  onend: (() => void) | null;
  onerror: ((e: any) => void) | null;
};

export function ChatComposer(props: {
  /** id of the text area (focus target for "New chat" / startDraft). */
  inputId: string;
  placeholder: string;
  class?: string;
  /** Hub voice + browser dictation buttons (Chats page). */
  voice?: boolean;
}) {
  const att = createAttachments();
  const listening = signal(false);
  /** Hub voice (mic → hub pipeline) is recording. */
  const voiceRecording = signal(false);
  const speechSupported = signal(false);
  let recognition: SpeechRec | null = null;
  const inputId = untrack(() => props.inputId);
  const placeholder = untrack(() => props.placeholder);

  clientEffect(() => {
    if (!props.voice) return;
    speechSupported.set(!!((window as any).SpeechRecognition || (window as any).webkitSpeechRecognition));
    return () => recognition?.stop();
  });

  // PromptInput.TextArea reads `placeholder` once: keep it in step with dictation / hub voice recording.
  clientEffect(() => {
    const ph = listening() || voiceRecording() ? "Listening…" : placeholder;
    document.getElementById(inputId)?.setAttribute("placeholder", ph);
  });

  const submit = (v: string) => {
    if ((!v.trim() && !att.items().length) || att.preparing() || busy()) return;
    draft.set("");
    void ask(v, att.take());
  };

  const toggleMic = () => {
    if (listening()) {
      recognition?.stop();
      return;
    }
    const Ctor = (window as any).SpeechRecognition || (window as any).webkitSpeechRecognition;
    if (!Ctor) return;
    const rec: SpeechRec = new Ctor();
    rec.lang = navigator.language || "en-US";
    rec.interimResults = true;
    rec.continuous = false;
    const base = draft() ? draft() + " " : "";
    rec.onresult = (e: any) => {
      let t = "";
      for (let i = 0; i < e.results.length; i++) t += e.results[i][0].transcript;
      draft.set(base + t);
      if (e.results[e.results.length - 1].isFinal) rec.stop();
    };
    rec.onerror = (e: any) => {
      if (e?.error && e.error !== "aborted" && e.error !== "no-speech") toast.warning("Dictation stopped", { description: String(e.error) });
    };
    rec.onend = () => listening.set(false);
    recognition = rec;
    listening.set(true);
    rec.start();
  };

  return (
    <ChatAttachmentInput accept={ATTACH_ACCEPT} isDisabled={busy()} onFilesSelected={(f: File[]) => void att.add(f)}>
      <PromptInput class={props.class} value={draft} status={() => chatStatus()} onSubmit={(v: string) => submit(v)} onStop={() => stop()}>
        <ChatAttachmentInput.Dropzone
          render={(dz) => (
            <PromptInput.Shell {...dz} onPaste={att.onPaste}>
              <PendingAttachments att={att} />
              <PromptInput.Content>
                <PromptInput.TextArea id={inputId} aria-label="Ask Alfred" placeholder={placeholder} />
              </PromptInput.Content>
              <PromptInput.Toolbar>
                <PromptInput.ToolbarStart>
                  <ChatAttachmentInput.Trigger aria-label="Attach photos or files" />
                  {props.voice && (
                    <VoiceButton
                      recording={voiceRecording}
                      conversationId={() => activeId()}
                      isDisabled={busy()}
                      onTranscript={voiceTranscript}
                      onReply={voiceReply}
                    />
                  )}
                  {props.voice && speechSupported() && (
                    <PromptInput.Action aria-label={listening() ? "Stop dictation" : "Dictate"} tooltip={listening() ? "Stop dictation" : "Dictate"} onPress={toggleMic}>
                      <Icon icon={listening() ? MicOff : Mic} size={16} class={listening() ? "text-danger" : ""} />
                    </PromptInput.Action>
                  )}
                </PromptInput.ToolbarStart>
                <PromptInput.ToolbarEnd>
                  <PromptInput.Send />
                </PromptInput.ToolbarEnd>
              </PromptInput.Toolbar>
            </PromptInput.Shell>
          )}
        />
      </PromptInput>
    </ChatAttachmentInput>
  );
}
