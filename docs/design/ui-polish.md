# UI polish round — design (Tier 2 "daily polish")

Status: draft 2026-12-10 · scope: roadmap Tier 2 Dashboards / Panels / i18n · no code yet.
Constraint: product direction "AI-first" (roadmap.md): glance UI, agent + MCP do config, complex pages stay under Advanced, every feature = backend + AI/MCP tools + ≤1 glance card. Don't clone HA.

## 0. Baseline (what exists, 2026-12-10)

- Shell (`components/Shell.tsx`): sidebar = Home, New chat, Rooms, Recent chats, collapsed **Advanced** (Views / Automation / Devices groups), account menu (theme, Settings, Sign out). Top bar = page title + connection hint. Hash router (`router.ts`), pages lazy in `pages/index.tsx`.
- Home = 3D house + status line + glass cards (heating, lights, openings, alerts, hub health/repairs, ideas, brief) + composer. Approvals = app-wide `McpConfirmations` card.
- Dashboards (`Overview.tsx` + `DashboardEditor.tsx`, under Advanced): card types `tile | widget | entities | area | sensor_graph | statistics | energy | markdown`; widget registry (`widgets/registry.ts`, ~40 widgets incl. `calendar.agenda`, `camera.live`, `weather.forecast`). Unknown card fields preserved. AI tools `save_dashboard / list_dashboards / delete_dashboard`.
- Rivet UI kit has ready parts we're not using yet: `command` (⌘K palette), `scheduler` (month/week/day, locale-aware), `timeline`, `kpi`, `widget`, `code-block`, `sheet`, `trend-chip`, `item-card`, `badge`/`chip`. cdk has `i18n-provider`, `i18n/date-formatter`, `list-formatter`. **`@rivetjs/i18n` is not installed** (only `rivet({ locales: ["en-US"] })` in vite.config).
- In-flight refactor (other agent): `useLoad/Loaded`, `FormDialog`, `EntityField`, JSON mode, `SecretReveal`, live-data helpers, `StatusChip`, Settings/Voice/AutomationEditor split. → All work below **starts after it lands** and should reuse those primitives (dev tools = JSON mode + EntityField; inbox rows = StatusChip; every new page = useLoad/Loaded).

### Backend endpoints vs. needs

| Feature | Exists | Missing |
|---|---|---|
| Notifications inbox | `hub.notify()` fires `persistent_notification` **event** only (logbook row); `notify.persistent_notification` / `notify.alfred_ui` services; `/api/repairs`(+fix/ignore); MCP confirmations API; `/api/brief` (+undo/keep/pause); ideas (`/api/ai/insights`) | Notification **store** (id, created, read, dismissed, source, link), `GET/POST /api/notifications`, `…/{id}/dismiss`, `…/read_all`, `notifications_updated` event, `persistent_notification.create/dismiss` services (HA names), AI tool `list_notifications / dismiss_notification`. Note: UI `metrics.ts` counts `persistent_notification.*` entities — none are ever created → dead path today |
| Global search | client stores: entities, areas, devices, automations/scripts/scenes lists, conversations; `list_*` AI tools | Nothing required for v1 (client-side index). v2: `GET /api/search?q=` (automation bodies, logbook, settings keys, plugin registry) |
| Calendar panel | `calendar.get_events` (duration / start+end), create/update/delete_event services, local/ICS/CalDAV/Google | Optional: `get_events` over **many** entities in one call (verify; else N calls), color per calendar attr |
| Developer tools | `/api/states` (GET/POST), `/api/services` (list + call, returns response), `/api/template` + ws `render_template`, ws `subscribe_events` (admin = all types, `visible_event` filter), `/api/events/{type}` fire | Statistics fixer (`/api/statistics` delete/adjust) — skip v1 |
| Map + zones | `zone.home` from core config only; `device_tracker.see` GPS; `zone_for`/`distance_m`; `lib/geo.ts parseCoords` | Zone **store + CRUD** (`/api/zones`, `zone.create/update/delete` or helper-style), AI tools `create_zone/update_zone`, tile proxy `GET /api/map_tile/{z}/{x}/{y}` w/ disk cache, optional PMTiles serving. **No GPS source** besides `device_tracker.see` (no OwnTracks / companion webhook) |
| Dashboards: conditional/badges | dashboard JSON stored as-is (extra fields kept) | none (pure UI); `save_dashboard` tool schema/docs should mention `visibility` + `badges` |
| Custom cards | process plugins (JSON-RPC stdio), no UI assets; no CSP header in `api/ui.rs` | plugin manifest `[[cards]]`, asset serving `/api/plugins/{id}/cards/*`, CSP for UI, sandbox iframe host |
| i18n | `config.language` (core), `formatNumber/dateTime/relativeTime` in `lib/format.ts` (use `undefined` locale) | per-locale build serving in `api/ui.rs` (Accept-Language / config / per-user pref), per-user `language` field, message keys for repairs/brief/notifications, AI prompt language |

