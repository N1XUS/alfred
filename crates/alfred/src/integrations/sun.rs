//! Sun: `sun.sun` entity plus NOAA solar position / event calculations used
//! by the automation engine (sun triggers and conditions).

use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context, Hub};
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SunEvent {
    Sunrise,
    Sunset,
    /// Civil dawn (sun 6° below horizon, rising).
    Dawn,
    /// Civil dusk (sun 6° below horizon, setting).
    Dusk,
    /// Solar noon.
    Noon,
}

impl SunEvent {
    /// Parse `sunrise`, `sunset`, `dawn`, `dusk`, `noon`.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_lowercase().as_str() {
            "sunrise" => Self::Sunrise,
            "sunset" => Self::Sunset,
            "dawn" => Self::Dawn,
            "dusk" => Self::Dusk,
            "noon" | "solar_noon" => Self::Noon,
            _ => return None,
        })
    }
}

/// Zenith used for sunrise/sunset (refraction + solar disc radius).
const ZENITH_HORIZON: f64 = 90.833;
const ZENITH_CIVIL: f64 = 96.0;

fn julian_day(t: DateTime<Utc>) -> f64 {
    t.timestamp_millis() as f64 / 86_400_000.0 + 2_440_587.5
}

/// (declination°, equation of time in minutes) — NOAA.
fn solar_params(jd: f64) -> (f64, f64) {
    let jc = (jd - 2_451_545.0) / 36_525.0;
    let l0 = (280.46646 + jc * (36000.76983 + jc * 0.0003032)).rem_euclid(360.0);
    let m = 357.52911 + jc * (35999.05029 - 0.0001537 * jc);
    let e = 0.016708634 - jc * (0.000042037 + 0.0000001267 * jc);
    let mr = m.to_radians();
    let c = mr.sin() * (1.914602 - jc * (0.004817 + 0.000014 * jc)) + (2.0 * mr).sin() * (0.019993 - 0.000101 * jc) + (3.0 * mr).sin() * 0.000289;
    let true_long = l0 + c;
    let omega = (125.04 - 1934.136 * jc).to_radians();
    let app_long = true_long - 0.00569 - 0.00478 * omega.sin();
    let mean_obliq = 23.0 + (26.0 + (21.448 - jc * (46.815 + jc * (0.00059 - jc * 0.001813))) / 60.0) / 60.0;
    let obliq = mean_obliq + 0.00256 * omega.cos();
    let decl = (obliq.to_radians().sin() * app_long.to_radians().sin()).asin().to_degrees();
    let y = (obliq.to_radians() / 2.0).tan().powi(2);
    let l0r = l0.to_radians();
    let eq_time = 4.0
        * (y * (2.0 * l0r).sin() - 2.0 * e * mr.sin() + 4.0 * e * y * mr.sin() * (2.0 * l0r).cos() - 0.5 * y * y * (4.0 * l0r).sin() - 1.25 * e * e * (2.0 * mr).sin())
            .to_degrees();
    (decl, eq_time)
}

/// Solar position at `at`: (elevation°, azimuth°). Elevation includes
/// atmospheric refraction.
pub fn solar_position(lat: f64, lon: f64, at: DateTime<Utc>) -> (f64, f64) {
    let (elev, az) = geometric_position(lat, lon, at);
    (elev + refraction(elev), az)
}

