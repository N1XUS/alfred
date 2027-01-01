//! Setup flows (admin) for built-in integrations and plugins (incl. entry
//! flows: reauth / reconfigure / options), plugin config entries, and
//! diagnostics of plugins and config entries. Contract: docs/api.md § Setup flows.

use super::security::check_runs_code;
use super::{redact_options, Admin, ApiError, ApiResult, AppState, ReqCtx};
use crate::flows::{FlowView, StartReq, StepInput};
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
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
        .route("/api/integrations/entries/{entry_id}/diagnostics", get(entry_diagnostics))
}

/// Secrets in a created entry come back redacted.
fn redacted(s: &AppState, mut v: FlowView) -> Json<Value> {
    if let Some(e) = v.entry.as_mut() {
        let schema = s.flows.schema_for(&e.entry.domain);
        redact_options(&mut e.entry.options, schema.as_ref());
    }
    Json(json!(v))
}

/// Flows create and change entries: integrations that run commands ask for the same as
/// the entry endpoints (owner, fresh password).
async fn start(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx, Json(r): Json<StartReq>) -> Result<Json<Value>, Response> {
    let of_entry = r.entry_id.as_deref().and_then(|id| s.flows.entry_domain(id));
    for domain in [Some(r.handler.trim()), of_entry.as_deref()].into_iter().flatten() {
        check_runs_code(&s, &u, &req, domain)?;
    }
    let v = s.flows.start_with(r).await.map_err(|e| ApiError::from(e).into_response())?;
    Ok(redacted(&s, v))
}

async fn current(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(redacted(&s, s.flows.get(&id).await?))
}

async fn step(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx, Path(id): Path<String>, Json(input): Json<Value>) -> Result<Json<Value>, Response> {
    if let Some(domain) = s.flows.flow_domain(&id).await {
        check_runs_code(&s, &u, &req, &domain)?;
        if domain == "group" {
            let before = s.flows.flow_entry_options(&id).await.unwrap_or_default();
            super::saving_gate(&s, &u, &req, |_| crate::auth::perm::opener_into_group(&s.hub, &before, &input))?;
        }
    }
    let body: StepInput = serde_json::from_value(input).map_err(|e| ApiError(axum::http::StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response())?;
    Ok(redacted(&s, s.flows.step(&id, body).await.map_err(|e| ApiError::from(e).into_response())?))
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
    Ok(download(&id, &v))
}

/// Download: `<domain>-<entry>-diagnostics.json` of any config entry
/// (built-in: entry, devices, entities, integration data; plugin entry: the
/// plugin's diagnostics for it). Redacted by the hub.
async fn entry_diagnostics(State(s): State<AppState>, _a: Admin, Path(entry_id): Path<String>) -> ApiResult<impl IntoResponse> {
    let v = crate::diagnostics::config_entry(&s.integrations, &entry_id).await?;
    let domain = v.pointer("/entry/domain").or_else(|| v.pointer("/plugin/domain")).and_then(Value::as_str).unwrap_or("entry").to_owned();
    Ok(download(&format!("{domain}-{entry_id}"), &v))
}

fn download(name: &str, v: &Value) -> impl IntoResponse {
    let body = serde_json::to_string_pretty(v).unwrap_or_default();
    let name = format!("attachment; filename=\"{}-diagnostics.json\"", name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-', ""));
    ([(header::CONTENT_TYPE, "application/json".to_owned()), (header::CONTENT_DISPOSITION, name)], body)
}
