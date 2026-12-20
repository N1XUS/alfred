//! When to look: once per departure and once per night, after the house stayed so for a while.

use super::Mode;
use crate::core::Hub;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// The house must stay away / asleep this long.
pub const SETTLE_MIN: i64 = 5;
/// A shorter return (GPS jitter, a restart) is not a return.
const RETURN_MIN: i64 = 2;
/// A "home" this soon after our own fix may only be that fix: without people to track, the learned
/// house state reads a closing garage door or a switched light as someone moving about …
const ECHO_MIN: i64 = 3;
/// … and goes back to "away" after about half an hour of silence. Longer: someone is really there.
const ECHO_RETURN_MIN: i64 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum House {
    /// `certain`: a tracked person is home.
    Home {
        certain: bool,
    },
    Quiet(Mode),
}

/// The house now; `None`: cannot tell (nothing is started or ended by that).
///
/// People decide who is home when there are any (the learned state adds "sleeping"); without
/// them the learned state alone does.
pub fn house(hub: &Hub) -> Option<House> {
    let learned = hub.states.get("sensor.learned_house_state").filter(|s| !s.is_unavailable()).map(|s| match s.state.as_str() {
        "away" => House::Quiet(Mode::Away),
        "sleeping" => House::Quiet(Mode::Sleeping),
        _ => House::Home { certain: false },
    });
    let persons = hub.states.domain("person");
    if persons.is_empty() {
        return learned;
    }
    if persons.iter().any(|p| p.state == "home") {
        return Some(match learned {
            Some(House::Quiet(Mode::Sleeping)) => House::Quiet(Mode::Sleeping),
            _ => House::Home { certain: true },
        });
    }
    if persons.iter().all(|p| !p.is_unavailable()) {
        return Some(House::Quiet(Mode::Away));
    }
    learned.filter(|h| matches!(h, House::Quiet(_)))
}

/// Where the house is in its day (kv `house/all_clear/track`, so a restart does not repeat a check).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// The first reading is only a baseline: the house did not just become so.
    #[serde(default)]
    started: bool,
    /// Away / sleeping now; `None`: someone is home and awake.
    #[serde(default)]
    quiet: Option<Mode>,
    #[serde(default)]
    since: Option<DateTime<Utc>>,
    /// Checked since someone was last home and awake.
    #[serde(default)]
    done: Vec<Mode>,
    /// Home again since, not yet counted as a return.
    #[serde(default)]
    home_since: Option<DateTime<Utc>>,
    /// That return may be the echo of our own fix.
    #[serde(default)]
    echo: bool,
    #[serde(default)]
    pub fixed_at: Option<DateTime<Utc>>,
}

impl Track {
    /// After a hub restart: a check still due waits its time again (devices reconnect first).
    pub fn resume(&mut self, now: DateTime<Utc>) {
        self.home_since = None;
        self.since = self.since.map(|_| now);
    }

    /// One reading of the house. `Some`: look now.
    pub fn step(&mut self, house: Option<House>, now: DateTime<Utc>) -> Option<Mode> {
        let house = house?;
        let first = !std::mem::replace(&mut self.started, true);
        match house {
            House::Home { certain } => {
                self.quiet?;
                if self.home_since.is_none() {
                    self.home_since = Some(now);
                    self.echo = self.fixed_at.is_some_and(|t| now - t <= Duration::minutes(ECHO_MIN));
                }
                let need = if self.echo && !certain { ECHO_RETURN_MIN } else { RETURN_MIN };
                if self.home_since.is_some_and(|t| now - t >= Duration::minutes(need)) {
                    *self = Track { started: true, fixed_at: self.fixed_at, ..Default::default() };
                }
                None
            }
            House::Quiet(m) => {
                let back = self.home_since.take().is_some();
                if self.quiet != Some(m) || back {
                    self.quiet = Some(m);
                    self.since = Some(now);
                }
                if first {
                    self.done.push(m);
                }
                if self.done.contains(&m) || self.since.is_none_or(|t| now - t < Duration::minutes(SETTLE_MIN)) {
                    return None;
                }
                self.done.push(m);
                Some(m)
            }
        }
    }
}
