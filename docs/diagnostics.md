# Diagnostics download

Redacted JSON report to debug a problem or attach to a bug report (HA "Download diagnostics" parity). Code: `crates/alfred/src/diagnostics.rs` (bundles + `redact`), `crates/alfred/src/api/diagnostics.rs` (endpoints), UI `ui/src/api/flows.ts` (`download*Diagnostics`).

## Where

- Integration entry: Integrations page → entry menu → Download diagnostics (built-in and plugin entries; single-entry plugins: plugin bundle)
- Device: entity dialog → device sheet → Download diagnostics (footer, admins)
- Whole hub: Settings → System → Maintenance → Download diagnostics (admins)
- Agents: MCP / assistant tool `get_diagnostics {kind: hub|config_entry|device, id?}` (admin, read-only; hub bundle without `alfred.toml`)

## API (admin only; others 403, refusals in the access audit log)

- `GET /api/diagnostics/hub` → `alfred-diagnostics-hub-<YYYYMMDD-HHMM>.json`
- `GET /api/diagnostics/config_entry/{entry_id}` → `alfred-diagnostics-config_entry-<domain>-<id>-<date>.json`; 404 unknown
- `GET /api/diagnostics/device/{device_id}` → `alfred-diagnostics-device-<id>-<date>.json`; 404 unknown
- `Content-Disposition: attachment`, `Cache-Control: no-store`; remote (relay) access allowed, same role check
- Older aliases kept: `/api/integrations/entries/{id}/diagnostics` (same entry bundle), `/api/plugins/{id}/diagnostics[?entry_id=]`
- No access-audit entry per download (backups downloads have none either); a `tracing` info line names the admin

## Contents

- Every bundle: `kind`, `generated_at`, `hub_version`
- Config entry (built-in): `integration`, `entry` (options redacted, `state` loaded/failed/…, `error`), `devices`, `entities` (state + attributes), `data` (integration `diagnostics()` hook, 20 s timeout), `oauth2?` (linked, expiry, scope), `logs` (hub log lines whose target / text mention the domain, entry id or title; last 200)
- Config entry (plugin): plugin diagnostics (`plugin`, `entries`, `data` from the plugin's `diagnostics` hook, plugin `logs`) + `entry`, `devices`, `entities`, `hub_logs`
- Device: registry `device`, `area`, `config_entry` summary (owning entry: the entry that created one of its entities), `entities` (registry fields, state, attributes, `history_24h`: changes, unavailable count, first/last, numeric min/max or distinct states), `used_by` (automations / scripts / scenes, as `GET /api/devices/{id}/related`), `logbook_24h`, `logs` (lines mentioning the device or its entities)
- Hub: `system` (version, uptime, os/arch, CPUs, RSS + total memory, disk free/total, DB size, disk writes, safe mode + redacted crash note, watchdog), `health` (entity count, unavailable entities, failed / reauth entries), `repairs` (open issues), `counts` (entities by domain, devices, areas, automations, scripts, scenes, entries, plugins), `integrations` (every entry: domain, title, kind, enabled, state, error — no options), `plugins` (version, api, status, restarts, last error), `config.core` (time zone, units, currency, language; lat/lon rounded; no location name / elevation), `config.file` (`alfred.toml`, redacted), `remote` (enabled, status, last error — no relay URL, public URL or hub id), `logs` (last 200 WARN/ERROR lines)

## Redaction (`diagnostics::redact`, recursive, applied to every bundle)

- Field names (`is_sensitive_key`): `api::is_secret_key` (password, passwd, secret, token, api_key, access_key, private_key, psk, credential, auth, `key`, `*_key`) + words pin / pincode / passcode / pass / cookie / totp / otp / mfa / passphrase / credentials / bearer / jwt / `auth*` / `webhook*` / `session id` / trailing `Key` (camelCase, snake, kebab); not `author`
- Schema write-only secrets: `format: "password"` properties of the integration / plugin options schema, wherever the key appears (same rule as reconfigure's write-only handling)
- Known secret values: every secret option value (≥ 4 chars) of the entry masked inside any string
- Values → `********`; booleans / null kept (carry no secret); objects walked, not blanked
- Strings: JSON / YAML text with secret fields re-emitted redacted (`api::redact_nested`); URL credentials `user:pass@` and `password= / token= / …` query params masked (`redact_url`)
- Coordinates: `latitude / longitude / lat / lon / lng` rounded to 0.1° (≈ 11 km)
- Log lines / errors (`redact_text`, shared with the `system_logs` tool): bearer tokens, `key=value` secrets (password, token, key, psk, code, pin, cookie…), hex ≥ 32 chars, URL credentials
- Kept on purpose (useful for debugging): device IPs / MACs / hosts, entity ids, device ids, models, firmware

## Tests

- `crates/alfred/src/diagnostics/tests.rs`: key names, redaction (schema, values, URLs, YAML text, coordinates, booleans), log text, filenames, device / hub / entry bundles leak no secret, address or exact coordinates
- `crates/alfred/src/api/tests.rs` `diagnostics_downloads_are_admin_only_attachments`: 401 / 403 / 404, attachment names, redaction
