# Cloudflare Tunnel (remote access, free plan)

Alongside the Alfred relay (docs/remote.md). Needs: Cloudflare account (Free plan is enough), a domain on Cloudflare DNS, `cloudflared` installed on the hub. No port forwarding; works behind double NAT / CGNAT (outbound only).

## How it works

- Remotely-managed tunnel (token mode). Hub starts `cloudflared tunnel --no-autoupdate --metrics 127.0.0.1:<random port> run`, token in env `TUNNEL_TOKEN` (never argv → not in `ps` / `/proc/*/cmdline`).
- Cloudflare edge terminates TLS for `https://home.example.com` → tunnel → cloudflared on the hub → `http://localhost:8124` (tunnel origin: a second hub listener on 127.0.0.1 only, `[http] tunnel_port = 8124`, 0 = off).
- Hub never downloads cloudflared. Looks for it at the configured path, else `PATH` + `/usr/local/bin`, `/usr/bin`; rechecked every minute when missing.
- Supervision: restart on exit with backoff 2 s → 120 s (reset after 2 min of uptime); status from `/ready` (`readyConnections`), fallback `/metrics` (`cloudflared_tunnel_ha_connections`), fallback log lines (`Registered` / `Unregistered tunnel connection connIndex=N`).
- Status: `not_installed` · `stopped` (off) · `connecting` · `connected` (n connections, normally 4) · `error` (last error from the log or exit reason).
- Log: last 80 lines in memory (admins, Settings › Remote); token, long base64-like strings and `key=value` secrets replaced by `[redacted]`. Not written to the hub log except at debug level (scrubbed too).
- Entity `binary_sensor.remote_tunnel` (device class connectivity; attributes `status`, `connections`, `down_since`, `last_error`); exists only while the tunnel is enabled.
- Repair "Cloudflare Tunnel is not connected" when enabled and not connected for > 5 min (link to Settings › Remote).
- Memory: cloudflared ≈ 30–40 MB RSS on armv7 (Pi 2, 1 GiB: fine next to the hub). CPU idle ≈ 0.

## Install cloudflared (armv7 / Pi 2)

Option 1, Cloudflare apt repo (armhf packages; updates with `apt upgrade`):

```sh
sudo mkdir -p --mode=0755 /usr/share/keyrings
curl -fsSL https://pkg.cloudflare.com/cloudflare-main.gpg | sudo tee /usr/share/keyrings/cloudflare-main.gpg >/dev/null
echo 'deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main' | sudo tee /etc/apt/sources.list.d/cloudflared.list
sudo apt-get update && sudo apt-get install cloudflared
```

Option 2, official release binary (`cloudflared-linux-arm` for armv7; `-arm64` / `-amd64` for other hubs):

```sh
sudo curl -fsSL -o /usr/local/bin/cloudflared https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-arm
sudo chmod +x /usr/local/bin/cloudflared
```

- Do **not** run `cloudflared service install <token>`: Alfred runs the tunnel; a second copy would double the connections.
- `--no-autoupdate`: update via apt or re-download.
- UDP blocked (QUIC fails, log shows `Failed to dial a quic connection`): add `TUNNEL_TRANSPORT_PROTOCOL=http2` to the Alfred service environment (inherited by cloudflared).

## Cloudflare dashboard

1. Zero Trust → Networks → Tunnels → Create a tunnel → Cloudflared → name it (e.g. `alfred`).
2. Copy the token from the install command (the long `eyJ…` string). Pasting the whole command into Alfred also works.
3. Public hostname: subdomain `home`, domain `example.com`, service **HTTP** `localhost:8124` (tunnel origin port, shown on the tunnel page as "Service to set in Cloudflare"; not the main port 8123, see Security).
4. Alfred: Settings › Remote › Cloudflare Tunnel → token, public address `https://home.example.com`, Enable, Save → status `Connected (4 connections)`.
5. "Test from outside": hub requests `https://home.example.com/api/health?tunnel_nonce=<random>` and checks its own nonce comes back (proves the hostname reaches this hub, not another server). Hairpin through Cloudflare; no third party involved. Public addresses only (SSRF guard; `http://localhost` kept for testing).
6. Pair the phone: Alfred app → Settings › Phones › Add phone (the QR carries the tunnel address as `remote_url`); browser only → Settings › Remote › Browser sign-in link. With the relay off and the tunnel on, both use the tunnel's public address.

## Recommended free settings

