//! Demo reference house for the heating planner: virtual boiler stages,
//! underfloor valve, TRVs (one with a Danfoss-style external-sensor input),
//! a bathroom mat with a power meter, sensors, a window and the entrance door,
//! two standalone electric water heaters on metered relays and a buffer tank
//! with a mixing valve, all driven by the same thermal model the planner uses
//! (true parameters from [`super::sim::demo_truth`]). Called from `demo.rs`. Rooms are the
//! sketched house (sketches/house.json): area id = zone id = sketch room id.

use super::config::{EmitterKind, WATER_KWH_PER_L_C};
use super::learn::Learned;
use super::model::{House, Inputs};
use super::sim::{self, ids};
use crate::core::registry::Device;
use crate::core::{Attributes, Context, Hub};
use crate::integrations::SetupCtx;
use chrono::{Timelike, Utc};
use serde_json::{json, Value};
use std::sync::Arc;

fn attrs(v: Value) -> Attributes {
    v.as_object().cloned().unwrap_or_default()
}

fn dev(id: &str, name: &str, manufacturer: &str, model: &str) -> Option<Device> {
    Some(Device { id: format!("demo_heat_{id}"), name: name.into(), manufacturer: Some(manufacturer.into()), model: Some(model.into()), ..Default::default() })
}

fn trv_attrs(target: f64, cur: f64, battery: f64) -> Value {
    json!({"temperature": target, "current_temperature": cur, "hvac_modes": ["off", "heat"], "hvac_action": "idle", "min_temp": 5, "max_temp": 30, "target_temp_step": 0.5,
        "unit_of_measurement": "°C", "battery": battery, "supported_features": crate::core::features::climate::TARGET_TEMPERATURE | crate::core::features::climate::TURN_ON | crate::core::features::climate::TURN_OFF})
}

/// Areas of the reference house: id = zone id = sketch room id (sketches/house.json).
pub const AREAS: [(&str, &str, &str); 11] = [
    ("entrance", "Entrance", "Floor 1"),
    ("wc", "WC", "Floor 1"),
    ("utility", "Boiler room", "Floor 1"),
    ("corridor", "Corridor", "Floor 1"),
    ("living", "Living + Kitchen", "Floor 1"),
    ("master", "Master bedroom", "Floor 2"),
    ("bed2", "Bedroom 2", "Floor 2"),
    ("bath_sec", "Secondary bathroom", "Floor 2"),
    ("bed4", "Bedroom 4", "Floor 2"),
    ("hall2", "Landing", "Floor 2"),
    ("bath2", "Bathroom", "Floor 2"),
];

/// Air sensor per zone (written by the physics loop).
const AIR: [(&str, &str); 11] = [
    ("living", ids::LIVING_AIR),
    ("corridor", ids::CORRIDOR_AIR),
    ("entrance", ids::ENTRANCE_AIR),
    ("wc", ids::WC_AIR),
    ("utility", ids::UTILITY_AIR),
    ("master", ids::MASTER_AIR),
    ("bed2", ids::BED2_AIR),
    ("bath_sec", ids::BATH_SEC_AIR),
    ("bed4", ids::BED4_AIR),
    ("hall2", ids::LANDING_AIR),
    ("bath2", ids::BATH_AIR),
];

/// Create the sketch areas with their exact ids (the house plan joins on them).
/// An existing area with the id is reused as is.
fn ensure_areas(hub: &Hub) {
    for (id, name, floor) in AREAS {
        if hub.registry.area(id).is_none() {
            let a = hub.registry.create_area(id, None, Some(floor.into()));
            hub.registry.update_area(&a.id, |a| a.name = name.into());
        }
    }
}

