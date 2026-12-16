//! `enphase_envoy`: Enphase IQ Gateway / Envoy over its local API (no cloud
//! polling). Firmware 7+ requires an owner token: create one at
//! <https://entrez.enphaseenergy.com> (valid for a year) and paste it here;
//! older firmware answers without one. The gateway uses a self-signed
//! certificate, so TLS verification is off for this local connection only.
//!
//! Sources: `/production.json?details=1` (solar, consumption and grid power,
//! lifetime production), `/ivp/meters` + `/ivp/meters/readings` (grid import /
//! export totals from a net-consumption CT), `/ivp/ensemble/secctrl` and
//! `/ivp/livedata/status` (IQ Battery charge and power). Every part but
//! production is optional; a gateway without CTs only reports solar.

use super::{Kind, Sensors};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Enphase;

const META: Meta = Meta::new(
    "enphase_envoy",
    "Enphase Envoy",
    "Solar production, consumption, grid import/export and IQ Battery from an Enphase IQ Gateway (Envoy) on the local network",
);

#[async_trait]
impl Integration for Enphase {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        crate::discovery::Matchers { mdns: vec![mdns("_enphase-envoy._tcp").unique_id("{txt:serialnum|name}")], ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Gateway address", "description": "IP address or host name of the IQ Gateway / Envoy" },
                "token": { "type": "string", "format": "password", "title": "Owner token", "description": "Needed for firmware 7 and later: create it at entrez.enphaseenergy.com (valid one year)" },
                "name": { "type": "string", "title": "Name", "default": "Envoy" },
                "scan_seconds": { "type": "integer", "title": "Refresh every (seconds)", "default": 30, "minimum": 10, "maximum": 300 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let host = host.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_owned();
        if host.is_empty() || host.contains(['/', '?', '#', '@', ' ']) {
            bail!("host must be an IP address or host name");
        }
        let token = ctx.opt_str("token").map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        // The gateway's certificate is self-signed and names no host we can check.
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).danger_accept_invalid_certs(true).build()?;
        let bases = match ctx.opt_str("x_base_url") {
            Some(b) => vec![b],
            None => candidate_bases(&host, token.is_some()),
        };
        let mut found = None;
        let mut last_err = anyhow!("no answer");
        for b in bases {
            let api = Api { http: http.clone(), base: b, token: token.clone() };
            match api.read().await {
                Ok(r) => {
                    found = Some((api, r));
                    break;
                }
                Err(e) => last_err = e,
            }
        }
        let (api, first) = found.ok_or_else(|| last_err.context(format!("no Enphase gateway at {host}")))?;

