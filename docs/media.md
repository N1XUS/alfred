# Media: Cast, Sonos, DLNA, Kodi, Jellyfin, Plex, Spotify, Apple TV, media browser

Local protocols only (except Spotify Web API / plex.tv PIN login). All players are `media_player` entities with HA-shaped attributes; everything is also reachable through services (and so through the assistant / MCP tools).

- Code: `crates/alfred/src/integrations/`
  - `media_source.rs`: BrowseMedia model, provider registry, local + TTS sources, `resolve()` → LAN URL, art proxy
  - `upnp/`: XML, SOAP, device description, DIDL-Lite, GENA (subscribe / renew / unsubscribe + hub callback), `Renderer` (AVTransport / RenderingControl), `PlayerState`
  - `cast/` (`proto.rs` = CASTV2), `sonos/` (`topology.rs`), `dlna_dmr/`, `dlna_dms/`, `kodi/`, `jellyfin/`, `plex/`, `spotify/`, `apple_tv/`
  - `api/media.rs`: HTTP routes
- Common behaviour:
  - Config flow per device; discovery prefills options
  - Reconnect with backoff (2 s → 30 s), one info log per outage
  - Device in the registry (manufacturer / model / stable identifier)
  - Live render data for the 3D home / glance UI, on every player: `playing` (bool), `entity_picture` (artwork, LAN art proxied), `app_id` / `app_name` (Cast, webOS), `media_title` / `media_artist`, `device_class: speaker` for UPnP / Sonos
- Feature bits (`supported_features`): HA values (`core/features.rs`)

## HTTP API

- `GET /api/media_source/browse?entity_id=&media_content_id=&media_content_type=`: HA `BrowseMedia` JSON (`title, media_class, media_content_id, media_content_type, can_play, can_expand, thumbnail, children, children_media_class, not_shown`)
  - No entity: media-source root (`media-source://`) → providers
  - Entity with `BROWSE_MEDIA`: the player's own tree (`media_player.browse_media`); root gets a "Media sources" child when the player can `PLAY_MEDIA`
  - Entity with only `PLAY_MEDIA`: media sources
- `GET /api/media_source/local_file/{token}/{name}`: token-signed, expiring file URL (Range supported) — what players fetch
- `GET /api/media_source/proxy/{token}`: artwork proxy (LAN-only art / art needing auth headers)
- `NOTIFY /api/upnp/notify/{token}`: GENA callback (token per subscription, SID checked, 412 otherwise); unknown tokens refused before the body is read; body ≤ 256 KiB (413)
- `GET /api/spotify/callback`: alias of `/api/oauth2/callback` (Spotify apps registered before the generic OAuth2 flow)
- Service `media_player.browse_media` returns the same JSON (service response)

## Media sources

- Ids: `media-source://<provider>/<path>`
- `media_source/local`: folder `<data dir>/media` (config entry option `folder`: `media` or a folder inside it; anything else, links included, falls back to `media`); only audio, video and image files → token URLs
- `tts`: TTS cache (newest first) → `/api/tts_proxy/…`
- `dlna_dms/<server>`, `jellyfin/<server>`, `plex/<server>`: registered by those entries, dropped on unload
- `resolve()`: media-source id / http URL → URL reachable from the target player (hub LAN address chosen toward the player IP)
- `tts.speak` → `media_player.play_media` with `media-source://tts/<key>` → works on Cast, Sonos, DLNA renderers, Kodi

## Google Cast (`cast`)

- CASTV2: TLS to port 8009 (self-signed cert accepted), protobuf `CastMessage`, 4-byte length framing
- Namespaces: connection (receiver + app transport), heartbeat (PING every 5 s, 30 s silence = reconnect), receiver, media, multizone
- States: `off` (idle screen / no app), `on` (app without media), `idle` / `playing` / `paused`, `unavailable` (unreachable)
- Services: volume set / step / mute, play / pause / play_pause / stop / seek, next / previous (`QUEUE_UPDATE jump`), `turn_on` (launches Default Media Receiver), `turn_off` (stops app)
- `play_media`:
  - URL / media-source id → Default Media Receiver `LOAD` (title, artwork, MIME)
  - `media_content_type: app` → launch app id (e.g. `233637DE` = YouTube)
- Attributes: `app_id`, `app_name`, metadata (title, artist, album, series / season / episode), `entity_picture`, position, `cast_type` (`cast` / `audio` / `group`), `cast_group_members`
- Cast groups: own entry per group (own port from discovery, `md = Google Cast Group`); members from multizone status
- Discovery: mDNS `_googlecast._tcp` (TXT `fn` name, `md` model, `id` uuid)
- Not done: app-specific namespaces (YouTube / Netflix control), queue editing, Cast-group volume per member

## Sonos (`sonos`)

