//! `statistics` helper (HA-compatible): one statistical characteristic over the
//! recent samples of a numeric sensor.
//!
//! Options `source`, `state_characteristic` (mean, median, value_min, value_max,
//! count, sum, standard_deviation, variance, change, change_sample, change_second,
//! percentile), `sampling_size` (default 20), `max_age` (HH:MM:SS), `keep_last_sample`,
//! `percentile` (1–99, default 50), `precision` (default 2). The buffer is seeded from
//! the recorder on start, so a restart does not reset the value.

use super::{base_attrs, fmt_round, opt_duration};
use crate::core::{Attributes, Context, Hub, State, STATE_UNKNOWN};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub const CHARACTERISTICS: &[&str] =
    &["mean", "median", "value_min", "value_max", "count", "sum", "standard_deviation", "variance", "change", "change_sample", "change_second", "percentile"];

pub struct Statistics;

#[async_trait]
impl Integration for Statistics {
    fn domain(&self) -> &'static str {
        "statistics"
    }
    fn name(&self) -> &'static str {
        "Statistics"
    }
    fn description(&self) -> &'static str {
        "Mean, min, max, median… of a sensor over its recent values, e.g. average humidity over 24 h"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "source", "state_characteristic"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "source": { "type": "string", "title": "Input sensor", "format": "entity", "x-domains": ["sensor", "number", "input_number"] },
                "state_characteristic": { "type": "string", "title": "Statistic", "enum": CHARACTERISTICS, "default": "mean" },
                "percentile": { "type": "integer", "title": "Percentile", "default": 50, "minimum": 1, "maximum": 99, "x-visible": { "state_characteristic": ["percentile"] } },
                "sampling_size": { "type": "integer", "title": "Max samples", "default": 20, "minimum": 1, "maximum": 100000 },
                "max_age": { "type": "string", "title": "Max age (HH:MM:SS)", "description": "Drop samples older than this (empty = keep by count only)" },
                "keep_last_sample": { "type": "boolean", "title": "Keep the last sample when it is older than max age" },
                "precision": { "type": "integer", "title": "Decimals", "default": 2, "minimum": 0, "maximum": 9 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").ok_or_else(|| anyhow!("source is required"))?;
        let kind = ctx.opt_str("state_characteristic").unwrap_or_else(|| "mean".into());
        if !CHARACTERISTICS.contains(&kind.as_str()) {
            bail!("state_characteristic must be one of {}", CHARACTERISTICS.join(", "));
        }
        let max_age = opt_duration(ctx, "max_age")?.filter(|d| *d > Duration::zero());
        let id = ctx.add_entity("statistics", "sensor", &name, None, None, None);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id,
            source: source.clone(),
            kind,
            percentile: ctx.opt_f64("percentile").unwrap_or(50.0).clamp(1.0, 99.0),
            size: ctx.opt_f64("sampling_size").unwrap_or(20.0).clamp(1.0, 100_000.0) as usize,
            max_age,
            keep_last: ctx.opt_bool("keep_last_sample").unwrap_or(false),
            precision: ctx.opt_f64("precision").unwrap_or(2.0) as i32,
            base: base_attrs(&name, ctx.opt_str("icon")),
            samples: Mutex::new(VecDeque::new()),
        });
        rt.seed();
        rt.publish(&Context::new());
        let w = rt.clone();
        super::watch(ctx, HashSet::from([source]), move |_, new, c| {
            if let Some(st) = new {
                w.push(&st);
            }
            w.publish(c);
        });
        if let Some(age) = max_age {
            // Samples expire even when the source is quiet.
            let w = rt.clone();
            let tick = age.to_std().unwrap_or_default().div_f64(10.0).clamp(std::time::Duration::from_secs(1), std::time::Duration::from_secs(60));
            ctx.spawn(async move {
                loop {
                    tokio::time::sleep(tick).await;
                    if w.purge(Utc::now()) {
                        w.publish(&Context::new());
                    }
                }
            });
        }
        Ok(())
    }
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    source: String,
    kind: String,
    percentile: f64,
    size: usize,
    max_age: Option<Duration>,
    keep_last: bool,
    precision: i32,
    base: Attributes,
    samples: Mutex<VecDeque<(DateTime<Utc>, f64)>>,
}

