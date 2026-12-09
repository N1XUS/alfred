//! Condition evaluation.

use super::model::{parse_duration, parse_time, signed_duration};
use crate::core::{value_to_list, Hub};
use crate::template;
use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, NaiveTime, Utc};
use serde_json::{Map, Value};
use std::sync::Arc;

pub fn check_all(hub: &Arc<Hub>, conds: &[Value], vars: &Map<String, Value>) -> Result<bool> {
    for c in conds {
        if !check(hub, c, vars)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn check(hub: &Arc<Hub>, c: &Value, vars: &Map<String, Value>) -> Result<bool> {
    if let Some(t) = c.as_str() {
        return template::render_bool(hub, t, vars);
    }
    let o = c.as_object().ok_or_else(|| anyhow!("condition must be an object"))?;
    let kind = o.get("condition").and_then(Value::as_str).unwrap_or("");
    let subs = || o.get("conditions").and_then(Value::as_array).cloned().unwrap_or_default();
    match kind {
        "and" => check_all(hub, &subs(), vars),
        "or" => {
            for s in subs() {
                if check(hub, &s, vars)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        "not" => {
            for s in subs() {
                if check(hub, &s, vars)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        "template" => template::render_bool(hub, o.get("value_template").and_then(Value::as_str).unwrap_or(""), vars),
        "state" => state_cond(hub, o),
        "numeric_state" => numeric_cond(hub, o, vars),
        "time" => time_cond(hub, o),
        "sun" => sun_cond(hub, o),
        "trigger" => {
            let want = value_to_list(o.get("id").unwrap_or(&Value::Null));
            let got = vars.get("trigger").and_then(|t| t.get("id")).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()));
            Ok(got.is_some_and(|g| want.contains(&g)))
        }
        "learned" => crate::learning::check_condition(hub, o),
        "device" => check(hub, &super::device::condition(o)?, vars),
        "zone" => {
            let zone = o.get("zone").and_then(Value::as_str).unwrap_or("zone.home");
            let zone_name = zone.strip_prefix("zone.").unwrap_or(zone);
            let ids = value_to_list(o.get("entity_id").unwrap_or(&Value::Null));
            let zs = hub.states.get(zone);
            Ok(ids.iter().all(|id| {
                hub.states.get(id).is_some_and(|s| match &zs {
                    Some(z) => crate::integrations::zone::in_zone(&s, z),
                    None => s.state == zone_name,
                })
            }))
        }
        other => bail!("unknown condition '{other}'"),
    }
}

fn state_cond(hub: &Arc<Hub>, o: &Map<String, Value>) -> Result<bool> {
    let ids = value_to_list(o.get("entity_id").unwrap_or(&Value::Null));
    let wanted: Vec<String> = match o.get("state") {
        Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Bool(b)) => vec![if *b { "on" } else { "off" }.into()],
        Some(v) => vec![v.to_string()],
        None => bail!("state condition needs 'state'"),
    };
    let attr = o.get("attribute").and_then(Value::as_str);
    let for_d = o.get("for").map(parse_duration).transpose()?;
    let match_any = o.get("match").and_then(Value::as_str) == Some("any");
    let mut results = ids.iter().map(|id| {
        let Some(s) = hub.states.get(id) else { return false };
        let cur = match attr {
            Some(a) => s.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).unwrap_or_default(),
            None => s.state.clone(),
        };
        // `state: sensor.other` compares against another entity's state.
        let ok = wanted.iter().any(|w| *w == cur || hub.states.get(w).is_some_and(|o| o.state == cur));
        let held = for_d.is_none_or(|d| Utc::now().signed_duration_since(s.last_changed).to_std().map(|x| x >= d).unwrap_or(false));
        ok && held
    });
    Ok(if match_any { results.any(|x| x) } else { results.all(|x| x) && !ids.is_empty() })
}

pub fn resolve_num(hub: &Arc<Hub>, v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok().or_else(|| hub.states.get(s)?.as_f64()),
        _ => None,
    }
}

fn numeric_cond(hub: &Arc<Hub>, o: &Map<String, Value>, vars: &Map<String, Value>) -> Result<bool> {
    let ids = value_to_list(o.get("entity_id").unwrap_or(&Value::Null));
    let attr = o.get("attribute").and_then(Value::as_str);
    let (above, below) = (resolve_num(hub, o.get("above")), resolve_num(hub, o.get("below")));
    for id in &ids {
        let Some(s) = hub.states.get(id) else { return Ok(false) };
        let v = if let Some(t) = o.get("value_template").and_then(Value::as_str) {
            let mut vv = vars.clone();
            vv.insert("state".into(), serde_json::to_value(&s)?);
            template::render(hub, t, &vv)?.trim().parse::<f64>().ok()
        } else {
            match attr {
                Some(a) => s.attr_f64(a),
                None => s.as_f64(),
            }
        };
        let Some(v) = v else { return Ok(false) };
        if above.is_some_and(|a| v <= a) || below.is_some_and(|b| v >= b) {
            return Ok(false);
        }
    }
    Ok(!ids.is_empty())
}

fn time_value(hub: &Arc<Hub>, v: &Value) -> Result<Option<NaiveTime>> {
    let s = v.as_str().ok_or_else(|| anyhow!("time must be a string"))?;
    if s.contains('.') {
        // input_datetime / sensor: state "HH:MM:SS" or ISO timestamp.
        let Some(st) = hub.states.get(s) else { return Ok(None) };
        if let Ok(t) = parse_time(&st.state) {
            return Ok(Some(t));
        }
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&st.state) {
            return Ok(Some(dt.with_timezone(&hub.core_config().tz()).time()));
        }
        return Ok(None);
    }
    Ok(Some(parse_time(s)?))
}

