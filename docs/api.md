# Alfred HTTP / WebSocket API (v1)

Contract between hub (`crates/alfred`), UI (`ui/`), relay, mobile clients and plugins.
All paths relative to hub base. UI must call them **relative** (`api/...`, never `/api/...`) so it works behind a path-prefix proxy (relay serves hub at `/h/<hub_id>/`).

## Auth

- Header `Authorization: Bearer <token>` on every `/api/*` call except: `GET /api/onboarding`, `POST /api/onboarding`, `POST /api/onboarding/restore`, `POST /api/auth/login`, `POST /api/guest/redeem`, `POST /api/invites/check`, `POST /api/invites/accept`, `GET /api/health`, `POST /api/webhook/:id`.
- `?access_token=<token>` query is accepted **only** on `GET /api/websocket` and `POST /api/ai/conversation/stream`; elsewhere it is ignored (→ 401).
- Token types: session (from login, 30 day sliding; from a guest link: fixed, ends with the link) and long-lived (created by user, for scripts/mobile; not for restricted users / guests).
- Password change (own or admin reset) revokes **all** of the user's tokens incl. long-lived; a self-change keeps the token used for the request.
- Login throttling: per (client IP, username) 5 free failures, per client IP 20; then backoff 30 s doubling to 1 h → 429. Per username from all addresses together 30 free failures, then backoff capped at 5 min (rotating addresses cannot brute-force one account, and an account cannot be locked out for long). Client IP = TCP peer, or last `X-Forwarded-For` hop from `http.trusted_proxies`.
- 401 → UI shows login.

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/health` | – | `{ "status":"ok"\|"safe_mode", "boot_id" }`; with a valid bearer token also `"version"`, `"uptime_s"` (none without sign-in). `boot_id`: random per hub process (changes on restart). While the database is checked after a power cut: `{ "status":"ok", "starting":true, "percent" }` without `boot_id`, every other `/api/*` answers 503 |
| GET | `/api/onboarding` | – | `{ "needs_onboarding": bool, "setup_code_required": bool, "https_port": number\|null }`; `https_port` = the local HTTPS listener while setup is pending (null when HTTPS is off or setup is done), so the setup page can offer the secure address |
| POST | `/api/onboarding` | `{ "username","password","name","setup_code"?, "location_name"?, "latitude"?, "longitude"?, "time_zone"? }` | `{ "token": "...", "user": User }`; 403 if already onboarded or `setup_code` wrong/missing; 400 (`i18n` `config.error.time_zone` / `config.error.coordinates`) for an unknown time zone or out-of-range coordinates, before the account is created. `setup_code` = one-time code in `<config dir>/setup-code` (0600, kept across restarts, deleted after onboarding; `sudo -u alfred alfred setup-code` prints it; also in the log at boot); not needed when the request comes from loopback **without** a proxy hop (any `X-Forwarded-For` / `Forwarded` / `X-Real-IP`, relay or Cloudflare header needs the code). Latitude + longitude both given → `location_confirmed`. Atomic: exactly one first admin. |
| POST | `/api/onboarding/restore` | raw backup archive body (`.tar.gz` / `.tar.gz.enc`); headers `X-Alfred-Setup-Code` (when onboarding needs one), `X-Alfred-Backup-Password` (percent-encoded UTF-8, encrypted archives) | `{ "restoring": true }`, then the hub restarts with the backup (same staging as the owner restore). Only while no account exists: 403 `onboarding.error.already` once anyone exists, 409 `onboarding.error.restoring` while one runs (onboarding is refused meanwhile too); setup code like `POST /api/onboarding` (403 `onboarding.error.setup_code`, 429 after 5 wrong codes per address, shared with onboarding); 413 over 1 GiB (Content-Length or streamed); 422 not a backup / wrong password. |
| GET | `/api/onboarding/interview` | – (admin) | First-run setup interview: `{ active, status: active\|done\|skipped\|none, step: floors\|rooms:N\|heating\|emitters\|devices\|ideas\|done, index, total, can_back, house_from_interview, kind: choice\|multi\|devices\|ideas\|done, question, hint, choices:[{id,label,selected}], allow_text, items:[{id,label,room?,why?,selected}], unmatched, summary }`. Starts on its own only on a hub without a house plan. |
| POST | `/api/onboarding/interview` | `{ "choice"?, "choices"?: [..], "text"?, "assign"?: [{id, room}] }` (admin) | Answer the current step; returns the next view. House answers rebuild + save the plan (auto-layout, areas created/removed), devices = `choices` device ids to put in their proposed rooms + `assign` rooms picked by hand (view: `items`, `unplaced`, `rooms`), ideas = suggestion ids to turn on. 400 with a plain message on a bad answer. |
| GET | `/api/brief` | – | Daily brief (any signed-in user): `{ headline, total, new, items:[{id, at, automation, name, text, why, learned, changes:[{entity_id,name,from,to,text}], undone, reverted, can_undo, new}], heating:{text,cost,saved,unit,adjustments,plan}\|null, moves:{moves,saved,best}, attention:[{automation,name,overrides,runs,text}], evening:{settings:{enabled,at,service,last_sent}, targets:[{service,name}], preview:{title,message}\|null} }` (items also `by`, `mine`; total also `asked`). Last 24 h of automation runs and asked-for agent actions that changed something. `docs/brief.md`. |
| POST | `/api/brief/seen` · `/undo` `{ "id" }` · `/pause` `{ "automation" }` · `/keep` `{ "automation" }` | (seen: any user; rest: admin) | Mark seen · put back what a run changed (≤24 h, once) · turn the automation off · stop asking about it for 30 days. |
| GET | `/api/savings?period=week` | – | Savings report + tips (any signed-in user), `period` week \| month \| year: `{ money, unit, saved, text, by_domain, days, tips:[{id, kind, title, why, monthly, unit, action}], tips_monthly, … }`. `docs/savings.md`. |
| GET | `/api/moves?hours=24&domain=` | – | Smart moves (any signed-in user): `{ moves:[{domain, subject, from, to, text, saved:[{value,unit,money}], saved_text, summary}], saved:[{value,unit,money}] }`, last `hours` (≤192). `docs/moves.md`. |
| PUT | `/api/brief/evening` `{ enabled?, at?: "HH:MM", service?: "notify.<x>" }` | admin | Evening summary settings (only given fields change). |
| POST | `/api/brief/evening/send` | admin | Send today's summary now → `{sent, service?, title?, message?}`; `sent:false` when nothing new. |
| POST | `/api/onboarding/interview/describe` | `{ "text" }` (admin) | Free-form answer: fills floors / rooms / heating / emitters the text covers (AI provider if set up, else local reader), rebuilds the house, returns the view of the first open question + `understood: { by: ai\|local, floors?, rooms?, heating?, emitters? }`. 400 when nothing was understood. View has `can_describe` on floors/rooms/heating/emitters. |
| POST | `/api/onboarding/interview/back` · `/skip` `{ "all"?: bool }` · `/restart` | – (admin) | Previous step (answers kept) · skip a step (house steps only all at once) or end it · start again (an existing plan is kept: starts at heating). |
| POST | `/api/auth/login` | `{ "username","password" }` | `{ "token","user": User }`, or `{ "mfa_required": true, "mfa_token" }` when the user has two-factor on (no session yet). 401 wrong credentials; 429 backoff (5 failures per ip+username or 20 per ip → 30 s doubling to 1 h; 30 per username from all addresses → capped at 5 min) |
| POST | `/api/auth/login/mfa` | `{ "mfa_token","code" }` | `{ "token","user": User }`; `code` = 6-digit TOTP (each 30 s step accepted once, ±1 step drift) or an unused recovery code (consumed). Challenge: 5 min, 5 wrong codes, bound to the client ip; per-user code throttle. 401 `invalid code` / `sign-in expired…` |
| GET | `/api/auth/mfa` | – | `{ "enabled": bool, "recovery_codes_left": n\|null }` |
| POST | `/api/auth/mfa/setup` | – | `{ "secret","uri" }` (base32 secret, `otpauth://` URI for the QR); pending 10 min |
| POST | `/api/auth/mfa/enable` | `{ "code" }` | `{ "recovery_codes": [10] }` (shown once; stored as sha256) |
| POST | `/api/auth/mfa/recovery_codes` | `{ "code" }` (current TOTP) | `{ "recovery_codes": [10] }`; old codes stop working |
| DELETE | `/api/auth/mfa` | `{ "password" }` | `{}`; turns two-factor off; password checks throttled per user (also `recovery_codes`) |
| GET | `/api/auth/trusted_networks` (admin) | – | `{ "networks": [cidr], "your_ip", "via_relay", "trusted_here" }`; sign-ins from these networks skip the two-factor code (password still required). Relay traffic (`x-alfred-via: relay`, stamped by the hub-side tunnel) is never trusted |
| PUT | `/api/auth/trusted_networks` (admin) | `{ "networks": [cidr] }` | same as GET; 400 on invalid or too-wide ranges (< /8 IPv4, < /32 IPv6) |
| GET | `/api/auth/blocked` (admin) | – | `[{ "key","failures","last_failure","retry_in" }]`; `key` = `ip`, `ip\|username` or `mfa\|user_id`; last 24 h, in memory. Active backoffs also raise a `security:logins:*` repair |
| DELETE | `/api/auth/blocked/:key` (admin) | – | `{ "cleared": n }`; an ip key also clears its `ip\|username` pairs |
| POST | `/api/auth/logout` | – | `{}` |
| GET | `/api/auth/me` | – | `User` (incl. `language`: own pick or absent) + `locale` (resolved UI/AI language) + `capabilities: { configure, admin, approve, owner, sensitive, all_entities }` (what the UI may offer) + `session: { guest_link, kiosk, chat, expires_at }` when signed in from a guest link |
| PATCH | `/api/auth/me` | `{ "language"?: "uk" \| null, "appearance"?: { theme?, accent?, mode? } \| null }` (absent = unchanged, null = follow the hub) | `User` + `locale`; 400 for a language the hub has not enabled, an unknown theme or a non-`#rrggbb` accent |
| GET | `/api/themes` | – | `{ themes: [{ id, builtin, light, dark }], default: { theme?, accent?, mode? }, custom }` (any signed-in session; docs/themes.md) |
| PUT | `/api/themes/default` | `{ theme?, accent?, mode? }` | admin: hub default appearance; same shape as GET |
| PUT | `/api/themes/custom` | JSON object or JSON / YAML text `name → { light: {var: value}, dark: {…} }` | admin: replaces custom themes; 400 lists every invalid entry, one per line |
| GET | `/api/i18n` (public) | – | `{ locale, hub, locales: [{ code, name, dir, enabled }] }`; `locale` from Accept-Language among enabled languages |
| GET | `/api/auth/tokens` | – | `[{ "id","name","created_at","last_used_at","kind":"session"\|"long_lived" }]` |
| POST | `/api/auth/tokens` | `{ "name" }` | `{ "id","name","token" }` (token shown once); 403 restricted / guest (also `POST /api/remote/pair`) |
| DELETE | `/api/auth/tokens/:id` | – | `{}` |
| POST | `/api/auth/password` | `{ "password", "current_password" }` | `{}`; revokes all other tokens of the caller (sessions + long-lived). Wrong current password: 403; throttled per user (429). Guests / guest-link sessions: 403 |
| POST | `/api/auth/revoke_all` | – | `{ "revoked": n }`; revokes all of the caller's tokens except the one used |
| GET | `/api/users` (admin) | – | `[User]` |
| POST | `/api/users` (admin) | `{ "username","password","name","role"?, "scope"?, "local_only"?, "expires_at"? }` (`is_admin` still accepted: true → admin) | `User`; 403 when the caller may not hand out that role (admins: member / restricted / guest; owner: admin too; never a second owner); 400 guest without `expires_at` |
| PUT | `/api/users/:id` (admin) | `{ "name"?, "role"?, "is_admin"?, "scope"?, "password"?, "local_only"?, "expires_at"? }` | `User`; 403 on the owner (by anyone else), on admins (by admins), own role change, promotion to admin by an admin, `role: "owner"` (use transfer); 400 `cannot demote the last admin`; password change revokes all that user's tokens (sessions + long-lived) |
| DELETE | `/api/users/:id` (admin) | – | `{}`; 403 owner, self, admins (by admins) |
| DELETE | `/api/users/:id/mfa` (admin) | – | `{}`; turns off that user's two-factor (lost phone + codes); same who-manages-whom rule |
| POST | `/api/users/:id/transfer_ownership` (owner) | – | new owner `User`; target must be an admin; caller becomes admin |
| GET | `/api/users/:id/view_as` (admin) | – | What that user may see and do, evaluated read-only with the same compiled permissions every request uses (no token minted, no impersonation): `{ user:{id,name,role,expired}, role, all, counts:{total,visible,controllable,sensitive,hidden}, areas:[{id,name,visible}], sensitive:[entity_id], entities:[{entity_id,name,area_id?,control,sensitive,sensitive_control}] }` (visible entities only; `control` = ordinary actions, `sensitive_control` = unlock / disarm / open) |

`User = { "id","username","name","role","is_admin","scope","local_only"?,"expires_at"?,"mfa" }` (the TOTP secret is never serialized). `is_admin` = role is owner or admin; kept for one release for older clients.

### Users and roles

- Roles: `owner` (one; created at onboarding; can't be demoted or deleted; hands over with transfer) > `admin` (settings, integrations, users up to member) > `member` (whole home) > `restricted` (only its scope) > `guest` (restricted + `expires_at`; expired guests can't sign in, tokens stop).
- `Scope = { "all", "areas", "floors", "entities", "deny", "sensitive", "view_only", "temporary"? }` (`temporary`: see "Temporary access"): `all` (members) = every entity; `areas` / `floors` (ids or names) / `entities` (ids, `domain.*`) add; `deny` always wins; `view_only` = visible, not controllable; `sensitive` = domains a member may operate (`lock`, `alarm_control_panel`, `siren`, `cover` (garage/door/gate opening), `valve` (opening), `camera`, `person`, `device_tracker`). Restricted / guest: never `all`, never sensitive. Owner / admin: scope ignored.
- Hidden without a grant: cameras, persons, device trackers (also for members).
- `local_only`: requests through the remote relay → 401.
- Upgrade (schema 2, once): `is_admin: true` → admin (the oldest one → owner), `false` → member with `sensitive: ["lock","alarm_control_panel","cover"]` (keeps what they had) + inbox notice for the owner "Review what household members can unlock". Records keep `is_admin`, so an older hub still reads them. Existing tokens keep working, capped by the role.
- Enforced everywhere (REST, WS, assistant, MCP, voice, templates): reads filtered (states, entities, devices, areas, history, logbook, statistics, automations / scripts / scenes lists, templates see only visible entities); out-of-scope single-entity reads → 404. History / logbook / statistics look-back per role: `history_hours` in Security settings (restricted / guest 24 h, members unlimited by default; admins always unlimited). Logbook entries without an entity: admins only. Energy config / summary: `all` scope only.
- Guest links: see "Guest links" below.
- Service calls (one choke point): targets expanded (`area_id`, `device_id`, `entity_id: all`); expanded entities count only when the service acts on their domain (`light.turn_on` on a room with a lock acts on the light), except cross-domain services (`homeassistant.*`, `scene.*`, `script.*`, services with their own handler), which count every expanded entity. Any denied target → whole call 403 (message names visible ids only). Explicit ids count as listed. Untargeted calls and `all` need `all` scope. Script runs: the caller needs control of `script.<id>` (+ entities passed as fields); steps run as the system. Automations run as the system. Configuring services (`*.reload`, `automation.turn_on|off|toggle`, `scene.apply`, `homeassistant.*` other than turn_on/off/toggle/update_entity, `persistent_notification.dismiss|dismiss_all|mark_read`) are admin-only.

## Core model

```jsonc
// State
{ "entity_id": "light.kitchen", "state": "on",
  "attributes": { "friendly_name": "Kitchen", "brightness": 200, "icon": "lightbulb", "unit_of_measurement": "°C", "device_class": "temperature", "supported_color_modes": ["color_temp","xy"], "supported_features": 44 },
  "last_changed": "2026-12-05T10:00:00Z", "last_updated": "2026-12-05T10:00:00Z",
  "context": { "id": "01J...", "user_id": null, "parent_id": null } }

// Event
{ "event_type": "state_changed", "data": { "entity_id": "...", "old_state": State|null, "new_state": State|null },
  "origin": "local"|"remote", "time_fired": "...", "context": Context }

// EntityEntry (registry)
{ "entity_id","unique_id","platform","name","icon","area_id","device_id","disabled","hidden","aliases"?: [string],
  "options": { "<namespace>": { ... } } }   // e.g. options.ui.widget, options.ui.widget_options; never merged into state
// Area
{ "id","name","icon","floor" }
// Device
{ "id","name","name_by_user"? (set in Alfred, wins over the integration's),"manufacturer","model","sw_version","area_id","platform","identifiers":[...] }
// Service description
{ "domain":"light","service":"turn_on","name":"Turn on","description":"...","fields":{ "brightness": { "description":"0-255","example":200,"required":false } } }
```

Entity domains with UI controls: `light` (on/off, brightness 0-255, color_temp kelvin, rgb_color), `switch`, `fan` (percentage), `cover` (open/close/stop, position 0-100), `climate` (hvac_mode, target temperature, current_temperature), `lock` (lock/unlock), `media_player` (play/pause/volume_set 0-1), `sensor` (read-only, numeric with unit), `binary_sensor` (on/off read-only + device_class), `button` (press), `number` (set_value min/max/step), `select` (select_option, attribute `options`), `input_boolean`, `scene` (turn_on), `script` (turn_on), `automation` (on/off/trigger), `camera` (attribute `entity_picture` URL; proxy / stream / WebRTC / `sign_path` endpoints: docs/cameras.md), `weather`, `sun`, `person`.

States `unavailable` / `unknown` render disabled.

### Capability attributes (HA-standard)

Producers (demo, MQTT discovery, ESPHome, Hue, Shelly, Tuya…) describe what an entity can do with HA's attribute names; `supported_features` is HA's bitmask (same values as HA's `*EntityFeature`, see `core/features.rs`).

| Domain | Attributes | `supported_features` bits |
|---|---|---|
| light | `supported_color_modes`, `color_mode`, `min_color_temp_kelvin`, `max_color_temp_kelvin`, `effect_list`, `effect`; Hue: `gradient_points_capable`, `gradient`, `gradient_mode`, `gradient_modes`, `dynamics_speed`; WiZ: `multicolor_effects` | EFFECT 4, FLASH 8, TRANSITION 32 |
| climate | `hvac_modes`, `hvac_action`, `min_temp`, `max_temp`, `target_temp_step`, `temperature` or `target_temp_low`/`target_temp_high`, `preset_modes`/`preset_mode`, `fan_modes`/`fan_mode`, `swing_modes`/`swing_mode`, `humidity`, `current_humidity`, `min_humidity`/`max_humidity`; `native_schedule: true` if the device runs its own schedule | TARGET_TEMPERATURE 1, TARGET_TEMPERATURE_RANGE 2, TARGET_HUMIDITY 4, FAN_MODE 8, PRESET_MODE 16, SWING_MODE 32, TURN_OFF 128, TURN_ON 256 |
| fan | `percentage`, `percentage_step`, `preset_modes`/`preset_mode`, `oscillating`, `direction` | SET_SPEED 1, OSCILLATE 2, DIRECTION 4, PRESET_MODE 8, TURN_OFF 16, TURN_ON 32 |
| cover | `current_position`, `current_tilt_position`, `device_class` | OPEN 1, CLOSE 2, SET_POSITION 4, STOP 8, OPEN_TILT 16, CLOSE_TILT 32, STOP_TILT 64, SET_TILT_POSITION 128 |
| media_player | `volume_level`, `volume_step`, `is_volume_muted`, `source_list`/`source`, `shuffle`, `repeat`, `media_*` | PAUSE 1, SEEK 2, VOLUME_SET 4, VOLUME_MUTE 8, PREVIOUS_TRACK 16, NEXT_TRACK 32, TURN_ON 128, TURN_OFF 256, PLAY_MEDIA 512, VOLUME_STEP 1024, SELECT_SOURCE 2048, STOP 4096, PLAY 16384, SHUFFLE_SET 32768, REPEAT_SET 262144 |
| remote | `commands: { "<device>": [command, ...] }` (learned/known commands), `learning`, `last_command` | LEARN_COMMAND 1, DELETE_COMMAND 2, ACTIVITY 4 |

Entity services beyond on/off (fields as in HA): `light.turn_on` `brightness`, `brightness_pct`, `color_temp_kelvin`, `rgb_color`, `xy_color`, `hs_color`, `effect` (one of `effect_list`), `transition` (s), `flash` (`short` or `long`); `climate.set_temperature` (`temperature` or `target_temp_low`+`target_temp_high`, optional `hvac_mode`), `set_hvac_mode`, `set_preset_mode`, `set_fan_mode`, `set_swing_mode`, `set_humidity`; `fan.set_percentage`, `set_preset_mode`, `oscillate`, `set_direction`; `cover.*_cover_tilt`, `set_cover_tilt_position`; `media_player.media_stop`, `volume_up`/`down`, `select_source`, `shuffle_set`, `repeat_set`; `remote.send_command` / `learn_command` / `delete_command` (`device`, `command`).

The demo integration showcases all of these: `climate.thermostat` (heat_cool range, presets, fan/swing modes, humidity), `climate.bedroom_radiator` (TRV with a hub schedule), `light.hue_go` (xy + effects), `cover.living_room_blinds` (tilt), `fan.ceiling_fan` (presets, oscillation, direction), `media_player.kitchen_speaker` (sources, shuffle/repeat), `remote.demo_ir` (IR commands; `learn_command` completes after 3 s, `learning` shows progress).

## Errors

Every error: HTTP status + `{ "error": "not_found"|"unauthorized"|"forbidden"|"invalid"|"rate_limited"|"error", "message": "..." }`.
- Limits (docs/security.md › Resource limits): body over the route's limit (1 MiB by default) → 413; body not sent within 30 s → 400; no answer within 120 s → 503 `{ "error": "timeout" }`; too many requests at once → 503 `{ "error": "busy" }` + `Retry-After: 1`. Request headers must arrive within 15 s; too many open connections from one address → connection closed.
- Password checks (sign-in, two-factor, step-up, password change, guest-link PIN): 429 "too many sign-in checks at once; try again in a moment" when the hub is already checking 2 passwords; not counted as a failed attempt.
AI SSE stream errors: `event: error`, data `{ "message" }`.

## REST

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/config` | – | `{ "location_name","latitude","longitude","elevation","time_zone","unit_system":"metric"\|"imperial","language":"uk"?,"languages":["uk",...] (enabled besides en + hub language),"home_radius":100,"map_tiles":{"enabled":false,"url","attribution"} (docs/map.md),"geocoding":{"enabled":false,"url":"https://nominatim.openstreetmap.org"} (address search, docs/map.md),"location_confirmed":false (placeholder location never set: Repairs `system:location`),"version","components":[...] }` |
| PATCH | `/api/config` (admin) | partial of above | config; 400 `config.error.time_zone` (i18n) for an unknown time zone; moving latitude/longitude sets `location_confirmed` |
| GET | `/api/states` | – | `[State]` |
| GET | `/api/states/:entity_id` | – | `State` / 404 |
| POST | `/api/states/:entity_id` (admin) | `{ "state","attributes"? }` | `State` |
| DELETE | `/api/states/:entity_id` (admin) | – | `{}` |
| GET | `/api/services` | – | `[ServiceDesc]` |
| POST | `/api/services/:domain/:service` | `{ "entity_id"?: string\|[string], "area_id"?: string\|[string], ...data }` | `{ "changed_states": [State], "response": any }`; 403 for non-admins on sensitive services (below) and on any target outside the caller's role / scope ("Users and roles") |
| POST | `/api/events/:event_type` (admin; members: `tag_scanned` only) | data object | `{}`; 403 otherwise (forged `state_changed` etc.; restricted users / guests for `tag_scanned` too). Tag automations run as the reporter |
| GET | `/api/history?entity_id=a,b&start=ISO&end=ISO` | – | `{ "<entity_id>": [ { "state","attributes","last_changed" } ] }` |
| GET | `/api/logbook?start=ISO&end=ISO&entity_id=` | – | `[{ "when","entity_id","name","message","domain","context_user_id" }]` |
| GET | `/api/statistics?entity_id=a,b&start=ISO&end=ISO&period=` | – | `period`: `5minute` (short-term tier, last `short_term_keep_days`) \| `hour` (default) \| `day` \| `week` \| `month`; `{ "<entity_id>": [ { "start","mean","min","max","state" } \| { "start","change","state","sum" } ] }` (docs/statistics.md) |
| GET | `/api/statistics/meta` | – | `[{ "entity_id","name","unit","state_class","device_class","has_mean","has_sum" }]` |
| POST | `/api/template` | `{ "template","variables"? }` | `{ "result": string }`; limits (docs/templates.md "Limits"): 2 M instructions, 256 KiB output, 1 MiB per string, 100 k items, 16 MiB built, 5 s; errors add `line`, `start`, `end` (byte offsets) when known; limit errors add `i18n.message` (`template.limit.*`); busy → 429 |
| GET | `/api/template/help` | — | template reference for editors: `{ entries: [{ kind, name, signature, example, returns, hub, alias_of?, description, i18n }] }` (any signed-in user; docs/templates.md) |
| GET/POST | `/api/areas` | `{ "name","icon"?,"floor"? }` | `[Area]` / `Area` |
| PATCH/DELETE | `/api/areas/:id` | partial | `Area` / `{}` |
| GET/POST | `/api/zones` (admin) | `{ "name","latitude","longitude","radius"? = 100,"icon"?,"passive"? }` | `[Zone + entity_id]` / `Zone` (docs/map.md) |
| PUT/DELETE | `/api/zones/:id` (admin) | full zone | `Zone` / `{}` |
| GET | `/api/geocode?q=…&lang=…` (admin) | – | `{ "results": [{ "name","display_name","lat","lon","kind"?,"bbox"?: [s,w,n,e] }] }`; opt-in (`geocoding.enabled`): off → 403 `geocode.error.disabled`, bad query 400, busy 429 + `Retry-After`, server failure 502 (all with `i18n`) |
| GET | `/api/devices` | – | `[Device]` |
| PATCH | `/api/devices/:id` | `{ "name"?,"area_id"? }` | `Device` |
| POST | `/api/services/device/replace` (admin) | `{ "old_device_id","new_device_id","dry_run"? }` | `response`: what moves / cannot, `undo_id` (docs/replace-device.md); refusals 400 with `i18n` |
| GET | `/api/entities` | – | `[EntityEntry]` |
| GET | `/api/entities/:entity_id` | – | `EntityEntry` (404 if neither registered nor live) |
| PATCH | `/api/entities/:entity_id` (admin) | `{ "name"?,"icon"?,"area_id"?,"hidden"?,"disabled"?,"aliases"?: [string],"options"?: { "<ns>": object\|null } }` (aliases used by the offline assistant) | `EntityEntry` |
| GET | `/api/dashboards` | – | `[Dashboard]` |
| PUT | `/api/dashboards/:id` | `Dashboard` | `Dashboard` |
| GET | `/api/dashboards/:id/raw` (admin) | – | `{id, yaml}` (raw config editor, docs/dashboards.md) |
| PUT | `/api/dashboards/:id/raw` (admin) | `{yaml}` (YAML or JSON; HA dashboards map) | `Dashboard`; 400 `{error, message, i18n?, path?, line?, column?}` |
| GET | `/api/dashboard_resources` | – | `{safe_mode, disabled, max_bytes, resources:[{id,name,url,enabled,source:"upload"\|"plugin",plugin?,size?,created_at?,updated_at?}]}` (members: enabled only, no size/dates) |
| POST | `/api/dashboard_resources` (owner, fresh step-up at home too, no phone tokens) | `{name, content, enabled? = true}` (JS module text ≤ 1 MiB; 413 above) | same + `added` |
| PUT/DELETE | `/api/dashboard_resources/:id` (owner) | `{name?, enabled?, content?}` (plugin modules: `enabled` only; not deletable) | same |
| PUT | `/api/dashboard_resources/settings` (owner) | `{disabled}` (load no custom cards) | same |
| GET | `/api/dashboard_resources/files/:id.js`, `/api/dashboard_resources/plugins/:plugin/cards/…` | – (no auth; enabled resources only, 404 in safe mode) | JS module (docs/custom-cards.md) |

`Dashboard = { "id","title","icon","views":[ { "title","type"?,"badges"?,"visibility"?,"cards":[ Card ],"sections"?,"max_columns"? } ] }`; stored as-is (unknown fields kept). View `type`: `masonry` (default) / `sections` (`sections:[{cards, column_span?}]`, card `grid_options {columns, rows}`) / `panel`; stack cards `vertical-stack` / `horizontal-stack` / `grid {columns, square}` (docs/dashboards.md). Errors name the bad value's path (`views[1].sections[0].cards[2]: …`). When no dashboard stored, UI renders an auto-generated one grouped by area. A dashboard with top-level `cards` (older saves) renders as one view.

- `Card = { "type", "title"?, "visibility"?, … }`: `tile`/`entities` `{entities}` · `area` `{area_id}` · `widget` `{entity, widget?, size?, options?}` · `sensor_graph`/`statistics` `{entities, period?}` · `energy` · `markdown` `{content}` · `heading` `{title, heading_style?: "title"|"subtitle", icon?, badges?}` · `activity` `{entities?, area_id?, hours? = 24, limit? = 8, alfred? = true}` (logbook rows + brief items) · `kpi` `{entity, period? = "day" (compare: hour/day/week/month), invert?, icon?}` · `map` `{entities? (persons / device_trackers; default all visible), zones? = true}`. HA `conditional` cards render as their inner `card` with `conditions` as `visibility`. · `custom:<element-name>` `{…}`: a custom card from a dashboard resource; the whole card is its config (docs/custom-cards.md). PUT / `save_dashboard` reject a `custom:` type that is not a valid custom element name.
- HA-style cards (HA config keys; docs/dashboard-cards.md): `history-graph` `{entities, hours_to_show? = 24}` · `logbook` `{entities?, target? {entity_id?, area_id?, device_id?}, hours_to_show? = 24 (≤ 168), max_items? = 10}` · `glance` `{entities: [id | {entity, name?, icon?, tap_action?}], columns?, show_name?/show_icon?/show_state?, tap_action?}` · `picture-elements` `{image | camera_image | image_entity, elements: [{type: state-badge|state-icon|state-label|icon|image, entity?, icon?, style: {left, top} %, tap_action?}]}` · `media-control` `{entity: media_player.*}` · `iframe` `{url, aspect_ratio?}`. PUT / `save_dashboard` check required keys, bounds, element types and URL schemes (http(s) or hub path only).
- `badges = [ entity_id | { "entity","name"?,"icon"?,"visibility"? } ]`: chips above the view (tap → entity dialog).
- `visibility = [Condition]`, all must hold (HA shape): `{condition:"state", entity, state?|state_not? (string or list)}`, `{condition:"numeric_state", entity, above?, below?}`, `{condition:"screen", media_query? | min_width?/max_width? (px)}`, `{condition:"user", users:[id], roles?}`, `{condition:"role", roles:[Role]}`, `{condition:"and"|"or", conditions}`. Evaluated in the browser; unknown conditions hide. Presentation only: entities outside a user's scope never reach the browser, and cards / badges for them are left out.

### Automations

```jsonc
Automation = {
  "id": "morning_lights", "alias": "Morning lights", "description": "", "enabled": true,
  "mode": "single" | "restart" | "queued" | "parallel",
  "max"?: 10, "max_exceeded"?: "warning",  // queued/parallel runs (running + waiting) at once; level of the log line for a dropped trigger (silent, debug, info, warning, error, critical)
  "triggers": [
    { "platform": "state", "entity_id": "binary_sensor.motion", "from"?: "off", "to"?: "on", "for"?: "00:01:00" },
    { "platform": "numeric_state", "entity_id": "sensor.temp", "above"?: 25, "below"?: 30 },
    { "platform": "time", "at": "07:30:00" },
    { "platform": "time_pattern", "hours"?: "*", "minutes"?: "/5", "seconds"?: "0" },
    { "platform": "sun", "event": "sunset" | "sunrise", "offset"?: "-00:30:00" },
    { "platform": "event", "event_type": "...", "event_data"?: {} },
    { "platform": "webhook", "webhook_id": "abc" },
    { "platform": "homeassistant" | "start" },
    { "platform": "template", "value_template": "{{ states('sensor.x') | float > 3 }}" },
    { "platform": "mqtt", "topic": "zigbee2mqtt/button", "payload"?: "single" },
    { "platform": "zone", "entity_id": "person.anna" | [...], "zone": "zone.home", "event"?: "enter" | "leave" },  // in zone = GPS within radius (minus gps_accuracy), else state names the zone ("home" for zone.home)
    { "platform": "tag", "tag_id": "abc" | [...], "device_id"?: "..." | [...] },  // tag_scanned event (POST /api/events/tag_scanned {tag_id, device_id})
    { "platform": "conversation", "command": ["[it's ]party time", "play {album} by {artist}"] },  // typed/spoken sentence; answered before the intent engine / AI agent (never sent to the provider); trigger.sentence, trigger.slots
    { "platform": "device", "domain": "mqtt", "device_id": "mqtt_zigbee2mqtt_0x…", "type": "action", "subtype": "on_press_release" }  // MQTT device_automation triggers (= event trigger on mqtt_device_trigger)
  ],
  "conditions": [
    { "condition": "state", "entity_id": "...", "state": "on" | ["on","home"] },
    { "condition": "numeric_state", "entity_id": "...", "above"?: 1, "below"?: 5 },
    { "condition": "time", "after"?: "08:00", "before"?: "22:00", "weekday"?: ["mon","tue"] },
    { "condition": "sun", "after"?: "sunset", "before"?: "sunrise" },
    { "condition": "template", "value_template": "..." },
    { "condition": "and" | "or" | "not", "conditions": [ ... ] }
  ],
  "actions": [
    { "service": "light.turn_on", "target"?: { "entity_id": "...", "area_id": "..." }, "data"?: { } },
    { "delay": "00:00:05" },
    { "wait_template": "...", "timeout"?: "00:01:00" },
    { "condition": ... },                       // stops sequence when false
    { "event": "my_event", "event_data": {} },
    { "choose": [ { "conditions": [...], "sequence": [...] } ], "default": [...] },
    { "repeat": { "count": 3, "sequence": [...] } },
    { "scene": "scene.movie" },
    { "notify": "message text", "title"?: "..." },
    { "ai": "Prompt for the assistant; it may call tools" },
    { "variables": { "x": "{{ ... }}" } },
    { "set_conversation_response": "Playing {{ trigger.slots.album }}" }  // reply of a conversation-triggered run (default "Done")
  ],
  "recovery"?: { "catch_up_within_min": 0, "retry_attempts": 0, "retry_interval_s": 60, "resume_within_min": 0 },
  "last_triggered": "ISO" | null
}
```

Recovery (Alfred extension, all off by default; UI: automation editor → Recovery):
- Heartbeat `core/alive`: written with the state snapshot every minute + on shutdown; never moved backwards. Gap > 2 min at start = outage.
- `catch_up_within_min`: time / sun triggers missed during the outage → latest one runs once on start if due ≤ N min ago and not already run (`last_triggered`). Trigger data: `catch_up: true`, `scheduled`. Conditions still checked.
- Notification after an outage: which automations were caught up, which missed ones were skipped.
- Clock behind the heartbeat (no time sync yet after a power cut; Pi has no RTC) → no catch-up + "Clock not set" notification.
- `retry_attempts` / `retry_interval_s`: a failing service / device action is retried up to `retry_attempts` times (max 100), `retry_interval_s` apart (default 60, 1 s – 1 day); each failure is a trace step; out of retries → the run fails as before ("gave up after N attempts").
- `resume_within_min`: run saved (`automation_runs/<run>`) when it enters a top-level `delay` ≥ 30 s; deleted when the delay ends or the run is cancelled, kept on shutdown. On start it continues after the delay at its due time if ≤ N min late, the automation is enabled and its actions are unchanged; otherwise dropped + "Interrupted automations" notification. Nested delays (inside choose / repeat / if) and waits are not resumed.
- Conflicts:
  - New trigger while a run of the same automation waits to retry → the retry is cancelled (trace outcome `superseded`) in every mode, then the mode applies as usual.
  - A retry is skipped (trace step `skipped`, run continues) if its target got a successful command from elsewhere (user, other automation, script, schedule, heating) since the first attempt.
  - Caught-up runs start oldest-due first; each late call is skipped if its target got a newer command; a late run's own command counts at its due time, so a later missed trigger still wins over an earlier one.
  - Hub keeps the last command per entity in memory (`Hub::last_command`), reads (`get_*`) excluded. The run counts as running meanwhile (mode `single` ignores new triggers).
- Climate schedules (no settings): failed sends retried with backoff (30 s → 5 min) until the next change point; device back online with a different setpoint → current block re-applied.

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/automations` | – | `[Automation]` |
| POST | `/api/automations` | `Automation` (id optional) | `Automation` |
| GET/PUT/DELETE | `/api/automations/:id` | `Automation` | `Automation` / `{}` |
| POST | `/api/automations/:id/trigger` | – | `{}`; actions run as the caller (docs/security.md "Runs as the caller") |

Saving (POST / PUT automations and scripts) checks the steps against the home; 400 with every problem in `message` (max 8), e.g. `action 1: climate.bathroom_radiator has no presets to pick from (climate.set_preset_mode will not work); action 3: there is no service climate.open_valve`:
- every service exists (`homeassistant.turn_on/off/toggle` and `<domain>.toggle` count); entities, devices, areas, zones and scenes exist and are not disabled (near miss → "did you mean …?")
- domain services only target their own domain (`light.turn_on` on `switch.x` → use `switch.turn_on` or `homeassistant.turn_on`)
- the entity supports it: option lists (`hvac_mode`, `preset_mode`, `fan_mode`, `swing_mode`, select `option`, media `source`, light `effect`), cover position / tilt / stop, climate humidity / temperature / off, `min_temp`–`max_temp`, light dimming / colour, fan speed / oscillation
- templated values are skipped; nested steps (choose, if, repeat, parallel, wait_for_trigger) are checked
- not applied to HA imports, undo or built-in planners (an imported automation may name devices not added yet)
| GET | `/api/automations/:id/traces` | – | `[{ "run_id","started","finished","trigger","steps":[{"path","result","error"}],"error" }]` |
| GET/POST/PUT/DELETE | `/api/scripts[/:id]` | `{ "id","alias","icon","mode"?,"max"?,"max_exceeded"?,"sequence":[actions],"fields"? }` | same pattern |
| POST | `/api/scripts/:id/run` | variables | `{response}`; steps run as the caller: 403 `i18n.message: script.step_not_allowed` at a step the caller may not do, 401 `step_up_required` for a sensitive step from away |

Script `mode` / `max` / `max_exceeded`: same rules as automations for every way a script starts (`script.turn_on`, `script.<id>`, run from UI / AI): `single` ignores a call while running (logged at `max_exceeded`, default warning), `restart` stops the running call, `queued` runs calls one at a time in order, `queued` / `parallel` ignore calls past `max` (default 10). An ignored or stopped call returns `null`. `script.turn_off` stops every run (running and queued). Entity is `on` while any run is.
| GET/POST/PUT/DELETE | `/api/scenes[/:id]` | `{ "id","name","icon","entities": { "light.x": { "state":"on","brightness":100 } } }` | same pattern |

### Blueprints (HA-compatible)

- Instance: automation / script with `"use_blueprint": { "path": "homeassistant/motion_light.yaml", "input": { … } }`; body (triggers, conditions, actions, variables, trigger_variables, mode / sequence, fields) derived at load. Storage keeps only id/alias/description/enabled/recovery + `use_blueprint`; GET returns the instantiated form plus `use_blueprint`. Save fails on missing required input / selector mismatch.
- Built-ins: `automation/homeassistant/motion_light.yaml`, `automation/homeassistant/notify_leaving_zone.yaml` (HA paths, so imported HA automations resolve), `automation/alfred/low_battery_notify.yaml`, `script/alfred/announce.yaml`.

```jsonc
Blueprint = { "domain": "automation"|"script", "path", "name", "description", "author", "min_version", "source_url",
  "builtin": bool, "stored": bool, "imported_at", "input_count", "used_by": [id],
  // details only:
  "inputs": [{ "key","name","description"?,"default"?,"selector": { "<type>": {…} } | null,"section"?,"required" }],
  "sections": [{ "key","name","icon"?,"description"?,"collapsed" }], "yaml" }
```

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/blueprints?domain=` | – | `[Blueprint summary]` |
| GET | `/api/blueprints/:domain/*path` | – | `Blueprint` details |
| POST | `/api/blueprints/import` (admin) | `{ "url"? \| "yaml"?, "path"?, "overwrite"?, "dry_run"? }` | `{ "blueprint", "saved", "errors"?: [{id,error}] }` |
| POST | `/api/blueprints/reimport` (admin) | `{ "domain","path" }` (re-fetch `source_url`, re-instantiate users) | same |
| POST | `/api/blueprints/validate` | `{ "domain","path","input" }` | `{ "valid", "error"?, "resolved"? }` |
| DELETE | `/api/blueprints/:domain/*path` (admin) | – | `{ "deleted": true }`; 409 if in use; built-ins refused |

- URL import: https only; GitHub blob → raw, gist → raw, `community.home-assistant.io/t/…` → first post's YAML code block, `my.home-assistant.io/redirect/blueprint_import?blueprint_url=` → target. Resolved IPs must be public (loopback / private / link-local / CGNAT / ULA blocked, also on redirects) unless `alfred.toml` `[blueprints] allow_private_hosts = true`; no proxy; 20 s timeout; 1 MiB cap.
- YAML: 256 KiB cap, 50 000-node budget incl. alias expansion; only the `!input` tag is accepted.

### Entity options

`options` is free-form per-entity UI/feature configuration, namespaced by top-level key (UI uses `ui`: `{ "widget": "thermostat_dial", "widget_options": {...} }`). PATCH semantics: each namespace in the patch replaces the stored namespace; `null` deletes it; namespaces not mentioned are kept. Namespace names: 1–64 chars `[A-Za-z0-9_.-]`, values must be objects. Total serialized size ≤ 16 KiB (400 otherwise). Stored in the entity registry, returned by `GET /api/entities[/:id]`, never merged into state attributes.

### Climate schedules (hub feature; HA has no native equivalent)

```jsonc
// climate.set_schedule
{ "entity_id": "climate.bedroom_radiator",
  "schedule": {
    "mon": [ { "from": "06:30", "to": "08:30", "temperature": 21 },
             { "from": "17:00", "to": "24:00", "target_temp_low": 19, "target_temp_high": 24, "hvac_mode": "heat_cool", "preset": "comfort" } ],
    "tue": [...], "wed": [...], "thu": [...], "fri": [...], "sat": [...], "sun": [...],   // missing days = no blocks
    "default": { "temperature": 17 } | null,   // target outside blocks; null = leave the thermostat alone
    "enabled": true } }
// → { "native": ["climate.x", ...] }  (entities forwarded to their integration)
// climate.clear_schedule { "entity_id": "climate.bedroom_radiator" }
```

- Block: `from`/`to` `"HH:MM"` local hub time (`to` may be `"24:00"`, exclusive); one of `temperature` or `target_temp_low`+`target_temp_high`, and/or `hvac_mode`, `preset`. Validation: sorted, non-overlapping, `from < to`, ≤ 48 blocks/day, temperatures within the entity's `min_temp`/`max_temp`, `hvac_mode` ∈ `hvac_modes`, `preset` ∈ `preset_modes`; unknown keys rejected.
- Blocks don't span midnight: split as `sun 22:00-24:00` + `mon 00:00-06:00` (same target → no change at midnight).
- Applied at every change point in the hub time zone (DST-safe: times skipped by spring-forward apply at the end of the gap, repeated fall-back times apply once) by calling `climate.set_hvac_mode`, `climate.set_temperature`, `climate.set_preset_mode`; calls use a context whose id starts with `schedule:`. On hub start the current block is applied. Setting a schedule applies the current block immediately.
- Manual change (any `climate.set_temperature|set_hvac_mode|set_preset_mode|turn_on|turn_off|toggle` not from the scheduler, or the device itself changing its target away from the schedule) = temporary override until the next change point; survives restarts.
- State attributes added to the entity (hub overlay, independent of the integration): `schedule` (as stored, normalized), `schedule_active_block` (block + `"day"`, or null), `schedule_next_change` (ISO 8601 with offset, or null), `schedule_override_until` (ISO or null). Disabled schedules (`enabled: false`) are kept and shown but not applied.
- Entities with attribute `native_schedule: true` whose integration registered `<platform>.set_schedule` / `<platform>.clear_schedule` get the (validated) call forwarded as `{ entity_id, schedule }` instead of the hub scheduler.

### Hue

- Lights: `effect_list`/`effect` (v1 `colorloop`; with API v2 also `candle`, `fire`, `prism`, `sparkle`, `opal`, `glisten`, `underwater`, `cosmos`, `sunbeam`, `enchant`, timed `sunrise`/`sunset` — whatever the bulb reports), `supported_features` (FLASH, TRANSITION, EFFECT), `gradient_points_capable` (gradient strips, v2). `light.turn_on` handles `effect`, `transition`, `flash`. API v2 (`https://<bridge>/clip/v2`, same username) is used automatically when reachable; otherwise v1 only.
- Gradients (lightstrips, Play gradient, Festavia; v2 only):
  - Attributes: `gradient_points_capable` (max colours), `gradient` (current colours `[[r,g,b],…]` at full brightness, strip order; absent while the light shows one colour), `gradient_mode` (`interpolated_palette` | `interpolated_palette_mirrored` | `random_pixelated`), `gradient_modes` (what the light offers).
  - Read back from v2 (setup + 30 s refresh) and the v2 eventstream (`/eventstream/clip/v2`, SSE, one connection per bridge, reconnect with backoff 5 s→2 min): gradient updates land at once.
  - `hue.set_gradient` `{ "entity_id": "light.lightstrip", "colors": [[255,0,0],[0,0,255], ...], "mode": "interpolated_palette_mirrored" }` — 2..`gradient_points_capable` colours and/or `mode` (validated against `gradient_modes`); colours clamped into the light's gamut (`color.gamut`); attributes updated optimistically.
  - Scenes: capture (`scene.create`, `save_scene`, editor Capture) stores `gradient` + `gradient_mode`; replay = `light.turn_on` (brightness/transition, no single colour) then `hue.set_gradient` (colours trimmed to the light's limit). Lights without `gradient_points_capable` ignore the field.
  - UI: light dialog › Gradient: 2..N stops (colour wheel per stop, add / remove, move earlier/later via buttons or Alt+←/→), live preview (always LTR = strip order, also in RTL locales), blend mode, Apply.
- Scenes: every room/zone scene on the bridge is a `scene.<group>_<scene>` entity (attributes `hue_group`, `hue_scene_id`, `hue_type` room, zone, …, `entity_id` member lights); `scene.turn_on` (optional `transition`) recalls it on the bridge.

**Sensitive services** (REST + WS `call_service`: admin only; AI: only with `ai.allow_sensitive` and an admin caller): `rest.*`, `rest_command.*`, `shell_command.*`, `command_line.*`, `python_script.*`, `mqtt.publish`, `mqtt.dump`, `scene.create`, `ai.*` (except `ai.ask`), `system.*`, `homeassistant.restart|stop|reload_*`.

**Admin-only services** (not "sensitive"; AI admins may call them unconfirmed), among others: `tuya.cloud_import`, `tuya.refresh_keys` (return local keys; cloud URL only from the region / entry, never from call data), `zigbee2mqtt.set_options` (rewrites Z2M config).

`rest.call` refuses loopback / unspecified / link-local targets (127.0.0.0/8, ::1, 0.0.0.0, 169.254.0.0/16, fe80::/10), also via DNS or redirects, unless `"allow_local": true`. LAN addresses are allowed.

### Integrations & plugins

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/integrations` | – | `[{ "domain","name","description","kind":"builtin"\|"plugin","config_schema": JSONSchema, "configured": bool, "config_flow": bool, "entries":[ConfigEntry] }]`; plugins add `"multi_entry"`, `"plugin": Plugin` (domain = manifest `domain` for multi-entry plugins, else id) |
| POST | `/api/integrations/:domain/entries` | `{ "title","options":{} }` | `ConfigEntry` |
| PUT/DELETE | `/api/integrations/entries/:entry_id` | `{ "title","options" }` | `ConfigEntry` / `{}` |
| GET | `/api/application_credentials` | – (admin) | `[{ "domain","name","console_url","client_id","has_secret" }]` for OAuth2 integrations; the secret is never returned |
| PUT/DELETE | `/api/application_credentials/:domain` | `{ "client_id","client_secret"? }` (admin; empty secret keeps the stored one) | `{}` |
| POST | `/api/oauth2/:domain/authorize` | `{ "redirect_uri","entry_id"?,"title"?,"options"? }` (admin; `entry_id` = reconnect) | `{ "url" }`: provider consent page (PKCE, single-use 15-min `state`) |
| GET | `/api/oauth2/callback` | `?code&state` (no session: `state` is the credential) | HTML "connected" page; entry created or reloaded |
| GET | `/api/spotify/callback` | same as `/api/oauth2/callback` (alias for Spotify apps registered before the generic flow) | same |
| POST | `/api/oauth2/complete` | `{ "url" }` (admin; the pasted redirect URL when the hub wasn't reachable there) | `ConfigEntry` |
| POST | `/api/oauth2/:domain/device` | `{ "entry_id"?,"title"?,"options"? }` (admin; device-code integrations) | `{ "flow_id","user_code","verification_uri","verification_uri_complete"?,"interval","expires_in" }`; device code stays on the hub |
| POST | `/api/oauth2/device/:flow_id` | — (admin; call every `interval` s; earlier calls don't reach the provider) | `{ "status":"pending","interval" }` or `{ "status":"done","entry" }`; 400 declined / expired |

#### Setup flows (admin)

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/api/flows` | `{ "handler": domain, "source"?: "user"\|"discovery"\|"reauth"\|"reconfigure"\|"options", "prefill"?: {}, "entry_id"?, "redirect_uri"? }` | `FlowView` |
| GET | `/api/flows/:flow_id` | – | `FlowView` (poll while `progress`; finished flows stay readable briefly) |
| POST | `/api/flows/:flow_id` | `{ "input"?: {}, "next_step_id"?, "back"?: true }` (menu pick = `next_step_id`; `back` = previous step again) | `FlowView` |
| DELETE | `/api/flows/:flow_id` | – | `{ "aborted": bool }`; then 404 |
| GET | `/api/esphome/firmware` | admin | firmware Alfred can put on an ESP32 board over USB, from the signed release or `<config>/firmware` |
| GET | `/api/esphome/firmware/:id` | admin | one image for a new board, size and SHA-256 already checked |
| PUT | `/api/plugin_entries/:entry_id` | `{ "title"?, "options"?, "enabled"? }` (`********` keeps secrets) | `ConfigEntry` (reloaded) |
| DELETE | `/api/plugin_entries/:entry_id` | – | `{}`; entities + devices removed |
| GET | `/api/plugins/:id/diagnostics` | `?entry_id=` | JSON attachment `{ generated_at, hub_version, plugin, entries, data, logs }`, redacted twice |
| GET | `/api/integrations/entries/:entry_id/diagnostics` | – | JSON attachment; built-in: `{ generated_at, hub_version, integration, entry, devices, entities, data, oauth2? }`; plugin entry: plugin diagnostics; redacted; 404 unknown (same bundle as `/api/diagnostics/config_entry/:entry_id`) |
| GET | `/api/diagnostics/hub` | – | admin; JSON attachment `alfred-diagnostics-hub-<date>.json`: system, health, repairs, counts, integrations, plugins, config (redacted), remote, warn/error logs (docs/diagnostics.md) |
| GET | `/api/diagnostics/config_entry/:entry_id` | – | admin; attachment `alfred-diagnostics-config_entry-<domain>-<id>-<date>.json`: entry bundle + `logs` (plugin entry: + `entry`, `devices`, `entities`, `hub_logs`); 404 unknown |
| GET | `/api/diagnostics/device/:device_id` | – | admin; attachment `alfred-diagnostics-device-<id>-<date>.json`: device, area, config_entry summary, entities (state, attributes, `history_24h`), used_by, logbook_24h, logs; 404 unknown |

- `FlowView` = `{ "flow_id","handler","source","step"?,"can_go_back"?,"type", …step fields, "entry"?: ConfigEntry }`; `type`: `form { step_id, schema, errors?, description?, placeholders?, last_step?, title?, total_steps? }` · `menu { step_id, options:[{id,label}], description?, title?, total_steps? }` · `progress { step_id, progress_action }` · `external { step_id, url }` · `create_entry { title, data }` (+ `entry` with `state`/`error`, secrets redacted) · `abort { reason, description? }`.
- Multi-step: `step` = 1-based number of the step shown (flows in progress); `total_steps` (handler hint) → "Step 2 of 3"; `last_step` → submit label Add/Save instead of Next; `i18n.title` / `i18n.options.<id>` = hub keys of built-in step titles / menu labels. Context of earlier steps kept in the hub.
- Back (`{"back": true}`, only when `can_go_back`): previous form / menu shown again, values entered there as `default`s (secrets empty), context rolled back; 4xx on the first step. No Back past `progress` / `external` / OAuth steps (side effects). Same form re-shown with `errors` keeps the values typed (non-secret) as `default`s.
- Start aborts at once: `single_instance_allowed`, `use_oauth_connect` (OAuth2 integrations: use `/api/oauth2/*`), `plugin_not_ready`. Unknown handler → 404.
- `config_flow: true` integrations (Hue: address → press link button → entry; Shelly: address → password only when the device has one; Jellyfin: server + API key → library user picked from the server's users; SDK v2 plugins) should be added through flows; the others also accept a flow (one form from `config_schema`) besides `POST /api/integrations/:domain/entries`.
- Plugin status `incompatible` (+ `last_error`): API version / `min_hub` / built-in domain mismatch; never started.
- Entry flows (`reauth` / `reconfigure` / `options`): need `entry_id` (handler taken from the entry); result merged into the entry's options, entry reloaded, same id / entities; 4xx when the domain has no such flow (`flows` caps in `/api/integrations`: `{ reauth, reconfigure, options }`).
- Hub defaults: reauth = form of the schema's password fields, or OAuth sign-in again; options = form of declared option keys. Hue: reauth (link button), reconfigure (new bridge address).
- OAuth sign-ins inside flows (plugins with `[oauth2]`, entry reauth): steps `oauth_app` (application credentials form) → `external` `oauth` (consent URL; send `redirect_uri` = this hub's `/api/oauth2/callback` on start). The callback (or `/api/oauth2/complete`, → `{ "flow": true }`) finishes the step; poll `GET /api/flows/:id` while `external`.
- Entry `state`: `loaded`\|`failed`\|`not_loaded`\|`reauth_required`\|`disabled`; `reauth_required` (rejected credentials, revoked sign-in, plugin `request_reauth`) waits for the user (no retries); repairs fix link `#/integrations?reauth=<entry_id>`.
- `/api/application_credentials` lists plugin `[oauth2]` domains too (`plugin: true`); PUT/DELETE accept them.

OAuth2 integrations list `"oauth2": { "console_url","credentials": bool,"device": bool }` in `/api/integrations` (`device`: RFC 8628 sign-in, open link + confirm code; built-in public clients such as tado° need no application credentials) and `"link_state": "linked"|"reauth_required"|"not_linked"` per entry. Tokens live in hub storage (`oauth2/tokens/<entry_id>`), never in entry options; refreshed a minute before expiry, rotated refresh tokens stored on every refresh; a refused refresh (`invalid_grant`) sets `reauth_required` + a notification (UI: Reconnect). Reconnect of redirect-based OAuth entries (built-in and plugin) runs the `reauth` entry flow (`POST /api/flows {source: "reauth", entry_id, redirect_uri}` → hub steps `oauth_app?` → `oauth`, same entry re-linked); Spotify keeps `redirect_uri` = `/api/spotify/callback` (the address existing Spotify apps are registered with); the paste fallback `POST /api/oauth2/complete` answers `{flow: true}` for flow sign-ins. Device-code sign-ins (tado°) reconnect through Configure → Sign in again.
| GET | `/api/integrations/esphome/discover` | – (admin; ~5 s mDNS scan of `_esphomelib._tcp`) | `[{ "name","host","port" }]`, without devices whose host or `<name>.local` is already an `esphome` entry |
| GET | `/api/discovery` | – (admin) | `[{ "id":"domain:unique_id","domain","integration","kind","name","host","port","unique_id","sources":["mdns"\|"ssdp"\|"tuya"\|"mqtt"],"properties":{},"first_seen","last_seen","ignored" }]`; configured devices omitted; ignored ones flagged (also when not currently seen). Live: bus event `discovery_updated` `{ "count": n }` (debounced; refetch the list) |
| POST | `/api/discovery/scan` | – (admin) | `{}`; immediate SSDP M-SEARCH |
| POST/DELETE | `/api/discovery/:id/ignore` | – (admin) | `{}`; ignore list persists across restarts |
| POST | `/api/discovery/:id/flow` | – (admin) | `{ "discovery_id","domain","kind","title","options":{},"entry_id"? }`: pre-filled form for the normal entry / plugin-options endpoints; creates nothing. `entry_id` set for single-instance integrations (Tuya: device appended to the existing entry's `devices`) |
| GET | `/api/zigbee2mqtt` | – (admin) | Zigbee panel: `{ "configured","mqtt_connected","bridge":{base_topic,state,version,commit,coordinator:{type,ieee_address,revision},network,log_level,permit_join,permit_join_end (epoch ms),restart_required,frontend_url},"devices":[{ieee_address,friendly_name,type,model,vendor,description,model_id,manufacturer,power_source,software_build_id,date_code,supported,disabled,interview_state,lqi,battery,last_seen,availability,update,device_id,frontend_url,triggers}],"events":[{time,type,data}] }`; `configured:false` when not set up. Live: `zigbee2mqtt_updated` `{}` (debounced), `zigbee2mqtt_event` `{type,data}` (bridge/event). Actions: `zigbee2mqtt.*` services (docs/zigbee.md) |
| POST | `/api/zigbee2mqtt/networkmap` | `{ "routes"? }` (admin) | Z2M raw network map `{ "nodes":[…],"links":[…] }` (up to 180 s) |
| GET | `/api/homekit/:entry_id` | – | HomeKit Bridge status `{ "name","port","mode","entity_id","paired","pairing_id","config_num","category","connections","accessories":[{aid,entity_id,name,kind}],"needs_accessory_mode":[],"truncated" }`; admins also get `setup_code`, `setup_uri` (`X-HM://`), `controllers:[{id,admin}]` (docs/homekit.md) |
| POST | `/api/homekit/:entry_id/reset` | – (admin) | reset pairing (new identity + setup code); returns status |
| POST | `/api/homekit/accessory` | `{ "entity_id" }` (admin) | create an accessory-mode HomeKit entry (TVs) on the next free port; returns the entry |
| GET | `/api/plugins` | – | `[{ "id","name","version","description","author","status":"running"\|"stopped"\|"crashed"\|"disabled","pid","restarts","entities":n,"last_error","homepage" }]` |
| POST | `/api/plugins/install` | `{ "source": "git URL or local path" }` (owner; fresh step-up) | Plugin |
| POST | `/api/plugins/:id/(start\|stop\|restart\|enable\|disable)` | – (admin) | Plugin |
| DELETE | `/api/plugins/:id` | – (admin) | `{}` |
| GET | `/api/plugins/:id/logs` | – (admin) | `[{ "time","level","message" }]` |

`ConfigEntry = { "entry_id","domain","title","options":{},"state":"loaded"\|"failed"\|"not_loaded","error"? }`

Integration secrets are write-only: `options` values of secret fields (schema properties with `format: "password"`; keys outside the schema named like `password`, `token`, `secret`, `api_key`, `*_key`, `psk`, `auth`) are `"********"` in every integration, plugin and discovery-flow response, admins included.
- Nested too: secret-named keys inside list / object options (Tuya `devices` / `cloud_devices` → `local_key`, `key`) and inside JSON / YAML text options (re-emitted as JSON).
- Reconfigure (`PUT /api/integrations/entries/:id`, `PUT /api/plugins/:id/options`) keeps a stored secret when its key is omitted or `"********"`; `null` clears it.
- Nested `"********"` restored from the stored value: list elements matched by `device_id` / `id` / `unique_id` / `entity_id` / `mac` / `host` / `name`, else by position; untouched text kept verbatim.

- `GET /api/plugins/registry?refresh=1`: refresh (fetch all registries) for admins only; non-admins always get the cached listing, without `errors`.
- Plugin store: archive/registry downloads must be https (http only to localhost) on every redirect hop; public addresses only (SSRF guard, docs/security.md), except entries of a registry on localhost; archives capped at 256 MiB extracted / 20 000 entries; git sources must be `https://` or ssh (`http://` only for localhost; `git://` refused).

### AI

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/ai/config` | – | `{ "provider":"anthropic"\|"openai"\|"ollama"\|"none","model","base_url","api_key_set":bool,"allow_control":bool,"allow_sensitive":bool,"system_prompt_extra","allow_local":bool,"monthly_limit"? }`; `base_url`, `system_prompt_extra` and `monthly_limit` omitted for non-admins; `allow_local`: custom `base_url` may be a local network address (SSRF guard, docs/security.md) |
| PUT | `/api/ai/config` (admin) | same + `"api_key"?` | same |
| GET | `/api/ai/preview` (admin) | – | `{ "sent_to","chat":{ "instructions","data","tools":[name] },"automation":{ "instructions","data" },"insights":{ … } }`: what the saved settings send, see docs/ai-privacy.md |
| GET | `/api/ai/usage` (admin) | – | `{ "month":"YYYY-MM","currency":"USD","cost","today","limit","limit_reached":bool,"unpriced","models":[{ "provider","model","requests","input","output","cost","unpriced" }],"earlier":[{ "month","cost" }] }`: estimated cost, see docs/ai-costs.md |
| POST | `/api/ai/models` (admin) | `{ "provider","base_url"?,"api_key"?,"allow_local"? }` | `{ "models":[{ "id","name","efforts":[],"monthly_cost"? }] }`; `monthly_cost` = rough US dollars |
| POST | `/api/ai/conversation` | `{ "text","conversation_id"? }` | `{ "conversation_id","reply","tool_calls":[{ "name","input","output" }] }` |
| POST | `/api/ai/conversation/stream` | same | `text/event-stream`: `event: delta` `data: {"text":"..."}`; `event: tool` `data: {name,input,output}`; `event: done` `data: {conversation_id, reply}` |
| GET | `/api/ai/conversations` | – | `[{ "id","title","updated_at" }]` |
| GET | `/api/ai/conversations/:id` | – | `{ "id","messages":[{ "role":"user"\|"assistant","text","tool_calls"? }] }`; owner or admin, else 404 |
| DELETE | `/api/ai/conversations/:id` | – | `{}`; owner or admin, else 404 |
| POST | `/api/ai/automation` (admin) | `{ "prompt" }` | `{ "automation": Automation, "explanation" }` (draft, not saved) |
| POST | `/api/ai/insights` (admin) | – | `{ "insights":[{ "title","body","severity":"info"\|"warning","suggested_automation"?:Automation }] }` |

AI permissions: continuing someone else's `conversation_id` fails (owner or admin only). Tools `create_automation` / `set_automation_enabled` are offered to admins only. With `allow_control`, `call_service` is offered, but sensitive actions are refused unless `allow_sensitive` (default false): `lock.*`, `alarm_control_panel.*`, `automation.*`, `notify.*`, `rest.*`, `mqtt.*`, `scene.*`, shell services, opening covers/valves (any service except close/stop/turn_off), and any service whose target resolves to a lock/alarm/automation entity (e.g. `homeassistant.toggle`). Home data is sent to the model as an escaped, truncated `<home_data>` block, not in the system prompt: device counts only, unless `share_overview` (default false) is on or the model runs at home. Config, replies (`done` event too) and stored messages carry `sent_to` (who received the message; absent / null = it stayed home). See docs/ai-privacy.md. `ai.ask` (automations/scripts) runs read-only (no control tools).

### Setup journey ("Next step", see docs/journey.md)

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/journey[?secure=1]` | – | `{ "next": { "id" } \| null, "steps": [{ "id","done":bool,"snoozed_until":RFC3339\|null,"dismissed":bool }] }`; ids `house`, `home_location`, `zones`, `ai`, `secure_connection`, `phone` in suggestion order. `secure=1`: the client's page is already secure (counts `secure_connection` done; it is also done when the hub serves no HTTPS). A new `next` is recorded as shown (≤ 1 new step per local day; the shown one keeps showing until done / snoozed / dismissed) |
| POST | `/api/journey/:id/snooze` | – | same shape; "Not now": hidden 3 days |
| POST | `/api/journey/:id/dismiss` | – | same; "Don't suggest this" |
| POST | `/api/journey/:id/restore` | – | same; undoes dismiss / snooze |

Audience: owner / admins every step; members only `phone` (their own phones); restricted users and guests: GET → `{next: null, steps: []}`, POSTs 403. Unknown id → 404, a step not offered to the caller → 403. `done` is derived from state, never stored. Conversation messages may carry reply-level `hints` (`{kind: "setup", step}`, docs/mcp.md "UI hints").

### Remote access

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/remote` | – | `{ "enabled","relay_url","hub_id","status":"connected"\|"connecting"\|"disconnected"\|"disabled","public_url","shared_origin":bool,"registration_token_set":bool,"last_error" }`; `public_url` = URL advertised by the relay (own origin `https://<hub_id>.<domain>/` when the relay has a domain), else `<relay>/h/<hub_id>/`; `shared_origin` true for the path form |
| PUT | `/api/remote` (admin) | `{ "enabled","relay_url","registration_token"? }` (token: omit = keep, `""` = clear) | same |
| GET | `/api/remote/cloudflare` | – | `{ "enabled","status":"not_installed"\|"stopped"\|"connecting"\|"connected"\|"error","connections","installed","binary","binary_path","version","token_set","public_url","last_error","down_since","connected_since","restarts","arch","origin_url","origin_misrouted","logs"? }` (`origin_url`: service to set in Cloudflare, the loopback tunnel origin, null = not listening; `origin_misrouted`: Cloudflare requests hit another port in the last 15 min); token never returned; `logs` (scrubbed, last 80 lines) for admins only. `GET /api/remote` carries a summary under `cloudflare` (docs/cloudflare-tunnel.md) |
| PUT | `/api/remote/cloudflare` (admin) | `{ "enabled"?, "token"?, "public_url"?, "binary_path"? }` (omit = keep, `""` = clear; token may be the pasted install command) | same; 400 with `i18n.message` `remote.cloudflare.error.*` (token required / invalid, URL not https, path not absolute) |
| POST | `/api/remote/cloudflare/restart` (admin) | – | status |
| POST | `/api/remote/cloudflare/test` (admin) | – | `{ "ok","reason":"ok"\|"unreachable"\|"http_error"\|"other_server","status"?,"error"?,"via_cloudflare"?,"ms" }`: hub requests `<public_url>/api/health?tunnel_nonce=<random>`; `/api/health` echoes the nonce (and `via_cloudflare`) only while that self-test runs |
| POST | `/api/remote/pair` | `{ "name", "base_url"? }` | `{ "url": "<base>#token=...", "token", "remote": bool }` → browser sign-in QR (Settings › Remote access › Browser sign-in link); phone browser opens the web UI logged in. Not the Alfred app pairing (`/api/mobile/pair`, docs/mobile-api.md). `<base>` = relay public_url when connected (Cloudflare Tunnel public URL when the relay is off and the tunnel on), else `base_url` (LAN pairing; http/https only, hash/query stripped); 400 if neither |

### Webhooks / system

- `POST|PUT /api/webhook/:webhook_id` (no auth) → fires `webhook` triggers, body (≤ 64 KiB, else 413) as `trigger.json` / `trigger.data`, query as `trigger.query`, plus `trigger.method`, `trigger.local`. Always 200 (unknown ids too: not enumerable; nothing fires and the body is not read); 429 over 60 calls/min per id or 120/min per client address (IPv6 by /64).
  - `GET|HEAD`: 405 unless a webhook trigger for that id lists the method in `allowed_methods`.
  - Trigger options (HA-compatible): `allowed_methods` (default `[POST, PUT]`; GET / HEAD opt-in), `local_only` (ignore calls via relay / Cloudflare or from public addresses; answer is still 200). Absent `local_only` = `false` so older webhooks keep working remotely; UI and assistant save new webhooks with `true`.
  - Ids: UI and assistant generate 22-char random ids (128 bits); the assistant generates one when `webhook_id` is omitted and returns `webhook_ids`. Shorter ids work; the trigger editor suggests a new one.
- `GET /api/system` → `{ "version","uptime_s","memory_rss_kb","cpu_count","arch","os","entities":n,"automations":n,"plugins":n,"db_size_bytes","config_dir" }` (`config_dir` admin only)
- `POST /api/system/restart` (admin), `GET /api/system/logs?limit=200` → `[{ "time","level","target","message" }]` newest first.
- Hub update: `GET /api/system/update` (admin) → status + `allow_unsigned`, `upload_key`; `POST /api/system/update/check` (admin); `POST /api/system/update/install` (owner, signed online release); `POST /api/system/update` (owner) raw body = `alfred-linux-<arch>.tar.gz` (or bare `alfred` binary), ≤64 MiB, streamed to disk, header `X-Alfred-Signature: <contents of the .sig>` (else 422 `update.error.unsigned`); `PUT /api/system/update/config {allow_unsigned}` (owner, default off)
- `POST /api/import/homeassistant` (admin) `{ "automations"?: yaml, "scripts"?: yaml, "scenes"?: yaml, "blueprints"?: { "automation/<path>.yaml": yaml }, "config_dir"?: "/path/to/ha/config", "dry_run": bool }` → `{ "blueprints"|"automations"|"scripts"|"scenes": { "imported": [id], "skipped": [{id,alias,reason}], "errors": [{index,alias,error}] }, "warnings": [string] }`. Accepts HA automations.yaml (old `platform`/`service` and new `trigger`/`action` keys), scripts.yaml, scenes.yaml. Numeric HA ids → id from alias. Blueprint files imported first (existing paths skipped), then `use_blueprint` automations/scripts validated against them. `config_dir` reads automations.yaml, scripts.yaml, scenes.yaml and `blueprints/{automation,script}/**` from the hub's disk. `!secret`/`!include` → literal + warning. Existing ids skipped.
- `GET /api/backup` (owner) → fresh unencrypted `.tar.gz` of config dir (streamed, not stored).

### Backups (admin; settings, download, upload, restore: owner only)

- `GET /api/backups` → `{ config, status, backups: [{ name, size_bytes, encrypted, created }] }` (newest first)
  - `config`: `{ enabled, every: "daily"|"weekly", at: "HH:MM" (hub local), weekday: 0=Mon…6=Sun, keep, encrypted: bool, copy_to?, webdav?: { url, username, has_password, allow_local }, next }` — passwords never returned
  - `status`: `{ last_attempt, last_ok, last_name, last_size, last_error, warnings: [copy/upload problems], failures, retry_at }`
- `PUT /api/backups/config` (owner) partial patch → overview. `password` / `webdav.password`: string sets, `null` clears, omitted keeps; `webdav.allow_local` (local network URL allowed, SSRF guard) omitted keeps. Encryption password ≥ 8 chars; `copy_to` absolute; `keep` 1–100.
- `POST /api/backups` → make one now → overview (500 + notification on failure)
- `GET /api/backups/{name}` (owner) → download (streamed); `DELETE /api/backups/{name}`; names `alfred-backup-<stamp>.tar.gz[.enc]` only
- `POST /api/backups/upload` (owner) raw body (`.tar.gz` / `.tar.gz.enc`, ≤ 1 GiB, streamed to disk; over → 413) → overview + `uploaded` name
- `POST /api/backups/{name}/restore` (owner) `{ password? }` → decrypts + checks now (422 on wrong password / not a backup), stages `.restore-pending.tar.gz`, restarts; the hub restores it before opening the DB; old DB kept as `alfred.redb.pre-restore`
- Behaviour:
  - Scheduler checks every minute (hub timezone); a slot missed while the hub was off runs at start; failed scheduled backup retries hourly, max 3; notification "Backup failed" / "Backup not copied"
  - Retention: newest `keep` in `.backups/`, in `copy_to`, and on WebDAV (uploads tracked, older ones DELETEd)
  - Encryption: Argon2id key + XChaCha20-Poly1305 in 1 MiB chunks (`ALFREDENC1` header; counter + last-chunk flag in nonce → truncation/reordering detected)
  - `sensor.backup_last`: timestamp of last good backup; attrs `last_attempt, last_error, backup, size_bytes, warnings`
  - CLI: `alfred restore <archive>`; encrypted archives need `ALFRED_BACKUP_PASSWORD`
  - AI tools: `create_backup`, `list_backups`, `configure_backups` (no passwords via agents)

### Reset (owner only; see docs/reset.md)

- `GET /api/reset/plan` → `{ hub_name, allowed_here: false through the relay, methods: ["password","totp"?], staged, last?: { ok, at, erased, error?, warnings, copy_until? }, categories: [{ id, label, description, count, summary, bytes }], users: [{ id, name, username, role, is_you }], dependencies: [{ id, keep, erase: <category> | "*", count, message }] }`
  - Category ids: `accounts sessions ai integrations devices rooms automations dashboards history energy learning chats notifications access_log voice plugins media backups network settings`
  - A dependency applies when `keep` is kept and `erase` is erased (`*`: anything erased); warnings never block
- `POST /api/reset` `{ categories: [id], keep_users?: [user id], backup_first?: true, confirm_name }` → 202 `{ restarting, erase, keep_users, backup?, onboarding, signed_in }`, then restart
  - 403 non-owner; 403 through the relay (home network only, logged as `factory_reset` denied)
  - 401 `step_up_required` (`step_up.action: "system.factory_reset"`) unless the session has a fresh step-up — required even at home; `POST /api/auth/step_up`, then retry
  - 422: `confirm_name` ≠ hub name (case-insensitive), unknown/empty categories, `keep_users` without your own id, unknown user, `backup_first` with `backups` erased; 409 a reset is already staged; 500 backup failed (nothing erased)
  - `keep_users` only counts when `accounts` is erased. Erasing `sessions` keeps the caller's current sign-in when their account is kept
  - Stages `.reset-pending.json` (ids only, no secrets); applied at the next start before anything opens the DB; outcome in `.reset-result.json`, failures as repair `system:reset`
- The UI waits for a new process after reset / restore: `boot_id` read before the request changes (signed in: also `uptime_s` shorter than the wait)

### Terminal (owner only, home network only; see docs/terminal.md)

- `GET /api/terminal`, `POST /api/terminal/enable` / `ticket` `{ password, code? }`, `POST /api/terminal/disable`, `DELETE /api/terminal/session`, WebSocket `GET /api/terminal/ws` (ticket in the first message)

### Repairs (admin)

- `GET /api/repairs` → `{ issues: [{ id, severity: "error"|"warning"|"info", title, description, entities?, fix? }], ignored: n }`, most severe first; computed live
  - Checks: integration can't connect (error + auto-retry countdown) or needs a new login; device offline > 15 min (grouped per device; entities of failed integrations excluded); battery ≤ 15 % / battery-low binary sensor; backup failed / not copied / overdue / none; disk < 1 GB or < 10 % (error < 200 MB / 3 %); clock before 2025; automation whose last run in 24 h errored
  - `fix`: `{kind:"retry", entry_id}` → `POST /api/repairs/{id}/fix`; `{kind:"link", href, label}`; `{kind:"device", device_id}`; `{kind:"entity", entity_id}`
- `POST /api/repairs/{id}/ignore` → hidden until its title/entities change; `DELETE /api/repairs/ignored` un-ignores all
- `POST /api/repairs/{id}/fix` → `{…report, resolved: bool}` (400 when the issue has no automatic fix)
- Integration entries that fail setup retry automatically: 30 s, 1, 2, 5, 10, 15, then every 30 min; login/credential errors (401/403/unauthorized/password/API key…) are not retried (account lockouts)
- AI tools: `list_repairs`, `retry_integration`; `system_health` includes disk + open repairs

### Notifications (inbox; any signed-in user)

- Store: persistent, newest first, max 200 (oldest dropped); `notification_id` replaces an earlier one (HA semantics); an id-less repeat of the newest (same title + message) only refreshes it; title ≤200 / message ≤4000 chars; `link` only `#/…`, `/…` or http(s)
- `GET /api/notifications` → `{ notifications: [{ notification_id, title, message, created_at, read, source: "hub"|"service"|"api"|…, link?, audience? }], unread }`: the caller's view (`audience`: `all` default, `admins`, `{users: [id]}`; `read` per user for non-admins)
- `POST /api/notifications {message, title?, notification_id?, link?, audience?}` → the notification (`source: "api"`); `audience` as above (default `all`; anything else admins only → 403; `{users: []}` or unknown ids → 400); 400 on empty message; 403 restricted / guest
- `POST /api/notifications/{id}/dismiss` · `POST /api/notifications/{id}/read` (404 unknown or not visible to the caller) · `POST /api/notifications/read_all` · `POST /api/notifications/dismiss_all` → `{notifications, unread}`. Admins dismiss / mark read for everyone; other users only hide / mark read their own view.
- Every change fires `persistent_notifications_updated` `{count, unread}` (websocket, user-visible); every create also fires `persistent_notification` `{title, message}` (logbook row)
- Services (HA names): `persistent_notification.create {message, title?, notification_id?, link?}` → `{notification_id}`, `.dismiss {notification_id}`, `.dismiss_all`, `.mark_read {notification_id?}` (all without id); `notify.persistent_notification`, `notify.notify`, `notify.send_message` → `notify.alfred_ui` and hub-internal `hub.notify()` all feed the store
- AI tools: `list_notifications` (read), `dismiss_notification {notification_id | all}` (control)

### Calendars (calendar view; any signed-in user)

- `GET /api/calendars[?start=…&end=…][&entity_id=a,b]` → `[{ entity_id, name, icon?, color?, writable, events?, error? }]` sorted by name: calendars the caller can **view**. `writable` = the calendar supports writes and the caller may control it. `color` = entry option `color` (`#rrggbb`), absent → the UI picks one.
- With `start` + `end` (RFC 3339 or local `YYYY-MM-DD HH:MM`, house time zone; ≤ 100 days; else 400) each row has `events` (`calendar.get_events` shape: `{uid, summary, start, end, description?, location?, rrule?}`, all-day = `YYYY-MM-DD`, end exclusive). View-only users get events too. A failing calendar gets `error` + empty `events`; the rest still answer.
- Writes: `calendar.create_event` / `update_event` / `delete_event` via `POST /api/services/calendar/…` (control permission). `calendar.get_events` also takes several `entity_id`s (response keyed per entity).
- Limits: `in: {days, weeks}` ≤ 36,600 days ahead; `rrule` with `INTERVAL` > 1000, a BYDAY ordinal beyond ±53 or more than 64 BYDAY entries → 400; dates past the supported range → 400.
- Calendar entity attributes added for the view: `writable` (bool), `color` (when set).

### Heating (see docs/heating.md)

- `GET /api/heating` → full glance status:
  - `{configured, mode, effective_mode, headline, price{current,unit}, tariff{price,level,unit}, power_w, power_measured, today{kwh,cost,baseline_cost,saved}, sources[], zones[], plan}`
  - **`power_w`** is the one canonical "heating power now" figure: the total heating draw in W = Σ sources' input power + Σ direct electric emitters.
    - Source input power: measured, or modulation × nominal / efficiency, or stages × stage kW.
    - Direct electric emitters: mats, IR panels, convectors.
  - Use it for every "heating now" chip. `sources[].power_w` and `zones[].power_w` are breakdowns: per-zone values are attributed by valve demand and add up to `power_w`.
  - `power_measured` is true only when every part comes from a power sensor.
- `GET /api/heating/live` → compact per-room render data for the 3D home:
  - `{zones[{id,name,area_id,operative,target,band,state,power_w,power_measured,emitters[]}], sources[], power_w, updated}`
  - `power_w` has the same meaning as above.
- `GET /api/heating/automations` → built-in smart behaviours `[{id,name,enabled,plain,convertible}]`. Disabling one (`heating.set_automation_enabled`) is honoured by the runtime: `house_planner` off = plain thermostats on the comfort band; `window_detection` / `door_holdoff` off = ignored.
- `GET /api/heating/automations/{id}/take_control` (admin) → preview `{id, automations: [Automation], lost: [text]}`; `POST` creates the automations and turns the built-in off → `{id, automations: [{id, alias}], lost}`. Convertible: `auto_away` (presence → `heating.set_mode` away/home), `window_detection` (one automation per zone with contacts → `heating.pause_zone` / `resume_zone`), `valve_exercise` (weekly time trigger → TRVs to 30°). AI: `take_control_heating_behaviour {id, dry_run?}`.
- `GET /api/heating/suggest?area_id=` (admin) → entity candidates per heating role.
- **WebSocket event `heating_updated`**:
  - Payload = the same object as `GET /api/heating`.
  - Fired whenever the plan, mode, or a zone's/source's visible state (state, felt temperature, target, power, window) changes; checked every control tick and immediately on window/door/presence changes.
  - Subscribe with `{"type":"subscribe_events","event_type":"heating_updated"}` instead of polling.

## MCP & agent endpoints
- `/api/mcp` (MCP Streamable HTTP), `/api/mcp/{info,tokens,audit,confirmations}`, `/api/ai/undo`, `/api/oauth/requests/{id}`, `/oauth/*`, `/.well-known/oauth-*`: see docs/mcp.md
- Scoped MCP / OAuth tokens are rejected by every other endpoint

### Guest links

Time-limited access for visitors without an account to type in. An admin creates a link; opening it (and entering its PIN, when it has one) signs that browser in as a `guest` user until the link ends or is revoked.

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/guest_links` (admin) | – | `[GuestLink]` newest first; links that ended more than a day ago are dropped |
| POST | `/api/guest_links` (admin) | `{ "name", "expires_at", "user_id"?, "scope"?, "pin"?, "kiosk"?, "chat"?, "remote"?, "single_use"? }` | `{ "code", "link": GuestLink, "user": User }`; `code` shown once (only its sha256 is stored). 400: `expires_at` missing, past or more than 30 days ahead; PIN not 4–8 digits; `user_id` not a guest, expired, or ending before the link. Without `user_id` a guest account is created (`guest-xxxxxxxx`, random unusable password, `scope` normalized, `local_only = !remote`, `expires_at` = the link's). Defaults: `kiosk` false, `chat` false, `remote` false (home only), `single_use` true |
| DELETE | `/api/guest_links/:id` (admin) | – | `{}`; the link stops working and every session it opened is revoked at once (open WebSockets end within 30 s); 404 unknown |
| POST | `/api/guest/redeem` (no auth) | `{ "code", "pin"? }` | `{ "token", "user": User, "link": { name, expires_at, kiosk, chat } }`; 401 `{ "error":"pin_required", "code":"pin_required", "pin_required": true }` when the link has a PIN and none was sent; 401 wrong PIN / unknown, expired, revoked or already used link / home-only link through the relay; 429 backoff (unknown codes: 20 free per client ip; wrong PINs: 5 free per link from any address, plus the ip counter; then 30 s doubling to 1 h) |

| GET | `/api/invites` (admin) | – | `[Invite]` open invites (expired ones dropped) |
| POST | `/api/invites` (admin) | `{ "role"?: "member"\|"admin", "name"?, "days"? }` | `{ "code", "url": string \| null, "invite": Invite }`; `code` shown once (256-bit, only its sha256 stored). Default member, 7 days (1–30); ≤ 50 open. 403 admin role unless owner; 400 other roles (guests: guest links). `url` = `<remote url or request Origin>/#invite=<code>`; null when neither is a valid http(s) origin |
| DELETE | `/api/invites/:id` (admin) | – | `{}`; admin invites: owner only; 404 unknown |
| POST | `/api/invites/check` (no auth) | `{ "code" }` | `{ name, role, expires_at, home }`; 404 `invites.error.invalid` unknown / expired / revoked / used / creator lost the right; 429 `invites.error.too_many` |
| POST | `/api/invites/accept` (no auth) | `{ "code", "username", "password", "language"? }` | `{ "token", "user": User }` (session); invite deleted in the same lock as the account is created (single use). 400 bad username / password / language (invite stays open); 404 / 429 as check (20 free bad codes per client ip, then 30 s doubling) |

`Invite = { id, name, role, expires_at, created_at, created_by }` (never the code). UI link `#invite=<code>` (fragment, stripped on open). An invite dies when its creator is deleted or loses the right to create it.

`GuestLink = { id, name, user_id, expires_at, kiosk, chat, remote, single_use, has_pin, created_at, created_by, uses, last_used_at, sessions, expired }` (never the code or PIN).

Sessions from a link: kind `session`, expiry = the link's (or the guest's, if earlier), never slides; carry the link's limits: home only unless `remote` (relay → 401), `chat: false` → 403 on `/api/ai/*`, `/api/services/ai/*`, `/api/voice/*` and WS `ai.*` calls / voice runs; never accepted by `/api/mcp`. The UI link is `<ui url>#guest=<code>` (fragment: never sent to the server, removed from the address bar on open); `kiosk` sessions get the dashboard only.

Guest accounts are deleted `guest_cleanup_days` (Security settings, default 7) after they ended, with their links and tokens; logged as `guest_cleanup`.

### Access log

Who signed in, what they unlocked, which links were opened, who changed access. Admins only.

| Method | Path | Query | Response |
|---|---|---|---|
| GET | `/api/audit` (admin) | `user_id`, `kind` (comma list), `outcome` (`ok` / `denied` / `failed`), `since`, `until` (RFC 3339), `limit` (default 50, ≤ 200), `before` (the previous page's `next`) | `{ "entries": [AccessEntry] newest first, "next": id \| null, "kinds": [kind] }` |

`AccessEntry = { id, at, kind, outcome, user_id?, user?, source: "local"\|"relay"\|"system", ip?, surface? (rest, ws, assistant, mcp, link, camera), target?, target_id?, action?, reason? }`.

Kinds: `sign_in` (ok / failed; an unknown username is not recorded, only "unknown account"), `sign_out`, `token_create`, `token_revoke`, `password_change`, `mfa_change`, `guest_link_create`, `guest_link_redeem` (ok / failed: wrong PIN, used, expired, home only, too many attempts), `guest_link_revoke`, `invite_create` (ok / denied), `invite_accept` (ok / failed: invalid or throttled code), `invite_revoke`, `user_create`, `user_update` (role, scope, name, password set, home only, end date), `user_delete`, `guest_cleanup`, `ownership_transfer`, `grant_add`, `grant_remove`, `grant_expired`, `service_call` (sensitive actions only: locks, alarm, entry covers / valves, sirens; from REST, WS, the assistant and MCP; ok / failed / denied), `approval` (assistant approvals and declines in the app), `camera_view` (snapshot / stream / live view; one entry per user and camera per 10 min), `step_up`, `access_denied` (admin-only endpoints refused), `security_settings`, `terminal` (`action`: `enable` / `disable` / `open` / `close`; ok / failed: wrong password / denied).

- Never logged: passwords, PINs, codes, tokens, link codes. Free text is cut to 200 characters and token-like words are replaced by `[redacted]`.
- Refusals (`denied`) are rate-limited: one per person and action per minute.
- Storage: entries buffered in memory and written in batches (every 15 s or 64 entries, no fsync per entry; at most 15 s lost on power loss). Kept `audit_days` (default 90), at most 20,000 entries; pruned hourly.

### Security settings

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/security` (admin) | – | `SecuritySettings` + `audit_entries` (count) |
| PUT | `/api/security` (admin) | `SecuritySettings` | same; 400 out of range. Logged as `security_settings` |

`SecuritySettings = { "step_up": true, "step_up_minutes": 5 (1–60), "audit_days": 90 (7–365), "history_hours": { "member": null (unlimited) \| 1–8760, "restricted": 24 (1–720), "guest": 24 (1–720) }, "guest_cleanup_days": 7 (1–90) }`. `history_hours` limits how far back history, logbook and statistics go per role (admins: unlimited).

### Account changes need a fresh password

- Creating / editing users, temporary grants, invites, guest links, tokens (`POST /api/auth/tokens`, `/api/mcp/tokens`), phone / remote pairing, `POST /api/auth/mfa/enable`, `DELETE /api/users/{id}/mfa`: 401 `step_up_required` (`step_up.action: "Changing accounts and access"`) unless the session has a fresh step-up, at home too. Signing in with the password counts. Phone tokens: 403
- `PUT /api/users/{own id}` with `password` → 403 (use `POST /api/auth/password`); `DELETE /api/users/{own id}/mfa` → 403 (use `DELETE /api/auth/mfa`); an admin lifting their own `local_only` / `expires_at` → 403

### Code, backups and updates need a fresh password

- Owner only, 401 `step_up_required` (`step_up.action: "Installing, restoring or moving data"`) without a fresh step-up, at home too; phone tokens: 403: `GET /api/backups/{name}`, `PUT /api/backups/config`, `POST /api/backups/upload`, `POST /api/backups/{name}/restore`, `POST /api/system/update`, `POST /api/system/update/install`, `PUT /api/system/update/config`, `POST /api/plugins/install`, `POST /api/plugins/registry/install`, `PUT /api/plugins/registry`
- `command_line` entries (`POST /api/integrations/command_line/entries`, `PUT /api/integrations/entries/{id}` of one): admins 403; owner needs a fresh step-up (`step_up.action: "Commands on the hub"`)
- `PUT /api/backups/config` with a new WebDAV address (scheme, host, port) or user and no `password`: the saved password is cleared, enter it again

### Step-up from away

Unlocking (`lock.*` except `lock.lock`), disarming (`alarm_control_panel.*` except `alarm_arm_*`) and opening entry covers (garage / gate / door) or valves through the remote relay need the password or an authenticator code entered within the last `step_up_minutes` on that session. At home nothing changes. Off with `step_up: false`.

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/auth/step_up` | – | `{ enabled, window_minutes, remote, required_here, fresh_until, methods: ["password", "totp"?] }` |
| POST | `/api/auth/step_up` | `{ "password" }` or `{ "code" }` (6-digit authenticator code; recovery codes not accepted) | `{ "fresh_until" }`; 400 wrong password / code (never 401: the app stays signed in); 429 backoff (as sign-in) |

- Without a fresh step-up, REST `POST /api/services/…` → 401 `{ "error": "step_up_required", "code": "step_up_required", "message", "step_up": { "action": "lock.unlock", "window_minutes", "methods" } }`; WS `call_service` → error code `step_up_required` with the same `step_up` object. Nothing runs. Retry after `POST /api/auth/step_up`.
- Scripts, scenes and manual automation runs (`/api/scripts/:id/run`, `script.*` / `scene.*` / `automation.trigger` services, AI / MCP tools): checked before the first step — any sensitive step inside (also in called scripts / scenes) → same 401, nothing runs.
- Bound to the session token, kept in memory (a hub restart asks again).
- Assistant / MCP: such an action requested from away (in-app chat through the relay, or an MCP client through the relay) is always held for approval, even for tokens allowed to act without confirmation; the `confirm_action` echo token and MCP elicitation are refused for it (result `approve_in_app: true`). Approving it in the app from away (`POST /api/mcp/confirmations/{id}/approve`) needs a fresh step-up (401 `step_up_required`; the item stays pending). New tokens and users (`create_token`, `create_user`) are held the same way from anywhere.

### Temporary access

Extra access that ends on its own (members, restricted users, guests; not admins).

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/api/users/:id/grants` (admin) | `{ "kind": "area"\|"entity"\|"sensitive", "value", "hours"? \| "expires_at"?, "note"? }` | `{ "user": User, "grant": TempGrant }`; 400 past / more than 30 days, beyond the account's end, 20 grants already, restricted / guest `sensitive` not one exact entity or longer than 24 h |
| DELETE | `/api/users/:id/grants/:grant` (admin) | – | `{ "user": User }` |

`TempGrant = { id, kind, value, expires_at, note, created_by, created_at }`, stored in `scope.temporary` (scope edits keep it; only these endpoints change it). `area`: a room; `entity`: an entity id or `domain.*`; `sensitive`: unlock / open — for members a domain or an entity, for restricted users and guests one exact entity (and its visibility). Permissions use active grants only; a timer rebuilds them the moment a grant ends (open WebSockets and subscriptions follow). Logged as `grant_add`, `grant_remove`, `grant_expired`.

## WebSocket `GET /api/websocket`

JSON text frames. HA-compatible flavour.

```
S→C {"type":"auth_required"}
C→S {"type":"auth","access_token":"..."}
S→C {"type":"auth_ok","version":"..."} | {"type":"auth_invalid","message":"..."}
```
`auth_required` carries no version (nothing about the hub before sign-in); `auth_ok` does.
Token also accepted as `?access_token=` query (browser) — first frame then skipped and server sends `auth_ok` directly. `local_only` accounts and home-only guest-link sessions get `auth_invalid` through the relay. A connection re-checks its token every 30 s and closes with `{"type":"auth_invalid","message":"session ended"}` once it was revoked or expired.

Limits per connection: 256 subscriptions (`too_many_subscriptions`); reusing a subscription `id` replaces (stops) the previous one; 32 concurrent `call_service` (`too_many_calls`). `call_service` of a sensitive service, or of a target outside the caller's role / scope, by a non-admin → `unauthorized` (same rules as REST, "Users and roles"); unlock / disarm / open through the relay without a fresh step-up → `step_up_required` (see "Step-up from away"). Role, scope and temporary-access changes apply to open connections at once. `render_template` has the `/api/template` limits.

Non-admins (WS):
- `fire_event` → `unauthorized` except `tag_scanned` for members (restricted users / guests: `unauthorized`; as `POST /api/events`).
- `subscribe_events` limited to (non-admins): `state_changed`, `automation_triggered`, `automation_reloaded`, `script_started`, `scene_reloaded`, `component_loaded`, `core_config_updated`, `service_registered`, `service_removed`, `themes_updated`, `panels_updated`, `lovelace_updated`, `*_registry_updated` (area, device, entity, floor, label, category, repairs_issue), `persistent_notifications_updated`, `homeassistant_started`, `homeassistant_stop`, `house_updated`, `heating_updated`, `mcp_confirmation_created`, `mcp_confirmation_resolved`. Other type → `unauthorized`; no `event_type` → only these.
- `call_service` events (who did what, with codes): admins only. `state_changed`, `automation_triggered`, `script_started` events and `get_states` / `subscribe_entities`: only entities the caller can see.

Commands (every command carries an integer `id`, response echoes it):

```
C→S {"id":1,"type":"get_states"}                                → {"id":1,"type":"result","success":true,"result":[State]}
C→S {"id":2,"type":"subscribe_events","event_type":"state_changed"?}  → result null, then
S→C {"id":2,"type":"event","event":Event}
C→S {"id":3,"type":"unsubscribe_events","subscription":2}
C→S {"id":4,"type":"call_service","domain":"light","service":"toggle","service_data":{},"target":{"entity_id":"light.x"}}
C→S {"id":5,"type":"subscribe_entities"}  → S→C {"id":5,"type":"event","event":{"a":{entity_id:State}}} initially, then {"c":{entity_id:State}} changes, {"r":[entity_id]} removals
C→S {"id":6,"type":"ping"}                → {"id":6,"type":"pong"}
C→S {"id":7,"type":"render_template","template":"..."} → result string (error: `template_error` + `line` / `start` / `end` when known)
errors: {"id":n,"type":"result","success":false,"error":{"code":"not_found","message":"..."}}
```

## Process plugin protocol (stdio, JSON lines, JSON-RPC 2.0)

See `docs/plugins.md`.

## Relay tunnel protocol

See `docs/remote.md`.
