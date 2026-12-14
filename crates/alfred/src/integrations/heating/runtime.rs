//! Live control loop: reads sensors, keeps the observer state of the thermal
//! model, learns, replans, and drives boilers / circuits / TRVs / electric
//! emitters. Publishes the `climate.heating_<zone>` entities and the glance
//! status (`GET /api/heating`, `heating.status`).

use super::config::*;
use super::learn::{Learned, ZoneSample};
use super::model::{House, HState, Inputs};
use super::planner::{self, Horizon, Plan, Policy, ZoneLine};
use super::said::Said;
use super::sim::horizon_for;
use crate::i18n::Msg;
use super::tariff;
use crate::core::climate_schedule::{evaluate, Schedule};
use crate::core::{Attributes, Context, Event, Hub, State, Target};
use chrono::{DateTime, Duration, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

mod tanks;
pub use tanks::{dhw_entity, mix_number_step, mix_three_point, BufferLive, DhwLive, DhwMode, BUFFER_ENTITY, STARTS_ENTITY};

pub const K_CONFIG: &str = "heating/config";
pub const K_LEARN: &str = "heating/learn";
pub const K_STATE: &str = "heating/state";
pub const K_SCHEDULE: &str = "heating/schedule/";

/// Context id prefix of every command the heating controller sends.
pub const CTX_PREFIX: &str = "heating:";

/// Bus event (forwarded to WebSocket subscribers) carrying the full status.
pub const EVENT_HEATING_UPDATED: &str = "heating_updated";

/// User-facing system mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Home,
    Away,
    Vacation,
    Off,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "home" | "auto" | "comfort" | "none" => Mode::Home,
            "away" | "eco" => Mode::Away,
            "vacation" | "holiday" => Mode::Vacation,
            "off" => Mode::Off,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Home => "home",
            Mode::Away => "away",
            Mode::Vacation => "vacation",
            Mode::Off => "off",
        }
    }
}

/// Persisted user state (`heating/state`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Persist {
    pub mode: Mode,
    pub mode_until: Option<DateTime<Utc>>,
    /// Boost end per zone.
    pub boost: BTreeMap<String, DateTime<Utc>>,
    /// Manual target per zone until a time (knob / set_temperature).
    pub overrides: BTreeMap<String, (f64, DateTime<Utc>)>,
    /// Zones switched off by the user.
    pub zones_off: Vec<String>,
    /// "It feels like X" correction per zone (added to the operative estimate).
    pub felt_offset: BTreeMap<String, f64>,
    /// Disabled smart automations (ids from `GET /api/heating/automations`).
    pub disabled: Vec<String>,
    /// Zones paused by `heating.pause_zone` (e.g. a user automation on a window contact)
    /// until `heating.resume_zone`.
    pub paused: Vec<String>,
    /// Hot-water operation mode per cylinder (default eco).
    pub dhw_mode: BTreeMap<String, DhwMode>,
    /// "Hot water now" until.
    pub dhw_boost: BTreeMap<String, DateTime<Utc>>,
    /// Coil cylinder target set through `water_heater.set_temperature`.
    pub dhw_target: BTreeMap<String, f64>,
    /// Last completed legionella cycle per cylinder.
    pub legionella_done: BTreeMap<String, DateTime<Utc>>,
}

/// One zone's live readings.
#[derive(Debug, Clone, Default)]
pub struct ZoneLive {
    pub air: Option<f64>,
    pub operative: Option<f64>,
    pub floor: Option<f64>,
    pub humidity: Option<f64>,
    pub sensor_failed: bool,
    pub window_open: bool,
    /// Why the zone counts as open: automation | contact | trv | drop.
    pub window_reason: Option<&'static str>,
    window_contact_since: Option<DateTime<Utc>>,
    window_hold_until: Option<DateTime<Utc>>,
    pub door_open: bool,
    pub door_closed_at: Option<DateTime<Utc>>,
    pulse_hold_until: Option<DateTime<Utc>>,
    recent_air: VecDeque<(DateTime<Utc>, f64)>,
    pub power_w: f64,
    pub power_measured: bool,
    pub heating: bool,
    pub reason: Said,
}

/// Today's energy totals (reset at local midnight).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Today {
    pub date: String,
    pub kwh: f64,
    pub cost: f64,
    pub baseline_cost: f64,
    pub zone_kwh: BTreeMap<String, f64>,
    pub zone_cost: BTreeMap<String, f64>,
    pub emitter_kwh: BTreeMap<String, f64>,
    /// Burner / compressor starts per source.
    pub starts: BTreeMap<String, u32>,
    pub dhw_kwh: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Default)]
struct SourceLive {
    on_since: Option<DateTime<Utc>>,
    off_since: Option<DateTime<Utc>>,
    stages: u32,
    pump_until: Option<DateTime<Utc>>,
    watchdog_until: Option<DateTime<Utc>>,
    power_w: f64,
    power_measured: bool,
    modulation: Option<f64>,
    flow_temp: Option<f64>,
}

#[derive(Debug, Clone)]
struct Sent {
    value: String,
    at: DateTime<Utc>,
}

#[derive(Default)]
struct LearnAcc {
    start: Option<DateTime<Utc>>,
    air0: Vec<Option<f64>>,
    u_dt: Vec<f64>,
    door_dt: Vec<f64>,
    dt_h: f64,
}

#[derive(Default)]
pub struct Live {
    pub persist: Persist,
    pub plan: Option<Plan>,
    pub plan_at: Option<DateTime<Utc>>,
    pub need_replan: bool,
    pub house: Option<House>,
    pub st: Option<HState>,
    pub zones: Vec<ZoneLive>,
    pub u: Vec<f64>,
    pub setpoints: Vec<Option<f64>>,
    last_tick: Option<DateTime<Utc>>,
    sources: Vec<SourceLive>,
    sent: HashMap<String, Sent>,
    feed: HashMap<String, (f64, DateTime<Utc>, f64)>,
    learn: LearnAcc,
    pub today: Today,
    /// Started plan decisions last posted to the moves log (skip identical reposts).
    posted: Vec<crate::moves::Move>,
    /// 30-min history per zone: (time, operative, heating fraction).
    pub history: BTreeMap<String, VecDeque<HistPoint>>,
    hist_acc: BTreeMap<String, (f64, f64)>,
    last_learn_save: Option<DateTime<Utc>>,
    away_since: Option<DateTime<Utc>>,
    exercised: Option<String>,
    battery_warned: HashMap<String, String>,
    pub price_now: f64,
    pub prices: Vec<f64>,
    pub outdoor: Option<f64>,
    /// Total heating draw now (W): every source's input power + direct electric emitters.
    pub total_w: f64,
    pub total_measured: bool,
    last_digest: String,
    pub dhw: Vec<DhwLive>,
    pub buffer: BufferLive,
    /// Model inputs applied since the last tick (observer).
    inputs: Inputs,
}

pub struct Runtime {
    pub hub: Arc<Hub>,
    pub cfg: RwLock<HouseConfig>,
    pub learned: Mutex<Learned>,
    pub live: Mutex<Live>,
    pub wake: tokio::sync::Notify,
    /// Serialises ticks.
    tick_lock: tokio::sync::Mutex<()>,
}

/// 30-min history point: (time, felt temperature, heating fraction).
pub type HistPoint = (DateTime<Utc>, Option<f64>, f64);

/// Start of the planning step containing `now` (plans align to the clock: 09:00, 09:30…).
pub fn step_start(now: DateTime<Utc>, step_h: f64) -> DateTime<Utc> {
    let step = ((step_h * 3600.0) as i64).max(60);
    let secs = now.timestamp();
    DateTime::from_timestamp(secs - secs.rem_euclid(step), 0).unwrap_or(now)
}

/// Most a hot-water cylinder coil draws from a boiler (kW).
const COIL_MAX_KW: f64 = 15.0;

pub fn zone_entity(z: &str) -> String {
    format!("climate.heating_{z}")
}

pub(crate) fn num(hub: &Hub, id: &str) -> Option<f64> {
    // Read in place: no copy of the state per number.
    hub.states.with(id, |s| if s.is_unavailable() { None } else { s.as_f64() }).flatten().filter(|v| v.is_finite())
}

fn attr_f64(s: &State, k: &str) -> Option<f64> {
    s.attributes.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).filter(|v: &f64| v.is_finite())
}

fn is_on(hub: &Hub, id: &str) -> Option<bool> {
    let s = hub.states.get(id).filter(|s| !s.is_unavailable())?;
    Some(matches!(s.state.as_str(), "on" | "open" | "true" | "home" | "heat" | "heating" | "detected"))
}

/// Minimum seconds between repeats of a command the device has not applied.
pub const RESEND_MISMATCH_S: i64 = 60;

/// Whether a command identical to the last one sent `ago_s` seconds earlier
/// must be repeated: always after `force_after_s`; sooner (but not more often
/// than every [`RESEND_MISMATCH_S`]) when the device's state is known to differ.
pub fn should_resend(ago_s: i64, force_after_s: i64, in_sync: Option<bool>) -> bool {
    ago_s >= force_after_s || (in_sync == Some(false) && ago_s >= RESEND_MISMATCH_S)
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Corrected air reading of one sensor (`raw − offset − bias_gain·x`).
pub fn correct_sensor(s: &SensorCfg, learned: &Learned, raw: f64, x: f64) -> f64 {
    let l = learned.sensor(&s.entity_id).filter(|l| l.confidence >= 0.5);
    let offset = s.offset.or(l.and_then(|l| l.offset)).unwrap_or(s.role.default_offset());
    let gain = s.bias_gain.or(l.and_then(|l| l.bias_gain)).unwrap_or(s.role.default_bias_gain());
    raw - offset - gain * x
}

/// Weighted zone air from its sensors. `min_guard` sensors cap the estimate:
/// a cold corner (guard + 0.5) wins over a warm average.
pub fn zone_air(sensors: &[(SensorCfg, f64)], learned: &Learned, x: f64) -> Option<f64> {
    let (mut sum, mut w) = (0.0, 0.0);
    let mut guard: Option<f64> = None;
    for (s, raw) in sensors {
        if s.role == SensorRole::FloorSurface {
            continue;
        }
        let c = correct_sensor(s, learned, *raw, x);
        if s.min_guard {
            guard = Some(guard.map_or(c, |g: f64| g.min(c)));
            continue;
        }
        let wt = s.weight.unwrap_or(s.role.default_weight());
        sum += wt * c;
        w += wt;
    }
    let avg = if w > 0.0 { Some(sum / w) } else { guard };
    match (avg, guard) {
        (Some(a), Some(g)) => Some(a.min(g + 0.5)),
        (a, _) => a,
    }
}

/// External room-temperature input exposed next to a TRV (Zigbee2MQTT naming).
#[derive(Debug, Clone, PartialEq)]
pub enum FeedTarget {
    /// Danfoss Ally / Popp / Hive: `external_measured_room_sensor` (°C ×100).
    Danfoss(String),
    /// Sonoff TRVZB `external_temperature_input`, Aqara E1 `external_temperature`, generic.
    External(String),
    /// Tuya / Moes / Bosch / Aqara `local_temperature_calibration` / `temperature_calibration`.
    Calibration(String),
}

/// Find the feed entity of a TRV among its device's entities.
pub fn find_feed(trv: &str, siblings: &[String]) -> Option<FeedTarget> {
    let obj = |e: &str| e.split_once('.').map(|(_, o)| o.to_owned()).unwrap_or_default();
    let numbers: Vec<&String> = siblings.iter().filter(|e| e.starts_with("number.") && *e != trv).collect();
    if let Some(e) = numbers.iter().find(|e| obj(e).ends_with("external_measured_room_sensor")) {
        return Some(FeedTarget::Danfoss((*e).clone()));
    }
    if let Some(e) = numbers.iter().find(|e| obj(e).ends_with("external_temperature_input") || obj(e).ends_with("external_temperature") || obj(e).ends_with("external_sensor_temperature")) {
        return Some(FeedTarget::External((*e).clone()));
    }
    if let Some(e) = numbers.iter().find(|e| obj(e).ends_with("local_temperature_calibration") || obj(e).ends_with("temperature_calibration")) {
        return Some(FeedTarget::Calibration((*e).clone()));
    }
    None
}

/// Value to write to a feed target. `trv_local`: the TRV's own reading,
/// `cur_cal`: current calibration value.
pub fn feed_value(t: &FeedTarget, room: f64, trv_local: Option<f64>, cur_cal: f64) -> Option<f64> {
    match t {
        FeedTarget::Danfoss(_) => Some((room * 100.0).round()),
        FeedTarget::External(_) => Some(r1(room)),
        FeedTarget::Calibration(_) => {
            // TRV shows local + cal; we want it to show the room.
            let raw = trv_local? - cur_cal;
            Some(((room - raw) * 2.0).round() / 2.0).map(|v| v.clamp(-9.0, 9.0))
        }
    }
}

/// Setpoint compensation for a TRV without an external input: push the TRV
/// target so its (warm) local sensor ends where the room sensor is right.
pub fn compensate(sp: f64, room: f64, trv_local: Option<f64>, integral: &mut f64, dt_h: f64) -> f64 {
    let bias = trv_local.map(|l| l - room).unwrap_or(0.0).clamp(-1.0, 4.0);
    let err = sp - room;
    *integral = (*integral + err * dt_h).clamp(-2.0, 2.0);
    (sp + bias + 0.3 * err + 0.2 * *integral).clamp(sp - 1.0, sp + 4.0)
}

fn parse_t(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc))
}

