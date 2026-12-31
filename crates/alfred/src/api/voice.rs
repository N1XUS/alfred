//! Voice assistant REST API: providers, pipelines, TTS, benchmark, setup
//! wizard, closed-vocabulary grammar, and the TTS audio proxy. Streaming runs
//! use the WebSocket (`assist_pipeline/run`).

use super::{not_found, Admin, ApiError, ApiResult, AppState, CurrentUser, MsgApiError, ReqCtx};
use crate::auth::audit::{kind, Outcome};
use crate::i18n::Msg;
use crate::voice::{bench, grammar, recommend, Pipeline, ProviderKind, Voice, AGENT_ASSISTANT};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::{header, HeaderMap};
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
        .route("/api/voice/engine", get(engine_status))
        .route("/api/voice/engine/enable", post(engine_enable))
        .route("/api/voice/engine/cancel", post(engine_cancel))
        .route("/api/voice/engine/disable", post(engine_disable))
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
    let engine = v
        .tts_engine(&p)
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "no text-to-speech provider configured (add a Wyoming TTS service, e.g. wyoming-piper)".into()))?;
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
async fn run_text(State(s): State<AppState>, u: CurrentUser, headers: axum::http::HeaderMap, Json(r): Json<RunReq>) -> ApiResult<Json<Value>> {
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
        caller: crate::ai::Caller::user(s.principal(&u.0).with_remote(crate::api::via_relay(&headers))),
        audio: None,
        sample_rate: 16000,
        vad: false,
        chime_ms: 0,
        max_gain_db: 0.0,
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
    let discovered: Vec<Value> = s
        .discovery
        .list()
        .into_iter()
        .filter(|d| d["domain"] == "wyoming" && d["ignored"] != true)
        .map(|d| json!({ "id": d["id"], "name": d["name"], "host": d["host"], "port": d["port"], "properties": d["properties"] }))
        .collect();
    let ps = v.providers();
    let ids = |f: &dyn Fn(&crate::voice::Provider) -> bool| ps.iter().filter(|p| f(p)).map(|p| p.entity_id.clone()).collect::<Vec<_>>();
    let open_stt = ids(&|p| p.kind == ProviderKind::Stt && !p.closed_vocabulary);
    let closed_stt = ids(&|p| p.kind == ProviderKind::Stt && p.closed_vocabulary);
    let tts = ids(&|p| p.kind == ProviderKind::Tts);
    let services = recommend::Services {
        remote_stt: !discovered.is_empty() || !open_stt.is_empty(),
        remote_tts: !tts.is_empty(),
        local_closed_stt: !closed_stt.is_empty(),
    };
    let rec = recommend::recommend(&hw, &services);
    let rec_name = preset_name(rec.preset);
    let missing = |preset: &str| -> Vec<Msg> {
        let mut m = vec![];
        if matches!(preset, "local" | "both") && closed_stt.is_empty() {
            m.push(Msg::new("voice.missing.commands"));
        }
        if matches!(preset, "remote" | "both") && open_stt.is_empty() {
            m.push(Msg::new("voice.missing.open_stt"));
        }
        if preset == "remote" && tts.is_empty() {
            m.push(Msg::new("voice.missing.tts"));
        }
        m
    };
    let en = |l: &[Msg]| l.iter().map(Msg::en).collect::<Vec<_>>();
    let items = |l: &[Msg]| l.iter().map(crate::i18n::item).collect::<Vec<_>>();
    // Texts in English (API clients) plus message keys: `i18n` for title / summary, `*_items` for the lists.
    let preset = |id: &str, title: &'static str, summary: &'static str, req: &[&'static str], docs: &str| {
        let miss = missing(id);
        let (title, summary) = (Msg::new(title), Msg::new(summary));
        let req: Vec<Msg> = req.iter().map(|k| Msg::new(k)).collect();
        let reasons: &[Msg] = if id == rec_name { &rec.reason_msgs } else { &[] };
        json!({
            "id": id, "title": title.en(), "summary": summary.en(), "requirements": en(&req), "docs": docs, "recommended": id == rec_name,
            "reasons": en(reasons), "ready": miss.is_empty(), "missing": en(&miss),
            "i18n": crate::i18n::fields(&[("title", &title), ("summary", &summary)]),
            "requirement_items": items(&req), "reason_items": items(reasons), "missing_items": items(&miss),
        })
    };
    Json(json!({
        "hardware": hw,
        "discovered": discovered,
        "configured": { "stt": open_stt, "tts": tts, "wake": ids(&|p| p.kind == ProviderKind::WakeWord), "closed_vocabulary_stt": closed_stt },
        "recommended": rec_name,
        "presets": [
            preset("local", "voice.preset.local.title", "voice.preset.local.summary", &["voice.preset.local.req_hardware", "voice.preset.local.req_vosk", "voice.preset.local.req_piper"], "docs/voice.md#turn-on-voice-commands"),
            preset("remote", "voice.preset.remote.title", "voice.preset.remote.summary", &["voice.preset.remote.req_machine", "voice.preset.remote.req_runtime", "voice.preset.remote.req_services"], "docs/voice.md#whisper--piper"),
            preset("both", "voice.preset.both.title", "voice.preset.both.summary", &["voice.preset.both.req"], "docs/voice.md#both"),
        ]
    }))
}

