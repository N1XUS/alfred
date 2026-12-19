//! Every sentence the built-in recogniser may return, from the sentence templates of the language
//! (`intents/{en,uk}.rs`) and the names in the home. A transcript counts only when it is exactly
//! one of them, so unknown speech gives nothing instead of the nearest command.
//!
//! The speech model has a fixed dictionary. Names with a word it lacks are left out and reported
//! ([`Unheard`]), so the UI can suggest an alias.

use super::grammar::MAX_NAMES;
use crate::core::{Hub, State};
use crate::intents::lang::{Case, Lang};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

/// Most sentences accepted (8 bytes each).
const MAX_SENTENCES: usize = 60_000;
/// Names listed as "voice cannot hear" in the UI.
const MAX_UNHEARD: usize = 100;

/// A device, scene or room none of whose names the speech model knows.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Unheard {
    /// `entity` or `area`.
    pub kind: &'static str,
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default)]
pub struct Spoken {
    /// Hashes of the accepted sentences.
    accept: HashSet<u64>,
    pub count: usize,
    /// Sentences for the recogniser: enough of them to contain every pair of neighbouring words.
    pub phrases: Vec<String>,
    pub unheard: Vec<Unheard>,
    pub examples: Vec<String>,
}

fn key(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl Spoken {
    pub fn accepts(&self, text: &str) -> bool {
        self.accept.contains(&key(text))
    }
}

/// A name as it is spoken: lowercase words, numbers spelled out. `None`: cannot be said.
fn spoken_name(l: &Lang, name: &str) -> Option<String> {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '’' | 'ʼ' | '`' => '\'',
            c if c.is_alphanumeric() || c == '\'' => c,
            _ => ' ',
        })
        .collect();
    let words: Vec<String> = s
        .split_whitespace()
        .map(|w| w.trim_matches('\''))
        .filter(|w| !w.is_empty())
        .map(|w| if w.bytes().any(|b| b.is_ascii_digit()) { w.parse::<u32>().ok().filter(|n| *n <= 100).map(l.spell) } else { Some(w.to_owned()) })
        .collect::<Option<_>>()?;
    let s = words.join(" ");
    (!s.is_empty() && s.chars().count() <= 60).then_some(s)
}

struct Item {
    kind: &'static str,
    id: String,
    label: String,
    /// Template lists it belongs to.
    lists: Vec<&'static str>,
    names: Vec<String>,
    area: Option<String>,
}

