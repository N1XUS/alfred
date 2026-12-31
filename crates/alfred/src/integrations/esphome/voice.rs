//! ESPHome voice satellites (HA Voice PE, ESP32-S3 boxes, …): the native API
//! voice assistant messages. The device asks to start a run
//! (`VoiceAssistantRequest`), streams microphone audio over the API
//! connection (`VoiceAssistantAudio`, API_AUDIO feature; UDP audio of old
//! firmware is not supported), and gets pipeline progress as
//! `VoiceAssistantEventResponse`. TTS is offered as a URL (`tts-end`) and, for
//! devices with a speaker, also streamed over the API.
//!
//! Each satellite is an `assist_satellite.*` entity (idle / listening /
//! processing / responding) supporting `assist_satellite.announce`.

use super::proto::{self, enc, id, va_event as ev, va_feature as feat};
use super::Shared;
use crate::ai::Caller;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE};
use crate::voice::pipeline::{self, PipelineEvent, RunRequest, Stage};
use crate::voice::{audio, Voice};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use prost::Message;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// `assist_satellite` supported_features: announce.
const FEATURE_ANNOUNCE: u64 = 1;
/// Bytes per streamed TTS chunk (32 ms at 16 kHz s16).
const TTS_CHUNK: usize = 1024;
/// The "listening" sound of `firmware/esphome/features/sounds.yaml` (0.4 s), with its way there and back.
const CHIME_MS: usize = 700;

pub struct Satellite {
    sh: Weak<Shared>,
    pub entity_id: String,
    pub flags: u32,
    run: Mutex<Option<Run>>,
    announce: Mutex<Option<oneshot::Sender<bool>>>,
}

struct Run {
    audio: Option<mpsc::Sender<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Map a pipeline event to an ESPHome event (type + string data).
pub fn map_event(e: &PipelineEvent, base_url: &str) -> Option<(i32, Vec<(String, String)>)> {
    let s = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    let d = &e.data;
    Some(match e.kind.as_str() {
        "run-start" => (ev::RUN_START, vec![]),
        "run-end" => (ev::RUN_END, vec![]),
        "wake_word-start" => (ev::WAKE_WORD_START, vec![]),
        "wake_word-end" => (ev::WAKE_WORD_END, vec![]),
        "stt-start" => (ev::STT_START, vec![]),
        "stt-vad-start" => (ev::STT_VAD_START, vec![]),
        "stt-vad-end" => (ev::STT_VAD_END, vec![]),
        "stt-end" => (ev::STT_END, vec![("text".into(), s(&d["stt_output"]["text"]))]),
        "intent-start" => (ev::INTENT_START, vec![]),
        "intent-end" => {
            (ev::INTENT_END, vec![("conversation_id".into(), s(&d["intent_output"]["conversation_id"])), ("continue_conversation".into(), "0".into())])
        }
        "tts-start" => (ev::TTS_START, vec![("text".into(), s(&d["tts_input"]))]),
        "tts-end" => (ev::TTS_END, vec![("url".into(), format!("{base_url}{}", s(&d["tts_output"]["url"])))]),
        "error" => (ev::ERROR, vec![("code".into(), s(&d["code"])), ("message".into(), s(&d["message"]))]),
        _ => return None,
    })
}

fn event_msg(t: i32, data: Vec<(String, String)>) -> Vec<u8> {
    enc(&proto::VoiceAssistantEventResponse {
        event_type: t,
        data: data.into_iter().map(|(name, value)| proto::VoiceAssistantEventData { name, value }).collect(),
    })
}

impl Satellite {
    fn state(&self, hub: &Arc<Hub>, st: &str) {
        let mut a = hub.states.get(&self.entity_id).map(|s| s.attributes).unwrap_or_default();
        a.insert("supported_features".into(), json!(if self.flags & feat::ANNOUNCE != 0 { FEATURE_ANNOUNCE } else { 0 }));
        hub.set_state(&self.entity_id, st, a, Context::new());
    }

    fn shared(&self) -> Result<Arc<Shared>> {
        self.sh.upgrade().ok_or_else(|| anyhow!("ESPHome device not loaded"))
    }

    fn base_url(&self, sh: &Shared) -> String {
        Voice::get(&sh.hub).base_url(sh.cfg.host.parse().ok())
    }

