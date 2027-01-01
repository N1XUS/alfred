#!/usr/bin/env bash
# End-to-end test of the one-line installer (scripts/get.sh) against a packaged
# release (scripts/release.sh), in a throwaway Debian container.
#
#   TARGETS=armv7 GITHUB_REPO=owner/alfred scripts/release.sh
#   scripts/test-get.sh
#
# The container has no systemd, so a small stand-in `systemctl` starts and stops
# the hub as the alfred user; everything else (download, checksum, user, files,
# health check, rollback, uninstall) is the real installer. The archives are signed again with a
# throwaway key (ALFRED_RELEASE_PUBKEY), so any packaged release works; scripts/test-update-helper.sh
# covers the signature check itself without Docker.
# Env: IMAGE (default node:24-bookworm), ARCH (default armv7: runs under qemu on any host).
set -euo pipefail
cd "$(dirname "$0")/.."
IMAGE="${IMAGE:-node:24-bookworm}"
ARCH="${ARCH:-armv7}"
REL="$(ls -d dist/release/v* 2>/dev/null | sort -V | tail -1)"
[ -n "$REL" ] || { echo "no release in dist/release: run scripts/release.sh first"; exit 1; }

docker run --rm -i \
  -v "$PWD/$REL:/release/$(basename "$REL"):ro" \
  -v "$PWD/scripts/get.sh:/get.sh:ro" \
  -v "$PWD/deploy/release-key.pub:/release-key.pub:ro" \
  -e ARCH="$ARCH" \
  "$IMAGE" bash -s <<'IN_CONTAINER'
set -uo pipefail
fail=0
pass() { printf '\033[32mPASS\033[0m %s\n' "$*"; }
bad() { printf '\033[31mFAIL\033[0m %s\n' "$*"; fail=1; }

# --- a local server with GitHub Releases' URL layout, over a writable copy of the release ---
#   /releases/latest/download/<asset>  -> /srv/$(cat /srv/LATEST)/<asset>
#   /releases/download/<tag>/<asset>   -> /srv/<tag>/<asset>
mkdir -p /srv && cp -r /release/. /srv/ && cd /srv
TAG="$(ls -d v* | sort -V | tail -1)"; echo "$TAG" >/srv/LATEST
# A throwaway release key (the real one never leaves the release machine).
openssl genpkey -algorithm ed25519 -out /tmp/test-release.pem
export ALFRED_RELEASE_PUBKEY="$(openssl pkey -in /tmp/test-release.pem -pubout -outform DER | tail -c 32 | openssl base64 -A)"
sign() { # file -> file.sig, as `alfred release-sign --upload` makes it
  printf 'alfred-upload-v1 sha256:%s' "$(sha256sum "$1" | cut -d' ' -f1)" >/tmp/stmt
  openssl pkeyutl -sign -inkey /tmp/test-release.pem -rawin -in /tmp/stmt | openssl base64 -A >"$1.sig"
}
for f in /srv/v*/alfred-linux-*.tar.gz; do sign "$f"; done
# CI packages unsigned (no release.json); a real release has one, and the installer reads the
# version and download size from it.
for d in /srv/v*; do
  [ -f "$d/release.json" ] && continue
  {
    printf '{\n  "version": "%s",\n  "assets": {' "${d##*/v}"
    sep=""
    for f in "$d"/alfred-linux-*.tar.gz; do
      a="${f##*/alfred-linux-}"; a="${a%.tar.gz}"
      printf '%s\n    "%s": {"file": "%s", "sha256": "%s", "size": %s}' "$sep" "$a" "${f##*/}" "$(sha256sum "$f" | cut -d' ' -f1)" "$(wc -c <"$f")"
      sep=","
    done
    printf '\n  }\n}\n'
  } >"$d/release.json"
done
node -e '
  const http = require("http"), fs = require("fs"), path = require("path");
  http.createServer((q, r) => {
    const u = decodeURIComponent(q.url.split("?")[0]);
    let m, f = null;
    if ((m = u.match(/^\/releases\/latest\/download\/([^/]+)$/))) f = path.join("/srv", fs.readFileSync("/srv/LATEST", "utf8").trim(), m[1]);
    else if ((m = u.match(/^\/releases\/download\/(v[^/]+)\/([^/]+)$/))) f = path.join("/srv", m[1], m[2]);
    if (!f) { r.writeHead(404); return r.end(); }
    fs.readFile(f, (e, b) => { if (e) { r.writeHead(404); r.end(); } else { r.end(b); } });
  }).listen(8080, "127.0.0.1");
' &
for _ in $(seq 1 50); do curl -fs http://127.0.0.1:8080/releases/latest/download/SHA256SUMS >/dev/null && break; sleep 0.1; done

