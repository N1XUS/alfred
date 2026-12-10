//! Setup flows (admin) for built-in integrations and plugins, plugin config
//! entries and plugin diagnostics. Contract: docs/api.md § Setup flows.

use super::{redact_options, Admin, ApiResult, AppState};
use crate::flows::{FlowView, StepInput};
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/flows", post(start))
        .route("/api/flows/{id}", get(current).post(step).delete(abort))
        .route("/api/plugin_entries/{entry_id}", put(update_entry).delete(delete_entry))
        .route("/api/plugins/{id}/diagnostics", get(diagnostics))
}

#[derive(Deserialize)]
struct StartReq {
    /// Integration or plugin domain.
    handler: String,
    #[serde(default)]
    source: Option<String>,
    /// Pre-filled values (discovery).
    #[serde(default)]
    prefill: Map<String, Value>,
}

/// Secrets in a created entry come back redacted.
fn redacted(s: &AppState, mut v: FlowView) -> Json<Value> {
    if let Some(e) = v.entry.as_mut() {
        let schema = s.flows.schema_for(&e.entry.domain);
        redact_options(&mut e.entry.options, schema.as_ref());
    }
    Json(json!(v))
}

async fn start(State(s): State<AppState>, _a: Admin, Json(r): Json<StartReq>) -> ApiResult<Json<Value>> {
    let v = s.flows.start(r.handler.trim(), r.source.as_deref().unwrap_or("user"), r.prefill).await?;
    Ok(redacted(&s, v))
}

async fn current(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(redacted(&s, s.flows.get(&id).await?))
}

async fn step(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(body): Json<StepInput>) -> ApiResult<Json<Value>> {
    Ok(redacted(&s, s.flows.step(&id, body).await?))
}

async fn abort(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> Json<Value> {
    Json(json!({ "aborted": s.flows.abort(&id).await }))
}

#[derive(Deserialize)]
struct EntryReq {
    title: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
    enabled: Option<bool>,
}

async fn update_entry(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<EntryReq>) -> ApiResult<Json<Value>> {
    let mut st = s.plugins.update_entry(&id, r.title, r.options, r.enabled).await?;
    redact_options(&mut st.entry.options, s.plugins.entry_schema(&st.entry.domain).as_ref());
    Ok(Json(json!(st)))
}

async fn delete_entry(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.plugins.delete_entry(&id).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct DiagQuery {
    entry_id: Option<String>,
}

/// Download: `<plugin>-diagnostics.json` (redacted by the hub).
async fn diagnostics(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Query(q): Query<DiagQuery>) -> ApiResult<impl IntoResponse> {
    let v = s.plugins.diagnostics(&id, q.entry_id.as_deref()).await?;
    let body = serde_json::to_string_pretty(&v).unwrap_or_default();
    let name = format!("attachment; filename=\"{}-diagnostics.json\"", id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', ""));
    Ok(([(header::CONTENT_TYPE, "application/json".to_owned()), (header::CONTENT_DISPOSITION, name)], body))
}
