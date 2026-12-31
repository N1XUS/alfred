#!/bin/sh
# Builds the ESP32 firmware Alfred installs itself (firmware/esphome/shared/).
#   scripts/build-firmware.sh [id …]     all, or only these
# Result in dist/firmware (OUT=…): <id>-<version>.ota.bin, <id>-<version>.factory.bin, firmware.json.
# ESPHOME=/path/to/esphome picks the program. Nothing private goes in: no secrets file is read.
# A new version of the firmware: raise firmware/esphome/VERSION, or no board is offered it.
set -eu
esphome="${ESPHOME:-esphome}"
command -v "$esphome" >/dev/null || { echo "ESPHome not found: pip install esphome, or set ESPHOME" >&2; exit 2; }
root="$(cd "$(dirname "$0")/.." && pwd)"
src="$root/firmware/esphome"
out="${OUT:-$root/dist/firmware}"
work="${WORK:-$(mktemp -d)}"
version="$(tr -d '[:space:]' <"$src/VERSION")"
[ $# -gt 0 ] || set -- $(cd "$src/shared" && ls ./*.yaml | sed 's|^\./||; s|\.yaml$||')

mkdir -p "$out" "$work"
cp -R "$src/boards" "$src/features" "$src/screens" "$src/texts" "$src/sounds" "$work/"
for id in "$@"; do
  cp "$src/shared/$id.yaml" "$work/"
  echo "building $id $version"
  ESPHOME_BUILD_PATH="build-$id" "$esphome" -s firmware_version "$version" compile "$work/$id.yaml" >"$work/$id.log" 2>&1 || { tail -40 "$work/$id.log"; echo "FAILED $id ($work/$id.log)" >&2; exit 1; }
  built="$(dirname "$(find "$work/.esphome/build-$id" -name firmware.factory.bin | head -1)")"
  for kind in ota factory; do cp "$built/firmware.$kind.bin" "$out/$id-$version.$kind.bin"; done
done

python3 - "$out" "$version" "$@" <<'PY'
import hashlib, json, pathlib, sys
out, version, ids = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
# Chip id in the header of every ESP32 image (esp_image_header_t.chip_id).
CHIPS = {0: "esp32", 9: "esp32s3", 5: "esp32c3", 13: "esp32c6"}
def asset(name):
    data = (out / name).read_bytes()
    return {"file": name, "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}
listed = {}
for i in ids:
    head = (out / f"{i}-{version}.ota.bin").read_bytes()[:24]
    assert head[0] == 0xE9, f"{i}: not an ESP32 image"
    listed[i] = {"version": version, "chip": CHIPS[int.from_bytes(head[12:14], "little")],
                 "ota": asset(f"{i}-{version}.ota.bin"), "factory": asset(f"{i}-{version}.factory.bin")}
(out / "firmware.json").write_text(json.dumps(listed, indent=2) + "\n")
print("wrote", out / "firmware.json")
PY
