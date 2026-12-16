//! Typed service tools generated from `hub.describe_services()`.
//!
//! - Few services (≤ [`PER_SERVICE_MAX`]): one tool per service, `svc_<domain>_<service>`.
//! - Otherwise one tool per domain, `svc_<domain>` with a `service` enum, capped at
//!   [`MAX_DOMAIN_TOOLS`] (domains with the most entities first); every service stays
//!   reachable through `call_service`.
//!
//! Field schemas come from the service field descriptors: HA-style `selector`s when
//! present, else inferred from the description (`0-100`, `a|b|c`, `bool`, `[r,g,b]`).
//! Services that return response data (e.g. `heating.*`, `weather.get_forecasts`)
//! return it in the tool result's `response`.

use super::{Grant, Level, ToolDef};
use crate::core::{Hub, ServiceDesc};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const PER_SERVICE_MAX: usize = 40;
pub const MAX_DOMAIN_TOOLS: usize = 40;

/// Domains never exposed as typed tools (agents use dedicated tools or nothing).
const SKIP_DOMAINS: &[&str] = &["ai", "system", "homeassistant", "python_script", "shell_command", "command_line"];

fn candidates(hub: &Hub, grant: &Grant) -> Vec<ServiceDesc> {
    // A restricted grant sees a domain's services only when it may use one of its entities.
    let allowed: Option<std::collections::HashSet<String>> = grant.restricted().then(|| {
        hub.states
            .entity_ids()
            .into_iter()
            .filter(|e| grant.allows(hub, e))
            .filter_map(|e| crate::core::split_entity_id(&e).map(|(d, _)| d.to_owned()))
            .collect()
    });
    hub.describe_services()
        .into_iter()
        .filter(|d| !SKIP_DOMAINS.contains(&d.domain.as_str()))
        .filter(|d| grant.level >= Level::Admin || !crate::auth::perm::service_admin_only(hub, &d.domain, &d.service))
        .filter(|d| allowed.as_ref().is_none_or(|a| a.contains(&d.domain)))
        .collect()
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

fn tool_name(domain: &str, service: Option<&str>) -> String {
    let n = match service {
        Some(s) => format!("svc_{}_{}", sanitize(domain), sanitize(s)),
        None => format!("svc_{}", sanitize(domain)),
    };
    n.chars().take(64).collect()
}

/// JSON schema for one service field descriptor.
pub fn field_schema(f: &Value) -> Value {
    let desc = f.get("description").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    if let Some(sel) = f.get("selector").and_then(Value::as_object) {
        if let Some((kind, opts)) = sel.iter().next() {
            let mut s = match kind.as_str() {
                "boolean" => json!({ "type": "boolean" }),
                "number" => {
                    let mut n = json!({ "type": "number" });
                    for k in ["min", "max"] {
                        if let Some(v) = opts.get(k) {
                            n[if k == "min" { "minimum" } else { "maximum" }] = v.clone();
                        }
                    }
                    n
                }
                "select" => {
                    let opts: Vec<Value> = opts
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().map(|o| o.get("value").cloned().unwrap_or_else(|| o.clone())).collect())
                        .unwrap_or_default();
                    if opts.is_empty() {
                        json!({ "type": "string" })
                    } else {
                        json!({ "type": "string", "enum": opts })
                    }
                }
                "entity" => json!({ "type": ["string", "array"], "items": { "type": "string" } }),
                "object" => json!({ "type": "object" }),
                _ => json!({ "type": "string" }),
            };
            s["description"] = json!(desc);
            return s;
        }
    }
    let d = desc.to_ascii_lowercase();
    let range = regex_range(&d);
    let mut s = if d == "bool" || d.starts_with("bool ") || d.starts_with("true/false") {
        json!({ "type": "boolean" })
    } else if let Some((lo, hi)) = range {
        json!({ "type": "number", "minimum": lo, "maximum": hi })
    } else if !d.contains(' ') && d.contains('|') && d.split('|').all(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        json!({ "type": "string", "enum": desc.split('|').collect::<Vec<_>>() })
    } else if d.starts_with('[') {
        json!({ "type": "array" })
    } else if d.starts_with('{') {
        json!({ "type": "object" })
    } else {
        json!({})
    };
    if !desc.is_empty() {
        s["description"] = json!(desc);
    }
    s
}

