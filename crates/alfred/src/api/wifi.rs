//! Explicit LAN scan for broadcast-discovery integrations (Kasa/Tapo,
//! Yeelight, LIFX, Govee …): the "Scan network" button of the add form.
//! Admin only, one-shot, never periodic.

use super::{not_found, Admin, ApiResult, AppState};
use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/integrations/{domain}/scan", post(scan))
}

async fn scan(State(s): State<AppState>, _a: Admin, Path(domain): Path<String>) -> ApiResult<Json<Value>> {
    let i = s.integrations.get(&domain).ok_or_else(|| not_found("integration"))?;
    if !i.can_scan() {
        return Err(super::ApiError(axum::http::StatusCode::BAD_REQUEST, format!("{} has no network scan", i.name())));
    }
    let found = i.scan().await?;
    let configured: Vec<String> = s
        .integrations
        .entries()
        .iter()
        .filter(|e| e.domain == domain)
        .filter_map(|e| e.options.get("host").and_then(Value::as_str).map(|h| h.trim().to_lowercase()))
        .collect();
    let out: Vec<Value> = found
        .into_iter()
        .map(|f| {
            let done = configured.iter().any(|c| *c == f.host.to_lowercase());
            let mut v = json!(f);
            v["configured"] = json!(done);
            v
        })
        .collect();
    Ok(Json(json!(out)))
}
