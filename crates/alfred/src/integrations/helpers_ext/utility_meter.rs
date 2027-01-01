//! `utility_meter` helper (HA-compatible): consumption of a source meter per
//! cycle (`quarter-hourly` … `yearly`, optional `offset`), optionally split by
//! tariff (one `sensor.<name>_<tariff>` each plus a `select.<name>` picking the
//! active tariff).
//!
//! - Options `source`, `cycle`, `offset` (days, or a duration), `tariffs`,
//!   `net_consumption`, `delta_values`, `periodically_resetting` (default on).
//! - Attributes `source`, `status` (`collecting` / `paused`), `last_period`,
//!   `last_valid_state`, `last_reset`, `next_reset`, `meter_period`, `tariff`;
//!   `state_class: total_increasing` (`total` with net consumption) so the
//!   Energy page and statistics use it.
//! - Services `utility_meter.reset` / `utility_meter.calibrate` (target the
//!   meter sensors or the tariff select), `select.select_option` for tariffs.
//! - Totals survive restarts (restored state + kv snapshot every few minutes);
//!   a reset missed while the hub was down happens on start.

use super::{fmt_round, opt_duration, register_forwarding_service};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, State};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub const CYCLES: [&str; 9] = ["none", "quarter-hourly", "hourly", "daily", "weekly", "monthly", "bimonthly", "quarterly", "yearly"];
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(300);

pub struct UtilityMeter;

const META: Meta = Meta::new("utility_meter", "Utility meter", "Track consumption of a meter per hour, day, week, month or year, optionally split by tariff");

