# Plugins

Two extension paths:

1. **Process plugins** (any language) — child process speaking JSON-RPC 2.0 over stdio, one JSON object per line. Crash-isolated, auto-restarted with backoff. Primary path for third parties.
2. **Built-in integrations** (Rust, compiled into hub): `demo`, `mqtt` (incl. Home Assistant MQTT discovery → works with Zigbee2MQTT, Tasmota, ESPHome, Shelly), `template`, `sun`, `time_date`, `command_line`, `rest`, `system_monitor`, `wake_on_lan`, `gpio` (Linux sysfs/char-dev, Pi), `notify`.

## Layout

```
<config_dir>/plugins/<plugin_id>/
  plugin.toml
  ...plugin files
```

`plugin.toml`:

```toml
id = "openweather"            # [a-z0-9_]+, unique
name = "OpenWeather"
version = "1.0.0"
description = "Weather entities from openweathermap.org"
author = "you"
homepage = "https://github.com/you/alfred-openweather"
command = ["python3", "main.py"]   # run with cwd = plugin dir
# Optional: per-arch commands (prebuilt binaries); key = std::env::consts::ARCH
[command_by_arch]
arm = ["./bin/plugin-armv7"]
aarch64 = ["./bin/plugin-arm64"]
x86_64 = ["./bin/plugin-x64"]

[env]                          # extra env vars
PYTHONUNBUFFERED = "1"

[config_schema]                # JSON Schema (as TOML) for user options; UI renders a form
type = "object"
required = ["api_key"]
[config_schema.properties.api_key]
type = "string"
format = "password"
title = "API key"
[config_schema.properties.interval]
type = "integer"
default = 600

# Scope (#47): what the plugin may do beyond its own entities; undeclared = refused
call_services = ["switch.turn_on", "notify.*"]   # "domain.service" or "domain.*" (control services only)
fire_events = ["openweather_alert"]              # [a-z0-9_]+, no wildcards, never hub event types
subscribe_events = ["state_changed"]             # or ["*"] = all
read_states = ["sensor", "weather"]              # entity domains, or ["*"] = all

[discovery]                    # optional: matchers for the hub's shared LAN watchers
# zeroconf: type required; name_prefix, txt (key → value, "*" = present), unique_id / title / prefill templates
mdns = [{ type = "_acme._tcp", txt = { model = "*" }, unique_id = "{txt:id|name}", prefill = { host = "{host}" } }]
# SSDP: st, server (substring), headers, manufacturer / model (fetches the description XML)
ssdp = [{ st = "urn:schemas-upnp-org:device:Basic:1", manufacturer = "Acme" }]
```

Discovery matches show under Integrations → Discovered; Configure saves the pre-filled values as the plugin's options (`PUT /api/plugins/:id/options`). Template vars: `{name}` `{host}` `{hostname}` `{port}` `{txt:key}` (mDNS), `{host}` `{port}` `{usn}` `{uuid}` `{header:x}` `{friendly_name}` `{manufacturer}` `{model}` `{serial}` (SSDP); `a|b` = first non-empty.

Install: `POST /api/plugins/install {"source": "<git url | local path>"}` (git clone / copy into plugins dir; owner only, fresh password), or drop the folder in manually and restart. User options stored by hub, passed in `initialize`.

## Trust

- A plugin is fully trusted code: its process runs as the hub's service user on the hub and can read what that user can, stored secrets included. Install only plugins you trust.
- Hence installing plugins and adding plugin sources (registries) is owner only, with a fresh password (docs/security.md). Admins configure, start / stop and remove installed plugins.
- Started with a cleared environment (no hub API keys or tokens from the environment; `plugins::contain_child`), on Linux without ambient capabilities; no file system sandbox beyond the hub's own systemd limits.
- The scope below limits what a plugin may ask the hub to do over JSON-RPC, not what its code can do on the machine.

## Scope (least privilege)

Over JSON-RPC a plugin gets no hub rights beyond its own entities. Enforced in `plugins/mod.rs` `dispatch`, declared in `plugin.toml`, shown to admins on the plugin card (Integrations → Plugins → "Access"; `GET /api/plugins` → `scope`).

