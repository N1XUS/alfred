// Camera API helpers: hub-absolute paths (`/api/…`) → UI-relative URLs, signed paths for <img> / <video> / WebSocket
// (browsers cannot send the bearer header there; the token never goes into a URL), snapshots.
import { rawRequest, request } from "./client.ts";
import type { Dict, State } from "./types.ts";

const enc = encodeURIComponent;

/** `/api/camera_proxy/…` (hub root) → `api/camera_proxy/…` (relative, works at `/` and behind the relay). */
export function hubUrl(path: string): string {
  if (/^[a-z][a-z0-9+.-]*:/i.test(path)) return path; // absolute URL (http:, blob:, data:)
  return path.replace(/^\/+/, "");
}

/** Same, as a ws(s):// URL for `new WebSocket`. */
export function hubWsUrl(path: string): string {
  const url = new URL(hubUrl(path), location.href);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  url.hash = "";
  return url.toString();
}

/** POST camera/sign_path: returns the signed hub path (`/api/…?authSig=…`). */
export async function signPath(path: string, expires?: number): Promise<string> {
  const r = await request<{ path: string }>("camera/sign_path", { method: "POST", body: expires ? { path, expires } : { path } });
  return r.path;
}

const signCache = new Map<string, { url: Promise<string>; until: number }>();

/** Signed, relative URL for an image / clip path; cached until shortly before the signature expires. */
export function signedUrl(path: string, expires = 3600): Promise<string> {
  const hit = signCache.get(path);
  if (hit && hit.until > Date.now()) return hit.url;
  const url = signPath(path, expires).then(hubUrl);
  signCache.set(path, { url, until: Date.now() + (expires - 60) * 1000 });
  url.catch(() => signCache.delete(path));
  return url;
}

// ---------- attributes ----------

export type StreamType = "web_rtc" | "mse" | "mjpeg";
export type PlayerMode = StreamType | "snapshot";

export const CAMERA_FEATURE = { ON_OFF: 1, STREAM: 2 };

export function cameraFeature(st: State | undefined, bit: number): boolean {
  const f = st?.attributes.supported_features as unknown;
  return typeof f === "number" && (f & bit) !== 0;
}

/** Preferred stream types (order = preference); MJPEG when the hub names none. */
export function streamTypes(st: State | undefined): StreamType[] {
  const raw = st?.attributes.stream_types;
  const known: StreamType[] = ["web_rtc", "mse", "mjpeg"];
  if (Array.isArray(raw)) {
    const list = raw.map(String).filter((t): t is StreamType => (known as string[]).includes(t));
    if (list.length) return list;
  }
  if (st?.attributes.frontend_stream_type === "web_rtc") return known;
  return ["mjpeg"];
}

/** Whether the camera is producing images (not off / unavailable). */
export function cameraLive(st: State | undefined): boolean {
  return !!st && st.state !== "off" && st.state !== "unavailable" && st.state !== "unknown";
}

/** Snapshot URL from `entity_picture` (relative, cache-busted with `bust`). */
export function pictureUrl(st: State | undefined, bust: number): string | undefined {
  const p = st?.attributes.entity_picture;
  if (typeof p !== "string" || !p) return undefined;
  return `${hubUrl(p)}${p.includes("?") ? "&" : "?"}_=${bust}`;
}

export interface PtzPreset {
  token: string;
  name: string;
}

export const hasPtz = (st: State | undefined) => st?.attributes.ptz === true;

export function ptzPresets(st: State | undefined): PtzPreset[] {
  const raw = st?.attributes.ptz_presets;
  if (!Array.isArray(raw)) return [];
  return raw
    .filter((p): p is Dict => !!p && typeof p === "object")
    .map((p) => ({ token: String(p.token ?? ""), name: String(p.name ?? p.token ?? "") }))
    .filter((p) => p.token);
}

// ---------- snapshots ----------

/** Current snapshot as a blob (Bearer auth). */
export async function fetchSnapshot(entityId: string): Promise<Blob> {
  const res = await rawRequest(`camera_proxy/${enc(entityId)}`, { method: "GET" });
  return res.blob();
}

/** Save the current snapshot as a file. */
export async function downloadSnapshot(entityId: string): Promise<void> {
  const blob = await fetchSnapshot(entityId);
  const url = URL.createObjectURL(blob);
  const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
  const a = document.createElement("a");
  a.href = url;
  a.download = `${entityId.replace(/^camera\./, "")}-${stamp}.jpg`;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}
