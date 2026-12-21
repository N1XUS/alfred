#!/usr/bin/env bash
# Build Alfred for the Pi and hand it to the hub's update helper: no sudo.
# The helper (installed once by `sudo scripts/install.sh`) installs the build,
# restarts the hub and rolls back if it does not come up.
#   scripts/deploy-pi.sh                 # build + deploy
#   SKIP_BUILD=1 scripts/deploy-pi.sh    # deploy the last build
#   NO_VOICE=1 scripts/deploy-pi.sh      # build without the speech helper (voice commands), see build-pi.sh
# Env: ALFRED_HOST (default alfred@alfred.local), ALFRED_SSH_KEY (default ~/.ssh/alfred_pi).
set -euo pipefail
cd "$(dirname "$0")/.."
HOST="${ALFRED_HOST:-alfred@alfred.local}"
KEY="${ALFRED_SSH_KEY:-$HOME/.ssh/alfred_pi}"
TARGET="${TARGET:-armv7-unknown-linux-musleabihf}"
SSH=(ssh -i "$KEY" -o BatchMode=yes "$HOST")
STATUS=/usr/local/lib/alfred/update-status.json
# npm ci only when ui/node_modules is missing or older than ui/package-lock.json.
ui_deps() {
  if [ ! -f ui/node_modules/.package-lock.json ] || [ ui/package-lock.json -nt ui/node_modules/.package-lock.json ]; then
    (cd ui && npm ci)
  fi
}

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  ui_deps
  (cd ui && npm run build)
  if [ "${NO_VOICE:-0}" = 1 ]; then rm -rf target/voice-helper; else scripts/build-voice-helper.sh "${TARGET%%-*}"; fi
  cargo zigbuild -p alfred --release --target "$TARGET"
fi
BIN="target/$TARGET/release/alfred"
[ -f "$BIN" ] || { echo "no build at $BIN"; exit 1; }

"${SSH[@]}" "test -f /etc/systemd/system/alfred-update.path" || {
  echo "The update helper is not installed on $HOST yet. Once, on the Pi: sudo ./scripts/install.sh ./alfred"
  exit 1
}
before="$("${SSH[@]}" "cat $STATUS 2>/dev/null || true")"
scp -q -i "$KEY" -o BatchMode=yes "$BIN" "$HOST:/var/lib/alfred/update/alfred.part"
# A local build has no release signature: say so to the update helper (as the owner's "Allow unsigned
# builds" switch does for an upload). It installs the build but keeps the service files as they are.
"${SSH[@]}" "rm -f /var/lib/alfred/update/alfred.sig && echo 'deploy-pi.sh' >/var/lib/alfred/update/alfred.unsigned && mv -f /var/lib/alfred/update/alfred.part /var/lib/alfred/update/alfred"
echo "Staged. Waiting for the hub to restart…"
for _ in $(seq 1 60); do
  sleep 2
  now="$("${SSH[@]}" "cat $STATUS 2>/dev/null || true")"
  if [ "$now" != "$before" ] && ! grep -q '"state":"installing"' <<<"$now"; then
    echo "$now"
    grep -Eq '"state":"(installed|unchanged)"' <<<"$now" && exit 0 || exit 1
  fi
done
echo "No result after 2 minutes; check: ssh $HOST journalctl -t alfred-update -n 20"
exit 1
