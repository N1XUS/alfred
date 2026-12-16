//! Hub-side weekly climate schedules (HA has no native equivalent).
//!
//! - `climate.set_schedule` / `climate.clear_schedule` store a weekly schedule
//!   per climate entity (`climate_schedule/<entity_id>` in kv storage).
//! - The schedule and its live evaluation are exposed as attributes through a
//!   hub attribute overlay (`schedule`, `schedule_active_block`,
//!   `schedule_next_change`, `schedule_override_until`), so integrations don't
//!   need to know about schedules.
//! - A scheduler task applies the target at every change point (hub time zone,
//!   DST-safe) by calling `climate.set_hvac_mode` / `set_temperature` /
//!   `set_preset_mode` with a context whose id starts with `schedule:`; on hub
//!   start it applies the current block.
//! - Manual changes (service calls or device-side changes) are a temporary
//!   override that lasts until the next change point.
//! - Entities with attribute `native_schedule: true` whose integration
//!   registered `<platform>.set_schedule` get the schedule forwarded instead.

use super::hub::Hub;
use super::types::*;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

/// Overlay source name for schedule attributes.
pub const OVERLAY: &str = "climate_schedule";
const K_PREFIX: &str = "climate_schedule/";
pub const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const MAX_BLOCKS_PER_DAY: usize = 48;
/// Context id prefix of changes made by the scheduler.
pub const CONTEXT_PREFIX: &str = "schedule:";
/// State changes this soon after applying a block are not treated as overrides
/// (devices often report intermediate values).
const GRACE: i64 = 20;
const OVERLAY_KEYS: [&str; 4] = ["schedule", "schedule_active_block", "schedule_next_change", "schedule_override_until"];

mod hhmm {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(m: &u16, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{:02}:{:02}", m / 60, m % 60))
    }

    pub fn parse(v: &str) -> Option<u16> {
        let (h, m) = v.split_once(':')?;
        if h.is_empty() || h.len() > 2 || m.len() != 2 || !h.chars().chain(m.chars()).all(|c| c.is_ascii_digit()) {
            return None;
        }
        let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
        if m > 59 || h > 24 || (h == 24 && m != 0) {
            return None;
        }
        Some(h * 60 + m)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        let s = String::deserialize(d)?;
        parse(&s).ok_or_else(|| D::Error::custom(format!("invalid time '{s}' (expected HH:MM, 00:00-24:00)")))
    }
}

/// What a block (or the default) asks the thermostat to do.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setpoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_temp_low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_temp_high: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hvac_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// Minutes since local midnight (serialized "HH:MM").
    #[serde(with = "hhmm")]
    pub from: u16,
    /// Exclusive end, up to 24:00.
    #[serde(with = "hhmm")]
    pub to: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_temp_low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_temp_high: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hvac_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

