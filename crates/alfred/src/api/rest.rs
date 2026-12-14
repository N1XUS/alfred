//! REST endpoints.

use super::{not_found, Admin, ApiError, ApiResult, AppState, ClientIp, CurrentUser, MsgApiError, Owner, ReqCtx};
use crate::ai::{AiConfig, AiEvent, Caller};
use crate::auth::audit::{kind, Outcome};
use crate::auth::perm::Cap;
use crate::auth::{Login, Scope, TokenKind};
use crate::automation::{Automation, Scene, Script};
use crate::core::{Context, Event, Target, EVENT_WEBHOOK};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/onboarding", get(onboarding_status).post(onboard))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/login/mfa", post(login_mfa))
        .route("/api/auth/me", get(me).patch(patch_me))
        .route("/api/i18n", get(i18n_info))
        .route("/api/auth/mfa", get(mfa_status).delete(mfa_disable))
        .route("/api/auth/mfa/setup", post(mfa_setup))
        .route("/api/auth/mfa/enable", post(mfa_enable))
        .route("/api/auth/mfa/recovery_codes", post(mfa_recovery_codes))
        .route("/api/auth/blocked", get(blocked))
        .route("/api/auth/trusted_networks", get(trusted_networks).put(put_trusted_networks))
        .route("/api/auth/blocked/{key}", delete(unblock))
        .route("/api/auth/password", post(change_password))
        .route("/api/auth/revoke_all", post(revoke_all))
        .route("/api/auth/tokens", get(list_tokens).post(create_token))
        .route("/api/auth/tokens/{id}", delete(delete_token))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/{id}", put(update_user).delete(delete_user))
        .route("/api/users/{id}/mfa", delete(reset_user_mfa))
        .route("/api/users/{id}/transfer_ownership", post(transfer_ownership))
        .route("/api/config", get(get_config).patch(patch_config))
        .route("/api/states", get(states))
        .route("/api/states/{entity_id}", get(get_state).post(set_state).delete(delete_state))
        .route("/api/services", get(services))
        .route("/api/services/{domain}/{service}", post(call_service))
        .route("/api/events/{event_type}", post(fire_event))
        .route("/api/history", get(history))
        .route("/api/logbook", get(logbook))
        .route("/api/template", post(render_template))
        .route("/api/template/help", get(template_help))
        .route("/api/areas", get(areas).post(create_area))
        .route("/api/areas/{id}", axum::routing::patch(patch_area).delete(delete_area))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}", axum::routing::patch(patch_device))
        .route("/api/devices/{id}/related", get(device_related))
        .route("/api/devices/{id}/automations", get(device_automations))
        .route("/api/entities", get(entities))
        .route("/api/entities/{entity_id}", get(get_entity).patch(patch_entity))
        .route("/api/dashboards", get(dashboards))
        .route("/api/dashboards/{id}", put(put_dashboard).delete(delete_dashboard))
        .route("/api/dashboards/{id}/raw", get(raw_dashboard).put(put_raw_dashboard))
        .route("/api/automations", get(list_automations).post(create_automation))
        .route("/api/automations/{id}", get(get_automation).put(put_automation).delete(delete_automation))
        .route("/api/automations/{id}/trigger", post(trigger_automation))
        .route("/api/automations/{id}/traces", get(automation_traces))
        .route("/api/scripts", get(list_scripts).post(save_script))
        .route("/api/scripts/{id}", put(put_script).delete(delete_script))
        .route("/api/scripts/{id}/run", post(run_script))
        .route("/api/scenes", get(list_scenes).post(save_scene))
        .route("/api/scenes/{id}", put(put_scene).delete(delete_scene))
        .route("/api/integrations", get(integrations))
        .route("/api/integrations/{domain}/entries", post(create_entry))
        .route("/api/integrations/entries/{entry_id}", put(update_entry).delete(delete_entry))
        .route("/api/integrations/esphome/discover", get(esphome_discover))
        .route("/api/plugins", get(plugins))
        .route("/api/plugins/install", post(install_plugin))
        .route("/api/plugins/registry", get(store_list).put(store_set))
        .route("/api/plugins/registry/install", post(store_install))
        .route("/api/statistics", get(statistics))
        .route("/api/statistics/meta", get(statistics_meta))
        .route("/api/energy/config", get(energy_config).put(put_energy_config))
        .route("/api/energy/summary", get(energy_summary))
        .route("/api/plugins/{id}", delete(remove_plugin))
        .route("/api/plugins/{id}/options", put(plugin_options))
        .route("/api/plugins/{id}/logs", get(plugin_logs))
        .route("/api/plugins/{id}/{action}", post(plugin_action))
        // Local HTTPS: the CA certificate is public (devices download it before they trust the hub).
        .route("/api/tls/ca.crt", get(tls_ca_cert))
        .route("/api/tls/status", get(tls_status))
        .route("/api/ai/config", get(ai_config).put(put_ai_config))
        .route("/api/ai/models", post(ai_models))
        .route("/api/ai/conversation", post(ai_converse))
        // Attachments (base64) can be a few MB.
        .route("/api/ai/conversation/stream", post(ai_stream).layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)))
        .route("/api/ai/conversations", get(ai_conversations))
        .route("/api/ai/conversations/{id}", get(ai_conversation).delete(ai_delete_conversation))
        .route("/api/ai/automation", post(ai_automation))
        .route("/api/ai/insights", post(ai_insights))
        .route("/api/remote", get(remote_info).put(put_remote))
        .route("/api/remote/pair", post(remote_pair))
        .route("/api/remote/cloudflare", get(cloudflare_info).put(put_cloudflare))
        .route("/api/remote/cloudflare/restart", post(cloudflare_restart))
        .route("/api/remote/cloudflare/test", post(cloudflare_test))
        .route("/api/webhook/{id}", post(webhook).put(webhook).get(webhook).head(webhook))
        .route("/api/system", get(system))
        .route("/api/system/restart", post(restart))
        .route("/api/system/logs", get(system_logs))
        .route("/api/system/update/check", post(update_check))
        .route("/api/system/update/install", post(update_install))
        .route("/api/system/update/config", put(update_config))
        .route("/api/system/update", get(update_status).post(update_upload))
        .route("/api/backup", get(backup))
        .route("/api/import/homeassistant", post(import_ha))
}

fn ctx(u: &CurrentUser) -> Context {
    Context::user(u.0.id.clone())
}

// ------------------------------------------------------------------ auth