/// The plan's decisions that have started, as smart moves (domain "heating"). The plan that first shows
/// a block running priced all of it; the moves log keeps that saving when later plans see it cut at now.
/// Source run-time summaries are not decisions and are skipped.
pub fn started_moves(decisions: &[planner::Decision], sources: &[String], money: &str, now: DateTime<Utc>) -> Vec<crate::moves::Move> {
    decisions
        .iter()
        .filter(|d| !sources.contains(&d.subject))
        .filter_map(|d| {
            let (from, to) = (parse_t(&d.from)?, parse_t(&d.to)?);
            (from <= now).then(|| crate::moves::Move {
                domain: "heating".into(),
                subject: d.subject.clone(),
                from,
                to,
                text: d.text.clone(),
                saved: if d.saved > 0.0 { vec![crate::moves::Amount::money(d.saved, money)] } else { vec![] },
                // the decision's `{text: key, params}` as a move text `{key, params}`
                i18n: d.i18n.get("text").and_then(Value::as_str).map(|k| json!({ "key": k, "params": d.i18n.get("params").cloned().unwrap_or_else(|| json!({})) })),
            })
        })
        .collect()
}

/// Weather-curve flow temperature.
pub fn flow_temp(src: &SourceCfg, outdoor: f64, target: f64) -> f64 {
    let c = src.curve();
    (c.offset + c.slope * (target - outdoor)).clamp(src.flow_min, src.flow_max)
}

