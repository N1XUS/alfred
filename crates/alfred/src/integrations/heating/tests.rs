use super::config::*;
use super::runtime::{self, Runtime};
use super::sim::{self, ids, SimOptions, SimReport};
use crate::integrations::helpers_ext::testutil::{attr, call, hub, virtual_entity};
use crate::integrations::SetupCtx;
use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};

fn tz() -> chrono_tz::Tz {
    "Europe/Amsterdam".parse().unwrap()
}

/// The reference winter week (shared by the assertions below; ~seconds in debug).
fn week() -> &'static SimReport {
    static R: OnceLock<SimReport> = OnceLock::new();
    R.get_or_init(|| sim::run_closed_loop(&sim::reference_house(), &sim::reference_truth(), &SimOptions::week(tz())))
}

const DAY: usize = 144; // 10-min steps per day

fn emitter_index(cfg: &HouseConfig, id: &str) -> usize {
    cfg.zones.iter().flat_map(|z| z.emitters.iter()).position(|e| e.id == id).unwrap()
}

fn zone_index(cfg: &HouseConfig, id: &str) -> usize {
    cfg.zones.iter().position(|z| z.id == id).unwrap()
}

#[test]
fn reference_week_costs_less_than_thermostats() {
    let r = week();
    eprintln!("{}", sim::summary(r));
    assert!(r.cost < r.baseline_cost * 0.97, "planner {} vs baseline {}", r.cost, r.baseline_cost);
}

#[test]
fn reference_week_charges_the_slab_at_night() {
    let r = week();
    let cfg = sim::reference_house();
    let slabs: Vec<usize> = sim::FLOOR1.iter().map(|z| emitter_index(&cfg, &format!("{z}_floor"))).collect();
    let (mut cheap, mut exp) = (0.0, 0.0);
    for row in &r.trace[DAY..] {
        let kw: f64 = slabs.iter().map(|i| row.emitter_kw[*i]).sum();
        if row.price < 0.2 {
            cheap += kw / 6.0
        } else {
            exp += kw / 6.0
        }
    }
    let (mut bc, mut be) = (0.0, 0.0);
    for row in &r.baseline_trace[DAY..] {
        let kw: f64 = slabs.iter().map(|i| row.emitter_kw[*i]).sum();
        if row.price < 0.2 {
            bc += kw / 6.0
        } else {
            be += kw / 6.0
        }
    }
    eprintln!("slab kWh planner cheap {cheap:.0} expensive {exp:.0}; baseline cheap {bc:.0} expensive {be:.0}");
    assert!(cheap > 100.0, "slab charged at night");
    assert!(exp < 0.1 * (cheap + exp), "floor-1 slab energy in expensive hours ~0: {exp:.0} of {:.0}", cheap + exp);
    assert!(exp < be * 0.25);
}

fn violations(r: &[sim::TraceRow], zi: usize, from_day: usize) -> f64 {
    r[from_day * DAY..].iter().filter(|row| row.op[zi] < row.min[zi] - 0.1 && !row.transient[zi]).count() as f64 * 10.0
}

#[test]
fn reference_week_keeps_rooms_in_band() {
    let r = week();
    let cfg = sim::reference_house();
    for z in &cfg.zones {
        let zi = zone_index(&cfg, &z.id);
        let v = violations(&r.trace, zi, 1);
        let b = violations(&r.baseline_trace, zi, 1);
        let lo = r.trace[DAY..].iter().map(|row| row.op[zi]).fold(f64::INFINITY, f64::min);
        eprintln!("{} violations planner {v} min, baseline {b} min (days 2-7), lowest {lo:.1}", z.id);
        // Floor 2 kept in band by its TRVs; floor 1 operative in band outside door transients.
        assert!(v <= 120.0, "{}: {v} min below band", z.id);
    }
}

#[test]
fn reference_week_door_holdoff_no_chasing_then_top_up() {
    let r = week();
    let cfg = sim::reference_house();
    let trv = emitter_index(&cfg, "entrance_trv");
    let hall = zone_index(&cfg, "entrance");
    let mut parked = 0;
    let mut held = 0;
    let mut topups = 0;
    for (n, row) in r.trace.iter().enumerate().skip(DAY) {
        if row.door_hold[hall] {
            held += 1;
            if row.u[trv] < 0.5 {
                parked += 1;
            }
            // After the hold ends: a short air top-up within 40 minutes.
            if r.trace.get(n + 1).is_some_and(|x| !x.door_hold[hall]) && r.trace[n + 1..(n + 5).min(r.trace.len())].iter().any(|x| x.u[trv] > 0.5) {
                topups += 1;
            }
        }
    }
    assert!(held > 0);
    assert_eq!(parked, held, "entrance TRV parked during every hold-off step");
    assert!(topups >= 6, "TRV top-ups after door events: {topups}");
}

#[test]
fn reference_week_mat_just_in_time_and_power_cap() {
    let r = week();
    let cfg = sim::reference_house();
    let mat = emitter_index(&cfg, "bath2_mat");
    let bath = zone_index(&cfg, "bath2");
    let mut just_in_time = 0;
    let mut on_at_6 = 0;
    for d in 1..7 {
        let day = &r.trace[d * DAY..(d + 1) * DAY];
        // Start of the mat run that covers 06:00.
        let at6 = day.iter().position(|row| row.local_minute == 360).unwrap();
        let floor_at_6 = day.iter().find(|row| row.local_minute >= 360 + 10).and_then(|row| row.floor[bath]).unwrap();
        assert!(floor_at_6 > 24.5, "day {d}: bathroom floor at 06:10 {floor_at_6:.1}");
        if day[at6].u[mat] < 0.5 {
            eprintln!("day {d}: mat off at 06:00");
            continue;
        }
        on_at_6 += 1;
        let start = (0..=at6).rev().take_while(|i| day[*i].u[mat] > 0.5).last().unwrap();
        let m = day[start].local_minute;
        eprintln!("day {d}: mat run starts {:02}:{:02}", m / 60, m % 60);
        if (240..=360).contains(&m) {
            just_in_time += 1;
        }
    }
    // Cold nights may use the mat as a cheap-hour room heater; otherwise it starts just in time.
    assert!(on_at_6 >= 5, "mat on at 06:00 on {on_at_6}/6 days");
    assert!(just_in_time >= 4, "mat just in time on {just_in_time}/6 days");
    let mut overlap = 0;
    for row in &r.trace {
        let total: f64 = row.source_kw.iter().sum::<f64>() + row.direct_kw;
        assert!(total <= 18.0 + 1e-6, "power cap: {total:.2} kW");
        if row.direct_kw > 0.0 && row.source_kw.iter().sum::<f64>() > 0.0 {
            overlap += 1;
        }
    }
    assert!(overlap > 0, "boiler and mat overlapped at some point");
}

