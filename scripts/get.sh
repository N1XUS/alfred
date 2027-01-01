#!/bin/sh
# Alfred installer. Installs or upgrades the Alfred hub as a systemd service.
#
#   curl -fsSL https://github.com/@REPO@/releases/latest/download/install.sh | sudo sh
#
# Options: see usage() below (`-h`; after `sh -s --` when piped, e.g. `| sudo sh -s -- -h`).
# scripts/install.sh (install from a local build) is a thin wrapper around --binary / --archive.
#
# Downloads use the GitHub Releases layout:
#   <base>/latest/download/<asset>      newest release
#   <base>/download/v<version>/<asset>  a given release
# with assets alfred-linux-<arch>.tar.gz, its .sig and SHA256SUMS.
#
# What it does: downloads the build for this CPU, checks its SHA-256 and its release
# signature (Ed25519, with the release key built in below), creates an
# unprivileged `alfred` user, installs /usr/local/bin/alfred plus the systemd units,
# starts the hub and waits until it answers. An upgrade keeps the previous binary
# and puts it back if the new one does not come up. Your settings and history
# live in /var/lib/alfred and are never touched by an upgrade.
#
# Everything is inside main(), called on the last line, so a download cut short
# runs nothing.

set -eu

BASE_URL="${ALFRED_BASE_URL:-https://github.com/@REPO@/releases}"
BASE_URL="${BASE_URL%/}"
VERSION="${ALFRED_VERSION:-latest}"
ACTION=install
PURGE=0
ARCHIVE=""
LOCAL_BIN=""
MIN_FREE_MB=50

BIN=/usr/local/bin/alfred
LIB=/usr/local/lib/alfred
DATA=/var/lib/alfred
UNITS=/etc/systemd/system
TMP=""
# The release public key (deploy/release-key.pub; scripts/release.sh checks they match). A download is
# installed only with a valid signature by it. ALFRED_RELEASE_PUBKEY: a self-hosted release's key.
RELEASE_KEY="${ALFRED_RELEASE_PUBKEY:-JHWPQoAaIY/FI3ud3K9Foy6+O0hjwEYS+itHza8FQqU=}"

FETCH_PID=""
STEP=0
STEPS=4
START=""

# Output: colours only on a terminal and without NO_COLOR (https://no-color.org). Progress bars
# and in-place counters only on a terminal; piped or in CI every update is a plain line.
TTY_OUT=0 TTY_ERR=0
if [ "${TERM:-}" != dumb ]; then
  [ -t 1 ] && TTY_OUT=1
  [ -t 2 ] && TTY_ERR=1
fi
if [ $TTY_OUT = 1 ] && [ -z "${NO_COLOR:-}" ]; then
  B="$(printf '\033[1m')" D="$(printf '\033[2m')" R="$(printf '\033[31m')" G="$(printf '\033[32m')" N="$(printf '\033[0m')"
else
  B="" D="" R="" G="" N=""
fi
say() { printf '%s\n' "$*"; }
info() { printf '  %s\n' "$*"; }
step() { # one numbered step of the install
  STEP=$((STEP + 1))
  printf '\n%sStep %s/%s:%s %s\n' "$B" "$STEP" "$STEPS" "$N" "$*"
}
ok() { printf '  %s✓%s %s\n' "$G" "$N" "$*"; }
die() {
  printf '%sError:%s %s\n' "$R" "$N" "$*" >&2
  exit 1
}
warn() { printf '  %s!%s %s\n' "$R" "$N" "$*"; }
cleanup() {
  [ -n "$FETCH_PID" ] && kill "$FETCH_PID" 2>/dev/null
  [ -n "$TMP" ] && rm -rf "$TMP"
}

now_s() { # seconds since the epoch, or nothing where date has no %s
  t="$(date +%s 2>/dev/null)" || t=""
  case "$t" in "" | *[!0-9]*) t="" ;; esac
  echo "$t"
}
since() { # human duration since $1 (from now_s); empty if unknown
  t="$(now_s)"
  [ -n "$1" ] && [ -n "$t" ] || return 0
  e=$((t - $1))
  if [ $e -ge 60 ]; then echo "$((e / 60)) min $((e % 60)) s"; else echo "$e s"; fi
}
mb() { awk -v b="$1" 'BEGIN { printf "%.1f MB", b / 1000000 }'; }

