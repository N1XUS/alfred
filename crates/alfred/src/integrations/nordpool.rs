//! `nordpool`: day-ahead electricity prices from Nord Pool (public data portal,
//! no account) for the Nordic, Baltic, German, Dutch, Belgian, French, Austrian
//! and Polish areas. Prices are per MWh on the exchange; Alfred shows them per
//! kWh with optional VAT and a fixed per-kWh surcharge (grid fees, energy tax),
//! so the number matches the bill closely enough to plan with.
//!
//! `sensor.nord_pool_<area>`: the price now; attributes `raw_today` /
//! `raw_tomorrow` (`[{start, end, value}]`, the shape the heating planner and
//! HA's nordpool cards read), today's min / max / average, `tomorrow_valid`.
//! Services: `nordpool.get_prices` and `nordpool.cheapest_window`
//! (`duration` minutes, optional `from` / `to` → start, end, average).

use super::{Integration, SetupCtx};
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

const API: &str = "https://dataportal-api.nordpoolgroup.com/api/DayAheadPrices";
pub const AREAS: &[&str] = &[
    "AT", "BE", "DE-LU", "DK1", "DK2", "EE", "FI", "FR", "LT", "LV", "NL", "NO1", "NO2", "NO3", "NO4", "NO5", "PL", "SE1", "SE2", "SE3", "SE4", "SYS",
];
const CURRENCIES: &[&str] = &["EUR", "DKK", "NOK", "PLN", "SEK"];

/// One delivery period (15 or 60 minutes) with the price per kWh as shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub value: f64,
}

pub struct NordPool;

#[async_trait]
impl Integration for NordPool {
    fn domain(&self) -> &'static str {
        "nordpool"
    }
    fn name(&self) -> &'static str {
        "Electricity prices (Nord Pool)"
    }
    fn description(&self) -> &'static str {
        "Hourly / quarter-hourly day-ahead electricity prices for today and tomorrow; lets heating and automations use cheap hours"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["area"],
            "properties": {
                "area": { "type": "string", "title": "Price area", "enum": AREAS },
                "currency": { "type": "string", "title": "Currency", "enum": CURRENCIES, "default": "EUR" },
                "vat_percent": { "type": "number", "title": "VAT (%)", "default": 0, "minimum": 0, "maximum": 50 },
                "surcharge": { "type": "number", "title": "Fixed surcharge per kWh", "description": "Grid fees, energy tax, supplier margin (added before VAT)", "default": 0 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let area = ctx.opt_str("area").ok_or_else(|| anyhow!("area is required"))?.to_uppercase();
        if !AREAS.contains(&area.as_str()) {
            bail!("unknown price area '{area}'");
        }
        let currency = ctx.opt_str("currency").unwrap_or_else(|| "EUR".into()).to_uppercase();
        if !CURRENCIES.contains(&currency.as_str()) {
            bail!("unsupported currency '{currency}'");
        }
        let calc = Calc { vat: ctx.opt_f64("vat_percent").unwrap_or(0.0), surcharge: ctx.opt_f64("surcharge").unwrap_or(0.0) };
        let base = ctx.opt_str("x_base_url").unwrap_or_else(|| API.into());
        let id = ctx.add_entity("price", "sensor", &format!("Nord Pool {area}"), None, None, None);
        let src = Arc::new(Prices { hub: ctx.hub.clone(), id, area: area.clone(), currency: currency.clone(), slots: Mutex::new(vec![]) });
        let key = format!("nordpool/{}", ctx.entry.entry_id);
        if let Some(cached) = ctx.hub.storage.get::<Vec<Slot>>(&key)? {
            *src.slots.lock() = cached;
        }
        src.publish();
        register_services(ctx);
        SOURCES.lock().insert(src.id.clone(), src.clone());
        let guard = Guard(src.id.clone());
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let _guard = guard;
            let client = match reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build() {
                Ok(c) => c,
                Err(e) => return tracing::error!("nordpool: {e:#}"),
            };
            let mut last_fetch: Option<DateTime<Utc>> = None;
            loop {
                let now = Utc::now();
                if needs_fetch(&src.slots.lock(), now, last_fetch) {
                    last_fetch = Some(now);
                    match fetch_days(&client, &base, &area, &currency, now, calc).await {
                        Ok(slots) if !slots.is_empty() => {
                            let _ = hub.storage.set(&key, &slots);
                            *src.slots.lock() = slots;
                        }
                        Ok(_) => tracing::warn!("nordpool {area}: no prices published"),
                        Err(e) => tracing::warn!("nordpool {area}: {e:#}"),
                    }
                }
                src.publish();
                // Wake at the next quarter hour (price boundaries are 15 or 60 min).
                let now = Utc::now();
                let next = 15 - (now.minute() % 15);
                let wait = if cfg!(test) { std::time::Duration::from_millis(50) } else { std::time::Duration::from_secs(next as u64 * 60 - now.second() as u64 + 1) };
                tokio::time::sleep(wait).await;
            }
        });
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct Calc {
    vat: f64,
    surcharge: f64,
}

