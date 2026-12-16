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
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Languages with sentence templates.
pub const LANGUAGES: &[&str] = &["en"];
/// Cap per name list (keeps the expanded sentence set small enough for a Pi).
const MAX_NAMES: usize = 400;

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

const ONOFF: &[&str] = &["light", "switch", "fan", "input_boolean", "media_player", "climate", "siren", "humidifier"];

fn clean(name: &str) -> Option<String> {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    // Digits ("load 15m") are not in the recogniser's vocabulary.
    (!s.is_empty() && s.len() <= 60 && !s.chars().any(|c| c.is_ascii_digit())).then_some(s)
}

fn names(hub: &Arc<Hub>, s: &State) -> Vec<String> {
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
    n.iter().filter_map(|x| clean(x)).collect()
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
    let mut sentences: Vec<Value> = vec![];
    let mut lists = Map::new();
    let mut count = 0usize;
    if !LANGUAGES.iter().any(|l| super::lang_match(l, language)) {
        return (json!({ "language": language, "sentences": [], "lists": {} }), 0);
    }
    let mut add = |tpl: &str, n: usize| {
        if n > 0 {
            sentences.push(json!(tpl));
            count += n;
        }
    };
    let (on, li, cl, co, lo, sc, se, ar) =
        (v.onoff.len(), v.lights.len(), v.climate.len(), v.covers.len(), v.locks.len(), v.scenes.len(), v.sensors.len(), v.areas.len());
    // These mirror the RE_* patterns in intents.rs (see the test below).
    add("(turn|switch) (on|off) [the] {onoff}", on * 8);
    add("turn [the] {onoff} (on|off)", on * 4);
    add("toggle [the] {onoff}", on * 2);
    add("(turn|switch) (on|off) [all] [the] lights in [the] {area}", ar * 16);
    add("(turn|switch) (on|off) [the] {area} lights", ar * 8);
    add("(turn|switch) (on|off) [all] [the] lights", 8);
    add("set [the] {light} [brightness] to {percent} percent", li * 22);
    add("set [the] {climate} to {temperature} degrees", cl * 42);
    add("(open|close) [the] {cover}", co * 4);
    add("(lock|unlock) [the] {lock}", lo * 4);
    add("(activate|run) [the] {scene}", sc * 4);
    add("what is the temperature in [the] {area}", ar * 2);
    add("(which|what) lights are on", 2);
    add("is [the] {any} (on|off|open|closed)", (on + co + lo + se) * 8);
    add("what is [the] {sensor}", se * 2);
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
    // hassil rejects references to empty lists: drop them with their sentences.
    let empty: Vec<String> =
        lists.iter().filter(|(_, l)| l.get("values").and_then(Value::as_array).is_some_and(|a| a.is_empty())).map(|(k, _)| k.clone()).collect();
    sentences.retain(|s| !empty.iter().any(|e| s.as_str().unwrap_or("").contains(&format!("{{{e}}}"))));
    for e in &empty {
        lists.remove(e);
    }
    (json!({ "language": language, "sentences": sentences, "lists": lists }), count)
}

/// Concrete example commands from the user's own entities (corpus generator, tests).
pub fn examples(hub: &Arc<Hub>, max: usize) -> Vec<String> {
    let v = vocab(hub);
    let first = |s: &BTreeSet<String>, n: usize| s.iter().take(n).cloned().collect::<Vec<_>>();
    let mut out: Vec<String> = vec![];
    for n in first(&v.onoff, 6) {
        out.push(format!("turn on the {n}"));
        out.push(format!("turn off the {n}"));
    }
    for n in first(&v.lights, 3) {
        out.push(format!("set the {n} to 50 percent"));
    }
    for n in first(&v.climate, 2) {
        out.push(format!("set the {n} to 21 degrees"));
    }
    for n in first(&v.covers, 3) {
        out.push(format!("open the {n}"));
        out.push(format!("close the {n}"));
    }
    for n in first(&v.scenes, 3) {
        out.push(format!("activate {n}"));
    }
    for n in first(&v.areas, 3) {
        out.push(format!("what is the temperature in the {n}"));
        out.push(format!("turn off the lights in the {n}"));
    }
    out.push("which lights are on".into());
    // Interleave kinds so a small `max` still covers several intents.
    let mut by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for s in out {
        let k = crate::intents::classify(&s).map(|c| c.0).unwrap_or_default();
        by_kind.entry(k).or_default().push(s);
    }
    let mut mixed = vec![];
    let mut i = 0;
    while mixed.len() < max && by_kind.values().any(|v| v.len() > i) {
        for v in by_kind.values() {
            if let Some(s) = v.get(i) {
                if mixed.len() < max {
                    mixed.push(s.clone());
                }
            }
        }
        i += 1;
    }
    mixed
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
                }
            }
        }
    });
}