#[async_trait]
impl Integration for UtilityMeter {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "source"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "source": { "type": "string", "title": "Input sensor", "format": "entity", "x-domains": ["sensor", "number", "input_number", "counter"] },
                "cycle": { "type": "string", "title": "Meter reset cycle", "enum": CYCLES, "default": "monthly" },
                "offset": { "type": ["number", "string"], "title": "Reset offset (days)", "description": "Shift the reset, e.g. 14 = on the 15th for a monthly cycle" },
                "tariffs": { "type": ["string", "array"], "title": "Tariffs", "description": "Comma separated, e.g. peak, offpeak (empty = one meter)" },
                "net_consumption": { "type": "boolean", "title": "Net consumption (source may go down)" },
                "delta_values": { "type": "boolean", "title": "Source reports deltas, not totals" },
                "periodically_resetting": { "type": "boolean", "title": "Source resets to zero now and then", "default": true }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let source = ctx.opt_str("source").ok_or_else(|| anyhow!("source is required"))?;
        let cycle = ctx.opt_str("cycle").unwrap_or_else(|| "none".into());
        if !CYCLES.contains(&cycle.as_str()) {
            bail!("unknown cycle '{cycle}'");
        }
        let days = match ctx.entry.options.get("offset") {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let offset = match days {
            // Checked before the conversion: a huge number is out of a `Duration`'s range.
            Some(d) if !(0.0..28.0).contains(&d) => bail!("offset must be between 0 and 28 days"),
            Some(d) => Duration::milliseconds((d * 86_400_000.0) as i64),
            None => opt_duration(ctx, "offset")?.unwrap_or_else(Duration::zero),
        };
        if offset < Duration::zero() || offset >= Duration::days(28) {
            bail!("offset must be between 0 and 28 days");
        }
        let mut tariffs = super::opt_list(ctx, "tariffs");
        tariffs.dedup();
        let cfg = Cfg {
            source: source.clone(),
            cycle,
            offset,
            net: ctx.opt_bool("net_consumption").unwrap_or(false),
            delta_values: ctx.opt_bool("delta_values").unwrap_or(false),
            resetting: ctx.opt_bool("periodically_resetting").unwrap_or(true),
        };
        let mut meters = Vec::new();
        if tariffs.is_empty() {
            meters.push(Meter::new(ctx.add_entity("meter", "sensor", &name, None, None, None), None, &name));
        } else {
            for t in &tariffs {
                let n = format!("{name} {t}");
                meters.push(Meter::new(ctx.add_entity(&format!("meter_{t}"), "sensor", &n, None, None, None), Some(t.clone()), &n));
            }
        }
        let select = (!tariffs.is_empty()).then(|| ctx.add_entity("tariff", "select", &name, None, None, None));
        let hub = ctx.hub.clone();
        let key = format!("utility_meter/{}", ctx.entry.entry_id);
        let rt = Arc::new(Rt {
            hub: hub.clone(),
            owner: format!("utility_meter:{}", ctx.entry.entry_id),
            key,
            name,
            cfg,
            select,
            inner: Mutex::new(Inner { meters, last_valid: None, tariff: 0, dirty: false }),
        });
        rt.restore();
        for m in rt.inner.lock().meters.iter() {
            hub.services.set_owner(&m.id, rt.clone());
        }
        if let Some(s) = &rt.select {
            hub.services.set_owner(s, rt.clone());
        }
        register_forwarding_service(
            &hub,
            "utility_meter",
            "reset",
            "Reset",
            "Reset a utility meter (all its tariffs when targeting the tariff select)",
            json!({}),
        );
        register_forwarding_service(
            &hub,
            "utility_meter",
            "calibrate",
            "Calibrate",
            "Set a utility meter sensor to a value",
            json!({"value": {"description": "New meter value", "required": true}}),
        );

        // Count from the current source value (or what changed while we were down).
        let now = Utc::now();
        if let Some(st) = hub.states.get(&rt.cfg.source) {
            rt.on_source(&st, &Context::new());
        }
        if let Some(due) = rt.next_reset_from_last(now) {
            if due <= now {
                rt.reset_all(now, &Context::new());
            }
        }
        rt.publish(&Context::new());
        let mut rx = hub.bus.subscribe();
        let ids: HashSet<String> = [rt.cfg.source.clone()].into();
        ctx.spawn(async move {
            let mut save = tokio::time::interval_at(tokio::time::Instant::now() + SAVE_EVERY, SAVE_EVERY);
            loop {
                let next = rt.next_reset(Utc::now());
                let wait = next
                    .map(|n| (n - Utc::now()).to_std().unwrap_or_default())
                    .unwrap_or(std::time::Duration::from_secs(3600))
                    .min(std::time::Duration::from_secs(3600));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {
                        let now = Utc::now();
                        if next.is_some_and(|n| n <= now) {
                            rt.reset_all(now, &Context::new());
                        }
                        rt.publish(&Context::new());
                    }
                    _ = save.tick() => rt.save(false),
                    ev = crate::core::bus::recv(&mut rx) => {
                        let Some(ev) = ev else { return };
                        if let Some((_, Some(st))) = super::changed(&ev, &ids) {
                            rt.on_source(&st, &ev.context);
                            rt.publish(&ev.context);
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

struct Cfg {
    source: String,
    cycle: String,
    offset: Duration,
    net: bool,
    delta_values: bool,
    resetting: bool,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
struct Meter {
    id: String,
    tariff: Option<String>,
    name: String,
    value: f64,
    last_period: f64,
    last_reset: DateTime<Utc>,
}

impl Meter {
    fn new(id: String, tariff: Option<String>, name: &str) -> Self {
        Self { id, tariff, name: name.into(), value: 0.0, last_period: 0.0, last_reset: Utc::now() }
    }
}

struct Inner {
    meters: Vec<Meter>,
    last_valid: Option<f64>,
    tariff: usize,
    dirty: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    saved_at: DateTime<Utc>,
    meters: Vec<Meter>,
    last_valid: Option<f64>,
    tariff: Option<String>,
}

struct Rt {
    hub: Arc<Hub>,
    owner: String,
    key: String,
    name: String,
    cfg: Cfg,
    select: Option<String>,
    inner: Mutex<Inner>,
}

impl Rt {
    /// Newest of: kv snapshot, restored entity states.
    fn restore(&self) {
        let saved: Option<Saved> = self.hub.storage.get(&self.key).ok().flatten();
        let mut i = self.inner.lock();
        let restored: Vec<Option<State>> = i.meters.iter().map(|m| super::restored(&self.hub, &m.id)).collect();
        let restored_at = restored.iter().flatten().map(|s| s.last_updated).max();
        let use_saved = saved.as_ref().is_some_and(|s| restored_at.is_none_or(|r| s.saved_at >= r));
        if let (true, Some(s)) = (use_saved, saved) {
            for m in i.meters.iter_mut() {
                if let Some(old) = s.meters.iter().find(|o| o.tariff == m.tariff) {
                    m.value = old.value;
                    m.last_period = old.last_period;
                    m.last_reset = old.last_reset;
                }
            }
            i.last_valid = s.last_valid;
            if let Some(t) = s.tariff {
                i.tariff = i.meters.iter().position(|m| m.tariff.as_deref() == Some(&t)).unwrap_or(0);
            }
        } else {
            let mut last_valid = None;
            for (m, st) in i.meters.iter_mut().zip(restored) {
                let Some(st) = st else { continue };
                m.value = st.as_f64().unwrap_or(0.0);
                m.last_period = st.attr_f64("last_period").unwrap_or(0.0);
                if let Some(t) = st.attributes.get("last_reset").and_then(Value::as_str).and_then(|t| DateTime::parse_from_rfc3339(t).ok()) {
                    m.last_reset = t.with_timezone(&Utc);
                }
                last_valid = last_valid.or_else(|| st.attr_f64("last_valid_state"));
            }
            i.last_valid = last_valid;
            if let Some(t) = self.select.as_ref().and_then(|s| super::restored(&self.hub, s)) {
                i.tariff = i.meters.iter().position(|m| m.tariff.as_deref() == Some(&t.state)).unwrap_or(0);
            }
        }
    }

    fn save(&self, force: bool) {
        let s = {
            let mut i = self.inner.lock();
            if !force && !i.dirty {
                return;
            }
            i.dirty = false;
            Saved { saved_at: Utc::now(), meters: i.meters.clone(), last_valid: i.last_valid, tariff: i.meters.get(i.tariff).and_then(|m| m.tariff.clone()) }
        };
        if let Err(e) = self.hub.storage.set(&self.key, &s) {
            tracing::warn!("utility meter {}: saving: {e:#}", self.name);
        }
    }

    fn tz(&self) -> Tz {
        self.hub.core_config().tz()
    }

    fn next_reset(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        next_reset(&self.cfg.cycle, self.cfg.offset, self.tz(), now)
    }

    /// The first reset after the last one (in the past when one was missed).
    fn next_reset_from_last(&self, _now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let last = self.inner.lock().meters.iter().map(|m| m.last_reset).min()?;
        next_reset(&self.cfg.cycle, self.cfg.offset, self.tz(), last)
    }

    fn on_source(&self, st: &State, _ctx: &Context) {
        let Some(new) = st.as_f64().filter(|v| v.is_finite()) else { return };
        let mut i = self.inner.lock();
        let delta = if self.cfg.delta_values {
            Some(new)
        } else {
            match i.last_valid {
                None => None,
                Some(old) => {
                    let d = new - old;
                    if d < 0.0 && !self.cfg.net {
                        // A meter that went down was reset (counted from zero), or is a glitch.
                        if self.cfg.resetting {
                            Some(new)
                        } else {
                            tracing::debug!("utility meter {}: ignoring decrease {old} → {new}", self.name);
                            None
                        }
                    } else {
                        Some(d)
                    }
                }
            }
        };
        i.last_valid = Some(new);
        i.dirty = true;
        if let Some(d) = delta.filter(|d| self.cfg.net || *d >= 0.0) {
            let t = i.tariff;
            if let Some(m) = i.meters.get_mut(t) {
                m.value += d;
            }
        }
    }

    fn reset_all(&self, now: DateTime<Utc>, ctx: &Context) {
        {
            let mut i = self.inner.lock();
            for m in i.meters.iter_mut() {
                reset(m, now);
            }
        }
        self.save(true);
        self.publish(ctx);
    }

    fn publish(&self, ctx: &Context) {
        let tz = self.tz();
        let src = self.hub.states.get(&self.cfg.source);
        let sa = |k: &str| src.as_ref().and_then(|s| s.attributes.get(k).cloned());
        let next = self.next_reset(Utc::now());
        let i = self.inner.lock();
        for (n, m) in i.meters.iter().enumerate() {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(m.name));
            a.insert("source".into(), json!(self.cfg.source));
            a.insert("status".into(), json!(if n == i.tariff { "collecting" } else { "paused" }));
            a.insert("last_period".into(), json!(fmt_round(m.last_period, 6)));
            a.insert("last_valid_state".into(), i.last_valid.map(|v| json!(fmt_round(v, 6))).unwrap_or(Value::Null));
            a.insert("last_reset".into(), json!(m.last_reset.with_timezone(&tz).to_rfc3339()));
            a.insert("meter_period".into(), json!(self.cfg.cycle));
            a.insert("next_reset".into(), next.map(|t| json!(t.with_timezone(&tz).to_rfc3339())).unwrap_or(Value::Null));
            if let Some(t) = &m.tariff {
                a.insert("tariff".into(), json!(t));
            }
            for k in ["unit_of_measurement", "device_class"] {
                if let Some(v) = sa(k) {
                    a.insert(k.into(), v);
                }
            }
            a.insert("state_class".into(), json!(if self.cfg.net { "total" } else { "total_increasing" }));
            self.hub.set_state(&m.id, &fmt_round(m.value, 6), a, ctx.clone());
        }
        if let Some(s) = &self.select {
            let opts: Vec<String> = i.meters.iter().filter_map(|m| m.tariff.clone()).collect();
            let cur = opts.get(i.tariff).cloned().unwrap_or_default();
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(self.name));
            a.insert("options".into(), json!(opts));
            a.insert("icon".into(), json!("mdi:clock-outline"));
            self.hub.set_state(s, &cur, a, ctx.clone());
        }
    }
}

fn reset(m: &mut Meter, now: DateTime<Utc>) {
    m.last_period = m.value;
    m.value = 0.0;
    m.last_reset = now;
}

fn local_to_utc(tz: Tz, n: NaiveDateTime) -> DateTime<Utc> {
    let mut t = n;
    for _ in 0..4 {
        if let Some(x) = tz.from_local_datetime(&t).earliest() {
            return x.with_timezone(&Utc);
        }
        t += Duration::minutes(30);
    }
    Utc.from_utc_datetime(&n)
}

fn first_of(y: i32, m: u32) -> NaiveDateTime {
    let (y, m) = if m > 12 { (y + (m as i32 - 1) / 12, (m - 1) % 12 + 1) } else { (y, m) };
    NaiveDate::from_ymd_opt(y, m, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).unwrap_or_default()
}

/// The first cycle boundary strictly after `after` (local time, shifted by `offset`).
pub fn next_reset(cycle: &str, offset: Duration, tz: Tz, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let l = after.with_timezone(&tz).naive_local() - offset;
    let day = l.date().and_hms_opt(0, 0, 0)?;
    let (y, m) = (l.year(), l.month());
    let next_month_matching = |every: u32| {
        let mut nm = m + 1;
        while (nm - 1) % every != 0 {
            nm += 1;
        }
        first_of(y, nm)
    };
    let b = match cycle {
        "quarter-hourly" => day + Duration::minutes(((l.hour() * 60 + l.minute()) / 15 * 15 + 15) as i64),
        "hourly" => day + Duration::hours(l.hour() as i64 + 1),
        "daily" => day + Duration::days(1),
        "weekly" => day + Duration::days(7 - l.weekday().num_days_from_monday() as i64),
        "monthly" => next_month_matching(1),
        "bimonthly" => next_month_matching(2),
        "quarterly" => next_month_matching(3),
        "yearly" => first_of(y + 1, 1),
        _ => return None,
    };
    Some(local_to_utc(tz, b + offset))
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let now = Utc::now();
        match (call.domain.as_str(), call.service.as_str()) {
            ("utility_meter", "reset") => {
                {
                    let mut i = self.inner.lock();
                    let all = call.entity_ids.iter().any(|id| Some(id) == self.select.as_ref());
                    for m in i.meters.iter_mut().filter(|m| all || call.entity_ids.contains(&m.id)) {
                        reset(m, now);
                    }
                }
                self.save(true);
            }
            ("utility_meter", "calibrate") => {
                let v = call.get_f64("value").ok_or_else(|| anyhow!("value is required"))?;
                {
                    let mut i = self.inner.lock();
                    for m in i.meters.iter_mut().filter(|m| call.entity_ids.contains(&m.id)) {
                        m.value = v;
                    }
                }
                self.save(true);
            }
            ("select", s @ ("select_option" | "select_next" | "select_previous" | "select_first" | "select_last")) => {
                {
                    let mut i = self.inner.lock();
                    let n = i.meters.len();
                    i.tariff = match s {
                        "select_option" => {
                            let o = call.get_str("option").unwrap_or_default();
                            i.meters.iter().position(|m| m.tariff.as_deref() == Some(o)).ok_or_else(|| anyhow!("unknown tariff '{o}'"))?
                        }
                        "select_next" => (i.tariff + 1) % n,
                        "select_previous" => (i.tariff + n - 1) % n,
                        "select_first" => 0,
                        _ => n - 1,
                    };
                }
                self.save(true);
            }
            (d, s) => bail!("{d}.{s} is not supported by a utility meter"),
        }
        self.publish(&call.context);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn cycle_boundaries() {
        let tz: Tz = "Europe/Amsterdam".parse().unwrap();
        let at = |y, mo, d, h, mi| Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap();
        // 2026-12-06 is a Sunday; 10:20 local = 09:20 UTC.
        let now = at(2026, 12, 6, 9, 20);
        let z = Duration::zero();
        assert_eq!(next_reset("quarter-hourly", z, tz, now), Some(at(2026, 12, 6, 9, 30)));
        assert_eq!(next_reset("hourly", z, tz, now), Some(at(2026, 12, 6, 10, 0)));
        assert_eq!(next_reset("daily", z, tz, now), Some(at(2026, 12, 6, 23, 0)));
        assert_eq!(next_reset("weekly", z, tz, now), Some(at(2026, 12, 6, 23, 0)), "Monday 00:00 local");
        assert_eq!(next_reset("monthly", z, tz, now), Some(at(2026, 12, 31, 23, 0)));
        assert_eq!(next_reset("bimonthly", z, tz, at(2026, 2, 10, 0, 0)), Some(at(2026, 2, 28, 23, 0)), "March 1st");
        assert_eq!(next_reset("quarterly", z, tz, at(2026, 2, 10, 0, 0)), Some(at(2026, 3, 31, 22, 0)), "April 1st (summer time)");
        assert_eq!(next_reset("yearly", z, tz, now), Some(at(2026, 12, 31, 23, 0)));
        assert_eq!(next_reset("none", z, tz, now), None);
        // Monthly on the 15th.
        assert_eq!(next_reset("monthly", Duration::days(14), tz, now), Some(at(2026, 12, 14, 23, 0)));
        assert_eq!(next_reset("monthly", Duration::days(14), tz, at(2026, 12, 20, 0, 0)), Some(at(2027, 1, 14, 23, 0)));
        // Exactly on a boundary → the following one.
        assert_eq!(next_reset("hourly", z, tz, at(2026, 12, 6, 10, 0)), Some(at(2026, 12, 6, 11, 0)));
    }

    fn src(h: &Hub, v: &str) {
        h.states.set(
            "sensor.grid",
            v,
            json!({"unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"}).as_object().cloned().unwrap(),
            false,
            Context::new(),
        );
    }

    #[tokio::test]
    async fn counts_with_tariffs_and_resets() {
        let (h, _d) = hub();
        src(&h, "100");
        let _c =
            setup(&h, &UtilityMeter, "utility_meter", "u1", json!({"name": "Energy", "source": "sensor.grid", "cycle": "daily", "tariffs": "peak, offpeak"}))
                .await
                .unwrap();
        assert_eq!(state(&h, "sensor.energy_peak"), "0");
        assert_eq!(state(&h, "select.energy"), "peak");
        assert_eq!(attr(&h, "sensor.energy_peak", "unit_of_measurement"), json!("kWh"));
        assert_eq!(attr(&h, "sensor.energy_peak", "state_class"), json!("total_increasing"));
        assert_eq!(attr(&h, "sensor.energy_offpeak", "status"), json!("paused"));
        src(&h, "101.5");
        wait_for(|| state(&h, "sensor.energy_peak") == "1.5", "peak counts").await;
        call(&h, "select", "select_option", json!({"entity_id": "select.energy", "option": "offpeak"})).await.unwrap();
        assert_eq!(attr(&h, "sensor.energy_offpeak", "status"), json!("collecting"));
        src(&h, "102");
        wait_for(|| state(&h, "sensor.energy_offpeak") == "0.5", "offpeak counts").await;
        // Source meter reset to zero: counted from zero.
        src(&h, "0.25");
        wait_for(|| state(&h, "sensor.energy_offpeak") == "0.75", "source reset").await;
        assert_eq!(state(&h, "sensor.energy_peak"), "1.5");
        call(&h, "utility_meter", "calibrate", json!({"entity_id": "sensor.energy_peak", "value": 10})).await.unwrap();
        assert_eq!(state(&h, "sensor.energy_peak"), "10");
        call(&h, "utility_meter", "reset", json!({"entity_id": "select.energy"})).await.unwrap();
        assert_eq!(state(&h, "sensor.energy_peak"), "0");
        assert_eq!(attr(&h, "sensor.energy_peak", "last_period"), json!("10"));
        assert_eq!(attr(&h, "sensor.energy_offpeak", "last_period"), json!("0.75"));
        assert!(call(&h, "select", "select_option", json!({"entity_id": "select.energy", "option": "nope"})).await.is_err());
    }

    #[tokio::test]
    async fn an_impossible_offset_is_refused() {
        let (h, _d) = hub();
        for offset in [json!(-1e300), json!(1e300), json!("-1e300"), json!("NaN"), json!(28)] {
            let opts = json!({"name": "E", "source": "sensor.grid", "cycle": "daily", "offset": offset});
            assert!(setup(&h, &UtilityMeter, "utility_meter", "u1", opts).await.is_err(), "{offset}");
        }
    }

    #[tokio::test]
    async fn restores_and_counts_downtime() {
        let (h, _d) = hub();
        src(&h, "50");
        let c = setup(&h, &UtilityMeter, "utility_meter", "u1", json!({"name": "Daily", "source": "sensor.grid", "cycle": "daily"})).await.unwrap();
        src(&h, "53");
        wait_for(|| state(&h, "sensor.daily") == "3", "counted").await;
        stop(c);
        // Consumption while the hub was down is counted on start.
        src(&h, "54");
        let _c = setup(&h, &UtilityMeter, "utility_meter", "u1", json!({"name": "Daily", "source": "sensor.grid", "cycle": "daily"})).await.unwrap();
        assert_eq!(state(&h, "sensor.daily"), "4");
        // Missed reset: last_reset two days ago.
        stop(_c);
        let mut st = h.states.get("sensor.daily").unwrap();
        st.attributes.insert("last_reset".into(), json!((Utc::now() - Duration::days(2)).to_rfc3339()));
        h.states.set("sensor.daily", &st.state, st.attributes, false, Context::new());
        h.storage.delete("utility_meter/u1").unwrap();
        let _c2 = setup(&h, &UtilityMeter, "utility_meter", "u1", json!({"name": "Daily", "source": "sensor.grid", "cycle": "daily"})).await.unwrap();
        assert_eq!(state(&h, "sensor.daily"), "0");
        assert_eq!(attr(&h, "sensor.daily", "last_period"), json!("4"));
    }

    #[tokio::test]
    async fn delta_values_and_net() {
        let (h, _d) = hub();
        src(&h, "1");
        let _c = setup(&h, &UtilityMeter, "utility_meter", "u1", json!({"name": "Delta", "source": "sensor.grid", "delta_values": true})).await.unwrap();
        assert_eq!(state(&h, "sensor.delta"), "1");
        src(&h, "2");
        wait_for(|| state(&h, "sensor.delta") == "3", "deltas add up").await;
        let _n = setup(&h, &UtilityMeter, "utility_meter", "u2", json!({"name": "Net", "source": "sensor.grid", "net_consumption": true})).await.unwrap();
        src(&h, "1.5");
        wait_for(|| state(&h, "sensor.net") == "-0.5", "net goes down").await;
        assert_eq!(attr(&h, "sensor.net", "state_class"), json!("total"));
    }
}
