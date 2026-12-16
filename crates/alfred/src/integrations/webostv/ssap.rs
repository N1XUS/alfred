//! LG webOS SSAP ("Simple Service Access Protocol") framing: the registration
//! handshake, request / subscribe messages, incoming message classification,
//! pointer-socket button frames and the TV state → media_player mapping.
//! Pure functions only (no I/O), unit tested in `tests.rs`.

use crate::core::features::media_player as mf;
use crate::core::Attributes;
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const WS_PORT: u16 = 3000;
pub const WSS_PORT: u16 = 3001;
pub const LIVE_TV_APP: &str = "com.webos.app.livetv";

// Endpoints (subset of the public SSAP API used here).
pub const GET_POWER_STATE: &str = "com.webos.service.tvpower/power/getPowerState";
pub const TURN_ON_SCREEN: &str = "com.webos.service.tvpower/power/turnOnScreen";
pub const GET_FOREGROUND_APP: &str = "com.webos.applicationManager/getForegroundAppInfo";
pub const LIST_LAUNCH_POINTS: &str = "com.webos.applicationManager/listLaunchPoints";
pub const GET_VOLUME: &str = "audio/getVolume";
pub const SET_VOLUME: &str = "audio/setVolume";
pub const SET_MUTE: &str = "audio/setMute";
pub const VOLUME_UP: &str = "audio/volumeUp";
pub const VOLUME_DOWN: &str = "audio/volumeDown";
pub const GET_SOUND_OUTPUT: &str = "com.webos.service.apiadapter/audio/getSoundOutput";
pub const CHANGE_SOUND_OUTPUT: &str = "com.webos.service.apiadapter/audio/changeSoundOutput";
pub const GET_INPUTS: &str = "tv/getExternalInputList";
pub const SWITCH_INPUT: &str = "tv/switchInput";
pub const GET_CURRENT_CHANNEL: &str = "tv/getCurrentChannel";
pub const GET_CHANNEL_LIST: &str = "tv/getChannelList";
pub const OPEN_CHANNEL: &str = "tv/openChannel";
pub const CHANNEL_UP: &str = "tv/channelUp";
pub const CHANNEL_DOWN: &str = "tv/channelDown";
pub const LAUNCH: &str = "system.launcher/launch";
pub const OPEN_URL: &str = "system.launcher/open";
pub const TURN_OFF: &str = "system/turnOff";
pub const SYSTEM_INFO: &str = "system/getSystemInfo";
pub const SW_INFO: &str = "com.webos.service.update/getCurrentSWInformation";
pub const CONNECTION_INFO: &str = "com.webos.service.connectionmanager/getinfo";
pub const POINTER_SOCKET: &str = "com.webos.service.networkinput/getPointerInputSocket";
pub const CREATE_TOAST: &str = "system.notifications/createToast";
pub const MEDIA_PLAY: &str = "media.controls/play";
pub const MEDIA_PAUSE: &str = "media.controls/pause";
pub const MEDIA_STOP: &str = "media.controls/stop";
pub const MEDIA_REWIND: &str = "media.controls/rewind";
pub const MEDIA_FAST_FORWARD: &str = "media.controls/fastForward";

/// Subscriptions opened after registration: (id, uri).
pub const SUBSCRIPTIONS: &[(&str, &str)] = &[
    ("sub:power", GET_POWER_STATE),
    ("sub:app", GET_FOREGROUND_APP),
    ("sub:volume", GET_VOLUME),
    ("sub:sound_output", GET_SOUND_OUTPUT),
    ("sub:apps", LIST_LAUNCH_POINTS),
    ("sub:inputs", GET_INPUTS),
];
pub const SUB_CHANNEL: &str = "sub:channel";
pub const SUB_CHANNELS: &str = "sub:channels";

/// Known sound outputs (`changeSoundOutput` values).
pub const SOUND_OUTPUTS: &[&str] = &[
    "tv_speaker",
    "external_arc",
    "external_optical",
    "bt_soundbar",
    "headphone",
    "lineout",
    "tv_external_speaker",
    "tv_speaker_headphone",
    "external_speaker",
];

