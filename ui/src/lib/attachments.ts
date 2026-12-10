// i18n: strict
// Files attached to an assistant message: picked, dropped or pasted into a composer, sent as base64 with the next message.
// Big photos are downscaled in the browser first (the hub is a Pi; the provider limit is 5 MB per image).
import { signal } from "@rivetjs/reactivity";
import { toast } from "@rivetjs/ui/toast";
import { t } from "./i18n.ts";

interface PendingAttachment {
  id: string;
  name: string;
  media_type: string;
  /** Bytes after any downscaling. */
  size: number;
  /** Base64 body, no `data:` prefix. */
  data: string;
  /** Blob URL for image thumbnails (revoked on remove / clear). */
  preview?: string;
}

/** What a sent message remembers about its files (shown as chips in the transcript). */
export interface AttachmentInfo {
  name: string;
  media_type: string;
  size: number;
  preview?: string;
}

/** `accept` filter for the file picker / drop target. */
export const ATTACH_ACCEPT = "image/*,application/pdf,text/*,.txt,.md,.csv,.tsv,.json,.yaml,.yml,.toml,.xml,.log,.ini,.conf,.cfg";
const MAX_FILES = 5;

const IMAGE_OK = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const MAX_EDGE = 1568; // the long edge the vision models work at; bigger only costs upload time
const MAX_IMAGE = 5 * 1024 * 1024;
const MAX_PDF = 10 * 1024 * 1024;
const MAX_TEXT = 256 * 1024;
const TEXT_EXT = /\.(txt|md|csv|tsv|json|ya?ml|toml|xml|log|ini|conf|cfg)$/i;

let seq = 0;

function toBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

function isText(f: File): boolean {
  return (
    f.type.startsWith("text/") ||
    ["application/json", "application/xml", "application/yaml", "application/x-yaml", "application/toml"].includes(f.type) ||
    TEXT_EXT.test(f.name)
  );
}

/** Re-encode a photo as JPEG with its long edge ≤ MAX_EDGE (also converts HEIC etc. where the browser can decode it). */
async function downscale(f: File): Promise<Blob> {
  const bmp = await createImageBitmap(f);
  const scale = Math.min(1, MAX_EDGE / Math.max(bmp.width, bmp.height));
  const w = Math.max(1, Math.round(bmp.width * scale));
  const h = Math.max(1, Math.round(bmp.height * scale));
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#fff"; // transparent PNGs get a white background instead of black
  ctx.fillRect(0, 0, w, h);
  ctx.drawImage(bmp, 0, 0, w, h);
  bmp.close();
  return await new Promise<Blob>((res, rej) => canvas.toBlob((b) => (b ? res(b) : rej(new Error("encode failed"))), "image/jpeg", 0.85));
}

async function prepare(f: File): Promise<PendingAttachment> {
  const id = `att-${++seq}`;
  if (f.type.startsWith("image/")) {
    // Small PNG/JPEG/WebP and all GIFs (may be animated) go as they are; the rest is downscaled to JPEG.
    const keep = IMAGE_OK.includes(f.type) && (f.type === "image/gif" || f.size <= 1.5 * 1024 * 1024);
    let blob: Blob = f;
    if (!keep) {
      try {
        blob = await downscale(f);
      } catch {
        throw new Error(t("chat.attachments.err_image_format", { name: f.name }));
      }
    }
    if (blob.size > MAX_IMAGE) throw new Error(t("chat.attachments.err_image_size", { name: f.name, mb: 5 }));
    const name = keep ? f.name : f.name.replace(/\.[^.]+$/, "") + ".jpg";
    return {
      id,
      name,
      media_type: blob.type || f.type,
      size: blob.size,
      data: toBase64(await blob.arrayBuffer()),
      preview: URL.createObjectURL(blob),
    };
  }
  if (f.type === "application/pdf" || /\.pdf$/i.test(f.name)) {
    if (f.size > MAX_PDF) throw new Error(t("chat.attachments.err_pdf_size", { name: f.name, mb: 10 }));
    return {
      id,
      name: f.name,
      media_type: "application/pdf",
      size: f.size,
      data: toBase64(await f.arrayBuffer()),
    };
  }
  if (isText(f)) {
    if (f.size > MAX_TEXT) throw new Error(t("chat.attachments.err_text_size", { name: f.name, kb: 256 }));
    return {
      id,
      name: f.name,
      media_type: f.type || "text/plain",
      size: f.size,
      data: toBase64(await f.arrayBuffer()),
    };
  }
  throw new Error(t("chat.attachments.err_unsupported", { name: f.name }));
}

/** Pending attachments of one composer. */
export function createAttachments() {
  const items = signal<PendingAttachment[]>([]);
  const preparing = signal(0);

  const add = async (files: File[]) => {
    const room = MAX_FILES - items().length - preparing();
    if (files.length > room)
      toast.warning(t("chat.attachments.too_many"), {
        description: t("chat.attachments.too_many_hint", { n: MAX_FILES }),
      });
    const take = files.slice(0, Math.max(0, room));
    preparing.update((n) => n + take.length);
    await Promise.all(
      take.map(async (f) => {
        try {
          const a = await prepare(f);
          items.update((l) => [...l, a]);
        } catch (err) {
          toast.danger(t("chat.attachments.cant_attach"), {
            description: (err as Error).message,
          });
        } finally {
          preparing.update((n) => n - 1);
        }
      }),
    );
  };

  const remove = (id: string) => {
    const a = items().find((x) => x.id === id);
    if (a?.preview) URL.revokeObjectURL(a.preview);
    items.update((l) => l.filter((x) => x.id !== id));
  };

  /** Hand the files to a message: returns the request payload and the transcript info, and empties the composer.
   *  Thumbnails stay alive for the transcript (they are revoked with the page). */
  const take = () => {
    const l = items();
    items.set([]);
    return {
      payload: l.map((a) => ({
        name: a.name,
        media_type: a.media_type,
        data: a.data,
      })),
      info: l.map((a): AttachmentInfo => ({
        name: a.name,
        media_type: a.media_type,
        size: a.size,
        preview: a.preview,
      })),
    };
  };

  /** Paste handler: images / files on the clipboard become attachments (plain text pastes normally). */
  const onPaste = (e: ClipboardEvent) => {
    const files = Array.from(e.clipboardData?.files ?? []);
    if (!files.length) return;
    e.preventDefault();
    void add(files);
  };

  return { items, preparing, add, remove, take, onPaste };
}

export type Attachments = ReturnType<typeof createAttachments>;
