//! Shared core of the electricity-price integrations (`nordpool`, `tibber`,
//! `octopus_energy`, `entsoe`): a price sensor per source, the fetch schedule, and the
//! services that work across all of them.
//!
//! Sensor: the price now; attributes `raw_today` / `raw_tomorrow`
//! (`[{start, end, value}]`, the shape the heating planner and HA's price
//! cards read), today's min / max / average, `tomorrow_valid`.
//! Services: `energy.get_prices` and `energy.cheapest_window` (`duration`
//! minutes, optional `from` / `to` → start, end, average); each integration
//! also registers them under its own domain (`nordpool.cheapest_window`).

use super::SetupCtx;
use crate::core::{Context, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// One delivery period (15, 30 or 60 minutes) with the price per kWh as shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub value: f64,
}

/// Stored slots of an entry, tagged with the options they were fetched for:
/// after a zone / product / surcharge change the old prices are not reused.
#[derive(Serialize, Deserialize)]
struct Cached {
    options: String,
    slots: Vec<Slot>,
}

/// Stable fingerprint of an entry's options (serde_json maps are ordered).
fn options_hash(options: &Map<String, Value>) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(serde_json::to_vec(options).unwrap_or_default());
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Cached slots for `key`, only if fetched with the same options (older
/// untagged caches are dropped: one extra fetch).
fn load_cached(hub: &Hub, key: &str, options: &Map<String, Value>) -> Vec<Slot> {
    let want = options_hash(options);
    hub.storage.get::<Cached>(key).ok().flatten().filter(|c| c.options == want).map(|c| c.slots).unwrap_or_default()
}

fn save_cached(hub: &Hub, key: &str, options: &Map<String, Value>, slots: &[Slot]) {
    let _ = hub.storage.set(key, &Cached { options: options_hash(options), slots: slots.to_vec() });
}

/// Round to 5 decimals (prices per kWh).
pub fn round5(v: f64) -> f64 {
    (v * 100_000.0).round() / 100_000.0
}

/// Where a price sensor's slots come from.
#[async_trait]
pub trait Feed: Send + Sync + 'static {
    /// Prices around now (yesterday … tomorrow as far as published).
    async fn fetch(&self, now: DateTime<Utc>) -> Result<Vec<Slot>>;
    /// When tomorrow's prices are usually out: (zone, hour, minute).
    fn published(&self) -> (Tz, u32, u32);
}

/// Fetch when: never fetched, nothing for now (every 15 min), every 15 min
/// after the daily publication while tomorrow is missing, hourly otherwise.
pub fn needs_fetch(slots: &[Slot], now: DateTime<Utc>, last: Option<DateTime<Utc>>, published: (Tz, u32, u32)) -> bool {
    let Some(last) = last else { return true };
    if !slots.iter().any(|s| s.start <= now && now < s.end) {
        return now - last >= Duration::minutes(15);
    }
    let (tz, h, m) = published;
    let local = now.with_timezone(&tz);
    let tomorrow = local.date_naive().succ_opt();
    let has_tomorrow = slots.iter().any(|s| Some(s.start.with_timezone(&tz).date_naive()) == tomorrow);
    if !has_tomorrow && (local.hour() > h || (local.hour() == h && local.minute() >= m)) {
        return now - last >= Duration::minutes(15);
    }
    now - last >= Duration::hours(1)
}

/// Cheapest contiguous window of `minutes` inside `[from, to)`: (start, end, average).
pub fn cheapest_window(slots: &[Slot], minutes: i64, from: DateTime<Utc>, to: DateTime<Utc>) -> Option<(DateTime<Utc>, DateTime<Utc>, f64)> {
    let len = Duration::minutes(minutes.max(1));
    let mut best: Option<(DateTime<Utc>, DateTime<Utc>, f64)> = None;
    for (i, s) in slots.iter().enumerate() {
        let start = s.start.max(from);
        let end = start + len;
        if start >= s.end || end > to {
            continue;
        }
        // Time-weighted average over the window, contiguous slots only.
        let (mut sum, mut covered, mut t) = (0.0, Duration::zero(), start);
        for x in &slots[i..] {
            if x.start > t || t >= end {
                break;
            }
            let seg_end = x.end.min(end);
            let seg = seg_end - t;
            sum += x.value * seg.num_seconds() as f64;
            covered += seg;
            t = seg_end;
        }
        if covered < len {
            continue;
        }
        let avg = sum / len.num_seconds() as f64;
        if best.is_none_or(|b| avg < b.2 - 1e-9) {
            best = Some((start, end, round5(avg)));
        }
    }
    best
}

/// A price sensor and its slots.
pub struct Prices {
    hub: Arc<Hub>,
    pub id: String,
    name: String,
    pub currency: String,
    attribution: &'static str,
    extra: Map<String, Value>,
    pub slots: Mutex<Vec<Slot>>,
}