| request | allowed when | error names |
|---|---|---|
| `set_state` / `set_states` / `remove_entity` | entity registered by this plugin (`register_entity`) | `register_entity` |
| `register_entity` | always; an `entity_id` / name already used by a state or another owner → free id (`_2`), never a takeover | – |
| `call_service` | own service (registered by the plugin), or listed in `call_services`: exact `domain.service`, or `domain.*` for `control` services only — `admin` / `configure` / `sensitive` services must be named exactly | `call_services` |
| `fire_event` | type listed in `fire_events`; hub types (`RESERVED_EVENTS`: `state_changed`, `call_service`, `automation_triggered`, `mobile_notification_action`, `webhook`, `tag_scanned`, … every hub `EVENT_*` constant, test-checked) never, even if listed (manifest refused) | `fire_events` |
| `subscribe_events` | type listed in `subscribe_events` (`"*"` = any; no `event_type` needs `"*"`); `state_changed` events delivered only for readable entities | `subscribe_events` |
| `get_state` / `get_states` | own entities + domains in `read_states` (`"*"` = all); `get_states` silently filtered | `read_states` |
| `register_service` (and `initialize` services) | any name not yet registered by the hub or another plugin — never replaces an existing service (initialize: skipped + log warning) | – |
| `log`, `ping`, `store_*`, `oauth2_token`, `request_reauth`, entries / flows | unchanged (per-plugin data already) | – |

- Calls run as the hub (no user): a declared `lock.unlock` can unlock any lock — admins see it on the card before enabling / keeping the plugin.
- Errors: JSON-RPC `-32000` with e.g. `call_service lock.unlock: not declared — add "lock.unlock" (or "lock.*") to call_services in plugin.toml`.
- Fake hub (`sdk/testing/fake_hub.py`) enforces the same scope (no access levels there: `domain.*` covers every service).