    /// Device asked to start (or stop) a run.
    async fn request(self: &Arc<Self>, r: proto::VoiceAssistantRequest) -> Result<()> {
        let sh = self.shared()?;
        if !r.start {
            // Stop: end the audio; a run still waiting for the wake word is cancelled.
            let mut g = self.run.lock();
            if let Some(run) = g.as_mut() {
                run.audio = None;
            }
            return Ok(());
        }
        *self.run.lock() = None;
        let voice = Voice::get(&sh.hub);
        let pipeline = match voice.pipeline(None) {
            Ok(p) => p,
            Err(e) => {
                sh.send(id::VOICE_ASSISTANT_RESPONSE, &enc(&proto::VoiceAssistantResponse { port: 0, error: true })).await?;
                bail!("{e:#}");
            }
        };
        sh.send(id::VOICE_ASSISTANT_RESPONSE, &enc(&proto::VoiceAssistantResponse { port: 0, error: false })).await?;
        let wake = r.flags & proto::VA_REQUEST_USE_WAKE_WORD != 0;
        let (atx, arx) = mpsc::channel(1024);
        let req = RunRequest {
            pipeline,
            start: if wake { Stage::WakeWord } else { Stage::Stt },
            end: Stage::Tts,
            text: None,
            conversation_id: Some(r.conversation_id).filter(|c| !c.is_empty()),
            // Satellites have no user: `restricted`, scoped to their own area (design Q4, provisional).
            caller: Caller::user(crate::auth::Principal::satellite(&sh.hub, &self.entity_id, sh.hub.registry.entity_area(&self.entity_id))),
            audio: Some(arx),
            sample_rate: 16000,
            vad: true,
            chime_ms: if sh.sounds.load(Ordering::Relaxed) { CHIME_MS } else { 0 },
            max_gain_db: r.audio_settings.as_ref().map_or(0.0, |a| a.auto_gain as f32),
            run_start_extra: Default::default(),
        };
        self.state(&sh.hub, if wake { "idle" } else { "listening" });
        let me = self.clone();
        let task = tokio::spawn(async move {
            let (etx, mut erx) = mpsc::unbounded_channel();
            // Aborted with this task (satellite disconnect / new run / unload): a
            // half-heard utterance must never go on to run its intent.
            let mut runner = super::AbortOnDrop(tokio::spawn(async move {
                pipeline::run(voice, req, etx).await;
            }));
            let mut stream_token: Option<String> = None;
            while let Some(e) = erx.recv().await {
                if let Err(err) = me.forward(&e, &mut stream_token).await {
                    tracing::debug!("esphome satellite {}: {err:#}", me.entity_id);
                    break;
                }
            }
            let _ = (&mut runner.0).await;
            if let Ok(sh) = me.shared() {
                me.state(&sh.hub, "idle");
            }
        });
        *self.run.lock() = Some(Run { audio: Some(atx), task });
        Ok(())
    }

    async fn forward(&self, e: &PipelineEvent, stream_token: &mut Option<String>) -> Result<()> {
        let sh = self.shared()?;
        match e.kind.as_str() {
            "wake_word-end" => self.state(&sh.hub, "listening"),
            "stt-vad-end" | "stt-end" => {
                self.state(&sh.hub, "processing");
                // Audio after the end of speech is not needed.
                if let Some(r) = self.run.lock().as_mut() {
                    r.audio = None;
                }
            }
            "tts-start" => self.state(&sh.hub, "responding"),
            "tts-end" if self.flags & feat::SPEAKER != 0 && self.flags & feat::API_AUDIO != 0 => {
                *stream_token = e.data["tts_output"]["media_id"].as_str().map(str::to_owned);
            }
            _ => {}
        }
        if e.kind == "run-end" {
            if let Some(key) = stream_token.take() {
                if let Err(err) = self.stream_tts(&sh, &key).await {
                    tracing::warn!("esphome satellite {}: TTS stream failed: {err:#}", self.entity_id);
                }
            }
        }
        let panel = sh.panel.lock().clone();
        match (panel, e.kind.as_str()) {
            (Some(p), "run-start") => p.listen(&sh.hub),
            (Some(p), "intent-end") => p.result(&sh, &e.data["intent_output"]["response"]).await?,
            _ => {}
        }
        if let Some((t, data)) = map_event(e, &self.base_url(&sh)) {
            sh.send(id::VOICE_ASSISTANT_EVENT_RESPONSE, &event_msg(t, data)).await?;
        }
        Ok(())
    }

