//! Live control of hot-water cylinders and the buffer tank: readings and the
//! tank-temperature estimate (element heaters without a sensor), draw / loss /
//! charge-rate learning, the per-tick charge decision with its safety rules,
//! outputs (element relay, coil switch or DHW setpoint, buffer charge pump,
//! distribution pump, mixing valve) and the `water_heater.<id>` entities.
//!
//! Fail-safe rules: a coil cylinder or the buffer with its sensor unavailable
//! stops charging; nothing is ever commanded above `max_c`; a charge that runs
//! longer than its watchdog pauses for an hour; an element relay that is
//! unavailable is left alone (no toggling into the void); the mixing valve
//! closes when its flow sensor fails or the flow exceeds `max_flow_c`.

use super::*;
use crate::integrations::heating::dhw::{self, Cyl, DhwPlan, JobKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DhwMode {
    /// Planned: ready before the peaks at the lowest cost.
    #[default]
    Eco,
    /// Kept hot all the time.
    Performance,
    Off,
}

impl DhwMode {
    pub fn parse(s: &str) -> Option<DhwMode> {
        Some(match s {
            "eco" | "auto" | "on" | "heat_pump" => DhwMode::Eco,
            "performance" | "high_demand" | "electric" => DhwMode::Performance,
            "off" => DhwMode::Off,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            DhwMode::Eco => "eco",
            DhwMode::Performance => "performance",
            DhwMode::Off => "off",
        }
    }
}

/// Element power above this = the element is heating (W).
const ELEMENT_ON_W: f64 = 50.0;
/// A re-heat within this long after the thermostat cut means water was drawn
/// (standing loss alone needs ~12 h to open a 6 °C thermostat hysteresis).
const DRAW_GAP_H: f64 = 6.0;
/// Outputs are not toggled faster than this (except for safety).
const MIN_TOGGLE_MIN: i64 = 5;
const WATCHDOG_PAUSE_MIN: i64 = 60;

pub fn dhw_entity(id: &str) -> String {
    format!("water_heater.{id}")
}

pub const BUFFER_ENTITY: &str = "sensor.heating_buffer_charge";
pub const STARTS_ENTITY: &str = "sensor.heating_boiler_starts_today";

#[derive(Debug, Clone, Default)]
pub struct DhwLive {
    pub temp: Option<f64>,
    /// `temp` is the energy-model estimate (no sensor).
    pub estimated: bool,
    pub sensor_failed: bool,
    /// Commanded on (relay / charge switch / raised setpoint).
    pub want: bool,
    /// The cylinder is taking heat now.
    pub heating: bool,
    /// The element's thermostat cut while the relay is on (or the estimate reached it).
    pub satisfied: bool,
    pub power_w: f64,
    pub reason: Said,
    /// Goal of the running charge (°C).
    pub goal: Option<f64>,
    pub legionella_active: bool,
    relay_on: Option<bool>,
    changed_at: Option<DateTime<Utc>>,
    relay_on_since: Option<DateTime<Utc>>,
    heat_since: Option<DateTime<Utc>>,
    watchdog_until: Option<DateTime<Utc>>,
    satisfied_at: Option<DateTime<Utc>>,
    /// Re-heat in progress: (previous cut, kWh so far, counted as a draw).
    reheat: Option<(DateTime<Utc>, f64, bool)>,
    recent: VecDeque<(DateTime<Utc>, f64)>,
    last_draw: Option<DateTime<Utc>>,
    rate_acc: Option<(DateTime<Utc>, f64)>,
    idle_acc: Option<(DateTime<Utc>, f64)>,
}

#[derive(Debug, Clone, Default)]
pub struct BufferLive {
    pub top: Option<f64>,
    pub bottom: Option<f64>,
    pub t_avg: Option<f64>,
    pub charging: bool,
    pub sensor_failed: bool,
    pub flow: Option<f64>,
    pub flow_target: Option<f64>,
    pub valve: Option<f64>,
    idle_acc: Option<(DateTime<Utc>, f64)>,
    mix_at: Option<DateTime<Utc>>,
}

/// Mixing valve (0–100 % number): integral step toward the flow target, 0.3 °C deadband.
pub fn mix_number_step(pos: f64, flow: f64, target: f64, dt_min: f64) -> f64 {
    let err = target - flow;
    if err.abs() < 0.3 {
        return pos.clamp(0.0, 100.0);
    }
    (pos + 1.5 * err * dt_min.clamp(0.0, 5.0)).clamp(0.0, 100.0)
}

/// 3-point mixing valve: `(open?, pulse seconds)` proportional to the error over the valve's span
/// (supply − return, °C), 0.5 °C deadband, at most a quarter stroke per step.
pub fn mix_three_point(flow: f64, target: f64, span_c: f64, run_time_s: f64) -> Option<(bool, f64)> {
    let err = target - flow;
    if err.abs() < 0.5 {
        return None;
    }
    let secs = (err.abs() / span_c.max(5.0) * run_time_s * 0.5).clamp(2.0, run_time_s / 4.0);
    Some((err > 0.0, secs))
}

/// The DHW plan's slot and job at `now` (plans align to step starts).
fn slot_now<'a>(p: &'a Plan, d: &'a DhwPlan, now: DateTime<Utc>) -> (bool, Option<&'a dhw::Job>) {
    let Some(start) = p.start else { return (false, None) };
    let step_s = (p.step_min * 60.0).max(60.0);
    let k = ((now - start).num_seconds() as f64 / step_s).floor();
    if k < 0.0 {
        return (false, None);
    }
    let k = k as usize;
    (d.slots.get(k).copied().unwrap_or(false), d.jobs.iter().find(|j| (j.from..j.to).contains(&k)))
}

enum Obs {
    Draw(String, usize, Option<f64>),
    Loss(String, f64),
    Rate(String, f64),
    Thermostat(String, f64),
    BufferLoss(f64),
}

impl Runtime {
    /// Read cylinders and the buffer, keep the estimates, learn.
    pub(super) fn read_tanks(&self, cfg: &HouseConfig, now: DateTime<Utc>, dt_h: f64) {
        let tz = self.tz();
        let learned = self.learned.lock().clone();
        let mut obs: Vec<Obs> = vec![];
        let mut l = self.live.lock();
        if l.dhw.len() != cfg.dhw.len() {
            l.dhw = vec![DhwLive::default(); cfg.dhw.len()];
        }
        let prev = l.last_tick;
        let how = (dhw::minute_of_week(now, tz) / 60) as usize;
        for (i, d) in cfg.dhw.iter().enumerate() {
            let c = Cyl::from_cfg(cfg, d, &learned);
            let measured = d.temp_sensor.as_deref().and_then(|e| num(&self.hub, e));
            let el = d.element.as_ref();
            let relay = el.and_then(|e| is_on(&self.hub, &e.entity_id));
            let power = el.and_then(|e| e.power_sensor.as_deref()).and_then(|p| num(&self.hub, p));
            let peaks = dhw::peak_times(d, learned.dhw.get(&d.id)).0;
            let crossed = prev.is_some_and(|p| {
                let (a, b) = (dhw::minute_of_week(p, tz), dhw::minute_of_week(now, tz));
                peaks.iter().any(|(wd, m)| {
                    let x = *wd as u32 * 1440 + m;
                    if a <= b {
                        x > a && x <= b
                    } else {
                        x > a || x <= b
                    }
                })
            });
            let dl = &mut l.dhw[i];
            dl.sensor_failed = d.temp_sensor.is_some() && measured.is_none();
            if relay == Some(true) && dl.relay_on != Some(true) {
                dl.relay_on_since = Some(now);
            }
            if relay != Some(true) {
                dl.relay_on_since = None;
                // Off: the element's state says nothing about the tank any more.
                dl.satisfied_at = None;
                dl.reheat = None;
            }
            dl.relay_on = relay;
            let was_heating = dl.heating;
            let est = dl.temp.unwrap_or(c.charged_c - 10.0);
            dl.heating = match el {
                Some(_) => relay == Some(true) && power.map_or(est < c.charged_c - 0.5, |w| w > ELEMENT_ON_W),
                None => dl.want,
            };
            dl.power_w = match el {
                Some(e) => power.unwrap_or(if dl.heating { e.power_kw * 1000.0 } else { 0.0 }),
                None => 0.0,
            };
            // Temperature: the sensor, else (element heaters) the energy model.
            match (measured, el) {
                (Some(t), _) => {
                    dl.temp = Some(t);
                    dl.estimated = false;
                }
                (None, Some(_)) => {
                    let mut t = if dl.heating { (est + dl.power_w / 1000.0 * dt_h / c.kwh_per_c).min(c.charged_c) } else { c.decay(est, dt_h) };
                    // Draws the element cannot reveal (relay off or no power meter) are expected at the peaks.
                    if crossed && !(relay == Some(true) && power.is_some()) {
                        t = (t - c.draw_drop_c).max(TANK_AMBIENT_C);
                    }
                    dl.temp = Some(t);
                    dl.estimated = true;
                }
                (None, None) => dl.temp = None,
            }
            // Element thermostat: cut (satisfied) / re-heat (a draw, or standing loss).
            let settled = dl.relay_on_since.is_some_and(|s| now - s >= Duration::minutes(2));
            if el.is_some() && power.is_some() && settled {
                if !dl.heating && (was_heating || dl.satisfied_at.is_none()) {
                    if dl.satisfied_at.is_none() {
                        if let Some(t) = measured {
                            obs.push(Obs::Thermostat(d.id.clone(), t));
                        }
                        if let Some((prev_cut, kwh, false)) = dl.reheat.take() {
                            let h = (now - prev_cut).num_seconds() as f64 / 3600.0;
                            if h > 0.5 {
                                obs.push(Obs::Loss(d.id.clone(), kwh / c.kwh_per_c / ((c.charged_c - TANK_AMBIENT_C) * h)));
                            }
                        }
                        dl.reheat = None;
                        dl.satisfied_at = Some(now);
                    }
                    if dl.estimated {
                        dl.temp = Some(c.charged_c);
                    }
                } else if dl.heating && !was_heating {
                    if let Some(cut) = dl.satisfied_at.take() {
                        let draw = (now - cut).num_seconds() as f64 / 3600.0 < DRAW_GAP_H;
                        if draw {
                            obs.push(Obs::Draw(d.id.clone(), how, None));
                        }
                        if dl.estimated {
                            dl.temp = dl.temp.map(|t| t.min(c.charged_c - 6.0));
                        }
                        dl.reheat = Some((cut, 0.0, draw));
                    }
                }
                if let Some(r) = dl.reheat.as_mut() {
                    r.1 += dl.power_w / 1000.0 * dt_h;
                }
            }
            dl.satisfied = match el {
                Some(_) => relay == Some(true) && settled && !dl.heating,
                None => false,
            };
            // With a sensor: draws, charge rate and standing loss.
            if let Some(t) = measured {
                dl.recent.push_back((now, t));
                while dl.recent.front().is_some_and(|(x, _)| now - *x > Duration::minutes(20)) {
                    dl.recent.pop_front();
                }
                let peak = dl.recent.iter().map(|x| x.1).fold(f64::NEG_INFINITY, f64::max);
                if !dl.heating && peak - t >= 2.0 && dl.last_draw.is_none_or(|x| now - x > Duration::minutes(45)) {
                    obs.push(Obs::Draw(d.id.clone(), how, Some(peak - t)));
                    dl.last_draw = Some(now);
                    dl.idle_acc = None;
                }
                if dl.heating {
                    match dl.rate_acc {
                        Some((t0, v0)) if now - t0 >= Duration::minutes(15) => {
                            obs.push(Obs::Rate(d.id.clone(), (t - v0) / ((now - t0).num_seconds() as f64 / 3600.0)));
                            dl.rate_acc = Some((now, t));
                        }
                        None => dl.rate_acc = Some((now, t)),
                        _ => {}
                    }
                    dl.idle_acc = None;
                } else {
                    dl.rate_acc = None;
                    match dl.idle_acc {
                        Some((t0, v0)) if now - t0 >= Duration::hours(2) => {
                            let h = (now - t0).num_seconds() as f64 / 3600.0;
                            if v0 - t < 3.0 && t > TANK_AMBIENT_C + 10.0 {
                                obs.push(Obs::Loss(d.id.clone(), -((t - TANK_AMBIENT_C) / (v0 - TANK_AMBIENT_C)).ln() / h));
                            }
                            dl.idle_acc = Some((now, t));
                        }
                        None if dl.last_draw.is_none_or(|x| now - x > Duration::hours(1)) => dl.idle_acc = Some((now, t)),
                        _ => {}
                    }
                }
            }
        }
        // Buffer.
        if let Some(b) = &cfg.buffer {
            let top = num(&self.hub, &b.top_sensor);
            let bottom = b.bottom_sensor.as_deref().and_then(|e| num(&self.hub, e));
            let flow = b.mixing.as_ref().and_then(|m| num(&self.hub, &m.flow_sensor));
            // Only a top sensor: a stratified tank averages a few degrees below its top.
            let avg = match (top, bottom) {
                (Some(t), Some(bt)) => Some((t + bt) / 2.0),
                (Some(t), None) => Some(t - 5.0),
                _ => None,
            };
            let drawing = l.house.as_ref().is_some_and(|h| (0..h.emitters.len()).any(|i| h.on_buffer(i) && l.u.get(i).copied().unwrap_or(0.0) > 0.5));
            let bl = &mut l.buffer;
            bl.top = top;
            bl.bottom = bottom;
            bl.t_avg = avg;
            bl.flow = flow;
            bl.sensor_failed = top.is_none();
            match (avg, bl.charging || drawing) {
                (Some(t), false) => match bl.idle_acc {
                    Some((t0, v0)) if now - t0 >= Duration::hours(2) => {
                        let h = (now - t0).num_seconds() as f64 / 3600.0;
                        if t > TANK_AMBIENT_C + 10.0 && v0 > t {
                            obs.push(Obs::BufferLoss(-((t - TANK_AMBIENT_C) / (v0 - TANK_AMBIENT_C)).ln() / h));
                        }
                        bl.idle_acc = Some((now, t));
                    }
                    None => bl.idle_acc = Some((now, t)),
                    _ => {}
                },
                _ => bl.idle_acc = None,
            }
            if let (Some(t), Some(st)) = (avg, l.st.as_mut()) {
                st.buffer_t = t;
            }
        }
        drop(l);
        if obs.is_empty() || self.live.lock().persist.disabled.iter().any(|d| d == "learning") {
            return;
        }
        let mut learned = self.learned.lock();
        for o in obs {
            match o {
                Obs::Draw(id, h, drop) => learned.dhw.entry(id).or_default().observe_draw(h, drop),
                Obs::Loss(id, k) => learned.dhw.entry(id).or_default().observe_loss(k),
                Obs::Rate(id, r) => learned.dhw.entry(id).or_default().observe_rate(r),
                Obs::Thermostat(id, t) => learned.dhw.entry(id).or_default().observe_thermostat(t),
                Obs::BufferLoss(k) => learned.observe_buffer_loss(k),
            }
        }
    }

    /// Plan every cylinder over the horizon and reserve their load in it.
    pub(super) fn plan_dhw(&self, cfg: &HouseConfig, learned: &Learned, hz: &mut Horizon, tz: Tz, mode: Mode, now: DateTime<Utc>) -> (Vec<Cyl>, Vec<DhwPlan>) {
        let l = self.live.lock();
        let cyls: Vec<Cyl> = cfg.dhw.iter().map(|d| Cyl::from_cfg(cfg, d, learned)).collect();
        let mut used = vec![0.0; hz.steps()];
        let mut plans = vec![];
        for (i, (d, c)) in cfg.dhw.iter().zip(&cyls).enumerate() {
            let m = l.persist.dhw_mode.get(&d.id).copied().unwrap_or_default();
            let t0 = l.dhw.get(i).and_then(|x| x.temp).unwrap_or(c.charged_c - 10.0);
            let boost = l.persist.dhw_boost.get(&d.id).is_some_and(|t| now < *t);
            let ready = if m == DhwMode::Eco && mode != Mode::Vacation {
                dhw::ready_steps(&dhw::peak_times(d, learned.dhw.get(&d.id)).0, &hz.times, tz)
            } else {
                vec![]
            };
            let leg = if m == DhwMode::Off { None } else { dhw::legionella_window(d, &hz.times, tz, l.persist.legionella_done.get(&d.id).copied()) };
            let mut p = dhw::plan_cylinder(c, t0, hz, &ready, leg, boost.then_some(JobKind::Boost), &mut used, cfg.max_power_kw);
            if m == DhwMode::Off {
                p.slots.iter_mut().for_each(|s| *s = false);
                p.jobs.clear();
            }
            plans.push(p);
        }
        drop(l);
        dhw::apply(&cyls, &plans, hz, cfg.sources.len());
        (cyls, plans)
    }

    /// Decide every cylinder's output now (plan + immediate rules + safety).
    pub(super) fn dhw_decide(&self, cfg: &HouseConfig, now: DateTime<Utc>, mode: Mode) {
        let learned = self.learned.lock().clone();
        let tz = self.tz();
        let mut notes = vec![];
        let mut save = false;
        let mut l = self.live.lock();
        let plan = l.plan.clone();
        for (i, d) in cfg.dhw.iter().enumerate() {
            let c = Cyl::from_cfg(cfg, d, &learned);
            let m = l.persist.dhw_mode.get(&d.id).copied().unwrap_or_default();
            let boost = l.persist.dhw_boost.get(&d.id).is_some_and(|t| now < *t);
            let target = if d.element.is_some() { c.charged_c } else { l.persist.dhw_target.get(&d.id).copied().unwrap_or(d.target_c).min(d.max_c) };
            let dp = plan.as_ref().and_then(|p| p.dhw.iter().find(|x| x.id == d.id).map(|x| (p, x)));
            let (slot, job) = dp.map(|(p, x)| slot_now(p, x, now)).unwrap_or((false, None));
            let job = job.cloned();
            let dl = &mut l.dhw[i];
            let t = dl.temp;
            let reached = |goal: f64, dl: &DhwLive| if d.element.is_some() { dl.satisfied } else { t.is_some_and(|t| t >= goal - 0.5) };
            if slot && job.as_ref().is_some_and(|j| j.kind == JobKind::Legionella) {
                dl.legionella_active = true;
            }
            let mut done_leg = false;
            if dl.legionella_active && reached(c.legionella_c, dl) {
                dl.legionella_active = false;
                done_leg = true;
            }
            let boost_done = boost && reached(target, dl) && (d.element.is_none() || dl.want);
            let max_min = d.max_charge_min.unwrap_or_else(|| (2.0 * c.hours(10.0, c.charged_c.max(c.legionella_c)) * 60.0).max(60.0));
            let at = |k: usize| plan.as_ref().and_then(|p| p.start).map(|s| s + Duration::seconds((k as f64 * p_step(&plan)) as i64));
            let hm = |k: usize| at(k).map(|t| t.with_timezone(&tz).format("%H:%M").to_string()).unwrap_or_default();
            let iso = |k: usize| at(k).map(|t| t.with_timezone(&tz).to_rfc3339());
            let say = |key: &'static str| Said::new(Msg::new(key));
            let sensor_missing = d.element.is_none() && t.is_none();
            let too_hot = !dl.estimated && t.is_some_and(|t| t >= d.max_c);
            let paused = dl.watchdog_until.is_some_and(|w| now < w);
            let (mut want, mut reason, mut goal) = if m == DhwMode::Off {
                (false, say("heating.dhw.off"), target)
            } else if paused {
                (false, say("heating.dhw.watchdog"), target)
            } else if sensor_missing {
                (false, say("heating.dhw.no_sensor"), target)
            } else if too_hot {
                (false, Said::new(Msg::new("heating.dhw.at_limit").p("temp", d.max_c.round())), target)
            } else if dl.legionella_active {
                (true, Said::new(Msg::new("heating.dhw.legionella").p("temp", c.legionella_c.round())), c.legionella_c)
            } else if boost && !boost_done {
                (true, say("heating.dhw.boost"), target)
            } else if t.is_some_and(|t| t < d.min_c) {
                (true, Said::new(Msg::new("heating.dhw.top_up").p("temp", d.min_c.round())), target)
            } else if m == DhwMode::Performance {
                let w = t.is_some_and(|t| t < target - 5.0) || (dl.want && !reached(target, dl));
                (w, say("heating.dhw.performance"), target)
            } else if slot && mode != Mode::Vacation {
                let why = match job.as_ref() {
                    Some(j) if j.kind == JobKind::Peak => {
                        let m = Msg::new("heating.dhw.peak").p("to", iso(j.to)).p("peak", j.ready.and_then(iso).or_else(|| iso(j.to)));
                        Said::with_en(m, &[("to", json!(hm(j.to))), ("peak", json!(j.ready.map(hm).unwrap_or_default()))])
                    }
                    _ => say("heating.dhw.planned"),
                };
                (true, why, target)
            } else {
                let next = dp.and_then(|(p, x)| {
                    let k0 = p.start.map(|s| ((now - s).num_seconds() as f64 / p_step(&plan)).floor().max(0.0) as usize).unwrap_or(0);
                    x.jobs.iter().find(|j| j.from > k0).map(|j| j.from)
                });
                (
                    false,
                    next.map_or_else(
                        || say("heating.dhw.ready"),
                        |k| Said::with_en(Msg::new("heating.dhw.ready_next").p("at", iso(k)), &[("at", json!(hm(k)))]),
                    ),
                    target,
                )
            };
            // A coil charge ends at its goal; an element heater's thermostat ends it on its own.
            if want && d.element.is_none() && reached(goal, dl) {
                want = false;
                reason = Said::new(Msg::new("heating.dhw.charged").p("temp", t.unwrap_or(goal).round()));
            }
            let safety = m == DhwMode::Off || paused || sensor_missing || too_hot;
            if want != dl.want && !safety && dl.changed_at.is_some_and(|x| now - x < Duration::minutes(MIN_TOGGLE_MIN)) {
                want = dl.want;
            }
            // Watchdog: heating continuously for too long.
            if dl.heating {
                let since = *dl.heat_since.get_or_insert(now);
                if now - since >= Duration::minutes(max_min as i64) {
                    dl.watchdog_until = Some(now + Duration::minutes(WATCHDOG_PAUSE_MIN));
                    dl.heat_since = None;
                    want = false;
                    reason = say("heating.dhw.watchdog");
                    notes.push(Msg::new("heating.notify.dhw_watchdog.message").p("name", d.name.clone()).p("min", max_min.round()));
                }
            } else {
                dl.heat_since = None;
            }
            if want != dl.want {
                dl.changed_at = Some(now);
            }
            dl.want = want;
            dl.reason = reason;
            goal = goal.min(d.max_c);
            dl.goal = want.then_some(goal);
            if done_leg {
                l.persist.legionella_done.insert(d.id.clone(), now);
                save = true;
            }
            if boost_done {
                l.persist.dhw_boost.remove(&d.id);
                save = true;
            }
        }
        drop(l);
        if save {
            self.save_persist();
        }
        for n in notes {
            self.hub.notify_msg(Msg::new("heating.notify.dhw_watchdog.title"), n);
        }
    }

    /// Per source: a coil cylinder (switch control) is charging; and whether it has priority.
    pub(super) fn coil_demand(&self, cfg: &HouseConfig) -> (Vec<Option<f64>>, Vec<bool>) {
        let l = self.live.lock();
        let mut goal = vec![None; cfg.sources.len()];
        let mut busy = vec![false; cfg.sources.len()];
        for (i, d) in cfg.dhw.iter().enumerate() {
            let Some(si) = d.source.as_deref().and_then(|s| cfg.sources.iter().position(|x| x.id == s)) else { continue };
            let Some(g) = l.dhw.get(i).and_then(|x| x.goal) else { continue };
            if d.control == DhwControl::Switch {
                goal[si] = Some(goal[si].map_or(g, |x: f64| x.max(g)));
                busy[si] |= d.priority;
            }
        }
        (goal, busy)
    }

    /// Model inputs now: element load against the cap, coil priority, planned buffer charge (if safe).
    pub(super) fn tank_inputs(&self, cfg: &HouseConfig, hz: &Horizon) -> Inputs {
        let (_, busy) = self.coil_demand(cfg);
        let mut l = self.live.lock();
        let reserved: f64 =
            cfg.dhw.iter().zip(&l.dhw).filter(|(d, x)| d.element.is_some() && x.want).map(|(d, _)| d.element.as_ref().map_or(0.0, |e| e.power_kw)).sum();
        let planned = l.plan.as_ref().is_some_and(|p| {
            let slots = planner::shift_slots(p, hz).unwrap_or_default();
            p.vars.iter().position(|v| *v == planner::Var::Buffer).is_some_and(|i| slots.get(i).and_then(|s| s.first()).copied().unwrap_or(false))
        });
        let charge = match &cfg.buffer {
            Some(b) => {
                let si = cfg.sources.iter().position(|s| s.id == b.source);
                // A fuel burner keeps going until the tank is full (one long burn). Stop 2° short of the
                // limit; never on a failed top sensor; hot-water priority first.
                let burn = l.buffer.charging && si.is_some_and(|si| cfg.sources[si].kind == SourceKind::GasBoiler);
                (planned || burn) && !l.buffer.sensor_failed && l.buffer.top.is_some_and(|t| t < b.max_c - 2.0) && !si.is_some_and(|si| busy[si])
            }
            None => false,
        };
        l.buffer.charging = charge;
        Inputs { buffer_charge: charge, reserved_kw: reserved, source_busy: busy }
    }

    /// Drive cylinders, buffer pumps and the mixing valve.
    pub(super) async fn execute_tanks(&self, cfg: &HouseConfig, now: DateTime<Utc>, u: &[f64], outdoor: f64) {
        let outs: Vec<(bool, f64)> = {
            let l = self.live.lock();
            cfg.dhw.iter().enumerate().map(|(i, d)| l.dhw.get(i).map_or((false, d.min_c), |x| (x.want, x.goal.unwrap_or(d.target_c)))).collect()
        };
        for (d, (want, goal)) in cfg.dhw.iter().zip(outs) {
            let off = self.live.lock().persist.dhw_mode.get(&d.id) == Some(&DhwMode::Off);
            match (&d.element, d.control) {
                (Some(e), _) => {
                    // Unavailable relay: leave it (it restores ON by itself on power return).
                    if is_on(&self.hub, &e.entity_id).is_some() {
                        self.switch(&e.entity_id, want).await;
                    }
                }
                (None, DhwControl::Switch) => {
                    if let Some(s) = d.entity_id.as_deref() {
                        self.switch(s, want).await;
                    }
                }
                (None, DhwControl::Setpoint) => {
                    if let Some(n) = d.entity_id.as_deref() {
                        // Not charging = the boiler keeps min_c on its own (fail-safe if Alfred stops).
                        self.set_number(n, r1(if want { goal.min(d.max_c) } else { d.min_c }), 1800).await;
                    }
                    if let Some(en) = d.enable_entity.as_deref() {
                        self.switch(en, !off).await;
                    }
                }
            }
        }
        let Some(b) = &cfg.buffer else { return };
        let Some(house) = self.live.lock().house.clone() else { return };
        let charging = self.live.lock().buffer.charging;
        if let Some(e) = b.charge_entity.as_deref() {
            self.switch(e, charging).await;
        }
        let open = (0..house.emitters.len()).any(|i| house.on_buffer(i) && u.get(i).copied().unwrap_or(0.0) > 0.5);
        if let Some(p) = b.pump.as_deref() {
            self.switch(p, open).await;
        }
        let Some(m) = &b.mixing else { return };
        let (flow, top, last) = {
            let l = self.live.lock();
            (l.buffer.flow, l.buffer.top, l.buffer.mix_at)
        };
        let zones: Vec<f64> = cfg.circuits.iter().filter(|c| b.draws(c)).flat_map(|c| c.zones.iter()).filter_map(|z| cfg.zone(z).map(|z| z.ideal)).collect();
        let room = zones.iter().copied().fold(20.0, f64::max);
        let curve = m.curve();
        let target = (curve.offset + curve.slope * (room - outdoor)).clamp(m.min_flow_c, m.max_flow_c);
        let dt_min = last.map_or(1.0, |t| (now - t).num_seconds() as f64 / 60.0);
        let pos = m.entity_id.as_deref().and_then(|e| num(&self.hub, e)).unwrap_or(0.0);
        let fail = flow.is_none_or(|f| f > m.max_flow_c);
        let mut new_pos = None;
        match m.actuator {
            MixActuator::Number => {
                let p = if fail || !open { 0.0 } else { mix_number_step(pos, flow.unwrap_or(target), target, dt_min) };
                if let Some(e) = m.entity_id.as_deref() {
                    self.set_number(e, p.round(), 1800).await;
                }
                new_pos = Some(p);
            }
            MixActuator::ThreePoint => {
                if let (Some(o), Some(c)) = (m.open_entity.as_deref(), m.close_entity.as_deref()) {
                    // Pulses at most once a minute (the tick); a failure closes fully, every 5 min.
                    let step = if fail {
                        last.is_none_or(|t| now - t >= Duration::minutes(5)).then_some((false, m.run_time_s))
                    } else if open {
                        flow.and_then(|f| mix_three_point(f, target, top.map_or(20.0, |t| t - f + 5.0), m.run_time_s))
                    } else {
                        None
                    };
                    if let Some((up, secs)) = step {
                        self.pulse(if up { o } else { c }, if up { c } else { o }, secs);
                    }
                }
            }
        }
        let mut l = self.live.lock();
        l.buffer.flow_target = open.then_some(r1(target));
        l.buffer.valve = new_pos;
        l.buffer.mix_at = Some(now);
    }

    /// Drive one 3-point relay for `secs` (the other one off first, never both on).
    fn pulse(&self, on: &str, other: &str, secs: f64) {
        if let Some(e) = [on, other].into_iter().find(|e| !crate::integrations::heat_source(e)) {
            tracing::warn!("heating: {e} is not a device heating may switch");
            return;
        }
        let (hub, ctx, on, other) = (self.hub.clone(), self.ctx(), on.to_owned(), other.to_owned());
        tokio::spawn(async move {
            let dom = |e: &str| e.split('.').next().unwrap_or("switch").to_owned();
            let (d_on, d_other) = (dom(&on), dom(&other));
            if let Err(e) = hub.call_service(&d_other, "turn_off", Target::entities([other.as_str()]), Map::new(), ctx.clone()).await {
                tracing::warn!("heating: mixing valve {other}: {e:#}");
                return;
            }
            if hub.call_service(&d_on, "turn_on", Target::entities([on.as_str()]), Map::new(), ctx.clone()).await.is_ok() {
                tokio::time::sleep(crate::integrations::secs_clamped(secs, 0.0, 3600.0)).await;
            }
            let _ = hub.call_service(&d_on, "turn_off", Target::entities([on.as_str()]), Map::new(), ctx).await;
        });
    }

    /// Cylinder status rows (also the `water_heater` attributes).
    pub(super) fn dhw_status(&self, cfg: &HouseConfig, l: &Live, now: DateTime<Utc>) -> Vec<Value> {
        let tz = self.tz();
        let learned = self.learned.lock().clone();
        cfg.dhw
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let c = Cyl::from_cfg(cfg, d, &learned);
                let x = l.dhw.get(i).cloned().unwrap_or_default();
                let m = l.persist.dhw_mode.get(&d.id).copied().unwrap_or_default();
                let target = if d.element.is_some() { c.charged_c } else { l.persist.dhw_target.get(&d.id).copied().unwrap_or(d.target_c) };
                let dp = l.plan.as_ref().and_then(|p| p.dhw.iter().find(|x| x.id == d.id).map(|x| (p, x)));
                let at = |p: &Plan, k: usize| p.start.map(|s| s + Duration::seconds((k as f64 * p.step_min * 60.0) as i64));
                let k0 = dp.and_then(|(p, _)| p.start.map(|s| ((now - s).num_seconds() as f64 / (p.step_min * 60.0)).floor().max(0.0) as usize)).unwrap_or(0);
                let next = dp.and_then(|(p, x)| {
                    x.jobs.iter().find(|j| j.to > k0).and_then(|j| {
                        Some(
                            json!({"from": at(p, j.from)?.with_timezone(&tz).to_rfc3339(), "to": at(p, j.to)?.with_timezone(&tz).to_rfc3339(), "kind": j.kind}),
                        )
                    })
                });
                let ready = dp.and_then(|(p, x)| x.ready.iter().find(|r| **r > k0).and_then(|r| at(p, *r))).map(|t| t.with_timezone(&tz).to_rfc3339());
                let state = if m == DhwMode::Off {
                    "off"
                } else if x.want && (x.heating || d.element.is_none()) {
                    "charging"
                } else if x.temp.is_some_and(|t| t >= c.ready_c) {
                    "ready"
                } else {
                    "idle"
                };
                let level = x.temp.map(|t| r2(((t - d.min_c + 10.0) / (target - d.min_c + 10.0)).clamp(0.0, 1.0)));
                json!({
                    "id": d.id, "name": d.name, "area_id": d.area_id, "entity_id": dhw_entity(&d.id),
                    "temperature": x.temp.map(r1), "estimated": x.estimated, "sensor_failed": x.sensor_failed,
                    "target": r1(target), "min": d.min_c, "max": d.max_c, "volume_l": d.volume_l,
                    "heat_source": if d.element.is_some() { "element" } else { "boiler" },
                    "mode": m.as_str(), "state": state, "charging": x.want, "heating": x.heating, "charge_level": level,
                    "reason": x.reason.en, "i18n": x.reason.i18n("reason"), "next_charge": next, "ready_by": ready, "legionella_active": x.legionella_active,
                    "legionella_done": l.persist.legionella_done.get(&d.id).map(|t| t.to_rfc3339()),
                    "peaks": dhw::peak_times(d, learned.dhw.get(&d.id)).1,
                    "power_w": x.power_w.round(), "today_kwh": r2(l.today.dhw_kwh.get(&d.id).copied().unwrap_or(0.0)),
                })
            })
            .collect()
    }

    pub(super) fn buffer_status(&self, cfg: &HouseConfig, l: &Live) -> Value {
        let Some(b) = &cfg.buffer else { return Value::Null };
        let x = &l.buffer;
        json!({
            "name": b.name, "area_id": b.area_id, "entity_id": BUFFER_ENTITY,
            "charge_pct": x.t_avg.map(|t| (b.charge_frac(t) * 100.0).round()), "kwh": x.t_avg.map(|t| r1(b.stored_kwh(t))),
            "top": x.top.map(r1), "bottom": x.bottom.map(r1), "charging": x.charging, "sensor_failed": x.sensor_failed,
            "min_useful": b.min_useful_c, "max": b.max_c, "flow": x.flow.map(r1), "flow_target": x.flow_target, "valve": x.valve.map(r1),
        })
    }

    /// `water_heater.<id>`, `sensor.heating_buffer_charge`, `sensor.heating_boiler_starts_today`.
    pub(super) fn publish_tanks(&self, cfg: &HouseConfig, l: &Live, now: DateTime<Utc>) {
        let ctx = || {
            let mut c = Context::new();
            c.id = format!("{CTX_PREFIX}{}", c.id);
            c
        };
        for (d, s) in cfg.dhw.iter().zip(self.dhw_status(cfg, l, now)) {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(d.name));
            a.insert("current_temperature".into(), s["temperature"].clone());
            a.insert("temperature".into(), s["target"].clone());
            a.insert("min_temp".into(), json!(d.min_c));
            a.insert("max_temp".into(), json!(d.max_c));
            a.insert("operation_mode".into(), s["mode"].clone());
            a.insert("operation_list".into(), json!(["eco", "performance", "off"]));
            a.insert("target_temp_step".into(), json!(1));
            for k in [
                "state",
                "charging",
                "heating",
                "estimated",
                "charge_level",
                "next_charge",
                "ready_by",
                "reason",
                "power_w",
                "volume_l",
                "heat_source",
                "legionella_done",
            ] {
                a.insert(if k == "state" { "dhw_state".into() } else { k.into() }, s[k].clone());
            }
            a.insert("icon".into(), json!("mdi:water-boiler"));
            self.hub.set_state(&dhw_entity(&d.id), s["mode"].as_str().unwrap_or("eco"), a, ctx());
        }
        if let Some(b) = &cfg.buffer {
            let s = self.buffer_status(cfg, l);
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} charge", b.name)));
            a.insert("unit_of_measurement".into(), json!("%"));
            a.insert("state_class".into(), json!("measurement"));
            a.insert("icon".into(), json!("mdi:storage-tank"));
            for k in ["kwh", "top", "bottom", "charging", "flow", "flow_target", "valve"] {
                a.insert(k.into(), s[k].clone());
            }
            let v = s["charge_pct"].as_f64().map_or("unknown".to_string(), |v| format!("{v:.0}"));
            self.hub.set_state(BUFFER_ENTITY, &v, a, ctx());
        }
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!("Boiler starts today"));
        a.insert("state_class".into(), json!("total_increasing"));
        a.insert("icon".into(), json!("mdi:fire-circle"));
        a.insert("per_source".into(), json!(l.today.starts));
        self.hub.set_state(STARTS_ENTITY, &l.today.starts.values().sum::<u32>().to_string(), a, ctx());
    }

    /// `water_heater.*` services on the cylinders.
    pub async fn handle_water_heater(&self, service: &str, entity: &str, data: &Map<String, Value>) -> anyhow::Result<()> {
        let cfg = self.config();
        let Some(d) = cfg.dhw.iter().find(|d| dhw_entity(&d.id) == entity) else { anyhow::bail!("{entity} is not a heating hot-water cylinder") };
        {
            let mut l = self.live.lock();
            match service {
                "set_operation_mode" => {
                    let m = data
                        .get("operation_mode")
                        .and_then(Value::as_str)
                        .and_then(DhwMode::parse)
                        .ok_or_else(|| anyhow::anyhow!("operation_mode must be eco, performance or off"))?;
                    l.persist.dhw_mode.insert(d.id.clone(), m);
                }
                "turn_on" => {
                    l.persist.dhw_mode.insert(d.id.clone(), DhwMode::Eco);
                }
                "turn_off" => {
                    l.persist.dhw_mode.insert(d.id.clone(), DhwMode::Off);
                }
                "set_temperature" => {
                    if d.element.is_some() {
                        anyhow::bail!("{} is an electric water heater: its own thermostat sets the temperature", d.name);
                    }
                    let t = data.get("temperature").and_then(Value::as_f64).ok_or_else(|| anyhow::anyhow!("temperature required"))?;
                    l.persist.dhw_target.insert(d.id.clone(), t.clamp(d.min_c + 1.0, d.max_c));
                }
                _ => anyhow::bail!("water_heater.{service} is not supported by heating cylinders"),
            }
            l.need_replan = true;
        }
        self.save_persist();
        self.tick(Utc::now()).await;
        Ok(())
    }

    /// "Hot water now": charge to target now (one cylinder or all).
    pub async fn hot_water_now(&self, id: Option<&str>) -> anyhow::Result<Value> {
        let cfg = self.config();
        let ids: Vec<String> = match id {
            Some(x) => {
                vec![cfg.dhw.iter().find(|d| d.id == x || d.name.eq_ignore_ascii_case(x) || dhw_entity(&d.id) == x).map(|d| d.id.clone()).ok_or_else(|| {
                    anyhow::anyhow!("unknown cylinder '{x}' (one of: {})", cfg.dhw.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(", "))
                })?]
            }
            None => cfg.dhw.iter().map(|d| d.id.clone()).collect(),
        };
        if ids.is_empty() {
            anyhow::bail!("no hot-water cylinder is configured (heating.set_dhw)");
        }
        let learned = self.learned.lock().clone();
        let now = Utc::now();
        let mut until = now;
        {
            let mut l = self.live.lock();
            for id in &ids {
                let Some(d) = cfg.dhw.iter().find(|d| &d.id == id) else { continue };
                let c = Cyl::from_cfg(&cfg, d, &learned);
                // Long enough to charge from cold; it ends earlier once the cylinder is hot.
                let u = now + Duration::minutes((c.hours(15.0, c.charged_c) * 1.3 * 60.0).max(30.0) as i64);
                until = until.max(u);
                l.persist.dhw_boost.insert(id.clone(), u);
                l.persist.dhw_mode.entry(id.clone()).and_modify(|m| {
                    if *m == DhwMode::Off {
                        *m = DhwMode::Eco
                    }
                });
            }
            l.need_replan = true;
        }
        self.save_persist();
        self.tick(now).await;
        Ok(json!({"charging": ids, "until": until.to_rfc3339()}))
    }
}

fn p_step(plan: &Option<Plan>) -> f64 {
    plan.as_ref().map_or(1800.0, |p| (p.step_min * 60.0).max(60.0))
}
