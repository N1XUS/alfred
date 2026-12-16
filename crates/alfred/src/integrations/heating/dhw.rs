//! Hot-water cylinders as jobs: "be charged before each usage peak, at the
//! lowest cost". Peaks are the configured `ready_by` times, else learned from
//! draw events (`DhwLearned::peaks`), else 06:30 and 18:30. A cylinder below
//! `min_c` (or a "hot water now") is charged at once; the weekly legionella
//! cycle takes the cheapest slot of its day.
//!
//! Cylinders are planned before the space heating: their electric load is
//! reserved against `max_power_kw` and a coil cylinder with priority blocks its
//! boiler for those steps ([`apply`]), so the house planner works around them.
//! A cylinder is one mixed temperature with a standing loss `k·(T − 18)`; a
//! usage peak drops it by the learned draw (default 15 °C). This per-cylinder
//! window choice is exact for one job and cheap (O(steps²)); the jobs are short
//! and few, so no joint search with the space heating is needed.

use super::config::*;
use super::learn::{DhwLearned, Learned};
use super::planner::Horizon;
use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use chrono_tz::Tz;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    /// Below `min_c`: charge now.
    TopUp,
    /// "Hot water now".
    Boost,
    /// Ready for a usage peak.
    Peak,
    Legionella,
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub kind: JobKind,
    /// Steps `from..to`.
    pub from: usize,
    pub to: usize,
    /// Peak step the charge is ready for.
    pub ready: Option<usize>,
    pub target_c: f64,
}

/// Planning parameters of one cylinder (config > learned > defaults).
#[derive(Debug, Clone)]
pub struct Cyl {
    pub id: String,
    pub name: String,
    pub kwh_per_c: f64,
    /// Heat input while charging (kW).
    pub heat_kw: f64,
    /// Energy input per heat (1 for an element, 1/efficiency or 1/COP for a boiler coil).
    pub input_factor: f64,
    /// Electric input (tariff, power cap).
    pub electric: bool,
    /// Temperature a charge reaches (target, or an element heater's own thermostat).
    pub charged_c: f64,
    /// Below this before a peak the cylinder needs a charge.
    pub ready_c: f64,
    pub min_c: f64,
    pub legionella_c: f64,
    pub loss_per_h: f64,
    /// °C/h while charging.
    pub rate: f64,
    pub draw_drop_c: f64,
    /// Coil: source index; with `priority` the boiler serves only the cylinder while charging.
    pub source: Option<usize>,
    pub priority: bool,
}

