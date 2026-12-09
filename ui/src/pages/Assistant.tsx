// Assistant: chat with the hub's AI (SSE streaming over fetch), tool calls as collapsible chips,
// conversation list and optional Web Speech dictation.
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../components/Tip.tsx";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ChatAttachmentInput } from "@rivetjs/ui/chat-attachment";
import { ChatMessage } from "@rivetjs/ui/chat-message";
import { ChatTool } from "@rivetjs/ui/chat-tool";
import { Chip } from "@rivetjs/ui/chip";
import { Drawer } from "@rivetjs/ui/drawer";
import { Markdown } from "@rivetjs/ui/markdown";
import { PromptInput } from "@rivetjs/ui/prompt-input";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import { Bot, History, Mic, MicOff, Plus, Sparkles, WifiOff } from "lucide";
import { api, errorMessage, rawRequest } from "../api/client.ts";
import type { ConversationSummary, ToolCall } from "../api/types.ts";
import { relativeTime } from "../lib/format.ts";
import { href, navigate, route } from "../router.ts";
import { VoiceButton, type VoiceReply } from "../components/VoiceButton.tsx";
import { AiChips } from "../components/AiChips.tsx";
import { hintsFromTools } from "../api/mcp.ts";
import { PendingAttachments, SentAttachments } from "../components/ChatAttachments.tsx";
import { ATTACH_ACCEPT, createAttachments, type AttachmentInfo } from "../lib/attachments.ts";

interface Msg {
  id: string;
  role: "user" | "assistant";
  text: string;
  tools: ToolCall[];
  streaming?: boolean;
  error?: string;
  /** Answered by the hub's offline intent engine (AI provider "none"). */
  local?: boolean;
  attachments?: AttachmentInfo[];
}

const OFFLINE_SUGGESTIONS = ["Turn on the kitchen lights", "What's the temperature in the living room?", "Which lights are on?"];
const SUGGESTIONS = [
  "Which lights are on right now?",
  "Turn off everything in the living room",
  "What was the warmest room today?",
  "Create an automation that closes the blinds at sunset",
];

let msgCounter = 0;
const mid = () => `m${++msgCounter}`;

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

