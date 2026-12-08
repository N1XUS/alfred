//! Energy price over the planning horizon: flat, time-of-use windows, a price
//! sensor with a forecast attribute (Nord Pool `raw_today`/`raw_tomorrow`,
//! Tibber/Octopus-style `forecast`/`prices` lists of `{start, value|price}`),
//! or a tariff `select` (utility_meter) mapped through `select_prices`.

use super::config::{hhmm, Tariff, TariffKind};
use crate::core::State;
use chrono::{DateTime, Duration, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::Value;

/// Price of a TOU tariff at a local minute of day. Periods may overlap: the narrowest one covering
/// the minute wins (03:00–04:00 at 0.10 inside 23:00–05:00 at 0.15 → 0.10 from 03 to 04), the lower
/// price on a tie; outside every period the standard price.
pub fn tou_price(t: &Tariff, minute: u32) -> f64 {
    let mut best: Option<(u32, f64)> = None;
    for w in &t.windows {
        let (Some(f), Some(to)) = (hhmm(&w.from), hhmm(&w.to)) else { continue };
        let inside = if f <= to { minute >= f && minute < to } else { minute >= f || minute < to };
        if !inside {
            continue;
        }
        let len = (to + 1440 - f) % 1440;
        if best.is_none_or(|(l, p)| len < l || (len == l && w.price < p)) {
            best = Some((len, w.price));
        }
    }
    best.map_or(t.price, |b| b.1)
}


fn parse_time(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc))
}

/// `(start, price)` points from a price sensor's attributes.
pub fn sensor_points(st: &State) -> Vec<(DateTime<Utc>, f64)> {
    let mut out = vec![];
    for key in ["forecast", "prices", "raw_today", "raw_tomorrow", "today", "tomorrow", "rates"] {
        let Some(list) = st.attributes.get(key).and_then(Value::as_array) else { continue };
        for item in list {
            let t = ["start", "startsAt", "datetime", "from", "valid_from", "time"].iter().find_map(|k| item.get(*k).and_then(parse_time));
            let p = ["value", "price", "total", "value_inc_vat"].iter().find_map(|k| item.get(*k).and_then(Value::as_f64));
            if let (Some(t), Some(p)) = (t, p) {
                out.push((t, p));
            }
        }
    }
    out.sort_by_key(|p| p.0);
    out.dedup_by_key(|p| p.0);
    out
}

/// Electric price per step start over the horizon.
pub fn forecast(t: &Tariff, tz: Tz, start: DateTime<Utc>, step_h: f64, steps: usize, entity: Option<&State>) -> Vec<f64> {
    let step = Duration::seconds((step_h * 3600.0) as i64);
    let times: Vec<DateTime<Utc>> = (0..steps).map(|k| start + step * k as i32).collect();
    match t.kind {
        TariffKind::Flat => vec![t.price; steps],
        TariffKind::Tou => times
            .iter()
            .map(|x| {
                let l = x.with_timezone(&tz);
                tou_price(t, l.hour() * 60 + l.minute())
            })
            .collect(),
        TariffKind::Sensor => {
            let cur = entity.and_then(|s| s.as_f64()).unwrap_or(t.price);
            let pts = entity.map(sensor_points).unwrap_or_default();
            times
                .iter()
                .map(|x| pts.iter().rev().find(|p| p.0 <= *x && *x - p.0 < Duration::hours(2)).map(|p| p.1).unwrap_or(cur))
                .collect()
        }
        TariffKind::Select => {
            let cur = entity.and_then(|s| t.select_prices.get(&s.state).copied()).unwrap_or(t.price);
            vec![cur; steps]
        }
    }
}

/// Cheap / normal / expensive relative to the horizon's price range.
pub fn level(price: f64, all: &[f64]) -> &'static str {
    let (lo, hi) = all.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
    if !lo.is_finite() || hi - lo < 1e-6 {
        return "normal";
    }
    let f = (price - lo) / (hi - lo);
    if f <= 0.25 {
        "cheap"
    } else if f >= 0.75 {
        "expensive"
    } else {
        "normal"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::heating::config::TouWindow;

    #[test]
    fn the_narrowest_overlapping_period_sets_the_price() {
        let w = |from: &str, to: &str, price: f64| TouWindow { from: from.into(), to: to.into(), price };
        let t = Tariff { kind: TariffKind::Tou, price: 0.35, windows: vec![w("23:00", "05:00", 0.15), w("03:00", "04:00", 0.10)], ..Default::default() };
        let at = |h: u32, m: u32| tou_price(&t, h * 60 + m);
        assert_eq!(at(23, 30), 0.15);
        assert_eq!(at(2, 59), 0.15);
        assert_eq!(at(3, 0), 0.10);
        assert_eq!(at(3, 59), 0.10);
        assert_eq!(at(4, 0), 0.15);
        assert_eq!(at(5, 0), 0.35);
        // Same period twice: the lower price.
        let dup = Tariff { windows: vec![w("12:00", "14:00", 0.2), w("12:00", "14:00", 0.18)], ..t.clone() };
        assert_eq!(tou_price(&dup, 13 * 60), 0.18);
    }
}