const SIGNATURE: &str = "eyJhbGdvcml0aG0iOiJSU0EtU0hBMjU2Iiwia2V5SWQiOiJ0ZXN0LXNpZ25pbmctY2VydCIsInNpZ25hdHVyZVZlcnNpb24iOjF9.hrVRgjCwXVvE2OOSpDZ58hR+59aFNwYDyjQgKk3auukd7pcegmE2CzPCa0bJ0ZsRAcKkCTJrWo5iDzNhMBWRyaMOv5zWSrthlf7G128qvIlpMT0YNY+n/FaOHE73uLrS/g7swl3/qH/BGFG2Hu4RlL48eb3lLKqTt2xKHdCs6Cd4RMfJPYnzgvI4BNrFUKsjkcu+WD4OO2A27Pq1n50cMchmcaXadJhGrOqH5YmHdOCj5NSHzJYrsW0HPlpuAx/ECMeIZYDh6RMqaFM2DXzdKX9NmmyqzJ3o/0lkk/N97gfVRLW5hA29yeAwaCViZNCP8iC9aO0q9fQojoa7NQnAtw==";

/// The standard (LG Remote App) manifest every SSAP client registers with.
pub fn manifest() -> Value {
    json!({
        "manifestVersion": 1,
        "appVersion": "1.1",
        "signed": {
            "created": "20140509",
            "appId": "com.lge.test",
            "vendorId": "com.lge",
            "localizedAppNames": { "": "LG Remote App", "ko-KR": "리모컨 앱", "zxx-XX": "ЛГ Rэмotэ AПП" },
            "localizedVendorNames": { "": "LG Electronics" },
            "permissions": [
                "TEST_SECURE", "CONTROL_INPUT_TEXT", "CONTROL_MOUSE_AND_KEYBOARD", "READ_INSTALLED_APPS", "READ_LGE_SDX",
                "READ_NOTIFICATIONS", "SEARCH", "WRITE_SETTINGS", "WRITE_NOTIFICATION_ALERT", "CONTROL_POWER",
                "READ_CURRENT_CHANNEL", "READ_RUNNING_APPS", "READ_UPDATE_INFO", "UPDATE_FROM_REMOTE_APP",
                "READ_LGE_TV_INPUT_EVENTS", "READ_TV_CURRENT_TIME"
            ],
            "serial": "2f930e2d2cfe083771f68e4fe7bb07"
        },
        "permissions": [
            "LAUNCH", "LAUNCH_WEBAPP", "APP_TO_APP", "CLOSE", "TEST_OPEN", "TEST_PROTECTED", "CONTROL_AUDIO",
            "CONTROL_DISPLAY", "CONTROL_INPUT_JOYSTICK", "CONTROL_INPUT_MEDIA_RECORDING", "CONTROL_INPUT_MEDIA_PLAYBACK",
            "CONTROL_INPUT_TV", "CONTROL_POWER", "CONTROL_TV_SCREEN", "READ_APP_STATUS", "READ_CURRENT_CHANNEL",
            "READ_INPUT_DEVICE_LIST", "READ_NETWORK_STATE", "READ_RUNNING_APPS", "READ_TV_CHANNEL_LIST",
            "WRITE_NOTIFICATION_TOAST", "READ_POWER_STATE", "READ_COUNTRY_INFO", "CONTROL_INPUT_TEXT",
            "CONTROL_MOUSE_AND_KEYBOARD", "READ_INSTALLED_APPS", "READ_SETTINGS"
        ],
        "signatures": [{ "signatureVersion": 1, "signature": SIGNATURE }]
    })
}

/// `register` message; with a stored client key the TV answers without a prompt.
pub fn register_msg(client_key: Option<&str>) -> Value {
    let mut payload = json!({ "forcePairing": false, "pairingType": "PROMPT", "manifest": manifest() });
    if let Some(k) = client_key.filter(|k| !k.is_empty()) {
        payload["client-key"] = json!(k);
    }
    json!({ "type": "register", "id": "register_0", "payload": payload })
}