/// Register the demo heating entities and run their physics.
pub fn setup(ctx: &mut SetupCtx) {
    let hub = ctx.hub.clone();
    ensure_areas(&hub);
    let owner = crate::integrations::demo::virtual_owner("demo");
    // `area` is the area id: `register_entity` resolves it by slug, so it hits the exact sketch area.
    let mut add = |uid: &str, domain: &str, name: &str, area: &str, device: Option<Device>, state: &str, a: Value, owned: bool| -> String {
        let id = ctx.add_entity(&format!("heat_{uid}"), domain, name, device, Some(area), owned.then(|| owner.clone()));
        let mut at = attrs(a);
        at.insert("friendly_name".into(), json!(name));
        if hub.states.get(&id).is_none_or(|s| s.is_unavailable()) {
            hub.set_state(&id, state, at, Context::new());
        }
        id
    };
    let sw = json!({"icon": "mdi:fire"});
    for (i, _) in ids::STAGES.iter().enumerate() {
        add(
            &format!("stage_{}", i + 1),
            "switch",
            &format!("Boiler Stage {}", i + 1),
            "utility",
            dev("boiler", "Electric Boiler", "Alfred Demo", "EB-18 (3×6 kW)"),
            "off",
            sw.clone(),
            true,
        );
    }
    add("floor_valve", "switch", "Floor 1 Underfloor Valve", "utility", None, "off", json!({"icon": "mdi:valve"}), true);
    // TRVs: one per brand family so every external-sensor path is exercised.
    let trvs: [(&str, &str, &str, &str, &str, f64); 10] = [
        ("trv_living_garden", "Living Radiator Garden", "living", "Danfoss", "Ally", 85.0),
        ("trv_living_sofa", "Living Radiator Sofa", "living", "Sonoff", "TRVZB", 80.0),
        ("trv_entrance", "Entrance Radiator", "entrance", "Aqara", "E1", 64.0),
        ("trv_corridor", "Corridor Radiator", "corridor", "Sonoff", "TRVZB", 88.0),
        ("trv_master", "Master Bedroom Radiator", "master", "Danfoss", "Ally", 72.0),
        ("trv_bed2", "Bedroom 2 Radiator", "bed2", "Moes", "BRT-100", 18.0),
        ("trv_bath_sec", "Secondary Bathroom Radiator", "bath_sec", "Tuya", "TS0601", 77.0),
        ("trv_bed4", "Bedroom 4 Radiator", "bed4", "Bosch", "TRV II", 69.0),
        ("trv_landing", "Landing Radiator", "hall2", "Aqara", "E1", 58.0),
        ("trv_bath", "Bathroom Radiator", "bath2", "Bosch", "TRV II", 90.0),
    ];
    for (uid, name, area, brand, model, battery) in trvs {
        add(uid, "climate", name, area, dev(uid, name, brand, model), "heat", trv_attrs(20.0, 20.5, battery), true);
    }
    let danfoss = |uid: &str, name: &str| dev(uid, name, "Danfoss", "Ally");
    let danfoss_ext = json!({"min": -8000, "max": 3500, "step": 1, "mode": "box"});
    add(
        "trv_living_garden_ext",
        "number",
        "Living Radiator Garden External Measured Room Sensor",
        "living",
        danfoss("trv_living_garden", "Living Radiator Garden"),
        "-8000",
        danfoss_ext.clone(),
        true,
    );
    add(
        "trv_master_ext",
        "number",
        "Master Bedroom Radiator External Measured Room Sensor",
        "master",
        danfoss("trv_master", "Master Bedroom Radiator"),
        "-8000",
        danfoss_ext,
        true,
    );
    let sofa = dev("trv_living_sofa", "Living Radiator Sofa", "Sonoff", "TRVZB");
    add(
        "trv_living_sofa_ext",
        "number",
        "Living Radiator Sofa External Temperature Input",
        "living",
        sofa,
        "0",
        json!({"min": 0, "max": 99.9, "step": 0.1, "unit_of_measurement": "°C"}),
        true,
    );
    add(
        "mat",
        "switch",
        "Bathroom Floor Mat",
        "bath2",
        dev("mat", "Bathroom Floor Mat", "Alfred Demo", "Mat 3.46 m² (0.52 kW)"),
        "off",
        json!({"icon": "mdi:heating-coil"}),
        true,
    );
    let t = json!({"unit_of_measurement": "°C", "device_class": "temperature", "state_class": "measurement"});
    let w = json!({"unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"});
    add("mat_power", "sensor", "Bathroom Floor Mat Power", "bath2", None, "0", w.clone(), false);
    add(
        "mat_sec",
        "switch",
        "Secondary Bathroom Floor Mat",
        "bath_sec",
        dev("mat_sec", "Secondary Bathroom Floor Mat", "Alfred Demo", "Mat 5 m² (0.75 kW)"),
        "off",
        json!({"icon": "mdi:heating-coil"}),
        true,
    );
    add("mat_sec_power", "sensor", "Secondary Bathroom Floor Mat Power", "bath_sec", None, "0", w.clone(), false);
    let air_names: [(&str, &str, &str); 11] = [
        ("air_living", "Living Air Temperature", "living"),
        ("air_corridor", "Corridor Temperature", "corridor"),
        ("air_entrance", "Entrance Temperature", "entrance"),
        ("air_wc", "WC Temperature", "wc"),
        ("air_utility", "Boiler Room Temperature", "utility"),
        ("air_master", "Master Bedroom Temperature", "master"),
        ("air_bed2", "Bedroom 2 Temperature", "bed2"),
        ("air_bath_sec", "Secondary Bathroom Temperature", "bath_sec"),
        ("air_bed4", "Bedroom 4 Temperature", "bed4"),
        ("air_landing", "Landing Temperature", "hall2"),
        ("air_bath", "Bathroom Air Temperature", "bath2"),
    ];
    for (uid, name, area) in air_names {
        add(uid, "sensor", name, area, None, "20", t.clone(), false);
    }
    add("rad_living", "sensor", "Living Radiator Shelf Temperature", "living", None, "21.3", t.clone(), false);
    add("floor_living", "sensor", "Living Floor Temperature", "living", None, "22", t.clone(), false);
    add("bath_floor", "sensor", "Bathroom Floor Temperature", "bath2", None, "22", t.clone(), false);
    add("bath_sec_floor", "sensor", "Secondary Bathroom Floor Temperature", "bath_sec", None, "22", t.clone(), false);
    add("house_power", "sensor", "House Power", "utility", None, "400", w.clone(), false);
    // Standalone water heaters: relays restore ON (the heater keeps its own thermostat if Alfred is off).
    let heater =
        |litres: u32| dev(&format!("water_heater_{litres}l"), &format!("Water Heater {litres}L"), "Alfred Demo", &format!("{litres} L, 2.4 kW element"));
    add("dhw_60", "switch", "Water Heater 60L", "utility", heater(60), "on", json!({"icon": "mdi:water-boiler"}), true);
    add("dhw_60_power", "sensor", "Water Heater 60L Power", "utility", heater(60), "0", w.clone(), false);
    add("dhw_80", "switch", "Water Heater 80L", "bath_sec", heater(80), "on", json!({"icon": "mdi:water-boiler"}), true);
    add("dhw_80_power", "sensor", "Water Heater 80L Power", "bath_sec", heater(80), "0", w.clone(), false);
    add("buffer_top", "sensor", "Buffer Top Temperature", "utility", None, "45", t.clone(), false);
    add("buffer_bottom", "sensor", "Buffer Bottom Temperature", "utility", None, "40", t.clone(), false);
    add("buffer_pump", "switch", "Buffer Charge Pump", "utility", None, "off", json!({"icon": "mdi:pump"}), true);
    add(
        "mix_valve",
        "number",
        "Floor 1 Mixing Valve",
        "utility",
        None,
        "0",
        json!({"min": 0, "max": 100, "step": 1, "unit_of_measurement": "%", "icon": "mdi:valve"}),
        true,
    );
    add("mix_flow", "sensor", "Floor 1 Flow Temperature", "utility", None, "25", t.clone(), false);
    add("garden_doors", "binary_sensor", "Garden Doors", "living", None, "off", json!({"device_class": "door"}), false);
    add("door", "binary_sensor", "Entrance Door", "entrance", None, "off", json!({"device_class": "door"}), false);

    // Seed the heating configuration once (the demo house).
    seed_config(&hub);

    let hub2 = hub.clone();
    ctx.spawn(async move { physics(hub2).await });
}

