//! House-level planner (MPC-lite) over a 24–36 h horizon.
//!
//! Decision variables are the *slow* actuators only: underfloor circuits
//! (pump / zone valve, i.e. slab charging) and non-thermostatic direct
//! electric emitters (mats, screed). Fast emitters (TRVs, radiators on a
//! relay, IR, convectors, AC) keep thermostatic control inside the
//! simulation, with setpoints chosen by policy from the comfort band:
//! zones with a slab only let their radiators top up the *air* below the band
//! minimum; door hold-off parks radiators; eco-when-expensive lowers to the
//! band minimum; "preheat before cheap end" lifts toward the band max.
//!
//! Search: greedy local search on the binary slot matrix (flip the slot with
//! the best cost decrease, verified by simulation, repeat), warm-started from
//! the previous plan. Cost = Σ energy × price + comfort penalties (below min
//! heavy, below ideal light, above max heavy, floor-surface targets). Each
//! candidate re-simulates only from the flipped step on, so a plan for a
//! typical house costs a few thousand model steps: milliseconds on a Pi 2,
//! no solver crate. An LP would need a linear model, which hysteresis
//! thermostats, stages and power caps are not; full dynamic programming over
//! the joint state is exponential in the number of zones.
//!
//! A buffer tank adds one more on/off row (charge slots). Its circuits draw
//! stored heat, so they are never tariff-blocked, and each start of the
//! buffer's source costs a penalty (gas: few long burns). Hot-water cylinders
//! are planned first (`dhw.rs`) and enter as reserved power / busy boilers.

