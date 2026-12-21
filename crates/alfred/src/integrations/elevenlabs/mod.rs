//! `elevenlabs`: speech recognition and spoken replies through the ElevenLabs cloud (docs/voice.md §
//! ElevenLabs). Opt-in: recorded speech and reply texts leave the house, and ElevenLabs bills the key's
//! account. One entry gives `stt.elevenlabs` (Scribe, any sentence in about 90 languages) and
//! `tts.elevenlabs` (the account's voices), which voice pipelines pick like any other provider, and a
//! sensor with this month's estimated cost; an optional monthly limit stops both once it is reached.
//!
//! API (checked 2026-12-21, <https://elevenlabs.io/docs/api-reference>): `POST /v1/speech-to-text`
//! (multipart, raw 16 kHz mono s16le with `file_format=pcm_s16le_16`), `POST /v1/text-to-speech/{voice}`
//! (`output_format=wav_22050`), `GET /v2/voices`; the key goes in `xi-api-key`.

use super::{Integration, Meta, SetupCtx};
use crate::core::{Context, Hub};
use crate::voice::audio::{wav_decode, VadEvent};
use crate::voice::stt::{SttOptions, SttProvider, SttResult, SttSession};
use crate::voice::tts::{TtsProvider, MAX_TTS_BYTES};
use crate::voice::wyoming::{Audio, VoiceSel};
use crate::voice::{Engine, Provider, ProviderKind, Voice, VoiceInfo};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// API hosts by the `server` option (the residency hosts keep data in that region).
fn api_base(server: &str) -> &'static str {
    match server {
        "us" => "https://api.us.elevenlabs.io",
        "eu" => "https://api.eu.residency.elevenlabs.io",
        "in" => "https://api.in.residency.elevenlabs.io",
        "sg" => "https://api.sg.residency.elevenlabs.io",
        _ => "https://api.elevenlabs.io",
    }
}

const STT_MODEL: &str = "scribe_v2";
const TTS_MODEL: &str = "eleven_flash_v2_5";
/// The only model of the list that speaks Hebrew: replies in Hebrew use it whatever is chosen.
const HEBREW_MODEL: &str = "eleven_v3";
/// Languages the speech models speak (Flash v2.5 and Multilingual v2; Hebrew through v3).
const TTS_LANGS: &[&str] = &[
    "ar", "bg", "cs", "da", "de", "el", "en", "es", "fi", "fil", "fr", "he", "hi", "hr", "hu", "id", "it", "ja", "ko", "ms", "nl", "no", "pl", "pt", "ro",
    "ru", "sk", "sv", "ta", "tr", "uk", "vi", "zh",
];
/// Longest command recorded for recognition (16 kHz × 2 bytes × 30 s); the rest is not sent.
const MAX_STT_BYTES: usize = 32_000 * 30;
/// Shorter recordings are not sent (the API wants 100 ms at least).
const MIN_STT_BYTES: usize = 3_200;
const TIMEOUT: Duration = Duration::from_secs(30);
const RECHECK: Duration = Duration::from_secs(300);
const K_USAGE: &str = "elevenlabs/usage/";
const K_VOICES: &str = "elevenlabs/voices/";

/// US dollars per 1,000 characters spoken, by model (elevenlabs.io/pricing/api, checked 2026-12-21).
fn tts_price(model: &str) -> f64 {
    match model {
        "eleven_flash_v2_5" | "eleven_flash_v2" | "eleven_turbo_v2_5" | "eleven_turbo_v2" | "eleven_v3_conversational" => 0.04,
        _ => 0.08,
    }
}
/// US dollars per hour of audio recognised (Scribe, billed by the second).
const STT_PRICE_HOUR: f64 = 0.20;

pub struct ElevenLabs;

const META: Meta = Meta::new(
    "elevenlabs",
    "ElevenLabs (cloud speech)",
    "Speech recognition for any sentence and natural spoken replies, through the ElevenLabs cloud. Recorded speech and reply texts leave the house; ElevenLabs bills your account",
);

