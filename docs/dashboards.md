# Dashboard layouts and raw config

Layouts (HA parity), stack cards, raw (YAML) config editor. Shape: docs/api.md "Dashboard"; custom cards: docs/custom-cards.md.

## View types

- `type` per view (HA names): `masonry` (default, unset = current behaviour: cards flow in order) · `sections` · `panel` (first card, full width: maps, cameras). HA `panel: true` = `panel`; HA `sidebar` / `custom:` views render as masonry.
- Switching layout in the editor keeps every card: to `sections` the view's cards become the first section; back to masonry / panel the sections' cards append to `cards` (`sections`, `max_columns` dropped).

## Sections view

- `{type: "sections", max_columns?: 1-10 (default 4), sections: [Section], cards?}`; `Section = {type?: "grid", cards: [Card], column_span?: 1-10 (default 1), visibility?}`.
- Section = 12-column grid; start it with a `heading` card (the editor's "Add section" does).
- Card size: `grid_options = {columns?: 1-12 | "full", rows?: 1-12 | "auto"}` (HA semantics: steps of 3 = quarter, 6 = half; rows ≈ 3.5 rem each). Default width: `widget` / `kpi` half, others full.
- Responsive: sections side by side = as many as fit at ≥ 320 px each, at most `max_columns`; section `column_span` clamps to that. Sections narrower than 420 px widen quarter / third cards to half. Measured with a ResizeObserver; cards are container-query roots.
- View `cards` in a sections view (older saves / HA) render first as one extra section.
- Editor (`DashboardEditor.tsx`): layout + "Sections side by side" pickers; per section: name (first heading), width (columns spanned), move up / down, remove (asks when it has cards), "Add card"; per card: width picker (default / quarter / third / half / two thirds / three quarters / full), "Move to section" picker, up / down / edit / remove. All buttons / selects, keyboard reachable; rows keep identity (focus) across reorders.

## Stack cards

- `vertical-stack {cards}` · `horizontal-stack {cards}` (side by side; stacks vertically in narrow containers) · `grid {cards, columns? = 3, square? = true}` (HA `grid` card).
- Card editor: type picker offers them; form = grid options + child list (add / reorder / edit / remove); a child opens the same card editor nested (no "Change with Alfred" there). Stacks offered while depth < 8.
- Widget / KPI children render one by one (no shared tile grid).

## Validation (hub, `core/dashboards.rs`)

- Used by `PUT /api/dashboards/:id`, raw config and `save_dashboard`.
- Checked: view `type` (masonry / sections / panel / sidebar / `custom:*`), `max_columns`, `sections` (list of objects, `column_span`), card `type` text, `custom:` element names, `grid_options` bounds, stack cards need a `cards` list, `grid.columns` 1-12, `grid.square` boolean, nesting ≤ 8 (`cards` and HA `conditional.card`).
- Unknown card types accepted: the UI shows "Unsupported card type" (pasted HA dashboards load).
- Errors = hub messages `dashboards.invalid.*` with `path` param = the bad value: `views[1].sections[0].cards[2]: "custom:Bad" is not a custom card type …`.

## Raw config editor

- Overview header "Raw config" (admins, stored dashboard selected) → modal with the dashboard as YAML; Save / Cancel.
- `GET /api/dashboards/:id/raw` → `{id, yaml}` (keys ordered: id, type, title … then badges / visibility / cards / sections / views).
- `PUT /api/dashboards/:id/raw {yaml}`: YAML or JSON (anchors, `<<` merges applied); HA shapes mapped (`panel: true`); `id` from the URL; missing `title` / `icon` kept from the stored dashboard (else id). 400 → `{error, message, i18n?, path?, line?, column?}`.
- UI: error inline (`role="alert"`, field `aria-invalid`) with its line: YAML syntax → parser line; config error → `path` looked up in the text (`lib/rawConfig.ts`, block style; JSON / flow text → no line, path still in the message); "Go to line" selects it. Tab inserts two spaces. Unsaved text: closing (Cancel, Escape, ×) asks; page unload warns.
- No YAML library in the UI (bundle unchanged): the hub (serde_yaml, already a dependency) converts.
- Mock hub (`ui/mock/server.mjs`): raw endpoints serve / accept JSON only.

## AI / MCP

- `save_dashboard` description covers view types, sections, `grid_options`, stack cards; `add_cards` on a sections view appends to its last section (creates one when none).
