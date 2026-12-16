//! `tenko`: Tenko electric heating boilers through the Tenko cloud API (`https://my.tenko.ua/api/`,
//! account login + password). The published API is cloud-only; there is no documented local access.
//!
//! Two API families, detected at setup: "Smart" boilers (`/api/v1.2/smart/…`, one `full_data` call
//! per refresh) and the older controllers (`/api/v1/…`: `total_state`, `used_chart_type`,
//! `const_temp`). Auth: `POST /api/v1/auth` (form `login`, `password`) → bearer token; a refused call
//! logs in again once. One boiler per account (the API has no device ids).
//!
//! Entities (only fields whose meaning is clear from the API):
//! - `climate.<name>`: current = `AT`, target = constant temperature (`COT`). `heat` = constant
//!   temperature (`USE: Temp`), `auto` = the boiler's own schedule; presets `daily` / `weekly` pick the
//!   daily or weekly chart. Setting a temperature switches to constant temperature.
//! - Sensors: flow / return water temperature, pressure (bar), power level (`POW`), energy for the last
//!   30 days (`STAT`) and today (`DSTAT`, Smart). Binary sensor: circulation pump.
//!
//! The raw state is kept in the climate entity's `tenko` attribute for anything not mapped yet.

use super::{Integration, Meta, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const DOMAIN: &str = "tenko";
const API: &str = "https://my.tenko.ua/api";
const MIN_TEMP: f64 = 5.0;
const MAX_TEMP: f64 = 35.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Family {
    V1,
    Smart,
}

/// A number the API sends as a string or a number.
fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().replace(',', ".").parse().ok())
}

/// "On", or ["On", [...]] (Smart pump).
fn on(v: &Value) -> Option<bool> {
    let s = v.as_str().or_else(|| v.get(0)?.as_str())?;
    Some(s.eq_ignore_ascii_case("on"))
}

struct Api {
    http: reqwest::Client,
    base: String,
    login: String,
    password: String,
    token: tokio::sync::Mutex<Option<String>>,
}

impl Api {
    async fn auth(&self) -> Result<String> {
        let r = self
            .http
            .post(format!("{}/v1/auth", self.base))
            .timeout(Duration::from_secs(20))
            .header("Accept", "application/json")
            .form(&[("login", self.login.as_str()), ("password", self.password.as_str())])
            .send()
            .await?;
        let v: Value = r.json().await.map_err(|_| anyhow!("unexpected answer from the Tenko login"))?;
        match (v["status"].as_str(), v["token"].as_str()) {
            (Some("ok"), Some(t)) if !t.is_empty() => Ok(t.to_owned()),
            _ => bail!("Tenko login refused: {}", v["message"].as_str().unwrap_or("wrong login or password")),
        }
    }

    /// GET or POST (with a JSON body) under the API base; logs in again once when refused.
    async fn call(&self, path: &str, body: Option<&Value>) -> Result<Value> {
        for attempt in 0..2 {
            let token = {
                let mut t = self.token.lock().await;
                if t.is_none() || attempt == 1 {
                    *t = Some(self.auth().await?);
                }
                t.clone().unwrap_or_default()
            };
            let url = format!("{}/{path}", self.base);
            let req = match body {
                Some(b) => self.http.post(&url).timeout(Duration::from_secs(20)).json(b),
                None => self.http.get(&url).timeout(Duration::from_secs(20)),
            };
            let r = req.header("Accept", "application/json").bearer_auth(&token).send().await?;
            let status = r.status();
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) && attempt == 0 {
                continue;
            }
            if status == StatusCode::NOT_FOUND {
                bail!("{path}: not available on this boiler");
            }
            let v: Value = r.json().await.map_err(|_| anyhow!("{path}: unexpected answer (HTTP {status})"))?;
            if v["status"].as_str() == Some("error") {
                let msg = v["message"].as_str().unwrap_or("error").to_owned();
                let lower = msg.to_lowercase();
                if attempt == 0 && ["token", "auth", "login"].iter().any(|w| lower.contains(w)) {
                    continue;
                }
                bail!("Tenko: {msg}");
            }
            if !status.is_success() {
                bail!("{path}: HTTP {status}");
            }
            return Ok(v);
        }
        bail!("Tenko refused the request after logging in again")
    }
}

/// One refresh, the same shape for both families: {state, charts:{USE, COT}}.
async fn fetch(api: &Api, fam: Family) -> Result<Value> {
    match fam {
        Family::Smart => {
            let v = api.call("v1.2/smart/full_data", None).await?;
            if !v["state"].is_object() {
                bail!("unexpected full_data answer");
            }
            Ok(json!({ "state": v["state"], "charts": { "USE": v["charts"]["USE"], "COT": v["charts"]["COT"] } }))
        }
        Family::V1 => {
            let state = api.call("v1/total_state", None).await?;
            if state.get("AT").is_none() && state.get("SN").is_none() {
                bail!("unexpected total_state answer");
            }
            let used = api.call("v1/used_chart_type", None).await?;
            let cot = api.call("v1/const_temp", None).await?;
            Ok(json!({ "state": state, "charts": { "USE": used["USE"], "COT": cot["COT"] } }))
        }
    }
}

