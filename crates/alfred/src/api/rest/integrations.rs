use super::*;

// ------------------------------------------------------------------ integrations & plugins

pub(super) async fn integrations(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    // Non-admins see what is set up, not how (hosts, accounts, device lists).
    let admin = u.0.role.is_admin();
    let entries = s.integrations.entries();
    let mut out: Vec<Value> = s
        .integrations
        .list()
        .iter()
        .map(|i| {
            // Field label keys for the UI's options form (`properties.<p>.i18n`).
            let mut schema = i.config_schema();
            crate::flows::schema_i18n(i.domain(), &mut schema);
            let oauth = i.oauth2().map(|o| json!({ "console_url": o.console_url, "credentials": crate::integrations::oauth2::client(&s.hub, i.domain(), &o).is_some(), "device": o.device_authorize_url.is_some() }));
            let es: Vec<Value> = entries
                .iter()
                .filter(|e| e.domain == i.domain())
                .map(|e| {
                    let mut st = s.integrations.entry_status(e);
                    crate::api::redact_options(&mut st.entry.options, Some(&schema));
                    if !admin {
                        st.entry.options.clear();
                    }
                    let mut v = json!(st);
                    if oauth.is_some() {
                        v["link_state"] = json!(crate::integrations::oauth2::link_state(&s.hub, &e.entry_id));
                    }
                    v
                })
                .collect();
            json!({ "domain": i.domain(), "name": i.name(), "description": i.description(), "kind": "builtin", "config_schema": schema, "single_instance": i.single_instance(), "scannable": i.can_scan(), "config_flow": i.config_flow(), "flows": s.flows.capabilities(i.domain()), "configured": !es.is_empty(), "oauth2": oauth, "entries": es })
        })
        .collect();
    for mut p in plugin_list(&s) {
        if !admin {
            p.options.clear();
        }
        // SDK v2 multi-entry plugins list their config entries like built-ins.
        let es: Vec<Value> = if p.multi_entry {
            s.plugins
                .entries_of(&p.domain)
                .iter()
                .map(|e| {
                    let mut st = s.plugins.entry_status(e);
                    crate::api::redact_options(&mut st.entry.options, p.config_schema.as_ref());
                    if !admin {
                        st.entry.options.clear();
                    }
                    json!(st)
                })
                .collect()
        } else {
            vec![]
        };
        let domain = if p.multi_entry { p.domain.clone() } else { p.id.clone() };
        let flows = s.flows.capabilities(&domain);
        out.push(json!({ "domain": domain, "name": p.name, "description": p.description, "kind": "plugin", "config_schema": p.config_schema, "configured": true, "config_flow": p.multi_entry, "multi_entry": p.multi_entry, "flows": flows, "entries": es, "plugin": p }));
    }
    Json(json!(out))
}

/// Plugins, with secret options redacted (admins included: secrets are write-only).
pub(super) fn plugin_list(s: &AppState) -> Vec<crate::plugins::PluginInfo> {
    s.plugins.list().into_iter().map(redacted_plugin).collect()
}

pub(super) fn redacted_plugin(mut p: crate::plugins::PluginInfo) -> crate::plugins::PluginInfo {
    crate::api::redact_options(&mut p.options, p.config_schema.as_ref());
    p
}

#[derive(Deserialize)]
pub(super) struct EntryReq {
    title: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
    enabled: Option<bool>,
}

/// Integrations that run commands ([`crate::integrations::RUNS_CODE`]): owner only, with a
/// fresh step-up (at home too).
fn check_runs_code(s: &AppState, u: &crate::auth::User, req: &crate::api::ReqCtx, domain: &str) -> Result<(), axum::response::Response> {
    use axum::response::IntoResponse as _;
    if !crate::integrations::RUNS_CODE.contains(&domain) {
        return Ok(());
    }
    if u.role != crate::auth::Role::Owner {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("{domain} runs commands on the hub: owner only")).into_response());
    }
    if req.token.as_deref().is_none_or(|t| !s.auth.step_up_fresh(t)) {
        return Err(crate::api::step_up_challenge(s, u, "Commands on the hub".into()).into_response());
    }
    Ok(())
}

pub(super) async fn create_entry(
    State(s): State<AppState>,
    Admin(a): Admin,
    req: crate::api::ReqCtx,
    Path(domain): Path<String>,
    Json(r): Json<EntryReq>,
) -> Result<Json<Value>, axum::response::Response> {
    check_runs_code(&s, &a, &req, &domain)?;
    create_entry_inner(&s, domain, r).await.map_err(axum::response::IntoResponse::into_response)
}

async fn create_entry_inner(s: &AppState, domain: String, r: EntryReq) -> ApiResult<Json<Value>> {
    let title = r.title.filter(|t| !t.is_empty()).or_else(|| s.integrations.get(&domain).map(|i| i.name().to_owned())).unwrap_or_else(|| domain.clone());
    let e = s.integrations.create_entry(&domain, &title, r.options.unwrap_or_default()).await?;
    Ok(Json(json!(redacted_status(s, &e))))
}

