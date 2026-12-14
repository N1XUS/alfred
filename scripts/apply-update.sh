#!/usr/bin/env bash
# Root side of no-sudo updates (run by alfred-update.service when
# alfred-update.path sees /var/lib/alfred/update/alfred).
#
# Trust boundary: the staging directory belongs to the unprivileged alfred
# user. The staged file is read as alfred (never followed as root), checked by
# running `--version` as alfred (never executed as root), installed, and rolled
# back when the hub does not answer /api/health afterwards. The installed hub
# runs as alfred, so whoever can stage a binary gains nothing beyond alfred.
#
#   apply-update.sh            install a staged build (alfred-update.service)
#   apply-update.sh --recover  boot-time repair (alfred.service ExecStartPre=, as root): when an update was cut
#                              off mid-way (power loss) and the status still says "installing", put the
#                              previous build back. Touches nothing else; always exits 0.
#
# Deliberately no `set -e`: every step checks its own result and records a status.
set -uo pipefail
DIR=/var/lib/alfred/update
STAGED=$DIR/alfred
LIB=/usr/local/lib/alfred
BIN=/usr/local/bin/alfred
CAND=$LIB/alfred.candidate
PREV=$LIB/alfred.prev
STATUS=$LIB/update-status.json
CONFIG=/var/lib/alfred/alfred.toml
MAX_BYTES=$((64 * 1024 * 1024))
SHA=""

hub_port() { # [http] port from the hub config, default 8123 (same parser as scripts/get.sh)
  local p=""
  [ -r "$CONFIG" ] && p=$(awk '
    /^[[:space:]]*\[/ { s = ($0 ~ /^[[:space:]]*\[http\][[:space:]]*(#.*)?$/) }
    s && /^[[:space:]]*port[[:space:]]*=/ { sub(/^[^=]*=[[:space:]]*/, ""); sub(/[^0-9].*$/, ""); print; exit }
  ' "$CONFIG" 2>/dev/null)
  case "$p" in "" | *[!0-9]*) p=8123 ;; esac
  echo "$p"
}
PORT=$(hub_port)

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

is_elf() { [ -s "$1" ] && [ "$(head -c 4 "$1" | od -An -tx1 | tr -d ' \n')" = "7f454c46" ]; }

swap_in() { # src: atomically replace $BIN (copy next to it, flush, rename, flush)
  rm -f "$BIN.new"
  cp -- "$1" "$BIN.new" && chmod 0755 "$BIN.new" && sync "$BIN.new" && mv -f "$BIN.new" "$BIN" && sync "$(dirname "$BIN")"
}

recover() { # boot-time repair; see the top of this file
  [ -f "$STATUS" ] || return 0
  grep -q '"state":"installing"' "$STATUS" 2>/dev/null || return 0
  # An update that is still running holds the lock (and restarts the hub itself): leave it alone.
  exec 9>"$LIB/.lock"
  flock -n 9 || return 0
  if ! is_elf "$PREV"; then
    status failed "an update was interrupted and no previous build is kept; keeping the current one"
    return 0
  fi
  if cmp -s "$PREV" "$BIN"; then
    status rolled_back "an update was interrupted before the new build was installed"
  elif swap_in "$PREV"; then
    status rolled_back "an update was interrupted; previous build restored"
  else
    status failed "an update was interrupted and the previous build could not be restored"
  fi
  return 0
}

if [ "${1:-}" = --recover ]; then
  recover
  exit 0
fi

mkdir -p "$LIB"
exec 9>"$LIB/.lock"
flock -n 9 || exit 0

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
if [ "$size" -gt "$MAX_BYTES" ] || ! is_elf "$CAND"; then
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

# Keep the running build first (complete and on disk), and only then say "installing": a boot that finds
# that state (power cut) restores $PREV, so it must never be a half-written file.
rm -f "$PREV.tmp"
if ! { cp -p -- "$BIN" "$PREV.tmp" && sync "$PREV.tmp" && mv -f "$PREV.tmp" "$PREV" && sync "$LIB"; }; then
  rm -f "$PREV.tmp" "$CAND"
  status failed "could not keep a copy of the current build (disk full?); nothing changed"
  exit 0
fi
status installing "${version//\"/}"
if ! swap_in "$CAND"; then
  rm -f "$CAND" "$BIN.new"
  if cmp -s "$PREV" "$BIN"; then
    status failed "could not install the new build (disk full?); nothing changed"
  else
    swap_in "$PREV"
    systemctl restart alfred
    status failed "could not install the new build; previous build restored"
  fi
  exit 0
fi
rm -f "$CAND"
systemctl restart alfred
if wait_healthy; then
  status installed "${version//\"/}"
  exit 0
fi
if ! swap_in "$PREV"; then
  status failed "new build did not start and the previous build could not be put back"
  exit 0
fi
systemctl restart alfred
if wait_healthy; then
  status rolled_back "new build did not start; previous build restored"
else
  status failed "new build did not start and the previous build is not answering either"
fi
exit 0
