//! Device models: Kasa IOT (`system.get_sysinfo` …) and Tapo SMART
//! (`get_device_info` …) replies → one [`Info`] snapshot, the entity
//! readings derived from it, and the command payloads.

use super::protocol::{b64_decode_str, now_ms, Transport};
use crate::core::Attributes;
use crate::integrations::wifi_common::{light_attrs, num_str, pct_to_255, sensor_attrs, LightCaps, LightCmd, LightState};
use anyhow::{bail, Result};
use chrono::Datelike;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Kasa JSON (`{"system":{"get_sysinfo":{}}}`), over XOR or KLAP.
    Iot,
    /// Tapo / new Kasa JSON (`{"method":"get_device_info"}`), over KLAP or AES.
    Smart,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Emeter {
    pub power: Option<f64>,
    pub voltage: Option<f64>,
    pub current: Option<f64>,
    /// kWh.
    pub today: Option<f64>,
    /// kWh.
    pub total: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Child {
    /// Full child id (IOT context / SMART `device_id`).
    pub id: String,
    /// Short stable suffix for unique ids.
    pub suffix: String,
    pub name: String,
    pub on: bool,
    pub emeter: Option<Emeter>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub family: Family,
    pub name: String,
    pub model: String,
    pub mac: String,
    pub fw: Option<String>,
    pub hw: Option<String>,
    pub device_id: String,
    pub on: bool,
    /// Some for bulbs, light strips and dimmers.
    pub caps: Option<LightCaps>,
    pub light: LightState,
    /// IOT light strip (`smartlife.iot.lightStrip`).
    pub strip: bool,
    /// IOT wall dimmer (`smartlife.iot.dimmer`).
    pub dimmer: bool,
    /// LED indicator on (IOT plugs).
    pub led: Option<bool>,
    pub has_emeter: bool,
    pub emeter: Option<Emeter>,
    pub children: Vec<Child>,
    /// Some for Tapo hubs (H100 / H200 / H500): siren, firmware, sub-GHz children.
    pub hub: Option<super::hub::HubInfo>,
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}
fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}
fn truthy(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0)
}

/// Color-temperature range by model (python-kasa's table, condensed).
fn kelvin_range(model: &str) -> (u32, u32) {
    let m = model.to_uppercase();
    if ["LB130", "KL130", "KL430", "LB230"].iter().any(|p| m.starts_with(p)) {
        (2500, 9000)
    } else if ["KL125", "KL135", "KL4", "L5", "L6", "L9"].iter().any(|p| m.starts_with(p)) {
        (2500, 6500)
    } else {
        (2700, 6500)
    }
}

fn caps_for(color: bool, ct: bool, dimmable: bool, k: (u32, u32)) -> LightCaps {
    let mut modes = vec![];
    if ct {
        modes.push("color_temp");
    }
    if color {
        modes.push("hs");
    }
    if modes.is_empty() {
        modes.push(if dimmable { "brightness" } else { "onoff" });
    }
    LightCaps::new(&modes).kelvin(k.0, k.1).transition()
}

/// Light state from IOT `light_state` / SMART device info (brightness in %).
fn light_state(on: bool, v: &Value) -> LightState {
    let ct = f(v, "color_temp").unwrap_or(0.0);
    let hs = f(v, "hue").map(|h| (h, f(v, "saturation").unwrap_or(0.0)));
    LightState {
        on,
        brightness: f(v, "brightness").map(pct_to_255),
        mode: if ct > 0.0 {
            Some("color_temp")
        } else if hs.is_some() {
            Some("hs")
        } else {
            None
        },
        hs: hs.filter(|_| ct <= 0.0),
        kelvin: (ct > 0.0).then_some(ct as u32),
        ..Default::default()
    }
}

// ---------------------------------------------------------------- IOT

