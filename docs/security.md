# Security model (hub)

Roles, scopes and sensitive grants: `docs/design/user-roles.md`. This page: who may call what, and the hub's baseline hardening. Revision 2026-12-13.

## Services: deny by default
- `ServiceDesc.access` (`core::Access`): `control` (members, own scope) · `configure` · `admin` (default) · `sensitive` (admin + step-up / confirmation)
- `hub.register_service` / `SetupCtx::add_service`: admin, unless the name is a well-known entity service (`light.turn_on`…) → control
- `register_service_access` / `add_service_access(Access::Control, …)`: opt in for member use; plugins: `access` in the service description (Python `service(..., access="control")`, Node `opts.access`)
- Effective level = stricter of the declaration and the legacy tables in `auth/perm.rs` (`service_access`)
- Admin-only entities: `update.*` (firmware), Zigbee2MQTT permit-join switch (`AdminOnlyOwner`) — non-admins cannot operate them via any path
- Same check everywhere: REST, WS, AI / MCP tools (`call_service`, `svc_*` listing), voice, scripts started by users

## Runs as the caller (scripts, scenes, automations; #44)
- A run started by a person / token / AI / MCP carries an `auth::Actor` (principal + token allowlist + step-up need) on every `ServiceCall` (`hub.call_service_by`); nested scripts, scenes, `script.turn_on`, `automation.trigger`, `scene.apply`, `homeassistant.*` fan-out inherit it
- Every step checked as that caller: service access level, scope / visibility, token allowlist, sensitive targets (step-up), `local_only` / guest (refused via relay before the run starts)
- Refused step → run stops there: 403 `i18n.message = script.step_not_allowed` (`{service}`), trace step error; no later step runs; no retries; earlier steps stay done
- Sensitive steps from away (lock unlock, alarm disarm, opening entry covers / valves): checked before the first step (`automation/stepup.rs` walks steps, called scripts, scenes, device actions) → 401 `step_up_required` with the sensitive action; scenes checked whole before anything applies
- AI / MCP: same walker drives the confirmation / in-app approval gate for `run_script`, `activate_scene`, `trigger_automation`, `call_service`
- Event steps: admins only, except `tag_scanned` (`script.event_not_allowed`)
- Reads inside a run (templates, conditions) still see the whole home; only effects are checked
- Triggered, scheduled and system runs stay hub runs (no actor); a caller's runs are not resumed after a restart
- Saving automations / scripts / scenes: admin only (REST, WS, AI) — unchanged, covered by tests
- Not yet threaded (start runs as the hub): offline voice intents, plugin JSON-RPC calls (#47), phone webhooks

## Assistant / MCP
- `run_script` / `call_service` on scripts: entities in variables count as targets (allowlist + scope)
- Learned context (house state, occupied rooms, next arrival) only for callers who may see `sensor.learned_house_state`; anomalies / suggestions admin only
- `why`: other users' names only for admins
- `get_state`: camera / image `access_token` and tokenized `entity_picture` removed
- OAuth consent / refresh: members and above (not restricted / guest)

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
- Memory / stack (#45): bytecode rewritten so `*` `+` `~`, captures, namespace stores and growing filters are size-checked; 1 MiB per string, 100 k items, 16 MiB built per render, nesting ≤64, recursion 150 (hub templates: 4 MiB / 64 MiB); literal-only operations checked before minijinja folds them; table in docs/templates.md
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
- P2: #46 webhooks · #47 plugin JSON-RPC scope · #48 HomeKit default exposure · #49 SSRF in admin-configured fetchers (also tunnel self-test, geocoding URL) · #50 OAuth client eviction · #51 admin → owner via unsigned update upload (also tunnel `binary_path`) · #52 in-memory uploads · #53 members' critical pushes to every phone · #54 `CF-Connecting-IP` from any loopback peer
- #6: move the legacy tables in `auth/perm.rs` into registrations
