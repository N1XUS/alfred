//! Hot-water cylinders, the buffer tank and the mixing valve.

use super::config::*;
use super::dhw::{self, Cyl, JobKind};
use super::learn::{DhwLearned, Learned};
use super::model::{House, Inputs};
use super::planner::{self, Horizon, Policy};
use super::runtime::{mix_number_step, mix_three_point, Runtime};
use super::sim::{self, ids};
use crate::integrations::helpers_ext::testutil::{call, hub, virtual_entity};
use crate::integrations::SetupCtx;
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::json;
use std::sync::Arc;

fn tz() -> chrono_tz::Tz {
    "Europe/Amsterdam".parse().unwrap()
}

/// Local time on Monday 2026-01-05 + `day` days.
fn local(day: u32, h: u32, m: u32) -> DateTime<Utc> {
    tz().with_ymd_and_hms(2026, 1, 5 + day, h, m, 0).single().unwrap().with_timezone(&Utc)
}

fn horizon(cfg: &HouseConfig, now: DateTime<Utc>, step_h: f64, hours: f64, outdoor: f64) -> Horizon {
    let steps = (hours / step_h).round() as usize;
    let prices = super::tariff::forecast(&cfg.tariff, tz(), now, step_h, steps, None);
    sim::horizon_for(cfg, &Learned::default(), tz(), now, step_h, hours, &|_| outdoor, &prices, &|_| None, &|_, _, _, _| {})
}

#[test]
fn config_round_trip_and_old_configs_load() {
    // An old configuration (no dhw, no buffer) still loads.
    let mut old = serde_json::to_value(sim::reference_house()).unwrap();
    old.as_object_mut().unwrap().remove("dhw");
    old.as_object_mut().unwrap().remove("buffer");
    let c: HouseConfig = serde_json::from_value(old).unwrap();
    assert!(c.dhw.is_empty() && c.buffer.is_none());
    // A single cylinder object is accepted as a one-element list.
    let mut v = serde_json::to_value(sim::reference_house()).unwrap();
    v["dhw"] = json!({"name": "Cylinder", "source": "boiler", "temp_sensor": "sensor.cyl", "entity_id": "switch.cyl", "volume_l": 200});
    let mut c: HouseConfig = serde_json::from_value(v).unwrap();
    c.normalize().unwrap();
    assert_eq!(c.dhw.len(), 1);
    assert_eq!(c.dhw[0].id, "cylinder");
    // The demo house round-trips exactly.
    let demo = sim::demo_house();
    let back: HouseConfig = serde_json::from_str(&serde_json::to_string(&demo).unwrap()).unwrap();
    assert_eq!(back, demo);
    assert_eq!(demo.dhw.len(), 2);
    assert!(demo.referenced_entities().contains(ids::DHW_80_RELAY));
    // Validation: a coil needs its sensor, an element its relay, not both kinds.
    let bad = |patch: serde_json::Value| {
        let mut v = serde_json::to_value(sim::reference_house()).unwrap();
        v["dhw"] = patch;
        serde_json::from_value::<HouseConfig>(v).unwrap().normalize().is_err()
    };
    assert!(bad(json!([{"name": "A", "source": "boiler", "entity_id": "switch.a"}])), "coil without sensor");
    assert!(bad(json!([{"name": "A", "source": "boiler", "temp_sensor": "sensor.a", "entity_id": "switch.a", "element": {"entity_id": "switch.e"}}])), "both");
    assert!(bad(json!([{"name": "A", "element": {"entity_id": "switch.e"}, "min_c": 55, "target_c": 50}])), "min above target");
    assert!(!bad(json!([{"name": "A", "element": {"entity_id": "switch.e"}}])), "element without sensor is fine");
}

