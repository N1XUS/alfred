//! Zones (admin): `GET/POST /api/zones`, `PUT/DELETE /api/zones/{id}` (Settings › Zones, docs/map.md).
//! `zone.home` is not here: its location comes from the core config and its radius is
//! `home_radius` (`PATCH /api/config`). Everyone else reads zones from the `zone.*` states.

use super::{Admin, ApiError, ApiResult, AppState};
use crate::integrations::zone::{self, ZoneCfg};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/zones", get(list).post(create)).route("/api/zones/{id}", put(update).delete(remove))
}

fn bad(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, e.to_string())
}

fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "zone not found".into())
}

/// Stored zones with their entity ids.
async fn list(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let out: Vec<Value> = zone::list(&s.hub)?
        .into_iter()
        .map(|z| {
            let entity_id = s.hub.registry.entity_by_unique_id("zone", &z.id).map(|e| e.entity_id);
            let mut v = json!(z);
            v["entity_id"] = json!(entity_id);
            v
        })
        .collect();
    Ok(Json(json!(out)))
}

async fn create(State(s): State<AppState>, _a: Admin, Json(z): Json<ZoneCfg>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(zone::create(&s.hub, z).map_err(bad)?)))
}

async fn update(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(z): Json<ZoneCfg>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(zone::update(&s.hub, &id, z).map_err(bad)?.ok_or_else(missing)?)))
}

async fn remove(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !zone::delete(&s.hub, &id).map_err(bad)? {
        return Err(missing());
    }
    Ok(Json(json!({})))
}
