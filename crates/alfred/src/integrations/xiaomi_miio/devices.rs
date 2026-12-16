//! Device families: model detection, poll requests, status → entity
//! readings and HA service → miIO commands. Pure functions (no I/O).

use crate::core::{features, Attributes};
use crate::integrations::wifi_common::{num_str, sensor_attrs};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Plug {
    /// m1 / m3 / v2 / hmi205 / hmi206: `power` + `temperature`.
    Basic,
    /// hmi208: Basic + USB.
    Usb,
    /// v1: `on` / `usb_on`, `set_on` / `set_off`.
    V1,
    /// v3: `on` / `usb_on` / `wifi_led` + `get_power` load (×0.01 W).
    V3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hum {
    V1,
    Ca1,
    Cb1,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Family {
    Plug(Plug),
    /// Legacy `get_prop` purifiers; `idle`: has the Idle mode.
    Purifier {
        idle: bool,
    },
    /// MiOT purifiers sharing the 3H (mb3) spec.
    PurifierMiot,
    /// Roborock; index into [`FAN_TABLES`].
    Vacuum {
        fan: usize,
    },
    Humidifier(Hum),
}

pub const SUPPORTED: &str = "chuangmi.plug.{m1,m3,v1,v2,v3,hmi205,hmi206,hmi208}, zhimi.airpurifier.{m1,m2,v1,v2,v3,v5,v6,v7,ma1,ma2,mc1,mc2,sa1,sa2,pro} (legacy), zhimi.airpurifier.{ma4,mb3,va1,vb2} (MiOT), roborock.vacuum.* / rockrobo.vacuum.v1, zhimi.humidifier.{v1,ca1,cb1}";

pub fn detect(model: &str) -> Result<Family> {
    let m = model.trim().to_lowercase();
    let (prefix, suffix) = m.rsplit_once('.').unwrap_or((&m, ""));
    if m.starts_with("yeelink.") {
        bail!("{model} is a Yeelight lamp: add it with the Yeelight integration instead");
    }
    Ok(match (prefix, suffix) {
        ("chuangmi.plug", "m1" | "m3" | "v2" | "hmi205" | "hmi206") => Family::Plug(Plug::Basic),
        ("chuangmi.plug", "hmi208") => Family::Plug(Plug::Usb),
        ("chuangmi.plug", "v1") => Family::Plug(Plug::V1),
        ("chuangmi.plug", "v3") => Family::Plug(Plug::V3),
        ("zhimi.airpurifier", "m1" | "m2" | "v1") => Family::Purifier { idle: false },
        ("zhimi.airpurifier", "v2" | "v3" | "v5" | "v6" | "v7" | "ma1" | "ma2" | "mc1" | "mc2" | "sa1" | "sa2" | "pro") => Family::Purifier { idle: true },
        ("zhimi.airpurifier", "ma4" | "mb3" | "va1" | "vb2") => Family::PurifierMiot,
        ("rockrobo.vacuum", "v1") => Family::Vacuum { fan: 1 },
        ("roborock.vacuum", "s6") => Family::Vacuum { fan: 2 },
        ("roborock.vacuum", _) => Family::Vacuum { fan: 0 },
        ("zhimi.humidifier", "v1") => Family::Humidifier(Hum::V1),
        ("zhimi.humidifier", "ca1") => Family::Humidifier(Hum::Ca1),
        ("zhimi.humidifier", "cb1") => Family::Humidifier(Hum::Cb1),
        _ => bail!("model {model} is not supported by the Xiaomi Miio integration (supported: {SUPPORTED})"),
    })
}

impl Family {
    pub fn label(self) -> &'static str {
        match self {
            Family::Plug(_) => "Smart Plug",
            Family::Purifier { .. } | Family::PurifierMiot => "Air Purifier",
            Family::Vacuum { .. } => "Robot Vacuum",
            Family::Humidifier(_) => "Humidifier",
        }
    }

    fn props(self) -> &'static [&'static str] {
        match self {
            Family::Plug(Plug::Basic) => &["power", "temperature"],
            Family::Plug(Plug::Usb) => &["power", "temperature", "usb_on"],
            Family::Plug(Plug::V1) => &["on", "usb_on", "temperature"],
            Family::Plug(Plug::V3) => &["on", "usb_on", "temperature", "wifi_led"],
            Family::Purifier { .. } => &["power", "aqi", "humidity", "temp_dec", "mode", "favorite_level", "filter1_life"],
            Family::Humidifier(Hum::V1) => &["power", "humidity", "temp_dec", "mode", "limit_hum"],
            Family::Humidifier(Hum::Ca1) => &["power", "humidity", "temp_dec", "mode", "limit_hum", "depth"],
            Family::Humidifier(Hum::Cb1) => &["power", "humidity", "temperature", "mode", "limit_hum", "depth"],
            Family::PurifierMiot | Family::Vacuum { .. } => &[],
        }
    }

    /// Requests for one poll: (method, params).
    pub fn poll_requests(self) -> Vec<(&'static str, Value)> {
        match self {
            Family::PurifierMiot => {
                vec![("get_properties", Value::Array(MIOT_PURIFIER.iter().map(|(did, s, p)| json!({"did": did, "siid": s, "piid": p})).collect()))]
            }
            Family::Vacuum { .. } => vec![("get_status", json!([]))],
            Family::Plug(Plug::V3) => vec![("get_prop", json!(self.props())), ("get_power", json!([]))],
            _ => vec![("get_prop", json!(self.props()))],
        }
    }

    /// Normalise poll replies (same order as [`poll_requests`]) into a flat status map.
    pub fn parse(self, results: &[Value]) -> Result<Map<String, Value>> {
        let first = results.first().ok_or_else(|| anyhow!("no reply"))?;
        let mut st = Map::new();
        match self {
            Family::PurifierMiot => {
                for item in first.as_array().ok_or_else(|| anyhow!("get_properties: expected a list, got {first}"))? {
                    if let (Some(did), Some(0)) = (item["did"].as_str(), item["code"].as_i64()) {
                        st.insert(did.into(), item["value"].clone());
                    }
                }
            }
            Family::Vacuum { .. } => {
                let o = first.get(0).unwrap_or(first).as_object().ok_or_else(|| anyhow!("get_status: unexpected reply {first}"))?;
                st = o.clone();
            }
            _ => {
                let vals = first.as_array().ok_or_else(|| anyhow!("get_prop: expected a list, got {first}"))?;
                for (k, v) in self.props().iter().zip(vals) {
                    if !v.is_null() && v != "" {
                        st.insert((*k).into(), v.clone());
                    }
                }
                if let Some(p) = results.get(1).and_then(|r| r.get(0)).and_then(Value::as_f64) {
                    st.insert("load_power".into(), json!(p * 0.01));
                }
            }
        }
        if st.is_empty() {
            bail!("device returned no properties");
        }
        Ok(st)
    }
}

