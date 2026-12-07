#!/bin/sh
# Alfred installer. Installs or upgrades the Alfred hub as a systemd service.
#
#   curl -fsSL https://github.com/@REPO@/releases/latest/download/install.sh | sudo sh
#
# Options (after `sh -s --` when piped, e.g. `| sudo sh -s -- --version 0.1.0`):
#   --version X   install version X instead of the latest
#   --uninstall   stop and remove Alfred; keeps your data in /var/lib/alfred
#   --purge       with --uninstall: also delete /var/lib/alfred and the alfred user
#   --port N      HTTP port to check after starting (default 8123)
# Env: ALFRED_VERSION, ALFRED_ARCH (armv7 | aarch64 | x86_64, overrides detection),
# ALFRED_BASE_URL (a GitHub-style releases URL; default: this project's GitHub Releases).
#
# Downloads use the GitHub Releases layout:
#   <base>/latest/download/<asset>      newest release
#   <base>/download/v<version>/<asset>  a given release
# with assets alfred-linux-<arch>.tar.gz and SHA256SUMS.
#
# What it does: downloads the build for this CPU, checks its SHA-256, creates an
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
PORT=8123
ACTION=install
PURGE=0

BIN=/usr/local/bin/alfred
LIB=/usr/local/lib/alfred
DATA=/var/lib/alfred
UNITS=/etc/systemd/system
TMP=""

if [ -t 1 ]; then
  B="$(printf '\033[1m')" D="$(printf '\033[2m')" R="$(printf '\033[31m')" G="$(printf '\033[32m')" N="$(printf '\033[0m')"
else
  B="" D="" R="" G="" N=""
fi
say() { printf '%s\n' "$*"; }
step() { printf '%s→%s %s\n' "$B" "$N" "$*"; }
ok() { printf '%s✓%s %s\n' "$G" "$N" "$*"; }
die() {
  printf '%sError:%s %s\n' "$R" "$N" "$*" >&2
  exit 1
}
cleanup() { [ -n "$TMP" ] && rm -rf "$TMP"; }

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

healthy() {
  url="http://127.0.0.1:$PORT/api/health"
  if has curl; then
    curl -fsS --max-time 3 "$url" 2>/dev/null | grep -q '"status":"ok"'
  elif has wget; then
    wget -q -T 3 -O - "$url" 2>/dev/null | grep -q '"status":"ok"'
  else
    return 1
  fi
}

