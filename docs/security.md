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

## Accounts
- Password change: current password required, throttled (`stepup|user`), audited; guests and guest-link sessions refused
- MFA disable / new recovery codes: same step-up throttle
- Login: per-IP + per-account throttle (`user|name`, 30 free failures, backoff ≤5 min) — rotating addresses cannot brute-force one account; throttle-table overflow evicts oldest address entries, never account entries
- Guest-link sessions cannot reach `/api/auth/{password,mfa,tokens,revoke_all}`, `/api/oauth/`, `/api/mcp/tokens`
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

## HTTP headers (every response)
- `X-Frame-Options: SAMEORIGIN`, `Content-Security-Policy: frame-ancestors 'self'; object-src 'none'; base-uri 'self'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`; handlers may set stricter ones
- No cookies: auth is bearer tokens only → no CSRF / cross-site WebSocket hijack

## Open items (GitHub, label `bug`)
- P1: #44 scripts / scenes / automations vs sensitive grants + step-up · #45 template memory DoS
- P2: #46 webhooks · #47 plugin JSON-RPC scope · #48 HomeKit default exposure · #49 SSRF in admin-configured fetchers · #50 OAuth client eviction · #51 admin → owner via unsigned update upload · #52 in-memory uploads
- #6: move the legacy tables in `auth/perm.rs` into registrations
