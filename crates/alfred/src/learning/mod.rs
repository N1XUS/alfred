//! On-hub learning engine: learned context (occupancy, house state, routines,
//! anomalies, adaptive thresholds) and automation suggestions.
//!
//! Lightweight by design (Raspberry Pi 2): cheap statistics, O(1) work per
//! state change, a bounded journal (≤ 300k events ≈ 4.8 MB) and a nightly
//! batch on a blocking thread that yields between chunks. Heavy reasoning is
//! left to the LLM, which reaches everything through `learning.*` services.
//! Nothing leaves the hub; see docs/learning.md.

pub mod context;
pub mod journal;
pub mod live;
pub mod suggest;
pub mod topology;
pub mod train;

#[cfg(test)]
mod sim;
#[cfg(test)]
mod tests;

use crate::automation::Engine;
use crate::core::bus::recv;
use crate::core::{slugify, Context, Event, Hub, ServiceCall, State, EVENT_AUTOMATION_TRIGGERED, EVENT_CALL_SERVICE, EVENT_STATE_CHANGED};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use context::Anomaly;
use journal::*;
use live::{Live, Output};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use suggest::{Feedback, Suggestion};
use topology::{Role, Topology};
use train::Trained;

const K_SETTINGS: &str = "learning/settings";
const K_MODEL: &str = "learning/model";
const K_SUGG: &str = "learning/suggestions";
const K_FEEDBACK: &str = "learning/feedback";
const K_DICT: &str = "learning/dict";
const K_J: &str = "learning/j/";
const PLATFORM: &str = "learning";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Entity ids (or `domain.` prefixes) never recorded or learned from.
    #[serde(default)]
    pub exclude_entities: Vec<String>,
    /// Area ids whose entities are never recorded or learned from.
    #[serde(default)]
    pub exclude_areas: Vec<String>,
    /// Days of history the nightly batch trains on (14–60).
    #[serde(default = "days")]
    pub history_days: u32,
    #[serde(default = "yes")]
    pub suggestions: bool,
    #[serde(default = "yes")]
    pub notify_anomalies: bool,
    /// Local time of the nightly batch (HH:MM).
    #[serde(default = "nightly")]
    pub nightly_at: String,
}

fn yes() -> bool {
    true
}
fn days() -> u32 {
    45
}
fn nightly() -> String {
    "03:30".into()
}
fn parse_nightly(s: &str) -> Result<chrono::NaiveTime> {
    chrono::NaiveTime::parse_from_str(s.trim(), "%H:%M").map_err(|_| anyhow!("nightly_at must be HH:MM, got '{s}'"))
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            exclude_entities: vec![],
            exclude_areas: vec![],
            history_days: days(),
            suggestions: true,
            notify_anomalies: true,
            nightly_at: nightly(),
        }
    }
}

impl Settings {
    /// The parsed `nightly_at` (HH:MM).
    pub fn nightly_time(&self) -> Result<chrono::NaiveTime> {
        parse_nightly(&self.nightly_at)
    }

    pub fn excludes(&self, entity_id: &str, area: Option<&str>) -> bool {
        self.exclude_entities.iter().any(|p| entity_id == p || (p.ends_with('.') && entity_id.starts_with(p.as_str())))
            || area.is_some_and(|a| self.exclude_areas.iter().any(|x| x == a))
    }
}

/// Classifies who caused a state change: tracks automation run contexts and
/// the entities automations recently targeted.
#[derive(Default)]
struct CauseTracker {
    auto: HashSet<String>,
    order: VecDeque<String>,
    targets: HashMap<String, u32>,
}

impl CauseTracker {
    fn add(&mut self, id: &str) {
        if self.auto.insert(id.to_owned()) {
            self.order.push_back(id.to_owned());
            if self.order.len() > 1024 {
                if let Some(o) = self.order.pop_front() {
                    self.auto.remove(&o);
                }
            }
        }
    }
    fn is_auto(&self, c: &Context) -> bool {
        self.auto.contains(&c.id) || c.parent_id.as_ref().is_some_and(|p| self.auto.contains(p))
    }
    fn classify(&self, c: &Context, entity_id: &str, t: u32) -> Cause {
        if self.is_auto(c) || self.targets.get(entity_id).is_some_and(|x| t.saturating_sub(*x) <= 5) {
            Cause::Automation
        } else if c.user_id.is_some() {
            Cause::Manual
        } else if c.parent_id.is_some() {
            Cause::Automation
        } else {
            Cause::Physical
        }
    }
}

/// Value recorded for an entity state (brightness for lights, the number for sensors).
fn value_of(role: Role, st: &State) -> f32 {
    match role {
        Role::Light => st.attr_f64("brightness").map(|b| b as f32).unwrap_or(if st.state == "on" { 255.0 } else { f32::NAN }),
        r if r.is_numeric() => st.as_f64().map(|v| v as f32).unwrap_or(f32::NAN),
        Role::Climate => st.attr_f64("current_temperature").map(|v| v as f32).unwrap_or(f32::NAN),
        _ => f32::NAN,
    }
}

fn min_delta(role: Role) -> f32 {
    match role {
        Role::Power => 5.0,
        Role::Illuminance => 10.0,
        Role::Humidity => 3.0,
        Role::Temperature => 0.5,
        Role::Battery => 1.0,
        _ => 0.0,
    }
}

/// Numeric rate limit: keep a sample if it moved enough or 10 min passed.
fn keep_numeric(last: Option<&(u32, u16, f32)>, t: u32, v: f32, role: Role) -> bool {
    match last {
        None => true,
        Some((lt, _, lv)) => !lv.is_finite() || t.saturating_sub(*lt) >= 600 || (v - lv).abs() >= min_delta(role).max(0.1 * lv.abs()),
    }
}

struct LiveCtx {
    live: Live,
    cause: CauseTracker,
    /// entity → (last automation run time, suggestion id, expected state)
    watch: HashMap<String, (u32, String, String)>,
}

pub struct Learning {
    hub: Arc<Hub>,
    engine: Arc<Engine>,
    journal: Mutex<Journal>,
    ctx: Mutex<LiveCtx>,
    trained: RwLock<Arc<Trained>>,
    topo: RwLock<Arc<Topology>>,
    settings: RwLock<Settings>,
    suggestions: Mutex<Vec<Suggestion>>,
    feedback: Mutex<Feedback>,
    anomalies: Mutex<Vec<Anomaly>>,
    notified: Mutex<HashMap<String, u32>>,
    published: Mutex<HashMap<String, (String, String, String)>>,
    last_batch: Mutex<Value>,
    /// Held for the whole of a training run (including its blocking part), so
    /// runs never overlap and a dropped run can't leave it locked.
    batch_lock: Arc<tokio::sync::Mutex<()>>,
    /// Parsed `settings.nightly_at`.
    nightly_at: RwLock<chrono::NaiveTime>,
    /// Suggestion counters changed since the last save (persisted on the journal flush).
    sugg_dirty: AtomicBool,
    me: Weak<Learning>,
}

static INSTANCES: Mutex<Vec<Weak<Learning>>> = Mutex::new(Vec::new());

/// The learning engine running on `hub`, if any.
pub fn instance(hub: &Hub) -> Option<Arc<Learning>> {
    let mut v = INSTANCES.lock();
    v.retain(|w| w.strong_count() > 0);
    v.iter().filter_map(Weak::upgrade).find(|l| std::ptr::eq(Arc::as_ptr(&l.hub), hub))
}