pub fn parse_iot(sys: &Value) -> Info {
    let model = s(sys, "model").unwrap_or_else(|| "Kasa".into());
    let device_id = s(sys, "deviceId").unwrap_or_default();
    let mac = s(sys, "mac").or_else(|| s(sys, "mic_mac")).or_else(|| s(sys, "ethernet_mac")).unwrap_or_default();
    let kind = s(sys, "type").or_else(|| s(sys, "mic_type")).unwrap_or_default().to_uppercase();
    let (mut caps, mut light, mut on) = (None, LightState::default(), truthy(&sys["relay_state"]));
    let strip = model.to_uppercase().starts_with("KL4");
    let mut dimmer = false;
    if kind.contains("BULB") || sys.get("light_state").is_some() {
        let ls = &sys["light_state"];
        on = truthy(&ls["on_off"]);
        let vals = if on { ls } else { ls.get("dft_on_state").unwrap_or(ls) };
        caps =
            Some(caps_for(truthy(&sys["is_color"]), truthy(&sys["is_variable_color_temp"]), sys.get("is_dimmable").is_none_or(truthy), kelvin_range(&model)));
        light = light_state(on, vals);
    } else if sys.get("brightness").is_some() {
        dimmer = true;
        caps = Some(LightCaps::new(&["brightness"]));
        light = LightState { on, brightness: f(sys, "brightness").map(pct_to_255), ..Default::default() };
    }
    let children = sys["children"]
        .as_array()
        .map(|cs| {
            cs.iter()
                .enumerate()
                .map(|(i, c)| {
                    let raw = s(c, "id").unwrap_or_else(|| format!("{i:02}"));
                    let id = if raw.starts_with(&device_id) { raw.clone() } else { format!("{device_id}{raw}") };
                    let suffix = id[id.len().saturating_sub(2)..].to_owned();
                    Child { name: s(c, "alias").unwrap_or_else(|| format!("Socket {}", i + 1)), on: truthy(&c["state"]), id, suffix, emeter: None }
                })
                .collect()
        })
        .unwrap_or_default();
    Info {
        family: Family::Iot,
        name: s(sys, "alias").unwrap_or_else(|| model.clone()),
        fw: s(sys, "sw_ver"),
        hw: s(sys, "hw_ver"),
        device_id,
        on,
        caps,
        light,
        strip,
        dimmer,
        led: sys.get("led_off").map(|v| !truthy(v)),
        has_emeter: s(sys, "feature").is_some_and(|f| f.contains("ENE")),
        emeter: None,
        children,
        hub: None,
        model,
        mac,
    }
}

/// `emeter` module reply (`get_realtime` + `get_daystat`); both unit styles.
pub fn parse_iot_emeter(m: &Value, day: u32) -> Emeter {
    let rt = &m["get_realtime"];
    let pick = |a: &str, b: &str, div: f64| f(rt, a).or_else(|| f(rt, b).map(|x| x / div));
    let today = m
        .pointer("/get_daystat/day_list")
        .and_then(Value::as_array)
        .and_then(|l| l.iter().find(|d| d["day"].as_u64() == Some(day as u64)))
        .map(|d| f(d, "energy").unwrap_or_else(|| f(d, "energy_wh").unwrap_or(0.0) / 1000.0));
    let has_day = m.pointer("/get_daystat/day_list").is_some();
    Emeter {
        power: pick("power", "power_mw", 1000.0),
        voltage: pick("voltage", "voltage_mv", 1000.0),
        current: pick("current", "current_ma", 1000.0),
        total: pick("total", "total_wh", 1000.0),
        today: today.or(has_day.then_some(0.0)),
    }
}

/// Check every `module.method.err_code` of an IOT reply.
pub fn iot_check(v: &Value) -> Result<()> {
    for (module, m) in v.as_object().into_iter().flatten() {
        for (method, r) in m.as_object().into_iter().flatten() {
            if let Some(c) = r.get("err_code").and_then(Value::as_i64).filter(|c| *c != 0) {
                bail!("{module}.{method}: error {c} {}", r["err_msg"].as_str().unwrap_or(""));
            }
        }
    }
    Ok(())
}

fn emeter_req(ctx: Option<&str>, now: &chrono::DateTime<chrono_tz::Tz>) -> Value {
    let mut r = json!({"emeter": {"get_realtime": {}, "get_daystat": {"year": now.year(), "month": now.month()}}});
    if let Some(id) = ctx {
        r["context"] = json!({"child_ids": [id]});
    }
    r
}

// ---------------------------------------------------------------- SMART

