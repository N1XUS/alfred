//! HomeKit Bridge status / pairing actions. Setup code, QR payload and
//! controller ids are admin-only (redacted for other users).

use super::{not_found, Admin, ApiResult, AppState, CurrentUser};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/homekit/{entry_id}", get(status))
        .route("/api/homekit/{entry_id}/reset", post(reset))
        .route("/api/homekit/accessory", post(create_accessory))
}

async fn status(State(s): State<AppState>, u: CurrentUser, Path(entry_id): Path<String>) -> ApiResult<Json<Value>> {
    let mut v = crate::integrations::homekit::status(&entry_id, u.0.role.is_admin()).ok_or_else(|| not_found("homekit bridge"))?;
    // Non-admins: only accessories of entities they can see.
    let p = s.principal(&u.0);
    if !p.is_admin() {
        if let Some(a) = v.get_mut("accessories").and_then(Value::as_array_mut) {
            a.retain(|x| x["entity_id"].as_str().is_some_and(|e| p.can_view(e)));
        }
        if v["entity_id"].as_str().is_some_and(|e| !p.can_view(e)) {
            return Err(not_found("homekit bridge"));
        }
    }
    Ok(Json(v))
}

async fn reset(State(_s): State<AppState>, _a: Admin, Path(entry_id): Path<String>) -> ApiResult<Json<Value>> {
    crate::integrations::homekit::reset(&entry_id)?;
    Ok(Json(crate::integrations::homekit::status(&entry_id, true).unwrap_or_default()))
}

#[derive(Deserialize)]
struct AccessoryReq {
    entity_id: String,
}

/// New accessory-mode entry for one entity (TVs), on the next free port.
async fn create_accessory(State(s): State<AppState>, _a: Admin, Json(r): Json<AccessoryReq>) -> ApiResult<Json<Value>> {
    let entries: Vec<_> = s.integrations.entries().into_iter().filter(|e| e.domain == crate::integrations::homekit::DOMAIN).collect();
    if entries.iter().any(|e| {
        e.options.get("mode").and_then(Value::as_str) == Some("accessory") && e.options.get("entity_id").and_then(Value::as_str) == Some(r.entity_id.as_str())
    }) {
        return Err(super::ApiError(axum::http::StatusCode::BAD_REQUEST, format!("{} already has a HomeKit accessory", r.entity_id)));
    }
    let used: Vec<u16> =
        entries.iter().map(|e| e.options.get("port").and_then(Value::as_u64).map_or(crate::integrations::homekit::DEFAULT_PORT, |p| p as u16)).collect();
    let (title, options) = crate::integrations::homekit::accessory_entry_options(&s.hub, &used, &r.entity_id)?;
    let entry = s.integrations.create_entry(crate::integrations::homekit::DOMAIN, &title, options).await?;
    Ok(Json(json!(s.integrations.entry_status(&entry))))
}
