//! `filter` helper (HA-compatible): a cleaned-up copy of a numeric sensor.
//!
//! The form configures one filter (`filter` + its parameters); HA's `filters` list
//! (YAML import / assistant) chains several, applied in order:
//! - `lowpass`: exponential smoothing, `time_constant` samples (default 10);
//! - `outlier`: replace values further than `radius` (default 2) from the median of
//!   the last `window_size` (default 1) filtered values by that median;
//! - `range`: clamp to `lower_bound` / `upper_bound`;
//! - `throttle`: pass one sample out of every `window_size`;
//! - `time_throttle`: at most one sample per `window_size` (duration);
//! - `time_simple_moving_average`: time-weighted mean over `window_size` (duration).
//!
//! `precision` (default 2) rounds the output.

use super::{base_attrs, fmt_round};
use crate::core::{Attributes, Context, Hub, State, STATE_UNKNOWN};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub const FILTERS: &[&str] = &["lowpass", "outlier", "range", "throttle", "time_throttle", "time_simple_moving_average"];

pub struct FilterHelper;

const META: Meta = Meta::new("filter", "Filter", "Smooth a noisy sensor, drop spikes, clamp to a range or slow down updates");

#[async_trait]
impl Integration for FilterHelper {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "source"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "source": { "type": "string", "title": "Input sensor", "format": "entity", "x-domains": ["sensor", "number", "input_number"] },
                "filter": { "type": "string", "title": "Filter", "enum": FILTERS, "default": "lowpass" },
                "time_constant": { "type": "integer", "title": "Smoothing (samples)", "default": 10, "minimum": 1, "x-visible": { "filter": ["lowpass"] } },
                "window_size": { "type": "integer", "title": "Window (samples)", "default": 5, "minimum": 1, "x-visible": { "filter": ["outlier", "throttle"] } },
                "radius": { "type": "number", "title": "Max distance from median", "default": 2, "x-visible": { "filter": ["outlier"] } },
                "lower_bound": { "type": "number", "title": "Lower bound", "x-visible": { "filter": ["range"] } },
                "upper_bound": { "type": "number", "title": "Upper bound", "x-visible": { "filter": ["range"] } },
                "time_window": { "type": "string", "title": "Window (HH:MM:SS)", "default": "00:05:00", "x-visible": { "filter": ["time_throttle", "time_simple_moving_average"] } },
                "precision": { "type": "integer", "title": "Decimals", "default": 2, "minimum": 0, "maximum": 9 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").or_else(|| ctx.opt_str("entity_id")).ok_or_else(|| anyhow!("source is required"))?;
        let chain: Vec<Filter> = match ctx.entry.options.get("filters").and_then(Value::as_array) {
            Some(list) if !list.is_empty() => {
                list.iter().map(|f| f.as_object().ok_or_else(|| anyhow!("each filter must be an object")).and_then(Filter::parse)).collect::<Result<_>>()?
            }
            _ => {
                // Form shape: one filter with its parameters at the top level.
                let mut o = ctx.entry.options.clone();
                o.entry("filter").or_insert_with(|| json!("lowpass"));
                if let Some(w) = o.remove("time_window") {
                    if matches!(o.get("filter").and_then(Value::as_str), Some("time_throttle" | "time_simple_moving_average")) {
                        o.insert("window_size".into(), w);
                    }
                }
                vec![Filter::parse(&o)?]
            }
        };
        let id = ctx.add_entity("filter", "sensor", &name, None, None, None);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id,
            source: source.clone(),
            precision: ctx.opt_f64("precision").unwrap_or(2.0) as i32,
            base: base_attrs(&name, ctx.opt_str("icon")),
            chain: Mutex::new(chain),
            value: Mutex::new(None),
        });
        if let Some(st) = ctx.hub.states.get(&source) {
            rt.feed(&st);
        }
        rt.publish(&Context::new());
        let w = rt.clone();
        super::watch(ctx, HashSet::from([source]), move |_, new, c| {
            if let Some(st) = new {
                if w.feed(&st) {
                    w.publish(c);
                }
            }
        });
        Ok(())
    }
}

#[derive(Debug)]
pub enum Filter {
    Lowpass { tc: f64, last: Option<f64> },
    Outlier { size: usize, radius: f64, window: VecDeque<f64> },
    Range { lower: Option<f64>, upper: Option<f64> },
    Throttle { every: usize, seen: usize },
    TimeThrottle { window: Duration, last: Option<DateTime<Utc>> },
    TimeSma { window: Duration, samples: VecDeque<(DateTime<Utc>, f64)> },
}