# --- stand-in systemd ---
mkdir -p /run/systemd/system
cat >/usr/local/sbin/systemctl <<'SC'
#!/bin/bash
# Minimal systemctl for tests: only the alfred unit really runs.
PID=/run/alfred.pid
echo "systemctl $*" >>/run/systemctl.log
now=0; args=(); for a in "$@"; do case "$a" in --now) now=1 ;; --*) ;; *) args+=("$a") ;; esac; done
cmd="${args[0]:-}"; unit="${args[1]:-}"
running() { [ -f $PID ] && kill -0 "$(cat $PID)" 2>/dev/null; }
stop() { if running; then kill "$(cat $PID)"; for _ in $(seq 1 50); do running || break; sleep 0.1; done; fi; rm -f $PID; }
start() {
  # systemd starts services itself, so they never inherit the caller's files. Here the hub would keep the
  # installer's lock (descriptor 9) for as long as it runs, and every later install would wait for it.
  runuser -u alfred -- env ALFRED_CONFIG=/var/lib/alfred ALFRED_DEMO=0 /usr/local/bin/alfred run >>/run/alfred.log 2>&1 9>&- &
  echo $! >$PID
}
case "$cmd" in
  is-active) [ "$unit" = alfred ] && running ;;
  stop) [ "$unit" = alfred ] && stop; exit 0 ;;
  disable) [ "$unit" = alfred ] && [ $now = 1 ] && stop; exit 0 ;;
  start|restart) [ "$unit" = alfred ] && { stop; start; }; exit 0 ;;
  *) exit 0 ;;
esac
SC
chmod +x /usr/local/sbin/systemctl

export ALFRED_BASE_URL=http://127.0.0.1:8080/releases ALFRED_ARCH="$ARCH"
V="${TAG#v}"

echo "== 1. fresh install"
if out="$(sh /get.sh 2>&1)"; then
  echo "$out" | sed 's/^/   /'
  echo "$out" | grep -q "Alfred $V is running" && pass "fresh install starts the hub" || bad "no running message"
  echo "$out" | grep -q "creates the owner account" && pass "first-run hint shown" || bad "no first-run hint"
  echo "$out" | grep -q "sudo -u alfred alfred setup-code" && pass "setup-code hint shown (as the alfred user)" || bad "no setup-code hint"
  echo "$out" | grep -q "Signed with the Alfred release key" && pass "release signature checked" || bad "no signature check"
  echo "$out" | grep -q "Installing:  Alfred $V (newest release) for $ARCH" && echo "$out" | grep -q "Your data:   /var/lib/alfred" && pass "header shows version from release.json" || bad "no header with version"
  echo "$out" | grep -Eq "^Step 1/6: Downloading Alfred for $ARCH \([0-9.]+ MB\)$" && pass "size shown before the download" || bad "no size before download"
  for n in 1 2 3 4 5 6; do echo "$out" | grep -q "^Step $n/6: " || bad "no Step $n/6 line"; done
  echo "$out" | grep -q "^Step 6/6: " && pass "numbered steps 1-6 shown" || true
  echo "$out" | grep -Eq "Downloaded [0-9.]+ MB" && pass "download size shown" || bad "no download size"
  echo "$out" | grep -q "journalctl -u alfred -f" && echo "$out" | grep -q -- "--uninstall" && pass "summary lists logs + uninstall" || bad "no summary"
  printf '%s' "$out" | grep -q "$(printf '\033')" && bad "escape codes in piped output" || pass "no escape codes when not a terminal"
else
  echo "$out"; bad "fresh install exited non-zero"
fi
id alfred >/dev/null 2>&1 && pass "alfred user exists" || bad "no alfred user"
[ "$(stat -c %U /var/lib/alfred)" = alfred ] && pass "/var/lib/alfred owned by alfred" || bad "data dir owner"
for f in /etc/systemd/system/alfred.service /etc/systemd/system/alfred-update.path /usr/local/lib/alfred/apply-update.sh; do
  [ -f "$f" ] && pass "installed $f" || bad "missing $f"
done
[ "$(ps -o user= -C alfred | sort -u | tr -d ' ')" = alfred ] && pass "hub runs as alfred, not root" || bad "hub user: $(ps -o user=,args= -C alfred)"
curl -fs http://127.0.0.1:8123/api/health | grep -q '"status":"ok"' && pass "health endpoint answers" || bad "health"

