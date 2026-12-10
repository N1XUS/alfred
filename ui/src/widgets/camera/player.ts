// i18n: strict
// Live camera player in plain TS (no framework, no dependencies). Tries the camera's stream types in order:
// WebRTC (go2rtc `api/ws` signalling over the hub's `api/webrtc/<id>` WebSocket) → MSE (fMP4 over the same socket)
// → MJPEG (<img> on a signed `api/camera_proxy_stream`) → snapshot refresh. A mode that fails before it plays falls
// through to the next one; a failure after playing (or of the last mode) retries the whole chain with backoff.
// The player owns the children of `container` (a <video> or <img>); `stop()` tears down PC / WS / MediaSource.
import { hubUrl, hubWsUrl, signPath, type PlayerMode, type StreamType } from "../../api/camera.ts";

type PlayerPhase = "connecting" | "playing" | "retrying" | "stopped";

export interface PlayerStatus {
  mode: PlayerMode | null;
  phase: PlayerPhase;
  error?: string;
  /** Seconds until the next retry (phase "retrying"). */
  retryIn?: number;
}

interface PlayerOptions {
  entityId: string;
  container: HTMLElement;
  types: StreamType[];
  /** Snapshot URL (cache-busted with `bust`) for the last-resort mode. */
  snapshotUrl: (bust: number) => string | undefined;
  /** Snapshot refresh period in ms (default 2000). */
  snapshotInterval?: number;
  muted?: boolean;
  /** CSS classes of the media element (e.g. object-fit). */
  mediaClass?: string;
  onStatus: (s: PlayerStatus) => void;
}

/** Technical stream names (diagnostics; the UI says "Snapshot" through `dashboards.widget.camera.snapshot`). */
// i18n-ignore
export const MODE_LABEL: Record<PlayerMode, string> = { web_rtc: "WebRTC", mse: "MSE", mjpeg: "MJPEG", snapshot: "Snapshot" };

/** Codecs offered for MSE (go2rtc's list); only the ones the browser can play are sent. */
const MSE_CODECS = ["avc1.640029", "avc1.64002A", "avc1.640033", "hvc1.1.6.L153.B0", "mp4a.40.2", "mp4a.40.5", "flac", "opus"];
const START_TIMEOUT = 12_000;
const BLANK_GIF = "data:image/gif;base64,R0lGODlhAQABAAAAACw=";

type MediaSourceCtor = typeof MediaSource;

function mediaSourceCtor(): { ctor: MediaSourceCtor; managed: boolean } | null {
  const g = globalThis as unknown as { ManagedMediaSource?: MediaSourceCtor; MediaSource?: MediaSourceCtor };
  if (g.ManagedMediaSource) return { ctor: g.ManagedMediaSource, managed: true };
  if (g.MediaSource) return { ctor: g.MediaSource, managed: false };
  return null;
}

function supported(mode: PlayerMode): boolean {
  if (mode === "web_rtc") return typeof RTCPeerConnection !== "undefined";
  if (mode === "mse") return mediaSourceCtor() !== null;
  return true;
}

class Stale extends Error {}

export class CameraPlayer {
  private readonly modes: PlayerMode[];
  private idx = 0;
  private gen = 0;
  private retries = 0;
  private playing = false;
  private disposers: (() => void)[] = [];
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private video: HTMLVideoElement | null = null;
  private muted: boolean;

  constructor(private readonly opts: PlayerOptions) {
    const chain: PlayerMode[] = [...opts.types.filter((t, i, a) => a.indexOf(t) === i), "snapshot"];
    this.modes = chain.filter(supported);
    this.muted = opts.muted ?? true;
  }

  get mode(): PlayerMode | null {
    return this.modes[this.idx] ?? null;
  }

  start(): void {
    this.idx = 0;
    this.retries = 0;
    void this.run();
  }

  /** Manual reconnect: start over from the preferred mode right away. */
  reconnect(): void {
    this.start();
  }

  stop(): void {
    this.gen++;
    this.clearRetry();
    this.teardown();
    this.opts.onStatus({ mode: null, phase: "stopped" });
  }

  setMuted(muted: boolean): void {
    this.muted = muted;
    if (this.video) this.video.muted = muted;
  }

  // ---------- chain ----------

  private async run(): Promise<void> {
    const gen = ++this.gen;
    this.clearRetry();
    this.teardown();
    this.playing = false;
    const mode = this.modes[this.idx];
    if (!mode) return;
    this.opts.onStatus({ mode, phase: "connecting" });
    const timeout = setTimeout(() => !this.playing && this.fail(gen, new Error(`${MODE_LABEL[mode]}: no picture`)), START_TIMEOUT);
    this.disposers.push(() => clearTimeout(timeout));
    try {
      if (mode === "web_rtc") await this.startWebRtc(gen);
      else if (mode === "mse") await this.startMse(gen);
      else if (mode === "mjpeg") await this.startMjpeg(gen);
      else this.startSnapshot(gen);
    } catch (err) {
      this.fail(gen, err);
    }
  }

