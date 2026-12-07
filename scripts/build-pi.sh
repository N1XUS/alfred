#!/usr/bin/env bash
# Cross-compile Alfred for Raspberry Pi 2 (ARMv7, static musl binary).
# Needs: rustup target add armv7-unknown-linux-musleabihf; zig; cargo install cargo-zigbuild
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET="${TARGET:-armv7-unknown-linux-musleabihf}"
if [ -f ui/package.json ]; then (cd ui && npm ci && npm run build); fi
cargo zigbuild -p alfred --release --target "$TARGET"
cargo zigbuild -p alfred-relay --release --target "$TARGET" || true
echo "Built: target/$TARGET/release/alfred"
