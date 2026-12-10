// i18n: strict
// Attachment UI shared by the home composer and the Assistant page: pending chips in the prompt and chips on sent messages.
// Image chips open the photos of their group in a lightbox.
import { signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { ChatAttachment } from "@rivetjs/ui/chat-attachment";
import { Lightbox } from "@rivetjs/ui/lightbox";
import { PromptInput } from "@rivetjs/ui/prompt-input";
import { Spinner } from "@rivetjs/ui/spinner";
import type { AttachmentInfo, Attachments } from "../lib/attachments.ts";
import { t } from "../lib/i18n.ts";

type Viewable = { name: string; media_type: string; preview?: string };

const isPhoto = (a: Viewable) => !!a.preview && a.media_type.startsWith("image/");

/** One lightbox per attachment group: `open(list, item)` shows the group's photos starting at `item`. */
function createViewer() {
  const isOpen = signal(false);
  const index = signal(0);
  const slides = signal<{ src: string; alt: string }[]>([]);
  return {
    isOpen,
    index,
    slides,
    open(list: readonly Viewable[], item: Viewable) {
      const photos = list.filter(isPhoto);
      slides.set(photos.map((p) => ({ src: p.preview!, alt: p.name })));
      index.set(Math.max(0, photos.indexOf(item)));
      isOpen.set(true);
    },
  };
}

function Viewer(props: { v: ReturnType<typeof createViewer> }) {
  return <Lightbox isOpen={props.v.isOpen} index={props.v.index} slides={props.v.slides} carousel={{ finite: true }} aria-label={t("chat.attachments.photos")} />;
}

/** A chip whose photo preview is a button opening the viewer. */
function Chip(props: { a: Viewable; size?: number; onOpen: () => void; onRemove?: () => void }) {
  return (
    <ChatAttachment name={props.a.name} mimeType={props.a.media_type} size={props.size} src={props.a.preview}>
      {isPhoto(props.a) ? (
        <button
          type="button"
          class="cursor-zoom-in rounded-lg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
          aria-label={t("chat.attachments.view", { name: props.a.name })}
          onClick={() => props.onOpen()}
        >
          <ChatAttachment.Preview />
        </button>
      ) : (
        <ChatAttachment.Preview />
      )}
      <ChatAttachment.Info />
      {props.onRemove && <ChatAttachment.Remove aria-label={t("chat.attachments.remove", { name: props.a.name })} onPress={() => props.onRemove?.()} />}
    </ChatAttachment>
  );
}

/** Files waiting to be sent, inside `PromptInput.Shell` above the text area. */
export function PendingAttachments(props: { att: Attachments }) {
  const v = createViewer();
  return (
    <>
      {() =>
        props.att.items().length || props.att.preparing() ? (
          <PromptInput.Attachments>
            <For each={props.att.items} by={(a) => a.id}>
              {(a) => <Chip a={a()} size={a().size} onOpen={() => v.open(props.att.items(), a())} onRemove={() => props.att.remove(a().id)} />}
            </For>
            {props.att.preparing() > 0 && (
              <span class="flex items-center gap-2 px-2 text-xs text-muted">
                <Spinner size="sm" />
                {t("chat.attachments.preparing")}
              </span>
            )}
          </PromptInput.Attachments>
        ) : null
      }
      <Viewer v={v} />
    </>
  );
}

/** Files that went with a sent user message. */
export function SentAttachments(props: { items?: AttachmentInfo[] }) {
  const v = createViewer();
  return (
    <>
      {props.items && props.items.length > 0 && (
        <div class="mb-1.5 flex flex-wrap justify-end gap-1.5">
          {props.items.map((a) => (
            <Chip a={a} size={a.size} onOpen={() => v.open(props.items ?? [], a)} />
          ))}
        </div>
      )}
      <Viewer v={v} />
    </>
  );
}
