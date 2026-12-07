# Smart TVs: LG webOS (`webostv`) and Samsung Tizen (`samsungtv`)

Local control only. No cloud involved (SmartThings is out of scope).

- Code:
  - `crates/alfred/src/integrations/webostv/`: `ssap.rs` (framing + state), `client.rs` (connection), `mod.rs`
  - `crates/alfred/src/integrations/samsungtv/`: `proto.rs`, `mod.rs`
  - `crates/alfred/src/integrations/tvcommon.rs`: TLS that accepts self-signed certs, backoff, ARP, persisting options
- Entities per TV:
  - `media_player.<name>` (`device_class: tv`)
  - `remote.<name>_remote` (`layout: "tv"`, which makes the UI draw a D-pad)
- Secrets (`client_key`, `token`):
  - schema `format: password`, so they are redacted for non-admins
  - never logged; WS URLs that carry a token are never logged either
- Unreachable TV:
  - state is `off`, not `unavailable`
  - one info log per outage, debug after that
  - reconnect backoff 2 s → 30 s
  - `turn_on` (WOL) triggers an immediate reconnect

## Pairing (UI)

1. Turn the TV on. Connect it to the same LAN.
   - LG: Settings → General → Devices → TV Management / External Devices → enable "LG Connect Apps" / "Turn on via Wi-Fi" (needed for WOL).
   - Samsung: Settings → General → External Device Manager → Device Connection Manager → Access notification = "First time only".
2. Open Alfred → Integrations, then either:
   - "Discovered": click the TV (SSDP / AirPlay mDNS), or
   - "LG webOS TV" / "Samsung Smart TV" → Set up, and enter the host IP.
3. Press **Add**. Setup blocks for up to 60 s while the TV shows its prompt. A UI notification also says to accept it.
   - LG: "Allow Alfred / LG Remote App to connect?" → Accept.
   - Samsung: "Allow Alfred?" → Allow.
4. On success the entry stores:
   - LG: `client_key`, plus `mac` learned from the TV (connection info → `device_id` → ARP)
   - Samsung: `token` (2016+ token-auth TVs), `paired: true`, `mac` (REST `wifiMac` → ARP)
5. Failure messages:
   - "cannot reach …": the TV is off or the IP is wrong.
   - "pairing rejected on the TV": the prompt was denied.
   - "pairing timed out": no answer within 60 s.

   After a failure the entry stays `failed`. Edit it and Save to retry.
6. To re-pair:
   - LG: clear `client_key`.
   - Samsung: clear `token` and untick `paired`.
   - Then Save.
7. API equivalent:

   ```
   POST /api/integrations/webostv/entries {"title":"LG TV","options":{"host":"192.168.31.x"}}
   ```

   Use `samsungtv` for Samsung. Admin only. The request returns once pairing is done.

## LG webOS (SSAP)

- Transport:
  - `wss://host:3001` (self-signed), falling back to `ws://host:3000`
  - `register` with the standard LG Remote App manifest (`signed` + permissions + signature) and `client-key`
  - a `pairingType: PROMPT` response means a prompt is on screen; `registered` carries the key
  - a TV that asks to pair again with a stored key: logs a warning, waits 60 s, and stores the new key
- Subscriptions:
  - power state (`Active`, `Screen Off` = on; `Active Standby`, `Suspend`, `Power Off` = off)
  - foreground app
  - `audio/getVolume` (`volumeStatus` or legacy `volume` / `muted`)
  - sound output
  - launch points (apps)
  - external inputs
  - channel list
  - current channel, only while on `com.webos.app.livetv`
- media_player:
  - `turn_on`: `turnOnScreen` if the screen is off, else WOL to `mac`, using `broadcast_address`
  - `turn_off`: `system/turnOff`
  - volume: `volume_set` / `volume_up` / `volume_down` / `volume_mute`
  - `select_source`: inputs via `tv/switchInput`; apps via `system.launcher/launch`
  - `select_sound_mode`: sound output
  - play / pause / stop via `media.controls/*`
  - next / previous: `channelUp` / `Down` on Live TV, else fastForward / rewind
  - `play_media` types:
    - `channel`: id, number or name
    - `app`: id, optional `extra` params
    - `url`: opens the browser
- Attributes:
  - `source_list` (inputs, then apps), `input_list`, `app_list` [{id, name}]
  - `sound_output`, `sound_mode_list`
  - `channel` {id, number, name}, `media_title`, `app_id`, `power_state`, `mac`
- remote:
  - `send_command` (`command` str|list, `num_repeats`, `delay_secs` default 0.4) through the pointer input socket (`getPointerInputSocket`, `type:button`)
  - names: UP/DOWN/LEFT/RIGHT/ENTER/BACK/EXIT/HOME/MENU/QMENU/INFO/GUIDE/LIST/RED/GREEN/YELLOW/BLUE/0-9/VOLUMEUP/VOLUMEDOWN/MUTE/CHANNELUP/CHANNELDOWN/PLAY/PAUSE/STOP/REWIND/FASTFORWARD/…
  - aliases: `ok`, `back`, `volume_up`, `channel_down`, `KEY_*`
- Services (target = TV media_player or remote):
  - `webostv.command`: `command` (SSAP uri; `ssap://` optional, `luna://` allowed), `payload`. Returns the TV's response payload.
  - `webostv.button`: `button`
  - `webostv.select_sound_output`: `sound_output` (`tv_speaker`, `external_arc`, `external_optical`, `bt_soundbar`, `headphone`, …)
  - `webostv.notify`: `message`, optional `data.iconData` / `iconExtension`. Shows a toast.

