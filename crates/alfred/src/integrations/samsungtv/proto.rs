//! Samsung Tizen TV protocol pieces (pure, unit tested): remote-control
//! WebSocket URL and messages, KEY_* mapping, REST `/api/v2/` parsing and the
//! UPnP RenderingControl (port 9197) SOAP bodies.

use crate::core::features::media_player as mf;
use crate::core::Attributes;
use anyhow::{bail, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const WS_PORT: u16 = 8001;
pub const WSS_PORT: u16 = 8002;
pub const REST_PORT: u16 = 8001;
pub const UPNP_PORT: u16 = 9197;
pub const CLIENT_NAME: &str = "Alfred";
pub const RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

/// Fixed sources (key presses); apps are appended by name.
pub const SOURCES: &[(&str, &str)] = &[("TV", "KEY_TV"), ("HDMI", "KEY_HDMI"), ("HDMI1", "KEY_HDMI1"), ("HDMI2", "KEY_HDMI2"), ("HDMI3", "KEY_HDMI3"), ("HDMI4", "KEY_HDMI4")];

/// `ws(s)://host:port/api/v2/channels/samsung.remote.control?name=<b64>[&token=..]`.
/// Contains the token: never log it.
pub fn ws_url(host: &str, tls: bool, token: Option<&str>) -> String {
    let name = base64::engine::general_purpose::STANDARD.encode(CLIENT_NAME);
    let (scheme, port) = if tls { ("wss", WSS_PORT) } else { ("ws", WS_PORT) };
    let mut u = format!("{scheme}://{host}:{port}/api/v2/channels/samsung.remote.control?name={name}");
    if let Some(t) = token.filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric())) {
        u.push_str("&token=");
        u.push_str(t);
    }
    u
}

/// Key press message. `cmd`: `Click`, `Press` (hold start) or `Release`.
pub fn key_msg(key: &str, cmd: &str) -> Value {
    json!({ "method": "ms.remote.control", "params": { "Cmd": cmd, "DataOfCmd": key, "Option": "false", "TypeOfRemote": "SendRemoteKey" } })
}

pub fn installed_apps_msg() -> Value {
    json!({ "method": "ms.channel.emit", "params": { "event": "ed.installedApp.get", "to": "host" } })
}

/// `app_type` 2 = web app (deep link), 4 = native.
pub fn launch_msg(app_id: &str, app_type: Option<i64>) -> Value {
    let action = if app_type == Some(2) { "DEEP_LINK" } else { "NATIVE_LAUNCH" };
    json!({ "method": "ms.channel.emit", "params": { "event": "ed.apps.launch", "to": "host", "data": { "appId": app_id, "action_type": action, "metaTag": "" } } })
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub app_type: Option<i64>,
}

/// One message from the remote-control channel.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `ms.channel.connect`; token present on token-auth (8002) TVs.
    Connect { token: Option<String> },
    Unauthorized,
    Timeout,
    Apps(Vec<App>),
    Other,
}

pub fn parse_event(text: &str) -> Event {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return Event::Other };
    match v["event"].as_str() {
        Some("ms.channel.connect") => Event::Connect {
            token: match &v["data"]["token"] {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            },
        },
        Some("ms.channel.unauthorized") => Event::Unauthorized,
        Some("ms.channel.timeOut") => Event::Timeout,
        Some("ed.installedApp.get") => Event::Apps(
            v["data"]["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| Some(App { id: a["appId"].as_str()?.to_owned(), name: a["name"].as_str().unwrap_or(a["appId"].as_str()?).to_owned(), app_type: a["app_type"].as_i64() }))
                .collect(),
        ),
        _ => Event::Other,
    }
}

/// Map a command (`KEY_VOLUP`, `volume_up`, `ok`, `5` …) to a Samsung key.
pub fn key_name(cmd: &str) -> Result<String> {
    let c = cmd.trim().to_ascii_uppercase().replace([' ', '-'], "_");
    let bare = c.strip_prefix("KEY_").unwrap_or(&c);
    let mapped = match bare {
        "OK" | "SELECT" | "CENTER" => "ENTER",
        "BACK" => "RETURN",
        "VOLUME_UP" | "VOLUMEUP" => "VOLUP",
        "VOLUME_DOWN" | "VOLUMEDOWN" => "VOLDOWN",
        "CHANNEL_UP" | "CHANNELUP" | "CH_UP" => "CHUP",
        "CHANNEL_DOWN" | "CHANNELDOWN" | "CH_DOWN" => "CHDOWN",
        "FAST_FORWARD" | "FASTFORWARD" => "FF",
        "REW" => "REWIND",
        "BLUE" => "CYAN",
        "SETTINGS" => "MENU",
        "INPUT" => "SOURCE",
        "ASTERISK" => "STAR",
        other => other,
    };
    if mapped.is_empty() || mapped.len() > 32 || !mapped.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        bail!("invalid key '{cmd}'");
    }
    Ok(format!("KEY_{mapped}"))
}

