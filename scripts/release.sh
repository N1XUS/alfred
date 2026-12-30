#!/usr/bin/env bash
# Package an Alfred release for GitHub Releases and the one-line installer (scripts/get.sh).
#
#   GITHUB_REPO=owner/alfred scripts/release.sh             # build + package into dist/release/v<version>/
#   GITHUB_REPO=owner/alfred PUBLISH=1 scripts/release.sh   # ...and create the GitHub release (needs gh)
#
# Release assets (flat, as GitHub Releases wants them):
#   install.sh                      the installer, with the repository baked in
#   alfred-linux-<arch>.tar.gz      hub binary (UI embedded) + its signature (alfred.sig) + systemd units
#                                   + root update helper
#   SHA256SUMS                      checksums of the above
#   release.json, release.json.sig  signed manifest for one-tap in-app updates (version, notes,
#                                   sha256 + size per archive; Ed25519 signature of its bytes)
#   <board>-<n>.ota.bin, .factory.bin  firmware for ESP32 boards, listed in release.json (docs/esp32-boards.md);
#                                   taken from dist/firmware (scripts/build-firmware.sh, or FROM_RUN)
#   alfred-linux-<arch>.tar.gz.sig  detached signature, checked by the installer and for manual upload in
#                                   Settings → System (release-sign --upload: "alfred-upload-v1 sha256:<hex>")
# Users install with:
#   curl -fsSL https://github.com/<repo>/releases/latest/download/install.sh | sudo sh
#
# Targets default to the ones whose Rust std is installed:
#   armv7   armv7-unknown-linux-musleabihf   Raspberry Pi 2/3/4/5 on 32-bit OS
#   aarch64 aarch64-unknown-linux-musl       Pi 3/4/5 on 64-bit OS, ARM servers
#   x86_64  x86_64-unknown-linux-musl        PCs, NUCs, VMs
# Env: TARGETS="armv7 aarch64 x86_64" to choose, SKIP_BUILD=1 to package existing builds,
#      FROM_RUN=<id> to take the binaries of a "Release build" run on GitHub for this very commit
#      (all processors, no Rust targets needed here; the run's SBOM is published as
#      alfred-sbom.spdx.json and its build provenance is on GitHub, docs/security.md),
#      SKIP_UI=1 to reuse the current ui/dist, NOTES=file for release notes (default: this version's
#      section of CHANGELOG.md),
#      NO_FIRMWARE=1 to release without ESP32 firmware (boards are then offered no updates),
#      NO_VOICE=1 to build without the speech helper (needs the *-linux-gnu* Rust targets otherwise),
#      ALLOW_DIRTY=1 to package from a tree with uncommitted changes (not for real releases).
#
# Signing (in-app updates only accept releases signed with this key):
#   once:  cargo run -p alfred -- release-keygen --out ~/.config/alfred/release.key > deploy/release-key.pub
#          (keep the secret key offline and backed up; commit deploy/release-key.pub)
#   SIGNING_KEY=path (default ~/.config/alfred/release.key). The public key in deploy/release-key.pub and
#   the feed URL (https://github.com/<repo>/releases/latest/download) are baked into the builds.
#   UNSIGNED=1 packages without a manifest: those builds cannot update themselves from the app.
set -euo pipefail
cd "$(dirname "$0")/.."

# A release must be reproducible from its tag: refuse uncommitted changes.
if [ "${ALLOW_DIRTY:-0}" != 1 ] && ! { git diff --quiet && git diff --cached --quiet; }; then
  echo "uncommitted changes in the working tree; commit or stash them first (ALLOW_DIRTY=1 to override)"
  exit 1
fi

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

