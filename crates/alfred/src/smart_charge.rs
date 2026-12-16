//! Smart EV charging: when the car is plugged in, Alfred holds the charge and starts it in the cheapest
//! window that still finishes by the "ready by" time, then logs the move with what it saved compared
//! with charging straight away (`crate::moves`, domain "ev").
//!
//! Works with any charger that has a charging switch and a status sensor (go-e, Easee: `switch.<name>_charging`,
//! `sensor.<name>_status`). Prices: the configured price sensor, else the only electricity price
//! sensor (Nord Pool, Tibber, Octopus, ENTSO-E), else the heating tariff (time-of-use or price sensor).
//!
//! Per plug-in session:
//! - Plugged in (status turns to a connected one): find the cheapest `hours` window between now and the
//!   next `ready_by`. Hold (switch off) only when it starts later and is at least 1 ct/kWh cheaper than
//!   charging now; otherwise leave the charger alone.
//! - At the window start: switch on and log the move (≈ `power_kw` × `hours` kWh × price difference).
//! - Unplugged while held: switch back on (the charger is left as it was) and forget the session.
//! - Someone switches charging on while held: their call wins, the session is dropped without a move.
//! - A hub restart with the car already plugged in does not start a new hold.
//!
//! Services: `smart_charge.get`, admin-only `smart_charge.set {switch, …}` / `smart_charge.remove {switch}`.

use crate::core::{Context, Hub, Target};
use crate::integrations::prices::Slot;
use crate::moves::{Amount, Move};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};

pub const DOMAIN: &str = "smart_charge";
pub const K_CONFIG: &str = "smart_charge/config";
pub const K_SESSIONS: &str = "smart_charge/sessions";
pub const CTX_PREFIX: &str = "smart_charge:";
/// Statuses that mean a car is plugged in and could charge.
const CONNECTED: [&str; 4] = ["charging", "waiting_for_car", "awaiting_start", "awaiting_authorization"];
/// A hold must start at least this far ahead and save at least this much per kWh.
const MIN_DELAY_MIN: i64 = 10;
const MIN_GAIN_PER_KWH: f64 = 0.01;
/// After our own switch-off, ignore "on" for this long (cloud chargers confirm late).
const SETTLE_MIN: i64 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Charger {
    /// Charging switch (on = charge, off = pause).
    pub switch: String,
    /// Status sensor (default: the switch's `sensor.<name>_status`).
    pub status: String,
    pub name: String,
    pub enabled: bool,
    /// Local time the car must be charged by ("HH:MM").
    pub ready_by: String,
    /// Charging time needed per session (hours).
    pub hours: f64,
    /// Charging power used for the saving estimate (kW).
    pub power_kw: f64,
    /// Price sensor (default: see the module docs).
    pub price_entity: Option<String>,
}

impl Default for Charger {
    fn default() -> Self {
        Self {
            switch: String::new(),
            status: String::new(),
            name: String::new(),
            enabled: true,
            ready_by: "07:00".into(),
            hours: 3.0,
            power_kw: 11.0,
            price_entity: None,
        }
    }
}

/// A held plug-in session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub held_at: DateTime<Utc>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Average price charging straight away / in the chosen window (per kWh).
    pub now_avg: f64,
    pub window_avg: f64,
    pub money: String,
    pub resumed: bool,
}

/// The next `ready_by` (local "HH:MM") after `now`.
pub fn next_ready_by(now: DateTime<Utc>, ready_by: &str, tz: Tz) -> Option<DateTime<Utc>> {
    let t = NaiveTime::parse_from_str(ready_by, "%H:%M").ok()?;
    let local = now.with_timezone(&tz).date_naive();
    [local, local.succ_opt()?].into_iter().filter_map(|d| tz.from_local_datetime(&d.and_time(t)).earliest()).map(|x| x.with_timezone(&Utc)).find(|x| *x > now)
}

/// Average price over `[from, from + minutes)` (contiguous known slots only).
fn average(slots: &[Slot], from: DateTime<Utc>, minutes: i64) -> Option<f64> {
    crate::integrations::prices::cheapest_window(slots, minutes, from, from + Duration::minutes(minutes)).filter(|w| w.0 == from).map(|w| w.2)
}

/// Should a session plugged in at `now` be held? `Some` = the window to charge in.
pub fn plan(slots: &[Slot], now: DateTime<Utc>, ready_by: DateTime<Utc>, hours: f64, money: &str) -> Option<Session> {
    let minutes = (hours * 60.0).round() as i64;
    if minutes <= 0 || ready_by - now < Duration::minutes(minutes) {
        return None;
    }
    let now_avg = average(slots, now, minutes)?;
    let (start, end, window_avg) = crate::integrations::prices::cheapest_window(slots, minutes, now, ready_by)?;
    (start - now >= Duration::minutes(MIN_DELAY_MIN) && now_avg - window_avg >= MIN_GAIN_PER_KWH).then(|| Session {
        held_at: now,
        start,
        end,
        now_avg,
        window_avg,
        money: money.to_owned(),
        resumed: false,
    })
}

