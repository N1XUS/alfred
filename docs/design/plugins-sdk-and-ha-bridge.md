# Design: integration breadth — plugin SDK v2 + community store + HA bridge

> **Decision 2026-12-10:** hub stays on Raspberry Pi 2 (armv7, 32-bit, 1 GiB); no 64-bit upgrade. Plan for it.

Status: draft 2026-12-10 · Roadmap item: Tier 1 "Integration breadth strategy" · Pillar 6 "Works with what you have"

## 0. TL;DR

- Do **both**, same plumbing: SDK v2 (multi-entry, multi-step flows, richer entity model, permissions, sandbox, signed store) is the base; the HA bridge is **one Alfred plugin built on SDK v2**.
- Bridge choice: **Option 1 — real HA Core as a separate process, Alfred mirrors it over HA's WebSocket/REST API.** Two modes:
  - **Remote** (works on Pi 2): connect to an HA instance running elsewhere (home server, existing HA install).
  - **Managed** (64-bit hosts with ≥ 2 GiB RAM only): Alfred runs HA Container (or a uv venv) with only the integrations the user picked.
- Option 2 (fake `hass` shim) rejected: re-implements HA core helpers, breaks monthly. Option 3 (manifest translation) kept only as **metadata** source: catalog, discovery matchers, "supported via bridge" hints — not code.
- Pi 2 (armv7, 1 GiB) **cannot run current HA**: HA dropped armv7 after 2025.12; Core needs Python 3.14; no armv7 wheels. Honest answer: Pi 2 users get SDK plugins + remote bridge.
- Native Rust integrations stay first choice for the top ~50 brands (heating/energy/presence pillars); bridge = long tail; SDK = community.

## 1. Current state (repo, 2026-12-10)

| Area | Today | Where |
|---|---|---|
| Built-ins | ~80 Rust integrations, `Integration` trait, `ConfigEntry` (many per domain), `SetupCtx` (spawn/add_entity/add_service, auto-teardown), OAuth2 framework (PKCE, device code, reauth), discovery matchers (mDNS/SSDP/MQTT), `scan()` | `crates/alfred/src/integrations/mod.rs` |
| Process plugins | JSON-RPC 2.0 over stdio, any language; supervise + backoff (1 s → 300 s); entities/services/events/KV store; stderr → logs; `ping` | `crates/alfred/src/plugins/mod.rs`, `docs/plugins.md` |
| Manifest | `id,name,version,description,author,homepage,command,command_by_arch,env,config_schema,[discovery]` | `plugins/mod.rs::Manifest` |
| SDKs | Python (stdlib, 601 LOC), Node (no deps, 337 LOC), Rust (`crates/alfred-plugin`, tokio) | `sdk/`, `crates/alfred-plugin` |
| Test kit | `sdk/testing/fake_hub.py` (REPL + scripted `-e`, CI exit codes) | `docs/plugin-guide.md` |
| Store | registries = HTTPS JSON `{plugins:[Entry]}`; git (pinned ref) or `.tar.gz` + sha256; zip-bomb caps; `arch` filter; `update_available` flag; bundled offline registry (examples + SDK files) | `plugins/registry.rs` |
| Signing | Ed25519 exists for hub releases (`release.json.sig`) — **not** used for plugins | `crates/alfred/src/update.rs` |
| WS API | HA-compatible subset: `auth`, `get_states`, `subscribe_events`, `subscribe_entities`, `call_service`, `render_template`, `ping` | `docs/api.md` § WebSocket |
| HA import | automations / scripts / scenes / blueprints only (not config entries, not devices) | `POST /api/import/homeassistant` |

### SDK gaps (vs built-ins and vs HA)

