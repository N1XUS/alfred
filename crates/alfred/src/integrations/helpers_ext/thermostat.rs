//! `generic_thermostat` helper (HA-compatible): a `climate` entity that switches
//! a heater (or, with `ac_mode`, a cooler) from a temperature sensor.
//!
//! - Options `heater`, `target_sensor`, `min_temp`, `max_temp`, `target_temp`,
//!   `ac_mode`, `cold_tolerance`, `hot_tolerance`, `min_cycle_duration`,
//!   `keep_alive`, `initial_hvac_mode`, `precision`, `target_temp_step` and
//!   preset temperatures `away_temp`, `comfort_temp`, `eco_temp`, `home_temp`,
//!   `sleep_temp`, `activity_temp`.
//! - Services `climate.set_temperature` (optionally with `hvac_mode`),
//!   `set_hvac_mode`, `set_preset_mode`, `turn_on`, `turn_off`, so the climate
//!   widgets and the hub's weekly schedule overlay (core/climate_schedule.rs)
//!   drive it like any thermostat.
//! - Mode, target and preset are restored across restarts.

use super::{base_attrs, opt_duration, restored};
use crate::core::{split_entity_id, Attributes, Context, EntityOwner, Hub, ServiceCall, Target};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub const PRESETS: [&str; 6] = ["away", "comfort", "eco", "home", "sleep", "activity"];

pub struct GenericThermostat;

const META: Meta = Meta::new("generic_thermostat", "Generic thermostat", "A thermostat that switches a heater or cooler from a temperature sensor");