/// The move a resumed session logs.
pub fn session_move(c: &Charger, s: &Session, tz: Tz) -> Move {
    let saved = (s.now_avg - s.window_avg) * c.power_kw * c.hours;
    let text = crate::brief::text::Text::new("moves.ev.held")
        .time("held", s.held_at, tz)
        .time("from", s.start, tz)
        .time("to", s.end, tz)
        .fixed("price", s.window_avg, 2)
        .fixed("now_price", s.now_avg, 2)
        .p("money", s.money.clone())
        .p("ready_by", c.ready_by.clone());
    Move {
        domain: "ev".into(),
        subject: c.name.clone(),
        from: s.start,
        to: s.end,
        text: text.en(),
        saved: vec![Amount::money(saved.max(0.0), s.money.clone())],
        i18n: Some(text.json()),
    }
}

/// Price slots from a sensor's `raw_today` / `raw_tomorrow` (or similar) attributes.
fn sensor_slots(st: &crate::core::State) -> Vec<Slot> {
    let pts = crate::integrations::heating::tariff::sensor_points(st);
    pts.iter()
        .enumerate()
        .map(|(i, (t, v))| Slot {
            start: *t,
            end: pts.get(i + 1).map(|n| n.0).filter(|n| *n - *t <= Duration::hours(1)).unwrap_or(*t + Duration::hours(1)),
            value: *v,
        })
        .collect()
}

/// Electricity prices: (slots, money unit) from `price_entity`, else the only price sensor, else the heating tariff.
pub fn price_slots(hub: &Hub, price_entity: Option<&str>, now: DateTime<Utc>) -> Option<(Vec<Slot>, String)> {
    let sensor = price_entity.map(str::to_owned).or_else(|| match crate::integrations::prices::source_ids().as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    });
    if let Some(id) = sensor {
        let st = hub.states.get(&id)?;
        let money = st
            .attributes
            .get("currency")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| st.attributes.get("unit_of_measurement").and_then(Value::as_str).map(|u| u.replace("/kWh", "")))
            .unwrap_or_else(|| "€".into());
        let slots = sensor_slots(&st);
        return (!slots.is_empty()).then_some((slots, money));
    }
    // Heating tariff (time-of-use or its price sensor), hourly for 36 h.
    let rt = crate::integrations::heating::runtime()?;
    let cfg = rt.config();
    // The shared tariff (Energy settings) counts even without heating rooms, unless it is the default flat price.
    if !cfg.is_configured() && cfg.tariff.kind == crate::integrations::heating::config::TariffKind::Flat {
        return None;
    }
    let t = &cfg.tariff;
    let start = crate::integrations::heating::runtime::step_start(now, 1.0);
    let entity = t.entity_id.as_deref().and_then(|e| hub.states.get(e));
    let prices = crate::integrations::heating::tariff::forecast(t, hub.core_config().tz(), start, 1.0, 36, entity.as_ref());
    let slots = prices
        .iter()
        .enumerate()
        .map(|(k, v)| Slot { start: start + Duration::hours(k as i64), end: start + Duration::hours(k as i64 + 1), value: *v })
        .collect();
    Some((slots, t.unit.replace("/kWh", "")))
}

pub struct SmartCharge {
    hub: Arc<Hub>,
    sessions: Mutex<BTreeMap<String, Session>>,
    /// Last status seen per switch (in memory: a restart never starts a hold).
    seen: Mutex<HashMap<String, String>>,
}

