# Phone app API (hub side)

Spec for Alfred's own phone app (iPhone first, Android later). Hub code: `crates/alfred/src/mobile/` (`crypto.rs`, `push.rs`, `webhook.rs`), HTTP: `crates/alfred/src/api/mobile.rs`, UI: Settings › Phones (`ui/src/pages/settings/Phones.tsx`). Tests: `mobile/tests.rs` (crypto, vectors, payloads), `api/tests/mobile.rs` (flows, fake APNs).

## Overview

- Pair by QR or short code (Settings › Phones › Add phone; short code → `POST /api/mobile/pair/lookup`) → `POST /api/mobile/register` → long-lived phone token + `webhook_id`.
- Phone → hub: `POST /api/mobile/webhook/<webhook_id>`, always end-to-end encrypted (location, sensors, zones, push registration, notification actions). TLS may end at Cloudflare (remote access); the payload stays sealed.
- Hub → phone: APNs push (token auth, HTTP/2, direct to Apple, no relay); payload encrypted by default.
- Normal REST / WebSocket API: usable with the phone token as the paired user (docs/api.md).
- Not the same as the browser sign-in link (Settings › Remote access › Browser sign-in link, `POST /api/remote/pair`, docs/remote.md): that QR opens the web UI signed in with a long-lived access token (no app, no push, no location); it is not an app pairing and the app does not use it. Each panel links to the other.
- Add phone dialog (Settings › Phones): QR (holds `local_url` + `remote_url`, so one code covers home and away via relay / Cloudflare Tunnel) + short code. Success: no hub event fires on register, so while the dialog is open and the tab visible it polls `GET /api/mobile/devices` every 2 s; a device not there when the code was made, for the code's `user_id` → "Paired" (name), auto-close after 1.5 s. Any close (Done, Esc, backdrop, auto) reloads the list.
- Per phone: device registry entry (`mobile_app_<device_id>`, platform `mobile_app`), `device_tracker.<slug>`, sensors, `notify.mobile_<slug>`; tracker attached to the user's `person`.

## Pairing QR

- Created by `POST /api/mobile/pair` (signed-in user), body `{user_id?, local_url?}`.
  - Own phone: members and above (restricted users and guests: 403, `mobile.pair.ask_admin`; an admin pairs it for them). For another user: admins only (403, `i18n.message = mobile.pair.others_admin_only`), and only for users they manage (owner: anyone; admins: members and below — never the owner or another admin, 403): the phone token acts as that user.
  - At most 5 open codes per user (100 per hub) → 429. Not from a guest-link session or a phone token (403).
  - `local_url` default: `<X-Forwarded-Proto|http>://<Host>` of the request (UI sends `location.origin`).
  - Response `{qr, payload, expires_at, user_id}`; `qr` = the JSON text to encode.
- QR payload (JSON text):

```json
{"v":1,"hub_id":"Zb3…","name":"Home","local_url":"http://alfred.local:8123","remote_url":"https://home.example.com","pair_code":"m1Q…","hub_pub":"e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM"}
```

- `v`: payload version (1). `hub_id`: stable random id of this hub (12 bytes, base64url). `name`: home name. `remote_url`: only when remote access is on.
- Settings › Phones › Add phone › Copy code: copies this JSON (for a phone / simulator without a camera; the app has a paste field).
- `pair_code`: 16 random bytes, base64url; single use; expires after 10 min; bound to the user it was made for (registration attaches the phone to that user, whoever scans it). Kept in memory (a hub restart voids open codes).
- `hub_pub`: hub's static X25519 public key, 32 bytes, base64url without padding. Pin it: it must match on every later exchange.

## Short code (typed pairing)

