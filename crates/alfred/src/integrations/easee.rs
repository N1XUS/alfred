//! `easee`: Easee EV chargers (Home, Charge, Charge Lite, One) through the
//! Easee cloud REST API (`api.easee.com`, account email + password).
//!
//! Per charger, the shared EV charger entities ([`super::ev_charger`], as
//! [`super::go_e`]): charging status, power,
//! session and lifetime energy (the lifetime total is an Energy page
//! consumer), a "Charging" switch (off = pause, i.e. dynamic charger current
//! 0; on = resume, or start for chargers that wait for authorization) and the
//! charging current (dynamic charger current, A).
//!
//! Auth: `POST /api/accounts/login` gives a bearer token (1 h) and a
//! single-use refresh token, kept in memory only. The token is refreshed a
//! minute before expiry or on a 401; a failed refresh falls back to a fresh
//! login. A rejected login is an error that needs the user (no automatic
//! retries: repeated bad logins can lock the account), and failed polls back
//! off exponentially as Easee asks of API clients.
//!
//! Rate limits: the charger list (2/min) is read once at setup; the state of
//! each charger is polled every `scan_seconds` (default 60, minimum 30).
//! Commands are queued by the cloud and reach the charger a few seconds
//! later, so after a command the changed value is shown optimistically and
//! the next poll confirms it.

use super::ev_charger::{Command, Entities, Owner, Reading, Switch, Vendor};
use super::{Integration, Meta, SetupCtx};
use crate::core::EntityOwner;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

const API: &str = "https://api.easee.com";
const STATUSES: [&str; 10] =
    ["unknown", "offline", "idle", "awaiting_start", "charging", "complete", "error", "waiting_for_car", "awaiting_authorization", "deauthenticating"];
/// Easee's chargers deliver at most 32 A.
const MAX_AMPS: f64 = 32.0;

pub struct Easee;

const META: Meta = Meta::new(
    "easee",
    "Easee Charger",
    "Easee EV chargers via the Easee cloud (account email + password): status, power, energy, pause/resume charging and charging current",
);

