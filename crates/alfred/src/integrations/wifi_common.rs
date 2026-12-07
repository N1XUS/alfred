//! Shared plumbing for the Wi-Fi light / plug integrations (`wled`, `tplink`,
//! `yeelight`, `lifx`, `nanoleaf`, `govee_light_local`, `xiaomi_miio`):
//! HA-style `light.turn_on` parsing, light / sensor attribute builders,
//! quiet availability tracking and the one-shot UDP scan used by the
//! "Scan network" button (never periodic).

use crate::core::{features, Attributes, Context, Hub, STATE_UNAVAILABLE};
use crate::integrations::mqtt::discovery::{hs_to_rgb, rgb_to_hs, xy_to_rgb};
use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// One device found by an explicit network scan. `options` pre-fills the
/// integration's add form.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScanFound {
    pub name: String,
    pub host: String,
    pub model: Option<String>,
    pub mac: Option<String>,
    pub options: Map<String, Value>,
}

impl ScanFound {
    pub fn new(name: impl Into<String>, host: impl Into<String>) -> Self {
        let host = host.into();
        let mut options = Map::new();
        options.insert("host".into(), Value::String(host.clone()));
        Self { name: name.into(), host, model: None, mac: None, options }
    }
    pub fn model(mut self, m: Option<String>) -> Self {
        self.model = m.filter(|s| !s.is_empty());
        self
    }
    pub fn mac(mut self, m: Option<String>) -> Self {
        self.mac = m.and_then(|m| super::tvcommon::norm_mac(&m));
        self
    }
    pub fn option(mut self, k: &str, v: Value) -> Self {
        self.options.insert(k.into(), v);
        self
    }
}

// ---------------------------------------------------------------- light commands

/// A parsed `light.turn_on` / `light.turn_off` call (HA field names).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LightCmd {
    /// false for `turn_off` (and `turn_on` with brightness 0).
    pub on: bool,
    /// Absolute brightness 1..=255 (steps applied to the current value).
    pub brightness: Option<u8>,
    /// Hue 0-360, saturation 0-100.
    pub hs: Option<(f64, f64)>,
    /// RGB at full value (from `rgb_color`, or derived from hs / xy).
    pub rgb: Option<[u8; 3]>,
    pub kelvin: Option<u32>,
    pub effect: Option<String>,
    /// Seconds.
    pub transition: Option<f64>,
    /// `short` | `long`.
    pub flash: Option<String>,
}

fn num(data: &Map<String, Value>, k: &str) -> Option<f64> {
    data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())).filter(|f| f.is_finite())
}

fn pair(data: &Map<String, Value>, k: &str) -> Option<(f64, f64)> {
    let a = data.get(k)?.as_array()?;
    Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
}

impl LightCmd {
    /// Parse `turn_on` / `turn_off` data. `current` is the light's current
    /// brightness (for `brightness_step*`).
    pub fn parse(service: &str, data: &Map<String, Value>, current: Option<u8>) -> Result<Self> {
        let mut c = LightCmd { transition: num(data, "transition").map(|t| t.max(0.0)), ..Default::default() };
        match service {
            "turn_off" => return Ok(c),
            "turn_on" => c.on = true,
            other => bail!("light.{other} is not supported"),
        }
        let cur = current.unwrap_or(255) as f64;
        let bri = num(data, "brightness")
            .or_else(|| num(data, "brightness_pct").map(|p| p * 255.0 / 100.0))
            .or_else(|| num(data, "brightness_step").map(|s| cur + s))
            .or_else(|| num(data, "brightness_step_pct").map(|s| cur + s * 255.0 / 100.0));
        if let Some(b) = bri {
            let b = b.round().clamp(0.0, 255.0) as u8;
            if b == 0 {
                c.on = false;
                return Ok(c);
            }
            c.brightness = Some(b);
        }
        if let Some(rgb) = data.get("rgb_color").and_then(Value::as_array).filter(|a| a.len() >= 3) {
            let v: Vec<i64> = rgb.iter().take(3).map(|x| x.as_f64().unwrap_or(0.0).round().clamp(0.0, 255.0) as i64).collect();
            let (h, s) = rgb_to_hs([v[0], v[1], v[2]]);
            c.hs = Some((h, s));
            c.rgb = Some([v[0] as u8, v[1] as u8, v[2] as u8]);
        } else if let Some((h, s)) = pair(data, "hs_color") {
            let (h, s) = (h.rem_euclid(360.0), s.clamp(0.0, 100.0));
            c.hs = Some((h, s));
            c.rgb = Some(hs_to_rgb(h, s).map(|x| x as u8));
        } else if let Some((x, y)) = pair(data, "xy_color") {
            let rgb = xy_to_rgb(x, y);
            c.hs = Some(rgb_to_hs(rgb));
            c.rgb = Some(rgb.map(|x| x as u8));
        }
        let kelvin = num(data, "color_temp_kelvin").or_else(|| num(data, "kelvin")).or_else(|| num(data, "color_temp").filter(|m| *m > 0.0).map(|m| 1e6 / m));
        if let (Some(k), None) = (kelvin, c.hs) {
            c.kelvin = Some(k.round().clamp(1000.0, 12000.0) as u32);
        }
        c.effect = data.get("effect").and_then(Value::as_str).map(str::to_owned).filter(|s| !s.is_empty());
        c.flash = data.get("flash").and_then(Value::as_str).map(str::to_owned);
        Ok(c)
    }

