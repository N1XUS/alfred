//! Diagnostics downloads (admin): redacted JSON bundles of the whole hub, one
//! config entry or one device, as attachments. Contract: docs/diagnostics.md.

use super::{not_found, Admin, ApiError, ApiResult, AppState};
use crate::diagnostics;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::Value;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/diagnostics/hub", get(hub))
        .route("/api/diagnostics/config_entry/{entry_id}", get(config_entry))
        .route("/api/diagnostics/device/{device_id}", get(device))
}

/// Pretty JSON attachment named `alfred-diagnostics-<kind>-<id>-<date>.json`.
pub(super) fn attachment(kind: &str, id: &str, v: &Value) -> Response {
    let body = serde_json::to_string_pretty(v).unwrap_or_default();
    let name = diagnostics::filename(kind, id);
    (
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response()
}

async fn hub(State(s): State<AppState>, Admin(a): Admin) -> ApiResult<Response> {
    tracing::info!("diagnostics: hub bundle downloaded by {}", a.username);
    let st = s.clone();
    let v = tokio::task::spawn_blocking(move || {
        let mut file = serde_json::to_value(&st.cfg).unwrap_or_default();
        diagnostics::redact(&mut file, None, &[]);
        let extras =
            diagnostics::HubExtras { file_config: Some(file), remote: Some(diagnostics::remote_summary(&st.remote.info())), auth: Some(st.auth.clone()) };
        diagnostics::hub(&st.hub, &st.engine, &st.integrations, extras)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(attachment("hub", "", &v))
}

async fn config_entry(State(s): State<AppState>, Admin(a): Admin, Path(entry_id): Path<String>) -> ApiResult<Response> {
    let v = diagnostics::config_entry(&s.integrations, &entry_id).await?;
    tracing::info!("diagnostics: config entry {entry_id} downloaded by {}", a.username);
    let domain = v.pointer("/entry/domain").and_then(Value::as_str).unwrap_or("entry").to_owned();
    Ok(attachment("config_entry", &format!("{domain}-{entry_id}"), &v))
}

async fn device(State(s): State<AppState>, Admin(a): Admin, Path(device_id): Path<String>) -> ApiResult<Response> {
    let (hub, engine, im, id) = (s.hub.clone(), s.engine.clone(), s.integrations.clone(), device_id.clone());
    let v = tokio::task::spawn_blocking(move || diagnostics::device(&hub, &engine, &im, &id))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| not_found("device"))?;
    tracing::info!("diagnostics: device {device_id} downloaded by {}", a.username);
    Ok(attachment("device", &device_id, &v))
}