#[async_trait]
impl Integration for Easee {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["email", "password"],
            "properties": {
                "email": { "type": "string", "title": "Email", "description": "Email (or phone number) of your Easee account" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "scan_seconds": { "type": "integer", "title": "Refresh every (seconds)", "default": 60, "minimum": 30, "maximum": 600 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let email = ctx.opt_str("email").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("email is required"))?;
        let password = ctx.opt_str("password").ok_or_else(|| anyhow!("password is required"))?;
        let api = Arc::new(Api {
            http: crate::integrations::public_http().clone(),
            base: ctx.opt_str("x_base_url").unwrap_or_else(|| API.into()).trim_end_matches('/').to_owned(),
            email,
            password,
            tokens: tokio::sync::Mutex::new(None),
        });
        let list: Value =
            serde_json::from_str(&api.request(Method::GET, "/api/chargers", None).await?).map_err(|e| anyhow!("unexpected Easee charger list: {e}"))?;
        let list = list.as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            bail!("this Easee account has no chargers");
        }

        let mut chargers = vec![];
        for c in list {
            let Some(id) = c["id"].as_str().map(str::to_owned) else { continue };
            let state = api.state(&id).await?;
            // The charger's own limit caps the current slider (optional: 32 A without it).
            let max = match api.request(Method::GET, &format!("/api/chargers/{id}/config"), None).await {
                Ok(b) => serde_json::from_str::<Value>(&b).ok().and_then(|v| v["maxChargerCurrent"].as_f64()),
                Err(e) => {
                    tracing::debug!("easee {id}: no config ({e:#})");
                    None
                }
            };
            let name = c["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| format!("Easee {id}"));
            let mut device = super::webostv::device_for("easee", &name, "Easee", product(c["productCode"].as_i64()), &format!("easee_{id}"));
            device.sw_version = state["chargerFirmware"].as_i64().map(|v| v.to_string());
            let charger = Arc::new(Charger {
                api: api.clone(),
                id,
                max: max.unwrap_or(MAX_AMPS).clamp(6.0, MAX_AMPS),
                ev: Entities::new(ctx.hub.clone(), &STATUSES),
                state: Mutex::new(Value::Null),
            });
            let owner: Arc<dyn EntityOwner> = Arc::new(Owner(charger.clone()));
            let uid = |k: &str| format!("{}_{k}", charger.id);
            charger.ev.add(ctx, uid, name, device, false, owner);
            charger.apply(state);
            chargers.push(charger);
        }
        if chargers.is_empty() {
            bail!("unexpected Easee charger list (no charger ids)");
        }

        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(60.0).clamp(30.0, 600.0) as u64);
        ctx.spawn(async move {
            let mut misses = crate::integrations::Misses::default();
            loop {
                // Exponential back-off on failures (Easee asks clients for it), at most 30 min.
                let wait = every.saturating_mul(1 << misses.count().min(5)).min(Duration::from_secs(1800));
                tokio::time::sleep(wait).await;
                let mut err = None;
                for c in &chargers {
                    match c.api.state(&c.id).await {
                        Ok(s) => c.apply(s),
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                }
                let Some(e) = err else {
                    misses.ok();
                    continue;
                };
                let gone = misses.fail();
                let msg = format!("{e:#}");
                if gone || super::needs_user(&msg) {
                    tracing::info!("easee: {msg}");
                    for c in &chargers {
                        c.apply(Value::Null);
                    }
                }
                if super::needs_user(&msg) {
                    // Wrong / changed password: stop instead of locking the account; fixing the entry reloads it.
                    tracing::warn!("easee: login rejected, polling stopped until the entry is updated");
                    return;
                }
            }
        });
        Ok(())
    }
}

fn product(code: Option<i64>) -> Option<String> {
    let name = match code? {
        1 => "Easee Home",
        2 => "Easee Charge Lite",
        100 => "Easee Charge",
        400 => "Easee One",
        _ => return None,
    };
    Some(name.into())
}

/// `chargerOpMode` → status (the go-e names where they mean the same).
fn status(s: &Value) -> &'static str {
    if s["isOnline"] == json!(false) {
        return "offline";
    }
    match s["chargerOpMode"].as_i64() {
        Some(0) => "offline",
        Some(1) => "idle",
        Some(2) => "awaiting_start",
        Some(3) => "charging",
        Some(4) => "complete",
        Some(5) => "error",
        Some(6) => "waiting_for_car",
        Some(7) => "awaiting_authorization",
        Some(8) => "deauthenticating",
        _ => "unknown",
    }
}

/// Charging allowed: not paused (dynamic current 0) and not waiting for a start.
fn charging_on(s: &Value) -> Option<bool> {
    if s["chargerOpMode"].as_i64().is_none() || status(s) == "offline" {
        return None;
    }
    let paused = s["dynamicChargerCurrent"].as_f64() == Some(0.0);
    Some(!paused && s["chargerOpMode"].as_i64() != Some(2))
}

struct Tokens {
    access: String,
    refresh: Option<String>,
    expires: Instant,
}

struct Api {
    http: reqwest::Client,
    base: String,
    email: String,
    password: String,
    tokens: tokio::sync::Mutex<Option<Tokens>>,
}

impl Api {
    fn parse_tokens(v: &Value) -> Result<Tokens> {
        let access = v["accessToken"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("unexpected Easee login answer (no access token)"))?;
        let secs = v["expiresIn"].as_f64().unwrap_or(3600.0).clamp(60.0, 86_400.0);
        Ok(Tokens { access: access.into(), refresh: v["refreshToken"].as_str().map(str::to_owned), expires: Instant::now() + Duration::from_secs_f64(secs) })
    }

