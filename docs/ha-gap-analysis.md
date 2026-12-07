# Home Assistant gap analysis

Snapshot 2026-12-06. ✅ have · 🟡 partial · ❌ missing. Priority: **P0** next, **P1** soon, **P2** later.

## Where Alfred already leads
- Runs on Pi 2 (armv7, ~13 MB static binary, ~30 MB RSS); HA dropped 32-bit ARM
- AI-first assistant w/ tool calling + offline intent fallback; AI automation drafting
- Free self-hosted remote relay + LAN pairing QR (HA: Nabu Casa paid)
- Single binary, no Python/Docker; plugins in any language (JSON-RPC stdio)

## Device ecosystem
| Area | Status | Gap | Prio |
|---|---|---|---|
| Zigbee | ✅ via Zigbee2MQTT (`integrations/zigbee2mqtt/` on MQTT; docs/zigbee.md) | • MQTT discovery: light (json schema: color modes, effects, transition, xy/hs/color_temp), switch, sensor, binary_sensor, cover, lock, climate (incl. swing_horizontal), fan (presets, %), select, number, button, text, event (Z2M action events), `device_automation` → device triggers (`platform: device, domain: mqtt`), update (Z2M OTA, install via `bridge/request/device/ota_update/update`), siren, valve, scene; no image/camera (Z2M publishes none) • bridge: base topic auto-detect, entities state/coordinator/version/permit_join (end time), services permit_join/rename/remove/reconfigure/interview/ota_check/ota_update/set_options/device_options/bind/unbind/group_*/networkmap/health_check/restart with `transaction` correlation • registry devices (vendor/model/firmware) • Zigbee panel: bridge card, devices table (LQI, battery, last seen, interview, OTA), per-device actions, live pairing dialog, radial network map • Discovered inbox via MQTT matcher (`+/bridge/info`) • missing: native coordinator (ZHA: EZSP/ZNP/deCONZ), power source/LQI not in the registry device model (panel only), single Z2M instance | P2 native |
| Z-Wave | ✅ zwave-js-server WS client (`zwave_js`, `docs/zwave.md`): CC → entities, S2/S0 inclusion + DSK, exclusion, heal, config params panel, services, mDNS discovery | firmware OTA, SmartStart list UI, network graph, associations | P2 |
| Matter / Thread | ✅ python-matter-server WS client (`matter`, `docs/matter.md`): clusters → entities, bridges, commission by code / QR photo, share, Thread info, switch events | OTA, BR management, binding/ACL editor; server needs 64-bit host (not Pi 2) | P2 |
| ESPHome | ✅ native API + Noise; voice satellites (API audio, `docs/voice.md`) | BT proxy, UDP-audio voice, user services, logs | P1 |
| Tuya local | 🟡 in progress | — | P0 |
| Hue / Shelly / MQTT | ✅ | Hue effects/scenes in progress | — |
| Bluetooth LE | ✅ | Passive: BTHome v2 (encrypted), Xiaomi MiBeacon v2–v5 + ATC/pvvx, Govee, SwitchBot, iBeacon, Inkbird, ThermoBeacon; Linux adapter (kernel mgmt, passive monitor) + ESPHome proxies (raw ads); matchers → inbox; no GATT/active connections (docs/bluetooth.md) | P1 |
| Wi-Fi brands | ✅ | Native local: WLED (JSON + WebSocket, segments/effects/palettes/presets/nightlight/firmware), TP-Link Kasa/Tapo (XOR, KLAP v1/v2, securePassthrough; plugs+energy, bulbs, strips, power strips), Yeelight (LAN TCP + passive/explicit SSDP 1982, flows, nightlight), LIFX (UDP 56700, waveforms, multizone as one light), Nanoleaf (REST pairing, SSE state + touch events), Govee LAN (UDP 4001-4003), Xiaomi Miio (plugs, air purifiers, Roborock vacuums, humidifiers). Explicit `<domain>.scan_network` for broadcast protocols. Gaps: per-zone LIFX/WLED RGBW, Yeelight music mode, MiOT-only models, Tasmota (MQTT ok). See wifi-devices.md | — |
| Media | ✅ Cast (CASTV2/TLS, groups), Sonos (UPnP + GENA, groups, favorites, EQ, announce snapshot/restore), DLNA renderer + server, Kodi, Jellyfin, Plex, Spotify (Web API, PKCE); media sources + `/api/media_source/browse` (local, TTS cache, DLNA/Jellyfin/Plex libraries); LG webOS + Samsung Tizen TVs (docs/tv.md) incl. webOS app/channel browser + `notify.<tv>`; docs/media.md | Apple TV control (discovery only: needs Companion pairing + MRP/AirPlay 2), Cast app namespaces (YouTube etc.), SmartThings cloud, Samsung legacy/encrypted protocols, Samsung notify, AirPlay / Music Assistant, DLNA DMS search | P2 (Apple TV) |
| Cameras | ✅ (`integrations/camera/`, docs/cameras.md) | • `camera` domain: rotating access_token + entity_picture, `authSig` signed paths, snapshot cache/framerate limit, turn_on/off, motion detection, snapshot (media allowlist), record + play_stream via go2rtc • proxies: `camera_proxy`, `camera_proxy_stream` (MJPEG pass-through / go2rtc / re-framed stills), `/api/webrtc/<id>` WS relay to go2rtc (WebRTC + MSE), no hub transcoding • integrations: generic (still + RTSP, basic/digest), mjpeg, go2rtc (API + stream import), ONVIF (profiles, PTZ, PullPoint motion/tamper/occupancy, WS-Discovery scan), Frigate (cameras via restream, MQTT motion/occupancy/count/switches, `frigate_event`, event media proxy) • assistant services `onvif.scan`, `frigate.get_events` • UI: player WebRTC→MSE→MJPEG→snapshot, snapshot thumbnails, live-view sheet with PTZ • missing: HLS from hub, Frigate clip Range, Frigate 8971 JWT live view, via-device links, HomeKit cameras | P3 rest |
| Climate cloud | ❌ | Netatmo, Ecobee, Nest, Tado, Daikin | P2 |
| Weather | 🟡 plugin (Open-Meteo) | built-in met.no default, forecasts service | P2 |
| Calendars | 🟡 `local_calendar` (stored, writable) + `ics_calendar` (ICS/webcal feed, cached, read-only) + `caldav` (Nextcloud/iCloud/Fastmail/Radicale: principal → calendar-home-set discovery, REPORT sync, PUT/DELETE with If-Match, RECURRENCE-ID overrides preserved); RRULE/EXDATE/RECURRENCE-ID, TZID, all-day; `calendar.get_events/create_event/update_event/delete_event`; `calendar` trigger (start/end, offset); agenda card | Google (OAuth) | P3 |
| Presence | 🟡 person/zone/device_tracker basic | router trackers (UniFi, Fritz, OpenWrt), ping, BLE, GPS from app | P1 |
| Plugin/integration breadth | 🟡 ~20 + plugins | HA ~3000; HACS community store | ongoing; HA-integration bridge? see below |

