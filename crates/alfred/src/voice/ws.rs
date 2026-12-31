//! `assist_pipeline/*` commands on the main WebSocket (HA compatible).
//!
//! `assist_pipeline/run` answers with a result, then streams pipeline events
//! as `{"id", "type": "event", "event": {...}}`. Audio arrives as binary
//! frames: 1 byte handler id (from `run-start.runner_data.stt_binary_handler_id`)
//! followed by s16le mono PCM; a frame holding only the handler byte ends the audio.
//! Caps per connection: 2 concurrent runs, 64 KiB per frame, a byte budget per
//! run (60 s of audio, 5 min with a wake word stage) and an overall run timeout.

use super::pipeline::{self, RunRequest, Stage};
use super::Voice;
use crate::ai::{Assistant, Caller};
use crate::auth::Principal;
use crate::core::Hub;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub const MAX_RUNS: usize = 2;
pub const MAX_FRAME: usize = 64 * 1024;

struct Handler {
    tx: mpsc::Sender<Vec<u8>>,
    budget: usize,
}

#[derive(Default)]
pub struct WsVoice {
    handlers: HashMap<u8, Handler>,
    next: u8,
    running: Arc<AtomicUsize>,
}

pub fn is_command(ty: &str) -> bool {
    ty.starts_with("assist_pipeline/")
}

impl WsVoice {
    /// Route a binary frame to its run; unknown handlers and oversized frames are dropped.
    pub fn binary(&mut self, data: &[u8]) {
        let Some((&id, pcm)) = data.split_first() else { return };
        if pcm.is_empty() {
            self.handlers.remove(&id);
            return;
        }
        let Some(h) = self.handlers.get_mut(&id) else { return };
        if pcm.len() > MAX_FRAME || pcm.len() > h.budget || h.tx.try_send(pcm.to_vec()).is_err() {
            // Over budget / reader gone / not keeping up: end the audio stream.
            self.handlers.remove(&id);
            return;
        }
        h.budget -= pcm.len();
    }

    pub async fn command(&mut self, hub: &Arc<Hub>, ai: &Arc<Assistant>, who: &Principal, id: i64, cmd: &Value, tx: &mpsc::Sender<String>) {
        let ok = |r: Value| json!({ "id": id, "type": "result", "success": true, "result": r }).to_string();
        let err = |code: &str, m: String| json!({ "id": id, "type": "result", "success": false, "error": { "code": code, "message": m } }).to_string();
        let voice = Voice::get(hub);
        voice.set_assistant(ai.clone());
        let ty = cmd.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "assist_pipeline/pipeline/list" => {
                let _ = tx.send(ok(json!({ "pipelines": voice.pipelines(), "preferred_pipeline": voice.preferred_id() }))).await;
            }
            "assist_pipeline/pipeline/get" => {
                let r = voice.pipeline(cmd.get("pipeline_id").and_then(Value::as_str));
                let _ = tx
                    .send(match r {
                        Ok(p) => ok(json!(p)),
                        Err(e) => err("not_found", format!("{e:#}")),
                    })
                    .await;
            }
            "assist_pipeline/run" => {
                self.handlers.retain(|_, h| !h.tx.is_closed());
                let start = cmd.get("start_stage").and_then(Value::as_str).and_then(Stage::parse);
                let end = cmd.get("end_stage").and_then(Value::as_str).and_then(Stage::parse);
                let (Some(start), Some(end)) = (start, end) else {
                    let _ = tx.send(err("invalid_format", "start_stage / end_stage must be wake_word, stt, intent or tts".into())).await;
                    return;
                };
                if end < start {
                    let _ = tx.send(err("invalid_format", "end_stage is before start_stage".into())).await;
                    return;
                }
                let pipeline = match voice.pipeline(cmd.get("pipeline").and_then(Value::as_str)) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = tx.send(err("not_found", format!("{e:#}"))).await;
                        return;
                    }
                };
                if self.running.load(Ordering::SeqCst) >= MAX_RUNS {
                    let _ = tx.send(err("too_many_runs", format!("at most {MAX_RUNS} voice runs per connection"))).await;
                    return;
                }
                let input = cmd.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
                let text = input.get("text").and_then(Value::as_str).map(|s| s.chars().take(2000).collect::<String>());
                if start >= Stage::Intent && text.as_deref().is_none_or(|t| t.trim().is_empty()) {
                    let _ = tx.send(err("invalid_format", "input.text is required for this start stage".into())).await;
                    return;
                }
                let mut extra = Map::new();
                let mut audio = None;
                let secs: u64 = if start == Stage::WakeWord { 300 } else { 60 };
                if start <= Stage::Stt {
                    // Free handler id (never 0..=255 exhaustion in practice: only live runs hold one).
                    let mut hid = self.next;
                    for _ in 0..256 {
                        hid = hid.wrapping_add(1);
                        if !self.handlers.contains_key(&hid) {
                            break;
                        }
                    }
                    self.next = hid;
                    let (atx, arx) = mpsc::channel(512);
                    self.handlers.insert(hid, Handler { tx: atx, budget: secs as usize * 32000 * 3 });
                    audio = Some(arx);
                    extra.insert("runner_data".into(), json!({ "stt_binary_handler_id": hid, "timeout": secs }));
                } else {
                    extra.insert("runner_data".into(), json!({ "timeout": secs }));
                }
                let sample_rate = input.get("sample_rate").and_then(Value::as_u64).unwrap_or(16000).clamp(8000, 96000) as u32;
                let req = RunRequest {
                    pipeline,
                    start,
                    end,
                    text,
                    conversation_id: cmd.get("conversation_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
                    caller: Caller::user(who.clone()),
                    audio,
                    sample_rate,
                    vad: input.get("vad").and_then(Value::as_bool).unwrap_or(true),
                    chime_ms: 0,
                    max_gain_db: 0.0,
                    run_start_extra: extra,
                };
                let _ = tx.send(ok(Value::Null)).await;
                let running = self.running.clone();
                running.fetch_add(1, Ordering::SeqCst);
                let tx = tx.clone();
                tokio::spawn(async move {
                    let (etx, mut erx) = mpsc::unbounded_channel();
                    let fwd = {
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            while let Some(ev) = erx.recv().await {
                                if tx.send(json!({ "id": id, "type": "event", "event": ev }).to_string()).await.is_err() {
                                    break;
                                }
                            }
                        })
                    };
                    let timed = tokio::time::timeout(Duration::from_secs(secs + 60), pipeline::run(voice, req, etx.clone())).await;
                    if timed.is_err() {
                        let ts = chrono::Utc::now().to_rfc3339();
                        let _ = etx.send(pipeline::PipelineEvent { kind: "error".into(), data: json!({ "code": "timeout", "message": crate::i18n::Msg::new("voice.run.timeout").en(), "i18n": { "message": "voice.run.timeout" } }), timestamp: ts.clone() });
                        let _ = etx.send(pipeline::PipelineEvent { kind: "run-end".into(), data: Value::Null, timestamp: ts });
                    }
                    drop(etx);
                    let _ = fwd.await;
                    running.fetch_sub(1, Ordering::SeqCst);
                });
            }
            other => {
                let _ = tx.send(err("unknown_command", format!("unknown command '{other}'"))).await;
            }
        }
    }
}
