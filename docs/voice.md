# Voice

Local voice control: speech-to-text (STT), text-to-speech (TTS), and wake word. Everything runs as [Wyoming](https://github.com/rhasspy/wyoming) services, the same protocol HA Assist uses. The hub only orchestrates the pipeline. It runs no ML itself, so it still fits on a Pi 2.

- Code:
  - `crates/alfred/src/voice/`:
    - `wyoming.rs`: client
    - `stt.rs` / `tts.rs`: provider traits, TTS cache
    - `pipeline.rs`: the run itself
    - `ws.rs`: `assist_pipeline/*` WebSocket commands
    - `grammar.rs`: closed-vocabulary sentences
    - `recommend.rs`: wizard rules
    - `bench.rs` / `cli.rs`: benchmark
  - `integrations/wyoming.rs`: the integration
  - `integrations/esphome/voice.rs`: satellites
- UI:
  - Settings → **Voice**: wizard, pipelines, test, bench, grammar
  - Assistant page: mic button
- Two speech options. Both are first-class; pick one per hardware, or run both:

| Preset | STT | Conversation | Hub load | Understands |
|---|---|---|---|---|
| **A. local** | `wyoming-vosk`, restricted to generated sentences | offline intents (no LLM) | ~90 MB RSS for vosk, about 20 ms per command | only commands about your entities |
| **B. remote** | `wyoming-faster-whisper` on another machine | Assistant (LLM if configured, otherwise intents) | none | anything |
| **C. both** | vosk first, whisper fallback | Assistant | vosk | commands fast, everything else through whisper |

## Quick start (wizard)

1. Start the services you want (sections below).
2. Integrations → **Wyoming** → Set up:
   - host + port; setup calls `describe` and creates `stt.*`, `tts.*` and `wake_word.*` entities
   - or click the service under "Discovered" (mDNS `_wyoming._tcp`)
   - `closed_vocabulary` is auto-on when the program name contains "vosk"
3. Settings → Voice → **Set up voice**:
   - shows hardware (arch, CPU, cores, RAM from `/proc`, sysctl on macOS), the configured services, and the discovered ones
   - recommends a preset (`GET /api/voice/recommendation`):
     - armv6/armv7, or < 2 GB RAM → **A**; **C** if whisper is already reachable
     - x86_64, or aarch64 with ≥ 4 GB → **B**
     - any remote STT configured or discovered → **B** (or **C** on low-power hardware)
   - creates the pipeline and makes it preferred (`POST /api/voice/setup {preset}`), then runs a TTS test and a 5-clip bench
4. Assistant page → mic button. Speak, and the reply is spoken back.

## A. Local closed vocabulary on the hub

`wyoming-vosk` in sentence-restricted mode, next to the hub on the same Pi.

- The hub writes `<config dir>/voice/sentences/en.yaml` (override with `[voice] sentences_dir`):
  - built from entity names, aliases, areas and the offline intent patterns (on/off, brightness %, temperature, covers, locks, scenes, "which lights are on", temperature/state queries)
  - written in JSON syntax, which is valid YAML, so names like "on" or "off" are not coerced
  - names with digits are skipped; hidden and disabled entities are left out
- Regenerated with a 10 s debounce on entity add, remove, rename or alias change, plus a 10 min sweep. Written atomically and only when it changed. vosk reloads the file on mtime change, so no restart is needed.
- A recognised sentence maps straight to an intent (the `intents` agent). No LLM, no network.
- Install on a Pi 2 (Raspberry Pi OS armhf, Python 3.11):
  ```sh
  sudo apt install python3-venv python3-dev
  python3 -m venv ~/wyoming-vosk && . ~/wyoming-vosk/bin/activate
  pip install -U pip wheel        # piwheels serves armv7 wheels for vosk/rapidfuzz
  # wyoming-vosk is not on PyPI: install from git, with the "limited" extra
  pip install "wyoming-vosk[limited] @ git+https://github.com/rhasspy/wyoming-vosk"
  # if pip can't find the pinned vosk wheel:
  #   pip install --no-deps "wyoming-vosk @ git+…" && pip install vosk wyoming hassil rapidfuzz unicode-rbnf pyphonetics pyyaml
  mkdir -p ~/vosk-data && cd ~/vosk-data
  wget https://alphacephei.com/vosk/models/vosk-model-small-en-us-0.15.zip && unzip vosk-model-small-en-us-0.15.zip
  ```
  - Run it as the same user as Alfred, or make the sentences dir readable:
  ```sh
  ~/wyoming-vosk/bin/python -m wyoming_vosk \
    --uri tcp://127.0.0.1:10400 \
    --data-dir ~/vosk-data --database-dir ~/vosk-db \
    --sentences-dir /var/lib/alfred/voice/sentences \
    --language en --preload-language en \
    --limit-sentences --correct-sentences --allow-unknown
  ```
  - `--allow-unknown` is **required**. Without it, vosk forces every utterance onto the closest sentence ("tell me a joke" → "turn on lights"). With it, out-of-grammar speech gives an empty transcript: preset A answers "no text recognized", and preset C falls back to whisper.
  - systemd: `Restart=always`, `After=network.target`, and the command above as `ExecStart`.
- Then add Integrations → Wyoming → `127.0.0.1:10400`.

## B. Another machine: whisper + piper

Docker on a desktop or server on the LAN (x86_64 or aarch64):

```yaml
# compose.yaml
services:
  whisper:
    image: rhasspy/wyoming-whisper
    command: --model small-int8 --language en   # tiny-int8 on weak CPUs
    ports: ["10300:10300"]
    volumes: ["./whisper:/data"]
    restart: unless-stopped
  piper:
    image: rhasspy/wyoming-piper
    command: --voice en_US-lessac-medium
    ports: ["10200:10200"]
    volumes: ["./piper:/data"]
    restart: unless-stopped
  openwakeword:          # optional: always-listening satellites / browser wake word
    image: rhasspy/wyoming-openwakeword
    command: --preload-model ok_nabu
    ports: ["10400:10400"]
    restart: unless-stopped
```

- Without Docker: `pip install wyoming-faster-whisper wyoming-piper`, then `python -m wyoming_faster_whisper --uri tcp://0.0.0.0:10300 --model tiny-int8 --language en --data-dir ./data`, and the same pattern for piper.
- Add each one in Integrations → Wyoming (host:port), or click it under Discovered if it announces `_wyoming._tcp`.
- Piper on the Pi itself works for TTS (slow but usable). Whisper on a Pi 2 does not.

## C. Both

- Run A on the hub and B elsewhere. The wizard creates `stt_engines: ["stt.vosk", "stt.faster_whisper"]`.
- Fallback chain: the next provider runs when the previous one gives an empty transcript or `confidence < stt_min_confidence` (0 = off). The audio is buffered once and replayed to the next provider.
- Commands go through vosk (~20 ms). Free speech goes on to whisper.

## Pipelines

- Fields:
  - `language`
  - `stt_engines` (ordered; empty = auto, closed-vocabulary first)
  - `stt_min_confidence`
  - `conversation_engine`: `assistant` (LLM with offline fallback) or `intents` (offline only)
  - `tts_engine`, `tts_voice`, `tts_speaker`
  - `wake_word_engine`, `wake_word_id`
- Storage: `voice/pipelines/*` plus the preferred id. With none saved, an implicit `default` pipeline uses whatever providers exist.
- Stages: `wake_word → stt → intent → tts`. A run can start and end at any stage.
- VAD:
  - Uses the STT service's own `voice-started`/`voice-stopped` when it sends them.
  - Otherwise uses the hub's energy VAD: adaptive noise floor, end after 0.8 s of silence, 15 s max speech (30 s push-to-talk cap).
- Events: HA `assist_pipeline` names. `run-start`, `wake_word-start/end`, `stt-start`, `stt-vad-start/end`, `stt-end`, `intent-start/end`, `tts-start/end`, `error`, `run-end`.
- Error codes: `stt-no-text-recognized`, `stt-provider-missing`, `tts-not-supported`, `wake-word-timeout`, `timeout` and others.

### WebSocket (HA-compatible)

- `assist_pipeline/pipeline/list`, `assist_pipeline/pipeline/get`
- `assist_pipeline/run {start_stage, end_stage, pipeline?, conversation_id?, input: {text? | sample_rate}}`:
  - result first, then `{"type":"event","event":{type,data,timestamp}}`
  - audio: binary frames `[stt_binary_handler_id][s16le mono PCM]`; a 1-byte frame (handler id only) ends the audio
- Limits per connection:
  - 2 concurrent runs
  - 64 KiB per frame
  - audio budget of 3 × 60 s per run (3 × 300 s with a wake word stage); a frame over budget ends the stream
  - run timeout = budget seconds + 60
- REST:

| Endpoint | Auth | |
|---|---|---|
| `GET /api/voice/providers` | user | stt/tts/wake providers |
| `GET/POST /api/voice/pipelines`, `PUT/DELETE …/{id}`, `POST …/{id}/preferred` | read: user; write: admin | |
| `POST /api/voice/run` | user | text run (`{text, pipeline?, tts?}`) |
| `POST /api/voice/tts` | user | `{text, engine?, voice?}` → proxy URL |
| `GET /api/voice/recommendation`, `POST /api/voice/setup` | admin | wizard |
| `POST /api/voice/bench`, `POST /api/voice/corpus` | admin | benchmark |
| `GET /api/voice/grammar`, `POST …/regenerate` | admin | sentence file status / preview |
| `GET /api/tts_proxy/<token>.wav` | none (token) | supports Range |

## Browser mic

- AudioWorklet (inline Blob URL) → 16 kHz s16le → binary WS frames. TTS plays in an `<audio>` element.
- **Needs a secure context.** `getUserMedia` only works over HTTPS or on `http://localhost`. Plain `http://192.168.x.x:8123` gets no mic; the button explains why.
  - Use the hub's built-in HTTPS: `https://alfred.local:8443` after trusting its local CA once per device (docs/https.md), the remote relay URL, or `localhost` (SSH tunnel: `ssh -L 8123:localhost:8123 pi`).
- Only push-to-talk. Wake word in the browser is not wired up.

## TTS

- `tts.speak`:
  - `entity_id: tts.piper`
  - `media_player_entity_id`
  - `message`
  - optional `language`, `cache`, `options: {voice, speaker}`
- Calls `media_player.play_media` with an absolute URL (`announce: true`). Returns `{url, media_id}`.
- Cache: `<config dir>/tts_cache/*.wav`, keyed by sha256(engine, voice, text). LRU by mtime, capped at `[voice] tts_cache_mb` (default 50).
- URLs: `/api/tts_proxy/<32-hex random>.wav`:
  - unguessable 128-bit token
  - expires after `[voice] tts_url_ttl_secs` (900)
  - at most 2000 live tokens
  - no auth header needed, because media players can't send one
- Base URL players fetch from: `[voice] internal_url` (e.g. `http://192.168.1.10:8123`), otherwise this host's LAN IP plus the http port.
  - Set `internal_url` if the hub binds to loopback only, sits behind a proxy, or has several NICs.
- Text cap: 2000 characters. Synthesized audio cap: 32 MB.

```toml
# alfred.toml
[voice]
internal_url = "http://192.168.1.10:8123"
tts_cache_mb = 50
tts_url_ttl_secs = 900
# sentences_dir = "/var/lib/alfred/voice/sentences"
```

## ESPHome voice satellites

- Devices with `voice_assistant:` (Voice PE, ATOM Echo, ESP32-S3 boxes) that advertise **API audio** (feature flag 4, current ESPHome). UDP audio (legacy, port-based) is **not** supported.
- On connect, Alfred subscribes with the API_AUDIO flag and creates `assist_satellite.<device>_assist_satellite` (`idle` / `listening` / `processing` / `responding`).
- Wake word: on-device (microWakeWord). The device sends `VoiceAssistantRequest`, then audio over the API connection, and Alfred runs the preferred pipeline. TTS goes back over the API (`VoiceAssistantAudio`, paced), or as a URL when the device lacks the speaker flag.
- `assist_satellite.announce {entity_id, message | media_id}`: plays on the satellite.
- Satellites run as a **restricted** caller scoped to their own area (the area of the `assist_satellite` entity, else of its device): they control only that room, never sensitive or admin-only services. A satellite without an area controls nothing; put it in a room: Settings › Voice › Voice satellites lists every satellite with its room picker (sets the entity's area) and flags the ones without a room.
- Minimal YAML:
  ```yaml
  api:
    encryption: { key: !secret api_key }
  microphone: …      # board-specific
  speaker: …
  micro_wake_word:
    models: [okay_nabu]
    on_wake_word_detected: [voice_assistant.start]
  voice_assistant:
    microphone: …
    speaker: …
    use_wake_word: false
  ```

## Benchmark

```sh
export ALFRED_URL=http://pi:8123 ALFRED_TOKEN=…        # admin token
alfred voice corpus --out ./corpus --count 30           # Piper speaks phrases built from your entities → .wav + .txt
alfred voice bench --pipeline <id> --corpus ./corpus --service-pid stt.vosk=$(pgrep -f wyoming_vosk)
alfred voice bench --pipeline <id> --generate 20        # no corpus: synthesize on the fly
```

- Per provider:
  - latency p50/p95 (send audio → transcript)
  - WER against `.txt`
  - intent match (over clips whose label is a command)
  - **false commands**: non-command clips heard as a command
  - no-match rate
  - hub CPU (getrusage)
  - service CPU (`/proc/<pid>/stat`, or `ps` on macOS, only for the PIDs given)
- Chain row: what the configured fallback chain would have produced.
- Same corpus on two hubs gives a fair comparison. The numbers describe the machine running the hub.
- UI: Settings → Voice → Bench (generated clips or uploaded WAVs).

### Reference numbers (Mac, **not** a Pi)

Hub on Apple M4 Pro (aarch64, 14 cores). Docker whisper `tiny-int8` and piper `en_US-lessac-medium`; wyoming-vosk 1.x with `vosk-model-small-en-us-0.15`. 33 clips: 28 generated commands + 5 free-speech phrases.

| Engine | p50 | p95 | WER | Intent | False cmd | No-match | Svc CPU (33 clips) |
|---|---|---|---|---|---|---|---|
| stt.vosk (closed) | 18 ms | 22 ms | 14.5 % | 96.6 % | 25 % (1/4) | 12.1 % | 580 ms |
| stt.faster_whisper | 403 ms | 453 ms | 3.6 % | 96.6 % | 0 % | 0 % | n/a (Docker) |
| chain vosk → whisper | 18 ms | 469 ms | 3.9 % | 100 % | | | |

- vosk WER only looks high because of the free-speech clips (empty by design). On commands it scored 0 %.
- Expect a Pi 2 to be roughly 10–20× slower per clip. Measure there with the same corpus.

## Security

- The audio WS uses the same token auth as every WS. Size, time and concurrency caps are listed above.
- Voice commands use the caller's AI permissions. Same gates as text:
  - `allow_control`, `read_only`
  - sensitive services (locks, alarms …) refused for non-admins
  - with `ai_sensitive_action` on, refused unless `allow_sensitive`
  - verified: "unlock the front door" by voice → refused, lock stays locked
- Offline intents run inside the same gate (`intents::GATE`) when started by voice, and act as the speaker (`intents::ACTOR`, #44): scripts / scenes they start check every step against the speaker's (or satellite's) rights.
- No confirmation prompt by voice: without `allow_sensitive`, sensitive actions and scripts with sensitive steps are refused up front with "do that in the app" (`voice.sensitive_use_app`, translated in the app; `intent-end` carries `i18n`).
- TTS proxy tokens are random, expire, and are capped in number. Cache files are named by hash and never listed.
- No ML runs in the hub. All Wyoming connections have connect/read timeouts and frame caps (64 KiB header line, 1 MiB data, 4 MiB payload).

## Limits / not yet

- Grammar is English only (`LANGUAGES = ["en"]`). Other languages need sentence templates.
- No UDP satellite audio. No Wyoming satellites (`wyoming-satellite`) yet. No browser wake word.
- Service CPU in bench needs a local PID (not available for Docker on macOS).
- Free-text offline intents typed in the Assistant are not wrapped in the voice gate; they keep the existing text-path checks.
