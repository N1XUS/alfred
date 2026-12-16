//! Guest links and "view as" (user-roles phase 2, docs/api.md "Guest links").
//!
//! `GET /api/guest_links` (admin) → links (never codes or PINs), `POST /api/guest_links`
//! (admin) → `{code, link}` (code shown once), `DELETE /api/guest_links/{id}` (admin:
//! ends the link's sessions), `POST /api/guest/redeem {code, pin?}` (no auth) →
//! `{token, user, link}` or 401 `{pin_required: true}`. `GET /api/users/{id}/view_as`
//! (admin): what that user may see and do, evaluated read-only (no token is minted).

use super::{Admin, ApiError, ApiResult, AppState, ReqCtx};
use crate::auth::audit::{kind, Outcome};
use crate::auth::guest::PinRequired;
use crate::auth::NewGuestLink;
use axum::extract::{Path, State};
use axum::http::StatusCode;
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

/// `kiosk, chat, from away, single use, PIN` — the link's options for the access log.
fn link_flags(l: &crate::auth::GuestLink) -> String {
    let mut f = vec![format!("until {}", l.expires_at.format("%Y-%m-%d %H:%M UTC"))];
    for (on, name) in [(l.kiosk, "kiosk"), (l.chat, "chat"), (l.remote, "works from away"), (l.single_use, "single use"), (l.has_pin(), "PIN")] {
        if on {
            f.push(name.into());
        }
    }
    f.join(", ")
}

async fn create(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Json(r): Json<NewGuestLink>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let actor = a.clone();
    let (code, link) = tokio::task::spawn_blocking(move || auth.create_guest_link(&actor, &r)).await.map_err(blocking_err)??;
    let user = s.auth.user(&link.user_id);
    s.auth.audit.record(req.entry(kind::LINK_CREATE, Outcome::Ok).user(&a).target(&link.name).target_id(&link.id).action(link_flags(&link)));
    Ok(Json(json!({ "code": code, "link": link.view(0), "user": user })))
}

async fn revoke(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let name = s.auth.guest_links().into_iter().find(|l| l.id == id).map(|l| l.name);
    if !s.auth.revoke_guest_link(&a, &id)? {
        return Err(super::not_found("guest link"));
    }
    s.auth
        .audit
        .record(req.entry(kind::LINK_REVOKE, Outcome::Ok).user(&a).target(name.unwrap_or_default()).target_id(&id).action("link and its sessions ended"));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct RedeemReq {
    code: String,
    pin: Option<String>,
}

async fn redeem(State(s): State<AppState>, req: ReqCtx, Json(r): Json<RedeemReq>) -> Result<Json<Value>, Response> {
    let auth = s.auth.clone();
    let (relay, ip) = (req.relay, req.ip.clone());
    let had_pin = r.pin.as_deref().is_some_and(|p| !p.trim().is_empty());
    // The link the code belongs to (for the log; never the code itself).
    let link = s.auth.guest_link_by_code(&r.code);
    let res = tokio::task::spawn_blocking(move || auth.redeem_guest_link(&r.code, r.pin.as_deref(), &ip, relay))
        .await
        .map_err(|e| blocking_err(e).into_response())?;
    let entry = |o: Outcome| {
        let e = req.entry(kind::LINK_REDEEM, o).surface("link");
        match &link {
            Some(l) => e.target(&l.name).target_id(&l.id),
            None => e.target("unknown link"),
        }
    };
    match res {
        Ok(red) => {
            s.auth.audit.record(entry(Outcome::Ok).user(&red.user).action(if red.link.has_pin() { "with PIN" } else { "link only" }));
            Ok(Json(
                json!({ "token": red.token, "user": red.user, "link": { "name": red.link.name, "expires_at": red.link.expires_at, "kiosk": red.link.kiosk, "chat": red.link.chat } }),
            ))
        }
        Err(e) if e.downcast_ref::<PinRequired>().is_some() => {
            // No PIN sent yet: the screen asks for it. A wrong PIN is a failure.
            if had_pin {
                s.auth.audit.record(entry(Outcome::Failed).reason("wrong PIN"));
            }
            Err((StatusCode::UNAUTHORIZED, Json(json!({ "error": "pin_required", "code": "pin_required", "pin_required": true, "message": e.to_string() })))
                .into_response())
        }
        Err(e) => {
            let m = e.to_string();
            let status = if m.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::UNAUTHORIZED };
            let reason = if m.contains("too many") { "too many attempts" } else { m.as_str() };
            let key = format!("redeem|{}", req.ip);
            s.auth.audit.record_limited(&key, entry(Outcome::Failed).reason(reason));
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
