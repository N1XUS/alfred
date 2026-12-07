// Dev-only media mock for mock/server.mjs: a Cast TV, a Sonos group (kitchen coordinator + living room, with EQ
// numbers / switches), a Kodi player and a Jellyfin media source; `GET api/media_source/browse` trees (no entity =
// media sources root, or per player) and the services the media UI calls on these players
// (play_media / join / unjoin / media_seek / play / pause), which update states.
// Contract: HA `media_player/browse_media` + `media_source` (BrowseMedia: title, media_class, media_content_id,
// media_content_type, can_play, can_expand, children_media_class, thumbnail, children, not_shown).
//
// Hooks in server.mjs: registerMediaMock({ integrations, add, setState, states }) once at startup and
// `mediaHttp(...)` in the HTTP handler (after auth).

const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const fail = (res, status, message, code = "error") => json(res, status, { error: { code, message } });
const iso = (msAgo = 0) => new Date(Date.now() - msAgo).toISOString();
const err = (status, message) => Object.assign(new Error(message), { status });

// /api/mock/art/* is served (before auth) by server.mjs; any file name returns the sample artwork.
const art = (name) => `/api/mock/art/${name}.svg`;

// MediaPlayerEntityFeature
const F = { PAUSE: 1, SEEK: 2, VOLUME_SET: 4, VOLUME_MUTE: 8, PREV: 16, NEXT: 32, ON: 128, OFF: 256, PLAY_MEDIA: 512, SELECT_SOURCE: 2048, STOP: 4096, PLAY: 16384, BROWSE: 131072, GROUPING: 524288 };
const CAST = F.PLAY_MEDIA | F.BROWSE | F.SEEK | F.VOLUME_SET | F.VOLUME_MUTE | F.PAUSE | F.PLAY | F.STOP | F.ON | F.OFF;
const SONOS = F.PAUSE | F.SEEK | F.VOLUME_SET | F.VOLUME_MUTE | F.PREV | F.NEXT | F.PLAY_MEDIA | F.SELECT_SOURCE | F.STOP | F.PLAY | F.BROWSE | F.GROUPING;
const KODI = F.PAUSE | F.SEEK | F.VOLUME_SET | F.VOLUME_MUTE | F.PREV | F.NEXT | F.PLAY_MEDIA | F.STOP | F.PLAY | F.BROWSE | F.ON | F.OFF;
const SONOS_IDS = ["media_player.kitchen", "media_player.living_room"];
const FAVORITES = ["Radio Paradise", "BBC Radio 6 Music", "Morning Jazz", "Discover Weekly"];

// ---------------------------------------------------------------- browse trees

/** BrowseMedia node; `kids` become `children` only for the browsed node. */
const node = (title, media_class, id, type, o = {}) => ({
  title,
  media_class,
  media_content_id: id,
  media_content_type: type,
  can_play: !!o.play,
  can_expand: !!o.kids,
  children_media_class: o.childClass ?? (o.kids?.[0]?.media_class ?? null),
  thumbnail: o.thumb ?? null,
  kids: o.kids,
  duration: o.duration,
});
const dir = (title, id, kids, o = {}) => node(title, "directory", id, o.type ?? "", { kids, ...o });
const MS = "media-source://";

const track = (n, artist, album, i, scope) =>
  node(n, "track", `${scope}/track/${album.toLowerCase().replace(/\W+/g, "_")}/${i}`, "music", { play: true, thumb: art(album.toLowerCase().replace(/\W+/g, "-")), duration: 180 + i * 23 });
const album = (title, artist, tracks, scope) =>
  node(title, "album", `${scope}/album/${title.toLowerCase().replace(/\W+/g, "_")}`, "album", {
    play: true,
    thumb: art(title.toLowerCase().replace(/\W+/g, "-")),
    kids: tracks.map((t, i) => track(t, artist, title, i + 1, scope)),
  });

