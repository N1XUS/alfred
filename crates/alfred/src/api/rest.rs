//! REST endpoints.

use super::{not_found, Admin, ApiError, ApiResult, AppState, ClientIp, CurrentUser, Owner};
use crate::ai::{AiConfig, AiEvent, Caller};
use crate::auth::perm::Cap;
use crate::auth::{Login, TokenKind};
use crate::automation::{Automation, Scene, Script};
use crate::core::{Context, Event, Target, EVENT_WEBHOOK};
use axum::body::{Body, Bytes};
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
        .route("/api/auth/me", get(me))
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
        .route("/api/webhook/{id}", post(webhook).get(webhook_get))
        .route("/api/system", get(system))
        .route("/api/system/restart", post(restart))
        .route("/api/system/logs", get(system_logs))
        .route("/api/system/update/check", post(update_check))
        .route("/api/system/update/install", post(update_install))
        .route("/api/system/update", get(update_status).post(update_upload).layer(axum::extract::DefaultBodyLimit::max(crate::update::MAX_BYTES + 1024)))
        .route("/api/backup", get(backup))
        .route("/api/import/homeassistant", post(import_ha))
}

fn ctx(u: &CurrentUser) -> Context {
    Context::user(u.0.id.clone())
}

// ------------------------------------------------------------------ auth

async fn health(State(s): State<AppState>) -> Json<Value> {
    // Not "ok" in safe mode, so the update helper rolls back a build that only starts that way.
    let status = if crate::keepalive::is_safe_mode() { "safe_mode" } else { "ok" };
    Json(json!({ "status": status, "version": s.hub.version }))
}

async fn onboarding_status(State(s): State<AppState>, ip: ClientIp) -> Json<Value> {
    let needs = s.auth.needs_onboarding();
    Json(json!({ "needs_onboarding": needs, "setup_code_required": needs && !ip.is_loopback() }))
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
}

async fn onboard(State(s): State<AppState>, ip: ClientIp, Json(r): Json<OnboardReq>) -> ApiResult<Json<Value>> {
    if !s.auth.needs_onboarding() {
        return Err(ApiError(StatusCode::FORBIDDEN, "already onboarded".into()));
    }
    let auth = s.auth.clone();
    let local = ip.is_loopback();
    let (username, password, name, code) = (r.username.clone(), r.password.clone(), r.name.clone(), r.setup_code.clone());
    let u = tokio::task::spawn_blocking(move || auth.onboard(&username, &password, &name, code.as_deref(), local))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| {
            let m = format!("{e:#}");
            ApiError(if m.contains("already onboarded") || m.contains("setup code") { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST }, m)
        })?;
    let mut c = s.hub.core_config();
    if let Some(v) = r.location_name {
        c.location_name = v;
    }
    if let Some(v) = r.latitude {
        c.latitude = v;
    }
    if let Some(v) = r.longitude {
        c.longitude = v;
    }
    if let Some(v) = r.time_zone.filter(|t| t.parse::<chrono_tz::Tz>().is_ok()) {
        c.time_zone = v;
    }
    if let Some(v) = r.unit_system {
        c.unit_system = v;
    }
    s.hub.set_core_config(c)?;
    let token = s.auth.issue(&u.id, "Onboarding", TokenKind::Session)?;
    Ok(Json(json!({ "token": token, "user": u })))
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