fn geometric_position(lat: f64, lon: f64, at: DateTime<Utc>) -> (f64, f64) {
    let (decl, eq_time) = solar_params(julian_day(at));
    let minutes = at.timestamp().rem_euclid(86_400) as f64 / 60.0 + f64::from(at.timestamp_subsec_millis()) / 60_000.0;
    let tst = (minutes + eq_time + 4.0 * lon).rem_euclid(1440.0);
    let ha = if tst / 4.0 < 0.0 { tst / 4.0 + 180.0 } else { tst / 4.0 - 180.0 };
    let (latr, declr, har) = (lat.to_radians(), decl.to_radians(), ha.to_radians());
    let cos_zen = (latr.sin() * declr.sin() + latr.cos() * declr.cos() * har.cos()).clamp(-1.0, 1.0);
    let zen = cos_zen.acos();
    let denom = latr.cos() * zen.sin();
    let az = if denom.abs() < 1e-9 {
        if lat > 0.0 {
            180.0
        } else {
            0.0
        }
    } else {
        let a = ((latr.sin() * zen.cos() - declr.sin()) / denom).clamp(-1.0, 1.0).acos().to_degrees();
        if ha > 0.0 {
            (a + 180.0).rem_euclid(360.0)
        } else {
            (540.0 - a).rem_euclid(360.0)
        }
    };
    (90.0 - zen.to_degrees(), az)
}

/// NOAA approximation of atmospheric refraction (degrees).
fn refraction(elev: f64) -> f64 {
    if elev > 85.0 {
        return 0.0;
    }
    let te = elev.to_radians().tan();
    let arcsec = if elev > 5.0 {
        58.1 / te - 0.07 / te.powi(3) + 0.000086 / te.powi(5)
    } else if elev > -0.575 {
        1735.0 + elev * (-518.2 + elev * (103.4 + elev * (-12.79 + elev * 0.711)))
    } else {
        -20.772 / te
    };
    arcsec / 3600.0
}

/// Event time (UTC) belonging to the UTC calendar day `date`, or `None` if it
/// does not happen (polar day/night).
fn event_on(lat: f64, lon: f64, event: SunEvent, date: NaiveDate) -> Option<DateTime<Utc>> {
    let midnight = Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0)?);
    let at_minutes = |m: f64| midnight + Duration::milliseconds((m * 60_000.0).round() as i64);
    // Solar noon (2 iterations for equation-of-time accuracy).
    let mut noon = 720.0 - 4.0 * lon;
    for _ in 0..2 {
        let (_, eq) = solar_params(julian_day(at_minutes(noon)));
        noon = 720.0 - 4.0 * lon - eq;
    }
    let (zenith, sign) = match event {
        SunEvent::Noon => return Some(at_minutes(noon)),
        SunEvent::Sunrise => (ZENITH_HORIZON, -1.0),
        SunEvent::Sunset => (ZENITH_HORIZON, 1.0),
        SunEvent::Dawn => (ZENITH_CIVIL, -1.0),
        SunEvent::Dusk => (ZENITH_CIVIL, 1.0),
    };
    let mut t = noon;
    for _ in 0..3 {
        let (decl, eq) = solar_params(julian_day(at_minutes(t)));
        let (latr, declr) = (lat.to_radians(), decl.to_radians());
        let cos_ha = zenith.to_radians().cos() / (latr.cos() * declr.cos()) - latr.tan() * declr.tan();
        if !(-1.0..=1.0).contains(&cos_ha) || !cos_ha.is_finite() {
            return None;
        }
        let ha = cos_ha.acos().to_degrees();
        t = 720.0 - 4.0 * (lon - sign * ha) - eq;
    }
    Some(at_minutes(t))
}

/// Next occurrence of `event` strictly after `after`. `None` only if it does
/// not happen within a year (or coordinates are invalid).
pub fn next_sun_event(lat: f64, lon: f64, event: SunEvent, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return None;
    }
    let start = after.date_naive().pred_opt()?;
    start.iter_days().take(370).filter_map(|d| event_on(lat, lon, event, d)).find(|t| *t > after)
}

/// Whether the sun is above the horizon (sunrise/sunset definition).
pub fn is_sun_up(lat: f64, lon: f64, at: DateTime<Utc>) -> bool {
    geometric_position(lat, lon, at).0 > 90.0 - ZENITH_HORIZON
}

