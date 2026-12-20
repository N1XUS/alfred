//! What is not in order right now: a read-only look at the hub's states.

use super::Mode;
use crate::core::features::media_player as mp;
use crate::core::{Hub, State};
use crate::savings::waste::plugs_drawing;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// A plug counts as drawing heavily from here (iron, heater, oven; not a TV on standby).
pub const HEAVY_W: f64 = 100.0;
const OPENING_CLASSES: &[&str] = &["door", "window", "garage_door", "opening"];
const COVER_CLASSES: &[&str] = &["garage", "gate", "door"];

/// What is wrong, in the order it is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A lock that is not locked.
    Lock,
    /// A garage, gate or door cover that is not closed.
    Cover,
    /// A door or window sensor that is open.
    Opening,
    /// A plug drawing [`HEAVY_W`] or more.
    Plug,
    Light,
    /// Playing (only when away).
    Media,
    /// Disarmed (only when away; information, nothing to fix).
    Alarm,
    /// A lock, door or cover of this check that does not answer: cannot tell.
    Unavailable,
}

impl Kind {
    /// Kinds with a fix: lock, close or turn off; never unlock, open or disarm.
    pub const FIXABLE: [Kind; 5] = [Kind::Lock, Kind::Cover, Kind::Plug, Kind::Light, Kind::Media];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Lock => "lock",
            Kind::Cover => "cover",
            Kind::Opening => "opening",
            Kind::Plug => "plug",
            Kind::Light => "light",
            Kind::Media => "media",
            Kind::Alarm => "alarm",
            Kind::Unavailable => "unavailable",
        }
    }

    pub fn fixable(s: &str) -> Option<Kind> {
        Self::FIXABLE.into_iter().find(|k| k.as_str() == s.trim())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub kind: Kind,
    pub entity_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watts: Option<f64>,
    /// `domain.service` that puts it right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<&'static str>,
}

fn class(s: &State) -> &str {
    s.attributes.get("device_class").and_then(Value::as_str).unwrap_or_default()
}

/// A group repeats its members, which are looked at themselves.
fn is_group(s: &State) -> bool {
    s.attributes.get("entity_id").and_then(Value::as_array).is_some_and(|m| !m.is_empty())
}

fn media_fix(s: &State) -> &'static str {
    let f = s.attributes.get("supported_features").and_then(Value::as_u64).unwrap_or(mp::TURN_OFF);
    if f & mp::TURN_OFF != 0 {
        "media_player.turn_off"
    } else if f & mp::STOP != 0 {
        "media_player.media_stop"
    } else {
        "media_player.media_pause"
    }
}

/// Everything not in order for `mode`, most important first. `exclude`: entities left out.
pub fn look(hub: &Hub, mode: Mode, exclude: &[String]) -> Vec<Finding> {
    let mut out: Vec<Finding> = vec![];
    let mut add = |kind: Kind, s: &State, watts: Option<f64>, fix: Option<&'static str>| {
        let area = hub.registry.entity_area(&s.entity_id).and_then(|a| hub.registry.area(&a)).map(|a| a.name);
        out.push(Finding { kind, entity_id: s.entity_id.clone(), name: s.name(), area, state: s.state.clone(), watts, fix });
    };
    let states = |domain: &str| {
        hub.states
            .domain(domain)
            .into_iter()
            .filter(|s| !exclude.contains(&s.entity_id) && !is_group(s) && !hub.registry.entity(&s.entity_id).is_some_and(|e| e.disabled))
    };
    for s in states("lock") {
        match s.state.as_str() {
            "locked" => {}
            _ if s.is_unavailable() => add(Kind::Unavailable, &s, None, None),
            _ => add(Kind::Lock, &s, None, Some("lock.lock")),
        }
    }
    // Devices whose cover is already told: their own door sensor says the same thing.
    let mut told: BTreeSet<String> = BTreeSet::new();
    for s in states("cover").filter(|s| COVER_CLASSES.contains(&class(s))) {
        if s.state == "closed" {
            continue;
        }
        if s.is_unavailable() {
            add(Kind::Unavailable, &s, None, None);
            continue;
        }
        told.extend(hub.registry.entity(&s.entity_id).and_then(|e| e.device_id));
        add(Kind::Cover, &s, None, Some("cover.close_cover"));
    }
    for s in states("binary_sensor").filter(|s| OPENING_CLASSES.contains(&class(s))) {
        if s.is_unavailable() {
            add(Kind::Unavailable, &s, None, None);
        } else if s.state == "on" && !hub.registry.entity(&s.entity_id).and_then(|e| e.device_id).is_some_and(|d| told.contains(&d)) {
            add(Kind::Opening, &s, None, None);
        }
    }
    let heating = crate::integrations::heating::runtime().map(|rt| rt.status()).unwrap_or(Value::Null);
    for (s, w) in plugs_drawing(hub, &heating, HEAVY_W) {
        if !exclude.contains(&s.entity_id) && !is_group(&s) {
            add(Kind::Plug, &s, Some(w.round()), Some("switch.turn_off"));
        }
    }
    for s in states("light").filter(|s| s.state == "on") {
        add(Kind::Light, &s, None, Some("light.turn_off"));
    }
    if mode == Mode::Away {
        for s in states("media_player").filter(|s| s.state == "playing") {
            add(Kind::Media, &s, None, Some(media_fix(&s)));
        }
        for s in states("alarm_control_panel").filter(|s| s.state == "disarmed") {
            add(Kind::Alarm, &s, None, None);
        }
    }
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)).then_with(|| a.entity_id.cmp(&b.entity_id)));
    out
}

/// The fix of `f` shows in the entity's state. One that stopped answering is not "done".
pub fn settled(hub: &Hub, f: &Finding) -> bool {
    let Some(s) = hub.states.get(&f.entity_id) else { return false };
    match f.kind {
        Kind::Lock => s.state == "locked",
        Kind::Cover => s.state == "closed",
        Kind::Plug | Kind::Light => s.state == "off",
        Kind::Media => s.state != "playing" && !s.is_unavailable(),
        _ => false,
    }
}
