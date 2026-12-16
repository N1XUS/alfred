//! Zone tools: `find_place` (address search, opt-in: core config `geocoding`, docs/map.md) and
//! `save_zone` (create / update a zone at coordinates or at the first match for an address).

use super::undo::Snapshot;
use super::{str_arg, Grant, Toolbox};
use crate::geocode::{Error, Geocoder, Place};
use crate::integrations::zone::{self, ZoneCfg};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;

pub fn handles(name: &str) -> bool {
    matches!(name, "find_place" | "save_zone")
}

pub async fn run(t: &Arc<Toolbox>, grant: &Grant, name: &str, args: &Value) -> Result<Value> {
    match name {
        "find_place" => {
            let q = str_arg(args, "query").ok_or_else(|| anyhow!("query required"))?;
            let places = search(t, &q, args).await?;
            Ok(json!({ "results": places }))
        }
        "save_zone" => save(t, grant, args).await,
        other => bail!("unknown tool {other}"),
    }
}

/// Search with the hub's opt-in setting; "off" explains how an admin turns it on.
async fn search(t: &Toolbox, q: &str, args: &Value) -> Result<Vec<Place>> {
    let cfg = t.hub.core_config();
    let lang = str_arg(args, "language").and_then(|l| crate::i18n::normalize(&l)).unwrap_or_else(|| cfg.resolve_language(None, None));
    match Geocoder::global().search(&cfg.geocoding, q, lang).await {
        Ok(p) => Ok(p),
        Err(Error::Disabled) => bail!(
            "Address search is off (privacy: it sends the search text to an OpenStreetMap Nominatim server). An admin can turn it on in Settings › Zones › Address search, or give the zone's coordinates instead (e.g. copied from a map link)."
        ),
        Err(e) => Err(anyhow!("{e}")),
    }
}

fn num(args: &Value, k: &str) -> Option<f64> {
    args.get(k).and_then(Value::as_f64)
}

async fn save(t: &Arc<Toolbox>, grant: &Grant, args: &Value) -> Result<Value> {
    let id = str_arg(args, "id");
    let before = match &id {
        Some(id) => Some(zone::list(&t.hub)?.into_iter().find(|z| &z.id == id).ok_or_else(|| anyhow!("zone {id} not found"))?),
        None => None,
    };
    let mut found = None;
    let (lat, lon) = match (num(args, "latitude"), num(args, "longitude"), str_arg(args, "address")) {
        (Some(a), Some(b), _) => (a, b),
        (None, None, Some(addr)) => {
            let p = search(t, &addr, args)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| crate::i18n::error(crate::i18n::Msg::new("geocode.error.no_results").p("query", addr.clone())))?;
            found = Some(p.clone());
            (p.lat, p.lon)
        }
        _ => match &before {
            Some(b) if num(args, "latitude").is_none() && num(args, "longitude").is_none() => (b.latitude, b.longitude),
            _ => bail!("give latitude and longitude together, or an address"),
        },
    };
    let name = str_arg(args, "name")
        .or_else(|| before.as_ref().map(|b| b.name.clone()))
        .or_else(|| found.as_ref().map(|p| p.name.clone()))
        .ok_or_else(|| anyhow!("name required"))?;
    let round = |v: f64| (v * 1e6).round() / 1e6;
    let z = ZoneCfg {
        id: String::new(),
        name,
        latitude: round(lat),
        longitude: round(lon),
        radius: num(args, "radius").or(before.as_ref().map(|b| b.radius)).unwrap_or(100.0).round(),
        icon: if args.get("icon").is_some() { str_arg(args, "icon") } else { before.as_ref().and_then(|b| b.icon.clone()) },
        passive: args.get("passive").and_then(Value::as_bool).or(before.as_ref().map(|b| b.passive)).unwrap_or(false),
    };
    let saved = match &id {
        Some(id) => zone::update(&t.hub, id, z)?.ok_or_else(|| anyhow!("zone {id} not found"))?,
        None => zone::create(&t.hub, z)?,
    };
    let summary = format!("{} zone {}", if before.is_some() { "updated" } else { "created" }, saved.name);
    let undo_id = t.undo.push(grant.user_id.clone(), "save_zone", summary.clone(), Snapshot::Zone { id: saved.id.clone(), before });
    let entity_id = t.hub.registry.entity_by_unique_id("zone", &saved.id).map(|e| e.entity_id);
    Ok(json!({
        "zone": saved, "entity_id": entity_id, "place": found,
        "undo_id": undo_id, "ui_hint": { "kind": "config_changed", "summary": summary, "undo_id": undo_id },
    }))
}