pub fn parse_smart(i: &Value) -> Info {
    let model = s(i, "model").unwrap_or_else(|| "Tapo".into());
    let kind = s(i, "type").unwrap_or_default().to_uppercase();
    let on = truthy(&i["device_on"]);
    let (mut caps, mut light) = (None, LightState::default());
    if kind.contains("BULB") || i.get("brightness").is_some() {
        let k = i["color_temp_range"]
            .as_array()
            .and_then(|r| Some((r.first()?.as_u64()? as u32, r.get(1)?.as_u64()? as u32)))
            .unwrap_or_else(|| kelvin_range(&model));
        caps = Some(caps_for(i.get("hue").is_some(), i.get("color_temp").is_some() || i.get("color_temp_range").is_some(), true, k));
        light = light_state(on, i);
    }
    Info {
        family: Family::Smart,
        name: s(i, "nickname").and_then(|n| b64_decode_str(&n)).filter(|n| !n.is_empty()).unwrap_or_else(|| model.clone()),
        mac: s(i, "mac").unwrap_or_default(),
        fw: s(i, "fw_ver"),
        hw: s(i, "hw_ver"),
        device_id: s(i, "device_id").unwrap_or_default(),
        on,
        caps,
        light,
        strip: false,
        dimmer: false,
        led: None,
        has_emeter: false,
        emeter: None,
        children: vec![],
        hub: super::hub::is_hub(i).then(Default::default),
        model,
    }
}

/// `get_energy_usage` (+ optional `get_emeter_data`) → Emeter.
pub fn parse_smart_energy(usage: &Value, data: Option<&Value>) -> Emeter {
    let d = data.unwrap_or(&Value::Null);
    Emeter {
        power: f(d, "power_mw").or_else(|| f(usage, "current_power")).map(|mw| mw / 1000.0),
        voltage: f(d, "voltage_mv").map(|x| x / 1000.0),
        current: f(d, "current_ma").map(|x| x / 1000.0),
        today: f(usage, "today_energy").map(|wh| wh / 1000.0),
        total: f(d, "energy_wh").map(|wh| wh / 1000.0),
    }
}

pub fn parse_smart_children(list: &Value) -> Vec<Child> {
    list["child_device_list"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, c)| {
            let id = s(c, "device_id").unwrap_or_default();
            let pos = c["position"].as_u64().unwrap_or(i as u64 + 1);
            Child {
                suffix: format!("{pos:02}"),
                name: s(c, "nickname").and_then(|n| b64_decode_str(&n)).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Socket {pos}")),
                on: truthy(&c["device_on"]),
                id,
                emeter: None,
            }
        })
        .collect()
}

pub fn smart_req(method: &str, params: Value) -> Value {
    let mut r = json!({"method": method, "request_time_milis": now_ms()});
    if !params.is_null() {
        r["params"] = params;
    }
    r
}

pub async fn smart(t: &Transport, method: &str, params: Value) -> Result<Value> {
    let r = t.query(&smart_req(method, params)).await?;
    match r["error_code"].as_i64() {
        Some(0) | None if r.is_object() => Ok(r.get("result").cloned().unwrap_or(Value::Null)),
        c => bail!("{method}: device error {}", c.map_or("?".into(), |c| c.to_string())),
    }
}

// ---------------------------------------------------------------- fetch

/// Detect IOT vs SMART JSON on a KLAP transport (XOR is always IOT, AES always SMART).
pub async fn detect_family(t: &Transport) -> Family {
    use super::protocol::Proto;
    match t.proto {
        Proto::Xor => Family::Iot,
        Proto::Aes => Family::Smart,
        Proto::Klap => match t.query(&json!({"system": {"get_sysinfo": {}}})).await {
            Ok(v) if v.pointer("/system/get_sysinfo").is_some() => Family::Iot,
            _ => Family::Smart,
        },
    }
}

