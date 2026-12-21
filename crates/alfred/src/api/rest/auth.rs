use super::*;

// ------------------------------------------------------------------ auth

/// Random per hub process: lets a client see that the hub restarted without learning when
/// it started (`/api/health` without sign-in).
static BOOT_ID: once_cell::sync::Lazy<String> = once_cell::sync::Lazy::new(|| {
    use rand::RngCore;
    let mut b = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
});

pub(super) async fn health(State(s): State<AppState>, Query(q): Query<HashMap<String, String>>, req: axum::extract::Request) -> Json<Value> {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    let headers = req.headers();
    // Not "ok" in safe mode, so the update helper rolls back a build that only starts that way.
    let status = if crate::keepalive::is_safe_mode() { "safe_mode" } else { "ok" };
    let mut v = json!({ "status": status, "boot_id": *BOOT_ID });
    // Version and uptime only for a signed-in caller (an anonymous one learns nothing to match against known issues).
    let signed_in = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")))
        .is_some_and(|t| s.auth.validate_request(t.trim(), crate::api::via_relay(headers)).is_ok());
    if signed_in {
        v["version"] = json!(s.hub.version);
        v["uptime_s"] = json!(s.hub.started_at.elapsed().as_secs());
    }
    // Cloudflare "test from outside": echo the nonce only while that self-test runs.
    let cf = &s.remote.cloudflare;
    if let Some(n) = q.get("tunnel_nonce").filter(|n| cf.answer_nonce(n)) {
        v["tunnel_nonce"] = json!(n);
        let on_origin = req.extensions().get::<crate::remote::cloudflare::TunnelOrigin>().is_some();
        v["via_cloudflare"] = json!(crate::remote::cloudflare::connecting_ip(headers, peer, cf.enabled(), on_origin).is_some());
    }
    Json(v)
}

/// Onboarding from this machine needs no setup code. A tunnel (relay, cloudflared) or a
/// reverse proxy on this machine connects from loopback too: any forwarding header makes
/// the request remote, even when the proxy is not in `trusted_proxies`.
pub(in crate::api) fn onboarding_local(ip: &ClientIp, headers: &axum::http::HeaderMap) -> bool {
    ip.is_loopback() && !crate::api::via_relay(headers) && !["x-forwarded-for", "forwarded", "x-real-ip"].iter().any(|h| headers.contains_key(*h))
}

/// A time zone the hub knows (IANA name), else 400 with a hub message.
pub(super) fn check_time_zone(tz: &str) -> Result<(), MsgApiError> {
    if tz.parse::<chrono_tz::Tz>().is_err() {
        return Err(MsgApiError::msg(StatusCode::BAD_REQUEST, crate::i18n::Msg::new("config.error.time_zone").p("tz", tz.to_owned())));
    }
    Ok(())
}

pub(super) async fn onboarding_status(State(s): State<AppState>, ip: ClientIp, headers: axum::http::HeaderMap) -> Json<Value> {
    let needs = s.auth.needs_onboarding();
    let local = onboarding_local(&ip, &headers);
    // Before the owner exists the setup page offers to switch to the hub's HTTPS listener (location, microphone and
    // notifications need a secure page). The port is not a secret: the CA itself is public at /api/tls/ca.crt.
    let https_port = if needs { crate::tls::current().map(|t| t.port()) } else { None };
    Json(json!({ "needs_onboarding": needs, "setup_code_required": needs && !local, "https_port": https_port }))
}

#[derive(Deserialize)]
pub(super) struct OnboardReq {
    username: String,
    password: String,
    #[serde(default)]
    name: String,
    /// One-time code from the hub's log; optional for requests from this machine.
    setup_code: Option<String>,
    location_name: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    time_zone: Option<String>,
    unit_system: Option<String>,
    /// UI language picked in the first step: the owner's language and the hub default.
    language: Option<String>,
}