fn seed_config(hub: &Arc<Hub>) {
    let configured = hub.storage.get::<super::config::HouseConfig>(super::runtime::K_CONFIG).ok().flatten().is_some_and(|c| c.is_configured());
    if configured {
        return;
    }
    // Zone ids are the sketch room ids, and so the area ids.
    let cfg = sim::demo_house();
    if let Some(rt) = super::runtime().filter(|rt| Arc::ptr_eq(&rt.hub, hub)) {
        if rt.set_config(cfg).is_ok() {
            super::sync_entities(&rt);
        }
    } else if let Err(e) = hub.storage.set(super::runtime::K_CONFIG, &cfg) {
        tracing::warn!("demo heating: {e:#}");
    }
}

fn set_num(hub: &Hub, id: &str, v: f64, digits: usize) {
    if let Some(s) = hub.states.get(id) {
        hub.set_state(id, &format!("{v:.digits$}"), s.attributes, Context::new());
    }
}

/// Real-time physics: every 15 s read the actuators, step the true model,
/// write the sensors and the TRVs' own readings / hvac_action.
async fn physics(hub: Arc<Hub>) {
    let truth_cfg = sim::demo_truth();
    let house = House::from_config(&truth_cfg, &Learned::default());
    let mut st = house.initial_state(20.0);
    // Warm start: slab half charged.
    for (i, e) in house.emitters.iter().enumerate() {
        if e.kind == EmitterKind::Underfloor {
            st.x[i] = 0.5;
        }
    }
    let trv_ids: Vec<(usize, &str)> = truth_cfg
        .zones
        .iter()
        .flat_map(|z| z.emitters.iter())
        .enumerate()
        .filter(|(_, e)| e.kind == EmitterKind::Trv)
        .map(|(i, e)| (i, e.entity_id.as_deref().unwrap_or("")))
        .collect();
    let entity_of: Vec<&str> = truth_cfg.zones.iter().flat_map(|z| z.emitters.iter()).map(|e| e.entity_id.as_deref().unwrap_or("")).collect();
    let mut calling = vec![false; house.emitters.len()];
    st.buffer_t = 45.0;
    let mut tanks: Vec<Tank> = truth_cfg.dhw.iter().map(|d| Tank { temp: 55.0, heating: false, litres: d.volume_l }).collect();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
    let mut shutdown = hub.shutdown_signal();
    let tz = hub.core_config().tz();
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = shutdown.wait_for(|v| *v) => return,
        }
        let on = |id: &str| hub.states.get(id).is_some_and(|s| s.state == "on");
        let stages = ids::STAGES.iter().filter(|s| on(s)).count();
        let outdoor = hub.states.get(ids::OUTDOOR).and_then(|s| s.as_f64()).unwrap_or(2.0);
        let local = Utc::now().with_timezone(&tz);
        let minute = (local.hour() * 60 + local.minute()) as f64;
        let door_open = sim::door_fraction(minute, minute + 0.25) > 0.0;
        let door_state = if door_open { "on" } else { "off" };
        if hub.states.get(ids::DOOR).is_some_and(|s| s.state != door_state) {
            let a = hub.states.get(ids::DOOR).map(|s| s.attributes).unwrap_or_default();
            hub.set_state(ids::DOOR, door_state, a, Context::new());
        }
        let window = on(ids::LIVING_WINDOW);
        let mut u = vec![0.0; house.emitters.len()];
        for (i, e) in house.emitters.iter().enumerate() {
            u[i] = match e.kind {
                // The buffer loop runs on stored heat; the direct loops need the boiler firing.
                EmitterKind::Underfloor if house.on_buffer(i) => on(ids::FLOOR_VALVE) as u8 as f64,
                EmitterKind::Underfloor => (on(ids::FLOOR_VALVE) && stages > 0) as u8 as f64,
                EmitterKind::ElectricMat => on(entity_of[i]) as u8 as f64,
                _ => 0.0,
            };
        }
        for (i, id) in &trv_ids {
            let Some(s) = hub.states.get(id) else { continue };
            let target = s.attributes.get("temperature").and_then(Value::as_f64).unwrap_or(20.0);
            // The TRV regulates on the external input if fed, else on its own (warm) sensor.
            let z = house.emitters[*i].zone;
            let local_t = st.air[z] + 0.6 + 1.5 * st.x[*i];
            let sensed = ext_reading(&hub, id).unwrap_or(local_t);
            if sensed < target - 0.3 {
                calling[*i] = true;
            } else if sensed > target + 0.2 {
                calling[*i] = false;
            }
            let heat = calling[*i] && s.state == "heat";
            u[*i] = (heat && stages > 0) as u8 as f64;
            let mut a = s.attributes.clone();
            a.insert("current_temperature".into(), json!((local_t * 10.0).round() / 10.0));
            a.insert(
                "hvac_action".into(),
                json!(if heat {
                    "heating"
                } else if s.state == "off" {
                    "off"
                } else {
                    "idle"
                }),
            );
            a.insert("pi_heating_demand".into(), json!(if heat { 100 } else { 0 }));
            if a != s.attributes {
                hub.set_state(id, &s.state, a, Context::new());
            }
        }
        let doors: Vec<f64> =
            truth_cfg.zones.iter().map(|z| if (!z.doors.is_empty() && door_open) || (z.id == "living" && window) { 1.0 } else { 0.0 }).collect();
        // Water heaters: own thermostat behind the relay, scripted draws (showers / dishes).
        let mut dhw_w = 0.0;
        for ((d, tank), (relay, power)) in
            truth_cfg.dhw.iter().zip(&mut tanks).zip([(ids::DHW_60_RELAY, ids::DHW_60_POWER), (ids::DHW_80_RELAY, ids::DHW_80_POWER)])
        {
            let kw = d.element.as_ref().map_or(2.4, |e| e.power_kw);
            let w = tank.step(on(relay), kw, minute, 15.0 / 3600.0);
            dhw_w += w;
            set_num(&hub, power, w, 0);
        }
        let inputs = Inputs { buffer_charge: on(ids::BUFFER_CHARGE) && stages > 0, reserved_kw: dhw_w / 1000.0, source_busy: vec![] };
        let flow = house.advance_with(&mut st, &u, &inputs, outdoor, &doors, 15.0 / 3600.0);
        let zi = |id: &str| truth_cfg.zones.iter().position(|z| z.id == id).unwrap_or(0);
        let ei = |id: &str| house.emitters.iter().position(|e| e.id == id).unwrap_or(0);
        for (zone, sensor) in AIR {
            set_num(&hub, sensor, st.air[zi(zone)], 2);
        }
        set_num(&hub, ids::LIVING_RAD_SENSOR, st.air[zi("living")] + sim::RAD_SENSOR_A + sim::RAD_SENSOR_B * st.x[ei("living_trv_window")], 2);
        set_num(&hub, ids::LIVING_FLOOR, house.floor_surface(&st, zi("living")).unwrap_or(22.0), 1);
        set_num(&hub, ids::BATH_FLOOR, house.floor_surface(&st, zi("bath2")).unwrap_or(st.air[zi("bath2")]), 1);
        set_num(&hub, ids::BATH_SEC_FLOOR, house.floor_surface(&st, zi("bath_sec")).unwrap_or(st.air[zi("bath_sec")]), 1);
        let mat_w = flow.emitter_kw[ei("bath2_mat")] * 1000.0;
        let mat_sec_w = flow.emitter_kw[ei("bath_sec_mat")] * 1000.0;
        set_num(&hub, ids::MAT_POWER, mat_w, 0);
        set_num(&hub, ids::BATH_SEC_MAT_POWER, mat_sec_w, 0);
        // Buffer: stratified a little (top warmer while charging); the mixing valve blends top and the slab return.
        let strat = if inputs.buffer_charge { 4.0 } else { 2.0 };
        set_num(&hub, ids::BUFFER_TOP, st.buffer_t + strat, 1);
        set_num(&hub, ids::BUFFER_BOTTOM, st.buffer_t - strat, 1);
        let slab = st.air[zi("living")] + 4.0 * st.x[ei("living_floor")];
        let pos = hub.states.get(ids::MIX_VALVE).and_then(|s| s.as_f64()).unwrap_or(0.0).clamp(0.0, 100.0) / 100.0;
        let mix = if on(ids::FLOOR_VALVE) { slab + pos * (st.buffer_t + strat - slab).max(0.0) } else { slab };
        set_num(&hub, ids::MIX_FLOW, mix, 1);
        let base = 350.0 + (local.minute() as f64 * 7.0) % 120.0;
        set_num(&hub, ids::HOUSE_POWER, base + stages as f64 * 6000.0 + mat_w + mat_sec_w + dhw_w, 0);
    }
}

