//! First-run setup interview (`crate::onboarding`): `GET /api/onboarding/interview` (current question),
//! `POST …` (answer), `POST …/back`, `POST …/skip {all}`, `POST …/restart`, `POST …/describe {text}` (free-form answer). Admin only.

use super::{Admin, ApiError, ApiResult, AppState};
use crate::core::Context;
use crate::onboarding::{self, Answer};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Value;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/onboarding/interview", get(current).post(answer))
        .route("/api/onboarding/interview/back", post(back))
        .route("/api/onboarding/interview/skip", post(skip))
        .route("/api/onboarding/interview/restart", post(restart))
        .route("/api/onboarding/interview/describe", post(describe))
}

fn bad(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

async fn current(State(s): State<AppState>, Admin(u): Admin) -> Json<Value> {
    Json(onboarding::get(&s.hub, Context::user(u.id)).await)
}

async fn answer(State(s): State<AppState>, Admin(u): Admin, Json(a): Json<Answer>) -> ApiResult<Json<Value>> {
    onboarding::answer(&s.hub, a, Context::user(u.id)).await.map(Json).map_err(bad)
}

async fn back(State(s): State<AppState>, Admin(u): Admin) -> ApiResult<Json<Value>> {
    onboarding::back(&s.hub, Context::user(u.id)).await.map(Json).map_err(bad)
}

#[derive(Deserialize, Default)]
struct SkipBody {
    #[serde(default)]
    all: bool,
}

async fn skip(State(s): State<AppState>, Admin(u): Admin, body: Option<Json<SkipBody>>) -> ApiResult<Json<Value>> {
    let all = body.map(|b| b.0.all).unwrap_or(false);
    onboarding::skip(&s.hub, all, Context::user(u.id)).await.map(Json).map_err(bad)
}

async fn restart(State(s): State<AppState>, Admin(u): Admin) -> ApiResult<Json<Value>> {
    onboarding::restart(&s.hub, Context::user(u.id)).await.map(Json).map_err(bad)
}

#[derive(Deserialize)]
struct DescribeBody {
    text: String,
}

async fn describe(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<DescribeBody>) -> ApiResult<Json<Value>> {
    onboarding::describe(&s.hub, &b.text, Context::user(u.id)).await.map(Json).map_err(bad)
}