impl Cyl {
    pub fn from_cfg(cfg: &HouseConfig, d: &DhwCfg, learned: &Learned) -> Cyl {
        let l = learned.dhw.get(&d.id);
        let src = d.source.as_deref().and_then(|s| cfg.sources.iter().position(|x| x.id == s));
        let (electric, input_factor) = match src {
            Some(si) => (cfg.sources[si].kind != SourceKind::GasBoiler, cfg.sources[si].input_factor()),
            None => (true, 1.0),
        };
        let heat_kw = d.heat_kw(cfg).max(0.1);
        let kwh_per_c = d.kwh_per_c();
        let charged_c = d.charged_c(l.and_then(|l| l.thermostat_c));
        // An element heater re-heats on its own thermostat's hysteresis (~6 °C); a coil to its target.
        let ready_c = if d.element.is_some() { charged_c - 8.0 } else { d.target_c - 2.0 };
        Cyl {
            id: d.id.clone(),
            name: d.name.clone(),
            kwh_per_c,
            heat_kw,
            input_factor,
            electric,
            charged_c,
            ready_c,
            min_c: d.min_c,
            legionella_c: if d.element.is_some() { d.legionella.temp_c.min(charged_c) } else { d.legionella.temp_c.min(d.max_c) },
            loss_per_h: d.loss_per_h.or(l.and_then(|l| l.loss_per_h)).unwrap_or(DHW_DEFAULT_LOSS),
            rate: l.and_then(|l| l.rate_c_per_h).unwrap_or(heat_kw / kwh_per_c),
            draw_drop_c: l.and_then(|l| l.draw_drop_c).unwrap_or(15.0),
            source: src,
            priority: d.priority && d.element.is_none(),
        }
    }
    /// Hours to heat from `from` to `to` °C.
    pub fn hours(&self, from: f64, to: f64) -> f64 {
        (to - from).max(0.0) / self.rate.max(0.1)
    }
    /// Temperature after `h` hours of standing.
    pub fn decay(&self, t: f64, h: f64) -> f64 {
        TANK_AMBIENT_C + (t - TANK_AMBIENT_C) * (-self.loss_per_h * h.max(0.0)).exp()
    }
    /// Electric draw while charging (kW).
    pub fn electric_kw(&self) -> f64 {
        if self.electric {
            self.heat_kw * self.input_factor
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DhwPlan {
    pub id: String,
    pub slots: Vec<bool>,
    pub jobs: Vec<Job>,
    /// Expected temperature at each step start.
    pub temp: Vec<f64>,
    pub ready: Vec<usize>,
    pub cost: f64,
}

/// Peak times as (weekday 0 = Monday, minute): configured, learned, or the defaults.
pub fn peak_times(d: &DhwCfg, learned: Option<&DhwLearned>) -> (Vec<(usize, u32)>, &'static str) {
    if !d.ready_by.is_empty() {
        return ((0..7).flat_map(|wd| d.ready_by.iter().filter_map(move |t| hhmm(t).map(|m| (wd, m)))).collect(), "configured");
    }
    if let Some(p) = learned.and_then(|l| l.peaks()) {
        return (p, "learned");
    }
    ((0..7).flat_map(|wd| DHW_DEFAULT_READY.iter().filter_map(move |t| hhmm(t).map(|m| (wd, m)))).collect(), "default")
}

pub fn minute_of_week(t: DateTime<Utc>, tz: Tz) -> u32 {
    let l = t.with_timezone(&tz);
    l.weekday().num_days_from_monday() * 1440 + l.hour() * 60 + l.minute()
}

/// Steps `k ≥ 1` whose start is the first step start at or after a peak: the charge must end by then.
pub fn ready_steps(peaks: &[(usize, u32)], times: &[DateTime<Utc>], tz: Tz) -> Vec<usize> {
    let mut out = vec![];
    for k in 1..times.len() {
        let (a, b) = (minute_of_week(times[k - 1], tz), minute_of_week(times[k], tz));
        let hit = peaks.iter().any(|(wd, m)| {
            let p = *wd as u32 * 1440 + m;
            if a < b {
                p > a && p <= b
            } else {
                p > a || p <= b
            }
        });
        if hit {
            out.push(k);
        }
    }
    out
}

/// Steps of the legionella day before its deadline, unless done in the last 6 days.
pub fn legionella_window(d: &DhwCfg, times: &[DateTime<Utc>], tz: Tz, done: Option<DateTime<Utc>>) -> Option<(usize, usize)> {
    if !d.legionella.enabled || times.is_empty() {
        return None;
    }
    if done.is_some_and(|t| times[0] - t < Duration::days(6)) {
        return None;
    }
    let deadline = hhmm(&d.legionella.time).unwrap_or(1080);
    let ks: Vec<usize> = (0..times.len())
        .filter(|k| {
            let l = times[*k].with_timezone(&tz);
            crate::core::climate_schedule::DAYS[l.weekday().num_days_from_monday() as usize] == d.legionella.day && l.hour() * 60 + l.minute() < deadline
        })
        .collect();
    Some((*ks.first()?, *ks.last()? + 1))
}

/// Plan one cylinder. `t0`: temperature now; `forced`: boost / top-up now; `used_kw`: electric power already
/// planned by other cylinders per step (updated), kept under `cap`.
#[allow(clippy::too_many_arguments)]
pub fn plan_cylinder(
    c: &Cyl,
    t0: f64,
    hz: &Horizon,
    ready: &[usize],
    legionella: Option<(usize, usize)>,
    forced: Option<JobKind>,
    used_kw: &mut [f64],
    cap: Option<f64>,
) -> DhwPlan {
    let n = hz.steps();
    let step_h = hz.step_h;
    let price = |k: usize| if c.electric { hz.price.get(k).copied().unwrap_or(0.3) } else { hz.gas_price };
    let steps_for = |from: f64, to: f64| ((c.hours(from, to) * 1.1 / step_h).ceil() as usize).max(1);
    let mut slots = vec![false; n];
    let mut jobs: Vec<Job> = vec![];
    let fits = |used: &[f64], k: usize| cap.is_none_or(|cap| c.electric_kw() <= 0.0 || used[k] + c.electric_kw() <= cap + 1e-9);
    // Cheapest feasible start in `lo..=hi` for `m` steps; the standing loss until `until` breaks ties toward late.
    let cheapest = |lo: usize, hi: usize, m: usize, until: usize, used: &[f64]| -> Option<usize> {
        let mut best: Option<(f64, usize)> = None;
        for s in lo..=hi.min(n.saturating_sub(m)) {
            if !(s..s + m).all(|k| fits(used, k)) {
                continue;
            }
            let energy: f64 = (s..s + m).map(|k| price(k) * c.heat_kw * c.input_factor * step_h).sum();
            let idle_h = until.saturating_sub(s + m) as f64 * step_h;
            let loss = idle_h * c.loss_per_h * (c.charged_c - TANK_AMBIENT_C) * c.kwh_per_c * price(s) * c.input_factor;
            let cost = energy + loss;
            if best.is_none_or(|(b, _)| cost <= b + 1e-9) {
                best = Some((cost, s));
            }
        }
        best.map(|b| b.1)
    };
    let mark = |slots: &mut Vec<bool>, used: &mut [f64], from: usize, to: usize| {
        for k in from..to.min(n) {
            if !slots[k] {
                slots[k] = true;
                used[k] += c.electric_kw();
            }
        }
    };
    // (temperature, step it holds at)
    let mut t = (t0, 0usize);
    let forced = forced.or((t0 < c.min_c).then_some(JobKind::TopUp));
    if let Some(kind) = forced {
        let m = steps_for(t0, c.charged_c).min(n);
        mark(&mut slots, used_kw, 0, m);
        jobs.push(Job { kind, from: 0, to: m, ready: None, target_c: c.charged_c });
        t = (c.charged_c, m);
    }
    for &r in ready {
        if r < t.1 {
            continue;
        }
        let pre = c.decay(t.0, (r - t.1) as f64 * step_h);
        if pre < c.ready_c {
            let m = steps_for(pre, c.charged_c);
            let s = if r >= t.1 + m { cheapest(t.1, r - m, m, r, used_kw).unwrap_or(r - m) } else { t.1 };
            let e = (s + m).min(n);
            mark(&mut slots, used_kw, s, e);
            jobs.push(Job { kind: JobKind::Peak, from: s, to: e, ready: Some(r), target_c: c.charged_c });
            t = (c.decay(c.charged_c, r.saturating_sub(e) as f64 * step_h), r);
        } else {
            t = (pre, r);
        }
        // The draw of the peak.
        t.0 = (t.0 - c.draw_drop_c).max(TANK_AMBIENT_C);
    }
    if let Some((a, b)) = legionella {
        let m = steps_for(c.charged_c - c.draw_drop_c, c.legionella_c);
        let s = if b >= a + m { cheapest(a, b - m, m, b, used_kw).unwrap_or(a) } else { a };
        let e = (s + m).min(b.max(s + 1)).min(n);
        mark(&mut slots, used_kw, s, e);
        jobs.push(Job { kind: JobKind::Legionella, from: s, to: e, ready: None, target_c: c.legionella_c });
    }
    jobs.sort_by_key(|j| j.from);
    // Expected temperature and cost.
    let mut temp = Vec::with_capacity(n);
    let mut cur = t0;
    let mut cost = 0.0;
    for (k, on) in slots.iter().enumerate() {
        temp.push(cur);
        let tgt = jobs.iter().filter(|j| (j.from..j.to).contains(&k)).map(|j| j.target_c).fold(c.charged_c, f64::max);
        if *on && cur < tgt {
            let dt = (c.rate * step_h).min(tgt - cur);
            cost += dt * c.kwh_per_c * c.input_factor * price(k);
            cur += dt;
        } else {
            cur = c.decay(cur, step_h);
        }
        if ready.contains(&(k + 1)) {
            cur = (cur - c.draw_drop_c).max(TANK_AMBIENT_C);
        }
    }
    DhwPlan { id: c.id.clone(), slots, jobs, temp, ready: ready.to_vec(), cost }
}

/// Reserve the cylinders' electric load and coil priority in the horizon.
pub fn apply(cyls: &[Cyl], plans: &[DhwPlan], hz: &mut Horizon, n_sources: usize) {
    let n = hz.steps();
    hz.reserved_kw = vec![0.0; n];
    hz.source_busy = vec![vec![false; n_sources]; n];
    for (c, p) in cyls.iter().zip(plans) {
        for (k, on) in p.slots.iter().enumerate().take(n) {
            if !on {
                continue;
            }
            hz.reserved_kw[k] += c.electric_kw();
            if let (Some(si), true) = (c.source, c.priority) {
                if si < n_sources {
                    hz.source_busy[k][si] = true;
                }
            }
        }
    }
}

/// Why-texts of a cylinder's jobs, e.g. "Hot water: charging 05:30–06:30, ready for the 06:30 peak".
pub fn describe(c: &Cyl, p: &DhwPlan, hz: &Horizon, tz: Tz, unit: &str) -> Vec<super::planner::Decision> {
    let hm = |t: DateTime<Utc>| t.with_timezone(&tz).format("%H:%M").to_string();
    let step = Duration::seconds((hz.step_h * 3600.0) as i64);
    let at = |k: usize| hz.times.first().map(|t0| *t0 + step * k as i32).unwrap_or_else(Utc::now);
    p.jobs
        .iter()
        .map(|j| {
            let (from, to) = (at(j.from), at(j.to));
            let avg = if c.electric { (j.from..j.to).filter_map(|k| hz.price.get(k)).sum::<f64>() / (j.to - j.from).max(1) as f64 } else { hz.gas_price };
            let cheap = c.electric && (j.from..j.to).all(|k| hz.cheap(k));
            let job = match j.kind {
                JobKind::TopUp => "top_up",
                JobKind::Boost => "boost",
                JobKind::Peak => "peak",
                JobKind::Legionella => "legionella",
            };
            let peak = j.ready.map(at);
            let m = crate::i18n::Msg::new("heating.decision.dhw")
                .p("subject", c.name.clone())
                .p("from", from.with_timezone(&tz).to_rfc3339())
                .p("to", to.with_timezone(&tz).to_rfc3339())
                .p("job", job)
                .p("min", c.min_c.round())
                .p("target", j.target_c.round())
                .p("peak", peak.unwrap_or(to).with_timezone(&tz).to_rfc3339())
                .p("cheap", if cheap { "yes" } else { "no" })
                .p("price", (avg * 100.0).round() / 100.0)
                .p("unit", unit);
            let en = [
                ("from", serde_json::json!(hm(from))),
                ("to", serde_json::json!(hm(to))),
                ("peak", serde_json::json!(peak.map(hm).unwrap_or_default())),
                ("price", serde_json::json!(format!("{avg:.2}"))),
                ("min", serde_json::json!(format!("{:.0}", c.min_c))),
                ("target", serde_json::json!(format!("{:.0}", j.target_c))),
            ];
            super::planner::decision(
                from.with_timezone(&tz).to_rfc3339(),
                to.with_timezone(&tz).to_rfc3339(),
                c.name.clone(),
                super::said::Said::with_en(m, &en),
            )
        })
        .collect()
}
