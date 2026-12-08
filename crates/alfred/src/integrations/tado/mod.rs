//! `tado`: tado° smart thermostats and radiator valves (V3+ generation)
//! through the tado cloud API (`my.tado.com/api/v2`).
//!
//! - Sign-in: OAuth2 device authorization (required by tado since March
//!   2025) with tado's public client: the user opens tado's link, confirms the
//!   code and logs in there; no developer app. Refresh tokens rotate (each one
//!   is single use), so every refresh is stored right away (see
//!   `integrations::oauth2`).
//! - One `climate` per HEATING zone: `auto` (smart schedule, no overlay),
//!   `heat` (manual overlay), `off` (overlay with power off); presets `home` /
//!   `away` (home-wide presence lock), `auto` (geofencing decides again) and
//!   `boost` (25 °C for 30 minutes). A setpoint is an overlay that ends at the
//!   next schedule block by default (`overlay_termination`).
//! - One `binary_sensor` per zone for open-window detection.
//!
//! tado caps API use per account and day (100 requests without an
//! Auto-Assist subscription, 20 000 with one; tado help center article
//! 12165739). One poll is one request per home (`zoneStates`), so the default
//! of every 20 minutes stays within the free quota with room for commands; a
//! `ratelimit` header with `r=0;t=<s>` (or a 429) pauses requests until the
//! quota refills.

use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::oauth2::{Session, Spec};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use std::time::Duration;

const API: &str = "https://my.tado.com/api/v2";
const AUTH: &str = "https://login.tado.com/oauth2";
/// tado's public client for third-party apps (tado support: "How do I
/// authenticate to access the REST API?").
const CLIENT_ID: &str = "1bb50063-6b0c-4d11-bd99-387f4a91cc46";
const MIN_TEMP: f64 = 5.0;
const MAX_TEMP: f64 = 25.0;
const BOOST_SECS: u64 = 30 * 60;
pub const PRESETS: &[&str] = &["home", "away", "auto", "boost"];

pub struct Tado;

/// `auth`: the `x_auth_url` test override (`…/oauth2`).
pub fn spec(auth: Option<&str>) -> Spec {
    let a = auth.unwrap_or(AUTH).trim_end_matches('/');
    Spec {
        token_url: format!("{a}/token"),
        device_authorize_url: Some(format!("{a}/device_authorize")),
        client_id: Some(CLIENT_ID.into()),
        scopes: vec!["offline_access".into()],
        ..Default::default()
    }
}

