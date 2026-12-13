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
- Restore unpacks regular files / folders only (no symlinks, hard links, devices); absolute / `..` paths refused

## Templates
- User-supplied (`/api/template`, WS, AI): source ≤32 KiB, ≤2 concurrent renders (slot held until a timed-out render really ends), 5 s timeout, fuel + 256 KiB output cap
- Rendered as the caller: hidden entities = missing; location privacy applied (admins too); automations render as the hub
- Editor help / completion: static reference + the client's own (already filtered) states; hints built with `textContent`
- Raw dashboard YAML: admin only; serde_yaml refuses alias bombs / deep nesting (regression test)

## Phone app (docs/mobile-api.md)
- Pairing: 128-bit single-use code, 10 min, bound to the target user; 5 open codes per user; admins pair only for users they manage (never the owner / other admins: the token acts as that user)
- Short code (same session): 8 chars / 30 symbols (≈ 39 bits); phone sends only SHA-256(salt ‖ code); constant-time compare; generic 403; 10 lookups/min/IP, 5 failures/10 min/IP, 20 failures/10 min hub-wide → all open short codes invalidated + 15 min lock (429 + Retry-After; QR unaffected; lock is a DoS lever, accepted)
- Hub key over plain LAN http: 6-digit check code SHA-256(hub_pub ‖ code) compared by the person before registering; attacker can't grind it without the code
- Phone list / rename / revoke / test push and `list_phones`: own phones; admins those of users they manage
- Phone token (`mobile`): normal API as its user; no credential endpoints (above); revoked with the phone
- Webhook: dead once the token is gone (revoke, sign out everywhere, password reset, account deleted / expired); home-only accounts refused remotely; unknown ids rate-limited per IP without taking the phone lock; per-phone limit keyed by device; limiter tables capped (4096 keys)
- Phone writes (counter, revoke, rename, push bookkeeping) under one lock: no resurrected phones, no counter rollback
- `notification_action`: only actions pushed to that phone (7 days, 20 notifications, one answer each) — no arbitrary events from members
- Push `data.image`: plain `/api/…` path only; `.p8` key write-only (owner-only backups)
- Location privacy also in templates and diagnostics bundles; admins can still exfiltrate via automations (documented limit)

## Cloudflare tunnel (docs/cloudflare-tunnel.md)
- Every request with `CF-Connecting-IP` is remote (`via_relay`): onboarding code, `local_only`, trusted networks, guest links, step-up
- Token write-only (env, never argv; scrubbed from logs); `GET /api/remote/cloudflare` for non-admins: summary only
- `binary_path` (admin) runs any executable: same trust as plugin / update installs (#51)

## Address search
- Off by default; admin only (REST + AI); query 3–200 chars, cache 100 × 24 h, 1 req/s with ≤2 s queue, 8 s timeout, 512 KiB body, no redirects; sends only the text + language
- `geocoding.url` is admin-set and may point at the LAN (self-hosted Nominatim): no SSRF guard by design (#49)

## HTTP headers (every response)
- `X-Frame-Options: SAMEORIGIN`, `Content-Security-Policy: frame-ancestors 'self'; object-src 'none'; base-uri 'self'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`; handlers may set stricter ones
- No cookies: auth is bearer tokens only → no CSRF / cross-site WebSocket hijack

## Open items (GitHub, label `bug`)
- P1: #44 scripts / scenes / automations vs sensitive grants + step-up · #45 template memory DoS
- P2: #46 webhooks · #48 HomeKit default exposure · #49 SSRF in admin-configured fetchers (also tunnel self-test, geocoding URL) · #50 OAuth client eviction · #51 admin → owner via unsigned update upload (also tunnel `binary_path`) · #52 in-memory uploads · #53 members' critical pushes to every phone · #54 `CF-Connecting-IP` from any loopback peer
- #6: move the legacy tables in `auth/perm.rs` into registrations
