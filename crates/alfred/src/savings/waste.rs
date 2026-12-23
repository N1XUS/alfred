//! Waste: energy spent when it should have been cut off.
//!
//! Every 2 minutes Alfred looks for waste happening right now:
//! - `window`: a heated room keeps drawing power with its window open;
//! - `overshoot`: a room keeps heating while already above its comfort band;
//! - `away_heat`: rooms heat at full comfort while nobody is home and heating is not in away mode;
//! - `away_device`: a switchable device (a plug with a power sensor on the same device) draws at
//!   least 15 W while nobody is home;
//! - `away_light`: a light is on while nobody is home;
//! - `night_light`: a light is on while the house sleeps.
//!
//! Each run of the same waste is an episode `{kind, subject, start, end, kwh, money}`, priced at the
//! current electricity price (`savings/waste`, kept 60 days). Episodes shorter than 10 minutes are
//! dropped. Lights without a power sensor count as 10 W (marked estimated).
//!
//! The same waste on 3 or more days of the last 14 becomes an offer in the savings tips, with an
//! estimate per month. Nothing is switched off by itself: the offer's one-tap action adds a plain
//! automation (`savings.add_rule`, admin) or turns on heating's own away mode; window and overshoot
//! offers ask Alfred instead, since their fix is in the heating setup.
//!
//! "Nobody home" = `sensor.learned_house_state` is `away`, or every person is `not_home`;
//! "sleeping" = the learned house state is `sleeping`.

use crate::core::Hub;
use crate::i18n::Msg;
use crate::integrations::heating::said::Said;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const K_WASTE: &str = "savings/waste";
pub const TICK_SECS: u64 = 120;
const KEEP_DAYS: i64 = 60;
const MIN_MINUTES: i64 = 10;
/// A gap longer than this (hub down) ends an episode.
const GAP_MINUTES: i64 = 15;
const OFFER_DAYS: i64 = 14;
const OFFER_MIN_DAYS: usize = 3;
const DEVICE_MIN_W: f64 = 15.0;
const LIGHT_W: f64 = 10.0;
/// Loads that are meant to stay on.
const ALWAYS_ON: &[&str] =
    &["fridge", "freezer", "refrigerator", "router", "modem", "nas", "server", "aquarium", "pump", "alarm", "camera", "boiler", "heat pump", "charger"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    pub kind: String,
    pub subject: String,
    pub name: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub kwh: f64,
    pub money: f64,
    pub unit: String,
    #[serde(default)]
    pub estimated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    /// Finished episodes, oldest first.
    #[serde(default)]
    pub episodes: Vec<Episode>,
    /// Episodes still going on.
    #[serde(default)]
    pub open: Vec<Episode>,
    /// Offer id → automation id (or "heating:auto_away") added from it.
    #[serde(default)]
    pub rules: BTreeMap<String, String>,
}

/// Waste seen right now.
#[derive(Debug, Clone, PartialEq)]
pub struct Obs {
    pub kind: &'static str,
    pub subject: String,
    pub name: String,
    pub watts: f64,
    pub estimated: bool,
}

pub fn load(hub: &Hub) -> Ledger {
    hub.storage.get(K_WASTE).ok().flatten().unwrap_or_default()
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0 + 0.0
}

