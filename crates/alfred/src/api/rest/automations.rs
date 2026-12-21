use super::*;

// ------------------------------------------------------------------ automations

pub(super) fn automation_eid(id: &str) -> String {
    format!("automation.{}", crate::core::slugify(id))
}

pub(super) async fn list_automations(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.list();
    l.retain(|a| p.can_view(&automation_eid(&a.id)));
    if p.is_admin() {
        return Json(json!(l));
    }
    Json(Value::Array(l.iter().map(|a| crate::automation::redact::config_for_viewer(json!(a))).collect()))
}

/// From away without a fresh step-up, saving steps that unlock, disarm or open an entry
/// is refused like running them (a later trigger would run them with nobody there).
fn saving_step_up(s: &AppState, u: &crate::auth::User, req: &crate::api::ReqCtx, actions: &[Value]) -> Result<(), Response> {
    if !crate::api::security::needs_step_up(s, req.relay, req.token.as_deref()) {
        return Ok(());
    }
    match s.engine.first_step_up(actions) {
        Some(action) => Err(crate::api::step_up_challenge(s, u, action).into_response()),
        None => Ok(()),
    }
}

fn automation_steps(s: &AppState, a: &Automation) -> Vec<Value> {
    s.engine.resolve(a).map(|r| r.actions).unwrap_or_else(|_| a.actions.clone())
}

fn script_steps(s: &AppState, sc: &Script) -> Vec<Value> {
    s.engine.resolve_script(sc).map(|r| r.sequence).unwrap_or_else(|_| sc.sequence.clone())
}

pub(super) async fn create_automation(
    State(s): State<AppState>,
    Admin(u): Admin,
    req: crate::api::ReqCtx,
    Json(a): Json<Automation>,
) -> Result<Json<Value>, Response> {
    saving_step_up(&s, &u, &req, &automation_steps(&s, &a))?;
    crate::automation::check::saving(&s.engine, &a).map_err(|e| ApiError::from(e).into_response())?;
    Ok(Json(json!(s.engine.save(a).map_err(|e| ApiError::from(e).into_response())?)))
}

pub(super) async fn get_automation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    let a = s.engine.get(&id).filter(|_| p.can_view(&automation_eid(&id))).ok_or_else(|| not_found("automation"))?;
    Ok(Json(if p.is_admin() { json!(a) } else { crate::automation::redact::config_for_viewer(json!(a)) }))
}

pub(super) async fn put_automation(
    State(s): State<AppState>,
    Admin(u): Admin,
    req: crate::api::ReqCtx,
    Path(id): Path<String>,
    Json(mut a): Json<Automation>,
) -> Result<Json<Value>, Response> {
    a.id = id;
    saving_step_up(&s, &u, &req, &automation_steps(&s, &a))?;
    crate::automation::check::saving(&s.engine, &a).map_err(|e| ApiError::from(e).into_response())?;
    Ok(Json(json!(s.engine.save(a).map_err(|e| ApiError::from(e).into_response())?)))
}

pub(super) async fn delete_automation(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.engine.delete(&id)? {
        return Err(not_found("automation"));
    }
    Ok(Json(json!({})))
}

/// Manual trigger: needs `control` on the automation entity; its actions then run as
/// the caller (each step authorized as them; trigger-fired runs act as the hub).
pub(super) async fn trigger_automation(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Path(id): Path<String>) -> Result<Json<Value>, Response> {
    let p = s.principal(&u.0);
    let eid = automation_eid(&id);
    if s.engine.get(&id).is_none() || !p.can_view(&eid) {
        return Err(not_found("automation").into_response());
    }
    if !p.can_control(&s.hub, &eid, "trigger") {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("not allowed to run {eid}")).into_response());
    }
    let actor = crate::api::security::actor(&s, &p, &u.0, &req);
    s.engine.trigger_by(&id, json!({ "platform": null, "description": "manual" }), ctx(&u), true, Some(actor)).map_err(crate::api::security::run_failed)?;
    Ok(Json(json!({})))
}

