// Dev-only mock of the hub's voice API (Settings → Voice, Assistant mic): providers, pipelines, setup wizard,
// TTS (generated sine-tone WAVs), benchmark, grammar, and the `assist_pipeline/run` WebSocket flow.
import { randomUUID } from "node:crypto";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const fail = (res, status, message, code = "error") => json(res, status, { error: { code, message } });

let ctx = { integrations: [], offlineReply: (t) => `You said: ${t}` };

// ---------- providers ----------

const allProviders = {
  stt: [
    {
      entity_id: "stt.vosk",
      kind: "stt",
      name: "Vosk (closed vocabulary)",
      program: "vosk",
      host: "127.0.0.1",
      port: 10300,
      entry_id: "wy-vosk",
      available: true,
      closed_vocabulary: true,
      languages: ["en", "de"],
      models: [{ name: "vosk-model-small-en-us-0.15", languages: ["en"] }],
      voices: [],
    },
    {
      entity_id: "stt.faster_whisper",
      kind: "stt",
      name: "Faster Whisper (desktop)",
      program: "faster-whisper",
      host: "192.168.1.20",
      port: 10300,
      entry_id: "wy-whisper",
      available: true,
      closed_vocabulary: false,
      languages: ["en", "de", "fr", "es", "it", "nl", "uk"],
      models: [{ name: "small-int8", languages: ["en", "de", "fr", "es", "it", "nl", "uk"] }],
      voices: [],
    },
  ],
  tts: [
    {
      entity_id: "tts.piper",
      kind: "tts",
      name: "Piper",
      program: "piper",
      host: "127.0.0.1",
      port: 10200,
      entry_id: "wy-piper",
      available: true,
      closed_vocabulary: false,
      languages: ["en-US", "en-GB", "de-DE"],
      models: [],
      voices: [
        { name: "en_US-lessac-medium", languages: ["en-US"], speakers: [] },
        { name: "en_GB-alba-medium", languages: ["en-GB"], speakers: [] },
        { name: "en_US-libritts_r-medium", languages: ["en-US"], speakers: ["p225", "p226", "p227"] },
        { name: "de_DE-thorsten-medium", languages: ["de-DE"], speakers: [] },
      ],
    },
  ],
  wake: [
    {
      entity_id: "wake_word.openwakeword",
      kind: "wake_word",
      name: "openWakeWord",
      program: "openwakeword",
      host: "127.0.0.1",
      port: 10400,
      entry_id: "wy-oww",
      available: true,
      closed_vocabulary: false,
      languages: ["en"],
      models: [
        { name: "ok_nabu", languages: ["en"], phrase: "Okay Nabu" },
        { name: "hey_jarvis", languages: ["en"], phrase: "Hey Jarvis" },
        { name: "alexa", languages: ["en"], phrase: "Alexa" },
      ],
      voices: [],
    },
  ],
};

/** faster-whisper appears once a remote Wyoming service was added (wizard "Add" or Integrations). */
const remoteAdded = () => (ctx.integrations.find((i) => i.domain === "wyoming")?.entries ?? []).some((e) => e.options?.host && e.options.host !== "127.0.0.1");
const currentProviders = () => ({
  ...allProviders,
  stt: allProviders.stt.filter((p) => p.closed_vocabulary || remoteAdded()),
});

let pipelines = [
  {
    id: "default",
    name: "Home (local)",
    language: "en",
    stt_engines: ["stt.vosk", "stt.faster_whisper"],
    stt_min_confidence: 0.6,
    conversation_engine: "assistant",
    tts_engine: "tts.piper",
    tts_voice: "en_US-lessac-medium",
    tts_speaker: null,
    wake_word_engine: "wake_word.openwakeword",
    wake_word_id: "ok_nabu",
  },
];
let preferred = "default";

let discovered = [
  { id: "wyoming:192.168.1.21:10300", name: "wyoming-whisper on office-pc", host: "192.168.1.21", port: 10300, properties: { program: "faster-whisper" } },
  { id: "wyoming:192.168.1.21:10200", name: "wyoming-piper on office-pc", host: "192.168.1.21", port: 10200, properties: { program: "piper" } },
];

