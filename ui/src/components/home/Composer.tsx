// Claude-style composer: a rounded prompt at the bottom centre of the home screen, a few suggestions while idle.
// Answers stream into the shared chat store (lib/chat.ts) and show in the answer sheet over the house.
import { signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { ChatAttachmentInput } from "@rivetjs/ui/chat-attachment";
import { PromptInput } from "@rivetjs/ui/prompt-input";
import { ATTACH_ACCEPT, createAttachments } from "../../lib/attachments.ts";
import { ask, busy, chatStatus, messages, sheetOpen, stop } from "../../lib/chat.ts";
import { PendingAttachments } from "../ChatAttachments.tsx";

/** The composer's text, shared so other parts of the home (first-run tiles) can start a sentence for the user. */
export const draft = signal("");

/** Put `text` in the composer and focus it (cursor at the end), without sending. */
export function startDraft(text: string): void {
  draft.set(text);
  requestAnimationFrame(() => {
    const el = document.getElementById("home-composer-input") as HTMLTextAreaElement | null;
    el?.focus();
    el?.setSelectionRange(text.length, text.length);
  });
}

export function Composer(props: { suggestions: () => string[]; hideSuggestions?: boolean }) {
  const prompt = draft;
  const att = createAttachments();
  const submit = (v: string) => {
    if ((!v.trim() && !att.items().length) || att.preparing() || busy()) return;
    prompt.set("");
    void ask(v, att.take());
  };
  return (
    <div class="flex w-full flex-col items-center gap-2.5">
      {!sheetOpen() && !messages().length && !props.hideSuggestions && (
        <div class="home-suggestions flex max-w-full gap-2 overflow-x-auto px-1 pb-0.5 [scrollbar-width:none]">
          {props.suggestions().map((s) => (
            <Button size="sm" variant="secondary" class="glass-chip shrink-0 rounded-full" onPress={() => void ask(s)}>
              {s}
            </Button>
          ))}
        </div>
      )}
      <ChatAttachmentInput accept={ATTACH_ACCEPT} isDisabled={busy()} onFilesSelected={(f: File[]) => void att.add(f)}>
        <PromptInput class="home-composer w-full" value={prompt} status={() => chatStatus()} onSubmit={(v: string) => submit(v)} onStop={() => stop()}>
          <ChatAttachmentInput.Dropzone
            render={(dz) => (
              <PromptInput.Shell {...dz} onPaste={att.onPaste}>
                <PendingAttachments att={att} />
                <PromptInput.Content>
                  <PromptInput.TextArea id="home-composer-input" aria-label="Ask Alfred" placeholder="Ask Alfred anything about your home…" />
                </PromptInput.Content>
                <PromptInput.Toolbar>
                  <PromptInput.ToolbarStart>
                    <ChatAttachmentInput.Trigger aria-label="Attach photos or files" />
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
    </div>
  );
}
