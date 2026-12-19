//! Closed-vocabulary sentence file for wyoming-vosk (`--sentences-dir`,
//! `--limit-sentences`). Generated from entity names + aliases, areas and the
//! offline intent patterns in `intents.rs`, so every sentence vosk can return
//! is one the intent engine understands (no LLM needed).
//!
//! Written as `<dir>/<lang>.yaml` (JSON syntax, which is valid YAML and avoids
//! YAML 1.1 on/off coercion). wyoming-vosk reloads the file by itself when its
//! mtime/size change, so updating it is enough. Regenerated (debounced) when
//! entities, names or areas change; only rewritten when the content differs.

use crate::core::{Hub, State, EVENT_STATE_CHANGED};
use anyhow::Result;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Languages of the wyoming-vosk sentence file (the built-in engine uses [`super::spoken`]).
pub const LANGUAGES: &[&str] = &["en"];
/// Cap per name list (keeps the expanded sentence set small enough for a Pi).
pub(super) const MAX_NAMES: usize = 400;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct GrammarStatus {
    pub language: String,
    pub path: String,
    /// Approximate number of expanded sentences.
    pub sentences: usize,
    pub updated_at: Option<DateTime<Utc>>,
    pub preview: String,
}

pub struct Grammar {
    dir: PathBuf,
    status: Mutex<GrammarStatus>,
}

pub(super) const ONOFF: &[&str] = &["light", "switch", "fan", "input_boolean", "media_player", "climate", "siren", "humidifier"];

fn clean(name: &str) -> Option<String> {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    // Digits ("load 15m") are not in the recogniser's vocabulary.
    (!s.is_empty() && s.len() <= 60 && !s.chars().any(|c| c.is_ascii_digit())).then_some(s)
}

fn names(hub: &Arc<Hub>, s: &State) -> Vec<String> {
    raw_names(hub, s).iter().filter_map(|x| clean(x)).collect()
}

/// Everything a visible entity is called (empty: hidden or disabled).
pub(super) fn raw_names(hub: &Arc<Hub>, s: &State) -> Vec<String> {
    let mut n = vec![s.name()];
    if let Some(e) = hub.registry.entity(&s.entity_id) {
        if e.hidden || e.disabled {
            return vec![];
        }
        n.extend(e.name.clone());
        n.extend(e.aliases.iter().cloned());
    }
    if let Some(a) = s.attributes.get("aliases").and_then(Value::as_array) {
        n.extend(a.iter().filter_map(|x| x.as_str().map(str::to_owned)));
    }
    n
}

/// Name lists by role.
#[derive(Debug, Default)]
pub struct Vocab {
    pub onoff: BTreeSet<String>,
    pub lights: BTreeSet<String>,
    pub climate: BTreeSet<String>,
    pub covers: BTreeSet<String>,
    pub locks: BTreeSet<String>,
    pub scenes: BTreeSet<String>,
    pub sensors: BTreeSet<String>,
    pub areas: BTreeSet<String>,
}

pub fn vocab(hub: &Arc<Hub>) -> Vocab {
    let mut v = Vocab::default();
    for s in hub.states.all() {
        let d = s.domain().to_owned();
        let ns = names(hub, &s);
        match d.as_str() {
            "cover" | "valve" => v.covers.extend(ns.iter().cloned()),
            "lock" => v.locks.extend(ns.iter().cloned()),
            "scene" | "script" => v.scenes.extend(ns.iter().cloned()),
            "sensor" | "binary_sensor" => v.sensors.extend(ns.iter().cloned()),
            x if ONOFF.contains(&x) => v.onoff.extend(ns.iter().cloned()),
            _ => {}
        }
        if d == "light" {
            v.lights.extend(ns.iter().cloned());
        }
        if matches!(d.as_str(), "climate" | "water_heater") {
            v.climate.extend(ns.iter().cloned());
        }
    }
    for a in hub.registry.areas() {
        v.areas.extend(clean(&a.name));
    }
    for set in [&mut v.onoff, &mut v.lights, &mut v.climate, &mut v.covers, &mut v.locks, &mut v.scenes, &mut v.sensors, &mut v.areas] {
        while set.len() > MAX_NAMES {
            let last = set.iter().next_back().cloned();
            if let Some(l) = last {
                set.remove(&l);
            }
        }
    }
    v
}

fn list(values: &BTreeSet<String>) -> Value {
    json!({ "values": values.iter().collect::<Vec<_>>() })
}