    /// Stream cached TTS audio (16 kHz mono s16) over the API, ~real time.
    async fn stream_tts(&self, sh: &Shared, key: &str) -> Result<()> {
        let wav = Voice::get(&sh.hub).tts_cache.read(key)?;
        let (fmt, pcm) = audio::wav_decode(&wav)?;
        let pcm = audio::s16_bytes(&audio::to_mono_s16(fmt, &pcm, 16000)?);
        sh.send(id::VOICE_ASSISTANT_EVENT_RESPONSE, &event_msg(ev::TTS_STREAM_START, vec![])).await?;
        let start = tokio::time::Instant::now();
        let mut sent = 0usize;
        for c in pcm.chunks(TTS_CHUNK) {
            sh.send(id::VOICE_ASSISTANT_AUDIO, &enc(&proto::VoiceAssistantAudio { data: c.to_vec(), end: false })).await?;
            sent += c.len();
            // Stay a little ahead of playback, never far ahead (small device buffers).
            let ahead = Duration::from_millis((sent as u64 / 32).saturating_sub(500));
            tokio::time::sleep_until(start + ahead).await;
        }
        sh.send(id::VOICE_ASSISTANT_EVENT_RESPONSE, &event_msg(ev::TTS_STREAM_END, vec![])).await?;
        Ok(())
    }

    fn audio(&self, a: proto::VoiceAssistantAudio) {
        let mut g = self.run.lock();
        let Some(r) = g.as_mut() else { return };
        if let Some(tx) = &r.audio {
            if !a.data.is_empty() && tx.try_send(a.data).is_err() {
                r.audio = None;
            }
        }
        if a.end {
            r.audio = None;
        }
    }

    /// `assist_satellite.announce`: speak `message` (or play `media_id`).
    pub async fn announce(&self, message: Option<String>, media_id: Option<String>) -> Result<()> {
        let sh = self.shared()?;
        if self.flags & feat::ANNOUNCE == 0 {
            bail!("{} does not support announcements", self.entity_id);
        }
        let voice = Voice::get(&sh.hub);
        let base = self.base_url(&sh);
        let media = match (media_id, &message) {
            (Some(m), _) => m,
            (None, Some(text)) => {
                let p = voice.pipeline(None)?;
                let engine = voice.tts_engine(&p).ok_or_else(|| anyhow!("no text-to-speech provider configured"))?;
                let out = voice.speak(&engine, &voice.tts_voice(&p, &engine), text).await?;
                format!("{base}{}", out.url)
            }
            (None, None) => bail!("message or media_id is required"),
        };
        let (tx, rx) = oneshot::channel();
        *self.announce.lock() = Some(tx);
        self.state(&sh.hub, "responding");
        sh.send(
            id::VOICE_ASSISTANT_ANNOUNCE_REQUEST,
            &enc(&proto::VoiceAssistantAnnounceRequest {
                media_id: media,
                text: message.unwrap_or_default(),
                preannounce_media_id: String::new(),
                start_conversation: false,
            }),
        )
        .await?;
        let r = tokio::time::timeout(Duration::from_secs(120), rx).await;
        self.state(&sh.hub, "idle");
        match r {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => bail!("the satellite could not play the announcement"),
            _ => bail!("no answer from the satellite"),
        }
    }
}

/// After connecting: register the satellite entity and subscribe.
pub(super) async fn on_connected(sh: &Arc<Shared>, dev: &proto::DeviceInfoResponse, device_id: Option<String>) -> Result<()> {
    let flags = dev.voice_assistant_feature_flags;
    if flags & feat::VOICE_ASSISTANT == 0 || !sh.cfg.uses.voice {
        *sh.satellite.lock() = None;
        if let Some(d) = device_id.filter(|_| !sh.cfg.uses.voice) {
            super::setup::drop_entities(&sh.hub, &d, |id| !id.starts_with("assist_satellite."));
        }
        return Ok(());
    }
    if flags & feat::API_AUDIO == 0 {
        tracing::warn!("esphome {}: voice assistant needs API audio (ESPHome 2024.4+); UDP audio is not supported", sh.cfg.host);
        return Ok(());
    }
    let hub = &sh.hub;
    let mac = if dev.mac_address.is_empty() { format!("{}:{}", sh.cfg.host, sh.cfg.port) } else { dev.mac_address.to_lowercase() };
    let name = sh.cfg.name.clone().or_else(|| Some(dev.friendly_name.clone()).filter(|s| !s.is_empty())).unwrap_or_else(|| dev.name.clone());
    let sat_id = format!("{mac}-assist_satellite");
    let existing = sh.satellite.lock().clone();
    let sat = match existing {
        Some(s) if s.flags == flags => s,
        _ => {
            let owner: Arc<dyn EntityOwner> = Arc::new(SatelliteOwner(Arc::downgrade(sh)));
            let entity_id =
                hub.register_entity("esphome", Some(&sat_id), "assist_satellite", &format!("{name} Assist satellite"), device_id, None, Some(owner));
            let s = Arc::new(Satellite { sh: Arc::downgrade(sh), entity_id, flags, run: Mutex::new(None), announce: Mutex::new(None) });
            *sh.satellite.lock() = Some(s.clone());
            s
        }
    };
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(format!("{name} Assist satellite")));
    a.insert("icon".into(), json!("account-voice"));
    hub.set_state(&sat.entity_id, "idle", a, Context::new());
    sat.state(hub, "idle");
    sh.send(id::SUBSCRIBE_VOICE_ASSISTANT_REQUEST, &enc(&proto::SubscribeVoiceAssistantRequest { subscribe: true, flags: proto::VA_SUBSCRIBE_API_AUDIO })).await
}

