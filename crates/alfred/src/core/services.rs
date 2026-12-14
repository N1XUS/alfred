//! Service registry: explicit service handlers + entity-owner routing.

use super::hub::Hub;
use super::types::*;
use anyhow::Result;
use async_trait::async_trait;
use dashmap::DashMap;
use futures::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub type ServiceFn = Arc<dyn Fn(Arc<Hub>, ServiceCall) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// Something that owns entities and executes domain services on them
/// (an integration, a plugin process...).
#[async_trait]
pub trait EntityOwner: Send + Sync {
    fn owner_name(&self) -> String;
    /// `call.entity_ids` only contains entities owned by `self`.
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value>;
    /// Downcast hook for owners exposing extra capabilities (e.g. camera images).
    fn as_any(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        None
    }
    /// Only admins may operate these entities (e.g. a switch that opens the Zigbee
    /// network to new devices): a configuration control dressed as a device.
    fn admin_only(&self) -> bool {
        false
    }
}

/// Wraps an owner whose entities only admins may operate ([`EntityOwner::admin_only`]).
pub struct AdminOnlyOwner(pub Arc<dyn EntityOwner>);

#[async_trait]
impl EntityOwner for AdminOnlyOwner {
    fn owner_name(&self) -> String {
        self.0.owner_name()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        self.0.handle_service(hub, call).await
    }
    fn as_any(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        self.0.as_any()
    }
    fn admin_only(&self) -> bool {
        true
    }
}

#[derive(Default)]
pub struct ServiceRegistry {
    handlers: DashMap<(String, String), (ServiceFn, ServiceDesc)>,
    owners: DashMap<String, Arc<dyn EntityOwner>>,
}

impl ServiceRegistry {
    pub fn register(&self, desc: ServiceDesc, f: ServiceFn) {
        self.handlers.insert((desc.domain.clone(), desc.service.clone()), (f, desc));
    }

    pub fn unregister(&self, domain: &str, service: &str) {
        self.handlers.remove(&(domain.to_owned(), service.to_owned()));
    }

    pub fn handler(&self, domain: &str, service: &str) -> Option<ServiceFn> {
        self.handlers.get(&(domain.to_owned(), service.to_owned())).map(|h| h.0.clone())
    }

    /// Who may call `domain.service`: what its registration declared; services
    /// without a registered handler: [`unregistered_access`].
    pub fn access(&self, domain: &str, service: &str) -> Access {
        self.handlers.get(&(domain.to_owned(), service.to_owned())).map_or_else(|| unregistered_access(domain, service), |h| h.1.access)
    }

    pub fn has(&self, domain: &str, service: &str) -> bool {
        self.handlers.contains_key(&(domain.to_owned(), service.to_owned())) || entity_service_desc(domain, service).is_some()
    }

    pub fn set_owner(&self, entity_id: &str, owner: Arc<dyn EntityOwner>) {
        self.owners.insert(entity_id.to_owned(), owner);
    }

    pub fn remove_owner(&self, entity_id: &str) {
        self.owners.remove(entity_id);
    }

    pub fn owner(&self, entity_id: &str) -> Option<Arc<dyn EntityOwner>> {
        self.owners.get(entity_id).map(|o| o.clone())
    }

    pub fn owner_name(&self, entity_id: &str) -> Option<String> {
        self.owners.get(entity_id).map(|o| o.owner_name())
    }

    /// Services: explicit ones + entity services for every domain that has entities.
    pub fn describe(&self, entity_domains: &[String]) -> Vec<ServiceDesc> {
        let mut out: BTreeMap<(String, String), ServiceDesc> = BTreeMap::new();
        for h in self.handlers.iter() {
            out.insert(h.key().clone(), h.value().1.clone());
        }
        for d in entity_domains {
            for (svc, desc) in ENTITY_SERVICES.iter().filter(|(dom, _, _, _)| dom == d).map(|(_, s, n, f)| (*s, (*n, *f))) {
                out.entry((d.clone(), svc.to_owned())).or_insert_with(|| ServiceDesc {
                    domain: d.clone(),
                    service: svc.to_owned(),
                    name: desc.0.to_owned(),
                    description: entity_service_description(d, svc).to_owned(),
                    fields: fields_map(desc.1),
                    access: unregistered_access(d, svc),
                });
            }
        }
        out.into_values().collect()
    }
}