const sources = () =>
  dir(
    "Media sources",
    "",
    [
      dir(
        "Local media",
        `${MS}media_source/local/.`,
        [
          dir("Music", `${MS}media_source/local/music`, [
            node("Doorbell chime.mp3", "music", `${MS}media_source/local/music/doorbell.mp3`, "audio/mpeg", { play: true, duration: 4 }),
            node("Morning playlist.m3u", "playlist", `${MS}media_source/local/music/morning.m3u`, "audio/x-mpegurl", { play: true }),
            node("Rain sounds.flac", "music", `${MS}media_source/local/music/rain.flac`, "audio/flac", { play: true, duration: 3600 }),
          ]),
          dir("Videos", `${MS}media_source/local/videos`, [
            node("Holiday 2025.mp4", "video", `${MS}media_source/local/videos/holiday.mp4`, "video/mp4", { play: true, thumb: art("holiday"), duration: 742 }),
            node("Garden timelapse.mp4", "video", `${MS}media_source/local/videos/timelapse.mp4`, "video/mp4", { play: true, thumb: art("garden"), duration: 95 }),
          ]),
          dir("Empty folder", `${MS}media_source/local/empty`, [], { childClass: "directory" }),
        ],
        { childClass: "directory" },
      ),
      dir(
        "Text-to-speech",
        `${MS}tts`,
        [
          node("“Dinner is ready”", "music", `${MS}tts/cache/dinner.mp3`, "audio/mpeg", { play: true, duration: 2 }),
          node("“The washing machine has finished”", "music", `${MS}tts/cache/washer.mp3`, "audio/mpeg", { play: true, duration: 3 }),
          node("“Good night, all doors are locked”", "music", `${MS}tts/cache/goodnight.mp3`, "audio/mpeg", { play: true, duration: 3 }),
        ],
        { thumb: null },
      ),
      dir(
        "Jellyfin",
        `${MS}jellyfin`,
        [
          dir(
            "Movies",
            `${MS}jellyfin/movies`,
            ["Arrival", "Dune: Part Two", "Paddington 2", "Spirited Away", "The Martian"].map((t) =>
              node(t, "movie", `${MS}jellyfin/movie/${t.toLowerCase().replace(/\W+/g, "_")}`, "video/mp4", { play: true, thumb: art(`jf-${t.toLowerCase().replace(/\W+/g, "-")}`), duration: 6900 }),
            ),
          ),
          dir("Shows", `${MS}jellyfin/shows`, [
            node("Planet Earth III", "tv_show", `${MS}jellyfin/show/planet_earth_iii`, "", {
              thumb: art("jf-planet-earth"),
              kids: [1, 2].map((season) =>
                node(`Season ${season}`, "season", `${MS}jellyfin/show/planet_earth_iii/s${season}`, "", {
                  kids: [1, 2, 3, 4].map((ep) => node(`Episode ${ep}`, "episode", `${MS}jellyfin/show/planet_earth_iii/s${season}e${ep}`, "video/mp4", { play: true, duration: 3000 })),
                }),
              ),
            }),
          ]),
          dir("Music", `${MS}jellyfin/music`, [
            album("Random Access Memories", "Daft Punk", ["Give Life Back to Music", "The Game of Love", "Giorgio by Moroder", "Instant Crush", "Get Lucky"], `${MS}jellyfin`),
            album("In Rainbows", "Radiohead", ["15 Step", "Bodysnatchers", "Nude", "Weird Fishes"], `${MS}jellyfin`),
          ]),
        ],
        { childClass: "directory" },
      ),
    ],
    { childClass: "directory" },
  );

const sonosLibrary = (id) =>
  dir(
    "Sonos",
    "",
    [
      dir(
        "Favorites",
        "favorites",
        FAVORITES.map((f, i) => node(f, i < 2 ? "channel" : "playlist", `FV:2/${i + 10}`, "favorite_item_id", { play: true, thumb: art(`fav-${i}`) })),
        { type: "favorites" },
      ),
      dir(
        "Music library",
        "library",
        [
          dir(
            "Albums",
            "A:ALBUM",
            [album("Kind of Blue", "Miles Davis", ["So What", "Freddie Freeloader", "Blue in Green"], "x-sonos"), album("Blue Train", "John Coltrane", ["Blue Train", "Moment's Notice", "Locomotion"], "x-sonos")],
            { type: "album" },
          ),
          dir("Playlists", "A:PLAYLISTS", [node("Kitchen party", "playlist", "S://nas/kitchen_party.m3u", "playlist", { play: true })], { type: "playlist" }),
        ],
        { type: "library" },
      ),
      dir("Media sources", MS, sources().kids, { childClass: "directory" }),
    ],
    { childClass: "directory", thumb: null, _id: id },
  );

