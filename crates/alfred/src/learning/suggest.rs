//! Automation suggestions: sequence mining over manual actions, device
//! capability templates and energy patterns; plus the suggestion store with
//! feedback (accept / dismiss / snooze, override watching).

use super::journal::*;
use super::topology::{Role, Topology};
use super::train::Trained;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// Pseudo entity for "everybody left" / "someone came home".
const HOUSE: u16 = u16::MAX;
const HOUSE_EMPTY: u16 = 0;
const HOUSE_OCCUPIED: u16 = 1;
/// Action code for "dimmed" (brightness dropped while staying on).
const DIM: u16 = u16::MAX - 1;
const MAX_PAIRS: usize = 4_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Suggestion {
    pub id: String,
    /// pattern | device | energy
    pub kind: String,
    pub title: String,
    /// Plain-language evidence ("you turned on … on 23 of the last 30 evenings").
    pub why: String,
    pub confidence: f32,
    /// Draft automation (HA-compatible JSON; may use `use_blueprint`).
    pub automation: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint: Option<String>,
    /// new | accepted | dismissed | snoozed
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<DateTime<Utc>>,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub trigger_entities: Vec<String>,
    pub action_entities: Vec<String>,
    /// (entity, state) the automation sets — watched for user overrides.
    #[serde(default)]
    pub expect: Vec<(String, String)>,
    #[serde(default)]
    pub evidence: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub overrides: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Feedback {
    /// Per-kind confidence bias added to the minimum confidence.
    pub bias: BTreeMap<String, f32>,
    /// Dismissed signatures: (kind, trigger entities, action entities).
    pub dismissed: Vec<(String, Vec<String>, Vec<String>)>,
}

impl Feedback {
    /// Similar = shares an action entity and a trigger entity (any state, any
    /// time window), or both have no triggers/actions on that side.
    pub fn suppressed(&self, _kind: &str, triggers: &[String], actions: &[String]) -> bool {
        self.dismissed.iter().any(|(_, t, a)| {
            let a_hit = a.iter().any(|x| actions.contains(x)) || (a.is_empty() && actions.is_empty());
            let t_hit = t.iter().any(|x| triggers.contains(x)) || (t.is_empty() && triggers.is_empty());
            a_hit && t_hit
        })
    }
    pub fn min_conf(&self, kind: &str) -> f32 {
        0.5 + self.bias.get(kind).copied().unwrap_or(0.0)
    }
}

pub fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", h as u32)
}

#[derive(Default)]
struct TStat {
    n: u32,
    hours: [u32; 24],
    days: BTreeMap<i32, u32>,
}

#[derive(Default)]
struct PStat {
    n: u32,
    hours: [u32; 24],
    days: BTreeMap<i32, u32>,
    delays: Vec<u32>,
    values: Vec<f32>,
}

/// (entity index, state code)
type Key = (u16, u16);

struct Recent {
    t: u32,
    key: (u16, u16),
    credited: Vec<(u16, u16)>,
}

/// Mining input knobs.
pub struct MineCfg<'a> {
    pub feedback: &'a Feedback,
    /// JSON text of existing automations (to skip already-automated pairs).
    pub existing: &'a [String],
    pub min_support: u32,
    pub min_days: u32,
    pub min_lift: f32,
}

fn window(t: (u16, u16)) -> u32 {
    if t.0 == HOUSE {
        900
    } else {
        120
    }
}

fn hours_mask(from: usize, len: usize) -> u32 {
    (0..len).fold(0u32, |m, i| m | 1 << ((from + i) % 24))
}

/// Best hour range covering ≥ 90% of co-occurrences with the highest ratio.
fn best_range(pair: &[u32; 24], trig: &[u32; 24]) -> (usize, usize) {
    let tot: u32 = pair.iter().sum();
    let mut best = (0usize, 24usize, -1.0f32);
    for len in 1..=24usize {
        for s in 0..24usize {
            if len == 24 && s > 0 {
                break;
            }
            let (mut p, mut t) = (0, 0);
            for i in 0..len {
                p += pair[(s + i) % 24];
                t += trig[(s + i) % 24];
            }
            if (p as f32) < 0.9 * tot as f32 || t == 0 {
                continue;
            }
            let c = p as f32 / t as f32;
            if c > best.2 + 0.02 {
                best = (s, len, c);
            }
        }
    }
    if best.1 >= 20 {
        (0, 24)
    } else {
        (best.0, best.1)
    }
}

