//! Home Assistant MQTT discovery: config parsing (abbreviations, `~` base
//! topic), topic wildcard matching, payload → state mapping and
//! service → command payload building. Pure logic (templates need a hub).

use crate::core::{features, Attributes, Hub};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::sync::Arc;

mod climate;
mod cover;
mod fan;
mod light;
mod misc;

/// Components we turn into entities (plus `device_trigger`, which fires events).
/// `device_automation` (the topic name Zigbee2MQTT & co. use) is an alias of
/// `device_trigger`. `camera`, `alarm_control_panel`, `tag` and `notify`
/// are not handled (Zigbee2MQTT publishes none of them).
pub const COMPONENTS: &[&str] = &[
    "light",
    "switch",
    "sensor",
    "binary_sensor",
    "cover",
    "fan",
    "climate",
    "lock",
    "button",
    "number",
    "select",
    "text",
    "event",
    "update",
    "siren",
    "valve",
    "vacuum",
    "humidifier",
    "water_heater",
    "lawn_mower",
    "image",
    "scene",
    "device_trigger",
];

/// HA vacuum activities (`state` in the MQTT vacuum state JSON).
pub const VACUUM_STATES: &[&str] = &["cleaning", "docked", "paused", "idle", "returning", "error"];

/// HA lawn mower activities.
pub const LAWN_MOWER_STATES: &[&str] = &["mowing", "docked", "paused", "returning", "error"];

/// HA water heater operation modes (MQTT default `modes`).
pub const WATER_HEATER_MODES: &[&str] = &["off", "eco", "electric", "gas", "heat_pump", "high_demand", "performance"];

/// Normalise a discovery topic component (`device_automation` → `device_trigger`).
pub fn canonical_component(c: &str) -> &str {
    if c == "device_automation" {
        "device_trigger"
    } else {
        c
    }
}

/// HA `UpdateEntityFeature` / `ValveEntityFeature` / `SirenEntityFeature`.
mod feat {
    pub const UPDATE_INSTALL: u64 = 1;
    pub const UPDATE_PROGRESS: u64 = 4;
    pub const UPDATE_RELEASE_NOTES: u64 = 16;
    pub const VALVE_OPEN: u64 = 1;
    pub const VALVE_CLOSE: u64 = 2;
    pub const VALVE_SET_POSITION: u64 = 4;
    pub const VALVE_STOP: u64 = 8;
    pub const SIREN_TURN_ON: u64 = 1;
    pub const SIREN_TURN_OFF: u64 = 2;
    pub const SIREN_TONES: u64 = 4;
    pub const SIREN_VOLUME_SET: u64 = 8;
    pub const SIREN_DURATION: u64 = 16;
}

