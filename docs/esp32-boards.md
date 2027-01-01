# ESP32 boards

## Add a board from Alfred

- Add device → ESP32 board, plugged into this computer. Chrome or Edge on a computer, Alfred's secure address (docs/https.md), a USB cable that carries data. The board goes into the computer, not the hub.
- Alfred recognizes the board, offers to save what is on it, installs its firmware, connects it to Wi-Fi (2.4 GHz) and gives it a key. Nothing is written before Install.
- **The saved copy can hold your Wi-Fi password.** It stays on the computer. Same window → Restore from a saved file puts it back.

| Board | Gets |
|---|---|
| ES3C28P | touch panel, voice, movement; screen in English or Ukrainian |
| ESP32 with 0.96" SSD1306 on pins 21 / 22 (Ideaspark) | clock, temperatures, movement; asks whether the picture shows, else as below |
| other ESP32, S3, C3, C6 | movement |

- S3, C3, C6: use the socket marked USB (the chip's own).
- Updates: the board's page → Firmware, over Wi-Fi, only when you press Install. A board that cannot reach Alfred with the new firmware goes back to the old one within about 15 minutes.
- A board Alfred already knows that asks for a key again (erased, or reinstalled over USB): Alfred asks "Pair this board again?" and gives it a new key. Confirm only if you erased it yourself; the old key is never sent.
- A new board takes a key only in its first 15 minutes after power-on; later: unplug it and plug it in.
- Boards set up by hand (below) keep their own firmware and get no updates from Alfred.
- For developers: builds in `firmware/esphome/shared/`, `scripts/build-firmware.sh`, raise `firmware/esphome/VERSION` for each release with changed firmware. Try unreleased builds: copy `dist/firmware` to `<config>/firmware` on the hub. Design: docs/design/esp32-setup.md.

## Set up by hand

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
6. Alfred: Devices → Discovered → ESPHome, paste `api_key`, choose what the board does (movement, voice, Bluetooth, other sensors) and its room. Later: Devices → Integrations → the board → Settings.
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
| `panel-lvgl` | as `voice-lvgl`, 240×320 upright, `touchscreen`, scripts `screen_dim(level)` (0–1; 0: dark, though still on in Alfred) and `screen_bright(always)` |
| `voice-lvgl` | one `display` (ids are free) with `auto_clear_enabled: false`, `update_interval: never`; a `touchscreen` if it has one |
| `presence-128x64` | `display` with id `screen` |

- A button that starts listening runs the script `talk`.
- Check: `scripts/check-firmware.sh` (add `compile` to build). A new board file needs a `device …` line there.

## Voice

- Needs voice commands on: Settings → Voice. Put the panel in a room there; without a room it controls nothing.
- "Hey Alfred" or a tap starts listening; a tap while listening stops it.
- Wake word: community model (github.com/TaterTotterson/microWakeWords; trained on English voices, no licence stated, so it is linked and not copied here). Another one: set `wake_word_model` in the device file, for example `hey_jarvis`.
- Misses you: raise "Wake word sensitivity" (on the board's page; touch panel: gear). Wakes by itself: lower it. Starts at 15 % (`es3c28p-uk`: 50 %); kept over restarts and updates.
- Percent → how sure the model must be: 5 % = 99 %, 15 % = 97 %, 50 % = 90 %, 100 % = 80 %.
- Wake word is said in English; the command itself is in the hub's voice language.
- Reply text and speech need a voice (Piper) in the pipeline. Without one the command runs, the screen shows what was heard.
- Not there yet: announcements, battery level.

## Touch panel

- Screen = 4 × 6 cells of blocks; up to 3 room pages (swipe) and one resting screen. Below them, always: page dots and a gear.
- Gear → brightness (25–100 %), volume (plays a sound), voice sensitivity. Same values on the board's page in Alfred. Closes when the screen dims or a voice command starts; on a dimmed screen the first touch only wakes.
- Arrange: Devices → Integrations → the board → Settings → Screen. Drag moves (blocks in the way trade places or shift), a corner resizes; keyboard: arrows, Shift + arrows, Delete. No reinstall needed.
- Blocks: devices (light, switch, heating, blinds, fan, scene, music), sliders (brightness, heating, blinds, fan, volume), clock, weather, next days, temperature plan (measured, then what the heating plans), room temperature, microphone.
- Not arranged: Alfred lays out the room itself and follows its changes, up to 12 devices; scripts and music only when picked.
- Tap switches; hold, or the sliders icon, opens brightness / temperature. Tapping heating opens it, never switches it off.
- Microphone button or "Hey Alfred" talks from any page; the answer stays on the screen as long as it takes to read, a tap closes it.
- Unused: dims and shows the resting screen after "Dim after" (1 min) at the chosen brightness (6 %); goes dark after "Turn off after" (0 = never; must be later than dimming). The first touch then only lights it; "Hey Alfred" lights it too.
- Optional, same Settings → Keep the screen on while someone is in the room (off by default): uses the room's occupancy sensors, else its motion sensors. Movement does not light a screen switched off in Alfred; a touch does.
- The board can be that sensor itself: add `presence: !include features/presence.yaml` to `packages` (docs/wifi-sensing.md; it can also notice people behind a wall).
- Rights: the panel acts as its room, like its voice commands. No locks, garage doors or alarms; the hub checks every touch. Anyone standing at it can use it.
- Time zone: that of the computer that built the firmware; set `timezone` under `time:` to change it.
- How it works: the firmware declares the actions `alfred_room`, `alfred_tile`, `alfred_reply`, `alfred_layout`, `alfred_screen`, `alfred_weather`, `alfred_curve`, `alfred_result`; touches come back as the event `esphome.alfred_panel` (`rev`, `slot`, `do`, `value`). Code: `integrations/esphome/panel.rs`, `screens/panel.h`. Layouts: `layout.rs`, weather and curve: `outlook.rs`. Both sides must match; firmware with only the first three keeps its fixed tiles until it is installed again.

### Voice screen

- Listening: a ring that moves with the voice. Thinking: it tightens and turns. `screens/orb.h` draws it, 160×160, from tables in internal RAM (64 KB; in PSRAM they slow down the wake word). A result stands still after 1.5 s, for the same reason.
- Result:

| Case | Shape | Below |
|---|---|---|
| done, one device | green check | device and its state |
| number changed | green ring with the number | device and the number before |
| done, several devices or a long reply | green check | reply |
| answer | small ring | text, can be scrolled |
| not understood | amber triangle | reply |
| failed | red cross | what failed |

- Alfred sends it as `alfred_result` (`kind`, `words`, `icon`, `name`, `state`, `unit`, `value`, `before`; `before` −999: no number to compare). Device shown only if its state changed within 0.6 s, else the reply.
- Firmware without `alfred_result` gets `alfred_reply`: the text only.
- After power-on: turning ring and "Connecting…", from before Wi-Fi starts. No Alfred after 45 s: the offline screen.
- Wake word starts again 1.5 s after a result (`wake_word_pause`): the ring's last movement needs the board.
- Only `orb.h` is compiled for speed (`#pragma GCC optimize`). `compiler_optimization: PERF` for the whole firmware made the wake word lose sound about once a second, also at rest. Check after changes: no `Not enough free bytes in ring buffer` in the board's log, at rest and after a command.

### Sounds

- `features/sounds.yaml`: listening, done (short answer), answer to read, not understood, failed, alert. Off until switched on: taps, connection.
- On the board's page: Sounds, Tap sound, Connection sounds, Volume (spoken answers too), Quiet from / Quiet until (23–7; the same hour twice = never quiet).
- Alert plays in quiet hours and with Sounds off. Alfred does not send it yet.
- Needs a speaker in the board's 2-pin socket, and `full_duplex: true` in the board file: the "listening" sound plays while the microphone already records.
- Alfred leaves the first 0.7 s out when it looks for the end of a command, or that sound would end it (`CHIME_MS` in `integrations/esphome/voice.rs`). Longer sound: raise both.
- Own sounds: replace the files in `sounds/`; 16 kHz, 16 bit, mono WAV. The ones there are made with Suno and are not under the Apache licence: [sounds/README.md](../firmware/esphome/sounds/README.md).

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
| Amplifier | 1, low = on; the firmware turns it on once the microphone runs, or the speaker croaks at power-on |
| RGB LED | 42 |
| Battery level | 9 |
| microSD | CLK 38, CMD 40, D0–D3 39 41 48 47 |
| Free (expansion socket) | 2, 3, 14, 21 |

- LCDWiki's separate pin sheet swaps 6 and 8; the schematic and the product page agree with the table.

## Presence

- Place it 1–1.5 m high, not next to the router; then calibrate (docs/wifi-sensing.md).
- Small screen: room, clock, temperature in the room and outside, dot = movement now. Dims after 5 minutes without movement and shifts a little every minute (these screens burn in).
- Its data: action `alfred_badge` (`name`, `inside`, `outside`), code `integrations/esphome/badge.rs`.
- Detects movement, not a person sitting still.
