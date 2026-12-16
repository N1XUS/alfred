//! Shelly devices over the local HTTP API. Gen1 (`/status`, `/relay/N`...)
//! and Gen2+ (RPC: `Shelly.GetStatus`, `Switch.Set`, `Light.Set`, `Cover.*`)
//! are auto-detected via `/shelly`. Polled every 5 seconds.
//!
//! Firmware: one `update.<device>_firmware` entity. Offered version from the
//! device's own check (Gen1 `/status` `update`, Gen2 `sys.available_updates`
//! stable channel); installed only on `update.install` (Gen1 `/ota?update=true`,
//! Gen2 `Shelly.Update?stage=stable`), never automatically.

use super::digest::{cnonce, DigestChallenge};
use super::{Integration, Meta, SetupCtx};
use crate::core::firmware::{self, Firmware};
use crate::core::registry::Device;
use crate::core::{features, Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE};
use crate::flows::{schema_with_defaults, FlowCtx, FlowResult};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(5);
/// Give up waiting for a new firmware version after this long.
const OTA_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const RELEASE_NOTES_GEN1: &str = "https://shelly-api-docs.shelly.cloud/gen1/#changelog";
const RELEASE_NOTES_GEN2: &str = "https://shelly-api-docs.shelly.cloud/gen2/changelog/";

static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    crate::integrations::http_client(
        reqwest::Client::builder().timeout(Duration::from_secs(5)).connect_timeout(Duration::from_secs(4)),
        Some(Duration::from_secs(5)),
    )
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Switch,
    Light,
    Cover,
    Power,
    Energy,
    Temperature,
    /// The device's firmware (`update` entity).
    Firmware,
}

impl Kind {
    fn domain(self) -> &'static str {
        match self {
            Kind::Switch => "switch",
            Kind::Light => "light",
            Kind::Cover => "cover",
            Kind::Firmware => "update",
            _ => "sensor",
        }
    }
}

/// One entity's current reading.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Stable key within the device (`switch:0`, `power:0`, `temperature`).
    pub key: String,
    pub kind: Kind,
    pub index: u32,
    pub name: String,
    pub state: String,
    pub attrs: Attributes,
}

fn sensor_attrs(kind: Kind) -> Attributes {
    let v = match kind {
        Kind::Power => json!({"unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"}),
        Kind::Energy => json!({"unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"}),
        Kind::Temperature => json!({"unit_of_measurement": "°C", "device_class": "temperature", "state_class": "measurement"}),
        _ => json!({}),
    };
    v.as_object().cloned().unwrap_or_default()
}

/// Internal readings (chip temperature): kept out of room climate.
fn diagnostic() -> Attributes {
    let mut a = Attributes::new();
    a.insert("entity_category".into(), json!("diagnostic"));
    a
}

fn num_str(v: f64, digits: i32) -> String {
    let f = 10f64.powi(digits);
    super::demo::fmt_num((v * f).round() / f)
}

fn suffix(i: u32, count: usize) -> String {
    if count > 1 {
        format!(" {}", i + 1)
    } else {
        String::new()
    }
}

/// Dimmer channel: brightness-only, dimming transitions supported
/// (Gen1 `transition` ms, Gen2 `transition_duration` s).
fn light_attrs(on: bool, brightness: Option<f64>) -> Attributes {
    let mut a = Attributes::new();
    a.insert("supported_color_modes".into(), json!(["brightness"]));
    a.insert("color_mode".into(), json!("brightness"));
    a.insert("supported_features".into(), json!(features::light::TRANSITION));
    if let (true, Some(b)) = (on, brightness) {
        a.insert("brightness".into(), json!((b.clamp(0.0, 100.0) * 255.0 / 100.0).round() as i64));
    }
    a
}

/// Roller / cover: open, close, stop always; position only once calibrated.
fn cover_attrs(pos: Option<f64>, calibrated: bool) -> Attributes {
    use features::cover as c;
    let mut a = Attributes::new();
    a.insert("device_class".into(), json!("shutter"));
    let mut f = c::OPEN | c::CLOSE | c::STOP;
    if calibrated || pos.is_some() {
        f |= c::SET_POSITION;
    }
    a.insert("supported_features".into(), json!(f));
    if let Some(p) = pos {
        a.insert("current_position".into(), json!(p.round() as i64));
    }
    a
}

fn cover_state(state: &str, pos: Option<f64>, last_dir_open: Option<bool>) -> String {
    match state {
        "opening" => "opening".into(),
        "closing" => "closing".into(),
        "open" => "open".into(),
        "closed" => "closed".into(),
        _ => match pos {
            Some(p) if p <= 0.0 => "closed".into(),
            Some(_) => "open".into(),
            None => if last_dir_open == Some(false) { "closed" } else { "open" }.into(),
        },
    }
}

/// Readings from a Gen1 `/status` (`roller_mode`: device in roller mode).
pub fn parse_gen1(status: &Value, roller_mode: bool) -> Vec<Reading> {
    let mut out = vec![];
    let arr = |k: &str| status.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut push = |key: String, kind: Kind, index: u32, name: String, state: String, extra: Attributes| {
        let mut attrs = sensor_attrs(kind);
        attrs.extend(extra);
        out.push(Reading { key, kind, index, name, state, attrs });
    };
    if !roller_mode {
        let relays = arr("relays");
        for (i, r) in relays.iter().enumerate() {
            let on = r["ison"].as_bool().unwrap_or(false);
            push(
                format!("switch:{i}"),
                Kind::Switch,
                i as u32,
                format!("Relay{}", suffix(i as u32, relays.len())),
                if on { "on" } else { "off" }.into(),
                Attributes::new(),
            );
        }
    } else {
        let rollers = arr("rollers");
        for (i, r) in rollers.iter().enumerate() {
            let pos = r["current_pos"].as_f64().filter(|p| *p >= 0.0);
            let st = match r["state"].as_str().unwrap_or("stop") {
                "open" => "opening",
                "close" => "closing",
                _ => "stop",
            };
            let a = cover_attrs(pos, r["positioning"].as_bool().unwrap_or(false));
            let dir = r["last_direction"].as_str().map(|d| d == "open");
            push(format!("cover:{i}"), Kind::Cover, i as u32, format!("Cover{}", suffix(i as u32, rollers.len())), cover_state(st, pos, dir), a);
        }
    }
    let lights = arr("lights");
    for (i, l) in lights.iter().enumerate() {
        let on = l["ison"].as_bool().unwrap_or(false);
        let a = light_attrs(on, l["brightness"].as_f64());
        push(format!("light:{i}"), Kind::Light, i as u32, format!("Light{}", suffix(i as u32, lights.len())), if on { "on" } else { "off" }.into(), a);
    }
    // Relay meters: total in watt-minutes. Energy meters (EM): Wh.
    for (key, div) in [("meters", 60_000.0), ("emeters", 1000.0)] {
        let meters = arr(key);
        for (i, m) in meters.iter().enumerate() {
            let sfx = suffix(i as u32, meters.len());
            if let Some(p) = m["power"].as_f64() {
                push(format!("power:{i}"), Kind::Power, i as u32, format!("Power{sfx}"), num_str(p, 1), Attributes::new());
            }
            if let Some(t) = m["total"].as_f64() {
                push(format!("energy:{i}"), Kind::Energy, i as u32, format!("Energy{sfx}"), num_str(t / div, 3), Attributes::new());
            }
        }
    }
    let temp = status["temperature"].as_f64().or_else(|| status["tmp"]["tC"].as_f64());
    if let Some(t) = temp {
        // the relay's own chip temperature, not the room's
        push("temperature".into(), Kind::Temperature, 0, "Device temperature".into(), num_str(t, 1), diagnostic());
    }
    out
}

