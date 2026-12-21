//! MCP resources: `alfred://entities`, `alfred://entity/{id}`, `alfred://areas`,
//! `alfred://automations/{id}` (YAML), `alfred://logbook`; change notifications.

use super::{Cx, Era, Mcp, RpcError, RESOURCE_NOT_FOUND};
use crate::ai::tools::{self, Level};
use crate::core::{Hub, EVENT_AUTOMATION_TRIGGERED, EVENT_SERVICE_REGISTERED, EVENT_STATE_CHANGED};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// Broadcast marker for a tools list change.
pub const TOOLS_CHANGED: &str = "#tools";
const AGGREGATE: &[&str] = &["alfred://entities", "alfred://logbook"];
const DEBOUNCE: Duration = Duration::from_secs(1);

/// Feed hub events into [`Mcp::updates`]: per-entity URIs immediately, aggregate
/// URIs and tool-list changes debounced.
pub fn start_watch(hub: &Arc<Hub>, mcp: &Arc<Mcp>) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let mut rx = hub.bus.subscribe();
    let weak: Weak<Mcp> = Arc::downgrade(mcp);
    rt.spawn(async move {
        let mut dirty: HashSet<&'static str> = HashSet::new();
        let mut tools_dirty = false;
        let mut tick = tokio::time::interval(DEBOUNCE);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                ev = rx.recv() => {
                    let ev = match ev {
                        Ok(e) => e,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    };
                    let Some(mcp) = weak.upgrade() else { break };
                    if mcp.updates.receiver_count() == 0 {
                        continue;
                    }
                    match ev.event_type.as_str() {
                        EVENT_STATE_CHANGED => {
                            if let Some(id) = ev.data.get("entity_id").and_then(Value::as_str) {
                                let _ = mcp.updates.send(format!("alfred://entity/{id}"));
                            }
                            dirty.extend(AGGREGATE);
                        }
                        EVENT_AUTOMATION_TRIGGERED => {
                            dirty.insert("alfred://logbook");
                        }
                        EVENT_SERVICE_REGISTERED => tools_dirty = true,
                        _ => {}
                    }
                }
                _ = tick.tick() => {
                    let Some(mcp) = weak.upgrade() else { break };
                    for u in dirty.drain() {
                        let _ = mcp.updates.send(u.to_owned());
                    }
                    if std::mem::take(&mut tools_dirty) {
                        let _ = mcp.updates.send(TOOLS_CHANGED.to_owned());
                    }
                }
            }
        }
    });
}

fn not_found(cx: &Cx, uri: &str) -> RpcError {
    // The stateless revision dropped the dedicated resource-not-found code.
    let code = if cx.era == Era::Modern { super::INVALID_PARAMS } else { RESOURCE_NOT_FOUND };
    RpcError(code, format!("resource not found: {uri}"), Some(json!({ "uri": uri })))
}

/// Is `uri` a resource this grant may read?
pub fn check_uri(cx: &Cx, uri: &str) -> Result<(), RpcError> {
    let ok = match uri {
        "alfred://entities" | "alfred://areas" | "alfred://logbook" => true,
        u if u.starts_with("alfred://entity/") => {
            let id = &u["alfred://entity/".len()..];
            cx.st.hub.states.get(id).is_some() && cx.grant.allows(&cx.st.hub, id)
        }
        u if u.starts_with("alfred://automations/") => {
            let id = &u["alfred://automations/".len()..];
            cx.st.engine.get(id).is_some() && automation_visible(cx, id)
        }
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(not_found(cx, uri))
    }
}

/// As in the app: an allowlist hides automations; a user sees only the automations
/// they can view.
fn automation_visible(cx: &Cx, id: &str) -> bool {
    !cx.grant.restricted() && cx.grant.who.as_ref().is_none_or(|p| p.can_view(&format!("automation.{}", crate::core::slugify(id))))
}

/// Should an update for `uri` reach this subscriber?
pub fn visible(cx: &Cx, uri: &str) -> bool {
    match uri.strip_prefix("alfred://entity/") {
        Some(id) => cx.grant.allows(&cx.st.hub, id),
        None => true,
    }
}

