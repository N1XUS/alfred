//! HTTP API (REST + WebSocket + SSE) and UI static files. Contract: docs/api.md.

mod backups;
mod blueprints;
mod bluetooth;
mod brief;
mod calendar;
mod camera;
mod diagnostics;
mod discovery;
mod esphome;
mod flows;
mod guests;
mod heating;
mod homekit;
mod house;
mod interview;
mod invites;
mod journey;
pub mod limits;
mod media;
mod mobile;
mod notifications;
mod oauth2;
mod repairs;
mod reset;
mod resources;
mod rest;
mod security;
mod terminal;
mod themes;
pub use security::{audit_agent_call, needs_step_up, saving_gate, step_up_challenge, ReqCtx};
#[cfg(test)]
mod tests;
mod ui;
mod upload;
mod voice;
mod wifi;
mod ws;
mod zigbee2mqtt;
mod zones;
mod zwave_matter;

use crate::ai::Assistant;
use crate::auth::{Auth, Principal, User};
use crate::automation::Engine;
use crate::config::FileConfig;
use crate::core::Hub;
use crate::integrations::IntegrationManager;
use crate::plugins::PluginManager;
use crate::remote::Remote;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::{request::Parts, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState(pub Arc<App>);

pub struct App {
    pub hub: Arc<Hub>,
    pub engine: Arc<Engine>,
    pub integrations: Arc<IntegrationManager>,
    pub plugins: Arc<PluginManager>,
    pub store: Arc<crate::plugins::registry::Registry>,
    pub ai: Arc<Assistant>,
    pub auth: Arc<Auth>,
    pub remote: Arc<Remote>,
    pub cfg: FileConfig,
    pub discovery: Arc<crate::discovery::Discovery>,
    /// Setup flows (built-in integrations + plugins).
    pub flows: Arc<crate::flows::FlowManager>,
    /// The owner's browser shell (docs/terminal.md).
    pub terminal: Arc<crate::terminal::Terminal>,
}

impl App {
    /// The acting principal for a user (cached compiled permissions).
    pub fn principal(&self, u: &User) -> Principal {
        self.auth.principal(u, &self.hub)
    }
}

impl std::ops::Deref for AppState {
    type Target = App;
    fn deref(&self) -> &App {
        &self.0
    }
}

pub fn router(state: AppState) -> axum::Router {
    let cors = {
        use tower_http::cors::{AllowOrigin, CorsLayer};
        let origins: Vec<axum::http::HeaderValue> = state.cfg.http.cors_origins.iter().filter_map(|o| o.parse().ok()).collect();
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods(tower_http::cors::Any)
            .allow_headers([axum::http::header::AUTHORIZATION, axum::http::header::CONTENT_TYPE])
    };
    let ui = ui::service(state.cfg.ui_dir.clone());
    let trusted_proxies = Arc::new(state.cfg.http.trusted_proxies.clone());
    // Late-bound services for the shared agent tool registry (assistant + MCP).
    state.ai.toolbox.attach(crate::ai::tools::Ext {
        integrations: state.integrations.clone(),
        discovery: state.discovery.clone(),
        auth: state.auth.clone(),
        plugins: state.plugins.clone(),
        remote: state.remote.clone(),
        allow_private_blueprints: state.cfg.blueprints.allow_private_hosts,
    });
    // Phone app: notify services of paired phones, location privacy rules, retention purge.
    crate::mobile::Mobile::init(&state.hub, state.integrations.clone(), state.auth.clone());
    // HomeKit writes: "acts as" user's permissions + access log.
    crate::integrations::homekit::attach_auth(state.auth.clone());
    let mcp = crate::mcp::routes(&state);
    rest::routes()
        .merge(mcp)
        .merge(backups::routes())
        .merge(blueprints::routes())
        .merge(repairs::routes())
        .merge(resources::routes())
        .merge(reset::routes())
        .merge(security::routes())
        .merge(bluetooth::routes())
        .merge(camera::routes())
        .merge(diagnostics::routes())
        .merge(discovery::routes())
        .merge(flows::routes())
        .merge(guests::routes())
        .merge(invites::routes())
        .merge(journey::routes())
        .merge(heating::routes())
        .merge(homekit::routes())
        .merge(house::routes())
        .merge(interview::routes())
        .merge(brief::routes())
        .merge(calendar::routes())
        .merge(media::routes())
        .merge(mobile::routes())
        .merge(notifications::routes())
        .merge(oauth2::routes())
        .merge(voice::routes())
        .merge(zwave_matter::routes())
        .merge(zigbee2mqtt::routes())
        .merge(esphome::routes())
        .merge(wifi::routes())
        .merge(terminal::routes())
        .merge(themes::routes())
        .merge(zones::routes())
        .route("/api/websocket", axum::routing::get(ws::handler))
        .with_state(state)
        .fallback_service(ui)
        // Small bodies unless a route sets its own limit; body / answer deadlines and the
        // in-flight cap (see `limits`).
        .layer(axum::extract::DefaultBodyLimit::max(limits::MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn_with_state(limits::Limits::default(), limits::enforce))
        .layer(tower_http::compression::CompressionLayer::new().compress_when({
            // Live MJPEG / video must not be buffered by the gzip encoder.
            use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
            DefaultPredicate::new().and(NotForContentType::const_new("multipart/")).and(NotForContentType::const_new("video/"))
        }))
        .layer(cors)
        .layer(axum::middleware::from_fn(security_headers))
        .layer(axum::middleware::from_fn_with_state(trusted_proxies, mark_remote))
}

/// The Content-Security-Policy of every hub response that sets none of its own (the UI
/// shell above all; docs/security.md). Scripts only from the hub's own files (`blob:` for the
/// voice worklet the UI builds at run time), no inline or `eval`'d script; inline styles are
/// allowed (the UI's components set style attributes at run time). Images / media / frames
/// from any http(s) address: entity pictures, map tiles and iframe cards point wherever the
/// admin configured them (frames are sandboxed by the UI). `fetch` / WebSocket only to the
/// hub itself, plus its HTTPS listener on the same host name (the secure-connection probe).
pub fn content_security_policy(host: Option<&str>, https_port: Option<u16>) -> String {
    let mut connect = String::from("'self'");
    if let (Some(h), Some(p)) = (host.and_then(csp_host), https_port.filter(|p| *p > 0)) {
        connect.push_str(&format!(" https://{h}:{p}"));
    }
    format!(
        "default-src 'self'; script-src 'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https: http:; \
         media-src 'self' data: blob: https: http:; font-src 'self' data:; connect-src {connect}; frame-src 'self' https: http:; \
         worker-src 'self'; manifest-src 'self'; frame-ancestors 'self'; base-uri 'self'; form-action 'self'; object-src 'none'"
    )
}

/// The host name of a `Host` header (port dropped), when it is a plain name or IP literal.
fn csp_host(h: &str) -> Option<&str> {
    let name = if h.starts_with('[') { h.split_once(']').map(|(a, _)| &h[..a.len() + 1])? } else { h.split(':').next()? };
    let ok = !name.is_empty() && name.len() <= 253 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'));
    ok.then_some(name)
}

/// Baseline headers on every response (handlers may set stricter ones): the hub UI
/// cannot be framed by other sites (clickjacking: a framed "Unlock" button), no
/// content sniffing, a Content-Security-Policy ([`content_security_policy`]), and other
/// sites get only the origin in Referer (never a path with a signed token; map tile
/// servers still see where requests come from).
async fn security_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    use axum::http::{header, HeaderValue};
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let defaults =
        [(header::X_FRAME_OPTIONS, "SAMEORIGIN"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::REFERRER_POLICY, "strict-origin-when-cross-origin")];
    for (k, v) in defaults {
        if !h.contains_key(&k) {
            h.insert(k, HeaderValue::from_static(v));
        }
    }
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        let csp = content_security_policy(host.as_deref(), crate::tls::current().map(|t| t.port()));
        if let Ok(v) = HeaderValue::from_str(&csp) {
            h.insert(header::CONTENT_SECURITY_POLICY, v);
        }
    }
    res
}

