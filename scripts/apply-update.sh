#!/usr/bin/env bash
# Root side of no-sudo updates (run by alfred-update.service when
# alfred-update.path sees /var/lib/alfred/update/alfred).
#
# Trust boundary: the staging directory belongs to the unprivileged alfred
# user, and the helper trusts nothing the hub says. The staged files are read
# as alfred (never followed as root). Before anything runs the new build, its
# release signature (alfred.sig next to it: Ed25519 over
# "alfred-upload-v1 sha256:<sha256 of the binary>", the format of
# `alfred release-sign --upload`) is checked here against the release key
# (built in below, or a root-owned /etc/alfred/release-key.pub). Without a
# signature the build is installed only when the hub also staged
# alfred.unsigned (the owner's "Allow unsigned builds" switch in Settings).
# `--version` then runs as alfred in a throwaway sandbox (systemd-run: no
# network, read-only system, no new privileges); the build is installed and
# rolled back when the hub does not answer /api/health afterwards. The
# installed hub runs as alfred and root never runs it, so whoever can stage a
# build gains nothing beyond alfred.
#
# From a signed build only, the systemd units and this helper are refreshed
# (`alfred host-file <name>`, built into the binary), so an installed hub picks
# up new service settings with its next update; they are put back with the
# previous build on a rollback.
#
#   apply-update.sh            install a staged build (alfred-update.service)
#   apply-update.sh --recover  boot-time repair (alfred.service ExecStartPre=, as root): when an update was cut
#                              off mid-way (power loss) and the status still says "installing", put the
#                              previous build (and unit files) back. Touches nothing else; always exits 0.
#
# Deliberately no `set -e`: every step checks its own result and records a status.
set -uo pipefail
# Tests only (scripts/test-update-helper.sh): a fake root file system and service user.
R="${ALFRED_HELPER_ROOT:-}"
USER_NAME="${ALFRED_HELPER_USER:-alfred}"
DIR=$R/var/lib/alfred/update
STAGED=$DIR/alfred
LIB=$R/usr/local/lib/alfred
BIN=$R/usr/local/bin/alfred
UNITS=$R/etc/systemd/system
CAND=$LIB/alfred.candidate
PREV=$LIB/alfred.prev
STATUS=$LIB/update-status.json
CONFIG=$R/var/lib/alfred/alfred.toml
KEY_FILE=$R/etc/alfred/release-key.pub
# The release public key (deploy/release-key.pub; scripts/release.sh checks they match).
RELEASE_KEY="${ALFRED_RELEASE_PUBKEY:-JHWPQoAaIY/FI3ud3K9Foy6+O0hjwEYS+itHza8FQqU=}"
HOST_FILES="alfred.service alfred-update.path alfred-update.service apply-update.sh"
MAX_BYTES=$((64 * 1024 * 1024))
HEALTH_TRIES=30
[ -z "$R" ] || HEALTH_TRIES="${ALFRED_HELPER_HEALTH_TRIES:-30}"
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
  for i in $(seq 1 "$HEALTH_TRIES"); do
    sleep 2
    if healthy; then
      sleep 3
      healthy && return 0
    fi
  done
  return 1
}