fn now_t() -> u32 {
    to_t(Utc::now())
}

/// Build the topology from the registry + live states.
pub fn topology_from_hub(hub: &Hub, settings: &Settings) -> Topology {
    let mut t = Topology { tz: hub.core_config().tz(), ..Default::default() };
    for a in hub.registry.areas() {
        t.areas.insert(a.id.clone(), a.name.clone());
    }
    for st in hub.states.all() {
        let id = &st.entity_id;
        if id.contains(".learned_") || id.starts_with("learning.") {
            continue;
        }
        let entry = hub.registry.entity(id);
        let area = hub.registry.entity_area(id);
        if settings.excludes(id, area.as_deref()) || entry.as_ref().is_some_and(|e| e.disabled) {
            continue;
        }
        let dc = st.attributes.get("device_class").and_then(Value::as_str);
        let unit = st.attributes.get("unit_of_measurement").and_then(Value::as_str);
        let role = topology::role_of(id, dc, unit, &st.name());
        // a device's own readings (chip temperature, signal) say nothing about the room
        let internal = matches!(st.attributes.get("entity_category").and_then(Value::as_str), Some("diagnostic" | "config"));
        if role == Role::Other || (internal && role.is_numeric()) {
            continue;
        }
        t.ents.insert(id.clone(), topology::EntInfo { entity_id: id.clone(), name: st.name(), area, device: entry.and_then(|e| e.device_id), role });
    }
    t
}

impl Learning {
    /// Load state, register services, start the live loop and the nightly batch.
    pub async fn start(hub: Arc<Hub>, engine: Arc<Engine>) -> Arc<Self> {
        let settings: Settings = hub.storage.get(K_SETTINGS).ok().flatten().unwrap_or_default();
        let nightly_at = settings.nightly_time().unwrap_or_else(|e| {
            tracing::error!("learning: stored settings: {e:#}; training nightly at {} instead", nightly());
            parse_nightly(&nightly()).expect("default nightly_at parses")
        });
        let topo = topology_from_hub(&hub, &settings);
        let trained: Trained = hub.storage.get(K_MODEL).ok().flatten().unwrap_or_default();
        let me = Arc::new_cyclic(|me| Self {
            journal: Mutex::new(Journal::new(MAX_EVENTS)),
            ctx: Mutex::new(LiveCtx { live: Live::default(), cause: CauseTracker::default(), watch: HashMap::new() }),
            trained: RwLock::new(Arc::new(trained)),
            topo: RwLock::new(Arc::new(topo)),
            settings: RwLock::new(settings),
            suggestions: Mutex::new(hub.storage.get(K_SUGG).ok().flatten().unwrap_or_default()),
            feedback: Mutex::new(hub.storage.get(K_FEEDBACK).ok().flatten().unwrap_or_default()),
            anomalies: Mutex::new(vec![]),
            notified: Mutex::new(HashMap::new()),
            published: Mutex::new(HashMap::new()),
            last_batch: Mutex::new(Value::Null),
            batch_lock: Arc::new(tokio::sync::Mutex::new(())),
            nightly_at: RwLock::new(nightly_at),
            sugg_dirty: AtomicBool::new(false),
            me: me.clone(),
            hub,
            engine,
        });
        INSTANCES.lock().push(Arc::downgrade(&me));
        me.register_services();
        crate::automation::explain::register(&me.hub, &me.engine);
        // Subscribe before loading so nothing between load and loop is lost.
        let rx = me.hub.bus.subscribe();
        let l = me.clone();
        let loaded = tokio::task::spawn_blocking(move || l.load_journal()).await.unwrap_or(0);
        tracing::info!("learning: journal has {loaded} events");
        me.replay_live_blocking().await;
        let needs_batch = me.trained.read().last_trained.is_none_or(|t| Utc::now() - t > chrono::Duration::hours(26));
        let l = me.clone();
        tokio::spawn(async move { l.run(rx, needs_batch).await });
        me
    }

    fn arc(&self) -> Arc<Learning> {
        self.me.upgrade().expect("learning alive")
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().clone()
    }

    pub fn trained(&self) -> Arc<Trained> {
        self.trained.read().clone()
    }

    pub fn suggestions(&self) -> Vec<Suggestion> {
        self.suggestions.lock().clone()
    }

    // ------------------------------------------------------------ journal

    /// Load journal chunks from kv; bootstrap from recorder history when empty.
    fn load_journal(&self) -> usize {
        let st = &self.hub.storage;
        let days = self.settings.read().history_days.clamp(14, 60);
        let cutoff = now_t().saturating_sub(days * 86_400);
        let mut dicts: Dicts = st.get(K_DICT).ok().flatten().unwrap_or_default();
        dicts.rebuild();
        let chunks: Vec<(String, String)> = if dicts.entities.is_empty() { vec![] } else { st.scan(K_J).unwrap_or_default() };
        let mut j = Journal::new(MAX_EVENTS);
        j.dicts = dicts;
        for (k, v) in chunks {
            let hour: u32 = k.trim_start_matches(K_J).parse().unwrap_or(0);
            if hour * 3600 + 3600 < cutoff {
                let _ = st.delete(&k);
                continue;
            }
            for e in decode(&v) {
                if (e.e as usize) < j.dicts.entities.len() {
                    j.push(e);
                }
            }
        }
        j.dirty_hours.clear();
        if j.evs.is_empty() {
            self.bootstrap_from_history(&mut j, cutoff);
        }
        let n = j.evs.len();
        *self.journal.lock() = j;
        n
    }