pub(super) fn on_disconnected(sh: &Shared) {
    let sat = sh.satellite.lock().clone();
    if let Some(s) = sat {
        *s.run.lock() = None;
        if let Some(st) = sh.hub.states.get(&s.entity_id) {
            sh.hub.set_state(&s.entity_id, STATE_UNAVAILABLE, st.attributes, Context::new());
        }
    }
}

/// Voice assistant message from the device. Returns false if `ty` is not one.
pub(super) async fn handle(sh: &Arc<Shared>, ty: u16, data: &[u8]) -> bool {
    let sat = sh.satellite.lock().clone();
    let Some(sat) = sat else { return matches!(ty, id::VOICE_ASSISTANT_REQUEST | id::VOICE_ASSISTANT_AUDIO | id::VOICE_ASSISTANT_ANNOUNCE_FINISHED) };
    match ty {
        id::VOICE_ASSISTANT_REQUEST => {
            if let Ok(r) = proto::VoiceAssistantRequest::decode(data) {
                if let Err(e) = sat.request(r).await {
                    tracing::warn!("esphome satellite {}: {e:#}", sat.entity_id);
                }
            }
        }
        id::VOICE_ASSISTANT_AUDIO => {
            if let Ok(a) = proto::VoiceAssistantAudio::decode(data) {
                sat.audio(a);
            }
        }
        id::VOICE_ASSISTANT_ANNOUNCE_FINISHED => {
            let ok = proto::VoiceAssistantAnnounceFinished::decode(data).map(|f| f.success).unwrap_or(false);
            if let Some(tx) = sat.announce.lock().take() {
                let _ = tx.send(ok);
            }
        }
        _ => return false,
    }
    true
}

struct SatelliteOwner(Weak<Shared>);

#[async_trait]
impl EntityOwner for SatelliteOwner {
    fn owner_name(&self) -> String {
        self.0.upgrade().map(|s| format!("esphome-satellite:{}", s.cfg.host)).unwrap_or_else(|| "esphome-satellite".into())
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let sh = self.0.upgrade().ok_or_else(|| anyhow!("ESPHome integration not loaded"))?;
        let sat = sh.satellite.lock().clone().ok_or_else(|| anyhow!("satellite not connected"))?;
        match call.service.as_str() {
            "announce" => {
                let s = |k: &str| call.data.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
                sat.announce(s("message"), s("media_id")).await?;
                Ok(Value::Null)
            }
            other => bail!("assist_satellite.{other} is not supported"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_events() {
        let e = |k: &str, d: Value| PipelineEvent { kind: k.into(), data: d, timestamp: String::new() };
        assert_eq!(map_event(&e("stt-end", json!({"stt_output": {"text": "hi"}})), ""), Some((ev::STT_END, vec![("text".into(), "hi".into())])));
        assert_eq!(
            map_event(&e("tts-end", json!({"tts_output": {"url": "/api/tts_proxy/x.wav"}})), "http://10.0.0.2:8123").unwrap().1[0].1,
            "http://10.0.0.2:8123/api/tts_proxy/x.wav"
        );
        assert_eq!(map_event(&e("error", json!({"code": "c", "message": "m"})), "").unwrap().0, ev::ERROR);
        assert!(map_event(&e("other", Value::Null), "").is_none());
    }
}
