# Wi-Fi lights and plugs

Native local integrations (no cloud at runtime) for popular Wi-Fi brands. Each is added as a config entry (config flow / assistant) with the device host; mDNS-capable brands also show up in the **Discovered** inbox. Broadcast-only protocols (Kasa/Tapo, Yeelight, LIFX, Govee, WiZ, Miio) offer an explicit **Scan network** action: service `<domain>.scan_network` (callable by the assistant / automations; response `{devices: [{name, host, model, mac, options}]}`) and `POST /api/integrations/{domain}/scan` (admin). One scan per call, never periodic; `options` pre-fill the config flow.

Common behaviour:

- One config entry per device (host + credentials where needed); MAC-based unique ids, so a DHCP address change only needs the host edited.
- Device registry: manufacturer, model, firmware, MAC.
- Unreachable device → entities `unavailable`, one warning in the log, quiet retries with backoff (2 s → 30 s), one "reachable again" line.
- Entities follow HA conventions (`light` with `supported_color_modes` / `effect_list`, `switch`, `sensor` with `state_class`, `fan`, `select`, `number`, `update`, `vacuum`, `humidifier`) so the existing widgets and the Energy page work.

<!-- section:wled -->
## WLED

Domain `wled` (HA `wled`). Local JSON API (`/json`, `/json/state`, `/presets.json`) + live state over the `/ws` WebSocket; no polling.

**Setup**
- Nothing to enable: any WLED ≥ 0.10 on the LAN. Discovered via mDNS `_wled._tcp` (unique id = MAC) or add with `host`.
- Options: `host` (IP / `ip:port`), `name` (default: WLED device name), `update_check` (GitHub latest-release check once a day, default on), `keepalive` (s, default 60: `{"v":true}` refresh over the socket; no answer → reconnect).

**Entities**
- Main `light` (device name): master on/off + master brightness, color (`rgb`, also `hs_color`) and effect of segment 0; `effect_list` = WLED effects; transition (`tt`); attrs `segments`, `preset`, `palette`.
- Extra `light` per segment ≥ 1 ("`<name>` Segment N"): segment on/off, brightness, color, effect. Segments created after setup need a reload of the entry.
- `select`: Preset, Playlist (from `/presets.json`), Color palette (segment 0).
- `number`: Intensity, Speed (segment 0, 0-255).
- `switch`: Nightlight (`nl.on`; duration / mode / target as attributes).
- `update`: Firmware — installed `info.ver`, latest from GitHub releases (`wled/WLED`); install not supported (use the WLED UI / OTA).
- Diagnostics `sensor`: Estimated current (mA, ABL), Wi-Fi signal (dBm).
- Device registry: brand, product / `DIY light (<arch>)`, firmware, MAC.

**Not supported**: RGBW white channel / CCT as separate modes, per-segment palette / speed entities, live (realtime UDP/E1.31) control, sync settings, reboot button.
<!-- /section:wled -->

<!-- section:tplink -->
## TP-Link Kasa / Tapo

Domain `tplink` (HA `tplink` / python-kasa equivalent). Local only; polled every 10 s (hubs 5 s).

**Setup prerequisites**
- Legacy Kasa (XOR protocol, TCP 9999: HS100/HS103/HS105/HS110/HS200/HS220/HS300/KP115/KP303/KL1xx/KL4xx/LB1xx on older firmware): host only, no credentials.
- Newer Kasa firmware (KLAP) and all Tapo: TP-Link cloud account e-mail + password. KLAP uses them only to derive the local auth hash (md5/sha256 of the credentials); nothing is sent to the cloud. `protocol: aes` (old Tapo firmware) is different: the device itself receives the password. Must be the account the device was set up with.
- Tapo app, newer firmware: enable **Me → Third-Party Services → Third-Party Compatibility** (otherwise local login is refused).
- Without credentials, the blank and TP-Link default credentials python-kasa uses are tried (works for unprovisioned / some devices).

**Options**
- `host`: IP, or `ip:port` = HTTP port for KLAP/AES (then XOR is skipped in auto mode).
- `username` / `password` (stored as secret, redacted for non-admins).
- `protocol`: `auto` (default: XOR on 9999 → KLAP `/app/handshake1` on HTTP 80), `xor`, `klap`, `aes`. `aes` (securePassthrough) is never picked by itself: whatever answers at the address gets the password (hashed form first, then plain). Update the device's firmware if you can; else choose `aes` for a device you know.
- `port`: legacy Kasa TCP port (9999). `name`: override device name. `scan_interval`: poll seconds (10; hubs 5).

