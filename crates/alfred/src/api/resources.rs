//! Dashboard resources (docs/custom-cards.md): JavaScript modules that define custom dashboard cards.
//!
//! - Uploads: the owner sends a module (≤ 1 MiB); it is stored as `<config>/www/cards/<id>.js` (part of backups),
//!   its metadata under `dashboard_resources/list`.
//! - Plugins: `cards = ["cards/x.js"]` in `plugin.toml`; listed here, off until the owner turns them on.
//! - Served by the hub only (no external URLs): `GET /api/dashboard_resources/files/<id>.js` and
//!   `GET /api/dashboard_resources/plugins/<plugin>/cards/…`, without auth (a module script cannot send a
//!   Bearer header), and only while the resource is enabled and the hub is not in safe mode.
//! - The UI loads enabled modules after sign-in, unless the hub is in safe mode, the owner switch
//!   "don't load custom cards" is on, or the page was opened with `?safe=1`.
//!
//! A module runs in the page with the viewing user's session: adding or enabling one is owner-only, asks
//! for a step-up from away, and is written to the access log.

use super::security::{needs_step_up, step_up_challenge, ReqCtx};
use super::{ApiError, AppState, CurrentUser, Owner};
use crate::auth::audit::{kind, Outcome};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest as _;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Largest module accepted (uploads and plugin files).
pub const MAX_BYTES: usize = 1024 * 1024;
const K_LIST: &str = "dashboard_resources/list";
const K_SETTINGS: &str = "dashboard_resources/settings";

pub fn routes() -> Router<AppState> {
    Router::new()
        // JSON-wrapped text: escapes can double the size of a 1 MiB module.
        .route("/api/dashboard_resources", get(overview).post(create).layer(DefaultBodyLimit::max(3 * MAX_BYTES)))
        .route("/api/dashboard_resources/settings", put(settings))
        .route("/api/dashboard_resources/{id}", put(update).delete(remove).layer(DefaultBodyLimit::max(3 * MAX_BYTES)))
        .route("/api/dashboard_resources/files/{file}", get(serve_upload))
        .route("/api/dashboard_resources/plugins/{plugin}/{*path}", get(serve_plugin))
}

#[derive(Serialize, Deserialize, Clone)]
struct Upload {
    id: String,
    name: String,
    enabled: bool,
    size: u64,
    /// First 16 hex digits of the SHA-256 (cache key in the module URL).
    hash: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize, Default)]
struct Settings {
    /// Owner switch: load no custom resources at all.
    #[serde(default)]
    disabled: bool,
    /// Plugin card modules the owner turned on (resource id → on).
    #[serde(default)]
    plugins: BTreeMap<String, bool>,
}

fn dir(s: &AppState) -> PathBuf {
    s.hub.config_dir.join("www").join("cards")
}

fn uploads(s: &AppState) -> Vec<Upload> {
    s.hub.storage.get(K_LIST).ok().flatten().unwrap_or_default()
}

fn load_settings(s: &AppState) -> Settings {
    s.hub.storage.get(K_SETTINGS).ok().flatten().unwrap_or_default()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn short_hash(bytes: &[u8]) -> String {
    hex::encode(&sha2::Sha256::digest(bytes)[..8])
}

/// One plugin card module as a resource.
struct PluginCard {
    id: String,
    plugin: String,
    name: String,
    path: String,
    dir: PathBuf,
    file: PathBuf,
}

fn plugin_cards(s: &AppState) -> Vec<PluginCard> {
    let mut out = Vec::new();
    for (pid, pname, pdir, cards) in s.plugins.card_modules() {
        for (i, path) in cards.into_iter().enumerate() {
            let file = pdir.join(&path);
            out.push(PluginCard {
                id: format!("plugin-{pid}-{i}"),
                name: format!("{pname}: {}", path.trim_start_matches("cards/")),
                plugin: pid.clone(),
                path,
                dir: pdir.clone(),
                file,
            });
        }
    }
    out
}

/// Everything listed (admins see all; others only what loads for them).
fn overview_json(s: &AppState, owner: bool) -> Value {
    let set = load_settings(s);
    let safe = crate::keepalive::is_safe_mode();
    let mut items: Vec<Value> = uploads(s)
        .into_iter()
        .map(|u| {
            json!({
                "id": u.id, "name": u.name, "enabled": u.enabled, "source": "upload", "size": u.size,
                "url": format!("/api/dashboard_resources/files/{}.js?v={}", u.id, u.hash),
                "created_at": u.created_at, "updated_at": u.updated_at,
            })
        })
        .collect();
    for c in plugin_cards(s) {
        let meta = std::fs::metadata(&c.file).ok();
        let tag = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        items.push(json!({
            "id": c.id, "name": c.name, "enabled": set.plugins.get(&c.id).copied().unwrap_or(false), "source": "plugin", "plugin": c.plugin,
            "size": meta.map_or(0, |m| m.len()), "url": format!("/api/dashboard_resources/plugins/{}/{}?v={tag:x}", c.plugin, c.path),
        }));
    }
    if !owner {
        items.retain(|v| v["enabled"] == json!(true));
        for v in &mut items {
            if let Some(o) = v.as_object_mut() {
                o.retain(|k, _| matches!(k.as_str(), "id" | "name" | "url" | "enabled" | "source"));
            }
        }
    }
    json!({ "safe_mode": safe, "disabled": set.disabled, "max_bytes": MAX_BYTES, "resources": items })
}

type Res = Result<Json<Value>, Response>;

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    ApiError(status, msg.into()).into_response()
}

