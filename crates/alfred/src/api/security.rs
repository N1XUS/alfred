//! User-roles phase 3 endpoints and the shared request gates (docs/api.md "Access log",
//! "Security settings", "Step-up", "Temporary access").
//!
//! - `GET /api/audit` (admin): the access log, filtered and paged.
//! - `GET / PUT /api/security` (admin): step-up, log retention, history windows, guest cleanup.
//! - `GET / POST /api/auth/step_up` (any user): step-up status / verify password or code.
//! - `POST /api/users/{id}/grants`, `DELETE /api/users/{id}/grants/{grant}` (admin):
//!   temporary access.
//!
//! [`gate_call`] is the service-call gate for REST and WebSocket: the permission check
//! (refusals logged), step-up for sensitive actions from away, and the list of entities
//! whose action is logged once the call ran ([`audit_call`]).

use super::{via_relay, Admin, ApiError, ApiResult, App, AppState, ClientIp, CurrentUser};
use crate::auth::audit::{kind, AccessEntry, Outcome, Query as AuditQuery};
use crate::auth::security::{grant_label, NewGrant, StepUpFailed};
use crate::auth::{Principal, SecuritySettings, User};
use crate::core::{Hub, Target};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::{request::Parts, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/audit", get(list_audit))
        .route("/api/security", get(get_security).put(put_security))
        .route("/api/auth/step_up", get(step_up_status).post(step_up))
        .route("/api/users/{id}/grants", post(add_grant))
        .route("/api/users/{id}/grants/{grant}", delete(remove_grant))
}

/// Where a request came from: relay or home network, client address, bearer token.
#[derive(Debug, Clone, Default)]
pub struct ReqCtx {
    pub relay: bool,
    pub ip: String,
    pub token: Option<String>,
}

impl FromRequestParts<AppState> for ReqCtx {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let ClientIp(ip) = ClientIp::from_request_parts(parts, state).await?;
        Ok(ReqCtx { relay: via_relay(&parts.headers), ip, token: super::bearer(parts) })
    }
}

impl ReqCtx {
    /// An access-log entry stamped with this request's origin.
    pub fn entry(&self, kind: &str, outcome: Outcome) -> AccessEntry {
        AccessEntry::new(kind, outcome).from(self.relay, Some(&self.ip)).surface("rest")
    }
}

// ------------------------------------------------------------------ service-call gate

/// Why [`gate_call`] refused a call.
#[derive(Debug)]
pub enum Gate {
    /// Not allowed (403).
    Forbidden(String),
    /// Not allowed (403), with a hub message (`i18n` in the error body).
    Refused(crate::i18n::Msg),
    /// Allowed, but from away it needs a fresh password / code first (401 `step_up_required`).
    StepUp { action: String, minutes: u32, methods: Vec<&'static str> },
}

impl Gate {
    pub fn message(&self) -> String {
        match self {
            Gate::Forbidden(m) => m.clone(),
            Gate::Refused(m) => m.en(),
            Gate::StepUp { action, .. } => format!("{action} needs your password or a code from your authenticator app"),
        }
    }

    /// Extra payload of a step-up challenge (`step_up` in the error body).
    pub fn challenge(&self) -> Option<Value> {
        match self {
            Gate::StepUp { action, minutes, methods } => Some(json!({ "action": action, "window_minutes": minutes, "methods": methods })),
            Gate::Forbidden(_) | Gate::Refused(_) => None,
        }
    }
}

impl IntoResponse for Gate {
    fn into_response(self) -> Response {
        match &self {
            Gate::Forbidden(m) => ApiError(StatusCode::FORBIDDEN, m.clone()).into_response(),
            Gate::Refused(m) => super::MsgApiError::msg(StatusCode::FORBIDDEN, m.clone()).into_response(),
            Gate::StepUp { .. } => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "step_up_required", "code": "step_up_required", "message": self.message(), "step_up": self.challenge() })),
            )
                .into_response(),
        }
    }
}