fn time_cond(hub: &Arc<Hub>, o: &Map<String, Value>) -> Result<bool> {
    let now = hub.now_local();
    if let Some(days) = o.get("weekday") {
        let today = match now.weekday() {
            chrono::Weekday::Mon => "mon",
            chrono::Weekday::Tue => "tue",
            chrono::Weekday::Wed => "wed",
            chrono::Weekday::Thu => "thu",
            chrono::Weekday::Fri => "fri",
            chrono::Weekday::Sat => "sat",
            chrono::Weekday::Sun => "sun",
        };
        if !value_to_list(days).iter().any(|d| d.eq_ignore_ascii_case(today)) {
            return Ok(false);
        }
    }
    let t = now.time();
    let after = o.get("after").map(|v| time_value(hub, v)).transpose()?.flatten();
    let before = o.get("before").map(|v| time_value(hub, v)).transpose()?.flatten();
    Ok(match (after, before) {
        (Some(a), Some(b)) if a <= b => t >= a && t < b,
        (Some(a), Some(b)) => t >= a || t < b, // wraps midnight
        (Some(a), None) => t >= a,
        (None, Some(b)) => t < b,
        (None, None) => true,
    })
}

/// Today's (local) sunrise/sunset derived from `sun.sun` next_* attributes.
fn todays_sun_event(hub: &Arc<Hub>, event: &str) -> Option<chrono::DateTime<Utc>> {
    let attr = if event == "sunrise" { "next_rising" } else { "next_setting" };
    let s = hub.states.get("sun.sun")?;
    let next = chrono::DateTime::parse_from_rfc3339(s.attributes.get(attr)?.as_str()?).ok()?.with_timezone(&Utc);
    let tz = hub.core_config().tz();
    let today = hub.now_local().date_naive();
    if next.with_timezone(&tz).date_naive() == today {
        Some(next)
    } else {
        // Already happened today: approximate with the next one minus a day.
        Some(next - chrono::Duration::days(1))
    }
}

fn sun_cond(hub: &Arc<Hub>, o: &Map<String, Value>) -> Result<bool> {
    let now = Utc::now();
    let check = |key: &str, off_key: &str, is_after: bool| -> Result<Option<bool>> {
        let Some(ev) = o.get(key).and_then(Value::as_str) else { return Ok(None) };
        let offset = o.get(off_key).map(signed_duration).transpose()?.unwrap_or_else(chrono::Duration::zero);
        let at = todays_sun_event(hub, ev).ok_or_else(|| anyhow!("sun.sun not available"))? + offset;
        Ok(Some(if is_after { now >= at } else { now < at }))
    };
    let after = check("after", "after_offset", true)?;
    let before = check("before", "before_offset", false)?;
    let night = o.get("after").and_then(Value::as_str) == Some("sunset") && o.get("before").and_then(Value::as_str) == Some("sunrise");
    Ok(match (after, before) {
        (Some(a), Some(b)) if night => a || b,
        (Some(a), Some(b)) => a && b,
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{storage::Storage, Context};
    use serde_json::json;

    fn hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        (Hub::new(s, d.path().to_owned()).unwrap(), d)
    }

    #[tokio::test]
    async fn state_and_numeric_conditions() {
        let (h, _d) = hub();
        h.states.set("light.a", "on", Default::default(), false, Context::new());
        h.states.set("sensor.t", "21.5", Default::default(), false, Context::new());
        h.states.set("sensor.limit", "20", Default::default(), false, Context::new());
        let v = Map::new();
        assert!(check(&h, &json!({"condition":"state","entity_id":"light.a","state":"on"}), &v).unwrap());
        assert!(!check(&h, &json!({"condition":"state","entity_id":"light.a","state":["off"]}), &v).unwrap());
        assert!(!check(&h, &json!({"condition":"state","entity_id":"light.a","state":"on","for":"00:10:00"}), &v).unwrap());
        assert!(check(&h, &json!({"condition":"numeric_state","entity_id":"sensor.t","above":"sensor.limit","below":25}), &v).unwrap());
        assert!(!check(&h, &json!({"condition":"numeric_state","entity_id":"sensor.t","above":22}), &v).unwrap());
        assert!(check(&h, &json!({"condition":"or","conditions":[{"condition":"state","entity_id":"light.a","state":"off"},"{{ true }}"]}), &v).unwrap());
        assert!(!check(&h, &json!({"condition":"not","conditions":["{{ true }}"]}), &v).unwrap());
    }

    #[tokio::test]
    async fn time_condition_wraps_midnight() {
        let (h, _d) = hub();
        let now = h.now_local().time();
        let a = (now - chrono::Duration::hours(1)).format("%H:%M:%S").to_string();
        let b = (now + chrono::Duration::hours(1)).format("%H:%M:%S").to_string();
        assert!(check(&h, &json!({"condition":"time","after":a,"before":b}), &Map::new()).unwrap());
        // inverted window (b..a) excludes now
        assert!(!check(&h, &json!({"condition":"time","after":b,"before":a}), &Map::new()).unwrap());
    }

    #[tokio::test]
    async fn trigger_id_condition() {
        let (h, _d) = hub();
        let mut v = Map::new();
        v.insert("trigger".into(), json!({"id": "motion"}));
        assert!(check(&h, &json!({"condition":"trigger","id":"motion"}), &v).unwrap());
        assert!(!check(&h, &json!({"condition":"trigger","id":["door"]}), &v).unwrap());
    }
}