/// State + attributes of `sun.sun` at `now`.
pub fn sun_state(lat: f64, lon: f64, now: DateTime<Utc>) -> (String, Attributes) {
    let (elev, az) = solar_position(lat, lon, now);
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!("Sun"));
    a.insert("icon".into(), json!(if is_sun_up(lat, lon, now) { "white-balance-sunny" } else { "weather-night" }));
    let fmt = |e| next_sun_event(lat, lon, e, now).map(|t| json!(t.to_rfc3339())).unwrap_or(Value::Null);
    a.insert("next_dawn".into(), fmt(SunEvent::Dawn));
    a.insert("next_dusk".into(), fmt(SunEvent::Dusk));
    a.insert("next_midnight".into(), next_sun_event(lat, lon, SunEvent::Noon, now - Duration::hours(12)).map(|t| json!((t + Duration::hours(12)).to_rfc3339())).unwrap_or(Value::Null));
    a.insert("next_noon".into(), fmt(SunEvent::Noon));
    a.insert("next_rising".into(), fmt(SunEvent::Sunrise));
    a.insert("next_setting".into(), fmt(SunEvent::Sunset));
    a.insert("elevation".into(), json!((elev * 100.0).round() / 100.0));
    a.insert("azimuth".into(), json!((az * 100.0).round() / 100.0));
    let rising = next_sun_event(lat, lon, SunEvent::Noon, now).is_some_and(|n| n - now < Duration::hours(12));
    a.insert("rising".into(), json!(rising));
    let st = if is_sun_up(lat, lon, now) { "above_horizon" } else { "below_horizon" };
    (st.into(), a)
}

/// Seconds until the next moment `sun.sun` should be refreshed.
fn next_update(lat: f64, lon: f64, now: DateTime<Utc>) -> std::time::Duration {
    const POSITION_EVERY: i64 = 600;
    let next_event = [SunEvent::Sunrise, SunEvent::Sunset, SunEvent::Dawn, SunEvent::Dusk, SunEvent::Noon]
        .into_iter()
        .filter_map(|e| next_sun_event(lat, lon, e, now))
        .min()
        .map(|t| (t - now).num_milliseconds().max(0) + 500)
        .unwrap_or(i64::MAX);
    std::time::Duration::from_millis(next_event.min(POSITION_EVERY * 1000) as u64)
}

fn update(hub: &Arc<Hub>, entity_id: &str) -> (f64, f64) {
    let cfg = hub.core_config();
    let (st, a) = sun_state(cfg.latitude, cfg.longitude, Utc::now());
    hub.set_state(entity_id, &st, a, Context::new());
    (cfg.latitude, cfg.longitude)
}

pub struct Sun;

