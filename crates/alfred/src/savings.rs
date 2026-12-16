//! Savings report: what Alfred saved per day, week, month and year, and tips for saving more.
//!
//! Every 10 minutes the current local day is written to a ledger (`savings/days`, kept 400 days):
//! - heating: today's cost, what a plain thermostat holding every room at its target would have
//!   cost (the heating runtime's `baseline_cost`), and per room the cost with running means of its
//!   target and the outdoor temperature;
//! - smart moves of that day (`crate::moves`) summed per feature (domain).
//!
//! Money saved = heating (baseline − cost) + money from the moves of every other feature. Heating
//! moves are only counted, since the heating plan's saving already covers them.
//!
//! Tips, each with an estimate per month where one can be made honestly:
//! - a room 1° cooler: heat loss follows the indoor–outdoor difference, so 1° less saves about
//!   1/(target − outdoor) of that room's heating (last 14 days, at least 3 days of data);
//! - smart charging for a charger that is not set up: about 20 charges a month of 3 h at 11 kW in
//!   the cheapest hours instead of the average price of the next 24 h;
//! - energy automations the learning engine suggested (no estimate).
//!
//! - AI tips from a summary of the home's data (`analyze`, on request then weekly).
//!
//! - waste that repeats (`waste`): a one-tap rule, or a request for Alfred.
//!
//! Dismissed tips stay hidden for 30 days (`savings/dismissed`).
//!
//! Services: `savings.report {period}` (week | month | year), `savings.dismiss_tip {id, days?}`,
//! admin-only `savings.analyze`;
//! `GET /api/savings?period=`.

use crate::core::Hub;
use crate::i18n::Msg;
use crate::integrations::heating::said::Said;
use crate::moves::{Amount, Move};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

