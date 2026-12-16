//! OAuth2 account linking for cloud integrations (see `integrations::oauth2`).
//!
//! - `GET /api/application_credentials`: OAuth2 integrations with their client
//!   id and whether a secret is stored (admin; the secret is never returned).
//! - `PUT|DELETE /api/application_credentials/{domain}`: `{client_id, client_secret}`.
//! - `POST /api/oauth2/{domain}/authorize`: `{redirect_uri, entry_id?, title?, options?}`
//!   → `{url}`, the provider's consent page.
//! - `GET /api/oauth2/callback?code=&state=`: provider redirect (no session:
//!   the single-use `state` is the credential). `GET /api/spotify/callback`
//!   is an alias: Spotify apps registered before Spotify moved onto this flow
//!   redirect there.
//! - `POST /api/oauth2/complete`: `{url}`, the pasted redirect URL when the
//!   browser could not reach the hub at the redirect URI.
//! - `POST /api/oauth2/{domain}/device`: `{entry_id?, title?, options?}` →
//!   `{flow_id, user_code, verification_uri, verification_uri_complete?,
//!   interval, expires_in}` (device authorization integrations).
//! - `POST /api/oauth2/device/{flow_id}`: one poll → `{status: "pending",
//!   interval}` or `{status: "done", entry}`; 400 when declined / expired.
//! - Sign-ins started by a setup flow (plugins with `[oauth2]`, reauth) come
//!   back through the same callback / paste endpoints; the token goes to the
//!   flow, which moves on by itself.

use super::{Admin, ApiError, ApiResult, AppState};
use crate::integrations::oauth2;
use crate::util::html_escape as esc;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/application_credentials", get(list_credentials))
        .route("/api/application_credentials/{domain}", put(set_credential).delete(delete_credential))
        .route("/api/oauth2/{domain}/authorize", post(authorize))
        .route("/api/oauth2/callback", get(callback))
        .route("/api/spotify/callback", get(callback))
        .route("/api/oauth2/complete", post(complete))
        .route("/api/oauth2/{domain}/device", post(device_start))
        .route("/api/oauth2/device/{flow_id}", post(device_poll))
}

fn spec_for(s: &AppState, domain: &str) -> Result<oauth2::Spec, ApiError> {
    s.integrations.get(domain).and_then(|i| i.oauth2()).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("{domain} does not sign in with OAuth2")))
}

/// Built-in or plugin OAuth spec (application credentials).
fn any_spec_for(s: &AppState, domain: &str) -> Result<oauth2::Spec, ApiError> {
    s.flows.oauth_spec(domain).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("{domain} does not sign in with OAuth2")))
}

/// What a sign-in redirect completed: an entry, or a setup flow's step.
enum Done {
    Entry(crate::integrations::ConfigEntry),
    Flow,
}

async fn finish_sign_in(s: &AppState, state: &str, code: &str) -> anyhow::Result<Done> {
    let flows = s.flows.clone();
    match oauth2::complete_any(&s.integrations, state, code, move |d| flows.oauth_spec(d)).await? {
        oauth2::Completed::Entry(e) => Ok(Done::Entry(e)),
        oauth2::Completed::Flow { flow_id, domain, token } => {
            s.flows.oauth_done(&flow_id, &domain, token).await?;
            Ok(Done::Flow)
        }
    }
}

async fn list_credentials(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    let mut out: Vec<Value> = s
        .integrations
        .list()
        .iter()
        .filter_map(|i| {
            // Built-in public clients need no credentials.
            let spec = i.oauth2().filter(|s| s.client_id.is_none())?;
            let c = oauth2::credential(&s.hub, i.domain());
            Some(json!({ "domain": i.domain(), "name": i.name(), "console_url": spec.console_url, "client_id": c.as_ref().map(|c| c.client_id.clone()), "has_secret": c.is_some_and(|c| !c.client_secret.is_empty()) }))
        })
        .collect();
    for (domain, name, console_url) in s.plugins.oauth_plugins() {
        let c = oauth2::credential(&s.hub, &domain);
        out.push(json!({ "domain": domain, "name": name, "console_url": console_url, "client_id": c.as_ref().map(|c| c.client_id.clone()), "has_secret": c.is_some_and(|c| !c.client_secret.is_empty()), "plugin": true }));
    }
    Json(json!(out))
}

#[derive(Deserialize)]
struct CredReq {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

async fn set_credential(State(s): State<AppState>, _a: Admin, Path(domain): Path<String>, Json(r): Json<CredReq>) -> ApiResult<Json<Value>> {
    any_spec_for(&s, &domain)?;
    // An omitted / empty secret keeps the stored one (the UI never sees it).
    let secret = match r.client_secret.filter(|x| !x.trim().is_empty()) {
        Some(x) => x,
        None => oauth2::credential(&s.hub, &domain).filter(|c| c.client_id == r.client_id.trim()).map(|c| c.client_secret).unwrap_or_default(),
    };
    oauth2::set_credential(&s.hub, &domain, &oauth2::AppCredential { client_id: r.client_id, client_secret: secret })
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({})))
}

