//! Speech-to-text provider abstraction. Pipelines reference providers by id
//! (the `stt.*` entity id) and may chain several: the next one is tried when
//! the previous returns no match or a low confidence.
//!
//! Adapters: [`WyomingStt`] covers any Wyoming ASR service — open vocabulary
//! (faster-whisper) or closed vocabulary (wyoming-vosk with the hub-generated
//! sentence file, see `grammar.rs`).

use super::audio::VadEvent;
use super::wyoming::{self, AudioFmt, Event};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::json;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, Default)]
pub struct SttOptions {
    pub language: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct SttResult {
    pub text: String,
    /// 0..1 when the service reports one.
    pub confidence: Option<f32>,
    pub engine: String,
}

impl SttResult {
    pub fn is_no_match(&self) -> bool {
        self.text.trim().is_empty()
    }
}

#[async_trait]
pub trait SttProvider: Send + Sync {
    fn id(&self) -> &str;
    /// Sentence-restricted recogniser: its transcripts map straight to intents.
    fn closed_vocabulary(&self) -> bool;
    /// Open a streaming session. Server-side VAD events (if any) go to `vad`.
    async fn start(&self, opts: &SttOptions, vad: mpsc::UnboundedSender<VadEvent>) -> Result<Box<dyn SttSession>>;
}

#[async_trait]
pub trait SttSession: Send {
    /// 16 kHz mono s16le audio.
    async fn push(&mut self, pcm: &[u8]) -> Result<()>;
    async fn finish(self: Box<Self>) -> Result<SttResult>;
}

/// Run a whole buffer through a provider (fallback chain, benchmarks).
pub async fn transcribe_all(p: &dyn SttProvider, opts: &SttOptions, pcm: &[u8]) -> Result<SttResult> {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut s = p.start(opts, tx).await?;
    for c in pcm.chunks(3200) {
        s.push(c).await?;
    }
    s.finish().await
}

// ---------------------------------------------------------------- wyoming

pub struct WyomingStt {
    pub id: String,
    pub host: String,
    pub port: u16,
    /// ASR model name to request (None: the service default).
    pub model: Option<String>,
    pub closed: bool,
}

#[async_trait]
impl SttProvider for WyomingStt {
    fn id(&self) -> &str {
        &self.id
    }
    fn closed_vocabulary(&self) -> bool {
        self.closed
    }
    async fn start(&self, opts: &SttOptions, vad: mpsc::UnboundedSender<VadEvent>) -> Result<Box<dyn SttSession>> {
        let (mut r, mut w) = wyoming::connect(&self.host, self.port).await?;
        let mut d = json!({});
        if !opts.language.is_empty() {
            d["language"] = json!(opts.language);
        }
        if let Some(m) = &self.model {
            d["name"] = json!(m);
        }
        wyoming::write_event(&mut w, &Event::new("transcribe", d)).await?;
        wyoming::write_event(&mut w, &wyoming::audio_start(AudioFmt::STT)).await?;
        let (done_tx, done_rx) = oneshot::channel::<Result<(String, Option<f32>)>>();
        let reader = tokio::spawn(async move {
            let res = async {
                loop {
                    // The session may stream for a while before audio-stop.
                    let e = wyoming::recv(&mut r, Duration::from_secs(120)).await?;
                    match e.kind.as_str() {
                        "voice-started" => {
                            let _ = vad.send(VadEvent::SpeechStart);
                        }
                        "voice-stopped" => {
                            let _ = vad.send(VadEvent::SpeechEnd);
                        }
                        "transcript" => {
                            let conf = e.data.get("confidence").and_then(serde_json::Value::as_f64).map(|c| c as f32);
                            return Ok((e.str("text").unwrap_or("").trim().to_owned(), conf));
                        }
                        "error" => return Err(anyhow!("STT service error: {}", e.str("text").unwrap_or("unknown"))),
                        _ => {}
                    }
                }
            }
            .await;
            let _ = done_tx.send(res);
        });
        Ok(Box::new(WyomingSession { w, done: done_rx, reader, ms: 0, engine: self.id.clone() }))
    }
}

struct WyomingSession {
    w: wyoming::Writer,
    done: oneshot::Receiver<Result<(String, Option<f32>)>>,
    reader: tokio::task::JoinHandle<()>,
    ms: u64,
    engine: String,
}

impl Drop for WyomingSession {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

#[async_trait]
impl SttSession for WyomingSession {
    async fn push(&mut self, pcm: &[u8]) -> Result<()> {
        wyoming::write_event(&mut self.w, &wyoming::audio_chunk(AudioFmt::STT, self.ms, pcm.to_vec())).await?;
        self.ms += pcm.len() as u64 / 32;
        Ok(())
    }
    async fn finish(mut self: Box<Self>) -> Result<SttResult> {
        wyoming::write_event(&mut self.w, &wyoming::audio_stop(self.ms)).await?;
        let rx = std::mem::replace(&mut self.done, oneshot::channel().1);
        let (text, confidence) = tokio::time::timeout(Duration::from_secs(60), rx)
            .await
            .map_err(|_| anyhow!("STT service did not return a transcript"))?
            .map_err(|_| anyhow!("STT connection lost"))??;
        Ok(SttResult { text, confidence, engine: self.engine.clone() })
    }
}
