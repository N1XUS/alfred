//! Helpers: user-defined virtual entities (input_boolean, input_number,
//! input_select, input_text, input_button, input_datetime, counter). One config
//! entry per helper. Timers, schedules, groups … live in `helpers_ext`.

use super::demo::{fmt_num, virtual_owner};
use super::{FnOwner, Integration, Meta, SetupCtx};
use crate::core::{Attributes, Hub, ServiceCall};
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct Helpers;

const META: Meta = Meta::new("helpers", "Helper", "Toggles, numbers, dropdowns, text fields, buttons, dates/times and counters you can use in automations");

#[async_trait]
impl Integration for Helpers {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["type", "name"],
            "properties": {
                "type": { "type": "string", "title": "Type", "enum": ["input_boolean", "input_number", "input_select", "input_text", "input_button", "input_datetime", "counter"] },
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "min": { "type": "number", "title": "Minimum (number)", "default": 0 },
                "max": { "type": "number", "title": "Maximum (number)", "default": 100 },
                "step": { "type": "number", "title": "Step (number/counter)", "default": 1 },
                "unit": { "type": "string", "title": "Unit (number)" },
                "options": { "type": "string", "title": "Options, comma separated (select)" },
                "has_date": { "type": "boolean", "title": "Date (date/time)", "default": true, "x-visible": { "type": ["input_datetime"] } },
                "has_time": { "type": "boolean", "title": "Time (date/time)", "default": true, "x-visible": { "type": ["input_datetime"] } },
                "initial": { "type": "string", "title": "Initial value" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let ty = ctx.opt_str("type").unwrap_or_default();
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(name));
        if let Some(i) = ctx.opt_str("icon") {
            a.insert("icon".into(), json!(i));
        }
        let initial = ctx.opt_str("initial");
        let (state, owner): (String, Arc<dyn crate::core::EntityOwner>) = match ty.as_str() {
            "input_boolean" => (if initial.as_deref() == Some("on") { "on" } else { "off" }.into(), virtual_owner("helpers")),
            "input_number" => {
                let (min, max, step) = (ctx.opt_f64("min").unwrap_or(0.0), ctx.opt_f64("max").unwrap_or(100.0), ctx.opt_f64("step").unwrap_or(1.0));
                a.insert("min".into(), json!(min));
                a.insert("max".into(), json!(max));
                a.insert("step".into(), json!(step));
                a.insert("mode".into(), json!("slider"));
                if let Some(u) = ctx.opt_str("unit") {
                    a.insert("unit_of_measurement".into(), json!(u));
                }
                (initial.unwrap_or_else(|| fmt_num(min)), virtual_owner("helpers"))
            }
            "input_select" => {
                let opts: Vec<String> = ctx.opt_str("options").unwrap_or_default().split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                if opts.is_empty() {
                    bail!("select helper needs options");
                }
                let first = initial.filter(|i| opts.contains(i)).unwrap_or_else(|| opts[0].clone());
                a.insert("options".into(), json!(opts));
                (first, virtual_owner("helpers"))
            }
            "input_text" => (initial.unwrap_or_default(), virtual_owner("helpers")),
            "input_button" => ("unknown".into(), virtual_owner("helpers")),
            "input_datetime" => {
                let (has_date, has_time) = (ctx.opt_bool("has_date").unwrap_or(true), ctx.opt_bool("has_time").unwrap_or(true));
                if !has_date && !has_time {
                    bail!("a date/time helper needs a date, a time or both");
                }
                a.insert("has_date".into(), json!(has_date));
                a.insert("has_time".into(), json!(has_time));
                a.insert("editable".into(), json!(true));
                let tz = ctx.hub.core_config().tz();
                let init = initial.as_deref().map(parse_datetime_value).transpose()?;
                let dt = init.unwrap_or_else(|| {
                    let midnight = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).unwrap_or_default();
                    if has_date {
                        chrono::Utc::now().with_timezone(&tz).date_naive().and_hms_opt(0, 0, 0).unwrap_or(midnight)
                    } else {
                        midnight
                    }
                });
                datetime_attrs(&mut a, dt, has_date, has_time, tz);
                (format_datetime(dt, has_date, has_time), Arc::new(FnOwner { name: "helpers_datetime".into(), f: datetime_service }))
            }
            "counter" => {
                let step = ctx.opt_f64("step").unwrap_or(1.0);
                a.insert("step".into(), json!(step));
                let init: f64 = initial.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                a.insert("initial".into(), json!(init));
                (fmt_num(init), Arc::new(FnOwner { name: "helpers_counter".into(), f: counter_service }))
            }
            other => bail!("unknown helper type '{other}'"),
        };
        let id = ctx.add_entity("helper", &ty, &name, None, None, Some(owner));
        // Keep restored value across restarts.
        let st = ctx.hub.states.get(&id).filter(|s| !s.is_unavailable()).map(|s| s.state).unwrap_or(state);
        if ty == "input_datetime" {
            // Derived attributes follow the restored value.
            let (hd, ht) = (a.get("has_date") == Some(&json!(true)), a.get("has_time") == Some(&json!(true)));
            if let Ok(dt) = parse_datetime_value(&st) {
                datetime_attrs(&mut a, dt, hd, ht, ctx.hub.core_config().tz());
            }
        }
        ctx.hub.set_state(&id, &st, a, Default::default());
        Ok(())
    }
}

