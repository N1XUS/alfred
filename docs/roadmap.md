# Alfred roadmap — closing HA gaps

## Global goals (user adopted 2026-12-07)
North star: **a home that runs itself, privately.** Plug in a Pi, describe the house; within an hour it heats, lights and secures itself better than by hand; nothing leaves the house unless allowed.
1. **10-minute setup** — flashable Alfred Pi image (installer = fallback); AI interview builds house model, rooms, starter automations; discovered devices proposed in the right room. Metric: first boot → first running automation < 10 min.
2. **Autonomy that pays** — one planner for all energy loads (heating, DHW, buffer; later solar/battery/EV) on learned thermal model + weather + tariff; proposes, explains, learns (accepted suggestion → rule). Metric: honest €/month vs plain thermostat; % days with zero manual touches.
3. **Trust by design** — every AI action reviewable + undoable; approvals for risky actions (locks, alarm, heating limits); local LLM when a home server exists, cloud only by opt-in with redaction; signed releases/updates; exportable audit log.
4. **Appliance reliability** — 1-year uptime on Pi 2: SD-wear protection, watchdog, nightly backups (USB/NAS/own storage), one-tap restore, safe mode; one-tap in-app updates with rollback; fully functional offline.
5. **Remote without vendor cloud** — E2E-encrypted relay (`deploy/relay`), QR phone pairing; Apple Home/Siri via HomeKit bridge = native app for now.
6. **Works with what you have** — Matter/Zigbee/Z-Wave rock-solid; one-click HA migration; plugin SDK for community integrations.
7. **Product & distribution** — landing (`site/`), installer (`scripts/get.sh` + `scripts/release.sh`), docs, changelog; "Alfred Kit" reference hardware list; public mock-data demo.

Horizons:
- Now (weeks): installer + release hosting; deploy 2026-12-07 UI work; real heating with ordered hardware (SLZB-06, SNZB-02P, Shelly boiler relay, plugs on DHW heaters); ✅ nightly backups (turn on + point at NAS after deploy).
- Next (quarter): Pi image; ✅ onboarding interview (2026-12-08, `docs/onboarding.md`: scripted, offline, house auto-layout, devices into rooms, starter automations; ✅ discovered devices added inline + room picker 2026-12-08; ✅ free-form answers 2026-12-08 (AI provider or local reader)); ✅ daily brief "What Alfred did" 2026-12-08 (`docs/brief.md`: runs + why + undo, override → pause/keep/tell Alfred; ✅ + what chat/MCP did on request, per message, undoable; ✅ evening summary 20:00 via notify; ✅ per-decision heating € 2026-12-08; ✅ shared smart-moves log + smart EV charging 2026-12-08, `docs/moves.md`; ✅ Rain Bird + rain skip 2026-12-08; ✅ smart mowing 2026-12-09 (generic `lawn_mower`, dry hours, rain guard; brand integrations open)); ✅ one-tap signed updates 2026-12-09 (Ed25519 `release.json`, daily check, no downgrades, helper rollback); ✅ watchdog + safe mode + fewer disk syncs 2026-12-09 (systemd watchdog enabled by the hub, safe mode after 3 failed starts of a build, crash note, unsynced history batches ≤60 s); ✅ savings report + tips 2026-12-08 (`docs/savings.md`; ✅ waste log + rule offers 2026-12-09).
- Later (year): encrypted relay; solar/battery/EV planner; local AI; plugin SDK; Kit; public demo.

Open: personal-grade vs product for other households (decides depth of image/docs/signing/relay/Kit). Until decided, build product-grade where cheap.

## HA parity push (user, 2026-12-07) — ranked by user pain
Order of work: P1 history/stats + device page → P2 domains → P3 OAuth flows + cloud → P4 router presence → P5 Pi image. Each item = backend + AI/MCP tools + ≤1 glance card (product direction below).

