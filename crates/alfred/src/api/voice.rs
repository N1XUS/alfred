//! Voice assistant REST API: providers, pipelines, TTS, benchmark, setup
//! wizard, closed-vocabulary grammar, and the TTS audio proxy. Streaming runs
//! use the WebSocket (`assist_pipeline/run`).

use super::{not_found, Admin, ApiError, ApiResult, AppState, CurrentUser};
use crate::voice::{bench, grammar, recommend, Pipeline, ProviderKind, Voice, AGENT_ASSISTANT};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/voice/providers", get(providers))
        .route("/api/voice/pipelines", get(pipelines).post(create_pipeline))
        .route("/api/voice/pipelines/{id}", put(update_pipeline).delete(delete_pipeline))
        .route("/api/voice/pipelines/{id}/preferred", post(set_preferred))
        .route("/api/voice/tts", post(tts))
        .route("/api/voice/run", post(run_text))
        .route("/api/voice/bench", post(run_bench))
        .route("/api/voice/corpus", post(corpus))
        .route("/api/voice/recommendation", get(recommendation))
        .route("/api/voice/setup", post(setup))
        .route("/api/voice/grammar", get(grammar_status))
        .route("/api/voice/grammar/regenerate", post(grammar_regenerate))
        .route("/api/tts_proxy/{file}", get(tts_proxy))
}

fn voice(s: &AppState) -> Arc<Voice> {
    let v = Voice::get(&s.hub);
    v.set_assistant(s.ai.clone());
    v
}

async fn providers(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    let ps = voice(&s).providers();
    let of = |k: ProviderKind| ps.iter().filter(|p| p.kind == k).cloned().collect::<Vec<_>>();
    Json(json!({ "stt": of(ProviderKind::Stt), "tts": of(ProviderKind::Tts), "wake": of(ProviderKind::WakeWord) }))
}

async fn pipelines(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    let v = voice(&s);
    Json(json!({ "pipelines": v.pipelines(), "preferred": v.preferred_id() }))
}

async fn create_pipeline(State(s): State<AppState>, _a: Admin, Json(mut p): Json<Pipeline>) -> ApiResult<Json<Pipeline>> {
    p.id = String::new();
    Ok(Json(voice(&s).save_pipeline(p)?))
}

async fn update_pipeline(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut p): Json<Pipeline>) -> ApiResult<Json<Pipeline>> {
    let v = voice(&s);
    if !v.pipelines().iter().any(|x| x.id == id) {
        return Err(not_found("voice pipeline"));
    }
    p.id = id;
    Ok(Json(v.save_pipeline(p)?))
}

async fn delete_pipeline(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !voice(&s).delete_pipeline(&id)? {
        return Err(not_found("voice pipeline"));
    }
    Ok(Json(json!({})))
}

async fn set_preferred(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    voice(&s).set_preferred(&id)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct TtsReq {
    text: String,
    pipeline: Option<String>,
    engine: Option<String>,
    voice: Option<String>,
    language: Option<String>,
}

async fn tts(State(s): State<AppState>, _u: CurrentUser, Json(r): Json<TtsReq>) -> ApiResult<Json<Value>> {
    let v = voice(&s);
    let mut p = v.pipeline(r.pipeline.as_deref()).unwrap_or_default();
    if let Some(l) = r.language.filter(|l| !l.is_empty()) {
        p.language = l;
    }
    if let Some(e) = r.engine.filter(|e| !e.is_empty()) {
        p.tts_engine = Some(e);
        p.tts_voice = None;
    }
    if let Some(x) = r.voice.filter(|x| !x.is_empty()) {
        p.tts_voice = Some(x);
    }
    let engine = v.tts_engine(&p).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "no text-to-speech provider configured (add a Wyoming TTS service, e.g. wyoming-piper)".into()))?;
    let sel = v.tts_voice(&p, &engine);
    Ok(Json(json!(v.speak(&engine, &sel, &r.text).await?)))
}

#[derive(Deserialize)]
struct RunReq {
    text: String,
    pipeline: Option<String>,
    conversation_id: Option<String>,
    #[serde(default)]
    tts: bool,
}

/// Text in → intent (+ optional TTS); events returned as a list.
async fn run_text(State(s): State<AppState>, u: CurrentUser, Json(r): Json<RunReq>) -> ApiResult<Json<Value>> {
    use crate::voice::pipeline::{run, RunRequest, Stage};
    let v = voice(&s);
    let p = v.pipeline(r.pipeline.as_deref())?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let req = RunRequest {
        pipeline: p,
        start: Stage::Intent,
        end: if r.tts { Stage::Tts } else { Stage::Intent },
        text: Some(r.text.chars().take(2000).collect()),
        conversation_id: r.conversation_id,
        caller: crate::ai::Caller::user(s.principal(&u.0)),
        audio: None,
        sample_rate: 16000,
        vad: false,
        run_start_extra: Default::default(),
    };
    let out = run(v, req, tx).await;
    let mut events = vec![];
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    Ok(Json(json!({ "outcome": out, "events": events })))
}