usage() {
  cat <<'EOF'
Alfred installer: installs or upgrades the Alfred hub as a systemd service.

  curl -fsSL https://github.com/@REPO@/releases/latest/download/install.sh | sudo sh
  ... | sudo sh -s -- [options]

Options:
  --version X     install version X instead of the latest
  --archive FILE  install from a local release archive (alfred-linux-<arch>.tar.gz); no download
  --binary FILE   install a local alfred binary; the units and update helper come from the
                  repository checkout this script lives in (scripts/, deploy/hub/)
  --uninstall     stop and remove Alfred; keeps your data (/var/lib/alfred) and secrets (/etc/alfred/env)
  --purge         remove Alfred and also delete /var/lib/alfred, /etc/alfred and the alfred
                  service user (an existing alfred login account is kept)
  -h, --help      this help

Env: ALFRED_VERSION, ALFRED_ARCH (armv7 | aarch64 | x86_64, overrides detection),
     ALFRED_BASE_URL (a GitHub-style releases URL; default: this project's GitHub Releases),
     ALFRED_RELEASE_PUBKEY (the release key of such a self-hosted release),
     ALFRED_INSECURE_SKIP_SIGNATURE=1 (experts only: install a download without a release
     signature, or where neither OpenSSL 3 nor python3 can check one).
The hub's HTTP port is [http] port in /var/lib/alfred/alfred.toml (default 8123).
EOF
}

has() { command -v "$1" >/dev/null 2>&1; }

local_url() { # plain http is allowed only for a server on this machine (testing a release)
  case "$1" in http://127.0.0.1[:/]* | http://localhost[:/]*) return 0 ;; *) return 1 ;; esac
}

fetch() { # url dest
  if has curl; then
    if local_url "$1"; then proto='=http'; else proto='=https'; fi
    curl -fsSL --proto "$proto" --tlsv1.2 --retry 3 --connect-timeout 15 -o "$2" "$1"
  elif has wget; then
    if local_url "$1"; then wget -q -O "$2" "$1"; else wget -q --https-only -O "$2" "$1"; fi
  else
    die "need curl or wget to download Alfred"
  fi
}

fetch_progress() { # url dest [bytes]: fetch with visible progress (the release archive is tens of MB)
  if [ $TTY_ERR = 1 ]; then
    if has curl; then
      if local_url "$1"; then proto='=http'; else proto='=https'; fi
      curl -fL --progress-bar --proto "$proto" --tlsv1.2 --retry 3 --connect-timeout 15 -o "$2" "$1"
      return
    elif has wget && wget --help 2>&1 | grep -q -- --show-progress; then
      if local_url "$1"; then wget -q --show-progress -O "$2" "$1"; else wget -q --show-progress --https-only -O "$2" "$1"; fi
      return
    fi
  fi
  # Not a terminal (piped, CI, a log) or no progress bar: a plain line with the size so far.
  fetch "$1" "$2" &
  FETCH_PID=$!
  n=0
  while kill -0 "$FETCH_PID" 2>/dev/null; do
    sleep 1
    n=$((n + 1))
    if [ $((n % 10)) -eq 0 ] && [ -f "$2" ]; then
      got="$(wc -c <"$2" | tr -d ' ')"
      if [ -n "${3:-}" ] && [ "$3" -gt 0 ]; then
        info "… $(mb "$got") of $(mb "$3") ($((got * 100 / $3))%, $n s)"
      else
        info "… $(mb "$got") so far ($n s)"
      fi
    fi
  done
  rc=0
  wait "$FETCH_PID" || rc=$?
  FETCH_PID=""
  return $rc
}

release_info() { # dl asset: "version size" from the release's release.json (best effort; empty when missing)
  fetch "$1/release.json" "$TMP/release.json" 2>/dev/null || return 0
  v="$(sed -n 's/^[[:space:]]*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$TMP/release.json" | head -1)"
  z="$(grep -F "\"file\": \"$2\"" "$TMP/release.json" | sed -n 's/.*"size"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' | head -1)"
  case "$v" in *[!0-9A-Za-z.+-]* | "") v="" ;; esac
  case "$z" in *[!0-9]* | "") z="" ;; esac
  echo "${v:--} ${z:--}"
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