/// Readings from a Gen2+ `Shelly.GetStatus` result.
pub fn parse_gen2(status: &Value) -> Vec<Reading> {
    let Some(obj) = status.as_object() else { return vec![] };
    let mut comps: Vec<(&str, u32, &Value)> = obj
        .iter()
        .filter_map(|(k, v)| {
            let (c, i) = k.split_once(':')?;
            Some((c, i.parse().ok()?, v))
        })
        .collect();
    comps.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
    let count = |c: &str| comps.iter().filter(|x| x.0 == c).count();
    let metered = comps.iter().filter(|x| x.2.get("apower").is_some()).count();
    let mut out = vec![];
    let mut device_temp: Option<f64> = None;
    let mut push = |key: String, kind: Kind, index: u32, name: String, state: String, extra: Attributes| {
        let mut attrs = sensor_attrs(kind);
        attrs.extend(extra);
        out.push(Reading { key, kind, index, name, state, attrs });
    };
    for (c, i, v) in &comps {
        let (c, i) = (*c, *i);
        let sfx = suffix(i, count(c));
        let (kind, name) = match c {
            "switch" => (Kind::Switch, "Switch"),
            "light" => (Kind::Light, "Light"),
            "cover" => (Kind::Cover, "Cover"),
            "temperature" => {
                if let Some(t) = v["tC"].as_f64() {
                    push(format!("temperature:{i}"), Kind::Temperature, i, format!("Temperature{sfx}"), num_str(t, 1), Attributes::new());
                }
                continue;
            }
            "pm1" | "em1" => (Kind::Power, "Power"),
            _ => continue,
        };
        let on = v["output"].as_bool().unwrap_or(false);
        match kind {
            Kind::Switch => push(format!("switch:{i}"), kind, i, format!("{name}{sfx}"), if on { "on" } else { "off" }.into(), Attributes::new()),
            Kind::Light => {
                let a = light_attrs(on, v["brightness"].as_f64());
                push(format!("light:{i}"), kind, i, format!("{name}{sfx}"), if on { "on" } else { "off" }.into(), a);
            }
            Kind::Cover => {
                let pos = v["current_pos"].as_f64();
                let a = cover_attrs(pos, v["pos_control"].as_bool().unwrap_or(false));
                let dir = v["last_direction"].as_str().map(|d| d == "open");
                push(format!("cover:{i}"), kind, i, format!("{name}{sfx}"), cover_state(v["state"].as_str().unwrap_or("stopped"), pos, dir), a);
            }
            _ => {}
        }
        // "Power" for single-channel devices, "Switch 2 power" otherwise.
        let (pname, ename) =
            if metered > 1 { (format!("{name}{sfx} power"), format!("{name}{sfx} energy")) } else { ("Power".to_owned(), "Energy".to_owned()) };
        if let Some(p) = v["apower"].as_f64() {
            push(format!("power:{c}:{i}"), Kind::Power, i, pname, num_str(p, 1), Attributes::new());
        }
        if let Some(t) = v["aenergy"]["total"].as_f64() {
            push(format!("energy:{c}:{i}"), Kind::Energy, i, ename, num_str(t / 1000.0, 3), Attributes::new());
        }
        if device_temp.is_none() {
            device_temp = v["temperature"]["tC"].as_f64();
        }
    }
    if let Some(t) = device_temp {
        // the relay's own chip temperature, not the room's
        push("temperature".into(), Kind::Temperature, 0, "Device temperature".into(), num_str(t, 1), diagnostic());
    }
    out
}

/// What a status poll says about firmware.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FwStatus {
    /// Installed version (Gen1 `update.old_version`; Gen2 status doesn't carry it).
    pub installed: Option<String>,
    /// Offered stable version, `None` when the device offers none.
    pub offered: Option<String>,
    /// The device reports it is updating (Gen1 `update.status`).
    pub updating: bool,
}