#[async_trait]
impl Integration for GenericThermostat {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "heater", "target_sensor"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "heater": { "type": "string", "title": "Heater / cooler switch", "format": "entity", "x-domains": ["switch", "input_boolean", "light", "fan"] },
                "target_sensor": { "type": "string", "title": "Temperature sensor", "format": "entity", "x-domains": ["sensor", "number", "input_number"] },
                "ac_mode": { "type": "boolean", "title": "Cooling mode (the switch is an air conditioner)" },
                "min_temp": { "type": "number", "title": "Minimum target", "default": 7 },
                "max_temp": { "type": "number", "title": "Maximum target", "default": 35 },
                "target_temp": { "type": "number", "title": "Initial target" },
                "target_temp_step": { "type": "number", "title": "Target step", "default": 0.5 },
                "cold_tolerance": { "type": "number", "title": "Cold tolerance", "default": 0.3 },
                "hot_tolerance": { "type": "number", "title": "Hot tolerance", "default": 0.3 },
                "min_cycle_duration": { "type": "string", "title": "Minimum cycle duration (HH:MM:SS)" },
                "keep_alive": { "type": "string", "title": "Keep-alive interval (HH:MM:SS)" },
                "initial_hvac_mode": { "type": "string", "title": "Initial mode", "enum": ["heat", "cool", "off"] },
                "away_temp": { "type": "number", "title": "Away preset" },
                "comfort_temp": { "type": "number", "title": "Comfort preset" },
                "eco_temp": { "type": "number", "title": "Eco preset" },
                "home_temp": { "type": "number", "title": "Home preset" },
                "sleep_temp": { "type": "number", "title": "Sleep preset" },
                "activity_temp": { "type": "number", "title": "Activity preset" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let heater = ctx.opt_str("heater").ok_or_else(|| anyhow!("heater is required"))?;
        let sensor = ctx.opt_str("target_sensor").ok_or_else(|| anyhow!("target_sensor is required"))?;
        if split_entity_id(&heater).is_none() || split_entity_id(&sensor).is_none() {
            bail!("heater and target_sensor must be entity ids");
        }
        if !crate::integrations::heat_source(&heater) {
            bail!("{heater} cannot be a heater: use a switch or another device that turns on and off");
        }
        let ac = ctx.opt_bool("ac_mode").unwrap_or(false);
        let (min, max) = (ctx.opt_f64("min_temp").unwrap_or(7.0), ctx.opt_f64("max_temp").unwrap_or(35.0));
        if min >= max {
            bail!("min_temp must be below max_temp");
        }
        let presets: Vec<(String, f64)> = PRESETS.iter().filter_map(|p| ctx.opt_f64(&format!("{p}_temp")).map(|t| ((*p).to_owned(), t))).collect();
        let cfg = Cfg {
            heater: heater.clone(),
            sensor: sensor.clone(),
            ac,
            min,
            max,
            step: ctx.opt_f64("target_temp_step").or_else(|| ctx.opt_f64("precision")).unwrap_or(0.5),
            cold: ctx.opt_f64("cold_tolerance").unwrap_or(0.3),
            hot: ctx.opt_f64("hot_tolerance").unwrap_or(0.3),
            min_cycle: opt_duration(ctx, "min_cycle_duration")?.unwrap_or_else(Duration::zero),
            keep_alive: opt_duration(ctx, "keep_alive")?.filter(|d| *d > Duration::zero()),
            presets,
        };
        let id = ctx.add_entity("thermostat", "climate", &name, None, None, None);
        let on_mode = if ac { "cool" } else { "heat" };
        let mut mode = match ctx.opt_str("initial_hvac_mode").as_deref() {
            Some(m @ ("heat" | "cool" | "off")) => m.to_owned(),
            _ => "off".to_owned(),
        };
        if mode != "off" {
            mode = on_mode.into();
        }
        let mut target = ctx.opt_f64("target_temp").unwrap_or(if ac { max } else { min });
        let mut preset = "none".to_owned();
        let mut saved_target = None;
        if let Some(r) = restored(&ctx.hub, &id) {
            if r.state == "off" || r.state == on_mode {
                mode = r.state.clone();
            }
            if let Some(t) = r.attr_f64("temperature") {
                target = t;
            }
            if let Some(p) = r.attributes.get("preset_mode").and_then(Value::as_str).filter(|p| cfg.presets.iter().any(|(n, _)| n == p)) {
                preset = p.to_owned();
                saved_target = r.attr_f64("saved_temperature");
            }
        }
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            owner: format!("generic_thermostat:{}", ctx.entry.entry_id),
            base: base_attrs(&name, None),
            cfg,
            inner: Mutex::new(Inner { mode, target: crate::integrations::clamp_between(target, min, max), preset, saved_target, current: None }),
        });
        ctx.hub.services.set_owner(&id, rt.clone());
        rt.inner.lock().current = super::num(&ctx.hub, &sensor);
        rt.publish(&Context::new());
        let w = rt.clone();
        ctx.spawn(async move { w.control(false, &Context::new()).await });
        let w = rt.clone();
        let mut rx = ctx.hub.bus.subscribe();
        let ids: HashSet<String> = [sensor.clone(), heater.clone()].into();
        let keep = rt.cfg.keep_alive;
        ctx.spawn(async move {
            let mut ka = keep.and_then(|k| k.to_std().ok()).map(|k| tokio::time::interval_at(tokio::time::Instant::now() + k, k));
            loop {
                tokio::select! {
                    _ = async { match ka.as_mut() { Some(i) => { i.tick().await; } None => std::future::pending().await } } => w.control(true, &Context::new()).await,
                    ev = crate::core::bus::recv(&mut rx) => {
                        let Some(ev) = ev else { return };
                        let Some((id, new)) = super::changed(&ev, &ids) else { continue };
                        if id == w.cfg.sensor {
                            w.inner.lock().current = new.and_then(|s| s.as_f64()).filter(|v| v.is_finite());
                            w.control(false, &ev.context).await;
                        }
                        w.publish(&ev.context);
                    }
                }
            }
        });
        Ok(())
    }
}

struct Cfg {
    heater: String,
    sensor: String,
    ac: bool,
    min: f64,
    max: f64,
    step: f64,
    cold: f64,
    hot: f64,
    min_cycle: Duration,
    keep_alive: Option<Duration>,
    presets: Vec<(String, f64)>,
}

struct Inner {
    mode: String,
    target: f64,
    preset: String,
    /// Target before a preset was chosen (restored with preset `none`).
    saved_target: Option<f64>,
    current: Option<f64>,
}

/// What the controller should do with the device.
#[derive(Debug, PartialEq)]
pub enum Action {
    On,
    Off,
    Nothing,
}

/// HA generic_thermostat decision: `active` = device currently on.
pub fn decide(ac: bool, active: bool, current: f64, target: f64, cold: f64, hot: f64, keep_alive: bool) -> Action {
    let too_cold = target >= current + cold;
    let too_hot = current >= target + hot;
    if active {
        if (ac && too_cold) || (!ac && too_hot) {
            Action::Off
        } else if keep_alive {
            Action::On
        } else {
            Action::Nothing
        }
    } else if (ac && too_hot) || (!ac && too_cold) {
        Action::On
    } else if keep_alive {
        Action::Off
    } else {
        Action::Nothing
    }
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    base: Attributes,
    cfg: Cfg,
    inner: Mutex<Inner>,
}