check_release_signature() { # file sigfile: dies unless the file carries a valid release signature
  if [ ! -s "$2" ]; then
    [ "${ALFRED_INSECURE_SKIP_SIGNATURE:-0}" = 1 ] || die "the release has no signature for $(basename "$1") ($(basename "$2")); not installing it.
Unsigned builds install only with ALFRED_INSECURE_SKIP_SIGNATURE=1 (experts only)."
    warn "No release signature; installing anyway (ALFRED_INSECURE_SKIP_SIGNATURE=1)"
    return 0
  fi
  printf 'alfred-upload-v1 sha256:%s' "$(sha256 "$1")" >"$2.statement"
  rc=0
  ed25519_verify "$RELEASE_KEY" "$2.statement" "$2" || rc=$?
  rm -f "$2.statement"
  case $rc in
    0) return 0 ;;
    2)
      [ "${ALFRED_INSECURE_SKIP_SIGNATURE:-0}" = 1 ] || die "cannot check the release signature here: needs OpenSSL 3 or python3.
Install one (e.g. apt install python3-minimal) and run this again; ALFRED_INSECURE_SKIP_SIGNATURE=1 skips the check (experts only)."
      warn "Release signature not checked: no OpenSSL 3 or python3 (ALFRED_INSECURE_SKIP_SIGNATURE=1)"
      return 0
      ;;
    *) die "release signature check failed for $(basename "$1") (not published with the Alfred release key, or tampered with)" ;;
  esac
}

sha256() {
  if has sha256sum; then
    sha256sum "$1" | awk '{print $1}'
  elif has shasum; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    die "need sha256sum to verify the download"
  fi
}

detect_arch() {
  case "${ALFRED_ARCH:-}" in
    armv7 | aarch64 | x86_64) echo "$ALFRED_ARCH"; return 0 ;;
    "") ;;
    *) die "ALFRED_ARCH must be armv7, aarch64 or x86_64" ;;
  esac
  m="$(uname -m)"
  case "$m" in
    armv7l | armv8l) echo armv7 ;;
    aarch64 | arm64)
      # 64-bit kernel with a 32-bit userland (older Raspberry Pi OS): use the 32-bit build.
      if has dpkg && [ "$(dpkg --print-architecture 2>/dev/null)" = armhf ]; then echo armv7; else echo aarch64; fi
      ;;
    x86_64 | amd64) echo x86_64 ;;
    armv6l) die "this is an ARMv6 board (Raspberry Pi 1 / Zero). Alfred needs a Raspberry Pi 2 or newer." ;;
    *) die "unsupported CPU: $m (supported: ARMv7, ARM64, x86_64)" ;;
  esac
}