#[test]
fn dhw_peaks_are_learned_from_draws() {
    let mut l = DhwLearned::default();
    assert!(l.peaks().is_none());
    // Three weeks: showers at 07:xx every day, dishes at 20:xx on weekdays, one stray draw.
    for _ in 0..3 {
        for d in 0..7 {
            l.observe_draw(d * 24 + 7, Some(18.0));
            if d < 5 {
                l.observe_draw(d * 24 + 20, Some(10.0));
            }
        }
    }
    l.observe_draw(2 * 24 + 14, None);
    let p = l.peaks().expect("enough draws");
    assert!(p.contains(&(0, 7 * 60)) && p.contains(&(6, 7 * 60)), "{p:?}");
    assert!(p.contains(&(4, 20 * 60)) && !p.contains(&(5, 20 * 60)), "weekday evenings only: {p:?}");
    assert!(!p.contains(&(2, 14 * 60)), "a single stray draw is no peak: {p:?}");
    assert!(l.draw_drop_c.unwrap() > 10.0 && l.draw_drop_c.unwrap() < 18.0);
    // Configured times win over learned ones.
    let mut d = DhwCfg { ready_by: vec!["06:00".into()], ..Default::default() };
    assert_eq!(dhw::peak_times(&d, Some(&l)).1, "configured");
    d.ready_by.clear();
    assert_eq!(dhw::peak_times(&d, Some(&l)).1, "learned");
    assert_eq!(dhw::peak_times(&d, None).1, "default");
}

#[test]
fn dhw_charges_cheap_before_peaks_and_legionella_on_its_day() {
    let cfg = sim::demo_house();
    let d = &cfg.dhw[0];
    // Saturday 12:00 → Monday 12:00 (48 h, 30-min steps): Sunday's legionella cycle is in the window.
    let now = local(5, 12, 0);
    let hz = horizon(&cfg, now, 0.5, 48.0, 2.0);
    let c = Cyl::from_cfg(&cfg, d, &Learned::default());
    let ready = dhw::ready_steps(&dhw::peak_times(d, None).0, &hz.times, tz());
    assert_eq!(ready.len(), 4, "06:30 and 18:30 twice");
    let leg = dhw::legionella_window(d, &hz.times, tz(), None).expect("Sunday is in the horizon");
    let mut used = vec![0.0; hz.steps()];
    let p = dhw::plan_cylinder(&c, 52.0, &hz, &ready, Some(leg), None, &mut used, cfg.max_power_kw);
    let lj: Vec<_> = p.jobs.iter().filter(|j| j.kind == JobKind::Legionella).collect();
    assert_eq!(lj.len(), 1);
    // The cheapest part of Sunday before 18:00 is the night tariff (until 07:00).
    assert!(lj[0].from >= leg.0 && lj[0].to <= leg.1, "{:?} within {leg:?}", lj[0]);
    assert!(hz.price[lj[0].from] < 0.2, "legionella in the night tariff: {:?} at {}", lj[0], hz.price[lj[0].from]);
    for j in p.jobs.iter().filter(|j| j.kind == JobKind::Peak) {
        let r = j.ready.unwrap();
        assert!(j.to <= r, "charged before its peak: {j:?}");
        // Morning peaks charge in the night tariff, not at full price just before.
        if hz.times[r].with_timezone(&tz()).format("%H:%M").to_string() == "06:30" {
            assert!(hz.price[j.from] < 0.2, "morning charge at night price: {j:?}");
        }
    }
    // Done four days ago: no cycle this week.
    assert!(dhw::legionella_window(d, &hz.times, tz(), Some(now - Duration::days(4))).is_none());
    assert!(dhw::legionella_window(d, &hz.times, tz(), Some(now - Duration::days(7))).is_some());
    // Below the minimum: top up at once.
    let mut used = vec![0.0; hz.steps()];
    let p = dhw::plan_cylinder(&c, 30.0, &hz, &ready, None, None, &mut used, cfg.max_power_kw);
    assert_eq!(p.jobs[0].kind, JobKind::TopUp);
    assert_eq!(p.jobs[0].from, 0);
}

#[test]
fn two_element_heaters_stagger_under_the_power_cap() {
    let mut cfg = sim::demo_house();
    cfg.max_power_kw = Some(4.0);
    let hz = horizon(&cfg, local(0, 12, 0), 0.5, 24.0, 2.0);
    let mut used = vec![0.0; hz.steps()];
    let mut plans = vec![];
    for d in &cfg.dhw {
        let c = Cyl::from_cfg(&cfg, d, &Learned::default());
        // Both cold: both need a top-up and a morning charge.
        let ready = dhw::ready_steps(&dhw::peak_times(d, None).0, &hz.times, tz());
        plans.push((c.clone(), dhw::plan_cylinder(&c, 45.0, &hz, &ready, None, None, &mut used, cfg.max_power_kw)));
    }
    for k in 0..hz.steps() {
        assert!(!(plans[0].1.slots[k] && plans[1].1.slots[k]), "both 2.4 kW elements on at step {k} under a 4 kW cap");
    }
    assert!(plans.iter().all(|(_, p)| p.slots.iter().any(|s| *s)), "both still charge");
    // The reservation reaches the space-heating horizon.
    let mut hz2 = hz.clone();
    let (cyls, ps): (Vec<_>, Vec<_>) = plans.into_iter().unzip();
    dhw::apply(&cyls, &ps, &mut hz2, cfg.sources.len());
    assert!(hz2.reserved_kw.iter().all(|kw| *kw <= 2.4 + 1e-9) && hz2.reserved_kw.iter().any(|kw| *kw > 2.0));
}