impl Rt {
    fn heater_on(&self) -> bool {
        self.hub.states.get(&self.cfg.heater).is_some_and(|s| s.state == "on")
    }

    fn publish(&self, ctx: &Context) {
        let i = self.inner.lock();
        let on_mode = if self.cfg.ac { "cool" } else { "heat" };
        let mut a = self.base.clone();
        a.insert("hvac_modes".into(), json!([on_mode, "off"]));
        let action = if i.mode == "off" {
            "off"
        } else if self.heater_on() {
            if self.cfg.ac {
                "cooling"
            } else {
                "heating"
            }
        } else {
            "idle"
        };
        a.insert("hvac_action".into(), json!(action));
        a.insert("current_temperature".into(), json!(i.current));
        a.insert("temperature".into(), json!(i.target));
        a.insert("min_temp".into(), json!(self.cfg.min));
        a.insert("max_temp".into(), json!(self.cfg.max));
        a.insert("target_temp_step".into(), json!(self.cfg.step));
        // TARGET_TEMPERATURE | TURN_OFF | TURN_ON (+ PRESET_MODE)
        let mut features = 1 | 128 | 256;
        if !self.cfg.presets.is_empty() {
            features |= 16;
            let mut modes = vec!["none".to_owned()];
            modes.extend(self.cfg.presets.iter().map(|(n, _)| n.clone()));
            a.insert("preset_modes".into(), json!(modes));
            a.insert("preset_mode".into(), json!(i.preset));
            if let Some(s) = i.saved_target {
                a.insert("saved_temperature".into(), json!(s));
            }
        }
        a.insert("supported_features".into(), json!(features));
        a.insert("heater".into(), json!(self.cfg.heater));
        a.insert("target_sensor".into(), json!(self.cfg.sensor));
        self.hub.set_state(&self.id, &i.mode, a, ctx.clone());
    }

    async fn switch(&self, on: bool, ctx: &Context) {
        let Some((domain, _)) = split_entity_id(&self.cfg.heater) else { return };
        let svc = if on { "turn_on" } else { "turn_off" };
        if let Err(e) = self.hub.call_service(domain, svc, Target::entities([self.cfg.heater.clone()]), Default::default(), ctx.child()).await {
            tracing::warn!("{}: {domain}.{svc} {}: {e:#}", self.id, self.cfg.heater);
        }
    }

    /// Run the control loop once. `force` (mode change) ignores min_cycle_duration.
    async fn control_inner(&self, keep_alive: bool, force: bool, ctx: &Context) {
        let (mode, target, current) = {
            let i = self.inner.lock();
            (i.mode.clone(), i.target, i.current)
        };
        let active = self.heater_on();
        if mode == "off" {
            if active {
                self.switch(false, ctx).await;
            }
            return;
        }
        let Some(cur) = current else { return };
        if !force && !keep_alive && self.cfg.min_cycle > Duration::zero() {
            let since = self.hub.states.get(&self.cfg.heater).map(|s| Utc::now() - s.last_changed).unwrap_or_else(|| Duration::days(3650));
            if since < self.cfg.min_cycle {
                return;
            }
        }
        match decide(self.cfg.ac, active, cur, target, self.cfg.cold, self.cfg.hot, keep_alive) {
            Action::On => self.switch(true, ctx).await,
            Action::Off => self.switch(false, ctx).await,
            Action::Nothing => {}
        }
    }

    async fn control(&self, keep_alive: bool, ctx: &Context) {
        self.control_inner(keep_alive, false, ctx).await;
        self.publish(ctx);
    }

    fn check_range(&self, t: f64) -> Result<()> {
        if t < self.cfg.min || t > self.cfg.max {
            bail!("temperature {t} out of range [{}, {}]", self.cfg.min, self.cfg.max);
        }
        Ok(())
    }