| Gap | Impact | Notes |
|---|---|---|
| **One instance per plugin** (options, not config entries) | can't add 2 accounts / 2 bridges | built-ins have `ConfigEntry`; `/api/integrations` already lists `kind: plugin` |
| **Single-form config** only; no multi-step / menu / progress / abort / reauth / reconfigure | pairing flows (press button, enter PIN, pick device) impossible | same gap for built-ins (roadmap P3 "multi-step flows") |
| No OAuth2 for plugins | cloud integrations must hand-roll | built-in `oauth2::Spec` exists — expose it |
| Entity model thin: device_class/unit/state_class/entity_category/translation_key only as free attributes; device lacks `identifiers`, `connections`, `via_device`, `suggested_area`, `configuration_url` | energy page, stats, UI cards, AI explanations guess | registry `Device` already has `identifiers` |
| No discovery beyond mDNS/SSDP; no runtime discovery push | plugins can't report "found 3 bulbs" | DHCP/USB/BLE missing hub-wide too |
| No diagnostics hook | support = log scraping | roadmap: "diagnostics download" |
| No translations | English only | i18n is P1 hub-wide |
| No API version / compat range | hub change silently breaks plugins | `hub_version` sent, never checked |
| **No permissions**: plugin may `call_service` anything (locks, alarm, `shell`-like services), read all states, subscribe all events; runs as hub user with full FS/network | one bad plugin = whole home | biggest blocker for a community store |
| **No signatures**, no review tiers, no revocation; git installs run arbitrary code from HEAD of a ref | supply-chain risk | |
| No update entities / one-tap plugin update / rollback | stale plugins | hub has signed update + rollback already |
| No resource limits | Python plugin leak OOMs a Pi 2 | |
| DX: copy-SDK-file packaging, no template, no `dev` loop against real hub, no conformance tests | friction | fake hub is good base |

## 2. SDK v2 — what to add (prioritised)

### P0 — protocol and model (unblocks bridge + real community plugins)

- **Manifest v2** (`plugin.toml`, v1 still accepted):
  ```toml
  api = "2"                      # protocol major; hub refuses unknown majors
  min_hub = "0.40"               # semver range check before start
  domain = "acme"                # integration domain; entries live under it
  multi_entry = true             # config entries instead of single options
  iot_class = "local_push"       # local_push|local_polling|cloud_push|cloud_polling (shown in UI, privacy badge)
  [permissions]                  # declared, shown at install, enforced by hub
  network = ["lan", "https://api.acme.com"]   # lan | any | host list (advisory on non-Linux)
  services_call = ["notify.*"]   # services on entities it does NOT own; default none
  states_read = ["sensor.*"]     # default: own entities only
  events = ["state_changed"]
  devices = ["/dev/ttyUSB*"]     # serial/USB passthrough, sandbox bind
  [oauth2]                       # reuse integrations::oauth2::Spec
  authorize_url = "…"; token_url = "…"; scopes = ["…"]; pkce = true
  [translations]                 # dir with en.json, de.json… (HA strings.json shape)
  dir = "translations"
  ```
- **Config entries for plugins**: hub owns entries (`ConfigEntry{domain = plugin domain}`), plugin gets `setup_entry {entry_id, data, options}` / `unload_entry` requests; one process serves all entries. Entities tagged with `entry_id` → unload/remove cleans up. Reuses `IntegrationManager` retries + repairs.
- **Flow protocol** (one engine for built-ins, SDK plugins, HA bridge):
  ```
  hub→plugin  flow_start  {flow_id, source: user|discovery|reauth|reconfigure|options, context, discovery?}
  hub→plugin  flow_step   {flow_id, step_id, input}
  plugin→hub  result:     {type: form, step_id, schema(JSON Schema + x-selector), errors{field:key}, placeholders}
                        | {type: menu, options[]} | {type: progress, action} | {type: external, url}
                        | {type: create_entry, title, data, options} | {type: abort, reason}
  ```
  UI: generic step dialog (Rivet), JSON-Schema form already exists; add `x-selector` (entity/device/area/number/select/boolean/duration/color…) = same as blueprint selector widgets already built.