let grammar = {
  language: "en",
  path: "/var/lib/alfred/voice/grammar/en.txt",
  sentences: 1842,
  updated_at: new Date(Date.now() - 3 * 3600_000).toISOString(),
  preview: [
    "turn on the kitchen lights",
    "turn off the kitchen lights",
    "turn on the living room ceiling",
    "set the bedroom lamp to fifty percent",
    "what is the temperature in the living room",
    "lock the front door",
    "open the garage door",
    "…",
  ].join("\n"),
};

// ---------- voice commands on the hub (Settings → Voice, first card) ----------

const msg = (key, text) => ({ text, i18n: { text: key } });
const speech = {
  available: true,
  unavailable: null,
  enabled: false,
  language: null,
  phase: "off",
  busy: false,
  progress: { done: 0, total: 0 },
  error: null,
  languages: [
    { code: "uk", installed: false, download_bytes: 81_000_000, disk_bytes: 141_000_000, memory_mb: 260 },
    { code: "en", installed: false, download_bytes: 44_000_000, disk_bytes: 78_400_000, memory_mb: 180 },
  ],
  entity_id: "stt.alfred_voice",
  pipeline: "builtin",
  memory_kb: null,
  sentences: 0,
  unheard: [],
  examples: [],
};
let speechJob = null;
/** `MOCK_VOICE=fail` shows the error state first, `MOCK_VOICE=fail-start` an engine that never starts, `MOCK_VOICE=none` a device without the engine. */
let speechFails = process.env.MOCK_VOICE === "fail";
if (process.env.MOCK_VOICE === "none") Object.assign(speech, { available: false, unavailable: msg("voice.engine.error.unavailable", "Voice commands are not available on this device.") });

function speechEnable(language) {
  const lang = speech.languages.find((l) => l.code === language);
  const before = { phase: speech.phase === "ready" ? "ready" : "off" };
  Object.assign(speech, { busy: true, phase: "downloading", error: null, progress: { done: 0, total: lang.download_bytes } });
  speechJob = setInterval(() => {
    const p = speech.progress;
    if (speech.phase === "downloading" && p.done < p.total) {
      p.done = Math.min(p.total, p.done + 9_000_000);
      if (speechFails && p.done > p.total / 2) {
        speechFails = false;
        clearInterval(speechJob);
        Object.assign(speech, {
          busy: false,
          phase: before.phase === "ready" ? "ready" : "failed",
          error: msg("voice.engine.error.no_internet", "The download did not work. Check the hub's internet connection and try again."),
        });
      }
    } else if (speech.phase === "downloading") speech.phase = "unpacking";
    else if (speech.phase === "unpacking") speech.phase = "starting";
    else if (process.env.MOCK_VOICE === "fail-start") {
      clearInterval(speechJob);
      Object.assign(speech, { busy: false, phase: "failed", error: msg("voice.engine.error.no_start", "The speech engine could not start on this device.") });
    }
    else {
      clearInterval(speechJob);
      for (const l of speech.languages) Object.assign(l, { installed: l === lang, download_bytes: l === lang ? 0 : l.code === "uk" ? 78_000_000 : 41_000_000 });
      const uk = language === "uk";
      Object.assign(speech, {
        busy: false,
        enabled: true,
        language,
        phase: "ready",
        memory_kb: uk ? 208_000 : 137_000,
        sentences: 1842,
        unheard: [
          { kind: "area", id: "bedroom", name: "Bedroom №2" },
          { kind: "entity", id: "light.kitchen", name: "Sonos" },
        ],
        examples: uk ? ["увімкни світло на кухні", "вимкни люстру", "закрий штори"] : ["turn on the kitchen lights", "turn off the lamp", "close the blinds"],
      });
    }
  }, 400);
}

// ---------- TTS: short sine-tone WAVs ----------

const ttsFiles = new Map(); // token -> Buffer

function sineWav(seconds = 0.5, freq = 660, rate = 16000) {
  const n = Math.round(seconds * rate);
  const buf = Buffer.alloc(44 + n * 2);
  buf.write("RIFF", 0);
  buf.writeUInt32LE(36 + n * 2, 4);
  buf.write("WAVE", 8);
  buf.write("fmt ", 12);
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20); // PCM
  buf.writeUInt16LE(1, 22); // mono
  buf.writeUInt32LE(rate, 24);
  buf.writeUInt32LE(rate * 2, 28);
  buf.writeUInt16LE(2, 32);
  buf.writeUInt16LE(16, 34);
  buf.write("data", 36);
  buf.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) {
    const env = Math.min(1, i / 400, (n - i) / 400); // fade in/out, no clicks
    buf.writeInt16LE(Math.round(Math.sin((2 * Math.PI * freq * i) / rate) * 0.3 * env * 32767), 44 + i * 2);
  }
  return buf;
}

