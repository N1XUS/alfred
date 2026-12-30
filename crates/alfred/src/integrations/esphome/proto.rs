//! ESPHome native API messages (subset of `api.proto`), hand-declared with
//! `prost` derives — no build script / protoc. Enums are carried as `int32`
//! (wire compatible). Unknown fields from newer firmware are ignored.

#![allow(missing_docs)]

use prost::Message;

/// Message type ids.
pub mod id {
    pub const HELLO_REQUEST: u16 = 1;
    pub const HELLO_RESPONSE: u16 = 2;
    pub const CONNECT_REQUEST: u16 = 3;
    pub const CONNECT_RESPONSE: u16 = 4;
    pub const DISCONNECT_REQUEST: u16 = 5;
    pub const DISCONNECT_RESPONSE: u16 = 6;
    pub const PING_REQUEST: u16 = 7;
    pub const PING_RESPONSE: u16 = 8;
    pub const DEVICE_INFO_REQUEST: u16 = 9;
    pub const DEVICE_INFO_RESPONSE: u16 = 10;
    pub const LIST_ENTITIES_REQUEST: u16 = 11;
    pub const LIST_BINARY_SENSOR: u16 = 12;
    pub const LIST_COVER: u16 = 13;
    pub const LIST_FAN: u16 = 14;
    pub const LIST_LIGHT: u16 = 15;
    pub const LIST_SENSOR: u16 = 16;
    pub const LIST_SWITCH: u16 = 17;
    pub const LIST_TEXT_SENSOR: u16 = 18;
    pub const LIST_DONE: u16 = 19;
    pub const SUBSCRIBE_STATES_REQUEST: u16 = 20;
    pub const BINARY_SENSOR_STATE: u16 = 21;
    pub const COVER_STATE: u16 = 22;
    pub const FAN_STATE: u16 = 23;
    pub const LIGHT_STATE: u16 = 24;
    pub const SENSOR_STATE: u16 = 25;
    pub const SWITCH_STATE: u16 = 26;
    pub const TEXT_SENSOR_STATE: u16 = 27;
    pub const COVER_COMMAND: u16 = 30;
    pub const FAN_COMMAND: u16 = 31;
    pub const LIGHT_COMMAND: u16 = 32;
    pub const SWITCH_COMMAND: u16 = 33;
    pub const GET_TIME_REQUEST: u16 = 36;
    pub const GET_TIME_RESPONSE: u16 = 37;
    pub const SUBSCRIBE_HOMEASSISTANT_SERVICES: u16 = 34;
    pub const HOMEASSISTANT_ACTION: u16 = 35;
    pub const LIST_SERVICES: u16 = 41;
    pub const EXECUTE_SERVICE: u16 = 42;
    pub const LIST_CLIMATE: u16 = 46;
    pub const CLIMATE_STATE: u16 = 47;
    pub const CLIMATE_COMMAND: u16 = 48;
    pub const LIST_NUMBER: u16 = 49;
    pub const NUMBER_STATE: u16 = 50;
    pub const NUMBER_COMMAND: u16 = 51;
    pub const LIST_SELECT: u16 = 52;
    pub const SELECT_STATE: u16 = 53;
    pub const SELECT_COMMAND: u16 = 54;
    pub const LIST_LOCK: u16 = 58;
    pub const LOCK_STATE: u16 = 59;
    pub const LOCK_COMMAND: u16 = 60;
    pub const LIST_BUTTON: u16 = 61;
    pub const BUTTON_COMMAND: u16 = 62;
    pub const SUBSCRIBE_VOICE_ASSISTANT_REQUEST: u16 = 89;
    pub const VOICE_ASSISTANT_REQUEST: u16 = 90;
    pub const VOICE_ASSISTANT_RESPONSE: u16 = 91;
    pub const VOICE_ASSISTANT_EVENT_RESPONSE: u16 = 92;
    pub const VOICE_ASSISTANT_AUDIO: u16 = 106;
    pub const LIST_UPDATE: u16 = 116;
    pub const UPDATE_STATE: u16 = 117;
    pub const UPDATE_COMMAND: u16 = 118;
    pub const VOICE_ASSISTANT_ANNOUNCE_REQUEST: u16 = 119;
    pub const VOICE_ASSISTANT_ANNOUNCE_FINISHED: u16 = 120;
    pub const SET_KEY_REQUEST: u16 = 124;
    pub const SET_KEY_RESPONSE: u16 = 125;
}