impl Runtime {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        let mut cfg: HouseConfig = hub.storage.get(K_CONFIG).ok().flatten().unwrap_or_default();
        cfg.sanitize();
        let learned: Learned = hub.storage.get(K_LEARN).ok().flatten().unwrap_or_default();
        let persist: Persist = hub.storage.get(K_STATE).ok().flatten().unwrap_or_default();
        let live = Live { persist, need_replan: true, ..Default::default() };
        Arc::new(Self { hub, cfg: RwLock::new(cfg), learned: Mutex::new(learned), live: Mutex::new(live), wake: tokio::sync::Notify::new(), tick_lock: tokio::sync::Mutex::new(()) })
    }

    pub fn tz(&self) -> Tz {
        self.hub.core_config().tz()
    }

    pub fn config(&self) -> HouseConfig {
        self.cfg.read().clone()
    }

    /// Validate, store and apply a new configuration.
    pub fn set_config(&self, mut c: HouseConfig) -> anyhow::Result<()> {
        c.normalize()?;
        self.hub.storage.set(K_CONFIG, &c)?;
        *self.cfg.write() = c;
        let mut l = self.live.lock();
        l.need_replan = true;
        l.house = None;
        l.st = None;
        l.zones.clear();
        l.plan = None;
        drop(l);
        self.wake.notify_one();
        Ok(())
    }

    /// Post the current plan's decisions that have started to the smart-moves log (`crate::moves`).
    fn record_started(&self, cfg: &HouseConfig, now: DateTime<Utc>) {
        let moves = {
            let mut l = self.live.lock();
            if l.persist.disabled.iter().any(|d| d == "house_planner") {
                return;
            }
            let Some(plan) = l.plan.as_ref() else { return };
            let sources: Vec<String> = cfg.sources.iter().map(|s| s.name.clone()).collect();
            let money = cfg.tariff.unit.replace("/kWh", "");
            let moves = started_moves(&plan.decisions, &sources, &money, now);
            if moves == l.posted {
                return;
            }
            l.posted = moves.clone();
            moves
        };
        if let Err(e) = crate::moves::record_all(&self.hub, &moves, now) {
            tracing::warn!("heating: logging moves: {e:#}");
        }
    }

    pub fn save_persist(&self) {
        let p = self.live.lock().persist.clone();
        let _ = self.hub.storage.set(K_STATE, &p);
    }

    pub fn save_learned(&self) {
        let l = self.learned.lock().clone();
        let _ = self.hub.storage.set(K_LEARN, &l);
    }

    pub fn schedule(&self, zone: &str) -> Option<Schedule> {
        if let Ok(Some(v)) = self.hub.storage.get::<Value>(&format!("{K_SCHEDULE}{zone}")) {
            if let Ok(s) = Schedule::parse(&v) {
                return Some(s);
            }
        }
        let cfg = self.cfg.read();
        let z = cfg.zone(zone)?;
        Schedule::parse(&schedule_template(z.template.as_deref()?, z.ideal, z.eco)?).ok()
    }

    pub fn mode(&self) -> Mode {
        self.live.lock().persist.mode
    }

    /// Mode after presence (auto-away) and expiry.
    pub fn effective_mode(&self) -> Mode {
        let l = self.live.lock();
        let m = l.persist.mode;
        if m == Mode::Home && l.away_since.is_some_and(|t| Utc::now() - t >= Duration::minutes(self.cfg.read().away_delay_min as i64)) && !l.persist.disabled.iter().any(|d| d == "auto_away") {
            return Mode::Away;
        }
        m
    }

    fn sibling_entities(&self, entity: &str) -> Vec<String> {
        self.hub.registry.entity(entity).and_then(|e| e.device_id).map(|d| self.hub.registry.entities_of_device(&d)).unwrap_or_default()
    }

    // ------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------

    fn ctx(&self) -> Context {
        let mut c = Context::new();
        c.id = format!("{CTX_PREFIX}{}", c.id);
        c
    }

    /// Send a command unless the same value was sent recently and the
    /// device already reflects it. `in_sync` is whether the device's current
    /// state already equals `value` (`None`: unknown / unavailable).
    ///
    /// The dedupe only holds while the device agrees: after a power blip or a
    /// lost command (device state differs from what was sent) the command is
    /// repeated, at most every [`RESEND_MISMATCH_S`] so a device that never
    /// applies it is not spammed.
    #[allow(clippy::too_many_arguments)]
    async fn send(&self, key: &str, value: String, domain: &str, service: &str, entity: &str, data: Value, force_after_s: i64, in_sync: Option<bool>) {
        let now = Utc::now();
        {
            let l = self.live.lock();
            if let Some(s) = l.sent.get(key) {
                if s.value == value && !should_resend((now - s.at).num_seconds(), force_after_s, in_sync) {
                    return;
                }
            }
        }
        let data = data.as_object().cloned().unwrap_or_default();
        match self.hub.call_service(domain, service, Target::entities([entity]), data, self.ctx()).await {
            Ok(_) => {
                self.live.lock().sent.insert(key.to_owned(), Sent { value, at: now });
            }
            Err(e) => tracing::warn!("heating: {domain}.{service} on {entity}: {e:#}"),
        }
    }

    async fn switch(&self, entity: &str, on: bool) {
        let domain = entity.split('.').next().unwrap_or("switch");
        if is_on(&self.hub, entity) == Some(on) && self.live.lock().sent.get(entity).is_some_and(|s| s.value == on.to_string()) {
            return;
        }
        match domain {
            "climate" => {
                let mode = if on { "heat" } else { "off" };
                self.send(entity, on.to_string(), "climate", "set_hvac_mode", entity, json!({"hvac_mode": mode}), 600, is_on(&self.hub, entity).map(|c| c == on)).await;
            }
            "select" | "input_select" => {}
            _ => {
                let (on_s, off_s) = crate::core::services::on_off_services(domain).unwrap_or(("turn_on", "turn_off"));
                let svc_domain = if crate::core::services::on_off_services(domain).is_some() { domain } else { "homeassistant" };
                self.send(entity, on.to_string(), svc_domain, if on { on_s } else { off_s }, entity, json!({}), 600, is_on(&self.hub, entity).map(|c| c == on)).await;
            }
        }
    }

    async fn set_number(&self, entity: &str, v: f64, force_after_s: i64) {
        let domain = entity.split('.').next().unwrap_or("number");
        let (svc_domain, svc, data) = match domain {
            "climate" => ("climate", "set_temperature", json!({"temperature": v})),
            "input_number" => ("input_number", "set_value", json!({"value": v})),
            _ => ("number", "set_value", json!({"value": v})),
        };
        let cur = num(&self.hub, entity).or_else(|| self.hub.states.get(entity).and_then(|s| attr_f64(&s, "temperature")));
        if cur.is_some_and(|c| (c - v).abs() < 0.05) && self.live.lock().sent.get(entity).is_some_and(|s| s.value == format!("{v:.2}")) {
            return;
        }
        self.send(entity, format!("{v:.2}"), svc_domain, svc, entity, data, force_after_s, cur.map(|c| (c - v).abs() < 0.05)).await;
    }

    // ------------------------------------------------------------------
    // The tick
    // ------------------------------------------------------------------

    /// Run until shutdown: tick every minute and on relevant state changes.
    pub async fn run(self: Arc<Self>) {
        let mut rx = self.hub.bus.subscribe();
        let mut shutdown = self.hub.shutdown_signal();
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut watched = self.config().referenced_entities();
        let mut last_event_tick = std::time::Instant::now();
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                _ = self.wake.notified() => { watched = self.config().referenced_entities(); }
                ev = crate::core::bus::recv(&mut rx) => {
                    let Some(ev) = ev else { return };
                    if !self.relevant(&ev, &watched) || last_event_tick.elapsed() < std::time::Duration::from_secs(5) {
                        continue;
                    }
                }
                _ = shutdown.wait_for(|v| *v) => { break }
            }
            last_event_tick = std::time::Instant::now();
            self.tick(Utc::now()).await;
        }
        self.save_learned();
        // Heat sources are switched off by main's shutdown sequence
        // (`release_heat`), before integrations unload: doing it here would race
        // the unload that aborts this task and the links that carry the command.
    }

    /// Heat-producing on/off outputs (boiler relays and stages, relay heaters,
    /// hot-water elements, buffer charging) that heating itself last switched
    /// on, plus a stage select it left above 0. Climate entities are left
    /// alone (they keep regulating on their own thermostat).
    pub fn commanded_heat(&self) -> (Vec<String>, Option<String>) {
        let cfg = self.config();
        let mut ents: Vec<&str> = vec![];
        let mut selects: Vec<&str> = vec![];
        for s in &cfg.sources {
            ents.extend(s.entity_id.as_deref());
            ents.extend(s.stage_entities.iter().map(String::as_str));
            selects.extend(s.stage_select.as_deref());
        }
        for z in &cfg.zones {
            ents.extend(z.emitters.iter().filter_map(|e| e.entity_id.as_deref()));
        }
        for d in &cfg.dhw {
            match (&d.element, d.control) {
                (Some(e), _) => ents.push(&e.entity_id),
                (None, DhwControl::Switch) => ents.extend(d.entity_id.as_deref()),
                _ => {}
            }
        }
        if let Some(b) = &cfg.buffer {
            ents.extend(b.charge_entity.as_deref());
        }
        let l = self.live.lock();
        let mut out: Vec<String> = ents.into_iter().filter(|e| !e.starts_with("climate.") && l.sent.get(*e).is_some_and(|s| s.value == "true")).map(str::to_owned).collect();
        out.sort();
        out.dedup();
        let sel = selects.into_iter().find(|e| l.sent.get(*e).is_some_and(|s| s.value != "0")).map(str::to_owned);
        (out, sel)
    }

    /// Graceful shutdown: switch off the heat sources heating commanded on
    /// (see [`Self::commanded_heat`]). A crash or power loss can't do this:
    /// device-side auto-off timers cover that (docs/heating.md).
    pub async fn release_heat(&self) {
        let (ents, sel) = self.commanded_heat();
        for e in ents {
            let domain = e.split('.').next().unwrap_or("switch");
            let (svc_domain, svc) = match crate::core::services::on_off_services(domain) {
                Some((_, off)) => (domain, off),
                None => ("homeassistant", "turn_off"),
            };
            match self.hub.call_service(svc_domain, svc, Target::entities([e.as_str()]), Map::new(), self.ctx()).await {
                Ok(_) => {
                    tracing::info!("heating: shutdown, switched off {e}");
                    self.live.lock().sent.insert(e, Sent { value: "false".into(), at: Utc::now() });
                }
                Err(err) => tracing::warn!("heating: shutdown, could not switch off {e}: {err:#}"),
            }
        }
        if let Some(sel) = sel {
            let domain = sel.split('.').next().unwrap_or("select").to_owned();
            let mut data = Map::new();
            data.insert("option".into(), json!("0"));
            if let Err(err) = self.hub.call_service(&domain, "select_option", Target::entities([sel.as_str()]), data, self.ctx()).await {
                tracing::warn!("heating: shutdown, could not set {sel} to 0: {err:#}");
            }
        }
    }

    fn relevant(&self, ev: &Event, watched: &HashSet<String>) -> bool {
        if ev.event_type != crate::core::EVENT_STATE_CHANGED || ev.context.id.starts_with(CTX_PREFIX) {
            return false;
        }
        let Some(id) = ev.data.get("entity_id").and_then(Value::as_str) else { return false };
        if !watched.contains(id) {
            return false;
        }
        // Windows, doors and presence react immediately; temperatures wait for the minute tick.
        id.starts_with("binary_sensor.") || id.starts_with("person.") || id.starts_with("device_tracker.")
    }

    /// One control step at `now`.
    pub async fn tick(&self, now: DateTime<Utc>) {
        let _g = self.tick_lock.lock().await;
        let cfg = self.config();
        if !cfg.is_configured() {
            self.publish(&cfg, now);
            return;
        }
        let tz = self.tz();
        let learned = self.learned.lock().clone();
        self.ensure_model(&cfg, &learned);
        let dt_h = {
            let l = self.live.lock();
            l.last_tick.map(|t| ((now - t).num_seconds() as f64 / 3600.0).clamp(0.0, 0.5)).unwrap_or(0.0)
        };
        let outdoor = cfg.outdoor_sensor.as_deref().and_then(|e| num(&self.hub, e).or_else(|| self.hub.states.get(e).and_then(|s| attr_f64(&s, "temperature"))));
        self.read_zones(&cfg, &learned, now, dt_h);
        self.read_tanks(&cfg, now, dt_h);
        self.presence(&cfg, now);
        let mode = self.effective_mode();

        // Prices.
        let step_h = (cfg.step_min / 60.0).clamp(0.25, 2.0);
        let steps = (cfg.horizon_h / step_h).round().max(1.0) as usize;
        let price_entity = cfg.tariff.entity_id.as_deref().and_then(|e| self.hub.states.get(e));
        let prices = tariff::forecast(&cfg.tariff, tz, step_start(now, step_h), step_h, steps, price_entity.as_ref());
        let out_t = outdoor.unwrap_or(5.0);

        // Horizon with live overrides.
        let mut hz = self.horizon(&cfg, &learned, tz, now, step_h, &prices, out_t, mode);

        // Replan when due.
        let due = {
            let l = self.live.lock();
            l.need_replan || l.plan_at.is_none_or(|t| now - t >= Duration::minutes(cfg.replan_min.max(1.0) as i64))
        };
        if due {
            let (house, st, warm) = {
                let l = self.live.lock();
                (l.house.clone(), l.st.clone(), l.plan.as_ref().and_then(|p| planner::shift_slots(p, &hz)))
            };
            if let (Some(h), Some(s)) = (house, st) {
                // Hot water first: its load and boiler priority shape the space-heating plan.
                let (cyls, dhw_plans) = self.plan_dhw(&cfg, &learned, &mut hz, tz, mode, now);
                // The optimiser is CPU-bound (seconds on a Pi 2): keep it off the async workers.
                let hz_plan = hz.clone();
                match tokio::task::spawn_blocking(move || planner::plan(&h, &s, &hz_plan, warm, tz, now)).await {
                    Ok(mut p) => {
                        for (c, d) in cyls.iter().zip(&dhw_plans) {
                            p.decisions.extend(super::dhw::describe(c, d, &hz, tz, &cfg.tariff.unit));
                        }
                        p.decisions.sort_by(|a, b| a.from.cmp(&b.from));
                        p.dhw = dhw_plans;
                        let mut l = self.live.lock();
                        l.plan = Some(p);
                        l.plan_at = Some(now);
                        l.need_replan = false;
                    }
                    // keep the previous plan; the next tick retries
                    Err(e) => tracing::error!("heating: planner failed: {e}"),
                }
            }
        }

        self.record_started(&cfg, now);

        // Decide inputs at step 0.
        self.dhw_decide(&cfg, now, mode);
        let inputs = self.tank_inputs(&cfg, &hz);
        let (u, setpoints, flow) = {
            let mut l = self.live.lock();
            let (Some(house), Some(mut st)) = (l.house.clone(), l.st.clone()) else { return };
            let (vars, slots) = l.plan.as_ref().map(|p| (p.vars.clone(), planner::shift_slots(p, &hz).unwrap_or_default())).unwrap_or_default();
            // House planner off: plain thermostats on the comfort band, no cost optimisation.
            let policy = if l.persist.disabled.iter().any(|d| d == "house_planner") { Policy::Baseline } else { Policy::Planned };
            let mut u = planner::request(&house, &mut st, &hz, 0, &vars, &slots, policy);
            let setpoints: Vec<Option<f64>> = house.emitters.iter().map(|e| e.thermostatic.then(|| planner::trv_setpoint(&house, &hz, e.zone, 0, policy))).collect();
            // Real TRVs report their own demand.
            for (i, e) in house.emitters.iter().enumerate() {
                if e.thermostatic {
                    if let Some(real) = self.trv_demand(&cfg, &e.id) {
                        u[i] = if real { 1.0 } else { 0.0 };
                    }
                }
            }
            let door: Vec<f64> = l.zones.iter().map(|z| if z.door_open { 1.0 } else { 0.0 }).collect();
            let mut tmp = st.clone();
            let flow = house.advance_with(&mut tmp, &u, &inputs, out_t, &door, 1.0 / 60.0);
            // Observer: advance the charge states over the elapsed time with the previous inputs.
            if dt_h > 0.0 && l.u.len() == u.len() {
                let prev = l.u.clone();
                let mut obs = st.clone();
                house.advance_with(&mut obs, &prev, &l.inputs, out_t, &door, dt_h);
                st.x = obs.x;
                if l.buffer.t_avg.is_none() {
                    st.buffer_t = obs.buffer_t;
                }
                for (zi, z) in l.zones.iter().enumerate() {
                    if z.air.is_none() {
                        st.air[zi] = obs.air[zi];
                    }
                }
            }
            l.st = Some(st);
            l.u = u.clone();
            l.inputs = inputs.clone();
            l.setpoints = setpoints.clone();
            l.prices = prices.clone();
            l.price_now = prices.first().copied().unwrap_or(cfg.tariff.price);
            l.outdoor = outdoor;
            (u, setpoints, flow)
        };

        self.learn(&cfg, now, dt_h, &u, out_t);
        self.execute(&cfg, now, &u, &setpoints, &flow, out_t, mode, &hz).await;
        self.execute_tanks(&cfg, now, &u, out_t).await;
        self.account(&cfg, now, dt_h, tz);
        self.maintenance(&cfg, now, tz).await;
        self.live.lock().last_tick = Some(now);
        self.publish(&cfg, now);
        self.notify_changed();
    }

    /// Fire `heating_updated` (payload = `GET /api/heating`) when the plan or a
    /// zone's visible state changed, so clients need not poll.
    pub fn notify_changed(&self) {
        let st = self.status();
        let digest = {
            let zones: Vec<String> = st["zones"].as_array().map(|z| z.iter().map(|z| format!("{}|{}|{}|{}|{}|{}", z["id"], z["state"], z["operative"], z["target"], z["power_w"], z["window_open"])).collect()).unwrap_or_default();
            let src: Vec<String> = st["sources"].as_array().map(|s| s.iter().map(|s| format!("{}|{}|{}", s["on"], s["stages_on"], s["power_w"])).collect()).unwrap_or_default();
            let dhw: Vec<String> = st["dhw"].as_array().map(|d| d.iter().map(|d| format!("{}|{}|{}", d["state"], d["temperature"], d["mode"])).collect()).unwrap_or_default();
            format!("{}#{}#{}#{}#{}#{}#{}", st["mode"], st["effective_mode"], st["headline"], zones.join(","), src.join(","), dhw.join(","), st["buffer"]["charge_pct"])
        };
        {
            let mut l = self.live.lock();
            if l.last_digest == digest {
                return;
            }
            l.last_digest = digest;
        }
        self.hub.bus.fire(Event::new(EVENT_HEATING_UPDATED, st, self.ctx()));
    }

    fn ensure_model(&self, cfg: &HouseConfig, learned: &Learned) {
        let mut l = self.live.lock();
        if l.house.is_none() || l.need_replan {
            let h = House::from_config(cfg, learned);
            let st = match l.st.take() {
                Some(s) if s.air.len() == h.zones.len() && s.x.len() == h.emitters.len() => s,
                _ => h.initial_state(20.0),
            };
            l.st = Some(st);
            l.house = Some(h);
        }
        if l.zones.len() != cfg.zones.len() {
            l.zones = vec![ZoneLive::default(); cfg.zones.len()];
        }
        if l.sources.len() != cfg.sources.len() {
            l.sources = vec![SourceLive::default(); cfg.sources.len()];
        }
        if l.dhw.len() != cfg.dhw.len() {
            l.dhw = vec![DhwLive::default(); cfg.dhw.len()];
        }
    }

    /// TRV-reported heating demand (`hvac_action`, `pi_heating_demand`, `valve_position`).
    fn trv_demand(&self, cfg: &HouseConfig, emitter: &str) -> Option<bool> {
        let e = cfg.zones.iter().flat_map(|z| z.emitters.iter()).find(|e| e.id == emitter)?;
        let id = e.entity_id.as_deref()?;
        if !id.starts_with("climate.") {
            return None;
        }
        let s = self.hub.states.get(id).filter(|s| !s.is_unavailable())?;
        if let Some(a) = s.attributes.get("hvac_action").and_then(Value::as_str) {
            return Some(a == "heating");
        }
        for k in ["pi_heating_demand", "valve_position", "position"] {
            if let Some(v) = attr_f64(&s, k) {
                return Some(v > 5.0);
            }
        }
        None
    }

    fn read_zones(&self, cfg: &HouseConfig, learned: &Learned, now: DateTime<Utc>, _dt_h: f64) {
        let mut l = self.live.lock();
        let (house, st) = (l.house.clone(), l.st.clone());
        let (Some(house), Some(mut st)) = (house, st) else { return };
        let felt = l.persist.felt_offset.clone();
        let windows_on = !l.persist.disabled.iter().any(|d| d == "window_detection");
        let paused = l.persist.paused.clone();
        // Air history kept per zone (≥ 10 min, for door-pulse detection) and the
        // window the temperature-drop peak is taken over.
        let keep_air = Duration::minutes(cfg.window_drop_min.max(10.0) as i64);
        let drop_window = Duration::minutes(cfg.window_drop_min as i64);
        for (zi, z) in cfg.zones.iter().enumerate() {
            let xz = house.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi && e.thermostatic).map(|(i, _)| st.x[i]).fold(0.0, f64::max);
            let readings: Vec<(SensorCfg, f64)> = z.sensors.iter().filter_map(|s| num(&self.hub, &s.entity_id).map(|v| (s.clone(), v))).collect();
            let mut air = zone_air(&readings, learned, xz);
            if air.is_none() {
                // Fall back to the emitters' own sensors.
                let v: Vec<f64> = z.emitters.iter().filter_map(|e| e.entity_id.as_deref()).filter_map(|id| self.hub.states.get(id)).filter(|s| !s.is_unavailable()).filter_map(|s| attr_f64(&s, "current_temperature")).collect();
                if !v.is_empty() {
                    air = Some(v.iter().sum::<f64>() / v.len() as f64 - 0.5);
                }
            }
            let floor = z.sensors.iter().find(|s| s.role == SensorRole::FloorSurface).and_then(|s| num(&self.hub, &s.entity_id));
            let zl = &mut l.zones[zi];
            zl.sensor_failed = air.is_none() && !z.sensors.is_empty();
            if let Some(a) = air {
                st.air[zi] = a;
            }
            zl.air = air;
            zl.floor = floor.or_else(|| house.floor_surface(&st, zi));
            zl.operative = air.map(|_| house.operative(&st, zi) + felt.get(&z.id).copied().unwrap_or(0.0));
            zl.humidity = z.humidity_sensor.as_deref().and_then(|h| num(&self.hub, h));
            // Window: contacts (with delay), device flag, temperature drop.
            let contact = z.windows.iter().any(|w| is_on(&self.hub, w) == Some(true));
            if contact {
                zl.window_contact_since.get_or_insert(now);
            } else {
                zl.window_contact_since = None;
            }
            let contact_open = zl.window_contact_since.is_some_and(|t| (now - t).num_seconds() as f64 >= z.window_delay_s);
            let device_open = matches!(z.window_detection, WindowDetection::Auto | WindowDetection::Device)
                && z.emitters.iter().filter_map(|e| e.entity_id.as_deref()).filter_map(|id| self.hub.states.get(id)).any(|s| s.attributes.get("window_open").and_then(Value::as_bool) == Some(true));
            if let Some(a) = air {
                zl.recent_air.push_back((now, a));
                while zl.recent_air.front().is_some_and(|(t, _)| now - *t > keep_air) {
                    zl.recent_air.pop_front();
                }
                let peak = zl.recent_air.iter().filter(|(t, _)| now - *t <= drop_window).map(|(_, v)| *v).fold(f64::NEG_INFINITY, f64::max);
                let drop = peak - a;
                let ours = matches!(z.window_detection, WindowDetection::Auto | WindowDetection::Ours) && z.windows.is_empty();
                if cfg.window_temp_drop && ours && drop >= cfg.window_drop_c {
                    zl.window_hold_until = Some(now + Duration::minutes(cfg.window_hold_min as i64));
                } else if z.doors.is_empty() && !z.emitters.is_empty() && zl.recent_air.len() >= 4 && drop >= 0.5 && drop < cfg.window_drop_c {
                    // Door-like pulse (no door contact): short hold-off instead of chasing.
                    if zl.pulse_hold_until.is_none_or(|t| now > t + Duration::minutes(30)) {
                        zl.pulse_hold_until = Some(now + Duration::minutes(cfg.door_holdoff_min as i64));
                    }
                }
            }
            let drop_open = zl.window_hold_until.is_some_and(|t| now < t);
            // Built-in detection off ("take control" / toggled off): only automation pauses count.
            let (contact_open, device_open, drop_open) = (windows_on && contact_open, windows_on && device_open, windows_on && drop_open);
            let auto_paused = paused.contains(&z.id);
            zl.window_open = contact_open || device_open || drop_open || auto_paused;
            zl.window_reason = if auto_paused {
                Some("automation")
            } else if contact_open {
                Some("contact")
            } else if device_open {
                Some("trv")
            } else if drop_open {
                Some("drop")
            } else {
                None
            };
            // Doors.
            let door = z.doors.iter().any(|d| is_on(&self.hub, d) == Some(true));
            if zl.door_open && !door {
                zl.door_closed_at = Some(now);
            }
            zl.door_open = door;
        }
        l.st = Some(st);
    }

    fn presence(&self, cfg: &HouseConfig, now: DateTime<Utc>) {
        if cfg.presence.is_empty() || !cfg.auto_away {
            self.live.lock().away_since = None;
            return;
        }
        let home = cfg.presence.iter().any(|p| is_on(&self.hub, p) != Some(false));
        let near = cfg.anticipate_arrival && cfg.proximity_entity.as_deref().and_then(|e| num(&self.hub, e)).is_some_and(|d| d <= cfg.anticipate_km);
        let mut l = self.live.lock();
        if home || near {
            if l.away_since.take().is_some() {
                l.need_replan = true;
            }
        } else if l.away_since.is_none() {
            l.away_since = Some(now);
            l.need_replan = true;
        }
    }

    /// Planning horizon with modes, boosts, overrides, windows and doors applied.
    #[allow(clippy::too_many_arguments)]
    pub fn horizon(&self, cfg: &HouseConfig, learned: &Learned, tz: Tz, now: DateTime<Utc>, step_h: f64, prices: &[f64], outdoor: f64, mode: Mode) -> Horizon {
        let l = self.live.lock();
        let persist = l.persist.clone();
        let zones = l.zones.clone();
        drop(l);
        let schedules = |zid: &str| self.schedule(zid);
        let over = |zi: usize, k: usize, t: DateTime<Utc>, zl: &mut ZoneLine| {
            let z = &cfg.zones[zi];
            let live = zones.get(zi);
            let off = mode == Mode::Off || persist.zones_off.contains(&z.id);
            let eco = z.eco_at_time(t, tz);
            if off || (k == 0 && live.is_some_and(|l| l.window_open || l.sensor_failed)) {
                zl.frost[k] = true;
            }
            match mode {
                Mode::Away => {
                    zl.ideal[k] = eco;
                    zl.min[k] = eco - 1.0;
                    zl.max[k] = eco + 1.5;
                    zl.floor_target[k] = None;
                }
                Mode::Vacation => {
                    zl.ideal[k] = cfg.frost_temp + 5.0;
                    zl.min[k] = cfg.frost_temp + 3.0;
                    zl.max[k] = cfg.frost_temp + 7.0;
                    zl.floor_target[k] = None;
                }
                _ => {}
            }
            // Room empty for a while during comfort time → eco now (occupancy from Wi-Fi sensing / mmWave).
            // Sleep rooms count only with an explicit occupancy sensor or eco blocks (the user chose the night eco).
            if k == 0 && mode == Mode::Home && z.vacant_eco_min > 0.0 && zl.ideal[k] > eco {
                if let Some((e, explicit)) = z.occupancy() {
                    if let Some((empty_s, sleep)) = vacant_for(&self.hub, &e, now) {
                        if (explicit || !sleep || !z.eco_blocks.is_empty()) && empty_s >= z.vacant_eco_min * 60.0 {
                            zl.ideal[k] = eco;
                            zl.min[k] = eco - 1.0;
                        }
                    }
                }
            }
            if let Some((target, until)) = persist.overrides.get(&z.id) {
                if t < *until {
                    let d = target - zl.ideal[k];
                    zl.ideal[k] += d;
                    zl.min[k] += d;
                    zl.max[k] = zl.max[k].max(zl.ideal[k] + 0.5);
                }
            }
            if let Some(until) = persist.boost.get(&z.id) {
                if t < *until {
                    zl.ideal[k] += cfg.boost_delta;
                    zl.min[k] = zl.ideal[k] - 0.3;
                    zl.max[k] = zl.max[k].max(zl.ideal[k] + 1.0);
                    zl.frost[k] = false;
                }
            }
            if k == 0 && !persist.disabled.iter().any(|d| d == "door_holdoff") {
                if let Some(lz) = live {
                    let hold = lz.door_open || lz.door_closed_at.is_some_and(|c| now < c + Duration::minutes(cfg.door_holdoff_min as i64)) || lz.pulse_hold_until.is_some_and(|p| now < p);
                    zl.door_hold[k] = hold;
                    zl.topup[k] = !hold && lz.door_closed_at.is_some_and(|c| now < c + Duration::minutes(cfg.door_holdoff_min as i64 + super::sim::TOPUP_MIN));
                    if lz.door_open {
                        zl.door[k] = 1.0;
                    }
                }
            }
        };
        horizon_for(cfg, learned, tz, step_start(now, step_h), step_h, cfg.horizon_h, &|_| outdoor, prices, &schedules, &over)
    }

    fn learn(&self, cfg: &HouseConfig, now: DateTime<Utc>, dt_h: f64, u: &[f64], outdoor: f64) {
        if self.live.lock().persist.disabled.iter().any(|d| d == "learning") {
            return;
        }
        let mut l = self.live.lock();
        let Some(house) = l.house.clone() else { return };
        let airs: Vec<Option<f64>> = l.zones.iter().map(|z| z.air).collect();
        let doors: Vec<f64> = l.zones.iter().map(|z| if z.door_open { 1.0 } else { 0.0 }).collect();
        let acc = &mut l.learn;
        if acc.start.is_none() || acc.u_dt.len() != u.len() {
            *acc = LearnAcc { start: Some(now), air0: airs, u_dt: vec![0.0; u.len()], door_dt: vec![0.0; doors.len()], dt_h: 0.0 };
            return;
        }
        for (i, v) in u.iter().enumerate() {
            acc.u_dt[i] += v * dt_h;
        }
        for (i, d) in doors.iter().enumerate() {
            acc.door_dt[i] += d * dt_h;
        }
        acc.dt_h += dt_h;
        if acc.dt_h < 10.0 / 60.0 {
            return;
        }
        let LearnAcc { air0, u_dt, door_dt, dt_h: span, .. } = std::mem::take(acc);
        acc.start = Some(now);
        acc.air0 = airs.clone();
        acc.u_dt = vec![0.0; u.len()];
        acc.door_dt = vec![0.0; doors.len()];
        let st = l.st.clone();
        drop(l);
        let hour = now.with_timezone(&self.tz()).hour();
        let mut learned = self.learned.lock();
        for (zi, z) in cfg.zones.iter().enumerate() {
            let (Some(a0), Some(a1)) = (air0.get(zi).copied().flatten(), airs[zi]) else { continue };
            let ue: Vec<f64> = house.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi).map(|(i, _)| u_dt[i] / span).collect();
            let coupling: f64 = house.zones[zi].coupling.iter().filter_map(|(nb, ua)| air0.get(*nb).copied().flatten().map(|v| ua * (v - a0))).sum();
            learned.observe_zone(cfg, &z.id, &ZoneSample { dt_h: span, air0: a0, air1: a1, outdoor, door: door_dt[zi] / span, u: ue, coupling, hour: Some(hour) });
            // Near-radiator sensors against the zone's other sensors.
            if let Some(st) = &st {
                let xz = house.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi && e.thermostatic).map(|(i, _)| st.x[i]).fold(0.0, f64::max);
                let others: Vec<(SensorCfg, f64)> = z.sensors.iter().filter(|s| s.role != SensorRole::NearRadiator).filter_map(|s| num(&self.hub, &s.entity_id).map(|v| (s.clone(), v))).collect();
                if let Some(reference) = zone_air(&others, &learned, xz) {
                    for s in z.sensors.iter().filter(|s| s.role == SensorRole::NearRadiator) {
                        if let Some(v) = num(&self.hub, &s.entity_id) {
                            learned.observe_sensor(&s.entity_id, s.role, v, reference, xz);
                        }
                    }
                }
            }
            // global emitter index of each of the zone's emitters
            let zone_emitters: Vec<usize> = house.emitters.iter().enumerate().filter(|(_, x)| x.zone == zi).map(|(i, _)| i).collect();
            for (ei, e) in z.emitters.iter().enumerate() {
                let Some(ps) = e.power_sensor.as_deref() else { continue };
                if zone_emitters.get(ei).is_some_and(|g| u.get(*g).copied().unwrap_or(0.0) > 0.5) {
                    if let Some(w) = num(&self.hub, ps) {
                        learned.observe_power(&z.id, &e.id, w / 1000.0);
                    }
                }
            }
        }
        for s in &cfg.sources {
            if let Some(ps) = s.power_sensor.as_deref() {
                if let Some(w) = num(&self.hub, ps).filter(|w| *w > 50.0) {
                    let v = learned.sources.entry(s.id.clone()).or_insert(w / 1000.0);
                    *v = 0.9 * *v + 0.1 * w / 1000.0;
                }
            }
        }
        drop(learned);
        let save = {
            let mut l = self.live.lock();
            let due = l.last_learn_save.is_none_or(|t| now - t >= Duration::minutes(30));
            if due {
                l.last_learn_save = Some(now);
                // Pick up learned parameters at the next plan.
                l.need_replan = true;
            }
            due
        };
        if save {
            self.save_learned();
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(&self, cfg: &HouseConfig, now: DateTime<Utc>, u: &[f64], setpoints: &[Option<f64>], flow: &super::model::Flow, outdoor: f64, mode: Mode, hz: &Horizon) {
        let Some(house) = self.live.lock().house.clone() else { return };
        let zones = self.live.lock().zones.clone();
        // Emitters.
        let mut gi = 0;
        for (zi, z) in cfg.zones.iter().enumerate() {
            for e in &z.emitters {
                let i = gi;
                gi += 1;
                let Some(entity) = e.entity_id.as_deref() else { continue };
                let p = &house.emitters[i];
                if p.thermostatic && entity.starts_with("climate.") {
                    let sp = setpoints[i].unwrap_or(cfg.frost_temp);
                    self.knob_check(cfg, zi, entity, now);
                    let room = zones[zi].air;
                    let sent_sp = self.feed(e, entity, sp, room).await;
                    self.set_number(entity, r1(sent_sp * 2.0) / 2.0, 3600).await;
                } else if p.thermostatic {
                    // Relay heater / IR panel without own thermostat: we are the thermostat.
                    self.switch(entity, u[i] > 0.5).await;
                } else {
                    let on = u[i] > 0.5 && flow.emitter_kw.get(i).copied().unwrap_or(0.0) > 0.0;
                    if entity.starts_with("climate.") {
                        // Floor thermostat: high target when on, frost when off.
                        let t = if on { hz.zones[zi].floor_target[0].unwrap_or(p.max_floor.unwrap_or(28.0)) } else { cfg.frost_temp };
                        self.set_number(entity, t, 3600).await;
                    } else {
                        self.switch(entity, on).await;
                    }
                }
            }
        }
        // Circuits (closed while their boiler serves a hot-water coil with priority, unless fed by the buffer).
        let (coil, busy) = self.coil_demand(cfg);
        for (ci, c) in cfg.circuits.iter().enumerate() {
            let Some(act) = c.actuator.as_deref() else { continue };
            let held = cfg.sources.iter().position(|s| s.id == c.source).is_some_and(|si| busy[si]) && !cfg.buffer.as_ref().is_some_and(|b| b.draws(c));
            let on = !held && house.emitters.iter().enumerate().any(|(i, e)| e.circuit == Some(ci) && u[i] > 0.5);
            self.switch(act, on).await;
        }
        // Sources.
        for (si, s) in cfg.sources.iter().enumerate() {
            let want_stages = if mode == Mode::Off && zones.iter().all(|z| z.air.is_none_or(|a| a > cfg.frost_temp)) { 0 } else { flow.source_stages.get(si).copied().unwrap_or(0) };
            // A charging hot-water coil needs the boiler (enough stages for the coil, COIL_MAX_KW at most).
            // Unknown boiler power (0): one stage.
            let coil_stages = coil[si].map_or(0, |_| if s.power_kw > 0.0 { ((s.power_kw.min(COIL_MAX_KW) / (s.power_kw / s.n_stages() as f64)) - 1e-9).ceil().max(1.0) as u32 } else { 1 });
            let want_stages = self.guard_source(cfg, si, want_stages.max(coil_stages), now);
            let on = want_stages > 0;
            let target = cfg.zones.iter().map(|z| z.ideal).fold(0.0, f64::max).max(18.0);
            match s.control {
                Control::Relay => {
                    if let Some(e) = s.entity_id.as_deref() {
                        self.switch(e, on).await;
                    }
                }
                Control::Stages => {
                    if let Some(sel) = s.stage_select.as_deref() {
                        let opt = want_stages.to_string();
                        let in_sync = self.hub.states.get(sel).filter(|st| !st.is_unavailable()).map(|st| st.state == opt);
                        self.send(sel, opt.clone(), sel.split('.').next().unwrap_or("select"), "select_option", sel, json!({"option": opt}), 600, in_sync).await;
                    }
                    for (k, e) in s.stage_entities.iter().enumerate() {
                        self.switch(e, (k as u32) < want_stages).await;
                    }
                    if let Some(e) = s.entity_id.as_deref() {
                        self.switch(e, on).await;
                    }
                }
                Control::Opentherm | Control::EmsEsp => {
                    // A coil charge needs flow well above the cylinder target.
                    let ft = coil[si].map_or(flow_temp(s, outdoor, target), |g| flow_temp(s, outdoor, target).max(g + 15.0).min(s.flow_max));
                    if let Some(f) = s.flow_entity.as_deref() {
                        self.set_number(f, if on { r1(ft) } else { s.flow_min.min(20.0).max(s.flow_min) }, 1800).await;
                    }
                    if let Some(e) = s.entity_id.as_deref() {
                        self.switch(e, on).await;
                    }
                    self.live.lock().sources[si].flow_temp = on.then_some(r1(ft));
                }
                Control::Climate => {
                    if let Some(e) = s.entity_id.as_deref() {
                        if on {
                            self.switch(e, true).await;
                            self.set_number(e, target + 1.0, 3600).await;
                        } else {
                            self.set_number(e, cfg.frost_temp, 3600).await;
                        }
                    }
                }
            }
            if let Some(p) = s.pump.as_deref() {
                let pump_on = {
                    let mut l = self.live.lock();
                    if on {
                        l.sources[si].pump_until = Some(now + Duration::minutes(s.overrun_min as i64));
                    }
                    on || l.sources[si].pump_until.is_some_and(|t| now < t)
                };
                self.switch(p, pump_on).await;
            }
        }
    }

    /// Minimum on/off times and the continuous-burn watchdog.
    fn guard_source(&self, cfg: &HouseConfig, si: usize, want: u32, now: DateTime<Utc>) -> u32 {
        let s = &cfg.sources[si];
        let mut l = self.live.lock();
        let sl = &mut l.sources[si];
        if sl.watchdog_until.is_some_and(|t| now < t) {
            return 0;
        }
        let was_on = sl.stages > 0;
        let mut stages = want;
        if was_on && want == 0 && sl.on_since.is_some_and(|t| now - t < Duration::minutes(s.min_on_min as i64)) {
            stages = 1;
        }
        if !was_on && want > 0 && sl.off_since.is_some_and(|t| now - t < Duration::minutes(s.min_off_min as i64)) {
            stages = 0;
        }
        if stages > 0 && sl.on_since.is_some_and(|t| now - t >= Duration::minutes((cfg.burn_watchdog_h * 60.0) as i64)) {
            tracing::warn!("heating: {} ran {}h continuously, forcing a 10 min pause", s.name, cfg.burn_watchdog_h);
            sl.watchdog_until = Some(now + Duration::minutes(10));
            sl.on_since = None;
            sl.off_since = Some(now);
            sl.stages = 0;
            drop(l);
            self.hub.notify_msg(Msg::new("heating.notify.watchdog.title"), Msg::new("heating.notify.watchdog.message").p("source", s.name.clone()).p("hours", cfg.burn_watchdog_h));
            return 0;
        }
        if stages > 0 && !was_on {
            sl.on_since = Some(now);
        }
        if stages == 0 && was_on {
            sl.off_since = Some(now);
            sl.on_since = None;
        }
        sl.stages = stages;
        if stages > 0 && !was_on {
            *l.today.starts.entry(s.id.clone()).or_default() += 1;
        }
        stages
    }

    /// Knob override: the user turned the TRV.
    fn knob_check(&self, cfg: &HouseConfig, zi: usize, entity: &str, now: DateTime<Utc>) {
        if cfg.knob_override == KnobPolicy::Ignore || cfg.knob_override == KnobPolicy::Revert {
            return;
        }
        let Some(st) = self.hub.states.get(entity) else { return };
        let Some(actual) = attr_f64(&st, "temperature") else { return };
        let mut l = self.live.lock();
        let Some(sent) = l.sent.get(entity).cloned() else { return };
        let Ok(sent_v) = sent.value.parse::<f64>() else { return };
        if (actual - sent_v).abs() < 0.4 || (now - sent.at).num_seconds() < 90 || st.last_updated <= sent.at || st.context.id.starts_with(CTX_PREFIX) {
            return;
        }
        let z = &cfg.zones[zi];
        let until = self.next_change(&z.id, now).map(|(t, _)| t).unwrap_or(now + Duration::hours(3));
        l.persist.overrides.insert(z.id.clone(), (actual, until));
        l.sent.insert(entity.to_owned(), Sent { value: format!("{actual:.2}"), at: now });
        l.need_replan = true;
        drop(l);
        self.save_persist();
        tracing::info!("heating: {} knob turned to {actual}° — holding until {until}", z.name);
    }

    /// External room sensor feed / offset / compensation. Returns the setpoint to send.
    async fn feed(&self, e: &EmitterCfg, trv: &str, sp: f64, room: Option<f64>) -> f64 {
        let Some(room) = room else { return sp };
        if e.feed == FeedMode::None {
            return sp;
        }
        let trv_state = self.hub.states.get(trv);
        let local = trv_state.as_ref().and_then(|s| attr_f64(s, "current_temperature"));
        let target = if matches!(e.feed, FeedMode::Auto | FeedMode::External | FeedMode::Offset) { find_feed(trv, &self.sibling_entities(trv)) } else { None };
        let target = match (e.feed, target) {
            (FeedMode::External, Some(t @ (FeedTarget::Danfoss(_) | FeedTarget::External(_)))) => Some(t),
            (FeedMode::Offset, Some(t @ FeedTarget::Calibration(_))) => Some(t),
            (FeedMode::Auto, t) => t,
            _ => None,
        };
        let now = Utc::now();
        if let Some(t) = target {
            let (FeedTarget::Danfoss(id) | FeedTarget::External(id) | FeedTarget::Calibration(id)) = &t;
            let cur = num(&self.hub, id).unwrap_or(0.0);
            if let Some(v) = feed_value(&t, room, local, cur) {
                let last = self.live.lock().feed.get(id).cloned();
                // Danfoss wants a refresh at least every 30 min (≤3 h timeout); others on change.
                let stale = last.as_ref().is_none_or(|(lv, at, _)| (lv - v).abs() >= if matches!(t, FeedTarget::Danfoss(_)) { 10.0 } else { 0.2 } || now - *at >= Duration::minutes(25));
                if stale {
                    self.set_number(id, v, 0).await;
                    self.live.lock().feed.insert(id.clone(), (v, now, 0.0));
                }
            }
            return sp;
        }
        // Compensation PI on the setpoint (not while parked at frost / far above target).
        if room > sp + 1.0 {
            self.live.lock().feed.remove(trv);
            return sp;
        }
        let mut l = self.live.lock();
        let entry = l.feed.entry(trv.to_owned()).or_insert((sp, now, 0.0));
        let dt_h = ((now - entry.1).num_seconds() as f64 / 3600.0).clamp(0.0, 0.5);
        let mut integral = entry.2;
        let out = compensate(sp, room, local, &mut integral, dt_h);
        *entry = (out, now, integral);
        out
    }

    /// Next schedule change of a zone.
    pub fn next_change(&self, zone: &str, now: DateTime<Utc>) -> Option<(DateTime<Utc>, Option<f64>)> {
        let s = self.schedule(zone)?;
        let tz = self.tz();
        let t = evaluate(&s, tz, now).next_change?;
        Some((t, evaluate(&s, tz, t).target.and_then(|x| x.temperature)))
    }

    fn account(&self, cfg: &HouseConfig, now: DateTime<Utc>, dt_h: f64, tz: Tz) {
        let date = now.with_timezone(&tz).date_naive().to_string();
        let mut l = self.live.lock();
        if l.today.date != date {
            l.today = Today { date, ..Default::default() };
        }
        let Some(house) = l.house.clone() else { return };
        let price = l.price_now;
        let gas = cfg.tariff.gas_price.unwrap_or(cfg.tariff.price);
        let u = l.u.clone();
        // Sources: measured power, modulation × nominal, or stage share.
        let mut zone_w = vec![0.0; cfg.zones.len()];
        let mut zone_measured = vec![true; cfg.zones.len()];
        let mut emitter_w: BTreeMap<String, f64> = BTreeMap::new();
        let mut total_cost_rate = 0.0;
        let mut total_w = 0.0;
        let mut all_measured = true;
        for (si, s) in cfg.sources.iter().enumerate() {
            let stages = l.sources[si].stages;
            let modulation = s.modulation_entity.as_deref().and_then(|m| num(&self.hub, m));
            let burner = s.burner_entity.as_deref().and_then(|b| is_on(&self.hub, b));
            let measured = s.power_sensor.as_deref().and_then(|p| num(&self.hub, p));
            let nominal = self.learned.lock().source_power(&s.id).unwrap_or(s.power_kw) * 1000.0;
            let w = if let Some(m) = measured {
                m
            } else if let Some(m) = modulation {
                if burner == Some(false) { 0.0 } else { nominal * m / 100.0 * s.input_factor() }
            } else {
                nominal * stages as f64 / s.n_stages() as f64 * s.input_factor()
            };
            let w = if stages == 0 && measured.is_none() && modulation.is_none() { 0.0 } else { w };
            l.sources[si].power_w = w;
            l.sources[si].power_measured = measured.is_some();
            l.sources[si].modulation = modulation;
            all_measured &= measured.is_some() || w == 0.0;
            total_w += w;
            let p = if s.kind == SourceKind::GasBoiler { gas } else { price };
            total_cost_rate += w / 1000.0 * p;
            // Attribution: by valve demand × nominal output of the emitters on this source.
            let shares: Vec<(usize, f64)> = house
                .emitters
                .iter()
                .enumerate()
                .filter(|(_, e)| !e.direct && e.circuit.map(|c| house.circuits[c].source) == Some(si) || (!e.direct && e.circuit.is_none() && si == 0))
                .map(|(i, e)| (i, u.get(i).copied().unwrap_or(0.0) * e.power_kw))
                .collect();
            let tot: f64 = shares.iter().map(|x| x.1).sum();
            for (i, sh) in shares {
                if tot > 0.0 {
                    let ew = w * sh / tot;
                    zone_w[house.emitters[i].zone] += ew;
                    *emitter_w.entry(house.emitters[i].id.clone()).or_default() += ew;
                    zone_measured[house.emitters[i].zone] &= measured.is_some();
                }
            }
        }
        for (i, e) in house.emitters.iter().enumerate().filter(|(_, e)| e.direct) {
            let cfg_e = cfg.zones[e.zone].emitters.iter().find(|x| x.id == e.id);
            let measured = cfg_e.and_then(|c| c.power_sensor.as_deref()).and_then(|p| num(&self.hub, p));
            let on = u.get(i).copied().unwrap_or(0.0) > 0.5;
            let w = measured.unwrap_or(if on { e.power_kw * 1000.0 } else { 0.0 });
            zone_w[e.zone] += w;
            zone_measured[e.zone] &= measured.is_some();
            all_measured &= measured.is_some() || w == 0.0;
            *emitter_w.entry(e.id.clone()).or_default() += w;
            total_w += w;
            total_cost_rate += w / 1000.0 * price;
        }
        // Hot water: element heaters are their own loads; a priority coil charge takes its boiler's power.
        for (i, d) in cfg.dhw.iter().enumerate() {
            let x = l.dhw.get(i).cloned().unwrap_or_default();
            let w = match (&d.element, &d.source) {
                (Some(e), _) => {
                    all_measured &= e.power_sensor.is_some() || x.power_w == 0.0;
                    total_w += x.power_w;
                    total_cost_rate += x.power_w / 1000.0 * price;
                    x.power_w
                }
                (None, Some(src)) if x.want && d.priority => cfg.sources.iter().position(|s| &s.id == src).map_or(0.0, |si| l.sources[si].power_w),
                _ => 0.0,
            };
            *l.today.dhw_kwh.entry(d.id.clone()).or_default() += w / 1000.0 * dt_h;
        }
        l.today.kwh += total_w / 1000.0 * dt_h;
        l.today.cost += total_cost_rate * dt_h;
        let ratio = l.plan.as_ref().filter(|p| p.cost > 0.01).map(|p| (p.baseline_cost / p.cost).clamp(1.0, 3.0)).unwrap_or(1.0);
        l.today.baseline_cost += total_cost_rate * dt_h * ratio;
        for (zi, z) in cfg.zones.iter().enumerate() {
            let kwh = zone_w[zi] / 1000.0 * dt_h;
            *l.today.zone_kwh.entry(z.id.clone()).or_default() += kwh;
            let share = if total_w > 0.0 { zone_w[zi] / total_w } else { 0.0 };
            *l.today.zone_cost.entry(z.id.clone()).or_default() += total_cost_rate * dt_h * share;
            l.zones[zi].power_w = zone_w[zi];
            l.zones[zi].power_measured = zone_measured[zi] && zone_w[zi] > 0.0;
            l.zones[zi].heating = zone_w[zi] > 1.0 || house.emitters.iter().enumerate().any(|(i, e)| e.zone == zi && u.get(i).copied().unwrap_or(0.0) > 0.5);
        }
        for (id, w) in emitter_w {
            *l.today.emitter_kwh.entry(id).or_default() += w / 1000.0 * dt_h;
        }
        l.total_w = total_w;
        l.total_measured = all_measured;
        // 30-min history.
        for (zi, z) in cfg.zones.iter().enumerate() {
            let heating = if l.zones[zi].heating { 1.0 } else { 0.0 };
            let acc = l.hist_acc.entry(z.id.clone()).or_insert((0.0, 0.0));
            acc.0 += heating * dt_h;
            acc.1 += dt_h;
            let op = l.zones[zi].operative;
            let slot = now.with_timezone(&tz).minute() / 30;
            let hist = l.history.entry(z.id.clone()).or_default();
            let last_slot = hist.back().map(|(t, _, _)| (t.with_timezone(&tz).hour(), t.with_timezone(&tz).minute() / 30));
            if last_slot != Some((now.with_timezone(&tz).hour(), slot)) {
                let acc = l.hist_acc.remove(&z.id).unwrap_or((0.0, 0.0));
                let frac = if acc.1 > 0.0 { acc.0 / acc.1 } else { heating };
                let hist = l.history.entry(z.id.clone()).or_default();
                hist.push_back((now, op.map(r1), r2(frac)));
                while hist.len() > 48 {
                    hist.pop_front();
                }
            }
        }
    }

    async fn maintenance(&self, cfg: &HouseConfig, now: DateTime<Utc>, tz: Tz) {
        // Weekly valve exercise: open every TRV fully for 5 minutes.
        let local = now.with_timezone(&tz);
        let day = crate::core::climate_schedule::DAYS[chrono::Datelike::weekday(&local).num_days_from_monday() as usize];
        let key = local.date_naive().to_string();
        if cfg.valve_exercise && day == cfg.exercise_day && !self.live.lock().persist.disabled.iter().any(|d| d == "valve_exercise") {
            if let Some(t) = hhmm(&cfg.exercise_time) {
                let m = local.hour() * 60 + local.minute();
                if m >= t && m < t + 5 && self.live.lock().exercised.as_deref() != Some(&key) {
                    self.live.lock().exercised = Some(key.clone());
                    for z in &cfg.zones {
                        for e in z.emitters.iter().filter(|e| e.kind == EmitterKind::Trv) {
                            if let Some(id) = e.entity_id.as_deref() {
                                self.set_number(id, 30.0, 0).await;
                            }
                        }
                    }
                    tracing::info!("heating: weekly valve exercise");
                }
            }
        }
        // Battery warnings once a day per device.
        for z in &cfg.zones {
            for e in &z.emitters {
                let Some(id) = e.entity_id.as_deref() else { continue };
                let Some(st) = self.hub.states.get(id) else { continue };
                let batt = attr_f64(&st, "battery").or_else(|| self.sibling_entities(id).iter().find(|s| s.starts_with("sensor.") && s.ends_with("_battery")).and_then(|s| num(&self.hub, s)));
                if let Some(b) = batt.filter(|b| *b < cfg.battery_threshold) {
                    let warned = self.live.lock().battery_warned.get(id).cloned();
                    if warned.as_deref() != Some(&key) {
                        self.live.lock().battery_warned.insert(id.to_owned(), key.clone());
                        self.hub.notify_msg(Msg::new("heating.notify.battery.title"), Msg::new("heating.notify.battery.message").p("device", e.name.clone()).p("zone", z.name.clone()).p("level", b.round()));
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Entities & status
    // ------------------------------------------------------------------

    fn zone_state(&self, cfg: &HouseConfig, zi: usize, mode: Mode, l: &Live) -> (&'static str, Said) {
        let z = &cfg.zones[zi];
        let zl = l.zones.get(zi).cloned().unwrap_or_default();
        if mode == Mode::Off || l.persist.zones_off.contains(&z.id) {
            return ("off", Said::new(Msg::new("heating.zone.off")));
        }
        if zl.window_open {
            let m = Msg::new("heating.zone.window").p("why", zl.window_reason.unwrap_or("open")).p("drop", cfg.window_drop_c).p("min", cfg.window_drop_min);
            return ("window", Said::with_en(m, &[("drop", json!(format!("{:.1}", cfg.window_drop_c)))]));
        }
        if zl.sensor_failed {
            return ("idle", Said::new(Msg::new("heating.zone.sensors_failed").p("temp", cfg.frost_temp)));
        }
        if matches!(mode, Mode::Away | Mode::Vacation) {
            return ("away", if mode == Mode::Away { Said::new(Msg::new("heating.zone.away").p("temp", z.eco_at_time(Utc::now(), self.tz()))) } else { Said::new(Msg::new("heating.zone.vacation")) });
        }
        let cooling = cfg.zones[zi].emitters.iter().filter_map(|e| e.entity_id.as_deref()).filter_map(|id| self.hub.states.get(id)).any(|s| s.attributes.get("hvac_action").and_then(Value::as_str) == Some("cooling"));
        if cooling {
            return ("cooling", Said::new(Msg::new("heating.zone.cooling")));
        }
        if zl.heating {
            return ("heating", zl.reason.clone());
        }
        ("idle", zl.reason.clone())
    }

    fn zone_reasons(&self, cfg: &HouseConfig, l: &mut Live) {
        let Some(plan) = l.plan.clone() else { return };
        for (zi, z) in cfg.zones.iter().enumerate() {
            let d = plan.decisions.iter().find(|d| d.subject.contains(&z.name));
            let boost = l.persist.boost.get(&z.id).is_some_and(|t| Utc::now() < *t);
            let hold = !l.persist.disabled.iter().any(|d| d == "door_holdoff") && (l.zones[zi].door_closed_at.is_some_and(|c| Utc::now() < c + Duration::minutes(cfg.door_holdoff_min as i64)) || l.zones[zi].door_open);
            l.zones[zi].reason = if boost {
                Said::new(Msg::new("heating.zone.boost"))
            } else if hold {
                Said::new(Msg::new("heating.zone.door_hold"))
            } else if let Some(d) = d {
                Said::stored(&d.text, &d.i18n, "text")
            } else if l.zones[zi].heating {
                Said::new(Msg::new("heating.zone.heating"))
            } else {
                Said::new(Msg::new("heating.zone.in_band"))
            };
        }
    }

    /// Publish entities (`climate.heating_<zone>`, `select.heating_mode`, sensors).
    pub fn publish(&self, cfg: &HouseConfig, now: DateTime<Utc>) {
        let mode = self.effective_mode();
        let mut l = self.live.lock();
        self.zone_reasons(cfg, &mut l);
        let tz = self.tz();
        let ctx = || {
            let mut c = Context::new();
            c.id = format!("{CTX_PREFIX}{}", c.id);
            c
        };
        for (zi, z) in cfg.zones.iter().enumerate() {
            let id = zone_entity(&z.id);
            let zl = l.zones.get(zi).cloned().unwrap_or_default();
            let (state, reason) = self.zone_state(cfg, zi, mode, &l);
            let sched = self.schedule(&z.id);
            let ideal = sched.as_ref().and_then(|s| evaluate(s, tz, now).target.and_then(|x| x.temperature)).unwrap_or(z.ideal);
            let target = l.persist.overrides.get(&z.id).filter(|(_, u)| now < *u).map(|o| o.0).unwrap_or(ideal) + if l.persist.boost.get(&z.id).is_some_and(|t| now < *t) { cfg.boost_delta } else { 0.0 };
            let hvac_mode = if state == "off" { "off" } else { "heat" };
            let action = match state {
                "heating" => "heating",
                "cooling" => "cooling",
                "off" => "off",
                _ => "idle",
            };
            let preset = if l.persist.boost.get(&z.id).is_some_and(|t| now < *t) { "boost" } else { mode.as_str() };
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} heating", z.name)));
            a.insert("current_temperature".into(), json!(zl.operative.map(r1)));
            a.insert("air_temperature".into(), json!(zl.air.map(r1)));
            a.insert("floor_temperature".into(), json!(zl.floor.map(r1)));
            a.insert("current_humidity".into(), json!(zl.humidity));
            a.insert("temperature".into(), json!(r1(target)));
            a.insert("target_temp_low".into(), json!(r1(target - z.band_below)));
            a.insert("target_temp_high".into(), json!(r1(target + z.band_above)));
            a.insert("hvac_action".into(), json!(action));
            a.insert("hvac_modes".into(), json!(["heat", "off"]));
            a.insert("preset_mode".into(), json!(preset));
            a.insert("preset_modes".into(), json!(["home", "away", "vacation", "boost"]));
            a.insert("min_temp".into(), json!(cfg.frost_temp));
            a.insert("max_temp".into(), json!(28));
            a.insert("target_temp_step".into(), json!(0.5));
            a.insert("window_open".into(), json!(zl.window_open));
            a.insert("reason".into(), json!(reason.en));
            a.insert("native_schedule".into(), json!(true));
            // When a manual change ends: stated, so nobody (user or assistant) has to guess.
            let local = |t: DateTime<Utc>| t.with_timezone(&tz).format("%a %H:%M").to_string();
            a.insert("schedule_temperature".into(), json!(r1(ideal)));
            match l.persist.overrides.get(&z.id).filter(|(_, u)| now < *u) {
                Some((t, until)) => {
                    a.insert("override_temperature".into(), json!(r1(*t)));
                    a.insert("override_until".into(), json!(until.to_rfc3339()));
                    a.insert("override_until_local".into(), json!(local(*until)));
                }
                None => {
                    a.insert("override_temperature".into(), Value::Null);
                    a.insert("override_until".into(), Value::Null);
                }
            }
            if let Some(b) = l.persist.boost.get(&z.id).filter(|t| now < **t) {
                a.insert("boost_until_local".into(), json!(local(*b)));
            }
            if let Some((at, sp)) = self.next_change(&z.id, now) {
                a.insert("next_schedule_change".into(), json!({ "at": at.to_rfc3339(), "local": local(at), "temperature": sp.map(r1) }));
            }
            if let Some(s) = &sched {
                a.insert("schedule".into(), json!(s));
            }
            a.insert("power_w".into(), json!(zl.power_w.round()));
            a.insert("today_kwh".into(), json!(r2(l.today.zone_kwh.get(&z.id).copied().unwrap_or(0.0))));
            a.insert("supported_features".into(), json!(17 | 2));
            self.hub.set_state(&id, hvac_mode, a, ctx());
        }
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!("Heating mode"));
        a.insert("options".into(), json!(["home", "away", "vacation", "off"]));
        a.insert("icon".into(), json!("mdi:home-thermometer"));
        a.insert("effective_mode".into(), json!(mode.as_str()));
        self.hub.set_state("select.heating_mode", l.persist.mode.as_str(), a, ctx());
        if !cfg.is_configured() {
            return;
        }
        let total_w = l.total_w;
        let sensor = |id: &str, name: &str, v: Value, unit: &str, dc: &str, extra: Value| {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            if !unit.is_empty() {
                a.insert("unit_of_measurement".into(), json!(unit));
            }
            if !dc.is_empty() {
                a.insert("device_class".into(), json!(dc));
            }
            if let Some(m) = extra.as_object() {
                a.extend(m.clone());
            }
            let s = match &v {
                Value::String(s) => s.clone(),
                Value::Null => "unknown".into(),
                v => v.to_string(),
            };
            self.hub.set_state(id, &s, a, ctx());
        };
        sensor("sensor.heating_power", "Heating power", json!(total_w.round()), "W", "power", json!({"state_class": "measurement"}));
        sensor("sensor.heating_energy_today", "Heating energy today", json!(r2(l.today.kwh)), "kWh", "energy", json!({"state_class": "total_increasing"}));
        sensor("sensor.heating_cost_today", "Heating cost today", json!(r2(l.today.cost)), &cfg.tariff.unit.replace("/kWh", ""), "monetary", json!({"baseline": r2(l.today.baseline_cost)}));
        let level = tariff::level(l.price_now, &l.prices);
        sensor("sensor.heating_price", "Heating energy price", json!(l.price_now), &cfg.tariff.unit, "", json!({"level": level}));
        let demand = l.sources.iter().any(|s| s.stages > 0);
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!("Heating demand"));
        a.insert("device_class".into(), json!("heat"));
        self.hub.set_state("binary_sensor.heating_demand", if demand { "on" } else { "off" }, a, ctx());
        self.publish_tanks(cfg, &l, now);
        if let Some(p) = &l.plan {
            sensor("sensor.heating_plan_cost", "Heating plan cost (24 h)", json!(p.cost), &cfg.tariff.unit.replace("/kWh", ""), "monetary", json!({"baseline_cost": p.baseline_cost, "headline": p.headline}));
        }
    }

    /// Full glance status (`GET /api/heating`, `heating.status`).
    pub fn status(&self) -> Value {
        let cfg = self.config();
        let now = Utc::now();
        let tz = self.tz();
        let mode = self.effective_mode();
        let l = self.live.lock();
        if !cfg.is_configured() {
            let headline = Said::new(Msg::new("heating.headline.not_set_up"));
            return json!({ "configured": false, "mode": l.persist.mode.as_str(), "effective_mode": mode.as_str(), "headline": headline.en, "i18n": headline.i18n("headline"), "price": {"current": cfg.tariff.price, "unit": cfg.tariff.unit}, "tariff": {"price": cfg.tariff.price, "level": "normal", "unit": cfg.tariff.unit}, "power_w": 0, "power_measured": false, "today": {"kwh": 0, "cost": 0, "baseline_cost": 0, "saved": 0}, "sources": [], "zones": [], "plan": null, "dhw": [], "buffer": null, "starts_today": 0 });
        }
        let house = l.house.clone();
        let mut gi = 0usize;
        let mut zones = vec![];
        let total_w = l.total_w;
        let measured_all = l.total_measured;
        for (zi, z) in cfg.zones.iter().enumerate() {
            let zl = l.zones.get(zi).cloned().unwrap_or_default();
            let (state, reason) = self.zone_state(&cfg, zi, mode, &l);
            let sched = self.schedule(&z.id);
            let ideal = sched.as_ref().and_then(|s| evaluate(s, tz, now).target.and_then(|x| x.temperature)).unwrap_or(z.ideal);
            let target = l.persist.overrides.get(&z.id).filter(|(_, u)| now < *u).map(|o| o.0).unwrap_or(ideal) + if l.persist.boost.get(&z.id).is_some_and(|t| now < *t) { cfg.boost_delta } else { 0.0 };
            let next = self.next_change(&z.id, now).map(|(t, sp)| json!({"at": t.to_rfc3339(), "temperature": sp.unwrap_or(ideal)}));
            let mut emitters = vec![];
            for e in &z.emitters {
                let i = gi;
                gi += 1;
                let u = l.u.get(i).copied().unwrap_or(0.0);
                let x = l.st.as_ref().and_then(|s| s.x.get(i).copied()).unwrap_or(0.0);
                let p = house.as_ref().and_then(|h| h.emitters.get(i));
                let measured = e.power_sensor.as_deref().and_then(|ps| num(&self.hub, ps));
                let pw = measured.unwrap_or(if u > 0.5 { p.map(|p| p.power_kw).unwrap_or(e.nominal_power()) * 1000.0 } else { 0.0 });
                emitters.push(json!({
                    "id": e.id, "name": if e.name.is_empty() { e.id.clone() } else { e.name.clone() }, "kind": e.kind, "entity_id": e.entity_id,
                    "on": u > 0.5, "level": r2(if p.is_some_and(|p| !p.thermostatic) { x.max(u * 0.2) } else { u }),
                    "power_w": pw.round(), "power_measured": measured.is_some(),
                    "today_kwh": r2(l.today.emitter_kwh.get(&e.id).copied().unwrap_or(0.0)),
                }));
            }
            let hist = l.history.get(&z.id).map(|h| json!({"times": h.iter().map(|x| x.0.to_rfc3339()).collect::<Vec<_>>(), "temp": h.iter().map(|x| x.1).collect::<Vec<_>>(), "heating": h.iter().map(|x| x.2).collect::<Vec<_>>()}));
            let mut lines: Vec<Said> = vec![];
            if let Some(f) = zl.floor {
                lines.push(Said::with_en(Msg::new("heating.zone.floor").p("temp", r1(f)), &[("temp", json!(format!("{f:.1}")))]));
            }
            if let Some(lz) = self.learned.lock().zone(&z.id) {
                if lz.loss_confidence < 0.5 {
                    lines.push(Said::new(Msg::new("heating.zone.learning_pct").p("pct", (lz.loss_confidence * 100.0).round())));
                }
            } else {
                lines.push(Said::new(Msg::new("heating.zone.learning")));
            }
            zones.push(json!({
                "id": z.id, "name": z.name, "entity_id": zone_entity(&z.id), "area_id": z.area_id,
                "operative": zl.operative.map(r1), "air": zl.air.map(r1), "floor_surface": zl.floor.map(r1),
                "target": r1(target), "band": {"min": r1(target - z.band_below), "ideal": r1(target), "max": r1(target + z.band_above)},
                "humidity": zl.humidity, "hvac_action": match state { "heating" => "heating", "cooling" => "cooling", "off" => "off", _ => "idle" },
                "state": state, "window_open": zl.window_open, "reason": reason.en, "i18n": reason.i18n("reason"), "next_change": next,
                "status_lines": lines.iter().map(|x| x.en.clone()).collect::<Vec<_>>(), "status_i18n": Said::list(&lines),
                "emitters": emitters, "power_w": zl.power_w.round(), "power_measured": zl.power_measured,
                "today_kwh": r2(l.today.zone_kwh.get(&z.id).copied().unwrap_or(0.0)), "today_cost": r2(l.today.zone_cost.get(&z.id).copied().unwrap_or(0.0)),
                "history": hist,
            }));
        }
        let sources: Vec<Value> = cfg
            .sources
            .iter()
            .enumerate()
            .map(|(si, s)| {
                let sl = l.sources.get(si).cloned().unwrap_or_default();
                json!({"id": s.id, "name": s.name, "kind": s.kind, "on": sl.stages > 0, "stages_on": sl.stages, "stages": s.n_stages(), "modulation": sl.modulation, "flow_temp": sl.flow_temp, "power_w": sl.power_w.round(), "power_measured": sl.power_measured, "starts_today": l.today.starts.get(&s.id).copied().unwrap_or(0)})
            })
            .collect();
        let level = tariff::level(l.price_now, &l.prices);
        let plan = l.plan.as_ref().map(|p| {
            json!({"times": p.times, "price": p.price, "heat_kw": p.heat_kw, "zones": p.zones.iter().map(|z| json!({"id": z.id, "operative": z.operative, "min": z.min, "max": z.max})).collect::<Vec<_>>(), "decisions": p.decisions, "cost": p.cost, "baseline_cost": p.baseline_cost, "buffer": p.buffer, "starts": p.starts})
        });
        let (headline, headline_i18n) = match l.plan.as_ref() {
            Some(p) => (p.headline.clone(), p.i18n.clone()),
            None => {
                let s = Said::new(Msg::new("heating.headline.planning"));
                (s.en.clone(), s.i18n("headline"))
            }
        };
        let midnight = now.with_timezone(&tz).date_naive().and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(tz).earliest()).map_or(now - Duration::hours(24), |t| t.with_timezone(&Utc));
        let done_today: Vec<Value> = crate::moves::between(&self.hub, midnight, now + Duration::minutes(1), Some("heating")).iter().map(|m| crate::moves::to_json(m, tz)).collect();
        json!({
            "configured": true, "mode": l.persist.mode.as_str(), "effective_mode": mode.as_str(), "headline": headline, "i18n": headline_i18n,
            "price": {"current": l.price_now, "unit": cfg.tariff.unit}, "tariff": {"price": l.price_now, "level": level, "unit": cfg.tariff.unit},
            "power_w": total_w.round(), "power_measured": measured_all,
            "today": {"date": l.today.date, "kwh": r2(l.today.kwh), "cost": r2(l.today.cost), "baseline_cost": r2(l.today.baseline_cost), "saved": r2((l.today.baseline_cost - l.today.cost).max(0.0)), "decisions": done_today},
            "sources": sources, "zones": zones, "plan": plan,
            "outdoor": l.outdoor,
            "dhw": self.dhw_status(&cfg, &l, now), "buffer": self.buffer_status(&cfg, &l), "starts_today": l.today.starts.values().sum::<u32>(),
        })
    }

    /// Compact per-room render data (`GET /api/heating/live`).
    pub fn live_view(&self) -> Value {
        let s = self.status();
        let zones: Vec<Value> = s["zones"]
            .as_array()
            .map(|zs| {
                zs.iter()
                    .map(|z| {
                        json!({"id": z["id"], "name": z["name"], "area_id": z["area_id"], "operative": z["operative"], "target": z["target"], "band": z["band"], "state": z["state"], "power_w": z["power_w"], "power_measured": z["power_measured"],
                        "emitters": z["emitters"].as_array().map(|es| es.iter().map(|e| json!({"id": e["id"], "kind": e["kind"], "on": e["on"], "level": e["level"], "power_w": e["power_w"], "entity_id": e["entity_id"]})).collect::<Vec<_>>()).unwrap_or_default()})
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sources: Vec<Value> = s["sources"].as_array().map(|ss| ss.iter().map(|x| json!({"id": x["id"], "on": x["on"], "power_w": x["power_w"], "stages_on": x["stages_on"], "stages": x["stages"], "flow_temp": x["flow_temp"]})).collect()).unwrap_or_default();
        let dhw: Vec<Value> = s["dhw"].as_array().map(|d| d.iter().map(|x| json!({"id": x["id"], "entity_id": x["entity_id"], "area_id": x["area_id"], "temperature": x["temperature"], "charging": x["charging"], "charge_level": x["charge_level"], "state": x["state"]})).collect()).unwrap_or_default();
        json!({"zones": zones, "sources": sources, "power_w": s["power_w"], "dhw": dhw, "buffer": s["buffer"], "updated": Utc::now().to_rfc3339()})
    }

    /// Handle `climate.*` services on `climate.heating_<zone>`.
    pub async fn handle_climate(&self, service: &str, entity: &str, data: &Map<String, Value>) -> anyhow::Result<()> {
        let cfg = self.config();
        let Some(z) = cfg.zones.iter().find(|z| zone_entity(&z.id) == entity) else { anyhow::bail!("{entity} is not a heating zone") };
        let now = Utc::now();
        {
            let mut l = self.live.lock();
            match service {
                "set_temperature" => {
                    let t = data.get("temperature").and_then(Value::as_f64).ok_or_else(|| anyhow::anyhow!("temperature required"))?;
                    drop(l);
                    let until = self.next_change(&z.id, now).map(|(t, _)| t).unwrap_or(now + Duration::hours(4));
                    l = self.live.lock();
                    l.persist.overrides.insert(z.id.clone(), (t.clamp(cfg.frost_temp, 28.0), until));
                    l.persist.zones_off.retain(|x| x != &z.id);
                }
                "set_hvac_mode" | "turn_on" | "turn_off" => {
                    let off = service == "turn_off" || data.get("hvac_mode").and_then(Value::as_str) == Some("off");
                    l.persist.zones_off.retain(|x| x != &z.id);
                    if off {
                        l.persist.zones_off.push(z.id.clone());
                    }
                }
                "set_preset_mode" => match data.get("preset_mode").and_then(Value::as_str).unwrap_or("") {
                    "boost" => {
                        l.persist.boost.insert(z.id.clone(), now + Duration::minutes(cfg.boost_minutes as i64));
                    }
                    p => {
                        l.persist.boost.remove(&z.id);
                        l.persist.overrides.remove(&z.id);
                        if let Some(m) = Mode::parse(p) {
                            if m != Mode::Home {
                                l.persist.mode = m;
                            }
                        }
                    }
                },
                _ => anyhow::bail!("climate.{service} is not supported by heating zones"),
            }
            l.need_replan = true;
        }
        self.save_persist();
        self.tick(now).await;
        Ok(())
    }
}

/// Seconds an occupancy binary_sensor has been "off" (None when occupied /
/// unknown), plus whether it is marked as a sleep room (`sleep_room` attribute).
pub(crate) fn vacant_for(hub: &Hub, entity: &str, now: DateTime<Utc>) -> Option<(f64, bool)> {
    let st = hub.states.get(entity)?;
    if st.state != "off" {
        return None;
    }
    let sleep = st.attributes.get("sleep_room").and_then(Value::as_bool).unwrap_or(false);
    Some(((now - st.last_changed).num_seconds() as f64, sleep))
}
