//! Selective factory reset (owner only, home network only, fresh step-up, typed hub
//! name): `GET /api/reset/plan`, `POST /api/reset`. The plan is staged and applied on
//! the restart that follows (`core::reset`, docs/reset.md).

use super::{ApiError, AppState, MsgApiError, Owner, ReqCtx};
use crate::auth::audit::{kind, Outcome};
use crate::core::{backups, reset};
use crate::i18n::Msg;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

/// The step-up action name for a reset (the UI words its prompt with it).
pub const ACTION: &str = "system.factory_reset";

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/reset/plan", get(plan)).route("/api/reset", post(start))
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    ApiError(status, msg.into()).into_response()
}

/// An error with a hub message (English + key for the UI).
fn err_msg(status: StatusCode, m: Msg) -> Response {
    MsgApiError::msg(status, m).into_response()
}

async fn plan(State(s): State<AppState>, Owner(u): Owner, req: ReqCtx) -> Result<Json<Value>, ApiError> {
    let users: Vec<reset::PlanUser> = s
        .auth
        .users()
        .into_iter()
        .map(|x| reset::PlanUser {
            is_you: x.id == u.id,
            name: x.display_name(),
            username: x.username.clone(),
            role: serde_json::to_value(x.role).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(),
            id: x.id,
        })
        .collect();
    let hub = s.hub.clone();
    let me = u.id.clone();
    let mut v = tokio::task::spawn_blocking(move || reset::plan_view(&hub, &users, &me))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    v["allowed_here"] = json!(!req.relay);
    v["methods"] = if u.mfa { json!(["password", "totp"]) } else { json!(["password"]) };
    Ok(Json(v))
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct ResetReq {
    /// Category ids to erase.
    categories: Vec<String>,
    /// Accounts to keep when `accounts` is erased (must include yours when not empty).
    #[serde(default)]
    keep_users: Vec<String>,
    #[serde(default = "yes")]
    backup_first: bool,
    /// The hub's name, typed by the owner.
    #[serde(default)]
    confirm_name: String,
}

async fn start(State(s): State<AppState>, Owner(u): Owner, req: ReqCtx, Json(r): Json<ResetReq>) -> Response {
    if req.relay {
        s.auth.audit.record(req.entry(kind::RESET, Outcome::Denied).user(&u).reason("refused through remote access"));
        return err_msg(StatusCode::FORBIDDEN, Msg::new("reset.error.remote"));
    }
    // A fresh password / authenticator code, even at home.
    if req.token.as_deref().is_none_or(|t| !s.auth.step_up_fresh(t)) {
        s.auth.audit.record_limited(
            &format!("{}|stepup|reset", u.id),
            req.entry(kind::STEP_UP, Outcome::Denied).user(&u).action(ACTION).reason("step-up required for a reset"),
        );
        return super::step_up_challenge(&s, &u, ACTION.into()).into_response();
    }
    let erase = match reset::parse_categories(&r.categories) {
        Ok(e) => e,
        Err(e) => return err(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")),
    };
    let name = s.hub.core_config().location_name;
    if !r.confirm_name.trim().eq_ignore_ascii_case(name.trim()) {
        return err_msg(StatusCode::UNPROCESSABLE_ENTITY, Msg::new("reset.error.confirm_name").p("name", name));
    }
    let all: Vec<String> = s.auth.users().into_iter().map(|x| x.id).collect();
    let keep_users: Vec<String> = if erase.contains(&reset::Category::Accounts) {
        let mut k = r.keep_users.clone();
        k.sort();
        k.dedup();
        k
    } else {
        vec![]
    };
    if let Err(e) = reset::check_request(&erase, &keep_users, &all, &u.id, r.backup_first) {
        return MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e).into_response();
    }
    if reset::is_staged(&s.hub.config_dir) {
        return err_msg(StatusCode::CONFLICT, Msg::new("reset.error.staged"));
    }
    let mut plan = reset::Plan::new(erase.clone());
    plan.by = Some(reset::Actor { id: u.id.clone(), name: u.display_name() });
    plan.ip = Some(req.ip.clone());
    plan.keep_users = keep_users;
    // Keeping your account keeps you signed in here, even when the other sign-ins go.
    let me_kept = !erase.contains(&reset::Category::Accounts) || plan.keep_users.contains(&u.id);
    if me_kept {
        if let Some(info) = req.token.as_deref().and_then(|t| s.auth.token_info(t)) {
            plan.keep_tokens.push(info.id);
        }
    }
    if r.backup_first {
        match backups::run(&s.hub, false).await {
            Ok(info) => plan.backup = Some(info.name),
            Err(e) => return err_msg(StatusCode::INTERNAL_SERVER_ERROR, Msg::new("reset.error.backup_failed").p("error", format!("{e:#}"))),
        }
    }
    if let Err(e) = reset::stage(&s.hub.config_dir, &plan) {
        return err_msg(StatusCode::INTERNAL_SERVER_ERROR, Msg::new("reset.error.stage_failed").p("error", format!("{e:#}")));
    }
    tracing::warn!("reset staged by {} ({}); restarting", u.username, plan.summary());
    let hub = s.hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
        hub.trigger_shutdown();
    });
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "restarting": true,
            "erase": erase.iter().map(|c| c.id()).collect::<Vec<_>>(),
            "keep_users": plan.keep_users,
            "backup": plan.backup,
            "onboarding": plan.onboarding(),
            "signed_in": me_kept,
        })),
    )
        .into_response()
}
