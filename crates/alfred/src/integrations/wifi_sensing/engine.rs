//! Pure presence engine (no hub access, time passed in): per-node empty-room
//! baseline, adaptive threshold with hysteresis, guided calibration, and the
//! per-room fusion of CSI motion with other occupancy evidence.
//!
//! Units: a node reports a motion score (ESPectre `movement`, 0–1; other
//! firmware any non-negative number). Everything is relative to the node's
//! empty-room baseline (`mean`, `std`), so the scale does not matter.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// Tunables (all have safe defaults; the AI changes them via `wifi_sensing.set_settings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    /// Threshold = baseline + sensitivity × baseline std (lower = more sensitive).
    pub sensitivity: f64,
    /// Minimum gap between baseline and threshold (score units).
    pub min_delta: f64,
    /// Off threshold sits at this fraction between baseline and on threshold.
    pub hysteresis: f64,
    /// Consecutive samples above threshold before a node reports motion.
    pub on_samples: u32,
    /// Seconds a room stays occupied after the last evidence.
    pub hold_s: f64,
    /// Motion lasting this long counts as sustained (one node can flip a room).
    pub confirm_s: f64,
    /// No sample for this long = node offline.
    pub stale_s: f64,
    /// Fused probability to switch a room on / off (hysteresis).
    pub occupied_on: f64,
    pub occupied_off: f64,
    /// Baseline drift time constant while the room is empty (minutes).
    pub adapt_tau_min: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            sensitivity: 4.0,
            min_delta: 0.03,
            hysteresis: 0.5,
            on_samples: 2,
            hold_s: 120.0,
            confirm_s: 4.0,
            stale_s: 180.0,
            occupied_on: 0.55,
            occupied_off: 0.3,
            adapt_tau_min: 30.0,
        }
    }
}

/// Empty-room baseline of one node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Baseline {
    pub mean: f64,
    pub std: f64,
    pub samples: u32,
    /// Set by a guided calibration (otherwise learned from quiet periods).
    pub calibrated_at: Option<DateTime<Utc>>,
}

impl Baseline {
    pub fn calibrated(&self) -> bool {
        self.calibrated_at.is_some()
    }
}

/// Result of a finished calibration.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CalibrationResult {
    pub ok: bool,
    pub samples: usize,
    pub mean: f64,
    pub std: f64,
    pub threshold: f64,
    /// Share of samples that looked like movement (someone stayed in the room).
    pub busy_fraction: f64,
    pub message: String,
}

#[derive(Debug, Clone)]
struct Calib {
    started: DateTime<Utc>,
    until: DateTime<Utc>,
    samples: Vec<f64>,
}

const MAX_CALIB_SAMPLES: usize = 4000;
const STD_FLOOR: f64 = 0.004;

/// Live state of one node.
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub baseline: Baseline,
    /// Manual threshold (overrides the adaptive one).
    pub manual_threshold: Option<f64>,
    calib: Option<Calib>,
    pub last_score: Option<f64>,
    pub last_at: Option<DateTime<Utc>>,
    above: u32,
    pub active: bool,
    pub active_since: Option<DateTime<Utc>>,
    pub last_active: Option<DateTime<Utc>>,
    /// The node's own on-device motion decision (ESPectre `motion`), if any.
    pub device_motion: Option<bool>,
    pub device_motion_at: Option<DateTime<Utc>>,
    pub last_result: Option<CalibrationResult>,
}

/// A node's contribution to its room.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeEvidence {
    pub weight: f64,
    pub text: String,
}

impl Node {
    pub fn with_baseline(b: Baseline) -> Self {
        Self { baseline: b, ..Default::default() }
    }

    /// (on, off) thresholds.
    pub fn thresholds(&self, p: &Params) -> (f64, f64) {
        let b = &self.baseline;
        let on = self.manual_threshold.unwrap_or(b.mean + (p.sensitivity * b.std).max(p.min_delta));
        let on = on.max(b.mean + 1e-6);
        (on, b.mean + p.hysteresis.clamp(0.0, 1.0) * (on - b.mean))
    }

    pub fn calibrating(&self) -> bool {
        self.calib.is_some()
    }

    pub fn calibration_until(&self) -> Option<DateTime<Utc>> {
        self.calib.as_ref().map(|c| c.until)
    }