fn buffer_house(gas: bool) -> HouseConfig {
    let mut c = sim::demo_house();
    c.dhw.clear();
    if gas {
        let s = &mut c.sources[0];
        s.kind = SourceKind::GasBoiler;
        s.power_kw = 18.0;
        c.tariff = Tariff { kind: TariffKind::Flat, price: 0.3, gas_price: Some(0.12), ..Default::default() };
        // Every circuit on the buffer: the burner only charges the tank.
        c.buffer.as_mut().unwrap().circuits = c.circuits.iter().map(|x| x.id.clone()).collect();
    }
    c
}

#[test]
fn buffer_energy_model_and_empty_buffer() {
    let cfg = buffer_house(false);
    let house = House::from_config(&cfg, &Learned::default());
    let b = house.buffer.clone().unwrap();
    let mut st = house.initial_state(20.0);
    st.buffer_t = 40.0;
    let n = house.emitters.len();
    // Charge only: energy in = stored + standing loss; stops at max_c.
    let e0 = b.stored_kwh(st.buffer_t);
    let inp = Inputs { buffer_charge: true, ..Default::default() };
    let f = house.advance_with(&mut st, &vec![0.0; n], &inp, 0.0, &vec![0.0; house.zones.len()], 0.25);
    let loss = b.loss_per_h * (40.0 - 18.0) * b.kwh_per_c * 0.25;
    assert!((b.stored_kwh(st.buffer_t) - e0 - (f.buffer_kw * 0.25 - loss)).abs() < 1e-6);
    assert!(f.buffer_kw > 17.0 && f.source_kw[0] > 17.0, "{f:?}");
    for _ in 0..20 {
        house.advance_with(&mut st, &vec![0.0; n], &inp, 0.0, &vec![0.0; house.zones.len()], 0.25);
    }
    assert!(st.buffer_t <= b.max_c + 1e-6 && st.buffer_t > b.max_c - 1.0, "capped at max: {}", st.buffer_t);
    // Draw with the source off: the floor loop runs on stored heat, the tank cools.
    let floor: Vec<usize> = (0..n).filter(|i| house.on_buffer(*i)).collect();
    assert!(!floor.is_empty());
    let mut u = vec![0.0; n];
    floor.iter().for_each(|i| u[*i] = 1.0);
    let t0 = st.buffer_t;
    let f = house.advance_with(&mut st, &u, &Inputs::default(), 0.0, &vec![0.0; house.zones.len()], 0.25);
    assert!(f.source_kw[0] < 1e-9 && floor.iter().all(|i| f.emitter_kw[*i] > 0.0) && st.buffer_t < t0);
    // Empty buffer (at the useful minimum): the circuits get nothing, the source stays off.
    st.buffer_t = b.min_useful;
    let f = house.advance_with(&mut st, &u, &Inputs::default(), 0.0, &vec![0.0; house.zones.len()], 0.25);
    assert!(floor.iter().all(|i| f.emitter_kw[*i] < 1e-9), "no heat from an empty buffer: {:?}", f.emitter_kw);
    assert!(f.source_kw[0] < 1e-9);
}

