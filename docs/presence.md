# Presence

Who is home, from devices the house already sees. Feeds heating auto-away (`presence` in docs/heating.md), the learning engine (arrivals / departures, routines) and automations.

- **Model**: `device_tracker.*` (one per phone: `home` / `not_home`) → `person.*` (home if any of its trackers is home) → `zone.home` (number of people home).
- **Sources**: Xiaomi router (`xiaomi_miwifi`), `ping`, GPS / location reports (`device_tracker.see`), BLE (docs/bluetooth.md), Wi-Fi CSI room occupancy (docs/wifi-sensing.md).
- **Grace period** (`consider_home`, default 180 s): a tracker stays `home` that long after its device drops off — sleeping phones leave Wi-Fi for minutes.
- **Why**: every router / ping tracker carries `reason` ("connected now", "last seen 2 min ago (within the 3 min grace period)", "not seen for 40 min"); the `presence_status` tool explains each person.

## Xiaomi router (`xiaomi_miwifi`)

Stock MiWiFi firmware: AX3000 (RA80), AX3000T (RD03), AX3600, AX6000, Redmi AX… Reads the router's connected-device list over its local web API every 30 s. Nothing leaves the LAN.

### Setup

1. Find the router address: usually `192.168.31.1` (the page you open to manage the router; `miwifi.com` from inside the network).
2. Have the router **admin password** ready (the one for that web page — not the Wi-Fi password, not the Xiaomi account).
3. Alfred → Settings → Integrations → Add → **Xiaomi router (presence)** → address + password. Or tell the assistant: "add my Xiaomi router" — it asks for the password via the form.
4. Ask the assistant "which devices are phones?" — it lists clients (`xiaomi_miwifi.list_clients`) with likely phones first and proposes them. Confirm which ones are whose.
5. It tracks the confirmed phones (`xiaomi_miwifi.track`) and links each to a person (`assign_tracker`, creates `person.<name>` if needed).
6. Heating: "use presence for heating" → the assistant sets `presence: [person.anna, person.bob]` (`heating.set_settings`). Auto-away starts `away_delay_min` after the last person leaves.

Only picked devices get entities; everything else stays in the on-demand list. Optional sensors: `sensor.router_connected_clients`, `binary_sensor.router_internet`.

### Options

| Option | Default | Notes |
|---|---|---|
| `host` | 192.168.31.1 | IP or `ip:port` |
| `password` | — | stored like other integration secrets (entry options, redacted everywhere) |
| `track` | — | MACs, comma separated, optionally `mac=Name`; the assistant manages this for you |
| `consider_home` | 180 | seconds; per device override via `track` service |
| `scan_interval` | 30 | seconds, min 15 |
| `encryption` | auto | login hash: `auto` tries SHA-1 then SHA-256 and remembers the one that works; `sha1` (older firmware) / `sha256` (newer firmware) |
| `router_sensors` | true | connected clients + internet (WAN checked every 5 min) |

### Safety

- Read-only calls only: `xqsystem/login`, `xqsystem/init_info`, `misystem/devicelist`, `xqnetwork/wifi_connect_devices`, `xqnetwork/wan_info`. No settings are changed on the router.
- Password and session token (`stok`) never appear in logs, errors or tool output.
- Wrong password: setup fails immediately with a clear message (no retry loop). Failed logins are capped at 3 per 15 min per router across reloads, then backoff 5 → 15 → 60 min, so the router's admin page is not locked.
- Session expiry: one silent re-login, then the call is retried.
- Router unreachable: trackers keep their state for 10 min, then turn `unavailable` (heating treats that as "maybe home", never as "everyone left").
- `xiaomi_miwifi.*` services are admin-only (they reveal the LAN's devices).

### Limits

- **iPhone / Android private addresses**: phones use a random MAC per network. Keep it fixed: iPhone → Settings → Wi-Fi → (i) on the home network → *Private Wi-Fi Address*: **Fixed** (iOS 18+ offers Off / Fixed / Rotating — never Rotating; older iOS keeps one address per network unless you toggle it). Or track by hostname: `xiaomi_miwifi.track` accepts the client name. Android: Wi-Fi → network → Privacy → keep *Use randomized MAC* (stable per network) or *device MAC*. If the MAC still changes, track again by name.
- **Deep sleep**: phones drop off Wi-Fi when idle. Raise `consider_home` (300–600 s) for a phone that flaps; heating `away_delay_min` adds a further buffer.
- **Guest network**: guest clients are listed (connection `guest Wi-Fi`) but some firmware hides them; put household phones on the main network.
- **Mesh / repeaters**: mesh nodes themselves are excluded from counts; clients behind a node appear in the main router's list.
- **Wired devices** are never suggested as phones.

## Ping (`ping`)

One device by IP: ICMP echo (unprivileged socket, or raw with `CAP_NET_RAW` like the Pi service), falling back to TCP connects (an answer or a refusal both prove the host is up; default ports 62078 iPhone, 443, 80, 22). Give the device a fixed IP in the router (DHCP reservation). Same `consider_home` grace. Phones often ignore pings while asleep — prefer the router integration when available; ping suits PCs, TVs, servers.

## Assistant tools

- `presence_status` (read): each person — state, since, why, trackers with last seen / connection; trackers not linked to anyone.
- `assign_tracker` (admin): link / unlink a tracker to a person; creates the person.
- `xiaomi_miwifi.list_clients` (filter `all` | `online` | `untracked` | `phones`), `xiaomi_miwifi.track` {mac or client name, name, consider_home}, `xiaomi_miwifi.untrack` {mac | entity_id}, `xiaomi_miwifi.status` — admin-only services, exposed as tools.

## Protocol notes (MiWiFi luci API)

- Login `POST /cgi-bin/luci/api/xqsystem/login`: `username=admin`, `logtype=2`, `nonce=0_<mac>_<unix>_<rand>`, `password=H(nonce + H(password + a2ffa5c9be07488bbb04a3a47d3c5f6a))`, H = SHA-1 or SHA-256 (hex) → `{"code":0,"token":…}`. Wrong password → `code 401`.
- Calls: `GET /cgi-bin/luci/;stok=<token>/api/<path>` → `{"code":0,…}`; expired → `code 401` / "Invalid token".
- `devicelist.list[]`: `mac`, `name`/`oname`, `online` (1/0), `type` (0 wired, 1 2.4 GHz, 2 5 GHz, 3 guest, 6 5 GHz game), `isap` (mesh node), `ip[0].ip`.
- Sources: Home Assistant `homeassistant/components/xiaomi/device_tracker.py` (plain-password login, devicelist), dmamontov/hass-miwifi `luci.py` / `const.py` / `enum.py` (nonce + hash, SHA-1/SHA-256, endpoints, connection types).
