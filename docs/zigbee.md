# Zigbee (via Zigbee2MQTT)

Alfred has no built-in Zigbee coordinator stack (no ZHA/zigpy equivalent). Zigbee runs through **Zigbee2MQTT (Z2M)** and an **MQTT broker**. Alfred talks only MQTT.

```
Zigbee devices ⇄ coordinator (USB or network) ⇄ Zigbee2MQTT ⇄ Mosquitto ⇄ Alfred (mqtt + zigbee2mqtt integrations)
```

What you get:
- Entities via HA MQTT discovery (prefix `homeassistant`). Same entity model as HA + Z2M.
- Device registry entries: manufacturer, model, firmware (`software_build_id`), linked to Z2M frontend.
- Bridge health entities, `zigbee2mqtt.*` services, **Zigbee panel** (`#/zigbee`): permit join, devices table, per-device actions, pairing dialog, network map.
- Device triggers (button actions) in automations, OTA via `update.*` entities.
- Auto-discovery: broker has retained `<base>/bridge/info` → "Zigbee2MQTT" proposed in **Discovered** inbox.

## 1. Coordinators

| Coordinator | Chip | Link | Z2M `adapter` | Notes |
|---|---|---|---|---|
| SMLIGHT SLZB-06 | CC2652P | Ethernet/PoE (also USB) | `zstack` | network coordinator, `port: tcp://<ip>:6638` |
| SLZB-06M / SLZB-06p7 / SLZB-MG24 | EFR32MG21 / CC2652P7 / EFR32MG24 | Ethernet/PoE (also USB) | `ember` (06M, MG24), `zstack` (06p7) | flash Zigbee coordinator firmware from SLZB web UI; same `tcp://` port |
| Sonoff ZBDongle-E | EFR32MG21 | USB | `ember` | EmberZNet NCP firmware; update via web flasher if old (`ember` wants 7.4.x+) |
| Sonoff ZBDongle-P | CC2652P | USB | `zstack` | Z-Stack 3.x.0 coordinator firmware (Koenkk builds) |
| ConBee III | EFR32 (deCONZ fw) | USB | `deconz` | deCONZ support in Z2M less mature than `ember`/`zstack`; **no coordinator backup/restore** |

Tips:
- USB: use a 0.5–1 m USB 2.0 extension cable. Keep stick away from USB3 ports, SSDs, Wi-Fi APs (2.4 GHz interference).
- Use stable paths: `/dev/serial/by-id/usb-…-if00-port0`, never `/dev/ttyUSB0`/`ttyACM0`.
- Network coordinator: wired Ethernet preferred over Wi-Fi. Fixed IP / DHCP reservation. Lets Z2M run on any host, not where the stick is.
- Avoid legacy `ezsp` adapter (replaced by `ember`); avoid CC2531.
- Pick Zigbee channel 15/20/25 away from your Wi-Fi channels. Changing channel later may need re-pairing.

## 2. Where to run Mosquitto + Zigbee2MQTT

### Mosquitto on the Pi 2: fine

Tiny footprint (few MB RAM). Debian/Raspberry Pi OS package.

```sh
sudo apt install mosquitto mosquitto-clients
sudo mosquitto_passwd -c /etc/mosquitto/passwd alfred      # prompts for password
sudo mosquitto_passwd /etc/mosquitto/passwd z2m
```

`/etc/mosquitto/conf.d/alfred.conf`:
```conf
listener 1883
allow_anonymous false
password_file /etc/mosquitto/passwd
persistence true
```
```sh
sudo systemctl restart mosquitto
mosquitto_sub -h localhost -u alfred -P '…' -t 'zigbee2mqtt/#' -v   # smoke test
```

### Zigbee2MQTT on the Pi 2 (armv7, 1 GB): possible today, not recommended

