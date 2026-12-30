# ESP32 boards: add and update from Alfred

Agreed 2026-12-30. Goal: no command line. Guide for users: [esp32-boards](../esp32-boards.md).

## What the user gets

- Add board: plug it into a computer (not the hub: that may be hard to reach), Alfred web app → Add board → pick it in the browser's list.
- Alfred says what it is ("ES3C28P: 2.8″ touch screen, microphone, speaker"), offers a backup file (on by default), asks name, room, language, Wi-Fi, installs, pairs by itself. No key to copy.
- Restore from a backup file: same dialog.
- Updates: "Update available" on the board's page → Update, over Wi-Fi. Never by itself.
- Looks like a known board but may be another one: "Do you see a picture on the screen?"; no → movement sensing only. Other boards: movement sensing only. No sound question: a sound chip answers by itself, a bare speaker cannot be found.

## Limits

- Web Serial: Chrome / Edge on a computer, secure address (`https://alfred.local:8443`, docs/https.md) or `localhost`, a click per new board.
- A pin map cannot be read from an unknown board.
- The hub cannot build firmware (Pi 2, 1 GiB).

## Approaches

| | For | Against |
|---|---|---|
| Alfred's own web app (picked) | one place, 14 languages, passwords stay at home | needs the certificate installed once |
| Public web page | no certificate | second app, second place for passwords |
| USB into the hub | works from a phone | hub may be out of reach |

## Recognition

- Nothing is written to the board: chip, flash and PSRAM from the ROM loader; known touch and sound chips by driving the board's I2C pins through its GPIO registers from the browser.
- Tried on a real ES3C28P 2026-12-30: FT6336 (0x38, reg 0xA3 = 0x64), ES8311 (0x18, regs 0xFD/0xFE = 0x83 0x11), 0.14 s. So no separate test firmware.
- One list of known boards (`ui/src/lib/esp/boards.ts`): chip, pins, chip ids → firmware id.

## Shared firmware

- One build per board, feature set and language: `firmware/esphome/shared/<id>.yaml`. No Wi-Fi, key, room or home name inside.
- Wi-Fi: over USB (Improv), kept on the board. Key: made by the hub, set over an encrypted first connection, kept on the board; the first setup is open for 15 minutes after power-on.
- After that the same key protects updates.
- New firmware counts as good only after Alfred connected; else the board returns to the old one after 15 minutes.

## Releases

- GitHub builds (`release-build.yml`); the maintainer signs `release.json`, which lists the firmware, with the release key (never on GitHub); the hub checks signature, size and SHA-256 before it hands a file to a board or the browser.

## Not in it

- Automatic installs, firmware for boards Alfred does not know, boards set up by hand with ESPHome (they keep working and update as before).
