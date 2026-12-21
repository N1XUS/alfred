# HA-style dashboard cards

Six Home Assistant card types with HA config keys, so HA configs paste in (JSON tab or `save_dashboard`). Picker: card editor → Card type. Other card types: docs/api.md "Dashboard".

## Cards

- `history-graph` `{entities, hours_to_show? = 24 (1–720), title?}`
  - Numeric entities (number state or `unit_of_measurement`) first, as line charts; others as coloured state timelines (`HistoryChart`).
  - `entities`: ids or `{entity, name?, icon?}`.
- `logbook` `{entities?, target? {entity_id?, area_id?, device_id?}, hours_to_show? = 24 (≤ 168), max_items? = 10 (≤ 100), title?}`
  - `GET /api/logbook` (scoped by the hub to the viewer); no filter = everything. Area / device match through the entity registry.
  - Tap a row → entity dialog. Refreshes every 60 s.
- `glance` `{entities: [id | {entity, name?, icon?, tap_action?}], columns? (1–12; default one per entity, ≤ 5), show_name? / show_icon? / show_state? = true, tap_action?}`
  - Tap = more-info; card or row `tap_action: {action: "toggle"}` toggles (editor switch).
- `picture-elements` `{image | camera_image | image_entity, elements: […], title?}`
  - Background: `camera_image` (camera snapshot via the hub's signed `entity_picture`, refreshes every 10 s), `image_entity` (an `image.*` entity's picture), or `image`: a hub path (`/api/…`) or an http(s) URL.
  - Elements, centred on `style.left` / `style.top` in % (0–100): `state-badge`, `state-icon`, `state-label` (`prefix?`, `suffix?`) need `entity`; `icon` needs `icon` (mdi / lucide name); `image` needs `image`, `camera_image` or `entity`.
  - Extra `style` keys kept: `width`, `height`, `color`, `opacity`, `font-size` (plain values only; no `url(…)`).
  - `tap_action`: `more-info` (default with an entity), `toggle`, `perform-action` / `call-service` (`perform_action` / `service` = `domain.service`, `data` / `service_data` + `target` merged), `none` (default for `icon` / `image` without entity).
  - Elements whose entity the viewer may not see are left out.
  - Editor: background source + elements list (kind, entity / icon / service, left / top %), preview with numbered markers: drag, or focus + arrow keys (Shift = 10 %).
- `media-control` `{entity: media_player.*}`: the `media_player.full` widget (artwork, title, transport, volume, source), large.
- `iframe` `{url, aspect_ratio? = "50%", title?}`
  - `aspect_ratio`: `"75%"` (height in % of width), `"16:9"` / `"16x9"`, `"1.78"` (= 1.78:1); clamped 10–300 %.

## Security

- Only admins save dashboards (`PUT /api/dashboards/:id` and AI / MCP `save_dashboard` are admin-only); viewers cannot set URLs.
- URLs (`iframe.url`, `picture-elements` `image`): absolute `http(s)://host…` or a hub path `/…`; refused: `javascript:`, `data:`, `file:`, protocol-relative `//host`, spaces / quotes / control characters, > 2048 chars. Checked on save (hub) and again before rendering (UI), so older or hand-edited saves cannot reach an unsafe URL.
- iframe: `sandbox` always; a page on Alfred's own origin gets `allow-scripts allow-forms allow-popups` but never `allow-same-origin` (with both it could lift its sandbox and act with the viewer's session); other origins also get `allow-same-origin allow-popups-to-escape-sandbox` (their own origin only). `referrerpolicy="no-referrer"`, `loading="lazy"`.
- CSP (docs/security.md › HTTP headers): `frame-src 'self' https: http:` and `img-src … https: http:`, since cards point at whatever LAN or web origin the admin configured; the frame sandbox above is what limits a framed page. `frame-ancestors 'self'` keeps cards on the hub's own pages working.
- External pictures (`image: https://…`) are fetched by each viewer's browser (no referrer): prefer hub paths, `camera_image` or `image_entity` for privacy.
- Hub-path pictures that need auth (`/api/image_proxy/…`) work only with a token in the URL: use `image_entity` / `camera_image` instead (signed URLs from the entity).

## Validation (hub)

- `crates/alfred/src/core/dashboards.rs` `check_ha_card`: required keys, number bounds, booleans, entity domains (`camera_image` = `camera.*`, `image_entity` = `image.*`, `media-control.entity` = `media_player.*`), element types, `style.left/top` 0–100 %, tap actions, URL schemes. Nested `cards` (stacks) are checked too.
- Unknown keys stay (HA extras ride along).

## Code

- UI: `ui/src/components/dashboard/haCards.ts` (pure helpers, `haCards.test.ts`), `HaCards.tsx` (history-graph, logbook, glance, media-control, iframe), `PictureElementsCard.tsx` (card + editor), `HaCardForms.tsx` (card editor forms), `CardModal.tsx` (picker), `pages/Overview.tsx` (lazy chunk).
- AI / MCP: `save_dashboard` description lists the card shapes (`crates/alfred/src/ai/tools/mod.rs`).
- Strings: `dashboards.ha_card.*`, `dashboards.card_modal.type(_hint).<type>`.