#[async_trait]
impl Integration for Tado {
    fn domain(&self) -> &'static str {
        "tado"
    }
    fn name(&self) -> &'static str {
        "tado°"
    }
    fn description(&self) -> &'static str {
        "tado° smart thermostats and radiator valves through the tado cloud (one climate per heating zone, open-window sensors). Sign in by confirming a code on tado's website. tado limits free accounts to 100 requests a day: keep the refresh interval at 20 minutes or more unless you have Auto-Assist."
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scan_minutes": { "type": "integer", "title": "Refresh every (minutes)", "default": 20, "minimum": 1, "maximum": 240, "description": "One request per home each time. tado allows 100 requests a day without Auto-Assist (20 or more minutes), 20 000 with it." },
                "overlay_termination": { "type": "string", "title": "A new setpoint lasts", "enum": ["next_time_block", "manual", "tado_mode"], "default": "next_time_block", "description": "next_time_block: until the schedule's next block; manual: until changed; tado_mode: as set in the tado app" }
            }
        })
    }
    fn oauth2(&self) -> Option<Spec> {
        Some(spec(None))
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let session = Session::for_entry(&ctx.hub, &ctx.entry, spec(ctx.opt_str("x_auth_url").as_deref()))?;
        let api = Arc::new(Api {
            http: reqwest::Client::builder().timeout(Duration::from_secs(20)).connect_timeout(Duration::from_secs(8)).build()?,
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()).trim_end_matches('/').to_owned(),
            session,
            paused_until: Mutex::new(0),
        });
        let termination = match ctx.opt_str("overlay_termination").as_deref() {
            Some("manual") => "MANUAL",
            Some("tado_mode") => "TADO_MODE",
            _ => "NEXT_TIME_BLOCK",
        };
        let me = api.send(Method::GET, "/me", None).await?;
        let mut homes: Vec<Arc<Home>> = vec![];
        for h in me["homes"].as_array().into_iter().flatten() {
            let Some(home_id) = h["id"].as_i64() else { continue };
            let home_name = h["name"].as_str().unwrap_or("Home").to_owned();
            let home = Arc::new(Home { api: api.clone(), id: home_id, zones: Mutex::new(vec![]) });
            let zones = api.send(Method::GET, &format!("/homes/{home_id}/zones"), None).await?;
            let mut list = vec![];
            for z in zones.as_array().into_iter().flatten().filter(|z| z["type"] == "HEATING") {
                let Some(zone_id) = z["id"].as_i64() else { continue };
                let name = z["name"].as_str().map(str::to_owned).unwrap_or_else(|| format!("Zone {zone_id}"));
                let model = z["devices"].as_array().and_then(|d| d.first()).and_then(|d| d["deviceType"].as_str()).map(str::to_owned);
                let device = super::webostv::device_for("tado", &format!("{name} ({home_name})"), "tado°", model, &format!("tado_zone_{home_id}_{zone_id}"));
                let zone = Arc::new(Zone {
                    home: Arc::downgrade(&home),
                    api: api.clone(),
                    hub: ctx.hub.clone(),
                    home_id,
                    zone_id,
                    name: name.clone(),
                    termination,
                    entity_id: Mutex::new(String::new()),
                    window_id: Mutex::new(String::new()),
                    last: Mutex::new(Value::Null),
                });
                let eid = ctx.add_entity(&format!("zone_{home_id}_{zone_id}"), "climate", &name, Some(device.clone()), None, Some(zone.clone()));
                *zone.entity_id.lock() = eid;
                let wid = ctx.add_entity(&format!("zone_{home_id}_{zone_id}_window"), "binary_sensor", &format!("{name} window"), Some(device), None, None);
                *zone.window_id.lock() = wid;
                list.push(zone);
            }
            *home.zones.lock() = list;
            homes.push(home);
        }
        for h in &homes {
            h.refresh().await;
        }
        let every = Duration::from_secs(60 * ctx.opt_f64("scan_minutes").unwrap_or(20.0).clamp(1.0, 240.0) as u64);
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                for h in &homes {
                    h.refresh().await;
                }
            }
        });
        Ok(())
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// `(remaining, seconds until refill)` from tado's `ratelimit` header, e.g.
/// `"perday";r=0;t=123`.
fn parse_ratelimit(h: &str) -> (Option<i64>, Option<i64>) {
    let mut out = (None, None);
    for part in h.split([';', ',']) {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("r=") {
            out.0 = v.trim().parse().ok();
        } else if let Some(v) = part.strip_prefix("t=") {
            out.1 = v.trim().parse().ok();
        }
    }
    out
}

struct Api {
    http: reqwest::Client,
    base: String,
    session: Arc<Session>,
    /// Unix seconds: the daily quota is used up until then.
    paused_until: Mutex<i64>,
}

impl Api {
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let paused = *self.paused_until.lock() - now();
        if paused > 0 {
            bail!("tado's daily request limit is used up; requests resume in {} min", (paused + 59) / 60);
        }
        let mut token = self.session.access_token().await?;
        for attempt in 0..2 {
            let mut rq = self.http.request(method.clone(), format!("{}{path}", self.base)).bearer_auth(&token);
            if let Some(b) = &body {
                rq = rq.json(b);
            }
            let r = rq.send().await.map_err(|e| anyhow!("tado unreachable: {e}"))?;
            let st = r.status();
            let (left, refill) = r.headers().get("ratelimit").and_then(|v| v.to_str().ok()).map(parse_ratelimit).unwrap_or_default();
            if left == Some(0) || st == StatusCode::TOO_MANY_REQUESTS {
                let wait = refill.unwrap_or(3600).clamp(60, 86_400);
                *self.paused_until.lock() = now() + wait;
                tracing::warn!("tado: daily request limit reached, pausing for {} min", wait / 60);
            }
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if st == StatusCode::UNAUTHORIZED && attempt == 0 {
                token = self.session.refresh().await?;
                continue;
            }
            if st == StatusCode::TOO_MANY_REQUESTS {
                bail!("tado's daily request limit is used up");
            }
            if !st.is_success() {
                let msg = v["errors"][0]["title"].as_str().or(v["errors"][0]["code"].as_str()).unwrap_or("").chars().take(160).collect::<String>();
                bail!("tado answered {st}: {msg}");
            }
            return Ok(v);
        }
        bail!("tado refused the access token")
    }
}

