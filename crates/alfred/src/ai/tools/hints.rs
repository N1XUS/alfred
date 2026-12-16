//! Answer-card `ui_hint`s for read tools (see `docs/mcp.md`, "UI hints").
//!
//! A read result gets a small hint naming what to show (entity ids, a time range, a period); the chat UI
//! fetches the live data itself, so hints stay tiny and never carry data, URLs or tokens. Every entity id is
//! filtered through the grant, so a hint never names an entity the caller may not see. Results that already
//! carry a hint keep it, except read services (`weather.get_forecasts`, `calendar.get_events`, prices…),
//! whose generic "entities changed" chip is replaced by the matching card.

use super::{str_arg, Grant, Toolbox};
use crate::core::{split_entity_id, value_to_list, Hub};
use chrono::{Duration, Utc};
use serde_json::{json, Value};

/// At most this many entity chips per `entities` hint.
pub const MAX_ENTITIES: usize = 6;
/// At most this many update rows per `firmware` hint.
const MAX_FIRMWARE: usize = 8;
/// At most this many series per `chart` hint.
const MAX_SERIES: usize = 4;

/// Tools whose results may carry an answer card.
pub fn handles(name: &str) -> bool {
    matches!(
        name,
        "get_state"
            | "get_entities"
            | "search"
            | "get_device"
            | "get_history"
            | "get_statistics"
            | "list_updates"
            | "presence_status"
            | "get_diagnostics"
            | "call_service"
    )
}

/// Add the read hint of tool `name` to its result `out` (object results only; the model-facing JSON only gains `ui_hint`).
pub fn attach(t: &Toolbox, grant: &Grant, name: &str, args: &Value, mut out: Value) -> Value {
    if !out.is_object() {
        return out;
    }
    let existing = out.get("ui_hint").and_then(|h| h["kind"].as_str()).map(str::to_owned);
    let replace = match existing.as_deref() {
        None => true,
        // A read service's targets come back as "changed"; show the read card instead.
        Some("entities_changed") => name == "call_service",
        Some(_) => false,
    };
    if !replace {
        return out;
    }
    if let Some(h) = read_hint(&t.hub, grant, name, args, &out) {
        out["ui_hint"] = h;
    }
    out
}

/// The answer card for a read tool's result, if any.
pub fn read_hint(hub: &Hub, grant: &Grant, name: &str, args: &Value, out: &Value) -> Option<Value> {
    let visible = |id: &str| grant.allows(hub, id);
    match name {
        "get_state" => entity_hint(hub, out["entity_id"].as_str().filter(|id| visible(id))?),
        "get_entities" | "search" => rows_hint(hub, grant, out["entities"].as_array()?, out["total"].as_u64()),
        "get_device" => {
            let ids: Vec<&Value> = out["entities"].as_array()?.iter().collect();
            entities_hint(hub, grant, ids.into_iter().take(MAX_ENTITIES))
        }
        "get_history" => {
            let id = out["entity_id"].as_str().filter(|id| visible(id))?;
            let hours = args.get("hours").and_then(Value::as_f64).unwrap_or(24.0).clamp(0.05, 720.0);
            Some(json!({ "kind": "chart", "source": "history", "entity_ids": [id], "hours": hours }))
        }
        "get_statistics" => {
            let ids: Vec<String> = value_to_list(args.get("entity_id").unwrap_or(&Value::Null)).into_iter().filter(|id| visible(id)).take(MAX_SERIES).collect();
            if ids.is_empty() {
                return None;
            }
            let period = str_arg(args, "period").unwrap_or_else(|| "hour".into());
            let days = args.get("days").and_then(Value::as_f64).unwrap_or(7.0).clamp(0.1, 400.0);
            let end = Utc::now();
            let start = end - Duration::minutes((days * 1440.0) as i64);
            Some(json!({ "kind": "chart", "source": "statistics", "entity_ids": ids, "period": period, "start": start.to_rfc3339(), "end": end.to_rfc3339() }))
        }
        "list_updates" => {
            let ids: Vec<&str> =
                out["updates"].as_array()?.iter().filter_map(|u| u["entity_id"].as_str()).filter(|id| visible(id)).take(MAX_FIRMWARE).collect();
            (!ids.is_empty()).then(|| json!({ "kind": "firmware", "entity_ids": ids }))
        }
        "presence_status" => {
            let ids: Vec<&str> =
                out["persons"].as_array()?.iter().filter_map(|p| p["entity_id"].as_str()).filter(|id| visible(id)).take(MAX_ENTITIES).collect();
            (!ids.is_empty()).then(|| json!({ "kind": "location", "entity_ids": ids }))
        }
        "get_diagnostics" => {
            let scope = match str_arg(args, "kind").as_deref() {
                Some(k @ ("config_entry" | "device")) => k.to_owned(),
                _ => "hub".into(),
            };
            let id = if scope == "hub" { Value::Null } else { json!(str_arg(args, "id")?) };
            Some(json!({ "kind": "diagnostics", "scope": scope, "id": id }))
        }
        "call_service" => service_hint(hub, grant, args, out),
        _ => None,
    }
}

