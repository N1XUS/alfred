#!/usr/bin/env bash
# Root side of no-sudo updates (run by alfred-update.service when
# alfred-update.path sees /var/lib/alfred/update/alfred).
#
# Trust boundary: the staging directory belongs to the unprivileged alfred
# user. The staged file is read as alfred (never followed as root), checked by
# running `--version` as alfred (never executed as root), installed, and rolled
# back when the hub does not answer /api/health afterwards. The installed hub
# runs as alfred, so whoever can stage a binary gains nothing beyond alfred.
set -uo pipefail
DIR=/var/lib/alfred/update
STAGED=$DIR/alfred
LIB=/usr/local/lib/alfred
BIN=/usr/local/bin/alfred
CAND=$LIB/alfred.candidate
PREV=$LIB/alfred.prev
STATUS=$LIB/update-status.json
PORT="${ALFRED_HTTP_PORT:-8123}"
MAX_BYTES=$((64 * 1024 * 1024))
SHA=""

mkdir -p "$LIB"
exec 9>"$LIB/.lock"
flock -n 9 || exit 0

status() { # state, message (plain ASCII, no quotes)
  local tmp
  tmp=$(mktemp "$LIB/.status.XXXXXX")
  printf '{"state":"%s","message":"%s","at":"%s","sha256":"%s"}\n' "$1" "$2" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$SHA" >"$tmp"
  chmod 0644 "$tmp"
  mv -f "$tmp" "$STATUS"
  logger -t alfred-update "$1: $2"
}

healthy() { # one GET /api/health over bash /dev/tcp (no curl on minimal images)
  local reply
  reply=$(timeout 3 bash -c "exec 3<>/dev/tcp/127.0.0.1/$PORT && printf 'GET /api/health HTTP/1.0\r\nHost: localhost\r\n\r\n' >&3 && cat <&3" 2>/dev/null) || return 1
  [[ "$reply" == *'"status":"ok"'* ]]
}

wait_healthy() { # needs two good answers 3 s apart within ~60 s
  local i
  for i in $(seq 1 30); do
    sleep 2
    if healthy; then
      sleep 3
      healthy && return 0
    fi
  done
  return 1
}

# Read the staged file with alfred's permissions, then remove it (also
# breaks the PathExists trigger loop on every exit path).
rm -f "$CAND"
runuser -u alfred -- cat -- "$STAGED" >"$CAND" 2>/dev/null
rc=$?
rm -f -- "$STAGED"
if [ $rc -ne 0 ] || [ ! -s "$CAND" ]; then
  rm -f "$CAND"
  status failed "could not read the staged binary"
  exit 0
fi
chmod 0755 "$CAND"
SHA=$(sha256sum "$CAND" | cut -d' ' -f1)
size=$(stat -c %s "$CAND")
if [ "$size" -gt "$MAX_BYTES" ] || [ "$(head -c 4 "$CAND" | od -An -tx1 | tr -d ' \n')" != "7f454c46" ]; then
  rm -f "$CAND"
  status rejected "not a Linux executable"
  exit 0
fi
if ! version=$(runuser -u alfred -- timeout 20 "$CAND" --version 2>/dev/null) || [[ "$version" != alfred* ]]; then
  rm -f "$CAND"
  status rejected "binary does not run on this device (wrong architecture?)"
  exit 0
fi
if cmp -s "$CAND" "$BIN"; then
  rm -f "$CAND"
  status unchanged "this build is already installed"
  exit 0
fi

status installing "${version//\"/}"
cp -p "$BIN" "$PREV"
install -m 0755 "$CAND" "$BIN"
rm -f "$CAND"
systemctl restart alfred
if wait_healthy; then
  status installed "${version//\"/}"
  exit 0
fi
install -m 0755 "$PREV" "$BIN"
systemctl restart alfred
if wait_healthy; then
  status rolled_back "new build did not start; previous build restored"
else
  status failed "new build did not start and the previous build is not answering either"
fi
exit 0
