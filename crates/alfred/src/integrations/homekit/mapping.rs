//! Entity → HAP accessory mapping (like HA's `homekit` type_* modules):
//! which service an entity becomes, how its state reads as characteristic
//! values, and how controller writes turn into service calls.

use super::model::{category as cat, ch, info_service, svc, Accessory, Bind, Char, Format, Service, EV, PR, PW};
use crate::core::features as f;
use crate::core::{Hub, State};
use crate::integrations::light::color::{kelvin_to_mired, mired_to_kelvin, rgb_to_hs_exact};
use serde_json::{json, Map, Value};

/// A service call produced by a controller write.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub domain: String,
    pub service: String,
    pub entity_id: String,
    pub data: Map<String, Value>,
}

fn call(domain: &str, service: &str, entity_id: &str, data: Value) -> Call {
    Call { domain: domain.into(), service: service.into(), entity_id: entity_id.into(), data: data.as_object().cloned().unwrap_or_default() }
}

/// Kinds that need their own accessory server ("accessory mode") to show up in Apple Home.
pub const ACCESSORY_ONLY: &[&str] = &["tv", "remote_tv"];

fn features(s: &State) -> u64 {
    s.attr_f64("supported_features").unwrap_or(0.0) as u64
}

fn device_class(s: &State) -> &str {
    s.attributes.get("device_class").and_then(Value::as_str).unwrap_or("")
}

fn str_list(s: &State, key: &str) -> Vec<String> {
    s.attributes.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn is_tv_player(s: &State) -> bool {
    s.domain() == "media_player" && device_class(s) == "tv"
}

/// Media player of the same device (TV) for a remote entity, or the remote of a TV.
fn sibling(hub: &Hub, entity_id: &str, domain: &str) -> Option<String> {
    let dev = hub.registry.entity(entity_id)?.device_id?;
    let mut ids = hub.registry.entities_of_device(&dev);
    ids.sort();
    ids.into_iter().find(|id| id.starts_with(&format!("{domain}.")) && id != entity_id)
}

/// Domains whose every entity is sensitive in HomeKit (see [`sensitive`]): naming one in
/// `include_domains` is an explicit opt-in.
pub const SENSITIVE_DOMAINS: &[&str] = &["lock", "alarm_control_panel", "valve", "script", "scene"];

/// Accessories that open the house, disarm it, open a valve (the hub's own table of
/// sensitive actions, [`crate::auth::perm::sensitive`]) or run arbitrary actions (scripts,
/// scenes). Everyone in the Apple Home controls them, without Alfred's step-up: exposed
/// only when the admin opts in ([`Filter::explicit`]); writes need a "HomeKit acts as" user.
pub fn sensitive(s: &State) -> bool {
    matches!(s.domain(), "script" | "scene") || crate::auth::perm::sensitive(&s.entity_id, "open", Some(s))
}

/// Accessory kind for an entity, `None` when it is not exposed.
pub fn kind(s: &State, hub: Option<&Hub>) -> Option<&'static str> {
    let dc = device_class(s);
    Some(match s.domain() {
        "light" => "light",
        "switch" if dc == "outlet" => "outlet",
        "switch" | "input_boolean" => "switch",
        "fan" => "fan",
        "cover" if matches!(dc, "garage" | "gate") => "garage",
        "cover" => "covering",
        "lock" => "lock",
        "climate" => "thermostat",
        "sensor" => match dc {
            "temperature" => "temperature",
            "humidity" => "humidity",
            "illuminance" => "light_sensor",
            "carbon_dioxide" => "co2",
            "aqi" | "pm25" | "pm10" | "volatile_organic_compounds" | "nitrogen_dioxide" | "ozone" => "air_quality",
            "battery" => "battery",
            _ => return None,
        },
        "binary_sensor" => match dc {
            "motion" => "motion",
            "door" | "window" | "garage_door" | "opening" | "lock" => "contact",
            "moisture" => "leak",
            "smoke" => "smoke",
            "carbon_monoxide" | "gas" => "co",
            "battery" | "problem" | "connectivity" | "update" | "plug" | "power" | "running" => return None,
            _ => "occupancy",
        },
        "alarm_control_panel" => "security",
        "media_player" if is_tv_player(s) => "tv",
        "media_player" if features(s) & (f::media_player::TURN_ON | f::media_player::TURN_OFF) != 0 => "media_switch",
        // Remotes with activities (HA: RemoteEntityFeature.ACTIVITY) act as a TV.
        "remote" if features(s) & f::remote::ACTIVITY == 0 => return None,
        "remote" => {
            // A TV's remote is folded into the TV's Television accessory.
            if hub.is_some_and(|h| sibling(h, &s.entity_id, "media_player").and_then(|m| h.states.get(&m)).is_some_and(|m| is_tv_player(&m))) {
                return None;
            }
            "remote_tv"
        }
        "valve" => "valve",
        "button" | "input_button" | "script" | "scene" => "stateless",
        _ => return None,
    })
}

fn c(ty: &'static str, format: Format, perms: u8, role: &'static str) -> Char {
    Char::new(ty, format, perms, Bind::Role(role))
}

fn konst(ty: &'static str, format: Format, v: Value) -> Char {
    Char::new(ty, format, PR, Bind::Const(v))
}