fn nonempty(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Gen1 `/status` `update`: `{status, has_update, new_version, old_version}`.
pub fn fw_gen1(status: &Value) -> FwStatus {
    let u = &status["update"];
    FwStatus {
        installed: nonempty(&u["old_version"]),
        offered: if u["has_update"].as_bool().unwrap_or(false) { nonempty(&u["new_version"]) } else { None },
        updating: u["status"].as_str() == Some("updating"),
    }
}

/// Gen2+ `Shelly.GetStatus` `sys.available_updates.stable.version`.
pub fn fw_gen2(status: &Value) -> FwStatus {
    FwStatus { installed: None, offered: nonempty(&status["sys"]["available_updates"]["stable"]["version"]), updating: false }
}

/// Request path for a command (Gen1 REST or Gen2 RPC).
pub fn command_path(gen: u8, kind: Kind, index: u32, service: &str, data: &Map<String, Value>) -> Result<String> {
    let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let bri_pct = num("brightness_pct").or_else(|| num("brightness").map(|b| b / 2.55)).map(|p| p.clamp(1.0, 100.0).round() as i64);
    let gen1 = gen < 2;
    Ok(match (kind, service) {
        (Kind::Switch, "turn_on" | "turn_off") => {
            let on = service == "turn_on";
            if gen1 {
                format!("/relay/{index}?turn={}", if on { "on" } else { "off" })
            } else {
                format!("/rpc/Switch.Set?id={index}&on={on}")
            }
        }
        (Kind::Light, "turn_on" | "turn_off") => {
            let off = service == "turn_off" || num("brightness") == Some(0.0) || num("brightness_pct") == Some(0.0);
            let bri = if off { None } else { bri_pct };
            let base = match (gen1, bri) {
                (true, Some(b)) => format!("/light/{index}?turn=on&brightness={b}"),
                (true, None) => format!("/light/{index}?turn={}", if off { "off" } else { "on" }),
                (false, Some(b)) => format!("/rpc/Light.Set?id={index}&on=true&brightness={b}"),
                (false, None) => format!("/rpc/Light.Set?id={index}&on={}", !off),
            };
            match num("transition").filter(|t| t.is_finite()) {
                // Gen1 dimmers take milliseconds (max 5 s); Gen2 takes seconds.
                Some(t) if gen1 => format!("{base}&transition={}", (t.clamp(0.0, 5.0) * 1000.0).round() as i64),
                Some(t) => format!("{base}&transition_duration={}", super::demo::fmt_num((t.max(0.0) * 10.0).round() / 10.0)),
                None => base,
            }
        }
        (Kind::Cover, "open_cover" | "close_cover" | "stop_cover") => {
            let (g1, g2) = match service {
                "open_cover" => ("open", "Open"),
                "close_cover" => ("close", "Close"),
                _ => ("stop", "Stop"),
            };
            if gen1 {
                format!("/roller/{index}?go={g1}")
            } else {
                format!("/rpc/Cover.{g2}?id={index}")
            }
        }
        (Kind::Cover, "set_cover_position") => {
            let p = num("position").ok_or_else(|| anyhow!("position required"))?.clamp(0.0, 100.0).round() as i64;
            if gen1 {
                format!("/roller/{index}?go=to_pos&roller_pos={p}")
            } else {
                format!("/rpc/Cover.GoToPosition?id={index}&pos={p}")
            }
        }
        (Kind::Firmware, "install") => {
            if gen1 {
                "/ota?update=true".into()
            } else {
                "/rpc/Shelly.Update?stage=stable".into()
            }
        }
        (k, s) => bail!("{}.{s} not supported by Shelly", k.domain()),
    })
}

pub struct ShellyDev {
    host: String,
    gen: u8,
    roller_mode: bool,
    username: Option<String>,
    password: Option<String>,
    /// entity id → (kind, index)
    entities: Mutex<HashMap<String, (Kind, u32)>>,
    /// reading key → entity id
    keys: Mutex<HashMap<String, String>>,
    fw: Mutex<FwEntity>,
}

/// The firmware entity's live facts.
#[derive(Default)]
struct FwEntity {
    entity_id: Option<String>,
    friendly: String,
    installed: Option<String>,
    offered: Option<String>,
    /// Set by `update.install` until the version changes or [`OTA_TIMEOUT`].
    installing_since: Option<std::time::Instant>,
    updating: bool,
    device_id: Option<String>,
}

impl FwEntity {
    fn firmware(&self, gen: u8) -> Firmware {
        Firmware {
            installed: self.installed.clone(),
            latest: self.offered.clone().or_else(|| self.installed.clone()),
            title: Some("Shelly firmware".into()),
            release_summary: None,
            release_url: Some(if gen < 2 { RELEASE_NOTES_GEN1 } else { RELEASE_NOTES_GEN2 }.into()),
            in_progress: self.updating || self.installing_since.is_some(),
            percentage: None,
            features: firmware::feat::INSTALL | firmware::feat::PROGRESS,
        }
    }
}

impl ShellyDev {
    async fn get(&self, path: &str) -> Result<Value> {
        get_json(&self.host, path, self.gen, self.username.as_deref(), self.password.as_deref()).await
    }

    async fn readings(&self) -> Result<(Vec<Reading>, FwStatus)> {
        if self.gen >= 2 {
            let st = self.get("/rpc/Shelly.GetStatus").await?;
            Ok((parse_gen2(&st), fw_gen2(&st)))
        } else {
            let st = self.get("/status").await?;
            Ok((parse_gen1(&st, self.roller_mode), fw_gen1(&st)))
        }
    }

    /// Merge a poll's firmware facts and publish the `update` entity. Gen2
    /// status doesn't carry the installed version: while an install runs,
    /// `/shelly` is re-read to see the new one.
    async fn update_firmware(&self, hub: &Arc<Hub>, polled: FwStatus) {
        let installing = self.fw.lock().installing_since;
        let fresh = match (polled.installed.clone(), installing) {
            (Some(v), _) => Some(v),
            (None, Some(_)) => self.get("/shelly").await.ok().and_then(|i| nonempty(&i["ver"]).or_else(|| nonempty(&i["fw"]))),
            _ => None,
        };
        let (published, sw) = {
            let mut f = self.fw.lock();
            let before = f.installed.clone();
            if let Some(v) = fresh {
                f.installed = Some(v);
            }
            f.offered = polled.offered.filter(|o| Some(o) != f.installed.as_ref());
            f.updating = polled.updating;
            let changed = before != f.installed;
            if let Some(t) = f.installing_since {
                if changed || t.elapsed() > OTA_TIMEOUT {
                    f.installing_since = None;
                }
            }
            let sw = changed.then(|| (f.device_id.clone(), f.installed.clone()));
            (f.entity_id.clone().map(|id| (id, f.friendly.clone(), f.firmware(self.gen))), sw)
        };
        if let Some((Some(dev), v)) = sw {
            hub.registry.update_device(&dev, |d| d.sw_version = v.clone());
        }
        if let Some((id, friendly, fw)) = published {
            let friendly = hub.states.get(&id).and_then(|s| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned)).unwrap_or(friendly);
            fw.publish(hub, &id, &friendly, Context::new());
        }
    }

    /// `update.install`: start the device's own OTA (stable channel).
    async fn install(&self, hub: &Arc<Hub>, entity_id: &str, call: &ServiceCall) -> Result<()> {
        firmware::check_install(hub, entity_id, &call.data)?;
        let resp = self.get(&command_path(self.gen, Kind::Firmware, 0, "install", &call.data)?).await?;
        if let Some(e) = resp.get("error") {
            bail!("Shelly error: {e}");
        }
        self.fw.lock().installing_since = Some(std::time::Instant::now());
        firmware::mark_installing(hub, entity_id, &call.context);
        Ok(())
    }

    /// Poll once and push states. Errors mark everything unavailable.
    async fn refresh(&self, hub: &Arc<Hub>) -> Result<()> {
        match self.readings().await {
            Ok((rs, fw)) => {
                self.update_firmware(hub, fw).await;
                let keys = self.keys.lock().clone();
                for r in rs {
                    if let Some(id) = keys.get(&r.key) {
                        let mut a = r.attrs;
                        a.insert(
                            "friendly_name".into(),
                            json!(hub.states.get(id).and_then(|s| s.attributes.get("friendly_name").cloned()).unwrap_or(json!(r.name))),
                        );
                        hub.set_state(id, &r.state, a, Context::new());
                    }
                }
                Ok(())
            }
            Err(e) => {
                let fw_id = self.fw.lock().entity_id.clone();
                for id in self.keys.lock().values().chain(fw_id.iter()) {
                    if let Some(s) = hub.states.get(id) {
                        hub.set_state(id, STATE_UNAVAILABLE, s.attributes, Context::new());
                    }
                }
                Err(e)
            }
        }
    }
}

