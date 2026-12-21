//! Voice assistant: pipelines (wake word → STT → conversation → TTS) over
//! external speech services (Wyoming protocol) or the built-in command
//! recogniser, which runs in its own process ([`engine`]). The hub itself
//! orchestrates, runs a cheap energy VAD, caches TTS audio and generates the
//! closed-vocabulary sentence file for a local wyoming-vosk.
//!
//! One [`Voice`] per hub ([`Voice::get`]); integrations register providers
//! into it, the API / WebSocket / ESPHome satellites run pipelines through it.

pub mod audio;
pub mod bench;
pub mod cli;
pub mod engine;
pub mod grammar;
pub mod pipeline;
pub mod recommend;
pub mod spoken;
pub mod stt;
pub mod tts;
pub mod ws;
pub mod wyoming;

#[cfg(test)]
mod tests;

use crate::ai::{Assistant, Caller, Reply};
use crate::core::{split_entity_id, Hub, ServiceCall, Target};
use anyhow::{anyhow, bail, Result};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};
use std::time::Duration;
use stt::{SttProvider, WyomingStt};
use tts::{TtsCache, TtsProvider, WyomingTts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Stt,
    Tts,
    WakeWord,
}

impl ProviderKind {
    pub fn domain(self) -> &'static str {
        match self {
            ProviderKind::Stt => "stt",
            ProviderKind::Tts => "tts",
            ProviderKind::WakeWord => "wake_word",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelInfo {
    pub name: String,
    pub languages: Vec<String>,
    pub phrase: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VoiceInfo {
    pub name: String,
    pub languages: Vec<String>,
    pub speakers: Vec<String>,
}

/// A speech service the hub can use (one per Wyoming program + kind).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Provider {
    pub entity_id: String,
    pub kind: ProviderKind,
    pub name: String,
    pub program: String,
    pub host: String,
    pub port: u16,
    pub entry_id: String,
    pub available: bool,
    /// Sentence-restricted STT (wyoming-vosk): transcripts go straight to intents.
    pub closed_vocabulary: bool,
    pub languages: Vec<String>,
    pub models: Vec<ModelInfo>,
    pub voices: Vec<VoiceInfo>,
    /// Setup instance that registered it (a stale unload must not remove a reload's providers).
    #[serde(skip)]
    pub generation: u64,
}

impl Provider {
    pub fn supports(&self, lang: &str) -> bool {
        lang.is_empty() || self.languages.is_empty() || self.languages.iter().any(|l| lang_match(l, lang))
    }
}

/// `en` matches `en_US`, `en-GB`…
pub fn lang_match(a: &str, b: &str) -> bool {
    let base = |s: &str| s.split(['_', '-']).next().unwrap_or("").to_ascii_lowercase();
    a.eq_ignore_ascii_case(b) || base(a) == base(b)
}

/// Conversation agent of a pipeline.
pub const AGENT_ASSISTANT: &str = "assistant";
pub const AGENT_INTENTS: &str = "intents";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pipeline {
    pub id: String,
    pub name: String,
    pub language: String,
    /// Ordered STT fallback chain (provider entity ids); empty = auto.
    pub stt_engines: Vec<String>,
    /// Try the next STT provider below this confidence (0 = off).
    pub stt_min_confidence: f32,
    /// "assistant" (AI assistant with offline fallback) or "intents" (offline only).
    pub conversation_engine: String,
    pub tts_engine: Option<String>,
    pub tts_voice: Option<String>,
    pub tts_speaker: Option<String>,
    pub wake_word_engine: Option<String>,
    pub wake_word_id: Option<String>,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Alfred".into(),
            language: "en".into(),
            stt_engines: vec![],
            stt_min_confidence: 0.0,
            conversation_engine: AGENT_ASSISTANT.into(),
            tts_engine: None,
            tts_voice: None,
            tts_speaker: None,
            wake_word_engine: None,
            wake_word_id: None,
        }
    }
}

const K_PIPE: &str = "voice/pipelines/";
const K_PREFERRED: &str = "voice/preferred";
/// Id of the implicit pipeline used before any is saved.
pub const DEFAULT_ID: &str = "default";

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub internal_url: Option<String>,
    pub http_port: u16,
}

