//! Zones (admin): `GET/POST /api/zones`, `PUT/DELETE /api/zones/{id}` (Settings › Zones, docs/map.md),
//! and the opt-in address search `GET /api/geocode?q=…[&lang=…]` (Nominatim proxy, [`crate::geocode`]).
//! `zone.home` is not here: its location comes from the core config and its radius is
//! `home_radius` (`PATCH /api/config`). Everyone else reads zones from the `zone.*` states.

use super::{Admin, ApiError, ApiResult, AppState};
use crate::geocode::{self, Geocoder};
use crate::integrations::zone::{self, ZoneCfg};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/zones", get(list).post(create)).route("/api/zones/{id}", put(update).delete(remove)).route("/api/geocode", get(search))
}

#[derive(Deserialize)]
struct SearchQ {
    #[serde(default)]
    q: String,
    /// Result language (UI locale); default: the caller's language.
    #[serde(default)]
    lang: Option<String>,
}

/// Address search (admin): `{results: [{name, display_name, lat, lon, kind?, bbox?}]}`. Errors carry
/// hub messages: 403 off (`geocode.error.disabled`), 400 bad query, 429 + `Retry-After`, 502 server.
async fn search(State(s): State<AppState>, Admin(a): Admin, headers: HeaderMap, Query(q): Query<SearchQ>) -> Response {
    let cfg = s.hub.core_config();
    let accept = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
    let lang = q.lang.as_deref().and_then(crate::i18n::normalize).unwrap_or_else(|| cfg.resolve_language(a.language.as_deref(), accept));
    match Geocoder::global().search(&cfg.geocoding, &q.q, lang).await {
        Ok(results) => Json(json!({ "results": results })).into_response(),
        Err(e) => {
            let status = match &e {
                geocode::Error::Disabled => StatusCode::FORBIDDEN,
                geocode::Error::Query(_) => StatusCode::BAD_REQUEST,
                geocode::Error::Busy(_) => StatusCode::TOO_MANY_REQUESTS,
                geocode::Error::Failed(_) => StatusCode::BAD_GATEWAY,
            };
            let mut r = super::MsgApiError::msg(status, e.msg()).into_response();
            if let geocode::Error::Busy(secs) = e {
                r.headers_mut().insert(header::RETRY_AFTER, secs.into());
            }
            r
        }
    }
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
