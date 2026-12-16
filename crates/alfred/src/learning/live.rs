//! Incremental (O(1) per event) learned context: occupancy evidence per area,
//! the house state machine, unusual-activity detection and adaptive thresholds.

use super::journal::*;
use super::topology::{fmt_minute, Role, Topology};
use super::train::{is_activity, Trained};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum House {
    Home,
    Away,
    Sleeping,
    Waking,
    Evening,
}

impl House {
    pub fn as_str(self) -> &'static str {
        match self {
            House::Home => "home",
            House::Away => "away",
            House::Sleeping => "sleeping",
            House::Waking => "waking",
            House::Evening => "evening",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HouseState {
    pub state: House,
    pub since: u32,
    pub confidence: f32,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
struct AreaEv {
    last_t: u32,
    last_ent: String,
    weight: f32,
    /// Entities currently giving continuous evidence (motion on, media playing).
    continuous: BTreeMap<String, f32>,
}

/// Learns a 1-D threshold separating "user acted" (positives) from "user
/// didn't" (negatives) samples, e.g. illuminance when lights get switched on
/// manually vs when someone walks in and leaves them off.
#[derive(Debug, Clone, Default)]
pub struct ThresholdLearner {
    /// true: positive when value ≥ threshold (humidity); false: when below (darkness).
    pub above: bool,
    pub pos: VecDeque<f32>,
    pub neg: VecDeque<f32>,
    pub sensor: String,
    pub actuator: String,
    cached: Option<Option<(f32, f32)>>,
}

const POS_CAP: usize = 120;
const NEG_CAP: usize = 240;

impl ThresholdLearner {
    pub fn add(&mut self, positive: bool, v: f32) {
        if !v.is_finite() {
            return;
        }
        let (q, cap) = if positive { (&mut self.pos, POS_CAP) } else { (&mut self.neg, NEG_CAP) };
        if q.len() >= cap {
            q.pop_front();
        }
        q.push_back(v);
        self.cached = None;
    }

    /// (threshold, training accuracy) once both classes have ≥ 5 samples.
    pub fn threshold(&mut self) -> Option<(f32, f32)> {
        if let Some(c) = self.cached {
            return c;
        }
        let r = self.compute();
        self.cached = Some(r);
        r
    }

    fn compute(&self) -> Option<(f32, f32)> {
        if self.pos.len() < 5 || self.neg.len() < 5 {
            return None;
        }
        // (value, is_pos) sorted; scan every split.
        let mut all: Vec<(f32, bool)> = self.pos.iter().map(|v| (*v, true)).chain(self.neg.iter().map(|v| (*v, false))).collect();
        all.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let n = all.len();
        let (np, nn) = (self.pos.len(), self.neg.len());
        // Weighted error so the classes count equally.
        let (wp, wn) = (1.0 / np as f32, 1.0 / nn as f32);
        let (mut below_pos, mut below_neg) = (0usize, 0usize);
        let mut best = (f32::MAX, 0usize, 0usize);
        for i in 0..=n {
            if i > 0 {
                if all[i - 1].1 {
                    below_pos += 1;
                } else {
                    below_neg += 1;
                }
                if i < n && all[i].0 == all[i - 1].0 {
                    continue;
                }
            }
            // Split between i-1 and i: "below" = all[..i].
            let err = if self.above { below_pos as f32 * wp + (nn - below_neg) as f32 * wn } else { (np - below_pos) as f32 * wp + below_neg as f32 * wn };
            if err < best.0 - 1e-6 {
                best = (err, i, i);
            } else if (err - best.0).abs() <= 1e-6 && best.2 + 1 == i {
                best.2 = i;
            }
        }
        let split = |i: usize| -> f32 {
            match (i.checked_sub(1).map(|j| all[j].0), all.get(i).map(|x| x.0)) {
                (Some(a), Some(b)) => (a + b) / 2.0,
                (Some(a), None) => a,
                (None, Some(b)) => b,
                _ => 0.0,
            }
        };
        let thr = (split(best.1) + split(best.2)) / 2.0;
        Some((thr, 1.0 - best.0 / 2.0))
    }
}

#[derive(Debug, Clone)]
pub struct Unusual {
    pub since: u32,
    pub last: u32,
    pub reason: String,
    pub area: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Output {
    pub entity_id: String,
    pub name: String,
    pub state: String,
    pub confidence: f32,
    pub explanation: String,
    pub learned_from: Vec<String>,
    pub area: Option<String>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub extra: Value,
}

#[derive(Debug, Default)]
pub struct Live {
    /// entity → (time, state code, value) of the last journaled event.
    pub last: HashMap<String, (u32, u16, f32)>,
    areas: HashMap<String, AreaEv>,
    persons: BTreeMap<String, bool>,
    last_door: Option<u32>,
    pub last_activity: u32,
    last_activity_area: Option<String>,
    recent: VecDeque<(u32, Option<String>)>,
    pub last_burst: u32,
    pub house: Option<HouseState>,
    pub unusual: Option<Unusual>,
    pub thresholds: BTreeMap<String, ThresholdLearner>,
    pending_neg: Vec<(String, u32, f32)>,
    last_neg: HashMap<String, u32>,
    fan_off_since: HashMap<String, u32>,
    pub now: u32,
}

fn conf(x: f32) -> f32 {
    (x.clamp(0.0, 1.0) * 100.0).round() / 100.0
}

impl Live {
    fn area_value(&self, topo: &Topology, area: &str, role: Role, now: u32, max_age: u32) -> Option<(String, f32)> {
        topo.in_area(area, role)
            .into_iter()
            .filter_map(|e| self.last.get(&e.entity_id).filter(|l| now.saturating_sub(l.0) <= max_age && l.2.is_finite()).map(|l| (e.entity_id.clone(), l.2)))
            .next()
    }

    fn lights_off(&self, topo: &Topology, area: &str) -> bool {
        topo.in_area(area, Role::Light).iter().all(|l| self.last.get(&l.entity_id).is_none_or(|x| x.1 != ST_ON))
    }

    /// Ingest one event. `entity_id` is the name of `ev.e`.
    pub fn ingest(&mut self, ev: &Ev, entity_id: &str, topo: &Topology, trained: &Trained) {
        self.now = self.now.max(ev.t);
        let Some(info) = topo.info(entity_id) else {
            self.last.insert(entity_id.to_owned(), (ev.t, ev.s, ev.v));
            return;
        };
        let role = info.role;
        let area = info.area.clone();
        let prev = self.last.insert(entity_id.to_owned(), (ev.t, ev.s, ev.v));
        let prev_s = prev.map(|p| p.1);
        self.flush_pending(ev.t);

        if role == Role::Presence && topo.persons().iter().any(|p| p == entity_id) && ev.s != ST_UNAVAILABLE && ev.s != ST_UNKNOWN {
            self.persons.insert(entity_id.to_owned(), ev.s == ST_HOME);
        }
        // Adaptive thresholds.
        if let Some(a) = &area {
            match role {
                Role::Light if ev.c.is_human() && ev.s == ST_ON && prev_s != Some(ST_ON) => {
                    if let Some((sensor, lux)) = self.area_value(topo, a, Role::Illuminance, ev.t, 7200) {
                        let l = self.thresholds.entry(format!("{a}:dark")).or_insert_with(|| ThresholdLearner { above: false, ..Default::default() });
                        l.sensor = sensor;
                        l.actuator = entity_id.to_owned();
                        l.add(true, lux);
                        self.pending_neg.retain(|p| p.0 != *a);
                    }
                }
                Role::Motion if ev.s == ST_ON && self.lights_off(topo, a) && !topo.in_area(a, Role::Light).is_empty() => {
                    if let Some((_, lux)) = self.area_value(topo, a, Role::Illuminance, ev.t, 7200) {
                        if self.last_neg.get(a).is_none_or(|t| ev.t.saturating_sub(*t) > 600) && !self.pending_neg.iter().any(|p| p.0 == *a) {
                            self.pending_neg.push((a.clone(), ev.t, lux));
                        }
                    }
                }
                Role::Fan | Role::Switch if is_fan(entity_id, &info.name, role) => {
                    if ev.s == ST_ON && prev_s != Some(ST_ON) && ev.c.is_human() {
                        if let Some((sensor, h)) = self.area_value(topo, a, Role::Humidity, ev.t, 7200) {
                            let l = self.thresholds.entry(format!("{a}:humid")).or_insert_with(|| ThresholdLearner { above: true, ..Default::default() });
                            l.sensor = sensor;
                            l.actuator = entity_id.to_owned();
                            l.add(true, h);
                        }
                        self.fan_off_since.remove(a);
                    } else if ev.s == ST_OFF {
                        self.fan_off_since.insert(a.clone(), ev.t);
                    }
                }
                Role::Humidity if ev.v.is_finite() => {
                    let fans: Vec<String> = topo
                        .ents
                        .values()
                        .filter(|e| e.area.as_deref() == Some(a.as_str()) && is_fan(&e.entity_id, &e.name, e.role))
                        .map(|e| e.entity_id.clone())
                        .collect();
                    let off_long = fans.iter().all(|f| self.last.get(f).is_none_or(|x| x.1 != ST_ON))
                        && self.fan_off_since.get(a).is_none_or(|t| ev.t.saturating_sub(*t) >= 1800);
                    let key = format!("{a}:humid_neg");
                    if !fans.is_empty() && off_long && self.last_neg.get(&key).is_none_or(|t| ev.t.saturating_sub(*t) >= 1800) {
                        self.last_neg.insert(key, ev.t);
                        let l = self.thresholds.entry(format!("{a}:humid")).or_insert_with(|| ThresholdLearner { above: true, ..Default::default() });
                        l.sensor = entity_id.to_owned();
                        l.add(false, ev.v);
                    }
                }
                _ => {}
            }
        }

        // Occupancy evidence.
        if let Some(a) = &area {
            let w = match role {
                Role::Motion => 1.0,
                _ => trained.weights.get(entity_id).map(|w| w.weight).unwrap_or(match role {
                    Role::Media => 0.8,
                    Role::Light | Role::Switch | Role::Fan | Role::Cover | Role::Climate => 0.75,
                    Role::Door | Role::Window => 0.6,
                    _ => 0.5,
                }),
            };
            let ae = self.areas.entry(a.clone()).or_default();
            let continuous_on = match role {
                Role::Motion => Some(ev.s == ST_ON),
                Role::Media => Some(ev.s == ST_PLAYING),
                _ => None,
            };
            if let Some(on) = continuous_on {
                if on {
                    ae.continuous.insert(entity_id.to_owned(), w);
                } else if ae.continuous.remove(entity_id).is_some() {
                    // Evidence decays from the moment it stops.
                    ae.last_t = ev.t;
                    ae.last_ent = entity_id.to_owned();
                    ae.weight = w;
                }
            }
            if is_activity(role, ev) {
                ae.last_t = ev.t;
                ae.last_ent = entity_id.to_owned();
                ae.weight = w;
            }
        }

        if !is_activity(role, ev) {
            return;
        }
        if role == Role::Door {
            self.last_door = Some(ev.t);
        }
        self.last_activity = ev.t;
        if area.is_some() {
            self.last_activity_area = area.clone();
        }
        self.recent.push_back((ev.t, area.clone()));
        while self.recent.front().is_some_and(|r| ev.t.saturating_sub(r.0) > 600) {
            self.recent.pop_front();
        }
        if self.recent.len() > 32 {
            self.recent.pop_front();
        }
        if self.recent.len() >= 3 {
            self.last_burst = ev.t;
        }
        // Unusual activity.
        let house = self.house.as_ref().map(|h| (h.state, h.since));
        let wd = topo.weekday(ev.t);
        let dt = trained.day_type_of(wd);
        let minute = topo.minute_of_day(ev.t);
        let p = trained.activity_p(dt, minute).unwrap_or(0.5);
        let area_name = area.as_deref().map(|a| topo.area_name(a)).unwrap_or_else(|| "the house".into());
        let when = topo.local(ev.t).format("%H:%M").to_string();
        let reason = match house {
            Some((House::Away, since)) if ev.t.saturating_sub(since) >= 600 => {
                let n = self.recent.iter().filter(|r| ev.t.saturating_sub(r.0) <= 300).count();
                (n >= 2).then(|| format!("{} detected in {area_name} at {when} while everybody was away", topo.name(entity_id)))
            }
            Some((House::Sleeping, _)) => {
                let outside: Vec<&(u32, Option<String>)> = self.recent.iter().filter(|r| r.1.is_some() && r.1 != trained.sleep_area).collect();
                let (_, wake) = sleep_window_today(trained, topo, ev.t);
                let before_wake = (minute as f32) < wake - 90.0 || minute >= 18 * 60;
                (outside.len() >= 4 && p < 0.2 && before_wake).then(|| {
                    format!(
                        "Sustained activity in {area_name} at {when} while the household is usually asleep (activity in this quarter-hour seen on {:.0}% of {})",
                        p * 100.0,
                        trained.day_type_plural(dt)
                    )
                })
            }
            _ => None,
        };
        if let Some(reason) = reason {
            match &mut self.unusual {
                Some(u) => u.last = ev.t,
                None => self.unusual = Some(Unusual { since: ev.t, last: ev.t, reason, area: area.clone() }),
            }
        }
    }

    fn flush_pending(&mut self, now: u32) {
        let mut done = vec![];
        self.pending_neg.retain(|p| {
            if now.saturating_sub(p.1) > 120 {
                done.push(p.clone());
                false
            } else {
                true
            }
        });
        for (a, t, lux) in done {
            self.last_neg.insert(a.clone(), t);
            if let Some(l) = self.thresholds.get_mut(&format!("{a}:dark")) {
                l.add(false, lux);
            } else {
                let mut l = ThresholdLearner { above: false, ..Default::default() };
                l.add(false, lux);
                self.thresholds.insert(format!("{a}:dark"), l);
            }
        }
    }

    fn anyone_home(&self, topo: &Topology, now: u32) -> (bool, bool) {
        if !self.persons.is_empty() {
            return (self.persons.values().any(|h| *h), true);
        }
        // Inferred: a door, then ≥ 30 min of silence, in the daytime.
        if let Some(d) = self.last_door {
            let m = topo.minute_of_day(d);
            if self.last_activity <= d + 120 && now.saturating_sub(d) >= 1800 && (300..1320).contains(&m) {
                return (false, false);
            }
        }
        (true, false)
    }

    /// Re-evaluate time-dependent state (call on every event and periodically).
    pub fn tick(&mut self, now: u32, topo: &Topology, trained: &Trained) {
        self.now = self.now.max(now);
        let now = self.now;
        self.flush_pending(now);
        if self.unusual.as_ref().is_some_and(|u| now.saturating_sub(u.last) > 1800) {
            self.unusual = None;
        }
        let (home, from_presence) = self.anyone_home(topo, now);
        let minute = topo.minute_of_day(now) as f32;
        let (bed, wake) = sleep_window_today(trained, topo, now);
        let quiet = now.saturating_sub(self.last_activity);
        let prev = self.house.clone();
        let dt = trained.day_type_of(topo.weekday(now));
        let dtn = trained.day_type_plural(dt);
        let (state, since, confidence, reason) = if !home {
            let since = match &prev {
                Some(p) if p.state == House::Away => p.since,
                _ => now,
            };
            if from_presence {
                (House::Away, since, 0.95, "every tracked person is away".to_owned())
            } else {
                (
                    House::Away,
                    since,
                    0.7,
                    format!(
                        "the front door was used at {} and nothing has moved since",
                        self.last_door.map(|d| topo.local(d).format("%H:%M").to_string()).unwrap_or_default()
                    ),
                )
            }
        } else {
            match prev.as_ref().map(|p| (p.state, p.since)) {
                Some((House::Sleeping, s)) if self.last_burst > s + 60 && (minute >= wake - 120.0 && minute < 18.0 * 60.0) => {
                    let start = self.recent.front().map(|r| r.0).unwrap_or(self.last_burst);
                    (
                        House::Waking,
                        start,
                        0.75,
                        format!("activity resumed at {} after the night; usual wake-up on {dtn} is {}", topo.local(start).format("%H:%M"), fmt_minute(wake)),
                    )
                }
                Some((House::Sleeping, s)) => {
                    let bc = trained.routine("bedtime", dt).map(|r| r.confidence).unwrap_or(0.3);
                    (
                        House::Sleeping,
                        s,
                        conf(0.6 + 0.35 * bc),
                        format!(
                            "quiet since {}, inside the usual sleep window {}–{} for {dtn}",
                            topo.local(s).format("%H:%M"),
                            fmt_minute(bed),
                            fmt_minute(wake)
                        ),
                    )
                }
                Some((House::Waking, s)) if now.saturating_sub(s) < 45 * 60 => {
                    (House::Waking, s, 0.75, prev.as_ref().map(|p| p.reason.clone()).unwrap_or_default())
                }
                _ if quiet >= 20 * 60 && in_window(minute, bed - 90.0, wake) => {
                    let s = self.last_activity.max(now.saturating_sub(12 * 3600));
                    let bc = trained.routine("bedtime", dt).map(|r| r.confidence).unwrap_or(0.3);
                    (
                        House::Sleeping,
                        s,
                        conf(0.6 + 0.35 * bc),
                        format!(
                            "no activity for {} min and it is inside the usual sleep window {}–{} for {dtn}",
                            quiet / 60,
                            fmt_minute(bed),
                            fmt_minute(wake)
                        ),
                    )
                }
                _ => {
                    let evening = !(3.0 * 60.0..18.0 * 60.0).contains(&minute);
                    let st = if evening { House::Evening } else { House::Home };
                    let since = match &prev {
                        Some(p) if p.state == st => p.since,
                        _ => now,
                    };
                    let who = if from_presence { "someone is home (presence)" } else { "recent activity at home" };
                    (
                        st,
                        since,
                        if from_presence { 0.9 } else { 0.75 },
                        if evening { format!("{who}, after 18:00 and before sleep") } else { format!("{who}, awake") },
                    )
                }
            }
        };
        self.house = Some(HouseState { state, since, confidence, reason });
    }

    /// Occupancy of an area: (occupied, confidence, explanation, evidence entity).
    pub fn occupancy(&self, area: &str, topo: &Topology, trained: &Trained) -> (bool, f32, String, Option<String>) {
        let now = self.now;
        let name = topo.area_name(area);
        let house = self.house.as_ref().map(|h| h.state);
        if house == Some(House::Sleeping) && trained.sleep_area.as_deref() == Some(area) {
            return (true, 0.85, format!("the household is asleep and {name} is where the day usually ends"), None);
        }
        let Some(ae) = self.areas.get(area) else { return (false, 0.9, format!("no activity seen in {name} yet"), None) };
        if let Some((e, w)) = ae.continuous.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal)) {
            if *w >= 0.5 {
                return (true, conf(0.5 + w / 2.0), format!("{} is active right now (evidence weight {:.2})", topo.name(e), w), Some(e.clone()));
            }
        }
        let hold = trained.hold_s.get(area).copied().unwrap_or(300.0).max(60.0);
        let age = now.saturating_sub(ae.last_t) as f32;
        let mut score = ae.weight * (-(age / hold) * std::f32::consts::LN_2).exp();
        // One person home: occupancy is exclusive — fresher evidence elsewhere wins.
        let one_home = self.persons.values().filter(|h| **h).count() == 1;
        if one_home {
            let newer = self.areas.iter().any(|(a, o)| a != area && o.last_t > ae.last_t + 30 && (o.weight >= 0.5 || !o.continuous.is_empty()));
            if newer {
                score *= 0.3;
            }
        }
        if house == Some(House::Away) && ae.continuous.is_empty() {
            score = score.min(0.2);
        }
        let occ = score >= 0.5;
        let ago = if age < 90.0 { format!("{}s", age as u32) } else { format!("{} min", (age / 60.0).round()) };
        let expl = format!(
            "last evidence: {} {ago} ago (weight {:.2}); evidence fades to half after {} min of quiet (learned hold time for {name}){}",
            topo.name(&ae.last_ent),
            ae.weight,
            (hold / 60.0).round(),
            if one_home && score < ae.weight * (-(age / hold) * std::f32::consts::LN_2).exp() { "; one person home and activity moved elsewhere" } else { "" }
        );
        (occ, conf(if occ { score } else { 1.0 - score }), expl, Some(ae.last_ent.clone()))
    }

    pub fn memory_bytes(&self) -> usize {
        self.last.len() * 64 + self.areas.len() * 256 + self.thresholds.values().map(|t| (t.pos.len() + t.neg.len()) * 4 + 128).sum::<usize>()
    }
}

pub fn is_fan(entity_id: &str, name: &str, role: Role) -> bool {
    role == Role::Fan || (role == Role::Switch && (entity_id.contains("fan") || name.to_lowercase().contains("fan") || name.to_lowercase().contains("vent")))
}

fn in_window(m: f32, from: f32, to: f32) -> bool {
    // from/to relative to today's midnight; from may be negative or > 1440.
    let m2 = m + 1440.0;
    (m >= from && m <= to) || (m2 >= from && m2 <= to) || (m - 1440.0 >= from && m - 1440.0 <= to)
}

/// (bedtime, wake) in minutes relative to today's midnight for the night that
/// contains (or is next to) `now`.
pub fn sleep_window_today(trained: &Trained, topo: &Topology, now: u32) -> (f32, f32) {
    let minute = topo.minute_of_day(now);
    let wd = topo.weekday(now);
    if minute < 12 * 60 {
        let y = trained.day_type_of((wd + 6) % 7);
        let (bed, _) = trained.sleep_window(y, trained.day_type_of(wd));
        let (_, wake) = trained.sleep_window(y, trained.day_type_of(wd));
        (bed - 1440.0, wake)
    } else {
        let (bed, wake) = trained.sleep_window(trained.day_type_of(wd), trained.day_type_of((wd + 1) % 7));
        (bed, wake + 1440.0)
    }
}

/// JSON summary of thresholds for explanations.
pub fn threshold_json(l: &mut ThresholdLearner) -> Value {
    json!({ "positives": l.pos.len(), "negatives": l.neg.len(), "threshold": l.threshold().map(|t| t.0), "accuracy": l.threshold().map(|t| t.1) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learning::journal::{Cause, Ev};
    use crate::learning::topology::EntInfo;

    /// Events whose time steps back (clock correction) must not wrap the u32 deltas.
    #[test]
    fn ingest_tolerates_time_stepping_back() {
        let mut topo = Topology::default();
        let mut add = |id: &str, role: Role| {
            topo.ents.insert(id.into(), EntInfo { entity_id: id.into(), name: id.into(), area: Some("hall".into()), device: None, role });
        };
        add("binary_sensor.hall_motion", Role::Motion);
        add("light.hall", Role::Light);
        add("sensor.hall_lux", Role::Illuminance);
        add("sensor.hall_humidity", Role::Humidity);
        add("fan.hall", Role::Fan);
        let trained = Trained::default();
        let mut live = Live::default();
        let ev = |t: u32, s: u16, v: f32| Ev { t, e: 0, s, v, c: Cause::Physical };
        live.ingest(&ev(100_000, S_NUM, 5.0), "sensor.hall_lux", &topo, &trained);
        live.ingest(&ev(100_010, ST_OFF, f32::NAN), "fan.hall", &topo, &trained);
        live.ingest(&ev(100_020, S_NUM, 60.0), "sensor.hall_humidity", &topo, &trained);
        live.ingest(&ev(100_030, ST_ON, f32::NAN), "binary_sensor.hall_motion", &topo, &trained);
        // the clock jumps back an hour
        live.ingest(&ev(96_400, S_NUM, 61.0), "sensor.hall_humidity", &topo, &trained);
        live.ingest(&ev(96_410, ST_OFF, f32::NAN), "binary_sensor.hall_motion", &topo, &trained);
        live.ingest(&ev(96_420, ST_ON, f32::NAN), "binary_sensor.hall_motion", &topo, &trained);
        assert!(live.recent.iter().all(|r| r.0 >= 96_400));
    }
}