## 1. Dashboards

Position: dashboards are an Advanced surface; the home glance is the product. Invest only where it is cheap and generic, and make the AI the editor (`save_dashboard`). No YAML mode (JSON mode from refactor is enough), no sections/grid rewrite.

### 1a. More card types

| HA card | Matters? | Alfred today | Minimal version | Effort |
|---|---|---|---|---|
| heading / title | yes (structure) | markdown card | `heading` card: title + optional entity chips (reuse badges renderer) | S |
| glance | yes | `tiles` / `entities` | ✅ `glance` card (HA keys; docs/dashboard-cards.md) | S |
| history-graph | yes | `sensor_graph`, `statistics`, `sensor.graph` widget | ✅ `history-graph` card (lines + state timelines, HA keys) | S |
| logbook | medium | Logbook page | `activity` card: last N logbook rows for entities/area, plus "what Alfred did" (brief) rows — fits trust pillar | S |
| map | medium | – | `map` card = small static map of persons + zones, tap → map sheet (§2a). Ships with map | M (with 2a) |
| gauge / thermostat / light / media / weather / alarm / todo / calendar | yes | widgets exist | covered by `widget` card | – |
| picture-elements | low | 3D house replaces it | ✅ `picture-elements` (5 element types, position editor; hub / camera / image-entity / admin-set URL backgrounds) | M |
| iframe / webpage | low, security risk | – | ✅ `iframe`: http(s) / hub path only, sandboxed (never same-origin + scripts for Alfred's origin), no referrer, admin-only | S |
| camera / picture-entity | yes | `camera.live/snapshot`, `image.picture` widgets | covered | – |
| statistic (single number) | medium | `statistics` chart | `kpi` card via `@rivetjs/ui/kpi` + `trend-chip` (value, Δ vs previous period) | S |
| energy-* (distribution, sankey) | medium | `energy` summary card | defer; Energy page owns it | – |
| todo / shopping | yes | `todo.list` widget | covered | – |
| tile features (inline controls) | yes | `tile` default widgets | covered | – |

Pick: `heading`, `activity`, `kpi`; `map` ships with §2a. Each = 1 renderer in `components/DashboardCards.tsx` (lazy) + 1 row in `CARD_TYPES` + `DashboardCardType` union.

### 1b. Conditional cards (visibility)

- HA: `conditional` card wrapper (old) / `visibility:` list on any card (sections): `state`, `numeric_state`, `screen` (media query), `user`, `and/or`.
- Minimal: optional `visibility` on **any** card (no wrapper card type) — same shape as HA so imports map 1:1:
  ```json
  { "type": "widget", "entity": "camera.door",
    "visibility": [ { "condition": "state", "entity": "binary_sensor.doorbell", "state": "on" },
                    { "condition": "screen", "media_query": "(min-width: 768px)" } ] }
  ```
- Conditions v1: `state` (state / state_not, list), `numeric_state` (above/below), `screen`, `user` (user ids), `and`, `or`. Evaluate client-side in one `computed` per card (reads entity signals → live).
- Editor: no condition builder UI. Card settings show a read-only "Shown when …" line (plain language, reuse `automationText.ts` style) + "Change with Alfred" chip (prefills composer) + JSON mode for experts.
- HA import: map `conditional` card → inner card + `visibility`.
- Effort S. Files: `Overview.tsx` (render gate), new `lib/visibility.ts`, `api/types.ts`, `DashboardEditor.tsx` (one line).

### 1c. Badges

- HA: chips row at view top (entity icon + state, color, tap → more-info), visibility per badge.
- Minimal: `view.badges: (string | { entity, name?, icon?, visibility? })[]`; render with `@rivetjs/ui/chip` + domain icon + `formatState`; tap → existing entity dialog. Auto-badges when empty? No — keep explicit; AI adds them.
- Reuse the same chip renderer for the home status line? Home already has its own metric pills; keep separate, share only the `EntityChip` component.

```
┌ Dashboard: Downstairs ───────────────────────────── [Edit] ┐
│ ([t] 21.4°) ([bulb] 3 on) ([door] Back door open) ([lock] Locked)        │  ← badges ([x] = lucide icon)
│ ┌ Heading: Living ─────────────┐ ┌ KPI ─────────┐           │
│ │ tiles…                       │ │ 12.4 kWh ▼8% │           │
└────────────────────────────────────────────────────────────┘
```
- Effort S. Files: `Overview.tsx`, `DashboardEditor.tsx` (badges list = EntityField multi), `api/types.ts`.

### 1d. Custom cards API

- HA: any JS web component (`customElements.define`), loaded as a Lovelace resource; full DOM + `hass` object (auth token, call any service). Huge ecosystem, zero isolation.
- Alfred risks if copied: third-party JS in the main origin = reads session token, calls admin APIs, exfiltrates — directly contradicts pillar 3 "Trust by design".
- Proposal, two tiers:
  1. **Declarative cards (v1, M)** — plugins (and the AI) ship JSON card templates, rendered by Alfred: layout primitives (`row`, `stack`, `value`, `icon`, `chip`, `sparkline`, `button` → service call, `image`), bindings `{{ states('x') }}` via existing template engine (`/api/template` / ws `render_template`, or client-side state refs). Plugin manifest: `[[cards]] id, name, schema (JSON Schema options), template`. No JS, no new attack surface. Covers ~80% of HA custom cards (mushroom/button-card style).
  2. **Sandboxed JS cards (later, L)** — only if plugin authors ask. `<iframe sandbox="allow-scripts" srcdoc>` (opaque origin, no cookies/storage), assets from `/api/plugins/{id}/cards/*`, `postMessage` bridge exposing **only** the entities declared in the manifest + read state + `call_service` limited to those entities; calls go through the same approval gating as MCP (sensitive domains → confirm). Add CSP to `api/ui.rs` (`script-src 'self'`, `frame-src 'self'`) before shipping.
- Plugin store shows card previews + "uses: light.x, call: light.turn_on".
- Backend: manifest parsing, asset route, CSP header. Effort v1 M, v2 L.

## 2. Panels

### 2a. Map + zone editor

- HA: map panel (persons, device trackers, zones, history trails), zone editor (draw circles, radius, passive), Leaflet + CARTO/OSM tiles (vendor CDN, client IP leaked).
- Alfred: only `zone.home` (from core lat/lon); presence is mostly router/ping/BLE (home/not_home, no coordinates). GPS only via `device_tracker.see` — no client ships it today.
- **Impact is low until a GPS source exists** → recommend gating map behind an OwnTracks (MQTT/HTTP, self-hosted, open source) integration or a webhook `device_tracker.see` recipe.
- Minimal version:
  - Zones = AI-first: "Add a zone *Work* here: <pasted map link>" → `lib/geo.ts parseCoords` already parses Google/OSM/Apple links. AI tools `create_zone / update_zone / delete_zone / list_zones`.
  - Map = one **sheet** (not a page): persons (avatar pins), zones (circles), home. Edit mode: drag pin, drag radius handle, name field, passive toggle. Opens from a `Who's home` glance row / person tap / `map` card.
  - Renderer: Leaflet (~40 kB gz, raster) wrapped in a `clientEffect` component, own lazy chunk. Not MapLibre (≈250 kB+ and WebGL competes with the 3D house on Pi-class clients).
- Tiles without vendor cloud:
  - Default **off** until user opts in (privacy first): show zones on a plain grid with scale bar + "Enable map background".
  - Opt-in: hub proxy `/api/map_tile/{z}/{x}/{y}.png` → upstream (OSM tile.openstreetmap.org default; configurable URL for self-hosted / commercial), disk LRU cache (e.g. 50 MB, ≥7 days per OSM tile policy), real User-Agent, attribution shown, client IP never reaches upstream, works through the relay.
  - Offline (later): user uploads a regional raster `.pmtiles` (or hub downloads a small extract once, opt-in) served via range requests; zero network after.
- Backend: zone store + entities + services + AI tools (M), tile proxy + cache (S), PMTiles serve (S), OwnTracks integration (M).
- Effort total L (UI M, backend M+).

```
┌ Map ──────────────────────────────── [Edit zones] [×] ┐
│   · · · ·(  Work  )· · · · · · · · · · · · · · · · ·  │
│   · · · · · · · · · · · ·(●D)· · · ·( Home ◉ )· · ·  │
│   · · · · · · · · · · · · · · · · · · · · · · · · ·  │
│ M Maria · Work · 12 min ago          © OpenStreetMap  │
└───────────────────────────────────────────────────────┘
```

### 2b. Calendar panel

- HA: calendar panel (month/week/day/list, multiple calendars toggled, create/edit events for local calendars).
- Alfred: calendar entities + agenda widget (7 days), full CRUD services, calendar triggers.
- Minimal: `#/calendar` under Advanced → Views + a "Today" line in the home brief/agenda glance (already via widget).
  - `@rivetjs/ui/scheduler` month (default on desktop) / list (mobile; or agenda widget reuse). Calendar toggles as `chip`s with color.
  - Read-mostly. Tap event → glass card (time, calendar, location, description) + one action: Edit (FormDialog) for writable calendars. Create = tap empty day → FormDialog, or "Ask Alfred" ("Dentist Tuesday 3pm on family").
  - Drag-to-move: off in v1 (Scheduler `editable=false`), turn on later — it maps to `update_event`.
  - Show automations with calendar triggers as small markers? v2.
- Backend: verify `get_events` with `entity_id: [..]` + `start_date_time/end_date_time` window (month = ~42 days); add `writable` + `color` attributes on calendar entities (S).
- Effort M (UI M, backend S).

### 2c. Developer tools

- HA: States (filter, set state), Actions (YAML/UI, response), Template (live preview), Events (fire + listen), Statistics (fix), YAML reload, Assist debug.
- Alfred: all backend exists. Audience = admins debugging what the AI built + plugin authors.
- Minimal: `#/developer` (Advanced → Devices group or new "Tools"), admin-only, four tabs:

| Tab | UI | Backend |
|---|---|---|
| States | search (EntityField/SearchField) → state + attributes in JSON mode, "Set state" (POST `/api/states/{id}`, warns: temporary) | exists |
| Actions | service picker (from `/api/services`, schema → SchemaForm), JSON mode toggle, Run → response in `code-block` | exists |
| Template | textarea left, live result right (ws `render_template`, debounce 300 ms), error inline | exists |
| Events | listen (event type, empty = all, admin), ring buffer 200, pause; fire (type + JSON) | exists |

- Plus "Explain with Alfred" chip on each result (sends state/response into chat) — the AI-first bridge.
- Skip: statistics fixer, YAML reload, Assist debug (Voice page has bench).
- Effort M (≈4 small tabs on refactor primitives).

```
┌ Developer · [States] [Actions] [Template] [Events] ─────┐
│ Action  [light.turn_on        ▾]   ( UI | JSON )        │
│ { "entity_id": "light.kitchen", "brightness_pct": 40 }  │
│                                   [Explain] [ Run ▶ ]   │
│ Response ─────────────────────────────────────────────  │
│ null  · 84 ms                                            │
└─────────────────────────────────────────────────────────┘
```

### 2d. Global search (⌘K)

- HA: search (entities, commands, navigation) quick bars `e` / `c`, plus 2025 global search dialog.
- Alfred: nothing; no keyboard shortcuts at all.
- Minimal: `@rivetjs/ui/command` palette, opened by ⌘K / Ctrl K / `/` and a search button in the top bar (mobile).
  - Sources (client-side, already loaded or cheap list calls): entities (name, id, area), areas/rooms (→ `/?room=`), devices, automations/scripts/scenes, dashboards, conversations, pages + Settings tabs (static list), commands (New chat, Theme, Restart hub [admin, confirm], Backup now).
  - Ranking: prefix > word-start > fuzzy; recent picks first; groups ≤5 rows each.
  - Entity row action: Enter = open entity dialog; Alt-Enter = toggle (if toggleable).
  - **AI fallback**: last row always `Ask Alfred: "<query>"` → composer prefilled/sent; when 0 results it is the first row.
- v2 backend `GET /api/search?q=` for automation bodies, logbook, plugin registry.
- Effort S–M (UI only). Files: new `components/Search.tsx`, `lib/search.ts`; Shell mount (1 line + top-bar button).

```
┌ ⌕ kitchen                                   esc ┐
│ Entities                                         │
│  [bulb] Kitchen ceiling · light · on          ⏎ open │
│  [therm] Kitchen temperature · 21.3 °C               │
│ Rooms     ▸ Kitchen                              │
│ Automations ▸ Kitchen lights at sunset           │
│ ✦ Ask Alfred: "kitchen"                          │
└──────────────────────────────────────────────────┘
```

### 2e. Notifications inbox

- HA: persistent notifications (bell in sidebar, dismiss), repairs (Settings), updates, discovered devices; scattered.
- Alfred: attention surfaces are scattered too: repairs (Settings → System + home row), ideas (home), brief "What Alfred did" (home), MCP/agent approvals (floating card), discovered devices (Integrations badge), persistent notifications (**invisible** — logbook only).
- Minimal: one **Inbox** = right sheet (bottom sheet on mobile), bell in top bar with count; sections by urgency, each row ≤1 primary action:

| Section | Source | Primary action |
|---|---|---|
| Needs you | approvals (MCP confirmations, expiring) | Approve / Deny |
| Problems | repairs (error/warning) | fix (retry / link / device) · Ignore |
| Alfred did | brief items since last seen | Undo · Keep |
| Messages | persistent notifications | Dismiss (open link if present) |
| Ideas | AI suggestions | Automate / Not now |
| New devices | discovery | Add |

- Glance rule: bell count = Needs you + Problems + unread Messages only (ideas/brief don't nag). Home keeps its existing rows; they become shortcuts into the inbox section.
- "Mark all read", per-row swipe-dismiss on mobile.
- Backend (M): notification store (persisted, cap 200, `notification_id` dedupe like HA so integrations can update/replace), REST + `notifications_updated` event, HA-compatible `persistent_notification.create/dismiss/dismiss_all` services, AI tools; `hub.notify()` writes to store. Fix `metrics.ts` alerts path to use the store.
- Effort M (backend M, UI M — mostly composition of existing cards).

```
┌ Inbox ─────────────────────── [Mark all read] [×] ┐
│ NEEDS YOU                                         │
│  Claude wants to unlock Front door   [Deny][Allow]│
│ PROBLEMS                                          │
│  Tado needs sign-in                     [Sign in] │
│ ALFRED DID                                         │
│  Lowered bedroom to 18° (window open)    [Undo]   │
│ MESSAGES                                           │
│  Washing machine done · 14:02              [×]    │
└───────────────────────────────────────────────────┘
```

## 3. i18n

- HA: frontend + backend translation JSON per integration (`strings.json`), Lokalise, 60+ languages, server sends translation keys.
- Alfred: English literals everywhere (~1.5k+ UI strings detected, likely ~3k; 44.8k lines TS/TSX), Rust-side English titles (repairs, brief, notifications, errors), `config.language` exists but unused by UI.
- Rivet approach: `@rivetjs/i18n` — compile-time `t("key")` replaced per built locale, ICU JSON catalogs, `i18n.config.ts`, vite plugin, RV4001–4004 checks, `locale()` at runtime. Consequences for a hash-routed SPA embedded in the hub:
  - one bundle set per locale → `dist/<locale>/…` (or locale-suffixed chunks); `api/ui.rs` must pick locale: user pref → `config.language` → `Accept-Language` → `en`. Switching language = full reload into other bundle.
  - Pi image/embed size grows ~linearly per locale (JS only; estimate +30–40 % per locale) → ship ≤3 locales embedded.
- Extraction:
  1. Keys by file area: `home.*`, `shell.*`, `settings.general.*`, `common.*` (Save, Cancel, Retry…). Literal keys only (compiler requirement).
  2. Codemod (ts-morph): JSX text + `label/title/hint/description/placeholder/aria-label` string props + `toast.*` messages → `t()` + en catalog. Review by hand; skip Advanced panels in pass 1.
  3. Order: Shell + Home + glass cards + composer + inbox + onboarding interview (what every user sees) → Settings → Advanced pages last (English fallback acceptable there).
  4. CI: `rivet-check` RV4xxx + "missing key" check per locale.
- Locale formatting: `lib/format.ts` is the single place; replace `undefined` locale with `locale()` from i18n + respect `config.unit_system`, `currency`, `time_zone` (display in hub TZ, not browser TZ — matters via relay). Move the 13 stray `toLocale*`/`Intl` calls (StatisticsChart, BriefCard, Energy, Forecast, Calendar widget, Bluetooth) into format.ts helpers (`dayLabel`, `shortDate`, `weekday`, `count`). Do this **first** — S, independent of catalogs. Use cdk `i18n/intl-cache` for formatter caching. Pass locale to `Scheduler`.
- Backend messages:
  - Repairs / notifications / brief: add `key` + `params` next to `title`/`description` (keep English text as fallback); UI renders `t(key, params)` when key known.
  - Service/field descriptions, integration option labels: keep English v1; later `strings` per integration (HA format) served with `/api/integrations`.
  - AI: system prompt "reply in {user language}" — cheapest, biggest win (chat is the primary UX). Voice already has its own language per pipeline.
- Languages first: en (source) + owner's language + de (largest HA/self-host market in EU). See open question 3.
- Effort: format consolidation S; infra + serving M; extraction of primary UX M; full app L.

## 4. UX gaps (navigation / consistency, not bugs)

1. **`#/media` in Advanced → Views has no route** → NotFound (`Shell.tsx` ADVANCED_GROUPS vs `pages/index.tsx`). Either add the route (media browser sheet) or drop the item.
2. **Duplicate titles**: top bar shows `pageTitle` and 14 pages also render `PageHeader` h1 with the same text. Pick one: keep PageHeader (has subtitle/actions), top bar shows breadcrumb only (`Advanced / Zigbee`).
3. **Settings only via avatar menu**, not in Advanced; repairs live in Settings → System. Add Settings to Advanced (or to ⌘K at least) and move repairs to the inbox.
4. **Persistent notifications are invisible** (event-only) while home "alerts" counts non-existent `persistent_notification.*` entities.
5. **Two chat surfaces**: home composer (+ Recent chats → `/?chat=`) and Assistant page under Advanced. Make Assistant page = conversation list/management only, or redirect to home chat.
6. **Two "homes"**: Home (3D) vs Dashboard (`#/overview`, label "Dashboard", function name Overview). Rename consistently ("Dashboards"), allow multiple dashboards listed.
7. **Deep panels without a way back**: Z-Wave / Matter panels (`#/zwave/<entry>`) reachable only from an integration entry; no breadcrumb/back. Add breadcrumb in top bar for 2nd-level routes.
8. **Attention scattered** across 6 surfaces (see 2e) — inbox fixes.
9. **No keyboard model**: no ⌘K, no `Esc` convention outside overlays, no shortcut help. ⌘K + `?` sheet.
10. **Advanced is flat and long** (15 items, 3 groups): fold rarely used radios (Zigbee/BT/Wi-Fi sensing/Z-Wave/Matter) under "Radios"; ⌘K makes depth cheap.
11. Locale/TZ: dates shown in browser TZ; via the remote relay that can differ from the house TZ (heating schedules, calendar).

## 5. Ranked build order (impact ÷ effort)

| # | Item | Impact | Effort | Backend |
|---|---|---|---|---|
| 1 | Nav fixes (gaps 1,2,3,6,7) | high | S | – |
| 2 | Notifications inbox | high (trust pillar) | M | store + API + services + tools |
| 3 | Global search ⌘K + Ask fallback | high | S–M | – (v2 `/api/search`) |
| 4 | `format.ts` locale/TZ consolidation | med | S | – |
| 5 | Dashboard visibility + badges | med | S | – |
| 6 | Developer tools | med (admins/debug) | M | – |
| 7 | Card types: heading, activity, kpi | med | S | – |
| 8 | Calendar panel | med | M | S (multi-entity window, attrs) |
| 9 | i18n infra + primary UX extraction | med–high (if other households) | M→L | locale serving, message keys |
| 10 | Declarative custom cards | low–med | M | manifest + render |
| 11 | Map + zones (+ OwnTracks) | low until GPS source | L | zones, tiles, OwnTracks |
| 12 | Sandboxed JS cards | low | L | CSP, assets, bridge |

### Phases + parallel lanes (≤4 agents; split by files)

Phase 0 — after the refactor merges (blocking: new pages need useLoad/FormDialog/StatusChip/JSON mode).

Phase 1 (parallel):
- Lane A — **Shell owner**: nav fixes + inbox bell + ⌘K mount. Files: `Shell.tsx`, `pages/index.tsx`, `router.ts`. Only this lane edits Shell/index.
- Lane B — **Inbox**: backend (`core/hub.rs notify`, new `api/notifications.rs`, `integrations/notify.rs`, `ai/tools`), UI `components/Inbox.tsx`, `lib/inbox.ts`, `components/home/metrics.ts`. Exports `<Inbox/>` + `unreadCount` for lane A.
- Lane C — **Search**: `components/Search.tsx`, `lib/search.ts`. Exports `<SearchPalette/>` for lane A.
- Lane D — **format.ts** consolidation: `lib/format.ts` + the 6 files with stray Intl calls (StatisticsChart, BriefCard, Energy, Forecast, Calendar widget, Bluetooth). No overlap with B/C.

Phase 2 (parallel):
- Lane A — Dashboards: visibility + badges + heading/activity/kpi cards. Files: `Overview.tsx`, `DashboardEditor.tsx`, `components/DashboardCards.tsx`, `lib/visibility.ts`, `api/types.ts` (additive).
- Lane B — Developer tools: new `pages/Developer.tsx` (+ `components/dev/*`); route line added by lane A owner at merge.
- Lane C — Calendar panel: new `pages/Calendar.tsx`; backend `integrations/calendar/*` (multi-entity, attrs).
- Lane D — i18n infra: add `@rivetjs/i18n`, `i18n.config.ts`, vite plugin, `api/ui.rs` locale serving, per-user language; extract Shell + Home + home cards only **after** lanes A–C merge (touches many files → run last/alone).

Phase 3:
- i18n extraction of the rest (single agent, sequential by folder).
- Declarative custom cards (plugins + DashboardCards renderer).
- Map + zones + OwnTracks (backend lane + UI lane), only if a GPS source is wanted.
- Sandboxed JS cards: only on demand.

Rule for shared files: `pages/index.tsx`, `Shell.tsx`, `api/types.ts`, `api/client.ts` — additive edits only, one owner per phase; others hand over exported components.

## 6. Open questions (with recommended answers)

1. **Inbox placement** — top-bar bell + right sheet, or a sidebar "Inbox" entry + page? → *Rec: bell in top bar (count = needs you + problems + unread) opening a sheet; no page.*
2. **Map scope** — build map/zones now, or wait for a GPS source (OwnTracks integration)? → *Rec: wait; do zones as AI tools only now; map after OwnTracks. Tiles via hub proxy, opt-in, OSM default.*
3. **First languages** — which beyond English? → *Rec: en + Ukrainian + German (owner language + biggest EU self-host market); Advanced pages may stay English.*
4. **Custom cards** — allow third-party JS ever? → *Rec: declarative template cards only for now; sandboxed-iframe JS cards later, only if plugin authors ask.*
5. **Dashboards investment** — keep improving Advanced dashboards, or let the AI build them and stop at visibility + badges + 3 card types? → *Rec: the latter; no YAML mode, no sections layout, no condition-builder UI.*