- UPnP/SOAP on port 1400: AVTransport, RenderingControl, ZoneGroupTopology, ContentDirectory
- GENA subscriptions on AVT / RC / ZGT (renewed, unsubscribed on unload); polling fallback when the hub can't be reached for callbacks
- Groups: state from the coordinator; `group_members` (coordinator first); `media_player.join` / `unjoin`
- Sources: favorites (`source_list`), line-in / TV; playlists + library via `browse_media`
- `play_media`: URLs / media-source ids, favorites, playlists (`SQ:`), library containers (queue)
- Announcements (`announce: true`, `tts.speak`): snapshot → play → restore (URI, position, volume, group), in the background; `extra.volume` optional
- Entities: `number` bass / treble (-10…10), `switch` loudness; soundbars: `switch` night mode, speech enhancement
- Discovery: SSDP `ZonePlayer:1`, mDNS `_sonos._tcp`

## DLNA renderer (`dlna_dmr`)

- Option `location` (device description URL); identity (UDN, name, model) persisted → loads offline as `off`
- AVTransport + RenderingControl; GENA `LastChange` events, polling fallback (10 s)
- `play_media`: resolve → `SetAVTransportURI` with DIDL-Lite metadata → `Play` (stops first if playing)
- Services: transport, seek, volume set / step / mute
- Discovery: SSDP `MediaRenderer:1` (TVs, receivers, Kodi, BubbleUPnP…). LG / Samsung TVs expose one: best target for TTS on a TV

## DLNA media server (`dlna_dms`)