fn period_word(from: usize, len: usize) -> String {
    let end = (from + len) % 24;
    let r = format!("{from:02}:00–{end:02}:00");
    if len >= 24 {
        return "days".into();
    }
    let within = |a: usize, b: usize| from >= a && from + len <= b;
    if within(15, 24) {
        format!("evenings ({r})")
    } else if within(4, 12) {
        format!("mornings ({r})")
    } else if from >= 21 || (from + len) % 24 <= 7 && from >= 20 {
        format!("nights ({r})")
    } else {
        format!("days between {r}")
    }
}

fn trigger_phrase(topo: &Topology, ent: &str, state: &str, persons: usize) -> String {
    let name = topo.name(ent);
    match (topo.info(ent).map(|i| i.role), state) {
        (_, _) if ent == "learning.house" => {
            if state == "empty" {
                if persons > 1 {
                    "the last person left home".into()
                } else {
                    "you left home".into()
                }
            } else {
                "someone came home".into()
            }
        }
        (Some(Role::Door | Role::Window), "on" | "open") => format!("{name} opened"),
        (Some(Role::Door | Role::Window), _) => format!("{name} closed"),
        (Some(Role::Motion), _) => format!("{name} detected motion"),
        (Some(Role::Presence), "home") => format!("{name} came home"),
        (Some(Role::Presence), _) => format!("{name} left"),
        (Some(Role::Media), "playing") => format!("{name} started playing"),
        (Some(_), s) => format!("{name} turned {s}"),
        (None, s) => format!("{name} → {s}"),
    }
}

/// (verb, service, data) for an action key. None = never suggested (e.g. unlocking).
fn action_service(domain: &str, state: &str, dim_pct: Option<f32>) -> Option<(&'static str, String, Value)> {
    Some(match (domain, state) {
        ("light", "dim") => ("dimmed", "light.turn_on".into(), json!({ "brightness_pct": dim_pct.unwrap_or(30.0).round() })),
        ("light" | "switch" | "fan" | "input_boolean", "on") => ("turned on", format!("{domain}.turn_on"), json!({})),
        ("light" | "switch" | "fan" | "input_boolean", "off") => ("turned off", format!("{domain}.turn_off"), json!({})),
        ("cover", "open") => ("opened", "cover.open_cover".into(), json!({})),
        ("cover", "closed") => ("closed", "cover.close_cover".into(), json!({})),
        ("media_player", "off") => ("turned off", "media_player.turn_off".into(), json!({})),
        ("media_player", "paused") => ("paused", "media_player.media_pause".into(), json!({})),
        ("lock", "locked") => ("locked", "lock.lock".into(), json!({})),
        ("climate", "off") => ("turned off", "climate.turn_off".into(), json!({})),
        ("valve", "closed") => ("closed", "valve.close_valve".into(), json!({})),
        _ => return None,
    })
}

fn delay_phrase(d: &mut [u32]) -> String {
    d.sort_unstable();
    let p90 = d.get(((d.len() as f32 - 1.0) * 0.9) as usize).copied().unwrap_or(60);
    if p90 <= 60 {
        "within 1 min".into()
    } else {
        format!("within {} min", p90.div_ceil(60))
    }
}

/// A mined or templated candidate before it enters the store.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub kind: String,
    pub title: String,
    pub why: String,
    pub confidence: f32,
    pub automation: Value,
    pub blueprint: Option<String>,
    pub triggers: Vec<String>,
    pub actions: Vec<String>,
    pub expect: Vec<(String, String)>,
    pub evidence: Value,
    /// Merge key: same trigger + condition + service → one automation.
    merge: Option<String>,
}

impl Candidate {
    pub fn id(&self) -> String {
        let mut a = self.actions.clone();
        a.sort();
        let mut t = self.triggers.clone();
        t.sort();
        format!("{}_{}", &self.kind[..1], short_hash(&format!("{}|{}|{}|{}", self.kind, t.join(","), a.join(","), self.merge.clone().unwrap_or_default())))
    }
}

fn already_automated(existing: &[String], trig: &[String], act: &[String]) -> bool {
    existing.iter().any(|a| trig.iter().all(|t| a.contains(&format!("\"{t}\""))) && act.iter().all(|x| a.contains(&format!("\"{x}\""))))
}

fn house_trigger(persons: &[String], to: &str) -> (Value, Value) {
    (
        json!({ "platform": "state", "entity_id": persons, "to": to }),
        json!({ "condition": "state", "entity_id": persons, "state": to, "match": if to == "home" { "any" } else { "all" } }),
    )
}