impl Block {
    pub fn setpoint(&self) -> Setpoint {
        Setpoint {
            temperature: self.temperature,
            target_temp_low: self.target_temp_low,
            target_temp_high: self.target_temp_high,
            hvac_mode: self.hvac_mode.clone(),
            preset: self.preset.clone(),
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    #[serde(default)]
    pub mon: Vec<Block>,
    #[serde(default)]
    pub tue: Vec<Block>,
    #[serde(default)]
    pub wed: Vec<Block>,
    #[serde(default)]
    pub thu: Vec<Block>,
    #[serde(default)]
    pub fri: Vec<Block>,
    #[serde(default)]
    pub sat: Vec<Block>,
    #[serde(default)]
    pub sun: Vec<Block>,
    /// Target outside blocks; `null` leaves the thermostat as it is.
    #[serde(default)]
    pub default: Option<Setpoint>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl Schedule {
    /// Blocks of weekday `i` (0 = Monday).
    pub fn day(&self, i: usize) -> &[Block] {
        match i {
            0 => &self.mon,
            1 => &self.tue,
            2 => &self.wed,
            3 => &self.thu,
            4 => &self.fri,
            5 => &self.sat,
            _ => &self.sun,
        }
    }

    pub fn parse(v: &Value) -> Result<Self> {
        serde_json::from_value(v.clone()).map_err(|e| anyhow!("invalid schedule: {e}"))
    }

    /// Validate against the entity's capability attributes (`min_temp`,
    /// `max_temp`, `hvac_modes`, `preset_modes`; missing ones aren't checked).
    pub fn validate(&self, attrs: &Attributes) -> Result<()> {
        for (i, name) in DAYS.iter().enumerate() {
            let blocks = self.day(i);
            if blocks.len() > MAX_BLOCKS_PER_DAY {
                bail!("{name}: at most {MAX_BLOCKS_PER_DAY} blocks per day");
            }
            let mut prev_end = 0u16;
            for (j, b) in blocks.iter().enumerate() {
                let at = format!("{name}[{j}]");
                if b.from >= 24 * 60 {
                    bail!("{at}: 'from' must be before 24:00");
                }
                if b.to <= b.from {
                    bail!("{at}: 'to' must be after 'from'");
                }
                if j > 0 && b.from < prev_end {
                    bail!("{at}: blocks must be sorted and must not overlap");
                }
                prev_end = b.to;
                validate_setpoint(&b.setpoint(), attrs).map_err(|e| anyhow!("{at}: {e}"))?;
            }
        }
        if let Some(d) = &self.default {
            validate_setpoint(d, attrs).map_err(|e| anyhow!("default: {e}"))?;
        }
        Ok(())
    }
}

fn validate_setpoint(s: &Setpoint, attrs: &Attributes) -> Result<()> {
    let range = (s.target_temp_low, s.target_temp_high);
    if s.temperature.is_some() && (range.0.is_some() || range.1.is_some()) {
        bail!("use either 'temperature' or 'target_temp_low'/'target_temp_high'");
    }
    if range.0.is_some() != range.1.is_some() {
        bail!("'target_temp_low' and 'target_temp_high' go together");
    }
    if let (Some(l), Some(h)) = range {
        if l > h {
            bail!("'target_temp_low' must not exceed 'target_temp_high'");
        }
    }
    if s.temperature.is_none() && range.0.is_none() && s.hvac_mode.is_none() && s.preset.is_none() {
        bail!("needs a temperature, a target_temp_low/high range, an hvac_mode or a preset");
    }
    let min = attrs.get("min_temp").and_then(Value::as_f64);
    let max = attrs.get("max_temp").and_then(Value::as_f64);
    for t in [s.temperature, s.target_temp_low, s.target_temp_high].into_iter().flatten() {
        if !t.is_finite() {
            bail!("temperature must be a number");
        }
        if min.is_some_and(|m| t < m) || max.is_some_and(|m| t > m) {
            bail!("temperature {t} outside [{}, {}]", min.map_or("-".into(), |m| m.to_string()), max.map_or("-".into(), |m| m.to_string()));
        }
    }
    let in_list = |key: &str, v: &str| attrs.get(key).and_then(Value::as_array).is_none_or(|l| l.iter().any(|x| x.as_str() == Some(v)));
    if let Some(m) = &s.hvac_mode {
        if !in_list("hvac_modes", m) {
            bail!("hvac_mode '{m}' not supported by the entity");
        }
    }
    if let Some(p) = &s.preset {
        if !in_list("preset_modes", p) {
            bail!("preset '{p}' not supported by the entity");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

/// A schedule evaluated at an instant.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Eval {
    /// Target in force (None: inside a gap without default, or disabled).
    pub target: Option<Setpoint>,
    /// When the current target took effect (the last change point).
    pub since: Option<DateTime<Utc>>,
    /// Next instant the target changes.
    pub next_change: Option<DateTime<Utc>>,
    /// The block covering `now` (with `day`), if any.
    pub active_block: Option<Value>,
}

/// Local wall time → instant. Ambiguous times (DST fall-back) take the first
/// occurrence; non-existent times (spring-forward gap) move to the end of the gap.
pub fn local_instant(tz: Tz, date: NaiveDate, minute: u32) -> DateTime<Utc> {
    let (mut date, mut minute) = (date, minute);
    for _ in 0..240 {
        if minute >= 24 * 60 {
            date = date.succ_opt().unwrap_or(date);
            minute -= 24 * 60;
        }
        if let Some(naive) = date.and_hms_opt(minute / 60, minute % 60, 0) {
            match tz.from_local_datetime(&naive) {
                LocalResult::Single(t) => return t.with_timezone(&Utc),
                LocalResult::Ambiguous(a, _) => return a.with_timezone(&Utc),
                LocalResult::None => {}
            }
        }
        minute += 1;
    }
    // Unreachable for real time zones; fall back to UTC interpretation.
    Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap_or_default())
}

/// Change points around `now` (±8 days), sorted, consecutive equal targets merged.
fn timeline(s: &Schedule, tz: Tz, now: DateTime<Utc>) -> Vec<(DateTime<Utc>, Option<Setpoint>)> {
    let today = now.with_timezone(&tz).date_naive();
    let mut pts: Vec<(DateTime<Utc>, Option<Setpoint>)> = vec![];
    for off in -8i64..=8 {
        let date = today + Duration::days(off);
        let blocks = s.day(date.weekday().num_days_from_monday() as usize);
        let mut local: Vec<(u16, Option<Setpoint>)> = vec![];
        if blocks.first().is_none_or(|b| b.from > 0) {
            local.push((0, s.default.clone()));
        }
        for (i, b) in blocks.iter().enumerate() {
            local.push((b.from, Some(b.setpoint())));
            let next_from = blocks.get(i + 1).map(|n| n.from);
            if b.to < 24 * 60 && next_from != Some(b.to) {
                local.push((b.to, s.default.clone()));
            }
        }
        for (m, t) in local {
            pts.push((local_instant(tz, date, m as u32), t));
        }
    }
    pts.sort_by_key(|p| p.0);
    let mut out: Vec<(DateTime<Utc>, Option<Setpoint>)> = vec![];
    for (t, sp) in pts {
        // Several local times mapped onto one instant (DST gap): last one wins.
        if out.last().is_some_and(|l| l.0 == t) {
            out.pop();
        }
        if out.last().is_some_and(|l| l.1 == sp) {
            continue;
        }
        out.push((t, sp));
    }
    out
}

/// Evaluate a schedule at `now` in time zone `tz`.
pub fn evaluate(s: &Schedule, tz: Tz, now: DateTime<Utc>) -> Eval {
    if !s.enabled {
        return Eval::default();
    }
    let tl = timeline(s, tz, now);
    let idx = tl.iter().rposition(|p| p.0 <= now);
    let (target, since) = match idx {
        Some(i) => (tl[i].1.clone(), Some(tl[i].0)),
        None => (None, None),
    };
    let next_change = tl.iter().find(|p| p.0 > now).map(|p| p.0);
    let local = now.with_timezone(&tz);
    let wd = local.weekday().num_days_from_monday() as usize;
    let minute = (local.hour() * 60 + local.minute()) as u16;
    let active_block = s.day(wd).iter().find(|b| b.from <= minute && minute < b.to).map(|b| {
        let mut v = json!(b);
        v["day"] = json!(DAYS[wd]);
        v
    });
    Eval { target, since, next_change, active_block }
}

/// Does the entity state deviate from the target in a field the target sets?
fn deviates(t: &Setpoint, st: &State) -> bool {
    let num = |k: &str| st.attributes.get(k).and_then(Value::as_f64);
    let off = |want: Option<f64>, have: Option<f64>| match (want, have) {
        (Some(w), Some(h)) => (w - h).abs() > 0.05,
        _ => false,
    };
    if t.hvac_mode.as_deref().is_some_and(|m| m != st.state) {
        return true;
    }
    if st.state == "off" && t.hvac_mode.is_none() {
        // Temperature targets are meaningless while off.
        return false;
    }
    off(t.temperature, num("temperature"))
        || off(t.target_temp_low, num("target_temp_low"))
        || off(t.target_temp_high, num("target_temp_high"))
        || t.preset.as_deref().is_some_and(|p| st.attributes.get("preset_mode").and_then(Value::as_str).is_some_and(|h| h != p))
}

fn relevant(st: &State) -> Value {
    let a = &st.attributes;
    json!([st.state, a.get("temperature"), a.get("target_temp_low"), a.get("target_temp_high"), a.get("preset_mode")])
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    schedule: Schedule,
    #[serde(default)]
    override_until: Option<DateTime<Utc>>,
    /// Change point (`Eval::since`) last applied.
    #[serde(default)]
    applied_since: Option<DateTime<Utc>>,
    #[serde(default)]
    applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    applied: Option<Setpoint>,
}

impl Record {
    fn new(schedule: Schedule) -> Self {
        Self { schedule, override_until: None, applied_since: None, applied_at: None, applied: None }
    }
}

/// Store a schedule for an entity unless it already has one (used by the demo
/// integration to ship a pre-scheduled TRV). Picked up when the scheduler loads.
pub fn seed_schedule(hub: &Hub, entity_id: &str, schedule: &Schedule) -> Result<bool> {
    let key = format!("{K_PREFIX}{entity_id}");
    if hub.storage.get::<Value>(&key)?.is_some() {
        return Ok(false);
    }
    hub.storage.set(&key, &Record::new(schedule.clone()))?;
    Ok(true)
}

/// Failed send of one change point: (attempts, next try, change point).
type Failure = (u32, DateTime<Utc>, Option<DateTime<Utc>>);

pub struct ClimateScheduler {
    hub: Arc<Hub>,
    records: Mutex<HashMap<String, Record>>,
    /// Failed sends per entity: (attempts, next try, change point). Retried with backoff
    /// until they succeed or the next change point replaces the target.
    failures: Mutex<HashMap<String, Failure>>,
    wake: tokio::sync::Notify,
    #[cfg(test)]
    fixed_now: Mutex<Option<DateTime<Utc>>>,
}

impl ClimateScheduler {
    /// Load stored schedules (no tasks, no services).
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        let records =
            hub.storage.scan::<Record>(K_PREFIX).map(|v| v.into_iter().map(|(k, r)| (k[K_PREFIX.len()..].to_owned(), r)).collect()).unwrap_or_else(|e| {
                tracing::error!("loading climate schedules: {e:#}");
                HashMap::new()
            });
        Arc::new(Self {
            hub,
            records: Mutex::new(records),
            failures: Mutex::new(HashMap::new()),
            wake: tokio::sync::Notify::new(),
            #[cfg(test)]
            fixed_now: Mutex::new(None),
        })
    }

    /// Load, register services, apply current blocks and run the scheduler.
    pub async fn start(hub: Arc<Hub>) -> Arc<Self> {
        let s = Self::new(hub.clone());
        s.register_services();
        let mut rx = hub.bus.subscribe();
        s.startup(Utc::now()).await;
        let me = s.clone();
        tokio::spawn(async move {
            while let Some(ev) = super::bus::recv(&mut rx).await {
                me.handle_event(&ev, me.now());
            }
        });
        let me = s.clone();
        let mut shutdown = hub.shutdown_signal();
        tokio::spawn(async move {
            loop {
                let now = Utc::now();
                me.tick(now).await;
                let next = me.next_wake(now).unwrap_or(now + Duration::seconds(30)).min(now + Duration::seconds(30));
                let dur = (next - now).to_std().unwrap_or_default() + std::time::Duration::from_millis(250);
                tokio::select! {
                    _ = tokio::time::sleep(dur) => {}
                    _ = me.wake.notified() => {}
                    _ = shutdown.wait_for(|v| *v) => break,
                }
            }
        });
        s
    }

    fn now(&self) -> DateTime<Utc> {
        #[cfg(test)]
        if let Some(t) = *self.fixed_now.lock() {
            return t;
        }
        Utc::now()
    }

    #[cfg(test)]
    fn set_now(&self, t: DateTime<Utc>) {
        *self.fixed_now.lock() = Some(t);
    }

    fn tz(&self) -> Tz {
        self.hub.core_config().tz()
    }

    pub fn schedule(&self, entity_id: &str) -> Option<Schedule> {
        self.records.lock().get(entity_id).map(|r| r.schedule.clone())
    }

    fn persist(&self, entity_id: &str, r: &Record) {
        if let Err(e) = self.hub.storage.set(&format!("{K_PREFIX}{entity_id}"), r) {
            tracing::error!("saving schedule of {entity_id}: {e:#}");
        }
    }

    fn next_wake(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let tz = self.tz();
        self.records.lock().values().flat_map(|r| [evaluate(&r.schedule, tz, now).next_change, r.override_until]).flatten().filter(|t| *t > now).min()
    }

    /// Hub start: re-apply the current block of every schedule unless a manual
    /// override is still running. Also drops stale schedule attributes restored
    /// from the state snapshot for entities that no longer have a schedule.
    pub async fn startup(&self, now: DateTime<Utc>) {
        {
            let mut recs = self.records.lock();
            for r in recs.values_mut() {
                if r.override_until.is_none_or(|u| u <= now) {
                    r.override_until = None;
                    r.applied_since = None;
                }
            }
        }
        for st in self.hub.states.domain("climate") {
            if st.attributes.contains_key("schedule_override_until") && !self.records.lock().contains_key(&st.entity_id) {
                let mut a = st.attributes.clone();
                for k in OVERLAY_KEYS {
                    a.remove(k);
                }
                self.hub.states.set(&st.entity_id, &st.state, a, false, Context::new());
            }
        }
        self.tick(now).await;
    }

    /// Apply due change points and refresh attributes of every schedule.
    pub async fn tick(&self, now: DateTime<Utc>) {
        let ids: Vec<String> = self.records.lock().keys().cloned().collect();
        for id in ids {
            self.process(&id, now).await;
        }
    }

    async fn process(&self, id: &str, now: DateTime<Utc>) {
        let Some(mut rec) = self.records.lock().get(id).cloned() else { return };
        let before = serde_json::to_value(&rec).ok();
        let ev = evaluate(&rec.schedule, self.tz(), now);
        if rec.override_until.is_some_and(|u| now >= u) {
            rec.override_until = None;
        }
        let backing_off = self.failures.lock().get(id).is_some_and(|(_, next, since)| *since == ev.since && now < *next);
        if rec.schedule.enabled && rec.override_until.is_none() && ev.since.is_some() && rec.applied_since != ev.since && !backing_off {
            let done = match &ev.target {
                Some(t) => match self.apply(id, t).await {
                    Ok(true) => {
                        if let Some((n, ..)) = self.failures.lock().remove(id) {
                            tracing::info!("climate schedule {id}: applied after {n} failed attempts");
                        }
                        true
                    }
                    Ok(false) => false,
                    Err(e) => {
                        // Device offline, network down, cloud timeout: keep trying
                        // (30 s, 1, 2, 4, then every 5 min) until the next change point.
                        let mut f = self.failures.lock();
                        let n = f.get(id).filter(|(.., s)| *s == ev.since).map(|(n, ..)| n + 1).unwrap_or(1);
                        let wait = Duration::seconds((30 * 2i64.pow(n.min(4) - 1)).min(300));
                        f.insert(id.to_owned(), (n, now + wait, ev.since));
                        if n == 1 {
                            tracing::warn!("climate schedule {id}: {e:#} (retrying)");
                        }
                        false
                    }
                },
                None => true,
            };
            if done {
                rec.applied_since = ev.since;
                rec.applied_at = Some(now);
                rec.applied = ev.target.clone();
            }
        }
        // The record may have been replaced/cleared while we were applying.
        {
            let mut recs = self.records.lock();
            match recs.get(id) {
                Some(cur) if cur.schedule == rec.schedule => {
                    recs.insert(id.to_owned(), rec.clone());
                }
                _ => return,
            }
        }
        if serde_json::to_value(&rec).ok() != before {
            self.persist(id, &rec);
        }
        self.publish(id, &rec, &ev);
    }

    fn publish(&self, id: &str, rec: &Record, ev: &Eval) {
        let tz = self.tz();
        let iso = |t: Option<DateTime<Utc>>| t.map(|t| json!(t.with_timezone(&tz).to_rfc3339())).unwrap_or(Value::Null);
        let mut a = Map::new();
        a.insert("schedule".into(), json!(rec.schedule));
        a.insert("schedule_active_block".into(), ev.active_block.clone().unwrap_or(Value::Null));
        a.insert("schedule_next_change".into(), iso(ev.next_change));
        a.insert("schedule_override_until".into(), iso(rec.override_until));
        self.hub.set_attribute_overlay(id, OVERLAY, a);
    }

    /// Send a target to the entity. `Ok(false)`: entity not available yet (retry).
    async fn apply(&self, id: &str, t: &Setpoint) -> Result<bool> {
        let Some(st) = self.hub.states.get(id) else { return Ok(false) };
        if st.is_unavailable() || st.state == STATE_UNKNOWN || self.hub.services.owner(id).is_none() {
            return Ok(false);
        }
        let ctx = Context { id: format!("{CONTEXT_PREFIX}{}", ulid::Ulid::new()), user_id: None, parent_id: None };
        let call = |svc: &'static str, data: Value| {
            let ctx = ctx.clone();
            async move { self.hub.call_service("climate", svc, Target::entities([id]), data.as_object().cloned().unwrap_or_default(), ctx).await.map(|_| ()) }
        };
        if let Some(m) = &t.hvac_mode {
            if st.state != *m {
                call("set_hvac_mode", json!({ "hvac_mode": m })).await?;
            }
        }
        if t.hvac_mode.as_deref() != Some("off") {
            if let Some(x) = t.temperature {
                call("set_temperature", json!({ "temperature": x })).await?;
            } else if let (Some(l), Some(h)) = (t.target_temp_low, t.target_temp_high) {
                call("set_temperature", json!({ "target_temp_low": l, "target_temp_high": h })).await?;
            }
        }
        if let Some(p) = &t.preset {
            call("set_preset_mode", json!({ "preset_mode": p })).await?;
        }
        tracing::debug!("climate schedule applied to {id}: {t:?}");
        Ok(true)
    }

    fn mark_override(&self, id: &str, now: DateTime<Utc>) {
        let tz = self.tz();
        let (rec, ev) = {
            let mut recs = self.records.lock();
            let Some(r) = recs.get_mut(id) else { return };
            if !r.schedule.enabled {
                return;
            }
            let ev = evaluate(&r.schedule, tz, now);
            let Some(until) = ev.next_change else { return };
            if r.override_until == Some(until) {
                return;
            }
            r.override_until = Some(until);
            (r.clone(), ev)
        };
        tracing::info!("climate schedule {id}: manual change, override until {until}", until = rec.override_until.map(|u| u.to_rfc3339()).unwrap_or_default());
        self.persist(id, &rec);
        self.publish(id, &rec, &ev);
    }

    /// Detect manual changes: climate service calls on a scheduled entity, or a
    /// device-side change of the target fields that departs from the schedule.
    pub fn handle_event(&self, ev: &Event, now: DateTime<Utc>) {
        let ours = |c: &Context| c.id.starts_with(CONTEXT_PREFIX) || c.parent_id.as_deref().is_some_and(|p| p.starts_with(CONTEXT_PREFIX));
        if ours(&ev.context) {
            return;
        }
        match ev.event_type.as_str() {
            EVENT_CALL_SERVICE => {
                if ev.data["domain"] != "climate"
                    || !matches!(ev.data["service"].as_str(), Some("set_temperature" | "set_hvac_mode" | "set_preset_mode" | "turn_on" | "turn_off" | "toggle"))
                {
                    return;
                }
                let target = Target::deserialize(&ev.data["target"]).unwrap_or_default();
                let ids = self.hub.resolve_target(&target);
                let ids: Vec<String> = {
                    let recs = self.records.lock();
                    ids.into_iter().filter(|id| recs.contains_key(id)).collect()
                };
                for id in ids {
                    self.mark_override(&id, now);
                }
            }
            EVENT_STATE_CHANGED => {
                let Some(ch) = ev.state_change() else { return };
                // Only scheduled thermostats matter: check that before anything else.
                if !self.records.lock().contains_key(&ch.entity_id) {
                    return;
                }
                let (Some(old), Some(new)) = (ch.old_state.as_deref(), ch.new_state.as_deref()) else { return };
                if new.is_unavailable() || new.state == STATE_UNKNOWN {
                    return;
                }
                if old.is_unavailable() || old.state == STATE_UNKNOWN {
                    // Back online (Wi-Fi, power cut): a device that reset or
                    // missed a change point gets the current block again.
                    let mut recs = self.records.lock();
                    if let Some(r) = recs.get_mut(&ch.entity_id) {
                        if r.schedule.enabled && r.override_until.is_none() && r.applied.as_ref().is_some_and(|t| deviates(t, new)) {
                            r.applied_since = None;
                            self.failures.lock().remove(&ch.entity_id);
                            self.wake.notify_one();
                        }
                    }
                    return;
                }
                if relevant(old) == relevant(new) {
                    return;
                }
                let deviation = {
                    let recs = self.records.lock();
                    let Some(r) = recs.get(&ch.entity_id) else { return };
                    if r.override_until.is_some() || r.applied_at.is_some_and(|t| now - t < Duration::seconds(GRACE)) {
                        return;
                    }
                    r.applied.as_ref().is_some_and(|t| deviates(t, new))
                };
                if deviation {
                    self.mark_override(&ch.entity_id, now);
                }
            }
            _ => {}
        }
    }

    /// Store (or forward) a schedule. Returns whether it went to the integration.
    pub async fn set_schedule(&self, id: &str, raw: &Value, ctx: Context) -> Result<bool> {
        if split_entity_id(id).map(|(d, _)| d) != Some("climate") {
            bail!("{id} is not a climate entity");
        }
        let st = self.hub.states.get(id).ok_or_else(|| anyhow!("unknown entity {id}"))?;
        let sched = Schedule::parse(raw)?;
        sched.validate(&st.attributes)?;
        if let Some(platform) = self.native_platform(&st, "set_schedule") {
            let mut data = Map::new();
            data.insert("schedule".into(), json!(sched));
            self.hub.call_service(&platform, "set_schedule", Target::entities([id]), data, ctx).await?;
            self.remove(id);
            return Ok(true);
        }
        let rec = Record::new(sched);
        self.persist(id, &rec);
        self.records.lock().insert(id.to_owned(), rec);
        self.process(id, self.now()).await;
        self.wake.notify_one();
        Ok(false)
    }

    pub async fn clear_schedule(&self, id: &str, ctx: Context) -> Result<bool> {
        if let Some(st) = self.hub.states.get(id) {
            if let Some(platform) = self.native_platform(&st, "clear_schedule") {
                self.hub.call_service(&platform, "clear_schedule", Target::entities([id]), Map::new(), ctx).await?;
                self.remove(id);
                return Ok(true);
            }
        }
        self.remove(id);
        self.wake.notify_one();
        Ok(false)
    }

    fn remove(&self, id: &str) {
        if self.records.lock().remove(id).is_some() {
            let _ = self.hub.storage.delete(&format!("{K_PREFIX}{id}"));
        }
        self.hub.set_attribute_overlay(id, OVERLAY, Map::new());
    }

    /// Integration domain to forward to, for entities with a native schedule.
    fn native_platform(&self, st: &State, service: &str) -> Option<String> {
        if st.attributes.get("native_schedule").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let platform = self.hub.registry.entity(&st.entity_id)?.platform;
        self.hub.services.handler(&platform, service).map(|_| platform)
    }

    pub fn register_services(self: &Arc<Self>) {
        let me: Weak<Self> = Arc::downgrade(self);
        self.hub.register_service_access(
            crate::core::Access::Control,
            "climate",
            "set_schedule",
            "Set schedule",
            "Store a weekly schedule; the hub applies it at every change point (or forwards it to the integration for devices with a native schedule)",
            json!({
                "entity_id": {"required": true, "description": "climate entity id(s)"},
                "schedule": {"required": true, "description": "{mon..sun: [{from: \"HH:MM\", to: \"HH:MM\" (24:00 allowed), temperature | target_temp_low+target_temp_high, hvac_mode?, preset?}], default: {temperature}|null, enabled: bool}"}
            }),
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                Box::pin(async move {
                    let s = me.upgrade().ok_or_else(|| anyhow!("scheduler stopped"))?;
                    if call.entity_ids.is_empty() {
                        bail!("entity_id required");
                    }
                    let raw = call.data.get("schedule").ok_or_else(|| anyhow!("schedule required"))?;
                    let mut native = vec![];
                    for id in &call.entity_ids {
                        if s.set_schedule(id, raw, call.context.child()).await? {
                            native.push(id.clone());
                        }
                    }
                    Ok(json!({ "native": native }))
                })
            }),
        );
        let me: Weak<Self> = Arc::downgrade(self);
        self.hub.register_service_access(
            crate::core::Access::Control,
            "climate",
            "clear_schedule",
            "Clear schedule",
            "Remove the weekly schedule of a climate entity",
            json!({ "entity_id": {"required": true, "description": "climate entity id(s)"} }),
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                Box::pin(async move {
                    let s = me.upgrade().ok_or_else(|| anyhow!("scheduler stopped"))?;
                    if call.entity_ids.is_empty() {
                        bail!("entity_id required");
                    }
                    for id in &call.entity_ids {
                        s.clear_schedule(id, call.context.child()).await?;
                    }
                    Ok(Value::Null)
                })
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn sched(v: Value) -> Schedule {
        Schedule::parse(&v).unwrap()
    }

    fn all_days(blocks: Value, default: Value) -> Value {
        let mut m = Map::new();
        for d in DAYS {
            m.insert(d.into(), blocks.clone());
        }
        m.insert("default".into(), default);
        Value::Object(m)
    }

    #[test]
    fn parses_and_validates() {
        let attrs: Attributes =
            serde_json::from_value(json!({"min_temp": 5, "max_temp": 30, "hvac_modes": ["off", "heat", "heat_cool"], "preset_modes": ["eco", "comfort"]}))
                .unwrap();
        let ok = sched(
            json!({"mon": [{"from": "06:00", "to": "08:30", "temperature": 21}, {"from": "8:30", "to": "24:00", "target_temp_low": 18, "target_temp_high": 24, "hvac_mode": "heat_cool"}], "default": {"temperature": 17}, "enabled": true}),
        );
        ok.validate(&attrs).unwrap();
        assert_eq!(ok.mon[1].from, 8 * 60 + 30);
        assert_eq!(ok.mon[1].to, 24 * 60);
        assert_eq!(json!(ok)["mon"][0]["from"], "06:00");
        assert_eq!(json!(ok)["mon"][1]["to"], "24:00");
        assert!(ok.enabled && ok.tue.is_empty());
        let bad = |v: Value| -> String {
            match Schedule::parse(&v) {
                Err(e) => e.to_string(),
                Ok(s) => s.validate(&attrs).map(|_| "ok".to_string()).unwrap_or_else(|e| e.to_string()),
            }
        };
        assert!(bad(json!({"mon": [{"from": "6:00", "to": "25:00", "temperature": 20}]})).contains("invalid time"));
        assert!(bad(json!({"mon": [{"from": "06:60", "to": "07:00", "temperature": 20}]})).contains("invalid time"));
        assert!(bad(json!({"mon": [{"from": "24:00", "to": "24:00", "temperature": 20}]})).contains("before 24:00"));
        assert!(bad(json!({"mon": [{"from": "08:00", "to": "07:00", "temperature": 20}]})).contains("after 'from'"));
        assert!(
            bad(json!({"mon": [{"from": "06:00", "to": "09:00", "temperature": 20}, {"from": "08:00", "to": "10:00", "temperature": 20}]})).contains("overlap")
        );
        assert!(
            bad(json!({"mon": [{"from": "10:00", "to": "11:00", "temperature": 20}, {"from": "06:00", "to": "07:00", "temperature": 20}]})).contains("sorted")
        );
        assert!(bad(json!({"mon": [{"from": "06:00", "to": "07:00", "temperature": 31}]})).contains("outside"));
        assert!(bad(json!({"mon": [{"from": "06:00", "to": "07:00", "temperature": 20, "target_temp_low": 18, "target_temp_high": 22}]})).contains("either"));
        assert!(bad(json!({"mon": [{"from": "06:00", "to": "07:00", "target_temp_low": 18}]})).contains("together"));
        assert!(bad(json!({"mon": [{"from": "06:00", "to": "07:00"}]})).contains("needs"));
        assert!(bad(json!({"mon": [{"from": "06:00", "to": "07:00", "hvac_mode": "cool"}]})).contains("not supported"));
        assert!(bad(json!({"mon": [{"from": "06:00", "to": "07:00", "preset": "party"}]})).contains("not supported"));
        assert!(bad(json!({"default": {"temperature": 2}})).contains("default"));
        assert!(bad(json!({"monday": []})).contains("unknown field"));
        assert_eq!(bad(json!({"mon": [{"from": "06:00", "to": "07:00", "hvac_mode": "off"}], "default": null, "enabled": false})), "ok");
    }

    #[test]
    fn selects_blocks_across_midnight() {
        // Sunday night block continues into Monday morning at the same target.
        let s = sched(json!({
            "sun": [{"from": "22:00", "to": "24:00", "temperature": 16}],
            "mon": [{"from": "00:00", "to": "06:00", "temperature": 16}, {"from": "06:00", "to": "22:00", "temperature": 21}],
            "default": {"temperature": 19}
        }));
        let tz = chrono_tz::UTC;
        // 2026-01-04 is a Sunday.
        let e = evaluate(&s, tz, utc("2026-01-04T23:00:00Z"));
        assert_eq!(e.target.unwrap().temperature, Some(16.0));
        assert_eq!(e.since, Some(utc("2026-01-04T22:00:00Z")));
        assert_eq!(e.next_change, Some(utc("2026-01-05T06:00:00Z")), "midnight with the same target is not a change");
        assert_eq!(e.active_block.unwrap()["day"], "sun");
        let e = evaluate(&s, tz, utc("2026-01-05T01:00:00Z"));
        assert_eq!(e.since, Some(utc("2026-01-04T22:00:00Z")));
        assert_eq!(e.active_block.as_ref().unwrap()["day"], "mon");
        assert_eq!(e.active_block.unwrap()["from"], "00:00");
        // Gap on Saturday → default.
        let e = evaluate(&s, tz, utc("2026-01-03T12:00:00Z"));
        assert_eq!(e.target.unwrap().temperature, Some(19.0));
        assert!(e.active_block.is_none());
        assert_eq!(e.next_change, Some(utc("2026-01-04T22:00:00Z")));
        // Disabled schedules do nothing.
        let mut d = s.clone();
        d.enabled = false;
        assert_eq!(evaluate(&d, tz, utc("2026-01-04T23:00:00Z")), Eval::default());
        // No default: gaps have no target but still end blocks.
        let s = sched(json!({"mon": [{"from": "06:00", "to": "08:00", "temperature": 21}]}));
        let e = evaluate(&s, tz, utc("2026-01-05T09:00:00Z"));
        assert_eq!(e.target, None);
        assert_eq!(e.since, Some(utc("2026-01-05T08:00:00Z")));
        assert_eq!(e.next_change, Some(utc("2026-01-12T06:00:00Z")));
    }

    #[test]
    fn dst_transitions() {
        let tz: Tz = "Europe/Amsterdam".parse().unwrap();
        // Spring forward 2026-03-29 02:00 CET → 03:00 CEST (a Sunday): 02:30 doesn't exist.
        let s = sched(json!({"sun": [{"from": "02:30", "to": "05:00", "temperature": 22}], "default": {"temperature": 18}}));
        let e = evaluate(&s, tz, utc("2026-03-29T01:30:00Z")); // 03:30 CEST
        assert_eq!(e.target.unwrap().temperature, Some(22.0));
        assert_eq!(e.since, Some(utc("2026-03-29T01:00:00Z")), "moved to the end of the gap (03:00 CEST)");
        assert_eq!(e.next_change, Some(utc("2026-03-29T03:00:00Z")), "05:00 CEST");
        let e = evaluate(&s, tz, utc("2026-03-29T00:59:00Z")); // 01:59 CET
        assert_eq!(e.target.unwrap().temperature, Some(18.0));
        assert_eq!(e.next_change, Some(utc("2026-03-29T01:00:00Z")));
        // Fall back 2026-10-25 03:00 CEST → 02:00 CET: 02:30 happens twice; only the first counts.
        let s = sched(json!({"sun": [{"from": "02:30", "to": "04:00", "temperature": 22}], "default": {"temperature": 18}}));
        let first = evaluate(&s, tz, utc("2026-10-25T00:45:00Z")); // 02:45 CEST
        assert_eq!(first.since, Some(utc("2026-10-25T00:30:00Z")));
        let second = evaluate(&s, tz, utc("2026-10-25T01:15:00Z")); // 02:15 CET (second pass)
        assert_eq!(second.target.unwrap().temperature, Some(22.0));
        assert_eq!(second.since, first.since, "repeated hour does not re-trigger");
        assert_eq!(second.next_change, Some(utc("2026-10-25T03:00:00Z")), "04:00 CET");
        // Midnight-to-midnight local days in a non-UTC zone.
        let s = sched(json!({"mon": [{"from": "07:00", "to": "09:00", "temperature": 21}], "default": {"temperature": 17}}));
        let e = evaluate(&s, tz, utc("2026-01-05T06:30:00Z")); // 07:30 CET Monday
        assert_eq!(e.since, Some(utc("2026-01-05T06:00:00Z")));
    }

    struct Fixture {
        hub: Arc<Hub>,
        _dir: tempfile::TempDir,
    }

    fn fixture() -> Fixture {
        let (s, d) = Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let id = hub.register_entity("demo", Some("trv"), "climate", "TRV", None, None, Some(crate::integrations::demo::virtual_owner("demo")));
        assert_eq!(id, "climate.trv");
        hub.set_state(
            &id,
            "heat",
            serde_json::from_value(json!({"temperature": 20.0, "min_temp": 5, "max_temp": 30, "hvac_modes": ["off", "heat"]})).unwrap(),
            Context::new(),
        );
        Fixture { hub, _dir: d }
    }

    fn temp(h: &Hub) -> f64 {
        h.states.get("climate.trv").unwrap().attr_f64("temperature").unwrap()
    }

    fn drain(s: &ClimateScheduler, rx: &mut tokio::sync::broadcast::Receiver<SharedEvent>, now: DateTime<Utc>) {
        while let Ok(ev) = rx.try_recv() {
            s.handle_event(&ev, now);
        }
    }

    fn data(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[tokio::test]
    async fn applies_blocks_and_handles_overrides() {
        let f = fixture();
        let h = f.hub.clone();
        let s = ClimateScheduler::new(h.clone());
        s.register_services();
        let mut rx = h.bus.subscribe();
        let t0 = utc("2026-01-05T07:00:00Z"); // Monday
        s.set_now(t0);
        let schedule = all_days(json!([{"from": "06:00", "to": "22:00", "temperature": 21}]), json!({"temperature": 17}));
        h.call_service("climate", "set_schedule", Target::default(), data(json!({"entity_id": "climate.trv", "schedule": schedule})), Context::user("u1"))
            .await
            .unwrap();
        assert_eq!(temp(&h), 21.0, "current block applied immediately");
        let a = h.states.get("climate.trv").unwrap().attributes;
        assert_eq!(a["schedule"]["mon"][0]["from"], "06:00");
        assert_eq!(a["schedule_active_block"]["temperature"], 21.0);
        assert_eq!(a["schedule_next_change"], "2026-01-05T22:00:00+00:00");
        assert_eq!(a["schedule_override_until"], Value::Null);
        drain(&s, &mut rx, t0);
        assert!(h.attribute_overlay("climate.trv", OVERLAY).unwrap()["schedule_override_until"].is_null(), "own changes are not overrides");

        // Integration rewrites attributes: overlay survives.
        h.set_state("climate.trv", "heat", serde_json::from_value(json!({"temperature": 21.0, "min_temp": 5, "max_temp": 30})).unwrap(), Context::new());
        assert!(h.states.get("climate.trv").unwrap().attributes.contains_key("schedule"));

        // Manual change → override until the next change point.
        let t1 = utc("2026-01-05T09:00:00Z");
        s.set_now(t1);
        h.call_service("climate", "set_temperature", Target::entities(["climate.trv"]), data(json!({"temperature": 23})), Context::user("u1")).await.unwrap();
        drain(&s, &mut rx, t1);
        assert_eq!(h.states.get("climate.trv").unwrap().attributes["schedule_override_until"], "2026-01-05T22:00:00+00:00");
        s.tick(utc("2026-01-05T12:00:00Z")).await;
        assert_eq!(temp(&h), 23.0, "manual change stays until the next boundary");
        s.tick(utc("2026-01-05T22:00:01Z")).await;
        assert_eq!(temp(&h), 17.0, "next block applied");
        assert!(h.states.get("climate.trv").unwrap().attributes["schedule_override_until"].is_null());
        drain(&s, &mut rx, utc("2026-01-05T22:00:01Z"));

        // Device-side change (knob) after the grace period is an override too.
        let t2 = utc("2026-01-05T23:00:00Z");
        let mut a = h.states.get("climate.trv").unwrap().attributes;
        a.insert("temperature".into(), json!(19.5));
        h.set_state("climate.trv", "heat", a, Context::new());
        drain(&s, &mut rx, t2);
        assert_eq!(h.states.get("climate.trv").unwrap().attributes["schedule_override_until"], "2026-01-06T06:00:00+00:00");

        // Clear: attributes gone, no more applying.
        h.call_service("climate", "clear_schedule", Target::entities(["climate.trv"]), Map::new(), Context::new()).await.unwrap();
        let a = h.states.get("climate.trv").unwrap().attributes;
        assert!(!a.contains_key("schedule") && !a.contains_key("schedule_next_change"));
        assert!(s.schedule("climate.trv").is_none());
        s.tick(utc("2026-01-06T07:00:00Z")).await;
        assert_eq!(temp(&h), 19.5);
    }

    /// Thermostat whose commands fail while `down` (Wi-Fi gone, cloud timeout).
    struct Flaky {
        down: std::sync::atomic::AtomicBool,
        calls: std::sync::atomic::AtomicU32,
    }

    #[async_trait::async_trait]
    impl crate::core::EntityOwner for Flaky {
        fn owner_name(&self) -> String {
            "flaky".into()
        }
        async fn handle_service(&self, hub: Arc<Hub>, call: crate::core::ServiceCall) -> Result<Value> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.down.load(std::sync::atomic::Ordering::SeqCst) {
                bail!("timed out talking to the device");
            }
            for id in &call.entity_ids {
                let st = hub.states.get(id).unwrap();
                let mut a = st.attributes.clone();
                if let Some(t) = call.data.get("temperature") {
                    a.insert("temperature".into(), t.clone());
                }
                hub.set_state(id, &st.state, a, Context::new());
            }
            Ok(Value::Null)
        }
    }

    #[tokio::test]
    async fn failed_sends_retry_and_reconnects_reapply() {
        use std::sync::atomic::Ordering::SeqCst;
        let (st, d) = Storage::temp();
        let h = Hub::new(st, d.path().to_owned()).unwrap();
        let dev = Arc::new(Flaky { down: Default::default(), calls: Default::default() });
        h.register_entity("demo", Some("trv"), "climate", "TRV", None, None, Some(dev.clone()));
        h.set_state(
            "climate.trv",
            "heat",
            serde_json::from_value(json!({"temperature": 20.0, "min_temp": 5, "max_temp": 30, "hvac_modes": ["off", "heat"]})).unwrap(),
            Context::new(),
        );
        let s = ClimateScheduler::new(h.clone());
        s.register_services();
        let mut rx = h.bus.subscribe();
        s.set_now(utc("2026-01-05T06:00:00Z"));
        // 21° until 07:00, then 19°.
        let schedule = all_days(json!([{"from": "00:00", "to": "07:00", "temperature": 21}]), json!({"temperature": 19}));
        h.call_service("climate", "set_schedule", Target::default(), data(json!({"entity_id": "climate.trv", "schedule": schedule})), Context::user("u1"))
            .await
            .unwrap();
        assert_eq!(temp(&h), 21.0);
        drain(&s, &mut rx, utc("2026-01-05T06:00:00Z"));

        // Network trouble across the 07:00 change point.
        dev.down.store(true, SeqCst);
        let before = dev.calls.load(SeqCst);
        s.tick(utc("2026-01-05T07:00:01Z")).await;
        assert_eq!(temp(&h), 21.0);
        s.tick(utc("2026-01-05T07:00:20Z")).await;
        assert_eq!(dev.calls.load(SeqCst), before + 1, "backing off: no retry before 30 s");
        s.tick(utc("2026-01-05T07:00:40Z")).await;
        assert_eq!(dev.calls.load(SeqCst), before + 2, "retried after 30 s");
        dev.down.store(false, SeqCst);
        s.tick(utc("2026-01-05T07:01:00Z")).await;
        assert_eq!(temp(&h), 21.0, "next try waits 1 min");
        s.tick(utc("2026-01-05T07:01:41Z")).await;
        assert_eq!(temp(&h), 19.0, "applied once the device answers");
        drain(&s, &mut rx, utc("2026-01-05T07:01:41Z"));
        assert!(h.states.get("climate.trv").unwrap().attributes["schedule_override_until"].is_null(), "not an override");

        // Power cut at the device: offline, then back with its own default.
        let a = h.states.get("climate.trv").unwrap().attributes;
        h.set_state("climate.trv", "unavailable", a.clone(), Context::new());
        let mut reset = a;
        reset.insert("temperature".into(), json!(22.0));
        h.set_state("climate.trv", "heat", reset, Context::new());
        drain(&s, &mut rx, utc("2026-01-05T08:00:00Z"));
        s.tick(utc("2026-01-05T08:00:00Z")).await;
        assert_eq!(temp(&h), 19.0, "current block re-applied after reconnect");
        assert!(h.states.get("climate.trv").unwrap().attributes["schedule_override_until"].is_null());
    }

    #[tokio::test]
    async fn restart_applies_current_block_unless_overridden() {
        let f = fixture();
        let h = f.hub.clone();
        let s = ClimateScheduler::new(h.clone());
        s.register_services();
        let t0 = utc("2026-01-05T07:00:00Z");
        s.set_now(t0);
        let schedule = all_days(json!([{"from": "06:00", "to": "22:00", "temperature": 21}]), json!({"temperature": 17}));
        s.set_schedule("climate.trv", &schedule, Context::new()).await.unwrap();
        assert_eq!(temp(&h), 21.0);
        drop(s);

        // Hub restarts at 23:00 with the thermostat at 25 → the current (gap) target is applied.
        h.set_state("climate.trv", "heat", serde_json::from_value(json!({"temperature": 25.0, "min_temp": 5, "max_temp": 30})).unwrap(), Context::new());
        let s = ClimateScheduler::new(h.clone());
        s.startup(utc("2026-01-05T23:00:00Z")).await;
        assert_eq!(temp(&h), 17.0);
        assert_eq!(h.states.get("climate.trv").unwrap().attributes["schedule_next_change"], "2026-01-06T06:00:00+00:00");

        // Restart applies the current block even when it was already applied (device drift).
        h.set_state("climate.trv", "heat", serde_json::from_value(json!({"temperature": 24.0})).unwrap(), Context::new());
        let s = ClimateScheduler::new(h.clone());
        s.startup(utc("2026-01-05T23:30:00Z")).await;
        assert_eq!(temp(&h), 17.0);

        // A running manual override survives a restart.
        s.mark_override("climate.trv", utc("2026-01-05T23:40:00Z"));
        h.set_state("climate.trv", "heat", serde_json::from_value(json!({"temperature": 22.0})).unwrap(), Context::new());
        let s = ClimateScheduler::new(h.clone());
        s.startup(utc("2026-01-06T01:00:00Z")).await;
        assert_eq!(temp(&h), 22.0);
        s.tick(utc("2026-01-06T06:00:00Z")).await;
        assert_eq!(temp(&h), 21.0);
    }

    #[tokio::test]
    async fn native_schedules_are_forwarded() {
        let f = fixture();
        let h = f.hub.clone();
        let id = h.register_entity("faketrv", Some("x"), "climate", "Native TRV", None, None, Some(crate::integrations::demo::virtual_owner("faketrv")));
        h.set_state(&id, "heat", serde_json::from_value(json!({"temperature": 20.0, "native_schedule": true})).unwrap(), Context::new());
        let got = Arc::new(Mutex::new(None::<ServiceCall>));
        let g = got.clone();
        h.register_service(
            "faketrv",
            "set_schedule",
            "",
            "",
            json!({}),
            Arc::new(move |_h, call: ServiceCall| {
                let g = g.clone();
                Box::pin(async move {
                    *g.lock() = Some(call);
                    Ok(Value::Null)
                })
            }),
        );
        let s = ClimateScheduler::new(h.clone());
        s.register_services();
        let schedule = json!({"mon": [{"from": "06:00", "to": "08:00", "temperature": 21}]});
        let r = h.call_service("climate", "set_schedule", Target::entities([id.clone()]), data(json!({"schedule": schedule})), Context::new()).await.unwrap();
        assert_eq!(r.response["native"], json!([id]));
        let call = got.lock().clone().unwrap();
        assert_eq!(call.entity_ids, vec![id.clone()]);
        assert_eq!(call.data["schedule"]["mon"][0]["to"], "08:00");
        assert!(s.schedule(&id).is_none(), "hub scheduler not used");
        // Validation still happens before forwarding.
        let bad = json!({"mon": [{"from": "08:00", "to": "06:00", "temperature": 21}]});
        assert!(h.call_service("climate", "set_schedule", Target::entities([id.clone()]), data(json!({"schedule": bad})), Context::new()).await.is_err());
        // Non-climate entities are refused.
        assert!(s.set_schedule("light.x", &json!({}), Context::new()).await.is_err());
    }

    #[tokio::test]
    async fn seeded_schedule_is_loaded() {
        let f = fixture();
        let sc = sched(all_days(json!([{"from": "00:00", "to": "24:00", "temperature": 19}]), Value::Null));
        assert!(seed_schedule(&f.hub, "climate.trv", &sc).unwrap());
        assert!(!seed_schedule(&f.hub, "climate.trv", &sc).unwrap(), "never overwrites");
        let s = ClimateScheduler::new(f.hub.clone());
        s.startup(utc("2026-01-05T12:00:00Z")).await;
        assert_eq!(temp(&f.hub), 19.0);
        assert!(f.hub.states.get("climate.trv").unwrap().attributes["schedule_next_change"].is_null(), "constant schedule has no change point");
    }
}
