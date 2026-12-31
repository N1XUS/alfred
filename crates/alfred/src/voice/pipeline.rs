//! Pipeline runner. Stages: wake_word → stt → intent → tts; a run covers a
//! contiguous range of them and reports progress as HA assist_pipeline style
//! events (`run-start`, `stt-vad-start`, `intent-end`, …, `run-end`).

use super::audio::{self, AutoGain, EnergyVad, VadEvent};
use super::stt::{SttOptions, SttResult};
use super::wyoming::{self, AudioFmt, Event};
use super::{Pipeline, TtsOutput, Voice};
use crate::ai::Caller;
use crate::i18n::Msg;
use crate::intents::Outcome;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    WakeWord,
    Stt,
    Intent,
    Tts,
}

impl Stage {
    pub fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "wake_word" => Stage::WakeWord,
            "stt" => Stage::Stt,
            "intent" => Stage::Intent,
            "tts" => Stage::Tts,
            _ => return None,
        })
    }
}

/// End of speech after this much silence (hub VAD).
pub const SILENCE_SECS: f64 = 0.8;
/// Longest utterance with VAD on.
pub const MAX_SPEECH: Duration = Duration::from_secs(15);
/// Longest utterance without VAD (push-to-talk).
pub const MAX_PTT: Duration = Duration::from_secs(30);
/// Audio kept for the STT fallback chain (60 s at 16 kHz s16).
const MAX_BUFFER: usize = 60 * 32000;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PipelineEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Value,
    pub timestamp: String,
}

pub struct RunRequest {
    pub pipeline: Pipeline,
    pub start: Stage,
    pub end: Stage,
    /// Input of the intent (or tts) stage when the run starts there.
    pub text: Option<String>,
    pub conversation_id: Option<String>,
    pub caller: Caller,
    /// s16le mono audio at `sample_rate` (wake_word / stt starts).
    pub audio: Option<mpsc::Receiver<Vec<u8>>>,
    pub sample_rate: u32,
    /// Hub energy VAD ends the utterance (off: the audio stream's end does).
    pub vad: bool,
    /// The device's own "listening" sound is in this much of the start: recorded, but not taken for speech.
    pub chime_ms: usize,
    /// Raise quiet speech for the recogniser by up to this many dB (0 = as it is).
    pub max_gain_db: f32,
    /// Merged into `run-start` data (e.g. the binary handler id).
    pub run_start_extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunOutcome {
    pub stt: Option<SttResult>,
    pub reply: Option<String>,
    pub conversation_id: Option<String>,
    pub tts: Option<TtsOutput>,
    pub error: Option<(String, String)>,
}

struct Emitter(mpsc::UnboundedSender<PipelineEvent>);

impl Emitter {
    fn emit(&self, kind: &str, data: Value) {
        let _ = self.0.send(PipelineEvent { kind: kind.into(), data, timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true) });
    }
}

/// Error code, English message, and the message key when the text is a hub message.
struct Fail(String, String, Option<Msg>);

fn fail(code: &str, msg: impl std::fmt::Display) -> Fail {
    Fail(code.into(), msg.to_string(), None)
}

/// [`fail`] with a translatable message (`voice.run.*`).
fn fail_msg(code: &str, m: Msg) -> Fail {
    Fail(code.into(), m.en(), Some(m))
}

/// Run a pipeline; events go to `events` (ends with `run-end`).
pub async fn run(voice: Arc<Voice>, mut req: RunRequest, events: mpsc::UnboundedSender<PipelineEvent>) -> RunOutcome {
    let em = Emitter(events);
    let mut out = RunOutcome { conversation_id: req.conversation_id.clone(), ..Default::default() };
    let mut start = json!({ "pipeline": req.pipeline.id, "language": req.pipeline.language, "conversation_id": req.conversation_id });
    if let Some(o) = start.as_object_mut() {
        o.extend(std::mem::take(&mut req.run_start_extra));
    }
    em.emit("run-start", start);
    if let Err(Fail(code, message, msg)) = stages(&voice, &mut req, &em, &mut out).await {
        if code == "stt-no-text-recognized" {
            tracing::debug!("voice pipeline error {code}: {message}");
        } else {
            tracing::warn!("voice pipeline error {code}: {message}");
        }
        let mut data = json!({ "code": code, "message": message });
        if let Some(m) = msg {
            data["i18n"] = crate::i18n::fields(&[("message", &m)]);
        }
        em.emit("error", data);
        out.error = Some((code, message));
    }
    em.emit("run-end", Value::Null);
    out
}

