// Chats (`#/assistant`, `#/assistant/<id>`): the full-page view of the one assistant conversation (lib/chat.ts) with
// the conversation history beside it. Same thread (ChatThread), composer (ChatComposer), approval chips and draft as the
// home answer sheet: opening the page shows the conversation that was active on home, and back. The URL follows the
// active conversation; a URL naming another one switches to it.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Drawer } from "@rivetjs/ui/drawer";
import { Spinner } from "@rivetjs/ui/spinner";
import { Bot, History, Plus, Sparkles, WifiOff } from "lucide";
import { ChatComposer } from "../components/ChatComposer.tsx";
import { ChatThread } from "../components/ChatThread.tsx";
import { Tip } from "../components/Tip.tsx";
import {
  activeId,
  ask,
  chatTitle,
  conversations,
  loadAiMode,
  loadConversations,
  loadingConversation,
  messages,
  newChat,
  offline,
  openConversation,
} from "../lib/chat.ts";
import { relativeTime } from "../lib/format.ts";
import { href, navigate, route } from "../router.ts";

const OFFLINE_SUGGESTIONS = ["Turn on the kitchen lights", "What's the temperature in the living room?", "Which lights are on?"];
const SUGGESTIONS = [
  "Which lights are on right now?",
  "Turn off everything in the living room",
  "What was the warmest room today?",
  "Create an automation that closes the blinds at sunset",
];

const pathOf = (id: string | null) => (id ? `/assistant/${encodeURIComponent(id)}` : "/assistant");