function makeTts(text) {
  const token = randomUUID().replace(/-/g, "");
  ttsFiles.set(token, sineWav(Math.min(1.5, 0.3 + text.length * 0.01), 520 + (text.length % 5) * 60));
  if (ttsFiles.size > 50) ttsFiles.delete(ttsFiles.keys().next().value);
  return {
    url: `/api/tts_proxy/${token}.wav`,
    path: `api/tts_proxy/${token}.wav`,
    token,
    media_id: `media-source://tts/${token}`,
    mime_type: "audio/wav",
  };
}

// ---------- bench ----------

const PHRASES = [
  "turn on the kitchen lights",
  "turn off the living room ceiling",
  "what is the temperature in the living room",
  "lock the front door",
  "set the bedroom lamp to fifty percent",
  "open the garage door",
  "turn on the porch light",
  "close the living room blinds",
];

function benchProvider(engine, n, base, jitter, werBase) {
  const results = [];
  for (let i = 0; i < n; i++) {
    const label = PHRASES[i % PHRASES.length];
    const miss = Math.random() < werBase * 2;
    const transcript = miss ? label.replace(/the /, "a ") : label;
    const wer = miss ? 1 / label.split(" ").length : 0;
    results.push({
      name: `clip_${String(i + 1).padStart(2, "0")}.wav`,
      label,
      transcript,
      latency_ms: Math.round(base + Math.random() * jitter),
      wer,
      intent_match: !miss || Math.random() < 0.6,
      confidence: engine === "stt.vosk" ? Math.round((0.7 + Math.random() * 0.3) * 100) / 100 : null,
    });
  }
  const lat = results.map((r) => r.latency_ms).sort((a, b) => a - b);
  const q = (p) => lat[Math.min(lat.length - 1, Math.floor(p * lat.length))];
  return {
    engine,
    latency_ms_p50: q(0.5),
    latency_ms_p95: q(0.95),
    wer: results.reduce((s, r) => s + r.wer, 0) / n,
    intent_match_rate: results.filter((r) => r.intent_match).length / n,
    no_match_rate: results.filter((r) => !r.intent_match).length / n,
    cpu_ms_hub: Math.round(base * (engine === "stt.vosk" ? 0.9 : 0.05)),
    cpu_ms_service: engine === "stt.vosk" ? null : Math.round(base * 1.8),
    results,
  };
}

// ---------- REST ----------

