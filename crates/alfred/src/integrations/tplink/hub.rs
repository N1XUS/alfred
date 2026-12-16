//! Tapo hubs (H100 / H200 / H500, Kasa KH100) and their sub-GHz children
//! (python-kasa `smart` hub + child modules).
//!
//! - One poll = one top-level `multipleRequest` (`get_device_info` +
//!   `get_child_device_list` page 0 [+ alarm tones on the first poll, latest
//!   firmware every few hours, download state while installing]); more pages
//!   (`start_index`) only when the hub has more children than one page.
//!   Every child's state comes from that list (no per-child queries).
//! - Child commands: `control_child {device_id, requestData: multipleRequest}`.
//! - Button children (S200B / S200D): `get_trigger_logs` per button, polled
//!   on a short interval by the integration (see `mod.rs`).

use super::device::{smart, smart_req, Info, Reading, Target};
use super::protocol::{b64_decode_str, Transport};
use crate::core::firmware::{self, Firmware};
use crate::core::Attributes;
use crate::integrations::wifi_common::{num_str, sensor_attrs};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// Re-check `get_latest_firmware` this often (the hub asks the TP-Link cloud itself).
pub const FW_CHECK: Duration = Duration::from_secs(6 * 3600);
/// Give up waiting for an install to finish after this long.
pub const FW_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Hub-only state carried in [`Info::hub`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HubInfo {
    /// Siren sounding (`in_alarm`).
    pub in_alarm: bool,
    /// `get_support_alarm_type_list` answered (the hub has a siren).
    pub siren: bool,
    pub tones: Vec<String>,
    /// Raw `get_child_device_list` entries (all pages).
    pub children: Vec<Value>,
    pub fw: FwState,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FwState {
    /// `get_latest_firmware` answered at least once.
    pub checked: bool,
    /// Offered version (None = up to date).
    pub offered: Option<String>,
    pub release_note: Option<String>,
    pub next_check: Option<Instant>,
    /// Set by `update.install`; cleared when the version changes or after [`FW_TIMEOUT`].
    pub installing_since: Option<Instant>,
    pub progress: Option<f64>,
}

/// Is this `get_device_info` a hub?
pub fn is_hub(i: &Value) -> bool {
    let kind = i["type"].as_str().unwrap_or("").to_uppercase();
    let model = i["model"].as_str().unwrap_or("").to_uppercase();
    kind.ends_with("HUB") || ["H100", "H200", "H500", "KH100"].iter().any(|m| model.starts_with(m))
}

// ---------------------------------------------------------------- children

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// T100 (`detected`).
    Motion,
    /// T110 (`open`).
    Contact,
    /// T300 (`in_alarm`, `water_leak_status`).
    Leak,
    /// T310 / T315 (`current_temp`, `current_humidity`).
    Climate,
    /// S200B / S200D (trigger logs).
    Button,
    /// KE100 radiator valve (`target_temp`, `frost_protection_on`).
    Trv,
    /// S210 / S220 and other on/off children (`device_on`).
    Switch,
    Other,
}

fn upper(c: &Value, k: &str) -> String {
    c[k].as_str().unwrap_or("").to_uppercase()
}

pub fn kind(c: &Value) -> Kind {
    let m = upper(c, "model");
    let has = |k: &str| c.get(k).is_some_and(|v| !v.is_null());
    if m.starts_with("KE100") || has("target_temp") || has("frost_protection_on") {
        Kind::Trv
    } else if m.starts_with("S200") {
        Kind::Button
    } else if m.starts_with("T100") || has("detected") {
        Kind::Motion
    } else if m.starts_with("T110") || has("open") {
        Kind::Contact
    } else if m.starts_with("T300") || has("water_leak_status") {
        Kind::Leak
    } else if m.starts_with("T31") || has("current_temp") {
        Kind::Climate
    } else if has("device_on") {
        Kind::Switch
    } else {
        Kind::Other
    }
}

pub fn child_id(c: &Value) -> String {
    c["device_id"].as_str().unwrap_or("").to_owned()
}

pub fn child_name(c: &Value) -> String {
    c["nickname"].as_str().and_then(b64_decode_str).filter(|n| !n.is_empty()).unwrap_or_else(|| c["model"].as_str().unwrap_or("Tapo sensor").to_owned())
}

pub fn child_online(c: &Value) -> bool {
    c["status"].as_str().is_none_or(|s| s.eq_ignore_ascii_case("online"))
}

/// Key prefix of a child's readings.
pub fn child_prefix(id: &str) -> String {
    format!("hc_{id}_")
}

/// Which child entity a command targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildCmd {
    Switch,
    Trv,
    ChildLock,
}