async fn stages(voice: &Arc<Voice>, req: &mut RunRequest, em: &Emitter, out: &mut RunOutcome) -> Result<(), Fail> {
    if req.end < req.start {
        return Err(fail_msg("invalid-stages", Msg::new("voice.run.invalid_stages")));
    }
    let p = req.pipeline.clone();
    let mut text = req.text.clone().unwrap_or_default();
    let mut closed = false;
    if req.start <= Stage::Stt {
        let mut audio = req.audio.take().ok_or_else(|| fail_msg("no-audio", Msg::new("voice.run.no_audio")))?;
        let rate = req.sample_rate.max(8000);
        if req.start == Stage::WakeWord {
            wake_word(voice, &p, &mut audio, rate, em).await?;
        }
        let r = stt(voice, &p, &mut audio, rate, (req.vad, req.chime_ms, req.max_gain_db), em).await?;
        text = r.text.clone();
        closed = voice.provider(&r.engine).is_some_and(|x| x.closed_vocabulary);
        out.stt = Some(r);
        if req.end == Stage::Stt {
            return Ok(());
        }
    }
    if req.start <= Stage::Intent {
        if text.trim().is_empty() {
            return Err(fail_msg("intent-failed", Msg::new("voice.run.no_text")));
        }
        let offline = closed || p.conversation_engine == super::AGENT_INTENTS;
        let engine = if offline { super::AGENT_INTENTS } else { p.conversation_engine.as_str() };
        em.emit("intent-start", json!({ "engine": engine, "language": p.language, "intent_input": text, "conversation_id": out.conversation_id }));
        let r = voice
            .converse(&text, out.conversation_id.clone(), req.caller.clone().with_language(Some(req.pipeline.language.clone())), offline)
            .await
            .map_err(|e| fail("intent-failed", format!("{e:#}")))?;
        let (outcome, entities) = &r.outcome;
        let (kind, data) = match outcome {
            Outcome::Done => {
                let success: Vec<Value> = entities.iter().map(|e| json!({ "type": "entity", "id": e })).collect();
                ("action_done", json!({ "targets": [], "success": success, "failed": [] }))
            }
            Outcome::Answer => ("query_answer", json!({})),
            Outcome::Unknown => ("error", json!({ "code": "no_intent_match" })),
            Outcome::Failed => ("error", json!({ "code": "failed_to_handle" })),
        };
        em.emit(
            "intent-end",
            json!({ "intent_output": {
                "response": { "speech": { "plain": { "speech": r.reply, "extra_data": null } }, "language": p.language, "response_type": kind, "data": data },
                "conversation_id": r.conversation_id,
                "continue_conversation": false,
            }, "processed_locally": r.local, "sent_to": r.sent_to, "i18n": r.i18n }),
        );
        out.conversation_id = Some(r.conversation_id.clone());
        out.reply = Some(r.reply.clone());
        text = r.reply;
        if req.end == Stage::Intent {
            return Ok(());
        }
    }
    // tts
    if text.trim().is_empty() {
        return Err(fail_msg("tts-failed", Msg::new("voice.run.nothing_to_say")));
    }
    let Some(engine) = voice.tts_engine(&p) else {
        // Spoken replies are optional: without a voice the text reply is the result.
        return if out.reply.is_some() { Ok(()) } else { Err(fail_msg("tts-not-supported", Msg::new("voice.run.no_tts"))) };
    };
    let sel = voice.tts_voice(&p, &engine);
    em.emit("tts-start", json!({ "engine": engine, "language": p.language, "voice": sel.name, "tts_input": text }));
    let o = voice.speak(&engine, &sel, &text).await.map_err(|e| fail("tts-failed", format!("{e:#}")))?;
    em.emit("tts-end", json!({ "tts_output": o }));
    out.tts = Some(o);
    Ok(())
}