/// MiOT purifier (3H spec): did, siid, piid.
pub const MIOT_PURIFIER: [(&str, u8, u8); 7] =
    [("power", 2, 2), ("mode", 2, 5), ("humidity", 3, 7), ("aqi", 3, 6), ("temperature", 3, 8), ("filter1_life", 4, 3), ("favorite_level", 10, 10)];
const MIOT_MODES: [&str; 4] = ["Auto", "Silent", "Favorite", "Fan"];

/// Roborock fan speed presets (python-miio FanspeedV2 / V1 / V3).
pub const FAN_TABLES: [&[(&str, i64)]; 3] = [
    &[("Silent", 101), ("Standard", 102), ("Medium", 103), ("Turbo", 104), ("Gentle", 105), ("Auto", 106)],
    &[("Silent", 38), ("Standard", 60), ("Medium", 77), ("Turbo", 90)],
    &[("Silent", 38), ("Standard", 60), ("Medium", 75), ("Turbo", 100)],
];

/// Roborock state code → (status text, HA vacuum state).
pub fn vacuum_state(code: i64) -> (&'static str, &'static str) {
    match code {
        1 => ("Starting", "idle"),
        2 => ("Charger disconnected", "idle"),
        3 => ("Idle", "idle"),
        4 => ("Remote control active", "cleaning"),
        5 => ("Cleaning", "cleaning"),
        6 => ("Returning home", "returning"),
        7 => ("Manual mode", "cleaning"),
        8 => ("Charging", "docked"),
        9 => ("Charging problem", "error"),
        10 => ("Paused", "paused"),
        11 => ("Spot cleaning", "cleaning"),
        12 => ("Error", "error"),
        13 => ("Shutting down", "idle"),
        14 => ("Updating", "docked"),
        15 => ("Docking", "returning"),
        16 => ("Going to target", "cleaning"),
        17 => ("Zoned cleaning", "cleaning"),
        18 => ("Segment cleaning", "cleaning"),
        22 => ("Emptying the bin", "docked"),
        23 => ("Washing the mop", "docked"),
        26 => ("Going to wash the mop", "returning"),
        100 => ("Charging complete", "docked"),
        101 => ("Device offline", "error"),
        _ => ("Unknown", "idle"),
    }
}

