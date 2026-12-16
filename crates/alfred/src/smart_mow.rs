//! Smart mowing: Alfred mows in dry hours. Works with any `lawn_mower.*` entity and the hourly weather
//! forecast (`weather.get_forecasts`), and logs what it did as smart moves (`crate::moves`, domain "mower").
//!
//! Per mower and mowing day (`days`, ISO weekdays, 1 = Monday):
//! - From `start` (local "HH:MM"), find the first block of `hours` that ends by `until` in which no hour
//!   is wet: rain ≥ `rain_mm`, a rainy condition, or colder than `frost_c`. After rain (forecast, the
//!   weather entity's recent history, or watering: a valve / sprinkler zone open, a moisture sensor on)
//!   the grass needs `dry_hours` before mowing.
//! - Dry now → `lawn_mower.start_mowing`. A later block → hold until then, and log the move when it
//!   starts. No dry block today → skip the day, move logged.
//! - While any managed mower is mowing (its own schedule or a tap) and it rains or the grass is wet →
//!   `lawn_mower.dock`, move logged; with `schedule` the day is planned again for a later dry block.
//!   Someone starting it again after that wins for the rest of the day.
//! - `schedule: false` keeps only the rain guard (for mowers that run their own schedule).
//!
//! Services: `smart_mow.get`, admin-only `smart_mow.set {entity_id, …}` / `smart_mow.remove {entity_id}`.

use crate::brief::text::Text;
use crate::core::{Context, Hub, State, Target};
use crate::moves::{Amount, Move};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

pub const DOMAIN: &str = "smart_mow";
pub const K_CONFIG: &str = "smart_mow/config";
pub const K_DAYS: &str = "smart_mow/days";
pub const CTX_PREFIX: &str = "smart_mow:";
/// Weather conditions that count as rain.
const RAINY: [&str; 6] = ["rainy", "pouring", "lightning-rainy", "hail", "snowy", "snowy-rainy"];
/// Forecast refresh interval.
const FORECAST_MIN: i64 = 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mower {
    pub entity_id: String,
    pub name: String,
    pub enabled: bool,
    /// Alfred starts the mower (false: only the rain guard).
    pub schedule: bool,
    /// Mowing days, ISO weekdays (1 = Monday … 7 = Sunday).
    pub days: Vec<u8>,
    /// Earliest start and latest end, local "HH:MM".
    pub start: String,
    pub until: String,
    /// Mowing time per day (hours).
    pub hours: f64,
    /// An hour with at least this much rain (mm) is wet.
    pub rain_mm: f64,
    /// Hours the grass needs to dry after rain or watering.
    pub dry_hours: f64,
    /// Colder than this (°C) is too cold to mow.
    pub frost_c: f64,
    /// Weather entity (default: the first one).
    pub weather_entity: Option<String>,
}

impl Default for Mower {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            name: String::new(),
            enabled: true,
            schedule: true,
            days: (1..=7).collect(),
            start: "10:00".into(),
            until: "19:00".into(),
            hours: 3.0,
            rain_mm: 0.3,
            dry_hours: 2.0,
            frost_c: 4.0,
            weather_entity: None,
        }
    }
}

/// One forecast hour.
#[derive(Debug, Clone, PartialEq)]
pub struct Hour {
    pub start: DateTime<Utc>,
    pub mm: f64,
    pub temp: Option<f64>,
    pub condition: String,
}

/// Why an hour (or the grass) is not fit for mowing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wet {
    Rain,
    Cold,
}

