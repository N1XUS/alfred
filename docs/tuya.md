# Tuya (local)

Tuya / Smart Life Wi-Fi devices controlled over the LAN. Nothing talks to the cloud at runtime.

- Protocols: 3.1, 3.3, 3.4 (session key, HMAC-SHA256), 3.5 (6699 framing, AES-GCM). TCP 6668.
- One persistent connection per device. Heartbeat every 10 s. Reconnect with backoff (1 s → 60 s). Push updates become entity state. The device's entities go `unavailable` while it is disconnected.
- Offline or sleepy devices (battery TRVs) log one warning per outage, then retry quietly.
- Discovery: listens on UDP 6666 (3.1, plain), 6667 (3.3/3.4, AES-ECB), and 7000 (3.5, AES-GCM). It also broadcasts the 3.5 probe (cmd `0x25`) to 7000, every 5 s for the first minute and every 60 s after that. 3.5 devices only answer probes.
- Discovery fills in `ip` and `version` for devices that don't set them. Results show on the `sensor.tuya_discovered_devices` attributes and come back from `tuya.discover`.
- Single config entry (domain `tuya`).

## Local keys: one-time cloud import

Every device needs a `device_id` and a 16-character `local_key`. The key exists only in the Tuya cloud, and it changes whenever the device is re-paired.