use super::model::{Flow, HState, House, Inputs};
use super::said::Said;
use crate::i18n::Msg;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Default)]
pub struct ZoneLine {
    pub min: Vec<f64>,
    pub ideal: Vec<f64>,
    pub max: Vec<f64>,
    pub floor_target: Vec<Option<f64>>,
    /// Expected door-open fraction.
    pub door: Vec<f64>,
    /// Radiators parked (door open / hold-off).
    pub door_hold: Vec<bool>,
    /// Frost protection only (window open, off).
    pub frost: Vec<bool>,
    /// Short air top-up right after a door hold-off ended.
    pub topup: Vec<bool>,
    pub eco_when_expensive: bool,
    pub preheat_cheap_end: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Horizon {
    pub times: Vec<DateTime<Utc>>,
    pub step_h: f64,
    pub outdoor: Vec<f64>,
    /// Electric price per step.
    pub price: Vec<f64>,
    pub gas_price: f64,
    pub frost_temp: f64,
    pub zones: Vec<ZoneLine>,
    /// Electric power reserved by hot-water charging per step (kW).
    pub reserved_kw: Vec<f64>,
    /// Per step, per source: busy with hot-water priority.
    pub source_busy: Vec<Vec<bool>>,
}

impl Horizon {
    pub fn steps(&self) -> usize {
        self.times.len()
    }
    fn range(&self) -> (f64, f64) {
        self.price.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)))
    }
    pub fn cheap(&self, k: usize) -> bool {
        let (lo, hi) = self.range();
        hi - lo > 1e-6 && self.price.get(k).is_some_and(|p| *p <= lo + 0.25 * (hi - lo))
    }
    pub fn expensive(&self, k: usize) -> bool {
        let (lo, hi) = self.range();
        hi - lo > 1e-6 && self.price.get(k).is_some_and(|p| *p >= lo + 0.75 * (hi - lo))
    }
    fn substeps(&self) -> usize {
        ((self.step_h / 0.25).ceil() as usize).max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Var {
    Circuit(usize),
    Emitter(usize),
    /// Buffer tank charging.
    Buffer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Planned,
    Baseline,
}

/// A circuit fed by the buffer: its heat was bought when the buffer charged, so it simply runs on its
/// zones' thermostat and only the charge times are decisions.
pub fn on_buffer_circuit(h: &House, c: usize) -> bool {
    h.buffer.as_ref().is_some_and(|b| b.circuits.get(c).copied().unwrap_or(false))
}

pub fn decision_vars(h: &House) -> Vec<Var> {
    let mut v: Vec<Var> = h
        .circuits
        .iter()
        .enumerate()
        .filter(|(i, c)| c.underfloor && !on_buffer_circuit(h, *i) && h.emitters.iter().any(|e| e.circuit == Some(*i)))
        .map(|(i, _)| Var::Circuit(i))
        .collect();
    v.extend(h.emitters.iter().enumerate().filter(|(_, e)| e.direct && !e.thermostatic).map(|(i, _)| Var::Emitter(i)));
    if h.buffer.is_some() {
        v.push(Var::Buffer);
    }
    v
}

/// Penalty per start of the buffer's source: a gas burner wears and burns dirty when it cycles.
pub fn start_penalty(h: &House) -> f64 {
    match &h.buffer {
        Some(b) if !h.sources[b.source].electric => 0.15,
        Some(_) => 0.02,
        None => 0.0,
    }
}

/// Charge the buffer at step `k`: the plan's slot, or (baseline) a thermostat between min_useful + 5 and max − 5.
/// A fuel burner, once started, fills the tank (2° short of max): one long burn instead of several short ones.
pub fn buffer_request(h: &House, st: &mut HState, k: usize, vars: &[Var], slots: &[Vec<bool>], policy: Policy) -> bool {
    let Some(b) = &h.buffer else { return false };
    match policy {
        Policy::Planned => {
            let slot = vars.iter().position(|v| *v == Var::Buffer).is_some_and(|i| slots.get(i).and_then(|s| s.get(k)).copied().unwrap_or(false));
            let burn = !h.sources[b.source].electric && st.buffer_calling && st.buffer_t < b.max_c - 2.0;
            st.buffer_calling = slot || burn;
            st.buffer_calling
        }
        Policy::Baseline => {
            if st.buffer_t < b.min_useful + 5.0 {
                st.buffer_calling = true;
            } else if st.buffer_t > b.max_c - 5.0 {
                st.buffer_calling = false;
            }
            st.buffer_calling
        }
    }
}

fn zone_has_slab(h: &House, z: usize) -> bool {
    h.emitters.iter().any(|e| e.zone == z && e.surf_rise > 0.0 && !e.thermostatic && !e.direct)
}

const HYST: f64 = 0.2;

/// Setpoint of the thermostatic emitters of zone `z` at step `k`.
pub fn trv_setpoint(h: &House, hz: &Horizon, z: usize, k: usize, policy: Policy) -> f64 {
    let zl = &hz.zones[z];
    if zl.frost[k] {
        return hz.frost_temp;
    }
    if policy == Policy::Baseline {
        return zl.ideal[k];
    }
    if zl.door_hold[k] {
        return hz.frost_temp;
    }
    if zl.topup.get(k).copied().unwrap_or(false) {
        return zl.ideal[k] + 1.0;
    }
    if zone_has_slab(h, z) {
        // The slab carries the base load; TRVs only top up the air, a bit
        // below ideal so they never compete with the (cheaper) slab.
        return (zl.ideal[k] - 0.6).max(zl.min[k] + 0.5);
    }
    // Preheat: radiators reach the next comfort block on time (up to 1 h early).
    let ahead = ((1.0 / hz.step_h.max(1e-6)).round() as usize).max(1);
    if let Some(&next) = zl.ideal.get(k + ahead) {
        if next > zl.ideal[k] + 0.1 {
            return next;
        }
    }
    if zl.eco_when_expensive && hz.expensive(k) {
        return zl.min[k] + 0.2;
    }
    if zl.preheat_cheap_end && hz.cheap(k) && !hz.cheap(k + 2) {
        return (zl.max[k] - 0.5).max(zl.ideal[k]);
    }
    zl.ideal[k]
}

/// Requested emitter inputs at step `k` (updates hysteresis memory).
pub fn request(h: &House, st: &mut HState, hz: &Horizon, k: usize, vars: &[Var], slots: &[Vec<bool>], policy: Policy) -> Vec<f64> {
    let slot = |v: Var| vars.iter().position(|x| *x == v).is_some_and(|i| slots.get(i).and_then(|s| s.get(k)).copied().unwrap_or(false));
    // Circuit thermostats: every underfloor circuit in the baseline, buffer circuits always.
    for (ci, c) in h.circuits.iter().enumerate() {
        if (policy == Policy::Baseline && c.underfloor) || on_buffer_circuit(h, ci) {
            let zones: Vec<usize> = h.emitters.iter().filter(|e| e.circuit == Some(ci)).map(|e| e.zone).collect();
            let ops: Vec<(f64, f64)> = zones.iter().map(|z| (h.operative(st, *z), hz.zones[*z].ideal[k])).collect();
            if ops.iter().any(|(o, t)| *o < t - HYST) {
                st.circuit_calling[ci] = true;
            } else if ops.iter().all(|(o, t)| *o > t + HYST) {
                st.circuit_calling[ci] = false;
            }
        }
    }
    let mut u = vec![0.0; h.emitters.len()];
    for (i, e) in h.emitters.iter().enumerate() {
        let z = e.zone;
        let zl = &hz.zones[z];
        if e.thermostatic {
            let sp = trv_setpoint(h, hz, z, k, policy);
            let sensed =
                if matches!(e.kind, super::config::EmitterKind::IrPanel | super::config::EmitterKind::Convector | super::config::EmitterKind::AirConditioner) {
                    h.operative(st, z)
                } else {
                    st.air[z]
                };
            if sensed < sp - HYST {
                st.calling[i] = true;
            } else if sensed > sp + HYST {
                st.calling[i] = false;
            }
            u[i] = if st.calling[i] { 1.0 } else { 0.0 };
            continue;
        }
        let on = match (policy, e.circuit) {
            (Policy::Planned, Some(c)) if on_buffer_circuit(h, c) => st.circuit_calling[c],
            (Policy::Planned, Some(c)) => slot(Var::Circuit(c)) && !blocked(h, hz, Var::Circuit(c), k),
            (Policy::Planned, None) => slot(Var::Emitter(i)) && !zl.frost[k],
            (Policy::Baseline, Some(c)) => st.circuit_calling[c],
            (Policy::Baseline, None) => {
                let (val, target) = match (zl.floor_target[k], h.floor_surface(st, z)) {
                    (Some(t), Some(f)) => (f, t),
                    _ => (h.operative(st, z), zl.ideal[k]),
                };
                if val < target - HYST {
                    st.calling[i] = true;
                } else if val > target + HYST {
                    st.calling[i] = false;
                }
                st.calling[i] && !zl.frost[k]
            }
        };
        u[i] = if on { 1.0 } else { 0.0 };
    }
    u
}

/// Comfort penalty (cost units per hour) of one zone.
pub fn penalty(op: f64, min: f64, ideal: f64, max: f64, floor: Option<f64>, floor_target: Option<f64>) -> f64 {
    let mut p = 0.0;
    if op < min {
        let d = min - op;
        p += 3.0 * d + 6.0 * d * d;
    }
    if op < ideal {
        p += 0.3 * (ideal - op).min(ideal - min + 2.0);
    }
    if op > max {
        let d = op - max;
        p += 2.0 * d + 4.0 * d * d;
    }
    if let (Some(t), Some(f)) = (floor_target, floor) {
        if f < t {
            let d = t - f;
            p += 1.0 * d + 1.5 * d * d;
        }
    }
    p
}

#[derive(Debug, Clone, Default)]
pub struct StepRec {
    pub source_kw: Vec<f64>,
    pub source_stages: Vec<u32>,
    pub direct_kw: f64,
    pub emitter_kw: Vec<f64>,
    pub emitter_u: Vec<f64>,
    pub op: Vec<f64>,
    pub air: Vec<f64>,
    pub floor: Vec<Option<f64>>,
    pub cost: f64,
    /// Energy bought this step (kWh).
    pub kwh: f64,
    pub penalty: f64,
    /// Buffer mean temperature at the step end, heat into it (kW, step mean).
    pub buffer_t: f64,
    pub buffer_kw: f64,
    pub charging: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RunOut {
    pub cost: f64,
    pub penalty: f64,
    pub energy_kwh: f64,
    /// Starts of the buffer's source.
    pub source_starts: u32,
    /// State at the start of each step (from `from` on).
    pub starts: Vec<HState>,
    pub recs: Vec<StepRec>,
}

fn energy_cost(h: &House, hz: &Horizon, k: usize, f: &Flow, dt: f64) -> (f64, f64) {
    let pe = hz.price.get(k).copied().unwrap_or(0.3);
    let mut cost = f.direct_kw * dt * pe;
    let mut kwh = f.direct_kw * dt;
    for (s, kw) in f.source_kw.iter().enumerate() {
        let p = if h.sources[s].electric { pe } else { hz.gas_price };
        cost += kw * dt * p;
        kwh += kw * dt;
    }
    (cost, kwh)
}

/// Simulate steps `from..` starting in `init`.
#[allow(clippy::too_many_arguments)]
pub fn run(h: &House, init: &HState, hz: &Horizon, vars: &[Var], slots: &[Vec<bool>], policy: Policy, from: usize, record: bool) -> RunOut {
    let mut st = init.clone();
    let mut out = RunOut::default();
    let n_sub = hz.substeps();
    let dt = hz.step_h / n_sub as f64;
    for k in from..hz.steps() {
        if record {
            out.starts.push(st.clone());
        }
        let door: Vec<f64> = hz.zones.iter().map(|z| z.door[k]).collect();
        let mut rec = StepRec {
            source_kw: vec![0.0; h.sources.len()],
            source_stages: vec![0; h.sources.len()],
            emitter_kw: vec![0.0; h.emitters.len()],
            emitter_u: vec![0.0; h.emitters.len()],
            ..Default::default()
        };
        let busy = hz.source_busy.get(k).cloned().unwrap_or_default();
        for _ in 0..n_sub {
            let u = request(h, &mut st, hz, k, vars, slots, policy);
            let inp = Inputs {
                buffer_charge: buffer_request(h, &mut st, k, vars, slots, policy),
                reserved_kw: hz.reserved_kw.get(k).copied().unwrap_or(0.0),
                source_busy: busy.clone(),
            };
            rec.charging |= inp.buffer_charge;
            let f = h.advance_with(&mut st, &u, &inp, hz.outdoor[k], &door, dt);
            let (c, kwh) = energy_cost(h, hz, k, &f, dt);
            out.cost += c;
            out.energy_kwh += kwh;
            rec.cost += c;
            rec.kwh += kwh;
            if let Some(b) = &h.buffer {
                let on = f.source_kw[b.source] > 0.01;
                if on && !st.buffer_src_on {
                    out.source_starts += 1;
                    out.penalty += start_penalty(h);
                    rec.penalty += start_penalty(h);
                }
                st.buffer_src_on = on;
                rec.buffer_kw += f.buffer_kw / n_sub as f64;
            }
            for (z, zl) in hz.zones.iter().enumerate().take(h.zones.len()) {
                let p = penalty(h.operative(&st, z), zl.min[k], zl.ideal[k], zl.max[k], h.floor_surface(&st, z), zl.floor_target[k]) * dt;
                out.penalty += p;
                rec.penalty += p;
            }
            if record {
                let w = 1.0 / n_sub as f64;
                for (s, kw) in f.source_kw.iter().enumerate() {
                    rec.source_kw[s] += kw * w;
                    rec.source_stages[s] = rec.source_stages[s].max(f.source_stages[s]);
                }
                rec.direct_kw += f.direct_kw * w;
                #[expect(clippy::needless_range_loop, reason = "i indexes four per-emitter vectors in step")]
                for i in 0..h.emitters.len() {
                    rec.emitter_kw[i] += f.emitter_kw[i] * w;
                    rec.emitter_u[i] += u[i] * w;
                }
            }
        }
        if record {
            rec.op = (0..h.zones.len()).map(|z| h.operative(&st, z)).collect();
            rec.air = st.air.clone();
            rec.floor = (0..h.zones.len()).map(|z| h.floor_surface(&st, z)).collect();
            rec.buffer_t = st.buffer_t;
            out.recs.push(rec);
        }
    }
    out
}

/// Slow slab circuits never run in the expensive part of the price range:
/// their heat is released over many hours, so the planner charges them in
/// cheap or normal hours and the TRVs top up the air meanwhile.
/// Circuits on a buffer draw stored heat and are never blocked.
pub fn blocked(h: &House, hz: &Horizon, v: Var, k: usize) -> bool {
    matches!(v, Var::Circuit(c) if h.circuits[c].underfloor && !h.buffer.as_ref().is_some_and(|b| b.circuits[c])) && hz.expensive(k)
}

/// Optimise the slot matrix. `warm`: previous plan shifted to this horizon.
pub fn optimize(h: &House, init: &HState, hz: &Horizon, vars: &[Var], warm: Option<Vec<Vec<bool>>>, max_iters: usize) -> Vec<Vec<bool>> {
    let k_n = hz.steps();
    let cold = warm.as_ref().is_none_or(|w| w.len() != vars.len() || w.iter().any(|s| s.len() != k_n));
    let mut slots: Vec<Vec<bool>> = warm.filter(|_| !cold).unwrap_or_else(|| vec![vec![false; k_n]; vars.len()]);
    if vars.is_empty() || k_n == 0 {
        return slots;
    }
    let buffer_var = vars.iter().position(|v| *v == Var::Buffer);
    // Cold start: an electric buffer begins charged in every cheap step; the search drops what is not needed.
    if let (true, Some(bi), Some(b)) = (cold, buffer_var, &h.buffer) {
        if h.sources[b.source].electric {
            slots[bi] = (0..k_n).map(|k| hz.cheap(k)).collect();
        }
    }
    // Per-step costs of the current plan, and states at step starts.
    let eval = |slots: &Vec<Vec<bool>>| {
        let r = run(h, init, hz, vars, slots, Policy::Planned, 0, true);
        let mut prefix = vec![0.0; k_n + 1];
        for k in 0..k_n {
            prefix[k + 1] = prefix[k] + r.recs[k].cost + r.recs[k].penalty;
        }
        (r.cost + r.penalty, r.starts, prefix)
    };
    let (mut total, mut starts, mut prefix) = eval(&slots);
    // Flip (v, k), and also `j` of the same variable for a shift move.
    let flip = |slots: &mut Vec<Vec<bool>>, v: usize, k: usize, j: Option<usize>| {
        slots[v][k] = !slots[v][k];
        if let Some(j) = j {
            slots[v][j] = !slots[v][j];
        }
    };
    for _ in 0..max_iters {
        let before = total;
        let mut cands: Vec<(f64, usize, usize, Option<usize>)> = vec![];
        for v in 0..vars.len() {
            for k in 0..k_n {
                if blocked(h, hz, vars[v], k) {
                    continue;
                }
                flip(&mut slots, v, k, None);
                let r = run(h, &starts[k], hz, vars, &slots, Policy::Planned, k, false);
                flip(&mut slots, v, k, None);
                let c = prefix[k] + r.cost + r.penalty;
                if c < total - 1e-4 {
                    cands.push((c - total, v, k, None));
                }
            }
        }
        // Buffer charge is stored, so moving a charge step earlier into a cheaper step keeps the heat
        // and saves money; single flips cannot see that (each half alone looks worse).
        if let Some(bi) = buffer_var {
            for k in 0..k_n {
                if !slots[bi][k] {
                    continue;
                }
                let earlier =
                    (0..k).filter(|j| !slots[bi][*j] && hz.price[*j] < hz.price[k] - 1e-9).min_by(|a, b| hz.price[*a].total_cmp(&hz.price[*b]).then(b.cmp(a)));
                let Some(j) = earlier else { continue };
                flip(&mut slots, bi, k, Some(j));
                let r = run(h, &starts[j], hz, vars, &slots, Policy::Planned, j, false);
                flip(&mut slots, bi, k, Some(j));
                let c = prefix[j] + r.cost + r.penalty;
                if c < total - 1e-4 {
                    cands.push((c - total, bi, k, Some(j)));
                }
            }
        }
        if cands.is_empty() {
            break;
        }
        cands.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut improved = false;
        for (_, v, k, j) in cands.into_iter().take(6) {
            flip(&mut slots, v, k, j);
            let (c, s, p) = eval(&slots);
            if c < total - 1e-4 {
                total = c;
                starts = s;
                prefix = p;
                improved = true;
            } else {
                flip(&mut slots, v, k, j);
            }
        }
        // Converged: a whole pass bought less than `CONVERGED` (a tenth of a cent).
        if !improved || before - total < CONVERGED {
            break;
        }
    }
    slots
}

/// Smallest whole-pass cost improvement worth another optimiser pass.
const CONVERGED: f64 = 1e-3;

// ---------------------------------------------------------------------------
// Plan output
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct SeriesSource {
    pub id: String,
    pub power_kw: Vec<f64>,
    pub stages: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesOnOff {
    pub id: String,
    pub on: Vec<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesEmitter {
    pub id: String,
    pub zone: String,
    pub level: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesZone {
    pub id: String,
    pub operative: Vec<f64>,
    pub air: Vec<f64>,
    pub floor: Vec<Option<f64>>,
    pub min: Vec<f64>,
    pub ideal: Vec<f64>,
    pub max: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesBuffer {
    pub charge_pct: Vec<f64>,
    pub kwh: Vec<f64>,
    pub charging: Vec<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub text: String,
    /// `{text: key, params}` of `text` (docs/i18n.md); `null` in older stored decisions.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub i18n: Value,
    /// What this block saved against the thermostat-only baseline (€, ≥ 0): its energy priced at the
    /// baseline's average price minus what it actually cost. Scaled so the blocks never add up to more
    /// than the plan's total saving.
    #[serde(default)]
    pub saved: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub computed_at: String,
    pub step_min: f64,
    pub horizon_h: f64,
    pub times: Vec<String>,
    pub price: Vec<f64>,
    pub outdoor: Vec<f64>,
    /// Total planned heating input power per step (kW).
    pub heat_kw: Vec<f64>,
    pub sources: Vec<SeriesSource>,
    pub circuits: Vec<SeriesOnOff>,
    pub emitters: Vec<SeriesEmitter>,
    pub zones: Vec<SeriesZone>,
    pub cost: f64,
    pub baseline_cost: f64,
    pub energy_kwh: f64,
    pub baseline_energy_kwh: f64,
    pub violation_min: f64,
    pub baseline_violation_min: f64,
    pub decisions: Vec<Decision>,
    pub headline: String,
    /// `{headline: key, params}`.
    pub i18n: Value,
    pub buffer: Option<SeriesBuffer>,
    /// Planned starts of the buffer's source.
    pub starts: u32,
    /// Hot-water cylinder plans (filled by the runtime).
    pub dhw: Vec<super::dhw::DhwPlan>,
    #[serde(skip)]
    pub slots: Vec<Vec<bool>>,
    #[serde(skip)]
    pub vars: Vec<Var>,
    #[serde(skip)]
    pub start: Option<DateTime<Utc>>,
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

/// A decision from its translatable text.
pub(super) fn decision(from: String, to: String, subject: String, text: Said) -> Decision {
    Decision { from, to, subject, i18n: text.i18n("text"), text: text.en, saved: 0.0 }
}

/// A why-text with the block's times and its price reason: `why` = `cheap` (cheap tariff), `burn` (a fuel
/// source charging the buffer in one long burn) or `price`. `times`: (param, RFC 3339, house-local "HH:MM").
fn price_said(m: Msg, cheap: bool, burn: Option<bool>, price: f64, unit: &str, en: &[(&str, Value)], times: &[(&str, String, String)]) -> Said {
    let why = if cheap {
        "cheap"
    } else if burn == Some(true) {
        "burn"
    } else {
        "price"
    };
    let mut m = m.p("why", why).p("price", r2(price)).p("unit", unit);
    let mut over: Vec<(&str, Value)> = en.to_vec();
    over.push(("price", json!(format!("{price:.2}"))));
    for (k, iso, local) in times {
        m = m.p(k, iso.clone());
        over.push((k, json!(local)));
    }
    Said::with_en(m, &over)
}

/// Minutes any zone spent below its band min (−0.1 tolerance).
pub fn violation_minutes(h: &House, hz: &Horizon, recs: &[StepRec]) -> f64 {
    let mut m = 0.0;
    for (k, r) in recs.iter().enumerate() {
        for z in 0..h.zones.len() {
            if r.op[z] < hz.zones[z].min[k] - 0.1 {
                m += hz.step_h * 60.0;
            }
        }
    }
    m
}

/// Plan the horizon and describe it.
pub fn plan(h: &House, init: &HState, hz: &Horizon, warm: Option<Vec<Vec<bool>>>, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Plan {
    let vars = decision_vars(h);
    let mut slots = optimize(h, init, hz, &vars, warm, 40);
    for (v, s) in vars.iter().zip(slots.iter_mut()) {
        for (k, on) in s.iter_mut().enumerate() {
            *on &= !blocked(h, hz, *v, k);
        }
    }
    let r = run(h, init, hz, &vars, &slots, Policy::Planned, 0, true);
    let b = run(h, init, hz, &vars, &slots, Policy::Baseline, 0, true);
    describe(h, hz, vars, slots, r, &b, tz, now)
}

#[allow(clippy::too_many_arguments)]
fn describe(h: &House, hz: &Horizon, vars: Vec<Var>, slots: Vec<Vec<bool>>, r: RunOut, b: &RunOut, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Plan {
    let k_n = hz.steps();
    let hm = |t: DateTime<Utc>| t.with_timezone(&tz).format("%H:%M").to_string();
    let iso = |t: DateTime<Utc>| t.with_timezone(&tz).to_rfc3339();
    let step = Duration::seconds((hz.step_h * 3600.0) as i64);
    let mut decisions = vec![];
    let unit = "€/kWh";
    // Saving attribution: each step's purchase is split over the heat each decision variable
    // delivered in it, and the block's share is priced against the baseline's average price.
    let base_price = if b.energy_kwh > 1e-6 { b.cost / b.energy_kwh } else { 0.0 };
    let var_heat = |k: usize, v: Var| -> f64 {
        let rec = &r.recs[k];
        match v {
            Var::Circuit(c) => h.emitters.iter().enumerate().filter(|(_, e)| e.circuit == Some(c)).map(|(i, _)| rec.emitter_kw[i]).sum(),
            Var::Emitter(i) => rec.emitter_kw[i],
            Var::Buffer => rec.buffer_kw,
        }
    };
    let total_heat = |k: usize| -> f64 {
        let rec = &r.recs[k];
        h.emitters.iter().enumerate().filter(|(_, e)| !e.circuit.is_some_and(|c| on_buffer_circuit(h, c))).map(|(i, _)| rec.emitter_kw[i]).sum::<f64>()
            + rec.buffer_kw
    };
    let block_saved = |v: Var, s: usize, e: usize| -> f64 {
        let (mut cost, mut kwh) = (0.0, 0.0);
        for (k, rec) in r.recs.iter().enumerate().take(e).skip(s) {
            let (part, all) = (var_heat(k, v), total_heat(k));
            if all > 1e-6 {
                let share = (part / all).clamp(0.0, 1.0);
                cost += rec.cost * share;
                kwh += rec.kwh * share;
            }
        }
        (kwh * base_price - cost).max(0.0)
    };
    for (vi, v) in vars.iter().enumerate() {
        let mut k = 0;
        while k < k_n {
            if !slots[vi][k] {
                k += 1;
                continue;
            }
            let s = k;
            while k < k_n && slots[vi][k] {
                k += 1;
            }
            let e = k;
            let avg_price = hz.price[s..e].iter().sum::<f64>() / (e - s) as f64;
            let cheap = (s..e).all(|x| hz.cheap(x));
            let (from, to) = (hz.times[s], hz.times[s] + step * (e - s) as i32);
            let pushed = decisions.len();
            let saved = block_saved(*v, s, e);
            let times = [("from", iso(from), hm(from)), ("to", iso(to), hm(to))];
            match v {
                Var::Circuit(c) => {
                    let zones: Vec<usize> = {
                        let mut z: Vec<usize> = h.emitters.iter().filter(|x| x.circuit == Some(*c)).map(|x| x.zone).collect();
                        z.dedup();
                        z
                    };
                    let z = zones.first().copied().unwrap_or(0);
                    // How long the stored heat carries the zone afterwards.
                    let next_on = (e..k_n).find(|x| slots[vi][*x]).unwrap_or(k_n);
                    let coast_min = (e..next_on).map(|x| r.recs[x].op[z]).fold(f64::INFINITY, f64::min);
                    let until = (e..next_on).find(|x| r.recs[*x].op[z] < hz.zones[z].min[*x]).map(|x| hz.times[x]).unwrap_or(hz.times[next_on.min(k_n - 1)]);
                    let peak = (s..e.min(k_n)).map(|x| r.recs[x].op[z]).fold(f64::NEG_INFINITY, f64::max);
                    let subject = h.circuits[*c].name.clone();
                    let text = if next_on > e && coast_min.is_finite() && e < k_n {
                        price_said(
                            Msg::new("heating.decision.slab")
                                .p("subject", subject.clone())
                                .p("zone", h.zones[z].name.clone())
                                .p("peak", r1(peak))
                                .p("low", r1(coast_min))
                                .p("until", iso(until)),
                            cheap,
                            None,
                            avg_price,
                            unit,
                            &[("peak", json!(format!("{peak:.1}"))), ("low", json!(format!("{coast_min:.1}"))), ("until", json!(hm(until)))],
                            &times,
                        )
                    } else {
                        price_said(
                            Msg::new("heating.decision.keep_band").p("subject", subject.clone()).p("zone", h.zones[z].name.clone()),
                            cheap,
                            None,
                            avg_price,
                            unit,
                            &[],
                            &times,
                        )
                    };
                    decisions.push(decision(iso(from), iso(to), subject, text));
                }
                Var::Emitter(i) => {
                    let em = &h.emitters[*i];
                    let z = em.zone;
                    // A floor-comfort block starting within 2 h of the end of this run.
                    let horizon_2h = (e + (2.0 / hz.step_h).ceil() as usize).min(k_n);
                    let target = (s..horizon_2h).find_map(|x| hz.zones[z].floor_target[x].map(|t| (x, t)));
                    let subject = format!("{} {}", h.zones[z].name, em.name.to_lowercase());
                    let text = match target {
                        Some((x, t)) => {
                            let reached = r.recs.get(x).and_then(|rec| rec.floor[z]).unwrap_or(t).min(t + 2.0);
                            let m = Msg::new("heating.decision.floor")
                                .p("subject", subject.clone())
                                .p("from", iso(from))
                                .p("to", iso(to))
                                .p("floor", reached.round())
                                .p("at", iso(hz.times[x]))
                                .p("target", t.round())
                                .p("cheap", yes(cheap));
                            Said::with_en(
                                m,
                                &[
                                    ("from", json!(hm(from))),
                                    ("to", json!(hm(to))),
                                    ("at", json!(hm(hz.times[x]))),
                                    ("floor", json!(format!("{reached:.0}"))),
                                    ("target", json!(format!("{t:.0}"))),
                                ],
                            )
                        }
                        None => price_said(
                            Msg::new("heating.decision.keep_band").p("subject", subject.clone()).p("zone", h.zones[z].name.clone()),
                            cheap,
                            None,
                            avg_price,
                            unit,
                            &[],
                            &times,
                        ),
                    };
                    decisions.push(decision(iso(from), iso(to), subject, text));
                }
                Var::Buffer => {
                    let Some(b) = &h.buffer else { continue };
                    let kwh: f64 = (s..e).map(|x| r.recs[x].buffer_kw * hz.step_h).sum();
                    let end = r.recs.get(e.saturating_sub(1)).map_or(0.0, |x| b.stored_kwh(x.buffer_t));
                    let src = &h.sources[b.source];
                    let m = Msg::new("heating.decision.buffer").p("kwh", kwh.round()).p("left", end.round());
                    let text = price_said(
                        m,
                        cheap,
                        Some(!src.electric),
                        avg_price,
                        unit,
                        &[("kwh", json!(format!("{kwh:.0}"))), ("left", json!(format!("{end:.0}")))],
                        &times,
                    );
                    decisions.push(decision(iso(from), iso(to), "Buffer tank".into(), text));
                }
            }
            if decisions.len() > pushed {
                if let Some(d) = decisions.last_mut() {
                    d.saved = saved;
                }
            }
        }
    }
    // Radiator demand summary per source.
    for (si, s) in h.sources.iter().enumerate() {
        let trv_steps: Vec<usize> = (0..k_n)
            .filter(|k| {
                r.recs[*k].source_kw[si] > 0.01
                    && !vars.iter().enumerate().any(|(vi, v)| matches!(v, Var::Circuit(c) if h.circuits[*c].source == si) && slots[vi][*k])
                    && !(h.buffer.as_ref().is_some_and(|b| b.source == si) && r.recs[*k].charging)
            })
            .collect();
        if !trv_steps.is_empty() {
            let hours = trv_steps.len() as f64 * hz.step_h;
            let expensive = trv_steps.iter().filter(|k| hz.expensive(**k)).count() as f64 * hz.step_h;
            let m = Msg::new("heating.decision.radiators")
                .p("source", s.name.clone())
                .p("hours", r1(hours))
                .p("expensive", yes(expensive > 0.0))
                .p("expensive_h", r1(expensive));
            let text = Said::with_en(m, &[("hours", json!(format!("{hours:.1}"))), ("expensive_h", json!(format!("{expensive:.1}")))]);
            decisions.push(decision(iso(hz.times[trv_steps[0]]), iso(hz.times[*trv_steps.last().unwrap_or(&0)] + step), s.name.clone(), text));
        }
    }
    // The blocks never claim more than the plan saved in total.
    let claimed: f64 = decisions.iter().map(|d| d.saved).sum();
    let total_saved = (b.cost - r.cost).max(0.0);
    let scale = if claimed > total_saved && claimed > 1e-9 { total_saved / claimed } else { 1.0 };
    for d in &mut decisions {
        d.saved = (d.saved * scale * 1000.0).round() / 1000.0;
    }
    decisions.sort_by(|a, b| a.from.cmp(&b.from));
    // Headline: the next heat-ahead decision (slab / mat); the TRV summary only as fallback.
    let live = |d: &&Decision| DateTime::parse_from_rfc3339(&d.to).map(|t| t.with_timezone(&Utc) > now).unwrap_or(false);
    let is_source = |d: &&Decision| h.sources.iter().any(|s| s.name == d.subject);
    let lead = decisions.iter().filter(live).find(|d| !is_source(d)).or_else(|| decisions.iter().find(live));
    let (headline, i18n) = match lead {
        Some(d) => (d.text.clone(), if d.i18n.is_null() { Value::Null } else { json!({"headline": d.i18n["text"], "params": d.i18n["params"]}) }),
        None => {
            let s = Said::new(Msg::new("heating.headline.all_in_band"));
            (s.en.clone(), s.i18n("headline"))
        }
    };
    let heat_kw: Vec<f64> = r.recs.iter().map(|x| r2(x.source_kw.iter().sum::<f64>() + x.direct_kw)).collect();
    Plan {
        computed_at: iso(now),
        step_min: hz.step_h * 60.0,
        horizon_h: hz.step_h * k_n as f64,
        times: hz.times.iter().map(|t| iso(*t)).collect(),
        price: hz.price.clone(),
        outdoor: hz.outdoor.iter().map(|v| r2(*v)).collect(),
        heat_kw,
        sources: h
            .sources
            .iter()
            .enumerate()
            .map(|(si, s)| SeriesSource {
                id: s.id.clone(),
                power_kw: r.recs.iter().map(|x| r2(x.source_kw[si])).collect(),
                stages: r.recs.iter().map(|x| x.source_stages[si]).collect(),
            })
            .collect(),
        circuits: h
            .circuits
            .iter()
            .enumerate()
            .map(|(ci, c)| SeriesOnOff {
                id: c.id.clone(),
                on: (0..k_n)
                    .map(|k| match vars.iter().position(|v| *v == Var::Circuit(ci)) {
                        Some(vi) => slots[vi][k],
                        None if on_buffer_circuit(h, ci) => h.emitters.iter().enumerate().any(|(i, e)| e.circuit == Some(ci) && r.recs[k].emitter_u[i] > 0.5),
                        None => r.recs[k].source_kw.get(c.source).is_some_and(|p| *p > 0.01),
                    })
                    .collect(),
            })
            .collect(),
        emitters: h
            .emitters
            .iter()
            .enumerate()
            .map(|(i, e)| SeriesEmitter { id: e.id.clone(), zone: h.zones[e.zone].id.clone(), level: r.recs.iter().map(|x| r2(x.emitter_u[i])).collect() })
            .collect(),
        zones: h
            .zones
            .iter()
            .enumerate()
            .map(|(z, zp)| SeriesZone {
                id: zp.id.clone(),
                operative: r.recs.iter().map(|x| r2(x.op[z])).collect(),
                air: r.recs.iter().map(|x| r2(x.air[z])).collect(),
                floor: r.recs.iter().map(|x| x.floor[z].map(r2)).collect(),
                min: hz.zones[z].min.clone(),
                ideal: hz.zones[z].ideal.clone(),
                max: hz.zones[z].max.clone(),
            })
            .collect(),
        cost: r2(r.cost),
        baseline_cost: r2(b.cost),
        energy_kwh: r2(r.energy_kwh),
        baseline_energy_kwh: r2(b.energy_kwh),
        violation_min: violation_minutes(h, hz, &r.recs),
        baseline_violation_min: violation_minutes(h, hz, &b.recs),
        decisions,
        headline,
        i18n,
        buffer: h.buffer.as_ref().map(|b| SeriesBuffer {
            charge_pct: r.recs.iter().map(|x| r2(100.0 * ((x.buffer_t - b.min_useful) / (b.max_c - b.min_useful).max(1.0)).clamp(0.0, 1.0))).collect(),
            kwh: r.recs.iter().map(|x| r2(b.stored_kwh(x.buffer_t))).collect(),
            charging: r.recs.iter().map(|x| x.charging).collect(),
        }),
        starts: r.source_starts,
        dhw: vec![],
        slots,
        vars,
        start: hz.times.first().copied(),
    }
}

/// Shift a previous plan's slots onto a new horizon start.
pub fn shift_slots(prev: &Plan, hz: &Horizon) -> Option<Vec<Vec<bool>>> {
    let start = prev.start?;
    let now = *hz.times.first()?;
    let off = ((now - start).num_seconds() as f64 / (hz.step_h * 3600.0)).round();
    if off < 0.0 {
        return None;
    }
    let off = off as usize;
    Some(prev.slots.iter().map(|s| (0..hz.steps()).map(|k| s.get(k + off).copied().unwrap_or(false)).collect()).collect())
}
