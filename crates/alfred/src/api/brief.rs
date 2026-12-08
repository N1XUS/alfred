//! Daily brief (`crate::brief`): `GET /api/brief` (what Alfred did on its own, last 24 h), `POST /api/brief/seen`,
//! and for admins `POST /api/brief/undo {id}`, `/pause {automation}`, `/keep {automation}`.

use super::{Admin, ApiError, ApiResult, AppState, CurrentUser};
use crate::core::{Context, Target};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Map, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/brief", get(brief))
        .route("/api/brief/seen", post(seen))
        .route("/api/brief/undo", post(undo))
        .route("/api/brief/pause", post(pause))
        .route("/api/brief/keep", post(keep))
}

async fn call(s: &AppState, service: &str, data: Map<String, Value>, user: String) -> ApiResult<Json<Value>> {
    s.hub
        .call_service("brief", service, Target::default(), data, Context::user(user))
        .await
        .map(|r| Json(r.response))
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

async fn brief(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> ApiResult<Json<Value>> {
    call(&s, "get", Map::new(), u.id).await
}

async fn seen(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> ApiResult<Json<Value>> {
    call(&s, "seen", Map::new(), u.id).await
}

async fn undo(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "undo", b, u.id).await
}

async fn pause(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "pause", b, u.id).await
}

async fn keep(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "keep", b, u.id).await
}