echo "== 2. re-run = upgrade in place, data kept"
touch /var/lib/alfred/keep-me
out="$(sh /get.sh 2>&1)" && echo "$out" | grep -q "Upgrading Alfred $V" && pass "re-run upgrades" || { echo "$out"; bad "re-run"; }
[ -f /var/lib/alfred/keep-me ] && pass "data survives upgrade" || bad "data lost"
[ -f /usr/local/lib/alfred/alfred.prev ] && pass "previous binary kept for rollback" || bad "no alfred.prev"
out="$(ALFRED_BASE_URL=http://127.0.0.1:9/none sh /get.sh --archive "/srv/$TAG/alfred-linux-$ARCH.tar.gz" 2>&1)" && echo "$out" | grep -q "Alfred $V is running" && pass "--archive installs without downloading" || { echo "$out"; bad "--archive"; }

echo "== 3. tampered download is refused"
cp "/srv/$TAG/SHA256SUMS" /tmp/sums.bak
sed -i 's/^./0/' "/srv/$TAG/SHA256SUMS"
out="$(sh /get.sh 2>&1)" && bad "tampered archive accepted" || { echo "$out" | grep -q "checksum mismatch" && pass "checksum mismatch refused" || { echo "$out"; bad "wrong error"; }; }
cp /tmp/sums.bak "/srv/$TAG/SHA256SUMS"
A="/srv/$TAG/alfred-linux-$ARCH.tar.gz"
cp "$A.sig" /tmp/sig.bak
if [ "$(head -c 1 "$A.sig")" = A ]; then sed -i 's/^./B/' "$A.sig"; else sed -i 's/^./A/' "$A.sig"; fi
out="$(sh /get.sh 2>&1)" && bad "tampered signature accepted" || { echo "$out" | grep -q "signature check failed" && pass "tampered signature refused" || { echo "$out"; bad "wrong error (signature)"; }; }
rm -f "$A.sig"
out="$(sh /get.sh 2>&1)" && bad "missing signature accepted" || { echo "$out" | grep -q "no signature" && pass "missing signature refused" || { echo "$out"; bad "wrong error (no signature)"; }; }
cp /tmp/sig.bak "$A.sig"
out="$(ALFRED_RELEASE_PUBKEY="$(tr -d '[:space:]' </release-key.pub)" sh /get.sh 2>&1)" && bad "throwaway signature accepted with the real key" || pass "signature by another key refused"
curl -fs http://127.0.0.1:8123/api/health >/dev/null && pass "hub untouched after refused download" || bad "hub down after refusal"

