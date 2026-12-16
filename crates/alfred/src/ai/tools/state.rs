//! Read tools (states, history, logbook, statistics, search) and control tools
//! (call_service, run_script, activate_scene).

use super::{obj_arg, str_arg, Grant, Toolbox};
use crate::core::{value_to_list, Hub, Target};
use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const NAMES: &[&str] = &[
    "get_entities",
    "get_state",
    "get_device",
    "device_automations",
    "get_history",
    "get_logbook",
    "get_statistics",
    "search",
    "list_updates",
    "list_areas",
    "list_services",
    "list_automations",
    "get_automation",
    "render_template",
    "list_scripts",
    "list_scenes",
    "call_service",
    "run_script",
    "activate_scene",
];

pub fn handles(name: &str) -> bool {
    NAMES.contains(&name)
}

/// The target and data of a `call_service`-shaped argument object (ids in `data`
/// merged into the target), exactly as [`call_service`] runs it.
pub fn call_target(args: &Value) -> (Target, Map<String, Value>) {
    let mut target = Target {
        entity_id: value_to_list(args.get("entity_id").unwrap_or(&Value::Null)),
        area_id: value_to_list(args.get("area_id").unwrap_or(&Value::Null)),
        device_id: value_to_list(args.get("device_id").unwrap_or(&Value::Null)),
    };
    let mut data = obj_arg(args, "data");
    crate::core::hub::take_target(&mut target, &mut data);
    (target, data)
}

fn hours(args: &Value, default: f64, max: f64) -> chrono::Duration {
    let h = args.get("hours").and_then(Value::as_f64).unwrap_or(default).clamp(0.05, max);
    chrono::Duration::minutes((h * 60.0) as i64)
}

fn entity_row(hub: &Hub, st: &crate::core::State) -> Value {
    json!({
        "entity_id": st.entity_id,
        "name": st.name(),
        "state": st.state,
        "unit": st.attributes.get("unit_of_measurement"),
        "area": hub.registry.entity_area(&st.entity_id),
    })
}

fn check_visible(t: &Toolbox, grant: &Grant, id: &str) -> Result<()> {
    if !grant.allows(&t.hub, id) {
        bail!("entity not found");
    }
    Ok(())
}