pub const DOMAIN: &str = "savings";
pub const K_DAYS: &str = "savings/days";
pub const K_DISMISSED: &str = "savings/dismissed";
const KEEP_DAYS: usize = 400;
const SAMPLE_SECS: u64 = 600;
const TIP_DAYS: i64 = 14;
const DISMISS_DAYS: f64 = 30.0;
/// Smart-charging tip assumptions.
const EV_HOURS: f64 = 3.0;
const EV_KW: f64 = 11.0;
const EV_CHARGES_PER_MONTH: f64 = 20.0;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZoneDay {
    pub name: String,
    pub kwh: f64,
    pub cost: f64,
    /// Running mean of the target (°C) over `n` samples.
    pub target: f64,
    pub n: u32,
    /// Running mean of the outdoor temperature over `n_out` samples.
    pub outdoor: f64,
    pub n_out: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeatDay {
    pub kwh: f64,
    pub cost: f64,
    /// Cost of a plain thermostat holding every room at its target.
    pub baseline: f64,
    pub unit: String,
    pub zones: BTreeMap<String, ZoneDay>,
}

impl HeatDay {
    pub fn saved(&self) -> f64 {
        (self.baseline - self.cost).max(0.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DomainDay {
    pub count: u32,
    pub saved: Vec<Amount>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    /// Local date (YYYY-MM-DD).
    pub date: String,
    pub heating: Option<HeatDay>,
    pub moves: BTreeMap<String, DomainDay>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tip {
    pub id: String,
    /// heating | ev | automation
    pub kind: String,
    pub title: String,
    pub why: String,
    /// Estimated saving per month (money), when one can be made.
    pub monthly: Option<f64>,
    pub unit: String,
    /// `{label, service, data}` (one tap) or `{label, ask}` (a request for Alfred), with `i18n` of `label` / `ask`.
    pub action: Value,
    /// `{title, why, params}` (docs/i18n.md); `null` for texts that are not from the catalog (AI tips, learning ideas).
    #[serde(skip_serializing_if = "Value::is_null")]
    pub i18n: Value,
}

/// A tip's one-tap / ask action with its texts translatable.
pub(crate) fn action(label: Said, ask: Option<Said>, call: Option<(&str, Value)>) -> Value {
    let mut a = json!({"label": label.en});
    if let Some(q) = &ask {
        a["ask"] = json!(q.en);
    }
    if let Some((service, data)) = call {
        a["service"] = json!(service);
        a["data"] = data;
    }
    a["i18n"] = match &ask {
        Some(q) => Said::fields(&[("label", &label), ("ask", q)]),
        None => label.i18n("label"),
    };
    a
}

/// The "Ask Alfred" button label.
pub(crate) fn ask_alfred() -> Said {
    Said::new(Msg::new("energy.tip.ask_alfred"))
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn add(out: &mut Vec<Amount>, a: &Amount) {
    match out.iter_mut().find(|b| b.unit == a.unit) {
        Some(b) => b.value += a.value,
        None => out.push(a.clone()),
    }
}

/// Fold the heating runtime's status into `day` (only when its `today` is the same date).
pub fn fold_heating(day: &mut Day, status: &Value) {
    if status.get("configured").and_then(Value::as_bool) != Some(true) || status.pointer("/today/date").and_then(Value::as_str) != Some(day.date.as_str()) {
        return;
    }
    let f = |p: &str| status.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
    let h = day.heating.get_or_insert_with(HeatDay::default);
    h.kwh = f("/today/kwh");
    h.cost = f("/today/cost");
    h.baseline = f("/today/baseline_cost");
    h.unit = status.pointer("/price/unit").and_then(Value::as_str).unwrap_or("€/kWh").replace("/kWh", "");
    let outdoor = status.get("outdoor").and_then(Value::as_f64);
    for z in status.get("zones").and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = z.get("id").and_then(Value::as_str) else { continue };
        let zd = h.zones.entry(id.to_owned()).or_default();
        zd.name = z.get("name").and_then(Value::as_str).unwrap_or(id).to_owned();
        zd.kwh = z.get("today_kwh").and_then(Value::as_f64).unwrap_or(0.0);
        zd.cost = z.get("today_cost").and_then(Value::as_f64).unwrap_or(0.0);
        if let Some(t) = z.get("target").and_then(Value::as_f64) {
            zd.n += 1;
            zd.target += (t - zd.target) / zd.n as f64;
        }
        if let Some(o) = outdoor {
            zd.n_out += 1;
            zd.outdoor += (o - zd.outdoor) / zd.n_out as f64;
        }
    }
}

/// Replace the day's per-feature move totals with those of `moves`.
pub fn fold_moves(day: &mut Day, moves: &[Move]) {
    day.moves.clear();
    for m in moves {
        let d = day.moves.entry(m.domain.clone()).or_default();
        d.count += 1;
        for a in &m.saved {
            add(&mut d.saved, a);
        }
    }
    for d in day.moves.values_mut() {
        for a in &mut d.saved {
            a.value = (a.value * 1000.0).round() / 1000.0;
        }
    }
}

/// Insert or replace `day` by date, oldest first, keeping `KEEP_DAYS`.
pub fn upsert(days: &mut Vec<Day>, day: Day) {
    match days.iter_mut().find(|d| d.date == day.date) {
        Some(d) => *d = day,
        None => {
            days.push(day);
            days.sort_by(|a, b| a.date.cmp(&b.date));
        }
    }
    if days.len() > KEEP_DAYS {
        let cut = days.len() - KEEP_DAYS;
        days.drain(..cut);
    }
}

pub fn period_days(period: &str) -> Option<i64> {
    Some(match period {
        "week" => 7,
        "month" => 30,
        "year" => 365,
        _ => return None,
    })
}

/// Saved amounts of one day: heating vs a plain thermostat plus every other feature's moves.
pub fn day_saved(d: &Day) -> Vec<Amount> {
    let mut out = vec![];
    if let Some(h) = &d.heating {
        add(&mut out, &Amount::money(h.saved(), h.unit.clone()));
    }
    for (dom, m) in &d.moves {
        if dom != "heating" {
            for a in &m.saved {
                add(&mut out, a);
            }
        }
    }
    out
}

/// "€3.30", "12.00 kr", "900 L".
fn amount_text(a: &Amount) -> String {
    let n = if a.money { format!("{:.2}", a.value) } else { format!("{:.0}", a.value) };
    if a.money && a.unit.chars().count() == 1 && !a.unit.chars().all(char::is_alphabetic) {
        format!("{}{n}", a.unit)
    } else {
        format!("{n} {}", a.unit)
    }
}

/// The amounts worth showing, joined.
fn amounts_text(v: &[Amount]) -> String {
    v.iter().filter(|a| a.value >= 0.005).map(amount_text).collect::<Vec<_>>().join(", ")
}

/// "Heating", "Car charging" …; other features by their domain ("Pool pump" from `pool_pump`).
fn domain_label(d: &str) -> Said {
    let mut c = d.replace('_', " ");
    if let Some(f) = c.get_mut(..1) {
        f.make_ascii_uppercase();
    }
    Said::new(Msg::new("energy.savings.domain").p("domain", d).p("name", c))
}

/// The report for the `n` local days ending `today` (inclusive).
pub fn report(days: &[Day], today: NaiveDate, n: i64, period: &str) -> Value {
    let from = today - Duration::days(n - 1);
    let fs = from.to_string();
    let ts = today.to_string();
    let inside: Vec<&Day> = days.iter().filter(|d| d.date >= fs && d.date <= ts).collect();
    let mut saved: Vec<Amount> = vec![];
    let (mut h_cost, mut h_base, mut h_kwh, mut h_unit, mut h_days) = (0.0, 0.0, 0.0, String::new(), 0);
    let mut doms: BTreeMap<String, DomainDay> = BTreeMap::new();
    for d in &inside {
        for a in day_saved(d) {
            add(&mut saved, &a);
        }
        if let Some(h) = &d.heating {
            h_cost += h.cost;
            h_base += h.baseline;
            h_kwh += h.kwh;
            h_unit.clone_from(&h.unit);
            h_days += 1;
        }
        for (k, m) in &d.moves {
            let e = doms.entry(k.clone()).or_default();
            e.count += m.count;
            for a in &m.saved {
                add(&mut e.saved, a);
            }
        }
    }
    for a in &mut saved {
        a.value = r2(a.value);
    }
    saved.sort_by(|a, b| b.money.cmp(&a.money).then(b.value.total_cmp(&a.value)));
    let money_unit = saved.iter().find(|a| a.money).map(|a| a.unit.clone()).unwrap_or_else(|| if h_unit.is_empty() { "€".into() } else { h_unit.clone() });
    let money_of = |v: &[Amount]| v.iter().filter(|a| a.money && a.unit == money_unit).map(|a| a.value).sum::<f64>();

    let mut by_domain = vec![];
    let mut parts = vec![];
    if h_days > 0 {
        let s = (h_base - h_cost).max(0.0);
        let moves = doms.get("heating").map_or(0, |m| m.count);
        let label = domain_label("heating");
        let text = Said::new(
            Msg::new("energy.savings.heating_text")
                .p("cost", amount_text(&Amount::money(h_cost, h_unit.clone())))
                .p("baseline", amount_text(&Amount::money(h_base, h_unit.clone()))),
        );
        by_domain.push(json!({"domain": "heating", "label": label.en, "money": r2(s), "saved": [Amount::money(r2(s), h_unit.clone())], "count": moves,
            "cost": r2(h_cost), "baseline": r2(h_base), "kwh": r2(h_kwh),
            "text": text.en, "i18n": Said::fields(&[("label", &label), ("text", &text)])}));
        if s >= 0.005 {
            parts.push(format!("heating {}", amounts_text(&[Amount::money(s, h_unit.clone())])));
        }
    }
    for (k, m) in doms.iter().filter(|(k, _)| k.as_str() != "heating") {
        let mut v = m.saved.clone();
        for a in &mut v {
            a.value = r2(a.value);
        }
        let t = amounts_text(&v);
        let label = domain_label(k);
        let text = if t.is_empty() {
            Said::new(Msg::new("energy.savings.moves").p("n", m.count))
        } else {
            Said::new(Msg::new("energy.savings.moves_saved").p("n", m.count).p("amounts", t.clone()))
        };
        by_domain.push(json!({"domain": k, "label": label.en, "money": r2(money_of(&v)), "saved": v, "count": m.count,
            "text": text.en, "i18n": Said::fields(&[("label", &label), ("text", &text)])}));
        if !t.is_empty() {
            parts.push(format!("{} {t}", label.en.to_lowercase()));
        }
    }
    by_domain.sort_by(|a, b| b["money"].as_f64().unwrap_or(0.0).total_cmp(&a["money"].as_f64().unwrap_or(0.0)));

    let series: Vec<Value> = (0..n)
        .map(|i| {
            let date = (from + Duration::days(i)).to_string();
            let d = inside.iter().find(|d| d.date == date);
            let v = d.map(|d| money_of(&day_saved(d))).unwrap_or(0.0);
            let h = d.and_then(|d| d.heating.as_ref());
            json!({"date": date, "money": r2(v), "has_data": d.is_some(), "heating_cost": h.map(|h| r2(h.cost)), "heating_baseline": h.map(|h| r2(h.baseline))})
        })
        .collect();
    let money = money_of(&saved);
    // The breakdown by feature (several parts) stays English: the UI lists the features itself.
    let text = if inside.is_empty() {
        Said::new(Msg::new("energy.savings.report.none"))
    } else if money < 0.005 && saved.iter().all(|a| a.value < 0.005) {
        Said::new(Msg::new("energy.savings.report.nothing").p("period", period))
    } else {
        let head = amounts_text(&saved);
        let one = Said::new(Msg::new("energy.savings.report.saved").p("amounts", head.clone()).p("period", period));
        if parts.len() > 1 {
            Said { en: format!("{}: {}.", one.en.trim_end_matches('.'), parts.join(", ")), ..Default::default() }
        } else {
            one
        }
    };
    json!({
        "period": period, "from": fs, "to": ts, "days_tracked": inside.len(), "tracked_since": days.first().map(|d| d.date.clone()),
        "money": r2(money), "unit": money_unit, "saved": saved, "text": text.en, "i18n": text.i18n("text"), "by_domain": by_domain, "days": series,
    })
}

/// "1° cooler" tips from the last `TIP_DAYS` days, biggest first (at most 2).
pub fn setpoint_tips(days: &[Day], today: NaiveDate) -> Vec<Tip> {
    let from = (today - Duration::days(TIP_DAYS)).to_string();
    // Only finished days: today's cost is still growing.
    let ts = today.to_string();
    // zone → (name, unit, [(cost, target, outdoor) per day])
    type Acc = (String, String, Vec<(f64, f64, f64)>);
    let mut acc: BTreeMap<String, Acc> = BTreeMap::new();
    for d in days.iter().filter(|d| d.date >= from && d.date < ts) {
        let Some(h) = &d.heating else { continue };
        for (id, z) in &h.zones {
            if z.n == 0 || z.n_out == 0 || z.cost <= 0.0 {
                continue;
            }
            let e = acc.entry(id.clone()).or_insert_with(|| (z.name.clone(), h.unit.clone(), vec![]));
            e.2.push((z.cost, z.target, z.outdoor));
        }
    }
    let mut out = vec![];
    for (id, (name, unit, v)) in acc {
        if v.len() < 3 {
            continue;
        }
        let k = v.len() as f64;
        let cost = v.iter().map(|x| x.0).sum::<f64>() / k;
        let target = v.iter().map(|x| x.1).sum::<f64>() / k;
        let outdoor = v.iter().map(|x| x.2).sum::<f64>() / k;
        let delta = target - outdoor;
        if delta < 3.0 {
            continue;
        }
        let monthly = cost * 30.0 / delta;
        if monthly < 0.5 {
            continue;
        }
        let money = |x: f64| amounts_text(&[Amount::money(x, unit.clone())]);
        let title = Said::new(Msg::new("energy.tip.setpoint.title").p("name", name.clone()));
        let why = Msg::new("energy.tip.setpoint.why")
            .p("name", name.clone())
            .p("cost", money(cost))
            .p("target", (target * 10.0).round() / 10.0)
            .p("outdoor", outdoor.round())
            .p("days", v.len())
            .p("delta", delta.round());
        let why = Said::with_en(
            why,
            &[("target", json!(format!("{target:.1}"))), ("outdoor", json!(format!("{outdoor:.0}"))), ("delta", json!(format!("{delta:.0}")))],
        );
        let ask = Said::new(Msg::new("energy.tip.setpoint.ask").p("name", name.clone()));
        out.push(Tip {
            id: format!("setpoint:{id}"),
            kind: "heating".into(),
            i18n: Said::fields(&[("title", &title), ("why", &why)]),
            title: title.en,
            why: why.en,
            monthly: Some(r2(monthly)),
            unit,
            action: action(ask_alfred(), Some(ask), None),
        });
    }
    out.sort_by(|a, b| b.monthly.unwrap_or(0.0).total_cmp(&a.monthly.unwrap_or(0.0)));
    out.truncate(2);
    out
}

/// Smart-charging tip for one charger, from the next 24 h of prices.
pub fn ev_tip(switch: &str, name: &str, slots: &[crate::integrations::prices::Slot], money: &str, now: DateTime<Utc>) -> Option<Tip> {
    let end = now + Duration::hours(24);
    let ahead: Vec<f64> = slots.iter().filter(|s| s.end > now && s.start < end).map(|s| s.value).collect();
    if ahead.len() < 6 {
        return None;
    }
    let avg = ahead.iter().sum::<f64>() / ahead.len() as f64;
    let (_, _, w) = crate::integrations::prices::cheapest_window(slots, (EV_HOURS * 60.0) as i64, now, end)?;
    let gain = avg - w;
    if gain < 0.01 {
        return None;
    }
    let monthly = gain * EV_KW * EV_HOURS * EV_CHARGES_PER_MONTH;
    let title = Said::new(Msg::new("energy.tip.ev.title").p("name", name));
    let why = Msg::new("energy.tip.ev.why")
        .p("cheap", r2(w))
        .p("avg", r2(avg))
        .p("unit", money)
        .p("hours", EV_HOURS)
        .p("charges", EV_CHARGES_PER_MONTH)
        .p("kw", EV_KW);
    let why = Said::with_en(why, &[("cheap", json!(format!("{w:.2}"))), ("avg", json!(format!("{avg:.2}")))]);
    Some(Tip {
        id: format!("ev:{switch}"),
        kind: "ev".into(),
        i18n: Said::fields(&[("title", &title), ("why", &why)]),
        title: title.en,
        why: why.en,
        monthly: Some(r2(monthly)),
        unit: money.to_owned(),
        action: action(Said::new(Msg::new("energy.tip.ev.action")), None, Some(("smart_charge.set", json!({"switch": switch})))),
    })
}

pub fn load(hub: &Hub) -> Vec<Day> {
    hub.storage.get(K_DAYS).ok().flatten().unwrap_or_default()
}

fn dismissed(hub: &Hub) -> BTreeMap<String, DateTime<Utc>> {
    hub.storage.get(K_DISMISSED).ok().flatten().unwrap_or_default()
}

/// Write the current local day to the ledger.
pub fn sample(hub: &Hub, now: DateTime<Utc>) -> Result<()> {
    let tz = hub.core_config().tz();
    let local = now.with_timezone(&tz);
    let date = local.date_naive();
    let mut days = load(hub);
    let mut day = days.iter().find(|d| d.date == date.to_string()).cloned().unwrap_or_else(|| Day { date: date.to_string(), ..Default::default() });
    if let Some(rt) = crate::integrations::heating::runtime() {
        fold_heating(&mut day, &rt.status());
    }
    let midnight =
        date.and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(tz).earliest()).map(|t| t.with_timezone(&Utc)).unwrap_or(now - Duration::hours(24));
    fold_moves(&mut day, &crate::moves::between(hub, midnight, now + Duration::minutes(1), None));
    upsert(&mut days, day);
    hub.storage.set(K_DAYS, &days)
}

/// All current tips: the built-in rules plus the kept AI tips, dismissed ones left out, biggest monthly
/// estimate first.
pub fn tips(hub: &Hub, now: DateTime<Utc>) -> Vec<Tip> {
    let unit = load(hub).iter().rev().find_map(|d| d.heating.as_ref().map(|h| h.unit.clone())).unwrap_or_else(|| "€".into());
    let mut out = rule_tips(hub, now);
    out.extend(waste_tips(hub, now));
    out.extend(analyze::tips(hub, &unit));
    let hidden = dismissed(hub);
    out.retain(|t| hidden.get(&t.id).is_none_or(|until| *until <= now));
    out.sort_by(|a, b| b.monthly.unwrap_or(-1.0).total_cmp(&a.monthly.unwrap_or(-1.0)));
    out
}

/// Tips from the built-in rules (none hidden).
pub fn rule_tips(hub: &Hub, now: DateTime<Utc>) -> Vec<Tip> {
    let today = now.with_timezone(&hub.core_config().tz()).date_naive();
    let mut out = setpoint_tips(&load(hub), today);
    // Chargers with a status sensor that smart charging does not handle yet.
    let configured: Vec<String> = hub
        .storage
        .get::<Vec<crate::smart_charge::Charger>>(crate::smart_charge::K_CONFIG)
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.switch)
        .collect();
    let prices = std::cell::OnceCell::new();
    for s in hub.states.domain("switch") {
        let id = s.entity_id.as_str();
        let Some(base) = id.strip_prefix("switch.").and_then(|x| x.strip_suffix("_charging")) else { continue };
        if configured.iter().any(|c| c == id) || hub.states.get(&format!("sensor.{base}_status")).is_none() {
            continue;
        }
        let name = s
            .attributes
            .get("friendly_name")
            .and_then(Value::as_str)
            .map(|n| n.trim_end_matches(" Charging").to_owned())
            .unwrap_or_else(|| base.replace('_', " "));
        if let Some((slots, money)) = prices.get_or_init(|| crate::smart_charge::price_slots(hub, None, now)) {
            out.extend(ev_tip(id, &name, slots, money, now));
        }
    }
    // Energy automations the learning engine suggested.
    if let Some(l) = crate::learning::instance(hub) {
        for s in l.suggestions().into_iter().filter(|s| s.kind == "energy" && s.state == "new") {
            out.push(Tip {
                id: format!("idea:{}", s.id),
                kind: "automation".into(),
                title: s.title.clone(),
                why: s.why.clone(),
                monthly: None,
                unit: String::new(),
                action: action(Said::new(Msg::new("energy.tip.automate")), None, Some(("learning.accept_suggestion", json!({"id": s.id})))),
                i18n: Value::Null,
            });
        }
    }
    out
}

/// Repeated waste as tips.
pub fn waste_tips(hub: &Hub, now: DateTime<Utc>) -> Vec<Tip> {
    let auto_away = waste::heating_auto_away();
    waste::offers(&waste::load(hub), now, hub.core_config().tz())
        .into_iter()
        .map(|o| {
            let (title, why, action) = waste::describe_said(&o, auto_away);
            Tip {
                id: o.id.clone(),
                kind: "waste".into(),
                i18n: Said::fields(&[("title", &title), ("why", &why)]),
                title: title.en,
                why: why.en,
                monthly: Some(o.monthly),
                unit: o.unit.clone(),
                action,
            }
        })
        .collect()
}

/// Report plus tips for `period`.
pub fn view(hub: &Hub, period: &str, now: DateTime<Utc>) -> Result<Value> {
    let n = period_days(period).ok_or_else(|| anyhow!("period must be week, month or year"))?;
    let today = now.with_timezone(&hub.core_config().tz()).date_naive();
    let mut v = report(&load(hub), today, n, period);
    let tips = tips(hub, now);
    let monthly: f64 = tips.iter().filter_map(|t| t.monthly).sum();
    v["tips"] = json!(tips);
    v["tips_monthly"] = json!(r2(monthly));
    v["ai"] = json!({"at": analyze::stored(hub).at});
    v["waste"] = waste::summary(&waste::load(hub), now, n);
    Ok(v)
}

pub fn dismiss(hub: &Hub, id: &str, days: f64, now: DateTime<Utc>) -> Result<Value> {
    let mut d = dismissed(hub);
    d.retain(|_, until| *until > now);
    d.insert(id.to_owned(), now + Duration::minutes((days.clamp(1.0, 365.0) * 1440.0) as i64));
    hub.storage.set(K_DISMISSED, &d)?;
    Ok(json!({"dismissed": id}))
}

pub struct Savings;

impl Savings {
    /// Sample now and every 10 minutes; register the services.
    pub fn start(hub: Arc<Hub>, engine: Arc<crate::automation::Engine>) {
        register_services(&hub);
        register_rule_service(&hub, &engine);
        let w2: Weak<Hub> = Arc::downgrade(&hub);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(waste::TICK_SECS));
            loop {
                tick.tick().await;
                let Some(h) = w2.upgrade() else { break };
                if let Err(e) = waste::sample(&h, Utc::now()) {
                    tracing::warn!("savings waste: {e:#}");
                }
            }
        });
        let weak: Weak<Hub> = Arc::downgrade(&hub);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(SAMPLE_SECS));
            loop {
                tick.tick().await;
                let Some(h) = weak.upgrade() else { break };
                if let Err(e) = sample(&h, Utc::now()) {
                    tracing::warn!("savings: {e:#}");
                }
                analyze::refresh_if_due(&h, Utc::now()).await;
            }
        });
    }
}

