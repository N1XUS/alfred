# Selective factory reset

Settings › System › Reset (owner only). Every kind of data is one box: tick what to erase, untick what to keep. Code: `crates/alfred/src/core/reset.rs` (categories, plan, apply), `crates/alfred/src/api/reset.rs` (endpoints), UI `ui/src/components/ResetPanel.tsx` + `ui/src/lib/reset.ts`. API: `docs/api.md` "Reset".

## Where the hub keeps its data

- `<config dir>/alfred.redb` (redb): `kv` table (JSON documents by key), `history`, `logbook`, `statistics`, `statistics_short_term` tables
- `<config dir>/` files and folders: `alfred.toml`, `tls/`, `.backups/`, `plugins/`, `plugin_data/`, `media/`, `tts_cache/`, `voice/`, `blueprints/`, `logs/`, `update/`, watchdog files (`boot-attempts.json`, `last-crash.txt`)
- Key → category: `PREFIXES` in `core/reset.rs` (first match wins). Unknown keys = per-integration data (`<domain>/<entry id>/…`: price caches, helper state, IR codes, HomeKit pairing…) → **Integrations**
- Files → category: `FILES` in `core/reset.rs`

## Categories

| Box | Contains | Where (kv keys / files) | Depends on / notes |
|---|---|---|---|
| Accounts (per person) | People, password hashes, two-factor, role, scope | `auth/users/*` | Keeping others requires keeping the owner. Erased person → their tokens and chats go too. No account kept → first-time setup |
| Sign-ins and access tokens | Browser / phone sessions, long-lived and MCP tokens, assistant OAuth clients, guest links | `auth/tokens/*`, `oauth/clients/*`, `auth/guest_links/*` | Default erase all except the owner's current sign-in (kept when the owner's account is kept) |
| AI provider and key | Provider, model, API key | `ai/config`, `ai/api_key` | Voice pipelines using the assistant fall back to built-in commands |
| Integrations and their passwords | Config entries with credentials, OAuth app credentials and tokens, ignored discoveries, per-integration caches | `config_entries/*`, `application_credentials/*`, `oauth2/*`, `discovery/*`, `voice/wyoming_info/*`, unknown keys | Devices from them become unavailable; erasing integrations always erases their stored credentials |
| Devices and entities | Device / entity registry (names, icons, aliases, hidden/disabled, options), last states | `registry/entities`, `registry/devices`, `core/states` | Kept integrations re-add devices with default names; automations / dashboards referring to them warn |
| Rooms, floors and house plan | Areas, floors, labels, house plan + drafts, setup interview | `registry/areas`, `registry/floors`, `registry/labels`, `house/*`, `onboarding/*` | Kept devices lose their room (`area_id` cleared) |
| Automations, scripts, scenes and schedules | Automations, scripts, scenes, stored + imported blueprints, climate schedules | `automations/*`, `scripts/*`, `scenes/*`, `blueprints/*`, `climate_schedule/*`, folder `blueprints/` | Steps on erased devices / rooms do nothing |
| Dashboards | Dashboards and cards, uploaded custom card modules | `dashboards/*`, `dashboard_resources/*`, folder `www` | Cards on erased devices show unavailable |
| History and statistics | State history, logbook, long-term statistics, automation run traces | tables `history`, `logbook`, `statistics`, `statistics_short_term`; `automation_runs/*` | Energy charts are built from statistics |
| Energy and cost data | Energy settings, savings reports, smart-move log, EV charging sessions | `energy/*`, `savings/*`, `moves/*`, `smart_charge/sessions` | Past numbers need History |
| Heating, smart planning and learned habits | Heating setup, schedules, thermal model; learned routines / suggestions; Wi-Fi sensing calibration; smart charging / mowing plans | `heating/*`, `learning/*`, `wifi_sensing/baselines`, `smart_charge/*`, `smart_mow/*` | Relearns when devices are erased |
| Assistant chats | Conversations, undo list | `ai/conv/*`, `ai/undo` | Chats of erased accounts always go |
| Notifications and daily briefs | Inbox, past briefs | `core/notifications`, `brief/*` | – |
| Access log | Access audit log, assistant action log, log files | `access/audit/*`, `ai/audit/*`, folder `logs/` | The reset's own entry is written after the erase (first entry of a new log) |
| Voice assistants | Pipelines, preferred pipeline, generated sentence files | `voice/*`, folder `voice/` | Speech services (Wyoming, ESPHome satellites) are integrations |
| Plugins | Installed plugins, their entries, options, stored data, registries | `plugin_*/*`, `plugins/*`, folders `plugins/`, `plugin_data/` | – |
| Media files and speech cache | Media folder (snapshots, recordings, own files), TTS cache | folders `media/`, `tts_cache/` | A custom media folder outside `media/` is not touched |
| Backups | Archives on the hub, schedule, encryption password, NAS / WebDAV settings | `backups/*`, folder `.backups/` | Kept backups still hold erased data (warning). Can't be combined with "Make a backup first" |
| Remote access and HTTPS | Relay pairing (hub id / secret), trusted networks, local HTTPS CA | `remote/*`, `auth/trusted_networks`, folder `tls/` | Phones pair again; devices trust the new certificate again |
| General settings | Name, location, time zone, units, currency, language, security settings, ignored repairs | `core/config`, `auth/security`, `repairs/*` | – |

