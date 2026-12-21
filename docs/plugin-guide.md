# Writing an Alfred plugin in 5 minutes

A plugin = a folder with `plugin.toml` + a program. The hub starts the program, talks JSON-RPC over its stdin/stdout ([protocol](plugins.md)), restarts it if it crashes. Any language works; SDKs make it ~20 lines:

| Language | SDK | Deps |
|---|---|---|
| Python ≥ 3.9 | `sdk/python/alfred_plugin.py` — copy into your plugin folder | stdlib only |
| Node ≥ 18 | `sdk/node/alfred-plugin.mjs` — copy into your plugin folder | none |
| Rust | `crates/alfred-plugin` (tokio) | `alfred-plugin`, `tokio`, `serde_json`, `anyhow` |

Examples: `plugins/examples/` — `openweather` (Python, SDK v2: entries per location, setup flow, diagnostics), `ping-presence` (Python, subprocess), `virtual-thermostat` (Node, events + calling other services), `rpi-gpio` (Rust, hardware, per-arch binaries).

## 1. Hello world

Goal: one `switch.hello` entity that can be turned on/off, plus a custom `hello.greet` service.

### Python

`hello/main.py`:

```python
from alfred_plugin import Plugin

p = Plugin()
sw = None

@p.on_init
async def init(config):
    global sw
    sw = await p.entity(domain="switch", unique_id="hello", name="Hello", state="off")
    p.log.info(f"started, config={config}")

@p.service("switch", "turn_on")
async def on(call):
    await sw.set("on")

@p.service("switch", "turn_off")
async def off(call):
    await sw.set("off")

@p.service("hello", "greet", description="Say hello")
async def greet(call):
    return {"greeting": f"Hello, {call.data.get('name', 'world')}!"}

p.run()
```

### Node

`hello/main.mjs`:

```js
import { Plugin } from './alfred-plugin.mjs';

const p = new Plugin();
let sw;

p.onInit(async (config) => {
  sw = await p.entity({ domain: 'switch', unique_id: 'hello', name: 'Hello', state: 'off' });
  p.log.info('started', config);
});
p.service('switch', 'turn_on', async () => { await sw.set('on'); });
p.service('switch', 'turn_off', async () => { await sw.set('off'); });
p.service('hello', 'greet', async (call) => ({ greeting: `Hello, ${call.data.name ?? 'world'}!` }),
  { description: 'Say hello' });

p.run();
```

### Rust

`Cargo.toml`: `alfred-plugin = { git = "…", package = "alfred-plugin" }` (or `path`), `tokio = { version = "1", features = ["full"] }`, `serde_json = "1"`, `anyhow = "1"`.

```rust
use alfred_plugin::{EntityConfig, Plugin};
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let plugin = Plugin::new();

    // switch.turn_on / turn_off / toggle for our entities
    plugin.on_service("switch", "*", {
        let p = plugin.clone();
        move |call| {
            let p = p.clone();
            async move {
                let state = if call.service == "turn_on" { "on" } else { "off" };
                for id in &call.entity_ids {
                    p.set_state(id, state, json!({})).await?;
                }
                Ok(json!({}))
            }
        }
    });

    plugin.on_service("hello", "greet", |call| async move {
        let name: String = call.get("name").unwrap_or_else(|| "world".into());
        Ok(json!({ "greeting": format!("Hello, {name}!") }))
    });

    plugin
        .run(|p, config| async move {
            p.register_entity(EntityConfig::new("switch", "hello", "Hello").state("off")).await?;
            p.info(format!("started, config={config}"));
            Ok(())
        })
        .await
}
```

Full example: `crates/alfred-plugin/examples/hello.rs`.

## 2. The manifest

`hello/plugin.toml`:

```toml
id = "hello"                       # [a-z0-9_]+, unique — also the folder name on the hub
name = "Hello"
version = "0.1.0"
description = "Hello world plugin"
author = "you"
homepage = "https://github.com/you/alfred-hello"
command = ["python3", "main.py"]   # or ["node", "main.mjs"] / ["./bin/hello"]; cwd = plugin dir

[command_by_arch]                  # optional, prebuilt binaries; key = Rust std::env::consts::ARCH
aarch64 = ["./bin/hello-arm64"]    # 64-bit Pi OS, Apple Silicon (!) — see note below
arm     = ["./bin/hello-armv7"]    # 32-bit Pi OS
x86_64  = ["./bin/hello-x64"]

[env]                              # optional extra env vars
PYTHONUNBUFFERED = "1"

[config_schema]                    # JSON Schema (as TOML); the UI renders a form from it
type = "object"
required = ["name"]
[config_schema.properties.name]
type = "string"
title = "Your name"
[config_schema.properties.interval]
type = "integer"
default = 60                       # defaults are applied by the hub / fake hub

# Scope: what the plugin may do beyond its own entities (shown to the admin; undeclared = refused)
call_services = ["notify.notify", "switch.*"]   # hub services it calls; "domain.*" = control services only
fire_events = ["hello_greeted"]                 # event types it fires (never hub types like state_changed)
subscribe_events = ["state_changed"]            # event types it listens to ("*" = all)
read_states = ["sensor"]                        # entity domains it reads ("*" = all)
```