/// Card for one entity by domain: camera, weather, media, agenda, location, prices, firmware, else a live chip.
pub fn entity_hint(hub: &Hub, id: &str) -> Option<Value> {
    let domain = split_entity_id(id).map(|d| d.0)?;
    let st = hub.states.get(id);
    Some(match domain {
        "camera" => json!({ "kind": "camera", "entity_id": id }),
        "weather" => json!({ "kind": "weather", "entity_id": id, "forecast_type": "daily" }),
        "media_player" => json!({ "kind": "media", "entity_id": id }),
        "calendar" => json!({ "kind": "agenda", "entity_id": id }),
        "person" | "device_tracker" => json!({ "kind": "location", "entity_ids": [id] }),
        "update" => json!({ "kind": "firmware", "entity_ids": [id] }),
        "sensor" if st.as_ref().is_some_and(|s| s.attributes.get("raw_today").and_then(Value::as_array).is_some_and(|a| !a.is_empty())) => {
            json!({ "kind": "prices", "entity_id": id })
        }
        _ => json!({ "kind": "entities", "entities": [{ "entity_id": id, "name": st.map(|s| s.name()).unwrap_or_else(|| id.to_owned()) }] }),
    })
}

/// List results: one entity gets its domain card, 2..=MAX_ENTITIES get live chips, more get nothing.
fn rows_hint(hub: &Hub, grant: &Grant, rows: &[Value], total: Option<u64>) -> Option<Value> {
    let n = total.map(|t| t as usize).unwrap_or(rows.len());
    if rows.is_empty() || n > MAX_ENTITIES || rows.len() > MAX_ENTITIES {
        return None;
    }
    if rows.len() == 1 {
        let id = rows[0]["entity_id"].as_str().filter(|id| grant.allows(hub, id))?;
        return entity_hint(hub, id);
    }
    entities_hint(hub, grant, rows.iter())
}

fn entities_hint<'a>(hub: &Hub, grant: &Grant, rows: impl Iterator<Item = &'a Value>) -> Option<Value> {
    let list: Vec<Value> = rows
        .filter_map(|r| {
            let id = r["entity_id"].as_str().filter(|id| grant.allows(hub, id))?;
            let name = r["name"].as_str().map(str::to_owned).or_else(|| hub.states.get(id).map(|s| s.name())).unwrap_or_else(|| id.to_owned());
            Some(json!({ "entity_id": id, "name": name }))
        })
        .collect();
    (!list.is_empty()).then(|| json!({ "kind": "entities", "entities": list }))
}

/// Read services: forecast, agenda, camera snapshot, price bars (with the cheapest window).
fn service_hint(hub: &Hub, grant: &Grant, args: &Value, out: &Value) -> Option<Value> {
    let domain = str_arg(args, "domain")?;
    let service = str_arg(args, "service")?;
    let (target, data) = super::state::call_target(args);
    let first = |d: &str| target.entity_id.iter().find(|id| id.starts_with(&format!("{d}.")) && grant.allows(hub, id)).cloned();
    let resp = &out["response"];
    match (domain.as_str(), service.as_str()) {
        ("weather", "get_forecasts") => {
            let ty = data.get("type").and_then(Value::as_str).filter(|t| matches!(*t, "daily" | "hourly" | "twice_daily")).unwrap_or("daily");
            Some(json!({ "kind": "weather", "entity_id": first("weather")?, "forecast_type": ty }))
        }
        ("calendar", "get_events") => {
            let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
            Some(json!({ "kind": "agenda", "entity_id": first("calendar")?, "start": s("start_date_time"), "end": s("end_date_time") }))
        }
        ("camera", "snapshot") => Some(json!({ "kind": "camera", "entity_id": first("camera")? })),
        (_, "get_prices") => {
            let id = resp["entity_id"].as_str().filter(|id| grant.allows(hub, id))?;
            Some(json!({ "kind": "prices", "entity_id": id }))
        }
        (_, "cheapest_window") => {
            let id = resp["entity_id"].as_str().filter(|id| grant.allows(hub, id))?;
            Some(json!({ "kind": "prices", "entity_id": id, "window": { "start": resp["start"], "end": resp["end"] } }))
        }
        _ => None,
    }
}
