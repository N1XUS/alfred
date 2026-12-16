//! Admin panels of the `zwave_js` and `matter` integrations: network status,
//! inclusion / commissioning and node management. Thin wrappers around
//! `integrations::{zwave_js, matter}::panel`.

use super::{Admin, ApiResult, AppState};
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/zwave_js/{entry_id}", get(zwave_status))
        .route("/api/zwave_js/{entry_id}/{action}", axum::routing::post(zwave_action))
        .route("/api/matter/{entry_id}", get(matter_status))
        .route("/api/matter/{entry_id}/{action}", axum::routing::post(matter_action))
}

async fn zwave_status(State(s): State<AppState>, _a: Admin, Path(entry_id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::zwave_js::panel(&s.hub, &entry_id, "", json!({})).await?))
}

async fn zwave_action(
    State(s): State<AppState>,
    _a: Admin,
    Path((entry_id, action)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let body = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    Ok(Json(crate::integrations::zwave_js::panel(&s.hub, &entry_id, &action, body).await?))
}

async fn matter_status(State(s): State<AppState>, _a: Admin, Path(entry_id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::matter::panel(&s.hub, &entry_id, "", json!({})).await?))
}

async fn matter_action(
    State(s): State<AppState>,
    _a: Admin,
    Path((entry_id, action)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let body = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    Ok(Json(crate::integrations::matter::panel(&s.hub, &entry_id, &action, body).await?))
}