fn b(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0)
}
fn onoff(v: bool) -> String {
    (if v { "on" } else { "off" }).into()
}
fn attrs(v: Value) -> Attributes {
    v.as_object().cloned().unwrap_or_default()
}
fn diag(mut a: Attributes) -> Attributes {
    a.insert("entity_category".into(), json!("diagnostic"));
    a
}
fn temp_unit(c: &Value) -> &'static str {
    if c["temp_unit"].as_str().is_some_and(|u| u.eq_ignore_ascii_case("fahrenheit")) {
        "°F"
    } else {
        "°C"
    }
}

pub const BUTTON_EVENTS: [&str; 4] = ["single_click", "double_click", "rotate_left", "rotate_right"];

/// KE100 setpoint limits (`min_control_temp` / `max_control_temp`, 5–30 °C default).
fn trv_limits(c: &Value) -> (f64, f64) {
    (c["min_control_temp"].as_f64().unwrap_or(5.0), c["max_control_temp"].as_f64().unwrap_or(30.0))
}

fn trv_attrs(c: &Value) -> Attributes {
    use crate::core::features::climate as f;
    let off = b(&c["frost_protection_on"]);
    let heating = c["trv_states"].as_array().is_some_and(|s| s.iter().any(|x| x.as_str() == Some("heating")));
    let (lo, hi) = trv_limits(c);
    let mut a = attrs(json!({
        "temperature": c["target_temp"].as_f64(), "current_temperature": c["current_temp"].as_f64(),
        "hvac_modes": ["off", "heat"], "hvac_action": if off { "off" } else if heating { "heating" } else { "idle" },
        "min_temp": lo, "max_temp": hi, "target_temp_step": 0.5, "unit_of_measurement": temp_unit(c),
        "supported_features": f::TARGET_TEMPERATURE | f::TURN_ON | f::TURN_OFF,
    }));
    if let Some(p) = c["battery_percentage"].as_f64() {
        a.insert("battery".into(), json!(p));
    }
    a
}