hub_port() { # [http] port from the hub config, default 8123 (same parser as apply-update.sh)
  p=""
  [ -r "$DATA/alfred.toml" ] && p="$(awk '
    /^[[:space:]]*\[/ { s = ($0 ~ /^[[:space:]]*\[http\][[:space:]]*(#.*)?$/) }
    s && /^[[:space:]]*port[[:space:]]*=/ { sub(/^[^=]*=[[:space:]]*/, ""); sub(/[^0-9].*$/, ""); print; exit }
  ' "$DATA/alfred.toml" 2>/dev/null)"
  case "$p" in "" | *[!0-9]*) p=8123 ;; esac
  echo "$p"
}

free_mb() { # free MiB on the filesystem holding $1 (nearest existing parent)
  d="$1"
  while [ ! -d "$d" ]; do d="$(dirname "$d")"; done
  df -Pk "$d" 2>/dev/null | awk 'NR == 2 {print int($4 / 1024)}'
}

preflight() { # bin_bytes; nothing has been changed yet when this fails
  # Port: free, or held by our own hub (an upgrade).
  if has ss; then
    holder="$(ss -Hltnp "sport = :$PORT" 2>/dev/null)"
    if [ -n "$holder" ] && ! printf '%s' "$holder" | grep -q '"alfred"'; then
      die "port $PORT is already in use by another program:
$holder
Stop it, or set another [http] port in $DATA/alfred.toml, then run this again."
    fi
  fi
  # Disk: new binary + the kept previous one + a temporary copy, and room for the database to grow.
  need=$((($1 * 3) / 1048576 + 10))
  have="$(free_mb "$BIN")"
  [ -z "$have" ] || [ "$have" -ge "$need" ] || die "not enough disk space for $BIN: ${have} MiB free, ${need} MiB needed"
  have="$(free_mb "$DATA")"
  [ -z "$have" ] || [ "$have" -ge "$MIN_FREE_MB" ] || die "not enough disk space for $DATA: ${have} MiB free, at least ${MIN_FREE_MB} MiB needed"
  # Clock: a Pi has no real-time clock; schedules, certificates and history need the right time.
  if has timedatectl; then
    synced="$(timedatectl show -p NTPSynchronized --value 2>/dev/null || true)"
    if [ "$synced" = no ]; then
      warn "The system clock is not synchronised yet (timedatectl: NTPSynchronized=no; now: $(date -u '+%Y-%m-%d %H:%M UTC'))."
      say "  Alfred installs anyway; schedules and sign-ins need the right time. Check: timedatectl status"
    fi
  fi
}

swap_in() { # src: atomically replace $BIN (copy next to it, flush, rename)
  rm -f "$BIN.new"
  cp -f "$1" "$BIN.new" && chmod 0755 "$BIN.new" && sync && mv -f "$BIN.new" "$BIN" && sync
}

health() { # the hub's own report
  url="http://127.0.0.1:$PORT/api/health"
  if has curl; then
    curl -fsS --max-time 3 "$url" 2>/dev/null
  elif has wget; then
    wget -q -T 3 -O - "$url" 2>/dev/null
  else
    return 1
  fi
}

healthy() { health | grep -q '"status":"ok"'; }

wait_healthy() { # up to ~90 s: a Pi 2 takes a while on first start
  i=0
  while [ $i -lt 45 ]; do
    if healthy; then
      [ $TTY_OUT = 1 ] && [ $i -gt 0 ] && printf '\r%60s\r' ''
      return 0
    fi
    sleep 2
    i=$((i + 1))
    if [ $TTY_OUT = 1 ]; then
      printf '\r  waiting for it to answer… %s s (up to 90 s)' $((i * 2))
    elif [ $((i % 5)) -eq 0 ]; then
      info "still starting… $((i * 2)) s (up to 90 s)"
    fi
  done
  [ $TTY_OUT = 1 ] && printf '\n'
  return 1
}

# The hub answers "ok" with "starting":true while it checks a database that was not closed cleanly:
# the new build runs, but nothing works yet. Wait for it, and tell how long it takes.
# 0 = ready, 1 = it stopped answering for ~90 s, 2 = still checking after 30 minutes.
wait_ready() {
  silent=0 waited=0 told=0
  while [ $waited -lt 1800 ]; do
    report="$(health)" || report=""
    case "$report" in
      *'"starting":true'*)
        silent=0
        if [ $told = 0 ]; then
          told=1
          [ $TTY_OUT = 1 ] && printf '\r%60s\r' ''
          info "Alfred runs, and first checks its stored data: it was not closed cleanly last time."
          info "On a Raspberry Pi this can take 10 minutes or more. Leave it plugged in and do not restart it."
        fi
        ;;
      *'"status":"ok"'*)
        [ $TTY_OUT = 1 ] && [ $told = 1 ] && printf '\r%60s\r' ''
        return 0
        ;;
      *)
        silent=$((silent + 1))
        if [ $silent -ge 45 ]; then
          [ $TTY_OUT = 1 ] && printf '\n'
          return 1
        fi
        ;;
    esac
    sleep 2
    waited=$((waited + 2))
    if [ $told = 1 ]; then
      if [ $TTY_OUT = 1 ]; then
        printf '\r  checking stored data… %s min %s s ' $((waited / 60)) $((waited % 60))
      elif [ $((waited % 60)) -eq 0 ]; then
        info "still checking stored data… $((waited / 60)) min"
      fi
    fi
  done
  [ $TTY_OUT = 1 ] && printf '\n'
  return 2
}

as_alfred() { # run a command as the alfred user
  if has runuser; then
    runuser -u alfred -- "$@"
  elif has setpriv; then
    setpriv --reuid=alfred --regid=alfred --init-groups -- "$@"
  else
    su -s /bin/sh alfred -c "$*"
  fi
}