/// Advance the ledger to `now` with what is wasting now, priced at `price` per kWh.
/// Returns true when anything changed.
pub fn step(l: &mut Ledger, obs: &[Obs], now: DateTime<Utc>, price: f64, unit: &str) -> bool {
    let before = l.clone();
    let mut still: Vec<Episode> = vec![];
    for mut e in std::mem::take(&mut l.open) {
        let seen = obs.iter().find(|o| o.kind == e.kind && o.subject == e.subject);
        match seen {
            Some(o) if now - e.end <= Duration::minutes(GAP_MINUTES) => {
                let h = (now - e.end).num_seconds().max(0) as f64 / 3600.0;
                let kwh = o.watts * h / 1000.0;
                e.kwh += kwh;
                e.money += kwh * price;
                e.end = now;
                e.estimated |= o.estimated;
                still.push(e);
            }
            _ => {
                if e.end - e.start >= Duration::minutes(MIN_MINUTES) && e.kwh > 0.0 {
                    l.episodes.push(e);
                }
            }
        }
    }
    for o in obs {
        if !still.iter().any(|e| e.kind == o.kind && e.subject == o.subject) {
            still.push(Episode {
                kind: o.kind.into(),
                subject: o.subject.clone(),
                name: o.name.clone(),
                start: now,
                end: now,
                kwh: 0.0,
                money: 0.0,
                unit: unit.into(),
                estimated: o.estimated,
            });
        }
    }
    l.open = still;
    let cutoff = now - Duration::days(KEEP_DAYS);
    l.episodes.retain(|e| e.end >= cutoff);
    *l != before
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Offer {
    pub id: String,
    pub kind: String,
    pub subject: String,
    pub name: String,
    pub days: usize,
    pub hours: f64,
    pub kwh: f64,
    pub money: f64,
    pub unit: String,
    pub monthly: f64,
}

/// Waste seen on at least 3 days of the last 14, biggest first (rules already added left out).
pub fn offers(l: &Ledger, now: DateTime<Utc>, tz: chrono_tz::Tz) -> Vec<Offer> {
    let from = now - Duration::days(OFFER_DAYS);
    let mut groups: BTreeMap<(String, String), Vec<&Episode>> = BTreeMap::new();
    for e in l.episodes.iter().chain(&l.open).filter(|e| e.end >= from) {
        groups.entry((e.kind.clone(), e.subject.clone())).or_default().push(e);
    }
    let mut out: Vec<Offer> = groups
        .into_iter()
        .filter_map(|((kind, subject), es)| {
            let days: BTreeSet<_> = es.iter().map(|e| e.start.with_timezone(&tz).date_naive()).collect();
            let id = format!("waste:{kind}:{subject}");
            if days.len() < OFFER_MIN_DAYS || l.rules.contains_key(&id) {
                return None;
            }
            let kwh: f64 = es.iter().map(|e| e.kwh).sum();
            let money: f64 = es.iter().map(|e| e.money).sum();
            let hours: f64 = es.iter().map(|e| (e.end - e.start).num_seconds() as f64 / 3600.0).sum();
            let last = es.iter().max_by_key(|e| e.end).expect("non-empty group");
            Some(Offer {
                id,
                kind,
                subject,
                name: last.name.clone(),
                days: days.len(),
                hours: (hours * 10.0).round() / 10.0,
                kwh: r2(kwh),
                money: r2(money),
                unit: last.unit.clone(),
                monthly: r2(money * 30.0 / OFFER_DAYS as f64),
            })
        })
        .collect();
    out.sort_by(|a, b| b.money.total_cmp(&a.money));
    out
}

/// Title, explanation and one-tap action of an offer (English).
pub fn describe(o: &Offer, heating_auto_away: Option<bool>) -> (String, String, Value) {
    let (title, why, action) = describe_said(o, heating_auto_away);
    (title.en, why.en, action)
}

/// [`describe`] with translatable texts (`action` carries its own `i18n`).
pub fn describe_said(o: &Offer, heating_auto_away: Option<bool>) -> (Said, Said, Value) {
    let kind = match o.kind.as_str() {
        k @ ("away_device" | "away_light" | "night_light" | "away_heat" | "window") => k,
        _ => "overshoot",
    };
    let cost = format!("{}{:.2}", o.unit, o.money);
    let why = Msg::new(why_key(kind)).p("name", o.name.clone()).p("days", o.days).p("hours", o.hours).p("kwh", (o.kwh * 10.0).round() / 10.0).p("cost", cost);
    let why = Said::with_en(why, &[("hours", json!(format!("{:.1}", o.hours))), ("kwh", json!(format!("{:.1}", o.kwh)))]);
    let title = Said::new(Msg::new(title_key(kind)).p("name", o.name.clone()));
    let rule = || super::action(Said::new(Msg::new("energy.tip.add_rule")), None, Some(("savings.add_rule", json!({"id": o.id}))));
    let ask = |key: &'static str| super::action(super::ask_alfred(), Some(Said::new(Msg::new(key).p("name", o.name.clone()))), None);
    let action = match kind {
        "away_device" | "away_light" | "night_light" => rule(),
        "away_heat" => match heating_auto_away {
            Some(false) => super::action(
                Said::new(Msg::new("energy.tip.away_on")),
                None,
                Some(("heating.set_automation_enabled", json!({"id": "auto_away", "enabled": true}))),
            ),
            _ => ask("energy.waste.ask.away_heat"),
        },
        "window" => ask("energy.waste.ask.window"),
        _ => ask("energy.waste.ask.overshoot"),
    };
    (title, why, action)
}

fn title_key(kind: &str) -> &'static str {
    match kind {
        "away_device" => "energy.waste.title.away_device",
        "away_light" => "energy.waste.title.away_light",
        "night_light" => "energy.waste.title.night_light",
        "away_heat" => "energy.waste.title.away_heat",
        "window" => "energy.waste.title.window",
        _ => "energy.waste.title.overshoot",
    }
}