    async fn login(&self) -> Result<Tokens> {
        // The body carries the password: never format the request or this response into errors / logs.
        let r = self
            .http
            .post(format!("{}/api/accounts/login", self.base))
            .timeout(Duration::from_secs(20))
            .json(&json!({ "userName": self.email, "password": self.password }))
            .send()
            .await
            .map_err(|e| anyhow!("Easee unreachable: {}", e.without_url()))?;
        let st = r.status();
        if matches!(st, StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            bail!("Easee rejected the email or password (HTTP {})", st.as_u16());
        }
        if st == StatusCode::TOO_MANY_REQUESTS {
            bail!("Easee login rate limited, retrying later");
        }
        if !st.is_success() {
            bail!("Easee login answered {st}");
        }
        Self::parse_tokens(&r.json().await.map_err(|_| anyhow!("unexpected Easee login answer"))?)
    }

    async fn refresh(&self, t: &Tokens) -> Result<Tokens> {
        let refresh = t.refresh.as_deref().ok_or_else(|| anyhow!("no refresh token"))?;
        let r = self
            .http
            .post(format!("{}/api/accounts/refresh_token", self.base))
            .timeout(Duration::from_secs(20))
            .json(&json!({ "accessToken": t.access, "refreshToken": refresh }))
            .send()
            .await
            .map_err(|e| anyhow!("Easee unreachable: {}", e.without_url()))?;
        if !r.status().is_success() {
            bail!("token refresh answered {}", r.status());
        }
        Self::parse_tokens(&r.json().await?)
    }

    /// A valid access token: cached, refreshed (single-use refresh token) or from a new login.
    async fn bearer(&self) -> Result<String> {
        let mut g = self.tokens.lock().await;
        if let Some(t) = g.as_ref() {
            if t.expires > Instant::now() + Duration::from_secs(60) {
                return Ok(t.access.clone());
            }
            match self.refresh(t).await {
                Ok(n) => {
                    let a = n.access.clone();
                    *g = Some(n);
                    return Ok(a);
                }
                Err(e) => tracing::debug!("easee: {e:#}; logging in again"),
            }
        }
        *g = None;
        let n = self.login().await?;
        let a = n.access.clone();
        *g = Some(n);
        Ok(a)
    }

    /// Mark `access` expired (after a 401) so the next call refreshes it.
    async fn expire(&self, access: &str) {
        if let Some(t) = self.tokens.lock().await.as_mut().filter(|t| t.access == access) {
            t.expires = Instant::now();
        }
    }

    /// Authenticated request; one retry with a fresh token on 401. Returns the body.
    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> Result<String> {
        for attempt in 0..2 {
            let token = self.bearer().await?;
            let mut rb = self.http.request(method.clone(), format!("{}{path}", self.base)).timeout(Duration::from_secs(20)).bearer_auth(&token);
            if let Some(b) = &body {
                rb = rb.json(b);
            }
            let r = rb.send().await.map_err(|e| anyhow!("Easee unreachable: {}", e.without_url()))?;
            let st = r.status();
            if st == StatusCode::UNAUTHORIZED && attempt == 0 {
                self.expire(&token).await;
                continue;
            }
            if st == StatusCode::TOO_MANY_REQUESTS {
                bail!("Easee rate limit reached ({path}), backing off");
            }
            if !st.is_success() {
                bail!("Easee {path} answered {st}");
            }
            return Ok(r.text().await?);
        }
        unreachable!("the second attempt returns")
    }

    async fn state(&self, id: &str) -> Result<Value> {
        let v: Value = serde_json::from_str(&self.request(Method::GET, &format!("/api/chargers/{id}/state"), None).await?)
            .map_err(|e| anyhow!("unexpected Easee state answer: {e}"))?;
        if !v.is_object() {
            bail!("unexpected Easee state answer");
        }
        Ok(v)
    }

    async fn command(&self, id: &str, cmd: &str, body: Option<Value>) -> Result<()> {
        self.request(Method::POST, &format!("/api/chargers/{id}/commands/{cmd}"), body).await.map(drop)
    }
}

