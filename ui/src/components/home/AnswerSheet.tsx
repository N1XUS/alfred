// Answer sheet: the active conversation as a glass panel over the house (its own chunk: markdown + chat styles load
// on the first question, not with the home screen).
import { Icon } from "@rivetjs/kit/icon";
import { SentAttachments } from "../ChatAttachments.tsx";
import { untrack } from "@rivetjs/reactivity";
import { clientEffect, For, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ChatMessage } from "@rivetjs/ui/chat-message";
import { ChatTool } from "@rivetjs/ui/chat-tool";
import { Markdown } from "@rivetjs/ui/markdown";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextShimmer } from "@rivetjs/ui/text-shimmer";
import { Maximize2, SquarePen, X } from "lucide";
import { hintsFromTools, type UiHint } from "../../api/mcp.ts";
import { entity } from "../../api/ws.ts";
import { formatState } from "../../lib/format.ts";
import { AiChips } from "../AiChips.tsx";
import { Tip } from "../Tip.tsx";
import { DeviceAction } from "./Cards.tsx";
import { activeId, conversations, loadingConversation, messages, newChat, sheetOpen, type ChatMsg } from "../../lib/chat.ts";
import { href } from "../../router.ts";

export function AnswerSheet() {
  const scroller = ref<HTMLDivElement>();
  // Keep the newest text in view while it streams (one rAF per change, no timers).
  clientEffect(() => {
    messages();
    const el = untrack(scroller);
    if (el) requestAnimationFrame(() => el.scrollTo({ top: el.scrollHeight }));
  });
  const title = () => (activeId() ? (conversations()?.find((c) => c.id === activeId())?.title ?? "Conversation") : "New conversation");
  return (
    <section class="home-sheet glass flex max-h-full min-h-0 flex-col overflow-hidden rounded-3xl" aria-label="Alfred's answer" aria-live="polite">
      <header class="flex items-center gap-1 py-2 pl-4 pr-2">
        <span class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">{title()}</span>
        {activeId() && (
          <Tip label="Open as full page">
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              aria-label="Open as full page"
              onPress={() => (location.hash = href(`/assistant/${encodeURIComponent(activeId()!)}`))}
            >
              <Icon icon={Maximize2} size={15} />
            </Button>
          </Tip>
        )}
        <Tip label="New chat">
          <Button size="sm" variant="ghost" isIconOnly aria-label="New chat" onPress={() => newChat()}>
            <Icon icon={SquarePen} size={15} />
          </Button>
        </Tip>
        <Tip label="Close">
          <Button size="sm" variant="ghost" isIconOnly aria-label="Close answer" onPress={() => sheetOpen.set(false)}>
            <Icon icon={X} size={16} />
          </Button>
        </Tip>
      </header>
      <div ref={scroller} class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-4">
        {loadingConversation() && (
          <div class="flex justify-center py-8">
            <Spinner size="sm" />
          </div>
        )}
        <div class="flex flex-col gap-4">
          <For each={messages()} by={(m) => m.id}>
            {(m) =>
              m().role === "user" ? (
                <ChatMessage.User>
                  <SentAttachments items={m().attachments} />
                  {m().text && <ChatMessage.Bubble class="whitespace-pre-wrap">{m().text}</ChatMessage.Bubble>}
                </ChatMessage.User>
              ) : (
                <ChatMessage.Assistant>
                  <ChatMessage.Body class="min-w-0">
                    {() =>
                      m().tools.length ? (
                        <div class="mb-2 flex flex-col gap-1.5">
                          {m().tools.map((t) => (
                            <ChatTool toolName={t.name} triggerPrefix="Used " state="output-available" input={t.input} output={t.output} />
                          ))}
                        </div>
                      ) : null
                    }
                    {() => (m().text ? <Markdown content={m().text} /> : m().streaming ? <TextShimmer class="text-sm">Thinking…</TextShimmer> : null)}
                    {() => (m().streaming && !m().tools.length ? null : <Hints m={m()} />)}
                    {m().error && <p class="mt-1 text-sm text-danger">{m().error}</p>}
                    {m().local && !m().streaming && <p class="mt-1 text-[11px] text-muted">Answered offline</p>}
                  </ChatMessage.Body>
                </ChatMessage.Assistant>
              )
            }
          </For>
        </div>
      </div>
    </section>
  );
}

/** Tool `ui_hint`s + reply `hints`, de-duplicated, in order. */
function hintsOf(m: ChatMsg): UiHint[] {
  const seen = new Set<string>();
  return [...hintsFromTools(m.tools), ...(m.hints ?? [])].filter((h) => {
    const k = JSON.stringify(h);
    return seen.has(k) ? false : (seen.add(k), true);
  });
}

/** Changed devices become live chips with their one control (toggle / open-close / lock); every other hint
 *  (automation saved + Undo, config changed, approval needed, undone) renders through AiChips. */
function Hints(props: { m: ChatMsg }) {
  const all = hintsOf(props.m);
  const devices = all.flatMap((h) => (h.kind === "entities_changed" ? h.entities.map((e) => e.entity_id) : []));
  const rest = all.filter((h) => h.kind !== "entities_changed");
  return (
    <>
      {devices.length > 0 && (
        <div class="mt-2 flex flex-wrap gap-1.5">
          {[...new Set(devices)].map((id) => (
            <DeviceChip
              entityId={id}
              name={all.flatMap((h) => (h.kind === "entities_changed" ? h.entities : [])).find((e) => e.entity_id === id)?.name ?? id}
            />
          ))}
        </div>
      )}
      {rest.length > 0 && <AiChips hints={rest} class="mt-2" />}
    </>
  );
}

function DeviceChip(props: { entityId: string; name: string }) {
  const st = () => entity(props.entityId)();
  return (
    <span
      class="answer-chip inline-flex max-w-full items-center gap-2 rounded-full border border-separator bg-surface py-1 pl-3 pr-1.5 text-xs shadow-xs"
      title={props.entityId}
    >
      <span class="truncate font-medium text-foreground">{props.name}</span>
      <span class="shrink-0 tabular-nums text-muted">{formatState(st())}</span>
      <DeviceAction entityId={props.entityId} />
    </span>
  );
}