fn items(hub: &Arc<Hub>, l: &Lang) -> Vec<Item> {
    let mut out = vec![];
    for s in hub.states.all() {
        let lists = lists_of(&s);
        if lists.is_empty() {
            continue;
        }
        let names: BTreeSet<String> = super::grammar::raw_names(hub, &s).iter().filter_map(|n| spoken_name(l, n)).collect();
        if super::grammar::raw_names(hub, &s).is_empty() {
            continue;
        }
        let area = hub.registry.entity_area(&s.entity_id).and_then(|a| hub.registry.area(&a)).and_then(|a| spoken_name(l, &a.name));
        out.push(Item { kind: "entity", id: s.entity_id.clone(), label: s.name(), lists, names: names.into_iter().collect(), area });
    }
    for a in hub.registry.areas() {
        out.push(Item {
            kind: "area",
            id: a.id.clone(),
            label: a.name.clone(),
            lists: vec!["area"],
            names: spoken_name(l, &a.name).into_iter().collect(),
            area: None,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn lists_of(s: &State) -> Vec<&'static str> {
    let opening = || matches!(s.attributes.get("device_class").and_then(Value::as_str), Some("door" | "window" | "opening" | "garage_door"));
    match s.domain() {
        "light" => vec!["onoff", "light", "any"],
        "climate" => vec!["onoff", "climate", "any"],
        "water_heater" => vec!["climate"],
        "cover" | "valve" => vec!["cover", "any"],
        "lock" => vec!["lock", "any"],
        "scene" | "script" => vec!["scene"],
        "binary_sensor" if opening() => vec!["sensor", "opening", "any"],
        "sensor" | "binary_sensor" => vec!["sensor", "any"],
        d if super::grammar::ONOFF.contains(&d) => vec!["onoff", "any"],
        _ => vec![],
    }
}

/// Template variants: alternatives and optional words resolved, `{list}` left in place.
fn variants(tpl: &str) -> Vec<String> {
    let Some(i) = tpl.find(['(', '[']) else { return vec![tpl.split_whitespace().collect::<Vec<_>>().join(" ")] };
    let close = if tpl.as_bytes()[i] == b'(' { ')' } else { ']' };
    let Some(j) = tpl[i..].find(close).map(|j| i + j) else { return vec![] };
    let mut alts: Vec<&str> = tpl[i + 1..j].split('|').collect();
    if close == ']' {
        alts.insert(0, "");
    }
    alts.iter().flat_map(|a| variants(&format!("{}{a}{}", &tpl[..i], &tpl[j + 1..]))).collect()
}

/// `{name}` / `{name@case}` placeholders of a template.
fn placeholders(tpl: &str) -> Vec<&str> {
    tpl.split('{').skip(1).filter_map(|p| p.split('}').next()).collect()
}

fn values(l: &Lang, items: &[Item], list: &str) -> Vec<String> {
    let (name, case) = match list.split_once('@') {
        Some((n, "object")) => (n, Case::Object),
        Some((n, "place")) => (n, Case::Place),
        _ => (list, Case::Plain),
    };
    match name {
        "percent" => return (0..=100).step_by(5).map(l.spell).collect(),
        "temperature" => return (5..=35).map(l.spell).collect(),
        "degrees" => return (5..=35).map(l.spell_degrees).collect(),
        "onoff_in_area" => {
            let of = |i: &Item| i.area.iter().flat_map(|a| i.names.iter().flat_map(|n| (l.in_area)(n, a)).collect::<Vec<_>>()).collect::<Vec<_>>();
            return items.iter().filter(|i| i.lists.contains(&"onoff")).flat_map(of).collect();
        }
        _ => {}
    }
    let names: BTreeSet<&String> = items.iter().filter(|i| i.lists.contains(&name)).flat_map(|i| &i.names).collect();
    names.into_iter().take(MAX_NAMES).flat_map(|n| (l.forms)(n, case)).collect()
}

/// Words the sentences could need, to ask the speech model which of them it knows.
pub fn words(hub: &Arc<Hub>, l: &Lang) -> BTreeSet<String> {
    let items = items(hub, l);
    let mut out = BTreeSet::new();
    let mut add = |s: &str| out.extend(s.split(' ').filter(|w| !w.is_empty()).map(str::to_owned));
    for t in l.templates {
        for v in variants(t.text) {
            v.split(' ').filter(|w| !w.starts_with('{')).for_each(&mut add);
        }
        for p in placeholders(t.text) {
            values(l, &items, p).iter().for_each(|v| add(v));
        }
    }
    l.decoys.iter().for_each(|w| add(w));
    // Every form of every name, also of those no template uses: the check for names that cannot be heard.
    for n in items.iter().flat_map(|i| &i.names) {
        add(n);
    }
    out
}

/// Words of the templates alone (numbers included), for the recorded dictionary check.
#[cfg(test)]
pub fn template_words(l: &Lang) -> BTreeSet<String> {
    let fixed = l.templates.iter().flat_map(|t| variants(t.text)).flat_map(|v| v.split(' ').map(str::to_owned).collect::<Vec<_>>());
    let numbers =
        ["percent", "temperature", "degrees"].iter().flat_map(|n| values(l, &[], n)).flat_map(|v| v.split(' ').map(str::to_owned).collect::<Vec<_>>());
    fixed.filter(|w| !w.starts_with('{')).chain(numbers).chain(l.decoys.iter().map(|w| (*w).to_owned())).collect()
}

/// Build the sentences; `known` tells whether the speech model has a word.
pub fn build(hub: &Arc<Hub>, l: &Lang, known: &dyn Fn(&str) -> bool) -> Spoken {
    let items = items(hub, l);
    let can_say = |s: &str| s.split(' ').all(known);
    let mut out = Spoken::default();
    let mut lists: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for p in l.templates.iter().flat_map(|t| placeholders(t.text)) {
        lists.entry(p).or_insert_with(|| {
            let mut seen = HashSet::new();
            values(l, &items, p).into_iter().filter(|v| can_say(v) && seen.insert(v.clone())).collect()
        });
    }
    // Word pairs already in `phrases` (hashes).
    let mut pairs: HashSet<(u64, u64)> = HashSet::new();
    let mut add = |s: &str| {
        if out.accept.len() >= MAX_SENTENCES || !out.accept.insert(key(s)) {
            return;
        }
        let mut prev = 0;
        let mut new = false;
        for w in s.split(' ').map(key).chain([1]) {
            new |= pairs.insert((prev, w));
            prev = w;
        }
        if new {
            out.phrases.push(s.to_owned());
        }
    };
    for v in l.templates.iter().flat_map(|t| variants(t.text)) {
        if v.split(' ').any(|w| !w.starts_with('{') && !known(w)) {
            continue;
        }
        fill(&v, &lists, &mut add);
    }
    out.count = out.accept.len();
    out.unheard = items
        .iter()
        // Read-only sensors are too many, and rarely asked for by name.
        .filter(|i| !matches!(i.lists.first(), Some(&"sensor")))
        .filter(|i| !i.names.iter().any(|n| can_say(n) || (l.forms)(n, Case::Object).iter().any(|f| can_say(f))))
        .take(MAX_UNHEARD)
        .map(|i| Unheard { kind: i.kind, id: i.id.clone(), name: i.label.clone() })
        .collect();
    out.examples = examples(&items, l, &can_say, 6);
    out
}

fn fill(tpl: &str, lists: &BTreeMap<&str, Vec<String>>, add: &mut dyn FnMut(&str)) {
    let Some(i) = tpl.find('{') else { return add(tpl) };
    let Some(j) = tpl[i..].find('}').map(|j| i + j) else { return };
    for v in lists.get(&tpl[i + 1..j]).into_iter().flatten() {
        fill(&format!("{}{v}{}", &tpl[..i], &tpl[j + 1..]), lists, add);
    }
}

/// Commands to try, from the user's own devices; the kinds take turns.
fn examples(items: &[Item], l: &Lang, can_say: &dyn Fn(&str) -> bool, max: usize) -> Vec<String> {
    let mut kinds: Vec<Vec<String>> = vec![];
    for (list, case, tpls) in l.examples {
        let names = items.iter().filter(|i| i.lists.contains(list)).flat_map(|i| &i.names);
        let names: Vec<String> = names.filter_map(|n| (l.forms)(n, *case).into_iter().find(|f| can_say(f))).take(3).collect();
        for t in *tpls {
            kinds.push(names.iter().map(|n| t.replace("{n}", n)).collect());
        }
    }
    kinds.push(vec![l.example_lights_on.to_owned()]);
    let mut out: Vec<String> = vec![];
    for i in 0..3 {
        out.extend(kinds.iter().filter_map(|k| k.get(i).cloned()));
    }
    let mut seen = HashSet::new();
    out.retain(|s| seen.insert(s.clone()));
    out.truncate(max);
    out
}

/// [`Spoken::examples`] without a speech model (benchmark corpus).
pub fn example_commands(hub: &Arc<Hub>, l: &Lang, max: usize) -> Vec<String> {
    examples(&items(hub, l), l, &|_| true, max)
}

/// Hassil sentence templates and the approximate sentence count for the Wyoming file.
pub fn hassil(l: &Lang, list_len: &dyn Fn(&str) -> usize) -> Vec<(&'static str, usize)> {
    l.templates
        .iter()
        .filter(|t| !t.built_in_only)
        .map(|t| (t.text, variants(t.text).len() * placeholders(t.text).iter().map(|p| list_len(p)).product::<usize>()))
        .filter(|(_, n)| *n > 0)
        .collect()
}