/// Common abbreviations used in discovery payloads (subset of HA's table).
static ABBREVIATIONS: &[(&str, &str)] = &[
    ("act_stat_t", "activity_state_topic"),
    ("act_val_tpl", "activity_value_template"),
    ("act_t", "action_topic"),
    ("act_tpl", "action_template"),
    ("atype", "automation_type"),
    ("avty", "availability"),
    ("avty_mode", "availability_mode"),
    ("avty_t", "availability_topic"),
    ("avty_tpl", "availability_template"),
    ("bri_cmd_t", "brightness_command_topic"),
    ("bri_cmd_tpl", "brightness_command_template"),
    ("bri_scl", "brightness_scale"),
    ("bri_stat_t", "brightness_state_topic"),
    ("bri_tpl", "brightness_template"),
    ("bri_val_tpl", "brightness_value_template"),
    ("clr_temp_cmd_t", "color_temp_command_topic"),
    ("clr_temp_cmd_tpl", "color_temp_command_template"),
    ("clr_temp_stat_t", "color_temp_state_topic"),
    ("clr_temp_tpl", "color_temp_template"),
    ("clr_temp_val_tpl", "color_temp_value_template"),
    ("clrm", "color_mode"),
    ("clrm_stat_t", "color_mode_state_topic"),
    ("clrm_val_tpl", "color_mode_value_template"),
    ("cmd_off_tpl", "command_off_template"),
    ("cmd_on_tpl", "command_on_template"),
    ("cmd_t", "command_topic"),
    ("cmd_tpl", "command_template"),
    ("curr_temp_t", "current_temperature_topic"),
    ("curr_temp_tpl", "current_temperature_template"),
    ("dev", "device"),
    ("dev_cla", "device_class"),
    ("e", "encoding"),
    ("en", "enabled_by_default"),
    ("ent_cat", "entity_category"),
    ("ent_pic", "entity_picture"),
    ("exp_aft", "expire_after"),
    ("fx_cmd_t", "effect_command_topic"),
    ("fx_cmd_tpl", "effect_command_template"),
    ("fx_list", "effect_list"),
    ("fx_stat_t", "effect_state_topic"),
    ("fx_tpl", "effect_template"),
    ("fx_val_tpl", "effect_value_template"),
    ("frc_upd", "force_update"),
    ("hs_cmd_t", "hs_command_topic"),
    ("hs_cmd_tpl", "hs_command_template"),
    ("hs_stat_t", "hs_state_topic"),
    ("hs_val_tpl", "hs_value_template"),
    ("ic", "icon"),
    ("json_attr", "json_attributes"),
    ("json_attr_t", "json_attributes_topic"),
    ("json_attr_tpl", "json_attributes_template"),
    ("max_mirs", "max_mireds"),
    ("min_mirs", "min_mireds"),
    ("max_kmw", "max_kelvin"),
    ("min_kmw", "min_kelvin"),
    ("max_temp", "max_temp"),
    ("min_temp", "min_temp"),
    ("mode_cmd_t", "mode_command_topic"),
    ("mode_cmd_tpl", "mode_command_template"),
    ("mode_stat_t", "mode_state_topic"),
    ("mode_stat_tpl", "mode_state_template"),
    ("o", "origin"),
    ("obj_id", "object_id"),
    ("def_ent_id", "default_entity_id"),
    ("off_dly", "off_delay"),
    ("on_cmd_type", "on_command_type"),
    ("ops", "options"),
    ("opt", "optimistic"),
    ("pct_cmd_t", "percentage_command_topic"),
    ("pct_cmd_tpl", "percentage_command_template"),
    ("pct_stat_t", "percentage_state_topic"),
    ("pct_val_tpl", "percentage_value_template"),
    ("pl", "payload"),
    ("pl_avail", "payload_available"),
    ("pl_cls", "payload_close"),
    ("pl_lock", "payload_lock"),
    ("pl_not_avail", "payload_not_available"),
    ("pl_off", "payload_off"),
    ("pl_on", "payload_on"),
    ("pl_open", "payload_open"),
    ("pl_prs", "payload_press"),
    ("pl_stop", "payload_stop"),
    ("pl_strt", "payload_start"),
    ("pl_paus", "payload_pause"),
    ("pl_ret", "payload_return_to_base"),
    ("pl_cln_sp", "payload_clean_spot"),
    ("pl_loc", "payload_locate"),
    ("send_cmd_t", "send_command_topic"),
    ("set_fan_spd_t", "set_fan_speed_topic"),
    ("fanspd_lst", "fan_speed_list"),
    ("pl_unlk", "payload_unlock"),
    ("pos_clsd", "position_closed"),
    ("pos_open", "position_open"),
    ("pos_t", "position_topic"),
    ("pos_tpl", "position_template"),
    ("pow_cmd_t", "power_command_topic"),
    ("pow_cmd_tpl", "power_command_template"),
    ("pr_mode_cmd_t", "preset_mode_command_topic"),
    ("pr_mode_cmd_tpl", "preset_mode_command_template"),
    ("pr_mode_stat_t", "preset_mode_state_topic"),
    ("pr_mode_val_tpl", "preset_mode_value_template"),
    ("pr_modes", "preset_modes"),
    ("ret", "retain"),
    ("rgb_cmd_t", "rgb_command_topic"),
    ("rgb_cmd_tpl", "rgb_command_template"),
    ("rgb_stat_t", "rgb_state_topic"),
    ("rgb_val_tpl", "rgb_value_template"),
    ("set_pos_t", "set_position_topic"),
    ("set_pos_tpl", "set_position_template"),
    ("spd_rng_max", "speed_range_max"),
    ("spd_rng_min", "speed_range_min"),
    ("stat_cla", "state_class"),
    ("stat_clsd", "state_closed"),
    ("stat_closing", "state_closing"),
    ("stat_jam", "state_jammed"),
    ("stat_locked", "state_locked"),
    ("stat_locking", "state_locking"),
    ("stat_off", "state_off"),
    ("stat_on", "state_on"),
    ("stat_open", "state_open"),
    ("stat_opening", "state_opening"),
    ("stat_stopped", "state_stopped"),
    ("stat_t", "state_topic"),
    ("stat_tpl", "state_template"),
    ("stat_unlocked", "state_unlocked"),
    ("stat_unlocking", "state_unlocking"),
    ("stat_val_tpl", "state_value_template"),
    ("step", "step"),
    ("stype", "subtype"),
    ("sug_dsp_prc", "suggested_display_precision"),
    ("sup_clrm", "supported_color_modes"),
    ("sup_feat", "supported_features"),
    ("t", "topic"),
    ("temp_cmd_t", "temperature_command_topic"),
    ("temp_cmd_tpl", "temperature_command_template"),
    ("temp_stat_t", "temperature_state_topic"),
    ("temp_stat_tpl", "temperature_state_template"),
    ("temp_unit", "temperature_unit"),
    ("temp_step", "temp_step"),
    ("curr_hum_t", "current_humidity_topic"),
    ("curr_hum_tpl", "current_humidity_template"),
    ("dir_cmd_t", "direction_command_topic"),
    ("dir_cmd_tpl", "direction_command_template"),
    ("dir_stat_t", "direction_state_topic"),
    ("dir_val_tpl", "direction_value_template"),
    ("fan_mode_cmd_t", "fan_mode_command_topic"),
    ("fan_mode_cmd_tpl", "fan_mode_command_template"),
    ("fan_mode_stat_t", "fan_mode_state_topic"),
    ("fan_mode_stat_tpl", "fan_mode_state_template"),
    ("flsh_tlng", "flash_time_long"),
    ("flsh_tsht", "flash_time_short"),
    ("hum_cmd_t", "target_humidity_command_topic"),
    ("hum_cmd_tpl", "target_humidity_command_template"),
    ("hum_stat_t", "target_humidity_state_topic"),
    ("hum_state_tpl", "target_humidity_state_template"),
    ("dock_cmd_t", "dock_command_topic"),
    ("dock_cmd_tpl", "dock_command_template"),
    ("pause_cmd_t", "pause_command_topic"),
    ("pause_cmd_tpl", "pause_command_template"),
    ("strt_mow_cmd_t", "start_mowing_command_topic"),
    ("strt_mow_cmd_tpl", "start_mowing_command_template"),
    ("img_e", "image_encoding"),
    ("img_t", "image_topic"),
    ("url_t", "url_topic"),
    ("url_tpl", "url_template"),
    ("cont_type", "content_type"),
    ("max_hum", "max_humidity"),
    ("min_hum", "min_humidity"),
    ("osc_cmd_t", "oscillation_command_topic"),
    ("osc_cmd_tpl", "oscillation_command_template"),
    ("osc_stat_t", "oscillation_state_topic"),
    ("osc_val_tpl", "oscillation_value_template"),
    ("pl_osc_off", "payload_oscillation_off"),
    ("pl_osc_on", "payload_oscillation_on"),
    ("pl_rst_pct", "payload_reset_percentage"),
    ("pl_rst_pr_mode", "payload_reset_preset_mode"),
    ("swing_mode_cmd_t", "swing_mode_command_topic"),
    ("swing_mode_cmd_tpl", "swing_mode_command_template"),
    ("swing_mode_stat_t", "swing_mode_state_topic"),
    ("swing_mode_stat_tpl", "swing_mode_state_template"),
    ("temp_hi_cmd_t", "temperature_high_command_topic"),
    ("temp_hi_cmd_tpl", "temperature_high_command_template"),
    ("temp_hi_stat_t", "temperature_high_state_topic"),
    ("temp_hi_stat_tpl", "temperature_high_state_template"),
    ("temp_lo_cmd_t", "temperature_low_command_topic"),
    ("temp_lo_cmd_tpl", "temperature_low_command_template"),
    ("temp_lo_stat_t", "temperature_low_state_topic"),
    ("temp_lo_stat_tpl", "temperature_low_state_template"),
    ("tilt_clsd_val", "tilt_closed_value"),
    ("tilt_cmd_t", "tilt_command_topic"),
    ("tilt_cmd_tpl", "tilt_command_template"),
    ("tilt_opnd_val", "tilt_opened_value"),
    ("tilt_opt", "tilt_optimistic"),
    ("tilt_status_t", "tilt_status_topic"),
    ("tilt_status_tpl", "tilt_status_template"),
    ("uniq_id", "unique_id"),
    ("unit_of_meas", "unit_of_measurement"),
    ("val_tpl", "value_template"),
    ("xy_cmd_t", "xy_command_topic"),
    ("xy_cmd_tpl", "xy_command_template"),
    ("xy_stat_t", "xy_state_topic"),
    ("xy_val_tpl", "xy_value_template"),
    ("l_ver_t", "latest_version_topic"),
    ("l_ver_tpl", "latest_version_template"),
    ("pl_inst", "payload_install"),
    ("rel_s", "release_summary"),
    ("rel_u", "release_url"),
    ("evt_typ", "event_types"),
    ("ptrn", "pattern"),
    ("pos", "reports_position"),
    ("av_tones", "available_tones"),
    ("sup_dur", "support_duration"),
    ("sup_vol", "support_volume_set"),
    ("swing_h_mode_cmd_t", "swing_horizontal_mode_command_topic"),
    ("swing_h_mode_cmd_tpl", "swing_horizontal_mode_command_template"),
    ("swing_h_mode_stat_t", "swing_horizontal_mode_state_topic"),
    ("swing_h_mode_stat_tpl", "swing_horizontal_mode_state_template"),
    ("swing_h_modes", "swing_horizontal_modes"),
    ("swing_modes", "swing_modes"),
    ("fan_modes", "fan_modes"),
    ("modes", "modes"),
];