async fn health(State(s): State<AppState>, Query(q): Query<HashMap<String, String>>, req: axum::extract::Request) -> Json<Value> {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    let headers = req.headers();
    // Not "ok" in safe mode, so the update helper rolls back a build that only starts that way.
    let status = if crate::keepalive::is_safe_mode() { "safe_mode" } else { "ok" };
    let mut v = json!({ "status": status, "version": s.hub.version, "uptime_s": s.hub.started_at.elapsed().as_secs() });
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
pub(super) fn onboarding_local(ip: &ClientIp, headers: &axum::http::HeaderMap) -> bool {
    ip.is_loopback() && !super::via_relay(headers) && !["x-forwarded-for", "forwarded", "x-real-ip"].iter().any(|h| headers.contains_key(*h))
}

/// A time zone the hub knows (IANA name), else 400 with a hub message.
fn check_time_zone(tz: &str) -> Result<(), MsgApiError> {
    if tz.parse::<chrono_tz::Tz>().is_err() {
        return Err(MsgApiError::msg(StatusCode::BAD_REQUEST, crate::i18n::Msg::new("config.error.time_zone").p("tz", tz.to_owned())));
    }
    Ok(())
}

async fn onboarding_status(State(s): State<AppState>, ip: ClientIp, headers: axum::http::HeaderMap) -> Json<Value> {
    let needs = s.auth.needs_onboarding();
    let local = onboarding_local(&ip, &headers);
    Json(json!({ "needs_onboarding": needs, "setup_code_required": needs && !local }))
}

#[derive(Deserialize)]
struct OnboardReq {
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

async fn onboard(State(s): State<AppState>, ip: ClientIp, headers: axum::http::HeaderMap, Json(r): Json<OnboardReq>) -> Result<Json<Value>, MsgApiError> {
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
pub(super) fn setup_code_err(e: anyhow::Error) -> MsgApiError {
    let throttled = crate::i18n::msg_of(&e).is_some_and(|m| m.key == "invites.error.too_many");
    MsgApiError(if throttled { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::FORBIDDEN }, e)
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

async fn login(State(s): State<AppState>, req: ReqCtx, Json(r): Json<LoginReq>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let trusted = auth.is_trusted_network(&req.ip, req.relay);
    let ip = req.ip.clone();
    let username = r.username.trim().to_lowercase();
    // Argon2 is CPU heavy (esp. on a Pi): keep it off the async workers.
    let res = tokio::task::spawn_blocking(move || auth.login(&r.username, &r.password, &ip, trusted)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match res {
        Ok(Login::Token(token, user)) => {
            s.auth.audit.record(req.entry(kind::SIGN_IN, Outcome::Ok).user(&user).action(if trusted { "password (home network)" } else { "password" }));
            Ok(Json(json!({ "token": token, "user": user })))
        }
        Ok(Login::Mfa(challenge)) => Ok(Json(json!({ "mfa_required": true, "mfa_token": challenge }))),
        Err(e) => {
            // Name the account only when it exists (a password typed into the user field stays out of the log).
            let known = s.auth.users().into_iter().find(|u| u.username == username);
            let e2 = req.entry(kind::SIGN_IN, Outcome::Failed).action("password").reason(if e.to_string().contains("too many") { "too many attempts" } else { "wrong username or password" });
            s.auth.audit.record(match &known {
                Some(u) => e2.user(u),
                None => e2.target("unknown account"),
            });
            Err(login_error(e))
        }
    }
}

fn login_error(e: anyhow::Error) -> ApiError {
    let m = e.to_string();
    ApiError(if m.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::UNAUTHORIZED }, m)
}

#[derive(Deserialize)]
struct MfaLoginReq {
    mfa_token: String,
    code: String,
}

/// Second login step: authenticator code or recovery code.
async fn login_mfa(State(s): State<AppState>, req: ReqCtx, Json(r): Json<MfaLoginReq>) -> ApiResult<Json<Value>> {
    let pending = s.auth.challenge_user(&r.mfa_token).and_then(|id| s.auth.user(&id));
    match s.auth.login_mfa(&r.mfa_token, &r.code, &req.ip) {
        Ok((token, user)) => {
            s.auth.audit.record(req.entry(kind::SIGN_IN, Outcome::Ok).user(&user).action("password + two-factor"));
            Ok(Json(json!({ "token": token, "user": user })))
        }
        Err(e) => {
            let m = e.to_string();
            let reason = if m.contains("too many") { "too many attempts" } else if m.contains("expired") { "sign-in expired" } else { "wrong two-factor code" };
            let entry = req.entry(kind::SIGN_IN, Outcome::Failed).action("two-factor").reason(reason);
            s.auth.audit.record(match &pending {
                Some(u) => entry.user(u),
                None => entry,
            });
            Err(login_error(e))
        }
    }
}

async fn mfa_status(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let left = s.auth.mfa_recovery_left(&u.0.id);
    Json(json!({ "enabled": left.is_some(), "recovery_codes_left": left }))
}

async fn mfa_setup(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    let (secret, uri) = s.auth.mfa_setup(&u.0.id)?;
    Ok(Json(json!({ "secret": secret, "uri": uri })))
}

#[derive(Deserialize)]
struct MfaCodeReq {
    code: String,
}

async fn mfa_enable(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<MfaCodeReq>) -> ApiResult<Json<Value>> {
    let codes = s.auth.mfa_enable(&u.0.id, &r.code)?;
    s.auth.audit.record(req.entry(kind::MFA_CHANGE, Outcome::Ok).user(&u.0).target(u.0.display_name()).action("two-factor on"));
    Ok(Json(json!({ "recovery_codes": codes })))
}

async fn mfa_recovery_codes(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<MfaCodeReq>) -> ApiResult<Json<Value>> {
    let codes = s.auth.mfa_recovery_codes(&u.0.id, &r.code, &req.ip)?;
    Ok(Json(json!({ "recovery_codes": codes })))
}

async fn mfa_disable(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<PasswordReq>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let (id, ip) = (u.0.id.clone(), req.ip.clone());
    let res = tokio::task::spawn_blocking(move || auth.mfa_disable(&id, &r.password, &ip)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let entry = req.entry(kind::MFA_CHANGE, if res.is_ok() { Outcome::Ok } else { Outcome::Failed }).user(&u.0).target(u.0.display_name()).action("two-factor off");
    s.auth.audit.record(if res.is_err() { entry.reason("wrong password") } else { entry });
    res?;
    Ok(Json(json!({})))
}

/// Admin: turn off a user's two-factor sign-in (lost phone and recovery codes).
/// Admins of other admins / the owner: owner only.
async fn reset_user_mfa(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.auth.check_manage(&a, &id)?;
    s.auth.mfa_reset(&id)?;
    let name = s.auth.user(&id).map(|u| u.display_name()).unwrap_or_default();
    s.auth.audit.record(req.entry(kind::MFA_CHANGE, Outcome::Ok).user(&a).target(name).target_id(&id).action("two-factor reset by an admin"));
    Ok(Json(json!({})))
}

fn trusted_networks_view(s: &AppState, ip: &str, headers: &axum::http::HeaderMap) -> Value {
    let relay = super::via_relay(headers);
    json!({ "networks": s.auth.trusted_networks(), "your_ip": ip, "via_relay": relay, "trusted_here": s.auth.is_trusted_network(ip, relay) })
}

/// Admin: home networks where two-factor sign-in is skipped, plus where the caller is.
async fn trusted_networks(State(s): State<AppState>, _a: Admin, ClientIp(ip): ClientIp, headers: axum::http::HeaderMap) -> Json<Value> {
    Json(trusted_networks_view(&s, &ip, &headers))
}

#[derive(Deserialize)]
struct TrustedNetworksReq {
    networks: Vec<String>,
}

async fn put_trusted_networks(State(s): State<AppState>, _a: Admin, ClientIp(ip): ClientIp, headers: axum::http::HeaderMap, Json(r): Json<TrustedNetworksReq>) -> ApiResult<Json<Value>> {
    s.auth.set_trusted_networks(r.networks)?;
    Ok(Json(trusted_networks_view(&s, &ip, &headers)))
}

/// Admin: login sources with recent failures and their current backoff.
async fn blocked(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.auth.blocked()))
}

async fn unblock(State(s): State<AppState>, _a: Admin, Path(key): Path<String>) -> Json<Value> {
    Json(json!({ "cleared": s.auth.unblock(&key) }))
}

async fn logout(State(s): State<AppState>, req: ReqCtx) -> ApiResult<Json<Value>> {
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
async fn me(State(s): State<AppState>, u: CurrentUser, headers: axum::http::HeaderMap) -> Json<Value> {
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
struct MePatch {
    /// Absent = unchanged; `null` / "" = follow the hub default.
    #[serde(default, deserialize_with = "double_option")]
    language: Option<Option<String>>,
    /// Theme / accent / mode (docs/themes.md). Absent = unchanged; `null` = follow the hub default.
    #[serde(default, deserialize_with = "double_option")]
    appearance: Option<Option<crate::themes::Appearance>>,
}

/// Self-service preferences (UI / assistant language, appearance). Guests and restricted users too
/// (a guest's appearance is ignored by the UI: guests see the hub default).
async fn patch_me(State(s): State<AppState>, u: CurrentUser, Json(r): Json<MePatch>) -> ApiResult<Json<Value>> {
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
async fn i18n_info(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Json<Value> {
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
struct PasswordReq {
    password: String,
}

#[derive(Deserialize)]
struct ChangePasswordReq {
    password: String,
    /// The current password: a stolen session alone must not take the account over.
    #[serde(default)]
    current_password: String,
}

async fn change_password(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<ChangePasswordReq>) -> ApiResult<Json<Value>> {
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
            s.auth.audit.record(req.entry(kind::PASSWORD_CHANGE, Outcome::Failed).user(&u.0).target(u.0.display_name()).action("own password").reason(if msg.contains("too many") { "too many attempts" } else { "wrong current password" }));
            return Err(ApiError(if msg.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::FORBIDDEN }, msg));
        }
        return Err(e.into());
    }
    s.auth.audit.record(req.entry(kind::PASSWORD_CHANGE, Outcome::Ok).user(&u.0).target(u.0.display_name()).action("own password; other sessions ended"));
    Ok(Json(json!({})))
}

fn bearer_from_headers(h: &axum::http::HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")).map(|t| t.trim().to_owned())
}

/// Revoke all of the caller's tokens (sessions and long-lived) except the one used for
/// this request.
async fn revoke_all(State(s): State<AppState>, u: CurrentUser, req: ReqCtx) -> ApiResult<Json<Value>> {
    let n = s.auth.revoke_all(&u.0.id, req.token.as_deref())?;
    s.auth.audit.record(req.entry(kind::TOKEN_REVOKE, Outcome::Ok).user(&u.0).target("every other session and token").action(format!("{n} revoked")));
    Ok(Json(json!({ "revoked": n })))
}

async fn list_tokens(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(json!(s.auth.tokens(&u.0.id)))
}

#[derive(Deserialize)]
struct NameReq {
    name: String,
}

async fn create_token(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<NameReq>) -> ApiResult<Json<Value>> {
    // Restricted users and guests get no tokens (a token would outlive a guest link's revocation).
    if u.0.role <= crate::auth::Role::Restricted {
        s.auth.audit.record_limited(&format!("{}|token", u.0.id), req.entry(kind::TOKEN_CREATE, Outcome::Denied).user(&u.0).reason("this account cannot create access tokens"));
        return Err(ApiError(StatusCode::FORBIDDEN, "this account cannot create access tokens".into()));
    }
    let name = if r.name.trim().is_empty() { "Token".to_owned() } else { r.name };
    let token = s.auth.issue(&u.0.id, &name, TokenKind::LongLived)?;
    let id = s.auth.tokens(&u.0.id).into_iter().find(|t| t.name == name && t.kind == TokenKind::LongLived).map(|t| t.id);
    s.auth.audit.record(req.entry(kind::TOKEN_CREATE, Outcome::Ok).user(&u.0).target(&name).action("long-lived token"));
    Ok(Json(json!({ "id": id, "name": name, "token": token })))
}

async fn delete_token(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let name = s.auth.tokens(&u.0.id).into_iter().find(|t| t.id == id).map(|t| t.name);
    if !s.auth.revoke(&u.0.id, &id)? {
        return Err(not_found("token"));
    }
    s.auth.audit.record(req.entry(kind::TOKEN_REVOKE, Outcome::Ok).user(&u.0).target(name.unwrap_or_default()).target_id(&id));
    Ok(Json(json!({})))
}

async fn list_users(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.auth.users()))
}

/// Create a user: `role` (member / restricted / guest; admin: owner only) or the
/// legacy `is_admin` flag.
async fn create_user(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Json(r): Json<crate::auth::NewUser>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let actor = a.clone();
    let res = tokio::task::spawn_blocking(move || auth.create_user_as(&actor, &r)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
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
fn user_summary(u: &crate::auth::User) -> String {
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
fn user_diff(before: &crate::auth::User, after: &crate::auth::User, password: bool) -> String {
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

async fn update_user(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>, Json(r): Json<crate::auth::UserEdit>) -> ApiResult<Json<Value>> {
    let before = s.auth.user(&id);
    let password = r.password.is_some();
    let auth = s.auth.clone();
    let actor = a.clone();
    let res = tokio::task::spawn_blocking(move || auth.update_user_as(&actor, &id, &r)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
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

async fn delete_user(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let target = s.auth.user(&id);
    if let Err(e) = s.auth.delete_user_as(&a, &id) {
        if let (Some(_), Some(t)) = (e.downcast_ref::<crate::auth::Forbidden>(), &target) {
            s.auth.audit.record(req.entry(kind::USER_DELETE, Outcome::Denied).user(&a).target(t.display_name()).target_id(&t.id).reason(e.to_string()));
        }
        return Err(e.into());
    }
    if let Some(t) = target {
        s.auth.audit.record(req.entry(kind::USER_DELETE, Outcome::Ok).user(&a).target(t.display_name()).target_id(&t.id).action(format!("role {}", t.role.as_str())));
    }
    Ok(Json(json!({})))
}

/// Owner: hand ownership to an admin (the caller becomes an admin).
async fn transfer_ownership(State(s): State<AppState>, Owner(o): Owner, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let to = s.auth.transfer_ownership(&o, &id)?;
    s.auth.audit.record(req.entry(kind::OWNERSHIP, Outcome::Ok).user(&o).target(to.display_name()).target_id(&to.id).action("new owner; previous owner is now an admin"));
    Ok(Json(json!(to)))
}

// ------------------------------------------------------------------ core

async fn get_config(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    let mut v = json!(s.hub.core_config());
    v["version"] = json!(s.hub.version);
    v["components"] = json!(s.integrations.entries().iter().map(|e| e.domain.clone()).collect::<std::collections::BTreeSet<_>>());
    v["ai_enabled"] = json!(s.ai.enabled());
    Json(v)
}

async fn patch_config(State(s): State<AppState>, _a: Admin, Json(patch): Json<Map<String, Value>>) -> Result<Json<Value>, MsgApiError> {
    let old = s.hub.core_config();
    let mut cur = serde_json::to_value(&old).map_err(ApiError::from)?;
    for (k, v) in patch {
        if cur.get(&k).is_some() {
            cur[k] = v;
        }
    }
    let mut cfg: crate::core::CoreConfig = serde_json::from_value(cur).map_err(ApiError::from)?;
    cfg.language = crate::i18n::normalize_opt(cfg.language.as_deref()).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    cfg.languages = crate::i18n::normalize_list(&cfg.languages).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    check_time_zone(&cfg.time_zone)?;
    if !(crate::integrations::zone::MIN_RADIUS..=crate::integrations::zone::MAX_RADIUS).contains(&cfg.home_radius) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "home_radius out of range".into()).into());
    }
    // Moving the home (or confirming it explicitly) clears the "location not set" repair.
    if cfg.latitude != old.latitude || cfg.longitude != old.longitude {
        cfg.location_confirmed = true;
    }
    cfg.map_tiles.url = cfg.map_tiles.url.trim().to_owned();
    cfg.map_tiles.validate().map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
    cfg.geocoding.normalize().map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
    s.hub.set_core_config(cfg.clone())?;
    crate::integrations::zone::sync(&s.hub);
    Ok(Json(json!(cfg)))
}

async fn states(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    Json(json!(s.hub.location_privacy.redact_all(&p, p.filter_states(s.hub.states.all()))))
}

async fn get_state(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    let mut st = s.hub.states.get(&id).filter(|_| p.can_view(&id)).ok_or_else(|| not_found("entity"))?;
    s.hub.location_privacy.redact(&p, &mut st);
    Ok(Json(json!(st)))
}

#[derive(Deserialize)]
struct SetStateReq {
    state: String,
    #[serde(default)]
    attributes: Map<String, Value>,
}

async fn set_state(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>, Json(r): Json<SetStateReq>) -> ApiResult<Json<Value>> {
    if !crate::core::valid_entity_id(&id) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "invalid entity id".into()));
    }
    let st = s.hub.set_state(&id, &r.state, r.attributes, Context::user(a.id)).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "entity disabled".into()))?;
    Ok(Json(json!(st)))
}

async fn delete_state(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.states.remove(&id, Context::user(a.id)) {
        return Err(not_found("entity"));
    }
    Ok(Json(json!({})))
}

async fn services(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(json!(s.hub.describe_services()))
}

/// Service call: the permission gate (refusals logged), step-up for sensitive actions
/// from away (401 `step_up_required`), then the call; sensitive device actions are logged.
async fn call_service(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Path((domain, service)): Path<(String, String)>, body: Option<Json<Map<String, Value>>>) -> Result<Json<Value>, Response> {
    let mut data = body.map(|b| b.0).unwrap_or_default();
    let mut target: Target = match data.remove("target") {
        Some(t) => serde_json::from_value(t).map_err(|e| ApiError::from(e).into_response())?,
        None => Target::default(),
    };
    crate::core::hub::take_target(&mut target, &mut data);
    let who = s.principal(&u.0).with_remote(req.relay);
    let audited = super::security::gate_call(&s, &who, &u.0, &req, "rest", &domain, &service, &target, &data).map_err(IntoResponse::into_response)?;
    // Scripts / scenes / automations it starts run their steps as this caller.
    let actor = super::security::actor(&s, &who, &u.0, &req);
    let r = s.hub.call_service_by(Some(&actor), &domain, &service, target, data, ctx(&u)).await;
    let err = r.as_ref().err().map(|e| format!("{e:#}"));
    super::security::audit_call(&s, &u.0, &req, "rest", &domain, &service, &audited, err.as_deref());
    let r = r.map_err(super::security::run_failed)?;
    Ok(Json(json!(r)))
}

/// Admins only (users: `tag_scanned`), see [`super::check_fire_allowed`].
async fn fire_event(State(s): State<AppState>, u: CurrentUser, Path(et): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    super::check_fire_allowed(&u.0, &et)?;
    s.hub.bus.fire(Event::new(et, body.map(|b| b.0).unwrap_or(json!({})), ctx(&u)));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct RangeQ {
    entity_id: Option<String>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
}

/// History / logbook / statistics look-back per role (Settings › Security; restricted
/// users and guests 24 h by default, members unlimited unless set, admins never limited).
fn clamp_start(s: &AppState, u: &crate::auth::User, start: DateTime<Utc>) -> DateTime<Utc> {
    match s.auth.history_window(u.role) {
        Some(w) => start.max(Utc::now() - w),
        None => start,
    }
}

async fn history(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RangeQ>) -> ApiResult<Json<Value>> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = clamp_start(&s, &u.0, q.start.unwrap_or(end - chrono::Duration::hours(24)));
    let p = s.principal(&u.0);
    // Entities the caller can't see are left out (as if they had no history).
    let ids: Vec<String> = q.entity_id.unwrap_or_default().split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).take(50).collect();
    if ids.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "entity_id required".into()));
    }
    let ids: Vec<String> = ids.into_iter().filter(|id| p.can_view(id)).collect();
    // Coordinates of someone who keeps them private are stripped (docs/mobile-api.md).
    let hidden: std::collections::HashSet<String> = ids.iter().filter(|id| !s.hub.location_privacy.allowed(Some(&p), id)).cloned().collect();
    let storage = s.hub.storage.clone();
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<Map<String, Value>> {
        let mut m = Map::new();
        for id in ids {
            let mut points = storage.history(&id, start, end, 20_000)?;
            if hidden.contains(&id) {
                for pt in &mut points {
                    crate::core::privacy::strip(&mut pt.attributes);
                }
            }
            m.insert(id.clone(), json!(points));
        }
        Ok(m)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(Value::Object(out)))
}

