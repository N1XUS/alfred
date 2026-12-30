//! What a touch panel shows besides devices: the weather, and the room's temperature with the
//! heating plan ahead.

use super::panel::Thermometer;
use crate::core::{Context, Hub, State, Target};
use chrono::{DateTime, Datelike, Duration, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Half an hour between the points of the curve, twelve hours to each side.
const STEP_MIN: i64 = 30;
const SIDE: usize = 24;
/// How far ahead rain is worth a word.
const RAIN_AHEAD_H: i64 = 12;
const DAYS: usize = 4;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum When {
    #[default]
    Never = 0,
    /// It stops then.
    Until = 1,
    /// It starts then.
    From = 2,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Weather {
    /// A condition of `weather.*` entities.
    pub sky: String,
    pub temperature: String,
    pub next: String,
    pub when: When,
    pub at: String,
    /// `weekday:condition:high:low;…` from tomorrow, Sunday = 0.
    pub days: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Curve {
    /// Tenths of a degree, comma separated; empty: not known.
    pub points: String,
    /// Which point is now.
    pub at: i32,
    pub now: String,
    /// The next temperature the heating aims for, and when.
    pub next: String,
    pub next_at: String,
    pub from: String,
    pub to: String,
}

fn wet(condition: &str) -> bool {
    matches!(condition, "rainy" | "pouring" | "snowy" | "snowy-rainy" | "hail" | "lightning-rainy")
}

fn whole(t: f64) -> String {
    // No "−0".
    format!("{:.0}°", t.round() + 0.0).replace('-', "−")
}

fn clock(t: DateTime<Utc>, tz: Tz) -> String {
    t.with_timezone(&tz).format("%H:%M").to_string()
}

fn time_of(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.get("datetime")?.as_str()?).ok().map(|t| t.with_timezone(&Utc))
}

fn condition_of(v: &Value) -> Option<&str> {
    v.get("condition").and_then(Value::as_str)
}

pub fn weather(now_is: &State, hourly: &[Value], daily: &[Value], now: DateTime<Utc>, tz: Tz) -> Option<Weather> {
    if now_is.is_unavailable() {
        return None;
    }
    let sky = now_is.state.clone();
    let mut out = Weather { temperature: whole(now_is.attr_f64("temperature")?), ..Default::default() };
    let ahead = hourly.iter().filter_map(|h| Some((time_of(h)?, condition_of(h)?))).filter(|(t, _)| *t > now && *t <= now + Duration::hours(RAIN_AHEAD_H));
    let raining = wet(&sky);
    if let Some((t, next)) = ahead.into_iter().find(|(_, c)| wet(c) != raining) {
        out.when = if raining { When::Until } else { When::From };
        out.next = next.to_owned();
        out.at = clock(t, tz);
    }
    let today = now.with_timezone(&tz).date_naive();
    let days = daily.iter().filter_map(|d| {
        let day = time_of(d)?.with_timezone(&tz).date_naive();
        let t = |k: &str| d.get(k).and_then(Value::as_f64).map(whole).unwrap_or_default();
        (day > today).then(|| format!("{}:{}:{}:{}", day.weekday().num_days_from_sunday(), condition_of(d).unwrap_or_default(), t("temperature"), t("templow")))
    });
    out.days = days.take(DAYS).collect::<Vec<_>>().join(";");
    out.sky = sky;
    Some(out)
}

/// The first weather service of the home.
fn service(hub: &Hub) -> Option<State> {
    hub.states.domain("weather").into_iter().filter(|s| !s.is_unavailable()).min_by(|a, b| a.entity_id.cmp(&b.entity_id))
}

/// The temperature outside now; empty: unknown.
pub fn outside(hub: &Hub) -> String {
    service(hub).and_then(|s| s.attr_f64("temperature")).map(whole).unwrap_or_default()
}

/// From the first weather service of the home.
pub async fn read_weather(hub: &Arc<Hub>) -> Option<Weather> {
    let st = service(hub)?;
    let forecast = |kind: &'static str| {
        let (hub, id) = (hub.clone(), st.entity_id.clone());
        async move {
            let data: Map<String, Value> = Map::from_iter([("type".to_owned(), json!(kind))]);
            // A service without this kind of forecast: the rest is still worth showing.
            let r = hub.call_service("weather", "get_forecasts", Target::entities([id.as_str()]), data, Context::new()).await.ok()?;
            r.response.get(&id)?.get("forecast")?.as_array().cloned()
        }
    };
    let (hourly, daily) = tokio::join!(forecast("hourly"), forecast("daily"));
    let tz = hub.config.read().tz();
    weather(&st, &hourly.unwrap_or_default(), &daily.unwrap_or_default(), Utc::now(), tz)
}

/// The heating's plan for a room: temperatures expected and aimed for.
#[derive(Debug, Default)]
pub struct Plan {
    pub times: Vec<DateTime<Utc>>,
    pub air: Vec<f64>,
    pub ideal: Vec<f64>,
}

fn plan_of(area: &str) -> Option<Plan> {
    let rt = crate::integrations::heating::runtime()?;
    let zone = rt.cfg.read().zones.iter().find(|z| z.area_id.as_deref() == Some(area))?.id.clone();
    let live = rt.live.lock();
    let p = live.plan.as_ref()?;
    let z = p.zones.iter().find(|z| z.id == zone)?;
    let times = p.times.iter().map(|t| DateTime::parse_from_rfc3339(t).map(|t| t.with_timezone(&Utc))).collect::<Result<_, _>>().ok()?;
    Some(Plan { times, air: z.air.clone(), ideal: z.ideal.clone() })
}

/// `past`: measurements, oldest first (`None`: not known from then on).
pub fn curve(past: &[(DateTime<Utc>, Option<f64>)], current: Option<f64>, plan: Option<&Plan>, now: DateTime<Utc>, tz: Tz) -> Option<Curve> {
    let step = Duration::minutes(STEP_MIN);
    // The plan's value at `t`: that of the step it falls in.
    let planned = |values: &[f64], t: DateTime<Utc>| -> Option<f64> {
        let p = plan?;
        let i = p.times.partition_point(|x| *x <= t).checked_sub(1)?;
        values.get(i).copied().filter(|v| v.is_finite())
    };
    let ahead: Vec<Option<f64>> = plan.map(|p| (1..=SIDE as i32).map(|i| planned(&p.air, now + step * i)).collect()).unwrap_or_default();
    let ahead = if ahead.iter().any(Option::is_some) { ahead } else { vec![] };
    let back = if ahead.is_empty() { 2 * SIDE } else { SIDE };
    let start = now - step * back as i32;
    let measured = |t: DateTime<Utc>| past.partition_point(|(x, _)| *x <= t).checked_sub(1).and_then(|i| past[i].1);
    let mut points: Vec<Option<f64>> = (0..back as i32).map(|i| measured(start + step * i)).collect();
    points.push(current.or_else(|| measured(now)));
    points.extend(ahead.iter().copied());
    if points.iter().flatten().count() < 2 {
        return None;
    }
    let mut out = Curve {
        points: points.iter().map(|p| p.map(|t| format!("{:.0}", t * 10.0)).unwrap_or_default()).collect::<Vec<_>>().join(","),
        at: back as i32,
        now: current.map(|t| format!("{t:.1}°")).unwrap_or_default(),
        from: clock(start, tz),
        to: clock(start + step * (points.len() as i32 - 1), tz),
        ..Default::default()
    };
    if let Some(p) = plan {
        let aim = planned(&p.ideal, now);
        let change = p.times.iter().zip(&p.ideal).find(|(t, v)| **t > now && **t <= now + Duration::hours(24) && aim.is_some_and(|a| (**v - a).abs() >= 0.5));
        if let Some((t, v)) = change {
            out.next = if (v - v.round()).abs() < 0.05 { whole(*v) } else { format!("{v:.1}°") };
            out.next_at = clock(*t, tz);
        }
    }
    Some(out)
}

/// The curve of the room `area`, measured by `by`.
pub async fn read_curve(hub: &Arc<Hub>, area: &str, by: Thermometer) -> Option<Curve> {
    let now = Utc::now();
    let current = by.read(&hub.states.get(&by.entity_id)?);
    let store = hub.clone();
    let start = now - Duration::minutes(STEP_MIN * 2 * SIDE as i64);
    let past = tokio::task::spawn_blocking(move || {
        let list = store.storage.history(&by.entity_id, start, now, 50_000).unwrap_or_default();
        list.into_iter().map(|p| (p.last_changed, by.value(&p.state, &p.attributes))).collect::<Vec<_>>()
    })
    .await
    .ok()?;
    let tz = hub.config.read().tz();
    curve(&past, current, plan_of(area).as_ref(), now, tz)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn rain_and_the_days_ahead() {
        let (h, _d) = crate::testkit::hub();
        let state = |c: &str| {
            h.set_state("weather.home", c, Map::from_iter([("temperature".to_owned(), json!(-0.4))]).into_iter().collect(), Context::new());
            h.states.get("weather.home").unwrap()
        };
        let now = at("2026-12-30T13:20:00Z");
        let hour = |t: &str, c: &str| json!({"datetime": format!("2026-12-30T{t}:00Z"), "condition": c});
        let hourly = [hour("13:00", "rainy"), hour("14:00", "pouring"), hour("16:00", "cloudy"), hour("18:00", "rainy")];
        let day = |d: &str, t: f64| json!({"datetime": format!("{d}T22:00:00Z"), "condition": "snowy", "temperature": t, "templow": -6.4});
        let daily = [day("2026-12-29", 1.0), day("2026-12-30", -1.2), day("2026-12-31", 0.0)];
        let tz = chrono_tz::Europe::Kyiv;
        let w = weather(&state("rainy"), &hourly, &daily, now, tz).unwrap();
        assert_eq!((w.temperature.as_str(), w.when, w.at.as_str()), ("0°", When::Until, "18:00"));
        assert_eq!(w.days, "4:snowy:−1°:−6°;5:snowy:0°:−6°", "from tomorrow, in local days");
        let w = weather(&state("cloudy"), &hourly, &[], now, tz).unwrap();
        assert_eq!((w.when, w.next.as_str(), w.at.as_str(), w.days.as_str()), (When::From, "pouring", "16:00", ""));
        assert_eq!(weather(&state("sunny"), &[], &[], now, tz).unwrap().when, When::Never);
        assert_eq!(weather(&state("unavailable"), &[], &[], now, tz), None);
    }

    #[test]
    fn measured_then_planned() {
        let now = at("2026-12-30T12:10:00Z");
        let past = [(at("2026-12-29T12:10:00Z"), Some(19.0)), (at("2026-12-30T06:00:00Z"), Some(21.04)), (at("2026-12-30T10:00:00Z"), None)];
        let c = curve(&past, Some(21.4), None, now, chrono_tz::UTC).unwrap();
        let points: Vec<&str> = c.points.split(',').collect();
        assert_eq!((points.len(), c.at, points[0], points[48], points[47]), (49, 48, "190", "214", ""));
        assert_eq!((c.now.as_str(), c.next.as_str(), c.from.as_str(), c.to.as_str()), ("21.4°", "", "12:10", "12:10"));

        let times: Vec<_> = (0..72).map(|i| at("2026-12-30T12:00:00Z") + Duration::minutes(30 * i)).collect();
        let ideal = times.iter().map(|t| if *t < at("2026-12-30T22:00:00Z") { 21.0 } else { 19.5 }).collect();
        let plan = Plan { air: vec![20.0; times.len()], ideal, times };
        let c = curve(&past, Some(21.4), Some(&plan), now, chrono_tz::UTC).unwrap();
        let points: Vec<&str> = c.points.split(',').collect();
        assert_eq!((points.len(), c.at, points[0], points[24], points[25], points[48]), (49, 24, "190", "214", "200", "200"));
        assert_eq!((c.next.as_str(), c.next_at.as_str(), c.from.as_str(), c.to.as_str()), ("19.5°", "22:00", "00:10", "00:10"));

        // A plan that ended long ago is its last step for ever: nothing to show.
        assert_eq!(curve(&[], None, None, now, chrono_tz::UTC), None);
    }
}
