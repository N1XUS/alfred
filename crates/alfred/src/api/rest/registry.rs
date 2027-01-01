use super::*;
use crate::auth::perm::{opener_device_into_area, opener_into_area};
use axum::response::{IntoResponse, Response};

// ------------------------------------------------------------------ registry

/// Areas: non-admins get the areas holding at least one entity they can see.
pub(super) async fn areas(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut areas = s.hub.registry.areas();
    if !p.is_admin() {
        let visible: std::collections::HashSet<String> =
            s.hub.registry.entities().iter().filter(|e| p.can_view(&e.entity_id)).filter_map(|e| s.hub.registry.entity_area(&e.entity_id)).collect();
        areas.retain(|a| visible.contains(&a.id) || u.0.scope.areas.contains(&a.id));
    }
    Json(json!(areas))
}

#[derive(Deserialize)]
pub(super) struct AreaReq {
    name: Option<String>,
    icon: Option<String>,
    floor: Option<String>,
}

pub(super) async fn create_area(State(s): State<AppState>, _a: Admin, Json(r): Json<AreaReq>) -> ApiResult<Json<Value>> {
    let name = r.name.filter(|n| !n.trim().is_empty()).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "name required".into()))?;
    Ok(Json(json!(s.hub.registry.create_area(&name, r.icon, r.floor))))
}

pub(super) async fn patch_area(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<AreaReq>) -> ApiResult<Json<Value>> {
    let a = s
        .hub
        .registry
        .update_area(&id, |a| {
            if let Some(n) = r.name {
                a.name = n;
            }
            if r.icon.is_some() {
                a.icon = r.icon;
            }
            if r.floor.is_some() {
                a.floor = r.floor;
            }
        })
        .ok_or_else(|| not_found("area"))?;
    Ok(Json(json!(a)))
}

pub(super) async fn delete_area(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.hub.registry.delete_area(&id) {
        return Err(not_found("area"));
    }
    Ok(Json(json!({})))
}

/// A device is visible when one of its entities is.
pub(super) fn device_visible(s: &AppState, p: &crate::auth::Principal, device_id: &str) -> bool {
    p.is_admin() || s.hub.registry.entities_of_device(device_id).iter().any(|e| p.can_view(e))
}

pub(super) async fn devices(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    let mut d = s.hub.registry.devices();
    d.retain(|d| device_visible(&s, &p, &d.id));
    Json(json!(d))
}

/// Device page: entities, automations/scripts/scenes using it, last 24 h of activity.
pub(super) async fn device_related(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = s.principal(&u.0);
    if !device_visible(&s, &p, &id) {
        return Err(not_found("device"));
    }
    let (hub, engine) = (s.hub.clone(), s.engine.clone());
    let out = tokio::task::spawn_blocking(move || crate::automation::related::device_overview(&hub, &engine, &id, &|e| p.can_view(e), 24))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    out.map(Json).ok_or_else(|| not_found("device"))
}

/// What a device offers for automations (triggers, conditions, actions).
pub(super) async fn device_automations(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !device_visible(&s, &s.principal(&u.0), &id) {
        return Err(not_found("device"));
    }
    crate::automation::device::catalog(&s.hub, &id).map(Json).ok_or_else(|| not_found("device"))
}

#[derive(Deserialize)]
pub(super) struct DevicePatch {
    name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    area_id: Option<Option<String>>,
}

/// Distinguish absent (None) from explicit null (Some(None)).
pub(super) fn double_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

pub(super) async fn patch_device(
    State(s): State<AppState>,
    Admin(a): Admin,
    req: crate::api::ReqCtx,
    Path(id): Path<String>,
    Json(r): Json<DevicePatch>,
) -> Result<Json<Value>, Response> {
    let area = r.area_id.clone();
    crate::api::saving_gate(&s, &a, &req, |_| opener_device_into_area(&s.hub, &id, area?.as_deref()))?;
    patch_device_inner(&s, id, r).map_err(IntoResponse::into_response)
}

fn patch_device_inner(s: &AppState, id: String, r: DevicePatch) -> ApiResult<Json<Value>> {
    let d = s
        .hub
        .registry
        .update_device(&id, |d| {
            if let Some(n) = r.name {
                d.rename(n);
            }
            if let Some(a) = r.area_id {
                d.area_id = a.filter(|x| !x.is_empty());
            }
        })
        .ok_or_else(|| not_found("device"))?;
    Ok(Json(json!(d)))
}

pub(super) async fn entities(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    // Registry entries plus live states without a registry entry.
    let mut map: std::collections::BTreeMap<String, crate::core::registry::EntityEntry> =
        s.hub.registry.entities().into_iter().map(|e| (e.entity_id.clone(), e)).collect();
    for id in s.hub.states.entity_ids() {
        map.entry(id.clone()).or_insert_with(|| crate::core::registry::EntityEntry { entity_id: id, platform: "api".into(), ..Default::default() });
    }
    Json(json!(map.into_values().filter(|e| p.can_view(&e.entity_id)).collect::<Vec<_>>()))
}

pub(super) async fn get_entity(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !s.principal(&u.0).can_view(&id) {
        return Err(not_found("entity"));
    }
    match s.hub.registry.entity(&id) {
        Some(e) => Ok(Json(json!(e))),
        None if s.hub.states.get(&id).is_some() => {
            Ok(Json(json!(crate::core::registry::EntityEntry { entity_id: id, platform: "api".into(), ..Default::default() })))
        }
        None => Err(not_found("entity")),
    }
}

