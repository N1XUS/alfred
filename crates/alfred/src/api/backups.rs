//! Backups: list + status and make one now (admins); settings, download, upload and
//! restore (owner only: an archive holds every account's password hash and
//! two-factor secret, and restoring one replaces the accounts, owner included);
//! delete (admins). Restores are staged and applied on the restart that follows.

use super::{Admin, ApiError, ApiResult, AppState, MsgApiError, Owner};
use crate::core::backups;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/backups", get(overview).post(create))
        .route("/api/backups/config", put(configure))
        .route("/api/backups/upload", post(upload))
        .route("/api/backups/{name}", get(download).delete(remove))
        .route("/api/backups/{name}/restore", post(restore))
}

fn overview_json(s: &AppState) -> Value {
    json!({
        "config": backups::public_config(&s.hub),
        "status": backups::status(&s.hub),
        "backups": backups::list(&s.hub),
    })
}

async fn overview(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(overview_json(&s))
}

async fn create(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    backups::run(&s.hub, false).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(Json(overview_json(&s)))
}

async fn configure(State(s): State<AppState>, _o: Owner, Json(patch): Json<Value>) -> Result<Json<Value>, MsgApiError> {
    backups::update_config(&s.hub, &patch)?;
    Ok(Json(overview_json(&s)))
}

async fn download(State(s): State<AppState>, _o: Owner, Path(name): Path<String>) -> ApiResult<Response> {
    let path = backups::path_of(&s.hub, &name)?;
    let f = tokio::fs::File::open(&path).await.map_err(|e| ApiError(StatusCode::NOT_FOUND, e.to_string()))?;
    let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(f));
    let ctype = if name.ends_with(".enc") { "application/octet-stream" } else { "application/gzip" };
    Ok((
        [(header::CONTENT_TYPE, ctype.to_owned()), (header::CONTENT_LENGTH, len.to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))],
        body,
    )
        .into_response())
}

async fn remove(State(s): State<AppState>, _a: Admin, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    backups::delete(&s.hub, &name)?;
    Ok(Json(overview_json(&s)))
}

/// Raw body = the archive, streamed to disk (never whole in RAM, #52), ≤ 1 GiB.
async fn upload(State(s): State<AppState>, _o: Owner, body: Body) -> Result<Json<Value>, MsgApiError> {
    let too_large = crate::i18n::Msg::new("backups.error.too_large").p("mb", backups::MAX_UPLOAD / 1024 / 1024);
    let up = super::upload::to_file(body, &backups::upload_temp(&s.hub), backups::MAX_UPLOAD, too_large).await?;
    let hub = s.hub.clone();
    let tmp = up.path.clone();
    let name = tokio::task::spawn_blocking(move || backups::save_upload(&hub, &tmp))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    drop(up);
    let mut v = overview_json(&s);
    v["uploaded"] = json!(name);
    Ok(Json(v))
}

#[derive(Deserialize, Default)]
struct RestoreReq {
    password: Option<String>,
}

/// Decrypt/check the archive now (so a wrong password fails here, not at boot),
/// stage it, then restart; the hub restores it before opening the database.
async fn restore(State(s): State<AppState>, _o: Owner, Path(name): Path<String>, body: Option<Json<RestoreReq>>) -> Result<Json<Value>, MsgApiError> {
    let req = body.map(|b| b.0).unwrap_or_default();
    backups::stage_restore(&s.hub, &name, req.password).await.map_err(|e| MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    tracing::warn!("restore of {name} staged; restarting");
    let hub = s.hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
        hub.trigger_shutdown();
    });
    Ok(Json(json!({ "restoring": name })))
}
