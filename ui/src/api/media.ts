// Media browsing (`GET api/media_source/browse`): media sources (no entity: local folders, TTS cache, DLNA,
// Jellyfin / Plex libraries) or a player's own library (entity_id: Kodi, Spotify, Sonos favorites, TV apps …).
// Also hub-relative image URLs.
import { request } from "./client.ts";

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

