//! Which entity of the new device stands in for which entity of the old one.
//!
//! Only entities of the same kind (domain, device class, unit) can pair up. One of each: a
//! pair. Several: the closest unique id / name wins, but only when it is the clear best from
//! both sides; anything else is reported as ambiguous, never guessed.

use crate::core::registry::{Device, EntityEntry};
use crate::core::{split_entity_id, Hub};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Nothing of the same kind on the other device.
    NoMatch,
    /// Registered without a unique id: its hardware cannot be told apart from its entity id.
    NoUniqueId,
    /// Several fit and none clearly better.
    Ambiguous,
}

#[derive(Debug, Clone, Serialize)]
pub struct Unmatched {
    pub entity_id: String,
    pub name: String,
    pub reason: Reason,
    /// What it could have been (ambiguous only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Matches {
    /// (old entity, new entity)
    pub pairs: Vec<(EntityEntry, EntityEntry)>,
    pub old: Vec<Unmatched>,
    pub new: Vec<Unmatched>,
}

/// Domain, device class, unit; for an entity with neither class nor unit also its
/// category, so a child-lock switch is not taken for the plug's relay.
type Kind = (String, String, String, String);

struct Item {
    entry: EntityEntry,
    name: String,
    domain: String,
    /// `None`: the entity has no state (disabled), so its class and unit are unknown.
    kind: Option<Kind>,
    /// What is left of the unique id / name without the device's own part ("temperature", "left").
    uid: BTreeSet<String>,
    words: BTreeSet<String>,
}

fn tokens(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_lowercase).collect()
}

fn items(hub: &Hub, dev: &Device, entries: &[EntityEntry]) -> Vec<Item> {
    let own: BTreeSet<String> = tokens(&dev.id).into_iter().chain(dev.identifiers.iter().flat_map(|i| tokens(i))).collect();
    let dev_name = tokens(&dev.name);
    let mut out: Vec<Item> = entries
        .iter()
        .map(|e| {
            let st = hub.states.get(&e.entity_id);
            let domain = split_entity_id(&e.entity_id).map(|(d, _)| d.to_owned()).unwrap_or_default();
            let attr = |k: &str| st.as_ref().and_then(|s| s.attributes.get(k)).and_then(Value::as_str).unwrap_or_default().to_owned();
            let kind = st.is_some().then(|| {
                let (class, unit) = (attr("device_class"), attr("unit_of_measurement"));
                let category = if class.is_empty() && unit.is_empty() { attr("entity_category") } else { String::new() };
                (domain.clone(), class, unit, category)
            });
            let name = e.name.clone().or_else(|| st.as_ref().map(|s| s.name())).unwrap_or_else(|| e.entity_id.clone());
            Item {
                uid: e.unique_id.as_deref().map(tokens).unwrap_or_default().difference(&own).cloned().collect(),
                words: tokens(&name).difference(&dev_name).cloned().collect(),
                entry: e.clone(),
                name,
                domain,
                kind,
            }
        })
        .collect();
    // Parts every unique id of the device shares (entry id, "zigbee2mqtt") tell nothing.
    if out.len() > 1 {
        let shared = out.iter().skip(1).fold(out[0].uid.clone(), |a, i| a.intersection(&i.uid).cloned().collect());
        for i in &mut out {
            i.uid.retain(|t| !shared.contains(t));
        }
    }
    out
}