/// The step-up challenge for `user` (methods: password, plus the app code when enrolled).
pub fn step_up_challenge(app: &App, user: &User, action: String) -> Gate {
    Gate::StepUp { action, minutes: app.auth.security().step_up_minutes, methods: step_up_methods(user) }
}

/// Step-up needed for this action from this request? (Setting on, request through the
/// relay, the action is sensitive, and the session has no fresh step-up.)
pub fn needs_step_up(app: &App, relay: bool, token: Option<&str>) -> bool {
    relay && app.auth.security().step_up && token.is_none_or(|t| !app.auth.step_up_fresh(t))
}

/// From away without a fresh step-up, saving steps that unlock, disarm or open an entry
/// is refused like running them (a later trigger would run them with nobody there).
/// `find` names the first such action.
pub fn saving_gate(app: &App, user: &User, req: &ReqCtx, find: impl FnOnce(&crate::automation::Engine) -> Option<String>) -> Result<(), Response> {
    if !needs_step_up(app, req.relay, req.token.as_deref()) {
        return Ok(());
    }
    match find(&app.engine) {
        Some(action) => Err(step_up_challenge(app, user, action).into_response()),
        None => Ok(()),
    }
}

/// Integrations that run commands ([`crate::integrations::RUNS_CODE`]): owner only, with a
/// fresh step-up (at home too).
pub fn check_runs_code(app: &App, user: &User, req: &ReqCtx, domain: &str) -> Result<(), Response> {
    if !crate::integrations::RUNS_CODE.contains(&domain) {
        return Ok(());
    }
    if user.role != crate::auth::Role::Owner {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("{domain} runs commands on the hub: owner only")).into_response());
    }
    if req.token.as_deref().is_none_or(|t| !app.auth.step_up_fresh(t)) {
        return Err(step_up_challenge(app, user, "Commands on the hub".into()).into_response());
    }
    Ok(())
}

/// The request's caller as the actor of what it starts (scripts, scenes, manual
/// automation runs): their permissions, and from away without a fresh step-up the
/// challenge that step-up actions get ([`crate::auth::Actor`]).
pub fn actor(app: &App, who: &Principal, user: &User, req: &ReqCtx) -> std::sync::Arc<crate::auth::Actor> {
    let need = needs_step_up(app, req.relay, req.token.as_deref())
        .then(|| crate::auth::actor::StepUpNeed { minutes: app.auth.security().step_up_minutes, methods: step_up_methods(user) });
    std::sync::Arc::new(crate::auth::Actor::new(who.clone().with_remote(req.relay)).with_step_up(need))
}

fn step_up_methods(user: &User) -> Vec<&'static str> {
    let mut methods = vec!["password"];
    if user.mfa {
        methods.push("totp");
    }
    methods
}

/// A failed call / run: the step-up challenge when a step needs one (401
/// `step_up_required`), else the error (403 for a refused step) with its hub message.
pub fn run_failed(e: anyhow::Error) -> Response {
    if let Some(s) = crate::auth::actor::step_up_of(&e) {
        return Gate::StepUp { action: s.action.clone(), minutes: s.minutes, methods: s.methods.clone() }.into_response();
    }
    let msg = format!("{e:#}");
    super::MsgApiError(super::status_of(&e, &msg), e).into_response()
}

