# Installer, updates, releases

For users: [Install](guide/install.md), [Backups and updates](guide/backups-and-updates.md).

## First account

- Open the printed address; creating the first account from another machine needs the setup code: `sudo alfred setup-code` on the hub (or `journalctl -u alfred`).
- Code kept in `/var/lib/alfred/setup-code` (0600) across restarts; deleted once the first account exists (then `setup-code` says onboarding is done).
- `setup-code` config dir: `-c` / `ALFRED_CONFIG`, else `./data`, else `/var/lib/alfred` when `./data` has no code (sudo drops the environment).
- Requests through a proxy or tunnel on the hub (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`, relay, Cloudflare) always need the code, even from loopback.
- Set the home location (or "Use my location") on the welcome screen; left blank, Repairs shows "Home location not set" until Settings › General has it (sun, weather and the home zone use a placeholder until then).
- Repairs also flags mDNS discovery off (UDP 5353 taken, e.g. by avahi-daemon, or devices on another VLAN); adding devices by IP still works.
- Starts empty (no demo devices).

## Update helper

Updates after that need no sudo: `install.sh` also sets up a root update helper (`alfred-update.path` → `/usr/local/lib/alfred/apply-update.sh`). A build placed in `/var/lib/alfred/update/alfred` (by `scripts/deploy-pi.sh` over SSH, or uploaded by the owner in Settings → System → Update hub: pick the release archive together with its `.sig`; unsigned builds only with the owner's "Allow unsigned builds" switch) is checked (Linux ELF for this CPU, `--version` run as the `alfred` user, never as root), installed, the hub restarted, and the previous build restored if `/api/health` (on `[http] port` from `alfred.toml`) does not answer within a minute. The swap is atomic (copy, sync, rename); if the update is cut off by a power loss, the next hub start (`ExecStartPre=` `apply-update.sh --recover`, as root) puts the previous build back. Result: `/usr/local/lib/alfred/update-status.json`, `journalctl -t alfred-update`.

One-tap updates: release builds check `release.json` daily (and on Check now in Settings → System → Update hub). A newer version shows there and in Repairs; Update downloads this CPU's archive only if `release.json.sig` verifies against the baked-in Ed25519 key, the version is higher than the running one (no downgrades) and the archive's size and SHA-256 match the signed manifest, then stages the binary for the helper above. Override in `alfred.toml`: `[update] feed = "https://…"`, `public_key = "…"`, `check = false`.

## Staying up unattended

- Watchdog: the hub turns on the systemd watchdog itself (`WATCHDOG_USEC=` over `$NOTIFY_SOCKET`; the unit only allows it with `NotifyAccess=main`) and pings it while a heartbeat that touches the state and database locks keeps answering. Stuck for over a minute → it writes `last-crash.txt` and stops pinging; systemd restarts it 90 s later. Older units and older builds simply run without it.
- Safe mode: a start counts as failed until the hub has been up 5 minutes or stops cleanly (`boot-attempts.json`, per build). After 3 failed starts of the same build, the next one skips integrations, plugins, automations and the planners; the UI, backups, updates and remote access stay up. Settings → System and Repairs show why, with the crash note (panic or stall + last log lines); Start normally restarts it. `/api/health` says `safe_mode`, so the update helper rolls back a build that only starts that way. `ALFRED_SAFE_MODE=1` forces it.
- SD card: history, logbook and statistics batches commit without a disk sync and reach the disk with the next synced commit (settings changes, at least every 60 s, clean shutdown). A power cut loses at most a minute of history; the database stays consistent. Settings → System shows disk syncs per hour.

## Publishing a release

- Once: `cargo run -p alfred -- release-keygen --out ~/.config/alfred/release.key > deploy/release-key.pub`. Keep the secret key offline and backed up (whoever has it can publish updates every hub installs); commit `deploy/release-key.pub`.
- `GITHUB_REPO=owner/repo scripts/release.sh` builds the installed musl targets into `dist/release/v<version>/`: `alfred-linux-<arch>.tar.gz`, `install.sh` (repo baked in), `SHA256SUMS`, `release.json` + `release.json.sig` (signed manifest for in-app updates), `alfred-linux-<arch>.tar.gz.sig` (detached signature for manual upload; `alfred release-sign --upload`). The public key and the feed `https://github.com/<repo>/releases/latest/download` are baked into the builds; `SIGNING_KEY=path` picks the secret key (default `~/.config/alfred/release.key`); `UNSIGNED=1` skips signing (those builds cannot update from the app).
- Binaries from CI instead of a local build: run "Release build" (`.github/workflows/release-build.yml`, Actions → Run workflow) on the release commit, then `FROM_RUN=<run id>` (a green manual run of exactly this commit only). It also takes the run's SBOM (`alfred-sbom.spdx.json`, in `SHA256SUMS`); the binaries carry signed build provenance on GitHub (`gh attestation verify`, docs/security.md → Supply chain). Signing still happens only here, with the local key
- Add `PUBLISH=1` to create the `v<version>` release with `gh` and upload those assets; `SKIP_BUILD=1` repackages the existing binaries (they must have been built by this script, so the key and feed are baked in).
- `scripts/test-get.sh` runs the installer end to end in Docker against a local server with GitHub's URL layout (install, step and summary output, upgrade, bad checksum, rollback, uninstall, purge keeping an existing `alfred` login account).