// ---------------------------------------------------------------- errors

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

fn api_error_code(status: StatusCode) -> &'static str {
    match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::UNAUTHORIZED => "unauthorized",
        StatusCode::FORBIDDEN => "forbidden",
        StatusCode::BAD_REQUEST => "invalid",
        StatusCode::TOO_MANY_REQUESTS => "rate_limited",
        _ => "error",
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": api_error_code(self.0), "message": self.1 }))).into_response()
    }
}

/// An error response like [`ApiError`] (`{error, message}`), plus `i18n: {message: <key>, params}`
/// when the error carries a hub message ([`crate::i18n::MsgError`]); the UI shows it translated.
pub struct MsgApiError(pub StatusCode, pub anyhow::Error);

impl MsgApiError {
    pub fn msg(status: StatusCode, m: crate::i18n::Msg) -> Self {
        MsgApiError(status, crate::i18n::error(m))
    }
}

impl IntoResponse for MsgApiError {
    fn into_response(self) -> Response {
        // English stays the full error text (with its context); the key renders the main part.
        let mut v = json!({ "error": api_error_code(self.0), "message": format!("{:#}", self.1) });
        if let Some(m) = crate::i18n::msg_of(&self.1) {
            v["i18n"] = crate::i18n::fields(&[("message", m)]);
        }
        (self.0, Json(v)).into_response()
    }
}

