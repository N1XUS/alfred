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

## Hub
- Storage `zones/<id>`; id = slug of the name (unique, never `home`). `zone.<slug>` entity (registry unique id = zone id), state = persons inside, attributes `latitude`, `longitude`, `radius`, `passive`, `icon`, `editable`, `id`.
- REST (admin): `GET/POST /api/zones`, `PUT/DELETE /api/zones/{id}`; `PATCH /api/config` `home_radius` / `map_tiles` (docs/api.md).
- `zone::sync` republishes `zone.home` + stored zones on change, core config change and person changes.
- `device_tracker.see` with GPS: state = smallest non-passive zone containing the fix (`home`, zone name, `not_home`).

## Code
- Math (pure, tested): `ui/src/lib/mapGeo.ts` (projections, pan / zoom, fit, tiles, scale bar, grid, drag / radius); `ui/src/lib/mapItems.ts` (states → zones / people).
- UI: `ui/src/components/map/MapView.tsx` (map widget), `LiveMap.tsx` (live data), `ui/src/pages/Map.tsx`, `ui/src/pages/settings/Zones.tsx`, `MapCard` in `DashboardCards.tsx`.
- Hub: `crates/alfred/src/integrations/zone.rs`, `crates/alfred/src/api/zones.rs`, tests `api/tests/zones.rs`.