#[async_trait]
impl Integration for ElevenLabs {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["api_key"],
            "properties": {
                "api_key": { "type": "string", "title": "API key", "format": "password", "description": "elevenlabs.io → Developers → API keys. The key needs speech-to-text, text-to-speech and voices (read)" },
                "speech_to_text": { "type": "boolean", "title": "Recognise speech", "default": true, "description": "Recorded commands are sent to ElevenLabs (about $0.20 an hour of speech)" },
                "text_to_speech": { "type": "boolean", "title": "Speak replies", "default": true, "description": "Reply texts are sent to ElevenLabs (from $0.04 per 1,000 characters; repeated replies come from the hub's cache)" },
                "tts_model": { "type": "string", "title": "Speech model", "enum": ["eleven_flash_v2_5", "eleven_multilingual_v2", "eleven_v3"], "enumNames": ["Flash v2.5", "Multilingual v2", "Eleven v3"], "default": TTS_MODEL, "description": "Flash: fastest and cheapest. Multilingual v2 and v3: more natural, twice the price. Hebrew always uses v3" },
                "server": { "type": "string", "title": "Server", "enum": ["default", "us", "eu", "in", "sg"], "enumNames": ["Standard", "United States", "European Union", "India", "Singapore"], "default": "default", "description": "The EU, India and Singapore servers keep the data in that region (they need a plan with data residency)" },
                "monthly_limit": { "type": "number", "title": "Monthly limit (US dollars)", "minimum": 0, "default": 0, "description": "Recognition and speech stop for the rest of the month once the estimated cost reaches it; 0 = no limit" },
                "zero_retention": { "type": "boolean", "title": "Zero retention", "default": false, "description": "Asks ElevenLabs to keep no copy of audio or text (enterprise plans only)" }
            }
        })
    }
    fn option_keys(&self) -> &'static [&'static str] {
        &["speech_to_text", "text_to_speech", "tts_model", "server", "monthly_limit", "zero_retention"]
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let key = ctx.opt_str("api_key").map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).ok_or_else(|| anyhow!("api_key is required"))?;
        let stt_on = ctx.opt_bool("speech_to_text").unwrap_or(true);
        let tts_on = ctx.opt_bool("text_to_speech").unwrap_or(true);
        if !stt_on && !tts_on {
            bail!("turn on speech recognition, spoken replies or both");
        }
        let server = ctx.opt_str("server").unwrap_or_default();
        let api = Arc::new(Api {
            client: super::public_http().clone(),
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| api_base(&server).to_owned()),
            key,
            zero_retention: ctx.opt_bool("zero_retention").unwrap_or(false),
        });
        let entry_id = ctx.entry.entry_id.clone();
        let tts_model = ctx.opt_str("tts_model").unwrap_or_else(|| TTS_MODEL.into());
        let usage = Arc::new(Meter {
            hub: ctx.hub.clone(),
            key: format!("{K_USAGE}{entry_id}"),
            limit: ctx.opt_f64("monthly_limit").filter(|l| *l > 0.0),
            tts_price: tts_price(&tts_model),
            hebrew_price: tts_price(HEBREW_MODEL),
            sensor: Mutex::new(String::new()),
            month: Mutex::new(ctx.hub.storage.get(&format!("{K_USAGE}{entry_id}"))?.unwrap_or_default()),
        });

        // A refused key fails the setup; an unreachable service falls back to the voices of last time.
        let k_voices = format!("{K_VOICES}{entry_id}");
        let (voices, up) = match api.voices().await {
            Ok(v) => {
                ctx.hub.storage.set(&k_voices, &v)?;
                (v, true)
            }
            Err(e) if e.downcast_ref::<Refused>().is_some() => return Err(e),
            Err(e) => match ctx.hub.storage.get::<Vec<VoiceRef>>(&k_voices)? {
                Some(v) => {
                    tracing::warn!("elevenlabs: {e:#} (will retry)");
                    (v, false)
                }
                None => bail!("could not reach ElevenLabs: {e:#}"),
            },
        };
        if tts_on && voices.is_empty() {
            bail!("the ElevenLabs account has no voices: add one at elevenlabs.io → Voices");
        }

        let voice = Voice::get(&ctx.hub);
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let generation = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut ids = vec![];
        let mut add =
            |ctx: &mut SetupCtx, kind: ProviderKind, name: &str, engine: &dyn Fn(String) -> Engine, voices: Vec<VoiceInfo>, languages: Vec<String>| {
                let id = ctx.add_entity(kind.domain(), kind.domain(), name, None, None, None);
                let p = Provider {
                    entity_id: id.clone(),
                    kind,
                    name: name.to_owned(),
                    program: "ElevenLabs".into(),
                    host: url::Url::parse(&api.base).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default(),
                    port: 443,
                    entry_id: entry_id.clone(),
                    available: up,
                    closed_vocabulary: false,
                    languages,
                    models: vec![],
                    voices,
                    generation,
                };
                voice.register_engine(p, engine(id.clone()));
                ids.push(id);
            };
        if stt_on {
            let (api, usage) = (api.clone(), usage.clone());
            // Scribe recognises about 90 languages: no list, so it serves every pipeline.
            add(
                ctx,
                ProviderKind::Stt,
                "ElevenLabs speech-to-text",
                &move |id| Engine::Stt(Arc::new(Stt { id, api: api.clone(), usage: usage.clone() })),
                vec![],
                vec![],
            );
        }
        if tts_on {
            let langs: Vec<String> = TTS_LANGS.iter().map(|l| (*l).to_owned()).collect();
            let infos = voices.iter().map(|v| VoiceInfo { name: v.name.clone(), languages: v.languages(), speakers: vec![] }).collect();
            let (api, usage, model) = (api.clone(), usage.clone(), tts_model.clone());
            let voices = voices.clone();
            add(
                ctx,
                ProviderKind::Tts,
                "ElevenLabs text-to-speech",
                &move |id| Engine::Tts(Arc::new(Tts { id, api: api.clone(), usage: usage.clone(), model: model.clone(), voices: voices.clone() })),
                infos,
                langs,
            );
        }
        let sensor = ctx.add_entity("cost", "sensor", "ElevenLabs this month", None, None, None);
        *usage.sensor.lock() = sensor;
        usage.publish();
        publish(&ctx.hub, &ids, up);

        let hub = ctx.hub.clone();
        let guard = Guard(hub.clone(), entry_id.clone(), generation);
        ctx.spawn(async move {
            let _g = guard;
            let mut was = up;
            loop {
                tokio::time::sleep(RECHECK).await;
                usage.publish(); // a new month starts at zero
                if was {
                    continue;
                }
                if api.voices().await.is_ok() {
                    tracing::info!("elevenlabs is reachable again");
                    Voice::get(&hub).set_available(&entry_id, true);
                    publish(&hub, &ids, true);
                    was = true;
                }
            }
        });
        Ok(())
    }
}