fn why_key(kind: &str) -> &'static str {
    match kind {
        "away_device" => "energy.waste.why.away_device",
        "away_light" => "energy.waste.why.away_light",
        "night_light" => "energy.waste.why.night_light",
        "away_heat" => "energy.waste.why.away_heat",
        "window" => "energy.waste.why.window",
        _ => "energy.waste.why.overshoot",
    }
}

/// The automation an offer adds (lights and switchable devices only).
pub fn rule_for(o: &Offer, learned_house: bool, persons: &[String]) -> Result<Value> {
    let (service, to) = match o.kind.as_str() {
        "away_device" => ("switch.turn_off", "away"),
        "away_light" => ("light.turn_off", "away"),
        "night_light" => ("light.turn_off", "sleeping"),
        _ => bail!("'{}' has no rule to add; follow its tip instead", o.id),
    };
    let trigger = if learned_house {
        json!({"trigger": "state", "entity_id": "sensor.learned_house_state", "to": to, "for": {"minutes": 10}})
    } else if to == "away" && !persons.is_empty() {
        json!({"trigger": "state", "entity_id": persons, "to": "not_home", "for": {"minutes": 10}})
    } else {
        bail!("Alfred can't tell yet when everyone is away or asleep (no learned house state or people)");
    };
    let mut conditions = vec![];
    if !learned_house {
        conditions.push(json!({"condition": "state", "entity_id": persons, "state": "not_home", "match": "all"}));
    }
    let slug = crate::core::slugify(&format!("{}_{}", o.kind, o.subject));
    let (title, why, _) = describe(o, None);
    Ok(json!({
        "id": format!("waste_{slug}"),
        "alias": title,
        "description": format!("Added from Alfred's waste report: {why}"),
        "mode": "single",
        "triggers": [trigger],
        "conditions": conditions,
        "actions": [{"service": service, "target": {"entity_id": [o.subject]}}],
    }))
}

fn num(s: &crate::core::State) -> Option<f64> {
    s.state.parse::<f64>().ok().filter(|x| x.is_finite())
}

fn watts(s: &crate::core::State) -> Option<f64> {
    let v = num(s)?;
    match s.attributes.get("unit_of_measurement").and_then(Value::as_str)? {
        "W" => Some(v),
        "kW" => Some(v * 1000.0),
        _ => None,
    }
}

/// House state now: "away", "sleeping" or "home".
pub fn house_now(hub: &Hub) -> &'static str {
    match hub.states.get("sensor.learned_house_state").map(|s| s.state) {
        Some(s) if s == "away" => return "away",
        Some(s) if s == "sleeping" => return "sleeping",
        Some(s) if s != "unknown" && s != "unavailable" => return "home",
        _ => {}
    }
    let persons = hub.states.domain("person");
    if !persons.is_empty() && persons.iter().all(|p| p.state == "not_home") {
        "away"
    } else {
        "home"
    }
}