/// Logbook: non-admins see entries of entities they can view (hub messages without an
/// entity are admin-only) and who acted only when it was themselves.
async fn logbook(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RangeQ>) -> ApiResult<Json<Value>> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = clamp_start(&s, &u.0, q.start.unwrap_or(end - chrono::Duration::hours(24)));
    let p = s.principal(&u.0);
    let entity = q.entity_id.filter(|e| !e.is_empty());
    // redb reads block: keep them off the async workers.
    let read = |limit: usize| {
        let (hub, entity) = (s.hub.clone(), entity.clone());
        async move { tokio::task::spawn_blocking(move || hub.storage.logbook(start, end, entity.as_deref(), limit)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())) }
    };
    if p.is_admin() {
        return Ok(Json(json!(read(1000).await??)));
    }
    if entity.as_deref().is_some_and(|e| !p.can_view(e)) {
        return Ok(Json(json!([])));
    }
    let mut out = read(3000).await??;
    out.retain(|e| e.entity_id.as_deref().is_some_and(|id| p.can_view(id)));
    out.truncate(1000);
    for e in &mut out {
        if e.context_user_id.as_deref() != Some(u.0.id.as_str()) {
            e.context_user_id = None;
        }
    }
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct TemplateReq {
    template: String,
    #[serde(default)]
    variables: Map<String, Value>,
}

