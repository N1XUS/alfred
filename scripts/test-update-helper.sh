#!/usr/bin/env bash
# Release signatures in the installer (scripts/get.sh) and the root update helper
# (scripts/apply-update.sh), without root, systemd or Docker: the helper runs against a
# fake root file system with stand-ins for runuser, systemd-run, systemctl, flock and logger.
# Needs openssl with Ed25519 (OpenSSL 3) to make throwaway keys; python3 for the fallback check.
#
#   scripts/test-update-helper.sh
set -uo pipefail
cd "$(dirname "$0")/.."
REPO="$PWD"
fail=0
pass() { printf '\033[32mPASS\033[0m %s\n' "$*"; }
bad() { printf '\033[31mFAIL\033[0m %s\n' "$*"; fail=1; }
check() { if eval "$2"; then pass "$1"; else bad "$1"; fi; }

T="$(mktemp -d)"
HEALTH_PID=""
trap '[ -n "$HEALTH_PID" ] && { kill "$HEALTH_PID"; wait "$HEALTH_PID"; } 2>/dev/null; rm -rf "$T"' EXIT

openssl genpkey -algorithm ed25519 -out "$T/key.pem" 2>/dev/null || { echo "needs openssl with Ed25519 (OpenSSL 3)"; exit 1; }
openssl genpkey -algorithm ed25519 -out "$T/other.pem" 2>/dev/null
pub() { openssl pkey -in "$1" -pubout -outform DER | tail -c 32 | openssl base64 -A; }
PUB="$(pub "$T/key.pem")"
OTHER_PUB="$(pub "$T/other.pem")"
sha() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
flip() { # file: change its first character (a corrupted signature)
  if [ "$(head -c 1 "$1")" = A ]; then sed -i.bak 's/^./B/' "$1"; else sed -i.bak 's/^./A/' "$1"; fi
}
sign_file() { # key file: the `alfred release-sign --upload` format (Ed25519 of "alfred-upload-v1 sha256:<hex>")
  printf 'alfred-upload-v1 sha256:%s' "$(sha "$2")" >"$T/stmt"
  openssl pkeyutl -sign -inkey "$1" -rawin -in "$T/stmt" | openssl base64 -A
  echo
}

echo "== the shared signature check"
snip() { sed -n '/^# >>> release signature check/,/^# <<< release signature check/p' "$1"; }
check "get.sh and apply-update.sh carry the same check" '[ -n "$(snip scripts/get.sh)" ] && [ "$(snip scripts/get.sh)" = "$(snip scripts/apply-update.sh)" ]'
key="$(tr -d '[:space:]' <deploy/release-key.pub)"
for f in scripts/get.sh scripts/apply-update.sh; do
  check "$f carries deploy/release-key.pub" "grep -qF 'RELEASE_KEY=\"\${ALFRED_RELEASE_PUBKEY:-$key}\"' $f"
done
snip scripts/get.sh >"$T/verify.sh"
printf 'alfred-upload-v1 sha256:0123' >"$T/msg"
openssl pkeyutl -sign -inkey "$T/key.pem" -rawin -in "$T/msg" | openssl base64 -A >"$T/msg.sig"
cp "$T/msg" "$T/msg2" && printf x >>"$T/msg2"
v() { # shell forced-verifier key msg sig -> exit code
  local sh="$1" forced="$2"
  shift 2
  "$sh" -c '. "$1"; ED25519_OPENSSL="$2"; shift 2; ed25519_verify "$@"' x "$T/verify.sh" "$forced" "$@"
}
for sh in sh bash; do
  check "$sh, OpenSSL: good signature" 'v $sh "" "$PUB" "$T/msg" "$T/msg.sig"'
  check "$sh, OpenSSL: other message refused" '! v $sh "" "$PUB" "$T/msg2" "$T/msg.sig"'
  check "$sh, OpenSSL: other key refused" '! v $sh "" "$OTHER_PUB" "$T/msg" "$T/msg.sig"'
