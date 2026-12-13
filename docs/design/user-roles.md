# Design: user roles and scoped permissions (replaces `is_admin: bool`)

> **Constraint:** hub stays on Raspberry Pi 2 (armv7, 1 GiB). No policy engine, no per-request storage reads; permission check = a few hash lookups on a precompiled in-memory set.

Status: phase 1 done 2026-12-10 (roles, migration, enforcement, role picker); phase 2 done 2026-12-10 (scope editor, view as, guest links + PIN + kiosk, notification audience API, satellite rooms); phase 3 done 2026-12-10 (access log, step-up from away, temporary access, guest cleanup, history windows). Roadmap: Tier 3 "☐ Security: per-area/entity permissions"; Global goals pillar 3 "Trust by design".

## 1. Goal

- Household with mixed trust: owner, partner, kids, cleaner/guests, external agents (MCP), voice satellites.
- Roles small and fixed; optional per-user scope (areas / entities / domains) on top.
- One check function used by REST, WS, service calls, AI assistant, MCP, voice → no per-surface drift.
- Non-admins see only what they may see: states, history, logbook, events, templates.
- Non-goals (v1): custom roles, per-attribute redaction, time-of-day rules ("kids can't turn on TV after 21:00" → automation, not permission), multi-house/tenants.

## 2. Today (survey, file:line under `crates/alfred/src/` unless noted)

### 2.1 Users and tokens
- `User { id, username, name, is_admin: bool, password_hash, totp, mfa }` — `auth.rs:18-32`; on-disk `Stored` mirrors it, key `auth/users/{id}` — `auth.rs:36-44`, `auth.rs:108`.
- First user via onboarding is admin; CLI `UserAdd --admin` forces admin when no user exists — `main.rs:160-165`.
- Last-admin guard on demote/delete — `auth.rs:364-368`, `auth.rs:381`.
- No owner concept, no system users, no local-only flag; trusted networks only skip 2FA (`auth.rs:481-507`).
- Token kinds: `Session | LongLived | OauthAccess | OauthRefresh` — `auth.rs:60-67`.
- Scoped MCP grant `TokenGrant { scope: read|control|admin, allow_sensitive, entities[], areas[], client_*, resource, family }` — `auth.rs:72-96`; scoped tokens rejected by REST/WS (`Auth::validate`, `auth.rs:707-714`), accepted only on `/api/mcp` (`validate_scoped`).
- Cap by role at use time: `grant_for` → `role = Admin if is_admin else Control`, `scope.min(role)`; allowlisted tokens capped to Control — `mcp/mod.rs:338-358`. Creation: non-admin can't mint admin tokens — `mcp/rest.rs:89-96`; OAuth consent `max_scope` — `mcp/oauth.rs:396-402`.
- Learning engine re-reads `is_admin` raw from storage JSON — `learning/mod.rs:1226-1233` (fragile; breaks on schema change).

### 2.2 REST / WS gating
- Extractors: `CurrentUser`, `Admin` (403 "admin only") — `api/mod.rs:171-174`, `api/mod.rs:438-452`. ~130 `Admin` vs ~70 `CurrentUser` handlers across `api/*.rs` (rest.rs 53/51, voice.rs 10/4, flows 8/0, backups 7/0, oauth2 7/0, interview 6/0, house 5/1, brief 5/4 …).
- Inline `is_admin` checks: `ai_config` redaction `api/rest.rs:912`, `system` `api/rest.rs:1114`, `store_list` `api/rest.rs:1215`, conversation ownership `api/rest.rs:1012,1018`, HomeKit setup code `api/homekit.rs:19`.
- Service gate: `is_sensitive_service` (rest, shell, mqtt.publish, scene.create, ai.*, zwave_js, matter, system, restart…) — `api/mod.rs:193-212`; `is_admin_only_service` (heating config, wifi_sensing, router presence, onboarding, brief undo/pause, smart_charge/mow config, savings rules, tuya cloud, z2m set_options) — `api/mod.rs:217-230`; `check_service_allowed` (non-admin → 403; `ai.ask` exempt) — `api/mod.rs:233-238`. Used by REST `call_service` `api/rest.rs:432-438` and WS `api/ws.rs:176-184`.
- **No entity-level check anywhere for UI users**: any member may `lock.unlock`, `alarm_control_panel.alarm_disarm`, `cover.open_cover` garage via REST/WS. Only AI/MCP gate those (§2.3).
- `fire_event`: non-admin only `tag_scanned` — `api/mod.rs:243-248`.
- Reads unfiltered for every user: `/api/states` `api/rest.rs:398`, `/api/states/{id}` `:402`, `/api/history` `:457`, `/api/logbook` `:477`, `/api/template` `:490` (`render_untrusted` reads any state), `/api/areas` `:496`, `/api/devices` `:538`, `/api/entities` `:584`, `/api/dashboards` `:658`, automations/scripts/scenes/traces `:675-738`, statistics/energy `:1265-1290`; WS `get_states` `api/ws.rs:95`, `get_state` `:219`, `render_template` `:212`.
- Automations/scripts: list/trace any user; save/delete admin; **trigger/run any user** with user context — `api/rest.rs:701-735`.
- Dashboards: read any user, write admin — `api/rest.rs:658-670`. No per-user / per-role dashboard visibility.
- Areas/floors: write admin (`create_area` `api/rest.rs:507`); read all.
- Notifications inbox: one global list; any user can create / dismiss / mark read for everyone — `api/notifications.rs:29-75`; `Notification` has no audience field — `core/notifications.rs:24-37`.
- Remote access: configure admin (`put_remote` `api/rest.rs:1051`); any user can pair a phone = mint own long-lived token — `api/rest.rs:1063-1076` (fine, own identity).
- Onboarding: `POST /api/onboarding` one-time first admin (setup code unless loopback) — `api/rest.rs:143`, `auth.rs:264`; interview endpoints admin — `api/interview.rs:16-20`.

