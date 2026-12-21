//! Phone app API (docs/mobile-api.md): pairing QR, registration, Settings › Phones (list, rename,
//! revoke, test push), phone settings (admin), own location privacy, and the encrypted webhook.

use super::{bearer, via_relay, Admin, ApiError, ApiResult, AppState, ClientIp, CurrentUser, MsgApiError};
use crate::auth::TokenKind;
use crate::core::privacy::Visibility;
use crate::mobile::{push::Note, Mobile, RegisterReq, Settings};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::{header, request::Parts, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

/// Largest webhook body (bytes).
const WEBHOOK_MAX_BYTES: usize = 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mobile/pair", post(pair))
        .route("/api/mobile/pair/lookup", post(lookup))
        .route("/api/mobile/pair/status", get(pair_status))
        .route("/api/mobile/register", post(register))
        .route("/api/mobile/registration", get(registration))
        .route("/api/mobile/devices", get(devices))
        .route("/api/mobile/devices/{id}", patch(update).delete(revoke))
        .route("/api/mobile/devices/{id}/test", post(test_push))
        .route("/api/mobile/settings", get(get_settings).put(put_settings))
        .route("/api/mobile/privacy", get(get_privacy).put(put_privacy))
        .route("/api/mobile/webhook/{webhook_id}", post(webhook).layer(axum::extract::DefaultBodyLimit::max(WEBHOOK_MAX_BYTES)))
}

fn mobile(s: &AppState) -> std::sync::Arc<Mobile> {
    Mobile::of(&s.hub)
}

#[derive(Deserialize, Default)]
struct PairReq {
    /// Admins: add a phone for this user (default: yourself).
    #[serde(default)]
    user_id: Option<String>,
    /// The address the phone uses at home (default: the address this request came to).
    #[serde(default)]
    local_url: Option<String>,
}

fn origin(headers: &HeaderMap) -> String {
    let host = headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or("alfred.local:8123");
    let proto = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http");
    format!("{proto}://{host}")
}

async fn pair(State(s): State<AppState>, CurrentUser(u): CurrentUser, headers: HeaderMap, body: Option<Json<PairReq>>) -> Result<Json<Value>, MsgApiError> {
    let r = body.map(|b| b.0).unwrap_or_default();
    let target = match r.user_id.as_deref().filter(|id| *id != u.id) {
        Some(id) => s.auth.user(id).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "user not found".into()))?,
        None => u.clone(),
    };
    let local = r.local_url.filter(|l| l.starts_with("http://") || l.starts_with("https://")).unwrap_or_else(|| origin(&headers));
    Ok(Json(mobile(&s).create_pair(&u, &target, &local, s.remote.public_url())?))
}

#[derive(Deserialize)]
struct LookupReq {
    /// Hex SHA-256 of `alfred-pair-lookup-v1:` + the short code (docs/mobile-api.md › Short code).
    lookup: String,
}

/// Start pairing with a short code (no bearer): the QR payload of that session.
async fn lookup(State(s): State<AppState>, ip: ClientIp, body: Option<Json<LookupReq>>) -> Response {
    use crate::i18n::Msg;
    use crate::mobile::LookupError;
    let m = mobile(&s);
    let too_many = |secs: i64, msg: Msg| {
        let mut r = MsgApiError::msg(StatusCode::TOO_MANY_REQUESTS, msg).into_response();
        r.headers_mut().insert(header::RETRY_AFTER, secs.max(1).into());
        r
    };
    if !m.lookup_limit.allow(&crate::mobile::rate_key(&ip.0)) {
        return too_many(60, Msg::new("mobile.pair.short_wait").p("seconds", 60));
    }
    let req = body.map(|b| b.0.lookup).unwrap_or_default();
    match m.lookup_short(&req, &ip.0, chrono::Utc::now()) {
        Ok(payload) => Json(payload).into_response(),
        Err(LookupError::Invalid) => MsgApiError::msg(StatusCode::FORBIDDEN, Msg::new("mobile.pair.short_invalid")).into_response(),
        Err(LookupError::Wait(secs)) => too_many(secs, Msg::new("mobile.pair.short_wait").p("seconds", secs)),
        Err(LookupError::Locked(secs)) => too_many(secs, Msg::new("mobile.pair.short_locked").p("minutes", (secs + 59) / 60)),
    }
}

/// For the Add phone dialog: are short codes off (too many wrong attempts hub-wide)?
async fn pair_status(State(s): State<AppState>, CurrentUser(_u): CurrentUser) -> Json<Value> {
    Json(json!({ "short_locked_until": mobile(&s).short_locked_until(chrono::Utc::now()) }))
}

async fn register(State(s): State<AppState>, ip: ClientIp, Json(r): Json<RegisterReq>) -> Result<Json<Value>, MsgApiError> {
    let m = mobile(&s);
    if !m.register_limit.allow(&crate::mobile::rate_key(&ip.0)) {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many registration attempts; wait a minute".into()).into());
    }
    let out = m.register(r).await.map_err(|e| {
        let status = if crate::i18n::msg_of(&e).is_some() { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST };
        MsgApiError(status, e)
    })?;
    if let Some(n) = out.get("device_id").and_then(Value::as_str) {
        tracing::info!("phone paired: {n}");
    }
    Ok(Json(out))
}

