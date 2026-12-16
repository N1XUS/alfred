//! Energy dashboard: user-selected meters grouped by source, summed from
//! long-term statistics (`change` of total/total_increasing sensors).

use crate::core::statistics::{self, Period};
use crate::core::Hub;
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

const K_CFG: &str = "energy/config";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnergyConfig {
    #[serde(default)]
    pub grid_import: Vec<String>,
    #[serde(default)]
    pub grid_export: Vec<String>,
    #[serde(default)]
    pub solar: Vec<String>,
    #[serde(default)]
    pub battery_in: Vec<String>,
    #[serde(default)]
    pub battery_out: Vec<String>,
    #[serde(default)]
    pub gas: Vec<String>,
    #[serde(default)]
    pub water: Vec<String>,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub price_per_kwh: Option<f64>,
    #[serde(default)]
    pub currency: Option<String>,
}

pub const SOURCES: [&str; 7] = ["grid_import", "grid_export", "solar", "battery_in", "battery_out", "gas", "water"];

impl EnergyConfig {
    fn source(&self, k: &str) -> &[String] {
        match k {
            "grid_import" => &self.grid_import,
            "grid_export" => &self.grid_export,
            "solar" => &self.solar,
            "battery_in" => &self.battery_in,
            "battery_out" => &self.battery_out,
            "gas" => &self.gas,
            "water" => &self.water,
            _ => &[],
        }
    }
}

pub fn config(hub: &Hub) -> EnergyConfig {
    hub.storage.get(K_CFG).ok().flatten().unwrap_or_default()
}

pub fn set_config(hub: &Hub, mut c: EnergyConfig) -> Result<EnergyConfig> {
    let clean = |v: &mut Vec<String>| {
        v.retain(|e| crate::core::valid_entity_id(e));
        v.dedup();
    };
    for v in [&mut c.grid_import, &mut c.grid_export, &mut c.solar, &mut c.battery_in, &mut c.battery_out, &mut c.gas, &mut c.water, &mut c.devices] {
        clean(v);
    }
    if c.price_per_kwh.is_some_and(|p| !p.is_finite() || p < 0.0) {
        anyhow::bail!("price_per_kwh must be a non-negative number");
    }
    hub.storage.set(K_CFG, &c)?;
    Ok(c)
}

/// Per-bucket `change` summed over several meters.
fn sum_series(stats: &Map<String, Value>, ids: &[String]) -> BTreeMap<String, f64> {
    let mut m: BTreeMap<String, f64> = BTreeMap::new();
    for id in ids {
        for r in stats.get(id).and_then(Value::as_array).into_iter().flatten() {
            if let (Some(s), Some(c)) = (r.get("start").and_then(Value::as_str), r.get("change").and_then(Value::as_f64)) {
                *m.entry(s.to_owned()).or_default() += c;
            }
        }
    }
    m
}

fn as_series(m: &BTreeMap<String, f64>) -> Value {
    Value::Array(m.iter().map(|(s, v)| json!({ "start": s, "value": (v * 1000.0).round() / 1000.0 })).collect())
}

/// Cost of hourly kWh (keyed by RFC 3339 hour start) under a time-of-use tariff.
pub fn tou_cost(hourly: &BTreeMap<String, f64>, t: &crate::integrations::heating::config::Tariff, tz: chrono_tz::Tz) -> f64 {
    use chrono::Timelike;
    let sum: f64 = hourly
        .iter()
        .filter_map(|(s, kwh)| {
            let l = DateTime::parse_from_rfc3339(s).ok()?.with_timezone(&tz);
            Some(kwh * crate::integrations::heating::tariff::tou_price(t, l.hour() * 60 + l.minute()))
        })
        .sum();
    (sum * 100.0).round() / 100.0
}

