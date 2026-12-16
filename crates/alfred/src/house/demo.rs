//! Demo house: exactly the sketch (`sketches/house.json`):
//! 8 × 12 m, two floors, garage front-left with a smart door, balcony over
//! the garage, open living + kitchen at the back with the stairs inside.
//!
//! Room rectangles are the sketch's `[x0, z0, x1, z1]` corners unchanged
//! (plan y = sketch z; front/street is y = 0 and faces north). The sketch
//! keeps wall-thickness gaps between rooms; `derive` treats a gap up to
//! 0.35 m as a shared wall. Only the landing is trimmed where its sketch
//! rectangle runs into the secondary bathroom and bedroom 4.
//!
//! This is the same house as the heating
//! reference scenario (zone ids = room ids = area ids): 18 kW electric
//! boiler (3 × 6 kW stages, cheap night tariff), water underfloor slab
//! charged overnight + radiators on floor 1, radiators only on floor 2
//! (loses heat faster), electric mat in the floor-2 bathroom, garage
//! unheated. Boiler room at the front right, WC (no window) behind it.
//! Upstairs the back-left room is the secondary bathroom (`bath_sec`); the
//! small bathroom `bath2` with the only electric mat is not drawn in the
//! sketch, its position (between landing, bedroom 2 and 4) confirmed by
//! the user 2026-12-07.

use super::edit::rect;
use super::geom::Pt;
use super::model::*;

/// Sketch rectangle `[x0, z0, x1, z1]` → polygon.
fn r(x0: f64, z0: f64, x1: f64, z1: f64) -> Vec<Pt> {
    rect(x0, z0, x1 - x0, z1 - z0)
}

fn room(id: &str, name: &str, area: &str, kind: &str, polygon: Vec<Pt>) -> Room {
    Room { id: id.into(), name: name.into(), area_id: Some(area.into()), polygon, ceiling_m: None, kind: Some(kind.into()), assumed: false }
}
fn door(id: &str, at: Pt, w: f64, entity: Option<&str>) -> Door {
    Door { id: id.into(), at, width_m: w, entity_id: entity.map(Into::into), name: None }
}
fn win(id: &str, at: Pt, w: f64, h: f64, sill: f64, entity: Option<&str>) -> Window {
    Window { id: id.into(), at, width_m: w, height_m: h, sill_m: sill, entity_id: entity.map(Into::into), name: None }
}
fn rad(id: &str, room: &str, at: Pt, len: f64, entity: Option<&str>) -> Emitter {
    Emitter {
        id: id.into(),
        kind: EmitterKind::Radiator,
        room_id: Some(room.into()),
        at: Some(at),
        length_m: Some(len),
        circuit: Some("Radiators".into()),
        entity_id: entity.map(Into::into),
        ..Default::default()
    }
}
/// Floor 1's single underfloor circuit, one valve (`switch.floor_1_underfloor_valve`).
fn ufh(id: &str, name: &str, room: &str, poly: Vec<Pt>) -> Emitter {
    Emitter {
        id: id.into(),
        kind: EmitterKind::Underfloor,
        name: Some(name.into()),
        room_id: Some(room.into()),
        polygon: Some(poly),
        circuit: Some("Floor 1 underfloor".into()),
        entity_id: Some("switch.floor_1_underfloor_valve".into()),
        w_per_m2: Some(70.0),
        ..Default::default()
    }
}
fn place(e: &str, floor: &str, x: f64, y: f64, h: f64) -> Placement {
    Placement { entity_id: e.into(), floor_id: floor.into(), x, y, height_m: h }
}