/// Gate a service call (REST / WS): permission check (refusals logged, rate-limited),
/// then step-up from away. Returns the entities whose action is logged after the call.
#[allow(clippy::too_many_arguments)]
pub fn gate_call(
    app: &App,
    who: &Principal,
    user: &User,
    req: &ReqCtx,
    surface: &str,
    domain: &str,
    service: &str,
    target: &Target,
    data: &Map<String, Value>,
) -> Result<Vec<String>, Gate> {
    let svc = format!("{domain}.{service}");
    // Refusals with a hub message first (the same rule is in `check_call` for other surfaces).
    if !who.is_admin() {
        if let Err(m) = crate::mobile::sender_check(&app.hub, who.user_id.as_deref(), domain, service, data) {
            app.auth.audit.record_limited(
                &format!("{}|svc|{svc}", user.id),
                req.entry(kind::SERVICE, Outcome::Denied).user(user).surface(surface).action(&svc).reason(m.en()),
            );
            return Err(Gate::Refused(m));
        }
    }
    if let Err(d) = who.check_call(&app.hub, domain, service, target, data) {
        let e = req.entry(kind::SERVICE, Outcome::Denied).user(user).surface(surface).action(&svc).reason(&d.0);
        let e = match crate::auth::perm::call_targets(&app.hub, domain, service, target).first() {
            Some(t) => e.target(t),
            None => e,
        };
        app.auth.audit.record_limited(&format!("{}|svc|{svc}", user.id), e);
        return Err(Gate::Forbidden(d.0));
    }
    let step = crate::auth::perm::step_up_targets(&app.hub, domain, service, target, data);
    if !step.is_empty() && needs_step_up(app, req.relay, req.token.as_deref()) {
        app.auth.audit.record_limited(
            &format!("{}|stepup|{svc}", user.id),
            req.entry(kind::STEP_UP, Outcome::Denied).user(user).surface(surface).action(&svc).target(&step[0]).reason("step-up required from away"),
        );
        return Err(step_up_challenge(app, user, svc));
    }
    Ok(crate::auth::perm::audited_targets(&app.hub, domain, service, target))
}

/// Log a gated call's sensitive targets with its outcome.
#[allow(clippy::too_many_arguments)]
pub fn audit_call(app: &App, user: &User, req: &ReqCtx, surface: &str, domain: &str, service: &str, targets: &[String], err: Option<&str>) {
    for t in targets.iter().take(10) {
        let mut e = req
            .entry(kind::SERVICE, if err.is_some() { Outcome::Failed } else { Outcome::Ok })
            .user(user)
            .surface(surface)
            .action(format!("{domain}.{service}"))
            .target(t);
        if let Some(m) = err {
            e = e.reason(m);
        }
        app.auth.audit.record(e);
    }
}

/// Log an agent's (assistant / MCP) sensitive device action, for one access log of
/// every surface (the agent audit keeps its own detailed record).
#[allow(clippy::too_many_arguments)]
pub fn audit_agent_call(
    auth: &crate::auth::Auth,
    hub: &Hub,
    who: Option<&Principal>,
    surface: &str,
    domain: &str,
    service: &str,
    target: &Target,
    err: Option<&str>,
) {
    let targets = crate::auth::perm::audited_targets(hub, domain, service, target);
    for t in targets.iter().take(10) {
        let mut e = AccessEntry::new(kind::SERVICE, if err.is_some() { Outcome::Failed } else { Outcome::Ok })
            .surface(surface)
            .action(format!("{domain}.{service}"))
            .target(t);
        if let Some(p) = who {
            e = e.who(p.user_id.as_deref(), Some(&p.name));
            e.source = Some(if p.remote { "relay" } else { "local" }.into());
        }
        if let Some(m) = err {
            e = e.reason(m);
        }
        auth.audit.record(e);
    }
}

// ------------------------------------------------------------------ access log

async fn list_audit(State(s): State<AppState>, _a: Admin, Query(q): Query<AuditQuery>) -> Json<Value> {
    let auth = s.auth.clone();
    let (entries, next) = tokio::task::spawn_blocking(move || auth.audit.list(&q)).await.unwrap_or_default();
    Json(json!({ "entries": entries, "next": next, "kinds": crate::auth::audit::kind::ALL }))
}

// ------------------------------------------------------------------ settings

fn settings_view(s: &AppState) -> Value {
    let mut v = json!(s.auth.security());
    v["audit_entries"] = json!(s.auth.audit.count());
    v
}

async fn get_security(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(settings_view(&s))
}