# >>> release signature check: the same text in scripts/get.sh and scripts/apply-update.sh
# (scripts/test-update-helper.sh checks that both copies match).
# ed25519_verify KEY MSG_FILE SIG_FILE: is SIG_FILE (base64, as `alfred release-sign` prints it) an
# Ed25519 signature of MSG_FILE's exact bytes by the release key KEY (base64, 32 bytes)?
# 0 = yes, 1 = no, 2 = this system has nothing to check it with (OpenSSL 3 or python3).
# A built-in RFC 8032 test vector first proves that OpenSSL can check Ed25519 at all.
ED25519_PY='
import sys, hashlib, base64
p = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
d = -121665 * pow(121666, p - 2, p) % p
I = pow(2, (p - 1) // 4, p)
def add(P, Q):
    A = (P[1] - P[0]) * (Q[1] - Q[0]) % p
    B = (P[1] + P[0]) * (Q[1] + Q[0]) % p
    C = 2 * P[3] * Q[3] * d % p
    D = 2 * P[2] * Q[2] % p
    E, F, G, H = B - A, D - C, D + C, B + A
    return (E * F % p, G * H % p, F * G % p, E * H % p)
def mul(s, P):
    Q = (0, 1, 1, 0)
    while s:
        if s & 1:
            Q = add(Q, P)
        P = add(P, P)
        s >>= 1
    return Q
def point(b):
    y = int.from_bytes(b, "little")
    sign = y >> 255
    y &= (1 << 255) - 1
    if y >= p:
        return None
    x2 = (y * y - 1) * pow(d * y * y + 1, p - 2, p) % p
    x = pow(x2, (p + 3) // 8, p)
    if (x * x - x2) % p:
        x = x * I % p
    if (x * x - x2) % p or (x == 0 and sign):
        return None
    if x & 1 != sign:
        x = p - x
    return (x, y, 1, x * y % p)
def same(P, Q):
    return (P[0] * Q[2] - Q[0] * P[2]) % p == 0 and (P[1] * Q[2] - Q[1] * P[2]) % p == 0
def ok(key, msg, sig):
    if len(key) != 32 or len(sig) != 64:
        return False
    A, R, S = point(key), point(sig[:32]), int.from_bytes(sig[32:], "little")
    if A is None or R is None or S >= L:
        return False
    G = point((4 * pow(5, p - 2, p) % p).to_bytes(32, "little"))
    h = int.from_bytes(hashlib.sha512(sig[:32] + key + msg).digest(), "little") % L
    return same(mul(S, G), add(R, mul(h, A)))
try:
    key = base64.b64decode(sys.argv[1], validate=True)
    sig = base64.b64decode(sys.argv[3], validate=True)
    msg = open(sys.argv[2], "rb").read()
    sys.exit(0 if ok(key, msg, sig) else 1)
except Exception:
    sys.exit(1)
'
ed25519_openssl() { # key msg_file sig_b64
  _ed="$(mktemp -d)" || return 1
  printf '%s\n' '-----BEGIN PUBLIC KEY-----' "MCowBQYDK2VwAyEA$1" '-----END PUBLIC KEY-----' >"$_ed/k.pem"
  _er=1
  if printf '%s' "$3" | openssl base64 -d -A >"$_ed/s" 2>/dev/null &&
    openssl pkeyutl -verify -pubin -inkey "$_ed/k.pem" -rawin -in "$2" -sigfile "$_ed/s" >/dev/null 2>&1; then
    _er=0
  fi
  rm -rf "$_ed"
  return $_er
}
ED25519_OPENSSL=""
ed25519_verify() {
  _ek="$(printf '%s' "$1" | tr -d ' \t\r\n')"
  _es="$(tr -d ' \t\r\n' 2>/dev/null <"$3")" || return 1
  case "$_ek" in "" | *[!A-Za-z0-9+/=]*) return 1 ;; esac
  case "$_es" in "" | *[!A-Za-z0-9+/=]*) return 1 ;; esac
  [ ${#_ek} -eq 44 ] && [ ${#_es} -eq 88 ] && [ -r "$2" ] || return 1
  if [ -z "$ED25519_OPENSSL" ]; then
    ED25519_OPENSSL=no
    if command -v openssl >/dev/null 2>&1 && _ev="$(mktemp)"; then
      printf r >"$_ev"
      ed25519_openssl PUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw= "$_ev" \
        kqAJqfDUyrhyDoILX2QlQKKye1QWUD+Ps3YiI+vbadoIWsHkPhWZbkWPNhPQ8R2MOHsurrQwKu6wDSkWErsMAA== && ED25519_OPENSSL=yes
      rm -f "$_ev"
    fi
  fi
  if [ "$ED25519_OPENSSL" = yes ]; then
    ed25519_openssl "$_ek" "$2" "$_es"
  elif command -v python3 >/dev/null 2>&1; then
    python3 -I -c "$ED25519_PY" "$_ek" "$2" "$_es" 2>/dev/null
  else
    return 2
  fi
}
# <<< release signature check

release_key() { # /etc/alfred/release-key.pub when root owns it (and its folder) and only root can write them
  local f
  f=$(find "$KEY_FILE" -prune -type f -user 0 ! -perm -020 ! -perm -002 2>/dev/null)
  if [ -n "$f" ] && [ -n "$(find "$(dirname "$KEY_FILE")" -prune -user 0 ! -perm -020 ! -perm -002 2>/dev/null)" ]; then
    tr -d ' \t\r\n' <"$f"
  else
    printf '%s' "$RELEASE_KEY"
  fi
}

sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }

check_signature() { # binary sigfile: 0 signed with the release key, 1 not, 2 no verifier on this system
  local stmt rc
  stmt=$(mktemp "$LIB/.statement.XXXXXX") || return 1
  printf 'alfred-upload-v1 sha256:%s' "$(sha256 "$1")" >"$stmt"
  ed25519_verify "$(release_key)" "$stmt" "$2"
  rc=$?
  rm -f "$stmt"
  return $rc
}

sandboxed() { # cmd...: as the service user, in a throwaway sandbox (no network, read-only system)
  if command -v systemd-run >/dev/null 2>&1 && [ -d "$R/run/systemd/system" ]; then
    systemd-run --quiet --wait --pipe --collect \
      -p User="$USER_NAME" -p Group="$USER_NAME" -p NoNewPrivileges=yes -p ProtectSystem=strict -p ProtectHome=yes \
      -p PrivateTmp=yes -p PrivateNetwork=yes -p PrivateDevices=yes -p CapabilityBoundingSet= \
      -p RestrictAddressFamilies=AF_UNIX -p RestrictNamespaces=yes -p RestrictSUIDSGID=yes -p LockPersonality=yes \
      -p ProtectKernelTunables=yes -p ProtectKernelModules=yes -p ProtectControlGroups=yes \
      -p RuntimeMaxSec=30 -- timeout 20 "$@"
  elif command -v setpriv >/dev/null 2>&1; then
    timeout 20 setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --init-groups --no-new-privs --inh-caps=-all -- "$@"
  else
    timeout 20 runuser -u "$USER_NAME" -- "$@"
  fi
}

host_dest() { case "$1" in apply-update.sh) echo "$LIB/apply-update.sh" ;; *) echo "$UNITS/$1" ;; esac; }