#[test]
fn planner_charges_the_buffer_in_the_cheap_window() {
    // A 2000 L store between the boiler and every circuit holds most of a winter day: worth filling at night.
    let mut cfg = buffer_house(false);
    let all: Vec<String> = cfg.circuits.iter().map(|x| x.id.clone()).collect();
    let b = cfg.buffer.as_mut().unwrap();
    b.volume_l = 2000.0;
    b.circuits = all;
    let house = House::from_config(&cfg, &Learned::default());
    let mut st = house.initial_state(20.0);
    st.buffer_t = 45.0;
    let now = local(0, 20, 0);
    // Mild night (6 °C): the 18 kW boiler has headroom to store beyond the load.
    let hz = horizon(&cfg, now, 0.5, 24.0, 6.0);
    let vars = planner::decision_vars(&house);
    let p = planner::plan(&house, &st, &hz, None, tz(), now);
    let b = p.buffer.as_ref().expect("buffer series");
    let (cheap, dear): (Vec<usize>, Vec<usize>) = (0..hz.steps()).filter(|k| b.charging[*k]).partition(|k| hz.price[*k] < 0.2);
    // Average price of the energy put into the tank: plan vs a buffer thermostat.
    let avg = |r: &planner::RunOut| {
        let (e, c) = r.recs.iter().enumerate().fold((0.0, 0.0), |(e, c), (k, x)| (e + x.buffer_kw, c + x.buffer_kw * hz.price[k]));
        c / e.max(1e-9)
    };
    let planned = planner::run(&house, &st, &hz, &vars, &p.slots, Policy::Planned, 0, true);
    let base = planner::run(&house, &st, &hz, &vars, &p.slots, Policy::Baseline, 0, true);
    eprintln!(
        "buffer charging: {} cheap / {} full-price steps; stored-heat price {:.3} planned vs {:.3} thermostat",
        cheap.len(),
        dear.len(),
        avg(&planned),
        avg(&base)
    );
    assert!(cheap.len() >= 2 * dear.len(), "mostly cheap: {} cheap vs {} dear", cheap.len(), dear.len());
    assert!(avg(&planned) < avg(&base) - 0.03, "cheaper stored heat than a thermostat");
    assert!(p.cost <= p.baseline_cost, "{} vs {}", p.cost, p.baseline_cost);
    assert!(p.decisions.iter().any(|d| d.subject.contains("Buffer")), "explained");
}

#[test]
fn planner_runs_a_gas_boiler_in_few_long_burns() {
    let cfg = buffer_house(true);
    let house = House::from_config(&cfg, &Learned::default());
    let mut st = house.initial_state(20.0);
    st.buffer_t = 40.0;
    let now = local(0, 12, 0);
    let hz = horizon(&cfg, now, 0.25, 24.0, -2.0);
    let vars = planner::decision_vars(&house);
    let p = planner::plan(&house, &st, &hz, None, tz(), now);
    let base = planner::run(&house, &st, &hz, &vars, &p.slots, Policy::Baseline, 0, false);
    eprintln!("gas burner starts: planned {} vs thermostat buffer {}", p.starts, base.source_starts);
    assert!(p.starts <= 6, "few long burns over 24 h: {}", p.starts);
    assert!(p.starts <= base.source_starts.max(1), "no more starts than a buffer thermostat: {} vs {}", p.starts, base.source_starts);
    assert!(p.violation_min <= p.baseline_violation_min + 60.0, "comfort kept: {} vs {}", p.violation_min, p.baseline_violation_min);
}

#[test]
fn mixing_valve_converges() {
    // Number actuator: flow = return + pos·(top − return), one step per minute.
    let (top, ret, target) = (70.0, 28.0, 38.0);
    let mut pos: f64 = 0.0;
    for _ in 0..40 {
        let flow = ret + pos / 100.0 * (top - ret);
        pos = mix_number_step(pos, flow, target, 1.0);
    }
    let flow = ret + pos / 100.0 * (top - ret);
    assert!((flow - target).abs() < 0.6, "number valve settles: {flow:.2} at {pos:.0} %");
    // 3-point actuator: 120 s stroke, a pulse per minute.
    let mut pos: f64 = 1.0;
    for _ in 0..30 {
        let flow = ret + pos * (top - ret);
        if let Some((open, secs)) = mix_three_point(flow, target, top - flow + 5.0, 120.0) {
            pos = (pos + if open { secs } else { -secs } / 120.0).clamp(0.0, 1.0);
        }
    }
    let flow = ret + pos * (top - ret);
    assert!((flow - target).abs() < 1.0, "3-point valve settles: {flow:.2} at {:.0} %", pos * 100.0);
}

struct Rig {
    h: Arc<crate::core::Hub>,
    rt: Arc<Runtime>,
    _ctx: SetupCtx,
    _d: tempfile::TempDir,
}

fn rig() -> Rig {
    let (h, d) = hub();
    let rt = Runtime::new(h.clone());
    let mut ctx = SetupCtx::new(h.clone(), crate::integrations::helpers_ext::testutil::entry("heating", "heating", json!({})));
    super::services::register(&mut ctx, &rt);
    Rig { h, rt, _ctx: ctx, _d: d }
}