done
if command -v python3 >/dev/null; then
  check "python3: good signature" 'v sh no "$PUB" "$T/msg" "$T/msg.sig"'
  check "python3: other message refused" '! v sh no "$PUB" "$T/msg2" "$T/msg.sig"'
  check "python3: other key refused" '! v sh no "$OTHER_PUB" "$T/msg" "$T/msg.sig"'
  cp "$T/msg.sig" "$T/bad.sig"; flip "$T/bad.sig"
  check "python3: corrupted signature refused" '! v sh no "$PUB" "$T/msg" "$T/bad.sig"'
else
  echo "(no python3 here: its fallback is not tested)"
fi
check "junk signature refused" 'echo junk >"$T/junk.sig"; ! v sh "" "$PUB" "$T/msg" "$T/junk.sig"'
check "missing signature refused" '! v sh "" "$PUB" "$T/msg" "$T/none.sig"'
# A system with neither OpenSSL nor python3: "cannot check" (2), never "good".
mkdir -p "$T/minbin"
for c in tr mktemp rm cat head; do ln -s "$(command -v $c)" "$T/minbin/$c"; done
rc=0
PATH="$T/minbin" /bin/sh -c '. "$1"; ed25519_verify "$2" "$3" "$4"' x "$T/verify.sh" "$PUB" "$T/msg" "$T/msg.sig" || rc=$?
check "no verifier on the system: says so (2)" '[ $rc = 2 ]'
# Cross-check with the hub's own signer when a debug build is around.
if [ -x target/debug/alfred ]; then
  target/debug/alfred release-keygen --out "$T/hub.key" >"$T/hub.pub" 2>/dev/null
  target/debug/alfred release-sign --upload --key "$T/hub.key" "$T/msg2" >"$T/hub.sig"
  printf 'alfred-upload-v1 sha256:%s' "$(sha "$T/msg2")" >"$T/hub.stmt"
  check "a signature by 'alfred release-sign --upload' verifies (OpenSSL)" 'v sh "" "$(cat "$T/hub.pub")" "$T/hub.stmt" "$T/hub.sig"'
  command -v python3 >/dev/null && check "a signature by 'alfred release-sign --upload' verifies (python3)" 'v sh no "$(cat "$T/hub.pub")" "$T/hub.stmt" "$T/hub.sig"'
  for f in deploy/hub/alfred.service deploy/hub/alfred-update.path deploy/hub/alfred-update.service scripts/apply-update.sh; do
    check "'alfred host-file' prints $f" 'target/debug/alfred host-file "${f##*/}" | cmp -s - "$f"'
  done
  check "'alfred host-file' refuses other names" '! target/debug/alfred host-file ../../etc/passwd >/dev/null 2>&1'
else
  echo "(no target/debug/alfred: build it to also cross-check the hub's signer and 'alfred host-file')"
fi

echo "== installer: a download installs only with a valid release signature"
head -c 4096 /dev/urandom >"$T/alfred-linux-x.tar.gz"
sign_file "$T/key.pem" "$T/alfred-linux-x.tar.gz" >"$T/alfred-linux-x.tar.gz.sig"
inst() { # env... -- file sig
  env ALFRED_GET_NO_MAIN=1 ALFRED_RELEASE_PUBKEY="$PUB" "$@" sh -c '. scripts/get.sh; check_release_signature "$1" "$2"' x "$T/f" "$T/f.sig" >"$T/out" 2>&1
}
cp "$T/alfred-linux-x.tar.gz" "$T/f"; cp "$T/alfred-linux-x.tar.gz.sig" "$T/f.sig"
check "good signature passes" 'inst'
check "with the built-in key, a throwaway signature fails" '! env ALFRED_GET_NO_MAIN=1 sh -c ". scripts/get.sh; check_release_signature \"\$1\" \"\$2\"" x "$T/f" "$T/f.sig" >/dev/null 2>&1'
printf x >>"$T/f"
check "tampered archive fails" '! inst && grep -q "signature check failed" "$T/out"'
cp "$T/alfred-linux-x.tar.gz" "$T/f"; sign_file "$T/other.pem" "$T/f" >"$T/f.sig"
check "signature by another key fails" '! inst'
cp "$T/alfred-linux-x.tar.gz.sig" "$T/f.sig"; flip "$T/f.sig"
check "tampered signature fails" '! inst'
rm -f "$T/f.sig"
check "missing signature fails" '! inst && grep -q "no signature" "$T/out"'
check "missing signature passes only with ALFRED_INSECURE_SKIP_SIGNATURE=1" 'inst ALFRED_INSECURE_SKIP_SIGNATURE=1'
cp "$T/alfred-linux-x.tar.gz.sig" "$T/f.sig"; printf x >>"$T/f"
check "a bad signature fails even with ALFRED_INSECURE_SKIP_SIGNATURE=1" '! inst ALFRED_INSECURE_SKIP_SIGNATURE=1'
grep -q 'check_release_signature "\$TMP/\$asset" "\$TMP/\$asset.sig"' scripts/get.sh && pass "the download step calls the check" || bad "download step does not check the signature"
grep -q 'sudo -u alfred alfred setup-code' scripts/get.sh && ! grep -q 'say "  sudo alfred setup-code"' scripts/get.sh &&
  pass "setup-code hint runs as the service user" || bad "setup-code hint"