impl From<ApiError> for MsgApiError {
    fn from(e: ApiError) -> Self {
        MsgApiError(e.0, anyhow::anyhow!(e.1))
    }
}

/// The status an error maps to when a handler passes it on with `?`.
fn status_of(e: &anyhow::Error, msg: &str) -> StatusCode {
    if e.downcast_ref::<crate::auth::Forbidden>().is_some() || crate::auth::actor::deny_of(e).is_some() {
        StatusCode::FORBIDDEN
    } else if msg.contains("not found") {
        StatusCode::NOT_FOUND
    } else if msg.contains("too many") {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::BAD_REQUEST
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let msg = format!("{e:#}");
        ApiError(status_of(&e, &msg), msg)
    }
}

impl From<anyhow::Error> for MsgApiError {
    fn from(e: anyhow::Error) -> Self {
        let status = status_of(&e, &format!("{e:#}"));
        MsgApiError(status, e)
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError(StatusCode::BAD_REQUEST, e.to_string())
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

pub fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("{what} not found"))
}

// ---------------------------------------------------------------- auth

/// Authenticated user (Bearer header, or `access_token` query param on the
/// WebSocket / streaming endpoints only).
pub struct CurrentUser(pub User);

/// Authenticated owner or admin (`configure` / `admin` capabilities).
pub struct Admin(pub User);

/// Authenticated owner.
pub struct Owner(pub User);

/// Endpoints where clients cannot always set headers (browser WebSocket / EventSource),
/// so `?access_token=` is accepted. Everywhere else tokens in URLs would leak into
/// logs, history and Referer headers.
const QUERY_TOKEN_PATHS: &[&str] = &["/api/websocket", "/api/ai/conversation/stream"];

pub fn bearer(parts: &Parts) -> Option<String> {
    if let Some(h) = parts.headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(t) = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")) {
            return Some(t.trim().to_owned());
        }
    }
    if !QUERY_TOKEN_PATHS.contains(&parts.uri.path()) {
        return None;
    }
    parts.uri.query().and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "access_token").map(|(_, v)| v.into_owned()))
}

/// The single service-call gate for REST / WS ([`crate::auth::Principal::check_call`]).
pub fn check_call(
    p: &Principal,
    hub: &Hub,
    domain: &str,
    service: &str,
    target: &crate::core::Target,
    data: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), ApiError> {
    p.check_call(hub, domain, service, target, data).map_err(|d| ApiError(StatusCode::FORBIDDEN, d.0))
}