#[derive(Deserialize)]
struct BenchReq {
    pipeline: Option<String>,
    generate: Option<usize>,
    #[serde(default)]
    clips: Vec<bench::ClipIn>,
    /// Engine → PID of a service on this machine, to report its CPU time.
    #[serde(default)]
    service_pids: HashMap<String, u32>,
}

async fn run_bench(State(s): State<AppState>, _a: Admin, Json(r): Json<BenchReq>) -> ApiResult<Json<Value>> {
    let v = voice(&s);
    let p = v.pipeline(r.pipeline.as_deref())?;
    let generated = r.clips.is_empty();
    let clips = if generated { bench::corpus(&v, &p, r.generate.unwrap_or(10)).await? } else { bench::decode_clips(&r.clips)? };
    Ok(Json(json!(bench::run(&v, &p, &clips, generated, &r.service_pids).await?)))
}

#[derive(Deserialize)]
struct CorpusReq {
    pipeline: Option<String>,
    count: Option<usize>,
}

async fn corpus(State(s): State<AppState>, _a: Admin, Json(r): Json<CorpusReq>) -> ApiResult<Json<Value>> {
    let v = voice(&s);
    let p = v.pipeline(r.pipeline.as_deref())?;
    let clips = bench::corpus(&v, &p, r.count.unwrap_or(20)).await?;
    Ok(Json(json!({ "clips": clips.iter().map(bench::Clip::to_in).collect::<Vec<_>>() })))
}

fn preset_name(p: recommend::Preset) -> &'static str {
    match p {
        recommend::Preset::Local => "local",
        recommend::Preset::Remote => "remote",
        recommend::Preset::Both => "both",
    }
}

async fn recommendation(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    let v = voice(&s);
    let hw = tokio::task::spawn_blocking(recommend::detect).await.unwrap_or_default();
    let discovered: Vec<Value> = s.discovery.list().into_iter().filter(|d| d["domain"] == "wyoming" && d["ignored"] != true).map(|d| json!({ "id": d["id"], "name": d["name"], "host": d["host"], "port": d["port"], "properties": d["properties"] })).collect();
    let ps = v.providers();
    let ids = |f: &dyn Fn(&crate::voice::Provider) -> bool| ps.iter().filter(|p| f(p)).map(|p| p.entity_id.clone()).collect::<Vec<_>>();
    let open_stt = ids(&|p| p.kind == ProviderKind::Stt && !p.closed_vocabulary);
    let closed_stt = ids(&|p| p.kind == ProviderKind::Stt && p.closed_vocabulary);
    let tts = ids(&|p| p.kind == ProviderKind::Tts);
    let services = recommend::Services { remote_stt: !discovered.is_empty() || !open_stt.is_empty(), remote_tts: !tts.is_empty(), local_closed_stt: !closed_stt.is_empty() };
    let rec = recommend::recommend(&hw, &services);
    let rec_name = preset_name(rec.preset);
    let missing = |preset: &str| -> Vec<String> {
        let mut m = vec![];
        if matches!(preset, "local" | "both") && closed_stt.is_empty() {
            m.push("closed-vocabulary STT: wyoming-vosk (--limit-sentences) added under Integrations → Wyoming".to_owned());
        }
        if matches!(preset, "remote" | "both") && open_stt.is_empty() {
            m.push("open-vocabulary STT: wyoming-faster-whisper on another machine".to_owned());
        }
        if preset == "remote" && tts.is_empty() {
            m.push("TTS: wyoming-piper".to_owned());
        }
        m
    };
    let preset = |id: &str, title: &str, summary: &str, req: &[&str], docs: &str| {
        let miss = missing(id);
        json!({ "id": id, "title": title, "summary": summary, "requirements": req, "docs": docs, "recommended": id == rec_name, "reasons": if id == rec_name { rec.reasons.clone() } else { vec![] }, "ready": miss.is_empty(), "missing": miss })
    };
    Json(json!({
        "hardware": hw,
        "discovered": discovered,
        "configured": { "stt": open_stt, "tts": tts, "wake": ids(&|p| p.kind == ProviderKind::WakeWord), "closed_vocabulary_stt": closed_stt },
        "recommended": rec_name,
        "presets": [
            preset("local", "On this device, commands only", "wyoming-vosk next to the hub, limited to sentences generated from your devices and areas. Instant, private, no extra machine; free-form questions are not understood.",
                &["~150 MB RAM, any ARM/x86 CPU (runs on a Pi 2)", "wyoming-vosk + vosk-model-small-en-us (~40 MB)", "optional: wyoming-piper for spoken replies"], "docs/voice.md#a-local-closed-vocabulary-on-the-hub"),
            preset("remote", "Another machine, full speech", "wyoming-faster-whisper and wyoming-piper on a NAS / Mac / PC / Pi 4-5; any sentence, natural replies, AI assistant for open questions.",
                &["a second machine with ≥2 GB free RAM (x86_64 or Pi 4/5)", "Docker or Python 3.9+", "wyoming-faster-whisper (tiny-int8/base) + wyoming-piper"], "docs/voice.md#b-another-machine-whisper--piper"),
            preset("both", "Both: local first, whisper fallback", "Commands are recognised on the hub by vosk; anything it cannot match is re-transcribed by whisper on the other machine.",
                &["everything from the two presets above"], "docs/voice.md#c-both"),
        ]
    }))
}

