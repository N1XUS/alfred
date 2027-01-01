//! OAuth 2.1 authorization server for MCP clients (Claude, IDEs, …).
//!
//! - Protected resource metadata (RFC 9728) and authorization server metadata
//!   (RFC 8414 / OIDC discovery path), path-suffixed variants for relay prefixes.
//! - Authorization code + PKCE (S256 only), `iss` in the response (RFC 9207),
//!   `resource` audience binding (RFC 8707).
//! - Clients: dynamic registration (RFC 7591) or client ID metadata documents
//!   (HTTPS `client_id` URL, fetched with the SSRF-guarded fetcher).
//! - Consent reuses the app's login: `/oauth/authorize` redirects to the UI
//!   (`#/oauth?request=…`), which calls `/api/oauth/requests/{id}` with the user's
//!   bearer token.
//! - Access tokens (1 h) and rotating refresh tokens (30 d) are stored in the auth
//!   token store as `OauthAccess` / `OauthRefresh` with a [`TokenGrant`]; they only
//!   work on `/api/mcp`.

use super::{base_url, resource_url};
use crate::ai::tools::audit::RateLimiter;
use crate::ai::tools::Level;
use crate::api::{ApiError, ApiResult, AppState, ClientIp, CurrentUser};
use crate::auth::{TokenGrant, TokenKind};
use crate::core::storage::Storage;
use axum::extract::{FromRequestParts, Path, Request, State};
use axum::http::{header, request::Parts, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;
use std::collections::HashMap;

const K_CLIENT: &str = "oauth/clients/";
pub const MAX_CLIENTS: usize = 200;
/// Never-approved registrations younger than this are kept (consent may be in progress).
const PENDING_KEEP_HOURS: i64 = 1;
/// Fresh never-approved registrations allowed per client IP.
pub const MAX_PENDING_PER_IP: usize = 20;
const MAX_REQUESTS: usize = 100;
const REQUEST_TTL_MIN: i64 = 10;
const CODE_TTL_SECS: i64 = 60;
const ACCESS_SECS: i64 = 3600;
const REFRESH_DAYS: i64 = 30;
const CIMD_CACHE_SECS: i64 = 600;
pub const SCOPES: &[&str] = &["mcp:read", "mcp:control", "mcp:admin"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    /// sha256 of the client secret (confidential clients only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_hash: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Address that registered the client (dynamic registration only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reg_ip: Option<String>,
}

#[derive(Debug, Clone)]
struct AuthRequest {
    id: String,
    client: Client,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    scope: Level,
    resource: String,
    issuer: String,
    created: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct Code {
    req: AuthRequest,
    user_id: String,
    scope: Level,
    allow_sensitive: bool,
    created: DateTime<Utc>,
}

pub struct OAuthState {
    requests: Mutex<HashMap<String, AuthRequest>>,
    codes: Mutex<HashMap<String, Code>>,
    cimd: Mutex<HashMap<String, (Client, DateTime<Utc>)>>,
    register_limit: RateLimiter,
    token_limit: RateLimiter,
    request_limit: RateLimiter,
    /// `/oauth/authorize` calls per client address.
    authorize_limit: RateLimiter,
    /// Client metadata documents fetched, hub-wide (each is an outgoing HTTPS request).
    fetch_limit: RateLimiter,
}

/// `/oauth/authorize` calls per minute per client address (IPv6 by /64).
pub const AUTHORIZE_PER_MIN: u32 = 30;
/// Client metadata documents fetched per minute, hub-wide.
pub const METADATA_FETCHES_PER_MIN: u32 = 20;

impl Default for OAuthState {
    fn default() -> Self {
        Self {
            requests: Mutex::new(HashMap::new()),
            codes: Mutex::new(HashMap::new()),
            cimd: Mutex::new(HashMap::new()),
            register_limit: RateLimiter::new(10),
            token_limit: RateLimiter::new(60),
            request_limit: RateLimiter::new(600),
            authorize_limit: RateLimiter::new(AUTHORIZE_PER_MIN),
            fetch_limit: RateLimiter::new(METADATA_FETCHES_PER_MIN),
        }
    }
}

impl OAuthState {
    /// Per-IP request budget for `/api/mcp`.
    pub fn allow_request(&self, key: &str) -> bool {
        self.request_limit.allow(key)
    }
}

pub fn routes() -> Router<AppState> {
    use axum::routing::{get, post};
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(protected_resource))
        .route("/.well-known/oauth-protected-resource/{*rest}", get(protected_resource))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/.well-known/oauth-authorization-server/{*rest}", get(server_metadata))
        .route("/.well-known/openid-configuration", get(server_metadata))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/oauth/register", post(register))
        .route("/oauth/revoke", post(revoke))
        .route("/api/oauth/requests/{id}", get(get_request).post(decide))
}

fn mcp(parts: &Parts) -> std::sync::Arc<super::Mcp> {
    parts.extensions.get::<std::sync::Arc<super::Mcp>>().cloned().expect("mcp extension")
}

/// Any `…/api/mcp` resource of this server (LAN, relay, proxy URLs).
pub fn same_resource_path(r: &str) -> bool {
    url::Url::parse(r).is_ok_and(|u| u.path().trim_end_matches('/').ends_with("/api/mcp"))
}

fn scope_str(l: Level) -> String {
    format!("mcp:{}", l.as_str())
}

/// Highest requested `mcp:*` scope (default control).
fn parse_scope(s: Option<&str>) -> Level {
    s.map(|s| s.split_whitespace().filter_map(Level::parse).max().unwrap_or(Level::Control)).unwrap_or(Level::Control)
}

fn sha(s: &str) -> String {
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
}

fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn oauth_error(status: StatusCode, error: &str, desc: &str) -> Response {
    no_store((status, Json(json!({ "error": error, "error_description": desc }))).into_response())
}

// ------------------------------------------------------------------ metadata

async fn protected_resource(State(st): State<AppState>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let base = base_url(&parts, &st);
    Json(json!({
        "resource": resource_url(&base),
        "authorization_servers": [base],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "Alfred home hub",
    }))
    .into_response()
}

pub fn server_metadata_for(base: &str) -> Value {
    json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "revocation_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "scopes_supported": SCOPES,
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
    })
}

