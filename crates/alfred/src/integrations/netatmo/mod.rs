//! `netatmo`: Netatmo Energy (thermostats, smart radiator valves) and Weather
//! (station + modules) through the Netatmo Connect API, signed in with OAuth2
//! (the user's own app at dev.netatmo.com; see `integrations::oauth2`).
//!
//! - One `climate` per heated room: `auto` (schedule), `heat` (manual
//!   setpoint), `off`; presets `schedule`, `away`, `frost_guard` (home-wide)
//!   and `boost` (room at max). `hvac_action` from the room's heating request.
//! - Weather station: temperature, humidity, CO2, noise, pressure, rain and
//!   wind sensors per module.
//!
//! Polled every few minutes (Netatmo allows 500 requests per hour per user);
//! a change made from Alfred refreshes the home right away.

use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::oauth2::{Session, Spec};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const API: &str = "https://api.netatmo.com";
/// Modules that heat a room.
const HEATING_MODULES: &[&str] = &["NATherm1", "NRV", "OTM", "BNS", "NAPlug", "OTH", "BNTH", "NLC"];

pub struct Netatmo;

pub fn spec() -> Spec {
    Spec {
        authorize_url: "https://api.netatmo.com/oauth2/authorize".into(),
        token_url: "https://api.netatmo.com/oauth2/token".into(),
        scopes: vec!["read_thermostat".into(), "write_thermostat".into(), "read_station".into()],
        extra: vec![],
        pkce: false,
        console_url: "https://dev.netatmo.com/apps/".into(),
        ..Default::default()
    }
}

const META: Meta = Meta::new("netatmo", "Netatmo", "Netatmo Energy thermostats and radiator valves (one climate per room) and the Weather station. Needs your own app at dev.netatmo.com with the hub's redirect URI.");