/// Who may call a service nobody registered. Such a call is routed to the owners of
/// the entities it targets, so entity permissions decide (`Control`), except:
/// - entity services that change configuration rather than operate a device
///   (`Configure`): reloading (`timer.reload` reaches the timer's owner), switching
///   automations on / off, `homeassistant` housekeeping;
/// - names the hub reserves for reaching outside the home's entity model (network
///   requests, shell, raw MQTT, device networks, restarting the hub): `Sensitive`.
///   Their real handlers declare it where they register (`rest.call`, `mqtt.publish`,
///   `zwave_js.*`…); this covers the same names before (or without) a handler.
///
/// Also the floor for plugin-declared levels (a plugin cannot declare `reload` or
/// `shell_command.*` member-callable).
pub fn unregistered_access(domain: &str, service: &str) -> Access {
    match (domain, service) {
        ("ai", "ask") => Access::Control,
        ("rest" | "rest_command" | "shell_command" | "command_line" | "python_script" | "ai" | "zwave_js" | "matter" | "system", _)
        | ("mqtt", "publish" | "dump")
        | ("scene", "create")
        | ("homeassistant", "restart" | "stop" | "reload_all" | "reload_core_config") => Access::Sensitive,
        ("homeassistant", "turn_on" | "turn_off" | "toggle" | "update_entity") => Access::Control,
        (_, "reload") | ("automation", "turn_on" | "turn_off" | "toggle") | ("scene", "apply") | ("homeassistant", _) => Access::Configure,
        _ => Access::Control,
    }
}

fn fields_map(spec: &str) -> Map<String, Value> {
    // spec: "brightness:0-255;color_temp_kelvin:2000-6500"
    spec.split(';')
        .filter(|s| !s.is_empty())
        .filter_map(|f| f.split_once(':'))
        .map(|(k, d)| (k.to_owned(), json!({ "description": d, "required": false })))
        .collect()
}

pub fn entity_service_desc(domain: &str, service: &str) -> Option<&'static str> {
    ENTITY_SERVICES.iter().find(|(d, s, _, _)| *d == domain && *s == service).map(|x| x.2)
}