- **Entity v2 fields** (first-class, not attributes): `device_class, unit_of_measurement, state_class, entity_category, translation_key, supported_features, has_entity_name, suggested_object_id, disabled_by_default`. Device v2: `identifiers[], connections[[mac,…]], via_device, suggested_area, configuration_url, hw_version, serial`.
- **Batching**: `set_states [{entity_id,state,attributes}]` (one lock, one bus burst) — bridge mirrors hundreds of entities.
- **Diagnostics**: hub→plugin `diagnostics {entry_id, device_id?}` → JSON; hub redacts schema-secret keys, zips with logs + manifest → "Download diagnostics" on device/entry page.
- **Discovery v2**: manifest matchers add `dhcp` (hostname/MAC OUI), `usb` (vid/pid), `bluetooth` (service uuid/manufacturer id) once the hub watchers exist; runtime `discovered {unique_id, title, data}` notification → Discovered inbox → `flow_start{source: discovery}`.
- **Service desc v2**: `fields` with selectors, `response: none|optional|only`, `sensitive: bool` (→ MCP/assistant confirmation, admin-only), `target` spec.

### P1 — trust: permissions, sandbox, signed store

- **Hub-side enforcement** (all OSes): `call_service`/`get_state(s)`/`subscribe_events` checked against `[permissions]`; default = own entities + own services only. Plugin `call_service` runs with `Context{user: plugin:<id>}` → shows in brief/audit/undo.
- **OS sandbox** (Linux; best-effort, degrade with warning):
  - separate uid per plugin (or `DynamicUser` via `systemd-run --scope`), plugin dir read-only, only `plugin_data/<id>` writable;
  - `bubblewrap` if present else Landlock (kernel ≥ 5.13; Pi OS fine) + `no_new_privs` + seccomp default deny list;
  - cgroup v2 `memory.max` (default 64 MiB Pi 2, 256 MiB elsewhere; manifest may request more, user approves), `pids.max`, CPU weight;
  - network: no namespace by default (LAN discovery needs host net); `network = []` → `--unshare-net`.
- **Signed index** (reuse `update.rs` Ed25519):
  - index JSON + `index.json.sig`; project root key pinned in binary (as `deploy/release-key.pub`); third-party registries = own key pinned at add time (TOFU + fingerprint shown).
  - entries **must** be archives with `sha256` (git installs = "developer mode" only); per-arch archives `archives: {arm: {url, sha256}, aarch64: …}`.
  - publisher key per author; archive carries `SIGNATURE` by publisher; index signs (entry → publisher key fingerprint) → two-party: index can't swap code, author can't bypass review.
  - **revocation list** in index (`revoked: [{id, versions, reason}]`) → hub disables + repair issue.
- **Review tiers** (badge in store): `official` (Alfred repo, CI + human review) · `verified` (human-reviewed release, sandbox-clean, permission diff reviewed) · `community` (automated checks only: manifest lint, conformance suite, malware/secret scan, permissions ≤ declared) · `unlisted` (user-added registry). Permission **increase** on update → re-consent, never silent.
- **Updates**: `update.plugin_<id>` entities (existing `update` domain) → one-tap install, keep previous version dir → rollback on failed `initialize` (mirror of hub safe-mode). Auto-update opt-in per plugin, default off for `community`.

### P2 — developer experience

- `alfred plugin new <name> --lang rust|python|node` → template (manifest v2, SDK vendored or pinned, tests, GitHub Actions: lint, conformance, cross-build armv7/aarch64/x86_64, pack, sign, publish PR to index).
- `alfred plugin dev <dir> --hub https://hub.local` → hub runs plugin from a dev mount / or proxies stdio over WS (token, admin), auto-restart on file change, live logs; `dev` plugins badged + sandboxed.
- `alfred plugin pack|sign|publish`.
- Test kit: fake hub v2 (flows, entries, diagnostics, permissions denial), **conformance suite** (`fake_hub.py --conformance`: init timing, unique_id stability, unavailable on disconnect, no stdout noise, shutdown ≤ 4 s, memory under budget), language adapters (pytest fixture, `node:test` helper, Rust `alfred_plugin::testing`).
- SDK packaging: publish `alfred-plugin` to PyPI / npm / crates.io (keep single-file vendoring as option).
- Docs site: protocol reference (generated from one schema), cookbook (polling device, push device, OAuth cloud, discovery, pairing flow), "porting a HA integration" guide (map `DataUpdateCoordinator`, `ConfigFlow`, platforms → SDK).
- Pi 2 guidance: Rust/Go for resident plugins (≈ 3–8 MiB RSS); Python ≈ 15–25 MiB, Node ≈ 35–50 MiB per process; store shows measured RSS.

### Deferred / non-goals

