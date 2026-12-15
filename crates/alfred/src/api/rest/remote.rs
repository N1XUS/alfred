use super::*;

// ------------------------------------------------------------------ remote

pub(super) async fn remote_info(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(s.remote.info())
}

#[derive(Deserialize)]
pub(super) struct RemoteReq {
    enabled: bool,
    #[serde(default)]
    relay_url: String,
    /// Relay registration token (omit to keep, "" to clear).
    registration_token: Option<String>,
}

pub(super) async fn put_remote(State(s): State<AppState>, _a: Admin, Json(r): Json<RemoteReq>) -> ApiResult<Json<Value>> {
    Ok(Json(s.remote.configure(r.enabled, r.relay_url, r.registration_token)?))
}

/// Admins: full status with logs; others the summary (no paths, versions or logs).
pub(super) async fn cloudflare_info(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let cf = &s.remote.cloudflare;
    Json(if u.0.role.is_admin() { cf.info(true) } else { cf.summary() })
}

#[derive(Deserialize)]
pub(super) struct CloudflareReq {
    enabled: Option<bool>,
    /// Write-only: omit to keep, "" to clear. Never returned.
    token: Option<String>,
    /// `https://home.example.com` (omit to keep, "" to clear).
    public_url: Option<String>,
    /// Absolute path to cloudflared (omit to keep, "" = search PATH).
    binary_path: Option<String>,
}

pub(super) async fn put_cloudflare(State(s): State<AppState>, a: Admin, Json(r): Json<CloudflareReq>) -> Result<Json<Value>, crate::api::MsgApiError> {
    // The cloudflared path names a program the hub runs: changing it is owner-only.
    // Admins may resend the current value (the settings form always includes it).
    if let Some(p) = r.binary_path.as_deref() {
        if a.0.role != crate::auth::Role::Owner {
            let wanted = crate::remote::cloudflare::normalize_binary_path(p).map_err(|e| crate::api::MsgApiError(StatusCode::BAD_REQUEST, e))?;
            let current = s.remote.cloudflare.info(false)["binary_path"].as_str().map(str::to_owned);
            if wanted != current {
                tracing::warn!("cloudflare tunnel: {} (not the owner) tried to change the cloudflared path", a.0.username);
                return Err(crate::api::MsgApiError::msg(StatusCode::FORBIDDEN, crate::i18n::Msg::new("remote.cloudflare.error.binary_path_owner")));
            }
        }
    }
    let v = s.remote.cloudflare.configure(r.enabled, r.token, r.public_url, r.binary_path).map_err(|e| crate::api::MsgApiError(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("cloudflare tunnel: settings changed by {}", a.0.username);
    Ok(Json(v))
}

pub(super) async fn cloudflare_restart(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    s.remote.cloudflare.start();
    Json(s.remote.cloudflare.info(true))
}

pub(super) async fn cloudflare_test(State(s): State<AppState>, _a: Admin) -> Result<Json<Value>, crate::api::MsgApiError> {
    Ok(Json(s.remote.cloudflare.test_public().await.map_err(|e| crate::api::MsgApiError(StatusCode::BAD_REQUEST, e))?))
}

#[derive(Deserialize, Default)]
pub(super) struct PairReq {
    #[serde(default)]
    name: String,
    /// Used when remote access is not connected (LAN pairing): the UI's own URL.
    base_url: Option<String>,
}

pub(super) async fn remote_pair(State(s): State<AppState>, u: CurrentUser, body: Option<Json<PairReq>>) -> ApiResult<Json<Value>> {
    if u.0.role <= crate::auth::Role::Restricted {
        return Err(ApiError(StatusCode::FORBIDDEN, "this account cannot pair devices".into()));
    }
    let r = body.map(|b| b.0).unwrap_or_default();
    let name = Some(r.name).filter(|n| !n.is_empty()).unwrap_or_else(|| "Paired phone".into());
    let lan = r.base_url.and_then(|b| url::Url::parse(b.trim()).ok()).filter(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some()).map(|mut u| {
        u.set_fragment(None);
        u.set_query(None);
        u.to_string()
    });
    let (base, remote) = match s.remote.public_url() {
        Some(p) => (p, true),
        None => (lan.ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "remote access is not connected; pass base_url for LAN pairing".into()))?, false),
    };
    let token = s.auth.issue(&u.0.id, &name, TokenKind::LongLived)?;
    Ok(Json(json!({ "url": format!("{base}#token={token}"), "token": token, "remote": remote })))
}