/// One entity's view of the status.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub key: &'static str,
    pub domain: &'static str,
    /// Name suffix ("" = the device name itself).
    pub name: &'static str,
    pub state: String,
    pub attrs: Attributes,
}

fn on(v: Option<&Value>) -> Option<bool> {
    v.and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "on")).or_else(|| v.as_i64().map(|n| n != 0)))
}

fn onoff(b: bool) -> String {
    if b { "on" } else { "off" }.into()
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn purifier_modes(f: Family) -> Vec<&'static str> {
    match f {
        Family::PurifierMiot => MIOT_MODES.to_vec(),
        Family::Purifier { idle: true } => vec!["Auto", "Silent", "Favorite", "Idle"],
        _ => vec!["Auto", "Silent", "Favorite"],
    }
}

fn fav_max(f: Family) -> f64 {
    if f == Family::PurifierMiot {
        14.0
    } else {
        16.0
    }
}

fn hum_modes(h: Hum) -> Vec<&'static str> {
    if h == Hum::V1 {
        vec!["Silent", "Medium", "High"]
    } else {
        vec!["Silent", "Medium", "High", "Auto"]
    }
}

/// Current purifier preset as a display name.
fn purifier_mode(f: Family, st: &Map<String, Value>) -> Option<String> {
    match (f, &st.get("mode")) {
        (Family::PurifierMiot, Some(v)) => v.as_u64().and_then(|i| MIOT_MODES.get(i as usize)).map(|s| (*s).to_owned()),
        (_, Some(v)) => v.as_str().map(cap),
        _ => None,
    }
}

pub fn fan_speed_name(table: &[(&str, i64)], v: i64) -> String {
    table.iter().find(|x| x.1 == v).map(|x| x.0.to_owned()).unwrap_or_else(|| v.to_string())
}