/// A provider the hub talks to itself instead of over Wyoming (a cloud speech service).
#[derive(Clone)]
pub enum Engine {
    Stt(Arc<dyn SttProvider>),
    Tts(Arc<dyn TtsProvider>),
}

pub struct Voice {
    hub: Weak<Hub>,
    providers: RwLock<BTreeMap<String, Provider>>,
    /// Built-in clients by provider entity id ([`Voice::register_engine`]).
    engines: RwLock<HashMap<String, Engine>>,
    assistant: RwLock<Option<Arc<Assistant>>>,
    pub tts_cache: TtsCache,
    settings: RwLock<Settings>,
    pub grammar: grammar::Grammar,
    pub engine: Arc<engine::Engine>,
}

type Instances = Vec<(Weak<Hub>, Arc<Voice>)>;
static REGISTRY: once_cell::sync::Lazy<Mutex<Instances>> = once_cell::sync::Lazy::new(|| Mutex::new(vec![]));

impl Voice {
    /// The voice manager of `hub` (created on first use).
    pub fn get(hub: &Arc<Hub>) -> Arc<Voice> {
        let mut reg = REGISTRY.lock();
        reg.retain(|(h, _)| h.strong_count() > 0);
        if let Some((_, v)) = reg.iter().find(|(h, _)| h.upgrade().is_some_and(|h| Arc::ptr_eq(&h, hub))) {
            return v.clone();
        }
        let v = Arc::new(Voice {
            hub: Arc::downgrade(hub),
            providers: RwLock::new(BTreeMap::new()),
            engines: RwLock::new(HashMap::new()),
            assistant: RwLock::new(None),
            tts_cache: TtsCache::new(hub.config_dir.join("tts_cache"), 50 * 1024 * 1024, Duration::from_secs(900)),
            settings: RwLock::new(Settings { internal_url: None, http_port: 8123 }),
            grammar: grammar::Grammar::new(hub.config_dir.join("voice").join("sentences")),
            engine: engine::Engine::new(hub),
        });
        reg.push((Arc::downgrade(hub), v.clone()));
        v
    }

    /// The voice manager if there already is one.
    pub fn existing(hub: &Hub) -> Option<Arc<Voice>> {
        REGISTRY.lock().iter().find(|(h, _)| std::ptr::eq(h.as_ptr(), hub)).map(|(_, v)| v.clone())
    }

    /// Wire the voice subsystem into a running hub: assistant, settings,
    /// `tts.speak`, grammar regeneration.
    pub fn init(hub: &Arc<Hub>, ai: Arc<Assistant>, http_port: u16, cfg: &crate::config::VoiceFileConfig) -> Arc<Voice> {
        let dir = cfg.sentences_dir.clone().map(std::path::PathBuf::from).unwrap_or_else(|| hub.config_dir.join("voice").join("sentences"));
        let old = Voice::get(hub);
        let v = Arc::new(Voice {
            hub: Arc::downgrade(hub),
            providers: RwLock::new(old.providers.read().clone()),
            engines: RwLock::new(old.engines.read().clone()),
            assistant: RwLock::new(Some(ai)),
            tts_cache: TtsCache::new(
                hub.config_dir.join("tts_cache"),
                cfg.tts_cache_mb.max(1) * 1024 * 1024,
                Duration::from_secs(cfg.tts_url_ttl_secs.clamp(30, 86400)),
            ),
            settings: RwLock::new(Settings { internal_url: cfg.internal_url.clone().filter(|u| !u.is_empty()), http_port }),
            grammar: grammar::Grammar::new(dir),
            engine: old.engine.clone(),
        });
        {
            let mut reg = REGISTRY.lock();
            reg.retain(|(h, _)| h.upgrade().is_some_and(|h| !Arc::ptr_eq(&h, hub)));
            reg.push((Arc::downgrade(hub), v.clone()));
        }
        register_services(hub);
        grammar::spawn(hub.clone());
        v
    }

    pub fn hub(&self) -> Result<Arc<Hub>> {
        self.hub.upgrade().ok_or_else(|| anyhow!("hub stopped"))
    }