async fn login(State(s): State<AppState>, ClientIp(ip): ClientIp, headers: axum::http::HeaderMap, Json(r): Json<LoginReq>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let trusted = auth.is_trusted_network(&ip, super::via_relay(&headers));
    // Argon2 is CPU heavy (esp. on a Pi): keep it off the async workers.
    let res = tokio::task::spawn_blocking(move || auth.login(&r.username, &r.password, &ip, trusted)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?.map_err(login_error)?;
    Ok(Json(match res {
        Login::Token(token, user) => json!({ "token": token, "user": user }),
        Login::Mfa(challenge) => json!({ "mfa_required": true, "mfa_token": challenge }),
    }))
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
async fn login_mfa(State(s): State<AppState>, ClientIp(ip): ClientIp, Json(r): Json<MfaLoginReq>) -> ApiResult<Json<Value>> {
    let (token, user) = s.auth.login_mfa(&r.mfa_token, &r.code, &ip).map_err(login_error)?;
    Ok(Json(json!({ "token": token, "user": user })))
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

async fn mfa_enable(State(s): State<AppState>, u: CurrentUser, Json(r): Json<MfaCodeReq>) -> ApiResult<Json<Value>> {
    let codes = s.auth.mfa_enable(&u.0.id, &r.code)?;
    Ok(Json(json!({ "recovery_codes": codes })))
}

async fn mfa_recovery_codes(State(s): State<AppState>, u: CurrentUser, Json(r): Json<MfaCodeReq>) -> ApiResult<Json<Value>> {
    let codes = s.auth.mfa_recovery_codes(&u.0.id, &r.code)?;
    Ok(Json(json!({ "recovery_codes": codes })))
}

async fn mfa_disable(State(s): State<AppState>, u: CurrentUser, Json(r): Json<PasswordReq>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    tokio::task::spawn_blocking(move || auth.mfa_disable(&u.0.id, &r.password)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!({})))
}

/// Admin: turn off a user's two-factor sign-in (lost phone and recovery codes).
/// Admins of other admins / the owner: owner only.
async fn reset_user_mfa(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.auth.check_manage(&a, &id)?;
    s.auth.mfa_reset(&id)?;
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

async fn logout(State(s): State<AppState>, req: axum::http::Request<Body>) -> Json<Value> {
    let (parts, _) = req.into_parts();
    if let Some(t) = super::bearer(&parts) {
        s.auth.revoke_raw(&t);
    }
    Json(json!({}))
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
    Json(v)
}

#[derive(Deserialize)]
struct PasswordReq {
    password: String,
}

async fn change_password(State(s): State<AppState>, u: CurrentUser, headers: axum::http::HeaderMap, Json(r): Json<PasswordReq>) -> ApiResult<Json<Value>> {
    // Revokes every other session and long-lived token; the caller stays logged in.
    let keep = bearer_from_headers(&headers);
    let auth = s.auth.clone();
    tokio::task::spawn_blocking(move || auth.set_password_keep(&u.0.id, &r.password, keep.as_deref())).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!({})))
}

fn bearer_from_headers(h: &axum::http::HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")).map(|t| t.trim().to_owned())
}

/// Revoke all of the caller's tokens (sessions and long-lived) except the one used for
/// this request.
async fn revoke_all(State(s): State<AppState>, u: CurrentUser, headers: axum::http::HeaderMap) -> ApiResult<Json<Value>> {
    let keep = bearer_from_headers(&headers);
    let n = s.auth.revoke_all(&u.0.id, keep.as_deref())?;
    Ok(Json(json!({ "revoked": n })))
}

async fn list_tokens(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(json!(s.auth.tokens(&u.0.id)))
}

#[derive(Deserialize)]
struct NameReq {
    name: String,
}

async fn create_token(State(s): State<AppState>, u: CurrentUser, Json(r): Json<NameReq>) -> ApiResult<Json<Value>> {
    // Restricted users and guests get no tokens (a token would outlive a guest link's revocation).
    if u.0.role <= crate::auth::Role::Restricted {
        return Err(ApiError(StatusCode::FORBIDDEN, "this account cannot create access tokens".into()));
    }
    let name = if r.name.trim().is_empty() { "Token".to_owned() } else { r.name };
    let token = s.auth.issue(&u.0.id, &name, TokenKind::LongLived)?;
    let id = s.auth.tokens(&u.0.id).into_iter().find(|t| t.name == name && t.kind == TokenKind::LongLived).map(|t| t.id);
    Ok(Json(json!({ "id": id, "name": name, "token": token })))
}

async fn delete_token(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.auth.revoke(&u.0.id, &id)? {
        return Err(not_found("token"));
    }
    Ok(Json(json!({})))
}

async fn list_users(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(json!(s.auth.users()))
}

/// Create a user: `role` (member / restricted / guest; admin: owner only) or the
/// legacy `is_admin` flag.
async fn create_user(State(s): State<AppState>, Admin(a): Admin, Json(r): Json<crate::auth::NewUser>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let u = tokio::task::spawn_blocking(move || auth.create_user_as(&a, &r)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!(u)))
}