const castLibrary = () =>
  dir(
    "Google Cast",
    "",
    [
      node("YouTube", "app", "app/youtube", "app", { play: true, thumb: art("yt") }),
      node("Spotify", "app", "app/spotify", "app", { play: true, thumb: art("spotify") }),
      node("Netflix", "app", "app/netflix", "app", { play: true, thumb: art("netflix") }),
      dir("Media sources", MS, sources().kids, { childClass: "directory" }),
    ],
    { childClass: "app" },
  );

const kodiLibrary = () =>
  dir(
    "Kodi",
    "",
    [
      dir(
        "Movies",
        "library/movies",
        ["Blade Runner 2049", "Inception", "Interstellar"].map((t, i) => node(t, "movie", `movieid/${i + 1}`, "movie", { play: true, thumb: art(`kodi-${i}`), duration: 9000 })),
        { type: "movies" },
      ),
      dir("TV shows", "library/tvshows", [
        node("The Expanse", "tv_show", "tvshowid/1", "tvshow", {
          thumb: art("expanse"),
          kids: [1, 2, 3].map((e) => node(`S01E0${e}`, "episode", `episodeid/${e}`, "episode", { play: true, duration: 2700 })),
        }),
      ]),
      dir("Music", "library/music", [album("Rumours", "Fleetwood Mac", ["Second Hand News", "Dreams", "Never Going Back Again", "Go Your Own Way"], "kodi")]),
      dir(
        "Channels",
        "library/channels",
        ["BBC One HD", "Arte HD", "ZDF HD"].map((c, i) => node(c, "channel", `channelid/${i + 1}`, "channel", { play: true })),
      ),
    ],
    { childClass: "directory" },
  );

const tvLibrary = (s) =>
  dir(
    s.attributes.friendly_name ?? "TV",
    "",
    [
      dir(
        "Apps",
        "apps",
        (s.attributes.app_list ?? []).map((a) => node(a.name, "app", a.id, "app", { play: true })),
      ),
      dir("Channels", "channels", [node("1 Das Erste", "channel", "1_1", "channel", { play: true }), node("7 BBC One", "channel", "7_1", "channel", { play: true }), node("8 Arte", "channel", "8_1", "channel", { play: true })]),
    ],
    { childClass: "directory" },
  );

function libraryFor(entityId) {
  if (!entityId) return sources();
  const s = ctx.states.get(entityId);
  if (!s) throw err(404, `Entity ${entityId} not found`);
  if (!entityId.startsWith("media_player.")) throw err(400, `${entityId} is not a media player`);
  if (SONOS_IDS.includes(entityId)) return sonosLibrary(entityId);
  if (entityId === "media_player.living_room_tv") return castLibrary();
  if (entityId === "media_player.kodi") return kodiLibrary();
  if (s.attributes.device_class === "tv") return tvLibrary(s);
  if (!(Number(s.attributes.supported_features) & F.BROWSE)) throw err(400, `${s.attributes.friendly_name ?? entityId} does not support browsing media`);
  return dir("Library", "", [], { childClass: "directory" });
}

function find(tree, id, type) {
  const stack = [tree];
  while (stack.length) {
    const n = stack.pop();
    if (n.media_content_id === id && (!type || !n.media_content_type || n.media_content_type === type)) return n;
    if (n.kids) stack.push(...n.kids);
  }
  return null;
}

const strip = (n) => {
  const { kids, duration, ...rest } = n;
  return { ...rest, not_shown: 0 };
};
function browse(entityId, id, type) {
  // media-source:// ids resolve in the media sources tree, whatever the player.
  const tree = id && id.startsWith(MS) ? sources() : libraryFor(entityId);
  const n = id && id !== MS ? find(tree, id, type) : tree;
  if (!n) throw err(404, `Media not found: ${id}`);
  if (!n.kids) throw err(400, `${n.title} cannot be expanded`);
  return { ...strip(n), children: n.kids.map(strip) };
}

/** Any playable item by id, across every tree (for play_media titles / artwork). */
function lookup(entityId, id) {
  for (const t of [sources(), entityId ? safe(() => libraryFor(entityId)) : null, castLibrary(), kodiLibrary(), sonosLibrary(SONOS_IDS[0])]) {
    const n = t && find(t, id);
    if (n) return n;
  }
  return null;
}
const safe = (fn) => {
  try {
    return fn();
  } catch {
    return null;
  }
};

// ---------------------------------------------------------------- entities + services

let ctx;

