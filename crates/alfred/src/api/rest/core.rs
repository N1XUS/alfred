use super::*;

// ------------------------------------------------------------------ core

pub(super) async fn get_config(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    let mut v = json!(s.hub.core_config());
    v["version"] = json!(s.hub.version);
    v["components"] = json!(s.integrations.entries().iter().map(|e| e.domain.clone()).collect::<std::collections::BTreeSet<_>>());
    v["ai_enabled"] = json!(s.ai.enabled());
    Json(v)
}

pub(super) async fn patch_config(State(s): State<AppState>, _a: Admin, Json(patch): Json<Map<String, Value>>) -> Result<Json<Value>, MsgApiError> {
    let old = s.hub.core_config();
    let mut cur = serde_json::to_value(&old).map_err(ApiError::from)?;
    for (k, v) in patch {
        if cur.get(&k).is_some() {
            cur[k] = v;
        }
    }
    let mut cfg: crate::core::CoreConfig = serde_json::from_value(cur).map_err(ApiError::from)?;
    cfg.language = crate::i18n::normalize_opt(cfg.language.as_deref()).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    cfg.languages = crate::i18n::normalize_list(&cfg.languages).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    check_time_zone(&cfg.time_zone)?;
    if !(crate::integrations::zone::MIN_RADIUS..=crate::integrations::zone::MAX_RADIUS).contains(&cfg.home_radius) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "home_radius out of range".into()).into());
    }
    // Moving the home (or confirming it explicitly) clears the "location not set" repair.
    if cfg.latitude != old.latitude || cfg.longitude != old.longitude {
        cfg.location_confirmed = true;
    }
    cfg.map_tiles.url = cfg.map_tiles.url.trim().to_owned();
    cfg.map_tiles.validate().map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
    cfg.geocoding.normalize().map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
    s.hub.set_core_config(cfg.clone())?;
    crate::integrations::zone::sync(&s.hub);
    Ok(Json(json!(cfg)))
}

pub(super) async fn states(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    Json(json!(s.hub.location_privacy.redact_all(&p, p.filter_states(s.hub.states.all()))))
}

pub(super) async fn get_state(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    let mut st = s.hub.states.get(&id).filter(|_| p.can_view(&id)).ok_or_else(|| not_found("entity"))?;
    s.hub.location_privacy.redact(&p, &mut st);
    Ok(Json(json!(st)))
}

#[derive(Deserialize)]
pub(super) struct SetStateReq {
    state: String,
    #[serde(default)]
    attributes: Map<String, Value>,
}

pub(super) async fn set_state(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>, Json(r): Json<SetStateReq>) -> ApiResult<Json<Value>> {
    if !crate::core::valid_entity_id(&id) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "invalid entity id".into()));
    }
    let st = s.hub.set_state(&id, &r.state, r.attributes, Context::user(a.id)).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "entity disabled".into()))?;
    Ok(Json(json!(st)))
}

pub(super) async fn delete_state(State(s): State<AppState>, Admin(a): Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.states.remove(&id, Context::user(a.id)) {
        return Err(not_found("entity"));
    }
    Ok(Json(json!({})))
}

pub(super) async fn services(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(json!(s.hub.describe_services()))
}

