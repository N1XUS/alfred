# Wi-Fi sensing

Rooms know when someone is there, from how people disturb Wi-Fi between a small ESP32 board and the router. Plus: Alfred guesses the room of devices that have no place yet, from signal strength. Code: `integrations/wifi_sensing/`.

## What you get

- Per room with a node: `binary_sensor.<area>_occupancy` (device class occupancy, `confidence`, `evidence`) and `sensor.<area>_motion_score` (0–100 %, 50 = threshold).
- 3D / plan home: small green person glyph on the room label while occupied (no extra rendering work).
- Heating: empty room during comfort time → eco after 20 min (bedrooms excluded; docs/heating.md "Room occupancy").
- Learning: occupancy entities are ordinary occupancy evidence for `binary_sensor.learned_*_occupied`, routines and suggestions.
- Placement proposals: "the Desk Thermometer is probably in Bedroom 2 (82 %) — put it there?" — nothing moves until you say yes.

## Setup in plain steps

1. Buy one ESP32 per room you want to sense (list below). Any USB phone charger powers it.
2. Install ESPHome (Home Assistant add-on, `pip install esphome`, or web.esphome.io) — ESPHome **2026.11 or newer**.
3. Copy the template below, change `name`, `area` and Wi-Fi; flash it over USB the first time.
4. Put the board in the room: 1–1.5 m high, not in a metal cabinet, not right next to the router. Signal between −40 and −70 dBm is ideal.
5. Add it to Alfred like any ESPHome device (Integrations → ESPHome, or it shows up under Discovered), leave **Detect movement in the room** on, pick the room. Alfred picks the node up within 30 s and uses its area as the room.
6. Ask Alfred: "calibrate the kitchen sensor". Leave the room empty and still (pets out, fans off) for 60 s. Done.
7. Optional: "is anyone in the kitchen, and why do you think so?"

Without calibration Alfred learns the empty-room level from quiet periods (works, a bit less sharp).

## Hardware

| Board | Notes |
|---|---|
| ESP32-C6 (e.g. Seeed XIAO ESP32-C6, ESP32-C6-DevKitC) | recommended by the ESPectre author for dedicated sensors; ESP-IDF only |
| ESP32-S3 (XIAO ESP32-S3, DevKitC) | good, more RAM |
| ESP32-C3 / classic ESP32 / S2 / C5 | supported by ESPectre |
| ESP8266 | **no** (no CSI) |

- 2.4 GHz Wi-Fi (5 GHz detection not characterised upstream).
- An existing ESPHome Bluetooth proxy can be the same board (also feeds placement), at the cost of some CPU.

## Firmware: ESPectre (chosen component)

- ESPHome component `espectre` by Francesco Pace — https://github.com/francescopace/espectre (GPLv3, releases monthly, v3.2.2 on 2026-11-25), built into ESPHome since 2026.10 — https://esphome.io/components/espectre/
- Why: maintained, in ESPHome core (no `external_components`), exposes a motion score + on-device motion, has its own calibration, ESP32/S2/S3/C3/C5/C6.
- Alternatives looked at: Espressif `esp-csi` / `esp_wifi_sensing` (ESP-IDF components, not ESPHome); older community `wifi_csi` external components (unmaintained). Not used.
- Side effects (upstream): Wi-Fi power save off, AMPDU off (slower OTA), one `espectre` per board. Detects **movement**, not still presence: someone asleep or reading without moving fades out after the hold time.

### Template: one node per room

- Ready-made for several boards, with or without a small screen: `firmware/esphome/presence.yaml`, docs/esp32-boards.md.

```yaml
# kitchen-csi.yaml — copy per room, change name / friendly_name / area
esphome:
  name: kitchen-csi
  friendly_name: Kitchen CSI Node
  area: Kitchen                    # becomes the room in Alfred

esp32:
  board: esp32-c6-devkitc-1        # or your board
  framework:
    type: esp-idf

wifi:
  ssid: !secret wifi_ssid
  password: !secret wifi_password
  power_save_mode: none

api:
  encryption:
    key: !secret api_key           # Alfred asks for it when adding the device
ota:
  - platform: esphome
logger:

espectre:
  traffic_generator_mode: ping     # pings the router ~100×/s to have packets to measure (default)
  evaluation_interval: 1s          # Alfred needs ~1 update/s; default 250ms = 4× more hub traffic
  # bssid: "AA:BB:CC:DD:EE:FF"     # mesh / several APs: pin to the strongest one

sensor:
  - platform: espectre
    movement:
      name: "Movement"             # → sensor.kitchen_csi_node_movement (Alfred finds "movement")

binary_sensor:
  - platform: espectre
    motion:
      name: "Motion"               # on-device decision; Alfred uses it as a second opinion

button:
  - platform: espectre
    name: "Recalibrate"            # Alfred presses it during "calibrate"
```

- Names matter only in that the score sensor must contain "movement"; otherwise "add node kitchen with sensor.xyz" in chat.
- Option names from the ESPHome docs page above; check them there if ESPHome rejects one (the component is young and renames happen).

### Other firmware (MQTT / JSON)

Any board that can publish to Alfred's MQTT broker:

- `alfred/csi/<node>` → `0.12` or `{"score": 0.12, "motion": true, "room": "Kitchen"}` (`score` | `movement` | `motion_score`; `motion` | `detected`; `room` = area name, first message only).
- `alfred/rssi/<receiver>` → `{"address": "A4:C1:38:..", "rssi": -61, "distance_m": 3.2}` or an array (subject: `address` / `mac` / `device` / `entity_id`; `distance_m` optional, RTT/FTM).
- Score scale is free: everything is relative to the node's own empty-room level.

