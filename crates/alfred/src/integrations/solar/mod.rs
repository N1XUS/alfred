//! Solar inverters / energy producers: `fronius` (local Solar API, no cloud),
//! `enphase_envoy` (local gateway API, owner token) and `solaredge`
//! (monitoring API key). All publish the same sensor set, so
//! the Energy page, the heating planner and automations treat them alike:
//! solar / grid / load / battery power (W, grid positive = import), battery
//! charge (%), and solar production / grid import / grid export totals (kWh,
//! `total_increasing`, the Energy page's sources).

pub mod enphase;
pub mod fronius;
pub mod solaredge;

use crate::core::{Attributes, Context, Hub};
use crate::integrations::SetupCtx;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    SolarPower,
    GridPower,
    LoadPower,
    BatteryPower,
    BatteryCharge,
    SolarEnergy,
    GridImport,
    GridExport,
}

impl Kind {
    fn meta(self) -> (&'static str, &'static str, &'static str, &'static str, &'static str) {
        // (unique id, name, unit, device_class, state_class)
        match self {
            Kind::SolarPower => ("solar_power", "Solar power", "W", "power", "measurement"),
            Kind::GridPower => ("grid_power", "Grid power", "W", "power", "measurement"),
            Kind::LoadPower => ("load_power", "House consumption", "W", "power", "measurement"),
            Kind::BatteryPower => ("battery_power", "Battery power", "W", "power", "measurement"),
            Kind::BatteryCharge => ("battery_charge", "Battery charge", "%", "battery", "measurement"),
            Kind::SolarEnergy => ("solar_energy", "Solar production", "kWh", "energy", "total_increasing"),
            Kind::GridImport => ("grid_import", "Grid import", "kWh", "energy", "total_increasing"),
            Kind::GridExport => ("grid_export", "Grid export", "kWh", "energy", "total_increasing"),
        }
    }
}

/// The sensors of one site, created on the first reading that has them.
pub struct Sensors {
    hub: Arc<Hub>,
    prefix: String,
    ids: HashMap<Kind, String>,
}

impl Sensors {
    /// Create entities for `kinds` (`<prefix> Solar power` …).
    pub fn new(ctx: &mut SetupCtx, prefix: &str, device: crate::core::registry::Device, kinds: &[Kind]) -> Self {
        let ids = kinds
            .iter()
            .map(|k| {
                let (uid, name, ..) = k.meta();
                (*k, ctx.add_entity(uid, "sensor", &format!("{prefix} {name}"), Some(device.clone()), None, None))
            })
            .collect();
        Self { hub: ctx.hub.clone(), prefix: prefix.to_owned(), ids }
    }

    /// Publish a reading; `None` marks the sensor unavailable.
    pub fn set(&self, k: Kind, v: Option<f64>) {
        let Some(id) = self.ids.get(&k) else { return };
        let (_, name, unit, dc, sc) = k.meta();
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(format!("{} {name}", self.prefix)));
        a.insert("unit_of_measurement".into(), json!(unit));
        a.insert("device_class".into(), json!(dc));
        a.insert("state_class".into(), json!(sc));
        let st = match v.filter(|x| x.is_finite()) {
            Some(x) => crate::integrations::demo::fmt_num(if unit == "kWh" { (x * 1000.0).round() / 1000.0 } else { x.round() }),
            None => crate::core::STATE_UNAVAILABLE.into(),
        };
        self.hub.set_state(id, &st, a, Context::new());
    }

    pub fn unavailable(&self) {
        for k in self.ids.keys() {
            self.set(*k, None);
        }
    }
}
