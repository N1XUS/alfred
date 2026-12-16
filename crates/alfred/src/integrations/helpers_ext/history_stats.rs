//! `history_stats` helper (HA-compatible): how long, how often, or what share of a
//! period an entity was in given state(s), computed from the recorder.
//!
//! Options `source` (HA `entity_id`), `state` (list or comma separated, default `on`),
//! `type` (`time` → hours, `ratio` → %, `count` → times it entered the state) and the
//! period: a preset `period` (today, yesterday, this_week, last_24_hours, last_7_days)
//! or HA's `start` / `end` / `duration` (any two; start/end are templates).
//! Refreshes on every change of the source and once a minute.

use super::{base_attrs, opt_duration, opt_list};
use crate::core::{storage::HistoryPoint, Attributes, Context, Hub, STATE_UNKNOWN};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, NaiveTime, TimeZone, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub const PERIODS: &[&str] = &["today", "yesterday", "this_week", "last_24_hours", "last_7_days", "custom"];

pub struct HistoryStats;

const META: Meta = Meta::new("history_stats", "History stats", "How long or how often something was in a state, e.g. heating hours today");

#[async_trait]
impl Integration for HistoryStats {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "source"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "source": { "type": "string", "title": "Entity", "format": "entity" },
                "state": { "type": "string", "title": "State(s)", "default": "on", "description": "Comma separated, e.g. on or heat,cool" },
                "type": { "type": "string", "title": "Measure", "enum": ["time", "ratio", "count"], "default": "time" },
                "period": { "type": "string", "title": "Period", "enum": PERIODS, "default": "today" },
                "start": { "type": "string", "title": "Start (template)", "x-visible": { "period": ["custom"] }, "description": "e.g. {{ today_at('06:00') }}" },
                "end": { "type": "string", "title": "End (template)", "x-visible": { "period": ["custom"] }, "description": "e.g. {{ now() }}" },
                "duration": { "type": "string", "title": "Duration (HH:MM:SS)", "x-visible": { "period": ["custom"] } }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").or_else(|| ctx.opt_str("entity_id")).ok_or_else(|| anyhow!("source is required"))?;
        let mut states = opt_list(ctx, "state");
        if states.is_empty() {
            states.push("on".into());
        }
        let kind = ctx.opt_str("type").unwrap_or_else(|| "time".into());
        if !matches!(kind.as_str(), "time" | "ratio" | "count") {
            bail!("type must be time, ratio or count");
        }
        let (start, end, duration) = (ctx.opt_str("start"), ctx.opt_str("end"), opt_duration(ctx, "duration")?);
        let custom = start.is_some() || end.is_some();
        let period = match ctx.opt_str("period") {
            Some(p) if p != "custom" => {
                if !PERIODS.contains(&p.as_str()) {
                    bail!("period must be one of {}", PERIODS.join(", "));
                }
                Period::Preset(p)
            }
            _ if custom || duration.is_some() => {
                if [start.is_some(), end.is_some(), duration.is_some()].iter().filter(|x| **x).count() != 2 {
                    bail!("a custom period needs exactly two of start, end and duration");
                }
                Period::Custom { start, end, duration }
            }
            _ => Period::Preset("today".into()),
        };
        let id = ctx.add_entity("history_stats", "sensor", &name, None, None, None);
        let rt = Arc::new(Rt { hub: ctx.hub.clone(), id, source: source.clone(), states, kind, period, base: base_attrs(&name, ctx.opt_str("icon")) });
        rt.refresh(&Context::new()).await;
        let w = rt.clone();
        let mut rx = ctx.hub.bus.subscribe();
        let ids = HashSet::from([source]);
        ctx.spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => w.refresh(&Context::new()).await,
                    ev = crate::core::bus::recv(&mut rx) => {
                        let Some(ev) = ev else { break };
                        if super::changed(&ev, &ids).is_some() {
                            w.refresh(&ev.context).await;
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

enum Period {
    Preset(String),
    Custom { start: Option<String>, end: Option<String>, duration: Option<Duration> },
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    source: String,
    states: Vec<String>,
    kind: String,
    period: Period,
    base: Attributes,
}

/// Parse a rendered template: ISO 8601 / `YYYY-MM-DD HH:MM:SS±TZ` or a Unix timestamp.
fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    for f in ["%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%:z", "%Y-%m-%dT%H:%M:%S%.f%:z"] {
        if let Ok(t) = DateTime::parse_from_str(s, f) {
            return Some(t.with_timezone(&Utc));
        }
    }
    s.parse::<f64>().ok().and_then(|ts| DateTime::from_timestamp_millis((ts * 1000.0) as i64))
}

/// [start, end) of a preset in the hub time zone.
pub fn preset_window(p: &str, now: DateTime<Utc>, tz: chrono_tz::Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let local = now.with_timezone(&tz);
    let midnight = |d: chrono::NaiveDate| tz.from_local_datetime(&d.and_time(NaiveTime::MIN)).earliest().map(|t| t.with_timezone(&Utc)).unwrap_or(now);
    let today = midnight(local.date_naive());
    match p {
        "yesterday" => (midnight(local.date_naive() - chrono::Days::new(1)), today),
        "this_week" => (midnight(local.date_naive() - chrono::Days::new(u64::from(local.weekday().num_days_from_monday()))), now),
        "last_24_hours" => (now - Duration::hours(24), now),
        "last_7_days" => (now - Duration::days(7), now),
        _ => (today, now),
    }
}

/// Seconds in a matching state and number of entries into it within [start, end),
/// given the state before `start` and the changes (ascending).
pub fn measure(prior: Option<&str>, points: &[(DateTime<Utc>, String)], start: DateTime<Utc>, end: DateTime<Utc>, states: &[String]) -> (f64, u32) {
    let matches = |s: &str| states.iter().any(|x| x == s);
    let mut cur = prior.map(matches).unwrap_or(false);
    let mut since = start;
    let (mut secs, mut count) = (0.0, 0u32);
    for (t, s) in points {
        if *t >= end {
            break;
        }
        let t = (*t).max(start);
        let m = matches(s);
        if cur {
            secs += (t - since).num_milliseconds().max(0) as f64 / 1000.0;
        }
        if m && !cur && t > start {
            count += 1;
        }
        cur = m;
        since = t;
    }
    if cur {
        secs += (end - since).num_milliseconds().max(0) as f64 / 1000.0;
    }
    (secs, count)
}

impl Rt {
    async fn window(&self, now: DateTime<Utc>) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
        match &self.period {
            Period::Preset(p) => Ok(preset_window(p, now, self.hub.core_config().tz())),
            Period::Custom { start, end, duration } => {
                let render = |t: &str| -> Result<DateTime<Utc>> {
                    let out = crate::template::render(&self.hub, t, &Map::new())?;
                    parse_time(&out).ok_or_else(|| anyhow!("template did not give a time: {out}"))
                };
                let s = start.as_deref().map(render).transpose()?;
                let e = end.as_deref().map(render).transpose()?;
                match (s, e, duration) {
                    (Some(s), Some(e), _) => Ok((s, e)),
                    (Some(s), None, Some(d)) => Ok((s, s + *d)),
                    (None, Some(e), Some(d)) => Ok((e - *d, e)),
                    _ => bail!("a custom period needs two of start, end and duration"),
                }
            }
        }
    }

    async fn refresh(&self, ctx: &Context) {
        let now = Utc::now();
        let mut a = self.base.clone();
        a.insert("source".into(), json!(self.source));
        let (start, end) = match self.window(now).await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(entity = %self.id, "history_stats period: {e:#}");
                self.hub.set_state(&self.id, STATE_UNKNOWN, a, ctx.clone());
                return;
            }
        };
        let until = end.min(now);
        let (hub, src) = (self.hub.clone(), self.source.clone());
        let data = tokio::task::spawn_blocking(move || -> Result<(Option<HistoryPoint>, Vec<HistoryPoint>)> {
            Ok((hub.storage.history_before(&src, start)?, hub.storage.history(&src, start, until, 200_000)?))
        })
        .await;
        let (prior, pts) = match data {
            Ok(Ok(d)) => d,
            _ => (None, vec![]),
        };
        let mut points: Vec<(DateTime<Utc>, String)> = pts.into_iter().filter(|p| p.last_changed >= start).map(|p| (p.last_changed, p.state)).collect();
        // The recorder writes in batches: the live state may be newer than the last row.
        if let Some(st) = self.hub.states.get(&self.source) {
            if points.last().is_none_or(|(t, _)| st.last_changed > *t) && st.last_changed < until {
                points.push((st.last_changed, st.state.clone()));
            }
        }
        let prior_state = prior.map(|p| p.state);
        let prior_state = if start <= until { prior_state } else { None };
        let (secs, count) = if until > start { measure(prior_state.as_deref(), &points, start, until, &self.states) } else { (0.0, 0) };
        a.insert("start".into(), json!(start));
        a.insert("end".into(), json!(end));
        a.insert("state_class".into(), json!("measurement"));
        let value = match self.kind.as_str() {
            "ratio" => {
                a.insert("unit_of_measurement".into(), json!("%"));
                let span = (until - start).num_milliseconds() as f64 / 1000.0;
                super::fmt_round(if span > 0.0 { 100.0 * secs / span } else { 0.0 }, 1)
            }
            "count" => count.to_string(),
            _ => {
                a.insert("unit_of_measurement".into(), json!("h"));
                a.insert("device_class".into(), json!("duration"));
                super::fmt_round(secs / 3600.0, 2)
            }
        };
        self.hub.set_state(&self.id, &value, a, ctx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn measure_time_and_count() {
        let t0 = Utc::now();
        let at = |m: i64| t0 + Duration::minutes(m);
        let on = vec!["on".to_string()];
        // off before start; on 10–40, off 40–50, on 50–60 (end).
        let pts = vec![(at(10), "on".into()), (at(40), "off".into()), (at(50), "on".into())];
        let (secs, count) = measure(Some("off"), &pts, t0, at(60), &on);
        assert_eq!(secs, 40.0 * 60.0);
        assert_eq!(count, 2);
        // Already on at start: counts time from start but not as an entry.
        let (secs, count) = measure(Some("on"), &[(at(30), "off".into())], t0, at(60), &on);
        assert_eq!((secs, count), (30.0 * 60.0, 0));
        // Several states match.
        let (secs, _) = measure(Some("heat"), &[(at(30), "cool".into())], t0, at(60), &["heat".into(), "cool".into()]);
        assert_eq!(secs, 3600.0);
        // Changes after end are ignored.
        let (secs, count) = measure(Some("off"), &[(at(70), "on".into())], t0, at(60), &on);
        assert_eq!((secs, count), (0.0, 0));
    }

    #[test]
    fn presets_follow_the_time_zone() {
        let tz: chrono_tz::Tz = "Europe/Berlin".parse().unwrap();
        // 2026-12-09 (Wednesday) 10:00 UTC = 11:00 Berlin.
        let now = Utc.with_ymd_and_hms(2026, 12, 9, 10, 0, 0).unwrap();
        let (s, e) = preset_window("today", now, tz);
        assert_eq!((s, e), (Utc.with_ymd_and_hms(2026, 12, 8, 23, 0, 0).unwrap(), now));
        let (s, e) = preset_window("yesterday", now, tz);
        assert_eq!((s, e), (Utc.with_ymd_and_hms(2026, 12, 7, 23, 0, 0).unwrap(), Utc.with_ymd_and_hms(2026, 12, 8, 23, 0, 0).unwrap()));
        let (s, _) = preset_window("this_week", now, tz);
        assert_eq!(s, Utc.with_ymd_and_hms(2026, 12, 6, 23, 0, 0).unwrap());
    }

    #[test]
    fn parses_template_output() {
        assert!(parse_time("2026-12-09T10:00:00+00:00").is_some());
        assert!(parse_time("2026-12-09 10:00:00+01:00").is_some());
        assert_eq!(parse_time("1700000000").unwrap().timestamp(), 1_700_000_000);
        assert!(parse_time("soon").is_none());
    }

    #[tokio::test]
    async fn live_state_counts_before_recorder_flush() {
        let (h, _d) = hub();
        set(&h, "switch.heater", "off");
        let _c = setup(
            &h,
            &HistoryStats,
            "history_stats",
            "h1",
            json!({"name": "Heater on", "source": "switch.heater", "type": "count", "period": "last_24_hours"}),
        )
        .await
        .unwrap();
        assert_eq!(state(&h, "sensor.heater_on"), "0");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        set(&h, "switch.heater", "on");
        wait_for(|| state(&h, "sensor.heater_on") == "1", "count after turning on").await;
        assert_eq!(attr(&h, "sensor.heater_on", "unit_of_measurement"), Value::Null);
    }

    #[tokio::test]
    async fn custom_period_needs_two_parts() {
        let (h, _d) = hub();
        let r = setup(&h, &HistoryStats, "history_stats", "h2", json!({"name": "X", "source": "switch.a", "period": "custom", "start": "{{ now() }}"})).await;
        assert!(r.is_err());
    }
}