/// Errors with a source position add `line` / `start` / `end` (byte offsets) to the error body.
async fn render_template(State(s): State<AppState>, u: CurrentUser, Json(r): Json<TemplateReq>) -> Response {
    match crate::template::render_untrusted(&s.hub, r.template, r.variables, Some(s.principal(&u.0))).await {
        Ok(out) => Json(json!({ "result": out })).into_response(),
        Err(e) => match e.downcast_ref::<crate::template::TemplateError>() {
            Some(te) => {
                let mut body = json!({ "error": "invalid", "message": te.message });
                if let (Some(b), Value::Object(pos)) = (body.as_object_mut(), te.position()) {
                    b.extend(pos);
                }
                if let (Some(b), Some(i)) = (body.as_object_mut(), te.i18n()) {
                    b.insert("i18n".into(), i);
                }
                let status = match te.msg.as_ref().map(|m| m.key) {
                    Some("template.limit.busy") => StatusCode::TOO_MANY_REQUESTS,
                    _ => super::status_of(&e, &te.message),
                };
                (status, Json(body)).into_response()
            }
            None => ApiError::from(e).into_response(),
        },
    }
}

/// The template reference (functions, filters, tests, globals) for editor completion / hints.
async fn template_help(_u: CurrentUser) -> Json<Value> {
    Json(crate::template::help::reference())
}

// ------------------------------------------------------------------ registry

/// Areas: non-admins get the areas holding at least one entity they can see.
async fn areas(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut areas = s.hub.registry.areas();
    if !p.is_admin() {
        let visible: std::collections::HashSet<String> = s.hub.registry.entities().iter().filter(|e| p.can_view(&e.entity_id)).filter_map(|e| s.hub.registry.entity_area(&e.entity_id)).collect();
        areas.retain(|a| visible.contains(&a.id) || u.0.scope.areas.contains(&a.id));
    }
    Json(json!(areas))
}

#[derive(Deserialize)]
struct AreaReq {
    name: Option<String>,
    icon: Option<String>,
    floor: Option<String>,
}

async fn create_area(State(s): State<AppState>, _a: Admin, Json(r): Json<AreaReq>) -> ApiResult<Json<Value>> {
    let name = r.name.filter(|n| !n.trim().is_empty()).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "name required".into()))?;
    Ok(Json(json!(s.hub.registry.create_area(&name, r.icon, r.floor))))
}

async fn patch_area(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<AreaReq>) -> ApiResult<Json<Value>> {
    let a = s
        .hub
        .registry
        .update_area(&id, |a| {
            if let Some(n) = r.name {
                a.name = n;
            }
            if r.icon.is_some() {
                a.icon = r.icon;
            }
            if r.floor.is_some() {
                a.floor = r.floor;
            }
        })
        .ok_or_else(|| not_found("area"))?;
    Ok(Json(json!(a)))
}

async fn delete_area(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.registry.delete_area(&id) {
        return Err(not_found("area"));
    }
    Ok(Json(json!({})))
}

/// A device is visible when one of its entities is.
fn device_visible(s: &AppState, p: &crate::auth::Principal, device_id: &str) -> bool {
    p.is_admin() || s.hub.registry.entities_of_device(device_id).iter().any(|e| p.can_view(e))
}

async fn devices(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut d = s.hub.registry.devices();
    d.retain(|d| device_visible(&s, &p, &d.id));
    Json(json!(d))
}

/// Device page: entities, automations/scripts/scenes using it, last 24 h of activity.
async fn device_related(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    if !device_visible(&s, &p, &id) {
        return Err(not_found("device"));
    }
    let (hub, engine) = (s.hub.clone(), s.engine.clone());
    let out = tokio::task::spawn_blocking(move || crate::automation::related::device_overview(&hub, &engine, &id, &|e| p.can_view(e), 24))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    out.map(Json).ok_or_else(|| not_found("device"))
}

/// What a device offers for automations (triggers, conditions, actions).
async fn device_automations(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !device_visible(&s, &s.principal(&u.0), &id) {
        return Err(not_found("device"));
    }
    crate::automation::device::catalog(&s.hub, &id).map(Json).ok_or_else(|| not_found("device"))
}

#[derive(Deserialize)]
struct DevicePatch {
    name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    area_id: Option<Option<String>>,
}

/// Distinguish absent (None) from explicit null (Some(None)).
fn double_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

async fn patch_device(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<DevicePatch>) -> ApiResult<Json<Value>> {
    let d = s
        .hub
        .registry
        .update_device(&id, |d| {
            if let Some(n) = r.name {
                d.name = n;
            }
            if let Some(a) = r.area_id {
                d.area_id = a.filter(|x| !x.is_empty());
            }
        })
        .ok_or_else(|| not_found("device"))?;
    Ok(Json(json!(d)))
}

async fn entities(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    // Registry entries plus live states without a registry entry.
    let mut map: std::collections::BTreeMap<String, crate::core::registry::EntityEntry> = s.hub.registry.entities().into_iter().map(|e| (e.entity_id.clone(), e)).collect();
    for id in s.hub.states.entity_ids() {
        map.entry(id.clone()).or_insert_with(|| crate::core::registry::EntityEntry { entity_id: id, platform: "api".into(), ..Default::default() });
    }
    Json(json!(map.into_values().filter(|e| p.can_view(&e.entity_id)).collect::<Vec<_>>()))
}

async fn get_entity(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.principal(&u.0).can_view(&id) {
        return Err(not_found("entity"));
    }
    match s.hub.registry.entity(&id) {
        Some(e) => Ok(Json(json!(e))),
        None if s.hub.states.get(&id).is_some() => Ok(Json(json!(crate::core::registry::EntityEntry { entity_id: id, platform: "api".into(), ..Default::default() }))),
        None => Err(not_found("entity")),
    }
}

#[derive(Deserialize)]
struct EntityPatch {
    #[serde(default, deserialize_with = "double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    icon: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    area_id: Option<Option<String>>,
    hidden: Option<bool>,
    disabled: Option<bool>,
    aliases: Option<Vec<String>>,
    /// Namespaced options patch (`{"ui": {...}}`; `null` removes a namespace).
    options: Option<Map<String, Value>>,
}

async fn patch_entity(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<EntityPatch>) -> ApiResult<Json<Value>> {
    if s.hub.registry.entity(&id).is_none() && s.hub.states.get(&id).is_none() {
        return Err(not_found("entity"));
    }
    let options = match r.options {
        Some(p) => {
            let cur = s.hub.registry.entity(&id).map(|e| e.options).unwrap_or_default();
            Some(crate::core::registry::merge_entity_options(&cur, p).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?)
        }
        None => None,
    };
    let e = s
        .hub
        .registry
        .update_entity(&id, |e| {
            if let Some(o) = options {
                e.options = o;
            }
            if let Some(n) = r.name {
                e.name = n.filter(|x| !x.is_empty());
            }
            if let Some(i) = r.icon {
                e.icon = i.filter(|x| !x.is_empty());
            }
            if let Some(a) = r.area_id {
                e.area_id = a.filter(|x| !x.is_empty());
            }
            if let Some(h) = r.hidden {
                e.hidden = h;
            }
            if let Some(d) = r.disabled {
                e.disabled = d;
            }
            if let Some(a) = r.aliases {
                e.aliases = a.into_iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect();
            }
        })
        .ok_or_else(|| not_found("entity"))?;
    s.hub.refresh_entity(&id);
    Ok(Json(json!(e)))
}

