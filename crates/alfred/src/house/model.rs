//! Persisted house model (JSON schema shared with `ui/src/api/house.ts`).
//!
//! Plan coordinates are metres; x grows to the right, y grows DOWN (like
//! images and SVG). `north_deg` is the compass bearing plan-up (−y) points to.

use super::geom::Pt;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

fn d_height() -> f64 {
    2.8
}
fn d_door_w() -> f64 {
    0.9
}
fn d_win_w() -> f64 {
    1.2
}
fn d_win_h() -> f64 {
    1.3
}
fn d_sill() -> f64 {
    0.9
}
fn d_mount() -> f64 {
    1.5
}
fn d_version() -> u32 {
    VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HousePlan {
    #[serde(default = "d_version")]
    pub version: u32,
    #[serde(default)]
    pub north_deg: f64,
    #[serde(default)]
    pub floors: Vec<Floor>,
    #[serde(default)]
    pub placements: Vec<Placement>,
    #[serde(default)]
    pub heat_source: Option<HeatSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Floor {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub level: i32,
    /// Floor-to-floor height (slab to slab), metres.
    #[serde(default = "d_height")]
    pub height_m: f64,
    #[serde(default)]
    pub rooms: Vec<Room>,
    #[serde(default)]
    pub doors: Vec<Door>,
    #[serde(default)]
    pub windows: Vec<Window>,
    #[serde(default)]
    pub stairs: Vec<Stairs>,
    #[serde(default)]
    pub emitters: Vec<Emitter>,
    /// Plant equipment: hot-water tanks, circulation pumps, solar arrays, home batteries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<Equipment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Room {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub area_id: Option<String>,
    pub polygon: Vec<Pt>,
    #[serde(default)]
    pub ceiling_m: Option<f64>,
    /// living | kitchen | hall | bedroom | bathroom | wc | boiler | office | landing | garage | balcony | storage | other.
    /// `balcony` / `terrace` are outdoor: no walls, not heated.
    #[serde(default)]
    pub kind: Option<String>,
    /// Not in the source plan (sketch/scan); added as a guess to confirm.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assumed: bool,
}

impl Room {
    pub fn outdoor(&self) -> bool {
        matches!(self.kind.as_deref(), Some("balcony" | "terrace" | "patio"))
    }
    /// Unheated indoor spaces (still walls, but not part of heating priors).
    pub fn unheated(&self) -> bool {
        self.outdoor() || matches!(self.kind.as_deref(), Some("garage" | "storage_unheated"))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Door {
    #[serde(default)]
    pub id: String,
    pub at: Pt,
    #[serde(default = "d_door_w")]
    pub width_m: f64,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Window {
    #[serde(default)]
    pub id: String,
    pub at: Pt,
    #[serde(default = "d_win_w")]
    pub width_m: f64,
    #[serde(default = "d_win_h")]
    pub height_m: f64,
    #[serde(default = "d_sill")]
    pub sill_m: f64,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Stairs {
    #[serde(default)]
    pub id: String,
    pub polygon: Vec<Pt>,
    #[serde(default)]
    pub to_level: i32,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EmitterKind {
    #[default]
    Radiator,
    Underfloor,
    Mat,
    Ac,
    /// Water wall heating: pipes in a panel along a wall (`at` + `length_m`, `height_m`, `bottom_m`).
    WallHeating,
}

impl EmitterKind {
    /// Hung on / laid along a wall (snapped to the nearest wall of its room).
    pub fn on_wall(self) -> bool {
        matches!(self, Self::Radiator | Self::Ac | Self::WallHeating)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Emitter {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: EmitterKind,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub room_id: Option<String>,
    /// Radiator / AC / wall-heating position (snapped to the nearest wall of its room; wall heating: panel centre).
    #[serde(default)]
    pub at: Option<Pt>,
    #[serde(default)]
    pub length_m: Option<f64>,
    /// Wall heating: panel height (default 1.6 m) and bottom edge above the floor (default 0.3 m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom_m: Option<f64>,
    /// Underfloor / mat coverage (defaults to the room, inset).
    #[serde(default)]
    pub polygon: Option<Vec<Pt>>,
    #[serde(default)]
    pub circuit: Option<String>,
    #[serde(default)]
    pub entity_id: Option<String>,
    /// Further valves of the same heated floor / wall panel (one per pipe loop); they work together with `entity_id`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_valves: Vec<String>,
    #[serde(default)]
    pub power_w: Option<f64>,
    #[serde(default)]
    pub w_per_m2: Option<f64>,
    /// Size or power guessed, not known; confirm with the user.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assumed: bool,
}

impl Emitter {
    /// Every linked entity: `entity_id`, then `extra_valves`.
    pub fn entities(&self) -> impl Iterator<Item = &str> {
        self.entity_id.as_deref().into_iter().chain(self.extra_valves.iter().map(String::as_str))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentKind {
    /// Heated water accumulator / DHW cylinder.
    #[default]
    HotWaterTank,
    /// Circulation pump.
    WaterPump,
    /// PV array (roof, terrace or garden).
    SolarPanels,
    /// Home battery.
    Battery,
}

impl EquipmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HotWaterTank => "hot_water_tank",
            Self::WaterPump => "water_pump",
            Self::SolarPanels => "solar_panels",
            Self::Battery => "battery",
        }
    }
    /// Stands against a wall (tank, pump, battery); solar arrays do not.
    pub fn on_wall(self) -> bool {
        !matches!(self, Self::SolarPanels)
    }
}

/// Hot-water tank (diameter, height) in metres from its capacity in litres (default 200 l).
pub fn tank_dims(capacity_l: Option<f64>) -> (f64, f64) {
    let v = capacity_l.unwrap_or(200.0).clamp(30.0, 2000.0);
    let d = if v <= 250.0 {
        0.55
    } else if v <= 400.0 {
        0.65
    } else {
        0.8
    };
    let r = d / 2.0;
    let h = (v / 1000.0 / (std::f64::consts::PI * r * r) * 1.15 + 0.15).clamp(0.6, 2.2);
    (d, h)
}

/// Battery cabinet height in metres from its capacity (default 10 kWh).
pub fn battery_height(capacity_kwh: Option<f64>) -> f64 {
    (0.5 + 0.08 * capacity_kwh.unwrap_or(10.0)).clamp(0.6, 1.8)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Equipment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: EquipmentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Centre (tank / pump / battery: snapped against the nearest wall; solar: array centre).
    pub at: Pt,
    /// Wall direction (tank / pump / battery) or array rotation (solar), degrees, atan2 of the direction like radiators.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle_deg: Option<f64>,
    /// State entity: heater / pump switch, inverter, battery state of charge (%).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    /// Power sensor (solar output, pump / heater draw, battery charge (+) / discharge (−)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_entity: Option<String>,
    /// Hot-water tank volume, litres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_l: Option<f64>,
    /// Battery capacity, kWh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_kwh: Option<f64>,
    /// Solar peak power, kWp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_kw: Option<f64>,
    /// Solar footprint (plan polygon) …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polygon: Option<Vec<Pt>>,
    /// … or size [along angle_deg, across] centred on `at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Pt>,
    /// Solar panel tilt from horizontal, degrees (default 30 on a roof / 15 on a terrace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt_deg: Option<f64>,
}

impl Equipment {
    /// Depth of the drawn body from the wall, metres (the wall-snap inset is half of it).
    pub fn depth_m(&self) -> f64 {
        match self.kind {
            EquipmentKind::HotWaterTank => tank_dims(self.capacity_l).0,
            EquipmentKind::WaterPump => 0.18,
            EquipmentKind::Battery => 0.24,
            EquipmentKind::SolarPanels => 0.05,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Placement {
    pub entity_id: String,
    #[serde(default)]
    pub floor_id: String,
    pub x: f64,
    pub y: f64,
    /// Mounting height above the floor, metres (floor ≈ 0, wall sensor 1.5, ceiling ≈ 2.5).
    #[serde(default = "d_mount")]
    pub height_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HeatSource {
    #[serde(default)]
    pub name: String,
    /// boiler | heat_pump | electric
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub floor_id: String,
    pub at: Pt,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub power_entity: Option<String>,
    /// Direction of the wall it hangs on, degrees (atan2 of the wall vector, like radiators). Set when it is
    /// placed near a wall, or given explicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle_deg: Option<f64>,
}

impl HousePlan {
    pub fn floor(&self, id: &str) -> Option<&Floor> {
        self.floors.iter().find(|f| f.id == id)
    }
    pub fn rooms(&self) -> impl Iterator<Item = (&Floor, &Room)> {
        self.floors.iter().flat_map(|f| f.rooms.iter().map(move |r| (f, r)))
    }
    /// Floor elevation (sum of heights of lower floors; level 0 at 0).
    pub fn elevation(&self, floor_id: &str) -> f64 {
        let Some(f) = self.floor(floor_id) else { return 0.0 };
        let mut fl: Vec<&Floor> = self.floors.iter().collect();
        fl.sort_by_key(|f| f.level);
        let base = fl.iter().filter(|x| x.level >= 0).map(|x| x.level).min().unwrap_or(0);
        if f.level >= base {
            // `+ 0.0` turns the empty sum's -0.0 into 0.0.
            fl.iter().filter(|x| x.level >= base && x.level < f.level).map(|x| x.height_m).sum::<f64>() + 0.0
        } else {
            -fl.iter().filter(|x| x.level >= f.level && x.level < base).map(|x| x.height_m).sum::<f64>()
        }
    }
}
