//! `solaredge`: a SolarEdge site through the monitoring API (site ID + API
//! key from the monitoring portal: Admin → Site access → API access).
//! The API allows 300 requests a day per site, so power is read every 6
//! minutes and the lifetime totals every 30.

use super::{Kind, Sensors};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

const API: &str = "https://monitoringapi.solaredge.com";

pub struct SolarEdge;

#[async_trait]
impl Integration for SolarEdge {
    fn domain(&self) -> &'static str {
        "solaredge"
    }
    fn name(&self) -> &'static str {
        "SolarEdge"
    }
    fn description(&self) -> &'static str {
        "Solar production, battery and grid power of a SolarEdge site (monitoring API key)"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["site_id", "api_key"],
            "properties": {
                "site_id": { "type": "string", "title": "Site ID" },
                "api_key": { "type": "string", "title": "API key", "format": "password", "description": "Monitoring portal → Admin → Site access → API access" },
                "name": { "type": "string", "title": "Name", "default": "SolarEdge" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let site = ctx.opt_str("site_id").ok_or_else(|| anyhow!("site_id is required"))?.trim().to_owned();
        if site.is_empty() || !site.bytes().all(|c| c.is_ascii_digit()) {
            bail!("site_id must be the numeric site ID");
        }
        let api = Api {
            http: reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?,
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()).trim_end_matches('/').to_owned(),
            site,
            key: ctx.opt_str("api_key").ok_or_else(|| anyhow!("api_key is required"))?,
        };
        let overview = api.get("overview").await?;
        let flow = api.get("currentPowerFlow").await.unwrap_or(Value::Null);
        let f = &flow["siteCurrentPowerFlow"];
        let mut kinds = vec![Kind::SolarPower, Kind::SolarEnergy];
        if f["GRID"].is_object() {
            kinds.push(Kind::GridPower);
        }
        if f["LOAD"].is_object() {
            kinds.push(Kind::LoadPower);
        }
        if f["STORAGE"].is_object() {
            kinds.extend([Kind::BatteryPower, Kind::BatteryCharge]);
        }
        let name = ctx.opt_str("name").unwrap_or_else(|| "SolarEdge".into());
        let device = crate::integrations::webostv::device_for("solaredge", &name, "SolarEdge", None, &format!("solaredge_{}", api.site));
        let sensors = Sensors::new(ctx, &name, device, &kinds);
        publish_overview(&sensors, &overview);
        publish_flow(&sensors, &flow);
        ctx.spawn(async move {
            let mut tick = 0u32;
            let mut failures = 0u32;
            loop {
                tokio::time::sleep(if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(360) }).await;
                tick += 1;
                match api.get("currentPowerFlow").await {
                    Ok(v) => {
                        failures = 0;
                        publish_flow(&sensors, &v);
                    }
                    Err(e) => {
                        failures += 1;
                        tracing::warn!("solaredge: {e:#}");
                        // Stale values must not look current (~18 min of failed polls).
                        if failures == 3 {
                            sensors.unavailable();
                        }
                    }
                }
                if tick % 5 == 0 {
                    match api.get("overview").await {
                        Ok(v) if failures == 0 => publish_overview(&sensors, &v),
                        Ok(_) => {}
                        Err(e) => tracing::warn!("solaredge: {e:#}"),
                    }
                }
            }
        });
        Ok(())
    }
}

struct Api {
    http: reqwest::Client,
    base: String,
    site: String,
    key: String,
}

impl Api {
    async fn get(&self, what: &str) -> Result<Value> {
        let r = self.http.get(format!("{}/site/{}/{what}", self.base, self.site)).query(&[("api_key", &self.key)]).send().await.map_err(|e| anyhow!("SolarEdge unreachable: {}", e.without_url()))?;
        match r.status() {
            s if s.is_success() => Ok(r.json().await?),
            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::UNAUTHORIZED => bail!("SolarEdge refused the API key or site ID"),
            reqwest::StatusCode::TOO_MANY_REQUESTS => bail!("SolarEdge daily request limit reached"),
            s => bail!("SolarEdge answered {s}"),
        }
    }
}