impl Calc {
    /// Exchange price per MWh → shown price per kWh.
    fn kwh(&self, per_mwh: f64) -> f64 {
        let p = (per_mwh / 1000.0 + self.surcharge) * (1.0 + self.vat / 100.0);
        (p * 100_000.0).round() / 100_000.0
    }
}

/// Delivery date in CET/CEST (how Nord Pool labels days).
fn cet_date(t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&chrono_tz::Europe::Oslo).date_naive()
}

/// Fetch when: nothing for now, never fetched, hourly otherwise, every 15 min
/// after 12:45 CET while tomorrow is missing.
fn needs_fetch(slots: &[Slot], now: DateTime<Utc>, last: Option<DateTime<Utc>>) -> bool {
    let Some(last) = last else { return true };
    if !slots.iter().any(|s| s.start <= now && now < s.end) {
        return now - last >= Duration::minutes(15);
    }
    let tomorrow = cet_date(now).succ_opt();
    let has_tomorrow = slots.iter().any(|s| Some(cet_date(s.start)) == tomorrow);
    let cet = now.with_timezone(&chrono_tz::Europe::Oslo);
    if !has_tomorrow && (cet.hour() > 12 || (cet.hour() == 12 && cet.minute() >= 45)) {
        return now - last >= Duration::minutes(15);
    }
    now - last >= Duration::hours(1)
}

async fn fetch_days(client: &reqwest::Client, base: &str, area: &str, currency: &str, now: DateTime<Utc>, calc: Calc) -> Result<Vec<Slot>> {
    let today = cet_date(now);
    let mut out = vec![];
    for d in [today.pred_opt(), Some(today), today.succ_opt()].into_iter().flatten() {
        let resp = client
            .get(base)
            .query(&[("date", d.format("%Y-%m-%d").to_string()), ("market", "DayAhead".into()), ("deliveryArea", area.into()), ("currency", currency.into())])
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NO_CONTENT {
            continue; // not published yet
        }
        if !resp.status().is_success() {
            bail!("Nord Pool answered {} for {d}", resp.status());
        }
        let body = resp.text().await?;
        out.extend(parse(&body, area, calc)?);
    }
    out.sort_by_key(|s| s.start);
    out.dedup_by_key(|s| s.start);
    Ok(out)
}

fn parse(body: &str, area: &str, calc: Calc) -> Result<Vec<Slot>> {
    let v: Value = serde_json::from_str(body)?;
    let entries = v.get("multiAreaEntries").and_then(Value::as_array).ok_or_else(|| anyhow!("unexpected Nord Pool answer"))?;
    let t = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
    Ok(entries
        .iter()
        .filter_map(|e| {
            let p = e.pointer(&format!("/entryPerArea/{area}")).and_then(Value::as_f64)?;
            Some(Slot { start: t(e, "deliveryStart")?, end: t(e, "deliveryEnd")?, value: calc.kwh(p) })
        })
        .collect())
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
            best = Some((start, end, (avg * 100_000.0).round() / 100_000.0));
        }
    }
    best
}

