//! Home Assistant MQTT discovery: config parsing (abbreviations, `~` base
//! topic), topic wildcard matching, payload → state mapping and
//! service → command payload building. Pure logic (templates need a hub).

use crate::core::{features, Attributes, Hub};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Components we turn into entities (plus `device_trigger`, which fires events).
/// `device_automation` (the topic name Zigbee2MQTT & co. use) is an alias of
/// `device_trigger`. `camera`, `alarm_control_panel`, `tag` and `notify`
/// are not handled (Zigbee2MQTT publishes none of them).
pub const COMPONENTS: &[&str] = &[
    "light", "switch", "sensor", "binary_sensor", "cover", "fan", "climate", "lock", "button", "number", "select", "text", "event", "update", "siren", "valve", "vacuum", "humidifier", "water_heater", "lawn_mower", "image", "scene", "device_trigger",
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

static AVAILABILITY_ABBREVIATIONS: &[(&str, &str)] = &[("t", "topic"), ("pl_avail", "payload_available"), ("pl_not_avail", "payload_not_available"), ("val_tpl", "value_template")];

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
        let items: Vec<Value> = items.iter().map(|i| i.as_object().map(|o| Value::Object(expand_keys(o, AVAILABILITY_ABBREVIATIONS))).unwrap_or_else(|| i.clone())).collect();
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
        } else if !matches!(d.component.as_str(), "button" | "climate" | "water_heater" | "lawn_mower") && d.s("state_topic").is_none() && d.s("command_topic").is_none() {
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
                out.push(Avail { topic: t, on: g("payload_available", "online"), off: g("payload_not_available", "offline"), template: o.get("value_template").and_then(val_str) });
            }
        }
        out
    }

    /// State-ish topics this item listens to: (config key, topic).
    pub fn state_topics(&self) -> Vec<(&'static str, String)> {
        let keys: &[&'static str] = match self.component.as_str() {
            "device_trigger" => &["topic"],
            "light" => &["state_topic", "json_attributes_topic", "brightness_state_topic", "color_temp_state_topic", "rgb_state_topic", "xy_state_topic", "hs_state_topic", "effect_state_topic"],
            "cover" => &["state_topic", "json_attributes_topic", "position_topic", "tilt_status_topic"],
            "fan" => &["state_topic", "json_attributes_topic", "percentage_state_topic", "preset_mode_state_topic", "oscillation_state_topic", "direction_state_topic"],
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
            "humidifier" => &["state_topic", "json_attributes_topic", "target_humidity_state_topic", "mode_state_topic", "current_humidity_topic", "action_topic"],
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
                if self.cfg.contains_key("state_value_template") { "state_value_template" } else { "value_template" }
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
            "light" => {
                let modes = self.color_modes();
                if self.color_temp_kelvin() {
                    a.insert("min_color_temp_kelvin".into(), json!(self.f("min_kelvin").unwrap_or(2000.0).round() as i64));
                    a.insert("max_color_temp_kelvin".into(), json!(self.f("max_kelvin").unwrap_or(6535.0).round() as i64));
                } else if modes.iter().any(|m| m == "color_temp") {
                    let (minm, maxm) = (self.f("min_mireds").unwrap_or(153.0).max(1.0), self.f("max_mireds").unwrap_or(500.0).max(1.0));
                    a.insert("min_color_temp_kelvin".into(), json!((1e6 / maxm).round() as i64));
                    a.insert("max_color_temp_kelvin".into(), json!((1e6 / minm).round() as i64));
                }
                if let [only] = modes.as_slice() {
                    // Single-mode lights have a fixed color mode (HA does the same).
                    a.insert("color_mode".into(), json!(only));
                }
                a.insert("supported_color_modes".into(), json!(modes));
                let feat = self.supported_features();
                if feat & features::light::EFFECT != 0 {
                    let fx = self.list("effect_list");
                    if !fx.is_empty() {
                        a.insert("effect_list".into(), json!(fx));
                    }
                }
                a.insert("supported_features".into(), json!(feat));
            }
            "fan" => {
                let feat = self.supported_features();
                a.insert("percentage_step".into(), json!(100.0 / (self.speed_max() - self.speed_min() + 1.0)));
                if feat & features::fan::PRESET_MODE != 0 {
                    a.insert("preset_modes".into(), json!(self.list("preset_modes")));
                }
                a.insert("supported_features".into(), json!(feat));
            }
            "cover" => {
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "climate" => {
                let modes = self.list("modes");
                let modes = if modes.is_empty() { ["auto", "off", "cool", "heat", "dry", "fan_only"].map(str::to_owned).to_vec() } else { modes };
                a.insert("hvac_modes".into(), json!(modes));
                let unit = self.s("temperature_unit").unwrap_or_else(|| "C".into());
                let celsius = !unit.to_uppercase().contains('F');
                a.insert("min_temp".into(), json!(self.f("min_temp").unwrap_or(if celsius { 7.0 } else { 45.0 })));
                a.insert("max_temp".into(), json!(self.f("max_temp").unwrap_or(if celsius { 35.0 } else { 95.0 })));
                a.insert("target_temp_step".into(), json!(self.f("temp_step").or_else(|| self.f("precision")).unwrap_or(if celsius { 0.5 } else { 1.0 })));
                a.insert("unit_of_measurement".into(), json!(if celsius { "°C" } else { "°F" }));
                let feat = self.supported_features();
                use features::climate as cf;
                if feat & cf::TARGET_TEMPERATURE_RANGE != 0 {
                    // Placeholders until the device reports (HA shows null too).
                    a.insert("target_temp_low".into(), Value::Null);
                    a.insert("target_temp_high".into(), Value::Null);
                }
                if feat & cf::FAN_MODE != 0 {
                    a.insert("fan_modes".into(), json!(self.list_or("fan_modes", &["auto", "low", "medium", "high"])));
                }
                if feat & cf::SWING_MODE != 0 {
                    a.insert("swing_modes".into(), json!(self.list_or("swing_modes", &["on", "off"])));
                }
                if feat & cf::SWING_HORIZONTAL_MODE != 0 {
                    a.insert("swing_horizontal_modes".into(), json!(self.list_or("swing_horizontal_modes", &["on", "off"])));
                }
                if feat & cf::PRESET_MODE != 0 {
                    a.insert("preset_modes".into(), json!(self.list("preset_modes")));
                }
                if feat & cf::TARGET_HUMIDITY != 0 {
                    a.insert("min_humidity".into(), json!(self.f("min_humidity").unwrap_or(30.0)));
                    a.insert("max_humidity".into(), json!(self.f("max_humidity").unwrap_or(99.0)));
                }
                a.insert("supported_features".into(), json!(feat));
            }
            "number" => {
                a.insert("min".into(), json!(self.f("min").unwrap_or(1.0)));
                a.insert("max".into(), json!(self.f("max").unwrap_or(100.0)));
                a.insert("step".into(), json!(self.f("step").unwrap_or(1.0)));
                a.insert("mode".into(), json!(self.s_or("mode", "auto")));
            }
            "select" => {
                a.insert("options".into(), json!(self.list("options")));
            }
            "text" => {
                a.insert("min".into(), json!(self.f("min").unwrap_or(0.0)));
                a.insert("max".into(), json!(self.f("max").unwrap_or(255.0)));
                a.insert("mode".into(), json!(self.s_or("mode", "text")));
                a.insert("pattern".into(), json!(self.s("pattern")));
            }
            "event" => {
                a.insert("event_types".into(), json!(self.list("event_types")));
            }
            "update" => {
                a.insert("title".into(), json!(self.s("title")));
                a.insert("release_url".into(), json!(self.s("release_url")));
                a.insert("release_summary".into(), json!(self.s("release_summary")));
                a.insert("auto_update".into(), json!(false));
                a.insert("skipped_version".into(), Value::Null);
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "siren" => {
                let sf = self.supported_features();
                if sf & feat::SIREN_TONES != 0 {
                    a.insert("available_tones".into(), json!(self.list("available_tones")));
                }
                a.insert("supported_features".into(), json!(sf));
            }
            "valve" => {
                a.insert("supported_features".into(), json!(self.supported_features()));
                a.insert("reports_position".into(), json!(self.reports_position()));
            }
            "humidifier" => {
                let sf = self.supported_features();
                a.insert("supported_features".into(), json!(sf));
                a.insert("device_class".into(), json!(self.s_or("device_class", "humidifier")));
                a.insert("min_humidity".into(), json!(self.f("min_humidity").unwrap_or(0.0)));
                a.insert("max_humidity".into(), json!(self.f("max_humidity").unwrap_or(100.0)));
                if sf & features::humidifier::MODES != 0 {
                    a.insert("available_modes".into(), json!(self.list("modes")));
                }
            }
            "water_heater" => {
                let unit = self.s("temperature_unit").unwrap_or_else(|| "C".into());
                let celsius = !unit.to_uppercase().contains('F');
                a.insert("operation_list".into(), json!(self.list_or("modes", WATER_HEATER_MODES)));
                a.insert("min_temp".into(), json!(self.f("min_temp").unwrap_or(if celsius { 43.3 } else { 110.0 })));
                a.insert("max_temp".into(), json!(self.f("max_temp").unwrap_or(if celsius { 60.0 } else { 140.0 })));
                a.insert("target_temp_step".into(), json!(self.f("precision").unwrap_or(if celsius { 0.5 } else { 1.0 })));
                a.insert("unit_of_measurement".into(), json!(if celsius { "°C" } else { "°F" }));
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "lawn_mower" => {
                a.insert("supported_features".into(), json!(self.supported_features()));
            }
            "vacuum" => {
                let sf = self.supported_features();
                a.insert("supported_features".into(), json!(sf));
                if sf & features::vacuum::FAN_SPEED != 0 {
                    a.insert("fan_speed_list".into(), json!(self.list("fan_speed_list")));
                }
            }
            _ => {}
        }
        a
    }

    fn reports_position(&self) -> bool {
        self.b("reports_position").unwrap_or(false)
    }

    /// Valve raw (closed, open) position range.
    fn valve_range(&self) -> (f64, f64) {
        (self.f("position_closed").unwrap_or(0.0), self.f("position_open").unwrap_or(100.0))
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
        let mut f = 0;
        match self.component.as_str() {
            "light" => {
                use features::light as l;
                if self.json_schema() {
                    // JSON schema: `effect` defaults off, `flash` / `transition` on.
                    if self.b("effect").unwrap_or(false) {
                        f |= l::EFFECT;
                    }
                    if self.b("flash").unwrap_or(true) {
                        f |= l::FLASH;
                    }
                    if self.b("transition").unwrap_or(true) {
                        f |= l::TRANSITION;
                    }
                } else if self.has("effect_command_topic") {
                    f |= l::EFFECT;
                }
            }
            "fan" => {
                use features::fan as fa;
                if self.has("command_topic") {
                    f |= fa::TURN_ON | fa::TURN_OFF;
                }
                if self.has("percentage_command_topic") {
                    f |= fa::SET_SPEED;
                }
                if self.has("oscillation_command_topic") {
                    f |= fa::OSCILLATE;
                }
                if self.has("direction_command_topic") {
                    f |= fa::DIRECTION;
                }
                if self.has("preset_mode_command_topic") && !self.list("preset_modes").is_empty() {
                    f |= fa::PRESET_MODE;
                }
            }
            "cover" => {
                use features::cover as c;
                if self.has("command_topic") {
                    if self.payload_enabled("payload_open") {
                        f |= c::OPEN;
                    }
                    if self.payload_enabled("payload_close") {
                        f |= c::CLOSE;
                    }
                    if self.payload_enabled("payload_stop") {
                        f |= c::STOP;
                    }
                }
                if self.has("set_position_topic") {
                    f |= c::SET_POSITION;
                }
                if self.has("tilt_command_topic") {
                    f |= c::OPEN_TILT | c::CLOSE_TILT | c::SET_TILT_POSITION;
                    // stop_cover_tilt publishes payload_stop on command_topic.
                    if self.has("command_topic") && self.payload_enabled("payload_stop") {
                        f |= c::STOP_TILT;
                    }
                }
            }
            "climate" => {
                use features::climate as c;
                let any = |keys: &[&str]| keys.iter().any(|k| self.has(k));
                if any(&["temperature_command_topic", "temperature_state_topic"]) {
                    f |= c::TARGET_TEMPERATURE;
                }
                if any(&["temperature_low_command_topic", "temperature_low_state_topic", "temperature_high_command_topic", "temperature_high_state_topic"]) {
                    f |= c::TARGET_TEMPERATURE_RANGE;
                }
                if any(&["target_humidity_command_topic", "target_humidity_state_topic"]) {
                    f |= c::TARGET_HUMIDITY;
                }
                if any(&["fan_mode_command_topic", "fan_mode_state_topic"]) {
                    f |= c::FAN_MODE;
                }
                if any(&["swing_mode_command_topic", "swing_mode_state_topic"]) {
                    f |= c::SWING_MODE;
                }
                if any(&["swing_horizontal_mode_command_topic", "swing_horizontal_mode_state_topic"]) {
                    f |= c::SWING_HORIZONTAL_MODE;
                }
                if self.has("preset_mode_command_topic") && !self.list("preset_modes").is_empty() {
                    f |= c::PRESET_MODE;
                }
                if any(&["mode_command_topic", "power_command_topic"]) {
                    f |= c::TURN_ON | c::TURN_OFF;
                }
            }
            "update" => {
                if self.has("command_topic") {
                    f |= feat::UPDATE_INSTALL | feat::UPDATE_PROGRESS;
                }
                if self.has("release_summary") {
                    f |= feat::UPDATE_RELEASE_NOTES;
                }
            }
            "siren" => {
                if self.has("command_topic") {
                    f |= feat::SIREN_TURN_ON | feat::SIREN_TURN_OFF;
                }
                if !self.list("available_tones").is_empty() {
                    f |= feat::SIREN_TONES;
                }
                if self.b("support_volume_set").unwrap_or(true) {
                    f |= feat::SIREN_VOLUME_SET;
                }
                if self.b("support_duration").unwrap_or(true) {
                    f |= feat::SIREN_DURATION;
                }
            }
            "vacuum" => {
                use features::vacuum as v;
                let list = self.list("supported_features");
                let names: Vec<&str> = if list.is_empty() { vec!["start", "stop", "return_home", "status", "battery", "clean_spot"] } else { list.iter().map(String::as_str).collect() };
                f |= v::STATE;
                for n in names {
                    f |= match n {
                        "start" => v::START,
                        "stop" => v::STOP,
                        "pause" => v::PAUSE,
                        "return_home" => v::RETURN_HOME,
                        "battery" => v::BATTERY,
                        "status" => v::STATUS,
                        "locate" => v::LOCATE,
                        "clean_spot" => v::CLEAN_SPOT,
                        "fan_speed" if self.has("set_fan_speed_topic") => v::FAN_SPEED,
                        "send_command" if self.has("send_command_topic") => v::SEND_COMMAND,
                        _ => 0,
                    };
                }
            }
            "humidifier" if self.has("mode_command_topic") && !self.list("modes").is_empty() => f |= features::humidifier::MODES,
            "water_heater" => {
                use features::water_heater as w;
                if self.has("temperature_command_topic") {
                    f |= w::TARGET_TEMPERATURE;
                }
                if self.has("mode_command_topic") {
                    f |= w::OPERATION_MODE;
                }
                if self.has("power_command_topic") {
                    f |= w::ON_OFF;
                }
            }
            "lawn_mower" => {
                use features::lawn_mower as m;
                for (k, bit) in [("start_mowing_command_topic", m::START_MOWING), ("pause_command_topic", m::PAUSE), ("dock_command_topic", m::DOCK)] {
                    if self.has(k) {
                        f |= bit;
                    }
                }
            }
            "valve" if self.has("command_topic") => {
                if self.reports_position() {
                    f |= feat::VALVE_SET_POSITION;
                }
                if self.payload_enabled("payload_open") {
                    f |= feat::VALVE_OPEN;
                }
                if self.payload_enabled("payload_close") {
                    f |= feat::VALVE_CLOSE;
                }
                if self.payload_enabled("payload_stop") && self.has("payload_stop") {
                    f |= feat::VALVE_STOP;
                }
            }
            _ => {}
        }
        f
    }

    fn color_temp_kelvin(&self) -> bool {
        self.b("color_temp_kelvin").unwrap_or(false)
    }
    fn brightness_scale(&self) -> f64 {
        self.f("brightness_scale").filter(|s| *s > 0.0).unwrap_or(255.0)
    }
    /// Raw (closed, opened) tilt range of a cover: `tilt_min`..`tilt_max`.
    fn tilt_range(&self) -> (f64, f64) {
        (self.f("tilt_min").unwrap_or(0.0), self.f("tilt_max").unwrap_or(100.0))
    }
    fn speed_min(&self) -> f64 {
        self.f("speed_range_min").unwrap_or(1.0)
    }
    fn speed_max(&self) -> f64 {
        self.f("speed_range_max").unwrap_or(100.0).max(self.speed_min())
    }

    /// Supported color modes of a light.
    pub fn color_modes(&self) -> Vec<String> {
        let explicit = self.list("supported_color_modes");
        if !explicit.is_empty() {
            return explicit;
        }
        let mut m = vec![];
        if self.json_schema() {
            for k in ["rgb", "xy", "hs", "color_temp"] {
                if self.b(k).unwrap_or(false) {
                    m.push(k.to_owned());
                }
            }
            if m.is_empty() && self.b("brightness").unwrap_or(false) {
                m.push("brightness".into());
            }
        } else {
            for (k, mode) in [("rgb_command_topic", "rgb"), ("xy_command_topic", "xy"), ("hs_command_topic", "hs"), ("color_temp_command_topic", "color_temp")] {
                if self.s(k).is_some() {
                    m.push(mode.to_owned());
                }
            }
            if m.is_empty() && self.s("brightness_command_topic").is_some() {
                m.push("brightness".into());
            }
        }
        if m.is_empty() {
            m.push("onoff".into());
        }
        m
    }

    fn mired_to_kelvin(&self, v: f64) -> f64 {
        if self.color_temp_kelvin() || v > 1000.0 {
            v
        } else if v > 0.0 {
            1e6 / v
        } else {
            0.0
        }
    }

    // ------------------------------------------------------------------
    // incoming messages
    // ------------------------------------------------------------------

    /// Render the template for `key` (if any) with `value` / `value_json`.
    pub fn render(&self, hub: &Arc<Hub>, tmpl_key: Option<&str>, payload: &str) -> Result<String> {
        let Some(t) = tmpl_key.and_then(|k| self.s(k)) else { return Ok(payload.to_owned()) };
        render_value(hub, &t, payload)
    }

    /// Feed an incoming message for `key`. Returns whether the runtime changed.
    pub fn apply_message(&self, hub: &Arc<Hub>, key: &str, payload: &str, rt: &mut Rt) -> Result<bool> {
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
        let v = value.trim();
        let num = || v.parse::<f64>().ok();
        match (self.component.as_str(), key) {
            // Empty template output (e.g. a key missing from a partial JSON
            // message) is ignored, like HA does; "None" resets to unknown.
            ("sensor" | "binary_sensor", "state_topic") if v.is_empty() => {}
            ("sensor", "state_topic") => {
                rt.state = Some(if v == "None" { crate::core::STATE_UNKNOWN.to_owned() } else { value.clone() });
            }
            ("binary_sensor", "state_topic") => {
                if payload_matches(v, &self.s_or("payload_on", "ON")) {
                    rt.state = Some("on".into());
                } else if payload_matches(v, &self.s_or("payload_off", "OFF")) {
                    rt.state = Some("off".into());
                } else if v == "None" {
                    rt.state = Some(crate::core::STATE_UNKNOWN.into());
                } else {
                    bail!("binary_sensor payload '{v}' matches neither payload_on nor payload_off");
                }
            }
            ("switch" | "fan" | "siren" | "humidifier", "state_topic") | ("light", "state_topic") if !self.json_schema() => {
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
            }
            ("light", "state_topic") => self.apply_json_light(v, rt)?,
            ("light", "brightness_state_topic") => {
                let b = num().ok_or_else(|| anyhow!("brightness '{v}' not numeric"))?;
                rt.attrs.insert("brightness".into(), json!((b / self.brightness_scale() * 255.0).round().clamp(0.0, 255.0) as i64));
            }
            ("light", "color_temp_state_topic") => {
                let t = num().ok_or_else(|| anyhow!("color_temp '{v}' not numeric"))?;
                rt.attrs.insert("color_temp_kelvin".into(), json!(self.mired_to_kelvin(t).round() as i64));
                rt.attrs.insert("color_mode".into(), json!("color_temp"));
            }
            ("light", "rgb_state_topic") => {
                let c: Vec<i64> = v.split(',').filter_map(|x| x.trim().parse::<f64>().ok()).map(|x| x.round().clamp(0.0, 255.0) as i64).collect();
                if c.len() != 3 {
                    bail!("rgb payload '{v}' invalid");
                }
                rt.attrs.insert("rgb_color".into(), json!(c));
                rt.attrs.insert("color_mode".into(), json!("rgb"));
            }
            ("light", "xy_state_topic") => {
                let c: Vec<f64> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if c.len() != 2 {
                    bail!("xy payload '{v}' invalid");
                }
                rt.attrs.insert("xy_color".into(), json!(c));
                rt.attrs.insert("rgb_color".into(), json!(xy_to_rgb(c[0], c[1])));
                rt.attrs.insert("color_mode".into(), json!("xy"));
            }
            ("light", "hs_state_topic") => {
                let c: Vec<f64> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if c.len() != 2 {
                    bail!("hs payload '{v}' invalid");
                }
                rt.attrs.insert("hs_color".into(), json!(c));
                rt.attrs.insert("rgb_color".into(), json!(hs_to_rgb(c[0], c[1])));
                rt.attrs.insert("color_mode".into(), json!("hs"));
            }
            ("light", "effect_state_topic") => {
                rt.attrs.insert("effect".into(), json!(v));
            }
            ("cover", "state_topic") => {
                let st = [("state_open", "open"), ("state_closed", "closed"), ("state_opening", "opening"), ("state_closing", "closing"), ("state_stopped", "stopped")]
                    .iter()
                    .find(|(k, d)| v == self.s_or(k, d))
                    .map(|(_, s)| *s)
                    .or_else(|| {
                        // Some devices report the command payloads as state.
                        if v == self.s_or("payload_open", "OPEN") {
                            Some("open")
                        } else if v == self.s_or("payload_close", "CLOSE") {
                            Some("closed")
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| anyhow!("cover state '{v}' not recognised"))?;
                rt.state = Some(match st {
                    // "stopped": open unless fully closed.
                    "stopped" => {
                        if rt.attrs.get("current_position").and_then(Value::as_i64) == Some(0) {
                            "closed".into()
                        } else {
                            "open".into()
                        }
                    }
                    s => s.to_owned(),
                });
            }
            ("cover", "position_topic") => {
                let p = num().ok_or_else(|| anyhow!("position '{v}' not numeric"))?;
                let (open, closed) = (self.f("position_open").unwrap_or(100.0), self.f("position_closed").unwrap_or(0.0));
                let span = open - closed;
                let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((p - closed) / span * 100.0).clamp(0.0, 100.0) };
                rt.attrs.insert("current_position".into(), json!(pct.round() as i64));
                if self.s("state_topic").is_none() {
                    rt.state = Some(if pct > 0.0 { "open" } else { "closed" }.into());
                }
            }
            ("cover", "tilt_status_topic") => {
                let p = num().ok_or_else(|| anyhow!("tilt '{v}' not numeric"))?;
                let (lo, hi) = self.tilt_range();
                let span = hi - lo;
                let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((p - lo) / span * 100.0).clamp(0.0, 100.0) };
                rt.attrs.insert("current_tilt_position".into(), json!(pct.round() as i64));
            }
            ("fan", "percentage_state_topic") if v == self.s_or("payload_reset_percentage", "None") || v.is_empty() => {
                rt.attrs.insert("percentage".into(), Value::Null);
            }
            ("fan", "preset_mode_state_topic") => {
                if v == self.s_or("payload_reset_preset_mode", "None") || v.is_empty() {
                    rt.attrs.insert("preset_mode".into(), Value::Null);
                } else {
                    let modes = self.list("preset_modes");
                    if !modes.iter().any(|m| m == v) {
                        bail!("fan preset mode '{v}' not in preset_modes");
                    }
                    rt.attrs.insert("preset_mode".into(), json!(v));
                }
            }
            ("fan", "oscillation_state_topic") => {
                let osc = if v == self.s_or("payload_oscillation_on", "oscillate_on") {
                    true
                } else if v == self.s_or("payload_oscillation_off", "oscillate_off") {
                    false
                } else {
                    bail!("oscillation payload '{v}' not recognised");
                };
                rt.attrs.insert("oscillating".into(), json!(osc));
            }
            ("fan", "direction_state_topic") => {
                if v != "forward" && v != "reverse" {
                    bail!("fan direction '{v}' invalid");
                }
                rt.attrs.insert("direction".into(), json!(v));
            }
            ("fan", "percentage_state_topic") => {
                let s = num().ok_or_else(|| anyhow!("percentage '{v}' not numeric"))?;
                let (lo, hi) = (self.speed_min(), self.speed_max());
                let pct = if s <= 0.0 { 0.0 } else { ((s - lo + 1.0) / (hi - lo + 1.0) * 100.0).clamp(0.0, 100.0) };
                rt.attrs.insert("percentage".into(), json!(pct.round() as i64));
            }
            ("climate", "mode_state_topic") => {
                if v.is_empty() {
                    bail!("empty hvac mode");
                }
                rt.state = Some(v.to_owned());
            }
            ("climate", "current_temperature_topic") => {
                rt.attrs.insert("current_temperature".into(), json!(num().ok_or_else(|| anyhow!("temperature '{v}' not numeric"))?));
            }
            ("climate", "temperature_state_topic") => {
                rt.attrs.insert("temperature".into(), json!(num().ok_or_else(|| anyhow!("temperature '{v}' not numeric"))?));
            }
            ("climate", "action_topic") => {
                rt.attrs.insert("hvac_action".into(), json!(v));
            }
            ("climate", "temperature_low_state_topic" | "temperature_high_state_topic" | "target_humidity_state_topic" | "current_humidity_topic") => {
                let attr = match key {
                    "temperature_low_state_topic" => "target_temp_low",
                    "temperature_high_state_topic" => "target_temp_high",
                    "target_humidity_state_topic" => "humidity",
                    _ => "current_humidity",
                };
                rt.attrs.insert(attr.into(), json!(num().ok_or_else(|| anyhow!("{attr} '{v}' not numeric"))?));
            }
            ("climate", "fan_mode_state_topic" | "swing_mode_state_topic") => {
                let (attr, list) = if key == "fan_mode_state_topic" {
                    ("fan_mode", self.list_or("fan_modes", &["auto", "low", "medium", "high"]))
                } else {
                    ("swing_mode", self.list_or("swing_modes", &["on", "off"]))
                };
                if !list.iter().any(|m| m == v) {
                    bail!("{attr} '{v}' not in supported modes");
                }
                rt.attrs.insert(attr.into(), json!(v));
            }
            ("climate", "preset_mode_state_topic") => {
                if v.is_empty() {
                    bail!("empty preset mode");
                }
                let p = if v == self.s_or("payload_reset_preset_mode", "None") { "none" } else { v };
                rt.attrs.insert("preset_mode".into(), json!(p));
            }
            ("lock", "state_topic") => {
                let st = [("state_locked", "LOCKED", "locked"), ("state_unlocked", "UNLOCKED", "unlocked"), ("state_locking", "LOCKING", "locking"), ("state_unlocking", "UNLOCKING", "unlocking"), ("state_jammed", "JAMMED", "jammed")]
                    .iter()
                    .find(|(k, d, _)| v == self.s_or(k, d))
                    .map(|(_, _, s)| *s)
                    .ok_or_else(|| anyhow!("lock state '{v}' not recognised"))?;
                rt.state = Some(st.into());
            }
            ("number", "state_topic") => {
                let n = num().ok_or_else(|| anyhow!("number '{v}' not numeric"))?;
                rt.state = Some(super::super::demo::fmt_num(n));
            }
            ("select", "state_topic") => {
                let opts = self.list("options");
                if !opts.is_empty() && !opts.iter().any(|o| o == v) {
                    bail!("select option '{v}' not in options");
                }
                rt.state = Some(v.to_owned());
            }
            ("text", "state_topic") => {
                let max = self.f("max").unwrap_or(255.0);
                if value.chars().count() as f64 > max {
                    bail!("text value longer than max {max}");
                }
                rt.state = Some(value.clone());
            }
            ("climate", "swing_horizontal_mode_state_topic") => {
                let list = self.list_or("swing_horizontal_modes", &["on", "off"]);
                if !list.iter().any(|m| m == v) {
                    bail!("swing_horizontal_mode '{v}' not in supported modes");
                }
                rt.attrs.insert("swing_horizontal_mode".into(), json!(v));
            }
            ("valve", "state_topic") => self.apply_valve(v, rt)?,
            ("humidifier", "target_humidity_state_topic" | "current_humidity_topic") => {
                let attr = if key == "current_humidity_topic" { "current_humidity" } else { "humidity" };
                if v.is_empty() || v == "None" {
                    rt.attrs.insert(attr.into(), Value::Null);
                } else {
                    rt.attrs.insert(attr.into(), json!(num().ok_or_else(|| anyhow!("{attr} '{v}' not numeric"))?));
                }
            }
            ("humidifier", "mode_state_topic") => {
                let modes = self.list("modes");
                if v == "None" || v.is_empty() {
                    rt.attrs.insert("mode".into(), Value::Null);
                } else if !modes.iter().any(|m| m == v) {
                    bail!("humidifier mode '{v}' not in modes");
                } else {
                    rt.attrs.insert("mode".into(), json!(v));
                }
            }
            ("humidifier", "action_topic") => {
                if !matches!(v, "off" | "humidifying" | "drying" | "idle") {
                    bail!("humidifier action '{v}' not recognised");
                }
                rt.attrs.insert("action".into(), json!(v));
            }
            ("water_heater", "mode_state_topic") => {
                if !self.list_or("modes", WATER_HEATER_MODES).iter().any(|m| m == v) {
                    bail!("water_heater mode '{v}' not in modes");
                }
                rt.state = Some(v.to_owned());
                rt.attrs.insert("operation_mode".into(), json!(v));
            }
            ("water_heater", "temperature_state_topic" | "current_temperature_topic") => {
                let attr = if key == "current_temperature_topic" { "current_temperature" } else { "temperature" };
                rt.attrs.insert(attr.into(), json!(num().ok_or_else(|| anyhow!("{attr} '{v}' not numeric"))?));
            }
            ("lawn_mower", "activity_state_topic") => {
                if v.is_empty() || v == "None" {
                    rt.state = Some(crate::core::STATE_UNKNOWN.into());
                } else if !LAWN_MOWER_STATES.contains(&v) {
                    bail!("lawn_mower activity '{v}' not recognised");
                } else {
                    rt.state = Some(v.to_owned());
                }
            }
            ("image", "url_topic") => {
                if v.is_empty() {
                    bail!("empty image url");
                }
                rt.attrs.insert("url".into(), json!(v));
                rt.state = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            }
            ("vacuum", "state_topic") => {
                let j: Value = serde_json::from_str(&value).map_err(|e| anyhow!("vacuum state JSON: {e}"))?;
                let o = j.as_object().ok_or_else(|| anyhow!("vacuum state is not a JSON object"))?;
                if let Some(s) = o.get("state").and_then(Value::as_str) {
                    if !VACUUM_STATES.contains(&s) {
                        bail!("vacuum state '{s}' not recognised");
                    }
                    rt.state = Some(s.to_owned());
                }
                if let Some(b) = o.get("battery_level").and_then(Value::as_f64) {
                    rt.attrs.insert("battery_level".into(), json!(b.round() as i64));
                }
                if let Some(f) = o.get("fan_speed") {
                    rt.attrs.insert("fan_speed".into(), f.clone());
                }
            }
            _ => bail!("{}: unhandled topic key {key}", self.component),
        }
        Ok(*rt != before)
    }

    fn apply_json_light(&self, payload: &str, rt: &mut Rt) -> Result<()> {
        let j: Value = serde_json::from_str(payload).map_err(|e| anyhow!("light JSON payload: {e}"))?;
        let o = j.as_object().ok_or_else(|| anyhow!("light JSON payload not an object"))?;
        if let Some(s) = o.get("state").and_then(Value::as_str) {
            rt.state = Some(match s {
                "ON" | "on" => "on".into(),
                "OFF" | "off" => "off".into(),
                _ => crate::core::STATE_UNKNOWN.into(),
            });
        }
        if let Some(b) = o.get("brightness").and_then(Value::as_f64) {
            rt.attrs.insert("brightness".into(), json!((b / self.brightness_scale() * 255.0).round().clamp(0.0, 255.0) as i64));
        }
        if let Some(m) = o.get("color_mode").and_then(Value::as_str) {
            rt.attrs.insert("color_mode".into(), json!(m));
        }
        let mode = o.get("color_mode").and_then(Value::as_str);
        if let Some(t) = o.get("color_temp").and_then(Value::as_f64) {
            if mode.is_none() || mode == Some("color_temp") {
                rt.attrs.insert("color_temp_kelvin".into(), json!(self.mired_to_kelvin(t).round() as i64));
                if mode.is_none() {
                    rt.attrs.insert("color_mode".into(), json!("color_temp"));
                }
            }
        }
        if let Some(c) = o.get("color").and_then(Value::as_object) {
            if mode != Some("color_temp") {
                let g = |k: &str| c.get(k).and_then(Value::as_f64);
                let rgb = if let (Some(r), Some(gg), Some(b)) = (g("r"), g("g"), g("b")) {
                    Some([r, gg, b].map(|x| x.round().clamp(0.0, 255.0) as i64))
                } else if let (Some(x), Some(y)) = (g("x"), g("y")) {
                    rt.attrs.insert("xy_color".into(), json!([x, y]));
                    Some(xy_to_rgb(x, y))
                } else if let (Some(h), Some(s)) = (g("h").or_else(|| g("hue")), g("s").or_else(|| g("saturation"))) {
                    rt.attrs.insert("hs_color".into(), json!([h, s]));
                    Some(hs_to_rgb(h, s))
                } else {
                    None
                };
                if let Some(rgb) = rgb {
                    rt.attrs.insert("rgb_color".into(), json!(rgb));
                    if mode.is_none() {
                        rt.attrs.insert("color_mode".into(), json!("rgb"));
                    }
                }
            }
        }
        if let Some(e) = o.get("effect").and_then(Value::as_str) {
            rt.attrs.insert("effect".into(), json!(e));
        }
        Ok(())
    }

    /// `update` entity: the state topic carries the installed version (plain)
    /// or a JSON object (`installed_version`, `latest_version`, `in_progress`,
    /// `update_percentage`, `title`, ...). Templates HA can render but ours
    /// can't (Zigbee2MQTT uses dict `.get`) fall back to the raw payload's
    /// `update` object, which is where Zigbee2MQTT keeps OTA state.
    fn apply_update(&self, hub: &Arc<Hub>, key: &str, tk: Option<&str>, payload: &str, rt: &mut Rt) {
        let rendered = self.render(hub, tk, payload).ok();
        let raw_update = || serde_json::from_str::<Value>(payload).ok().and_then(|j| j.get("update").and_then(Value::as_object).cloned());
        let parsed = rendered.as_deref().and_then(|r| serde_json::from_str::<Value>(r.trim()).ok()).and_then(|v| v.as_object().cloned());
        let version = |v: Option<&Value>| -> Option<Value> {
            let s = v.and_then(val_str)?;
            let s = s.trim();
            (!s.is_empty() && s != "None" && s != "null").then(|| json!(s))
        };
        match key {
            "json_attributes_topic" => {
                if let Some(o) = parsed.or_else(raw_update) {
                    rt.json_attrs = o;
                }
            }
            "latest_version_topic" => {
                let v = match &rendered {
                    Some(r) if !r.trim().is_empty() => version(Some(&json!(r.trim()))),
                    _ => raw_update().and_then(|u| version(u.get("latest_version"))),
                };
                if let Some(v) = v {
                    rt.attrs.insert("latest_version".into(), v);
                }
            }
            _ => {
                let obj = match (&parsed, &rendered) {
                    (Some(o), _) => Some(o.clone()),
                    (None, Some(r)) if !r.trim().is_empty() && !r.contains('{') => {
                        if let Some(v) = version(Some(&json!(r.trim()))) {
                            rt.attrs.insert("installed_version".into(), v);
                        }
                        None
                    }
                    _ => raw_update(),
                };
                if let Some(o) = obj {
                    if let Some(v) = version(o.get("installed_version")) {
                        rt.attrs.insert("installed_version".into(), v);
                    }
                    if let Some(v) = version(o.get("latest_version")) {
                        rt.attrs.insert("latest_version".into(), v);
                    }
                    for k in ["title", "release_summary", "release_url", "entity_picture"] {
                        if let Some(v) = o.get(k).filter(|v| !v.is_null()) {
                            rt.attrs.insert(k.into(), v.clone());
                        }
                    }
                    let in_progress = o.get("in_progress").and_then(Value::as_bool).or_else(|| o.get("state").and_then(Value::as_str).map(|s| s == "updating"));
                    if let Some(p) = in_progress {
                        rt.attrs.insert("in_progress".into(), json!(p));
                    }
                    let pct = o.get("update_percentage").or_else(|| o.get("progress")).and_then(Value::as_f64);
                    rt.attrs.insert("update_percentage".into(), if in_progress == Some(true) { json!(pct) } else { Value::Null });
                }
            }
        }
        let get = |k: &str| rt.attrs.get(k).and_then(val_str);
        rt.state = match (get("installed_version"), get("latest_version")) {
            (Some(i), Some(l)) => Some(if i != l && get("skipped_version").as_deref() != Some(l.as_str()) { "on" } else { "off" }.into()),
            (Some(_), None) => Some("off".into()),
            _ => None,
        };
    }

    /// `event` entity: the template should yield `{"event_type": ..., ...}`.
    /// Zigbee2MQTT's template needs HA-only Jinja (regex_findall,
    /// dict.from_keys), so when it doesn't render to that, fall back to the
    /// payload's `action` / `event_type`. Messages without one are ignored.
    fn apply_event(&self, hub: &Arc<Hub>, tk: Option<&str>, payload: &str, rt: &mut Rt) -> Result<()> {
        let rendered = self.render(hub, tk, payload).ok();
        let mut attrs = Map::new();
        let from_template = rendered.as_deref().and_then(|r| serde_json::from_str::<Value>(r.trim()).ok()).and_then(|v| v.as_object().cloned()).filter(|o| o.get("event_type").and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        let event_type = if let Some(o) = from_template {
            for (k, v) in o {
                attrs.insert(k, v);
            }
            attrs.get("event_type").and_then(Value::as_str).map(str::to_owned)
        } else {
            match serde_json::from_str::<Value>(payload) {
                Ok(Value::Object(o)) => o.get("event_type").or_else(|| o.get("action")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
                Ok(_) => None,
                Err(_) => rendered.map(|r| r.trim().to_owned()).filter(|s| !s.is_empty() && s != "None"),
            }
        };
        let Some(et) = event_type else { return Ok(()) };
        let types = self.list("event_types");
        if !types.is_empty() && !types.contains(&et) {
            bail!("event type '{et}' not in event_types");
        }
        attrs.insert("event_type".into(), json!(et));
        rt.attrs = attrs;
        rt.state = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        Ok(())
    }

    /// `image_topic` payload: raw bytes, or base64 with `image_encoding: b64`.
    /// Returns `(content_type, bytes)`.
    pub fn image_payload(&self, payload: &[u8]) -> Result<(String, Vec<u8>)> {
        use base64::Engine;
        let bytes = if self.s("image_encoding").as_deref() == Some("b64") {
            let text = std::str::from_utf8(payload).map_err(|_| anyhow!("b64 image payload is not text"))?;
            base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|e| anyhow!("b64 image payload: {e}"))?
        } else {
            payload.to_vec()
        };
        if bytes.is_empty() {
            bail!("empty image payload");
        }
        Ok((self.s_or("content_type", "image/jpeg"), bytes))
    }

    /// `valve` state: a state word, a position (`reports_position`) or a
    /// JSON object `{"state": ..., "position": ...}`.
    fn apply_valve(&self, v: &str, rt: &mut Rt) -> Result<()> {
        let (state, pos) = match serde_json::from_str::<Value>(v) {
            Ok(Value::Object(o)) => (o.get("state").and_then(val_str), o.get("position").and_then(Value::as_f64)),
            Ok(Value::Number(n)) if self.reports_position() => (None, n.as_f64()),
            _ => (Some(v.to_owned()), None),
        };
        if let Some(p) = pos {
            let (closed, open) = self.valve_range();
            let span = open - closed;
            let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((p - closed) / span * 100.0).clamp(0.0, 100.0) };
            rt.attrs.insert("current_position".into(), json!(pct.round() as i64));
            rt.state = Some(if pct > 0.0 { "open" } else { "closed" }.into());
        }
        if let Some(st) = state.filter(|s| !s.is_empty() && s != "None") {
            let mapped = [("state_open", "open", "open"), ("state_opening", "opening", "opening"), ("state_closed", "closed", "closed"), ("state_closing", "closing", "closing")]
                .iter()
                .find(|(k, d, _)| st == self.s_or(k, d))
                .map(|(_, _, s)| *s)
                .ok_or_else(|| anyhow!("valve state '{st}' not recognised"))?;
            rt.state = Some(mapped.into());
        } else if pos.is_none() {
            rt.state = Some(crate::core::STATE_UNKNOWN.into());
        }
        Ok(())
    }

    /// Process an availability message for source `idx`.
    pub fn apply_availability(&self, hub: &Arc<Hub>, idx: usize, payload: &str, rt: &mut Rt) -> bool {
        let av = self.availability();
        let Some(a) = av.get(idx) else { return false };
        let v = match &a.template {
            Some(t) => match render_value(hub, t, payload) {
                Ok(v) => v,
                Err(e) => {
                    tracing::debug!("mqtt availability template: {e:#}");
                    return false;
                }
            },
            None => payload.to_owned(),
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
                crate::template::render(hub, &t, &vars)
            }
            None => Ok(plain),
        }
    }

    /// Build MQTT publishes for an entity service call. Returns the messages
    /// and, if optimistic, the runtime after the command.
    pub fn build_commands(&self, hub: &Arc<Hub>, service: &str, data: &Map<String, Value>, rt: &Rt) -> Result<Commands> {
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let mut out: Vec<(String, String)> = vec![];
        let mut new = rt.clone();
        let cmd_topic = self.s("command_topic");
        let need = |t: &Option<String>| t.clone().ok_or_else(|| anyhow!("{} has no command topic", self.component));
        let topic = |k: &str| self.s(k).ok_or_else(|| anyhow!("{} has no {k}", self.component));
        let str_arg = |k: &str| data.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("{k} required"));
        // Attribute-level optimism: the command changes an attribute that has
        // no state topic, so reflect it locally (the main state is untouched).
        let mut attr_opt = false;
        if let Some(e) = data.get("effect").and_then(Value::as_str) {
            let fx = self.list("effect_list");
            if self.component == "light" && service == "turn_on" && !fx.is_empty() && !fx.iter().any(|x| x == e) {
                bail!("effect '{e}' not in effect_list");
            }
        }
        match (self.component.as_str(), service) {
            ("switch", "turn_on" | "turn_off") => {
                let on = service == "turn_on";
                let p = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                out.push((need(&cmd_topic)?, p));
                new.state = Some(if on { "on" } else { "off" }.into());
            }
            ("light", "turn_off") if self.json_schema() => {
                let mut o = Map::new();
                o.insert("state".into(), json!("OFF"));
                if let Some(t) = num("transition") {
                    o.insert("transition".into(), json!(t));
                }
                self.json_flash(data, &mut o);
                out.push((need(&cmd_topic)?, Value::Object(o).to_string()));
                new.state = Some("off".into());
            }
            ("light", "turn_on") if self.json_schema() => {
                let mut o = Map::new();
                o.insert("state".into(), json!("ON"));
                let modes = self.color_modes();
                if let Some(b) = light_brightness(data) {
                    o.insert("brightness".into(), json!((b / 255.0 * self.brightness_scale()).round() as i64));
                    new.attrs.insert("brightness".into(), json!(b.round() as i64));
                }
                let kelvin = num("color_temp_kelvin").or_else(|| num("kelvin")).or_else(|| num("color_temp").filter(|m| *m > 0.0).map(|m| 1e6 / m));
                if let Some(k) = kelvin.filter(|k| *k > 0.0) {
                    let v = if self.color_temp_kelvin() { k.round() } else { (1e6 / k).round() };
                    o.insert("color_temp".into(), json!(v as i64));
                    new.attrs.insert("color_temp_kelvin".into(), json!(k.round() as i64));
                    new.attrs.insert("color_mode".into(), json!("color_temp"));
                }
                let has = |m: &str| modes.iter().any(|x| x == m);
                if let Some((kind, a, b)) = pair_arg(data, "xy_color").map(|(a, b)| ("xy", a, b)).or_else(|| pair_arg(data, "hs_color").map(|(a, b)| ("hs", a, b))) {
                    let rgb = if kind == "xy" { xy_to_rgb(a, b) } else { hs_to_rgb(a, b) };
                    let color = if kind == "xy" && has("xy") {
                        json!({"x": a, "y": b})
                    } else if kind == "hs" && has("hs") {
                        json!({"h": a, "s": b})
                    } else if has("xy") {
                        let (x, y) = rgb_to_xy(rgb);
                        json!({"x": x, "y": y})
                    } else if has("hs") {
                        let (h, s) = rgb_to_hs(rgb);
                        json!({"h": h, "s": s})
                    } else {
                        json!({"r": rgb[0], "g": rgb[1], "b": rgb[2]})
                    };
                    o.insert("color".into(), color);
                    new.attrs.insert(format!("{kind}_color"), json!([a, b]));
                    new.attrs.insert("rgb_color".into(), json!(rgb));
                    new.attrs.insert("color_mode".into(), json!(kind));
                } else if let Some(rgb) = rgb_arg(data) {
                    let color = if modes.iter().any(|m| m == "rgb" || m == "rgbw" || m == "rgbww") {
                        json!({"r": rgb[0], "g": rgb[1], "b": rgb[2]})
                    } else if modes.iter().any(|m| m == "xy") {
                        let (x, y) = rgb_to_xy(rgb);
                        json!({"x": x, "y": y})
                    } else {
                        let (h, s) = rgb_to_hs(rgb);
                        json!({"h": h, "s": s})
                    };
                    o.insert("color".into(), color);
                    new.attrs.insert("rgb_color".into(), json!(rgb));
                    new.attrs.insert("color_mode".into(), json!("rgb"));
                }
                if let Some(t) = num("transition") {
                    o.insert("transition".into(), json!(t));
                }
                if let Some(e) = data.get("effect").and_then(Value::as_str) {
                    o.insert("effect".into(), json!(e));
                    new.attrs.insert("effect".into(), json!(e));
                }
                self.json_flash(data, &mut o);
                out.push((need(&cmd_topic)?, Value::Object(o).to_string()));
                new.state = Some(if light_brightness(data) == Some(0.0) { "off" } else { "on" }.into());
            }
            ("light", "turn_off") => {
                out.push((need(&cmd_topic)?, self.s_or("payload_off", "OFF")));
                new.state = Some("off".into());
            }
            ("light", "turn_on") => {
                let mut extra: Vec<(String, String)> = vec![];
                let mut sent_brightness = false;
                if let Some(b) = light_brightness(data) {
                    if let Some(t) = self.s("brightness_command_topic") {
                        let v = (b / 255.0 * self.brightness_scale()).round() as i64;
                        extra.push((t, self.cmd_template(hub, "brightness_command_template", json!(v))?));
                        sent_brightness = true;
                    }
                    new.attrs.insert("brightness".into(), json!(b.round() as i64));
                }
                if let (Some(k), Some(t)) = (num("color_temp_kelvin").filter(|k| *k > 0.0), self.s("color_temp_command_topic")) {
                    let v = if self.color_temp_kelvin() { k.round() } else { (1e6 / k).round() } as i64;
                    extra.push((t, self.cmd_template(hub, "color_temp_command_template", json!(v))?));
                    new.attrs.insert("color_temp_kelvin".into(), json!(k.round() as i64));
                    new.attrs.insert("color_mode".into(), json!("color_temp"));
                }
                if let Some(rgb) = rgb_arg(data) {
                    if let Some(t) = self.s("rgb_command_topic") {
                        let p = match self.s("rgb_command_template") {
                            Some(tpl) => {
                                let mut vars = Map::new();
                                vars.insert("red".into(), json!(rgb[0]));
                                vars.insert("green".into(), json!(rgb[1]));
                                vars.insert("blue".into(), json!(rgb[2]));
                                crate::template::render(hub, &tpl, &vars)?
                            }
                            None => format!("{},{},{}", rgb[0], rgb[1], rgb[2]),
                        };
                        extra.push((t, p));
                    } else if let Some(t) = self.s("xy_command_topic") {
                        let (x, y) = rgb_to_xy(rgb);
                        extra.push((t, format!("{x},{y}")));
                    } else if let Some(t) = self.s("hs_command_topic") {
                        let (h, s) = rgb_to_hs(rgb);
                        extra.push((t, format!("{h},{s}")));
                    }
                    new.attrs.insert("rgb_color".into(), json!(rgb));
                    new.attrs.insert("color_mode".into(), json!("rgb"));
                }
                if let (Some(e), Some(t)) = (data.get("effect").and_then(Value::as_str), self.s("effect_command_topic")) {
                    extra.push((t, self.cmd_template(hub, "effect_command_template", json!(e))?));
                    new.attrs.insert("effect".into(), json!(e));
                }
                let on = (need(&cmd_topic)?, self.s_or("payload_on", "ON"));
                match self.s_or("on_command_type", "last").as_str() {
                    "first" => {
                        out.push(on);
                        out.extend(extra);
                    }
                    "brightness" if sent_brightness => out.extend(extra),
                    "brightness" => {
                        // No brightness given: full brightness turns it on.
                        if let Some(t) = self.s("brightness_command_topic") {
                            out.push((t, (self.brightness_scale().round() as i64).to_string()));
                        }
                        out.extend(extra);
                    }
                    _ => {
                        out.extend(extra);
                        out.push(on);
                    }
                }
                new.state = Some("on".into());
            }
            ("fan", "turn_on" | "set_percentage") => {
                let pct = num("percentage");
                if service == "turn_on" || pct.is_some_and(|p| p > 0.0) {
                    if let Some(t) = &cmd_topic {
                        if service == "turn_on" || rt.state.as_deref() != Some("on") {
                            out.push((t.clone(), self.s_or("payload_on", "ON")));
                        }
                    }
                    new.state = Some("on".into());
                }
                if let Some(p) = pct {
                    if p <= 0.0 && service == "set_percentage" {
                        out.push((need(&cmd_topic)?, self.s_or("payload_off", "OFF")));
                        new.state = Some("off".into());
                    } else if let Some(t) = self.s("percentage_command_topic") {
                        let (lo, hi) = (self.speed_min(), self.speed_max());
                        let speed = (p.clamp(0.0, 100.0) / 100.0 * (hi - lo + 1.0) + lo - 1.0).ceil().max(lo) as i64;
                        out.push((t, self.cmd_template(hub, "percentage_command_template", json!(speed))?));
                    }
                    new.attrs.insert("percentage".into(), json!(p.round() as i64));
                }
                if let (true, Some(m)) = (service == "turn_on", data.get("preset_mode").and_then(Value::as_str)) {
                    out.push(self.fan_preset_cmd(hub, m)?);
                    new.attrs.insert("preset_mode".into(), json!(m));
                }
                if out.is_empty() {
                    bail!("fan has no command topic");
                }
            }
            ("fan", "set_preset_mode") => {
                let m = str_arg("preset_mode")?;
                out.push(self.fan_preset_cmd(hub, m)?);
                new.attrs.insert("preset_mode".into(), json!(m));
                attr_opt = !self.has("preset_mode_state_topic");
            }
            ("fan", "oscillate") => {
                let osc = data.get("oscillating").and_then(Value::as_bool).ok_or_else(|| anyhow!("oscillating required"))?;
                let p = if osc { self.s_or("payload_oscillation_on", "oscillate_on") } else { self.s_or("payload_oscillation_off", "oscillate_off") };
                out.push((topic("oscillation_command_topic")?, self.cmd_template(hub, "oscillation_command_template", json!(p))?));
                new.attrs.insert("oscillating".into(), json!(osc));
                attr_opt = !self.has("oscillation_state_topic");
            }
            ("fan", "set_direction") => {
                let d = str_arg("direction")?;
                if d != "forward" && d != "reverse" {
                    bail!("direction must be forward or reverse");
                }
                out.push((topic("direction_command_topic")?, self.cmd_template(hub, "direction_command_template", json!(d))?));
                new.attrs.insert("direction".into(), json!(d));
                attr_opt = !self.has("direction_state_topic");
            }
            ("fan", "turn_off") => {
                out.push((need(&cmd_topic)?, self.s_or("payload_off", "OFF")));
                new.state = Some("off".into());
            }
            ("cover", "open_cover" | "close_cover" | "stop_cover") => {
                let (k, d, st) = match service {
                    "open_cover" => ("payload_open", "OPEN", Some("open")),
                    "close_cover" => ("payload_close", "CLOSE", Some("closed")),
                    _ => ("payload_stop", "STOP", None),
                };
                out.push((need(&cmd_topic)?, self.s_or(k, d)));
                if let Some(s) = st {
                    new.state = Some(s.into());
                    new.attrs.insert("current_position".into(), json!(if s == "open" { 100 } else { 0 }));
                }
            }
            ("cover", "set_cover_position") => {
                let p = num("position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0);
                let t = self.s("set_position_topic").ok_or_else(|| anyhow!("cover has no set_position_topic"))?;
                let (open, closed) = (self.f("position_open").unwrap_or(100.0), self.f("position_closed").unwrap_or(0.0));
                let raw = (closed + (open - closed) * p / 100.0).round() as i64;
                // HA exposes the raw position as `position` (Zigbee2MQTT uses it) and `value`.
                out.push((t, self.cmd_template_vars(hub, "set_position_template", json!(raw), &[("position", json!(raw))])?));
                new.attrs.insert("current_position".into(), json!(p.round() as i64));
                new.state = Some(if p > 0.0 { "open" } else { "closed" }.into());
            }
            ("cover", "open_cover_tilt" | "close_cover_tilt" | "set_cover_tilt_position") => {
                let (lo, hi) = self.tilt_range();
                let raw = match service {
                    "open_cover_tilt" => self.f("tilt_opened_value").unwrap_or(100.0),
                    "close_cover_tilt" => self.f("tilt_closed_value").unwrap_or(0.0),
                    _ => {
                        let p = num("tilt_position").ok_or_else(|| anyhow!("tilt_position required"))?.clamp(0.0, 100.0);
                        (lo + (hi - lo) * p / 100.0).round()
                    }
                };
                let t = topic("tilt_command_topic")?;
                let payload = match self.s("tilt_command_template") {
                    Some(tpl) => {
                        let mut vars = Map::new();
                        vars.insert("value".into(), json!(raw as i64));
                        vars.insert("tilt_position".into(), json!(raw as i64));
                        crate::template::render(hub, &tpl, &vars)?
                    }
                    None => (raw as i64).to_string(),
                };
                out.push((t, payload));
                let span = hi - lo;
                let pct = if span.abs() < f64::EPSILON { 0.0 } else { ((raw - lo) / span * 100.0).clamp(0.0, 100.0) };
                new.attrs.insert("current_tilt_position".into(), json!(pct.round() as i64));
                attr_opt = self.b("tilt_optimistic").unwrap_or(!self.has("tilt_status_topic"));
            }
            ("cover", "stop_cover_tilt") => {
                out.push((need(&cmd_topic)?, self.s_or("payload_stop", "STOP")));
            }
            ("climate", "set_hvac_mode" | "turn_on" | "turn_off") => {
                let mode = match service {
                    "turn_off" => "off".to_owned(),
                    "turn_on" => {
                        let modes = self.list("modes");
                        rt.attrs
                            .get("last_hvac_mode")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| ["heat", "auto", "cool"].iter().find(|m| modes.is_empty() || modes.iter().any(|x| x == *m)).map(|s| (*s).to_owned()))
                            .unwrap_or_else(|| "heat".into())
                    }
                    _ => data.get("hvac_mode").and_then(Value::as_str).ok_or_else(|| anyhow!("hvac_mode required"))?.to_owned(),
                };
                if service != "set_hvac_mode" {
                    if let Some(t) = self.s("power_command_topic") {
                        let p = if service == "turn_on" { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                        out.push((t, p));
                    }
                }
                if let Some(t) = self.s("mode_command_topic") {
                    out.push((t, self.cmd_template(hub, "mode_command_template", json!(mode))?));
                }
                if out.is_empty() {
                    bail!("climate has no mode_command_topic");
                }
                if let Some(cur) = rt.state.as_deref().filter(|s| *s != "off") {
                    new.attrs.insert("last_hvac_mode".into(), json!(cur));
                }
                new.state = Some(mode);
            }
            ("climate", "set_temperature") => {
                const TARGETS: [(&str, &str, &str); 3] = [
                    ("temperature", "temperature_command_topic", "temperature_state_topic"),
                    ("target_temp_low", "temperature_low_command_topic", "temperature_low_state_topic"),
                    ("target_temp_high", "temperature_high_command_topic", "temperature_high_state_topic"),
                ];
                if !TARGETS.iter().any(|(arg, _, _)| num(arg).is_some()) {
                    bail!("temperature or target_temp_low/target_temp_high required");
                }
                if let (Some(m), Some(mt)) = (data.get("hvac_mode").and_then(Value::as_str), self.s("mode_command_topic")) {
                    out.push((mt, self.cmd_template(hub, "mode_command_template", json!(m))?));
                    new.state = Some(m.to_owned());
                }
                for (arg, cmd_key, state_key) in TARGETS {
                    let Some(t) = num(arg) else { continue };
                    let tpl = cmd_key.replace("_topic", "_template");
                    out.push((topic(cmd_key)?, self.cmd_template(hub, &tpl, json!(t))?));
                    new.attrs.insert(arg.into(), json!(t));
                    attr_opt |= !self.has(state_key);
                }
            }
            ("climate", "set_fan_mode" | "set_swing_mode") => {
                let (arg, list) = if service == "set_fan_mode" {
                    ("fan_mode", self.list_or("fan_modes", &["auto", "low", "medium", "high"]))
                } else {
                    ("swing_mode", self.list_or("swing_modes", &["on", "off"]))
                };
                let m = str_arg(arg)?;
                if !list.iter().any(|x| x == m) {
                    bail!("{arg} '{m}' not supported");
                }
                out.push((topic(&format!("{arg}_command_topic"))?, self.cmd_template(hub, &format!("{arg}_command_template"), json!(m))?));
                new.attrs.insert(arg.into(), json!(m));
                attr_opt = !self.has(&format!("{arg}_state_topic"));
            }
            ("climate", "set_preset_mode") => {
                let m = str_arg("preset_mode")?;
                if m != "none" && !self.list("preset_modes").iter().any(|x| x == m) {
                    bail!("preset_mode '{m}' not supported");
                }
                out.push((topic("preset_mode_command_topic")?, self.cmd_template(hub, "preset_mode_command_template", json!(m))?));
                new.attrs.insert("preset_mode".into(), json!(m));
                attr_opt = !self.has("preset_mode_state_topic");
            }
            ("climate", "set_humidity") => {
                let h = num("humidity").ok_or_else(|| anyhow!("humidity required"))?;
                let (min, max) = (self.f("min_humidity").unwrap_or(30.0), self.f("max_humidity").unwrap_or(99.0));
                if h < min || h > max {
                    bail!("humidity {h} out of range [{min}, {max}]");
                }
                let jv = if h.fract() == 0.0 { json!(h as i64) } else { json!(h) };
                out.push((topic("target_humidity_command_topic")?, self.cmd_template(hub, "target_humidity_command_template", jv.clone())?));
                new.attrs.insert("humidity".into(), jv);
                attr_opt = !self.has("target_humidity_state_topic");
            }
            ("lock", "lock" | "unlock") => {
                let lock = service == "lock";
                let p = if lock { self.s_or("payload_lock", "LOCK") } else { self.s_or("payload_unlock", "UNLOCK") };
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(p))?));
                new.state = Some(if lock { "locked" } else { "unlocked" }.into());
            }
            ("button", "press") => {
                let p = self.s_or("payload_press", "PRESS");
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(p))?));
                new.state = Some(chrono::Utc::now().to_rfc3339());
            }
            ("number", "set_value") => {
                let v = num("value").ok_or_else(|| anyhow!("value required"))?;
                let (min, max) = (self.f("min").unwrap_or(1.0), self.f("max").unwrap_or(100.0));
                if v < min || v > max {
                    bail!("value {v} out of range [{min}, {max}]");
                }
                let jv = if v.fract() == 0.0 { json!(v as i64) } else { json!(v) };
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", jv)?));
                new.state = Some(super::super::demo::fmt_num(v));
            }
            ("select", "select_option") => {
                let o = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
                let opts = self.list("options");
                if !opts.is_empty() && !opts.iter().any(|x| x == o) {
                    bail!("invalid option '{o}'");
                }
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(o))?));
                new.state = Some(o.to_owned());
            }
            ("text", "set_value") => {
                let v = data.get("value").and_then(val_str).ok_or_else(|| anyhow!("value required"))?;
                let len = v.chars().count() as f64;
                let (min, max) = (self.f("min").unwrap_or(0.0), self.f("max").unwrap_or(255.0));
                if len < min || len > max {
                    bail!("value must be {min}–{max} characters");
                }
                if let Some(p) = self.s("pattern") {
                    let re = regex::Regex::new(&format!("^(?:{p})$")).map_err(|e| anyhow!("invalid pattern: {e}"))?;
                    if !re.is_match(&v) {
                        bail!("value does not match the pattern {p}");
                    }
                }
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(v))?));
                new.state = Some(v);
            }
            ("siren", "turn_on" | "turn_off" | "toggle") => {
                let on = match service {
                    "toggle" => rt.state.as_deref() != Some("on"),
                    s => s == "turn_on",
                };
                let payload = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                let mut extra: Vec<(&str, Value)> = vec![];
                if on {
                    if let Some(t) = data.get("tone") {
                        let tones = self.list("available_tones");
                        if !tones.is_empty() && !t.as_str().is_some_and(|t| tones.iter().any(|x| x == t)) {
                            bail!("tone {t} not in available_tones");
                        }
                    }
                    for k in ["tone", "duration", "volume_level"] {
                        if let Some(v) = data.get(k) {
                            extra.push((k, v.clone()));
                            new.attrs.insert(k.into(), v.clone());
                        }
                    }
                }
                let tpl = if on { "command_template" } else if self.has("command_off_template") { "command_off_template" } else { "command_template" };
                out.push((need(&cmd_topic)?, self.cmd_template_vars(hub, tpl, json!(payload), &extra)?));
                new.state = Some(if on { "on" } else { "off" }.into());
            }
            ("valve", "open_valve" | "close_valve" | "stop_valve" | "set_valve_position" | "toggle") => {
                let (closed, open) = self.valve_range();
                let service = match service {
                    "toggle" if matches!(rt.state.as_deref(), Some("open" | "opening")) => "close_valve",
                    "toggle" => "open_valve",
                    s => s,
                };
                let pct = match service {
                    "open_valve" => Some(100.0),
                    "close_valve" => Some(0.0),
                    "set_valve_position" => Some(num("position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0)),
                    _ => None,
                };
                let payload = match (service, pct) {
                    ("stop_valve", _) => json!(self.s_or("payload_stop", "STOP")),
                    (_, Some(p)) if self.reports_position() => json!((closed + (open - closed) * p / 100.0).round() as i64),
                    ("set_valve_position", _) => bail!("valve does not report a position"),
                    ("open_valve", _) => json!(self.s_or("payload_open", "OPEN")),
                    _ => json!(self.s_or("payload_close", "CLOSE")),
                };
                out.push((need(&cmd_topic)?, self.cmd_template_vars(hub, "command_template", payload.clone(), &[("position", payload)])?));
                if let Some(p) = pct {
                    if self.reports_position() {
                        new.attrs.insert("current_position".into(), json!(p.round() as i64));
                    }
                    new.state = Some(if p > 0.0 { "open" } else { "closed" }.into());
                }
            }
            ("humidifier", "turn_on" | "turn_off" | "toggle") => {
                let on = match service {
                    "toggle" => rt.state.as_deref() != Some("on"),
                    s => s == "turn_on",
                };
                let p = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(p))?));
                new.state = Some(if on { "on" } else { "off" }.into());
            }
            ("humidifier", "set_humidity") => {
                let h = num("humidity").ok_or_else(|| anyhow!("humidity required"))?;
                let (min, max) = (self.f("min_humidity").unwrap_or(0.0), self.f("max_humidity").unwrap_or(100.0));
                if h < min || h > max {
                    bail!("humidity {h} out of range [{min}, {max}]");
                }
                let jv = if h.fract() == 0.0 { json!(h as i64) } else { json!(h) };
                out.push((topic("target_humidity_command_topic")?, self.cmd_template(hub, "target_humidity_command_template", jv.clone())?));
                new.attrs.insert("humidity".into(), jv);
                attr_opt = !self.has("target_humidity_state_topic");
            }
            ("humidifier", "set_mode") => {
                let m = str_arg("mode")?;
                if !self.list("modes").iter().any(|x| x == m) {
                    bail!("mode '{m}' not in modes");
                }
                out.push((topic("mode_command_topic")?, self.cmd_template(hub, "mode_command_template", json!(m))?));
                new.attrs.insert("mode".into(), json!(m));
                attr_opt = !self.has("mode_state_topic");
            }
            ("water_heater", "set_temperature" | "set_operation_mode" | "turn_on" | "turn_off") => {
                let mode_cmd = |m: &str, out: &mut Vec<(String, String)>, new: &mut Rt| -> Result<()> {
                    if !self.list_or("modes", WATER_HEATER_MODES).iter().any(|x| x == m) {
                        bail!("operation_mode '{m}' not in modes");
                    }
                    out.push((topic("mode_command_topic")?, self.cmd_template(hub, "mode_command_template", json!(m))?));
                    new.state = Some(m.to_owned());
                    new.attrs.insert("operation_mode".into(), json!(m));
                    Ok(())
                };
                match service {
                    "set_temperature" => {
                        let t = num("temperature").ok_or_else(|| anyhow!("temperature required"))?;
                        let unit = self.s("temperature_unit").unwrap_or_else(|| "C".into());
                        let celsius = !unit.to_uppercase().contains('F');
                        let (min, max) = (self.f("min_temp").unwrap_or(if celsius { 43.3 } else { 110.0 }), self.f("max_temp").unwrap_or(if celsius { 60.0 } else { 140.0 }));
                        if t < min || t > max {
                            bail!("temperature {t} out of range [{min}, {max}]");
                        }
                        let jv = if t.fract() == 0.0 { json!(t as i64) } else { json!(t) };
                        out.push((topic("temperature_command_topic")?, self.cmd_template(hub, "temperature_command_template", jv.clone())?));
                        new.attrs.insert("temperature".into(), jv);
                        attr_opt = !self.has("temperature_state_topic");
                        if let Some(m) = data.get("operation_mode").and_then(Value::as_str) {
                            mode_cmd(m, &mut out, &mut new)?;
                        }
                    }
                    "set_operation_mode" => mode_cmd(str_arg("operation_mode")?, &mut out, &mut new)?,
                    _ => {
                        let on = service == "turn_on";
                        let p = if on { self.s_or("payload_on", "ON") } else { self.s_or("payload_off", "OFF") };
                        out.push((topic("power_command_topic")?, self.cmd_template(hub, "power_command_template", json!(p))?));
                        if !on {
                            new.state = Some("off".into());
                        }
                    }
                }
            }
            ("lawn_mower", "start_mowing" | "pause" | "dock") => {
                let (key, tpl, st) = match service {
                    "start_mowing" => ("start_mowing_command_topic", "start_mowing_command_template", "mowing"),
                    "pause" => ("pause_command_topic", "pause_command_template", "paused"),
                    _ => ("dock_command_topic", "dock_command_template", "docked"),
                };
                out.push((topic(key)?, self.cmd_template(hub, tpl, json!(service))?));
                new.state = Some(st.into());
            }
            ("vacuum", "start" | "pause" | "stop" | "return_to_base" | "clean_spot" | "locate" | "start_pause") => {
                use features::vacuum as v;
                let sf = self.supported_features();
                let service = match service {
                    "start_pause" if rt.state.as_deref() == Some("cleaning") => "pause",
                    "start_pause" => "start",
                    s => s,
                };
                let (bit, key, default) = match service {
                    "start" => (v::START, "payload_start", "start"),
                    "pause" => (v::PAUSE, "payload_pause", "pause"),
                    "stop" => (v::STOP, "payload_stop", "stop"),
                    "return_to_base" => (v::RETURN_HOME, "payload_return_to_base", "return_to_base"),
                    "clean_spot" => (v::CLEAN_SPOT, "payload_clean_spot", "clean_spot"),
                    _ => (v::LOCATE, "payload_locate", "locate"),
                };
                if sf & bit == 0 {
                    bail!("this vacuum does not support {service}");
                }
                out.push((need(&cmd_topic)?, self.s_or(key, default)));
                return Ok((out, None));
            }
            ("vacuum", "set_fan_speed") => {
                let speed = str_arg("fan_speed")?;
                let list = self.list("fan_speed_list");
                if !list.is_empty() && !list.iter().any(|x| x == speed) {
                    bail!("fan_speed '{speed}' not in fan_speed_list");
                }
                out.push((topic("set_fan_speed_topic")?, speed.to_owned()));
                return Ok((out, None));
            }
            ("vacuum", "send_command") => {
                let command = str_arg("command")?;
                let payload = match data.get("params") {
                    Some(p) if !p.is_null() => {
                        let mut o = p.as_object().cloned().unwrap_or_default();
                        o.insert("command".into(), json!(command));
                        Value::Object(o).to_string()
                    }
                    _ => command.to_owned(),
                };
                out.push((topic("send_command_topic")?, payload));
                return Ok((out, None));
            }
            ("scene", "turn_on") => {
                out.push((need(&cmd_topic)?, self.cmd_template(hub, "command_template", json!(self.s_or("payload_on", "ON")))?));
                new.state = Some(chrono::Utc::now().to_rfc3339());
            }
            ("update", "install") => {
                let p = self.s("payload_install").ok_or_else(|| anyhow!("update has no payload_install"))?;
                out.push((need(&cmd_topic)?, p));
                return Ok((out, None));
            }
            ("update", "skip" | "clear_skipped") => {
                let latest = rt.attrs.get("latest_version").cloned().unwrap_or(Value::Null);
                if service == "skip" {
                    new.attrs.insert("skipped_version".into(), latest);
                    new.state = Some("off".into());
                } else {
                    new.attrs.remove("skipped_version");
                    let get = |k: &str| new.attrs.get(k).and_then(val_str);
                    if let (Some(i), Some(l)) = (get("installed_version"), get("latest_version")) {
                        new.state = Some(if i != l { "on" } else { "off" }.into());
                    }
                }
                return Ok((out, Some(new)));
            }
            (c, s) => bail!("{c}.{s} not supported by MQTT entity"),
        }
        let optimistic = self.optimistic() || self.component == "button";
        if !optimistic && attr_opt {
            new.state = rt.state.clone();
            return Ok((out, Some(new)));
        }
        Ok((out, optimistic.then_some(new)))
    }

    /// JSON-schema light `flash`: `short`/`long` → flash_time_short/long.
    fn json_flash(&self, data: &Map<String, Value>, o: &mut Map<String, Value>) {
        if self.supported_features() & features::light::FLASH == 0 {
            return;
        }
        match data.get("flash").and_then(Value::as_str) {
            Some("short") => o.insert("flash".into(), json!(self.f("flash_time_short").unwrap_or(2.0) as i64)),
            Some("long") => o.insert("flash".into(), json!(self.f("flash_time_long").unwrap_or(10.0) as i64)),
            _ => None,
        };
    }

    fn fan_preset_cmd(&self, hub: &Arc<Hub>, mode: &str) -> Result<(String, String)> {
        let t = self.s("preset_mode_command_topic").ok_or_else(|| anyhow!("fan has no preset_mode_command_topic"))?;
        if !self.list("preset_modes").iter().any(|m| m == mode) {
            bail!("preset_mode '{mode}' not in preset_modes");
        }
        Ok((t, self.cmd_template(hub, "preset_mode_command_template", json!(mode))?))
    }
}