Tier 1 — switching blockers
- ✅ P1 Long-term statistics: hourly rollups (mean/min/max for measurements, sum/change for meters), kept forever (`core/statistics.rs`); ✅ 5-min short-term tier (`statistics_short_term`, `period=5minute`, retention `recorder.short_term_keep_days`, docs/statistics.md)
- ✅ P1 History + statistics API (`/api/history`, `/api/statistics`), AI tools `get_history` / `get_statistics`
- ✅ P1 Device page: `GET /api/devices/{id}/related` + AI `get_device` (entities, automations/scripts/scenes using it, 24 h activity); device sheet in the entity dialog (readings w/ 24 h charts, entities, used by, activity); ✅ diagnostics download (docs/diagnostics.md)
- ✅ P1 Helpers: statistics, trend, filter, history_stats (`integrations/helpers_ext/`, HA option names; AI creates them via the helper tools)
- ✅ P2 Domains: ✅ calendar (`local_calendar` + `ics_calendar` feeds, RRULE, get/create/update/delete_event, `calendar` trigger w/ offset, agenda card); ✅ vacuum (MQTT/Valetudo state schema, demo, controls card); ✅ notify entities (`notify.send_message`, `notify.alfred_ui` + one per target); ✅ humidifier, water_heater, lawn_mower (MQTT discovery + demo + controls cards); ✅ event (demo doorbell, last-event card); ✅ image (MQTT image/url topics, `/api/image_proxy` w/ rotating token, picture card); ✅ CalDAV (`caldav`: principal/home discovery, two-way PUT/DELETE w/ etags, overrides kept)
- ◐ P3 Config flows: ✅ OAuth2 framework (`integrations::oauth2`: application credentials, PKCE authorize, callback + paste-URL completion, token refresh, `reauth_required` + notification, UI Sign in / Reconnect), ✅ reconfigure keeps secrets (write-only: never returned, omitted = kept); ✅ multi-step flows (step context, Back with values kept, `step`/`total_steps`/`title`, menus with translated labels, `last_step`; Shelly address → password, Jellyfin server → user picker; SDKs + fake hub `flow-back`)
- ◐ P3 Cloud integrations: ✅ Netatmo (OAuth2: Energy rooms → climate with schedule/away/frost-guard/boost, Weather station sensors); ✅ Tado (OAuth2 device-code flow, generic in `oauth2`; rotating refresh tokens; heating zones → climate with schedule/manual overlay/away/boost, open-window sensors; 20 min poll for the 100/day free quota); ☐ Roborock/Dreame (vacuum), Ecobee, Daikin
- ◐ P3 Energy producers: ✅ Fronius (local Solar API, no cloud), ✅ SolarEdge (monitoring API key, within the 300/day limit), ✅ Enphase Envoy (local gateway API, owner token for fw 7+, CT import/export, IQ Battery) — shared `integrations::solar` sensors: solar / grid / load / battery power, battery %, production / import / export kWh totals for the Energy page; EV chargers: ✅ go-e (local API v2: status, power, session/lifetime kWh, start/stop switch, charging current, phase mode), ✅ Easee (cloud API: status, power, energy, pause/resume, dynamic current), ☐ Wallbox; energy-price feeds: ✅ Nord Pool (`nordpool`: day-ahead 15/60 min, VAT + surcharge), ✅ Tibber (personal token, billed total, 15/60 min), ✅ Octopus Agile UK (public API, region letter, 30 min), ✅ ENTSO-E (`entsoe`: free security token, 34 bidding zones, 15/60 min); shared core `integrations::prices`: `raw_today`/`raw_tomorrow` for the heating planner, `energy.get_prices` / `energy.cheapest_window` (+ per-domain aliases), price-bars card
- ☑ P3 Irrigation (2026-12-08): Rain Bird (local LNK/LNK2 API, controller password, no cloud): zone valves with run-for-N-min, rain sensor, rain delay; smart watering that skips when met.no forecasts rain
- ✅ P3 Weather: built-in met.no default (`met`, auto-set up, coords rounded to ~1 km, Expires/If-Modified-Since), `weather.get_forecasts` daily/hourly
- ☑ P4 Router presence (2026-12-09): UniFi (account or API key), FRITZ!Box (TR-064, SSDP discovery), OpenWrt (ubus) on a shared core with Xiaomi; docs/presence.md. Open: BLE presence
- ☐ Integration breadth strategy: HA-integration bridge (run HA Python integrations as plugin) vs SDK push; plugin store with community index
- ✗ Native radios (ZHA-style coordinator, Thread border router): dropped 2026-12-11 — Zigbee stays via external Zigbee2MQTT; Matter controller deferred (#16 closed)

Tier 2 — daily polish
- ◐ Automations: ✅ zone, tag, calendar, conversation triggers (sentence templates with optional / alternatives / slots; a matched sentence runs the automation instead of the AI, reply via `set_conversation_response`, never sent to the cloud); ✅ device triggers/conditions/actions (2026-12-09: pick a device → plain-language steps; `automation/device.rs`, `device_automations` tool)
- ✅ Script `fields:` + run dialog; `response_variable`, `continue_on_error`, `stop` (+ `response_variable` return)
- ◐ ✅ Trace timeline (step offsets, waits, inputs, changed variables; script recent runs); ☐ scene live capture
- ◐ Dashboards (2026-12-10): ✅ visibility conditions, badges, heading / activity / KPI / map cards, custom cards API (2026-12-11, docs/custom-cards.md)
- ✅ Panels (2026-12-10): calendar (month/week/day/list), developer tools (states, actions, template, events), global search, notifications inbox, map + zone editor (2026-12-11, docs/map.md)
- ✅ i18n (2026-12-11): 14 UI languages, RTL he/ar, per-user + hub language, hub messages as keys (docs/i18n.md); ☐ native review, remaining API error texts
- ✅ Backups: scheduled (daily/weekly, catch-up after outage), encrypted, retention, folder (NAS/USB mount) + WebDAV copy, upload + one-tap restore; ☐ S3, partial restore

Tier 3 — appliance
- ☐ P5 Flashable Alfred Pi image with Mosquitto + Zigbee2MQTT bundled; OTA OS updates
- ✅ Repairs / issue registry ✅ + system health ✅ (Settings → System, home glance); ✅ diagnostics download (hub / entry / device, docs/diagnostics.md)
- ✅ Firmware update entities: Shelly Gen1/Gen2+ (install + progress), ESPHome native `update` entities (install, % progress, release notes), Zigbee2MQTT (OTA install + %), persisted skip, grouped repair, Settings › System › Device firmware, `list_updates` tool; Tuya: not supported (no local OTA) — docs/firmware-updates.md
- ✅ Selective factory reset (2026-12-10): per-category checklist, presets, backup first, owner + step-up, home network only (docs/reset.md)
- ☑ Security: TOTP two-factor (QR enrol, recovery codes, admin reset), failed-login backoff visible + clearable (Settings → Security, Repairs warning)
- ☑ Security: trusted home networks skip the 2FA code (never via relay)
- ◐ Security: per-area/entity permissions (phases 1–3 done: roles, scopes enforced everywhere, role picker, scope editor + view as, guest links with PIN / kiosk, member invites by link / QR 2026-12-14, satellite rooms, access log, step-up from away, temporary access — docs/design/user-roles.md)
- ☐ Data export: Prometheus `/metrics`, InfluxDB, MQTT statestream

Tier 4 — ecosystem
- ☐ Per-integration docs site, blueprint exchange, community channel
- ☐ Reference hardware ("Alfred Kit")

Skipped by user: Alexa/Google; mobile apps (deferred).

## Product direction (user, 2026-12-06) — AI-first
- Config + control = AI agent (built-in assistant) + MCP server for external agents (Claude etc.); no complex config UI
- UI = simplest possible, fancy glanceable elements: status at a glance, occasional checks, chat, approvals
- Existing complex pages (panels, editors) → frozen under "Advanced"; no new complex UI
- Every feature ships as: backend + AI/MCP tools (with sensitive-action gating) + at most one glance card
- Supersedes Stage 2.5 Newbie/Expert plan
- DESIGN COMMITTED (user, 2026-12-06): home screen = 3D cutaway house (LIGHT style — user picked 2026-12-06 over night/neon: white/light-grey isometric walls, soft shadows, rooms tinted light-blue→amber by temp, glass label pills with name + temp + flame/humidity, floor segmented chips, 3D/Plan toggle, 16°–26° legend; DARK theme = night/neon variant: dark translucent walls, neon edges, bloom, glowing pipes — prototype sketches/house.html), floor by floor, rooms/windows/doors, every device in its real place with distinct icon + live state; heating/cooling as warm/cool gradients
- App feel (user, 2026-12-06): like Claude/Codex desktop app — minimal chrome, chat-first, 3D house home, metrics/toggles only where needed; 3D must be cheap (render on demand, no point lights/shadows, bloom half-res dark only)
- No control-heavy UI: no tables, selects, inputs, sidebars in primary UX; tap → floating glass card with ≤1 primary action; everything else via chat bar ("Ask Alfred…")
- Old pages reachable only under avatar menu → Advanced

Created 2026-12-06. Source: `docs/ha-gap-analysis.md`. Status: ⏳ in progress · ☐ todo · ✅ done.

## Done (2026-12-06)
- ✅ Discovery framework + "Discovered" inbox (mDNS, SSDP, passive Tuya)
- ✅ Blueprints (HA format, import, selector forms)
- ✅ Core domains/helpers: timer, schedule, group, min_max, utility_meter, integration, derivative, threshold, generic_thermostat, switch_as_x, input_datetime, alarm (manual), local todo, update, valve/siren/text/date/time
- ✅ LG webOS + Samsung Tizen TVs — real-TV pairing + discovery test postponed by user (2026-12-06); also check macOS Local Network permission for SSDP
- ⏳ Voice: one-button voice commands on the hub (Vosk helper, uk + en; not yet tried on the Pi 2), swappable STT/TTS adapters (Wyoming remote), pipelines, browser mic, tts.speak, ESPHome satellites, hardware wizard, bench tool

## Stage 1 — ecosystem exposure + standard radios
- ✅ HomeKit Bridge (HAP server: pairing QR/setup code, accessories for light/switch/sensor/climate/cover/lock/fan/alarm/TV/remote, per-entity include/exclude)
- ✅ Z-Wave via zwave-js-server WS client (nodes → entities, inclusion/exclusion UI w/ S2 DSK, config params, firmware info; `docs/zwave.md`)
- ✅ Matter via python-matter-server WS client (commission by code / QR, share, clusters → entities, Thread info; `docs/matter.md`)
- ✅ Zigbee2MQTT polish (bridge health, permit join, device page actions, OTA info, docs) — `integrations/zigbee2mqtt/`, Zigbee panel `#/zigbee`, docs/zigbee.md

## Stage 2 — popular devices + media + cameras
- ☑ Wi-Fi lights/plugs: WLED, TP-Link Kasa/Tapo, Yeelight, LIFX, Nanoleaf, Govee LAN, WiZ (UDP + push, docs/wiz.md), Xiaomi Miio (local protocols, mDNS / passive SSDP discovery, explicit `scan_network`; docs/wifi-devices.md)
- ☑ Light gradients: Hue read-back (`gradient`, `gradient_mode`) via v2 + eventstream, `hue.set_gradient` colours/mode, scene capture/replay, gradient editor in the light dialog; WiZ: no local gradient API → multi-colour scene shortcuts (docs/api.md § Hue, docs/wiz.md)
- ☑ TP-Link Tapo hubs (H100/H200/H500): T100/T110/T300/T310/T315 sensors, S200 button events, KE100 TRV climate, siren, hub firmware updates (docs/wifi-devices.md)
- ☑ Media: Chromecast (cast v2), Sonos (UPnP/SOAP + GENA), DLNA renderer/server, Kodi, Jellyfin/Plex, Spotify (Web API; search_media, play_on a named speaker/room, queue, like/save; mood guidance for the assistant); media sources + browse API (docs/media.md). Apple TV: discovery only (control needs Companion pairing + MRP)
- ✅ Cameras: ONVIF, RTSP, snapshots, go2rtc/WebRTC live view, Frigate events (docs/cameras.md)
- ✅ Bluetooth LE: BTHome, Xiaomi (+ATC/pvvx), Govee, SwitchBot, iBeacon, Inkbird, ThermoBeacon passive sensors; Linux adapter (kernel mgmt API) + ESPHome BT proxies; diagnostic panel under Advanced (docs/bluetooth.md). GATT control (SwitchBot Bot/Curtain) not done
- ✅ Cloudflare Tunnel remote access (2026-12-13, docs/cloudflare-tunnel.md): hub supervises a user-installed `cloudflared` (token via env, write-only, scrubbed logs, `/ready` status, backoff), `binary_sensor.remote_tunnel` + repair after 5 min down, `CF-Connecting-IP` trusted from loopback only, tunnel = remote; Settings › Remote panel + outside self-test; free-tier Cloudflare settings documented
- ◐ TV extras: ☑ webOS `notify.<tv>`, app/channel browser, media URLs via browser, TTS via the TV's DLNA renderer; ☐ Samsung SmartThings, Samsung notify

## Stage 2.5 — AI-first pivot (supersedes Newbie/Expert)
- ✅ MCP server (docs/mcp.md, `mcp/`): Streamable HTTP `/api/mcp` (2026-07-28 stateless + 2025-11-25/06-18/03-26 sessions), stdio bridge `alfred mcp`, scoped tokens (read/control/admin + entity/area allowlist), OAuth 2.1 (PKCE, DCR, client metadata docs) via relay, resources + subscriptions, prompts, progress/cancel/logging; sensitive actions → elicitation / echo token / in-app approval card; audit log + rate limit; undo
- ✅ Built-in agent on the shared registry (`ai/tools/`, ~66 tools + typed per-service tools): integrations/discovery/pairing, helpers, automations/scripts/scenes/blueprints, areas/floors/labels, entity registry, dashboards, users/tokens, backups, logs/health/restart, explain/why/suggest; heating via `heating.*` services; `ui_hint` chips (docs/mcp.md)
- ✅ Rich answer cards in chat for read answers (`ai/tools/hints.rs`, `ui/src/components/chat/`): chart, live entity chips, camera, agenda, weather, firmware + Install, location map, price bars + cheapest window, media, diagnostics download; params only, grant-filtered, lazy chunks (docs/mcp.md "UI hints")
- ✅ Minimal glance UI: home = 3D house + calm status line + glass cards (heating, lights, openings, alerts, hub health, ideas from Alfred with one-tap Automate / Not now / No) + chat composer; agent approvals as an app-wide card; old pages under Advanced
  - ✅ Premium pass (2026-12-07): one summary line → "At home now" card; room card (felt temp, plain-language status, target ±, boost, lights, devices grouped); mobile bottom sheet; 3D LOD (active/alert devices only until zoom/focus), unified label pills; first-run welcome (describe / upload plan / add devices); sidebar rooms + hub name; light default, cool-neon dark
  - ✅ Nav regroup (2026-12-14): Advanced removed → Home (+ views menu: Dashboard, Heating, Media, Calendar, Map), Rooms, Automations, Energy, Devices, Activity, Settings; Settings › Assistant = AI + MCP; old URLs redirect; one admin "Add device" dialog (discovered / Zigbee·Z-Wave·Matter pairing / by brand) (docs/navigation.md)
- (superseded) Newbie/Expert modes
- ⏸ (later) Global UI mode: Newbie (flashy, minimal, smart in background) vs Expert (everything configurable); per user, newbie default for non-admins, admins switchable
- ⏸ (later) Newbie: rooms home screen, felt-temp/comfort cards, one-tap modes, plain-language setup wizards, smart features as toggles, assistant front and center
- ◐ Smart automations: built-in heating behaviours listed on Automations page (plain text, on/off, "change with Alfred") ✅; ✅ "take control" → away / window contacts / valve exercise become plain automations (preview lists what is lost; `heating.pause_zone` / `resume_zone` primitives); on/off now honoured for planner, window, door
- ⏳ Learning engine (`learning/`, docs/learning.md): learned occupancy / house state / routines / anomalies / adaptive thresholds as entities with confidence + explanation; suggestions mined from manual actions + device templates + energy, accept/dismiss via AI; `learning.*` + `automation.explain` services; no UI
- ✅ Heating (Danfoss-level UX, any brand) — `integrations/heating`, docs/heating.md: topology sources→circuits→zones→emitters, per-room thermal model (felt/operative temp, sensor roles + learned bias, emitter dynamics), learning w/ confidence, cost-aware 24 h planner vs thermostat baseline, TOU/price-sensor tariffs, TRV external-sensor feed (Danfoss/Sonoff/Aqara/Tuya/Bosch), windows/doors/presence/boost/frost, boiler stages/relay/OpenTherm/EMS-ESP, energy+cost per room, AI tools (`heating.*`), simulate; glance UI = room cards/header for the 3D home
- ⏳ House model + floor plan (`house/`, docs/house.md): floors/rooms (polygons, m)/walls (exterior from adjacency, N/E/S/W via north angle)/doors/windows/stairs/emitters/device placements w/ height → sensor role; derived m², m³, ext wall + windows per orientation, adjacency, heating priors (loss 1/h, coupling, mat W/m², solar aperture); AI way in: floor plan photo/PDF → vision LLM → validated draft (scale from dimensions or one measured wall) → confirm, chat edits (`house.*` services), RoomPlan JSON / SVG / ha-floorplan SVG / Magicplan XML import; demo = the sample house; renderer: 3D cutaway (three.js, light/dark presets) + SVG plan fallback on the Heating page / Home

## Stage 3 — presence, calendars, missing domains/helpers
- ◐ Presence (docs/presence.md): `device_tracker` → `person` → heating auto-away / learning
  - ✅ Xiaomi MiWiFi router (`xiaomi_miwifi`, AX3000/AX3000T…): luci API, SHA-1/SHA-256 auto login, picked devices only, `consider_home`, AI list/track/untrack + `presence_status` / `assign_tracker`
  - ✅ `ping` (ICMP, TCP-connect fallback)
  - ☐ Real-router check (AX3000) — needs the user
  - ☑ Other routers: UniFi, FRITZ!Box, OpenWrt (2026-12-09); ☐ Keenetic; ☐ BLE presence
- ◐ Alfred phone app (2026-12-13, docs/mobile-api.md): ✅ hub side — QR pairing + short typable code (`XXXX-XXXX`, check code, lookup rate limits), phone tokens, E2E-encrypted webhook (location → tracker → person, sensors, home Wi-Fi hint, zones ≤ 20), APNs direct (ES256, encrypted payloads, actions → `mobile_notification_action`), location visibility + retention, Settings › Phones, `list_phones`; ◐ iOS app v1 (`apps/ios`, free Apple ID: pairing, location / zones / battery, hub UI in-app, 14 languages; push off until a paid account); ☐ FCM / Android
- ✅ Wi-Fi sensing (user idea 2026-12-06, "wifi as lidar") — `integrations/wifi_sensing`, docs/wifi-sensing.md:
  - ✅ Room presence/motion from Wi-Fi CSI on ESP32 nodes: ESPHome `espectre` component (built into ESPHome 2026.10+) templates, auto-adopted nodes; MQTT/JSON form `alfred/csi/<node>`; per-node baseline + guided calibration, adaptive threshold + hysteresis + hold; fused with PIR/mmWave/doors/media/manual/power/away → `binary_sensor.<area>_occupancy` + `sensor.<area>_motion_score` with confidence + "why"; feeds heating (vacant room → eco) and learning
  - ✅ Device auto-placement: RSSI fingerprint / plan position / nearest receiver from ESP32 BLE proxies, CSI nodes, MQTT-reported APs → room guess + confidence; AI proposes, user confirms (`accept_placement` = confirmation flow)
  - ◐ Wi-Fi RTT/FTM (802.11mc): data-model hook (`distance_m`) + design notes only
  - ✅ Demo: 5 simulated nodes + 2 residents, occupancy glyph on 3D/plan labels; Advanced → Wi-Fi sensing (nodes + Calibrate)
  - ☐ Real-hardware check (ESP32-C6 + ESPectre) — needs the user
  - Limits: commodity routers don't expose CSI; no wall/geometry mapping (research-grade hardware only) — floor plan stays from sketches/AI
- ☐ Truthful house model from device side-channels (user ask 2026-12-06), ranked by value:
  - Robot vacuum LiDAR maps (Roborock/Dreame/Ecovacs/Valetudo) → real walls, rooms, doors, furniture footprint per floor
  - iPhone/iPad LiDAR RoomPlan scan (USDZ) → walls, windows, doors, heights; import per room
  - mmWave sensors (Aqara FP2, LD2450) → person x/y tracks, zone shapes, room extents
  - Motion/contact sequences → room adjacency graph (doors, which rooms connect)
  - Thermal correlation → which radiator heats which room, room adjacency via heat flow, per-room heat-loss, window-open detection
  - Illuminance + sun position → window orientation/facade
  - Zigbee/Thread LQI neighbour tables + BLE proxies hearing devices → device proximity graph, wall attenuation
  - Camera snapshots → monocular depth/layout estimate (local, opt-in)
  - Power signatures (NILM) on plugs/meter → identify appliances, place in room
  - OSM/satellite footprint + roof orientation → outline, compass
  - Fusion: AI merges sources into house.json, asks user only on conflicts

- ✅ Calendars: local calendar, ICS/webcal feeds, CalDAV (two-way), Google Calendar (OAuth2, two-way: series + moved/cancelled occurrences), calendar entity + agenda card
- ✅ Domains: notify entities, vacuum, humidifier, water_heater, lawn_mower, image, event
- ◐ Helpers: ✅ statistics, trend, filter, history_stats; ☐ generic hygrostat, template helpers in UI, visual schedule editor, YAML import of helper configs

## Stage 4 — automations & scripting
- ✅ Save-time check against the home (2026-12-09): services, entities / devices / areas, service-vs-entity domain, supported features and option lists; editor, REST and assistant saves (`automation/check.rs`); imports exempt
- ✅ Device triggers/conditions/actions (2026-12-09): catalog per entity domain (toggles, binary_sensor classes, numeric sensors, cover, lock, climate, media, vacuum, mower, alarm, tracker, button, event entities) + MQTT remote triggers; expanded to state / numeric_state / service steps; editor Device step; AI `device_automations`
- ◐ Triggers: ✅ calendar (start/end + offset), zone, tag (NFC), conversation sentence; ☐ persistent_notification, geo_location; vosk grammar does not include conversation-trigger sentences yet
- ✅ Script `fields:` with selector UI + run dialog
- ✅ `response_variable`, `continue_on_error`, `stop` with response
- ✅ Trace timeline with changed variables
- ✅ Outage recovery: heartbeat + per-automation `recovery` (catch up missed time/sun triggers within N min, retry failed actions N times, N s/min apart; editor → Recovery), outage / clock-not-set notifications; conflict rules: new trigger cancels a pending retry, retries / late runs yield to newer commands on their target; climate schedules retry failed sends + re-apply on reconnect
- ✅ Resume interrupted runs after a restart: top-level `delay` checkpoints, `recovery.resume_within_min`; ☐ nested delays / waits
- ☐ Scene editor live capture

## Stage 5 — frontend
- ◐ Dashboards: ✅ visibility conditions, badges, heading / activity / KPI / map cards; ✅ HA-style history-graph / logbook / glance / picture-elements / media-control / iframe cards (docs/dashboard-cards.md); ✅ sections / panel views, vertical / horizontal stack + grid cards, raw YAML config editor (docs/dashboards.md)
- ◐ Custom cards API (web components): ✅ hub-served resources (upload / plugin), `custom:` card host + HA-compatible `hass`, picker, safe mode (docs/custom-cards.md); ☐ store
- ◐ Panels: ✅ calendar, map + zone editor (private by default, optional street tiles; find place: paste coordinates / map links offline, opt-in Nominatim address search, AI `find_place` / `save_zone`, docs/map.md); ☐ todo (media browser: bottom sheet from the media widget)
- ◐ Developer tools: ✅ states editor, action caller w/ response, live template preview, events listener; ✅ template code editor (2026-12-13: CodeMirror 6 lazy chunk, completion + hints from `GET /api/template/help`, inline errors, Alfred-specific "Explain with Alfred", docs/templates.md; YAML mode in dashboard raw config); ☐ statistics fixer
- ✅ Device page: ✅ entities, automations/scripts/scenes using it, 24 h activity + charts (device sheet); ✅ diagnostics download
- ◐ ✅ Global search, notifications inbox; ☐ quick bars
- ✅ i18n (catalogs, 14 languages, integration + hub strings); ✅ custom themes / accent / per-user theme (docs/themes.md)

## Stage 6 — platform
- ◐ Config flows: ✅ OAuth2 application credentials + reauth, ✅ reconfigure with write-only secrets; ✅ multi-step
- ◐ Areas: ✅ floors, labels (UI + AI tools); ☐ categories, area pictures
- ◐ Updates: ✅ hub self-update (upload build, helper installs + rolls back); ✅ firmware update entities (ESPHome/Shelly/Z2M, docs/firmware-updates.md); ☐ update entities for plugins; Tuya OTA not supported
- ◐ Backups: ✅ scheduled, retention, encrypted, folder/WebDAV targets, upload + restore from UI; ☐ S3, partial restore
- ✅ Repairs (failed/needs-login integrations, offline devices, batteries, backups, disk, clock, failing automations; ignore-until-changed, one-tap retry) + Settings panel + home glance row; ✅ failed integrations auto-retry with back-off; ✅ diagnostics download
- ✅ Terminal (2026-12-19, docs/terminal.md): owner-only shell in the browser, off by default, home network only, password on every opening
- ☐ Data export: Prometheus `/metrics`, InfluxDB, MQTT statestream; recorder include/exclude UI
- ✅ Event pipeline speed-up (2026-12-14, docs/event-pipeline.md): typed `state_changed` (shared `Arc<State>`, lazy JSON, wire format pinned), websocket serializes once per event, automation listeners filter by entity first, template compile cache, MQTT payload parsed once, recorder snapshot only on change, range purge; MQTT trigger topic leak + spring-forward time trigger fixed

## Stage 7 — security + cloud
- ◐ Auth: ✅ MFA/TOTP, trusted networks, per-area/entity permissions (roles); ☐ local-only users, IP ban list
- ◐ Security revision (2026-12-13, docs/security.md): ✅ deny-by-default services (`ServiceDesc.access`), admin-only entities, AI/MCP target checks, read filtering, owner-only backups, template limits (memory / nesting / recursion, #45), runs as the caller (#44), security headers; ☐ open issues on GitHub
- ◐ Exposure: ✅ HomeKit bridge; ☐ Matter bridge; Alexa / Google Home skipped (no such speakers in this home)
- ◐ Climate cloud: ✅ Netatmo, ✅ Tado; ☐ Ecobee, Daikin, Nest thermostat
- ✅ Weather: built-in met.no (`met`, default entry, coordinates rounded), `weather.get_forecasts` daily/hourly

## Deferred
- Mobile apps (Web Push, HA Companion compat, native shell) — user decision 2026-12-06

## Process
- ≤4 parallel agents per stage, split by file area; shared files edited additively
- Each item done = clippy clean, tests pass, `npm run check` + build, armv7 Pi build OK, gap doc row updated
- Real-hardware items need the user (pairing/accept prompts) — batched at stage end