async fn dashboards(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    let mut list: Vec<Value> = s.hub.storage.scan::<Value>("dashboards/")?.into_iter().map(|(_, v)| v).collect();
    let p = s.principal(&u.0);
    if !p.is_admin() {
        list.iter_mut().for_each(|d| crate::core::dashboards::for_viewer(d, &|e| p.can_view(e)));
    }
    Ok(Json(json!(list)))
}

async fn put_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut d): Json<Value>) -> Result<Json<Value>, super::MsgApiError> {
    crate::core::dashboards::validate(&d)?;
    d["id"] = json!(id);
    s.hub.storage.set(&format!("dashboards/{id}"), &d)?;
    Ok(Json(d))
}

/// Raw config editor (docs/dashboards.md): the stored dashboard as YAML.
async fn raw_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let d: Value = s.hub.storage.get(&format!("dashboards/{id}"))?.ok_or_else(|| not_found("dashboard"))?;
    Ok(Json(json!({ "id": id, "yaml": crate::core::dashboards::to_yaml(&d) })))
}

#[derive(Deserialize)]
struct RawDashboard {
    yaml: String,
}

/// Save a raw (YAML / JSON) config. Errors: `{error, message, i18n?, path?, line?, column?}` (`path` = the bad value,
/// e.g. `views[1].sections[0].cards[2]`; `line` / `column` for YAML syntax errors).
async fn put_raw_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<RawDashboard>) -> Response {
    use crate::core::dashboards as dash;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return ApiError(StatusCode::BAD_REQUEST, "dashboard id: letters, digits, _ and - only".into()).into_response();
    }
    let key = format!("dashboards/{id}");
    let before: Option<Value> = match s.hub.storage.get(&key) {
        Ok(b) => b,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let d = match dash::from_raw(&id, &r.yaml, before.as_ref()) {
        Ok(d) => d,
        Err(e) => {
            let mut body = json!({ "error": "invalid", "message": format!("{e:#}") });
            if let Some(m) = crate::i18n::msg_of(&e) {
                body["i18n"] = crate::i18n::fields(&[("message", m)]);
            }
            if let Some(p) = dash::error_path(&e) {
                body["path"] = json!(p);
            }
            if let Some(y) = e.downcast_ref::<dash::YamlError>() {
                body["line"] = json!(y.line);
                body["column"] = json!(y.column);
            }
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    };
    if let Err(e) = s.hub.storage.set(&key, &d) {
        return ApiError::from(e).into_response();
    }
    Json(d).into_response()
}

async fn delete_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.hub.storage.delete(&format!("dashboards/{id}"))?;
    Ok(Json(json!({})))
}

// ------------------------------------------------------------------ automations

fn automation_eid(id: &str) -> String {
    format!("automation.{}", crate::core::slugify(id))
}

async fn list_automations(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.list();
    l.retain(|a| p.can_view(&automation_eid(&a.id)));
    if p.is_admin() {
        return Json(json!(l));
    }
    Json(Value::Array(l.iter().map(|a| crate::automation::redact::config_for_viewer(json!(a))).collect()))
}

async fn create_automation(State(s): State<AppState>, _a: Admin, Json(a): Json<Automation>) -> ApiResult<Json<Value>> {
    crate::automation::check::saving(&s.engine, &a)?;
    Ok(Json(json!(s.engine.save(a)?)))
}

async fn get_automation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    let a = s.engine.get(&id).filter(|_| p.can_view(&automation_eid(&id))).ok_or_else(|| not_found("automation"))?;
    Ok(Json(if p.is_admin() { json!(a) } else { crate::automation::redact::config_for_viewer(json!(a)) }))
}

async fn put_automation(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut a): Json<Automation>) -> ApiResult<Json<Value>> {
    a.id = id;
    crate::automation::check::saving(&s.engine, &a)?;
    Ok(Json(json!(s.engine.save(a)?)))
}

async fn delete_automation(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.engine.delete(&id)? {
        return Err(not_found("automation"));
    }
    Ok(Json(json!({})))
}

/// Manual trigger: needs `control` on the automation entity; its actions then run as
/// the caller (each step authorized as them; trigger-fired runs act as the hub).
async fn trigger_automation(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Path(id): Path<String>) -> Result<Json<Value>, Response> {
    let p = s.principal(&u.0);
    let eid = automation_eid(&id);
    if s.engine.get(&id).is_none() || !p.can_view(&eid) {
        return Err(not_found("automation").into_response());
    }
    if !p.can_control(&s.hub, &eid, "trigger") {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("not allowed to run {eid}")).into_response());
    }
    let actor = super::security::actor(&s, &p, &u.0, &req);
    s.engine.trigger_by(&id, json!({ "platform": null, "description": "manual" }), ctx(&u), true, Some(actor)).map_err(super::security::run_failed)?;
    Ok(Json(json!({})))
}

async fn automation_traces(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> Json<Value> {
    let p = s.principal(&u.0);
    if !p.can_view(&automation_eid(&id)) {
        return Json(json!([]));
    }
    let traces = s.engine.traces(&id);
    if p.is_admin() {
        return Json(json!(traces));
    }
    Json(Value::Array(traces.iter().map(|t| crate::automation::redact::trace_for_viewer(json!(t), |e| p.can_view(e))).collect()))
}

async fn list_scripts(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.scripts();
    l.retain(|x| p.can_view(&format!("script.{}", x.id)));
    if p.is_admin() {
        return Json(json!(l));
    }
    Json(Value::Array(l.iter().map(|x| crate::automation::redact::config_for_viewer(json!(x))).collect()))
}

async fn save_script(State(s): State<AppState>, _a: Admin, Json(sc): Json<Script>) -> ApiResult<Json<Value>> {
    crate::automation::check::saving_script(&s.engine, &sc)?;
    Ok(Json(json!(s.engine.save_script(sc)?)))
}

async fn put_script(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut sc): Json<Script>) -> ApiResult<Json<Value>> {
    sc.id = id;
    crate::automation::check::saving_script(&s.engine, &sc)?;
    Ok(Json(json!(s.engine.save_script(sc)?)))
}

async fn delete_script(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.engine.delete_script(&id)?;
    Ok(Json(json!({})))
}

/// Run a script: the caller needs `control` on `script.<id>` (and on entities named in
/// its fields); its steps then run with the hub's rights.
/// Runs as the caller: every step is authorized as them (403 at a refused step, 401
/// `step_up_required` from away for unlocking / disarming / opening an entry).
async fn run_script(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Path(id): Path<String>, body: Option<Json<Map<String, Value>>>) -> Result<Json<Value>, Response> {
    let vars = body.map(|b| b.0).unwrap_or_default();
    let eid = format!("script.{}", id.trim_start_matches("script."));
    let p = s.principal(&u.0);
    p.check_call(&s.hub, "script", "turn_on", &Target::entities([eid]), &vars).map_err(|d| ApiError(StatusCode::FORBIDDEN, d.0).into_response())?;
    let actor = super::security::actor(&s, &p, &u.0, &req);
    let r = s.engine.run_script_by(&id, vars, ctx(&u), true, Some(actor)).await.map_err(super::security::run_failed)?;
    Ok(Json(json!({ "response": r })))
}

async fn list_scenes(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.scenes();
    l.retain(|x| p.can_view(&format!("scene.{}", x.id)));
    Json(json!(l))
}

async fn save_scene(State(s): State<AppState>, _a: Admin, Json(sc): Json<Scene>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.engine.save_scene(sc)?)))
}

async fn put_scene(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut sc): Json<Scene>) -> ApiResult<Json<Value>> {
    sc.id = id;
    Ok(Json(json!(s.engine.save_scene(sc)?)))
}

async fn delete_scene(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.engine.delete_scene(&id)?;
    Ok(Json(json!({})))
}

// ------------------------------------------------------------------ integrations & plugins