fn f(o: &Map<String, Value>, k: &str) -> Option<f64> {
    o.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
}

fn dur(o: &Map<String, Value>, k: &str, default: Duration) -> Result<Duration> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => crate::automation::model::signed_duration(v).map_err(|e| anyhow!("{k}: {e}")),
    }
}

impl Filter {
    pub fn parse(o: &Map<String, Value>) -> Result<Self> {
        let kind = o.get("filter").and_then(Value::as_str).unwrap_or("");
        let size = |d: f64| f(o, "window_size").unwrap_or(d).max(1.0) as usize;
        Ok(match kind {
            "lowpass" => Filter::Lowpass { tc: f(o, "time_constant").unwrap_or(10.0).max(1.0), last: None },
            "outlier" => Filter::Outlier { size: size(1.0), radius: f(o, "radius").unwrap_or(2.0).abs(), window: VecDeque::new() },
            "range" => {
                let (lower, upper) = (f(o, "lower_bound"), f(o, "upper_bound"));
                if lower.zip(upper).is_some_and(|(l, u)| l > u) {
                    bail!("lower_bound is above upper_bound");
                }
                Filter::Range { lower, upper }
            }
            "throttle" => Filter::Throttle { every: size(1.0), seen: 0 },
            "time_throttle" => Filter::TimeThrottle { window: dur(o, "window_size", Duration::zero())?.max(Duration::zero()), last: None },
            "time_simple_moving_average" => {
                Filter::TimeSma { window: dur(o, "window_size", Duration::minutes(5))?.max(Duration::seconds(1)), samples: VecDeque::new() }
            }
            other => bail!("unknown filter {other:?}: use one of {}", FILTERS.join(", ")),
        })
    }

    /// Filter one sample; None drops it (throttles).
    pub fn apply(&mut self, t: DateTime<Utc>, v: f64) -> Option<f64> {
        match self {
            Filter::Lowpass { tc, last } => {
                let out = last.map_or(v, |p| (1.0 - 1.0 / *tc) * p + v / *tc);
                *last = Some(out);
                Some(out)
            }
            Filter::Outlier { size, radius, window } => {
                let mut out = v;
                if window.len() >= *size {
                    let mut s: Vec<f64> = window.iter().copied().collect();
                    s.sort_by(f64::total_cmp);
                    let m = if s.len() % 2 == 1 { s[s.len() / 2] } else { (s[s.len() / 2 - 1] + s[s.len() / 2]) / 2.0 };
                    if (v - m).abs() > *radius {
                        out = m;
                    }
                }
                window.push_back(out);
                while window.len() > *size {
                    window.pop_front();
                }
                Some(out)
            }
            Filter::Range { lower, upper } => Some(lower.map_or(v, |l| v.max(l)).min(upper.unwrap_or(f64::INFINITY))),
            Filter::Throttle { every, seen } => {
                let pass = *seen % *every == 0;
                *seen += 1;
                pass.then_some(v)
            }
            Filter::TimeThrottle { window, last } => {
                if last.is_some_and(|l| t < l + *window) {
                    return None;
                }
                *last = Some(t);
                Some(v)
            }
            Filter::TimeSma { window, samples } => {
                samples.push_back((t, v));
                let start = t - *window;
                // Keep one sample from before the window: its value holds until the next one.
                while samples.len() > 1 && samples.get(1).is_some_and(|(t1, _)| *t1 <= start) {
                    samples.pop_front();
                }
                let (mut sum, mut total) = (0.0, 0.0);
                for (i, (ti, vi)) in samples.iter().enumerate() {
                    let from = (*ti).max(start);
                    let to = samples.get(i + 1).map_or(t, |(n, _)| *n);
                    let d = (to - from).num_milliseconds().max(0) as f64;
                    sum += vi * d;
                    total += d;
                }
                Some(if total > 0.0 { sum / total } else { v })
            }
        }
    }
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    source: String,
    precision: i32,
    base: Attributes,
    chain: Mutex<Vec<Filter>>,
    value: Mutex<Option<f64>>,
}

impl Rt {
    /// Run a source state through the chain. True when the output changed.
    fn feed(&self, st: &State) -> bool {
        let Some(mut v) = st.as_f64().filter(|v| v.is_finite()) else { return false };
        for flt in self.chain.lock().iter_mut() {
            match flt.apply(st.last_updated, v) {
                Some(o) => v = o,
                None => return false,
            }
        }
        *self.value.lock() = Some(v);
        true
    }

