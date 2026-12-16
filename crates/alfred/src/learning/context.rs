//! Learned context → entity outputs (state + confidence + explanation), next
//! expected routine events, and device anomalies.

use super::journal::*;
use super::live::{threshold_json, House, Live, Output};
use super::topology::{fmt_minute, Role, Topology};
use super::train::{describe_routine, Routine, Trained};
use crate::core::slugify;
use serde::Serialize;
use serde_json::{json, Value};

pub const ROUTINE_KINDS: [&str; 4] = ["wake", "leave", "return", "bedtime"];

/// Areas worth an occupancy entity: those with motion, doors, lights or media.
pub fn occupancy_areas(topo: &Topology) -> Vec<String> {
    topo.areas
        .keys()
        .filter(|a| [Role::Motion, Role::Light, Role::Media, Role::Door].iter().any(|r| !topo.in_area(a, *r).is_empty()))
        .filter(|a| !topo.in_area(a, Role::Motion).is_empty() || !topo.in_area(a, Role::Media).is_empty() || topo.in_area(a, Role::Light).len() >= 2)
        .cloned()
        .collect()
}

pub fn occupancy_entity(area: &str) -> String {
    format!("binary_sensor.learned_{}_occupied", slugify(area))
}

/// Next expected occurrence of a routine after `now`.
pub fn next_routine<'a>(kind: &str, trained: &'a Trained, topo: &Topology, now: u32, house: Option<House>) -> Option<(u32, &'a Routine)> {
    let today = topo.day(now);
    for k in 0..8 {
        let day = today + k;
        let start = topo.day_start(day);
        let dt = trained.day_type_of(topo.weekday(start + 43_200));
        let Some(r) = trained.routine(kind, dt) else { continue };
        let t = start + (r.minute * 60.0) as u32;
        if t <= now {
            continue;
        }
        // Already happened today?
        let skip = match kind {
            "wake" => k == 0 && house.is_some_and(|h| h != House::Sleeping) && t - now < 4 * 3600,
            "leave" => k == 0 && house == Some(House::Away),
            "return" => k == 0 && house.is_some_and(|h| h != House::Away) && t - now > 6 * 3600 && house != Some(House::Sleeping),
            "bedtime" => house == Some(House::Sleeping) && t - now < 6 * 3600,
            _ => false,
        };
        if skip {
            continue;
        }
        return Some((t, r));
    }
    None
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Anomaly {
    pub key: String,
    /// unusual_activity | stuck_on | stuck_value | silent_sensor | power_pattern | battery_drain
    pub kind: String,
    pub entity_id: Option<String>,
    pub title: String,
    pub explanation: String,
    pub since: chrono::DateTime<chrono::Utc>,
    /// info | warning
    pub severity: String,
}

/// Device anomalies from learned baselines + the latest journaled values.
pub fn device_anomalies(trained: &Trained, topo: &Topology, live: &Live, now: u32) -> Vec<Anomaly> {
    let mut out = vec![];
    let mut ids: Vec<&String> = topo.ents.keys().collect();
    ids.sort();
    let home_active = now.saturating_sub(live.last_activity) < 3600;
    for id in ids {
        let info = &topo.ents[id];
        let Some(b) = trained.baselines.get(id) else { continue };
        let last = live.last.get(id);
        let name = &info.name;
        let mk = |kind: &str, title: String, explanation: String, since: u32, severity: &str| Anomaly {
            key: format!("{kind}:{id}"),
            kind: kind.into(),
            entity_id: Some(id.clone()),
            title,
            explanation,
            since: from_t(since),
            severity: severity.into(),
        };
        match info.role {
            Role::Motion => {
                if let Some((t, s, _)) = last {
                    let age = now.saturating_sub(*t);
                    let limit = b.on_p99_s.map(|p| (p * 5.0) as u32).unwrap_or(0).max(4 * 3600);
                    if *s == ST_ON && age > limit {
                        out.push(mk(
                            "stuck_on",
                            format!("{name} looks stuck on"),
                            format!(
                                "{name} has reported motion continuously for {:.1} h; normally it clears within {} (99th percentile of {} on-periods). The sensor may be stuck or its battery dying.",
                                age as f32 / 3600.0,
                                b.on_p99_s.map(|p| format!("{} min", (p / 60.0).ceil())).unwrap_or_else(|| "minutes".into()),
                                "learned"
                            ),
                            *t,
                            "warning",
                        ));
                    } else if b.events_per_day >= 10.0 && age > 48 * 3600 && home_active {
                        out.push(mk(
                            "silent_sensor",
                            format!("{name} has gone quiet"),
                            format!("{name} usually reports about {:.0} times a day but has been silent for {:.0} h while there was activity elsewhere in the home. Check its battery or connection.", b.events_per_day, age as f32 / 3600.0),
                            *t,
                            "warning",
                        ));
                    }
                }
            }
            Role::Temperature | Role::Humidity | Role::Illuminance | Role::Power => {
                if let (Some((t, s, _)), Some(m)) = (last, b.change_median_s) {
                    let age = now.saturating_sub(*t);
                    let limit = ((m * 30.0) as u32).max(6 * 3600);
                    if *s != ST_UNAVAILABLE && b.events_per_day >= 12.0 && age > limit {
                        out.push(mk(
                            "stuck_value",
                            format!("{name} stopped changing"),
                            format!(
                                "{name} usually changes every ~{} min but has reported the same value for {:.1} h. It may be stuck, frozen or disconnected.",
                                (m / 60.0).round().max(1.0),
                                age as f32 / 3600.0
                            ),
                            *t,
                            "warning",
                        ));
                    }
                }
                if let Some(d) = &b.duty {
                    let diff = (d.recent - d.mean).abs();
                    if d.cycles_per_day >= 4.0 && diff > (3.0 * d.std).max(0.35 * d.mean) && d.days >= 5 {
                        let more = d.recent > d.mean;
                        out.push(mk(
                            "power_pattern",
                            format!("{name}: power pattern changed"),
                            format!(
                                "Over the last 24 h {name} was above {:.0} W {:.0}% of the time, versus {:.0}% ± {:.0}% on a typical day ({} days, ~{:.0} cycles/day). {}",
                                d.threshold_w,
                                d.recent * 100.0,
                                d.mean * 100.0,
                                d.std * 100.0,
                                d.days,
                                d.cycles_per_day,
                                if more { "Running much longer than usual can mean a door left open, a failing seal or an iced-up coil." } else { "Running much less than usual can mean it stopped cooling or lost power." }
                            ),
                            now.saturating_sub(86_400),
                            "warning",
                        ));
                    }
                }
            }
            Role::Battery => {
                if let Some(d) = &b.drain {
                    if d.recent > 2.0 * d.baseline.max(0.2) && d.recent >= 1.0 {
                        out.push(mk(
                            "battery_drain",
                            format!("{name} is draining fast"),
                            format!(
                                "{name} dropped {:.1}%/day over the last 7 days versus {:.1}%/day before ({} days of history). At this rate the battery lasts roughly {} more days.",
                                d.recent,
                                d.baseline,
                                d.days,
                                last.map(|l| (l.2 / d.recent).floor() as i64).unwrap_or(0)
                            ),
                            now.saturating_sub(7 * 86_400),
                            "info",
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn unusual_anomaly(live: &Live) -> Option<Anomaly> {
    let u = live.unusual.as_ref()?;
    Some(Anomaly {
        key: format!("unusual_activity:{}", u.since),
        kind: "unusual_activity".into(),
        entity_id: Some("binary_sensor.learned_unusual_activity".into()),
        title: "Unusual activity".into(),
        explanation: u.reason.clone(),
        since: from_t(u.since),
        severity: "warning".into(),
    })
}

#[allow(clippy::too_many_arguments)]
fn out(
    entity_id: String,
    name: String,
    state: impl Into<String>,
    confidence: f32,
    explanation: String,
    learned_from: Vec<String>,
    area: Option<String>,
    extra: Value,
) -> Output {
    Output { entity_id, name, state: state.into(), confidence: (confidence.clamp(0.0, 1.0) * 100.0).round() / 100.0, explanation, learned_from, area, extra }
}

/// Every learned entity, ready to publish.
pub fn outputs(live: &mut Live, trained: &Trained, topo: &Topology, anomalies: &[Anomaly]) -> Vec<Output> {
    let now = live.now;
    let mut v = vec![];
    // Occupancy.
    for area in occupancy_areas(topo) {
        let (occ, c, expl, _) = live.occupancy(&area, topo, trained);
        let name = topo.area_name(&area);
        let from: Vec<String> = topo
            .ents
            .values()
            .filter(|e| {
                e.area.as_deref() == Some(area.as_str()) && matches!(e.role, Role::Motion | Role::Door | Role::Light | Role::Media | Role::Switch | Role::Fan)
            })
            .map(|e| e.entity_id.clone())
            .collect();
        let mut from = from;
        from.sort();
        let weights: serde_json::Map<String, Value> = from.iter().filter_map(|e| trained.weights.get(e).map(|w| (e.clone(), json!(w.weight)))).collect();
        v.push(out(
            occupancy_entity(&area),
            format!("{name} occupied (learned)"),
            if occ { "on" } else { "off" },
            c,
            format!("{name} is {}: {expl}.", if occ { "occupied" } else { "empty" }),
            from,
            Some(area.clone()),
            json!({ "device_class": "occupancy", "hold_time_s": trained.hold_s.get(&area), "sensor_weights": weights }),
        ));
    }
    // House state.
    if let Some(h) = &live.house {
        let dt = trained.day_type_of(topo.weekday(now));
        let mut from = topo.persons();
        from.extend(topo.ents.values().filter(|e| e.role == Role::Motion).map(|e| e.entity_id.clone()));
        from.sort();
        from.truncate(24);
        v.push(out(
            "sensor.learned_house_state".into(),
            "House state (learned)".into(),
            h.state.as_str(),
            h.confidence,
            format!("{} since {}: {}. Today counts as a {}.", h.state.as_str(), topo.local(h.since).format("%H:%M"), h.reason, trained.day_type_name(dt)),
            from,
            None,
            json!({ "since": from_t(h.since), "day_type": trained.day_type_name(dt), "options": ["home", "away", "sleeping", "waking", "evening"], "device_class": "enum" }),
        ));
    }
    // Routines.
    let house = live.house.as_ref().map(|h| h.state);
    for kind in ROUTINE_KINDS {
        let id = format!("sensor.learned_next_{kind}");
        let label = match kind {
            "wake" => "Next wake-up",
            "leave" => "Next departure",
            "return" => "Next return home",
            _ => "Next bedtime",
        };
        match next_routine(kind, trained, topo, now, house) {
            Some((t, r)) => v.push(out(
                id,
                format!("{label} (learned)"),
                from_t(t).to_rfc3339(),
                r.confidence,
                format!("{}. Next expected {}.", describe_routine(r, trained), topo.local(t).format("%a %H:%M")),
                vec!["sensor.learned_house_state".into()],
                None,
                json!({ "device_class": "timestamp", "typical": fmt_minute(r.minute), "day_type": trained.day_type_name(r.day_type), "spread_min": r.spread, "samples": r.samples, "days": r.days }),
            )),
            None => v.push(out(id, format!("{label} (learned)"), "unknown", 0.0, format!("Not enough history yet to learn the usual {kind} time (needs ≥ 3 days with a clear pattern)."), vec![], None, json!({ "device_class": "timestamp" }))),
        }
    }
    // Unusual activity.
    let u = live.unusual.as_ref();
    v.push(out(
        "binary_sensor.learned_unusual_activity".into(),
        "Unusual activity (learned)".into(),
        if u.is_some() { "on" } else { "off" },
        if u.is_some() { 0.8 } else { 0.9 },
        match u {
            Some(u) => format!("{}.", u.reason),
            None => "Nothing unusual: activity matches what is normal for this time and house state.".into(),
        },
        vec!["sensor.learned_house_state".into()],
        None,
        json!({ "device_class": "problem" }),
    ));
    // Adaptive thresholds.
    let keys: Vec<String> = live.thresholds.keys().cloned().collect();
    for key in keys {
        let Some((area, kind)) = key.split_once(':') else { continue };
        let name = topo.area_name(area);
        let cur = |live: &Live, sensor: &str| live.last.get(sensor).map(|l| l.2).filter(|x| x.is_finite());
        let l = live.thresholds.get_mut(&key).expect("key exists");
        let Some((thr, acc)) = l.threshold() else { continue };
        let (sensor, actuator) = (l.sensor.clone(), l.actuator.clone());
        let stats = threshold_json(l);
        let (np, nn) = (l.pos.len(), l.neg.len());
        let value = cur(live, &sensor);
        let slug = slugify(area);
        match kind {
            "dark" => {
                v.push(out(
                    format!("sensor.learned_{slug}_dark_threshold"),
                    format!("{name} dark-enough level (learned)"),
                    format!("{:.0}", thr),
                    acc,
                    format!("Lights in {name} get switched on by hand when {} reads below ~{thr:.0} lx ({np} switch-ons vs {nn} times someone came in and left the lights off; {:.0}% separable).", topo.name(&sensor), acc * 100.0),
                    vec![sensor.clone(), actuator.clone()],
                    Some(area.into()),
                    json!({ "unit_of_measurement": "lx", "device_class": "illuminance", "training": stats }),
                ));
                if let Some(x) = value {
                    v.push(out(
                        format!("binary_sensor.learned_{slug}_dark"),
                        format!("{name} dark enough (learned)"),
                        if x < thr { "on" } else { "off" },
                        acc,
                        format!("{} reads {x:.0} lx; the learned dark-enough level for {name} is {thr:.0} lx.", topo.name(&sensor)),
                        vec![sensor.clone()],
                        Some(area.into()),
                        json!({ "device_class": "light" }),
                    ));
                }
            }
            "humid" => {
                v.push(out(
                    format!("sensor.learned_{slug}_humidity_threshold"),
                    format!("{name} too-humid level (learned)"),
                    format!("{:.0}", thr),
                    acc,
                    format!("The fan in {name} gets switched on by hand when humidity is above ~{thr:.0}% ({np} fan switch-ons vs {nn} readings with the fan left off; {:.0}% separable).", acc * 100.0),
                    vec![sensor.clone(), actuator.clone()],
                    Some(area.into()),
                    json!({ "unit_of_measurement": "%", "device_class": "humidity", "training": stats }),
                ));
                if let Some(x) = value {
                    v.push(out(
                        format!("binary_sensor.learned_{slug}_too_humid"),
                        format!("{name} too humid (learned)"),
                        if x >= thr { "on" } else { "off" },
                        acc,
                        format!("{} reads {x:.0}%; the learned too-humid level for {name} is {thr:.0}%.", topo.name(&sensor)),
                        vec![sensor.clone()],
                        Some(area.into()),
                        json!({ "device_class": "moisture" }),
                    ));
                }
            }
            _ => {}
        }
    }
    // Device anomalies.
    let dev: Vec<&Anomaly> = anomalies.iter().filter(|a| a.kind != "unusual_activity").collect();
    v.push(out(
        "binary_sensor.learned_device_anomaly".into(),
        "Device anomaly (learned)".into(),
        if dev.is_empty() { "off" } else { "on" },
        if dev.is_empty() { 0.9 } else { 0.75 },
        if dev.is_empty() { "All devices behave like their learned baselines.".into() } else { dev.iter().map(|a| a.explanation.clone()).collect::<Vec<_>>().join(" ") },
        dev.iter().filter_map(|a| a.entity_id.clone()).collect(),
        None,
        json!({ "device_class": "problem", "anomalies": dev.iter().map(|a| json!({"kind": a.kind, "entity_id": a.entity_id, "title": a.title})).collect::<Vec<_>>() }),
    ));
    v
}