pub struct Tenko;

const META: Meta = Meta::new(DOMAIN, "Tenko", "Tenko electric heating boilers via the Tenko cloud (account login + password): room and water temperatures, pressure, power, energy, constant temperature or the boiler's schedule");

#[async_trait]
impl Integration for Tenko {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["login", "password"],
            "properties": {
                "login": { "type": "string", "title": "Login", "description": "Your my.tenko.ua login" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "name": { "type": "string", "title": "Name", "default": "Boiler" },
                "scan_seconds": { "type": "integer", "title": "Refresh every (seconds)", "default": 60, "minimum": 30, "maximum": 600 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let login = ctx.opt_str("login").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("login is required"))?;
        let password = ctx.opt_str("password").filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("password is required"))?;
        let api = Api {
            http: crate::integrations::public_http().clone(),
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()).trim_end_matches('/').to_owned(),
            login,
            password,
            token: tokio::sync::Mutex::new(None),
        };
        // Smart boilers answer full_data; older controllers only the v1 calls.
        let (fam, first) = match fetch(&api, Family::Smart).await {
            Ok(v) => (Family::Smart, v),
            Err(e) if e.to_string().contains("login") => return Err(e),
            Err(_) => (Family::V1, fetch(&api, Family::V1).await.map_err(|e| e.context("no Tenko boiler found on this account"))?),
        };
        let name = ctx.opt_str("name").filter(|n| !n.is_empty()).unwrap_or_else(|| "Boiler".into());
        let serial = first["state"]["SN"].as_str().unwrap_or("tenko").to_owned();
        let mut device = super::webostv::device_for(
            DOMAIN,
            &name,
            "Tenko",
            Some(if fam == Family::Smart { "Smart".into() } else { "Controller".into() }),
            &format!("tenko_{serial}"),
        );
        device.sw_version = first["state"]["VER"].as_str().map(str::to_owned);
        let boiler = Arc::new(Boiler { hub: ctx.hub.clone(), api, fam, name: name.clone(), ids: Mutex::new(Ids::default()), last: Mutex::new(Value::Null) });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(boiler.clone()));
        let d = Some(device);
        let ids = Ids {
            climate: ctx.add_entity("climate", "climate", &name, d.clone(), None, Some(owner)),
            flow: ctx.add_entity("flow_temperature", "sensor", &format!("{name} Flow temperature"), d.clone(), None, None),
            ret: ctx.add_entity("return_temperature", "sensor", &format!("{name} Return temperature"), d.clone(), None, None),
            pressure: ctx.add_entity("pressure", "sensor", &format!("{name} Pressure"), d.clone(), None, None),
            power: ctx.add_entity("power_level", "sensor", &format!("{name} Power level"), d.clone(), None, None),
            energy_30d: ctx.add_entity("energy_30_days", "sensor", &format!("{name} Energy 30 days"), d.clone(), None, None),
            energy_today: (fam == Family::Smart).then(|| ctx.add_entity("energy_today", "sensor", &format!("{name} Energy today"), d.clone(), None, None)),
            pump: ctx.add_entity("pump", "binary_sensor", &format!("{name} Pump"), d, None, None),
        };
        *boiler.ids.lock() = ids;
        boiler.apply(first);

        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(60.0).clamp(30.0, 600.0) as u64);
        ctx.spawn(async move {
            let mut misses = crate::integrations::Misses::default();
            loop {
                tokio::time::sleep(every).await;
                match fetch(&boiler.api, boiler.fam).await {
                    Ok(v) => {
                        misses.ok();
                        boiler.apply(v);
                    }
                    Err(e) => {
                        if misses.fail() {
                            tracing::info!("tenko: {e:#}");
                            boiler.apply(Value::Null);
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

#[derive(Default)]
struct Ids {
    climate: String,
    flow: String,
    ret: String,
    pressure: String,
    power: String,
    energy_30d: String,
    energy_today: Option<String>,
    pump: String,
}

struct Boiler {
    hub: Arc<Hub>,
    api: Api,
    fam: Family,
    name: String,
    ids: Mutex<Ids>,
    last: Mutex<Value>,
}

impl Boiler {
    fn target(&self, v: &Value) -> Option<f64> {
        let c = &v["charts"]["COT"];
        num(if self.fam == Family::Smart { &c["x"] } else { &c["temp"] })
    }

    /// Publish a refresh; `Null` marks everything unavailable.
    fn apply(&self, v: Value) {
        let ids = self.ids.lock();
        let na = v.is_null();
        let s = &v["state"];
        let put = |id: &str, st: Option<String>, attrs: Value| {
            let mut a = Attributes::new();
            if let Value::Object(m) = attrs {
                a.extend(m);
            }
            self.hub.set_state(id, &st.filter(|_| !na).unwrap_or_else(|| crate::core::STATE_UNAVAILABLE.into()), a, Context::new());
        };
        let f = crate::integrations::demo::fmt_num;
        let temp = |key: &str, id: &str, label: &str| {
            put(
                id,
                num(&s[key]).map(f),
                json!({"friendly_name": format!("{} {label}", self.name), "unit_of_measurement": "°C", "device_class": "temperature", "state_class": "measurement"}),
            )
        };
        temp("WFT", &ids.flow, "Flow temperature");
        temp("RWFT", &ids.ret, "Return temperature");
        put(
            &ids.pressure,
            num(&s["PRS"]).map(f),
            json!({"friendly_name": format!("{} Pressure", self.name), "unit_of_measurement": "bar", "device_class": "pressure", "state_class": "measurement"}),
        );
        let pow = num(&s["POW"]);
        put(&ids.power, pow.map(f), json!({"friendly_name": format!("{} Power level", self.name), "state_class": "measurement", "icon": "mdi:flash"}));
        let stat = num(&s["STAT"]["kWt"]).or_else(|| num(&s["STAT"]));
        put(
            &ids.energy_30d,
            stat.map(f),
            json!({"friendly_name": format!("{} Energy 30 days", self.name), "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "measurement"}),
        );
        if let Some(id) = &ids.energy_today {
            put(
                id,
                num(&s["DSTAT"]).map(f),
                json!({"friendly_name": format!("{} Energy today", self.name), "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"}),
            );
        }
        let pump = on(&s["PMP"]);
        put(
            &ids.pump,
            pump.map(|b| if b { "on" } else { "off" }.to_owned()),
            json!({"friendly_name": format!("{} Pump", self.name), "device_class": "running"}),
        );

        let use_ = v["charts"]["USE"].as_str().unwrap_or("Temp");
        let hvac = if use_ == "Temp" { "heat" } else { "auto" };
        let preset = match use_ {
            "DChart" => "daily",
            "WChart" => "weekly",
            _ => "constant",
        };
        let heating = pow.is_some_and(|p| p > 0.0) || on(&s["HE1"]) == Some(true) || on(&s["HE2"]) == Some(true);
        use crate::core::features::climate as cf;
        put(
            &ids.climate,
            Some(hvac.into()),
            json!({
                "friendly_name": self.name, "hvac_modes": ["heat", "auto"], "preset_modes": ["constant", "daily", "weekly"], "preset_mode": preset,
                "current_temperature": num(&s["AT"]), "temperature": self.target(&v), "hvac_action": if heating { "heating" } else { "idle" },
                "min_temp": MIN_TEMP, "max_temp": MAX_TEMP, "target_temp_step": 0.5, "temperature_unit": "°C",
                "supported_features": cf::TARGET_TEMPERATURE | cf::PRESET_MODE, "attribution": "Data: Tenko cloud", "tenko": s,
            }),
        );
        drop(ids);
        *self.last.lock() = v;
    }

    fn path(&self, name: &str) -> String {
        match self.fam {
            Family::Smart => format!("v1.2/smart/{name}"),
            Family::V1 => format!("v1/{name}"),
        }
    }

    async fn set_use(&self, chart: &str) -> Result<()> {
        self.api.call(&self.path("used_chart_type"), Some(&json!({ "USE": chart }))).await.map(drop)
    }

    async fn command(&self, call: &ServiceCall) -> Result<()> {
        let last = self.last.lock().clone();
        let use_ = last["charts"]["USE"].as_str().unwrap_or("Temp").to_owned();
        match call.service.as_str() {
            "set_temperature" => {
                let t = call.data.get("temperature").and_then(num).ok_or_else(|| anyhow!("temperature required"))?;
                if !(MIN_TEMP..=MAX_TEMP).contains(&t) {
                    bail!("temperature must be {MIN_TEMP}–{MAX_TEMP} °C");
                }
                let t = format!("{}", (t * 2.0).round() / 2.0);
                let body = match self.fam {
                    // Keep the second constant-temperature value as it is.
                    Family::Smart => json!({ "COT": { "x": t, "y": last["charts"]["COT"]["y"].as_str().unwrap_or("0") } }),
                    Family::V1 => json!({ "COT": { "status": "On", "temp": t } }),
                };
                self.api.call(&self.path("const_temp"), Some(&body)).await?;
                if use_ != "Temp" {
                    self.set_use("Temp").await?;
                }
                Ok(())
            }
            "set_hvac_mode" => match call.get_str("hvac_mode").unwrap_or("") {
                "heat" => self.set_use("Temp").await,
                "auto" if use_ == "Temp" => self.set_use("WChart").await,
                "auto" => Ok(()),
                m => bail!("hvac mode {m} is not supported (heat, auto)"),
            },
            "set_preset_mode" => match call.get_str("preset_mode").unwrap_or("") {
                "constant" => self.set_use("Temp").await,
                "daily" => self.set_use("DChart").await,
                "weekly" => self.set_use("WChart").await,
                p => bail!("preset {p} is not supported (constant, daily, weekly)"),
            },
            s => bail!("climate.{s} is not supported by Tenko"),
        }
    }
}

struct Owner(Arc<Boiler>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("tenko:{}", self.0.api.login)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        self.0.command(&call).await?;
        let v = fetch(&self.0.api, self.0.fam).await?;
        self.0.apply(v);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests;