    fn publish(&self, ctx: &Context) {
        let mut a = self.base.clone();
        if let Some(src) = self.hub.states.get(&self.source) {
            for k in ["unit_of_measurement", "device_class"] {
                if let Some(v) = src.attributes.get(k) {
                    a.insert(k.into(), v.clone());
                }
            }
        }
        a.insert("state_class".into(), json!("measurement"));
        a.insert("entity_id".into(), json!(self.source));
        let st = self.value.lock().map(|v| fmt_round(v, self.precision)).unwrap_or_else(|| STATE_UNKNOWN.into());
        self.hub.set_state(&self.id, &st, a, ctx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn parse(v: Value) -> Filter {
        Filter::parse(v.as_object().unwrap()).unwrap()
    }

    #[test]
    fn filters() {
        let t0 = Utc::now();
        let s = |n: i64| t0 + Duration::seconds(n);

        let mut lp = parse(json!({"filter": "lowpass", "time_constant": 4}));
        assert_eq!(lp.apply(s(0), 10.0), Some(10.0));
        assert_eq!(lp.apply(s(1), 20.0), Some(12.5));

        let mut out = parse(json!({"filter": "outlier", "window_size": 3, "radius": 2}));
        for (i, v) in [20.0, 20.5, 21.0].into_iter().enumerate() {
            assert_eq!(out.apply(s(i as i64), v), Some(v));
        }
        assert_eq!(out.apply(s(3), 85.0), Some(20.5), "spike replaced by the median");
        assert_eq!(out.apply(s(4), 21.5), Some(21.5));

        let mut r = parse(json!({"filter": "range", "lower_bound": 0, "upper_bound": 100}));
        assert_eq!((r.apply(s(0), -5.0), r.apply(s(1), 150.0), r.apply(s(2), 50.0)), (Some(0.0), Some(100.0), Some(50.0)));

        let mut th = parse(json!({"filter": "throttle", "window_size": 3}));
        let passed: Vec<_> = (0..7).map(|i| th.apply(s(i), i as f64)).collect();
        assert_eq!(passed, vec![Some(0.0), None, None, Some(3.0), None, None, Some(6.0)]);

        let mut tt = parse(json!({"filter": "time_throttle", "window_size": "00:00:10"}));
        assert_eq!((tt.apply(s(0), 1.0), tt.apply(s(5), 2.0), tt.apply(s(10), 3.0)), (Some(1.0), None, Some(3.0)));

        let mut sma = parse(json!({"filter": "time_simple_moving_average", "window_size": "00:00:10"}));
        assert_eq!(sma.apply(s(0), 10.0), Some(10.0));
        // 10 held for 5 s, then 20 for 5 s → 15 at t = 10.
        sma.apply(s(5), 20.0);
        assert_eq!(sma.apply(s(10), 0.0), Some(15.0));
        // Window [10, 20]: 0 held the whole 10 s.
        assert_eq!(sma.apply(s(20), 5.0), Some(0.0));

        assert!(Filter::parse(json!({"filter": "nope"}).as_object().unwrap()).is_err());
        assert!(Filter::parse(json!({"filter": "range", "lower_bound": 5, "upper_bound": 1}).as_object().unwrap()).is_err());
    }

    #[tokio::test]
    async fn chained_filters_from_ha_list() {
        let (h, _d) = hub();
        h.states.set("sensor.t", "20", json!({"unit_of_measurement": "°C"}).as_object().cloned().unwrap(), false, Context::new());
        let opts =
            json!({"name": "Clean temp", "source": "sensor.t", "filters": [{"filter": "range", "upper_bound": 30}, {"filter": "lowpass", "time_constant": 2}]});
        let _c = setup(&h, &FilterHelper, "filter", "f1", opts).await.unwrap();
        assert_eq!(state(&h, "sensor.clean_temp"), "20");
        assert_eq!(attr(&h, "sensor.clean_temp", "unit_of_measurement"), json!("°C"));
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        // 90 → clamped to 30 → halfway from 20 = 25.
        set(&h, "sensor.t", "90");
        wait_for(|| state(&h, "sensor.clean_temp") == "25", "range then lowpass").await;
    }

    #[tokio::test]
    async fn form_shape_time_window() {
        let (h, _d) = hub();
        set(&h, "sensor.p", "100");
        let _c =
            setup(&h, &FilterHelper, "filter", "f2", json!({"name": "Slow power", "source": "sensor.p", "filter": "time_throttle", "time_window": "01:00:00"}))
                .await
                .unwrap();
        assert_eq!(state(&h, "sensor.slow_power"), "100");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        set(&h, "sensor.p", "200");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(state(&h, "sensor.slow_power"), "100", "throttled for an hour");
    }
}