    pub fn set_assistant(&self, ai: Arc<Assistant>) {
        let mut a = self.assistant.write();
        if a.is_none() {
            *a = Some(ai);
        }
    }

    pub fn assistant(&self) -> Result<Arc<Assistant>> {
        self.assistant.read().clone().ok_or_else(|| anyhow!("the assistant is not running"))
    }

    // ------------------------------------------------------------ providers

    pub fn register_provider(&self, p: Provider) {
        self.providers.write().insert(p.entity_id.clone(), p);
    }

    pub fn set_available(&self, entry_id: &str, available: bool) {
        for p in self.providers.write().values_mut().filter(|p| p.entry_id == entry_id) {
            p.available = available;
        }
    }

    /// A provider served by a client in the hub (no Wyoming host behind it).
    pub fn register_engine(&self, p: Provider, engine: Engine) {
        self.engines.write().insert(p.entity_id.clone(), engine);
        self.register_provider(p);
    }

    pub fn remove_entry(&self, entry_id: &str, generation: u64) {
        let mut ps = self.providers.write();
        let gone: Vec<String> = ps.values().filter(|p| p.entry_id == entry_id && p.generation == generation).map(|p| p.entity_id.clone()).collect();
        let mut engines = self.engines.write();
        for id in gone {
            ps.remove(&id);
            engines.remove(&id);
        }
    }

    pub fn providers(&self) -> Vec<Provider> {
        self.providers.read().values().cloned().collect()
    }

    pub fn provider(&self, entity_id: &str) -> Option<Provider> {
        self.providers.read().get(entity_id).cloned()
    }

    fn first(&self, kind: ProviderKind, lang: &str, pred: impl Fn(&Provider) -> bool) -> Option<Provider> {
        let ps = self.providers.read();
        let mut c: Vec<&Provider> = ps.values().filter(|p| p.kind == kind && pred(p)).collect();
        c.sort_by_key(|p| (!p.available, !p.supports(lang)));
        c.first().map(|p| (*p).clone())
    }

    pub fn stt(&self, entity_id: &str) -> Result<Arc<dyn SttProvider>> {
        let p = self.provider(entity_id).filter(|p| p.kind == ProviderKind::Stt).ok_or_else(|| anyhow!("speech-to-text provider {entity_id} not found"))?;
        if p.entry_id == engine::ENTRY_ID {
            return Ok(Arc::new(engine::helper::LocalStt { engine: self.engine.clone() }));
        }
        if let Some(Engine::Stt(e)) = self.engines.read().get(entity_id) {
            return Ok(e.clone());
        }
        Ok(Arc::new(WyomingStt { id: p.entity_id.clone(), host: p.host, port: p.port, model: None, closed: p.closed_vocabulary }))
    }

    pub fn tts(&self, entity_id: &str) -> Result<Arc<dyn TtsProvider>> {
        let p = self.provider(entity_id).filter(|p| p.kind == ProviderKind::Tts).ok_or_else(|| anyhow!("text-to-speech provider {entity_id} not found"))?;
        if let Some(Engine::Tts(e)) = self.engines.read().get(entity_id) {
            return Ok(e.clone());
        }
        Ok(Arc::new(WyomingTts { id: p.entity_id, host: p.host, port: p.port }))
    }

    /// STT chain of a pipeline (explicit, or auto: closed-vocabulary first, then open).
    pub fn stt_chain(&self, p: &Pipeline) -> Vec<String> {
        if !p.stt_engines.is_empty() {
            return p.stt_engines.clone();
        }
        let ps = self.providers.read();
        let mut c: Vec<&Provider> = ps.values().filter(|x| x.kind == ProviderKind::Stt && x.supports(&p.language)).collect();
        c.sort_by_key(|x| (!x.available, !x.closed_vocabulary));
        c.into_iter().map(|x| x.entity_id.clone()).collect()
    }

    pub fn tts_engine(&self, p: &Pipeline) -> Option<String> {
        p.tts_engine.clone().or_else(|| self.first(ProviderKind::Tts, &p.language, |_| true).map(|x| x.entity_id))
    }