pub fn summary(hub: &Hub, start: DateTime<Utc>, end: DateTime<Utc>, period: Period) -> Result<Value> {
    let c = config(hub);
    let mut ids: Vec<String> = SOURCES.iter().flat_map(|k| c.source(k).iter().cloned()).collect();
    ids.extend(c.devices.iter().cloned());
    ids.sort();
    ids.dedup();
    let stats = statistics::query(hub, &ids, start, end, period)?;
    let mut series = Map::new();
    let mut totals = Map::new();
    for k in SOURCES {
        let s = sum_series(&stats, c.source(k));
        totals.insert(k.into(), json!((s.values().sum::<f64>() * 1000.0).round() / 1000.0));
        series.insert(k.into(), as_series(&s));
    }
    let mut devices = Map::new();
    for d in &c.devices {
        devices.insert(d.clone(), as_series(&sum_series(&stats, std::slice::from_ref(d))));
    }
    series.insert("devices".into(), Value::Object(devices));
    let t = |k: &str| totals.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let (solar, export, import) = (t("solar"), t("grid_export"), t("grid_import"));
    totals.insert("self_consumed_solar".into(), json!(((solar - export).max(0.0) * 1000.0).round() / 1000.0));
    // Time-of-use tariff (cheaper hours): price each hour of grid import at its own price.
    let tou = crate::integrations::heating::runtime()
        .map(|r| r.config().tariff)
        .filter(|t| t.kind == crate::integrations::heating::config::TariffKind::Tou && !t.windows.is_empty());
    if let Some(t) = tou.filter(|_| !c.grid_import.is_empty()) {
        let hourly = statistics::query(hub, &c.grid_import, start, end, Period::Hour)?;
        totals.insert("cost".into(), json!(tou_cost(&sum_series(&hourly, &c.grid_import), &t, hub.core_config().tz())));
    } else if let Some(p) = c.price_per_kwh {
        totals.insert("cost".into(), json!(((import * p) * 100.0).round() / 100.0));
    }
    let period_s = period.as_str();
    Ok(json!({
        "period": period_s,
        "start": start.to_rfc3339(),
        "end": end.to_rfc3339(),
        "series": series,
        "totals": totals,
        "currency": c.currency,
        "units": { "energy": "kWh", "gas": "m³", "water": "L" },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cheaper_hours_price_each_hour_of_grid_import() {
        use crate::integrations::heating::config::{Tariff, TariffKind, TouWindow};
        let t = Tariff {
            kind: TariffKind::Tou,
            price: 0.30,
            windows: vec![TouWindow { from: "23:00".into(), to: "07:00".into(), price: 0.10 }],
            ..Default::default()
        };
        let tz: chrono_tz::Tz = "Europe/Bucharest".parse().unwrap();
        // 21:00 and 22:00 UTC are 23:00 and 00:00 local (cheap); 06:00 UTC is 08:00 local.
        let hourly: BTreeMap<String, f64> = [("2026-01-05T21:00:00+00:00", 2.0), ("2026-01-05T22:00:00+00:00", 3.0), ("2026-01-06T06:00:00+00:00", 1.0)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        assert_eq!(tou_cost(&hourly, &t, tz), 0.8);
    }
    use crate::core::storage::{HistoryPoint, Storage};
    use chrono::Duration;

    #[test]
    fn summary_sums_sources() {
        let (s, d) = Storage::temp();
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        let mut a = Map::new();
        a.insert("state_class".into(), json!("total_increasing"));
        for id in ["sensor.grid", "sensor.solar", "sensor.export"] {
            h.set_state(id, "0", a.clone(), crate::core::Context::new());
        }
        let now = Utc::now();
        let base = statistics::floor_hour(now) - Duration::hours(3);
        let put = |id: &str, vals: [f64; 3]| {
            for (i, v) in vals.iter().enumerate() {
                h.storage
                    .history_append(&[(
                        id.to_owned(),
                        HistoryPoint {
                            state: v.to_string(),
                            attributes: Default::default(),
                            last_changed: base + Duration::hours(i as i64) + Duration::minutes(5),
                        },
                    )])
                    .unwrap();
            }
        };
        put("sensor.grid", [10.0, 12.0, 15.0]);
        put("sensor.solar", [0.0, 3.0, 4.0]);
        put("sensor.export", [0.0, 1.0, 1.5]);
        set_config(
            &h,
            EnergyConfig {
                grid_import: vec!["sensor.grid".into()],
                solar: vec!["sensor.solar".into()],
                grid_export: vec!["sensor.export".into(), "bad id".into()],
                price_per_kwh: Some(0.3),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(config(&h).grid_export, vec!["sensor.export"], "invalid ids dropped");
        statistics::compile_pending(&h, now).unwrap();
        let s = summary(&h, base, now + Duration::hours(1), Period::Day).unwrap();
        assert_eq!(s["totals"]["grid_import"], 5.0, "{s}");
        assert_eq!(s["totals"]["solar"], 4.0);
        assert_eq!(s["totals"]["self_consumed_solar"], 2.5);
        assert_eq!(s["totals"]["cost"], 1.5);
    }
}
