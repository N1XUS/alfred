//! Blueprint endpoints: list / get / import (YAML or URL) / re-import / delete / validate.

use super::security::saving_gate;
use super::{Admin, ApiError, ApiResult, AppState, CurrentUser, ReqCtx};
use crate::automation::blueprint::{self, Blueprint, UseBlueprint};
use crate::automation::{Automation, Script};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/blueprints", get(list))
        .route("/api/blueprints/import", post(import).layer(super::rest::large_body()))
        .route("/api/blueprints/reimport", post(reimport))
        .route("/api/blueprints/validate", post(validate))
        .route("/api/blueprints/{domain}/{*path}", get(get_one).delete(delete))
}

fn check_domain(d: &str) -> ApiResult<()> {
    if blueprint::DOMAINS.contains(&d) {
        Ok(())
    } else {
        Err(ApiError(StatusCode::BAD_REQUEST, format!("unknown blueprint domain '{d}'")))
    }
}

fn with_users(s: &AppState, bp: &Blueprint, full: bool) -> Value {
    let mut v = if full { bp.details() } else { bp.summary() };
    v["used_by"] = json!(s.engine.blueprint_users(&bp.domain, &bp.path));
    v["stored"] = json!(!bp.builtin);
    v
}

#[derive(Deserialize)]
struct ListQ {
    domain: Option<String>,
}

async fn list(State(s): State<AppState>, _u: CurrentUser, Query(q): Query<ListQ>) -> Json<Value> {
    Json(json!(s.engine.blueprints.list(q.domain.as_deref()).iter().map(|b| with_users(&s, b, false)).collect::<Vec<_>>()))
}

async fn get_one(State(s): State<AppState>, _u: CurrentUser, Path((domain, path)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    check_domain(&domain)?;
    let bp = s.engine.blueprints.get(&domain, &path).ok_or_else(|| super::not_found("blueprint"))?;
    Ok(Json(with_users(&s, &bp, true)))
}

#[derive(Deserialize)]
struct ImportReq {
    /// GitHub / gist / community forum / my.home-assistant.io / raw https URL.
    url: Option<String>,
    /// Pasted YAML.
    yaml: Option<String>,
    /// Storage path (default derived from the URL or the blueprint name).
    path: Option<String>,
    #[serde(default)]
    overwrite: bool,
    /// Parse and return the blueprint without saving.
    #[serde(default)]
    dry_run: bool,
}

/// The blueprint an import request names (fetched or parsed, not saved).
async fn requested(s: &AppState, r: &ImportReq) -> ApiResult<Blueprint> {
    let allow_private = s.cfg.blueprints.allow_private_hosts;
    Ok(match (r.url.as_deref().map(str::trim).filter(|u| !u.is_empty()), r.yaml.as_deref().filter(|y| !y.trim().is_empty())) {
        (Some(url), None) => blueprint::fetch_blueprint(url, r.path.as_deref(), allow_private).await?,
        (None, Some(yaml)) => {
            // Parse once with a placeholder path to learn the name for the default path.
            let probe = blueprint::parse(yaml, "custom/probe.yaml")?;
            let path = r.path.clone().unwrap_or_else(|| blueprint::suggested_path(&probe.name, probe.author.as_deref()));
            blueprint::parse(yaml, &path)?
        }
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, "give either url or yaml".into())),
    })
}

async fn import(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx, Json(r): Json<ImportReq>) -> Result<Json<Value>, Response> {
    let bp = requested(&s, &r).await.map_err(|e| e.into_response())?;
    let exists = s.engine.blueprints.get(&bp.domain, &bp.path).is_some();
    if r.dry_run {
        let mut v = bp.details();
        v["exists"] = json!(exists);
        return Ok(Json(json!({ "blueprint": v, "saved": false })));
    }
    replace(&s, &u, &req, &bp, r.overwrite)
}

