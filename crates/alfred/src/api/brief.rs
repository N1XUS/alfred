//! Daily brief (`crate::brief`): `GET /api/brief` (what Alfred did on its own, last 24 h), `POST /api/brief/seen`,
//! and for admins `POST /api/brief/undo {id}`, `/pause {automation}`, `/keep {automation}`, `PUT /api/brief/evening
//! {enabled?, at?, service?}`, `POST /api/brief/evening/send`; `GET /api/moves?hours=&domain=` (smart moves, `crate::moves`);
//! `GET /api/savings?period=week|month|year` (savings report + tips, `crate::savings`).

use super::{Admin, ApiError, ApiResult, AppState, CurrentUser};
use crate::core::{Context, Target};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Map, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/brief", get(brief))
        .route("/api/brief/seen", post(seen))
        .route("/api/brief/undo", post(undo))
        .route("/api/brief/pause", post(pause))
        .route("/api/brief/keep", post(keep))
        .route("/api/brief/evening", axum::routing::put(set_evening))
        .route("/api/brief/evening/send", post(send_evening))
        .route("/api/moves", get(moves))
        .route("/api/savings", get(savings))
}

#[derive(serde::Deserialize)]
struct MovesQuery {
    hours: Option<f64>,
    domain: Option<String>,
}

/// `GET /api/moves?hours=24&domain=heating`: smart moves (`crate::moves`) with what each saved.
async fn moves(State(s): State<AppState>, CurrentUser(u): CurrentUser, axum::extract::Query(q): axum::extract::Query<MovesQuery>) -> ApiResult<Json<Value>> {
    whole_home(&s, &u)?;
    let hours = q.hours.unwrap_or(24.0).clamp(1.0, (crate::moves::KEEP_DAYS * 24) as f64);
    let now = chrono::Utc::now();
    let list = crate::moves::between(&s.hub, now - chrono::Duration::minutes((hours * 60.0) as i64), now + chrono::Duration::minutes(1), q.domain.as_deref());
    Ok(Json(crate::moves::view(&s.hub, &list)))
}

#[derive(serde::Deserialize)]
struct SavingsQuery {
    period: Option<String>,
}

/// `GET /api/savings?period=month`: what Alfred saved and tips for saving more (`crate::savings`).
async fn savings(
    State(s): State<AppState>,
    CurrentUser(u): CurrentUser,
    axum::extract::Query(q): axum::extract::Query<SavingsQuery>,
) -> ApiResult<Json<Value>> {
    whole_home(&s, &u)?;
    crate::savings::view(&s.hub, q.period.as_deref().unwrap_or("week"), chrono::Utc::now())
        .map(Json)
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

async fn set_evening(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "set_evening", b, u.id).await
}

async fn send_evening(State(s): State<AppState>, Admin(u): Admin) -> ApiResult<Json<Value>> {
    call(&s, "send_evening", Map::new(), u.id).await
}

async fn call(s: &AppState, service: &str, data: Map<String, Value>, user: String) -> ApiResult<Json<Value>> {
    s.hub
        .call_service("brief", service, Target::default(), data, Context::user(user))
        .await
        .map(|r| Json(r.response))
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

/// The brief, moves and savings describe the whole home: users scoped to some rooms
/// (restricted users, guests) don't get them.
fn whole_home(s: &AppState, u: &crate::auth::User) -> ApiResult<()> {
    if !s.principal(u).all_scope() {
        return Err(ApiError(StatusCode::FORBIDDEN, "needs access to the whole home".into()));
    }
    Ok(())
}

async fn brief(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> ApiResult<Json<Value>> {
    whole_home(&s, &u)?;
    let p = s.principal(&u);
    let Json(mut v) = call(&s, "get", Map::new(), u.id.clone()).await?;
    // Entries that changed something the caller cannot see (a denied room, cameras,
    // presence) are left out: their text names it.
    if !p.is_admin() {
        if let Some(items) = v.get_mut("items").and_then(Value::as_array_mut) {
            items.retain(|i| i["changes"].as_array().is_none_or(|c| c.iter().all(|c| c["entity_id"].as_str().is_none_or(|e| p.can_view(e)))));
        }
    }
    Ok(Json(v))
}

async fn seen(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> ApiResult<Json<Value>> {
    call(&s, "seen", Map::new(), u.id).await
}

async fn undo(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "undo", b, u.id).await
}

async fn pause(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "pause", b, u.id).await
}

async fn keep(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    call(&s, "keep", b, u.id).await
}