/// Poll the device. `prev` = last snapshot (None on first fetch: probes energy / children).
/// `now` is the hub's local time (the device's day/month energy stats follow it).
pub async fn fetch(t: &Transport, family: Family, prev: Option<&Info>, now: chrono::DateTime<chrono_tz::Tz>) -> Result<Info> {
    let day = now.day();
    match family {
        Family::Iot => {
            let r = t.query(&json!({"system": {"get_sysinfo": {}}})).await?;
            let Some(sys) = r.pointer("/system/get_sysinfo") else { bail!("no sysinfo in reply") };
            let mut info = parse_iot(sys);
            if info.has_emeter {
                if info.children.is_empty() {
                    let e = t.query(&emeter_req(None, &now)).await?;
                    info.emeter = Some(parse_iot_emeter(&e["emeter"], day));
                } else {
                    for c in &mut info.children {
                        let e = t.query(&emeter_req(Some(&c.id), &now)).await?;
                        c.emeter = Some(parse_iot_emeter(&e["emeter"], day));
                    }
                }
            }
            Ok(info)
        }
        Family::Smart => {
            if prev.is_some_and(|p| p.hub.is_some()) {
                return super::hub::fetch(t, prev).await;
            }
            let mut info = parse_smart(&smart(t, "get_device_info", Value::Null).await?);
            if info.hub.is_some() {
                return super::hub::fetch(t, None).await;
            }
            let probe = prev.is_none();
            if probe || prev.is_some_and(|p| p.has_emeter) {
                match smart(t, "get_energy_usage", Value::Null).await {
                    Ok(u) => {
                        let d = smart(t, "get_emeter_data", Value::Null).await.ok();
                        info.has_emeter = true;
                        info.emeter = Some(parse_smart_energy(&u, d.as_ref()));
                    }
                    Err(e) if !probe => return Err(e),
                    Err(_) => {}
                }
            }
            if probe || prev.is_some_and(|p| !p.children.is_empty()) {
                match smart(t, "get_child_device_list", Value::Null).await {
                    Ok(l) => info.children = parse_smart_children(&l),
                    Err(e) if !probe => return Err(e),
                    Err(_) => {}
                }
            }
            Ok(info)
        }
    }
}

// ---------------------------------------------------------------- commands

/// What a service call targets.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Main,
    Led,
    Child(String),
    /// Hub siren (`play_alarm` / `stop_alarm`).
    Siren,
    /// Hub firmware `update` entity.
    Firmware,
    /// A hub's sub-GHz child (device id).
    HubChild(String, super::hub::ChildCmd),
}

/// Build the request for a service call, and apply it optimistically to `info`.
pub fn command(info: &mut Info, target: &Target, service: &str, data: &Map<String, Value>) -> Result<Value> {
    if matches!(target, Target::Siren | Target::HubChild(..)) {
        let h = info.hub.as_mut().ok_or_else(|| anyhow::anyhow!("not a hub"))?;
        return super::hub::command(h, target, service, data);
    }
    let on = match service {
        "turn_on" => true,
        "turn_off" => false,
        other => bail!("{other} is not supported by TP-Link devices"),
    };
    let iot = info.family == Family::Iot;
    match target {
        Target::Siren | Target::HubChild(..) | Target::Firmware => bail!("not supported"),
        Target::Led => {
            if !iot {
                bail!("LED control is not supported on this device");
            }
            info.led = Some(on);
            Ok(json!({"system": {"set_led_off": {"off": u8::from(!on)}}}))
        }
        Target::Child(id) => {
            let c = info.children.iter_mut().find(|c| &c.id == id).ok_or_else(|| anyhow::anyhow!("unknown socket {id}"))?;
            c.on = on;
            Ok(if iot {
                json!({"context": {"child_ids": [id]}, "system": {"set_relay_state": {"state": u8::from(on)}}})
            } else {
                smart_req("control_child", json!({"device_id": id, "requestData": {"method": "set_device_info", "params": {"device_on": on}}}))
            })
        }
        Target::Main if info.caps.is_none() => {
            info.on = on;
            Ok(if iot { json!({"system": {"set_relay_state": {"state": u8::from(on)}}}) } else { smart_req("set_device_info", json!({"device_on": on})) })
        }
        Target::Main => {
            let cmd = LightCmd::parse(service, data, info.light.brightness)?;
            let caps = info.caps.clone().unwrap_or_default();
            let (hs, kelvin) = (cmd.hs.filter(|_| caps.modes.contains(&"hs")), cmd.kelvin.filter(|_| caps.modes.contains(&"color_temp")));
            // Optimistic state.
            info.on = cmd.on;
            info.light.on = cmd.on;
            if cmd.on {
                if cmd.brightness.is_some() {
                    info.light.brightness = cmd.brightness;
                }
                if let Some(hs) = hs {
                    (info.light.hs, info.light.kelvin, info.light.mode) = (Some(hs), None, Some("hs"));
                } else if let Some(k) = kelvin {
                    (info.light.hs, info.light.kelvin, info.light.mode) =
                        (None, Some(crate::integrations::clamp_between(k, caps.min_kelvin, caps.max_kelvin)), Some("color_temp"));
                }
            }
            let mut p = Map::new();
            if let Some(b) = cmd.brightness_pct().filter(|_| cmd.on) {
                p.insert("brightness".into(), json!(b));
            }
            if let (Some((h, s)), true) = (hs, cmd.on) {
                p.insert("hue".into(), json!(h.round() as u32));
                p.insert("saturation".into(), json!(s.round() as u32));
                p.insert("color_temp".into(), json!(0));
            } else if let (Some(k), true) = (kelvin, cmd.on) {
                p.insert("color_temp".into(), json!(crate::integrations::clamp_between(k, caps.min_kelvin, caps.max_kelvin)));
            }
            if !iot {
                p.insert("device_on".into(), json!(cmd.on));
                return Ok(smart_req("set_device_info", Value::Object(p)));
            }
            if info.dimmer {
                let mut r = json!({"system": {"set_relay_state": {"state": u8::from(cmd.on)}}});
                if let Some(b) = p.get("brightness") {
                    r["smartlife.iot.dimmer"] = json!({"set_brightness": {"brightness": b}});
                }
                return Ok(r);
            }
            p.insert("on_off".into(), json!(u8::from(cmd.on)));
            if cmd.on {
                p.insert("ignore_default".into(), json!(u8::from(!cmd.is_plain_on())));
            }
            if let Some(t) = cmd.transition {
                p.insert("transition_period".into(), json!((t * 1000.0).round() as u64));
            }
            let (svc, method) = if info.strip {
                ("smartlife.iot.lightStrip", "set_light_state")
            } else {
                ("smartlife.iot.smartbulb.lightingservice", "transition_light_state")
            };
            Ok(json!({svc: {method: p}}))
        }
    }
}

