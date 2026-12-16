//! `tibber`: the electricity prices of a Tibber contract (total price per kWh
//! incl. energy tax and VAT as billed, hourly or quarter-hourly) from the
//! Tibber API with a personal access token (developer.tibber.com). Only the
//! price info is read: no address, consumption or account details.
//!
//! `sensor.tibber_<home>` and the `energy.*` / `tibber.*` price services come
//! from [`super::prices`].

use super::prices::{self, Feed, SensorSpec, Slot};
use super::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const API: &str = "https://api.tibber.com/v1-beta/gql";
/// Tomorrow's prices are out around 13:00 CET.
const PUBLISHED: (Tz, u32, u32) = (chrono_tz::Europe::Oslo, 13, 0);

pub struct Tibber;

const META: Meta = Meta::new(
    "tibber",
    "Electricity prices (Tibber)",
    "Your Tibber contract's prices for today and tomorrow (as billed, incl. tax); lets heating and automations use cheap hours",
);

#[async_trait]
impl Integration for Tibber {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["access_token"],
            "properties": {
                "access_token": { "type": "string", "title": "Personal access token", "format": "password", "description": "developer.tibber.com → Access token" },
                "home": { "type": "string", "title": "Home", "description": "Nickname or ID of the home (default: the first one with a contract)" },
                "resolution": { "type": "string", "title": "Price resolution", "enum": ["quarter_hourly", "hourly"], "default": "quarter_hourly" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let token = ctx.opt_str("access_token").ok_or_else(|| anyhow!("access_token is required"))?;
        let quarter = ctx.opt_str("resolution").as_deref() != Some("hourly");
        let feed = Arc::new(Api {
            client: crate::integrations::public_http().clone(),
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()),
            token,
            home: ctx.opt_str("home"),
            quarter,
        });
        // Fail the setup on a wrong token / home; prices come from the loop.
        let (home, currency, slots) = feed.query().await?;
        let mut extra = Map::new();
        extra.insert("home".into(), json!(home));
        let spec = SensorSpec { name: format!("Tibber {home}"), currency, attribution: "Prices: Tibber", extra };
        let src = prices::start(ctx, "tibber", spec, feed)?;
        if !slots.is_empty() {
            *src.slots.lock() = slots;
            src.publish();
        }
        Ok(())
    }
}

struct Api {
    client: reqwest::Client,
    base: String,
    token: String,
    home: Option<String>,
    quarter: bool,
}

impl Api {
    /// (home name, currency, slots).
    async fn query(&self) -> Result<(String, String, Vec<Slot>)> {
        let res = if self.quarter { "QUARTER_HOURLY" } else { "HOURLY" };
        let q = format!("{{ viewer {{ homes {{ id appNickname currentSubscription {{ priceInfo(resolution: {res}) {{ today {{ total startsAt currency }} tomorrow {{ total startsAt currency }} }} }} }} }} }}");
        let r = self
            .client
            .post(&self.base)
            .timeout(std::time::Duration::from_secs(30))
            .bearer_auth(&self.token)
            .json(&json!({ "query": q }))
            .send()
            .await
            .map_err(|e| anyhow!("Tibber unreachable: {e}"))?;
        let st = r.status();
        if st == reqwest::StatusCode::UNAUTHORIZED || st == reqwest::StatusCode::FORBIDDEN {
            bail!("Tibber refused the access token");
        }
        if !st.is_success() {
            bail!("Tibber answered {st}");
        }
        let v: Value = r.json().await?;
        if let Some(e) = v["errors"].as_array().and_then(|a| a.first()) {
            bail!("Tibber: {}", e["message"].as_str().unwrap_or("query failed").chars().take(200).collect::<String>());
        }
        parse(&v, self.home.as_deref(), if self.quarter { 15 } else { 60 })
    }
}

#[async_trait]
impl Feed for Api {
    async fn fetch(&self, _now: DateTime<Utc>) -> Result<Vec<Slot>> {
        Ok(self.query().await?.2)
    }
    fn published(&self) -> (Tz, u32, u32) {
        PUBLISHED
    }
}

