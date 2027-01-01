# Remote access & mobile

Options (combinable):

1. **Alfred Relay** (built-in, self-hostable): hub keeps one outbound WebSocket to a relay on a VPS; relay forwards HTTP + WebSocket traffic for `https://<hub_id>.<relay-domain>/…` (subdomain mode, recommended) or `https://<relay>/h/<hub_id>/…` (path mode, single tenant). No port forwarding, works behind CGNAT. End-to-end auth still enforced by the hub (relay only forwards bytes).
2. **Cloudflare Tunnel** (free plan, own domain): hub runs a locally installed `cloudflared`; Settings › Remote. See docs/cloudflare-tunnel.md.
3. **Reverse proxy** (Caddy/nginx/Traefik/Tailscale Funnel): set `http.trusted_proxies` in `alfred.toml` so `X-Forwarded-For` is honoured. Examples in `deploy/`.
   - Requests the proxy forwards from the internet count as away (step-up, home-only accounts and links refused); LAN clients through the proxy stay home when the proxy sends their address.
   - Proxy not listed in `trusted_proxies`: everything through it counts as away (the hub cannot tell who it forwards).
4. **Tailscale/WireGuard** LAN access — nothing to configure.

Mobile: UI is a PWA (Add to Home Screen). `Settings → Remote → Browser sign-in link` shows a QR code with `public_url#token=<long-lived token>`; scanning opens the web UI in the phone's browser, logged in (no app). The Alfred app pairs elsewhere: Settings → Phones → Add phone (`POST /api/mobile/pair`, docs/mobile-api.md); both panels link to each other.

## Relay modes (security)

The hub UI keeps its login token in `localStorage` of the page's origin. Browsers isolate storage, cookies and service workers **per origin**, not per path.

| Mode | URL | Origin | Use for |
|---|---|---|---|
| **Subdomain** (`--domain relay.example.com`) | `https://<hub_id>.relay.example.com/` | one per hub | **any relay serving more than one hub owner** (recommended default) |
| **Path, single tenant** (no `--domain`) | `https://relay.example.com/h/<hub_id>/` | shared | your own relay for **one** hub; a second hub id is refused (403) |
| **Path, multi tenant** (`--allow-path-mode`) | `https://relay.example.com/h/<hub_id>/` | shared by all hubs | only when **all** hub owners fully trust each other |

- Path mode puts every hub on the relay's single origin: a page served by any hub (e.g. a malicious hub owner's) can read other hubs' `localStorage['alfred.token']` and call their API. Hence path mode is single-tenant unless `--allow-path-mode` is given; with several registered hubs and neither `--domain` nor `--allow-path-mode`, the relay refuses to start.
- With `--domain`, `/h/<hub_id>/…` links redirect (308) to `https://<hub_id>.<domain>/…` (unless `--allow-path-mode`).
- Path mode: relay strips `Set-Cookie`, `Service-Worker-Allowed` and `Clear-Site-Data` from hub responses (they would act on the shared origin). Subdomain mode: `Set-Cookie` with a `Domain=` attribute is stripped (it would reach sibling hubs). These reduce, but cannot remove, the shared-origin risk of path mode.
- Subdomain mode needs wildcard DNS (`*.relay.example.com`) and a wildcard certificate (e.g. Caddy with a DNS challenge). Consider adding the relay domain to the Public Suffix List for a public multi-tenant relay.
- Who may come in through the relay (or any other way from away: Cloudflare Tunnel, a reverse proxy forwarding the internet, port forwarding; docs/security.md "Away from home"): `local_only` users never (REST, WebSocket, MCP → 401); guest links only when the admin ticked "Works away from home" for that link (default: home network only; redeem and every request of its sessions are refused from away otherwise). Restricted users and guests cannot pair phones. See `docs/api.md` "Guest links".
- Step-up from away (Settings › Security, on by default): from away (relay included), unlocking a lock, disarming the alarm and opening a garage / gate / door cover or a valve ask for the password or a 6-digit authenticator code first; the answer counts for `step_up_minutes` (default 5) on that session. Same for approving such an assistant / MCP action from away. At home nothing changes. Away is decided once per request and fails closed. The hub knows a request came through the relay from the `x-alfred-via` header the tunnel stamps on every forwarded request (a client cannot remove it through the relay; on the home network, sending it yourself only makes the hub stricter, which is how to try step-up locally: `curl -H 'x-alfred-via: relay' …`). See `docs/api.md` "Step-up from away".
- The hub learns its public URL from the relay on connect (`X-Alfred-Public-Url`), so `public_url` and the pairing QR code use the subdomain form automatically.