/// Watts per device, from its power sensors.
fn device_power(hub: &Hub) -> BTreeMap<String, f64> {
    let mut power: BTreeMap<String, f64> = BTreeMap::new();
    for s in hub.states.domain("sensor") {
        if let (Some(w), Some(d)) = (watts(&s), hub.registry.entity(&s.entity_id).and_then(|e| e.device_id)) {
            *power.entry(d).or_default() += w;
        }
    }
    power
}

/// Switches that are on and draw at least `min_w` (a power sensor on the same device), with their
/// watts. Left out: what heating (`status`) or smart charging runs, `*_charging` switches and loads
/// meant to stay on ([`ALWAYS_ON`]).
pub fn plugs_drawing(hub: &Hub, status: &Value, min_w: f64) -> Vec<(crate::core::State, f64)> {
    let mut skip: BTreeSet<String> = hub
        .storage
        .get::<Vec<crate::smart_charge::Charger>>(crate::smart_charge::K_CONFIG)
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.switch)
        .collect();
    if status.get("configured").and_then(Value::as_bool) == Some(true) {
        for z in status["zones"].as_array().into_iter().flatten() {
            for e in z["emitters"].as_array().into_iter().flatten() {
                skip.extend(
                    e["entity_id"].as_str().into_iter().chain(e["extra_valves"].as_array().into_iter().flatten().filter_map(Value::as_str)).map(str::to_owned),
                );
            }
        }
    }
    let power = device_power(hub);
    hub.states
        .domain("switch")
        .into_iter()
        .filter(|s| s.state == "on" && !skip.contains(&s.entity_id) && !s.entity_id.ends_with("_charging"))
        .filter(|s| {
            let lower = format!("{} {}", s.name().to_lowercase(), s.entity_id);
            !ALWAYS_ON.iter().any(|k| lower.contains(k))
        })
        .filter_map(|s| {
            let d = hub.registry.entity(&s.entity_id)?.device_id?;
            let w = power.get(&d).copied().filter(|w| *w >= min_w)?;
            Some((s, w))
        })
        .collect()
}

/// Waste happening now: heating from its status, lights and plugs from their states.
pub fn observe(hub: &Hub, status: &Value) -> Vec<Obs> {
    let house = house_now(hub);
    let mut out = vec![];
    if status.get("configured").and_then(Value::as_bool) == Some(true) {
        let mode = status["effective_mode"].as_str().unwrap_or("home");
        let mut away_w = 0.0;
        for z in status["zones"].as_array().into_iter().flatten() {
            let w = z["power_w"].as_f64().unwrap_or(0.0);
            if w <= 0.0 {
                continue;
            }
            let id = z["id"].as_str().unwrap_or_default().to_owned();
            let name = z["name"].as_str().unwrap_or(&id).to_owned();
            let above = matches!((z["operative"].as_f64(), z.pointer("/band/max").and_then(Value::as_f64)), (Some(t), Some(max)) if t > max + 0.5);
            if z["window_open"].as_bool() == Some(true) {
                out.push(Obs { kind: "window", subject: id, name, watts: w, estimated: false });
            } else if above {
                out.push(Obs { kind: "overshoot", subject: id, name, watts: w, estimated: false });
            } else if house == "away" && mode == "home" {
                away_w += w;
            }
        }
        if away_w > 0.0 {
            out.push(Obs { kind: "away_heat", subject: "heating".into(), name: "Heating".into(), watts: away_w, estimated: false });
        }
    }
    if house == "home" {
        return out;
    }
    let device = |id: &str| hub.registry.entity(id).and_then(|e| e.device_id);
    let power = device_power(hub);
    for s in hub.states.domain("light").into_iter().filter(|s| s.state == "on") {
        let w = device(&s.entity_id).and_then(|d| power.get(&d).copied());
        let kind = if house == "away" { "away_light" } else { "night_light" };
        out.push(Obs { kind, subject: s.entity_id.clone(), name: s.name(), watts: w.unwrap_or(LIGHT_W), estimated: w.is_none() });
    }
    if house == "away" {
        for (s, w) in plugs_drawing(hub, status, DEVICE_MIN_W) {
            out.push(Obs { kind: "away_device", subject: s.entity_id.clone(), name: s.name(), watts: w, estimated: false });
        }
    }
    out
}