/// Light capability bits (ColorMode values are combinations).
pub mod color_cap {
    pub const ON_OFF: i32 = 1;
    pub const BRIGHTNESS: i32 = 2;
    pub const WHITE: i32 = 4;
    pub const COLOR_TEMPERATURE: i32 = 8;
    pub const COLD_WARM_WHITE: i32 = 16;
    pub const RGB: i32 = 32;
}

#[derive(Clone, PartialEq, Message)]
pub struct HelloRequest {
    #[prost(string, tag = "1")]
    pub client_info: String,
    #[prost(uint32, tag = "2")]
    pub api_version_major: u32,
    #[prost(uint32, tag = "3")]
    pub api_version_minor: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct HelloResponse {
    #[prost(uint32, tag = "1")]
    pub api_version_major: u32,
    #[prost(uint32, tag = "2")]
    pub api_version_minor: u32,
    #[prost(string, tag = "3")]
    pub server_info: String,
    #[prost(string, tag = "4")]
    pub name: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectRequest {
    #[prost(string, tag = "1")]
    pub password: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectResponse {
    #[prost(bool, tag = "1")]
    pub invalid_password: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct Empty {}

#[derive(Clone, PartialEq, Message)]
pub struct DeviceInfoResponse {
    #[prost(bool, tag = "1")]
    pub uses_password: bool,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub mac_address: String,
    #[prost(string, tag = "4")]
    pub esphome_version: String,
    #[prost(string, tag = "5")]
    pub compilation_time: String,
    #[prost(string, tag = "6")]
    pub model: String,
    #[prost(bool, tag = "7")]
    pub has_deep_sleep: bool,
    #[prost(string, tag = "8")]
    pub project_name: String,
    #[prost(string, tag = "9")]
    pub project_version: String,
    #[prost(uint32, tag = "10")]
    pub webserver_port: u32,
    #[prost(string, tag = "12")]
    pub manufacturer: String,
    #[prost(string, tag = "13")]
    pub friendly_name: String,
    #[prost(string, tag = "16")]
    pub suggested_area: String,
    #[prost(uint32, tag = "14")]
    pub legacy_voice_assistant_version: u32,
    #[prost(uint32, tag = "17")]
    pub voice_assistant_feature_flags: u32,
    #[prost(uint32, tag = "11")]
    pub legacy_bluetooth_proxy_version: u32,
    /// Bluetooth proxy feature bits (see `ble_proxy::feature`).
    #[prost(uint32, tag = "15")]
    pub bluetooth_proxy_feature_flags: u32,
    #[prost(string, tag = "18")]
    pub bluetooth_mac_address: String,
    /// It has no key yet and takes one ([`SetKeyRequest`]).
    #[prost(bool, tag = "26")]
    pub takes_key: bool,
}

/// `NoiseEncryptionSetKeyRequest`: the key as base64 text.
#[derive(Clone, PartialEq, Message)]
pub struct SetKeyRequest {
    #[prost(bytes = "vec", tag = "1")]
    pub key: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SetKeyResponse {
    #[prost(bool, tag = "1")]
    pub success: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesBinarySensorResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub device_class: String,
    #[prost(bool, tag = "7")]
    pub disabled_by_default: bool,
    #[prost(string, tag = "8")]
    pub icon: String,
    #[prost(int32, tag = "9")]
    pub entity_category: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesCoverResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(bool, tag = "5")]
    pub assumed_state: bool,
    #[prost(bool, tag = "6")]
    pub supports_position: bool,
    #[prost(bool, tag = "7")]
    pub supports_tilt: bool,
    #[prost(string, tag = "8")]
    pub device_class: String,
    #[prost(bool, tag = "9")]
    pub disabled_by_default: bool,
    #[prost(string, tag = "10")]
    pub icon: String,
    #[prost(int32, tag = "11")]
    pub entity_category: i32,
    #[prost(bool, tag = "12")]
    pub supports_stop: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesFanResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(bool, tag = "5")]
    pub supports_oscillation: bool,
    #[prost(bool, tag = "6")]
    pub supports_speed: bool,
    #[prost(bool, tag = "7")]
    pub supports_direction: bool,
    #[prost(int32, tag = "8")]
    pub supported_speed_count: i32,
    #[prost(bool, tag = "9")]
    pub disabled_by_default: bool,
    #[prost(string, tag = "10")]
    pub icon: String,
    #[prost(int32, tag = "11")]
    pub entity_category: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesLightResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(bool, tag = "5")]
    pub legacy_supports_brightness: bool,
    #[prost(bool, tag = "6")]
    pub legacy_supports_rgb: bool,
    #[prost(bool, tag = "8")]
    pub legacy_supports_color_temperature: bool,
    #[prost(float, tag = "9")]
    pub min_mireds: f32,
    #[prost(float, tag = "10")]
    pub max_mireds: f32,
    #[prost(string, repeated, tag = "11")]
    pub effects: Vec<String>,
    #[prost(int32, repeated, tag = "12")]
    pub supported_color_modes: Vec<i32>,
    #[prost(bool, tag = "13")]
    pub disabled_by_default: bool,
    #[prost(string, tag = "14")]
    pub icon: String,
    #[prost(int32, tag = "15")]
    pub entity_category: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesSensorResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(string, tag = "6")]
    pub unit_of_measurement: String,
    #[prost(int32, tag = "7")]
    pub accuracy_decimals: i32,
    #[prost(bool, tag = "8")]
    pub force_update: bool,
    #[prost(string, tag = "9")]
    pub device_class: String,
    #[prost(int32, tag = "10")]
    pub state_class: i32,
    #[prost(bool, tag = "12")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "13")]
    pub entity_category: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesSwitchResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(bool, tag = "6")]
    pub assumed_state: bool,
    #[prost(bool, tag = "7")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "8")]
    pub entity_category: i32,
    #[prost(string, tag = "9")]
    pub device_class: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesTextSensorResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(bool, tag = "6")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "7")]
    pub entity_category: i32,
    #[prost(string, tag = "8")]
    pub device_class: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesClimateResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(bool, tag = "5")]
    pub supports_current_temperature: bool,
    #[prost(bool, tag = "6")]
    pub supports_two_point_target_temperature: bool,
    #[prost(int32, repeated, tag = "7")]
    pub supported_modes: Vec<i32>,
    #[prost(float, tag = "8")]
    pub visual_min_temperature: f32,
    #[prost(float, tag = "9")]
    pub visual_max_temperature: f32,
    #[prost(float, tag = "10")]
    pub visual_target_temperature_step: f32,
    #[prost(bool, tag = "12")]
    pub supports_action: bool,
    #[prost(bool, tag = "18")]
    pub disabled_by_default: bool,
    #[prost(string, tag = "19")]
    pub icon: String,
    #[prost(int32, tag = "20")]
    pub entity_category: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesNumberResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(float, tag = "6")]
    pub min_value: f32,
    #[prost(float, tag = "7")]
    pub max_value: f32,
    #[prost(float, tag = "8")]
    pub step: f32,
    #[prost(bool, tag = "9")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "10")]
    pub entity_category: i32,
    #[prost(string, tag = "11")]
    pub unit_of_measurement: String,
    #[prost(int32, tag = "12")]
    pub mode: i32,
    #[prost(string, tag = "13")]
    pub device_class: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesSelectResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(string, repeated, tag = "6")]
    pub options: Vec<String>,
    #[prost(bool, tag = "7")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "8")]
    pub entity_category: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesLockResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(bool, tag = "6")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "7")]
    pub entity_category: i32,
    #[prost(bool, tag = "8")]
    pub assumed_state: bool,
    #[prost(bool, tag = "9")]
    pub supports_open: bool,
    #[prost(bool, tag = "10")]
    pub requires_code: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesButtonResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(bool, tag = "6")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "7")]
    pub entity_category: i32,
    #[prost(string, tag = "8")]
    pub device_class: String,
}