### 2.3 Events / streaming
- `subscribe_events`: non-admin limited to `USER_EVENT_TYPES` (state_changed, **call_service**, automation_triggered, registry updates…) — `api/ws.rs:102-106`, list `api/ws.rs:238-266`.
- `visible_event`: admin sees raw; non-admin: type allowlist + `call_service` secret fields redacted (`code`, `password`, `pin`), **entity ids and who-called still visible** — `api/ws.rs:293-307`, test `:321-333`.
- `subscribe_entities`: full initial snapshot + all diffs, no filter — `api/ws.rs:129-170`.
- MCP resource subscriptions filter by grant (`mcp/resources.rs:92`) — only place with per-entity read filtering.

### 2.4 AI assistant, MCP, approvals
- `Caller { user_id, is_admin, read_only }` — `ai/mod.rs:157-177`; conversation ownership `owns()` admin-or-self.
- `Level { Read, Control, Admin }` — `ai/tools/mod.rs:38-61`; `Grant { level, allow_sensitive, entities, areas, source, principal … }` — `ai/tools/mod.rs:84-100`; assistant grant from `is_admin` + `ai.allow_control` — `ai/tools/mod.rs:104-124`; UI grant — `mcp/rest.rs:30-44`.
- Allowlist check `Grant::allows` (exact id, `domain.*`, effective area) — `ai/tools/mod.rs:126-137`. Same semantics wanted for user scopes → reuse.
- Tool-level gate: targets resolved, each must be allowed; allowlisted grants must target explicitly; sensitive/admin-only services need Level::Admin — `ai/tools/mod.rs:617-632`; tool schema hides them — `ai/tools/schema.rs:28`.
- AI-sensitive actions (confirmation needed): `SENSITIVE_ENTITY_DOMAINS = lock, alarm_control_panel, automation`; `SENSITIVE_SERVICE_DOMAINS` (+ rest, notify, mqtt, scene…); opening cover/valve; brief undo — `ai/mod.rs:182-198`.
- Confirmations: held `Pending`, approve via elicitation / app card / echo token 60 s — `ai/tools/confirm.rs:1-60`; list/approve/deny by **owner-of-request or any admin** — `ai/tools/confirm.rs:130-188`, REST `mcp/rest.rs:123-135`; UI `ui/src/lib/approvals.ts` (shared pending list, card + inbox + chips).
- Audit: every agent tool call (assistant/MCP/UI-via-tools) with user, token, client, tool, outcome; 30 d / 5000 entries — `ai/tools/audit.rs:12-30`. Plain REST/WS service calls are **not** audited there; logbook records `context_user_id` on state changes — `core/recorder.rs:108,121`.

### 2.5 Voice
- `gate_for`: refuses sensitive services for non-admin, AI-sensitive actions unless `allow_sensitive` — `voice/mod.rs:439-460`.
- Browser mic uses the signed-in user (`voice/ws.rs:131`); ESPHome satellites run anonymous non-admin `Caller { user_id: None, is_admin: false }` — `integrations/esphome/voice.rs:126`, `docs/voice.md:195`.

### 2.6 Automations
- Run as system: `Context::new()` (no user) for triggers — `automation/engine.rs:139,189,504`. Manual trigger/run carries the user's context but executes every step with full rights.

### 2.7 UI
- `isAdmin()` sprinkled across ~15 components (`ui/src/components/*`, `Inbox.tsx:185,258,306`, `BriefCard.tsx:67,97,222`, `SmartMowing.tsx`, `Discovered.tsx`, `SecuritySection.tsx:24-25`).
- Status line shows "Owner"/"Member" from `is_admin` — `ui/src/components/Shell.tsx:199` (label already anticipates roles).
- Users page: "Administrator" switch on create/edit — `ui/src/pages/settings/Users.tsx:227,287`; `AdminOnly` placeholder for non-admin.

