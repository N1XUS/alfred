# Alfred

Fast, AI-native home automation hub written in Rust. Home Assistant–style model (entities, services, events, automations, scenes, scripts), single static binary, runs on a Raspberry Pi 2.

- **Core:** event bus, state machine, entity/device/area registry, history + logbook (redb, SD-card friendly batching), Jinja templates (`states()`, `is_state()`, `state_attr()`, …).
- **Automations:** HA-compatible YAML/JSON (import your HA `automations.yaml`/`scripts.yaml`/`scenes.yaml` in Settings → Import) — triggers (state, numeric_state, time, time_pattern, sun, event, template, mqtt, webhook, homeassistant start), conditions, actions (service, choose, if, repeat, parallel, sequence, wait_template, wait_for_trigger, delay, scene, notify, ai, variables, stop), modes, traces.
- **AI:** Claude (default `claude-opus-5-5`), OpenAI, or local Ollama. Chat assistant that can read and control the house, draft automations from plain language, `ai.ask` service for automations.
- **Integrations:** demo, helpers (input_*/counter), MQTT + discovery (Zigbee2MQTT, Tasmota, ESPHome), sun, time/date, system monitor, template, command_line, REST, wake-on-LAN, notify (ntfy, Telegram, Pushover, webhook), zone/person/device_tracker, Philips Hue, Tuya local (LAN protocol 3.1–3.5, incl. IR blasters; see [docs/tuya.md](docs/tuya.md)).
- **Capability-driven devices:** HA-standard capability attributes everywhere (`supported_features` bitmasks, colour modes, effects, HVAC/preset/fan/swing modes, temperature/humidity ranges, tilt…); per-entity UI options (`options.ui.widget`); hub-side weekly **climate schedules** with temporary manual override (`climate.set_schedule`); Hue effects, gradients and bridge scenes; a demo house exercising all of it (heat_cool thermostat, scheduled TRV, effect light, IR remote with learning).
- **Plugins:** any language, JSON-RPC over stdio. SDKs: Python, Node, Rust. Install from git or a folder. See [docs/plugin-guide.md](docs/plugin-guide.md).
- **Remote access:** built-in tunnel to a self-hostable relay (`alfred-relay`) — no port forwarding. Or put it behind Caddy / Cloudflare Tunnel / Tailscale. See [docs/remote.md](docs/remote.md).
- **UI:** Rivet (`@rivetjs` + `@rivetjs/ui`) PWA, embedded in the binary.
- **API:** REST + WebSocket, HA-flavoured. See [docs/api.md](docs/api.md).

## Quick start (dev)

Rust via Homebrew rustup puts tools in `/opt/homebrew/opt/rustup/bin`; add it to `PATH` if `cargo` is not found:

```bash
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
```

```bash
(cd ui && npm ci && npm run build)   # optional: embeds the UI
cargo run -p alfred -- -c ./data --demo   # --demo / ALFRED_DEMO=1: seed the demo house
```

Open http://localhost:8123 and create the admin user. Or from the CLI: `alfred -c ./data user-add admin 'a-strong-password' --admin`.
- Demo house (devices, floor plan) only with `--demo` or `ALFRED_DEMO=1`, and only on a fresh data dir; plain `alfred run` starts empty.

UI work, with the hub above running on 8123:

```bash
cd ui && npm ci
npm run dev          # rebuilds on save + serves http://localhost:5173, /api proxied to the hub
ALFRED_HUB=http://127.0.0.1:9123 npm run dev   # hub on another port
npm run mock         # no hub at all: a mock API server (ui/mock/)
```

Shortcuts: `just check | test | ui | pi | deploy | release` (see `justfile`; optional, CI does not use it).

## Install on a Raspberry Pi (one line)

On a Pi 2 or newer (or any Linux box with systemd), from a released build:

```bash
curl -fsSL https://github.com/N1XUS/alfred/releases/latest/download/install.sh | sudo sh
```

Downloads the build for the CPU (ARMv7 / ARM64 / x86_64), checks its SHA-256, creates the `alfred` user, installs the service and the no-sudo update helper, starts the hub and prints its address. Running it again upgrades in place (data in `/var/lib/alfred` is kept; a new version that does not come up is rolled back). Before it changes anything it checks that the hub port is free (or held by Alfred itself), that there is enough disk space, and warns when the clock is not NTP-synchronised yet. Options after `sh -s --` (`-h` lists them): `--version X`, `--archive FILE` / `--binary FILE` (local build, no download), `--uninstall` (keeps `/var/lib/alfred` and the secrets in `/etc/alfred/env`), `--purge` (removes those too). The HTTP port is `[http] port` in `/var/lib/alfred/alfred.toml` (default 8123). On a first install it prints how to get the onboarding setup code (`sudo alfred setup-code`), needed when the first account is created from another device.