impl SmartCharge {
    pub fn start(hub: Arc<Hub>) -> Arc<Self> {
        let sessions = hub.storage.get(K_SESSIONS).ok().flatten().unwrap_or_default();
        let me = Arc::new(Self { hub, sessions: Mutex::new(sessions), seen: Mutex::new(HashMap::new()) });
        let weak: Weak<Self> = Arc::downgrade(&me);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(20));
            loop {
                tick.tick().await;
                let Some(s) = weak.upgrade() else { break };
                s.tick(Utc::now()).await;
            }
        });
        me.register_services();
        me
    }

    pub fn chargers(&self) -> Vec<Charger> {
        self.hub.storage.get(K_CONFIG).ok().flatten().unwrap_or_default()
    }

    fn save_sessions(&self) {
        let s = self.sessions.lock().clone();
        if let Err(e) = self.hub.storage.set(K_SESSIONS, &s) {
            tracing::warn!("smart_charge: saving sessions: {e:#}");
        }
    }

    fn ctx() -> Context {
        let mut c = Context::new();
        c.id = format!("{CTX_PREFIX}{}", c.id);
        c
    }

    async fn switch(&self, entity: &str, on: bool) {
        let mut data = Map::new();
        data.insert("entity_id".into(), json!(entity));
        if let Err(e) = self.hub.call_service("switch", if on { "turn_on" } else { "turn_off" }, Target::default(), data, Self::ctx()).await {
            tracing::warn!("smart_charge: {entity} {}: {e:#}", if on { "on" } else { "off" });
        }
    }

    /// Prices for a charger: (slots, money unit).
    pub fn prices(&self, c: &Charger, now: DateTime<Utc>) -> Option<(Vec<Slot>, String)> {
        price_slots(&self.hub, c.price_entity.as_deref(), now)
    }

    pub async fn tick(&self, now: DateTime<Utc>) {
        let tz = self.hub.core_config().tz();
        for c in self.chargers().into_iter().filter(|c| c.enabled) {
            let status = self.hub.states.get(&c.status).map(|s| s.state).unwrap_or_default();
            let connected = CONNECTED.contains(&status.as_str());
            let was = self.seen.lock().insert(c.switch.clone(), status.clone());
            let session = self.sessions.lock().get(&c.switch).cloned();
            match session {
                None => {
                    // Only a fresh plug-in (seen unplugged before) starts a hold.
                    let plugged_in = connected && was.is_some_and(|w| !CONNECTED.contains(&w.as_str()) && w != "complete");
                    if !plugged_in {
                        continue;
                    }
                    let Some((slots, money)) = self.prices(&c, now) else { continue };
                    let Some(ready) = next_ready_by(now, &c.ready_by, tz) else { continue };
                    if let Some(s) = plan(&slots, now, ready, c.hours, &money) {
                        tracing::info!("smart_charge: holding {} until {}", c.name, s.start);
                        self.switch(&c.switch, false).await;
                        self.sessions.lock().insert(c.switch.clone(), s);
                        self.save_sessions();
                    }
                }
                Some(s) if !s.resumed => {
                    let switch_on = self.hub.states.get(&c.switch).is_some_and(|x| x.state == "on");
                    if !connected && status != "complete" {
                        // Unplugged while held: leave the charger as it was.
                        self.switch(&c.switch, true).await;
                        self.sessions.lock().remove(&c.switch);
                        self.save_sessions();
                    } else if switch_on && now - s.held_at >= Duration::minutes(SETTLE_MIN) && now < s.start {
                        tracing::info!("smart_charge: {} switched on by hand, hold dropped", c.name);
                        self.sessions.lock().remove(&c.switch);
                        self.save_sessions();
                    } else if now >= s.start {
                        self.switch(&c.switch, true).await;
                        let m = session_move(&c, &s, tz);
                        if let Err(e) = crate::moves::record_all(&self.hub, &[m], now) {
                            tracing::warn!("smart_charge: logging move: {e:#}");
                        }
                        if let Some(x) = self.sessions.lock().get_mut(&c.switch) {
                            x.resumed = true;
                        }
                        self.save_sessions();
                    }
                }
                Some(s) => {
                    // Charging in its window: done when unplugged or long after the window.
                    if !connected && status != "complete" || now > s.end + Duration::hours(12) {
                        self.sessions.lock().remove(&c.switch);
                        self.save_sessions();
                    }
                }
            }
        }
    }

    fn view(&self) -> Value {
        let now = Utc::now();
        let tz = self.hub.core_config().tz();
        let sessions = self.sessions.lock().clone();
        let chargers: Vec<Value> = self
            .chargers()
            .iter()
            .map(|c| {
                let s = sessions.get(&c.switch);
                let preview = (|| {
                    let (slots, money) = self.prices(c, now)?;
                    let ready = next_ready_by(now, &c.ready_by, tz)?;
                    let w = crate::integrations::prices::cheapest_window(&slots, (c.hours * 60.0).round() as i64, now, ready)?;
                    Some(json!({"start": w.0.with_timezone(&tz).to_rfc3339(), "end": w.1.with_timezone(&tz).to_rfc3339(), "average": w.2, "now": average(&slots, now, (c.hours * 60.0).round() as i64), "unit": format!("{money}/kWh")}))
                })();
                json!({
                    "charger": c, "status": self.hub.states.get(&c.status).map(|x| x.state),
                    "session": s.map(|s| json!({"held": !s.resumed, "start": s.start.with_timezone(&tz).to_rfc3339(), "end": s.end.with_timezone(&tz).to_rfc3339(), "now_avg": s.now_avg, "window_avg": s.window_avg})),
                    "cheapest_now": preview,
                })
            })
            .collect();
        json!({ "chargers": chargers })
    }

    fn set(&self, data: &Map<String, Value>) -> Result<Value> {
        let switch = data.get("switch").and_then(Value::as_str).ok_or_else(|| anyhow!("switch (the charger's charging switch) required"))?.to_owned();
        if !switch.starts_with("switch.") || self.hub.states.get(&switch).is_none() {
            bail!("{switch} is not a switch");
        }
        let mut all = self.chargers();
        let mut c = all.iter().find(|c| c.switch == switch).cloned().unwrap_or_else(|| {
            let base = switch.trim_start_matches("switch.").trim_end_matches("_charging").to_owned();
            let name = self
                .hub
                .states
                .get(&format!("sensor.{base}_status"))
                .and_then(|s| s.attributes.get("friendly_name").and_then(Value::as_str).map(|n| n.trim_end_matches(" Status").to_owned()))
                .unwrap_or_else(|| base.replace('_', " "));
            Charger { switch: switch.clone(), status: format!("sensor.{base}_status"), name, ..Default::default() }
        });
        let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
        let f = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        if let Some(v) = s("status") {
            c.status = v;
        }
        if let Some(v) = s("name") {
            c.name = v;
        }
        if let Some(v) = data.get("enabled").and_then(Value::as_bool) {
            c.enabled = v;
        }
        if let Some(v) = s("ready_by") {
            NaiveTime::parse_from_str(&v, "%H:%M").map_err(|_| anyhow!("ready_by must be HH:MM"))?;
            c.ready_by = v;
        }
        if let Some(v) = f("hours") {
            if !(0.25..=24.0).contains(&v) {
                bail!("hours must be between 0.25 and 24");
            }
            c.hours = v;
        }
        if let Some(v) = f("power_kw") {
            if !(1.0..=50.0).contains(&v) {
                bail!("power_kw must be between 1 and 50");
            }
            c.power_kw = v;
        }
        if data.contains_key("price_entity") {
            c.price_entity = s("price_entity").filter(|x| !x.is_empty());
        }
        if self.hub.states.get(&c.status).is_none() {
            bail!("status sensor {} not found (pass status)", c.status);
        }
        all.retain(|x| x.switch != switch);
        all.push(c.clone());
        self.hub.storage.set(K_CONFIG, &all)?;
        Ok(json!({ "charger": c }))
    }

    fn remove(&self, switch: &str) -> Result<Value> {
        let mut all = self.chargers();
        let n = all.len();
        all.retain(|x| x.switch != switch);
        if all.len() == n {
            bail!("{switch} has no smart charging");
        }
        self.hub.storage.set(K_CONFIG, &all)?;
        if self.sessions.lock().remove(switch).is_some() {
            self.save_sessions();
        }
        Ok(json!({ "removed": switch }))
    }

    fn register_services(self: &Arc<Self>) {
        let w = Arc::downgrade(self);
        let me = move || w.upgrade().ok_or_else(|| anyhow!("smart charging gone"));
        let m = me.clone();
        self.hub.register_service_access(
            crate::core::Access::Control,
            DOMAIN,
            "get",
            "Smart charging",
            "EV chargers that charge in the cheapest hours before a ready-by time: settings, the held session and the cheapest window now",
            json!({}),
            Arc::new(move |_hub, _call| {
                let m = m.clone();
                Box::pin(async move { Ok(m()?.view()) })
            }),
        );
        let m = me.clone();
        self.hub.register_service(
            DOMAIN,
            "set",
            "Set up smart charging",
            "Charge an EV in the cheapest hours: when the car is plugged in, hold charging and start it in the cheapest window that finishes by ready_by",
            json!({
                "switch": { "description": "The charger's charging switch", "example": "switch.garage_charging", "required": true },
                "ready_by": { "description": "Local time the car must be charged by", "example": "07:00" },
                "hours": { "description": "Charging time needed (hours)", "example": 3 },
                "power_kw": { "description": "Charging power for the saving estimate (kW)", "example": 11 },
                "enabled": { "description": "On / off", "example": true },
                "status": { "description": "Status sensor (default sensor.<name>_status)" },
                "name": { "description": "Name shown in the brief" },
                "price_entity": { "description": "Electricity price sensor (default: the only one, else the heating tariff)" }
            }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { m()?.set(&call.data) })
            }),
        );
        let m = me;
        self.hub.register_service(
            DOMAIN,
            "remove",
            "Remove smart charging",
            "Stop managing a charger (a held charge is left as it is)",
            json!({ "switch": { "description": "The charger's charging switch", "required": true } }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { m()?.remove(call.data.get("switch").and_then(Value::as_str).ok_or_else(|| anyhow!("switch required"))?) })
            }),
        );
    }
}

#[cfg(test)]
mod tests;