static DEVICE_ABBREVIATIONS: &[(&str, &str)] = &[
    ("cns", "connections"),
    ("ids", "identifiers"),
    ("name", "name"),
    ("mf", "manufacturer"),
    ("mdl", "model"),
    ("mdl_id", "model_id"),
    ("hw", "hw_version"),
    ("sw", "sw_version"),
    ("sa", "suggested_area"),
    ("sn", "serial_number"),
    ("cu", "configuration_url"),
    ("via_device", "via_device"),
];

static AVAILABILITY_ABBREVIATIONS: &[(&str, &str)] =
    &[("t", "topic"), ("pl_avail", "payload_available"), ("pl_not_avail", "payload_not_available"), ("val_tpl", "value_template")];

fn lookup(table: &[(&'static str, &'static str)], k: &str) -> Option<&'static str> {
    table.iter().find(|(a, _)| *a == k).map(|(_, f)| *f)
}

fn expand_keys(obj: &Map<String, Value>, table: &[(&'static str, &'static str)]) -> Map<String, Value> {
    obj.iter().map(|(k, v)| (lookup(table, k).map(str::to_owned).unwrap_or_else(|| k.clone()), v.clone())).collect()
}

/// Replace a leading or trailing `~` in a topic value with the base topic.
fn apply_base(v: &mut Value, base: &str) {
    if let Value::String(s) = v {
        if let Some(rest) = s.strip_prefix('~') {
            *s = format!("{base}{rest}");
        } else if let Some(rest) = s.strip_suffix('~') {
            *s = format!("{rest}{base}");
        }
    }
}