## Platform
| Area | Status | Gap | Prio |
|---|---|---|---|
| Discovery framework | ✅ zeroconf + SSDP + passive Tuya → "Discovered" inbox (`crates/alfred/src/discovery/`) | • watchers started once: one mdns-sd daemon (browse per declared type), SSDP NOTIFY listener 239.255.255.250:1900 (REUSEADDR/REUSEPORT) + M-SEARCH every `ssdp_search_interval_secs` (600; 0 = passive) from ephemeral socket, Tuya listen-only UDP 6666/6667 (never probes; 7000 skipped to avoid stealing prober replies) • matchers static: `Integration::discovery()` (esphome `_esphomelib._tcp`, hue `_hue._tcp` + SSDP `hue-bridgeid`, shelly `_shelly._tcp` + `_http._tcp` `shelly*`, tuya) + plugin `plugin.toml [discovery]` (mdns type/name_prefix/txt, ssdp st/server/headers/manufacturer/model; description XML fetched only for manufacturer/model matchers, same-host LOCATION) • store: dedupe `domain:unique_id` across sources, per-source TTL (SSDP max-age, Tuya 10 min, mDNS until goodbye/expiry), cap 512, ignored list persisted (`discovery/ignored`), configured items hidden (entry/plugin option tokens vs uid/host/hostname) • API admin-only `GET /api/discovery`, `POST …/scan`, `POST/DELETE …/{id}/ignore`, `POST …/{id}/flow` (pre-filled form, never auto-adds; Tuya merges into the single entry); event `discovery_updated {count}` • UI: Discovered cards on Integrations (Configure / Ignore / Scan / show ignored), nav badge • `[discovery] enabled/mdns/ssdp/tuya` in alfred.toml • missing: DHCP, USB, BLE, `_hap._tcp` (no HomeKit-controller integration), Matter-server discovery (Zigbee2MQTT: MQTT matchers `Matchers.mqtt`, `+/bridge/info` ✅; zwave_js `_zwave-js-server._tcp` ✅; python-matter-server does not announce itself) | P2 (DHCP/USB/BLE) |
| Config flows | 🟡 single schema form | multi-step, OAuth2 (application credentials), reauth, options flow, reconfigure | P1 |
| Entity domains | 🟡 timer, schedule, todo, alarm_control_panel, valve, update, siren, text, date/time/datetime (`integrations/helpers_ext/`, virtual + demo) | • done: HA service names + attrs; `ENTITY_SERVICE_DESCRIPTIONS` in `core/services.rs`; multi-target object responses merged (`todo.get_items`, `schedule.get_schedule`) • alarm = `manual` platform (code/keypad, arming/pending/triggered, per-state times) • todo = `local_todo` (add/update/remove/move/remove_completed/get_items) • valve/siren/text/date/time/datetime: virtual entities (demo `apply_virtual` validation) + `switch_as_x`; no MQTT/ESPHome platforms yet • calendar (see Calendars) • vacuum: MQTT (Valetudo state schema), Xiaomi, demo; controls card • notify entities: `notify.send_message`, `notify.alfred_ui` + one entity per target • humidifier / water_heater / lawn_mower: MQTT discovery (HA schemas), demo, controls cards • event: MQTT, demo doorbell, last-event card • image: MQTT `image_topic` (raw/b64) + `url_topic`, `/api/image_proxy` (rotating per-image token), picture card • missing: remote (in progress), ESPHome/template platforms for the new domains | P2 |
| Helpers | ✅ core set + statistics/history_stats/trend/filter; 🟡 rest | • done (`integrations/helpers_ext/`, one config entry per helper, schema forms with entity pickers + `x-visible`): timer (start/pause/cancel/finish/change, `timer.*` events, restore incl. overdue finish), schedule (weekday blocks, `data`, `next_event`), group (light/switch/cover/fan/lock/binary_sensor/sensor; `all`; sensor min/max/mean/median/last/range/sum/product/stdev), min_max, utility_meter (cycles quarter-hourly…yearly + offset, tariffs + `select`, net/delta/periodically_resetting, `utility_meter.reset/calibrate`), integration (Riemann trapezoidal/left/right, unit prefix/time, power→energy, `max_sub_interval`), derivative (time_window), threshold (hysteresis, upper/lower/range), generic_thermostat (cold/hot tolerance, min_cycle_duration, keep_alive, ac_mode, presets; works with climate widget + `climate_schedule` overlay), switch_as_x (light/fan/cover/lock/siren/valve, invert), input_datetime (has_date/has_time, `set_datetime`) • statistics (mean/median/min/max/count/sum/stdev/variance/change/change_sample/change_second/percentile; sampling_size + max_age; buffer seeded from the recorder), history_stats (time h / ratio % / count; presets today/yesterday/this_week/last_24_hours/last_7_days or HA start/end/duration templates; live state counted before the recorder flushes), trend (least-squares gradient, attribute, sample window, invert), filter (lowpass, outlier, range, throttle, time_throttle, time_simple_moving_average; one filter in the form, HA `filters` list chains) • missing: generic hygrostat, template helpers via UI, YAML import of helper configs, visual schedule editor (per-day text fields only) | P2 (template, hygrostat) |
| Areas | 🟡 areas | floors, labels, categories, area pictures | P1 |
| Repairs / system health | ❌ | issue registry, repair flows, per-integration diagnostics download, system health panel | P2 |
| Update entities | 🟡 hub self-update | • `update.alfred` (auto-setup `update` integration): installed_version, optional `check_url` polled 6 h, `skip`/`clear_skipped`; `install` refused (no self-update mechanism) • UI update card • missing: plugin/firmware update entities (ESPHome, Shelly, Tuya OTA info), install | P1 |
| Backups | 🟡 manual local | scheduled, retention, encrypted, remote targets (S3/WebDAV/SMB), partial restore | P1 |
| Recorder | ✅ redb + long-term stats | include/exclude UI, statistics repair, external DB optional | P2 |
| Data export | ❌ | InfluxDB, Prometheus `/metrics`, MQTT statestream | P2 |

