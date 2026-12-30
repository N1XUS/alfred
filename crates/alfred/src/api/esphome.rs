//! Alfred's own firmware for ESP32 boards, for "Add board" in the browser (admin only):
//! which there is, and the checked file for an empty board.

use super::{Admin, ApiResult, AppState};
use crate::integrations::esphome::firmware::{catalog, image, Kind};
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Map, Value};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/esphome/firmware", get(list)).route("/api/esphome/firmware/{id}", get(file))
}

async fn list(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    let all: Map<String, Value> =
        catalog(&s.hub).await.into_iter().map(|(id, b)| (id, json!({ "version": b.version, "chip": b.chip, "size": b.factory.size }))).collect();
    Json(Value::Object(all))
}

async fn file(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (_, data) = image(&s.hub, &id, Kind::Factory).await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "no-store")], data))
}