export function registerMediaMock(shared) {
  ctx = shared;
  const { integrations, add, states } = ctx;
  const has = (id) => states.has(id);
  if (!has("media_player.living_room_tv"))
    add(
      "media_player.living_room_tv",
      "playing",
      {
        friendly_name: "Living Room TV",
        // no device_class "tv": server.mjs tvMock() would take over its services (it expects state "on")
        app_name: "YouTube",
        media_content_type: "video",
        media_title: "Lo-fi beats to relax to",
        media_artist: "Lofi Girl",
        entity_picture: art("cast-now-playing"),
        media_duration: 5400,
        media_position: 1234,
        media_position_updated_at: iso(),
        volume_level: 0.4,
        is_volume_muted: false,
        supported_features: CAST,
      },
      "living_room",
    );
  const sonos = (id, name, area, extra) =>
    !has(id) &&
    add(
      id,
      "playing",
      {
        friendly_name: name,
        device_class: "speaker",
        media_content_type: "music",
        media_title: "Dreams",
        media_artist: "Fleetwood Mac",
        media_album_name: "Rumours",
        entity_picture: art("rumours"),
        media_duration: 257,
        media_position: 64,
        media_position_updated_at: iso(),
        volume_level: 0.3,
        is_volume_muted: false,
        source: "Morning Jazz",
        source_list: FAVORITES,
        group_members: [...SONOS_IDS],
        supported_features: SONOS,
        ...extra,
      },
      area,
    );
  sonos("media_player.kitchen", "Kitchen", "kitchen", {});
  sonos("media_player.living_room", "Living Room", "living_room", { volume_level: 0.22 });
  for (const [k, name] of [
    ["bass", "Kitchen bass"],
    ["treble", "Kitchen treble"],
  ])
    if (!has(`number.kitchen_${k}`)) add(`number.kitchen_${k}`, "0", { friendly_name: name, min: -10, max: 10, step: 1, mode: "slider" }, "kitchen");
  for (const [k, name, on] of [
    ["loudness", "Kitchen loudness", "on"],
    ["night_mode", "Kitchen night sound", "off"],
    ["speech_enhancement", "Kitchen speech enhancement", "off"],
  ])
    if (!has(`switch.kitchen_${k}`)) add(`switch.kitchen_${k}`, on, { friendly_name: name }, "kitchen");
  if (!has("media_player.kodi"))
    add(
      "media_player.kodi",
      "idle",
      { friendly_name: "Kodi", volume_level: 1, is_volume_muted: false, supported_features: KODI },
      "bedroom",
    );
  const integ = (domain, name, description, entry) =>
    !integrations.some((i) => i.domain === domain) &&
    integrations.push({ domain, name, description, kind: "builtin", configured: true, config_schema: null, entries: [{ entry_id: `${domain}1`, domain, title: entry, options: {}, state: "loaded" }] });
  integ("cast", "Google Cast", "Chromecast, Google TV and Cast-enabled speakers.", "Living Room TV");
  integ("sonos", "Sonos", "Sonos speakers: playback, favorites, grouping and EQ.", "Sonos");
  integ("kodi", "Kodi", "Kodi media center: library browsing and playback.", "Kodi (192.168.1.40)");
  integ("jellyfin", "Jellyfin", "Jellyfin media server as a media source (movies, shows, music).", "Jellyfin (jellyfin.local)");
}

const mine = (id) => id === "media_player.living_room_tv" || id === "media_player.kodi" || SONOS_IDS.includes(id);
const attrsOf = (id) => ctx.states.get(id)?.attributes ?? {};
/** Current position (extrapolated while playing). */
function positionNow(s) {
  const a = s.attributes;
  let p = Number(a.media_position ?? 0);
  if (s.state === "playing" && a.media_position_updated_at) p += (Date.now() - Date.parse(a.media_position_updated_at)) / 1000;
  return Math.max(0, Math.min(Number(a.media_duration ?? p), Math.round(p)));
}
/** Players that follow `id` (the Sonos group it coordinates, else itself). */
function followers(id) {
  const g = attrsOf(id).group_members ?? [];
  return g.length > 1 && g[0] === id ? g : [id];
}