## Automations & scripting
| Area | Status | Gap | Prio |
|---|---|---|---|
| Triggers/conditions/actions | ✅ core HA set | device triggers/conditions/actions (device-level abstractions), zone, tag, conversation (sentence) triggers, persistent_notification, geo_location | P1 |
| Blueprints | ✅ HA format: `blueprint:` header, input sections, defaults, `!input` anywhere (triggers, conditions, actions, variables, trigger_variables); `use_blueprint` automations + scripts instantiated at load, re-instantiated on blueprint update (users kept listed as `unavailable` if inputs break); server-side required/selector validation (entity domain/device_class filters, number min/max, select options, time, duration, action/trigger/condition, target …); store + API list/get/import (paste, GitHub/gist/community forum/my-link URL, SSRF-guarded https fetch, size/time/alias caps)/re-import from `source_url`/delete (refused while in use)/validate; HA import takes blueprint files + `config_dir` (`blueprints/**`); built-ins: HA-path motion_light + notify_leaving_zone, low battery notify, announce script; device actions `notify`/`turn_on/off/toggle`; UI: Blueprints page, import dialog, selector-driven form, blueprint inputs in automation editor, "Take control" | `homeassistant.min_version` shown, not enforced; selectors w/o special UI (state, attribute, color, location, media …) edited as JSON; script blueprint instances: Scripts editor edits inputs as JSON (+ detach), form only on create; no blueprint exchange browser | ✅ done |
| Learned context / suggestions | ✅ Alfred advantage — HA has none natively (only third-party/ML add-ons): on-hub learning engine (`learning/`, docs/learning.md) → learned occupancy per area, house state, routines (next wake/leave/return/bedtime), unusual activity + device anomalies, adaptive dark/humid thresholds as entities with confidence + explanation; `condition: learned`; suggestions mined from manual actions (support/lift, automation-caused excluded) + device templates (blueprints) + energy; accept/dismiss/snooze via assistant/MCP, override watching; `automation.explain` | tariff shifting not implemented; no UI by design (AI-only explanations) | — |
| Script fields / selectors | 🟡 | `fields:` with UI selectors, run dialog | P1 |
| Service responses | 🟡 | `response_variable` everywhere, `continue_on_error`, `stop` with response | P1 |
| Trace UI | 🟡 list | graph view w/ step timeline, changed variables | P2 |
| Scene editor | 🟡 form | live capture of current states | P2 |