struct Prices {
    hub: Arc<Hub>,
    id: String,
    area: String,
    currency: String,
    slots: Mutex<Vec<Slot>>,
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
    fn publish(&self) {
        let slots = self.slots.lock().clone();
        let now = Utc::now();
        let tz = self.hub.core_config().tz();
        let today = now.with_timezone(&tz).date_naive();
        let day = |d: NaiveDate| -> Vec<&Slot> { slots.iter().filter(|s| s.start.with_timezone(&tz).date_naive() == d).collect() };
        let (t0, t1) = (day(today), today.succ_opt().map(day).unwrap_or_default());
        let mut a = Map::new();
        a.insert("friendly_name".into(), json!(format!("Nord Pool {}", self.area)));
        a.insert("unit_of_measurement".into(), json!(format!("{}/kWh", self.currency)));
        a.insert("state_class".into(), json!("measurement"));
        a.insert("icon".into(), json!("mdi:cash"));
        a.insert("area".into(), json!(self.area));
        a.insert("currency".into(), json!(self.currency));
        a.insert("raw_today".into(), json!(t0.iter().map(|s| slot_json(s)).collect::<Vec<_>>()));
        a.insert("raw_tomorrow".into(), json!(t1.iter().map(|s| slot_json(s)).collect::<Vec<_>>()));
        a.insert("tomorrow_valid".into(), json!(!t1.is_empty()));
        if !t0.is_empty() {
            let vals: Vec<f64> = t0.iter().map(|s| s.value).collect();
            a.insert("min".into(), json!(vals.iter().cloned().fold(f64::INFINITY, f64::min)));
            a.insert("max".into(), json!(vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max)));
            a.insert("average".into(), json!(((vals.iter().sum::<f64>() / vals.len() as f64) * 100_000.0).round() / 100_000.0));
        }
        a.insert("attribution".into(), json!("Day-ahead prices: Nord Pool"));
        let st = match slots.iter().find(|s| s.start <= now && now < s.end) {
            Some(s) => crate::integrations::demo::fmt_num(s.value),
            None => crate::core::STATE_UNKNOWN.into(),
        };
        self.hub.set_state(&self.id, &st, a, Context::new());
    }
}

fn source(call: &ServiceCall) -> Result<Arc<Prices>> {
    let all = SOURCES.lock();
    match call.get_str("entity_id").or_else(|| call.entity_ids.first().map(String::as_str)) {
        Some(id) => all.get(id).cloned().ok_or_else(|| anyhow!("{id} is not a Nord Pool price sensor")),
        None if all.len() == 1 => Ok(all.values().next().cloned().unwrap_or_else(|| unreachable!())),
        None => bail!("entity_id required (the Nord Pool price sensor)"),
    }
}

fn parse_when(call: &ServiceCall, k: &str, tz: Tz) -> Result<Option<DateTime<Utc>>> {
    match call.data.get(k).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => crate::integrations::calendar::parse_datetime(v, tz).map(Some),
    }
}

