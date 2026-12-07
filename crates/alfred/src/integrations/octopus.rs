//! `octopus_energy`: half-hourly Agile Octopus (UK) unit rates from Octopus
//! Energy's public product API (no account or API key: the region letter of
//! the tariff code is all it needs). Rates are pence per kWh; Alfred shows
//! GBP per kWh, with or without VAT.
//!
//! `sensor.octopus_agile_<region>` and the `energy.*` / `octopus_energy.*`
//! price services come from [`super::prices`].

use super::prices::{self, Feed, SensorSpec, Slot};
use super::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const API: &str = "https://api.octopus.energy/v1";
pub const DEFAULT_PRODUCT: &str = "AGILE-24-10-01";
/// Grid supply point regions (the letter at the end of the tariff code).
const REGIONS: &[&str] = &["A", "B", "C", "D", "E", "F", "G", "H", "J", "K", "L", "M", "N", "P"];
/// Next day's Agile rates are out around 16:00 UK time.
const PUBLISHED: (Tz, u32, u32) = (chrono_tz::Europe::London, 16, 0);

pub struct OctopusEnergy;

#[async_trait]
impl Integration for OctopusEnergy {
    fn domain(&self) -> &'static str {
        "octopus_energy"
    }
    fn name(&self) -> &'static str {
        "Electricity prices (Octopus Agile, UK)"
    }
    fn description(&self) -> &'static str {
        "Half-hourly Agile Octopus prices for today and tomorrow from the public Octopus API; lets heating and automations use cheap slots"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["region"],
            "properties": {
                "region": { "type": "string", "title": "Region", "enum": REGIONS, "description": "Last letter of your tariff code (E-1R-AGILE-…-C → C), or your DNO region: A East England, B East Midlands, C London, D North Wales & Mersey, E West Midlands, F North East, G North West, H Southern, J South East, K South Wales, L South West, M Yorkshire, N South Scotland, P North Scotland" },
                "product": { "type": "string", "title": "Product code", "default": DEFAULT_PRODUCT, "description": "Agile product code from your tariff" },
                "include_vat": { "type": "boolean", "title": "Include VAT", "default": true }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let region = ctx.opt_str("region").ok_or_else(|| anyhow!("region is required"))?.trim().to_uppercase();
        if !REGIONS.contains(&region.as_str()) {
            bail!("unknown region '{region}' (A–P)");
        }
        let product = ctx.opt_str("product").map(|p| p.trim().to_uppercase()).filter(|p| !p.is_empty()).unwrap_or_else(|| DEFAULT_PRODUCT.into());
        if !product.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            bail!("product code may only contain letters, digits and '-'");
        }
        let feed = Arc::new(Agile {
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build()?,
            url: format!("{}/products/{product}/electricity-tariffs/E-1R-{product}-{region}/standard-unit-rates/", ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()).trim_end_matches('/')),
            vat: ctx.opt_bool("include_vat").unwrap_or(true),
        });
        let mut extra = Map::new();
        extra.insert("region".into(), json!(region));
        extra.insert("tariff_code".into(), json!(format!("E-1R-{product}-{region}")));
        let spec = SensorSpec { name: format!("Octopus Agile {region}"), currency: "GBP".into(), attribution: "Prices: Octopus Energy", extra };
        prices::start(ctx, "octopus_energy", spec, feed)?;
        Ok(())
    }
}

struct Agile {
    client: reqwest::Client,
    url: String,
    vat: bool,
}

#[async_trait]
impl Feed for Agile {
    async fn fetch(&self, now: DateTime<Utc>) -> Result<Vec<Slot>> {
        let from = (now - Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let to = (now + Duration::days(2)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let r = self.client.get(&self.url).query(&[("period_from", from), ("period_to", to), ("page_size", "1500".into())]).send().await.map_err(|e| anyhow!("Octopus unreachable: {e}"))?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("unknown Octopus product or region");
        }
        if !r.status().is_success() {
            bail!("Octopus answered {}", r.status());
        }
        parse(&r.json().await?, self.vat)
    }
    fn published(&self) -> (Tz, u32, u32) {
        PUBLISHED
    }
}

fn parse(v: &Value, vat: bool) -> Result<Vec<Slot>> {
    let results = v["results"].as_array().ok_or_else(|| anyhow!("unexpected Octopus answer"))?;
    let t = |r: &Value, k: &str| r[k].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
    let key = if vat { "value_inc_vat" } else { "value_exc_vat" };
    Ok(prices::normalize(
        results
            .iter()
            // Fixed (non-Agile) rates have no valid_to; they are not time slots.
            .filter_map(|r| Some(Slot { start: t(r, "valid_from")?, end: t(r, "valid_to")?, value: prices::round5(r[key].as_f64()? / 100.0) }))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    #[tokio::test]
    async fn agile_rates() {
        let now = Utc::now();
        let base = now.date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc() - Duration::days(1);
        // Newest first, like the API; 30-minute slots over three days, cheap 02:00–04:00 UTC.
        let rows: Vec<Value> = (0..144)
            .rev()
            .map(|i| {
                let s = base + Duration::minutes(30 * i);
                let p = if (4..8).contains(&(i % 48)) { 5.0 } else { 25.0 };
                json!({"value_exc_vat": p, "value_inc_vat": p * 1.05, "valid_from": s.to_rfc3339(), "valid_to": (s + Duration::minutes(30)).to_rfc3339(), "payment_method": null})
            })
            .collect();
        let body = json!({"count": rows.len(), "next": null, "results": rows});
        let app = axum::Router::new().route(
            "/products/{p}/electricity-tariffs/{t}/standard-unit-rates/",
            axum::routing::get(move |axum::extract::Path((p, t)): axum::extract::Path<(String, String)>| {
                let body = body.clone();
                async move {
                    if p == "AGILE-24-10-01" && t == "E-1R-AGILE-24-10-01-C" {
                        Ok(axum::Json(body))
                    } else {
                        Err(axum::http::StatusCode::NOT_FOUND)
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let (h, _d) = hub();
        assert!(setup(&h, &OctopusEnergy, "octopus_energy", "o0", json!({"region": "Z"})).await.is_err());
        assert!(setup(&h, &OctopusEnergy, "octopus_energy", "o0", json!({"region": "C", "product": "../x"})).await.is_err());
        let _c = setup(&h, &OctopusEnergy, "octopus_energy", "o1", json!({"region": "c", "x_base_url": url})).await.unwrap();
        wait_for(|| state(&h, "sensor.octopus_agile_c").parse::<f64>().is_ok(), "price").await;
        assert_eq!(attr(&h, "sensor.octopus_agile_c", "unit_of_measurement"), json!("GBP/kWh"));
        assert_eq!(attr(&h, "sensor.octopus_agile_c", "tariff_code"), json!("E-1R-AGILE-24-10-01-C"));
        let r = call(&h, "energy", "get_prices", json!({"entity_id": "sensor.octopus_agile_c"})).await.unwrap();
        let p = r.response["prices"].as_array().unwrap().clone();
        assert_eq!(p.len(), 144);
        assert_eq!(p[0]["value"], json!(0.2625), "inc VAT, GBP, oldest first");
        let day = base + Duration::days(1);
        let r = call(&h, "octopus_energy", "cheapest_window", json!({"entity_id": "sensor.octopus_agile_c", "duration": 120, "from": day.to_rfc3339(), "to": (day + Duration::days(1)).to_rfc3339()})).await.unwrap();
        assert_eq!(r.response["start"], json!((day + Duration::hours(2)).to_rfc3339()));
        assert_eq!(r.response["average"], json!(0.0525));
    }
}