/// Store a blueprint and re-instantiate its users: their new steps are judged like saving them.
fn replace(s: &AppState, u: &crate::auth::User, req: &ReqCtx, bp: &Blueprint, overwrite: bool) -> Result<Json<Value>, Response> {
    saving_gate(s, u, req, |e| e.blueprint_step_up(bp))?;
    let saved = s.engine.blueprints.save(bp, overwrite).map_err(|e| ApiError::from(e).into_response())?;
    let errors = s.engine.reload_blueprint_users(&saved.domain, &saved.path);
    Ok(Json(
        json!({ "blueprint": with_users(s, &saved, true), "saved": true, "errors": errors.into_iter().map(|(id, e)| json!({ "id": id, "error": e })).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
struct RefReq {
    domain: String,
    path: String,
}

/// Re-fetch a blueprint from its `source_url` and re-instantiate its users.
async fn reimport(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx, Json(r): Json<RefReq>) -> Result<Json<Value>, Response> {
    let bp = refetched(&s, &r).await.map_err(|e| e.into_response())?;
    replace(&s, &u, &req, &bp, true)
}

async fn refetched(s: &AppState, r: &RefReq) -> ApiResult<Blueprint> {
    check_domain(&r.domain)?;
    let cur = s.engine.blueprints.get(&r.domain, &r.path).ok_or_else(|| super::not_found("blueprint"))?;
    let url = cur.source_url.clone().ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "this blueprint has no source_url".into()))?;
    let bp = blueprint::fetch_blueprint(&url, Some(&r.path), s.cfg.blueprints.allow_private_hosts).await?;
    if bp.domain != r.domain {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("the source is now a {} blueprint", bp.domain)));
    }
    Ok(bp)
}

async fn delete(State(s): State<AppState>, _a: Admin, Path((domain, path)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    check_domain(&domain)?;
    if s.engine.blueprints.get(&domain, &path).is_none() {
        return Err(super::not_found("blueprint"));
    }
    let users = s.engine.blueprint_users(&domain, &path);
    if !users.is_empty() {
        return Err(ApiError(StatusCode::CONFLICT, format!("blueprint is in use by {}", users.join(", "))));
    }
    let removed = s.engine.blueprints.delete(&domain, &path)?;
    if !removed {
        return Err(ApiError(StatusCode::BAD_REQUEST, "built-in blueprints cannot be deleted".into()));
    }
    // A stored override of a built-in path reverts to the shipped version.
    s.engine.reload_blueprint_users(&domain, &path);
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Deserialize)]
struct ValidateReq {
    domain: String,
    path: String,
    #[serde(default)]
    input: serde_json::Map<String, Value>,
}

/// Check inputs and return the instantiated automation / script (nothing is saved).
async fn validate(State(s): State<AppState>, _u: CurrentUser, Json(r): Json<ValidateReq>) -> ApiResult<Json<Value>> {
    check_domain(&r.domain)?;
    let ub = Some(UseBlueprint { path: r.path.clone(), input: r.input });
    let res = if r.domain == "automation" {
        let a = Automation {
            id: "preview".into(),
            alias: "Preview".into(),
            description: String::new(),
            enabled: true,
            mode: Default::default(),
            max: None,
            max_exceeded: None,
            triggers: vec![],
            conditions: vec![],
            actions: vec![],
            variables: Default::default(),
            trigger_variables: Default::default(),
            last_triggered: None,
            use_blueprint: ub,
            recovery: Default::default(),
        };
        s.engine.resolve(&a).and_then(|x| crate::automation::model::validate(&x).map(|_| json!(x)))
    } else {
        let sc = Script {
            id: "preview".into(),
            alias: "Preview".into(),
            icon: None,
            description: String::new(),
            mode: Default::default(),
            max: None,
            max_exceeded: None,
            sequence: vec![],
            fields: Default::default(),
            use_blueprint: ub,
        };
        s.engine.resolve_script(&sc).and_then(|x| crate::automation::model::validate_actions(&x.sequence, "step").map(|_| json!(x)))
    };
    Ok(Json(match res {
        Ok(v) => json!({ "valid": true, "resolved": v }),
        Err(e) => json!({ "valid": false, "error": format!("{e:#}") }),
    }))
}
