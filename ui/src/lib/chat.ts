// Shared assistant chat state for the shell: recent conversations (sidebar) and the active conversation shown in the
// home composer sheet. Streams answers from POST ai/conversation/stream (SSE over fetch). The full Assistant page keeps
// its own state; both talk to the same backend conversations.
import { computed, signal } from "@rivetjs/reactivity";
import { api, errorMessage, rawRequest } from "../api/client.ts";
import type { ConversationSummary, ToolCall } from "../api/types.ts";
import type { UiHint } from "../api/mcp.ts";
import type { AttachmentInfo } from "./attachments.ts";

export interface ChatMsg {
  id: string;
  role: "user" | "assistant";
  text: string;
  tools: ToolCall[];
  streaming?: boolean;
  error?: string;
  local?: boolean;
  /** Reply-level chip hints (`hints` on the reply / done event); tool `ui_hint`s are read from `tools`. */
  hints?: UiHint[];
  attachments?: AttachmentInfo[];
}

export type ChatStatus = "ready" | "submitted" | "streaming" | "error";

/** Recent conversations, newest first (null = not loaded yet). */
export const conversations = signal<ConversationSummary[] | null>(null);
export const activeId = signal<string | null>(null);
export const messages = signal<ChatMsg[]>([]);
export const chatStatus = signal<ChatStatus>("ready");
export const loadingConversation = signal(false);
/** The answer sheet over the house is open. */
export const sheetOpen = signal(false);
export const busy = computed(() => chatStatus() === "submitted" || chatStatus() === "streaming");

let counter = 0;
const mid = () => `c${++counter}`;
let abort: AbortController | null = null;
let listLoading: Promise<void> | null = null;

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
  abort?.abort();
  activeId.set(id);
  messages.set([]);
  sheetOpen.set(true);
  loadingConversation.set(true);
  try {
    const c = await api.conversation(id);
    if (activeId() !== id) return;
    messages.set(
      c.messages.map((m) => ({
        id: mid(),
        role: m.role,
        text: m.text,
        tools: m.tool_calls ?? [],
        local: (m as { local?: boolean }).local === true || undefined,
        attachments: m.attachments,
        hints: ((h: unknown) => (Array.isArray(h) ? (h as UiHint[]) : undefined))((m as { hints?: unknown }).hints),
      })),
    );
  } catch (err) {
    messages.set([
      {
        id: mid(),
        role: "assistant",
        text: "",
        tools: [],
        error: `Could not load this conversation: ${errorMessage(err)}`,
      },
    ]);
  } finally {
    loadingConversation.set(false);
  }
}

const patchLast = (fn: (m: ChatMsg) => ChatMsg) => messages.update((l) => (l.length ? [...l.slice(0, -1), fn(l[l.length - 1]!)] : l));

export function stop(): void {
  abort?.abort();
}

/** Ask the assistant; the answer streams into `messages` and the sheet opens. */
/** Files sent with a message: request payload (base64) and what the transcript shows. */
export interface OutgoingFiles {
  payload: { name: string; media_type: string; data: string }[];
  info: AttachmentInfo[];
}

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
    chatStatus.set("streaming");
    await readSse(res, (event, data) => {
      let p: any;
      try {
        p = JSON.parse(data);
      } catch {
        p = { text: data };
      }
      if (event === "delta") patchLast((m) => ({ ...m, text: m.text + (p.text ?? "") }));
      else if (event === "tool") patchLast((m) => ({ ...m, tools: [...m.tools, p as ToolCall] }));
      else if (event === "error") patchLast((m) => ({ ...m, error: p.message ?? p.text ?? "Error" }));
      else if (event === "done") {
        patchLast((m) => ({
          ...m,
          text: m.text || p.reply || "",
          local: p.local === true || undefined,
          hints: Array.isArray(p.hints) ? p.hints : m.hints,
        }));
        if (p.conversation_id) activeId.set(p.conversation_id);
      }
    });
    patchLast((m) => ({ ...m, streaming: false }));
    chatStatus.set("ready");
    void loadConversations();
  } catch (err) {
    const aborted = (err as Error).name === "AbortError";
    patchLast((m) => ({
      ...m,
      streaming: false,
      error: aborted ? undefined : errorMessage(err),
      text: m.text || (aborted ? "_Stopped._" : ""),
    }));
    chatStatus.set(aborted ? "ready" : "error");
  }
  if (abort === ctrl) abort = null;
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