/// `update` entity (firmware served by e.g. `update: platform: http_request`).
#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesUpdateResponse {
    #[prost(string, tag = "1")]
    pub object_id: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "5")]
    pub icon: String,
    #[prost(bool, tag = "6")]
    pub disabled_by_default: bool,
    #[prost(int32, tag = "7")]
    pub entity_category: i32,
    #[prost(string, tag = "8")]
    pub device_class: String,
}

// ---------------- states ----------------

#[derive(Clone, PartialEq, Message)]
pub struct BinarySensorStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub state: bool,
    #[prost(bool, tag = "3")]
    pub missing_state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct CoverStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(int32, tag = "2")]
    pub legacy_state: i32,
    #[prost(float, tag = "3")]
    pub position: f32,
    #[prost(float, tag = "4")]
    pub tilt: f32,
    /// 0 idle, 1 opening, 2 closing
    #[prost(int32, tag = "5")]
    pub current_operation: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct FanStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub state: bool,
    #[prost(bool, tag = "3")]
    pub oscillating: bool,
    /// 0 forward, 1 reverse
    #[prost(int32, tag = "5")]
    pub direction: i32,
    #[prost(int32, tag = "6")]
    pub speed_level: i32,
    #[prost(string, tag = "7")]
    pub preset_mode: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct LightStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub state: bool,
    #[prost(float, tag = "3")]
    pub brightness: f32,
    #[prost(float, tag = "4")]
    pub red: f32,
    #[prost(float, tag = "5")]
    pub green: f32,
    #[prost(float, tag = "6")]
    pub blue: f32,
    #[prost(float, tag = "7")]
    pub white: f32,
    #[prost(float, tag = "8")]
    pub color_temperature: f32,
    #[prost(string, tag = "9")]
    pub effect: String,
    #[prost(float, tag = "10")]
    pub color_brightness: f32,
    #[prost(int32, tag = "11")]
    pub color_mode: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct SensorStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(float, tag = "2")]
    pub state: f32,
    #[prost(bool, tag = "3")]
    pub missing_state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct SwitchStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct TextSensorStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(string, tag = "2")]
    pub state: String,
    #[prost(bool, tag = "3")]
    pub missing_state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ClimateStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(int32, tag = "2")]
    pub mode: i32,
    #[prost(float, tag = "3")]
    pub current_temperature: f32,
    #[prost(float, tag = "4")]
    pub target_temperature: f32,
    #[prost(float, tag = "5")]
    pub target_temperature_low: f32,
    #[prost(float, tag = "6")]
    pub target_temperature_high: f32,
    #[prost(int32, tag = "8")]
    pub action: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct NumberStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(float, tag = "2")]
    pub state: f32,
    #[prost(bool, tag = "3")]
    pub missing_state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct SelectStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(string, tag = "2")]
    pub state: String,
    #[prost(bool, tag = "3")]
    pub missing_state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct LockStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    /// 0 none, 1 locked, 2 unlocked, 3 jammed, 4 locking, 5 unlocking
    #[prost(int32, tag = "2")]
    pub state: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct UpdateStateResponse {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub missing_state: bool,
    #[prost(bool, tag = "3")]
    pub in_progress: bool,
    #[prost(bool, tag = "4")]
    pub has_progress: bool,
    /// 0–100
    #[prost(float, tag = "5")]
    pub progress: f32,
    #[prost(string, tag = "6")]
    pub current_version: String,
    #[prost(string, tag = "7")]
    pub latest_version: String,
    #[prost(string, tag = "8")]
    pub title: String,
    #[prost(string, tag = "9")]
    pub release_summary: String,
    #[prost(string, tag = "10")]
    pub release_url: String,
}

