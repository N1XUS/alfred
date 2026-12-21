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

/// The heating plan and its mode ("away") describe the whole home: callers without a
/// whole-home scope (restricted users, guests, guest links) see it as not running.
fn whole_home(s: &AppState, u: &CurrentUser) -> bool {
    s.principal(&u.0).all_scope()
}

/// The running heating, if this caller may see it.
fn for_caller<T>(whole_home: bool, runtime: Option<T>) -> Option<T> {
    runtime.filter(|_| whole_home)
}

#[cfg(test)]
#[test]
fn heating_is_hidden_without_a_whole_home_scope() {
    assert_eq!(for_caller(false, Some(1)), None);
    assert_eq!(for_caller(true, Some(1)), Some(1));
}

async fn status(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(for_caller(whole_home(&s, &u), crate::integrations::heating::runtime()).map(|r| r.status()).unwrap_or_else(not_running)))
}

async fn live(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(
        for_caller(whole_home(&s, &u), crate::integrations::heating::runtime())
            .map(|r| r.live_view())
            .unwrap_or_else(|| json!({"zones": [], "sources": [], "power_w": 0, "updated": chrono::Utc::now().to_rfc3339()})),
    ))
}

async fn automations(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(
        for_caller(whole_home(&s, &u), crate::integrations::heating::runtime())
            .map(|r| json!(crate::integrations::heating::services::automations(&r)))
            .unwrap_or_else(|| json!([])),
    ))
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