/// Provider entities' state; `sent_to` tells where the audio and texts go.
fn publish(hub: &Arc<Hub>, ids: &[String], up: bool) {
    for id in ids {
        let Some(p) = Voice::get(hub).provider(id) else { continue };
        let mut a = Map::new();
        a.insert("friendly_name".into(), json!(p.name));
        a.insert("program".into(), json!(p.program));
        a.insert("sent_to".into(), json!("ElevenLabs"));
        a.insert("icon".into(), json!(if p.kind == ProviderKind::Stt { "microphone-message" } else { "speaker-message" }));
        if p.kind == ProviderKind::Tts {
            a.insert("languages".into(), json!(p.languages));
            a.insert("voices".into(), json!(p.voices.len()));
        }
        hub.set_state(id, if up { "idle" } else { crate::core::STATE_UNAVAILABLE }, a, Context::new());
    }
}

struct Guard(Arc<Hub>, String, u64);

impl Drop for Guard {
    fn drop(&mut self) {
        Voice::get(&self.0).remove_entry(&self.1, self.2);
    }
}

// ---------------------------------------------------------------- API

/// The key was refused (setup fails instead of waiting for the service).
#[derive(Debug)]
struct Refused(u16);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ElevenLabs refused the API key ({}): check it, and that it may use speech-to-text, text-to-speech and voices", self.0)
    }
}

impl std::error::Error for Refused {}

struct Api {
    client: reqwest::Client,
    base: String,
    key: String,
    zero_retention: bool,
}

/// A voice of the account: its name (what pipelines store) and id (what the API wants).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct VoiceRef {
    id: String,
    name: String,
    /// Languages ElevenLabs verified for the voice; empty = not stated.
    #[serde(default)]
    verified: Vec<String>,
}

impl VoiceRef {
    fn languages(&self) -> Vec<String> {
        if self.verified.is_empty() {
            TTS_LANGS.iter().map(|l| (*l).to_owned()).collect()
        } else {
            self.verified.clone()
        }
    }
}

impl Api {
    fn url(&self, path: &str) -> String {
        let mut u = format!("{}{path}", self.base.trim_end_matches('/'));
        if self.zero_retention {
            u.push(if u.contains('?') { '&' } else { '?' });
            u.push_str("enable_logging=false");
        }
        u
    }