/// Accepts `ssap://a/b`, `a/b`, and `luna://`-less endpoint names.
pub fn ssap_uri(uri: &str) -> Result<String> {
    let u = uri.trim();
    if u.is_empty() || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("invalid SSAP uri '{uri}'");
    }
    if u.starts_with("ssap://") || u.starts_with("luna://") {
        return Ok(u.to_owned());
    }
    if u.contains("://") {
        bail!("only ssap:// (or luna://) uris are supported");
    }
    Ok(format!("ssap://{u}"))
}

/// `request` / `subscribe` / `unsubscribe` message.
pub fn request_msg(kind: &str, id: &str, uri: &str, payload: Option<&Value>) -> Result<Value> {
    let mut m = json!({ "type": kind, "id": id, "uri": ssap_uri(uri)? });
    if let Some(p) = payload.filter(|p| !p.is_null()) {
        if !p.is_object() {
            bail!("payload must be an object");
        }
        m["payload"] = p.clone();
    }
    Ok(m)
}

/// One message from the TV.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// `response` (also subscription updates).
    Response { id: String, payload: Value },
    /// `registered` with the (possibly new) client key.
    Registered { key: Option<String> },
    /// `error` with its text, e.g. `403 User denied access`.
    Error { id: String, error: String, payload: Value },
    /// `hello` or unknown types.
    Other,
}

pub fn parse_incoming(text: &str) -> Option<Incoming> {
    let v: Value = serde_json::from_str(text).ok()?;
    let id = match &v["id"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    Some(match v["type"].as_str()? {
        "response" => Incoming::Response { id, payload: v.get("payload").cloned().unwrap_or(Value::Null) },
        "registered" => Incoming::Registered { key: v["payload"]["client-key"].as_str().map(str::to_owned) },
        "error" => Incoming::Error { id, error: v["error"].as_str().unwrap_or("error").to_owned(), payload: v.get("payload").cloned().unwrap_or(Value::Null) },
        _ => Incoming::Other,
    })
}

/// A response payload with `returnValue: false` is an error.
pub fn payload_error(p: &Value) -> Option<String> {
    (p["returnValue"].as_bool() == Some(false)).then(|| p["errorText"].as_str().or_else(|| p["errorMessage"].as_str()).unwrap_or("request failed").to_owned())
}

/// Pointer-socket frame for one button.
pub fn button_frame(name: &str) -> String {
    format!("type:button\nname:{name}\n\n")
}

/// Pointer-socket button names (webOS `networkinput` buttons).
pub const BUTTONS: &[&str] = &[
    "UP",
    "DOWN",
    "LEFT",
    "RIGHT",
    "ENTER",
    "BACK",
    "EXIT",
    "HOME",
    "MENU",
    "QMENU",
    "INFO",
    "DASH",
    "GUIDE",
    "LIST",
    "MYAPPS",
    "RECENT",
    "RED",
    "GREEN",
    "YELLOW",
    "BLUE",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "ASTERISK",
    "CC",
    "VOLUMEUP",
    "VOLUMEDOWN",
    "MUTE",
    "CHANNELUP",
    "CHANNELDOWN",
    "PLAY",
    "PAUSE",
    "STOP",
    "REWIND",
    "FASTFORWARD",
    "RECORD",
    "SCREEN_REMOTE",
    "AD",
    "SAP",
    "3D_MODE",
    "PROGRAM",
    "TELETEXT",
    "TEXTOPTION",
    "LIVE_ZOOM",
    "MAGNIFIER_ZOOM",
    "AMAZON",
    "NETFLIX",
    "INPUT",
    "POWER",
];

/// Map a command (`ok`, `volume_up`, `KEY_UP`, `ENTER` …) to a pointer button.
pub fn button_name(cmd: &str) -> Result<String> {
    let c = cmd.trim().to_ascii_uppercase().replace([' ', '-'], "_");
    let c = c.strip_prefix("KEY_").unwrap_or(&c).to_owned();
    let mapped = match c.as_str() {
        "OK" | "SELECT" | "CENTER" => "ENTER",
        "RETURN" => "BACK",
        "VOLUME_UP" | "VOLUP" => "VOLUMEUP",
        "VOLUME_DOWN" | "VOLDOWN" => "VOLUMEDOWN",
        "CHANNEL_UP" | "CH_UP" | "CHUP" => "CHANNELUP",
        "CHANNEL_DOWN" | "CH_DOWN" | "CHDOWN" => "CHANNELDOWN",
        "FAST_FORWARD" | "FF" => "FASTFORWARD",
        "REW" => "REWIND",
        "SETTINGS" => "QMENU",
        "SOURCE" => "INPUT",
        "NUM_0" | "NUM0" => "0",
        "NUM_1" | "NUM1" => "1",
        "NUM_2" | "NUM2" => "2",
        "NUM_3" | "NUM3" => "3",
        "NUM_4" | "NUM4" => "4",
        "NUM_5" | "NUM5" => "5",
        "NUM_6" | "NUM6" => "6",
        "NUM_7" | "NUM7" => "7",
        "NUM_8" | "NUM8" => "8",
        "NUM_9" | "NUM9" => "9",
        other => other,
    };
    if mapped.is_empty() || mapped.len() > 32 || !mapped.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        bail!("invalid button '{cmd}'");
    }
    Ok(mapped.to_owned())
}

