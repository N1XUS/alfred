//! `schedule` helper (HA-compatible): weekly on/off time blocks.
//!
//! Options `monday` … `sunday`: either HA's list shape
//! `[{from: "07:00:00", to: "09:00:00", data: {...}}]` or the UI's compact
//! `"07:00-09:00, 17:00-22:30"`. `to` may be `24:00`. State `on` inside a block
//! (attributes `next_event` plus the block's `data`), `off` otherwise.
//! `schedule.get_schedule` returns the blocks (HA response shape).

use super::base_attrs;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub const DAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

pub struct ScheduleHelper;

const META: Meta = Meta::new("schedule", "Schedule", "A weekly schedule that is on during its time blocks; use it as a trigger or condition");

#[async_trait]
impl Integration for ScheduleHelper {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        let mut props = Map::new();
        props.insert("name".into(), json!({ "type": "string", "title": "Name" }));
        props.insert("icon".into(), json!({ "type": "string", "title": "Icon" }));
        for d in DAYS {
            let title = format!("{}{}", d[..1].to_uppercase(), &d[1..]);
            props.insert(d.into(), json!({ "type": ["string", "array"], "title": title, "description": "Blocks like 07:00-09:00, 17:00-22:30", "examples": ["07:00-09:00, 17:00-22:30"] }));
        }
        json!({ "type": "object", "required": ["name"], "properties": props })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let mut week: Week = Default::default();
        for (i, d) in DAYS.iter().enumerate() {
            week[i] = parse_day(ctx.entry.options.get(*d).unwrap_or(&Value::Null)).map_err(|e| anyhow!("{d}: {e}"))?;
        }
        let id = ctx.add_entity("schedule", "schedule", &name, None, None, None);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            owner: format!("schedule:{}", ctx.entry.entry_id),
            week,
            base: base_attrs(&name, ctx.opt_str("icon")),
        });
        ctx.hub.services.set_owner(&id, rt.clone());
        let next = rt.publish();
        ctx.spawn(async move {
            let mut next = next;
            let mut rx = rt.hub.bus.subscribe();
            loop {
                // Re-evaluate at the next change (at least hourly: time zone edits, clock jumps).
                let wait = next
                    .map(|n| (n - Utc::now()).to_std().unwrap_or_default())
                    .unwrap_or(std::time::Duration::from_secs(3600))
                    .min(std::time::Duration::from_secs(3600));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    ev = crate::core::bus::recv(&mut rx) => match ev {
                        Some(e) if e.event_type == "core_config_updated" => {}
                        Some(_) => continue,
                        None => return,
                    }
                }
                next = rt.publish();
            }
        });
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// Seconds since midnight.
    pub from: u32,
    /// Seconds since midnight, up to 86400 (`24:00`).
    pub to: u32,
    pub data: Map<String, Value>,
}

pub type Week = [Vec<Block>; 7];

fn parse_tod(s: &str) -> Result<u32> {
    let p: Vec<u32> = s.trim().split(':').map(|x| x.parse::<u32>()).collect::<Result<_, _>>().map_err(|_| anyhow!("invalid time '{s}'"))?;
    let secs = match p.as_slice() {
        [h, m] => h * 3600 + m * 60,
        [h, m, s] => h * 3600 + m * 60 + s,
        _ => bail!("invalid time '{s}'"),
    };
    if secs > 86400 || p.get(1).is_some_and(|m| *m > 59) {
        bail!("invalid time '{s}'");
    }
    Ok(secs)
}

fn fmt_tod(s: u32) -> String {
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// One day's blocks from a list or a compact string; sorted, non-overlapping.
pub fn parse_day(v: &Value) -> Result<Vec<Block>> {
    let mut out = Vec::new();
    match v {
        Value::Null => {}
        Value::String(s) => {
            for part in s.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
                let (a, b) = part.split_once('-').ok_or_else(|| anyhow!("block '{part}' must look like 07:00-09:00"))?;
                out.push(Block { from: parse_tod(a)?, to: parse_tod(b)?, data: Map::new() });
            }
        }
        Value::Array(a) => {
            for b in a {
                let t = |k: &str| b.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("block needs '{k}'")).and_then(parse_tod);
                let data = b.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
                out.push(Block { from: t("from")?, to: t("to")?, data });
            }
        }
        _ => bail!("expected a list of blocks"),
    }
    out.sort_by_key(|b| b.from);
    for (i, b) in out.iter().enumerate() {
        if b.from >= b.to {
            bail!("block {}-{} ends before it starts", fmt_tod(b.from), fmt_tod(b.to));
        }
        if i > 0 && out[i - 1].to > b.from {
            bail!("blocks {}-{} and {}-{} overlap", fmt_tod(out[i - 1].from), fmt_tod(out[i - 1].to), fmt_tod(b.from), fmt_tod(b.to));
        }
    }
    Ok(out)
}

fn instant(tz: Tz, date: NaiveDate, secs: u32) -> DateTime<Utc> {
    let naive = date.and_hms_opt(0, 0, 0).unwrap_or_default() + Duration::seconds(secs as i64);
    // DST gap: the first valid instant after; ambiguity: the earlier one.
    let mut n = naive;
    for _ in 0..4 {
        if let Some(t) = tz.from_local_datetime(&n).earliest() {
            return t.with_timezone(&Utc);
        }
        n += Duration::minutes(30);
    }
    Utc.from_utc_datetime(&naive)
}