First run:
- Open the printed address; creating the first account from another machine needs the setup code: `sudo alfred setup-code` on the hub (or `journalctl -u alfred`).
- Code kept in `/var/lib/alfred/setup-code` (0600) across restarts; deleted once the first account exists (then `setup-code` says onboarding is done).
- `setup-code` config dir: `-c` / `ALFRED_CONFIG`, else `./data`, else `/var/lib/alfred` when `./data` has no code (sudo drops the environment).
- Requests through a proxy or tunnel on the hub (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`, relay, Cloudflare) always need the code, even from loopback.
- Set the home location (or "Use my location") on the welcome screen; left blank, Repairs shows "Home location not set" until Settings › General has it (sun, weather and the home zone use a placeholder until then).
- Repairs also flags mDNS discovery off (UDP 5353 taken, e.g. by avahi-daemon, or devices on another VLAN); adding devices by IP still works.
- Starts empty (no demo devices).

Publishing a release (GitHub Releases):
- Once: `cargo run -p alfred -- release-keygen --out ~/.config/alfred/release.key > deploy/release-key.pub`. Keep the secret key offline and backed up (whoever has it can publish updates every hub installs); commit `deploy/release-key.pub`.
- `GITHUB_REPO=owner/repo scripts/release.sh` builds the installed musl targets into `dist/release/v<version>/`: `alfred-linux-<arch>.tar.gz`, `install.sh` (repo baked in), `SHA256SUMS`, `release.json` + `release.json.sig` (signed manifest for in-app updates), `alfred-linux-<arch>.tar.gz.sig` (detached signature for manual upload; `alfred release-sign --upload`). The public key and the feed `https://github.com/<repo>/releases/latest/download` are baked into the builds; `SIGNING_KEY=path` picks the secret key (default `~/.config/alfred/release.key`); `UNSIGNED=1` skips signing (those builds cannot update from the app).
- Add `PUBLISH=1` to create the `v<version>` release with `gh` and upload those assets; `SKIP_BUILD=1` repackages the existing binaries (they must have been built by this script, so the key and feed are baked in).
- `scripts/test-get.sh` runs the installer end to end in Docker against a local server with GitHub's URL layout (install, upgrade, bad checksum, rollback, uninstall).

## Raspberry Pi 2 (from source)

```bash
rustup target add armv7-unknown-linux-musleabihf
brew install zig && cargo install cargo-zigbuild
./scripts/build-pi.sh
ssh pi@raspberrypi 'mkdir -p scripts deploy/hub'
scp target/armv7-unknown-linux-musleabihf/release/alfred pi@raspberrypi:
scp scripts/install.sh scripts/get.sh scripts/apply-update.sh pi@raspberrypi:scripts/
scp deploy/hub/alfred.service deploy/hub/alfred-update.path deploy/hub/alfred-update.service pi@raspberrypi:deploy/hub/
ssh -t pi@raspberrypi 'sudo ./scripts/install.sh ./alfred'
```

`install.sh` is a thin wrapper around the one-line installer (`get.sh --binary ./alfred`, or `--archive` for a release `.tar.gz`): same checks, user, units and rollback. `RELAY=1 ./scripts/build-pi.sh` also builds `alfred-relay`.

Updates after that need no sudo: `install.sh` also sets up a root update helper (`alfred-update.path` → `/usr/local/lib/alfred/apply-update.sh`). A build placed in `/var/lib/alfred/update/alfred` (by `scripts/deploy-pi.sh` over SSH, or uploaded by the owner in Settings → System → Update hub: pick the release archive together with its `.sig`; unsigned builds only with the owner's "Allow unsigned builds" switch) is checked (Linux ELF for this CPU, `--version` run as the `alfred` user, never as root), installed, the hub restarted, and the previous build restored if `/api/health` (on `[http] port` from `alfred.toml`) does not answer within a minute. The swap is atomic (copy, sync, rename); if the update is cut off by a power loss, the next hub start (`ExecStartPre=` `apply-update.sh --recover`, as root) puts the previous build back. Result: `/usr/local/lib/alfred/update-status.json`, `journalctl -t alfred-update`.

One-tap updates: release builds check `release.json` daily (and on Check now in Settings → System → Update hub). A newer version shows there and in Repairs; Update downloads this CPU's archive only if `release.json.sig` verifies against the baked-in Ed25519 key, the version is higher than the running one (no downgrades) and the archive's size and SHA-256 match the signed manifest, then stages the binary for the helper above. Override in `alfred.toml`: `[update] feed = "https://…"`, `public_key = "…"`, `check = false`.

Staying up unattended:
- Watchdog: the hub turns on the systemd watchdog itself (`WATCHDOG_USEC=` over `$NOTIFY_SOCKET`; the unit only allows it with `NotifyAccess=main`) and pings it while a heartbeat that touches the state and database locks keeps answering. Stuck for over a minute → it writes `last-crash.txt` and stops pinging; systemd restarts it 90 s later. Older units and older builds simply run without it.
- Safe mode: a start counts as failed until the hub has been up 5 minutes or stops cleanly (`boot-attempts.json`, per build). After 3 failed starts of the same build, the next one skips integrations, plugins, automations and the planners; the UI, backups, updates and remote access stay up. Settings → System and Repairs show why, with the crash note (panic or stall + last log lines); Start normally restarts it. `/api/health` says `safe_mode`, so the update helper rolls back a build that only starts that way. `ALFRED_SAFE_MODE=1` forces it.
- SD card: history, logbook and statistics batches commit without a disk sync and reach the disk with the next synced commit (settings changes, at least every 60 s, clean shutdown). A power cut loses at most a minute of history; the database stays consistent. Settings → System shows disk syncs per hour.

```bash
ALFRED_HOST=alfred@alfred.local ./scripts/deploy-pi.sh
```

Static musl binary, no runtime deps. Data in `/var/lib/alfred`, config in `/var/lib/alfred/alfred.toml`, secrets (e.g. `ANTHROPIC_API_KEY`) in `/etc/alfred/env`.

Docker (multi-arch): `docker buildx build --platform linux/arm/v7,linux/arm64,linux/amd64 -f deploy/hub/Dockerfile .`

## Backup / restore

Settings → System → Backup downloads a `.tar.gz` (consistent database snapshot + config + plugins).

Restore from the UI (hub running, owner only): Settings → System → Backups → Restore on a listed backup, or upload a backup file first; the hub restarts on it and keeps the current database as `alfred.redb.pre-restore`.

From the CLI (hub cannot start, or no UI access), with the hub stopped:

```bash
sudo systemctl stop alfred
sudo -u alfred alfred -c /var/lib/alfred restore alfred-backup-YYYYMMDD-HHMM.tar.gz
sudo systemctl start alfred
```

- The `alfred` user must be able to read the archive: copy it from a home directory first (`sudo install -m 0644 ~/alfred-backup-….tar.gz /tmp/`); the CLI says so on "permission denied".
- Run as root instead: restored files are handed to the config dir's owner.

## Remote / mobile access

1. **Alfred relay (recommended):** run `alfred-relay` on any VPS (see `deploy/relay/`), then in the UI → Settings → Remote, enter the relay URL. With `--domain relay.example.com` (wildcard DNS + cert) your hub gets its own origin `https://<hub-id>.relay.example.com/` — **required if the relay serves more than one hub owner**. Without `--domain` the relay runs in single-tenant path mode (`https://relay.example.com/h/<hub-id>/`, one hub only): hubs under `/h/` share a browser origin and could read each other's login tokens, so multi-hub path mode needs the explicit `--allow-path-mode` and is only for mutually trusting owners. See [docs/remote.md](docs/remote.md#relay-modes-security). Install it as a PWA on your phone.
2. **LAN pairing:** Settings → Remote → Pair phone works without a relay; the QR code logs your phone in on the home network.
3. **Tailscale:** install on the Pi, use `http://<pi>.ts.net:8123`.
4. **Cloudflare Tunnel:** point the tunnel's service at the hub's tunnel origin `http://127.0.0.1:8124` (`[http] tunnel_port`, loopback only), not 8123; set up from Settings → Remote. See [docs/cloudflare-tunnel.md](docs/cloudflare-tunnel.md).
5. **Caddy / nginx:** reverse-proxy to `127.0.0.1:8123`; add the proxy IP to `http.trusted_proxies`.

## Layout

| Path | What |
|---|---|
| `crates/alfred` | hub binary + library |
| `crates/alfred-tunnel` | hub-side tunnel client |
| `crates/alfred-relay` | relay server |
| `crates/alfred-plugin` | Rust plugin SDK |
| `sdk/` | Python / Node plugin SDKs, fake hub for testing |
| `plugins/examples` | example plugins |
| `ui/` | Rivet web UI |
| `deploy/`, `scripts/` | systemd, Docker, Caddy, install/build scripts |

## Tests

```bash
cargo test --workspace
cargo fmt --all --check                # run `cargo fmt --all` to fix
cargo clippy --workspace --all-targets -- -D warnings
(cd ui && npm run check && npm test)   # npm test includes the i18n check (npm run i18n:check for details)
(cd ui && npm run i18n:todo)           # must list 0 hard-coded strings (CI fails otherwise)
node --test sdk/node/test/*.test.mjs   # Node plugin SDK
python3 -m unittest discover -s sdk/testing   # Python fake hub
```

CI (`.github/workflows/ci.yml`) runs the same gates, plus an armv7 musl build (pull requests: the faster `ci-pi` profile; `main`: `release`).

Translations: [docs/i18n.md](docs/i18n.md).

## Licence

Apache 2.0, see [LICENSE](LICENSE). Bundled third-party parts keep their own licences.