pub fn plan() -> HousePlan {
    let ground = Floor {
        id: "ground".into(),
        name: "Floor 1".into(),
        level: 0,
        height_m: 2.8,
        rooms: vec![
            room("garage", "Garage", "garage", "garage", r(0.0, 0.0, 3.0, 5.0)),
            room("entrance", "Entrance", "entrance", "hall", r(3.0, 0.0, 5.0, 2.7)),
            room("utility", "Boiler room", "utility", "boiler", r(5.3, 0.3, 8.0, 2.8)),
            room("wc", "WC", "wc", "wc", r(5.3, 2.8, 8.0, 5.3)),
            room("corridor", "Corridor", "corridor", "hall", r(0.0, 5.0, 5.3, 6.5)),
            room("living", "Living + Kitchen", "living", "living", r(0.0, 6.5, 8.0, 12.0)),
        ],
        doors: vec![
            door("garage_door", [1.5, 0.0], 2.5, Some("cover.garage_door")),
            door("front_door", [4.0, 0.0], 1.6, Some("binary_sensor.entrance_door")),
            door("entrance_hall", [4.0, 2.7], 0.9, None),
            door("boiler_door", [5.3, 1.6], 0.8, None),
            door("wc_door", [5.3, 4.0], 0.8, None),
            door("garage_hall", [3.0, 4.0], 0.9, None),
            door("living_door", [4.0, 6.5], 1.2, None),
            door("garden_doors", [4.0, 12.0], 1.8, Some("binary_sensor.garden_doors")),
        ],
        windows: vec![
            win("living_back_w", [1.6, 12.0], 1.6, 1.5, 0.8, None),
            win("kitchen_back", [6.6, 12.0], 1.6, 1.2, 1.0, None),
            win("living_side", [0.0, 10.0], 1.2, 1.4, 0.8, None),
            win("kitchen_side", [8.0, 8.8], 1.2, 1.2, 1.0, Some("binary_sensor.kitchen_window")),
            // The WC has no window.
            win("boiler_window", [8.0, 1.5], 0.6, 0.6, 1.5, None),
            win("garage_window", [0.0, 2.5], 1.0, 0.5, 1.8, None),
        ],
        stairs: vec![Stairs { id: "stairs".into(), polygon: r(0.3, 6.6, 2.9, 8.2), to_level: 1, name: Some("Stairs".into()) }],
        emitters: vec![
            // One water underfloor circuit in the slab, charged overnight on the cheap tariff.
            ufh("ufh_living", "Living floor heating", "living", r(0.2, 6.7, 7.8, 11.8)),
            ufh("ufh_corridor", "Corridor floor heating", "corridor", r(0.2, 5.2, 5.1, 6.3)),
            ufh("ufh_entrance", "Entrance floor heating", "entrance", r(3.2, 0.2, 4.8, 2.5)),
            ufh("ufh_utility", "Boiler room floor heating", "utility", r(5.5, 0.5, 7.8, 2.6)),
            ufh("ufh_wc", "WC floor heating", "wc", r(5.5, 3.0, 7.8, 5.1)),
            rad("rad_living_sofa", "living", [0.0, 10.0], 1.2, Some("climate.living_radiator_sofa")),
            rad("rad_living_garden", "living", [1.6, 12.0], 1.4, Some("climate.living_radiator_garden")),
            rad("rad_entrance", "entrance", [3.0, 1.4], 0.8, Some("climate.entrance_radiator")),
            rad("rad_corridor", "corridor", [0.0, 5.75], 0.8, Some("climate.corridor_radiator")),
        ],
        equipment: vec![],
    };
    let first = Floor {
        id: "first".into(),
        name: "Floor 2".into(),
        level: 1,
        height_m: 2.9,
        rooms: vec![
            room("balcony", "Balcony", "balcony", "balcony", r(0.0, 0.0, 3.0, 1.4)),
            room("master", "Master bedroom", "master", "bedroom", r(0.0, 1.4, 4.4, 5.7)),
            room("bed2", "Bedroom 2", "bed2", "bedroom", r(4.6, 0.4, 8.0, 5.4)),
            // Sketch rect [2.9, 5.7, 4.8, 8.6], trimmed where the secondary bathroom and bedroom 4 overlap it.
            room("hall2", "Landing", "hall2", "landing", vec![[2.9, 5.7], [4.8, 5.7], [4.8, 6.8], [4.6, 6.8], [4.6, 8.6], [4.3, 8.6], [4.3, 8.0], [2.9, 8.0]]),
            room("bath_sec", "Secondary bathroom", "bath_sec", "bathroom", r(0.0, 8.0, 4.3, 12.0)),
            room("bed4", "Bedroom 4", "bed4", "bedroom", r(4.6, 6.8, 8.0, 12.0)),
            // Not drawn in the sketch; position confirmed by the user: between landing, bedroom 2 and bedroom 4.
            room("bath2", "Bathroom", "bath2", "bathroom", r(4.8, 5.4, 8.0, 6.8)),
        ],
        doors: vec![
            door("balcony_door", [1.5, 1.4], 0.9, Some("binary_sensor.balcony_door")),
            door("master_door", [3.6, 5.7], 0.9, None),
            door("bed2_door", [5.2, 5.4], 0.8, None),
            door("bath_sec_door", [3.6, 8.0], 0.9, None),
            door("bed4_door", [4.6, 7.6], 0.8, None),
            door("bath2_door", [4.8, 6.2], 0.8, None),
        ],
        windows: vec![
            win("master_side", [0.0, 3.6], 1.2, 1.4, 0.8, Some("binary_sensor.bedroom_window")),
            win("bed2_front", [6.3, 0.4], 1.4, 1.4, 0.8, None),
            win("bed2_side", [8.0, 3.0], 1.2, 1.4, 0.8, None),
            win("bath_sec_back", [2.2, 12.0], 1.4, 1.4, 0.8, None),
            win("bath_sec_side", [0.0, 10.0], 1.0, 1.2, 0.9, None),
            win("bed4_back", [6.3, 12.0], 1.4, 1.4, 0.8, None),
            win("bed4_side", [8.0, 9.4], 1.0, 1.2, 0.9, None),
            win("bath2_window", [8.0, 6.1], 0.6, 0.8, 1.4, Some("binary_sensor.bathroom_window")),
        ],
        stairs: vec![Stairs { id: "stairs_top".into(), polygon: r(0.3, 5.9, 2.9, 7.9), to_level: 0, name: Some("Stairs".into()) }],
        emitters: vec![
            rad("rad_master", "master", [0.0, 3.6], 1.2, Some("climate.master_bedroom_radiator")),
            rad("rad_bed2", "bed2", [6.3, 0.4], 1.2, Some("climate.bedroom_2_radiator")),
            rad("rad_bath_sec", "bath_sec", [2.2, 12.0], 1.0, Some("climate.secondary_bathroom_radiator")),
            // Power unknown: assumed 150 W/m² × 5 m² patch in the middle of the room = 0.75 kW.
            Emitter {
                id: "bath_sec_mat".into(),
                kind: EmitterKind::Mat,
                name: Some("Secondary bathroom floor mat".into()),
                room_id: Some("bath_sec".into()),
                polygon: Some(rect(0.9, 9.0, 2.5, 2.0)),
                entity_id: Some("switch.secondary_bathroom_floor_mat".into()),
                w_per_m2: Some(150.0),
                assumed: true,
                ..Default::default()
            },
            rad("rad_bed4", "bed4", [6.3, 12.0], 1.0, Some("climate.bedroom_4_radiator")),
            rad("rad_landing", "hall2", [2.9, 6.8], 0.6, Some("climate.landing_radiator")),
            rad("rad_bath", "bath2", [6.4, 6.8], 0.5, Some("climate.bathroom_radiator")),
            // 150 W/m² over the bathroom floor (heating falls back to 5 m² without a plan).
            Emitter {
                id: "bath_mat".into(),
                kind: EmitterKind::Mat,
                name: Some("Bathroom floor mat".into()),
                room_id: Some("bath2".into()),
                entity_id: Some("switch.bathroom_floor_mat".into()),
                w_per_m2: Some(150.0),
                ..Default::default()
            },
        ],
        equipment: vec![],
    };
    HousePlan {
        version: VERSION,
        north_deg: 0.0,
        floors: vec![ground, first],
        placements: vec![
            // heating (entities from the heating demo; zone id = room id)
            place("switch.boiler_stage_1", "ground", 7.5, 1.0, 1.6),
            place("switch.boiler_stage_2", "ground", 7.5, 1.2, 1.6),
            place("switch.boiler_stage_3", "ground", 7.5, 1.4, 1.6),
            place("switch.floor_1_underfloor_valve", "ground", 7.2, 2.5, 0.4),
            place("sensor.boiler_room_temperature", "ground", 6.0, 0.8, 1.5),
            place("sensor.house_power", "ground", 7.8, 0.7, 1.6),
            place("climate.living_radiator_sofa", "ground", 0.15, 10.0, 0.6),
            place("climate.living_radiator_garden", "ground", 1.6, 11.85, 0.6),
            place("sensor.living_air_temperature", "ground", 5.0, 7.0, 1.5),
            place("sensor.living_radiator_shelf_temperature", "ground", 0.3, 9.0, 1.0),
            place("sensor.living_floor_temperature", "ground", 3.0, 9.5, 0.05),
            place("climate.corridor_radiator", "ground", 0.15, 5.75, 0.6),
            place("sensor.corridor_temperature", "ground", 4.9, 5.6, 1.5),
            place("climate.entrance_radiator", "ground", 3.15, 1.4, 0.6),
            place("sensor.entrance_temperature", "ground", 4.8, 2.0, 1.5),
            place("sensor.wc_temperature", "ground", 5.6, 4.8, 1.5),
            place("climate.master_bedroom_radiator", "first", 0.15, 3.6, 0.6),
            place("sensor.master_bedroom_temperature", "first", 3.8, 2.0, 1.5),
            place("climate.bedroom_2_radiator", "first", 6.3, 0.55, 0.6),
            place("sensor.bedroom_2_temperature", "first", 5.0, 4.8, 1.5),
            place("climate.secondary_bathroom_radiator", "first", 2.2, 11.85, 0.6),
            place("sensor.secondary_bathroom_temperature", "first", 3.8, 8.6, 1.5),
            place("switch.secondary_bathroom_floor_mat", "first", 0.3, 8.4, 1.2),
            place("sensor.secondary_bathroom_floor_mat_power", "first", 0.3, 8.5, 1.2),
            place("sensor.secondary_bathroom_floor_temperature", "first", 2.15, 10.0, 0.02),
            place("climate.bedroom_4_radiator", "first", 6.3, 11.85, 0.6),
            place("sensor.bedroom_4_temperature", "first", 5.0, 7.4, 1.5),
            place("climate.landing_radiator", "first", 3.05, 6.8, 0.6),
            place("sensor.landing_temperature", "first", 4.5, 6.0, 2.4),
            place("climate.bathroom_radiator", "first", 6.4, 6.65, 0.6),
            place("switch.bathroom_floor_mat", "first", 5.0, 5.6, 1.2),
            place("sensor.bathroom_floor_mat_power", "first", 5.0, 5.7, 1.2),
            place("sensor.bathroom_air_temperature", "first", 7.6, 5.8, 1.5),
            place("sensor.bathroom_floor_temperature", "first", 6.4, 6.1, 0.02),
            // doors / windows / security
            place("binary_sensor.entrance_door", "ground", 4.0, 0.15, 2.0),
            place("lock.front_door", "ground", 4.0, 0.15, 1.0),
            place("cover.garage_door", "ground", 1.5, 0.15, 2.4),
            place("camera.entrance", "ground", 4.9, 0.1, 2.5),
            place("binary_sensor.hallway_motion", "ground", 3.2, 2.5, 2.4),
            place("binary_sensor.smoke_landing", "first", 3.8, 6.8, 2.6),
            // Wi-Fi sensing (ESPectre CSI nodes, integrations/wifi_sensing/demo.rs)
            place("binary_sensor.living_csi_motion", "ground", 7.6, 7.0, 1.0),
            place("binary_sensor.corridor_csi_motion", "ground", 2.5, 5.2, 1.0),
            place("binary_sensor.master_bedroom_csi_motion", "first", 4.2, 1.6, 1.0),
            place("binary_sensor.bedroom_2_csi_motion", "first", 7.7, 4.0, 1.0),
            place("binary_sensor.bedroom_4_csi_motion", "first", 7.7, 11.6, 1.0),
            // lights + media + network + appliances
            place("light.ceiling_light", "ground", 2.6, 10.0, 2.6),
            place("light.floor_lamp", "ground", 0.6, 11.4, 1.6),
            place("light.kitchen_spots", "ground", 6.6, 9.0, 2.6),
            place("light.bedside", "first", 0.6, 2.2, 0.7),
            place("media_player.living_room_tv", "ground", 2.6, 11.85, 1.1),
            place("media_player.kitchen_speaker", "ground", 7.6, 10.5, 1.0),
            place("sensor.wifi_router", "ground", 5.0, 5.6, 0.4),
            place("sensor.wifi_ap_upstairs", "first", 3.8, 7.4, 2.6),
            place("switch.washing_machine", "ground", 6.0, 2.5, 0.5),
            place("switch.coffee_machine", "ground", 7.7, 11.3, 1.0),
            place("cover.living_room_blinds", "ground", 1.6, 11.9, 2.3),
        ],
        heat_source: Some(HeatSource {
            name: "Electric boiler".into(),
            kind: "electric_boiler".into(),
            floor_id: "ground".into(),
            at: [7.5, 1.2],
            entity_id: Some("switch.boiler_stage_1".into()),
            power_entity: Some("sensor.heating_power".into()),
            angle_deg: None,
        }),
    }
}
