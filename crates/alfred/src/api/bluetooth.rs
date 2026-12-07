//! Bluetooth panel API (admin only): scanners (local adapter, ESPHome
//! proxies) and the devices they hear, with matched / configured integration.

use super::{not_found, Admin, ApiResult, AppState};
use crate::bluetooth::{self, compact_mac, device_json, history_json, matched_domains, normalize_mac};
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/bluetooth", get(status)).route("/api/bluetooth/devices/{address}", get(device))
}

struct Ctx {
    owners: Vec<(crate::discovery::Owner, crate::discovery::Matchers)>,
    /// address → configured domain
    configured: HashMap<String, String>,
    scanners: BTreeMap<String, bluetooth::Scanner>,
}

fn ctx(s: &AppState) -> Ctx {
    let mut configured = HashMap::new();
    for e in s.integrations.entries() {
        if let Some(a) = e.options.get("address").and_then(Value::as_str).and_then(normalize_mac) {
            configured.insert(a, e.domain.clone());
        }
    }
    let scanners = bluetooth::manager(&s.hub).scanners().into_iter().map(|x| (x.id.clone(), x)).collect();
    Ctx { owners: s.discovery.owners(), configured, scanners }
}

fn enrich(c: &Ctx, d: &bluetooth::SeenDevice) -> Value {
    let mut v = device_json(d, &c.scanners);
    let matched = matched_domains(&c.owners, &d.adv);
    let configured = c.configured.get(&d.adv.address).cloned();
    let discovery_id = if configured.is_none() { bluetooth::discover(&c.owners, &d.adv).into_iter().next().map(|f| f.key()) } else { None };
    v["matched"] = json!(matched);
    v["configured"] = json!(configured);
    v["discovery_id"] = json!(discovery_id);
    v
}

async fn status(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    let c = ctx(&s);
    let mgr = bluetooth::manager(&s.hub);
    let counts = mgr.device_counts();
    let scanners: Vec<Value> = c
        .scanners
        .values()
        .map(|x| {
            let mut v = json!(x);
            v["devices"] = json!(counts.get(&x.id).copied().unwrap_or(0));
            v
        })
        .collect();
    let mut devs = mgr.devices();
    devs.sort_by(|a, b| b.rssi().cmp(&a.rssi()).then_with(|| a.adv.address.cmp(&b.adv.address)));
    let devices: Vec<Value> = devs.iter().map(|d| enrich(&c, d)).collect();
    Json(json!({ "scanners": scanners, "devices": devices }))
}

async fn device(State(s): State<AppState>, _a: Admin, Path(address): Path<String>) -> ApiResult<Json<Value>> {
    let d = bluetooth::manager(&s.hub).device(&address).ok_or_else(|| not_found(&format!("Bluetooth device {}", compact_mac(&address))))?;
    let c = ctx(&s);
    let mut v = enrich(&c, &d);
    v["history"] = history_json(&d);
    Ok(Json(v))
}
