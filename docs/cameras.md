# Cameras: `camera` domain, generic / MJPEG / go2rtc / ONVIF / Frigate

Hub never decodes or transcodes video (Pi 2): stills + MJPEG proxied byte-for-byte, live video via external go2rtc (WebRTC / MSE).

## Code

- `crates/alfred/src/integrations/camera/`: domain core
  - `mod.rs`: `CameraSource` trait, `Camera` (entity owner), snapshot cache (single flight, framerate limit), MJPEG chain, services, media path allowlist
  - `http.rs`: basic / digest client, verify_ssl, `redact_url`, URL-free reqwest errors
  - `digest.rs` (RFC 2617/7616), `mjpeg.rs` (boundary parser, part writer), `sign.rs` (`authSig` HMAC)
- `integrations/generic_camera.rs`, `integrations/mjpeg_camera.rs`
- `integrations/go2rtc/`: go2rtc API client + import of go2rtc's own streams as cameras
- `integrations/onvif/`: SOAP (WS-UsernameToken + HTTP digest, clock offset), profiles, PTZ, PullPoint events, WS-Discovery
- `integrations/frigate/`: HTTP API (`api.rs`), parsing (`parse.rs`), MQTT entities + events (`mod.rs`)
- `crates/alfred/src/api/camera.rs`: HTTP endpoints
- UI: `ui/src/widgets/camera/` (player, snapshot tile, live-view sheet with PTZ), `ui/src/api/camera.ts`, mock `ui/mock/cameras.mjs`

## Entity

- States: `idle` | `streaming` (live viewer connected) | `recording` | `off` | `unavailable`
- Attributes:
  - `access_token`: rotates every 5 min, previous stays valid
  - `entity_picture`: `/api/camera_proxy/<id>?token=<access_token>`
  - `supported_features` (1 on/off, 2 stream), `frontend_stream_type`, `stream_types` (`web_rtc` / `mse` / `mjpeg`), `frame_interval`, `motion_detection`, `brand`, `model_name`
  - ONVIF: `ptz`, `ptz_presets`; Frigate: `frigate_camera`, `frigate_live_stream`; go2rtc: `go2rtc_stream`
- Services: `camera.turn_on|turn_off|enable_motion_detection|disable_motion_detection`
  - `camera.snapshot {filename}`: only under `<config>/media`; `..`, absolute paths outside it, symlinks rejected
  - `camera.record {filename, duration≤600}`: go2rtc `stream.mp4?duration=`, written in background
  - `camera.play_stream {media_player, format: hls|mp4}`: go2rtc URL (`public_url` option) → `media_player.play_media`

## Image / stream paths

- Snapshot: source still → else go2rtc `frame.jpeg`
- MJPEG (`camera_proxy_stream`):
  1. native MJPEG pass-through (mjpeg integration)
  2. go2rtc `stream.mjpeg` (only works for MJPEG / ffmpeg-transcoded go2rtc sources; first chunk awaited 5 s)
  3. snapshots re-framed at `frame_interval` (`?fps=` can only slow it down)
- Live (WebRTC / MSE): `/api/webrtc/<id>` WebSocket ↔ go2rtc `/api/ws?src=`, relayed unchanged
  - source: Frigate restream / go2rtc stream, else `stream_source` registered in go2rtc as `alfred_<object_id>`
  - no go2rtc integration → no live view, UI falls back to MJPEG / snapshots
- UI player order: WebRTC → MSE → MJPEG → snapshot polling

## HTTP API

| Method | Path | Auth | Result |
|---|---|---|---|
| GET | `/api/camera_proxy/{entity_id}` | Bearer, `?token=`, `?authSig=` | still image (type forced to `image/*`) |
| GET | `/api/camera_proxy_stream/{entity_id}?fps=` | same | `multipart/x-mixed-replace; boundary=frame` |
| GET (WS) | `/api/webrtc/{entity_id}` | `?authSig=` (or token / Bearer) | go2rtc WS protocol (`webrtc/offer`, `mse`, …) |
| POST | `/api/camera/sign_path` | Bearer | `{path, expires?}` → `{path: "…?authSig=…"}`; prefixes `/api/camera_proxy/`, `/api/camera_proxy_stream/`, `/api/webrtc/`, `/api/frigate/events/`; ttl default 30 s, max 3600 s |
| GET | `/api/frigate/events/{id}/{thumbnail.jpg\|snapshot.jpg\|clip.mp4}` | Bearer, `?authSig=` | proxied Frigate media |

- `authSig`: HMAC(path, user id, expiry), per-process key → dies on restart, user deletion, other path
- Auth checked before the 404: entity ids can't be probed anonymously
- Responses: `Cache-Control: no-store`, `nosniff`; gzip off for `multipart/*` and `video/*`
- No token ever in a URL except the rotating per-camera `access_token` and `authSig`

## Assistant services (no UI)

- `onvif.scan`: WS-Discovery probe (~3 s) + passive Hellos → `{devices: [{endpoint, name, hardware, host, port, xaddrs, scopes}]}`; registered at startup (no entry needed). Same data backs the generic "Scan network" add flow (`POST /api/integrations/onvif/scan`).
- `frigate.get_events {camera?, label?, limit≤100}`: `camera` = Frigate name or camera entity id → `{events: [FrigateEvent]}` (id, camera, label, sub_label, score, top_score, start/end, zones, has_snapshot/clip, media paths, entity_id)
- `onvif.ptz {entity_id, pan, tilt, zoom, distance, speed, continuous_duration, preset, move_mode}`: HA fields; ContinuousMove velocity = `distance`, or `speed` when only `speed` is sent (hold-to-move UI)

## Integrations

- `generic`: `still_image_url`, `stream_source` (RTSP/HTTP, handed to go2rtc; credentials injected only there), basic/digest, verify_ssl, framerate, content_type. Device `generic_<entry_id>`.
- `mjpeg`: `mjpeg_url`, optional `still_image_url` (else first frame cut from the stream). Device `mjpeg_<entry_id>`.
- `go2rtc` (single instance): `url`, credentials, `import_streams`, `public_url`, framerate; imports go2rtc's own streams (not `alfred_*`) as cameras.
- `onvif`: host, port, credentials, profile / `all_profiles`; device info from the camera; motion / tamper / occupancy binary_sensors from PullPoint.
- `frigate`: `url` (port 5000 or basic-auth proxy recommended), credentials (0.14+ JWT login for HTTP), verify_ssl, `topic_prefix`, `go2rtc_url`, `rtsp_url`, `snapshot_height`, framerate
  - Needs the `mqtt` integration connected to Frigate's broker
  - Per camera: camera entity, motion binary_sensor, occupancy binary_sensor + count sensor per tracked label (and `all`), switches detect / recordings / snapshots / motion
  - `<prefix>/events` → hub event `frigate_event` `{type: new|update|end, …event, entity_id}`
  - Live view on port 8971 with auth: not supported (WS proxy sends basic auth only) → use 5000 or `go2rtc_url`

## Limits / not done

- No hub-side transcoding, HLS or recording storage (go2rtc / Frigate do it)
- Frigate clip proxy has no Range support (Safari may refuse seeking)
- No via-device link Frigate server ↔ cameras (registry has no `via_device`)
- HomeKit cameras: not exposed