pub(super) async fn onboard(
    State(s): State<AppState>,
    ip: ClientIp,
    headers: axum::http::HeaderMap,
    Json(r): Json<OnboardReq>,
) -> Result<Json<Value>, MsgApiError> {
    if !s.auth.needs_onboarding() {
        return Err(ApiError(StatusCode::FORBIDDEN, "already onboarded".into()).into());
    }
    // Checked before the account exists: a bad request must not use up onboarding.
    if let Some(tz) = r.time_zone.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        check_time_zone(tz)?;
    }
    if r.latitude.is_some_and(|v| !(-90.0..=90.0).contains(&v)) || r.longitude.is_some_and(|v| !(-180.0..=180.0).contains(&v)) {
        return Err(MsgApiError::msg(StatusCode::BAD_REQUEST, crate::i18n::Msg::new("config.error.coordinates")));
    }
    let language = crate::i18n::normalize_opt(r.language.as_deref()).map_err(|e| MsgApiError(StatusCode::BAD_REQUEST, e))?;
    let auth = s.auth.clone();
    let local = onboarding_local(&ip, &headers);
    // Wrong setup codes are throttled per address (the code is short enough to guess at).
    s.auth.check_setup_code(r.setup_code.as_deref(), local, &ip.0).map_err(setup_code_err)?;
    let (username, password, name, code) = (r.username.clone(), r.password.clone(), r.name.clone(), r.setup_code.clone());
    let u = tokio::task::spawn_blocking(move || auth.onboard(&username, &password, &name, code.as_deref(), local))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| {
            let m = format!("{e:#}");
            let status = if crate::i18n::msg_of(&e).is_some_and(|m| m.key == "onboarding.error.restoring") {
                StatusCode::CONFLICT
            } else if m.contains("already onboarded") || m.contains("setup code") {
                StatusCode::FORBIDDEN
            } else if e.downcast_ref::<crate::auth::HashBusy>().is_some() {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::BAD_REQUEST
            };
            MsgApiError(status, e)
        })?;
    let mut c = s.hub.core_config();
    if let Some(v) = r.location_name {
        c.location_name = v;
    }
    if let (Some(lat), Some(lon)) = (r.latitude, r.longitude) {
        (c.latitude, c.longitude, c.location_confirmed) = (lat, lon, true);
    }
    if let Some(v) = r.time_zone.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
        c.time_zone = v;
    }
    if let Some(v) = r.unit_system {
        c.unit_system = v;
    }
    if language.is_some() {
        c.language = language.clone();
    }
    s.hub.set_core_config(c)?;
    let u = match language {
        Some(l) => s.auth.set_language(&u.id, Some(&l))?,
        None => u,
    };
    let token = s.auth.issue(&u.id, "Onboarding", TokenKind::Session)?;
    Ok(Json(json!({ "token": token, "user": u })))
}

/// A refused setup code (onboarding, restore before onboarding): 429 while throttled, else 403.
pub(in crate::api) fn setup_code_err(e: anyhow::Error) -> MsgApiError {
    let throttled = crate::i18n::msg_of(&e).is_some_and(|m| m.key == "invites.error.too_many");
    MsgApiError(if throttled { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::FORBIDDEN }, e)
}

#[derive(Deserialize)]
pub(super) struct LoginReq {
    username: String,
    password: String,
}

pub(super) async fn login(State(s): State<AppState>, req: ReqCtx, Json(r): Json<LoginReq>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let trusted = auth.is_trusted_network(&req.ip, req.relay);
    let ip = req.ip.clone();
    let username = r.username.trim().to_lowercase();
    // Argon2 is CPU heavy (esp. on a Pi): keep it off the async workers.
    let res = tokio::task::spawn_blocking(move || auth.login(&r.username, &r.password, &ip, trusted))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match res {
        Ok(Login::Token(token, user)) => {
            s.auth.audit.record(req.entry(kind::SIGN_IN, Outcome::Ok).user(&user).action(if trusted { "password (home network)" } else { "password" }));
            Ok(Json(json!({ "token": token, "user": user })))
        }
        Ok(Login::Mfa(challenge)) => Ok(Json(json!({ "mfa_required": true, "mfa_token": challenge }))),
        Err(e) => {
            // Name the account only when it exists (a password typed into the user field stays out of the log).
            let known = s.auth.users().into_iter().find(|u| u.username == username);
            let e2 = req.entry(kind::SIGN_IN, Outcome::Failed).action("password").reason(if e.to_string().contains("too many") {
                "too many attempts"
            } else {
                "wrong username or password"
            });
            s.auth.audit.record(match &known {
                Some(u) => e2.user(u),
                None => e2.target("unknown account"),
            });
            Err(login_error(e))
        }
    }
}

