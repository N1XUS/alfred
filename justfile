# Shortcuts for the usual commands (https://github.com/casey/just). Optional: CI and the scripts
# do not need `just`; each recipe is the plain command, so copy it if you don't have it.

export CARGO_INCREMENTAL := "0"

# List the recipes.
default:
    @just --list

# Lint everything (the CI gates without the tests).
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cd ui && npm run check
    cd ui && npm run i18n:todo

# Run all tests: Rust, UI (incl. the i18n check), plugin SDKs.
test:
    cargo test --workspace
    cd ui && npm test
    node --test sdk/node/test/*.test.mjs
    python3 -m unittest discover -s sdk/testing

# Build the UI that the hub embeds (ui/dist).
ui:
    cd ui && npm run build

# Cross-compile the Raspberry Pi 2 build (RELAY=1 just pi: also alfred-relay).
pi:
    scripts/build-pi.sh

# Build and send to the Pi over SSH, no sudo (ALFRED_HOST, ALFRED_SSH_KEY, SKIP_BUILD=1).
deploy:
    scripts/deploy-pi.sh

# Package a release into dist/release/ (GITHUB_REPO=owner/name; PUBLISH=1 to publish).
release:
    scripts/release.sh