async fn counter_service(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    for id in &call.entity_ids {
        let Some(s) = hub.states.get(id) else { continue };
        let v = s.as_f64().unwrap_or(0.0);
        let step = s.attr_f64("step").unwrap_or(1.0);
        let nv = match call.service.as_str() {
            "increment" => v + step,
            "decrement" => v - step,
            "reset" => s.attr_f64("initial").unwrap_or(0.0),
            "set_value" => call.get_f64("value").unwrap_or(v),
            other => bail!("counter.{other} not supported"),
        };
        hub.set_state(id, &fmt_num(nv), s.attributes.clone(), call.context.clone());
    }
    Ok(Value::Null)
}

/// Parse an input_datetime value: `YYYY-MM-DD HH:MM:SS`, `YYYY-MM-DD` or `HH:MM[:SS]`.
pub fn parse_datetime_value(v: &str) -> Result<chrono::NaiveDateTime> {
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
    let v = v.trim();
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap_or_default();
    let time = |t: &str| NaiveTime::parse_from_str(t, "%H:%M:%S").or_else(|_| NaiveTime::parse_from_str(t, "%H:%M"));
    let dt = if let Ok(d) = NaiveDateTime::parse_from_str(v, "%Y-%m-%d %H:%M:%S").or_else(|_| NaiveDateTime::parse_from_str(v, "%Y-%m-%dT%H:%M:%S")) {
        d
    } else if let Ok(d) = NaiveDate::parse_from_str(v, "%Y-%m-%d") {
        d.and_hms_opt(0, 0, 0).unwrap_or_default()
    } else if let Ok(t) = time(v) {
        epoch.and_time(t)
    } else {
        bail!("invalid date/time '{v}'");
    };
    Ok(dt)
}

fn format_datetime(dt: chrono::NaiveDateTime, has_date: bool, has_time: bool) -> String {
    match (has_date, has_time) {
        (true, true) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        (true, false) => dt.format("%Y-%m-%d").to_string(),
        _ => dt.format("%H:%M:%S").to_string(),
    }
}

/// HA's input_datetime attributes: year … second and `timestamp` (local epoch
/// seconds; seconds since midnight for a time-only helper).
fn datetime_attrs(a: &mut Attributes, dt: chrono::NaiveDateTime, has_date: bool, has_time: bool, tz: chrono_tz::Tz) {
    use chrono::{Datelike, TimeZone, Timelike};
    for k in ["year", "month", "day", "hour", "minute", "second", "timestamp"] {
        a.remove(k);
    }
    if has_date {
        a.insert("year".into(), json!(dt.year()));
        a.insert("month".into(), json!(dt.month()));
        a.insert("day".into(), json!(dt.day()));
    }
    if has_time {
        a.insert("hour".into(), json!(dt.hour()));
        a.insert("minute".into(), json!(dt.minute()));
        a.insert("second".into(), json!(dt.second()));
    }
    let ts = if has_date {
        tz.from_local_datetime(&dt).earliest().map(|t| t.timestamp()).unwrap_or_else(|| dt.and_utc().timestamp())
    } else {
        dt.num_seconds_from_midnight() as i64
    };
    a.insert("timestamp".into(), json!(ts));
}