pub fn readings(f: Family, st: &Map<String, Value>) -> Vec<Reading> {
    let mut out = vec![];
    let num = |k: &str| st.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let mut sens: Vec<Reading> = vec![];
    let mut sensor = |key: &'static str, name: &'static str, kind: &str, v: Option<f64>, digits: i32| {
        if let Some(v) = v {
            let mut a = sensor_attrs(kind);
            if key == "filter_life" {
                a.insert("icon".into(), json!("mdi:air-filter"));
            }
            sens.push(Reading { key, domain: "sensor", name, state: num_str(v, digits), attrs: a });
        }
    };
    match f {
        Family::Plug(p) => {
            sensor("temperature", "Temperature", "temperature", num("temperature"), 1);
            sensor("power", "Power", "power", num("load_power"), 1);
            let main = on(st.get(if matches!(p, Plug::V1 | Plug::V3) { "on" } else { "power" }));
            if let Some(b) = main {
                out.push(Reading {
                    key: "switch",
                    domain: "switch",
                    name: "",
                    state: onoff(b),
                    attrs: json!({"device_class": "outlet"}).as_object().cloned().unwrap_or_default(),
                });
            }
            if let Some(b) = on(st.get("usb_on")) {
                out.push(Reading { key: "usb", domain: "switch", name: "USB", state: onoff(b), attrs: Attributes::new() });
            }
        }
        Family::Purifier { .. } | Family::PurifierMiot => {
            sensor("pm25", "PM2.5", "pm25", num("aqi"), 0);
            sensor("humidity", "Humidity", "humidity", num("humidity"), 0);
            let t = if f == Family::PurifierMiot { num("temperature") } else { num("temp_dec").map(|t| t / 10.0) };
            sensor("temperature", "Temperature", "temperature", t, 1);
            sensor("filter_life", "Filter life", "percent", num("filter1_life"), 0);
            use features::fan as F;
            let mut a = Attributes::new();
            a.insert("supported_features".into(), json!(F::SET_SPEED | F::PRESET_MODE | F::TURN_ON | F::TURN_OFF));
            a.insert("preset_modes".into(), json!(purifier_modes(f)));
            a.insert("preset_mode".into(), json!(purifier_mode(f, st)));
            let max = fav_max(f);
            a.insert("percentage_step".into(), json!(100.0 / max));
            let is_on = on(st.get("power")).unwrap_or(false);
            let pct = num("favorite_level").map(|l| (l.clamp(0.0, max) * 100.0 / max).round() as i64);
            a.insert("percentage".into(), json!(if is_on { pct } else { Some(0) }));
            out.push(Reading { key: "fan", domain: "fan", name: "", state: onoff(is_on), attrs: a });
        }
        Family::Vacuum { fan } => {
            use features::vacuum as V;
            let code = num("state").unwrap_or(0.0) as i64;
            let (status, state) = vacuum_state(code);
            let table = FAN_TABLES[fan];
            let mut a = Attributes::new();
            a.insert("supported_features".into(), json!(V::START | V::PAUSE | V::STOP | V::RETURN_HOME | V::FAN_SPEED | V::BATTERY | V::LOCATE | V::STATE));
            a.insert("status".into(), json!(status));
            a.insert("fan_speed_list".into(), json!(table.iter().map(|x| x.0).collect::<Vec<_>>()));
            if let Some(b) = num("battery") {
                a.insert("battery_level".into(), json!(b as i64));
                a.insert("battery_icon".into(), json!(if state == "docked" { "mdi:battery-charging" } else { "mdi:battery" }));
            }
            if let Some(p) = num("fan_power") {
                a.insert("fan_speed".into(), json!(fan_speed_name(table, p as i64)));
            }
            if let Some(e) = num("error_code").filter(|e| *e != 0.0) {
                a.insert("error_code".into(), json!(e as i64));
            }
            if let Some(t) = num("clean_time") {
                a.insert("cleaning_time".into(), json!((t / 60.0).round() as i64));
            }
            if let Some(ar) = num("clean_area") {
                a.insert("cleaned_area".into(), json!((ar / 1e6 * 10.0).round() / 10.0));
            }
            let s = if code == 12 || num("error_code").unwrap_or(0.0) != 0.0 && state == "idle" { "error" } else { state };
            out.push(Reading { key: "vacuum", domain: "vacuum", name: "", state: s.into(), attrs: a });
            sensor("battery", "Battery", "battery", num("battery"), 0);
        }
        Family::Humidifier(h) => {
            let t = if h == Hum::Cb1 { num("temperature") } else { num("temp_dec").map(|t| t / 10.0) };
            sensor("temperature", "Temperature", "temperature", t, 1);
            sensor("humidity", "Humidity", "humidity", num("humidity"), 0);
            // depth 0-120 (127 = no tank).
            sensor("water_level", "Water level", "percent", num("depth").filter(|d| *d <= 120.0).map(|d| (d / 1.2).round()), 0);
            let mut a = Attributes::new();
            a.insert("device_class".into(), json!("humidifier"));
            a.insert("supported_features".into(), json!(features::humidifier::MODES));
            a.insert("min_humidity".into(), json!(30));
            a.insert("max_humidity".into(), json!(80));
            a.insert("available_modes".into(), json!(hum_modes(h)));
            a.insert("mode".into(), json!(st.get("mode").and_then(Value::as_str).map(cap)));
            a.insert("humidity".into(), json!(num("limit_hum").map(|x| x as i64)));
            a.insert("current_humidity".into(), json!(num("humidity").map(|x| x as i64)));
            out.push(Reading { key: "humidifier", domain: "humidifier", name: "", state: onoff(on(st.get("power")).unwrap_or(false)), attrs: a });
        }
    }
    out.extend(sens);
    out
}