async fn update_user(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>, Json(r): Json<crate::auth::UserEdit>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let u = tokio::task::spawn_blocking(move || auth.update_user_as(&a, &id, &r)).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!(u)))
}

async fn delete_user(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.auth.delete_user_as(&a, &id)?;
    Ok(Json(json!({})))
}

/// Owner: hand ownership to an admin (the caller becomes an admin).
async fn transfer_ownership(State(s): State<AppState>, Owner(o): Owner, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.auth.transfer_ownership(&o, &id)?)))
}

// ------------------------------------------------------------------ core

async fn get_config(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    let mut v = json!(s.hub.core_config());
    v["version"] = json!(s.hub.version);
    v["components"] = json!(s.integrations.entries().iter().map(|e| e.domain.clone()).collect::<std::collections::BTreeSet<_>>());
    v["ai_enabled"] = json!(s.ai.enabled());
    Json(v)
}

async fn patch_config(State(s): State<AppState>, _a: Admin, Json(patch): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    let mut cur = serde_json::to_value(s.hub.core_config())?;
    for (k, v) in patch {
        if cur.get(&k).is_some() {
            cur[k] = v;
        }
    }
    let cfg: crate::core::CoreConfig = serde_json::from_value(cur)?;
    if cfg.time_zone.parse::<chrono_tz::Tz>().is_err() {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("unknown time zone {}", cfg.time_zone)));
    }
    s.hub.set_core_config(cfg.clone())?;
    Ok(Json(json!(cfg)))
}

async fn states(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(json!(s.principal(&u.0).filter_states(s.hub.states.all())))
}

async fn get_state(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let st = s.hub.states.get(&id).filter(|_| s.principal(&u.0).can_view(&id));
    Ok(Json(json!(st.ok_or_else(|| not_found("entity"))?)))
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

async fn call_service(State(s): State<AppState>, u: CurrentUser, Path((domain, service)): Path<(String, String)>, body: Option<Json<Map<String, Value>>>) -> ApiResult<Json<Value>> {
    let mut data = body.map(|b| b.0).unwrap_or_default();
    let target: Target = match data.remove("target") {
        Some(t) => serde_json::from_value(t)?,
        None => Target::default(),
    };
    let r = s.hub.call_service_as(&s.principal(&u.0), &domain, &service, target, data, ctx(&u)).await?;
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

/// Restricted users and guests see at most the last 24 h.
fn clamp_start(u: &crate::auth::User, start: DateTime<Utc>) -> DateTime<Utc> {
    if u.role <= crate::auth::Role::Restricted {
        start.max(Utc::now() - chrono::Duration::hours(24))
    } else {
        start
    }
}

async fn history(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RangeQ>) -> ApiResult<Json<Value>> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = clamp_start(&u.0, q.start.unwrap_or(end - chrono::Duration::hours(24)));
    let p = s.principal(&u.0);
    // Entities the caller can't see are left out (as if they had no history).
    let ids: Vec<String> = q.entity_id.unwrap_or_default().split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).take(50).collect();
    if ids.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "entity_id required".into()));
    }
    let ids: Vec<String> = ids.into_iter().filter(|id| p.can_view(id)).collect();
    let storage = s.hub.storage.clone();
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<Map<String, Value>> {
        let mut m = Map::new();
        for id in ids {
            m.insert(id.clone(), json!(storage.history(&id, start, end, 20_000)?));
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
    let start = clamp_start(&u.0, q.start.unwrap_or(end - chrono::Duration::hours(24)));
    let p = s.principal(&u.0);
    let entity = q.entity_id.as_deref().filter(|e| !e.is_empty());
    if p.is_admin() {
        return Ok(Json(json!(s.hub.storage.logbook(start, end, entity, 1000)?)));
    }
    if entity.is_some_and(|e| !p.can_view(e)) {
        return Ok(Json(json!([])));
    }
    let mut out = s.hub.storage.logbook(start, end, entity, 3000)?;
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

async fn render_template(State(s): State<AppState>, u: CurrentUser, Json(r): Json<TemplateReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "result": crate::template::render_untrusted(&s.hub, r.template, r.variables, Some(s.principal(&u.0))).await? })))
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

