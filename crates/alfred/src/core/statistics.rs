//! Long-term statistics: hourly rows compiled from history for entities with a
//! `state_class`, kept forever (history itself is purged after `keep_days`).
//!
//! - `measurement` → time-weighted `mean`, `min`, `max`, `last`.
//! - `total` / `total_increasing` → `last`, `change` within the hour and a running
//!   `sum` (meter resets on `total_increasing` are detected).
//!
//! Queries aggregate hourly rows into day/week/month buckets in the hub time zone,
//! adding a live partial row for the current hour.

use super::{Hub, State};
use anyhow::Result;
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const HOUR_MS: i64 = 3_600_000;
/// How far back to compile on first start (history older than this is usually purged).
const BACKFILL_HOURS: i64 = 72;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Mean,
    Sum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Hour,
    Day,
    Week,
    Month,
}

impl Period {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "hour" | "5minute" => Period::Hour,
            "day" => Period::Day,
            "week" => Period::Week,
            "month" => Period::Month,
            _ => return None,
        })
    }
}

pub fn kind_of(st: &State) -> Option<Kind> {
    match st.attributes.get("state_class").and_then(Value::as_str)? {
        "measurement" => Some(Kind::Mean),
        "total" | "total_increasing" => Some(Kind::Sum),
        _ => None,
    }
}

fn increasing(st: Option<&State>) -> bool {
    st.and_then(|s| s.attributes.get("state_class")).and_then(Value::as_str) == Some("total_increasing")
}

fn hour_floor(t: DateTime<Utc>) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(t.timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS).single().unwrap_or(t)
}

/// Compile one row for [start, end). `prev` is the previous row (for sums and the
/// starting value). Returns None when there is no numeric data.
pub fn compute(hub: &Hub, entity_id: &str, kind: Kind, start: DateTime<Utc>, end: DateTime<Utc>, prev: Option<&Value>) -> Result<Option<Value>> {
    let pts = hub.storage.history(entity_id, start, end, 20_000)?;
    let vals: Vec<(DateTime<Utc>, f64)> = pts.iter().filter_map(|p| p.state.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| (p.last_changed.max(start), v))).collect();
    match kind {
        Kind::Mean => {
            if vals.is_empty() {
                return Ok(None);
            }
            let (mut min, mut max, mut area) = (f64::MAX, f64::MIN, 0.0);
            let mut covered = 0i64;
            for (i, (t, v)) in vals.iter().enumerate() {
                min = min.min(*v);
                max = max.max(*v);
                let next = vals.get(i + 1).map(|x| x.0).unwrap_or(end).min(end);
                let dt = (next - *t).num_milliseconds().max(0);
                area += v * dt as f64;
                covered += dt;
            }
            let mean = if covered > 0 { area / covered as f64 } else { vals.iter().map(|x| x.1).sum::<f64>() / vals.len() as f64 };
            Ok(Some(json!({ "mean": round(mean), "min": round(min), "max": round(max), "last": vals.last().map(|x| x.1) })))
        }
        Kind::Sum => {
            let prev_last = prev.and_then(|p| p.get("last")).and_then(Value::as_f64);
            let prev_sum = prev.and_then(|p| p.get("sum")).and_then(Value::as_f64).unwrap_or(0.0);
            let Some(first) = prev_last.or_else(|| vals.first().map(|x| x.1)) else { return Ok(None) };
            let inc = increasing(hub.states.get(entity_id).as_ref());
            let mut last = first;
            let mut change = 0.0;
            for (_, v) in &vals {
                let d = v - last;
                // Meter reset (device reboot, daily counter): count the new reading from zero.
                change += if inc && d < 0.0 { *v } else { d };
                last = *v;
            }
            Ok(Some(json!({ "last": last, "change": round(change), "sum": round(prev_sum + change) })))
        }
    }
}