1. Pair the device in the **Smart Life** (or Tuya Smart) app. Use 2.4 GHz Wi-Fi.
2. Create a cloud project at [iot.tuya.com](https://iot.tuya.com):
   - Cloud → Development → Create Cloud Project, "Smart Home" industry.
   - Pick the data center that matches your app account (e.g. Central Europe).
   - Make sure the authorized API services include *IoT Core*.
3. In the project, go to Devices → **Link App Account** → Add App Account. Scan the QR code with Smart Life (Me → scan icon). Automatic linking is fine.
4. Copy the project's **Access ID** and **Access Secret** from Overview.
5. In Alfred, go to Integrations → Tuya (local) and fill in:
   - `cloud_client_id` = Access ID
   - `cloud_client_secret` = Access Secret
   - `cloud_region` (`eu` = Central Europe, `eu-w`, `us`, `us-e`, `cn`, `in`, `sg`)

   Save. On setup Alfred:
   - signs a token request (HMAC-SHA256);
   - lists the linked account's devices: id, name, local_key, category, product_id, cloud ip, node_id, parent;
   - fetches each device's DP schema (`/v1.1/devices/{id}/specifications`);
   - stores all of it in the entry under `cloud_devices`.

   After that, everything runs locally.
6. After re-pairing a device, call `tuya.refresh_keys`. It re-imports, persists, and pushes new keys into running devices, which then reconnect. New devices need an entry reload.

Notes:
- `tuya.cloud_import` previews the import without storing it, merged with LAN discovery (ip, version).
- If account listing fails, set `cloud_device_id` to any one device id.
- Sub-devices have no own LAN socket and are not added as devices, but their records are kept (with `parent` / `node_id`). These include Zigbee/BLE children and IR "virtual remotes" (TV/AC).
- The cloud `ip` is your WAN address. It is stored as `cloud_ip` and never used.

## Device options

The `devices` field takes a JSON or YAML list. Entries override imported values by `device_id`. Devices in the list without a cloud match are added as-is.

```yaml
- device_id: bf0123456789abcdef
  local_key: "0123456789abcdef"
  ip: 192.168.1.50          # optional → discovery
  version: auto             # auto | 3.1 | 3.3 | 3.4 | 3.5
  name: Kitchen plug
  type: plug
  poll_interval: 60         # optional extra DP_QUERY (s)
```

Built-in types (Tuya category codes are accepted too). Use `null` for a DP that doesn't exist. Device-level keys override the first entity, e.g. `brightness_max: 255`.

| type | DPs |
|---|---|
| `switch` (kg) | 1 on/off |
| `plug` (cz, pc) | 1 + current 18/4 (mA), power 19/5 (W ×0.1), voltage 20/6 (V ×0.1); `energy: false` to drop the meters |
| `multi_switch` | 1..`gangs` |
| `light` (dj, dd) | 20 switch, 21 mode (white/colour/scene/music), 22 brightness 10–1000, 23 colour temp 0–1000, 24 HSV `HHHHSSSSVVVV` |
| `light_v1` | 1, 2, 3 brightness 25–255, 4 temp 0–255, 5 `rrggbb0hhhssvv` |
| `dimmer` (tgq) | 1 switch, 2 brightness 10–1000 |
| `cover` (cl) | 1 open/close/stop, 2 set position, 3 position; `invert_position`, `open_value`… |
| `climate` (wk, wkf, kt) | 1 switch, 2 target, 3 current, 4 mode; `temp_scale`, `current_temp_scale`, `hvac_modes`, `preset_modes`, `min_temp`, `max_temp` |
| `fan` (fs) | 1 switch, 3 speed 1–100 (`speed_min`/`speed_max` or `speed_levels`) |
| `ir` (wnykq) | remote entity + temperature dp 101 (×0.1 °C), humidity dp 102 (%); `ir_sensors: false` to drop them |
| `generic` | only `entities` |

### Mapping from the cloud schema

Imported devices are mapped from their cloud DP schema using Tuya's standard codes:
- `switch_led`, `work_mode`, `bright_value(_v2)`, `temp_value(_v2)`, `colour_data(_v2)`
- `temp_set`, `temp_current`, `mode`
- `control`, `percent_control`, `percent_state`
- `switch_1..n`, `cur_current`, `cur_power`, `cur_voltage`, `add_ele`, `battery_percentage`, `va_temperature`, `va_humidity`

Scale, min and max come from the schema. Remaining DPs become generic entities:
- writable boolean → switch
- read-only boolean → binary_sensor
- integer, and read-only enum → sensor

The schema is stored as `dp_schema`.

### Explicit entities

```yaml
entities:
  - {platform: sensor, dp: 25, name: Humidity, unit: "%", device_class: humidity, scale: 1}
  - {platform: binary_sensor, dp: 101, on_value: alarm, device_class: door}
  - {platform: switch, dp: 7, name: Child lock}
```

## Services

The usual entity services:
- `switch.*`, `light.turn_on` (`brightness`, `brightness_pct`, `color_temp_kelvin`, `hs_color`, `rgb_color`, `effect`)
- `cover.*`
- `climate.set_temperature`, `climate.set_hvac_mode`, `climate.set_preset_mode`
- `fan.set_percentage`

Plus:
- `tuya.set_dp` `{entity_id | device_id (tuya_<id>) | tuya_id, dp, value}` or `{…, dps: {"1": true}}`. Raw write.
- `tuya.discover` `{duration}`. Probes and lists LAN devices.
- `tuya.refresh_keys`, `tuya.cloud_import` (admin only: they handle local keys; cloud URL from `cloud_region`, never from call data).
- `tuya.list_ir_codes` `{entity_id?}`.

Entity attributes for UI widgets:
- **light**: `supported_color_modes`, `color_mode`, `min_color_temp_kelvin`, `max_color_temp_kelvin`, `effect_list`, `effect`, `brightness`, `hs_color`, `rgb_color`
- **climate**: `hvac_modes`, `preset_modes`, `preset_mode`, `min_temp`, `max_temp`, `target_temp_step`, `temperature`, `current_temperature`, `tuya_mode`
- **fan**: `percentage`, `percentage_step`
- **cover**: `current_position`

TRV weekly schedules are not mapped. Their DP format is vendor-specific raw data and was not verifiable.

## IR blasters (S06 / S08, category `wnykq`)

DP layouts follow tinytuya `Contrib/IRRemoteControlDevice.py`. The S06 uses the legacy layout (confirmed by the tuya-local `ir_remote_sensors` config).

- **legacy**: dp 201 takes a JSON string.
  - Send: `{"control":"send_ir","head":"","key1":"1<base64>","type":0}`.
  - Learn: `{"control":"study"}`, then the code arrives on dp 202. End with `{"control":"study_exit"}`.
- **new**:
  - dp 1 mode: `send_ir`, `study`, `study_exit`, `study_key`.
  - Learned code arrives on dp 2.
  - Raw send: `{"1":"study_key","7":"<base64>","13":0}`.

The layout is detected from the first status query (dp 201 present → legacy, dp 1 → new). Override with `ir_layout: legacy|new` on the device.

```yaml
# learn (press the button within `timeout` s; a notification prompts you)
service: remote.learn_command
target: {entity_id: remote.smart_ir}
data: {device: tv, command: [power, volume_up], timeout: 30}

service: remote.send_command
target: {entity_id: remote.smart_ir}
data: {device: tv, command: power, num_repeats: 1, delay_secs: 0.4}

# raw codes: Tuya base64, Pronto hex (0000 …, ~38 kHz), or µs timings
data: {command: "b64:KCOUETAC"}
data: {command: "pronto:0000 006D 0002 0000 0157 00AC 0015 0016"}
data: {command: "raw:9000,4500,560"}
```

- Learned codes are stored per blaster in hub storage (`tuya/ir_codes/<device_id>`) as `{device: {command: code}}`.
- List them with `tuya.list_ir_codes`. Remove them with `remote.delete_command` (omit `command` to drop a whole device).
- Cloud virtual remotes' key codes are not imported. Learn them locally instead.