/// Well-known entity services: (domain, service, name, fields).
pub static ENTITY_SERVICES: &[(&str, &str, &str, &str)] = &[
    ("light", "turn_on", "Turn on", "brightness:0-255;brightness_pct:0-100;color_temp_kelvin:Kelvin;rgb_color:[r,g,b];xy_color:[x,y];hs_color:[h,s];transition:seconds;effect:name from effect_list;flash:short|long"),
    ("light", "turn_off", "Turn off", "transition:seconds"),
    ("light", "toggle", "Toggle", ""),
    ("assist_satellite", "announce", "Announce", "message:text to speak;media_id:audio URL instead of a message"),
    ("switch", "turn_on", "Turn on", ""),
    ("switch", "turn_off", "Turn off", ""),
    ("switch", "toggle", "Toggle", ""),
    ("input_boolean", "turn_on", "Turn on", ""),
    ("input_boolean", "turn_off", "Turn off", ""),
    ("input_boolean", "toggle", "Toggle", ""),
    ("fan", "turn_on", "Turn on", "percentage:0-100"),
    ("fan", "turn_off", "Turn off", ""),
    ("fan", "toggle", "Toggle", ""),
    ("fan", "set_percentage", "Set speed", "percentage:0-100"),
    ("fan", "set_preset_mode", "Set preset", "preset_mode:preset name"),
    ("fan", "oscillate", "Oscillate", "oscillating:bool"),
    ("fan", "set_direction", "Set direction", "direction:forward|reverse"),
    ("cover", "open_cover", "Open", ""),
    ("cover", "close_cover", "Close", ""),
    ("cover", "stop_cover", "Stop", ""),
    ("cover", "set_cover_position", "Set position", "position:0-100"),
    ("cover", "toggle", "Toggle", ""),
    ("cover", "open_cover_tilt", "Open tilt", ""),
    ("cover", "close_cover_tilt", "Close tilt", ""),
    ("cover", "stop_cover_tilt", "Stop tilt", ""),
    ("cover", "set_cover_tilt_position", "Set tilt position", "tilt_position:0-100"),
    ("climate", "set_temperature", "Set temperature", "temperature:target;target_temp_low:low (heat_cool);target_temp_high:high (heat_cool);hvac_mode:optional mode"),
    ("climate", "set_fan_mode", "Set fan mode", "fan_mode:fan mode"),
    ("climate", "set_humidity", "Set humidity", "humidity:0-100"),
    ("climate", "set_swing_mode", "Set swing mode", "swing_mode:swing mode"),
    ("climate", "set_hvac_mode", "Set HVAC mode", "hvac_mode:off|heat|cool|auto|heat_cool|dry|fan_only"),
    ("climate", "set_preset_mode", "Set preset", "preset_mode:preset name"),
    ("climate", "turn_on", "Turn on", ""),
    ("climate", "turn_off", "Turn off", ""),
    ("lock", "lock", "Lock", ""),
    ("lock", "unlock", "Unlock", "code:optional"),
    ("media_player", "media_play", "Play", ""),
    ("media_player", "media_pause", "Pause", ""),
    ("media_player", "media_play_pause", "Play/Pause", ""),
    ("media_player", "media_next_track", "Next", ""),
    ("media_player", "media_previous_track", "Previous", ""),
    ("media_player", "volume_set", "Set volume", "volume_level:0-1"),
    ("media_player", "volume_mute", "Mute", "is_volume_muted:bool"),
    ("media_player", "turn_on", "Turn on", ""),
    ("media_player", "turn_off", "Turn off", ""),
    ("media_player", "play_media", "Play media", "media_content_id:id;media_content_type:music|video|url"),
    ("media_player", "media_stop", "Stop", ""),
    ("media_player", "volume_up", "Volume up", ""),
    ("media_player", "volume_down", "Volume down", ""),
    ("media_player", "select_source", "Select source", "source:source name"),
    ("media_player", "shuffle_set", "Shuffle", "shuffle:bool"),
    ("media_player", "repeat_set", "Repeat", "repeat:off|all|one"),
    ("media_player", "media_seek", "Seek", "seek_position:seconds"),
    ("media_player", "select_sound_mode", "Select sound mode", "sound_mode:sound mode name"),
    ("media_player", "browse_media", "Browse media", "media_content_id:id (empty = root);media_content_type:type"),
    ("media_player", "search_media", "Search media", "search_query:text to search for;media_content_type:optional music|track|artist|album|playlist|podcast|episode|audiobook;media_filter_classes:optional list of media classes (same values);limit:results per type (default 5)"),
    ("media_player", "join", "Join", "group_members:media players to group with this one"),
    ("media_player", "unjoin", "Unjoin", ""),
    ("media_player", "clear_playlist", "Clear playlist", ""),
    ("remote", "turn_on", "Turn on", ""),
    ("remote", "turn_off", "Turn off", ""),
    ("remote", "toggle", "Toggle", ""),
    ("remote", "send_command", "Send command", "command:command name(s) or b64:/pronto:/raw: code;device:learned device name;num_repeats:count;delay_secs:seconds;hold_secs:seconds"),
    ("remote", "learn_command", "Learn command", "device:device name;command:command name(s);timeout:seconds"),
    ("remote", "delete_command", "Delete command", "device:device name;command:command name(s)"),
    ("button", "press", "Press", ""),
    ("number", "set_value", "Set value", "value:number"),
    ("input_number", "set_value", "Set value", "value:number"),
    ("select", "select_option", "Select option", "option:value"),
    ("input_select", "select_option", "Select option", "option:value"),
    ("input_text", "set_value", "Set value", "value:text"),
    ("siren", "turn_on", "Turn on", ""),
    ("siren", "turn_off", "Turn off", ""),
    ("vacuum", "start", "Start", ""),
    ("vacuum", "pause", "Pause", ""),
    ("vacuum", "return_to_base", "Return to base", ""),
    ("vacuum", "stop", "Stop", ""),
    ("vacuum", "locate", "Locate", ""),
    ("vacuum", "set_fan_speed", "Set fan speed", "fan_speed:name from fan_speed_list"),
    ("humidifier", "turn_on", "Turn on", ""),
    ("humidifier", "turn_off", "Turn off", ""),
    ("humidifier", "set_humidity", "Set humidity", "humidity:0-100"),
    ("humidifier", "set_mode", "Set mode", "mode:name from available_modes"),
    ("water_heater", "set_temperature", "Set temperature", "temperature:target"),
    ("water_heater", "set_operation_mode", "Set operation mode", "operation_mode:name from operation_list"),
    ("water_heater", "turn_on", "Turn on", ""),
    ("water_heater", "turn_off", "Turn off", ""),
    ("lawn_mower", "start_mowing", "Start mowing", ""),
    ("lawn_mower", "pause", "Pause", ""),
    ("lawn_mower", "dock", "Dock", ""),
    ("valve", "open_valve", "Open", ""),
    ("valve", "close_valve", "Close", ""),
    ("alarm_control_panel", "alarm_arm_home", "Arm home", "code:optional"),
    ("alarm_control_panel", "alarm_arm_away", "Arm away", "code:optional"),
    ("alarm_control_panel", "alarm_disarm", "Disarm", "code:optional"),
    ("alarm_control_panel", "alarm_arm_night", "Arm night", "code:optional"),
    ("alarm_control_panel", "alarm_arm_vacation", "Arm vacation", "code:optional"),
    ("alarm_control_panel", "alarm_arm_custom_bypass", "Arm custom bypass", "code:optional"),
    ("alarm_control_panel", "alarm_trigger", "Trigger", "code:optional"),
    ("valve", "set_valve_position", "Set position", "position:0-100"),
    ("valve", "stop_valve", "Stop", ""),
    ("valve", "toggle", "Toggle", ""),
    ("siren", "toggle", "Toggle", ""),
    ("timer", "start", "Start", "duration:optional HH:MM:SS (overrides the configured duration)"),
    ("timer", "pause", "Pause", ""),
    ("timer", "cancel", "Cancel", ""),
    ("timer", "finish", "Finish", ""),
    ("timer", "change", "Change", "duration:HH:MM:SS to add (negative to subtract)"),
    ("schedule", "get_schedule", "Get schedule", ""),
    ("counter", "increment", "Increment", ""),
    ("counter", "decrement", "Decrement", ""),
    ("counter", "reset", "Reset", ""),
    ("counter", "set_value", "Set value", "value:number"),
    ("todo", "add_item", "Add item", "item:summary;due_date:YYYY-MM-DD;due_datetime:date and time;description:text"),
    ("todo", "update_item", "Update item", "item:uid or summary;rename:new summary;status:needs_action|completed;due_date:YYYY-MM-DD;due_datetime:date and time;description:text"),
    ("todo", "remove_item", "Remove item", "item:uid(s) or summary(ies)"),
    ("todo", "remove_completed_items", "Remove completed items", ""),
    ("todo", "get_items", "Get items", "status:needs_action|completed (optional filter)"),
    ("todo", "move_item", "Move item", "uid:item uid;previous_uid:place after this item (empty = top)"),
    ("notify", "send_message", "Send message", "message:text;title:optional title"),
    ("calendar", "get_events", "Get events", "start_date_time:optional, default now;end_date_time:date and time;duration:HH:MM:SS or {days: n}"),
    ("calendar", "create_event", "Create event", "summary:title;start_date_time:date and time;end_date_time:date and time;start_date:YYYY-MM-DD (all day);end_date:YYYY-MM-DD (exclusive);in:{days: n} or {weeks: n};description:text;location:text;rrule:e.g. FREQ=WEEKLY;BYDAY=TU"),
    ("calendar", "update_event", "Update event", "uid:event uid;summary:title;start_date_time:date and time;end_date_time:date and time;start_date:YYYY-MM-DD;end_date:YYYY-MM-DD;description:text;location:text;rrule:rule or empty"),
    ("calendar", "delete_event", "Delete event", "uid:event uid"),
    ("update", "install", "Install", "version:optional;backup:bool"),
    ("update", "skip", "Skip", ""),
    ("update", "clear_skipped", "Clear skipped", ""),
    ("text", "set_value", "Set value", "value:text"),
    ("date", "set_value", "Set value", "date:YYYY-MM-DD"),
    ("time", "set_value", "Set value", "time:HH:MM:SS"),
    ("datetime", "set_value", "Set value", "datetime:date and time with time zone"),
    ("camera", "turn_on", "Turn on", ""),
    ("camera", "turn_off", "Turn off", ""),
    ("camera", "enable_motion_detection", "Enable motion detection", ""),
    ("camera", "disable_motion_detection", "Disable motion detection", ""),
    ("camera", "snapshot", "Snapshot", "filename:path under the media folder ({entity_id}, {object_id}, {timestamp} placeholders)"),
    ("camera", "record", "Record", "filename:path under the media folder (.mp4);duration:seconds (default 30);lookback:seconds (ignored)"),
    ("camera", "play_stream", "Play stream", "media_player:media_player entity id(s);format:hls|mjpeg (default hls)"),
    ("input_datetime", "set_datetime", "Set", "date:YYYY-MM-DD;time:HH:MM:SS;datetime:YYYY-MM-DD HH:MM:SS;timestamp:unix seconds"),
];