/// Stream the journal and mine trigger → manual action patterns, plus
/// "left on while away" energy patterns.
pub fn mine(topo: &Topology, dicts: &Dicts, mut next: impl FnMut(&mut Vec<Ev>) -> bool, now: u32, cfg: &MineCfg) -> Vec<Candidate> {
    let roles: Vec<Option<Role>> = (0..dicts.entities.len()).map(|i| topo.info(dicts.entities.name(i as u16)).map(|x| x.role)).collect();
    let persons_ids = topo.persons();
    let persons: Vec<u16> = persons_ids.iter().filter_map(|p| dicts.entities.get(p)).collect();
    let mut person_home: HashMap<u16, bool> = HashMap::new();
    let mut house_home: Option<bool> = None;
    let mut prev: HashMap<u16, (u16, f32)> = HashMap::new();
    let mut recent: VecDeque<Recent> = VecDeque::new();
    let mut tstat: HashMap<(u16, u16), TStat> = HashMap::new();
    let mut acount: HashMap<(u16, u16), u32> = HashMap::new();
    let mut pairs: HashMap<(Key, Key), PStat> = HashMap::new();
    // Left-on-while-away.
    let mut empty_since: Option<u32> = None;
    let mut lights_on: HashMap<u16, u32> = HashMap::new();
    let mut left_on: HashMap<u16, (f32, BTreeSet<i32>)> = HashMap::new();
    let (mut first, mut last) = (u32::MAX, 0u32);
    let mut buf = Vec::with_capacity(8192);

    let on_trigger = |key: (u16, u16), t: u32, recent: &mut VecDeque<Recent>, tstat: &mut HashMap<(u16, u16), TStat>, topo: &Topology| {
        let h = topo.local(t);
        let (hour, day) = (chrono::Timelike::hour(&h) as usize, topo.day(t));
        let s = tstat.entry(key).or_default();
        s.n += 1;
        s.hours[hour] += 1;
        *s.days.entry(day).or_default() |= 1 << hour;
        recent.push_back(Recent { t, key, credited: vec![] });
    };

    while next(&mut buf) {
        for ev in &buf {
            first = first.min(ev.t);
            last = last.max(ev.t);
            while recent.front().is_some_and(|r| ev.t - r.t > 900) {
                recent.pop_front();
            }
            let Some(Some(role)) = roles.get(ev.e as usize).copied() else { continue };
            let p = prev.insert(ev.e, (ev.s, ev.v));
            let changed = p.is_none_or(|p| p.0 != ev.s);
            // Presence → synthetic house trigger.
            if role == Role::Presence && persons.contains(&ev.e) && matches!(ev.s, ST_HOME | ST_NOT_HOME) {
                person_home.insert(ev.e, ev.s == ST_HOME);
                let any = persons.iter().any(|q| person_home.get(q).copied().unwrap_or(false));
                if house_home != Some(any) {
                    if house_home.is_some() {
                        on_trigger((HOUSE, if any { HOUSE_OCCUPIED } else { HOUSE_EMPTY }), ev.t, &mut recent, &mut tstat, topo);
                    }
                    house_home = Some(any);
                    if !any {
                        empty_since = Some(ev.t);
                    } else if let Some(s) = empty_since.take() {
                        for (l, on_t) in &lights_on {
                            let dur = ev.t - (*on_t).max(s);
                            if dur >= 1800 {
                                let e = left_on.entry(*l).or_default();
                                e.0 += dur as f32;
                                e.1.insert(topo.day(s));
                            }
                        }
                    }
                }
            }
            if role == Role::Light && changed {
                if ev.s == ST_ON {
                    lights_on.insert(ev.e, ev.t);
                } else if let Some(on_t) = lights_on.remove(&ev.e) {
                    if let Some(s) = empty_since {
                        let dur = ev.t.saturating_sub(on_t.max(s));
                        if dur >= 1800 {
                            let e = left_on.entry(ev.e).or_default();
                            e.0 += dur as f32;
                            e.1.insert(topo.day(s));
                        }
                    }
                }
            }
            // Triggers.
            let is_trigger = match role {
                Role::Motion => ev.s == ST_ON,
                Role::Door | Role::Window | Role::Moisture => changed && ev.s != ST_UNAVAILABLE && ev.s != ST_UNKNOWN,
                Role::Presence => changed && matches!(ev.s, ST_HOME | ST_NOT_HOME),
                Role::Media | Role::Alarm => changed && ev.s != ST_UNAVAILABLE && ev.s != ST_UNKNOWN && ev.s != S_NUM,
                _ => false,
            };
            if is_trigger {
                on_trigger((ev.e, ev.s), ev.t, &mut recent, &mut tstat, topo);
            }
            // Manual actions.
            if !role.is_actuator() || !ev.c.is_human() || ev.s == S_NUM || ev.s == ST_UNAVAILABLE || ev.s == ST_UNKNOWN {
                continue;
            }
            let akey = if changed {
                (ev.e, ev.s)
            } else if role == Role::Light && ev.s == ST_ON && p.is_some_and(|p| p.1.is_finite() && ev.v.is_finite() && ev.v < p.1 * 0.8) {
                (ev.e, DIM)
            } else {
                continue;
            };
            *acount.entry(akey).or_default() += 1;
            let h = topo.local(ev.t);
            let (hour, day) = (chrono::Timelike::hour(&h) as usize, topo.day(ev.t));
            let mut seen: HashSet<(u16, u16)> = HashSet::new();
            for r in recent.iter_mut().rev() {
                if ev.t - r.t > window(r.key) || r.key.0 == ev.e || !seen.insert(r.key) || r.credited.contains(&akey) {
                    continue;
                }
                if pairs.len() >= MAX_PAIRS && !pairs.contains_key(&(r.key, akey)) {
                    continue;
                }
                r.credited.push(akey);
                let ps = pairs.entry((r.key, akey)).or_default();
                ps.n += 1;
                ps.hours[hour] += 1;
                *ps.days.entry(day).or_default() |= 1 << hour;
                if ps.delays.len() < 400 {
                    ps.delays.push(ev.t - r.t);
                }
                if akey.1 == DIM && ps.values.len() < 400 {
                    ps.values.push(ev.v);
                }
            }
        }
    }
    let span = last.saturating_sub(first).max(1) as f32;
    let ename = |e: u16| -> String {
        if e == HOUSE {
            "learning.house".into()
        } else {
            dicts.entities.name(e).to_owned()
        }
    };
    let sname = |e: u16, s: u16| -> String {
        if e == HOUSE {
            if s == HOUSE_EMPTY { "empty" } else { "occupied" }.into()
        } else if s == DIM {
            "dim".into()
        } else {
            dicts.state_name(s).to_owned()
        }
    };
    let mut cands: Vec<Candidate> = vec![];
    for ((tk, ak), ps) in &pairs {
        let Some(ts) = tstat.get(tk) else { continue };
        let na = acount.get(ak).copied().unwrap_or(0);
        let w = window(*tk) as f32;
        let expected = (na as f32 * w / span).min(1.0);
        let (from, len) = best_range(&ps.hours, &ts.hours);
        let mask = hours_mask(from, len);
        let n_r: u32 = (0..len).map(|i| ps.hours[(from + i) % 24]).sum();
        let t_r: u32 = (0..len).map(|i| ts.hours[(from + i) % 24]).sum();
        let conf = n_r as f32 / t_r.max(1) as f32;
        let lift = (ps.n as f32 / ts.n.max(1) as f32) / expected.max(1e-6);
        let days_t = ts.days.values().filter(|m| *m & mask != 0).count() as u32;
        let days_p = ps.days.values().filter(|m| *m & mask != 0).count() as u32;
        let day_ratio = days_p as f32 / days_t.max(1) as f32;
        let (tent, aent) = (ename(tk.0), ename(ak.0));
        let (tstate, astate) = (sname(tk.0, tk.1), sname(ak.0, ak.1));
        let domain = aent.split('.').next().unwrap_or("");
        let dim_pct = if ps.values.is_empty() {
            None
        } else {
            let mut v = ps.values.clone();
            v.sort_by(f32::total_cmp);
            Some(v[v.len() / 2] / 255.0 * 100.0)
        };
        let Some((verb, service, data)) = action_service(domain, &astate, dim_pct) else { continue };
        if n_r < cfg.min_support || days_p < cfg.min_days || lift < cfg.min_lift || conf.min(day_ratio) < cfg.feedback.min_conf("pattern") {
            continue;
        }
        let trig_entities: Vec<String> = if tk.0 == HOUSE { persons_ids.clone() } else { vec![tent.clone()] };
        if cfg.feedback.suppressed("pattern", &trig_entities, std::slice::from_ref(&aent))
            || already_automated(cfg.existing, &trig_entities, std::slice::from_ref(&aent))
        {
            continue;
        }
        let mut delays = ps.delays.clone();
        let when = delay_phrase(&mut delays);
        let tphrase = trigger_phrase(topo, &tent, &tstate, persons_ids.len());
        let period = period_word(from, len);
        let why = format!(
            "You {verb} {} {when} after {tphrase} on {days_p} of the last {days_t} {} that happened ({n_r} times in all; {:.0}× more often than chance).",
            topo.name(&aent),
            if len >= 24 { "days".to_owned() } else { period.clone() },
            lift.min(999.0)
        );
        let (trigger, cond) = if tk.0 == HOUSE {
            let (t, c) = house_trigger(&persons_ids, if tk.1 == HOUSE_EMPTY { "not_home" } else { "home" });
            (t, Some(c))
        } else {
            (json!({ "platform": "state", "entity_id": tent, "to": tstate }), None)
        };
        let mut conditions: Vec<Value> = cond.into_iter().collect();
        if len < 24 {
            conditions.push(json!({ "condition": "time", "after": format!("{from:02}:00:00"), "before": format!("{:02}:00:00", (from + len) % 24) }));
        }
        let confidence = (conf.min(day_ratio) * (1.0 - (-(days_p as f32) / 6.0).exp())).clamp(0.0, 0.99);
        let merge = format!("{}|{}|{}|{}|{}", tent, tstate, service, data, mask);
        cands.push(Candidate {
            kind: "pattern".into(),
            title: String::new(),
            why,
            confidence: (confidence * 100.0).round() / 100.0,
            automation: json!({
                "triggers": [trigger],
                "conditions": conditions,
                "actions": [{ "service": service, "target": { "entity_id": [aent.clone()] }, "data": data }],
                "mode": "single",
            }),
            blueprint: None,
            triggers: trig_entities,
            actions: vec![aent.clone()],
            expect: vec![(aent.clone(), if astate == "dim" { "on".into() } else { astate.clone() })],
            evidence: json!({ "support": n_r, "trigger_count": t_r, "confidence": (conf * 100.0).round() / 100.0, "lift": (lift.min(999.0) * 10.0).round() / 10.0, "days": days_p, "days_with_trigger": days_t, "hours": if len < 24 { json!([from, (from + len) % 24]) } else { Value::Null }, "trigger": format!("{tent} → {tstate}"), "action": format!("{aent} → {astate}") }),
            merge: Some(merge),
        });
        let c = cands.last_mut().expect("just pushed");
        c.title = format!("{} {} when {tphrase}", capital(verb), topo.name(&aent));
    }
    // Lights left on while away → turn off when everyone leaves.
    if !persons_ids.is_empty() {
        let mut ents: Vec<(String, f32, usize)> = left_on.iter().filter(|(_, (_, d))| d.len() >= 3).map(|(e, (secs, d))| (ename(*e), *secs, d.len())).collect();
        ents.sort_by(|a, b| a.0.cmp(&b.0));
        ents.retain(|(e, _, _)| !cfg.feedback.suppressed("energy", &persons_ids, std::slice::from_ref(e)));
        if !ents.is_empty() {
            let names: Vec<String> = ents.iter().map(|(e, s, d)| format!("{} ({d} days, {:.0} h)", topo.name(e), s / 3600.0)).collect();
            let (t, c) = house_trigger(&persons_ids, "not_home");
            let actions: Vec<String> = ents.iter().map(|x| x.0.clone()).collect();
            let days = ents.iter().map(|x| x.2).max().unwrap_or(0);
            cands.push(Candidate {
                kind: "energy".into(),
                title: "Turn off lights left on when everyone leaves".into(),
                why: format!("Lights stayed on while nobody was home: {}.", names.join(", ")),
                confidence: (0.5 + 0.05 * days as f32).min(0.9),
                automation: json!({ "triggers": [t], "conditions": [c], "actions": [{ "service": "light.turn_off", "target": { "entity_id": actions.clone() } }], "mode": "single" }),
                blueprint: None,
                triggers: persons_ids.clone(),
                actions: actions.clone(),
                expect: actions.iter().map(|a| (a.clone(), "off".into())).collect(),
                evidence: json!({ "lights": ents.iter().map(|(e, s, d)| json!({"entity_id": e, "days": d, "hours": (s / 360.0).round() / 10.0})).collect::<Vec<_>>() }),
                merge: Some(format!("learning.house|empty|light.turn_off|{{}}|{}", hours_mask(0, 24))),
            });
        }
    }
    let _ = now;
    // One trigger per action: best state of an entity (door opened vs closed),
    // and "someone came home" beats a single person's arrival.
    cands.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept: Vec<Candidate> = vec![];
    for c in cands {
        let dup = kept.iter().any(|k| {
            k.kind == c.kind
                && k.expect == c.expect
                && (k.triggers == c.triggers
                    || (k.triggers.len() > 1 && c.triggers.len() == 1 && k.triggers.contains(&c.triggers[0]))
                    || (c.triggers.len() > 1 && k.triggers.len() == 1 && c.triggers.contains(&k.triggers[0])))
        });
        if !dup {
            kept.push(c);
        }
    }
    merge_candidates(kept, topo)
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Same trigger + same time window + same service → one automation with all entities.
fn merge_candidates(cands: Vec<Candidate>, topo: &Topology) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = vec![];
    for c in cands {
        let Some(m) = c.merge.clone() else {
            out.push(c);
            continue;
        };
        if let Some(o) = out.iter_mut().find(|o| o.merge.as_deref() == Some(m.as_str())) {
            for a in &c.actions {
                if !o.actions.contains(a) {
                    o.actions.push(a.clone());
                }
            }
            for e in c.expect {
                if !o.expect.contains(&e) {
                    o.expect.push(e);
                }
            }
            o.actions.sort();
            o.automation["actions"][0]["target"]["entity_id"] = json!(o.actions);
            if o.kind == "energy" || c.kind == "energy" {
                o.kind = "energy".into();
            }
            o.why = format!("{} {}", o.why, c.why);
            o.confidence = o.confidence.max(c.confidence);
            let ev = o.evidence.clone();
            o.evidence = json!({ "merged": [ev, c.evidence] });
            let names: Vec<String> = o.actions.iter().map(|a| topo.name(a)).collect();
            if let Some((verb, rest)) = o.title.split_once(" when ") {
                let v = verb.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                o.title = format!("{v} {} when {rest}", join_names(&names));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn join_names(n: &[String]) -> String {
    match n.len() {
        0 => String::new(),
        1 => n[0].clone(),
        2 => format!("{} and {}", n[0], n[1]),
        _ => format!("{}, {} and {} more", n[0], n[1], n.len() - 2),
    }
}

/// Standard automations from device capabilities (no history needed).
pub fn templates(topo: &Topology, trained: &Trained, cfg: &MineCfg, mined: &[Candidate]) -> Vec<Candidate> {
    let mut out = vec![];
    let covered = |trig: &str, act: &str| mined.iter().any(|m| m.triggers.iter().any(|t| t == trig) && m.actions.iter().any(|a| a == act));
    let ok = |kind: &str, t: &[String], a: &[String]| !cfg.feedback.suppressed(kind, t, a) && !already_automated(cfg.existing, t, a);
    for area in topo.areas.keys() {
        let an = topo.area_name(area);
        let motions = topo.in_area(area, Role::Motion);
        let lights: Vec<String> = topo.in_area(area, Role::Light).iter().map(|e| e.entity_id.clone()).collect();
        if let (Some(m), false) = (motions.first(), lights.is_empty()) {
            let t = vec![m.entity_id.clone()];
            if ok("device", &t, &lights) && !lights.iter().any(|l| covered(&m.entity_id, l)) {
                let hold = trained.hold_s.get(area).copied();
                let wait = hold.map(|h| ((h / 5.0).round() * 5.0).max(60.0)).unwrap_or(120.0);
                let names: Vec<String> = lights.iter().map(|l| topo.name(l)).collect();
                out.push(Candidate {
                    kind: "device".into(),
                    title: format!("Motion-activated lights in {an}"),
                    why: format!(
                        "{an} has a motion sensor ({}) and {} ({}), and no automation connects them. {}",
                        m.name,
                        if lights.len() == 1 { "a light".to_owned() } else { format!("{} lights", lights.len()) },
                        join_names(&names),
                        match hold {
                            Some(h) => format!("While someone is in {an}, motion pauses for at most ~{:.0} min, so the lights would stay on {:.0} s after the last motion.", h / 60.0, wait),
                            None => format!("The lights would turn off {wait:.0} s after the last motion."),
                        }
                    ),
                    confidence: if hold.is_some() { 0.7 } else { 0.6 },
                    automation: json!({ "use_blueprint": { "path": "homeassistant/motion_light.yaml", "input": { "motion_entity": m.entity_id, "light_target": { "entity_id": lights }, "no_motion_wait": wait } } }),
                    blueprint: Some("homeassistant/motion_light.yaml".into()),
                    triggers: t,
                    actions: lights.clone(),
                    expect: lights.iter().map(|l| (l.clone(), "on".into())).collect(),
                    evidence: json!({ "area": area, "motion_sensor": m.entity_id, "lights": lights, "hold_s": hold }),
                    merge: None,
                });
            }
        }
        // TRV + window in the same room.
        let climates: Vec<String> = topo.in_area(area, Role::Climate).iter().map(|e| e.entity_id.clone()).collect();
        let windows: Vec<String> = topo.in_area(area, Role::Window).iter().map(|e| e.entity_id.clone()).collect();
        if !climates.is_empty() && !windows.is_empty() && ok("device", &windows, &climates) {
            out.push(Candidate {
                kind: "device".into(),
                title: format!("Pause heating in {an} while a window is open"),
                why: format!("{an} has {} and {}; heating with the window open wastes energy. This turns the heating off after the window has been open 2 min and back to heat when it closes.", join_names(&climates.iter().map(|c| topo.name(c)).collect::<Vec<_>>()), join_names(&windows.iter().map(|c| topo.name(c)).collect::<Vec<_>>())),
                confidence: 0.65,
                automation: json!({
                    "mode": "restart",
                    "triggers": [
                        { "platform": "state", "entity_id": windows, "to": "on", "for": "00:02:00", "id": "open" },
                        { "platform": "state", "entity_id": windows, "to": "off", "id": "closed" }
                    ],
                    "actions": [{ "choose": [
                        { "conditions": [{ "condition": "trigger", "id": "open" }], "sequence": [{ "service": "climate.set_hvac_mode", "target": { "entity_id": climates }, "data": { "hvac_mode": "off" } }] },
                        { "conditions": [{ "condition": "trigger", "id": "closed" }], "sequence": [{ "service": "climate.set_hvac_mode", "target": { "entity_id": climates }, "data": { "hvac_mode": "heat" } }] }
                    ] }]
                }),
                blueprint: None,
                triggers: windows.clone(),
                actions: climates.clone(),
                expect: vec![],
                evidence: json!({ "area": area }),
                merge: None,
            });
        }
    }
    let all = |r: Role| -> Vec<String> {
        let mut v: Vec<String> = topo.ents.values().filter(|e| e.role == r).map(|e| e.entity_id.clone()).collect();
        v.sort();
        v
    };
    // Leak sensor + water valve.
    let (leaks, valves) = (all(Role::Moisture), all(Role::Valve));
    if !leaks.is_empty() && !valves.is_empty() && ok("device", &leaks, &valves) {
        out.push(Candidate {
            kind: "device".into(),
            title: "Close the water valve when a leak is detected".into(),
            why: format!("You have {} and {}; closing the valve automatically limits water damage.", join_names(&leaks.iter().map(|c| topo.name(c)).collect::<Vec<_>>()), join_names(&valves.iter().map(|c| topo.name(c)).collect::<Vec<_>>())),
            confidence: 0.85,
            automation: json!({ "mode": "single", "triggers": [{ "platform": "state", "entity_id": leaks, "to": "on" }], "actions": [{ "service": "valve.close_valve", "target": { "entity_id": valves } }, { "notify": "Water leak detected by {{ trigger.to_state.name }} — the main valve was closed.", "title": "Water leak" }] }),
            blueprint: None,
            triggers: leaks.clone(),
            actions: valves.clone(),
            expect: valves.iter().map(|v| (v.clone(), "closed".into())).collect(),
            evidence: json!({}),
            merge: None,
        });
    }
    // Doors + alarm panel.
    let (doors, alarms) = (all(Role::Door), all(Role::Alarm));
    if !doors.is_empty() && !alarms.is_empty() && ok("device", &doors, &alarms) {
        out.push(Candidate {
            kind: "device".into(),
            title: "Trigger the alarm when a door opens while armed away".into(),
            why: format!("You have an alarm panel ({}) and door contacts ({}) that are not linked by any automation.", topo.name(&alarms[0]), join_names(&doors.iter().map(|c| topo.name(c)).collect::<Vec<_>>())),
            confidence: 0.6,
            automation: json!({ "mode": "single", "triggers": [{ "platform": "state", "entity_id": doors, "to": "on" }], "conditions": [{ "condition": "state", "entity_id": alarms[0], "state": "armed_away" }], "actions": [{ "service": "alarm_control_panel.alarm_trigger", "target": { "entity_id": alarms[0] } }] }),
            blueprint: None,
            triggers: doors.clone(),
            actions: vec![alarms[0].clone()],
            expect: vec![],
            evidence: json!({}),
            merge: None,
        });
    }
    // Appliance done (washing machine / dryer / dishwasher power plugs).
    for p in all(Role::Power) {
        let n = topo.name(&p).to_lowercase();
        let appliance = ["wash", "dryer", "dishwasher", "laundry"].iter().any(|w| n.contains(w) || p.contains(w));
        if appliance && ok("device", std::slice::from_ref(&p), &[]) {
            let name = topo.name(&p);
            out.push(Candidate {
                kind: "device".into(),
                title: format!("Notify when {} is done", name.trim_end_matches(" Power").trim_end_matches(" power")),
                why: format!("{name} measures power; when it drops below 5 W for 3 minutes after running, the cycle has finished."),
                confidence: 0.7,
                automation: json!({ "mode": "single", "triggers": [{ "platform": "numeric_state", "entity_id": p, "below": 5, "for": "00:03:00" }], "actions": [{ "notify": format!("{} has finished.", name.trim_end_matches(" Power")), "title": "Appliance done" }] }),
                blueprint: None,
                triggers: vec![p.clone()],
                actions: vec![],
                expect: vec![],
                evidence: json!({}),
                merge: None,
            });
        }
    }
    // Battery report.
    let batteries = all(Role::Battery);
    if batteries.len() >= 2 && ok("device", &batteries, &["notify.notify".to_owned()]) && !cfg.existing.iter().any(|a| a.contains("low_battery_notify")) {
        out.push(Candidate {
            kind: "device".into(),
            title: "Daily low-battery report".into(),
            why: format!("{} devices run on batteries; a daily check lists any at or below 20% so nothing dies silently.", batteries.len()),
            confidence: 0.55,
            automation: json!({ "use_blueprint": { "path": "alfred/low_battery_notify.yaml", "input": {} } }),
            blueprint: Some("alfred/low_battery_notify.yaml".into()),
            triggers: batteries.clone(),
            actions: vec!["notify.notify".into()],
            expect: vec![],
            evidence: json!({ "batteries": batteries }),
            merge: None,
        });
    }
    // Standby loads with a switchable plug on the same device.
    for (id, b) in &trained.baselines {
        let Some(info) = topo.info(id) else { continue };
        let (Some(w), true) = (b.night_min_w, b.nights >= 5) else { continue };
        if info.role != Role::Power || w < 8.0 {
            continue;
        }
        let sw = topo.ents.values().find(|e| e.role == Role::Switch && e.device.is_some() && e.device == info.device);
        let Some(sw) = sw else { continue };
        let t = vec!["sensor.learned_house_state".to_owned()];
        if !ok("energy", &t, std::slice::from_ref(&sw.entity_id)) {
            continue;
        }
        let kwh = w * 7.0 * 365.0 / 1000.0;
        out.push(Candidate {
            kind: "energy".into(),
            title: format!("Switch off {} at night", sw.name),
            why: format!("{} still draws {w:.0} W between 02:00 and 05:00 (median of {} nights). Switching {} off overnight while the house sleeps or is empty saves about {kwh:.0} kWh a year.", info.name, b.nights, sw.name),
            confidence: 0.6,
            automation: json!({ "mode": "single", "triggers": [{ "platform": "time", "at": "01:00:00" }], "conditions": [{ "condition": "state", "entity_id": "sensor.learned_house_state", "state": ["sleeping", "away"] }], "actions": [{ "service": "switch.turn_off", "target": { "entity_id": [sw.entity_id.clone()] } }] }),
            blueprint: None,
            triggers: t,
            actions: vec![sw.entity_id.clone()],
            expect: vec![(sw.entity_id.clone(), "off".into())],
            evidence: json!({ "night_min_w": w, "nights": b.nights, "kwh_per_year": kwh.round() }),
            merge: None,
        });
    }
    out
}

/// Merge fresh candidates into the store.
pub fn refresh_store(store: &mut Vec<Suggestion>, cands: Vec<Candidate>, now: DateTime<Utc>) {
    let mut fresh: BTreeSet<String> = BTreeSet::new();
    for c in cands {
        let id = c.id();
        fresh.insert(id.clone());
        let mut automation = c.automation.clone();
        if automation.get("alias").is_none() {
            automation["alias"] = json!(c.title);
        }
        automation["description"] = json!(format!("Suggested by Alfred: {}", c.why));
        match store.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                if s.state == "new" || s.state == "snoozed" {
                    s.why = c.why;
                    s.confidence = c.confidence;
                    s.automation = automation;
                    s.evidence = c.evidence;
                    s.title = c.title;
                    s.updated = now;
                }
            }
            None => store.push(Suggestion {
                id,
                kind: c.kind,
                title: c.title,
                why: c.why,
                confidence: c.confidence,
                automation,
                blueprint: c.blueprint,
                state: "new".into(),
                snoozed_until: None,
                created: now,
                updated: now,
                trigger_entities: c.triggers,
                action_entities: c.actions,
                expect: c.expect,
                evidence: c.evidence,
                automation_id: None,
                runs: 0,
                overrides: 0,
                attention: None,
            }),
        }
    }
    // Patterns that faded away are dropped (unless the user acted on them).
    store.retain(|s| s.state != "new" || fresh.contains(&s.id));
    for s in store.iter_mut() {
        if s.state == "snoozed" && s.snoozed_until.is_some_and(|u| u <= now) {
            s.state = "new".into();
            s.snoozed_until = None;
        }
    }
    store.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept = 0;
    store.retain(|s| {
        kept += 1;
        s.state != "new" || kept <= 50
    });
}