echo "== root update helper (fake root file system)"
R="$T/root"
FAKE="$T/fakebin"
mkdir -p "$FAKE"
# Runs a "binary": a test build is "\x7fELF" + newline + a shell script (logged in exec.log).
cat >"$FAKE/fake-exec" <<'EOF'
#!/bin/sh
[ "$1" = timeout ] && shift 2
if [ -f "$1" ] && [ "$(head -c 4 "$1" | od -An -tx1 | tr -d ' \n')" = 7f454c46 ]; then
  echo "$*" >>"$ALFRED_HELPER_ROOT/exec.log"
  b="$1"; shift
  tail -n +2 "$b" >"$ALFRED_HELPER_ROOT/.prog"
  exec sh "$ALFRED_HELPER_ROOT/.prog" "$@"
fi
exec "$@"
EOF
cat >"$FAKE/runuser" <<'EOF'
#!/bin/sh
[ "$1" = -u ] && [ "$2" = alfred ] && [ "$3" = -- ] || { echo "runuser: unexpected $*" >&2; exit 1; }
shift 3
echo "$*" >>"$ALFRED_HELPER_ROOT/runuser.log"
exec fake-exec "$@"
EOF
cat >"$FAKE/systemd-run" <<'EOF'
#!/bin/sh
echo "$*" >>"$ALFRED_HELPER_ROOT/sandbox.log"
while [ $# -gt 0 ] && [ "$1" != -- ]; do shift; done
shift
exec fake-exec "$@"
EOF
cat >"$FAKE/systemctl" <<'EOF'
#!/bin/sh
echo "$*" >>"$ALFRED_HELPER_ROOT/systemctl.log"
EOF
printf '#!/bin/sh\nexit 0\n' >"$FAKE/flock"
printf '#!/bin/sh\necho "$*" >>"$ALFRED_HELPER_ROOT/logger.log"\n' >"$FAKE/logger"
chmod +x "$FAKE"/*

# A hub answering /api/health while $R/hub-ok exists.
python3 - "$T/port" "$T" <<'EOF' &
import http.server, os, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        ok = os.path.exists(os.path.join(sys.argv[2], "root", "hub-ok"))
        self.send_response(200 if ok else 503); self.end_headers()
        self.wfile.write(b'{"status":"ok"}' if ok else b'{"status":"starting"}')
    def log_message(self, *a): pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
open(sys.argv[1], "w").write(str(s.server_port))
s.serve_forever()
EOF
HEALTH_PID=$!
for _ in $(seq 1 50); do [ -s "$T/port" ] && break; sleep 0.1; done

build() { # version marker: a fake hub build answering --version and host-file
  printf '\177ELF\n'
  cat <<EOF
case "\$1" in
  --version) echo "alfred $1" ;;
  host-file)
    case "\$2" in
      apply-update.sh) cat "$REPO/scripts/apply-update.sh"; echo "# $1" ;;
      *) cat "$REPO/deploy/hub/\$2"; echo "# $1" ;;
    esac ;;
  *) exit 2 ;;
esac
EOF
}

reset_root() {
  rm -rf "$R"
  mkdir -p "$R/var/lib/alfred/update" "$R/usr/local/lib/alfred" "$R/usr/local/bin" "$R/etc/systemd/system" "$R/etc/alfred" "$R/run/systemd/system"
  printf '[http]\nport = %s\n' "$(cat "$T/port")" >"$R/var/lib/alfred/alfred.toml"
  build old >"$R/usr/local/bin/alfred"
  chmod 0755 "$R/usr/local/bin/alfred"
  for u in alfred.service alfred-update.path alfred-update.service; do echo "[Unit] old $u" >"$R/etc/systemd/system/$u"; done
  echo "#!old helper" >"$R/usr/local/lib/alfred/apply-update.sh"
  touch "$R/hub-ok"
}
stage() { # build-marker [sig-key | -] [unsigned]
  build "$1" >"$R/var/lib/alfred/update/alfred"
  [ "${2:--}" = - ] || sign_file "$2" "$R/var/lib/alfred/update/alfred" >"$R/var/lib/alfred/update/alfred.sig"
  [ -z "${3:-}" ] || echo "allowed" >"$R/var/lib/alfred/update/alfred.unsigned"
}
helper() {
  env PATH="$FAKE:$PATH" ALFRED_HELPER_ROOT="$R" ALFRED_RELEASE_PUBKEY="$PUB" ALFRED_HELPER_HEALTH_TRIES=2 "$@" bash scripts/apply-update.sh >"$T/helper.out" 2>&1
}
state() { sed -n 's/.*"state":"\([^"]*\)".*"message":"\([^"]*\)".*/\1: \2/p' "$R/usr/local/lib/alfred/update-status.json" 2>/dev/null; }
ran_candidate() { grep -q alfred.candidate "$R/exec.log" 2>/dev/null; }
installed() { tail -n +2 "$R/usr/local/bin/alfred" | grep -q "alfred $1"; }

reset_root; stage new "$T/key.pem"; helper
check "signed build: installed" '[ "$(state)" = "installed: alfred new" ] && installed new'
check "signed build: --version ran in the systemd-run sandbox as alfred" 'grep -q "alfred.candidate --version" "$R/exec.log" && grep -q "User=alfred" "$R/sandbox.log" && grep -q "PrivateNetwork=yes" "$R/sandbox.log" && grep -q "NoNewPrivileges=yes" "$R/sandbox.log" && grep -q "ProtectSystem=strict" "$R/sandbox.log"'
check "signed build: units and helper refreshed from it" 'grep -q "^# new$" "$R/etc/systemd/system/alfred.service" && grep -q "^# new$" "$R/etc/systemd/system/alfred-update.service" && grep -q "^# new$" "$R/usr/local/lib/alfred/apply-update.sh"'
check "signed build: systemd reloaded, hub restarted" 'grep -q daemon-reload "$R/systemctl.log" && grep -q "restart alfred" "$R/systemctl.log"'
check "signed build: staged files removed" '[ -z "$(ls -A "$R/var/lib/alfred/update")" ]'
check "signed build: previous units kept for a rollback" 'grep -q "old alfred.service" "$R/usr/local/lib/alfred/host.prev/alfred.service"'

reset_root; stage evil "$T/key.pem"; printf 'x' >>"$R/var/lib/alfred/update/alfred"; helper
check "tampered build: refused, never run" '[ "$(state)" = "rejected: release signature does not match" ] && ! ran_candidate && installed old'
reset_root; stage evil "$T/other.pem"; helper
check "signed by another key: refused, never run" '[ "$(state)" = "rejected: release signature does not match" ] && ! ran_candidate && installed old'
reset_root; stage evil "$T/other.pem" unsigned; helper
check "bad signature: refused even with unsigned builds allowed" '[ "$(state)" = "rejected: release signature does not match" ] && ! ran_candidate'
reset_root; stage evil -; helper
check "unsigned, not allowed: refused, never run" '[ "$(state)" = "rejected: not signed with the Alfred release key" ] && ! ran_candidate && installed old'
check "unsigned, not allowed: staged file removed" '[ ! -e "$R/var/lib/alfred/update/alfred" ]'

reset_root; stage dev - unsigned; helper
check "unsigned, allowed by the owner: installed" '[ "$(state)" = "installed: alfred dev" ] && installed dev'
check "unsigned build: units and helper left alone" 'grep -q "old alfred.service" "$R/etc/systemd/system/alfred.service" && grep -q "old helper" "$R/usr/local/lib/alfred/apply-update.sh" && ! grep -q host-file "$R/exec.log"'
check "unsigned build: logged as such" 'grep -q "unsigned build" "$R/logger.log"'

# Release key override: a file the hub user (here: this test user) owns is ignored.
reset_root; echo "$OTHER_PUB" >"$R/etc/alfred/release-key.pub"; stage new "$T/key.pem"; helper
check "release-key.pub not owned by root: ignored" '[ "$(state)" = "installed: alfred new" ]'
reset_root; echo "$OTHER_PUB" >"$R/etc/alfred/release-key.pub"; stage evil "$T/other.pem"; helper
check "...so a build signed with that key is refused" '[ "$(state)" = "rejected: release signature does not match" ]'

# Nothing to check signatures with: refused (unless the owner allows unsigned builds).
mkdir -p "$T/nover"
for c in bash sh env cat head tail od tr cut sed awk grep mktemp rm cp mv chmod mkdir sync date seq find dirname cmp wc sha256sum shasum timeout sleep python3; do
  p="$(command -v $c 2>/dev/null)" && [ "$c" != python3 ] && ln -sf "$p" "$T/nover/$c"
done
reset_root; stage new "$T/key.pem"
env PATH="$FAKE:$T/nover" ALFRED_HELPER_ROOT="$R" ALFRED_RELEASE_PUBKEY="$PUB" bash scripts/apply-update.sh >"$T/helper.out" 2>&1
check "no OpenSSL / python3: refused, never run" '[ "$(state)" = "rejected: cannot check release signatures on this device" ] && ! ran_candidate'

# Without systemd-run: --version still runs as alfred, not root.
reset_root; rm -rf "$R/run"; stage new "$T/key.pem"; helper
check "no systemd: --version via runuser as alfred" '[ "$(state)" = "installed: alfred new" ] && grep -q "alfred.candidate --version" "$R/runuser.log" && [ ! -s "$R/sandbox.log" ]'

# A build that does not come up: previous build and unit files back.
reset_root; stage broken "$T/key.pem"; rm -f "$R/hub-ok"; helper
check "build that does not start: rolled back" '[ "$(state)" = "failed: new build did not start and the previous build is not answering either" ] && installed old'
check "...with the previous unit files and helper" 'grep -q "old alfred.service" "$R/etc/systemd/system/alfred.service" && grep -q "old helper" "$R/usr/local/lib/alfred/apply-update.sh"'

# Power cut mid-update: the boot-time repair puts the previous build and unit files back.
reset_root; stage new "$T/key.pem"; helper
cp "$R/usr/local/bin/alfred" "$R/new.bin"
build old >"$R/usr/local/lib/alfred/alfred.prev"
printf '{"state":"installing","message":"x"}\n' >"$R/usr/local/lib/alfred/update-status.json"
env PATH="$FAKE:$PATH" ALFRED_HELPER_ROOT="$R" bash scripts/apply-update.sh --recover >/dev/null 2>&1
check "--recover: previous build and unit files back" 'installed old && grep -q "old alfred.service" "$R/etc/systemd/system/alfred.service" && state | grep -q rolled_back'

echo "== release image workflow"
W=.github/workflows/release-image.yml
check "image workflow: no --ignore-missing" '! grep -q -- "--ignore-missing" $W'
check "image workflow: checks the archives' release signatures" 'grep -q "check_release_signature \"rel/\$f\" \"rel/\$f.sig\"" $W && grep -q "deploy/release-key.pub" $W'

echo "== hub service and image settings"
check "alfred.service: no raw sockets, capabilities bounded" '! grep -E "^[^#]*CAP_NET_RAW" deploy/hub/alfred.service && grep -q "^CapabilityBoundingSet=CAP_NET_BIND_SERVICE$" deploy/hub/alfred.service'
check "alfred.service: no MemoryDenyWriteExecute / PrivateDevices" '! grep -Eq "^(MemoryDenyWriteExecute|PrivateDevices)=" deploy/hub/alfred.service'
for p in '**/target' '**/node_modules' '**/secrets.yaml' '**/*.key' '**/*.pem' '.env' '.env.*' '**/*.redb' 'data'; do
  check ".dockerignore excludes $p" 'grep -qxF -- "$p" .dockerignore'
done

echo
[ $fail = 0 ] && echo "ALL PASSED" || echo "SOME FAILED"
exit $fail
