//! Persistent notifications (the UI inbox, `crate::core::notifications`), for every signed-in user:
//! `GET /api/notifications` → `{notifications, unread}` (newest first), `POST /api/notifications
//! {message, title?, notification_id?, link?}`, `POST /api/notifications/{id}/dismiss`, `/{id}/read`,
//! `POST /api/notifications/read_all`, `POST /api/notifications/dismiss_all`. Changes fire
//! `persistent_notifications_updated` on the websocket.

use super::{not_found, ApiError, ApiResult, AppState, CurrentUser};
use crate::core::notifications::NewNotification;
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

fn report(s: &AppState) -> Value {
    json!({ "notifications": s.hub.notifications.list(), "unread": s.hub.notifications.unread() })
}

async fn list(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(report(&s))
}

#[derive(Deserialize)]
struct Create {
    message: String,
    title: Option<String>,
    notification_id: Option<String>,
    link: Option<String>,
}

async fn create(State(s): State<AppState>, _u: CurrentUser, Json(b): Json<Create>) -> ApiResult<Json<Value>> {
    if b.message.trim().is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "message required".into()));
    }
    let n = s.hub.notify_with(NewNotification {
        id: b.notification_id,
        title: b.title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Notification".into()),
        message: b.message,
        source: "api".into(),
        link: b.link,
    });
    Ok(Json(json!(n)))
}

async fn dismiss(State(s): State<AppState>, _u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.notifications.dismiss(&id) {
        return Err(not_found("notification"));
    }
    Ok(Json(report(&s)))
}

async fn read(State(s): State<AppState>, _u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.notifications.list().iter().any(|n| n.notification_id == id) {
        return Err(not_found("notification"));
    }
    s.hub.notifications.mark_read(Some(&id));
    Ok(Json(report(&s)))
}

async fn read_all(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    s.hub.notifications.mark_read(None);
    Json(report(&s))
}

async fn dismiss_all(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    s.hub.notifications.dismiss_all();
    Json(report(&s))
}