wait_healthy() { # up to ~90 s: a Pi 2 takes a while on first start
  i=0
  while [ $i -lt 45 ]; do
    if healthy; then return 0; fi
    sleep 2
    i=$((i + 1))
  done
  return 1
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

ensure_user() {
  if ! id alfred >/dev/null 2>&1; then
    nologin=/usr/sbin/nologin
    [ -x "$nologin" ] || nologin=/sbin/nologin
    useradd --system --home-dir "$DATA" --no-create-home --shell "$nologin" alfred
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

install_alfred() {
  [ "$(uname -s)" = Linux ] || die "Alfred installs on Linux (Raspberry Pi OS, Debian, Ubuntu…)."
  [ "$(id -u)" -eq 0 ] || die "run as root: curl -fsSL $BASE_URL/latest/download/install.sh | sudo sh"
  case "$BASE_URL" in
    https://*) ;;
    *) local_url "$BASE_URL" || die "download location must be https:// (got: $BASE_URL)" ;;
  esac
  has tar || die "need tar"
  has useradd || die "need useradd (package: passwd)"

  arch="$(detect_arch)"
  TMP="$(mktemp -d)"
  trap cleanup EXIT
  trap 'cleanup; exit 130' INT TERM

  VERSION="${VERSION#v}"
  case "$VERSION" in *[!0-9A-Za-z.+-]* | "") die "bad version: $VERSION" ;; esac
  if [ "$VERSION" = latest ]; then dl="$BASE_URL/latest/download"; else dl="$BASE_URL/download/v$VERSION"; fi

  asset="alfred-linux-$arch.tar.gz"
  step "Downloading Alfred ${VERSION} for $arch"
  fetch "$dl/$asset" "$TMP/$asset" || die "no Alfred $VERSION build for $arch at $dl/"
  fetch "$dl/SHA256SUMS" "$TMP/SHA256SUMS" || die "could not download checksums from $dl/"
  want="$(awk -v f="$asset" '$2 == f || $2 == "*" f {print $1}' "$TMP/SHA256SUMS")"
  [ -n "$want" ] || die "$asset is not listed in SHA256SUMS"
  got="$(sha256 "$TMP/$asset")"
  [ "$want" = "$got" ] || die "checksum mismatch for $asset (download corrupted or tampered with)"
  ok "Downloaded and verified"

  mkdir "$TMP/pkg"
  tar -xzf "$TMP/$asset" -C "$TMP/pkg"
  pkg="$TMP/pkg/$(ls "$TMP/pkg" | head -1)"
  [ -f "$pkg/VERSION" ] && VERSION="$(tr -d ' \r\n' <"$pkg/VERSION")"
  case "$VERSION" in *[!0-9A-Za-z.+-]* | "") die "bad version in archive: $VERSION" ;; esac

  current=""
  if [ -x "$BIN" ]; then current="$("$BIN" --version 2>/dev/null | awk '{print $NF}')" || current=""; fi
  if [ -n "$current" ]; then
    step "Upgrading Alfred $current → $VERSION"
  else
    step "Installing Alfred $VERSION"
  fi
  for f in alfred apply-update.sh systemd/alfred.service systemd/alfred-update.path systemd/alfred-update.service; do
    [ -f "$pkg/$f" ] || die "archive is missing $f"
  done

  ensure_user

  # Sanity-check the new build as the unprivileged user before it goes anywhere near root.
  install -m 0755 "$pkg/alfred" "$LIB/alfred.new"
  as_alfred "$LIB/alfred.new" --version >/dev/null 2>&1 || {
    rm -f "$LIB/alfred.new"
    die "the downloaded build does not run on this system"
  }

  has_systemd=0
  [ -d /run/systemd/system ] && has_systemd=1

  if [ $has_systemd = 1 ] && systemctl is-active --quiet alfred 2>/dev/null; then systemctl stop alfred; fi
  [ -x "$BIN" ] && cp -f "$BIN" "$LIB/alfred.prev"
  mv -f "$LIB/alfred.new" "$BIN"
  install -m 0755 "$pkg/apply-update.sh" "$LIB/apply-update.sh"
  install -m 0644 "$pkg/systemd/alfred.service" "$pkg/systemd/alfred-update.path" "$pkg/systemd/alfred-update.service" "$UNITS/"
  ok "Installed $BIN"

  if [ $has_systemd = 0 ]; then
    say ""
    say "No systemd here, so Alfred was installed but not started. Run it with:"
    say "  sudo -u alfred ALFRED_CONFIG=$DATA ALFRED_DEMO=0 $BIN run"
    return 0
  fi

  systemctl daemon-reload
  systemctl enable --quiet alfred
  systemctl enable --now --quiet alfred-update.path
  systemctl restart alfred
  step "Starting the hub (first start on a Pi 2 can take a minute)…"
  if wait_healthy; then
    ok "Alfred $VERSION is running"
  elif [ -f "$LIB/alfred.prev" ] && [ -n "$current" ]; then
    printf '%s!%s The new version did not start; restoring %s\n' "$R" "$N" "$current"
    systemctl stop alfred || true
    cp -f "$LIB/alfred.prev" "$BIN"
    systemctl start alfred
    wait_healthy && ok "Alfred $current is running again"
    die "upgrade to $VERSION failed; see: journalctl -u alfred -n 50"
  else
    die "Alfred did not start; see: journalctl -u alfred -n 50"
  fi

  host="$(hostname 2>/dev/null || echo alfred)"
  ip="$(lan_address)"
  say ""
  say "${B}Open Alfred:${N}  http://$host.local:$PORT"
  [ -n "$ip" ] && say "          or  http://$ip:$PORT"
  if [ -z "$current" ]; then
    say ""
    say "The first person to open it creates the owner account."
  fi
  say "${D}Updates: Settings → System in Alfred, or run this installer again.${N}"
}

uninstall_alfred() {
  [ "$(id -u)" -eq 0 ] || die "run as root: sudo sh -s -- --uninstall"
  step "Removing Alfred"
  if [ -d /run/systemd/system ]; then
    systemctl disable --now --quiet alfred-update.path 2>/dev/null || true
    systemctl disable --now --quiet alfred 2>/dev/null || true
  fi
  rm -f "$UNITS/alfred.service" "$UNITS/alfred-update.path" "$UNITS/alfred-update.service" "$BIN"
  rm -rf "$LIB"
  [ -d /run/systemd/system ] && systemctl daemon-reload
  if [ $PURGE = 1 ]; then
    rm -rf "$DATA" /etc/alfred
    id alfred >/dev/null 2>&1 && userdel alfred 2>/dev/null || true
    ok "Alfred and all its data removed"
  else
    ok "Alfred removed. Your data is still in $DATA (remove it with --uninstall --purge)."
  fi
}

main() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --version) [ $# -ge 2 ] || die "--version needs a value"; VERSION="$2"; shift 2 ;;
      --version=*) VERSION="${1#*=}"; shift ;;
      --port) [ $# -ge 2 ] || die "--port needs a value"; PORT="$2"; shift 2 ;;
      --uninstall) ACTION=uninstall; shift ;;
      --purge) PURGE=1; shift ;;
      -h | --help) sed -n '2,20p' "$0" 2>/dev/null || true; exit 0 ;;
      *) die "unknown option: $1" ;;
    esac
  done
  case "$PORT" in *[!0-9]* | "") die "bad port: $PORT" ;; esac
  if [ $ACTION = uninstall ]; then uninstall_alfred; else install_alfred; fi
}

main "$@"
