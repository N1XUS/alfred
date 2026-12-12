//! Online learning of the thermal model from observations.
//!
//! - Per zone, recursive least squares (RLS, forgetting factor) on
//!   `dT_a/dt − coupling = −loss·(T_a−T_out) − door_loss·door·(T_a−T_out) + Σ gain_e·x_e`.
//! - The emitter charge `x_e` depends on its time constants, so every emitter
//!   carries a small grid of `(tau_up, tau_down)` candidates (5×5 multiples of
//!   the type default) with their own charge states; the candidate with the
//!   lowest running prediction error wins (coordinate-wise, cheap on a Pi).
//! - Sensor bias `reading − air = a + b·x` per non-reference sensor (RLS).
//! - Door-open fraction per hour of day (EMA) to expect door dips.
//! - Measured emitter / source power (EMA) from power sensors.
//!
//! Sanity bounds clamp every estimate; confidences come from the RLS
//! covariance (relative standard error) and from excitation counts.

use super::config::{type_defaults, HouseConfig, SensorRole};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TAU_GRID: [f64; 5] = [0.5, 0.7, 1.0, 1.4, 2.0];
const CONFIDENT: f64 = 0.5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rls {
    pub n: usize,
    pub theta: Vec<f64>,
    pub p: Vec<f64>,
    pub lambda: f64,
    pub sigma2: f64,
    pub samples: u64,
}

impl Rls {
    pub fn new(theta: Vec<f64>, p0: f64, lambda: f64) -> Self {
        let n = theta.len();
        let mut p = vec![0.0; n * n];
        for i in 0..n {
            p[i * n + i] = p0;
        }
        Self { n, theta, p, lambda, sigma2: 0.01, samples: 0 }
    }

    pub fn predict(&self, phi: &[f64]) -> f64 {
        self.theta.iter().zip(phi).map(|(a, b)| a * b).sum()
    }

    pub fn update(&mut self, phi: &[f64], y: f64) -> f64 {
        let n = self.n;
        let err = y - self.predict(phi);
        let pphi: Vec<f64> = (0..n).map(|i| (0..n).map(|j| self.p[i * n + j] * phi[j]).sum()).collect();
        let denom = self.lambda + phi.iter().zip(&pphi).map(|(a, b)| a * b).sum::<f64>();
        if !denom.is_finite() || denom <= 1e-12 {
            return err;
        }
        let k: Vec<f64> = pphi.iter().map(|v| v / denom).collect();
        for (theta, ki) in self.theta.iter_mut().zip(&k) {
            *theta += ki * err;
        }
        let mut np = vec![0.0; n * n];
        for i in 0..n {
            for j in 0..n {
                np[i * n + j] = (self.p[i * n + j] - k[i] * pphi[j]) / self.lambda;
            }
        }
        // Keep the covariance bounded when a regressor is not excited.
        for i in 0..n {
            if np[i * n + i] > 1e3 {
                let f = 1e3 / np[i * n + i];
                for j in 0..n {
                    np[i * n + j] *= f.sqrt();
                    np[j * n + i] *= f.sqrt();
                }
            }
        }
        self.p = np;
        self.sigma2 = 0.995 * self.sigma2 + 0.005 * err * err;
        self.samples += 1;
        err
    }