fn register_services(ctx: &mut SetupCtx) {
    if ctx.hub.services.handler("nordpool", "get_prices").is_some() {
        return;
    }
    ctx.hub.register_service(
        "nordpool",
        "get_prices",
        "Get prices",
        "Price per kWh for each delivery period today and tomorrow",
        json!({ "entity_id": { "description": "Nord Pool price sensor (optional with one area)" } }),
        crate::service_fn!(|_hub, call| {
            let p = source(&call)?;
            let slots = p.slots.lock().clone();
            Ok(json!({ "unit": format!("{}/kWh", p.currency), "prices": slots.iter().map(slot_json).collect::<Vec<_>>() }))
        }),
    );
    ctx.hub.register_service(
        "nordpool",
        "cheapest_window",
        "Cheapest window",
        "Cheapest continuous period of the given length (e.g. to run the dishwasher or charge the car)",
        json!({
            "duration": { "description": "Length in minutes", "example": 120, "required": true },
            "from": { "description": "Earliest start (default now)", "example": "2026-12-07T18:00:00" },
            "to": { "description": "Must end by (default: end of known prices)", "example": "2026-12-08T07:00:00" },
            "entity_id": { "description": "Nord Pool price sensor (optional with one area)" }
        }),
        crate::service_fn!(|hub, call| {
            let p = source(&call)?;
            let tz = hub.core_config().tz();
            let minutes = call.data.get("duration").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("duration (minutes) required"))? as i64;
            let slots = p.slots.lock().clone();
            let from = parse_when(&call, "from", tz)?.unwrap_or_else(Utc::now);
            let to = parse_when(&call, "to", tz)?.or_else(|| slots.last().map(|s| s.end)).ok_or_else(|| anyhow!("no prices known yet"))?;
            match cheapest_window(&slots, minutes, from, to) {
                Some((s, e, avg)) => Ok(json!({ "start": s.to_rfc3339(), "end": e.to_rfc3339(), "average": avg, "unit": format!("{}/kWh", p.currency) })),
                None => bail!("no {minutes}-minute window with known prices between {from} and {to}"),
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    fn day(date: &str, quarter: bool, base: f64) -> String {
        let start = format!("{date}T00:00:00+01:00").parse::<DateTime<chrono::FixedOffset>>().unwrap().with_timezone(&Utc);
        let (n, step) = if quarter { (96, 15) } else { (24, 60) };
        let entries: Vec<Value> = (0..n)
            .map(|i| {
                let s = start + Duration::minutes(step * i);
                let hour = (step * i) / 60;
                // cheap at night (02–05), expensive at 18–20
                let p = base + if (2..5).contains(&hour) { -60.0 } else if (18..20).contains(&hour) { 120.0 } else { 0.0 };
                json!({"deliveryStart": s.to_rfc3339(), "deliveryEnd": (s + Duration::minutes(step)).to_rfc3339(), "entryPerArea": {"NL": p, "BE": 1.0}})
            })
            .collect();
        json!({"deliveryDateCET": date, "market": "DayAhead", "currency": "EUR", "multiAreaEntries": entries}).to_string()
    }

    #[test]
    fn parse_and_calc() {
        let calc = Calc { vat: 21.0, surcharge: 0.1 };
        let slots = parse(&day("2026-12-07", true, 100.0), "NL", calc).unwrap();
        assert_eq!(slots.len(), 96);
        assert!((slots[0].value - (0.1 + 0.1) * 1.21).abs() < 1e-9, "{}", slots[0].value);
        assert_eq!(slots[1].start - slots[0].start, Duration::minutes(15));
        assert!(parse("{}", "NL", calc).is_err());
    }

    #[test]
    fn cheapest() {
        let slots = parse(&day("2026-12-07", true, 100.0), "NL", Calc { vat: 0.0, surcharge: 0.0 }).unwrap();
        let from = slots[0].start;
        let to = slots.last().unwrap().end;
        let (s, e, avg) = cheapest_window(&slots, 120, from, to).unwrap();
        assert_eq!(s, from + Duration::hours(2), "02:00 CET");
        assert_eq!(e - s, Duration::hours(2));
        assert!((avg - 0.04).abs() < 1e-9);
        // window must fit before `to`
        assert!(cheapest_window(&slots, 120, from, from + Duration::minutes(90)).is_none());
        // starting mid-slot is allowed
        let (s, _, _) = cheapest_window(&slots, 30, from + Duration::minutes(130), to).unwrap();
        assert_eq!(s, from + Duration::minutes(130));
    }

    #[test]
    fn fetch_schedule() {
        let now = "2026-12-07T14:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let today = parse(&day("2026-12-07", false, 100.0), "NL", Calc { vat: 0.0, surcharge: 0.0 }).unwrap();
        assert!(needs_fetch(&today, now, None));
        assert!(!needs_fetch(&today, now, Some(now - Duration::minutes(5))));
        assert!(needs_fetch(&today, now, Some(now - Duration::minutes(16))), "tomorrow missing after 12:45 CET");
        let mut both = today.clone();
        both.extend(parse(&day("2026-12-08", false, 100.0), "NL", Calc { vat: 0.0, surcharge: 0.0 }).unwrap());
        assert!(!needs_fetch(&both, now, Some(now - Duration::minutes(16))));
        assert!(needs_fetch(&both, now, Some(now - Duration::minutes(61))));
    }

    #[tokio::test]
    async fn sensor_and_services() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let today = cet_date(Utc::now());
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let date = req.split("date=").nth(1).map(|s| s[..10].to_owned()).unwrap_or_default();
                let resp = if date == today.to_string() {
                    let body = day(&date, true, 80.0);
                    format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                } else {
                    "HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_owned()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let (h, _d) = hub();
        let _c = setup(&h, &NordPool, "nordpool", "n1", json!({"area": "nl", "x_base_url": format!("http://127.0.0.1:{port}/api/DayAheadPrices")})).await.unwrap();
        wait_for(|| state(&h, "sensor.nord_pool_nl").parse::<f64>().is_ok(), "price").await;
        assert_eq!(attr(&h, "sensor.nord_pool_nl", "unit_of_measurement"), json!("EUR/kWh"));
        assert_eq!(attr(&h, "sensor.nord_pool_nl", "tomorrow_valid"), json!(false));
        let r = call(&h, "nordpool", "get_prices", json!({})).await.unwrap();
        assert_eq!(r.response["prices"].as_array().unwrap().len(), 96);
        let r = call(&h, "nordpool", "cheapest_window", json!({"duration": 60, "from": format!("{today}T00:00:00+01:00"), "to": format!("{today}T23:59:00+01:00")})).await.unwrap();
        assert!(r.response["start"].as_str().unwrap().contains("T01:00:00"), "{:?}", r.response);
        // The heating planner reads the same attributes.
        let st = h.states.get("sensor.nord_pool_nl").unwrap();
        assert!(!crate::integrations::heating::tariff::sensor_points(&st).is_empty());
        assert!(setup(&h, &NordPool, "nordpool", "n2", json!({"area": "XX"})).await.is_err());
    }
}