user_field() { # passwd field N (6 home, 7 shell) of the alfred account
  { getent passwd alfred 2>/dev/null || grep '^alfred:' /etc/passwd 2>/dev/null; } | head -1 | cut -d: -f"$1"
}

service_user() { # the alfred account is the one this installer creates: home $DATA, no login shell
  [ "$(user_field 6)" = "$DATA" ] || return 1
  case "$(user_field 7)" in */nologin | */false) return 0 ;; *) return 1 ;; esac
}

ensure_user() {
  if ! id alfred >/dev/null 2>&1; then
    nologin=/usr/sbin/nologin
    [ -x "$nologin" ] || nologin=/sbin/nologin
    useradd --system --home-dir "$DATA" --no-create-home --shell "$nologin" alfred
    info "Created the alfred service user (no login, home $DATA)"
  elif service_user; then
    info "Using the existing alfred service user"
  else
    info "Using the existing alfred account (home $(user_field 6)); Alfred runs as it"
  fi
  # dialout: Zigbee / Z-Wave USB sticks; gpio: Raspberry Pi GPIO; bluetooth: BLE sensors.
  for g in dialout gpio bluetooth; do
    if getent group "$g" >/dev/null 2>&1; then usermod -aG "$g" alfred; fi
  done
  install -d -o alfred -g alfred -m 0750 "$DATA" "$DATA/update"
  install -d -m 0755 /etc/alfred "$LIB"
  [ -f /etc/alfred/env ] || install -m 0600 /dev/null /etc/alfred/env
}

lan_address() {
  ip="$(hostname -I 2>/dev/null | awk '{print $1}')"
  [ -n "$ip" ] || ip="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for (i = 1; i < NF; i++) if ($i == "src") print $(i + 1)}')"
  echo "$ip"
}

header() { # what is about to happen, before anything is downloaded or changed
  say ""
  say "${B}Alfred installer${N}"
  if [ -n "$current" ]; then
    info "Upgrading:   Alfred $current → $1 (settings and history are kept)"
  else
    info "Installing:  Alfred $1"
  fi
  info "Program:     $BIN, started by systemd as alfred.service"
  info "Your data:   $DATA (kept on upgrade and uninstall)"
  info "Takes:       $2"
}

