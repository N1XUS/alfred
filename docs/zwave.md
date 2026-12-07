# Z-Wave (via zwave-js-server)

Alfred has no Z-Wave stack. It is a WebSocket client of **zwave-js-server** (same protocol HA's `zwave_js` uses).

```
Z-Wave devices ⇄ USB stick (700/800 series) ⇄ Z-Wave JS driver ⇄ zwave-js-server :3000 ⇄ Alfred (zwave_js integration)
```

What you get:
- Entities from command classes: switch, dimmer → light, multilevel → cover/fan, color → RGB(W) light, meter + multilevel sensor → sensor (device_class / unit / state_class), notification → binary_sensor, door lock, thermostat → climate, battery, barrier operator → garage cover, sound switch → siren.
- Central scene / scene activation → `zwave_js_value_notification` bus events; notification CC (entry control, …) → `zwave_js_notification`.
- Device per node: manufacturer, model (product label), firmware. Dead node → entities `unavailable`; asleep stays available.
- **Z-Wave panel** (Integrations → Z-Wave JS entry → network icon, `#/zwave/<entry_id>`): nodes table (status, security class, interview stage, firmware), add (S2 / S0 / no security + DSK PIN prompt), remove, rebuild routes, per-node config parameters, rename, ping, re-interview, remove failed node.

## 1. Run zwave-js-server

Pick one. Stick path: always `/dev/serial/by-id/usb-…`, never `/dev/ttyUSB0` / `ttyACM0`.

**A. Z-Wave JS UI (recommended; web UI + server, Docker image covers arm/v7)**
```sh
docker run -d --name zwave-js-ui --restart unless-stopped \
  -p 8091:8091 -p 3000:3000 \
  --device /dev/serial/by-id/usb-Zooz_800_Z-Wave_Stick_…-if00:/dev/zwave \
  -v $PWD/zwave-store:/usr/src/app/store \
  zwavejs/zwave-js-ui:latest
```
- Open `http://<host>:8091` → Settings → Z-Wave: serial port `/dev/zwave`, generate S0 + S2 keys (Unauthenticated / Authenticated / Access Control, Long Range), save.
- Settings → Home Assistant: **WS Server enabled**, port 3000. Disable MQTT gateway if unused.
- Do not include / exclude devices from both UIs at the same time; either works, Alfred follows the events.

**B. Standalone server (npm, no web UI)**
```sh
npm i -g @zwave-js/server          # Node 20+
cat > zwave.json <<'EOF'
{ "storage": { "cacheDir": "./zwave-cache" },
  "securityKeys": { "S0_Legacy": "<32 hex>", "S2_Unauthenticated": "<32 hex>",
                    "S2_Authenticated": "<32 hex>", "S2_AccessControl": "<32 hex>" } }
EOF
zwave-server /dev/serial/by-id/usb-…-if00 --config zwave.json     # listens on :3000
```
- Keys: `openssl rand -hex 16` each. **Back up keys + cache dir**: losing keys = re-include every secure device.
- Testing without a stick: `zwave-server --mock-driver` (empty fake network).

**Docker / USB passthrough notes**
- Container needs the device: `--device <by-id path>:/dev/zwave`; user in `dialout` group on bare metal.
- Proxmox/VM: pass the USB device (by vendor:product), not the bus port.
- Remote stick (ser2net / network Z-Wave bridge): `tcp://<ip>:<port>` as serial port works in Z-Wave JS.

## 2. Add the integration

- Integrations → Add → **Z-Wave JS** → URL `ws://<host>:3000` (default port 3000 if omitted).
- First setup connects, checks the schema, stores the home ID (later boots start even if the server is down). One entry per network.
- Auto-discovery: mDNS `_zwave-js-server._tcp` (Z-Wave JS UI ≥ 9 announces it) → proposed in **Discovered** inbox, URL prefilled, hidden once that home ID is configured.
- Schema negotiation: Alfred supports server schema 26–35, picks highest common. Older server → error "upgrade zwave-js-server".
- Disconnect → entities `unavailable`, reconnect with backoff 2 → 4 → … → 30 s (60 s after 20 failures), one warning per outage (no log spam).

## 3. Inclusion / exclusion

Panel → **Add device**:
- Strategy: *Default* (S2 if supported, S0 for locks without S2, else none), *S2* only, *S0* legacy, *No encryption*.
- S2 flow: device requests classes → tick classes to grant → (Authenticated / Access Control) enter 5-digit DSK PIN (underlined on label / QR sticker) → added; interview continues in background (entities appear when ready; battery devices: wake them up).
- "Added with lower security" warning shows zwave-js' reason (missing keys, timeout, user rejected).
- Closing the dialog cancels inclusion (`cancel_secure_bootstrap_s2` if at the PIN step).

Panel → **Remove device**: exclusion mode until a device leaves or dialog closes. Any controller can exclude any device (also resets foreign devices).

**Remove failed node**: only for `dead` nodes the controller also marks failed.

**Rebuild routes** (heal): whole network or per node; uses `rebuild_routes` commands on schema ≥ 32, `heal_*` on older.

Bus event `zwave_js_inclusion` `{entry_id, inclusion}` on every state change (UI refreshes on it).

## 4. Services

Target with `entity_id` / `device_id` (Alfred device) or `node_id` (+ `entry_id` if several networks).

| Service | Fields | Notes |
|---|---|---|
| `zwave_js.set_config_parameter` | `parameter` (number or label), `bitmask`?, `value` (number or state label) | validates min/max/states; asleep → queued |
| `zwave_js.refresh_value` | `refresh_all_values`? | polls primary value(s) of target entities |
| `zwave_js.ping` | — | returns `{node: responded}` |
| `zwave_js.set_value` | `command_class`, `property`, `property_key`?, `endpoint`?, `value`, `options`?, `wait_for_result`? | raw value write |
| `zwave_js.multicast_set_value` | same + `broadcast`? | ≥ 2 nodes of one network, or broadcast |
| `zwave_js.invoke_cc_api` | `command_class`, `method_name`, `parameters`[], `endpoint`? | e.g. `Configuration.set`, `Indicator.set` |

Admin REST (panel backend): `GET /api/zwave_js/<entry_id>`, `POST /api/zwave_js/<entry_id>/<action>` — actions `begin_inclusion {strategy}`, `stop_inclusion`, `grant_security_classes {security_classes, client_side_auth}`, `validate_dsk {pin}`, `provision_smart_start {qr}`, `begin_exclusion`, `stop_exclusion`, `heal_network`, `stop_heal_network`, `heal_node`, `remove_failed_node`, `refresh_node`, `ping_node`, `rename_node {name, location}`, `get_config`, `set_config {parameter, bitmask, value}`, `reconnect`.

## 5. Events (automations)

- `zwave_js_value_notification` — central scene / scene activation: `{domain, home_id, node_id, device_id, endpoint, command_class, command_class_name, label, property, property_name, property_key, property_key_name, value, value_raw}` (value = state label, e.g. `KeyPressed2x`).
- `zwave_js_notification` — notification CC / entry control: `{domain, home_id, node_id, device_id, endpoint, command_class}` + zwave-js event args (`type`, `event`, `label`, `event_label`, `parameters`, …).

## 6. Pi 2

- Alfred itself: fine (client only, few hundred KB extra).
- zwave-js-server on the Pi 2 (armv7, 1 GB): works with Node 20/22 for small networks (≲ 30 nodes); first interview slow, ~120–180 MB RSS. Bigger networks: run Z-Wave JS UI on another box and point Alfred to it.
- Use a powered USB hub if the stick browns out; keep it away from USB3 / Wi-Fi.

## 7. Limits / not yet

- Firmware OTA updates, SmartStart provisioning list UI (backend action exists), network graph, association editor, Long Range node table filter: use Z-Wave JS UI.
- Lock user codes: via `invoke_cc_api` (`User Code` CC) for now.
