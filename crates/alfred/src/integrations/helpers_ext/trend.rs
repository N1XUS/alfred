//! `trend` helper (HA-compatible): binary sensor that is on while a numeric sensor
//! (or attribute) is rising, by the least-squares slope of its recent samples.
//!
//! Options `source` (HA `entity_id`), `attribute`, `sample_duration` (HH:MM:SS,
//! empty = no age limit), `max_samples` (default 2), `min_samples` (default 2),
//! `min_gradient` (units per second, default 0), `invert` (on while falling),
//! `device_class`.

use super::{base_attrs, opt_duration};
use crate::core::{Attributes, Context, Hub, State, STATE_UNKNOWN};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub struct Trend;

#[async_trait]
impl Integration for Trend {
    fn domain(&self) -> &'static str {
        "trend"
    }
    fn name(&self) -> &'static str {
        "Trend"
    }
    fn description(&self) -> &'static str {
        "On while a sensor is rising (or falling), e.g. humidity climbing after a shower"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "source"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "source": { "type": "string", "title": "Input sensor", "format": "entity" },
                "attribute": { "type": "string", "title": "Attribute", "description": "Use this attribute instead of the state" },
                "invert": { "type": "boolean", "title": "On while falling" },
                "sample_duration": { "type": "string", "title": "Sample window (HH:MM:SS)", "description": "Only samples this recent count (empty = no limit)" },
                "max_samples": { "type": "integer", "title": "Max samples", "default": 2, "minimum": 2, "maximum": 10000 },
                "min_samples": { "type": "integer", "title": "Min samples", "default": 2, "minimum": 2, "maximum": 10000 },
                "min_gradient": { "type": "number", "title": "Min change per second", "default": 0 },
                "device_class": { "type": "string", "title": "Device class", "enum": ["heat", "moisture", "problem", "power", "running"] }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").or_else(|| ctx.opt_str("entity_id")).ok_or_else(|| anyhow!("source is required"))?;
        let max_samples = ctx.opt_f64("max_samples").unwrap_or(2.0).clamp(2.0, 10_000.0) as usize;
        let window = opt_duration(ctx, "sample_duration")?.filter(|d| *d > Duration::zero());
        let id = ctx.add_entity("trend", "binary_sensor", &name, None, None, None);
        let mut base = base_attrs(&name, ctx.opt_str("icon"));
        if let Some(dc) = ctx.opt_str("device_class") {
            base.insert("device_class".into(), json!(dc));
        }
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id,
            source: source.clone(),
            attribute: ctx.opt_str("attribute"),
            invert: ctx.opt_bool("invert").unwrap_or(false),
            window,
            max_samples,
            min_samples: (ctx.opt_f64("min_samples").unwrap_or(2.0).max(2.0) as usize).min(max_samples),
            min_gradient: ctx.opt_f64("min_gradient").unwrap_or(0.0),
            base,
            samples: Mutex::new(VecDeque::new()),
        });
        if let Some(st) = ctx.hub.states.get(&source) {
            rt.push(&st);
        }
        rt.publish(&Context::new());
        let w = rt.clone();
        super::watch(ctx, HashSet::from([source]), move |_, new, c| {
            if let Some(st) = new {
                w.push(&st);
            }
            w.publish(c);
        });
        if let Some(win) = window {
            let w = rt.clone();
            let tick = win.to_std().unwrap_or_default().div_f64(10.0).clamp(std::time::Duration::from_secs(1), std::time::Duration::from_secs(60));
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
    attribute: Option<String>,
    invert: bool,
    window: Option<Duration>,
    max_samples: usize,
    min_samples: usize,
    min_gradient: f64,
    base: Attributes,
    samples: Mutex<VecDeque<(DateTime<Utc>, f64)>>,
}

