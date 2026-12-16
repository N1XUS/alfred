//! Turn a device's cloud DP schema (`GET /v1.1/devices/{id}/specifications`:
//! `functions` = writable, `status` = reported; each `{code, dp_id, type,
//! values}` with `values` a JSON string holding unit/min/max/scale/range)
//! into local device options. Uses Tuya's standard codes (`switch_led`,
//! `bright_value_v2`, `temp_set`, `cur_power`...) so the mapping matches the
//! actual device; anything unrecognised becomes a generic switch / sensor.
//! The result is stored in the entry, so operation stays local.

use serde_json::{json, Map, Value};

#[derive(Debug, Clone)]
pub struct SchemaDp {
    pub id: u64,
    pub code: String,
    pub ty: String,
    pub values: Value,
    pub writable: bool,
}

impl SchemaDp {
    fn scale(&self) -> f64 {
        10f64.powi(-(self.values["scale"].as_i64().unwrap_or(0) as i32))
    }
    fn num(&self, k: &str) -> Option<f64> {
        self.values[k].as_f64()
    }
    fn range(&self) -> Vec<String> {
        self.values["range"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
    }
}

/// Parse a specifications result.
pub fn parse(spec: &Value) -> Vec<SchemaDp> {
    let mut out: Vec<SchemaDp> = vec![];
    for (list, writable) in [("functions", true), ("status", false)] {
        for f in spec[list].as_array().into_iter().flatten() {
            let Some(id) = f["dp_id"].as_u64() else { continue };
            let values = match &f["values"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                v => v.clone(),
            };
            match out.iter_mut().find(|d| d.id == id) {
                Some(d) => d.writable |= writable,
                None => out.push(SchemaDp {
                    id,
                    code: f["code"].as_str().unwrap_or("").to_owned(),
                    ty: f["type"].as_str().unwrap_or("").to_owned(),
                    values,
                    writable,
                }),
            }
        }
    }
    out.sort_by_key(|d| d.id);
    out
}

/// Compact copy kept in the entry for reference (`dp_schema`).
pub fn compact(dps: &[SchemaDp]) -> Value {
    json!(dps.iter().map(|d| json!({"dp": d.id, "code": d.code, "type": d.ty, "values": d.values, "writable": d.writable})).collect::<Vec<_>>())
}

fn title(code: &str) -> String {
    let s = code.replace('_', " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => s,
    }
}

fn sensor_meta(d: &SchemaDp) -> (Option<&'static str>, Option<&'static str>, Option<&'static str>) {
    let c = d.code.as_str();
    match c {
        "cur_current" => (Some("mA"), Some("current"), None),
        "cur_power" => (Some("W"), Some("power"), None),
        "cur_voltage" => (Some("V"), Some("voltage"), None),
        "add_ele" => (Some("kWh"), Some("energy"), Some("total_increasing")),
        "battery_percentage" | "residual_electricity" | "va_battery" => (Some("%"), Some("battery"), None),
        _ if c.contains("humid") => (Some("%"), Some("humidity"), None),
        _ if c.contains("temp") && !c.contains("set") && !c.contains("calib") => (Some("°C"), Some("temperature"), None),
        _ => (None, None, None),
    }
}

fn sensor_entity(d: &SchemaDp) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("platform".into(), json!("sensor"));
    m.insert("dp".into(), json!(d.id));
    m.insert("name".into(), json!(title(&d.code)));
    m.insert("key".into(), json!(d.code));
    if d.ty == "Integer" {
        let sc = d.scale();
        if sc != 1.0 {
            m.insert("scale".into(), json!(sc));
        }
    }
    let (unit, class, state_class) = sensor_meta(d);
    let unit = unit.map(str::to_owned).or_else(|| d.values["unit"].as_str().filter(|u| !u.is_empty()).map(str::to_owned));
    if let Some(u) = unit {
        m.insert("unit".into(), json!(u));
    }
    if let Some(c) = class {
        m.insert("device_class".into(), json!(c));
    }
    if let Some(s) = state_class {
        m.insert("state_class".into(), json!(s));
    }
    m
}

/// Generic entity for a DP (None: not representable).
fn generic(d: &SchemaDp) -> Option<Map<String, Value>> {
    let mut m = match (d.ty.as_str(), d.writable) {
        ("Boolean", true) => json!({"platform": "switch", "dp": d.id, "name": title(&d.code), "key": d.code}).as_object().cloned()?,
        ("Boolean", false) => json!({"platform": "binary_sensor", "dp": d.id, "name": title(&d.code), "key": d.code}).as_object().cloned()?,
        ("Integer", _) | ("Enum", false) => sensor_entity(d),
        _ => return None,
    };
    if d.ty == "Enum" {
        m.remove("unit");
    }
    Some(m)
}