pub(super) async fn automation_traces(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> Json<Value> {
    let p = s.principal(&u.0);
    if !p.can_view(&automation_eid(&id)) {
        return Json(json!([]));
    }
    let traces = s.engine.traces(&id);
    if p.is_admin() {
        return Json(json!(traces));
    }
    Json(Value::Array(traces.iter().map(|t| crate::automation::redact::trace_for_viewer(json!(t), |e| p.can_view(e))).collect()))
}

pub(super) async fn list_scripts(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.scripts();
    l.retain(|x| p.can_view(&format!("script.{}", x.id)));
    if p.is_admin() {
        return Json(json!(l));
    }
    Json(Value::Array(l.iter().map(|x| crate::automation::redact::config_for_viewer(json!(x))).collect()))
}

pub(super) async fn save_script(State(s): State<AppState>, Admin(u): Admin, req: crate::api::ReqCtx, Json(sc): Json<Script>) -> Result<Json<Value>, Response> {
    saving_step_up(&s, &u, &req, &script_steps(&s, &sc))?;
    crate::automation::check::saving_script(&s.engine, &sc).map_err(|e| ApiError::from(e).into_response())?;
    Ok(Json(json!(s.engine.save_script(sc).map_err(|e| ApiError::from(e).into_response())?)))
}

pub(super) async fn put_script(
    State(s): State<AppState>,
    Admin(u): Admin,
    req: crate::api::ReqCtx,
    Path(id): Path<String>,
    Json(mut sc): Json<Script>,
) -> Result<Json<Value>, Response> {
    sc.id = id;
    saving_step_up(&s, &u, &req, &script_steps(&s, &sc))?;
    crate::automation::check::saving_script(&s.engine, &sc).map_err(|e| ApiError::from(e).into_response())?;
    Ok(Json(json!(s.engine.save_script(sc).map_err(|e| ApiError::from(e).into_response())?)))
}

pub(super) async fn delete_script(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.engine.delete_script(&id)?;
    Ok(Json(json!({})))
}

/// Run a script: the caller needs `control` on `script.<id>` (and on entities named in
/// its fields); its steps then run with the hub's rights.
/// Runs as the caller: every step is authorized as them (403 at a refused step, 401
/// `step_up_required` from away for unlocking / disarming / opening an entry).
pub(super) async fn run_script(
    State(s): State<AppState>,
    u: CurrentUser,
    req: ReqCtx,
    Path(id): Path<String>,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, Response> {
    let vars = body.map(|b| b.0).unwrap_or_default();
    let eid = format!("script.{}", id.trim_start_matches("script."));
    let p = s.principal(&u.0);
    p.check_call(&s.hub, "script", "turn_on", &Target::entities([eid]), &vars).map_err(|d| ApiError(StatusCode::FORBIDDEN, d.0).into_response())?;
    let actor = crate::api::security::actor(&s, &p, &u.0, &req);
    let r = s.engine.run_script_by(&id, vars, ctx(&u), true, Some(actor)).await.map_err(crate::api::security::run_failed)?;
    Ok(Json(json!({ "response": r })))
}

pub(super) async fn list_scenes(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut l = s.engine.scenes();
    l.retain(|x| p.can_view(&format!("scene.{}", x.id)));
    Json(json!(l))
}

pub(super) async fn save_scene(State(s): State<AppState>, _a: Admin, Json(sc): Json<Scene>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.engine.save_scene(sc)?)))
}

pub(super) async fn put_scene(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(mut sc): Json<Scene>) -> ApiResult<Json<Value>> {
    sc.id = id;
    Ok(Json(json!(s.engine.save_scene(sc)?)))
}

pub(super) async fn delete_scene(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.engine.delete_scene(&id)?;
    Ok(Json(json!({})))
}
