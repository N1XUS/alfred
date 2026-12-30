# ESP32 boards

Ready-made ESPHome setups in `firmware/esphome/`, put together from parts:

| Folder | Holds | Choices |
|---|---|---|
| `boards/` | pins, screen, microphone, speaker of one board model | see below |
| `features/` | what the board does | `voice`, `presence` (`base` is always needed) |
| `screens/` | what the screen shows | `panel-lvgl` (touch panel 240×320), `voice-lvgl` (words only, any colour screen), `voice-none`, `presence-128x64` |
| `texts/` | words on the voice screen | `en`, `uk` |

- A device file names the device and picks the parts. Examples: `voice-panel.yaml`, `presence.yaml`.

| Board file | Board | For | Run on a real board |
|---|---|---|---|
| `es3c28p` | LCDWiki ES3C28P and copies: 2.8" ESP32-S3 touchscreen, 16 MB flash, 8 MB PSRAM | voice | yes |
| `esp32s3-i2s-voice` | self-built: ESP32-S3 with 8 MB PSRAM + INMP441 + MAX98357A; pins can be changed | voice | not yet |
| `ideaspark-oled-096` | Ideaspark ESP32 with 0.96" SSD1306 | presence | yes |
| `esp32-plain` | any ESP32 / S3 / C3 / C6 board, no screen | presence | not yet |

## Flash

1. Install ESPHome 2026.11 or newer on a computer.
2. `cd firmware/esphome`, copy `secrets.yaml.example` to `secrets.yaml`, fill it in. 2.4 GHz Wi-Fi only. Git ignores the file.
3. In the device file: set `name`, `friendly_name`, `area` (= room name in Alfred), pick the board.
4. Connect USB with a cable that carries data (macOS has a driver for the common CH340 chip).
5. `esphome run voice-panel.yaml`. Port missing: hold BOOT, press RESET, release BOOT. Later updates go over Wi-Fi.
6. Alfred: Devices → Discovered → ESPHome, paste `api_key`, choose what the board does (movement, voice, Bluetooth, other sensors) and its room. Later: the board's device page → What it does.
7. One device file per board: copy the example under a new file name and `name`.

## Another board

- Alfred works with any ESPHome device; these files are only a shortcut.
- Presence without a screen: `esp32-plain`, set `esp_board` and `esp_variant` in the device file.
- Same parts, other pins: set the pin values of `esp32s3-i2s-voice` in the device file.
- Anything else: copy the closest file in `boards/`, change it, add it to the table. What a board file has to provide:

| For | Needs |
|---|---|
| any | `esp32:` |
| `voice` | microphone `mic`, speaker `loudspeaker`, scripts `led_listening` and `led_off`; in practice an ESP32-S3 with PSRAM |
| `panel-lvgl` | as `voice-lvgl`, 240×320 upright, `touchscreen`, scripts `screen_dim` and `screen_bright(always)` |
| `voice-lvgl` | one `display` (ids are free) with `auto_clear_enabled: false`, `update_interval: never`; a `touchscreen` if it has one |
| `presence-128x64` | `display` with id `screen` |

- A button that starts listening runs the script `talk`.
- Check: `scripts/check-firmware.sh` (add `compile` to build). A new board file needs a `device …` line there.

## Voice

- Needs voice commands on: Settings → Voice. Put the panel in a room there; without a room it controls nothing.
- "Hey Alfred" or a tap starts listening; a tap while listening stops it.
- Wake word: community model (github.com/TaterTotterson/microWakeWords; trained on English voices, no licence stated, so it is linked and not copied here). Another one: set `wake_word_model` in the device file, for example `hey_jarvis`.
- Wake word is said in English; the command itself is in the hub's voice language.
- Reply text and speech need a voice (Piper) in the pipeline. Without one the command runs, the screen shows what was heard.
- Not there yet: announcements, battery level.

## Touch panel

- Room page: time, temperature, 4 tiles per page (swipe), up to 12. Tap switches; hold, or the sliders icon, opens brightness / temperature. Tapping heating opens it, never switches it off.
- Microphone button or "Hey Alfred" talks from any page; the answer stays on the screen as long as it takes to read, a tap closes it.
- Unused for `idle_seconds` (60): dims, shows a clock.
- Optional, device page → What it does → Keep the screen on while someone is in the room (off by default): uses the room's occupancy sensors, else its motion sensors. Movement does not light a screen switched off in Alfred; a touch does.
- The board can be that sensor itself: add `presence: !include features/presence.yaml` to `packages` (docs/wifi-sensing.md; it can also notice people behind a wall).
- Tiles: device page → What it does → Devices on the screen. Empty = lights, heating, switches, fans, covers, scenes of its room; scripts only when picked.
- Rights: the panel acts as its room, like its voice commands. No locks, garage doors or alarms; the hub checks every touch. Anyone standing at it can use it.
- Time zone: that of the computer that built the firmware; set `timezone` under `time:` to change it.
- How it works: the firmware declares the actions `alfred_room`, `alfred_tile`, `alfred_reply`; touches come back as the event `esphome.alfred_panel` (`rev`, `slot`, `do`, `value`). Code: `integrations/esphome/panel.rs`, `screens/panel.h`. Both sides must match; an older firmware is reported in the log.

### Asking Alfred AI

- Known commands run on the hub; any other sentence goes to the assistant, in the same conversation for follow-up questions.
- Needs: the assistant set up (Settings → Assistant), and a recogniser for free speech after the hub's own in the voice pipeline: Whisper on another computer or ElevenLabs (docs/voice.md). A Pi 2 hears only its fixed commands.
- The assistant, too, controls only the panel's room.

### ES3C28P

- Speaker: 1.25 mm 2-pin socket.
- Battery: 3.7 V lithium. **Check the polarity against the + and − printed next to the socket first; wires of bought batteries are often the other way round, which can destroy the board.**

| Part | GPIO |
|---|---|
| Screen ILI9341V (SPI) | SCLK 12, MOSI 11, MISO 13, CS 10, DC 46, backlight 45; reset shared with the chip |
| Touch FT6336 (I2C 0x38) | SDA 16, SCL 15, INT 17, RST 18 |
| Sound ES8311 (I2C 0x18, same bus) | MCLK 4, BCLK 5, LRCLK 7, speaker data 8, microphone data 6 |
| Amplifier | 1, low = on |
| RGB LED | 42 |
| Battery level | 9 |
| microSD | CLK 38, CMD 40, D0–D3 39 41 48 47 |
| Free (expansion socket) | 2, 3, 14, 21 |

- LCDWiki's separate pin sheet swaps 6 and 8; the schematic and the product page agree with the table.

## Presence

- Place it 1–1.5 m high, not next to the router; then calibrate (docs/wifi-sensing.md).
- Screen: room name, movement level, filled dot = movement now.
- Detects movement, not a person sitting still.