/// Guess HVAC mode mapping from a mode enum range.
fn hvac_modes(range: &[String]) -> Map<String, Value> {
    let mut m = Map::new();
    let pick = |cands: &[&str]| cands.iter().find(|c| range.iter().any(|r| r == *c)).map(|c| json!(c));
    if let Some(v) = pick(&["auto", "program", "smart"]) {
        m.insert("auto".into(), v);
    }
    if let Some(v) = pick(&["hot", "heat", "manual", "comfortable", "comfort", "holiday"]) {
        m.insert("heat".into(), v);
    }
    if let Some(v) = pick(&["cold", "cool"]) {
        m.insert("cool".into(), v);
    }
    if let Some(v) = pick(&["wind", "fan"]) {
        m.insert("fan_only".into(), v);
    }
    if let Some(v) = pick(&["wet", "dehumidify"]) {
        m.insert("dry".into(), v);
    }
    if m.is_empty() {
        if let Some(f) = range.first() {
            m.insert("heat".into(), json!(f));
        }
    }
    m
}

/// Device options (type + overrides + entities) derived from the schema.
pub fn options_from_schema(category: &str, dps: &[SchemaDp]) -> Option<Map<String, Value>> {
    if dps.is_empty() {
        return None;
    }
    let find = |codes: &[&str]| codes.iter().find_map(|c| dps.iter().find(|d| d.code == *c));
    let mut used: Vec<u64> = vec![];
    let mut take = |d: Option<&SchemaDp>| -> Value {
        match d {
            Some(d) => {
                used.push(d.id);
                json!(d.id)
            }
            None => Value::Null,
        }
    };
    let mut o = Map::new();
    if category == "wnykq" || dps.iter().any(|d| d.id == 201) {
        o.insert("type".into(), json!("ir"));
        o.insert("ir_sensors".into(), json!(false));
        if dps.iter().any(|d| d.id == 201) {
            o.insert("ir_layout".into(), json!("legacy"));
            used.extend([201, 202]);
        } else if dps.iter().any(|d| d.id == 1 && d.ty == "Enum") {
            o.insert("ir_layout".into(), json!("new"));
            used.extend([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]);
        }
    } else if let Some(sw) = find(&["switch_led", "switch_led_1"]) {
        let bri = find(&["bright_value_v2", "bright_value", "bright_value_1"]);
        let ct = find(&["temp_value_v2", "temp_value"]);
        let col = find(&["colour_data_v2", "colour_data"]);
        o.insert("type".into(), json!("light"));
        if let Some(b) = bri {
            o.insert("brightness_min".into(), json!(b.num("min").unwrap_or(10.0)));
            o.insert("brightness_max".into(), json!(b.num("max").unwrap_or(1000.0)));
        }
        if let Some(c) = ct {
            o.insert("color_temp_max".into(), json!(c.num("max").unwrap_or(1000.0)));
        }
        if let Some(m) = find(&["work_mode"]).filter(|m| !m.range().is_empty()) {
            o.insert("effect_list".into(), json!(m.range()));
        }
        if let Some(c) = col {
            o.insert("color_format".into(), json!(if c.code.ends_with("_v2") { "hsv12" } else { "rgb14" }));
        }
        o.insert("switch".into(), take(Some(sw)));
        o.insert("mode".into(), take(find(&["work_mode"])));
        o.insert("brightness".into(), take(bri));
        o.insert("color_temp".into(), take(ct));
        o.insert("color".into(), take(col));
    } else if let Some(ts) = find(&["temp_set", "temp_set_f"]) {
        let cur = find(&["temp_current", "temp_current_f"]);
        let mode = find(&["mode"]);
        let sc = ts.scale();
        o.insert("type".into(), json!("climate"));
        o.insert("temp_scale".into(), json!(sc));
        if let Some(c) = cur {
            o.insert("current_temp_scale".into(), json!(c.scale()));
        }
        if let (Some(mn), Some(mx)) = (ts.num("min"), ts.num("max")) {
            o.insert("min_temp".into(), json!(mn * sc));
            o.insert("max_temp".into(), json!(mx * sc));
        }
        if let Some(m) = mode {
            o.insert("hvac_modes".into(), Value::Object(hvac_modes(&m.range())));
            o.insert("preset_modes".into(), json!(m.range()));
        }
        o.insert("switch".into(), take(find(&["switch"])));
        o.insert("target_temperature".into(), take(Some(ts)));
        o.insert("current_temperature".into(), take(cur));
        o.insert("mode".into(), take(mode));
    } else if let (Some(ctl), Some(pos)) = (find(&["control", "mach_operate"]), find(&["percent_control", "position"])) {
        o.insert("type".into(), json!("cover"));
        let r = ctl.range();
        for (k, cands) in [("open_value", ["open", "FZ", "ZZ"]), ("close_value", ["close", "ZZ", "FZ"]), ("stop_value", ["stop", "STOP", "pause"])] {
            if let Some(v) = cands.iter().find(|c| r.iter().any(|x| x == *c)) {
                o.insert(k.into(), json!(v));
            }
        }
        o.insert("control".into(), take(Some(ctl)));
        o.insert("set_position".into(), take(Some(pos)));
        o.insert("position".into(), take(find(&["percent_state"]).or(Some(pos))));
    } else {
        o.insert("type".into(), json!("generic"));
    }
    let entities: Vec<Value> = dps.iter().filter(|d| !used.contains(&d.id)).filter_map(generic).map(Value::Object).collect();
    if !entities.is_empty() {
        o.insert("entities".into(), json!(entities));
    }
    Some(o)
}