async fn dashboards(State(s): State<AppState>, _u: CurrentUser) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.hub.storage.scan::<Value>("dashboards/")?.into_iter().map(|(_, v)| v).collect::<Vec<_>>())))
}

async fn put_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut d): Json<Value>) -> ApiResult<Json<Value>> {
    d["id"] = json!(id);
    s.hub.storage.set(&format!("dashboards/{id}"), &d)?;
    Ok(Json(d))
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
    Json(json!(l))
}

async fn create_automation(State(s): State<AppState>, _a: Admin, Json(a): Json<Automation>) -> ApiResult<Json<Value>> {
    crate::automation::check::saving(&s.engine, &a)?;
    Ok(Json(json!(s.engine.save(a)?)))
}

async fn get_automation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let a = s.engine.get(&id).filter(|_| s.principal(&u.0).can_view(&automation_eid(&id)));
    Ok(Json(json!(a.ok_or_else(|| not_found("automation"))?)))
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

/// Manual trigger: needs `control` on the automation entity; its actions then run
/// with the hub's rights (automations run as system).
async fn trigger_automation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    let eid = automation_eid(&id);
    if s.engine.get(&id).is_none() || !p.can_view(&eid) {
        return Err(not_found("automation"));
    }
    if !p.can_control(&s.hub, &eid, "trigger") {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("not allowed to run {eid}")));
    }
    s.engine.trigger(&id, json!({ "platform": null, "description": "manual" }), ctx(&u), true);
    Ok(Json(json!({})))
}