- WASM plugins: attractive isolation, but networking/async in WASI still awkward and Cranelift (wasmtime) has no 32-bit ARM backend → interpreter only on Pi 2. Revisit 2027.
- Frontend plugin API (custom cards) — separate design (gap doc P1).

## 3. HA bridge — options compared

| | (1) Real HA Core, mirrored over WS ("remote HA") | (2) Python shim, fake `hass` | (3) Translate manifests → Alfred plugins |
|---|---|---|---|
| Idea | HA Core process with only chosen integrations; Alfred plugin `ha_bridge` speaks HA WS + REST, mirrors entities/devices/areas, forwards services/flows | import `homeassistant.components.<x>` against a stub `hass` implementing just enough core | read `manifest.json` (+ `strings.json`, discovery matchers) and generate plugin wrappers |
| Coverage | High: any integration that runs in HA Container without Supervisor/add-ons; UI flows, options, reauth all native | Low–medium: integrations use `entity_platform`, `DataUpdateCoordinator`, registries, `aiohttp_client`, `Store`, translations, `config_entries` lifecycle, loop checks — the "fake" grows into HA core; HA's own test harness (`pytest-homeassistant-custom-component`) uses **real** core for this reason | Metadata only; Python code can't be translated. Useful for catalog + discovery + "available via bridge" |
| Pi 2 (armv7, 1 GiB) | ❌ local: no HA releases for armv7 after 2025.12, Core needs Python 3.14, no armv7 wheels (HA wheel index, piwheels lag). ✅ **remote mode** (HA elsewhere) | ❌ same Python 3.14 + wheels problem; or pin old HA (frozen, insecure) | ✅ (data only) |
| Footprint (64-bit) | Container image ≈ 1.5–2 GB disk; Core RSS ≈ 200–400 MB idle with few integrations (no authoritative baseline — measure in spike); startup 30–120 s | ~half of (1) RAM, same deps on disk | ~0 |
| Python deps | HA installs per-integration `requirements` on demand (uv, HA constraints file); container pre-has many | must replicate HA's requirement + constraint resolution | none |
| Maintenance vs monthly HA releases | Low: WS/REST API is HA's most stable public surface (frontend, companion apps, Node-RED, `remote_homeassistant`, openHAB "HassLink" all depend on it); pin HA version, bump after CI | **Very high**: internal helper APIs change every release; dev blog lists breaking changes monthly | Low (regenerate catalog per release) |
| Config flows → Alfred UI | REST `config_entries/flow` returns `data_schema` (voluptuous-serialised) + step ids; map to SDK flow protocol; strings from integration `translations/*.json` | must run flow handlers ourselves (needs core) | none |
| OAuth / cloud | Works with **application credentials**; redirect via `my.home-assistant.io` → needs callback reaching HA → Alfred proxies `/auth/external/callback` to loopback HA. ❌ anything needing Nabu Casa cloud (cloudhooks, cloud-linked Alexa/Google, cloud TTS/STT) | partial, hand work per provider | none |
| Licensing | HA Apache-2.0; deps vary (some GPL/LGPL/proprietary blobs). Alfred **does not redistribute** HA or deps — user's machine pulls official image / PyPI; process boundary. Use "Home Assistant" only descriptively (trademark) | Alfred would ship/vendor HA code + deps → redistribution obligations per dep | metadata (Apache-2.0, attribute) |
| Security | Python in its own container/uid; HA HTTP bound to 127.0.0.1; long-lived token in Alfred secret store; HA `.storage` (plaintext tokens) under 0700 dir; host network needed for discovery | same Python risk, but inside a process we must also make "safe" | none |
| Failure isolation | Excellent: HA crash → bridge entities `unavailable`, supervisor restart; Alfred core unaffected | good (process) but brittle | n/a |
| Effort | M–L (6–9 wks to useful) | L+ and never done | S |

### Recommendation