    /// First start: import what the recorder still has (origin inferred).
    fn bootstrap_from_history(&self, j: &mut Journal, cutoff: u32) {
        let topo = self.topo.read().clone();
        let (start, end) = (from_t(cutoff), Utc::now());
        let autos: Vec<u32> = self
            .hub
            .storage
            .logbook(start, end, None, 200_000)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.domain.as_deref() == Some("automation"))
            .map(|e| to_t(e.when))
            .collect();
        let mut autos = autos;
        autos.sort_unstable();
        let mut all: Vec<(u32, String, String, f32)> = vec![];
        for (id, info) in &topo.ents {
            let Ok(pts) = self.hub.storage.history(id, start, end, 50_000) else { continue };
            let mut prev: Option<String> = None;
            for p in pts {
                let st = State {
                    entity_id: id.clone(),
                    state: p.state.clone(),
                    attributes: p.attributes,
                    last_changed: p.last_changed,
                    last_updated: p.last_changed,
                    context: Context::default(),
                };
                let v = value_of(info.role, &st);
                if prev.as_deref() == Some(p.state.as_str()) && !info.role.is_numeric() && info.role != Role::Light {
                    continue;
                }
                prev = Some(p.state);
                all.push((to_t(p.last_changed), id.clone(), st.state, v));
            }
        }
        all.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut last: HashMap<String, (u32, u16, f32)> = HashMap::new();
        for (t, id, state, v) in all {
            let Some(info) = topo.info(&id) else { continue };
            if info.role.is_numeric() && !keep_numeric(last.get(&id), t, v, info.role) {
                continue;
            }
            let Some(e) = j.dicts.entities.intern(&id) else { continue };
            let s = if info.role.is_numeric() { S_NUM } else { j.dicts.state_code(&state) };
            let i = autos.partition_point(|a| *a + 3 < t);
            let c = if info.role.is_actuator() && autos.get(i).is_some_and(|a| *a <= t) { Cause::Automation } else { Cause::Unknown };
            last.insert(id, (t, s, v));
            j.push(Ev { t, e, s, v, c });
        }
        if !j.evs.is_empty() {
            tracing::info!("learning: bootstrapped {} events from recorder history", j.evs.len());
            j.dict_dirty = true;
            let hours: Vec<u32> = j.evs.iter().map(|e| e.t / 3600).collect();
            j.dirty_hours.extend(hours);
        }
    }

    /// Persist touched hour chunks + the dictionaries (and suggestion counters).
    fn flush_journal(&self) {
        if self.sugg_dirty.swap(false, Ordering::AcqRel) {
            let snapshot = self.suggestions.lock().clone();
            if let Err(e) = self.hub.storage.set(K_SUGG, &snapshot) {
                self.sugg_dirty.store(true, Ordering::Release);
                tracing::warn!("learning: saving suggestions: {e:#}");
            }
        }
        let (chunks, dict) = {
            let mut j = self.journal.lock();
            let hours: Vec<u32> = std::mem::take(&mut j.dirty_hours).into_iter().collect();
            let chunks: Vec<(u32, String)> = hours.into_iter().map(|h| (h, encode(&j.hour_events(h)))).collect();
            let dict = j.dict_dirty.then(|| j.dicts.clone());
            j.dict_dirty = false;
            (chunks, dict)
        };
        let st = &self.hub.storage;
        if let Some(d) = dict {
            if let Err(e) = st.set(K_DICT, &d) {
                tracing::warn!("learning: saving dictionary: {e:#}");
            }
        }
        for (h, c) in chunks {
            let k = format!("{K_J}{h:08}");
            let r = if c.is_empty() { st.delete(&k).map(|_| ()) } else { st.set(&k, &c) };
            if let Err(e) = r {
                tracing::warn!("learning: saving journal chunk: {e:#}");
            }
        }
    }

    /// [`Self::replay_live`] on a blocking thread (it walks the whole journal).
    async fn replay_live_blocking(&self) {
        let l = self.arc();
        if let Err(e) = tokio::task::spawn_blocking(move || l.replay_live()).await {
            tracing::warn!("learning: replaying the journal: {e}");
        }
    }

    /// Rebuild the incremental state by replaying the journal.
    fn replay_live(&self) {
        let topo = self.topo.read().clone();
        let trained = self.trained();
        let mut live = Live::default();
        {
            let j = self.journal.lock();
            for ev in &j.evs {
                if ev.t >= live.now + 60 {
                    live.tick(ev.t, &topo, &trained);
                }
                live.ingest(ev, j.dicts.entities.name(ev.e), &topo, &trained);
            }
        }
        live.tick(now_t(), &topo, &trained);
        self.ctx.lock().live = live;
    }

    // ------------------------------------------------------------ live loop

    async fn run(self: Arc<Self>, mut rx: tokio::sync::broadcast::Receiver<crate::core::SharedEvent>, needs_batch: bool) {
        let mut shutdown = self.hub.shutdown_signal();
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        let mut flush = tokio::time::interval(Duration::from_secs(300));
        let mut topo_refresh = tokio::time::interval(Duration::from_secs(300));
        let mut last_batch_day: Option<chrono::NaiveDate> = None;
        if needs_batch {
            // This catch-up run counts as today's batch when today's slot already passed,
            // so a restart after `nightly_at` doesn't train twice.
            let local = self.hub.now_local();
            if local.time() >= *self.nightly_at.read() {
                last_batch_day = Some(local.date_naive());
            }
            let l = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(20)).await;
                if let Err(e) = l.retrain().await {
                    tracing::warn!("learning: initial training failed: {e:#}");
                }
            });
        }
        loop {
            tokio::select! {
                ev = recv(&mut rx) => {
                    let Some(ev) = ev else { break };
                    if self.settings.read().enabled {
                        self.on_event(&ev);
                    }
                }
                _ = tick.tick() => {
                    if !self.settings.read().enabled { continue; }
                    self.tick_and_publish();
                    let local = self.hub.now_local();
                    let due = local.time() >= *self.nightly_at.read();
                    if due && last_batch_day != Some(local.date_naive()) {
                        last_batch_day = Some(local.date_naive());
                        let l = self.clone();
                        tokio::spawn(async move {
                            if let Err(e) = l.retrain().await {
                                tracing::warn!("learning: nightly batch failed: {e:#}");
                            }
                        });
                    }
                }
                _ = flush.tick() => {
                    let l = self.clone();
                    let _ = tokio::task::spawn_blocking(move || l.flush_journal()).await;
                }
                _ = topo_refresh.tick() => {
                    let t = topology_from_hub(&self.hub, &self.settings.read());
                    *self.topo.write() = Arc::new(t);
                }
                _ = shutdown.changed() => {
                    let l = self.clone();
                    let _ = tokio::task::spawn_blocking(move || l.flush_journal()).await;
                    break;
                }
            }
        }
    }

    fn on_event(&self, ev: &Event) {
        let t = to_t(ev.time_fired);
        match ev.event_type.as_str() {
            EVENT_AUTOMATION_TRIGGERED => self.ctx.lock().cause.add(&ev.context.id),
            EVENT_CALL_SERVICE => {
                let mut c = self.ctx.lock();
                if c.cause.is_auto(&ev.context) || (ev.context.parent_id.is_some() && ev.context.user_id.is_none()) {
                    c.cause.add(&ev.context.id);
                    let target: crate::core::Target = ev.data.get("target").and_then(|v| crate::core::Target::deserialize(v).ok()).unwrap_or_default();
                    let mut ids = self.hub.resolve_target(&target);
                    if let Some(d) = ev.data.get("service_data").and_then(|d| d.get("entity_id")) {
                        ids.extend(crate::core::value_to_list(d));
                    }
                    for id in ids {
                        c.cause.targets.insert(id, t);
                    }
                    if c.cause.targets.len() > 2048 {
                        c.cause.targets.retain(|_, x| t.saturating_sub(*x) <= 5);
                    }
                }
            }
            EVENT_STATE_CHANGED => {
                let Some(ch) = ev.state_change() else { return };
                let Some(new) = &ch.new_state else { return };
                self.on_state(new, ch.old_state.as_deref(), t);
            }
            _ => {}
        }
    }

    fn on_state(&self, new: &State, old: Option<&State>, t: u32) {
        let topo = self.topo.read().clone();
        let Some(info) = topo.info(&new.entity_id) else { return };
        let role = info.role;
        let v = value_of(role, new);
        if let Some(o) = old {
            let same = o.state == new.state;
            if same && role != Role::Light {
                return;
            }
            if same && role == Role::Light {
                let ov = value_of(role, o);
                if !(ov.is_finite() && v.is_finite() && (v - ov).abs() >= 0.1 * ov.max(25.0)) {
                    return;
                }
            }
        }
        let trained = self.trained();
        let mut c = self.ctx.lock();
        if role.is_numeric() && !keep_numeric(c.live.last.get(&new.entity_id), t, v, role) {
            return;
        }
        let cause = c.cause.classify(&new.context, &new.entity_id, t);
        let ev = {
            let mut j = self.journal.lock();
            let Some(e) = j.dicts.entities.intern(&new.entity_id) else { return };
            let before = j.dicts.states.len();
            let s = if role.is_numeric() { S_NUM } else { j.dicts.state_code(&new.state) };
            if j.dicts.states.len() != before || e as usize + 1 == j.dicts.entities.len() {
                j.dict_dirty = true;
            }
            j.push(Ev { t, e, s, v, c: cause })
        };
        // the journal may have clamped `t` to stay monotonic: use its copy
        let t = ev.t;
        c.live.ingest(&ev, &new.entity_id, &topo, &trained);
        // Override watching for accepted suggestions.
        if let Some((run_t, sid, expected)) = c.watch.get(&new.entity_id).cloned() {
            if cause == Cause::Automation && new.state == expected {
                c.watch.insert(new.entity_id.clone(), (t, sid.clone(), expected));
                self.bump_suggestion(&sid, false);
            } else if cause.is_human() && new.state != expected && t.saturating_sub(run_t) <= 60 && run_t > 0 {
                c.watch.insert(new.entity_id.clone(), (0, sid.clone(), expected));
                self.bump_suggestion(&sid, true);
            }
        }
    }

    fn bump_suggestion(&self, id: &str, overridden: bool) {
        let mut s = self.suggestions.lock();
        let Some(x) = s.iter_mut().find(|x| x.id == id) else { return };
        if overridden {
            x.overrides += 1;
        } else {
            x.runs += 1;
        }
        if x.overrides >= 3 && x.overrides * 10 >= x.runs.max(1) * 3 {
            x.confidence = ((x.confidence * (1.0 - x.overrides as f32 / x.runs.max(x.overrides) as f32)).max(0.05) * 100.0).round() / 100.0;
            x.attention = Some(format!(
                "You reversed \"{}\" within a minute {} of {} times it ran — it may need a condition (time, darkness, house state) or should be disabled.",
                x.title, x.overrides, x.runs
            ));
        }
        drop(s);
        // persisted by the periodic journal flush, not under the ctx lock here
        self.sugg_dirty.store(true, Ordering::Release);
    }

    fn refresh_watch(&self) {
        let mut c = self.ctx.lock();
        c.watch.clear();
        for s in self.suggestions.lock().iter().filter(|s| s.state == "accepted") {
            for (e, st) in &s.expect {
                c.watch.insert(e.clone(), (0, s.id.clone(), st.clone()));
            }
        }
    }

    fn tick_and_publish(&self) {
        let topo = self.topo.read().clone();
        let trained = self.trained();
        let now = now_t();
        let outputs = {
            let mut c = self.ctx.lock();
            c.live.tick(now, &topo, &trained);
            let mut an = context::device_anomalies(&trained, &topo, &c.live, now);
            an.extend(context::unusual_anomaly(&c.live));
            let out = context::outputs(&mut c.live, &trained, &topo, &an);
            *self.anomalies.lock() = an;
            out
        };
        self.notify_anomalies(now);
        self.publish(&outputs, &trained);
    }

    fn notify_anomalies(&self, now: u32) {
        if !self.settings.read().notify_anomalies {
            return;
        }
        let an = self.anomalies.lock().clone();
        let mut n = self.notified.lock();
        n.retain(|_, t| now.saturating_sub(*t) < 86_400);
        for a in an {
            if n.contains_key(&a.key) {
                continue;
            }
            n.insert(a.key.clone(), now);
            self.hub.notify_msg(
                crate::i18n::Msg::new("notify.noticed.title").p("title", a.title.clone()),
                crate::i18n::Msg::new("notify.noticed.message").p("explanation", a.explanation.clone()),
            );
        }
    }

    fn publish(&self, outputs: &[Output], trained: &Trained) {
        let last_trained = trained.last_trained.map(|t| json!(t)).unwrap_or(Value::Null);
        for o in outputs {
            let conf = format!("{:.2}", o.confidence);
            {
                let mut p = self.published.lock();
                let key = (o.state.clone(), conf.clone(), o.explanation.clone());
                if p.get(&o.entity_id) == Some(&key) {
                    continue;
                }
                p.insert(o.entity_id.clone(), key);
            }
            if self.hub.registry.entity(&o.entity_id).is_none() {
                let (domain, obj) = o.entity_id.split_once('.').unwrap_or(("sensor", &o.entity_id));
                let area_name = o.area.as_ref().and_then(|a| self.hub.registry.area(a)).map(|a| a.name);
                self.hub.registry.get_or_create_entity(PLATFORM, Some(&o.entity_id), &format!("{domain}.{obj}"), None, None);
                if let Some(a) = area_name.and_then(|n| self.hub.registry.area_by_name(&n)) {
                    self.hub.registry.update_entity(&o.entity_id, |e| e.area_id = Some(a.id));
                }
            }
            let mut a = Map::new();
            a.insert("friendly_name".into(), json!(o.name));
            a.insert("confidence".into(), json!(o.confidence));
            a.insert("explanation".into(), json!(o.explanation));
            a.insert("learned_from".into(), json!(o.learned_from));
            a.insert("last_trained".into(), last_trained.clone());
            a.insert("learned".into(), json!(true));
            if let Value::Object(extra) = &o.extra {
                for (k, v) in extra {
                    a.insert(k.clone(), v.clone());
                }
            }
            self.hub.set_state(&o.entity_id, &o.state, a, Context::new());
        }
    }

    // ------------------------------------------------------------ batch

    /// Run the nightly batch now (training + suggestion mining). Returns stats.
    pub async fn retrain(&self) -> Result<Value> {
        // A run already in flight (startup bootstrap, nightly): wait for it, then retrain.
        let guard = tokio::time::timeout(Duration::from_secs(60), self.batch_lock.clone().lock_owned())
            .await
            .map_err(|_| anyhow!("a training run is already in progress"))?;
        self.retrain_inner(guard).await
    }

    async fn retrain_inner(&self, guard: tokio::sync::OwnedMutexGuard<()>) -> Result<Value> {
        let me = self.arc();
        let topo = topology_from_hub(&self.hub, &self.settings.read());
        *self.topo.write() = Arc::new(topo.clone());
        let feedback = self.feedback.lock().clone();
        let existing: Vec<String> = self.engine.list().iter().map(|a| serde_json::to_string(a).unwrap_or_default()).collect();
        let days = self.settings.read().history_days.clamp(14, 60);
        let mine_on = self.settings.read().suggestions;
        // The guard rides along: if this future is dropped mid-run, the blocking
        // part still owns it and releases it when done.
        let (trained, cands, stats, _guard) = tokio::task::spawn_blocking(move || {
            let started = std::time::Instant::now();
            let cpu0 = thread_cpu_ms();
            let now = now_t();
            {
                let mut j = me.journal.lock();
                j.prune_before(now.saturating_sub(days * 86_400));
            }
            let dicts = me.journal.lock().dicts.clone();
            let trained = train::train(&topo, &dicts, chunk_reader(&me), now);
            let cfg = suggest::MineCfg { feedback: &feedback, existing: &existing, min_support: 6, min_days: 5, min_lift: 3.0 };
            let mut cands = if mine_on { suggest::mine(&topo, &dicts, chunk_reader(&me), now, &cfg) } else { vec![] };
            if mine_on {
                let t = suggest::templates(&topo, &trained, &cfg, &cands);
                cands.extend(t);
            }
            let (events, journal_bytes) = {
                let j = me.journal.lock();
                (j.evs.len(), j.memory_bytes())
            };
            let model_bytes = serde_json::to_vec(&trained).map(|v| v.len()).unwrap_or(0);
            let live_bytes = me.ctx.lock().live.memory_bytes();
            let stats = json!({
                "cpu_ms": thread_cpu_ms() - cpu0,
                "wall_ms": started.elapsed().as_millis() as u64,
                "events": events,
                "days": trained.days,
                "journal_bytes": journal_bytes,
                "model_bytes": model_bytes,
                "live_bytes": live_bytes,
                "memory_bytes": journal_bytes + model_bytes + live_bytes,
                "routines": trained.routines.len(),
                "candidates": cands.len(),
            });
            (trained, cands, stats, guard)
        })
        .await?;
        // Validate drafts against the automation model (and blueprints).
        let mut ok = vec![];
        for c in cands {
            match self.validate_draft(&c.automation) {
                Ok(()) => ok.push(c),
                Err(e) => tracing::warn!("learning: dropping invalid suggestion '{}': {e:#}", c.title),
            }
        }
        {
            let mut s = self.suggestions.lock();
            suggest::refresh_store(&mut s, ok, Utc::now());
            let _ = self.hub.storage.set(K_SUGG, &*s);
        }
        let _ = self.hub.storage.set(K_MODEL, &trained);
        *self.trained.write() = Arc::new(trained);
        self.refresh_watch();
        self.replay_live_blocking().await;
        self.published.lock().clear();
        self.tick_and_publish();
        let l = self.arc();
        let _ = tokio::task::spawn_blocking(move || l.flush_journal()).await;
        let mut stats = stats;
        stats["suggestions_new"] = json!(self.suggestions.lock().iter().filter(|s| s.state == "new").count());
        tracing::info!("learning: batch done {stats}");
        *self.last_batch.lock() = stats.clone();
        Ok(stats)
    }

    pub fn validate_draft(&self, draft: &Value) -> Result<()> {
        let a: crate::automation::Automation = serde_json::from_value(draft.clone())?;
        let r = self.engine.resolve(&a)?;
        crate::automation::model::validate(&r)
    }

    // ------------------------------------------------------------ suggestions API

    pub fn accept(&self, id: &str, alias: Option<&str>) -> Result<Value> {
        let s = self
            .suggestions
            .lock()
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("no suggestion with id '{id}' (call learning.get_suggestions for current ids)"))?;
        if s.state == "accepted" {
            bail!("suggestion '{id}' was already accepted as automation {}", s.automation_id.unwrap_or_default());
        }
        let mut a: crate::automation::Automation = serde_json::from_value(s.automation.clone())?;
        a.id = format!("learned_{}", s.id);
        if let Some(al) = alias.filter(|x| !x.trim().is_empty()) {
            a.alias = al.trim().to_owned();
        }
        let saved = self.engine.save(a)?;
        {
            let mut v = self.suggestions.lock();
            if let Some(x) = v.iter_mut().find(|x| x.id == id) {
                x.state = "accepted".into();
                x.automation_id = Some(saved.id.clone());
                x.updated = Utc::now();
            }
            let _ = self.hub.storage.set(K_SUGG, &*v);
        }
        {
            let mut f = self.feedback.lock();
            let b = f.bias.entry(s.kind.clone()).or_default();
            *b = (*b - 0.02).max(-0.15);
            let _ = self.hub.storage.set(K_FEEDBACK, &*f);
        }
        self.refresh_watch();
        Ok(
            json!({ "automation_id": saved.id, "entity_id": format!("automation.{}", slugify(&saved.id)), "alias": saved.alias, "message": format!("Created automation '{}'. Alfred will watch whether you undo what it does and tell you if it needs adjusting.", saved.alias) }),
        )
    }

    pub fn dismiss(&self, id: &str, snooze_days: Option<f64>) -> Result<Value> {
        let mut v = self.suggestions.lock();
        let x = v.iter_mut().find(|x| x.id == id).ok_or_else(|| anyhow!("no suggestion with id '{id}'"))?;
        let msg = match snooze_days.filter(|d| *d > 0.0) {
            Some(d) => {
                x.state = "snoozed".into();
                x.snoozed_until = Some(Utc::now() + chrono::Duration::minutes((d.min(365.0) * 1440.0) as i64));
                format!("Snoozed '{}' for {d} days.", x.title)
            }
            None => {
                x.state = "dismissed".into();
                let mut f = self.feedback.lock();
                f.dismissed.push((x.kind.clone(), x.trigger_entities.clone(), x.action_entities.clone()));
                if f.dismissed.len() > 500 {
                    f.dismissed.remove(0);
                }
                let b = f.bias.entry(x.kind.clone()).or_default();
                *b = (*b + 0.05).min(0.3);
                let _ = self.hub.storage.set(K_FEEDBACK, &*f);
                format!("Dismissed '{}'. Similar suggestions (same devices) will not be proposed again.", x.title)
            }
        };
        x.updated = Utc::now();
        let _ = self.hub.storage.set(K_SUGG, &*v);
        Ok(json!({ "ok": true, "message": msg }))
    }

    fn suggestion_json(s: &Suggestion, full: bool) -> Value {
        let mut v = json!({ "id": s.id, "title": s.title, "why": s.why, "confidence": s.confidence, "kind": s.kind, "state": s.state });
        if let Some(b) = &s.blueprint {
            v["blueprint"] = json!(b);
        }
        if let Some(a) = &s.attention {
            v["attention"] = json!(a);
        }
        if let Some(id) = &s.automation_id {
            v["automation_id"] = json!(id);
            v["runs"] = json!(s.runs);
            v["overrides"] = json!(s.overrides);
        }
        if full {
            v["automation"] = s.automation.clone();
            v["evidence"] = s.evidence.clone();
            if let Some(u) = s.snoozed_until {
                v["snoozed_until"] = json!(u);
            }
        }
        v
    }

    // ------------------------------------------------------------ explanations

    /// Why does a learned entity have its current state?
    pub fn explain_entity(&self, entity_id: &str) -> Result<Value> {
        let st = self.hub.states.get(entity_id).ok_or_else(|| anyhow!("unknown entity {entity_id}"))?;
        let trained = self.trained();
        let topo = self.topo.read().clone();
        if !st.attributes.get("learned").and_then(Value::as_bool).unwrap_or(false) {
            // Not a learned entity: describe what the engine knows about it.
            let info = topo.info(entity_id);
            let b = trained.baselines.get(entity_id);
            let w = trained.weights.get(entity_id);
            return Ok(json!({
                "entity_id": entity_id,
                "learned": false,
                "role": info.map(|i| i.role.label()),
                "area": info.and_then(|i| i.area.clone()),
                "used_for": info.map(|i| match i.role {
                    Role::Motion | Role::Door | Role::Window | Role::Media => "occupancy and house-state evidence; trigger candidate for suggestions",
                    r if r.is_actuator() => "manual actions are mined for automation suggestions; also occupancy evidence",
                    Role::Presence => "house state (home/away) and routines (leave/return)",
                    Role::Illuminance | Role::Humidity => "adaptive thresholds (dark enough / too humid)",
                    _ => "device anomaly baselines",
                }),
                "occupancy_weight": w,
                "baseline": b,
                "excluded": self.settings.read().excludes(entity_id, info.and_then(|i| i.area.as_deref())),
            }));
        }
        let mut out = json!({
            "entity_id": entity_id,
            "name": st.name(),
            "state": st.state,
            "since": st.last_changed,
            "confidence": st.attributes.get("confidence"),
            "explanation": st.attributes.get("explanation"),
            "learned_from": st.attributes.get("learned_from"),
            "last_trained": trained.last_trained,
            "history_days": trained.days,
        });
        if entity_id == "sensor.learned_house_state" {
            let live = &self.ctx.lock().live;
            let now = now_t();
            let dt = trained.day_type_of(topo.weekday(now));
            let (bed, wake) = live::sleep_window_today(&trained, &topo, now);
            out["factors"] = json!({
                "day_type": trained.day_type_name(dt),
                "day_types": trained.day_type_explanation,
                "sleep_window": format!("{}–{}", topology::fmt_minute(bed), topology::fmt_minute(wake)),
                "minutes_since_last_activity": now.saturating_sub(live.last_activity) / 60,
                "last_activity_burst": if live.last_burst > 0 { json!(from_t(live.last_burst)) } else { Value::Null },
                "presence_tracked": trained.has_presence,
                "activity_probability_now": trained.activity_p(dt, topo.minute_of_day(now)),
                "rules": "away = nobody home (presence, or door + 30 min silence); sleeping = 20 min quiet inside the learned sleep window; waking = first burst of activity after sleep (45 min); evening = home after 18:00; home otherwise",
            });
            out["routines"] = json!(trained.routines.iter().map(|r| train::describe_routine(r, &trained)).collect::<Vec<_>>());
        } else if entity_id.ends_with("_occupied") {
            let area = st
                .attributes
                .get("learned_from")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .and_then(|e| topo.info(e))
                .and_then(|i| i.area.clone());
            if let Some(a) = area {
                out["factors"] = json!({ "area": a, "hold_time_s": trained.hold_s.get(&a), "sensor_weights": st.attributes.get("sensor_weights"), "how": "Each sensor adds evidence with a weight learned from how often it fires together with motion in the same room; evidence halves every learned hold time. With one person home, occupancy follows the most recent room." });
            }
        } else if entity_id.contains("_next_") {
            out["factors"] = json!({ "typical": st.attributes.get("typical"), "day_type": st.attributes.get("day_type"), "spread_min": st.attributes.get("spread_min"), "samples": st.attributes.get("samples"), "days": st.attributes.get("days"), "how": "Median time over the matching day type in the training window; confidence combines how often it happened and how consistent the time is." });
        } else if entity_id == "binary_sensor.learned_device_anomaly" || entity_id == "binary_sensor.learned_unusual_activity" {
            out["anomalies"] = json!(self.anomalies.lock().clone());
        }
        Ok(out)
    }

    pub fn routines(&self) -> Value {
        let trained = self.trained();
        let topo = self.topo.read().clone();
        let house = self.ctx.lock().live.house.as_ref().map(|h| h.state);
        let now = now_t();
        json!({
            "day_types": trained.day_type_explanation,
            "routines": trained.routines.iter().map(|r| json!({
                "kind": r.kind, "day_type": trained.day_type_name(r.day_type), "typical": topology::fmt_minute(r.minute), "spread_min": r.spread, "confidence": r.confidence, "seen_days": r.samples, "of_days": r.days, "description": train::describe_routine(r, &trained),
            })).collect::<Vec<_>>(),
            "next": context::ROUTINE_KINDS.iter().filter_map(|k| context::next_routine(k, &trained, &topo, now, house).map(|(t, r)| json!({ "kind": k, "at": from_t(t), "local": topo.local(t).format("%a %H:%M").to_string(), "confidence": r.confidence }))).collect::<Vec<_>>(),
            "last_trained": trained.last_trained,
        })
    }

    /// Short state of things for the start of a conversation.
    pub fn pending_summary(&self) -> Value {
        let sugg = self.suggestions();
        let mut new: Vec<&Suggestion> = sugg.iter().filter(|s| s.state == "new").collect();
        new.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        let attention: Vec<&Suggestion> = sugg.iter().filter(|s| s.attention.is_some() && s.state == "accepted").collect();
        let anomalies = self.anomalies.lock().clone();
        let house = self.hub.states.get("sensor.learned_house_state");
        let mut lines = vec![];
        if let Some(h) = &house {
            lines.push(format!("House is {} ({}).", h.state, h.attributes.get("explanation").and_then(Value::as_str).unwrap_or("")));
        }
        for a in &anomalies {
            lines.push(format!("Anomaly: {} — {}", a.title, a.explanation));
        }
        for s in &attention {
            lines.push(format!("Needs adjusting: {}", s.attention.clone().unwrap_or_default()));
        }
        for s in new.iter().take(3) {
            lines.push(format!("Suggestion [{}] {} — {} (confidence {:.0}%)", s.id, s.title, s.why, s.confidence * 100.0));
        }
        if new.len() > 3 {
            lines.push(format!("…and {} more suggestions (learning.get_suggestions).", new.len() - 3));
        }
        if lines.is_empty() {
            lines.push("Nothing pending.".into());
        }
        json!({
            "text": lines.join("\n"),
            "new_suggestions": new.iter().take(3).map(|s| Self::suggestion_json(s, false)).collect::<Vec<_>>(),
            "new_suggestion_count": new.len(),
            "needs_attention": attention.iter().map(|s| Self::suggestion_json(s, false)).collect::<Vec<_>>(),
            "anomalies": anomalies,
            "house_state": house.map(|h| h.state),
            "hint": "Mention at most one or two of these naturally, in the user's language. Never accept a suggestion without the user's explicit yes; use learning.accept_suggestion with its id, or learning.dismiss_suggestion (snooze_days for 'not now').",
        })
    }

    /// Compact, bounded, escaped summary for the assistant's `<home_data>` block.
    pub fn home_data(&self) -> Value {
        let esc = |s: &str| -> Value {
            let mut t: String = s.chars().filter(|c| !c.is_control()).take(120).collect();
            if s.chars().count() > 120 {
                t.push('…');
            }
            Value::String(t.replace('<', "‹").replace('>', "›"))
        };
        let hs = self.hub.states.get("sensor.learned_house_state");
        let occupied: Vec<Value> = self
            .hub
            .states
            .all()
            .into_iter()
            .filter(|s| s.entity_id.starts_with("binary_sensor.learned_") && s.entity_id.ends_with("_occupied") && s.state == "on")
            .take(8)
            .map(|s| esc(s.name().trim_end_matches(" occupied (learned)")))
            .collect();
        let next: Vec<Value> = context::ROUTINE_KINDS
            .iter()
            .filter_map(|k| {
                let s = self.hub.states.get(&format!("sensor.learned_next_{k}"))?;
                let t: DateTime<Utc> = s.state.parse().ok()?;
                let local = t.with_timezone(&self.hub.core_config().tz());
                Some(json!([k, local.format("%a %H:%M").to_string(), s.attributes.get("confidence")]))
            })
            .collect();
        let anomalies: Vec<Value> = self.anomalies.lock().iter().take(3).map(|a| esc(&a.title)).collect();
        let new: Vec<Value> = self.suggestions.lock().iter().filter(|s| s.state == "new").take(2).map(|s| json!([esc(&s.id), esc(&s.title)])).collect();
        json!({
            "house_state": hs.as_ref().map(|h| json!([esc(&h.state), h.attributes.get("confidence")])),
            "occupied_areas": occupied,
            "next_expected": next,
            "anomalies": anomalies,
            "suggestions": new,
        })
    }

    pub fn reset(&self) -> Result<Value> {
        let st = &self.hub.storage;
        let keys: Vec<String> = st.scan::<Value>("learning/").unwrap_or_default().into_iter().map(|(k, _)| k).filter(|k| k != K_SETTINGS).collect();
        for k in &keys {
            st.delete(k)?;
        }
        *self.journal.lock() = Journal::new(MAX_EVENTS);
        *self.trained.write() = Arc::new(Trained::default());
        self.suggestions.lock().clear();
        *self.feedback.lock() = Feedback::default();
        self.anomalies.lock().clear();
        {
            let mut c = self.ctx.lock();
            c.live = Live::default();
            c.watch.clear();
        }
        self.published.lock().clear();
        self.tick_and_publish();
        Ok(
            json!({ "ok": true, "deleted_keys": keys.len(), "message": "All learned data (event journal, models, suggestions, feedback) was deleted. Settings were kept. Learning starts again from now." }),
        )
    }

    pub fn update_settings(&self, data: &Map<String, Value>) -> Result<Value> {
        let mut s = self.settings();
        let list = |v: &Value| crate::core::value_to_list(v);
        if let Some(v) = data.get("exclude_entities") {
            s.exclude_entities = list(v);
        }
        if let Some(v) = data.get("add_exclude_entities") {
            s.exclude_entities.extend(list(v));
        }
        if let Some(v) = data.get("exclude_areas") {
            s.exclude_areas = list(v);
        }
        if let Some(v) = data.get("add_exclude_areas") {
            s.exclude_areas.extend(list(v));
        }
        for (k, f) in [("enabled", &mut s.enabled), ("suggestions", &mut s.suggestions), ("notify_anomalies", &mut s.notify_anomalies)] {
            if let Some(b) = data.get(k).and_then(Value::as_bool) {
                *f = b;
            }
        }
        if let Some(d) = data.get("history_days").and_then(Value::as_u64) {
            s.history_days = (d as u32).clamp(14, 60);
        }
        if let Some(t) = data.get("nightly_at").and_then(Value::as_str) {
            parse_nightly(t)?;
            s.nightly_at = t.trim().to_owned();
        }
        s.exclude_entities.sort();
        s.exclude_entities.dedup();
        s.exclude_areas.sort();
        s.exclude_areas.dedup();
        let changed = s != self.settings();
        if changed {
            let nightly = s.nightly_time()?;
            self.hub.storage.set(K_SETTINGS, &s)?;
            *self.settings.write() = s.clone();
            *self.nightly_at.write() = nightly;
            let topo = topology_from_hub(&self.hub, &s);
            // Privacy: forget recorded events of newly excluded entities.
            let purged = {
                let mut j = self.journal.lock();
                let keep: Vec<bool> = (0..j.dicts.entities.len()).map(|i| topo.info(j.dicts.entities.name(i as u16)).is_some()).collect();
                let before = j.evs.len();
                j.evs.retain(|e| keep.get(e.e as usize).copied().unwrap_or(false));
                let purged = before - j.evs.len();
                if purged > 0 {
                    let hours: Vec<u32> = (0..=now_t() / 3600).rev().take(61 * 24).collect();
                    j.dirty_hours.extend(hours);
                }
                purged
            };
            *self.topo.write() = Arc::new(topo);
            if purged > 0 {
                self.flush_journal();
                self.replay_live();
            }
            return Ok(json!({ "settings": s, "changed": true, "purged_events": purged }));
        }
        Ok(json!({ "settings": s, "changed": false }))
    }

    pub fn status(&self) -> Value {
        let j = self.journal.lock();
        json!({ "events": j.evs.len(), "entities": j.dicts.entities.len(), "journal_bytes": j.memory_bytes(), "last_batch": self.last_batch.lock().clone(), "last_trained": self.trained.read().last_trained })
    }

    // ------------------------------------------------------------ services

    fn register_services(&self) {
        let reg = |svc: &str, name: &str, desc: &str, fields: Value, f: fn(Arc<Learning>, ServiceCall) -> Result<Value>| {
            let me = self.me.clone();
            // Reading suggestions / routines is for everyone; accepting (creates an
            // automation), settings and resets are admin-only (the default).
            let access = if matches!(svc, "get_suggestions" | "explain_entity" | "routines" | "anomalies" | "pending_summary" | "explain_automation") {
                crate::core::Access::Control
            } else {
                crate::core::Access::Admin
            };
            self.hub.register_service_access(
                access,
                "learning",
                svc,
                name,
                desc,
                fields,
                Arc::new(move |_hub: Arc<Hub>, call: ServiceCall| {
                    let me = me.clone();
                    Box::pin(async move {
                        let l = me.upgrade().ok_or_else(|| anyhow!("learning engine stopped"))?;
                        f(l, call)
                    }) as futures::future::BoxFuture<'static, Result<Value>>
                }),
            );
        };
        reg(
            "get_suggestions",
            "Get automation suggestions",
            "Automations Alfred proposes from the household's repeated manual actions, the devices present (e.g. motion sensor + light in one room) and energy patterns. Each has an id, title, a plain-language 'why' with the evidence, a confidence (0–1), the draft automation and the blueprint used. Response: {suggestions:[...]}. Show them to the user in plain words; never accept without the user's explicit consent.",
            json!({
                "state": { "description": "Filter: 'new' (default; awaiting a decision), 'accepted', 'dismissed', 'snoozed' or 'all'.", "example": "new" },
                "limit": { "description": "Max suggestions to return (default 10).", "example": 5 },
                "include_draft": { "description": "Include the draft automation JSON and raw evidence (default true).", "example": true }
            }),
            |l, call| {
                let state = call.get_str("state").unwrap_or("new").to_owned();
                let limit = call.get_f64("limit").unwrap_or(10.0).clamp(1.0, 50.0) as usize;
                let full = call.data.get("include_draft").and_then(Value::as_bool).unwrap_or(true);
                let now = Utc::now();
                let v: Vec<Value> = l
                    .suggestions()
                    .iter()
                    .filter(|s| state == "all" || s.state == state)
                    .filter(|s| !(state == "new" && s.snoozed_until.is_some_and(|u| u > now)))
                    .take(limit)
                    .map(|s| Learning::suggestion_json(s, full))
                    .collect();
                Ok(json!({ "suggestions": v, "count": v.len() }))
            },
        );
        reg(
            "accept_suggestion",
            "Accept a suggestion",
            "Create the suggested automation (only after the user clearly agreed). Response: {automation_id, entity_id, alias}. Afterwards Alfred watches whether the user undoes what the automation does (e.g. turns the light back off within a minute) and flags it for adjustment. Admin only.",
            json!({
                "id": { "description": "Suggestion id from learning.get_suggestions or learning.pending_summary.", "required": true, "example": "p_1a2b3c4d" },
                "alias": { "description": "Optional name for the new automation (default: the suggestion title).", "example": "Hall light when the front door opens" }
            }),
            |l, call| {
                require_admin(&l.hub, &call.context)?;
                l.accept(call.get_str("id").ok_or_else(|| anyhow!("id required"))?, call.get_str("alias"))
            },
        );
        reg(
            "dismiss_suggestion",
            "Dismiss or snooze a suggestion",
            "Decline a suggestion. Without snooze_days it is dismissed for good and similar suggestions (same devices) are suppressed; with snooze_days ('not now') it comes back later. Dismissals also make Alfred more conservative for that kind of suggestion.",
            json!({
                "id": { "description": "Suggestion id.", "required": true, "example": "d_9f8e7d6c" },
                "snooze_days": { "description": "Hide for this many days instead of dismissing (e.g. 7 for 'not now').", "example": 7 }
            }),
            |l, call| l.dismiss(call.get_str("id").ok_or_else(|| anyhow!("id required"))?, call.get_f64("snooze_days")),
        );
        reg(
            "explain_entity",
            "Explain a learned entity",
            "Why does a learned entity (binary_sensor.learned_*_occupied, sensor.learned_house_state, sensor.learned_next_*, binary_sensor.learned_unusual_activity, learned thresholds …) have its current state? Response: {state, confidence, explanation, learned_from, factors, last_trained}. For a normal entity, says how the learning engine uses it.",
            json!({ "entity_id": { "description": "Entity to explain.", "required": true, "example": "sensor.learned_house_state" } }),
            |l, call| l.explain_entity(call.entity_ids.first().map(String::as_str).or_else(|| call.get_str("entity_id")).ok_or_else(|| anyhow!("entity_id required"))?),
        );
        reg(
            "routines",
            "Learned routines",
            "The household's learned daily routines per day type (workday / weekend, auto-detected): usual wake-up, departure, return and bedtime with spread and confidence, plus the next expected occurrence of each. Useful for pre-heating, lights and planning. Response: {day_types, routines:[...], next:[...]}.",
            json!({}),
            |l, _| Ok(l.routines()),
        );
        reg(
            "anomalies",
            "Current anomalies",
            "Things that look unusual right now: activity while everybody is away or asleep, sensors stuck or silent, appliances whose power pattern changed (e.g. a fridge running much longer), batteries draining faster than usual. Response: {anomalies:[{kind, entity_id, title, explanation, since, severity}]}.",
            json!({}),
            |l, _| Ok(json!({ "anomalies": l.anomalies.lock().clone() })),
        );
        let me = self.me.clone();
        self.hub.register_service(
            "learning",
            "retrain",
            "Retrain now",
            "Run the nightly learning batch now (routines, day types, occupancy weights, baselines, suggestion mining). Response: {cpu_ms, wall_ms, events, days, memory_bytes, routines, suggestions_new}.",
            json!({}),
            Arc::new(move |_hub: Arc<Hub>, _call: ServiceCall| {
                let me = me.clone();
                Box::pin(async move { me.upgrade().ok_or_else(|| anyhow!("learning engine stopped"))?.retrain().await }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
        reg(
            "settings",
            "Learning settings",
            "Read or change what the learning engine may learn from. Without fields: returns the settings. Excluding entities/areas also deletes their recorded events (privacy). All learning happens on the hub; nothing is sent anywhere except summaries to the user's own configured AI provider.",
            json!({
                "exclude_entities": { "description": "Replace the list of excluded entity ids ('domain.' prefixes allowed, e.g. 'camera.').", "example": ["binary_sensor.bedroom_motion"] },
                "add_exclude_entities": { "description": "Entity ids to add to the exclusions.", "example": ["media_player.kids_tv"] },
                "exclude_areas": { "description": "Replace the list of excluded area ids.", "example": ["bedroom"] },
                "add_exclude_areas": { "description": "Area ids to add to the exclusions.", "example": ["office"] },
                "enabled": { "description": "Turn learning on/off.", "example": true },
                "suggestions": { "description": "Mine automation suggestions.", "example": true },
                "notify_anomalies": { "description": "Send a notification when a new anomaly appears.", "example": true },
                "history_days": { "description": "Days of history to train on (14–60).", "example": 45 },
                "nightly_at": { "description": "Local time of the nightly batch, HH:MM.", "example": "03:30" }
            }),
            |l, call| {
                if call.data.is_empty() {
                    return Ok(json!({ "settings": l.settings(), "status": l.status() }));
                }
                require_admin(&l.hub, &call.context)?;
                l.update_settings(&call.data)
            },
        );
        reg(
            "reset",
            "Reset learned data",
            "Delete everything the engine learned (event journal, models, suggestions, feedback); settings are kept. Requires confirm: true. Admin only.",
            json!({ "confirm": { "description": "Must be true.", "required": true, "example": true } }),
            |l, call| {
                require_admin(&l.hub, &call.context)?;
                if call.data.get("confirm").and_then(Value::as_bool) != Some(true) {
                    bail!("pass confirm: true to delete all learned data");
                }
                l.reset()
            },
        );
        reg(
            "pending_summary",
            "What Alfred noticed",
            "Call at the start of a conversation: a short digest of the house state, current anomalies, accepted automations the user keeps undoing, and the top new suggestions with ids. Response: {text, new_suggestions, needs_attention, anomalies, house_state}. Mention at most one or two items, naturally.",
            json!({}),
            |l, _| Ok(l.pending_summary()),
        );
        reg(
            "explain_automation",
            "Explain an automation",
            "Same as automation.explain (plain-language summary of an automation, its recent runs and why it did or did not fire); provided under learning.* so read-only assistants can call it.",
            json!({ "automation_id": { "description": "Automation id or automation.* entity id.", "required": true, "example": "automation.hall_light" } }),
            |l, call| {
                let id = call.get_str("automation_id").map(str::to_owned).or_else(|| call.entity_ids.first().cloned()).ok_or_else(|| anyhow!("automation_id required"))?;
                crate::automation::explain::explain(&l.hub, &l.engine, &id)
            },
        );
    }
}

/// Non-admin users may not change automations or learning settings.
fn require_admin(hub: &Hub, ctx: &Context) -> Result<()> {
    let Some(uid) = &ctx.user_id else { return Ok(()) };
    if !crate::auth::Auth::stored_role(&hub.storage, uid).is_some_and(|r| r.is_admin()) {
        bail!("only an admin can do this");
    }
    Ok(())
}

/// Streams the journal in 8k-event chunks, taking the lock only per chunk and
/// yielding between chunks so the live loop is never blocked for long.
fn chunk_reader(me: &Learning) -> impl FnMut(&mut Vec<Ev>) -> bool + '_ {
    let mut seq = 0u64;
    let end = me.journal.lock().end_seq();
    move |buf: &mut Vec<Ev>| {
        if seq >= end {
            return false;
        }
        let n = (end - seq).min(8192) as usize;
        seq = me.journal.lock().copy_from(seq, n, buf);
        std::thread::yield_now();
        !buf.is_empty()
    }
}

/// CPU time of the calling thread in ms.
fn thread_cpu_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer to a timespec; CLOCK_THREAD_CPUTIME_ID is supported on Linux and macOS.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    if r != 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

/// Hook for the assistant's `<home_data>` block: bounded learned-context
/// summary (escaped), or null when the engine isn't running.
pub fn home_data_summary(hub: &Hub) -> Value {
    instance(hub).map(|l| l.home_data()).unwrap_or(Value::Null)
}

/// `condition: learned` sugar: `{condition: learned, state: sleeping, min_confidence: 0.7}`
/// checks `sensor.learned_house_state` (or `entity_id`) and its confidence.
pub fn check_condition(hub: &Hub, o: &Map<String, Value>) -> Result<bool> {
    let id = o.get("entity_id").and_then(Value::as_str).unwrap_or("sensor.learned_house_state");
    let want = crate::core::value_to_list(o.get("state").ok_or_else(|| anyhow!("learned condition needs 'state'"))?);
    let min = o.get("min_confidence").and_then(Value::as_f64).unwrap_or(0.0);
    let Some(s) = hub.states.get(id) else { return Ok(false) };
    let c = s.attributes.get("confidence").and_then(Value::as_f64).unwrap_or(0.0);
    Ok(want.contains(&s.state) && c >= min)
}
