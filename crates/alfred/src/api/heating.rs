//! Heating glance data: `GET /api/heating` (full status), `GET /api/heating/live`
//! (compact per-room render data for the 3D house), smart automations and
//! entity suggestions (admin). Configuration goes through `heating.*` services.

use super::{Admin, ApiResult, AppState, CurrentUser};
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/heating", get(status))
        .route("/api/heating/live", get(live))
        .route("/api/heating/automations", get(automations))
        .route("/api/heating/automations/{id}/take_control", get(take_control_preview).post(take_control))
        .route("/api/heating/suggest", get(suggest))
}

fn not_running() -> Value {
    json!({"configured": false, "mode": "home", "effective_mode": "home", "headline": "Heating is not running.", "price": {"current": 0, "unit": "€/kWh"}, "tariff": {"price": 0, "level": "normal", "unit": "€/kWh"}, "power_w": 0, "power_measured": false, "today": {"kwh": 0, "cost": 0, "baseline_cost": 0, "saved": 0}, "sources": [], "zones": [], "plan": null})
}

async fn status(_u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::heating::runtime().map(|r| r.status()).unwrap_or_else(not_running)))
}

async fn live(_u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(
        crate::integrations::heating::runtime()
            .map(|r| r.live_view())
            .unwrap_or_else(|| json!({"zones": [], "sources": [], "power_w": 0, "updated": chrono::Utc::now().to_rfc3339()})),
    ))
}

async fn automations(_u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::heating::runtime().map(|r| json!(crate::integrations::heating::services::automations(&r))).unwrap_or_else(|| json!([]))))
}

fn heating() -> Result<std::sync::Arc<crate::integrations::heating::runtime::Runtime>, super::ApiError> {
    crate::integrations::heating::runtime().ok_or_else(|| super::ApiError(axum::http::StatusCode::NOT_FOUND, "heating is not set up".into()))
}

/// Admin: the plain automations a built-in behaviour would become, and what they can't do.
async fn take_control_preview(_a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::heating::services::take_control_plan(&*heating()?, &id)?))
}

/// Admin: create those automations and turn the built-in behaviour off.
async fn take_control(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::heating::services::take_control(&*heating()?, &s.engine, &id)?))
}

#[derive(Deserialize)]
struct SuggestQ {
    area_id: Option<String>,
}

async fn suggest(State(s): State<AppState>, _a: Admin, Query(q): Query<SuggestQ>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::integrations::heating::services::suggest_mapping(&s.hub, q.area_id.as_deref())))
}