/// Descriptions of entity services (domain, service, description); shown in the service picker.
static ENTITY_SERVICE_DESCRIPTIONS: &[(&str, &str, &str)] = &[
    ("alarm_control_panel", "alarm_arm_home", "Arm the alarm in home mode (after the exit delay)"),
    ("alarm_control_panel", "alarm_arm_away", "Arm the alarm in away mode (after the exit delay)"),
    ("alarm_control_panel", "alarm_arm_night", "Arm the alarm in night mode"),
    ("alarm_control_panel", "alarm_arm_vacation", "Arm the alarm in vacation mode"),
    ("alarm_control_panel", "alarm_arm_custom_bypass", "Arm the alarm with custom bypass"),
    ("alarm_control_panel", "alarm_disarm", "Disarm the alarm (code required when one is set)"),
    ("alarm_control_panel", "alarm_trigger", "Trigger the alarm (pending for the entry delay, then triggered)"),
    ("media_player", "media_seek", "Seek to a position in the current media (seconds)"),
    ("media_player", "browse_media", "Browse the media library of a player (response: {entity_id: BrowseMedia})"),
    ("media_player", "search_media", "Search a player's music service (Spotify: tracks, artists, albums, playlists, podcasts, episodes, audiobooks); response: {entity_id: {result: [{title, media_content_id, media_content_type, media_class, thumbnail, can_play}]}}. Play a result with play_media using its media_content_id; never invent ids"),
    ("media_player", "join", "Group players with this one (Sonos, Cast groups where supported)"),
    ("media_player", "unjoin", "Remove a player from its group"),
    ("lawn_mower", "start_mowing", "Start (or resume) mowing"),
    ("lawn_mower", "pause", "Pause mowing"),
    ("lawn_mower", "dock", "Send the mower back to its dock"),
    ("water_heater", "set_temperature", "Set the target water temperature (optional operation_mode)"),
    ("water_heater", "set_operation_mode", "Set the operation mode (from operation_list)"),
    ("humidifier", "set_mode", "Set the humidifier mode (from available_modes)"),
    ("valve", "open_valve", "Open the valve"),
    ("valve", "close_valve", "Close the valve"),
    ("valve", "set_valve_position", "Move the valve to a position (0 = closed, 100 = open)"),
    ("valve", "stop_valve", "Stop a moving valve"),
    ("siren", "turn_on", "Sound the siren"),
    ("siren", "turn_off", "Silence the siren"),
    ("siren", "toggle", "Toggle the siren"),
    ("timer", "start", "Start or resume the timer; a duration restarts it with that duration"),
    ("timer", "pause", "Pause a running timer"),
    ("timer", "cancel", "Cancel the timer (fires timer.cancelled)"),
    ("timer", "finish", "Finish the timer now (fires timer.finished)"),
    ("timer", "change", "Add time to (or subtract from) a running timer"),
    ("schedule", "get_schedule", "Return the weekly blocks of a schedule"),
    ("counter", "increment", "Add the step to the counter"),
    ("counter", "decrement", "Subtract the step from the counter"),
    ("counter", "reset", "Set the counter back to its initial value"),
    ("counter", "set_value", "Set the counter to a value"),
    ("todo", "add_item", "Add an item to a to-do list"),
    ("todo", "update_item", "Rename, complete or reschedule a to-do item"),
    ("todo", "remove_item", "Remove items from a to-do list"),
    ("todo", "remove_completed_items", "Remove all completed items"),
    ("todo", "get_items", "Return the items of to-do lists (response: {entity_id: {items}})"),
    ("todo", "move_item", "Reorder an item in a to-do list"),
    ("notify", "send_message", "Send a message via notify entities (notify.alfred_ui shows it in the UI)"),
    ("calendar", "get_events", "Return the events of calendars in a period (response: {entity_id: {events}})"),
    ("calendar", "create_event", "Add an event (timed, all-day or recurring) to a calendar"),
    ("calendar", "update_event", "Change an event of a calendar (by uid)"),
    ("calendar", "delete_event", "Delete an event from a calendar (by uid)"),
    ("update", "install", "Install the latest version"),
    ("update", "skip", "Skip the offered version"),
    ("update", "clear_skipped", "Offer a skipped version again"),
    ("text", "set_value", "Set the text value"),
    ("date", "set_value", "Set the date"),
    ("time", "set_value", "Set the time"),
    ("datetime", "set_value", "Set the date and time"),
    ("input_datetime", "set_datetime", "Set the date and/or time of an input_datetime helper"),
];

pub fn entity_service_description(domain: &str, service: &str) -> &'static str {
    ENTITY_SERVICE_DESCRIPTIONS.iter().find(|(d, s, _)| *d == domain && *s == service).map(|x| x.2).unwrap_or("")
}

/// Domains supporting generic on/off/toggle via `homeassistant.*`.
pub fn on_off_services(domain: &str) -> Option<(&'static str, &'static str)> {
    match domain {
        "cover" => Some(("open_cover", "close_cover")),
        "lock" => Some(("unlock", "lock")),
        "valve" => Some(("open_valve", "close_valve")),
        "light" | "switch" | "fan" | "input_boolean" | "media_player" | "climate" | "siren" | "humidifier" | "remote" | "automation" | "script" | "scene" => {
            Some(("turn_on", "turn_off"))
        }
        _ => None,
    }
}

/// Is entity state considered "on" for toggling.
pub fn is_on_state(domain: &str, state: &str) -> bool {
    match domain {
        "cover" | "valve" => state == "open" || state == "opening",
        "lock" => state == "unlocked",
        "media_player" => !matches!(state, "off" | "standby" | "unavailable" | "unknown"),
        "climate" => state != "off" && state != "unavailable",
        _ => state == STATE_ON,
    }
}