/// miIO calls for an HA service on entity `key`, plus optimistic status patches.
pub type Plan = (Vec<(String, Value)>, Vec<(&'static str, Value)>);

fn arg_str<'a>(data: &'a Map<String, Value>, k: &str) -> Result<&'a str> {
    data.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("{k} is required"))
}

fn arg_num(data: &Map<String, Value>, k: &str) -> Option<f64> {
    data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())).filter(|f| f.is_finite())
}

fn pick<'a>(list: &[&'a str], want: &str, what: &str) -> Result<&'a str> {
    list.iter().find(|m| m.eq_ignore_ascii_case(want)).copied().ok_or_else(|| anyhow!("unknown {what} {want:?} (available: {})", list.join(", ")))
}

pub fn command(f: Family, key: &str, service: &str, data: &Map<String, Value>, st: &Map<String, Value>) -> Result<Plan> {
    let mut calls: Vec<(String, Value)> = vec![];
    let mut patch: Vec<(&'static str, Value)> = vec![];
    let mut call = |m: &str, p: Value| calls.push((m.to_owned(), p));
    let miot = |did: &str, value: Value| -> Value {
        let (_, s, p) = MIOT_PURIFIER.iter().find(|x| x.0 == did).copied().unwrap_or(("", 0, 0));
        json!([{"did": did, "siid": s, "piid": p, "value": value}])
    };
    match (f, key, service) {
        (Family::Plug(p), "switch", "turn_on" | "turn_off") => {
            let o = service == "turn_on";
            match p {
                Plug::V1 => call(if o { "set_on" } else { "set_off" }, json!([])),
                _ => call("set_power", json!([if o { "on" } else { "off" }])),
            }
            patch.push((if matches!(p, Plug::V1 | Plug::V3) { "on" } else { "power" }, json!(o)));
        }
        (Family::Plug(_), "usb", "turn_on" | "turn_off") => {
            let o = service == "turn_on";
            call(if o { "set_usb_on" } else { "set_usb_off" }, json!([]));
            patch.push(("usb_on", json!(o)));
        }
        (Family::Purifier { .. } | Family::PurifierMiot, "fan", _) => {
            let mt = f == Family::PurifierMiot;
            let is_on = on(st.get("power")).unwrap_or(false);
            let power = |o: bool| if mt { ("set_properties", miot("power", json!(o))) } else { ("set_power", json!([if o { "on" } else { "off" }])) };
            let mut preset = data.get("preset_mode").and_then(Value::as_str).map(str::to_owned);
            let mut pct = arg_num(data, "percentage");
            match service {
                "turn_on" => {}
                "turn_off" => {
                    let (m, p) = power(false);
                    call(m, p);
                    patch.push(("power", json!(false)));
                    return Ok((calls, patch));
                }
                "set_preset_mode" => preset = Some(arg_str(data, "preset_mode")?.to_owned()),
                "set_percentage" => pct = Some(arg_num(data, "percentage").ok_or_else(|| anyhow!("percentage is required"))?),
                s => bail!("fan.{s} is not supported by this purifier"),
            }
            if pct == Some(0.0) {
                let (m, p) = power(false);
                call(m, p);
                patch.push(("power", json!(false)));
                return Ok((calls, patch));
            }
            if !is_on || service == "turn_on" {
                let (m, p) = power(true);
                call(m, p);
                patch.push(("power", json!(true)));
            }
            if let Some(pc) = pct {
                let lvl = (pc.clamp(0.0, 100.0) * fav_max(f) / 100.0).round() as i64;
                if mt {
                    call("set_properties", miot("favorite_level", json!(lvl)));
                } else {
                    call("set_level_favorite", json!([lvl]));
                }
                patch.push(("favorite_level", json!(lvl)));
                preset.get_or_insert_with(|| "Favorite".into());
            }
            if let Some(pm) = preset {
                let modes = purifier_modes(f);
                let m = pick(&modes, &pm, "preset mode")?;
                if mt {
                    let i = MIOT_MODES.iter().position(|x| *x == m).unwrap_or(0);
                    call("set_properties", miot("mode", json!(i)));
                    patch.push(("mode", json!(i)));
                } else {
                    call("set_mode", json!([m.to_lowercase()]));
                    patch.push(("mode", json!(m.to_lowercase())));
                }
            }
        }
        (Family::Vacuum { fan }, "vacuum", s) => match s {
            "start" | "turn_on" => {
                call("app_start", json!([]));
                patch.push(("state", json!(5)));
            }
            "pause" => {
                call("app_pause", json!([]));
                patch.push(("state", json!(10)));
            }
            "stop" => {
                call("app_stop", json!([]));
                patch.push(("state", json!(3)));
            }
            "return_to_base" | "turn_off" => {
                call("app_stop", json!([]));
                call("app_charge", json!([]));
                patch.push(("state", json!(6)));
            }
            "locate" => call("find_me", json!([""])),
            "set_fan_speed" => {
                let want = data.get("fan_speed").ok_or_else(|| anyhow!("fan_speed is required"))?;
                let table = FAN_TABLES[fan];
                let v = match want.as_i64().or_else(|| want.as_str()?.trim().parse().ok()) {
                    Some(n) => n,
                    None => {
                        let w = want.as_str().unwrap_or_default();
                        table
                            .iter()
                            .find(|x| x.0.eq_ignore_ascii_case(w))
                            .map(|x| x.1)
                            .ok_or_else(|| anyhow!("unknown fan speed {w:?} (available: {})", table.iter().map(|x| x.0).collect::<Vec<_>>().join(", ")))?
                    }
                };
                call("set_custom_mode", json!([v]));
                patch.push(("fan_power", json!(v)));
            }
            s => bail!("vacuum.{s} is not supported"),
        },
        (Family::Humidifier(h), "humidifier", s) => match s {
            "turn_on" | "turn_off" => {
                call("set_power", json!([if s == "turn_on" { "on" } else { "off" }]));
                patch.push(("power", json!(s == "turn_on")));
            }
            "set_humidity" => {
                let v = arg_num(data, "humidity").ok_or_else(|| anyhow!("humidity is required"))?;
                if !(30.0..=80.0).contains(&v) {
                    bail!("humidity must be between 30 and 80");
                }
                call("set_limit_hum", json!([v.round() as i64]));
                patch.push(("limit_hum", json!(v.round() as i64)));
            }
            "set_mode" => {
                let modes = hum_modes(h);
                let m = pick(&modes, arg_str(data, "mode")?, "mode")?.to_lowercase();
                call("set_mode", json!([m]));
                patch.push(("mode", json!(m)));
            }
            s => bail!("humidifier.{s} is not supported"),
        },
        (_, k, s) => bail!("{s} is not supported for {k}"),
    }
    Ok((calls, patch))
}