/// Keys offered by the remote entity (UI hint; any KEY_* is accepted).
pub const KEYS: &[&str] = &[
    "KEY_POWER", "KEY_UP", "KEY_DOWN", "KEY_LEFT", "KEY_RIGHT", "KEY_ENTER", "KEY_RETURN", "KEY_HOME", "KEY_MENU", "KEY_INFO", "KEY_GUIDE",
    "KEY_TOOLS", "KEY_EXIT", "KEY_SOURCE", "KEY_VOLUP", "KEY_VOLDOWN", "KEY_MUTE", "KEY_CHUP", "KEY_CHDOWN", "KEY_PRECH", "KEY_CH_LIST",
    "KEY_0", "KEY_1", "KEY_2", "KEY_3", "KEY_4", "KEY_5", "KEY_6", "KEY_7", "KEY_8", "KEY_9", "KEY_RED", "KEY_GREEN", "KEY_YELLOW", "KEY_CYAN",
    "KEY_PLAY", "KEY_PAUSE", "KEY_STOP", "KEY_FF", "KEY_REWIND", "KEY_REC", "KEY_HDMI", "KEY_TV",
];

/// `GET http://<host>:8001/api/v2/` → device info.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceInfo {
    /// `PowerState` (`on` / `standby`); None on TVs that don't report it.
    pub power_state: Option<String>,
    pub mac: Option<String>,
    pub model: Option<String>,
    pub model_code: Option<String>,
    pub name: Option<String>,
    pub uuid: Option<String>,
    pub token_auth: bool,
    pub os: Option<String>,
    pub firmware: Option<String>,
}

impl DeviceInfo {
    /// Reachable + (PowerState missing or "on").
    pub fn is_on(&self) -> bool {
        self.power_state.as_deref().is_none_or(|p| p.eq_ignore_ascii_case("on"))
    }
}

pub fn parse_info(v: &Value) -> DeviceInfo {
    let d = &v["device"];
    let s = |x: &Value| x.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    DeviceInfo {
        power_state: s(&d["PowerState"]),
        mac: s(&d["wifiMac"]).and_then(|m| crate::integrations::tvcommon::norm_mac(&m)),
        model: s(&d["modelName"]),
        model_code: s(&d["model"]),
        name: s(&d["name"]).or_else(|| s(&v["name"])).map(|n| n.trim_start_matches("[TV]").trim().to_owned()),
        uuid: s(&d["duid"]).or_else(|| s(&d["id"])).or_else(|| s(&v["id"])).map(|u| u.trim_start_matches("uuid:").to_owned()),
        token_auth: d["TokenAuthSupport"].as_str() == Some("true") || d["TokenAuthSupport"].as_bool() == Some(true),
        os: s(&d["OS"]),
        firmware: s(&d["firmwareVersion"]).filter(|f| f != "Unknown"),
    }
}

/// `GET /api/v2/applications/<id>` → visible (in foreground).
pub fn app_visible(v: &Value) -> bool {
    v["visible"].as_bool() == Some(true) && v["running"].as_bool() != Some(false)
}

/// App ids end up in URL paths.
pub fn safe_app_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

// ---------------- UPnP RenderingControl ----------------