/// The calling phone (bearer token of kind `mobile`).
struct PhoneToken(crate::mobile::Device);

impl FromRequestParts<AppState> for PhoneToken {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, ApiError> {
        let t = bearer(parts).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "missing token".into()))?;
        let (_, info) = s.auth.validate_request(&t, via_relay(&parts.headers)).map_err(|m| ApiError(StatusCode::UNAUTHORIZED, m.into()))?;
        if info.kind != TokenKind::Mobile {
            return Err(ApiError(StatusCode::FORBIDDEN, "only for the phone app".into()));
        }
        let d = mobile(s).by_token_id(&info.id).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "phone was removed".into()))?;
        Ok(PhoneToken(d))
    }
}

/// The phone's own registration (no secrets).
async fn registration(State(s): State<AppState>, PhoneToken(d): PhoneToken) -> Json<Value> {
    let m = mobile(&s);
    let mut v = d.public(s.auth.user(&d.user_id).map(|u| u.display_name()));
    v["hub_id"] = json!(m.hub_id);
    v["settings"] = json!({ "min_accuracy_m": m.settings().min_accuracy_m });
    // Current remote address (tunnel or relay), so a phone paired before remote access was set up
    // (or after it changed) picks it up without pairing again. `null` = no remote access.
    v["remote_url"] = json!(s.remote.public_url().map(|u| u.trim_end_matches('/').to_string()));
    Json(v)
}

async fn devices(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> Json<Value> {
    let list: Vec<Value> = mobile(&s).visible_to(&u).iter().map(|d| d.public(s.auth.user(&d.user_id).map(|x| x.display_name()))).collect();
    Json(json!(list))
}

fn managed(s: &AppState, u: &crate::auth::User, id: &str) -> ApiResult<crate::mobile::Device> {
    match mobile(s).device(id) {
        Some(d) if mobile(s).may_manage(u, &d) => Ok(d),
        _ => Err(ApiError(StatusCode::NOT_FOUND, "phone not found".into())),
    }
}

#[derive(Deserialize)]
struct UpdateReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    push_e2e: Option<bool>,
}

async fn update(State(s): State<AppState>, CurrentUser(u): CurrentUser, Path(id): Path<String>, Json(r): Json<UpdateReq>) -> ApiResult<Json<Value>> {
    let mut d = managed(&s, &u, &id)?;
    let m = mobile(&s);
    if let Some(n) = r.name {
        d = m.rename(&id, &n).await?;
    }
    if let Some(e) = r.push_e2e {
        d = m.set_push_e2e(&id, e).await?;
    }
    Ok(Json(d.public(s.auth.user(&d.user_id).map(|x| x.display_name()))))
}

async fn revoke(State(s): State<AppState>, CurrentUser(u): CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    managed(&s, &u, &id)?;
    mobile(&s).revoke(&id).await?;
    Ok(Json(json!({ "revoked": true })))
}

async fn test_push(State(s): State<AppState>, CurrentUser(u): CurrentUser, Path(id): Path<String>) -> Result<Json<Value>, MsgApiError> {
    managed(&s, &u, &id)?;
    let note = Note { title: Some("Alfred".into()), message: crate::i18n::Msg::new("mobile.push.test").en(), url: Some("#/".into()), ..Default::default() };
    Ok(Json(mobile(&s).push(&id, &note).await?))
}

async fn get_settings(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(mobile(&s).settings().public())
}

#[derive(Deserialize)]
struct SettingsReq {
    #[serde(flatten)]
    settings: Settings,
    /// Remove the stored `.p8` key.
    #[serde(default)]
    clear_key: bool,
}

async fn put_settings(State(s): State<AppState>, _a: Admin, Json(r): Json<SettingsReq>) -> ApiResult<Json<Value>> {
    Ok(Json(mobile(&s).save_settings(r.settings, r.clear_key)?.public()))
}

async fn get_privacy(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> Json<Value> {
    Json(json!({ "visibility": mobile(&s).visibility(&u.id) }))
}

#[derive(Deserialize)]
struct PrivacyReq {
    visibility: Visibility,
}

async fn put_privacy(State(s): State<AppState>, CurrentUser(u): CurrentUser, Json(r): Json<PrivacyReq>) -> ApiResult<Json<Value>> {
    mobile(&s).set_visibility(&u.id, r.visibility)?;
    Ok(Json(json!({ "visibility": r.visibility })))
}

/// The phone's id, token and rate limits are checked before the body is read.
async fn webhook(State(s): State<AppState>, ip: ClientIp, headers: HeaderMap, Path(webhook_id): Path<String>, body: axum::body::Body) -> impl IntoResponse {
    let m = mobile(&s);
    let remote = via_relay(&headers);
    let r = match crate::mobile::precheck_webhook(&m, &webhook_id, &ip.0, remote) {
        Err(r) => r,
        Ok(checked) => match axum::body::to_bytes(body, WEBHOOK_MAX_BYTES).await {
            Ok(body) => crate::mobile::handle_checked_webhook(&m, &webhook_id, checked, &body, remote).await,
            Err(_) => crate::mobile::Reply { status: 413, body: json!({ "error": "too_large", "message": "webhook body too large" }) },
        },
    };
    (StatusCode::from_u16(r.status).unwrap_or(StatusCode::BAD_REQUEST), Json(r.body))
}
