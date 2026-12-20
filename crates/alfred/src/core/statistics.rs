//! Long-term statistics: hourly rows compiled from history for entities with a
//! `state_class`, kept forever (history itself is purged after `keep_days`).
//! A short-term tier of 5-minute rows (same shape, same rules) is kept for
//! `recorder.short_term_keep_days` (default 10) for recent, fine-grained charts.
//!
//! - `measurement` → time-weighted `mean`, `min`, `max`, `last`.
//! - `total` / `total_increasing` → `last`, `change` within the hour and a running
//!   `sum` (meter resets on `total_increasing` are detected).
//!
//! Queries aggregate hourly rows into day/week/month buckets in the hub time zone,
//! adding a live partial row for the current hour; `5minute` queries read the
//! short-term rows and add the live, not yet compiled tail. See docs/statistics.md.

use super::storage::HistoryPoint;
use super::{Hub, State};
use anyhow::Result;
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

const HOUR_MS: i64 = 3_600_000;
const FIVE_MIN_MS: i64 = 300_000;
/// Short-term rows buffered before a write (bounds memory during a long catch-up).
const SHORT_BATCH: usize = 2_000;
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
    /// Short-term tier (Home Assistant's name); only as far back as its retention.
    FiveMinute,
    Hour,
    Day,
    Week,
    Month,
}

impl Period {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "5minute" => Period::FiveMinute,
            "hour" => Period::Hour,
            "day" => Period::Day,
            "week" => Period::Week,
            "month" => Period::Month,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Period::FiveMinute => "5minute",
            Period::Hour => "hour",
            Period::Day => "day",
            Period::Week => "week",
            Period::Month => "month",
        }
    }
}

/// Accepted `period` values (error messages).
pub const PERIODS: &str = "5minute, hour, day, week or month";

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

fn floor_to(t: DateTime<Utc>, step_ms: i64) -> DateTime<Utc> {
    at(t.timestamp_millis().div_euclid(step_ms) * step_ms)
}

fn hour_floor(t: DateTime<Utc>) -> DateTime<Utc> {
    floor_to(t, HOUR_MS)
}

fn five_floor(t: DateTime<Utc>) -> DateTime<Utc> {
    floor_to(t, FIVE_MIN_MS)
}

fn hour_ceil(t: DateTime<Utc>) -> DateTime<Utc> {
    let f = hour_floor(t);
    if f < t {
        f + Duration::hours(1)
    } else {
        f
    }
}