/// What the integration knows about the TV (filled from subscriptions).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TvState {
    pub connected: bool,
    /// `getPowerState` `state` (`Active`, `Screen Off`, `Active Standby`, `Suspend`, `Power Off`).
    pub power: Option<String>,
    pub app_id: Option<String>,
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    pub sound_output: Option<String>,
    /// app id → title
    pub apps: BTreeMap<String, String>,
    /// input id → (label, appId)
    pub inputs: BTreeMap<String, (String, String)>,
    /// (channelId, number, name)
    pub channel: Option<(String, String, String)>,
    /// (channelId, number, name)
    pub channels: Vec<(String, String, String)>,
    pub mac: Option<String>,
    pub model: Option<String>,
}

impl TvState {
    pub fn is_on(&self) -> bool {
        if !self.connected {
            return false;
        }
        match self.power.as_deref() {
            None => self.app_id.as_deref().is_some_and(|a| !a.is_empty()),
            Some(p) => !matches!(p, "Power Off" | "Suspend" | "Active Standby"),
        }
    }

    /// Apply one subscription update. Returns true when something changed.
    pub fn apply(&mut self, sub: &str, p: &Value) -> bool {
        let before = self.clone();
        match sub {
            "sub:power" => {
                if let Some(s) = p["state"].as_str() {
                    self.power = Some(s.to_owned());
                }
            }
            "sub:app" => {
                if p.get("appId").is_some() {
                    self.app_id = p["appId"].as_str().map(str::to_owned);
                    if self.app_id.as_deref() != Some(LIVE_TV_APP) {
                        self.channel = None;
                    }
                }
            }
            "sub:volume" => {
                let vs = if p["volumeStatus"].is_object() { &p["volumeStatus"] } else { p };
                if let Some(v) = vs["volume"].as_f64() {
                    self.volume = Some(v);
                }
                if let Some(m) = vs["muteStatus"].as_bool().or_else(|| vs["muted"].as_bool()).or_else(|| vs["mute"].as_bool()) {
                    self.muted = Some(m);
                }
                if let Some(o) = vs["soundOutput"].as_str() {
                    self.sound_output = Some(o.to_owned());
                }
            }
            "sub:sound_output" => {
                if let Some(o) = p["soundOutput"].as_str() {
                    self.sound_output = Some(o.to_owned());
                }
            }
            "sub:apps" => {
                if let Some(lps) = p["launchPoints"].as_array() {
                    self.apps =
                        lps.iter().filter_map(|a| Some((a["id"].as_str()?.to_owned(), a["title"].as_str().unwrap_or(a["id"].as_str()?).to_owned()))).collect();
                } else if let (Some(ch), Some(id)) = (p["change"].as_str(), p["id"].as_str()) {
                    if ch == "removed" {
                        self.apps.remove(id);
                    } else {
                        self.apps.insert(id.to_owned(), p["title"].as_str().unwrap_or(id).to_owned());
                    }
                }
            }
            "sub:inputs" => {
                if let Some(ds) = p["devices"].as_array() {
                    self.inputs = ds
                        .iter()
                        .filter_map(|d| {
                            let id = d["id"].as_str()?.to_owned();
                            let label = d["label"].as_str().unwrap_or(&id).to_owned();
                            Some((id, (label, d["appId"].as_str().unwrap_or("").to_owned())))
                        })
                        .collect();
                }
            }
            SUB_CHANNEL => {
                self.channel = if p["returnValue"].as_bool() == Some(false) {
                    None
                } else {
                    p["channelId"]
                        .as_str()
                        .map(|id| (id.to_owned(), p["channelNumber"].as_str().unwrap_or("").to_owned(), p["channelName"].as_str().unwrap_or("").to_owned()))
                };
            }
            SUB_CHANNELS => {
                if let Some(cs) = p["channelList"].as_array() {
                    self.channels = cs
                        .iter()
                        .filter_map(|c| {
                            Some((
                                c["channelId"].as_str()?.to_owned(),
                                c["channelNumber"].as_str().unwrap_or("").to_owned(),
                                c["channelName"].as_str().unwrap_or("").to_owned(),
                            ))
                        })
                        .collect();
                }
            }
            _ => {}
        }
        *self != before
    }