    pub fn start_calibration(&mut self, now: DateTime<Utc>, secs: f64) {
        self.calib = Some(Calib { started: now, until: now + Duration::milliseconds((secs.clamp(10.0, 600.0) * 1000.0) as i64), samples: vec![] });
        self.last_result = None;
    }

    /// Normalised motion: 0 = baseline, 50 = threshold, 100 = twice the threshold gap.
    pub fn normalized(&self, p: &Params) -> Option<f64> {
        let s = self.last_score?;
        let (on, _) = self.thresholds(p);
        Some(((s - self.baseline.mean) / (on - self.baseline.mean) * 50.0).clamp(0.0, 100.0))
    }

    pub fn online(&self, p: &Params, now: DateTime<Utc>) -> bool {
        let last = [self.last_at, self.device_motion_at].into_iter().flatten().max();
        last.is_some_and(|t| (now - t).num_milliseconds() as f64 / 1000.0 <= p.stale_s)
    }

    /// Feed one motion score. `room_empty`: the fused room state is empty (lets
    /// the baseline follow slow drift without learning people as "empty").
    /// Returns a finished calibration, if this sample completed one.
    pub fn sample(&mut self, p: &Params, s: f64, now: DateTime<Utc>, room_empty: bool) -> Option<CalibrationResult> {
        if !s.is_finite() || s < 0.0 {
            return None;
        }
        let dt = self.last_at.map(|t| ((now - t).num_milliseconds() as f64 / 1000.0).clamp(0.0, 60.0)).unwrap_or(1.0);
        self.last_score = Some(s);
        self.last_at = Some(now);
        if let Some(c) = &mut self.calib {
            if c.samples.len() < MAX_CALIB_SAMPLES {
                c.samples.push(s);
            }
            if now >= c.until {
                return Some(self.finish_calibration(p));
            }
            return None;
        }
        if self.baseline.samples == 0 {
            // Nothing known yet: start from the first sample.
            self.baseline.mean = s;
            self.baseline.std = (s * 0.2).max(0.01);
        }
        let (on, off) = self.thresholds(p);
        if s >= on {
            self.above += 1;
            if self.above >= p.on_samples.max(1) && !self.active {
                self.active = true;
                self.active_since = Some(now);
            }
        } else {
            self.above = 0;
            if s < off {
                self.active = false;
                self.active_since = None;
            }
        }
        if self.active {
            self.last_active = Some(now);
        }
        // Baseline follows quiet periods.
        if !self.active && s < off {
            let b = &mut self.baseline;
            if b.calibrated() {
                if room_empty {
                    let a = (dt / (p.adapt_tau_min.max(1.0) * 60.0)).min(0.05);
                    let d = s - b.mean;
                    b.mean += a * d;
                    b.std = (b.std * b.std * (1.0 - a) + a * d * d).sqrt().max(STD_FLOOR);
                }
            } else {
                // Auto baseline (no calibration yet): falls fast to quiet values, rises slowly.
                let a = if s < b.mean { 0.2 } else { 0.01 };
                let d = s - b.mean;
                b.mean += a * d;
                b.std = (b.std * b.std * (1.0 - 0.05) + 0.05 * d * d).sqrt().clamp(STD_FLOOR, b.mean.abs().max(0.01));
            }
            b.samples = b.samples.saturating_add(1);
        }
        None
    }

    /// Close a calibration (also called by the runtime when its time is up without new samples).
    pub fn finish_calibration(&mut self, p: &Params) -> CalibrationResult {
        let c = self.calib.take();
        let samples = c.as_ref().map(|c| c.samples.clone()).unwrap_or_default();
        let res = calibrate(p, &samples);
        if res.ok {
            self.baseline = Baseline { mean: res.mean, std: res.std, samples: samples.len() as u32, calibrated_at: c.map(|c| c.started) };
            self.manual_threshold = None;
            self.active = false;
            self.active_since = None;
            self.above = 0;
        }
        self.last_result = Some(res.clone());
        res
    }

    pub fn calibration_due(&self, now: DateTime<Utc>) -> bool {
        self.calib.as_ref().is_some_and(|c| now >= c.until)
    }

