//! Setup journey ("Next step" card, [`crate::journey`], docs/journey.md): `GET /api/journey[?secure=1]`,
//! `POST /api/journey/{id}/snooze | dismiss | restore`. Per user; members see only their own steps (`phone`),
//! restricted users and guests none (GET answers an empty list, the POSTs 403).

use super::{ApiError, ApiResult, AppState, CurrentUser};
use crate::journey::{self, Facts, Step};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Value;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/journey", get(view))
        .route("/api/journey/{id}/snooze", post(snooze))
        .route("/api/journey/{id}/dismiss", post(dismiss))
        .route("/api/journey/{id}/restore", post(restore))
}

#[derive(Deserialize, Default)]
struct ViewQ {
    /// The client's page is already secure (`window.isSecureContext`): the `secure_connection` step is done.
    #[serde(default)]
    secure: Option<String>,
}

fn facts(s: &AppState, user_id: &str, secure_client: bool) -> Facts {
    Facts::gather(&s.hub, user_id, s.ai.setup_ok(), secure_client)
}

/// `{next: {id} | null, steps: [{id, done, snoozed_until, dismissed}]}`; a new `next` is recorded as shown.
async fn view(State(s): State<AppState>, CurrentUser(u): CurrentUser, Query(q): Query<ViewQ>) -> ApiResult<Json<Value>> {
    let secure = matches!(q.secure.as_deref(), Some("1" | "true"));
    let f = facts(&s, &u.id, secure);
    let (st, next) = journey::next_for(&s.hub, &u.id, u.role, &f, chrono::Utc::now(), true);
    Ok(Json(st.view(next, u.role, &f)))
}

/// A step this user is offered (404 unknown, 403 not theirs).
fn step_for(u: &crate::auth::User, id: &str) -> ApiResult<Step> {
    let step = Step::parse(id).ok_or_else(|| super::not_found("journey step"))?;
    if !step.for_role(u.role) {
        return Err(ApiError(StatusCode::FORBIDDEN, "not a step for this account".into()));
    }
    Ok(step)
}

async fn change(s: &AppState, u: &crate::auth::User, id: &str, f: impl FnOnce(&mut journey::UserState, Step)) -> ApiResult<Json<Value>> {
    let step = step_for(u, id)?;
    let mut st = journey::load(&s.hub, &u.id);
    f(&mut st, step);
    journey::save(&s.hub, &u.id, &st)?;
    let facts = facts(s, &u.id, false);
    let (st, next) = journey::next_for(&s.hub, &u.id, u.role, &facts, chrono::Utc::now(), false);
    Ok(Json(st.view(next, u.role, &facts)))
}

/// "Not now": hidden for [`journey::SNOOZE_DAYS`] days.
async fn snooze(State(s): State<AppState>, CurrentUser(u): CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    change(&s, &u, &id, |st, step| st.snooze(step, chrono::Utc::now())).await
}

/// "Don't suggest this".
async fn dismiss(State(s): State<AppState>, CurrentUser(u): CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    change(&s, &u, &id, |st, step| st.dismiss(step)).await
}

/// Undo a dismiss (or snooze).
async fn restore(State(s): State<AppState>, CurrentUser(u): CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    change(&s, &u, &id, |st, step| st.restore(step)).await
}