    pub fn wake_engine(&self, p: &Pipeline) -> Option<String> {
        p.wake_word_engine.clone().or_else(|| self.first(ProviderKind::WakeWord, "", |_| true).map(|x| x.entity_id))
    }

    /// Voice of a pipeline: explicit or the provider's first voice for the language.
    pub fn tts_voice(&self, p: &Pipeline, engine: &str) -> wyoming::VoiceSel {
        let name = p.tts_voice.clone().filter(|v| !v.is_empty()).or_else(|| {
            let pr = self.provider(engine)?;
            pr.voices.iter().find(|v| v.languages.iter().any(|l| lang_match(l, &p.language))).map(|v| v.name.clone())
        });
        wyoming::VoiceSel { name, language: None, speaker: p.tts_speaker.clone().filter(|s| !s.is_empty()) }
    }

    // ------------------------------------------------------------ pipelines

    pub fn pipelines(&self) -> Vec<Pipeline> {
        let Ok(hub) = self.hub() else { return vec![] };
        let mut v: Vec<Pipeline> = hub.storage.scan::<Pipeline>(K_PIPE).map(|v| v.into_iter().map(|(_, p)| p).collect()).unwrap_or_default();
        if v.is_empty() {
            let lang = hub.core_config().language.unwrap_or_else(|| "en".into());
            v.push(Pipeline { id: DEFAULT_ID.into(), language: lang.split(['-', '_']).next().unwrap_or("en").to_owned(), ..Default::default() });
        }
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// The pipeline explicitly chosen as preferred, if any.
    pub fn saved_preferred(&self) -> Option<String> {
        self.hub().ok()?.storage.get(K_PREFERRED).ok().flatten()
    }

    pub fn preferred_id(&self) -> Option<String> {
        let hub = self.hub().ok()?;
        let pref: Option<String> = hub.storage.get(K_PREFERRED).ok().flatten();
        let all = self.pipelines();
        pref.filter(|p| all.iter().any(|x| &x.id == p)).or_else(|| all.first().map(|p| p.id.clone()))
    }

    /// Pipeline by id, or the preferred one.
    pub fn pipeline(&self, id: Option<&str>) -> Result<Pipeline> {
        let all = self.pipelines();
        let id = id.filter(|s| !s.is_empty()).map(str::to_owned).or_else(|| self.preferred_id());
        all.into_iter().find(|p| Some(&p.id) == id.as_ref()).ok_or_else(|| anyhow!("voice pipeline not found"))
    }

    pub fn save_pipeline(&self, mut p: Pipeline) -> Result<Pipeline> {
        let hub = self.hub()?;
        p.name = p.name.trim().chars().take(80).collect();
        if p.name.is_empty() {
            bail!("name is required");
        }
        p.language = p.language.trim().to_owned();
        if p.language.is_empty() || p.language.len() > 16 {
            bail!("language is required (e.g. en)");
        }
        if !matches!(p.conversation_engine.as_str(), AGENT_ASSISTANT | AGENT_INTENTS) {
            bail!("conversation_engine must be \"assistant\" or \"intents\"");
        }
        if p.stt_engines.len() > 5 {
            bail!("at most 5 STT providers in a chain");
        }
        p.stt_min_confidence = p.stt_min_confidence.clamp(0.0, 1.0);
        for e in &p.stt_engines {
            if split_entity_id(e).map(|x| x.0) != Some("stt") {
                bail!("{e} is not an stt provider");
            }
        }
        for (e, d) in [(&p.tts_engine, "tts"), (&p.wake_word_engine, "wake_word")] {
            if let Some(e) = e.as_ref().filter(|e| split_entity_id(e).map(|x| x.0) != Some(d)) {
                bail!("{e} is not a {d} provider");
            }
        }
        if p.id.is_empty() {
            p.id = ulid::Ulid::new().to_string().to_lowercase();
        }
        hub.storage.set(&format!("{K_PIPE}{}", p.id), &p)?;
        Ok(p)
    }

    pub fn delete_pipeline(&self, id: &str) -> Result<bool> {
        let hub = self.hub()?;
        let ok = hub.storage.delete(&format!("{K_PIPE}{id}"))?;
        if self.saved_preferred().as_deref() == Some(id) {
            hub.storage.delete(K_PREFERRED)?;
        }
        Ok(ok)
    }

    pub fn set_preferred(&self, id: &str) -> Result<()> {
        if !self.pipelines().iter().any(|p| p.id == id) {
            bail!("voice pipeline not found");
        }
        self.hub()?.storage.set(K_PREFERRED, &id)
    }

    // ------------------------------------------------------------ conversation

    /// Run the conversation agent for a voice turn with the AI permission gate.
    /// Closed-vocabulary transcripts (and the "intents" agent) go straight to the
    /// offline intent engine; the LLM is not involved.
    pub async fn converse(&self, text: &str, conversation_id: Option<String>, caller: Caller, offline: bool) -> Result<Reply> {
        let ai = self.assistant()?;
        let hub = self.hub()?;
        let gate = gate_for(&hub, &ai.config(), &caller);
        crate::intents::GATE
            .scope(gate, async move {
                if offline {
                    ai.converse_offline(text, conversation_id, caller).await
                } else {
                    ai.converse(text, conversation_id, caller, None).await
                }
            })
            .await
    }

    // ------------------------------------------------------------ tts

    /// Synthesize with a provider (cached) → proxy token + cache key.
    pub async fn speak(&self, engine: &str, voice: &wyoming::VoiceSel, text: &str) -> Result<TtsOutput> {
        let p = self.tts(engine)?;
        let key = tts::synthesize_cached(&self.tts_cache, p.as_ref(), text, voice).await?;
        let token = self.tts_cache.issue(&key);
        Ok(TtsOutput::new(key, token))
    }

    /// Base URL devices on the LAN can reach the hub at.
    pub fn base_url(&self, toward: Option<std::net::IpAddr>) -> String {
        let s = self.settings.read().clone();
        if let Some(u) = s.internal_url {
            return u.trim_end_matches('/').to_owned();
        }
        let ip = local_ip(toward).unwrap_or_else(|| "127.0.0.1".parse().expect("ip"));
        let host = if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
        format!("http://{host}:{}", s.http_port)
    }
}

/// Synthesized audio, reachable at `/api/tts_proxy/<token>.wav`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TtsOutput {
    pub media_id: String,
    pub token: String,
    pub url: String,
    /// Same as `url` without the leading slash (UI behind a path prefix).
    pub path: String,
    pub mime_type: String,
}

