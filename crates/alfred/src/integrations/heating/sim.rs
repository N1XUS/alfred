//! Simulation: the reference house (demo), a winter week with a night tariff
//! and door events, and a closed-loop runner (truth model ↔ controller with
//! learning and the planner) used by tests, the `heating.simulate` service
//! and the demo physics.

use super::config::*;
use super::learn::{Learned, ParamError, ZoneSample};
use super::model::{House, DT_H};
use super::planner::{self, Horizon, Plan, Policy, ZoneLine};
use chrono::{DateTime, Duration, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use serde_json::json;

/// Entity ids of the demo reference house (rooms from sketches/house.json).
pub mod ids {
    pub const STAGES: [&str; 3] = ["switch.boiler_stage_1", "switch.boiler_stage_2", "switch.boiler_stage_3"];
    pub const FLOOR_VALVE: &str = "switch.floor_1_underfloor_valve";
    pub const LIVING_TRV1: &str = "climate.living_radiator_garden";
    pub const LIVING_TRV2: &str = "climate.living_radiator_sofa";
    pub const ENTRANCE_TRV: &str = "climate.entrance_radiator";
    pub const CORRIDOR_TRV: &str = "climate.corridor_radiator";
    pub const MASTER_TRV: &str = "climate.master_bedroom_radiator";
    pub const BED2_TRV: &str = "climate.bedroom_2_radiator";
    pub const BATH_SEC_TRV: &str = "climate.secondary_bathroom_radiator";
    pub const BED4_TRV: &str = "climate.bedroom_4_radiator";
    pub const LANDING_TRV: &str = "climate.landing_radiator";
    pub const BATH_TRV: &str = "climate.bathroom_radiator";
    pub const MAT: &str = "switch.bathroom_floor_mat";
    pub const MAT_POWER: &str = "sensor.bathroom_floor_mat_power";
    pub const LIVING_AIR: &str = "sensor.living_air_temperature";
    pub const LIVING_RAD_SENSOR: &str = "sensor.living_radiator_shelf_temperature";
    pub const LIVING_FLOOR: &str = "sensor.living_floor_temperature";
    pub const LIVING_WINDOW: &str = "binary_sensor.garden_doors";
    pub const ENTRANCE_AIR: &str = "sensor.entrance_temperature";
    pub const DOOR: &str = "binary_sensor.entrance_door";
    pub const CORRIDOR_AIR: &str = "sensor.corridor_temperature";
    pub const WC_AIR: &str = "sensor.wc_temperature";
    pub const UTILITY_AIR: &str = "sensor.boiler_room_temperature";
    pub const MASTER_AIR: &str = "sensor.master_bedroom_temperature";
    pub const BED2_AIR: &str = "sensor.bedroom_2_temperature";
    pub const BATH_SEC_AIR: &str = "sensor.secondary_bathroom_temperature";
    pub const BATH_SEC_FLOOR: &str = "sensor.secondary_bathroom_floor_temperature";
    pub const BATH_SEC_MAT: &str = "switch.secondary_bathroom_floor_mat";
    pub const BATH_SEC_MAT_POWER: &str = "sensor.secondary_bathroom_floor_mat_power";
    pub const BED4_AIR: &str = "sensor.bedroom_4_temperature";
    pub const LANDING_AIR: &str = "sensor.landing_temperature";
    pub const BATH_AIR: &str = "sensor.bathroom_air_temperature";
    pub const BATH_FLOOR: &str = "sensor.bathroom_floor_temperature";
    pub const OUTDOOR: &str = "sensor.outside_temperature";
    pub const HOUSE_POWER: &str = "sensor.house_power";
    // Demo extras (demo_house): two standalone electric water heaters on relays and a buffer tank on the underfloor loop.
    pub const DHW_60_RELAY: &str = "switch.water_heater_60l";
    pub const DHW_60_POWER: &str = "sensor.water_heater_60l_power";
    pub const DHW_80_RELAY: &str = "switch.water_heater_80l";
    pub const DHW_80_POWER: &str = "sensor.water_heater_80l_power";
    pub const BUFFER_TOP: &str = "sensor.buffer_top_temperature";
    pub const BUFFER_BOTTOM: &str = "sensor.buffer_bottom_temperature";
    pub const BUFFER_CHARGE: &str = "switch.buffer_charge_pump";
    pub const MIX_VALVE: &str = "number.floor_1_mixing_valve";
    pub const MIX_FLOW: &str = "sensor.floor_1_flow_temperature";
}

fn sensor(id: &str, role: SensorRole) -> SensorCfg {
    SensorCfg { entity_id: id.into(), role, ..Default::default() }
}

fn trv(id: &str, entity: &str) -> EmitterCfg {
    EmitterCfg { id: id.into(), name: "Radiator".into(), kind: EmitterKind::Trv, entity_id: Some(entity.into()), ..Default::default() }
}

fn slab(id: &str, kw: f64) -> EmitterCfg {
    EmitterCfg { id: id.into(), name: "Underfloor".into(), kind: EmitterKind::Underfloor, power_kw: Some(kw), ..Default::default() }
}

fn room(id: &str, name: &str, ideal: f64, sensors: Vec<SensorCfg>, emitters: Vec<EmitterCfg>) -> ZoneCfg {
    ZoneCfg { id: id.into(), name: name.into(), area_id: Some(id.into()), ideal, sensors, emitters, ..Default::default() }
}

/// Floor-1 zones on the underfloor loop.
pub const FLOOR1: [&str; 5] = ["living", "corridor", "entrance", "wc", "utility"];
/// Floor-2 zones (radiators + the two bathroom mats).
pub const FLOOR2: [&str; 6] = ["master", "bed2", "bath_sec", "bed4", "hall2", "bath2"];

/// The reference house (sketches/house.json):
/// 18 kW electric boiler (3×6 kW). Floor 1: water underfloor in every room
/// plus TRV radiators in Living + Kitchen, the Corridor and the Entrance
/// (front door, sub-zone of the corridor); WC and boiler room have floor
/// heating only, no mat on floor 1, and the garage is unheated. Floor 2: TRV
/// radiators in three bedrooms and the landing; the secondary bathroom has a
/// TRV + an assumed 0.75 kW mat (mornings and evenings), the small (assumed)
/// bathroom a TRV + 0.52 kW mat (06:00–07:30). Night tariff 0.15 (23–07),
/// otherwise 0.35 €/kWh.
pub fn reference_house() -> HouseConfig {
    let mut c = HouseConfig {
        template: Some("electric_boiler_ufh_radiators".into()),
        outdoor_sensor: Some(ids::OUTDOOR.into()),
        house_power_sensor: Some(ids::HOUSE_POWER.into()),
        max_power_kw: Some(18.0),
        tariff: Tariff {
            kind: TariffKind::Tou,
            price: 0.35,
            windows: vec![TouWindow { from: "23:00".into(), to: "07:00".into(), price: 0.15 }],
            ..Default::default()
        },
        sources: vec![SourceCfg {
            id: "boiler".into(),
            name: "Electric boiler".into(),
            kind: SourceKind::ElectricBoiler,
            control: Control::Stages,
            stage_entities: ids::STAGES.iter().map(|s| s.to_string()).collect(),
            stages: 3,
            power_kw: 18.0,
            ..Default::default()
        }],
        circuits: vec![
            CircuitCfg {
                id: "floor_1_underfloor".into(),
                name: "Floor 1 underfloor".into(),
                source: "boiler".into(),
                kind: CircuitKind::Underfloor,
                actuator: Some(ids::FLOOR_VALVE.into()),
                zones: FLOOR1.iter().map(|z| z.to_string()).collect(),
            },
            CircuitCfg {
                id: "radiators".into(),
                name: "Radiators".into(),
                source: "boiler".into(),
                kind: CircuitKind::Radiators,
                actuator: None,
                zones: ["living", "corridor", "entrance"].iter().chain(FLOOR2.iter()).map(|z| z.to_string()).collect(),
            },
        ],
        ..Default::default()
    };
    let air = |e: &str| sensor(e, SensorRole::AirHead);
    let mut living = room(
        "living",
        "Living + Kitchen",
        21.0,
        vec![air(ids::LIVING_AIR), sensor(ids::LIVING_RAD_SENSOR, SensorRole::NearRadiator), sensor(ids::LIVING_FLOOR, SensorRole::FloorSurface)],
        vec![slab("living_floor", 5.0), trv("living_trv_window", ids::LIVING_TRV1), trv("living_trv_sofa", ids::LIVING_TRV2)],
    );
    living.band_above = 2.5;
    living.windows = vec![ids::LIVING_WINDOW.into()];
    living.template = Some("home_all_day".into());
    let mut corridor =
        room("corridor", "Corridor", 20.0, vec![air(ids::CORRIDOR_AIR)], vec![slab("corridor_floor", 1.0), trv("corridor_trv", ids::CORRIDOR_TRV)]);
    corridor.parent = Some("living".into());
    corridor.band_above = 2.5;
    let mut entrance =
        room("entrance", "Entrance", 19.5, vec![air(ids::ENTRANCE_AIR)], vec![slab("entrance_floor", 1.0), trv("entrance_trv", ids::ENTRANCE_TRV)]);
    entrance.parent = Some("corridor".into());
    entrance.band_above = 2.5;
    entrance.doors = vec![ids::DOOR.into()];
    // WC: floor heating only (no radiator, no mat), kept a little cooler.
    let mut wc = room("wc", "WC", 19.0, vec![air(ids::WC_AIR)], vec![slab("wc_floor", 0.8)]);
    wc.band_above = 2.5;
    wc.band_below = 3.0;
    // WC (one outer wall, no window) between the corridor and the boiler room: exchanges heat with both (learned).
    wc.coupling = vec![Coupling { zone: "corridor".into(), ua: None }, Coupling { zone: "utility".into(), ua: None }];
    // Boiler room: floor heating only, kept cool (the boiler casing warms it).
    let mut utility = room("utility", "Boiler room", 16.0, vec![air(ids::UTILITY_AIR)], vec![slab("utility_floor", 0.6)]);
    utility.band_above = 4.0;
    utility.band_below = 4.0;
    let bedroom = |id: &str, name: &str, sensor_id: &str, trv_id: &str| {
        let mut z = room(id, name, 19.5, vec![air(sensor_id)], vec![trv(&format!("{id}_trv"), trv_id)]);
        z.template = Some("bedroom_night".into());
        z
    };
    let all_days = || crate::core::climate_schedule::DAYS.iter().map(|d| d.to_string()).collect::<Vec<_>>();
    let mat = |id: &str, entity: &str, power: &str, m2: f64| EmitterCfg {
        id: id.into(),
        name: "Floor mat".into(),
        kind: EmitterKind::ElectricMat,
        entity_id: Some(entity.into()),
        area_m2: Some(m2),
        power_sensor: Some(power.into()),
        ..Default::default()
    };
    // Secondary bathroom: radiator for the air + an (assumed) 5 m² mat for
    // morning and evening use; comfort mornings and evenings, no night setback.
    let mut bath_sec = room(
        "bath_sec",
        "Secondary bathroom",
        21.0,
        vec![air(ids::BATH_SEC_AIR), sensor(ids::BATH_SEC_FLOOR, SensorRole::FloorSurface)],
        vec![trv("bath_sec_trv", ids::BATH_SEC_TRV), mat("bath_sec_mat", ids::BATH_SEC_MAT, ids::BATH_SEC_MAT_POWER, 5.0)],
    );
    bath_sec.template = Some("bathroom".into());
    bath_sec.floor_blocks = vec![
        FloorBlock { days: all_days(), from: "06:00".into(), to: "08:00".into(), temperature: 26.0 },
        FloorBlock { days: all_days(), from: "19:00".into(), to: "21:30".into(), temperature: 26.0 },
    ];
    let mut bath = room(
        "bath2",
        "Bathroom",
        21.0,
        vec![air(ids::BATH_AIR), sensor(ids::BATH_FLOOR, SensorRole::FloorSurface)],
        vec![trv("bath2_trv", ids::BATH_TRV), mat("bath2_mat", ids::MAT, ids::MAT_POWER, 3.46)],
    );
    bath.floor_blocks = vec![FloorBlock { days: all_days(), from: "06:00".into(), to: "07:30".into(), temperature: 26.0 }];
    c.zones = vec![
        living,
        corridor,
        entrance,
        wc,
        utility,
        bedroom("master", "Master bedroom", ids::MASTER_AIR, ids::MASTER_TRV),
        bedroom("bed2", "Bedroom 2", ids::BED2_AIR, ids::BED2_TRV),
        bath_sec,
        bedroom("bed4", "Bedroom 4", ids::BED4_AIR, ids::BED4_TRV),
        room("hall2", "Landing", 19.5, vec![air(ids::LANDING_AIR)], vec![trv("hall2_trv", ids::LANDING_TRV)]),
        bath,
    ];
    c.normalize().expect("reference house is valid");
    c
}

/// The demo house: the reference house plus the user's two standalone
/// electric water heaters (60 L in the boiler room, 80 L by the secondary
/// bathroom; 2.4 kW elements on relays with power metering, no temperature
/// sensors, own thermostats at 60 °C) and a 300 L buffer tank between the
/// boiler and the floor-1 underfloor loop with a motorised mixing valve.
/// Kept separate from `reference_house` so the reference-week tests stay put.
pub fn demo_house() -> HouseConfig {
    let mut c = reference_house();
    let heater = |id: &str, name: &str, area: &str, litres: f64, relay: &str, power: &str| DhwCfg {
        id: id.into(),
        name: name.into(),
        area_id: Some(area.into()),
        element: Some(DhwElement { power_kw: 2.4, entity_id: relay.into(), power_sensor: Some(power.into()), thermostat_c: None }),
        volume_l: litres,
        ..Default::default()
    };
    c.dhw = vec![
        heater("water_heater_60l", "Water heater 60 L", "utility", 60.0, ids::DHW_60_RELAY, ids::DHW_60_POWER),
        heater("water_heater_80l", "Water heater 80 L", "bath_sec", 80.0, ids::DHW_80_RELAY, ids::DHW_80_POWER),
    ];
    c.buffer = Some(BufferCfg {
        area_id: Some("utility".into()),
        top_sensor: ids::BUFFER_TOP.into(),
        bottom_sensor: Some(ids::BUFFER_BOTTOM.into()),
        volume_l: 300.0,
        max_c: 75.0,
        source: "boiler".into(),
        circuits: vec!["floor_1_underfloor".into()],
        charge_entity: Some(ids::BUFFER_CHARGE.into()),
        mixing: Some(MixingValve { flow_sensor: ids::MIX_FLOW.into(), entity_id: Some(ids::MIX_VALVE.into()), ..Default::default() }),
        ..Default::default()
    });
    c.normalize().expect("demo house is valid");
    c
}

/// Element-heater thermostat of the demo truth (°C) and its switching hysteresis.
pub const DEMO_DHW_THERMOSTAT: f64 = 60.0;
pub const DEMO_DHW_HYSTERESIS: f64 = 6.0;

/// The demo house with the reference house's true physics.
pub fn demo_truth() -> HouseConfig {
    with_truth(demo_house())
}

/// The reference house with its TRUE physics as manual parameters (they
/// deliberately differ from the type defaults so learning has work to do).
pub fn reference_truth() -> HouseConfig {
    with_truth(reference_house())
}

fn with_truth(mut c: HouseConfig) -> HouseConfig {
    for z in &mut c.zones {
        let (loss, door) = match z.id.as_str() {
            "living" => (0.05, 0.0),
            "corridor" => (0.12, 0.0),
            "entrance" => (0.18, 4.0),
            "wc" => (0.05, 0.0),
            "utility" => (0.05, 0.0),
            "master" => (0.12, 0.0),
            "bed2" => (0.11, 0.0),
            "bath_sec" => (0.11, 0.0),
            "bed4" => (0.12, 0.0),
            "hall2" => (0.10, 0.0),
            _ => (0.14, 0.0),
        };
        z.loss = Some(loss);
        for c in &mut z.coupling {
            c.ua = Some(if c.zone == "corridor" { 0.15 } else { 0.05 });
        }
        z.door_loss = Some(door);
        for e in &mut z.emitters {
            let (g, up, down) = match (z.id.as_str(), e.kind) {
                ("living" | "utility" | "wc", EmitterKind::Underfloor) => (2.4, 240.0, 780.0),
                ("entrance", EmitterKind::Underfloor) | ("corridor", EmitterKind::Underfloor) => (1.6, 240.0, 780.0),
                (_, EmitterKind::Underfloor) => (1.4, 240.0, 780.0),
                ("living", _) => (2.0, 15.0, 25.0),
                ("entrance", _) | ("bath_sec", EmitterKind::Trv) => (4.5, 15.0, 25.0),
                ("master", _) | ("bed4", _) => (3.2, 12.0, 20.0),
                (_, EmitterKind::ElectricMat) => (0.9, 30.0, 40.0),
                _ => (3.5, 15.0, 25.0),
            };
            e.gain = Some(g);
            e.tau_up_min = Some(up);
            e.tau_down_min = Some(down);
        }
    }
    c
}

/// True bias of the living-room radiator-shelf sensor: `air + A + B·x`.
pub const RAD_SENSOR_A: f64 = 0.8;
pub const RAD_SENSOR_B: f64 = 4.0;

/// Winter-week outdoor temperature (°C) at hour `h` since the start.
pub fn winter_outdoor(h: f64) -> f64 {
    let base = [-2.0, 0.0, 3.0, 1.0, -4.0, -1.0, 2.0];
    let day = ((h / 24.0).floor() as usize) % base.len();
    let hod = h.rem_euclid(24.0);
    base[day] - 3.0 * (std::f64::consts::TAU * (hod - 3.0) / 24.0).cos() + 0.0
}

/// Scripted entrance-door openings (local minute of day, minutes open).
pub const DOOR_EVENTS: [(u32, u32); 4] = [(7 * 60 + 45, 3), (8 * 60 + 10, 2), (17 * 60 + 30, 4), (18 * 60 + 15, 2)];

/// Door-open fraction of a local interval `[m0, m1)` (minutes of day).
pub fn door_fraction(m0: f64, m1: f64) -> f64 {
    let mut open = 0.0;
    for (s, len) in DOOR_EVENTS {
        let (a, b) = (s as f64, (s + len) as f64);
        open += (b.min(m1) - a.max(m0)).max(0.0);
    }
    (open / (m1 - m0)).clamp(0.0, 1.0)
}

/// Comfort band of a zone at a local time (schedule ignored by the simulator:
/// the zone ideal all day, eco at night for the bedroom template).
pub fn sim_band(z: &ZoneCfg, minute: u32, weekday: usize, schedule: Option<&crate::core::climate_schedule::Schedule>) -> (f64, f64, f64, Option<f64>) {
    let ideal = schedule
        .and_then(|s| {
            let blocks = s.day(weekday);
            match blocks.iter().find(|b| (b.from as u32) <= minute && minute < b.to as u32) {
                Some(b) => b.temperature,
                None => s.default.as_ref().and_then(|d| d.temperature),
            }
        })
        .unwrap_or(z.ideal);
    // An eco period of the schedule (target at or below the zone eco) follows the eco blocks.
    let ideal = if !z.eco_blocks.is_empty() && ideal <= z.eco + 0.01 { z.eco_at(minute, weekday) } else { ideal };
    let floor = z.floor_blocks.iter().find(|b| {
        let (f, t) = (hhmm(&b.from).unwrap_or(0), hhmm(&b.to).unwrap_or(0));
        b.days.iter().any(|d| d == crate::core::climate_schedule::DAYS[weekday]) && minute >= f && minute < t
    });
    (ideal - z.band_below, ideal, ideal + if z.allow_precharge { z.band_above } else { 0.5 }, floor.map(|b| b.temperature))
}

#[derive(Debug, Clone, Serialize)]
pub struct SimZone {
    pub id: String,
    pub name: String,
    pub operative: Vec<f64>,
    pub air: Vec<f64>,
    pub floor: Vec<Option<f64>>,
    pub min: Vec<f64>,
    pub max: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimSource {
    pub id: String,
    pub power_kw: Vec<f64>,
}

/// Result of a closed-loop simulation (series at 30-min resolution).
#[derive(Debug, Clone, Serialize)]
pub struct SimReport {
    pub days: f64,
    pub step_min: f64,
    pub times: Vec<String>,
    pub outdoor: Vec<f64>,
    pub price: Vec<f64>,
    pub zones: Vec<SimZone>,
    pub sources: Vec<SimSource>,
    pub total_kw: Vec<f64>,
    pub cost: f64,
    pub baseline_cost: f64,
    pub energy_kwh: f64,
    pub baseline_energy_kwh: f64,
    pub violation_min: f64,
    pub baseline_violation_min: f64,
    pub param_error: Vec<ParamError>,
    #[serde(skip)]
    pub trace: Vec<TraceRow>,
    #[serde(skip)]
    pub baseline_trace: Vec<TraceRow>,
    #[serde(skip)]
    pub learned: Learned,
}

/// One 10-minute row of the detailed trace (tests).
#[derive(Debug, Clone, Default)]
pub struct TraceRow {
    pub t: DateTime<Utc>,
    pub local_minute: u32,
    pub price: f64,
    pub u: Vec<f64>,
    pub emitter_kw: Vec<f64>,
    pub source_kw: Vec<f64>,
    pub direct_kw: f64,
    pub op: Vec<f64>,
    pub air: Vec<f64>,
    pub floor: Vec<Option<f64>>,
    pub min: Vec<f64>,
    pub max: Vec<f64>,
    pub floor_target: Vec<Option<f64>>,
    pub door: Vec<f64>,
    pub door_hold: Vec<bool>,
    /// Inside a door transient (excluded from violations).
    pub transient: Vec<bool>,
}

pub struct SimOptions {
    pub start: DateTime<Utc>,
    pub days: f64,
    pub tz: Tz,
    pub learn: bool,
    pub replan_h: f64,
    pub plan_step_h: f64,
    pub horizon_h: f64,
    /// Initial learned state (e.g. what the hub learned so far).
    pub learned: Learned,
}

impl SimOptions {
    pub fn week(tz: Tz) -> Self {
        // Monday 2026-01-05 00:00 local.
        let start = tz.with_ymd_and_hms(2026, 1, 5, 0, 0, 0).single().map(|t| t.with_timezone(&Utc)).unwrap_or_else(Utc::now);
        Self { start, days: 7.0, tz, learn: true, replan_h: 1.0, plan_step_h: 1.0, horizon_h: 24.0, learned: Learned::default() }
    }
}

/// Build the planning horizon for a configuration at `now`.
/// Live override of one zone's line at step `k` (`zone, k, time, line`).
pub type ZoneOverride<'a> = dyn Fn(usize, usize, DateTime<Utc>, &mut ZoneLine) + 'a;

#[allow(clippy::too_many_arguments)]
pub fn horizon_for(
    cfg: &HouseConfig,
    learned: &Learned,
    tz: Tz,
    now: DateTime<Utc>,
    step_h: f64,
    horizon_h: f64,
    outdoor: &dyn Fn(DateTime<Utc>) -> f64,
    price: &[f64],
    schedules: &dyn Fn(&str) -> Option<crate::core::climate_schedule::Schedule>,
    overrides: &ZoneOverride,
) -> Horizon {
    let steps = (horizon_h / step_h).round().max(1.0) as usize;
    let step = Duration::seconds((step_h * 3600.0) as i64);
    let times: Vec<DateTime<Utc>> = (0..steps).map(|k| now + step * k as i32).collect();
    let mut zones = vec![];
    for (zi, z) in cfg.zones.iter().enumerate() {
        let sched = schedules(&z.id);
        let mut zl = ZoneLine { eco_when_expensive: z.eco_when_expensive, preheat_cheap_end: z.preheat_before_cheap_end, ..Default::default() };
        for (k, t) in times.iter().enumerate() {
            let l = t.with_timezone(&tz);
            let wd = chrono::Datelike::weekday(&l).num_days_from_monday() as usize;
            let (mn, id, mx, ft) = sim_band(z, l.hour() * 60 + l.minute(), wd, sched.as_ref());
            zl.min.push(mn);
            zl.ideal.push(id);
            zl.max.push(mx);
            zl.floor_target.push(ft);
            zl.door.push(learned.zone(&z.id).map(|x| x.door_expect(l.hour())).unwrap_or(0.0));
            zl.door_hold.push(false);
            zl.topup.push(false);
            zl.frost.push(false);
            overrides(zi, k, *t, &mut zl);
        }
        zones.push(zl);
    }
    Horizon {
        outdoor: times.iter().map(|t| outdoor(*t)).collect(),
        price: price.to_vec(),
        gas_price: cfg.tariff.gas_price.unwrap_or(cfg.tariff.price),
        frost_temp: cfg.frost_temp,
        step_h,
        times,
        zones,
        reserved_kw: vec![],
        source_busy: vec![],
    }
}

/// Minutes of TRV air top-up after a door hold-off.
pub const TOPUP_MIN: i64 = 30;

/// Closed loop: `truth` physics, controller with `cfg` (+learning) and the planner;
/// also runs the naive thermostat baseline on the same truth and weather.
pub fn run_closed_loop(cfg: &HouseConfig, truth_cfg: &HouseConfig, o: &SimOptions) -> SimReport {
    let truth = House::from_config(truth_cfg, &Learned::default());
    let n_steps = (o.days * 24.0 / DT_H).round() as usize;
    let step = Duration::seconds((DT_H * 3600.0) as i64);
    let tz = o.tz;
    let schedules = |zid: &str| -> Option<crate::core::climate_schedule::Schedule> {
        let z = cfg.zone(zid)?;
        let t = z.template.as_deref()?;
        crate::core::climate_schedule::Schedule::parse(&schedule_template(t, z.ideal, z.eco)?).ok()
    };
    let price_at = |t: DateTime<Utc>| -> f64 { super::tariff::forecast(&cfg.tariff, tz, t, 1.0, 1, None)[0] };
    let outdoor_at = |t: DateTime<Utc>| winter_outdoor((t - o.start).num_seconds() as f64 / 3600.0);
    let door_idx: Vec<Option<usize>> = cfg.zones.iter().map(|z| (!z.doors.is_empty()).then_some(0)).collect();
    let mut report_rows: [Vec<TraceRow>; 2] = [vec![], vec![]];
    let mut learned_out = o.learned.clone();
    let mut totals = [(0.0f64, 0.0f64, 0.0f64); 2];
    for (mode, policy) in [Policy::Planned, Policy::Baseline].into_iter().enumerate() {
        let mut truth_st = truth.initial_state(20.5);
        let mut learned = o.learned.clone();
        let mut ctl = House::from_config(cfg, &learned);
        let mut ctl_st = ctl.initial_state(20.5);
        let mut plan: Option<Plan> = None;
        let mut hz = Horizon::default();
        let mut last_plan = o.start - Duration::days(1);
        let mut door_closed_at: Option<DateTime<Utc>> = None;
        let mut rows = vec![];
        let (mut cost, mut kwh, mut viol) = (0.0, 0.0, 0.0);
        for n in 0..n_steps {
            let t = o.start + step * n as i32;
            let l = t.with_timezone(&tz);
            let minute = l.hour() * 60 + l.minute();
            let outdoor = outdoor_at(t);
            let price = price_at(t);
            let door_frac = door_fraction(minute as f64, minute as f64 + DT_H * 60.0);
            let doors: Vec<f64> = door_idx.iter().map(|d| if d.is_some() { door_frac } else { 0.0 }).collect();
            if door_frac > 0.0 {
                door_closed_at = Some(t + Duration::minutes((DT_H * 60.0 * door_frac).ceil() as i64));
            }
            let hold = door_frac > 0.0 || door_closed_at.is_some_and(|c| t < c + Duration::minutes(cfg.door_holdoff_min as i64));
            // Controller observes air (head height) and keeps its own emitter charge estimate.
            ctl_st.air = truth_st.air.clone();
            if policy == Policy::Planned && (t - last_plan).num_seconds() as f64 >= o.replan_h * 3600.0 - 1.0 {
                if o.learn {
                    ctl = House::from_config(cfg, &learned);
                }
                let k_n = (o.horizon_h / o.plan_step_h).round() as usize;
                let prices: Vec<f64> = (0..k_n).map(|k| price_at(t + Duration::seconds((k as f64 * o.plan_step_h * 3600.0) as i64))).collect();
                hz = horizon_for(cfg, &learned, tz, t, o.plan_step_h, o.horizon_h, &outdoor_at, &prices, &schedules, &|_, _, _, _| {});
                let warm = plan.as_ref().and_then(|p| planner::shift_slots(p, &hz));
                plan = Some(planner::plan(&ctl, &ctl_st, &hz, warm, tz, t));
                last_plan = t;
            }
            if policy == Policy::Baseline && (hz.times.is_empty() || t >= *hz.times.last().unwrap_or(&t)) {
                let prices: Vec<f64> = (0..48).map(|k| price_at(t + Duration::minutes(30 * k))).collect();
                hz = horizon_for(cfg, &learned, tz, t, 0.5, 24.0, &outdoor_at, &prices, &schedules, &|_, _, _, _| {});
            }
            let k = hz.times.iter().rposition(|x| *x <= t).unwrap_or(0);
            // Live overrides at the current step: door hold-off.
            for (zi, d) in door_idx.iter().enumerate() {
                if d.is_some() {
                    hz.zones[zi].door_hold[k] = hold;
                    hz.zones[zi].topup[k] = !hold && door_closed_at.is_some_and(|c| t < c + Duration::minutes(cfg.door_holdoff_min as i64 + TOPUP_MIN));
                }
            }
            let (vars, slots) = plan.as_ref().map(|p| (p.vars.clone(), p.slots.clone())).unwrap_or_default();
            let u = planner::request(&ctl, &mut ctl_st, &hz, k, &vars, &slots, policy);
            let air0 = truth_st.air.clone();
            let flow = truth.advance(&mut truth_st, &u, outdoor, &doors, DT_H);
            // Controller's own charge estimate follows the delivered inputs.
            let delivered: Vec<f64> = truth.emitters.iter().enumerate().map(|(i, e)| flow.emitter_kw[i] / e.power_kw.max(1e-6)).collect();
            let mut ctl_next = ctl_st.clone();
            ctl.advance(&mut ctl_next, &delivered, outdoor, &doors, DT_H);
            ctl_st.x = ctl_next.x;
            if o.learn && policy == Policy::Planned {
                for (zi, z) in cfg.zones.iter().enumerate() {
                    let ue: Vec<f64> = truth.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi).map(|(i, _)| delivered[i]).collect();
                    let coupling: f64 = truth.zones[zi].coupling.iter().map(|(nb, ua)| ua * (air0[*nb] - air0[zi])).sum();
                    learned.observe_zone(
                        cfg,
                        &z.id,
                        &ZoneSample { dt_h: DT_H, air0: air0[zi], air1: truth_st.air[zi], outdoor, door: doors[zi], u: ue, coupling, hour: Some(l.hour()) },
                    );
                }
                // Radiator-shelf sensor bias (living room) against the head-height sensor.
                if let (Some(zi), Some(ei)) = (cfg.zones.iter().position(|z| z.id == "living"), truth.emitters.iter().position(|e| e.id == "living_trv_window"))
                {
                    let reading = truth_st.air[zi] + RAD_SENSOR_A + RAD_SENSOR_B * truth_st.x[ei];
                    learned.observe_sensor(ids::LIVING_RAD_SENSOR, SensorRole::NearRadiator, reading, truth_st.air[zi], ctl_st.x[ei]);
                }
                if let Some(ei) = truth.emitters.iter().position(|e| e.id == "bath2_mat") {
                    if flow.emitter_kw[ei] > 0.0 {
                        learned.observe_power("bath2", "bath2_mat", truth.emitters[ei].power_kw);
                    }
                }
            }
            let input_kw: f64 = flow.source_kw.iter().sum::<f64>() + flow.direct_kw;
            cost += input_kw * DT_H * price;
            kwh += input_kw * DT_H;
            let mut row = TraceRow {
                t,
                local_minute: minute,
                price,
                u: u.clone(),
                emitter_kw: flow.emitter_kw.clone(),
                source_kw: flow.source_kw.clone(),
                direct_kw: flow.direct_kw,
                door: doors.clone(),
                ..Default::default()
            };
            #[expect(clippy::needless_range_loop, reason = "zi indexes several per-zone vectors in step")]
            for zi in 0..cfg.zones.len() {
                let op = truth.operative(&truth_st, zi);
                row.op.push(op);
                row.air.push(truth_st.air[zi]);
                row.floor.push(truth.floor_surface(&truth_st, zi));
                row.min.push(hz.zones[zi].min[k]);
                row.max.push(hz.zones[zi].max[k]);
                row.floor_target.push(hz.zones[zi].floor_target[k]);
                row.door_hold.push(hz.zones[zi].door_hold[k]);
                // Door transients (open + hold-off + 60 min recovery) are expected dips.
                let transient = door_idx[zi].is_some() && door_closed_at.is_some_and(|c| t < c + Duration::minutes(cfg.door_holdoff_min as i64 + 60));
                row.transient.push(transient);
                if op < hz.zones[zi].min[k] - 0.1 && !transient {
                    viol += DT_H * 60.0;
                }
            }
            rows.push(row);
        }
        totals[mode] = (cost, kwh, viol);
        report_rows[mode] = rows;
        if policy == Policy::Planned {
            learned_out = learned;
        }
    }
    // Series at 30-minute resolution.
    let every = (0.5 / DT_H).round() as usize;
    let rows = &report_rows[0];
    let pick = |f: &dyn Fn(&TraceRow) -> f64| -> Vec<f64> { rows.iter().step_by(every).map(|r| (f(r) * 100.0).round() / 100.0).collect() };
    let zones = cfg
        .zones
        .iter()
        .enumerate()
        .map(|(zi, z): (usize, &ZoneCfg)| SimZone {
            id: z.id.clone(),
            name: z.name.clone(),
            operative: pick(&|r| r.op[zi]),
            air: pick(&|r| r.air[zi]),
            floor: rows.iter().step_by(every).map(|r| r.floor[zi].map(|v| (v * 100.0).round() / 100.0)).collect(),
            min: pick(&|r| r.min[zi]),
            max: pick(&|r| r.max[zi]),
        })
        .collect();
    let param_error = if o.learn { param_errors(cfg, truth_cfg, &learned_out) } else { vec![] };
    SimReport {
        days: o.days,
        step_min: 30.0,
        times: rows.iter().step_by(every).map(|r| r.t.with_timezone(&tz).to_rfc3339()).collect(),
        outdoor: rows.iter().step_by(every).map(|r| (outdoor_at(r.t) * 10.0).round() / 10.0).collect(),
        price: pick(&|r| r.price),
        zones,
        sources: truth.sources.iter().enumerate().map(|(si, s)| SimSource { id: s.id.clone(), power_kw: pick(&|r| r.source_kw[si]) }).collect(),
        total_kw: pick(&|r| r.source_kw.iter().sum::<f64>() + r.direct_kw),
        cost: (totals[0].0 * 100.0).round() / 100.0,
        baseline_cost: (totals[1].0 * 100.0).round() / 100.0,
        energy_kwh: totals[0].1.round(),
        baseline_energy_kwh: totals[1].1.round(),
        violation_min: totals[0].2,
        baseline_violation_min: totals[1].2,
        param_error,
        trace: std::mem::take(&mut report_rows[0]),
        baseline_trace: std::mem::take(&mut report_rows[1]),
        learned: learned_out,
    }
}

/// Learned vs true parameters.
pub fn param_errors(cfg: &HouseConfig, truth: &HouseConfig, learned: &Learned) -> Vec<ParamError> {
    let mut out = vec![];
    let mut push = |subject: String, param: &str, t: f64, l: Option<f64>| {
        if let Some(l) = l {
            out.push(ParamError {
                subject,
                param: param.into(),
                true_value: t,
                learned: (l * 1000.0).round() / 1000.0,
                error_pct: ((l - t) / t * 100.0).round(),
            });
        }
    };
    for z in &truth.zones {
        if cfg.zone(&z.id).is_none() {
            continue;
        }
        let lz = learned.zone(&z.id);
        push(z.id.clone(), "loss", z.loss.unwrap_or(0.1), lz.and_then(|l| l.loss));
        for e in &z.emitters {
            let le = learned.emitter(&z.id, &e.id);
            push(format!("{}/{}", z.id, e.id), "gain", e.gain.unwrap_or(1.0), le.and_then(|l| l.gain));
            if e.kind == EmitterKind::Underfloor || e.kind == EmitterKind::ElectricMat {
                push(format!("{}/{}", z.id, e.id), "tau_down_min", e.tau_down_min.unwrap_or(1.0), le.and_then(|l| l.tau_down_min));
                push(format!("{}/{}", z.id, e.id), "tau_up_min", e.tau_up_min.unwrap_or(1.0), le.and_then(|l| l.tau_up_min));
            }
        }
    }
    if let Some(s) = learned.sensor(ids::LIVING_RAD_SENSOR) {
        out.push(ParamError {
            subject: ids::LIVING_RAD_SENSOR.into(),
            param: "offset".into(),
            true_value: RAD_SENSOR_A,
            learned: s.offset.unwrap_or(0.0),
            error_pct: ((s.offset.unwrap_or(0.0) - RAD_SENSOR_A) / RAD_SENSOR_A * 100.0).round(),
        });
        out.push(ParamError {
            subject: ids::LIVING_RAD_SENSOR.into(),
            param: "bias_gain".into(),
            true_value: RAD_SENSOR_B,
            learned: s.bias_gain.unwrap_or(0.0),
            error_pct: ((s.bias_gain.unwrap_or(0.0) - RAD_SENSOR_B) / RAD_SENSOR_B * 100.0).round(),
        });
    }
    out
}

/// JSON summary for tools.
pub fn summary(r: &SimReport) -> serde_json::Value {
    json!({
        "days": r.days, "cost": r.cost, "baseline_cost": r.baseline_cost,
        "saving_pct": if r.baseline_cost > 0.0 { ((1.0 - r.cost / r.baseline_cost) * 100.0).round() } else { 0.0 },
        "energy_kwh": r.energy_kwh, "baseline_energy_kwh": r.baseline_energy_kwh,
        "violation_min": r.violation_min, "baseline_violation_min": r.baseline_violation_min,
    })
}
