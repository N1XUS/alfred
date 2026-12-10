// i18n: strict
// Answer sheet: the active conversation (lib/chat.ts) as a glass panel over the house (its own chunk: markdown + chat
// styles load on the first question, not with the home screen). Same thread as the Chats page (ChatThread).
import { Icon } from "@rivetjs/kit/icon";
import { untrack } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Maximize2, SquarePen, X } from "lucide";
import { activeId, chatTitle, messages, newChat, sheetOpen } from "../../lib/chat.ts";
import { navigate } from "../../router.ts";
import { ChatThread } from "../ChatThread.tsx";
import { Tip } from "../Tip.tsx";
import { t } from "../../lib/i18n.ts";

export function AnswerSheet() {
  const scroller = ref<HTMLDivElement>();
  // Keep the newest text in view while it streams (one rAF per change, no timers).
  clientEffect(() => {
    messages();
    const el = untrack(scroller);
    if (el) requestAnimationFrame(() => el.scrollTo({ top: el.scrollHeight }));
  });
  return (
    <section class="home-sheet glass flex max-h-full min-h-0 flex-col overflow-hidden rounded-3xl" aria-label={t("home.answer.label")} aria-live="polite">
      <header class="flex items-center gap-1 py-2 ps-4 pe-2">
        <span class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">{chatTitle()}</span>
        {activeId() && (
          <Tip label={t("home.answer.open_chats")}>
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              aria-label={t("home.answer.open_chats")}
              onPress={() => navigate(`/assistant/${encodeURIComponent(activeId()!)}`)}
            >
              <Icon icon={Maximize2} size={15} />
            </Button>
          </Tip>
        )}
        <Tip label={t("home.answer.new_chat")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("home.answer.new_chat")} onPress={() => newChat()}>
            <Icon icon={SquarePen} size={15} />
          </Button>
        </Tip>
        <Tip label={t("common.action.close")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("home.answer.close")} onPress={() => sheetOpen.set(false)}>
            <Icon icon={X} size={16} />
          </Button>
        </Tip>
      </header>
      <div ref={scroller} class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-4">
        <ChatThread />
      </div>
    </section>
  );
}
