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

[discovery]                    # optional: matchers for the hub's shared LAN watchers
# zeroconf: type required; name_prefix, txt (key → value, "*" = present), unique_id / title / prefill templates
mdns = [{ type = "_acme._tcp", txt = { model = "*" }, unique_id = "{txt:id|name}", prefill = { host = "{host}" } }]
# SSDP: st, server (substring), headers, manufacturer / model (fetches the description XML)
ssdp = [{ st = "urn:schemas-upnp-org:device:Basic:1", manufacturer = "Acme" }]
```

Discovery matches show under Integrations → Discovered; Configure saves the pre-filled values as the plugin's options (`PUT /api/plugins/:id/options`). Template vars: `{name}` `{host}` `{hostname}` `{port}` `{txt:key}` (mDNS), `{host}` `{port}` `{usn}` `{uuid}` `{header:x}` `{friendly_name}` `{manufacturer}` `{model}` `{serial}` (SSDP); `a|b` = first non-empty.

Install: `POST /api/plugins/install {"source": "<git url | local path>"}` (git clone / copy into plugins dir), or drop the folder in manually and restart. User options stored by hub, passed in `initialize`.

## Wire protocol

Line-delimited JSON on stdin/stdout. **stderr** is captured into plugin logs. Requests carry `id`; notifications don't.

### Hub → plugin

| method | params | expected result |
|---|---|---|
| `initialize` | `{ "hub_version", "plugin_id", "config": {...user options}, "config_dir": "<plugin data dir, writable>" }` | `{ "services": [ServiceDesc]? }` |
| `call_service` | `{ "domain","service","entity_ids":[...],"data":{...},"context" }` | any JSON (returned to caller as `response`) |
| `event` (notification) | `{ "subscription": n, "event": Event }` | – |
| `config_updated` (notification) | `{ "config": {...} }` | – |
| `shutdown` (request) | `{}` | `{}` then exit; hub kills after 5 s |

### Plugin → hub

| method | params | result |
|---|---|---|
| `register_entity` | `{ "entity_id"?, "unique_id", "domain", "name", "icon"?, "device"?: { "id","name","manufacturer","model","sw_version" }, "area"?: "Living room", "attributes"?: {}, "state"?: "on" }` | `{ "entity_id" }` (hub picks id if omitted: `<domain>.<slug(name)>`) |
| `set_state` | `{ "entity_id","state","attributes"?: {} , "merge"?: true }` | `State` |
| `remove_entity` | `{ "entity_id" }` | `{}` |
| `fire_event` | `{ "event_type","data" }` | `{}` |
| `call_service` | `{ "domain","service","target"?:{...},"data"?:{} }` | `{ "changed_states","response" }` |
| `get_state` | `{ "entity_id" }` | `State \| null` |
| `get_states` | `{ "domain"? }` | `[State]` |
| `subscribe_events` | `{ "event_type"? }` | `{ "subscription": n }` |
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
- `register_service` for an entity domain (light, switch, …) is not registered globally — calls route to the plugin via entity ownership (`call_service` request to plugin with only plugin-owned `entity_id`s).
- `call_service` hub → plugin params: `{ domain, service, entity_ids: [...], data, context }` — targets already resolved to plugin-owned entity ids.
- `call_service` plugin → hub: `target` uses Target shape (`entity_id`/`area_id`/`device_id`); top-level `entity_id` also accepted.
- `store_get` returns raw stored value (or `null`); `store_set` returns `{}`.
- `subscribe_events` → `{subscription}`; `unsubscribe_events {subscription}` supported.
- Crash → restart with exponential backoff (1 s doubling, capped at 300 s), reset after 60 s healthy.

## SDKs

- Python: `sdk/python/alfred_plugin.py` (single file, stdlib only, asyncio).
- Node: `sdk/node/alfred-plugin.mjs` (single file, no deps).
- Rust: `crates/alfred-plugin` (tokio).

Example plugins: `plugins/examples/`.
