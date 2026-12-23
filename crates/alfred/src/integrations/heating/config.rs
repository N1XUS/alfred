//! House heating topology and settings (persisted in kv storage as
//! `heating/config`, edited through the `heating.*` configuration services).
//!
//! Topology: heat **sources** (boilers, heat pumps) → **circuits** (underfloor
//! loop with its pump / zone valve, radiator loop) → **zones** (rooms, floors,
//! sub-zones) which hold **emitters** (TRVs, plain radiators, underfloor, or
//! direct electric emitters: mats, IR panels, convectors) and **sensors**.
//! Every numeric physical parameter is optional: `None` = learned (type
//! default until learned).

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KnobPolicy {
    /// A setpoint changed on the device becomes the zone target until the next schedule change.
    #[default]
    NextBlock,
    /// Re-send the planned setpoint.
    Revert,
    /// Leave it alone (the device keeps it until the next planned change).
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TariffKind {
    #[default]
    Flat,
    /// Time-of-use windows (`windows`), `price` outside them.
    Tou,
    /// A price sensor (state = current price; forecast from attributes
    /// `forecast` / `prices` / `raw_today` + `raw_tomorrow`).
    Sensor,
    /// A `select` (e.g. utility_meter tariff) whose option maps to a price.
    Select,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TouWindow {
    pub from: String,
    pub to: String,
    pub price: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tariff {
    pub kind: TariffKind,
    /// Flat price / price outside TOU windows (per kWh of input energy).
    pub price: f64,
    pub windows: Vec<TouWindow>,
    pub entity_id: Option<String>,
    pub select_prices: BTreeMap<String, f64>,
    /// Gas price per kWh (gas sources); falls back to `price`.
    pub gas_price: Option<f64>,
    pub unit: String,
}

impl Default for Tariff {
    fn default() -> Self {
        Self { kind: TariffKind::Flat, price: 0.30, windows: vec![], entity_id: None, select_prices: BTreeMap::new(), gas_price: None, unit: "€/kWh".into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    ElectricBoiler,
    GasBoiler,
    HeatPump,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    /// On/off relay (call-for-heat contact, Shelly 1 …).
    #[default]
    Relay,
    /// Multi-stage: one switch per stage (`stage_entities`) or a level select/number (`stage_select`).
    Stages,
    /// OpenTherm gateway: on/off + flow setpoint number.
    Opentherm,
    /// EMS-ESP (Buderus/Bosch/Junkers/Nefit EMS bus): heating-active switch + flow setpoint number.
    EmsEsp,
    /// A climate entity (smart thermostat / heat pump).
    Climate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    /// Flow °C per °C below 20 °C outdoor.
    pub slope: f64,
    /// Flow at 20 °C outdoor.
    pub offset: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceCfg {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub control: Control,
    pub entity_id: Option<String>,
    pub stage_entities: Vec<String>,
    pub stage_select: Option<String>,
    pub stages: u32,
    /// Nominal heat output (kW).
    pub power_kw: f64,
    pub efficiency: Option<f64>,
    pub cop: Option<f64>,
    pub flow_entity: Option<String>,
    pub flow_min: f64,
    pub flow_max: f64,
    pub weather_curve: Option<Curve>,
    pub burner_entity: Option<String>,
    pub modulation_entity: Option<String>,
    pub power_sensor: Option<String>,
    pub min_on_min: f64,
    pub min_off_min: f64,
    pub pump: Option<String>,
    pub overrun_min: f64,
}

impl Default for SourceCfg {
    fn default() -> Self {
        Self {
            id: "boiler".into(),
            name: "Boiler".into(),
            kind: SourceKind::ElectricBoiler,
            control: Control::Relay,
            entity_id: None,
            stage_entities: vec![],
            stage_select: None,
            stages: 1,
            power_kw: 18.0,
            efficiency: None,
            cop: None,
            flow_entity: None,
            flow_min: 30.0,
            flow_max: 70.0,
            weather_curve: None,
            burner_entity: None,
            modulation_entity: None,
            power_sensor: None,
            min_on_min: 5.0,
            min_off_min: 5.0,
            pump: None,
            overrun_min: 3.0,
        }
    }
}

impl SourceCfg {
    /// Input energy per heat energy: 1/efficiency (1/COP for heat pumps).
    pub fn input_factor(&self) -> f64 {
        let e = match self.kind {
            SourceKind::HeatPump => self.cop.unwrap_or(3.5),
            SourceKind::GasBoiler => self.efficiency.unwrap_or(0.9),
            SourceKind::ElectricBoiler => self.efficiency.unwrap_or(1.0),
        };
        1.0 / e.clamp(0.1, 8.0)
    }
    pub fn n_stages(&self) -> u32 {
        if self.control == Control::Stages {
            self.stages.max(self.stage_entities.len() as u32).max(1)
        } else {
            1
        }
    }
    /// Default weather-compensation curve (flow temperature for OpenTherm / EMS).
    pub fn curve(&self) -> Curve {
        self.weather_curve.clone().unwrap_or(Curve { slope: 1.2, offset: 25.0 })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CircuitKind {
    Underfloor,
    #[default]
    Radiators,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CircuitCfg {
    pub id: String,
    pub name: String,
    pub source: String,
    pub kind: CircuitKind,
    /// Pump or zone-valve switch of the loop (`None`: always open).
    pub actuator: Option<String>,
    pub zones: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SensorRole {
    FloorSurface,
    AirLow,
    #[default]
    AirHead,
    NearRadiator,
    Ceiling,
}

impl SensorRole {
    pub fn default_weight(self) -> f64 {
        match self {
            SensorRole::AirHead => 1.0,
            SensorRole::AirLow => 0.6,
            SensorRole::Ceiling => 0.3,
            SensorRole::NearRadiator => 0.4,
            SensorRole::FloorSurface => 0.0,
        }
    }
    /// Default bias (reading − head-height air) when nothing is learned.
    pub fn default_offset(self) -> f64 {
        match self {
            SensorRole::AirLow => -0.4,
            SensorRole::Ceiling => 0.8,
            SensorRole::NearRadiator => 0.5,
            _ => 0.0,
        }
    }
    /// Default growth of the bias with the nearest emitter's output.
    pub fn default_bias_gain(self) -> f64 {
        if self == SensorRole::NearRadiator {
            3.0
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SensorCfg {
    pub entity_id: String,
    pub role: SensorRole,
    pub weight: Option<f64>,
    pub offset: Option<f64>,
    pub bias_gain: Option<f64>,
    /// "Don't let this room drop below min" (multi-room single zone).
    pub min_guard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EmitterKind {
    /// Radiator with a smart TRV (own local control).
    #[default]
    Trv,
    /// Radiator without own control (boiler relay / circuit decides).
    Radiator,
    /// Water underfloor (slab) on a circuit.
    Underfloor,
    /// Electric underfloor in screed (direct electric).
    ElectricScreed,
    /// Thin electric mat under tiles (direct electric).
    ElectricMat,
    IrPanel,
    Convector,
    /// Split AC / air-to-air heat pump (climate entity, direct).
    AirConditioner,
    /// Water wall heating (pipes in a wall panel, low-temperature circuit; radiant, between radiator and underfloor).
    WallHeating,
}

/// Per-type physical defaults.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TypeDefaults {
    pub kind: EmitterKind,
    pub label: &'static str,
    /// °C/h added to the zone air at full output.
    pub gain: f64,
    pub tau_up_min: f64,
    pub tau_down_min: f64,
    /// Floor surface rise above air at full output (0: not a floor emitter).
    pub surf_rise: f64,
    pub max_floor_temp: Option<f64>,
    /// Operative-temperature bonus at full output (radiant panels).
    pub felt_bonus: f64,
    pub power_kw: f64,
    /// Direct electric (not on a circuit).
    pub direct: bool,
    /// Thermostatic: switches on its own when the room is below its setpoint.
    pub thermostatic: bool,
}

pub const TYPES: [TypeDefaults; 9] = [
    TypeDefaults {
        kind: EmitterKind::Trv,
        label: "Radiator with smart TRV",
        gain: 3.0,
        tau_up_min: 15.0,
        tau_down_min: 25.0,
        surf_rise: 0.0,
        max_floor_temp: None,
        felt_bonus: 0.2,
        power_kw: 1.5,
        direct: false,
        thermostatic: true,
    },
    TypeDefaults {
        kind: EmitterKind::Radiator,
        label: "Radiator (no TRV)",
        gain: 3.0,
        tau_up_min: 15.0,
        tau_down_min: 25.0,
        surf_rise: 0.0,
        max_floor_temp: None,
        felt_bonus: 0.2,
        power_kw: 1.5,
        direct: false,
        thermostatic: true,
    },
    TypeDefaults {
        kind: EmitterKind::Underfloor,
        label: "Water underfloor (slab)",
        gain: 2.0,
        tau_up_min: 180.0,
        tau_down_min: 600.0,
        surf_rise: 8.0,
        max_floor_temp: Some(29.0),
        felt_bonus: 0.0,
        power_kw: 6.0,
        direct: false,
        thermostatic: false,
    },
    TypeDefaults {
        kind: EmitterKind::ElectricScreed,
        label: "Electric underfloor in screed",
        gain: 1.5,
        tau_up_min: 90.0,
        tau_down_min: 150.0,
        surf_rise: 9.0,
        max_floor_temp: Some(28.0),
        felt_bonus: 0.0,
        power_kw: 1.5,
        direct: true,
        thermostatic: false,
    },
    TypeDefaults {
        kind: EmitterKind::ElectricMat,
        label: "Electric mat under tiles",
        gain: 0.8,
        tau_up_min: 30.0,
        tau_down_min: 40.0,
        surf_rise: 12.0,
        max_floor_temp: Some(28.0),
        felt_bonus: 0.0,
        power_kw: 0.75,
        direct: true,
        thermostatic: false,
    },
    TypeDefaults {
        kind: EmitterKind::IrPanel,
        label: "IR panel",
        gain: 1.2,
        tau_up_min: 5.0,
        tau_down_min: 5.0,
        surf_rise: 0.0,
        max_floor_temp: None,
        felt_bonus: 1.0,
        power_kw: 0.6,
        direct: true,
        thermostatic: true,
    },
    TypeDefaults {
        kind: EmitterKind::Convector,
        label: "Convector / electric heater",
        gain: 2.5,
        tau_up_min: 7.0,
        tau_down_min: 7.0,
        surf_rise: 0.0,
        max_floor_temp: None,
        felt_bonus: 0.0,
        power_kw: 2.0,
        direct: true,
        thermostatic: true,
    },
    TypeDefaults {
        kind: EmitterKind::AirConditioner,
        label: "Air conditioner (heating)",
        gain: 3.0,
        tau_up_min: 8.0,
        tau_down_min: 8.0,
        surf_rise: 0.0,
        max_floor_temp: None,
        felt_bonus: 0.0,
        power_kw: 2.5,
        direct: true,
        thermostatic: true,
    },
    TypeDefaults {
        kind: EmitterKind::WallHeating,
        label: "Water wall heating",
        gain: 2.0,
        tau_up_min: 60.0,
        tau_down_min: 150.0,
        surf_rise: 0.0,
        max_floor_temp: None,
        felt_bonus: 0.6,
        power_kw: 1.5,
        direct: false,
        thermostatic: false,
    },
];

pub fn type_defaults(k: EmitterKind) -> TypeDefaults {
    TYPES.iter().copied().find(|t| t.kind == k).unwrap_or(TYPES[0])
}

/// Thin mats: 150 W/m², default floor area 5 m².
pub const MAT_W_PER_M2: f64 = 150.0;
pub const DEFAULT_MAT_AREA: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FeedMode {
    #[default]
    Auto,
    External,
    Offset,
    Compensate,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EmitterCfg {
    pub id: String,
    pub name: String,
    pub kind: EmitterKind,
    pub entity_id: Option<String>,
    /// Further valves of the same heated floor / wall panel (one per pipe loop); they open and close with `entity_id`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_valves: Vec<String>,
    pub circuit: Option<String>,
    pub power_kw: Option<f64>,
    pub area_m2: Option<f64>,
    pub gain: Option<f64>,
    pub tau_up_min: Option<f64>,
    pub tau_down_min: Option<f64>,
    pub max_floor_temp: Option<f64>,
    pub felt_bonus: Option<f64>,
    pub power_sensor: Option<String>,
    pub feed: FeedMode,
}

impl EmitterCfg {
    /// Every entity that drives this emitter: `entity_id`, then `extra_valves`.
    pub fn entities(&self) -> impl Iterator<Item = &str> {
        self.entity_id.as_deref().into_iter().chain(self.extra_valves.iter().map(String::as_str))
    }
    pub fn defaults(&self) -> TypeDefaults {
        type_defaults(self.kind)
    }
    /// Manual or type-default power (mats: 150 W/m² × area).
    pub fn nominal_power(&self) -> f64 {
        if let Some(p) = self.power_kw {
            return p;
        }
        if self.kind == EmitterKind::ElectricMat {
            return self.area_m2.unwrap_or(DEFAULT_MAT_AREA) * MAT_W_PER_M2 / 1000.0;
        }
        self.defaults().power_kw
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FloorBlock {
    #[serde(default = "all_days")]
    pub days: Vec<String>,
    pub from: String,
    pub to: String,
    /// Floor surface target (°C).
    pub temperature: f64,
}

fn all_days() -> Vec<String> {
    crate::core::climate_schedule::DAYS.iter().map(|d| d.to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Coupling {
    pub zone: String,
    /// 1/h heat exchange with the neighbour (`None`: learned, starts at 0).
    pub ua: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowDetection {
    /// Ours, unless the device has its own window detection switched on.
    #[default]
    Auto,
    Ours,
    Device,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZoneCfg {
    pub id: String,
    pub name: String,
    pub area_id: Option<String>,
    /// Sub-zone of (e.g. a hall inside the living area).
    pub parent: Option<String>,
    /// Ideal operative temperature outside schedule blocks that set one.
    pub ideal: f64,
    pub band_below: f64,
    pub band_above: f64,
    pub eco: f64,
    /// The planner may store heat up to the band max (slabs, cheap hours).
    pub allow_precharge: bool,
    /// Accept the band min during expensive hours.
    pub eco_when_expensive: bool,
    /// Lift radiator zones toward the band max before cheap hours end.
    pub preheat_before_cheap_end: bool,
    pub floor_blocks: Vec<FloorBlock>,
    /// Eco temperature by time of day (e.g. 20° at noon, 23° during sleep hours). Outside every
    /// block `eco` applies. A block may cross midnight (`from` 22:00, `to` 07:00; `days` = start day).
    pub eco_blocks: Vec<FloorBlock>,
    pub sensors: Vec<SensorCfg>,
    pub emitters: Vec<EmitterCfg>,
    pub windows: Vec<String>,
    pub doors: Vec<String>,
    pub humidity_sensor: Option<String>,
    pub loss: Option<f64>,
    pub door_loss: Option<f64>,
    pub operative_weight: f64,
    pub coupling: Vec<Coupling>,
    pub preheat: bool,
    pub window_detection: WindowDetection,
    pub window_delay_s: f64,
    /// Schedule template applied when the zone has no schedule yet.
    pub template: Option<String>,
    /// Room occupancy entity (Wi-Fi sensing, mmWave …). None = `binary_sensor.<area_id>_occupancy`
    /// when Wi-Fi sensing publishes one (bedrooms excluded unless set explicitly).
    pub occupancy_entity: Option<String>,
    /// Minutes a room must be empty during comfort time before it drops to eco (0 = never).
    pub vacant_eco_min: f64,
}

impl Default for ZoneCfg {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            area_id: None,
            parent: None,
            ideal: 21.0,
            band_below: 1.5,
            band_above: 2.0,
            eco: 17.0,
            allow_precharge: true,
            eco_when_expensive: false,
            preheat_before_cheap_end: false,
            floor_blocks: vec![],
            eco_blocks: vec![],
            sensors: vec![],
            emitters: vec![],
            windows: vec![],
            doors: vec![],
            humidity_sensor: None,
            loss: None,
            door_loss: None,
            operative_weight: 0.5,
            coupling: vec![],
            preheat: true,
            window_detection: WindowDetection::Auto,
            window_delay_s: 30.0,
            template: None,
            occupancy_entity: None,
            vacant_eco_min: 20.0,
        }
    }
}

impl ZoneCfg {
    /// Eco temperature at a local minute of day (0..1440) and weekday (0 = Monday).
    pub fn eco_at(&self, minute: u32, weekday: usize) -> f64 {
        let day = |d: usize| crate::core::climate_schedule::DAYS[d % 7];
        self.eco_blocks
            .iter()
            .find(|b| {
                let (f, t) = (hhmm(&b.from).unwrap_or(0), hhmm(&b.to).unwrap_or(0));
                let on = |d: usize| b.days.iter().any(|x| x == day(d));
                if f < t {
                    on(weekday) && minute >= f && minute < t
                } else {
                    // Crosses midnight: evening part on the start day, morning part the day after.
                    (on(weekday) && minute >= f) || (on(weekday + 6) && minute < t)
                }
            })
            .map_or(self.eco, |b| b.temperature)
    }

    /// Eco temperature at a UTC instant in the house time zone.
    pub fn eco_at_time(&self, t: chrono::DateTime<chrono::Utc>, tz: chrono_tz::Tz) -> f64 {
        use chrono::{Datelike, Timelike};
        let l = t.with_timezone(&tz);
        self.eco_at(l.hour() * 60 + l.minute(), l.weekday().num_days_from_monday() as usize)
    }

    /// Occupancy entity for the vacant-room setback: explicit, else the Wi-Fi sensing one of the area.
    pub fn occupancy(&self) -> Option<(String, bool)> {
        if let Some(e) = &self.occupancy_entity {
            return Some((e.clone(), true));
        }
        self.area_id.as_ref().map(|a| (format!("binary_sensor.{}_occupancy", crate::core::slugify(a)), false))
    }

    pub fn default_loss(&self) -> f64 {
        if self.parent.is_some() {
            0.15
        } else {
            0.1
        }
    }
}

// ---------------------------------------------------------------------------
// Domestic hot water (cylinders) and the buffer tank / thermal store
// ---------------------------------------------------------------------------

/// Specific heat of water: kWh per litre per °C.
pub const WATER_KWH_PER_L_C: f64 = 4.186 / 3600.0;
/// Room temperature around tanks for standing losses (°C).
pub const TANK_AMBIENT_C: f64 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DhwControl {
    /// A switch calls the boiler to charge the cylinder (charge pump relay / diverter valve call).
    #[default]
    Switch,
    /// A number entity is the cylinder setpoint the boiler heats to (EMS-ESP `number.boiler_dhw_settemp`,
    /// OpenTherm DHW setpoint): raised to the target to charge, lowered to `min_c` otherwise.
    Setpoint,
}

/// A cylinder's own resistive element on a relay / smart plug (standalone electric water heater).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DhwElement {
    pub power_kw: f64,
    /// Relay / smart plug that supplies the element (the heater's own thermostat still cuts it when hot).
    pub entity_id: String,
    /// Power of the relay (Shelly 1PM / Plus Plug …): ~0 W while the relay is on = thermostat satisfied.
    pub power_sensor: Option<String>,
    /// The heater's own thermostat setting (°C). `None` = learned from the temperature sensor, else 60.
    pub thermostat_c: Option<f64>,
}

impl Default for DhwElement {
    fn default() -> Self {
        Self { power_kw: 2.4, entity_id: String::new(), power_sensor: None, thermostat_c: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Legionella {
    pub enabled: bool,
    /// Day of the weekly cycle (mon..sun); it runs at the cheapest slot of that day.
    pub day: String,
    /// Done by this local time on that day.
    pub time: String,
    pub temp_c: f64,
}

impl Default for Legionella {
    fn default() -> Self {
        Self { enabled: true, day: "sun".into(), time: "18:00".into(), temp_c: 60.0 }
    }
}

/// One hot-water cylinder: heated by a boiler coil (`source`) or its own element (`element`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DhwCfg {
    pub id: String,
    pub name: String,
    pub area_id: Option<String>,
    /// Cylinder temperature sensor (required for coil cylinders, optional for element heaters).
    pub temp_sensor: Option<String>,
    /// Boiler that heats the coil (exclusive with `element`).
    pub source: Option<String>,
    pub control: DhwControl,
    /// Coil: the charge switch (`switch` control) or the setpoint number (`setpoint` control).
    pub entity_id: Option<String>,
    /// Setpoint control: the DHW-enable switch (EMS-ESP `switch.boiler_dhw_activated`), kept on.
    pub enable_entity: Option<String>,
    pub element: Option<DhwElement>,
    pub volume_l: f64,
    pub target_c: f64,
    /// Top up immediately below this.
    pub min_c: f64,
    /// Never command or allow more than this.
    pub max_c: f64,
    pub legionella: Legionella,
    /// Coil only: while charging, the boiler serves only the cylinder (floors coast on slab / buffer heat).
    pub priority: bool,
    /// "Ready by" local times (HH:MM). Empty = learned usage peaks, else 06:30 and 18:30.
    pub ready_by: Vec<String>,
    /// Charge watchdog (minutes); `None` = 2× a full charge, at least 60.
    pub max_charge_min: Option<f64>,
    /// Standing loss (1/h of the excess over 18 °C); `None` = learned (default 0.012).
    pub loss_per_h: Option<f64>,
}

impl Default for DhwCfg {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            area_id: None,
            temp_sensor: None,
            source: None,
            control: DhwControl::Switch,
            entity_id: None,
            enable_entity: None,
            element: None,
            volume_l: 150.0,
            target_c: 50.0,
            min_c: 40.0,
            max_c: 65.0,
            legionella: Legionella::default(),
            priority: true,
            ready_by: vec![],
            max_charge_min: None,
            loss_per_h: None,
        }
    }
}

pub const DHW_DEFAULT_READY: [&str; 2] = ["06:30", "18:30"];
pub const DHW_DEFAULT_LOSS: f64 = 0.012;

impl DhwCfg {
    /// Heat input while charging (kW): the element, else the boiler (a coil transfers at most ~15 kW).
    pub fn heat_kw(&self, cfg: &HouseConfig) -> f64 {
        match (&self.element, &self.source) {
            (Some(e), _) => e.power_kw,
            (None, Some(s)) => cfg.source(s).map_or(15.0, |s| s.power_kw.min(15.0)),
            _ => 0.0,
        }
    }
    /// Energy to raise the whole cylinder by `dt` °C (kWh).
    pub fn kwh_per_c(&self) -> f64 {
        self.volume_l * WATER_KWH_PER_L_C
    }
    /// Temperature the cylinder actually reaches when charged: an element heater stops at its own thermostat.
    pub fn charged_c(&self, learned_thermostat: Option<f64>) -> f64 {
        match &self.element {
            Some(e) => e.thermostat_c.or(learned_thermostat).unwrap_or(60.0).min(self.max_c),
            None => self.target_c.min(self.max_c),
        }
    }
    pub fn entity(&self) -> String {
        format!("water_heater.{}", self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MixActuator {
    /// A number 0–100 % (valve position).
    #[default]
    Number,
    /// Open / close relays of a 3-point motor (stepped in pulses).
    ThreePoint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixingValve {
    pub flow_sensor: String,
    pub actuator: MixActuator,
    pub entity_id: Option<String>,
    pub open_entity: Option<String>,
    pub close_entity: Option<String>,
    /// Full stroke time of a 3-point motor (s).
    pub run_time_s: f64,
    /// Flow target `offset + slope·(target − outdoor)` (default slope 0.4, offset 22).
    pub weather_curve: Option<Curve>,
    pub min_flow_c: f64,
    /// Hard cap (screed / floor protection): above it the valve closes.
    pub max_flow_c: f64,
}

impl Default for MixingValve {
    fn default() -> Self {
        Self {
            flow_sensor: String::new(),
            actuator: MixActuator::Number,
            entity_id: None,
            open_entity: None,
            close_entity: None,
            run_time_s: 120.0,
            weather_curve: None,
            min_flow_c: 20.0,
            max_flow_c: 45.0,
        }
    }
}

impl MixingValve {
    pub fn curve(&self) -> Curve {
        self.weather_curve.clone().unwrap_or(Curve { slope: 0.4, offset: 22.0 })
    }
}

/// Buffer tank / thermal store between a source and some circuits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BufferCfg {
    pub name: String,
    pub area_id: Option<String>,
    pub top_sensor: String,
    pub bottom_sensor: Option<String>,
    pub volume_l: f64,
    pub max_c: f64,
    /// Below this (average) the circuits cannot draw useful heat.
    pub min_useful_c: f64,
    /// Source that charges it.
    pub source: String,
    /// Circuits that draw from it (empty = every circuit of `source`).
    pub circuits: Vec<String>,
    /// Charge pump / diverter towards the buffer (on while charging).
    pub charge_entity: Option<String>,
    /// Distribution pump on the buffer side (on while any buffer circuit is open).
    pub pump: Option<String>,
    pub mixing: Option<MixingValve>,
    /// Standing loss (1/h of the excess over 18 °C); `None` = learned (default 0.01).
    pub loss_per_h: Option<f64>,
}

impl Default for BufferCfg {
    fn default() -> Self {
        Self {
            name: "Buffer tank".into(),
            area_id: None,
            top_sensor: String::new(),
            bottom_sensor: None,
            volume_l: 500.0,
            max_c: 80.0,
            min_useful_c: 30.0,
            source: String::new(),
            circuits: vec![],
            charge_entity: None,
            pump: None,
            mixing: None,
            loss_per_h: None,
        }
    }
}

pub const BUFFER_DEFAULT_LOSS: f64 = 0.01;

impl BufferCfg {
    pub fn kwh_per_c(&self) -> f64 {
        self.volume_l * WATER_KWH_PER_L_C
    }
    /// Useful stored energy at average temperature `t_avg` (kWh).
    pub fn stored_kwh(&self, t_avg: f64) -> f64 {
        (self.kwh_per_c() * (t_avg - self.min_useful_c)).max(0.0)
    }
    /// Charge 0..1 between `min_useful_c` and `max_c`.
    pub fn charge_frac(&self, t_avg: f64) -> f64 {
        ((t_avg - self.min_useful_c) / (self.max_c - self.min_useful_c).max(1.0)).clamp(0.0, 1.0)
    }
    /// Circuits drawing from the buffer.
    pub fn draws(&self, c: &CircuitCfg) -> bool {
        if self.circuits.is_empty() {
            c.source == self.source
        } else {
            self.circuits.contains(&c.id)
        }
    }
}

/// `dhw` accepts one object (older shape) or a list.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<DhwCfg>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        Many(Vec<DhwCfg>),
        One(Box<DhwCfg>),
        Null(()),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::Many(v) => v,
        OneOrMany::One(o) => vec![*o],
        OneOrMany::Null(()) => vec![],
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HouseConfig {
    pub template: Option<String>,
    pub frost_temp: f64,
    pub boost_minutes: f64,
    /// Boost target above the zone ideal.
    pub boost_delta: f64,
    pub knob_override: KnobPolicy,
    pub presence: Vec<String>,
    pub auto_away: bool,
    pub away_delay_min: f64,
    pub anticipate_arrival: bool,
    pub anticipate_km: f64,
    pub proximity_entity: Option<String>,
    pub outdoor_sensor: Option<String>,
    pub horizon_h: f64,
    pub step_min: f64,
    pub replan_min: f64,
    pub window_temp_drop: bool,
    pub window_drop_c: f64,
    pub window_drop_min: f64,
    pub window_hold_min: f64,
    pub door_holdoff_min: f64,
    pub tariff: Tariff,
    pub max_power_kw: Option<f64>,
    pub house_power_sensor: Option<String>,
    pub burn_watchdog_h: f64,
    pub valve_exercise: bool,
    pub exercise_day: String,
    pub exercise_time: String,
    pub battery_threshold: f64,
    pub sources: Vec<SourceCfg>,
    pub circuits: Vec<CircuitCfg>,
    pub zones: Vec<ZoneCfg>,
    /// Hot-water cylinders.
    #[serde(deserialize_with = "one_or_many")]
    pub dhw: Vec<DhwCfg>,
    pub buffer: Option<BufferCfg>,
}

impl Default for HouseConfig {
    fn default() -> Self {
        Self {
            template: None,
            frost_temp: 7.0,
            boost_minutes: 60.0,
            boost_delta: 2.0,
            knob_override: KnobPolicy::NextBlock,
            presence: vec![],
            auto_away: true,
            away_delay_min: 15.0,
            anticipate_arrival: true,
            anticipate_km: 5.0,
            proximity_entity: None,
            outdoor_sensor: None,
            horizon_h: 24.0,
            step_min: 30.0,
            replan_min: 15.0,
            window_temp_drop: true,
            window_drop_c: 1.5,
            window_drop_min: 5.0,
            window_hold_min: 20.0,
            door_holdoff_min: 5.0,
            tariff: Tariff::default(),
            max_power_kw: None,
            house_power_sensor: None,
            burn_watchdog_h: 6.0,
            valve_exercise: true,
            exercise_day: "sun".into(),
            exercise_time: "11:00".into(),
            battery_threshold: 20.0,
            sources: vec![],
            circuits: vec![],
            zones: vec![],
            dhw: vec![],
            buffer: None,
        }
    }
}

pub fn hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h <= 24 && m < 60 && h * 60 + m <= 1440).then_some(h * 60 + m)
}

impl HouseConfig {
    pub fn is_configured(&self) -> bool {
        !self.zones.is_empty()
    }
    pub fn zone(&self, id: &str) -> Option<&ZoneCfg> {
        self.zones.iter().find(|z| z.id == id)
    }
    pub fn zone_mut(&mut self, id: &str) -> Option<&mut ZoneCfg> {
        self.zones.iter_mut().find(|z| z.id == id)
    }
    pub fn source(&self, id: &str) -> Option<&SourceCfg> {
        self.sources.iter().find(|s| s.id == id)
    }
    pub fn circuit(&self, id: &str) -> Option<&CircuitCfg> {
        self.circuits.iter().find(|c| c.id == id)
    }
    /// Circuit of an emitter: explicit, else the circuit listing the zone with a matching kind.
    pub fn emitter_circuit(&self, zone: &ZoneCfg, e: &EmitterCfg) -> Option<String> {
        if e.defaults().direct {
            return None;
        }
        if let Some(c) = &e.circuit {
            return Some(c.clone());
        }
        // Wall heating runs on low-temperature water like underfloor; a radiator circuit is the fallback.
        let want: &[CircuitKind] = match e.kind {
            EmitterKind::Underfloor => &[CircuitKind::Underfloor],
            EmitterKind::WallHeating => &[CircuitKind::Underfloor, CircuitKind::Radiators],
            _ => &[CircuitKind::Radiators],
        };
        want.iter()
            .find_map(|w| self.circuits.iter().find(|c| c.kind == *w && c.zones.contains(&zone.id)))
            .or_else(|| want.iter().find_map(|w| self.circuits.iter().find(|c| c.kind == *w)))
            .map(|c| c.id.clone())
    }

    /// Fill in ids/names, then check references. Errors are phrased for an AI to relay.
    /// Bound every timing knob so a typo (or `1e18` from an API call) can
    /// never overflow chrono/`Duration` arithmetic in the controller, and
    /// order min/max pairs used with `clamp`. Idempotent; also applied to a
    /// stored config at load (older versions did not validate these).
    pub fn sanitize(&mut self) {
        const WEEK_MIN: f64 = 7.0 * 24.0 * 60.0;
        fn b(v: &mut f64, lo: f64, hi: f64) {
            *v = if v.is_finite() { v.clamp(lo, hi) } else { lo };
        }
        b(&mut self.boost_minutes, 0.0, WEEK_MIN);
        b(&mut self.away_delay_min, 0.0, WEEK_MIN);
        b(&mut self.replan_min, 0.0, WEEK_MIN);
        b(&mut self.window_drop_min, 0.0, WEEK_MIN);
        b(&mut self.window_hold_min, 0.0, WEEK_MIN);
        b(&mut self.door_holdoff_min, 0.0, WEEK_MIN);
        b(&mut self.burn_watchdog_h, 0.0, 7.0 * 24.0);
        for s in &mut self.sources {
            b(&mut s.min_on_min, 0.0, WEEK_MIN);
            b(&mut s.min_off_min, 0.0, WEEK_MIN);
            b(&mut s.overrun_min, 0.0, WEEK_MIN);
            if s.flow_min > s.flow_max {
                std::mem::swap(&mut s.flow_min, &mut s.flow_max);
            }
        }
        for z in &mut self.zones {
            b(&mut z.window_delay_s, 0.0, 86_400.0);
        }
        for d in &mut self.dhw {
            if let Some(m) = &mut d.max_charge_min {
                b(m, 0.0, WEEK_MIN);
            }
        }
        if let Some(m) = self.buffer.as_mut().and_then(|b| b.mixing.as_mut()) {
            // mix_three_point clamps pulses to [2 s, run_time/4]: keep that range valid.
            b(&mut m.run_time_s, 8.0, 1800.0);
        }
    }

    pub fn normalize(&mut self) -> Result<()> {
        self.sanitize();
        if !(3.0..=15.0).contains(&self.frost_temp) {
            bail!("frost_temp must be between 3 and 15 °C (got {})", self.frost_temp);
        }
        if !(2.0..=48.0).contains(&self.horizon_h) || !(5.0..=60.0).contains(&self.step_min) {
            bail!("horizon_h must be 2–48 and step_min 5–60");
        }
        for w in &self.tariff.windows {
            if hhmm(&w.from).is_none() || hhmm(&w.to).is_none() {
                bail!("tariff window {}–{}: use HH:MM", w.from, w.to);
            }
        }
        let mut ids = HashSet::new();
        for s in &mut self.sources {
            if s.id.is_empty() {
                s.id = crate::core::slugify(&s.name);
            }
            if s.name.is_empty() {
                s.name = s.id.clone();
            }
            if !ids.insert(format!("s:{}", s.id)) {
                bail!("duplicate source id '{}'", s.id);
            }
            if !(s.power_kw > 0.0 && s.power_kw <= 200.0) {
                bail!("source '{}': power_kw must be between 0 and 200", s.id);
            }
            if s.control == Control::Stages && s.stages < 1 && s.stage_entities.is_empty() {
                bail!("source '{}': staged control needs stages ≥ 1 or stage_entities", s.id);
            }
        }
        for c in &mut self.circuits {
            if c.id.is_empty() {
                c.id = crate::core::slugify(&c.name);
            }
            if c.name.is_empty() {
                c.name = c.id.clone();
            }
            if !ids.insert(format!("c:{}", c.id)) {
                bail!("duplicate circuit id '{}'", c.id);
            }
        }
        let source_ids: HashSet<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        for c in &self.circuits {
            if !source_ids.contains(&c.source) {
                bail!("circuit '{}' refers to unknown source '{}' (known: {})", c.id, c.source, source_ids.iter().cloned().collect::<Vec<_>>().join(", "));
            }
        }
        for z in &mut self.zones {
            if z.id.is_empty() {
                z.id = crate::core::slugify(&z.name);
            }
            if z.id.is_empty() {
                bail!("every zone needs a name or id");
            }
            if z.name.is_empty() {
                z.name = z.id.clone();
            }
            if !ids.insert(format!("z:{}", z.id)) {
                bail!("duplicate zone id '{}'", z.id);
            }
            if !(5.0..=30.0).contains(&z.ideal) || z.band_below < 0.0 || z.band_above < 0.0 || z.band_below > 6.0 || z.band_above > 6.0 {
                bail!("zone '{}': ideal must be 5–30 °C and band_below/above 0–6 °C", z.id);
            }
            if !(0.0..=1.0).contains(&z.operative_weight) {
                bail!("zone '{}': operative_weight must be 0–1", z.id);
            }
            for b in &z.floor_blocks {
                if hhmm(&b.from).is_none() || hhmm(&b.to).is_none() || hhmm(&b.to) <= hhmm(&b.from) {
                    bail!("zone '{}': floor block {}–{} needs HH:MM with to after from", z.id, b.from, b.to);
                }
            }
            for b in &z.eco_blocks {
                if hhmm(&b.from).is_none() || hhmm(&b.to).is_none() || hhmm(&b.to) == hhmm(&b.from) {
                    bail!("zone '{}': eco block {}–{} needs HH:MM times (to may be past midnight, e.g. 22:00–07:00)", z.id, b.from, b.to);
                }
                if !(5.0..=30.0).contains(&b.temperature) {
                    bail!("zone '{}': eco block {}–{} temperature must be 5–30 °C", z.id, b.from, b.to);
                }
                if let Some(d) = b.days.iter().find(|d| !crate::core::climate_schedule::DAYS.contains(&d.as_str())) {
                    bail!("zone '{}': eco block day '{d}' must be one of mon..sun", z.id);
                }
            }
            let mut eids = HashSet::new();
            for (i, e) in z.emitters.iter_mut().enumerate() {
                crate::util::tidy_valves(&mut e.entity_id, &mut e.extra_valves);
                if !e.extra_valves.is_empty() && !matches!(e.kind, EmitterKind::Underfloor | EmitterKind::WallHeating) {
                    bail!("zone '{}': extra_valves is only for underfloor and wall_heating; add one emitter per device instead", z.id);
                }
                if e.id.is_empty() {
                    e.id = e.entity_id.as_deref().map(|x| x.split('.').nth(1).unwrap_or(x).to_owned()).unwrap_or_else(|| format!("{}_{}", z.id, i + 1));
                }
                if e.name.is_empty() {
                    e.name = e.defaults().label.to_owned();
                }
                if !eids.insert(e.id.clone()) {
                    bail!("zone '{}': duplicate emitter id '{}'", z.id, e.id);
                }
                if e.kind == EmitterKind::Trv && e.entity_id.is_none() {
                    bail!("zone '{}': TRV emitter '{}' needs its climate entity_id", z.id, e.id);
                }
                if e.defaults().direct && e.entity_id.is_none() {
                    bail!("zone '{}': direct electric emitter '{}' needs the switch/climate entity_id that controls it", z.id, e.id);
                }
                for v in [e.gain, e.tau_up_min, e.tau_down_min, e.power_kw].into_iter().flatten() {
                    if v <= 0.0 {
                        bail!("zone '{}': emitter '{}' parameters must be positive", z.id, e.id);
                    }
                }
            }
        }
        let zone_ids: HashSet<String> = self.zones.iter().map(|z| z.id.clone()).collect();
        let circuit_ids: HashSet<String> = self.circuits.iter().map(|c| c.id.clone()).collect();
        for c in &self.circuits {
            for z in &c.zones {
                if !zone_ids.contains(z) {
                    bail!("circuit '{}' lists unknown zone '{}'", c.id, z);
                }
            }
        }
        for z in &self.zones {
            if let Some(p) = &z.parent {
                if !zone_ids.contains(p) || p == &z.id {
                    bail!("zone '{}': parent '{}' is not another zone", z.id, p);
                }
            }
            for c in &z.coupling {
                if !zone_ids.contains(&c.zone) {
                    bail!("zone '{}': coupling to unknown zone '{}'", z.id, c.zone);
                }
            }
            for e in &z.emitters {
                if let Some(c) = &e.circuit {
                    if !circuit_ids.contains(c) {
                        bail!("zone '{}': emitter '{}' refers to unknown circuit '{}'", z.id, e.id, c);
                    }
                }
                if !e.defaults().direct && self.emitter_circuit(z, e).is_none() {
                    bail!("zone '{}': emitter '{}' ({:?}) needs a circuit; add one with heating.add_circuit", z.id, e.id, e.kind);
                }
            }
            if z.sensors.is_empty() && z.emitters.iter().all(|e| e.entity_id.is_none()) {
                bail!("zone '{}' has no temperature sensor and no TRV/thermostat to read the temperature from", z.id);
            }
        }
        self.normalize_dhw(&source_ids)?;
        if let Some(b) = &mut self.buffer {
            if b.name.is_empty() {
                b.name = "Buffer tank".into();
            }
            if !source_ids.contains(&b.source) {
                bail!("buffer: source '{}' is unknown (known: {})", b.source, source_ids.iter().cloned().collect::<Vec<_>>().join(", "));
            }
            if b.top_sensor.is_empty() {
                bail!("buffer: top_sensor (the tank's top temperature sensor) is required");
            }
            if !(20.0..=10_000.0).contains(&b.volume_l) || !(b.min_useful_c >= 10.0 && b.min_useful_c + 5.0 <= b.max_c && b.max_c <= 95.0) {
                bail!("buffer: volume_l must be 20–10000 and 10 ≤ min_useful_c < max_c − 5, max_c ≤ 95 °C");
            }
            if let Some(c) = b.circuits.iter().find(|c| !circuit_ids.contains(*c)) {
                bail!("buffer: unknown circuit '{c}'");
            }
            if let Some(m) = &b.mixing {
                let ok = match m.actuator {
                    MixActuator::Number => m.entity_id.is_some(),
                    MixActuator::ThreePoint => m.open_entity.is_some() && m.close_entity.is_some(),
                };
                if m.flow_sensor.is_empty() || !ok {
                    bail!("buffer mixing valve: needs flow_sensor and entity_id (number) or open_entity + close_entity (3-point)");
                }
                if !(m.min_flow_c < m.max_flow_c && m.max_flow_c <= 80.0) {
                    bail!("buffer mixing valve: min_flow_c < max_flow_c ≤ 80 °C");
                }
            }
        }
        Ok(())
    }

    fn normalize_dhw(&mut self, source_ids: &HashSet<String>) -> Result<()> {
        let mut ids = HashSet::new();
        for d in &mut self.dhw {
            if d.id.is_empty() {
                d.id = crate::core::slugify(&d.name);
            }
            if d.id.is_empty() {
                bail!("every hot-water cylinder needs a name or id");
            }
            if d.name.is_empty() {
                d.name = d.id.replace('_', " ");
            }
            if !ids.insert(d.id.clone()) {
                bail!("duplicate hot-water cylinder id '{}'", d.id);
            }
            let id = &d.id;
            match (&d.source, &d.element) {
                (Some(_), Some(_)) | (None, None) => {
                    bail!("hot water '{id}': give either source (a boiler heats the coil) or element {{power_kw, entity_id}} (own heating element)")
                }
                (Some(s), None) => {
                    if !source_ids.contains(s) {
                        bail!("hot water '{id}': unknown source '{s}'");
                    }
                    if d.temp_sensor.is_none() {
                        bail!("hot water '{id}': a boiler-coil cylinder needs temp_sensor");
                    }
                    if d.entity_id.is_none() {
                        bail!("hot water '{id}': entity_id = the charge switch (control switch) or the DHW setpoint number (control setpoint)");
                    }
                }
                (None, Some(e)) => {
                    if e.entity_id.is_empty() || !(0.1..=30.0).contains(&e.power_kw) {
                        bail!("hot water '{id}': element needs entity_id (relay / smart plug) and power_kw 0.1–30");
                    }
                }
            }
            if !(10.0..=2000.0).contains(&d.volume_l) {
                bail!("hot water '{id}': volume_l must be 10–2000");
            }
            if !(d.min_c < d.target_c && d.target_c <= d.max_c && d.max_c <= 90.0 && d.min_c >= 10.0) {
                bail!("hot water '{id}': need 10 ≤ min_c < target_c ≤ max_c ≤ 90 °C");
            }
            if d.legionella.temp_c > d.max_c || !crate::core::climate_schedule::DAYS.contains(&d.legionella.day.as_str()) || hhmm(&d.legionella.time).is_none()
            {
                bail!("hot water '{id}': legionella needs day mon..sun, time HH:MM and temp_c ≤ max_c");
            }
            if let Some(t) = d.ready_by.iter().find(|t| hhmm(t).is_none()) {
                bail!("hot water '{id}': ready_by time '{t}' must be HH:MM");
            }
        }
        Ok(())
    }

    /// Every entity id referenced (for state subscriptions).
    pub fn referenced_entities(&self) -> HashSet<String> {
        let mut out: HashSet<String> = HashSet::new();
        let mut add = |v: &Option<String>| {
            if let Some(x) = v.as_ref().filter(|x| !x.is_empty()) {
                out.insert(x.clone());
            }
        };
        add(&self.outdoor_sensor);
        add(&self.proximity_entity);
        add(&self.house_power_sensor);
        add(&self.tariff.entity_id);
        for s in &self.sources {
            for v in [&s.entity_id, &s.stage_select, &s.flow_entity, &s.burner_entity, &s.modulation_entity, &s.power_sensor, &s.pump] {
                add(v);
            }
        }
        for c in &self.circuits {
            add(&c.actuator);
        }
        for d in &self.dhw {
            for v in [
                &d.temp_sensor,
                &d.entity_id,
                &d.enable_entity,
                &d.element.as_ref().map(|e| e.entity_id.clone()),
                &d.element.as_ref().and_then(|e| e.power_sensor.clone()),
            ] {
                add(v);
            }
        }
        if let Some(b) = &self.buffer {
            let m = b.mixing.clone().unwrap_or_default();
            for v in
                [&Some(b.top_sensor.clone()), &b.bottom_sensor, &b.charge_entity, &b.pump, &Some(m.flow_sensor), &m.entity_id, &m.open_entity, &m.close_entity]
            {
                add(v);
            }
        }
        for z in &self.zones {
            add(&z.humidity_sensor);
            add(&z.occupancy().map(|o| o.0));
            for e in &z.emitters {
                add(&e.entity_id);
                add(&e.power_sensor);
                for v in &e.extra_valves {
                    add(&Some(v.clone()));
                }
            }
        }
        for p in &self.presence {
            out.insert(p.clone());
        }
        for s in &self.sources {
            out.extend(s.stage_entities.iter().cloned());
        }
        for z in &self.zones {
            out.extend(z.sensors.iter().map(|s| s.entity_id.clone()));
            out.extend(z.windows.iter().cloned());
            out.extend(z.doors.iter().cloned());
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Topology templates (what the AI / user picks; entities are mapped after)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct TopologyTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Questions to ask / entities to map.
    pub questions: &'static [&'static str],
}

pub const TOPOLOGY_TEMPLATES: [TopologyTemplate; 7] = [
    TopologyTemplate {
        id: "electric_boiler_ufh_radiators",
        name: "Electric boiler + underfloor + radiators",
        description: "Electric boiler (default 18 kW, 3×6 kW stages) feeding a water underfloor loop (one pump/zone valve for the floor) and a radiator loop with smart TRVs. Night tariff charges the slab.",
        questions: &["Which switch(es) run the boiler (one per stage)?", "Which switch is the underfloor pump / zone valve?", "Which rooms are on the underfloor loop?", "Which TRVs are in which room?", "Room temperature sensors and where they are mounted"],
    },
    TopologyTemplate {
        id: "gas_boiler_radiators",
        name: "Gas boiler + radiators",
        description: "Gas boiler with radiators. Minimal kit: a relay on the call-for-heat contact plus room sensors (single zone). Upgrade: TRVs per room (demand-driven boiler), OpenTherm or EMS-ESP for flow temperature.",
        questions: &["What controls the boiler today: manual thermostat, smart thermostat, OpenTherm, or EMS bus (Buderus/Bosch/Junkers/Nefit)?", "Which relay/switch calls for heat (or EMS-ESP / OpenTherm entities)?", "Room temperature sensors (pick a reference room)", "TRVs per room, if any"],
    },
    TopologyTemplate {
        id: "heat_pump_ufh",
        name: "Heat pump + underfloor",
        description: "Heat pump (COP ~3.5) feeding water underfloor loops. Slow slab, cheap to run long and low.",
        questions: &["Which switch/climate controls the heat pump?", "Underfloor loop pump/valve per area", "Room sensors"],
    },
    TopologyTemplate {
        id: "direct_electric",
        name: "Direct electric (IR / convectors) per room",
        description: "Each room has its own IR panel or convector on a relay. Fast; the planner only times them.",
        questions: &["Which switch controls each room's heater?", "Room sensors"],
    },
    TopologyTemplate {
        id: "electric_mats",
        name: "Electric underfloor mats per room",
        description: "Thin electric mats (150 W/m²) with floor sensors; warm floors on schedule.",
        questions: &["Which relay/thermostat runs each mat?", "Floor area per mat (m²)", "Floor surface sensor", "When should the floor be warm?"],
    },
    TopologyTemplate {
        id: "gas_boiler_buffer_ufh_dhw",
        name: "Gas boiler + buffer tank + underfloor + hot water",
        description: "Gas boiler charging a buffer tank in few long burns; the underfloor loop draws from the buffer through a mixing valve; radiators (TRVs) run straight from the boiler; a hot-water cylinder on the boiler coil with priority.",
        questions: &[
            "Which relay / EMS-ESP entities run the boiler?",
            "Buffer tank: volume, top (and bottom) temperature sensor, charge pump / diverter switch",
            "Mixing valve: flow temperature sensor and actuator (0–100 % number, or open/close relays)",
            "Underfloor pump / zone valve and the rooms on it",
            "Hot-water cylinder: volume, temperature sensor, charge switch or DHW setpoint (EMS-ESP number.boiler_dhw_settemp)",
            "Room sensors and TRVs",
        ],
    },
    TopologyTemplate {
        id: "mixed",
        name: "Mixed",
        description: "Free combination: add sources, circuits and emitters one by one.",
        questions: &["List the heat sources", "List the loops/circuits and the rooms they serve", "Emitters per room"],
    },
];

/// One room for `heating.apply_template`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RoomSpec {
    pub name: String,
    pub area_id: Option<String>,
    pub parent: Option<String>,
    /// On the underfloor loop.
    pub underfloor: bool,
    /// The room's own floor-loop valves, one or more (implies `underfloor`).
    pub floor_valves: Vec<String>,
    pub trvs: Vec<String>,
    /// Radiators without TRV (on the radiator loop).
    pub radiators: u32,
    pub heaters: Vec<String>,
    pub ir_panels: Vec<String>,
    pub mat: Option<String>,
    pub mat_area_m2: Option<f64>,
    pub sensors: Vec<SensorCfg>,
    pub windows: Vec<String>,
    pub doors: Vec<String>,
    pub ideal: Option<f64>,
    pub floor_blocks: Vec<FloorBlock>,
    pub template: Option<String>,
}

impl RoomSpec {
    fn heated_floor(&self) -> bool {
        self.underfloor || !self.floor_valves.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TemplateSpec {
    pub template: String,
    /// Boiler / heat pump relay or climate (single stage).
    pub boiler: Option<String>,
    pub boiler_stages: Vec<String>,
    pub boiler_kw: Option<f64>,
    /// relay | stages | opentherm | ems_esp | climate.
    pub control: Option<Control>,
    pub flow_entity: Option<String>,
    pub burner_entity: Option<String>,
    pub modulation_entity: Option<String>,
    pub floor_actuator: Option<String>,
    pub radiator_actuator: Option<String>,
    pub rooms: Vec<RoomSpec>,
    pub outdoor_sensor: Option<String>,
    pub presence: Vec<String>,
    pub tariff: Option<Tariff>,
    pub max_power_kw: Option<f64>,
    /// Hot-water cylinders (any template): boiler coil (`source` defaults to the boiler) or own `element`.
    #[serde(deserialize_with = "one_or_many")]
    pub dhw: Vec<DhwCfg>,
    /// Buffer tank (required by `gas_boiler_buffer_ufh_dhw`; `source` defaults to the boiler, `circuits` to underfloor).
    pub buffer: Option<BufferCfg>,
}

/// Build a full configuration from a topology template plus entity mapping.
pub fn build_from_template(spec: &TemplateSpec, base: &HouseConfig) -> Result<HouseConfig> {
    let t = TOPOLOGY_TEMPLATES.iter().find(|t| t.id == spec.template).ok_or_else(|| {
        anyhow::anyhow!("unknown template '{}' (one of: {})", spec.template, TOPOLOGY_TEMPLATES.iter().map(|t| t.id).collect::<Vec<_>>().join(", "))
    })?;
    let mut c = HouseConfig { template: Some(t.id.into()), sources: vec![], circuits: vec![], zones: vec![], dhw: vec![], buffer: None, ..base.clone() };
    if spec.rooms.is_empty() {
        bail!("apply_template needs at least one room in 'rooms'");
    }
    c.outdoor_sensor = spec.outdoor_sensor.clone().or(c.outdoor_sensor);
    if !spec.presence.is_empty() {
        c.presence = spec.presence.clone();
    }
    if let Some(tf) = &spec.tariff {
        c.tariff = tf.clone();
    }
    c.max_power_kw = spec.max_power_kw.or(c.max_power_kw);
    let needs_boiler = matches!(t.id, "electric_boiler_ufh_radiators" | "gas_boiler_radiators" | "heat_pump_ufh" | "gas_boiler_buffer_ufh_dhw" | "mixed")
        && spec.rooms.iter().any(|r| r.heated_floor() || !r.trvs.is_empty() || r.radiators > 0);
    if needs_boiler {
        let (kind, kw) = match t.id {
            "gas_boiler_radiators" | "gas_boiler_buffer_ufh_dhw" => (SourceKind::GasBoiler, 24.0),
            "heat_pump_ufh" => (SourceKind::HeatPump, 8.0),
            _ => (SourceKind::ElectricBoiler, 18.0),
        };
        let control = spec.control.unwrap_or(if !spec.boiler_stages.is_empty() || (t.id == "electric_boiler_ufh_radiators" && spec.boiler.is_none()) {
            Control::Stages
        } else {
            Control::Relay
        });
        if spec.boiler.is_none() && spec.boiler_stages.is_empty() && control != Control::EmsEsp {
            bail!("map the boiler: give 'boiler' (switch/climate entity) or 'boiler_stages' (one switch per stage)");
        }
        let stages = if control == Control::Stages { (spec.boiler_stages.len() as u32).max(if spec.boiler_stages.is_empty() { 3 } else { 1 }) } else { 1 };
        c.sources.push(SourceCfg {
            id: "boiler".into(),
            name: match kind {
                SourceKind::GasBoiler => "Gas boiler",
                SourceKind::HeatPump => "Heat pump",
                SourceKind::ElectricBoiler => "Electric boiler",
            }
            .into(),
            kind,
            control,
            entity_id: spec.boiler.clone(),
            stage_entities: spec.boiler_stages.clone(),
            stages,
            power_kw: spec.boiler_kw.unwrap_or(kw),
            cop: (kind == SourceKind::HeatPump).then_some(3.5),
            efficiency: (kind == SourceKind::GasBoiler).then_some(0.9),
            flow_entity: spec.flow_entity.clone(),
            burner_entity: spec.burner_entity.clone(),
            modulation_entity: spec.modulation_entity.clone(),
            ..Default::default()
        });
        if spec.rooms.iter().any(|r| r.heated_floor()) {
            c.circuits.push(CircuitCfg {
                id: "underfloor".into(),
                name: "Underfloor loop".into(),
                source: "boiler".into(),
                kind: CircuitKind::Underfloor,
                actuator: spec.floor_actuator.clone(),
                zones: vec![],
            });
        }
        if spec.rooms.iter().any(|r| !r.trvs.is_empty() || r.radiators > 0) {
            c.circuits.push(CircuitCfg {
                id: "radiators".into(),
                name: "Radiator loop".into(),
                source: "boiler".into(),
                kind: CircuitKind::Radiators,
                actuator: spec.radiator_actuator.clone(),
                zones: vec![],
            });
        }
    }
    for r in &spec.rooms {
        if r.name.trim().is_empty() {
            bail!("every room needs a name");
        }
        let id = crate::core::slugify(&r.name);
        let mut z = ZoneCfg {
            id: id.clone(),
            name: r.name.clone(),
            area_id: r.area_id.clone(),
            parent: r.parent.as_deref().map(crate::core::slugify),
            sensors: r.sensors.clone(),
            windows: r.windows.clone(),
            doors: r.doors.clone(),
            floor_blocks: r.floor_blocks.clone(),
            template: r.template.clone().or(Some(if r.floor_blocks.is_empty() { "home_all_day" } else { "workday" }.into())),
            ..Default::default()
        };
        if let Some(i) = r.ideal {
            z.ideal = i;
        }
        if r.heated_floor() {
            z.emitters.push(EmitterCfg {
                id: format!("{id}_floor"),
                name: "Underfloor".into(),
                kind: EmitterKind::Underfloor,
                entity_id: r.floor_valves.first().cloned(),
                extra_valves: r.floor_valves.iter().skip(1).cloned().collect(),
                ..Default::default()
            });
            if let Some(cc) = c.circuits.iter_mut().find(|x| x.kind == CircuitKind::Underfloor) {
                cc.zones.push(id.clone());
            }
            z.band_above = 2.5;
        }
        for (i, trv) in r.trvs.iter().enumerate() {
            z.emitters.push(EmitterCfg {
                id: format!("{id}_trv{}", i + 1),
                name: format!("TRV {}", i + 1),
                kind: EmitterKind::Trv,
                entity_id: Some(trv.clone()),
                ..Default::default()
            });
        }
        for i in 0..r.radiators {
            z.emitters.push(EmitterCfg {
                id: format!("{id}_rad{}", i + 1),
                name: format!("Radiator {}", i + 1),
                kind: EmitterKind::Radiator,
                ..Default::default()
            });
        }
        if (!r.trvs.is_empty() || r.radiators > 0) && c.circuits.iter().any(|x| x.kind == CircuitKind::Radiators) {
            if let Some(cc) = c.circuits.iter_mut().find(|x| x.kind == CircuitKind::Radiators) {
                cc.zones.push(id.clone());
            }
        }
        for (i, h) in r.heaters.iter().enumerate() {
            z.emitters.push(EmitterCfg {
                id: format!("{id}_heater{}", i + 1),
                name: format!("Heater {}", i + 1),
                kind: EmitterKind::Convector,
                entity_id: Some(h.clone()),
                ..Default::default()
            });
        }
        for (i, h) in r.ir_panels.iter().enumerate() {
            z.emitters.push(EmitterCfg {
                id: format!("{id}_ir{}", i + 1),
                name: format!("IR panel {}", i + 1),
                kind: EmitterKind::IrPanel,
                entity_id: Some(h.clone()),
                ..Default::default()
            });
        }
        if let Some(m) = &r.mat {
            z.emitters.push(EmitterCfg {
                id: format!("{id}_mat"),
                name: "Floor mat".into(),
                kind: EmitterKind::ElectricMat,
                entity_id: Some(m.clone()),
                area_m2: Some(r.mat_area_m2.unwrap_or(DEFAULT_MAT_AREA)),
                ..Default::default()
            });
        }
        if z.emitters.is_empty() && t.id == "gas_boiler_radiators" {
            // Minimal kit: radiators without TRVs, the boiler relay is the only control.
            z.emitters.push(EmitterCfg { id: format!("{id}_rad"), name: "Radiators".into(), kind: EmitterKind::Radiator, ..Default::default() });
            if c.circuits.iter().all(|x| x.kind != CircuitKind::Radiators) {
                c.circuits.push(CircuitCfg {
                    id: "radiators".into(),
                    name: "Radiator loop".into(),
                    source: "boiler".into(),
                    kind: CircuitKind::Radiators,
                    actuator: spec.radiator_actuator.clone(),
                    zones: vec![],
                });
            }
            if let Some(cc) = c.circuits.iter_mut().find(|x| x.kind == CircuitKind::Radiators) {
                cc.zones.push(id.clone());
            }
        }
        if z.emitters.is_empty() {
            bail!("room '{}' has nothing that heats it; give underfloor, trvs, radiators, heaters, ir_panels or mat", r.name);
        }
        c.zones.push(z);
    }
    if c.sources.is_empty() && c.zones.iter().any(|z| z.emitters.iter().any(|e| !e.defaults().direct)) {
        bail!("rooms use water emitters but no boiler was mapped");
    }
    let boiler = c.sources.first().map(|s| s.id.clone());
    if t.id == "gas_boiler_buffer_ufh_dhw" && spec.buffer.is_none() {
        bail!("gas_boiler_buffer_ufh_dhw needs buffer {{top_sensor, volume_l, charge_entity?, mixing?: {{flow_sensor, entity_id}}}}");
    }
    if let Some(b) = &spec.buffer {
        let mut b = b.clone();
        if b.source.is_empty() {
            b.source = boiler.clone().ok_or_else(|| anyhow::anyhow!("a buffer tank needs a boiler to charge it"))?;
        }
        if b.circuits.is_empty() {
            b.circuits = c.circuits.iter().filter(|x| x.kind == CircuitKind::Underfloor).map(|x| x.id.clone()).collect();
        }
        c.buffer = Some(b);
    }
    for d in &spec.dhw {
        let mut d = d.clone();
        if d.source.is_none() && d.element.is_none() {
            d.source = Some(boiler.clone().ok_or_else(|| {
                anyhow::anyhow!("hot water '{}': no boiler to heat the coil; give element {{power_kw, entity_id}} for an electric water heater", d.name)
            })?);
        }
        c.dhw.push(d);
    }
    c.normalize()?;
    Ok(c)
}

/// Schedule templates (weekly blocks) for a zone ideal / eco.
pub fn schedule_template(id: &str, ideal: f64, eco: f64) -> Option<Value> {
    let blk = |f: &str, t: &str, temp: f64| json!({"from": f, "to": t, "temperature": temp});
    let (wd, we): (Value, Value) = match id {
        "workday" => (json!([blk("06:30", "08:30", ideal), blk("17:00", "22:30", ideal)]), json!([blk("08:00", "23:00", ideal)])),
        "home_all_day" => (json!([blk("06:30", "22:30", ideal)]), json!([blk("07:30", "23:00", ideal)])),
        "bedroom_night" => (
            json!([blk("06:30", "07:30", ideal - 1.0), blk("21:00", "23:00", ideal - 1.0)]),
            json!([blk("07:30", "09:00", ideal - 1.0), blk("21:30", "23:30", ideal - 1.0)]),
        ),
        "office" => (json!([blk("08:00", "17:30", ideal)]), json!([])),
        "bathroom" => {
            (json!([blk("06:00", "08:30", ideal), blk("18:00", "22:30", ideal)]), json!([blk("07:30", "10:30", ideal), blk("18:00", "23:00", ideal)]))
        }
        _ => return None,
    };
    Some(json!({"mon": wd, "tue": wd, "wed": wd, "thu": wd, "fri": wd, "sat": we, "sun": we, "default": {"temperature": eco}, "enabled": true}))
}

pub const SCHEDULE_TEMPLATES: [(&str, &str, &str); 5] = [
    ("workday", "Workday", "Weekdays 06:30–08:30 and 17:00–22:30, weekends 08:00–23:00"),
    ("home_all_day", "Home all day", "Every day 06:30–22:30 (weekends from 07:30)"),
    ("bedroom_night", "Bedroom night", "Mornings and bedtime, slightly cooler"),
    ("office", "Office", "Weekdays 08:00–17:30"),
    ("bathroom", "Bathroom", "Comfort mornings 06:00–08:30 and evenings 18:00–22:30 (weekends from 07:30)"),
];