    async fn send(&self, rb: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let r = rb.header("xi-api-key", &self.key).timeout(TIMEOUT).send().await?;
        let status = r.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(Refused(status.as_u16()).into());
        }
        if !status.is_success() {
            let body = r.text().await.unwrap_or_default();
            bail!("ElevenLabs answered {status}: {}", body.chars().take(300).collect::<String>());
        }
        Ok(r)
    }

    async fn voices(&self) -> Result<Vec<VoiceRef>> {
        let r = self.send(self.client.get(format!("{}/v2/voices?page_size=100&include_total_count=false", self.base.trim_end_matches('/')))).await?;
        Ok(parse_voices(&r.json().await?))
    }

    async fn transcribe(&self, language: &str, pcm: &[u8]) -> Result<Value> {
        let mut fields = vec![("model_id", STT_MODEL), ("file_format", "pcm_s16le_16"), ("tag_audio_events", "false")];
        if !language.is_empty() {
            fields.push(("language_code", language));
        }
        let boundary = format!("alfred-{:016x}", rand::random::<u64>());
        let body = multipart(&boundary, &fields, pcm);
        let rb = self
            .client
            .post(self.url("/v1/speech-to-text"))
            .header(reqwest::header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
            .body(body);
        Ok(self.send(rb).await?.json().await?)
    }

    async fn speak(&self, voice_id: &str, model: &str, text: &str) -> Result<Vec<u8>> {
        let path = format!("/v1/text-to-speech/{}?output_format=wav_22050", url::form_urlencoded::byte_serialize(voice_id.as_bytes()).collect::<String>());
        let r = self.send(self.client.post(self.url(&path)).json(&json!({ "text": text, "model_id": model }))).await?;
        if r.content_length().is_some_and(|n| n as usize > MAX_TTS_BYTES + 1024) {
            bail!("ElevenLabs sent more audio than the hub keeps");
        }
        let b = r.bytes().await?;
        if b.len() > MAX_TTS_BYTES + 1024 {
            bail!("ElevenLabs sent more audio than the hub keeps");
        }
        Ok(b.to_vec())
    }
}

fn parse_voices(v: &Value) -> Vec<VoiceRef> {
    let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    v["voices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let id = str_of(x, "voice_id");
            let name = str_of(x, "name");
            let mut verified: Vec<String> =
                x["verified_languages"].as_array().into_iter().flatten().map(|l| str_of(l, "language")).filter(|l| !l.is_empty()).collect();
            verified.sort();
            verified.dedup();
            (!id.is_empty()).then(|| VoiceRef { name: if name.is_empty() { id.clone() } else { name }, id, verified })
        })
        .collect()
}

/// `multipart/form-data` with text fields and the audio as `file` (fields are ours: no escaping needed).
fn multipart(boundary: &str, fields: &[(&str, &str)], file: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(file.len() + 512);
    for (k, v) in fields {
        b.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes());
    }
    b.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.pcm\"\r\nContent-Type: application/octet-stream\r\n\r\n")
            .as_bytes(),
    );
    b.extend_from_slice(file);
    b.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    b
}

/// Transcript and a 0..1 confidence: the mean word probability (`exp(logprob)`).
fn parse_transcript(v: &Value) -> SttResult {
    let probs: Vec<f64> = v["words"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["type"].as_str().unwrap_or("word") == "word")
        .filter_map(|w| w["logprob"].as_f64())
        .map(f64::exp)
        .collect();
    let confidence = (!probs.is_empty()).then(|| (probs.iter().sum::<f64>() / probs.len() as f64).clamp(0.0, 1.0) as f32);
    SttResult { text: v["text"].as_str().unwrap_or("").trim().to_owned(), confidence, engine: String::new() }
}

/// `en-GB` → `en`; `zh-TW` → `zh`.
fn base_lang(l: &str) -> String {
    l.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase()
}

// ---------------------------------------------------------------- usage

/// This month's use of the entry, its estimated cost, and the optional limit.
struct Meter {
    hub: Arc<Hub>,
    key: String,
    limit: Option<f64>,
    tts_price: f64,
    hebrew_price: f64,
    sensor: Mutex<String>,
    month: Mutex<Month>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Month {
    month: String,
    characters: u64,
    seconds: f64,
    cost: f64,
}

impl Meter {
    /// This month's record (a new month starts at zero).
    fn current(&self) -> Month {
        let now = self.hub.now_local().format("%Y-%m").to_string();
        let mut m = self.month.lock();
        if m.month != now {
            *m = Month { month: now, ..Default::default() };
        }
        m.clone()
    }

    fn check(&self) -> Result<()> {
        match self.limit {
            Some(l) if self.current().cost >= l => bail!("the ElevenLabs monthly limit of ${l:.2} is reached"),
            _ => Ok(()),
        }
    }

    fn record(&self, characters: u64, seconds: f64, hebrew: bool) {
        self.current();
        {
            let mut m = self.month.lock();
            m.characters += characters;
            m.seconds += seconds;
            let price = if hebrew { self.hebrew_price } else { self.tts_price };
            m.cost += characters as f64 / 1000.0 * price + seconds / 3600.0 * STT_PRICE_HOUR;
            if let Err(e) = self.hub.storage.set(&self.key, &*m) {
                tracing::warn!("elevenlabs: could not save usage: {e:#}");
            }
        }
        self.publish();
    }

