//! Discovered-devices inbox (admin only). Live updates: the
//! `discovery_updated` bus event (`{count}`) over the WebSocket.

use super::{Admin, ApiResult, AppState};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/discovery", get(list))
        .route("/api/discovery/scan", post(scan))
        .route("/api/discovery/{id}/ignore", post(ignore).delete(unignore))
        .route("/api/discovery/{id}/flow", post(flow))
}

async fn list(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.discovery.list()))
}

async fn scan(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    s.discovery.rescan();
    Json(json!({}))
}

async fn ignore(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.discovery.ignore(&id)?;
    Ok(Json(json!({})))
}

async fn unignore(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.discovery.unignore(&id)?;
    Ok(Json(json!({})))
}

/// Pre-filled config flow; the client shows the integration form and submits
/// it through the normal entry endpoints. Nothing is created here. Stored
/// secrets (an existing entry's or plugin's) come back redacted; saving keeps them.
async fn flow(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut f = s.discovery.flow(&id)?;
    redact_flow(&s, &mut f);
    Ok(Json(json!(f)))
}

fn redact_flow(s: &AppState, f: &mut crate::discovery::Flow) {
    let schema = if f.kind == "plugin" {
        s.plugins.info(&f.domain).and_then(|p| p.config_schema)
    } else if f.entry_id.is_some() {
        s.integrations.get(&f.domain).map(|i| i.config_schema())
    } else {
        return; // a new entry: only discovered values, and create has nothing to keep
    };
    super::redact_options(&mut f.options, schema.as_ref());
}
