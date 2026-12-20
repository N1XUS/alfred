// i18n: strict
// The active conversation's messages (lib/chat.ts), shared by every chat surface: the home answer sheet and the Chats
// page. Tool calls as collapsible chips, then the reply, then its hints: changed / answered devices as live chips with
// their one control, answer cards (charts, camera, map, …) through AnswerCards, the rest through AiChips.
import { For } from "@rivetjs/runtime/dom";
import { ChatMessage } from "@rivetjs/ui/chat-message";
import { ChatTool } from "@rivetjs/ui/chat-tool";
import { Markdown } from "@rivetjs/ui/markdown";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextShimmer } from "@rivetjs/ui/text-shimmer";
import { answerHints, chipEntities, type AnswerHint } from "../api/hints.ts";
import { entity } from "../api/ws.ts";
import { formatState } from "../lib/format.ts";
import { loadingConversation, messages, type ChatMsg } from "../lib/chat.ts";
import { AiChips } from "./AiChips.tsx";
import { AnswerCards, CARD_KINDS, gone } from "./chat/AnswerCards.tsx";
import { openEntity } from "./entityDialog.ts";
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
                  {m().sentTo && !m().streaming && <p class="mt-1 text-[11px] text-muted">{t("chat.thread.sent_to", { name: m().sentTo! })}</p>}
                </ChatMessage.Body>
              </ChatMessage.Assistant>
            )
          }
        </For>
      </div>
    </>
  );
}

/** Changed and answered entities become live chips with their one control (toggle / open-close / lock); answer
 *  cards (chart, camera, map …) render through AnswerCards; every other hint (automation saved + Undo, config changed,
 *  approval needed, undone) through AiChips. Hints are de-duplicated and capped per kind (api/hints.ts). */
function Hints(props: { m: ChatMsg }) {
  const all = answerHints(props.m.tools, props.m.hints ?? []);
  const chips = chipEntities(all);
  const cards = all.filter((h): h is AnswerHint => CARD_KINDS.has(h.kind));
  const rest = all.filter((h) => h.kind !== "entities_changed" && h.kind !== "entities" && !CARD_KINDS.has(h.kind));
  return (
    <>
      {chips.length > 0 && (
        <div class="mt-2 flex flex-wrap gap-1.5">
          {chips.map((e) => (
            <DeviceChip entityId={e.entity_id} name={e.name} />
          ))}
        </div>
      )}
      {cards.length > 0 && <AnswerCards hints={cards} class="mt-2" />}
      {rest.length > 0 && <AiChips hints={rest} class="mt-2" />}
    </>
  );
}

/** Live chip: name (opens the entity dialog), state and the one control; a quiet note once the entity is gone. */
function DeviceChip(props: { entityId: string; name: string }) {
  const st = () => entity(props.entityId)();
  return (
    <>
      {() =>
        gone(props.entityId) ? (
          <span class="inline-flex max-w-full items-center rounded-full border border-dashed border-separator py-1 ps-3 pe-3 text-xs text-muted" title={props.entityId}>
            <span class="truncate">{t("chat.cards.gone", { name: props.name })}</span>
          </span>
        ) : (
          <span
            class="answer-chip inline-flex max-w-full items-center gap-2 rounded-full border border-separator bg-surface py-1 ps-3 pe-1.5 text-xs shadow-xs"
            title={props.entityId}
          >
            <button type="button" class="min-w-0 truncate text-start font-medium text-foreground hover:underline" onClick={() => openEntity(props.entityId)}>
              {props.name}
            </button>
            <span class="shrink-0 tabular-nums text-muted">{formatState(st())}</span>
            <DeviceAction entityId={props.entityId} />
          </span>
        )
      }
    </>
  );
}