Migration (hub with #47):
- Plugins that only register + update their own entities: nothing to do.
- Plugins that call services / fire / subscribe / read foreign states: add the keys above; until then those requests fail (no grace period — a third-party plugin can't grant itself rights). Bundled examples updated (`virtual_thermostat`: `call_services` switch on/off, `read_states` sensor + switch, `subscribe_events` state_changed).
- `set_state` on an entity never registered (implicit creation) → now refused: call `register_entity` first.
- Fired events must not reuse hub types; pick `<plugin_id>_<name>`.

## SDK v2 (plugin API 2)

Manifest keys (all need `api = "2"`; v1 manifests load unchanged):

```toml
api = "2"                  # plugin API major ("2", "2.1" or 2); default 1
min_hub = "0.1"            # refuse older hubs
domain = "acme_dev"        # entry/flow domain (default: id); must not be a built-in domain
multi_entry = true         # config entries (one per account / device / location)
config_flow = true         # plugin answers flow_start / flow_step (needs multi_entry)
iot_class = "local_push"   # local_push|local_polling|cloud_push|cloud_polling|calculated|assumed_state
entry_flows = ["reconfigure"]  # entry flows the plugin answers itself: reauth|reconfigure|options (needs config_flow)
option_keys = ["interval"]     # config_schema keys the hub's default Options flow edits (needs multi_entry)
cards = ["cards/my-card.js"]   # dashboard card modules under cards/ (off until the owner enables them; docs/custom-cards.md)

[oauth2]                   # sign-in run by the hub (needs multi_entry); https, or http to 127.0.0.1/localhost only
authorize_url = "https://example.com/oauth/authorize"
token_url = "https://example.com/oauth/token"
scopes = ["read"]
pkce = true                # default
console_url = "https://example.com/developers"  # shown with the application-credentials form
# extra = { access_type = "offline" }           # extra authorize query params
```

Compatibility (hub API = 2, accepts 1..=2):
- Unknown API major / hub older than `min_hub` / `domain` of a built-in integration (native wins) → plugin listed with status `incompatible` + `last_error` (fix hint: "Update Alfred" / "Ask the author"), never started; `POST /api/plugins/install` refuses it before touching the installed copy.
- `initialize` params gain `api` (hub's API major) and `multi_entry`; `config` is `{}` for multi-entry plugins.

Config entries (`multi_entry = true`):
- Stored by hub (`plugin_entries/<entry_id>`): `{ entry_id, domain, title, options, enabled }`; `config_schema` validates entry options; secrets redacted in API output, kept on edit when sent back as `********`.
- After `initialize`: hub → `setup_entry { entry_id, title, options (schema defaults applied) }` per enabled entry. Error → entry `failed` + retry with back-off; errors that look like bad credentials (`auth`/`401`/`invalid key`…) wait for the user.
- `unload_entry { entry_id }` on disable / edit (then `setup_entry` again) / delete. Hub marks the entry's entities `unavailable`; delete also removes entities + devices.
- Migration: existing v1 `plugin_options/<id>` → first entry (title = plugin name); the old key is deleted; entities registered before keep their entity ids (adopted on first v2 registration).
- `PUT /api/plugins/:id/options` refused for multi-entry plugins (use entries).

Setup flows (built-ins and plugins share one engine, `crate::flows`):
- Hub → plugin `flow_start { flow_id, source: "user"|"discovery"|…, context, discovery: {prefill}, entries: [{entry_id,title,options}] }`; `flow_step { flow_id, step_id, input: {…}|null, entries }`; notification `flow_abort { flow_id }`.
- Plugin answers a `FlowResult` (`type` tag):
  - `form { step_id, schema, errors?: {field|"base": msg}, description?, placeholders?, last_step?, title?, total_steps? }`
  - `menu { step_id, options: ["id"] | {id: label} (sorted by id) | [{id,label}], description?, title?, total_steps? }` → pick = next `step_id` (input null)
  - `progress { step_id, progress_action, description? }` → hub re-runs the step (input null) every 1 s, ≤ 10 min
  - `external { step_id, url (http/https), description? }` → user visits, submit continues
  - `create_entry { title, data, options? }` → hub creates + sets up the entry (merged `data`+`options`, schema-validated)
  - `abort { reason, description? }` (`already_configured`, `no_devices_found`, …)
- Without `config_flow`: hub's default flow = one form from `config_schema` (step `user`).
- Invalid result / plugin error → `abort flow_error`. Flows expire after 30 min idle; max 32 in progress.
- Back is hub-side: the previous form / menu is shown again from the hub's history (values entered as defaults); the plugin is not told and gets that `step_id` again on submit. `title` ≤ 200 chars, `total_steps` 1-50.

Entry flows (bound to an existing entry; same `entry_id`, entities, devices kept):
- Sources `reauth` | `reconfigure` | `options`; `flow_start` adds `step_id` (= source; `user` for new entries) and `entry { entry_id, title, options }`; `entries` excludes the flow's own entry.
- `create_entry.data` is merged into the entry's options (`null` removes a key, `********` keeps it), entry reloaded (`unload_entry` + `setup_entry`).
- Who answers: `entry_flows` lists it → plugin; else hub defaults:
  - `reauth`: `[oauth2]` → hub sign-in again; else a form of the schema's `password` fields (empty, never prefilled).
  - `options`: form of `option_keys` (current values, secrets redacted).
  - `reconfigure`: plugin only.
- `/api/integrations` lists `flows: { reauth, reconfigure, options }` per domain.

OAuth2 (`[oauth2]`; hub owns client credentials + tokens):
- New entry flow: hub step `oauth_app` (client ID/secret form, only when `application_credentials/<domain>` missing; shows redirect URI) → hub `external` step `oauth` (consent URL, PKCE, state bound to the flow) → callback stores token on the flow → plugin `flow_start` (`config_flow`) or entry created directly (no schema fields).
- In-flow token: plugin → hub `oauth2_token { flow_id }` (after the sign-in step) — e.g. to look up the account id for `configured()` checks.
- Entry token: `oauth2_token { entry_id, force_refresh? }` → `{ access_token, token_type: "Bearer", expires_at }`; only own entries; hub refreshes a minute before expiry, stores rotated refresh tokens, serialises refreshes per entry. Refresh token / client secret never sent to plugins.
- `invalid_grant` → entry `reauth_required` + notification; Reconnect runs the hub sign-in again for the same entry.
- Tokens: `oauth2/tokens/<entry_id>`; deleted with the entry.

Reauth (all plugin entries):
- `setup_entry` error that looks like bad credentials (`401`, `unauthorized`, `invalid_grant`, `reauth`, `password`, …; SDK `AuthFailed` / `auth_failed()`) → state `reauth_required`, no retries, one notification.
- Running entry: plugin → hub `request_reauth { entry_id, message? }` → same state + notification (once per episode).
- Repairs list it with fix link `#/integrations?reauth=<entry_id>` ("Reconnect"); failed plugin entries get "Try again now" (retry).

Entities / devices v2 (`register_entity` extra fields):
- `entry_id` (owning entry; unique id scoped `"<entry_id>:<unique_id>"`), `device_class`, `unit_of_measurement`, `state_class`, `entity_category` (`config`|`diagnostic`), `translation_key` (stored as attribute; no i18n yet), `supported_features`, `suggested_display_precision`, `options`, `has_entity_name` (friendly name = device name + name), `suggested_object_id`, `disabled_by_default`.
- `device`: `identifiers[]`, `connections[[type,id]]` (MAC lower-cased), `via_device`, `suggested_area` (new devices only), `configuration_url` (http/https), `hw_version`, `serial_number`; id `"<plugin>_<device.id>"`.
- Plugin → hub `set_states { states: [{ entity_id, state, attributes?, merge? }] }` (≤ 1000; only own entities) → `{ count, errors: [{entity_id, error}] }`.

Diagnostics:
- Hub → plugin `diagnostics { entry_id|null }` → any JSON (plugin redacts its own secrets).
- `GET /api/plugins/:id/diagnostics?entry_id=` → `{ generated_at, hub_version, plugin, entries, data, logs }`; hub redacts again: secret-looking keys, schema `password` fields, and any known secret option value found anywhere in strings.
- `GET /api/integrations/entries/:entry_id/diagnostics` → same file for plugin entries; built-in entries: `{ generated_at, hub_version, integration, entry, devices, entities[{entity_id, disabled, device_id, state, attributes}], data, oauth2? }` (same redaction).
- Built-ins: optional `Integration::diagnostics(hub, entry) -> JSON` (`data`; 20 s timeout). Richer: Hue (bridge identity/firmware, key accepted), MQTT (connection, discovery counts, items), Zigbee2MQTT (bridge snapshot + trouble counts).

## Wire protocol

Line-delimited JSON on stdin/stdout. **stderr** is captured into plugin logs. Requests carry `id`; notifications don't.

### Hub → plugin

| method | params | expected result |
|---|---|---|
| `initialize` | `{ "hub_version", "api", "plugin_id", "config": {...user options}, "multi_entry", "config_dir": "<plugin data dir, writable>" }` | `{ "services": [ServiceDesc]? }` |
| `setup_entry` / `unload_entry` (v2) | `{ "entry_id","title","options" }` / `{ "entry_id" }` | `{}` (error → entry `failed`) |
| `flow_start` / `flow_step` (v2) | see SDK v2 | `FlowResult` |
| `flow_abort` (v2, notification) | `{ "flow_id" }` | – |
| `diagnostics` (v2) | `{ "entry_id" }` | any JSON |
| `flow_start` entry flows (v2) | `+ "step_id", "entry": { "entry_id","title","options" }` | `FlowResult` |
| `call_service` | `{ "domain","service","entity_ids":[...],"data":{...},"context" }` | any JSON (returned to caller as `response`) |
| `event` (notification) | `{ "subscription": n, "event": Event }` | – |
| `config_updated` (notification) | `{ "config": {...} }` | – |
| `shutdown` (request) | `{}` | `{}` then exit; hub kills after 5 s |

### Plugin → hub

| method | params | result |
|---|---|---|
| `register_entity` | `{ "entity_id"?, "unique_id", "domain", "name", "icon"?, "device"?: { "id","name","manufacturer","model","sw_version" }, "area"?: "Living room", "attributes"?: {}, "state"?: "on" }` | `{ "entity_id" }` (hub picks id if omitted: `<domain>.<slug(name)>`) |
| `set_state` | `{ "entity_id","state","attributes"?: {} , "merge"?: true }` (own entities only) | `State` |
| `set_states` (v2) | `{ "states": [{ "entity_id","state","attributes"?,"merge"? }] }` | `{ "count","errors" }` |
| `oauth2_token` (v2, `[oauth2]`) | `{ "entry_id" \| "flow_id", "force_refresh"? }` | `{ "access_token","token_type","expires_at"? }` |
| `request_reauth` (v2) | `{ "entry_id","message"? }` | `{}`; entry → `reauth_required` |
| `remove_entity` | `{ "entity_id" }` (own entities only) | `{}` |
| `fire_event` | `{ "event_type","data" }` (`fire_events`) | `{}` |
| `call_service` | `{ "domain","service","target"?:{...},"data"?:{} }` (`call_services`) | `{ "changed_states","response" }` |
| `get_state` | `{ "entity_id" }` (own / `read_states`) | `State \| null` |
| `get_states` | `{ "domain"? }` | `[State]` (own + `read_states` only) |
| `subscribe_events` | `{ "event_type"? }` (`subscribe_events`) | `{ "subscription": n }` |
| `register_service` | `ServiceDesc` | `{}` — calls arrive as `call_service` |
| `log` (notification) | `{ "level":"debug"\|"info"\|"warn"\|"error","message" }` | – |
| `store_get` / `store_set` | `{ "key" }` / `{ "key","value" }` | persistent per-plugin KV |

Service routing: a `call_service` for `light.turn_on` targeting an entity owned by the plugin is routed to that plugin (`domain`, `service` passed through). Services registered via `register_service` are routed to the registering plugin.

Errors: JSON-RPC error object `{ "code": -32000, "message": "..." }`.

## Hub behaviour (normative)

- Requests from a plugin are handled concurrently; responses may arrive out of order — match by `id`.
- Plugin folder name = manifest `id`. `command` required; `command_by_arch.<arch>` overrides it when present.
- Hub applies `options` schema defaults before `initialize`; changing options in the UI restarts the plugin.
- `initialize` params include both `data_dir` (writable, `plugin_data/<id>`) and `config_dir`.
- `ping` from hub must be answered; hub also answers plugin `ping`.
- `log` levels: `debug|info|warn|warning|error`.
- `register_entity` without `state` keeps existing state. `set_state` merges attributes by default (`merge: false` replaces).
- `remove_entity` fires `state_changed` with `new_state: null`.
- `ServiceDesc.access` — who may call the service: `control` (anyone who may operate the entities it targets; untargeted calls need a whole-home scope), `configure`, `admin` or `sensitive` (admins; agents ask a person first unless allowed to act without asking). **Omitted = `admin`** (deny by default). SDKs: `service(..., access="control")` / `{ access: 'control' }`.
- Reserved names keep the hub's floor whatever is declared: `*.reload`, `automation.turn_on/off/toggle`, `homeassistant.*` → at least `configure`; `rest*`, `shell_command.*`, `command_line.*`, `python_script.*`, `mqtt.publish/dump`, `ai.*`, `zwave_js.*`, `matter.*`, `system.*` → `sensitive` (`core::services::unregistered_access`).
- `register_service` for an entity domain (light, switch, …) is not registered globally — calls route to the plugin via entity ownership (`call_service` request to plugin with only plugin-owned `entity_id`s).
- `call_service` hub → plugin params: `{ domain, service, entity_ids: [...], data, context }` — targets already resolved to plugin-owned entity ids.
- `call_service` plugin → hub: `target` uses Target shape (`entity_id`/`area_id`/`device_id`); top-level `entity_id` also accepted.
- `store_get` returns raw stored value (or `null`); `store_set` returns `{}`.
- `subscribe_events` → `{subscription}`; `unsubscribe_events {subscription}` supported.
- Crash → restart with exponential backoff (1 s doubling, capped at 300 s), reset after 60 s healthy.

## SDKs

- Python: `sdk/python/alfred_plugin.py` (single file, stdlib only, asyncio). v2: entries, flows (incl. entry flows: `flow.entry`, `flow.update_entry`), `set_states`, diagnostics, `oauth2_token`, `request_reauth`, `AuthFailed`.
- Node: `sdk/node/alfred-plugin.mjs` (single file, no deps, Node ≥ 18). v2 parity: `onSetupEntry`, `flowStep`, entity v2 fields, `setStates`, `onDiagnostics`, `oauth2Token`, `requestReauth`, `AuthFailed`. Tests: `node --test sdk/node/test/*.test.mjs`.
- Rust: `crates/alfred-plugin` (tokio). v2: `on_setup_entry`, `on_flow` (`Flow::entry`), `on_diagnostics`, `set_states`, `oauth2_token`, `flow_oauth2_token`, `request_reauth`, `auth_failed()`.
- Fake hub `sdk/testing/fake_hub.py` speaks v2 (`flow`, `flow-step`, `entry-add`, `diag`; `[oauth2]`: `oauth2_token`, `revoke`, `reauth`; `request_reauth`). Tests: `python3 -m unittest discover -s sdk/testing`.

Example plugins: `plugins/examples/` (`openweather` = SDK v2 reference).