/// (active block, next change) at `now`.
pub fn evaluate(week: &Week, tz: Tz, now: DateTime<Utc>) -> (Option<Block>, Option<DateTime<Utc>>) {
    let local = now.with_timezone(&tz);
    let today = local.date_naive();
    let secs = local.num_seconds_from_midnight();
    let wd = local.weekday().num_days_from_monday() as usize;
    let active = week[wd].iter().find(|b| b.from <= secs && secs < b.to).cloned();
    if let Some(b) = &active {
        return (active.clone(), Some(instant(tz, today, b.to)));
    }
    for off in 0..8u32 {
        let day = (wd + off as usize) % 7;
        let date = today + Duration::days(off as i64);
        if let Some(b) = week[day].iter().find(|b| off > 0 || b.from > secs) {
            return (None, Some(instant(tz, date, b.from)));
        }
    }
    (None, None)
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    week: Week,
    base: Attributes,
}

impl Rt {
    fn publish(&self) -> Option<DateTime<Utc>> {
        let tz = self.hub.core_config().tz();
        let (active, next) = evaluate(&self.week, tz, Utc::now());
        let mut a = self.base.clone();
        a.insert("next_event".into(), next.map(|n| json!(n.with_timezone(&tz).to_rfc3339())).unwrap_or(Value::Null));
        if let Some(b) = &active {
            for (k, v) in &b.data {
                a.insert(k.clone(), v.clone());
            }
        }
        self.hub.set_state(&self.id, if active.is_some() { "on" } else { "off" }, a, Context::new());
        next
    }

    fn as_json(&self) -> Value {
        let mut m = Map::new();
        for (i, d) in DAYS.iter().enumerate() {
            let blocks: Vec<Value> = self.week[i]
                .iter()
                .map(|b| {
                    let mut o = json!({ "from": fmt_tod(b.from), "to": fmt_tod(b.to) });
                    if !b.data.is_empty() {
                        o["data"] = Value::Object(b.data.clone());
                    }
                    o
                })
                .collect();
            m.insert((*d).into(), Value::Array(blocks));
        }
        Value::Object(m)
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.service.as_str() {
            "get_schedule" => Ok(json!({ self.id.clone(): self.as_json() })),
            "reload" => {
                self.publish();
                Ok(Value::Null)
            }
            other => bail!("schedule.{other} is not supported"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn week(v: Value) -> Week {
        let mut w: Week = Default::default();
        for (i, d) in DAYS.iter().enumerate() {
            w[i] = parse_day(v.get(*d).unwrap_or(&Value::Null)).unwrap();
        }
        w
    }

    #[test]
    fn parses_both_shapes() {
        let d = parse_day(&json!("17:00-22:30, 07:00-09:00")).unwrap();
        assert_eq!(d.iter().map(|b| (b.from, b.to)).collect::<Vec<_>>(), vec![(25200, 32400), (61200, 81000)]);
        let d = parse_day(&json!([{"from": "22:00:00", "to": "24:00:00", "data": {"mode": "night"}}])).unwrap();
        assert_eq!((d[0].from, d[0].to), (79200, 86400));
        assert_eq!(d[0].data["mode"], "night");
        assert!(parse_day(&json!("09:00-07:00")).is_err());
        assert!(parse_day(&json!("07:00-09:00, 08:00-10:00")).is_err());
        assert!(parse_day(&json!("7-9")).is_err());
    }

    #[test]
    fn evaluates_blocks_and_next_event() {
        let w = week(json!({"monday": "07:00-09:00", "wednesday": [{"from": "22:00", "to": "24:00", "data": {"t": 1}}]}));
        let tz: Tz = "Europe/Amsterdam".parse().unwrap();
        // Monday 2026-12-07 08:00 local (07:00 UTC) → on until 09:00 local.
        let now = Utc.with_ymd_and_hms(2026, 12, 7, 7, 0, 0).unwrap();
        let (b, next) = evaluate(&w, tz, now);
        assert!(b.is_some());
        assert_eq!(next.unwrap(), Utc.with_ymd_and_hms(2026, 12, 7, 8, 0, 0).unwrap());
        // Monday 10:00 local → off, next is Wednesday 22:00 local.
        let (b, next) = evaluate(&w, tz, Utc.with_ymd_and_hms(2026, 12, 7, 9, 0, 0).unwrap());
        assert!(b.is_none());
        assert_eq!(next.unwrap(), Utc.with_ymd_and_hms(2026, 12, 9, 21, 0, 0).unwrap());
        // Wednesday 23:00 → data attribute, next is midnight.
        let (b, next) = evaluate(&w, tz, Utc.with_ymd_and_hms(2026, 12, 9, 22, 0, 0).unwrap());
        assert_eq!(b.unwrap().data["t"], 1);
        assert_eq!(next.unwrap(), Utc.with_ymd_and_hms(2026, 12, 9, 23, 0, 0).unwrap());
        // Empty week → never.
        assert_eq!(evaluate(&Week::default(), tz, now), (None, None));
    }

    #[tokio::test]
    async fn entity_and_get_schedule() {
        let (h, _d) = hub();
        let all_day = json!("00:00-24:00");
        let opts = json!({"name": "Always", "monday": all_day, "tuesday": all_day, "wednesday": all_day, "thursday": all_day, "friday": all_day, "saturday": all_day, "sunday": all_day});
        let _c = setup(&h, &ScheduleHelper, "schedule", "s1", opts).await.unwrap();
        assert_eq!(state(&h, "schedule.always"), "on");
        assert!(attr(&h, "schedule.always", "next_event").is_string());
        let r = call(&h, "schedule", "get_schedule", json!({"entity_id": "schedule.always"})).await.unwrap();
        assert_eq!(r.response["schedule.always"]["friday"][0], json!({"from": "00:00:00", "to": "24:00:00"}));
        assert!(setup(&h, &ScheduleHelper, "schedule", "s2", json!({"name": "Bad", "monday": "10:00-09:00"})).await.is_err());
    }
}
