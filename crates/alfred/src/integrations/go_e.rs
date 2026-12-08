//! `go_e`: go-e Charger (Gemini, HOMEfix, HOME+ V3/V4) wallboxes over the
//! local HTTP API v2 (`/api/status`, `/api/set`; no cloud). Enable it in the
//! go-e app if needed: Internet → Advanced settings → "Local HTTP API v2".
//!
//! Entities: charging status, power, session and lifetime energy (the
//! lifetime total is an Energy page consumer), a "Charging" switch (off =
//! stop, on = follow the charger's own logic again), the charging current
//! (A) and, on chargers with phase switching, the phase mode. With the price
//! services (`energy.cheapest_window`) an automation can charge in the
//! cheapest hours.

use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const KEYS: &str = "car,amp,ama,frc,alw,nrg,wh,eto,err,psm,fna,sse,typ,fwv";
const STATUSES: [&str; 6] = ["unknown", "idle", "charging", "waiting_for_car", "complete", "error"];
const PHASE_MODES: [&str; 3] = ["auto", "1_phase", "3_phase"];

pub struct GoE;

#[async_trait]
impl Integration for GoE {
    fn domain(&self) -> &'static str {
        "go_e"
    }
    fn name(&self) -> &'static str {
        "go-e Charger"
    }
    fn description(&self) -> &'static str {
        "go-e EV chargers on the local network (HTTP API v2): status, power, energy, start/stop, charging current and phase mode"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Charger address", "description": "IP address or host name of the charger" },
                "name": { "type": "string", "title": "Name (default: from the charger)" },
                "scan_seconds": { "type": "integer", "title": "Refresh every (seconds)", "default": 10, "minimum": 3, "maximum": 300 }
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
        let charger = Arc::new(Charger { http, base, hub: ctx.hub.clone(), ids: Default::default(), status: Mutex::new(Value::Null) });
        let first = charger.fetch().await.map_err(|e| e.context(format!("no go-e charger with the local API v2 at {host} (enable it in the go-e app)")))?;

        let name = ctx.opt_str("name").or_else(|| first["fna"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)).unwrap_or_else(|| "go-e Charger".into());
        let serial = first["sse"].as_str().map(str::to_owned).unwrap_or_else(|| host.clone());
        let mut device = super::webostv::device_for("go_e", &name, "go-e", first["typ"].as_str().map(str::to_owned), &format!("go_e_{serial}"));
        device.sw_version = first["fwv"].as_str().map(str::to_owned);
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(charger.clone()));
        let mut ids = Ids {
            status: ctx.add_entity("status", "sensor", &format!("{name} Status"), Some(device.clone()), None, None),
            power: ctx.add_entity("power", "sensor", &format!("{name} Power"), Some(device.clone()), None, None),
            session: ctx.add_entity("session_energy", "sensor", &format!("{name} Session energy"), Some(device.clone()), None, None),
            total: ctx.add_entity("total_energy", "sensor", &format!("{name} Total energy"), Some(device.clone()), None, None),
            charging: ctx.add_entity("charging", "switch", &format!("{name} Charging"), Some(device.clone()), None, Some(owner.clone())),
            current: ctx.add_entity("current", "number", &format!("{name} Charging current"), Some(device.clone()), None, Some(owner.clone())),
            phases: None,
            name,
        };
        if first["psm"].is_number() {
            ids.phases = Some(ctx.add_entity("phase_mode", "select", &format!("{} Phase mode", ids.name), Some(device), None, Some(owner)));
        }
        *charger.ids.lock() = Some(ids);
        charger.apply(first);

        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(10.0).clamp(3.0, 300.0) as u64);
        ctx.spawn(async move {
            let mut failures = 0u32;
            loop {
                tokio::time::sleep(every).await;
                match charger.fetch().await {
                    Ok(s) => {
                        failures = 0;
                        charger.apply(s);
                    }
                    Err(e) => {
                        failures += 1;
                        if failures == 3 {
                            tracing::info!("go-e {host}: {e:#}");
                            charger.apply(Value::Null);
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

struct Ids {
    name: String,
    status: String,
    power: String,
    session: String,
    total: String,
    charging: String,
    current: String,
    phases: Option<String>,
}

struct Charger {
    http: reqwest::Client,
    base: String,
    hub: Arc<Hub>,
    ids: Mutex<Option<Ids>>,
    status: Mutex<Value>,
}

impl Charger {
    async fn fetch(&self) -> Result<Value> {
        let r = self.http.get(format!("{}/api/status", self.base)).query(&[("filter", KEYS)]).send().await?;
        if !r.status().is_success() {
            bail!("/api/status answered {}", r.status());
        }
        let v: Value = r.json().await?;
        if !v["car"].is_number() {
            bail!("unexpected /api/status answer (API v2 off?)");
        }
        Ok(v)
    }

    async fn set(&self, key: &str, value: Value) -> Result<()> {
        let v = serde_json::to_string(&value)?;
        let r = self.http.get(format!("{}/api/set", self.base)).query(&[(key, v.as_str())]).send().await?;
        let ok = r.status().is_success();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        // The charger answers {"<key>": true} or {"<key>": "error text"}.
        if !ok || body[key] != json!(true) {
            bail!("go-e refused {key}={v}: {}", body[key].as_str().unwrap_or("error"));
        }
        Ok(())
    }

    /// Publish a status; `Null` marks everything unavailable.
    fn apply(&self, s: Value) {
        let guard = self.ids.lock();
        let Some(ids) = guard.as_ref() else { return };
        let hub = &self.hub;
        let na = s.is_null();
        let put = |id: &str, st: Option<String>, attrs: Value| {
            let mut a = Attributes::new();
            if let Value::Object(m) = attrs {
                a.extend(m);
            }
            hub.set_state(id, &st.filter(|_| !na).unwrap_or_else(|| crate::core::STATE_UNAVAILABLE.into()), a, Context::new());
        };
        let num = crate::integrations::demo::fmt_num;
        let kwh = |v: &Value| v.as_f64().map(|wh| num((wh / 10.0).round() / 100.0));
        let status = s["car"].as_u64().and_then(|c| STATUSES.get(c as usize)).copied().unwrap_or("unknown");
        put(&ids.status, Some(status.into()), json!({"friendly_name": format!("{} Status", ids.name), "device_class": "enum", "options": STATUSES, "error_code": s["err"], "icon": "mdi:ev-station"}));
        put(&ids.power, s["nrg"].get(11).and_then(Value::as_f64).map(|w| num(w.round())), json!({"friendly_name": format!("{} Power", ids.name), "unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"}));
        put(&ids.session, kwh(&s["wh"]), json!({"friendly_name": format!("{} Session energy", ids.name), "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"}));
        put(&ids.total, kwh(&s["eto"]), json!({"friendly_name": format!("{} Total energy", ids.name), "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"}));
        let charging = s["frc"].as_u64().map(|f| if f == 1 { "off" } else { "on" }.to_owned());
        put(&ids.charging, charging, json!({"friendly_name": format!("{} Charging", ids.name), "icon": "mdi:ev-plug-type2", "allowed_now": s["alw"]}));
        let max = s["ama"].as_f64().unwrap_or(32.0).clamp(6.0, 32.0);
        put(&ids.current, s["amp"].as_f64().map(num), json!({"friendly_name": format!("{} Charging current", ids.name), "min": 6, "max": max, "step": 1, "mode": "slider", "unit_of_measurement": "A", "icon": "mdi:current-ac"}));
        if let Some(p) = &ids.phases {
            let mode = s["psm"].as_u64().and_then(|m| PHASE_MODES.get(m as usize)).map(|m| m.to_string());
            put(p, mode, json!({"friendly_name": format!("{} Phase mode", ids.name), "options": PHASE_MODES, "icon": "mdi:sine-wave"}));
        }
        drop(guard);
        *self.status.lock() = s;
    }

    /// Map one service call on one entity to an `/api/set` key and value.
    fn command(&self, entity_id: &str, service: &str, data: &serde_json::Map<String, Value>) -> Result<(&'static str, Value)> {
        let guard = self.ids.lock();
        let ids = guard.as_ref().ok_or_else(|| anyhow!("charger not ready"))?;
        if entity_id == ids.charging {
            let on = match service {
                "turn_on" => true,
                "turn_off" => false,
                "toggle" => self.status.lock()["frc"] == json!(1),
                s => bail!("switch.{s} is not supported by go-e"),
            };
            // Off = force stop; on = neutral (the charger's own schedule/PV logic decides).
            return Ok(("frc", json!(if on { 0 } else { 1 })));
        }
        if entity_id == ids.current {
            if service != "set_value" {
                bail!("number.{service} is not supported by go-e");
            }
            let v = data.get("value").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("value required"))?;
            let max = self.status.lock()["ama"].as_f64().unwrap_or(32.0).clamp(6.0, 32.0);
            if !(6.0..=max).contains(&v.round()) {
                bail!("charging current must be between 6 and {max} A");
            }
            return Ok(("amp", json!(v.round() as u64)));
        }
        if ids.phases.as_deref() == Some(entity_id) {
            if service != "select_option" {
                bail!("select.{service} is not supported by go-e");
            }
            let opt = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
            let i = PHASE_MODES.iter().position(|m| *m == opt).ok_or_else(|| anyhow!("unknown phase mode '{opt}' (auto, 1_phase, 3_phase)"))?;
            return Ok(("psm", json!(i)));
        }
        bail!("{entity_id} is read-only")
    }
}

struct Owner(Arc<Charger>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("go_e:{}", self.0.base)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        for id in &call.entity_ids {
            let (key, value) = self.0.command(id, &call.service, &call.data)?;
            self.0.set(key, value).await?;
        }
        let s = self.0.fetch().await?;
        self.0.apply(s);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use axum::extract::Query;
    use axum::routing::get;
    use std::collections::HashMap;

    #[tokio::test]
    async fn charger_entities_and_commands() {
        let st = Arc::new(Mutex::new(json!({"car": 2, "amp": 16, "ama": 16, "frc": 0, "alw": true,
            "nrg": [230, 231, 229, 0, 16.1, 16.0, 15.9, 3700, 3690, 3650, 0, 11040.4], "wh": 5234.0, "eto": 1_234_567.0,
            "err": 0, "psm": 0, "fna": "Garage", "sse": "012345", "typ": "go-eCharger_V4", "fwv": "56.2"})));
        let (s1, s2) = (st.clone(), st.clone());
        let app = axum::Router::new()
            .route("/api/status", get(move || { let s = s1.clone(); async move { axum::Json(s.lock().clone()) } }))
            .route("/api/set", get(move |Query(q): Query<HashMap<String, String>>| {
                let s = s2.clone();
                async move {
                    let (k, v) = q.into_iter().next().unwrap();
                    let v: Value = serde_json::from_str(&v).unwrap();
                    if k == "amp" && v.as_u64() > Some(16) {
                        return axum::Json(json!({ k: "value out of range" }));
                    }
                    s.lock()[&k] = v;
                    axum::Json(json!({ k: true }))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (h, _d) = hub();
        let _c = setup(&h, &GoE, "go_e", "g1", json!({"host": "192.0.2.30", "x_base_url": base})).await.unwrap();

        assert_eq!(state(&h, "sensor.garage_status"), "charging");
        assert_eq!(state(&h, "sensor.garage_power"), "11040");
        assert_eq!(state(&h, "sensor.garage_session_energy"), "5.23");
        assert_eq!(state(&h, "sensor.garage_total_energy"), "1234.57");
        assert_eq!(state(&h, "switch.garage_charging"), "on");
        assert_eq!(state(&h, "number.garage_charging_current"), "16");
        assert_eq!(attr(&h, "number.garage_charging_current", "max"), json!(16.0));
        assert_eq!(state(&h, "select.garage_phase_mode"), "auto");

        call(&h, "switch", "turn_off", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(st.lock()["frc"], json!(1));
        assert_eq!(state(&h, "switch.garage_charging"), "off");
        call(&h, "switch", "toggle", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(st.lock()["frc"], json!(0), "on = back to the charger's own logic");

        call(&h, "number", "set_value", json!({"entity_id": "number.garage_charging_current", "value": 10})).await.unwrap();
        assert_eq!(state(&h, "number.garage_charging_current"), "10");
        assert!(call(&h, "number", "set_value", json!({"entity_id": "number.garage_charging_current", "value": 20})).await.is_err(), "above the charger's max");
        call(&h, "select", "select_option", json!({"entity_id": "select.garage_phase_mode", "option": "1_phase"})).await.unwrap();
        assert_eq!(st.lock()["psm"], json!(1));
        assert!(call(&h, "select", "select_option", json!({"entity_id": "select.garage_phase_mode", "option": "2_phase"})).await.is_err());
    }
}