/// Overlap of two token sets, 0–1; two empty ones are alike (both "the" entity of the device).
fn overlap(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

fn score(a: &Item, b: &Item) -> f64 {
    overlap(&a.uid, &b.uid) + overlap(&a.words, &b.words)
}

/// The pair that is strictly the best for both of its sides, if any.
fn clear_best(old: &[Item], new: &[Item], o: &[usize], n: &[usize]) -> Option<(usize, usize)> {
    let rival = |x: f64, y: f64| y >= x - 1e-9;
    o.iter().flat_map(|i| n.iter().map(move |j| (*i, *j))).find(|(i, j)| {
        let s = score(&old[*i], &new[*j]);
        s > 0.0 && !n.iter().any(|k| k != j && rival(s, score(&old[*i], &new[*k]))) && !o.iter().any(|k| k != i && rival(s, score(&old[*k], &new[*j])))
    })
}

pub fn pair_up(hub: &Hub, old_dev: &Device, old: &[EntityEntry], new_dev: &Device, new: &[EntityEntry]) -> Matches {
    let mut out = Matches::default();
    let (old, new) = (items(hub, old_dev, old), items(hub, new_dev, new));
    let unmatched =
        |i: &Item, reason: Reason, candidates: Vec<String>| Unmatched { entity_id: i.entry.entity_id.clone(), name: i.name.clone(), reason, candidates };
    let mut groups: BTreeMap<&Kind, (Vec<usize>, Vec<usize>)> = BTreeMap::new();
    for (i, x) in old.iter().enumerate().filter(|(_, x)| x.entry.unique_id.is_some()) {
        if let Some(k) = &x.kind {
            groups.entry(k).or_default().0.push(i);
        }
    }
    for (i, x) in new.iter().enumerate().filter(|(_, x)| x.entry.unique_id.is_some()) {
        if let Some(k) = &x.kind {
            groups.entry(k).or_default().1.push(i);
        }
    }
    let mut pairs: Vec<(usize, usize)> = vec![];
    let mut ambiguous: Vec<(Vec<usize>, Vec<usize>)> = vec![];
    for (mut o, mut n) in groups.into_values() {
        if o.len() == 1 && n.len() == 1 {
            pairs.push((o[0], n[0]));
            continue;
        }
        while let Some((i, j)) = clear_best(&old, &new, &o, &n) {
            pairs.push((i, j));
            o.retain(|x| *x != i);
            n.retain(|x| *x != j);
        }
        if !o.is_empty() && !n.is_empty() {
            ambiguous.push((o, n));
        }
    }
    // Entities without a state (disabled): only an identical, telling unique-id part will do.
    let free = |pairs: &[(usize, usize)], i: usize, side: usize| !pairs.iter().any(|p| if side == 0 { p.0 == i } else { p.1 == i });
    let same = |a: &Item, b: &Item| {
        (a.kind.is_none() || b.kind.is_none())
            && a.domain == b.domain
            && !a.uid.is_empty()
            && a.uid == b.uid
            && a.entry.unique_id.is_some()
            && b.entry.unique_id.is_some()
    };
    for (i, x) in old.iter().enumerate() {
        if !free(&pairs, i, 0) {
            continue;
        }
        let fits: Vec<usize> = (0..new.len()).filter(|j| free(&pairs, *j, 1) && same(x, &new[*j])).collect();
        if let [j] = fits[..] {
            if old.iter().enumerate().filter(|(k, y)| free(&pairs, *k, 0) && same(y, &new[j])).count() == 1 {
                pairs.push((i, j));
            }
        }
    }
    pairs.sort_unstable();

    for (side, list, other, res) in [(0, &old, &new, &mut out.old), (1, &new, &old, &mut out.new)] {
        for (i, x) in list.iter().enumerate().filter(|(i, _)| free(&pairs, *i, side)) {
            let group = ambiguous.iter().map(|(o, n)| if side == 0 { (o, n) } else { (n, o) }).find(|(mine, _)| mine.contains(&i));
            res.push(match group {
                _ if x.entry.unique_id.is_none() => unmatched(x, Reason::NoUniqueId, vec![]),
                Some((_, theirs)) => unmatched(x, Reason::Ambiguous, theirs.iter().map(|j| other[*j].entry.entity_id.clone()).collect()),
                None => unmatched(x, Reason::NoMatch, vec![]),
            });
        }
    }
    out.pairs = pairs.into_iter().map(|(i, j)| (old[i].entry.clone(), new[j].entry.clone())).collect();
    out
}