pub(super) fn login_error(e: anyhow::Error) -> ApiError {
    let m = e.to_string();
    ApiError(if m.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::UNAUTHORIZED }, m)
}

#[derive(Deserialize)]
pub(super) struct MfaLoginReq {
    mfa_token: String,
    code: String,
}

/// Second login step: authenticator code or recovery code.
pub(super) async fn login_mfa(State(s): State<AppState>, req: ReqCtx, Json(r): Json<MfaLoginReq>) -> ApiResult<Json<Value>> {
    let pending = s.auth.challenge_user(&r.mfa_token).and_then(|id| s.auth.user(&id));
    match s.auth.login_mfa(&r.mfa_token, &r.code, &req.ip) {
        Ok((token, user)) => {
            s.auth.audit.record(req.entry(kind::SIGN_IN, Outcome::Ok).user(&user).action("password + two-factor"));
            Ok(Json(json!({ "token": token, "user": user })))
        }
        Err(e) => {
            let m = e.to_string();
            let reason = if m.contains("too many") {
                "too many attempts"
            } else if m.contains("expired") {
                "sign-in expired"
            } else {
                "wrong two-factor code"
            };
            let entry = req.entry(kind::SIGN_IN, Outcome::Failed).action("two-factor").reason(reason);
            s.auth.audit.record(match &pending {
                Some(u) => entry.user(u),
                None => entry,
            });
            Err(login_error(e))
        }
    }
}

pub(super) async fn mfa_status(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let left = s.auth.mfa_recovery_left(&u.0.id);
    Json(json!({ "enabled": left.is_some(), "recovery_codes_left": left }))
}

pub(super) async fn mfa_setup(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    let (secret, uri) = s.auth.mfa_setup(&u.0.id)?;
    Ok(Json(json!({ "secret": secret, "uri": uri })))
}

#[derive(Deserialize)]
pub(super) struct MfaCodeReq {
    code: String,
}

pub(super) async fn mfa_enable(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<MfaCodeReq>) -> ApiResult<Json<Value>> {
    let codes = s.auth.mfa_enable(&u.0.id, &r.code)?;
    s.auth.audit.record(req.entry(kind::MFA_CHANGE, Outcome::Ok).user(&u.0).target(u.0.display_name()).action("two-factor on"));
    Ok(Json(json!({ "recovery_codes": codes })))
}

pub(super) async fn mfa_recovery_codes(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<MfaCodeReq>) -> ApiResult<Json<Value>> {
    let codes = s.auth.mfa_recovery_codes(&u.0.id, &r.code, &req.ip)?;
    Ok(Json(json!({ "recovery_codes": codes })))
}

pub(super) async fn mfa_disable(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<PasswordReq>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let (id, ip) = (u.0.id.clone(), req.ip.clone());
    let res = tokio::task::spawn_blocking(move || auth.mfa_disable(&id, &r.password, &ip))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let entry =
        req.entry(kind::MFA_CHANGE, if res.is_ok() { Outcome::Ok } else { Outcome::Failed }).user(&u.0).target(u.0.display_name()).action("two-factor off");
    s.auth.audit.record(if res.is_err() { entry.reason("wrong password") } else { entry });
    res?;
    Ok(Json(json!({})))
}

/// Admin: turn off a user's two-factor sign-in (lost phone and recovery codes).
/// Admins of other admins / the owner: owner only.
pub(super) async fn reset_user_mfa(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if a.id == id {
        return Err(ApiError(StatusCode::FORBIDDEN, "turn off your own two-factor sign-in under Account, with your password".into()));
    }
    s.auth.check_manage(&a, &id)?;
    s.auth.mfa_reset(&id)?;
    let name = s.auth.user(&id).map(|u| u.display_name()).unwrap_or_default();
    s.auth.audit.record(req.entry(kind::MFA_CHANGE, Outcome::Ok).user(&a).target(name).target_id(&id).action("two-factor reset by an admin"));
    Ok(Json(json!({})))
}