impl Hour {
    pub fn wet(&self, m: &Mower) -> Option<Wet> {
        if self.mm >= m.rain_mm.max(0.01) || RAINY.contains(&self.condition.as_str()) {
            Some(Wet::Rain)
        } else if self.temp.is_some_and(|t| t < m.frost_c) {
            Some(Wet::Cold)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Mow now.
    Now,
    /// Mow from `start`; `reason` = what is in the way now.
    Later { start: DateTime<Utc>, reason: Text },
    /// No dry block before `until` today.
    Skip { reason: Text },
}

/// What keeps the grass wet, as a phrase ("rain until 12:00").
fn reason(hours: &[Hour], m: &Mower, from: DateTime<Utc>, to: DateTime<Utc>, wet_until: DateTime<Utc>, tz: Tz) -> Text {
    let in_range: Vec<&Hour> = hours.iter().filter(|h| h.start + Duration::hours(1) > from && h.start < to).collect();
    let rain: Vec<&&Hour> = in_range.iter().filter(|h| h.wet(m) == Some(Wet::Rain)).collect();
    if !rain.is_empty() {
        let mm: f64 = rain.iter().map(|h| h.mm).sum();
        let last = rain.last().map(|h| h.start + Duration::hours(1)).unwrap_or(to);
        return match mm {
            x if x >= 1.0 => Text::new("mow.reason.rain_mm").fixed("mm", x, 0),
            x if x >= 0.1 => Text::new("mow.reason.rain_mm").fixed("mm", x, 1),
            _ => Text::new("mow.reason.rain"),
        }
        .time("until", last, tz);
    }
    if in_range.iter().any(|h| h.wet(m) == Some(Wet::Cold)) {
        return Text::new("mow.reason.cold").fixed("c", m.frost_c, 0);
    }
    if wet_until > from {
        return wet_text(wet_until, tz);
    }
    Text::new("mow.reason.no_dry_block")
}

fn wet_text(until: DateTime<Utc>, tz: Tz) -> Text {
    Text::new("mow.reason.wet").time("until", until, tz)
}

/// The first `hours`-long block from `now` (not before `wet_until`) that ends by `until` with no wet hour.
/// Hours beyond the forecast count as dry.
pub fn plan(hours: &[Hour], m: &Mower, now: DateTime<Utc>, wet_until: DateTime<Utc>, until: DateTime<Utc>, tz: Tz) -> Plan {
    let need = Duration::minutes((m.hours * 60.0).round() as i64);
    let dry = Duration::minutes((m.dry_hours * 60.0).round() as i64);
    let mut s = now.max(wet_until);
    loop {
        if s + need > until {
            return Plan::Skip { reason: reason(hours, m, now, until, wet_until, tz) };
        }
        // The last wet hour overlapping the block: start again once it is over and the grass has dried.
        let block_wet = hours.iter().filter(|h| h.start + Duration::hours(1) > s && h.start < s + need).filter_map(|h| h.wet(m).map(|w| (h, w))).next_back();
        match block_wet {
            None if s == now => return Plan::Now,
            None => return Plan::Later { start: s, reason: reason(hours, m, now, s, wet_until, tz) },
            Some((h, w)) => s = h.start + Duration::hours(1) + if w == Wet::Rain { dry } else { Duration::zero() },
        }
    }
}

/// Today's local `HH:MM` as UTC.
fn at(now: DateTime<Utc>, hm: &str, tz: Tz) -> Option<DateTime<Utc>> {
    let t = NaiveTime::parse_from_str(hm, "%H:%M").ok()?;
    tz.from_local_datetime(&now.with_timezone(&tz).date_naive().and_time(t)).earliest().map(|x| x.with_timezone(&Utc))
}

/// Hourly forecast entries (`weather.get_forecasts` items).
pub fn parse_forecast(list: &[Value]) -> Vec<Hour> {
    let mut v: Vec<Hour> = list
        .iter()
        .filter_map(|f| {
            Some(Hour {
                start: DateTime::parse_from_rfc3339(f.get("datetime")?.as_str()?).ok()?.with_timezone(&Utc),
                mm: f.get("precipitation").and_then(Value::as_f64).unwrap_or(0.0),
                temp: f.get("temperature").and_then(Value::as_f64),
                condition: f.get("condition").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        })
        .collect();
    v.sort_by_key(|h| h.start);
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Not planned yet today.
    #[default]
    Waiting,
    /// Waiting for a dry block (`planned`).
    Held,
    /// Alfred started it.
    Started,
    /// No dry block today.
    Skipped,
}

/// Today's plan for one mower.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Day {
    pub date: Option<NaiveDate>,
    pub status: Status,
    pub planned: Option<DateTime<Utc>>,
    pub reason: String,
    /// `reason` for the UI (`Text::json`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_i18n: Option<Value>,
    pub started_at: Option<DateTime<Utc>>,
    /// Last time Alfred sent it back to its dock.
    pub docked_at: Option<DateTime<Utc>>,
    /// Someone started it again after Alfred docked it: leave it alone today.
    pub overridden: bool,
}

/// A fetched forecast: (fetched at, hours).
type Cached = (DateTime<Utc>, Vec<Hour>);

/// The mower's weather entity, else the first `weather.*` entity.
fn weather_entity(hub: &Hub, m: &Mower) -> Option<String> {
    m.weather_entity.clone().or_else(|| hub.states.domain("weather").into_iter().map(|s| s.entity_id).min())
}

/// Until when the grass is wet from rain or watering that already happened (recorded history).
pub fn wet_until(hub: &Hub, m: &Mower, now: DateTime<Utc>) -> DateTime<Utc> {
    let dry = Duration::minutes((m.dry_hours * 60.0).round() as i64);
    let since = now - dry;
    let mut last: Option<DateTime<Utc>> = None;
    let mut seen = |t: DateTime<Utc>| last = Some(last.map_or(t, |l: DateTime<Utc>| l.max(t)));
    let weather = weather_entity(hub, m);
    // Only the domains that can say "wet", not every state in the house.
    let mut states: Vec<State> = ["valve", "switch", "binary_sensor"].iter().flat_map(|d| hub.states.domain(d)).collect();
    states.extend(weather.as_deref().and_then(|w| hub.states.get(w)));
    for s in &states {
        let wet_state: &[&str] = if Some(&s.entity_id) == weather.as_ref() {
            &RAINY
        } else if s.entity_id.starts_with("valve.") {
            &["open", "opening"]
        } else if (s.entity_id.starts_with("switch.") && s.attributes.get("icon").and_then(Value::as_str).is_some_and(|i| i.contains("sprinkler")))
            || (s.entity_id.starts_with("binary_sensor.") && s.attributes.get("device_class").and_then(Value::as_str) == Some("moisture"))
        {
            &["on"]
        } else {
            continue;
        };
        if wet_state.contains(&s.state.as_str()) {
            seen(now);
            continue;
        }
        // Wet within the drying time: the state it left counts until it changed.
        let mut prev = hub.storage.history_before(&s.entity_id, since).ok().flatten();
        for p in hub.storage.history(&s.entity_id, since, now, 500).unwrap_or_default() {
            if prev.as_ref().is_some_and(|x| wet_state.contains(&x.state.as_str())) {
                seen(p.last_changed);
            }
            prev = Some(p);
        }
    }
    last.map_or(now - Duration::seconds(1), |t| t + dry)
}

pub struct SmartMow {
    hub: Arc<Hub>,
    days: Mutex<BTreeMap<String, Day>>,
    /// Forecast cache per weather entity: (fetched at, hours).
    forecasts: Mutex<BTreeMap<String, Cached>>,
    /// Ticks read-modify-write `days` across awaits: one at a time.
    tick_lock: tokio::sync::Mutex<()>,
}

impl SmartMow {
    pub fn start(hub: Arc<Hub>) -> Arc<Self> {
        Self::start_with(hub, true)
    }

    /// `run_loop: false` (tests): no minute loop, ticks only when called, so a
    /// wall-clock tick can't interleave with simulated times.
    fn start_with(hub: Arc<Hub>, run_loop: bool) -> Arc<Self> {
        let days = hub.storage.get(K_DAYS).ok().flatten().unwrap_or_default();
        let me = Arc::new(Self { hub, days: Mutex::new(days), forecasts: Mutex::new(BTreeMap::new()), tick_lock: tokio::sync::Mutex::new(()) });
        if run_loop {
            let weak: Weak<Self> = Arc::downgrade(&me);
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
                loop {
                    tick.tick().await;
                    let Some(s) = weak.upgrade() else { break };
                    s.tick(Utc::now()).await;
                }
            });
        }
        me.register_services();
        me
    }

    pub fn mowers(&self) -> Vec<Mower> {
        self.hub.storage.get(K_CONFIG).ok().flatten().unwrap_or_default()
    }

    fn save_days(&self) {
        let d = self.days.lock().clone();
        if let Err(e) = self.hub.storage.set(K_DAYS, &d) {
            tracing::warn!("smart_mow: saving: {e:#}");
        }
    }

    fn weather_entity(&self, m: &Mower) -> Option<String> {
        weather_entity(&self.hub, m)
    }

    /// Hourly forecast (cached for 10 min).
    pub async fn forecast(&self, m: &Mower, now: DateTime<Utc>) -> Option<Vec<Hour>> {
        let entity = self.weather_entity(m)?;
        if let Some((t, h)) = self.forecasts.lock().get(&entity) {
            if now - *t < Duration::minutes(FORECAST_MIN) && now >= *t {
                return Some(h.clone());
            }
        }
        let mut data = Map::new();
        data.insert("type".into(), json!("hourly"));
        let r = self.hub.call_service("weather", "get_forecasts", Target::entities(vec![entity.clone()]), data, Context::new()).await.ok()?;
        let hours = parse_forecast(r.response.get(&entity)?.get("forecast")?.as_array()?);
        self.forecasts.lock().insert(entity, (now, hours.clone()));
        Some(hours)
    }

    /// Until when the grass is wet from rain or watering that already happened (recorded history).
    pub fn wet_until(&self, m: &Mower, now: DateTime<Utc>) -> DateTime<Utc> {
        wet_until(&self.hub, m, now)
    }

    fn ctx() -> Context {
        let mut c = Context::new();
        c.id = format!("{CTX_PREFIX}{}", c.id);
        c
    }

    async fn mower(&self, entity: &str, service: &str) -> bool {
        let mut data = Map::new();
        data.insert("entity_id".into(), json!(entity));
        match self.hub.call_service("lawn_mower", service, Target::default(), data, Self::ctx()).await {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!("smart_mow: {entity} {service}: {e:#}");
                false
            }
        }
    }

