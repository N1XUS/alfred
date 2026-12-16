//! Live control loop: reads sensors, keeps the observer state of the thermal
//! model, learns, replans, and drives boilers / circuits / TRVs / electric
//! emitters. Publishes the `climate.heating_<zone>` entities and the glance
//! status (`GET /api/heating`, `heating.status`).

use super::config::*;
use super::learn::{Learned, ZoneSample};
use super::model::{HState, House, Inputs};
use super::planner::{self, Horizon, Plan, Policy, ZoneLine};
use super::said::Said;
use super::sim::horizon_for;
use super::tariff;
use crate::core::climate_schedule::{evaluate, Schedule};
use crate::core::{Attributes, Context, Event, Hub, State, Target};
use crate::i18n::Msg;
use chrono::{DateTime, Duration, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

mod account;
mod control;
mod status;
mod tanks;
mod tick;
mod zones;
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
    if let Some(e) = numbers
        .iter()
        .find(|e| obj(e).ends_with("external_temperature_input") || obj(e).ends_with("external_temperature") || obj(e).ends_with("external_sensor_temperature"))
    {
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
                i18n: d
                    .i18n
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|k| json!({ "key": k, "params": d.i18n.get("params").cloned().unwrap_or_else(|| json!({})) })),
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
        Arc::new(Self {
            hub,
            cfg: RwLock::new(cfg),
            learned: Mutex::new(learned),
            live: Mutex::new(live),
            wake: tokio::sync::Notify::new(),
            tick_lock: tokio::sync::Mutex::new(()),
        })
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
        if m == Mode::Home
            && l.away_since.is_some_and(|t| Utc::now() - t >= Duration::minutes(self.cfg.read().away_delay_min as i64))
            && !l.persist.disabled.iter().any(|d| d == "auto_away")
        {
            return Mode::Away;
        }
        m
    }

    fn sibling_entities(&self, entity: &str) -> Vec<String> {
        self.hub.registry.entity(entity).and_then(|e| e.device_id).map(|d| self.hub.registry.entities_of_device(&d)).unwrap_or_default()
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