#[test]
fn reference_week_secondary_bathroom_mat_mornings_and_evenings() {
    let r = week();
    let cfg = sim::reference_house();
    let zi = zone_index(&cfg, "bath_sec");
    let mut warm = 0;
    let mut checks = 0;
    for d in 1..7 {
        let day = &r.trace[d * DAY..(d + 1) * DAY];
        // Half an hour into each floor block (06:00, 19:00).
        for at in [6 * 60 + 30, 19 * 60 + 30] {
            let f = day.iter().find(|row| row.local_minute >= at).and_then(|row| row.floor[zi]).unwrap();
            eprintln!("day {d} {:02}:{:02} secondary bathroom floor {f:.1}", at / 60, at % 60);
            checks += 1;
            if f > 24.5 {
                warm += 1;
            }
        }
    }
    assert_eq!(warm, checks, "secondary bathroom floor warm at {warm}/{checks} block starts");
}

#[test]
fn reference_week_learns_parameters() {
    let r = week();
    for p in &r.param_error {
        eprintln!("{} {} true {} learned {} err {}%", p.subject, p.param, p.true_value, p.learned, p.error_pct);
    }
    let get = |s: &str, p: &str| r.param_error.iter().find(|x| x.subject == s && x.param == p).unwrap_or_else(|| panic!("{s} {p} not learned"));
    for z in sim::FLOOR1.iter().chain(sim::FLOOR2.iter()).copied() {
        assert!(get(z, "loss").error_pct.abs() <= 35.0, "{z} loss {:?}", get(z, "loss"));
    }
    assert!(get(ids::LIVING_RAD_SENSOR, "offset").error_pct.abs() <= 25.0);
    assert!(get(ids::LIVING_RAD_SENSOR, "bias_gain").error_pct.abs() <= 25.0);
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

#[test]
fn external_sensor_feed_per_brand() {
    use runtime::{feed_value, find_feed, FeedTarget};
    let sib = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let d = find_feed("climate.trv", &sib(&["climate.trv", "number.trv_external_measured_room_sensor", "number.trv_local_temperature_calibration"])).unwrap();
    assert_eq!(d, FeedTarget::Danfoss("number.trv_external_measured_room_sensor".into()));
    assert_eq!(feed_value(&d, 20.37, None, 0.0), Some(2037.0));
    let s = find_feed("climate.trv", &sib(&["number.trv_external_temperature_input"])).unwrap();
    assert_eq!(feed_value(&s, 20.37, None, 0.0), Some(20.4));
    assert!(matches!(find_feed("climate.trv", &sib(&["number.trv_external_temperature"])), Some(FeedTarget::External(_))));
    let c = find_feed("climate.trv", &sib(&["number.trv_local_temperature_calibration"])).unwrap();
    // TRV shows 23 with calibration +1 → raw 22; room 20 → calibration −2.
    assert_eq!(feed_value(&c, 20.0, Some(23.0), 1.0), Some(-2.0));
    assert_eq!(find_feed("climate.trv", &sib(&["sensor.trv_battery"])), None);
    // Compensation pushes the TRV target up when its own sensor reads warm.
    let mut i = 0.0;
    let sp = runtime::compensate(20.0, 19.0, Some(21.0), &mut i, 0.25);
    assert!(sp > 22.0 && sp <= 24.0, "{sp}");
}

#[test]
fn zone_air_roles_bias_and_min_guard() {
    let l = super::learn::Learned::default();
    let s = |id: &str, role: SensorRole, guard: bool| SensorCfg { entity_id: id.into(), role, min_guard: guard, ..Default::default() };
    // Near-radiator sensor is corrected for the radiator's charge.
    let a =
        runtime::zone_air(&[(s("a", SensorRole::AirHead, false), 20.0), (s("b", SensorRole::NearRadiator, false), 20.0 + 0.5 + 3.0 * 0.5)], &l, 0.5).unwrap();
    assert!((a - 20.0).abs() < 1e-9, "{a}");
    // A cold bedroom (min_guard) caps the estimate of a single relay zone.
    let a = runtime::zone_air(&[(s("lr", SensorRole::AirHead, false), 21.0), (s("bed", SensorRole::AirHead, true), 17.0)], &l, 0.0).unwrap();
    assert!((a - 17.5).abs() < 1e-9, "{a}");
}

#[tokio::test]
async fn weather_curve_and_admin_only_services() {
    let src = SourceCfg { control: Control::EmsEsp, flow_min: 30.0, flow_max: 70.0, ..Default::default() };
    assert_eq!(runtime::flow_temp(&src, 0.0, 21.0), 25.0 + 1.2 * 21.0);
    assert_eq!(runtime::flow_temp(&src, 20.0, 21.0), 30.0);
    let r = rig();
    let access = |s: &str| crate::auth::perm::service_access(&r.h, "heating", s);
    use crate::core::Access;
    assert_eq!((access("apply_template"), access("set_topology")), (Access::Admin, Access::Admin));
    assert_eq!((access("status"), access("boost")), (Access::Home, Access::Home));
}

// ---------------------------------------------------------------------------
// Runtime + tools against a hub
// ---------------------------------------------------------------------------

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

fn trv(h: &Arc<crate::core::Hub>, id: &str) {
    virtual_entity(h, id, "heat", json!({"temperature": 20.0, "current_temperature": 20.0, "hvac_modes": ["off", "heat"], "min_temp": 5, "max_temp": 30}));
}

fn sensor(h: &Arc<crate::core::Hub>, id: &str, v: f64) {
    virtual_entity(h, id, &format!("{v}"), json!({"unit_of_measurement": "°C", "device_class": "temperature"}));
}

fn reference_entities(h: &Arc<crate::core::Hub>) {
    for s in ids::STAGES {
        virtual_entity(h, s, "off", json!({}));
    }
    virtual_entity(h, ids::FLOOR_VALVE, "off", json!({}));
    virtual_entity(h, ids::MAT, "off", json!({}));
    virtual_entity(h, ids::BATH_SEC_MAT, "off", json!({}));
    for t in [
        ids::LIVING_TRV1,
        ids::LIVING_TRV2,
        ids::ENTRANCE_TRV,
        ids::CORRIDOR_TRV,
        ids::MASTER_TRV,
        ids::BED2_TRV,
        ids::BATH_SEC_TRV,
        ids::BED4_TRV,
        ids::LANDING_TRV,
        ids::BATH_TRV,
    ] {
        trv(h, t);
    }
    let air = [
        ids::CORRIDOR_AIR,
        ids::ENTRANCE_AIR,
        ids::WC_AIR,
        ids::UTILITY_AIR,
        ids::MASTER_AIR,
        ids::BED2_AIR,
        ids::BATH_SEC_AIR,
        ids::BED4_AIR,
        ids::LANDING_AIR,
        ids::BATH_AIR,
    ]
    .map(|s| (s, 19.5));
    for (s, v) in [
        (ids::LIVING_AIR, 20.5),
        (ids::LIVING_RAD_SENSOR, 21.5),
        (ids::LIVING_FLOOR, 23.0),
        (ids::BATH_FLOOR, 22.0),
        (ids::BATH_SEC_FLOOR, 22.0),
        (ids::OUTDOOR, -2.0),
    ]
    .into_iter()
    .chain(air)
    {
        sensor(h, s, v);
    }
    virtual_entity(h, ids::LIVING_WINDOW, "off", json!({"device_class": "window"}));
    virtual_entity(h, ids::DOOR, "off", json!({"device_class": "door"}));
    virtual_entity(h, ids::MAT_POWER, "0", json!({"unit_of_measurement": "W", "device_class": "power"}));
}

/// The AI-style sequence: describe → suggest → apply_template (reference
/// house from a template + mapping) → explain_plan shows night charging.
#[tokio::test]
async fn ai_flow_sets_up_reference_house() {
    let Rig { h, rt, _ctx, _d } = rig();
    let mut cfg = h.core_config();
    cfg.time_zone = "Europe/Amsterdam".into();
    h.set_core_config(cfg).unwrap();
    reference_entities(&h);
    let d = call(&h, "heating", "describe_house", json!({})).await.unwrap().response;
    assert_eq!(d["configured"], false);
    assert!(d["topology_templates"].as_array().unwrap().iter().any(|t| t["id"] == "electric_boiler_ufh_radiators"));
    let s = call(&h, "heating", "suggest_mapping", json!({})).await.unwrap().response;
    assert!(s["candidates"]["trv"].as_array().unwrap().len() >= 6, "{s}");
    assert!(s["candidates"]["window"].as_array().unwrap().iter().any(|w| w["entity_id"] == ids::LIVING_WINDOW));
    let room = |name: &str, extra: Value| {
        let mut v = json!({"name": name});
        super::services::merge(&mut v, &extra);
        v
    };
    let spec = json!({
        "template": "electric_boiler_ufh_radiators",
        "boiler_stages": ids::STAGES, "boiler_kw": 18, "control": "stages",
        "floor_actuator": ids::FLOOR_VALVE, "outdoor_sensor": ids::OUTDOOR, "max_power_kw": 18,
        "tariff": {"kind": "tou", "price": 0.35, "windows": [{"from": "23:00", "to": "07:00", "price": 0.15}]},
        "rooms": [
            room("Living + Kitchen", json!({"area_id": "living", "underfloor": true, "trvs": [ids::LIVING_TRV1, ids::LIVING_TRV2], "sensors": [{"entity_id": ids::LIVING_AIR, "role": "air_head"}, {"entity_id": ids::LIVING_RAD_SENSOR, "role": "near_radiator"}, {"entity_id": ids::LIVING_FLOOR, "role": "floor_surface"}], "windows": [ids::LIVING_WINDOW], "ideal": 21})),
            room("Corridor", json!({"area_id": "corridor", "parent": "Living + Kitchen", "underfloor": true, "trvs": [ids::CORRIDOR_TRV], "sensors": [{"entity_id": ids::CORRIDOR_AIR}], "ideal": 20})),
            room("Entrance", json!({"area_id": "entrance", "parent": "Corridor", "underfloor": true, "trvs": [ids::ENTRANCE_TRV], "sensors": [{"entity_id": ids::ENTRANCE_AIR}], "doors": [ids::DOOR], "ideal": 19.5})),
            room("WC", json!({"area_id": "wc", "underfloor": true, "sensors": [{"entity_id": ids::WC_AIR}], "ideal": 20})),
            room("Boiler room", json!({"area_id": "utility", "underfloor": true, "sensors": [{"entity_id": ids::UTILITY_AIR}], "ideal": 17})),
            room("Master bedroom", json!({"area_id": "master", "trvs": [ids::MASTER_TRV], "sensors": [{"entity_id": ids::MASTER_AIR}], "ideal": 19.5, "template": "bedroom_night"})),
            room("Bedroom 2", json!({"area_id": "bed2", "trvs": [ids::BED2_TRV], "sensors": [{"entity_id": ids::BED2_AIR}], "template": "bedroom_night"})),
            room("Secondary bathroom", json!({"area_id": "bath_sec", "trvs": [ids::BATH_SEC_TRV], "mat": ids::BATH_SEC_MAT, "mat_area_m2": 5, "sensors": [{"entity_id": ids::BATH_SEC_AIR}, {"entity_id": ids::BATH_SEC_FLOOR, "role": "floor_surface"}], "template": "bathroom", "floor_blocks": [{"from": "06:00", "to": "08:00", "temperature": 26}, {"from": "19:00", "to": "21:30", "temperature": 26}]})),
            room("Bedroom 4", json!({"area_id": "bed4", "trvs": [ids::BED4_TRV], "sensors": [{"entity_id": ids::BED4_AIR}], "template": "bedroom_night"})),
            room("Landing", json!({"area_id": "hall2", "trvs": [ids::LANDING_TRV], "sensors": [{"entity_id": ids::LANDING_AIR}]})),
            room("Bathroom", json!({"area_id": "bath2", "trvs": [ids::BATH_TRV], "mat": ids::MAT, "mat_area_m2": 3.46, "sensors": [{"entity_id": ids::BATH_AIR}, {"entity_id": ids::BATH_FLOOR, "role": "floor_surface"}], "floor_blocks": [{"from": "06:00", "to": "07:30", "temperature": 26}]})),
        ],
    });
    // Non-admin users cannot configure (REST/AI gate); the hub call itself is the admin path.
    let r = call(&h, "heating", "apply_template", spec).await.unwrap().response;
    assert_eq!(r["configured"], true, "{r}");
    assert_eq!(rt.config().zones.len(), 11);
    assert!(r["text"].as_str().unwrap().contains("Entrance (part of corridor)"), "{}", r["text"]);
    assert!(h.states.get("climate.heating_living_kitchen").is_some());
    let p = call(&h, "heating", "explain_plan", json!({"hours": 24})).await.unwrap().response;
    let text = p["text"].as_str().unwrap();
    eprintln!("{text}");
    let decisions = p["decisions"].as_array().unwrap();
    let night_floor = decisions.iter().any(|d| {
        let sub = d["subject"].as_str().unwrap_or("").to_lowercase();
        let from = chrono::DateTime::parse_from_rfc3339(d["from"].as_str().unwrap()).unwrap().with_timezone(&tz());
        sub.contains("underfloor")
            && (chrono::Timelike::hour(&from) >= 23 || chrono::Timelike::hour(&from) < 7)
            && d["text"].as_str().unwrap_or("").contains("cheap")
    });
    assert!(night_floor, "explain_plan shows night slab charging:\n{text}");
    let st = call(&h, "heating", "status", json!({})).await.unwrap().response;
    assert_eq!(st["zones"].as_array().unwrap().len(), 11);
    assert!(st["plan"]["baseline_cost"].as_f64().unwrap() >= st["plan"]["cost"].as_f64().unwrap());
    let live = rt.live_view();
    assert_eq!(live["zones"].as_array().unwrap().len(), 11);
}

async fn simple_house(h: &Arc<crate::core::Hub>, rt: &Arc<Runtime>) {
    virtual_entity(h, "switch.boiler", "off", json!({}));
    trv(h, "climate.lr_trv");
    trv(h, "climate.hall_trv");
    sensor(h, "sensor.lr", 20.0);
    sensor(h, "sensor.hall", 19.0);
    sensor(h, "sensor.out", 0.0);
    virtual_entity(h, "binary_sensor.lr_window", "off", json!({"device_class": "window"}));
    virtual_entity(h, "binary_sensor.door", "off", json!({"device_class": "door"}));
    let spec = json!({
        "template": "gas_boiler_radiators", "boiler": "switch.boiler", "outdoor_sensor": "sensor.out",
        "tariff": {"kind": "flat", "price": 0.3, "gas_price": 0.12},
        "rooms": [
            {"name": "Living", "trvs": ["climate.lr_trv"], "sensors": [{"entity_id": "sensor.lr"}], "windows": ["binary_sensor.lr_window"], "ideal": 21},
            {"name": "Hall", "trvs": ["climate.hall_trv"], "sensors": [{"entity_id": "sensor.hall"}], "doors": ["binary_sensor.door"], "ideal": 19},
        ],
    });
    call(h, "heating", "apply_template", spec).await.unwrap();
    let mut c = rt.config();
    for z in &mut c.zones {
        z.window_delay_s = 0.0;
    }
    rt.set_config(c).unwrap();
}

fn target(h: &crate::core::Hub, id: &str) -> f64 {
    attr(h, id, "temperature").as_f64().unwrap()
}

#[tokio::test]
async fn runtime_window_door_frost_and_boiler() {
    let Rig { h, rt, _ctx, _d } = rig();
    // Room schedules are at eco early in the morning: put the hub in a zone where
    // it is about midday now (state timestamps stay real, so the clock can't move).
    let mut cfg = h.core_config();
    let offset = (12 - chrono::Timelike::hour(&Utc::now()) as i32 + 36) % 24 - 12;
    cfg.time_zone = if offset == 0 {
        "Etc/UTC".into()
    } else if offset > 0 {
        format!("Etc/GMT-{offset}")
    } else {
        format!("Etc/GMT+{}", -offset)
    };
    assert!(cfg.time_zone.parse::<chrono_tz::Tz>().is_ok(), "{}", cfg.time_zone);
    h.set_core_config(cfg).unwrap();
    simple_house(&h, &rt).await;
    let t0 = Utc::now();
    rt.tick(t0).await;
    // Living room is cold (20 < 21): TRV gets a comfort setpoint, the boiler follows TRV demand.
    assert!(target(&h, "climate.lr_trv") >= 20.0, "{}", target(&h, "climate.lr_trv"));
    let mut a = h.states.get("climate.lr_trv").unwrap().attributes;
    a.insert("hvac_action".into(), json!("heating"));
    h.set_state("climate.lr_trv", "heat", a, Default::default());
    rt.tick(t0 + Duration::minutes(1)).await;
    assert_eq!(h.states.get("switch.boiler").unwrap().state, "on");
    // Minimum on-time: demand gone after 1 min keeps the boiler on.
    let mut a = h.states.get("climate.lr_trv").unwrap().attributes;
    a.insert("hvac_action".into(), json!("idle"));
    h.set_state("climate.lr_trv", "heat", a, Default::default());
    rt.tick(t0 + Duration::minutes(2)).await;
    assert_eq!(h.states.get("switch.boiler").unwrap().state, "on", "min on-time");
    rt.tick(t0 + Duration::minutes(8)).await;
    assert_eq!(h.states.get("switch.boiler").unwrap().state, "off");
    // Window opens: frost setpoint and zone state "window".
    h.set_state("binary_sensor.lr_window", "on", Default::default(), Default::default());
    rt.tick(t0 + Duration::minutes(9)).await;
    assert_eq!(target(&h, "climate.lr_trv"), 7.0);
    let st = rt.status();
    assert_eq!(st["zones"][0]["state"], "window");
    // English field unchanged; the UI gets the key + params.
    assert_eq!(st["zones"][0]["reason"], "Paused: window contact open");
    assert_eq!(st["zones"][0]["i18n"]["reason"], "heating.zone.window");
    assert_eq!(st["zones"][0]["i18n"]["params"]["why"], "contact");
    assert_eq!(st["zones"][0]["status_lines"].as_array().unwrap().len(), st["zones"][0]["status_i18n"].as_array().unwrap().len());
    assert_eq!(st["zones"][0]["status_i18n"][0]["text"], "heating.zone.learning");
    assert!(st["i18n"]["headline"].as_str().is_some_and(|k| k.starts_with("heating.")), "{}", st["i18n"]);
    assert_eq!(attr(&h, "climate.heating_living", "window_open"), true);
    h.set_state("binary_sensor.lr_window", "off", Default::default(), Default::default());
    rt.tick(t0 + Duration::minutes(10)).await;
    assert!(target(&h, "climate.lr_trv") > 15.0);
    // Door: hall TRV parked while open and during the hold-off, then back.
    h.set_state("binary_sensor.door", "on", Default::default(), Default::default());
    rt.tick(t0 + Duration::minutes(11)).await;
    assert_eq!(target(&h, "climate.hall_trv"), 7.0);
    h.set_state("binary_sensor.door", "off", Default::default(), Default::default());
    rt.tick(t0 + Duration::minutes(12)).await;
    assert_eq!(target(&h, "climate.hall_trv"), 7.0, "hold-off after closing");
    // Sensor failure → frost protection only.
    h.set_state("sensor.hall", "unavailable", Default::default(), Default::default());
    rt.tick(t0 + Duration::minutes(30)).await;
    // Falls back to the TRV's own reading first.
    assert!(rt.status()["zones"][1]["air"].as_f64().is_some());
    h.set_state("climate.hall_trv", "unavailable", Default::default(), Default::default());
    rt.tick(t0 + Duration::minutes(31)).await;
    assert!(rt.status()["zones"][1]["reason"].as_str().unwrap().contains("frost"), "{}", rt.status()["zones"][1]);
    let z = &rt.status()["zones"][1];
    assert_eq!(z["reason"], "Sensors unavailable — frost protection at 7°");
    assert_eq!(z["i18n"], json!({"reason": "heating.zone.sensors_failed", "params": {"temp": 7.0}}));
}

#[tokio::test]
async fn runtime_modes_boost_and_climate_entity() {
    let Rig { h, rt, _ctx, _d } = rig();
    simple_house(&h, &rt).await;
    rt.tick(Utc::now()).await;
    let normal = target(&h, "climate.lr_trv");
    call(&h, "heating", "boost", json!({"zone": "Living", "minutes": 30})).await.unwrap();
    assert!(target(&h, "climate.lr_trv") > normal, "boost raises the TRV target");
    assert_eq!(attr(&h, "climate.heating_living", "preset_mode"), "boost");
    call(&h, "heating", "cancel_boost", json!({})).await.unwrap();
    call(&h, "heating", "set_mode", json!({"mode": "away"})).await.unwrap();
    assert!(target(&h, "climate.lr_trv") <= 17.5, "away = eco: {}", target(&h, "climate.lr_trv"));
    assert_eq!(rt.status()["zones"][0]["state"], "away");
    call(&h, "heating", "set_mode", json!({"mode": "home"})).await.unwrap();
    // The zone climate entity takes set_temperature as an override.
    call(&h, "climate", "set_temperature", json!({"entity_id": "climate.heating_living", "temperature": 23})).await.unwrap();
    assert_eq!(attr(&h, "climate.heating_living", "temperature"), 23.0);
    // …and says when the override ends.
    let st = h.states.get("climate.heating_living").unwrap();
    assert_eq!(st.attributes["override_temperature"], json!(23.0));
    assert!(st.attributes["override_until"].as_str().is_some(), "{:?}", st.attributes);
    assert!(st.attributes["override_until_local"].as_str().is_some_and(|s| s.len() == 9), "{:?}", st.attributes["override_until_local"]);
    assert!(st.attributes["schedule_temperature"].as_f64().is_some());
    // Knob turned on the TRV by hand is adopted until the next schedule change.
    let now = Utc::now() + Duration::minutes(5);
    let mut a = h.states.get("climate.hall_trv").unwrap().attributes;
    a.insert("temperature".into(), json!(24.0));
    h.set_state("climate.hall_trv", "heat", a, Default::default());
    rt.tick(now).await;
    assert_eq!(attr(&h, "climate.heating_hall", "temperature"), 24.0);
    // Felt calibration shifts the reported temperature.
    let before = rt.status()["zones"][0]["operative"].as_f64().unwrap();
    call(&h, "heating", "calibrate_felt", json!({"zone": "living", "felt": before - 1.0})).await.unwrap();
    let after = rt.status()["zones"][0]["operative"].as_f64().unwrap();
    assert!((after - (before - 1.0)).abs() < 0.15, "{before} → {after}");
    // Errors are written for the AI.
    let e = call(&h, "heating", "update_zone", json!({"zone": "kitchen", "changes": {}})).await.unwrap_err().to_string();
    assert!(e.contains("one of: living, hall"), "{e}");
}

#[tokio::test]
async fn ems_esp_source_writes_flow_and_switch() {
    let Rig { h, rt, _ctx, _d } = rig();
    // EMS-ESP MQTT-discovery style entities (Buderus).
    virtual_entity(&h, "switch.boiler_heatingactivated", "off", json!({}));
    virtual_entity(&h, "number.boiler_selflowtemp", "40", json!({"min": 0, "max": 90}));
    virtual_entity(&h, "sensor.boiler_curburnpow", "0", json!({"unit_of_measurement": "%"}));
    virtual_entity(&h, "sensor.boiler_outdoortemp", "-5", json!({"unit_of_measurement": "°C", "device_class": "temperature"}));
    trv(&h, "climate.lr_trv");
    sensor(&h, "sensor.lr", 19.0);
    let s = call(&h, "heating", "suggest_mapping", json!({})).await.unwrap().response;
    assert!(s["candidates"]["flow_temperature"].as_array().unwrap().iter().any(|x| x["entity_id"] == "number.boiler_selflowtemp"), "{s}");
    let spec = json!({"template": "gas_boiler_radiators", "control": "ems_esp", "boiler": "switch.boiler_heatingactivated", "flow_entity": "number.boiler_selflowtemp", "modulation_entity": "sensor.boiler_curburnpow", "boiler_kw": 24, "outdoor_sensor": "sensor.boiler_outdoortemp",
        "rooms": [{"name": "Living", "trvs": ["climate.lr_trv"], "sensors": [{"entity_id": "sensor.lr"}]}]});
    call(&h, "heating", "apply_template", spec).await.unwrap();
    assert_eq!(rt.config().sources[0].control, Control::EmsEsp);
    let mut a = h.states.get("climate.lr_trv").unwrap().attributes;
    a.insert("hvac_action".into(), json!("heating"));
    h.set_state("climate.lr_trv", "heat", a, Default::default());
    h.set_state("sensor.boiler_curburnpow", "50", Default::default(), Default::default());
    rt.tick(Utc::now()).await;
    assert_eq!(h.states.get("switch.boiler_heatingactivated").unwrap().state, "on");
    let flow = h.states.get("number.boiler_selflowtemp").unwrap().as_f64().unwrap();
    assert!(flow > 45.0 && flow <= 70.0, "weather-curve flow {flow}");
    let st = rt.status();
    assert!(st["sources"][0]["power_w"].as_f64().unwrap() > 10_000.0, "modulation × nominal: {}", st["sources"][0]);
}

#[test]
fn templates_build_valid_configs() {
    for t in TOPOLOGY_TEMPLATES {
        let electric = matches!(t.id, "direct_electric" | "electric_mats");
        let room = RoomSpec {
            name: "Room".into(),
            trvs: if electric { vec![] } else { vec!["climate.t".into()] },
            heaters: vec!["switch.h".into()],
            mat: (t.id == "electric_mats").then(|| "switch.m".into()),
            ..Default::default()
        };
        let spec = TemplateSpec { template: t.id.into(), boiler: (!electric).then(|| "switch.b".into()), rooms: vec![room], ..Default::default() };
        let buffer = || BufferCfg { top_sensor: "sensor.buffer_top".into(), ..Default::default() };
        let spec = if t.id == "gas_boiler_buffer_ufh_dhw" {
            let coil = DhwCfg { name: "Cylinder".into(), temp_sensor: Some("sensor.cyl".into()), entity_id: Some("switch.cyl".into()), ..Default::default() };
            TemplateSpec { buffer: Some(buffer()), dhw: vec![coil], ..spec }
        } else {
            spec
        };
        let c = build_from_template(&spec, &HouseConfig::default()).unwrap_or_else(|e| panic!("{}: {e}", t.id));
        assert!(c.is_configured(), "{}", t.id);
        // An electric water heater (element on a relay) fits any template.
        let heater = DhwCfg {
            name: "Water heater".into(),
            element: Some(DhwElement { entity_id: "switch.wh".into(), ..Default::default() }),
            volume_l: 80.0,
            ..Default::default()
        };
        let mut with = spec.clone();
        with.dhw.push(heater);
        let c = build_from_template(&with, &HouseConfig::default()).unwrap_or_else(|e| panic!("{} + electric_dhw: {e}", t.id));
        assert!(c.dhw.iter().any(|d| d.element.is_some() && d.source.is_none()), "{}", t.id);
    }
    assert!(build_from_template(
        &TemplateSpec {
            template: "gas_boiler_buffer_ufh_dhw".into(),
            boiler: Some("switch.b".into()),
            rooms: vec![RoomSpec { name: "R".into(), underfloor: true, ..Default::default() }],
            ..Default::default()
        },
        &HouseConfig::default()
    )
    .unwrap_err()
    .to_string()
    .contains("needs buffer"));
    assert!(build_from_template(&TemplateSpec { template: "nope".into(), ..Default::default() }, &HouseConfig::default())
        .unwrap_err()
        .to_string()
        .contains("one of"));
}

#[test]
fn eco_blocks_by_time_of_day() {
    let blk = |from: &str, to: &str, t: f64| FloorBlock {
        days: crate::core::climate_schedule::DAYS.iter().map(|d| d.to_string()).collect(),
        from: from.into(),
        to: to.into(),
        temperature: t,
    };
    let mut z = ZoneCfg { eco: 17.0, eco_blocks: vec![blk("09:00", "17:00", 20.0), blk("22:00", "07:00", 23.0)], ..Default::default() };
    assert_eq!(z.eco_at(12 * 60, 2), 20.0, "noon");
    assert_eq!(z.eco_at(23 * 60, 2), 23.0, "late evening");
    assert_eq!(z.eco_at(3 * 60, 2), 23.0, "after midnight");
    assert_eq!(z.eco_at(8 * 60, 2), 17.0, "outside blocks");
    // Weekday-only night block: Saturday 03:00 still belongs to Friday night, Sunday 03:00 does not.
    z.eco_blocks = vec![FloorBlock { days: ["mon", "tue", "wed", "thu", "fri"].iter().map(|d| d.to_string()).collect(), ..blk("22:00", "07:00", 23.0) }];
    assert_eq!(z.eco_at(3 * 60, 5), 23.0);
    assert_eq!(z.eco_at(3 * 60, 6), 17.0);

    // A schedule eco period follows the eco blocks; comfort periods do not.
    z.eco_blocks = vec![blk("09:00", "17:00", 20.0)];
    let s =
        crate::core::climate_schedule::Schedule::parse(&json!({"default": {"temperature": 17}, "mon": [{"from": "06:00", "to": "09:00", "temperature": 21}]}))
            .unwrap();
    assert_eq!(sim::sim_band(&z, 12 * 60, 0, Some(&s)).1, 20.0);
    assert_eq!(sim::sim_band(&z, 7 * 60, 0, Some(&s)).1, 21.0);
    assert_eq!(sim::sim_band(&z, 20 * 60, 0, Some(&s)).1, 17.0);

    // Validation names the problem.
    let mut c =
        HouseConfig { zones: vec![ZoneCfg { id: "a".into(), eco_blocks: vec![blk("09:00", "09:00", 20.0)], ..Default::default() }], ..Default::default() };
    assert!(c.normalize().unwrap_err().to_string().contains("eco block"));
    c.zones[0].eco_blocks = vec![blk("22:00", "07:00", 40.0)];
    assert!(c.normalize().unwrap_err().to_string().contains("5–30"));
}

#[test]
fn wall_heating_type_defaults_and_circuit() {
    let t = type_defaults(EmitterKind::WallHeating);
    assert_eq!(t.kind, EmitterKind::WallHeating);
    assert_eq!(t.label, "Water wall heating");
    assert!(!t.direct && !t.thermostatic && t.surf_rise == 0.0 && t.felt_bonus > 0.0);
    // Physically between a radiator and a slab.
    let (rad, ufh) = (type_defaults(EmitterKind::Radiator), type_defaults(EmitterKind::Underfloor));
    assert!(rad.tau_up_min < t.tau_up_min && t.tau_up_min < ufh.tau_up_min);
    assert!(rad.tau_down_min < t.tau_down_min && t.tau_down_min < ufh.tau_down_min);
    // Every kind has exactly one row.
    for k in TYPES.iter().map(|t| t.kind) {
        assert_eq!(TYPES.iter().filter(|x| x.kind == k).count(), 1, "{k:?}");
    }
    assert_eq!(serde_json::to_value(EmitterKind::WallHeating).unwrap(), json!("wall_heating"));
    // Low-temperature circuit first, radiators as the fallback.
    let zone = ZoneCfg { id: "liv".into(), ..serde_json::from_value(json!({})).unwrap() };
    let e = EmitterCfg { id: "w".into(), kind: EmitterKind::WallHeating, ..Default::default() };
    let mut cfg: HouseConfig = serde_json::from_value(json!({})).unwrap();
    cfg.circuits.push(CircuitCfg { id: "rads".into(), kind: CircuitKind::Radiators, ..Default::default() });
    assert_eq!(cfg.emitter_circuit(&zone, &e).as_deref(), Some("rads"));
    cfg.circuits.push(CircuitCfg { id: "ufh".into(), kind: CircuitKind::Underfloor, ..Default::default() });
    assert_eq!(cfg.emitter_circuit(&zone, &e).as_deref(), Some("ufh"));
}

/// All valves of one heated floor open and close together, also when one of them is unavailable.
#[tokio::test]
async fn heated_floor_drives_every_valve() {
    let Rig { h, rt, _ctx, _d } = rig();
    virtual_entity(&h, "switch.boiler", "off", json!({}));
    let valves = ["switch.loop_1", "switch.loop_2", "switch.loop_3"];
    for v in valves {
        virtual_entity(&h, v, "off", json!({}));
    }
    sensor(&h, "sensor.lr", 15.0);
    sensor(&h, "sensor.out", 0.0);
    let spec = json!({
        "template": "electric_boiler_ufh_radiators", "boiler": "switch.boiler", "outdoor_sensor": "sensor.out", "tariff": {"kind": "flat", "price": 0.3},
        "rooms": [{"name": "Living", "floor_valves": valves, "sensors": [{"entity_id": "sensor.lr"}], "ideal": 21}],
    });
    call(&h, "heating", "apply_template", spec).await.unwrap();
    let cfg = rt.config();
    let e = &cfg.zones[0].emitters[0];
    assert_eq!((e.kind, e.entities().collect::<Vec<_>>()), (EmitterKind::Underfloor, valves.to_vec()));
    assert!(valves.iter().all(|v| cfg.referenced_entities().contains(*v)));
    let state = |id: &str| h.states.get(id).unwrap().state;
    // Far too cold: every loop opens. One valve is offline.
    h.set_state("switch.loop_1", "unavailable", Default::default(), Default::default());
    let t0 = Utc::now();
    rt.tick(t0).await;
    assert_eq!((state("switch.loop_2"), state("switch.loop_3")), ("on".into(), "on".into()));
    assert!(rt.commanded_heat().0.iter().filter(|x| x.starts_with("switch.loop_")).count() >= 2);
    let z = &rt.status()["zones"][0];
    assert!(z["status_i18n"].to_string().contains("valves_missing"), "{z}");
    assert_eq!(z["emitters"][0]["extra_valves"], json!(["switch.loop_2", "switch.loop_3"]));
    // Heating off: all close.
    rt.release_heat().await;
    assert!(valves[1..].iter().all(|v| state(v) == "off"));
    // Only water floors and walls have several valves.
    let mut c = rt.config();
    c.zones[0].emitters[0].kind = EmitterKind::Trv;
    assert!(rt.set_config(c).is_err());
}

/// "Take control": built-in behaviours become plain automations and the built-ins
/// turn off; disabled toggles are honoured; pause/resume primitives work.
#[tokio::test]
async fn take_control_converts_behaviours_and_disables_builtins() {
    let Rig { h, rt, _ctx, _d } = rig();
    reference_entities(&h);
    virtual_entity(&h, "person.ann", "home", json!({}));
    let spec = json!({
        "template": "electric_boiler_ufh_radiators",
        "boiler_stages": ids::STAGES, "boiler_kw": 18, "control": "stages",
        "floor_actuator": ids::FLOOR_VALVE, "outdoor_sensor": ids::OUTDOOR, "max_power_kw": 18,
        "rooms": [
            {"name": "Living", "area_id": "living", "trvs": [ids::LIVING_TRV1], "sensors": [{"entity_id": ids::LIVING_AIR, "role": "air_head"}], "windows": [ids::LIVING_WINDOW], "ideal": 21},
            {"name": "Landing", "area_id": "hall2", "trvs": [ids::LANDING_TRV], "sensors": [{"entity_id": ids::LANDING_AIR}]},
        ],
    });
    let r = call(&h, "heating", "apply_template", spec).await.unwrap().response;
    assert_eq!(r["configured"], true, "{r}");
    call(&h, "heating", "set_settings", json!({"settings": {"presence": ["person.ann"], "auto_away": true}})).await.unwrap();
    let engine = crate::automation::Engine::new(h.clone());

    let list = super::services::automations(&rt);
    let conv: Vec<&str> = list.iter().filter(|a| a["convertible"] == true).map(|a| a["id"].as_str().unwrap()).collect();
    assert_eq!(conv, ["auto_away", "window_detection", "valve_exercise"]);
    assert!(super::services::take_control_plan(&rt, "house_planner").is_err());

    // Preview lists what is lost and saves nothing.
    let p = super::services::take_control_plan(&rt, "window_detection").unwrap();
    assert_eq!(p["automations"].as_array().unwrap().len(), 1, "one per zone with contacts");
    assert!(p["lost"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().contains("Landing")), "{p}");
    assert!(engine.list().is_empty());

    for id in ["auto_away", "window_detection", "valve_exercise"] {
        let r = super::services::take_control(&rt, &engine, id).unwrap();
        assert!(!r["automations"].as_array().unwrap().is_empty(), "{id}: {r}");
    }
    let names: Vec<String> = engine.list().iter().map(|a| a.alias.clone()).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    for a in engine.list() {
        crate::automation::model::validate(&engine.resolve(&a).unwrap()).unwrap();
    }
    let disabled: Vec<String> =
        super::services::automations(&rt).iter().filter(|a| a["enabled"] == false).map(|a| a["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(disabled, ["auto_away", "window_detection", "valve_exercise"]);

    // Built-in window detection is off: an open contact no longer pauses the room…
    let living = rt.config().zones.iter().find(|z| z.name == "Living").unwrap().id.clone();
    let window_open = |rt: &Runtime| rt.status()["zones"].as_array().unwrap().iter().find(|z| z["id"] == living.as_str()).unwrap()["window_open"] == true;
    virtual_entity(&h, ids::LIVING_WINDOW, "on", json!({"device_class": "window"}));
    // (Contacts count after their delay: the first tick notes the opening, the next one acts.)
    rt.tick(Utc::now() + Duration::minutes(5)).await;
    rt.tick(Utc::now() + Duration::minutes(6)).await;
    assert!(!window_open(&rt), "disabled built-in must not pause");
    // …the automation's primitive does.
    call(&h, "heating", "pause_zone", json!({"zone": living})).await.unwrap();
    assert!(window_open(&rt));
    call(&h, "heating", "resume_zone", json!({"zone": living})).await.unwrap();
    assert!(!window_open(&rt));
}

#[test]
fn each_decision_says_what_it_saved_and_never_more_than_the_plan() {
    use super::learn::Learned;
    use super::model::House;
    use super::planner;
    use chrono::TimeZone;
    let cfg = sim::reference_house();
    let tz = tz();
    // Monday evening: the night tariff is ahead, so the slabs heat early.
    let now = tz.with_ymd_and_hms(2026, 1, 5, 20, 0, 0).single().unwrap().with_timezone(&Utc);
    let prices: Vec<f64> = (0..24).map(|k| super::tariff::forecast(&cfg.tariff, tz, now + Duration::hours(k), 1.0, 1, None)[0]).collect();
    let schedules = |zid: &str| -> Option<crate::core::climate_schedule::Schedule> {
        let z = cfg.zone(zid)?;
        crate::core::climate_schedule::Schedule::parse(&super::config::schedule_template(z.template.as_deref()?, z.ideal, z.eco)?).ok()
    };
    let hz = sim::horizon_for(
        &cfg,
        &Learned::default(),
        tz,
        now,
        1.0,
        24.0,
        &|t| sim::winter_outdoor((t - now).num_seconds() as f64 / 3600.0),
        &prices,
        &schedules,
        &|_, _, _, _| {},
    );
    let h = House::from_config(&cfg, &Learned::default());
    let p = planner::plan(&h, &h.initial_state(20.5), &hz, None, tz, now);
    let claimed: f64 = p.decisions.iter().map(|d| d.saved).sum();
    eprintln!("plan {:.2} baseline {:.2} kWh {:.0}/{:.0}", p.cost, p.baseline_cost, p.energy_kwh, p.baseline_energy_kwh);
    for d in &p.decisions {
        eprintln!("{:>6.3} {}", d.saved, d.text);
        assert!(d.saved >= 0.0);
    }
    assert!(claimed > 0.05, "the plan's heat-ahead blocks claim a saving: {claimed:.3}");
    assert!(claimed <= (p.baseline_cost - p.cost).max(0.0) + 0.01, "claimed {claimed:.3} vs plan saving {:.3}", p.baseline_cost - p.cost);
    for s in &cfg.sources {
        assert!(p.decisions.iter().filter(|d| d.subject == s.name).all(|d| d.saved == 0.0), "run-time summaries claim nothing");
    }
    // Every why-text is translatable: key + params, times as RFC 3339; the English text keeps house-local "HH:MM".
    for d in &p.decisions {
        let key = d.i18n["text"].as_str().unwrap_or_default();
        assert!(key.starts_with("heating.decision."), "{d:?}");
        if let Some(from) = d.i18n["params"]["from"].as_str() {
            let t = chrono::DateTime::parse_from_rfc3339(from).expect("RFC 3339 time param");
            assert!(d.text.contains(&t.with_timezone(&tz).format("%H:%M").to_string()), "{}", d.text);
        }
    }
    let slab = p.decisions.iter().find(|d| d.i18n["text"] == "heating.decision.slab").expect("a slab charge");
    assert!(slab.text.contains("charging the slab so"), "{}", slab.text);
    assert_eq!(slab.i18n["params"]["why"], "cheap");
    assert_eq!(slab.i18n["params"]["subject"], json!(slab.subject));
    // The headline is one of the decisions, with its message.
    let lead = p.decisions.iter().find(|d| d.text == p.headline).expect("headline from a decision");
    assert_eq!(p.i18n["headline"], lead.i18n["text"]);
    assert_eq!(p.i18n["params"], lead.i18n["params"]);
}

#[test]
fn started_decisions_become_heating_moves() {
    use super::planner::Decision;
    let t0 = Utc::now();
    let iso = |m: i64| (t0 + Duration::minutes(m)).to_rfc3339();
    let d = |from: i64, to: i64, subject: &str, saved: f64| Decision {
        from: iso(from),
        to: iso(to),
        subject: subject.into(),
        text: format!("{subject} on"),
        i18n: serde_json::Value::Null,
        saved,
    };
    let plan = [d(-10, 120, "Floor", 0.2), d(-10, 600, "Heat pump", 0.0), d(30, 90, "Mat", 0.1), d(0, 30, "Mat", 0.0)];
    let moves = runtime::started_moves(&plan, &["Heat pump".to_string()], "€", t0);
    // Started only, no source summary; a block without a saving has no amount.
    assert_eq!(moves.iter().map(|m| (m.subject.as_str(), m.saved_in("€"))).collect::<Vec<_>>(), vec![("Floor", 0.2), ("Mat", 0.0)]);
    assert!(moves.iter().all(|m| m.domain == "heating"));
    assert!(moves[1].saved.is_empty());
    assert!(moves[0].i18n.is_none(), "no decision keys: English only");
    let mut keyed = d(-10, 120, "Floor", 0.2);
    keyed.i18n = serde_json::json!({ "text": "heating.k", "params": { "a": 1 } });
    let m = runtime::started_moves(&[keyed], &[], "€", t0);
    assert_eq!(m[0].i18n, Some(serde_json::json!({ "key": "heating.k", "params": { "a": 1 } })));
}

#[test]
fn resend_when_device_disagrees_rate_limited() {
    use super::runtime::{should_resend, RESEND_MISMATCH_S};
    // Device agrees: dedupe until force_after.
    assert!(!should_resend(30, 600, Some(true)));
    assert!(!should_resend(300, 600, None));
    assert!(should_resend(600, 600, Some(true)));
    // Device lost the command (power blip): repeat, but not more than once a minute.
    assert!(!should_resend(RESEND_MISMATCH_S - 1, 600, Some(false)));
    assert!(should_resend(RESEND_MISMATCH_S, 600, Some(false)));
    assert!(should_resend(RESEND_MISMATCH_S, 3600, Some(false)));
}

#[test]
fn sanitize_bounds_timings() {
    let mut c = HouseConfig { boost_minutes: 1e18, away_delay_min: f64::INFINITY, burn_watchdog_h: -3.0, ..Default::default() };
    c.sources.push(SourceCfg { min_on_min: 1e30, flow_min: 60.0, flow_max: 30.0, ..Default::default() });
    c.sanitize();
    assert_eq!(c.boost_minutes, 7.0 * 24.0 * 60.0);
    assert_eq!(c.away_delay_min, 0.0);
    assert_eq!(c.burn_watchdog_h, 0.0);
    assert_eq!(c.sources[0].min_on_min, 7.0 * 24.0 * 60.0);
    assert_eq!((c.sources[0].flow_min, c.sources[0].flow_max), (30.0, 60.0));
    // No panic in the flow curve with formerly inverted limits.
    let _ = runtime::flow_temp(&c.sources[0], 0.0, 21.0);
}

#[tokio::test]
async fn shutdown_switches_off_boiler_heating_turned_on() {
    let Rig { h, rt, _ctx, _d } = rig();
    let mut cfg = h.core_config();
    let offset = (12 - chrono::Timelike::hour(&Utc::now()) as i32 + 36) % 24 - 12;
    cfg.time_zone = if offset == 0 {
        "Etc/UTC".into()
    } else if offset > 0 {
        format!("Etc/GMT-{offset}")
    } else {
        format!("Etc/GMT+{}", -offset)
    };
    h.set_core_config(cfg).unwrap();
    simple_house(&h, &rt).await;
    let t0 = Utc::now();
    rt.tick(t0).await;
    let mut a = h.states.get("climate.lr_trv").unwrap().attributes;
    a.insert("hvac_action".into(), json!("heating"));
    h.set_state("climate.lr_trv", "heat", a, Default::default());
    rt.tick(t0 + Duration::minutes(1)).await;
    assert_eq!(h.states.get("switch.boiler").unwrap().state, "on");
    assert_eq!(rt.commanded_heat().0, vec!["switch.boiler".to_owned()]);
    rt.release_heat().await;
    assert_eq!(h.states.get("switch.boiler").unwrap().state, "off");
    // TRVs (climate) are left to regulate on their own.
    assert_eq!(h.states.get("climate.lr_trv").unwrap().state, "heat");
    assert!(rt.commanded_heat().0.is_empty());
}