export function Assistant(props: { conversationId: string | null }) {
  const conversationId = signal<string | null>(untrack(() => props.conversationId));
  const messages = signal<Msg[]>([]);
  const conversations = signal<ConversationSummary[] | null>(null);
  const loadingConversation = signal(!!untrack(() => props.conversationId));
  const prompt = signal("");
  const status = signal<"ready" | "submitted" | "streaming" | "error">("ready");
  const listOpen = signal(false);
  const listening = signal(false);
  /** Hub voice (mic → hub pipeline) is recording. */
  const voiceRecording = signal(false);
  const speechSupported = signal(false);
  const scroller = ref<HTMLDivElement>();
  /** AI provider "none": the hub answers with its offline intent engine. null = unknown. */
  const offline = signal<boolean | null>(null);
  let abort: AbortController | null = null;
  let recognition: SpeechRec | null = null;
  /** Bumped whenever the shown conversation changes, so late replies / loads of the previous one are dropped. */
  let session = 0;

  const loadList = async () => {
    try {
      conversations.set(await api.conversations());
    } catch {
      conversations.set(conversations() ?? []);
    }
  };

  clientEffect(() => {
    speechSupported.set(!!((window as any).SpeechRecognition || (window as any).webkitSpeechRecognition));
    void loadList();
    api
      .aiConfig()
      .then((c) => offline.set(c.provider === "none"))
      .catch(() => offline.set(null));
    const id = untrack(conversationId);
    if (id) loadConversation(id);
    return () => {
      abort?.abort();
      recognition?.stop();
    };
  });

  // The page stays mounted across `/assistant/<id>` URLs: follow the URL when it names another conversation
  // (a link in the history list, back / forward). URLs this page writes itself already match `conversationId`.
  clientEffect(() => {
    const r = route();
    if (r.segments[0] !== "assistant") return;
    const id = r.segments[1] ?? null;
    if (id === untrack(conversationId)) return;
    untrack(() => showConversation(id));
  });

  // Keep the newest message in view while streaming.
  clientEffect(() => {
    messages();
    const el = scroller();
    if (el) requestAnimationFrame(() => el.scrollTo({ top: el.scrollHeight, behavior: "smooth" }));
  });

  function loadConversation(id: string) {
    const my = session;
    loadingConversation.set(true);
    api
      .conversation(id)
      .then((c) => {
        if (my !== session) return;
        messages.set(
          c.messages.map((m) => ({
            id: mid(),
            role: m.role,
            text: m.text,
            tools: m.tool_calls ?? [],
            local: (m as { local?: boolean }).local === true || undefined,
            attachments: m.attachments,
          })),
        );
      })
      .catch((err) => {
        if (my !== session) return;
        toast.danger("Could not load conversation", {
          description: errorMessage(err),
        });
      })
      .finally(() => {
        if (my === session) loadingConversation.set(false);
      });
  }

  /** Switch the page to another conversation (null = a new one) without touching the URL. */
  function showConversation(id: string | null) {
    session++;
    abort?.abort();
    abort = null;
    conversationId.set(id);
    messages.set([]);
    status.set("ready");
    listOpen.set(false);
    loadingConversation.set(false);
    if (id) loadConversation(id);
  }

  const conversationPath = (id: string) => `/assistant/${encodeURIComponent(id)}`;

  const patchLast = (fn: (m: Msg) => Msg) => messages.update((l) => (l.length ? [...l.slice(0, -1), fn(l[l.length - 1])] : l));

  const att = createAttachments();

  const send = async (raw: string) => {
    const text = raw.trim();
    if ((!text && !att.items().length) || att.preparing() || status() === "submitted" || status() === "streaming") return;
    prompt.set("");
    const files = att.take();
    messages.update((l) => [
      ...l,
      { id: mid(), role: "user", text, tools: [], attachments: files.info },
      { id: mid(), role: "assistant", text: "", tools: [], streaming: true },
    ]);
    status.set("submitted");
    const my = session;
    const ctrl = new AbortController();
    abort = ctrl;
    try {
      const res = await rawRequest("ai/conversation/stream", {
        method: "POST",
        body: {
          text,
          ...(files.payload.length ? { attachments: files.payload } : {}),
          ...(conversationId() ? { conversation_id: conversationId() } : {}),
        },
        signal: ctrl.signal,
      });
      if (my !== session) return;
      status.set("streaming");
      await readSse(res, (event, data) => {
        if (my !== session) return;
        let payload: any;
        try {
          payload = JSON.parse(data);
        } catch {
          payload = { text: data };
        }
        if (event === "delta") patchLast((m) => ({ ...m, text: m.text + (payload.text ?? "") }));
        else if (event === "tool")
          patchLast((m) => ({
            ...m,
            tools: [...m.tools, payload as ToolCall],
          }));
        else if (event === "error")
          patchLast((m) => ({
            ...m,
            error: payload.message ?? payload.text ?? "Error",
          }));
        else if (event === "done") {
          patchLast((m) => ({
            ...m,
            text: m.text || payload.reply || "",
            local: payload.local === true || undefined,
          }));
          if (payload.local === true && offline() !== true) offline.set(true);
          if (payload.conversation_id && payload.conversation_id !== conversationId()) {
            conversationId.set(payload.conversation_id);
            // Same page across `/assistant/<id>` URLs (pages/index.tsx): this does not re-create it.
            navigate(conversationPath(payload.conversation_id), { replace: true });
          }
        }
      });
      if (my !== session) return;
      patchLast((m) => ({ ...m, streaming: false }));
      status.set("ready");
      void loadList();
    } catch (err) {
      // Switched to another conversation meanwhile: its messages are not this reply's.
      if (my !== session) return;
      const aborted = (err as Error).name === "AbortError";
      patchLast((m) => ({
        ...m,
        streaming: false,
        error: aborted ? undefined : errorMessage(err),
        text: m.text || (aborted ? "_Stopped._" : ""),
      }));
      status.set(aborted ? "ready" : "error");
      if (!aborted)
        toast.danger("The assistant failed", {
          description: errorMessage(err),
        });
    }
    if (abort === ctrl) abort = null;
  };

  const stop = () => abort?.abort();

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
    const base = prompt() ? prompt() + " " : "";
    rec.onresult = (e: any) => {
      let t = "";
      for (let i = 0; i < e.results.length; i++) t += e.results[i][0].transcript;
      prompt.set(base + t);
      if (e.results[e.results.length - 1].isFinal) {
        rec.stop();
      }
    };
    rec.onerror = (e: any) => {
      if (e?.error && e.error !== "aborted" && e.error !== "no-speech") toast.warning("Microphone", { description: String(e.error) });
    };
    rec.onend = () => listening.set(false);
    recognition = rec;
    listening.set(true);
    rec.start();
  };

  // PromptInput.TextArea reads `placeholder` once: keep it in step with dictation / hub voice recording.
  clientEffect(() => {
    const ph = listening() || voiceRecording() ? "Listening…" : "Ask Alfred…";
    document.getElementById("assistant-input")?.setAttribute("placeholder", ph);
  });

  // Hub voice: the transcript becomes the user message, the pipeline's answer the assistant message.
  const onVoiceTranscript = (text: string) => {
    messages.update((l) => [...l, { id: mid(), role: "user", text, tools: [] }, { id: mid(), role: "assistant", text: "", tools: [], streaming: true }]);
  };
  const onVoiceReply = (r: VoiceReply) => {
    patchLast((m) => ({
      ...m,
      streaming: false,
      text: m.text || r.text,
      error: r.error,
      local: r.local || undefined,
    }));
    if (r.conversationId && r.conversationId !== conversationId()) {
      conversationId.set(r.conversationId);
      navigate(conversationPath(r.conversationId), { replace: true });
    }
    void loadList();
  };

  const newChat = () => {
    showConversation(null);
    navigate("/assistant", { replace: true });
  };

  const empty = computed(() => !messages().length && !loadingConversation());
  const ConversationList = () => (
    <div class="flex flex-col gap-1">
      <Button variant="secondary" class="mb-2 w-full justify-start" onPress={newChat}>
        <Icon icon={Plus} size={16} />
        New chat
      </Button>
      {() =>
        conversations() === null ? (
          <div class="flex justify-center py-6">
            <Spinner size="sm" />
          </div>
        ) : !conversations()!.length ? (
          <p class="px-2 py-4 text-xs text-muted">No conversations yet.</p>
        ) : (
          <For each={conversations()!} by={(c) => c.id}>
            {(c) => (
              <a
                href={href(`/assistant/${encodeURIComponent(c().id)}`)}
                onClick={() => listOpen.set(false)}
                class={[
                  "block rounded-xl px-3 py-2 outline-none transition-colors hover:bg-surface-secondary focus-visible:ring-2 focus-visible:ring-focus",
                  conversationId() === c().id && "bg-surface-secondary",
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
      <aside class="hidden w-64 shrink-0 overflow-y-auto rounded-2xl border border-separator bg-surface p-3 shadow-xs lg:block">
        <p class="mb-2 px-1 text-xs font-semibold uppercase tracking-wide text-muted">Conversations</p>
        <ConversationList />
      </aside>

      <section class="flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
        <header class="flex items-center gap-2 border-b border-separator px-4 py-2.5">
          <Icon icon={Sparkles} size={18} class="text-accent" />
          <span class="flex-1 truncate text-sm font-medium">
            {conversationId() ? (conversations()?.find((c) => c.id === conversationId())?.title ?? "Conversation") : "New conversation"}
          </span>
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
            <Button size="sm" variant="ghost" isIconOnly aria-label="New chat" onPress={newChat}>
              <Icon icon={Plus} size={16} />
            </Button>
          </Tip>
        </header>

        <div ref={scroller} class="flex-1 overflow-y-auto px-4 py-5">
          {() =>
            loadingConversation() ? (
              <div class="flex h-full items-center justify-center">
                <Spinner />
              </div>
            ) : empty() ? (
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
                        Configure AI
                      </a>{" "}
                      for conversations, automation drafts and insights.
                    </p>
                  </div>
                )}
                <div class="flex flex-wrap justify-center gap-2">
                  {(offline() ? OFFLINE_SUGGESTIONS : SUGGESTIONS).map((s) => (
                    <Button size="sm" variant="secondary" class="h-auto max-w-full whitespace-normal py-1.5 text-left" onPress={() => void send(s)}>
                      {s}
                    </Button>
                  ))}
                </div>
              </div>
            ) : null
          }
          <div class="mx-auto flex max-w-3xl flex-col gap-5">
            <For each={messages()} by={(m) => m.id}>
              {(m) =>
                m().role === "user" ? (
                  <ChatMessage.User>
                    <SentAttachments items={m().attachments} />
                    {m().text && <ChatMessage.Bubble class="whitespace-pre-wrap">{m().text}</ChatMessage.Bubble>}
                  </ChatMessage.User>
                ) : (
                  <ChatMessage.Assistant>
                    <ChatMessage.Avatar fallback="AI" />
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
                      {() =>
                        hintsFromTools(m().tools).length ? (
                          <AiChips hints={hintsFromTools(m().tools)} class="mb-2" />
                        ) : null
                      }
                      {() =>
                        m().text ? (
                          <Markdown content={m().text} />
                        ) : m().streaming ? (
                          <span class="flex items-center gap-2 text-sm text-muted">
                            <Spinner size="sm" />
                            Thinking…
                          </span>
                        ) : null
                      }
                      {m().error && <p class="mt-1 text-sm text-danger">{m().error}</p>}
                      {m().local && !m().streaming && <p class="mt-1 text-[11px] text-muted">Answered offline</p>}
                    </ChatMessage.Body>
                  </ChatMessage.Assistant>
                )
              }
            </For>
          </div>
        </div>

        <div class="border-t border-separator p-3">
          <ChatAttachmentInput
            accept={ATTACH_ACCEPT}
            isDisabled={status() === "submitted" || status() === "streaming"}
            onFilesSelected={(f: File[]) => void att.add(f)}
          >
            <PromptInput class="mx-auto max-w-3xl" value={prompt} status={() => status()} onSubmit={(v: string) => void send(v)} onStop={stop}>
              <ChatAttachmentInput.Dropzone
                render={(dz) => (
                  <PromptInput.Shell {...dz} onPaste={att.onPaste}>
                    <PendingAttachments att={att} />
                    <PromptInput.Content>
                      <PromptInput.TextArea id="assistant-input" placeholder={listening() || voiceRecording() ? "Listening…" : "Ask Alfred…"} />
                    </PromptInput.Content>
                    <PromptInput.Toolbar>
                      <PromptInput.ToolbarStart>
                        <ChatAttachmentInput.Trigger aria-label="Attach photos or files" />
                        <VoiceButton
                          recording={voiceRecording}
                          conversationId={() => conversationId()}
                          isDisabled={status() === "submitted" || status() === "streaming"}
                          onTranscript={onVoiceTranscript}
                          onReply={onVoiceReply}
                        />
                        {speechSupported() && (
                          <PromptInput.Action
                            aria-label={listening() ? "Stop dictation" : "Dictate"}
                            tooltip={listening() ? "Stop dictation" : "Dictate"}
                            onPress={toggleMic}
                          >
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
          <p class="mt-1.5 text-center text-[11px] text-muted">
            {offline()
              ? "Offline assistant: basic device commands only. Configure an AI provider in Settings → AI for full features."
              : "The assistant can control devices if allowed in Settings → AI. Answers can be wrong."}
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