echo "== 4. a broken new version rolls back"
B=9.9.9
d="/tmp/stage/alfred-$B-linux-$ARCH"
mkdir -p "$d/systemd" "/srv/v$B"
printf '#!/bin/sh\n[ "$1" = --version ] && { echo "alfred %s"; exit 0; }\nexit 1\n' "$B" >"$d/alfred"
chmod +x "$d/alfred"
mkdir -p /tmp/cur && tar -xzf "/srv/$TAG/alfred-linux-$ARCH.tar.gz" -C /tmp/cur
cp /tmp/cur/*/apply-update.sh "$d/"; cp /tmp/cur/*/systemd/* "$d/systemd/"; echo "$B" >"$d/VERSION"
tar -C /tmp/stage -czf "/srv/v$B/alfred-linux-$ARCH.tar.gz" "alfred-$B-linux-$ARCH"
(cd "/srv/v$B" && sha256sum "alfred-linux-$ARCH.tar.gz" >SHA256SUMS)
sign "/srv/v$B/alfred-linux-$ARCH.tar.gz"
out="$(sh /get.sh --version $B 2>&1)" && bad "broken upgrade reported success" || {
  echo "$out" | grep -q "restoring $V" && pass "broken upgrade detected, rolling back" || { echo "$out"; bad "no rollback"; }
}
/usr/local/bin/alfred --version | grep -q "$V" && pass "previous version restored" || bad "binary not restored"
curl -fs http://127.0.0.1:8123/api/health >/dev/null && pass "hub back up after rollback" || bad "hub down after rollback"

echo "== 4b. a version that first checks its database"
# answers "starting" for 8 s, then either becomes ready or stops answering for good
checking_build() { # version ready|dies
  b="alfred-$1-linux-$ARCH"
  mkdir -p "/srv/v$1" && cp -r "$d" "/tmp/stage/$b" && echo "$1" >"/tmp/stage/$b/VERSION"
  cat >"/tmp/stage/$b/alfred" <<FAKE
#!/bin/sh
[ "\$1" = --version ] && { echo "alfred $1"; exit 0; }
exec node -e '
  const t = Date.now(), dies = "$2" === "dies";
  require("http").createServer((q, r) => {
    const starting = Date.now() - t < 8000;
    if (!starting && dies) process.exit(1);
    r.end(JSON.stringify(starting ? { status: "ok", starting: true, percent: 0 } : { status: "ok" }));
  }).listen(8123);
'
FAKE
  tar -C /tmp/stage -czf "/srv/v$1/alfred-linux-$ARCH.tar.gz" "$b"
  (cd "/srv/v$1" && sha256sum "alfred-linux-$ARCH.tar.gz" >SHA256SUMS)
  sign "/srv/v$1/alfred-linux-$ARCH.tar.gz"
}
checking_build 9.9.7 dies
checking_build 9.9.8 ready
out="$(sh /get.sh --version 9.9.7 2>&1)" && bad "a version that dies after the check reported success" || {
  echo "$out" | grep -q "checks its stored data" && echo "$out" | grep -q "restoring $V" && pass "dies after the check: rolled back" || { echo "$out"; bad "no rollback after the check"; }
}
/usr/local/bin/alfred --version | grep -q "$V" && pass "previous version restored after the check" || bad "binary not restored after the check"
if out="$(sh /get.sh --version 9.9.8 2>&1)"; then
  echo "$out" | grep -q "checks its stored data" && pass "says that the database is being checked" || { echo "$out"; bad "no word about the check"; }
  echo "$out" | grep -q "Alfred 9.9.8 is running" && ! curl -fs http://127.0.0.1:8123/api/health | grep -q starting && pass "says running only once it is ready" || { echo "$out"; bad "running too early"; }
else
  echo "$out"; bad "install of a checking version failed"
fi
sh /get.sh --archive "/srv/$TAG/alfred-linux-$ARCH.tar.gz" >/dev/null 2>&1 || bad "going back to $V"

echo "== 5. bad input"
cat /get.sh | sh -s -- -h | grep -q -- "--archive" && pass "-h works when piped" || bad "-h piped"
out="$(sh /get.sh --port 9000 2>&1)" && bad "--port accepted" || pass "--port refused (port comes from alfred.toml)"
out="$(ALFRED_BASE_URL=http://example.com sh /get.sh 2>&1)" && bad "plain http to a remote host accepted" || pass "remote http refused"
out="$(ALFRED_ARCH=mips sh /get.sh 2>&1)" && bad "bad arch accepted" || pass "bad ALFRED_ARCH refused"
out="$(runuser -u nobody -- sh /get.sh 2>&1)" && bad "non-root accepted" || { echo "$out" | grep -q "run as root" && pass "non-root refused with sudo hint" || bad "non-root msg"; }

echo "== 6. uninstall keeps data, purge removes it"
out="$(sh /get.sh --uninstall 2>&1)"
echo "$out" | grep -q "/etc/alfred/env" && pass "uninstall lists what it keeps" || { echo "$out"; bad "uninstall keep list"; }
[ ! -e /usr/local/bin/alfred ] && [ ! -e /etc/systemd/system/alfred.service ] && pass "uninstall removes binary + units" || bad "uninstall left files"
[ -f /var/lib/alfred/keep-me ] && pass "uninstall keeps data" || bad "uninstall deleted data"
curl -fs http://127.0.0.1:8123/api/health >/dev/null && bad "hub still running" || pass "hub stopped"
sh /get.sh --purge >/dev/null 2>&1
[ ! -e /var/lib/alfred ] && ! id alfred >/dev/null 2>&1 && pass "--purge alone uninstalls and removes data + user" || bad "purge incomplete"

echo "== 7. purge keeps an alfred login account that existed before the install"
useradd --create-home --home-dir /home/alfred --shell /bin/bash alfred
touch /home/alfred/my-file
out="$(sh /get.sh --archive "/srv/$TAG/alfred-linux-$ARCH.tar.gz" 2>&1)" && echo "$out" | grep -q "Alfred $V is running" && pass "installs with an existing login account" || { echo "$out"; bad "install with login account"; }
echo "$out" | grep -q "existing alfred account (home /home/alfred)" && pass "says it uses the existing account" || bad "no existing-account note"
out="$(sh /get.sh --purge 2>&1)"
id alfred >/dev/null 2>&1 && pass "purge keeps the pre-existing alfred account" || bad "purge deleted a login account"
[ -f /home/alfred/my-file ] && pass "purge keeps its home" || bad "purge touched /home/alfred"
echo "$out" | grep -q "Kept the alfred account" && pass "purge says why it kept the account" || { echo "$out"; bad "no kept-account note"; }
[ ! -e /var/lib/alfred ] && [ ! -e /usr/local/bin/alfred ] && pass "purge still removes Alfred and its data" || bad "purge incomplete with login account"
userdel -r alfred >/dev/null 2>&1

echo
[ $fail = 0 ] && echo "ALL PASSED" || { echo "SOME FAILED"; tail -20 /run/alfred.log 2>/dev/null; }
exit $fail
IN_CONTAINER
