# Security model (hub)

This page: threat model, who may do what, and how the hub enforces it. Design notes for roles and scopes: [design/user-roles.md](design/user-roles.md). Reporting a problem: [SECURITY.md](../SECURITY.md). Revision 2026-12-21.

## Threat model

### Assets
- Control of the home: switches, heating, scripts, automations; above all locks, alarm panels, garage / gate / door covers, valves
- Cameras and pictures; location and presence history (people, phones, router presence, what the hub learned about routines)
- Credentials: passwords (argon2 hashes), two-factor secrets, sessions and tokens, integration keys and cloud tokens, AI provider keys, the phone push key, backup passwords
- The hub machine itself (the hub's service user and what it can read)

### Actors and trust
- **Owner**: fully trusted; may run code on the hub (plugins, `command_line`, terminal, updates, backups / restores) and in everyone's browser (custom dashboard cards)
- **Admins**: trusted to configure the home and manage members; not trusted with code on the hub, backups / restores or other admins
- **Members**: whole home by default (scope can narrow it); unlock / disarm / open, cameras and presence only when granted
- **Restricted users, guests, guest links**: only their scope, never sensitive domains (one-entity temporary grants aside); guest links home-only unless the admin allowed away
- **Assistant** (in-app AI): acts as the person chatting; its input (home data, names, web pages) may carry prompt injection → treated as untrusted
- **MCP clients**: act through a token capped by the user's role and scope at use time; same injection risk
- **Phones** (Alfred app): act as their user; cannot mint credentials or change accounts
- **Plugins**: fully trusted code once installed (run as the hub's user); their JSON-RPC calls into the hub are scoped
- **Devices and services on the LAN**: may be compromised or lie; the hub limits what their data can reach (outbound fetch guard, parsers, limits)
- **Internet**: reaches the hub only through the relay, Cloudflare Tunnel, a reverse proxy or port forwarding → counted as away from home
- **Relay / Cloudflare operator**: forwards traffic; authentication stays on the hub
- **Update channel** (GitHub releases, mirrors): untrusted transport; only builds signed with the release key install

### Trust boundaries
- Browser / app / MCP client ↔ hub API: every call authenticated (bearer token) and checked as its caller
- Home network ↔ away: decided once per request, fail closed ([Away from home](#away-from-home-apiis_remote))
- Agent (model) ↔ person: sensitive actions wait for a person unless the token / assistant setting allows acting without asking; unlock / disarm / open always wait ([Assistant / MCP](#assistant--mcp))
- Plugin JSON-RPC ↔ hub: declared scope only ([Plugins](#plugins-process-plugins-47))
- Hub service user ↔ root: root update helper checks signatures itself, never runs the new build as root ([Hub updates](#hub-updates-docsupdatesmd))
- Hub ↔ outbound addresses from settings or device data: [SSRF guard](#outbound-fetchers-ssrf-guard-49-cratesalfredsrcnet_guardrs)

### What Alfred defends against
- Members, restricted users and guests doing more than their role / scope → one permission check on every surface ([Who may do what](#who-may-do-what), [Services](#services-deny-by-default))
- A stolen session used from outside → step-up for unlock / disarm / open from away, home-only accounts and links ([Away from home](#away-from-home-apiis_remote))
- Admins running code on the hub or taking the whole database → owner-only code (also custom dashboard cards, which run in every viewer's session), backups, restores, updates, with a fresh password ([Backups](#backups), [Hub updates](#hub-updates-docsupdatesmd), [Terminal](#terminal-docsterminalmd-terminal-apiterminalrs))
- Prompt injection driving the assistant or an MCP client → data wrapped and marked as data; sensitive actions held for a person (unless allowed); unlock / disarm / open never on the model's word ([Assistant / MCP](#assistant--mcp), [Runs as the caller](#runs-as-the-caller-scripts-scenes-automations-44))
- Guessing passwords, codes, PINs → throttles per address and per account ([Accounts](#accounts))
- Credential theft spreading: phone tokens and guest links cannot mint credentials; account changes need a fresh password ([Accounts](#accounts))
- Server-side request forgery through URLs in settings or device data → [SSRF guard](#outbound-fetchers-ssrf-guard-49-cratesalfredsrcnet_guardrs)
- Cross-site attacks on the web UI → bearer tokens only (no cookies), CSP, framing limited ([HTTP headers](#http-headers-every-response))
- Overload of a 1 GiB hub → connection, body, time and parser limits ([Resource limits](#resource-limits-hub-on-a-1-gib-raspberry-pi-2-servers-apilimitsrs))
- Tampered updates or installs → Ed25519 release signatures, root helper verifies ([Hub updates](#hub-updates-docsupdatesmd))
- Compromised dependencies or CI → pinned actions / images, scans, provenance ([Supply chain](#supply-chain-ci-dependencies-releases))
- Hub process compromise spreading on the machine → systemd sandbox, own user ([Service hardening](#service-hardening-deployhubalfredservice))

### Not defended (assumptions)
- Root or the hub's service user on the hub machine: full control (reads every stored secret)
- Someone with physical access to the hub or its storage (backups can be encrypted; the live data folder is protected only by file permissions)
- A malicious plugin the owner installed, or a malicious `command_line` command the owner set up
- The owner acting against the household
- Devices that lie about their own state (a sensor reporting "closed"); integrations trust the device protocol they speak
- A relay or Cloudflare operator reading forwarded traffic (TLS ends there; use Tailscale / WireGuard to avoid)
- Compromise of the maintainer's release signing key
- Third-party clouds an integration uses (AI provider, Tuya, push services): their own security

## Who may do what

| | owner | admin | member | restricted | guest / guest link |
|---|---|---|---|---|---|
| See / control devices | all | all | scope (default all) | scope | scope |
| Unlock, disarm, open entry; cameras, presence | ✓ | ✓ | when granted | one entity, temporary grant | one entity, temporary grant |
| Configure (integrations, automations, dashboards, areas, remote access, security settings) | ✓ | ✓ | – | – | – |
| Users: members, restricted, guests, guest links, invites | ✓ | ✓ | – | – | – |
| Users: admins, admin invites, ownership transfer | ✓ | – | – | – | – |
| Approve others' held assistant / MCP actions | ✓ | ✓ | own only | own only | own only |
| Own tokens / MCP tokens | ≤ admin | ≤ admin | ≤ control | – | – |
| Pair phones, browser sign-in links | ✓ | ✓ (users they manage) | own | – | – |
| `tag_scanned` events | ✓ | ✓ | ✓ | – | – |
| Backups: list, back up now, delete | ✓ | ✓ | – | – | – |
| Backups: settings, download, upload, restore | ✓ | – | – | – | – |
| Updates: status, check | ✓ | ✓ | – | – | – |
| Updates: install, upload, allow unsigned | ✓ | – | – | – | – |
| Plugins: configure, start / stop, remove | ✓ | ✓ | – | – | – |
| Plugins: install, plugin sources | ✓ | – | – | – | – |
| Custom dashboard cards: upload, enable, delete | ✓ | – | – | – | – |
| `command_line` entries, Cloudflare `binary_path`, terminal, factory reset | ✓ | – | – | – | – |

- Owner-only code / data actions and account changes need a fresh password or authenticator code (at home too); phone tokens refused
- Guest-link sessions: chat off unless the link allows it; never MCP; home only unless the link allows away
- Phone tokens: their user's rights, minus MCP, credential and account-change endpoints
- Sources: `auth/perm.rs` (`Principal`, `check_call`), `api/mod.rs` (`Admin` / `Owner` extractors, `account_change`, `owner_code_change`), [api.md "Users and roles"](api.md#users-and-roles)

## Services: deny by default
- `ServiceDesc.access` (`core::Access`): `control` (members, own scope) · `home` (whole-home scope only; a target never narrows it) · `configure` · `admin` (default) · `sensitive` (admin + step-up / confirmation)
- `home`: services that read their real target from data (heating zone, person) or act on the whole home — heating, wifi sensing, learning (routines, anomalies, suggestions), brief, moves, savings, smart charge / mow `get`, `house.check` / `fix` / `get` / `describe` / `validate`, onboarding `get`, `automation.explain`, `persistent_notification.create`, `notify.*`. Restricted users, guests and guest links: refused even when they name a device they control
- `control` handler services: entity ids in the call's fields (a speaker for `tts.speak`, a zone switch) count as targets and must be controllable
- `hub.register_service` / `SetupCtx::add_service`: admin, unless the name is a well-known entity service (`light.turn_on`…) → control
- `register_service_access` / `add_service_access(Access::Control, …)`: opt in for member use; plugins: `access` in the service description (Python `service(..., access="control")`, Node `opts.access`)
- Declaration = effective level (`perm::service_access` = `hub.services.access`); no tables on top (#6: moved into the registrations; `auth/perm/access_snapshot.json` + `service_access_never_loosens` guard that no level dropped)
- Sensitive at registration: `rest.call`, `mqtt.publish`, `scene.create`, `zwave_js.*`, `matter.device_command`; admin (explicit / default): router presence (`xiaomi_miwifi` / `unifi` / `fritz` / `openwrt`), `tuya.cloud_import` / `refresh_keys`, every `zigbee2mqtt.*`, heating / wifi_sensing config (`services::ADMIN_ONLY`), onboarding answers, brief undo / pause / keep / evening, smart charge / mow `set` / `remove`, `savings.analyze` / `add_rule`, `persistent_notification.dismiss*` / `mark_read`
- No handler and nothing to route to (not a well-known entity service, no entity of that domain): admin (deny by default; e.g. `onboarding.answer` before onboarding registers)
- No handler, routed to the targeted entities of that domain: `core::services::unregistered_access` — `control`, except configuration (`*.reload`, `automation.turn_on/off/toggle`, `scene.apply`, `homeassistant.*` housekeeping → `configure`) and reserved outside-the-home names (`rest*`, `shell_command`, `command_line`, `python_script`, `mqtt.publish/dump`, `scene.create`, `ai.*` but `ask`, `zwave_js`, `matter`, `system`, `homeassistant.restart/stop/reload_all/reload_core_config` → `sensitive`)
- Plugins: declared `access` raised to at least `unregistered_access` (no member-callable `*.reload`, `shell_command.*`…); scripts: `control` (one named `reload` → `configure`)
- Target-dependent sensitivity (unlock, disarm, opening entry covers / valves, cameras, presence): per entity, `perm::sensitive` in `check_call`, not per service
- Assistant / MCP: `ai::sensitive_service_name` (reserved names) or a declared `sensitive` level → held for a person's approval unless the grant has `allow_sensitive`; `ai.*` never callable by agents
- Member UI audit (#6): member screens call only `control` services; config screens gate on `isAdmin()`. Exception: Home floor plan lets anyone drag a device (`house.move_device`, admin → 403 for members)
- Admin-only entities: `update.*` (firmware), Zigbee2MQTT permit-join switch (`AdminOnlyOwner`) — non-admins cannot operate them via any path
- Same check everywhere: REST, WS, AI / MCP tools (`call_service`, `svc_*` listing), voice, scripts started by users

## Away from home (`api::is_remote`)
- Decided once per request by router middleware (`mark_remote`); every check that asks "away?" (`via_relay`: tokens, `local_only`, guest links, step-up, assistant / MCP / voice approvals, webhooks, onboarding code, trusted networks) reads that one result
- Fails closed — away when any of:
  - relay marker (`x-alfred-via`) or Cloudflare `CF-Connecting-IP`
  - request on the tunnel origin listener (`http.tunnel_port`), also without the Cloudflare header (a Managed Transform or Worker can remove it)
  - client address not on the home network (not loopback / RFC 1918 / link-local / ULA): port forwarding, public IPv6
  - forwarded headers (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`) from a peer not in `http.trusted_proxies`, or a form the hub cannot read
  - from a listed proxy: last `X-Forwarded-For` hop (else `X-Real-IP`) not on the home network
- Internal marker header (`x-alfred-remote`): any client-sent copy dropped, then recomputed
- No peer address (in-process calls only; every listener records one): home
- MCP OAuth metadata on the tunnel origin: configured public address, forwarded headers ignored

## Runs as the caller (scripts, scenes, automations; #44)
- A run started by a person / token / AI / MCP carries an `auth::Actor` (principal + token allowlist + step-up need) on every `ServiceCall` (`hub.call_service_by`); nested scripts, scenes, `script.turn_on`, `automation.trigger`, `scene.apply`, `homeassistant.*` fan-out inherit it
- Every step checked as that caller: service access level, scope / visibility, token allowlist, sensitive targets (step-up), `local_only` / guest (refused via relay before the run starts)
- Refused step → run stops there: 403 `i18n.message = script.step_not_allowed` (`{service}`), trace step error; no later step runs; no retries; earlier steps stay done
- Sensitive steps from away (lock unlock, alarm disarm, opening entry covers / valves): checked before the first step (`automation/stepup.rs` walks steps, called scripts, scenes, device actions) → 401 `step_up_required` with the sensitive action; scenes checked whole before anything applies
- AI / MCP: same walker drives the confirmation / in-app approval gate for `run_script`, `activate_scene`, `trigger_automation`, `call_service`
  - Human approval only (`confirm::Pending.human_only`): in-app assistant (any sensitive action) and unlock / disarm / open entry (any source, also `allow_sensitive`, also at home) get no echo token; `confirm_action` refuses them. Approve = app card / Inbox or MCP elicitation
  - A target or service given by a template counts as unlock / disarm / open whenever it could be one; so do steps that start such an automation (`automation.trigger` / `turn_on`, an event it listens for) or apply such a scene (`automation/stepup.rs`)
  - Every key of a step is judged, device actions by the entity or device they act on, groups by their members; replacing a blueprint, undoing a change, and moving a lock / garage door into another room or a group count too; placing one on the house plan leaves its room as it is
  - Second line: an agent's run carries the step-up need until a person approved it (`Grant::step_up_ok`), so a step the check missed is refused when it runs
  - Summaries: all targets counted, names cleaned (`tools::clean_name`), wrapped in `<alfred_data>` for the model
- Event steps: admins only, except `tag_scanned` (`script.event_not_allowed`)
- `tag_scanned` over REST / WS: members and admins only (restricted / guests 403); automations it triggers run as the reporter (`api::api_event` → `Event::actor`), step-up from away checked before the first step; `tag_id` / `tag_ids` masked for non-admins, trace description without the id
- Groups and switch_as_x fan out as the caller: each member entity checked on its own (a garage door in a "Doors" cover group still needs the garage grant / step-up)
- Saving or enabling automations / scripts with unlock / disarm / open-entry steps: from away needs a fresh step-up (REST); AI / MCP `create_automation`, `save_script`, `save_scene`, `use_blueprint`, `set_automation_enabled` with such steps wait for a person in the app (no echo token), also with `allow_sensitive`
- Reads inside a run (templates, conditions) still see the whole home; only effects are checked
- Triggered, scheduled and system runs stay hub runs (no actor); a caller's runs are not resumed after a restart
- Saving automations / scripts / scenes: admin only (REST, WS, AI) — unchanged, covered by tests
- HomeKit writes run as the integration's "acts as" user (#48), steps included
- Offline intents (voice pipelines, satellites, offline chat fallback): service calls and the scripts / scenes they start run as the speaker (`intents::ACTOR`, `Caller::actor`): signed-in user, else the satellite principal (restricted, own area — never sensitive). No voice ID / per-satellite user yet
  - No confirmation prompt in voice / offline chat: without `ai.allow_sensitive`, sensitive actions and scripts whose steps are sensitive (same walker as the AI confirmation gate, `ai::tools::sensitive_step`) refused up front → reply `voice.sensitive_use_app` ("do that in the app"; `Reply.i18n` / pipeline `intent-end.i18n`, UI translates; spoken text English like every offline reply)
  - Via relay (offline chat from away): step-up actions refused (no step-up prompt there)
  - Conversation-trigger automations (`trigger: conversation`) stay triggered runs (hub)
- Phone webhooks (`notification_action`): automations the answer triggers run as the phone's user (`Event::actor` → `Engine::trigger_by`): their rights per step; via relay / Cloudflare with step-up on → automations with unlock / disarm / open-entry steps refused before the first step (a webhook has no step-up; logged). Location / sensor / registration updates only touch the phone's own entities (unchanged)
- Not yet threaded (start runs as the hub): plugin JSON-RPC calls (#47: capability-scoped instead)

## Assistant / MCP
- Agents act as their user: MCP token scope capped by the role at use time (owner / admin ≤ admin, members ≤ control) and intersected with the user's scope; allowlisted tokens never admin (`mcp::grant_for`). Guest-link sessions and phone tokens never reach `/api/mcp`
- `allow_sensitive` (MCP token or OAuth consent; `ai.allow_sensitive` for the in-app assistant and voice): sensitive actions run without asking. Still held for a person: unlock / disarm / open entry (any source, also at home; from away only the in-app approval with step-up runs it), blueprint fetches from unlisted hosts, a new outside address on a dashboard (`save_dashboard`), a changed address of an integration that keeps a stored password / token, or a new one outside the home network (`add_integration`, `update_integration`, `configure_discovered`; the approval names the address), a new notification target. Never widens what the user may do (`ai::tools::Toolbox::call`)
- Who approves a held action (`confirm::may_decide`): the user it acts for, or an owner / admin; it runs with the requester's rights, checked again when it runs. Approving unlock / disarm / open from away needs a fresh step-up
- `run_script` / `call_service` on scripts: entities in variables count as targets (allowlist + scope)
- Learned context (house state, occupied rooms, next arrival) only for callers who may see `sensor.learned_house_state`; anomalies / suggestions admin only
- House check (`docs/all-clear.md`): `house.check` / `house.fix` `control`, whole-home access only; findings filtered by `can_view`, each fix re-checked as the caller, never unlock / open / disarm; `house.check_settings` admin. Its notices go only to people who may see `sensor.learned_house_state`, never over the event bus; notification targets (ntfy, Telegram, …) get a count, without names or that the house is empty
- `why`: other users' names only for admins
- `import_blueprint` with a URL: fetched without approval only from `KNOWN_BLUEPRINT_HOSTS` (github.com, raw.githubusercontent.com, gist.github.com, gist.githubusercontent.com, community.home-assistant.io, also via my.home-assistant.io links); any other https host waits for a person (no echo token, also with `allow_sensitive`, dry runs too): the address itself could carry data out. Admin REST / UI import: any https host
- Blueprint import never sends the query string, fragment or user info; `source_url` stored / returned only when http(s)
- `get_state`: camera / image `access_token` and tokenized `entity_picture` removed
- OAuth consent / refresh: members and above (not restricted / guest)
- OAuth DCR (`/oauth/register`, unauthenticated by spec): clients with a live grant never evicted; never-approved ones kept 1 h (consent in progress), then evicted oldest first only when the 200-client table is full; ≤20 fresh pending per IP; full of approved / fresh → 429 `temporarily_unavailable` (#50)

## Plugins (process plugins, #47)
- Plugins are fully trusted code: the process runs as the hub's service user and can read what that user can (stored secrets included). Only the owner installs them or adds plugin sources (fresh password); admins configure, start / stop and remove installed ones. The scope below limits what a plugin may ask the hub to do over JSON-RPC, not what its code can do on the machine
- JSON-RPC from a plugin = no hub rights beyond its own entities; scope declared in `plugin.toml`, enforced in `plugins/mod.rs` `dispatch` (docs/plugins.md → Scope)
- `set_state` / `set_states` / `remove_entity`: only entities the plugin registered; `register_entity` never takes over an existing state / owner (free `_2` id)
- `call_service`: own services, or `call_services` entries; `domain.*` covers `control` services only, `admin` / `configure` / `sensitive` must be named
- `fire_event`: declared types only; hub event types (`RESERVED_EVENTS`, test-synced with every `EVENT_*` constant) never — no spoofed `state_changed`, `mobile_notification_action`, `webhook`, `tag_scanned`…
- `register_service`: never replaces a hub / other plugin service (no intercepting `backup.*`, `notify.*`…)
- `subscribe_events`: declared types (`"*"` explicit); `state_changed` and `get_state(s)` only for own entities + `read_states` domains
- Declarations shown on the plugin card (admin); calls still run as the hub (no user), so a declared `lock.unlock` reaches every lock — documented limit
- Process started with a cleared environment (`plugins::contain_child`): only `PATH`, locale, `TZ`, `TMPDIR`, CA paths, `HOME` = its data folder, plus `[env]` from `plugin.toml`; no API keys / tokens from the hub's environment. Linux: ambient capabilities dropped. Started the same way: cloudflared (+ `TUNNEL_TOKEN`), `git clone` for plugin installs (+ `GIT_ALLOW_PROTOCOL`, no password prompt), `command_line` commands (`HOME` = the hub's). The speech helper: empty environment, ambient capabilities dropped

## Accounts
- Password change: current password required, throttled (`stepup|user`), audited; guests and guest-link sessions refused
- MFA disable / new recovery codes: same step-up throttle
- Login: per-IP + per-account throttle (`user|name`, 30 free failures, backoff ≤5 min) — rotating addresses cannot brute-force one account; throttle-table overflow (10,000 keys) evicts oldest address entries (`ip`, `ip|user`, `guest:`, `invite:`, `setup:`), never per-account entries (`user|`, `mfa|`, `stepup|`, `guest-link|`)
- Every password / PIN / code check (sign-in, two-factor, step-up, own password, terminal re-entry, guest-link PIN, setup code) counts as a failure from the moment it starts, under one lock, and is taken back only when it matched: parallel bursts get no more tries than sequential ones
- Password hashing (argon2, ~19 MiB each): at most 2 hashes / checks at once hub-wide; over → refused at once with 429 ("too many sign-in checks at once"), not counted as a failure
- Guest-link sessions and phone tokens cannot reach `/api/auth/{password,mfa,tokens,revoke_all}`, `/api/oauth/`, `/api/mcp/tokens`, `/api/mobile/pair` (`api::mints_credential`): nothing that outlives the link / the phone
- Account changes (`api::account_change`): create / edit users, ownership transfer, security settings, trusted networks, temporary grants, invites, guest links, tokens (`/api/auth/tokens`, `/api/mcp/tokens`), phone / remote pairing, two-factor on, resetting someone else's two-factor
  - Members and above: fresh step-up needed (password / authenticator code within `step_up_minutes`), at home too; 401 `step_up_required`. Password sign-in counts as fresh
  - Phone tokens: refused (403)
- Sign-in links (`#token=` from a pairing QR): the fragment is stripped before anything runs. Signed out: the link signs in. Signed in already: the UI looks up whose token it is and asks "Sign in as …?"; the current session stays unless the person agrees (a link someone sends cannot swap the session silently)
- Sign-out: the session is revoked on the hub (one retry); if the hub cannot be reached the device still signs out and a warning says the session may still be valid there (Settings › Account & tokens › Sessions)
- Without sign-in, `/api/health` and the WebSocket `auth_required` message carry no version or uptime (health: `status` + opaque per-process `boot_id`); signed-in callers get version and uptime. The relay's status page shows no version
- Own account: password only via `/api/auth/password` (current password); own two-factor off only via `DELETE /api/auth/mfa` (password); admins cannot lift their own home-only rule or end date (owner can)
- OAuth consent for an app (`/api/oauth/…` approve): fresh step-up, never a phone token
- Restricted users and guests do not pair phones themselves; an admin does it for them
- Phone tokens: no MCP (`/api/mcp` 401)
- Agent credentials (`create_token`, `create_user`, `ai::tools::CREDENTIAL_TOOLS`): always a person's approval in the app (no echo token, no MCP elicitation); approving needs a fresh step-up, never a phone token. New token ≤ caller (no `allow_sensitive` unless the caller has it). `revoke_token`: same rule as managing the token's user
- OAuth refresh tokens: single use (`Auth::claim_refresh`); a reused one revokes its whole family
- Admins cannot revoke tokens of users they cannot manage (owner)

## Invites (`auth/invites.rs`, `api/invites.rs`)
- Admin creates single-use link for member; admin invite only by owner (same rule as creating users); never guests (guest links)
- Code: 256-bit random, shown once; stored: sha256 + role, name, expiry (default 7 d, max 30), creator; constant-time compare; ≤ 50 open
- Accept/check public, throttled per client ip (`invite:<ip>`, 20 free, then 30 s doubling); bad username / password does not burn the code
- Single use: lookup, account creation and delete under the user-create lock
- Invite dies when creator deleted, demoted below the needed role, or revoked; admin invites revocable by owner only
- Link base: configured remote URL, else request `Origin` (http/https, no userinfo); code in URL fragment, stripped from address bar
- Audit: `invite_create` (ok/denied), `invite_accept` (ok; failed only for bad / throttled codes, rate-limited log), `invite_revoke`

## Reads (non-admins)
- Brief, moves, savings, heating (`/api/heating*` reads "not running"): whole-home scope only; brief items about hidden entities dropped
- House plan (`GET /api/house`): without a whole-home scope only placements of visible entities
- MCP `alfred://automations/{id}`: listed / readable only when the user can view the automation; masked like the app for non-admins; none for allowlisted tokens
- Automations / scripts: `webhook_id`, codes, PINs, secret-looking keys masked; trace steps on hidden entities redacted
- Integration / plugin options: not returned
- Dashboards: cards of hidden entities dropped
- HomeKit status: hidden accessories left out
- Hub notices: members may only replace their own API / service notices

## Media, images, cameras
- Image proxy, media browse, Frigate media: entity visibility checked; home-only accounts refused via relay (`authSig` too)
- Local / proxied media: non-passive types (HTML, SVG, JS…) sent as `attachment` octet-stream; `nosniff` + `CSP: sandbox`
- Thumbnail proxy (`/api/media_source/proxy/<token>`, `api/media.rs`): fetched through `net_guard`, every redirect hop re-checked, 15 s, 16 MiB, media types only
  - Art reported by devices (UPnP / DLNA / Sonos metadata, a Plex thumb on another host): `Reach::Lan`: LAN + public, never loopback or this machine's own addresses; certificates verified
  - The configured media server's own URLs (Jellyfin, Kodi, Plex): local addresses allowed (server may run on the hub), link-local never; self-signed certificates accepted like the integration itself
  - Plex token only for the server's own scheme + host + port (parsed URLs, `plex::same_origin`), never by string prefix
- `image` URLs: guarded resolver (no loopback / link-local / metadata), literal hosts checked too

## Backups
- Settings, download, upload, restore (and legacy `/api/backup`): owner only (archive = all password hashes + TOTP secrets); admins: list, back up now, delete
- Uploads (backup ≤1 GiB, hub build ≤64 MiB) streamed to a temp file chunk by chunk (`api/upload.rs`, size cap → 413, SHA-256 on the way), never held in RAM; temp removed on error (#52)
- Restore before onboarding (`POST /api/onboarding/restore`): only while no account exists (rechecked after upload; flag blocks onboarding meanwhile); setup code exactly when onboarding needs one (any proxy / relay header → code), shared throttle with onboarding; same size cap and staging as owner restore
- Restore unpacks regular files / folders only (no symlinks, hard links, devices); absolute / `..` paths refused; at most 200 000 entries / 8 GiB; `update/` (staged builds) and hidden files skipped; the hub's own `alfred.toml [update]` (release key, feed) kept — a backup cannot install a program or change which builds are trusted
- Download, upload, restore and settings need a fresh step-up (at home too); phone tokens refused (`api::owner_code_change`)
- Saved WebDAV password sent only to the server it was saved for: a new scheme / host / port or user clears it
- Assistant / MCP `configure_backups`: owner only, schedule only (`enabled`, `every`, `at`, `weekday`, `keep`); destinations and passwords refused

## Hub updates (docs/updates.md)
- Upload (`POST /api/system/update`) and online install: owner only; status / check: admins (#51)
- Uploaded build must carry a detached Ed25519 signature (`X-Alfred-Signature`, `alfred-linux-<arch>.tar.gz.sig` from `scripts/release.sh`) over `alfred-upload-v1 sha256:<hex>` of the file, checked against the release key; domain tag → a `release.json` signature never passes; hashed while streaming
- Release key: baked into release builds; override only by `/etc/alfred/release-key.pub` when it and `/etc/alfred` belong to root and are not group / world writable (`update::KEY_OVERRIDE`; else ignored with a warning). `[update] public_key` in `alfred.toml` (writable by the hub user) is ignored; `feed` may still be set there (the manifest is signed)
- Online install (#52): release archive streamed to `<config>/update/download-*.part` (cap 64 MiB and the signed size, SHA-256 while streaming), size + hash checked against the signed `release.json`, binary extracted file-to-file; temp files removed on every error; never whole in RAM
- No downgrade check for manual uploads (owner may roll back on purpose); online install still needs a higher version
- Owner-only developer switch `allow_unsigned` (`PUT /api/system/update/config`, default off, logged) accepts unsigned builds; UI warns while on
- Root helper (`scripts/apply-update.sh`) trusts nothing from the hub: staged files read as `alfred`; the binary's release signature (`alfred.sig`, packed in each release archive, same `alfred-upload-v1` statement over the binary's SHA-256) checked by the helper itself (OpenSSL 3, else python3; key built into the helper or the root-owned override) before anything runs the build. No signature → refused, unless the hub also staged `alfred.unsigned` (owner's `allow_unsigned`, or `scripts/deploy-pi.sh`); a signature that does not verify → refused even then. No verifier on the system → signed builds refused (unsigned-allowed ones still go)
- Unsigned builds run only as `alfred` under the same unit; they never touch root-owned files besides the binary. Root never runs the installed binary: `--version` of a new build in a `systemd-run` sandbox as `alfred` (no network, read-only system, no capabilities, no new privileges; `setpriv` / `runuser` without systemd); the installer asks the version as `alfred`; the setup code is read with `sudo -u alfred`
- Service files follow signed builds: the helper takes `alfred.service`, `alfred-update.{path,service}` and itself from the new binary (`alfred host-file <name>`, built in, run in the sandbox) only when its signature verified; replaced files kept in `/usr/local/lib/alfred/host.prev` and put back with the previous build on a rollback or an interrupted update. Drop-ins (`alfred.service.d/`) are left alone
- Installer (`scripts/get.sh`): download checked against `SHA256SUMS` and the archive's release signature (`.sig`, same statement) with the key built into the installer (`scripts/release.sh` refuses to package when it differs from `deploy/release-key.pub`); bad signature → nothing installed; missing signature or no verifier (OpenSSL 3 / python3) → refused unless `ALFRED_INSECURE_SKIP_SIGNATURE=1`. `--archive FILE` is the user's own file: its `.sig` is checked when it sits next to it. Release image workflow: the three archives it uses must be in `SHA256SUMS` and carry a valid signature
- Plugin installs (`POST /api/plugins/install`, `/api/plugins/registry/install`) and plugin sources (`PUT /api/plugins/registry`): owner only, since plugins run code on the hub. Admins can still configure, start/stop and remove installed plugins
- Upload, online install, `allow_unsigned`, plugin installs and plugin sources: fresh step-up needed (at home too), phone tokens refused
- `command_line` integration entries (run shell commands; `integrations::RUNS_CODE`): create / edit owner only with a fresh step-up; the assistant and MCP refuse `add_integration` / `update_integration` for them

## Templates
- From a device's own message (MQTT discovery, `template::render_from_device`): only the message and the time; every entity is missing, strict limits. `entity_picture` from a device: hub paths only
- User-supplied (`/api/template`, WS, AI): source ≤32 KiB, ≤2 concurrent renders (slot held until a timed-out render really ends), 5 s timeout, fuel + 256 KiB output cap
- Memory / stack (#45): bytecode rewritten so `*` `+` `~`, captures, namespace stores and growing filters are size-checked; 1 MiB per string, 100 k items, 16 MiB built per render, nesting ≤64, recursion 150 (hub templates: 4 MiB / 64 MiB); literal-only operations checked before minijinja folds them; table in docs/templates.md
- Rendered as the caller: hidden entities = missing; location privacy applied (admins too); automations render as the hub
- Editor help / completion: static reference + the client's own (already filtered) states; hints built with `textContent`
- Raw dashboard YAML: admin only; serde_yaml refuses alias bombs / deep nesting (regression test)

## Webhook triggers (#46, docs/api.md)
- `/api/webhook/<id>` unauthenticated (id = credential); POST / PUT fire; GET / HEAD → 405 unless a trigger opts in via `allowed_methods` (no firing from link previews / prefetch / `<img>`)
- `local_only`: trigger ignores relay / Cloudflare callers (`via_relay`) and public addresses (local = loopback / RFC 1918 / link-local / ULA / trusted networks); same 200 answer
- Default when absent: `false` (existing remote webhooks keep working); UI + assistant write `true` for new triggers
- Rate limit: 60/min per id, 120/min per client address (IPv6 by /64); checked before the body is read. Ids no trigger uses: same 200, body never read, no `webhook` event, own per-id table (a flood of made-up ids cannot push out or block real ones)
- Body ≤ 64 KiB (413)
- Limiter tables (`mobile::Limiter`, 4096 keys): when full within one minute the least recently used keys are dropped; new keys are never refused for lack of room
- New ids 128-bit random (UI, assistant / MCP when `webhook_id` omitted); short ids still accepted, editor shows "generate new id" hint

## Phone app (docs/mobile-api.md)
- Pairing: 128-bit single-use code, 10 min, bound to the target user; 5 open codes per user; admins pair only for users they manage (never the owner / other admins: the token acts as that user)
- Short code (same session): 8 chars / 30 symbols (≈ 39 bits); phone sends only SHA-256(salt ‖ code); constant-time compare; generic 403; 10 lookups/min/IP, 5 failures/10 min/IP, 20 failures/10 min hub-wide → all open short codes invalidated + 15 min lock (429 + Retry-After; QR unaffected; lock is a DoS lever, accepted)
- Hub key over plain LAN http: 6-digit check code SHA-256(hub_pub ‖ code) compared by the person before registering; attacker can't grind it without the code
- Phone list / rename / revoke / test push and `list_phones`: own phones; admins those of users they manage
- Phone token (`mobile`): normal API as its user; no credential or account-change endpoints, no MCP (above); revoked with the phone
- Webhook: dead once the token is gone (revoke, sign out everywhere, password reset, account deleted / expired); home-only accounts refused remotely; unknown ids rate-limited per IP (IPv6 by /64) without taking the phone lock; per-phone limit keyed by device; id, token and limits checked before the body (≤ 64 KiB) is read; limiter tables capped (4096 keys, least recently used dropped when full)
- Phone writes (counter, revoke, rename, push bookkeeping) under one lock: no resurrected phones, no counter rollback
- Push (`notify.mobile_*`, #53): members only to their own phones (`mobile_all` allowed, not critical); `data.critical` (bypasses Silent / DND) only admins, automations, scripts; checked at the call gate (REST, WS, assistant, MCP, voice) — triggered automations run as the hub, so a member-triggered (e.g. tag) automation keeps full ability; exception: automations started by a phone's notification answer run as that phone's user (#44)
- `notification_action`: only actions pushed to that phone (7 days, 20 notifications, one answer each) — no arbitrary events from members
- Push `data.image`: plain `/api/…` path only; `.p8` key write-only (owner-only backups)
- Location privacy also in templates and diagnostics bundles; admins can still exfiltrate via automations (documented limit)

## Service hardening (`deploy/hub/alfred.service`)
- `User=alfred`, `NoNewPrivileges`, `ProtectSystem=strict` (writes only `/var/lib/alfred`), `ProtectHome`, `PrivateTmp`, `UMask=0077`
- Capabilities: bounding set and ambient = `CAP_NET_BIND_SERVICE` only (an `[http] port` below 1024). No `CAP_NET_RAW`: ping uses unprivileged ICMP (systemd's `ping_group_range`) or TCP. No `CAP_NET_ADMIN`: a local Bluetooth adapter needs it (opt-in drop-in, docs/bluetooth.md); ESPHome proxies do not
- `ProtectKernelTunables` / `Modules` / `Logs`, `ProtectControlGroups`, `ProtectHostname`, `ProtectProc=invisible` (systemd 247+, skipped with a warning before), `RestrictNamespaces`, `RestrictRealtime`, `RestrictSUIDSGID`, `LockPersonality`, `SystemCallArchitectures=native`
- `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK AF_BLUETOOTH` (netlink: interface list for discovery / TLS names)
- `SystemCallFilter=@system-service` with `SystemCallErrorNumber=EPERM` (a call outside it fails, the hub is not killed): plugins, the terminal and the speech helper need nothing more
- Left out on purpose: `PrivateDevices` / `DeviceAllow` (serial sticks, GPIO, audio, cameras), `ProtectClock` (implies a device allow-list on some systemd versions), `MemoryDenyWriteExecute` (node plugins JIT)
- Update helper unit (root): `ProtectSystem=strict` with writes to `/usr/local/bin`, `/usr/local/lib/alfred`, `/etc/systemd/system`, the staging folder; `NoNewPrivileges`, kernel / cgroup protections, `SystemCallFilter=@system-service`. No capability bounding (runuser / PAM need several)
- Relay unit: the same set plus `PrivateDevices`, `ProtectClock`, `MemoryDenyWriteExecute`, bounding set `CAP_NET_BIND_SERVICE`
- `.dockerignore` keeps build output, `node_modules`, local data (`*.redb`), keys (`*.key`, `*.pem`), `.env*` and `secrets.yaml` out of image builds
- Directives were checked against the systemd documentation (247 = Debian 11); `systemd-analyze security` is worth a run on a Pi after an update

## Cloudflare tunnel (docs/cloudflare-tunnel.md)
- Every request with `CF-Connecting-IP`, and every request on the origin listener, is away (see Away from home): onboarding code, `local_only`, trusted networks, guest links, step-up
- Client IP from `CF-Connecting-IP` only on the tunnel origin listener (`127.0.0.1:8124`, `http.tunnel_port`), loopback peer, tunnel on, not via relay (#54); main port: header ignored for the IP, so a local reverse proxy can't pick it. Tunnel page warns when Cloudflare traffic still hits the main port. Left: other processes on the hub can reach the origin port (per-IP throttle / log only)
- Token write-only (env, never argv; scrubbed from logs); `GET /api/remote/cloudflare` for non-admins: summary only
- `binary_path` names a program the hub runs: only the owner may change it (403 `remote.cloudflare.error.binary_path_owner`); admins may resend the current value and edit the rest of the tunnel settings

## HomeKit (docs/homekit.md)
- Locks, alarms, garage / gate / door covers, valves, scripts, scenes: not exposed by default; opt-in per entity (`include_entities`) or by naming the sensitive domain; area / `cover` includes never expose them (#48)
- Writes act as the "HomeKit acts as" user (`act_as`): `check_call` like REST / WS; unset → hub acts for ordinary accessories only, sensitive refused (`-70401`); unknown user → all refused
- Access log: sensitive actions + refusals, `surface` / `source` `homekit`
- No step-up possible (Apple Home remote = local); shared Apple Home members share one identity: warning in the panel

## Address search
- Off by default; admin only (REST + AI); query 3–200 chars, cache 100 × 24 h, 1 req/s with ≤2 s queue, 8 s timeout, 512 KiB body, no redirects; sends only the text + language
- `geocoding.url`: SSRF guard below (`geocoding.allow_local` for a self-hosted Nominatim)

## Test overrides
- `x_*` integration options (`x_base_url`, `x_auth_url`, `x_scan_ms`) ignored by release hubs (`integrations::dev_override_allowed`): an admin cannot point a cloud integration holding the owner's API key at another server. Honoured in tests and with `ALFRED_DEV_OVERRIDES=1` (development only)

## Outbound fetchers: SSRF guard (#49, `crates/alfred/src/net_guard.rs`)
- Covers admin-set URLs: calendar subscription (ICS), CalDAV, AI provider `base_url` (+ model list), WebDAV backup target, address search `geocoding.url`, plugin registries (index, `archive_url`, `repo`), tunnel "Test from outside"
- Never: link-local 169.254/16 (cloud metadata) + fe80::/10, 0.0.0.0 / ::, multicast, broadcast (also inside 6to4 / IPv4-mapped)
- Default (new settings): public addresses only (`is_public_ip`: no loopback, RFC 1918, CGNAT, ULA, documentation…)
- Per fetcher "Allow local network addresses" (`allow_local`): LAN, CGNAT, ULA **and loopback** (Ollama / Nextcloud / Nominatim on the hub machine); decision: one switch, loopback included — an admin can enable it anyway, the guard is against mistakes / misuse of a URL field, not against a hostile admin
  - ICS / CalDAV: entry option (form switch) · AI: `ai.allow_local` (Settings › AI, shown with a custom base URL) · WebDAV: `webdav.allow_local` (Backups) · address search: `geocoding.allow_local` (Settings › Zones)
  - Built-in defaults need no switch: empty AI `base_url` (public APIs, Ollama default `127.0.0.1:11434`), public Nominatim
  - Plugin registries: no switch; public only, except a registry on `localhost` / `127.0.0.1` / `[::1]` (local testing), whose entries may then use local addresses too. `git clone` of `repo`: literal IPs checked only (git resolves names itself)
  - Tunnel self-test: public only (`http://localhost` public URL stays for testing)
- Enforced on the URL literal, every DNS answer (custom resolver; reqwest connects only to the returned, checked addresses → no DNS rebinding), every redirect hop (≤ 5; CalDAV also checks server-supplied hrefs); env proxies ignored
- Errors: `net.error.local_blocked` / `net.error.never` (hub.json), shown in setup errors, backup warnings, AI errors, address search
- Migration (once, at start before integrations load; flag `migrations/net_guard_allow_local`): saved URLs that point local (private / loopback literal, `localhost`, name resolving to a non-public address, unresolvable name) get `allow_local = true`; nothing that worked breaks. Runs again after restoring an older backup
- `Reach::Lan` (data-supplied URLs): public + LAN addresses; never loopback, `localhost` names or this machine's own interface addresses (the hub itself, any port); never-ranges as above. Used by device-reported media art and notification targets
- Notify targets (`integrations/notify.rs`): Telegram / Pushover public only; ntfy / webhook URLs `Reach::Lan` (a LAN ntfy / Node-RED stays reachable); a server on the hub itself needs the entry switch "Allow addresses on this hub" (`allow_local` → loopback allowed); link-local never. Migration (once, flag `migrations/notify_allow_local`): saved ntfy / webhook targets pointing at this hub get `allow_local = true`
- REST integration / `rest.call`, image entities: own guard (loopback / link-local refused unless `allow_local`; LAN allowed). Blueprint import: own https-only public guard (`allow_private_hosts` in `alfred.toml`)

## Terminal (docs/terminal.md, `terminal/`, `api/terminal.rs`)
- Shell as the hub's service user: reads all stored secrets; owner's explicit choice. Off by default, hard off with `terminal = false` / `ALFRED_TERMINAL=0`; systemd limits unchanged
- Owner + interactive browser sign-in only (`Auth::owner_session`); fresh password (+ new TOTP) for turning on and every opening, shared step-up throttle, one check at a time
- Home network only on turn-on, ticket and WebSocket, fail closed: tunnel port, relay, any proxy header, non-private peer, LAN `trusted_proxies`, public `Host` → 403. Strict same-origin (`cors_origins` ignored)
- Location + origin are checked before the password: no password oracle from away
- Ticket: 30 s, single use, hash only, bound to session token + password hash; sent in the first WebSocket message; any query string → 403
- Session ends with sign-out, revocation, password change, role change, turning off, shutdown; whole process tree killed and reaped
- Clean environment, descriptors closed, ambient capabilities cleared; output windowed (256 KiB)
- Access log kind `terminal` (never keystrokes / output); owner notified on opening
- No service, assistant or MCP tool

## Resource limits (hub on a 1 GiB Raspberry Pi 2; `serve.rs`, `api/limits.rs`)
- Connections (own accept loop): request headers within 15 s, else closed; ≤ 512 open connections, ≤ 64 per client address (IPv6 by /64); loopback (relay, Cloudflare tunnel) not capped per address. Over a cap → closed at once
- Bodies: 1 MiB default (413). 16 MiB: `/api/ai/conversation`, `/api/services/…`, `/api/dashboards/…`, `/api/import/homeassistant`, `/api/blueprints/import`, `/api/themes/custom`; 32 MiB `/api/ai/conversation/stream`; 25 MiB `/api/house/import`; 3 MiB dashboard resources; 4 MiB `/api/mcp`; 64 KiB webhooks; 256 KiB UPnP NOTIFY; streamed uploads (backups, restore, hub update) keep their own caps
- Request body must arrive within 30 s (not for streamed uploads)
- Answer must start within 120 s (503 `timeout`); ≤ 128 requests at once (503 `busy` + `Retry-After: 1`). Neither applies to long-lived routes: WebSocket, terminal, MCP, assistant, camera / media streams, TTS, backups, updates, plugins, voice, imports
- UPnP NOTIFY: callback token checked before the body is read (unknown → 412)
- Calendars (feeds, CalDAV, Google, service calls): RRULE `INTERVAL` ≤ 1000, BYDAY ordinals ±53, ≤ 64 BYDAY entries, otherwise the rule is refused; dates / durations past the supported range are errors and end an expansion; `create_event` / `update_event` `in` ≤ 36,600 days. Parsers return errors, never panic (release builds abort on panic)
- MCP: ≤ 8 open SSE streams per token / OAuth grant (429); legacy sessions ≤ 8 per token (its own oldest replaced), 64 in all (when full, the oldest session of the token holding the most goes); `/oauth/authorize` 30/min per address (429); client metadata documents fetched ≤ 20/min hub-wide
- Agent audit log (`GET /api/mcp/audit`): successful read-only calls in their own ring (2000), changes / sensitive actions / refusals / errors in the main one (5000); reads never push out the rest; both 30 days

## HTTP headers (every response)
- `X-Frame-Options: SAMEORIGIN`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`; handlers may set stricter ones
- `Content-Security-Policy` (`api::content_security_policy`): `default-src 'self'; script-src 'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https: http:; media-src 'self' data: blob: https: http:; font-src 'self' data:; connect-src 'self' [https://<same host>:<https port>]; frame-src 'self' https: http:; worker-src 'self'; manifest-src 'self'; frame-ancestors 'self'; base-uri 'self'; form-action 'self'; object-src 'none'`
  - Scripts: the hub's own files only; no inline script, no `eval` (index.html loads `theme-init.js` as a file); `blob:` for the voice capture worklet the UI builds at run time
  - Styles: `'unsafe-inline'` needed (CodeMirror, xterm, the OTP field and drag helpers insert `<style>` elements)
  - Images / media / frames: any http(s): entity pictures, map tiles (`map_tiles.url`) and iframe cards point wherever the admin configured them; frames are sandboxed by the UI (docs/dashboard-cards.md)
  - `connect-src`: the hub only, plus its HTTPS listener on the same host name (secure-connection check before switching); the host comes from `Host`, kept only when it is a plain name / IP (cannot add sources)
  - `frame-ancestors 'self'` (not `'none'`): iframe cards may show the hub's own pages; other sites cannot frame the hub
- Links from data (`ui/src/lib/links.ts`: `webUrl`, `openExternal`): blueprint `source_url`, Zigbee2MQTT frontend, inbox links, OAuth / device-code pages, plugin homepages, setup-flow external steps, update release notes open only when http(s), in a new tab with `noopener,noreferrer`. The hub also returns only http(s) for blueprint `source_url` and the Zigbee2MQTT frontend URL
- No cookies: auth is bearer tokens only → no CSRF / cross-site WebSocket hijack

## Supply chain (CI, dependencies, releases)
- GitHub Actions pinned by full commit SHA, version in a trailing comment (`uses: actions/checkout@<sha> # v7.0.1`); Dependabot bumps both. New workflow steps: pin the same way (`gh api repos/<owner>/<repo>/git/ref/tags/<tag>`, annotated tags → `git/tags/<sha>`)
- Workflow permissions: top level `contents: read` or none; wider only on the job that needs it — `packages: write` (release image push), `id-token` + `attestations` + `artifact-metadata: write` (release build provenance), `security-events: write` (CodeQL). Every checkout `persist-credentials: false`; no `pull_request_target`; untrusted values reach `run:` only through `env:`
- Docker base images (`deploy/hub/Dockerfile`, `Dockerfile.release`, `deploy/relay/Dockerfile`) pinned `image:tag@sha256:<index digest>`; Dependabot updates the digest
- Dependabot (`.github/dependabot.yml`): weekly; cargo, npm (`ui`, `site`, `tools/zigbee-extract`), Docker, Actions; minor + patch grouped per ecosystem, `@rivetjs/*` (alpha) in its own group; 7-day cooldown before a new version is proposed
- npm: `npm ci --ignore-scripts` in CI and Docker (lockfile only, no install scripts; nothing the UI needs has one); `@rivetjs/*` alpha versions pinned exactly
- `.github/workflows/security.yml` (PRs, `main`, weekly; not required checks):
  - `cargo deny check advisories bans licenses sources` (`deny.toml`): RustSec advisories, permissive licenses only, crates.io only (no git / other registries). Ignored advisories listed in `deny.toml` with the reason each does not apply
  - `npm audit --omit=dev --audit-level=high` for `ui` and `site` (lockfile only)
    - `overrides` in `ui/package.json` and `site/package.json`: `svgo` (from `@rivetjs/compiler`) gets `css-select` 7 / `css-what` 8.1, which pull in fixed `domutils` (GHSA-42h4-gpjh-8xhf, GHSA-qx47-vpjg-465w). Drop them once an `svgo` release asks for these versions itself
  - zizmor (workflow lint: injection, permissions, credentials, pinning, Dependabot cooldown)
  - gitleaks (secrets in the commits of a PR / push)
- `.github/workflows/codeql.yml`: CodeQL for `actions`, `javascript-typescript`, `rust` (PRs, `main`, weekly) → Security tab
- Releases: binaries built by `release-build.yml` (manual run); signing stays on the maintainer's computer (docs/updates.md), never in CI. Each run also produces:
  - signed SLSA build provenance for every `alfred` binary (Sigstore via GitHub's OIDC token, `actions/attest-build-provenance`)
  - an SPDX JSON SBOM of `Cargo.lock` + `ui/package-lock.json` (artifact `sbom`; `scripts/release.sh FROM_RUN=…` publishes it as `alfred-sbom.spdx.json`, listed in `SHA256SUMS`)
- Verify a release binary came from this repository's workflow:
  ```sh
  tar -xzf alfred-linux-aarch64.tar.gz
  gh attestation verify alfred-*/alfred --repo N1XUS/alfred \
    --signer-workflow N1XUS/alfred/.github/workflows/release-build.yml
  ```
  (checks the binary's SHA-256 against the signed provenance: repository, workflow, commit). The release signature (`.sig`, `release.json.sig`) stays what hubs and the installer check
