//! Shared helpers for presence device trackers that only see "this device is
//! reachable right now" (router client lists, ping): the `consider_home`
//! grace period that keeps sleeping phones from flapping, and the common
//! `device_tracker` attributes.

use crate::core::Attributes;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;

/// Default grace period after a device was last seen (HA's `consider_home`).
pub const DEFAULT_CONSIDER_HOME_S: f64 = 180.0;

/// Upper bound for any grace period (7 days): larger values (or `1e18` from a
/// service call) would overflow chrono arithmetic.
pub const MAX_CONSIDER_HOME_S: f64 = 7.0 * 86_400.0;

/// A user-supplied grace period in seconds, clamped to `0..=7 days` (NaN → 0).
pub fn clamp_consider_home_s(secs: f64) -> f64 {
    if secs.is_nan() {
        0.0
    } else {
        secs.clamp(0.0, MAX_CONSIDER_HOME_S)
    }
}

/// [`clamp_consider_home_s`] as a chrono `Duration`.
pub fn consider_home(secs: f64) -> Duration {
    Duration::seconds(clamp_consider_home_s(secs) as i64)
}

/// Presence verdict for one tracker.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// `home` | `not_home`.
    pub state: &'static str,
    /// Plain-language reason ("seen 40 s ago on 5 GHz", "not seen for 12 min").
    pub reason: String,
    /// Seconds until a home device turns `not_home` if it stays unseen.
    pub away_in_s: Option<i64>,
}

/// `home` while the device was seen within `consider_home`, else `not_home`.
pub fn verdict(last_seen: Option<DateTime<Utc>>, now: DateTime<Utc>, consider_home: Duration) -> Verdict {
    match last_seen {
        Some(t) => {
            let ago = (now - t).max(Duration::zero());
            if ago <= consider_home {
                let left = (consider_home - ago).num_seconds();
                let reason = if ago.num_seconds() < 5 {
                    "connected now".to_owned()
                } else {
                    format!("last seen {} ago (within the {} grace period)", human(ago), human(consider_home))
                };
                Verdict { state: "home", reason, away_in_s: Some(left) }
            } else {
                Verdict { state: "not_home", reason: format!("not seen for {} (grace period {})", human(ago), human(consider_home)), away_in_s: None }
            }
        }
        None => Verdict { state: "not_home", reason: "not seen since tracking started".into(), away_in_s: None },
    }
}

/// "45 s", "3 min", "2 h 5 min".
pub fn human(d: Duration) -> String {
    let s = d.num_seconds().max(0);
    if s < 90 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", (s + 30) / 60)
    } else {
        let m = (s % 3600) / 60;
        if m == 0 {
            format!("{} h", s / 3600)
        } else {
            format!("{} h {m} min", s / 3600)
        }
    }
}

/// Common attributes of a router/ping tracker.
pub fn base_attrs(name: &str, source_type: &str, v: &Verdict, last_seen: Option<DateTime<Utc>>, consider_home: Duration) -> Attributes {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(name));
    a.insert("source_type".into(), json!(source_type));
    a.insert("icon".into(), json!(if v.state == "home" { "cellphone" } else { "cellphone-off" }));
    a.insert("last_seen".into(), json!(last_seen.map(|t| t.to_rfc3339())));
    a.insert("consider_home".into(), json!(consider_home.num_seconds()));
    a.insert("reason".into(), json!(v.reason));
    a
}

/// `last_seen` attribute of a stored state (survives restarts).
pub fn last_seen_attr(a: &Attributes) -> Option<DateTime<Utc>> {
    a.get("last_seen").and_then(|v| v.as_str()).and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grace_period_keeps_sleeping_phones_home() {
        let now = Utc::now();
        let ch = Duration::seconds(180);
        assert_eq!(verdict(Some(now), now, ch).state, "home");
        assert_eq!(verdict(Some(now), now, ch).reason, "connected now");
        let v = verdict(Some(now - Duration::seconds(120)), now, ch);
        assert_eq!((v.state, v.away_in_s), ("home", Some(60)));
        assert!(v.reason.contains("2 min ago"), "{}", v.reason);
        let v = verdict(Some(now - Duration::seconds(181)), now, ch);
        assert_eq!(v.state, "not_home");
        assert!(v.reason.contains("3 min"), "{}", v.reason);
        assert_eq!(verdict(None, now, ch).state, "not_home");
        // Clock skew (last_seen in the future) counts as seen now.
        assert_eq!(verdict(Some(now + Duration::seconds(30)), now, ch).state, "home");
    }

    #[test]
    fn human_durations() {
        assert_eq!(human(Duration::seconds(45)), "45 s");
        assert_eq!(human(Duration::seconds(180)), "3 min");
        assert_eq!(human(Duration::seconds(7500)), "2 h 5 min");
        assert_eq!(human(Duration::seconds(7200)), "2 h");
    }

    #[test]
    fn last_seen_roundtrip() {
        let now = Utc::now();
        let v = verdict(Some(now), now, Duration::seconds(180));
        let a = base_attrs("Phone", "router", &v, Some(now), Duration::seconds(180));
        assert_eq!(last_seen_attr(&a).unwrap().timestamp(), now.timestamp());
        assert_eq!(a["consider_home"], 180);
    }

    #[test]
    fn consider_home_is_bounded() {
        assert_eq!(consider_home(1e18), Duration::seconds(MAX_CONSIDER_HOME_S as i64));
        assert_eq!(consider_home(-5.0), Duration::zero());
        assert_eq!(consider_home(f64::NAN), Duration::zero());
        assert_eq!(consider_home(300.0), Duration::seconds(300));
    }
}