pub(super) fn trusted_networks_view(s: &AppState, ip: &str, headers: &axum::http::HeaderMap) -> Value {
    let relay = crate::api::via_relay(headers);
    json!({ "networks": s.auth.trusted_networks(), "your_ip": ip, "via_relay": relay, "trusted_here": s.auth.is_trusted_network(ip, relay) })
}

/// Admin: home networks where two-factor sign-in is skipped, plus where the caller is.
pub(super) async fn trusted_networks(State(s): State<AppState>, _a: Admin, ClientIp(ip): ClientIp, headers: axum::http::HeaderMap) -> Json<Value> {
    Json(trusted_networks_view(&s, &ip, &headers))
}

#[derive(Deserialize)]
pub(super) struct TrustedNetworksReq {
    networks: Vec<String>,
}

pub(super) async fn put_trusted_networks(
    State(s): State<AppState>,
    _a: Admin,
    ClientIp(ip): ClientIp,
    headers: axum::http::HeaderMap,
    Json(r): Json<TrustedNetworksReq>,
) -> ApiResult<Json<Value>> {
    s.auth.set_trusted_networks(r.networks)?;
    Ok(Json(trusted_networks_view(&s, &ip, &headers)))
}

/// Admin: login sources with recent failures and their current backoff.
pub(super) async fn blocked(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.auth.blocked()))
}

pub(super) async fn unblock(State(s): State<AppState>, _a: Admin, Path(key): Path<String>) -> Json<Value> {
    Json(json!({ "cleared": s.auth.unblock(&key) }))
}

pub(super) async fn logout(State(s): State<AppState>, req: ReqCtx) -> ApiResult<Json<Value>> {
    if let Some(t) = &req.token {
        let user = s.auth.token_info(t).and_then(|i| s.auth.user(&i.user_id));
        // A failed delete leaves the token valid, so the sign-out must fail.
        s.auth.revoke_raw(t).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("sign-out failed: {e}")))?;
        if let Some(u) = user {
            s.auth.audit.record(req.entry(kind::SIGN_OUT, Outcome::Ok).user(&u));
        }
    }
    Ok(Json(json!({})))
}

/// The signed-in user plus a capability summary (the UI hides what the role can't use).
pub(super) async fn me(State(s): State<AppState>, u: CurrentUser, headers: axum::http::HeaderMap) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut v = json!(u.0);
    // Opened from a guest link: the UI shows kiosk mode / hides chat accordingly.
    if let Some(l) = bearer_from_headers(&headers).and_then(|t| s.auth.link_session(&t)) {
        let exp = s.auth.token_info(bearer_from_headers(&headers).as_deref().unwrap_or_default()).and_then(|t| t.expires_at);
        v["session"] = json!({ "guest_link": l.link_id, "kiosk": l.kiosk, "chat": l.chat, "expires_at": exp });
    }
    v["capabilities"] = json!({
        "configure": p.has(Cap::Configure),
        "admin": p.has(Cap::Admin),
        "approve": p.has(Cap::Approve),
        "owner": p.has(Cap::Owner),
        "sensitive": p.has(Cap::Sensitive),
        "all_entities": p.all_scope(),
    });
    // The language the UI shows: own choice while enabled, else the hub's, else en.
    let lang = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
    v["locale"] = json!(s.hub.core_config().resolve_language(u.0.language.as_deref(), lang));
    Json(v)
}

#[derive(Deserialize)]
pub(super) struct MePatch {
    /// Absent = unchanged; `null` / "" = follow the hub default.
    #[serde(default, deserialize_with = "double_option")]
    language: Option<Option<String>>,
    /// Theme / accent / mode (docs/themes.md). Absent = unchanged; `null` = follow the hub default.
    #[serde(default, deserialize_with = "double_option")]
    appearance: Option<Option<crate::themes::Appearance>>,
}