pub async fn run(t: &Arc<Toolbox>, grant: &Grant, name: &str, args: &Value) -> Result<Value> {
    let hub = &t.hub;
    let s = |k: &str| str_arg(args, k);
    match name {
        "get_entities" => {
            let (domain, area, q, state) = (s("domain"), s("area"), s("query").map(|q| q.to_lowercase()), s("state"));
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200).min(500) as usize;
            let all = hub.states.all();
            let matched: Vec<&crate::core::State> = all
                .iter()
                .filter(|st| grant.allows(hub, &st.entity_id))
                .filter(|st| domain.as_deref().is_none_or(|d| st.domain() == d))
                .filter(|st| area.as_deref().is_none_or(|a| hub.registry.entity_area(&st.entity_id).as_deref() == Some(a)))
                .filter(|st| state.as_deref().is_none_or(|x| st.state == x))
                .filter(|st| {
                    q.as_deref().is_none_or(|q| {
                        st.entity_id.contains(q)
                            || st.name().to_lowercase().contains(q)
                            || hub.registry.entity(&st.entity_id).is_some_and(|e| e.aliases.iter().any(|a| a.to_lowercase().contains(q)))
                    })
                })
                .collect();
            let rows: Vec<Value> = matched.iter().take(limit).map(|st| entity_row(hub, st)).collect();
            Ok(json!({ "entities": rows, "total": matched.len(), "truncated": matched.len() > limit }))
        }
        "get_state" => {
            let id = s("entity_id").unwrap_or_default();
            check_visible(t, grant, &id)?;
            let mut st = hub.states.get(&id).ok_or_else(|| anyhow!("entity not found"))?;
            if let Some(p) = &grant.who {
                hub.location_privacy.redact(p, &mut st);
            }
            let mut v = serde_json::to_value(&st)?;
            // Camera / image access tokens are credentials: never sent to a model provider.
            if let Some(a) = v.get_mut("attributes").and_then(Value::as_object_mut) {
                a.remove("access_token");
                if a.get("entity_picture").and_then(Value::as_str).is_some_and(|p| p.contains("token=")) {
                    a.remove("entity_picture");
                }
            }
            v["area"] = json!(hub.registry.entity_area(&id));
            v["labels"] = json!(super::labels::entity_labels(hub, &id));
            v["device_id"] = json!(hub.registry.entity(&id).and_then(|e| e.device_id));
            Ok(v)
        }
        "device_automations" => {
            let id = s("device_id").unwrap_or_default();
            let mut v = crate::automation::device::catalog(hub, &id).ok_or_else(|| anyhow!("device not found"))?;
            if grant.narrowed() {
                // Only steps on entities this user may see (no entity-less ones).
                for k in ["triggers", "conditions", "actions"] {
                    if let Some(a) = v[k].as_array_mut() {
                        a.retain(|e| e["entity_id"].as_str().is_some_and(|eid| grant.allows(hub, eid)));
                    }
                }
                if ["triggers", "conditions", "actions"].iter().all(|k| v[*k].as_array().is_none_or(Vec::is_empty)) {
                    bail!("device not found");
                }
            }
            Ok(v)
        }
        "get_device" => {
            let id = s("device_id").unwrap_or_default();
            let (hub2, engine) = (hub.clone(), t.engine.clone());
            let g = grant.clone();
            let restricted = grant.narrowed();
            let v = tokio::task::spawn_blocking(move || {
                let h = hub2.clone();
                crate::automation::related::device_overview(&hub2, &engine, &id, &move |e| g.allows(&h, e), 24)
            })
            .await?
            .ok_or_else(|| anyhow!("device not found"))?;
            if restricted && v["entities"].as_array().is_none_or(Vec::is_empty) {
                bail!("device not found");
            }
            Ok(v)
        }
        "get_history" => {
            let id = s("entity_id").unwrap_or_default();
            check_visible(t, grant, &id)?;
            let start = Utc::now() - hours(args, 24.0, 720.0);
            let points = args.get("points").and_then(Value::as_u64).unwrap_or(60).clamp(2, 500) as usize;
            let st = hub.storage.clone();
            let id2 = id.clone();
            let pts = tokio::task::spawn_blocking(move || st.history(&id2, start, Utc::now(), 100_000)).await??;
            let step = pts.len().div_ceil(points).max(1);
            let numeric = pts.iter().all(|p| p.state.parse::<f64>().is_ok() || p.state == "unavailable" || p.state == "unknown");
            let out: Vec<Value> = if numeric && step > 1 {
                // Bucket mean/min/max for numeric series.
                pts.chunks(step)
                    .map(|c| {
                        let vals: Vec<f64> = c.iter().filter_map(|p| p.state.parse().ok()).collect();
                        let mean = if vals.is_empty() { None } else { Some((vals.iter().sum::<f64>() / vals.len() as f64 * 100.0).round() / 100.0) };
                        json!({ "t": c[0].last_changed, "mean": mean, "min": vals.iter().cloned().reduce(f64::min), "max": vals.iter().cloned().reduce(f64::max) })
                    })
                    .collect()
            } else {
                pts.iter().step_by(step).map(|p| json!({ "t": p.last_changed, "state": p.state })).collect()
            };
            Ok(json!({ "entity_id": id, "points": out, "total_changes": pts.len(), "downsampled": step > 1 }))
        }
        "get_logbook" => {
            let start = Utc::now() - hours(args, 6.0, 24.0 * 7.0);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100).min(500) as usize;
            let ent = s("entity_id");
            if let Some(e) = &ent {
                check_visible(t, grant, e)?;
            }
            let e = hub.storage.logbook(start, Utc::now(), ent.as_deref(), limit * 2)?;
            let rows: Vec<Value> = e
                .iter()
                .filter(|x| x.entity_id.as_deref().is_none_or(|id| grant.allows(hub, id)))
                .filter(|x| !grant.narrowed() || x.entity_id.is_some())
                .take(limit)
                .map(|x| {
                    // Who acted: admins see everyone, others only themselves.
                    let uid = x.context_user_id.as_ref().filter(|u| !grant.who.as_ref().is_some_and(|p| !p.is_admin() && p.user_id.as_ref() != Some(*u)));
                    json!({ "when": x.when, "entity_id": x.entity_id, "name": x.name, "message": x.message, "user_id": uid })
                })
                .collect();
            Ok(json!({ "entries": rows }))
        }
        "get_statistics" => {
            let ids: Vec<String> = value_to_list(args.get("entity_id").unwrap_or(&Value::Null)).into_iter().take(20).collect();
            if ids.is_empty() {
                bail!("entity_id required");
            }
            for id in &ids {
                check_visible(t, grant, id)?;
            }
            let period = crate::core::statistics::Period::parse(s("period").as_deref().unwrap_or("hour"))
                .ok_or_else(|| anyhow!("period must be {}", crate::core::statistics::PERIODS))?;
            let days = args.get("days").and_then(Value::as_f64).unwrap_or(7.0).clamp(0.1, 400.0);
            let end = Utc::now();
            let start = end - chrono::Duration::minutes((days * 1440.0) as i64);
            let hub2 = hub.clone();
            let out = tokio::task::spawn_blocking(move || crate::core::statistics::query(&hub2, &ids, start, end, period)).await??;
            Ok(Value::Object(out))
        }
        "search" => {
            let q = s("query").unwrap_or_default().to_lowercase();
            if q.is_empty() {
                bail!("query required");
            }
            let kinds: Vec<String> = args.get("kinds").map(value_to_list).unwrap_or_default();
            let want = |k: &str| kinds.is_empty() || kinds.iter().any(|x| x == k);
            let hit = |x: &str| x.to_lowercase().contains(&q);
            let mut out = Map::new();
            if want("entity") {
                let v: Vec<Value> = hub
                    .states
                    .all()
                    .iter()
                    .filter(|st| grant.allows(hub, &st.entity_id))
                    .filter(|st| hit(&st.entity_id) || hit(&st.name()))
                    .take(50)
                    .map(|st| entity_row(hub, st))
                    .collect();
                out.insert("entities".into(), json!(v));
            }
            if !grant.narrowed() {
                if want("device") {
                    let v: Vec<Value> = hub.registry.devices().into_iter().filter(|d| hit(&d.name) || d.model.as_deref().is_some_and(hit) || d.manufacturer.as_deref().is_some_and(hit)).take(30).map(|d| json!({ "id": d.id, "name": d.name, "model": d.model, "manufacturer": d.manufacturer, "area_id": d.area_id, "entities": hub.registry.entities_of_device(&d.id) })).collect();
                    out.insert("devices".into(), json!(v));
                }
                if want("area") {
                    out.insert("areas".into(), json!(hub.registry.areas().into_iter().filter(|a| hit(&a.name) || hit(&a.id)).collect::<Vec<_>>()));
                }
                if want("automation") {
                    out.insert(
                        "automations".into(),
                        json!(t
                            .engine
                            .list()
                            .into_iter()
                            .filter(|a| hit(&a.alias) || hit(&a.id) || hit(&a.description))
                            .map(|a| json!({ "id": a.id, "alias": a.alias, "enabled": a.enabled }))
                            .collect::<Vec<_>>()),
                    );
                }
                if want("script") {
                    out.insert(
                        "scripts".into(),
                        json!(t
                            .engine
                            .scripts()
                            .into_iter()
                            .filter(|x| hit(&x.alias) || hit(&x.id))
                            .map(|x| json!({ "id": x.id, "alias": x.alias }))
                            .collect::<Vec<_>>()),
                    );
                }
                if want("scene") {
                    out.insert(
                        "scenes".into(),
                        json!(t
                            .engine
                            .scenes()
                            .into_iter()
                            .filter(|x| hit(&x.name) || hit(&x.id))
                            .map(|x| json!({ "id": x.id, "name": x.name }))
                            .collect::<Vec<_>>()),
                    );
                }
            }
            Ok(Value::Object(out))
        }
        "list_updates" => {
            let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
            let rows: Vec<Value> = crate::core::firmware::list(hub, &|id| grant.allows(hub, id))
                .into_iter()
                .filter(|u| all || u["available"] == json!(true) || u["in_progress"] != json!(false))
                .collect();
            Ok(json!({ "updates": rows, "count": rows.len() }))
        }
        "list_areas" => {
            let mut areas = hub.registry.areas();
            if grant.narrowed() {
                let seen: std::collections::HashSet<String> =
                    hub.registry.entities().iter().filter(|e| grant.allows(hub, &e.entity_id)).filter_map(|e| hub.registry.entity_area(&e.entity_id)).collect();
                areas.retain(|a| seen.contains(&a.id));
            }
            Ok(json!({ "areas": areas, "floors": super::labels::floors(hub), "labels": super::labels::labels(hub) }))
        }
        "list_services" => {
            let d = s("domain");
            Ok(json!(hub
                .describe_services()
                .into_iter()
                .filter(|x| d.as_deref().is_none_or(|d| x.domain == d))
                .map(|x| json!({ "service": format!("{}.{}", x.domain, x.service), "description": x.description, "fields": x.fields }))
                .collect::<Vec<_>>()))
        }
        "list_automations" => Ok(json!(t
            .engine
            .list()
            .iter()
            .filter(|a| grant.allows(hub, &format!("automation.{}", crate::core::slugify(&a.id))))
            .map(|a| json!({ "id": a.id, "alias": a.alias, "enabled": a.enabled, "last_triggered": a.last_triggered }))
            .collect::<Vec<_>>())),
        "get_automation" => {
            let id = s("id").unwrap_or_default();
            check_visible(t, grant, &format!("automation.{}", crate::core::slugify(&id)))?;
            let a = t.engine.get(&id).ok_or_else(|| anyhow!("automation not found"))?;
            let a = if grant.narrowed() { crate::automation::redact::config_for_viewer(json!(a)) } else { json!(a) };
            let yaml = serde_yaml_ng::to_string(&a).unwrap_or_default();
            Ok(json!({ "automation": a, "yaml": yaml }))
        }
        // Templates read any entity: not for tokens with an allowlist.
        "render_template" if grant.restricted() => bail!("render_template is not available to tokens with an entity / area allowlist"),
        // Templates see only what the user may view.
        "render_template" => Ok(json!(crate::template::render_untrusted(hub, s("template").unwrap_or_default(), Map::new(), grant.who.clone()).await?)),
        "list_scripts" => Ok(json!(t
            .engine
            .scripts()
            .iter()
            .filter(|x| grant.allows(hub, &format!("script.{}", x.id)))
            .map(|x| json!({ "id": x.id, "alias": x.alias, "description": x.description, "fields": x.fields }))
            .collect::<Vec<_>>())),
        "list_scenes" => {
            let mut scenes = t.engine.scenes();
            scenes.retain(|x| grant.allows(hub, &format!("scene.{}", x.id)));
            // Member states of entities outside the allowlist stay hidden.
            for sc in &mut scenes {
                sc.entities.retain(|e, _| grant.allows(hub, e));
            }
            Ok(json!(scenes))
        }
        "call_service" => call_service(t, grant, args).await,
        "run_script" => {
            let id = s("id").unwrap_or_default();
            let id = id.strip_prefix("script.").unwrap_or(&id).to_owned();
            // Its steps run as the caller (scope, allowlist).
            let r = t.engine.run_script_by(&id, obj_arg(args, "variables"), grant.ctx(), true, grant.actor()).await?;
            Ok(json!({ "ok": true, "response": r }))
        }
        "activate_scene" => {
            let id = s("id").unwrap_or_default();
            let id = id.strip_prefix("scene.").unwrap_or(&id).to_owned();
            t.engine.activate_scene_by(&id, grant.ctx(), grant.actor()).await?;
            Ok(json!({ "ok": true, "scene": id }))
        }
        other => bail!("unknown tool {other}"),
    }
}

