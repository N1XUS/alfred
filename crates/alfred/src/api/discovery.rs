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
/// it through the normal entry endpoints. Nothing is created here.
async fn flow(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.discovery.flow(&id)?)))
}
