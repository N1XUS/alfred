//! Govee LAN API messages: JSON `{"msg":{"cmd":…,"data":{…}}}` over UDP.
//! Scan → multicast 239.255.255.250:4001, commands → device:4003, every
//! reply (scan and devStatus) → the sender's IP on port 4002. Pure, tested.

use crate::integrations::wifi_common::{pct_to_255, LightCmd, LightState};
use serde_json::{json, Value};

pub const MIN_KELVIN: u32 = 2000;
pub const MAX_KELVIN: u32 = 9000;

fn msg(cmd: &str, data: Value) -> Vec<u8> {
    json!({"msg": {"cmd": cmd, "data": data}}).to_string().into_bytes()
}

pub fn scan() -> Vec<u8> {
    msg("scan", json!({"account_topic": "reserve"}))
}

pub fn dev_status() -> Vec<u8> {
    msg("devStatus", json!({}))
}

pub fn turn(on: bool) -> Vec<u8> {
    msg("turn", json!({"value": on as u8}))
}

/// 1-100.
pub fn brightness(pct: u8) -> Vec<u8> {
    msg("brightness", json!({"value": pct.clamp(1, 100)}))
}

/// RGB color (white temperature off).
pub fn color_rgb(rgb: [u8; 3]) -> Vec<u8> {
    msg("colorwc", json!({"color": {"r": rgb[0], "g": rgb[1], "b": rgb[2]}, "colorTemInKelvin": 0}))
}

/// White temperature (color zeroed, like govee-local-api).
pub fn color_kelvin(k: u32) -> Vec<u8> {
    msg("colorwc", json!({"color": {"r": 0, "g": 0, "b": 0}, "colorTemInKelvin": k.clamp(MIN_KELVIN, MAX_KELVIN)}))
}

/// Payloads for a parsed turn_on / turn_off, in send order. `was_on`: the
/// current state (an off light gets an explicit `turn` first, like HA).
pub fn commands(c: &LightCmd, was_on: bool) -> Vec<Vec<u8>> {
    if !c.on {
        return vec![turn(false)];
    }
    let mut v = vec![];
    if !was_on || c.is_plain_on() {
        v.push(turn(true));
    }
    if let Some(p) = c.brightness_pct() {
        v.push(brightness(p));
    }
    if let Some(rgb) = c.rgb {
        v.push(color_rgb(rgb));
    } else if let Some(k) = c.kelvin {
        v.push(color_kelvin(k));
    }
    v
}

/// Decode a reply into (cmd, data).
pub fn parse(b: &[u8]) -> Option<(String, Value)> {
    let mut v: Value = serde_json::from_slice(b).ok()?;
    let cmd = v["msg"]["cmd"].as_str()?.to_owned();
    Some((cmd, v["msg"]["data"].take()))
}

/// A `scan` reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScanInfo {
    pub ip: String,
    /// 8-byte device id `1F:80:C5:32:32:36:72:4E`.
    pub device: String,
    pub sku: String,
    pub wifi_soft: String,
}

pub fn scan_info(d: &Value) -> Option<ScanInfo> {
    let s = |k: &str| d[k].as_str().unwrap_or_default().to_owned();
    let i = ScanInfo { ip: s("ip"), device: s("device"), sku: s("sku"), wifi_soft: s("wifiVersionSoft") };
    (!i.device.is_empty()).then_some(i)
}

/// MAC = the last 6 bytes of the device id.
pub fn mac_of(device: &str) -> Option<String> {
    let p: Vec<&str> = device.split(':').collect();
    (p.len() >= 6).then(|| p[p.len() - 6..].join(":")).and_then(|m| crate::integrations::tvcommon::norm_mac(&m))
}

/// A `devStatus` reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub on: bool,
    /// 1-100.
    pub brightness: u8,
    pub rgb: [u8; 3],
    /// 0 = color mode.
    pub kelvin: u32,
}

pub fn status(d: &Value) -> Status {
    let c = |k: &str| d["color"][k].as_u64().unwrap_or(0).min(255) as u8;
    Status {
        on: d["onOff"].as_u64().unwrap_or(0) != 0,
        brightness: d["brightness"].as_u64().unwrap_or(100).min(100) as u8,
        rgb: [c("r"), c("g"), c("b")],
        kelvin: d["colorTemInKelvin"].as_u64().unwrap_or(0) as u32,
    }
}

impl Status {
    pub fn light_state(&self) -> LightState {
        let ct = self.kelvin > 0;
        LightState {
            on: self.on,
            brightness: Some(pct_to_255(self.brightness as f64).max(1)),
            mode: Some(if ct { "color_temp" } else { "rgb" }),
            rgb: (!ct).then_some(self.rgb),
            kelvin: ct.then_some(self.kelvin),
            ..Default::default()
        }
    }

    /// Optimistic update after a command.
    pub fn apply(&mut self, c: &LightCmd) {
        self.on = c.on;
        if let Some(p) = c.brightness_pct() {
            self.brightness = p;
        }
        if let Some(rgb) = c.rgb {
            (self.rgb, self.kelvin) = (rgb, 0);
        } else if let Some(k) = c.kelvin.filter(|_| c.on) {
            (self.rgb, self.kelvin) = ([0, 0, 0], k.clamp(MIN_KELVIN, MAX_KELVIN));
        }
    }
}