## Voice & AI
| Area | Status | Gap | Prio |
|---|---|---|---|
| MCP server | ✅ Alfred advantage (docs/mcp.md) — HA's `mcp_server` exposes Assist intents/exposed entities (control + state) only | Alfred: full configuration surface (integrations + pairing, helpers, automations/scripts/scenes/blueprints, registry, dashboards, backups, users/tokens) through the same registry as the built-in assistant; scoped tokens with entity/area allowlists; per-action confirmation (elicitation / echo / in-app card); audit log; undo; resources + subscriptions; prompts; OAuth 2.1 through the relay; stdio bridge • missing: MCP client (use external MCP tools from the assistant), sampling | P3 client |
| Text assistant | ✅ LLM + offline intents | multi-language sentence matching (hassil-style), custom sentences, exposed-entities control | P1 |
| Voice pipeline | ✅ Wyoming client + `wyoming` integration (config flow describe, mDNS `_wyoming._tcp`) • STT/TTS provider traits, ordered STT fallback chain (no-match / low confidence) • 2 first-class options: local closed-vocabulary `wyoming-vosk` (hub-generated sentence file, debounced regen, no LLM) / remote whisper+piper; "Set up voice" wizard (hw detect + recommend rules) • pipelines (lang, STT chain, agent, TTS+voice, wake word), HA `assist_pipeline` WS events + binary audio, energy VAD fallback • browser mic (AudioWorklet, HTTPS) • `alfred voice bench`/`corpus` + API/UI (p50/p95, WER, intent, false-cmd, CPU); see `docs/voice.md` | grammar English only; no browser wake word; no hassil-style multi-language custom sentences; no conversation-agent selection per exposed entity | P2 |
| Satellites | 🟡 ESPHome voice assistants over API audio (`assist_satellite.*`, states, `assist_satellite.announce`, TTS streamed back) | UDP-audio (legacy) ESPHome; `wyoming-satellite` devices; satellite config entities (wake word select, pipeline select) | P2 |
| TTS service | ✅ `tts.speak` → `media_player.play_media`; WAV cache (LRU size cap); signed expiring `/api/tts_proxy/<token>.wav` (Range) | cloud TTS engines; `media_source` browsing of TTS | P3 |