/// Compare a received value with a configured payload. Boolean payloads
/// (`payload_on: true`, as Zigbee2MQTT sends them) stringify to "True" the
/// HA way; templates render booleans that way too, but raw JSON payloads and
/// `| tojson` give `true`: accept both spellings.
pub fn payload_matches(v: &str, expected: &str) -> bool {
    v == expected || (matches!(expected, "True" | "False") && v.eq_ignore_ascii_case(expected))
}

/// Render a template with `value` and `value_json` (when the payload is JSON).
pub fn render_value(hub: &Arc<Hub>, template: &str, payload: &str) -> Result<String> {
    let mut vars = Map::new();
    vars.insert("value".into(), json!(payload));
    if let Ok(j) = serde_json::from_str::<Value>(payload) {
        vars.insert("value_json".into(), j);
    }
    crate::template::render(hub, template, &vars)
}

fn light_brightness(data: &Map<String, Value>) -> Option<f64> {
    let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    num("brightness").map(|b| b.clamp(0.0, 255.0)).or_else(|| num("brightness_pct").map(|p| (p.clamp(0.0, 100.0) * 255.0 / 100.0).round()))
}

/// `[a, b]` numeric pair argument (`xy_color`, `hs_color`).
fn pair_arg(data: &Map<String, Value>, k: &str) -> Option<(f64, f64)> {
    match data.get(k)?.as_array()?.as_slice() {
        [a, b] => Some((a.as_f64()?, b.as_f64()?)),
        _ => None,
    }
}