struct Charger {
    api: Arc<Api>,
    id: String,
    max: f64,
    ev: Entities,
    state: Mutex<Value>,
}

impl Charger {
    /// Publish a state; `Null` marks everything unavailable.
    fn apply(&self, s: Value) {
        self.ev.publish(&self.reading(&s), !s.is_null());
        *self.state.lock() = s;
    }

    /// `/state` → the shared reading.
    fn reading(&self, s: &Value) -> Reading {
        let attrs = |v: Value| v.as_object().cloned().unwrap_or_default();
        let kwh = |v: &Value| v.as_f64().map(|k| (k * 100.0).round() / 100.0);
        Reading {
            status: status(s),
            status_attrs: attrs(
                json!({"op_mode": s["chargerOpMode"], "reason_for_no_current": s["reasonForNoCurrent"], "error_code": s["errorCode"], "online": s["isOnline"]}),
            ),
            power_w: s["totalPower"].as_f64().map(|kw| (kw * 1000.0).round()),
            session_kwh: kwh(&s["sessionEnergy"]),
            total_kwh: kwh(&s["lifetimeEnergy"]),
            charging: charging_on(s),
            charging_attrs: Default::default(),
            current_a: s["dynamicChargerCurrent"].as_f64().map(f64::round),
            current_min: 0,
            current_max: self.max,
            current_attrs: attrs(json!({"output_current": s["outputCurrent"]})),
            phase_mode: None,
        }
    }
}