/// Self-service preferences (UI / assistant language, appearance). Guests and restricted users too
/// (a guest's appearance is ignored by the UI: guests see the hub default).
pub(super) async fn patch_me(State(s): State<AppState>, u: CurrentUser, Json(r): Json<MePatch>) -> ApiResult<Json<Value>> {
    let cfg = s.hub.core_config();
    let bad = |e: anyhow::Error| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let mut user = u.0.clone();
    if let Some(lang) = r.language {
        let code = crate::i18n::normalize_opt(lang.as_deref()).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
        if code.as_deref().is_some_and(|c| !cfg.enabled_languages().contains(&c)) {
            return Err(ApiError(StatusCode::BAD_REQUEST, "this language is not enabled on the hub (Settings › General › Languages)".into()));
        }
        user = s.auth.set_language(&u.0.id, code.as_deref()).map_err(bad)?;
    }
    if let Some(a) = r.appearance {
        let a = match a {
            Some(a) => Some(crate::themes::validate_appearance(&crate::themes::load(&s.hub.storage), &a).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?),
            None => None,
        };
        user = s.auth.set_appearance(&u.0.id, a).map_err(bad)?;
    }
    let mut v = json!(user);
    v["locale"] = json!(cfg.resolve_language(user.language.as_deref(), None));
    Ok(Json(v))
}

