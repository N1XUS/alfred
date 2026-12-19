#!/usr/bin/env bash
# Cross-compile Alfred for Raspberry Pi 2 (ARMv7, static musl binary).
# Needs: rustup target add armv7-unknown-linux-musleabihf armv7-unknown-linux-gnueabihf; zig;
#        cargo install cargo-zigbuild
# The second target builds the speech helper for voice commands (NO_VOICE=1 to build without it).
# Env: TARGET (default armv7-unknown-linux-musleabihf), RELAY=1 to also build alfred-relay.
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET="${TARGET:-armv7-unknown-linux-musleabihf}"
# npm ci only when ui/node_modules is missing or older than ui/package-lock.json.
ui_deps() {
  if [ ! -f ui/node_modules/.package-lock.json ] || [ ui/package-lock.json -nt ui/node_modules/.package-lock.json ]; then
    (cd ui && npm ci)
  fi
}
if [ -f ui/package.json ]; then
  ui_deps
  (cd ui && npm run build)
fi
if [ "${NO_VOICE:-0}" = 1 ]; then
  rm -rf target/voice-helper
else
  scripts/build-voice-helper.sh "${TARGET%%-*}"
fi
cargo zigbuild -p alfred --release --target "$TARGET"
echo "Built: target/$TARGET/release/alfred"
if [ "${RELAY:-0}" = 1 ]; then
  cargo zigbuild -p alfred-relay --release --target "$TARGET"
  echo "Built: target/$TARGET/release/alfred-relay"
fi
