// Media browsing (`GET api/media_source/browse`): media sources (no entity: local folders, TTS cache, DLNA,
// Jellyfin / Plex libraries) or a player's own library (entity_id: Kodi, Spotify, Sonos favorites, TV apps …).
// Also the media_player feature bits the browser / widget need, and hub-relative image URLs.
import { request } from "./client.ts";
import type { State } from "./types.ts";

/** HA BrowseMedia node. `children` is filled for the node that was browsed (one level deep). */
export interface BrowseMedia {
  title: string;
  media_class: string;
  media_content_id: string;
  media_content_type: string;
  can_play: boolean;
  can_expand: boolean;
  children_media_class?: string | null;
  thumbnail?: string | null;
  children?: BrowseMedia[];
  not_shown: number;
}

export interface BrowseQuery {
  entity_id?: string;
  media_content_id?: string;
  media_content_type?: string;
}

export const mediaApi = {
  browse: (q: BrowseQuery = {}, signal?: AbortSignal) =>
    request<BrowseMedia>("media_source/browse", {
      query: { entity_id: q.entity_id, media_content_id: q.media_content_id, media_content_type: q.media_content_type },
      signal,
    }),
};

/**
 * Image URL usable from the UI: absolute (http:, https:, data:, blob:) as is; hub-relative `/api/…` → `api/…`
 * (relative, so it works at `/` and behind the relay at `/h/<hub_id>/`).
 */
export function mediaUrl(path: string | null | undefined): string {
  const p = String(path ?? "").trim();
  if (!p) return "";
  if (/^[a-z][a-z0-9+.-]*:/i.test(p) || p.startsWith("//")) return p;
  return p.replace(/^\/+/, "");
}

/** MediaPlayerEntityFeature bits used by the browser. */
export const MEDIA_FEATURE = {
  SEEK: 2,
  PLAY_MEDIA: 512,
  BROWSE_MEDIA: 131072,
  GROUPING: 524288,
} as const;

/** Strict feature check (missing info = unsupported); also accepts Alfred's string-list features. */
export function mediaHas(st: State | undefined, bit: number, name: string): boolean {
  const f = st?.attributes.supported_features as unknown;
  if (Array.isArray(f)) return f.includes(name);
  return typeof f === "number" && (f & bit) !== 0;
}

export const canPlayMedia = (st: State | undefined) => mediaHas(st, MEDIA_FEATURE.PLAY_MEDIA, "play_media");
export const canBrowseMedia = (st: State | undefined) => mediaHas(st, MEDIA_FEATURE.BROWSE_MEDIA, "browse_media");
export const canGroup = (st: State | undefined) => mediaHas(st, MEDIA_FEATURE.GROUPING, "grouping");
export const canSeek = (st: State | undefined) => mediaHas(st, MEDIA_FEATURE.SEEK, "seek");

/** `group_members` (first = coordinator); empty when the player is not grouped. */
export function groupMembers(st: State | undefined): string[] {
  const g = st?.attributes.group_members;
  return Array.isArray(g) ? g.map(String) : [];
}

/** m:ss or h:mm:ss. */
export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}