async fn automation_traces(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> Json<Value> {
    if !s.principal(&u.0).can_view(&automation_eid(&id)) {
        return Json(json!([]));
    }
    Json(json!(s.engine.traces(&id)))
}

async fn list_scripts(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.scripts();
    l.retain(|x| p.can_view(&format!("script.{}", x.id)));
    Json(json!(l))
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
async fn run_script(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>, body: Option<Json<Map<String, Value>>>) -> ApiResult<Json<Value>> {
    let vars = body.map(|b| b.0).unwrap_or_default();
    let eid = format!("script.{}", id.trim_start_matches("script."));
    s.principal(&u.0).check_call(&s.hub, "script", "turn_on", &Target::entities([eid]), &vars).map_err(|d| ApiError(StatusCode::FORBIDDEN, d.0))?;
    let r = s.engine.run_script(&id, vars, ctx(&u), true).await?;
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

async fn integrations(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    let entries = s.integrations.entries();
    let mut out: Vec<Value> = s
        .integrations
        .list()
        .iter()
        .map(|i| {
            let schema = i.config_schema();
            let oauth = i.oauth2().map(|o| json!({ "console_url": o.console_url, "credentials": crate::integrations::oauth2::client(&s.hub, i.domain(), &o).is_some(), "device": o.device_authorize_url.is_some() }));
            let es: Vec<Value> = entries
                .iter()
                .filter(|e| e.domain == i.domain())
                .map(|e| {
                    let mut st = s.integrations.entry_status(e);
                    super::redact_options(&mut st.entry.options, Some(&schema));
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
    for p in plugin_list(&s) {
        // SDK v2 multi-entry plugins list their config entries like built-ins.
        let es: Vec<Value> = if p.multi_entry {
            s.plugins.entries_of(&p.domain).iter().map(|e| {
                let mut st = s.plugins.entry_status(e);
                super::redact_options(&mut st.entry.options, p.config_schema.as_ref());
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

async fn plugins(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(json!(plugin_list(&s)))
}

#[derive(Deserialize)]
struct InstallReq {
    source: String,
}

async fn install_plugin(State(s): State<AppState>, _a: Admin, Json(r): Json<InstallReq>) -> ApiResult<Json<Value>> {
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
}

/// Models the provider offers (admin: may use the stored API key).
async fn ai_models(State(s): State<AppState>, _a: Admin, body: Option<Json<ModelsReq>>) -> ApiResult<Json<Value>> {
    let r = body.map(|Json(r)| r).unwrap_or_default();
    let models = s.ai.list_models(r.provider, r.base_url, r.api_key).await?;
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

fn caller(s: &AppState, u: &CurrentUser) -> Caller {
    Caller::user(s.principal(&u.0))
}

async fn ai_converse(State(s): State<AppState>, u: CurrentUser, Json(r): Json<ConvReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.ai.converse_with(&r.text, &r.attachments, r.conversation_id, caller(&s, &u), None).await?)))
}

async fn ai_stream(State(s): State<AppState>, u: CurrentUser, Json(r): Json<ConvReq>) -> impl IntoResponse {
    let who = caller(&s, &u);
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

async fn webhook(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, body: Bytes) -> StatusCode {
    let text = String::from_utf8_lossy(&body).to_string();
    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    s.hub.bus.fire(Event::new(EVENT_WEBHOOK, json!({ "webhook_id": id, "json": json_body, "data": text, "query": q }), Context::new()));
    StatusCode::OK
}

async fn webhook_get(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> StatusCode {
    s.hub.bus.fire(Event::new(EVENT_WEBHOOK, json!({ "webhook_id": id, "json": null, "data": "", "query": q }), Context::new()));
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

async fn update_status(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(crate::update::status(&s.hub.config_dir))
}

/// Raw body = the new `alfred` binary. Staged for the root update helper, which restarts the hub.
async fn update_upload(State(s): State<AppState>, _a: Admin, body: Bytes) -> ApiResult<Json<Value>> {
    let dir = s.hub.config_dir.clone();
    tokio::task::spawn_blocking(move || crate::update::stage(&dir, &body))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    Ok(Json(crate::update::status(&s.hub.config_dir)))
}

/// Check the signed release feed now.
async fn update_check(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    crate::update::check().await;
    Json(crate::update::status(&s.hub.config_dir))
}

/// Download, verify and stage the newest signed release.
async fn update_install(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let v = crate::update::install(&s.hub.config_dir).await.map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    let mut st = crate::update::status(&s.hub.config_dir);
    st["installing"] = json!(v);
    Ok(Json(st))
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

async fn store_set(State(s): State<AppState>, _a: Admin, Json(r): Json<RegistriesReq>) -> ApiResult<Json<Value>> {
    s.store.set_registries(r.registries)?;
    Ok(Json(s.store.listing(true).await))
}

#[derive(Deserialize)]
struct StoreInstallReq {
    id: String,
    registry: Option<String>,
}

async fn store_install(State(s): State<AppState>, _a: Admin, Json(r): Json<StoreInstallReq>) -> ApiResult<Json<Value>> {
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
    let period = crate::core::statistics::Period::parse(q.period.as_deref().unwrap_or("hour")).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "period must be hour, day, week or month".into()))?;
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

async fn backup(State(s): State<AppState>, _a: Admin) -> ApiResult<Response> {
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
            if n.starts_with('.') || n == "logs" || n.ends_with(".redb") {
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