/// Public (also before sign-in): the language the UI should start in for this browser
/// (hub `config.language`, else `Accept-Language`, else English) and the shipped languages.
/// A signed-in user's own `language` (from `/api/auth/me`) overrides `locale`.
pub(super) async fn i18n_info(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Json<Value> {
    let accept = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
    let cfg = s.hub.core_config();
    let enabled = cfg.enabled_languages();
    Json(json!({
        "locale": cfg.resolve_language(None, accept),
        "hub": cfg.language,
        // Every built-in language (catalogs are all embedded); `enabled`: offered in the pickers.
        "locales": crate::i18n::LOCALES.iter().map(|l| json!({ "code": l.code, "name": l.native, "dir": if l.rtl { "rtl" } else { "ltr" }, "enabled": enabled.contains(&l.code) })).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
pub(super) struct PasswordReq {
    password: String,
}

#[derive(Deserialize)]
pub(super) struct ChangePasswordReq {
    password: String,
    /// The current password: a stolen session alone must not take the account over.
    #[serde(default)]
    current_password: String,
}

pub(super) async fn change_password(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<ChangePasswordReq>) -> ApiResult<Json<Value>> {
    // Guest accounts (and guest-link sessions) never get a password of their own: a
    // password sign-in would escape the link's limits and outlive its revocation.
    let link = req.token.as_deref().and_then(|t| s.auth.token_info(t)).is_some_and(|i| i.link.is_some());
    if u.0.role == crate::auth::Role::Guest || link {
        return Err(ApiError(StatusCode::FORBIDDEN, "guests cannot set a password".into()));
    }
    // Revokes every other session and long-lived token; the caller stays logged in.
    let keep = req.token.clone();
    let auth = s.auth.clone();
    let (id, ip) = (u.0.id.clone(), req.ip.clone());
    let res = tokio::task::spawn_blocking(move || {
        auth.verify_own_password(&id, &r.current_password, &ip)?;
        auth.set_password_keep(&id, &r.password, keep.as_deref())
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if let Err(e) = res {
        let msg = e.to_string();
        if msg.contains("wrong password") || msg.contains("too many") {
            s.auth.audit.record(
                req.entry(kind::PASSWORD_CHANGE, Outcome::Failed)
                    .user(&u.0)
                    .target(u.0.display_name())
                    .action("own password")
                    .reason(if msg.contains("too many") { "too many attempts" } else { "wrong current password" }),
            );
            return Err(ApiError(if msg.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::FORBIDDEN }, msg));
        }
        return Err(e.into());
    }
    s.auth.audit.record(req.entry(kind::PASSWORD_CHANGE, Outcome::Ok).user(&u.0).target(u.0.display_name()).action("own password; other sessions ended"));
    Ok(Json(json!({})))
}

pub(super) fn bearer_from_headers(h: &axum::http::HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")).map(|t| t.trim().to_owned())
}

/// Revoke all of the caller's tokens (sessions and long-lived) except the one used for
/// this request.
pub(super) async fn revoke_all(State(s): State<AppState>, u: CurrentUser, req: ReqCtx) -> ApiResult<Json<Value>> {
    let n = s.auth.revoke_all(&u.0.id, req.token.as_deref())?;
    s.auth.audit.record(req.entry(kind::TOKEN_REVOKE, Outcome::Ok).user(&u.0).target("every other session and token").action(format!("{n} revoked")));
    Ok(Json(json!({ "revoked": n })))
}

pub(super) async fn list_tokens(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(json!(s.auth.tokens(&u.0.id)))
}

#[derive(Deserialize)]
pub(super) struct NameReq {
    name: String,
}

pub(super) async fn create_token(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<NameReq>) -> ApiResult<Json<Value>> {
    // Restricted users and guests get no tokens (a token would outlive a guest link's revocation).
    if u.0.role <= crate::auth::Role::Restricted {
        s.auth.audit.record_limited(
            &format!("{}|token", u.0.id),
            req.entry(kind::TOKEN_CREATE, Outcome::Denied).user(&u.0).reason("this account cannot create access tokens"),
        );
        return Err(ApiError(StatusCode::FORBIDDEN, "this account cannot create access tokens".into()));
    }
    let name = if r.name.trim().is_empty() { "Token".to_owned() } else { r.name };
    let token = s.auth.issue(&u.0.id, &name, TokenKind::LongLived)?;
    let id = s.auth.tokens(&u.0.id).into_iter().find(|t| t.name == name && t.kind == TokenKind::LongLived).map(|t| t.id);
    s.auth.audit.record(req.entry(kind::TOKEN_CREATE, Outcome::Ok).user(&u.0).target(&name).action("long-lived token"));
    Ok(Json(json!({ "id": id, "name": name, "token": token })))
}

pub(super) async fn delete_token(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let name = s.auth.tokens(&u.0.id).into_iter().find(|t| t.id == id).map(|t| t.name);
    if !s.auth.revoke(&u.0.id, &id)? {
        return Err(not_found("token"));
    }
    s.auth.audit.record(req.entry(kind::TOKEN_REVOKE, Outcome::Ok).user(&u.0).target(name.unwrap_or_default()).target_id(&id));
    Ok(Json(json!({})))
}

pub(super) async fn list_users(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.auth.users()))
}

/// Create a user: `role` (member / restricted / guest; admin: owner only) or the
/// legacy `is_admin` flag.
pub(super) async fn create_user(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Json(r): Json<crate::auth::NewUser>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let actor = a.clone();
    let res =
        tokio::task::spawn_blocking(move || auth.create_user_as(&actor, &r)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let u = match res {
        Ok(u) => u,
        Err(e) => {
            if e.downcast_ref::<crate::auth::Forbidden>().is_some() {
                s.auth.audit.record(req.entry(kind::USER_CREATE, Outcome::Denied).user(&a).reason(e.to_string()));
            }
            return Err(e.into());
        }
    };
    s.auth.audit.record(req.entry(kind::USER_CREATE, Outcome::Ok).user(&a).target(u.display_name()).target_id(&u.id).action(user_summary(&u)));
    Ok(Json(json!(u)))
}

/// `role member, scope: 2 rooms, 1 device, unlock: lock` — for the access log.
pub(super) fn user_summary(u: &crate::auth::User) -> String {
    let mut parts = vec![format!("role {}", u.role.as_str())];
    let sc = &u.scope;
    if sc.all {
        parts.push("everything".into());
    } else {
        parts.push(format!("{} room(s), {} device rule(s)", sc.areas.len() + sc.floors.len(), sc.entities.len()));
    }
    if !sc.sensitive.is_empty() {
        parts.push(format!("unlock/open: {}", sc.sensitive.join(", ")));
    }
    if u.local_only {
        parts.push("home only".into());
    }
    if let Some(e) = u.expires_at {
        parts.push(format!("ends {}", e.format("%Y-%m-%d %H:%M UTC")));
    }
    parts.join("; ")
}

/// What an edit changed (never the password itself).
pub(super) fn user_diff(before: &crate::auth::User, after: &crate::auth::User, password: bool) -> String {
    let mut parts = vec![];
    if before.role != after.role {
        parts.push(format!("role {} → {}", before.role.as_str(), after.role.as_str()));
    }
    let (b, a) = (Scope { temporary: vec![], ..before.scope.clone() }, Scope { temporary: vec![], ..after.scope.clone() });
    if b != a {
        let mut s = vec![];
        if b.all != a.all {
            s.push(if a.all { "everything".to_owned() } else { "no longer everything".to_owned() });
        }
        if b.areas != a.areas || b.floors != a.floors {
            s.push(format!("rooms {} → {}", b.areas.len() + b.floors.len(), a.areas.len() + a.floors.len()));
        }
        if b.entities != a.entities {
            s.push(format!("devices {} → {}", b.entities.len(), a.entities.len()));
        }
        if b.deny != a.deny {
            s.push(format!("never {} → {}", b.deny.len(), a.deny.len()));
        }
        if b.view_only != a.view_only {
            s.push(format!("see-only {} → {}", b.view_only.len(), a.view_only.len()));
        }
        if b.sensitive != a.sensitive {
            s.push(format!("unlock/open [{}] → [{}]", b.sensitive.join(", "), a.sensitive.join(", ")));
        }
        parts.push(format!("scope: {}", s.join(", ")));
    }
    if before.local_only != after.local_only {
        parts.push(if after.local_only { "home only".into() } else { "may use remote access".into() });
    }
    if before.expires_at != after.expires_at {
        parts.push(format!("end {}", after.expires_at.map_or("none".into(), |e| e.format("%Y-%m-%d %H:%M UTC").to_string())));
    }
    if before.name != after.name {
        parts.push("name".into());
    }
    if password {
        parts.push("password reset (sessions ended)".into());
    }
    if parts.is_empty() {
        "no change".into()
    } else {
        parts.join("; ")
    }
}

pub(super) async fn update_user(
    State(s): State<AppState>,
    Admin(a): Admin,
    req: ReqCtx,
    Path(id): Path<String>,
    Json(r): Json<crate::auth::UserEdit>,
) -> ApiResult<Json<Value>> {
    let before = s.auth.user(&id);
    let password = r.password.is_some();
    let auth = s.auth.clone();
    let actor = a.clone();
    let res = tokio::task::spawn_blocking(move || auth.update_user_as(&actor, &id, &r))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let u = match res {
        Ok(u) => u,
        Err(e) => {
            if let (Some(_), Some(b)) = (e.downcast_ref::<crate::auth::Forbidden>(), &before) {
                s.auth.audit.record(req.entry(kind::USER_UPDATE, Outcome::Denied).user(&a).target(b.display_name()).target_id(&b.id).reason(e.to_string()));
            }
            return Err(e.into());
        }
    };
    if let Some(b) = before {
        s.auth.audit.record(req.entry(kind::USER_UPDATE, Outcome::Ok).user(&a).target(u.display_name()).target_id(&u.id).action(user_diff(&b, &u, password)));
    }
    Ok(Json(json!(u)))
}

pub(super) async fn delete_user(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let target = s.auth.user(&id);
    if let Err(e) = s.auth.delete_user_as(&a, &id) {
        if let (Some(_), Some(t)) = (e.downcast_ref::<crate::auth::Forbidden>(), &target) {
            s.auth.audit.record(req.entry(kind::USER_DELETE, Outcome::Denied).user(&a).target(t.display_name()).target_id(&t.id).reason(e.to_string()));
        }
        return Err(e.into());
    }
    if let Some(t) = target {
        s.auth
            .audit
            .record(req.entry(kind::USER_DELETE, Outcome::Ok).user(&a).target(t.display_name()).target_id(&t.id).action(format!("role {}", t.role.as_str())));
    }
    Ok(Json(json!({})))
}

/// Owner: hand ownership to an admin (the caller becomes an admin).
pub(super) async fn transfer_ownership(State(s): State<AppState>, Owner(o): Owner, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let to = s.auth.transfer_ownership(&o, &id)?;
    s.auth.audit.record(
        req.entry(kind::OWNERSHIP, Outcome::Ok).user(&o).target(to.display_name()).target_id(&to.id).action("new owner; previous owner is now an admin"),
    );
    Ok(Json(json!(to)))
}