    /// Brightness as a percentage (1-100).
    pub fn brightness_pct(&self) -> Option<u8> {
        self.brightness.map(|b| ((b as f64) * 100.0 / 255.0).round().clamp(1.0, 100.0) as u8)
    }

    /// Only an on/off change (no brightness, color or effect).
    pub fn is_plain_on(&self) -> bool {
        self.brightness.is_none() && self.hs.is_none() && self.kelvin.is_none() && self.effect.is_none()
    }
}

/// 0-255 brightness from a percentage.
pub fn pct_to_255(p: f64) -> u8 {
    (p.clamp(0.0, 100.0) * 255.0 / 100.0).round() as u8
}

/// What a light can do (fixed per device).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LightCaps {
    /// HA color modes: `onoff`, `brightness`, `color_temp`, `hs`, `rgb`.
    pub modes: Vec<&'static str>,
    pub min_kelvin: u32,
    pub max_kelvin: u32,
    pub effects: Vec<String>,
    pub transition: bool,
    pub flash: bool,
}

impl LightCaps {
    pub fn new(modes: &[&'static str]) -> Self {
        Self { modes: modes.to_vec(), min_kelvin: 2700, max_kelvin: 6500, ..Default::default() }
    }
    pub fn kelvin(mut self, min: u32, max: u32) -> Self {
        (self.min_kelvin, self.max_kelvin) = (min, max);
        self
    }
    pub fn effects(mut self, e: Vec<String>) -> Self {
        self.effects = e;
        self
    }
    pub fn transition(mut self) -> Self {
        self.transition = true;
        self
    }
    pub fn flash(mut self) -> Self {
        self.flash = true;
        self
    }
}

/// Current light state (device units already converted).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LightState {
    pub on: bool,
    /// 0-255.
    pub brightness: Option<u8>,
    /// Active mode (`hs`, `rgb`, `color_temp`, `brightness`, `onoff`); None = first supported.
    pub mode: Option<&'static str>,
    pub hs: Option<(f64, f64)>,
    pub rgb: Option<[u8; 3]>,
    pub kelvin: Option<u32>,
    pub effect: Option<String>,
}