async fn put_security(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Json(new): Json<SecuritySettings>) -> ApiResult<Json<Value>> {
    let old = s.auth.security();
    s.auth.set_security(new.clone())?;
    let mut changed = vec![];
    if old.step_up != new.step_up {
        changed.push(format!("step-up from away {}", if new.step_up { "on" } else { "off" }));
    }
    if old.step_up_minutes != new.step_up_minutes {
        changed.push(format!("step-up window {} min", new.step_up_minutes));
    }
    if old.audit_days != new.audit_days {
        changed.push(format!("log kept {} days", new.audit_days));
    }
    if old.history_hours != new.history_hours {
        let h = &new.history_hours;
        changed.push(format!(
            "history: members {}, restricted {} h, guests {} h",
            h.member.map_or("unlimited".into(), |m| format!("{m} h")),
            h.restricted,
            h.guest
        ));
    }
    if old.guest_cleanup_days != new.guest_cleanup_days {
        changed.push(format!("guest cleanup after {} days", new.guest_cleanup_days));
    }
    if !changed.is_empty() {
        s.auth.audit.record(req.entry(kind::SETTINGS, Outcome::Ok).user(&a).action(changed.join("; ")));
    }
    Ok(Json(settings_view(&s)))
}

// ------------------------------------------------------------------ step-up

async fn step_up_status(State(s): State<AppState>, CurrentUser(u): CurrentUser, req: ReqCtx) -> Json<Value> {
    let until = req.token.as_deref().and_then(|t| s.auth.step_up_until(t));
    let sec = s.auth.security();
    Json(json!({
        "enabled": sec.step_up,
        "window_minutes": sec.step_up_minutes,
        "remote": req.relay,
        "required_here": req.relay && sec.step_up,
        "fresh_until": until,
        "methods": if u.mfa { json!(["password", "totp"]) } else { json!(["password"]) },
    }))
}

#[derive(Deserialize)]
struct StepUpReq {
    password: Option<String>,
    code: Option<String>,
}

async fn step_up(State(s): State<AppState>, CurrentUser(u): CurrentUser, req: ReqCtx, Json(r): Json<StepUpReq>) -> ApiResult<Json<Value>> {
    let token = req.token.clone().ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "missing token".into()))?;
    let method = if r.password.as_deref().is_some_and(|p| !p.is_empty()) { "password" } else { "authenticator code" };
    let auth = s.auth.clone();
    let (uid, ip) = (u.id.clone(), req.ip.clone());
    let res = tokio::task::spawn_blocking(move || auth.step_up(&uid, &token, r.password.as_deref(), r.code.as_deref(), &ip))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match res {
        Ok(until) => {
            s.auth.audit.record(req.entry(kind::STEP_UP, Outcome::Ok).user(&u).action(method));
            Ok(Json(json!({ "fresh_until": until })))
        }
        Err(e) => {
            let m = format!("{e:#}");
            s.auth.audit.record(req.entry(kind::STEP_UP, Outcome::Failed).user(&u).action(method).reason(if e.downcast_ref::<StepUpFailed>().is_some() {
                "wrong password or code"
            } else {
                m.as_str()
            }));
            // Not 401: a wrong password must not sign the app out.
            let status = if m.contains("too many") { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::BAD_REQUEST };
            Err(ApiError(status, m))
        }
    }
}

// ------------------------------------------------------------------ temporary grants

async fn add_grant(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path(id): Path<String>, Json(r): Json<NewGrant>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let actor = a.clone();
    let (u, g) = tokio::task::spawn_blocking(move || auth.add_grant(&actor, &id, &r))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    s.auth.audit.record(req.entry(kind::GRANT_ADD, Outcome::Ok).user(&a).target(u.display_name()).target_id(&u.id).action(grant_label(&g)));
    Ok(Json(json!({ "user": u, "grant": g })))
}

async fn remove_grant(State(s): State<AppState>, Admin(a): Admin, req: ReqCtx, Path((id, gid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let (u, g) = s.auth.remove_grant(&a, &id, &gid)?;
    s.auth.audit.record(req.entry(kind::GRANT_REMOVE, Outcome::Ok).user(&a).target(u.display_name()).target_id(&u.id).action(grant_label(&g)));
    Ok(Json(json!({ "user": u })))
}