/// One tado home (its zones point back to it weakly).
struct Home {
    api: Arc<Api>,
    id: i64,
    zones: Mutex<Vec<Arc<Zone>>>,
}

impl Home {
    /// `zoneStates` (one request) → every zone publishes.
    async fn refresh(&self) {
        let zones = self.zones.lock().clone();
        refresh_zones(&self.api, self.id, &zones).await;
    }
}

async fn refresh_zones(api: &Api, home_id: i64, zones: &[Arc<Zone>]) {
    match api.send(Method::GET, &format!("/homes/{home_id}/zoneStates"), None).await {
        Ok(v) => {
            for z in zones {
                *z.last.lock() = v["zoneStates"][z.zone_id.to_string()].clone();
                z.publish();
            }
        }
        Err(e) => {
            tracing::warn!("tado home {home_id}: {e:#}");
            for z in zones {
                *z.last.lock() = Value::Null;
                z.publish();
            }
        }
    }
}

struct Zone {
    home: Weak<Home>,
    api: Arc<Api>,
    hub: Arc<Hub>,
    home_id: i64,
    zone_id: i64,
    name: String,
    /// Overlay termination type for a new setpoint.
    termination: &'static str,
    entity_id: Mutex<String>,
    window_id: Mutex<String>,
    /// Last zone state object.
    last: Mutex<Value>,
}

impl Zone {
    fn publish(&self) {
        let s = self.last.lock().clone();
        let id = self.entity_id.lock().clone();
        let wid = self.window_id.lock().clone();
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("hvac_modes".into(), json!(["auto", "heat", "off"]));
        a.insert("preset_modes".into(), json!(PRESETS));
        a.insert("min_temp".into(), json!(MIN_TEMP));
        a.insert("max_temp".into(), json!(MAX_TEMP));
        a.insert("target_temp_step".into(), json!(0.1));
        a.insert("temperature_unit".into(), json!("°C"));
        a.insert("attribution".into(), json!("Data: tado°"));
        use crate::core::features::climate as f;
        a.insert("supported_features".into(), json!(f::TARGET_TEMPERATURE | f::PRESET_MODE | f::TURN_OFF | f::TURN_ON));
        let mut w = Attributes::new();
        w.insert("friendly_name".into(), json!(format!("{} window", self.name)));
        w.insert("device_class".into(), json!("window"));
        if s.is_null() || s["link"]["state"].as_str() == Some("OFFLINE") {
            self.hub.set_state(&id, crate::core::STATE_UNAVAILABLE, a, Context::new());
            self.hub.set_state(&wid, crate::core::STATE_UNAVAILABLE, w, Context::new());
            return;
        }
        let overlay = &s["overlay"];
        let power_on = s["setting"]["power"].as_str() == Some("ON");
        let hvac = if overlay.is_null() {
            "auto"
        } else if power_on {
            "heat"
        } else {
            "off"
        };
        let target = s["setting"]["temperature"]["celsius"].as_f64().filter(|_| power_on);
        if let Some(t) = s["sensorDataPoints"]["insideTemperature"]["celsius"].as_f64() {
            a.insert("current_temperature".into(), json!(t));
        }
        if let Some(h) = s["sensorDataPoints"]["humidity"]["percentage"].as_f64() {
            a.insert("current_humidity".into(), json!(h));
        }
        if let Some(t) = target {
            a.insert("temperature".into(), json!(t));
        }
        let boost = overlay["termination"]["type"] == "TIMER" && target.is_some_and(|t| t >= MAX_TEMP);
        let preset = if boost {
            "boost"
        } else if s["tadoMode"] == "AWAY" {
            "away"
        } else {
            "home"
        };
        a.insert("preset_mode".into(), json!(preset));
        let heating = s["activityDataPoints"]["heatingPower"]["percentage"].as_f64().unwrap_or(0.0) > 0.0;
        a.insert("hvac_action".into(), json!(if !power_on { "off" } else if heating { "heating" } else { "idle" }));
        if let Some(end) = overlay["termination"]["projectedExpiry"].as_str() {
            a.insert("overlay_ends".into(), json!(end));
        }
        let window = !s["openWindow"].is_null() || s["openWindowDetected"].as_bool() == Some(true);
        a.insert("open_window".into(), json!(window));
        self.hub.set_state(&id, hvac, a, Context::new());
        self.hub.set_state(&wid, if window { "on" } else { "off" }, w, Context::new());
    }

