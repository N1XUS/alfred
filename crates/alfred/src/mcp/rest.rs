//! REST endpoints for the app's "AI & MCP" settings and the approval card:
//! connection info, scoped tokens, audit log, pending confirmations, undo.

use super::{base_url, resource_url};
use crate::ai::tools::{Grant, Level, Outcome, Source};
use crate::api::{needs_step_up, step_up_challenge, Admin, ApiError, ApiResult, AppState, CurrentUser, ReqCtx};
use crate::auth::audit::{kind, Outcome as AuditOutcome};
use crate::auth::{TokenGrant, TokenInfo, TokenKind};
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn routes() -> Router<AppState> {
    use axum::routing::{delete, get, post};
    Router::new()
        .route("/api/mcp/info", get(info))
        .route("/api/mcp/tokens", get(list_tokens).post(create_token))
        .route("/api/mcp/tokens/{id}", delete(delete_token))
        .route("/api/mcp/audit", get(audit))
        .route("/api/mcp/confirmations", get(confirmations))
        .route("/api/mcp/confirmations/{id}/approve", post(approve))
        .route("/api/mcp/confirmations/{id}/deny", post(deny))
        .route("/api/ai/undo", post(undo))
}

pub(super) fn user_grant(u: &crate::auth::User, who: crate::auth::Principal) -> Grant {
    Grant {
        user_id: Some(u.id.clone()),
        user_name: Some(u.username.clone()),
        level: Level::max_for(u.role),
        allow_sensitive: false,
        entities: vec![],
        areas: vec![],
        source: Source::Ui,
        principal: format!("ui:{}", u.id),
        call_ctx: None,
        request: None,
        who: Some(who),
        step_up_ok: true,
    }
}

async fn info(State(st): State<AppState>, CurrentUser(u): CurrentUser, req: Request) -> Json<Value> {
    let (parts, _) = req.into_parts();
    let base = base_url(&parts, &st);
    let remote = st.remote.public_url().map(|r| r.trim_end_matches('/').to_owned());
    Json(json!({
        "endpoint_lan": resource_url(&base),
        "endpoint_remote": remote.as_deref().map(resource_url),
        "base_url_lan": base,
        "base_url_remote": remote,
        "protocol_versions": super::all_versions(),
        "tool_count": st.ai.toolbox.list(&user_grant(&u, st.principal(&u))).len(),
        "scopes": ["read", "control", "admin"],
    }))
}

fn token_row(t: &TokenInfo) -> Value {
    let g = t.grant.clone().unwrap_or_default();
    json!({
        "id": t.id, "name": t.name, "scope": if g.scope.is_empty() { "control".into() } else { g.scope.clone() },
        "allow_sensitive": g.allow_sensitive, "entities": g.entities, "areas": g.areas,
        "created_at": t.created_at, "last_used_at": t.last_used_at, "expires_at": t.expires_at,
        "kind": if t.kind == TokenKind::OauthAccess { "oauth_access" } else { "long_lived" },
        "client": g.client_name,
    })
}

async fn list_tokens(State(st): State<AppState>, CurrentUser(u): CurrentUser) -> Json<Value> {
    let rows: Vec<Value> =
        st.auth.tokens(&u.id).iter().filter(|t| t.grant.is_some() && matches!(t.kind, TokenKind::LongLived | TokenKind::OauthAccess)).map(token_row).collect();
    Json(json!(rows))
}

#[derive(Deserialize)]
struct NewToken {
    name: String,
    scope: String,
    #[serde(default)]
    allow_sensitive: bool,
    #[serde(default)]
    entities: Vec<String>,
    #[serde(default)]
    areas: Vec<String>,
    #[serde(default)]
    expires_days: Option<i64>,
}

async fn create_token(State(st): State<AppState>, CurrentUser(u): CurrentUser, req: ReqCtx, Json(b): Json<NewToken>) -> ApiResult<Json<Value>> {
    let r = create_token_inner(&st, &u, b);
    match &r {
        Ok(v) => st.auth.audit.record(
            req.entry(kind::TOKEN_CREATE, AuditOutcome::Ok)
                .user(&u)
                .surface("mcp")
                .target(v["name"].as_str().unwrap_or_default())
                .target_id(v["id"].as_str().unwrap_or_default())
                .action(format!("assistant / MCP access, {}", v["scope"].as_str().unwrap_or_default())),
        ),
        Err(e) if e.0 == StatusCode::FORBIDDEN => st
            .auth
            .audit
            .record_limited(&format!("{}|mcptoken", u.id), req.entry(kind::TOKEN_CREATE, AuditOutcome::Denied).user(&u).surface("mcp").reason(&e.1)),
        Err(_) => {}
    }
    r.map(Json)
}

fn create_token_inner(st: &AppState, u: &crate::auth::User, b: NewToken) -> ApiResult<Value> {
    let scope = Level::parse(&b.scope).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "scope must be read, control or admin".into()))?;
    if u.role <= crate::auth::Role::Restricted {
        return Err(ApiError(StatusCode::FORBIDDEN, "this account cannot create access tokens".into()));
    }
    if scope > Level::max_for(u.role) {
        return Err(ApiError(StatusCode::FORBIDDEN, "only admins can create admin tokens".into()));
    }
    let clean = |v: Vec<String>| v.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).take(200).collect::<Vec<_>>();
    let (entities, areas) = (clean(b.entities), clean(b.areas));
    if scope == Level::Admin && (!entities.is_empty() || !areas.is_empty()) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "admin tokens cannot have an entity/area allowlist".into()));
    }
    let name = b.name.trim().chars().take(80).collect::<String>();
    if name.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "name required".into()));
    }
    let exp = b.expires_days.filter(|d| *d > 0).map(|d| Utc::now() + chrono::Duration::days(d.min(3650)));
    let grant = TokenGrant { scope: scope.as_str().into(), allow_sensitive: b.allow_sensitive, entities, areas, ..Default::default() };
    let (token, info) = st.auth.issue_with(&u.id, &name, TokenKind::LongLived, Some(grant), exp)?;
    Ok(json!({ "id": info.id, "name": info.name, "scope": scope.as_str(), "token": token }))
}

