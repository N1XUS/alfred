# Contributing

Bug reports, device reports ("works", "does not work, here is the log") and pull requests are welcome. For a larger change open an issue first, so the work is not wasted. Security problems: [SECURITY.md](SECURITY.md).

- `main` is protected: every change is a pull request and needs all four CI checks.
- Keep a pull request to one subject and say how you tested it.
- Tests must not touch real devices or accounts; use the fakes next to the existing tests.
- New texts in the interface go through the translation files: [docs/i18n.md](docs/i18n.md).
- No passwords, keys, addresses or other personal data in code, tests or logs.
- Contributions are under the project's licence, Apache 2.0.

## Quick start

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

## Build for a Raspberry Pi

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

`RELAY=1 ./scripts/build-pi.sh` also builds `alfred-relay`.

`install.sh` is a thin wrapper around the one-line installer (`get.sh --binary`): same checks, user, units and rollback. How updates are installed and undone: [docs/updates.md](docs/updates.md). Updates after that need no sudo:

```bash
ALFRED_HOST=alfred@alfred.local ./scripts/deploy-pi.sh
```

A local build has no release signature: `deploy-pi.sh` marks it as unsigned for the update helper, which installs it but keeps the service files as they are (only signed releases update those).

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
| `apps/ios` | iPhone app |
| `firmware/esphome` | ESP32 board setups |
| `site/` | landing page |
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
Security checks run on every pull request too, without blocking the merge: `.github/workflows/security.yml` (cargo-deny with `deny.toml`, npm audit, zizmor, gitleaks) and `.github/workflows/codeql.yml`. New Actions steps are pinned by commit SHA (docs/security.md → Supply chain).

Translations: [docs/i18n.md](docs/i18n.md).
