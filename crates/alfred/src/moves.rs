//! Smart moves: one log of the things Alfred decided to do at a better time, with what each one saved.
//!
//! Any feature can post a move: the heating planner (a slab charged on the night tariff), smart EV
//! charging (a charge held until the cheapest hours), and later irrigation (a watering skipped for
//! rain, litres saved) or a mower. A move says what ran when, why, and what it saved in its own units
//! ("€", "L", "min"); money is in the currency unit shown by the price source.
//!
//! The same move is often reported again as plans refresh: a move with the same `domain` and `subject`
//! whose time overlaps a logged one updates that entry instead of adding one. The end only
//! moves later and each saving only grows, so a replan that sees a block cut at "now" never shrinks
//! what the first plan priced for the whole block. Entries are kept for `KEEP_DAYS` days.
//!
//! Read by the daily brief (best move, money saved today) and through the `moves.list` service
//! (assistant, MCP) and `GET /api/moves`.

use crate::brief::text::Text;
use crate::core::Hub;
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

pub const K_LOG: &str = "moves/log";
pub const KEEP_DAYS: i64 = 8;

/// An amount saved in one unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Amount {
    pub value: f64,
    pub unit: String,
    /// The unit is a currency.
    #[serde(default)]
    pub money: bool,
}

impl Amount {
    /// Something other than money ("L", "min", "kWh").
    pub fn new(value: f64, unit: impl Into<String>) -> Self {
        Self { value: (value * 1000.0).round() / 1000.0, unit: unit.into(), money: false }
    }
    /// Money in a currency unit ("€", "kr").
    pub fn money(value: f64, unit: impl Into<String>) -> Self {
        Self { money: true, ..Self::new(value, unit) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Move {
    /// Feature that made it: "heating", "ev", …
    pub domain: String,
    /// What it acted on, as shown to people ("Floor 1 underfloor", "Garage charger").
    pub subject: String,
    /// When it ran (RFC 3339).
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// The why, in one sentence.
    pub text: String,
    /// What it saved, one entry per unit (empty: nothing measurable).
    #[serde(default)]
    pub saved: Vec<Amount>,
    /// `text` as a translatable text (`crate::brief::text::Text::json`); `None`: English only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub i18n: Option<Value>,
}

impl Move {
    /// The saving in `unit` (0 when the move has none in it).
    pub fn saved_in(&self, unit: &str) -> f64 {
        self.saved.iter().filter(|a| a.unit == unit).map(|a| a.value).sum()
    }
    /// The money saving, if any.
    pub fn money(&self) -> Option<&Amount> {
        self.saved.iter().find(|a| a.money)
    }
}

/// Merge `m` into `log` (see the module docs) and drop entries older than `KEEP_DAYS` before `now`.
/// Returns whether the log changed.
pub fn merge(log: &mut Vec<Move>, m: &Move, now: DateTime<Utc>) -> bool {
    let before = log.len();
    log.retain(|x| x.to > now - Duration::days(KEEP_DAYS));
    let mut changed = log.len() != before;
    match log.iter_mut().find(|x| x.domain == m.domain && x.subject == m.subject && x.from < m.to && x.to > m.from) {
        Some(x) => {
            if m.to > x.to {
                x.to = m.to;
                changed = true;
            }
            for a in &m.saved {
                match x.saved.iter_mut().find(|b| b.unit == a.unit) {
                    Some(b) if a.value > b.value => {
                        b.value = a.value;
                        changed = true;
                    }
                    Some(_) => {}
                    None => {
                        x.saved.push(a.clone());
                        changed = true;
                    }
                }
            }
        }
        None => {
            log.push(m.clone());
            log.sort_by_key(|x| x.from);
            changed = true;
        }
    }
    changed
}

pub fn load(hub: &Hub) -> Vec<Move> {
    hub.storage.get(K_LOG).ok().flatten().unwrap_or_default()
}

/// Log a move (or update the matching one).
pub fn record(hub: &Hub, m: Move) -> Result<bool> {
    record_all(hub, std::slice::from_ref(&m), Utc::now())
}

/// Log several moves at once; stores only when something changed.
pub fn record_all(hub: &Hub, moves: &[Move], now: DateTime<Utc>) -> Result<bool> {
    let mut log = load(hub);
    let mut changed = false;
    for m in moves {
        changed |= merge(&mut log, m, now);
    }
    if changed {
        hub.storage.set(K_LOG, &log)?;
    }
    Ok(changed)
}

/// Moves that started in `[from, to)`, oldest first; `domain` filters when set.
pub fn between(hub: &Hub, from: DateTime<Utc>, to: DateTime<Utc>, domain: Option<&str>) -> Vec<Move> {
    load(hub).into_iter().filter(|m| m.from >= from && m.from < to && domain.is_none_or(|d| m.domain == d)).collect()
}

/// Sum of savings per unit, biggest first.
pub fn totals(moves: &[Move]) -> Vec<Amount> {
    let mut out: Vec<Amount> = vec![];
    for a in moves.iter().flat_map(|m| &m.saved) {
        match out.iter_mut().find(|b| b.unit == a.unit) {
            Some(b) => b.value += a.value,
            None => out.push(a.clone()),
        }
    }
    for a in &mut out {
        a.value = (a.value * 100.0).round() / 100.0;
    }
    out
}

/// "≈0.12 €", "≈40 L": the savings of one move as text (empty when none is worth showing).
pub fn saved_text(saved: &[Amount]) -> String {
    saved
        .iter()
        .filter(|a| a.value >= 0.005)
        .map(|a| {
            let v = if a.value >= 10.0 || !a.money && a.value >= 1.0 { format!("{:.0}", a.value) } else { format!("{:.2}", a.value) };
            format!("≈{v} {}", a.unit)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The move that saved the most money, when it saved at least a cent (one currency per home).
pub fn best(moves: &[Move]) -> Option<&Move> {
    let v = |m: &Move| m.money().map_or(0.0, |a| a.value);
    moves.iter().filter(|m| v(m) >= 0.01).max_by(|a, b| v(a).total_cmp(&v(b)))
}

/// "Floor 1 underfloor 23:00–07:00, ≈8.71 € saved".
pub fn summary(m: &Move, tz: chrono_tz::Tz) -> Text {
    let saved = saved_text(&m.saved);
    let t = if saved.is_empty() { Text::new("moves.summary") } else { Text::new("moves.summary_saved").p("saved", saved) };
    t.p("subject", m.subject.clone()).time("from", m.from, tz).time("to", m.to, tz)
}

/// A move for the UI / API: English `text` and `summary`, plus `i18n` (`text` as a nested text when the
/// feature gave one, `summary` always; render with `hubDeep`).
pub fn to_json(m: &Move, tz: chrono_tz::Tz) -> Value {
    let summary = summary(m, tz);
    let mut v = json!({
        "domain": m.domain, "subject": m.subject, "from": m.from.with_timezone(&tz).to_rfc3339(), "to": m.to.with_timezone(&tz).to_rfc3339(),
        "text": m.text, "saved": m.saved, "saved_text": saved_text(&m.saved),
        "summary": summary.en(),
    });
    let mut i18n = crate::brief::text::fields(&[("summary", &summary)]).unwrap_or_else(|| json!({}));
    if let Some(t) = &m.i18n {
        i18n["text"] = t.clone();
    }
    v["i18n"] = i18n;
    v
}

/// `moves.list {hours?, domain?}`: what Alfred timed smartly and what it saved.
pub fn register_services(hub: &Arc<Hub>) {
    hub.register_service_access(
        crate::core::Access::Control,
        "moves",
        "list",
        "List smart moves",
        "What Alfred did at a better time on its own (heating ahead on cheap power, car charged in the cheapest hours, …) with what each saved, newest last",
        json!({
            "hours": { "description": "How far back (default 24, max 192)", "example": 24 },
            "domain": { "description": "Only this feature (heating, ev, …)" }
        }),
        crate::service_fn!(|hub, call| {
            let hours = call.data.get("hours").and_then(Value::as_f64).unwrap_or(24.0).clamp(1.0, (KEEP_DAYS * 24) as f64);
            let now = Utc::now();
            let list = between(&hub, now - Duration::minutes((hours * 60.0) as i64), now + Duration::minutes(1), call.get_str("domain"));
            Ok(view(&hub, &list))
        }),
    );
}

/// `{moves:[…], saved:[{value, unit}]}` for a list of moves.
pub fn view(hub: &Hub, list: &[Move]) -> Value {
    let tz = hub.core_config().tz();
    json!({ "moves": list.iter().map(|m| to_json(m, tz)).collect::<Vec<_>>(), "saved": totals(list) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(from: i64, to: i64, subject: &str, eur: f64) -> Move {
        let t0 = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        Move {
            domain: "heating".into(),
            subject: subject.into(),
            from: t0 + Duration::minutes(from),
            to: t0 + Duration::minutes(to),
            text: format!("{subject} on"),
            saved: vec![Amount::money(eur, "€")],
            i18n: None,
        }
    }

    #[test]
    fn a_move_reported_again_only_grows() {
        let now = mv(0, 0, "x", 0.0).from;
        let mut log = vec![];
        assert!(merge(&mut log, &mv(-10, 120, "Floor", 0.2), now));
        // The next plan sees the block cut at now with a smaller remaining saving: kept, end extended.
        assert!(merge(&mut log, &mv(20, 150, "Floor", 0.05), now));
        assert_eq!(log.len(), 1);
        assert_eq!((log[0].to, log[0].saved_in("€")), (mv(0, 150, "", 0.0).to, 0.2));
        assert!(!merge(&mut log, &mv(20, 150, "Floor", 0.05), now), "same report again: no change");
        // Another subject, or a later separate block, is its own entry; a new unit is added.
        assert!(merge(&mut log, &mv(0, 60, "Mat", 0.01), now));
        assert!(merge(&mut log, &mv(600, 700, "Floor", 0.1), now));
        let mut water = mv(600, 700, "Floor", 0.0);
        water.saved = vec![Amount::new(40.0, "L")];
        assert!(merge(&mut log, &water, now));
        assert_eq!(log.len(), 3);
        assert_eq!(totals(&log), vec![Amount::money(0.31, "€"), Amount::new(40.0, "L")]);
        assert_eq!(best(&log).map(|m| m.subject.as_str()), Some("Floor"));
        assert_eq!(saved_text(&log[2].saved), "≈0.10 €, ≈40 L");
        // Old entries age out.
        assert!(merge(&mut log, &mv(0, 1, "Other", 0.0), now + Duration::days(KEEP_DAYS + 1)));
        assert_eq!(log.len(), 1);
    }
}