/// One sample: observe, price, step, save.
pub fn sample(hub: &Hub, now: DateTime<Utc>) -> Result<()> {
    let status = crate::integrations::heating::runtime().map(|rt| rt.status()).unwrap_or(Value::Null);
    let price = status
        .pointer("/price/current")
        .and_then(Value::as_f64)
        .filter(|p| *p > 0.0)
        .unwrap_or_else(|| crate::energy::config(hub).price_per_kwh.unwrap_or(0.0));
    let unit = status.pointer("/price/unit").and_then(Value::as_str).unwrap_or("€/kWh").replace("/kWh", "");
    let obs = observe(hub, &status);
    let mut l = load(hub);
    if step(&mut l, &obs, now, price, &unit) {
        hub.storage.set(K_WASTE, &l)?;
    }
    Ok(())
}

/// Whether heating's built-in away mode is on (None when heating has no presence entities).
pub fn heating_auto_away() -> Option<bool> {
    let rt = crate::integrations::heating::runtime()?;
    if rt.config().presence.is_empty() {
        return None;
    }
    let on = !rt.live.lock().persist.disabled.iter().any(|d| d == "auto_away");
    Some(on)
}

/// Summary for the report: totals over the last `days` days plus the latest episodes.
pub fn summary(l: &Ledger, now: DateTime<Utc>, days: i64) -> Value {
    let from = now - Duration::days(days);
    let es: Vec<&Episode> = l.episodes.iter().chain(&l.open).filter(|e| e.end >= from && e.kwh > 0.0).collect();
    let mut by_kind: BTreeMap<&str, (f64, f64, usize)> = BTreeMap::new();
    for e in &es {
        let k = by_kind.entry(e.kind.as_str()).or_default();
        k.0 += e.kwh;
        k.1 += e.money;
        k.2 += 1;
    }
    let mut recent: Vec<&&Episode> = es.iter().collect();
    recent.sort_by_key(|e| std::cmp::Reverse(e.end));
    json!({
        "kwh": r2(es.iter().map(|e| e.kwh).sum()),
        "money": r2(es.iter().map(|e| e.money).sum()),
        "unit": es.first().map(|e| e.unit.clone()).unwrap_or_else(|| "€".into()),
        "count": es.len(),
        "by_kind": by_kind.into_iter().map(|(k, (kwh, money, n))| json!({"kind": k, "label": label(k), "i18n": label_i18n(k), "kwh": r2(kwh), "money": r2(money), "count": n})).collect::<Vec<_>>(),
        "recent": recent.iter().take(8).map(|e| json!({"kind": e.kind, "label": label(&e.kind), "i18n": label_i18n(&e.kind), "name": e.name, "start": e.start, "end": e.end, "kwh": r2(e.kwh), "money": r2(e.money), "estimated": e.estimated, "ongoing": l.open.iter().any(|o| o.kind == e.kind && o.subject == e.subject && o.start == e.start)})).collect::<Vec<_>>(),
    })
}

/// `i18n` of [`label`] (`hub.energy.waste.kind`, a select on the kind).
fn label_i18n(kind: &str) -> Value {
    Said::new(Msg::new("energy.waste.kind").p("kind", kind)).i18n("label")
}

pub fn label(kind: &str) -> &'static str {
    match kind {
        "window" => "Heating with a window open",
        "overshoot" => "Heating past the target",
        "away_heat" => "Heating an empty house",
        "away_device" => "Devices on in an empty house",
        "away_light" => "Lights on in an empty house",
        "night_light" => "Lights on overnight",
        _ => "Other",
    }
}