#[derive(Deserialize)]
struct SetupReq {
    preset: String,
    name: Option<String>,
    language: Option<String>,
}

async fn setup(State(s): State<AppState>, _a: Admin, Json(r): Json<SetupReq>) -> Result<Json<Pipeline>, MsgApiError> {
    let v = voice(&s);
    let ps = v.providers();
    let lang = r.language.filter(|l| !l.is_empty()).or_else(|| v.engine.language()).unwrap_or_else(|| "en".into());
    let pick = |closed: bool| {
        ps.iter()
            .filter(|p| p.kind == ProviderKind::Stt && p.closed_vocabulary == closed && p.supports(&lang))
            .max_by_key(|p| p.available)
            .map(|p| p.entity_id.clone())
    };
    let bad = |key: &'static str| MsgApiError::msg(StatusCode::BAD_REQUEST, Msg::new(key));
    let (closed, open) = (pick(true), pick(false));
    let (stt, name) = match r.preset.as_str() {
        "local" => (vec![closed.ok_or_else(|| bad("voice.missing.commands"))?], "Local commands"),
        "remote" => (vec![open.ok_or_else(|| bad("voice.setup.no_open_stt"))?], "Full speech"),
        "both" => (vec![closed.ok_or_else(|| bad("voice.missing.commands"))?, open.ok_or_else(|| bad("voice.setup.no_open_stt"))?], "Local + whisper"),
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, "preset must be local, remote or both".into()).into()),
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

// ------------------------------------------------------------ built-in voice commands

async fn engine_status(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(voice(&s).engine.status())
}

fn engine_audit(s: &AppState, req: &ReqCtx, a: &Admin, what: String) {
    s.auth.audit.record(req.entry(kind::SETTINGS, Outcome::Ok).user(&a.0).action(what));
}

#[derive(Deserialize)]
struct EngineEnable {
    language: String,
}

/// Turn voice commands on or change their language; `GET /api/voice/engine` has the progress.
async fn engine_enable(State(s): State<AppState>, a: Admin, req: ReqCtx, Json(r): Json<EngineEnable>) -> Result<Json<Value>, MsgApiError> {
    let v = voice(&s);
    v.engine.enable(&r.language)?;
    engine_audit(&s, &req, &a, format!("voice commands: turn on ({})", r.language.chars().take(16).collect::<String>()));
    Ok(Json(v.engine.status()))
}

async fn engine_cancel(State(s): State<AppState>, a: Admin, req: ReqCtx) -> Json<Value> {
    let v = voice(&s);
    v.engine.cancel();
    engine_audit(&s, &req, &a, "voice commands: cancel setup".into());
    Json(v.engine.status())
}

#[derive(Deserialize)]
struct EngineDisable {
    /// Also delete the downloaded files.
    #[serde(default)]
    remove: bool,
}

async fn engine_disable(State(s): State<AppState>, a: Admin, req: ReqCtx, Json(r): Json<EngineDisable>) -> Result<Json<Value>, MsgApiError> {
    let v = voice(&s);
    v.engine.disable(r.remove).await?;
    engine_audit(&s, &req, &a, if r.remove { "voice commands: turn off and delete files" } else { "voice commands: turn off" }.into());
    Ok(Json(v.engine.status()))
}

async fn grammar_status(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let v = voice(&s);
    let st = v.grammar.status();
    if st.updated_at.is_none() {
        let hub = s.hub.clone();
        return Ok(Json(json!(tokio::task::spawn_blocking(move || grammar::regenerate(&hub))
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??)));
    }
    Ok(Json(json!(st)))
}

async fn grammar_regenerate(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let hub = s.hub.clone();
    Ok(Json(json!(tokio::task::spawn_blocking(move || grammar::regenerate(&hub))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??)))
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
    let common = [
        (header::CONTENT_TYPE, "audio/wav".to_owned()),
        (header::ACCEPT_RANGES, "bytes".to_owned()),
        (header::CACHE_CONTROL, "private, max-age=300".to_owned()),
    ];
    match range {
        Some((a, b)) => (StatusCode::PARTIAL_CONTENT, common, [(header::CONTENT_RANGE, format!("bytes {a}-{b}/{len}"))], bytes[a..=b].to_vec()).into_response(),
        None => (StatusCode::OK, common, bytes).into_response(),
    }
}