impl Rt {
    /// Recent history from the recorder (the live state wins for the newest value).
    fn seed(&self) {
        let now = Utc::now();
        let from = now - self.max_age.unwrap_or_else(|| Duration::days(7));
        let pts = self.hub.storage.history(&self.source, from, now, 100_000).unwrap_or_default();
        {
            let mut s = self.samples.lock();
            for p in pts.iter().filter(|p| p.last_changed >= from) {
                if let Some(v) = p.state.parse::<f64>().ok().filter(|v| v.is_finite()) {
                    s.push_back((p.last_changed, v));
                }
            }
        }
        if let Some(st) = self.hub.states.get(&self.source) {
            self.push(&st);
        }
        self.purge(now);
    }

    fn push(&self, st: &State) {
        let Some(v) = st.as_f64().filter(|v| v.is_finite()) else { return };
        let at = st.last_updated;
        let mut s = self.samples.lock();
        if s.back().is_some_and(|(t, _)| *t >= at) {
            return;
        }
        s.push_back((at, v));
        while s.len() > self.size {
            s.pop_front();
        }
        drop(s);
        self.purge(Utc::now());
    }

    /// Drop samples older than `max_age`. True when something was removed.
    fn purge(&self, now: DateTime<Utc>) -> bool {
        let Some(age) = self.max_age else { return false };
        let mut s = self.samples.lock();
        let before = s.len();
        let min = usize::from(self.keep_last);
        while s.len() > min && s.front().is_some_and(|(t, _)| *t < now - age) {
            s.pop_front();
        }
        s.len() != before
    }

    fn publish(&self, ctx: &Context) {
        let s = self.samples.lock().clone();
        let value = compute(&self.kind, &s, self.percentile);
        let mut a = self.base.clone();
        let src = self.hub.states.get(&self.source);
        let su = src.as_ref().and_then(|s| s.attributes.get("unit_of_measurement").and_then(Value::as_str).map(str::to_owned));
        let unit = match self.kind.as_str() {
            "count" => None,
            "variance" => su.map(|u| format!("{u}²")),
            "change_second" => su.map(|u| format!("{u}/s")),
            _ => su,
        };
        if let Some(u) = unit {
            a.insert("unit_of_measurement".into(), json!(u));
        }
        if !matches!(self.kind.as_str(), "count" | "variance" | "change_second" | "standard_deviation") {
            if let Some(dc) = src.as_ref().and_then(|s| s.attributes.get("device_class").cloned()) {
                a.insert("device_class".into(), dc);
            }
        }
        a.insert("state_class".into(), json!("measurement"));
        a.insert("source".into(), json!(self.source));
        a.insert("sample_count".into(), json!(s.len()));
        a.insert("buffer_usage_ratio".into(), json!(super::round_to(s.len() as f64 / self.size as f64, 2)));
        if let (Some(a0), Some(age)) = (s.front(), self.max_age) {
            let cov = (Utc::now() - a0.0).num_milliseconds() as f64 / age.num_milliseconds().max(1) as f64;
            a.insert("age_coverage_ratio".into(), json!(super::round_to(cov.min(1.0), 2)));
        }
        let st = value.map(|v| fmt_round(v, self.precision)).unwrap_or_else(|| STATE_UNKNOWN.into());
        self.hub.set_state(&self.id, &st, a, ctx.clone());
    }
}

fn sorted(s: &VecDeque<(DateTime<Utc>, f64)>) -> Vec<f64> {
    let mut v: Vec<f64> = s.iter().map(|x| x.1).collect();
    v.sort_by(f64::total_cmp);
    v
}

/// Percentile with linear interpolation between closest ranks (`p` in 0–100).
fn pct(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let r = (p / 100.0) * (sorted.len() - 1) as f64;
    let (lo, hi) = (r.floor() as usize, r.ceil() as usize);
    Some(sorted[lo] + (sorted[hi] - sorted[lo]) * (r - lo as f64))
}