fn temp(h: &Arc<crate::core::Hub>, id: &str, v: f64) {
    virtual_entity(h, id, &format!("{v}"), json!({"unit_of_measurement": "°C", "device_class": "temperature"}));
}

fn is_on(h: &crate::core::Hub, id: &str) -> bool {
    h.states.get(id).is_some_and(|s| s.state == "on")
}

/// Gas boiler + radiator loop pump + a coil cylinder with priority.
async fn coil_house(h: &Arc<crate::core::Hub>) {
    virtual_entity(h, "switch.boiler", "off", json!({}));
    virtual_entity(h, "switch.rad_pump", "off", json!({}));
    virtual_entity(h, "switch.cyl_valve", "off", json!({}));
    virtual_entity(
        h,
        "climate.lr_trv",
        "heat",
        json!({"temperature": 20.0, "current_temperature": 17.0, "hvac_action": "heating", "hvac_modes": ["off", "heat"], "min_temp": 5, "max_temp": 30}),
    );
    temp(h, "sensor.lr", 17.0);
    temp(h, "sensor.out", 0.0);
    temp(h, "sensor.cyl", 30.0);
    let spec = json!({
        "template": "gas_boiler_radiators", "boiler": "switch.boiler", "radiator_actuator": "switch.rad_pump", "outdoor_sensor": "sensor.out",
        "tariff": {"kind": "flat", "price": 0.3, "gas_price": 0.12},
        "rooms": [{"name": "Living", "trvs": ["climate.lr_trv"], "sensors": [{"entity_id": "sensor.lr"}], "ideal": 21}],
    });
    call(h, "heating", "apply_template", spec).await.unwrap();
    let r = call(h, "heating", "set_dhw", json!({"dhw": {"name": "Cylinder", "temp_sensor": "sensor.cyl", "entity_id": "switch.cyl_valve", "volume_l": 150}}))
        .await
        .unwrap()
        .response;
    assert_eq!(r["config"]["dhw"][0]["source"], "boiler", "{}", r["config"]["dhw"]);
}

#[tokio::test]
async fn coil_priority_interlock_and_sensor_failsafe() {
    let Rig { h, rt, _ctx, _d } = rig();
    coil_house(&h).await;
    let now = Utc::now();
    rt.tick(now).await;
    // 30° < min 40°: top up with priority, the radiator loop waits, the boiler fires for the coil.
    assert!(is_on(&h, "switch.cyl_valve"), "coil charging");
    assert!(!is_on(&h, "switch.rad_pump"), "radiators held during the priority charge");
    assert!(is_on(&h, "switch.boiler"), "boiler on for the coil");
    let st = call(&h, "heating", "status", json!({})).await.unwrap().response;
    assert_eq!(st["dhw"][0]["state"], "charging", "{}", st["dhw"]);
    assert_eq!(st["dhw"][0]["reason"], "Below 40°: topping up");
    assert_eq!(st["dhw"][0]["i18n"], json!({"reason": "heating.dhw.top_up", "params": {"temp": 40.0}}));
    assert!(h.states.get("water_heater.cylinder").is_some(), "water_heater entity");
    // Charged: the coil stops (after its minimum on time) and the radiators get the boiler back.
    temp(&h, "sensor.cyl", 52.0);
    rt.tick(now + Duration::minutes(6)).await;
    assert!(!is_on(&h, "switch.cyl_valve"), "coil stops at target");
    assert!(is_on(&h, "switch.rad_pump"), "radiators resume");
    // Sensor lost: never charge blind.
    temp(&h, "sensor.cyl", 30.0);
    h.set_state("sensor.cyl", "unavailable", Default::default(), Default::default());
    rt.tick(now + Duration::minutes(12)).await;
    assert!(!is_on(&h, "switch.cyl_valve"), "no charge without the cylinder sensor");
    let st = call(&h, "heating", "status", json!({})).await.unwrap().response;
    assert_eq!(st["dhw"][0]["sensor_failed"], true);
    assert_eq!(st["dhw"][0]["reason"], "Cylinder sensor unavailable: not charging");
    assert_eq!(st["dhw"][0]["i18n"]["reason"], "heating.dhw.no_sensor");
}