/// HA light attributes (`supported_color_modes`, `color_mode`, `brightness`,
/// `hs_color` / `rgb_color`, `color_temp_kelvin`, `effect_list` …).
pub fn light_attrs(caps: &LightCaps, st: &LightState) -> Attributes {
    let mut a = Attributes::new();
    let modes: Vec<&str> = if caps.modes.is_empty() { vec!["onoff"] } else { caps.modes.clone() };
    a.insert("supported_color_modes".into(), json!(modes));
    let mut f = 0;
    if !caps.effects.is_empty() {
        f |= features::light::EFFECT;
        a.insert("effect_list".into(), json!(caps.effects));
    }
    if caps.transition {
        f |= features::light::TRANSITION;
    }
    if caps.flash {
        f |= features::light::FLASH;
    }
    a.insert("supported_features".into(), json!(f));
    if modes.contains(&"color_temp") {
        a.insert("min_color_temp_kelvin".into(), json!(caps.min_kelvin));
        a.insert("max_color_temp_kelvin".into(), json!(caps.max_kelvin));
        a.insert("min_mireds".into(), json!((1e6 / caps.max_kelvin.max(1) as f64).round() as i64));
        a.insert("max_mireds".into(), json!((1e6 / caps.min_kelvin.max(1) as f64).round() as i64));
    }
    if !st.on {
        return a;
    }
    let mode = st.mode.filter(|m| modes.contains(m)).unwrap_or(modes[0]);
    a.insert("color_mode".into(), json!(mode));
    if mode != "onoff" {
        a.insert("brightness".into(), json!(st.brightness.unwrap_or(255)));
    }
    match mode {
        "hs" | "rgb" => {
            let (hs, rgb) = match (st.hs, st.rgb) {
                (Some(hs), Some(rgb)) => (hs, rgb),
                (Some((h, s)), None) => ((h, s), hs_to_rgb(h, s).map(|x| x as u8)),
                (None, Some(rgb)) => (rgb_to_hs(rgb.map(i64::from)), rgb),
                (None, None) => ((0.0, 0.0), [255, 255, 255]),
            };
            a.insert("hs_color".into(), json!([round1(hs.0), round1(hs.1)]));
            a.insert("rgb_color".into(), json!(rgb));
        }
        "color_temp" => {
            if let Some(k) = st.kelvin {
                let k = k.clamp(caps.min_kelvin.min(caps.max_kelvin), caps.max_kelvin.max(caps.min_kelvin));
                a.insert("color_temp_kelvin".into(), json!(k));
                a.insert("color_temp".into(), json!((1e6 / k.max(1) as f64).round() as i64));
                // Like HA: the equivalent color too (renderers / glow need it).
                let rgb = kelvin_to_rgb(k);
                let (h, s) = rgb_to_hs(rgb.map(i64::from));
                a.insert("hs_color".into(), json!([round1(h), round1(s)]));
                a.insert("rgb_color".into(), json!(rgb));
            }
        }
        _ => {}
    }
    if let Some(e) = &st.effect {
        if !caps.effects.is_empty() {
            a.insert("effect".into(), json!(e));
        }
    }
    a
}

/// Approximate sRGB of a black-body color temperature (Tanner Helland's fit).
pub fn kelvin_to_rgb(k: u32) -> [u8; 3] {
    let t = (k.clamp(1000, 40000) as f64) / 100.0;
    let r = if t <= 66.0 { 255.0 } else { 329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2) };
    let g = if t <= 66.0 { 99.470_802_586_1 * t.ln() - 161.119_568_166_1 } else { 288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2) };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
    };
    [r, g, b].map(|c| c.round().clamp(0.0, 255.0) as u8)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

// ---------------------------------------------------------------- sensors

/// Attributes for common sensor kinds (`state_class` set so the Energy page
/// and statistics pick them up).
pub fn sensor_attrs(kind: &str) -> Attributes {
    let v = match kind {
        "power" => json!({"unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"}),
        "energy" => json!({"unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"}),
        "voltage" => json!({"unit_of_measurement": "V", "device_class": "voltage", "state_class": "measurement"}),
        "current" => json!({"unit_of_measurement": "A", "device_class": "current", "state_class": "measurement"}),
        "temperature" => json!({"unit_of_measurement": "°C", "device_class": "temperature", "state_class": "measurement"}),
        "humidity" => json!({"unit_of_measurement": "%", "device_class": "humidity", "state_class": "measurement"}),
        "pm25" => json!({"unit_of_measurement": "µg/m³", "device_class": "pm25", "state_class": "measurement"}),
        "battery" => json!({"unit_of_measurement": "%", "device_class": "battery", "state_class": "measurement"}),
        "signal_strength" => json!({"unit_of_measurement": "dBm", "device_class": "signal_strength", "state_class": "measurement", "entity_category": "diagnostic"}),
        "percent" => json!({"unit_of_measurement": "%", "state_class": "measurement"}),
        _ => json!({}),
    };
    v.as_object().cloned().unwrap_or_default()
}

