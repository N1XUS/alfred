//! REST endpoints.

use super::{not_found, Admin, ApiError, ApiResult, AppState, ClientIp, CurrentUser, MsgApiError, Owner, ReqCtx};
use crate::ai::{AiConfig, AiEvent, Caller};
use crate::auth::audit::{kind, Outcome};
use crate::auth::perm::Cap;
use crate::auth::{Login, Scope, TokenKind};
use crate::automation::{Automation, Scene, Script};
use crate::core::{Context, Event, Target, EVENT_WEBHOOK};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

mod ai;
mod auth;
mod automations;
mod core;
mod integrations;
mod registry;
mod remote;
mod system;

use ai::*;
use auth::*;
pub(super) use auth::{onboarding_local, setup_code_err};
use automations::*;
use core::*;
use integrations::*;
use registry::*;
use remote::*;
use system::*;

/// Body limit of the routes that carry big JSON (assistant attachments, imports, dashboards,
/// service data); every other route has the small default (`api::limits`).
pub(in crate::api) fn large_body() -> axum::extract::DefaultBodyLimit {
    axum::extract::DefaultBodyLimit::max(super::limits::LARGE_BODY_BYTES)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/onboarding", get(onboarding_status).post(onboard))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/login/mfa", post(login_mfa))
        .route("/api/auth/me", get(me).patch(patch_me))
        .route("/api/i18n", get(i18n_info))
        .route("/api/auth/mfa", get(mfa_status).delete(mfa_disable))
        .route("/api/auth/mfa/setup", post(mfa_setup))
        .route("/api/auth/mfa/enable", post(mfa_enable))
        .route("/api/auth/mfa/recovery_codes", post(mfa_recovery_codes))
        .route("/api/auth/blocked", get(blocked))
        .route("/api/auth/trusted_networks", get(trusted_networks).put(put_trusted_networks))
        .route("/api/auth/blocked/{key}", delete(unblock))
        .route("/api/auth/password", post(change_password))
        .route("/api/auth/revoke_all", post(revoke_all))
        .route("/api/auth/tokens", get(list_tokens).post(create_token))
        .route("/api/auth/tokens/{id}", delete(delete_token))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/{id}", put(update_user).delete(delete_user))
        .route("/api/users/{id}/mfa", delete(reset_user_mfa))
        .route("/api/users/{id}/transfer_ownership", post(transfer_ownership))
        .route("/api/config", get(get_config).patch(patch_config))
        .route("/api/states", get(states))
        .route("/api/states/{entity_id}", get(get_state).post(set_state).delete(delete_state))
        .route("/api/services", get(services))
        .route("/api/services/{domain}/{service}", post(call_service).layer(large_body()))
        .route("/api/events/{event_type}", post(fire_event))
        .route("/api/history", get(history))
        .route("/api/logbook", get(logbook))
        .route("/api/template", post(render_template))
        .route("/api/template/help", get(template_help))
        .route("/api/areas", get(areas).post(create_area))
        .route("/api/areas/{id}", axum::routing::patch(patch_area).delete(delete_area))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}", axum::routing::patch(patch_device))
        .route("/api/devices/{id}/related", get(device_related))
        .route("/api/devices/{id}/automations", get(device_automations))
        .route("/api/entities", get(entities))
        .route("/api/entities/{entity_id}", get(get_entity).patch(patch_entity))
        .route("/api/dashboards", get(dashboards))
        .route("/api/dashboards/{id}", put(put_dashboard).delete(delete_dashboard).layer(large_body()))
        .route("/api/dashboards/{id}/raw", get(raw_dashboard).put(put_raw_dashboard).layer(large_body()))
        .route("/api/automations", get(list_automations).post(create_automation))
        .route("/api/automations/{id}", get(get_automation).put(put_automation).delete(delete_automation))
        .route("/api/automations/{id}/trigger", post(trigger_automation))
        .route("/api/automations/{id}/traces", get(automation_traces))
        .route("/api/scripts", get(list_scripts).post(save_script))
        .route("/api/scripts/{id}", put(put_script).delete(delete_script))
        .route("/api/scripts/{id}/run", post(run_script))
        .route("/api/scenes", get(list_scenes).post(save_scene))
        .route("/api/scenes/{id}", put(put_scene).delete(delete_scene))
        .route("/api/integrations", get(integrations))
        .route("/api/integrations/{domain}/entries", post(create_entry))
        .route("/api/integrations/entries/{entry_id}", put(update_entry).delete(delete_entry))
        .route("/api/integrations/esphome/discover", get(esphome_discover))
        .route("/api/plugins", get(plugins))
        .route("/api/plugins/install", post(install_plugin))
        .route("/api/plugins/registry", get(store_list).put(store_set))
        .route("/api/plugins/registry/install", post(store_install))
        .route("/api/statistics", get(statistics))
        .route("/api/statistics/meta", get(statistics_meta))
        .route("/api/energy/config", get(energy_config).put(put_energy_config))
        .route("/api/energy/summary", get(energy_summary))
        .route("/api/plugins/{id}", delete(remove_plugin))
        .route("/api/plugins/{id}/options", put(plugin_options))
        .route("/api/plugins/{id}/logs", get(plugin_logs))
        .route("/api/plugins/{id}/{action}", post(plugin_action))
        // Local HTTPS: the CA certificate is public (devices download it before they trust the hub).
        .route("/api/tls/ca.crt", get(tls_ca_cert))
        .route("/api/tls/status", get(tls_status))
        .route("/api/ai/config", get(ai_config).put(put_ai_config))
        .route("/api/ai/models", post(ai_models))
        .route("/api/ai/preview", get(ai_preview))
        .route("/api/ai/usage", get(ai_usage))
        .route("/api/ai/conversation", post(ai_converse).layer(large_body()))
        // Attachments (base64) can be a few MB.
        .route("/api/ai/conversation/stream", post(ai_stream).layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)))
        .route("/api/ai/conversations", get(ai_conversations))
        .route("/api/ai/conversations/{id}", get(ai_conversation).delete(ai_delete_conversation))
        .route("/api/ai/automation", post(ai_automation))
        .route("/api/ai/insights", post(ai_insights))
        .route("/api/remote", get(remote_info).put(put_remote))
        .route("/api/remote/pair", post(remote_pair))
        .route("/api/remote/cloudflare", get(cloudflare_info).put(put_cloudflare))
        .route("/api/remote/cloudflare/restart", post(cloudflare_restart))
        .route("/api/remote/cloudflare/test", post(cloudflare_test))
        .route("/api/webhook/{id}", post(webhook).put(webhook).get(webhook).head(webhook))
        .route("/api/system", get(system))
        .route("/api/system/restart", post(restart))
        .route("/api/system/logs", get(system_logs))
        .route("/api/system/update/check", post(update_check))
        .route("/api/system/update/install", post(update_install))
        .route("/api/system/update/config", put(update_config))
        .route("/api/system/update", get(update_status).post(update_upload))
        .route("/api/backup", get(backup))
        .route("/api/import/homeassistant", post(import_ha).layer(large_body()))
}

fn ctx(u: &CurrentUser) -> Context {
    Context::user(u.0.id.clone())
}