const RW: u8 = PR | PW | EV;
const RO: u8 = PR | EV;

fn temp_char(ty: &'static str, role: &'static str, perms: u8, min: f64, max: f64) -> Char {
    c(ty, Format::Float, perms, role).unit("celsius").range(min, max, 0.1)
}

fn light_modes(s: &State) -> (bool, bool, bool) {
    let modes = str_list(s, "supported_color_modes");
    let color = modes.iter().any(|m| matches!(m.as_str(), "hs" | "rgb" | "rgbw" | "rgbww" | "xy"));
    let ct = modes.iter().any(|m| m == "color_temp");
    let dim = color || ct || modes.iter().any(|m| m != "onoff") || (modes.is_empty() && s.attributes.contains_key("brightness"));
    (dim, color, ct)
}

fn mired_range(s: &State) -> (f64, f64) {
    let min_k = s.attr_f64("min_color_temp_kelvin").unwrap_or(2000.0).max(1000.0);
    let max_k = s.attr_f64("max_color_temp_kelvin").unwrap_or(6500.0).max(min_k + 1.0);
    let (lo, hi) = (kelvin_to_mired(max_k).round().max(50.0), kelvin_to_mired(min_k).round().min(1000.0));
    // A device reporting absurd kelvin limits must not yield lo > hi.
    (lo.min(hi), hi.max(lo))
}

fn thermo_range(s: &State) -> (f64, f64) {
    let to_c = |v: f64| if is_fahrenheit(s) { f_to_c(v) } else { v };
    let lo = s.attr_f64("min_temp").map(to_c).unwrap_or(7.0);
    let hi = s.attr_f64("max_temp").map(to_c).unwrap_or(35.0);
    (lo.min(hi - 1.0), hi)
}

/// HAP valid values of TargetHeatingCoolingState from `hvac_modes`.
fn hvac_valid(s: &State) -> Vec<u8> {
    let modes = str_list(s, "hvac_modes");
    let mut v = vec![];
    let has = |m: &str| modes.iter().any(|x| x == m);
    if has("off") {
        v.push(0);
    }
    if has("heat") {
        v.push(1);
    }
    if has("cool") {
        v.push(2);
    }
    if has("heat_cool") || has("auto") {
        v.push(3);
    }
    if v.is_empty() {
        v = vec![0, 1];
    }
    v
}