    fn publish(&self) {
        let id = self.sensor.lock().clone();
        if id.is_empty() {
            return;
        }
        let m = self.current();
        let mut a = Map::new();
        a.insert("friendly_name".into(), json!("ElevenLabs this month"));
        a.insert("unit_of_measurement".into(), json!("USD"));
        a.insert("device_class".into(), json!("monetary"));
        a.insert("icon".into(), json!("cash"));
        a.insert("month".into(), json!(m.month));
        a.insert("characters".into(), json!(m.characters));
        a.insert("audio_minutes".into(), json!((m.seconds / 60.0 * 10.0).round() / 10.0));
        a.insert("monthly_limit".into(), json!(self.limit));
        a.insert("estimate".into(), json!(true));
        self.hub.set_state(&id, &format!("{:.2}", m.cost), a, Context::new());
    }
}

// ---------------------------------------------------------------- providers

struct Stt {
    id: String,
    api: Arc<Api>,
    usage: Arc<Meter>,
}

#[async_trait]
impl SttProvider for Stt {
    fn id(&self) -> &str {
        &self.id
    }
    fn closed_vocabulary(&self) -> bool {
        false
    }
    async fn start(&self, opts: &SttOptions, _vad: mpsc::UnboundedSender<VadEvent>) -> Result<Box<dyn SttSession>> {
        // Past the limit nothing is sent: an empty transcript lets the pipeline try its next provider.
        let over = match self.usage.check() {
            Ok(()) => false,
            Err(e) => {
                tracing::warn!("elevenlabs: {e:#}");
                true
            }
        };
        Ok(Box::new(Recording {
            id: self.id.clone(),
            api: self.api.clone(),
            usage: self.usage.clone(),
            language: base_lang(&opts.language),
            pcm: vec![],
            over,
        }))
    }
}

/// One command: the audio is collected and sent in one request when it ends.
struct Recording {
    id: String,
    api: Arc<Api>,
    usage: Arc<Meter>,
    language: String,
    pcm: Vec<u8>,
    /// The monthly limit was reached when the command started.
    over: bool,
}

#[async_trait]
impl SttSession for Recording {
    async fn push(&mut self, pcm: &[u8]) -> Result<()> {
        let room = MAX_STT_BYTES.saturating_sub(self.pcm.len());
        self.pcm.extend_from_slice(&pcm[..pcm.len().min(room)]);
        Ok(())
    }
    async fn finish(self: Box<Self>) -> Result<SttResult> {
        let engine = self.id.clone();
        if self.over || self.pcm.len() < MIN_STT_BYTES {
            return Ok(SttResult { engine, ..Default::default() });
        }
        let pcm = &self.pcm[..self.pcm.len() & !1];
        let v = self.api.transcribe(&self.language, pcm).await?;
        self.usage.record(0, pcm.len() as f64 / 32_000.0, false);
        Ok(SttResult { engine, ..parse_transcript(&v) })
    }
}

struct Tts {
    id: String,
    api: Arc<Api>,
    usage: Arc<Meter>,
    model: String,
    voices: Vec<VoiceRef>,
}

impl Tts {
    /// The voice id for a pipeline's voice: by id, else by name, else the account's first voice.
    fn voice_id(&self, sel: &VoiceSel) -> Option<&str> {
        let want = sel.name.as_deref().unwrap_or("");
        self.voices.iter().find(|v| v.id == want).or_else(|| self.voices.iter().find(|v| v.name == want)).or(self.voices.first()).map(|v| v.id.as_str())
    }
}

#[async_trait]
impl TtsProvider for Tts {
    fn id(&self) -> &str {
        &self.id
    }
    async fn synthesize(&self, text: &str, voice: &VoiceSel) -> Result<Audio> {
        self.usage.check()?;
        let id = self.voice_id(voice).ok_or_else(|| anyhow!("the ElevenLabs account has no voices"))?;
        let hebrew = text.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)) && self.model != HEBREW_MODEL;
        let model = if hebrew { HEBREW_MODEL } else { self.model.as_str() };
        let wav = self.api.speak(id, model, text).await?;
        self.usage.record(text.chars().count() as u64, 0.0, hebrew || model == HEBREW_MODEL);
        let (fmt, pcm) = wav_decode(&wav)?;
        Ok(Audio { fmt, pcm })
    }
}

#[cfg(test)]
mod tests;
