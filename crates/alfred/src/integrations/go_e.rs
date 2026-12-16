//! `go_e`: go-e Charger (Gemini, HOMEfix, HOME+ V3/V4) wallboxes over the
//! local HTTP API v2 (`/api/status`, `/api/set`; no cloud). Enable it in the
//! go-e app if needed: Internet → Advanced settings → "Local HTTP API v2".
//!
//! Entities: the shared EV charger set ([`super::ev_charger`]): charging
//! status, power, session and lifetime energy, a "Charging" switch (off =
//! stop, on = follow the charger's own logic again), the charging current
//! (A) and, on chargers with phase switching, the phase mode. With the price
//! services (`energy.cheapest_window`) an automation can charge in the
//! cheapest hours.

use super::ev_charger::{Command, Entities, Owner, Reading, Switch, Vendor};
use super::{Integration, Meta, SetupCtx};
use crate::core::EntityOwner;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const KEYS: &str = "car,amp,ama,frc,alw,nrg,wh,eto,err,psm,fna,sse,typ,fwv";
const STATUSES: [&str; 6] = ["unknown", "idle", "charging", "waiting_for_car", "complete", "error"];

pub struct GoE;

const META: Meta = Meta::new(
    "go_e",
    "go-e Charger",
    "go-e EV chargers on the local network (HTTP API v2): status, power, energy, start/stop, charging current and phase mode",
);