Notes:
- `command_by_arch` keys are CPU arch only, not OS — `aarch64` matches both Linux-arm64 and macOS-arm64. Keep `command` as a fallback.
- `format = "password"` on a string property → masked input in the UI.
- Scope keys: leave out what you don't use. Own entities (registered with `entity`/`register_entity`) are always writable and readable; own services need no `call_services` entry. A missing entry fails the call with an error naming it, e.g. `add "light.turn_on" … to call_services in plugin.toml`. Details: docs/plugins.md → Scope.

## 3. Run it against the fake hub

`sdk/testing/fake_hub.py` (Python ≥ 3.11, no deps) spawns your plugin from `plugin.toml`, sends `initialize`, implements every hub method in memory, and prints all traffic:

```sh
python3 sdk/testing/fake_hub.py hello -c '{"name": "Ada"}'      # interactive REPL
> states
> call switch.turn_on switch.hello
> call hello.greet {"name": "Ada"}
> state sensor.outside 21.5 {"unit_of_measurement": "°C"}       # fake an external entity → state_changed
> event my_event {"x": 1}
> config {"name": "Bob"}                                         # → config_updated
> quit                                                           # → shutdown
```

Scripted (CI-friendly; exit code 1 if a `wait` times out or a call fails):

```sh
python3 sdk/testing/fake_hub.py hello -q \
  -e 'wait-entities 1' -e 'call switch.turn_on switch.hello' -e 'wait switch.hello on' -e 'states'
```

Flags: `-c JSON|@file.json` config, `-e CMD` (repeatable), `-i` REPL after `-e`, `-q` hide raw traffic, `-v` untruncated traffic, `--command '…'` override the command, `--data-dir` keep the store between runs.

Calls to services nobody owns are emulated: `switch|light|fan|input_boolean.turn_on/turn_off/toggle` flip the target's state; `notify.*` is printed.

## 4. Install on a hub

- Copy the SDK file into the plugin folder (Python/Node) or build binaries (Rust).
- `POST /api/plugins/install {"source": "https://github.com/you/alfred-hello"}` (git) or a local path, as the owner (fresh password) — or drop the folder into `<config_dir>/plugins/hello/` and restart.
- Plugins run as the hub's user with its file access: owners install only code they trust (docs/plugins.md → Trust).
- Configure in the UI (form from `config_schema`); logs: `GET /api/plugins/hello/logs`.

## SDK cheat sheet

| | Python | Node | Rust |
|---|---|---|---|
| init | `@p.on_init async def f(config)` | `p.onInit(async config => …)` | `plugin.run(\|p, config\| async move {…})` |
| entity | `e = await p.entity(domain=, unique_id=, name=, device=, state=, **attrs)` | `e = await p.entity({domain, unique_id, name, device, state, ...attrs})` | `p.register_entity(EntityConfig::new(d, uid, name).attr(k, v)).await?` |
| state | `await e.set("on", brightness=200)` | `await e.set('on', {brightness: 200})` | `e.set("on", json!({"brightness": 200})).await?` |
| handle service | `@p.service("light", "turn_on")` | `p.service('light', 'turn_on', fn)` | `plugin.on_service("light", "turn_on", f)` |
| call service | `await p.call_service("light.turn_on", {...}, entity_id="light.x")` | `await p.callService('light.turn_on', {data, entity_id})` | `p.call_service_target("light.turn_on", json!("light.x"), json!({})).await?` |
| events | `await p.subscribe("state_changed", handler)` | `await p.subscribe('state_changed', h)` | `p.subscribe(Some("state_changed"), h).await?` |
| state read | `await p.get_state(id)` / `get_states(domain)` | `getState` / `getStates` | `get_state` / `get_states` |
| log | `p.log.info(...)` | `p.log.info(...)` | `p.info(...)` |
| store | `await p.store.get(k, default)` / `.set(k, v)` | `p.store.get(k, dflt)` / `.set` | `store_get::<T>(k)` / `store_set(k, &v)` |
| periodic | `p.every(60, fn)` | `p.every(60_000, fn)` | `tokio::spawn` + `interval` |
| shutdown | `@p.on_shutdown` | `p.onShutdown(fn)` | `plugin.on_shutdown(f)` |
| config change | `@p.on_config_updated` | `p.onConfigUpdated(fn)` | `plugin.on_config_updated(f)` |