/// Firing events is for admins: automations and the UI trust the bus (a forged
/// `state_changed` / `automation_triggered` would pass for a real one). Members may
/// only report a scanned tag (mobile apps); restricted users and guests may not.
pub fn check_fire_allowed(user: &User, event_type: &str) -> Result<(), ApiError> {
    let tag = event_type == crate::automation::engine::EVENT_TAG_SCANNED;
    if !user.role.is_admin() && !(tag && user.role >= crate::auth::Role::Member) {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("firing {event_type} requires {}", if tag { "a member" } else { "an admin" })));
    }
    Ok(())
}

/// An event fired over the API. A scanned tag carries its reporter as the actor:
/// automations it triggers run as them (their rights per step; from away without a
/// fresh step-up, ones with unlock / disarm / open steps are refused up front).
pub fn api_event(state: &AppState, user: &User, req: &ReqCtx, event_type: String, data: serde_json::Value) -> crate::core::Event {
    let ev = crate::core::Event::new(event_type, data, crate::core::Context::user(user.id.clone()));
    if ev.event_type == crate::automation::engine::EVENT_TAG_SCANNED {
        let who = state.principal(user);
        return ev.with_actor(Some(security::actor(state, &who, user, req)));
    }
    ev
}

/// Option keys treated as secrets even without `format: "password"` in the schema.
pub fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "api_key", "apikey", "access_key", "private_key", "psk", "credential", "auth"].iter().any(|p| k.contains(p))
        || k == "key"
        || k.ends_with("_key")
}

pub const REDACTED: &str = "********";

/// Whether an option holds a secret: schema properties by `format: "password"`,
/// other keys by name ([`is_secret_key`]).
pub fn is_secret_option(key: &str, schema: Option<&serde_json::Value>) -> bool {
    match schema.and_then(|s| s.get("properties")).and_then(|p| p.get(key)) {
        Some(p) => p.get("format").and_then(|f| f.as_str()) == Some("password"),
        None => is_secret_key(key),
    }
}

/// Replace secret option values with [`REDACTED`]. Used for every options map
/// the API or the assistant shows (admins included: secrets are write-only).
pub fn redact_options(options: &mut serde_json::Map<String, serde_json::Value>, schema: Option<&serde_json::Value>) {
    for (k, v) in options.iter_mut() {
        if !v.is_null() && is_secret_option(k, schema) {
            *v = serde_json::Value::String(REDACTED.into());
        } else {
            redact_nested(v);
        }
    }
}

/// JSON / YAML text holding a list or map (e.g. a textarea of devices), parsed.
fn parse_structured(s: &str) -> Option<serde_json::Value> {
    let t = s.trim();
    let v: serde_json::Value = if t.starts_with('[') || t.starts_with('{') {
        serde_json::from_str(t).ok()?
    } else if t.contains('\n') {
        serde_yaml_ng::from_str(t).ok()?
    } else {
        return None;
    };
    (v.is_array() || v.is_object()).then_some(v)
}

/// Redact secret-named scalars ([`is_secret_key`]) inside nested objects and
/// arrays, and inside JSON / YAML text holding them (re-emitted as JSON).
/// Returns whether anything was redacted.
pub(crate) fn redact_nested(v: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            let mut changed = false;
            for (k, c) in m.iter_mut() {
                if is_secret_key(k) && matches!(c, Value::String(_) | Value::Number(_)) {
                    if c.as_str() != Some(REDACTED) {
                        *c = Value::String(REDACTED.into());
                        changed = true;
                    }
                } else {
                    changed |= redact_nested(c);
                }
            }
            changed
        }
        Value::Array(a) => a.iter_mut().fold(false, |ch, c| redact_nested(c) | ch),
        Value::String(s) => {
            let Some(mut p) = parse_structured(s) else { return false };
            if !redact_nested(&mut p) {
                return false;
            }
            *v = Value::String(serde_json::to_string_pretty(&p).unwrap_or_default());
            true
        }
        _ => false,
    }
}

/// Keys identifying a list element (a device, a host) when matching an edited
/// list against the stored one.
const ID_KEYS: [&str; 7] = ["device_id", "id", "unique_id", "entity_id", "mac", "host", "name"];