/// The characteristic over the buffer, None when there are too few samples.
pub fn compute(kind: &str, s: &VecDeque<(DateTime<Utc>, f64)>, percentile: f64) -> Option<f64> {
    let n = s.len();
    let vals = || s.iter().map(|x| x.1);
    let mean = || (n > 0).then(|| vals().sum::<f64>() / n as f64);
    let variance = || {
        // Sample variance (n − 1), as HA.
        let m = mean()?;
        (n > 1).then(|| vals().map(|v| (v - m).powi(2)).sum::<f64>() / (n - 1) as f64)
    };
    match kind {
        "count" => Some(n as f64),
        "mean" => mean(),
        "sum" => (n > 0).then(|| vals().sum()),
        "value_min" => vals().reduce(f64::min),
        "value_max" => vals().reduce(f64::max),
        "median" => pct(&sorted(s), 50.0),
        "percentile" => pct(&sorted(s), percentile),
        "variance" => variance(),
        "standard_deviation" => variance().map(f64::sqrt),
        "change" => Some(s.back()?.1 - s.front()?.1),
        "change_sample" => (n > 1).then(|| (s.back().unwrap().1 - s.front().unwrap().1) / (n - 1) as f64),
        "change_second" => {
            let (t0, v0) = s.front()?;
            let (t1, v1) = s.back()?;
            let dt = (*t1 - *t0).num_milliseconds() as f64 / 1000.0;
            (dt > 0.0).then(|| (v1 - v0) / dt)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn buf(vals: &[f64]) -> VecDeque<(DateTime<Utc>, f64)> {
        let t0 = Utc::now();
        vals.iter().enumerate().map(|(i, v)| (t0 + Duration::seconds(i as i64 * 10), *v)).collect()
    }

    #[test]
    fn characteristics() {
        let b = buf(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]);
        assert_eq!(compute("mean", &b, 50.0), Some(5.0));
        assert_eq!(compute("median", &b, 50.0), Some(4.5));
        assert_eq!(compute("value_min", &b, 50.0), Some(2.0));
        assert_eq!(compute("value_max", &b, 50.0), Some(9.0));
        assert_eq!(compute("count", &b, 50.0), Some(8.0));
        assert_eq!(compute("sum", &b, 50.0), Some(40.0));
        assert_eq!(compute("change", &b, 50.0), Some(7.0));
        assert_eq!(compute("change_sample", &b, 50.0), Some(1.0));
        assert_eq!(compute("change_second", &b, 50.0), Some(0.1));
        assert!((compute("variance", &b, 50.0).unwrap() - 32.0 / 7.0).abs() < 1e-9);
        assert_eq!(compute("percentile", &buf(&[1.0, 2.0, 3.0, 4.0, 5.0]), 25.0), Some(2.0));
        assert_eq!(compute("mean", &buf(&[]), 50.0), None);
        assert_eq!(compute("count", &buf(&[]), 50.0), Some(0.0));
        assert_eq!(compute("variance", &buf(&[1.0]), 50.0), None);
    }

    #[tokio::test]
    async fn mean_over_samples_with_size_limit() {
        let (h, _d) = hub();
        h.states.set("sensor.hum", "40", json!({"unit_of_measurement": "%", "device_class": "humidity"}).as_object().cloned().unwrap(), false, Context::new());
        let _c = setup(&h, &Statistics, "statistics", "s1", json!({"name": "Avg hum", "source": "sensor.hum", "state_characteristic": "mean", "sampling_size": 3})).await.unwrap();
        assert_eq!(state(&h, "sensor.avg_hum"), "40");
        assert_eq!(attr(&h, "sensor.avg_hum", "unit_of_measurement"), json!("%"));
        assert_eq!(attr(&h, "sensor.avg_hum", "device_class"), json!("humidity"));
        for v in ["50", "60", "70"] {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            set(&h, "sensor.hum", v);
        }
        // Only the last three samples (50, 60, 70) count.
        wait_for(|| state(&h, "sensor.avg_hum") == "60", "mean of last 3").await;
        assert_eq!(attr(&h, "sensor.avg_hum", "sample_count"), json!(3));
    }

    #[tokio::test]
    async fn rejects_unknown_characteristic() {
        let (h, _d) = hub();
        assert!(setup(&h, &Statistics, "statistics", "s2", json!({"name": "X", "source": "sensor.a", "state_characteristic": "nope"})).await.is_err());
    }
}
