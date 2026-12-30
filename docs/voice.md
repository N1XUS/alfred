# Voice

Talk to your home. Two ways, usable together:

| | Voice commands on the hub | Full speech recognition on another computer |
|---|---|---|
| Set up | one button | speech services you run yourself |
| Understands | commands and questions about your devices and rooms | anything |
| Languages | Ukrainian, English | what the service supports |
| Internet | only for the download | none |

## Turn on voice commands

1. Settings → **Voice** → pick the language you speak → **Turn on voice commands**.
2. Wait for the download (Ukrainian about 80 MB, English about 45 MB).
3. **Speak a command**, or use the mic button on the Assistant page.

- Microphone in the browser needs a secure address: the card links to Settings → System → Secure access (docs/https.md).
- Nothing you say leaves the hub. The hub contacts `github.com` (engine) and `alphacephei.com` (language model) for the download only.
- Names the engine cannot hear are listed on the card: add a second name made of everyday words; rooms are renamed on their own page.
- No spoken answer without a text-to-speech service: the answer is shown as text.
- **Turn off** keeps the files; **Turn off and delete files** frees the storage. Changing the language downloads the other model, then deletes the old one.
- Backups keep the choice, not the files: after a restore the card and Repairs offer the download again.
- Admins only; on / off / language changes are in the audit log.

| Needs | Ukrainian | English |
|---|---|---|
| Storage after unpacking | ~141 MB | ~78 MB |
| Memory while on (checked before the start) | 260 MB free | 180 MB free |

## How it works

- Code:
  - `crates/alfred/src/voice/`:
    - `engine/`: voice commands on the hub: `manifest.rs` (files, sizes, SHA-256), `install.rs` (download, unpack), `helper.rs` (helper process, transcripts), `mod.rs` (on / off, supervision)
    - `spoken.rs`: sentences for the engine, from device names and the intent templates
    - `pipeline.rs`: the run itself; `ws.rs`: `assist_pipeline/*` WebSocket commands
    - `stt.rs` / `tts.rs`: provider traits, TTS cache; `wyoming.rs`: client for external services
    - `grammar.rs`: sentence file for an external `wyoming-vosk`
    - `recommend.rs`: setup on another computer; `bench.rs` / `cli.rs`: benchmark
  - `crates/alfred/src/intents/`: language tables (`en.rs`, `uk.rs`): patterns, templates, replies
  - `crates/alfred-voice`: the helper program
  - `integrations/wyoming.rs`, `integrations/esphome/voice.rs` (satellites)