#[async_trait]
impl Vendor for Charger {
    const LABEL: &'static str = "Easee";
    fn entities(&self) -> &Entities {
        &self.ev
    }
    fn owner_name(&self) -> String {
        format!("easee:{}", self.id)
    }
    /// One command → an Easee command and body; the changed state fields are
    /// shown until the next poll (the cloud queues commands).
    async fn execute(&self, cmd: Command) -> Result<()> {
        let s = self.state.lock().clone();
        let (cmd, body, patch) = match cmd {
            Command::Charging(sw) => {
                let on = match sw {
                    Switch::On => true,
                    Switch::Off => false,
                    Switch::Toggle => charging_on(&s) != Some(true),
                };
                if !on {
                    ("pause_charging", None, json!({"dynamicChargerCurrent": 0}))
                } else if s["dynamicChargerCurrent"].as_f64() == Some(0.0) {
                    // Paused by us (dynamic current 0) → resume.
                    ("resume_charging", None, json!({"dynamicChargerCurrent": self.max}))
                } else {
                    // Otherwise the charger waits for authorization → start.
                    ("start_charging", None, json!({}))
                }
            }
            Command::Current(v) => {
                let v = v.round();
                if v != 0.0 && !(6.0..=self.max).contains(&v) {
                    bail!("charging current must be 0 (pause) or between 6 and {} A", self.max);
                }
                // minutes 0: keep the limit until changed (cleared by the charger on reboot / unplug).
                ("set_dynamic_charger_current", Some(json!({"amps": v as i64, "minutes": 0})), json!({"dynamicChargerCurrent": v}))
            }
            Command::PhaseMode(_) => bail!("Easee chargers have no phase mode"),
        };
        self.api.command(&self.id, cmd, body).await?;
        let mut s = self.state.lock().clone();
        if let (Value::Object(s), Value::Object(p)) = (&mut s, patch) {
            s.extend(p);
        }
        self.apply(s);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode as Http};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};

    #[derive(Default)]
    struct Cloud {
        /// The only access token the mock accepts.
        valid: String,
        refresh: String,
        refresh_works: bool,
        logins: u32,
        refreshes: u32,
        state: Value,
        commands: Vec<(String, Value)>,
    }

    type Shared = Arc<Mutex<Cloud>>;

    fn authed(c: &Shared, h: &HeaderMap) -> bool {
        h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {}", c.lock().valid))
    }

    fn issue(c: &mut Cloud) -> Value {
        let n = c.logins + c.refreshes;
        c.valid = format!("acc{n}");
        c.refresh = format!("ref{n}");
        json!({"accessToken": c.valid, "expiresIn": 3600, "tokenType": "Bearer", "refreshToken": c.refresh, "accessClaims": ["User"]})
    }

    async fn mock() -> (String, Shared) {
        let c: Shared = Arc::new(Mutex::new(Cloud {
            refresh_works: true,
            state: json!({"chargerOpMode": 3, "isOnline": true, "totalPower": 7.364, "sessionEnergy": 5.236, "lifetimeEnergy": 1234.567,
                "dynamicChargerCurrent": 16.0, "outputCurrent": 16.0, "chargerFirmware": 309, "reasonForNoCurrent": 0, "errorCode": 0}),
            ..Default::default()
        }));
        let (c1, c2, c3, c4, c5, c6) = (c.clone(), c.clone(), c.clone(), c.clone(), c.clone(), c.clone());
        let app = axum::Router::new()
            .route(
                "/api/accounts/login",
                post(move |axum::Json(b): axum::Json<Value>| async move {
                    let mut c = c1.lock();
                    if b["userName"] != json!("me@example.com") || b["password"] != json!("secret") {
                        return (Http::BAD_REQUEST, axum::Json(json!({"errorCode": 100, "title": "Invalid credentials"}))).into_response();
                    }
                    c.logins += 1;
                    axum::Json(issue(&mut c)).into_response()
                }),
            )
            .route(
                "/api/accounts/refresh_token",
                post(move |axum::Json(b): axum::Json<Value>| async move {
                    let mut c = c2.lock();
                    if !c.refresh_works || b["refreshToken"] != json!(c.refresh) {
                        return Http::UNAUTHORIZED.into_response();
                    }
                    c.refreshes += 1;
                    axum::Json(issue(&mut c)).into_response()
                }),
            )
            .route(
                "/api/chargers",
                get(move |h: HeaderMap| async move {
                    if !authed(&c3, &h) {
                        return Http::UNAUTHORIZED.into_response();
                    }
                    axum::Json(json!([{"id": "EH123456", "name": "Garage", "productCode": 1, "color": 1, "levelOfAccess": 1}])).into_response()
                }),
            )
            .route(
                "/api/chargers/{id}/config",
                get(move |h: HeaderMap| async move {
                    if !authed(&c4, &h) {
                        return Http::UNAUTHORIZED.into_response();
                    }
                    axum::Json(json!({"maxChargerCurrent": 20.0, "isEnabled": true})).into_response()
                }),
            )
            .route(
                "/api/chargers/{id}/state",
                get(move |h: HeaderMap, Path(id): Path<String>| async move {
                    if !authed(&c5, &h) {
                        return Http::UNAUTHORIZED.into_response();
                    }
                    assert_eq!(id, "EH123456");
                    axum::Json(c5.lock().state.clone()).into_response()
                }),
            )
            .route(
                "/api/chargers/{id}/commands/{cmd}",
                post(move |h: HeaderMap, Path((_id, cmd)): Path<(String, String)>, body: String| async move {
                    if !authed(&c6, &h) {
                        return Http::UNAUTHORIZED.into_response();
                    }
                    let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    c6.lock().commands.push((cmd, body));
                    let r: Response = (Http::ACCEPTED, axum::Json(json!({"device": "EH123456", "commandId": 48, "ticks": 1}))).into_response();
                    r
                }),
            );
        let base = crate::testkit::serve_url(app).await;
        (base, c)
    }

    /// (logins, refreshes) under one lock.
    fn counts(c: &Shared) -> (u32, u32) {
        let g = c.lock();
        (g.logins, g.refreshes)
    }

    fn opts(base: &str, password: &str) -> Value {
        json!({"email": "me@example.com", "password": password, "x_base_url": base})
    }

    #[test]
    fn op_mode_mapping() {
        let s = |m: i64, dyn_a: f64| json!({"chargerOpMode": m, "isOnline": true, "dynamicChargerCurrent": dyn_a});
        let names: Vec<&str> = (0..=9).map(|m| status(&s(m, 16.0))).collect();
        assert_eq!(
            names,
            ["offline", "idle", "awaiting_start", "charging", "complete", "error", "waiting_for_car", "awaiting_authorization", "deauthenticating", "unknown"]
        );
        assert!(names.iter().all(|n| STATUSES.contains(n)));
        assert_eq!(status(&json!({"chargerOpMode": 3, "isOnline": false})), "offline");
        assert_eq!(charging_on(&s(3, 16.0)), Some(true));
        assert_eq!(charging_on(&s(1, 16.0)), Some(true), "unplugged but allowed");
        assert_eq!(charging_on(&s(4, 0.0)), Some(false), "paused");
        assert_eq!(charging_on(&s(2, 16.0)), Some(false), "awaiting start");
        assert_eq!(charging_on(&s(0, 16.0)), None);
        assert_eq!(product(Some(100)).as_deref(), Some("Easee Charge"));
        assert_eq!(product(Some(999)), None);
    }

    #[tokio::test]
    async fn entities_and_commands() {
        let (base, c) = mock().await;
        let (h, _d) = hub();
        let _ctx = setup(&h, &Easee, "easee", "e1", opts(&base, "secret")).await.unwrap();

        assert_eq!(state(&h, "sensor.garage_status"), "charging");
        assert_eq!(state(&h, "sensor.garage_power"), "7364");
        assert_eq!(state(&h, "sensor.garage_session_energy"), "5.24");
        assert_eq!(state(&h, "sensor.garage_total_energy"), "1234.57");
        assert_eq!(attr(&h, "sensor.garage_total_energy", "state_class"), json!("total_increasing"));
        assert_eq!(state(&h, "switch.garage_charging"), "on");
        assert_eq!(state(&h, "number.garage_charging_current"), "16");
        assert_eq!(attr(&h, "number.garage_charging_current", "max"), json!(20.0));
        let attrs = |id: &str| Value::Object(h.states.get(id).unwrap().attributes);
        assert_eq!(
            attrs("sensor.garage_status"),
            json!({"friendly_name": "Garage Status", "device_class": "enum", "options": STATUSES, "op_mode": 3, "reason_for_no_current": 0, "error_code": 0, "online": true, "icon": "mdi:ev-station"})
        );
        assert_eq!(
            attrs("sensor.garage_power"),
            json!({"friendly_name": "Garage Power", "unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"})
        );
        assert_eq!(
            attrs("sensor.garage_session_energy"),
            json!({"friendly_name": "Garage Session energy", "unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"})
        );
        assert_eq!(attrs("switch.garage_charging"), json!({"friendly_name": "Garage Charging", "icon": "mdi:ev-plug-type2"}));
        assert_eq!(
            attrs("number.garage_charging_current"),
            json!({"friendly_name": "Garage Charging current", "min": 0, "max": 20.0, "step": 1, "mode": "slider", "unit_of_measurement": "A", "icon": "mdi:current-ac", "output_current": 16.0})
        );
        for (uid, id) in [
            ("status", "sensor.garage_status"),
            ("power", "sensor.garage_power"),
            ("session_energy", "sensor.garage_session_energy"),
            ("total_energy", "sensor.garage_total_energy"),
            ("charging", "switch.garage_charging"),
            ("current", "number.garage_charging_current"),
        ] {
            assert_eq!(h.registry.entity_by_unique_id("easee", &format!("e1:EH123456_{uid}")).map(|e| e.entity_id).as_deref(), Some(id));
        }
        assert!(h.states.get("select.garage_phase_mode").is_none());
        assert_eq!(h.services.owner("switch.garage_charging").unwrap().owner_name(), "easee:EH123456");
        let dev = h.registry.devices().into_iter().find(|d| d.identifiers.contains(&"easee_EH123456".to_owned())).expect("device");
        assert_eq!((dev.model.as_deref(), dev.sw_version.as_deref()), (Some("Easee Home"), Some("309")));

        call(&h, "switch", "turn_off", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(c.lock().commands.last().unwrap().0, "pause_charging");
        assert_eq!(state(&h, "switch.garage_charging"), "off");
        call(&h, "switch", "toggle", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(c.lock().commands.last().unwrap().0, "resume_charging");
        assert_eq!(state(&h, "switch.garage_charging"), "on");

        call(&h, "number", "set_value", json!({"entity_id": "number.garage_charging_current", "value": 10})).await.unwrap();
        assert_eq!(c.lock().commands.last().unwrap().clone(), ("set_dynamic_charger_current".to_owned(), json!({"amps": 10, "minutes": 0})));
        assert_eq!(state(&h, "number.garage_charging_current"), "10");
        assert!(call(&h, "number", "set_value", json!({"entity_id": "number.garage_charging_current", "value": 25})).await.is_err(), "above the charger's max");
        assert!(call(&h, "number", "set_value", json!({"entity_id": "number.garage_charging_current", "value": 3})).await.is_err(), "below 6 A");
        assert_eq!(c.lock().commands.len(), 3);
        assert_eq!(counts(&c), (1, 0), "one login, token reused");
    }

    #[tokio::test]
    async fn start_when_awaiting_authorization() {
        let (base, c) = mock().await;
        c.lock().state = json!({"chargerOpMode": 2, "isOnline": true, "dynamicChargerCurrent": 16.0, "totalPower": 0.0});
        let (h, _d) = hub();
        let _ctx = setup(&h, &Easee, "easee", "e1", opts(&base, "secret")).await.unwrap();
        assert_eq!(state(&h, "sensor.garage_status"), "awaiting_start");
        assert_eq!(state(&h, "switch.garage_charging"), "off");
        call(&h, "switch", "turn_on", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(c.lock().commands.last().unwrap().0, "start_charging");
    }

    #[tokio::test]
    async fn token_refresh_and_relogin_on_401() {
        let (base, c) = mock().await;
        let (h, _d) = hub();
        let _ctx = setup(&h, &Easee, "easee", "e1", opts(&base, "secret")).await.unwrap();
        // The cloud revokes the access token: a 401 triggers one refresh, then the call goes through.
        c.lock().valid = "revoked".into();
        call(&h, "switch", "turn_off", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(counts(&c), (1, 1));
        assert_eq!(c.lock().commands.len(), 1);
        // Refresh refused as well: fall back to a fresh login.
        c.lock().valid = "revoked".into();
        c.lock().refresh_works = false;
        call(&h, "switch", "turn_on", json!({"entity_id": "switch.garage_charging"})).await.unwrap();
        assert_eq!(counts(&c), (2, 1));
        assert_eq!(c.lock().commands.len(), 2);
    }

    #[tokio::test]
    async fn bad_credentials_need_the_user() {
        let (base, c) = mock().await;
        let (h, _d) = hub();
        let err = setup(&h, &Easee, "easee", "e1", opts(&base, "wrong")).await.err().expect("setup fails");
        let msg = format!("{err:#}");
        assert!(crate::integrations::needs_user(&msg), "{msg}");
        assert!(!msg.contains("wrong"), "password must not leak into the error: {msg}");
        assert_eq!(c.lock().logins, 0);
        assert!(h.states.get("sensor.garage_status").is_none());
        // Unreachable cloud: retried automatically, not a user problem.
        let err = setup(&h, &Easee, "easee", "e2", opts("http://127.0.0.1:1", "secret")).await.err().unwrap();
        assert!(!crate::integrations::needs_user(&format!("{err:#}")), "{err:#}");
    }
}