  private ok(gen: number): void {
    if (gen !== this.gen || this.playing) return;
    this.playing = true;
    this.retries = 0;
    this.opts.onStatus({ mode: this.mode, phase: "playing" });
  }

  private fail(gen: number, err: unknown): void {
    if (gen !== this.gen || err instanceof Stale) return;
    const message = err instanceof Error ? err.message : String(err);
    if (!this.playing && this.idx < this.modes.length - 1) {
      // This mode never played: fall through to the next one.
      this.idx++;
      void this.run();
      return;
    }
    // Lost an established stream, or nothing works: retry the chain with backoff.
    this.gen++;
    this.teardown();
    const delay = Math.min(30_000, 1000 * 2 ** this.retries);
    this.retries++;
    this.opts.onStatus({ mode: this.mode, phase: "retrying", error: message, retryIn: Math.round(delay / 1000) });
    this.retryTimer = setTimeout(() => {
      this.idx = 0;
      void this.run();
    }, delay);
  }

  private clearRetry(): void {
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = null;
  }

  private teardown(): void {
    const ds = this.disposers;
    this.disposers = [];
    for (const d of ds.reverse()) {
      try {
        d();
      } catch {
        /* best effort */
      }
    }
    this.video = null;
  }

  // ---------- elements ----------

  private videoEl(): HTMLVideoElement {
    const v = document.createElement("video");
    v.muted = this.muted;
    v.autoplay = true;
    v.playsInline = true;
    v.setAttribute("playsinline", "");
    v.setAttribute("muted", "");
    v.disablePictureInPicture = false;
    v.className = this.opts.mediaClass ?? "";
    this.opts.container.append(v);
    this.video = v;
    this.disposers.push(() => {
      v.onplaying = null;
      v.onerror = null;
      v.pause();
      v.srcObject = null;
      v.removeAttribute("src");
      v.load();
      v.remove();
    });
    return v;
  }

  private imgEl(): HTMLImageElement {
    const img = document.createElement("img");
    img.alt = "";
    img.decoding = "async";
    img.className = this.opts.mediaClass ?? "";
    this.opts.container.append(img);
    this.disposers.push(() => {
      img.onload = null;
      img.onerror = null;
      img.src = BLANK_GIF; // aborts an MJPEG connection
      img.remove();
    });
    return img;
  }

  /** Sign `api/webrtc/<id>` and open the signalling socket (resolves once open). */
  private async openWs(gen: number): Promise<WebSocket> {
    const signed = await signPath(`/api/webrtc/${this.opts.entityId}`, 30);
    if (gen !== this.gen) throw new Stale();
    const ws = new WebSocket(hubWsUrl(signed));
    ws.binaryType = "arraybuffer";
    this.disposers.push(() => {
      ws.onopen = ws.onmessage = ws.onerror = ws.onclose = null;
      ws.close();
    });
    await new Promise<void>((resolve, reject) => {
      ws.onopen = () => resolve();
      ws.onerror = () => reject(new Error("Stream connection failed"));
      ws.onclose = () => reject(new Error("Stream connection closed"));
    });
    if (gen !== this.gen) throw new Stale();
    return ws;
  }

  // ---------- WebRTC ----------

  private async startWebRtc(gen: number): Promise<void> {
    const ws = await this.openWs(gen);
    const pc = new RTCPeerConnection({ bundlePolicy: "max-bundle" });
    this.disposers.push(() => {
      pc.ontrack = pc.onicecandidate = pc.onconnectionstatechange = null;
      pc.close();
    });
    const video = this.videoEl();
    const stream = new MediaStream();
    pc.addTransceiver("video", { direction: "recvonly" });
    pc.addTransceiver("audio", { direction: "recvonly" });
    pc.ontrack = (e) => {
      stream.addTrack(e.track);
      if (video.srcObject !== stream) video.srcObject = stream;
    };
    const send = (msg: Record<string, string>) => ws.readyState === WebSocket.OPEN && ws.send(JSON.stringify(msg));
    pc.onicecandidate = (e) => send({ type: "webrtc/candidate", value: e.candidate ? e.candidate.candidate : "" });
    pc.onconnectionstatechange = () => {
      const s = pc.connectionState;
      if (s === "failed" || s === "closed" || (s === "disconnected" && this.playing)) this.fail(gen, new Error(`WebRTC ${s}`));
    };
    video.onplaying = () => this.ok(gen);
    ws.onmessage = (ev) => {
      if (typeof ev.data !== "string") return;
      let msg: { type?: string; value?: string };
      try {
        msg = JSON.parse(ev.data);
      } catch {
        return;
      }
      if (msg.type === "webrtc/answer" && msg.value) {
        pc.setRemoteDescription({ type: "answer", sdp: msg.value }).catch((e) => this.fail(gen, e));
      } else if (msg.type === "webrtc/candidate" && msg.value) {
        pc.addIceCandidate({ candidate: msg.value, sdpMid: "0" }).catch(() => undefined);
      } else if (msg.type === "error") {
        this.fail(gen, new Error(msg.value ?? "WebRTC error"));
      }
    };
    // After the peer connection is up the signalling socket may close; before that it is fatal.
    ws.onclose = () => {
      if (pc.connectionState !== "connected") this.fail(gen, new Error("Signalling closed"));
    };
    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    if (gen !== this.gen) throw new Stale();
    send({ type: "webrtc/offer", value: offer.sdp ?? "" });
  }

