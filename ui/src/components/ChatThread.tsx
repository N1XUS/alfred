// i18n: strict
// The active conversation's messages (lib/chat.ts), shared by every chat surface: the home answer sheet and the Chats
// page. Tool calls as collapsible chips, then the reply, then its hints: changed devices as live chips with their one
// control, everything else (automation saved + Undo, approval needed, config changed…) through AiChips.
import { For } from "@rivetjs/runtime/dom";
import { ChatMessage } from "@rivetjs/ui/chat-message";
import { ChatTool } from "@rivetjs/ui/chat-tool";
import { Markdown } from "@rivetjs/ui/markdown";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextShimmer } from "@rivetjs/ui/text-shimmer";
import { hintsFromTools, type UiHint } from "../api/mcp.ts";
import { entity } from "../api/ws.ts";
import { formatState } from "../lib/format.ts";
import { loadingConversation, messages, type ChatMsg } from "../lib/chat.ts";
import { AiChips } from "./AiChips.tsx";
import { SentAttachments } from "./ChatAttachments.tsx";
import { DeviceAction } from "./home/Cards.tsx";
import { t } from "../lib/i18n.ts";

export function ChatThread(props: { class?: string; avatar?: boolean }) {
  return (
    <>
      {loadingConversation() && (
        <div class="flex justify-center py-8">
          <Spinner size="sm" />
        </div>
      )}
      <div class={["flex flex-col gap-4", props.class]}>
        <For each={messages()} by={(m) => m.id}>
          {(m) =>
            m().role === "user" ? (
              <ChatMessage.User>
                <SentAttachments items={m().attachments} />
                {m().text && <ChatMessage.Bubble class="whitespace-pre-wrap">{m().text}</ChatMessage.Bubble>}
              </ChatMessage.User>
            ) : (
              <ChatMessage.Assistant>
                {props.avatar && <ChatMessage.Avatar fallback="AI" />}
                <ChatMessage.Body class="min-w-0">
                  {() =>
                    m().tools.length ? (
                      <div class="mb-2 flex flex-col gap-1.5">
                        {m().tools.map((tool) => (
                          <ChatTool toolName={tool.name} triggerPrefix={t("chat.thread.used_prefix")} state="output-available" input={tool.input} output={tool.output} />
                        ))}
                      </div>
                    ) : null
                  }
                  {() => (m().text ? <Markdown content={m().text} /> : m().streaming ? <TextShimmer class="text-sm">{t("chat.thread.thinking")}</TextShimmer> : null)}
                  {() => (m().streaming && !m().tools.length ? null : <Hints m={m()} />)}
                  {m().error && <p class="mt-1 text-sm text-danger">{m().error}</p>}
                  {m().local && !m().streaming && <p class="mt-1 text-[11px] text-muted">{t("chat.thread.answered_offline")}</p>}
                </ChatMessage.Body>
              </ChatMessage.Assistant>
            )
          }
        </For>
      </div>
    </>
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
  const changed = all.flatMap((h) => (h.kind === "entities_changed" ? h.entities : []));
  const rest = all.filter((h) => h.kind !== "entities_changed");
  const ids = [...new Set(changed.map((e) => e.entity_id))];
  return (
    <>
      {ids.length > 0 && (
        <div class="mt-2 flex flex-wrap gap-1.5">
          {ids.map((id) => (
            <DeviceChip entityId={id} name={changed.find((e) => e.entity_id === id)?.name ?? id} />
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
      class="answer-chip inline-flex max-w-full items-center gap-2 rounded-full border border-separator bg-surface py-1 ps-3 pe-1.5 text-xs shadow-xs"
      title={props.entityId}
    >
      <span class="truncate font-medium text-foreground">{props.name}</span>
      <span class="shrink-0 tabular-nums text-muted">{formatState(st())}</span>
      <DeviceAction entityId={props.entityId} />
    </span>
  );
}
