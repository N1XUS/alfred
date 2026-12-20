#!/bin/sh
# Install Alfred from a local build (the "from source" path). Run on the Pi as root:
#   sudo ./scripts/install.sh ./alfred                      # a binary built by scripts/build-pi.sh
#   sudo ./scripts/install.sh alfred-linux-armv7.tar.gz     # a release archive (scripts/release.sh)
# Extra options go to the installer, e.g. --uninstall (see scripts/get.sh -h).
#
# A thin wrapper: scripts/get.sh does the work (user, units, update helper, preflight checks,
# health check, rollback), so a local install and the one-line installer never drift apart.
# With a binary, get.sh takes the units and update helper from this checkout: copy scripts/
# and deploy/hub/ along with it (see CONTRIBUTING.md, "Build for a Raspberry Pi").
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
[ -f "$HERE/get.sh" ] || { echo "missing $HERE/get.sh (copy scripts/get.sh next to this script)" >&2; exit 1; }
case "${1:-}" in
  -* ) exec sh "$HERE/get.sh" "$@" ;;
  "") set -- ./alfred ;;
esac
SRC="$1"
shift
[ -f "$SRC" ] || { echo "usage: $0 /path/to/alfred-binary | /path/to/alfred-linux-<arch>.tar.gz [installer options]" >&2; exit 1; }
case "$SRC" in
  *.tar.gz | *.tgz) exec sh "$HERE/get.sh" --archive "$SRC" "$@" ;;
  *) exec sh "$HERE/get.sh" --binary "$SRC" "$@" ;;
esac