fn match_element<'a>(new: &serde_json::Value, old: &'a [serde_json::Value], idx: usize) -> Option<&'a serde_json::Value> {
    if let Some(n) = new.as_object() {
        for k in ID_KEYS {
            if let Some(id) = n.get(k).filter(|v| v.is_string() || v.is_number()) {
                return old.iter().find(|o| o.get(k) == Some(id));
            }
        }
    }
    old.get(idx)
}

/// Put stored secrets back where `new` holds [`REDACTED`] inside nested
/// objects, arrays and JSON / YAML text (the counterpart of [`redact_nested`]).
fn restore_nested(new: &mut serde_json::Value, old: &serde_json::Value) {
    use serde_json::Value;
    match new {
        Value::Object(n) => {
            let Some(o) = old.as_object() else { return };
            for (k, nv) in n.iter_mut() {
                let Some(ov) = o.get(k) else { continue };
                if nv.as_str() == Some(REDACTED) && is_secret_key(k) {
                    *nv = ov.clone();
                } else {
                    restore_nested(nv, ov);
                }
            }
        }
        Value::Array(n) => {
            let parsed;
            let o = match old {
                Value::Array(o) => o,
                Value::String(s) => match parse_structured(s) {
                    Some(Value::Array(a)) => {
                        parsed = a;
                        &parsed
                    }
                    _ => return,
                },
                _ => return,
            };
            for (i, nv) in n.iter_mut().enumerate() {
                if let Some(ov) = match_element(nv, o, i) {
                    restore_nested(nv, ov);
                }
            }
        }
        Value::String(s) if s.contains(REDACTED) => {
            // Text unchanged since it was shown: keep the stored text verbatim.
            let mut shown = old.clone();
            if redact_nested(&mut shown) && shown.as_str() == Some(s.as_str()) {
                *new = old.clone();
                return;
            }
            let Some(mut p) = parse_structured(s) else { return };
            let o = match old {
                Value::String(os) => parse_structured(os),
                v @ (Value::Array(_) | Value::Object(_)) => Some(v.clone()),
                _ => None,
            };
            if let Some(o) = o {
                restore_nested(&mut p, &o);
                *new = Value::String(serde_json::to_string_pretty(&p).unwrap_or_default());
            }
        }
        _ => {}
    }
}

/// Restore nested secrets ([`REDACTED`] inside list / map / text options) from
/// the stored options. Top-level secrets: see [`keep_secrets`].
pub fn keep_nested_secrets(new: &mut serde_json::Map<String, serde_json::Value>, old: &serde_json::Map<String, serde_json::Value>) {
    for (k, v) in new.iter_mut() {
        if let Some(ov) = old.get(k) {
            if v.as_str() != Some(REDACTED) {
                restore_nested(v, ov);
            }
        }
    }
}