function mediaService(service, body) {
  const ids = [].concat(body.entity_id ?? []);
  if (!ids.length) throw err(400, "entity_id is required");
  const changed = new Map();
  const set = (id, state, attrs) => changed.set(id, ctx.setState(id, state, attrs));
  for (const id of ids) {
    const s = ctx.states.get(id);
    if (!s) throw err(400, `Entity ${id} not found`);
    const f = Number(s.attributes.supported_features ?? 0);
    switch (service) {
      case "play_media": {
        if (!(f & F.PLAY_MEDIA)) throw err(400, `${id} does not support play_media`);
        const cid = body.media_content_id ?? body.media?.media_content_id;
        if (!cid) throw err(400, "media_content_id is required");
        const item = lookup(id, cid);
        const attrs = {
          media_content_id: cid,
          media_content_type: body.media_content_type ?? item?.media_content_type ?? "music",
          media_title: item?.title ?? String(cid).split("/").pop(),
          media_artist: undefined,
          media_album_name: undefined,
          entity_picture: item?.thumbnail ?? art("now-playing"),
          media_duration: item?.duration ?? (item?.media_class === "app" ? undefined : 240),
          media_position: 0,
          media_position_updated_at: iso(),
          app_name: item?.media_class === "app" ? item.title : undefined,
          source: FAVORITES.includes(item?.title) ? item.title : undefined,
        };
        for (const m of followers(id)) set(m, "playing", attrs);
        break;
      }
      case "media_seek": {
        if (!(f & F.SEEK)) throw err(400, `${id} does not support seeking`);
        const pos = Number(body.seek_position);
        if (!Number.isFinite(pos) || pos < 0) throw err(400, "seek_position must be a number ≥ 0");
        for (const m of followers(id)) set(m, ctx.states.get(m).state, { media_position: pos, media_position_updated_at: iso() });
        break;
      }
      case "media_play":
      case "media_pause":
      case "media_play_pause":
      case "media_stop": {
        const next = service === "media_stop" ? "idle" : service === "media_play" ? "playing" : service === "media_pause" ? "paused" : s.state === "playing" ? "paused" : "playing";
        for (const m of followers(id)) {
          const ms = ctx.states.get(m);
          set(m, next, { media_position: service === "media_stop" ? 0 : positionNow(ms), media_position_updated_at: iso() });
        }
        break;
      }
      case "join": {
        if (!(f & F.GROUPING)) throw err(400, `${id} does not support grouping`);
        const add = [].concat(body.group_members ?? []);
        if (!add.length) throw err(400, "group_members is required");
        for (const m of add) {
          if (!(Number(attrsOf(m).supported_features ?? 0) & F.GROUPING)) throw err(400, `${m} cannot be grouped with ${id}`);
          // Leave its previous group first.
          const old = (attrsOf(m).group_members ?? []).filter((x) => x !== m);
          if (old.length) for (const o of old) set(o, ctx.states.get(o).state, { group_members: old.length > 1 ? old : [o] });
        }
        const cur = attrsOf(id).group_members?.length ? attrsOf(id).group_members : [id];
        const group = [...new Set([...cur, ...add])];
        const a = attrsOf(id);
        const media = Object.fromEntries(
          ["media_content_id", "media_content_type", "media_title", "media_artist", "media_album_name", "entity_picture", "media_duration", "media_position", "media_position_updated_at", "source"].map((k) => [k, a[k]]),
        );
        for (const m of group) set(m, m === id ? s.state : s.state, m === id ? { group_members: group } : { group_members: group, ...media });
        break;
      }
      case "unjoin": {
        const g = attrsOf(id).group_members ?? [];
        if (g.length <= 1) break;
        const rest = g.filter((x) => x !== id);
        for (const m of rest) set(m, ctx.states.get(m).state, { group_members: rest.length > 1 ? rest : [m] });
        set(id, "idle", { group_members: [id], media_position: 0 });
        break;
      }
      default:
        return null;
    }
  }
  return { changed_states: [...changed.values()], response: null };
}

/** HTTP hook: true when handled. */
export async function mediaHttp({ seg, method, body, user, res, url }) {
  if (!user) return false;
  try {
    if (seg[0] === "media_source" && seg[1] === "browse" && method === "GET") {
      const q = url?.searchParams;
      return json(res, 200, browse(q?.get("entity_id") || "", q?.get("media_content_id") || "", q?.get("media_content_type") || "")), true;
    }
    if (seg[0] === "services" && seg[1] === "media_player" && method === "POST") {
      const ids = [].concat(body?.entity_id ?? []);
      if (!ids.length || !ids.every(mine)) return false;
      const out = mediaService(seg[2], body ?? {});
      if (!out) return false;
      return json(res, 200, out), true;
    }
  } catch (e) {
    return fail(res, e.status ?? 500, e.message, e.status === 404 ? "not_found" : "service_error"), true;
  }
  return false;
}