    fn path(&self, rest: &str) -> String {
        format!("/homes/{}/zones/{}{rest}", self.home_id, self.zone_id)
    }

    /// Manual overlay: `temp: None` = heating off.
    async fn overlay(&self, temp: Option<f64>, termination: &str, secs: Option<u64>) -> Result<()> {
        let mut setting = json!({ "type": "HEATING", "power": if temp.is_some() { "ON" } else { "OFF" } });
        if let Some(t) = temp {
            setting["temperature"] = json!({ "celsius": t });
        }
        let mut term = json!({ "typeSkillBasedApp": termination });
        if let Some(s) = secs {
            term["durationInSeconds"] = json!(s);
        }
        self.api.send(Method::PUT, &self.path("/overlay"), Some(json!({ "setting": setting, "termination": term }))).await.map(|_| ())
    }

    /// Back to the smart schedule.
    async fn resume_schedule(&self) -> Result<()> {
        self.api.send(Method::DELETE, &self.path("/overlay"), None).await.map(|_| ())
    }

    async fn presence(&self, p: Option<&str>) -> Result<()> {
        let path = format!("/homes/{}/presenceLock", self.home_id);
        match p {
            Some(p) => self.api.send(Method::PUT, &path, Some(json!({ "homePresence": p }))).await,
            None => self.api.send(Method::DELETE, &path, None).await,
        }
        .map(|_| ())
    }

    /// This zone's state now (one request), rather than at the next poll.
    async fn refresh(&self) {
        match self.api.send(Method::GET, &self.path("/state"), None).await {
            Ok(v) => *self.last.lock() = v,
            Err(e) => tracing::warn!("tado zone {}: {e:#}", self.zone_id),
        }
        self.publish();
    }

    fn target(&self) -> Option<f64> {
        self.last.lock()["setting"]["temperature"]["celsius"].as_f64()
    }
}

#[async_trait]
impl EntityOwner for Zone {
    fn owner_name(&self) -> String {
        "tado".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let mut home_wide = false;
        match call.service.as_str() {
            "set_temperature" => {
                if call.get_str("hvac_mode") == Some("off") {
                    self.overlay(None, self.termination, None).await?;
                } else {
                    let t = call.get_f64("temperature").ok_or_else(|| anyhow!("temperature required"))?;
                    if !(MIN_TEMP..=MAX_TEMP).contains(&t) {
                        bail!("temperature must be between {MIN_TEMP} and {MAX_TEMP} °C");
                    }
                    self.overlay(Some((t * 10.0).round() / 10.0), self.termination, None).await?;
                }
            }
            "set_hvac_mode" => match call.get_str("hvac_mode").unwrap_or("") {
                "off" => self.overlay(None, self.termination, None).await?,
                "auto" => self.resume_schedule().await?,
                "heat" => self.overlay(Some(self.target().unwrap_or(20.0)), self.termination, None).await?,
                m => bail!("unsupported hvac_mode {m} (auto, heat, off)"),
            },
            "turn_off" => self.overlay(None, self.termination, None).await?,
            "turn_on" => self.resume_schedule().await?,
            "set_preset_mode" => match call.get_str("preset_mode").unwrap_or("") {
                "home" => {
                    self.presence(Some("HOME")).await?;
                    home_wide = true;
                }
                "away" => {
                    self.presence(Some("AWAY")).await?;
                    home_wide = true;
                }
                "auto" => {
                    self.presence(None).await?;
                    home_wide = true;
                }
                "boost" => self.overlay(Some(MAX_TEMP), "TIMER", Some(BOOST_SECS)).await?,
                p => bail!("unsupported preset {p} ({})", PRESETS.join(", ")),
            },
            s => bail!("climate.{s} is not supported by tado°"),
        }
        match self.home.upgrade().filter(|_| home_wide) {
            Some(h) => h.refresh().await,
            None => self.refresh().await,
        }
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests;
