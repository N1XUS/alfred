#!/usr/bin/env bash
# Package an Alfred release for GitHub Releases and the one-line installer (scripts/get.sh).
#
#   GITHUB_REPO=owner/alfred scripts/release.sh             # build + package into dist/release/v<version>/
#   GITHUB_REPO=owner/alfred PUBLISH=1 scripts/release.sh   # ...and create the GitHub release (needs gh)
#
# Release assets (flat, as GitHub Releases wants them):
#   install.sh                      the installer, with the repository baked in
#   alfred-linux-<arch>.tar.gz      hub binary (UI embedded) + systemd units + root update helper
#   SHA256SUMS                      checksums of the above
# Users install with:
#   curl -fsSL https://github.com/<repo>/releases/latest/download/install.sh | sudo sh
#
# Targets default to the ones whose Rust std is installed:
#   armv7   armv7-unknown-linux-musleabihf   Raspberry Pi 2/3/4/5 on 32-bit OS
#   aarch64 aarch64-unknown-linux-musl       Pi 3/4/5 on 64-bit OS, ARM servers
#   x86_64  x86_64-unknown-linux-musl        PCs, NUCs, VMs
# Env: TARGETS="armv7 aarch64 x86_64" to choose, SKIP_BUILD=1 to package existing builds,
#      SKIP_UI=1 to reuse the current ui/dist, NOTES=file for release notes.
set -euo pipefail
cd "$(dirname "$0")/.."

REPO="${GITHUB_REPO:?set GITHUB_REPO=owner/name (the GitHub repository that hosts releases)}"
[[ "$REPO" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || { echo "GITHUB_REPO must look like owner/name"; exit 1; }

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
[ -n "$VERSION" ] || { echo "no version in Cargo.toml"; exit 1; }
TAG="v$VERSION"

triple() {
  case "$1" in
    armv7) echo armv7-unknown-linux-musleabihf ;;
    aarch64) echo aarch64-unknown-linux-musl ;;
    x86_64) echo x86_64-unknown-linux-musl ;;
    *) echo "unknown arch $1" >&2; return 1 ;;
  esac
}

if [ -z "${TARGETS:-}" ]; then
  installed="$(rustup target list --installed 2>/dev/null || true)"
  TARGETS=""
  for a in armv7 aarch64 x86_64; do
    grep -qx "$(triple "$a")" <<<"$installed" && TARGETS="$TARGETS $a"
  done
fi
[ -n "${TARGETS// /}" ] || { echo "no Linux musl targets installed (rustup target add armv7-unknown-linux-musleabihf)"; exit 1; }

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  [ "${SKIP_UI:-0}" = 1 ] || (cd ui && npm ci && npm run build)
  for a in $TARGETS; do cargo zigbuild -p alfred --release --target "$(triple "$a")"; done
fi

OUT="dist/release/$TAG"
rm -rf "$OUT"
mkdir -p "$OUT"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

for a in $TARGETS; do
  bin="target/$(triple "$a")/release/alfred"
  [ -f "$bin" ] || { echo "missing build: $bin"; exit 1; }
  dir="alfred-$VERSION-linux-$a"
  d="$STAGE/$dir"
  mkdir -p "$d/systemd"
  install -m 0755 "$bin" "$d/alfred"
  install -m 0755 scripts/apply-update.sh "$d/apply-update.sh"
  install -m 0644 deploy/hub/alfred.service deploy/hub/alfred-update.path deploy/hub/alfred-update.service "$d/systemd/"
  printf '%s\n' "$VERSION" >"$d/VERSION"
  asset="$OUT/alfred-linux-$a.tar.gz"
  # Fixed owner, no macOS metadata (xattrs / AppleDouble files make GNU tar on the Pi print warnings).
  if tar --version 2>/dev/null | grep -q bsdtar; then
    COPYFILE_DISABLE=1 tar -C "$STAGE" --no-mac-metadata --no-xattrs --uid 0 --gid 0 --uname root --gname root -czf "$asset" "$dir"
  else
    tar -C "$STAGE" --owner 0 --group 0 --numeric-owner --sort=name -czf "$asset" "$dir"
  fi
  echo "packaged $asset"
done

sed "s|@REPO@|$REPO|g" scripts/get.sh >"$OUT/install.sh"
chmod 0644 "$OUT/install.sh"
(cd "$OUT" && if command -v sha256sum >/dev/null; then sha256sum ./*.tar.gz install.sh; else shasum -a 256 ./*.tar.gz install.sh; fi | sed 's| \./| |') >"$OUT/SHA256SUMS"

echo
echo "Release $TAG ready in $OUT/ ($TARGETS )"
cat "$OUT/SHA256SUMS"

if [ "${PUBLISH:-0}" = 1 ]; then
  command -v gh >/dev/null || { echo "PUBLISH=1 needs the GitHub CLI (gh)"; exit 1; }
  notes=(--generate-notes)
  [ -n "${NOTES:-}" ] && notes=(--notes-file "$NOTES")
  gh release create "$TAG" --repo "$REPO" --title "Alfred $VERSION" "${notes[@]}" "$OUT"/*
  echo "Published https://github.com/$REPO/releases/tag/$TAG"
else
  echo
  echo "Not published. To publish: GITHUB_REPO=$REPO PUBLISH=1 SKIP_BUILD=1 scripts/release.sh"
fi
echo "Install: curl -fsSL https://github.com/$REPO/releases/latest/download/install.sh | sudo sh"