Status as of **2026-12-06**:
- Z2M current = 2.14.x. `package.json` engines: `node ^22.2.0 || ^24 || <=26.2`; package manager pnpm. ([package.json](https://github.com/Koenkk/zigbee2mqtt/blob/master/package.json))
- Z2M Linux install docs: **"32-bit platforms are deprecated, support ends April 2027"**; when Node 22 hits EOL (April 2027) minimum becomes Node 24. Recommends moving to arm64/amd64. No RAM figure given. ([Z2M Linux install](https://www.zigbee2mqtt.io/guide/installation/01_linux.html))
- Node.js armv7 (Pi 2 CPU):
  - Node 22: official `linux-armv7l` tarballs still published (v22.23.5). ([dist/latest-v22.x](https://nodejs.org/dist/latest-v22.x/))
  - Node 24: **no official armv7l binaries** (v24.23.0 has arm64/x64/ppc64le/s390x only). armv7 = "Experimental, downgraded as of Node.js 24". ([dist/latest-v24.x](https://nodejs.org/dist/latest-v24.x/), [BUILDING.md](https://github.com/nodejs/node/blob/main/BUILDING.md))
  - unofficial-builds: no armv7l for v24 or v22 either. ([unofficial-builds index](https://unofficial-builds.nodejs.org/download/release/index.json))
- Docker: `koenkk/zigbee2mqtt:latest` still published for `linux/arm/v7` (and arm/v6) as of 2026-12-01. ([Docker Hub tags](https://hub.docker.com/r/koenkk/zigbee2mqtt/tags))
- Summary: armv7 **works now** (Node 22 native or Docker), **deprecated**, **ends April 2027** together with Node 22 EOL. No supported upgrade path on armv7 after that.
- RAM: Z2M typically uses a few hundred MB RSS on mid-size networks (estimate, not documented); with Alfred on the same 1 GB Pi 2, plus Docker overhead, it gets tight. Z2M frontend + pnpm install on a Pi 2 SD card = slow.

**Recommendation:**
- Keep Alfred (+ Mosquitto) on the Pi 2. Run Z2M elsewhere: Docker on NAS / x86 mini-PC / Pi 4/5 (64-bit OS).
- Best combo: network coordinator (SLZB-06*) → Z2M host can live anywhere on LAN; no USB passthrough.
- Native Z2M on the Pi 2 only as a stopgap until April 2027.

#### Docker on another host (mosquitto + zigbee2mqtt)

`docker-compose.yml`:
```yaml
services:
  mosquitto:
    image: eclipse-mosquitto:2
    restart: unless-stopped
    ports: ["1883:1883"]
    volumes:
      - ./mosquitto/config:/mosquitto/config    # mosquitto.conf + passwd (same content as above)
      - ./mosquitto/data:/mosquitto/data
  zigbee2mqtt:
    image: koenkk/zigbee2mqtt:latest
    restart: unless-stopped
    depends_on: [mosquitto]
    ports: ["8080:8080"]
    environment:
      - TZ=Europe/Berlin
    volumes:
      - ./z2m-data:/app/data                    # configuration.yaml, database.db, coordinator_backup.json
      - /run/udev:/run/udev:ro
    devices:                                    # omit for network coordinators
      - /dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_V2_XXXX-if00-port0:/dev/ttyACM0
```
- Broker on the other host → Alfred MQTT points there. Or keep Mosquitto on the Pi 2, drop the `mosquitto` service, set `mqtt.server: mqtt://<pi2-ip>:1883`.

#### Native install on the Pi 2 (stopgap, Node 22, until April 2027)

```sh
# Node 22 official armv7l build (NodeSource/apt may not offer armv7 for 22)
V=v22.23.5
curl -fsSLO https://nodejs.org/dist/$V/node-$V-linux-armv7l.tar.xz
sudo tar -xJf node-$V-linux-armv7l.tar.xz -C /usr/local --strip-components=1
node -v                              # v22.x
sudo apt install -y git make g++ gcc libsystemd-dev
sudo corepack enable                 # provides pnpm
sudo mkdir /opt/zigbee2mqtt && sudo chown -R ${USER}: /opt/zigbee2mqtt
git clone --depth 1 https://github.com/Koenkk/zigbee2mqtt.git /opt/zigbee2mqtt
cd /opt/zigbee2mqtt && pnpm install --frozen-lockfile    # slow on a Pi 2; native modules may compile
```

`/etc/systemd/system/zigbee2mqtt.service`:
```ini
[Unit]
Description=zigbee2mqtt
After=network.target mosquitto.service

[Service]
Environment=NODE_ENV=production
Type=notify
ExecStart=/usr/local/bin/node index.js
WorkingDirectory=/opt/zigbee2mqtt
StandardOutput=inherit
StandardError=inherit
WatchdogSec=10s
Restart=always
RestartSec=10s
User=pi

[Install]
WantedBy=multi-user.target
```
```sh
sudo systemctl enable --now zigbee2mqtt
```
- Caveats: deprecated platform; future Z2M releases requiring Node 24 will not install on armv7 from official binaries; Alfred + Z2M share 1 GB.

### Minimal Z2M `configuration.yaml`

```yaml
mqtt:
  base_topic: zigbee2mqtt
  server: mqtt://192.168.1.10:1883
  user: z2m
  password: '!secret.yaml password'     # or plain string
serial:
  port: /dev/serial/by-id/usb-…-if00-port0   # network coordinator: tcp://192.168.1.30:6638
  adapter: ember                             # ember | zstack | deconz
homeassistant:
  enabled: true                              # REQUIRED for Alfred entities
frontend:
  enabled: true
  port: 8080
  url: http://192.168.1.20:8080              # used for device links
availability:
  enabled: true                              # online/offline per device
advanced:
  last_seen: ISO_8601                        # Zigbee panel "last seen"
  network_key: GENERATE
  pan_id: GENERATE
  ext_pan_id: GENERATE
  channel: 15
```
- Back up `data/` (config + `database.db` + `coordinator_backup.json`) after first start: generated keys live there.

## 3. Connecting from Alfred

1. **MQTT**: Integrations → MQTT → host, port (1883), username, password; discovery on, prefix `homeassistant`.
2. **Zigbee2MQTT**: accept from **Discovered** inbox (appears when broker holds retained `<base>/bridge/info`), or Integrations → Zigbee2MQTT. Options:
   - `base_topic` (default `zigbee2mqtt`; empty = auto-detect via `+/bridge/info`)
   - `frontend_url` (e.g. `http://192.168.1.20:8080`; device links `{url}/#/device/{ieee}/info`)
   - `request_timeout` (s, default 10)

What appears:
- Bridge entities: `sensor.zigbee2mqtt_bridge_state` (online/offline), `sensor.zigbee2mqtt_coordinator` (type; attrs ieee_address, revision, channel, pan_id), `sensor.zigbee2mqtt_version` (attr commit), `switch.zigbee2mqtt_permit_join` (attrs `permit_join_end`, `ends_at`).
- Devices: manufacturer, model, firmware; entities from Z2M discovery (lights, switches, sensors, `update.*` …).

Zigbee panel (`#/zigbee`, admin):
- Bridge card: state, version, coordinator, channel/PAN, permit join toggle + countdown.
- Devices table: name, model/vendor, type (Router/EndDevice), LQI, battery, last seen, availability, interview state, update state.
- Per-device: rename, reconfigure, interview, OTA check/update, remove (force/block), open in Z2M frontend.
- Pairing dialog: opens permit join; live list of `device_joined` / `device_interview` / `device_announce` / `device_leave` events.
- Network map: Z2M raw map (`routes: false`), 30–60 s on real networks.

Pairing:
- Panel → Pair → device into pairing mode (factory reset) → wait for "interview successful" → rename.
- Join via a specific router: `permit_join` with `device`.

OTA:
- `update.<device>` entities; `update.install` or panel button. Progress in `update.progress`. Battery devices: wake device / be patient (can take hours).

Device triggers (from Z2M `device_automation` discovery; fire on `mqtt_device_trigger` event):
```yaml
alias: Hallway button toggles light
triggers:
  - platform: device
    domain: mqtt
    device_id: mqtt_zigbee2mqtt_0x00158d0001a2b3c4
    type: action
    subtype: single            # double, hold, … per device (panel lists `triggers`)
actions:
  - service: light.toggle
    target: { entity_id: light.hallway }
```
- Trigger discovery is published by Z2M only after the action fired once.

Services (`zigbee2mqtt.*`; wait for Z2M response, fail with Z2M's error; `device` = friendly name or IEEE):

| Service | Data |
|---|---|
| `permit_join` | `duration` 0–254 s (default 254; 0 closes), `device?` (router) |
| `rename` | `device`, `name`, `homeassistant_rename?` (default true) |
| `remove` | `device`, `force?`, `block?` |
| `reconfigure` / `interview` | `device` |
| `ota_check` / `ota_update` | `device` |
| `set_options` | `options` (bridge options) |
| `device_options` | `device`, `options` |
| `bind` / `unbind` | `from`, `to`, `clusters?`, `from_endpoint?`, `to_endpoint?` |
| `group_add` / `group_remove` | `group`, `id?` / `force?` |
| `group_add_member` / `group_remove_member` | `group`, `device`, `endpoint?` |
| `networkmap` | `routes?` |
| `health_check` / `restart` | – |

```yaml
actions:
  - service: zigbee2mqtt.permit_join
    data: { duration: 120 }
  - service: zigbee2mqtt.set_options
    data: { options: { advanced: { last_seen: ISO_8601 } } }
```

Troubleshooting:
- No entities → Z2M `homeassistant.enabled: false`, or Alfred MQTT discovery off / prefix ≠ `homeassistant`. Check `mosquitto_sub -t 'homeassistant/#' -v`.
- Entities `unavailable` → `availability` disabled in Z2M, or device really offline (battery, out of range).
- `bridge_state` offline → Z2M stopped/crashed, or Z2M and Alfred on different brokers/credentials.
- Integration finds nothing → `base_topic` mismatch (Z2M `mqtt.base_topic` vs Alfred option); clear option to auto-detect.
- Last seen empty → set `advanced.last_seen: ISO_8601`.
- Service timeouts → raise `request_timeout`; network map on big meshes is slow.
- Zigbee drops → USB extension cable, channel vs Wi-Fi, add mains-powered routers.

## 4. Migrating from ZHA

- Z2M cannot import ZHA's device database (`zigbee.db`, HA device registry). No official ZHA → Z2M path.
- One coordinator, one owner: stop/remove ZHA (and HA, if Alfred replaces it) before Z2M opens the stick.

Option A — re-pair everything (most reliable):
- Remove device in ZHA (or factory reset), permit join in Alfred, pair. Routers first (mains), then end devices.

Option B — keep the network (advanced, community procedure, results vary):
- Idea: Z2M reuses same network identity → devices stay joined. Needs same channel, PAN ID, extended PAN ID, network key (+ ideally same coordinator IEEE / same stick).
- Steps (from [Z2M discussion #24478](https://github.com/Koenkk/zigbee2mqtt/discussions/24478), 2024–2026, mostly EZSP/`ember` sticks):
  1. ZHA → Configure → download backup (JSON with `network_info`: channel, pan_id, extended_pan_id, network_key).
  2. Into Z2M `advanced`: `channel` as-is; `pan_id` as hex `0x…` or decimal; `network_key` = 16 bytes as decimal list; `ext_pan_id` = byte list **reversed** (ZHA/Z2M byte order differ; wrong order → Z2M logs "Extended PAN ID is reversed", devices silent).
  3. Start Z2M once (creates coordinator entry), stop it, append devices to `data/database.db` (one JSON line per device: `id`, `type`, `ieeeAddr` with `0x`, `nwkAddr` from ZHA's `zigbee.db`).
  4. Start Z2M, interview devices (routers first, ~3–4 at a time); wake battery devices manually.
- `coordinator_backup.json`: Z2M backup/restore exists only for `zstack` and `ember` ([Z2M FAQ](https://www.zigbee2mqtt.io/guide/faq/), [adapters](https://www.zigbee2mqtt.io/guide/adapters/)). Both use the open coordinator backup format, but per Z2M maintainer in #24478 ZHA's backup is not reliably importable as Z2M's `coordinator_backup.json`; don't rely on dropping it in. Not available for `deconz`.
- ZHA docs: backups/migration only within ZHA; nothing on export to Z2M ([ZHA docs](https://www.home-assistant.io/integrations/zha/)).

After either option:
- Entity ids / names change (Z2M naming) → update automations, dashboards, history mappings.
- Device triggers differ: ZHA `zha_event` / ZHA device triggers → Z2M `action` triggers (`domain: mqtt`, `type: action`, `subtype: …`).
- Quirk-specific features (ZHA quirks) ≠ Z2M converters; check each device on Z2M's supported-devices list.

## 5. Limits / honest notes

- No native Zigbee stack in Alfred; Z2M + broker are extra processes to run and update.
- Green Power, Touchlink, groups/bindings, OTA sources, converters: whatever Z2M supports, via Z2M (Alfred exposes bind/group services; Touchlink/Green Power only in Z2M frontend).
- Network map = Z2M raw map (nodes + links + LQI), no route analysis.
- Device triggers appear only after first use (Z2M publishes `device_automation` discovery on first action).
- armv7/Pi 2: Z2M deprecated on 32-bit, support ends April 2027; plan Z2M on 64-bit host.
- ZHA → Z2M without re-pairing: unofficial, may fail; budget for re-pairing.
- Last-seen / availability depend on Z2M options; Alfred shows `null` when off.
