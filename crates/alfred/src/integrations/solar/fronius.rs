//! `fronius`: Fronius inverters (Symo, Primo, Gen24, Tauro) and smart meters
//! over the local Solar API v1 (`/solar_api/v1/…`, no account, no cloud).
//! Enable "Solar API" in the inverter's web UI (Gen24: Communication →
//! Solar API) if it is off.

use super::{Kind, Sensors};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Fronius;

#[async_trait]
impl Integration for Fronius {
    fn domain(&self) -> &'static str {
        "fronius"
    }
    fn name(&self) -> &'static str {
        "Fronius inverter"
    }
    fn description(&self) -> &'static str {
        "Solar production, battery and grid import/export from a Fronius inverter and smart meter on the local network (Solar API)"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Inverter address", "description": "IP address or host name of the inverter (or datamanager)" },
                "name": { "type": "string", "title": "Name", "default": "Solar" },
                "scan_seconds": { "type": "integer", "title": "Refresh every (seconds)", "default": 15, "minimum": 5, "maximum": 300 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let host = host.trim().trim_start_matches("http://").trim_end_matches('/').to_owned();
        if host.is_empty() || host.contains(['/', '?', '#', '@', ' ']) {
            bail!("host must be an IP address or host name");
        }
        let base = ctx.opt_str("x_base_url").unwrap_or_else(|| format!("http://{host}"));
        let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
        let first = read(&http, &base).await.map_err(|e| e.context(format!("no Fronius Solar API at {host} (is it enabled?)")))?;
        let mut kinds = vec![Kind::SolarPower, Kind::LoadPower];
        if first.grid.is_some() {
            kinds.push(Kind::GridPower);
        }
        if first.battery.is_some() || first.soc.is_some() {
            kinds.extend([Kind::BatteryPower, Kind::BatteryCharge]);
        }
        if first.solar_kwh.is_some() {
            kinds.push(Kind::SolarEnergy);
        }
        if first.import_kwh.is_some() {
            kinds.extend([Kind::GridImport, Kind::GridExport]);
        }
        let name = ctx.opt_str("name").unwrap_or_else(|| "Solar".into());
        let device = crate::integrations::webostv::device_for("fronius", &name, "Fronius", first.model.clone(), &format!("fronius_{host}"));
        let sensors = Sensors::new(ctx, &name, device, &kinds);
        first.publish(&sensors);
        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(15.0).clamp(5.0, 300.0) as u64);
        ctx.spawn(async move {
            let mut failures = 0u32;
            loop {
                tokio::time::sleep(every).await;
                match read(&http, &base).await {
                    Ok(r) => {
                        failures = 0;
                        r.publish(&sensors);
                    }
                    Err(e) => {
                        failures += 1;
                        // Inverters sleep at night: a few misses are normal.
                        if failures == 3 {
                            tracing::info!("fronius {host}: {e:#}");
                            sensors.unavailable();
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Reading {
    pv: Option<f64>,
    grid: Option<f64>,
    load: Option<f64>,
    battery: Option<f64>,
    soc: Option<f64>,
    solar_kwh: Option<f64>,
    import_kwh: Option<f64>,
    export_kwh: Option<f64>,
    model: Option<String>,
}

impl Reading {
    fn publish(&self, s: &Sensors) {
        // At night the inverter reports PV as null: that is 0 W, not unknown.
        s.set(Kind::SolarPower, Some(self.pv.unwrap_or(0.0)));
        s.set(Kind::GridPower, self.grid);
        s.set(Kind::LoadPower, self.load);
        s.set(Kind::BatteryPower, self.battery);
        s.set(Kind::BatteryCharge, self.soc);
        s.set(Kind::SolarEnergy, self.solar_kwh);
        s.set(Kind::GridImport, self.import_kwh);
        s.set(Kind::GridExport, self.export_kwh);
    }
}

async fn get(http: &reqwest::Client, url: &str) -> Result<Value> {
    let r = http.get(url).send().await?;
    if !r.status().is_success() {
        bail!("{} answered {}", url, r.status());
    }
    let v: Value = r.json().await?;
    if let Some(code) = v.pointer("/Head/Status/Code").and_then(Value::as_i64).filter(|c| *c != 0) {
        bail!("Solar API error {code}: {}", v.pointer("/Head/Status/Reason").and_then(Value::as_str).unwrap_or(""));
    }
    Ok(v)
}

async fn read(http: &reqwest::Client, base: &str) -> Result<Reading> {
    let flow = get(http, &format!("{base}/solar_api/v1/GetPowerFlowRealtimeData.fcgi")).await?;
    // The meter is optional (no smart meter installed → error or empty data).
    let meter = get(http, &format!("{base}/solar_api/v1/GetMeterRealtimeData.cgi?Scope=System")).await.ok();
    Ok(parse(&flow, meter.as_ref()))
}

fn parse(flow: &Value, meter: Option<&Value>) -> Reading {
    let site = &flow["Body"]["Data"]["Site"];
    let invs: Vec<&Value> = flow["Body"]["Data"]["Inverters"].as_object().map(|o| o.values().collect()).unwrap_or_default();
    let inv_total: Option<f64> = invs.iter().filter_map(|i| i["E_Total"].as_f64()).reduce(|a, b| a + b);
    let m = meter.and_then(|m| m["Body"]["Data"].as_object()).and_then(|o| o.values().next().cloned());
    let wh = |v: Option<f64>| v.map(|x| x / 1000.0);
    Reading {
        pv: site["P_PV"].as_f64(),
        grid: site["P_Grid"].as_f64(),
        load: site["P_Load"].as_f64().map(f64::abs),
        battery: site["P_Akku"].as_f64(),
        soc: invs.iter().find_map(|i| i["SOC"].as_f64()),
        solar_kwh: wh(site["E_Total"].as_f64().or(inv_total)),
        import_kwh: wh(m.as_ref().and_then(|m| m["EnergyReal_WAC_Sum_Consumed"].as_f64())),
        export_kwh: wh(m.as_ref().and_then(|m| m["EnergyReal_WAC_Sum_Produced"].as_f64())),
        model: flow["Body"]["Data"]["Version"].as_str().map(|v| format!("Solar API {v}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    fn flow(pv: Option<f64>) -> Value {
        json!({"Body": {"Data": {"Site": {"Mode": "bidirectional", "P_PV": pv, "P_Grid": -1200.5, "P_Load": -830.2, "P_Akku": -400.0, "E_Total": null},
            "Inverters": {"1": {"P": 2400, "SOC": 63.5, "E_Total": 12_345_678.0}}, "Version": "12"}},
            "Head": {"Status": {"Code": 0, "Reason": ""}}})
    }

    #[test]
    fn parse_gen24() {
        let meter = json!({"Body": {"Data": {"0": {"EnergyReal_WAC_Sum_Consumed": 4_567_890.0, "EnergyReal_WAC_Sum_Produced": 2_000_000.0, "PowerReal_P_Sum": -1200.5}}}, "Head": {"Status": {"Code": 0}}});
        let r = parse(&flow(Some(2430.0)), Some(&meter));
        assert_eq!(r.pv, Some(2430.0));
        assert_eq!(r.load, Some(830.2), "consumption reported as a positive number");
        assert_eq!(r.soc, Some(63.5));
        assert_eq!(r.solar_kwh, Some(12345.678), "Gen24: site total null → inverter totals");
        assert_eq!((r.import_kwh, r.export_kwh), (Some(4567.89), Some(2000.0)));
        assert_eq!(parse(&flow(None), None).import_kwh, None);
    }

    #[tokio::test]
    async fn sensors_from_local_api() {
        let app = axum::Router::new()
            .route("/solar_api/v1/GetPowerFlowRealtimeData.fcgi", axum::routing::get(|| async { axum::Json(flow(None)) }))
            .route("/solar_api/v1/GetMeterRealtimeData.cgi", axum::routing::get(|| async { axum::Json(json!({"Body": {"Data": {}}, "Head": {"Status": {"Code": 0}}})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (h, _d) = hub();
        assert!(setup(&h, &Fronius, "fronius", "f0", json!({"host": "http://x/y"})).await.is_err());
        let _c = setup(&h, &Fronius, "fronius", "f1", json!({"host": "192.0.2.10", "x_base_url": base})).await.unwrap();
        assert_eq!(state(&h, "sensor.solar_solar_power"), "0", "night: PV null → 0 W");
        assert_eq!(state(&h, "sensor.solar_grid_power"), "-1201");
        assert_eq!(state(&h, "sensor.solar_house_consumption"), "830");
        assert_eq!(state(&h, "sensor.solar_battery_charge"), "64");
        assert_eq!(state(&h, "sensor.solar_solar_production"), "12345.678");
        assert_eq!(attr(&h, "sensor.solar_solar_production", "state_class"), json!("total_increasing"));
        assert_eq!(state(&h, "sensor.solar_grid_import"), "<none>", "no smart meter → no grid totals");
    }
}