pub(super) async fn update_entry(
    State(s): State<AppState>,
    Admin(a): Admin,
    req: crate::api::ReqCtx,
    Path(id): Path<String>,
    Json(r): Json<EntryReq>,
) -> Result<Json<Value>, axum::response::Response> {
    if let Some(e) = s.integrations.entries().into_iter().find(|e| e.entry_id == id) {
        check_runs_code(&s, &a, &req, &e.domain)?;
    }
    update_entry_inner(&s, id, r).await.map_err(axum::response::IntoResponse::into_response)
}

async fn update_entry_inner(s: &AppState, id: String, r: EntryReq) -> ApiResult<Json<Value>> {
    let options = match (r.options, s.integrations.entries().into_iter().find(|e| e.entry_id == id)) {
        (Some(mut o), Some(old)) => {
            let schema = s.integrations.get(&old.domain).map(|i| i.config_schema());
            crate::api::keep_secrets(&mut o, &old.options, schema.as_ref());
            Some(o)
        }
        (o, _) => o,
    };
    let e = s.integrations.update_entry(&id, r.title, options, r.enabled).await?;
    Ok(Json(json!(redacted_status(s, &e))))
}

/// Entry status with secret options redacted (create / update responses).
pub(super) fn redacted_status(s: &AppState, e: &crate::integrations::ConfigEntry) -> crate::integrations::EntryStatus {
    let mut st = s.integrations.entry_status(e);
    let schema = s.integrations.get(&e.domain).map(|i| i.config_schema());
    crate::api::redact_options(&mut st.entry.options, schema.as_ref());
    st
}

pub(super) async fn delete_entry(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.integrations.delete_entry(&id).await?;
    Ok(Json(json!({})))
}

/// mDNS scan (5 s) for ESPHome devices not yet set up as a config entry.
pub(super) async fn esphome_discover(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    let found = crate::integrations::esphome::discover(std::time::Duration::from_secs(5)).await?;
    let configured: Vec<String> = s
        .integrations
        .entries()
        .iter()
        .filter(|e| e.domain == "esphome")
        .filter_map(|e| e.options.get("host").and_then(Value::as_str).map(|h| h.trim().trim_end_matches('.').to_lowercase()))
        .collect();
    let fresh: Vec<_> = found
        .into_iter()
        .filter(|d| {
            let host = d.host.to_lowercase();
            let mdns_name = format!("{}.local", d.name.to_lowercase());
            !configured.iter().any(|c| *c == host || *c == mdns_name)
        })
        .collect();
    Ok(Json(json!(fresh)))
}

pub(super) async fn plugins(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let mut l = plugin_list(&s);
    if !u.0.role.is_admin() {
        l.iter_mut().for_each(|p| p.options.clear());
    }
    Json(json!(l))
}

#[derive(Deserialize)]
pub(super) struct InstallReq {
    source: String,
}

pub(super) async fn install_plugin(State(s): State<AppState>, _o: Owner, Json(r): Json<InstallReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(redacted_plugin(s.plugins.install(r.source.trim()).await?))))
}

pub(super) async fn remove_plugin(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.plugins.remove(&id).await?;
    Ok(Json(json!({})))
}

pub(super) async fn plugin_options(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(o): Json<Map<String, Value>>) -> ApiResult<Json<Value>> {
    s.plugins.set_options(&id, o).await?;
    Ok(Json(json!(s.plugins.info(&id).map(redacted_plugin))))
}

pub(super) async fn plugin_logs(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> Json<Value> {
    Json(json!(s.plugins.logs(&id)))
}

pub(super) async fn plugin_action(State(s): State<AppState>, _a: Admin, Path((id, action)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    if s.plugins.info(&id).is_none() {
        return Err(not_found("plugin"));
    }
    match action.as_str() {
        "start" => s.plugins.start_plugin(&id),
        "stop" => s.plugins.stop(&id).await?,
        "restart" => s.plugins.restart(&id).await?,
        "enable" => s.plugins.set_enabled(&id, true).await?,
        "disable" => s.plugins.set_enabled(&id, false).await?,
        _ => return Err(not_found("action")),
    }
    Ok(Json(json!(s.plugins.info(&id).map(redacted_plugin))))
}

// ------------------------------------------------------------------ plugin store

#[derive(Deserialize)]
pub(super) struct RefreshQ {
    #[serde(default)]
    refresh: Option<String>,
}

pub(super) async fn store_list(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RefreshQ>) -> Json<Value> {
    // Refreshing fetches every registry URL: admins only; others get the cached listing.
    if !u.0.role.is_admin() {
        let mut v = s.store.listing_cached();
        if let Some(o) = v.as_object_mut() {
            o.remove("errors");
        }
        return Json(v);
    }
    Json(s.store.listing(q.refresh.is_some_and(|r| r != "0" && r != "false")).await)
}

#[derive(Deserialize)]
pub(super) struct RegistriesReq {
    registries: Vec<String>,
}

pub(super) async fn store_set(State(s): State<AppState>, _o: Owner, Json(r): Json<RegistriesReq>) -> ApiResult<Json<Value>> {
    s.store.set_registries(r.registries)?;
    Ok(Json(s.store.listing(true).await))
}

#[derive(Deserialize)]
pub(super) struct StoreInstallReq {
    id: String,
    registry: Option<String>,
}

pub(super) async fn store_install(State(s): State<AppState>, _o: Owner, Json(r): Json<StoreInstallReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(redacted_plugin(s.store.install(&r.id, r.registry.as_deref()).await?))))
}