/** Handles `tts_proxy/*` (no auth) and `voice/*`. Returns true when the request was answered. */
export async function voiceHttp({ seg, method, body, user, res }) {
  if (seg[0] === "tts_proxy") {
    const token = String(seg[1] ?? "").replace(/\.wav$/, "");
    const wav = ttsFiles.get(token);
    if (!wav) {
      fail(res, 404, "TTS audio expired or not found", "not_found");
      return true;
    }
    res.writeHead(200, { "Content-Type": "audio/wav", "Content-Length": wav.length, "Cache-Control": "no-store" });
    res.end(wav);
    return true;
  }
  if (seg[0] !== "voice") return false;
  if (!user) {
    fail(res, 401, "Unauthorized", "unauthorized");
    return true;
  }
  const admin = () => {
    if (user.is_admin) return true;
    fail(res, 403, "admin only", "forbidden");
    return false;
  };
  const [, a, b, c] = seg;

  if (a === "providers" && method === "GET") return json(res, 200, currentProviders()), true;

  if (a === "engine") {
    if (!admin()) return true;
    if (b === "enable") speechEnable(String(body.language));
    if (b === "cancel" && speech.busy) {
      clearInterval(speechJob);
      Object.assign(speech, { busy: false, phase: speech.enabled ? "ready" : "off" });
    }
    if (b === "disable") {
      Object.assign(speech, { enabled: false, language: null, phase: "off", error: null, memory_kb: null, examples: [], unheard: [], sentences: 0 });
      if (body.remove) for (const l of speech.languages) Object.assign(l, { installed: false, download_bytes: l.code === "uk" ? 81_000_000 : 44_000_000 });
    }
    return json(res, 200, speech), true;
  }

  if (a === "pipelines") {
    if (!b && method === "GET") return json(res, 200, { pipelines, preferred }), true;
    if (!admin()) return true;
    if (!b && method === "POST") {
      if (!body.name) return fail(res, 400, "name is required"), true;
      const p = { ...body, id: randomUUID().slice(0, 8) };
      pipelines.push(p);
      if (!preferred) preferred = p.id;
      return json(res, 200, p), true;
    }
    const p = pipelines.find((x) => x.id === b);
    if (!p) return fail(res, 404, `pipeline ${b} not found`, "not_found"), true;
    if (c === "preferred" && method === "POST") {
      preferred = p.id;
      return json(res, 200, {}), true;
    }
    if (method === "PUT") {
      Object.assign(p, body, { id: p.id });
      return json(res, 200, p), true;
    }
    if (method === "DELETE") {
      pipelines = pipelines.filter((x) => x !== p);
      if (preferred === p.id) preferred = pipelines[0]?.id ?? null;
      return json(res, 200, {}), true;
    }
  }

  if (a === "tts" && method === "POST") {
    const text = String(body.text ?? "").trim();
    if (!text) return fail(res, 400, "text is required"), true;
    const pl = body.pipeline ? pipelines.find((x) => x.id === body.pipeline) : null;
    if (pl && !pl.tts_engine && !body.engine) return fail(res, 400, `pipeline “${pl.name}” has no TTS engine`), true;
    await sleep(250);
    return json(res, 200, makeTts(text)), true;
  }

  if (!admin()) return true;

  const providers = currentProviders();
  if (a === "recommendation" && method === "GET") {
    const wy = ctx.integrations.find((i) => i.domain === "wyoming");
    const added = new Set((wy?.entries ?? []).map((e) => `${e.options?.host}:${e.options?.port}`));
    const disc = discovered.filter((d) => !added.has(`${d.host}:${d.port}`));
    const hasRemote = providers.stt.some((p) => !p.closed_vocabulary);
    return (
      json(res, 200, {
        hardware: { arch: "aarch64", os: "linux", cpu_model: "Cortex-A76 (Raspberry Pi 5)", cores: 4, ram_mb: 8192 },
        discovered: disc,
        configured: {
          stt: providers.stt.map((p) => p.entity_id),
          tts: providers.tts.map((p) => p.entity_id),
          wake: providers.wake.map((p) => p.entity_id),
          closed_vocabulary_stt: providers.stt.filter((p) => p.closed_vocabulary).map((p) => p.entity_id),
        },
        recommended: "both",
        presets: [
          {
            id: "local",
            title: "Local on the hub",
            summary: "Closed-vocabulary recognition (Vosk) and Piper on the hub itself. Fast and private; only understands home commands.",
            requirements: ["wyoming-vosk on the hub", "wyoming-piper on the hub", "~1 GB RAM free"],
            docs: "docs/voice.md#local-closed-vocabulary-on-the-pi",
            recommended: false,
            reasons: [],
            ready: true,
            missing: [],
          },
          {
            id: "remote",
            title: "Remote GPU / desktop",
            summary: "Full speech recognition (faster-whisper) on a more powerful machine on your LAN. Understands free-form speech.",
            requirements: ["wyoming-faster-whisper on another machine", "wyoming-piper (hub or remote)"],
            docs: "docs/voice.md#remote-whisper",
            recommended: false,
            reasons: [],
            ready: hasRemote,
            missing: hasRemote ? [] : ["wyoming-faster-whisper"],
          },
          {
            id: "both",
            title: "Local first, remote fallback",
            summary: "Vosk answers home commands instantly; anything it is unsure about goes to faster-whisper.",
            requirements: ["wyoming-vosk on the hub", "wyoming-faster-whisper on another machine", "wyoming-piper"],
            docs: "docs/voice.md#fallback-chain",
            recommended: true,
            reasons: ["4-core ARM hub: Whisper on the hub would take several seconds per command", hasRemote ? "A Whisper service is configured" : "A Whisper service was discovered on your LAN"],
            ready: hasRemote,
            missing: hasRemote ? [] : ["wyoming-faster-whisper"],
          },
        ],
      }),
      true
    );
  }

  if (a === "setup" && method === "POST") {
    await sleep(500);
    const preset = body.preset;
    if (!["local", "remote", "both"].includes(preset)) return fail(res, 400, `unknown preset ${preset}`), true;
    if (preset !== "local" && !providers.stt.some((p) => !p.closed_vocabulary)) return fail(res, 400, "no open-vocabulary STT service configured; add wyoming-faster-whisper"), true;
    const p = {
      id: randomUUID().slice(0, 8),
      name: body.name ?? { local: "Local voice", remote: "Remote voice", both: "Local + remote voice" }[preset],
      language: body.language ?? "en",
      stt_engines: preset === "local" ? ["stt.vosk"] : preset === "remote" ? ["stt.faster_whisper"] : ["stt.vosk", "stt.faster_whisper"],
      stt_min_confidence: preset === "both" ? 0.6 : 0,
      conversation_engine: "assistant",
      tts_engine: "tts.piper",
      tts_voice: "en_US-lessac-medium",
      tts_speaker: null,
      wake_word_engine: null,
      wake_word_id: null,
    };
    pipelines.push(p);
    preferred = p.id;
    return json(res, 200, p), true;
  }

  if (a === "bench" && method === "POST") {
    const p = pipelines.find((x) => x.id === body.pipeline);
    if (!p) return fail(res, 404, `pipeline ${body.pipeline} not found`, "not_found"), true;
    if (!p.tts_engine && !body.clips?.length) return fail(res, 400, "pipeline has no TTS engine to generate clips; pass clips"), true;
    const n = body.clips?.length || Math.max(1, Math.min(50, Number(body.generate) || 10));
    await sleep(600 + n * 60);
    const engines = p.stt_engines.length ? p.stt_engines : ["stt.vosk"];
    const out = engines.map((e) => (e === "stt.vosk" ? benchProvider(e, n, 180, 120, 0.05) : benchProvider(e, n, 650, 500, 0.02)));
    const first = out[0];
    return (
      json(res, 200, {
        pipeline: p.id,
        clips: n,
        generated: !body.clips?.length,
        providers: out,
        chain: { latency_ms_p50: first.latency_ms_p50 + 40, latency_ms_p95: Math.max(...out.map((o) => o.latency_ms_p95)), wer: Math.min(...out.map((o) => o.wer)), intent_match_rate: Math.max(...out.map((o) => o.intent_match_rate)) },
        note: "Mock data: latencies are random.",
      }),
      true
    );
  }

  if (a === "corpus" && method === "POST") {
    const n = Math.max(1, Math.min(50, Number(body.count) || 5));
    const clips = Array.from({ length: n }, (_, i) => ({ name: `clip_${i + 1}.wav`, text: PHRASES[i % PHRASES.length], wav_b64: sineWav(0.4).toString("base64") }));
    return json(res, 200, { clips }), true;
  }

  if (a === "grammar") {
    if (b === "regenerate" && method === "POST") {
      await sleep(700);
      grammar = { ...grammar, sentences: grammar.sentences + Math.round(Math.random() * 20), updated_at: new Date().toISOString() };
      return json(res, 200, grammar), true;
    }
    if (method === "GET") return json(res, 200, grammar), true;
  }

  fail(res, 404, `No mock for ${method} voice/${seg.slice(1).join("/")}`, "not_found");
  return true;
}