/// Entities of one child (state `unavailable` while the hub reports it offline).
pub fn child_readings(c: &Value, out: &mut Vec<Reading>) {
    let id = child_id(c);
    if id.is_empty() {
        return;
    }
    let (pre, name, online) = (child_prefix(&id), child_name(c), child_online(c));
    let mut push = |what: &str, domain: &'static str, label: Option<&str>, state: String, a: Attributes, target: Option<Target>| {
        out.push(Reading {
            key: format!("{pre}{what}"),
            domain,
            name: label.map_or_else(|| name.clone(), |l| format!("{name} {l}")),
            state: if online { state } else { crate::core::STATE_UNAVAILABLE.into() },
            attrs: a,
            target,
            child: Some(id.clone()),
        })
    };
    let bs = |dc: &str| attrs(json!({"device_class": dc}));
    match kind(c) {
        Kind::Motion => push("motion", "binary_sensor", Some("Motion"), onoff(b(&c["detected"])), bs("motion"), None),
        Kind::Contact => push("contact", "binary_sensor", Some("Door"), onoff(b(&c["open"])), bs("door"), None),
        Kind::Leak => {
            let mut a = bs("moisture");
            if let Some(s) = c["water_leak_status"].as_str() {
                a.insert("water_leak_status".into(), json!(s));
            }
            let wet = b(&c["in_alarm"]) || c["water_leak_status"].as_str() == Some("water_leak");
            push("leak", "binary_sensor", Some("Leak"), onoff(wet), a, None);
        }
        Kind::Climate => {
            if let Some(t) = c["current_temp"].as_f64() {
                let mut a = sensor_attrs("temperature");
                a.insert("unit_of_measurement".into(), json!(temp_unit(c)));
                push("temperature", "sensor", Some("Temperature"), num_str(t, 1), a, None);
            }
            if let Some(h) = c["current_humidity"].as_f64() {
                push("humidity", "sensor", Some("Humidity"), num_str(h, 0), sensor_attrs("humidity"), None);
            }
        }
        Kind::Button => {
            // State is the last event's time: set by the trigger-log poller, kept here.
            push(
                "button",
                "event",
                Some("Button"),
                crate::core::STATE_UNKNOWN.into(),
                attrs(json!({"device_class": "button", "event_types": BUTTON_EVENTS})),
                None,
            );
        }
        Kind::Trv => {
            let state = if b(&c["frost_protection_on"]) { "off" } else { "heat" };
            push("climate", "climate", None, state.into(), trv_attrs(c), Some(Target::HubChild(id.clone(), ChildCmd::Trv)));
            if c.get("child_protection").is_some() {
                let a = attrs(json!({"entity_category": "config", "icon": "mdi:lock"}));
                push("child_lock", "switch", Some("Child lock"), onoff(b(&c["child_protection"])), a, Some(Target::HubChild(id.clone(), ChildCmd::ChildLock)));
            }
        }
        Kind::Switch => push("switch", "switch", None, onoff(b(&c["device_on"])), Attributes::new(), Some(Target::HubChild(id.clone(), ChildCmd::Switch))),
        Kind::Other => {}
    }
    if let Some(p) = c["battery_percentage"].as_f64() {
        push("battery", "sensor", Some("Battery"), num_str(p, 0), diag(sensor_attrs("battery")), None);
    }
    if c.get("at_low_battery").is_some() {
        push("battery_low", "binary_sensor", Some("Battery low"), onoff(b(&c["at_low_battery"])), diag(bs("battery")), None);
    }
    if let Some(r) = c["rssi"].as_f64() {
        push("rssi", "sensor", Some("Signal strength"), num_str(r, 0), sensor_attrs("signal_strength"), None);
    }
    if let Some(l) = c["signal_level"].as_f64() {
        push("signal_level", "sensor", Some("Signal level"), num_str(l, 0), diag(attrs(json!({"state_class": "measurement", "icon": "mdi:signal"}))), None);
    }
}

/// Hub entities: siren, firmware, then every child's.
pub fn readings(info: &Info, h: &HubInfo, dev_name: &str) -> Vec<Reading> {
    let mut out = vec![];
    if h.siren {
        let a = attrs(json!({"available_tones": h.tones, "supported_features": 1 | 2 | 4 | 8 | 16}));
        out.push(Reading {
            key: "siren".into(),
            domain: "siren",
            name: format!("{dev_name} Siren"),
            state: onoff(h.in_alarm),
            attrs: a,
            target: Some(Target::Siren),
            child: None,
        });
    }
    let fw = firmware_of(info, h);
    out.push(Reading {
        key: "firmware".into(),
        domain: "update",
        name: format!("{dev_name} Firmware"),
        state: fw.state(None).into(),
        attrs: fw.attributes(None),
        target: Some(Target::Firmware),
        child: None,
    });
    for c in &h.children {
        child_readings(c, &mut out);
    }
    out
}

pub fn firmware_of(info: &Info, h: &HubInfo) -> Firmware {
    let installed = info.fw.clone();
    Firmware {
        latest: if h.fw.checked { h.fw.offered.clone().or_else(|| installed.clone()) } else { None },
        installed,
        title: Some(format!("Tapo {} firmware", info.model)),
        release_summary: h.fw.release_note.clone().map(|n| n.chars().take(255).collect()),
        release_url: None,
        in_progress: h.fw.installing_since.is_some(),
        percentage: h.fw.progress,
        features: firmware::feat::INSTALL | firmware::feat::PROGRESS,
    }
}