/// Reconfigure without re-entering secrets: a secret option that is missing
/// or [`REDACTED`] in `new` keeps its stored value; an explicit `null` clears it.
/// Nested secrets (e.g. `local_key` in a device list) are restored too.
pub fn keep_secrets(
    new: &mut serde_json::Map<String, serde_json::Value>,
    old: &serde_json::Map<String, serde_json::Value>,
    schema: Option<&serde_json::Value>,
) {
    for (k, v) in old {
        if !is_secret_option(k, schema) {
            continue;
        }
        match new.get(k) {
            None => {
                new.insert(k.clone(), v.clone());
            }
            Some(serde_json::Value::String(s)) if s == REDACTED => {
                new.insert(k.clone(), v.clone());
            }
            Some(serde_json::Value::Null) => {
                new.remove(k);
            }
            _ => {}
        }
    }
    new.retain(|_, v| !(v.is_null() || v.as_str() == Some(REDACTED)));
    keep_nested_secrets(new, old);
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let t = bearer(parts).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "missing token".into()).into_response())?;
        let (u, info) = state.auth.validate_request(&t, via_relay(&parts.headers)).map_err(|m| ApiError(StatusCode::UNAUTHORIZED, m.into()).into_response())?;
        if let Some(l) = &info.link {
            if !link_allows_path(l, parts.uri.path()) {
                return Err(ApiError(StatusCode::FORBIDDEN, "not available with this guest link".into()).into_response());
            }
        }
        let account = account_change(&parts.method, parts.uri.path());
        let code = owner_code_change(&parts.method, parts.uri.path());
        if info.kind == crate::auth::TokenKind::Mobile && code {
            return Err(ApiError(StatusCode::FORBIDDEN, "not available with a phone token; use the web app".into()).into_response());
        }
        // (Others are refused these by the owner-only handlers.)
        if code && u.role == crate::auth::Role::Owner && !state.auth.step_up_fresh(&t) {
            return Err(step_up_challenge(state, &u, "Installing, restoring or moving data".into()).into_response());
        }
        // A phone's token is revoked with the phone: it must not mint credentials that outlive it.
        if info.kind == crate::auth::TokenKind::Mobile && (mints_credential(parts.uri.path()) || account) {
            return Err(ApiError(StatusCode::FORBIDDEN, "not available with a phone token; use the web app".into()).into_response());
        }
        // Creating accounts, links, tokens or pairings, or changing someone's account, needs
        // the password (or an authenticator code) re-entered recently, at home too: a copied
        // token alone must not be enough to mint access that outlives it.
        // (Restricted users and guests are refused these by the handlers anyway.)
        if account && u.role >= crate::auth::Role::Member && !state.auth.step_up_fresh(&t) {
            return Err(step_up_challenge(state, &u, "Changing accounts and access".into()).into_response());
        }
        Ok(CurrentUser(u))
    }
}

/// Owner actions that run code on the hub or move the whole home in or out: uploading or
/// installing a build, allowing unsigned builds, restoring / uploading / downloading a
/// backup, backup destinations, installing plugins or changing plugin sources, adding or
/// enabling dashboard card modules. A fresh
/// step-up is needed (at home too) and phone tokens are refused.
pub fn owner_code_change(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    let p = path.trim_end_matches('/');
    let seg: Vec<&str> = p.trim_start_matches('/').split('/').collect();
    match seg.as_slice() {
        // Every account's password hash and two-factor secret, like a stored backup.
        ["api", "backup"] => *method == Method::GET,
        ["api", "backups", "config"] => *method == Method::PUT,
        ["api", "backups", "upload"] => *method == Method::POST,
        ["api", "backups", _] => *method == Method::GET,
        ["api", "backups", _, "restore"] => *method == Method::POST,
        ["api", "system", "update"] | ["api", "system", "update", "install"] => *method == Method::POST,
        ["api", "system", "update", "config"] => *method == Method::PUT,
        ["api", "plugins", "install"] | ["api", "plugins", "registry", "install"] => *method == Method::POST,
        ["api", "plugins", "registry"] => *method == Method::PUT,
        // Card modules run in the page of everyone who opens the dashboard.
        ["api", "dashboard_resources"] => *method == Method::POST,
        ["api", "dashboard_resources", _] => *method == Method::PUT,
        _ => false,
    }
}

/// Account changes that need a fresh step-up (password or authenticator code within the
/// step-up window), wherever the request comes from, and that phone tokens may not make:
/// creating or editing users, temporary grants, handing the home over, invites, guest
/// links, tokens, pairings, turning two-factor on, resetting someone else's two-factor,
/// and the settings that decide when a password is asked (security, trusted networks).
pub fn account_change(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    let p = path.trim_end_matches('/');
    let seg: Vec<&str> = p.trim_start_matches('/').split('/').collect();
    match seg.as_slice() {
        ["api", "users"] => *method == Method::POST,
        ["api", "users", _] => matches!(*method, Method::PUT | Method::PATCH | Method::POST),
        ["api", "users", _, "mfa"] => *method == Method::DELETE,
        // Grants, ownership and whatever is added under a user; only taking away is free.
        ["api", "users", _, _, ..] => *method != Method::DELETE,
        ["api", "security"] | ["api", "auth", "trusted_networks"] => *method == Method::PUT,
        ["api", "invites"] | ["api", "guest_links"] | ["api", "remote", "pair"] | ["api", "mobile", "pair"] => *method == Method::POST,
        ["api", "auth", "tokens"] | ["api", "mcp", "tokens"] => *method == Method::POST,
        ["api", "auth", "mfa", "enable"] => true,
        _ => false,
    }
}