- Same session as the QR (single use, 10 min, bound to the target user, same caps). `POST /api/mobile/pair` also returns `short_code` (`K7QM-2XRP`), `check_code` (6 digits), `short_locked_until` (non-null → short codes off: `short_code` / `check_code` null, QR only).
- Alphabet: Crockford base32 without I L O U 0 1 → `23456789ABCDEFGHJKMNPQRSTVWXYZ` (30); 8 chars ≈ 39 bits; unbiased (rejection sampling). Shown `XXXX-XXXX`; input: case-insensitive, spaces / dashes ignored, other chars refused.
- Phone sends only `lookup` = hex `SHA-256("alfred-pair-lookup-v1:" ‖ code)` (code canonical: upper case, no dash): a LAN sniffer of the lookup request does not learn the code.
- `POST /api/mobile/pair/lookup` (no bearer) `{lookup}` → 200 = the QR payload exactly (`v, hub_id, name, local_url, remote_url?, pair_code, hub_pub`; no short / check code). Uses the short code up; the session's `pair_code` stays valid for `register`. Registering by QR first also kills the short code (one session).
  - 403 `i18n.message = mobile.pair.short_invalid`: unknown / used / expired / malformed / invalidated (one answer, nothing tells them apart). Compare: constant-time against every open code (no early exit).
  - 429 + `Retry-After` (s): `mobile.pair.short_wait` `{seconds}` (this address) or `mobile.pair.short_locked` `{minutes}` (hub-wide lock).
- Limits (`mobile/mod.rs`):
  - any lookup: 10/min per client IP
  - failures: 5 per client IP per 10 min → that IP waits (blocked even with the right code)
  - failures hub-wide: 20 per 10 min (any IP) → every open short code invalidated + lookups and new short codes off for 15 min (QR unaffected); warning in the hub log; Add phone dialog polls `GET /api/mobile/pair/status` `{short_locked_until}` and shows it
  - guess odds: staying under the lock = ≤ 19 guesses / 10 min ≈ 10⁶ / year; with 100 codes open all the time ≈ 1.5·10⁻⁴ per year, with 1 open code (normal) ≈ 1.5·10⁻⁶. Attacker can keep short codes locked (DoS) — QR still works.
