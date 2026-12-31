# Presence

Who is home, from devices the house already sees. Feeds heating auto-away (`presence` in docs/heating.md), the learning engine (arrivals / departures, routines) and automations.

- **Model**: `device_tracker.*` (one per phone: `home` / `not_home`) → `person.*` (home if any of its trackers is home) → `zone.home` (number of people home).
- **Sources**: routers — Xiaomi (`xiaomi_miwifi`), UniFi (`unifi`), FRITZ!Box (`fritz`), OpenWrt (`openwrt`) — `ping`, GPS / location reports (`device_tracker.see`), BLE (docs/bluetooth.md), Wi-Fi CSI room occupancy (docs/wifi-sensing.md).
- **Grace period** (`consider_home`, default 180 s, max 7 days): a tracker stays `home` that long after its device drops off — sleeping phones leave Wi-Fi for minutes.
- **Why**: every router / ping tracker carries `reason` ("connected now", "last seen 2 min ago (within the 3 min grace period)", "not seen for 40 min"); the `presence_status` tool explains each person.

## Routers (shared)

Every router integration works the same way (`integrations/router_presence.rs`); only the way it reads the client list differs.
- Reads the connected-client list every 30 s over the LAN. Read-only: no router setting is ever changed. Nothing leaves the house.
- Only devices you pick get a `device_tracker`; the rest stay in the on-demand list (`<domain>.list_clients`, likely phones first).
- Services per router domain (admin-only, exposed as assistant tools): `list_clients` {filter}, `track` {mac or client name, name, consider_home}, `untrack` {mac | entity_id}, `status`.
- Shared options: `track`, `consider_home` (180 s), `scan_interval` (30 s, min 15), `router_sensors` (`sensor.router_connected_clients`; `binary_sensor.router_internet` where the router reports it: Xiaomi, FRITZ!Box).
- Safety: passwords, tokens and session cookies never appear in logs, errors or tool output. Wrong password → setup fails at once. Failed logins capped at 3 per 15 min per router across reloads, then backoff 5 → 15 → 60 min. Expired session → one silent re-login. Router unreachable → trackers keep their state 10 min, then `unavailable` ("maybe home" for heating).
- Router keeps its own "last heard" time (UniFi): the grace period counts from that, not from the poll.

## UniFi (`unifi`)