/// Build the accessory for an entity (`aid` assigned by the bridge).
pub fn build(aid: u64, s: &State, hub: Option<&Hub>, firmware: &str) -> Option<Accessory> {
    let kind = kind(s, hub)?;
    let name = s.name();
    let (manufacturer, model) = hub
        .and_then(|h| h.registry.entity(&s.entity_id)?.device_id.and_then(|d| h.registry.device(&d)))
        .map(|d| (d.manufacturer.unwrap_or_else(|| "Alfred".into()), d.model.unwrap_or_else(|| s.domain().to_owned())))
        .unwrap_or_else(|| ("Alfred".into(), s.domain().to_owned()));
    let mut services = vec![info_service(&name, &manufacturer, &model, &s.entity_id, firmware)];
    let fs = features(s);
    let mut remote = None;
    let mut sources = vec![];
    let category = match kind {
        "light" => {
            let (dim, color, ct) = light_modes(s);
            let mut chars = vec![c(ch::ON, Format::Bool, RW, "on")];
            if dim {
                chars.push(c(ch::BRIGHTNESS, Format::Int, RW, "brightness").unit("percentage").range(0.0, 100.0, 1.0));
            }
            if color {
                chars.push(c(ch::HUE, Format::Float, RW, "hue").unit("arcdegrees").range(0.0, 360.0, 1.0));
                chars.push(c(ch::SATURATION, Format::Float, RW, "saturation").unit("percentage").range(0.0, 100.0, 1.0));
            }
            if ct {
                let (lo, hi) = mired_range(s);
                chars.push(c(ch::COLOR_TEMPERATURE, Format::U32, RW, "color_temp").range(lo, hi, 1.0));
            }
            services.push(Service::new(svc::LIGHTBULB, chars).primary());
            cat::LIGHTBULB
        }
        "switch" | "media_switch" | "stateless" => {
            services.push(Service::new(svc::SWITCH, vec![c(ch::ON, Format::Bool, RW, "on")]).primary());
            if kind == "stateless" {
                cat::PROGRAMMABLE_SWITCH
            } else {
                cat::SWITCH
            }
        }
        "outlet" => {
            services.push(Service::new(svc::OUTLET, vec![c(ch::ON, Format::Bool, RW, "on"), c(ch::OUTLET_IN_USE, Format::Bool, RO, "on")]).primary());
            cat::OUTLET
        }
        "fan" => {
            let mut chars = vec![c(ch::ACTIVE, Format::U8, RW, "active").range(0.0, 1.0, 1.0).valid(&[0, 1])];
            if fs & f::fan::SET_SPEED != 0 || s.attributes.contains_key("percentage") {
                let step = s.attr_f64("percentage_step").filter(|x| *x > 0.0).unwrap_or(1.0);
                chars.push(c(ch::ROTATION_SPEED, Format::Float, RW, "speed").unit("percentage").range(0.0, 100.0, step));
            }
            if fs & f::fan::DIRECTION != 0 {
                chars.push(c(ch::ROTATION_DIRECTION, Format::Int, RW, "direction").range(0.0, 1.0, 1.0).valid(&[0, 1]));
            }
            if fs & f::fan::OSCILLATE != 0 {
                chars.push(c(ch::SWING_MODE, Format::U8, RW, "oscillate").range(0.0, 1.0, 1.0).valid(&[0, 1]));
            }
            services.push(Service::new(svc::FAN, chars).primary());
            cat::FAN
        }
        "garage" => {
            services.push(
                Service::new(
                    svc::GARAGE_DOOR,
                    vec![
                        c(ch::CURRENT_DOOR_STATE, Format::U8, RO, "door_current").range(0.0, 4.0, 1.0),
                        c(ch::TARGET_DOOR_STATE, Format::U8, RW, "door_target").range(0.0, 1.0, 1.0).valid(&[0, 1]),
                        Char::new(ch::OBSTRUCTION, Format::Bool, RO, Bind::Const(json!(false))),
                    ],
                )
                .primary(),
            );
            cat::GARAGE_DOOR
        }
        "covering" => {
            services.push(
                Service::new(
                    svc::WINDOW_COVERING,
                    vec![
                        c(ch::CURRENT_POSITION, Format::U8, RO, "position").unit("percentage").range(0.0, 100.0, 1.0),
                        c(ch::TARGET_POSITION, Format::U8, RW, "target_position").unit("percentage").range(
                            0.0,
                            100.0,
                            if fs & f::cover::SET_POSITION != 0 { 1.0 } else { 100.0 },
                        ),
                        c(ch::POSITION_STATE, Format::U8, RO, "position_state").range(0.0, 2.0, 1.0),
                    ],
                )
                .primary(),
            );
            cat::WINDOW_COVERING
        }
        "lock" => {
            services.push(
                Service::new(
                    svc::LOCK,
                    vec![
                        c(ch::LOCK_CURRENT, Format::U8, RO, "lock_current").range(0.0, 3.0, 1.0),
                        c(ch::LOCK_TARGET, Format::U8, RW, "lock_target").range(0.0, 1.0, 1.0).valid(&[0, 1]),
                    ],
                )
                .primary(),
            );
            cat::DOOR_LOCK
        }
        "thermostat" => {
            let (lo, hi) = thermo_range(s);
            let mut chars = vec![
                c(ch::CURRENT_HC, Format::U8, RO, "hc_current").range(0.0, 2.0, 1.0),
                c(ch::TARGET_HC, Format::U8, RW, "hc_target").range(0.0, 3.0, 1.0).valid(&hvac_valid(s)),
                temp_char(ch::CURRENT_TEMPERATURE, "current_temp", RO, -270.0, 100.0),
                temp_char(ch::TARGET_TEMPERATURE, "target_temp", RW, lo, hi),
                c(ch::DISPLAY_UNITS, Format::U8, RW, "units").range(0.0, 1.0, 1.0).valid(&[0, 1]),
            ];
            if fs & f::climate::TARGET_TEMPERATURE_RANGE != 0 {
                chars.push(temp_char(ch::COOLING_THRESHOLD, "temp_high", RW, lo, hi));
                chars.push(temp_char(ch::HEATING_THRESHOLD, "temp_low", RW, lo, hi));
            }
            if s.attributes.contains_key("current_humidity") {
                chars.push(c(ch::CURRENT_HUMIDITY, Format::Float, RO, "humidity").unit("percentage").range(0.0, 100.0, 1.0));
            }
            services.push(Service::new(svc::THERMOSTAT, chars).primary());
            cat::THERMOSTAT
        }
        "temperature" => {
            services.push(Service::new(svc::TEMPERATURE, vec![temp_char(ch::CURRENT_TEMPERATURE, "state_temp", RO, -270.0, 100.0)]).primary());
            cat::SENSOR
        }
        "humidity" => {
            services.push(
                Service::new(svc::HUMIDITY, vec![c(ch::CURRENT_HUMIDITY, Format::Float, RO, "state_num").unit("percentage").range(0.0, 100.0, 1.0)]).primary(),
            );
            cat::SENSOR
        }
        "light_sensor" => {
            services.push(
                Service::new(svc::LIGHT_SENSOR, vec![c(ch::LIGHT_LEVEL, Format::Float, RO, "lux").unit("lux").range(0.0001, 100000.0, 0.0001)]).primary(),
            );
            cat::SENSOR
        }
        "co2" => {
            services.push(
                Service::new(
                    svc::CO2_SENSOR,
                    vec![
                        c(ch::CO2_DETECTED, Format::U8, RO, "co2_detected").range(0.0, 1.0, 1.0),
                        c(ch::CO2_LEVEL, Format::Float, RO, "state_num").range(0.0, 100000.0, 1.0),
                    ],
                )
                .primary(),
            );
            cat::SENSOR
        }
        "air_quality" => {
            let mut chars = vec![c(ch::AIR_QUALITY, Format::U8, RO, "air_quality").range(0.0, 5.0, 1.0)];
            if device_class(s) == "pm25" {
                chars.push(c(ch::PM25, Format::Float, RO, "state_num").range(0.0, 1000.0, 1.0));
            }
            services.push(Service::new(svc::AIR_QUALITY, chars).primary());
            cat::SENSOR
        }
        "battery" => {
            services.push(
                Service::new(
                    svc::BATTERY,
                    vec![
                        c(ch::BATTERY_LEVEL, Format::U8, RO, "state_num").unit("percentage").range(0.0, 100.0, 1.0),
                        Char::new(ch::CHARGING_STATE, Format::U8, RO, Bind::Const(json!(2))).range(0.0, 2.0, 1.0),
                        c(ch::LOW_BATTERY, Format::U8, RO, "low_battery").range(0.0, 1.0, 1.0),
                    ],
                )
                .primary(),
            );
            cat::SENSOR
        }
        "motion" => {
            services.push(Service::new(svc::MOTION, vec![c(ch::MOTION_DETECTED, Format::Bool, RO, "on")]).primary());
            cat::SENSOR
        }
        "contact" | "occupancy" | "leak" | "smoke" | "co" => {
            let (sv, ty) = match kind {
                "contact" => (svc::CONTACT, ch::CONTACT_STATE),
                "occupancy" => (svc::OCCUPANCY, ch::OCCUPANCY_DETECTED),
                "leak" => (svc::LEAK, ch::LEAK_DETECTED),
                "smoke" => (svc::SMOKE, ch::SMOKE_DETECTED),
                _ => (svc::CO_SENSOR, ch::CO_DETECTED),
            };
            services.push(Service::new(sv, vec![c(ty, Format::U8, RO, "on_u8").range(0.0, 1.0, 1.0)]).primary());
            cat::SENSOR
        }
        "security" => {
            services.push(
                Service::new(
                    svc::SECURITY_SYSTEM,
                    vec![
                        c(ch::SECURITY_CURRENT, Format::U8, RO, "alarm_current").range(0.0, 4.0, 1.0),
                        c(ch::SECURITY_TARGET, Format::U8, RW, "alarm_target").range(0.0, 3.0, 1.0).valid(&[0, 1, 2, 3]),
                    ],
                )
                .primary(),
            );
            cat::ALARM_SYSTEM
        }
        "valve" => {
            let vt = match device_class(s) {
                "water" => 1,
                _ => 0,
            };
            services.push(
                Service::new(
                    svc::VALVE,
                    vec![
                        c(ch::ACTIVE, Format::U8, RW, "active").range(0.0, 1.0, 1.0).valid(&[0, 1]),
                        c(ch::IN_USE, Format::U8, RO, "active").range(0.0, 1.0, 1.0),
                        Char::new(ch::VALVE_TYPE, Format::U8, RO, Bind::Const(json!(vt))).range(0.0, 3.0, 1.0),
                    ],
                )
                .primary(),
            );
            if vt == 1 {
                cat::SPRINKLER
            } else {
                cat::FAUCET
            }
        }
        "tv" | "remote_tv" => {
            if kind == "tv" {
                remote = hub.and_then(|h| sibling(h, &s.entity_id, "remote"));
                sources = str_list(s, "source_list");
            } else {
                remote = Some(s.entity_id.clone());
                sources = str_list(s, "activity_list");
            }
            sources.truncate(40);
            let mut tv = Service::new(
                svc::TELEVISION,
                vec![
                    c(ch::ACTIVE, Format::U8, RW, "active").range(0.0, 1.0, 1.0).valid(&[0, 1]),
                    c(ch::ACTIVE_IDENTIFIER, Format::U32, RW, "active_identifier").range(0.0, sources.len() as f64, 1.0),
                    Char::new(ch::CONFIGURED_NAME, Format::Str, RO, Bind::Const(json!(name.chars().take(64).collect::<String>()))),
                    Char::new(ch::SLEEP_DISCOVERY, Format::U8, RO, Bind::Const(json!(1))).range(0.0, 1.0, 1.0),
                    c(ch::REMOTE_KEY, Format::U8, PW, "remote_key").range(0.0, 16.0, 1.0),
                    c(ch::POWER_MODE_SELECTION, Format::U8, PW, "settings").range(0.0, 1.0, 1.0),
                ],
            )
            .primary();
            let mut extra = vec![];
            for (i, src) in sources.iter().enumerate() {
                let up = src.to_ascii_uppercase();
                let ty = if up.contains("HDMI") {
                    3
                } else if up.contains("TV") || up.contains("TUNER") {
                    2
                } else if up.contains("AV") || up.contains("COMPONENT") {
                    4
                } else {
                    10
                };
                extra.push(Service::new(
                    svc::INPUT_SOURCE,
                    vec![
                        konst(ch::CONFIGURED_NAME, Format::Str, json!(src.chars().take(64).collect::<String>())),
                        Char::new(ch::INPUT_SOURCE_TYPE, Format::U8, RO, Bind::Const(json!(ty))).range(0.0, 10.0, 1.0),
                        Char::new(ch::IS_CONFIGURED, Format::U8, RO, Bind::Const(json!(1))).range(0.0, 1.0, 1.0),
                        Char::new(ch::CURRENT_VISIBILITY, Format::U8, RO, Bind::Const(json!(0))).range(0.0, 3.0, 1.0),
                        konst(ch::IDENTIFIER, Format::U32, json!(i + 1)),
                        konst(ch::NAME, Format::Str, json!(src.chars().take(64).collect::<String>())),
                    ],
                ));
            }
            if kind == "tv" && fs & (f::media_player::VOLUME_STEP | f::media_player::VOLUME_SET | f::media_player::VOLUME_MUTE) != 0 {
                let absolute = fs & f::media_player::VOLUME_SET != 0;
                let mut chars = vec![
                    c(ch::MUTE, Format::Bool, RW, "mute"),
                    Char::new(ch::ACTIVE, Format::U8, RO, Bind::Const(json!(1))).range(0.0, 1.0, 1.0),
                    Char::new(ch::VOLUME_CONTROL_TYPE, Format::U8, RO, Bind::Const(json!(if absolute { 3 } else { 1 }))).range(0.0, 3.0, 1.0),
                    c(ch::VOLUME_SELECTOR, Format::U8, PW, "volume_selector").range(0.0, 1.0, 1.0),
                ];
                if absolute {
                    chars.push(c(ch::VOLUME, Format::U8, RW, "volume").unit("percentage").range(0.0, 100.0, 1.0));
                }
                extra.push(Service::new(svc::TELEVISION_SPEAKER, chars));
            }
            // Services: info (0), television (1), extras (2..) linked from the TV.
            tv.links = (2..2 + extra.len()).collect();
            services.push(tv);
            services.extend(extra);
            cat::TELEVISION
        }
        _ => return None,
    };
    let mut acc = Accessory { aid, entity_id: Some(s.entity_id.clone()), kind, category, services, remote, sources };
    acc.assign_iids();
    Some(acc)
}

