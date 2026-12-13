//! Persistent notifications (the UI inbox, `crate::core::notifications`), per signed-in user:
//! each sees the notices meant for them (`audience`); members dismiss / mark read for
//! themselves only, admins for everyone.
//! `GET /api/notifications` → `{notifications, unread}` (newest first), `POST /api/notifications
//! {message, title?, notification_id?, link?, audience?}`, `POST /api/notifications/{id}/dismiss`, `/{id}/read`,
//! `POST /api/notifications/read_all`, `POST /api/notifications/dismiss_all`. Changes fire
//! `persistent_notifications_updated` on the websocket.

use super::{not_found, ApiError, ApiResult, AppState, CurrentUser};
use crate::core::notifications::{Audience, NewNotification, Reader};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/notifications", get(list).post(create))
        .route("/api/notifications/read_all", post(read_all))
        .route("/api/notifications/dismiss_all", post(dismiss_all))
        .route("/api/notifications/{id}/dismiss", post(dismiss))
        .route("/api/notifications/{id}/read", post(read))
}

fn reader(u: &CurrentUser) -> Reader<'_> {
    Reader { user_id: &u.0.id, admin: u.0.role.is_admin() }
}

fn report(s: &AppState, r: Reader) -> Value {
    json!({ "notifications": s.hub.notifications.list_for(r), "unread": s.hub.notifications.unread_for(r) })
}

async fn list(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(report(&s, reader(&u)))
}

#[derive(Deserialize)]
struct Create {
    message: String,
    title: Option<String>,
    notification_id: Option<String>,
    link: Option<String>,
    /// `all` (default) | `admins` | `{"users": [ids]}`; anything but `all` needs an admin.
    #[serde(default)]
    audience: Audience,
}

async fn create(State(s): State<AppState>, u: CurrentUser, Json(b): Json<Create>) -> ApiResult<Json<Value>> {
    if u.0.role <= crate::auth::Role::Restricted {
        return Err(ApiError(StatusCode::FORBIDDEN, "this account cannot post notifications".into()));
    }
    if !b.audience.is_all() && !u.0.role.is_admin() {
        return Err(ApiError(StatusCode::FORBIDDEN, "only admins choose who sees a notification".into()));
    }
    if matches!(&b.audience, Audience::Users(ids) if ids.is_empty() || ids.iter().any(|id| s.auth.user(id).is_none())) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "audience: pick at least one existing user".into()));
    }
    if b.message.trim().is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "message required".into()));
    }
    if !u.0.role.is_admin() && b.notification_id.as_deref().is_some_and(|id| !s.hub.notifications.user_may_replace(id)) {
        return Err(ApiError(StatusCode::FORBIDDEN, "that notification cannot be replaced".into()));
    }
    let n = s.hub.notify_with(NewNotification {
        id: b.notification_id,
        title: b.title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Notification".into()),
        message: b.message,
        source: "api".into(),
        link: b.link,
        audience: b.audience,
        i18n: None,
    });
    Ok(Json(json!(n)))
}

async fn dismiss(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.notifications.dismiss_for(&id, reader(&u)) {
        return Err(not_found("notification"));
    }
    Ok(Json(report(&s, reader(&u))))
}

async fn read(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.notifications.list_for(reader(&u)).iter().any(|n| n.notification_id == id) {
        return Err(not_found("notification"));
    }
    s.hub.notifications.mark_read_for(Some(&id), reader(&u));
    Ok(Json(report(&s, reader(&u))))
}

async fn read_all(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    s.hub.notifications.mark_read_for(None, reader(&u));
    Json(report(&s, reader(&u)))
}

async fn dismiss_all(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    s.hub.notifications.dismiss_all_for(reader(&u));
    Json(report(&s, reader(&u)))
}