/// A standalone water heater: the element runs while the relay is on and its
/// own thermostat calls (60 °C, 6 °C hysteresis); draws mix in 10 °C water.
struct Tank {
    temp: f64,
    heating: bool,
    litres: f64,
}

/// Hot-water draws: (start minute, minutes, litres per minute).
const DRAWS: [(f64, f64, f64); 3] = [(7.0 * 60.0, 10.0, 4.0), (13.0 * 60.0, 3.0, 3.0), (20.0 * 60.0 + 30.0, 12.0, 4.0)];

impl Tank {
    /// Advance by `dt` hours; returns the element power (W).
    fn step(&mut self, relay: bool, kw: f64, minute: f64, dt: f64) -> f64 {
        let kwh_per_c = self.litres * WATER_KWH_PER_L_C;
        if self.temp < sim::DEMO_DHW_THERMOSTAT - sim::DEMO_DHW_HYSTERESIS {
            self.heating = true;
        } else if self.temp >= sim::DEMO_DHW_THERMOSTAT {
            self.heating = false;
        }
        let p = if relay && self.heating { kw } else { 0.0 };
        let loss = 0.012 * (self.temp - 18.0).max(0.0) * kwh_per_c;
        self.temp += (p - loss) * dt / kwh_per_c;
        let drawn: f64 = DRAWS.iter().filter(|(m, len, _)| minute >= *m && minute < m + len).map(|(_, _, lpm)| lpm * dt * 60.0).sum();
        self.temp -= (self.temp - 10.0) * (drawn / self.litres).min(1.0);
        p * 1000.0
    }
}

/// Room temperature fed into a TRV's external input (Danfoss ×100 or °C).
fn ext_reading(hub: &Hub, trv: &str) -> Option<f64> {
    let dev = hub.registry.entity(trv)?.device_id?;
    for e in hub.registry.entities_of_device(&dev) {
        if !e.starts_with("number.") {
            continue;
        }
        let v = hub.states.get(&e)?.as_f64()?;
        if e.ends_with("external_measured_room_sensor") {
            return (v > -8000.0).then_some(v / 100.0);
        }
        if e.ends_with("external_temperature_input") {
            return (v > 0.0).then_some(v);
        }
    }
    None
}