async fn get_json(host: &str, path: &str, gen: u8, user: Option<&str>, password: Option<&str>) -> Result<Value> {
    let url = format!("http://{host}{path}");
    let mut rb = CLIENT.get(&url);
    if gen < 2 {
        if let Some(u) = user {
            rb = rb.basic_auth(u, password);
        }
    }
    let mut resp = rb.send().await.map_err(|e| anyhow!("{host}: {e}"))?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED && gen >= 2 {
        let pw = password.ok_or_else(|| anyhow!("device requires a password"))?;
        let www =
            resp.headers().get(reqwest::header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()).ok_or_else(|| anyhow!("401 without challenge"))?.to_owned();
        let ch = DigestChallenge::parse(&www).ok_or_else(|| anyhow!("unsupported auth challenge"))?;
        let auth = ch.respond("GET", path, "admin", pw, 1, &cnonce());
        resp = CLIENT.get(&url).header(reqwest::header::AUTHORIZATION, auth).send().await.map_err(|e| anyhow!("{host}: {e}"))?;
    }
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        bail!("authentication failed");
    }
    if !status.is_success() {
        bail!("HTTP {status}");
    }
    let bytes = resp.bytes().await.map_err(|e| anyhow!("{host}: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| anyhow!("invalid JSON from {host}: {e}"))
}

struct ShellyOwner(Arc<ShellyDev>);

#[async_trait]
impl EntityOwner for ShellyOwner {
    fn owner_name(&self) -> String {
        format!("shelly:{}", self.0.host)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        for id in &call.entity_ids {
            let Some((kind, idx)) = self.0.entities.lock().get(id).copied() else { continue };
            if kind == Kind::Firmware {
                if !firmware::skip(&hub, id, &call.service, &call.context)? {
                    match call.service.as_str() {
                        "install" => self.0.install(&hub, id, &call).await?,
                        s => bail!("update.{s} not supported by Shelly"),
                    }
                }
                continue;
            }
            let path = command_path(self.0.gen, kind, idx, &call.service, &call.data)?;
            let resp = self.0.get(&path).await?;
            if let Some(e) = resp.get("error") {
                bail!("Shelly error: {e}");
            }
        }
        let _ = self.0.refresh(&hub).await;
        Ok(Value::Null)
    }
}

pub struct Shelly;

/// `host` as typed (`http://`, trailing `/` dropped), or `None` when it is not a host[:port].
fn clean_host(host: &str) -> Option<String> {
    let h = host.trim().trim_start_matches("http://").trim_end_matches('/').to_owned();
    (!h.is_empty() && !h.contains('/') && !h.contains(char::is_whitespace)).then_some(h)
}

/// Gen1 report `auth`, Gen2+ `auth_en` in `/shelly`.
fn needs_auth(info: &Value) -> bool {
    info["auth"].as_bool() == Some(true) || info["auth_en"].as_bool() == Some(true)
}

fn device_name(info: &Value, mac: &str) -> String {
    info["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Shelly {}", info["app"].as_str().or(info["model"].as_str()).or(info["type"].as_str()).unwrap_or(mac)))
}

/// Setup flow: `user` (address) → `credentials` (only for a password-protected device) → entry.
fn address_form(ctx: &FlowCtx, values: &Map<String, Value>) -> FlowResult {
    let schema = json!({
        "type": "object",
        "required": ["host"],
        "properties": {
            "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.40"] },
            "name": { "type": "string", "title": "Device name (default: from the device)" }
        }
    });
    let mut prefill = ctx.discovery.clone();
    prefill.retain(|k, _| k == "host" || k == "name");
    prefill.extend(values.iter().filter(|(k, _)| *k == "host" || *k == "name").map(|(k, v)| (k.clone(), v.clone())));
    FlowResult::form("user", schema_with_defaults(&schema, &prefill)).with_title_msg(Msg::new("flows.step.address")).with_msg(Msg::new("flows.shelly.user"))
}

fn credentials_form(ctx: &FlowCtx) -> FlowResult {
    let gen1 = ctx.context.get("gen").and_then(Value::as_u64).unwrap_or(1) < 2;
    let mut props = Map::new();
    if gen1 {
        props.insert("username".into(), json!({ "type": "string", "title": "Username", "default": "admin" }));
    }
    props.insert("password".into(), json!({ "type": "string", "title": "Password", "format": "password" }));
    let name = ctx.ctx_str("device").unwrap_or_default();
    FlowResult::form("credentials", json!({ "type": "object", "required": ["password"], "properties": props }))
        .last_step()
        .steps(2)
        .with_title_msg(Msg::new("flows.step.credentials"))
        .with_msg(Msg::new("flows.shelly.credentials").p("name", name))
}

/// The entry: address, optional name, credentials.
fn shelly_entry(ctx: &FlowCtx, creds: Map<String, Value>) -> FlowResult {
    let mut data = Map::new();
    data.insert("host".into(), json!(ctx.ctx_str("host").unwrap_or_default()));
    if let Some(n) = ctx.ctx_str("name") {
        data.insert("name".into(), json!(n));
    }
    data.extend(creds);
    let title = ctx.ctx_str("name").or_else(|| ctx.ctx_str("device")).unwrap_or_else(|| "Shelly".into());
    FlowResult::create(title, data)
}

const META: Meta = Meta::new("shelly", "Shelly", "Shelly relays, dimmers, covers and power meters over the local network (Gen1 and Gen2+, no cloud)");