impl TtsOutput {
    pub fn new(key: String, token: String) -> Self {
        Self { media_id: key, url: format!("/api/tts_proxy/{token}.wav"), path: format!("api/tts_proxy/{token}.wav"), token, mime_type: "audio/wav".into() }
    }
}

/// The interface address used to reach `toward` (or the default route).
fn local_ip(toward: Option<std::net::IpAddr>) -> Option<std::net::IpAddr> {
    let target = toward.unwrap_or_else(|| "192.0.2.1".parse().expect("ip"));
    let bind = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let s = std::net::UdpSocket::bind(bind).ok()?;
    // Connecting a UDP socket sends nothing; it only picks the route.
    s.connect((target, 9)).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// The same checks the AI tools apply (see `ai::converse_llm`), for offline intent
/// service calls made on behalf of a chat or voice caller.
pub fn gate_for(hub: &Arc<Hub>, cfg: &crate::ai::AiConfig, caller: &Caller) -> crate::intents::Gate {
    let (allow_control, allow_sensitive, read_only) = (cfg.allow_control, cfg.allow_sensitive, caller.read_only);
    let who = caller.who.clone();
    let hub = Arc::downgrade(hub);
    Arc::new(move |domain: &str, service: &str, ids: &[String]| {
        if !allow_control || read_only {
            return Err("assistant control is disabled (Settings → AI → allow control)".into());
        }
        let Some(who) = &who else { return Err("no user for this request".into()) };
        // The user's (or satellite's) own permissions first: the same gate as the app.
        if let Some(h) = hub.upgrade() {
            who.check_call(&h, domain, service, &Target::entities(ids.iter().cloned()), &Map::new()).map_err(|d| d.0)?;
        } else if crate::ai::sensitive_service_name(domain, service) && !who.is_admin() {
            return Err(format!("{domain}.{service} requires an admin").into());
        }
        let mut doms: Vec<String> = ids.iter().filter_map(|i| split_entity_id(i).map(|d| d.0.to_owned())).collect();
        // homeassistant.* fans out: judge the real targets.
        if let Some(h) = hub.upgrade() {
            doms.extend(h.resolve_target(&Target::entities(ids.iter().cloned())).iter().filter_map(|i| split_entity_id(i).map(|d| d.0.to_owned())));
        }
        let d: Vec<&str> = doms.iter().map(String::as_str).collect();
        let declared = hub.upgrade().is_some_and(|h| crate::auth::perm::service_sensitive(&h, domain, service));
        if (crate::ai::ai_sensitive_action(domain, service, &d) || declared) && !allow_sensitive {
            return Err(crate::intents::Refusal::msg(crate::i18n::Msg::new("voice.sensitive_use_app")));
        }
        Ok(())
    })
}

fn opt_str(data: &Map<String, Value>, k: &str) -> Option<String> {
    data.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `tts.speak`: synthesize via a TTS provider and play on media players.
fn register_services(hub: &Arc<Hub>) {
    hub.register_service_access(
        crate::core::Access::Control,
        "tts",
        "speak",
        "Speak",
        "Speak a message on media players using a text-to-speech provider (Wyoming).",
        json!({
            "entity_id": { "description": "TTS provider entity (tts.*); default: the first one", "required": false },
            "media_player_entity_id": { "description": "Media player(s) to play on", "required": true },
            "message": { "description": "Text to speak", "required": true },
            "language": { "description": "Language (e.g. en)", "required": false },
            "cache": { "description": "Reuse cached audio (default true)", "required": false },
            "options": { "description": "{ voice, speaker }", "required": false }
        }),
        Arc::new(|hub: Arc<Hub>, call: ServiceCall| Box::pin(async move { tts_speak(hub, call).await })),
    );
}

async fn tts_speak(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    let v = Voice::get(&hub);
    let message = opt_str(&call.data, "message").ok_or_else(|| anyhow!("message is required"))?;
    let players = crate::core::value_to_list(call.data.get("media_player_entity_id").unwrap_or(&Value::Null));
    if players.is_empty() || players.iter().any(|p| split_entity_id(p).map(|x| x.0) != Some("media_player")) {
        bail!("media_player_entity_id must name media_player entities");
    }
    let engine = call
        .entity_ids
        .iter()
        .find(|e| e.starts_with("tts."))
        .cloned()
        .or_else(|| v.first(ProviderKind::Tts, opt_str(&call.data, "language").as_deref().unwrap_or(""), |p| p.available).map(|p| p.entity_id))
        .ok_or_else(|| anyhow!("no text-to-speech provider configured (add a Wyoming TTS service)"))?;
    let opts = call.data.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut voice = wyoming::VoiceSel { name: opt_str(&opts, "voice"), language: None, speaker: opt_str(&opts, "speaker") };
    if voice.name.is_none() {
        let lang = opt_str(&call.data, "language").unwrap_or_else(|| v.pipeline(None).map(|p| p.language).unwrap_or_else(|_| "en".into()));
        voice = v.tts_voice(&Pipeline { language: lang, tts_speaker: voice.speaker.clone(), ..Default::default() }, &engine);
    }
    if call.data.get("cache").and_then(Value::as_bool) == Some(false) {
        let key = TtsCache::key(&engine, &voice, message.trim());
        if let Some(p) = v.tts_cache.get(&key) {
            let _ = std::fs::remove_file(p);
        }
    }
    let out = v.speak(&engine, &voice, &message).await?;
    let url = format!("{}{}", v.base_url(None), out.url);
    for p in &players {
        hub.call_service(
            "media_player",
            "play_media",
            Target::entities([p.clone()]),
            json!({ "media_content_id": url, "media_content_type": "music", "announce": true, "extra": { "title": message.chars().take(60).collect::<String>() } }).as_object().cloned().unwrap_or_default(),
            call.context.child(),
        )
        .await?;
    }
    Ok(json!({ "url": url, "media_id": out.media_id }))
}