/// (sentence templates, lists, approximate expanded count) for a language.
pub fn generate(hub: &Arc<Hub>, language: &str) -> (Value, usize) {
    let v = vocab(hub);
    let mut lists = Map::new();
    let Some(l) = crate::intents::lang::lang(language).filter(|l| LANGUAGES.contains(&l.code)) else {
        return (json!({ "language": language, "sentences": [], "lists": {} }), 0);
    };
    lists.insert("onoff".into(), list(&v.onoff));
    lists.insert("light".into(), list(&v.lights));
    lists.insert("climate".into(), list(&v.climate));
    lists.insert("cover".into(), list(&v.covers));
    lists.insert("lock".into(), list(&v.locks));
    lists.insert("scene".into(), list(&v.scenes));
    lists.insert("sensor".into(), list(&v.sensors));
    lists.insert("area".into(), list(&v.areas));
    let any: BTreeSet<String> = v.onoff.iter().chain(&v.covers).chain(&v.locks).chain(&v.sensors).cloned().collect();
    lists.insert("any".into(), list(&any));
    lists.insert("percent".into(), json!({ "range": { "from": 0, "to": 100, "step": 10 } }));
    lists.insert("temperature".into(), json!({ "range": { "from": 10, "to": 30, "step": 1 } }));
    // hassil rejects references to empty lists: those sentences count 0 and are left out.
    let len = |name: &str| match lists.get(name) {
        Some(x) => x["values"].as_array().map_or_else(
            || ((x["range"]["to"].as_i64().unwrap_or(0) - x["range"]["from"].as_i64().unwrap_or(0)) / x["range"]["step"].as_i64().unwrap_or(1) + 1) as usize,
            Vec::len,
        ),
        None => 0,
    };
    let used = super::spoken::hassil(l, &len);
    let count = used.iter().map(|(_, n)| n).sum();
    let sentences: Vec<&str> = used.into_iter().map(|(t, _)| t).collect();
    lists.retain(|_, x| x["values"].as_array().is_none_or(|a| !a.is_empty()));
    (json!({ "language": language, "sentences": sentences, "lists": lists }), count)
}

/// Concrete example commands from the user's own entities (corpus generator, tests).
pub fn examples(hub: &Arc<Hub>, language: &str, max: usize) -> Vec<String> {
    super::spoken::example_commands(hub, crate::intents::lang::lang(language).unwrap_or(&crate::intents::en::LANG), max)
}

impl Grammar {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, status: Mutex::new(GrammarStatus::default()) }
    }

    pub fn status(&self) -> GrammarStatus {
        self.status.lock().clone()
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// Generate and write `<dir>/<lang>.yaml` if it changed.
    pub fn write(&self, hub: &Arc<Hub>, language: &str) -> Result<GrammarStatus> {
        let lang = language.split(['-', '_']).next().unwrap_or("en").to_ascii_lowercase();
        let (doc, count) = generate(hub, &lang);
        let text = serde_json::to_string_pretty(&doc)? + "\n";
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{lang}.yaml"));
        let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str());
        if changed {
            let tmp = self.dir.join(format!(".{lang}.yaml.tmp"));
            std::fs::write(&tmp, &text)?;
            std::fs::rename(&tmp, &path)?;
            tracing::info!("voice: wrote {} ({count} sentences)", path.display());
        }
        let updated = std::fs::metadata(&path).and_then(|m| m.modified()).ok().map(DateTime::<Utc>::from);
        let st = GrammarStatus {
            language: lang,
            path: path.display().to_string(),
            sentences: count,
            updated_at: updated,
            preview: text.lines().take(60).collect::<Vec<_>>().join("\n"),
        };
        *self.status.lock() = st.clone();
        Ok(st)
    }
}

/// Languages to generate: those of the pipelines (with templates).
fn languages(hub: &Arc<Hub>) -> Vec<String> {
    let mut l: Vec<String> = super::Voice::get(hub)
        .pipelines()
        .into_iter()
        .map(|p| p.language.split(['-', '_']).next().unwrap_or("en").to_ascii_lowercase())
        .filter(|l| LANGUAGES.contains(&l.as_str()))
        .collect();
    if l.is_empty() {
        l.push("en".into());
    }
    l.sort();
    l.dedup();
    l
}

pub fn regenerate(hub: &Arc<Hub>) -> Result<GrammarStatus> {
    let v = super::Voice::get(hub);
    let mut last = Err(anyhow::anyhow!("no language"));
    for lang in languages(hub) {
        last = v.grammar.write(hub, &lang);
    }
    last
}

fn relevant(ev: &crate::core::Event) -> bool {
    match ev.event_type.as_str() {
        EVENT_STATE_CHANGED => ev.state_change().is_some_and(|c| match (&c.old_state, &c.new_state) {
            (Some(o), Some(n)) => {
                o.attributes.get("friendly_name") != n.attributes.get("friendly_name") || o.attributes.get("aliases") != n.attributes.get("aliases")
            }
            _ => true,
        }),
        t => t.contains("registry_updated") || t == "core_config_updated",
    }
}

/// Background regeneration: once after start, then 10 s after relevant changes.
pub fn spawn(hub: Arc<Hub>) {
    let mut rx = hub.bus.subscribe();
    let weak = Arc::downgrade(&hub);
    drop(hub);
    tokio::spawn(async move {
        let mut due = Some(tokio::time::Instant::now() + Duration::from_secs(5));
        let mut periodic = tokio::time::interval(Duration::from_secs(600));
        loop {
            let sleep = async {
                match due {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                ev = crate::core::bus::recv(&mut rx) => {
                    let Some(ev) = ev else { return };
                    if relevant(&ev) && due.is_none() {
                        due = Some(tokio::time::Instant::now() + Duration::from_secs(10));
                    }
                }
                _ = periodic.tick() => { if due.is_none() { due = Some(tokio::time::Instant::now()); } }
                _ = sleep => {
                    due = None;
                    let Some(h) = weak.upgrade() else { return };
                    if let Err(e) = regenerate(&h) {
                        tracing::warn!("voice: sentence file: {e:#}");
                    }
                    let engine = super::Voice::get(&h).engine.clone();
                    drop(h);
                    engine.refresh().await;
                }
            }
        }
    });
}