#[async_trait]
impl Integration for Netatmo {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scan_minutes": { "type": "integer", "title": "Refresh every (minutes)", "default": 5, "minimum": 2, "maximum": 60 }
            }
        })
    }
    fn oauth2(&self) -> Option<Spec> {
        Some(spec())
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let session = Session::for_entry(&ctx.hub, &ctx.entry, spec())?;
        let api = Arc::new(Api {
            http: crate::integrations::public_http().clone(),
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()).trim_end_matches('/').to_owned(),
            session,
        });
        let homes = api.get("/api/homesdata", &[]).await?;
        let mut rooms: Vec<Arc<Room>> = vec![];
        for h in homes["body"]["homes"].as_array().into_iter().flatten() {
            let Some(home_id) = h["id"].as_str() else { continue };
            let home_name = h["name"].as_str().unwrap_or("Home").to_owned();
            let heating: HashMap<&str, &str> = h["modules"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| Some((m["id"].as_str()?, m["type"].as_str()?)))
                .filter(|(_, t)| HEATING_MODULES.contains(t))
                .collect();
            for r in h["rooms"].as_array().into_iter().flatten() {
                let Some(room_id) = r["id"].as_str() else { continue };
                let mods: Vec<&str> = r["module_ids"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|m| heating.contains_key(m)).collect();
                if mods.is_empty() {
                    continue;
                }
                let name = r["name"].as_str().unwrap_or(room_id).to_owned();
                let model = heating.get(mods[0]).map(|t| (*t).to_owned());
                let device =
                    super::webostv::device_for("netatmo", &format!("{name} ({home_name})"), "Netatmo", model, &format!("netatmo_room_{home_id}_{room_id}"));
                let room = Arc::new(Room {
                    api: api.clone(),
                    hub: ctx.hub.clone(),
                    home_id: home_id.to_owned(),
                    room_id: room_id.to_owned(),
                    entity_id: Mutex::new(String::new()),
                    name: name.clone(),
                    last: Mutex::new(Value::Null),
                    home_mode: Mutex::new(None),
                });
                let eid = ctx.add_entity(&format!("room_{home_id}_{room_id}"), "climate", &name, Some(device), None, Some(room.clone()));
                *room.entity_id.lock() = eid;
                rooms.push(room);
            }
        }
        let stations = match api.get("/api/getstationsdata", &[]).await {
            Ok(v) => v["body"]["devices"].as_array().cloned().unwrap_or_default(),
            Err(e) => {
                tracing::info!("netatmo: no weather data ({e:#})");
                vec![]
            }
        };
        let mut sensors: Vec<(String, String, &'static str)> = vec![]; // (entity, module id, measure)
        for st in &stations {
            for m in std::iter::once(st).chain(st["modules"].as_array().into_iter().flatten()) {
                let Some(mid) = m["_id"].as_str() else { continue };
                let mname = m["module_name"].as_str().or(st["station_name"].as_str()).unwrap_or("Netatmo").to_owned();
                let device = super::webostv::device_for("netatmo", &mname, "Netatmo", m["type"].as_str().map(str::to_owned), &format!("netatmo_{mid}"));
                for key in m["data_type"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    for (measure, label, _, _, _) in MEASURES.iter().filter(|x| x.2 == key) {
                        let eid = ctx.add_entity(&format!("{mid}_{measure}"), "sensor", &format!("{mname} {label}"), Some(device.clone()), None, None);
                        sensors.push((eid, mid.to_owned(), measure));
                    }
                }
            }
        }
        let poll = Arc::new(Poller { api: api.clone(), hub: ctx.hub.clone(), rooms, sensors });
        poll.homes().await;
        poll.publish_stations(&stations);
        let every = match ctx.opt_f64("x_scan_ms") {
            Some(ms) if cfg!(test) => Duration::from_millis(ms as u64),
            _ => Duration::from_secs(60 * ctx.opt_f64("scan_minutes").unwrap_or(5.0).clamp(2.0, 60.0) as u64),
        };
        ctx.spawn(async move {
            let mut misses = crate::integrations::Misses::default();
            loop {
                tokio::time::sleep(every).await;
                poll.homes().await;
                if !poll.sensors.is_empty() {
                    match poll.api.get("/api/getstationsdata", &[]).await {
                        Ok(v) => {
                            misses.ok();
                            poll.publish_stations(v["body"]["devices"].as_array().map(Vec::as_slice).unwrap_or_default());
                        }
                        Err(e) => {
                            let gone = misses.fail();
                            tracing::warn!("netatmo weather: {e:#}");
                            // Stale readings must not look current: unavailable after 3 failed polls.
                            if gone {
                                poll.publish_stations(&[]);
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

/// (measure key, label, dashboard_data key, unit, device_class)
const MEASURES: &[(&str, &str, &str, &str, &str)] = &[
    ("temperature", "Temperature", "Temperature", "°C", "temperature"),
    ("humidity", "Humidity", "Humidity", "%", "humidity"),
    ("co2", "CO2", "CO2", "ppm", "carbon_dioxide"),
    ("noise", "Noise", "Noise", "dB", "sound_pressure"),
    ("pressure", "Pressure", "Pressure", "hPa", "atmospheric_pressure"),
    ("rain", "Rain", "Rain", "mm", "precipitation"),
    ("wind_strength", "Wind", "Wind", "km/h", "wind_speed"),
];

fn dashboard_key(measure: &str) -> &'static str {
    match measure {
        "wind_strength" => "WindStrength",
        m => MEASURES.iter().find(|x| x.0 == m).map(|x| x.2).unwrap_or(""),
    }
}

struct Api {
    http: reqwest::Client,
    base: String,
    session: Arc<Session>,
}

impl Api {
    async fn send(&self, method: Method, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let method = &method;
        let send = |token: String| async move {
            let r = self
                .http
                .request(method.clone(), format!("{}{path}", self.base))
                .timeout(Duration::from_secs(20))
                .bearer_auth(&token)
                .query(query)
                .send()
                .await
                .map_err(|e| anyhow!("Netatmo unreachable: {e}"))?;
            let st = r.status();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            Ok((st, v))
        };
        // Netatmo: 403 + code 2/3 = expired / invalid token.
        let refused = |(st, v): &(StatusCode, Value)| {
            *st == StatusCode::UNAUTHORIZED || (*st == StatusCode::FORBIDDEN && matches!(v["error"]["code"].as_i64(), Some(2 | 3)))
        };
        let (st, v) = self.session.with_retry(send, refused).await?;
        if !st.is_success() {
            bail!("Netatmo answered {st}: {}", v["error"]["message"].as_str().unwrap_or("").chars().take(160).collect::<String>());
        }
        Ok(v)
    }
    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        self.send(Method::GET, path, query).await
    }
    async fn post(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        self.send(Method::POST, path, query).await
    }
}

struct Poller {
    api: Arc<Api>,
    hub: Arc<Hub>,
    rooms: Vec<Arc<Room>>,
    sensors: Vec<(String, String, &'static str)>,
}

impl Poller {
    async fn homes(&self) {
        let mut ids: Vec<&str> = self.rooms.iter().map(|r| r.home_id.as_str()).collect();
        ids.dedup();
        let rooms: Vec<&Room> = self.rooms.iter().map(|r| r.as_ref()).collect();
        for home in ids {
            refresh_home(&self.api, &rooms, home).await;
        }
    }

    fn publish_stations(&self, stations: &[Value]) {
        let mut data: HashMap<String, (Value, bool)> = HashMap::new();
        for st in stations {
            for m in std::iter::once(st).chain(st["modules"].as_array().into_iter().flatten()) {
                if let Some(id) = m["_id"].as_str() {
                    data.insert(id.to_owned(), (m["dashboard_data"].clone(), m["reachable"].as_bool().unwrap_or(true)));
                }
            }
        }
        for (eid, mid, measure) in &self.sensors {
            let (_, _, _, unit, dc) = MEASURES.iter().find(|x| x.0 == *measure).copied().unwrap_or(("", "", "", "", ""));
            let (dash, ok) = data.get(mid).cloned().unwrap_or((Value::Null, false));
            let mut a = Attributes::new();
            a.insert("unit_of_measurement".into(), json!(unit));
            a.insert("device_class".into(), json!(dc));
            a.insert("state_class".into(), json!("measurement"));
            a.insert("attribution".into(), json!("Data: Netatmo"));
            let st = match dash[dashboard_key(measure)].as_f64() {
                Some(v) if ok => crate::integrations::demo::fmt_num(v),
                _ => crate::core::STATE_UNAVAILABLE.into(),
            };
            self.hub.set_state(eid, &st, a, Context::new());
        }
    }
}

/// `homestatus` for one home → every room of it publishes.
async fn refresh_home(api: &Api, rooms: &[&Room], home_id: &str) {
    match api.get("/api/homestatus", &[("home_id", home_id.to_owned())]).await {
        Ok(v) => {
            let home = &v["body"]["home"];
            let mode = home["rooms"]
                .as_array()
                .and_then(|rs| rs.iter().find_map(|r| r["therm_setpoint_mode"].as_str().filter(|m| matches!(*m, "away" | "hg")).map(str::to_owned)));
            for room in rooms.iter().filter(|r| r.home_id == home_id) {
                let r = home["rooms"].as_array().and_then(|rs| rs.iter().find(|r| r["id"].as_str() == Some(&room.room_id))).cloned().unwrap_or(Value::Null);
                *room.last.lock() = r;
                *room.home_mode.lock() = mode.clone();
                room.publish();
            }
        }
        Err(e) => {
            tracing::warn!("netatmo home {home_id}: {e:#}");
            for room in rooms.iter().filter(|r| r.home_id == home_id) {
                *room.last.lock() = Value::Null;
                room.publish();
            }
        }
    }
}

struct Room {
    api: Arc<Api>,
    hub: Arc<Hub>,
    home_id: String,
    room_id: String,
    entity_id: Mutex<String>,
    name: String,
    /// Last `homestatus` room object.
    last: Mutex<Value>,
    /// Home-wide away / frost-guard mode when active.
    home_mode: Mutex<Option<String>>,
}

pub const PRESETS: &[&str] = &["schedule", "away", "frost_guard", "boost"];

impl Room {
    fn publish(&self) {
        let r = self.last.lock().clone();
        let id = self.entity_id.lock().clone();
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("hvac_modes".into(), json!(["auto", "heat", "off"]));
        a.insert("preset_modes".into(), json!(PRESETS));
        a.insert("min_temp".into(), json!(7));
        a.insert("max_temp".into(), json!(30));
        a.insert("target_temp_step".into(), json!(0.5));
        a.insert("temperature_unit".into(), json!("°C"));
        use crate::core::features::climate as f;
        a.insert("supported_features".into(), json!(f::TARGET_TEMPERATURE | f::PRESET_MODE | f::TURN_OFF | f::TURN_ON));
        if r.is_null() || r["reachable"].as_bool() == Some(false) {
            self.hub.set_state(&id, crate::core::STATE_UNAVAILABLE, a, Context::new());
            return;
        }
        let mode = r["therm_setpoint_mode"].as_str().unwrap_or("schedule");
        let hvac = match mode {
            "off" => "off",
            "manual" | "max" => "heat",
            _ => "auto",
        };
        let preset = match (mode, self.home_mode.lock().as_deref()) {
            ("max", _) => "boost",
            ("away", _) | (_, Some("away")) => "away",
            ("hg", _) | (_, Some("hg")) => "frost_guard",
            _ => "schedule",
        };
        if let Some(t) = r["therm_measured_temperature"].as_f64() {
            a.insert("current_temperature".into(), json!(t));
        }
        if let Some(t) = r["therm_setpoint_temperature"].as_f64() {
            a.insert("temperature".into(), json!(t));
        }
        a.insert("preset_mode".into(), json!(preset));
        let heating = r["heating_power_request"].as_f64().unwrap_or(0.0) > 0.0;
        a.insert(
            "hvac_action".into(),
            json!(if hvac == "off" {
                "off"
            } else if heating {
                "heating"
            } else {
                "idle"
            }),
        );
        if let Some(w) = r["open_window"].as_bool() {
            a.insert("open_window".into(), json!(w));
        }
        self.hub.set_state(&id, hvac, a, Context::new());
    }

    async fn set_room(&self, mode: &str, temp: Option<f64>) -> Result<()> {
        let mut q = vec![("home_id", self.home_id.clone()), ("room_id", self.room_id.clone()), ("mode", mode.to_owned())];
        if let Some(t) = temp {
            q.push(("temp", format!("{t}")));
        }
        self.api.post("/api/setroomthermpoint", &q).await.map(|_| ())
    }

    async fn set_home(&self, mode: &str) -> Result<()> {
        self.api.post("/api/setthermmode", &[("home_id", self.home_id.clone()), ("mode", mode.to_owned())]).await.map(|_| ())
    }
}

#[async_trait]
impl EntityOwner for Room {
    fn owner_name(&self) -> String {
        "netatmo".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.service.as_str() {
            "set_temperature" => {
                if call.get_str("hvac_mode") == Some("off") {
                    self.set_room("off", None).await?;
                } else {
                    let t = call.get_f64("temperature").ok_or_else(|| anyhow!("temperature required"))?;
                    if !(7.0..=30.0).contains(&t) {
                        bail!("temperature must be between 7 and 30 °C");
                    }
                    self.set_room("manual", Some((t * 2.0).round() / 2.0)).await?;
                }
            }
            "set_hvac_mode" => match call.get_str("hvac_mode").unwrap_or("") {
                "off" => self.set_room("off", None).await?,
                "auto" => self.set_room("home", None).await?,
                "heat" => {
                    let t = self.last.lock()["therm_setpoint_temperature"].as_f64().unwrap_or(20.0);
                    self.set_room("manual", Some(t)).await?
                }
                m => bail!("unsupported hvac_mode {m} (auto, heat, off)"),
            },
            "turn_off" => self.set_room("off", None).await?,
            "turn_on" => self.set_room("home", None).await?,
            "set_preset_mode" => match call.get_str("preset_mode").unwrap_or("") {
                "schedule" => {
                    if self.home_mode.lock().is_some() {
                        self.set_home("schedule").await?;
                    }
                    self.set_room("home", None).await?
                }
                "away" => self.set_home("away").await?,
                "frost_guard" => self.set_home("hg").await?,
                "boost" => self.set_room("max", None).await?,
                p => bail!("unsupported preset {p} ({})", PRESETS.join(", ")),
            },
            s => bail!("climate.{s} is not supported by Netatmo"),
        }
        // Reflect the change now rather than at the next poll.
        refresh_home(&self.api, &[self], &self.home_id).await;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests;
