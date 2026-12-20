//! References to a device id (not to its entities) in automations, scripts and dashboards:
//! device triggers / conditions / actions, `target.device_id`, blueprint inputs, templates.

use crate::automation::{Automation, Engine, Script};
use crate::core::Hub;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Parts of a definition that can name a device (texts like the alias are left alone).
const AUTOMATION: &[&str] = &["triggers", "conditions", "actions", "variables", "trigger_variables", "use_blueprint"];
const SCRIPT: &[&str] = &["sequence", "fields", "use_blueprint"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Automation,
    Script,
    Dashboard,
}

/// Something that names the old device, with the touched parts as they were.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ref {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub before: Map<String, Value>,
}

/// One direction of a rewrite. A step that also names an entity in `stay` (it remains on
/// `from`) keeps its device.
#[derive(Debug, Clone, Copy)]
pub struct Swap<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub stay: &'a [String],
}

impl Swap<'_> {
    fn text(&self, s: &str) -> Option<String> {
        if s == self.from {
            return Some(self.to.to_owned());
        }
        if !s.contains("{{") && !s.contains("{%") {
            return None;
        }
        let mut out = s.to_owned();
        for q in ['\'', '"'] {
            out = out.replace(&format!("{q}{}{q}", self.from), &format!("{q}{}{q}", self.to));
        }
        (out != s).then_some(out)
    }

    /// Rewrite in place; true when something changed.
    pub fn apply(&self, v: &mut Value) -> bool {
        match v {
            Value::String(s) => match self.text(s) {
                Some(n) => {
                    *s = n;
                    true
                }
                None => false,
            },
            // Every element: `any` would stop at the first change.
            Value::Array(a) => {
                let mut changed = false;
                for x in a {
                    changed |= self.apply(x);
                }
                changed
            }
            Value::Object(o) => {
                let stays = o.get("entity_id").map(crate::core::value_to_list).is_some_and(|l| l.iter().any(|e| self.stay.contains(e)));
                let mut changed = false;
                for (k, x) in o.iter_mut() {
                    if !(stays && k == "device_id") {
                        changed |= self.apply(x);
                    }
                }
                changed
            }
            _ => false,
        }
    }

    fn applied(&self, v: &Value) -> Value {
        let mut v = v.clone();
        self.apply(&mut v);
        v
    }
}

fn touched(doc: &Value, keys: impl Iterator<Item = String>, swap: Swap) -> Map<String, Value> {
    keys.filter_map(|k| {
        let v = doc.get(&k)?;
        (swap.applied(v) != *v).then(|| (k, v.clone()))
    })
    .collect()
}

/// Everything `swap` would change.
pub fn collect(hub: &Hub, engine: &Engine, swap: Swap) -> Result<Vec<Ref>> {
    let mut out = vec![];
    let mut add = |kind: Kind, id: &str, name: &str, before: Map<String, Value>| {
        if !before.is_empty() {
            out.push(Ref { kind, id: id.to_owned(), name: if name.is_empty() { id } else { name }.to_owned(), before });
        }
    };
    let (autos, scripts) = engine.stored();
    for a in &autos {
        add(Kind::Automation, &a.id, &a.alias, touched(&json!(a), AUTOMATION.iter().map(|k| (*k).to_owned()), swap));
    }
    for s in &scripts {
        add(Kind::Script, &s.id, &s.alias, touched(&json!(s), SCRIPT.iter().map(|k| (*k).to_owned()), swap));
    }
    for (key, d) in hub.storage.scan::<Value>("dashboards/")? {
        let id = key.trim_start_matches("dashboards/");
        let keys: Vec<String> = d.as_object().map(|o| o.keys().filter(|k| !matches!(k.as_str(), "id" | "title")).cloned().collect()).unwrap_or_default();
        add(Kind::Dashboard, id, d.get("title").and_then(Value::as_str).unwrap_or_default(), touched(&d, keys.into_iter(), swap));
    }
    Ok(out)
}

/// The part after rewriting; repeating it changes nothing.
/// Back (`undo`): parts nobody edited since get exactly their old content, edited ones the
/// same rewrite in the other direction.
fn rewritten(cur: &Value, before: &Value, there: Swap, back: Option<Swap>) -> Value {
    match back {
        None => there.applied(cur),
        Some(_) if cur == before || *cur == there.applied(before) => before.clone(),
        Some(b) => b.applied(cur),
    }
}

/// Rewrite the collected references (`back`: undo). Returns those that could not be saved.
pub fn rewrite(hub: &Hub, engine: &Arc<Engine>, refs: &[Ref], there: Swap, back: Option<Swap>) -> Vec<String> {
    let (autos, scripts) = engine.stored();
    let mut failed = vec![];
    for r in refs {
        let edit = |doc: &mut Value| {
            let mut changed = false;
            for (k, before) in &r.before {
                if let Some(cur) = doc.get_mut(k) {
                    let next = rewritten(cur, before, there, back);
                    changed |= next != *cur;
                    *cur = next;
                }
            }
            changed
        };
        // Deleted since: nothing to rewrite.
        let done = match r.kind {
            Kind::Automation => autos.iter().find(|a| a.id == r.id).map_or(Ok(()), |a| {
                let mut d = json!(a);
                if edit(&mut d) {
                    engine.save(serde_json::from_value::<Automation>(d)?)?;
                }
                Ok(())
            }),
            Kind::Script => scripts.iter().find(|s| s.id == r.id).map_or(Ok(()), |s| {
                let mut d = json!(s);
                if edit(&mut d) {
                    engine.save_script(serde_json::from_value::<Script>(d)?)?;
                }
                Ok(())
            }),
            Kind::Dashboard => (|| {
                let key = format!("dashboards/{}", r.id);
                let Some(mut d) = hub.storage.get::<Value>(&key)? else { return Ok(()) };
                if edit(&mut d) {
                    hub.storage.set(&key, &d)?;
                }
                Ok::<_, anyhow::Error>(())
            })(),
        };
        if let Err(e) = done.map_err(|e: anyhow::Error| anyhow!("{}: {e:#}", r.name)) {
            tracing::warn!("device reference not updated in {e:#}");
            failed.push(format!("{e:#}"));
        }
    }
    failed
}