async fn server_metadata(State(st): State<AppState>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    Json(server_metadata_for(&base_url(&parts, &st))).into_response()
}

// ------------------------------------------------------------------ clients

/// Redirect URI policy: https anywhere, http only to loopback, private-use schemes
/// (native apps) except dangerous ones; never fragments.
pub fn redirect_uri_ok(u: &str) -> bool {
    let Ok(url) = url::Url::parse(u) else { return false };
    if url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        "javascript" | "data" | "file" | "vbscript" | "about" | "blob" | "ftp" | "ws" | "wss" => false,
        s => s.contains('.') || s.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-'),
    }
}

fn is_loopback_http(u: &url::Url) -> bool {
    u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Exact match, except loopback redirect URIs may use any port (RFC 8252 §7.3).
fn redirect_matches(registered: &[String], requested: &str) -> bool {
    if registered.iter().any(|r| r == requested) {
        return true;
    }
    let Ok(req) = url::Url::parse(requested) else { return false };
    is_loopback_http(&req)
        && registered
            .iter()
            .filter_map(|r| url::Url::parse(r).ok())
            .any(|r| is_loopback_http(&r) && r.host_str() == req.host_str() && r.path() == req.path() && r.query() == req.query())
}

fn stored_client(storage: &Storage, id: &str) -> Option<Client> {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    storage.get(&format!("{K_CLIENT}{id}")).ok().flatten()
}

/// Resolve a client: registered, or a client ID metadata document (HTTPS URL).
async fn resolve_client(st: &AppState, oauth: &OAuthState, client_id: &str) -> Result<Client, String> {
    if !client_id.starts_with("https://") {
        return stored_client(&st.hub.storage, client_id).ok_or_else(|| "unknown client_id".to_owned());
    }
    if let Some((c, at)) = oauth.cimd.lock().get(client_id).cloned() {
        if Utc::now() - at < Duration::seconds(CIMD_CACHE_SECS) {
            return Ok(c);
        }
    }
    let url = url::Url::parse(client_id).map_err(|_| "invalid client_id URL")?;
    if url.path() == "/" || url.fragment().is_some() || !url.username().is_empty() {
        return Err("client_id URL must have a path and no fragment or credentials".into());
    }
    if !oauth.fetch_limit.allow("all") {
        return Err("too many client metadata lookups; try again in a minute".into());
    }
    let text = crate::automation::blueprint::fetch(client_id, false).await.map_err(|e| format!("client metadata: {e:#}"))?;
    let doc: Value = serde_json::from_str(&text).map_err(|_| "client metadata is not JSON")?;
    if doc.get("client_id").and_then(Value::as_str) != Some(client_id) {
        return Err("client metadata client_id mismatch".into());
    }
    let redirect_uris: Vec<String> =
        doc.get("redirect_uris").and_then(Value::as_array).map(|a| a.iter().filter_map(|u| u.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    if redirect_uris.is_empty() || redirect_uris.len() > 10 || !redirect_uris.iter().all(|u| redirect_uri_ok(u)) {
        return Err("client metadata redirect_uris invalid".into());
    }
    let name = doc.get("client_name").and_then(Value::as_str).unwrap_or(url.host_str().unwrap_or("client")).chars().take(100).collect();
    let c = Client { client_id: client_id.into(), client_name: name, redirect_uris, secret_hash: None, created_at: Utc::now(), reg_ip: None };
    let mut cache = oauth.cimd.lock();
    if cache.len() > 100 {
        cache.clear();
    }
    cache.insert(client_id.into(), (c.clone(), Utc::now()));
    Ok(c)
}

async fn register(State(st): State<AppState>, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let ip = ClientIp::from_request_parts(&mut parts, &st).await.map(|c| c.0).unwrap_or_default();
    if !mcp(&parts).oauth.register_limit.allow(&ip) {
        return oauth_error(StatusCode::TOO_MANY_REQUESTS, "slow_down", "too many registrations");
    }
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", "body too large");
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", "expected JSON") };
    let redirect_uris: Vec<String> =
        doc.get("redirect_uris").and_then(Value::as_array).map(|a| a.iter().filter_map(|u| u.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    if redirect_uris.is_empty() || redirect_uris.len() > 10 {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "1 to 10 redirect_uris required");
    }
    if let Some(bad) = redirect_uris.iter().find(|u| !redirect_uri_ok(u)) {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", &format!("redirect URI not allowed: {bad}"));
    }
    if let Some(gt) = doc.get("grant_types").and_then(Value::as_array) {
        if gt.iter().any(|g| !matches!(g.as_str(), Some("authorization_code" | "refresh_token"))) {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", "only authorization_code and refresh_token grants are supported");
        }
    }
    let method = doc.get("token_endpoint_auth_method").and_then(Value::as_str).unwrap_or("none").to_owned();
    if !matches!(method.as_str(), "none" | "client_secret_post" | "client_secret_basic") {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", "unsupported token_endpoint_auth_method");
    }
    let name: String = doc.get("client_name").and_then(Value::as_str).unwrap_or("MCP client").chars().filter(|c| !c.is_control()).take(100).collect();
    let storage = &st.hub.storage;
    if let Err(e) = make_room(st.auth.as_ref(), storage, &ip) {
        return oauth_error(StatusCode::TOO_MANY_REQUESTS, "temporarily_unavailable", e);
    }
    let secret = (method != "none").then(crate::auth::random_token);
    let c = Client {
        client_id: ulid::Ulid::new().to_string().to_lowercase(),
        client_name: name,
        redirect_uris,
        secret_hash: secret.as_deref().map(sha),
        created_at: Utc::now(),
        reg_ip: Some(ip),
    };
    if let Err(e) = storage.set(&format!("{K_CLIENT}{}", c.client_id), &c) {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.to_string());
    }
    let mut out = json!({
        "client_id": c.client_id, "client_id_issued_at": c.created_at.timestamp(), "client_name": c.client_name,
        "redirect_uris": c.redirect_uris, "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
        "token_endpoint_auth_method": method,
    });
    if let Some(s) = secret {
        out["client_secret"] = json!(s);
        out["client_secret_expires_at"] = json!(0);
    }
    no_store((StatusCode::CREATED, Json(out)).into_response())
}

/// Make room for one more registration (#50). Clients holding a live OAuth grant
/// are never evicted, nor never-approved ones younger than [`PENDING_KEEP_HOURS`]
/// (their consent may be in progress); stale never-approved ones go oldest first.
/// Refuses when the table is full of those or `ip` already has too many pending.
fn make_room(auth: &crate::auth::Auth, storage: &Storage, ip: &str) -> Result<(), &'static str> {
    let now = Utc::now();
    let approved: std::collections::HashSet<String> = auth
        .all_tokens()
        .into_iter()
        .filter(|t| matches!(t.kind, TokenKind::OauthAccess | TokenKind::OauthRefresh) && t.expires_at.is_none_or(|e| e > now))
        .filter_map(|t| t.grant.and_then(|g| g.client_id))
        .collect();
    let all = storage.scan::<Client>(K_CLIENT).unwrap_or_default();
    let fresh = |c: &Client| now - c.created_at < Duration::hours(PENDING_KEEP_HOURS);
    let mut pending: Vec<&(String, Client)> = all.iter().filter(|(_, c)| !approved.contains(&c.client_id)).collect();
    if pending.iter().filter(|(_, c)| fresh(c) && c.reg_ip.as_deref() == Some(ip)).count() >= MAX_PENDING_PER_IP {
        return Err("too many pending registrations from this address");
    }
    if all.len() < MAX_CLIENTS {
        return Ok(());
    }
    pending.retain(|(_, c)| !fresh(c));
    let need = all.len() + 1 - MAX_CLIENTS;
    if pending.len() < need {
        return Err("client table is full");
    }
    pending.sort_by_key(|(_, c)| c.created_at);
    for (k, _) in pending.iter().take(need) {
        let _ = storage.delete(k);
    }
    Ok(())
}

// ------------------------------------------------------------------ authorize

fn query_map(parts: &Parts) -> HashMap<String, String> {
    parts.uri.query().map(|q| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect()).unwrap_or_default()
}

fn with_params(uri: &str, params: &[(&str, &str)]) -> String {
    let mut u = url::Url::parse(uri).expect("validated redirect uri");
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
    }
    u.to_string()
}

fn error_redirect(redirect_uri: &str, state: Option<&str>, issuer: &str, error: &str, desc: &str) -> Response {
    let mut p = vec![("error", error), ("error_description", desc), ("iss", issuer)];
    if let Some(s) = state {
        p.push(("state", s));
    }
    Redirect::to(&with_params(redirect_uri, &p)).into_response()
}

async fn authorize(State(st): State<AppState>, req: Request) -> Response {
    let (mut parts, _) = req.into_parts();
    let m = mcp(&parts);
    let ip = ClientIp::from_request_parts(&mut parts, &st).await.map(|c| c.0).unwrap_or_default();
    if !m.oauth.authorize_limit.allow(&crate::mobile::rate_key(&ip)) {
        return (StatusCode::TOO_MANY_REQUESTS, "Too many authorization requests; try again in a minute.").into_response();
    }
    let base = base_url(&parts, &st);
    let q = query_map(&parts);
    let bad = |msg: &str| (StatusCode::BAD_REQUEST, format!("Authorization request rejected: {msg}")).into_response();
    let Some(client_id) = q.get("client_id") else { return bad("client_id missing") };
    let client = match resolve_client(&st, &m.oauth, client_id).await {
        Ok(c) => c,
        Err(e) => return bad(&e),
    };
    let redirect_uri = match q.get("redirect_uri") {
        Some(r) if redirect_matches(&client.redirect_uris, r) => r.clone(),
        Some(_) => return bad("redirect_uri is not registered for this client"),
        None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
        None => return bad("redirect_uri missing"),
    };
    let state = q.get("state").cloned();
    let err = |e: &str, d: &str| error_redirect(&redirect_uri, state.as_deref(), &base, e, d);
    if q.get("response_type").map(String::as_str) != Some("code") {
        return err("unsupported_response_type", "only response_type=code is supported");
    }
    let Some(challenge) = q.get("code_challenge").filter(|c| (43..=128).contains(&c.len())) else {
        return err("invalid_request", "PKCE code_challenge required");
    };
    if q.get("code_challenge_method").map(String::as_str) != Some("S256") {
        return err("invalid_request", "code_challenge_method must be S256");
    }
    let resource = match q.get("resource") {
        Some(r) if same_resource_path(r) || r.trim_end_matches('/') == base => resource_url(&base),
        Some(_) => return err("invalid_target", "unknown resource"),
        None => resource_url(&base),
    };
    let r = AuthRequest {
        id: crate::auth::random_token()[..32].to_owned(),
        client,
        redirect_uri: redirect_uri.clone(),
        state: state.clone(),
        challenge: challenge.clone(),
        scope: parse_scope(q.get("scope").map(String::as_str)),
        resource,
        issuer: base.clone(),
        created: Utc::now(),
    };
    {
        let mut reqs = m.oauth.requests.lock();
        reqs.retain(|_, r| Utc::now() - r.created < Duration::minutes(REQUEST_TTL_MIN));
        if reqs.len() >= MAX_REQUESTS {
            return err("temporarily_unavailable", "too many pending authorization requests");
        }
        reqs.insert(r.id.clone(), r.clone());
    }
    Redirect::to(&format!("{base}/#/oauth?request={}", r.id)).into_response()
}

fn pending_request(parts: &Parts, id: &str) -> ApiResult<AuthRequest> {
    let m = mcp(parts);
    let reqs = m.oauth.requests.lock();
    reqs.get(id).filter(|r| Utc::now() - r.created < Duration::minutes(REQUEST_TTL_MIN)).cloned().ok_or_else(|| crate::api::not_found("authorization request"))
}

fn max_scope(user: &crate::auth::User) -> Level {
    Level::max_for(user.role)
}

/// Restricted users and guests never hold agent tokens (as with `/api/mcp/tokens`).
fn may_consent(user: &crate::auth::User) -> ApiResult<()> {
    if user.role <= crate::auth::Role::Restricted {
        return Err(ApiError(StatusCode::FORBIDDEN, "your account cannot connect assistants".into()));
    }
    Ok(())
}

async fn get_request(CurrentUser(user): CurrentUser, Path(id): Path<String>, req: Request) -> ApiResult<Json<Value>> {
    may_consent(&user)?;
    let (parts, _) = req.into_parts();
    let r = pending_request(&parts, &id)?;
    let host =
        url::Url::parse(&r.redirect_uri).ok().and_then(|u| u.host_str().map(str::to_owned).or_else(|| Some(format!("{}:", u.scheme())))).unwrap_or_default();
    Ok(Json(json!({
        "id": r.id, "client_name": r.client.client_name, "client_id": r.client.client_id, "redirect_host": host,
        "scope": r.scope.min(max_scope(&user)).as_str(), "max_scope": max_scope(&user).as_str(),
    })))
}

#[derive(Deserialize)]
struct Decision {
    approve: bool,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    allow_sensitive: bool,
}

/// Approving mints tokens that outlive the session: like creating a token, it needs the
/// password (or an authenticator code) re-entered recently, at home too. The request
/// stays open meanwhile; declining is always free.
async fn decide(
    State(st): State<AppState>,
    CurrentUser(user): CurrentUser,
    ctx: crate::api::ReqCtx,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let (parts, body) = req.into_parts();
    let read = async {
        may_consent(&user)?;
        let bytes = axum::body::to_bytes(body, 16 * 1024).await.map_err(|_| ApiError(StatusCode::BAD_REQUEST, "body too large".into()))?;
        Ok::<Decision, ApiError>(serde_json::from_slice(&bytes)?)
    };
    let d = read.await.map_err(|e| e.into_response())?;
    if d.approve && ctx.token.as_deref().is_none_or(|t| !st.auth.step_up_fresh(t)) {
        return Err(crate::api::step_up_challenge(&st, &user, "Changing accounts and access".into()).into_response());
    }
    decided(&user, &id, &parts, d).map_err(|e| e.into_response())
}

fn decided(user: &crate::auth::User, id: &str, parts: &Parts, d: Decision) -> ApiResult<Json<Value>> {
    let m = mcp(parts);
    let r = m
        .oauth
        .requests
        .lock()
        .remove(id)
        .filter(|r| Utc::now() - r.created < Duration::minutes(REQUEST_TTL_MIN))
        .ok_or_else(|| crate::api::not_found("authorization request"))?;
    if !d.approve {
        let mut p = vec![("error", "access_denied"), ("iss", r.issuer.as_str())];
        if let Some(s) = &r.state {
            p.push(("state", s));
        }
        return Ok(Json(json!({ "redirect_to": with_params(&r.redirect_uri, &p) })));
    }
    let wanted = d.scope.as_deref().and_then(Level::parse).unwrap_or(r.scope);
    if wanted > max_scope(user) {
        return Err(ApiError(StatusCode::FORBIDDEN, "scope exceeds your role".into()));
    }
    let code = crate::auth::random_token();
    {
        let mut codes = m.oauth.codes.lock();
        codes.retain(|_, c| Utc::now() - c.created < Duration::seconds(CODE_TTL_SECS));
        codes.insert(sha(&code), Code { req: r.clone(), user_id: user.id.clone(), scope: wanted, allow_sensitive: d.allow_sensitive, created: Utc::now() });
    }
    tracing::info!("OAuth: {} granted {} to client {}", user.username, scope_str(wanted), r.client.client_name);
    let mut p = vec![("code", code.as_str()), ("iss", r.issuer.as_str())];
    if let Some(s) = &r.state {
        p.push(("state", s));
    }
    Ok(Json(json!({ "redirect_to": with_params(&r.redirect_uri, &p) })))
}

// ------------------------------------------------------------------ token

/// Client authentication at the token endpoint: secret (basic or post) for
/// confidential clients, none for public ones.
fn client_auth(parts: &Parts, form: &HashMap<String, String>) -> (Option<String>, Option<String>) {
    if let Some(b) = parts.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|h| h.strip_prefix("Basic ")) {
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b.trim()) {
            if let Ok(s) = String::from_utf8(raw) {
                if let Some((id, sec)) = s.split_once(':') {
                    let dec = |x: &str| url::form_urlencoded::parse(format!("a={x}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default();
                    return (Some(dec(id)), Some(dec(sec)));
                }
            }
        }
    }
    (form.get("client_id").cloned(), form.get("client_secret").cloned())
}

fn secret_ok(c: &Client, secret: Option<&str>) -> bool {
    match (&c.secret_hash, secret) {
        (None, _) => true,
        (Some(h), Some(s)) => {
            let x = sha(s);
            h.len() == x.len() && h.bytes().zip(x.bytes()).fold(0u8, |a, (p, q)| a | (p ^ q)) == 0
        }
        (Some(_), None) => false,
    }
}

fn issue_pair(st: &AppState, user_id: &str, client: &Client, scope: Level, allow_sensitive: bool, resource: &str, family: &str) -> anyhow::Result<Value> {
    let grant = TokenGrant {
        scope: scope.as_str().into(),
        allow_sensitive,
        client_id: Some(client.client_id.clone()),
        client_name: Some(client.client_name.clone()),
        resource: Some(resource.into()),
        family: Some(family.into()),
        ..Default::default()
    };
    let name = format!("{} (OAuth)", client.client_name);
    let (access, _) = st.auth.issue_with(user_id, &name, TokenKind::OauthAccess, Some(grant.clone()), Some(Utc::now() + Duration::seconds(ACCESS_SECS)))?;
    let (refresh, _) = st.auth.issue_with(user_id, &name, TokenKind::OauthRefresh, Some(grant), Some(Utc::now() + Duration::days(REFRESH_DAYS)))?;
    Ok(json!({ "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_SECS, "refresh_token": refresh, "scope": scope_str(scope) }))
}

pub fn pkce_ok(verifier: &str, challenge: &str) -> bool {
    if !(43..=128).contains(&verifier.len()) || !verifier.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~')) {
        return false;
    }
    let calc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    calc.len() == challenge.len() && calc.bytes().zip(challenge.bytes()).fold(0u8, |a, (p, q)| a | (p ^ q)) == 0
}

async fn read_form(body: axum::body::Body) -> Option<HashMap<String, String>> {
    let bytes = axum::body::to_bytes(body, 64 * 1024).await.ok()?;
    Some(url::form_urlencoded::parse(&bytes).into_owned().collect())
}

async fn token(State(st): State<AppState>, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let ip = ClientIp::from_request_parts(&mut parts, &st).await.map(|c| c.0).unwrap_or_default();
    let m = mcp(&parts);
    if !m.oauth.token_limit.allow(&ip) {
        return oauth_error(StatusCode::TOO_MANY_REQUESTS, "slow_down", "too many token requests");
    }
    let Some(form) = read_form(body).await else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "bad form body") };
    let (client_id, secret) = client_auth(&parts, &form);
    let Some(client_id) = client_id else { return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "client_id required") };
    let client = match resolve_client(&st, &m.oauth, &client_id).await {
        Ok(c) => c,
        Err(e) => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", &e),
    };
    if !secret_ok(&client, secret.as_deref()) {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "client authentication failed");
    }
    let f = |k: &str| form.get(k).map(String::as_str);
    match f("grant_type") {
        Some("authorization_code") => {
            let Some(code) = f("code") else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "code required") };
            let Some(c) = m.oauth.codes.lock().remove(&sha(code)) else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown or used code") };
            if Utc::now() - c.created > Duration::seconds(CODE_TTL_SECS) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "code expired");
            }
            if c.req.client.client_id != client.client_id {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "code was issued to another client");
            }
            if f("redirect_uri").is_some_and(|r| r != c.req.redirect_uri) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "redirect_uri mismatch");
            }
            if !pkce_ok(f("code_verifier").unwrap_or(""), &c.req.challenge) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed");
            }
            if f("resource").is_some_and(|r| !same_resource_path(r)) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_target", "unknown resource");
            }
            let family = ulid::Ulid::new().to_string().to_lowercase();
            match issue_pair(&st, &c.user_id, &client, c.scope, c.allow_sensitive, &c.req.resource, &family) {
                Ok(v) => no_store(Json(v).into_response()),
                Err(e) => oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.to_string()),
            }
        }
        Some("refresh_token") => {
            let Some(rt) = f("refresh_token") else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "refresh_token required") };
            // Spent at once (single use); a replayed one signs its client out.
            let info = match st.auth.claim_refresh(rt) {
                Ok(Some(i)) => i,
                Ok(None) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown refresh token"),
                Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", &format!("{e:#}")),
            };
            let Some(g) = info.grant.clone() else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown refresh token") };
            if info.expires_at.is_some_and(|e| e < Utc::now()) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "refresh token expired");
            }
            if g.client_id.as_deref() != Some(client.client_id.as_str()) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "refresh token was issued to another client");
            }
            let Some(user) = st.auth.user(&info.user_id).filter(|u| !u.expired() && u.role > crate::auth::Role::Restricted) else {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "user gone");
            };
            let granted = Level::parse(&g.scope).unwrap_or(Level::Read);
            // A refresh may narrow the scope, never widen it; demoted users lose admin.
            let scope = f("scope").map(|s| parse_scope(Some(s))).unwrap_or(granted).min(granted).min(max_scope(&user));
            let family = g.family.clone().unwrap_or_else(|| ulid::Ulid::new().to_string().to_lowercase());
            // Rotation: the access tokens of the family die (the refresh token is spent).
            if let Err(e) = st.auth.revoke_family(&family) {
                return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.to_string());
            }
            match issue_pair(&st, &info.user_id, &client, scope, g.allow_sensitive, g.resource.as_deref().unwrap_or_default(), &family) {
                Ok(v) => no_store(Json(v).into_response()),
                Err(e) => oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.to_string()),
            }
        }
        _ => oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type", "grant_type must be authorization_code or refresh_token"),
    }
}

async fn revoke(State(st): State<AppState>, req: Request) -> Response {
    let (_parts, body) = req.into_parts();
    let Some(form) = read_form(body).await else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "bad form body") };
    if let Some(t) = form.get("token") {
        if let Some(info) = st.auth.token_info(t).filter(|i| matches!(i.kind, TokenKind::OauthAccess | TokenKind::OauthRefresh)) {
            let _ = st.auth.revoke_id(&info.id);
        }
    }
    StatusCode::OK.into_response()
}