// ---------------- commands ----------------

#[derive(Clone, PartialEq, Message)]
pub struct SwitchCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub state: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct LightCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub has_state: bool,
    #[prost(bool, tag = "3")]
    pub state: bool,
    #[prost(bool, tag = "4")]
    pub has_brightness: bool,
    #[prost(float, tag = "5")]
    pub brightness: f32,
    #[prost(bool, tag = "6")]
    pub has_rgb: bool,
    #[prost(float, tag = "7")]
    pub red: f32,
    #[prost(float, tag = "8")]
    pub green: f32,
    #[prost(float, tag = "9")]
    pub blue: f32,
    #[prost(bool, tag = "12")]
    pub has_color_temperature: bool,
    #[prost(float, tag = "13")]
    pub color_temperature: f32,
    #[prost(bool, tag = "14")]
    pub has_transition_length: bool,
    #[prost(uint32, tag = "15")]
    pub transition_length: u32,
    #[prost(bool, tag = "18")]
    pub has_effect: bool,
    #[prost(string, tag = "19")]
    pub effect: String,
    #[prost(bool, tag = "22")]
    pub has_color_mode: bool,
    #[prost(int32, tag = "23")]
    pub color_mode: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct CoverCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "4")]
    pub has_position: bool,
    #[prost(float, tag = "5")]
    pub position: f32,
    #[prost(bool, tag = "6")]
    pub has_tilt: bool,
    #[prost(float, tag = "7")]
    pub tilt: f32,
    #[prost(bool, tag = "8")]
    pub stop: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct FanCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub has_state: bool,
    #[prost(bool, tag = "3")]
    pub state: bool,
    #[prost(bool, tag = "6")]
    pub has_oscillating: bool,
    #[prost(bool, tag = "7")]
    pub oscillating: bool,
    #[prost(bool, tag = "8")]
    pub has_direction: bool,
    #[prost(int32, tag = "9")]
    pub direction: i32,
    #[prost(bool, tag = "10")]
    pub has_speed_level: bool,
    #[prost(int32, tag = "11")]
    pub speed_level: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ClimateCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(bool, tag = "2")]
    pub has_mode: bool,
    #[prost(int32, tag = "3")]
    pub mode: i32,
    #[prost(bool, tag = "4")]
    pub has_target_temperature: bool,
    #[prost(float, tag = "5")]
    pub target_temperature: f32,
    #[prost(bool, tag = "6")]
    pub has_target_temperature_low: bool,
    #[prost(float, tag = "7")]
    pub target_temperature_low: f32,
    #[prost(bool, tag = "8")]
    pub has_target_temperature_high: bool,
    #[prost(float, tag = "9")]
    pub target_temperature_high: f32,
}