/// Round to `digits` decimals and format without a trailing `.0`.
pub fn num_str(v: f64, digits: i32) -> String {
    let f = 10f64.powi(digits);
    super::demo::fmt_num((v * f).round() / f)
}

// ---------------------------------------------------------------- availability

/// Tracks a device's reachability so a dead device logs one warning (and one
/// "back online" line), not one per poll.
#[derive(Debug)]
pub struct Availability {
    label: String,
    failing: AtomicBool,
}

impl Availability {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), failing: AtomicBool::new(false) }
    }
    pub fn is_failing(&self) -> bool {
        self.failing.load(Ordering::Relaxed)
    }
    /// A successful exchange.
    pub fn ok(&self) {
        if self.failing.swap(false, Ordering::Relaxed) {
            tracing::info!("{}: reachable again", self.label);
        }
    }
    /// A failed exchange: marks `entity_ids` unavailable; logs only the first failure.
    pub fn fail<'a>(&self, hub: &Hub, entity_ids: impl IntoIterator<Item = &'a String>, err: &anyhow::Error) {
        if !self.failing.swap(true, Ordering::Relaxed) {
            tracing::warn!("{}: {err:#} (marked unavailable; retrying quietly)", self.label);
        } else {
            tracing::debug!("{}: {err:#}", self.label);
        }
        mark_unavailable(hub, entity_ids);
    }
}

/// Set entities unavailable, keeping their attributes.
pub fn mark_unavailable<'a>(hub: &Hub, entity_ids: impl IntoIterator<Item = &'a String>) {
    for id in entity_ids {
        if let Some(s) = hub.states.get(id) {
            if s.state != STATE_UNAVAILABLE {
                hub.set_state(id, STATE_UNAVAILABLE, s.attributes, Context::new());
            }
        }
    }
}

/// Set a state keeping the entity's current friendly name (renames survive refreshes).
pub fn set_keep_name(hub: &Arc<Hub>, id: &str, state: &str, mut attrs: Attributes, default_name: &str) {
    let name = hub.states.get(id).and_then(|s| s.attributes.get("friendly_name").cloned()).unwrap_or_else(|| json!(default_name));
    attrs.insert("friendly_name".into(), name);
    hub.set_state(id, state, attrs, Context::new());
}

// ---------------------------------------------------------------- UDP scan

/// UDP socket with broadcast + address reuse, bound to `0.0.0.0:port` (0 = any).
pub fn udp_socket(port: u16) -> Result<UdpSocket> {
    super::tuya::discovery::bind_udp(port)
}

/// Broadcast destinations for `port`: the limited broadcast plus each
/// interface's directed broadcast (macOS ignores the limited one on some setups).
pub fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut v = vec![SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port))];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if let if_addrs::IfAddr::V4(a) = i.addr {
                if a.ip.is_loopback() || a.ip.is_link_local() {
                    continue;
                }
                if let Some(b) = a.broadcast {
                    let t = SocketAddr::V4(SocketAddrV4::new(b, port));
                    if !v.contains(&t) {
                        v.push(t);
                    }
                }
            }
        }
    }
    v
}

/// One-shot scan: send `payload` to every target from `sock`, then collect
/// replies for `wait`. Only used from an explicit "Scan network" action.
pub async fn udp_collect(sock: &UdpSocket, targets: &[SocketAddr], payload: &[u8], wait: Duration) -> Vec<(SocketAddr, Vec<u8>)> {
    for t in targets {
        if let Err(e) = sock.send_to(payload, t).await {
            tracing::debug!("scan send to {t}: {e}");
        }
    }
    let deadline = Instant::now() + wait;
    let mut out = vec![];
    let mut buf = vec![0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => out.push((from, buf[..n].to_vec())),
            Ok(Err(_)) => continue,
            Err(_) => break,
        }
    }
    out
}

/// Keep the first reply per source IP.
pub fn dedup_by_ip(v: Vec<(SocketAddr, Vec<u8>)>) -> Vec<(SocketAddr, Vec<u8>)> {
    let mut seen = std::collections::HashSet::new();
    v.into_iter().filter(|(a, _)| seen.insert(a.ip())).collect()
}