- ContentDirectory `Browse` → media source `dlna_dms/<server name slug>`; object ids url-encoded in the path
- Containers → folders, items → playable (MIME as content type), artwork proxied
- Resolve: `BrowseMetadata` → first `<res>` URL (server's own LAN URL)
- No entities; device in the registry
- Discovery: SSDP `MediaServer:1` (minidlna, NAS, Plex / Jellyfin DLNA)

## Kodi (`kodi`)

- JSON-RPC over WebSocket 9090, HTTP 8080 fallback (basic auth); notifications drive state
- Transport, volume, shuffle / repeat, seek, `play_media` (library ids, URLs, media sources), configurable `turn_off_action`
- `browse_media`: movies, TV shows → seasons → episodes, music artists → albums → songs
- Service `kodi.call_method` (raw JSON-RPC, returns result)

## Jellyfin (`jellyfin`) / Plex (`plex`)

- Jellyfin: API key; Plex: token or plex.tv PIN login (notification link)
- Sessions → `media_player` per client (created on the fly); remote control where the client allows it
- Libraries → media source + `browse_media`; library counts → sensors
- Artwork / stream URLs keep tokens on the hub (proxied)
- Limitation: session entities stay in the registry after the entry is deleted

## Spotify (`spotify`)

- Web API; sign-in through the generic OAuth2 flow (Connect / Reconnect, PKCE) with the user's own Spotify app as application credentials (client id; no secret needed); tokens in the OAuth2 token store, rotated refresh tokens persisted
- Redirect URI: `/api/oauth2/callback` or the alias `/api/spotify/callback` (Spotify accepts https or loopback IPs only), or paste the redirect URL
- Links from the former Spotify-only flow (refresh token + client id in the entry options) migrate on load: token pinned to its client id, client id becomes the application credentials when none are stored; no re-linking
- Player: Connect devices as `source_list`, transport, seek, volume, shuffle / repeat, `play_media` (spotify URIs, open.spotify.com links, `enqueue`)
- `browse_media`: playlists, liked songs, saved albums, recently played, top artists / tracks
- `media_player.search_media` (HA 2025, `SEARCH_MEDIA` feature): `/v1/search`, `market=from_token`
  - Fields: `search_query`; `media_content_type` and / or `media_filter_classes` (music = track+artist+album+playlist; track, artist, album, playlist, podcast → show, episode, audiobook; default music); `limit` per type (default 5, max 10: Development Mode apps)
  - Response `{entity_id: {result: [{title, media_content_id (spotify: URI), media_content_type, media_class, thumbnail, can_play, can_expand}], result_media_class}}`; `call_service` (UI, REST, assistant, MCP) returns it as `response`
  - UI: media browser search box when the browsed player has `SEARCH_MEDIA`; results open as a breadcrumb node
- `spotify.play_on`: `device` (Connect device name / id, an Alfred media_player entity id / name / alias, or a room) + optional `media_content_id`, `volume_level`, `shuffle`; `entity_id` = Spotify player (optional with one account)
  - Resolution order: device id → exact name (case / punctuation ignored) → whole-word containment ("Kitchen" → "Kitchen Speaker"); names tried: asked name, then the matching Alfred player's names / aliases / device name / room, or a room's players then the room name; first name with a single fitting device wins; several → error listing them
  - Requests: transfer (`PUT /v1/me/player`, play false; skipped when already active) → volume (before playback; retried after play if the waking device refused) → `PUT /v1/me/player/play?device_id=` → shuffle
  - Not visible: "'X' is off or not available to Spotify Connect; visible devices: …"
  - Targeting only a non-Spotify player is refused (permission gate checks the target); with the Spotify player targeted too, the other player names the speaker
- `spotify.get_queue` (`limit` 1–50, default 10) → `{entity_id: {currently_playing, queue: [{title, artist, album, media_content_id, media_content_type, duration, thumbnail}]}}`; `spotify.skip` (`count` 1–20)
- `spotify.like` / `spotify.unlike`: `media_content_id` or the current `item` (track default, album, playlist = playing context); tracks / albums / episodes / shows / audiobooks → `PUT|DELETE /v1/me/<type>s?ids=`, playlists → `/v1/playlists/<id>/followers`
- Scenes: a `media_player` entry `{state: playing, media_content_id, source?, volume_level?}` replays as select_source → volume_set → play_media (any player; Spotify source = Connect device)
- Assistant / MCP guidance (`media_source::ASSISTANT_GUIDANCE`, system prompt + MCP server instructions): search before playing, never invent `spotify:` URIs; moods → lights + fitting playlist at 20–30 % on the room's speaker, then offer `save_scene`
- Scopes: playback-state / modify-playback / currently-playing / playlist-read-private + collaborative / library-read / recently-played / top-read / private, plus `user-library-modify`, `playlist-modify-public`, `playlist-modify-private` (library + follow)
  - Links made before these scopes keep working; only a request refused with 403 "Insufficient client scope" marks the entry `reauth_required` (notification `notify.oauth_scope.message`, Reconnect); never forced up front
- Not used (unavailable to new developer apps since 2024-11): recommendations, audio-features / analysis, related-artists, featured / category playlists
- Polling unchanged (5 s playing / 30 s idle, devices every 4th poll); 429 Retry-After honoured
- Limitations:
  - Playback control needs Premium (browsing, search, queue read and library work on Free; play_on / skip need Premium)
  - The exact redirect URI must be registered in the Spotify app
  - Development Mode apps only work for users on the app's allowlist
  - No `volume_up` / `volume_down`

## Apple TV (`apple_tv`) — discovery only

Alfred finds Apple TVs via mDNS (`_airplay._tcp` / `_companion-link._tcp` with an Apple TV model, legacy `_mediaremotetv._tcp`) and registers each as a device with a `media_player` that stays `unavailable`; its `unsupported_reason` attribute explains why. Alfred never sends anything to the Apple TV: no pairing, no playback state, no remote, no power control. Control needs, in order:

1. HAP-style pair-setup with the on-screen PIN (SRP-6a + Ed25519, primitives already used by the HomeKit bridge) and pair-verify (X25519 + ChaCha20-Poly1305) over the Companion link
2. The Companion protocol (OPACK messages; codec and framing already in the tree and unit-tested) for apps, HID keys, power and volume
3. For now-playing metadata and playback: MRP protobuf messages over an encrypted AirPlay 2 RTSP tunnel

Steps 1–2 are a medium-sized project; step 3 is larger. Apple TV models released after AppleTV14,1 must be added to the discovery list.

## TV extras (`webostv`, `samsungtv`)

- webOS:
  - `notify.<tv name slug>`: toast (HA notify platform); `webostv.notify` still works
  - `browse_media`: Apps, Channels → play via `play_media` (`app` / `channel`)
  - `play_media` with `music` / `video` / MIME / media-source id: resolved URL opened in the TV's web browser (best effort; SSAP has no media-player API). For TTS use the TV's DLNA renderer (`dlna_dmr`) — plays without leaving the current app
- Samsung Tizen: no notify (the local remote API has no toast / notification call); TTS via the TV's DLNA renderer

## UI

- No media page. Media widget "Browse" chip → bottom sheet with the media browser (target = that player)
- Everything else (grouping, sources, announcements) via the assistant / services

## Tests

- Fixtures: CASTV2 frame + statuses, SOAP responses / faults, device descriptions, DIDL-Lite, GENA NOTIFY bodies, Sonos topology / favorites, Kodi / Jellyfin / Plex / Spotify JSON
- Fake-device e2e: TLS Cast device, UPnP devices (SOAP + SUBSCRIBE + NOTIFY) for Sonos / DLNA DMR / DMS, Kodi WS, Jellyfin / Plex / Spotify HTTP fakes, webOS fake TV
- `cargo test -p alfred --lib -- cast sonos dlna upnp media_source kodi jellyfin plex spotify apple_tv webostv`