#[derive(Deserialize)]
pub(super) struct EntityPatch {
    #[serde(default, deserialize_with = "double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    icon: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    area_id: Option<Option<String>>,
    hidden: Option<bool>,
    disabled: Option<bool>,
    aliases: Option<Vec<String>>,
    /// Namespaced options patch (`{"ui": {...}}`; `null` removes a namespace).
    options: Option<Map<String, Value>>,
}

pub(super) async fn patch_entity(
    State(s): State<AppState>,
    Admin(a): Admin,
    req: crate::api::ReqCtx,
    Path(id): Path<String>,
    Json(r): Json<EntityPatch>,
) -> Result<Json<Value>, Response> {
    let area = r.area_id.clone();
    crate::api::saving_gate(&s, &a, &req, |_| opener_into_area(&s.hub, &id, area?.as_deref()))?;
    patch_entity_inner(&s, id, r).map_err(IntoResponse::into_response)
}

fn patch_entity_inner(s: &AppState, id: String, r: EntityPatch) -> ApiResult<Json<Value>> {
    if s.hub.registry.entity(&id).is_none() && s.hub.states.get(&id).is_none() {
        return Err(not_found("entity"));
    }
    let options = match r.options {
        Some(p) => {
            let cur = s.hub.registry.entity(&id).map(|e| e.options).unwrap_or_default();
            Some(crate::core::registry::merge_entity_options(&cur, p).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?)
        }
        None => None,
    };
    let e = s
        .hub
        .registry
        .update_entity(&id, |e| {
            if let Some(o) = options {
                e.options = o;
            }
            if let Some(n) = r.name {
                e.name = n.filter(|x| !x.is_empty());
            }
            if let Some(i) = r.icon {
                e.icon = i.filter(|x| !x.is_empty());
            }
            if let Some(a) = r.area_id {
                e.area_id = a.filter(|x| !x.is_empty());
            }
            if let Some(h) = r.hidden {
                e.hidden = h;
            }
            if let Some(d) = r.disabled {
                e.disabled = d;
            }
            if let Some(a) = r.aliases {
                e.aliases = a.into_iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect();
            }
        })
        .ok_or_else(|| not_found("entity"))?;
    s.hub.refresh_entity(&id);
    Ok(Json(json!(e)))
}

pub(super) async fn dashboards(State(s): State<AppState>, u: CurrentUser) -> ApiResult<Json<Value>> {
    let mut list: Vec<Value> = s.hub.storage.scan::<Value>("dashboards/")?.into_iter().map(|(_, v)| v).collect();
    let p = s.principal(&u.0);
    if !p.is_admin() {
        list.iter_mut().for_each(|d| crate::core::dashboards::for_viewer(d, &|e| p.can_view(e)));
    }
    Ok(Json(json!(list)))
}

pub(super) async fn put_dashboard(
    State(s): State<AppState>,
    _a: Admin,
    Path(id): Path<String>,
    Json(mut d): Json<Value>,
) -> Result<Json<Value>, crate::api::MsgApiError> {
    crate::core::dashboards::validate(&d)?;
    d["id"] = json!(id);
    s.hub.storage.set(&format!("dashboards/{id}"), &d)?;
    Ok(Json(d))
}

/// Raw config editor (docs/dashboards.md): the stored dashboard as YAML.
pub(super) async fn raw_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let d: Value = s.hub.storage.get(&format!("dashboards/{id}"))?.ok_or_else(|| not_found("dashboard"))?;
    Ok(Json(json!({ "id": id, "yaml": crate::core::dashboards::to_yaml(&d) })))
}

#[derive(Deserialize)]
pub(super) struct RawDashboard {
    yaml: String,
}

/// Save a raw (YAML / JSON) config. Errors: `{error, message, i18n?, path?, line?, column?}` (`path` = the bad value,
/// e.g. `views[1].sections[0].cards[2]`; `line` / `column` for YAML syntax errors).
pub(super) async fn put_raw_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>, Json(r): Json<RawDashboard>) -> Response {
    use crate::core::dashboards as dash;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return ApiError(StatusCode::BAD_REQUEST, "dashboard id: letters, digits, _ and - only".into()).into_response();
    }
    let key = format!("dashboards/{id}");
    let before: Option<Value> = match s.hub.storage.get(&key) {
        Ok(b) => b,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let d = match dash::from_raw(&id, &r.yaml, before.as_ref()) {
        Ok(d) => d,
        Err(e) => {
            let mut body = json!({ "error": "invalid", "message": format!("{e:#}") });
            if let Some(m) = crate::i18n::msg_of(&e) {
                body["i18n"] = crate::i18n::fields(&[("message", m)]);
            }
            if let Some(p) = dash::error_path(&e) {
                body["path"] = json!(p);
            }
            if let Some(y) = e.downcast_ref::<dash::YamlError>() {
                body["line"] = json!(y.line);
                body["column"] = json!(y.column);
            }
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    };
    if let Err(e) = s.hub.storage.set(&key, &d) {
        return ApiError::from(e).into_response();
    }
    Json(d).into_response()
}

pub(super) async fn delete_dashboard(State(s): State<AppState>, _a: Admin, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    s.hub.storage.delete(&format!("dashboards/{id}"))?;
    Ok(Json(json!({})))
}