impl FromRequestParts<AppState> for Owner {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let CurrentUser(u) = CurrentUser::from_request_parts(parts, state).await?;
        if u.role != crate::auth::Role::Owner {
            audit_refusal(parts, state, &u, "owner only").await;
            return Err(ApiError(StatusCode::FORBIDDEN, "owner only".into()).into_response());
        }
        Ok(Owner(u))
    }
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let CurrentUser(u) = CurrentUser::from_request_parts(parts, state).await?;
        if !u.role.is_admin() {
            audit_refusal(parts, state, &u, "admin only").await;
            return Err(ApiError(StatusCode::FORBIDDEN, "admin only".into()).into_response());
        }
        Ok(Admin(u))
    }
}

/// Log a refused admin / owner endpoint (at most once a minute per user and path).
async fn audit_refusal(parts: &mut Parts, state: &AppState, u: &User, reason: &str) {
    let req = ReqCtx::from_request_parts(parts, state).await.unwrap_or_default();
    let what = format!("{} {}", parts.method, parts.uri.path());
    state.auth.audit.record_limited(
        &format!("{}|denied|{what}", u.id),
        req.entry(crate::auth::audit::kind::DENIED, crate::auth::audit::Outcome::Denied).user(u).action(&what).reason(reason),
    );
}

/// Paths a guest-link session may not use: account changes (password, two-factor,
/// tokens, OAuth consent: each would mint a credential that outlives the link) and
/// the assistant (chat, voice) unless the link allows chat. Everything else is
/// already limited by the guest's role and scope.
pub fn link_allows_path(l: &crate::auth::LinkSession, path: &str) -> bool {
    // As the router's path parameters see it: `/api/services/%61i/ask` is `ai.ask` too.
    let path = &percent_decoded(path);
    if mints_credential(path) {
        return false;
    }
    l.chat || !(path.starts_with("/api/ai/") || path.starts_with("/api/services/ai/") || path.starts_with("/api/voice/"))
}