  // ---------- MSE ----------

  private async startMse(gen: number): Promise<void> {
    const ms = mediaSourceCtor();
    if (!ms) throw new Error("MSE unsupported");
    const codecs = MSE_CODECS.filter((c) => ms.ctor.isTypeSupported(`video/mp4; codecs="${c}"`));
    if (!codecs.length) throw new Error("No MSE codecs");
    const ws = await this.openWs(gen);
    const video = this.videoEl();
    const source = new ms.ctor();
    if (ms.managed) {
      video.disableRemotePlayback = true;
      (video as unknown as { srcObject: unknown }).srcObject = source;
    } else {
      const url = URL.createObjectURL(source);
      video.src = url;
      this.disposers.push(() => URL.revokeObjectURL(url));
    }
    await new Promise<void>((resolve) => source.addEventListener("sourceopen", () => resolve(), { once: true }));
    if (gen !== this.gen) throw new Stale();

    let sb: SourceBuffer | null = null;
    const queue: ArrayBuffer[] = [];
    const pump = () => {
      if (!sb || sb.updating || gen !== this.gen) return;
      if (queue.length) {
        try {
          sb.appendBuffer(queue.shift()!);
        } catch (err) {
          this.fail(gen, err);
        }
        return;
      }
      const b = sb.buffered;
      if (!b.length) return;
      const end = b.end(b.length - 1);
      const start = b.start(0);
      if (end - start > 20) {
        sb.remove(start, end - 10); // keep ~10 s; updateend pumps again
        return;
      }
      if (end - video.currentTime > 3) video.currentTime = end - 0.5; // lagging: jump to the live edge
      if (video.paused) video.play().catch(() => undefined);
    };
    video.onplaying = () => this.ok(gen);
    video.onerror = () => this.fail(gen, new Error("MSE playback error"));
    ws.onclose = () => this.fail(gen, new Error("Stream closed"));
    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        let msg: { type?: string; value?: string };
        try {
          msg = JSON.parse(ev.data);
        } catch {
          return;
        }
        if (msg.type === "mse" && msg.value && !sb) {
          try {
            sb = source.addSourceBuffer(msg.value);
            sb.mode = "segments";
            sb.addEventListener("updateend", pump);
            pump();
          } catch (err) {
            this.fail(gen, err);
          }
        } else if (msg.type === "error") {
          this.fail(gen, new Error(msg.value ?? "MSE error"));
        }
        return;
      }
      queue.push(ev.data as ArrayBuffer);
      pump();
    };
    ws.send(JSON.stringify({ type: "mse", value: codecs.join(",") }));
  }

  // ---------- MJPEG ----------

  private async startMjpeg(gen: number): Promise<void> {
    const signed = await signPath(`/api/camera_proxy_stream/${this.opts.entityId}`, 60);
    if (gen !== this.gen) throw new Stale();
    const img = this.imgEl();
    img.onload = () => this.ok(gen);
    img.onerror = () => this.fail(gen, new Error("MJPEG stream failed"));
    img.src = hubUrl(signed);
    // Not every browser fires `load` for multipart images: also watch for the first decoded frame.
    const poll = setInterval(() => img.naturalWidth > 0 && this.ok(gen), 400);
    this.disposers.push(() => clearInterval(poll));
  }

  // ---------- snapshots ----------

  private startSnapshot(gen: number): void {
    const img = this.imgEl();
    let bust = Date.now();
    let errors = 0;
    const load = () => {
      const url = this.opts.snapshotUrl(++bust);
      if (!url) return this.fail(gen, new Error("No image"));
      img.src = url;
    };
    img.onload = () => {
      errors = 0;
      this.ok(gen);
    };
    img.onerror = () => {
      if (++errors >= 3) this.fail(gen, new Error("Snapshot failed"));
    };
    load();
    const timer = setInterval(() => document.visibilityState === "visible" && load(), this.opts.snapshotInterval ?? 2000);
    this.disposers.push(() => clearInterval(timer));
  }
}