fn at(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

/// Compile one row for [start, end). `prev` is the previous row (for sums and the
/// starting value). Returns None when there is no numeric data.
///
/// [`REPLACED`] points start the meter over.
pub fn compute(hub: &Hub, entity_id: &str, kind: Kind, start: DateTime<Utc>, end: DateTime<Utc>, prev: Option<&Value>) -> Result<Option<Value>> {
    let pts = hub.storage.history(entity_id, start, end, 20_000)?;
    Ok(rollup(&numeric(&pts, start), kind, end, prev, increasing(hub.states.get(entity_id).as_ref())))
}

/// Numeric points, the one before `start` moved to `start`. A reading exactly at
/// `start` supersedes the one before (which the previous period already ended on);
/// keeping both read as a drop, i.e. a phantom meter reset, and skewed min/max.
fn numeric(pts: &[HistoryPoint], start: DateTime<Utc>) -> Vec<(DateTime<Utc>, f64)> {
    let skip = usize::from(pts.len() >= 2 && pts[1].last_changed <= start);
    pts.iter()
        .skip(skip)
        .filter_map(|p| {
            let v = if p.attributes.contains_key(REPLACED) { Some(f64::NAN) } else { p.state.parse::<f64>().ok().filter(|v| v.is_finite()) };
            v.map(|v| (p.last_changed.max(start), v))
        })
        .collect()
}

/// Attribute of the history point written when other hardware takes an entity over
/// (`device.replace`): its meter starts at a different reading, and the step between the two
/// meters is not consumption. Reads as NaN in [`numeric`].
const REPLACED: &str = "meter_replaced";

/// Mark that `entity_id` is read from another meter from now on.
pub fn mark_replaced(hub: &Hub, entity_id: &str) -> Result<()> {
    let attributes = Map::from_iter([(REPLACED.to_owned(), json!(true))]);
    let p = HistoryPoint { state: crate::core::STATE_UNAVAILABLE.into(), attributes, last_changed: Utc::now() };
    hub.storage.history_append(&[(entity_id.to_owned(), p)])
}

/// One row from the points of a period ending at `end` (shared by both tiers).
fn rollup(vals: &[(DateTime<Utc>, f64)], kind: Kind, end: DateTime<Utc>, prev: Option<&Value>, inc: bool) -> Option<Value> {
    match kind {
        Kind::Mean => {
            let vals: Vec<_> = vals.iter().copied().filter(|(_, v)| !v.is_nan()).collect();
            if vals.is_empty() {
                return None;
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
            Some(json!({ "mean": round(mean), "min": round(min), "max": round(max), "last": vals.last().map(|x| x.1) }))
        }
        Kind::Sum => {
            let prev_last = prev.and_then(|p| p.get("last")).and_then(Value::as_f64);
            let prev_sum = prev.and_then(|p| p.get("sum")).and_then(Value::as_f64).unwrap_or(0.0);
            let mut last = prev_last;
            if last.is_none() && vals.iter().all(|(_, v)| v.is_nan()) {
                return None;
            }
            let mut change = 0.0;
            for (_, v) in vals {
                if v.is_nan() {
                    // Another meter from here on: its first reading is the new baseline.
                    last = None;
                    continue;
                }
                let d = last.map_or(0.0, |l| v - l);
                // Meter reset (device reboot, daily counter): count the new reading from zero.
                change += if inc && d < 0.0 { *v } else { d };
                last = Some(*v);
            }
            Some(json!({ "last": last, "change": round(change), "sum": round(prev_sum + change) }))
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
    for (entity_id, kind) in hub.states.filter_map(|s| kind_of(s).map(|k| (s.entity_id.clone(), k))) {
        let last = hub.storage.stats_last_before(&entity_id, current.timestamp_millis())?;
        let mut h = match &last {
            Some((ts, _)) => Utc.timestamp_millis_opt(ts + HOUR_MS).single().unwrap_or(current),
            None => current - Duration::hours(BACKFILL_HOURS),
        };
        let mut prev = last.map(|x| x.1);
        while h < current {
            let end = h + Duration::hours(1);
            if let Some(row) = compute(hub, &entity_id, kind, h, end, prev.as_ref())? {
                rows.push((entity_id.clone(), h.timestamp_millis(), row.clone()));
                prev = Some(row);
            }
            h = end;
        }
    }
    let n = rows.len();
    hub.storage.stats_put(&rows)?;
    Ok(n)
}

/// Short-term tier state kept by the background task between 5-minute ticks.
#[derive(Debug, Default)]
pub struct ShortTerm {
    pub keep_days: u32,
    /// Per entity: everything before this (ms) is compiled, rows or not. Spares
    /// re-reading history for gaps that produce no row (e.g. unavailable sensors).
    done: HashMap<String, i64>,
}

impl ShortTerm {
    pub fn new(keep_days: u32) -> Self {
        Self { keep_days: keep_days.max(1), done: HashMap::new() }
    }
}

/// Compile every full 5-minute period that has no row yet: on first start a bounded
/// backfill (same as hourly), after downtime from the last row, never older than the
/// retention. Reads history once per hour of catch-up, not once per period. Sums
/// continue from the hourly row before the first period, so both tiers agree.
pub fn compile_short_pending(hub: &Hub, now: DateTime<Utc>, st: &mut ShortTerm) -> Result<usize> {
    let current = five_floor(now);
    let horizon = hour_ceil(current - Duration::days(st.keep_days as i64));
    let backfill = hour_ceil(current - Duration::hours(BACKFILL_HOURS)).max(horizon);
    let (mut rows, mut n) = (vec![], 0);
    for (entity_id, kind, inc) in hub.states.filter_map(|s| kind_of(s).map(|k| (s.entity_id.clone(), k, increasing(Some(s))))) {
        let id = entity_id.as_str();
        let last = hub.storage.stats_short_last_before(id, current.timestamp_millis())?;
        let mut t = match &last {
            Some((ts, _)) => at(ts + FIVE_MIN_MS).max(horizon),
            None => backfill,
        };
        if let Some(done) = st.done.get(id) {
            t = t.max(at(*done));
        }
        if t >= current {
            continue;
        }
        let mut prev = match last {
            Some((_, row)) => Some(row),
            None => hub.storage.stats_last_before(id, t.timestamp_millis())?.map(|x| x.1),
        };
        while t < current {
            // One history read per hour; slice it into periods.
            let chunk_end = (hour_floor(t) + Duration::hours(1)).min(current);
            let pts = hub.storage.history(id, t, chunk_end, usize::MAX)?;
            while t < chunk_end {
                let end = t + Duration::milliseconds(FIVE_MIN_MS);
                // Same points `history(id, t, end)` returns: the last one before `t`, then [t, end].
                let lo = pts.partition_point(|p| p.last_changed < t).saturating_sub(1);
                let hi = pts.partition_point(|p| p.last_changed <= end);
                if let Some(row) = rollup(&numeric(&pts[lo..hi.max(lo)], t), kind, end, prev.as_ref(), inc) {
                    rows.push((id.to_owned(), t.timestamp_millis(), row.clone()));
                    prev = Some(row);
                }
                t = end;
            }
            if rows.len() >= SHORT_BATCH {
                n += rows.len();
                hub.storage.stats_short_put(&std::mem::take(&mut rows))?;
            }
        }
        st.done.insert(id.to_owned(), current.timestamp_millis());
    }
    n += rows.len();
    hub.storage.stats_short_put(&rows)?;
    Ok(n)
}

/// Drop short-term rows older than the retention.
pub fn purge_short(hub: &Hub, now: DateTime<Utc>, keep_days: u32) -> Result<usize> {
    hub.storage.stats_short_purge((five_floor(now) - Duration::days(keep_days.max(1) as i64)).timestamp_millis())
}

/// Background compiler: backfill now, then a few seconds after every 5 minutes
/// (short-term rows; hourly rows and the short-term purge once per hour).
pub fn spawn(hub: Arc<Hub>, short_term_days: u32) {
    let mut shutdown = hub.shutdown_signal();
    tokio::spawn(async move {
        // Let integrations restore states first.
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        let mut short = ShortTerm::new(short_term_days);
        let mut hour_done: Option<DateTime<Utc>> = None;
        loop {
            let now = Utc::now();
            let hourly = hour_done != Some(hour_floor(now));
            let h = hub.clone();
            let mut st = std::mem::take(&mut short);
            let res = tokio::task::spawn_blocking(move || {
                let mut n = 0;
                if hourly {
                    // Hourly first: the short tier seeds its sums from it.
                    n += compile_pending(&h, now)?;
                    let p = purge_short(&h, now, st.keep_days)?;
                    if p > 0 {
                        tracing::debug!("statistics: purged {p} short-term rows");
                    }
                }
                n += compile_short_pending(&h, now, &mut st)?;
                anyhow::Ok((n, st))
            })
            .await;
            match res {
                Ok(Ok((n, st))) => {
                    short = st;
                    if hourly {
                        hour_done = Some(hour_floor(now));
                    }
                    if n > 0 {
                        tracing::debug!("statistics: compiled {n} rows");
                    }
                }
                Ok(Err(e)) => tracing::warn!("statistics compile failed: {e:#}"),
                Err(_) => {}
            }
            if short.keep_days == 0 {
                short = ShortTerm::new(short_term_days);
            }
            let now = Utc::now();
            let next = five_floor(now) + Duration::minutes(5) + Duration::seconds(20);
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
    let known: HashSet<String> = ids.iter().cloned().collect();
    ids.extend(hub.states.filter_map(|s| (kind_of(s).is_some() && !known.contains(&s.entity_id)).then(|| s.entity_id.clone())));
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
        Period::FiveMinute => return five_floor(ts),
        Period::Hour => return hour_floor(ts),
        Period::Day => l.date_naive(),
        Period::Week => l.date_naive() - Duration::days(l.weekday().num_days_from_monday() as i64),
        Period::Month => l.date_naive().with_day(1).unwrap_or(l.date_naive()),
    };
    tz.from_local_datetime(&local.and_hms_opt(0, 0, 0).unwrap_or_default()).earliest().map(|d| d.with_timezone(&Utc)).unwrap_or(ts)
}

/// Statistics for `entity_ids` in [start, end), aggregated by `period`.
/// `FiveMinute` reads the short-term tier, everything else the hourly rows.
pub fn query(hub: &Hub, entity_ids: &[String], start: DateTime<Utc>, end: DateTime<Utc>, period: Period) -> Result<Map<String, Value>> {
    let now = Utc::now();
    let short = period == Period::FiveMinute;
    let step = if short { FIVE_MIN_MS } else { HOUR_MS };
    let range = |id: &str, s: i64, e: i64| if short { hub.storage.stats_short_range(id, s, e) } else { hub.storage.stats_range(id, s, e) };
    let last_before = |id: &str, b: i64| if short { hub.storage.stats_short_last_before(id, b) } else { hub.storage.stats_last_before(id, b) };
    let current = floor_to(now, step);
    let from = floor_to(start, step);
    let mut out = Map::new();
    for id in entity_ids {
        let Some(kind) = hub.states.get(id).as_ref().and_then(kind_of).or_else(|| {
            // Entity gone: infer from stored rows.
            range(id, from.timestamp_millis(), end.timestamp_millis()).ok()?.first().map(|(_, r)| if r.get("mean").is_some() { Kind::Mean } else { Kind::Sum })
        }) else {
            continue;
        };
        let mut rows = range(id, from.timestamp_millis(), end.timestamp_millis())?;
        if end > current && short {
            // Live tail: periods the 5-minute task has not compiled yet (at most an
            // hour back) and the partial current one.
            let mut b = rows.last().map(|(ts, _)| at(ts + step)).unwrap_or(from).max(current - Duration::hours(1)).max(from);
            let mut prev = last_before(id, b.timestamp_millis())?.map(|x| x.1);
            while b <= current {
                let e = (b + Duration::milliseconds(step)).min(now);
                if let Some(r) = compute(hub, id, kind, b, e, prev.as_ref())? {
                    rows.push((b.timestamp_millis(), r.clone()));
                    prev = Some(r);
                }
                b += Duration::milliseconds(step);
            }
        } else if end > current {
            // Live partial hour (and any uncompiled hours) so "today" is up to date.
            let have_current = rows.last().is_some_and(|(ts, _)| *ts >= current.timestamp_millis());
            if !have_current {
                let prev = last_before(id, current.timestamp_millis())?.map(|x| x.1);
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
    use crate::core::storage::HistoryPoint;

    use crate::testkit::hub;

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

    /// Another meter under the same entity: the step between their readings is no consumption.
    #[test]
    fn replaced_meter_starts_a_new_baseline() {
        let (h, _d) = hub();
        let t = hour_floor(Utc::now()) - Duration::hours(5);
        let min = |m: i64| t + Duration::minutes(m);
        pt(&h, "sensor.e", min(1), 100.0);
        pt(&h, "sensor.e", min(10), 101.0);
        let attributes = Map::from_iter([(REPLACED.to_owned(), json!(true))]);
        h.storage.history_append(&[("sensor.e".into(), HistoryPoint { state: "unavailable".into(), attributes, last_changed: min(20) })]).unwrap();
        let row = |from: i64, to: i64, prev: Option<&Value>| {
            rollup(&numeric(&h.storage.history("sensor.e", min(from), min(to), 100).unwrap(), min(from)), Kind::Sum, min(to), prev, true)
        };
        // The new meter reports only in the next hour.
        let first = row(0, 60, None).unwrap();
        assert_eq!((first["change"].clone(), first["last"].clone()), (json!(1.0), Value::Null));
        assert!(row(60, 120, Some(&first)).is_none(), "nothing read yet");
        pt(&h, "sensor.e", min(130), 500.0);
        pt(&h, "sensor.e", min(140), 502.0);
        let next = row(120, 180, Some(&first)).unwrap();
        assert_eq!((next["change"].clone(), next["sum"].clone(), next["last"].clone()), (json!(2.0), json!(3.0), json!(502.0)));
        // Or within the same one; a lower reading is no reset either.
        pt(&h, "sensor.e", min(30), 7.0);
        pt(&h, "sensor.e", min(40), 8.0);
        assert_eq!(row(0, 60, None).unwrap()["change"], 2.0);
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

    fn meter(h: &Hub, id: &str) {
        let mut attrs = Map::new();
        attrs.insert("state_class".into(), json!("total_increasing"));
        h.set_state(id, "0", attrs, crate::core::Context::new());
    }

    fn gauge(h: &Hub, id: &str) {
        let mut attrs = Map::new();
        attrs.insert("state_class".into(), json!("measurement"));
        h.set_state(id, "0", attrs, crate::core::Context::new());
    }

    #[test]
    fn short_term_rollups_match_per_period_math() {
        let (h, _d) = hub();
        gauge(&h, "sensor.t");
        meter(&h, "sensor.e");
        let now = Utc::now();
        let t0 = hour_floor(now) - Duration::hours(2);
        // [t0, t0+5m): 10 for 4 min, 20 for 1 min → mean 12; next period stays 20.
        pt(&h, "sensor.t", t0, 10.0);
        pt(&h, "sensor.t", t0 + Duration::minutes(4), 20.0);
        // Meter: 100 → 101.5, reset to 0.5, → 1.0 within the first period.
        pt(&h, "sensor.e", t0, 100.0);
        pt(&h, "sensor.e", t0 + Duration::minutes(1), 101.5);
        pt(&h, "sensor.e", t0 + Duration::minutes(2), 0.5);
        pt(&h, "sensor.e", t0 + Duration::minutes(3), 1.0);
        pt(&h, "sensor.e", t0 + Duration::minutes(7), 3.0);
        let mut st = ShortTerm::new(10);
        assert!(compile_short_pending(&h, now, &mut st).unwrap() > 0);
        let rows = h.storage.stats_short_range("sensor.t", t0.timestamp_millis(), (t0 + Duration::minutes(10)).timestamp_millis()).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].0, t0.timestamp_millis());
        assert_eq!(rows[0].1["mean"], 12.0);
        assert_eq!(rows[0].1["min"], 10.0);
        assert_eq!(rows[0].1["max"], 20.0);
        assert_eq!(rows[1].1["mean"], 20.0);
        // Every compiled period equals compute() over the same window.
        for id in ["sensor.t", "sensor.e"] {
            let kind = kind_of(&h.states.get(id).unwrap()).unwrap();
            let all = h.storage.stats_short_range(id, 0, i64::MAX).unwrap();
            for (i, (ts, row)) in all.iter().enumerate() {
                let prev = if i == 0 { None } else { Some(&all[i - 1].1) };
                let start = at(*ts);
                let want = compute(&h, id, kind, start, start + Duration::minutes(5), prev).unwrap().unwrap();
                assert_eq!(&want, row, "{id} at {start}");
            }
        }
        let e = h.storage.stats_short_range("sensor.e", t0.timestamp_millis(), (t0 + Duration::minutes(10)).timestamp_millis()).unwrap();
        // First period has no previous row: starts from its first reading (100).
        assert_eq!(e[0].1["change"], 1.5 + 0.5 + 0.5);
        assert_eq!(e[1].1["change"], 2.0);
        assert_eq!(e[1].1["sum"], 4.5);
    }

    #[test]
    fn short_term_sums_agree_with_hourly_and_hourly_is_unchanged() {
        let (h, _d) = hub();
        meter(&h, "sensor.e");
        gauge(&h, "sensor.t");
        let now = Utc::now();
        let base = hour_floor(now) - Duration::hours(4);
        for i in 0..40 {
            let t = base + Duration::minutes(i * 6 + 1);
            pt(&h, "sensor.e", t, if i == 20 { 0.5 } else { (i as f64) * 1.25 });
            pt(&h, "sensor.t", t, 18.0 + (i % 7) as f64);
        }
        compile_pending(&h, now).unwrap();
        let hourly_before = h.storage.stats_range("sensor.e", 0, i64::MAX).unwrap();
        let mut st = ShortTerm::new(10);
        compile_short_pending(&h, now, &mut st).unwrap();
        // Hourly rows are untouched by the short-term tier.
        assert_eq!(h.storage.stats_range("sensor.e", 0, i64::MAX).unwrap(), hourly_before);
        // Each full hour: 5-minute changes add up to the hourly change, the running sum ends equal.
        for (ts, hr) in hourly_before.iter().filter(|(ts, _)| *ts >= base.timestamp_millis() && *ts + HOUR_MS <= hour_floor(now).timestamp_millis()) {
            let fives = h.storage.stats_short_range("sensor.e", *ts, ts + HOUR_MS).unwrap();
            assert_eq!(fives.len(), 12);
            let change: f64 = fives.iter().filter_map(|(_, r)| r["change"].as_f64()).sum();
            assert!((change - hr["change"].as_f64().unwrap()).abs() < 1e-6, "{change} vs {hr}");
            assert_eq!(fives.last().unwrap().1["sum"], hr["sum"]);
            assert_eq!(fives.last().unwrap().1["last"], hr["last"]);
        }
        // Measurements: min/max of the hour equal the extremes of its 5-minute rows.
        for (ts, hr) in h.storage.stats_range("sensor.t", base.timestamp_millis(), hour_floor(now).timestamp_millis()).unwrap() {
            let fives = h.storage.stats_short_range("sensor.t", ts, ts + HOUR_MS).unwrap();
            let min = fives.iter().filter_map(|(_, r)| r["min"].as_f64()).fold(f64::MAX, f64::min);
            let max = fives.iter().filter_map(|(_, r)| r["max"].as_f64()).fold(f64::MIN, f64::max);
            assert_eq!(json!(min), hr["min"]);
            assert_eq!(json!(max), hr["max"]);
        }
    }

    #[test]
    fn short_term_catch_up_purge_and_query() {
        let (h, _d) = hub();
        gauge(&h, "sensor.t");
        meter(&h, "sensor.e");
        let now = Utc::now();
        let t0 = hour_floor(now) - Duration::hours(3);
        for i in 0..30 {
            pt(&h, "sensor.t", t0 + Duration::minutes(i * 5 + 2), 20.0 + i as f64);
            pt(&h, "sensor.e", t0 + Duration::minutes(i * 5 + 2), i as f64);
        }
        // Hub "stopped" an hour ago: compile up to then only.
        let stopped = t0 + Duration::hours(1);
        let mut st = ShortTerm::new(10);
        compile_short_pending(&h, stopped, &mut st).unwrap();
        let before = h.storage.stats_short_range("sensor.t", 0, i64::MAX).unwrap();
        assert_eq!(before.last().unwrap().0, (five_floor(stopped) - Duration::minutes(5)).timestamp_millis());
        // Restart (fresh task state): the missed periods are compiled from history.
        let mut st = ShortTerm::new(10);
        let n = compile_short_pending(&h, now, &mut st).unwrap();
        assert!(n > 0);
        let after = h.storage.stats_short_range("sensor.t", 0, i64::MAX).unwrap();
        assert_eq!(after.last().unwrap().0, (five_floor(now) - Duration::minutes(5)).timestamp_millis());
        // Contiguous 5-minute rows from the first reading on, no gaps at the restart.
        let first = after.iter().position(|(ts, _)| *ts == t0.timestamp_millis()).unwrap();
        for w in after[first..].windows(2) {
            assert_eq!(w[1].0 - w[0].0, FIVE_MIN_MS);
        }
        // Idempotent, also with a fresh cursor.
        assert_eq!(compile_short_pending(&h, now, &mut st).unwrap(), 0);
        assert_eq!(compile_short_pending(&h, now, &mut ShortTerm::new(10)).unwrap(), 0);

        // Query: 5minute buckets, plus the live current period.
        let q = query(&h, &["sensor.t".into()], t0, now + Duration::minutes(1), Period::FiveMinute).unwrap();
        let series = q["sensor.t"].as_array().unwrap();
        let starts: Vec<i64> = series.iter().map(|r| DateTime::parse_from_rfc3339(r["start"].as_str().unwrap()).unwrap().timestamp_millis()).collect();
        assert_eq!(starts[0], t0.timestamp_millis());
        assert!(starts.windows(2).all(|w| w[1] - w[0] == FIVE_MIN_MS), "{starts:?}");
        assert_eq!(*starts.last().unwrap(), five_floor(now).timestamp_millis());
        // Hour buckets still come from the hourly tier.
        compile_pending(&h, now).unwrap();
        let hq = query(&h, &["sensor.t".into()], t0, now, Period::Hour).unwrap();
        assert!(hq["sensor.t"].as_array().unwrap().len() <= 4);

        // Purge: rows older than the retention go, recent ones stay; hourly untouched.
        let hourly = h.storage.stats_range("sensor.t", 0, i64::MAX).unwrap().len();
        let cut = t0 + Duration::hours(1);
        let removed = h.storage.stats_short_purge(cut.timestamp_millis()).unwrap();
        assert_eq!(removed, 24, "12 periods x 2 entities");
        assert!(h.storage.stats_short_range("sensor.t", 0, i64::MAX).unwrap().iter().all(|(ts, _)| *ts >= cut.timestamp_millis()));
        assert!(!h.storage.stats_short_range("sensor.e", cut.timestamp_millis(), i64::MAX).unwrap().is_empty());
        assert_eq!(h.storage.stats_range("sensor.t", 0, i64::MAX).unwrap().len(), hourly);
        assert_eq!(purge_short(&h, now, 10).unwrap(), 0);
    }

    #[test]
    fn short_term_retention_bounds_catch_up() {
        let (h, _d) = hub();
        gauge(&h, "sensor.t");
        let now = Utc::now();
        let old = hour_floor(now) - Duration::days(2);
        pt(&h, "sensor.t", old, 5.0);
        let mut st = ShortTerm::new(1);
        compile_short_pending(&h, now, &mut st).unwrap();
        let rows = h.storage.stats_short_range("sensor.t", 0, i64::MAX).unwrap();
        // Nothing older than one day (+ hour alignment).
        assert!(rows.first().unwrap().0 >= (now - Duration::days(1) - Duration::hours(1)).timestamp_millis());
        assert_eq!(Period::parse("5minute"), Some(Period::FiveMinute));
        assert_eq!(Period::parse("hour"), Some(Period::Hour));
        assert_eq!(Period::FiveMinute.as_str(), "5minute");
    }

    #[test]
    fn reading_on_the_period_boundary_is_not_a_reset() {
        let (h, _d) = hub();
        meter(&h, "sensor.e");
        let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 10, 0, 0).unwrap();
        pt(&h, "sensor.e", t0 - Duration::minutes(30), 4.0);
        pt(&h, "sensor.e", t0, 5.0); // exactly on the hour; the previous hour ended on it
        pt(&h, "sensor.e", t0 + Duration::minutes(30), 6.0);
        let prev = json!({ "last": 5.0, "sum": 1.0 });
        let r = compute(&h, "sensor.e", Kind::Sum, t0, t0 + Duration::hours(1), Some(&prev)).unwrap().unwrap();
        assert_eq!(r["change"], 1.0);
        assert_eq!(r["sum"], 2.0);
    }
}
