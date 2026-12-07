//! `derivative` helper (HA-compatible): rate of change of a sensor.
//!
//! Options `source`, `round`, `unit_prefix`, `unit_time`, `time_window` (average
//! slope over this window; 0 = between the last two samples), `unit` override.
//! Unit `<prefix><source unit>/<time>` (kWh → kWh/h).

use super::{base_attrs, fmt_round, opt_duration, prefix_factor, time_factor, validate_prefix_time};
use crate::core::{Attributes, Context, Hub, State, STATE_UNKNOWN};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub struct Derivative;

#[async_trait]
impl Integration for Derivative {
    fn domain(&self) -> &'static str {
        "derivative"
    }
    fn name(&self) -> &'static str {
        "Derivative sensor"
    }
    fn description(&self) -> &'static str {
        "How fast a sensor changes, e.g. temperature trend in °C/h"
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "source"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "source": { "type": "string", "title": "Input sensor", "format": "entity", "x-domains": ["sensor", "number", "input_number"] },
                "round": { "type": "integer", "title": "Decimals", "default": 2, "minimum": 0, "maximum": 9 },
                "unit_prefix": { "type": "string", "title": "Metric prefix", "enum": ["k", "M", "G", "T"] },
                "unit_time": { "type": "string", "title": "Time unit", "enum": ["s", "min", "h", "d"], "default": "h" },
                "time_window": { "type": "string", "title": "Time window (HH:MM:SS)", "description": "Average over this window (empty = last two values)" },
                "unit": { "type": "string", "title": "Unit override" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").ok_or_else(|| anyhow!("source is required"))?;
        let prefix = ctx.opt_str("unit_prefix").filter(|p| p != "none").unwrap_or_default();
        let unit_time = ctx.opt_str("unit_time").unwrap_or_else(|| "h".into());
        validate_prefix_time(&prefix, &unit_time)?;
        let id = ctx.add_entity("derivative", "sensor", &name, None, None, None);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id,
            source: source.clone(),
            round: ctx.opt_f64("round").unwrap_or(2.0) as i32,
            prefix,
            unit_time,
            unit: ctx.opt_str("unit"),
            window: opt_duration(ctx, "time_window")?.unwrap_or_else(Duration::zero).max(Duration::zero()),
            base: base_attrs(&name, ctx.opt_str("icon")),
            samples: Mutex::new(VecDeque::new()),
            value: Mutex::new(None),
        });
        if let Some(st) = ctx.hub.states.get(&source) {
            rt.sample(&st, st.last_updated);
        }
        rt.publish(&Context::new());
        let w = rt.clone();
        super::watch(ctx, HashSet::from([source]), move |_, new, c| {
            if let Some(st) = new {
                w.sample(&st, st.last_updated);
            }
            w.publish(c);
        });
        Ok(())
    }
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    source: String,
    round: i32,
    prefix: String,
    unit_time: String,
    unit: Option<String>,
    window: Duration,
    base: Attributes,
    samples: Mutex<VecDeque<(DateTime<Utc>, f64)>>,
    value: Mutex<Option<f64>>,
}

/// Slope per second over the samples (first → last).
pub fn slope(samples: &VecDeque<(DateTime<Utc>, f64)>) -> Option<f64> {
    let (t0, v0) = samples.front()?;
    let (t1, v1) = samples.back()?;
    let dt = (*t1 - *t0).num_milliseconds() as f64 / 1000.0;
    (dt > 0.0).then(|| (v1 - v0) / dt)
}

impl Rt {
    fn sample(&self, st: &State, at: DateTime<Utc>) {
        let Some(v) = st.as_f64().filter(|v| v.is_finite()) else { return };
        let mut s = self.samples.lock();
        if s.back().is_some_and(|(t, _)| *t >= at) {
            return;
        }
        s.push_back((at, v));
        // Keep the window, but always the previous sample to compute a slope.
        let keep_from = at - self.window;
        while s.len() > 2 && s.get(1).is_some_and(|(t, _)| *t <= keep_from) {
            s.pop_front();
        }
        if let Some(per_s) = slope(&s) {
            *self.value.lock() = Some(per_s * time_factor(&self.unit_time) / prefix_factor(&self.prefix));
        }
    }

    fn publish(&self, ctx: &Context) {
        let mut a = self.base.clone();
        let su = self.hub.states.get(&self.source).and_then(|s| s.attributes.get("unit_of_measurement").and_then(Value::as_str).map(str::to_owned));
        let unit = self.unit.clone().or_else(|| su.map(|u| format!("{}{u}/{}", self.prefix, self.unit_time)));
        if let Some(u) = unit {
            a.insert("unit_of_measurement".into(), json!(u));
        }
        a.insert("state_class".into(), json!("measurement"));
        a.insert("source".into(), json!(self.source));
        let st = self.value.lock().map(|v| fmt_round(v, self.round)).unwrap_or_else(|| STATE_UNKNOWN.into());
        self.hub.set_state(&self.id, &st, a, ctx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn window_slope() {
        let t0 = Utc::now();
        let s: VecDeque<_> = [(t0, 10.0), (t0 + Duration::seconds(1800), 11.0), (t0 + Duration::seconds(3600), 13.0)].into();
        assert_eq!(slope(&s).unwrap() * 3600.0, 3.0);
        assert_eq!(slope(&VecDeque::from([(t0, 1.0)])), None);
    }

    #[tokio::test]
    async fn derivative_per_hour() {
        let (h, _d) = hub();
        h.states.set("sensor.temp", "20", json!({"unit_of_measurement": "°C"}).as_object().cloned().unwrap(), false, Context::new());
        let _c = setup(&h, &Derivative, "derivative", "d1", json!({"name": "Trend", "source": "sensor.temp", "unit_time": "s", "round": 0})).await.unwrap();
        assert_eq!(state(&h, "sensor.trend"), "unknown");
        assert_eq!(attr(&h, "sensor.trend", "unit_of_measurement"), json!("°C/s"));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        set(&h, "sensor.temp", "120");
        // +100 °C in ~0.1 s → about 1000 °C/s (positive, large).
        wait_for(|| state(&h, "sensor.trend").parse::<f64>().is_ok_and(|v| v > 300.0), "derivative").await;
    }
}