// ---------------------------------------------------------------- AES-128-CBC

/// AES-128-CBC with PKCS#7 padding (KLAP, Tapo securePassthrough, miIO), on
/// the `aes` block cipher already in the tree.
pub fn aes128_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockEncrypt, KeyInit};
    let cipher = aes::Aes128::new(key.into());
    let pad = 16 - data.len() % 16;
    let mut buf = data.to_vec();
    buf.extend(std::iter::repeat_n(pad as u8, pad));
    let mut prev = *iv;
    for chunk in buf.chunks_mut(16) {
        for (b, p) in chunk.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        let block = aes::Block::from_mut_slice(chunk);
        cipher.encrypt_block(block);
        prev.copy_from_slice(chunk);
    }
    buf
}

/// Inverse of [`aes128_cbc_encrypt`]; fails on bad length or padding.
pub fn aes128_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    if data.is_empty() || data.len() % 16 != 0 {
        bail!("ciphertext length {} is not a multiple of 16", data.len());
    }
    let cipher = aes::Aes128::new(key.into());
    let mut out = data.to_vec();
    let mut prev = *iv;
    for chunk in out.chunks_mut(16) {
        let mut cur = [0u8; 16];
        cur.copy_from_slice(chunk);
        cipher.decrypt_block(aes::Block::from_mut_slice(chunk));
        for (b, p) in chunk.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        prev = cur;
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() || !out[out.len() - pad..].iter().all(|b| *b as usize == pad) {
        bail!("bad padding (wrong key?)");
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn parse_light_commands() {
        let c = LightCmd::parse("turn_on", &d(json!({"brightness_pct": 50, "transition": 2})), None).unwrap();
        assert_eq!((c.on, c.brightness, c.transition, c.brightness_pct()), (true, Some(128), Some(2.0), Some(50)));
        let c = LightCmd::parse("turn_on", &d(json!({"rgb_color": [255, 0, 0]})), None).unwrap();
        assert_eq!((c.hs, c.rgb), (Some((0.0, 100.0)), Some([255, 0, 0])));
        let c = LightCmd::parse("turn_on", &d(json!({"hs_color": [120, 100]})), None).unwrap();
        assert_eq!(c.rgb, Some([0, 255, 0]));
        let c = LightCmd::parse("turn_on", &d(json!({"color_temp": 250})), None).unwrap();
        assert_eq!(c.kelvin, Some(4000));
        let c = LightCmd::parse("turn_on", &d(json!({"brightness_step_pct": -10})), Some(100)).unwrap();
        assert_eq!(c.brightness, Some(75));
        assert!(!LightCmd::parse("turn_on", &d(json!({"brightness": 0})), None).unwrap().on);
        assert!(!LightCmd::parse("turn_off", &Map::new(), None).unwrap().on);
        assert!(LightCmd::parse("turn_on", &Map::new(), None).unwrap().is_plain_on());
        assert!(LightCmd::parse("blink", &Map::new(), None).is_err());
        let c = LightCmd::parse("turn_on", &d(json!({"effect": "Rainbow", "xy_color": [0.7, 0.3]})), None).unwrap();
        assert_eq!(c.effect.as_deref(), Some("Rainbow"));
        assert!(c.hs.is_some());
    }

    #[test]
    fn light_attributes() {
        let caps = LightCaps::new(&["color_temp", "hs"]).kelvin(2700, 6500).effects(vec!["Rainbow".into()]).transition();
        let a = light_attrs(&caps, &LightState { on: true, brightness: Some(10), mode: Some("hs"), hs: Some((120.0, 100.0)), effect: Some("Rainbow".into()), ..Default::default() });
        assert_eq!(a["color_mode"], "hs");
        assert_eq!(a["rgb_color"], json!([0, 255, 0]));
        assert_eq!(a["effect"], "Rainbow");
        assert_eq!(a["supported_features"], features::light::EFFECT | features::light::TRANSITION);
        assert_eq!(a["max_mireds"], 370);
        let a = light_attrs(&caps, &LightState { on: true, mode: Some("color_temp"), kelvin: Some(9000), ..Default::default() });
        assert_eq!(a["color_temp_kelvin"], 6500);
        assert_eq!(a["rgb_color"], json!(kelvin_to_rgb(6500)));
        assert!(a["hs_color"].is_array());
        assert_eq!(kelvin_to_rgb(2700), [255, 167, 87]);
        assert_eq!(kelvin_to_rgb(6600)[0], 255);
        let a = light_attrs(&caps, &LightState::default());
        assert!(!a.contains_key("brightness") && !a.contains_key("color_mode"));
        let a = light_attrs(&LightCaps::new(&["onoff"]), &LightState { on: true, ..Default::default() });
        assert!(!a.contains_key("brightness"));
    }

    #[test]
    fn aes_cbc_nist_vector() {
        // NIST SP 800-38A F.2.1 (first block), then PKCS#7 round trip.
        let key: [u8; 16] = hex::decode("2b7e151628aed2a6abf7158809cf4f3c").unwrap().try_into().unwrap();
        let iv: [u8; 16] = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap().try_into().unwrap();
        let pt = hex::decode("6bc1bee22e409f96e93d7e117393172a").unwrap();
        let ct = aes128_cbc_encrypt(&key, &iv, &pt);
        assert_eq!(hex::encode(&ct[..16]), "7649abac8119b246cee98e9b12e9197d");
        assert_eq!(ct.len(), 32);
        assert_eq!(aes128_cbc_decrypt(&key, &iv, &ct).unwrap(), pt);
        assert!(aes128_cbc_decrypt(&key, &iv, b"").is_err());
        let other = [9u8; 16];
        assert!(aes128_cbc_decrypt(&other, &iv, &ct).is_err() || aes128_cbc_decrypt(&other, &iv, &ct).unwrap() != pt);
    }

    /// Manual, read-only LAN check (`cargo test -p alfred live_lan_scan -- --ignored --nocapture`):
    /// one explicit scan per broadcast brand + a 5 s mDNS browse for WLED / Nanoleaf. Never runs in CI.
    #[tokio::test]
    #[ignore]
    async fn live_lan_scan() {
        use crate::integrations::Integration;
        let scanners: Vec<Box<dyn Integration>> = vec![Box::new(super::super::tplink::Tplink), Box::new(super::super::yeelight::Yeelight), Box::new(super::super::lifx::Lifx), Box::new(super::super::govee_light_local::GoveeLightLocal)];
        for i in scanners {
            match i.scan().await {
                Ok(v) => println!("{}: {} found {:?}", i.domain(), v.len(), v.iter().map(|f| (&f.name, &f.host, &f.model)).collect::<Vec<_>>()),
                Err(e) => println!("{}: scan error {e:#}", i.domain()),
            }
        }
        let daemon = mdns_sd::ServiceDaemon::new().unwrap();
        for ty in ["_wled._tcp.local.", "_nanoleafapi._tcp.local."] {
            let rx = daemon.browse(ty).unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            let mut seen = vec![];
            while let Ok(Ok(ev)) = tokio::time::timeout_at(deadline, rx.recv_async()).await {
                if let mdns_sd::ServiceEvent::ServiceResolved(info) = ev {
                    seen.push((info.get_fullname().to_owned(), info.get_addresses_v4().into_iter().next().map(|a| a.to_string())));
                }
            }
            println!("{ty}: {seen:?}");
        }
        let _ = daemon.shutdown();
    }

    #[tokio::test]
    async fn udp_collect_local() {
        let dev = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = dev.local_addr().unwrap();
        tokio::spawn(async move {
            let mut b = [0u8; 64];
            let (n, from) = dev.recv_from(&mut b).await.unwrap();
            assert_eq!(&b[..n], b"hello");
            dev.send_to(b"reply", from).await.unwrap();
            dev.send_to(b"reply2", from).await.unwrap();
        });
        let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let r = udp_collect(&s, &[addr], b"hello", Duration::from_millis(300)).await;
        assert_eq!(r.len(), 2);
        assert_eq!(dedup_by_ip(r).len(), 1);
        assert!(!broadcast_targets(9999).is_empty());
    }
}
