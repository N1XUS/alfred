# Security model (hub)

Roles, scopes and sensitive grants: `docs/design/user-roles.md`. This page: who may call what, and the hub's baseline hardening. Revision 2026-12-13.

## Services: deny by default
- `ServiceDesc.access` (`core::Access`): `control` (members, own scope) · `configure` · `admin` (default) · `sensitive` (admin + step-up / confirmation)
- `hub.register_service` / `SetupCtx::add_service`: admin, unless the name is a well-known entity service (`light.turn_on`…) → control
- `register_service_access` / `add_service_access(Access::Control, …)`: opt in for member use; plugins: `access` in the service description (Python `service(..., access="control")`, Node `opts.access`)
- Effective level = stricter of the declaration and the legacy tables in `auth/perm.rs` (`service_access`)
- Admin-only entities: `update.*` (firmware), Zigbee2MQTT permit-join switch (`AdminOnlyOwner`) — non-admins cannot operate them via any path
- Same check everywhere: REST, WS, AI / MCP tools (`call_service`, `svc_*` listing), voice, scripts started by users

## Assistant / MCP
- `run_script` / `call_service` on scripts: entities in variables count as targets (allowlist + scope)
- Learned context (house state, occupied rooms, next arrival) only for callers who may see `sensor.learned_house_state`; anomalies / suggestions admin only
- `why`: other users' names only for admins
- `get_state`: camera / image `access_token` and tokenized `entity_picture` removed
- OAuth consent / refresh: members and above (not restricted / guest)
- OAuth DCR (`/oauth/register`, unauthenticated by spec): clients with a live grant never evicted; never-approved ones kept 1 h (consent in progress), then evicted oldest first only when the 200-client table is full; ≤20 fresh pending per IP; full of approved / fresh → 429 `temporarily_unavailable` (#50)

## Plugins (process plugins, #47)
- JSON-RPC from a plugin = no hub rights beyond its own entities; scope declared in `plugin.toml`, enforced in `plugins/mod.rs` `dispatch` (docs/plugins.md → Scope)
- `set_state` / `set_states` / `remove_entity`: only entities the plugin registered; `register_entity` never takes over an existing state / owner (free `_2` id)
- `call_service`: own services, or `call_services` entries; `domain.*` covers `control` services only, `admin` / `configure` / `sensitive` must be named
- `fire_event`: declared types only; hub event types (`RESERVED_EVENTS`, test-synced with every `EVENT_*` constant) never — no spoofed `state_changed`, `mobile_notification_action`, `webhook`, `tag_scanned`…
- `register_service`: never replaces a hub / other plugin service (no intercepting `backup.*`, `notify.*`…)
- `subscribe_events`: declared types (`"*"` explicit); `state_changed` and `get_state(s)` only for own entities + `read_states` domains
- Declarations shown on the plugin card (admin); calls still run as the hub (no user), so a declared `lock.unlock` reaches every lock — documented limit

## Accounts
- Password change: current password required, throttled (`stepup|user`), audited; guests and guest-link sessions refused
- MFA disable / new recovery codes: same step-up throttle
- Login: per-IP + per-account throttle (`user|name`, 30 free failures, backoff ≤5 min) — rotating addresses cannot brute-force one account; throttle-table overflow evicts oldest address entries, never account entries
- Guest-link sessions and phone tokens cannot reach `/api/auth/{password,mfa,tokens,revoke_all}`, `/api/oauth/`, `/api/mcp/tokens`, `/api/mobile/pair` (`api::mints_credential`): nothing that outlives the link / the phone
- Admins cannot revoke tokens of users they cannot manage (owner)

## Reads (non-admins)
- Brief, moves, savings: whole-home scope only; brief items about hidden entities dropped
- Automations / scripts: `webhook_id`, codes, PINs, secret-looking keys masked; trace steps on hidden entities redacted
- Integration / plugin options: not returned
- Dashboards: cards of hidden entities dropped
- HomeKit status: hidden accessories left out
- Hub notices: members may only replace their own API / service notices

## Media, images, cameras
- Image proxy, media browse, Frigate media: entity visibility checked; home-only accounts refused via relay (`authSig` too)
- Local / proxied media: non-passive types (HTML, SVG, JS…) sent as `attachment` octet-stream; `nosniff` + `CSP: sandbox`
- `image` URLs: guarded resolver (no loopback / link-local / metadata), literal hosts checked too

## Backups
- Settings, download, upload, restore (and legacy `/api/backup`): owner only (archive = all password hashes + TOTP secrets); admins: list, back up now, delete
- Uploads (backup ≤1 GiB, hub build ≤64 MiB) streamed to a temp file chunk by chunk (`api/upload.rs`, size cap → 413, SHA-256 on the way), never held in RAM; temp removed on error (#52)
- Restore unpacks regular files / folders only (no symlinks, hard links, devices); absolute / `..` paths refused

## Hub updates (README: Raspberry Pi)
- Upload (`POST /api/system/update`) and online install: owner only; status / check: admins (#51)
- Uploaded build must carry a detached Ed25519 signature (`X-Alfred-Signature`, `alfred-linux-<arch>.tar.gz.sig` from `scripts/release.sh`) over `alfred-upload-v1 sha256:<hex>` of the file, checked against the release key (baked in / `[update] public_key`); domain tag → a `release.json` signature never passes; hashed while streaming
- No downgrade check for manual uploads (owner may roll back on purpose); online install still needs a higher version
- Owner-only developer switch `allow_unsigned` (`PUT /api/system/update/config`, default off, logged) accepts unsigned builds; UI warns while on
- Open: plugin installs (admin) still run arbitrary code → admin ≈ owner remains via plugins / tunnel `binary_path`

## Templates
- User-supplied (`/api/template`, WS, AI): source ≤32 KiB, ≤2 concurrent renders (slot held until a timed-out render really ends), 5 s timeout, fuel + 256 KiB output cap
- Rendered as the caller: hidden entities = missing; location privacy applied (admins too); automations render as the hub
- Editor help / completion: static reference + the client's own (already filtered) states; hints built with `textContent`
- Raw dashboard YAML: admin only; serde_yaml refuses alias bombs / deep nesting (regression test)

## Webhook triggers (#46, docs/api.md)
- `/api/webhook/<id>` unauthenticated (id = credential); POST / PUT fire; GET / HEAD → 405 unless a trigger opts in via `allowed_methods` (no firing from link previews / prefetch / `<img>`)
- `local_only`: trigger ignores relay / Cloudflare callers (`via_relay`) and public addresses (local = loopback / RFC 1918 / link-local / ULA / trusted networks); same 200 answer
- Default when absent: `false` (existing remote webhooks keep working); UI + assistant write `true` for new triggers
- Rate limit: 60/min per id, 120/min per client address; tables capped (4096 keys, shared `mobile::Limiter`)
- New ids 128-bit random (UI, assistant / MCP when `webhook_id` omitted); short ids still accepted, editor shows "generate new id" hint

## Phone app (docs/mobile-api.md)
- Pairing: 128-bit single-use code, 10 min, bound to the target user; 5 open codes per user; admins pair only for users they manage (never the owner / other admins: the token acts as that user)
- Short code (same session): 8 chars / 30 symbols (≈ 39 bits); phone sends only SHA-256(salt ‖ code); constant-time compare; generic 403; 10 lookups/min/IP, 5 failures/10 min/IP, 20 failures/10 min hub-wide → all open short codes invalidated + 15 min lock (429 + Retry-After; QR unaffected; lock is a DoS lever, accepted)
- Hub key over plain LAN http: 6-digit check code SHA-256(hub_pub ‖ code) compared by the person before registering; attacker can't grind it without the code
- Phone list / rename / revoke / test push and `list_phones`: own phones; admins those of users they manage
- Phone token (`mobile`): normal API as its user; no credential endpoints (above); revoked with the phone
- Webhook: dead once the token is gone (revoke, sign out everywhere, password reset, account deleted / expired); home-only accounts refused remotely; unknown ids rate-limited per IP without taking the phone lock; per-phone limit keyed by device; limiter tables capped (4096 keys)
- Phone writes (counter, revoke, rename, push bookkeeping) under one lock: no resurrected phones, no counter rollback
- Push (`notify.mobile_*`, #53): members only to their own phones (`mobile_all` allowed, not critical); `data.critical` (bypasses Silent / DND) only admins, automations, scripts; checked at the call gate (REST, WS, assistant, MCP, voice) — automations / scripts run as the hub, so a member-triggered automation keeps full ability
- `notification_action`: only actions pushed to that phone (7 days, 20 notifications, one answer each) — no arbitrary events from members
- Push `data.image`: plain `/api/…` path only; `.p8` key write-only (owner-only backups)
- Location privacy also in templates and diagnostics bundles; admins can still exfiltrate via automations (documented limit)

## Cloudflare tunnel (docs/cloudflare-tunnel.md)
- Every request with `CF-Connecting-IP` is remote (`via_relay`): onboarding code, `local_only`, trusted networks, guest links, step-up
- Token write-only (env, never argv; scrubbed from logs); `GET /api/remote/cloudflare` for non-admins: summary only
- `binary_path` (admin) runs any executable: same trust as plugin installs (open, see #51)

## HomeKit (docs/homekit.md)
- Locks, alarms, garage / gate / door covers, valves, scripts, scenes: not exposed by default; opt-in per entity (`include_entities`) or by naming the sensitive domain; area / `cover` includes never expose them (#48)
- Writes act as the "HomeKit acts as" user (`act_as`): `check_call` like REST / WS; unset → hub acts for ordinary accessories only, sensitive refused (`-70401`); unknown user → all refused
- Access log: sensitive actions + refusals, `surface` / `source` `homekit`
- No step-up possible (Apple Home remote = local); shared Apple Home members share one identity: warning in the panel

## Address search
- Off by default; admin only (REST + AI); query 3–200 chars, cache 100 × 24 h, 1 req/s with ≤2 s queue, 8 s timeout, 512 KiB body, no redirects; sends only the text + language
- `geocoding.url` is admin-set and may point at the LAN (self-hosted Nominatim): no SSRF guard by design (#49)

## HTTP headers (every response)
- `X-Frame-Options: SAMEORIGIN`, `Content-Security-Policy: frame-ancestors 'self'; object-src 'none'; base-uri 'self'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`; handlers may set stricter ones
- No cookies: auth is bearer tokens only → no CSRF / cross-site WebSocket hijack

## Open items (GitHub, label `bug`)
- P1: #44 scripts / scenes / automations vs sensitive grants + step-up · #45 template memory DoS
- P2: rest of #51: plugin installs and tunnel `binary_path` still let an admin run code on the hub (admin ≈ owner); needs owner-only or step-up decision
- #6: move the legacy tables in `auth/perm.rs` into registrations