## Frontend
| Area | Status | Gap | Prio |
|---|---|---|---|
| Dashboards | 🟡 editor + 7 card types | widget variants (in progress), stacks/grid/sections view, conditional cards, badges, map, logbook, history, media control, picture-elements, glance, thermostat/humidifier/alarm panels, iframe, YAML mode | P0 widgets; P1 rest |
| Floorplan (picture-elements / ha-floorplan) | ✅ native, AI-built, live 2.5D/3D | HA: hand-drawn SVG + YAML per element. Alfred: house model (docs/house.md) built from a plan photo (vision), chat or RoomPlan/SVG import; live 3D cutaway + 2D plan with felt-temp room colours, emitter glow, open windows/doors, device states, energy lines. Gap: per-room photo backgrounds | — |
| Custom cards | ❌ | frontend plugin API (web components) + store; HACS frontend equivalent | P1 |
| Themes | 🟡 light/dark | custom themes, per-user theme, accent color | P2 |
| Map | ❌ | persons/zones/device trackers map, zone editor on map | P1 |
| Developer tools | 🟡 template API only | states editor, actions caller w/ response, template live preview, events listener, statistics fixer | P1 |
| Calendar / todo / media browser panels | ❌ | depend on domains above | P2 |
| Device page | ✅ device sheet | `GET /api/devices/{id}/related` + AI `get_device`: info, entities, readings with 24 h charts, automations/scripts/scenes using it, 24 h activity; entity dialog links to its device • missing: diagnostics download, device actions (rename/area in sheet) | P2 rest |
| Search / quick bar | ❌ | global search, `e`/`c` quick bars | P2 |
| i18n | ❌ English only | translation catalogs (@rivetjs/i18n), integration strings | P1 |
| Notifications inbox | ❌ | persistent notifications panel | P1 |

## Mobile & remote
| Area | Status | Gap | Prio |
|---|---|---|---|
| App | 🟡 PWA | push notifications (Web Push/VAPID), actionable notifications, GPS location (native only), widgets, NFC tags, device sensors | deferred (2026-12-06, user) |
| HA Companion app compatibility | ❌ | HA-compatible auth (`/auth/authorize` OAuth) + WebSocket API subset + `mobile_app` webhooks → official iOS/Android apps work unchanged (location, push, widgets, Watch, CarPlay) | deferred (2026-12-06, user) |
| Voice assistants exposure | ⚠️ HomeKit Bridge ✅ (`integrations/homekit/`, docs/homekit.md) | • HomeKit: pure-Rust HAP server (SRP-6a 3072 pair-setup, Ed25519/X25519 pair-verify, ChaCha20-Poly1305 sessions, TLV8, `/accessories` `/characteristics` events `/pairings`), `_hap._tcp` mDNS (`c#`/`sf` updates), bridge (≤150, include/exclude domain/entity/area, stable AIDs) + accessory mode (TVs), light/switch/outlet/fan/cover/garage/lock/thermostat/sensors/binary sensors/alarm/valve/TV (inputs, RemoteKey → remote.send_command, speaker)/stateless button-script-scene, QR + code UI, reset pairing, secrets admin-only; e2e vs aiohomekit • missing: HomeKit cameras, per-entity type/name overrides, Alexa Smart Home skill, Google Home (cloud-to-cloud via relay), Matter bridge | P2 Alexa/Google; P3 HomeKit cameras |

## Users & security
| Area | Status | Gap | Prio |
|---|---|---|---|
| Auth | ✅ users, tokens, throttling | MFA/TOTP, trusted networks, local-only users, IP ban list | P1 |
| Permissions | 🟡 admin/user | per-area/entity read-only users (HA has none — opportunity) | P2 |

## Ecosystem strategy note
- HA's moat = integration count. Options: (a) keep native core set + MQTT/ESPHome/Z2M/zwave-js/Matter servers (covers most hardware via standard bridges); (b) optional "HA integration bridge" plugin running HA Core integrations in a sidecar Python process — heavy, not Pi 2 friendly; (c) Companion-app + WS API compatibility so HA tooling (apps, Node-RED nodes, AppDaemon) works.
- Recommendation: (a) + (c).

## Suggested next batch (P0)
1. ~~HA-compatible auth + WS API + `mobile_app`~~ — mobile deferred
2. Discovery framework + "Discovered" inbox
3. ~~Missing core domains/helpers: timer, schedule, groups, utility_meter, integration, generic thermostat, alarm_control_panel, valve, update, todo~~ — done (`integrations/helpers_ext/`)
4. ~~Blueprints~~ — done
5. ~~Web Push notifications (PWA)~~ — mobile deferred
6. Tuya + widgets (in progress)