fetch_host_files() { # from the signature-checked candidate into $LIB/host.new; fails for a build without them
  local f out
  rm -rf "$LIB/host.new"
  mkdir -p "$LIB/host.new" || return 1
  for f in $HOST_FILES; do
    out="$LIB/host.new/$f"
    sandboxed "$CAND" host-file "$f" 2>/dev/null | head -c 262144 >"$out" || return 1
    case "$f" in
      *.sh) [ "$(head -c 2 "$out")" = '#!' ] || return 1 ;;
      *) grep -q '^\[Unit\]' "$out" || return 1 ;;
    esac
  done
}

install_host_files() { # the fetched files that differ; the replaced ones are kept in $LIB/host.prev
  local f dest mode units=0
  for f in $HOST_FILES; do
    dest=$(host_dest "$f")
    cmp -s "$LIB/host.new/$f" "$dest" && continue
    if [ -f "$dest" ]; then cp -p -- "$dest" "$LIB/host.prev/$f" || return 1; fi
    mode=0644
    [ "$f" = apply-update.sh ] && mode=0755
    # A new file next to the old one, then a rename: this very script keeps running from the old one.
    cp -- "$LIB/host.new/$f" "$dest.new" && chmod "$mode" "$dest.new" && sync "$dest.new" && mv -f "$dest.new" "$dest" || return 1
    case "$f" in *.sh) ;; *) units=1 ;; esac
  done
  rm -rf "$LIB/host.new"
  [ $units = 0 ] || systemctl daemon-reload
}