/// Expand abbreviations (top level, `device`, `origin`, `availability` items)
/// and substitute the `~` base topic.
pub fn expand_config(raw: &Map<String, Value>) -> Map<String, Value> {
    let mut cfg = expand_keys(raw, ABBREVIATIONS);
    if let Some(Value::Object(d)) = cfg.get("device") {
        let d = expand_keys(d, DEVICE_ABBREVIATIONS);
        cfg.insert("device".into(), Value::Object(d));
    }
    if let Some(Value::Object(o)) = cfg.get("origin") {
        let o = expand_keys(o, &[("sw", "sw_version"), ("url", "support_url")]);
        cfg.insert("origin".into(), Value::Object(o));
    }
    if let Some(Value::Array(items)) = cfg.get("availability") {
        let items: Vec<Value> =
            items.iter().map(|i| i.as_object().map(|o| Value::Object(expand_keys(o, AVAILABILITY_ABBREVIATIONS))).unwrap_or_else(|| i.clone())).collect();
        cfg.insert("availability".into(), Value::Array(items));
    }
    if let Some(base) = cfg.remove("~").and_then(|b| b.as_str().map(str::to_owned)) {
        for (k, v) in cfg.iter_mut() {
            if k.ends_with("_topic") || k == "topic" {
                apply_base(v, &base);
            }
        }
        if let Some(Value::Array(items)) = cfg.get_mut("availability") {
            for i in items.iter_mut() {
                if let Some(t) = i.get_mut("topic") {
                    apply_base(t, &base);
                }
            }
        }
    }
    cfg
}

/// Parse `<prefix>/<component>/[<node_id>/]<object_id>/config`.
/// Returns (component, node_id, object_id).
pub fn parse_discovery_topic(prefix: &str, topic: &str) -> Option<(String, Option<String>, String)> {
    let rest = topic.strip_prefix(prefix)?.strip_prefix('/')?.strip_suffix("/config")?;
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    match parts.as_slice() {
        [c, o] => Some(((*c).to_owned(), None, (*o).to_owned())),
        [c, n, o] => Some(((*c).to_owned(), Some((*n).to_owned()), (*o).to_owned())),
        _ => None,
    }
}

/// MQTT topic filter matching with `+` and `#` wildcards.
pub fn topic_matches(filter: &str, topic: &str) -> bool {
    if filter == topic {
        return true;
    }
    // Wildcards never match topics starting with `$` at the first level.
    if topic.starts_with('$') && (filter.starts_with('+') || filter.starts_with('#')) {
        return false;
    }
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

pub fn is_wildcard(filter: &str) -> bool {
    filter.contains('+') || filter.contains('#')
}

/// A parsed discovery item.
#[derive(Debug, Clone, PartialEq)]
pub struct Disc {
    pub component: String,
    pub node_id: Option<String>,
    pub object_id: String,
    pub cfg: Map<String, Value>,
}

/// MQTT messages `(topic, payload)` for a command and, when optimistic,
/// the runtime state after it.
pub type Commands = (Vec<(String, String)>, Option<Rt>);

/// One availability source.
#[derive(Debug, Clone, PartialEq)]
pub struct Avail {
    pub topic: String,
    pub on: String,
    pub off: String,
    pub template: Option<String>,
}

/// Runtime state of an entity, fed by incoming messages.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rt {
    pub state: Option<String>,
    pub attrs: Attributes,
    pub json_attrs: Attributes,
    pub avail: Vec<Option<bool>>,
    pub latest_avail: Option<bool>,
}

/// Value → string the way HA's `cv.string` does it.
fn val_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(true) => Some("True".into()),
        Value::Bool(false) => Some("False".into()),
        _ => None,
    }
}

impl Disc {
    pub fn new(component: &str, node_id: Option<String>, object_id: &str, raw: &Map<String, Value>) -> Result<Self> {
        let component = canonical_component(component);
        if !COMPONENTS.contains(&component) {
            bail!("unsupported component '{component}'");
        }
        let cfg = expand_config(raw);
        let d = Self { component: component.to_owned(), node_id, object_id: object_id.to_owned(), cfg };
        if d.component == "device_trigger" {
            if d.s("topic").is_none() {
                bail!("device_trigger without topic");
            }
        } else if d.component == "image" {
            if d.s("image_topic").is_none() && d.s("url_topic").is_none() {
                bail!("image without image_topic/url_topic");
            }
        } else if !matches!(d.component.as_str(), "button" | "climate" | "water_heater" | "lawn_mower")
            && d.s("state_topic").is_none()
            && d.s("command_topic").is_none()
        {
            bail!("{} without state_topic/command_topic", d.component);
        }
        Ok(d)
    }