    /// Weight this node adds to "the room is occupied" (None = nothing to say).
    pub fn evidence(&self, p: &Params, now: DateTime<Utc>) -> Option<NodeEvidence> {
        if self.calib.is_some() || !self.online(p, now) {
            return None;
        }
        let trust = if self.baseline.calibrated() { 1.0 } else { 0.85 };
        let secs = |t: DateTime<Utc>| (now - t).num_milliseconds() as f64 / 1000.0;
        let mut best: Option<NodeEvidence> = None;
        let (on, _) = self.thresholds(p);
        if self.active {
            let dur = self.active_since.map(secs).unwrap_or(0.0);
            let sustained = dur >= p.confirm_s;
            let w = if sustained { 0.65 } else { 0.35 } * trust;
            best = Some(NodeEvidence {
                weight: w,
                text: format!(
                    "motion score {:.3} above threshold {:.3} for {:.0} s{}",
                    self.last_score.unwrap_or(0.0),
                    on,
                    dur,
                    if sustained { "" } else { " (not yet sustained)" }
                ),
            });
        } else if let Some(t) = self.last_active {
            let age = secs(t);
            if age < p.hold_s {
                let w = 0.65 * trust * (1.0 - age / p.hold_s);
                best = Some(NodeEvidence { weight: w, text: format!("motion {:.0} s ago (fading)", age) });
            }
        }
        // The node's own decision: used when there is no usable score.
        if self.device_motion == Some(true) && self.last_score.is_none() {
            let dev = NodeEvidence { weight: 0.55, text: "node reports motion (on-device detection)".into() };
            if best.as_ref().is_none_or(|b| b.weight < dev.weight) {
                best = Some(dev);
            }
        }
        best
    }
}

/// Robust calibration from empty-room samples: median + MAD, so a short
/// disturbance does not ruin the baseline; too much movement fails it.
pub fn calibrate(p: &Params, samples: &[f64]) -> CalibrationResult {
    let n = samples.len();
    if n < 10 {
        return CalibrationResult {
            ok: false,
            samples: n,
            mean: 0.0,
            std: 0.0,
            threshold: 0.0,
            busy_fraction: 0.0,
            message: format!("only {n} readings arrived from the node — is it online and close enough to the router?"),
        };
    }
    let mut v = samples.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let median = v[n / 2];
    let mut dev: Vec<f64> = v.iter().map(|x| (x - median).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    let std = (1.4826 * dev[n / 2]).max(STD_FLOOR);
    let threshold = median + (p.sensitivity * std).max(p.min_delta);
    let busy = samples.iter().filter(|x| **x >= threshold).count() as f64 / n as f64;
    if busy > 0.15 {
        return CalibrationResult {
            ok: false,
            samples: n,
            mean: median,
            std,
            threshold,
            busy_fraction: busy,
            message: format!("{:.0} % of the readings looked like movement — the room was not empty (people, pets, a fan or curtains moving). Keep the room empty and still, then calibrate again.", busy * 100.0),
        };
    }
    CalibrationResult {
        ok: true,
        samples: n,
        mean: median,
        std,
        threshold,
        busy_fraction: busy,
        message: format!("Calibrated from {n} readings: empty-room level {median:.3}, motion threshold {threshold:.3}."),
    }
}

// ---------------------------------------------------------------- fusion

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Csi,
    Motion,
    Presence,
    Door,
    Media,
    Manual,
    Power,
    House,
}

/// One piece of evidence about a room. Negative weight = evidence of absence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evidence {
    pub kind: Kind,
    pub source: String,
    pub weight: f64,
    pub text: String,
}

/// Noisy-OR of the positive evidence, scaled down by the negative evidence.
pub fn probability(evs: &[Evidence]) -> f64 {
    let none = evs.iter().filter(|e| e.weight > 0.0).fold(1.0, |acc, e| acc * (1.0 - e.weight.min(0.99)));
    let damp = evs.iter().filter(|e| e.weight < 0.0).fold(1.0, |acc, e| acc * (1.0 + e.weight.max(-0.99)));
    ((1.0 - none) * damp).clamp(0.0, 1.0)
}

/// New occupied state with hysteresis, plus (probability, confidence in the answer).
pub fn decide(evs: &[Evidence], prev: bool, p: &Params) -> (bool, f64, f64) {
    let pr = probability(evs);
    let occ = if pr >= p.occupied_on {
        true
    } else if pr < p.occupied_off {
        false
    } else {
        prev
    };
    let conf = if occ { pr } else { 1.0 - pr };
    (occ, pr, conf)
}

/// Linear fade of `w` over `hold_s` after `t`.
pub fn fade(w: f64, age_s: f64, hold_s: f64) -> f64 {
    if age_s < 0.0 || hold_s <= 0.0 {
        return w;
    }
    (w * (1.0 - age_s / hold_s)).max(0.0)
}