    /// Source list: external inputs (by label) then apps (by title), de-duplicated.
    pub fn source_list(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let input_apps: Vec<&str> = self.inputs.values().map(|(_, a)| a.as_str()).collect();
        let mut push = |s: &str| {
            if !s.is_empty() && !out.iter().any(|o| o == s) {
                out.push(s.to_owned());
            }
        };
        for (label, _) in self.inputs.values() {
            push(label);
        }
        let mut apps: Vec<&String> = self.apps.iter().filter(|(id, _)| !input_apps.contains(&id.as_str())).map(|(_, t)| t).collect();
        apps.sort_by_key(|t| t.to_lowercase());
        for t in apps {
            push(t);
        }
        out
    }

    /// Current source name (input label or app title).
    pub fn source(&self) -> Option<String> {
        let app = self.app_id.as_deref().filter(|a| !a.is_empty())?;
        if let Some((label, _)) = self.inputs.values().find(|(_, a)| a == app) {
            return Some(label.clone());
        }
        Some(self.apps.get(app).cloned().unwrap_or_else(|| if app == LIVE_TV_APP { "Live TV".to_owned() } else { app.to_owned() }))
    }

    /// Resolve a source name to an SSAP call (uri, payload).
    pub fn source_call(&self, source: &str) -> Option<(&'static str, Value)> {
        if let Some((id, _)) = self.inputs.iter().find(|(id, (label, _))| label == source || *id == source) {
            return Some((SWITCH_INPUT, json!({ "inputId": id })));
        }
        let app = self.apps.iter().find(|(id, t)| *t == source || *id == source).map(|(id, _)| id.clone())?;
        Some((LAUNCH, json!({ "id": app })))
    }

    /// Find a channel by id, number or name.
    pub fn find_channel(&self, q: &str) -> Option<&(String, String, String)> {
        self.channels
            .iter()
            .find(|c| c.0 == q)
            .or_else(|| self.channels.iter().find(|c| c.1 == q))
            .or_else(|| self.channels.iter().find(|c| c.2.eq_ignore_ascii_case(q)))
    }

    pub fn is_live_tv(&self) -> bool {
        self.app_id.as_deref() == Some(LIVE_TV_APP)
    }
}