    /// `component/node/object`: stable id of the discovery item.
    pub fn discovery_id(&self) -> String {
        match &self.node_id {
            Some(n) => format!("{}/{}/{}", self.component, n, self.object_id),
            None => format!("{}/{}", self.component, self.object_id),
        }
    }

    pub fn s(&self, k: &str) -> Option<String> {
        self.cfg.get(k).and_then(val_str).filter(|s| !s.is_empty())
    }
    pub fn s_or(&self, k: &str, default: &str) -> String {
        self.cfg.get(k).and_then(val_str).unwrap_or_else(|| default.to_owned())
    }
    pub fn f(&self, k: &str) -> Option<f64> {
        self.cfg.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
    }
    pub fn b(&self, k: &str) -> Option<bool> {
        self.cfg.get(k).and_then(Value::as_bool)
    }
    pub fn list(&self, k: &str) -> Vec<String> {
        self.cfg.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(val_str).collect()).unwrap_or_default()
    }
    pub fn qos(&self) -> u8 {
        self.f("qos").map(|q| q.clamp(0.0, 2.0) as u8).unwrap_or(0)
    }
    pub fn retain(&self) -> bool {
        self.b("retain").unwrap_or(false)
    }
    pub fn unique_id(&self) -> String {
        self.s("unique_id").unwrap_or_else(|| self.discovery_id())
    }
    pub fn json_schema(&self) -> bool {
        self.component == "light" && self.s("schema").as_deref() == Some("json")
    }

    pub fn device(&self) -> Option<&Map<String, Value>> {
        self.cfg.get("device").and_then(Value::as_object)
    }
    pub fn device_name(&self) -> Option<String> {
        self.device()?.get("name").and_then(val_str)
    }
    /// Registry id of the device (`mqtt_<first identifier>`).
    pub fn device_key(&self) -> Option<String> {
        let d = self.device()?;
        let first = match d.get("identifiers") {
            Some(Value::Array(a)) => a.first().and_then(val_str),
            Some(v) => val_str(v),
            None => None,
        }
        .or_else(|| {
            // connections: [["mac", "aa:bb.."]]
            d.get("connections")?.as_array()?.first()?.as_array()?.get(1).and_then(val_str)
        })?;
        Some(format!("mqtt_{}", crate::core::slugify(&first)))
    }

    /// Friendly name: device name + entity name (HA "has_entity_name" style).
    pub fn friendly_name(&self) -> String {
        let dev = self.device_name();
        let ent = match self.cfg.get("name") {
            Some(Value::Null) => None,
            Some(v) => val_str(v),
            None if dev.is_some() => None,
            None => Some(format!("MQTT {}", self.component.replace('_', " "))),
        };
        match (dev, ent) {
            (Some(d), Some(n)) if n.starts_with(&d) => n,
            (Some(d), Some(n)) => format!("{d} {n}"),
            (Some(d), None) => d,
            (None, Some(n)) => n,
            (None, None) => self.object_id.clone(),
        }
    }

    /// Name used to derive the entity id.
    pub fn id_hint(&self) -> String {
        if let Some(d) = self.s("default_entity_id") {
            return d.split_once('.').map(|(_, o)| o.to_owned()).unwrap_or(d);
        }
        self.s("object_id").unwrap_or_else(|| self.friendly_name())
    }

    pub fn availability(&self) -> Vec<Avail> {
        let mut out = vec![];
        if let Some(t) = self.s("availability_topic") {
            out.push(Avail {
                topic: t,
                on: self.s_or("payload_available", "online"),
                off: self.s_or("payload_not_available", "offline"),
                template: self.s("availability_template"),
            });
        }
        if let Some(Value::Array(items)) = self.cfg.get("availability") {
            for i in items {
                let Some(o) = i.as_object() else { continue };
                let Some(t) = o.get("topic").and_then(val_str) else { continue };
                let g = |k: &str, d: &str| o.get(k).and_then(val_str).unwrap_or_else(|| d.to_owned());
                out.push(Avail {
                    topic: t,
                    on: g("payload_available", "online"),
                    off: g("payload_not_available", "offline"),
                    template: o.get("value_template").and_then(val_str),
                });
            }
        }
        out
    }

    /// State-ish topics this item listens to: (config key, topic).
    pub fn state_topics(&self) -> Vec<(&'static str, String)> {
        let keys: &[&'static str] = match self.component.as_str() {
            "device_trigger" => &["topic"],
            "light" => &[
                "state_topic",
                "json_attributes_topic",
                "brightness_state_topic",
                "color_temp_state_topic",
                "rgb_state_topic",
                "xy_state_topic",
                "hs_state_topic",
                "effect_state_topic",
            ],
            "cover" => &["state_topic", "json_attributes_topic", "position_topic", "tilt_status_topic"],
            "fan" => &[
                "state_topic",
                "json_attributes_topic",
                "percentage_state_topic",
                "preset_mode_state_topic",
                "oscillation_state_topic",
                "direction_state_topic",
            ],
            "climate" => &[
                "json_attributes_topic",
                "mode_state_topic",
                "current_temperature_topic",
                "temperature_state_topic",
                "temperature_low_state_topic",
                "temperature_high_state_topic",
                "fan_mode_state_topic",
                "swing_mode_state_topic",
                "swing_horizontal_mode_state_topic",
                "preset_mode_state_topic",
                "target_humidity_state_topic",
                "current_humidity_topic",
                "action_topic",
            ],
            "update" => &["state_topic", "json_attributes_topic", "latest_version_topic"],
            "humidifier" => {
                &["state_topic", "json_attributes_topic", "target_humidity_state_topic", "mode_state_topic", "current_humidity_topic", "action_topic"]
            }
            "water_heater" => &["json_attributes_topic", "mode_state_topic", "temperature_state_topic", "current_temperature_topic"],
            "lawn_mower" => &["activity_state_topic", "json_attributes_topic"],
            "image" => &["image_topic", "url_topic", "json_attributes_topic"],
            _ => &["state_topic", "json_attributes_topic"],
        };
        keys.iter().filter_map(|k| self.s(k).map(|t| (*k, t))).collect()
    }

    /// Optimistic: no way to learn the state from the device.
    pub fn optimistic(&self) -> bool {
        let state_key = match self.component.as_str() {
            "climate" | "water_heater" => "mode_state_topic",
            "lawn_mower" => "activity_state_topic",
            _ => "state_topic",
        };
        self.b("optimistic").unwrap_or(false) || (self.s(state_key).is_none() && !matches!(self.component.as_str(), "button" | "event" | "image"))
    }

    /// Template key that processes messages for a topic key.
    fn template_key(&self, key: &str) -> Option<String> {
        let k = match (self.component.as_str(), key) {
            ("light" | "fan", "state_topic") => {
                if self.json_schema() {
                    return None;
                }
                if self.cfg.contains_key("state_value_template") {
                    "state_value_template"
                } else {
                    "value_template"
                }
            }
            ("humidifier", "state_topic") => "state_value_template",
            (_, "state_topic") => "value_template",
            (_, "json_attributes_topic") => "json_attributes_template",
            (_, "topic") => "value_template",
            ("cover", "position_topic") => "position_template",
            ("cover", "tilt_status_topic") => "tilt_status_template",
            ("update", "latest_version_topic") => "latest_version_template",
            ("climate", "preset_mode_state_topic") => "preset_mode_value_template",
            ("humidifier", "action_topic") => "action_template",
            ("humidifier", "current_humidity_topic") => "current_humidity_template",
            ("humidifier", "target_humidity_state_topic") => "target_humidity_state_template",
            ("humidifier", "mode_state_topic") => "mode_state_template",
            ("image", "url_topic") => "url_template",
            // HA climate naming: `x_state_topic` → `x_state_template`,
            // `x_topic` → `x_template` (mode, temperature*, fan/swing mode,
            // target humidity, current temperature/humidity, action).
            ("climate" | "water_heater", k) => return k.strip_suffix("_topic").map(|b| format!("{b}_template")),
            (_, k) => return Some(k.replace("_state_topic", "_value_template")),
        };
        Some(k.to_owned())
    }

    /// Static attributes from the config.
    pub fn static_attrs(&self) -> Attributes {
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.friendly_name()));
        for k in ["device_class", "unit_of_measurement", "state_class", "icon", "entity_category", "entity_picture"] {
            if let Some(v) = self.s(k) {
                a.insert(k.into(), json!(v));
            }
        }
        if let Some(i) = a.get("icon").and_then(Value::as_str) {
            // "mdi:lightbulb" → "lightbulb" (UI convention).
            let i = i.strip_prefix("mdi:").unwrap_or(i).to_owned();
            a.insert("icon".into(), json!(i));
        }
        match self.component.as_str() {
            "light" => self.light_static_attrs(&mut a),
            "fan" => self.fan_static_attrs(&mut a),
            "cover" => self.cover_static_attrs(&mut a),
            "climate" => self.climate_static_attrs(&mut a),
            _ => self.misc_static_attrs(&mut a),
        }
        a
    }

    fn list_or(&self, k: &str, default: &[&str]) -> Vec<String> {
        let l = self.list(k);
        if l.is_empty() {
            default.iter().map(|s| (*s).to_owned()).collect()
        } else {
            l
        }
    }

    fn has(&self, k: &str) -> bool {
        self.s(k).is_some()
    }

    /// A payload option that is enabled unless explicitly set to `null`.
    fn payload_enabled(&self, k: &str) -> bool {
        !matches!(self.cfg.get(k), Some(Value::Null))
    }

    /// HA `supported_features` computed from the configured topics, the way
    /// HA's MQTT platforms do it (discovery payloads don't carry the bitmask).
    pub fn supported_features(&self) -> u64 {
        match self.component.as_str() {
            "light" => self.light_features(),
            "fan" => self.fan_features(),
            "cover" => self.cover_features(),
            "climate" => self.climate_features(),
            _ => self.misc_features(),
        }
    }

    // ------------------------------------------------------------------
    // incoming messages
    // ------------------------------------------------------------------

    /// Render the template for `key` (if any) with `value` / `value_json`.
    pub fn render(&self, hub: &Arc<Hub>, tmpl_key: Option<&str>, payload: &Payload) -> Result<String> {
        let Some(t) = tmpl_key.and_then(|k| self.s(k)) else { return Ok(payload.to_string()) };
        payload.render(hub, &t)
    }

    /// Feed an incoming message for `key`. Returns whether the runtime changed.
    pub fn apply_message(&self, hub: &Arc<Hub>, key: &str, payload: &str, rt: &mut Rt) -> Result<bool> {
        self.apply_payload(hub, key, &Payload::new(payload), rt)
    }

    /// [`Self::apply_message`] with a payload shared by every entity on the topic
    /// (its JSON is parsed once per message).
    pub fn apply_payload(&self, hub: &Arc<Hub>, key: &str, payload: &Payload, rt: &mut Rt) -> Result<bool> {
        let before = rt.clone();
        let tk = self.template_key(key);
        if key == "json_attributes_topic" {
            let v = self.render(hub, tk.as_deref(), payload)?;
            match serde_json::from_str::<Value>(&v) {
                Ok(Value::Object(o)) => rt.json_attrs = o,
                _ => bail!("json_attributes payload is not a JSON object"),
            }
            return Ok(*rt != before);
        }
        if self.component == "update" {
            self.apply_update(hub, key, tk.as_deref(), payload, rt);
            return Ok(*rt != before);
        }
        if self.component == "event" {
            self.apply_event(hub, tk.as_deref(), payload, rt)?;
            return Ok(*rt != before);
        }
        let value = self.render(hub, tk.as_deref(), payload)?;
        match self.component.as_str() {
            "light" => self.apply_light(key, &value, rt)?,
            "fan" => self.apply_fan(key, &value, rt)?,
            "cover" => self.apply_cover(key, &value, rt)?,
            "climate" => self.apply_climate(key, &value, rt)?,
            _ => self.apply_misc(key, &value, rt)?,
        }
        Ok(*rt != before)
    }

    /// On/off `state_topic` (`state_on` / `state_off`, else the payloads).
    fn apply_on_off(&self, v: &str, rt: &mut Rt) -> Result<()> {
        let on = self.s("state_on").unwrap_or_else(|| self.s_or("payload_on", "ON"));
        let off = self.s("state_off").unwrap_or_else(|| self.s_or("payload_off", "OFF"));
        if payload_matches(v, &on) {
            rt.state = Some("on".into());
        } else if payload_matches(v, &off) {
            rt.state = Some("off".into());
        } else if v.is_empty() || v == "None" {
            rt.state = Some(crate::core::STATE_UNKNOWN.into());
        } else {
            bail!("{} payload '{v}' not recognised", self.component);
        }
        Ok(())
    }

    /// Process an availability message for source `idx`.
    pub fn apply_availability(&self, hub: &Arc<Hub>, idx: usize, payload: &str, rt: &mut Rt) -> bool {
        self.apply_availability_payload(hub, idx, &Payload::new(payload), rt)
    }

    /// [`Self::apply_availability`] with a payload shared by every entity on the topic.
    pub fn apply_availability_payload(&self, hub: &Arc<Hub>, idx: usize, payload: &Payload, rt: &mut Rt) -> bool {
        let av = self.availability();
        let Some(a) = av.get(idx) else { return false };
        let v = match &a.template {
            Some(t) => match payload.render(hub, t) {
                Ok(v) => v,
                Err(e) => {
                    tracing::debug!("mqtt availability template: {e:#}");
                    return false;
                }
            },
            None => payload.to_string(),
        };
        let v = v.trim();
        let flag = if v == a.on {
            true
        } else if v == a.off {
            false
        } else {
            return false;
        };
        if rt.avail.len() < av.len() {
            rt.avail.resize(av.len(), None);
        }
        let changed = rt.avail[idx] != Some(flag) || rt.latest_avail != Some(flag);
        rt.avail[idx] = Some(flag);
        rt.latest_avail = Some(flag);
        changed
    }

    pub fn is_available(&self, rt: &Rt) -> bool {
        let av = self.availability();
        if av.is_empty() {
            return true;
        }
        let get = |i: usize| rt.avail.get(i).copied().flatten();
        match self.s("availability_mode").as_deref() {
            Some("all") => (0..av.len()).all(|i| get(i) == Some(true)),
            Some("any") => (0..av.len()).any(|i| get(i) == Some(true)),
            _ => rt.latest_avail == Some(true),
        }
    }

    /// Final (state, attributes) to publish into the hub.
    pub fn hub_state(&self, rt: &Rt, connected: bool) -> (String, Attributes) {
        let mut a = rt.json_attrs.clone();
        a.extend(self.static_attrs());
        a.extend(rt.attrs.clone());
        // Loaded by everyone who sees the entity: an outside address would tell its owner
        // who looks, and when.
        if a.get("entity_picture").is_some_and(|p| !p.as_str().is_some_and(on_the_hub)) {
            a.remove("entity_picture");
        }
        if self.component == "light" && rt.state.as_deref() != Some("on") {
            a.remove("brightness");
        }
        let st = if !connected || !self.is_available(rt) {
            crate::core::STATE_UNAVAILABLE.to_owned()
        } else {
            rt.state.clone().unwrap_or_else(|| crate::core::STATE_UNKNOWN.to_owned())
        };
        (st, a)
    }

    // ------------------------------------------------------------------
    // commands
    // ------------------------------------------------------------------

    fn cmd_template(&self, hub: &Arc<Hub>, key: &str, value: Value) -> Result<String> {
        self.cmd_template_vars(hub, key, value, &[])
    }

    /// Like [`Self::cmd_template`] with extra template variables.
    fn cmd_template_vars(&self, hub: &Arc<Hub>, key: &str, value: Value, extra: &[(&str, Value)]) -> Result<String> {
        let plain = match &value {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        };
        match self.s(key) {
            Some(t) => {
                let mut vars = Map::new();
                vars.insert("value".into(), value);
                for (k, v) in extra {
                    vars.insert((*k).into(), v.clone());
                }
                crate::template::render_from_device(hub, &t, &vars)
            }
            None => Ok(plain),
        }
    }

    /// Build MQTT publishes for an entity service call. Returns the messages
    /// and, if optimistic, the runtime after the command.
    pub fn build_commands(&self, hub: &Arc<Hub>, service: &str, data: &Map<String, Value>, rt: &Rt) -> Result<Commands> {
        let mut c = Call { hub, service, data, rt, out: vec![], new: rt.clone(), attr_opt: false };
        let then = match self.component.as_str() {
            "light" => self.light_commands(&mut c)?,
            "fan" => self.fan_commands(&mut c)?,
            "cover" => self.cover_commands(&mut c)?,
            "climate" => self.climate_commands(&mut c)?,
            _ => self.misc_commands(&mut c)?,
        };
        let Call { out, mut new, attr_opt, .. } = c;
        match then {
            Then::NoState => return Ok((out, None)),
            Then::NewState => return Ok((out, Some(new))),
            Then::Optimistic => {}
        }
        let optimistic = self.optimistic() || self.component == "button";
        if !optimistic && attr_opt {
            new.state = rt.state.clone();
            return Ok((out, Some(new)));
        }
        Ok((out, optimistic.then_some(new)))
    }

    /// The command topic, or an error naming the component.
    fn need(&self, t: &Option<String>) -> Result<String> {
        t.clone().ok_or_else(|| anyhow!("{} has no command topic", self.component))
    }

    /// A configured topic, or an error naming it.
    fn topic(&self, k: &str) -> Result<String> {
        self.s(k).ok_or_else(|| anyhow!("{} has no {k}", self.component))
    }
}