### SDK v2 (Python / Node / Rust; manifest `api = "2"`, `multi_entry = true`, optional `config_flow = true`)

| | Python | Node | Rust |
|---|---|---|---|
| set up entry | `@p.on_setup_entry async def f(entry)`; `entry.options`, `entry.title`, `entry.data` (scratch) | `p.onSetupEntry(async (entry) => …)`; same fields | `plugin.on_setup_entry(\|e: Entry\| async move {…})`; `e.get::<T>("key")` |
| entry entity | `await entry.entity(domain, uid, name, device_class=, unit_of_measurement=, has_entity_name=True, device={…})` | `await entry.entity({ domain, unique_id, name, device_class, unit_of_measurement, device })` | `EntityConfig::new(..).entry(&e.entry_id).device_class("temperature").unit("°C")` |
| entry poll | `entry.every(600, fn)` (cancelled on unload) | `entry.every(600_000, fn)` (cleared on unload) | own task; stop in `on_unload_entry` |
| unload | `@p.on_unload_entry` (optional) | `p.onUnloadEntry(fn)` | `plugin.on_unload_entry(f)` |
| flow step | `@p.flow_step("user") async def f(flow, data)` → `Flow.form/menu/progress/external/create_entry/abort(...)` | `p.flowStep('user', async (flow, input) => Flow.form(…))` → `Flow.form/menu/progress/external/createEntry/abort` | `plugin.on_flow(\|f: Flow\| async move {…})` → `FlowResult::form(..).error(k, msg)`, `FlowResult::create(title, json!)`, `FlowResult::abort(r)` |
| flow state | `flow.context` (dict), `flow.discovery`, `flow.entries`, `flow.configured(k, v)` | `flow.context` (object), same | `f.context` (`Arc<Mutex<Map>>`), `f.discovery`, `f.entries`, `f.configured(k, &v)` |
| entry flows | `@p.flow_step("reconfigure")`; `flow.entry`; `flow.update_entry(data)` | `p.flowStep('reconfigure', …)`; `flow.entry`; `flow.updateEntry(data)` | `f.step_id == "reconfigure"`; `f.entry`; `FlowResult::create(title, data)` |
| batch states | `await p.set_states([(eid, state, attrs?), …])` | `await p.setStates([[entity, state, attrs?], …])` | `p.set_states(vec![StateUpdate::new(eid, s).attr(k, v)]).await?` |
| diagnostics | `@p.on_diagnostics async def f(entry) -> dict` | `p.onDiagnostics(async (entry) => ({…}))` | `plugin.on_diagnostics(\|e: Option<Entry>\| async move {…})` |
| OAuth token | `await p.oauth2_token(entry \| flow, force_refresh=False)` | `await p.oauth2Token(entry \| flow, { forceRefresh })` | `p.oauth2_token(&id, force).await?` / `p.flow_oauth2_token(&flow)` |
| bad credentials | `raise AuthFailed("…")`; running: `await p.request_reauth(entry, msg)` | `throw new AuthFailed('…')`; `await p.requestReauth(entry, msg)` | `Err(auth_failed("…"))`; `p.request_reauth(&id, msg).await?` |