/// Service call: the permission gate (refusals logged), step-up for sensitive actions
/// from away (401 `step_up_required`), then the call; sensitive device actions are logged.
pub(super) async fn call_service(
    State(s): State<AppState>,
    u: CurrentUser,
    req: ReqCtx,
    Path((domain, service)): Path<(String, String)>,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, Response> {
    let mut data = body.map(|b| b.0).unwrap_or_default();
    let mut target: Target = match data.remove("target") {
        Some(t) => serde_json::from_value(t).map_err(|e| ApiError::from(e).into_response())?,
        None => Target::default(),
    };
    crate::core::hub::take_target(&mut target, &mut data);
    let who = s.principal(&u.0).with_remote(req.relay);
    let audited = crate::api::security::gate_call(&s, &who, &u.0, &req, "rest", &domain, &service, &target, &data).map_err(IntoResponse::into_response)?;
    // Scripts / scenes / automations it starts run their steps as this caller.
    let actor = crate::api::security::actor(&s, &who, &u.0, &req);
    let r = s.hub.call_service_by(Some(&actor), &domain, &service, target, data, ctx(&u)).await;
    let err = r.as_ref().err().map(|e| format!("{e:#}"));
    crate::api::security::audit_call(&s, &u.0, &req, "rest", &domain, &service, &audited, err.as_deref());
    let r = r.map_err(crate::api::security::run_failed)?;
    Ok(Json(json!(r)))
}

/// Admins only (users: `tag_scanned`), see [`crate::api::check_fire_allowed`].
pub(super) async fn fire_event(
    State(s): State<AppState>,
    u: CurrentUser,
    req: crate::api::ReqCtx,
    Path(et): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    crate::api::check_fire_allowed(&u.0, &et)?;
    s.hub.bus.fire(crate::api::api_event(&s, &u.0, &req, et, body.map(|b| b.0).unwrap_or(json!({}))));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub(super) struct RangeQ {
    entity_id: Option<String>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
}

/// History / logbook / statistics look-back per role (Settings › Security; restricted
/// users and guests 24 h by default, members unlimited unless set, admins never limited).
pub(super) fn clamp_start(s: &AppState, u: &crate::auth::User, start: DateTime<Utc>) -> DateTime<Utc> {
    match s.auth.history_window(u.role) {
        Some(w) => start.max(Utc::now() - w),
        None => start,
    }
}

pub(super) async fn history(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RangeQ>) -> ApiResult<Json<Value>> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = clamp_start(&s, &u.0, q.start.unwrap_or(end - chrono::Duration::hours(24)));
    let p = s.principal(&u.0);
    // Entities the caller can't see are left out (as if they had no history).
    let ids: Vec<String> = q.entity_id.unwrap_or_default().split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).take(50).collect();
    if ids.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "entity_id required".into()));
    }
    let ids: Vec<String> = ids.into_iter().filter(|id| p.can_view(id)).collect();
    // Coordinates of someone who keeps them private are stripped (docs/mobile-api.md).
    let hidden: std::collections::HashSet<String> = ids.iter().filter(|id| !s.hub.location_privacy.allowed(Some(&p), id)).cloned().collect();
    let storage = s.hub.storage.clone();
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<Map<String, Value>> {
        let mut m = Map::new();
        for id in ids {
            let mut points = storage.history(&id, start, end, 20_000)?;
            if hidden.contains(&id) {
                for pt in &mut points {
                    crate::core::privacy::strip(&mut pt.attributes);
                }
            }
            m.insert(id.clone(), json!(points));
        }
        Ok(m)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(Value::Object(out)))
}