pub fn soap_envelope(action: &str, args: &[(&str, String)]) -> String {
    let mut a = String::from("<InstanceID>0</InstanceID>");
    for (k, v) in args {
        a.push_str(&format!("<{k}>{}</{k}>", xml_escape(v)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{RENDERING_CONTROL}\">{a}</u:{action}></s:Body></s:Envelope>"
    )
}

pub fn soap_action_header(action: &str) -> String {
    format!("\"{RENDERING_CONTROL}#{action}\"")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Text of the first `<tag>` (any namespace prefix).
pub fn xml_text(xml: &str, tag: &str) -> Option<String> {
    let mut rest = xml;
    loop {
        let i = rest.find('<')?;
        rest = &rest[i + 1..];
        let end = rest.find('>')?;
        let name = rest[..end].split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);
        if local == tag && !name.starts_with('/') {
            let body = &rest[end + 1..];
            let close = body.find("</")?;
            return Some(body[..close].trim().to_owned());
        }
    }
}

/// RenderingControl control URL from the `/dmr` device description.
pub fn rendering_control_url(desc: &str, base: &str) -> Option<String> {
    let i = desc.find(RENDERING_CONTROL)?;
    let rest = &desc[i..];
    let svc_end = rest.find("</service>").unwrap_or(rest.len());
    let ctl = xml_text(&rest[..svc_end], "controlURL")?;
    if ctl.starts_with("http://") {
        return Some(ctl);
    }
    Some(format!("{}/{}", base.trim_end_matches('/'), ctl.trim_start_matches('/')))
}

/// What the integration knows about the TV.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TvState {
    /// REST answered (any power state).
    pub reachable: bool,
    pub info: DeviceInfo,
    pub ws_connected: bool,
    pub apps: Vec<App>,
    /// UPnP volume 0-100 (None = no RenderingControl).
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    /// App currently in the foreground (from REST status of known apps).
    pub source: Option<String>,
}

impl TvState {
    pub fn is_on(&self) -> bool {
        self.reachable && self.info.is_on()
    }
    pub fn source_list(&self) -> Vec<String> {
        let mut v: Vec<String> = SOURCES.iter().map(|(n, _)| (*n).to_owned()).collect();
        let mut apps: Vec<&App> = self.apps.iter().collect();
        apps.sort_by_key(|a| a.name.to_lowercase());
        for a in apps {
            if !v.contains(&a.name) {
                v.push(a.name.clone());
            }
        }
        v
    }
    pub fn find_app(&self, q: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.id == q).or_else(|| self.apps.iter().find(|a| a.name.eq_ignore_ascii_case(q)))
    }
}

pub fn supported_features(can_turn_on: bool, upnp: bool) -> u64 {
    let mut f = mf::TURN_OFF | mf::VOLUME_STEP | mf::VOLUME_MUTE | mf::SELECT_SOURCE | mf::PLAY | mf::PAUSE | mf::STOP | mf::NEXT_TRACK | mf::PREVIOUS_TRACK | mf::PLAY_MEDIA;
    if can_turn_on {
        f |= mf::TURN_ON;
    }
    if upnp {
        f |= mf::VOLUME_SET;
    }
    f
}

pub fn media_attrs(st: &TvState, name: &str, mac: Option<&str>) -> (String, Attributes) {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(name));
    a.insert("device_class".into(), json!("tv"));
    a.insert("supported_features".into(), json!(supported_features(mac.is_some(), st.volume.is_some())));
    a.insert("source_list".into(), json!(st.source_list()));
    let inputs: Vec<&str> = SOURCES.iter().map(|(n, _)| *n).collect();
    a.insert("input_list".into(), json!(inputs));
    let mut apps: Vec<Value> = st.apps.iter().map(|x| json!({ "id": x.id, "name": x.name })).collect();
    apps.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
    a.insert("app_list".into(), Value::Array(apps));
    if let Some(m) = mac {
        a.insert("mac".into(), json!(m));
    }
    if let Some(m) = &st.info.model {
        a.insert("model".into(), json!(m));
    }
    let on = st.is_on();
    if on {
        if let Some(v) = st.volume {
            a.insert("volume_level".into(), json!((v / 100.0).clamp(0.0, 1.0)));
        }
        if let Some(m) = st.muted {
            a.insert("is_volume_muted".into(), json!(m));
        }
        if let Some(s) = &st.source {
            a.insert("source".into(), json!(s));
            a.insert("app_name".into(), json!(s));
        }
    }
    if let Some(p) = &st.info.power_state {
        a.insert("power_state".into(), json!(p));
    }
    (if on { "on" } else { "off" }.into(), a)
}

/// `play_media` channel → keys (`KEY_1`, `KEY_2`, …, `KEY_ENTER`).
pub fn channel_keys(ch: &str) -> Result<Vec<String>> {
    let ch = ch.trim();
    if ch.is_empty() || ch.len() > 8 || !ch.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.') {
        bail!("channel must be a number like 7 or 7-1");
    }
    let mut v: Vec<String> = ch.chars().map(|c| if c.is_ascii_digit() { format!("KEY_{c}") } else { "KEY_PLUS100".into() }).collect();
    v.push("KEY_ENTER".into());
    Ok(v)
}

/// Fixed source name → key.
pub fn source_key(src: &str) -> Option<&'static str> {
    SOURCES.iter().find(|(n, _)| n.eq_ignore_ascii_case(src.trim())).map(|(_, k)| *k)
}

/// Collected key/value pairs for the device registry.
pub fn device_props(i: &DeviceInfo) -> BTreeMap<&'static str, String> {
    let mut m = BTreeMap::new();
    for (k, v) in [("model", &i.model), ("model_code", &i.model_code), ("os", &i.os), ("firmware", &i.firmware)] {
        if let Some(v) = v {
            m.insert(k, v.clone());
        }
    }
    m
}
