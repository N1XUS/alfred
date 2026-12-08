//! `entsoe`: day-ahead electricity prices from the ENTSO-E Transparency
//! Platform (free; needs a personal security token, requested by e-mail to
//! the ENTSO-E helpdesk after registering) for most European bidding zones.
//! Prices are per MWh on the exchange; Alfred shows them per kWh with optional
//! VAT and a fixed per-kWh surcharge, like `nordpool`.
//!
//! `sensor.entso_e_<zone>` and the `energy.*` / `entsoe.*` price services come
//! from [`super::prices`].

use super::prices::{self, Feed, SensorSpec, Slot};
use super::upnp::xml;
use super::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const API: &str = "https://web-api.tp.entsoe.eu/api";
/// Bidding zones: (code shown in the form, EIC code of the zone).
/// EIC codes as listed by the ENTSO-E Transparency Platform (Areas).
pub const ZONES: &[(&str, &str)] = &[
    ("AT", "10YAT-APG------L"),
    ("BE", "10YBE----------2"),
    ("BG", "10YCA-BULGARIA-R"),
    ("CH", "10YCH-SWISSGRIDZ"),
    ("CZ", "10YCZ-CEPS-----N"),
    ("DE-LU", "10Y1001A1001A82H"),
    ("DK1", "10YDK-1--------W"),
    ("DK2", "10YDK-2--------M"),
    ("EE", "10Y1001A1001A39I"),
    ("ES", "10YES-REE------0"),
    ("FI", "10YFI-1--------U"),
    ("FR", "10YFR-RTE------C"),
    ("GR", "10YGR-HTSO-----Y"),
    ("HR", "10YHR-HEP------M"),
    ("HU", "10YHU-MAVIR----U"),
    ("IE-SEM", "10Y1001A1001A59C"),
    ("IT-North", "10Y1001A1001A73I"),
    ("LT", "10YLT-1001A0008Q"),
    ("LV", "10YLV-1001A00074"),
    ("NL", "10YNL----------L"),
    ("NO1", "10YNO-1--------2"),
    ("NO2", "10YNO-2--------T"),
    ("NO3", "10YNO-3--------J"),
    ("NO4", "10YNO-4--------9"),
    ("NO5", "10Y1001A1001A48H"),
    ("PL", "10YPL-AREA-----S"),
    ("PT", "10YPT-REN------W"),
    ("RO", "10YRO-TEL------P"),
    ("SE1", "10Y1001A1001A44P"),
    ("SE2", "10Y1001A1001A45N"),
    ("SE3", "10Y1001A1001A46L"),
    ("SE4", "10Y1001A1001A47J"),
    ("SI", "10YSI-ELES-----O"),
    ("SK", "10YSK-SEPS-----K"),
];

/// Name shown in the form for a bidding-zone code.
fn zone_label(code: &str) -> &'static str {
    match code {
        "AT" => "Austria",
        "BE" => "Belgium",
        "BG" => "Bulgaria",
        "CH" => "Switzerland",
        "CZ" => "Czechia",
        "DE-LU" => "Germany + Luxembourg",
        "DK1" => "Denmark West (DK1)",
        "DK2" => "Denmark East (DK2)",
        "EE" => "Estonia",
        "ES" => "Spain",
        "FI" => "Finland",
        "FR" => "France",
        "GR" => "Greece",
        "HR" => "Croatia",
        "HU" => "Hungary",
        "IE-SEM" => "Ireland + Northern Ireland (SEM)",
        "IT-North" => "Italy North",
        "LT" => "Lithuania",
        "LV" => "Latvia",
        "NL" => "Netherlands",
        "NO1" => "Norway Oslo (NO1)",
        "NO2" => "Norway Kristiansand (NO2)",
        "NO3" => "Norway Trondheim (NO3)",
        "NO4" => "Norway Tromsø (NO4)",
        "NO5" => "Norway Bergen (NO5)",
        "PL" => "Poland",
        "PT" => "Portugal",
        "RO" => "Romania",
        "SE1" => "Sweden Luleå (SE1)",
        "SE2" => "Sweden Sundsvall (SE2)",
        "SE3" => "Sweden Stockholm (SE3)",
        "SE4" => "Sweden Malmö (SE4)",
        "SI" => "Slovenia",
        "SK" => "Slovakia",
        _ => "",
    }
}