#[tokio::test]
async fn element_heater_services_and_relay_failsafe() {
    let Rig { h, rt, _ctx, _d } = rig();
    coil_house(&h).await;
    virtual_entity(&h, "switch.wh", "on", json!({}));
    virtual_entity(&h, "sensor.wh_power", "0", json!({"unit_of_measurement": "W", "device_class": "power"}));
    let r = call(
        &h,
        "heating",
        "set_dhw",
        json!({"dhw": {"name": "Water heater", "volume_l": 80, "element": {"power_kw": 2.4, "entity_id": "switch.wh", "power_sensor": "sensor.wh_power"}}}),
    )
    .await
    .unwrap()
    .response;
    assert_eq!(r["config"]["dhw"].as_array().unwrap().len(), 2, "{}", r["config"]["dhw"]);
    assert!(r["config"]["dhw"][1]["source"].is_null(), "element: no boiler");
    let r = call(&h, "heating", "hot_water_now", json!({"id": "water_heater"})).await.unwrap().response;
    assert_eq!(r["charging"][0], "water_heater", "{r}");
    assert!(is_on(&h, "switch.wh"), "relay on for hot water now");
    let st = call(&h, "heating", "status", json!({})).await.unwrap().response;
    let wh = st["dhw"].as_array().unwrap().iter().find(|d| d["id"] == "water_heater").unwrap().clone();
    assert_eq!(wh["heat_source"], "element");
    assert_eq!(wh["estimated"], true, "no sensor: energy-model estimate");
    assert!(st["text"].as_str().is_none_or(|t| !t.is_empty()));
    // An unavailable relay is left alone (it restores ON by itself).
    h.set_state("switch.wh", "unavailable", Default::default(), Default::default());
    rt.tick(Utc::now() + Duration::minutes(1)).await;
    assert_eq!(h.states.get("switch.wh").unwrap().state, "unavailable");
    // water_heater entity: operation mode off turns the relay control off.
    h.set_state("switch.wh", "on", Default::default(), Default::default());
    call(&h, "water_heater", "set_operation_mode", json!({"entity_id": "water_heater.water_heater", "operation_mode": "off"})).await.unwrap();
    rt.tick(Utc::now() + Duration::minutes(10)).await;
    assert_eq!(h.states.get("water_heater.water_heater").unwrap().state, "off");
    assert!(!is_on(&h, "switch.wh"));
    let r = call(&h, "heating", "remove_dhw", json!({"id": "water_heater"})).await.unwrap().response;
    assert_eq!(r["config"]["dhw"].as_array().unwrap().len(), 1);
}

/// Planning time with the buffer + two cylinders vs the reference house (budget ≤ ~2×; measured ≈1.6× in a
/// debug build: the buffer replaces the floor-circuit variable, the cylinders are planned in O(steps²)).
#[test]
fn planning_time_with_tanks() {
    let time = |cfg: &HouseConfig| {
        let house = House::from_config(cfg, &Learned::default());
        let mut st = house.initial_state(20.0);
        st.buffer_t = 45.0;
        let now = local(0, 12, 0);
        let mut hz = horizon(cfg, now, 0.5, 24.0, 0.0);
        let t = std::time::Instant::now();
        let runs = 3;
        for _ in 0..runs {
            let cyls: Vec<Cyl> = cfg.dhw.iter().map(|d| Cyl::from_cfg(cfg, d, &Learned::default())).collect();
            let mut used = vec![0.0; hz.steps()];
            let plans: Vec<_> = cfg
                .dhw
                .iter()
                .zip(&cyls)
                .map(|(d, c)| {
                    dhw::plan_cylinder(c, 50.0, &hz, &dhw::ready_steps(&dhw::peak_times(d, None).0, &hz.times, tz()), None, None, &mut used, cfg.max_power_kw)
                })
                .collect();
            dhw::apply(&cyls, &plans, &mut hz, cfg.sources.len());
            std::hint::black_box(planner::plan(&house, &st, &hz, None, tz(), now));
        }
        t.elapsed().as_secs_f64() * 1000.0 / runs as f64
    };
    let reference = time(&sim::reference_house());
    let demo = time(&sim::demo_house());
    eprintln!(
        "planning time (24 h, 30-min steps, cold start): reference {reference:.1} ms, demo with buffer + 2 cylinders {demo:.1} ms ({:.2}×)",
        demo / reference
    );
    // Debug builds and shared CI runners are noisy: assert a loose bound, report the ratio.
    assert!(demo <= reference * 2.5 + 20.0, "{demo:.1} ms vs {reference:.1} ms");
}