async fn integrations(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    // Non-admins see what is set up, not how (hosts, accounts, device lists).
    let admin = u.0.role.is_admin();
    let entries = s.integrations.entries();
    let mut out: Vec<Value> = s
        .integrations
        .list()
        .iter()
        .map(|i| {
            // Field label keys for the UI's options form (`properties.<p>.i18n`).
            let mut schema = i.config_schema();
            crate::flows::schema_i18n(i.domain(), &mut schema);
            let oauth = i.oauth2().map(|o| json!({ "console_url": o.console_url, "credentials": crate::integrations::oauth2::client(&s.hub, i.domain(), &o).is_some(), "device": o.device_authorize_url.is_some() }));
            let es: Vec<Value> = entries
                .iter()
                .filter(|e| e.domain == i.domain())
                .map(|e| {
                    let mut st = s.integrations.entry_status(e);
                    super::redact_options(&mut st.entry.options, Some(&schema));
                    if !admin {
                        st.entry.options.clear();
                    }
                    let mut v = json!(st);
                    if oauth.is_some() {
                        v["link_state"] = json!(crate::integrations::oauth2::link_state(&s.hub, &e.entry_id));
                    }
                    v
                })
                .collect();
            json!({ "domain": i.domain(), "name": i.name(), "description": i.description(), "kind": "builtin", "config_schema": schema, "single_instance": i.single_instance(), "scannable": i.can_scan(), "config_flow": i.config_flow(), "flows": s.flows.capabilities(i.domain()), "configured": !es.is_empty(), "oauth2": oauth, "entries": es })
        })
        .collect();
    for mut p in plugin_list(&s) {
        if !admin {
            p.options.clear();
        }
        // SDK v2 multi-entry plugins list their config entries like built-ins.
        let es: Vec<Value> = if p.multi_entry {
            s.plugins.entries_of(&p.domain).iter().map(|e| {
                let mut st = s.plugins.entry_status(e);
                super::redact_options(&mut st.entry.options, p.config_schema.as_ref());
                if !admin {
                    st.entry.options.clear();
                }
                json!(st)
            }).collect()
        } else {
            vec![]
        };
        let domain = if p.multi_entry { p.domain.clone() } else { p.id.clone() };
        let flows = s.flows.capabilities(&domain);
        out.push(json!({ "domain": domain, "name": p.name, "description": p.description, "kind": "plugin", "config_schema": p.config_schema, "configured": true, "config_flow": p.multi_entry, "multi_entry": p.multi_entry, "flows": flows, "entries": es, "plugin": p }));
    }
    Json(json!(out))
}

/// Plugins, with secret options redacted (admins included: secrets are write-only).
fn plugin_list(s: &AppState) -> Vec<crate::plugins::PluginInfo> {
    s.plugins.list().into_iter().map(redacted_plugin).collect()
}

fn redacted_plugin(mut p: crate::plugins::PluginInfo) -> crate::plugins::PluginInfo {
    super::redact_options(&mut p.options, p.config_schema.as_ref());
    p
}

#[derive(Deserialize)]
struct EntryReq {
    title: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
    enabled: Option<bool>,
}

async fn create_entry(State(s): State<AppState>, _a: Admin, Path(domain): Path<String>, Json(r): Json<EntryReq>) -> ApiResult<Json<Value>> {
    let title = r.title.filter(|t| !t.is_empty()).or_else(|| s.integrations.get(&domain).map(|i| i.name().to_owned())).unwrap_or_else(|| domain.clone());
    let e = s.integrations.create_entry(&domain, &title, r.options.unwrap_or_default()).await?;
    Ok(Json(json!(redacted_status(&s, &e))))
}

async fn update_entry(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<EntryReq>) -> ApiResult<Json<Value>> {
    let options = match (r.options, s.integrations.entries().into_iter().find(|e| e.entry_id == id)) {
        (Some(mut o), Some(old)) => {
            let schema = s.integrations.get(&old.domain).map(|i| i.config_schema());
            super::keep_secrets(&mut o, &old.options, schema.as_ref());
            Some(o)
        }
        (o, _) => o,
    };
    let e = s.integrations.update_entry(&id, r.title, options, r.enabled).await?;
    Ok(Json(json!(redacted_status(&s, &e))))
}

/// Entry status with secret options redacted (create / update responses).
fn redacted_status(s: &AppState, e: &crate::integrations::ConfigEntry) -> crate::integrations::EntryStatus {
    let mut st = s.integrations.entry_status(e);
    let schema = s.integrations.get(&e.domain).map(|i| i.config_schema());
    super::redact_options(&mut st.entry.options, schema.as_ref());
    st
}

async fn delete_entry(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.integrations.delete_entry(&id).await?;
    Ok(Json(json!({})))
}

/// mDNS scan (5 s) for ESPHome devices not yet set up as a config entry.
async fn esphome_discover(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let found = crate::integrations::esphome::discover(std::time::Duration::from_secs(5)).await?;
    let configured: Vec<String> = s.integrations.entries().iter().filter(|e| e.domain == "esphome").filter_map(|e| e.options.get("host").and_then(Value::as_str).map(|h| h.trim().trim_end_matches('.').to_lowercase())).collect();
    let fresh: Vec<_> = found
        .into_iter()
        .filter(|d| {
            let host = d.host.to_lowercase();
            let mdns_name = format!("{}.local", d.name.to_lowercase());
            !configured.iter().any(|c| *c == host || *c == mdns_name)
        })
        .collect();
    Ok(Json(json!(fresh)))
}

async fn plugins(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let mut l = plugin_list(&s);
    if !u.0.role.is_admin() {
        l.iter_mut().for_each(|p| p.options.clear());
    }
    Json(json!(l))
}

#[derive(Deserialize)]
struct InstallReq {
    source: String,
}

async fn install_plugin(State(s): State<AppState>, _o: Owner, Json(r): Json<InstallReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(redacted_plugin(s.plugins.install(r.source.trim()).await?))))
}

async fn remove_plugin(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.plugins.remove(&id).await?;
    Ok(Json(json!({})))
}

async fn plugin_options(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(o): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    s.plugins.set_options(&id, o).await?;
    Ok(Json(json!(s.plugins.info(&id).map(redacted_plugin))))
}

async fn plugin_logs(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> Json<Value> {
    Json(json!(s.plugins.logs(&id)))
}

async fn plugin_action(State(s): State<AppState>, _a: Admin, Path((id, action)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    if s.plugins.info(&id).is_none() {
        return Err(not_found("plugin"));
    }
    match action.as_str() {
        "start" => s.plugins.start_plugin(&id),
        "stop" => s.plugins.stop(&id).await?,
        "restart" => s.plugins.restart(&id).await?,
        "enable" => s.plugins.set_enabled(&id, true).await?,
        "disable" => s.plugins.set_enabled(&id, false).await?,
        _ => return Err(not_found("action")),
    }
    Ok(Json(json!(s.plugins.info(&id).map(redacted_plugin))))
}

// ------------------------------------------------------------------ AI

async fn ai_config(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let mut v = s.ai.config_json();
    if !u.0.role.is_admin() {
        if let Some(o) = v.as_object_mut() {
            for k in ["base_url", "system_prompt_extra"] {
                o.remove(k);
            }
        }
    }
    Json(v)
}

#[derive(Deserialize)]
struct AiConfigReq {
    #[serde(flatten)]
    cfg: AiConfig,
    api_key: Option<String>,
}

async fn put_ai_config(State(s): State<AppState>, _a: Admin, Json(r): Json<AiConfigReq>) -> ApiResult<Json<Value>> {
    s.ai.set_config(r.cfg, r.api_key)?;
    Ok(Json(s.ai.config_json()))
}

#[derive(Deserialize, Default)]
struct ModelsReq {
    provider: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    allow_local: Option<bool>,
}

/// Models the provider offers (admin: may use the stored API key).
async fn ai_models(State(s): State<AppState>, _a: Admin, body: Option<Json<ModelsReq>>) -> ApiResult<Json<Value>> {
    let r = body.map(|Json(r)| r).unwrap_or_default();
    let models = s.ai.list_models(r.provider, r.base_url, r.api_key, r.allow_local).await?;
    Ok(Json(json!({ "models": models })))
}

#[derive(Deserialize)]
struct ConvReq {
    #[serde(default)]
    text: String,
    conversation_id: Option<String>,
    #[serde(default)]
    attachments: Vec<crate::ai::provider::Attachment>,
}

/// The assistant acts as the user; from away (relay) its sensitive actions wait for an
/// approval with step-up.
fn caller(s: &AppState, u: &CurrentUser, req: &ReqCtx) -> Caller {
    Caller::user(s.principal(&u.0).with_remote(req.relay)).with_language(Some(s.hub.core_config().resolve_language(u.0.language.as_deref(), None).to_owned()))
}

async fn ai_converse(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<ConvReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.ai.converse_with(&r.text, &r.attachments, r.conversation_id, caller(&s, &u, &req), None).await?)))
}

async fn ai_stream(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<ConvReq>) -> impl IntoResponse {
    let who = caller(&s, &u, &req);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AiEvent>();
    let ai = s.ai.clone();
    let tx2 = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = ai.converse_with(&r.text, &r.attachments, r.conversation_id, who, Some(tx)).await {
            let _ = tx2.send(AiEvent::Error { message: format!("{e:#}") });
        }
    });
    let stream = async_stream::stream! {
        while let Some(ev) = rx.recv().await {
            let v = serde_json::to_value(&ev).unwrap_or_default();
            let name = v.get("event").and_then(Value::as_str).unwrap_or("message").to_owned();
            let mut data = v.clone();
            if let Some(o) = data.as_object_mut() { o.remove("event"); }
            let done = matches!(ev, AiEvent::Done { .. } | AiEvent::Error { .. });
            yield Ok::<_, std::convert::Infallible>(SseEvent::default().event(name).data(data.to_string()));
            if done { break; }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn tls_ca_cert() -> ApiResult<Response> {
    let t = crate::tls::current().ok_or_else(|| not_found("HTTPS is off (http.https_port = 0)"))?;
    // DER as application/x-x509-ca-cert: iOS/macOS/Android open their "install certificate" flow for it.
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-x509-ca-cert".to_owned()),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"alfred-local-ca.crt\"".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        t.ca_der().to_vec(),
    )
        .into_response())
}