UniFi OS consoles (UDM, UDM Pro/SE, UCG, UDR, Cloud Key Gen2+) and the self-hosted Network application.
- Setup: console address (self-hosted: `host:8443`) + a **local** UniFi account (UniFi OS → Admins & Users → add admin → *Restrict to local access only*; view-only role is enough). Not the Ubiquiti cloud login; accounts with two-step sign-in are refused with a hint.
- Or an **API key** (UniFi OS → Network → Settings → Control Plane → Integrations). No band / signal with a key.
- `site` (default `default`), `verify_ssl` (default off: consoles use a self-signed certificate; on the LAN only).
- Names: the name set in UniFi, else the device's host name. Band from `radio` (`ng` 2.4 GHz, `na` 5 GHz, `6e` assumed for 6 GHz), signal in dBm.
- Protocol: `GET /` (200 without `<base href="/manage/">` = UniFi OS) → `POST /api/auth/login` (UniFi OS) or `/api/login` {username, password, rememberMe} → session cookie + `x-csrf-token` → `GET [/proxy/network]/api/s/<site>/stat/sta` (`{meta:{rc}, data:[{mac, name, hostname, ip, is_wired, radio, signal, last_seen, uptime}]}`). 401 / `api.err.LoginRequired` = expired; 403 = no rights (UniFi OS: also bad login); 429 = login limit (wait 5 min). API key: `X-API-KEY` on `/proxy/network/integration/v1/sites` and `…/sites/<id>/clients?offset&limit=200`. Source: aiounifi (Home Assistant's library).

## FRITZ!Box (`fritz`)

- Setup: address (`fritz.box`), FRITZ!Box password, user name only if the box uses user names (empty → the box's last-used user, `dslf-config` on old FRITZ!OS). TR-064 must be on: Home Network → Network → Network Settings → *Allow access for applications*. Found automatically over SSDP.
- Best with a user that has *FRITZ!Box settings*: one host-list document per poll. Without it, hosts are read one by one (one request each, up to 256).
  - Downgrade only on SOAP fault 401/602/606 (action unsupported / not allowed); document path retried hourly. Other failures: one-by-one for that poll only.
- Names as shown in Home Network → Network. Connection: Wi-Fi / wired / guest (no band). Internet sensor from the DSL/cable link state.
- Protocol: TR-064 SOAP on port 49000, HTTP digest auth. `Hosts:1` (`/upnp/control/hosts`): `X_AVM-DE_GetHostListPath` → XML `<List><Item><MACAddress>…<Active>1</Active><HostName>…<InterfaceType>802.11</InterfaceType>…`; fallback `GetHostNumberOfEntries` + `GetGenericHostEntry(NewIndex)` (fault 713 = past the end). Fault 606 = missing rights, 866–868 = confirm on the box. `DeviceInfo:1 GetInfo`, `WANCommonInterfaceConfig:1 GetCommonLinkProperties`, `LANConfigSecurity:1 X_AVM-DE_GetUserList`. Sources: AVM TR-064 Hosts PDF, fritzconnection.

## OpenWrt (`openwrt`)

- Setup: router address, user (`root`) + password, `https` if LuCI has a certificate, `verify_ssl` (default on; turn off for a self-signed certificate, then anyone on the LAN who poses as the router can read the password). Needs `/ubus` (uhttpd-mod-ubus; LuCI installs it) and `rpcd-mod-iwinfo` (or hostapd's ubus objects).
- Sees **Wi-Fi devices on this router's own radios only** (not wired devices, not other access points: add one entry per access point).
- A non-root user needs LuCI's `luci-mod-status-index-wifi` ACL (and `luci-base-network-status` for names).
- Protocol: JSON-RPC `POST /ubus`: `call [000…0, session, login, {username, password}]` → `result [0, {ubus_rpc_session}]` (`[6]` = wrong password); error -32002 = expired session or ACL. Stations: `iwinfo devices` → `iwinfo assoclist {device}`, else `list hostapd.*` → `get_clients` (band from `freq`). Names: `luci-rpc getHostHints`, else `getDHCPLeases`. Sources: rpcd, uhttpd, LuCI, python-ubus-rpc.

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

One device by IP: ICMP echo (unprivileged datagram socket: allowed for every group by systemd's default `net.ipv4.ping_group_range`; raw only where the hub has `CAP_NET_RAW`, which the installed service does not), falling back to TCP connects (an answer or a refusal both prove the host is up; default ports 62078 iPhone, 443, 80, 22). Give the device a fixed IP in the router (DHCP reservation). Same `consider_home` grace. Phones often ignore pings while asleep — prefer the router integration when available; ping suits PCs, TVs, servers.

## Assistant tools

- `presence_status` (read): each person — state, since, why, trackers with last seen / connection; trackers not linked to anyone.
- `assign_tracker` (admin): link / unlink a tracker to a person; creates the person.
- `<router>.list_clients` (filter `all` | `online` | `untracked` | `phones`), `<router>.track` {mac or client name, name, consider_home}, `<router>.untrack` {mac | entity_id}, `<router>.status` for `xiaomi_miwifi`, `unifi`, `fritz`, `openwrt` — admin-only services, exposed as tools.

## Protocol notes (MiWiFi luci API)

- Login `POST /cgi-bin/luci/api/xqsystem/login`: `username=admin`, `logtype=2`, `nonce=0_<mac>_<unix>_<rand>`, `password=H(nonce + H(password + a2ffa5c9be07488bbb04a3a47d3c5f6a))`, H = SHA-1 or SHA-256 (hex) → `{"code":0,"token":…}`. Wrong password → `code 401`.
- Calls: `GET /cgi-bin/luci/;stok=<token>/api/<path>` → `{"code":0,…}`; expired → `code 401` / "Invalid token".
- `devicelist.list[]`: `mac`, `name`/`oname`, `online` (1/0), `type` (0 wired, 1 2.4 GHz, 2 5 GHz, 3 guest, 6 5 GHz game), `isap` (mesh node), `ip[0].ip`.
- Sources: Home Assistant `homeassistant/components/xiaomi/device_tracker.py` (plain-password login, devicelist), dmamontov/hass-miwifi `luci.py` / `const.py` / `enum.py` (nonce + hash, SHA-1/SHA-256, endpoints, connection types).
