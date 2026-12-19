# Terminal

Settings › System › Terminal (owner only): a real interactive shell on the hub's machine, in the browser. Code: `crates/alfred/src/terminal/` (switch, ticket, limits, PTY), `crates/alfred/src/api/terminal.rs` (who / from where, WebSocket), UI `ui/src/components/TerminalPanel.tsx` + `ui/src/components/terminal/xterm.ts` (lazy chunk).

## What it can do

- Runs as the hub's service user (`alfred` with `scripts/install.sh`), under the same systemd limits as the hub (`NoNewPrivileges`, `ProtectSystem=strict`): no `sudo`, no `apt`, writes only in `/var/lib/alfred`
- Can read **everything the hub stores**, saved passwords, keys and tokens included. Don't paste commands you don't understand
- Can **replace the hub program**: without sudo, through the update folder (`/var/lib/alfred/update`). No root that way, but whoever got in can stay in after the terminal is turned off. A terminal you didn't open: change the password and reinstall the hub
- For anything that needs root: SSH, as before
- Shell: first existing of `$SHELL`, `/bin/bash`, `/bin/sh` (`nologin` / `false` skipped). Starts in the service user's home
- Linux and macOS; elsewhere "not available on this system"

## Who and where (all checked by the hub)

- **Off by default.** Only the owner can turn it on; a new owner (transfer) starts with it off. Turning it off: any time, no password, also from away
- Turning on and **every** opening: password again, plus a new authenticator code with two-factor on (recovery codes not accepted). Throttled together with step-up. A recent step-up does not count. An authenticator code works once: opening right after turning on needs the next code (up to 30 s)
- Only a browser signed in with the password: long-lived tokens, MCP / OAuth clients, phone tokens, guest links, members and admins → 403. No service, assistant tool, MCP tool, automation or plugin API reaches it
- **Home network only**; unclear = away. Refused:
  - tunnel origin port (`http.tunnel_port`), Alfred relay, any `Forwarded` / `X-Forwarded-*` / `X-Real-IP` / `Via` / `CF-*` … header
  - peer not loopback / RFC 1918 / ULA. Link-local, 100.64/10 (Tailscale, CGNAT) and public addresses count as away
  - peer listed in `http.trusted_proxies` (other than loopback)
  - `Host` missing, doubled or public: only private addresses, `localhost`, `.local` / `.lan` / `.home.arpa` / `.internal` and names without a dot
- `Origin` must be the hub's own page: same scheme, host and port; `http.cors_origins` does not count. So the Vite dev server can't open it: use a built UI
- One session at a time

## Hard off

- `terminal = false` at the top of `alfred.toml` (before the first `[section]`), or `ALFRED_TERMINAL=0` in the service environment. Either one wins; the UI can't change it. Any value other than `1` / `true` / `yes` / `on` is off. Restart the hub after a change

## Session

- Ends after 10 min without typing (output does not count) or 1 h in all; on closing the tab or leaving the page, sign-out, revoked sign-in, password change, ownership transfer, turning the terminal off, "End that session" from another window, hub shutdown
- Ending: hang-up, 400 ms, then SIGKILL for every process of the shell's session and everything below it; the shell is reaped. Reconnecting = a new shell
- Environment: only `TERM`, `HOME`, `PATH`, `LANG`, `SHELL`; no hub variables (`ANTHROPIC_API_KEY` …). Every descriptor except the terminal is closed; ambient capabilities dropped; signals at their defaults, so Ctrl-C works even when the hub was started with `&`
- Output: at most 256 KiB sent and not yet drawn by the browser, then the program writing it waits (`yes`, `cat /dev/zero` don't grow the hub)
- Access log (`terminal`): turned on / off, opened, closed (reason, minutes), wrong passwords, refusals, with user and address. Never what is typed or shown. Opening also notifies the owner
- UI: keys row (Esc, Tab, Ctrl, arrows) for phones, light / dark, screen-reader mode, F6 leaves the terminal with the keyboard

## Protocol

- `GET /api/terminal` → `{ enabled, blocked: null | "config" | "unsupported" | "away" | "session", code_required, active: { since, ip } | null, idle_secs, max_secs }`
- `POST /api/terminal/enable` `{ password, code? }` → status · `POST /api/terminal/disable` → status · `DELETE /api/terminal/session` → `{ ended }`
- `POST /api/terminal/ticket` `{ password, code? }` → `{ ticket, expires_in: 30 }`: single use, bound to this sign-in; a newer ticket replaces it
- Errors: 400 wrong / missing password or code (never 401) · 403 refused · 409 a session is open · 429 throttled
- `GET /api/terminal/ws`: no parameters in the URL. First message within 10 s: text `{"type":"open","access_token","ticket","cols","rows"}`
  - Browser → hub: binary = typed bytes (≤ 64 KiB per message); text `{"type":"resize","cols","rows"}`, `{"type":"ack","bytes"}` (output drawn)
  - Hub → browser: text `{"type":"ready"}`, binary = output, text `{"type":"exit","reason"}` then close. Reasons: `exited disconnected idle max_time signed_out disabled closed shutdown failed refused` (`refused` with `message`, `i18n`)

## Known limits

- A program that detaches itself completely (double fork with `setsid`) after its parent has gone can outlive the session; it ends with the hub's service
- The shell may write its history file into the service user's home
- A proxy on the hub itself that removes every forwarding header **and** rewrites `Host` and `Origin` to local ones can't be told from a local browser. Don't publish the hub through one
- The switch is part of a backup: restoring one brings back its state (for the same owner)