fn internal(e: impl std::fmt::Display) -> Response {
    err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Adding / enabling code from away (through the relay) needs a fresh password or code.
fn step_up(s: &AppState, req: &ReqCtx, a: &Owner, action: &str) -> Result<(), Response> {
    if needs_step_up(s, req.relay, req.token.as_deref()) {
        return Err(step_up_challenge(s, &a.0, action.into()).into_response());
    }
    Ok(())
}

fn audit(s: &AppState, req: &ReqCtx, a: &Owner, what: String) {
    s.auth.audit.record(req.entry(kind::SETTINGS, Outcome::Ok).user(&a.0).action(what));
}

fn check_content(content: &str) -> Result<(), Response> {
    if content.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "the module is empty"));
    }
    if content.len() > MAX_BYTES {
        return Err(err(StatusCode::PAYLOAD_TOO_LARGE, format!("the module is larger than {} KiB", MAX_BYTES / 1024)));
    }
    if content.contains('\0') {
        return Err(err(StatusCode::BAD_REQUEST, "the module is not a text file"));
    }
    Ok(())
}

fn check_name(name: &str) -> Result<String, Response> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 80 {
        return Err(err(StatusCode::BAD_REQUEST, "name: 1 to 80 characters"));
    }
    Ok(n.to_owned())
}

fn write_module(s: &AppState, id: &str, content: &str) -> std::io::Result<()> {
    let d = dir(s);
    std::fs::create_dir_all(&d)?;
    let tmp = d.join(format!(".{id}.tmp"));
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, d.join(format!("{id}.js")))
}

async fn overview(State(s): State<AppState>, CurrentUser(u): CurrentUser) -> Json<Value> {
    Json(overview_json(&s, u.role == crate::auth::Role::Owner))
}

