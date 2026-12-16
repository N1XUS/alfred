//! `nordpool`: day-ahead electricity prices from Nord Pool (public data portal,
//! no account) for the Nordic, Baltic, German, Dutch, Belgian, French, Austrian
//! and Polish areas. Prices are per MWh on the exchange; Alfred shows them per
//! kWh with optional VAT and a fixed per-kWh surcharge (grid fees, energy tax),
//! so the number matches the bill closely enough to plan with.
//!
//! `sensor.nord_pool_<area>` and the `energy.*` / `nordpool.*` price services
//! come from [`super::prices`].

use super::prices::{self, Feed, SensorSpec, Slot};
use super::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const API: &str = "https://dataportal-api.nordpoolgroup.com/api/DayAheadPrices";
pub const AREAS: &[&str] =
    &["AT", "BE", "DE-LU", "DK1", "DK2", "EE", "FI", "FR", "LT", "LV", "NL", "NO1", "NO2", "NO3", "NO4", "NO5", "PL", "SE1", "SE2", "SE3", "SE4", "SYS"];
const CURRENCIES: &[&str] = &["EUR", "DKK", "NOK", "PLN", "SEK"];
/// Day-ahead results are out around 12:45 CET.
const PUBLISHED: (Tz, u32, u32) = (chrono_tz::Europe::Oslo, 12, 45);

pub struct NordPool;

const META: Meta = Meta::new(
    "nordpool",
    "Electricity prices (Nord Pool)",
    "Hourly / quarter-hourly day-ahead electricity prices for today and tomorrow; lets heating and automations use cheap hours",
);

#[async_trait]
impl Integration for NordPool {
    fn meta(&self) -> &Meta {
        &META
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
        let client = crate::integrations::public_http().clone();
        let mut extra = Map::new();
        extra.insert("area".into(), json!(area));
        let spec = SensorSpec { name: format!("Nord Pool {area}"), currency: currency.clone(), attribution: "Day-ahead prices: Nord Pool", extra };
        prices::start(ctx, "nordpool", spec, Arc::new(Pool { client, base, area, currency, calc }))?;
        Ok(())
    }
}

struct Pool {
    client: reqwest::Client,
    base: String,
    area: String,
    currency: String,
    calc: Calc,
}

#[async_trait]
impl Feed for Pool {
    async fn fetch(&self, now: DateTime<Utc>) -> Result<Vec<Slot>> {
        fetch_days(&self.client, &self.base, &self.area, &self.currency, now, self.calc).await
    }
    fn published(&self) -> (Tz, u32, u32) {
        PUBLISHED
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
        prices::round5((per_mwh / 1000.0 + self.surcharge) * (1.0 + self.vat / 100.0))
    }
}

/// Delivery date in CET/CEST (how Nord Pool labels days).
fn cet_date(t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&chrono_tz::Europe::Oslo).date_naive()
}

async fn fetch_days(client: &reqwest::Client, base: &str, area: &str, currency: &str, now: DateTime<Utc>, calc: Calc) -> Result<Vec<Slot>> {
    let today = cet_date(now);
    let mut out = vec![];
    for d in [today.pred_opt(), Some(today), today.succ_opt()].into_iter().flatten() {
        let resp = client
            .get(base)
            .timeout(std::time::Duration::from_secs(30))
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
    Ok(prices::normalize(out))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use crate::integrations::prices::{cheapest_window, needs_fetch};
    use chrono::Duration;

    fn day(date: &str, quarter: bool, base: f64) -> String {
        let start = format!("{date}T00:00:00+01:00").parse::<DateTime<chrono::FixedOffset>>().unwrap().with_timezone(&Utc);
        let (n, step) = if quarter { (96, 15) } else { (24, 60) };
        let entries: Vec<Value> = (0..n)
            .map(|i| {
                let s = start + Duration::minutes(step * i);
                let hour = (step * i) / 60;
                // cheap at night (02–05), expensive at 18–20
                let p = base
                    + if (2..5).contains(&hour) {
                        -60.0
                    } else if (18..20).contains(&hour) {
                        120.0
                    } else {
                        0.0
                    };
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
        assert!(needs_fetch(&today, now, None, PUBLISHED));
        assert!(!needs_fetch(&today, now, Some(now - Duration::minutes(5)), PUBLISHED));
        assert!(needs_fetch(&today, now, Some(now - Duration::minutes(16)), PUBLISHED), "tomorrow missing after 12:45 CET");
        let mut both = today.clone();
        both.extend(parse(&day("2026-12-08", false, 100.0), "NL", Calc { vat: 0.0, surcharge: 0.0 }).unwrap());
        assert!(!needs_fetch(&both, now, Some(now - Duration::minutes(16)), PUBLISHED));
        assert!(needs_fetch(&both, now, Some(now - Duration::minutes(61)), PUBLISHED));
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
        let _c =
            setup(&h, &NordPool, "nordpool", "n1", json!({"area": "nl", "x_base_url": format!("http://127.0.0.1:{port}/api/DayAheadPrices")})).await.unwrap();
        wait_for(|| state(&h, "sensor.nord_pool_nl").parse::<f64>().is_ok(), "price").await;
        assert_eq!(attr(&h, "sensor.nord_pool_nl", "unit_of_measurement"), json!("EUR/kWh"));
        assert_eq!(attr(&h, "sensor.nord_pool_nl", "tomorrow_valid"), json!(false));
        let r = call(&h, "nordpool", "get_prices", json!({"entity_id": "sensor.nord_pool_nl"})).await.unwrap();
        assert_eq!(r.response["prices"].as_array().unwrap().len(), 96);
        let r = call(
            &h,
            "nordpool",
            "cheapest_window",
            json!({"entity_id": "sensor.nord_pool_nl", "duration": 60, "from": format!("{today}T00:00:00+01:00"), "to": format!("{today}T23:59:00+01:00")}),
        )
        .await
        .unwrap();
        assert!(r.response["start"].as_str().unwrap().contains("T01:00:00"), "{:?}", r.response);
        // The heating planner reads the same attributes.
        let st = h.states.get("sensor.nord_pool_nl").unwrap();
        assert!(!crate::integrations::heating::tariff::sensor_points(&st).is_empty());
        // Same services under energy.*.
        let r = call(&h, "energy", "get_prices", json!({"entity_id": "sensor.nord_pool_nl"})).await.unwrap();
        assert_eq!(r.response["prices"].as_array().unwrap().len(), 96);
        assert!(setup(&h, &NordPool, "nordpool", "n2", json!({"area": "XX"})).await.is_err());
    }
}