/** Called once from server.mjs: shared state + a Wyoming integration for the wizard's "Add" button. */
export function registerVoiceMock(shared) {
  ctx = { ...ctx, ...shared };
  if (!ctx.integrations.some((i) => i.domain === "wyoming")) {
    ctx.integrations.push({
      domain: "wyoming",
      name: "Wyoming Protocol",
      description: "Speech-to-text, text-to-speech and wake word services (Vosk, Whisper, Piper, openWakeWord).",
      kind: "builtin",
      configured: true,
      config_schema: {
        type: "object",
        required: ["host", "port"],
        properties: { host: { type: "string", title: "Host / IP" }, port: { type: "integer", title: "Port", default: 10300 } },
      },
      entries: [
        { entry_id: "wy-vosk", domain: "wyoming", title: "Vosk", options: { host: "127.0.0.1", port: 10300 }, state: "loaded" },
        { entry_id: "wy-piper", domain: "wyoming", title: "Piper", options: { host: "127.0.0.1", port: 10200 }, state: "loaded" },
      ],
    });
  }
}

// ---------- WebSocket: assist_pipeline/run ----------

let nextHandler = 1;

/** `s` is the server's per-socket record; `reply(o)` sends `{id: msg.id, ...o}`. */
export function voiceRun(s, msg, reply) {
  const startStage = msg.start_stage ?? "stt";
  const endStage = msg.end_stage ?? "tts";
  const order = ["stt", "intent", "tts"];
  const pl = msg.pipeline ? pipelines.find((p) => p.id === msg.pipeline) : pipelines.find((p) => p.id === preferred);
  if (msg.pipeline && !pl) {
    reply({ type: "result", success: false, error: { code: "pipeline-not-found", message: `Pipeline ${msg.pipeline} not found` } });
    return;
  }
  reply({ type: "result", success: true, result: null });
  const ev = (type, data = {}) => reply({ type: "event", event: { type, data, timestamp: new Date().toISOString() } });
  const handler = nextHandler++ % 256 || nextHandler++;
  const conversationId = msg.conversation_id || randomUUID();
  ev("run-start", { pipeline: pl?.id ?? "default", language: pl?.language ?? "en", conversation_id: conversationId, runner_data: { stt_binary_handler_id: handler, timeout: 300 } });

  const runRest = async (text) => {
    const has = (st) => order.indexOf(st) >= order.indexOf(startStage) && order.indexOf(st) <= order.indexOf(endStage);
    let speech = text;
    if (has("intent")) {
      ev("intent-start", { engine: pl?.conversation_engine ?? "assistant", language: "en", intent_input: text, conversation_id: conversationId });
      await sleep(300);
      speech = ctx.offlineReply(text);
      ctx.onConversation?.(conversationId, text, speech);
      ev("intent-end", { intent_output: { response: { speech: { plain: { speech } } }, conversation_id: conversationId }, processed_locally: pl?.conversation_engine === "intents", sent_to: pl?.conversation_engine === "intents" ? null : "Anthropic" });
    }
    if (has("tts")) {
      if (!pl?.tts_engine && pl) {
        ev("error", { code: "tts-not-supported", message: `Pipeline “${pl.name}” has no text-to-speech engine` });
      } else {
        ev("tts-start", { engine: pl?.tts_engine ?? "tts.piper", voice: pl?.tts_voice ?? null, tts_input: speech });
        await sleep(200);
        ev("tts-end", { tts_output: makeTts(speech) });
      }
    }
    ev("run-end", null);
    s.voice = null;
  };

  if (startStage !== "stt") {
    void runRest(String(msg.input?.text ?? ""));
    return;
  }
  ev("stt-start", { engine: pl?.stt_engines[0] ?? "stt.vosk", metadata: { language: pl?.language ?? "en" } });
  let bytes = 0;
  let spoke = false;
  let ended = false;
  const finishStt = async (vad) => {
    if (ended) return;
    ended = true;
    clearTimeout(timer);
    if (vad) ev("stt-vad-end", { timestamp: Math.round((bytes / 32000) * 1000) });
    await sleep(350);
    if (bytes < 3200) {
      ev("error", { code: "stt-no-text-recognized", message: "No speech was recognised" });
      ev("run-end", null);
      s.voice = null;
      return;
    }
    const text = "turn on the kitchen lights";
    ev("stt-end", { stt_output: { text, engine: pl?.stt_engines[0] ?? "stt.vosk", confidence: 0.92 } });
    await runRest(text);
  };
  // Give up after 10 s without audio.
  const timer = setTimeout(() => void finishStt(false), 10_000);
  s.voice = {
    handler,
    onAudio: (buf) => {
      if (ended) return;
      if (buf[0] !== handler) return;
      if (buf.length === 1) return void finishStt(false);
      bytes += buf.length - 1;
      if (!spoke && bytes > 6400) {
        spoke = true;
        ev("stt-vad-start", { timestamp: 200 });
      }
      // ~2 s of 16 kHz s16 audio: pretend the speaker stopped.
      if (bytes >= 64_000) void finishStt(true);
    },
  };
}

/** Binary WebSocket frame (audio for a running pipeline). */
export function voiceBinary(s, raw) {
  const buf = Buffer.isBuffer(raw) ? raw : Array.isArray(raw) ? Buffer.concat(raw) : Buffer.from(raw);
  s.voice?.onAudio(buf);
}