- Hub internals (`core/initialized`, `core/alive`, `auth/schema`): kept, except by "Erase everything"
- Never touched: `alfred.toml`, `update/`, watchdog files, files the hub does not know

## Presets (UI; they only set the boxes)

- **Erase everything**: all boxes, no account kept, no backup first → first-time setup, no copy kept
- **Start fresh, keep my account and AI keys**: all boxes except *AI provider and key* and *Backups*; keep only your account; your current sign-in stays; backup first
- **Clear history only**: *History and statistics*

## Dependencies (warnings, never blocking)

Computed by `GET /api/reset/plan` (`dependencies`), filtered live in the UI (`ui/src/lib/reset.ts`): a warning shows when its `keep` box is kept and its `erase` box is erased (`*` = anything). Examples: automations / dashboards using erased devices or rooms; devices from erased integrations; kept integrations re-adding devices; kept devices losing rooms; energy without history; voice pipelines using erased integrations / AI; chats and sign-ins of erased accounts; kept backups still holding erased data.

## Safety

- Owner only (others don't see it; API 403)
- Home network only: refused through the remote relay (403, logged)
- Fresh step-up (password or authenticator code) required even at home (`step_up_minutes` window)
- Typed confirmation: the hub's name
- "Make a backup first" (default on): the reset waits for it; a failed backup stops the reset
- Access-log entry `factory_reset`: who, from where, which categories, backup name; never values or secrets. Written after the erase
- The staged plan holds ids only (users, token ids), never tokens or passwords

## How it runs

1. `POST /api/reset` validates, makes the backup, writes `<config dir>/.reset-pending.json` (owner-only file), restarts
2. Next start, before the database is opened (after a staged restore, if any):
   - copies the kept data into `.reset-new.redb` in one write transaction (+ the reset's log entry); a failure deletes it and leaves `alfred.redb` untouched
   - keeps the old database as `alfred.redb.pre-reset` (hard link) and atomically renames the new one over `alfred.redb`
   - moves erased folders into `.pre-reset-files/` (a folder that can't be moved, e.g. a mount point, is emptied instead)
   - writes `.reset-result.json`, deletes the plan
3. A start interrupted after the database swap re-runs only the folder step (`db_done` in the plan)
4. Failure (unreadable plan, unknown category, database error): nothing erased, repair "The reset didn't finish" (forgotten after 7 days). Leftover folders → warning repair

## The copy from before the reset

- Kept 24 hours after the reset, then deleted by the running hub (checked hourly; a hub that never starts keeps it). Repair (info) shows until when
- Not kept by "Erase everything" (every box incl. Backups, no account kept): old database, `.pre-reset-files/`, older `alfred.redb.pre-restore` and pre-reset copies are deleted at once
- Not included in backups
- Undo within the 24 h: stop the hub, `mv alfred.redb.pre-reset alfred.redb`, move folders back from `.pre-reset-files/`, start. Or restore the backup made first