- **Build (1)** as plugin `ha_bridge` (Rust, `alfred-plugin` v2). Remote mode first (fast, Pi 2-friendly, also = migration path from an existing HA: "keep HA running, move control to Alfred gradually"). Managed mode second.
- **Use (3) as data**: weekly job parses HA `manifest.json` + generated `zeroconf/ssdp/dhcp/usb/bluetooth` matcher tables → signed `ha_catalog.json` in the store: name, iot_class, quality_scale, requirements, matchers. Powers search ("Roborock → via HA bridge, cloud, needs 64-bit host") and Discovered inbox hints.
- **Reject (2).**

### Bridge architecture (managed mode)

```
Alfred hub ── stdio JSON-RPC ── ha_bridge plugin (Rust) ──WS+REST, 127.0.0.1:<rand>── HA Core
   │ entities/services/flows                │ runner: podman|docker run ghcr.io/home-assistant/home-assistant:<pinned>
   │                                        │   or uv venv (HA "Core" method = deprecated/unsupported by HA)
   └ UI / MCP / automations                 └ config dir: plugin_data/ha_bridge/config (0700), included in backups
```

- **Bootstrap**: generate `configuration.yaml` with no `default_config`/`frontend`; load `http` (`server_host: 127.0.0.1`), `websocket_api`, `api`, `config`, `onboarding`, location/units/time zone from Alfred core config. Drive onboarding via REST (create owner → auth code → token → WS `auth/long_lived_access_token`); keep token in plugin store as secret. Recorder: in-memory SQLite (`db_url: sqlite://`) + `purge_keep_days: 1` → no SD wear; Alfred is the recorder.
- **Mirror**: on connect `config/entity_registry/list`, `config/device_registry/list`, `config/area_registry/list`, `get_services`, then `subscribe_entities` (compressed diffs) → `set_states` batches; `subscribe_events` for `*_registry_updated`, `config_entry` changes, integration-specific `<domain>_event`s (allowlist). Reconnect with full resync.
- **Services**: entity-domain calls on bridged entities → WS `call_service` (map ids); non-entity services (e.g. `roborock.get_maps`) registered with fields + `return_response`.
- **Flows**: Alfred "Add integration" → `POST /api/config/config_entries/flow {handler}` → step loop; `options` flows + reauth (`config_entries/flow/progress` filtered by source) mapped to SDK flow protocol. Selectors: HA `selector` dicts → `x-selector` (same vocabulary).
- **Discovery**: HA's own zeroconf/ssdp/dhcp run inside HA (host net). HA discovery flows (`source: zeroconf…`) appear via `config_entries/flow/subscribe` → Alfred Discovered inbox (dedupe against native matchers; native integration wins).
- **Media**: camera stills via HA `camera_proxy` proxied by plugin HTTP route (needs SDK v2 `http_route` capability); streams/WebRTC P3; images/media browse proxied similarly.
- **Webhooks/OAuth callbacks**: plugin-declared routes `/api/plugins/ha_bridge/proxy/{auth/external/callback, api/webhook/*}` → loopback HA. Still no inbound from internet unless relay is on.

### What won't work (honest limits)