async fn delete_credential(State(s): State<AppState>, _a: Admin, Path(domain): Path<String>) -> ApiResult<Json<Value>> {
    oauth2::delete_credential(&s.hub, &domain)?;
    Ok(Json(json!({})))
}

/// The new entry's options must validate before the user signs in, not after.
fn check_target(s: &AppState, domain: &str, entry_id: Option<&String>, options: &Map<String, Value>) -> Result<(), ApiError> {
    if let Some(id) = entry_id {
        if !s.integrations.entries().iter().any(|e| &e.entry_id == id && e.domain == domain) {
            return Err(ApiError(StatusCode::NOT_FOUND, "entry not found".into()));
        }
    } else if let Some(i) = s.integrations.get(domain) {
        crate::integrations::validate_options(&i.config_schema(), options).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct AuthorizeReq {
    redirect_uri: String,
    #[serde(default)]
    entry_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
}

async fn authorize(State(s): State<AppState>, _a: Admin, Path(domain): Path<String>, Json(r): Json<AuthorizeReq>) -> ApiResult<Json<Value>> {
    let spec = spec_for(&s, &domain)?;
    let options = r.options.unwrap_or_default();
    check_target(&s, &domain, r.entry_id.as_ref(), &options)?;
    let (url, _) = oauth2::authorize(&s.hub, &domain, &spec, r.entry_id, r.title.unwrap_or_default(), options, &r.redirect_uri)
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "url": url })))
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn callback(State(s): State<AppState>, Query(q): Query<CallbackQuery>) -> Html<String> {
    let msg = match (q.code, q.state, q.error) {
        (_, _, Some(e)) => format!("Sign-in failed: {}", esc(&e.chars().take(120).collect::<String>())),
        (Some(code), Some(state), None) => match finish_sign_in(&s, &state, &code).await {
            Ok(Done::Flow) => "Signed in. Go back to Alfred: the setup continues there. You can close this tab.".to_owned(),
            Ok(Done::Entry(e)) => {
                let st = s.integrations.entry_status(&e);
                match st.error {
                    Some(err) => format!("{} is connected, but setting it up failed: {}", esc(&e.title), esc(&err)),
                    None => format!("{} is connected. You can close this tab.", esc(&e.title)),
                }
            }
            Err(e) => format!("Sign-in failed: {}", esc(&format!("{e:#}"))),
        },
        _ => "Missing code or state.".to_owned(),
    };
    Html(format!("<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>Alfred · Connect</title><body style=\"font-family:system-ui,sans-serif;padding:2rem;max-width:40rem\"><p>{msg}</p></body>"))
}

#[derive(Deserialize)]
struct CompleteReq {
    url: String,
}

async fn complete(State(s): State<AppState>, _a: Admin, Json(r): Json<CompleteReq>) -> ApiResult<Json<Value>> {
    let (code, state) = oauth2::parse_redirect(&r.url).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let e = match finish_sign_in(&s, &state, &code).await.map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))? {
        Done::Entry(e) => e,
        Done::Flow => return Ok(Json(json!({ "flow": true }))),
    };
    let mut st = s.integrations.entry_status(&e);
    let schema = s.integrations.get(&e.domain).map(|i| i.config_schema());
    super::redact_options(&mut st.entry.options, schema.as_ref());
    Ok(Json(json!(st)))
}

#[derive(Deserialize)]
struct DeviceReq {
    #[serde(default)]
    entry_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
}

async fn device_start(State(s): State<AppState>, _a: Admin, Path(domain): Path<String>, Json(r): Json<DeviceReq>) -> ApiResult<Json<Value>> {
    let spec = spec_for(&s, &domain)?;
    let options = r.options.unwrap_or_default();
    check_target(&s, &domain, r.entry_id.as_ref(), &options)?;
    let d = oauth2::device_start(&s.hub, &domain, &spec, r.entry_id, r.title.unwrap_or_default(), options)
        .await
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!(d)))
}

async fn device_poll(State(s): State<AppState>, _a: Admin, Path(flow_id): Path<String>) -> ApiResult<Json<Value>> {
    match oauth2::device_poll(&s.integrations, &flow_id).await.map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))? {
        oauth2::DevicePoll::Pending { interval } => Ok(Json(json!({ "status": "pending", "interval": interval }))),
        oauth2::DevicePoll::Done(e) => {
            let mut st = s.integrations.entry_status(&e);
            let schema = s.integrations.get(&e.domain).map(|i| i.config_schema());
            super::redact_options(&mut st.entry.options, schema.as_ref());
            Ok(Json(json!({ "status": "done", "entry": st })))
        }
    }
}
