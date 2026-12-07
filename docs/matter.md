# Matter (via python-matter-server)

Alfred has no Matter SDK. It is a WebSocket client of **python-matter-server** (Open Home Foundation; same server HA uses). The server owns the fabric, credentials and Bluetooth.

```
Wi-Fi / Ethernet / Thread devices ⇄ (Thread border router) ⇄ IPv6 LAN ⇄ python-matter-server :5580 ⇄ Alfred (matter integration)
```

What you get:
- Entities from clusters: On/Off → light / switch (plug = outlet), Level + Color Control → dimmable / color-temp / HS / XY light, Window Covering → cover, Door Lock → lock, Thermostat → climate, Fan Control → fan, Boolean State → binary_sensor (contact / leak / freeze / rain), Occupancy → motion, Temperature / Humidity / Illuminance / Pressure / Flow, Electrical Power (W, V, A) + Energy (kWh) measurement, Power Source battery %.
- Bridges (Aggregator, e.g. SwitchBot / Aqara hubs): one Alfred device per bridged endpoint, reachable flag → availability.
- Generic Switch (buttons) events → `matter_event` bus events.
- Device per node: vendor, product, firmware, serial. Node `available: false` → entities `unavailable`.
- **Matter panel** (Integrations → Matter entry → network icon, `#/matter/<entry_id>`): fabric + server info, Thread networks (name, channel, PAN, ext PAN, device / router counts), node table (online, network type, Thread role), **Add Matter device** (paste code or read QR from a photo), **Share** (opens commissioning window → QR + manual code), re-interview, ping, remove.

## 1. Run python-matter-server

**Docker (amd64 / arm64 only)**
```sh
docker run -d --name matter-server --restart unless-stopped \
  --network host \
  --security-opt apparmor=unconfined \
  -v $PWD/matter-data:/data \
  -v /run/dbus:/run/dbus:ro \
  ghcr.io/home-assistant-libs/python-matter-server:stable \
  --storage-path /data --paa-root-cert-dir /data/credentials --bluetooth-adapter 0
```
- `--network host` is **required**: Matter uses IPv6 link-local + mDNS; bridged Docker networking breaks discovery and commissioning.
- `--bluetooth-adapter 0` + `/run/dbus` only if this host has Bluetooth and you want to commission factory-new devices directly. Omit both otherwise.
- **Back up `/data`**: holds fabric credentials + node storage. Lose it = re-commission everything.

**pip (any Linux with Python 3.12+)**
```sh
pip install "python-matter-server[server]"
matter-server --storage-path ~/.matter_server --port 5580
```

**Network requirements**
- IPv6 enabled on host + LAN (link-local is enough). No multicast filtering / IGMP snooping that drops mDNS (`ff02::fb`) between server and devices.
- Same L2 segment as the devices (no VLAN split without mDNS reflector + IPv6 routing).
- Thread devices: need a Thread border router on the LAN (Apple TV / HomePod, Google Nest Hub, OTBR, SLZB-MR, …) advertising routes (RA / RIO). Host must accept them: `sysctl net.ipv6.conf.<if>.accept_ra=2`, `accept_ra_rt_info_max_plen=64`.

## 2. Add the integration

- Integrations → Add → **Matter** → URL `ws://<host>:5580/ws` (port 5580 and `/ws` added if omitted).
- First setup connects, checks schema (server schema ≥ 5), stores the compressed fabric id.
- **No auto-discovery**: python-matter-server does not announce itself over mDNS (the `_matter._tcp` / `_matterc._udp` records are devices, not the server). Enter the URL manually.
- Disconnect → entities `unavailable`, reconnect with backoff 2 → 4 → … → 30 s (60 s after 20 failures), one warning per outage.

## 3. Add a device

Panel → **Add Matter device**:
- Paste the QR payload (`MT:…`) or 11/21-digit manual code (dashes OK), or **QR photo**: decodes the QR from an image (browser `BarcodeDetector`: Chrome / Edge / Android, Safari 17+; else type the digits).
- **Already in another ecosystem** (default, *network only*): in Apple Home / Google Home / SmartThings use *Turn on pairing mode* / *Linked Matter apps & services* → *Share*, paste the code within the window (≈ 3–15 min).
- **Factory-new device**: toggle *pair over Bluetooth* (enabled only when the server has a Bluetooth adapter). Wi-Fi devices need `set_wifi_credentials`, Thread devices need `set_thread_dataset` first (REST actions below; Thread dataset = hex TLVs from your border router, e.g. `ot-ctl dataset active -x`).
- Commissioning takes up to 2 min (Alfred waits up to 5 min).

**Share** a device with another controller: node menu → *Share with another controller* → QR + manual code (window open ~3 min).

**Remove**: removes Alfred's fabric from the device and deletes its entities; other fabrics keep working.

## 4. Services / REST

| Service | Fields | Notes |
|---|---|---|
| `matter.device_command` | `entity_id` or `node_id`, `endpoint_id`?, `cluster_id`, `command_name`, `payload`?, `timed_request_timeout_ms`? | raw cluster command (CHIP SDK names, e.g. `Toggle`, `MoveToLevel`) |

Admin REST (panel backend): `GET /api/matter/<entry_id>`, `POST /api/matter/<entry_id>/<action>` — `commission {code, network_only}`, `commission_on_network {pin, ip_addr?}`, `open_commissioning_window {node_id}`, `remove_node`, `interview_node`, `ping_node`, `set_wifi_credentials {ssid, credentials}`, `set_thread_dataset {dataset}`, `reconnect`.

## 5. Events (automations)

`matter_event` — every node event: `{domain, node_id, device_id, endpoint_id, cluster_id, event_id, event_type, event_number, data}`.
- Generic Switch cluster (0x003B): `event_type` = `switch_latched`, `initial_press`, `long_press`, `short_release`, `long_release`, `multi_press_ongoing`, `multi_press_complete` (`data.totalNumberOfPressesCounted` for multi-press).

## 6. Pi 2

- Alfred itself: fine (client only).
- python-matter-server: **not on Pi 2** — no armv7 image, CHIP SDK wheels are amd64 / arm64 only, and it wants ≥ 1 GB free RAM during commissioning. Run it on a Pi 4/5, NUC, NAS or VM (64-bit) on the same LAN; point Alfred at it.

## 7. Limits / not yet

- No OTA firmware updates, no ICD (LIT) check-in config, no Matter binding / ACL editor.
- Thread: info only (from nodes' Thread Network Diagnostics); no border-router management.
- Unknown clusters are ignored; use `matter.device_command` for raw control.