**Entities**
- Plugs / switches (HS1xx, KP1xx, P100/P105/P110/P115, Kasa switches) → `switch` (device name); legacy Kasa plugs also a `… LED` config switch.
- Energy plugs (HS110, KP115, KP125, P110, P115, HS300 sockets) → sensors: current consumption (W), today's consumption (kWh, `total_increasing`), total consumption (kWh, `total_increasing`, where reported), voltage (V), current (A) — Energy page ready.
- Bulbs (KL1xx, LB1xx, L510/L530/L535/L630) → `light`: brightness, `color_temp` (model range, e.g. 2500-6500 K / 2500-9000 K), `hs` on color models; transition (Kasa).
- Light strips (KL400/KL420/KL430, L900/L920/L930) → `light` with hs + color temp.
- Dimmers (HS220, Tapo/Kasa SMART dimmers) → `light` with brightness.
- Power strips (HS300, KP303, KP400, P300, P304M) → one `switch` per socket (named after the socket alias); per-socket energy sensors on HS300.
- Device registry: model (+ hw version), firmware, MAC; unique ids `<mac>`, `<mac>_<key>`, sockets `<mac>_child_<nn>`.
- Commands update state optimistically, then re-poll. KLAP / AES sessions are renewed on expiry or HTTP 403 (device reboot).

**Tapo hubs (H100 / H200 / H500, KH100) and children** (`tplink/hub.rs`)
- Setup: add the hub like any Tapo device (host + account); children need no setup. Children paired later appear on the next poll; unpaired ones → `unavailable` (kept in the registry; delete from the device page).
- Detection: `get_device_info` `type` `SMART.*HUB` or model H100/H200/H500/KH100.
- Each child = own registry device (`tplink_<device_id>`, model + hw, firmware, `via_device` = hub). Unique ids `<hub mac>_hc_<device_id>_<what>`.
- Poll (every 5 s): one `multipleRequest` = `get_device_info` + `get_child_device_list` page 0 (+ alarm tones on first poll, `get_latest_firmware` every 6 h, `get_fw_download_state` while installing); further pages via `start_index` only when more children than one page. No per-child state queries.
- Child commands: `control_child {device_id, requestData: {method: multipleRequest, params: {requests: [set_device_info …]}}}`; nested error codes checked.
- Buttons: `get_trigger_logs` (page 5) per online button every 1.5 s (`min(1.5 s, scan_interval)`), only while a button is paired. First look remembers the newest log id (no replay); new entries fire in log-id order, once; log reset (ids restart) re-anchors.

| Device | Entities |
|---|---|
| Hub | `siren` (`available_tones` from `get_support_alarm_type_list`; `tone`, `volume_level` → mute/low/normal/high, `duration` s → `play_alarm`; off → `stop_alarm`); `update` firmware (below) |
| T100 motion | `binary_sensor` motion (`detected`) |
| T110 contact | `binary_sensor` door (`open`) |
| T300 water leak | `binary_sensor` moisture (`in_alarm` / `water_leak_status == water_leak`; attr `water_leak_status`) |
| T310 / T315 | `sensor` temperature (°C/°F per `temp_unit`), humidity; T315 e-ink: no extra entities |
| S200B / S200D | `event` button: `single_click`, `double_click`, `rotate_left`, `rotate_right` (attr `rotate_deg`); device triggers via the `event` domain |
| KE100 TRV | `climate` heat/off: `temperature` (`target_temp`, 0.5 step, clamped to `min/max_control_temp`, 5–30), `current_temperature`, `hvac_action` heating/idle/off (`trv_states`), `battery`; off = `frost_protection_on`; `set_temperature` also switches back to heat. `switch` child lock (config). Heating mapping offers it as `trv` (by device model) |
| S210 / S220 (hub children), other `device_on` children | `switch` |
| All children | `binary_sensor` battery low (`at_low_battery`), `sensor` battery % (when reported), signal strength (dBm), signal level — diagnostic; hub `status: offline` → all child entities `unavailable` |