/// `%XX` escapes resolved (bytes that are not UTF-8 are replaced).
fn percent_decoded(path: &str) -> String {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
    let (b, mut out, mut i) = (path.as_bytes(), Vec::with_capacity(path.len()), 0);
    while i < b.len() {
        match (b[i], hex(b.get(i + 1)), hex(b.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Account changes that create or reset credentials (password, two-factor, tokens, OAuth
/// consent, MCP tokens, phone pairing). Refused for guest-link sessions and phone tokens.
pub fn mints_credential(path: &str) -> bool {
    const ACCOUNT: &[&str] =
        &["/api/auth/password", "/api/auth/mfa", "/api/auth/tokens", "/api/auth/revoke_all", "/api/oauth/", "/api/mcp/tokens", "/api/mobile/pair"];
    ACCOUNT.iter().any(|p| path.starts_with(p))
}

/// Internal marker set by [`mark_remote`] on every request the router handles: present
/// (`1`) when the request is from away. Any copy a client sends is dropped first.
pub const REMOTE_HEADER: &str = "x-alfred-remote";

/// Request is from away from home (named after the relay, the first way in from outside).
///
/// The decision is made once per request by [`mark_remote`] and fails closed: the relay
/// or Cloudflare markers, the tunnel origin listener, a public client address, or
/// forwarded headers the hub cannot vouch for all count as away. The relay and
/// Cloudflare headers are also checked here directly (sending them yourself only makes
/// the hub stricter).
pub fn via_relay(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key(REMOTE_HEADER) || headers.contains_key(alfred_tunnel::proto::VIA_HEADER) || headers.contains_key("cf-connecting-ip")
}

const FORWARDED_HEADERS: [&str; 3] = ["x-forwarded-for", "forwarded", "x-real-ip"];

/// Is this request from away from home? See [`via_relay`].
///
/// - Relay (`x-alfred-via`) or Cloudflare (`CF-Connecting-IP`) marker, or the tunnel
///   origin listener (also without the Cloudflare header, which a Managed Transform or a
///   Worker can remove): away.
/// - Peer not on the home network (loopback, private, link-local, IPv6 ULA): away
///   (port forwarding, public IPv6).
/// - Forwarded headers: from a listed `http.trusted_proxies` peer the last
///   `X-Forwarded-For` hop (else `X-Real-IP`) decides; a form the hub cannot read, or
///   any forwarded header from an unlisted peer, is away (a reverse proxy may be
///   forwarding the internet; browsers never send these themselves).
/// - No peer address (in-process calls only; every listener records it): home.
pub fn is_remote(headers: &axum::http::HeaderMap, ext: &axum::http::Extensions, trusted_proxies: &[String]) -> bool {
    use crate::automation::webhook::is_local_ip;
    if headers.contains_key(alfred_tunnel::proto::VIA_HEADER) || headers.contains_key("cf-connecting-ip") {
        return true;
    }
    if ext.get::<crate::remote::cloudflare::TunnelOrigin>().is_some() {
        return true;
    }
    let Some(peer) = ext.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical()) else {
        return false;
    };
    if !is_local_ip(&peer.to_string()) {
        return true;
    }
    if !FORWARDED_HEADERS.iter().any(|h| headers.contains_key(*h)) {
        return false;
    }
    if !trusted_proxies.iter().any(|t| t.parse::<IpAddr>().ok() == Some(peer)) {
        return true;
    }
    let hv = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    let client = hv("x-forwarded-for").and_then(|x| x.split(',').map(str::trim).rfind(|s| !s.is_empty())).or_else(|| hv("x-real-ip").map(str::trim));
    client.is_none_or(|c| !is_local_ip(c))
}

/// Router middleware: drop any client-sent [`REMOTE_HEADER`], then set it when
/// [`is_remote`]. Every extractor and handler that asks [`via_relay`] sees the result.
async fn mark_remote(
    axum::extract::State(trusted): axum::extract::State<Arc<Vec<String>>>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    req.headers_mut().remove(REMOTE_HEADER);
    if is_remote(req.headers(), req.extensions(), &trusted) {
        req.headers_mut().insert(REMOTE_HEADER, axum::http::HeaderValue::from_static("1"));
    }
    next.run(req).await
}

/// Client IP, honouring X-Forwarded-For only from trusted proxies.
pub struct ClientIp(pub String);

impl ClientIp {
    /// Request originates on this machine (not merely proxied through a local proxy or
    /// the relay tunnel, which always add the real client to X-Forwarded-For).
    pub fn is_loopback(&self) -> bool {
        self.0.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
    }
}

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let peer: Option<IpAddr> = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical());
        // cloudflared on this machine, on its own origin listener: the edge's CF-Connecting-IP is the real client.
        let cf = &state.remote.cloudflare;
        let on_origin = parts.extensions.get::<crate::remote::cloudflare::TunnelOrigin>().is_some();
        if let Some(ip) = crate::remote::cloudflare::connecting_ip(&parts.headers, peer, cf.enabled(), on_origin) {
            return Ok(ClientIp(ip.to_string()));
        }
        if !on_origin
            && cf.enabled()
            && peer.is_some_and(|p| p.is_loopback())
            && parts.headers.contains_key("cf-connecting-ip")
            && !parts.headers.contains_key(alfred_tunnel::proto::VIA_HEADER)
        {
            cf.note_misrouted();
        }
        let trusted = peer.is_some_and(|p| state.cfg.http.trusted_proxies.iter().any(|t| t.parse::<IpAddr>().ok() == Some(p)));
        if trusted {
            if let Some(xff) = parts.headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
                if let Some(last) = xff.split(',').map(str::trim).rfind(|s| !s.is_empty()) {
                    return Ok(ClientIp(last.to_owned()));
                }
            }
        }
        Ok(ClientIp(peer.map(|p| p.to_string()).unwrap_or_else(|| "unknown".into())))
    }
}
