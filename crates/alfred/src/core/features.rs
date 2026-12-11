//! Home Assistant `supported_features` bit flags (values identical to HA's
//! `*EntityFeature` enums) so UIs written for HA attributes work unchanged.

pub mod light {
    pub const EFFECT: u64 = 4;
    pub const FLASH: u64 = 8;
    pub const TRANSITION: u64 = 32;
}

pub mod climate {
    pub const TARGET_TEMPERATURE: u64 = 1;
    pub const TARGET_TEMPERATURE_RANGE: u64 = 2;
    pub const TARGET_HUMIDITY: u64 = 4;
    pub const FAN_MODE: u64 = 8;
    pub const PRESET_MODE: u64 = 16;
    pub const SWING_MODE: u64 = 32;
    pub const AUX_HEAT: u64 = 64;
    pub const TURN_OFF: u64 = 128;
    pub const TURN_ON: u64 = 256;
    pub const SWING_HORIZONTAL_MODE: u64 = 512;
}

pub mod fan {
    pub const SET_SPEED: u64 = 1;
    pub const OSCILLATE: u64 = 2;
    pub const DIRECTION: u64 = 4;
    pub const PRESET_MODE: u64 = 8;
    pub const TURN_OFF: u64 = 16;
    pub const TURN_ON: u64 = 32;
}

pub mod cover {
    pub const OPEN: u64 = 1;
    pub const CLOSE: u64 = 2;
    pub const SET_POSITION: u64 = 4;
    pub const STOP: u64 = 8;
    pub const OPEN_TILT: u64 = 16;
    pub const CLOSE_TILT: u64 = 32;
    pub const STOP_TILT: u64 = 64;
    pub const SET_TILT_POSITION: u64 = 128;
}

pub mod media_player {
    pub const PAUSE: u64 = 1;
    pub const SEEK: u64 = 2;
    pub const VOLUME_SET: u64 = 4;
    pub const VOLUME_MUTE: u64 = 8;
    pub const PREVIOUS_TRACK: u64 = 16;
    pub const NEXT_TRACK: u64 = 32;
    pub const TURN_ON: u64 = 128;
    pub const TURN_OFF: u64 = 256;
    pub const PLAY_MEDIA: u64 = 512;
    pub const VOLUME_STEP: u64 = 1024;
    pub const SELECT_SOURCE: u64 = 2048;
    pub const STOP: u64 = 4096;
    pub const CLEAR_PLAYLIST: u64 = 8192;
    pub const PLAY: u64 = 16384;
    pub const SHUFFLE_SET: u64 = 32768;
    pub const SELECT_SOUND_MODE: u64 = 65536;
    pub const BROWSE_MEDIA: u64 = 131072;
    pub const REPEAT_SET: u64 = 262144;
    pub const GROUPING: u64 = 524288;
    pub const SEARCH_MEDIA: u64 = 4194304;
}

pub mod remote {
    pub const LEARN_COMMAND: u64 = 1;
    pub const DELETE_COMMAND: u64 = 2;
    pub const ACTIVITY: u64 = 4;
}

pub mod vacuum {
    pub const PAUSE: u64 = 4;
    pub const STOP: u64 = 8;
    pub const RETURN_HOME: u64 = 16;
    pub const FAN_SPEED: u64 = 32;
    pub const BATTERY: u64 = 64;
    pub const STATUS: u64 = 128;
    pub const SEND_COMMAND: u64 = 256;
    pub const LOCATE: u64 = 512;
    pub const CLEAN_SPOT: u64 = 1024;
    pub const STATE: u64 = 4096;
    pub const START: u64 = 8192;
}

pub mod humidifier {
    pub const MODES: u64 = 1;
}

pub mod water_heater {
    pub const TARGET_TEMPERATURE: u64 = 1;
    pub const OPERATION_MODE: u64 = 2;
    pub const AWAY_MODE: u64 = 4;
    pub const ON_OFF: u64 = 8;
}

pub mod lawn_mower {
    pub const START_MOWING: u64 = 1;
    pub const PAUSE: u64 = 2;
    pub const DOCK: u64 = 4;
}

pub mod update {
    pub const INSTALL: u64 = 1;
    pub const SPECIFIC_VERSION: u64 = 2;
    pub const PROGRESS: u64 = 4;
    pub const BACKUP: u64 = 8;
    pub const RELEASE_NOTES: u64 = 16;
}

pub mod lock {
    pub const OPEN: u64 = 1;
}
