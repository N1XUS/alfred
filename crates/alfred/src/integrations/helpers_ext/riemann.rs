//! `integration` helper (HA "Integral" / Riemann sum): turns a rate (e.g. power in
//! W) into a total (energy in kWh).
//!
//! - Options `source`, `method` (`trapezoidal`, `left`, `right`), `round`,
//!   `unit_prefix` (k, M, G, T), `unit_time` (s, min, h, d), `max_sub_interval`
//!   (integrate a constant source at least this often).
//! - Unit `<prefix><source unit><time>` (W → kWh; `L/min` with `min` → L);
//!   `device_class: energy` for a power source and `state_class:
//!   total_increasing`, so the Energy page and long-term statistics pick it up.
//! - The total is restored across restarts.

use super::{base_attrs, fmt_round, opt_duration, prefix_factor, time_factor, validate_prefix_time};
use crate::core::{Attributes, Context, Hub, State};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub struct Riemann;

const META: Meta = Meta::new("integration", "Integral (Riemann sum)", "Integrate a rate over time, e.g. power (W) into energy (kWh) for the Energy page");

#[async_trait]
impl Integration for Riemann {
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
                "method": { "type": "string", "title": "Integration method", "enum": ["trapezoidal", "left", "right"], "default": "trapezoidal" },
                "round": { "type": "integer", "title": "Decimals", "default": 3, "minimum": 0, "maximum": 9 },
                "unit_prefix": { "type": "string", "title": "Metric prefix", "enum": ["k", "M", "G", "T"] },
                "unit_time": { "type": "string", "title": "Time unit", "enum": ["s", "min", "h", "d"], "default": "h" },
                "max_sub_interval": { "type": "string", "title": "Max sub-interval (HH:MM:SS)", "description": "Integrate an unchanged source at least this often" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").ok_or_else(|| anyhow!("source is required"))?;
        let method = Method::parse(&ctx.opt_str("method").unwrap_or_else(|| "trapezoidal".into()))?;
        let prefix = ctx.opt_str("unit_prefix").filter(|p| p != "none").unwrap_or_default();
        let unit_time = ctx.opt_str("unit_time").unwrap_or_else(|| "h".into());
        validate_prefix_time(&prefix, &unit_time)?;
        let max_sub = opt_duration(ctx, "max_sub_interval")?.filter(|d| *d > chrono::Duration::zero());
        let id = ctx.add_entity("integration", "sensor", &name, None, None, None);
        let total = super::num(&ctx.hub, &id).unwrap_or(0.0);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id,
            source: source.clone(),
            method,
            round: ctx.opt_f64("round").unwrap_or(3.0) as i32,
            prefix,
            unit_time,
            base: base_attrs(&name, ctx.opt_str("icon")),
            inner: Mutex::new(Inner { total, last: None }),
        });
        if let Some(st) = ctx.hub.states.get(&source) {
            rt.sample(&st, Utc::now());
        }
        rt.publish(&Context::new());
        let mut rx = ctx.hub.bus.subscribe();
        let ids: HashSet<String> = [source].into();
        ctx.spawn(async move {
            loop {
                let wait = max_sub.and_then(|m| {
                    let last = rt.inner.lock().last.map(|l| l.1)?;
                    Some((last + m - Utc::now()).to_std().unwrap_or_default())
                });
                tokio::select! {
                    _ = async { tokio::time::sleep(wait.unwrap_or_default()).await }, if wait.is_some() => {
                        rt.tick(Utc::now());
                        rt.publish(&Context::new());
                    }
                    ev = crate::core::bus::recv(&mut rx) => {
                        let Some(ev) = ev else { return };
                        if let Some((_, new)) = super::changed(&ev, &ids) {
                            match new {
                                Some(st) => rt.sample(&st, st.last_updated),
                                None => rt.inner.lock().last = None,
                            }
                            rt.publish(&ev.context);
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Trapezoidal,
    Left,
    Right,
}

impl Method {
    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "trapezoidal" => Self::Trapezoidal,
            "left" => Self::Left,
            "right" => Self::Right,
            _ => bail!("method must be trapezoidal, left or right"),
        })
    }
    /// Area under the source between two samples (`dt` in seconds).
    pub fn area(self, left: f64, right: f64, dt: f64) -> f64 {
        match self {
            Self::Trapezoidal => (left + right) / 2.0 * dt,
            Self::Left => left * dt,
            Self::Right => right * dt,
        }
    }
}

/// Unit of the integral: `W` + `k` + `h` → `kWh`; a `…/h` source over hours drops the rate.
pub fn integral_unit(source_unit: &str, prefix: &str, time: &str) -> String {
    match source_unit.strip_suffix(&format!("/{time}")) {
        Some(base) if prefix.is_empty() => base.to_owned(),
        Some(base) => format!("{prefix}{base}"),
        None => format!("{prefix}{source_unit}{time}"),
    }
}

struct Inner {
    total: f64,
    /// Last numeric sample (value, time).
    last: Option<(f64, DateTime<Utc>)>,
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    source: String,
    method: Method,
    round: i32,
    prefix: String,
    unit_time: String,
    base: Attributes,
    inner: Mutex<Inner>,
}

impl Rt {
    fn scale(&self) -> f64 {
        prefix_factor(&self.prefix) * time_factor(&self.unit_time)
    }

    fn sample(&self, st: &State, at: DateTime<Utc>) {
        let mut i = self.inner.lock();
        let Some(v) = st.as_f64().filter(|v| v.is_finite()) else {
            i.last = None;
            return;
        };
        if let Some((l, t)) = i.last {
            let dt = (at - t).num_milliseconds() as f64 / 1000.0;
            if dt > 0.0 {
                i.total += self.method.area(l, v, dt) / self.scale();
            }
        }
        i.last = Some((v, at.max(i.last.map(|l| l.1).unwrap_or(at))));
    }

    /// No change for `max_sub_interval`: the source held its value.
    fn tick(&self, now: DateTime<Utc>) {
        let mut i = self.inner.lock();
        if let Some((l, t)) = i.last {
            let dt = (now - t).num_milliseconds() as f64 / 1000.0;
            if dt > 0.0 {
                i.total += l * dt / self.scale();
                i.last = Some((l, now));
            }
        }
    }

    fn publish(&self, ctx: &Context) {
        let src = self.hub.states.get(&self.source);
        let mut a = self.base.clone();
        let su = src.as_ref().and_then(|s| s.attributes.get("unit_of_measurement")).and_then(Value::as_str);
        if let Some(u) = su {
            a.insert("unit_of_measurement".into(), json!(integral_unit(u, &self.prefix, &self.unit_time)));
        }
        let dc = src.as_ref().and_then(|s| s.attributes.get("device_class")).and_then(Value::as_str);
        let dc = match dc {
            Some("power") => Some("energy"),
            Some("volume_flow_rate") => Some("water"),
            _ => None,
        };
        if let Some(d) = dc {
            a.insert("device_class".into(), json!(d));
        }
        a.insert("state_class".into(), json!("total_increasing"));
        a.insert("source".into(), json!(self.source));
        let total = self.inner.lock().total;
        self.hub.set_state(&self.id, &fmt_round(total, self.round), a, ctx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn methods_and_units() {
        assert_eq!(Method::Trapezoidal.area(100.0, 300.0, 10.0), 2000.0);
        assert_eq!(Method::Left.area(100.0, 300.0, 10.0), 1000.0);
        assert_eq!(Method::Right.area(100.0, 300.0, 10.0), 3000.0);
        assert_eq!(integral_unit("W", "k", "h"), "kWh");
        assert_eq!(integral_unit("W", "", "s"), "Ws");
        assert_eq!(integral_unit("L/min", "", "min"), "L");
        assert_eq!(integral_unit("m³/h", "k", "h"), "km³");
    }

    #[tokio::test]
    async fn integrates_power_to_energy() {
        let (h, _d) = hub();
        let power = |v: &str| json!({"unit_of_measurement": "W", "device_class": "power"}).as_object().cloned().map(|a| (v.to_owned(), a)).unwrap();
        let (v, a) = power("1000");
        h.states.set("sensor.power", &v, a, false, Context::new());
        let _c =
            setup(&h, &Riemann, "integration", "i1", json!({"name": "Energy", "source": "sensor.power", "unit_prefix": "k", "unit_time": "h", "round": 6}))
                .await
                .unwrap();
        assert_eq!(state(&h, "sensor.energy"), "0");
        assert_eq!(attr(&h, "sensor.energy", "unit_of_measurement"), json!("kWh"));
        assert_eq!(attr(&h, "sensor.energy", "device_class"), json!("energy"));
        assert_eq!(attr(&h, "sensor.energy", "state_class"), json!("total_increasing"));
        // Deterministic check through the sampler: 1 kW → 3 kW over 36 s (trapezoid) = 2 kW * 0.01 h = 0.02 kWh.
        let rt_total = {
            let rt = Rt {
                hub: h.clone(),
                id: "sensor.x".into(),
                source: "sensor.power".into(),
                method: Method::Trapezoidal,
                round: 6,
                prefix: "k".into(),
                unit_time: "h".into(),
                base: Attributes::new(),
                inner: Mutex::new(Inner { total: 0.0, last: None }),
            };
            let t0 = Utc::now();
            let mut st = h.states.get("sensor.power").unwrap();
            rt.sample(&st, t0);
            st.state = "3000".into();
            rt.sample(&st, t0 + chrono::Duration::seconds(36));
            rt.tick(t0 + chrono::Duration::seconds(72)); // held at 3 kW for 36 s more: +0.03
            st.state = "unavailable".into();
            rt.sample(&st, t0 + chrono::Duration::seconds(100));
            rt.tick(t0 + chrono::Duration::seconds(200)); // no sample: nothing added
            let t = rt.inner.lock().total;
            t
        };
        assert!((rt_total - 0.05).abs() < 1e-9, "{rt_total}");
        // Live: changes are integrated.
        let (v, a) = power("2000");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        h.states.set("sensor.power", &v, a, false, Context::new());
        wait_for(|| state(&h, "sensor.energy") != "0", "integrated").await;
    }

    #[tokio::test]
    async fn restores_total_and_max_sub_interval() {
        let (h, _d) = hub();
        h.states.set("sensor.flow", "3600", json!({"unit_of_measurement": "L/h"}).as_object().cloned().unwrap(), false, Context::new());
        h.states.set("sensor.water", "12.5", Default::default(), false, Context::new());
        let id = h.register_entity("integration", Some("i1:integration"), "sensor", "Water", None, None, None);
        assert_eq!(id, "sensor.water");
        let _c = setup(
            &h,
            &Riemann,
            "integration",
            "i1",
            json!({"name": "Water", "source": "sensor.flow", "unit_time": "h", "method": "left", "max_sub_interval": 0.2, "round": 1}),
        )
        .await
        .unwrap();
        assert_eq!(state(&h, "sensor.water"), "12.5");
        assert_eq!(attr(&h, "sensor.water", "unit_of_measurement"), json!("L"));
        // 3600 L/h = 1 L/s: after ~0.2 s the constant source adds ~0.2 L.
        wait_for(|| state(&h, "sensor.water") != "12.5", "max_sub_interval tick").await;
    }
}