/// `input_datetime.set_datetime` with `date`, `time`, `datetime` or `timestamp`.
async fn datetime_service(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    use chrono::NaiveTime;
    if call.service != "set_datetime" {
        bail!("input_datetime.{} not supported", call.service);
    }
    let tz = hub.core_config().tz();
    for id in &call.entity_ids {
        let Some(s) = hub.states.get(id) else { continue };
        let (hd, ht) = (s.attributes.get("has_date") == Some(&json!(true)), s.attributes.get("has_time") == Some(&json!(true)));
        let cur = parse_datetime_value(&s.state).unwrap_or_default();
        let dt = if let Some(ts) = call.get_f64("timestamp") {
            let t = chrono::DateTime::from_timestamp(ts as i64, 0)
                // Further out, the local time may not exist (chrono panics).
                .filter(|t| (1..=9999).contains(&chrono::Datelike::year(t)))
                .ok_or_else(|| anyhow::anyhow!("invalid timestamp"))?;
            t.with_timezone(&tz).naive_local()
        } else if let Some(v) = call.get_str("datetime") {
            match chrono::DateTime::parse_from_rfc3339(v) {
                Ok(t) => t.with_timezone(&tz).naive_local(),
                Err(_) => parse_datetime_value(v)?,
            }
        } else {
            let date = match call.get_str("date") {
                Some(d) => chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(|_| anyhow::anyhow!("date must be YYYY-MM-DD"))?,
                None => cur.date(),
            };
            let time = match call.get_str("time") {
                Some(t) => NaiveTime::parse_from_str(t, "%H:%M:%S")
                    .or_else(|_| NaiveTime::parse_from_str(t, "%H:%M"))
                    .map_err(|_| anyhow::anyhow!("time must be HH:MM:SS"))?,
                None => cur.time(),
            };
            if call.get_str("date").is_none() && call.get_str("time").is_none() {
                bail!("set date, time, datetime or timestamp");
            }
            date.and_time(time)
        };
        let mut a = s.attributes.clone();
        datetime_attrs(&mut a, dt, hd, ht, tz);
        hub.set_state(id, &format_datetime(dt, hd, ht), a, call.context.clone());
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{storage::Storage, Context};
    use crate::integrations::ConfigEntry;

    #[tokio::test]
    async fn input_datetime_helper() {
        let (st, d) = Storage::temp();
        let h = Hub::new(st, d.path().to_owned()).unwrap();
        let opts = json!({"type": "input_datetime", "name": "Alarm clock", "has_date": false, "has_time": true, "initial": "07:30"});
        let entry =
            ConfigEntry { entry_id: "h1".into(), domain: "helpers".into(), title: "x".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
        Helpers.setup(&mut SetupCtx::new(h.clone(), entry)).await.unwrap();
        let s = h.states.get("input_datetime.alarm_clock").unwrap();
        assert_eq!(s.state, "07:30:00");
        assert_eq!(s.attributes["timestamp"], 27000);
        assert_eq!(s.attributes["hour"], 7);
        let data = json!({"entity_id": "input_datetime.alarm_clock", "time": "06:45:10"}).as_object().cloned().unwrap();
        h.call_service("input_datetime", "set_datetime", Default::default(), data, Context::new()).await.unwrap();
        assert_eq!(h.states.get("input_datetime.alarm_clock").unwrap().state, "06:45:10");
        let opts = json!({"type": "input_datetime", "name": "Trip", "initial": "2026-12-24 18:00:00"});
        let entry =
            ConfigEntry { entry_id: "h2".into(), domain: "helpers".into(), title: "x".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
        Helpers.setup(&mut SetupCtx::new(h.clone(), entry)).await.unwrap();
        assert_eq!(h.states.get("input_datetime.trip").unwrap().state, "2026-12-24 18:00:00");
        let data = json!({"entity_id": "input_datetime.trip", "date": "2027-01-02"}).as_object().cloned().unwrap();
        h.call_service("input_datetime", "set_datetime", Default::default(), data, Context::new()).await.unwrap();
        let s = h.states.get("input_datetime.trip").unwrap();
        assert_eq!(s.state, "2027-01-02 18:00:00");
        assert_eq!(s.attributes["year"], 2027);
        assert!(h
            .call_service(
                "input_datetime",
                "set_datetime",
                Default::default(),
                json!({"entity_id": "input_datetime.trip", "date": "x"}).as_object().cloned().unwrap(),
                Context::new()
            )
            .await
            .is_err());
    }
}
