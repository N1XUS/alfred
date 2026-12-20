// i18n: strict
// Hub voice pipeline from the browser: microphone capture (AudioWorklet → 16 kHz mono s16le PCM) streamed as
// binary frames over a dedicated `assist_pipeline/run` WebSocket, plus TTS playback. Used by the Assistant mic
// button and the Settings → Voice test panel. Browser-only: call from handlers / clientEffect.
import { token } from "../api/client.ts";
import { hubText, t, type HubI18n } from "./i18n.ts";

export type Stage = "stt" | "intent" | "tts";

export interface PipelineEvent {
  type: string;
  data: any;
  timestamp?: string;
}

interface SttOutput {
  text: string;
  engine: string;
  confidence: number | null;
}

interface TtsOutput {
  url: string;
  path?: string;
  media_id?: string;
  mime_type?: string;
  token?: string;
}

export interface VoiceRunResult {
  stt?: SttOutput;
  reply?: string;
  conversationId?: string;
  processedLocally?: boolean;
  /** Who received the sentence outside the home. */
  sentTo?: string;
  tts?: TtsOutput;
  error?: { code: string; message: string };
}

interface VoiceRunOptions {
  pipeline?: string | null;
  conversationId?: string | null;
  startStage?: Stage;
  endStage?: Stage;
  /** Input text when `startStage` is "intent" or "tts". */
  text?: string;
  onEvent?: (e: PipelineEvent) => void;
  /** Called (~25/s) with the input level 0..1 while recording. */
  onLevel?: (level: number) => void;
  /** Recording stopped (VAD end, user stop, cap or error). */
  onRecordingEnd?: () => void;
}

export interface VoiceRun {
  /** Stop recording and send the end-of-audio frame (the hub then finishes the run). */
  stop(): void;
  /** Abort everything (closes the socket). */
  cancel(): void;
  readonly recording: boolean;
  done: Promise<VoiceRunResult>;
}

const TARGET_RATE = 16000;
/** ~40 ms per frame. */
const FRAME_SAMPLES = 640;
/** Hub cap is ~60 s of audio per run; stop a little earlier. */
const MAX_SECONDS = 58;

// Runs on the audio thread: box-filter decimation with a fractional step from the context rate to 16 kHz.
// Each posted buffer reserves byte 0 for the stt binary handler id, followed by little-endian s16 samples.
const WORKLET_SOURCE = `
class AlfredPcm16 extends AudioWorkletProcessor {
  constructor() {
    super();
    this.step = sampleRate / ${TARGET_RATE};
    this.pos = 0; this.acc = 0; this.n = 0; this.sq = 0;
    this.alloc();
    this.port.onmessage = (e) => { if (e.data === "flush") this.flush(); };
  }
  alloc() { this.buf = new ArrayBuffer(1 + ${FRAME_SAMPLES} * 2); this.view = new DataView(this.buf); this.len = 0; this.sq = 0; }
  flush() {
    if (this.len === 0) return;
    const out = this.buf.slice(0, 1 + this.len * 2);
    this.port.postMessage({ pcm: out, level: Math.sqrt(this.sq / this.len) }, [out]);
    this.alloc();
  }
  push(v) {
    const s = v < -1 ? -1 : v > 1 ? 1 : v;
    this.view.setInt16(1 + this.len * 2, s < 0 ? s * 0x8000 : s * 0x7fff, true);
    this.sq += s * s;
    this.len++;
    if (this.len === ${FRAME_SAMPLES}) {
      const out = this.buf;
      this.port.postMessage({ pcm: out, level: Math.sqrt(this.sq / this.len) }, [out]);
      this.alloc();
    }
  }
  process(inputs) {
    const ch = inputs[0] && inputs[0][0];
    if (!ch) return true;
    if (this.step <= 1) { for (let i = 0; i < ch.length; i++) this.push(ch[i]); return true; }
    for (let i = 0; i < ch.length; i++) {
      this.acc += ch[i]; this.n++; this.pos += 1;
      if (this.pos >= this.step) {
        this.pos -= this.step;
        this.push(this.acc / this.n);
        this.acc = 0; this.n = 0;
      }
    }
    return true;
  }
}
registerProcessor("alfred-pcm16", AlfredPcm16);
`;

let workletUrl: string | null = null;
function workletModuleUrl(): string {
  // A Blob URL: independent of the Vite build layout and of the path prefix (relay at /h/<hub_id>/).
  workletUrl ??= URL.createObjectURL(new Blob([WORKLET_SOURCE], { type: "text/javascript" }));
  return workletUrl;
}