#[derive(Clone, PartialEq, Message)]
pub struct NumberCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(float, tag = "2")]
    pub state: f32,
}

#[derive(Clone, PartialEq, Message)]
pub struct SelectCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(string, tag = "2")]
    pub state: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct LockCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    /// 0 unlock, 1 lock, 2 open
    #[prost(int32, tag = "2")]
    pub command: i32,
    #[prost(bool, tag = "3")]
    pub has_code: bool,
    #[prost(string, tag = "4")]
    pub code: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ButtonCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
}

/// 0 none, 1 install (UPDATE_COMMAND_UPDATE), 2 check.
#[derive(Clone, PartialEq, Message)]
pub struct UpdateCommandRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(int32, tag = "2")]
    pub command: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetTimeResponse {
    #[prost(fixed32, tag = "1")]
    pub epoch_seconds: u32,
}

/// An action the firmware declares (`api: actions:`).
#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesServicesResponse {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(fixed32, tag = "2")]
    pub key: u32,
    #[prost(message, repeated, tag = "3")]
    pub args: Vec<ListEntitiesServicesArgument>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListEntitiesServicesArgument {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(int32, tag = "2")]
    pub r#type: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ExecuteServiceRequest {
    #[prost(fixed32, tag = "1")]
    pub key: u32,
    #[prost(message, repeated, tag = "2")]
    pub args: Vec<ExecuteServiceArgument>,
}

/// One value, in the field of its declared type.
#[derive(Clone, PartialEq, Message)]
pub struct ExecuteServiceArgument {
    #[prost(bool, tag = "1")]
    pub bool_: bool,
    #[prost(float, tag = "3")]
    pub float_: f32,
    #[prost(string, tag = "4")]
    pub string_: String,
    #[prost(sint32, tag = "5")]
    pub int_: i32,
}

