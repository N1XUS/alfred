//! Guest links and "view as" (user-roles phase 2, docs/api.md "Guest links").
//!
//! `GET /api/guest_links` (admin) → links (never codes or PINs), `POST /api/guest_links`
//! (admin) → `{code, link}` (code shown once), `DELETE /api/guest_links/{id}` (admin:
//! ends the link's sessions), `POST /api/guest/redeem {code, pin?}` (no auth) →
//! `{token, user, link}` or 401 `{pin_required: true}`. `GET /api/users/{id}/view_as`
//! (admin): what that user may see and do, evaluated read-only (no token is minted).

use super::{via_relay, Admin, ApiError, ApiResult, AppState, ClientIp};
use crate::auth::guest::PinRequired;
use crate::auth::NewGuestLink;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/guest_links", get(list).post(create))
        .route("/api/guest_links/{id}", delete(revoke))
        .route("/api/guest/redeem", post(redeem))
        .route("/api/users/{id}/view_as", get(view_as))
}

fn blocking_err(e: tokio::task::JoinError) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

async fn list(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    let links: Vec<Value> = s.auth.guest_links().iter().map(|l| l.view(s.auth.link_sessions(&l.id))).collect();
    Json(json!(links))
}

async fn create(State(s): State<AppState>, Admin(a): Admin, Json(r): Json<NewGuestLink>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let (code, link) = tokio::task::spawn_blocking(move || auth.create_guest_link(&a, &r)).await.map_err(blocking_err)??;
    let user = s.auth.user(&link.user_id);
    Ok(Json(json!({ "code": code, "link": link.view(0), "user": user })))
}

async fn revoke(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.auth.revoke_guest_link(&a, &id)? {
        return Err(super::not_found("guest link"));
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct RedeemReq {
    code: String,
    pin: Option<String>,
}

async fn redeem(State(s): State<AppState>, ClientIp(ip): ClientIp, headers: HeaderMap, Json(r): Json<RedeemReq>) -> Result<Json<Value>, Response> {
    let auth = s.auth.clone();
    let relay = via_relay(&headers);
    let res = tokio::task::spawn_blocking(move || auth.redeem_guest_link(&r.code, r.pin.as_deref(), &ip, relay)).await.map_err(|e| blocking_err(e).into_response())?;
    match res {
        Ok(red) => Ok(Json(json!({ "token": red.token, "user": red.user, "link": { "name": red.link.name, "expires_at": red.link.expires_at, "kiosk": red.link.kiosk, "chat": red.link.chat } }))),
        Err(e) if e.downcast_ref::<PinRequired>().is_some() => Err((StatusCode::UNAUTHORIZED, Json(json!({ "error": "pin_required", "code": "pin_required", "pin_required": true, "message": e.to_string() }))).into_response()),
        Err(e) => {
            let m = e.to_string();
            let status = if m.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::UNAUTHORIZED };
            Err(ApiError(status, m).into_response())
        }
    }
}

/// Admin preview of a user's permissions. Read-only: evaluates the same compiled
/// permissions every request uses, never signs in as the user.
async fn view_as(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let u = s.auth.user(&id).ok_or_else(|| super::not_found("user"))?;
    let p = s.principal(&u);
    let mut v = crate::auth::perm::visibility(&s.hub, &p);
    v["user"] = json!({ "id": u.id, "name": u.display_name(), "role": u.role, "expired": u.expired() });
    Ok(Json(v))
}
