//! Occupancy evidence from the rest of the hub (pure over a list of states):
//! PIR / mmWave sensors, door contacts, media playing, manual switching,
//! power jumps, and "everyone is away".

use super::engine::{fade, Evidence, Kind, Params};
use crate::core::State;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;

/// Entities that must never count as evidence: our own outputs and learned guesses.
pub fn is_derived(st: &State) -> bool {
    st.entity_id.contains(".learned_") || st.attributes.get("room_presence").and_then(Value::as_bool) == Some(true)
}

fn secs(now: DateTime<Utc>, t: DateTime<Utc>) -> f64 {
    (now - t).num_milliseconds() as f64 / 1000.0
}

/// Evidence from the states of one area (node entities and derived entities already excluded).
pub fn area_evidence(states: &[State], power_jumps: &HashMap<String, DateTime<Utc>>, p: &Params, now: DateTime<Utc>) -> Vec<Evidence> {
    let mut out = vec![];
    for st in states {
        if st.is_unavailable() || is_derived(st) {
            continue;
        }
        let name = st.name();
        let age = secs(now, st.last_changed);
        let dc = st.attributes.get("device_class").and_then(Value::as_str).unwrap_or("");
        let id = st.entity_id.as_str();
        let ev = |kind, weight: f64, text: String| Evidence { kind, source: id.to_owned(), weight, text };
        match st.domain() {
            "binary_sensor" => {
                let presence = matches!(dc, "occupancy" | "presence") || id.contains("presence") || id.contains("mmwave");
                let motion = presence || dc == "motion" || (dc.is_empty() && (id.contains("motion") || id.contains("pir")));
                let door = matches!(dc, "door" | "garage_door") || (dc == "opening" && id.contains("door"));
                if motion {
                    let (kind, w) = if presence { (Kind::Presence, 0.95) } else { (Kind::Motion, 0.85) };
                    if st.state == "on" {
                        out.push(ev(kind, w, format!("{name} detects {}", if presence { "presence" } else { "motion" })));
                    } else if age < p.hold_s {
                        out.push(ev(kind, fade(w, age, p.hold_s), format!("{name} saw motion {age:.0} s ago")));
                    } else if age > 300.0 {
                        // A room sensor that has been clear for a while argues against occupancy.
                        let w = if presence { -0.6 } else { -0.35 };
                        out.push(ev(kind, w, format!("{name} clear for {:.0} min", age / 60.0)));
                    }
                } else if door && age < 120.0 {
                    out.push(ev(Kind::Door, fade(0.3, age, 120.0), format!("{name} {} {age:.0} s ago", if st.state == "on" { "opened" } else { "closed" })));
                }
            }
            "media_player" if st.state == "playing" => out.push(ev(Kind::Media, 0.5, format!("{name} is playing"))),
            "light" | "switch" | "fan" | "cover" | "input_boolean" if st.context.user_id.is_some() && age < 600.0 => {
                out.push(ev(Kind::Manual, fade(0.6, age, 600.0), format!("{name} switched by hand {:.0} min ago", age / 60.0)));
            }
            "sensor" => {
                if let Some(t) = power_jumps.get(id) {
                    let a = secs(now, *t);
                    if a < 300.0 {
                        out.push(ev(Kind::Power, fade(0.35, a, 300.0), format!("{name} power changed {a:.0} s ago")));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Whole-house evidence: everyone tracked is away.
pub fn house_evidence(persons: &[State]) -> Option<Evidence> {
    let tracked: Vec<&State> = persons.iter().filter(|s| !s.is_unavailable()).collect();
    if !tracked.is_empty() && tracked.iter().all(|s| s.state != "home") {
        return Some(Evidence { kind: Kind::House, source: "person".into(), weight: -0.6, text: "everyone is away".into() });
    }
    None
}

/// Is a power sensor change a jump worth noting (≥ 30 W)?
pub fn power_jump(old: Option<&Value>, new: &Value) -> bool {
    let num = |v: &Value| v.get("state").and_then(Value::as_str).and_then(|s| s.parse::<f64>().ok());
    let is_power = |v: &Value| {
        let a = v.get("attributes");
        a.and_then(|a| a.get("device_class")).and_then(Value::as_str) == Some("power")
            || matches!(a.and_then(|a| a.get("unit_of_measurement")).and_then(Value::as_str), Some("W" | "kW"))
    };
    if !is_power(new) {
        return false;
    }
    let kw = new.get("attributes").and_then(|a| a.get("unit_of_measurement")).and_then(Value::as_str) == Some("kW");
    match (old.and_then(num), num(new)) {
        (Some(a), Some(b)) => (b - a).abs() * if kw { 1000.0 } else { 1.0 } >= 30.0,
        _ => false,
    }
}