/// Day-ahead results are on the platform around 13:00 CET.
const PUBLISHED: (Tz, u32, u32) = (chrono_tz::Europe::Brussels, 13, 0);

/// An answer that retrying will not fix (token refused, bad request).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Rejected(String);

pub struct Entsoe;

#[async_trait]
impl Integration for Entsoe {
    fn domain(&self) -> &'static str {
        "entsoe"
    }
    fn name(&self) -> &'static str {
        "Electricity prices (ENTSO-E)"
    }
    fn description(&self) -> &'static str {
        "Day-ahead electricity prices for most European bidding zones from the ENTSO-E Transparency Platform (free token); lets heating and automations use cheap hours"
    }
    fn config_schema(&self) -> Value {
        let zones: Vec<&str> = ZONES.iter().map(|(z, _)| *z).collect();
        let labels: Vec<&str> = ZONES.iter().map(|(z, _)| zone_label(z)).collect();
        json!({
            "type": "object",
            "required": ["security_token", "zone"],
            "properties": {
                "security_token": { "type": "string", "title": "Security token", "format": "password", "description": "transparency.entsoe.eu → My account settings → Web API security token (ask the ENTSO-E helpdesk for API access first)" },
                "zone": { "type": "string", "title": "Bidding zone", "enum": zones, "enumNames": labels },
                "vat_percent": { "type": "number", "title": "VAT (%)", "default": 0, "minimum": 0, "maximum": 50 },
                "surcharge": { "type": "number", "title": "Fixed surcharge per kWh", "description": "Grid fees, energy tax, supplier margin (added before VAT)", "default": 0 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let token = ctx.opt_str("security_token").map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).ok_or_else(|| anyhow!("security_token is required"))?;
        let wanted = ctx.opt_str("zone").ok_or_else(|| anyhow!("zone is required"))?;
        let (zone, eic) = ZONES.iter().find(|(z, _)| z.eq_ignore_ascii_case(wanted.trim())).copied().ok_or_else(|| anyhow!("unknown bidding zone '{wanted}'"))?;
        let calc = Calc { vat: ctx.opt_f64("vat_percent").unwrap_or(0.0), surcharge: ctx.opt_f64("surcharge").unwrap_or(0.0) };
        let feed = Arc::new(Api {
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build()?,
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()),
            token,
            eic,
            calc,
        });
        // Fail the setup on a refused token; a network hiccup only delays the prices.
        let first = match feed.query(Utc::now()).await {
            Ok((cur, slots)) => Some((cur, slots)),
            Err(e) if e.downcast_ref::<Rejected>().is_some() => return Err(e),
            Err(e) => {
                tracing::warn!("entsoe {zone}: {e:#}");
                None
            }
        };
        let mut extra = Map::new();
        extra.insert("zone".into(), json!(zone));
        extra.insert("eic".into(), json!(eic));
        let currency = first.as_ref().map(|(c, _)| c.clone()).unwrap_or_else(|| "EUR".into());
        let spec = SensorSpec { name: format!("ENTSO-E {zone}"), currency, attribution: "Day-ahead prices: ENTSO-E Transparency Platform", extra };
        let src = prices::start(ctx, "entsoe", spec, feed)?;
        if let Some((_, slots)) = first.filter(|(_, s)| !s.is_empty()) {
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
    eic: &'static str,
    calc: Calc,
}

impl Api {
    /// (currency, slots) from yesterday to the end of tomorrow in any European zone.
    async fn query(&self, now: DateTime<Utc>) -> Result<(String, Vec<Slot>)> {
        let day = now.date_naive().and_hms_opt(0, 0, 0).unwrap_or_default().and_utc();
        let (from, to) = (day - Duration::days(1), day + Duration::days(3));
        let fmt = |t: DateTime<Utc>| t.format("%Y%m%d%H%M").to_string();
        let r = self
            .client
            .get(&self.base)
            .query(&[
                ("securityToken", self.token.as_str()),
                ("documentType", "A44"),
                ("in_Domain", self.eic),
                ("out_Domain", self.eic),
                ("periodStart", &fmt(from)),
                ("periodEnd", &fmt(to)),
            ])
            .send()
            .await
            // reqwest's error text includes the URL (and so the token): keep it out.
            .map_err(|e| anyhow!("ENTSO-E unreachable: {}", e.without_url()))?;
        let st = r.status();
        let body = r.text().await.map_err(|e| anyhow!("ENTSO-E: {}", e.without_url()))?;
        parse_answer(st.as_u16(), &body, self.calc)
    }
}

#[async_trait]
impl Feed for Api {
    async fn fetch(&self, now: DateTime<Utc>) -> Result<Vec<Slot>> {
        Ok(self.query(now).await?.1)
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

/// Status + body → (currency, slots). "No matching data" (e.g. tomorrow not
/// published yet) is an empty result, not an error.
fn parse_answer(status: u16, body: &str, calc: Calc) -> Result<(String, Vec<Slot>)> {
    let root = xml::parse(body).ok();
    let reason = root.as_ref().filter(|r| r.name.eq_ignore_ascii_case("Acknowledgement_MarketDocument")).map(|r| {
        let mut all = vec![];
        r.find_all("Reason", &mut all);
        let text: Vec<&str> = all.iter().filter_map(|x| x.child_text("text")).filter(|t| !t.is_empty()).collect();
        if text.is_empty() {
            "no reason given".to_owned()
        } else {
            text.join("; ").chars().take(300).collect()
        }
    });
    match (status, reason) {
        (401 | 403, _) => Err(Rejected("ENTSO-E refused the security token".into()).into()),
        (429, _) => bail!("ENTSO-E rate limit reached, retrying later"),
        (_, Some(r)) if r.to_ascii_lowercase().contains("no matching data") => Ok(("EUR".into(), vec![])),
        (400, Some(r)) => Err(Rejected(format!("ENTSO-E: {r}")).into()),
        (_, Some(r)) => bail!("ENTSO-E: {r}"),
        (200, None) => match root {
            Some(doc) if doc.name.eq_ignore_ascii_case("Publication_MarketDocument") => parse(&doc, calc),
            _ => bail!("unexpected ENTSO-E answer"),
        },
        (s, None) => bail!("ENTSO-E answered HTTP {s}"),
    }
}

fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc)).ok().or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%MZ").ok().map(|n| n.and_utc()))
}

/// `PT15M`, `PT30M`, `PT60M`, `PT1H` → minutes.
fn parse_resolution(s: &str) -> Option<i64> {
    let r = s.trim().strip_prefix("PT")?;
    let (n, mul) = if let Some(m) = r.strip_suffix('M') { (m, 1) } else { (r.strip_suffix('H')?, 60) };
    n.parse::<i64>().ok().map(|n| n * mul).filter(|m| *m > 0)
}

/// Publication_MarketDocument → (currency, slots). Every Period is split into
/// its positions; a missing position repeats the previous price (curve type
/// A03). When a zone publishes the same hours at two resolutions, the finer one wins.
/// (resolution minutes, start, end, slots) of one Period.
type Period = (i64, DateTime<Utc>, DateTime<Utc>, Vec<Slot>);

fn parse(doc: &xml::Element, calc: Calc) -> Result<(String, Vec<Slot>)> {
    let mut currency = None;
    // (resolution, start, end, slots)
    let mut periods: Vec<Period> = vec![];
    for ts in doc.children_named("TimeSeries") {
        currency = currency.or_else(|| ts.text_of("currency_Unit.name"));
        for p in ts.children_named("Period") {
            let iv = p.child("timeInterval").ok_or_else(|| anyhow!("ENTSO-E period without timeInterval"))?;
            let (Some(start), Some(end)) = (iv.child_text("start").and_then(parse_time), iv.child_text("end").and_then(parse_time)) else {
                bail!("ENTSO-E period with an unreadable timeInterval");
            };
            let step = p.child_text("resolution").and_then(parse_resolution).ok_or_else(|| anyhow!("unsupported ENTSO-E resolution {:?}", p.child_text("resolution")))?;
            let n = ((end - start).num_minutes() / step).clamp(0, 10_000) as usize;
            let mut by_pos: Vec<Option<f64>> = vec![None; n];
            for pt in p.children_named("Point") {
                let pos = pt.child_text("position").and_then(|s| s.parse::<usize>().ok());
                let price = pt.child_text("price.amount").and_then(|s| s.parse::<f64>().ok());
                if let (Some(pos), Some(price)) = (pos, price) {
                    if (1..=n).contains(&pos) {
                        by_pos[pos - 1] = Some(price);
                    }
                }
            }
            let mut slots = Vec::with_capacity(n);
            let mut last = None;
            for (i, v) in by_pos.into_iter().enumerate() {
                last = v.or(last);
                if let Some(price) = last {
                    let s = start + Duration::minutes(step * i as i64);
                    slots.push(Slot { start: s, end: s + Duration::minutes(step), value: calc.kwh(price) });
                }
            }
            periods.push((step, start, end, slots));
        }
    }
    periods.sort_by_key(|p| p.0);
    let mut taken: Vec<(DateTime<Utc>, DateTime<Utc>)> = vec![];
    let mut out = vec![];
    for (_, start, end, slots) in periods {
        out.extend(slots.into_iter().filter(|s| !taken.iter().any(|(a, b)| *a <= s.start && s.start < *b)));
        taken.push((start, end));
    }
    Ok((currency.unwrap_or_else(|| "EUR".into()), prices::normalize(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use axum::extract::Query;
    use axum::response::IntoResponse;
    use std::collections::HashMap;

    const NO_CALC: Calc = Calc { vat: 0.0, surcharge: 0.0 };

    /// A Period of `n` points of `step` minutes from `start`; `skip` positions are left out.
    fn period(start: DateTime<Utc>, step: i64, n: i64, price: impl Fn(i64) -> f64, skip: &[i64]) -> String {
        let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%MZ").to_string();
        let points: String = (1..=n).filter(|p| !skip.contains(p)).map(|p| format!("<Point><position>{p}</position><price.amount>{}</price.amount></Point>", price(p))).collect();
        format!(
            "<Period><timeInterval><start>{}</start><end>{}</end></timeInterval><resolution>PT{step}M</resolution>{points}</Period>",
            fmt(start),
            fmt(start + Duration::minutes(step * n))
        )
    }

    fn doc(periods: &[String]) -> String {
        let ts: String = periods
            .iter()
            .enumerate()
            .map(|(i, p)| format!("<TimeSeries><mRID>{}</mRID><businessType>A62</businessType><currency_Unit.name>EUR</currency_Unit.name><price_Measure_Unit.name>MWH</price_Measure_Unit.name><curveType>A03</curveType>{p}</TimeSeries>", i + 1))
            .collect();
        format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<Publication_MarketDocument xmlns=\"urn:iec62325.351:tc57wg16:451-3:publicationdocument:7:3\"><mRID>x</mRID><type>A44</type>{ts}</Publication_MarketDocument>")
    }

    fn ack(code: &str, text: &str) -> String {
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acknowledgement_MarketDocument xmlns=\"urn:iec62325.351:tc57wg16:451-1:acknowledgementdocument:7:0\"><mRID>a</mRID><Reason><code>{code}</code><text>{text}</text></Reason></Acknowledgement_MarketDocument>")
    }

    fn t(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn quarter_hourly_and_hourly() {
        let start = t("2026-12-06T23:00:00Z");
        let body = doc(&[period(start, 15, 96, |p| p as f64, &[])]);
        let (cur, slots) = parse_answer(200, &body, NO_CALC).unwrap();
        assert_eq!((cur.as_str(), slots.len()), ("EUR", 96));
        assert_eq!(slots[0].start, start);
        assert_eq!(slots[1].start - slots[0].start, Duration::minutes(15));
        assert_eq!(slots[95].end, start + Duration::days(1));
        assert!((slots[3].value - 0.004).abs() < 1e-9, "EUR/MWh → EUR/kWh");

        let body = doc(&[period(start, 60, 24, |p| 100.0 + p as f64, &[])]);
        let (_, slots) = parse_answer(200, &body, NO_CALC).unwrap();
        assert_eq!(slots.len(), 24);
        assert_eq!(slots[0].end - slots[0].start, Duration::hours(1));
        assert!((slots[23].value - 0.124).abs() < 1e-9);
    }

    #[test]
    fn missing_positions_repeat_previous_price() {
        let start = t("2026-12-06T23:00:00Z");
        // positions 2, 3 and 24 left out (A03 compression)
        let body = doc(&[period(start, 60, 24, |p| p as f64 * 10.0, &[2, 3, 24])]);
        let (_, slots) = parse_answer(200, &body, NO_CALC).unwrap();
        assert_eq!(slots.len(), 24);
        let v: Vec<f64> = slots.iter().map(|s| s.value).collect();
        assert_eq!(&v[..5], &[0.01, 0.01, 0.01, 0.04, 0.05]);
        assert_eq!(v[23], 0.23);
        assert_eq!(slots[23].end, start + Duration::days(1));
    }

    #[test]
    fn two_days_and_mixed_resolutions() {
        let d1 = t("2026-12-06T23:00:00Z");
        let d2 = d1 + Duration::days(1);
        // Day 2 is published at 60 and 15 minutes: the quarters win.
        let body = doc(&[period(d1, 60, 24, |_| 50.0, &[]), period(d2, 60, 24, |_| 999.0, &[]), period(d2, 15, 96, |_| 40.0, &[])]);
        let (_, slots) = parse_answer(200, &body, NO_CALC).unwrap();
        assert_eq!(slots.len(), 24 + 96);
        assert!(slots.iter().all(|s| s.value != 0.999));
        assert!(slots.windows(2).all(|w| w[0].end == w[1].start), "contiguous");
    }

    #[test]
    fn vat_and_surcharge() {
        let body = doc(&[period(t("2026-12-06T23:00:00Z"), 60, 24, |_| 100.0, &[])]);
        let (_, slots) = parse_answer(200, &body, Calc { vat: 21.0, surcharge: 0.1 }).unwrap();
        assert!((slots[0].value - (0.1 + 0.1) * 1.21).abs() < 1e-9, "{}", slots[0].value);
        // negative prices stay negative before the surcharge
        let body = doc(&[period(t("2026-12-06T23:00:00Z"), 60, 24, |_| -20.0, &[])]);
        let (_, slots) = parse_answer(200, &body, Calc { vat: 0.0, surcharge: 0.05 }).unwrap();
        assert!((slots[0].value - 0.03).abs() < 1e-9);
    }

    #[test]
    fn acknowledgements() {
        let none = ack("999", "No matching data found for Data item Energy Prices [12.1.D] (10YNL----------L, 10YNL----------L) and interval 2026-12-08T23:00:00.000Z/2026-12-09T23:00:00.000Z.");
        assert_eq!(parse_answer(200, &none, NO_CALC).unwrap().1, vec![]);
        assert_eq!(parse_answer(400, &none, NO_CALC).unwrap().1, vec![]);
        let e = parse_answer(401, "<html><body><h1>401 Unauthorized</h1></body></html>", NO_CALC).unwrap_err();
        assert!(e.downcast_ref::<Rejected>().is_some() && e.to_string().contains("security token"), "{e}");
        let bad = ack("999", "Invalid date range: periodStart must be before periodEnd");
        let e = parse_answer(400, &bad, NO_CALC).unwrap_err();
        assert!(e.downcast_ref::<Rejected>().is_some() && e.to_string().contains("Invalid date range"), "{e}");
        let e = parse_answer(503, &ack("999", "Service busy"), NO_CALC).unwrap_err();
        assert!(e.downcast_ref::<Rejected>().is_none() && e.to_string().contains("Service busy"), "{e}");
        assert!(parse_answer(200, "not xml", NO_CALC).is_err());
        assert!(parse_answer(500, "", NO_CALC).unwrap_err().to_string().contains("500"));
    }

    #[test]
    fn zones_are_well_formed() {
        for (z, eic) in ZONES {
            assert_eq!(eic.len(), 16, "{z}");
            assert!(eic.starts_with("10Y"), "{z}");
        }
        let mut codes: Vec<&str> = ZONES.iter().map(|(z, _)| *z).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), ZONES.len());
        assert!(ZONES.iter().all(|(z, _)| !zone_label(z).is_empty()));
    }

    #[tokio::test]
    async fn sensor_and_services() {
        // Today's quarter-hours (UTC day, cheap 01:00–02:00 UTC); tomorrow not published yet.
        let today = Utc::now().date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc();
        let app = axum::Router::new().route(
            "/api",
            axum::routing::get(move |Query(q): Query<HashMap<String, String>>| async move {
                if q.get("securityToken").map(String::as_str) != Some("tok") {
                    return (axum::http::StatusCode::UNAUTHORIZED, "<html>401 Unauthorized</html>").into_response();
                }
                assert_eq!(q.get("documentType").map(String::as_str), Some("A44"));
                assert_eq!(q.get("in_Domain").map(String::as_str), Some("10YNL----------L"));
                assert_eq!(q.get("out_Domain"), q.get("in_Domain"));
                assert_eq!(q.get("periodStart").map(String::len), Some(12));
                let body = doc(&[period(today, 15, 96, |p| if (5..=8).contains(&p) { 10.0 } else { 100.0 }, &[50])]);
                ([("content-type", "text/xml")], body).into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (h, _d) = hub();
        let err = setup(&h, &Entsoe, "entsoe", "e0", json!({"security_token": "bad", "zone": "NL", "x_base_url": base})).await.err().unwrap();
        assert!(err.to_string().contains("refused"), "{err:#}");
        assert!(setup(&h, &Entsoe, "entsoe", "e9", json!({"security_token": "tok", "zone": "XX", "x_base_url": base})).await.is_err());
        let _c = setup(&h, &Entsoe, "entsoe", "e1", json!({"security_token": "tok", "zone": "nl", "vat_percent": 10, "x_base_url": base})).await.unwrap();
        let id = "sensor.entso_e_nl";
        wait_for(|| state(&h, id).parse::<f64>().is_ok(), "price").await;
        assert_eq!(attr(&h, id, "unit_of_measurement"), json!("EUR/kWh"));
        assert_eq!(attr(&h, id, "zone"), json!("NL"));
        let r = call(&h, "energy", "get_prices", json!({"entity_id": id})).await.unwrap();
        let p = r.response["prices"].as_array().unwrap();
        assert_eq!(p.len(), 96);
        assert_eq!(p[49]["value"], p[48]["value"], "missing position 50 repeats 49");
        assert_eq!(p[0]["value"], json!(0.11), "100 EUR/MWh + 10% VAT");
        let r = call(&h, "entsoe", "cheapest_window", json!({"entity_id": id, "duration": 60, "from": today.to_rfc3339(), "to": (today + Duration::hours(23)).to_rfc3339()})).await.unwrap();
        assert_eq!(r.response["start"].as_str().unwrap(), (today + Duration::hours(1)).to_rfc3339(), "{:?}", r.response);
        let st = h.states.get(id).unwrap();
        assert!(!crate::integrations::heating::tariff::sensor_points(&st).is_empty());
    }
}
