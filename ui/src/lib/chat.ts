// i18n: strict
// The one assistant chat state of the app: recent conversations (sidebar, Chats page) and the active conversation.
// Every chat surface reads and writes it: the home composer + answer sheet, the Chats page (`#/assistant/<id>`), the
// search palette's "Ask Alfred" and "Change with Alfred" chips. Switching surfaces keeps the conversation, its approval
// chips and the draft. Streams answers from POST ai/conversation/stream (SSE over fetch).
import { computed, signal } from "@rivetjs/reactivity";
import { api, errorMessage, rawRequest } from "../api/client.ts";
import type { ConversationSummary, ToolCall } from "../api/types.ts";
import type { UiHint } from "../api/mcp.ts";
import type { AttachmentInfo } from "./attachments.ts";
import { hubText, t } from "./i18n.ts";

export interface ChatMsg {
  id: string;
  role: "user" | "assistant";
  text: string;
  tools: ToolCall[];
  streaming?: boolean;
  error?: string;
  local?: boolean;
  /** Who received the message outside the home (the hub says; absent = it stayed home). */
  sentTo?: string;
  /** Reply-level chip hints (`hints` on the reply / done event); tool `ui_hint`s are read from `tools`. */
  hints?: UiHint[];
  attachments?: AttachmentInfo[];
}

type ChatStatus = "ready" | "submitted" | "streaming" | "error";

/** Recent conversations, newest first (null = not loaded yet). */
export const conversations = signal<ConversationSummary[] | null>(null);
export const activeId = signal<string | null>(null);
export const messages = signal<ChatMsg[]>([]);
export const chatStatus = signal<ChatStatus>("ready");
export const loadingConversation = signal(false);
/** The composer's unsent text (home and Chats page share it; first-run tiles start sentences in it). */
export const draft = signal("");
/** The answer sheet over the house is open. */
export const sheetOpen = signal(false);
export const busy = computed(() => chatStatus() === "submitted" || chatStatus() === "streaming");
/** AI provider "none": the hub answers with its offline intent engine. null = unknown. */
export const offline = signal<boolean | null>(null);
/** Who receives chat messages ("Anthropic"); null = the model runs at home, or not known yet. */
export const provider = signal<string | null>(null);
/** The active conversation's title ("New conversation" before the first reply names it). */
export const chatTitle = computed(() => {
  const id = activeId();
  return id ? conversations()?.find((c) => c.id === id)?.title || t("chat.title.conversation") : t("chat.title.new");
});

let counter = 0;
const mid = () => `c${++counter}`;
let abort: AbortController | null = null;
let listLoading: Promise<void> | null = null;
/** Bumped whenever the shown conversation changes: late replies / loads of the previous one are dropped. */
let session = 0;
let modeLoading = false;

/** Learn whether the hub has an AI provider (offline intent engine otherwise) and where messages go. */
export function loadAiMode(): void {
  if (modeLoading) return;
  modeLoading = true;
  api
    .aiConfig()
    .then((c) => {
      offline.set(c.provider === "none");
      provider.set(c.sent_to ?? null);
    })
    .catch(() => {})
    .finally(() => {
      modeLoading = false;
    });
}

export function loadConversations(): Promise<void> {
  if (listLoading) return listLoading;
  const p: Promise<void> = api
    .conversations()
    .then(
      (l) => void conversations.set(l),
      () => void conversations.set(conversations() ?? []),
    )
    .finally(() => {
      listLoading = null;
    });
  listLoading = p;
  return p;
}

/** Start a fresh conversation (sheet stays closed until the first question). */
export function newChat(): void {
  session++;
  abort?.abort();
  activeId.set(null);
  messages.set([]);
  chatStatus.set("ready");
  sheetOpen.set(false);
}

/** Load a stored conversation into the sheet. */
export async function openConversation(id: string): Promise<void> {
  if (activeId() === id && messages().length) {
    sheetOpen.set(true);
    return;
  }
  const my = ++session;
  abort?.abort();
  activeId.set(id);
  messages.set([]);
  chatStatus.set("ready");
  sheetOpen.set(true);
  loadingConversation.set(true);
  try {
    const c = await api.conversation(id);
    if (my !== session) return;
    messages.set(
      c.messages.map((m) => ({
        id: mid(),
        role: m.role,
        text: m.text,
        tools: m.tool_calls ?? [],
        local: m.local === true || undefined,
        sentTo: m.sent_to,
        attachments: m.attachments,
        hints: ((h: unknown) => (Array.isArray(h) ? (h as UiHint[]) : undefined))((m as { hints?: unknown }).hints),
      })),
    );
  } catch (err) {
    if (my !== session) return;
    messages.set([
      {
        id: mid(),
        role: "assistant",
        text: "",
        tools: [],
        error: t("chat.thread.load_failed", { error: errorMessage(err) }),
      },
    ]);
  } finally {
    if (my === session) loadingConversation.set(false);
  }
}

