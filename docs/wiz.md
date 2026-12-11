# WiZ

Domain `wiz` (HA `wiz` / pywizlight equivalent). WiZ (Signify / Philips WiZ) bulbs, light strips, smart plugs and ceiling fans over the local UDP API. No cloud, no WiZ account. Code: `crates/alfred/src/integrations/wiz/`.

## Setup

- Prerequisite: device set up once in the WiZ app (Wi-Fi joined). "Allow local communication" must stay on (WiZ app → Settings → Security; default on).
- Settings › Devices › Add › WiZ:
  - IP address (or `ip:port`) → device asked for `getSystemConfig` → entry created; MAC already configured → abort `already_configured`.
  - Empty address → one broadcast discovery (3 s) → pick list of new devices (name, IP, module); none → error on the form.
- One entry per device; title `WiZ <type> <last 6 MAC digits>`; options `host`, `mac` (stored at setup), `name`, `scan_interval` (s, default 15; editable in Options).
- `wiz.scan_network` service (assistant / automations) + `POST /api/integrations/wiz/scan`: same discovery, never periodic.
- Fixed IP recommended (DHCP reservation); MAC-based unique ids, so a new IP only needs `host` edited.

## Supported devices

| Type (module name part) | Entities |
|---|---|
| RGB (`…RGB…`, e.g. `ESP01_SHRGB1C_31`) | `light`: on/off, brightness, `color_temp` (range from `getModelConfig.cctRange`, else `getUserConfig` `extRange`/`whiteRange`, else 2200-6500 K), `rgb` (sent as RGBW: common part → white channel; `rgbw_color` accepted as is), effects = 32 scenes + Rhythm; `number` Effect speed (10-200) |
| Tunable white (`…TW…`) | `light`: brightness, `color_temp` (default 2700-6500 K), 14 white scenes; `number` Effect speed |
| Dimmable white (`…DW…` / other) | `light`: brightness, 8 scenes; `number` Effect speed |
| Smart plug (`…SOCKET…`) | `switch` (outlet); `sensor` Power (W) when the plug answers `getPower` (e.g. `ESP25_SOCKET_01`) |
| Fan (`…FANDIMS…`) | `light` (dimmable); `fan`: on/off, percentage (speed steps from `getModelConfig.fanSpeed`, default 6), preset `breeze`, direction forward/reverse |

- Device registry: manufacturer WiZ, model = `moduleName`, firmware = `fwVersion`, MAC identifier.
- Brightness: WiZ `dimming` 10-100 % (lower values are sent as 10).
- Effect names = WiZ app scene names (Ocean, Romance, Sunset, Party, Fireplace, Cozy, …, Steampunk, Rhythm); per-type lists as pywizlight.
- Energy (kWh): plugs report power only → add an Integration (Riemann sum) helper on the power sensor for the Energy page.

## Protocol notes

- JSON over UDP 38899, reply to the sender port: `getSystemConfig` (mac, moduleName, fwVersion), `getModelConfig` (cctRange, nowc, fanSpeed; newer firmware), `getUserConfig` (older firmware ranges), `getPilot` (state, dimming, temp / r g b c w / sceneId + speed, fanState/fanSpeed/fanMode/fanRevrs), `setPilot` (same fields), `getPower` (`power` in mW).
- WiZ drops packets: each request re-sent up to 5× (waits 0.3, 0.6, 0.9, 1.5, 2.1 s), replies matched by `method`; a device `error` (unknown method) fails at once.
- Push: hub sends `registration` (`phoneIp` = hub address toward the device, `register: true`) at start and every 20 s; devices push `syncPilot` to hub UDP **38900** (one shared listener, address reuse) → state updated at once. `firstBeat` (device rebooted) → immediate re-register. Port 38900 busy → polling only.
- Polling fallback: `getPilot` every `scan_interval` (skipped while pushes arrive within the interval); plugs with a meter also `getPower`. Failed poll → entities `unavailable` (one log line), back on the next reply / push.
- Discovery: `{"method":"registration","params":{"register":false,…}}` to the broadcast addresses, port 38899; replies `{"result":{"mac":…}}`, deduplicated by IP, then `getSystemConfig` per device for the name / model.
- Commands update state optimistically after `setPilot` success.
- Cost on a Pi 2: one UDP socket per device + one shared push socket; one tiny datagram per device per 15 s (less with pushes).

## Gradients / multi-colour

- No local per-segment or gradient command: the documented local API (`setPilot` / `getPilot`: `r g b c w`, `temp`, `sceneId`, `speed`, `dimming`, `ratio`; pywizlight / HA) sets one colour per device. WiZ gradient / "pixel" strips do their multi-colour looks via built-in scenes or the cloud app only.
- Instead: attribute `multicolor_effects` (RGB lights) = multi-colour scenes (Ocean, Romance, Sunset, Party, Fireplace, Forest, Pastel Colors, Spring, Summer, Fall, Deepdive, Jungle, Mojito, Club, Christmas, Halloween); light dialog shows them as "Multi-color scenes" shortcuts where Hue lights get the gradient editor; `light.turn_on` `effect` sets them (assistant guidance mentions it for moods).

## Not supported

- Firmware updates (fw version shown only), WiZ cloud features (schedules, rooms, groups), transitions / flash.
- Dual-head ratio (`ratio`) for dual-head lamps, RSSI sensor, WiZ motion sensors and WiZmote remotes (push sources other than `syncPilot` state ignored).
- Discovery inbox: WiZ has no mDNS/SSDP; use the flow's empty-address search or `wiz.scan_network`.
- Tests: fake WiZ devices on 127.0.0.1 only (`wiz/tests.rs`); discovery targets are injected, nothing is broadcast.
