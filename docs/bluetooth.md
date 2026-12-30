# Bluetooth LE

Passive BLE sensors (HA `bluetooth` stack equivalent). Code: `crates/alfred/src/bluetooth/`, ESPHome proxy: `crates/alfred/src/integrations/esphome/ble_proxy.rs`, UI: diagnostic panel under Devices → Bluetooth (`#/bluetooth`, admin); no other BLE UI — devices are added and bindkeys entered via the config flow (bindkey is a `format: password` field, redacted in API reads).

## Architecture

- **Scanners** push advertisements into the per-hub manager (`bluetooth::manager(hub)`):
  - local adapter `hciN` (integration `bluetooth`, Linux only)
  - ESPHome Bluetooth proxies (any `esphome` entry whose firmware has `bluetooth_proxy:`; no extra config)
- **Device table**: dedupe by address; per-source RSSI + last seen; preferred source switches when it is stale (60 s) or another source is ≥ 16 dB louder; only the preferred source's packets are dispatched (a device heard by 3 proxies is parsed once); devices silent 15 min are dropped; last 20 packets kept for the panel.
- **Matchers** (`BluetoothMatcher`, HA manifest style): `local_name` (trailing `*` = prefix), `manufacturer_id` + `manufacturer_data_start`, `service_uuid`, `service_data_uuid`, `connectable`; all given fields must match. Built-ins declare them in `Integration::discovery().bluetooth`; plugin manifests may too (`discovery.bluetooth: [{service_data_uuid: "fcd2"}]`).
- **Discovery**: matches land in the "Discovered" inbox (source `bluetooth`, unique id = address, `properties.encrypted = "yes"` when a bindkey is needed). Built-in parsers also have to recognise the payload (filters out non-sensor Xiaomi/Apple frames). Nothing is set up automatically.
- **Device integrations**: one config entry per device (`address`, `name`, `bindkey`); iBeacon: one entry for all beacons. Entities appear when a value first shows up; rssi sensor (diagnostic) for each device; devices silent 15 min → unavailable (trigger-based BTHome devices exempt); iBeacons silent 3 min → `not_home`.

## Integrations / supported devices

| Domain | Devices | Notes |
|---|---|---|
| `bthome` | BTHome v2: Shelly BLU (button, door/window, motion, H&T), pvvx/ATC firmware in BTHome mode, DIY | full object-id table (sensors, binary sensors, button/dimmer/command events, text/raw/timestamp, firmware), AES-CCM bindkey, packet-id dedupe, multi-instance keys (`temperature_1`, `button_2`) |
| `xiaomi_ble` | MiBeacon v2–v5: LYWSD03MMC (stock, encrypted), LYWSDCGQ, LYWSD02MMC, MHO-C401, CGG1, XMWSDJ04MMC, MJWSD05/06MMC, HHCCJCY01 Flower Care, RTCGQ02LM motion, MCCGQ02HL door, YLKG07YL dimmer; ATC1441 / pvvx custom format (service 0x181A), plain + encrypted | v4/v5 16-byte bindkey (tag verified); legacy v2/v3 12-byte bindkey (no tag; validated by object parsing) |
| `govee_ble` | H5072, H5074, H5075, H5100, H5101, H5102 (and other 0x0001 packed models: H5103/H5104/H5105/H5174/H5177/GV5179), H5179 | out-of-range / error-flagged readings dropped, battery kept |
| `switchbot` | Meter, Meter Plus, Outdoor Meter, Contact, Motion; Bot / Curtain / Curtain 3 state (read-only) | encrypted models not supported |
| `ibeacon` | any iBeacon | per `uuid_major_minor`: `device_tracker` (home / not_home), estimated distance, power, uuid/major/minor; Tilt hydrometer UUIDs ignored |
| `inkbird` | IBS-TH / IBS-TH2 (`sps` / `tps`) | |
| `thermobeacon` | ThermoBeacon / Brifit | |