/** Whether the hub-voice microphone can work here; `reason` explains why not. */
export function micSupport(): { ok: boolean; reason?: string } {
  if (typeof window === "undefined") return { ok: false, reason: t("chat.voice.not_browser") };
  if (!window.isSecureContext)
    return {
      ok: false,
      reason: t("chat.voice.needs_https", { url: `https://${location.hostname}:8443` }),
    };
  if (!navigator.mediaDevices?.getUserMedia) return { ok: false, reason: t("chat.voice.no_capture") };
  if (typeof AudioWorkletNode === "undefined") return { ok: false, reason: t("chat.voice.no_worklet") };
  return { ok: true };
}

function socketUrl(): string {
  const url = new URL("api/websocket", location.href);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  url.hash = "";
  url.search = "";
  return url.toString();
}

/** Relative audio URL for a TTS result (`path` is relative; `url` is absolute from the hub root). */
function ttsAudioUrl(out: { path?: string; url: string }): string {
  const rel = out.path ?? out.url.replace(/^\/+/, "");
  return new URL(rel, document.baseURI).toString();
}

let currentAudio: HTMLAudioElement | null = null;
/** Play a TTS result; resolves when playback ends (rejects when the browser refuses to play). */
export function playTts(out: { path?: string; url: string }): Promise<void> {
  currentAudio?.pause();
  const audio = new Audio(ttsAudioUrl(out));
  currentAudio = audio;
  return new Promise((resolve, reject) => {
    audio.onended = () => resolve();
    audio.onerror = () => reject(new Error(t("chat.voice.play_failed")));
    audio.play().catch(reject);
  });
}

export function stopPlayback(): void {
  currentAudio?.pause();
  currentAudio = null;
}

function micError(err: unknown): Error {
  const name = (err as Error)?.name;
  if (name === "NotAllowedError" || name === "SecurityError") return new Error(t("chat.voice.mic_denied"));
  if (name === "NotFoundError" || name === "OverconstrainedError") return new Error(t("chat.voice.no_mic"));
  if (name === "NotReadableError") return new Error(t("chat.voice.mic_busy"));
  return err instanceof Error ? err : new Error(String(err));
}

/**
 * Start a pipeline run. With `startStage` "stt" (default) the microphone opens first (rejects when it can't),
 * then audio streams until the hub reports the end of speech, `stop()` is called or the cap is reached.
 */