pub fn list(cx: &Cx, params: &Value) -> Result<Value, RpcError> {
    let mut all = vec![
        json!({ "uri": "alfred://entities", "name": "entities", "title": "All entities", "description": "Every entity with its current state (JSON).", "mimeType": "application/json" }),
        json!({ "uri": "alfred://areas", "name": "areas", "title": "Areas, floors, labels", "mimeType": "application/json" }),
        json!({ "uri": "alfred://logbook", "name": "logbook", "title": "Logbook (last 6 h)", "mimeType": "application/json" }),
    ];
    if !cx.grant.restricted() {
        for a in cx.st.engine.list().into_iter().filter(|a| automation_visible(cx, &a.id)).take(200) {
            all.push(json!({ "uri": format!("alfred://automations/{}", a.id), "name": format!("automation {}", a.id), "title": a.alias, "mimeType": "application/yaml" }));
        }
    }
    let start = match params.get("cursor").and_then(Value::as_str) {
        Some(c) => c.parse::<usize>().ok().filter(|n| *n <= all.len()).ok_or_else(|| RpcError::params("invalid cursor"))?,
        None => 0,
    };
    let page: Vec<Value> = all.iter().skip(start).take(super::PAGE).cloned().collect();
    let mut v = json!({ "resources": page });
    if start + super::PAGE < all.len() {
        v["nextCursor"] = json!((start + super::PAGE).to_string());
    }
    Ok(v)
}

pub fn templates() -> Value {
    json!({ "resourceTemplates": [
        { "uriTemplate": "alfred://entity/{entity_id}", "name": "entity", "title": "Entity state", "description": "State and attributes of one entity.", "mimeType": "application/json" },
        { "uriTemplate": "alfred://automations/{id}", "name": "automation", "title": "Automation (YAML)", "mimeType": "application/yaml" },
    ] })
}

pub async fn read(cx: &Cx, params: &Value) -> Result<Value, RpcError> {
    let uri = params.get("uri").and_then(Value::as_str).ok_or_else(|| RpcError::params("uri required"))?;
    check_uri(cx, uri)?;
    let tb = &cx.st.ai.toolbox;
    let read_grant = tools::Grant { level: Level::Read, ..cx.grant.clone() };
    let run = |name: &'static str, args: Value| {
        let (tb, g) = (tb.clone(), read_grant.clone());
        async move { tools::state::run(&tb, &g, name, &args).await }
    };
    let internal = |e: anyhow::Error| RpcError(super::INTERNAL, format!("{e:#}"), None);
    let (mime, text) = match uri {
        "alfred://entities" => ("application/json", run("get_entities", json!({ "limit": 500 })).await.map_err(internal)?.to_string()),
        "alfred://areas" => ("application/json", run("list_areas", json!({})).await.map_err(internal)?.to_string()),
        "alfred://logbook" => ("application/json", run("get_logbook", json!({ "hours": 6, "limit": 200 })).await.map_err(internal)?.to_string()),
        u if u.starts_with("alfred://entity/") => {
            ("application/json", run("get_state", json!({ "entity_id": &u["alfred://entity/".len()..] })).await.map_err(internal)?.to_string())
        }
        u => {
            let a = cx.st.engine.get(&u["alfred://automations/".len()..]).ok_or_else(|| not_found(cx, u))?;
            // Webhook ids, codes, PINs and tag ids masked for non-admins, as in the app.
            let mut v = serde_json::to_value(&a).map_err(|e| RpcError(super::INTERNAL, e.to_string(), None))?;
            if cx.grant.who.as_ref().is_some_and(|p| !p.is_admin()) {
                v = crate::automation::redact::config_for_viewer(v);
            }
            ("application/yaml", serde_yaml_ng::to_string(&v).map_err(|e| RpcError(super::INTERNAL, e.to_string(), None))?)
        }
    };
    Ok(json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] }))
}