pub fn supported_features(can_turn_on: bool) -> u64 {
    let mut f = mf::TURN_OFF
        | mf::VOLUME_SET
        | mf::VOLUME_MUTE
        | mf::VOLUME_STEP
        | mf::SELECT_SOURCE
        | mf::PLAY
        | mf::PAUSE
        | mf::STOP
        | mf::NEXT_TRACK
        | mf::PREVIOUS_TRACK
        | mf::PLAY_MEDIA
        | mf::SELECT_SOUND_MODE
        | mf::BROWSE_MEDIA;
    if can_turn_on {
        f |= mf::TURN_ON;
    }
    f
}

/// (state, attributes) of the media_player entity.
pub fn media_attrs(st: &TvState, name: &str, can_turn_on: bool) -> (String, Attributes) {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(name));
    a.insert("device_class".into(), json!("tv"));
    a.insert("supported_features".into(), json!(supported_features(can_turn_on)));
    let mut outputs: Vec<String> = SOUND_OUTPUTS.iter().map(|s| (*s).to_owned()).collect();
    if let Some(o) = st.sound_output.as_ref().filter(|o| !outputs.contains(o)) {
        outputs.push(o.clone());
    }
    a.insert("sound_output_list".into(), json!(outputs));
    a.insert("sound_mode_list".into(), json!(outputs));
    let sources = st.source_list();
    if !sources.is_empty() {
        a.insert("source_list".into(), json!(sources));
    }
    let inputs: Vec<&String> = st.inputs.values().map(|(l, _)| l).collect();
    a.insert("input_list".into(), json!(inputs));
    let mut apps: Vec<Value> = st.apps.iter().map(|(id, t)| json!({ "id": id, "name": t })).collect();
    apps.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
    a.insert("app_list".into(), Value::Array(apps));
    if let Some(m) = &st.mac {
        a.insert("mac".into(), json!(m));
    }
    let on = st.is_on();
    if on {
        if let Some(v) = st.volume {
            a.insert("volume_level".into(), json!((v / 100.0).clamp(0.0, 1.0)));
        }
        if let Some(m) = st.muted {
            a.insert("is_volume_muted".into(), json!(m));
        }
        if let Some(o) = &st.sound_output {
            a.insert("sound_output".into(), json!(o));
            a.insert("sound_mode".into(), json!(o));
        }
        if let Some(s) = st.source() {
            a.insert("source".into(), json!(s));
        }
        if let Some(app) = &st.app_id {
            a.insert("app_id".into(), json!(app));
            if let Some(t) = st.apps.get(app) {
                a.insert("app_name".into(), json!(t));
            }
        }
        if let Some((id, num, cname)) = &st.channel {
            a.insert("media_content_type".into(), json!("channel"));
            a.insert("media_content_id".into(), json!(id));
            a.insert("media_title".into(), json!(if num.is_empty() { cname.clone() } else { format!("{num} {cname}").trim().to_owned() }));
            a.insert("channel".into(), json!({ "id": id, "number": num, "name": cname }));
        }
        if let Some(p) = &st.power {
            a.insert("power_state".into(), json!(p));
        }
    }
    (if on { "on" } else { "off" }.into(), a)
}

/// Payload for `system.notifications/createToast`.
pub fn toast_payload(message: &str, data: Option<&Map<String, Value>>) -> Result<Value> {
    if message.trim().is_empty() {
        bail!("message is required");
    }
    let mut p = json!({ "message": message });
    if let Some(d) = data {
        for k in ["iconData", "iconExtension"] {
            if let Some(v) = d.get(k).and_then(Value::as_str) {
                p[k] = json!(v);
            }
        }
    }
    Ok(p)
}

/// MAC for Wake-on-LAN: the connected interface from connection info (wired
/// first), else any reported one, else `device_id` from the software info.
pub fn mac_from(sw: &Value, conn: &Value) -> Option<String> {
    let norm = crate::integrations::tvcommon::norm_mac;
    let ifaces = [&conn["wiredInfo"], &conn["wifiInfo"]];
    ifaces
        .iter()
        .filter(|i| i["state"].as_str() == Some("connected"))
        .chain(ifaces.iter())
        .filter_map(|i| i["macAddress"].as_str())
        .chain(sw["device_id"].as_str())
        .find_map(norm)
}
