//! Nightly batch: one streaming pass over the journal → compact learned model
//! (day types, routines, per-area occupancy parameters, device baselines).
//!
//! Everything is plain counting / medians / quantiles; memory is bounded by the
//! journal size (activity timestamps + a few small series).

use super::journal::*;
use super::topology::{fmt_minute, Role, Topology, WEEKDAYS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

pub const SLOTS: usize = 96; // 15-minute slots
const MAX_SERIES_PTS: usize = 60_000;
const MAX_SERIES: usize = 32;
const RES: usize = 2_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Routine {
    /// wake | leave | return | bedtime
    pub kind: String,
    pub day_type: u8,
    /// Minutes after local midnight (bedtime may exceed 1440 = after midnight).
    pub minute: f32,
    /// Median absolute deviation, minutes.
    pub spread: f32,
    pub confidence: f32,
    /// Days the event was observed / days of that type.
    pub samples: u32,
    pub days: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SensorWeight {
    pub weight: f32,
    pub hits: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Baseline {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_p99_s: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_median_s: Option<f32>,
    #[serde(default)]
    pub events_per_day: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duty: Option<DutyStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain: Option<DrainStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_min_w: Option<f32>,
    #[serde(default)]
    pub nights: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct DutyStats {
    pub threshold_w: f32,
    pub mean: f32,
    pub std: f32,
    pub recent: f32,
    pub days: u32,
    pub cycles_per_day: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct DrainStats {
    /// %/day over the baseline window.
    pub baseline: f32,
    /// %/day over the last 7 days.
    pub recent: f32,
    pub days: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Trained {
    pub last_trained: Option<chrono::DateTime<chrono::Utc>>,
    pub days: u32,
    pub events: u64,
    /// Day type per weekday (0 = Monday).
    pub day_type: Vec<u8>,
    pub day_type_names: Vec<String>,
    pub day_type_explanation: String,
    /// P(activity) per day type per 15-min slot.
    pub activity: Vec<Vec<f32>>,
    /// P(someone home) per day type per slot.
    pub home: Vec<Vec<f32>>,
    pub routines: Vec<Routine>,
    /// Occupancy hold time per area (seconds), learned from motion gaps.
    pub hold_s: BTreeMap<String, f32>,
    /// Occupancy evidence weight per sensor (co-occurrence with motion).
    pub weights: BTreeMap<String, SensorWeight>,
    pub sleep_area: Option<String>,
    pub baselines: BTreeMap<String, Baseline>,
    /// Sleep detection: typical quiet minutes needed before "sleeping".
    #[serde(default)]
    pub has_presence: bool,
}

impl Trained {
    pub fn day_type_of(&self, weekday: usize) -> u8 {
        self.day_type.get(weekday).copied().unwrap_or(if weekday >= 5 { 1 } else { 0 })
    }
    pub fn day_type_name(&self, t: u8) -> &str {
        self.day_type_names.get(t as usize).map(String::as_str).unwrap_or(if t == 0 { "workday" } else { "weekend" })
    }
    /// "workdays" / "weekends" / "days".
    pub fn day_type_plural(&self, t: u8) -> String {
        match self.day_type_name(t) {
            "every day" => "days".into(),
            n => format!("{n}s"),
        }
    }
    pub fn routine(&self, kind: &str, day_type: u8) -> Option<&Routine> {
        self.routines.iter().find(|r| r.kind == kind && r.day_type == day_type)
    }
    pub fn activity_p(&self, day_type: u8, minute: u32) -> Option<f32> {
        self.activity.get(day_type as usize)?.get((minute / 15) as usize).copied()
    }
    pub fn trained(&self) -> bool {
        self.last_trained.is_some() && self.days >= 3
    }
    /// Sleep window for a day type: (bedtime minute, wake minute next day), defaults 22:30 → 07:00.
    pub fn sleep_window(&self, day_type: u8, next_day_type: u8) -> (f32, f32) {
        let bed = self.routine("bedtime", day_type).map(|r| r.minute).unwrap_or(22.5 * 60.0);
        let wake = self.routine("wake", next_day_type).map(|r| r.minute).unwrap_or(7.0 * 60.0);
        (bed, wake)
    }
}

/// Is this event human activity (evidence that someone is at home and awake)?
pub fn is_activity(role: Role, ev: &Ev) -> bool {
    match role {
        Role::Motion => ev.s == ST_ON,
        Role::Door | Role::Window => ev.s == ST_ON || ev.s == ST_OPEN,
        r if r.is_actuator() => ev.c.is_human() && ev.s != ST_UNAVAILABLE && ev.s != ST_UNKNOWN && ev.s != S_NUM,
        _ => false,
    }
}

fn quantile(v: &mut [f32], q: f32) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let i = ((v.len() - 1) as f32 * q).round() as usize;
    Some(v[i.min(v.len() - 1)])
}

fn median_mad(v: &mut [f32]) -> Option<(f32, f32)> {
    let m = quantile(v, 0.5)?;
    let mut d: Vec<f32> = v.iter().map(|x| (x - m).abs()).collect();
    Some((m, quantile(&mut d, 0.5).unwrap_or(0.0)))
}

/// Bounded reservoir: keeps the latest `RES` samples.
fn push_res(v: &mut VecDeque<f32>, x: f32) {
    if v.len() >= RES {
        v.pop_front();
    }
    v.push_back(x);
}

/// Per-entity lookup built once per batch.
struct EntRow {
    role: Role,
    area: Option<u16>,
}

/// Bursts: an activity timestamp belongs to a burst if ≥3 activity events fall
/// in some 10-minute window containing it. Isolated blips (a toilet trip, a
/// sensor glitch) are not bursts.
pub fn burst_members(times: &[u32]) -> Vec<bool> {
    let mut m = vec![false; times.len()];
    for j in 0..times.len().saturating_sub(2) {
        if times[j + 2] - times[j] <= 600 {
            m[j] = true;
            m[j + 1] = true;
            m[j + 2] = true;
        }
    }
    m
}

/// Away intervals [start, end) from presence transitions, or (without presence
/// entities) inferred from "door, then ≥ 60 min of silence".
pub fn away_intervals(presence: &[(u32, bool)], doors: &[u32], activity: &[u32], topo: &Topology, end: u32) -> Vec<(u32, u32)> {
    let mut out = vec![];
    if !presence.is_empty() {
        let mut away_since: Option<u32> = None;
        for &(t, home) in presence {
            match (home, away_since) {
                (false, None) => away_since = Some(t),
                (true, Some(s)) => {
                    out.push((s, t));
                    away_since = None;
                }
                _ => {}
            }
        }
        if let Some(s) = away_since {
            out.push((s, end));
        }
        return out;
    }
    for &d in doors {
        let m = topo.minute_of_day(d);
        if !(300..1320).contains(&m) {
            continue;
        }
        let i = activity.partition_point(|&t| t <= d + 120);
        let next = activity.get(i).copied().unwrap_or(end);
        if next >= d + 3600 && out.last().is_none_or(|&(_, e)| e <= d) {
            out.push((d, next));
        }
    }
    out
}

pub fn overlaps(iv: &[(u32, u32)], a: u32, b: u32) -> bool {
    let i = iv.partition_point(|&(_, e)| e <= a);
    iv.get(i).is_some_and(|&(s, _)| s < b)
}

/// Run the batch. `next` fills the buffer with the next chunk of events
/// (time-ordered) and returns false when the journal is exhausted.
pub fn train(topo: &Topology, dicts: &Dicts, mut next: impl FnMut(&mut Vec<Ev>) -> bool, now: u32) -> Trained {
    // ---- lookup tables
    let mut area_names: Vec<String> = vec![];
    let mut area_idx: HashMap<String, u16> = HashMap::new();
    let rows: Vec<Option<EntRow>> = (0..dicts.entities.len())
        .map(|i| {
            let info = topo.info(dicts.entities.name(i as u16))?;
            let area = info.area.as_ref().map(|a| {
                *area_idx.entry(a.clone()).or_insert_with(|| {
                    area_names.push(a.clone());
                    (area_names.len() - 1) as u16
                })
            });
            Some(EntRow { role: info.role, area })
        })
        .collect();
    let persons: Vec<u16> = topo.persons().iter().filter_map(|p| dicts.entities.get(p)).collect();

    // ---- streaming state
    let mut activity: Vec<(u32, u16)> = vec![];
    let mut person_home: HashMap<u16, bool> = HashMap::new();
    let mut presence: Vec<(u32, bool)> = vec![];
    let mut doors: Vec<u32> = vec![];
    let mut motion_last: HashMap<u16, u32> = HashMap::new();
    let mut motion_gaps: HashMap<u16, VecDeque<f32>> = HashMap::new();
    let mut pending: HashMap<u16, VecDeque<(u16, u32)>> = HashMap::new();
    let mut cooc: HashMap<u16, (u32, u32)> = HashMap::new();
    let mut on_since: HashMap<u16, u32> = HashMap::new();
    let mut on_dur: HashMap<u16, VecDeque<f32>> = HashMap::new();
    let mut num_last: HashMap<u16, u32> = HashMap::new();
    let mut num_gaps: HashMap<u16, VecDeque<f32>> = HashMap::new();
    let mut counts: HashMap<u16, u32> = HashMap::new();
    let mut series: HashMap<u16, Vec<(u32, f32)>> = HashMap::new();
    let (mut first, mut last, mut total) = (u32::MAX, 0u32, 0u64);

    let mut buf = Vec::with_capacity(8192);
    while next(&mut buf) {
        for ev in &buf {
            total += 1;
            first = first.min(ev.t);
            last = last.max(ev.t);
            let Some(Some(row)) = rows.get(ev.e as usize) else { continue };
            *counts.entry(ev.e).or_default() += 1;
            // Presence.
            if row.role == Role::Presence && persons.contains(&ev.e) && ev.s != ST_UNAVAILABLE && ev.s != ST_UNKNOWN {
                let was = persons.iter().any(|p| person_home.get(p).copied().unwrap_or(false));
                person_home.insert(ev.e, ev.s == ST_HOME);
                let is = persons.iter().any(|p| person_home.get(p).copied().unwrap_or(false));
                if presence.is_empty() || was != is {
                    presence.push((ev.t, is));
                }
            }
            if matches!(row.role, Role::Door) && (ev.s == ST_ON || ev.s == ST_OPEN) {
                doors.push(ev.t);
            }
            // Binary on-durations (stuck detection).
            if matches!(row.role, Role::Motion | Role::Door | Role::Window | Role::Moisture) {
                if ev.s == ST_ON || ev.s == ST_OPEN {
                    on_since.entry(ev.e).or_insert(ev.t);
                } else if let Some(s) = on_since.remove(&ev.e) {
                    push_res(on_dur.entry(ev.e).or_default(), (ev.t - s) as f32);
                }
            }
            // Numeric change intervals + series.
            if row.role.is_numeric() && ev.v.is_finite() {
                if let Some(p) = num_last.insert(ev.e, ev.t) {
                    push_res(num_gaps.entry(ev.e).or_default(), (ev.t - p) as f32);
                }
                if matches!(row.role, Role::Power | Role::Battery) && (series.len() < MAX_SERIES || series.contains_key(&ev.e)) {
                    let s = series.entry(ev.e).or_default();
                    if s.len() < MAX_SERIES_PTS {
                        s.push((ev.t, ev.v));
                    }
                }
            }
            if !is_activity(row.role, ev) {
                continue;
            }
            let area = row.area.unwrap_or(u16::MAX);
            activity.push((ev.t, area));
            if row.area.is_none() {
                continue;
            }
            if row.role == Role::Motion {
                if let Some(p) = motion_last.insert(area, ev.t) {
                    let g = (ev.t - p) as f32;
                    if g < 1800.0 {
                        push_res(motion_gaps.entry(area).or_default(), g);
                    }
                }
                if let Some(q) = pending.get_mut(&area) {
                    while let Some((e, t)) = q.pop_front() {
                        let c = cooc.entry(e).or_default();
                        c.1 += 1;
                        if ev.t - t <= 300 {
                            c.0 += 1;
                        }
                    }
                }
            } else {
                let recent = motion_last.get(&area).is_some_and(|&m| ev.t - m <= 300);
                if recent {
                    let c = cooc.entry(ev.e).or_default();
                    c.0 += 1;
                    c.1 += 1;
                } else if motion_last.contains_key(&area) || !topo.in_area(&area_names[area as usize], Role::Motion).is_empty() {
                    let q = pending.entry(area).or_default();
                    // Expire stale pendings as misses.
                    while q.front().is_some_and(|&(_, t)| ev.t - t > 300) {
                        let (e, _) = q.pop_front().unwrap_or_default();
                        cooc.entry(e).or_default().1 += 1;
                    }
                    if q.len() < 64 {
                        q.push_back((ev.e, ev.t));
                    }
                }
            }
        }
    }
    let mut out = Trained { last_trained: Some(chrono::Utc::now()), events: total, has_presence: !persons.is_empty(), ..Default::default() };
    if total == 0 || first > last {
        out.day_type = vec![0, 0, 0, 0, 0, 1, 1];
        out.day_type_names = vec!["workday".into(), "weekend".into()];
        return out;
    }

    // ---- per-day analysis
    let act_times: Vec<u32> = activity.iter().map(|a| a.0).collect();
    let away = away_intervals(&presence, &doors, &act_times, topo, now.max(last));
    let member = burst_members(&act_times);
    let bursts: Vec<u32> = act_times.iter().zip(&member).filter(|(_, m)| **m).map(|(t, _)| *t).collect();
    let (d0, d1) = (topo.day(first), topo.day(last));
    // Only complete days (skip the first partial one when it starts after 01:00).
    let d0 = if topo.minute_of_day(first) > 60 { d0 + 1 } else { d0 };
    let ndays = (d1 - d0 + 1).max(0) as usize;
    out.days = ndays as u32;
    #[derive(Default, Clone)]
    struct Day {
        act: Vec<bool>,
        home: Vec<bool>,
        wake: Option<f32>,
        bed: Option<f32>,
        leave: Option<f32>,
        ret: Option<f32>,
        weekday: usize,
    }
    let mut days: Vec<Day> = Vec::with_capacity(ndays);
    let mut bed_areas: HashMap<u16, u32> = HashMap::new();
    for k in 0..ndays {
        let d = d0 + k as i32;
        let start = topo.day_start(d);
        let mut day = Day { act: vec![false; SLOTS], home: vec![false; SLOTS], weekday: topo.weekday(start + 43_200), ..Default::default() };
        let lo = act_times.partition_point(|&t| t < start);
        let hi = act_times.partition_point(|&t| t < start + 86_400);
        for &t in &act_times[lo..hi] {
            day.act[((t - start) / 900).min(95) as usize] = true;
        }
        for (s, slot) in day.home.iter_mut().enumerate() {
            let a = start + s as u32 * 900;
            *slot = !overlaps(&away, a + 300, a + 600);
        }
        // Leave/return: the longest away stretch starting 05:00–15:00, ≥ 2 h.
        let i = away.partition_point(|&(_, e)| e <= start);
        let best = away[i..]
            .iter()
            .take_while(|&&(s, _)| s < start + 86_400)
            .filter(|&&(s, e)| s >= start + 5 * 3600 && s <= start + 15 * 3600 && e - s >= 7200)
            .max_by_key(|&&(s, e)| e - s);
        if let Some(&(s, e)) = best {
            day.leave = Some((s - start) as f32 / 60.0);
            if e < start + 86_400 && e < now {
                day.ret = Some((e - start) as f32 / 60.0);
            }
        }
        days.push(day);
    }
    // Sleep: burst clusters (members ≤ 15 min apart). Bedtime = end of a
    // cluster at 19:00–04:00 followed by ≥ 2 h of quiet; wake = start of the
    // first *sustained* cluster afterwards (≥ 20 min long, or followed by more
    // activity within 90 min) — short night-time blips (a toilet trip) don't
    // end the night. The longest such night (≥ 4 h, at home) wins.
    let mut clusters: Vec<(u32, u32)> = vec![];
    for &t in &bursts {
        match clusters.last_mut() {
            Some(c) if t - c.1 <= 900 => c.1 = t,
            _ => clusters.push((t, t)),
        }
    }
    for k in 0..ndays {
        let d = d0 + k as i32;
        let start = topo.day_start(d);
        let (w0, w1) = (start + 19 * 3600, start + 28 * 3600);
        let lo = clusters.partition_point(|c| c.1 < w0);
        let mut best: Option<(u32, u32)> = None;
        for i in lo..clusters.len().saturating_sub(1) {
            let a = clusters[i].1;
            if a >= w1 {
                break;
            }
            if clusters[i + 1].0 - a < 7200 {
                continue;
            }
            let mut wake = None;
            for m in i + 1..clusters.len() {
                let c = clusters[m];
                if c.0 - a > 16 * 3600 {
                    break;
                }
                if c.1 - c.0 >= 1200 || clusters.get(m + 1).is_some_and(|n| n.0 - c.1 < 5400) {
                    wake = Some(c.0);
                    break;
                }
            }
            let Some(b) = wake else { continue };
            if b - a >= 4 * 3600 && !overlaps(&away, a + 60, b.saturating_sub(60)) && best.is_none_or(|(x, y)| b - a > y - x) {
                best = Some((a, b));
            }
        }
        if let Some((a, b)) = best {
            days[k].bed = Some((a - start) as f32 / 60.0);
            let bi = act_times.partition_point(|&t| t <= a);
            if let Some(&(_, area)) = activity[..bi].iter().rev().find(|x| x.1 != u16::MAX) {
                *bed_areas.entry(area).or_default() += 1;
            }
            if k + 1 < ndays {
                days[k + 1].wake = Some((b - topo.day_start(d + 1)) as f32 / 60.0);
            }
        }
    }
    out.sleep_area = bed_areas.into_iter().max_by_key(|x| x.1).map(|(a, _)| area_names[a as usize].clone());

    // ---- day types: 2-means over weekday profiles (activity + home + wake).
    let mut prof: Vec<Option<Vec<f32>>> = vec![None; 7];
    for (w, p) in prof.iter_mut().enumerate() {
        let ds: Vec<&Day> = days.iter().filter(|d| d.weekday == w).collect();
        if ds.is_empty() {
            continue;
        }
        let n = ds.len() as f32;
        let mut v = vec![0f32; SLOTS * 2 + 1];
        for d in &ds {
            for s in 0..SLOTS {
                v[s] += d.act[s] as u8 as f32 / n;
                v[SLOTS + s] += d.home[s] as u8 as f32 / n;
            }
        }
        let wakes: Vec<f32> = ds.iter().filter_map(|d| d.wake).collect();
        v[SLOTS * 2] = if wakes.is_empty() { 0.0 } else { wakes.iter().sum::<f32>() / wakes.len() as f32 / 180.0 };
        *p = Some(v);
    }
    let dist = |a: &[f32], b: &[f32]| (a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>() / a.len() as f32).sqrt();
    let known: Vec<usize> = (0..7).filter(|w| prof[*w].is_some()).collect();
    let mut label = [0u8, 0, 0, 0, 0, 1, 1];
    let mut two_types = false;
    let mut sep = 0.0;
    if known.len() >= 2 {
        let (mut ca, mut cb) = (known[0], known[1]);
        let mut far = -1.0;
        for &a in &known {
            for &b in &known {
                let dd = dist(prof[a].as_ref().unwrap_or(&vec![]), prof[b].as_ref().unwrap_or(&vec![]));
                if dd > far {
                    far = dd;
                    (ca, cb) = (a, b);
                }
            }
        }
        let mut c = [prof[ca].clone().unwrap_or_default(), prof[cb].clone().unwrap_or_default()];
        let mut asg = [0u8; 7];
        for _ in 0..10 {
            for &w in &known {
                let p = prof[w].as_ref().unwrap_or(&c[0]);
                asg[w] = if dist(p, &c[0]) <= dist(p, &c[1]) { 0 } else { 1 };
            }
            for (k, ck) in c.iter_mut().enumerate() {
                let members: Vec<&Vec<f32>> = known.iter().filter(|w| asg[**w] == k as u8).filter_map(|w| prof[*w].as_ref()).collect();
                if members.is_empty() {
                    continue;
                }
                for (i, x) in ck.iter_mut().enumerate() {
                    *x = members.iter().map(|m| m[i]).sum::<f32>() / members.len() as f32;
                }
            }
        }
        sep = dist(&c[0], &c[1]);
        if sep > 0.07 && known.iter().any(|w| asg[*w] == 0) && known.iter().any(|w| asg[*w] == 1) {
            two_types = true;
            // "workday" = the cluster with the emptier middle of the day.
            let midday = |v: &[f32]| v[SLOTS + 40..SLOTS + 64].iter().sum::<f32>();
            let swap = midday(&c[0]) > midday(&c[1]);
            for &w in &known {
                label[w] = if swap { 1 - asg[w] } else { asg[w] };
            }
        }
    }
    if !two_types {
        label = [0; 7];
        out.day_type_names = vec!["every day".into(), "every day".into()];
        out.day_type_explanation = format!("All weekdays look alike (profile distance {sep:.2}), so one routine is learned for every day.");
    } else {
        out.day_type_names = vec!["workday".into(), "weekend".into()];
        let names = |t: u8| (0..7).filter(|w| label[*w] == t).map(|w| &WEEKDAYS[w][..3]).collect::<Vec<_>>().join(", ");
        out.day_type_explanation = format!(
            "Weekdays were grouped by how similar their activity and presence profiles are: workdays = {}; weekend-like days = {} (profile distance {sep:.2}).",
            names(0),
            names(1)
        );
    }
    out.day_type = label.to_vec();

    // ---- slot probabilities and routines per day type
    for t in 0..2u8 {
        let ds: Vec<&Day> = days.iter().filter(|d| label[d.weekday] == t).collect();
        let n = ds.len().max(1) as f32;
        out.activity.push((0..SLOTS).map(|s| ds.iter().filter(|d| d.act[s]).count() as f32 / n).collect());
        out.home.push((0..SLOTS).map(|s| ds.iter().filter(|d| d.home[s]).count() as f32 / n).collect());
        let ndt = ds.len() as u32;
        for (kind, get) in
            [("wake", (|d: &Day| d.wake) as fn(&Day) -> Option<f32>), ("leave", |d: &Day| d.leave), ("return", |d: &Day| d.ret), ("bedtime", |d: &Day| d.bed)]
        {
            let mut v: Vec<f32> = ds.iter().filter_map(|d| get(d)).collect();
            if v.len() < 3 {
                continue;
            }
            let samples = v.len() as u32;
            let Some((m, mad)) = median_mad(&mut v) else { continue };
            let freq = samples as f32 / ndt.max(1) as f32;
            let conf = (freq.min(1.0) * (1.0 - mad / 60.0).clamp(0.1, 1.0) * (1.0 - (-(samples as f32) / 4.0).exp())).clamp(0.0, 0.99);
            out.routines.push(Routine {
                kind: kind.into(),
                day_type: t,
                minute: m,
                spread: mad,
                confidence: (conf * 100.0).round() / 100.0,
                samples,
                days: ndt,
            });
        }
    }

    // ---- occupancy parameters
    for (a, mut g) in motion_gaps {
        let hold = quantile(g.make_contiguous(), 0.9).map(|x| (x * 1.25).clamp(90.0, 1800.0)).unwrap_or(300.0);
        out.hold_s.insert(area_names[a as usize].clone(), hold.round());
    }
    for (e, (hits, total)) in cooc {
        if total >= 5 {
            out.weights.insert(dicts.entities.name(e).to_owned(), SensorWeight { weight: (hits as f32 / total as f32).clamp(0.15, 1.0), hits, total });
        }
    }

    // ---- device baselines
    let span_days = ((last - first) as f32 / 86_400.0).max(1.0);
    for (e, n) in &counts {
        let name = dicts.entities.name(*e).to_owned();
        let mut b = Baseline { events_per_day: n.to_owned() as f32 / span_days, ..Default::default() };
        if let Some(mut d) = on_dur.remove(e) {
            if d.len() >= 10 {
                b.on_p99_s = quantile(d.make_contiguous(), 0.99);
            }
        }
        if let Some(mut g) = num_gaps.remove(e) {
            if g.len() >= 10 {
                b.change_median_s = quantile(g.make_contiguous(), 0.5);
            }
        }
        if let Some(s) = series.get(e) {
            match rows.get(*e as usize).and_then(|r| r.as_ref()).map(|r| r.role) {
                Some(Role::Power) => power_baseline(topo, s, now, &mut b),
                Some(Role::Battery) => b.drain = battery_drain(s, now),
                _ => {}
            }
        }
        out.baselines.insert(name, b);
    }
    out
}

/// Duty cycle per day (time above the midpoint between p10 and p90) and the
/// typical night-time minimum (standby load).
fn power_baseline(topo: &Topology, s: &[(u32, f32)], now: u32, b: &mut Baseline) {
    if s.len() < 20 {
        return;
    }
    let mut vals: Vec<f32> = s.iter().map(|x| x.1).collect();
    let (Some(p10), Some(p90)) = (quantile(&mut vals, 0.1), quantile(&mut vals, 0.9)) else { return };
    // Night minimum (02:00–05:00 local).
    let mut nights: BTreeMap<i32, f32> = BTreeMap::new();
    for w in s.windows(2) {
        let m = topo.minute_of_day(w[0].0);
        if (120..300).contains(&m) {
            let e = nights.entry(topo.day(w[0].0)).or_insert(f32::MAX);
            *e = e.min(w[0].1);
        }
    }
    if nights.len() >= 3 {
        let mut v: Vec<f32> = nights.values().copied().collect();
        b.night_min_w = quantile(&mut v, 0.5);
        b.nights = v.len() as u32;
    }
    if p90 - p10 < 5.0 {
        return;
    }
    let thr = (p10 + p90) / 2.0;
    let mut per_day: BTreeMap<i32, (f32, f32, u32)> = BTreeMap::new(); // day → (on secs, total secs, cycles)
    let (mut recent_on, mut recent_tot) = (0f32, 0f32);
    let recent_from = now.saturating_sub(86_400);
    for w in s.windows(2) {
        let (t0, v0) = w[0];
        let dt = (w[1].0 - t0).min(3600) as f32;
        let on = v0 >= thr;
        if t0 >= recent_from {
            recent_tot += dt;
            if on {
                recent_on += dt;
            }
            continue;
        }
        let e = per_day.entry(topo.day(t0)).or_default();
        e.1 += dt;
        if on {
            e.0 += dt;
        }
        if !on && w[1].1 >= thr {
            e.2 += 1;
        }
    }
    let duties: Vec<(f32, u32)> = per_day.values().filter(|(_, tot, _)| *tot > 72_000.0).map(|(on, tot, c)| (on / tot, *c)).collect();
    if duties.len() < 5 || recent_tot < 43_200.0 {
        return;
    }
    let n = duties.len() as f32;
    let mean = duties.iter().map(|d| d.0).sum::<f32>() / n;
    let std = (duties.iter().map(|d| (d.0 - mean).powi(2)).sum::<f32>() / n).sqrt();
    let cycles = duties.iter().map(|d| d.1 as f32).sum::<f32>() / n;
    b.duty = Some(DutyStats { threshold_w: thr, mean, std, recent: recent_on / recent_tot, days: duties.len() as u32, cycles_per_day: cycles });
}

/// Battery drain rate (%/day): sum of drops (recharges ignored) over time.
fn battery_drain(s: &[(u32, f32)], now: u32) -> Option<DrainStats> {
    let split = now.saturating_sub(7 * 86_400);
    let rate = |pts: &[(u32, f32)]| -> Option<(f32, f32)> {
        if pts.len() < 2 {
            return None;
        }
        let days = (pts[pts.len() - 1].0 - pts[0].0) as f32 / 86_400.0;
        if days < 2.0 {
            return None;
        }
        let drop: f32 = pts.windows(2).map(|w| (w[0].1 - w[1].1).max(0.0)).sum();
        Some((drop / days, days))
    };
    let i = s.partition_point(|x| x.0 < split);
    let (base, bdays) = rate(&s[..i])?;
    let (recent, _) = rate(&s[i.saturating_sub(1)..])?;
    Some(DrainStats { baseline: base, recent, days: bdays.round() as u32 })
}

/// Human description of a routine.
pub fn describe_routine(r: &Routine, trained: &Trained) -> String {
    let what = match r.kind.as_str() {
        "wake" => "gets up",
        "leave" => "leaves",
        "return" => "is back",
        _ => "goes to bed",
    };
    let dt = trained.day_type_name(r.day_type);
    let when = if dt == "every day" { "Every day".to_owned() } else { format!("On {dt}s") };
    format!("{when} the household usually {what} around {} (±{} min; seen on {} of {} days)", fmt_minute(r.minute), r.spread.round(), r.samples, r.days)
}