async fn tls_status(_u: CurrentUser) -> Json<Value> {
    Json(crate::tls::current().map(|t| t.status()).unwrap_or_else(|| json!({ "enabled": false })))
}

async fn ai_conversations(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(json!(s.ai.conversations(Some(&u.0.id))))
}

async fn ai_conversation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let c = s.ai.conversation(&id).filter(|c| c.user_id.as_deref() == Some(u.0.id.as_str()) || u.0.role.is_admin()).ok_or_else(|| not_found("conversation"))?;
    Ok(Json(json!({ "id": c.id, "title": c.title, "messages": c.messages })))
}

async fn ai_delete_conversation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    // Only the owner (or an admin) may delete; others get the same 404 as a missing id.
    s.ai.conversation(&id).filter(|c| c.user_id.as_deref() == Some(u.0.id.as_str()) || u.0.role.is_admin()).ok_or_else(|| not_found("conversation"))?;
    s.ai.delete_conversation(&id)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct PromptReq {
    prompt: String,
}

async fn ai_automation(State(s): State<AppState>, _a: Admin, Json(r): Json<PromptReq>) -> ApiResult<Json<Value>> {
    Ok(Json(s.ai.draft_automation(&r.prompt).await?))
}

async fn ai_insights(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    Ok(Json(s.ai.insights().await?))
}

// ------------------------------------------------------------------ remote

async fn remote_info(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(s.remote.info())
}

#[derive(Deserialize)]
struct RemoteReq {
    enabled: bool,
    #[serde(default)]
    relay_url: String,
    /// Relay registration token (omit to keep, "" to clear).
    registration_token: Option<String>,
}

async fn put_remote(State(s): State<AppState>, _a: Admin, Json(r): Json<RemoteReq>) -> ApiResult<Json<Value>> {
    Ok(Json(s.remote.configure(r.enabled, r.relay_url, r.registration_token)?))
}

/// Admins: full status with logs; others the summary (no paths, versions or logs).
async fn cloudflare_info(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let cf = &s.remote.cloudflare;
    Json(if u.0.role.is_admin() { cf.info(true) } else { cf.summary() })
}

#[derive(Deserialize)]
struct CloudflareReq {
    enabled: Option<bool>,
    /// Write-only: omit to keep, "" to clear. Never returned.
    token: Option<String>,
    /// `https://home.example.com` (omit to keep, "" to clear).
    public_url: Option<String>,
    /// Absolute path to cloudflared (omit to keep, "" = search PATH).
    binary_path: Option<String>,
}

async fn put_cloudflare(State(s): State<AppState>, a: Admin, Json(r): Json<CloudflareReq>) -> Result<Json<Value>, super::MsgApiError> {
    // The cloudflared path names a program the hub runs: changing it is owner-only.
    // Admins may resend the current value (the settings form always includes it).
    if let Some(p) = r.binary_path.as_deref() {
        if a.0.role != crate::auth::Role::Owner {
            let wanted = crate::remote::cloudflare::normalize_binary_path(p).map_err(|e| super::MsgApiError(StatusCode::BAD_REQUEST, e))?;
            let current = s.remote.cloudflare.info(false)["binary_path"].as_str().map(str::to_owned);
            if wanted != current {
                tracing::warn!("cloudflare tunnel: {} (not the owner) tried to change the cloudflared path", a.0.username);
                return Err(super::MsgApiError::msg(StatusCode::FORBIDDEN, crate::i18n::Msg::new("remote.cloudflare.error.binary_path_owner")));
            }
        }
    }
    let v = s.remote.cloudflare.configure(r.enabled, r.token, r.public_url, r.binary_path).map_err(|e| super::MsgApiError(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("cloudflare tunnel: settings changed by {}", a.0.username);
    Ok(Json(v))
}

async fn cloudflare_restart(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    s.remote.cloudflare.start();
    Json(s.remote.cloudflare.info(true))
}

async fn cloudflare_test(State(s): State<AppState>, _a: Admin) -> Result<Json<Value>, super::MsgApiError> {
    Ok(Json(s.remote.cloudflare.test_public().await.map_err(|e| super::MsgApiError(StatusCode::BAD_REQUEST, e))?))
}

#[derive(Deserialize, Default)]
struct PairReq {
    #[serde(default)]
    name: String,
    /// Used when remote access is not connected (LAN pairing): the UI's own URL.
    base_url: Option<String>,
}

async fn remote_pair(State(s): State<AppState>, u: CurrentUser, body: Option<Json<PairReq>>) -> ApiResult<Json<Value>> {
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

// ------------------------------------------------------------------ webhooks & system

/// Rate limits for `/api/webhook/<id>` (one hub per process).
static WEBHOOK_GUARD: std::sync::LazyLock<crate::automation::webhook::Guard> = std::sync::LazyLock::new(Default::default);

/// Unauthenticated webhook trigger (see `automation::webhook`): POST / PUT fire the
/// `webhook` event; GET / HEAD only when a trigger for this id allows them (else 405).
/// Always 200 otherwise, whether or not a trigger listens (ids are not enumerable).
async fn webhook(State(s): State<AppState>, method: axum::http::Method, ip: ClientIp, headers: axum::http::HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, body: Bytes) -> StatusCode {
    if !WEBHOOK_GUARD.allow(&id, &ip.0) {
        return StatusCode::TOO_MANY_REQUESTS;
    }
    let method = method.as_str().to_ascii_uppercase();
    if matches!(method.as_str(), "GET" | "HEAD") && !crate::automation::webhook::method_allowed(&s.engine, &id, &method) {
        return StatusCode::METHOD_NOT_ALLOWED;
    }
    let relay = super::via_relay(&headers);
    let local = !relay && (crate::automation::webhook::is_local_ip(&ip.0) || s.auth.is_trusted_network(&ip.0, relay));
    let text = String::from_utf8_lossy(&body).to_string();
    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    s.hub.bus.fire(Event::new(EVENT_WEBHOOK, json!({ "webhook_id": id, "json": json_body, "data": text, "query": q, "method": method, "local": local }), Context::new()));
    StatusCode::OK
}

fn rss_kb() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()
}

async fn system(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let mut v = json!({
        "version": s.hub.version,
        "uptime_s": s.hub.started_at.elapsed().as_secs(),
        "memory_rss_kb": rss_kb(),
        "cpu_count": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "entities": s.hub.states.len(),
        "automations": s.engine.list().len(),
        "plugins": s.plugins.list().len(),
        "db_size_bytes": s.hub.storage.size_bytes(),
        "config_dir": s.hub.config_dir,
        "keepalive": crate::keepalive::status(),
        "disk_writes": s.hub.storage.writes(),
    });
    if !u.0.role.is_admin() {
        if let Some(o) = v.as_object_mut() {
            o.remove("config_dir");
        }
        // The crash note carries log lines.
        if let Some(sm) = v.pointer_mut("/keepalive/safe_mode").and_then(Value::as_object_mut) {
            sm.remove("crash");
        }
    }
    Json(v)
}

async fn restart(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    tracing::warn!("restart requested via API");
    let hub = s.hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
        hub.trigger_shutdown();
    });
    Json(json!({}))
}

/// Update status plus the owner's upload settings.
fn update_status_json(s: &AppState) -> Value {
    let mut v = crate::update::status(&s.hub.config_dir);
    v["allow_unsigned"] = json!(crate::update::allow_unsigned(&s.hub.storage));
    v["upload_key"] = json!(crate::update::settings().public_key.is_some());
    v
}

async fn update_status(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(update_status_json(&s))
}

/// Owner only (#51): raw body = a release archive `alfred-linux-<arch>.tar.gz` (or a bare `alfred`
/// binary) with its detached signature (`<file>.sig`) in `X-Alfred-Signature`, checked against the
/// release key; unsigned only when the owner allowed unsigned builds. Streamed to disk (never whole
/// in RAM, #52), then staged for the root update helper, which restarts the hub.
async fn update_upload(State(s): State<AppState>, Owner(o): Owner, headers: axum::http::HeaderMap, body: axum::body::Body) -> Result<Json<Value>, super::MsgApiError> {
    let max = crate::update::MAX_BYTES as u64;
    let too_large = crate::i18n::Msg::new("update.error.too_large").p("mb", max / 1024 / 1024);
    let up = super::upload::to_file(body, &crate::update::upload_temp(&s.hub.config_dir), max, too_large).await?;
    let sig = headers.get(crate::update::SIG_HEADER).and_then(|v| v.to_str().ok());
    let signed = crate::update::verify_upload(crate::update::settings().public_key.as_deref(), &up.sha256, sig, crate::update::allow_unsigned(&s.hub.storage))
        .map_err(|e| super::MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    if !signed {
        tracing::warn!("update: {} uploaded an UNSIGNED build (sha256 {}): unsigned builds are allowed", o.username, up.sha256);
    }
    let dir = s.hub.config_dir.clone();
    let tmp = up.path.clone();
    tokio::task::spawn_blocking(move || crate::update::stage_upload(&dir, &tmp))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| super::MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(update_status_json(&s)))
}