/// One `build_commands` call: its inputs and what the component builders
/// accumulate.
struct Call<'a> {
    hub: &'a Arc<Hub>,
    service: &'a str,
    data: &'a Map<String, Value>,
    rt: &'a Rt,
    out: Vec<(String, String)>,
    new: Rt,
    /// Attribute-level optimism: the command changes an attribute that has
    /// no state topic, so reflect it locally (the main state is untouched).
    attr_opt: bool,
}

/// How a component builder ends.
enum Then {
    /// Entity optimism decides whether `new` is reported.
    Optimistic,
    /// No local state change.
    NoState,
    /// Always report `new`.
    NewState,
}

/// Numeric service argument (number or numeric string).
fn arg_num(data: &Map<String, Value>, k: &str) -> Option<f64> {
    data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
}

/// Required string service argument.
fn str_arg<'a>(data: &'a Map<String, Value>, k: &str) -> Result<&'a str> {
    data.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("{k} required"))
}

/// Compare a received value with a configured payload. Boolean payloads
/// (`payload_on: true`, as Zigbee2MQTT sends them) stringify to "True" the
/// HA way; templates render booleans that way too, but raw JSON payloads and
/// `| tojson` give `true`: accept both spellings.
pub fn payload_matches(v: &str, expected: &str) -> bool {
    v == expected || (matches!(expected, "True" | "False") && v.eq_ignore_ascii_case(expected))
}