fn rgb_arg(data: &Map<String, Value>) -> Option<[i64; 3]> {
    let a = data.get("rgb_color")?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let mut out = [0i64; 3];
    for (i, v) in a.iter().enumerate() {
        out[i] = v.as_f64()?.round().clamp(0.0, 255.0) as i64;
    }
    Some(out)
}

/// CIE xy (full brightness) → sRGB.
pub fn xy_to_rgb(x: f64, y: f64) -> [i64; 3] {
    if y <= 0.0 {
        return [255, 255, 255];
    }
    let z = 1.0 - x - y;
    let (yy, xx, zz) = (1.0, x / y, z / y);
    let mut r = xx * 1.656492 - yy * 0.354851 - zz * 0.255038;
    let mut g = -xx * 0.707196 + yy * 1.655397 + zz * 0.036152;
    let mut b = xx * 0.051713 - yy * 0.121364 + zz * 1.011530;
    let gamma = |c: f64| if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    r = gamma(r).max(0.0);
    g = gamma(g).max(0.0);
    b = gamma(b).max(0.0);
    let m = r.max(g).max(b);
    if m > 1.0 {
        r /= m;
        g /= m;
        b /= m;
    }
    [r, g, b].map(|c| (c * 255.0).round().clamp(0.0, 255.0) as i64)
}

