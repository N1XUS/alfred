//! HTTP API (REST + WebSocket + SSE) and UI static files. Contract: docs/api.md.

mod backups;
mod blueprints;
mod bluetooth;
mod camera;
mod discovery;
mod flows;
mod heating;
mod homekit;
mod house;
mod brief;
mod interview;
mod media;
mod notifications;
mod oauth2;
mod repairs;
mod rest;
#[cfg(test)]
mod tests;
mod ui;
mod voice;
mod wifi;
mod ws;
mod zigbee2mqtt;
mod zwave_matter;

use crate::ai::Assistant;
use crate::auth::{Auth, User};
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
    // Late-bound services for the shared agent tool registry (assistant + MCP).
    state.ai.toolbox.attach(crate::ai::tools::Ext {
        integrations: state.integrations.clone(),
        discovery: state.discovery.clone(),
        auth: state.auth.clone(),
        plugins: state.plugins.clone(),
        remote: state.remote.clone(),
        allow_private_blueprints: state.cfg.blueprints.allow_private_hosts,
    });
    let mcp = crate::mcp::routes(&state);
    rest::routes()
        .merge(mcp)
        .merge(backups::routes())
        .merge(blueprints::routes())
        .merge(repairs::routes())
        .merge(bluetooth::routes())
        .merge(camera::routes())
        .merge(discovery::routes())
        .merge(flows::routes())
        .merge(heating::routes())
        .merge(homekit::routes())
        .merge(house::routes())
        .merge(interview::routes())
        .merge(brief::routes())
        .merge(media::routes())
        .merge(notifications::routes())
        .merge(oauth2::routes())
        .merge(voice::routes())
        .merge(zwave_matter::routes())
        .merge(zigbee2mqtt::routes())
        .merge(wifi::routes())
        .route("/api/websocket", axum::routing::get(ws::handler))
        .with_state(state)
        .fallback_service(ui)
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        .layer(tower_http::compression::CompressionLayer::new().compress_when({
            // Live MJPEG / video must not be buffered by the gzip encoder.
            use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
            DefaultPredicate::new().and(NotForContentType::const_new("multipart/")).and(NotForContentType::const_new("video/"))
        }))
        .layer(cors)
}

// ---------------------------------------------------------------- errors

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let code = match self.0 {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::UNAUTHORIZED => "unauthorized",
            StatusCode::FORBIDDEN => "forbidden",
            StatusCode::BAD_REQUEST => "invalid",
            StatusCode::TOO_MANY_REQUESTS => "rate_limited",
            _ => "error",
        };
        (self.0, Json(json!({ "error": code, "message": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let msg = format!("{e:#}");
        let status = if msg.contains("not found") {
            StatusCode::NOT_FOUND
        } else if msg.contains("too many") {
            StatusCode::TOO_MANY_REQUESTS
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError(status, msg)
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

/// Authenticated admin.
pub struct Admin(pub User);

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

/// Services that reach outside the home's entity model (network requests, raw MQTT,
/// shell, persistent config). Via REST/WS they require an admin; the AI never calls
/// them unless `ai.allow_sensitive` is set (and then only for admins).
pub fn is_sensitive_service(domain: &str, service: &str) -> bool {
    matches!(
        (domain, service),
        ("rest", _)
            | ("rest_command", _)
            | ("shell_command", _)
            | ("command_line", _)
            | ("python_script", _)
            | ("mqtt", "publish")
            | ("mqtt", "dump")
            | ("scene", "create")
            | ("ai", _)
            | ("zwave_js", _)
            | ("matter", _)
            | ("system", _)
            | ("homeassistant", "restart" | "stop" | "reload_all" | "reload_core_config")
    )
}

/// Configuration services that need an admin but are not "sensitive" (the AI
/// may call them for admins without `allow_sensitive`).
pub fn is_admin_only_service(domain: &str, service: &str) -> bool {
    (domain == crate::integrations::heating::DOMAIN && crate::integrations::heating::is_admin_only(service)) || (domain == crate::integrations::wifi_sensing::DOMAIN && crate::integrations::wifi_sensing::is_admin_only(service))
        || crate::integrations::router_presence::is_router_domain(domain)
        // setup interview rebuilds the house plan; brief undo/pause/keep act on automations' work
        || (domain == "onboarding" && service != "get")
        || (domain == "brief" && matches!(service, "undo" | "pause" | "keep" | "set_evening" | "send_evening"))
        || (domain == crate::smart_charge::DOMAIN && crate::smart_charge::is_admin_only(service))
        || (domain == crate::smart_mow::DOMAIN && crate::smart_mow::is_admin_only(service))
        || (domain == crate::savings::DOMAIN && matches!(service, "analyze" | "add_rule"))
        // cloud calls return device local keys
        || (domain == crate::integrations::tuya::DOMAIN && crate::integrations::tuya::is_admin_only(service))
        // rewrites Zigbee2MQTT's configuration.yaml (MQTT server and credentials, frontend auth)
        || (domain == "zigbee2mqtt" && service == "set_options")
}

/// Non-admins may not call sensitive or admin-only services.
pub fn check_service_allowed(user: &User, domain: &str, service: &str) -> Result<(), ApiError> {
    if (is_sensitive_service(domain, service) || is_admin_only_service(domain, service)) && !user.is_admin && !(domain == "ai" && service == "ask") {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("{domain}.{service} requires an admin")));
    }
    Ok(())
}

/// Firing events is for admins: automations and the UI trust the bus (a forged
/// `state_changed` / `automation_triggered` would pass for a real one). Users may
/// only report a scanned tag (mobile apps).
pub fn check_fire_allowed(user: &User, event_type: &str) -> Result<(), ApiError> {
    if !user.is_admin && event_type != crate::automation::engine::EVENT_TAG_SCANNED {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("firing {event_type} requires an admin")));
    }
    Ok(())
}

/// Option keys treated as secrets even without `format: "password"` in the schema.
pub fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "api_key", "apikey", "access_key", "private_key", "psk", "credential", "auth"]
        .iter()
        .any(|p| k.contains(p))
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
        serde_yaml::from_str(t).ok()?
    } else {
        return None;
    };
    (v.is_array() || v.is_object()).then_some(v)
}

/// Redact secret-named scalars ([`is_secret_key`]) inside nested objects and
/// arrays, and inside JSON / YAML text holding them (re-emitted as JSON).
/// Returns whether anything was redacted.
fn redact_nested(v: &mut serde_json::Value) -> bool {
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
pub fn keep_secrets(new: &mut serde_json::Map<String, serde_json::Value>, old: &serde_json::Map<String, serde_json::Value>, schema: Option<&serde_json::Value>) {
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
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let t = bearer(parts).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "missing token".into()))?;
        state.auth.validate(&t).map(CurrentUser).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "invalid or expired token".into()))
    }
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let CurrentUser(u) = CurrentUser::from_request_parts(parts, state).await?;
        if !u.is_admin {
            return Err(ApiError(StatusCode::FORBIDDEN, "admin only".into()));
        }
        Ok(Admin(u))
    }
}

/// Request came through the remote-access relay (the hub-side tunnel stamps every
/// forwarded request and drops any client-sent copy). A direct client sending the header
/// only makes itself less trusted.
pub fn via_relay(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key(alfred_tunnel::proto::VIA_HEADER)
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