### 2.8 Gaps (summary)
- Members can operate locks/alarm/garage via REST/WS with no confirmation.
- No read scoping: every user (and every leaked session token) sees every entity, history, camera-adjacent state, presence.
- `call_service` events leak who-did-what to all users.
- Three different "role" derivations (`api/mod.rs`, `mcp/mod.rs:339`, `mcp/oauth.rs:397`, `ai/tools/mod.rs:107`, `learning/mod.rs:1228`) → change in one place misses others.
- Global inbox: no per-user targeting; members can dismiss admin alerts.

## 3. Home Assistant comparison

| | HA | Alfred today | Proposed |
|---|---|---|---|
| Roles | Groups `system-admin`, `system-users`, `system-read-only` (read-only not in UI) | `is_admin` | owner / admin / member / restricted / guest |
| Owner | `is_owner` (first user), can't be demoted/deleted | last-admin guard only | `owner` role, exactly one, transferable |
| System users | `system_generated` (Supervisor, add-ons, cloud), can't log in | none (satellites anonymous) | `system` principals for satellites, automations, plugins |
| Local only | `local_only` flag: login refused from internet | none (trusted nets = skip 2FA) | `local_only` per user, enforced on relay |
| Per-entity policy | Backend `PolicyPermissions` (entity_ids / device_ids / area_ids / domains × read/control/edit) exists, **no UI**, partial enforcement (entity services yes, many integration services/WS reads no) | MCP token allowlist only | Per-user scope, enforced on every read and write |
| Known gap | Non-admin still sees all states/events; only admin toggle in UI | same | close it |

- Lesson from HA: policy model built but never surfaced because enforcement was patchy. Build enforcement first (one choke point), UI second.

## 4. Roles

Built-in only, fixed set. Custom roles rejected: needs editor UI (against "no complex config UI"), test matrix explodes, users get it wrong. Flexibility comes from per-user **scope** (§5), not more roles.

| Role | Who | Can | Can't |
|---|---|---|---|
| `owner` | Person who set up the hub (exactly 1) | Everything admin can + manage admins, transfer ownership, remote access, backups restore, factory reset, updates channel | Be deleted/demoted (transfer first) |
| `admin` | Partner / co-owner | Configure everything (integrations, automations, users ≤ member, dashboards, areas), sensitive services, approve any pending action | Manage owner; create admins (owner only) |
| `member` | Household adult/teen | View + control in scope; run scripts/scenes in scope; own tokens (≤ control); approve own pending actions; per-user notifications | Configure; sensitive domains unless granted (§5.3) |
| `restricted` | Child, elderly, cleaner | View + control only in explicit scope (areas/entities); no history beyond 24 h; no AI config tools; no tokens | Anything outside scope; sensitive domains never |
| `guest` | Visitor, babysitter, Airbnb | Restricted + **expires** (`expires_at` required), dashboard/kiosk only, no chat by default, no remote unless enabled | Persist past expiry; see presence/cameras unless scoped |