/// sRGB → CIE xy.
pub fn rgb_to_xy(rgb: [i64; 3]) -> (f64, f64) {
    let lin = |c: i64| {
        let c = c as f64 / 255.0;
        if c > 0.04045 {
            ((c + 0.055) / 1.055).powf(2.4)
        } else {
            c / 12.92
        }
    };
    let (r, g, b) = (lin(rgb[0]), lin(rgb[1]), lin(rgb[2]));
    let x = r * 0.664511 + g * 0.154324 + b * 0.162028;
    let y = r * 0.283881 + g * 0.668433 + b * 0.047685;
    let z = r * 0.000088 + g * 0.072310 + b * 0.986039;
    let s = x + y + z;
    if s == 0.0 {
        return (0.3227, 0.329);
    }
    let r4 = |v: f64| (v * 10000.0).round() / 10000.0;
    (r4(x / s), r4(y / s))
}

/// Hue (0-360) / saturation (0-100) → RGB at full value.
pub fn hs_to_rgb(h: f64, s: f64) -> [i64; 3] {
    let s = (s / 100.0).clamp(0.0, 1.0);
    let h = h.rem_euclid(360.0) / 60.0;
    let c = s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as i64 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = 1.0 - c;
    [r, g, b].map(|v| ((v + m) * 255.0).round().clamp(0.0, 255.0) as i64)
}

