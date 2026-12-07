//! Time & date sensors (`sensor.time`, `sensor.date`) in the hub time zone,
//! updated on minute boundaries.

use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context};
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Timelike};
use serde_json::json;
use std::time::Duration;

pub struct TimeDate;

/// (time "HH:MM", date "YYYY-MM-DD") for a local time.
pub fn format_time_date<Tz: TimeZone>(t: &DateTime<Tz>) -> (String, String)
where
    Tz::Offset: std::fmt::Display,
{
    (t.format("%H:%M").to_string(), t.format("%Y-%m-%d").to_string())
}

/// Time until the next full minute (plus a small margin).
pub fn until_next_minute<Tz: TimeZone>(t: &DateTime<Tz>) -> Duration {
    let into = u64::from(t.second()) * 1000 + u64::from(t.timestamp_subsec_millis().min(999));
    Duration::from_millis(60_000 - into.min(59_999) + 20)
}

#[async_trait]
impl Integration for TimeDate {
    fn domain(&self) -> &'static str {
        "time_date"
    }
    fn name(&self) -> &'static str {
        "Time & Date"
    }
    fn description(&self) -> &'static str {
        "Current time and date sensors in the home time zone"
    }
    fn single_instance(&self) -> bool {
        true
    }
    fn auto_setup(&self) -> bool {
        true
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let time_id = ctx.add_entity("time", "sensor", "Time", None, None, None);
        let date_id = ctx.add_entity("date", "sensor", "Date", None, None, None);
        let hub = ctx.hub.clone();
        let attrs = |name: &str, icon: &str| -> Attributes { json!({"friendly_name": name, "icon": icon}).as_object().cloned().unwrap_or_default() };
        let update = move || {
            let now = hub.now_local();
            let (t, d) = format_time_date(&now);
            hub.set_state(&time_id, &t, attrs("Time", "clock-outline"), Context::new());
            hub.set_state(&date_id, &d, attrs("Date", "calendar"), Context::new());
            until_next_minute(&now)
        };
        let first = update();
        ctx.spawn(async move {
            let mut wait = first;
            loop {
                tokio::time::sleep(wait).await;
                wait = update();
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn formats_in_time_zone() {
        let t = Utc.with_ymd_and_hms(2024, 12, 31, 23, 30, 15).unwrap().with_timezone(&chrono_tz::Europe::Amsterdam);
        assert_eq!(format_time_date(&t), ("00:30".to_owned(), "2025-01-01".to_owned()));
        let w = until_next_minute(&t);
        assert!(w >= Duration::from_millis(44_900) && w <= Duration::from_millis(45_100), "{w:?}");
        let exact = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        assert!(until_next_minute(&exact) > Duration::from_secs(59));
    }
}