fn publish_overview(s: &Sensors, v: &Value) {
    s.set(Kind::SolarEnergy, v["overview"]["lifeTimeData"]["energy"].as_f64().map(|wh| wh / 1000.0));
}

/// Power flow: values in `unit` (kW / W); direction from `connections`.
fn publish_flow(s: &Sensors, v: &Value) {
    let f = &v["siteCurrentPowerFlow"];
    if !f.is_object() {
        return;
    }
    let scale = match f["unit"].as_str() {
        Some("W") => 1.0,
        Some("MW") => 1_000_000.0,
        _ => 1000.0,
    };
    let p = |k: &str| f[k]["currentPower"].as_f64().map(|x| x * scale);
    let conn = |from: &str, to: &str| f["connections"].as_array().is_some_and(|a| a.iter().any(|c| c["from"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(from)) && c["to"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(to))));
    s.set(Kind::SolarPower, Some(p("PV").unwrap_or(0.0)));
    s.set(Kind::LoadPower, p("LOAD"));
    // Grid positive = import (GRID → Load), negative = export (Load → Grid).
    s.set(Kind::GridPower, p("GRID").map(|g| if conn("LOAD", "GRID") { -g } else { g }));
    // Battery positive = discharging (STORAGE → Load).
    s.set(Kind::BatteryPower, p("STORAGE").map(|b| if conn("STORAGE", "LOAD") { b } else { -b }));
    s.set(Kind::BatteryCharge, f["STORAGE"]["chargeLevel"].as_f64());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use axum::extract::{Path, Query};
    use std::collections::HashMap;

    #[tokio::test]
    async fn site_sensors() {
        let down = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d = down.clone();
        let app = axum::Router::new().route(
            "/site/{id}/{what}",
            axum::routing::get(move |Path((id, what)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if d.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE);
                }
                if id != "123456" || q.get("api_key").map(String::as_str) != Some("k3y") {
                    return Err(axum::http::StatusCode::FORBIDDEN);
                }
                Ok(axum::Json(match what.as_str() {
                    "overview" => json!({"overview": {"lifeTimeData": {"energy": 7_654_321.0}, "currentPower": {"power": 3200.0}}}),
                    _ => json!({"siteCurrentPowerFlow": {"unit": "kW", "connections": [{"from": "PV", "to": "Load"}, {"from": "LOAD", "to": "Grid"}, {"from": "PV", "to": "Storage"}],
                        "GRID": {"status": "Active", "currentPower": 1.1}, "LOAD": {"status": "Active", "currentPower": 1.6}, "PV": {"status": "Active", "currentPower": 3.2},
                        "STORAGE": {"status": "Charging", "currentPower": 0.5, "chargeLevel": 81}}}),
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (h, _d) = hub();
        let err = setup(&h, &SolarEdge, "solaredge", "s0", json!({"site_id": "123456", "api_key": "bad", "x_base_url": base})).await.err().unwrap();
        assert!(err.to_string().contains("refused"), "{err:#}");
        assert!(!err.to_string().contains("bad"), "the key never appears in errors");
        assert!(setup(&h, &SolarEdge, "solaredge", "s0", json!({"site_id": "../1", "api_key": "k3y"})).await.is_err());
        let _c = setup(&h, &SolarEdge, "solaredge", "s1", json!({"site_id": "123456", "api_key": "k3y", "x_base_url": base})).await.unwrap();
        assert_eq!(state(&h, "sensor.solaredge_solar_power"), "3200");
        assert_eq!(state(&h, "sensor.solaredge_grid_power"), "-1100", "exporting");
        assert_eq!(state(&h, "sensor.solaredge_house_consumption"), "1600");
        assert_eq!(state(&h, "sensor.solaredge_battery_power"), "-500", "charging");
        assert_eq!(state(&h, "sensor.solaredge_battery_charge"), "81");
        assert_eq!(state(&h, "sensor.solaredge_solar_production"), "7654.321");
        // The cloud stops answering: after 3 failed polls the values are no longer shown as current.
        down.store(true, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(state(&h, "sensor.solaredge_solar_power"), "unavailable");
        assert_eq!(state(&h, "sensor.solaredge_solar_production"), "unavailable");
        down.store(false, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(state(&h, "sensor.solaredge_solar_power"), "3200", "back after recovery");
    }
}