pub fn rgb_to_hs(rgb: [i64; 3]) -> (f64, f64) {
    let [r, g, b] = rgb.map(|c| c as f64 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max * 100.0 };
    ((h * 10.0).round() / 10.0, (s * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    fn hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        (Hub::new(s, d.path().to_owned()).unwrap(), d)
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn expands_abbreviations_and_base_topic() {
        let raw = obj(json!({
            "~": "zigbee2mqtt/lamp",
            "name": "Lamp",
            "uniq_id": "0x1234_light",
            "stat_t": "~",
            "cmd_t": "~/set",
            "avty": [{"t": "zigbee2mqtt/bridge/state", "pl_avail": "up"}],
            "dev": {"ids": ["0x1234"], "mf": "IKEA", "mdl": "LED1545G12", "sw": "1.2", "name": "Lamp"},
            "unit_of_meas": "°C",
            "json_attr_t": "~/attrs"
        }));
        let c = expand_config(&raw);
        assert_eq!(c["state_topic"], "zigbee2mqtt/lamp");
        assert_eq!(c["command_topic"], "zigbee2mqtt/lamp/set");
        assert_eq!(c["json_attributes_topic"], "zigbee2mqtt/lamp/attrs");
        assert_eq!(c["unique_id"], "0x1234_light");
        assert_eq!(c["unit_of_measurement"], "°C");
        assert!(!c.contains_key("~") && !c.contains_key("stat_t"));
        assert_eq!(c["device"]["manufacturer"], "IKEA");
        assert_eq!(c["device"]["identifiers"], json!(["0x1234"]));
        assert_eq!(c["device"]["sw_version"], "1.2");
        assert_eq!(c["availability"][0]["topic"], "zigbee2mqtt/bridge/state");
        assert_eq!(c["availability"][0]["payload_available"], "up");
        // trailing ~
        let c2 = expand_config(&obj(json!({"~": "base", "stat_t": "pre/~"})));
        assert_eq!(c2["state_topic"], "pre/base");
    }

    #[test]
    fn parses_discovery_topics() {
        assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/light/node1/lamp/config"), Some(("light".into(), Some("node1".into()), "lamp".into())));
        assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/sensor/temp/config"), Some(("sensor".into(), None, "temp".into())));
        assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/sensor/temp/state"), None);
        assert_eq!(parse_discovery_topic("homeassistant", "other/sensor/temp/config"), None);
        assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/a/b/c/d/config"), None);
    }

    #[test]
    fn wildcard_matching() {
        assert!(topic_matches("a/b/c", "a/b/c"));
        assert!(topic_matches("a/+/c", "a/x/c"));
        assert!(!topic_matches("a/+/c", "a/x/y/c"));
        assert!(topic_matches("a/#", "a/x/y/c"));
        assert!(topic_matches("a/#", "a"));
        assert!(topic_matches("#", "anything/at/all"));
        assert!(!topic_matches("#", "$SYS/broker"));
        assert!(!topic_matches("+/x", "$SYS/x"));
        assert!(topic_matches("+/+", "a/b"));
        assert!(!topic_matches("+/+", "a/b/c"));
        assert!(!topic_matches("a/b", "a/b/c"));
        assert!(!topic_matches("a/b/c", "a/b"));
        assert!(topic_matches("zigbee2mqtt/+/action", "zigbee2mqtt/button/action"));
    }

    #[test]
    fn friendly_name_and_device() {
        let d = Disc::new("sensor", None, "x", &obj(json!({"name": "Temperature", "stat_t": "t", "dev": {"ids": "ABC 1", "name": "Kitchen Sensor"}}))).unwrap();
        assert_eq!(d.friendly_name(), "Kitchen Sensor Temperature");
        assert_eq!(d.device_key().as_deref(), Some("mqtt_abc_1"));
        let d = Disc::new("sensor", None, "x", &obj(json!({"name": null, "stat_t": "t", "dev": {"ids": ["p"], "name": "Plug"}}))).unwrap();
        assert_eq!(d.friendly_name(), "Plug");
        assert!(Disc::new("tag", None, "x", &obj(json!({"stat_t": "t"}))).is_err());
        assert!(Disc::new("sensor", None, "x", &obj(json!({}))).is_err());
    }

    #[tokio::test]
    async fn sensor_value_template() {
        let (h, _d) = hub();
        let d = Disc::new("sensor", None, "t", &obj(json!({"name": "Temp", "stat_t": "s/t", "val_tpl": "{{ value_json.temperature | round(1) }}", "unit_of_meas": "°C", "dev_cla": "temperature"}))).unwrap();
        let mut rt = Rt::default();
        assert!(d.apply_message(&h, "state_topic", r#"{"temperature": 21.46, "humidity": 50}"#, &mut rt).unwrap());
        let (st, a) = d.hub_state(&rt, true);
        assert_eq!(st, "21.5");
        assert_eq!(a["unit_of_measurement"], "°C");
        assert_eq!(a["device_class"], "temperature");
        // not connected → unavailable
        assert_eq!(d.hub_state(&rt, false).0, "unavailable");
        // plain value without template
        let d2 = Disc::new("sensor", None, "p", &obj(json!({"stat_t": "s/p"}))).unwrap();
        d2.apply_message(&h, "state_topic", "42", &mut rt).unwrap();
        assert_eq!(rt.state.as_deref(), Some("42"));
        // invalid json in template → error, state untouched
        assert!(d.apply_message(&h, "state_topic", "garbage", &mut rt).is_err());
        assert_eq!(rt.state.as_deref(), Some("42"));
    }

    #[tokio::test]
    async fn json_light_state_and_commands() {
        let (h, _d) = hub();
        let d = Disc::new(
            "light",
            None,
            "lamp",
            &obj(json!({"schema": "json", "name": "Lamp", "stat_t": "z2m/lamp", "cmd_t": "z2m/lamp/set", "brightness": true, "bri_scl": 254, "sup_clrm": ["xy", "color_temp"], "min_mirs": 153, "max_mirs": 500})),
        )
        .unwrap();
        assert!(!d.optimistic());
        let mut rt = Rt::default();
        d.apply_message(&h, "state_topic", r#"{"state":"ON","brightness":127,"color_mode":"color_temp","color_temp":250,"linkquality":80}"#, &mut rt).unwrap();
        let (st, a) = d.hub_state(&rt, true);
        assert_eq!(st, "on");
        assert_eq!(a["brightness"], 128);
        assert_eq!(a["color_temp_kelvin"], 4000);
        assert_eq!(a["color_mode"], "color_temp");
        assert_eq!(a["supported_color_modes"], json!(["xy", "color_temp"]));
        assert_eq!(a["min_color_temp_kelvin"], 2000);
        assert_eq!(a["max_color_temp_kelvin"], 6536);
        assert!(!a.contains_key("linkquality"));
        // xy color
        d.apply_message(&h, "state_topic", r#"{"state":"ON","color_mode":"xy","color":{"x":0.7006,"y":0.2993}}"#, &mut rt).unwrap();
        assert_eq!(rt.attrs["color_mode"], "xy");
        let rgb = rt.attrs["rgb_color"].as_array().unwrap().clone();
        assert!(rgb[0].as_i64().unwrap() > 200 && rgb[1].as_i64().unwrap() < 60, "{rgb:?}");
        // off: brightness hidden
        d.apply_message(&h, "state_topic", r#"{"state":"OFF"}"#, &mut rt).unwrap();
        let (st, a) = d.hub_state(&rt, true);
        assert_eq!(st, "off");
        assert!(!a.contains_key("brightness"));
        // command
        let mut data = Map::new();
        data.insert("brightness_pct".into(), json!(100));
        data.insert("rgb_color".into(), json!([255, 0, 0]));
        let (msgs, opt) = d.build_commands(&h, "turn_on", &data, &rt).unwrap();
        assert!(opt.is_none());
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].0, "z2m/lamp/set");
        let p: Value = serde_json::from_str(&msgs[0].1).unwrap();
        assert_eq!(p["state"], "ON");
        assert_eq!(p["brightness"], 254);
        assert!(p["color"]["x"].as_f64().unwrap() > 0.6);
        let (msgs, _) = d.build_commands(&h, "turn_off", &Map::new(), &rt).unwrap();
        assert_eq!(msgs[0].1, r#"{"state":"OFF"}"#);
    }

    #[tokio::test]
    async fn default_light_and_switch() {
        let (h, _d) = hub();
        let d = Disc::new("light", None, "l", &obj(json!({"cmd_t": "l/set", "stat_t": "l/state", "bri_cmd_t": "l/bri/set", "bri_stat_t": "l/bri", "bri_scl": 100, "pl_on": "1", "pl_off": "0"}))).unwrap();
        let mut rt = Rt::default();
        d.apply_message(&h, "state_topic", "1", &mut rt).unwrap();
        d.apply_message(&h, "brightness_state_topic", "50", &mut rt).unwrap();
        assert_eq!(rt.state.as_deref(), Some("on"));
        assert_eq!(rt.attrs["brightness"], 128);
        assert!(d.apply_message(&h, "state_topic", "weird", &mut rt).is_err());
        let mut data = Map::new();
        data.insert("brightness".into(), json!(255));
        let (msgs, _) = d.build_commands(&h, "turn_on", &data, &rt).unwrap();
        assert_eq!(msgs, vec![("l/bri/set".to_owned(), "100".to_owned()), ("l/set".to_owned(), "1".to_owned())]);

        // optimistic switch (no state topic)
        let s = Disc::new("switch", None, "s", &obj(json!({"cmd_t": "s/set"}))).unwrap();
        let (msgs, opt) = s.build_commands(&h, "turn_on", &Map::new(), &Rt::default()).unwrap();
        assert_eq!(msgs, vec![("s/set".to_owned(), "ON".to_owned())]);
        assert_eq!(opt.unwrap().state.as_deref(), Some("on"));
    }

    #[tokio::test]
    async fn availability_modes() {
        let (h, _d) = hub();
        let d = Disc::new("binary_sensor", None, "b", &obj(json!({"stat_t": "b/s", "avty": [{"t": "a1"}, {"t": "a2", "pl_avail": "1", "pl_not_avail": "0"}], "avty_mode": "all"}))).unwrap();
        let mut rt = Rt::default();
        d.apply_message(&h, "state_topic", "ON", &mut rt).unwrap();
        assert_eq!(d.hub_state(&rt, true).0, "unavailable");
        d.apply_availability(&h, 0, "online", &mut rt);
        assert_eq!(d.hub_state(&rt, true).0, "unavailable");
        d.apply_availability(&h, 1, "1", &mut rt);
        assert_eq!(d.hub_state(&rt, true).0, "on");
        d.apply_availability(&h, 1, "0", &mut rt);
        assert_eq!(d.hub_state(&rt, true).0, "unavailable");
    }

    #[tokio::test]
    async fn cover_fan_number() {
        let (h, _d) = hub();
        let c = Disc::new("cover", None, "c", &obj(json!({"cmd_t": "c/set", "pos_t": "c/pos", "set_pos_t": "c/pos/set"}))).unwrap();
        let mut rt = Rt::default();
        c.apply_message(&h, "position_topic", "40", &mut rt).unwrap();
        assert_eq!(rt.state.as_deref(), Some("open"));
        assert_eq!(rt.attrs["current_position"], 40);
        let mut data = Map::new();
        data.insert("position".into(), json!(0));
        let (msgs, _) = c.build_commands(&h, "set_cover_position", &data, &rt).unwrap();
        assert_eq!(msgs, vec![("c/pos/set".to_owned(), "0".to_owned())]);

        let f = Disc::new("fan", None, "f", &obj(json!({"cmd_t": "f/set", "stat_t": "f/s", "pct_stat_t": "f/p", "pct_cmd_t": "f/p/set", "spd_rng_min": 1, "spd_rng_max": 4}))).unwrap();
        f.apply_message(&h, "percentage_state_topic", "2", &mut rt).unwrap();
        assert_eq!(rt.attrs["percentage"], 50);

        let n = Disc::new("number", None, "n", &obj(json!({"cmd_t": "n/set", "stat_t": "n/s", "min": 0, "max": 10, "cmd_tpl": "{\"v\": {{ value }}}"}))).unwrap();
        let mut d2 = Map::new();
        d2.insert("value".into(), json!(5));
        assert_eq!(n.build_commands(&h, "set_value", &d2, &Rt::default()).unwrap().0, vec![("n/set".to_owned(), "{\"v\": 5}".to_owned())]);
        d2.insert("value".into(), json!(11));
        assert!(n.build_commands(&h, "set_value", &d2, &Rt::default()).is_err());
    }

    fn data(v: Value) -> Map<String, Value> {
        obj(v)
    }

    #[tokio::test]
    async fn light_capabilities() {
        use features::light as l;
        let (h, _d) = hub();
        // Default schema: effect via effect_command_topic, no flash/transition.
        let d = Disc::new("light", None, "l", &obj(json!({"cmd_t": "l/set", "stat_t": "l/s", "bri_cmd_t": "l/b", "fx_cmd_t": "l/fx", "fx_list": ["rainbow", "blink"]}))).unwrap();
        let a = d.static_attrs();
        assert_eq!(a["supported_features"], l::EFFECT);
        assert_eq!(a["supported_color_modes"], json!(["brightness"]));
        assert_eq!(a["color_mode"], "brightness");
        assert_eq!(a["effect_list"], json!(["rainbow", "blink"]));
        let (msgs, _) = d.build_commands(&h, "turn_on", &data(json!({"effect": "blink"})), &Rt::default()).unwrap();
        assert_eq!(msgs, vec![("l/fx".to_owned(), "blink".to_owned()), ("l/set".to_owned(), "ON".to_owned())]);
        assert!(d.build_commands(&h, "turn_on", &data(json!({"effect": "nope"})), &Rt::default()).is_err());
        // Plain on/off light: no features, fixed onoff mode, no effect list.
        let d = Disc::new("light", None, "l2", &obj(json!({"cmd_t": "l2/set", "fx_list": ["x"]}))).unwrap();
        let a = d.static_attrs();
        assert_eq!(a["supported_features"], 0);
        assert_eq!(a["color_mode"], "onoff");
        assert!(!a.contains_key("effect_list"));

        // JSON schema: flash + transition default on, effect opt-in.
        let j = Disc::new("light", None, "j", &obj(json!({"schema": "json", "cmd_t": "j/set", "stat_t": "j/s", "effect": true, "fx_list": ["colorloop"], "sup_clrm": ["hs", "color_temp"], "flsh_tsht": 1}))).unwrap();
        let a = j.static_attrs();
        assert_eq!(a["supported_features"], l::EFFECT | l::FLASH | l::TRANSITION);
        assert!(!a.contains_key("color_mode"), "multi-mode light learns color_mode from state");
        assert_eq!(a["min_color_temp_kelvin"], 2000);
        let (msgs, _) = j.build_commands(&h, "turn_on", &data(json!({"flash": "short", "transition": 2, "effect": "colorloop"})), &Rt::default()).unwrap();
        let p: Value = serde_json::from_str(&msgs[0].1).unwrap();
        assert_eq!(p["flash"], 1);
        assert_eq!(p["transition"], 2.0);
        assert_eq!(p["effect"], "colorloop");
        let (msgs, _) = j.build_commands(&h, "turn_off", &data(json!({"flash": "long"})), &Rt::default()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&msgs[0].1).unwrap()["flash"], 10);
        let j2 = Disc::new("light", None, "j2", &obj(json!({"schema": "json", "cmd_t": "j/set", "flash": false, "transition": false}))).unwrap();
        assert_eq!(j2.static_attrs()["supported_features"], 0);
        let (msgs, _) = j2.build_commands(&h, "turn_on", &data(json!({"flash": "short"})), &Rt::default()).unwrap();
        assert!(!msgs[0].1.contains("flash"));
    }

    #[tokio::test]
    async fn fan_capabilities_and_commands() {
        use features::fan as f;
        let (h, _d) = hub();
        let d = Disc::new(
            "fan",
            None,
            "f",
            &obj(json!({
                "cmd_t": "f/set", "stat_t": "f/s", "pct_cmd_t": "f/p/set", "spd_rng_max": 4,
                "pr_mode_cmd_t": "f/pr/set", "pr_mode_stat_t": "f/pr", "pr_modes": ["auto", "sleep"],
                "osc_cmd_t": "f/osc/set", "osc_stat_t": "f/osc",
                "dir_cmd_t": "f/dir/set"
            })),
        )
        .unwrap();
        let a = d.static_attrs();
        assert_eq!(a["supported_features"], f::TURN_ON | f::TURN_OFF | f::SET_SPEED | f::OSCILLATE | f::DIRECTION | f::PRESET_MODE);
        assert_eq!(a["preset_modes"], json!(["auto", "sleep"]));
        assert_eq!(a["percentage_step"], 25.0);
        // state topics
        let mut rt = Rt::default();
        d.apply_message(&h, "state_topic", "ON", &mut rt).unwrap();
        d.apply_message(&h, "preset_mode_state_topic", "sleep", &mut rt).unwrap();
        d.apply_message(&h, "oscillation_state_topic", "oscillate_on", &mut rt).unwrap();
        assert_eq!(rt.attrs["preset_mode"], "sleep");
        assert_eq!(rt.attrs["oscillating"], true);
        assert!(d.apply_message(&h, "preset_mode_state_topic", "turbo", &mut rt).is_err());
        d.apply_message(&h, "preset_mode_state_topic", "None", &mut rt).unwrap();
        assert_eq!(rt.attrs["preset_mode"], Value::Null);
        // commands
        let (msgs, opt) = d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "auto"})), &rt).unwrap();
        assert_eq!(msgs, vec![("f/pr/set".to_owned(), "auto".to_owned())]);
        assert!(opt.is_none(), "preset has a state topic");
        assert!(d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "turbo"})), &rt).is_err());
        let (msgs, _) = d.build_commands(&h, "oscillate", &data(json!({"oscillating": false})), &rt).unwrap();
        assert_eq!(msgs, vec![("f/osc/set".to_owned(), "oscillate_off".to_owned())]);
        // direction has no state topic → attribute-level optimistic, state untouched
        let (msgs, opt) = d.build_commands(&h, "set_direction", &data(json!({"direction": "reverse"})), &rt).unwrap();
        assert_eq!(msgs, vec![("f/dir/set".to_owned(), "reverse".to_owned())]);
        let opt = opt.unwrap();
        assert_eq!(opt.attrs["direction"], "reverse");
        assert_eq!(opt.state.as_deref(), Some("on"));
        let (msgs, _) = d.build_commands(&h, "turn_on", &data(json!({"preset_mode": "sleep"})), &rt).unwrap();
        assert_eq!(msgs, vec![("f/set".to_owned(), "ON".to_owned()), ("f/pr/set".to_owned(), "sleep".to_owned())]);
        // bare fan: on/off only
        let b = Disc::new("fan", None, "b", &obj(json!({"cmd_t": "b/set"}))).unwrap();
        assert_eq!(b.static_attrs()["supported_features"], f::TURN_ON | f::TURN_OFF);
        assert!(b.build_commands(&h, "oscillate", &data(json!({"oscillating": true})), &Rt::default()).is_err());
    }

    #[tokio::test]
    async fn cover_capabilities_and_tilt() {
        use features::cover as c;
        let (h, _d) = hub();
        let d = Disc::new(
            "cover",
            None,
            "c",
            &obj(json!({"cmd_t": "c/set", "stat_t": "c/s", "pos_t": "c/pos", "set_pos_t": "c/pos/set", "tilt_cmd_t": "c/tilt/set", "tilt_status_t": "c/tilt", "tilt_min": 0, "tilt_max": 180, "dev_cla": "blind"})),
        )
        .unwrap();
        let a = d.static_attrs();
        assert_eq!(a["supported_features"], c::OPEN | c::CLOSE | c::STOP | c::SET_POSITION | c::OPEN_TILT | c::CLOSE_TILT | c::STOP_TILT | c::SET_TILT_POSITION);
        assert_eq!(a["device_class"], "blind");
        let mut rt = Rt::default();
        d.apply_message(&h, "tilt_status_topic", "90", &mut rt).unwrap();
        assert_eq!(rt.attrs["current_tilt_position"], 50);
        let (msgs, opt) = d.build_commands(&h, "set_cover_tilt_position", &data(json!({"tilt_position": 100})), &rt).unwrap();
        assert_eq!(msgs, vec![("c/tilt/set".to_owned(), "180".to_owned())]);
        assert!(opt.is_none());
        let (msgs, _) = d.build_commands(&h, "open_cover_tilt", &Map::new(), &rt).unwrap();
        assert_eq!(msgs, vec![("c/tilt/set".to_owned(), "100".to_owned())]);
        let (msgs, _) = d.build_commands(&h, "stop_cover_tilt", &Map::new(), &rt).unwrap();
        assert_eq!(msgs, vec![("c/set".to_owned(), "STOP".to_owned())]);
        // tilt without status topic → optimistic tilt only
        let o = Disc::new("cover", None, "o", &obj(json!({"cmd_t": "o/set", "stat_t": "o/s", "tilt_cmd_t": "o/t", "pl_stop": null}))).unwrap();
        assert_eq!(o.static_attrs()["supported_features"], c::OPEN | c::CLOSE | c::OPEN_TILT | c::CLOSE_TILT | c::SET_TILT_POSITION);
        let (_, opt) = o.build_commands(&h, "close_cover_tilt", &Map::new(), &Rt::default()).unwrap();
        assert_eq!(opt.unwrap().attrs["current_tilt_position"], 0);
        // position-only cover (no command topic)
        let p = Disc::new("cover", None, "p", &obj(json!({"stat_t": "p/s", "pos_t": "p/pos", "set_pos_t": "p/set"}))).unwrap();
        assert_eq!(p.static_attrs()["supported_features"], c::SET_POSITION);
    }

    #[tokio::test]
    async fn climate_capabilities_and_commands() {
        use features::climate as cf;
        let (h, _d) = hub();
        let d = Disc::new(
            "climate",
            None,
            "hvac",
            &obj(json!({
                "mode_cmd_t": "h/mode/set", "mode_stat_t": "h/mode", "modes": ["off", "heat_cool", "heat"],
                "temp_cmd_t": "h/t/set", "temp_stat_t": "h/t",
                "temp_lo_cmd_t": "h/lo/set", "temp_lo_stat_t": "h/lo", "temp_hi_cmd_t": "h/hi/set",
                "fan_mode_cmd_t": "h/fan/set", "fan_mode_stat_t": "h/fan", "fan_modes": ["low", "high"],
                "swing_mode_cmd_t": "h/swing/set",
                "pr_mode_cmd_t": "h/pr/set", "pr_modes": ["eco", "away"],
                "hum_cmd_t": "h/hum/set", "hum_stat_t": "h/hum", "min_hum": 20,
                "curr_hum_t": "h/curhum", "act_t": "h/act",
                "temp_lo_stat_tpl": "{{ value_json.lo }}"
            })),
        )
        .unwrap();
        let a = d.static_attrs();
        assert_eq!(
            a["supported_features"],
            cf::TARGET_TEMPERATURE | cf::TARGET_TEMPERATURE_RANGE | cf::TARGET_HUMIDITY | cf::FAN_MODE | cf::SWING_MODE | cf::PRESET_MODE | cf::TURN_ON | cf::TURN_OFF
        );
        assert_eq!(a["fan_modes"], json!(["low", "high"]));
        assert_eq!(a["swing_modes"], json!(["on", "off"]));
        assert_eq!(a["preset_modes"], json!(["eco", "away"]));
        assert_eq!(a["min_humidity"], 20.0);
        assert_eq!(a["max_humidity"], 99.0);
        assert!(a["target_temp_low"].is_null());
        assert_eq!(a["hvac_modes"], json!(["off", "heat_cool", "heat"]));
        // incoming
        let mut rt = Rt::default();
        d.apply_message(&h, "mode_state_topic", "heat_cool", &mut rt).unwrap();
        d.apply_message(&h, "temperature_low_state_topic", r#"{"lo": 18.5}"#, &mut rt).unwrap();
        d.apply_message(&h, "fan_mode_state_topic", "high", &mut rt).unwrap();
        d.apply_message(&h, "target_humidity_state_topic", "45", &mut rt).unwrap();
        d.apply_message(&h, "current_humidity_topic", "51", &mut rt).unwrap();
        d.apply_message(&h, "action_topic", "heating", &mut rt).unwrap();
        assert!(d.apply_message(&h, "fan_mode_state_topic", "turbo", &mut rt).is_err());
        let (_, a) = d.hub_state(&rt, true);
        assert_eq!(a["target_temp_low"], 18.5);
        assert_eq!(a["fan_mode"], "high");
        assert_eq!(a["humidity"], 45.0);
        assert_eq!(a["current_humidity"], 51.0);
        assert_eq!(a["hvac_action"], "heating");
        // range set_temperature; high has no state topic → attribute-optimistic
        let (msgs, opt) = d.build_commands(&h, "set_temperature", &data(json!({"target_temp_low": 19, "target_temp_high": 24})), &rt).unwrap();
        assert_eq!(msgs, vec![("h/lo/set".to_owned(), "19.0".to_owned()), ("h/hi/set".to_owned(), "24.0".to_owned())]);
        let opt = opt.unwrap();
        assert_eq!(opt.attrs["target_temp_high"], 24.0);
        assert_eq!(opt.state.as_deref(), Some("heat_cool"));
        let (msgs, opt) = d.build_commands(&h, "set_temperature", &data(json!({"temperature": 21.5})), &rt).unwrap();
        assert_eq!(msgs, vec![("h/t/set".to_owned(), "21.5".to_owned())]);
        assert!(opt.is_none());
        assert!(d.build_commands(&h, "set_temperature", &Map::new(), &rt).is_err());
        // modes
        assert_eq!(d.build_commands(&h, "set_fan_mode", &data(json!({"fan_mode": "low"})), &rt).unwrap().0, vec![("h/fan/set".to_owned(), "low".to_owned())]);
        assert!(d.build_commands(&h, "set_fan_mode", &data(json!({"fan_mode": "auto"})), &rt).is_err());
        let (msgs, opt) = d.build_commands(&h, "set_swing_mode", &data(json!({"swing_mode": "on"})), &rt).unwrap();
        assert_eq!(msgs, vec![("h/swing/set".to_owned(), "on".to_owned())]);
        assert_eq!(opt.unwrap().attrs["swing_mode"], "on");
        let (msgs, opt) = d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "eco"})), &rt).unwrap();
        assert_eq!(msgs, vec![("h/pr/set".to_owned(), "eco".to_owned())]);
        assert_eq!(opt.unwrap().attrs["preset_mode"], "eco");
        assert!(d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "boost"})), &rt).is_err());
        assert_eq!(d.build_commands(&h, "set_humidity", &data(json!({"humidity": 40})), &rt).unwrap().0, vec![("h/hum/set".to_owned(), "40".to_owned())]);
        assert!(d.build_commands(&h, "set_humidity", &data(json!({"humidity": 10})), &rt).is_err());

        // Minimal climate: mode only → just turn on/off.
        let m = Disc::new("climate", None, "m", &obj(json!({"mode_cmd_t": "m/set"}))).unwrap();
        let a = m.static_attrs();
        assert_eq!(a["supported_features"], cf::TURN_ON | cf::TURN_OFF);
        assert!(!a.contains_key("fan_modes") && !a.contains_key("preset_modes") && !a.contains_key("min_humidity"));
        assert!(m.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "eco"})), &Rt::default()).is_err());
    }

    #[tokio::test]
    async fn new_components_text_siren_valve_scene() {
        let (h, _d) = hub();
        let mut rt = Rt::default();
        let t = Disc::new("text", None, "t", &obj(json!({"cmd_t": "t/set", "stat_t": "t/s", "max": 5, "ptrn": "[a-z]+"}))).unwrap();
        t.apply_message(&h, "state_topic", "abc", &mut rt).unwrap();
        assert_eq!(rt.state.as_deref(), Some("abc"));
        assert_eq!(t.static_attrs()["pattern"], "[a-z]+");
        assert_eq!(t.build_commands(&h, "set_value", &data(json!({"value": "xyz"})), &rt).unwrap().0, vec![("t/set".to_owned(), "xyz".to_owned())]);
        assert!(t.build_commands(&h, "set_value", &data(json!({"value": "toolong"})), &rt).is_err());
        assert!(t.build_commands(&h, "set_value", &data(json!({"value": "ABC"})), &rt).is_err());

        let sr = Disc::new("siren", None, "s", &obj(json!({"cmd_t": "s/set", "stat_t": "s/s", "av_tones": ["fire", "burglar"], "cmd_tpl": "{\"warning\": {\"mode\": \"{{ tone | default('emergency') }}\", \"duration\": {{ duration | default(10) }}}}", "cmd_off_tpl": "{\"warning\": {\"mode\": \"stop\"}}"}))).unwrap();
        let feat = sr.supported_features();
        assert_eq!(feat & 0b111, 0b111, "on/off/tones");
        assert_eq!(sr.static_attrs()["available_tones"], json!(["fire", "burglar"]));
        let (m, _) = sr.build_commands(&h, "turn_on", &data(json!({"tone": "fire", "duration": 5})), &rt).unwrap();
        assert_eq!(m[0].1, r#"{"warning": {"mode": "fire", "duration": 5}}"#);
        assert!(sr.build_commands(&h, "turn_on", &data(json!({"tone": "nope"})), &rt).is_err());
        assert_eq!(sr.build_commands(&h, "turn_off", &data(json!({})), &rt).unwrap().0[0].1, r#"{"warning": {"mode": "stop"}}"#);
        let mut srt = Rt::default();
        sr.apply_message(&h, "state_topic", "ON", &mut srt).unwrap();
        assert_eq!(srt.state.as_deref(), Some("on"));

        // valve with position (JSON state) and a plain one
        let v = Disc::new("valve", None, "v", &obj(json!({"cmd_t": "v/set", "stat_t": "v/s", "pos": true, "pos_clsd": 0, "pos_open": 255}))).unwrap();
        let mut vrt = Rt::default();
        v.apply_message(&h, "state_topic", r#"{"state": "opening", "position": 51}"#, &mut vrt).unwrap();
        assert_eq!((vrt.state.as_deref(), vrt.attrs["current_position"].clone()), (Some("opening"), json!(20)));
        assert_ne!(v.supported_features() & feat::VALVE_SET_POSITION, 0);
        assert_eq!(v.build_commands(&h, "set_valve_position", &data(json!({"position": 50})), &vrt).unwrap().0[0].1, "128");
        let pv = Disc::new("valve", None, "pv", &obj(json!({"cmd_t": "pv/set", "stat_t": "pv/s"}))).unwrap();
        let mut prt = Rt::default();
        pv.apply_message(&h, "state_topic", "closed", &mut prt).unwrap();
        assert_eq!(prt.state.as_deref(), Some("closed"));
        assert_eq!(pv.build_commands(&h, "toggle", &data(json!({})), &prt).unwrap().0[0].1, "OPEN");
        assert!(pv.build_commands(&h, "set_valve_position", &data(json!({"position": 5})), &prt).is_err());

        let sc = Disc::new("scene", None, "sc", &obj(json!({"cmd_t": "z2m/Kitchen/set", "pl_on": "{\"scene_recall\": 1}"}))).unwrap();
        let (m, opt) = sc.build_commands(&h, "turn_on", &data(json!({})), &Rt::default()).unwrap();
        assert_eq!(m, vec![("z2m/Kitchen/set".to_owned(), "{\"scene_recall\": 1}".to_owned())]);
        assert!(opt.is_some_and(|r| r.state.is_some()));
    }

    #[tokio::test]
    async fn device_automation_topic_and_z2m_templates() {
        let (h, _d) = hub();
        assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/device_automation/0x1/action_single/config"), Some(("device_automation".into(), Some("0x1".into()), "action_single".into())));
        let d = Disc::new("device_automation", Some("0x1".into()), "action_single", &obj(json!({"atype": "trigger", "t": "z2m/b/action", "type": "action", "stype": "single", "pl": "single"}))).unwrap();
        assert_eq!(d.component, "device_trigger");
        assert!(Disc::new("image", None, "x", &obj(json!({"stat_t": "a"}))).is_err());

        // Z2M cover: set_position_template uses `position`
        let c = Disc::new("cover", None, "c", &obj(json!({"cmd_t": "z/c/set", "pos_t": "z/c", "pos_tpl": "{{ value_json.position }}", "set_pos_t": "z/c/set", "set_pos_tpl": "{ \"position\": {{ position }} }"}))).unwrap();
        let mut rt = Rt::default();
        c.apply_message(&h, "position_topic", r#"{"position": 30}"#, &mut rt).unwrap();
        assert_eq!(rt.attrs["current_position"], 30);
        assert_eq!(c.build_commands(&h, "set_cover_position", &data(json!({"position": 70})), &rt).unwrap().0[0].1, "{ \"position\": 70 }");

        // Z2M fan: dict-literal templates
        let f = Disc::new(
            "fan",
            None,
            "f",
            &obj(json!({"cmd_t": "z/f/set/fan_state", "stat_t": "z/f", "stat_val_tpl": "{{ value_json.fan_state }}", "pct_cmd_t": "z/f/set/fan_mode",
                "pct_cmd_tpl": "{{ {0:'off',1:'low',2:'medium',3:'high',4:'on'}[value] | default('') }}", "pct_stat_t": "z/f",
                "pct_val_tpl": "{{ {'off':0,'low':1,'medium':2,'high':3,'on':4}[value_json.fan_mode] | default('None') }}",
                "pr_mode_cmd_t": "z/f/set/fan_mode", "pr_mode_stat_t": "z/f", "pr_mode_val_tpl": "{{ value_json.fan_mode if value_json.fan_mode in ['smart'] else 'None' | default('None') }}",
                "pr_modes": ["smart"], "spd_rng_min": 1, "spd_rng_max": 4})),
        )
        .unwrap();
        let mut frt = Rt::default();
        let msg = r#"{"fan_state": "ON", "fan_mode": "medium"}"#;
        for k in ["state_topic", "percentage_state_topic", "preset_mode_state_topic"] {
            f.apply_message(&h, k, msg, &mut frt).unwrap();
        }
        assert_eq!((frt.state.as_deref(), frt.attrs["percentage"].clone(), frt.attrs["preset_mode"].clone()), (Some("on"), json!(50), Value::Null));
        assert_eq!(f.build_commands(&h, "set_percentage", &data(json!({"percentage": 75})), &frt).unwrap().0, vec![("z/f/set/fan_mode".to_owned(), "high".to_owned())]);

        // Z2M climate: action template with a None key, swing_horizontal
        let cl = Disc::new("climate", None, "cl", &obj(json!({"mode_cmd_t": "z/t/set/system_mode", "mode_stat_t": "z/t", "mode_stat_tpl": "{{ value_json.system_mode }}", "modes": ["off", "heat"],
            "act_t": "z/t", "act_tpl": "{% set values = {None:None,'idle':'idle','heat':'heating'} %}{{ values[value_json.running_state] }}",
            "swing_h_mode_cmd_t": "z/t/set/swing_h", "swing_h_mode_stat_t": "z/t", "swing_h_mode_stat_tpl": "{{ value_json.swing_h }}", "swing_h_modes": ["left", "right"]}))).unwrap();
        let mut crt = Rt::default();
        let m = r#"{"system_mode": "heat", "running_state": "heat", "swing_h": "left"}"#;
        for k in ["mode_state_topic", "action_topic", "swing_horizontal_mode_state_topic"] {
            cl.apply_message(&h, k, m, &mut crt).unwrap();
        }
        assert_eq!((crt.state.as_deref(), crt.attrs["hvac_action"].clone(), crt.attrs["swing_horizontal_mode"].clone()), (Some("heat"), json!("heating"), json!("left")));
        assert_eq!(cl.static_attrs()["swing_horizontal_modes"], json!(["left", "right"]));

        // JSON light xy / hs arguments
        let l = Disc::new("light", None, "l", &obj(json!({"schema": "json", "cmd_t": "z/l/set", "stat_t": "z/l", "sup_clrm": ["xy", "color_temp"], "brightness": true}))).unwrap();
        let p: Value = serde_json::from_str(&l.build_commands(&h, "turn_on", &data(json!({"xy_color": [0.3, 0.4]})), &Rt::default()).unwrap().0[0].1).unwrap();
        assert_eq!(p["color"], json!({"x": 0.3, "y": 0.4}));
        let p: Value = serde_json::from_str(&l.build_commands(&h, "turn_on", &data(json!({"hs_color": [0.0, 100.0]})), &Rt::default()).unwrap().0[0].1).unwrap();
        assert!(p["color"]["x"].as_f64().unwrap() > 0.6, "red as xy: {p}");
    }

    #[test]
    fn color_conversions_roundtrip() {
        let (x, y) = rgb_to_xy([255, 0, 0]);
        let back = xy_to_rgb(x, y);
        assert!(back[0] == 255 && back[1] < 30 && back[2] < 30, "{back:?}");
        assert_eq!(hs_to_rgb(120.0, 100.0), [0, 255, 0]);
        assert_eq!(rgb_to_hs([0, 0, 255]), (240.0, 100.0));
    }

    #[tokio::test]
    async fn vacuum_state_schema() {
        let (h, _d) = hub();
        // Valetudo-style discovery payload (abbreviated).
        let v = Disc::new(
            "vacuum",
            None,
            "robo",
            &obj(json!({"cmd_t": "valetudo/robo/cmd", "stat_t": "valetudo/robo/state", "set_fan_spd_t": "valetudo/robo/fan/set", "fanspd_lst": ["low", "medium", "max"], "send_cmd_t": "valetudo/robo/custom", "sup_feat": ["start", "pause", "stop", "return_home", "battery", "status", "locate", "fan_speed", "send_command"], "pl_ret": "HOME"})),
        )
        .unwrap();
        let mut rt = Rt::default();
        assert!(v.apply_message(&h, "state_topic", r#"{"state": "cleaning", "battery_level": 61.4, "fan_speed": "max"}"#, &mut rt).unwrap());
        let (st, a) = v.hub_state(&rt, true);
        assert_eq!(st, "cleaning");
        assert_eq!(a["battery_level"], json!(61));
        assert_eq!(a["fan_speed"], json!("max"));
        assert_eq!(a["fan_speed_list"], json!(["low", "medium", "max"]));
        let sf = a["supported_features"].as_u64().unwrap();
        assert!(sf & features::vacuum::FAN_SPEED != 0 && sf & features::vacuum::CLEAN_SPOT == 0);
        assert!(v.apply_message(&h, "state_topic", r#"{"state": "flying"}"#, &mut rt).is_err());

        let (msgs, opt) = v.build_commands(&h, "return_to_base", &Map::new(), &rt).unwrap();
        assert_eq!(msgs, vec![("valetudo/robo/cmd".to_owned(), "HOME".to_owned())]);
        assert!(opt.is_none(), "state comes back on the state topic");
        let (msgs, _) = v.build_commands(&h, "start_pause", &Map::new(), &rt).unwrap();
        assert_eq!(msgs[0].1, "pause", "cleaning → pause");
        let (msgs, _) = v.build_commands(&h, "set_fan_speed", &obj(json!({"fan_speed": "low"})), &rt).unwrap();
        assert_eq!(msgs, vec![("valetudo/robo/fan/set".to_owned(), "low".to_owned())]);
        assert!(v.build_commands(&h, "set_fan_speed", &obj(json!({"fan_speed": "turbo"})), &rt).is_err());
        assert!(v.build_commands(&h, "clean_spot", &Map::new(), &rt).is_err(), "not in supported_features");
        let (msgs, _) = v.build_commands(&h, "send_command", &obj(json!({"command": "zone", "params": {"id": 3}})), &rt).unwrap();
        assert_eq!(msgs[0].0, "valetudo/robo/custom");
        assert_eq!(serde_json::from_str::<Value>(&msgs[0].1).unwrap(), json!({"command": "zone", "id": 3}));
    }

    #[tokio::test]
    async fn humidifier_water_heater_lawn_mower() {
        let (h, _d) = hub();
        let hu = Disc::new(
            "humidifier",
            None,
            "hu",
            &obj(json!({"cmd_t": "hu/set", "stat_t": "hu/state", "hum_cmd_t": "hu/hum/set", "hum_stat_t": "hu/hum", "mode_cmd_t": "hu/mode/set", "mode_stat_t": "hu/mode", "modes": ["normal", "eco"], "curr_hum_t": "hu/cur", "act_t": "hu/act", "min_hum": 30, "max_hum": 80, "dev_cla": "dehumidifier"})),
        )
        .unwrap();
        let a = hu.static_attrs();
        assert_eq!((a["device_class"].clone(), a["min_humidity"].clone(), a["available_modes"].clone()), (json!("dehumidifier"), json!(30.0), json!(["normal", "eco"])));
        assert_eq!(a["supported_features"], json!(features::humidifier::MODES));
        let mut rt = Rt::default();
        for (k, m) in [("state_topic", "ON"), ("target_humidity_state_topic", "55"), ("mode_state_topic", "eco"), ("current_humidity_topic", "61.5"), ("action_topic", "drying")] {
            hu.apply_message(&h, k, m, &mut rt).unwrap();
        }
        let (st, a) = hu.hub_state(&rt, true);
        assert_eq!((st.as_str(), a["humidity"].clone(), a["mode"].clone(), a["current_humidity"].clone(), a["action"].clone()), ("on", json!(55.0), json!("eco"), json!(61.5), json!("drying")));
        assert!(hu.apply_message(&h, "mode_state_topic", "turbo", &mut rt).is_err());
        assert_eq!(hu.build_commands(&h, "set_humidity", &obj(json!({"humidity": 45})), &rt).unwrap().0, vec![("hu/hum/set".to_owned(), "45".to_owned())]);
        assert!(hu.build_commands(&h, "set_humidity", &obj(json!({"humidity": 90})), &rt).is_err());
        assert_eq!(hu.build_commands(&h, "set_mode", &obj(json!({"mode": "normal"})), &rt).unwrap().0[0].1, "normal");
        assert_eq!(hu.build_commands(&h, "turn_off", &Map::new(), &rt).unwrap().0, vec![("hu/set".to_owned(), "OFF".to_owned())]);

        let wh = Disc::new("water_heater", None, "wh", &obj(json!({"mode_cmd_t": "wh/mode/set", "mode_stat_t": "wh/mode", "temp_cmd_t": "wh/t/set", "temp_stat_t": "wh/t", "curr_temp_t": "wh/cur", "pow_cmd_t": "wh/power", "modes": ["off", "eco", "electric"]}))).unwrap();
        let a = wh.static_attrs();
        use features::water_heater as w;
        assert_eq!(a["supported_features"], json!(w::TARGET_TEMPERATURE | w::OPERATION_MODE | w::ON_OFF));
        assert_eq!((a["min_temp"].clone(), a["max_temp"].clone(), a["operation_list"].clone()), (json!(43.3), json!(60.0), json!(["off", "eco", "electric"])));
        let mut rt = Rt::default();
        for (k, m) in [("mode_state_topic", "eco"), ("temperature_state_topic", "55"), ("current_temperature_topic", "48.5")] {
            wh.apply_message(&h, k, m, &mut rt).unwrap();
        }
        let (st, a) = wh.hub_state(&rt, true);
        assert_eq!((st.as_str(), a["temperature"].clone(), a["current_temperature"].clone()), ("eco", json!(55.0), json!(48.5)));
        let (msgs, _) = wh.build_commands(&h, "set_temperature", &obj(json!({"temperature": 50, "operation_mode": "electric"})), &rt).unwrap();
        assert_eq!(msgs, vec![("wh/t/set".to_owned(), "50".to_owned()), ("wh/mode/set".to_owned(), "electric".to_owned())]);
        assert!(wh.build_commands(&h, "set_temperature", &obj(json!({"temperature": 90})), &rt).is_err());
        assert!(wh.build_commands(&h, "set_operation_mode", &obj(json!({"operation_mode": "gas"})), &rt).is_err(), "not in modes");
        assert_eq!(wh.build_commands(&h, "turn_on", &Map::new(), &rt).unwrap().0, vec![("wh/power".to_owned(), "ON".to_owned())]);

        let lm = Disc::new("lawn_mower", None, "lm", &obj(json!({"act_stat_t": "lm/act", "strt_mow_cmd_t": "lm/start", "dock_cmd_t": "lm/dock", "dock_cmd_tpl": "{\"cmd\": \"{{ value }}\"}"}))).unwrap();
        use features::lawn_mower as m;
        assert_eq!(lm.static_attrs()["supported_features"], json!(m::START_MOWING | m::DOCK));
        let mut rt = Rt::default();
        lm.apply_message(&h, "activity_state_topic", "mowing", &mut rt).unwrap();
        assert_eq!(lm.hub_state(&rt, true).0, "mowing");
        assert!(lm.apply_message(&h, "activity_state_topic", "flying", &mut rt).is_err());
        let (msgs, opt) = lm.build_commands(&h, "dock", &Map::new(), &rt).unwrap();
        assert_eq!(msgs, vec![("lm/dock".to_owned(), r#"{"cmd": "dock"}"#.to_owned())]);
        assert!(opt.is_none(), "activity comes back on its topic");
        assert!(lm.build_commands(&h, "pause", &Map::new(), &rt).is_err(), "no pause topic");
        let opt_lm = Disc::new("lawn_mower", None, "lm2", &obj(json!({"strt_mow_cmd_t": "lm2/start"}))).unwrap();
        assert_eq!(opt_lm.build_commands(&h, "start_mowing", &Map::new(), &Rt::default()).unwrap().1.unwrap().state.as_deref(), Some("mowing"), "optimistic");
    }

    #[test]
    fn image_payloads() {
        assert!(Disc::new("image", None, "i", &obj(json!({"name": "x"}))).is_err());
        let raw = Disc::new("image", None, "i", &obj(json!({"img_t": "cam/snap", "cont_type": "image/png"}))).unwrap();
        assert_eq!(raw.image_payload(&[0x89, b'P', b'N', b'G']).unwrap(), ("image/png".to_owned(), vec![0x89, b'P', b'N', b'G']));
        let b64 = Disc::new("image", None, "j", &obj(json!({"img_t": "cam/snap", "img_e": "b64"}))).unwrap();
        assert_eq!(b64.image_payload(b"AQID").unwrap(), ("image/jpeg".to_owned(), vec![1, 2, 3]));
        assert!(b64.image_payload(b"!!").is_err());
        assert!(raw.image_payload(b"").is_err());
        assert!(!raw.optimistic());
        assert_eq!(raw.state_topics().iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec!["image_topic"]);
    }
}