- Hub firmware: `update.<hub>_firmware` — latest from `get_latest_firmware` (`need_to_upgrade`, `fw_ver`, `release_note` → release summary); `update.install` → `fw_download`, progress from `get_fw_download_state.download_progress`; done when the version changes (20 min cap). Skip / clear-skipped per docs/firmware-updates.md.
- Child firmware: version on the device only (no child update entity).

**Not supported**
- Light effects / scenes (Kasa `lighting_effect`, Tapo `dynamic_light_effect`), schedules, timers, Tapo LED indicator, energy sensors on P304M sockets.
- Cameras (C1xx/C2xx, also as H200/H500 children: diagnostics only), robot vacuums, Deco/routers.
- Hub children: child firmware updates, S220 second gang (one switch only), T315 e-ink settings, temperature/humidity history (`get_temperature_records`), KE100 calibration / window-open detection / schedules, hub alarm configuration (`set_alarm_configure`), button events while the hub is offline.

**Scan network**: one-shot UDP broadcast — XOR-encrypted `get_sysinfo` to port 9999 (legacy Kasa: name, model, MAC) and the TDP probe to port 20002 (newer Kasa / Tapo: model, MAC, encryption type KLAP/AES, HTTP port). Results prefill `host`, `protocol` (never `aes`), `model`, `mac`; enter credentials for KLAP/AES devices. ~3 s; never periodic, no mDNS.
<!-- /section:tplink -->

<!-- section:yeelight -->
## Yeelight

Domain `yeelight` (HA `yeelight` equivalent). Local LAN control protocol: JSON lines on TCP 55443, one persistent connection per device.

**Setup prerequisites**
- **Required:** enable **LAN Control** per device in the Yeelight app (device → settings → LAN Control) or Mi Home (some models). Without it port 55443 is closed and setup fails with a hint.
- Fixed IP / DHCP reservation recommended.