/// A service call or (`is_event`) an event from the board.
#[derive(Clone, PartialEq, Message)]
pub struct HomeassistantActionRequest {
    #[prost(string, tag = "1")]
    pub service: String,
    #[prost(message, repeated, tag = "2")]
    pub data: Vec<HomeassistantServiceMap>,
    #[prost(bool, tag = "5")]
    pub is_event: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct HomeassistantServiceMap {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

/// Encode a message to bytes.
pub fn enc<M: Message>(m: &M) -> Vec<u8> {
    m.encode_to_vec()
}

/// ClimateMode enum → HA hvac mode.
pub fn climate_mode_name(m: i32) -> &'static str {
    match m {
        0 => "off",
        1 => "heat_cool",
        2 => "cool",
        3 => "heat",
        4 => "fan_only",
        5 => "dry",
        6 => "auto",
        _ => "unknown",
    }
}

pub fn climate_mode_from(name: &str) -> Option<i32> {
    Some(match name {
        "off" => 0,
        "heat_cool" => 1,
        "cool" => 2,
        "heat" => 3,
        "fan_only" => 4,
        "dry" => 5,
        "auto" => 6,
        _ => return None,
    })
}

pub fn climate_action_name(a: i32) -> &'static str {
    match a {
        0 => "off",
        2 => "cooling",
        3 => "heating",
        4 => "idle",
        5 => "drying",
        6 => "fan",
        _ => "idle",
    }
}

// ---------------------------------------------------------------- voice assistant

/// DeviceInfo `voice_assistant_feature_flags` bits.
pub mod va_feature {
    pub const VOICE_ASSISTANT: u32 = 1;
    pub const SPEAKER: u32 = 2;
    pub const API_AUDIO: u32 = 4;
    pub const TIMERS: u32 = 8;
    pub const ANNOUNCE: u32 = 16;
    pub const START_CONVERSATION: u32 = 32;
}

/// SubscribeVoiceAssistantRequest flags.
pub const VA_SUBSCRIBE_API_AUDIO: u32 = 1;
/// VoiceAssistantRequest flags.
pub const VA_REQUEST_USE_VAD: u32 = 1;
pub const VA_REQUEST_USE_WAKE_WORD: u32 = 2;

/// VoiceAssistantEvent values.
pub mod va_event {
    pub const ERROR: i32 = 0;
    pub const RUN_START: i32 = 1;
    pub const RUN_END: i32 = 2;
    pub const STT_START: i32 = 3;
    pub const STT_END: i32 = 4;
    pub const INTENT_START: i32 = 5;
    pub const INTENT_END: i32 = 6;
    pub const TTS_START: i32 = 7;
    pub const TTS_END: i32 = 8;
    pub const WAKE_WORD_START: i32 = 9;
    pub const WAKE_WORD_END: i32 = 10;
    pub const STT_VAD_START: i32 = 11;
    pub const STT_VAD_END: i32 = 12;
    pub const TTS_STREAM_START: i32 = 98;
    pub const TTS_STREAM_END: i32 = 99;
}

#[derive(Clone, PartialEq, Message)]
pub struct SubscribeVoiceAssistantRequest {
    #[prost(bool, tag = "1")]
    pub subscribe: bool,
    #[prost(uint32, tag = "2")]
    pub flags: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantAudioSettings {
    #[prost(uint32, tag = "1")]
    pub noise_suppression_level: u32,
    #[prost(uint32, tag = "2")]
    pub auto_gain: u32,
    #[prost(float, tag = "3")]
    pub volume_multiplier: f32,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantRequest {
    #[prost(bool, tag = "1")]
    pub start: bool,
    #[prost(string, tag = "2")]
    pub conversation_id: String,
    #[prost(uint32, tag = "3")]
    pub flags: u32,
    #[prost(message, optional, tag = "4")]
    pub audio_settings: Option<VoiceAssistantAudioSettings>,
    #[prost(string, tag = "5")]
    pub wake_word_phrase: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantResponse {
    #[prost(uint32, tag = "1")]
    pub port: u32,
    #[prost(bool, tag = "2")]
    pub error: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantEventData {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantEventResponse {
    #[prost(int32, tag = "1")]
    pub event_type: i32,
    #[prost(message, repeated, tag = "2")]
    pub data: Vec<VoiceAssistantEventData>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantAudio {
    #[prost(bytes = "vec", tag = "1")]
    pub data: Vec<u8>,
    #[prost(bool, tag = "2")]
    pub end: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantAnnounceRequest {
    #[prost(string, tag = "1")]
    pub media_id: String,
    #[prost(string, tag = "2")]
    pub text: String,
    #[prost(string, tag = "3")]
    pub preannounce_media_id: String,
    #[prost(bool, tag = "4")]
    pub start_conversation: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct VoiceAssistantAnnounceFinished {
    #[prost(bool, tag = "1")]
    pub success: bool,
}