/// Logbook: non-admins see entries of entities they can view (hub messages without an
/// entity are admin-only) and who acted only when it was themselves.
pub(super) async fn logbook(State(s): State<AppState>, u: CurrentUser, Query(q): Query<RangeQ>) -> ApiResult<Json<Value>> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = clamp_start(&s, &u.0, q.start.unwrap_or(end - chrono::Duration::hours(24)));
    let p = s.principal(&u.0);
    let entity = q.entity_id.filter(|e| !e.is_empty());
    // redb reads block: keep them off the async workers.
    let read = |limit: usize| {
        let (hub, entity) = (s.hub.clone(), entity.clone());
        async move {
            tokio::task::spawn_blocking(move || hub.storage.logbook(start, end, entity.as_deref(), limit))
                .await
                .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
    };
    if p.is_admin() {
        return Ok(Json(json!(read(1000).await??)));
    }
    if entity.as_deref().is_some_and(|e| !p.can_view(e)) {
        return Ok(Json(json!([])));
    }
    let mut out = read(3000).await??;
    out.retain(|e| e.entity_id.as_deref().is_some_and(|id| p.can_view(id)));
    out.truncate(1000);
    for e in &mut out {
        if e.context_user_id.as_deref() != Some(u.0.id.as_str()) {
            e.context_user_id = None;
        }
    }
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
pub(super) struct TemplateReq {
    template: String,
    #[serde(default)]
    variables: Map<String, Value>,
}

/// Errors with a source position add `line` / `start` / `end` (byte offsets) to the error body.
pub(super) async fn render_template(State(s): State<AppState>, u: CurrentUser, Json(r): Json<TemplateReq>) -> Response {
    match crate::template::render_untrusted(&s.hub, r.template, r.variables, Some(s.principal(&u.0))).await {
        Ok(out) => Json(json!({ "result": out })).into_response(),
        Err(e) => match e.downcast_ref::<crate::template::TemplateError>() {
            Some(te) => {
                let mut body = json!({ "error": "invalid", "message": te.message });
                if let (Some(b), Value::Object(pos)) = (body.as_object_mut(), te.position()) {
                    b.extend(pos);
                }
                if let (Some(b), Some(i)) = (body.as_object_mut(), te.i18n()) {
                    b.insert("i18n".into(), i);
                }
                let status = match te.msg.as_ref().map(|m| m.key) {
                    Some("template.limit.busy") => StatusCode::TOO_MANY_REQUESTS,
                    _ => crate::api::status_of(&e, &te.message),
                };
                (status, Json(body)).into_response()
            }
            None => ApiError::from(e).into_response(),
        },
    }
}

/// The template reference (functions, filters, tests, globals) for editor completion / hints.
pub(super) async fn template_help(_u: CurrentUser) -> Json<Value> {
    Json(crate::template::help::reference())
}

// ------------------------------------------------------------------ statistics & energy

#[derive(Deserialize)]
pub(super) struct StatsQ {
    entity_id: Option<String>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    period: Option<String>,
}

pub(super) fn stats_window(q: &StatsQ, default_days: i64) -> ApiResult<(DateTime<Utc>, DateTime<Utc>, crate::core::statistics::Period)> {
    let end = q.end.unwrap_or_else(Utc::now);
    let start = q.start.unwrap_or(end - chrono::Duration::days(default_days));
    if start >= end {
        return Err(ApiError(StatusCode::BAD_REQUEST, "start must be before end".into()));
    }
    let period = crate::core::statistics::Period::parse(q.period.as_deref().unwrap_or("hour"))
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, format!("period must be {}", crate::core::statistics::PERIODS)))?;
    Ok((start, end, period))
}

pub(super) async fn statistics(State(s): State<AppState>, u: CurrentUser, Query(q): Query<StatsQ>) -> ApiResult<Json<Value>> {
    let ids: Vec<String> = q.entity_id.as_deref().unwrap_or("").split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned).take(50).collect();
    if ids.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "entity_id is required".into()));
    }
    let p = s.principal(&u.0);
    let ids: Vec<String> = ids.into_iter().filter(|id| p.can_view(id)).collect();
    if ids.is_empty() {
        return Ok(Json(json!({})));
    }
    let (start, end, period) = stats_window(&q, 7)?;
    let start = clamp_start(&s, &u.0, start);
    let hub = s.hub.clone();
    let out = tokio::task::spawn_blocking(move || crate::core::statistics::query(&hub, &ids, start, end, period))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(Value::Object(out)))
}

pub(super) async fn statistics_meta(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut m = crate::core::statistics::meta(&s.hub);
    m.retain(|x| p.can_view(&x.entity_id));
    Json(json!(m))
}

/// Whole-home summaries (energy): owner, admins and members with the full scope.
pub(super) fn require_whole_home(s: &AppState, u: &crate::auth::User) -> ApiResult<()> {
    if !s.principal(u).all_scope() {
        return Err(ApiError(StatusCode::FORBIDDEN, "needs access to the whole home".into()));
    }
    Ok(())
}

pub(super) async fn energy_config(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    require_whole_home(&s, &u.0)?;
    Ok(Json(json!(crate::energy::config(&s.hub))))
}

pub(super) async fn put_energy_config(State(s): State<AppState>, _a: Admin, Json(c): Json<crate::energy::EnergyConfig>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(crate::energy::set_config(&s.hub, c)?)))
}

pub(super) async fn energy_summary(State(s): State<AppState>, u: CurrentUser, Query(q): Query<StatsQ>) -> ApiResult<Json<Value>> {
    require_whole_home(&s, &u.0)?;
    let (start, end, period) = stats_window(&q, 1)?;
    let hub = s.hub.clone();
    let out = tokio::task::spawn_blocking(move || crate::energy::summary(&hub, start, end, period))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(out))
}
