#!/usr/bin/env bash
# Build the speech helper (crates/alfred-voice) that the hub embeds: a small glibc program, because the
# static musl hub cannot load libvosk. Run it before building the hub for the same architecture.
#
#   scripts/build-voice-helper.sh            # armv7 (Raspberry Pi 2/3/4/5 on a 32-bit OS)
#   scripts/build-voice-helper.sh aarch64 x86_64
#
# Output: target/voice-helper/<arm|aarch64|x86_64>/{alfred-voice,libatomic.so.1}, where crates/alfred/build.rs
# looks for it. Needs zig, cargo-zigbuild and the Rust target; a missing target is an error here, and the
# hub then builds without voice commands ("not available on this device").
set -euo pipefail
cd "$(dirname "$0")/.."
# Debian 10 and newer.
GLIBC=2.28
[ $# -gt 0 ] || set -- armv7
for arch in "$@"; do
  case "$arch" in
    armv7) target=armv7-unknown-linux-gnueabihf dir=arm ;;
    aarch64) target=aarch64-unknown-linux-gnu dir=aarch64 ;;
    x86_64) target=x86_64-unknown-linux-gnu dir=x86_64 ;;
    *) echo "unknown arch $arch (armv7, aarch64, x86_64)" >&2; exit 1 ;;
  esac
  if ! rustup target list --installed | grep -qx "$target"; then
    echo "The Rust target $target is missing. Install it once: rustup target add $target" >&2
    exit 1
  fi
  build=target/voice-helper-build
  cargo zigbuild -p alfred-voice --release --target "$target.$GLIBC" --target-dir "$build"
  out="target/voice-helper/$dir"
  mkdir -p "$out"
  install -m 0755 "$build/$target/release/alfred-voice" "$out/alfred-voice"
  install -m 0644 "$build/$target/release/libalfred_atomic.so" "$out/libatomic.so.1"
  echo "Built: $out (glibc $GLIBC or newer)"
done