    /// Relative-standard-error based confidence of parameter `i` (0..1).
    pub fn confidence(&self, i: usize, min_samples: u64) -> f64 {
        let var = (self.p[i * self.n + i] * self.sigma2).max(0.0);
        let rel = var.sqrt() / self.theta[i].abs().max(1e-3);
        let c = (1.0 - rel / 0.3).clamp(0.0, 1.0);
        c * (self.samples as f64 / min_samples as f64).min(1.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EmitterLearned {
    pub gain: Option<f64>,
    pub tau_up_min: Option<f64>,
    pub tau_down_min: Option<f64>,
    pub confidence: f64,
    pub tau_confidence: f64,
    pub samples: u64,
    pub power_kw: Option<f64>,
    pub power_samples: u64,
}

impl EmitterLearned {
    pub fn gain_if_confident(&self) -> Option<f64> {
        self.gain.filter(|_| self.confidence >= CONFIDENT)
    }
    pub fn tau_up_if_confident(&self) -> Option<f64> {
        self.tau_up_min.filter(|_| self.tau_confidence >= CONFIDENT)
    }
    pub fn tau_down_if_confident(&self) -> Option<f64> {
        self.tau_down_min.filter(|_| self.tau_confidence >= CONFIDENT)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ZoneLearned {
    pub loss: Option<f64>,
    pub loss_confidence: f64,
    pub door_loss: Option<f64>,
    pub door_confidence: f64,
    pub samples: u64,
    pub coupling: BTreeMap<String, f64>,
    /// Expected door-open fraction per local hour.
    pub door_hours: Vec<f64>,
}

impl ZoneLearned {
    pub fn loss_if_confident(&self) -> Option<f64> {
        self.loss.filter(|_| self.loss_confidence >= CONFIDENT)
    }
    pub fn door_loss_if_confident(&self) -> Option<f64> {
        self.door_loss.filter(|_| self.door_confidence >= CONFIDENT)
    }
    pub fn door_expect(&self, hour: u32) -> f64 {
        self.door_hours.get(hour as usize).copied().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SensorLearned {
    pub offset: Option<f64>,
    pub bias_gain: Option<f64>,
    pub confidence: f64,
    pub samples: u64,
    /// Manual "it feels like" calibration (added to the corrected value).
    pub calibration: f64,
}

/// Everything learned, persisted as `heating/learn`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Learned {
    pub zones: BTreeMap<String, ZoneLearned>,
    pub emitters: BTreeMap<String, EmitterLearned>,
    pub sensors: BTreeMap<String, SensorLearned>,
    pub sources: BTreeMap<String, f64>,
    /// Estimators (RLS state) — kept so learning continues across restarts.
    #[serde(default)]
    pub est: BTreeMap<String, ZoneEstimator>,
    #[serde(default)]
    pub sensor_est: BTreeMap<String, Rls>,
    /// Buffer standing loss (1/h of the excess over 18 °C).
    #[serde(default)]
    pub buffer_loss: Option<f64>,
    /// Per hot-water cylinder.
    #[serde(default)]
    pub dhw: BTreeMap<String, DhwLearned>,
}

/// Hot-water usage and cylinder physics learned from the sensor or the element's power.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DhwLearned {
    /// Draw events per hour of the week (Monday 00 = 0), decayed so habits can change.
    pub hist: Vec<f64>,
    pub events: u64,
    /// Standing loss (1/h of the excess over 18 °C).
    pub loss_per_h: Option<f64>,
    /// Charge rate (°C/h) while heating.
    pub rate_c_per_h: Option<f64>,
    /// Temperature where the heater's own thermostat cuts the element.
    pub thermostat_c: Option<f64>,
    /// Typical temperature drop of a usage peak (°C).
    pub draw_drop_c: Option<f64>,
}

/// Each draw multiplies the histogram by this: ~100 draws (a month or so) of memory.
const DHW_DECAY: f64 = 0.99;
/// Peaks are believed after this many draws.
pub const DHW_MIN_EVENTS: u64 = 10;

fn ema(old: Option<f64>, v: f64, a: f64) -> Option<f64> {
    Some(old.map_or(v, |o| (1.0 - a) * o + a * v))
}

impl DhwLearned {
    /// A draw (hot water used) at an hour of the week, with its temperature drop if measured.
    pub fn observe_draw(&mut self, hour_of_week: usize, drop_c: Option<f64>) {
        if self.hist.len() != 168 {
            self.hist = vec![0.0; 168];
        }
        for v in &mut self.hist {
            *v *= DHW_DECAY;
        }
        self.hist[hour_of_week % 168] += 1.0;
        self.events += 1;
        if let Some(d) = drop_c.filter(|d| d.is_finite() && *d > 0.5 && *d < 60.0) {
            self.draw_drop_c = ema(self.draw_drop_c, d, 0.1);
        }
    }
    pub fn observe_loss(&mut self, k: f64) {
        if k.is_finite() && (0.001..0.1).contains(&k) {
            self.loss_per_h = ema(self.loss_per_h, k, 0.1);
        }
    }
    pub fn observe_rate(&mut self, c_per_h: f64) {
        if c_per_h.is_finite() && (1.0..200.0).contains(&c_per_h) {
            self.rate_c_per_h = ema(self.rate_c_per_h, c_per_h, 0.2);
        }
    }
    pub fn observe_thermostat(&mut self, t: f64) {
        if t.is_finite() && (35.0..=85.0).contains(&t) {
            self.thermostat_c = ema(self.thermostat_c, t, 0.3);
        }
    }
    /// Learned usage peaks as (weekday 0 = Monday, minute of day): the first hour of every run of hours
    /// with at least half the busiest hour's draws (and more than a one-off), at most three per day.
    /// `None` until enough draws.
    pub fn peaks(&self) -> Option<Vec<(usize, u32)>> {
        if self.events < DHW_MIN_EVENTS || self.hist.len() != 168 {
            return None;
        }
        let max = self.hist.iter().copied().fold(0.0, f64::max);
        let thr = (max / 2.0).max(1.5);
        let mut out = vec![];
        for d in 0..7 {
            let mut n = 0;
            for h in 0..24 {
                let hot = self.hist[d * 24 + h] >= thr;
                let prev = h > 0 && self.hist[d * 24 + h - 1] >= thr;
                if hot && !prev && n < 3 {
                    out.push((d, h as u32 * 60));
                    n += 1;
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

impl Learned {
    pub fn observe_buffer_loss(&mut self, k: f64) {
        if k.is_finite() && (0.0005..0.1).contains(&k) {
            self.buffer_loss = ema(self.buffer_loss, k, 0.1);
        }
    }
}

impl Learned {
    pub fn zone(&self, id: &str) -> Option<&ZoneLearned> {
        self.zones.get(id)
    }
    pub fn emitter(&self, zone: &str, id: &str) -> Option<&EmitterLearned> {
        self.emitters.get(&format!("{zone}/{id}"))
    }
    pub fn source_power(&self, id: &str) -> Option<f64> {
        self.sources.get(id).copied()
    }
    pub fn sensor(&self, id: &str) -> Option<&SensorLearned> {
        self.sensors.get(id)
    }

    /// Record a measured power for an emitter (kW, while on).
    pub fn observe_power(&mut self, zone: &str, emitter: &str, kw: f64) {
        if !(kw.is_finite() && kw > 0.01 && kw < 100.0) {
            return;
        }
        let e = self.emitters.entry(format!("{zone}/{emitter}")).or_default();
        e.power_kw = Some(match e.power_kw {
            Some(p) => 0.8 * p + 0.2 * kw,
            None => kw,
        });
        e.power_samples += 1;
    }

    /// Sensor bias `reading − air_ref = a + b·x` (x: output of the nearest emitter).
    pub fn observe_sensor(&mut self, entity_id: &str, role: SensorRole, reading: f64, air_ref: f64, x: f64) {
        let est = self.sensor_est.entry(entity_id.to_owned()).or_insert_with(|| Rls::new(vec![role.default_offset(), role.default_bias_gain()], 10.0, 0.998));
        est.update(&[1.0, x], reading - air_ref);
        est.theta[0] = est.theta[0].clamp(-5.0, 8.0);
        est.theta[1] = est.theta[1].clamp(0.0, 15.0);
        let (a, b, n) = (est.theta[0], est.theta[1], est.samples);
        let conf = (n as f64 / 60.0).min(1.0) * (1.0 - est.sigma2.sqrt() / 1.0).clamp(0.0, 1.0);
        let s = self.sensors.entry(entity_id.to_owned()).or_default();
        s.offset = Some(a);
        s.bias_gain = Some(b);
        s.confidence = conf;
        s.samples = n;
    }

    /// Feed one interval of one zone.
    pub fn observe_zone(&mut self, cfg: &HouseConfig, zone: &str, s: &ZoneSample) {
        let Some(z) = cfg.zone(zone) else { return };
        let est = self.est.entry(zone.to_owned()).or_insert_with(|| ZoneEstimator::new(cfg, zone));
        if est.emitters.len() != z.emitters.len() || est.emitters.iter().zip(&z.emitters).any(|(a, b)| a.id != b.id) {
            *est = ZoneEstimator::new(cfg, zone);
        }
        est.observe(s);
        let zl = self.zones.entry(zone.to_owned()).or_default();
        zl.samples = est.rls.samples;
        zl.loss = Some(est.rls.theta[0]);
        zl.loss_confidence = est.rls.confidence(0, 144);
        zl.door_loss = Some(est.rls.theta[1]);
        zl.door_confidence = if est.door_samples >= 6 { est.rls.confidence(1, 144) } else { 0.0 };
        if zl.door_hours.len() != 24 {
            zl.door_hours = vec![0.0; 24];
        }
        if let Some(h) = s.hour {
            let a = 0.15 * s.dt_h.min(1.0) * 2.0;
            zl.door_hours[h as usize % 24] = (1.0 - a) * zl.door_hours[h as usize % 24] + a * s.door;
        }
        for (i, e) in est.emitters.iter().enumerate() {
            let d = type_defaults(z.emitters[i].kind);
            let el = self.emitters.entry(format!("{zone}/{}", e.id)).or_default();
            el.gain = Some(est.rls.theta[2 + i]);
            el.confidence = if e.excited >= 12 { est.rls.confidence(2 + i, 144) } else { 0.0 };
            let (mu, md) = e.best();
            el.tau_up_min = Some(d.tau_up_min * mu);
            el.tau_down_min = Some(d.tau_down_min * md);
            el.tau_confidence = e.tau_confidence() * el.confidence;
            el.samples = est.rls.samples;
        }
    }
}

/// One observation interval of a zone.
#[derive(Debug, Clone, Default)]
pub struct ZoneSample {
    pub dt_h: f64,
    pub air0: f64,
    pub air1: f64,
    pub outdoor: f64,
    /// Door-open fraction of the interval.
    pub door: f64,
    /// Emitter inputs during the interval (zone emitter order).
    pub u: Vec<f64>,
    /// Known coupling heat flow (°C/h) from neighbours.
    pub coupling: f64,
    pub hour: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmitterEstimator {
    pub id: String,
    pub tau_up_h: f64,
    pub tau_down_h: f64,
    /// Charge per (up, down) candidate.
    pub x: Vec<f64>,
    pub mse: Vec<f64>,
    pub best: usize,
    pub excited: u64,
}

impl EmitterEstimator {
    fn cand(&self, c: usize) -> (f64, f64) {
        (TAU_GRID[c / TAU_GRID.len()], TAU_GRID[c % TAU_GRID.len()])
    }
    pub fn best(&self) -> (f64, f64) {
        self.cand(self.best)
    }
    /// How clearly the best candidate beats the others.
    pub fn tau_confidence(&self) -> f64 {
        let mut v: Vec<f64> = self.mse.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        if v.len() < 2 || self.excited < 24 {
            return 0.0;
        }
        let median = v[v.len() / 2].max(1e-12);
        (1.0 - v[0] / median).clamp(0.0, 1.0).sqrt()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneEstimator {
    pub rls: Rls,
    pub emitters: Vec<EmitterEstimator>,
    pub door_samples: u64,
}

impl ZoneEstimator {
    pub fn new(cfg: &HouseConfig, zone: &str) -> Self {
        let z = cfg.zone(zone).cloned().unwrap_or_default();
        let mut theta = vec![z.loss.unwrap_or_else(|| z.default_loss()), z.door_loss.unwrap_or(2.0)];
        let mut emitters = vec![];
        for e in &z.emitters {
            let d = e.defaults();
            theta.push(e.gain.unwrap_or(d.gain));
            emitters.push(EmitterEstimator {
                id: e.id.clone(),
                tau_up_h: e.tau_up_min.unwrap_or(d.tau_up_min) / 60.0,
                tau_down_h: e.tau_down_min.unwrap_or(d.tau_down_min) / 60.0,
                x: vec![0.0; TAU_GRID.len() * TAU_GRID.len()],
                mse: vec![0.0; TAU_GRID.len() * TAU_GRID.len()],
                best: TAU_GRID.len() * 2 + 2,
                excited: 0,
            });
        }
        Self { rls: Rls::new(theta, 1.0, 0.999), emitters, door_samples: 0 }
    }

    pub fn observe(&mut self, s: &ZoneSample) {
        if !(s.dt_h > 0.0 && s.dt_h < 2.0) || !s.air0.is_finite() || !s.air1.is_finite() {
            return;
        }
        let ne = self.emitters.len();
        let y = (s.air1 - s.air0) / s.dt_h - s.coupling;
        let dtemp = s.air0 - s.outdoor;
        // Candidate mid-interval charges.
        let mids: Vec<Vec<f64>> = self
            .emitters
            .iter_mut()
            .enumerate()
            .map(|(i, e)| {
                let u = s.u.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                if u > 0.05 {
                    e.excited += 1;
                }
                (0..e.x.len())
                    .map(|c| {
                        let (mu, md) = (TAU_GRID[c / TAU_GRID.len()], TAU_GRID[c % TAU_GRID.len()]);
                        let x0 = e.x[c];
                        let tau = if u > x0 { e.tau_up_h * mu } else { e.tau_down_h * md }.max(0.02);
                        let x1 = x0 + (u - x0) * (1.0 - (-s.dt_h / tau).exp());
                        e.x[c] = x1;
                        0.5 * (x0 + x1)
                    })
                    .collect()
            })
            .collect();
        let mut phi = vec![-dtemp, -s.door * dtemp];
        for (i, e) in self.emitters.iter().enumerate() {
            phi.push(mids[i][e.best]);
        }
        if s.door > 0.0 {
            self.door_samples += 1;
        }
        // Candidate errors with the current coefficients.
        for i in 0..ne {
            let base = self.rls.predict(&phi) - self.rls.theta[2 + i] * phi[2 + i];
            let e = &mut self.emitters[i];
            for (c, mid) in mids[i].iter().enumerate() {
                let err = y - (base + self.rls.theta[2 + i] * mid);
                e.mse[c] = 0.995 * e.mse[c] + 0.005 * err * err;
            }
            if e.excited >= 24 {
                let best = (0..e.mse.len()).min_by(|a, b| e.mse[*a].total_cmp(&e.mse[*b])).unwrap_or(e.best);
                e.best = best;
            }
        }
        self.rls.update(&phi, y);
        self.rls.theta[0] = self.rls.theta[0].clamp(0.005, 1.5);
        self.rls.theta[1] = self.rls.theta[1].clamp(0.0, 30.0);
        for i in 0..ne {
            self.rls.theta[2 + i] = self.rls.theta[2 + i].clamp(0.0, 20.0);
        }
    }
}

/// Learned-vs-true comparison row (simulation reports).
#[derive(Debug, Clone, Serialize)]
pub struct ParamError {
    pub subject: String,
    pub param: String,
    pub true_value: f64,
    pub learned: f64,
    pub error_pct: f64,
}