pub fn register_services(hub: &Arc<Hub>) {
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "report",
        "Savings report",
        "What Alfred saved over a week, 30 days or a year, and energy wasted (waste:{kwh, money, unit, count, by_kind:[{kind, label, kwh, money, count}], recent:[{kind, label, name, start, end, kwh, money, estimated, ongoing}]}: heating with a window open or past its target or in an empty house, devices and lights on while nobody is home or overnight): {text, money, unit, saved:[{value, unit, money}], by_domain:[{domain, label, money, saved, count, text}] (heating = less than a plain thermostat holding every room at its target), days:[{date, money}], tips:[{id, kind, title, why, monthly (estimated money per month), unit, action:{label, service, data} | {label, ask}}], tips_monthly}. Use it when asked what Alfred saved or how to save more.",
        json!({ "period": { "description": "week (default), month or year", "example": "month" } }),
        crate::service_fn!(|hub, call| view(&hub, call.get_str("period").unwrap_or("week"), Utc::now())),
    );
    hub.register_service(
        DOMAIN,
        "analyze",
        "Find savings tips with AI",
        "Send a summary of the home's energy data (30 days of heating cost, rooms, tariff, hourly grid use, devices, biggest power draws; no people or presence) to the configured AI provider and keep up to 5 tips it finds (refreshed weekly afterwards). Response: {at, tips:[{title, why, monthly, ask}]}. Admin only.",
        json!({}),
        Arc::new(|hub: Arc<Hub>, _call: crate::core::ServiceCall| Box::pin(async move { Ok(json!(analyze::analyze(&hub, Utc::now()).await?)) })),
    );
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "dismiss_tip",
        "Hide a savings tip",
        "Hide a tip from the savings report (30 days by default).",
        json!({
            "id": { "description": "Tip id from savings.report", "required": true, "example": "setpoint:living" },
            "days": { "description": "How long to hide it (default 30)", "example": 30 }
        }),
        crate::service_fn!(|hub, call| dismiss(
            &hub,
            call.get_str("id").ok_or_else(|| anyhow!("id required"))?,
            call.get_f64("days").unwrap_or(DISMISS_DAYS),
            Utc::now()
        )),
    );
}

/// `savings.add_rule {id}`: add the automation a repeated-waste tip offers. Admin only.
pub fn register_rule_service(hub: &Arc<Hub>, engine: &Arc<crate::automation::Engine>) {
    let eng = Arc::downgrade(engine);
    hub.register_service(
        DOMAIN,
        "add_rule",
        "Add a rule against waste",
        "Add the automation a repeated-waste tip offers (id waste:<kind>:<entity> from savings.report tips), e.g. switch a plug off when everyone leaves. Nothing is switched off until this is called. Response: {automation_id, alias, message}. Admin only.",
        json!({ "id": { "description": "Tip id from savings.report", "required": true, "example": "waste:away_device:switch.dehumidifier" } }),
        Arc::new(move |hub: Arc<Hub>, call: crate::core::ServiceCall| {
            let eng = eng.clone();
            Box::pin(async move {
                let engine = eng.upgrade().ok_or_else(|| anyhow!("automations are not running"))?;
                waste::add_rule(&hub, &engine, call.get_str("id").ok_or_else(|| anyhow!("id required"))?, Utc::now())
            })
        }),
    );
}

pub mod analyze;
pub mod waste;

#[cfg(test)]
mod tests;
