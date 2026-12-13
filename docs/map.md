# Map panel and zone editor

Goal fit: "a home that runs itself, privately" → the map works without any map service.

## Map panel (`#/map`, nav: Advanced › Views › Map)
- Shows: home, zones (`zone.*` circles, true metres), people (`person.*`) and device trackers with GPS (marker + `gps_accuracy` circle).
- Tracker followed by a visible person → drawn as the person only. Trackers without GPS: not drawn (listed only if a person has no GPS).
- Side list: everyone, where (at home / away / zone name), accuracy, last seen (`last_updated`); click → entity dialog. Markers and zone labels → entity dialog too.
- Live: states from the WS stream; the hub already filters them per role / scope (no extra endpoint, nothing beyond what `/api/states` gives that user).
- No coordinates printed anywhere for non-admins; editor (admin) only.
- Controls: drag / one-finger pan, pinch, wheel, `+` `−` buttons, keyboard on the focused map (arrows pan, `+` / `−` zoom, `0` fit), fit button. Scale bar (metric / imperial from `unit_system`).
- Dashboard card `map` `{entities?, zones? = true, title?}` (card picker + AI `save_dashboard`).

## Privacy: projection and tiles
- Default: no tiles. Local equirectangular projection around home, metric grid; drawn entirely in the browser. No outline data bundled (zero extra bytes).
- Admin option: Settings › Zones › Street map (`map_tiles` in core config, **off by default**).
  - `url`: https `{z}/{x}/{y}` template, default `https://tile.openstreetmap.org/{z}/{x}/{y}.png`; `attribution` required while on (default "© OpenStreetMap contributors", linked to osm.org/copyright for OSM).
  - Tiles fetched by the browser straight from the tile server, never proxied by the hub. The tile server sees the viewed area + viewer IP: stated in the setting and under the map.
  - OSM tile policy: only on-screen tiles at the nearest whole zoom (cap z19, scaled beyond), no prefetch / bulk download, attribution shown.
  - When on, everything (zones, markers) uses Web Mercator so it lines up with tiles. Same zoom scale in both modes.
- Validation (hub): https only, must contain `{z}` `{x}` `{y}`, no quotes / spaces / `<>`, ≤ 500 chars.

## Zone editor (Settings › Zones, admin)
- Add zone → click the map at its center → name, radius, icon, passive.
- Drag a zone label to move; drag the edge dot to resize (whole metres, 1–100 000 m). Keyboard: focus label → arrows move (10 px, Shift 50 px); focus edge dot → arrows / `+` `−` resize ±5 %.
- Changes save at once (optimistic, reverted with a toast on error).
- Home: radius only (`home_radius`, core config); location stays in Settings › General.
- Passive zone: never a tracker's state; automations can still use it (zone triggers / conditions use GPS + radius).
- Placing mode banner: "Enter address or coordinates" opens the new-zone dialog at home, ready for Find place.

## Find place (zone dialog: new zone + edit)
- Picked point → zone center (saved with the dialog; "Center: lat, lon" line), map moves + zooms there, empty name prefilled from a search result's short name.
- Paste location (always on, parsed in the browser, nothing sent; `ui/src/lib/placeInput.ts`, tests `placeInput.test.ts`):
  - coordinates: `44.71, 26.08`, `44.71 26.08`, `;` `/` separators, brackets; decimal commas when unambiguous (`44,71 26,08`, `44,71, 26,08`; `44,71,26,08` refused); `N/S/E/W` prefix or suffix (lon-first swapped when named); DMS / DM `44°42'36"N 26°04'48"E`, `44°42.6'N`, `44 42 36 N 26 4 48 E` (unicode primes ok).
  - links: Google Maps (`!3d…!4d…` pin first, then `q` / `query` / `ll` / `sll` / `center` / `daddr` / `destination`, `/@lat,lon,zoomz`, `/place/<coords>/`, `/search/<coords>`), OpenStreetMap (`mlat`+`mlon`, `#map=z/lat/lon`), Apple Maps (`ll`, `q`, `coordinate`), Bing (`cp=lat~lon`), `geo:lat,lon[;u=][?z=|?q=lat,lon(label)]`.
  - zoom from the link (1–22) else 16.
  - short links (maps.app.goo.gl, goo.gl, g.co, osm.org/go, maps.apple, *.page.link, bit.ly…): never fetched → hint to open it and copy the full URL or coordinates. Map links without coordinates → hint to drop a pin. Out-of-range lat/lon → error, never clamped.
