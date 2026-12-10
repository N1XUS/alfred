// i18n: strict
// Claude-style composer: a rounded prompt at the bottom centre of the home screen, a few suggestions while idle.
// The prompt is the shared ChatComposer: answers stream into the one chat store (lib/chat.ts) and show in the answer
// sheet over the house.
import { Button } from "@rivetjs/ui/button";
import { ask, draft, messages, sheetOpen } from "../../lib/chat.ts";
import { ChatComposer } from "../ChatComposer.tsx";
import { t } from "../../lib/i18n.ts";

export { draft };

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
      <ChatComposer inputId="home-composer-input" class="home-composer w-full" placeholder={t("home.composer.placeholder")} />
    </div>
  );
}
