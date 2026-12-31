#!/bin/sh
# Checks the ESP32 setups in firmware/esphome: your two example devices, every board file and
# the ones Alfred installs itself (shared/).
#   scripts/check-firmware.sh            validate
#   scripts/check-firmware.sh compile    build as well (slow; downloads the ESP32 tools)
# ESPHOME=/path/to/esphome picks the program. Works in a copy with made-up secrets.
set -eu
mode="${1:-config}"
case "$mode" in config | compile) ;; *) echo "usage: $0 [config|compile]" >&2; exit 2 ;; esac
esphome="${ESPHOME:-esphome}"
command -v "$esphome" >/dev/null || { echo "ESPHome not found: pip install esphome, or set ESPHOME" >&2; exit 2; }
src="$(cd "$(dirname "$0")/../firmware/esphome" && pwd)"
work="${WORK:-$(mktemp -d)}"
mkdir -p "$work"
cp -R "$src/boards" "$src/features" "$src/screens" "$src/texts" "$src/sounds" "$work/"
cp "$src/voice-panel.yaml" "$src/presence.yaml" "$src"/shared/*.yaml "$work/"
printf 'wifi_ssid: "test"\nwifi_password: "made-up-value"\napi_key: "%s"\n' "$(openssl rand -base64 32)" >"$work/secrets.yaml"

device() { # file, board, feature, screen, texts, extra substitutions
  {
    printf 'substitutions:\n  name: %s\n  friendly_name: Check\n  area: Check\n' "$1"
    [ -z "$6" ] || printf "$6"
    printf 'packages:\n  base: !include features/base.yaml\n  board: !include boards/%s.yaml\n  feature: !include features/%s.yaml\n' "$2" "$3"
    [ -z "$4" ] || printf '  screen: !include screens/%s.yaml\n' "$4"
    [ -z "$5" ] || printf '  texts: !include texts/%s.yaml\n' "$5"
  } >"$work/$1.yaml"
}
device check-voice-en es3c28p voice voice-lvgl en ''
device check-panel-en es3c28p voice panel-lvgl en ''
device check-panel-presence es3c28p voice panel-lvgl uk ''
printf '  presence: !include features/presence.yaml\n' >>"$work/check-panel-presence.yaml"
device check-voice-diy esp32s3-i2s-voice voice voice-none '' ''
device check-presence-esp32 esp32-plain presence '' '' ''
device check-presence-c6 esp32-plain presence '' '' '  esp_board: esp32-c6-devkitc-1\n  esp_variant: esp32c6\n'

failed=0
for f in voice-panel presence check-voice-en check-panel-en check-panel-presence check-voice-diy check-presence-esp32 check-presence-c6 $(cd "$src/shared" && ls ./*.yaml | sed 's|^\./||; s|\.yaml$||'); do
  if ESPHOME_BUILD_PATH="build-$f" "$esphome" -s firmware_version 0 "$mode" "$work/$f.yaml" >"$work/$f.log" 2>&1; then
    echo "ok      $f"
  else
    echo "FAILED  $f ($work/$f.log)"
    failed=1
  fi
done
exit "$failed"