    fn set_mode(&self, m: &str) -> Result<()> {
        let on_mode = if self.cfg.ac { "cool" } else { "heat" };
        if m != "off" && m != on_mode {
            bail!("hvac_mode must be {on_mode} or off");
        }
        self.inner.lock().mode = m.to_owned();
        Ok(())
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let on_mode = if self.cfg.ac { "cool" } else { "heat" };
        let mut force = false;
        match call.service.as_str() {
            "set_temperature" => {
                if let Some(m) = call.get_str("hvac_mode") {
                    self.set_mode(m)?;
                    force = true;
                }
                if let Some(t) = call.get_f64("temperature") {
                    self.check_range(t)?;
                    self.inner.lock().target = t;
                }
            }
            "set_hvac_mode" => {
                self.set_mode(call.get_str("hvac_mode").unwrap_or_default())?;
                force = true;
            }
            "turn_on" => {
                self.set_mode(on_mode)?;
                force = true;
            }
            "turn_off" => {
                self.set_mode("off")?;
                force = true;
            }
            "set_preset_mode" => {
                let p = call.get_str("preset_mode").unwrap_or("none");
                let mut i = self.inner.lock();
                if p == "none" {
                    if i.preset != "none" {
                        if let Some(s) = i.saved_target.take() {
                            i.target = s;
                        }
                    }
                } else {
                    let t = self.cfg.presets.iter().find(|(n, _)| n == p).map(|(_, t)| *t).ok_or_else(|| anyhow!("unknown preset '{p}'"))?;
                    if i.preset == "none" {
                        i.saved_target = Some(i.target);
                    }
                    i.target = t;
                }
                i.preset = p.to_owned();
            }
            other => bail!("climate.{other} is not supported by a generic thermostat"),
        }
        self.control_inner(false, force, &call.context).await;
        self.publish(&call.context);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn decisions() {
        // Heating: target 20, tolerance 0.3.
        assert_eq!(decide(false, false, 19.6, 20.0, 0.3, 0.3, false), Action::On);
        assert_eq!(decide(false, false, 19.8, 20.0, 0.3, 0.3, false), Action::Nothing);
        assert_eq!(decide(false, true, 20.2, 20.0, 0.3, 0.3, false), Action::Nothing);
        assert_eq!(decide(false, true, 20.3, 20.0, 0.3, 0.3, false), Action::Off);
        assert_eq!(decide(false, true, 20.0, 20.0, 0.3, 0.3, true), Action::On, "keep-alive re-sends on");
        // Cooling.
        assert_eq!(decide(true, false, 25.4, 25.0, 0.3, 0.3, false), Action::On);
        assert_eq!(decide(true, true, 24.6, 25.0, 0.3, 0.3, false), Action::Off);
        assert_eq!(decide(true, false, 25.0, 25.0, 0.3, 0.3, true), Action::Off);
    }

    async fn thermostat(h: &Arc<Hub>, extra: Value) -> SetupCtx {
        let mut o = json!({"name": "Office", "heater": "switch.heater", "target_sensor": "sensor.office_t", "target_temp": 20, "initial_hvac_mode": "heat", "eco_temp": 16, "away_temp": 12});
        o.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
        setup(h, &GenericThermostat, "generic_thermostat", "g1", o).await.unwrap()
    }

    #[tokio::test]
    async fn only_devices_that_switch_can_be_heaters() {
        let (h, _d) = hub();
        for heater in ["script.unlock_door", "scene.leave", "automation.open", "lock.front", "cover.garage", "alarm_control_panel.home"] {
            let o = json!({"name": "X", "heater": heater, "target_sensor": "sensor.t"});
            assert!(setup(&h, &GenericThermostat, "generic_thermostat", "g9", o).await.is_err(), "{heater}");
        }
    }

    #[tokio::test]
    async fn heats_to_target_with_presets() {
        let (h, _d) = hub();
        virtual_entity(&h, "switch.heater", "off", json!({}));
        h.states.set("sensor.office_t", "18", Default::default(), false, Context::new());
        let c = thermostat(&h, json!({})).await;
        let id = "climate.office";
        wait_for(|| state(&h, "switch.heater") == "on", "heater on").await;
        wait_for(|| attr(&h, id, "hvac_action") == json!("heating"), "heating").await;
        assert_eq!(state(&h, id), "heat");
        assert_eq!(attr(&h, id, "current_temperature"), json!(18.0));
        assert_eq!(attr(&h, id, "hvac_modes"), json!(["heat", "off"]));
        assert_eq!(attr(&h, id, "preset_modes"), json!(["none", "away", "eco"]));
        set(&h, "sensor.office_t", "20.4");
        wait_for(|| state(&h, "switch.heater") == "off", "heater off at target").await;
        // Eco preset lowers the target; none restores it.
        call(&h, "climate", "set_preset_mode", json!({"entity_id": id, "preset_mode": "eco"})).await.unwrap();
        assert_eq!(attr(&h, id, "temperature"), json!(16.0));
        call(&h, "climate", "set_preset_mode", json!({"entity_id": id, "preset_mode": "none"})).await.unwrap();
        assert_eq!(attr(&h, id, "temperature"), json!(20.0));
        // Schedule-style calls: set_temperature (with hvac_mode) and range checks.
        call(&h, "climate", "set_temperature", json!({"entity_id": id, "temperature": 22})).await.unwrap();
        assert_eq!(state(&h, "switch.heater"), "on");
        assert!(call(&h, "climate", "set_temperature", json!({"entity_id": id, "temperature": 50})).await.is_err());
        assert!(call(&h, "climate", "set_hvac_mode", json!({"entity_id": id, "hvac_mode": "cool"})).await.is_err());
        call(&h, "climate", "turn_off", json!({"entity_id": id})).await.unwrap();
        assert_eq!(state(&h, "switch.heater"), "off");
        assert_eq!(attr(&h, id, "hvac_action"), json!("off"));
        call(&h, "climate", "set_preset_mode", json!({"entity_id": id, "preset_mode": "away"})).await.unwrap();
        // Restart: mode, target and preset come back.
        stop(c);
        let _c = thermostat(&h, json!({})).await;
        assert_eq!(state(&h, id), "off");
        assert_eq!(attr(&h, id, "temperature"), json!(12.0));
        assert_eq!(attr(&h, id, "preset_mode"), json!("away"));
        call(&h, "climate", "set_preset_mode", json!({"entity_id": id, "preset_mode": "none"})).await.unwrap();
        assert_eq!(attr(&h, id, "temperature"), json!(22.0));
    }

    #[tokio::test]
    async fn min_cycle_duration_and_cooling() {
        let (h, _d) = hub();
        virtual_entity(&h, "switch.heater", "off", json!({}));
        h.states.set("sensor.office_t", "26", Default::default(), false, Context::new());
        let _c = thermostat(&h, json!({"ac_mode": true, "target_temp": 24, "initial_hvac_mode": "cool", "min_cycle_duration": "00:10:00"})).await;
        let id = "climate.office";
        assert_eq!(attr(&h, id, "hvac_modes"), json!(["cool", "off"]));
        // The switch changed state just now (registered above) → min cycle blocks switching on.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(state(&h, "switch.heater"), "off");
        // A mode change forces it.
        call(&h, "climate", "set_hvac_mode", json!({"entity_id": id, "hvac_mode": "cool"})).await.unwrap();
        assert_eq!(state(&h, "switch.heater"), "on");
        assert_eq!(attr(&h, id, "hvac_action"), json!("cooling"));
        set(&h, "sensor.office_t", "20");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(state(&h, "switch.heater"), "on", "min cycle keeps it on");
    }

    #[tokio::test]
    async fn works_with_climate_schedule() {
        let (h, _d) = hub();
        virtual_entity(&h, "switch.heater", "off", json!({}));
        h.states.set("sensor.office_t", "19", Default::default(), false, Context::new());
        let _c = thermostat(&h, json!({"initial_hvac_mode": "off"})).await;
        let sched = crate::core::climate_schedule::ClimateScheduler::new(h.clone());
        sched.register_services();
        let all_day: Value = json!([{"from": "00:00", "to": "24:00", "temperature": 21.5, "hvac_mode": "heat"}]);
        let s = json!({"mon": all_day, "tue": all_day, "wed": all_day, "thu": all_day, "fri": all_day, "sat": all_day, "sun": all_day});
        sched.set_schedule("climate.office", &s, Context::new()).await.unwrap();
        wait_for(|| state(&h, "climate.office") == "heat", "schedule turned it on").await;
        assert_eq!(attr(&h, "climate.office", "temperature"), json!(21.5));
        assert_eq!(state(&h, "switch.heater"), "on");
        assert!(attr(&h, "climate.office", "schedule").is_object(), "overlay attributes are merged");
    }
}