install_alfred() {
  [ "$(uname -s)" = Linux ] || die "Alfred installs on Linux (Raspberry Pi OS, Debian, Ubuntu…)."
  [ "$(id -u)" -eq 0 ] || die "run as root: curl -fsSL $BASE_URL/latest/download/install.sh | sudo sh"
  has useradd || die "need useradd (package: passwd)"
  [ -z "$ARCHIVE" ] || [ -z "$LOCAL_BIN" ] || die "use --archive or --binary, not both"
  START="$(now_s)"

  TMP="$(mktemp -d)"
  trap cleanup EXIT
  trap 'cleanup; exit 130' INT TERM
  mkdir "$TMP/pkg"

  current=""
  # As the hub's user: root never runs the installed build (the hub can stage updates for it).
  if [ -x "$BIN" ] && id alfred >/dev/null 2>&1; then current="$(as_alfred "$BIN" --version 2>/dev/null | awk '{print $NF}')" || current=""; fi

  if [ -n "$LOCAL_BIN" ]; then
    # A local build plus the units and update helper from this repository checkout.
    [ -f "$LOCAL_BIN" ] || die "no such file: $LOCAL_BIN"
    src="$(cd "$(dirname "$0")/.." 2>/dev/null && pwd)" || src=""
    [ -n "$src" ] && [ -f "$src/scripts/apply-update.sh" ] && [ -f "$src/deploy/hub/alfred.service" ] ||
      die "--binary needs scripts/apply-update.sh and deploy/hub/*.service next to this script (a repository checkout); or use --archive"
    header "local build $LOCAL_BIN ($(uname -m))" "about a minute"
    step "Preparing the local build"
    pkg="$TMP/pkg/alfred-local"
    mkdir -p "$pkg/systemd"
    cp "$LOCAL_BIN" "$pkg/alfred"
    cp "$src/scripts/apply-update.sh" "$pkg/"
    cp "$src/deploy/hub/alfred.service" "$src/deploy/hub/alfred-update.path" "$src/deploy/hub/alfred-update.service" "$pkg/systemd/"
    VERSION=local
  else
    has tar || die "need tar"
    if [ -n "$ARCHIVE" ]; then
      [ -f "$ARCHIVE" ] || die "no such file: $ARCHIVE"
      header "from $ARCHIVE ($(uname -m))" "about a minute"
      step "Unpacking $ARCHIVE ($(mb "$(wc -c <"$ARCHIVE")"))"
      # A local file is the user's choice; its signature (alfred-linux-<arch>.tar.gz.sig) is checked when it is next to it.
      if [ -f "$ARCHIVE.sig" ]; then
        check_release_signature "$ARCHIVE" "$ARCHIVE.sig"
        ok "Signed with the Alfred release key"
      fi
      tar -xzf "$ARCHIVE" -C "$TMP/pkg" || die "$ARCHIVE is not a release archive (.tar.gz)"
    else
      case "$BASE_URL" in
        https://*) ;;
        *) local_url "$BASE_URL" || die "download location must be https:// (got: $BASE_URL)" ;;
      esac
      arch="$(detect_arch)"
      VERSION="${VERSION#v}"
      case "$VERSION" in *[!0-9A-Za-z.+-]* | "") die "bad version: $VERSION" ;; esac
      if [ "$VERSION" = latest ]; then dl="$BASE_URL/latest/download"; else dl="$BASE_URL/download/v$VERSION"; fi
      asset="alfred-linux-$arch.tar.gz"
      rel="$(release_info "$dl" "$asset")"
      newest="${rel% *}" size="${rel#* }"
      [ "$newest" != - ] || newest=""
      [ "$size" != - ] || size=""
      if [ "$VERSION" = latest ]; then shown="${newest:+$newest }(newest release)"; else shown="$VERSION"; fi
      # A Raspberry Pi 2 downloaded the 23 MB release at about 75 KB/s (5 minutes).
      what="" mins=""
      if [ -n "$size" ]; then
        what="$(mb "$size")"
        mins=$(((size / 75000 + 30) / 60))
        [ "$mins" -ge 1 ] || mins=1
      fi
      if [ "$arch" = armv7 ] && [ -n "$mins" ]; then
        est="about $((mins + 1)) minutes on a Raspberry Pi 2, mostly the $what download; less on a newer board"
      elif [ "$arch" = armv7 ]; then
        est="about 5–7 minutes on a Raspberry Pi 2, mostly the download; less on a newer board"
      else
        est="a few minutes at most, mostly the${what:+ $what} download"
      fi
      STEPS=6
      header "$shown for $arch" "$est"

      step "Downloading Alfred for $arch${what:+ ($what)}"
      info "from $dl/$asset"
      if [ "$arch" = armv7 ] && [ -n "$mins" ]; then info "about $mins minutes on a Raspberry Pi 2; progress below"; fi
      t0="$(now_s)"
      fetch_progress "$dl/$asset" "$TMP/$asset" "$size" || die "no Alfred $VERSION build for $arch at $dl/"
      took="$(since "$t0")"
      ok "Downloaded $(mb "$(wc -c <"$TMP/$asset")")${took:+ in $took}"

      step "Checking the download is complete and unaltered (SHA-256, release signature)"
      fetch "$dl/SHA256SUMS" "$TMP/SHA256SUMS" || die "could not download checksums from $dl/"
      want="$(awk -v f="$asset" '$2 == f || $2 == "*" f {print $1}' "$TMP/SHA256SUMS")"
      [ -n "$want" ] || die "$asset is not listed in SHA256SUMS"
      got="$(sha256 "$TMP/$asset")"
      [ "$want" = "$got" ] || die "checksum mismatch for $asset (download corrupted or tampered with)"
      ok "Checksum matches the release's SHA256SUMS"
      fetch "$dl/$asset.sig" "$TMP/$asset.sig" 2>/dev/null || rm -f "$TMP/$asset.sig"
      check_release_signature "$TMP/$asset" "$TMP/$asset.sig"
      [ -s "$TMP/$asset.sig" ] && ok "Signed with the Alfred release key"

      step "Unpacking"
      tar -xzf "$TMP/$asset" -C "$TMP/pkg"
    fi
    pkg="$TMP/pkg/$(ls "$TMP/pkg" | head -1)"
    [ -f "$pkg/VERSION" ] && VERSION="$(tr -d ' \r\n' <"$pkg/VERSION")"
    case "$VERSION" in *[!0-9A-Za-z.+-]* | "") die "bad version in archive: $VERSION" ;; esac
  fi

  shown="$VERSION"
  [ "$VERSION" = local ] && shown="(local build)"
  if [ -n "$current" ]; then
    ok "Upgrading Alfred $current → $shown"
  else
    ok "Installing Alfred $shown"
  fi
  for f in alfred apply-update.sh systemd/alfred.service systemd/alfred-update.path systemd/alfred-update.service; do
    [ -f "$pkg/$f" ] || die "archive is missing $f"
  done

  PORT="$(hub_port)"
  step "Checking this system: port $PORT, disk space, clock"
  preflight "$(wc -c <"$pkg/alfred" | tr -d ' ')"
  ok "Ready to install (nothing has been changed so far)"

  step "Installing the program and the alfred.service"
  ensure_user

  # Sanity-check the new build as the unprivileged user before it goes anywhere near root.
  info "Test-running the new build as the alfred user"
  install -m 0755 "$pkg/alfred" "$LIB/alfred.new"
  newver="$(as_alfred "$LIB/alfred.new" --version 2>/dev/null)" || {
    rm -f "$LIB/alfred.new"
    die "the new build does not run on this system"
  }
  if [ "$VERSION" = local ]; then
    VERSION="$(printf '%s' "$newver" | awk '{print $NF}')"
    case "$VERSION" in *[!0-9A-Za-z.+-]* | "") VERSION=local ;; esac
  fi

  has_systemd=0
  [ -d /run/systemd/system ] && has_systemd=1

  # Block the no-sudo update helper while we swap, and drop a stale "installing" status
  # (an update cut off earlier): the boot-time repair would otherwise undo this install.
  if has flock; then
    exec 9>"$LIB/.lock"
    flock -w 120 9 || die "an update is being installed right now; try again in a few minutes"
  fi
  if grep -q '"state":"installing"' "$LIB/update-status.json" 2>/dev/null; then rm -f "$LIB/update-status.json"; fi

  if [ $has_systemd = 1 ] && systemctl is-active --quiet alfred 2>/dev/null; then
    info "Stopping the running hub"
    systemctl stop alfred
  fi
  if [ -x "$BIN" ]; then
    cp -f "$BIN" "$LIB/alfred.prev.tmp" && sync && mv -f "$LIB/alfred.prev.tmp" "$LIB/alfred.prev" ||
      die "could not keep a copy of the current build in $LIB (disk full?); nothing changed"
    info "Kept the current build in $LIB/alfred.prev, to roll back to"
  fi
  swap_in "$LIB/alfred.new" || die "could not install $BIN (disk full?)"
  rm -f "$LIB/alfred.new"
  install -m 0755 "$pkg/apply-update.sh" "$LIB/apply-update.sh"
  install -m 0644 "$pkg/systemd/alfred.service" "$pkg/systemd/alfred-update.path" "$pkg/systemd/alfred-update.service" "$UNITS/"
  ok "Installed $BIN and the systemd units"

  if [ $has_systemd = 0 ]; then
    step "Starting Alfred: skipped, no systemd here"
    say ""
    say "Alfred was installed but not started. Run it with:"
    say "  sudo -u alfred ALFRED_CONFIG=$DATA ALFRED_DEMO=0 $BIN run"
    return 0
  fi

  step "Starting Alfred and waiting until it answers (the first start on a Pi 2 can take a minute)"
  systemctl daemon-reload
  systemctl enable --quiet alfred
  systemctl enable --now --quiet alfred-update.path
  systemctl restart alfred
  ready=1
  if wait_healthy; then
    ready=0
    wait_ready || ready=$?
  fi
  if [ $ready = 0 ]; then
    ok "Alfred $VERSION is running"
  elif [ $ready = 2 ]; then
    warn "Alfred $VERSION is installed and still checks its stored data. It opens by itself when that is done."
  elif [ -f "$LIB/alfred.prev" ] && [ -n "$current" ]; then
    warn "The new version did not start; restoring $current"
    systemctl stop alfred || true
    swap_in "$LIB/alfred.prev" || die "could not restore $LIB/alfred.prev; see: journalctl -u alfred -n 50"
    systemctl start alfred
    if wait_healthy; then
      if wait_ready; then
        ok "Alfred $current is running again"
      else
        warn "Alfred $current is back, but not ready yet"
      fi
    fi
    die "upgrade to $VERSION failed; see: journalctl -u alfred -n 50"
  else
    die "Alfred did not start; see: journalctl -u alfred -n 50"
  fi

  host="$(hostname 2>/dev/null || echo alfred)"
  ip="$(lan_address)"
  took="$(since "$START")"
  say ""
  say "${G}${B}Done${N}${took:+ in $took}. Alfred $VERSION is installed and starts with this computer."
  say ""
  say "${B}Open Alfred:${N}  http://$host.local:$PORT"
  [ -n "$ip" ] && say "          or  http://$ip:$PORT"
  if [ -z "$current" ]; then
    say ""
    say "The first person to open it creates the owner account."
    say "From another device it asks for a one-time setup code:"
    say "  sudo -u alfred alfred setup-code"
    say "  ${D}(older builds: journalctl -u alfred | grep -i 'setup code')${N}"
  fi
  say ""
  say "${B}Useful commands${N}"
  say "  Status:     systemctl status alfred"
  say "  Logs:       journalctl -u alfred -f"
  say "  Update:     Settings → System in Alfred, or run this installer again"
  say "  Uninstall:  curl -fsSL $BASE_URL/latest/download/install.sh | sudo sh -s -- --uninstall"
  say "              ${D}(keeps your data; --purge instead also deletes $DATA)${N}"
}

