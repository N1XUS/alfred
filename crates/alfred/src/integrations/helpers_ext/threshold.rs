//! `threshold` helper (HA-compatible): binary sensor that is on when a sensor is
//! below `lower`, above `upper`, or within both, with `hysteresis`.
//! Attributes `entity_id`, `lower`, `upper`, `hysteresis`, `position`
//! (`above` / `below` / `in_range` / `unknown`), `sensor_value`, `type`.

use super::{base_attrs, watch};
use crate::core::{Attributes, Context, Hub, STATE_UNKNOWN};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub struct Threshold;

const META: Meta = Meta::new("threshold", "Threshold sensor", "A binary sensor that is on when a sensor is below, above or between limits");

#[async_trait]
impl Integration for Threshold {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "entity_id"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "entity_id": { "type": "string", "title": "Input sensor", "format": "entity", "x-domains": ["sensor", "number", "input_number"] },
                "lower": { "type": "number", "title": "Lower limit" },
                "upper": { "type": "number", "title": "Upper limit" },
                "hysteresis": { "type": "number", "title": "Hysteresis", "default": 0 },
                "device_class": { "type": "string", "title": "Device class" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("entity_id").ok_or_else(|| anyhow!("entity_id is required"))?;
        let (lower, upper) = (ctx.opt_f64("lower"), ctx.opt_f64("upper"));
        if lower.is_none() && upper.is_none() {
            bail!("set a lower limit, an upper limit or both");
        }
        if let (Some(l), Some(u)) = (lower, upper) {
            if l > u {
                bail!("lower must not exceed upper");
            }
        }
        let t = Limits { lower, upper, hysteresis: ctx.opt_f64("hysteresis").unwrap_or(0.0).abs() };
        let id = ctx.add_entity("threshold", "binary_sensor", &name, None, None, None);
        let mut base = base_attrs(&name, None);
        if let Some(dc) = ctx.opt_str("device_class") {
            base.insert("device_class".into(), json!(dc));
        }
        let hub = ctx.hub.clone();
        let st = Arc::new(Mutex::new((false, "unknown")));
        let update = {
            let src = source.clone();
            move |hub: &Hub, ctx: &Context| {
                let v = super::num(hub, &src);
                let mut cur = st.lock();
                *cur = t.eval(v, *cur);
                let mut a: Attributes = base.clone();
                a.insert("entity_id".into(), json!(src));
                a.insert("lower".into(), json!(t.lower));
                a.insert("upper".into(), json!(t.upper));
                a.insert("hysteresis".into(), json!(t.hysteresis));
                a.insert("position".into(), json!(cur.1));
                a.insert("sensor_value".into(), json!(v));
                a.insert("type".into(), json!(t.kind()));
                let s = if v.is_none() {
                    STATE_UNKNOWN
                } else if cur.0 {
                    "on"
                } else {
                    "off"
                };
                hub.set_state(&id, s, a, ctx.clone());
            }
        };
        update(&hub, &Context::new());
        watch(ctx, HashSet::from([source]), move |_, _, c| update(&hub, c));
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub lower: Option<f64>,
    pub upper: Option<f64>,
    pub hysteresis: f64,
}

impl Limits {
    fn kind(&self) -> &'static str {
        match (self.lower, self.upper) {
            (Some(_), Some(_)) => "range",
            (Some(_), None) => "lower",
            _ => "upper",
        }
    }

    /// Next (on, position) from the value and the previous result (kept inside the hysteresis band).
    pub fn eval(&self, v: Option<f64>, prev: (bool, &'static str)) -> (bool, &'static str) {
        let Some(v) = v else { return (false, "unknown") };
        let below = |t: f64| v < t - self.hysteresis;
        let above = |t: f64| v > t + self.hysteresis;
        match (self.lower, self.upper) {
            (Some(l), None) => {
                if below(l) {
                    (true, "below")
                } else if above(l) {
                    (false, "above")
                } else {
                    prev
                }
            }
            (None, Some(u)) => {
                if above(u) {
                    (true, "above")
                } else if below(u) {
                    (false, "below")
                } else {
                    prev
                }
            }
            (Some(l), Some(u)) => {
                if below(l) {
                    (false, "below")
                } else if above(u) {
                    (false, "above")
                } else if above(l) && below(u) {
                    (true, "in_range")
                } else {
                    prev
                }
            }
            (None, None) => prev,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn hysteresis_bands() {
        let lower = Limits { lower: Some(10.0), upper: None, hysteresis: 1.0 };
        let mut s = (false, "unknown");
        for (v, exp) in [(12.0, (false, "above")), (9.5, (false, "above")), (8.9, (true, "below")), (10.5, (true, "below")), (11.1, (false, "above"))] {
            s = lower.eval(Some(v), s);
            assert_eq!(s, exp, "lower at {v}");
        }
        let upper = Limits { lower: None, upper: Some(30.0), hysteresis: 0.0 };
        assert_eq!(upper.eval(Some(31.0), (false, "unknown")), (true, "above"));
        assert_eq!(upper.eval(Some(29.0), (true, "above")), (false, "below"));
        let range = Limits { lower: Some(18.0), upper: Some(24.0), hysteresis: 0.5 };
        assert_eq!(range.eval(Some(20.0), (false, "unknown")), (true, "in_range"));
        assert_eq!(range.eval(Some(24.3), (true, "in_range")), (true, "in_range"));
        assert_eq!(range.eval(Some(25.0), (true, "in_range")), (false, "above"));
        assert_eq!(range.eval(Some(17.0), (true, "in_range")), (false, "below"));
        assert_eq!(range.eval(None, (true, "in_range")), (false, "unknown"));
    }

    #[tokio::test]
    async fn binary_sensor_follows_source() {
        let (h, _d) = hub();
        h.states.set("sensor.hum", "70", Default::default(), false, Context::new());
        let _c = setup(&h, &Threshold, "threshold", "t1", json!({"name": "Humid", "entity_id": "sensor.hum", "upper": 65, "hysteresis": 2})).await.unwrap();
        assert_eq!(state(&h, "binary_sensor.humid"), "on");
        assert_eq!(attr(&h, "binary_sensor.humid", "position"), json!("above"));
        assert_eq!(attr(&h, "binary_sensor.humid", "type"), json!("upper"));
        set(&h, "sensor.hum", "64");
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert_eq!(state(&h, "binary_sensor.humid"), "on", "inside hysteresis band");
        set(&h, "sensor.hum", "62");
        wait_for(|| state(&h, "binary_sensor.humid") == "off", "below band").await;
        assert!(setup(&h, &Threshold, "threshold", "t2", json!({"name": "X", "entity_id": "sensor.hum"})).await.is_err());
    }
}