fn round(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Compile every full hour that has no row yet (bounded backfill).
pub fn compile_pending(hub: &Hub, now: DateTime<Utc>) -> Result<usize> {
    let current = hour_floor(now);
    let mut rows = vec![];
    for st in hub.states.all() {
        let Some(kind) = kind_of(&st) else { continue };
        let last = hub.storage.stats_last_before(&st.entity_id, current.timestamp_millis())?;
        let mut h = match &last {
            Some((ts, _)) => Utc.timestamp_millis_opt(ts + HOUR_MS).single().unwrap_or(current),
            None => current - Duration::hours(BACKFILL_HOURS),
        };
        let mut prev = last.map(|x| x.1);
        while h < current {
            let end = h + Duration::hours(1);
            if let Some(row) = compute(hub, &st.entity_id, kind, h, end, prev.as_ref())? {
                rows.push((st.entity_id.clone(), h.timestamp_millis(), row.clone()));
                prev = Some(row);
            }
            h = end;
        }
    }
    let n = rows.len();
    hub.storage.stats_put(&rows)?;
    Ok(n)
}

/// Background compiler: backfill now, then a few seconds after each hour.
pub fn spawn(hub: Arc<Hub>) {
    let mut shutdown = hub.shutdown_signal();
    tokio::spawn(async move {
        // Let integrations restore states first.
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        loop {
            let h = hub.clone();
            match tokio::task::spawn_blocking(move || compile_pending(&h, Utc::now())).await {
                Ok(Ok(n)) if n > 0 => tracing::debug!("statistics: compiled {n} rows"),
                Ok(Err(e)) => tracing::warn!("statistics compile failed: {e:#}"),
                _ => {}
            }
            let now = Utc::now();
            let next = hour_floor(now) + Duration::hours(1) + Duration::seconds(15);
            let wait = (next - now).to_std().unwrap_or(std::time::Duration::from_secs(60));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = shutdown.changed() => break,
            }
        }
    });
}

#[derive(Debug, Serialize)]
pub struct Meta {
    pub entity_id: String,
    pub name: String,
    pub unit: Option<String>,
    pub state_class: Option<String>,
    pub device_class: Option<String>,
    pub has_mean: bool,
    pub has_sum: bool,
}

pub fn meta(hub: &Hub) -> Vec<Meta> {
    let mut ids: Vec<String> = hub.storage.stats_entities().unwrap_or_default();
    for st in hub.states.all() {
        if kind_of(&st).is_some() && !ids.contains(&st.entity_id) {
            ids.push(st.entity_id.clone());
        }
    }
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let st = hub.states.get(&id);
            let a = |k: &str| st.as_ref().and_then(|s| s.attributes.get(k)).and_then(Value::as_str).map(str::to_owned);
            let kind = st.as_ref().and_then(kind_of);
            Meta {
                name: st.as_ref().map(|s| s.name()).unwrap_or_else(|| id.clone()),
                unit: a("unit_of_measurement"),
                state_class: a("state_class"),
                device_class: a("device_class"),
                has_mean: kind == Some(Kind::Mean),
                has_sum: kind == Some(Kind::Sum),
                entity_id: id,
            }
        })
        .collect()
}

fn bucket_start(hub: &Hub, ts: DateTime<Utc>, period: Period) -> DateTime<Utc> {
    let tz = hub.core_config().tz();
    let l = ts.with_timezone(&tz);
    let local = match period {
        Period::Hour => return hour_floor(ts),
        Period::Day => l.date_naive(),
        Period::Week => l.date_naive() - Duration::days(l.weekday().num_days_from_monday() as i64),
        Period::Month => l.date_naive().with_day(1).unwrap_or(l.date_naive()),
    };
    tz.from_local_datetime(&local.and_hms_opt(0, 0, 0).unwrap_or_default()).earliest().map(|d| d.with_timezone(&Utc)).unwrap_or(ts)
}

/// Statistics for `entity_ids` in [start, end), aggregated by `period`.
pub fn query(hub: &Hub, entity_ids: &[String], start: DateTime<Utc>, end: DateTime<Utc>, period: Period) -> Result<Map<String, Value>> {
    let now = Utc::now();
    let current = hour_floor(now);
    let mut out = Map::new();
    for id in entity_ids {
        let Some(kind) = hub.states.get(id).as_ref().and_then(kind_of).or_else(|| {
            // Entity gone: infer from stored rows.
            hub.storage.stats_range(id, hour_floor(start).timestamp_millis(), end.timestamp_millis()).ok()?.first().map(|(_, r)| if r.get("mean").is_some() { Kind::Mean } else { Kind::Sum })
        }) else {
            continue;
        };
        let mut rows = hub.storage.stats_range(id, hour_floor(start).timestamp_millis(), end.timestamp_millis())?;
        // Live partial hour (and any uncompiled hours) so "today" is up to date.
        if end > current {
            let have_current = rows.last().is_some_and(|(ts, _)| *ts >= current.timestamp_millis());
            if !have_current {
                let prev = hub.storage.stats_last_before(id, current.timestamp_millis())?.map(|x| x.1);
                if let Some(r) = compute(hub, id, kind, current, now, prev.as_ref())? {
                    rows.push((current.timestamp_millis(), r));
                }
            }
        }
        let mut buckets: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
        for (ts, r) in rows {
            let t = Utc.timestamp_millis_opt(ts).single().unwrap_or(now);
            buckets.entry(bucket_start(hub, t, period).timestamp_millis()).or_default().push(r);
        }
        let series: Vec<Value> = buckets
            .into_iter()
            .map(|(ts, rs)| {
                let start = Utc.timestamp_millis_opt(ts).single().unwrap_or(now).to_rfc3339();
                let f = |k: &str| rs.iter().filter_map(|r| r.get(k).and_then(Value::as_f64)).collect::<Vec<f64>>();
                match kind {
                    Kind::Mean => {
                        let means = f("mean");
                        let mean = if means.is_empty() { None } else { Some(round(means.iter().sum::<f64>() / means.len() as f64)) };
                        json!({ "start": start, "mean": mean, "min": f("min").into_iter().reduce(f64::min), "max": f("max").into_iter().reduce(f64::max), "state": rs.last().and_then(|r| r.get("last")).cloned() })
                    }
                    Kind::Sum => json!({ "start": start, "change": round(f("change").iter().sum()), "state": rs.last().and_then(|r| r.get("last")).cloned(), "sum": rs.last().and_then(|r| r.get("sum")).cloned() }),
                }
            })
            .collect();
        out.insert(id.clone(), Value::Array(series));
    }
    Ok(out)
}