export async function startVoiceRun(opts: VoiceRunOptions = {}): Promise<VoiceRun> {
  const startStage = opts.startStage ?? "stt";
  const endStage = opts.endStage ?? "tts";
  const withAudio = startStage === "stt";

  let stream: MediaStream | null = null;
  let ctx: AudioContext | null = null;
  let node: AudioWorkletNode | null = null;
  let source: MediaStreamAudioSourceNode | null = null;

  if (withAudio) {
    const support = micSupport();
    if (!support.ok) throw new Error(support.reason);
    try {
      stream = await navigator.mediaDevices.getUserMedia({
        audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      });
    } catch (err) {
      throw micError(err);
    }
    try {
      ctx = new AudioContext();
      await ctx.audioWorklet.addModule(workletModuleUrl());
      source = ctx.createMediaStreamSource(stream);
      node = new AudioWorkletNode(ctx, "alfred-pcm16", { numberOfInputs: 1, numberOfOutputs: 0, channelCount: 1, channelCountMode: "explicit" });
      source.connect(node);
      if (ctx.state === "suspended") await ctx.resume();
    } catch (err) {
      stream.getTracks().forEach((t) => t.stop());
      void ctx?.close();
      throw err instanceof Error ? err : new Error(String(err));
    }
  }

  const result: VoiceRunResult = {};
  let recording = withAudio;
  let handlerId: number | null = null;
  let finished = false;
  let endSent = false;
  let sentSamples = 0;
  const pending: ArrayBuffer[] = [];
  let resolveDone!: (r: VoiceRunResult) => void;
  const done = new Promise<VoiceRunResult>((r) => (resolveDone = r));
  const ws = new WebSocket(socketUrl());
  ws.binaryType = "arraybuffer";

  const sendFrame = (buf: ArrayBuffer) => {
    if (handlerId === null || ws.readyState !== WebSocket.OPEN) return;
    new Uint8Array(buf)[0] = handlerId;
    ws.send(buf);
  };

  const releaseMic = () => {
    if (!stream) return;
    if (node) node.port.onmessage = null;
    source?.disconnect();
    stream.getTracks().forEach((t) => t.stop());
    void ctx?.close().catch(() => undefined);
    stream = null;
    if (recording) {
      recording = false;
      opts.onRecordingEnd?.();
    }
  };

  /** Stop capturing; `sendEnd` adds the end-of-audio frame (not after the hub already detected the end). */
  const endAudio = (sendEnd: boolean) => {
    if (!recording && !stream) return;
    if (node && sendEnd) {
      // Push the partial frame, then the end marker once it arrived.
      const n = node;
      n.port.onmessage = (e) => {
        const pcm = e.data?.pcm as ArrayBuffer | undefined;
        if (!pcm) return;
        if (handlerId === null) pending.push(pcm);
        else sendFrame(pcm);
      };
      n.port.postMessage("flush");
      setTimeout(() => {
        releaseMic();
        sendEndFrame();
      }, 60);
      recording = false;
      opts.onRecordingEnd?.();
      return;
    }
    releaseMic();
  };

  const sendEndFrame = () => {
    if (endSent) return;
    endSent = true;
    if (handlerId === null) return; // run-start not seen yet: sent when it arrives
    if (ws.readyState === WebSocket.OPEN) ws.send(new Uint8Array([handlerId]));
  };

  const finish = (err?: { code: string; message: string }) => {
    if (finished) return;
    finished = true;
    if (err && !result.error) result.error = err;
    releaseMic();
    try {
      ws.close();
    } catch {
      /* already closed */
    }
    resolveDone(result);
  };

  if (node) {
    node.port.onmessage = (e) => {
      const { pcm, level } = e.data as { pcm: ArrayBuffer; level: number };
      opts.onLevel?.(level);
      sentSamples += (pcm.byteLength - 1) / 2;
      if (handlerId === null) pending.push(pcm);
      else sendFrame(pcm);
      if (sentSamples >= MAX_SECONDS * TARGET_RATE) endAudio(true);
    };
  }

  ws.onmessage = (e) => {
    if (typeof e.data !== "string") return;
    let msg: any;
    try {
      msg = JSON.parse(e.data);
    } catch {
      return;
    }
    switch (msg.type) {
      case "auth_required":
        ws.send(JSON.stringify({ type: "auth", access_token: token() ?? "" }));
        return;
      case "auth_invalid":
        finish({ code: "auth_invalid", message: msg.message ?? t("chat.voice.auth_failed") });
        return;
      case "auth_ok": {
        const input: Record<string, unknown> = withAudio ? { sample_rate: TARGET_RATE, vad: true } : { text: opts.text ?? "" };
        ws.send(
          JSON.stringify({
            id: 1,
            type: "assist_pipeline/run",
            start_stage: startStage,
            end_stage: endStage,
            input,
            ...(opts.pipeline ? { pipeline: opts.pipeline } : {}),
            ...(opts.conversationId ? { conversation_id: opts.conversationId } : {}),
          }),
        );
        return;
      }
      case "result":
        if (msg.id === 1 && msg.success === false) finish({ code: msg.error?.code ?? "error", message: msg.error?.message ?? t("chat.voice.refused") });
        return;
      case "event":
        if (msg.id === 1 && msg.event) handleEvent(msg.event as PipelineEvent);
        return;
    }
  };

  const handleEvent = (ev: PipelineEvent) => {
    const d = ev.data ?? {};
    switch (ev.type) {
      case "run-start": {
        const id = d.runner_data?.stt_binary_handler_id;
        if (typeof id === "number") {
          handlerId = id;
          for (const buf of pending.splice(0)) sendFrame(buf);
          if (endSent) {
            endSent = false;
            sendEndFrame();
          }
        }
        break;
      }
      case "stt-vad-end":
      case "stt-end":
        if (ev.type === "stt-end" && d.stt_output) result.stt = { text: d.stt_output.text ?? "", engine: d.stt_output.engine ?? "", confidence: d.stt_output.confidence ?? null };
        endAudio(false);
        break;
      case "intent-end": {
        const out = d.intent_output ?? {};
        const reply: string = out.response?.speech?.plain?.speech ?? "";
        // A hub message (e.g. "do that in the app"): shown in the reader's language.
        const msg: { reply: string; i18n?: HubI18n } = { reply, i18n: d.i18n as HubI18n | undefined };
        result.reply = msg.i18n ? hubText(msg, "reply") : reply;
        if (out.conversation_id) result.conversationId = out.conversation_id;
        // Next to `intent_output`, not inside it.
        result.processedLocally = d.processed_locally === true;
        if (typeof d.sent_to === "string") result.sentTo = d.sent_to;
        break;
      }
      case "tts-end":
        if (d.tts_output) result.tts = d.tts_output as TtsOutput;
        break;
      case "error": {
        // Hub message key next to the English text (`voice.run.*`): shown in the reader's language.
        const e: { message: unknown; i18n?: HubI18n } = { message: d.message, i18n: d.i18n as HubI18n | undefined };
        result.error = { code: d.code ?? "error", message: d.message ? hubText(e, "message") : t("chat.voice.pipeline_error") };
        endAudio(false);
        break;
      }
    }
    opts.onEvent?.(ev);
    if (ev.type === "run-end") finish();
  };

  ws.onerror = () => {
    /* onclose follows */
  };
  ws.onclose = () => finish(finished ? undefined : { code: "connection_lost", message: t("chat.voice.connection_lost") });

  return {
    stop: () => {
      if (recording) endAudio(true);
    },
    cancel: () => finish({ code: "cancelled", message: t("chat.voice.cancelled") }),
    get recording() {
      return recording;
    },
    done,
  };
}