/// The bridge accessory itself (aid 1).
pub fn bridge_accessory(name: &str, serial: &str, firmware: &str) -> Accessory {
    let mut acc = Accessory {
        aid: 1,
        entity_id: None,
        kind: "bridge",
        category: cat::BRIDGE,
        services: vec![
            info_service(name, "Alfred", "Alfred HomeKit Bridge", serial, firmware),
            Service::new(svc::PROTOCOL_INFORMATION, vec![konst(ch::VERSION, Format::Str, json!("1.1.0"))]),
        ],
        remote: None,
        sources: vec![],
    };
    acc.assign_iids();
    acc
}

/// Whether the entity's temperatures are in °F: `unit_of_measurement`, or a
/// climate's `temperature_unit` when it has no unit of measurement.
fn is_fahrenheit(s: &State) -> bool {
    let unit = |k: &str| s.attributes.get(k).and_then(Value::as_str).filter(|u| !u.is_empty());
    unit("unit_of_measurement").or_else(|| unit("temperature_unit")).is_some_and(|u| u.contains('F'))
}

fn f_to_c(f: f64) -> f64 {
    (f - 32.0) * 5.0 / 9.0
}

fn c_to_f(c: f64) -> f64 {
    c * 9.0 / 5.0 + 32.0
}

fn temp_attr(s: &State, key: &str) -> Option<f64> {
    let v = s.attr_f64(key)?;
    Some(if is_fahrenheit(s) { f_to_c(v) } else { v })
}