static SOURCES: once_cell::sync::Lazy<Mutex<BTreeMap<String, Arc<Prices>>>> = once_cell::sync::Lazy::new(Default::default);

struct Guard(String);
impl Drop for Guard {
    fn drop(&mut self) {
        SOURCES.lock().remove(&self.0);
    }
}

fn slot_json(s: &Slot) -> Value {
    json!({"start": s.start.to_rfc3339(), "end": s.end.to_rfc3339(), "value": s.value})
}

impl Prices {
    pub fn publish(&self) {
        let slots = self.slots.lock().clone();
        let now = Utc::now();
        let tz = self.hub.core_config().tz();
        let today = now.with_timezone(&tz).date_naive();
        let day = |d: NaiveDate| -> Vec<&Slot> { slots.iter().filter(|s| s.start.with_timezone(&tz).date_naive() == d).collect() };
        let (t0, t1) = (day(today), today.succ_opt().map(day).unwrap_or_default());
        let mut a = self.extra.clone();
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("unit_of_measurement".into(), json!(format!("{}/kWh", self.currency)));
        a.insert("state_class".into(), json!("measurement"));
        a.insert("icon".into(), json!("mdi:cash"));
        a.insert("currency".into(), json!(self.currency));
        a.insert("raw_today".into(), json!(t0.iter().map(|s| slot_json(s)).collect::<Vec<_>>()));
        a.insert("raw_tomorrow".into(), json!(t1.iter().map(|s| slot_json(s)).collect::<Vec<_>>()));
        a.insert("tomorrow_valid".into(), json!(!t1.is_empty()));
        if !t0.is_empty() {
            let vals: Vec<f64> = t0.iter().map(|s| s.value).collect();
            a.insert("min".into(), json!(vals.iter().cloned().fold(f64::INFINITY, f64::min)));
            a.insert("max".into(), json!(vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max)));
            a.insert("average".into(), json!(round5(vals.iter().sum::<f64>() / vals.len() as f64)));
        }
        a.insert("attribution".into(), json!(self.attribution));
        let st = match slots.iter().find(|s| s.start <= now && now < s.end) {
            Some(s) => crate::integrations::demo::fmt_num(s.value),
            None => crate::core::STATE_UNKNOWN.into(),
        };
        self.hub.set_state(&self.id, &st, a, Context::new());
    }
}

/// What a price integration passes to [`start`].
pub struct SensorSpec {
    /// Entity name (`Nord Pool NL` → `sensor.nord_pool_nl`).
    pub name: String,
    pub currency: String,
    pub attribution: &'static str,
    /// Extra state attributes (area, home …).
    pub extra: Map<String, Value>,
}

/// Create the price sensor of an entry, register the services under
/// `energy` and `domain`, and keep the slots fresh from `feed`.
pub fn start(ctx: &mut SetupCtx, domain: &'static str, spec: SensorSpec, feed: Arc<dyn Feed>) -> Result<Arc<Prices>> {
    let id = ctx.add_entity("price", "sensor", &spec.name, None, None, None);
    let src = Arc::new(Prices {
        hub: ctx.hub.clone(),
        id,
        name: spec.name,
        currency: spec.currency,
        attribution: spec.attribution,
        extra: spec.extra,
        slots: Mutex::new(vec![]),
    });
    let key = format!("{domain}/{}", ctx.entry.entry_id);
    *src.slots.lock() = load_cached(&ctx.hub, &key, &ctx.entry.options);
    let options = ctx.entry.options.clone();
    src.publish();
    register_services(&ctx.hub, "energy");
    register_services(&ctx.hub, domain);
    SOURCES.lock().insert(src.id.clone(), src.clone());
    let guard = Guard(src.id.clone());
    let hub = ctx.hub.clone();
    let s = src.clone();
    ctx.spawn(async move {
        let _guard = guard;
        let mut last_fetch: Option<DateTime<Utc>> = None;
        loop {
            let now = Utc::now();
            if needs_fetch(&s.slots.lock(), now, last_fetch, feed.published()) {
                last_fetch = Some(now);
                match feed.fetch(now).await {
                    Ok(slots) if !slots.is_empty() => {
                        save_cached(&hub, &key, &options, &slots);
                        *s.slots.lock() = slots;
                    }
                    Ok(_) => tracing::warn!("{domain} {}: no prices published", s.id),
                    Err(e) => tracing::warn!("{domain} {}: {e:#}", s.id),
                }
            }
            s.publish();
            // Wake at the next quarter hour (price boundaries are 15, 30 or 60 min).
            let now = Utc::now();
            let next = 15 - (now.minute() % 15);
            let wait =
                if cfg!(test) { std::time::Duration::from_millis(50) } else { std::time::Duration::from_secs(next as u64 * 60 - now.second() as u64 + 1) };
            tokio::time::sleep(wait).await;
        }
    });
    Ok(src)
}