/// Shift a timestamp to the start of its hour (exposed for tests and the API).
pub fn floor_hour(t: DateTime<Utc>) -> DateTime<Utc> {
    hour_floor(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::{HistoryPoint, Storage};

    fn hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        (Hub::new(s, d.path().to_owned()).unwrap(), d)
    }

    fn pt(h: &Hub, id: &str, t: DateTime<Utc>, v: f64) {
        h.storage.history_append(&[(id.to_owned(), HistoryPoint { state: v.to_string(), attributes: Default::default(), last_changed: t })]).unwrap();
    }

    #[test]
    fn mean_is_time_weighted_and_sums_handle_resets() {
        let (h, _d) = hub();
        let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 10, 0, 0).unwrap();
        // 10 for 45 min, 20 for 15 min → mean 12.5
        pt(&h, "sensor.t", t0, 10.0);
        pt(&h, "sensor.t", t0 + Duration::minutes(45), 20.0);
        let r = compute(&h, "sensor.t", Kind::Mean, t0, t0 + Duration::hours(1), None).unwrap().unwrap();
        assert_eq!(r["mean"], 12.5);
        assert_eq!(r["min"], 10.0);
        assert_eq!(r["max"], 20.0);

        let mut attrs = Map::new();
        attrs.insert("state_class".into(), json!("total_increasing"));
        h.set_state("sensor.e", "0", attrs, crate::core::Context::new());
        pt(&h, "sensor.e", t0, 100.0);
        pt(&h, "sensor.e", t0 + Duration::minutes(10), 101.5);
        pt(&h, "sensor.e", t0 + Duration::minutes(20), 0.5); // reset
        pt(&h, "sensor.e", t0 + Duration::minutes(30), 1.0);
        let prev = json!({ "last": 100.0, "sum": 50.0 });
        let r = compute(&h, "sensor.e", Kind::Sum, t0, t0 + Duration::hours(1), Some(&prev)).unwrap().unwrap();
        assert_eq!(r["change"], 2.5); // 1.5 + 0.5 (from reset) + 0.5
        assert_eq!(r["sum"], 52.5);
        assert_eq!(r["last"], 1.0);
    }

    #[test]
    fn compile_and_query_by_day() {
        let (h, _d) = hub();
        let mut attrs = Map::new();
        attrs.insert("state_class".into(), json!("total_increasing"));
        attrs.insert("unit_of_measurement".into(), json!("kWh"));
        h.set_state("sensor.energy", "0", attrs, crate::core::Context::new());
        let now = Utc::now();
        let base = hour_floor(now) - Duration::hours(5);
        for i in 0..5 {
            pt(&h, "sensor.energy", base + Duration::hours(i) + Duration::minutes(1), (i as f64 + 1.0) * 2.0);
        }
        compile_pending(&h, now).unwrap();
        let rows = h.storage.stats_range("sensor.energy", 0, i64::MAX).unwrap();
        assert!(rows.len() >= 5, "{rows:?}");
        let q = query(&h, &["sensor.energy".into()], base, now + Duration::hours(1), Period::Hour).unwrap();
        let series = q["sensor.energy"].as_array().unwrap();
        let total: f64 = series.iter().filter_map(|r| r["change"].as_f64()).sum();
        assert_eq!(total, 8.0, "{series:?}"); // 2 → 10
        let m = meta(&h);
        assert!(m.iter().any(|m| m.entity_id == "sensor.energy" && m.has_sum));
        // Idempotent.
        assert_eq!(compile_pending(&h, now).unwrap(), 0);
    }
}