/// After a house edit that changed the stored plan, show the plan preview card in chat.
fn house_saved_hint(hub: &Hub, domain: &str, service: &str) -> Option<Value> {
    if domain != "house" || matches!(service, "get" | "describe" | "validate" | "clear" | "import") {
        return None;
    }
    let plan = crate::house::load(hub)?;
    Some(json!({ "kind": "house_plan", "draft_id": null, "floors": plan.floors.len(), "rooms": plan.rooms().count() }))
}

async fn call_service(t: &Arc<Toolbox>, grant: &Grant, args: &Value) -> Result<Value> {
    let hub = &t.hub;
    let domain = str_arg(args, "domain").ok_or_else(|| anyhow!("domain required"))?;
    let service = str_arg(args, "service").ok_or_else(|| anyhow!("service required"))?;
    for e in value_to_list(args.get("entity_id").unwrap_or(&Value::Null)) {
        if hub.states.get(&e).is_none() || !grant.allows(hub, &e) {
            bail!("unknown entity {e}");
        }
    }
    let (target, data) = call_target(args);
    let logged = t.ext().ok().map(|x| (x.auth.clone(), target.clone()));
    let actor = grant.actor();
    let r = hub.call_service_by(actor.as_ref(), &domain, &service, target, data, grant.ctx().child()).await;
    // Sensitive device actions also go to the access log (one log for every surface).
    if let Some((auth, target)) = logged {
        let err = r.as_ref().err().map(|e| format!("{e:#}"));
        crate::api::audit_agent_call(&auth, hub, grant.who.as_ref(), grant.source.name(), &domain, &service, &target, err.as_deref());
    }
    let r = r?;
    let states: Vec<Value> = r
        .changed_states
        .iter()
        .filter(|s| grant.allows(hub, &s.entity_id))
        .map(|s| json!({ "entity_id": s.entity_id, "name": s.name(), "state": s.state }))
        .collect();
    let mut response = r.response;
    // A service may suggest its own chat card (`response.ui_hint`); lift it to the tool result.
    let svc_hint = response.as_object_mut().and_then(|o| o.remove("ui_hint"));
    let svc_hint = svc_hint.or_else(|| house_saved_hint(hub, &domain, &service));
    let mut out = json!({ "ok": true, "states": states, "response": response });
    if let Some(h) = svc_hint {
        out = super::with_hint(out, h);
    } else if !states.is_empty() {
        out = super::with_hint(out, json!({ "kind": "entities_changed", "entities": states }));
    }
    Ok(out)
}