restore_host_files() { # put back what install_host_files replaced (reload = 1: tell systemd)
  local f n=0
  for f in "$LIB"/host.prev/*; do
    [ -f "$f" ] || continue
    cp -p -- "$f" "$(host_dest "${f##*/}").new" && mv -f "$(host_dest "${f##*/}").new" "$(host_dest "${f##*/}")" && n=$((n + 1))
  done
  [ "$n" -gt 0 ] && [ "${1:-0}" = 1 ] && systemctl daemon-reload
  return 0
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
  # Unit files read at this boot stay in effect until the next one; the restored ones count from then on.
  restore_host_files 0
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

# Read the staged files with alfred's permissions, then remove them (also
# breaks the PathExists trigger loop on every exit path).
rm -f "$CAND" "$CAND.sig"
runuser -u "$USER_NAME" -- cat -- "$STAGED" >"$CAND" 2>/dev/null
rc=$?
runuser -u "$USER_NAME" -- head -c 1024 -- "$STAGED.sig" >"$CAND.sig" 2>/dev/null || rm -f "$CAND.sig"
owner_allowed_unsigned=0
runuser -u "$USER_NAME" -- test -f "$STAGED.unsigned" 2>/dev/null && owner_allowed_unsigned=1
rm -f -- "$STAGED" "$STAGED.sig" "$STAGED.unsigned"
if [ $rc -ne 0 ] || [ ! -s "$CAND" ]; then
  rm -f "$CAND" "$CAND.sig"
  status failed "could not read the staged binary"
  exit 0
fi
chmod 0755 "$CAND"
SHA=$(sha256 "$CAND")
size=$(wc -c <"$CAND" | tr -d ' ')
if [ "$size" -gt "$MAX_BYTES" ] || ! is_elf "$CAND"; then
  rm -f "$CAND" "$CAND.sig"
  status rejected "not a Linux executable"
  exit 0
fi
# The release signature, checked here before anything runs the new build.
signed=0
if [ -s "$CAND.sig" ]; then
  check_signature "$CAND" "$CAND.sig"
  case $? in
    0) signed=1 ;;
    2) if [ $owner_allowed_unsigned = 0 ]; then
         rm -f "$CAND" "$CAND.sig"
         status rejected "cannot check release signatures on this device"
         exit 0
       fi ;;
    *) rm -f "$CAND" "$CAND.sig"
       status rejected "release signature does not match"
       exit 0 ;;
  esac
fi
rm -f "$CAND.sig"
if [ $signed = 0 ] && [ $owner_allowed_unsigned = 0 ]; then
  rm -f "$CAND"
  status rejected "not signed with the Alfred release key"
  exit 0
fi
[ $signed = 1 ] || logger -t alfred-update "installing an unsigned build (sha256 $SHA): allowed by the owner in Settings"
if ! version=$(sandboxed "$CAND" --version 2>/dev/null) || [[ "$version" != alfred* ]]; then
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
# Units and helper from a signed build only (a build from before they were built in has none: kept as they are).
refresh=0
if [ $signed = 1 ] && fetch_host_files; then refresh=1; fi
rm -rf "$LIB/host.prev"
mkdir -p "$LIB/host.prev"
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
if [ $refresh = 1 ] && ! install_host_files; then
  # Half-written unit files are worse than old ones: back to what was there.
  restore_host_files 1
  logger -t alfred-update "could not update the service files; keeping the current ones"
fi
systemctl restart alfred
if wait_healthy; then
  status installed "${version//\"/}"
  exit 0
fi
if ! swap_in "$PREV"; then
  status failed "new build did not start and the previous build could not be put back"
  exit 0
fi
restore_host_files 1
systemctl restart alfred
if wait_healthy; then
  status rolled_back "new build did not start; previous build restored"
else
  status failed "new build did not start and the previous build is not answering either"
fi
exit 0