- Old hub (API 1): v2 entity metadata sent as attributes, `set_states` falls back to one `set_state` each.
- `data is None` = step shown; dict = submitted. Return `Flow.form(..., errors={"field": "msg"})` to re-show with errors.
- Duplicate check: `if flow.configured("host", host): return Flow.abort("already_configured")`.
- Fake hub: `-e 'flow' -e 'flow-step user {"host": "10.0.0.2"}' -e 'diag'`; `-c '{…}'` becomes the first entry.
- Fake hub, OAuth2 / reauth: `[oauth2]` plugins get fake tokens (`flow` signs in first); `-e 'revoke entry1' -e 'call demo.refresh' -e 'entries'` shows `reauth_required`; `-e 'reauth entry1'` reconnects (new token, setup again) or, without `[oauth2]`, starts your `reauth` flow (finish with `flow-step reauth {…}`).
- Multi-step flows: see § Multi-step setup flows below.
- Entry flows: list the ones you answer in `entry_flows = ["reconfigure"]`; the first step id = the source; finish with `create_entry` (data merged into the entry's options, same entry id). Not listed → hub defaults: Reconnect = form of your `password` fields, Options = form of `option_keys`.
- Cloud accounts: add `[oauth2]` (authorize/token URLs, scopes) — the hub asks the user for the OAuth app credentials, runs the sign-in, keeps and refreshes tokens; you call `oauth2_token` before each API call (`force_refresh` after a 401). A revoked sign-in → Reconnect runs the sign-in again. Never store tokens in options.

Behaviour shared by all SDKs:
- `initialize` is answered immediately (with the announced services), then your init runs. If init throws, the error is logged and the plugin exits non-zero (hub restarts it with backoff).
- Requests are concurrent in both directions; replies are correlated by id. Default hub-request timeout 30 s.
- Service handler return value → caller's `response`. Throw/raise → JSON-RPC error (`RpcError` to pick the code).
- `@p.service` in a standard entity domain (`light`, `switch`, `climate`, …) is **not** announced to the hub — calls for entities you own are routed to you anyway. Other domains (`hello.greet`) are announced in the `initialize` result. Override with `register=True/False`. `service="*"` matches any service of that domain.
- Subscriptions are bound before the `subscribe_events` reply is handed to you — no events lost in between.
- `shutdown`, stdin EOF and SIGTERM all run shutdown hooks (≤ 4 s each) then exit.

### Multi-step setup flows

- One handler per step id; a step answers with the next step (`form` / `menu` / `progress` / `external`) or finishes (`create_entry` / `abort`). First step `user` (entry flows: the source).
- Data of earlier steps: keep it in `flow.context` (Python dict / Node object / Rust `f.context`); it lives in the plugin until the flow ends or is aborted (`flow_abort`).
- Hints for the UI: `last_step` (submit finishes: Add instead of Next), `title` (step header), `total_steps` ("Step 2 of 3").
  - Python: `Flow.form("creds", schema, last_step=True, title="Sign in", total_steps=2)`, `Flow.menu("user", [{"id": "manual", "label": "Enter address"}], title="How")`
  - Node: `Flow.form('creds', schema, { lastStep: true, title: 'Sign in', totalSteps: 2 })`, `Flow.menu('user', [{ id: 'manual', label: 'Enter address' }])`
  - Rust: `FlowResult::form("creds", schema).last_step().title("Sign in").total_steps(2)`, `FlowResult::menu("user", [("manual", "Enter address")])`
- Menu: options `["a"]`, `[{id, label}]` or `{a: "Label"}` (the object form is shown sorted by id); ids = a-z 0-9 `_` `-`; the pick is the next step id, called with no input (`data is None`).
- Errors: return the same form with `errors={"field": "msg"}` (`base` = whole form); the hub keeps the values typed (not secrets).
- Back (hub): the UI's Back re-shows the previous form / menu with the values entered; the plugin is not called and is asked for that step again on submit, so handle every step id at any time (overwrite `context` keys, don't append). No Back past `progress` / `external` steps.
- Fake hub: `-e 'flow' -e 'flow-step manual' -e 'flow-step manual {"host": "h"}' -e 'flow-back'` (menu pick = `flow-step <option>`; `flow-back` behaves like the hub's Back).
- Built-in examples: Hue (address → link button), Shelly (address → password only when needed), Jellyfin (server + key → user picked from a list).

## Rules

- **Write only your own entities**: `set_state` / `remove_entity` on an entity the plugin didn't register is refused; `register_entity` with an `entity_id` already in use gets a free id (`_2`) instead of taking it over.
- **Declare the rest** (`call_services`, `fire_events`, `subscribe_events`, `read_states`): the fake hub enforces the same scope, so missing entries show up while developing.
- **Never write to stdout** — it is the protocol channel. Python `print()` and Node `console.log` are redirected to stderr by the SDK; in Rust use `eprintln!`. stderr ends up in the plugin log.
- `unique_id` must be stable across restarts — the hub maps it to the same `entity_id` (user renames survive).
- Publish `unavailable` when the device/API is unreachable instead of stale values.
- Keep secrets in `config` (`format = "password"`), state in `p.store`, files in `config_dir` (passed in `initialize`, writable).