async fn delete_token(State(st): State<AppState>, CurrentUser(u): CurrentUser, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    // Admins revoke tokens of users they manage (not the owner's, nor other admins'
    // unless they are the owner); everyone else only their own.
    let holder = st.auth.all_tokens().into_iter().find(|t| t.id == id).map(|t| t.user_id);
    let manages = holder.as_deref().is_some_and(|h| h != u.id && u.role.is_admin() && st.auth.check_manage(&u, h).is_ok());
    let ok = if manages { st.auth.revoke_id(&id)? } else { st.auth.revoke(&u.id, &id)? };
    if !ok {
        return Err(crate::api::not_found("token"));
    }
    st.auth.audit.record(req.entry(kind::TOKEN_REVOKE, AuditOutcome::Ok).user(&u).surface("mcp").target_id(&id).action("assistant / MCP access revoked"));
    Ok(Json(json!({})))
}

async fn audit(State(st): State<AppState>, _a: Admin, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let limit = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100usize).min(1000);
    Json(json!(st.ai.toolbox.audit.list(limit, q.get("user_id").map(String::as_str), q.get("tool").map(String::as_str), q.get("status").map(String::as_str))))
}

async fn confirmations(State(st): State<AppState>, CurrentUser(u): CurrentUser) -> Json<Value> {
    Json(json!(st.ai.toolbox.confirmations.list(&st.principal(&u))))
}

/// Approve a held action. Unlock / disarm / open an entry approved from away needs a
/// fresh step-up first (401 `step_up_required`, the item stays pending).
async fn approve(State(st): State<AppState>, CurrentUser(u): CurrentUser, req: ReqCtx, Path(id): Path<String>) -> Result<Json<Value>, Response> {
    let who = st.principal(&u).with_remote(req.relay);
    let summary = st.ai.toolbox.confirmations.summary_of(&id).unwrap_or_default();
    // Creating a token or a user: like the account pages, never with a phone token and
    // always after a fresh password / code.
    if st.ai.toolbox.confirmations.tool_of(&id).is_some_and(|t| crate::ai::tools::CREDENTIAL_TOOLS.contains(&t.as_str())) {
        let token = req.token.as_deref().unwrap_or_default();
        if st.auth.token_info(token).is_some_and(|i| i.kind == crate::auth::TokenKind::Mobile) {
            return Err(ApiError(StatusCode::FORBIDDEN, "not available with a phone token; use the web app".into()).into_response());
        }
        if !st.auth.step_up_fresh(token) {
            return Err(step_up_challenge(&st, &u, summary).into_response());
        }
    }
    if st.ai.toolbox.confirmations.needs_step_up(&id, &who) == Some(true) && needs_step_up(&st, req.relay, req.token.as_deref()) {
        st.auth.audit.record_limited(
            &format!("{}|stepup|approve", u.id),
            req.entry(kind::STEP_UP, AuditOutcome::Denied).user(&u).surface("assistant").target(&summary).reason("step-up required from away"),
        );
        return Err(step_up_challenge(&st, &u, summary).into_response());
    }
    let out = st.ai.toolbox.approve(&id, &who).await.map_err(|e| ApiError(StatusCode::NOT_FOUND, format!("{e:#}")).into_response())?;
    let ok = matches!(out, Outcome::Done(_));
    st.auth.audit.record(
        req.entry(kind::APPROVAL, if ok { AuditOutcome::Ok } else { AuditOutcome::Failed }).user(&u).surface("assistant").target(&summary).action("approved"),
    );
    Ok(Json(match out {
        Outcome::Done(v) => json!({ "ok": true, "result": v }),
        o => json!({ "ok": false, "error": o.into_result().err().unwrap_or_default() }),
    }))
}

async fn deny(State(st): State<AppState>, CurrentUser(u): CurrentUser, req: ReqCtx, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let summary = st.ai.toolbox.confirmations.summary_of(&id).unwrap_or_default();
    if !st.ai.toolbox.confirmations.deny(&id, &st.principal(&u)) {
        return Err(crate::api::not_found("confirmation"));
    }
    st.auth.audit.record(req.entry(kind::APPROVAL, AuditOutcome::Denied).user(&u).surface("assistant").target(&summary).action("declined"));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct UndoBody {
    #[serde(default)]
    undo_id: Option<String>,
}

async fn undo(State(st): State<AppState>, Admin(u): Admin, req: ReqCtx, Json(b): Json<UndoBody>) -> Result<Json<Value>, Response> {
    let id = b.undo_id.as_deref();
    crate::api::saving_gate(&st, &u, &req, |e| st.ai.toolbox.undo.step_up(e, id))?;
    let r = st.ai.undo(id).await.map_err(|e| ApiError::from(e).into_response())?;
    Ok(Json(json!({ "ok": true, "summary": r.get("summary").cloned().unwrap_or(Value::Null), "ui_hint": r.get("ui_hint").cloned().unwrap_or(Value::Null) })))
}