uninstall_alfred() {
  [ "$(id -u)" -eq 0 ] || die "run as root: sudo sh -s -- --uninstall"
  say "Removing Alfred"
  if [ -d /run/systemd/system ]; then
    systemctl disable --now --quiet alfred-update.path 2>/dev/null || true
    systemctl disable --now --quiet alfred 2>/dev/null || true
  fi
  rm -f "$UNITS/alfred.service" "$UNITS/alfred-update.path" "$UNITS/alfred-update.service" "$BIN"
  rm -rf "$LIB"
  [ -d /run/systemd/system ] && systemctl daemon-reload
  if [ $PURGE = 1 ]; then
    rm -rf "$DATA" /etc/alfred
    # Only the service user this installer creates. An `alfred` account that is a person's
    # login (home in /home, a real shell; often the Pi's own SSH user) is never deleted.
    if id alfred >/dev/null 2>&1; then
      if service_user; then
        userdel alfred 2>/dev/null || true
      else
        info "Kept the alfred account: it is a login account (home $(user_field 6)), not the service user this installer creates"
      fi
    fi
    ok "Alfred and all its data removed"
  else
    ok "Alfred removed. Kept (reinstalling picks them up again):"
    say "  $DATA          settings, history, backups"
    say "  /etc/alfred/env          secrets (API keys)"
    id alfred >/dev/null 2>&1 && service_user && say "  user alfred"
    say "Remove them too with: --purge"
  fi
}

main() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --version) [ $# -ge 2 ] || die "--version needs a value"; VERSION="$2"; shift 2 ;;
      --version=*) VERSION="${1#*=}"; shift ;;
      --archive) [ $# -ge 2 ] || die "--archive needs a file"; ARCHIVE="$2"; shift 2 ;;
      --archive=*) ARCHIVE="${1#*=}"; shift ;;
      --binary) [ $# -ge 2 ] || die "--binary needs a file"; LOCAL_BIN="$2"; shift 2 ;;
      --binary=*) LOCAL_BIN="${1#*=}"; shift ;;
      --port | --port=*) die "--port is gone: the port comes from [http] port in $DATA/alfred.toml (default 8123)" ;;
      --uninstall) ACTION=uninstall; shift ;;
      --purge) ACTION=uninstall; PURGE=1; shift ;;
      -h | --help) usage; exit 0 ;;
      *) die "unknown option: $1 (see -h)" ;;
    esac
  done
  if [ $ACTION = uninstall ]; then uninstall_alfred; else install_alfred; fi
}

# ALFRED_GET_NO_MAIN=1: only define the functions (scripts/test-update-helper.sh, the release image workflow).
[ "${ALFRED_GET_NO_MAIN:-0}" = 1 ] || main "$@"