/// Sort, drop duplicates (by start) and keep only sane values.
pub fn normalize(mut v: Vec<Slot>) -> Vec<Slot> {
    v.retain(|s| s.end > s.start && s.value.is_finite());
    v.sort_by_key(|s| s.start);
    v.dedup_by_key(|s| s.start);
    v
}

/// Price sensors set up now (entity ids).
pub fn source_ids() -> Vec<String> {
    SOURCES.lock().keys().cloned().collect()
}

fn source(call: &ServiceCall) -> Result<Arc<Prices>> {
    let all = SOURCES.lock();
    match call.get_str("entity_id").or_else(|| call.entity_ids.first().map(String::as_str)) {
        Some(id) => all.get(id).cloned().ok_or_else(|| anyhow!("{id} is not an electricity price sensor")),
        None if all.len() == 1 => Ok(all.values().next().cloned().unwrap_or_else(|| unreachable!())),
        None if all.is_empty() => bail!("no electricity price sensor is set up"),
        None => bail!("entity_id required (one of {})", all.keys().cloned().collect::<Vec<_>>().join(", ")),
    }
}

fn parse_when(call: &ServiceCall, k: &str, tz: Tz) -> Result<Option<DateTime<Utc>>> {
    match call.data.get(k).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => crate::integrations::calendar::parse_datetime(v, tz).map(Some),
    }
}

pub(crate) fn register_services(hub: &Arc<Hub>, domain: &str) {
    if hub.services.handler(domain, "get_prices").is_some() {
        return;
    }
    hub.register_service_access(
        crate::core::Access::Control,
        domain,
        "get_prices",
        "Get prices",
        "Electricity price per kWh for each delivery period today and tomorrow",
        json!({ "entity_id": { "description": "Price sensor (optional with one source)" } }),
        crate::service_fn!(|_hub, call| {
            let p = source(&call)?;
            let slots = p.slots.lock().clone();
            Ok(json!({ "entity_id": p.id, "unit": format!("{}/kWh", p.currency), "prices": slots.iter().map(slot_json).collect::<Vec<_>>() }))
        }),
    );
    hub.register_service_access(
        crate::core::Access::Control,
        domain,
        "cheapest_window",
        "Cheapest window",
        "Cheapest continuous period of the given length (e.g. to run the dishwasher or charge the car)",
        json!({
            "duration": { "description": "Length in minutes", "example": 120, "required": true },
            "from": { "description": "Earliest start (default now)", "example": "2026-12-07T18:00:00" },
            "to": { "description": "Must end by (default: end of known prices)", "example": "2026-12-08T07:00:00" },
            "entity_id": { "description": "Price sensor (optional with one source)" }
        }),
        crate::service_fn!(|hub, call| {
            let p = source(&call)?;
            let tz = hub.core_config().tz();
            let minutes =
                call.data.get("duration").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("duration (minutes) required"))?
                    as i64;
            let slots = p.slots.lock().clone();
            let from = parse_when(&call, "from", tz)?.unwrap_or_else(Utc::now);
            let to = parse_when(&call, "to", tz)?.or_else(|| slots.last().map(|s| s.end)).ok_or_else(|| anyhow!("no prices known yet"))?;
            match cheapest_window(&slots, minutes, from, to) {
                Some((s, e, avg)) => {
                    Ok(json!({ "entity_id": p.id, "start": s.to_rfc3339(), "end": e.to_rfc3339(), "average": avg, "unit": format!("{}/kWh", p.currency) }))
                }
                None => bail!("no {minutes}-minute window with known prices between {from} and {to}"),
            }
        }),
    );
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn cache_is_dropped_when_options_change() {
        let (h, _d) = crate::integrations::helpers_ext::testutil::hub();
        let opts = |area: &str| json!({"area": area, "currency": "EUR"}).as_object().cloned().unwrap();
        let t = Utc::now();
        let slots = vec![Slot { start: t, end: t + Duration::minutes(15), value: 0.25 }];
        save_cached(&h, "nordpool/e1", &opts("NL"), &slots);
        assert_eq!(load_cached(&h, "nordpool/e1", &opts("NL")), slots);
        assert!(load_cached(&h, "nordpool/e1", &opts("DE-LU")).is_empty(), "zone changed: old prices not reused");
        // Untagged cache from older versions: ignored, no error.
        h.storage.set("nordpool/e2", &slots).unwrap();
        assert!(load_cached(&h, "nordpool/e2", &opts("NL")).is_empty());
    }
}
