//! Backups: list + status and make one now (admins); settings, download, upload and
//! restore (owner only: an archive holds every account's password hash and
//! two-factor secret, and restoring one replaces the accounts, owner included);
//! delete (admins). Restores are staged and applied on the restart that follows.
//!
//! Before onboarding (no account yet), `POST /api/onboarding/restore` takes an archive
//! straight from the first-run page: same size cap and restore path, the setup code
//! exactly when onboarding would need it, refused once any account exists.

use super::{Admin, ApiError, ApiResult, AppState, ClientIp, MsgApiError, Owner};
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
        .route("/api/onboarding/restore", post(onboarding_restore))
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
        [
            (header::CONTENT_TYPE, ctype.to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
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
    restart_soon(&s);
    Ok(Json(json!({ "restoring": name })))
}

/// Restart shortly after answering: the hub restores the staged archive before opening the database.
fn restart_soon(s: &AppState) {
    let hub = s.hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
        hub.trigger_shutdown();
    });
}

/// Header with the setup code (when onboarding would need it).
pub const SETUP_CODE_HEADER: &str = "x-alfred-setup-code";
/// Header with the archive password (percent-encoded UTF-8, as `encodeURIComponent` makes it).
pub const PASSWORD_HEADER: &str = "x-alfred-backup-password";

/// `POST /api/onboarding/restore`: raw body = the archive (≤ 1 GiB, streamed to disk).
async fn onboarding_restore(State(s): State<AppState>, ip: ClientIp, headers: axum::http::HeaderMap, body: Body) -> Result<Json<Value>, MsgApiError> {
    restore_before_onboarding(&s, &ip, &headers, body, backups::MAX_UPLOAD).await
}

fn header_str<'a>(h: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty())
}

/// Restore an uploaded archive on a hub nobody has set up yet. Order matters: no account
/// (403), setup code when remote (403 / 429), size (413), one restore at a time (409);
/// then the upload is streamed to disk, checked (password, `alfred.redb` inside) and staged,
/// and the hub restarts into it. Onboarding is refused while a restore is in progress.
pub(super) async fn restore_before_onboarding(
    s: &AppState,
    ip: &ClientIp,
    headers: &axum::http::HeaderMap,
    body: Body,
    max: u64,
) -> Result<Json<Value>, MsgApiError> {
    use crate::i18n::Msg;
    let already = || MsgApiError::msg(StatusCode::FORBIDDEN, Msg::new("onboarding.error.already"));
    if !s.auth.needs_onboarding() {
        return Err(already());
    }
    let local = super::rest::onboarding_local(ip, headers);
    s.auth.check_setup_code(header_str(headers, SETUP_CODE_HEADER), local, &ip.0).map_err(super::rest::setup_code_err)?;
    let too_large = Msg::new("backups.error.too_large").p("mb", max / 1024 / 1024);
    let declared = header_str(headers, axum::http::header::CONTENT_LENGTH.as_str()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > max) {
        return Err(MsgApiError::msg(StatusCode::PAYLOAD_TOO_LARGE, too_large));
    }
    s.auth.begin_restore().map_err(|e| {
        let restoring = crate::i18n::msg_of(&e).is_some_and(|m| m.key == "onboarding.error.restoring");
        MsgApiError(if restoring { StatusCode::CONFLICT } else { StatusCode::FORBIDDEN }, e)
    })?;
    let password = header_str(headers, PASSWORD_HEADER)
        .map(|v| url::form_urlencoded::parse(format!("p={v}").as_bytes()).next().map(|(_, p)| p.into_owned()).unwrap_or_default());
    let res = async {
        let up = super::upload::to_file(body, &backups::upload_temp(&s.hub), max, too_large).await?;
        if !s.auth.restore_still_allowed() {
            return Err(already());
        }
        let out = s.hub.config_dir.join(backups::PENDING);
        let tmp = up.path.clone();
        tokio::task::spawn_blocking(move || backups::prepare_restore(&tmp, password.as_deref(), &out))
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
        drop(up);
        Ok(())
    }
    .await;
    if let Err(e) = res {
        s.auth.end_restore();
        return Err(e);
    }
    tracing::warn!("restore before onboarding staged (from {}); restarting", ip.0);
    restart_soon(s);
    Ok(Json(json!({ "restoring": true })))
}