- `child` = `restricted` with a preset; not its own role (same capabilities; avoids a 6th role).
- `system` principals (not users, can't log in): `automation`, `satellite:<device>`, `plugin:<id>`, `brief`, `planner`. Carry their own `Grant`; shown in audit/logbook by name.
- `local_only: bool` per user (default false; true default for `guest`/`restricted` created via share link): login + token use refused when `via_relay` (`api/mod.rs` `via_relay`).

## 5. Permission model

### 5.1 Capabilities (ordered, cumulative)
- `view` — read state/history/logbook/events of entities in scope.
- `control` — call entity services on entities in scope (non-sensitive).
- `sensitive` — control sensitive domains in scope (§5.3); may still need confirmation per channel (AI/voice).
- `configure` — create/edit automations, scripts, scenes, dashboards, areas, helpers, integrations.
- `admin` — users, tokens of others, sensitive services (`is_sensitive_service`), system, backups, remote.
- `approve` — approve pending confirmations of **other** users (admins/owner); own pending → anyone with `sensitive` on target.

Role → capability defaults:

| | view | control | sensitive | configure | admin | approve others |
|---|---|---|---|---|---|---|
| owner/admin | all | all | all | ✓ | ✓ | ✓ |
| member | scope (default all) | scope | only granted domains | ✗ | ✗ | ✗ |
| restricted | scope (required) | scope | ✗ | ✗ | ✗ | ✗ |
| guest | scope (required) | scope | ✗ | ✗ | ✗ | ✗ |

### 5.2 Scope
```
Scope {
  all: bool,                 // member default true; restricted/guest false
  areas: Vec<AreaId>,        // includes entities whose effective area matches (registry.entity_area)
  floors: Vec<FloorId>,      // expanded to areas at compile time
  entities: Vec<String>,     // exact ids or `domain.*` (same syntax as TokenGrant)
  deny: Vec<String>,         // exact ids or `domain.*`; wins over allow
  sensitive: Vec<String>,    // domains granted `sensitive` (member only): lock, alarm_control_panel, cover.garage …
  view_only: Vec<String>,    // in view scope but not control (e.g. kid sees thermostat, can't set)
}
```
- Same matching semantics as `Grant::allows` (`ai/tools/mod.rs:131-137`) → extract into `auth::perm` and reuse for tokens.
- Entities without area: visible only with `all` or explicit entity/domain match.
- Non-entity data (energy summary, savings, brief, presence/persons, cameras, notifications): mapped to pseudo-entities/domains (`person.*`, `camera.*`, `sensor.energy_*`) so one rule set covers them; brief/savings require `view` on `all` or admin.

### 5.3 Sensitive domains (need explicit grant for members, never for restricted/guest)
- Always sensitive: `lock`, `alarm_control_panel`, `camera` (view too — privacy), `person`/`device_tracker` (view: presence), `siren`.
- Sensitive when opening: `cover` with device_class `garage`/`door`/`gate`, `valve` (water main) — reuse `opening()` rule from `ai/mod.rs:190`.
- Sensitive when exceeding limits: `climate` setpoint outside per-zone min/max (heating config already has limits → reuse; reject not prompt), `water_heater` away/boost off.
- Not a role thing: `automation` enable/disable = `configure`.
- One table `perm::sensitive(domain, service, entity) -> bool` replaces the three lists (`ai/mod.rs:182-198`, parts of `api/mod.rs:193`). AI confirmation stays a separate, additional gate.

### 5.4 Evaluation (cheap)
- `Permissions` compiled per user on login / user edit / registry change: `HashSet<EntityId>` view + control + sensitive sets, plus `all` flags. ~1–3k entities × 3 sets ≈ <100 KiB per restricted user; `all` users store nothing.
- Recompile trigger: `entity_registry_updated`, `area_registry_updated`, `device_registry_updated`, user change → debounce 1 s, swap `Arc<Permissions>` (ArcSwap or `RwLock<Arc<_>>`).
- New entity with no area: not visible to scoped users until placed (safe default; notify admin "new device hidden from Anna").
- Check = `O(1)` set lookup; admin/owner short-circuit. No regex, no storage read on hot path.
- `Principal { user_id, role, perms: Arc<Permissions>, source }` built once per request/connection; `Caller`, `Grant`, `CurrentUser` carry it.

## 6. Enforcement points (one module: `auth/perm.rs`)

- `fn can(&Principal, Cap, &EntityId) -> bool`, `fn filter_states(&Principal, Vec<State>)`, `fn check_call(&Principal, domain, service, &[EntityId]) -> Result<(), Deny>`.
- **REST**: replace `Admin` extractor with `Require<Cap>` (`Require<Configure>`, `Require<AdminCap>`, `Require<Owner>`); keep `Admin` as alias = `Require<Configure>` during migration. Read handlers (`/api/states`, history, logbook, statistics, entities, devices, areas, related, traces) filter by `view`. Areas list: only areas with ≥1 visible entity (+ areas explicitly in scope).
- **WS**: `get_states`/`get_state`/`subscribe_entities` filter initial + diffs by `view` (one set lookup per diff; diffs already coalesced 100 ms, `api/ws.rs:142`). `subscribe_events` → `visible_event(ev, &Principal)` (§7).
- **Service calls** (single choke point in `Hub::call_service` wrapper, not handlers): resolve target (`entity_id`, `device_id`, `area_id`, `floor_id`, `label_id`, `all`) → entity list via `hub.resolve_target` (`core/hub.rs:343`) → each must pass `control` (+ `sensitive` if §5.3). Scoped principals: `entity_id: all` and untargeted entity services rejected (like `ai/tools/mod.rs:625`). Partial-allowed target → **reject whole call** (no silent subset), message lists denied ids count only (no names outside view).
  - Non-entity services: `ServiceDesc.access` (`core::Access`: `control` | `configure` | `admin` | `sensitive`) declared at registration — `Hub::register_service_access`, `SetupCtx::add_service_access`, plugin `ServiceDesc.access`. **Deny by default**: plain `register_service` / `add_service` / undeclared plugin services = `admin`; well-known entity services and owner-routed services = `control`. `perm::service_access` = max(declared, legacy tables `is_sensitive_service` / `is_admin_only_service` / `is_configure_service`); used by `check_call`, the agent `call_service` gate, the agent tool schema and voice. Tables still to be folded into declarations (#6).
  - Admin-only entities: domain `update` (firmware) and owners wrapped in `AdminOnlyOwner` (Zigbee2MQTT permit-join switch) — `perm::admin_entity`, checked in `Principal::can_control`.
- **Templates**: `render_untrusted` gets principal; `states()`/`state_attr()`/`expand()`/`area_entities()` see only `view` set. Admin unchanged.
- **Automations/scripts**: run as `system:automation` with full rights (owner-created config; HA does same). Manual run/trigger by a user: user needs `control` on `script.x`/`automation.x` entity; steps then run as system (script = curated capability, like a sudo wrapper). Exception: script fields that take entity targets (`fields` with entity selector) → targets checked against caller. Brief "why" keeps triggering user.
- **AI assistant**: `Caller::user` → `Grant` from `Principal` (level from role, entities/areas from scope); system prompt branch by capability not `is_admin` (`ai/mod.rs:607`). Read tools (`get_entities`, `search`, `get_history`, `get_device`) filter by `view` — today assistant reads everything.
- **MCP tokens**: effective = token grant ∩ user permissions (scope intersect, level min) at use time — extends `grant_for` (`mcp/mod.rs:338`). Role downgrade instantly narrows existing tokens; no reissue.
- **Voice**: browser mic = signed-in user. Satellites = `system:satellite:<id>` with configurable default role (default `restricted` scoped to the satellite's area + "common" areas; kid's room satellite = that area only). Speaker ID out of scope (no reliable local model on Pi 2); optional later via phone-in-hand / PIN phrase for sensitive.
- **Notifications**: add `audience: all | admins | users[]` to `Notification`; list/dismiss per user (dismiss = per-user read marker for `all`, global only for admins). `notify.alfred_ui` gets optional `target` user. Hub/repair notices → `admins`.
- **Dashboards**: add `visible_to: roles[] | users[]`; cards referencing out-of-scope entities render "hidden". Guest/kiosk → one assigned dashboard.
- **Remote/relay**: `local_only` users and guest without `remote: true` rejected when `via_relay`; pairing allowed only for users allowed remote.
- **Approvals**: `confirmations.list/approve/deny` take `Principal`: own pending if caller has `sensitive` on targets; others' pending require `approve` (admin/owner). Replaces `is_admin` args in `ai/tools/confirm.rs:130-188`.
- **fire_event**: unchanged rule, keyed on `admin` cap.

## 7. Event visibility (call_service and friends)

- Recommendation:
  - `state_changed`: only if `view` on entity (same filter as `subscribe_entities`).
  - `call_service`: **admin only**. Reveals who did what, service data, targets outside scope. Members don't need it (UI uses state diffs). Removing from `USER_EVENT_TYPES` (`api/ws.rs:238`) is a one-line phase-1 change.
  - `automation_triggered`, `script_started`: only if `view` on the automation/script entity.
  - Registry `*_updated`: pass through (payload = ids only; client refetches filtered list).
  - `persistent_notifications_updated`: pass; list endpoint filters by audience.
  - `mcp_confirmation_*`: ids only already (`ai/tools/confirm.rs:26-28`); list filtered.
- Logbook entries: filter by `view` on `entity_id`; entries without entity (hub messages) admin only; `context_user_id` name shown only to admins or to self ("You").

## 8. Guest access

- Share link: admin creates guest → `POST /api/users/guest {name, scope, dashboard, expires_at, pin?, remote}` → one-time link `…/#invite=<code>` (QR). Redeem → session token bound to guest, `expires_at` ≤ user expiry; code single-use, 24 h.
- Optional PIN (4–6 digits) for kiosk: tablet on the wall signs in as guest/restricted by PIN; PIN throttled by existing login backoff (`auth.rs` failures map). PIN never grants sensitive.
- Expiry: user `expires_at`; auth rejects after; nightly sweep deletes expired guests + their tokens; brief line "Guest access for Anna ended".
- Kiosk mode: `kiosk: true` → UI shows assigned dashboard only, no nav, no chat, no settings; screen stays signed in (long-lived token, local_only).
- Guest never gets MCP tokens, AI config, history > 24 h, presence, cameras (unless scoped).

## 9. Migration

- Storage: `Stored` gets `role: Role` (`#[serde(default)]`), `scope: Option<Scope>`, `local_only: bool`, `expires_at: Option<DateTime>`, `kiosk_dashboard: Option<String>`; keep reading `is_admin`.
- On load: no `role` → `is_admin=true → admin`, `false → member` (scope `all`). Oldest admin by ULID (= onboarding user) → `owner` if none exists. Write back once (single migration flag `auth/schema = 2`).
- Keep `is_admin` field **serialized** in `User` API output (derived: role ≥ admin) for one release → old UI / scripts / HA-style clients keep working. `POST/PUT /api/users` accept `is_admin` (maps to admin/member) or `role`.
- Tokens: unchanged on disk; effective rights derived from user at use time, so all existing session/long-lived/MCP tokens keep working, auto-capped.
- `learning/mod.rs:1228` raw JSON read → replace with `Auth::principal(uid)` (otherwise silently breaks).
- AI tool `create_user` (`ai/tools/config.rs:713`, schema `ai/tools/mod.rs:389`): add `role`, keep `is_admin` alias.
- Behaviour change on upgrade: members lose `call_service` events and must get `sensitive` grant for locks/alarm/garage via REST/WS. Mitigation: migration grants existing members `sensitive: [lock, alarm_control_panel, cover, valve, siren, camera, person, device_tracker]` (preserves today's de-facto access) + one repair notice for owner "Review what household members can unlock". Open question Q2.

## 10. UI

- Users page (`ui/src/pages/settings/Users.tsx`): "Administrator" switch → role picker (segmented: Admin · Member · Restricted · Guest; Owner shown, transfer via menu). Guest: expiry picker + "Share link"/QR.
- Scope editor (phase 2, one sheet, no tables): "Can use" → area chips by floor (tap to toggle), "Also" entity search chips, "Never" deny chips; "Can unlock / disarm / open garage" toggles for sensitive domains (member only). Preview count "Anna sees 4 rooms, 37 devices".
- Nav for non-admins: hide Settings except Account/Security, hide Advanced, Discovered, Integrations, Automations editor; home 3D house shows only visible rooms (others greyed silhouette, no labels). Replace `isAdmin()` with `can("configure")` / `can("admin")` helpers in `ui/src/api/store.ts`; `/api/auth/me` returns role + capability summary (not full sets).
- Chat for restricted: assistant still available (read + control in scope), tools filtered server-side.
- "View as" (admin): ~~`X-View-As` header~~ → as built: `GET /api/users/{id}/view_as` evaluates the user's compiled permissions and returns visible / controllable / sensitive entities + counts; no impersonation, no token, nothing writable (phase 2).
- Status line `Shell.tsx:199`: show role name.

## 11. Audit

- Today: agent tool calls audited (`ai/tools/audit.rs`); logbook has `context_user_id` for state changes; denied REST/WS calls not logged.
- Add: `auth/audit` ring (same storage pattern, 30 d / 5000) for: role/scope changes, guest links created/redeemed, denied service calls (principal, service, target count, surface), denied subscriptions, impersonation start/stop, owner transfer. Sensitive service calls by humans (REST/WS) logged too — closes gap vs AI path.
- Denials rate-limited per principal (1/min/key) so a misbehaving dashboard can't flood the SD card.
- Surface: Settings → Security "Recent access" (admin); exportable with the existing audit export (pillar 3).
- As built (phase 3, see §12): days-based retention + entry cap instead of the ring; surface named "Access log"; denied WS subscriptions are filtered silently (not logged); no impersonation exists ("view as" is read-only), so nothing to log there; no export UI.

## 12. Phased plan

### Phase 1 — roles + enforcement (no new UI beyond role picker) — DONE 2026-12-10
- As built: `Admin` / `Owner` extractors instead of a generic `Require<Cap>`; permissions recompile lazily on registry generation change (no debounce); expanded area/device targets count only entities of the service's domain (cross-domain services: all); notification audience + per-user read/dismiss pulled in from phase 2 (no audience UI); floor targets unsupported by the hub (`Target` has no `floor_id`), floors only in scopes; guest creation API only (UI: phase 2).
- `auth.rs`: `Role` enum, `Scope`, migration, owner guard (replace last-admin guard), `local_only`, `expires_at`.
- New `auth/perm.rs`: `Principal`, `Permissions` compile/cache, `can`, `check_call`, `filter_states`, sensitive table; move `Grant::allows` matcher here.
- `api/mod.rs`: `Require<Cap>` extractors, `Admin` alias; `check_service_allowed` → `perm::check_call` with targets.
- `core/hub.rs`: `call_service_as(principal, …)` choke point; REST `api/rest.rs:432` + WS `api/ws.rs:176-200` use it.
- `api/ws.rs`: filtered `get_states`/`subscribe_entities`/`visible_event`; drop `call_service` from `USER_EVENT_TYPES`.
- `api/rest.rs`: filter states/history/logbook/statistics/entities/devices/areas/template; `ai_config`/`system`/`store_list` by cap.
- `template.rs`: principal-aware `render_untrusted`.
- `ai/mod.rs`, `ai/tools/mod.rs`, `ai/tools/confirm.rs`, `ai/tools/schema.rs`: `Caller`/`Grant` from `Principal`; read tools filtered; approvals by cap.
- `mcp/mod.rs`, `mcp/rest.rs`, `mcp/oauth.rs`: grant ∩ user permissions; single `max_level(role)`.
- `voice/mod.rs`, `integrations/esphome/voice.rs`: satellite principal with default role/scope.
- `learning/mod.rs:1228`: use `Auth`.
- UI: role picker in `Users.tsx`, `can()` helper, `Shell.tsx` label.
- Docs: `docs/api.md` users section, `docs/mcp.md` capping, `docs/voice.md:195,248`.

### Phase 2 — scopes UI, guests, notifications — DONE 2026-12-10
- Scope editor sheet, "view as", guest links + PIN + kiosk, notification audience, dashboard `visible_to`, satellite area binding UI (Advanced → Voice).
- Files: `ui/src/pages/settings/Users.tsx` (+ `ScopeSheet.tsx`), `api/notifications.rs`, `core/notifications.rs`, `api/rest.rs` dashboards, new `api/guests.rs`.
- As built:
  - Scope editor: `ui/src/pages/settings/ScopeSheet.tsx` (drawer from Users › key icon): "Everything" (members), rooms by floor (whole-floor toggle), extra devices (exact ids or "every light" = `light.*`), see-but-not-control, never, sensitive grants in plain words (members only; restricted / guest get an explanation instead). Live summary computed in the browser by `ui/src/lib/scope.ts` (mirror of `Permissions`, unit-tested); the hub stays the authority. Creating a restricted user / guest, or switching someone to those roles, opens the sheet at once with a warning; users whose scope grants nothing show "Sees nothing" in the list. The role picker offers guest with an end-date preset.
  - View as: read-only endpoint (above) shown as a panel inside the sheet; it reflects the saved scope (refreshes after Save).
  - Guest links (`auth/guest.rs`, `api/guests.rs`): a link points at a guest account (new one by default, or an existing guest via `user_id`); expiry required, ≤ 30 days; code = 256 random bits stored as sha256; optional PIN 4–8 digits (argon2); `kiosk`, `chat`, `remote`, `single_use` flags copied onto each session token (`TokenInfo.link`). Sessions never slide and end with the link; revoke deletes the link and its sessions; WebSockets re-validate every 30 s. Redeem throttled per client ip (unknown codes) and per link (wrong PINs, any address) with the login backoff. Link sessions never reach MCP; without `chat` the assistant (REST `/api/ai/*`, `ai.*`, voice) is refused. UI: `#guest=<code>` (fragment, stripped on open) → PIN screen → kiosk (`components/Kiosk.tsx`: dashboard only, hash route ignored, sign out is the only way out) or the normal shell without chat.
  - Hardening found on the way: WS now refuses `local_only` accounts through the relay (REST already did); MCP too; restricted users / guests can no longer mint long-lived tokens or pair phones (a token would survive the link's revocation); dashboard edit / customize hidden for non-admins.
  - Notification audience: `POST /api/notifications` takes `audience` (admins only). No UI surface posts notifications (the inbox only reads them; notify integrations have no per-user target), so no audience picker was added.
  - Satellites: Settings › Voice › Voice satellites lists `assist_satellite.*` with a room picker (sets the entity's area) and flags satellites without one.
  - Safer choices where the design was open: links single-use by default; chat off by default; home-only by default (also for the guest account a link creates: `local_only = !remote`); a wrong PIN locks the link for everyone after 5 tries (backoff), not only the trying address; redeeming in a browser that is already signed in replaces its session there (the screen says so; use a private window).
  - Not done (phase 3 or later): dashboard `visible_to` / per-guest assigned dashboard (kiosk shows the normal dashboard, filtered by scope); nightly sweep deleting expired guest accounts (expired guests already can't sign in; ended links are dropped from the list after a day); access audit of link creation / redemption (logged to the hub log only).

### Phase 3 — audit, step-up, temporary access — DONE 2026-12-10
- Planned: access audit view + export; history depth limits per role; sensitive-action step-up (re-enter PIN/2FA for unlock from relay); time-boxed temporary grants ("let the plumber open the garage today"); presence-aware defaults only if asked.
- As built:
  - Access log (`auth/audit.rs`, `api/security.rs`): one log for every surface (REST, WS, assistant, MCP, guest links, camera endpoints) instead of §11's 30 d / 5000 ring: retention in days (Settings › Security, default 90, 7–365) plus a 20,000-entry cap. Keys `access/audit/<ULID>` (time-sorted: paging and pruning are key ranges). Entries buffered in memory, written in one bulk-durability transaction every 15 s or 64 entries (no fsync per entry; ≤ 15 s lost on power loss), flushed at shutdown; pruned hourly. Refusals rate-limited 1/min per user + action; camera views 1 per user + camera per 10 min. Free text cut to 200 chars and token-like words redacted; secrets never passed in. `GET /api/audit` (admin): user / kind / outcome / time filters, newest first, `before` paging. UI: Settings › Security › Access log (sentences from `ui/src/lib/access.ts`, relative times in the house zone). Export: not built (the JSON endpoint is the export).
  - Logged: sign-in ok / failed (source local / relay, ip; an unknown username is logged as "unknown account"), sign-out, password / 2FA changes, token create / revoke (sessions, long-lived, MCP), guest link create / redeem (incl. wrong PIN, too many attempts) / revoke, user create / update (diff: role, scope, name, password set, home only, end date) / delete, ownership transfer, temporary grants given / ended / expired, guest cleanup, sensitive device actions (lock, alarm, entry cover / valve, siren) from people and agents incl. refusals and failures, assistant approvals / declines, camera snapshot / stream / live view, step-up challenges / successes / failures, admin-only endpoints refused, security settings changes. Not logged: ordinary device actions (the logbook has them), person / device_tracker reads.
  - Step-up (`auth/security.rs`): sensitive *opening* actions only (`perm::step_up_action`: lock services other than `lock`, alarm services other than `alarm_arm_*`, entry covers / valves opening) through the relay need a password or 6-digit TOTP within `step_up_minutes` (default 5) on that session token. Kept in memory per token hash (restart → ask again). Recovery codes not accepted (safer: they are for lost phones, not for routine unlocks). Wrong answers throttled like sign-in and answered 400, not 401, so the app is not signed out. REST: 401 `step_up_required` + challenge; WS: error code `step_up_required`. UI: `StepUpHost` dialog, the API client retries the call once after success. Assistant / MCP: a step-up action requested from away is held even with `allow_sensitive` and marked `app_only` (no echo token, no elicitation); approving it from away needs step-up. On by default; per-hub switch in Settings › Security.
  - Temporary access (`Scope.temporary`, `perm::TempGrant`): `area` / `entity` / `sensitive` grants with `expires_at`; compiled permissions include only active grants and carry `valid_until` (the cache recompiles once it passes); a timer task sleeps until the next end (≤ 1 h, woken on every change) and then edits the user (bumping `Auth.epoch`, which open WebSockets and subscriptions watch), logging `grant_expired`. Limits (safer): ≤ 30 days, not past the account's end, ≤ 20 per user, not for admins; restricted / guest `sensitive` = one exact entity for ≤ 24 h (the plumber case), members any domain or entity. Scope edits keep grants; only the grants endpoints change them. UI: "Temporary access" in the access sheet (room / device / unlock one device, length presets, remaining time, End now).
  - Phase-2 leftovers: guest accounts removed `guest_cleanup_days` (default 7) after they ended, with their links and tokens (hourly sweep, logged); per-role history / logbook / statistics window (`history_hours`: members unlimited by default, restricted / guest 24 h, admins never limited). Dashboard `visible_to` still not built.
  - Hardening on the way: camera media endpoints now check that the signed-in user can see the camera (before: any valid session token could fetch any camera's picture by id) and that signed paths' users have not expired; open WebSockets pick up role / scope edits at once (before: on reconnect).
  - Not done: export UI; scripts whose steps unlock are not step-up gated (they run as the system once the script is allowed); presence-aware defaults.

## 13. Test plan

- Unit (`auth/perm.rs`): matcher (exact, `domain.*`, area, floor, deny wins, view_only), sensitive table (garage cover open vs close, climate limits), compile/recompile on registry change, `all` short-circuit.
- Migration: old `Stored` JSON (is_admin true/false) → role; owner pick; idempotent; `is_admin` still in API output.
- API matrix (`api/tests.rs`): role × endpoint table-driven (owner/admin/member/restricted/guest × ~30 representative routes) → expected status; filtered `/api/states`, history, logbook, template (`{{ states.lock.front.state }}` → unknown for restricted).
- Service calls: area target expanding partly outside scope → 403; `entity_id: all` scoped → 403; member lock without grant → 403, with grant → ok; script run in scope runs out-of-scope steps (system) ok.
- WS: restricted `subscribe_entities` receives only scoped diffs; `call_service` event not delivered to member; `subscribe_events(call_service)` → unauthorized.
- AI/MCP (`mcp/tests.rs`, `ai/tools/tests.rs`): token admin-scope for member → capped; user scope narrows token allowlist; restricted assistant `get_entities` filtered; approvals: member can't approve others.
- Voice: satellite default role refuses lock; offline intents gate.
- Guest: expiry rejects token; invite single-use; `local_only` via relay → 401.
- Perf: 3k entities, 10 restricted users, 100 diffs/s → filter overhead < 1% CPU on armv7 (bench under `cargo test --release -- --ignored`).

## 14. Decisions (2026-12-10)

- Q1 Owner: separate `owner` role (created at onboarding, can't be demoted/deleted by admins, can transfer ownership).
- Q2 Upgrade: existing members keep everything they could do (migration grants `sensitive` for lock, alarm, cover, valve, siren, camera, person, device_tracker) + repair notice for owner.
- Q3 Scripts run by a member: run as system; member needs `control` on the script entity.
- Q4 Voice satellites: still open; phase 1 default = `restricted` + satellite's own area (doc proposal), revisit with voice work.
- Q5 Guests: keep `guest` role in phase 1; share links + PIN + kiosk mode in phase 2 (done; §12 as-built notes).