// ---------------------------------------------------------------- commands

/// `control_child` wrapping one request in the child's `multipleRequest`.
pub fn child_req(id: &str, method: &str, params: Value) -> Value {
    smart_req(
        "control_child",
        json!({"device_id": id, "requestData": {"method": "multipleRequest", "params": {"requests": [{"method": method, "params": params}]}}}),
    )
}

/// Error codes of a SMART reply, including the nested `control_child` / `multipleRequest` ones.
pub fn smart_check(r: &Value) -> Result<()> {
    let code = |v: &Value| v["error_code"].as_i64().filter(|c| *c != 0);
    if let Some(c) = code(r) {
        bail!("device error {c}");
    }
    let inner = r.pointer("/result/responseData").unwrap_or(&Value::Null);
    if let Some(c) = code(inner) {
        bail!("child device error {c}");
    }
    for x in [r, inner] {
        for resp in x.pointer("/result/responses").and_then(Value::as_array).into_iter().flatten() {
            if let Some(c) = code(resp) {
                bail!("{}: device error {c}", resp["method"].as_str().unwrap_or("request"));
            }
        }
    }
    Ok(())
}

/// Tapo alarm volume from HA's 0–1 `volume_level`.
fn volume(v: f64) -> &'static str {
    if v <= 0.0 {
        "mute"
    } else if v <= 0.34 {
        "low"
    } else if v <= 0.67 {
        "normal"
    } else {
        "high"
    }
}

/// Request for a hub-target service call (siren, child switch / TRV), applied optimistically.
pub fn command(h: &mut HubInfo, target: &Target, service: &str, data: &Map<String, Value>) -> Result<Value> {
    match target {
        Target::Siren => {
            let on = match service {
                "turn_on" => true,
                "turn_off" => false,
                "toggle" => !h.in_alarm,
                s => bail!("siren.{s} is not supported"),
            };
            h.in_alarm = on;
            if !on {
                return Ok(smart_req("stop_alarm", Value::Null));
            }
            let mut p = Map::new();
            if let Some(t) = data.get("tone").and_then(Value::as_str) {
                if !h.tones.iter().any(|x| x == t) {
                    bail!("unknown tone {t:?} (available: {})", h.tones.join(", "));
                }
                p.insert("alarm_type".into(), json!(t));
            }
            if let Some(v) = data.get("volume_level").and_then(Value::as_f64) {
                p.insert("alarm_volume".into(), json!(volume(v)));
            }
            if let Some(d) = data.get("duration").and_then(Value::as_f64) {
                p.insert("alarm_duration".into(), json!(d.round().clamp(1.0, 3600.0) as u64));
            }
            Ok(smart_req("play_alarm", if p.is_empty() { Value::Null } else { Value::Object(p) }))
        }
        Target::HubChild(id, cmd) => {
            let c = h.children.iter_mut().find(|c| c["device_id"].as_str() == Some(id)).ok_or_else(|| anyhow!("unknown hub child {id}"))?;
            if !child_online(c) {
                bail!("{} is offline", child_name(c));
            }
            let params = match (cmd, service) {
                (ChildCmd::Switch, "turn_on" | "turn_off" | "toggle") => {
                    let on = if service == "toggle" { !b(&c["device_on"]) } else { service == "turn_on" };
                    json!({"device_on": on})
                }
                (ChildCmd::ChildLock, "turn_on" | "turn_off") => json!({"child_protection": service == "turn_on"}),
                (ChildCmd::Trv, "set_temperature") => {
                    let t = data.get("temperature").and_then(Value::as_f64).ok_or_else(|| anyhow!("temperature required"))?;
                    let (lo, hi) = trv_limits(c);
                    let t = crate::integrations::clamp_between((t * 2.0).round() / 2.0, lo, hi);
                    let off = data.get("hvac_mode").and_then(Value::as_str) == Some("off");
                    json!({"target_temp": t, "frost_protection_on": off})
                }
                (ChildCmd::Trv, "set_hvac_mode") => match data.get("hvac_mode").and_then(Value::as_str) {
                    Some("heat") => json!({"frost_protection_on": false}),
                    Some("off") => json!({"frost_protection_on": true}),
                    m => bail!("unsupported hvac_mode {m:?} (heat, off)"),
                },
                (ChildCmd::Trv, "turn_on" | "turn_off") => json!({"frost_protection_on": service == "turn_off"}),
                (_, s) => bail!("{s} is not supported by this device"),
            };
            for (k, v) in params.as_object().into_iter().flatten() {
                c[k] = v.clone();
            }
            Ok(child_req(id, "set_device_info", params))
        }
        _ => bail!("not a hub target"),
    }
}