- Pi 2 local HA (any version we'd ship) — remote mode only.
- Anything needing **Supervisor/add-ons** (add-on discovery, add-on-hosted servers; Alfred already covers MQTT/Z2M/zwave-js/matter-server clients natively).
- **Radio stacks inside the bridge**: ZHA, HA Bluetooth (needs BlueZ/D-Bus; collides with Alfred's passive BLE), Thread/OTBR, USB dongles shared with Alfred. Allowed only with explicit device passthrough; default deny.
- **Nabu Casa cloud**-dependent features; integrations relying on cloudhooks for push (fall back to polling or relay webhooks if the integration supports a plain webhook URL).
- HA **Assist**, frontend panels, Lovelace/custom cards, HA automations/scripts/helpers (Alfred owns these; HA automations import already exists).
- Integrations that write **long-term statistics** into HA recorder (e.g. utility cost importers) — data stays in HA's throwaway DB; needs per-integration adapter later.
- **Device triggers** (`device_automation`) — not mirrored in v1 (P3: map to Alfred device triggers).
- HACS `custom_components` — not in v1 (open question 4).
- Integrations that are "native" in Alfred (Hue, Shelly, ESPHome, Z2M/MQTT, Cast, Sonos…) — hidden in bridge catalog by default to avoid double ownership.

## 4. How it looks to users

| Concern | SDK plugin | Bridged HA integration |
|---|---|---|
| Find | Store tab: tier badge, permissions, iot_class, RAM, arch support | Same Integrations "Add" search; result row "via Home Assistant bridge" + requirements line (64-bit host / remote HA); bridge auto-offered on first such pick |
| Discovery | manifest matchers + runtime `discovered` → Discovered inbox → flow | HA discovery flows → same inbox, labelled "via bridge" |
| Setup | flow dialog (SDK flow protocol) | same dialog; HA translations; OAuth via external step + Alfred callback proxy |
| Entity ids | `<domain>.<slug(name)>`, unique_id stable | keep HA entity_id when free (imported automations keep working); collision → `_2`; unique_id `ha:<HA registry id>` |
| Names | `has_entity_name` → "Device + entity" | HA `name`/`original_name` + device name |
| Areas | `suggested_area` → match Alfred area by name, else onboarding room picker | HA area name matched to Alfred area (fuzzy + AI confirm), unmatched → room picker; Alfred area changes **not** pushed back (one-way, v1) |
| Status | plugin status + per-entry state; repairs on crash loop/permission denial | bridge entry status; HA down → all bridged `unavailable` + one repair "HA bridge offline", not 200 |
| Diagnostics | "Download diagnostics" (plugin hook + logs, redacted) | HA `diagnostics` integration download proxied + bridge logs + HA log tail |
| Updates | `update.plugin_<id>` | `update.ha_bridge` (pinned HA version bump after CI) |
| AI / MCP | entities/services in same registry → existing tools; `sensitive` services → confirmation; brief/undo attribute actions to `plugin:<id>` | identical; bridged lock/alarm/cover domains already confirm by domain; assistant can explain "this device is controlled through the HA bridge" |
| Privacy badge | `iot_class` + declared network hosts | HA `iot_class`; cloud integrations flagged as data-leaving (pillar 3) |

## 5. Phased plan

| # | Milestone | Content | Size | Weeks |
|---|---|---|---|---|
| 0 | Spike (go/no-go) | HA Container on Pi 4/5 64-bit + x86: measure RSS/disk/boot with 0, 5, 20 integrations; onboarding-by-API; flow over REST for 3 integrations (one OAuth) | S | 1 |
| 1 | SDK v2 protocol | manifest v2 + `api`/`min_hub` checks; config entries for plugins; flow protocol + Rivet step dialog (also used by built-ins → closes "multi-step flows"); entity/device v2 fields; `set_states`; service desc v2; diagnostics; update all 3 SDKs + fake hub | L | 4–5 |
| 2 | Bridge remote mode | `ha_bridge` plugin: connect URL+token, mirror registries/states, services, events allowlist, area mapping, reconnect/resync, repair | M | 2–3 |
| 3 | Trust | hub-side permissions; Linux sandbox (uid, bwrap/Landlock, cgroup limits); signed index + publisher keys + revocation; update entities + rollback | M–L | 3–4 |
| 4 | Bridge managed mode | runner (podman/docker; uv venv fallback), bootstrap/onboarding, pinned HA version, flows proxy, discovery forward, OAuth/webhook proxy routes, camera stills, backups inclusion, HA catalog (option 3 data) | L | 4–6 |
| 5 | DX + store launch | `alfred plugin new/dev/pack/sign/publish`, templates + CI, conformance suite, docs site + "port a HA integration" guide, official index repo + review process | M | 3 |
| 6 | Later | device triggers, streams/WebRTC via bridge, stats import adapters, DHCP/USB/BLE discovery hooks, HACS opt-in | M each | — |

Order rationale: 1 → 2 gives Pi 2 users value early and exercises SDK v2 on a big real plugin; 3 before opening the community store; 4 depends on spike numbers.

## 6. Test strategy

- **Protocol**: one JSON Schema for all messages → generated SDK types + hub tests; golden transcripts replayed against hub and all 3 SDKs.
- **Conformance suite** in fake hub v2; run in CI for every SDK example and every store submission.
- **Bridge contract tests**: CI spins pinned HA container with HA's built-in `demo` integration (covers nearly every entity domain) → assert mirrored states/attributes, service round-trips, flows (demo has config + options flows), registry updates, reconnect.
- **Compat canary**: nightly against HA `beta`/`dev` image; failure → issue before monthly release; bridge pins last green version.
- **Integration allowlist tiers**: A = CI-tested with recorded fixtures (top ~30 requested), B = community-reported working (telemetry-free: user "works/broken" button → local note, opt-in report), C = untested (warning in flow).
- **Sandbox tests**: plugin attempting FS write outside data dir, forbidden `call_service`, fork bomb, memory hog → denied/limited, repair raised.
- **Store**: signature/rollback/revocation unit tests (tamper index, tamper archive, key rotation, downgrade refusal — mirror `update.rs` tests).
- **Pi 2 budget**: armv7 CI job: hub + 3 Rust plugins + remote bridge with 300 mirrored entities < 120 MiB RSS total; idle CPU < 5 %.
- Never contacts real devices in CI (fixtures, demo integration, fake hub only).

## 7. Risks

| Risk | L | I | Mitigation |
|---|---|---|---|
| HA WS/REST internal-ish commands (`config/*_registry/*`, flow REST) change | M | M | pin HA version; nightly canary; thin adapter layer per HA version |
| Managed HA too heavy for typical Alfred hardware → feature mostly unused | M | M | remote mode first; spike numbers decide; show RAM cost before install |
| Users expect "all 3000 HA integrations" | H | M | catalog shows honest status (tier A/B/C, won't-work list) |
| Double control (same device native + bridged) | M | M | native-wins denylist; dedupe by device identifiers/MAC |
| Supply-chain attack via store | M | H | signatures, tiers, sandbox, permission re-consent, revocation |
| Sandbox unavailable (old kernel, macOS dev) | M | M | hub-side permission enforcement always on; warn + require explicit approval for unsandboxed community plugins |
| Trademark/licensing confusion | L | M | no HA redistribution; descriptive naming only; attribution of catalog data |
| SDK v2 breaking v1 plugins | L | M | v1 accepted forever (adapter), `api` field gates new features |
| Maintainer load (reviews, HA bumps) | H | M | automated checks for `community` tier; human review only for `verified`; monthly bridge bump = 1 CI-gated PR |

## 8. Open questions (recommended answer in **bold**)

1. Pi 2 and the bridge: remote-only, or also support a frozen last-armv7 HA (2025.11/12) locally? — **Remote-only on armv7; managed mode on 64-bit ≥ 2 GiB. Frozen HA = unpatched Python stack, no.**
2. Managed runtime: container (Docker/Podman) or uv venv? — **Container first (HA-supported method, prebuilt wheels); venv as unsupported fallback for hosts without a container engine.**
3. Store trust model: only an official signed index, or also user-added third-party indexes? — **Both; official index signed by project key; third-party indexes pinned by key fingerprint, shown as "unlisted", forced sandbox + per-install consent.**
4. HACS `custom_components` in the bridge? — **Not in v1; later "expert" opt-in with an explicit warning (unreviewed Python with full HA privileges).**
5. Same brand both native and via bridge (Shelly, Hue, Tuya…): who wins? — **Native always; bridge hides those domains by default, user can override per integration.**

## Sources

- HA deprecation of Core/Supervised + 32-bit (armv7/armhf/i386), support end with 2025.12: https://home-assistant.io/blog/2025/05/22/deprecating-core-and-supervised-installation-methods-and-32-bit-systems/
- HA OS 17.0 drops 32-bit armv7 targets: https://github.com/home-assistant/operating-system/releases/tag/17.0
- HA Core Python 3.14 default/minimum (2026.3 changelog; core `AGENTS.md`): https://www.home-assistant.io/changelogs/core-2026.3 · https://raw.githubusercontent.com/home-assistant/core/dev/AGENTS.md
- HA WebSocket API: https://developers.home-assistant.io/docs/api/websocket
- Prior art, WS mirroring of a remote HA: `remote_homeassistant` https://github.com/custom-components/remote_homeassistant · openHAB "Home Assistant Link" binding https://community.openhab.org/t/home-assistant-link-binding/170403
- HA RAM: no authoritative idle baseline found (forum reports vary widely) → spike milestone 0 measures it.