    fn log(&self, m: &Mower, from: DateTime<Utc>, to: DateTime<Utc>, text: Text, saved: Vec<Amount>, now: DateTime<Utc>) {
        let mv = Move { domain: "mower".into(), subject: m.name.clone(), from, to, text: text.en(), saved, i18n: Some(text.json()) };
        if let Err(e) = crate::moves::record_all(&self.hub, &[mv], now) {
            tracing::warn!("smart_mow: logging move: {e:#}");
        }
    }

    pub async fn tick(&self, now: DateTime<Utc>) {
        let _one = self.tick_lock.lock().await;
        let tz = self.hub.core_config().tz();
        let today = now.with_timezone(&tz).date_naive();
        let mut changed = false;
        for m in self.mowers().into_iter().filter(|m| m.enabled) {
            let state = self.hub.states.get(&m.entity_id).map(|s| s.state).unwrap_or_default();
            let mut day = self.days.lock().get(&m.entity_id).cloned().unwrap_or_default();
            let before = day.clone();
            if day.date != Some(today) {
                day = Day { date: Some(today), ..Default::default() };
            }
            let Some(hours) = self.forecast(&m, now).await else {
                self.days.lock().insert(m.entity_id.clone(), day.clone());
                changed |= day != before;
                continue;
            };
            // recorder history reads hit redb: off the async workers
            let (hub, mc) = (self.hub.clone(), m.clone());
            let wet_until = tokio::task::spawn_blocking(move || wet_until(&hub, &mc, now)).await.unwrap_or(now - Duration::seconds(1));
            let hm = |t: DateTime<Utc>| t.with_timezone(&tz).format("%H:%M").to_string();

            // Someone started it again after Alfred docked it: theirs for the rest of the day.
            if state == "mowing" && day.docked_at.is_some() && day.started_at.is_none_or(|s| Some(s) < day.docked_at) {
                day.overridden = true;
            }

            // Rain guard: mowing in the rain or on wet grass.
            let current = hours.iter().find(|h| h.start <= now && now < h.start + Duration::hours(1));
            let raining = current.is_some_and(|h| h.wet(&m) == Some(Wet::Rain));
            if state == "mowing" && !day.overridden && (raining || wet_until > now) && self.mower(&m.entity_id, "dock").await {
                let why = if raining { reason(&hours, &m, now, now + Duration::hours(1), wet_until, tz) } else { wet_text(wet_until, tz) };
                tracing::info!("smart_mow: {} sent home: {}", m.name, why.en());
                self.log(&m, now, now + Duration::hours(1), Text::new("mow.move.docked").p("name", m.name.clone()).t("why", why), vec![], now);
                day.docked_at = Some(now);
                if m.schedule && day.status == Status::Started {
                    day.status = Status::Waiting;
                    day.started_at = None;
                }
            }

            // Scheduling.
            let weekday = now.with_timezone(&tz).weekday().number_from_monday() as u8;
            let (Some(start), Some(until)) = (at(now, &m.start, tz), at(now, &m.until, tz)) else { continue };
            if m.schedule && !day.overridden && m.days.contains(&weekday) && now >= start && matches!(day.status, Status::Waiting | Status::Held) {
                match plan(&hours, &m, now, wet_until, until, tz) {
                    Plan::Now => {
                        if state == "mowing" || self.mower(&m.entity_id, "start_mowing").await {
                            let moved = now - start >= Duration::minutes(15);
                            if moved {
                                let why = if day.reason.is_empty() {
                                    Text::new("mow.reason.wet_earlier")
                                } else {
                                    Text::stored(day.reason.clone(), day.reason_i18n.clone())
                                };
                                let end = now + Duration::minutes((m.hours * 60.0).round() as i64);
                                let text =
                                    Text::new("mow.move.moved").p("name", m.name.clone()).time("time", now, tz).p("start", m.start.clone()).t("why", why);
                                self.log(&m, now, end, text, vec![], now);
                            }
                            day.status = Status::Started;
                            day.started_at = Some(now);
                            day.planned = Some(now);
                        }
                    }
                    Plan::Later { start: s, reason: why } => {
                        if day.status != Status::Held || day.planned != Some(s) {
                            tracing::info!("smart_mow: {} held until {}: {}", m.name, hm(s), why.en());
                        }
                        day.status = Status::Held;
                        day.planned = Some(s);
                        day.reason = why.en();
                        day.reason_i18n = Some(why.json());
                    }
                    Plan::Skip { reason: why } => {
                        tracing::info!("smart_mow: {} skipped today: {}", m.name, why.en());
                        let saved = vec![Amount::new(m.hours, "h")];
                        day.reason = why.en();
                        day.reason_i18n = Some(why.json());
                        self.log(&m, now, until, Text::new("mow.move.skipped").p("name", m.name.clone()).t("why", why), saved, now);
                        day.status = Status::Skipped;
                        day.planned = None;
                    }
                }
            }
            changed |= day != before;
            self.days.lock().insert(m.entity_id.clone(), day);
        }
        if changed {
            self.save_days();
        }
    }