#[async_trait]
impl Integration for Shelly {
    fn meta(&self) -> &Meta {
        &META
    }
    /// Gen2+ advertise `_shelly._tcp`; Gen1 only `_http._tcp` named `shelly…`.
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        crate::discovery::Matchers {
            mdns: vec![mdns("_shelly._tcp").unique_id("{name}"), mdns("_http._tcp").name_prefix("shelly").unique_id("{name}")],
            ..Default::default()
        }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.40"] },
                "name": { "type": "string", "title": "Device name (default: from the device)" },
                "username": { "type": "string", "title": "Username (Gen1 only; Gen2 always uses admin)" },
                "password": { "type": "string", "title": "Password", "format": "password" }
            }
        })
    }

    fn config_flow(&self) -> bool {
        true
    }

    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        match (step_id, input) {
            ("user", None) => Ok(address_form(ctx, &Map::new())),
            ("user", Some(input)) => {
                let typed = input.get("host").and_then(Value::as_str).unwrap_or_default();
                let Some(host) = clean_host(typed) else {
                    return Ok(address_form(ctx, &input).with_error_msg("host", Msg::new("flows.shelly.host_invalid")));
                };
                let info = match get_json(&host, "/shelly", 1, None, None).await {
                    Ok(i) => i,
                    Err(e) => {
                        return Ok(
                            address_form(ctx, &input).with_error_msg("host", Msg::new("flows.shelly.unreachable").p("host", host).p("error", format!("{e:#}")))
                        )
                    }
                };
                let mac = info["mac"].as_str().map(str::to_lowercase).unwrap_or_else(|| host.clone());
                let device = device_name(&info, &mac);
                if ctx.configured("host", &host) {
                    return Ok(FlowResult::abort("already_configured").with_msg(Msg::new("flows.shelly.already_configured").p("name", device).p("host", host)));
                }
                ctx.context.insert("host".into(), json!(host));
                ctx.context.insert("device".into(), json!(device));
                ctx.context.insert("gen".into(), json!(info["gen"].as_u64().unwrap_or(1)));
                match input.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()) {
                    Some(n) => ctx.context.insert("name".into(), json!(n)),
                    None => ctx.context.remove("name"),
                };
                if needs_auth(&info) {
                    Ok(credentials_form(ctx))
                } else {
                    Ok(shelly_entry(ctx, Map::new()))
                }
            }
            ("credentials", None) => Ok(credentials_form(ctx)),
            ("credentials", Some(input)) => {
                let host = ctx.ctx_str("host").ok_or_else(|| anyhow!("no address yet"))?;
                let gen = ctx.context.get("gen").and_then(Value::as_u64).unwrap_or(1).min(9) as u8;
                let password = input.get("password").and_then(Value::as_str).unwrap_or_default().to_owned();
                let user = if gen < 2 {
                    input.get("username").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()).unwrap_or("admin").to_owned()
                } else {
                    "admin".to_owned()
                };
                let path = if gen >= 2 { "/rpc/Shelly.GetStatus" } else { "/status" };
                match get_json(&host, path, gen, Some(&user), Some(&password)).await {
                    Ok(_) => {
                        let mut creds = Map::new();
                        if gen < 2 {
                            creds.insert("username".into(), json!(user));
                        }
                        creds.insert("password".into(), json!(password));
                        Ok(shelly_entry(ctx, creds))
                    }
                    Err(e) if e.to_string().contains("authentication failed") => {
                        Ok(credentials_form(ctx).with_error_msg("password", Msg::new("flows.shelly.auth_failed")))
                    }
                    Err(e) => {
                        Ok(credentials_form(ctx).with_error_msg("base", Msg::new("flows.shelly.unreachable").p("host", host).p("error", format!("{e:#}"))))
                    }
                }
            }
            (s, _) => bail!("unknown step '{s}'"),
        }
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let host = clean_host(&host).ok_or_else(|| anyhow!("host must be a hostname or IP (optionally :port)"))?;
        let info = get_json(&host, "/shelly", 1, None, None).await.map_err(|e| anyhow!("cannot reach Shelly at {host}: {e:#}"))?;
        let gen = info["gen"].as_u64().unwrap_or(1).min(9) as u8;
        let mac = info["mac"].as_str().map(str::to_lowercase).unwrap_or_else(|| host.clone());
        let model = info["model"].as_str().or_else(|| info["type"].as_str()).map(str::to_owned);
        let fw = info["fw"].as_str().or_else(|| info["ver"].as_str()).map(str::to_owned);
        let dev_name = ctx.opt_str("name").unwrap_or_else(|| device_name(&info, &mac));
        let roller_mode = info["mode"].as_str() == Some("roller");
        let username = ctx.opt_str("username").or_else(|| ctx.opt_str("password").map(|_| "admin".into()));
        let dev = Arc::new(ShellyDev {
            host: host.clone(),
            gen,
            roller_mode,
            username,
            password: ctx.opt_str("password"),
            entities: Mutex::new(HashMap::new()),
            keys: Mutex::new(HashMap::new()),
            fw: Mutex::new(FwEntity::default()),
        });
        let (readings, fw_status) = dev.readings().await.map_err(|e| anyhow!("reading Shelly status: {e:#}"))?;
        let device = Device {
            id: format!("shelly_{}", crate::core::slugify(&mac)),
            name: dev_name.clone(),
            manufacturer: Some("Shelly".into()),
            model,
            sw_version: fw.clone(),
            identifiers: vec![mac.clone()],
            ..Default::default()
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(ShellyOwner(dev.clone()));
        let hub = ctx.hub.clone();
        for r in &readings {
            let controllable = matches!(r.kind, Kind::Switch | Kind::Light | Kind::Cover);
            let name = format!("{dev_name} {}", r.name);
            let id = ctx.add_entity(&format!("{mac}-{}", r.key), r.kind.domain(), &name, Some(device.clone()), None, controllable.then(|| owner.clone()));
            let mut a = r.attrs.clone();
            a.insert("friendly_name".into(), json!(name));
            hub.set_state(&id, &r.state, a, Context::new());
            if controllable {
                dev.entities.lock().insert(id.clone(), (r.kind, r.index));
            }
            dev.keys.lock().insert(r.key.clone(), id);
        }
        let fw_name = format!("{dev_name} Firmware");
        let fw_id = ctx.add_entity(&format!("{mac}-firmware"), "update", &fw_name, Some(device.clone()), None, Some(owner.clone()));
        dev.entities.lock().insert(fw_id.clone(), (Kind::Firmware, 0));
        {
            let mut f = dev.fw.lock();
            *f = FwEntity { entity_id: Some(fw_id), friendly: fw_name, installed: fw, device_id: Some(device.id.clone()), ..Default::default() };
        }
        dev.update_firmware(&hub, fw_status).await;
        tracing::info!("shelly {host}: gen {gen}, {} entities", readings.len());
        ctx.spawn(async move {
            let mut failing = false;
            loop {
                tokio::time::sleep(POLL).await;
                match dev.refresh(&hub).await {
                    Ok(()) => failing = false,
                    Err(e) if !failing => {
                        tracing::warn!("shelly {}: {e:#}", dev.host);
                        failing = true;
                    }
                    Err(_) => {}
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::integrations::ConfigEntry;
    use axum::extract::{Query, State as AxState};
    use axum::routing::get;
    use axum::{Json, Router};

    type Calls = Arc<Mutex<Vec<String>>>;
    type DevState = Arc<Mutex<Value>>;

    async fn serve(app: Router) -> String {
        crate::testkit::serve(app).await.to_string()
    }

    use crate::testkit::hub;

    async fn setup(h: &Arc<Hub>, host: &str) {
        let entry = ConfigEntry {
            entry_id: "e".into(),
            domain: "shelly".into(),
            title: "Shelly".into(),
            options: json!({"host": host}).as_object().cloned().unwrap(),
            enabled: true,
        };
        let mut ctx = SetupCtx::new(h.clone(), entry);
        Shelly.setup(&mut ctx).await.unwrap();
    }

    #[tokio::test]
    async fn gen1_relay_with_meter() {
        let st: DevState = Arc::new(Mutex::new(
            json!({"relays": [{"ison": false}], "meters": [{"power": 12.34, "total": 120000}], "temperature": 41.27, "rollers": [{"state": "stop"}]}),
        ));
        let calls: Calls = Default::default();
        let app = Router::new()
            .route("/shelly", get(|| async { Json(json!({"type": "SHSW-PM", "mac": "AABBCC001122", "auth": false, "fw": "1.14", "mode": "relay"})) }))
            .route("/status", get(|AxState((s, _)): AxState<(DevState, Calls)>| async move { Json(s.lock().clone()) }))
            .route(
                "/relay/0",
                get(|AxState((s, c)): AxState<(DevState, Calls)>, Query(q): Query<HashMap<String, String>>| async move {
                    let on = q.get("turn").map(String::as_str) == Some("on");
                    c.lock().push(format!("turn={}", q.get("turn").cloned().unwrap_or_default()));
                    s.lock()["relays"][0]["ison"] = json!(on);
                    Json(json!({"ison": on}))
                }),
            )
            .with_state((st.clone(), calls.clone()));
        let host = serve(app).await;
        let (h, _d) = hub();
        setup(&h, &host).await;
        let sw = h.states.domain("switch");
        assert_eq!(sw.len(), 1, "relay only (not in roller mode)");
        assert!(h.states.domain("cover").is_empty());
        let id = sw[0].entity_id.clone();
        assert_eq!(sw[0].state, "off");
        let sensors = h.states.domain("sensor");
        let find = |n: &str| sensors.iter().find(|s| s.attributes["device_class"] == n).unwrap().clone();
        assert_eq!(find("power").state, "12.3");
        assert_eq!(find("energy").state, "2");
        assert_eq!(find("energy").attributes["unit_of_measurement"], "kWh");
        assert_eq!(find("temperature").state, "41.3");
        h.call_service("switch", "turn_on", crate::core::Target::entities([id.clone()]), Default::default(), Context::new()).await.unwrap();
        assert_eq!(calls.lock().clone(), vec!["turn=on"]);
        assert_eq!(h.states.get(&id).unwrap().state, "on");
    }

    #[tokio::test]
    async fn gen2_switch_cover_and_failure() {
        let st: DevState = Arc::new(Mutex::new(json!({
            "switch:0": {"id": 0, "output": true, "apower": 5.0, "aenergy": {"total": 1500.0}, "temperature": {"tC": 50.0}},
            "cover:0": {"id": 0, "state": "stopped", "current_pos": 40, "apower": 0.0},
            "sys": {"uptime": 10}, "wifi": {"rssi": -60}
        })));
        let calls: Calls = Default::default();
        let app = Router::new()
            .route(
                "/shelly",
                get(|| async {
                    Json(json!({"id": "shellyplus2pm-x", "mac": "A8032ABE1234", "model": "SNSW-102P16EU", "gen": 2, "app": "Plus2PM", "ver": "1.0.0"}))
                }),
            )
            .route("/rpc/Shelly.GetStatus", get(|AxState((s, _)): AxState<(DevState, Calls)>| async move { Json(s.lock().clone()) }))
            .route(
                "/rpc/Switch.Set",
                get(|AxState((s, c)): AxState<(DevState, Calls)>, Query(q): Query<HashMap<String, String>>| async move {
                    c.lock().push(format!("Switch.Set id={} on={}", q["id"], q["on"]));
                    s.lock()["switch:0"]["output"] = json!(q["on"] == "true");
                    Json(json!({"was_on": true}))
                }),
            )
            .route(
                "/rpc/Cover.GoToPosition",
                get(|AxState((s, c)): AxState<(DevState, Calls)>, Query(q): Query<HashMap<String, String>>| async move {
                    c.lock().push(format!("Cover.GoToPosition pos={}", q["pos"]));
                    s.lock()["cover:0"]["current_pos"] = json!(q["pos"].parse::<i64>().unwrap());
                    Json(json!(null))
                }),
            )
            .with_state((st.clone(), calls.clone()));
        let host = serve(app).await;
        let (h, _d) = hub();
        setup(&h, &host).await;
        let sw = h.states.domain("switch")[0].clone();
        assert_eq!(sw.state, "on");
        let cover = h.states.domain("cover")[0].clone();
        assert_eq!((cover.state.as_str(), cover.attributes["current_position"].as_i64()), ("open", Some(40)));
        let sensors = h.states.domain("sensor");
        assert!(sensors.iter().any(|s| s.attributes["device_class"] == "energy" && s.state == "1.5"));
        assert!(
            sensors.iter().any(|s| s.attributes["device_class"] == "temperature" && s.state == "50" && s.attributes["entity_category"] == "diagnostic"),
            "chip temperature is diagnostic"
        );
        assert_eq!(sensors.iter().filter(|s| s.attributes["device_class"] == "power").count(), 2);

        h.call_service("switch", "turn_off", crate::core::Target::entities([sw.entity_id.clone()]), Default::default(), Context::new()).await.unwrap();
        let mut d = Map::new();
        d.insert("position".into(), json!(0));
        h.call_service("cover", "set_cover_position", crate::core::Target::entities([cover.entity_id.clone()]), d, Context::new()).await.unwrap();
        assert_eq!(calls.lock().clone(), vec!["Switch.Set id=0 on=false", "Cover.GoToPosition pos=0"]);
        assert_eq!(h.states.get(&sw.entity_id).unwrap().state, "off");
        assert_eq!(h.states.get(&cover.entity_id).unwrap().state, "closed");
    }

    /// Setup flow: a device without a password is added right after its address
    /// (name from the device); a Gen2 device with a password asks for it, and only the password.
    #[tokio::test]
    async fn setup_flow_asks_for_a_password_only_when_needed() {
        use crate::flows::{FlowManager, StepInput};
        let open_dev = Router::new()
            .route(
                "/shelly",
                get(|| async { Json(json!({"id": "shellyplus1-x", "mac": "A8032ABE0001", "gen": 2, "app": "Plus1", "name": "Garage", "auth_en": false})) }),
            )
            .route("/rpc/Shelly.GetStatus", get(|| async { Json(json!({"switch:0": {"id": 0, "output": false}})) }));
        let locked = Router::new()
            .route("/shelly", get(|| async { Json(json!({"id": "shellypro1-x", "mac": "A8032ABE0002", "gen": 2, "app": "Pro1", "auth_en": true})) }))
            .route(
                "/rpc/Shelly.GetStatus",
                get(|| async {
                    (
                        axum::http::StatusCode::UNAUTHORIZED,
                        [("www-authenticate", "Digest qop=\"auth\", realm=\"shellypro1\", nonce=\"1\", algorithm=SHA-256")],
                        "",
                    )
                }),
            );
        let (open_host, locked_host) = (serve(open_dev).await, serve(locked).await);
        let (s, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let im = crate::integrations::IntegrationManager::new(hub.clone());
        let fm = FlowManager::new(im.clone(), crate::plugins::PluginManager::new(hub.clone()));
        let input = |v: Value| StepInput { input: Some(v.as_object().cloned().unwrap()), next_step_id: None, back: false };

        // Discovery pre-fills the address; a bad / silent address is a field error on the same step.
        let v = fm.start("shelly", "discovery", json!({"host": open_host}).as_object().cloned().unwrap()).await.unwrap();
        let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
        assert_eq!((step_id.as_str(), &schema["properties"]["host"]["default"]), ("user", &json!(open_host)));
        let bad = fm.step(&v.flow_id, input(json!({"host": "a/b"}))).await.unwrap();
        assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors.contains_key("host")), "{bad:?}");
        let gone = fm.step(&v.flow_id, input(json!({"host": "127.0.0.1:1"}))).await.unwrap();
        let FlowResult::Form { errors, schema, .. } = &gone.result else { panic!("{gone:?}") };
        assert!(errors["host"].as_str().unwrap().contains("No Shelly device answers"), "{errors:?}");
        assert_eq!(schema["properties"]["host"]["default"], "127.0.0.1:1", "the address typed stays");
        let done = fm.step(&v.flow_id, input(json!({"host": open_host}))).await.unwrap();
        let e = done.entry.expect("created without a password step").entry;
        assert_eq!((e.title.as_str(), e.options.get("password")), ("Garage", None));

        // Gen2 with a password: only the password is asked; a rejected one is a field error.
        let v = fm.start("shelly", "user", Map::new()).await.unwrap();
        let c = fm.step(&v.flow_id, input(json!({"host": locked_host}))).await.unwrap();
        let FlowResult::Form { step_id, schema, last_step, description, .. } = &c.result else { panic!("{c:?}") };
        assert_eq!((step_id.as_str(), *last_step), ("credentials", Some(true)));
        assert!(schema["properties"].get("username").is_none() && schema["properties"]["password"].is_object());
        assert!(description.as_deref().is_some_and(|d| d.starts_with("Shelly Pro1 is password protected")), "{description:?}");
        let rejected = fm.step(&v.flow_id, input(json!({"password": "nope"}))).await.unwrap();
        assert!(
            matches!(&rejected.result, FlowResult::Form { step_id, errors, .. } if step_id == "credentials" && errors.contains_key("password")),
            "{rejected:?}"
        );
        assert!(fm.abort(&v.flow_id).await);
    }

    #[tokio::test]
    async fn unreachable_marks_unavailable() {
        let (h, _d) = hub();
        let dev = ShellyDev {
            host: "127.0.0.1:1".into(),
            gen: 2,
            roller_mode: false,
            username: None,
            password: None,
            entities: Default::default(),
            keys: Default::default(),
            fw: Default::default(),
        };
        h.states.set("switch.x", "on", Default::default(), false, Context::new());
        dev.keys.lock().insert("switch:0".into(), "switch.x".into());
        assert!(dev.refresh(&h).await.is_err());
        assert_eq!(h.states.get("switch.x").unwrap().state, "unavailable");
    }

    #[tokio::test]
    async fn gen2_firmware_update_entity() {
        // /shelly reports the installed version; status offers 1.4.4 on the stable channel.
        let ver: DevState = Arc::new(Mutex::new(json!("1.4.2")));
        let st: DevState = Arc::new(Mutex::new(json!({
            "switch:0": {"id": 0, "output": false},
            "sys": {"available_updates": {"stable": {"version": "1.4.4"}, "beta": {"version": "1.5.0-beta1"}}}
        })));
        let calls: Calls = Default::default();
        type S = (DevState, DevState, Calls);
        let app = Router::new()
            .route(
                "/shelly",
                get(|AxState((v, _, _)): AxState<S>| async move {
                    Json(json!({"id": "shellyplus1-x", "mac": "A8032ABE0001", "model": "SNSW-001X16EU", "gen": 2, "app": "Plus1", "ver": v.lock().clone()}))
                }),
            )
            .route("/rpc/Shelly.GetStatus", get(|AxState((_, s, _)): AxState<S>| async move { Json(s.lock().clone()) }))
            .route("/rpc/Switch.Set", get(|| async { Json(json!({"was_on": false})) }))
            .route(
                "/rpc/Shelly.Update",
                get(|AxState((_, _, c)): AxState<S>, Query(q): Query<HashMap<String, String>>| async move {
                    c.lock().push(format!("Shelly.Update stage={}", q["stage"]));
                    Json(json!(null))
                }),
            )
            .with_state((ver.clone(), st.clone(), calls.clone()));
        let host = serve(app).await;
        let (h, _d) = hub();
        setup(&h, &host).await;
        let id = h.states.domain("update")[0].entity_id.clone();
        assert!(id.ends_with("_firmware"), "{id}");
        let u = h.states.get(&id).unwrap();
        assert_eq!(u.state, "on");
        assert_eq!(u.attributes["installed_version"], "1.4.2");
        assert_eq!(u.attributes["latest_version"], "1.4.4", "stable, not beta");
        assert_eq!(u.attributes["device_class"], "firmware");
        assert_eq!(u.attributes["entity_category"], "config");
        assert_eq!(u.attributes["supported_features"], firmware::feat::INSTALL | firmware::feat::PROGRESS);
        assert_eq!(u.attributes["release_url"], RELEASE_NOTES_GEN2);
        // Skip persists and survives the next poll.
        h.call_service("update", "skip", crate::core::Target::entities([id.clone()]), Default::default(), Context::new()).await.unwrap();
        assert_eq!(h.states.get(&id).unwrap().state, "off");
        assert!(
            h.call_service("update", "install", crate::core::Target::entities([id.clone()]), Default::default(), Context::new()).await.is_ok(),
            "skipped but still installable"
        );
        assert_eq!(calls.lock().clone(), vec!["Shelly.Update stage=stable"]);
        let u = h.states.get(&id).unwrap();
        assert_eq!(u.attributes["in_progress"], true);
        assert!(
            h.call_service("update", "install", crate::core::Target::entities([id.clone()]), Default::default(), Context::new()).await.is_err(),
            "already installing"
        );
        // Still installing on the next poll; then the device comes back on 1.4.4.
        h.call_service("update", "clear_skipped", crate::core::Target::entities([id.clone()]), Default::default(), Context::new()).await.unwrap();
        *ver.lock() = json!("1.4.4");
        st.lock()["sys"] = json!({"available_updates": {}});
        // Trigger a poll through a switch command (refreshes after it).
        let sw = h.states.domain("switch")[0].entity_id.clone();
        h.call_service("switch", "turn_on", crate::core::Target::entities([sw]), Default::default(), Context::new()).await.unwrap();
        let u = h.states.get(&id).unwrap();
        assert_eq!((u.state.as_str(), u.attributes["installed_version"].clone(), u.attributes["in_progress"].clone()), ("off", json!("1.4.4"), json!(false)));
        let dev_id = h.registry.entity(&id).unwrap().device_id.unwrap();
        assert_eq!(h.registry.device(&dev_id).unwrap().sw_version.as_deref(), Some("1.4.4"));
    }

    #[tokio::test]
    async fn gen1_firmware_install_and_progress() {
        let st: DevState = Arc::new(Mutex::new(
            json!({"relays": [{"ison": false}], "update": {"status": "pending", "has_update": true, "new_version": "20230913-112003/v1.14.0-gcb84623", "old_version": "20221027-091427/v1.12.1-ga9117d3"}}),
        ));
        let calls: Calls = Default::default();
        let app = Router::new()
            .route("/shelly", get(|| async { Json(json!({"type": "SHSW-1", "mac": "AABBCC000001", "fw": "20221027-091427/v1.12.1-ga9117d3"})) }))
            .route("/status", get(|AxState((s, _)): AxState<(DevState, Calls)>| async move { Json(s.lock().clone()) }))
            .route("/relay/0", get(|| async { Json(json!({"ison": true})) }))
            .route(
                "/ota",
                get(|AxState((s, c)): AxState<(DevState, Calls)>, Query(q): Query<HashMap<String, String>>| async move {
                    c.lock().push(format!("ota update={}", q["update"]));
                    s.lock()["update"]["status"] = json!("updating");
                    Json(json!({"status": "updating"}))
                }),
            )
            .with_state((st.clone(), calls.clone()));
        let host = serve(app).await;
        let (h, _d) = hub();
        setup(&h, &host).await;
        let id = h.states.domain("update")[0].entity_id.clone();
        let u = h.states.get(&id).unwrap();
        assert_eq!((u.state.as_str(), u.attributes["latest_version"].clone()), ("on", json!("20230913-112003/v1.14.0-gcb84623")));
        assert_eq!(u.attributes["release_url"], RELEASE_NOTES_GEN1);
        h.call_service("update", "install", crate::core::Target::entities([id.clone()]), Default::default(), Context::new()).await.unwrap();
        assert_eq!(calls.lock().clone(), vec!["ota update=true"]);
        assert_eq!(h.states.get(&id).unwrap().attributes["in_progress"], true);
        // Done: status reports the new version, nothing offered.
        st.lock()["update"] = json!({"status": "idle", "has_update": false, "new_version": "20230913-112003/v1.14.0-gcb84623", "old_version": "20230913-112003/v1.14.0-gcb84623"});
        let sw = h.states.domain("switch")[0].entity_id.clone();
        h.call_service("switch", "turn_on", crate::core::Target::entities([sw]), Default::default(), Context::new()).await.unwrap();
        let u = h.states.get(&id).unwrap();
        assert_eq!((u.state.as_str(), u.attributes["in_progress"].clone()), ("off", json!(false)));
        assert_eq!(fw_gen1(&json!({})), FwStatus::default());
    }

    #[test]
    fn gen1_parsing_dimmer_and_roller() {
        let r = parse_gen1(
            &json!({"lights": [{"ison": true, "brightness": 50}], "rollers": [{"state": "close", "current_pos": 30}], "relays": [{"ison": true}], "tmp": {"tC": 30.0}}),
            true,
        );
        let get = |k: &str| r.iter().find(|x| x.key == k).unwrap();
        assert_eq!(get("light:0").attrs["brightness"], 128);
        assert_eq!(get("cover:0").state, "closing");
        assert!(r.iter().all(|x| x.kind != Kind::Switch));
        assert_eq!(get("temperature").state, "30");
    }

    #[test]
    fn command_paths() {
        let d = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(command_path(1, Kind::Light, 0, "turn_on", &d(json!({"brightness_pct": 40}))).unwrap(), "/light/0?turn=on&brightness=40");
        assert_eq!(command_path(2, Kind::Light, 1, "turn_on", &d(json!({"brightness": 255}))).unwrap(), "/rpc/Light.Set?id=1&on=true&brightness=100");
        assert_eq!(command_path(2, Kind::Light, 0, "turn_off", &Map::new()).unwrap(), "/rpc/Light.Set?id=0&on=false");
        assert_eq!(command_path(1, Kind::Cover, 0, "stop_cover", &Map::new()).unwrap(), "/roller/0?go=stop");
        assert_eq!(command_path(2, Kind::Cover, 0, "open_cover", &Map::new()).unwrap(), "/rpc/Cover.Open?id=0");
        assert_eq!(command_path(1, Kind::Cover, 0, "set_cover_position", &d(json!({"position": 55}))).unwrap(), "/roller/0?go=to_pos&roller_pos=55");
        assert!(command_path(1, Kind::Power, 0, "turn_on", &Map::new()).is_err());
        // transitions
        assert_eq!(
            command_path(1, Kind::Light, 0, "turn_on", &d(json!({"brightness_pct": 40, "transition": 1.5}))).unwrap(),
            "/light/0?turn=on&brightness=40&transition=1500"
        );
        assert_eq!(command_path(1, Kind::Light, 0, "turn_off", &d(json!({"transition": 30}))).unwrap(), "/light/0?turn=off&transition=5000");
        assert_eq!(command_path(2, Kind::Light, 0, "turn_off", &d(json!({"transition": 2}))).unwrap(), "/rpc/Light.Set?id=0&on=false&transition_duration=2");
    }

    #[test]
    fn capability_attributes() {
        use features::{cover as c, light as l};
        let r =
            parse_gen1(&json!({"lights": [{"ison": false, "brightness": 50}], "rollers": [{"state": "stop", "current_pos": -1, "positioning": false}]}), true);
        let get = |k: &str| r.iter().find(|x| x.key == k).unwrap();
        let light = &get("light:0").attrs;
        assert_eq!(light["supported_features"], l::TRANSITION);
        assert_eq!(light["color_mode"], "brightness");
        assert!(!light.contains_key("brightness"), "off → no brightness");
        let cover = &get("cover:0").attrs;
        assert_eq!(cover["supported_features"], c::OPEN | c::CLOSE | c::STOP, "uncalibrated roller has no positioning");
        assert_eq!(cover["device_class"], "shutter");
        assert!(!cover.contains_key("current_position"));
        let r = parse_gen2(&json!({"cover:0": {"state": "open", "current_pos": 100, "pos_control": true}, "light:0": {"output": true, "brightness": 100}}));
        let get = |k: &str| r.iter().find(|x| x.key == k).unwrap();
        assert_eq!(get("cover:0").attrs["supported_features"], c::OPEN | c::CLOSE | c::STOP | c::SET_POSITION);
        assert_eq!(get("cover:0").attrs["current_position"], 100);
        assert_eq!(get("light:0").attrs["brightness"], 255);
        assert_eq!(get("light:0").attrs["supported_features"], l::TRANSITION);
    }

    #[test]
    fn digest_matches_reference() {
        let digest_header = |www: &str, user: &str, pw: &str, method: &str, uri: &str, cnonce: &str| {
            DigestChallenge::parse(www).map(|c| c.respond(method, uri, user, pw, 1, cnonce))
        };
        let h = digest_header(
            r#"Digest qop="auth", realm="shellypro4pm-f008d1d8b8b8", nonce="60dc59c6", algorithm=SHA-256"#,
            "admin",
            "pw",
            "GET",
            "/rpc/Shelly.GetStatus",
            "abc",
        )
        .unwrap();
        let sha = |s: &str| hex::encode(<sha2::Sha256 as sha2::Digest>::digest(s.as_bytes()));
        let ha1 = sha("admin:shellypro4pm-f008d1d8b8b8:pw");
        let ha2 = sha("GET:/rpc/Shelly.GetStatus");
        let want = sha(&format!("{ha1}:60dc59c6:00000001:abc:auth:{ha2}"));
        assert!(h.contains(&format!("response=\"{want}\"")), "{h}");
        assert!(h.contains("realm=\"shellypro4pm-f008d1d8b8b8\"") && h.contains("uri=\"/rpc/Shelly.GetStatus\""));
        assert!(digest_header("Basic realm=x", "a", "b", "GET", "/", "c").is_none());
    }
}