/// Least-squares slope (units per second) of the samples; None below two samples
/// or when they all share one timestamp.
pub fn gradient(s: &VecDeque<(DateTime<Utc>, f64)>) -> Option<f64> {
    if s.len() < 2 {
        return None;
    }
    let t0 = s.front()?.0;
    let xs: Vec<f64> = s.iter().map(|(t, _)| (*t - t0).num_milliseconds() as f64 / 1000.0).collect();
    let n = s.len() as f64;
    let (mx, my) = (xs.iter().sum::<f64>() / n, s.iter().map(|x| x.1).sum::<f64>() / n);
    let (mut num, mut den) = (0.0, 0.0);
    for (x, (_, y)) in xs.iter().zip(s) {
        num += (x - mx) * (y - my);
        den += (x - mx).powi(2);
    }
    (den > 0.0).then(|| num / den)
}

impl Rt {
    fn value(&self, st: &State) -> Option<f64> {
        match &self.attribute {
            Some(a) => st.attributes.get(a).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())),
            None => st.as_f64(),
        }
        .filter(|v| v.is_finite())
    }

    fn push(&self, st: &State) {
        let Some(v) = self.value(st) else { return };
        let at = st.last_updated;
        let mut s = self.samples.lock();
        if s.back().is_some_and(|(t, _)| *t >= at) {
            return;
        }
        s.push_back((at, v));
        while s.len() > self.max_samples {
            s.pop_front();
        }
        drop(s);
        self.purge(Utc::now());
    }

    fn purge(&self, now: DateTime<Utc>) -> bool {
        let Some(win) = self.window else { return false };
        let mut s = self.samples.lock();
        let before = s.len();
        while s.front().is_some_and(|(t, _)| *t < now - win) {
            s.pop_front();
        }
        s.len() != before
    }

    fn publish(&self, ctx: &Context) {
        let s = self.samples.lock().clone();
        let g = (s.len() >= self.min_samples).then(|| gradient(&s)).flatten();
        let mut a = self.base.clone();
        a.insert("entity_id".into(), json!(self.source));
        if let Some(attr) = &self.attribute {
            a.insert("attribute".into(), json!(attr));
        }
        a.insert("gradient".into(), json!(g));
        a.insert("min_gradient".into(), json!(self.min_gradient));
        a.insert("sample_count".into(), json!(s.len()));
        a.insert("sample_duration".into(), json!(self.window.map(|d| d.num_seconds()).unwrap_or(0)));
        a.insert("invert".into(), json!(self.invert));
        let st = match g {
            None => STATE_UNKNOWN,
            Some(g) if (if self.invert { -g } else { g }) > self.min_gradient => "on",
            Some(_) => "off",
        };
        self.hub.set_state(&self.id, st, a, ctx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn least_squares_slope() {
        let t0 = Utc::now();
        let s: VecDeque<_> = [(t0, 1.0), (t0 + Duration::seconds(1), 3.0), (t0 + Duration::seconds(2), 5.0)].into();
        assert_eq!(gradient(&s), Some(2.0));
        assert_eq!(gradient(&VecDeque::from([(t0, 1.0)])), None);
        assert_eq!(gradient(&VecDeque::from([(t0, 1.0), (t0, 2.0)])), None);
    }

    #[tokio::test]
    async fn rising_and_inverted() {
        let (h, _d) = hub();
        set(&h, "sensor.hum", "50");
        let _up = setup(&h, &Trend, "trend", "t1", json!({"name": "Hum rising", "source": "sensor.hum"})).await.unwrap();
        let _down = setup(&h, &Trend, "trend", "t2", json!({"name": "Hum falling", "source": "sensor.hum", "invert": true})).await.unwrap();
        assert_eq!(state(&h, "binary_sensor.hum_rising"), "unknown");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        set(&h, "sensor.hum", "60");
        wait_for(|| state(&h, "binary_sensor.hum_rising") == "on", "rising").await;
        wait_for(|| state(&h, "binary_sensor.hum_falling") == "off", "not falling").await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        set(&h, "sensor.hum", "55");
        wait_for(|| state(&h, "binary_sensor.hum_rising") == "off", "no longer rising").await;
        wait_for(|| state(&h, "binary_sensor.hum_falling") == "on", "falling").await;
    }
}