        let mut kinds = vec![Kind::SolarPower, Kind::SolarEnergy];
        if first.load.is_some() {
            kinds.push(Kind::LoadPower);
        }
        if first.grid.is_some() {
            kinds.push(Kind::GridPower);
        }
        if first.import_kwh.is_some() {
            kinds.extend([Kind::GridImport, Kind::GridExport]);
        }
        if first.soc.is_some() {
            kinds.extend([Kind::BatteryPower, Kind::BatteryCharge]);
        }
        let name = ctx.opt_str("name").unwrap_or_else(|| "Envoy".into());
        let device = crate::integrations::webostv::device_for("enphase_envoy", &name, "Enphase", Some("IQ Gateway".into()), &format!("enphase_{host}"));
        let sensors = Sensors::new(ctx, &name, device, &kinds);
        first.publish(&sensors);
        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(30.0).clamp(10.0, 300.0) as u64);
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let mut misses = crate::integrations::Misses::default();
            let mut told = false;
            loop {
                tokio::time::sleep(every).await;
                match api.read().await {
                    Ok(r) => {
                        misses.ok();
                        told = false;
                        r.publish(&sensors);
                    }
                    Err(e) => {
                        let gone = misses.fail();
                        if e.downcast_ref::<Unauthorized>().is_some() && !told {
                            told = true;
                            sensors.unavailable();
                            hub.notify_msg(
                                crate::i18n::Msg::new("integrations.enphase.token_rejected.title"),
                                crate::i18n::Msg::new("integrations.enphase.token_rejected.message").p("host", host.clone()).p("name", name.clone()),
                            );
                        } else if gone {
                            tracing::info!("enphase {host}: {e:#}");
                            sensors.unavailable();
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

/// Gateway URLs to try. With an owner token only HTTPS: the token (a year-long
/// owner JWT) must never be sent in clear text, even to a gateway that
/// answers on plain HTTP (old firmware needs no token anyway).
fn candidate_bases(host: &str, has_token: bool) -> Vec<String> {
    if has_token {
        vec![format!("https://{host}")]
    } else {
        vec![format!("https://{host}"), format!("http://{host}")]
    }
}

#[derive(Debug)]
struct Unauthorized;

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the gateway rejected the token (401): firmware 7+ needs a valid owner token")
    }
}

impl std::error::Error for Unauthorized {}

struct Api {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

impl Api {
    async fn get(&self, path: &str) -> Result<Value> {
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let r = req.send().await.map_err(|e| anyhow!("{path}: {}", e.without_url()))?;
        if r.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Unauthorized.into());
        }
        if !r.status().is_success() {
            bail!("{path} answered {}", r.status());
        }
        Ok(r.json().await?)
    }

    async fn read(&self) -> Result<Reading> {
        let prod = self.get("/production.json?details=1").await?;
        let mut r = parse_production(&prod);
        // Optional parts: older firmware or no CTs / battery → skip quietly.
        if let (Ok(meters), Ok(readings)) = (self.get("/ivp/meters").await, self.get("/ivp/meters/readings").await) {
            (r.import_kwh, r.export_kwh) = parse_meters(&meters, &readings);
        }
        if let Ok(sec) = self.get("/ivp/ensemble/secctrl").await {
            if let Some(soc) = sec["agg_soc"].as_f64() {
                r.soc = Some(soc);
                r.battery =
                    self.get("/ivp/livedata/status").await.ok().and_then(|l| l["meters"]["storage"]["agg_p_mw"].as_f64()).map(|mw| mw / 1000.0).or(Some(0.0));
            }
        }
        Ok(r)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Reading {
    pv: Option<f64>,
    solar_kwh: Option<f64>,
    load: Option<f64>,
    grid: Option<f64>,
    import_kwh: Option<f64>,
    export_kwh: Option<f64>,
    battery: Option<f64>,
    soc: Option<f64>,
}

impl Reading {
    fn publish(&self, s: &Sensors) {
        s.set(Kind::SolarPower, self.pv.map(|w| w.max(0.0)));
        s.set(Kind::SolarEnergy, self.solar_kwh);
        s.set(Kind::LoadPower, self.load);
        s.set(Kind::GridPower, self.grid);
        s.set(Kind::GridImport, self.import_kwh);
        s.set(Kind::GridExport, self.export_kwh);
        s.set(Kind::BatteryPower, self.battery);
        s.set(Kind::BatteryCharge, self.soc);
    }
}

/// An entry counts when it has active meters (`activeCount` absent = legacy, counts).
fn active(v: &Value) -> bool {
    v["activeCount"].as_u64().map(|c| c > 0).unwrap_or(true)
}

fn find<'a>(list: &'a Value, kind: &str, measurement: Option<&str>) -> Option<&'a Value> {
    list.as_array()?.iter().find(|e| e["type"] == kind && measurement.is_none_or(|m| e["measurementType"] == m) && active(e))
}

fn parse_production(p: &Value) -> Reading {
    // A production CT ("eim") is more accurate than the microinverter sum.
    let prod = find(&p["production"], "eim", Some("production")).or_else(|| find(&p["production"], "inverters", None));
    let wh = |v: &Value| v.as_f64().map(|x| x / 1000.0);
    let mut r = Reading {
        pv: prod.and_then(|e| e["wNow"].as_f64()),
        solar_kwh: prod.and_then(|e| wh(&e["whLifetime"])),
        load: find(&p["consumption"], "eim", Some("total-consumption")).and_then(|e| e["wNow"].as_f64()),
        grid: find(&p["consumption"], "eim", Some("net-consumption")).and_then(|e| e["wNow"].as_f64()),
        ..Default::default()
    };
    // Legacy AC Batteries report through production.json.
    if let Some(acb) = find(&p["storage"], "acb", None) {
        r.battery = acb["wNow"].as_f64();
        r.soc = acb["percentFull"].as_f64();
    }
    r
}

/// Grid import / export (kWh) from the net-consumption CT; a gateway whose
/// consumption CT measures total load cannot tell them apart → `None`.
fn parse_meters(meters: &Value, readings: &Value) -> (Option<f64>, Option<f64>) {
    let Some(eid) =
        meters.as_array().and_then(|ms| ms.iter().find(|m| m["measurementType"] == "net-consumption" && m["state"] == "enabled")).map(|m| m["eid"].clone())
    else {
        return (None, None);
    };
    let Some(r) = readings.as_array().and_then(|rs| rs.iter().find(|r| r["eid"] == eid)) else { return (None, None) };
    let kwh = |k: &str| r[k].as_f64().map(|x| x / 1000.0);
    (kwh("actEnergyDlvd"), kwh("actEnergyRcvd"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;

    fn production() -> Value {
        json!({
            "production": [
                {"type": "inverters", "activeCount": 14, "wNow": 2950, "whLifetime": 9_000_000},
                {"type": "eim", "activeCount": 1, "measurementType": "production", "wNow": 3012.4, "whLifetime": 9_123_456.0}
            ],
            "consumption": [
                {"type": "eim", "activeCount": 1, "measurementType": "total-consumption", "wNow": 1250.6, "whLifetime": 7_000_000.0},
                {"type": "eim", "activeCount": 1, "measurementType": "net-consumption", "wNow": -1761.8, "whLifetime": 1_000_000.0}
            ],
            "storage": [{"type": "acb", "activeCount": 0, "wNow": 0, "whNow": 0, "percentFull": 0}]
        })
    }

    #[test]
    fn parse_with_cts() {
        let r = parse_production(&production());
        assert_eq!(r.pv, Some(3012.4), "production CT preferred over inverter sum");
        assert_eq!(r.solar_kwh, Some(9123.456));
        assert_eq!((r.load, r.grid), (Some(1250.6), Some(-1761.8)));
        assert_eq!(r.soc, None, "inactive AC Battery entry ignored");

        let no_ct = json!({"production": [{"type": "inverters", "activeCount": 10, "wNow": 900, "whLifetime": 5_000_000},
            {"type": "eim", "activeCount": 0, "measurementType": "production", "wNow": 0, "whLifetime": 0}],
            "consumption": [{"type": "eim", "activeCount": 0, "measurementType": "net-consumption", "wNow": 0}]});
        let r = parse_production(&no_ct);
        assert_eq!((r.pv, r.grid, r.load), (Some(900.0), None, None));

        let meters =
            json!([{"eid": 1, "measurementType": "production", "state": "enabled"}, {"eid": 2, "measurementType": "net-consumption", "state": "enabled"}]);
        let readings = json!([{"eid": 1, "actEnergyDlvd": 9.0}, {"eid": 2, "actEnergyDlvd": 4_321_000.0, "actEnergyRcvd": 6_543_210.0}]);
        assert_eq!(parse_meters(&meters, &readings), (Some(4321.0), Some(6543.21)));
        let total = json!([{"eid": 2, "measurementType": "total-consumption", "state": "enabled"}]);
        assert_eq!(parse_meters(&total, &readings), (None, None));
    }

    #[test]
    fn token_never_over_plain_http() {
        assert_eq!(candidate_bases("192.0.2.20", true), vec!["https://192.0.2.20".to_owned()]);
        assert_eq!(candidate_bases("192.0.2.20", false), vec!["https://192.0.2.20".to_owned(), "http://192.0.2.20".to_owned()]);
    }

    #[tokio::test]
    async fn sensors_from_gateway() {
        fn authed(h: &HeaderMap) -> bool {
            h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer tok-123")
        }
        let app = axum::Router::new()
            .route(
                "/production.json",
                get(|h: HeaderMap| async move {
                    if authed(&h) {
                        Ok(axum::Json(production()))
                    } else {
                        Err(StatusCode::UNAUTHORIZED)
                    }
                }),
            )
            .route("/ivp/meters", get(|| async { axum::Json(json!([{"eid": 7, "measurementType": "net-consumption", "state": "enabled"}])) }))
            .route("/ivp/meters/readings", get(|| async { axum::Json(json!([{"eid": 7, "actEnergyDlvd": 1_500_000.0, "actEnergyRcvd": 2_250_500.0}])) }))
            .route("/ivp/ensemble/secctrl", get(|| async { axum::Json(json!({"agg_soc": 72})) }))
            .route("/ivp/livedata/status", get(|| async { axum::Json(json!({"meters": {"storage": {"agg_p_mw": -1_200_000}}})) }));
        let base = crate::testkit::serve_url(app).await;
        let (h, _d) = hub();

        let err = setup(&h, &Enphase, "enphase_envoy", "e0", json!({"host": "192.0.2.20", "x_base_url": base})).await.err().unwrap();
        assert!(format!("{err:#}").contains("token"), "{err:#}");

        let _c =
            setup(&h, &Enphase, "enphase_envoy", "e1", json!({"host": "192.0.2.20", "token": "tok-123", "name": "Roof", "x_base_url": base})).await.unwrap();
        assert_eq!(state(&h, "sensor.roof_solar_power"), "3012");
        assert_eq!(state(&h, "sensor.roof_solar_production"), "9123.456");
        assert_eq!(state(&h, "sensor.roof_grid_power"), "-1762", "exporting");
        assert_eq!(state(&h, "sensor.roof_house_consumption"), "1251");
        assert_eq!(state(&h, "sensor.roof_grid_import"), "1500");
        assert_eq!(state(&h, "sensor.roof_grid_export"), "2250.5");
        assert_eq!(state(&h, "sensor.roof_battery_charge"), "72");
        assert_eq!(state(&h, "sensor.roof_battery_power"), "-1200", "charging");
    }
}