- Check code (key authenticity — over plain LAN http a man in the middle could swap `hub_pub`): `check = u32_be(SHA-256(hub_pub[32 raw bytes] ‖ code[8 ASCII]) [0..4]) mod 10⁶`, zero-padded 6 digits, shown `123 456`. Dialog shows it next to the short code; app shows it after lookup → "Does the hub show the same check code?" → Matches → register; Doesn't match → abort, nothing registered. Shown over https too.
  - Grinding: an attacker needs the code to compute the check; the phone never sends it (only the salted hash; brute-forcing it offline ≈ 6.6·10¹¹ SHA-256 — far past the phone's 10 s timeout). Still a passive sniffer sees the lookup reply (`pair_code`) as with QR over http: register over the LAN has the same exposure as before.
- Test vector (`mobile/tests.rs::short_code_published_vectors`, `AlfredTests/ShortCodeTests.swift`): code `K7QM2XRP`, `hub_pub` = vector key below (`7b4e90…3f13`) → `lookup` `50e6766da9f353635298aa54b07efeca3158cd2c2322f4372ea046c6b8b56ddc`, SHA-256(hub_pub ‖ code) starts `314dc0b2` → check `179186`.
- App: the typed hub address becomes `local_url` (proven reachable); `remote_url` from the reply. Hub has no own mDNS service → no Bonjour discovery; the address is typed (prefilled `alfred.local:8123`; `host[:port]`, IP, `[v6]`, `http(s)://…`; no scheme → http, no port → 8123).

## Register

`POST /api/mobile/register` (no bearer), rate limit 10/min per client IP (429).

```json
{
  "pair_code": "m1Q…", "device_name": "Anna's iPhone", "model": "iPhone16,2", "os": "iOS", "os_version": "18.2",
  "app_version": "1.0.0", "app_id": "app.alfred.ios", "push_platform": "apns", "push_token": "a1b2…",
  "phone_pub": "<X25519 public key, base64url or base64>", "push_e2e": true
}
```

- `device_name` 1–64 chars; other strings ≤ 128. `push_platform`: `apns` | `fcm` | `none` (default none). `push_token`: hex (APNs) or URL-safe text ≤ 4096; optional (send later with `register_push`). `push_e2e` default true (the app ships a Notification Service Extension).
- Input is validated before the code is used up (a bad `phone_pub` keeps the code valid).
- 200:

```json
{"device_id":"01jf…","token":"<64 hex>","webhook_id":"<43 chars>","hub_pub":"…","user":{"id":"…","name":"Anna"},
 "device_tracker":"device_tracker.anna_s_iphone","person":"person.anna","notify_service":"notify.mobile_anna_s_iphone","push_e2e":true}
```

- Errors: 400 invalid input; 403 `i18n.message` `mobile.pair.invalid` (unknown / used) or `mobile.pair.expired`; 429.
- Store `token` (Keychain), `webhook_id`, `device_id`, `hub_pub`, the phone private key (Keychain / Secure Enclave-wrapped).
- Person link: entry with `user_id` = the user → else a person named like the user without a user → else a new person `{name, user_id}`; the tracker is appended to its `device_trackers`.

## Phone token

- Token kind `mobile`: valid on the whole REST / WS API as the paired user (same rights; `local_only` users refused via the relay). Never expires; revoked with the phone (Settings › Phones, or the user's "sign out everywhere").
- Cannot mint or reset credentials (403): `/api/auth/{password,mfa,tokens,revoke_all}`, `/api/oauth/`, `/api/mcp/tokens`, `/api/mobile/pair` — a stolen phone must not leave a credential behind that survives removing it.
- Token gone (removed phone, "sign out everywhere", password reset, account deleted / expired) → the webhook is dead too (404).
- Not listed under Settings › Account & tokens.
- Phone-only: `GET /api/mobile/registration` → the phone's own record (no secrets) + `hub_id` + `settings.min_accuracy_m` + `remote_url` (current tunnel/relay https address, `null` = none); a browser session gets 403. Kept for older apps: the current app takes the same record from `hub_info` (sealed, no token sent).

## Crypto

- Keys: X25519 static–static. Phone: generate once at pairing (CryptoKit `Curve25519.KeyAgreement.PrivateKey`), send the raw 32-byte public key.
- Shared secret: `X25519(phone_priv, hub_pub)` (= `X25519(hub_priv, phone_pub)`); all-zero (low-order key) refused.
- Key derivation: HKDF-SHA256, `ikm` = shared secret, `salt` = ASCII `alfred-mobile-v1`, output 32 bytes, three keys:

| key | `info` (ASCII) | use |
|---|---|---|
| `phone_to_hub` | `alfred phone-to-hub` | webhook request bodies |
| `hub_to_phone` | `alfred hub-to-phone` | webhook responses |
| `push` | `alfred push` | `alfred_enc` in push payloads |

- CryptoKit: `shared.hkdfDerivedSymmetricKey(using: SHA256.self, salt: Data("alfred-mobile-v1".utf8), sharedInfo: Data("alfred phone-to-hub".utf8), outputByteCount: 32)`.
- AEAD: ChaCha20-Poly1305 (IETF, 12-byte nonce, 16-byte tag), fresh random nonce per message.
- Wire: `base64(nonce[12] ‖ ciphertext ‖ tag[16])`, standard base64 with padding = CryptoKit `ChaChaPoly.SealedBox.combined`.
- AAD (ASCII):
  - webhook request: `<webhook_id>:<type>` (e.g. `Xy…:update_location`)
  - webhook response: `<webhook_id>:<type>:response`
  - push: `push:<device_id>`

### Test vectors

From `mobile/tests.rs::published_test_vectors` (hex unless noted):

- hub private `11` × 32 → `hub_pub` `7b4e909bbe7ffe44c465a220037d608ee35897d31ef972f07f74892cb0f73f13` (base64url `e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM`)
- phone private `22` × 32 → `phone_pub` `0faa684ed28867b97f4a6a2dee5df8ce974e76b7018e3f22a1c4cf2678570f20`
- shared `9e004098efc091d4ec2663b4e9f5cfd4d7064571690b4bea97ab146ab9f35056`
- `phone_to_hub` `f8075789f622f2351d177fbba02b2a0b977ece6e8590a4a0a759e81cb17e7fc5`
- `hub_to_phone` `5e60b062a80386b3d53f65b57893aca9db74caed2e38960424e07f1946e23a16`
- `push` `8c59504ef54a4a899cdcea916c452b81786daedbb7af83c61e84976e32f9cb3f`
- seal with `phone_to_hub`, nonce `33` × 12, AAD `WEBHOOKID:get_zones`, plaintext `{"counter":1,"ts":1765000000,"payload":{}}` → `MzMzMzMzMzMzMzMzCaBPb852sUMJ4dKvzyMKlofUtfkldBadtO+eMVqs9ZT1ssFlFZS3Ljw0uOsSt6neoS/SDEsU6sMXZQ==`

## Webhook

`POST /api/mobile/webhook/<webhook_id>`; no bearer (the 32-byte random id + the key are the credentials). Body ≤ 64 KiB (413); the id and rate limits are checked before the body is read.

- Envelope: `{"type":"update_location","encrypted":true,"data":"<base64 sealed>"}`. Plain bodies are always refused (`encryption_required`).
- Plaintext: `{"counter": <u64>, "ts": <Unix seconds>, "payload": {…}}`
  - `counter`: strictly increasing per phone (persist it; start at 1). Equal / lower → 409 `replay`.
  - `ts`: within ±300 s of the hub clock → else 400 `stale`.
- Success: 200 `{"type":…, "encrypted":true, "data":"<sealed with hub_to_phone, AAD …:response>"}`; decrypted body per type below.
- Errors (plain JSON `{error, message}`):

| HTTP | `error` | when |
|---|---|---|
| 400 | `invalid` | not JSON, missing fields, bad payload values |
| 400 | `encryption_required` | `encrypted` not true |
| 400 | `decryption_failed` | wrong key / AAD (type) / corrupted |
| 400 | `stale` | `ts` outside ±300 s |
| 400 | `unknown_type` | unsupported `type` |
| 400 | `unknown_action` | `notification_action` for an action this phone was not offered (or already answered) |
| 403 | `local_only` | home-only account, request came through the relay / Cloudflare |
| 404 | `not_found` | unknown or revoked webhook, or the phone token is gone (stop; re-pair) |
| 409 | `replay` | counter not above the last one |
| 429 | `rate_limited` | > 120 calls/min per phone; unknown ids: 30/min per IP |

### `update_location`

```json
{"lat":52.3702,"lon":4.8952,"accuracy_m":12,"altitude":3.2,"speed":0,"course":-1,"vertical_accuracy":4,
 "battery":81,"source":"gps","ts":"2026-12-13T10:15:02Z","zone_event":{"zone_id":"home","event":"enter"}}
```

- Required: `lat`, `lon`, `accuracy_m`, `ts` (RFC 3339 or Unix seconds; the fix time). `source`: `gps` | `significant_change` | `region` | `visit`. `zone_event` optional (`zone_id` from `get_zones`).
- Reply `{"result":"updated","state":"home"}`, or `{"result":"ignored","reason":"out_of_order"|"inaccurate"}`, `{"result":"rejected","reason":"too_old"|"future"}`.
- Rules:
  - fix older than the last applied fix → ignored (`out_of_order`)
  - fix older than 12 h → `too_old`; more than 5 min ahead → `future`
  - `accuracy_m` > threshold (Settings › Phones, default 200 m) and no `zone_event` → `inaccurate`
  - state: `zone_event` enter → that zone (`home` for home); exit → computed without that zone; else the smallest non-passive zone containing the fix (distance − accuracy ≤ radius), or `not_home`
  - on a home Wi-Fi network (see sensors) a `not_home` fix stays `home`
- Tracker attributes (HA-style): `latitude`, `longitude`, `gps_accuracy`, `altitude`, `speed`, `course`, `vertical_accuracy`, `battery_level`, `source_type: gps`, `location_source`, `in_home_wifi`, `last_fix`, `device_id`.
- The person follows (docs/presence.md); zone counters update (zone hits feed `get_zones`).

### `update_sensors`

Any subset; unknown keys → 400:

```json
{"battery_level":81,"battery_state":"charging","wifi_ssid":"HomeNet","next_alarm":"2026-12-14T06:30:00+01:00","activity":"walking","tracking_paused":false}
```

| key | entity | notes |
|---|---|---|
| `battery_level` | `sensor.<slug>_battery_level` | 0–100, `device_class: battery`, `%` |
| `battery_state` | `sensor.<slug>_battery_state` | `charging` \| `full` \| `unplugged` \| `unknown` (enum) |
| `wifi_ssid` | `sensor.<slug>_wifi_ssid` | SSID ≤ 32 bytes or `null` → `not_connected`; BSSID never sent |
| `next_alarm` | `sensor.<slug>_next_alarm` | ISO 8601 or `null`; stored UTC, `device_class: timestamp` |
| `activity` | `sensor.<slug>_activity` | `stationary` \| `walking` \| `running` \| `cycling` \| `automotive` \| `unknown` |
| `tracking_paused` | `binary_sensor.<slug>_tracking_paused` | the user paused location sharing in the app; send `true` and stop sending fixes |

- Home SSID hint: `wifi_ssid` in Settings › Phones › Home Wi-Fi networks → tracker `home` (`in_home_wifi: true`); leaving → back to the zone of the last fix.
- Reply `{"result":"updated","sensors":[…]}`.

### `get_zones`

Payload `{}`. Reply:

```json
{"zones":[{"id":"home","name":"Home","lat":52.37,"lon":4.89,"radius":100,"priority":1},
          {"id":"work","name":"Work","lat":52.0,"lon":4.0,"radius":200,"priority":2}],"total":7}
```

- Non-passive zones; at most 20 (iOS region monitoring limit); order: home, then most entered by this phone, then nearest to its last fix. `priority` 1 = most important. Re-fetch after significant moves / on app launch.

### `hub_info`

Proof that an address is the paired hub; the app asks before it uses the address (see Hub identity).

```json
{"nonce":"q83vEjRWeJCrze8SNFZ4kA"}
```

- `nonce`: 16–128 characters, fresh random per request (app: 128 bits, base64url); else 400 `invalid`.
- Reply `{"nonce":"<same>","remote":false,"registration":{…}}`:
  - `nonce`: echo. Other replies are not tied to their request, so a recorded one would open too; this one is.
  - `remote`: the request reached the hub from away (relay, Cloudflare, public address).
  - `registration`: same record as `GET /api/mobile/registration` (`hub_id`, `settings`, `remote_url`, names; no secrets). Re-read on launch and foreground, so pairing before setting up remote access is fine.
- Hubs without it answer 400 `unknown_type`.

### `register_push` / `update_registration`

Same handler; any of `push_platform`, `push_token` (`null` clears), `app_version`, `os_version`, `model`, `push_e2e`. Reply `{"result":"updated","push":true,"push_e2e":true}`. Send on every token change and app update.

### `notification_action`

```json
{"action":"LOCK","tag":"front_door","data":{"entity_id":"lock.front"},"reply_text":null}
```

Fires event `mobile_notification_action` with `{action, device_id, user_id, tag, data, reply_text?}` (context user = the phone's user). Reply `{"result":"fired"}`.

- Automations triggered by the answer run as the phone's user (#44): each step checked against that user's rights (a member without a lock grant cannot unlock through it; the run stops at that step). Via relay / Cloudflare (step-up on): automations with unlock / disarm / open-entry steps are refused before the first step (the webhook has no step-up) — do it in the app. Reply is still `fired`.

- Only answers: `action` must be a button of a notification pushed to this phone in the last 7 days (newest 20 remembered); one answer per notification (its other buttons expire with it). Else 400 `unknown_action` — members cannot fire arbitrary events (`fire_event` is admin-only).

Automation example (door left open → Lock action → lock):

```yaml
- alias: Front door left open
  triggers: [{trigger: state, entity_id: binary_sensor.front_door, to: "on", for: "00:05:00"}]
  actions:
    - action: notify.mobile_anna_s_iphone
      data:
        title: Front door
        message: The front door has been open for 5 minutes
        data: {tag: front_door, url: "#/entity/lock.front", actions: [{id: LOCK, title: Lock, auth_required: true}]}
- alias: Lock from the phone
  triggers: [{trigger: event, event_type: mobile_notification_action, event_data: {action: LOCK}}]
  actions: [{action: lock.lock, target: {entity_id: lock.front}}]
```

## Hub identity (before the token is used)

`http://alfred.local:8123` or a private IP can be anyone's device on another network. An address gets the bearer token or the web UI (which keeps the token in `localStorage`) only after it proved to be the paired hub.

- Proof: 200 to `hub_info` that opens with the key pinned at pairing and echoes this request's `nonce`. Any other answer = not the hub → next address (`local_url`, then `remote_url`). Redirects are not followed.
- Plain http + `remote: true` + the hub has a `remote_url` → refused: someone is forwarding to the hub's remote address. The app uses `remote_url` itself (also at home, when the phone reaches the hub over a public IPv6 address or a reverse proxy not in `trusted_proxies`).
- `remote_url` changes: only from the sealed `hub_info` reply. A wrong address saved earlier is replaced at the next proof.
- When: launch, foreground, network change, every 2 min of webhook use, after network errors, and right before sign-out (the only REST call the app makes with the token).
- Web UI over http: closed when the app goes to the background or the network changes, opened again (same page) after a new proof. Over https it stays: TLS keeps checking the host.
- Older hub (`unknown_type`): fails closed for the token and the web UI ("Update your hub"); sealed webhook calls (location, sensors, zones) go on. Older app + newer hub: unchanged.
- Phone clock more than 5 min off → `stale` → no proof → hub shown as unreachable.
- Pairing itself has no key or token yet: any address that answers is tried (see Short code › Check code).

Not covered (plain http to the real hub):

- Passive sniffer on the home network: reads the token from the web UI's own requests.
- Active attacker on the same network: can pass the proof on to the real hub and then read or change what follows, or take over the address while the web UI is open (its page reconnects by itself with the token).
- Forwarding from elsewhere to a hub with no `remote_url` that is reachable from the internet anyway (port forwarding).
- Closing these needs TLS with the hub's CA pinned at pairing (docs/https.md has the listener). Until then an https `local_url` avoids them if the iPhone trusts its certificate.

## Push notifications

- `notify.mobile_all` with `data.actions`: admins, automations and scripts only (403 `mobile.notify.actions_admin_only`); a tapped button acts with the rights of whoever taps it.
- Services: `notify.mobile_<slug>` per phone, `notify.mobile_all` (every phone with a push token; reply `{sent, errors}`). Settings › Phones › bell = test push (`POST /api/mobile/devices/<id>/test`).
- Who may call them (#53; gate `mobile::sender_check` in `Principal::check_call` + REST / WS gate):
  - Admins, automations, scripts' steps (run as the hub, also when a member's action triggered them): everything
  - Members: `notify.mobile_<slug>` of their own phones only (else 403 `mobile.notify.not_your_phone`); `notify.mobile_all` without `critical` (every phone)
  - `data.critical: true` from a member: 403 `mobile.notify.critical_admin_only` (body `i18n.message`), nothing sent — put critical alerts in an automation
  - Restricted users / guests: refused (untargeted service)
- Service data: `message` (required), `title`, `data`:
  - `url`: app link `#/…` (deep link); `actions`: ≤ 4 `{id ≤ 64, title, destructive?, auth_required?}`; `sound` (name, default `default`); `critical` (bool); `thread_id`; `tag` (≤ 64 bytes; `apns-collapse-id`, echoed in actions); `image`: hub path `/api/…` only (fetched by the app with its token; external URLs refused); other keys → `alfred.data`.
- APNs request: `POST /3/device/<token>` over HTTP/2; headers `authorization: bearer <JWT>`, `apns-topic: <bundle id>`, `apns-push-type: alert`, `apns-priority: 10`, `apns-collapse-id: <tag>`.
- Provider JWT: ES256 (P-256 `.p8`), header `{"alg":"ES256","kid":"<Key ID>"}`, claims `{"iss":"<Team ID>","iat":<now>}`; cached ≤ 50 min.
- Hosts: `api.push.apple.com` (production: App Store, TestFlight) / `api.sandbox.push.apple.com` (Xcode builds).
- Responses: 200 sent; 410 (Unregistered) or 400 `BadDeviceToken` / `DeviceTokenNotForTopic` → token dropped (`push: false`) until the app sends `register_push`; 429 → error "rate limit"; 403 `*ProviderToken` → JWT cache cleared, error.
- Plain payload (`push_e2e: false`):

```json
{"aps":{"alert":{"title":"Front door","body":"Open for 5 minutes"},"sound":"default","thread-id":"doors","category":"ALFRED_ACTIONS"},
 "alfred":{"url":"#/entity/lock.front","tag":"front_door","actions":[{"id":"LOCK","title":"Lock","auth_required":true}],"data":{}}}
```

- Encrypted payload (default):

```json
{"aps":{"alert":{"title":"Alfred","body":"New notification","title-loc-key":"ALFRED_FALLBACK_TITLE","loc-key":"ALFRED_FALLBACK_BODY"},
        "mutable-content":1,"sound":"default","category":"ALFRED_ACTIONS"},
 "alfred_enc":"<base64(nonce ‖ ct ‖ tag), key push, AAD push:<device_id>>"}
```

  - Plaintext of `alfred_enc`: `{"title":…,"body":…,"data":{url, actions, tag, image, data}}`.
  - Notification Service Extension: decrypt, set `title` / `body`, register category from `data.actions`, attach image; on failure keep the localized fallback (`ALFRED_FALLBACK_*` in the app's `Localizable.strings`).
  - Visible to Apple: fallback text, sound, thread id, category, interruption level, collapse id (= `tag`: keep tags non-descriptive).
- Actions: `category` `ALFRED_ACTIONS` whenever actions exist; the app builds `UNNotificationAction`s from `actions` (`destructive` → `.destructive`, `auth_required` → `.authenticationRequired`) and registers the category before display; tap → `notification_action` webhook.
- Critical: `critical: true` → `aps.interruption-level: critical` + `sound: {critical: 1, name, volume: 1}`; needs Apple's critical-alerts entitlement, otherwise iOS shows a normal notification.
- FCM (Android): `push::PushProvider` trait + `Fcm` stub (returns "not implemented"); Android work: FCM HTTP v1 with a service-account key, same encrypted body in a data message.

## Settings › Phones

- Everyone: own phones (name, model, OS, app version, battery, last seen, push on/off) → rename, test push, remove; own location visibility.
- Admins: the phones of the users they manage (owner: every phone; admins: members and below), add a phone for them, phone settings.
- REST:

| method | path | who | |
|---|---|---|---|
| GET | `/api/mobile/devices` | user | own phones (admins: of the users they manage) |
| PATCH | `/api/mobile/devices/{id}` | owner / admin | `{name?, push_e2e?}` |
| DELETE | `/api/mobile/devices/{id}` | owner / admin | revoke |
| POST | `/api/mobile/devices/{id}/test` | owner / admin | test push |
| GET / PUT | `/api/mobile/settings` | admin | `{home_ssids[], min_accuracy_m 10–5000, location_retention_days 1–3650, apns {key_id, team_id, bundle_id, environment production\|sandbox, key_p8?}, clear_key?}` |
| GET / PUT | `/api/mobile/privacy` | user | `{visibility: everyone\|admins\|only_me}` (own) |

- `.p8` key: write-only (GET shows `key_set`, `configured`); empty `key_p8` keeps the stored key; validated as a P-256 PKCS#8 key on save.
- Revoke: token deleted, push token deleted, webhook dead (404), `notify.mobile_<slug>` removed, tracker `unavailable` without coordinates; the person keeps its other trackers.
- Assistant / MCP: `list_phones` (read; same rule as the list; no tokens, keys, webhook ids or push tokens).
- `data.image`: a plain hub path under `/api/` (no `..`, `\`, encoded dots / slashes, spaces or control characters) — the app fetches it with its token.

## Location privacy

- Per user: who sees the coordinates of their person, that person's trackers and their phone trackers — `everyone` (default) | `admins` | `only_me`. The owner always sees their own.
- Others still see the state (`home`, `not_home`, zone name); stripped: `latitude`, `longitude`, `gps_accuracy`, `altitude`, `speed`, `course`, `vertical_accuracy`, `gps`.
- Applied on: REST `/api/states`, `/api/states/{id}`, `/api/history`; WebSocket `get_states`, `get_state`, `subscribe_entities`, `subscribe_events` (`state_changed`); map (uses the WebSocket); assistant / MCP `get_state`; user-rendered templates (`/api/template`, WS `render_template`, assistant `render_template` — admins included); diagnostics bundles (no coordinates for these entities at all). Automations run as the hub and still see coordinates.
- Limit: an admin can still write an automation that copies coordinates elsewhere; `admins` / `only_me` hide them from everyday views, not from an admin set on finding them.
- Replay counter is saved lazily (flash wear): after a power cut, messages from the last seconds before it could be replayed within the ±300 s window by someone who captured them (they also need to break TLS).
- Viewing a person / tracker at all still needs the usual permission (members: listed or granted, docs/users.md).
- Retention: every 6 h, phone tracker history older than `location_retention_days` (default 30) is deleted; the linked persons' older history points lose their coordinates (home / away kept). The recorder's global `keep_days` still applies.

## iOS app notes

- Location: "Always" permission; significant-change service (~500 m, wakes the app), region monitoring for `get_zones` (≤ 20, priority order; `zone_event` + `source: region`), visits (`source: visit`); standard updates only while foreground. Send fixes as they come (the hub drops stale / out-of-order ones). Queue offline, send oldest first with increasing `counter`.
- Pause tracking is phone-side: stop sending fixes and report `tracking_paused: true`.
- Prefer `remote_url` when `local_url` is unreachable or is not the hub; the webhook is safe over either (TLS may end at Cloudflare), the token is not (see Hub identity).
- Background budget: one webhook call per event; batch sensors into one `update_sensors`.
- Keep the phone private key in the Keychain (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`) so background launches can encrypt.
- Re-pair on 404 from the webhook or 401 from the API.
- Reference app: `apps/ios` (README there). Implementation notes:
  - Crypto vectors above pass in CryptoKit (`AlfredTests/CryptoVectorTests.swift`): first cross-implementation check, Rust ↔ CryptoKit agree.
  - Counter: persist before sending; the hub advances its counter for any message that decrypts (also when the payload is then refused as `invalid`), so never reuse one. Reset to 1 only for a new registration.
  - Envelope `ts` may be fractional; the app sends whole seconds.
  - Registration reply `hub_pub` must equal the QR's `hub_pub` (the app aborts otherwise).
  - Web UI in the app: the UI keeps its bearer token in `localStorage["alfred.token"]`; the phone token works there (same rights as the user). `POST /api/auth/logout` with the phone token revokes the phone (token + webhook) — the app intercepts the UI's sign-out.
  - Sign out from the phone: `DELETE /api/mobile/devices/<own device_id>` with the phone token (200; afterwards 401 / webhook 404).
  - `CLMonitor`: name alphanumeric, one instance per name; initial "outside" states are not sent as `exit`.
  - Free Apple ID builds: `push_platform: "none"`, never `register_push`; push code behind the `ALFRED_PUSH` flag.
- Notification Service Extension (paid account, sketch): shared Keychain group for the credentials; on `mutable-content` decrypt `alfred_enc` with `push` key + AAD `push:<device_id>`; set title / body; register `ALFRED_ACTIONS` from `data.actions`; download `data.image` from the hub with the phone token; on any failure keep the fallback text.

## Android notes (later)

- Same QR, registration, crypto (X25519 via Tink / BouncyCastle or `java.security` XDH on API 33+; HKDF-SHA256; ChaCha20-Poly1305 `nonce ‖ ct ‖ tag`).
- Location: fused provider + geofences (100 limit; use the same priority list), `ACCESS_BACKGROUND_LOCATION`.
- Push: FCM data messages carrying `alfred_enc`; hub implementation pending (`push::Fcm`).