// ---------------------------------------------------------------- fetch

/// Run `requests` as one `multipleRequest`; falls back to one call each when
/// the hub refuses the batch. Each result is the method's `result` or None (error).
async fn multi(t: &Transport, requests: &[Value]) -> Result<Vec<Option<Value>>> {
    match smart(t, "multipleRequest", json!({"requests": requests})).await {
        Ok(r) => {
            let resps = r["responses"].as_array().cloned().unwrap_or_default();
            Ok(requests
                .iter()
                .map(|q| {
                    let m = q["method"].as_str().unwrap_or("");
                    resps
                        .iter()
                        .find(|x| x["method"].as_str() == Some(m))
                        .filter(|x| x["error_code"].as_i64().unwrap_or(0) == 0)
                        .map(|x| x.get("result").cloned().unwrap_or(Value::Null))
                })
                .collect())
        }
        Err(e) => {
            tracing::debug!("tplink {}: multipleRequest refused ({e:#}); one request each", t.addr);
            let mut out = vec![];
            for q in requests {
                out.push(smart(t, q["method"].as_str().unwrap_or(""), q.get("params").cloned().unwrap_or(Value::Null)).await.ok());
            }
            Ok(out)
        }
    }
}

fn req(method: &str, params: Value) -> Value {
    let mut r = json!({"method": method});
    if !params.is_null() {
        r["params"] = params;
    }
    r
}