- Engine: [Vosk](https://alphacephei.com/vosk/) 0.3.45 with a small model. Files are pinned by size and SHA-256 in `manifest.rs`; a file that differs is never unpacked.
- Helper: the hub is a static musl binary and cannot load `libvosk.so` (glibc), so a small program does:
  - embedded in the hub, written to `<config dir>/voice/engine/`, talks over stdin / stdout, opens no port, gets an empty environment
  - killed first when memory runs out (`oom_score_adj` 900); restarted with growing pauses; after repeated crashes it stays off and Repairs says so
  - stays loaded while voice commands are on
- What counts as a command:
  - only complete sentences from `spoken.rs`, with enough certainty for every word; everything else is an empty transcript, so the next recogniser in the chain gets its turn
  - extra everyday words ("decoys") are in the grammar so that other speech is not pressed into a command
  - words the model lacks are left out of the grammar. The Ukrainian model has no "ввімкни", "включи", "зачини": spoken forms it does know ("увімкни", "включить", "закрий") are used; typed text accepts all of them
- The published Ukrainian model numbers `graph/words.txt` differently from its graph, which turns a grammar into other words; `install.rs` (`align_vocabulary`) renumbers it after unpacking.
- Registers as `stt.alfred_voice` and the pipeline `builtin`, made preferred; turning it off puts the previous preferred pipeline back.
- Licences: the Ukrainian archive carries an Apache 2.0 `COPYING` file; the English archive names no licence.

### Building it in

- `scripts/build-voice-helper.sh [armv7|aarch64|x86_64]` before the hub; `build-pi.sh`, `release.sh`, CI and the Dockerfile do it. Needs the `*-linux-gnu*` Rust target of the architecture.
- A hub built without the helper works as before; the card says "not available on this device".
- Docker image: Debian instead of Alpine, because Vosk needs glibc.

### Measured (Mac, **not** a Pi)

Real engine and models in a Linux aarch64 container on an Apple-silicon Mac, synthetic voices, a C stand-in for the helper with the same protocol:

| | Ukrainian | English |
|---|---|---|
| Model load (warm cache) | 0.22–0.25 s | 0.18–0.20 s |
| Helper memory (RSS) | 205–208 MB | 129–137 MB |
| Recognition per phrase (1–3 s of speech) | 20–55 ms | 15–35 ms |

- 42 recorded phrases (25 uk, 17 en): all commands right, all other speech rejected. Clean synthetic speech: expect less from a real room.
- Repeat with `cargo test -p alfred real_engine -- --ignored` (variables: `voice/engine/tests.rs`).
- Not measured yet: Raspberry Pi 2.

## Full speech recognition on another computer

Runs as [Wyoming](https://github.com/rhasspy/wyoming) services, the protocol HA Assist uses. Settings → Voice → **Advanced**:

1. Start the services (next section).
2. Found services are listed there (mDNS `_wyoming._tcp`): **Add**. Otherwise Integrations → **Wyoming** → host + port.
3. **Use this setup**: creates the pipeline, makes it preferred, runs a spoken test and a short benchmark.

- `POST /api/voice/setup {preset}`: `remote` (the other computer only) or `both` (commands on the hub, everything else there). `GET /api/voice/recommendation` suggests one from the hardware.
- "both" uses voice commands on the hub (or an external closed-vocabulary service) first.

### An external `wyoming-vosk`

Existing setups keep working:

- The hub writes `<config dir>/voice/sentences/en.yaml` (override with `[voice] sentences_dir`): English sentences from names, aliases, areas and the intent templates; rewritten 10 s after a rename, and every 10 min when something changed.
- Run the service with `--sentences-dir`, `--limit-sentences`, `--correct-sentences` and `--allow-unknown`. The last one is **required**: without it every utterance becomes the closest sentence.

### Whisper + Piper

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

### Both

- `stt_engines: ["stt.alfred_voice", "stt.faster_whisper"]`.
- Fallback chain: the next provider runs when the previous one gives an empty transcript or `confidence < stt_min_confidence` (0 = off). The audio is buffered once and replayed to the next provider.
- Commands are recognised on the hub. Free speech goes on to whisper.

## ElevenLabs (cloud)

Opt-in alternative when no computer at home can run whisper: Integrations → **ElevenLabs (cloud speech)** → API key (elevenlabs.io → Developers → API keys; scopes speech-to-text, text-to-speech, voices read).

- Gives `stt.elevenlabs_speech_to_text` (Scribe v2: any sentence, ~90 languages) and `tts.elevenlabs_text_to_speech` (the account's voices, first 100). Pick them in a pipeline like any provider; each can be switched off.
- **Leaves the house:** recorded commands and reply texts go to ElevenLabs. Entities carry `sent_to: ElevenLabs`. Zero retention (`enable_logging=false`) is an option; ElevenLabs grants it to enterprise plans only. Server option: standard, US, or EU / India / Singapore data residency (plan with residency needed).
- **Cost** (list prices, checked 2026-12-21): recognition $0.20 per hour of audio; speech $0.04 per 1,000 characters (Flash v2.5, default) or $0.08 (Multilingual v2, v3). Repeated replies come from the TTS cache and cost nothing. `sensor.elevenlabs_this_month`: estimated US dollars, characters, audio minutes. Optional monthly limit: once reached, both stop until the next month (recognition then gives an empty transcript, so a pipeline moves on to its next STT provider).
- Hebrew replies use Eleven v3 whatever model is chosen (the only one that speaks it).
- Good pairing: `stt_engines: ["stt.alfred_voice", "stt.elevenlabs_speech_to_text"]`: commands stay on the hub, only what the hub does not know goes out. Transcripts go to the offline commands first, then the assistant.
- Requests: one per command, sent when it ends (no streaming); 30 s of audio at most, under 0.1 s not sent. 30 s timeout. Unreachable at boot: last known voices, provider unavailable, rechecked every 5 min; a refused key fails the setup.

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
| `GET /api/voice/engine` | admin | voice commands: phase, progress, error, unheard names |
| `POST /api/voice/engine/enable` `{language}`, `…/cancel`, `…/disable` `{remove}` | admin | turn on / change language, stop a download, turn off |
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
- **Listen for voice commands** is asked when the board is added and is off until chosen; later: the board's device page → What it does. Boards added before this question existed stay on. Off: no satellite entity, the board is never asked for audio.
- On connect, Alfred subscribes with the API_AUDIO flag and creates `assist_satellite.<device>_assist_satellite` (`idle` / `listening` / `processing` / `responding`).
- Wake word: on-device (microWakeWord). The device sends `VoiceAssistantRequest`, then audio over the API connection, and Alfred runs the preferred pipeline. TTS goes back over the API (`VoiceAssistantAudio`, paced), or as a URL when the device lacks the speaker flag.
- `assist_satellite.announce {entity_id, message | media_id}`: plays on the satellite.
- Satellites run as a **restricted** caller scoped to their own area (the area of the `assist_satellite` entity, else of its device): they control only that room, never sensitive or admin-only services. A satellite without an area controls nothing; put it in a room: Settings › Voice › Voice satellites lists every satellite with its room picker (sets the entity's area) and flags the ones without a room.
- Ready-made setups, with or without a screen: docs/esp32-boards.md.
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
- Voice commands on the hub: the engine runs in its own process without the hub's environment or a network port; downloads are HTTPS, pinned by SHA-256, and unpacked with path checks. The same gates apply in every language.
- All Wyoming connections have connect/read timeouts and frame caps (64 KiB header line, 1 MiB data, 4 MiB payload).
- ElevenLabs: key sent only in the `xi-api-key` header over HTTPS; audio capped at 30 s per request, synthesized audio at the TTS cap.

## Limits / not yet

- Voice commands: Ukrainian and English. Typed commands also understand Russian, Spanish, Portuguese, Italian, Polish, Romanian, Chinese (simplified and traditional), Japanese, Hebrew, Arabic and Hindi; those tables have no voice templates. Voice in another language needs templates in its `intents/` table and a model in `manifest.rs`.
- The sentence file for an external `wyoming-vosk` is English only.
- No UDP satellite audio. No Wyoming satellites (`wyoming-satellite`) yet. No browser wake word.
- Service CPU in bench needs a local PID (not available for Docker on macOS).
- Free-text offline intents typed in the Assistant are not wrapped in the voice gate; they keep the existing text-path checks.