// ---------------------------------------------------------------- readings

/// One entity's state, keyed stably within the device.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// `main`, `led`, `power`, `child_01`, `child_01_power` …
    pub key: String,
    pub domain: &'static str,
    pub name: String,
    pub state: String,
    pub attrs: Attributes,
    pub target: Option<Target>,
    /// Hub child device id this entity belongs to (None = the device itself).
    pub child: Option<String>,
}

fn onoff(b: bool) -> String {
    (if b { "on" } else { "off" }).into()
}

fn energy_readings(out: &mut Vec<Reading>, prefix: &str, name: &str, e: &Emeter) {
    let items = [
        ("power", "Current consumption", e.power, "power", 1),
        ("today", "Today's consumption", e.today, "energy", 3),
        ("total", "Total consumption", e.total, "energy", 3),
        ("voltage", "Voltage", e.voltage, "voltage", 1),
        ("current", "Current", e.current, "current", 2),
    ];
    for (key, label, v, kind, digits) in items {
        if let Some(v) = v {
            out.push(Reading {
                key: format!("{prefix}{key}"),
                domain: "sensor",
                name: format!("{name} {label}"),
                state: num_str(v, digits),
                attrs: sensor_attrs(kind),
                target: None,
                child: None,
            });
        }
    }
}

pub fn readings(info: &Info, dev_name: &str) -> Vec<Reading> {
    if let Some(h) = &info.hub {
        return super::hub::readings(info, h, dev_name);
    }
    let mut out = vec![];
    if info.children.is_empty() {
        let (domain, attrs) = match &info.caps {
            Some(c) => ("light", light_attrs(c, &LightState { on: info.on, ..info.light.clone() })),
            None => ("switch", Attributes::new()),
        };
        out.push(Reading { key: "main".into(), domain, name: dev_name.into(), state: onoff(info.on), attrs, target: Some(Target::Main), child: None });
    }
    if let Some(led) = info.led {
        let mut a = Attributes::new();
        a.insert("entity_category".into(), json!("config"));
        a.insert("icon".into(), json!("mdi:led-outline"));
        out.push(Reading {
            key: "led".into(),
            domain: "switch",
            name: format!("{dev_name} LED"),
            state: onoff(led),
            attrs: a,
            target: Some(Target::Led),
            child: None,
        });
    }
    if let Some(e) = &info.emeter {
        energy_readings(&mut out, "", dev_name, e);
    }
    for c in &info.children {
        let key = format!("child_{}", c.suffix);
        out.push(Reading {
            key: key.clone(),
            domain: "switch",
            name: c.name.clone(),
            state: onoff(c.on),
            attrs: Attributes::new(),
            target: Some(Target::Child(c.id.clone())),
            child: None,
        });
        if let Some(e) = &c.emeter {
            energy_readings(&mut out, &format!("{key}_"), &c.name, e);
        }
    }
    out
}