#[async_trait]
impl Integration for GoE {
    fn meta(&self) -> &Meta {
        &META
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
        let charger = Arc::new(Charger { http, base, ev: Entities::new(ctx.hub.clone(), &STATUSES), status: Mutex::new(Value::Null) });
        let first = charger.fetch().await.map_err(|e| e.context(format!("no go-e charger with the local API v2 at {host} (enable it in the go-e app)")))?;

        let name = ctx.opt_str("name").or_else(|| first["fna"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)).unwrap_or_else(|| "go-e Charger".into());
        let serial = first["sse"].as_str().map(str::to_owned).unwrap_or_else(|| host.clone());
        let mut device = super::webostv::device_for("go_e", &name, "go-e", first["typ"].as_str().map(str::to_owned), &format!("go_e_{serial}"));
        device.sw_version = first["fwv"].as_str().map(str::to_owned);
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(charger.clone()));
        charger.ev.add(ctx, str::to_owned, name, device, first["psm"].is_number(), owner);
        charger.apply(first);

        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(10.0).clamp(3.0, 300.0) as u64);
        ctx.spawn(async move {
            let mut misses = crate::integrations::Misses::default();
            loop {
                tokio::time::sleep(every).await;
                match charger.fetch().await {
                    Ok(s) => {
                        misses.ok();
                        charger.apply(s);
                    }
                    Err(e) => {
                        if misses.fail() {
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

struct Charger {
    http: reqwest::Client,
    base: String,
    ev: Entities,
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
        self.ev.publish(&reading(&s), !s.is_null());
        *self.status.lock() = s;
    }
}

/// `/api/status` → the shared reading.
fn reading(s: &Value) -> Reading {
    let attrs = |v: Value| v.as_object().cloned().unwrap_or_default();
    let kwh = |v: &Value| v.as_f64().map(|wh| (wh / 10.0).round() / 100.0);
    Reading {
        status: s["car"].as_u64().and_then(|c| STATUSES.get(c as usize)).copied().unwrap_or("unknown"),
        status_attrs: attrs(json!({"error_code": s["err"]})),
        power_w: s["nrg"].get(11).and_then(Value::as_f64).map(f64::round),
        session_kwh: kwh(&s["wh"]),
        total_kwh: kwh(&s["eto"]),
        charging: s["frc"].as_u64().map(|f| f != 1),
        charging_attrs: attrs(json!({"allowed_now": s["alw"]})),
        current_a: s["amp"].as_f64(),
        current_min: 6,
        current_max: max_amps(s),
        current_attrs: Default::default(),
        phase_mode: s["psm"].as_u64().map(|m| m as usize),
    }
}

/// The charger's current limit (`ama`), 6–32 A.
fn max_amps(s: &Value) -> f64 {
    s["ama"].as_f64().unwrap_or(32.0).clamp(6.0, 32.0)
}

#[async_trait]
impl Vendor for Charger {
    const LABEL: &'static str = "go-e";
    fn entities(&self) -> &Entities {
        &self.ev
    }
    fn owner_name(&self) -> String {
        format!("go_e:{}", self.base)
    }
    /// One command → one `/api/set` key and value.
    async fn execute(&self, cmd: Command) -> Result<()> {
        let (key, value) = match cmd {
            Command::Charging(sw) => {
                let on = match sw {
                    Switch::On => true,
                    Switch::Off => false,
                    Switch::Toggle => self.status.lock()["frc"] == json!(1),
                };
                // Off = force stop; on = neutral (the charger's own schedule/PV logic decides).
                ("frc", json!(if on { 0 } else { 1 }))
            }
            Command::Current(v) => {
                let max = max_amps(&self.status.lock());
                if !(6.0..=max).contains(&v.round()) {
                    bail!("charging current must be between 6 and {max} A");
                }
                ("amp", json!(v.round() as u64))
            }
            Command::PhaseMode(i) => ("psm", json!(i)),
        };
        self.set(key, value).await
    }
    async fn after_commands(&self) -> Result<()> {
        let s = self.fetch().await?;
        self.apply(s);
        Ok(())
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
            .route(
                "/api/status",
                get(move || {
                    let s = s1.clone();
                    async move { axum::Json(s.lock().clone()) }
                }),
            )
            .route(
                "/api/set",
                get(move |Query(q): Query<HashMap<String, String>>| {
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
                }),
            );
        let base = crate::testkit::serve_url(app).await;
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
        let attrs = |id: &str| Value::Object(h.states.get(id).unwrap().attributes);
        let statuses = json!(["unknown", "idle", "charging", "waiting_for_car", "complete", "error"]);
        assert_eq!(
            attrs("sensor.garage_status"),
            json!({"friendly_name": "Garage Status", "device_class": "enum", "options": statuses, "error_code": 0, "icon": "mdi:ev-station"})
        );
        assert_eq!(
            attrs("sensor.garage_power"),
            json!({"friendly_name": "Garage Power", "unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"})
        );
        assert_eq!(
            attrs("sensor.garage_session_energy"),
            json!({"friendly_name": "Garage Session energy", "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"})
        );
        assert_eq!(
            attrs("sensor.garage_total_energy"),
            json!({"friendly_name": "Garage Total energy", "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"})
        );
        assert_eq!(attrs("switch.garage_charging"), json!({"friendly_name": "Garage Charging", "icon": "mdi:ev-plug-type2", "allowed_now": true}));
        assert_eq!(
            attrs("number.garage_charging_current"),
            json!({"friendly_name": "Garage Charging current", "min": 6, "max": 16.0, "step": 1, "mode": "slider", "unit_of_measurement": "A", "icon": "mdi:current-ac"})
        );
        assert_eq!(
            attrs("select.garage_phase_mode"),
            json!({"friendly_name": "Garage Phase mode", "options": ["auto", "1_phase", "3_phase"], "icon": "mdi:sine-wave"})
        );
        for (uid, id) in [
            ("status", "sensor.garage_status"),
            ("power", "sensor.garage_power"),
            ("session_energy", "sensor.garage_session_energy"),
            ("total_energy", "sensor.garage_total_energy"),
            ("charging", "switch.garage_charging"),
            ("current", "number.garage_charging_current"),
            ("phase_mode", "select.garage_phase_mode"),
        ] {
            assert_eq!(h.registry.entity_by_unique_id("go_e", &format!("g1:{uid}")).map(|e| e.entity_id).as_deref(), Some(id));
        }
        // Only the controllable entities have the charger as owner.
        assert!(h.services.owner("sensor.garage_power").is_none());
        assert!(["switch.garage_charging", "number.garage_charging_current", "select.garage_phase_mode"]
            .iter()
            .all(|e| h.services.owner(e).is_some_and(|o| o.owner_name().starts_with("go_e:http://"))));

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