## How presence is decided

- Per node: empty-room baseline (median + spread of the calibration, robust to one person peeking in); threshold = baseline + 4 × spread (min gap 0.03); off threshold halfway back (hysteresis); 2 readings in a row above = motion.
- Baseline follows slow drift (furniture, humidity) only while the room is believed empty (30 min time constant).
- Room = noisy-OR of evidence, each with a weight:

| Evidence | Weight |
|---|---|
| CSI motion lasting ≥ 4 s | +0.65 (uncalibrated × 0.85) |
| CSI motion shorter | +0.35 — a spike alone never flips a room |
| mmWave / occupancy sensor on | +0.95; clear > 5 min −0.6 |
| PIR motion on (fading over hold time) | +0.85; clear > 5 min −0.35 |
| Door opened/closed < 2 min | +0.3 fading |
| Media playing | +0.5 |
| Light/switch/cover switched by a person < 10 min | +0.6 fading |
| Power jump ≥ 30 W < 5 min | +0.35 fading |
| Everyone (person.*) away | −0.6 |

- Occupied at ≥ 55 %, empty below 30 % (in between: unchanged). Evidence fades over `hold_s` (120 s).
- `confidence` = how sure the current answer is; `wifi_sensing.presence` lists every piece of evidence for and against in words.

## Ask Alfred (AI / MCP tools)

All `wifi_sensing.*` services are agent tools automatically. Config ones are admin-only.

| Tool | Does |
|---|---|
| `list_nodes` | nodes, room, status, score vs. threshold, calibration, candidates, hints |
| `presence {room?}` | occupied rooms + confidence + "why" |
| `calibrate {node, seconds}` | guided calibration (ask the user to leave first); also presses the node's Recalibrate button |
| `set_room {node, room}` | which room a node senses |
| `update_node {node, name, enabled, threshold}` | rename / disable / manual threshold (null = adaptive) |
| `add_node` / `remove_node` | use other entities as a node / stop using one |
| `set_settings` | sensitivity, hold_s, min_delta, confirm_s, … , auto_adopt |
| `propose_placements` | room guesses for unplaced devices |
| `accept_placement {device, room?}` | apply one — **needs the user's confirmation** (in-app approval / elicitation / confirm token) |
| `reject_placement {device}` | never propose it again |
| `set_receiver {receiver, room}` | where a BLE proxy / AP is |
| `report_rssi {receiver, device, rssi, distance_m?}` | feed signal strengths from scripts |

Devices → Wi-Fi sensing: node list with live motion bar and one Calibrate button.

## Device auto-placement

- Receivers: CSI nodes, ESPHome Bluetooth proxies (located via their device's area / plan position), anything reported over MQTT / `report_rssi`; `set_receiver` for the rest.
- Subjects: devices whose Bluetooth address is a device identifier (BLE sensors), or any device/entity with reported RSSI.
- Guess, best available:
  - fingerprint: ≥ 3 devices with a known room share ≥ 2 receivers → 3 nearest signal patterns vote;
  - position: ≥ 2 receivers placed on the plan (same floor) → weighted centre → room on the plan; RTT distances replace RSSI weights when present;
  - nearest: room of the loudest receiver; confidence from the dB margin to the next room.
- Agreeing methods raise confidence. Proposals only; `accept_placement` sets the device area and puts its main entity in the room on the plan.

## Wi-Fi RTT / FTM (design notes, not built)

- 802.11mc fine timing measurement gives ~1–2 m distance when both AP and client support it (many Android phones, some ESP32-S2/S3/C3/C6 as initiator, few consumer APs as responder).
- Hook in place: `Obs.distance_m` (MQTT `distance_m`, `report_rssi distance_m`) — used as 1/d² weights in the position estimate, confidence 0.75 base.
- Next steps when hardware exists: ESP32 FTM initiator firmware publishing `alfred/rssi/<node>` with distances to phones/APs; trilateration with ≥ 3 ranged receivers per floor; person tracking (opt-in) from phones.

## Limits

- Commodity routers do not expose CSI: you need ESP32 nodes (or research hardware).
- No walls, no room shapes, no "map by Wi-Fi": the floor plan still comes from sketches / photos / scans (docs/house.md).
- Movement, not presence: a still person fades after `hold_s`; bedrooms are therefore excluded from the heating eco step unless you name an occupancy sensor (mmWave sees breathing) or give the room eco temperatures by time of day (`eco_blocks`, e.g. 20° at noon, 23° during sleep hours).
- Walls are transparent to Wi-Fi: a node can see motion next door. Calibrate, place the node inside the room away from shared walls, or lower sensitivity (`set_settings sensitivity 5`).
- Fans, curtains, pets and robot vacuums move too.
- RSSI placement is room-level at best (±3–5 m); a device between rooms gets a low-confidence guess.
- Build: cargo feature `wifi-sensing` (default on, ~410 KB on armv7). `--no-default-features --features embed-ui,wifi` drops it; heating's `occupancy_entity` setback still works with any occupancy sensor (mmWave).

## Demo

- Demo house: CSI nodes in Living + Kitchen, Corridor, Master bedroom, Bedroom 2, Bedroom 4 (placed on the plan), two simulated residents moving every few minutes, rare noise spikes (suppressed), occupancy shown on the 3D home.
- Two unplaced devices (Desk Thermometer upstairs, Plant Sensor in the living room) + simulated Bluetooth strengths → `propose_placements` suggests Bedroom 2 and Living + Kitchen.