/// Add the rule of an offer (or turn on heating's away mode) and remember it.
pub fn add_rule(hub: &Hub, engine: &crate::automation::Engine, id: &str, now: DateTime<Utc>) -> Result<Value> {
    let mut l = load(hub);
    let tz = hub.core_config().tz();
    let o = offers(&l, now, tz).into_iter().find(|o| o.id == id).ok_or_else(|| anyhow!("no waste offer with id '{id}' (see savings.report tips)"))?;
    let learned = hub.states.get("sensor.learned_house_state").is_some();
    let persons: Vec<String> = hub.states.domain("person").into_iter().map(|p| p.entity_id).collect();
    let a: crate::automation::Automation = serde_json::from_value(rule_for(&o, learned, &persons)?)?;
    crate::automation::model::validate(&engine.resolve(&a)?)?;
    let saved = engine.save(a)?;
    l.rules.insert(o.id.clone(), saved.id.clone());
    hub.storage.set(K_WASTE, &l)?;
    Ok(json!({"automation_id": saved.id, "alias": saved.alias, "message": format!("Added '{}'.", saved.alias)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::{call, hub, virtual_entity};
    use chrono::TimeZone;

    fn t(h: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 5, 9, 0, 0).unwrap() + Duration::minutes(h)
    }

    fn obs(kind: &'static str, subject: &str, watts: f64) -> Obs {
        Obs { kind, subject: subject.into(), name: "Dehumidifier".into(), watts, estimated: false }
    }

    #[test]
    fn offer_texts_keep_their_english_and_carry_message_keys() {
        let o = Offer {
            id: "waste:window:climate.heating_living".into(),
            kind: "window".into(),
            subject: "climate.heating_living".into(),
            name: "Living room".into(),
            days: 4,
            hours: 3.25,
            kwh: 2.04,
            money: 0.6,
            unit: "€".into(),
            monthly: 1.29,
        };
        let (title, why, action) = describe(&o, None);
        assert_eq!(title, "Stop heating Living room with the window open");
        assert_eq!(why, "Living room kept heating with its window open on 4 of the last 14 days (3.2 h, 2.0 kWh, €0.60).");
        assert_eq!(action["label"], "Ask Alfred");
        assert_eq!(action["i18n"]["label"], "energy.tip.ask_alfred");
        assert_eq!(action["i18n"]["ask"], "energy.waste.ask.window");
        let (t, w, _) = describe_said(&o, None);
        assert_eq!(t.i18n("title"), json!({"title": "energy.waste.title.window", "params": {"name": "Living room"}}));
        assert_eq!(w.key.as_deref(), Some("energy.waste.why.window"));
        assert_eq!(w.params["days"], json!(4));
        assert_eq!(w.params["cost"], "€0.60");
        let away = Offer { kind: "away_heat".into(), ..o };
        let (_, _, a) = describe_said(&away, Some(false));
        assert_eq!(a["i18n"], json!({"label": "energy.tip.away_on"}));
        assert_eq!(label_i18n("night_light"), json!({"label": "energy.waste.kind", "params": {"kind": "night_light"}}));
    }

    #[test]
    fn an_episode_adds_up_energy_and_money_and_short_ones_are_dropped() {
        let mut l = Ledger::default();
        let o = [obs("away_device", "switch.dehumidifier", 300.0)];
        assert!(step(&mut l, &o, t(0), 0.30, "€"));
        for m in [2, 4, 6, 8, 10, 12, 14, 16, 18, 20] {
            step(&mut l, &o, t(m), 0.30, "€");
        }
        assert_eq!(l.open.len(), 1);
        assert!((l.open[0].kwh - 0.1).abs() < 1e-9); // 300 W for 20 min
        step(&mut l, &[], t(22), 0.30, "€");
        assert!(l.open.is_empty());
        assert_eq!(l.episodes.len(), 1);
        assert!((l.episodes[0].money - 0.03).abs() < 1e-9);
        // 4 minutes is not waste worth logging.
        step(&mut l, &o, t(30), 0.30, "€");
        step(&mut l, &o, t(34), 0.30, "€");
        step(&mut l, &[], t(36), 0.30, "€");
        assert_eq!(l.episodes.len(), 1);
    }

    #[test]
    fn a_gap_in_sampling_ends_the_episode_instead_of_counting_the_gap() {
        let mut l = Ledger::default();
        let o = [obs("away_device", "switch.dehumidifier", 1000.0)];
        step(&mut l, &o, t(0), 0.30, "€");
        step(&mut l, &o, t(12), 0.30, "€");
        step(&mut l, &o, t(120), 0.30, "€"); // hub was down for 108 min
        assert_eq!(l.episodes.len(), 1);
        assert!((l.episodes[0].kwh - 0.2).abs() < 1e-9);
        assert_eq!(l.open[0].kwh, 0.0);
    }

    #[test]
    fn a_small_load_adds_up_without_rounding_away() {
        let mut l = Ledger::default();
        let o = [obs("away_light", "light.hall", 10.0)];
        for m in (0..=60).step_by(2) {
            step(&mut l, &o, t(m), 0.30, "€");
        }
        assert!((l.open[0].kwh - 0.01).abs() < 1e-9);
    }

    fn ep(day: i64, kind: &str, subject: &str, money: f64) -> Episode {
        let s = t(0) + Duration::days(day);
        Episode {
            kind: kind.into(),
            subject: subject.into(),
            name: "Dehumidifier".into(),
            start: s,
            end: s + Duration::hours(2),
            kwh: money / 0.3,
            money,
            unit: "€".into(),
            estimated: false,
        }
    }

    #[test]
    fn waste_on_three_days_becomes_an_offer_with_a_monthly_estimate_until_its_rule_is_added() {
        let mut l = Ledger {
            episodes: vec![
                ep(-20, "away_device", "switch.dehumidifier", 9.0),
                ep(-3, "away_device", "switch.dehumidifier", 0.2),
                ep(-2, "away_device", "switch.dehumidifier", 0.2),
                ep(-2, "away_light", "light.hall", 0.01),
                ep(-1, "away_light", "light.hall", 0.01),
            ],
            ..Default::default()
        };
        let now = t(0);
        assert!(offers(&l, now, chrono_tz::UTC).is_empty()); // the dehumidifier: 2 days in 14
        l.episodes.push(ep(-1, "away_device", "switch.dehumidifier", 0.2));
        let o = offers(&l, now, chrono_tz::UTC);
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].id, "waste:away_device:switch.dehumidifier");
        assert_eq!(o[0].days, 3);
        assert_eq!(o[0].money, 0.6);
        assert_eq!(o[0].monthly, 1.29);
        let (title, why, action) = describe(&o[0], None);
        assert_eq!(title, "Switch Dehumidifier off when everyone leaves");
        assert!(why.contains("drew power while nobody was home on 3 of the last 14 days"), "{why}");
        assert_eq!(action["service"], "savings.add_rule");
        l.rules.insert(o[0].id.clone(), "waste_x".into());
        assert!(offers(&l, now, chrono_tz::UTC).is_empty());
    }

    #[test]
    fn rules_use_the_learned_house_state_or_everyone_away_and_heating_waste_has_no_rule() {
        let o = Offer {
            id: "waste:night_light:light.hall".into(),
            kind: "night_light".into(),
            subject: "light.hall".into(),
            name: "Hall".into(),
            days: 3,
            hours: 9.0,
            kwh: 0.1,
            money: 0.03,
            unit: "€".into(),
            monthly: 0.06,
        };
        let r = rule_for(&o, true, &[]).unwrap();
        assert_eq!(r["triggers"][0]["entity_id"], "sensor.learned_house_state");
        assert_eq!(r["triggers"][0]["to"], "sleeping");
        assert_eq!(r["actions"][0]["service"], "light.turn_off");
        assert!(rule_for(&o, false, &["person.ann".into()]).is_err()); // sleeping needs the learned state
        let away = Offer { kind: "away_light".into(), id: "waste:away_light:light.hall".into(), ..o.clone() };
        let r = rule_for(&away, false, &["person.ann".into()]).unwrap();
        assert_eq!(r["triggers"][0]["to"], "not_home");
        assert_eq!(r["conditions"][0]["match"], "all");
        let heat = Offer { kind: "away_heat".into(), ..o };
        assert!(rule_for(&heat, true, &[]).is_err());
        assert_eq!(describe(&heat, Some(false)).2["data"]["id"], "auto_away");
        assert!(describe(&heat, Some(true)).2.get("ask").is_some());
    }

    #[test]
    fn heating_waste_is_read_from_the_zone_status() {
        let (h, _d) = hub();
        let status = json!({"configured": true, "effective_mode": "home", "zones": [
            {"id": "bed", "name": "Bedroom", "power_w": 800.0, "window_open": true, "operative": 19.0, "band": {"max": 21.0}, "emitters": []},
            {"id": "bath", "name": "Bathroom", "power_w": 500.0, "window_open": false, "operative": 23.0, "band": {"max": 22.0}, "emitters": []},
            {"id": "living", "name": "Living room", "power_w": 0.0, "window_open": true, "operative": 20.0, "band": {"max": 21.0}, "emitters": []}
        ]});
        let o = observe(&h, &status);
        assert_eq!(o.iter().map(|o| (o.kind, o.subject.as_str())).collect::<Vec<_>>(), vec![("window", "bed"), ("overshoot", "bath")]);
    }

    #[tokio::test]
    async fn devices_and_lights_left_on_in_an_empty_house_are_waste_and_a_rule_can_be_added() {
        let (h, _d) = hub();
        virtual_entity(&h, "person.ann", "not_home", json!({}));
        virtual_entity(&h, "switch.dehumidifier", "on", json!({"friendly_name": "Dehumidifier"}));
        virtual_entity(&h, "sensor.dehumidifier_power", "320", json!({"unit_of_measurement": "W"}));
        virtual_entity(&h, "switch.fridge", "on", json!({"friendly_name": "Fridge"}));
        virtual_entity(&h, "sensor.fridge_power", "90", json!({"unit_of_measurement": "W"}));
        virtual_entity(&h, "light.hall", "on", json!({"friendly_name": "Hall"}));
        for (e, d) in [("switch.dehumidifier", "dh"), ("sensor.dehumidifier_power", "dh"), ("switch.fridge", "fr"), ("sensor.fridge_power", "fr")] {
            h.registry.get_or_create_entity("test", Some(e), e, Some(d.into()), None);
        }
        let o = observe(&h, &Value::Null);
        assert_eq!(
            o,
            vec![
                Obs { kind: "away_light", subject: "light.hall".into(), name: "Hall".into(), watts: 10.0, estimated: true },
                obs("away_device", "switch.dehumidifier", 320.0)
            ]
        );
        // Someone home: no waste.
        crate::integrations::helpers_ext::testutil::set(&h, "person.ann", "home");
        assert!(observe(&h, &Value::Null).is_empty());

        let now = Utc::now();
        let l = Ledger {
            episodes: (1..=3)
                .map(|d| Episode {
                    start: now - Duration::days(d),
                    end: now - Duration::days(d) + Duration::hours(3),
                    ..ep(0, "away_device", "switch.dehumidifier", 0.3)
                })
                .collect(),
            ..Default::default()
        };
        h.storage.set(K_WASTE, &l).unwrap();
        let engine = crate::automation::Engine::new(h.clone());
        crate::savings::register_services(&h);
        crate::savings::register_rule_service(&h, &engine);
        let r = call(&h, "savings", "report", json!({"period": "week"})).await.unwrap().response;
        assert_eq!(r["waste"]["money"], 0.9);
        assert_eq!(r["waste"]["by_kind"][0]["label"], "Devices on in an empty house");
        assert_eq!(r["tips"][0]["id"], "waste:away_device:switch.dehumidifier");
        let a = call(&h, "savings", "add_rule", json!({"id": "waste:away_device:switch.dehumidifier"})).await.unwrap().response;
        assert_eq!(a["automation_id"], "waste_away_device_switch_dehumidifier");
        let saved = engine.get("waste_away_device_switch_dehumidifier").unwrap();
        assert_eq!(saved.triggers[0]["entity_id"], json!(["person.ann"]));
        let r = call(&h, "savings", "report", json!({"period": "week"})).await.unwrap().response;
        assert!(r["tips"].as_array().unwrap().iter().all(|t| t["kind"] != "waste"));
    }
}