- Address search (opt-in, admin): search box disabled while off, with a link to Settings › Zones › Address search; paste keeps working.
  - Search on Enter or after a 600 ms pause, min 3 chars; results = Rivet `ListBox` (Tab in, arrows, Enter); attribution "© OpenStreetMap contributors" shown while on.

## Address search (`geocoding` in core config, **off by default**)
- Settings › Zones › Address search: switch + server URL (`#/settings/zones/address-search`). Separate from `map_tiles`: different data flow (hub → server vs browser → tile server), different privacy text.
- `geocoding: {enabled: false, url: "https://nominatim.openstreetmap.org"}`; URL: http(s), host required, no credentials / query / fragment, ≤ 300 chars, trailing `/` trimmed. Self-hosted Nominatim (LAN http ok) needs `allow_local: true` (switch "Allow local network addresses"; SSRF guard, docs/security.md); saved local URLs were migrated on.
- Hub `GET /api/geocode?q=…&lang=…` (admin; `crates/alfred/src/geocode.rs`): proxies `GET <url>/search?q=&format=jsonv2&limit=5&accept-language=<lang>`; `lang` = UI locale (else the caller's resolved language).
- Privacy: only the query text + language; User-Agent `Alfred-hub/<version>` (no contact, user, home info); no `viewbox` / home bias; no cookies / auth; no redirects followed.
- Usage policy: ≤ 1 request/s per server (callers queue up to 2 s, else 429 + `Retry-After`); LRU cache 100 entries × 24 h keyed by (server, language, normalized query); 8 s timeout; query 3–200 chars; answer ≤ 512 KB.
- Response `{results: [{name, display_name, lat, lon, kind?, bbox?: [s, w, n, e]}]}`; name = Nominatim `name` else first part of `display_name`.
- Errors (`i18n` hub keys `geocode.error.*`): off 403, bad query 400, busy 429, timeout / unreachable / HTTP error / unreadable answer / bad URL 502.
- AI / MCP (admin): `find_place {query, language?}` (same opt-in; when off the error says how to enable it or to give coordinates), `save_zone {id?, name, latitude+longitude | address, radius?, icon?, passive?}` (address = first match; undoable via `undo_change`).

## Hub
- Storage `zones/<id>`; id = slug of the name (unique, never `home`). `zone.<slug>` entity (registry unique id = zone id), state = persons inside, attributes `latitude`, `longitude`, `radius`, `passive`, `icon`, `editable`, `id`.
- REST (admin): `GET/POST /api/zones`, `PUT/DELETE /api/zones/{id}`, `GET /api/geocode`; `PATCH /api/config` `home_radius` / `map_tiles` / `geocoding` (docs/api.md).
- `zone::sync` republishes `zone.home` + stored zones on change, core config change and person changes.
- `device_tracker.see` with GPS: state = smallest non-passive zone containing the fix (`home`, zone name, `not_home`).

## Code
- Math (pure, tested): `ui/src/lib/mapGeo.ts` (projections, pan / zoom, fit, tiles, scale bar, grid, drag / radius); `ui/src/lib/mapItems.ts` (states → zones / people).
- Find place: `ui/src/lib/placeInput.ts` (parser), `ui/src/components/map/PlaceFinder.tsx`; hub `crates/alfred/src/geocode.rs` (tests against a fake Nominatim on 127.0.0.1), `ai/tools/places.rs`.
- UI: `ui/src/components/map/MapView.tsx` (map widget, `focus` prop), `LiveMap.tsx` (live data), `ui/src/pages/Map.tsx`, `ui/src/pages/settings/Zones.tsx`, `MapCard` in `DashboardCards.tsx`.
- Hub: `crates/alfred/src/integrations/zone.rs`, `crates/alfred/src/api/zones.rs`, tests `api/tests/zones.rs`.