fn is_on(s: &State) -> bool {
    match s.domain() {
        "media_player" => !matches!(s.state.as_str(), "off" | "standby" | "unavailable" | "unknown"),
        "cover" | "valve" => matches!(s.state.as_str(), "open" | "opening"),
        _ => s.state == "on",
    }
}

fn hs(s: &State) -> Option<(f64, f64)> {
    if let Some(a) = s.attributes.get("hs_color").and_then(Value::as_array) {
        if let (Some(h), Some(sat)) = (a.first().and_then(Value::as_f64), a.get(1).and_then(Value::as_f64)) {
            return Some((h, sat));
        }
    }
    let a = s.attributes.get("rgb_color").and_then(Value::as_array)?;
    let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
    (v.len() >= 3).then(|| rgb_to_hs_exact([v[0], v[1], v[2]]))
}

fn alarm_index(state: &str) -> Option<u8> {
    match state {
        "armed_home" | "armed_custom_bypass" => Some(0),
        "armed_away" | "armed_vacation" => Some(1),
        "armed_night" => Some(2),
        "disarmed" => Some(3),
        _ => None,
    }
}

/// Current value of a role for an entity state (before `Char::coerce`).
pub fn read(acc: &Accessory, role: &str, s: &State) -> Value {
    let st = s.state.as_str();
    match role {
        "on" => json!(if acc.kind == "stateless" { false } else { is_on(s) }),
        "on_u8" => json!(u8::from(is_on(s))),
        "active" => json!(u8::from(is_on(s))),
        "brightness" => {
            let b = s.attr_f64("brightness").unwrap_or(0.0);
            let pct = (b * 100.0 / 255.0).round();
            json!(if is_on(s) {
                pct.max(1.0)
            } else if pct > 0.0 {
                pct
            } else {
                100.0
            })
        }
        "hue" => json!(hs(s).map_or(0.0, |x| x.0)),
        "saturation" => json!(hs(s).map_or(0.0, |x| x.1)),
        "color_temp" => {
            let (lo, hi) = mired_range(s);
            json!(s.attr_f64("color_temp_kelvin").filter(|k| *k > 0.0).map_or(lo, |k| crate::integrations::clamp_between(kelvin_to_mired(k).round(), lo, hi)))
        }
        "speed" => json!(if is_on(s) { s.attr_f64("percentage").unwrap_or(100.0) } else { 0.0 }),
        "direction" => json!(i32::from(s.attributes.get("direction").and_then(Value::as_str) == Some("reverse"))),
        "oscillate" => json!(u8::from(s.attributes.get("oscillating").and_then(Value::as_bool) == Some(true))),
        "door_current" => json!(match st {
            "open" => 0,
            "closed" => 1,
            "opening" => 2,
            "closing" => 3,
            _ => 4,
        }),
        "door_target" => json!(u8::from(matches!(st, "closed" | "closing"))),
        "position" => json!(s.attr_f64("current_position").unwrap_or(if st == "closed" { 0.0 } else { 100.0 })),
        "target_position" => json!(match st {
            "opening" => 100.0,
            "closing" => 0.0,
            _ => s.attr_f64("current_position").unwrap_or(if st == "closed" { 0.0 } else { 100.0 }),
        }),
        "position_state" => json!(match st {
            "closing" => 0,
            "opening" => 1,
            _ => 2,
        }),
        "lock_current" => json!(match st {
            "locked" => 1,
            "unlocked" | "open" | "opening" => 0,
            "jammed" => 2,
            "locking" => 0,
            "unlocking" => 1,
            _ => 3,
        }),
        "lock_target" => json!(u8::from(matches!(st, "locked" | "locking" | "jammed"))),
        "hc_current" => json!(match s.attributes.get("hvac_action").and_then(Value::as_str) {
            Some("heating" | "preheating") => 1,
            Some("cooling") => 2,
            Some(_) => 0,
            None => match st {
                "heat" => 1,
                "cool" => 2,
                _ => 0,
            },
        }),
        "hc_target" => {
            let valid = hvac_valid(s);
            let v = match st {
                "off" => 0,
                "heat" => 1,
                "cool" => 2,
                "heat_cool" | "auto" => 3,
                _ if valid.contains(&3) => 3,
                _ => 0,
            };
            json!(if valid.contains(&v) { v } else { valid[0] })
        }
        "current_temp" => json!(temp_attr(s, "current_temperature").unwrap_or(0.0)),
        "target_temp" => {
            let t = temp_attr(s, "temperature").or_else(|| Some((temp_attr(s, "target_temp_low")? + temp_attr(s, "target_temp_high")?) / 2.0));
            json!(t.unwrap_or_else(|| thermo_range(s).0))
        }
        "temp_high" => json!(temp_attr(s, "target_temp_high").or_else(|| temp_attr(s, "temperature")).unwrap_or(24.0)),
        "temp_low" => json!(temp_attr(s, "target_temp_low").or_else(|| temp_attr(s, "temperature")).unwrap_or(19.0)),
        "units" => json!(u8::from(is_fahrenheit(s))),
        "humidity" => json!(s.attr_f64("current_humidity").unwrap_or(0.0)),
        "state_temp" => {
            let v = s.as_f64().unwrap_or(0.0);
            json!(if is_fahrenheit(s) { f_to_c(v) } else { v })
        }
        "state_num" => json!(s.as_f64().unwrap_or(0.0)),
        "lux" => json!(s.as_f64().unwrap_or(0.0).max(0.0001)),
        "co2_detected" => json!(u8::from(s.as_f64().unwrap_or(0.0) > 1000.0)),
        "air_quality" => {
            let Some(v) = s.as_f64() else { return json!(0) };
            let q = match device_class(s) {
                "pm25" => match v {
                    x if x <= 12.0 => 1,
                    x if x <= 35.0 => 2,
                    x if x <= 55.0 => 3,
                    x if x <= 150.0 => 4,
                    _ => 5,
                },
                // US AQI style index.
                _ => match v {
                    x if x <= 50.0 => 1,
                    x if x <= 100.0 => 2,
                    x if x <= 150.0 => 3,
                    x if x <= 200.0 => 4,
                    _ => 5,
                },
            };
            json!(q)
        }
        "low_battery" => json!(u8::from(s.as_f64().is_some_and(|v| v < 20.0))),
        "alarm_current" => json!(match st {
            "triggered" => 4,
            other => alarm_index(other).unwrap_or(3),
        }),
        "alarm_target" => json!(alarm_index(st).unwrap_or(match st {
            "triggered" => 1,
            _ => 3,
        })),
        "active_identifier" => {
            let cur = if acc.kind == "remote_tv" { "current_activity" } else { "source" };
            let cur = s.attributes.get(cur).and_then(Value::as_str).unwrap_or("");
            json!(acc.sources.iter().position(|x| x == cur).map_or(0, |i| i + 1))
        }
        "mute" => json!(s.attributes.get("is_volume_muted").and_then(Value::as_bool).unwrap_or(false)),
        "volume" => json!((s.attr_f64("volume_level").unwrap_or(0.0) * 100.0).round()),
        _ => Value::Null,
    }
}