/// Check the signed release feed now.
async fn update_check(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    crate::update::check().await;
    Json(update_status_json(&s))
}

/// Download, verify and stage the newest signed release (owner only, #51).
async fn update_install(State(s): State<AppState>, _o: Owner) -> Result<Json<Value>, super::MsgApiError> {
    let v = crate::update::install(&s.hub.config_dir).await.map_err(|e| super::MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    let mut st = update_status_json(&s);
    st["installing"] = json!(v);
    Ok(Json(st))
}

#[derive(Deserialize)]
struct UpdateConfig {
    allow_unsigned: bool,
}

/// Owner's developer switch: accept uploaded builds without a release signature.
async fn update_config(State(s): State<AppState>, Owner(o): Owner, Json(r): Json<UpdateConfig>) -> ApiResult<Json<Value>> {
    crate::update::set_allow_unsigned(&s.hub.storage, r.allow_unsigned)?;
    tracing::warn!("update: {} {} unsigned build uploads", o.username, if r.allow_unsigned { "allowed" } else { "disallowed" });
    Ok(Json(update_status_json(&s)))
}

#[derive(Deserialize)]
struct LogsQ {
    limit: Option<usize>,
}

async fn system_logs(_a: Admin, Query(q): Query<LogsQ>) -> Json<Value> {
    Json(json!(crate::logbuf::tail(q.limit.unwrap_or(200).min(2000))))
}

#[derive(Deserialize)]
struct ImportReq {
    automations: Option<String>,
    scripts: Option<String>,
    scenes: Option<String>,
    /// Blueprint files: `automation/<path>.yaml` / `script/<path>.yaml` → YAML.
    #[serde(default)]
    blueprints: HashMap<String, String>,
    /// HA config directory on the hub's filesystem (reads automations.yaml,
    /// scripts.yaml, scenes.yaml and blueprints/**).
    config_dir: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

async fn import_ha(State(s): State<AppState>, _a: Admin, Json(r): Json<ImportReq>) -> ApiResult<Json<Value>> {
    use crate::automation::import::{import, import_config_dir, BlueprintFile};
    if let Some(dir) = r.config_dir.as_deref().filter(|d| !d.trim().is_empty()) {
        let rep = import_config_dir(&s.engine, &s.hub, std::path::Path::new(dir.trim()), r.dry_run)?;
        return Ok(Json(json!(rep)));
    }
    let mut files = vec![];
    for (k, yaml) in r.blueprints {
        let (domain, path) = k.trim_start_matches("blueprints/").split_once('/').ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, format!("blueprint key '{k}' must be <domain>/<path>")))?;
        files.push(BlueprintFile { domain: domain.to_owned(), path: path.to_owned(), yaml });
    }
    files.sort_by(|a, b| (&a.domain, &a.path).cmp(&(&b.domain, &b.path)));
    let rep = import(&s.engine, &s.hub, &files, r.automations.as_deref(), r.scripts.as_deref(), r.scenes.as_deref(), r.dry_run)?;
    Ok(Json(json!(rep)))
}

// ------------------------------------------------------------------ plugin store

#[derive(Deserialize)]
struct RefreshQ {
    #[serde(default)]
    refresh: Option<String>,
}

async fn store_list(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RefreshQ>) -> Json<Value> {
    // Refreshing fetches every registry URL: admins only; others get the cached listing.
    if !u.0.role.is_admin() {
        let mut v = s.store.listing_cached();
        if let Some(o) = v.as_object_mut() {
            o.remove("errors");
        }
        return Json(v);
    }
    Json(s.store.listing(q.refresh.is_some_and(|r| r != "0" && r != "false")).await)
}

#[derive(Deserialize)]
struct RegistriesReq {
    registries: Vec<String>,
}

async fn store_set(State(s): State<AppState>, _o: Owner, Json(r): Json<RegistriesReq>) -> ApiResult<Json<Value>> {
    s.store.set_registries(r.registries)?;
    Ok(Json(s.store.listing(true).await))
}

#[derive(Deserialize)]
struct StoreInstallReq {
    id: String,
    registry: Option<String>,
}

async fn store_install(State(s): State<AppState>, _o: Owner, Json(r): Json<StoreInstallReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(redacted_plugin(s.store.install(&r.id, r.registry.as_deref()).await?))))
}

// ------------------------------------------------------------------ statistics & energy

#[derive(Deserialize)]
struct StatsQ {
    entity_id: Option<String>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    period: Option<String>,
}

fn stats_window(q: &StatsQ, default_days: i64) -> ApiResult<(DateTime<Utc>, DateTime<Utc>, crate::core::statistics::Period)> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = q.start.unwrap_or(end - chrono::Duration::days(default_days));
    if start >= end {
        return Err(ApiError(StatusCode::BAD_REQUEST, "start must be before end".into()));
    }
    let period = crate::core::statistics::Period::parse(q.period.as_deref().unwrap_or("hour")).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, format!("period must be {}", crate::core::statistics::PERIODS)))?;
    Ok((start, end, period))
}

async fn statistics(State(s): State<AppState>, u: CurrentUser, Query(q): Query<StatsQ>) -> ApiResult<Json<Value>> {
    let ids: Vec<String> = q.entity_id.as_deref().unwrap_or("").split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned).take(50).collect();
    if ids.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "entity_id is required".into()));
    }
    let p = s.principal(&u.0);
    let ids: Vec<String> = ids.into_iter().filter(|id| p.can_view(id)).collect();
    if ids.is_empty() {
        return Ok(Json(json!({})));
    }
    let (start, end, period) = stats_window(&q, 7)?;
    let start = clamp_start(&s, &u.0, start);
    let hub = s.hub.clone();
    let out = tokio::task::spawn_blocking(move || crate::core::statistics::query(&hub, &ids, start, end, period))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(Value::Object(out)))
}

async fn statistics_meta(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut m = crate::core::statistics::meta(&s.hub);
    m.retain(|x| p.can_view(&x.entity_id));
    Json(json!(m))
}

/// Whole-home summaries (energy): owner, admins and members with the full scope.
fn require_whole_home(s: &AppState, u: &crate::auth::User) -> ApiResult<()> {
    if !s.principal(u).all_scope() {
        return Err(ApiError(StatusCode::FORBIDDEN, "needs access to the whole home".into()));
    }
    Ok(())
}

async fn energy_config(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    require_whole_home(&s, &u.0)?;
    Ok(Json(json!(crate::energy::config(&s.hub))))
}

async fn put_energy_config(State(s): State<AppState>, _a: Admin, Json(c): Json<crate::energy::EnergyConfig>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(crate::energy::set_config(&s.hub, c)?)))
}

async fn energy_summary(State(s): State<AppState>, u: CurrentUser, Query(q): Query<StatsQ>) -> ApiResult<Json<Value>> {
    require_whole_home(&s, &u.0)?;
    let (start, end, period) = stats_window(&q, 1)?;
    let hub = s.hub.clone();
    let out = tokio::task::spawn_blocking(move || crate::energy::summary(&hub, start, end, period))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(out))
}

fn tempfile_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(format!(".backup-{}.redb", ulid::Ulid::new()))
}

/// Owner only: the archive holds every account's password hash and two-factor secret.
async fn backup(State(s): State<AppState>, _o: super::Owner) -> ApiResult<Response> {
    let dir = s.hub.config_dir.clone();
    // Make sure latest states are on disk.
    s.hub.snapshot_states();
    let storage = s.hub.storage.clone();
    let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        // The live database may be mid-write; archive a consistent snapshot instead.
        let snap = tempfile_path(&dir);
        storage.export_to(&snap)?;
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        let res = (|| -> anyhow::Result<()> {
            tar.append_path_with_name(&snap, "alfred.redb")?;
            Ok(())
        })();
        let _ = std::fs::remove_file(&snap);
        res?;
        for entry in std::fs::read_dir(&dir)? {
            let e = entry?;
            let name = e.file_name();
            let n = name.to_string_lossy();
            if n.starts_with('.') || n == "logs" || n.ends_with(".redb") || n.ends_with(".pre-reset") {
                continue;
            }
            if e.file_type()?.is_dir() {
                tar.append_dir_all(&*n, e.path())?;
            } else {
                tar.append_path_with_name(e.path(), &*n)?;
            }
        }
        Ok(tar.into_inner()?.finish()?)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let fname = format!("alfred-backup-{}.tar.gz", Utc::now().format("%Y%m%d-%H%M"));
    Ok(([(header::CONTENT_TYPE, "application/gzip".to_owned()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{fname}\""))], bytes).into_response())
}
