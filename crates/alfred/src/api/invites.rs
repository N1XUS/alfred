//! Member invites (docs/security.md "Invites", docs/api.md "Invites").
//!
//! `GET /api/invites` (admin) → open invites (never codes); `POST /api/invites` (admin)
//! `{role?, name?, days?}` → `{code, url, invite}` (code shown once; `url` uses the hub's
//! remote address when remote access is set up, else the page's origin); `DELETE
//! /api/invites/{id}` (admin). Public, for the accept page: `POST /api/invites/check
//! {code}` → `{name, role, expires_at, home}` and `POST /api/invites/accept {code,
//! username, password, language?}` → `{token, user}`. Unknown codes are throttled per
//! client address (login backoff → 429).

use super::{Admin, ApiError, AppState, MsgApiError, ReqCtx};
use crate::auth::audit::{kind, Outcome};
use crate::auth::{AcceptInvite, Invite, NewInvite};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/invites", get(list).post(create))
        .route("/api/invites/{id}", delete(revoke))
        .route("/api/invites/check", post(check))
        .route("/api/invites/accept", post(accept))
}

fn blocking_err(e: tokio::task::JoinError) -> MsgApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into()
}

/// `scheme://host[:port]` of a URL, when it is a plain http(s) origin.
fn origin_of(s: &str) -> Option<String> {
    let u = url::Url::parse(s.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    Some(u.origin().ascii_serialization())
}

/// Where the invited person opens the hub: the remote address when remote access is set up
/// (they are usually not at home), else the origin the admin's browser used.
fn base_url(s: &AppState, headers: &HeaderMap) -> Option<String> {
    // The remote address may carry a path prefix (relay): kept.
    if let Some(u) = s.remote.public_url().filter(|u| origin_of(u).is_some()) {
        return Some(u.trim().trim_end_matches('/').to_owned());
    }
    headers.get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()).and_then(origin_of)
}

/// The accept URL: the code in the fragment (never sent to a server, stripped on open).
pub fn invite_url(base: &str, code: &str) -> String {
    format!("{}/#invite={code}", base.trim_end_matches('/'))
}

fn role_word(i: &Invite) -> &'static str {
    i.role.as_str()
}

async fn list(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.auth.invites()))
}

async fn create(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, headers: HeaderMap, Json(r): Json<NewInvite>) -> Result<Json<Value>, MsgApiError> {
    let wanted = r.role.unwrap_or(crate::auth::Role::Member);
    let (code, inv) = match s.auth.create_invite(&a, &r) {
        Ok(x) => x,
        Err(e) => {
            if e.downcast_ref::<crate::auth::Forbidden>().is_some() {
                s.auth.audit.record(req.entry(kind::INVITE_CREATE, Outcome::Denied).user(&a).action(format!("role {}", wanted.as_str())).reason(e.to_string()));
            }
            return Err(e.into());
        }
    };
    let who = if inv.name.is_empty() { "someone".to_owned() } else { inv.name.clone() };
    s.auth.audit.record(req.entry(kind::INVITE_CREATE, Outcome::Ok).user(&a).target(&who).target_id(&inv.id).action(format!(
        "role {}, until {}",
        role_word(&inv),
        inv.expires_at.format("%Y-%m-%d %H:%M UTC")
    )));
    let url = base_url(&s, &headers).map(|b| invite_url(&b, &code));
    Ok(Json(json!({ "code": code, "url": url, "invite": inv })))
}

async fn revoke(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>) -> Result<Json<Value>, MsgApiError> {
    let Some(inv) = s.auth.revoke_invite(&a, &id)? else { return Err(super::not_found("invite").into()) };
    let who = if inv.name.is_empty() { "someone".to_owned() } else { inv.name.clone() };
    s.auth.audit.record(req.entry(kind::INVITE_REVOKE, Outcome::Ok).user(&a).target(who).target_id(&inv.id).action(format!("role {}", role_word(&inv))));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct CheckReq {
    code: String,
}

/// Errors of the public endpoints: 429 for the throttle, else 404 (one answer for
/// unknown / expired / revoked / used codes) or 400 (bad username, password, language).
fn public_err(e: anyhow::Error) -> MsgApiError {
    let status = match crate::i18n::msg_of(&e).map(|m| m.key) {
        Some("invites.error.too_many") => StatusCode::TOO_MANY_REQUESTS,
        Some("invites.error.invalid") => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_REQUEST,
    };
    MsgApiError(status, e)
}

async fn check(State(s): State<AppState>, req: ReqCtx, Json(r): Json<CheckReq>) -> Result<Json<Value>, MsgApiError> {
    let inv = s.auth.check_invite(&r.code, &req.ip).map_err(public_err)?;
    Ok(Json(json!({ "name": inv.name, "role": inv.role, "expires_at": inv.expires_at, "home": s.hub.core_config().location_name })))
}

async fn accept(State(s): State<AppState>, req: ReqCtx, Json(r): Json<AcceptInvite>) -> Result<Json<Value>, MsgApiError> {
    let auth = s.auth.clone();
    let ip = req.ip.clone();
    // Argon2 (hashing the new password) is CPU heavy on a Pi: off the async workers.
    let res = tokio::task::spawn_blocking(move || auth.accept_invite(&r, &ip)).await.map_err(blocking_err)?;
    match res {
        Ok(a) => {
            let who = if a.invite.name.is_empty() { a.user.username.clone() } else { a.invite.name.clone() };
            s.auth.audit.record(
                req.entry(kind::INVITE_ACCEPT, Outcome::Ok)
                    .surface("invite")
                    .user(&a.user)
                    .target(who)
                    .target_id(&a.invite.id)
                    .action(format!("role {}", role_word(&a.invite))),
            );
            Ok(Json(json!({ "token": a.token, "user": a.user })))
        }
        Err(e) => {
            let key = crate::i18n::msg_of(&e).map(|m| m.key);
            // Only refused codes are logged (a typo in the username is not an access event).
            if matches!(key, Some("invites.error.invalid" | "invites.error.too_many")) {
                let reason = if key == Some("invites.error.too_many") { "too many attempts" } else { "invalid, expired or revoked invite" };
                s.auth.audit.record_limited(
                    &format!("invite|{}", req.ip),
                    req.entry(kind::INVITE_ACCEPT, Outcome::Failed).surface("invite").target("unknown invite").reason(reason),
                );
            }
            Err(public_err(e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_and_urls() {
        assert_eq!(origin_of("https://home.example.test/some/path").as_deref(), Some("https://home.example.test"));
        assert_eq!(origin_of("http://192.168.1.5:8123").as_deref(), Some("http://192.168.1.5:8123"));
        for bad in ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "https://user:pw@x.test", "not a url", "null"] {
            assert_eq!(origin_of(bad), None, "{bad}");
        }
        assert_eq!(invite_url("https://h.test/", "abc"), "https://h.test/#invite=abc");
    }
}