/// RemoteKey values (HAP spec 9.120) → remote command names understood by
/// the TV integrations (webostv / samsungtv normalise them).
pub fn remote_key(k: u64) -> Option<&'static str> {
    Some(match k {
        0 => "REWIND",
        1 => "FAST_FORWARD",
        4 => "UP",
        5 => "DOWN",
        6 => "LEFT",
        7 => "RIGHT",
        8 => "ENTER",
        9 => "BACK",
        10 => "EXIT",
        15 => "INFO",
        _ => return None,
    })
}

/// Controller writes (role, coerced value) for one accessory → service calls.
/// `cur(role)` returns the latest known value (written or read) for pairing
/// partial writes (hue without saturation, one threshold …).
pub fn write(acc: &Accessory, s: &State, writes: &[(&str, Value)], cur: &dyn Fn(&str) -> Option<Value>) -> Vec<Call> {
    let id = s.entity_id.as_str();
    let domain = s.domain();
    let get = |role: &str| writes.iter().find(|(r, _)| *r == role).map(|(_, v)| v.clone());
    let num = |v: &Value| v.as_f64().unwrap_or(0.0);
    let flag = |v: &Value| v.as_bool().unwrap_or_else(|| num(v) != 0.0);
    let mut out = vec![];
    match acc.kind {
        "light" => {
            let on = get("on").map(|v| flag(&v));
            let bri = get("brightness").map(|v| num(&v));
            let hue = get("hue");
            let sat = get("saturation");
            let ct = get("color_temp");
            if on == Some(false) || bri == Some(0.0) {
                out.push(call("light", "turn_off", id, json!({})));
                return out;
            }
            let mut data = Map::new();
            if let Some(b) = bri {
                data.insert("brightness_pct".into(), json!(b.round()));
            }
            if hue.is_some() || sat.is_some() {
                let h = hue.or_else(|| cur("hue")).map_or(0.0, |v| num(&v));
                let sv = sat.or_else(|| cur("saturation")).map_or(0.0, |v| num(&v));
                data.insert("hs_color".into(), json!([h, sv]));
            } else if let Some(m) = ct.map(|v| num(&v)).filter(|m| *m > 0.0) {
                data.insert("color_temp_kelvin".into(), json!(mired_to_kelvin(m).round()));
            }
            if on == Some(true) || !data.is_empty() {
                out.push(Call { domain: "light".into(), service: "turn_on".into(), entity_id: id.into(), data });
            }
        }
        "switch" | "outlet" | "media_switch" => {
            if let Some(v) = get("on") {
                out.push(call(domain, if flag(&v) { "turn_on" } else { "turn_off" }, id, json!({})));
            }
        }
        "stateless" => {
            if get("on").is_some_and(|v| flag(&v)) {
                let svc = match domain {
                    "button" | "input_button" => "press",
                    _ => "turn_on",
                };
                out.push(call(domain, svc, id, json!({})));
            }
        }
        "fan" => {
            let active = get("active").map(|v| flag(&v));
            let speed = get("speed").map(|v| num(&v));
            if active == Some(false) || speed == Some(0.0) {
                out.push(call("fan", "turn_off", id, json!({})));
            } else {
                if let Some(p) = speed {
                    out.push(call("fan", "set_percentage", id, json!({ "percentage": p.round() })));
                } else if active == Some(true) && !is_on(s) {
                    out.push(call("fan", "turn_on", id, json!({})));
                }
                if let Some(d) = get("direction") {
                    out.push(call("fan", "set_direction", id, json!({ "direction": if num(&d) == 1.0 { "reverse" } else { "forward" } })));
                }
                if let Some(o) = get("oscillate") {
                    out.push(call("fan", "oscillate", id, json!({ "oscillating": flag(&o) })));
                }
            }
        }
        "garage" => {
            if let Some(v) = get("door_target") {
                out.push(call("cover", if num(&v) == 0.0 { "open_cover" } else { "close_cover" }, id, json!({})));
            }
        }
        "covering" => {
            if let Some(v) = get("target_position") {
                let p = num(&v).round();
                if features(s) & f::cover::SET_POSITION != 0 {
                    out.push(call("cover", "set_cover_position", id, json!({ "position": p })));
                } else {
                    out.push(call("cover", if p >= 50.0 { "open_cover" } else { "close_cover" }, id, json!({})));
                }
            }
        }
        "lock" => {
            if let Some(v) = get("lock_target") {
                out.push(call("lock", if num(&v) == 1.0 { "lock" } else { "unlock" }, id, json!({})));
            }
        }
        "thermostat" => {
            let fahrenheit = is_fahrenheit(s);
            let conv = |c: f64| if fahrenheit { (c_to_f(c) * 10.0).round() / 10.0 } else { c };
            if let Some(v) = get("hc_target") {
                let modes = str_list(s, "hvac_modes");
                let mode = match num(&v) as u8 {
                    0 => "off",
                    1 => "heat",
                    2 => "cool",
                    _ if modes.iter().any(|m| m == "heat_cool") => "heat_cool",
                    _ => "auto",
                };
                out.push(call("climate", "set_hvac_mode", id, json!({ "hvac_mode": mode })));
            }
            if let Some(t) = get("target_temp") {
                out.push(call("climate", "set_temperature", id, json!({ "temperature": conv(num(&t)) })));
            }
            let (hi, lo) = (get("temp_high"), get("temp_low"));
            if hi.is_some() || lo.is_some() {
                let hi = hi.or_else(|| cur("temp_high")).map_or(24.0, |v| num(&v));
                let lo = lo.or_else(|| cur("temp_low")).map_or(19.0, |v| num(&v));
                out.push(call("climate", "set_temperature", id, json!({ "target_temp_low": conv(lo.min(hi)), "target_temp_high": conv(hi.max(lo)) })));
            }
        }
        "security" => {
            if let Some(v) = get("alarm_target") {
                let svc = match num(&v) as u8 {
                    0 => "alarm_arm_home",
                    1 => "alarm_arm_away",
                    2 => "alarm_arm_night",
                    _ => "alarm_disarm",
                };
                out.push(call("alarm_control_panel", svc, id, json!({})));
            }
        }
        "valve" => {
            if let Some(v) = get("active") {
                out.push(call("valve", if flag(&v) { "open_valve" } else { "close_valve" }, id, json!({})));
            }
        }
        "tv" | "remote_tv" => {
            let tv_domain = if acc.kind == "tv" { "media_player" } else { "remote" };
            if let Some(v) = get("active") {
                let on = flag(&v);
                if on != is_on(s) {
                    out.push(call(tv_domain, if on { "turn_on" } else { "turn_off" }, id, json!({})));
                }
            }
            if let Some(n) = get("active_identifier").map(|v| num(&v) as usize).filter(|n| *n >= 1) {
                if let Some(src) = acc.sources.get(n - 1) {
                    if acc.kind == "tv" {
                        out.push(call("media_player", "select_source", id, json!({ "source": src })));
                    } else {
                        out.push(call("remote", "turn_on", id, json!({ "activity": src })));
                    }
                }
            }
            let send = |cmd: &str| acc.remote.as_deref().map(|r| call("remote", "send_command", r, json!({ "command": [cmd] })));
            if let Some(k) = get("remote_key").and_then(|v| v.as_u64()) {
                match (k, acc.kind) {
                    (11, "tv") => out.push(call("media_player", "media_play_pause", id, json!({}))),
                    (2, "tv") => out.push(call("media_player", "media_next_track", id, json!({}))),
                    (3, "tv") => out.push(call("media_player", "media_previous_track", id, json!({}))),
                    (11, _) => out.extend(send("PLAY")),
                    _ => out.extend(remote_key(k).and_then(send)),
                }
            }
            if get("settings").is_some() {
                out.extend(send("SETTINGS"));
            }
            if let Some(v) = get("volume_selector") {
                out.push(call("media_player", if num(&v) == 0.0 { "volume_up" } else { "volume_down" }, id, json!({})));
            }
            if let Some(v) = get("volume") {
                out.push(call("media_player", "volume_set", id, json!({ "volume_level": (num(&v) / 100.0).clamp(0.0, 1.0) })));
            }
            if let Some(v) = get("mute") {
                out.push(call("media_player", "volume_mute", id, json!({ "is_volume_muted": flag(&v) })));
            }
        }
        _ => {}
    }
    out
}