export function Assistant(_props: { conversationId: string | null }) {
  const listOpen = signal(false);
  const scroller = ref<HTMLDivElement>();

  clientEffect(() => {
    void loadConversations();
    loadAiMode();
  });

  // URL → state: `/assistant/<id>` names a conversation (history link, back / forward, a shared link). A bare
  // `/assistant` keeps whatever conversation is active (opened from the sidebar or the home sheet).
  clientEffect(() => {
    const r = route();
    if (r.segments[0] !== "assistant") return;
    const id = r.segments[1] ?? null;
    if (id && id !== untrack(activeId)) untrack(() => void openConversation(id));
  });
  // State → URL: a new conversation got its id (first reply, a voice reply). "New chat" resets the URL itself.
  clientEffect(() => {
    const id = activeId();
    const r = untrack(route);
    if (!id || r.segments[0] !== "assistant" || r.segments[1] === id) return;
    navigate(pathOf(id), { replace: true });
  });

  // Keep the newest message in view while streaming.
  clientEffect(() => {
    messages();
    const el = untrack(scroller);
    if (el) requestAnimationFrame(() => el.scrollTo({ top: el.scrollHeight, behavior: "smooth" }));
  });

  const startNew = () => {
    newChat();
    listOpen.set(false);
    navigate("/assistant", { replace: true });
    requestAnimationFrame(() => document.getElementById("assistant-input")?.focus());
  };

  const empty = computed(() => !messages().length && !loadingConversation());
  const ConversationList = () => (
    <div class="flex flex-col gap-1">
      <Button variant="secondary" class="mb-2 w-full justify-start" onPress={startNew}>
        <Icon icon={Plus} size={16} />
        New chat
      </Button>
      {() =>
        conversations() === null ? (
          <div class="flex justify-center py-6">
            <Spinner size="sm" />
          </div>
        ) : !conversations()!.length ? (
          <p class="px-2 py-4 text-xs text-muted">No conversations yet. Ask something below and it shows up here.</p>
        ) : (
          <For each={conversations()!} by={(c) => c.id}>
            {(c) => (
              <a
                href={href(pathOf(c().id))}
                onClick={() => listOpen.set(false)}
                aria-current={activeId() === c().id ? "page" : undefined}
                class={[
                  "block rounded-xl px-3 py-2 outline-none transition-colors hover:bg-surface-secondary focus-visible:ring-2 focus-visible:ring-focus",
                  activeId() === c().id && "bg-surface-secondary",
                ]}
              >
                <span class="block truncate text-sm font-medium">{c().title || "Untitled"}</span>
                <span class="block text-xs text-muted">{relativeTime(c().updated_at)}</span>
              </a>
            )}
          </For>
        )
      }
    </div>
  );

  return (
    <div class="-mb-24 flex h-[calc(100dvh-8.5rem)] min-h-[28rem] gap-5 md:-mb-6 md:h-[calc(100dvh-6.5rem)]">
      <aside class="hidden w-64 shrink-0 overflow-y-auto rounded-2xl border border-separator bg-surface p-3 shadow-xs lg:block" aria-label="Conversations">
        <p class="mb-2 px-1 text-xs font-semibold uppercase tracking-wide text-muted">Conversations</p>
        <ConversationList />
      </aside>

      <section class="flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
        <header class="flex items-center gap-2 border-b border-separator px-4 py-2.5">
          <Icon icon={Sparkles} size={18} class="text-accent" />
          <span class="flex-1 truncate text-sm font-medium">{chatTitle()}</span>
          {offline() && !empty() && (
            <Chip size="sm" variant="soft" color="warning" class="hidden shrink-0 xl:inline-flex">
              <Icon icon={WifiOff} size={12} />
              Offline assistant (basic commands)
            </Chip>
          )}
          <Button size="sm" variant="ghost" class="lg:hidden" onPress={() => listOpen.set(true)}>
            <Icon icon={History} size={16} />
            History
          </Button>
          <Tip label="New chat">
            <Button size="sm" variant="ghost" isIconOnly aria-label="New chat" onPress={startNew}>
              <Icon icon={Plus} size={16} />
            </Button>
          </Tip>
        </header>

        <div ref={scroller} class="flex-1 overflow-y-auto px-4 py-5" aria-live="polite">
          {() =>
            empty() ? (
              <div class="mx-auto flex h-full max-w-lg flex-col items-center justify-center gap-4 text-center">
                <div class="flex size-14 items-center justify-center rounded-2xl bg-accent-soft text-accent-soft-foreground">
                  <Icon icon={Bot} size={28} />
                </div>
                <div>
                  <p class="text-lg font-semibold">How can I help at home?</p>
                  <p class="text-sm text-muted">
                    {offline()
                      ? "I understand simple commands and questions about your devices."
                      : "Ask about your devices, control them, or have me draft an automation."}
                  </p>
                </div>
                {offline() && (
                  <div class="flex flex-col items-center gap-1.5">
                    <Chip size="sm" variant="soft" color="warning">
                      <Icon icon={WifiOff} size={12} />
                      Offline assistant (basic commands)
                    </Chip>
                    <p class="text-xs text-muted">
                      No AI provider is configured.{" "}
                      <a class="text-accent underline-offset-2 hover:underline" href={href("/settings/ai")}>
                        Set up AI
                      </a>{" "}
                      for conversations, automation drafts and insights.
                    </p>
                  </div>
                )}
                <div class="flex flex-wrap justify-center gap-2">
                  {(offline() ? OFFLINE_SUGGESTIONS : SUGGESTIONS).map((s) => (
                    <Button size="sm" variant="secondary" class="h-auto max-w-full whitespace-normal py-1.5 text-left" onPress={() => void ask(s)}>
                      {s}
                    </Button>
                  ))}
                </div>
              </div>
            ) : null
          }
          <ChatThread avatar class="mx-auto max-w-3xl gap-5" />
        </div>

        <div class="border-t border-separator p-3">
          <ChatComposer inputId="assistant-input" class="mx-auto max-w-3xl" placeholder="Ask Alfred…" voice />
          <p class="mt-1.5 text-center text-[11px] text-muted">
            {offline() ? (
              <>
                Offline assistant: basic device commands only.{" "}
                <a class="text-accent underline-offset-2 hover:underline" href={href("/settings/ai")}>
                  Set up an AI provider
                </a>{" "}
                for full answers.
              </>
            ) : (
              <>
                Alfred controls devices only as allowed in{" "}
                <a class="text-accent underline-offset-2 hover:underline" href={href("/settings/ai")}>
                  Settings → AI
                </a>
                . Answers can be wrong.
              </>
            )}
          </p>
        </div>
      </section>

      <Drawer.Content isOpen={listOpen} placement="left">
        <Drawer.Header>
          <Drawer.Heading>Conversations</Drawer.Heading>
        </Drawer.Header>
        <Drawer.Body>
          <ConversationList />
        </Drawer.Body>
      </Drawer.Content>
    </div>
  );
}