Entities: `sensor.*` with `device_class`, `unit_of_measurement`, `state_class: measurement` (`total_increasing` for energy/gas/water); battery/voltage/rssi are `entity_category: diagnostic`; `binary_sensor.*` with device classes.

### Buttons / events

- No `event` entity domain in Alfred: button / dimmer events are bus events `bluetooth_device_event`, data `{device_id, address, domain, type, subtype, …extras}` (e.g. `type: button_2`, `subtype: long_press`; dimmer: `steps`).
- Device trigger (same pattern as MQTT device triggers):

```yaml
trigger:
  platform: device
  domain: bthome          # or xiaomi_ble, switchbot, …
  device_id: bthome_3c2ef5b10001
  type: button            # button, button_1…, dimmer, command
  subtype: press          # press, double_press, triple_press, long_press, hold_press, rotate_left, …
```

### Active connections (GATT)

Not implemented: every device above works from advertisements alone. SwitchBot Bot / Curtain *control* would need GATT writes through a proxy connection slot (proxy slot counts are already tracked and shown) — they are read-only here.

## Local adapter (Linux)

Design: kernel **Bluetooth management API** on an `AF_BLUETOOTH` / `HCI_CHANNEL_CONTROL` raw socket (`libc` only, no new crates).

- Why not BlueZ D-Bus (`zbus`): +~1 MB on the armv7 musl binary (zbus + zvariant + async-io stack) and needs a D-Bus system bus + bluetoothd; the mgmt socket is the same kernel interface bluetoothd uses, so the result is identical for scanning.
- Why not raw HCI (`HCI_CHANNEL_USER`): exclusive — the adapter must be down for BlueZ; `HCI_CHANNEL_RAW` scanning fights bluetoothd's state machine.
- mgmt: coexists with bluetoothd (Device Found events go to every trusted control socket, whoever scans), works without it; needs `CAP_NET_ADMIN`.
- Passive: Add Advertisement Patterns Monitor (kernel ≥ 5.10; same thing BlueZ's AdvertisementMonitor API wraps) with patterns generated from the built-in matchers (service data 0xFCD2/0xFE95/0x181A/0xFD3D…, manufacturer ids, names) → truly passive scan, filtered in the kernel/controller.
- Active fallback (`mode: auto` when monitors are unsupported, or `mode: active`): LE Start Discovery, restarted when the kernel ends it; `Busy` (bluetoothd already discovering) → just listen.
- Powers the controller / enables LE when needed; removes its monitor / stops discovery on unload.
- macOS / others: scanner `hci0` in state `unsupported` (CoreBluetooth out of scope).

The installed service does not grant `CAP_NET_ADMIN` (it would also let the hub change the network setup), so a local adapter reports "needs the CAP_NET_ADMIN capability" instead of scanning; an ESPHome proxy needs nothing. To allow it on one hub, a drop-in (kept across updates; the update helper only replaces `alfred.service` itself):

```bash
sudo systemctl edit alfred   # then add:
```

```ini
[Service]
AmbientCapabilities=CAP_NET_ADMIN
CapabilityBoundingSet=CAP_NET_ADMIN
```

Without the capability the kernel opens the management socket read-only: controller info works, scanning is refused (status `0x14`), and the scanner stops with that message instead of retrying.

## Raspberry Pi 2: USB dongles

Pi 2 has no onboard Bluetooth. Prefer an ESPHome proxy (better range, offloads the Pi); a dongle is fine for a few nearby sensors.

- Kernel/BlueZ: Raspberry Pi OS Bookworm (kernel 6.x, BlueZ 5.66+) or Alpine 3.18+; passive monitor needs kernel ≥ 5.10. BlueZ is optional for Alfred (kernel only), but keep `bluetoothd` if other software uses BT.
- **Realtek RTL8761B/BU (BT 5.0)** — recommended (e.g. ASUS USB-BT500, TP-Link UB500): good range, reliable; needs `rtl_bt/rtl8761bu_fw.bin` (`firmware-realtek` / `linux-firmware-rtl_bt`).
- **CSR8510 A10 (BT 4.0)** — cheap, works, but clones are flaky (fake CSR: scan stops, `hci0: command tx timeout`); OK for passive scanning only.
- **Broadcom BCM20702 (BT 4.0)** — works (needs `brcm/BCM20702A1-*.hcd` patch firmware), slower to recover from errors.
- Avoid: Intel combo cards, very old BT 2.x dongles (no LE), "Bluetooth 5.3" no-name dongles with unknown chips (often Barrot BR8651: unsupported in Linux < 6.x).
- Use a short USB extension cable: the Pi's own USB/Wi-Fi noise and 2.4 GHz interference cut range.
- Check: `ls /sys/class/bluetooth` → `hci0`; `rfkill unblock bluetooth` if soft-blocked; `btmgmt info`.

## ESPHome Bluetooth proxy

ESP32 (not ESP8266). Minimal YAML (active connections not needed by Alfred; scanning passive saves battery of sensors that answer scan requests):

```yaml
esphome:
  name: ble-proxy-livingroom
  friendly_name: Living room proxy

esp32:
  board: esp32dev
  framework:
    type: esp-idf

wifi:
  ssid: !secret wifi_ssid
  password: !secret wifi_password

api:
  encryption:
    key: !secret api_key

logger:
ota:
  - platform: esphome

esp32_ble_tracker:
  scan_parameters:
    active: false      # passive; set true for devices that only send data in scan responses

bluetooth_proxy:
  active: false        # Alfred makes no GATT connections
```

- Add the device in Integrations → ESPHome (host, encryption key) and leave **Extend Bluetooth range** on; later: the board's device page → What it does. Proxies announce `bluetooth_proxy_feature_flags`; Alfred subscribes to raw advertisements when supported (`raw_advertisements`), else decoded ones.
- The panel shows each proxy: state, mode, advertisement count, devices heard, connection slots (if `active: true`), features.

## Encrypted devices: bindkeys

- **Xiaomi stock firmware** (LYWSD03MMC, MHO-C401, MJWSD05MMC, door/motion sensors): bindkey is generated at pairing with Mi Home.
  - Xiaomi-cloud-tokens-extractor (`PiotrMachowski/Xiaomi-cloud-tokens-extractor`): log in with the Mi Home account → prints `BLE KEY` (32 hex) per device.
  - Or the pvvx TelinkMiFlasher web page ("Do Activation" registers the device and shows the new bindkey; this un-pairs it from Mi Home).
  - Legacy v2/v3 devices (e.g. YLKG07YL dimmer) use a 24-hex-char key.
- **Flash pvvx custom firmware** (LYWSD03MMC, MHO-C401, CGG1 …, no soldering): open `https://pvvx.github.io/ATC_MiThermometer/TelinkMiFlasher.html` in Chrome/Edge (Web Bluetooth) → Connect → Do Activation (optional, keeps a backup key) → select `ATC_vXX.bin` → Start Flashing. Then in the settings set advertising type **BTHome v2** (recommended → `bthome` integration) or **Custom (pvvx)** / **ATC1441** (→ `xiaomi_ble`). Optional AES encryption: set a bindkey there and enter the same key in Alfred.
- **BTHome devices** (Shelly BLU): encryption key in the Shelly app (device → settings → encryption), 32 hex.
- Enter the bindkey in the config flow ("Bindkey" field, shown with a notice for devices discovered as encrypted). Wrong key → warning in the log, no entities update.

## API

- `GET /api/bluetooth` — `{scanners: [...], devices: [...]}` (admin)
- `GET /api/bluetooth/devices/{address}` — device + `history` (last 20 advertisements, raw hex)

See docs/api.md conventions (admin token).

## Limits

- No GATT / active connections (no SwitchBot Bot/Curtain control, no Xiaomi/Govee historical data downloads).
- ESPHome proxies with API ≥ 1.15 report proxy features in DeviceCapabilitiesResponse as well; Alfred reads the (still sent) DeviceInfo fields.
- Local adapter needs Linux + `CAP_NET_ADMIN`; no CoreBluetooth (macOS) / WinRT.