    fn view(&self) -> Value {
        let tz = self.hub.core_config().tz();
        let days = self.days.lock().clone();
        let mowers: Vec<Value> = self
            .mowers()
            .iter()
            .map(|m| {
                let d = days.get(&m.entity_id).cloned().unwrap_or_default();
                let local = |t: Option<DateTime<Utc>>| t.map(|t| t.with_timezone(&tz).to_rfc3339());
                json!({
                    "mower": m,
                    "state": self.hub.states.get(&m.entity_id).map(|s| s.state),
                    "today": {"date": d.date, "status": d.status, "planned": local(d.planned), "reason": d.reason, "i18n": d.reason_i18n.as_ref().map(|r| json!({ "reason": r })), "docked_at": local(d.docked_at), "overridden": d.overridden},
                })
            })
            .collect();
        json!({ "mowers": mowers })
    }

    fn set(&self, data: &Map<String, Value>) -> Result<Value> {
        let entity = data.get("entity_id").and_then(Value::as_str).ok_or_else(|| anyhow!("entity_id (the lawn mower) required"))?.to_owned();
        let Some(st) = self.hub.states.get(&entity).filter(|_| entity.starts_with("lawn_mower.")) else { bail!("{entity} is not a lawn mower") };
        let mut all = self.mowers();
        let mut m = all.iter().find(|m| m.entity_id == entity).cloned().unwrap_or_else(|| {
            let name = st
                .attributes
                .get("friendly_name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| entity.trim_start_matches("lawn_mower.").replace('_', " "));
            Mower { entity_id: entity.clone(), name, ..Default::default() }
        });
        let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
        let f = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let b = |k: &str| data.get(k).and_then(Value::as_bool);
        if let Some(v) = s("name").filter(|v| !v.trim().is_empty()) {
            m.name = v;
        }
        if let Some(v) = b("enabled") {
            m.enabled = v;
        }
        if let Some(v) = b("schedule") {
            m.schedule = v;
        }
        for (k, slot) in [("start", &mut m.start), ("until", &mut m.until)] {
            if let Some(v) = s(k) {
                NaiveTime::parse_from_str(&v, "%H:%M").map_err(|_| anyhow!("{k} must be HH:MM"))?;
                *slot = v;
            }
        }
        if let Some(v) = data.get("days") {
            let days: Vec<u8> =
                v.as_array().ok_or_else(|| anyhow!("days must be a list of weekdays 1–7"))?.iter().filter_map(Value::as_u64).map(|d| d as u8).collect();
            if days.iter().any(|d| !(1..=7).contains(d)) {
                bail!("days must be weekdays 1 (Monday) to 7 (Sunday)");
            }
            m.days = days;
            m.days.sort_unstable();
            m.days.dedup();
        }
        let num = |k: &str, range: std::ops::RangeInclusive<f64>, slot: &mut f64| -> Result<()> {
            if let Some(v) = f(k) {
                if !range.contains(&v) {
                    bail!("{k} must be between {} and {}", range.start(), range.end());
                }
                *slot = v;
            }
            Ok(())
        };
        num("hours", 0.25..=16.0, &mut m.hours)?;
        num("rain_mm", 0.05..=20.0, &mut m.rain_mm)?;
        num("dry_hours", 0.0..=24.0, &mut m.dry_hours)?;
        num("frost_c", -10.0..=15.0, &mut m.frost_c)?;
        if data.contains_key("weather_entity") {
            m.weather_entity = s("weather_entity").filter(|x| !x.is_empty());
        }
        let (Some(a), Some(z)) = (NaiveTime::parse_from_str(&m.start, "%H:%M").ok(), NaiveTime::parse_from_str(&m.until, "%H:%M").ok()) else {
            bail!("bad times")
        };
        if z - a < Duration::minutes((m.hours * 60.0).round() as i64) {
            bail!("{}–{} is shorter than {} h of mowing", m.start, m.until, m.hours);
        }
        all.retain(|x| x.entity_id != entity);
        all.push(m.clone());
        self.hub.storage.set(K_CONFIG, &all)?;
        // Settings changed: plan today again.
        if let Some(d) = self.days.lock().get_mut(&entity) {
            if d.status == Status::Held {
                d.status = Status::Waiting;
            }
        }
        Ok(json!({ "mower": m }))
    }

    fn remove(&self, entity: &str) -> Result<Value> {
        let mut all = self.mowers();
        let n = all.len();
        all.retain(|x| x.entity_id != entity);
        if all.len() == n {
            bail!("{entity} has no smart mowing");
        }
        self.hub.storage.set(K_CONFIG, &all)?;
        if self.days.lock().remove(entity).is_some() {
            self.save_days();
        }
        Ok(json!({ "removed": entity }))
    }

    fn register_services(self: &Arc<Self>) {
        let w = Arc::downgrade(self);
        let me = move || w.upgrade().ok_or_else(|| anyhow!("smart mowing gone"));
        let m = me.clone();
        self.hub.register_service_access(
            crate::core::Access::Control,
            DOMAIN,
            "get",
            "Smart mowing",
            "Robot mowers Alfred runs in dry hours: settings and today's plan (started, held for a dry block, skipped, sent home for rain)",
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
            "Set up smart mowing",
            "Mow in dry hours: from start, run the mower in the first rain-free block of `hours` that ends by `until`, skip wet days, and send it home when rain starts",
            json!({
                "entity_id": { "description": "The lawn mower", "example": "lawn_mower.garden", "required": true },
                "schedule": { "description": "Alfred starts the mower (false: only send it home in rain)", "example": true },
                "days": { "description": "Mowing days, 1 = Monday … 7 = Sunday", "example": [1, 3, 5] },
                "start": { "description": "Earliest start, local HH:MM", "example": "10:00" },
                "until": { "description": "Latest end, local HH:MM", "example": "19:00" },
                "hours": { "description": "Mowing time per day (hours)", "example": 3 },
                "rain_mm": { "description": "Rain per hour that counts as wet (mm)", "example": 0.3 },
                "dry_hours": { "description": "Hours the grass needs to dry after rain or watering", "example": 2 },
                "frost_c": { "description": "Too cold to mow below (°C)", "example": 4 },
                "enabled": { "description": "On / off", "example": true },
                "name": { "description": "Name shown in the brief" },
                "weather_entity": { "description": "Weather forecast (default: the first weather entity)" }
            }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { m()?.set(&with_entity(&call)) })
            }),
        );
        let m = me;
        self.hub.register_service(
            DOMAIN,
            "remove",
            "Remove smart mowing",
            "Stop managing a mower (it is left as it is)",
            json!({ "entity_id": { "description": "The lawn mower", "required": true } }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { m()?.remove(with_entity(&call).get("entity_id").and_then(Value::as_str).ok_or_else(|| anyhow!("entity_id required"))?) })
            }),
        );
    }
}

/// Call data with `entity_id` (the hub may move it into the resolved target).
fn with_entity(call: &crate::core::ServiceCall) -> Map<String, Value> {
    let mut d = call.data.clone();
    if !d.get("entity_id").is_some_and(Value::is_string) {
        if let Some(e) = call.entity_ids.first() {
            d.insert("entity_id".into(), json!(e));
        }
    }
    d
}

#[cfg(test)]
mod tests;