/// Entity filter (HA `entityfilter` semantics, simplified): with no includes
/// everything supported is exposed; includes (entity, domain, area) widen
/// from nothing; explicit entity includes beat excludes, explicit entity
/// excludes beat domain/area includes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
    pub include_entities: Vec<String>,
    pub exclude_entities: Vec<String>,
    pub include_areas: Vec<String>,
    pub exclude_areas: Vec<String>,
}

impl Filter {
    pub fn from_options(o: &Map<String, Value>) -> Self {
        let list = |k: &str| -> Vec<String> {
            match o.get(k) {
                Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_owned())).filter(|s| !s.is_empty()).collect(),
                Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect(),
                _ => vec![],
            }
        };
        Self {
            include_domains: list("include_domains"),
            exclude_domains: list("exclude_domains"),
            include_entities: list("include_entities"),
            exclude_entities: list("exclude_entities"),
            include_areas: list("include_areas"),
            exclude_areas: list("exclude_areas"),
        }
    }

    /// The admin chose this entity by name: listed in `include_entities`, or its domain is
    /// wholly sensitive and listed in `include_domains` (never an area, nor `cover` for a
    /// garage door). Sensitive accessories need this ([`sensitive`]).
    pub fn explicit(&self, entity_id: &str) -> bool {
        let domain = entity_id.split('.').next().unwrap_or("");
        self.include_entities.iter().any(|e| e == entity_id) || (SENSITIVE_DOMAINS.contains(&domain) && self.include_domains.iter().any(|d| d == domain))
    }

    /// `area` = area id and name of the entity (either may match).
    pub fn matches(&self, entity_id: &str, area: &[String]) -> bool {
        let domain = entity_id.split('.').next().unwrap_or("");
        let in_area = |list: &[String]| area.iter().any(|a| list.iter().any(|x| x.eq_ignore_ascii_case(a)));
        if self.include_entities.iter().any(|e| e == entity_id) {
            return true;
        }
        if self.exclude_entities.iter().any(|e| e == entity_id) {
            return false;
        }
        let includes = !self.include_domains.is_empty() || !self.include_areas.is_empty() || !self.include_entities.is_empty();
        let included = !includes || self.include_domains.iter().any(|d| d == domain) || in_area(&self.include_areas);
        included && !self.exclude_domains.iter().any(|d| d == domain) && !in_area(&self.exclude_areas)
    }
}