## Samsung Tizen

- REST: `GET http://host:8001/api/v2/`, polled every 10 s.
  - fields: `PowerState` (`on` / `standby`), `wifiMac`, `modelName`, `name`, `duid`, `TokenAuthSupport`
  - unreachable or `standby` = off; no `PowerState` (older TVs) + reachable = on
- Remote channel: `wss://host:8002/api/v2/channels/samsung.remote.control?name=QWxmcmVk&token=…`
  - falls back to `ws://host:8001` (non-token TVs try 8001 first)
  - waits for `ms.channel.connect`, which carries the token on 2016+ TVs
  - `ms.channel.unauthorized` = rejected
  - opened while the TV is on
  - after a refusal or unanswered prompt: no retry for 10 min (avoids nagging prompts)
- Keys: `ms.remote.control` with `Cmd` `Click`; hold = `Press` / `Release`.
- Apps:
  - list: `ed.installedApp.get`
  - launch: `ed.apps.launch` (app_type 2 → `DEEP_LINK`, else `NATIVE_LAUNCH`); fallback REST `POST /api/v2/applications/<id>`
  - foreground app = REST `GET /api/v2/applications/<last launched>` (`visible`)
- Volume:
  - steps: KEY_VOLUP / KEY_VOLDOWN; mute: KEY_MUTE
  - absolute volume + mute state through UPnP RenderingControl (`http://host:9197/dmr` → `controlURL`, SOAP `GetVolume` / `SetVolume` / `GetMute` / `SetMute`), only if the TV answers there
  - `VOLUME_SET` is advertised only with UPnP
- media_player:
  - `turn_on`: WOL (no-op if on)
  - `turn_off`: KEY_POWER, sent **only when known on** (it toggles)
  - `select_source`: `TV` / `HDMI` / `HDMI1-4` → KEY_TV / KEY_HDMI*; app names → launch
  - play / pause / stop: KEY_PLAY / PAUSE / STOP
  - next / previous: KEY_CHUP / KEY_CHDOWN (like HA)
  - `play_media` types: `channel` (digits + ENTER), `app`, `send_key`
- remote:
  - `send_command` takes any `KEY_*` (or aliases such as `up`, `ok`, `back`, `volume_up`, `blue` → KEY_CYAN)
  - `num_repeats`, `delay_secs`, `hold_secs` (press / release)
  - KEY_POWER is refused while off
- Services:
  - `samsungtv.send_key`: `key`
  - `samsungtv.launch_app`: `app` (id or name)

## Discovery

`Integration::discovery()` matchers:

- LG:
  - SSDP ST `urn:lge-com:service:webos-second-screen:1`
    - with the description fetched: manufacturer "LG Electronics" (title from friendlyName)
    - fallback: ST only
  - mDNS `_airplay._tcp` with TXT `manufacturer=LG Electronics|LG` (prefills `mac` from `deviceid`)
- Samsung:
  - SSDP ST `urn:samsung.com:device:RemoteControlReceiver:1` (+ manufacturer "Samsung")
  - mDNS `_airplay._tcp` with TXT `manufacturer=Samsung|Samsung Electronics`
- Unique id:
  - SSDP: UUID; mDNS: AirPlay `deviceid` (MAC)
  - prefill `host` (+ `device_uuid`)
  - once the host is configured, the TV disappears from the inbox

## Options

| key | LG | Samsung | notes |
|---|---|---|---|
| `host` | ✓ | ✓ | required |
| `name` | ✓ | ✓ | default = entry title |
| `mac` | ✓ | ✓ | WOL; learned at pairing, user value wins |
| `broadcast_address` | ✓ | ✓ | default 255.255.255.255 |
| `client_key` | ✓ | | secret, set by pairing |
| `token` / `paired` | | ✓ | secret / flag, set by pairing |

## UI

- `media_player.full` widget and entity detail:
  - Input select (`input_list`) and App select (`app_list`)
  - Sound output (`sound_mode_list`)
  - channel row (`channel`) with CH −/+
  - volume −/+ when there is only `VOLUME_STEP`
- `remote.buttons` widget and entity detail with `layout: "tv"`:
  - power, info, menu, number-pad toggle
  - D-pad + OK, back, home
  - volume / mute and CH rockers
  - colour keys, transport keys
  - sends generic names (`up`, `ok`, `volume_up`, `channel_down`, `red`, `5`, …); both integrations map them
- Mock (`ui/mock/server.mjs`):
  - `media_player.lg_oled` / `remote.lg_oled_remote` (on, Live TV)
  - `media_player.samsung_tv` / `remote.samsung_tv_remote` (standby, no UPnP)
  - integration entries + two discoveries

## Tests

- `webostv/tests.rs`:
  - framing: register / request / response / error, buttons, pointer URL, state mapping
  - fake SSAP TV over WS: pairing prompt → key + MAC persisted, subscriptions → state, services, pointer frames
  - denied pairing; setup without a TV; discovery matchers
- `samsungtv/tests.rs`:
  - URL / messages / events, key mapping, REST fixture, SOAP / XML, state mapping
  - fake REST + UPnP (axum) + WS TV: pairing token persisted, keys, app launch, UPnP volume / mute, KEY_POWER only when on
  - denied pairing; setup offline; discovery
- `tvcommon`: MAC normalisation, ARP parsing, backoff