if [ -n "${FROM_RUN:-}" ]; then
  # Only a finished, green run of our own workflow, started for exactly this commit, is good enough to sign.
  want="completed success $(git rev-parse HEAD) .github/workflows/release-build.yml workflow_dispatch"
  got="$(gh api "repos/$REPO/actions/runs/$FROM_RUN" --jq '[.status, .conclusion, .head_sha, (.path | split("@")[0]), .event] | join(" ")')"
  [ "$got" = "$want" ] || { echo "run $FROM_RUN does not fit this commit:"; echo "  want: $want"; echo "  got:  $got"; exit 1; }
  DL="$(mktemp -d)"
  gh run download "$FROM_RUN" --repo "$REPO" --pattern 'hub-*' --dir "$DL"
  # Software bill of materials of the same commit (SPDX JSON), published with the release.
  SBOM_FILE="$(mktemp)"
  gh run download "$FROM_RUN" --repo "$REPO" --name sbom --dir "$DL/sbom"
  # The ESP32 boards' firmware, built by the same run.
  rm -rf dist/firmware
  gh run download "$FROM_RUN" --repo "$REPO" --name firmware --dir dist/firmware
  install -m 0644 "$DL/sbom/alfred.spdx.json" "$SBOM_FILE"
  TARGETS="${TARGETS:-armv7 aarch64 x86_64}"
  for a in $TARGETS; do
    mkdir -p "target/$(triple "$a")/release"
    install -m 0755 "$DL/hub-$a/$(triple "$a")/release/alfred" "target/$(triple "$a")/release/alfred"
  done
  rm -rf "$DL"
  SKIP_BUILD=1
fi