#[derive(Deserialize)]
struct SetupReq {
    preset: String,
    name: Option<String>,
    language: Option<String>,
}

async fn setup(State(s): State<AppState>, _a: Admin, Json(r): Json<SetupReq>) -> ApiResult<Json<Pipeline>> {
    let v = voice(&s);
    let ps = v.providers();
    let lang = r.language.filter(|l| !l.is_empty()).unwrap_or_else(|| "en".into());
    let pick = |closed: bool| ps.iter().filter(|p| p.kind == ProviderKind::Stt && p.closed_vocabulary == closed && p.supports(&lang)).max_by_key(|p| p.available).map(|p| p.entity_id.clone());
    let bad = |m: &str| ApiError(StatusCode::BAD_REQUEST, m.to_owned());
    let (closed, open) = (pick(true), pick(false));
    let (stt, name) = match r.preset.as_str() {
        "local" => (vec![closed.ok_or_else(|| bad("no closed-vocabulary STT service configured; add wyoming-vosk (see docs/voice.md)"))?], "Local commands"),
        "remote" => (vec![open.ok_or_else(|| bad("no open-vocabulary STT service configured; add wyoming-faster-whisper (see docs/voice.md)"))?], "Full speech"),
        "both" => (
            vec![closed.ok_or_else(|| bad("no closed-vocabulary STT service configured; add wyoming-vosk (see docs/voice.md)"))?, open.ok_or_else(|| bad("no open-vocabulary STT service configured; add wyoming-faster-whisper (see docs/voice.md)"))?],
            "Local + whisper",
        ),
        _ => return Err(bad("preset must be local, remote or both")),
    };
    let tts = ps.iter().filter(|p| p.kind == ProviderKind::Tts).max_by_key(|p| (p.available, p.supports(&lang))).map(|p| p.entity_id.clone());
    let wake = ps.iter().find(|p| p.kind == ProviderKind::WakeWord).map(|p| p.entity_id.clone());
    let p = Pipeline {
        name: r.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| name.into()),
        language: lang,
        stt_engines: stt,
        conversation_engine: if r.preset == "local" { crate::voice::AGENT_INTENTS.into() } else { AGENT_ASSISTANT.into() },
        tts_engine: tts,
        wake_word_engine: wake,
        ..Default::default()
    };
    let p = v.save_pipeline(p)?;
    v.set_preferred(&p.id)?;
    if r.preset != "remote" {
        let hub = s.hub.clone();
        let _ = tokio::task::spawn_blocking(move || grammar::regenerate(&hub)).await;
    }
    Ok(Json(p))
}

async fn grammar_status(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let v = voice(&s);
    let st = v.grammar.status();
    if st.updated_at.is_none() {
        let hub = s.hub.clone();
        return Ok(Json(json!(tokio::task::spawn_blocking(move || grammar::regenerate(&hub)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??)));
    }
    Ok(Json(json!(st)))
}

async fn grammar_regenerate(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let hub = s.hub.clone();
    Ok(Json(json!(tokio::task::spawn_blocking(move || grammar::regenerate(&hub)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??)))
}

/// `GET /api/tts_proxy/<token>.wav`: the token is the credential (random, expiring).
/// Supports single `Range` requests (media players seek).
async fn tts_proxy(State(s): State<AppState>, Path(file): Path<String>, headers: HeaderMap) -> Response {
    let nf = || (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "not found").into_response();
    let token = file.strip_suffix(".wav").unwrap_or(&file);
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return nf();
    }
    let Some(path) = Voice::get(&s.hub).tts_cache.resolve(token) else { return nf() };
    let Ok(bytes) = tokio::fs::read(&path).await else { return nf() };
    let len = bytes.len();
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|r| r.strip_prefix("bytes=")).and_then(|r| {
        let (a, b) = r.split_once('-')?;
        let (start, end) = match (a.trim(), b.trim()) {
            ("", n) => (len.saturating_sub(n.parse().ok()?), len.saturating_sub(1)),
            (a, "") => (a.parse().ok()?, len.saturating_sub(1)),
            (a, b) => (a.parse().ok()?, b.parse::<usize>().ok()?.min(len.saturating_sub(1))),
        };
        (start <= end && end < len).then_some((start, end))
    });
    let common = [(header::CONTENT_TYPE, "audio/wav".to_owned()), (header::ACCEPT_RANGES, "bytes".to_owned()), (header::CACHE_CONTROL, "private, max-age=300".to_owned())];
    match range {
        Some((a, b)) => (StatusCode::PARTIAL_CONTENT, common, [(header::CONTENT_RANGE, format!("bytes {a}-{b}/{len}"))], bytes[a..=b].to_vec()).into_response(),
        None => (StatusCode::OK, common, bytes).into_response(),
    }
}