fn parse(v: &Value, wanted: Option<&str>, step_min: i64) -> Result<(String, String, Vec<Slot>)> {
    let homes = v.pointer("/data/viewer/homes").and_then(Value::as_array).ok_or_else(|| anyhow!("unexpected Tibber answer"))?;
    let has_sub = |h: &&Value| h["currentSubscription"].is_object();
    let home = match wanted.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => {
            homes.iter().find(|h| h["id"].as_str() == Some(w) || h["appNickname"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(w))).ok_or_else(|| {
                let names: Vec<&str> = homes.iter().filter_map(|h| h["appNickname"].as_str().or(h["id"].as_str())).collect();
                anyhow!("no Tibber home '{w}' (homes: {})", names.join(", "))
            })?
        }
        None => homes.iter().find(has_sub).or(homes.first()).ok_or_else(|| anyhow!("this Tibber account has no homes"))?,
    };
    if !has_sub(&home) {
        bail!("this Tibber home has no active contract");
    }
    let name = home["appNickname"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or("home").trim().to_owned();
    let info = &home["currentSubscription"]["priceInfo"];
    let mut currency = None;
    let mut out = vec![];
    for day in ["today", "tomorrow"] {
        for p in info[day].as_array().into_iter().flatten() {
            let (Some(total), Some(start)) = (p["total"].as_f64(), p["startsAt"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok())) else { continue };
            currency = currency.or_else(|| p["currency"].as_str().map(str::to_owned));
            let start = start.with_timezone(&Utc);
            out.push(Slot { start, end: start + Duration::minutes(step_min), value: prices::round5(total) });
        }
    }
    Ok((name, currency.unwrap_or_else(|| "EUR".into()), prices::normalize(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;

    fn answer(today: chrono::NaiveDate) -> Value {
        let start = |q: i64| {
            (today.and_hms_opt(0, 0, 0).unwrap().and_utc() - Duration::hours(1) + Duration::minutes(15 * q))
                .with_timezone(&chrono::FixedOffset::east_opt(3600).unwrap())
                .to_rfc3339()
        };
        let quarters: Vec<Value> =
            (0..96).map(|q| json!({"total": if (8..16).contains(&q) { 0.1 } else { 0.3 }, "startsAt": start(q), "currency": "SEK"})).collect();
        json!({"data": {"viewer": {"homes": [
            {"id": "h-0", "appNickname": "Cabin", "currentSubscription": null},
            {"id": "h-1", "appNickname": "Villa", "currentSubscription": {"priceInfo": {"today": quarters, "tomorrow": []}}}
        ]}}})
    }

    #[test]
    fn parse_homes() {
        let today = Utc::now().date_naive();
        let v = answer(today);
        let (name, cur, slots) = parse(&v, None, 15).unwrap();
        assert_eq!((name.as_str(), cur.as_str(), slots.len()), ("Villa", "SEK", 96));
        assert_eq!(slots[1].start - slots[0].start, Duration::minutes(15));
        assert_eq!(slots[0].end, slots[1].start);
        assert!(parse(&v, Some("villa"), 15).is_ok());
        assert!(parse(&v, Some("h-1"), 15).is_ok());
        assert!(parse(&v, Some("Cabin"), 15).unwrap_err().to_string().contains("no active contract"));
        assert!(parse(&v, Some("Castle"), 15).unwrap_err().to_string().contains("Cabin, Villa"));
        assert!(parse(&json!({"data": null}), None, 15).is_err());
    }

    #[tokio::test]
    async fn sensor_and_cheapest_window() {
        let today = Utc::now().date_naive();
        let body = answer(today);
        let app = axum::Router::new().route(
            "/gql",
            axum::routing::post(move |h: HeaderMap, axum::Json(q): axum::Json<Value>| {
                let body = body.clone();
                async move {
                    if h.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer tok") {
                        return axum::http::StatusCode::UNAUTHORIZED.into_response();
                    }
                    assert!(q["query"].as_str().unwrap().contains("QUARTER_HOURLY"));
                    axum::Json(body).into_response()
                }
            }),
        );
        let base = format!("{}/gql", crate::testkit::serve_url(app).await);
        let (h, _d) = hub();
        let err = setup(&h, &Tibber, "tibber", "t0", json!({"access_token": "bad", "x_base_url": base})).await.err().unwrap();
        assert!(err.to_string().contains("refused"), "{err:#}");
        let _c = setup(&h, &Tibber, "tibber", "t1", json!({"access_token": "tok", "x_base_url": base})).await.unwrap();
        assert_eq!(attr(&h, "sensor.tibber_villa", "unit_of_measurement"), json!("SEK/kWh"));
        let r = call(&h, "energy", "get_prices", json!({"entity_id": "sensor.tibber_villa"})).await.unwrap();
        assert_eq!(r.response["prices"].as_array().map(Vec::len), Some(96));
        let r = call(
            &h,
            "tibber",
            "cheapest_window",
            json!({"entity_id": "sensor.tibber_villa", "duration": 60, "from": format!("{today}T00:00:00Z"), "to": format!("{today}T22:00:00Z")}),
        )
        .await
        .unwrap();
        assert!(r.response["start"].as_str().unwrap().starts_with(&format!("{today}T01:00:00")), "cheap quarters 8–16 start at 01:00 UTC: {:?}", r.response);
        assert_eq!(r.response["average"], json!(0.1));
        let st = h.states.get("sensor.tibber_villa").unwrap();
        assert!(!crate::integrations::heating::tariff::sensor_points(&st).is_empty());
    }
}
