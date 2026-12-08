//! Repairs (admin): `GET /api/repairs` → `{issues, ignored}`; ignore one until it
//! changes, un-ignore all, run an issue's automatic fix (retry an integration).

use super::{Admin, ApiResult, AppState};
use crate::repairs;
use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/repairs", get(list))
        .route("/api/repairs/ignored", delete(unignore))
        .route("/api/repairs/{id}/ignore", post(ignore))
        .route("/api/repairs/{id}/fix", post(fix))
}

fn report(s: &AppState) -> Value {
    repairs::to_json(&repairs::collect(&s.hub, Some(&s.engine), Some(&s.integrations), Some(&s.auth)))
}

async fn list(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(report(&s))
}

async fn ignore(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    repairs::ignore(&s.hub, Some(&s.engine), Some(&s.integrations), Some(&s.auth), &id)?;
    Ok(Json(report(&s)))
}

async fn unignore(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    repairs::unignore_all(&s.hub)?;
    Ok(Json(report(&s)))
}

async fn fix(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let resolved = repairs::fix(&s.hub, Some(&s.engine), &s.integrations, &id).await?;
    let mut v = report(&s);
    v["resolved"] = json!(resolved);
    Ok(Json(v))
}