fn to16k(chunk: &[u8], rate: u32) -> Vec<u8> {
    if rate == 16000 {
        return chunk.to_vec();
    }
    audio::s16_bytes(&audio::resample(&audio::s16_samples(chunk), rate, 16000))
}

async fn wake_word(voice: &Arc<Voice>, p: &Pipeline, audio: &mut mpsc::Receiver<Vec<u8>>, rate: u32, em: &Emitter) -> Result<(), Fail> {
    let engine = voice.wake_engine(p).ok_or_else(|| fail_msg("wake-provider-missing", Msg::new("voice.run.no_wake")))?;
    let prov = voice.provider(&engine).ok_or_else(|| fail_msg("wake-provider-missing", Msg::new("voice.run.wake_not_found").p("engine", engine.clone())))?;
    let name = p.wake_word_id.clone().or_else(|| prov.models.first().map(|m| m.name.clone()));
    em.emit(
        "wake_word-start",
        json!({ "engine": engine, "metadata": { "format": "wav", "codec": "pcm", "bit_rate": 16, "sample_rate": 16000, "channel": 1 }, "wake_word_id": name }),
    );
    let (mut r, mut w) = wyoming::connect(&prov.host, prov.port).await.map_err(|e| fail("wake-stream-failed", format!("{e:#}")))?;
    let names: Vec<String> = name.clone().into_iter().collect();
    let io = |e: anyhow::Error| fail("wake-stream-failed", format!("{e:#}"));
    wyoming::write_event(&mut w, &Event::new("detect", json!({ "names": names }))).await.map_err(io)?;
    wyoming::write_event(&mut w, &wyoming::audio_start(AudioFmt::STT)).await.map_err(io)?;
    let (tx, mut det) = mpsc::unbounded_channel::<Event>();
    let reader = tokio::spawn(async move {
        while let Ok(Some(e)) = wyoming::read_event(&mut r).await {
            if tx.send(e).is_err() {
                break;
            }
        }
    });
    let _abort = AbortOnDrop(reader);
    let mut ms = 0u64;
    loop {
        tokio::select! {
            c = audio.recv() => {
                let Some(c) = c else {
                    // Audio ended: let the service finish what it has.
                    wyoming::write_event(&mut w, &wyoming::audio_stop(ms)).await.map_err(io)?;
                    let until = Instant::now() + Duration::from_secs(3);
                    while let Ok(Some(e)) = tokio::time::timeout_at(until, det.recv()).await {
                        if e.kind == "detection" {
                            em.emit("wake_word-end", json!({ "wake_word_output": { "wake_word_id": e.str("name").or(name.as_deref()), "timestamp": e.u64("timestamp").unwrap_or(ms) } }));
                            return Ok(());
                        }
                        if e.kind == "not-detected" {
                            break;
                        }
                    }
                    return Err(fail_msg("wake-word-timeout", Msg::new("voice.run.wake_audio_ended")));
                };
                let c = to16k(&c, rate);
                ms += c.len() as u64 / 32;
                wyoming::write_event(&mut w, &wyoming::audio_chunk(AudioFmt::STT, ms, c)).await.map_err(io)?;
            }
            e = det.recv() => match e {
                Some(e) if e.kind == "detection" => {
                    em.emit("wake_word-end", json!({ "wake_word_output": { "wake_word_id": e.str("name").or(name.as_deref()), "timestamp": e.u64("timestamp").unwrap_or(ms) } }));
                    return Ok(());
                }
                Some(e) if e.kind == "not-detected" => return Err(fail_msg("wake-word-timeout", Msg::new("voice.run.wake_not_detected"))),
                Some(_) => {}
                None => return Err(fail_msg("wake-stream-failed", Msg::new("voice.run.wake_closed"))),
            }
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn stt(
    voice: &Arc<Voice>,
    p: &Pipeline,
    audio: &mut mpsc::Receiver<Vec<u8>>,
    rate: u32,
    (use_vad, chime_ms, max_gain_db): (bool, usize, f32),
    em: &Emitter,
) -> Result<SttResult, Fail> {
    let chain = voice.stt_chain(p);
    let first_id = chain.first().cloned().ok_or_else(|| fail_msg("stt-provider-missing", Msg::new("voice.run.no_stt")))?;
    let first = voice.stt(&first_id).map_err(|e| fail("stt-provider-missing", format!("{e:#}")))?;
    let opts = SttOptions { language: p.language.clone() };
    em.emit("stt-start", json!({ "engine": first_id, "chain": chain, "metadata": { "language": p.language, "format": "wav", "codec": "pcm", "bit_rate": 16, "sample_rate": 16000, "channel": 1 } }));
    let (vtx, mut vrx) = mpsc::unbounded_channel();
    let mut session = first.start(&opts, vtx).await.map_err(|e| fail("stt-stream-failed", format!("{e:#}")))?;
    let mut hub_vad = EnergyVad::new(16000, SILENCE_SECS);
    let mut gain = AutoGain::new(max_gain_db);
    let mut buf: Vec<u8> = Vec::new();
    let (mut server_vad, mut vad_open, mut started) = (false, true, false);
    let max = if use_vad { MAX_SPEECH } else { MAX_PTT };
    // Waiting for speech gets a little extra time on top of the utterance cap.
    let deadline = Instant::now() + max + Duration::from_secs(5);
    let mut speech_deadline: Option<Instant> = None;
    loop {
        let until = speech_deadline.unwrap_or(deadline).min(deadline);
        tokio::select! {
            c = audio.recv() => {
                let Some(c) = c else { break };
                // The end of speech is found in the sound as it came: raised noise would hide it.
                let raw = to16k(&c, rate);
                let c = gain.as_mut().map_or_else(|| raw.clone(), |g| g.apply(&raw));
                if buf.len() + c.len() <= MAX_BUFFER {
                    buf.extend_from_slice(&c);
                }
                session.push(&c).await.map_err(|e| fail("stt-stream-failed", format!("{e:#}")))?;
                if use_vad && !server_vad && buf.len() / 32 > chime_ms {
                    let mut end = false;
                    for ev in hub_vad.push(&raw) {
                        match ev {
                            VadEvent::SpeechStart if !started => {
                                started = true;
                                speech_deadline = Some(Instant::now() + max);
                                em.emit("stt-vad-start", json!({ "timestamp": buf.len() / 32 }));
                            }
                            VadEvent::SpeechEnd => end = true,
                            _ => {}
                        }
                    }
                    if end {
                        em.emit("stt-vad-end", json!({ "timestamp": buf.len() / 32 }));
                        break;
                    }
                }
            }
            v = vrx.recv(), if vad_open => match v {
                Some(VadEvent::SpeechStart) => {
                    server_vad = true;
                    if !started {
                        started = true;
                        speech_deadline = Some(Instant::now() + max);
                        em.emit("stt-vad-start", json!({ "timestamp": buf.len() / 32, "source": "service" }));
                    }
                }
                Some(VadEvent::SpeechEnd) => {
                    em.emit("stt-vad-end", json!({ "timestamp": buf.len() / 32, "source": "service" }));
                    break;
                }
                None => vad_open = false,
            },
            _ = tokio::time::sleep_until(until) => {
                if started {
                    em.emit("stt-vad-end", json!({ "timestamp": buf.len() / 32, "reason": "max_duration" }));
                }
                break;
            }
        }
    }
    let mut best = session.finish().await.map_err(|e| fail("stt-stream-failed", format!("{e:#}")))?;
    let weak = |r: &SttResult| r.is_no_match() || (p.stt_min_confidence > 0.0 && r.confidence.is_some_and(|c| c < p.stt_min_confidence));
    for next in chain.iter().skip(1) {
        if !weak(&best) {
            break;
        }
        let Ok(prov) = voice.stt(next) else { continue };
        tracing::debug!("voice: {} gave {:?}, trying {next}", best.engine, best.text);
        match super::stt::transcribe_all(prov.as_ref(), &opts, &buf).await {
            Ok(r) if !r.is_no_match() => best = r,
            Ok(_) => {}
            Err(e) => tracing::warn!("voice: fallback STT {next} failed: {e:#}"),
        }
    }
    em.emit("stt-end", json!({ "stt_output": { "text": best.text, "engine": best.engine, "confidence": best.confidence } }));
    if best.is_no_match() {
        return Err(fail_msg("stt-no-text-recognized", Msg::new("voice.run.no_speech")));
    }
    Ok(best)
}