## Relay abuse limits

| Flag (env) | Default | Effect |
|---|---|---|
| `--registration-token` (`ALFRED_RELAY_REGISTRATION_TOKEN`) | none | claiming a new hub id requires header `X-Alfred-Registration-Token`; known hubs reconnect with their secret only. Hub: `PUT /api/remote {"registration_token"}` |
| `--registrations-per-hour` | 10 | new hub-id claims per client address per hour (429) |
| `--max-hubs` | 10000 | total registered hub ids (503) |
| — | 1 h | claimed ids whose hub never completed a tunnel session are released |
| `--max-body` | 4 MiB | request body forwarded to a hub (≤ 16 MiB) |
| `--body-timeout` (`ALFRED_RELAY_BODY_TIMEOUT`) | 30 s | time for the whole request body to arrive (408); 4 MiB in 30 s needs ≈ 1.2 Mbit/s, so raise it along with `--max-body` |
| `--max-streams-per-ip` | 32 | concurrent requests + websockets per client address (429) |
| `--inflight-budget` | 256 MiB | global budget of buffered request bodies (503), taken as bytes arrive; one hub can hold ¼ of it, one client address 1/16 (each at least one `--max-body`) |
| `--trusted-proxy` (`ALFRED_RELAY_TRUSTED_PROXIES`, comma separated) | none | proxies (e.g. Caddy on `127.0.0.1`) whose `X-Forwarded-For` last hop is used as the client IP; set it when the relay runs behind a reverse proxy, otherwise all clients share the proxy's IP for the limits above |