#[async_trait]
impl Integration for Sun {
    fn domain(&self) -> &'static str {
        "sun"
    }
    fn name(&self) -> &'static str {
        "Sun"
    }
    fn description(&self) -> &'static str {
        "Sun position, sunrise and sunset for the home location"
    }
    fn single_instance(&self) -> bool {
        true
    }
    fn auto_setup(&self) -> bool {
        true
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let id = ctx.add_entity("sun", "sun", "Sun", None, None, None);
        let hub = ctx.hub.clone();
        let mut events = hub.bus.subscribe();
        let (mut lat, mut lon) = update(&hub, &id);
        ctx.spawn(async move {
            loop {
                let sleep = tokio::time::sleep(next_update(lat, lon, Utc::now()));
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        _ = &mut sleep => break,
                        ev = crate::core::bus::recv(&mut events) => match ev {
                            Some(e) if e.event_type == "core_config_updated" => break,
                            Some(_) => {}
                            None => return,
                        },
                    }
                }
                (lat, lon) = update(&hub, &id);
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMS: (f64, f64) = (52.37, 4.89);

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn assert_near(actual: Option<DateTime<Utc>>, expected: &str, tol_min: i64) {
        let a = actual.expect("event exists");
        let diff = (a - utc(expected)).num_seconds().abs();
        assert!(diff <= tol_min * 60, "got {a}, expected {expected} (diff {diff}s)");
    }

    #[test]
    fn amsterdam_summer_solstice() {
        // timeanddate.com: 2024-06-21 sunrise 05:18 CEST, sunset 22:06 CEST, noon 13:42.
        let after = utc("2024-06-21T00:00:00Z");
        assert_near(next_sun_event(AMS.0, AMS.1, SunEvent::Sunrise, after), "2024-06-21T03:18:00Z", 2);
        assert_near(next_sun_event(AMS.0, AMS.1, SunEvent::Sunset, after), "2024-06-21T20:06:00Z", 2);
        assert_near(next_sun_event(AMS.0, AMS.1, SunEvent::Noon, after), "2024-06-21T11:42:00Z", 2);
        let dawn = next_sun_event(AMS.0, AMS.1, SunEvent::Dawn, after).unwrap();
        let rise = next_sun_event(AMS.0, AMS.1, SunEvent::Sunrise, after).unwrap();
        let gap = (rise - dawn).num_minutes();
        assert!((40..=60).contains(&gap), "civil twilight {gap} min");
        let dusk = next_sun_event(AMS.0, AMS.1, SunEvent::Dusk, after).unwrap();
        assert!(dusk > next_sun_event(AMS.0, AMS.1, SunEvent::Sunset, after).unwrap());
    }

    #[test]
    fn amsterdam_winter_solstice() {
        // 2024-12-21 sunrise 08:48 CET, sunset 16:29 CET.
        let after = utc("2024-12-21T00:00:00Z");
        assert_near(next_sun_event(AMS.0, AMS.1, SunEvent::Sunrise, after), "2024-12-21T07:48:00Z", 2);
        assert_near(next_sun_event(AMS.0, AMS.1, SunEvent::Sunset, after), "2024-12-21T15:29:00Z", 2);
    }

    #[test]
    fn next_event_is_strictly_after() {
        let after = utc("2024-06-21T12:00:00Z");
        // Today's sunrise has passed → tomorrow's.
        assert_near(next_sun_event(AMS.0, AMS.1, SunEvent::Sunrise, after), "2024-06-22T03:18:00Z", 2);
        // West of Greenwich, evening events cross the UTC date line.
        let sf = next_sun_event(37.77, -122.42, SunEvent::Sunset, utc("2024-06-21T00:00:00Z")).unwrap();
        assert_near(Some(sf), "2024-06-21T03:35:00Z", 3);
    }

    #[test]
    fn polar_night_skips_to_return_of_sun() {
        // Tromsø: no sunrise between late Nov and mid Jan.
        let r = next_sun_event(69.65, 18.96, SunEvent::Sunrise, utc("2024-12-21T00:00:00Z")).unwrap();
        assert_eq!(r.format("%Y-%m").to_string(), "2025-01", "{r}");
        assert!(!is_sun_up(69.65, 18.96, utc("2024-12-21T11:00:00Z")));
    }

    #[test]
    fn position_and_state() {
        let noon = utc("2024-06-21T11:42:00Z");
        let (elev, az) = solar_position(AMS.0, AMS.1, noon);
        // 90 - 52.37 + 23.44 ≈ 61.07
        assert!((elev - 61.07).abs() < 0.3, "elev {elev}");
        assert!((az - 180.0).abs() < 2.0, "az {az}");
        let (_, az_morning) = solar_position(AMS.0, AMS.1, utc("2024-06-21T06:00:00Z"));
        assert!((60.0..120.0).contains(&az_morning), "{az_morning}");
        assert!(is_sun_up(AMS.0, AMS.1, noon));
        assert!(!is_sun_up(AMS.0, AMS.1, utc("2024-06-21T23:00:00Z")));
        let (st, a) = sun_state(AMS.0, AMS.1, utc("2024-06-21T08:00:00Z"));
        assert_eq!(st, "above_horizon");
        assert_eq!(a["rising"], true);
        assert_eq!(a["next_setting"].as_str().unwrap()[..13], *"2024-06-21T20");
        let (st, a) = sun_state(AMS.0, AMS.1, utc("2024-06-21T21:00:00Z"));
        assert_eq!(st, "below_horizon");
        assert_eq!(a["rising"], false);
        assert_eq!(SunEvent::parse("Sunset"), Some(SunEvent::Sunset));
    }
}
