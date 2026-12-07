#!/usr/bin/env bash
# Install Alfred as a systemd service. Run on the Pi as root:
#   sudo ./install.sh ./alfred
set -euo pipefail
BIN="${1:-./alfred}"
[ -x "$BIN" ] || { echo "usage: $0 /path/to/alfred-binary"; exit 1; }
id alfred >/dev/null 2>&1 || useradd --system --home /var/lib/alfred --shell /usr/sbin/nologin alfred
# dialout: serial/Zigbee sticks; gpio: Pi GPIO plugins.
for g in dialout gpio; do getent group "$g" >/dev/null && usermod -aG "$g" alfred || true; done
install -m 0755 "$BIN" /usr/local/bin/alfred
install -d -o alfred -g alfred -m 0750 /var/lib/alfred
install -d -m 0755 /etc/alfred
[ -f /etc/alfred/env ] || install -m 0600 /dev/null /etc/alfred/env
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$HERE/../deploy/hub/alfred.service"
if [ -f "$SRC" ]; then install -m 0644 "$SRC" /etc/systemd/system/alfred.service; fi
# No-sudo updates: the alfred user stages a build in /var/lib/alfred/update,
# this root helper installs it with a health check + rollback.
install -d -o alfred -g alfred -m 0750 /var/lib/alfred/update
install -d -m 0755 /usr/local/lib/alfred
if [ -f "$HERE/apply-update.sh" ] && [ -f "$HERE/../deploy/hub/alfred-update.path" ]; then
  install -m 0755 "$HERE/apply-update.sh" /usr/local/lib/alfred/apply-update.sh
  install -m 0644 "$HERE/../deploy/hub/alfred-update.path" /etc/systemd/system/alfred-update.path
  install -m 0644 "$HERE/../deploy/hub/alfred-update.service" /etc/systemd/system/alfred-update.service
fi
systemctl daemon-reload
systemctl enable alfred
[ -f /etc/systemd/system/alfred-update.path ] && systemctl enable --now alfred-update.path
# restart (not just start): picks up the new binary when Alfred is already running
systemctl restart alfred
IP="$(hostname -I | awk '{print $1}')"
echo "Alfred running: http://$IP:8123 (HTTPS: https://$IP:8443 after installing the hub's CA, see Settings → System)"
echo "Future updates need no sudo: scripts/deploy-pi.sh from your computer, or Settings → System → Update hub."