/// `"0-255"` / `"0-1"` → (0, 255).
fn regex_range(d: &str) -> Option<(f64, f64)> {
    let first = d.split_whitespace().next()?;
    let (a, b) = first.split_once('-').filter(|(a, _)| !a.is_empty())?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn target_props(domain: &str) -> Map<String, Value> {
    let mut p = Map::new();
    p.insert("entity_id".into(), json!({ "type": ["string", "array"], "items": { "type": "string" }, "description": format!("{domain}.* entity id(s)") }));
    p.insert("area_id".into(), json!({ "type": ["string", "array"], "items": { "type": "string" }, "description": "area id(s)" }));
    p
}

fn short_fields(d: &ServiceDesc) -> String {
    if d.fields.is_empty() {
        return d.service.clone();
    }
    let f: Vec<&str> = d.fields.keys().filter(|k| *k != "entity_id").map(String::as_str).take(8).collect();
    format!("{}({})", d.service, f.join(", "))
}

/// Generated tools for a grant.
pub fn service_tools(hub: &Hub, grant: &Grant) -> Vec<ToolDef> {
    let services = candidates(hub, grant);
    if services.len() <= PER_SERVICE_MAX {
        return services
            .iter()
            .map(|d| {
                let mut props = target_props(&d.domain);
                let mut required = vec![];
                for (k, f) in &d.fields {
                    props.insert(k.clone(), field_schema(f));
                    if f.get("required").and_then(Value::as_bool) == Some(true) && k != "entity_id" {
                        required.push(k.clone());
                    }
                }
                let desc = if d.description.is_empty() { d.name.clone() } else { d.description.clone() };
                ToolDef {
                    name: tool_name(&d.domain, Some(&d.service)),
                    title: format!("{}.{}", d.domain, d.service),
                    description: format!("{desc} ({}.{}; returns changed states and any response data)", d.domain, d.service),
                    schema: json!({ "type": "object", "properties": props, "required": required }),
                    level: Level::Control,
                    read_only: false,
                    destructive: false,
                    idempotent: false,
                    open_world: false,
                }
            })
            .collect();
    }
    let mut by_domain: BTreeMap<String, Vec<ServiceDesc>> = BTreeMap::new();
    for d in services {
        by_domain.entry(d.domain.clone()).or_default().push(d);
    }
    let states = hub.states.all();
    let count = |dom: &str| states.iter().filter(|s| s.domain() == dom).count();
    let mut domains: Vec<(usize, String)> = by_domain.keys().map(|d| (count(d), d.clone())).collect();
    domains.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    domains.truncate(MAX_DOMAIN_TOOLS);
    domains.sort_by(|a, b| a.1.cmp(&b.1));
    domains
        .into_iter()
        .map(|(_, dom)| {
            let svcs = &by_domain[&dom];
            let mut props = target_props(&dom);
            props.insert("service".into(), json!({ "type": "string", "enum": svcs.iter().map(|s| s.service.clone()).collect::<Vec<_>>() }));
            let mut data_props = Map::new();
            for s in svcs {
                for (k, f) in &s.fields {
                    if k != "entity_id" {
                        data_props.entry(k.clone()).or_insert_with(|| field_schema(f));
                    }
                }
            }
            props.insert("data".into(), json!({ "type": "object", "properties": data_props, "description": "service fields" }));
            let list: Vec<String> = svcs.iter().map(short_fields).collect();
            ToolDef {
                name: tool_name(&dom, None),
                title: format!("{dom} services"),
                description: format!("Call a {dom} service: {}. Returns changed states and any response data.", list.join("; ")).chars().take(1000).collect(),
                schema: json!({ "type": "object", "properties": props, "required": ["service"] }),
                level: Level::Control,
                read_only: false,
                destructive: false,
                idempotent: false,
                open_world: false,
            }
        })
        .collect()
}

/// Map a typed tool call onto `call_service` arguments. `None` = not a service tool.
pub fn resolve_service_tool(hub: &Hub, name: &str, args: &Value) -> Option<Result<Value, String>> {
    let rest = name.strip_prefix("svc_")?;
    let services = hub.describe_services();
    // Per-service form.
    if let Some(d) = services.iter().find(|d| tool_name(&d.domain, Some(&d.service)) == name) {
        let mut data = args.as_object().cloned().unwrap_or_default();
        let entity_id = data.remove("entity_id");
        let area_id = data.remove("area_id");
        return Some(Ok(json!({ "domain": d.domain, "service": d.service, "entity_id": entity_id, "area_id": area_id, "data": data })));
    }
    // Per-domain form.
    let dom = services.iter().map(|d| d.domain.clone()).find(|d| sanitize(d) == rest)?;
    let Some(service) = args.get("service").and_then(Value::as_str) else { return Some(Err(format!("{name}: service is required"))) };
    if !services.iter().any(|d| d.domain == dom && d.service == service) {
        return Some(Err(format!("unknown service {dom}.{service}")));
    }
    Some(Ok(
        json!({ "domain": dom, "service": service, "entity_id": args.get("entity_id"), "area_id": args.get("area_id"), "data": args.get("data").cloned().unwrap_or(json!({})) }),
    ))
}