/// Poll a hub. `prev` carries the siren tones and firmware state.
pub async fn fetch(t: &Transport, prev: Option<&Info>) -> Result<Info> {
    let mut h = prev.and_then(|p| p.hub.clone()).unwrap_or_default();
    let probe = prev.and_then(|p| p.hub.as_ref()).is_none();
    let now = Instant::now();
    let fw_due = h.fw.next_check.is_none_or(|n| now >= n);
    let installing = h.fw.installing_since.is_some();
    let mut reqs = vec![req("get_device_info", Value::Null), req("get_child_device_list", json!({"start_index": 0}))];
    if probe {
        reqs.push(req("get_support_alarm_type_list", Value::Null));
    }
    if fw_due {
        reqs.push(req("get_latest_firmware", Value::Null));
    }
    if installing {
        reqs.push(req("get_fw_download_state", Value::Null));
    }
    let res = multi(t, &reqs).await?;
    let get = |m: &str| reqs.iter().position(|q| q["method"] == m).and_then(|i| res[i].clone());
    let di = get("get_device_info").ok_or_else(|| anyhow!("get_device_info failed"))?;
    let mut info = super::device::parse_smart(&di);
    h.in_alarm = b(&di["in_alarm"]);
    // Children, page by page.
    let first = get("get_child_device_list").ok_or_else(|| anyhow!("get_child_device_list failed"))?;
    let mut children: Vec<Value> = first["child_device_list"].as_array().cloned().unwrap_or_default();
    let sum = first["sum"].as_u64().unwrap_or(0) as usize;
    while children.len() < sum && children.len() < 256 {
        let page = smart(t, "get_child_device_list", json!({"start_index": children.len()})).await?;
        let items = page["child_device_list"].as_array().cloned().unwrap_or_default();
        if items.is_empty() {
            break;
        }
        children.extend(items);
    }
    h.children = children;
    if probe {
        if let Some(l) = get("get_support_alarm_type_list") {
            h.siren = true;
            h.tones = l["alarm_type_list"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        }
    }
    if fw_due {
        h.fw.next_check = Some(now + FW_CHECK);
        if let Some(l) = get("get_latest_firmware") {
            h.fw.checked = true;
            let need = b(&l["need_to_upgrade"]);
            h.fw.offered = l["fw_ver"].as_str().filter(|v| need && !v.is_empty() && Some(*v) != info.fw.as_deref()).map(str::to_owned);
            h.fw.release_note = l["release_note"].as_str().filter(|n| need && !n.is_empty()).map(str::to_owned);
        }
    }
    if let Some(since) = h.fw.installing_since {
        let st = get("get_fw_download_state");
        h.fw.progress = st.as_ref().and_then(|s| s["download_progress"].as_f64());
        let prev_fw = prev.and_then(|p| p.fw.clone());
        let changed = prev_fw.is_some() && prev_fw != info.fw;
        let idle = st.as_ref().is_some_and(|s| s["status"].as_i64() == Some(0)) && since.elapsed() > Duration::from_secs(30);
        if changed || idle || since.elapsed() > FW_TIMEOUT {
            h.fw.installing_since = None;
            h.fw.progress = None;
            h.fw.next_check = None; // re-check the offer on the next poll
            if changed {
                h.fw.offered = None;
            }
        }
    }
    info.hub = Some(h);
    Ok(info)
}

// ---------------------------------------------------------------- button events

/// `get_trigger_logs` for one button child (newest first on the device).
pub fn trigger_logs_req(id: &str) -> Value {
    child_req(id, "get_trigger_logs", json!({"page_size": 5, "start_id": 0}))
}

/// One button event from the device's log.
#[derive(Debug, Clone, PartialEq)]
pub struct ButtonEvent {
    pub id: i64,
    pub event_type: &'static str,
    pub rotate_deg: Option<i64>,
}

/// Parse the `control_child` reply to [`trigger_logs_req`] into (log id, event) pairs, oldest first.
pub fn parse_trigger_logs(r: &Value) -> Result<Vec<ButtonEvent>> {
    smart_check(r)?;
    let logs = r
        .pointer("/result/responseData/result/responses/0/result/logs")
        .or_else(|| r.pointer("/result/responseData/result/logs"))
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("no trigger logs in reply"))?;
    let mut out: Vec<ButtonEvent> = logs
        .iter()
        .filter_map(|l| {
            let id = l["id"].as_i64()?;
            let deg = l.pointer("/params/rotate_deg").and_then(Value::as_i64);
            let et = match l["event"].as_str()? {
                "singleClick" => "single_click",
                "doubleClick" => "double_click",
                "rotation" if deg.unwrap_or(0) < 0 => "rotate_left",
                "rotation" => "rotate_right",
                other => {
                    tracing::debug!("tplink: unknown button event {other:?}");
                    return None;
                }
            };
            Some(ButtonEvent { id, event_type: et, rotate_deg: deg })
        })
        .collect();
    out.sort_by_key(|e| e.id);
    Ok(out)
}

/// Events newer than `last` (None = first look: nothing fires, only the
/// position is remembered). Returns the new events and the new position.
pub fn new_events(last: Option<i64>, logs: Vec<ButtonEvent>) -> (Vec<ButtonEvent>, Option<i64>) {
    let max = logs.iter().map(|e| e.id).max();
    match (last, max) {
        (None, m) => (vec![], m.or(Some(0))),
        (Some(l), Some(m)) if m < l => (vec![], Some(m)), // log reset (re-paired / factory reset)
        (Some(l), _) => {
            let new: Vec<ButtonEvent> = logs.into_iter().filter(|e| e.id > l).collect();
            let pos = new.last().map_or(l, |e| e.id);
            (new, Some(pos))
        }
    }
}

/// Firmware string of a child for the device registry.
pub fn child_fw(c: &Value) -> Option<String> {
    c["fw_ver"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}