#[derive(Deserialize)]
struct CreateReq {
    name: String,
    content: String,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

async fn create(State(s): State<AppState>, a: Owner, req: ReqCtx, Json(body): Json<CreateReq>) -> Res {
    step_up(&s, &req, &a, "dashboard_resources.add")?;
    let name = check_name(&body.name)?;
    check_content(&body.content)?;
    let id = ulid::Ulid::new().to_string().to_ascii_lowercase();
    write_module(&s, &id, &body.content).map_err(internal)?;
    let now = Utc::now();
    let mut list = uploads(&s);
    list.push(Upload {
        id: id.clone(),
        name: name.clone(),
        enabled: body.enabled,
        size: body.content.len() as u64,
        hash: short_hash(body.content.as_bytes()),
        created_at: now,
        updated_at: now,
    });
    s.hub.storage.set(K_LIST, &list).map_err(internal)?;
    audit(&s, &req, &a, format!("dashboard resource added: {name}{}", if body.enabled { " (enabled)" } else { "" }));
    let mut v = overview_json(&s, true);
    v["added"] = json!(id);
    Ok(Json(v))
}

#[derive(Deserialize)]
struct UpdateReq {
    name: Option<String>,
    enabled: Option<bool>,
    content: Option<String>,
}

async fn update(State(s): State<AppState>, a: Owner, req: ReqCtx, Path(id): Path<String>, Json(body): Json<UpdateReq>) -> Res {
    if body.enabled == Some(true) || body.content.is_some() {
        step_up(&s, &req, &a, "dashboard_resources.enable")?;
    }
    if let Some(card) = plugin_cards(&s).into_iter().find(|c| c.id == id) {
        if body.name.is_some() || body.content.is_some() {
            return Err(err(StatusCode::BAD_REQUEST, "plugin card modules come from the plugin: only enabled can change"));
        }
        if let Some(on) = body.enabled {
            let mut set = load_settings(&s);
            set.plugins.insert(id.clone(), on);
            s.hub.storage.set(K_SETTINGS, &set).map_err(internal)?;
            audit(&s, &req, &a, format!("dashboard resource {}: {}", if on { "enabled" } else { "disabled" }, card.name));
        }
        return Ok(Json(overview_json(&s, true)));
    }
    let mut list = uploads(&s);
    let Some(u) = list.iter_mut().find(|u| u.id == id) else { return Err(err(StatusCode::NOT_FOUND, "resource not found")) };
    let mut what = Vec::new();
    if let Some(n) = &body.name {
        u.name = check_name(n)?;
    }
    if let Some(c) = &body.content {
        check_content(c)?;
        write_module(&s, &u.id, c).map_err(internal)?;
        u.size = c.len() as u64;
        u.hash = short_hash(c.as_bytes());
        what.push("replaced");
    }
    if let Some(on) = body.enabled {
        if on != u.enabled {
            what.push(if on { "enabled" } else { "disabled" });
        }
        u.enabled = on;
    }
    u.updated_at = Utc::now();
    let name = u.name.clone();
    s.hub.storage.set(K_LIST, &list).map_err(internal)?;
    if !what.is_empty() {
        audit(&s, &req, &a, format!("dashboard resource {}: {name}", what.join(", ")));
    }
    Ok(Json(overview_json(&s, true)))
}

async fn remove(State(s): State<AppState>, a: Owner, req: ReqCtx, Path(id): Path<String>) -> Res {
    if plugin_cards(&s).iter().any(|c| c.id == id) {
        return Err(err(StatusCode::BAD_REQUEST, "plugin card modules go away with the plugin: turn it off instead"));
    }
    let mut list = uploads(&s);
    let Some(pos) = list.iter().position(|u| u.id == id) else { return Err(err(StatusCode::NOT_FOUND, "resource not found")) };
    let u = list.remove(pos);
    s.hub.storage.set(K_LIST, &list).map_err(internal)?;
    if valid_id(&u.id) {
        let _ = std::fs::remove_file(dir(&s).join(format!("{}.js", u.id)));
    }
    audit(&s, &req, &a, format!("dashboard resource removed: {}", u.name));
    Ok(Json(overview_json(&s, true)))
}

#[derive(Deserialize)]
struct SettingsReq {
    disabled: bool,
}

async fn settings(State(s): State<AppState>, a: Owner, req: ReqCtx, Json(body): Json<SettingsReq>) -> Res {
    if !body.disabled {
        step_up(&s, &req, &a, "dashboard_resources.enable")?;
    }
    let mut set = load_settings(&s);
    if set.disabled != body.disabled {
        set.disabled = body.disabled;
        s.hub.storage.set(K_SETTINGS, &set).map_err(internal)?;
        audit(&s, &req, &a, format!("custom dashboard cards {}", if body.disabled { "turned off" } else { "turned on" }));
    }
    Ok(Json(overview_json(&s, true)))
}

// ------------------------------------------------------------------ serving

#[derive(Deserialize)]
struct Ver {
    v: Option<String>,
}

/// A module response: JS content type, nosniff, same-origin only; immutable when the URL names this version.
fn module(bytes: Vec<u8>, tag: &str, ver: Option<&str>, headers: &HeaderMap) -> Response {
    let etag = format!("\"{tag}\"");
    let cache = if ver == Some(tag) { "public, max-age=31536000, immutable" } else { "no-cache" };
    let common = [
        (header::CACHE_CONTROL, cache.to_owned()),
        (header::ETAG, etag.clone()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (header::HeaderName::from_static("cross-origin-resource-policy"), "same-origin".to_owned()),
    ];
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim() == etag)) {
        return (StatusCode::NOT_MODIFIED, common).into_response();
    }
    (StatusCode::OK, common, [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], bytes).into_response()
}

fn gone() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "not found").into_response()
}

async fn serve_upload(State(s): State<AppState>, Path(file): Path<String>, Query(q): Query<Ver>, headers: HeaderMap) -> Response {
    let Some(id) = file.strip_suffix(".js").filter(|id| valid_id(id)) else { return gone() };
    if crate::keepalive::is_safe_mode() {
        return gone();
    }
    let Some(u) = uploads(&s).into_iter().find(|u| u.id == id && u.enabled) else { return gone() };
    match tokio::fs::read(dir(&s).join(format!("{id}.js"))).await {
        Ok(bytes) => module(bytes, &u.hash, q.v.as_deref(), &headers),
        Err(_) => gone(),
    }
}

/// Files under an enabled plugin's `cards/` folder (so a module's relative imports resolve).
async fn serve_plugin(State(s): State<AppState>, Path((plugin, path)): Path<(String, String)>, Query(q): Query<Ver>, headers: HeaderMap) -> Response {
    if crate::keepalive::is_safe_mode() || !crate::plugins::valid_card_path(&path) {
        return gone();
    }
    let set = load_settings(&s);
    let cards: Vec<PluginCard> = plugin_cards(&s).into_iter().filter(|c| c.plugin == plugin).collect();
    if !cards.iter().any(|c| set.plugins.get(&c.id).copied().unwrap_or(false)) {
        return gone();
    }
    let Some(pdir) = cards.first().map(|c| c.dir.clone()) else { return gone() };
    // Anchor at the plugin's cards/ folder; refuse anything that resolves outside it (symlinks).
    let (Ok(root), Ok(file)) = (std::fs::canonicalize(pdir.join("cards")), std::fs::canonicalize(pdir.join(&path))) else { return gone() };
    if !file.starts_with(&root) {
        return gone();
    }
    let Ok(meta) = tokio::fs::metadata(&file).await else { return gone() };
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return gone();
    }
    let tag = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    match tokio::fs::read(&file).await {
        Ok(bytes) => module(bytes, &format!("{tag:x}"), q.v.as_deref(), &headers),
        Err(_) => gone(),
    }
}