if [ "${NO_FIRMWARE:-0}" != 1 ]; then
  # Boards are offered what the newest release lists: one without the list would take updates away.
  [ -f dist/firmware/firmware.json ] || { echo "no dist/firmware: scripts/build-firmware.sh, FROM_RUN=<id>, or NO_FIRMWARE=1"; exit 1; }
  python3 - "$(tr -d '[:space:]' <firmware/esphome/VERSION)" firmware/esphome/shared/*.yaml <<'PY'
import json, pathlib, sys
have = json.load(open("dist/firmware/firmware.json"))
want = {pathlib.Path(p).stem for p in sys.argv[2:]}
if set(have) != want or any(b["version"] != sys.argv[1] for b in have.values()):
    sys.exit("dist/firmware is not a full build of version " + sys.argv[1] + ": run scripts/build-firmware.sh")
PY
fi

if [ -z "${TARGETS:-}" ]; then
  installed="$(rustup target list --installed 2>/dev/null || true)"
  TARGETS=""
  for a in armv7 aarch64 x86_64; do
    grep -qx "$(triple "$a")" <<<"$installed" && TARGETS="$TARGETS $a"
  done
fi
[ -n "${TARGETS// /}" ] || { echo "no Linux musl targets installed (rustup target add armv7-unknown-linux-musleabihf)"; exit 1; }

SIGNED=1
[ "${UNSIGNED:-0}" = 1 ] && SIGNED=0
if [ "$SIGNED" = 1 ]; then
  SIGNING_KEY="${SIGNING_KEY:-$HOME/.config/alfred/release.key}"
  [ -f deploy/release-key.pub ] || { echo "no deploy/release-key.pub: create a release key first (see the top of this script), or UNSIGNED=1"; exit 1; }
  [ -f "$SIGNING_KEY" ] || { echo "signing key $SIGNING_KEY not found (SIGNING_KEY=path), or UNSIGNED=1"; exit 1; }
  export ALFRED_RELEASE_PUBKEY="$(tr -d '[:space:]' <deploy/release-key.pub)"
  # The installer and the root update helper check signatures with a copy of the key.
  for f in scripts/get.sh scripts/apply-update.sh; do
    grep -qF "RELEASE_KEY=\"\${ALFRED_RELEASE_PUBKEY:-$ALFRED_RELEASE_PUBKEY}\"" "$f" || { echo "$f does not carry the key in deploy/release-key.pub"; exit 1; }
  done
  export ALFRED_RELEASE_FEED="https://github.com/$REPO/releases/latest/download"
  # Host build of the signing tool; fails early when the key is not the one baked into the builds.
  cargo build -q -p alfred --release
  SIGN_TOOL="target/release/alfred"
  "$SIGN_TOOL" release-sign --key "$SIGNING_KEY" --expect-public "$ALFRED_RELEASE_PUBKEY" deploy/release-key.pub >/dev/null
fi

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  [ "${SKIP_UI:-0}" = 1 ] || (cd ui && npm ci && npm run build)
  # Voice commands on the hub: scripts/build-voice-helper.sh says which Rust target is missing.
  # shellcheck disable=SC2086
  if [ "${NO_VOICE:-0}" = 1 ]; then rm -rf target/voice-helper; else scripts/build-voice-helper.sh $TARGETS; fi
  for a in $TARGETS; do cargo zigbuild -p alfred --release --target "$(triple "$a")"; done
fi

# Release notes: this version's section of the changelog, shown on GitHub and before an in-app update.
NOTES_TMP=""
if [ -z "${NOTES:-}" ] && [ -f CHANGELOG.md ]; then
  NOTES_TMP="$(mktemp)"
  awk -v v="$VERSION" '/^## /{on = ($2 == v); next} on' CHANGELOG.md | sed -e '/./,$!d' >"$NOTES_TMP"
  if [ -s "$NOTES_TMP" ]; then NOTES="$NOTES_TMP"; else echo "note: CHANGELOG.md has no section for $VERSION"; fi
fi

OUT="dist/release/$TAG"
rm -rf "$OUT"
mkdir -p "$OUT"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE" ${NOTES_TMP:+"$NOTES_TMP"} ${SBOM_FILE:+"$SBOM_FILE"}' EXIT

for a in $TARGETS; do
  bin="target/$(triple "$a")/release/alfred"
  [ -f "$bin" ] || { echo "missing build: $bin"; exit 1; }
  dir="alfred-$VERSION-linux-$a"
  d="$STAGE/$dir"
  mkdir -p "$d/systemd"
  install -m 0755 "$bin" "$d/alfred"
  # The binary's own release signature: the root update helper checks it before installing the build.
  if [ "$SIGNED" = 1 ]; then
    "$SIGN_TOOL" release-sign --upload --key "$SIGNING_KEY" --expect-public "$ALFRED_RELEASE_PUBKEY" "$bin" >"$d/alfred.sig"
  fi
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

FIRMWARE=()
if [ "${NO_FIRMWARE:-0}" != 1 ]; then
  for f in dist/firmware/*.bin; do
    # Only what the list names: older builds may lie next to it.
    grep -qF "\"$(basename "$f")\"" dist/firmware/firmware.json || continue
    install -m 0644 "$f" "$OUT/"
    FIRMWARE+=("$(basename "$f")")
  done
fi

sed "s|@REPO@|$REPO|g" scripts/get.sh >"$OUT/install.sh"
chmod 0644 "$OUT/install.sh"
SBOM_ASSET=""
if [ -n "${SBOM_FILE:-}" ]; then
  SBOM_ASSET="alfred-sbom.spdx.json"
  install -m 0644 "$SBOM_FILE" "$OUT/$SBOM_ASSET"
fi
(cd "$OUT" && files=(./*.tar.gz install.sh ${SBOM_ASSET:+"$SBOM_ASSET"} ${FIRMWARE[@]+"${FIRMWARE[@]}"}) &&
  if command -v sha256sum >/dev/null; then sha256sum "${files[@]}"; else shasum -a 256 "${files[@]}"; fi | sed 's| \./| |') >"$OUT/SHA256SUMS"

if [ "$SIGNED" = 1 ]; then
  {
    printf '{\n  "version": "%s",\n  "published": "%s",\n' "$VERSION" "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    if [ -n "${NOTES:-}" ]; then
      printf '  "notes": %s,\n' "$(python3 -c 'import json,sys;print(json.dumps(open(sys.argv[1]).read().strip()))' "$NOTES")"
    fi
    printf '  "assets": {'
    sep=""
    for a in $TARGETS; do
      f="alfred-linux-$a.tar.gz"
      sum="$(awk -v f="$f" '$2 == f {print $1}' "$OUT/SHA256SUMS")"
      size="$(wc -c <"$OUT/$f" | tr -d ' ')"
      printf '%s\n    "%s": {"file": "%s", "sha256": "%s", "size": %s}' "$sep" "$a" "$f" "$sum" "$size"
      sep=","
    done
    printf '\n  }'
    [ "${NO_FIRMWARE:-0}" = 1 ] || printf ',\n  "firmware": %s' "$(cat dist/firmware/firmware.json)"
    printf '\n}\n'
  } >"$OUT/release.json"
  python3 -m json.tool "$OUT/release.json" >/dev/null
  "$SIGN_TOOL" release-sign --key "$SIGNING_KEY" --expect-public "$ALFRED_RELEASE_PUBKEY" "$OUT/release.json" >"$OUT/release.json.sig"
  for a in $TARGETS; do
    "$SIGN_TOOL" release-sign --upload --key "$SIGNING_KEY" --expect-public "$ALFRED_RELEASE_PUBKEY" "$OUT/alfred-linux-$a.tar.gz" >"$OUT/alfred-linux-$a.tar.gz.sig"
  done
  echo "signed release.json and the archives with the key in deploy/release-key.pub"
fi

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