const patchLast = (fn: (m: ChatMsg) => ChatMsg) => messages.update((l) => (l.length ? [...l.slice(0, -1), fn(l[l.length - 1]!)] : l));

export function stop(): void {
  abort?.abort();
}

/** Files sent with a message: request payload (base64) and what the transcript shows. */
interface OutgoingFiles {
  payload: { name: string; media_type: string; data: string }[];
  info: AttachmentInfo[];
}

/** Ask the assistant; the answer streams into `messages` and the home answer sheet opens. */
export async function ask(raw: string, files?: OutgoingFiles): Promise<void> {
  const text = raw.trim();
  if ((!text && !files?.payload.length) || busy()) return;
  sheetOpen.set(true);
  messages.update((l) => [
    ...l,
    { id: mid(), role: "user", text, tools: [], attachments: files?.info },
    { id: mid(), role: "assistant", text: "", tools: [], streaming: true },
  ]);
  chatStatus.set("submitted");
  const my = session;
  const ctrl = new AbortController();
  abort = ctrl;
  try {
    const res = await rawRequest("ai/conversation/stream", {
      method: "POST",
      body: {
        text,
        ...(files?.payload.length ? { attachments: files.payload } : {}),
        ...(activeId() ? { conversation_id: activeId() } : {}),
      },
      signal: ctrl.signal,
    });
    if (my !== session) return;
    chatStatus.set("streaming");
    await readSse(res, (event, data) => {
      if (my !== session) return;
      let p: any;
      try {
        p = JSON.parse(data);
      } catch {
        p = { text: data };
      }
      if (event === "delta") patchLast((m) => ({ ...m, text: m.text + (p.text ?? "") }));
      else if (event === "tool") patchLast((m) => ({ ...m, tools: [...m.tools, p as ToolCall] }));
      else if (event === "error") patchLast((m) => ({ ...m, error: p.message ?? p.text ?? t("chat.thread.error") }));
      else if (event === "done") {
        patchLast((m) => ({
          ...m,
          // A hub message (e.g. "do that in the app"): shown in the reader's language.
          text: p.i18n ? hubText(p, "reply") : m.text || p.reply || "",
          local: p.local === true || undefined,
          sentTo: typeof p.sent_to === "string" ? p.sent_to : undefined,
          hints: Array.isArray(p.hints) ? p.hints : m.hints,
        }));
        if (p.conversation_id) activeId.set(p.conversation_id);
      }
    });
    if (my !== session) return;
    patchLast((m) => ({ ...m, streaming: false }));
    chatStatus.set("ready");
    void loadConversations();
  } catch (err) {
    // Switched to another conversation meanwhile: its messages are not this reply's.
    if (my !== session) return;
    const aborted = (err as Error).name === "AbortError";
    patchLast((m) => ({
      ...m,
      streaming: false,
      error: aborted ? undefined : errorMessage(err),
      text: m.text || (aborted ? `_${t("chat.thread.stopped")}_` : ""),
    }));
    chatStatus.set(aborted ? "ready" : "error");
  }
  if (abort === ctrl) abort = null;
}

/** Hub voice (mic → pipeline): the transcript becomes the user message, the answer streams in after it. */
export function voiceTranscript(text: string): void {
  messages.update((l) => [...l, { id: mid(), role: "user", text, tools: [] }, { id: mid(), role: "assistant", text: "", tools: [], streaming: true }]);
}

/** Hub voice finished: fill in the answer, adopt the conversation it started. */
export function voiceReply(r: { text: string; conversationId?: string; local?: boolean; sentTo?: string; error?: string }): void {
  patchLast((m) => ({ ...m, streaming: false, text: m.text || r.text, error: r.error, local: r.local || undefined, sentTo: r.sentTo }));
  if (r.conversationId && r.conversationId !== activeId()) activeId.set(r.conversationId);
  void loadConversations();
}

/** Minimal SSE parser over a fetch body stream. */
async function readSse(res: Response, onEvent: (event: string, data: string) => void): Promise<void> {
  const reader = res.body!.getReader();
  const decoder = new TextDecoder();
  let buf = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let idx: number;
    while ((idx = buf.search(/\r?\n\r?\n/)) >= 0) {
      const chunk = buf.slice(0, idx);
      buf = buf.slice(idx).replace(/^\r?\n\r?\n/, "");
      let event = "message";
      const data: string[] = [];
      for (const line of chunk.split(/\r?\n/)) {
        if (line.startsWith(":")) continue;
        if (line.startsWith("event:")) event = line.slice(6).trim();
        else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
      }
      if (data.length) onEvent(event, data.join("\n"));
    }
  }
}