/// A path on the hub itself, not an address that leads elsewhere.
fn on_the_hub(url: &str) -> bool {
    url.starts_with('/') && !url.starts_with("//") && !url.contains('\\') && !url.contains(char::is_control)
}

/// Render a template with `value` and `value_json` (when the payload is JSON).
pub fn render_value(hub: &Arc<Hub>, template: &str, payload: &str) -> Result<String> {
    Payload::new(payload).render(hub, template)
}

/// An incoming message's text. Reads as `&str`; its template variables
/// (`value`, `value_json`) are built once, on first use, and shared by every
/// entity (and availability source) the message is routed to.
pub struct Payload<'a> {
    text: &'a str,
    vars: std::cell::OnceCell<Map<String, Value>>,
}

impl<'a> Payload<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, vars: Default::default() }
    }

    fn vars(&self) -> &Map<String, Value> {
        self.vars.get_or_init(|| {
            let mut vars = Map::new();
            vars.insert("value".into(), json!(self.text));
            if let Ok(j) = serde_json::from_str::<Value>(self.text) {
                vars.insert("value_json".into(), j);
            }
            vars
        })
    }

    /// Render `template` with `value` / `value_json`.
    pub fn render(&self, hub: &Arc<Hub>, template: &str) -> Result<String> {
        crate::template::render_from_device(hub, template, self.vars())
    }

    /// The parsed JSON payload, if it is JSON.
    pub fn json(&self) -> Option<&Value> {
        self.vars().get("value_json")
    }
}

impl std::ops::Deref for Payload<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        self.text
    }
}

#[cfg(test)]
mod tests;