- WebSocket messages from a client: at most 4 MiB (the hub's own limit), larger ones close that socket; from 64 KiB on they count against `--inflight-budget` too.
- A hub's slot is free again as soon as the hub has sent its answer; a client that reads slowly only keeps its own address's stream. One that takes nothing for 60 s is disconnected (not with `--tls-cert`).
- A download the client reads much more slowly than the hub sends is cut off once 512 chunks wait for it (128 MiB at most).
- Client address: IPv4 address, or the /64 network of an IPv6 address.
- Slow request headers: 30 s for a request's headers, then the connection is closed; the same for connections idle between requests (not WebSockets or running answers). A reverse proxy should keep idle connections to the relay for less than that (`keepalive 20s` in the sample `deploy/relay/Caddyfile`, which also limits slow headers from clients).
  - With `--tls-cert/--tls-key` this covers HTTP/1.1 connections; HTTP/2 ones (offered only there) have no such limit. Prefer a reverse proxy on a public relay.

`hubs.json` is written asynchronously (debounced) and flushed on shutdown.

## Relay tunnel protocol (v1)

Binary: `alfred-relay` (`crates/alfred-relay`). Config via env / flags: `--listen 0.0.0.0:8443`, `--public-url https://relay.example.com`, `--data-dir`, `--domain relay.example.com` for subdomain routing (recommended), `--allow-path-mode`, plus the limits above. TLS: put Caddy in front (and pass `--trusted-proxy 127.0.0.1`), or `--tls-cert/--tls-key`.

Hub side: `crates/alfred/src/remote.rs`.

### Registration

Hub connects: `GET wss://<relay>/_tunnel` with headers
`X-Alfred-Hub-Id: <hub_id>` (random 16 hex chars generated once) and
`X-Alfred-Hub-Secret: <secret>` (random 32 bytes hex generated once).
Optional `X-Alfred-Registration-Token: <token>` (required by relays with `--registration-token` to claim a new id).
First connection with an unknown hub_id claims it (relay stores sha256(secret)). Later connections must present the same secret, else 403. A newer connection for the same hub replaces the old one. Rejections carry a plain-text reason in the body (403 wrong secret / single-tenant relay / missing registration token, 429 registration rate limit, 503 relay full).
The upgrade response carries `X-Alfred-Public-Url: <url>`: the hub's public URL (subdomain form when the relay has a domain).

### Frames

WebSocket text frames, JSON. Bodies base64 (standard, padded).

Relay → hub:
```json
{"t":"req","id":17,"method":"GET","path":"/api/states?x=1","headers":[["accept","application/json"]],"body":"<b64>"}
{"t":"ws_open","id":18,"path":"/api/websocket","headers":[...]}
{"t":"ws_msg","id":18,"text":"..."}          // or "bin":"<b64>"
{"t":"ws_close","id":18}
{"t":"cancel","id":17}                       // client went away: abort request/stream 17
{"t":"ping"}
```
Hub → relay:
```json
{"t":"res","id":17,"status":200,"headers":[["content-type","application/json"]],"body":"<b64>"}
{"t":"res_start","id":17,"status":200,"headers":[...]}   // streaming (SSE): then res_chunk*, res_end
{"t":"res_chunk","id":17,"body":"<b64>"}
{"t":"res_end","id":17}
{"t":"ws_msg","id":18,"text":"..."}
{"t":"ws_close","id":18}
{"t":"pong"}
```
Hub sends `res` when the local response has a content-length ≤ 1 MiB, otherwise (SSE, chunked, large) `res_start`/`res_chunk`/`res_end`. There is no `ws_open` ack: the relay upgrades the client immediately; hub answers `ws_close` if the local socket can't be opened. Unknown `t` values are ignored (forward compat). Tunnel WebSocket frames may be up to 64 MiB (a 16 MiB body base64'd).

`path` is the path **after** the `/h/<hub_id>` prefix, always starting with `/` (the hub refuses anything else, and any path that would change the local host or port: HTTP 400, WebSocket `ws_close`; it never follows redirects). Hop-by-hop headers (connection, upgrade, keep-alive, transfer-encoding, host) stripped both ways. Relay drops client-supplied `X-Forwarded-*`/`Forwarded`/`X-Real-IP` and adds `X-Forwarded-For: <client ip>` (single value: TCP peer, or last hop of a `--trusted-proxy`), `X-Forwarded-Proto`, `X-Forwarded-Prefix: /h/<hub_id>` (path mode).

Relay errors: missing auth headers 401, bad hub id/secret format 400, offline hub 502, > 64 concurrent requests or websockets per hub or > `--max-streams-per-ip` per client 429, body too large 413, body not complete within `--body-timeout` 408, in-flight body budget (or the hub's / client's share of it) exhausted 503, request not taken by the hub, or no first response frame, in 60 s 504. `/h/<hub_id>` redirects (308) to `/h/<hub_id>/` (or to the subdomain with `--domain`). Hub ids must be valid DNS labels (`[a-z0-9-]`, ≤ 63).

Limits: request body ≤ 4 MiB by default (`--max-body`, protocol max 16 MiB); request timeout 60 s for the first response frame (streaming responses then have no timeout; client disconnect sends `cancel`); ping every 20 s, connection dropped after 60 s silence. Hub reconnects with exponential backoff (1 s → 60 s).

Hub executes tunneled requests by proxying to its own local listener (`http://127.0.0.1:<port>`), so behaviour is identical to direct access. Messages queued towards one tunneled local WebSocket are bounded (256); a socket that falls behind is closed (`ws_close`).