**Options**
- `host`: IP, or `ip:port` (default 55443). `name`: override (default: bulb's `name` prop, else `Yeelight <model>`).
- `model` (e.g. `color4`, `stripe`, `bslamp2`, `ceiling4`, `mono1`): prefilled by scan / discovery; the TCP protocol doesn't report it, so empty = guessed from props (color / ceiling / ct_bulb / mono).
- `device_id` (`0x…` from discovery): unique id basis; without it the ARP MAC of the IP, else host (protocol carries no MAC). `fw_ver`: shown in the device registry.
- `scan_interval`: full `get_prop` refresh (60 s); live state from the bulb's `props` notifications.

**Models / entities**
- Main `light` (device name): brightness; `color_temp` (color models 1700-6500 K, white / ceiling 2700-6500 K); `hs` on color models (`color*`, `strip*`/`stripe`, `bslamp*`, `lamp15`); mono bulbs brightness only. Transition (`smooth`, ms, min 30; `transition: 0` = `sudden`); flash (short 1 blink, long 3, via color flow).
- Effects (color flows via `start_cf`): Disco, Temp, Strobe, Strobe color, Alarm, Police, Police2, Christmas, RGB, Random Loop, Romance, Candle Flicker, Sunrise, Sunset, Home, Night Mode; `Stop` = `stop_cf`. White-only lights: ct-based ones only.
- Ceiling lamps with background light (`bg_power` answered) → second `light` "`<name>` Ambilight" (hs + color temp, effects, `bg_*` commands).
- Lamps with moonlight (`ceiling*`, or `active_mode` answered) → `switch` "`<name>` Nightlight": on = `set_power` mode 5, off = normal mode 1 (HA uses a separate nightlight light; brightness in nightlight mode shows `nl_br`).
- Device registry: model, firmware, id.

**Rate limit / reconnect**
- Bulbs allow few TCP connections and ~60 commands/min: no fast polling — notifications + one `get_prop`/min; commands update state optimistically.
- Connection drop → entities unavailable (one log line), reconnect with backoff 2 → 30 s.

**Discovery**
- **Scan network** (`yeelight.scan_network` service): one M-SEARCH (`ST: wifi_bulb`) to 239.255.255.250:1982, answers collected ~3 s → host, `device_id`, `model`, `fw_ver` prefilled.
- Passive: NOTIFY adverts on 239.255.255.250:1982 (receive-only, runs with SSDP discovery) → **Discovered** inbox (unique id = bulb id, TTL 2 × max-age).

**Not supported**: music mode, scenes (`set_scene`), timers/cron, `set_default`, per-segment strip control.
<!-- /section:yeelight -->

<!-- section:lifx -->
## LIFX

Domain `lifx` (HA `lifx` equivalent). Local LAN protocol (binary UDP 56700), no cloud account.

**Setup prerequisites**
- None beyond Wi-Fi: bulb set up in the LIFX app, same LAN. LAN protocol must not be disabled (LIFX app device settings, where offered). Fixed IP / DHCP reservation recommended.

**Options**
- `host`: IP, or `ip:port` (default 56700). `name`: override (default: bulb label). `mac`: prefilled by scan (MAC from replies wins). `scan_interval`: poll seconds (10).

**Entities**
- One `light` per device: brightness, `color_temp` in product range (color 1500/2500-9000 K; white models e.g. Mini White to Warm 1500-4000 K), `hs` on color products; transition; flash (short 1 pulse, long 3).
- Effects: `Pulse` (PULSE waveform, 3 cycles), `Breathe` (SINE, 3 × 2 s), transient `SetWaveform` with requested color or current color with brightness toggled; `Stop` restores current color.
- On from off with new color: color set instantly, then power on with the transition.
- Multizone (LIFX Z, Beam): one light set as a whole (`SetColor` applies to all zones); zone count as attribute `zones` (`GetColorZones`).
- Capabilities from a built-in table (~30 common product ids); unknown = color, 1500-9000 K.
- Device registry: model (product name), firmware (major.minor), MAC; unique id = MAC from reply header.
- Availability: requests retried 3× (1 s each); no reply → unavailable (one log line), back on next successful poll.

**Scan network** (`lifx.scan_network` service): one-shot broadcast `GetService` (tagged, target 0) to 56700, `StateService` answers ~2 s, then unicast `GetLabel` / `GetVersion` per responder → host, MAC, label, model prefilled. Never periodic; no passive discovery.

**Not supported**: per-zone control / entities (Z, Beam), Tile / Candle matrix effects, Move / Morph / Flame and other firmware/cloud effects, extended multizone writes, infrared (Night Vision), HEV clean cycle, LIFX Switch relays, cloud scenes.
<!-- /section:lifx -->

<!-- section:nanoleaf -->
## Nanoleaf

Domain `nanoleaf` (HA `nanoleaf` equivalent). Local OpenAPI on TCP 16021; live updates over the device's event stream (SSE), full re-read every 60 s as a safety net.

**Supported models**
- Light Panels / Aurora (NL22), Canvas (NL29), Shapes — Hexagons / Triangles / Mini Triangles (NL42), Elements (NL52), Lines (NL59), Essentials controllers with the OpenAPI; any controller answering `/api/v1` works.
- Discovery: mDNS `_nanoleafapi._tcp` (and `_nanoleafms._tcp` on older firmware) → **Discovered** inbox with host prefilled.

**Pairing**
1. Add the entry with `host` and leave `token` empty.
2. Hold the controller's power button 5-7 s until the LEDs flash (pairing mode lasts ~30 s), then press **Add** within 30 s (holding first, then Add, is the reliable order; the hub also shows a notification and keeps asking for up to 30 s).
3. The hub polls `POST /api/v1/new` every 2 s (403 = not in pairing mode yet); the returned auth token is stored in the entry as a secret (`format: password`, redacted in the API/UI, never logged).
4. Token rejected later (HTTP 401/403, e.g. after a factory reset) → setup fails with "clear the token option and pair again": empty the token and repeat steps 1-2.

**Options**
- `host`: IP / hostname, or `host:port` (default port 16021). `token`: auth token (filled by pairing). `name`: override the device name. `scan_interval`: full-refresh seconds (60).
- `device_id`: mDNS TXT `id`, prefilled by discovery. Unique id = `device_id` when present, else the serial number (the API exposes no MAC); manually added and discovered entries of the same device therefore have different unique ids — add each device one way.

**Entities**
- One `light` (device name): on/off, brightness (0-100 ↔ 0-255, transition in whole seconds), `hs`, `color_temp` (device range, typically 1200-6500 K), `effect_list` from the device's effects (refreshed when an unknown effect gets selected and on every poll), `effect` = running effect (`*Solid*` / `*Dynamic*` / `*ExtControl*` → none). `light.turn_on` with `effect` selects it (`PUT /effects`).
- Device registry: manufacturer, model (e.g. "Shapes (NL42)"), firmware, serial.

**Touch events**
- Touch gestures (Shapes, Canvas, Elements, Lines) fire `nanoleaf_event` on the bus: `{device_id, entity_id, name, gesture, type, panel_id}`; `gesture` (= `type`, as in HA) is `single_tap`, `double_tap`, `swipe_up`, `swipe_down`, `swipe_left`, `swipe_right`; swipes report `panel_id` -1.
- Automation trigger: `platform: event`, `event_type: nanoleaf_event`, `event_data: {gesture: double_tap}` (add `device_id` / `panel_id` to narrow it).

**Not supported**: screen mirroring, rhythm / music modes and their sensors, custom effect upload, per-panel colors (streaming control), firmware updates.

**Troubleshooting**: unreachable → `unavailable` with one log line, quiet reconnects (2 s → 30 s); the event stream reconnects automatically.
<!-- /section:nanoleaf -->

<!-- section:govee_light_local -->
## Govee (LAN API)

Domain `govee_light_local` (HA `govee_light_local` equivalent). Local JSON-over-UDP API; no Govee cloud account.

**Prerequisites**
- In the Govee Home app: device → settings (gear) → enable **LAN Control** (per device; option missing = model not supported).
- Only LAN-API capable SKUs, e.g. H6008, H6046, H6056, H6061, H6062, H6066, H6072, H6076, H6087, H610A, H6117, H6159, H615A/B/C/D/E, H6163, H618A/C/E/F, H619A/B/C/D/E/Z, H61A0/A1/A2/A3/A5/A8, H61B2/B5, H61E1, H7021, H7041/H7042, H7050, H705A/B/C, H7060/H7061/H7062 (outdoor/floor lamps, strips, light bars). Bluetooth-only models never work.
- The hub must receive UDP **4002** (all device replies go there; the hub binds it with address reuse, so other Govee LAN software on the same machine may steal replies). Scans need multicast 239.255.255.250:4001 to pass on the LAN (no client isolation / IGMP-snooping drops on the Wi-Fi).

**Scan network**: one multicast `scan` message, replies collected for 3 s, deduplicated by IP → name "Govee <SKU>", host, MAC (last 6 bytes of the 8-byte device id), SKU, Wi-Fi firmware prefilled. Never periodic. Without a scan, enter the IP: setup sends a unicast scan to learn the device id / SKU and stores them in the entry.

**Options**
- `host`: device IP (commands to UDP 4003), or `ip:port` for a different control port. `name`, `device_id`, `model` (filled by scan). `scan_interval`: status poll seconds (10).
- Unique id = device id (fallback: IP); device registry: manufacturer Govee, model = SKU, firmware = `wifiVersionSoft`, MAC.

**Entities**
- One `light`: on/off, brightness (1-100 ↔ 0-255), `rgb`, `color_temp` 2000-9000 K (`colorwc`). Commands update the state optimistically; `devStatus` is polled every 10 s.
- 3 unanswered polls → `unavailable` (one log line), back on the next reply. Setup fails with an "enable LAN Control" message when the device does not answer.

**Not supported**: scenes / DIY / music modes (`ptReal`), segments, effects, transitions.

<!-- /section:govee_light_local -->

<!-- section:wiz -->
## WiZ

Domain `wiz` (HA `wiz`). Bulbs, strips, plugs (power meter) and fans over UDP 38899 + `syncPilot` pushes to hub UDP 38900; config flow by IP or broadcast search. Details: [wiz.md](wiz.md).

<!-- /section:wiz -->

<!-- section:xiaomi_miio -->
## Xiaomi Miio

Domain `xiaomi_miio` (HA `xiaomi_miio` / python-miio equivalent). Local miIO protocol: UDP 54321, AES-128-CBC with a per-device token, MD5 checksums. Polled every 15 s. No cloud at runtime.

**Getting the token** (32 hex chars; changes whenever the device is re-paired / reset)
- [Xiaomi Cloud Tokens Extractor](https://github.com/PiotrMachowski/Xiaomi-cloud-tokens-extractor) (PiotrMachowski): log in with the Mi Home account, pick the server region, copy the token per device.
- python-miio: `miiocli cloud list` (same cloud login).
- Older options: unencrypted Mi Home app backups (old Android/iOS versions), rooted phones (`miio2.db`), or devices that are not yet provisioned (the hello reply carries the token; the scan pre-fills it then).

**Network**
- Device must stay on the LAN with a fixed IP (DHCP reservation recommended); the host is the config key. Internet access is not needed by the integration (blocking it is fine once the token is extracted).
- Some devices ignore LAN requests from other subnets / VLANs.

**Options**
- `host` (IP, or `ip:port`), `token` (secret), `name` (default "Xiaomi <family>"), `model` (override; default from `miIO.info`), `scan_interval` (s, default 15).
- Unique id = MAC from `miIO.info` (fallback: miIO device id). Device registry: model, firmware (`fw_ver (hw_ver)`), MAC + `miio:<device id>`.
- Wrong token → setup error "answers the miIO hello but not encrypted requests: the token is probably wrong". No hello reply → "no reply to miIO hello". Unknown model → error listing the supported families.

**Supported families**
- Plugs `chuangmi.plug.m1/m3/v2/hmi205/hmi206` (switch + temperature), `hmi208` (+ USB switch), `v1` (switch + USB + temperature), `v3` (switch + USB + temperature + power W).
- Air purifiers, legacy `get_prop`: `zhimi.airpurifier.m1/m2/v1/v2/v3/v5/v6/v7/ma1/ma2 (2S)/mc1/mc2/sa1/sa2/pro`. MiOT (`get_properties`, 3H spec): `zhimi.airpurifier.ma4 (3)/mb3 (3H)/va1/vb2 (Pro H)`.
  - `fan` entity: on/off; presets Auto / Silent / Favorite (+ Idle on legacy models except m1/m2/v1; + Fan on MiOT); percentage = favorite level (legacy 0-16, MiOT 0-14), setting a percentage switches to Favorite; 0 % = off.
  - Sensors: PM2.5 (µg/m³), humidity, temperature, filter life (%).
- Vacuums `roborock.vacuum.*`, `rockrobo.vacuum.v1`: `vacuum` entity (cleaning/docked/paused/idle/returning/error; attrs battery_level, fan_speed, fan_speed_list, status, error_code, cleaning_time min, cleaned_area m²) + battery sensor.
  - Services: start, pause, stop, return_to_base (stop + charge), locate, set_fan_speed (name or raw number), turn_on = start, turn_off = return to base.
  - Fan presets: Silent 101 / Standard 102 / Medium 103 / Turbo 104 / Gentle 105 (mop) / Auto 106; `rockrobo.vacuum.v1`: 38/60/77/90; `roborock.vacuum.s6`: 38/60/75/100. Other numeric values shown/accepted as numbers.
  - No maps, rooms/zones, consumables or DND.
- Humidifiers `zhimi.humidifier.v1/ca1/cb1`: `humidifier` entity (on/off, target humidity 30-80 %, modes Silent/Medium/High (+ Auto on ca1/cb1)) + temperature, humidity, water level (ca1/cb1; hidden when the tank is out).

**Not supported**
- MiOT-only models not listed above (e.g. MiOT plugs `chuangmi.plug.212a01`/`cuco.plug.*`, purifiers `zhimi.airpurifier.mb4 (3C)`/`za1`/`rma1`, humidifiers `zhimi.humidifier.ca4`, `deerma.humidifier.*`, newer Dreame / Xiaomi `*.vacuum.*` non-Roborock models).
- Power strips (`qmi.powerstrip.*`, `zimi.powerstrip.*`), fans (`zhimi.fan.*`, `dmaker.fan.*`), gateways / Aqara (`lumi.*`), cameras, rice cookers, kettles, air monitors.
- Yeelight lamps (`yeelink.*`): use the **Yeelight** integration (setup refuses them with that hint).

**Discovery / scan**
- mDNS `_miio._udp` (names like `zhimi-airpurifier-m1_miio12345678`) → Discovered inbox with the host pre-filled; the token still has to be entered. Yeelight / Aqara devices advertising the same service also appear (matchers cannot exclude by name).
- **Scan network**: one miIO hello broadcast to UDP 54321, replies collected for 3 s → "Xiaomi device <id>" with `host` + `device_id` (model unknown until the token is known). Never periodic.