- SSL/TLS: mode **Full (strict)**; Edge Certificates → Always Use HTTPS on, minimum TLS 1.2.
- Network: **WebSockets on** (UI live updates, MCP streams).
- WAF → Custom rules (5 on Free): block countries you never travel to, e.g. expression `(http.host eq "home.example.com" and not ip.src.country in {"US" "CA"})` → Block. Optional second rule: block `/api/mcp` except your own clients' countries.
- WAF → Rate limiting rules (1 on Free): `http.host eq "home.example.com" and starts_with(http.request.uri.path, "/api/auth/")`, 10 requests / 10 s per IP → Block 10 s. Alfred also throttles sign-ins itself.
- Caching → Cache Rules: `starts_with(http.request.uri.path, "/api/")` → Bypass cache. (Static UI assets are hashed + immutable; caching them is fine.)
- Bot Fight Mode: **leave off**. On Free it cannot be skipped per path and challenges non-browser clients (phone app, MCP clients, `curl`), breaking `/api`. Super Bot Fight Mode (paid) can skip `/api/*`.
- Security level / "I'm Under Attack": same problem as Bot Fight Mode for API clients; only for emergencies.
- Optional Cloudflare Access (Zero Trust, free ≤ 50 users): Application for `home.example.com`, policy = your emails (one-time PIN or Google/GitHub login). Non-browser clients then need a **service token** sent as `CF-Access-Client-Id` + `CF-Access-Client-Secret` headers (policy action "Service Auth"). The phone app will support those headers later; until then, add a Bypass policy for `/api/*` or skip Access. Alfred's own login still applies behind Access.

## Free plan limits

- Request body ≤ 100 MB: restoring a larger backup must happen on the home network (or through the relay / VPN).
- Response streaming (SSE, WebSockets) works.
- Cloudflare's terms discourage serving video / large media through the free CDN: camera **live video** remotely is discouraged; snapshots and short clips are fine. Use the relay or a VPN (Tailscale/WireGuard) for live video.

## Security on the hub

- Real client IP (#54): `CF-Connecting-IP` is used only on the tunnel origin listener (`127.0.0.1:<tunnel_port>`, default 8124), from a loopback peer, while the tunnel is enabled, and not for requests through the Alfred relay (`x-alfred-via`). On the main port (8123 / HTTPS) it is ignored for the IP. Used for sign-in throttling, bans, the access log.
  - Why a separate port: the remotely managed (token) tunnel takes its ingress from the dashboard and cloudflared cannot add a secret header, so the hub cannot tell cloudflared from a local reverse proxy (nginx / Caddy forwarding client headers) or a plugin on the main port. Only cloudflared should be pointed at the origin port.
  - Upgrade: a tunnel still pointing at `localhost:8123` keeps working, but client IPs fall back to the peer (`127.0.0.1`, or `X-Forwarded-For` of a trusted proxy); the tunnel page shows "Point the tunnel at the tunnel port" (Cloudflare requests seen on another listener in the last 15 min) until the service is changed to `http://localhost:8124`.
  - Remaining limit: any process on the hub can still connect to the origin port and set the header (plugins run as the hub user; no per-process check). Effect is limited: chosen IP for per-IP throttles / the access log; account throttles still apply; the request counts as remote.
- Any request carrying `CF-Connecting-IP` counts as **remote** (same as the relay): never a trusted home network, `local_only` users refused, guest links only if "Works away from home", step-up from away, no reset, first-run setup needs the setup code. On the LAN, sending the header only makes the hub stricter.
- `X-Forwarded-For` still works for `http.trusted_proxies` (default loopback); `CF-Connecting-IP` takes precedence when trusted.
- Token: write-only (`PUT` only), never in API responses, diagnostics (only `enabled`/`status`/`connections`), AI tools or logs; stored in the hub database (owner-only file permissions) like the relay secret. "Remove token" turns the tunnel off.

## Privacy

- Cloudflare terminates TLS: it can see requests and responses (states, camera snapshots, tokens in headers). Fine for most homes; use the relay (end-to-end auth, self-hosted) or a VPN if that is unacceptable.
- Phone location reports (phone API) will be end-to-end encrypted by the app, so Cloudflare cannot read them.

## API / AI

- `GET/PUT /api/remote/cloudflare`, `POST …/restart`, `POST …/test` (docs/api.md). `GET` for non-admins: the summary only (`enabled`, `status`, `connections`, `installed`, `public_url`, `last_error`; no paths, version, arch, logs). `GET /api/remote` → `cloudflare` summary.
- AI/MCP: `system_health` includes the remote summary (relay + tunnel status, no token, no secrets).
- Hub code: `crates/alfred/src/remote/cloudflare.rs`; tests with a fake cloudflared script + fake metrics server (`remote/cloudflare/tests.rs`, `api/tests/cloudflare.rs`).
