//! Automation engine: trigger listeners, run modes, traces, scripts & scenes.

use super::actions::{Checkpoint, Flow, RetryState, Runner, SavedGuard, SavedRun, SharedTrace, Superseded, Trace};
use super::blueprint::BlueprintStore;
use super::conditions;
use super::model::*;
use crate::core::bus::recv;
use crate::core::{
    slugify, Context, EntityOwner, Event, Hub, ServiceCall, State, Target, EVENT_AUTOMATION_TRIGGERED, EVENT_MQTT_MESSAGE, EVENT_STATE_CHANGED, EVENT_WEBHOOK,
};
use crate::i18n::Msg;
use crate::template;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Timelike, Utc};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::task::{AbortHandle, JoinHandle};

mod listeners;
mod owners;
mod scenes;
mod scripts;
#[cfg(test)]
mod tests;
mod triggers;

pub use listeners::mqtt_match;
use listeners::*;
use owners::*;
pub use scenes::{apply_scene_states, apply_scene_states_by, check_scene_calls, scene_calls, scene_entity_calls, snapshot, SceneCall};
use triggers::*;
pub(crate) use triggers::{match_wait_trigger, trigger_entities};

const K_AUTO: &str = "automations/";
/// Runs saved at a long top-level delay (`recovery.resume_within_min`).
const K_RUNS: &str = "automation_runs/";
const K_SCRIPT: &str = "scripts/";
const K_SCENE: &str = "scenes/";
const MAX_TRACES: usize = 10;
/// HA's tag scanner event (`POST /api/events/tag_scanned`, mobile apps).
pub const EVENT_TAG_SCANNED: &str = "tag_scanned";
/// How long a conversation turn waits for matched automations to finish.
const SENTENCE_WAIT: Duration = Duration::from_secs(30);

struct AutoRuntime {
    /// Shared with the runs it starts (no copy per trigger).
    def: Arc<Automation>,
    listeners: Vec<JoinHandle<()>>,
    /// MQTT topics its triggers subscribed to: released when the runtime goes
    /// (automation edited, disabled, deleted).
    _topics: TriggerTopics,
    /// Active runs (for single/restart modes) with their retry state.
    runs: Vec<(JoinHandle<()>, Arc<RetryState>)>,
    queue: Arc<tokio::sync::Mutex<()>>,
}

struct ScriptRuntime {
    def: Script,
    /// Runs in flight (running or waiting in the queue).
    runs: Vec<AbortHandle>,
    queue: Arc<tokio::sync::Mutex<()>>,
    /// Runs past the queue; the entity is "on" while any is.
    active: Arc<AtomicUsize>,
}

/// MQTT topics subscribed for triggers (automations, `wait_for_trigger`),
/// unsubscribed when dropped: an aborted listener or script never leaks them.
#[derive(Default)]
pub(crate) struct TriggerTopics(Vec<String>);

impl TriggerTopics {
    pub(crate) fn add(&mut self, topic: &str) {
        crate::integrations::mqtt::add_trigger_topic(topic);
        self.0.push(topic.to_owned());
    }
}

impl Drop for TriggerTopics {
    fn drop(&mut self) {
        for t in self.0.drain(..) {
            crate::integrations::mqtt::remove_trigger_topic(&t);
        }
    }
}

pub struct Engine {
    pub(crate) hub: Arc<Hub>,
    me: Weak<Engine>,
    autos: Mutex<HashMap<String, AutoRuntime>>,
    scripts: Mutex<HashMap<String, ScriptRuntime>>,
    scenes: Mutex<HashMap<String, Scene>>,
    traces: Mutex<HashMap<String, VecDeque<SharedTrace>>>,
    pub blueprints: BlueprintStore,
}

/// Storage form of a blueprint instance: only id/alias/description/enabled and
/// `use_blueprint`; the rest is re-derived from the blueprint at load.
fn stored_automation(a: &Automation) -> Automation {
    if a.use_blueprint.is_none() {
        return a.clone();
    }
    Automation {
        triggers: vec![],
        conditions: vec![],
        actions: vec![],
        variables: Map::new(),
        trigger_variables: Map::new(),
        mode: Mode::default(),
        max: None,
        max_exceeded: None,
        ..a.clone()
    }
}

fn stored_script(s: &Script) -> Script {
    if s.use_blueprint.is_none() {
        return s.clone();
    }
    Script { sequence: vec![], fields: Map::new(), mode: Mode::default(), max: None, max_exceeded: None, ..s.clone() }
}

impl Engine {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            autos: Mutex::new(HashMap::new()),
            scripts: Mutex::new(HashMap::new()),
            scenes: Mutex::new(HashMap::new()),
            traces: Mutex::new(HashMap::new()),
            blueprints: BlueprintStore::new(hub.clone()),
            hub,
        })
    }

    fn arc(&self) -> Arc<Engine> {
        self.me.upgrade().expect("engine alive")
    }

    /// Load everything from storage, register entities/services, fire start triggers.
    pub async fn start(self: &Arc<Self>) -> Result<()> {
        self.register_services();
        for (_, s) in self.hub.storage.scan::<Scene>(K_SCENE)? {
            self.install_scene(s);
        }
        for (_, s) in self.hub.storage.scan::<Script>(K_SCRIPT)? {
            match self.resolve_script(&s) {
                Ok(r) => self.install_script(r),
                Err(e) => {
                    tracing::error!("script {}: {e:#}", s.id);
                    self.hub.notify_msg(
                        Msg::new("smart.notify.script_error.title"),
                        Msg::new("smart.notify.error.message").p("id", s.id.clone()).p("error", format!("{e:#}")),
                    );
                    self.install_script(s);
                }
            }
        }
        let autos: Vec<Automation> = self.hub.storage.scan::<Automation>(K_AUTO)?.into_iter().map(|(_, a)| a).collect();
        for a in autos {
            let id = a.id.clone();
            if let Err(e) = self.resolve(&a).and_then(|r| self.install(r)) {
                tracing::error!("automation {id}: {e:#}");
                self.hub.notify_msg(
                    Msg::new("smart.notify.automation_error.title"),
                    Msg::new("smart.notify.error.message").p("id", id.clone()).p("error", format!("{e:#}")),
                );
                if a.use_blueprint.is_some() {
                    // Keep it listed (and editable) even though it cannot run.
                    self.install_inert(a);
                }
            }
        }
        // Start triggers.
        let starts: Vec<String> = self
            .autos
            .lock()
            .values()
            .filter(|r| r.def.enabled && r.def.triggers.iter().any(|t| matches!(parse_trigger(t), Ok(Trigger::Start))))
            .map(|r| r.def.id.clone())
            .collect();
        for id in starts {
            self.trigger(&id, json!({ "platform": "homeassistant", "event": "start" }), Context::new(), false);
        }
        self.recover(Utc::now());
        Ok(())
    }

    /// After an outage: run missed time / sun triggers of automations that
    /// opted in (`recovery.catch_up_within_min`) and tell the user what was
    /// run and what was skipped.
    pub fn recover(&self, now: DateTime<Utc>) {
        let hub = &self.hub;
        let tz = hub.core_config().tz();
        // Runs cut off mid-delay (any restart, not only outages).
        let (resumed, dropped) = self.resume_saved(now);
        if !resumed.is_empty() || !dropped.is_empty() {
            tracing::info!("interrupted runs: resumed {resumed:?}, dropped {dropped:?}");
        }
        if !dropped.is_empty() {
            hub.notify_msg(Msg::new("smart.notify.interrupted.title"), Msg::new("smart.notify.interrupted.message").p("names", dropped.join(", ")));
        }
        let (from, now) = match super::recovery::outage(hub.previous_alive, now) {
            Ok(Some(w)) => w,
            Ok(None) => return,
            Err(gap) => {
                tracing::warn!("clock is {} min behind the last heartbeat: not catching up missed triggers", gap.num_minutes());
                hub.notify_msg(Msg::new("smart.notify.clock.title"), Msg::new("smart.notify.clock.message").p("min", gap.num_minutes()));
                return;
            }
        };
        let autos: Vec<Arc<Automation>> = self.autos.lock().values().map(|r| r.def.clone()).collect();
        let (mut ran, mut skipped) = (vec![], vec![]);
        let mut due = vec![];
        for a in autos.iter().filter(|a| a.enabled) {
            if let Some(data) = super::recovery::catch_up(hub, a, from, now) {
                due.push((data["scheduled"].as_str().unwrap_or_default().to_owned(), a.id.clone(), a.alias.clone(), data));
            } else if a
                .triggers
                .iter()
                .filter_map(|t| parse_trigger(t).ok())
                .any(|t| super::recovery::missed(hub, &t, &Value::Null, from, now).is_some_and(|(at, _)| a.last_triggered.is_none_or(|l| l < at)))
            {
                skipped.push(a.alias.clone());
            }
        }
        // Oldest first, so a later missed trigger has the last word; each late
        // call also yields to newer commands on its target (see Runner).
        due.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, id, alias, data) in due {
            ran.push(alias);
            self.trigger(&id, data, Context::new(), false);
        }
        let fmt = |t: DateTime<Utc>| t.with_timezone(&tz).format("%a %H:%M").to_string();
        tracing::info!("hub was off {} – {}: caught up {ran:?}, skipped {skipped:?}", fmt(from), fmt(now));
        if ran.is_empty() && skipped.is_empty() {
            return;
        }
        let mut msg = format!("The hub was off from about {} to {}.", fmt(from), fmt(now));
        if !ran.is_empty() {
            msg.push_str(&format!(" Ran missed automations: {}.", ran.join(", ")));
        }
        if !skipped.is_empty() {
            msg.push_str(&format!(
                " Missed and not run (catch-up off or too late): {}. Turn on \"Run missed triggers\" in an automation's Recovery settings to change that.",
                skipped.join(", ")
            ));
        }
        // English as before ("Mon 07:00"); the UI formats the times itself.
        let title = Msg::new("smart.notify.outage.title");
        let yes = |b: bool| if b { "yes" } else { "no" };
        let body = Msg::new("smart.notify.outage.message")
            .p("from", from.with_timezone(&tz).to_rfc3339())
            .p("to", now.with_timezone(&tz).to_rfc3339())
            .p("has_ran", yes(!ran.is_empty()))
            .p("ran", ran.join(", "))
            .p("has_skipped", yes(!skipped.is_empty()))
            .p("skipped", skipped.join(", "));
        let i18n = Some(crate::i18n::fields(&[("title", &title), ("message", &body)]));
        hub.notify_with(crate::core::notifications::NewNotification { title: title.en(), message: msg, source: "hub".into(), i18n, ..Default::default() });
    }

    // ------------------------------------------------------------------ CRUD

    pub fn list(&self) -> Vec<Automation> {
        let mut v: Vec<Automation> = self.autos.lock().values().map(|r| Automation::clone(&r.def)).collect();
        v.sort_by_key(|a| a.alias.to_lowercase());
        v
    }

    pub fn get(&self, id: &str) -> Option<Automation> {
        self.autos.lock().get(id).map(|r| Automation::clone(&r.def))
    }

    pub fn save(&self, mut a: Automation) -> Result<Automation> {
        if a.id.is_empty() {
            let base = slugify(if a.alias.is_empty() { "automation" } else { &a.alias });
            let taken = |id: &str| self.autos.lock().contains_key(id);
            a.id = if taken(&base) { (2..).map(|n| format!("{base}_{n}")).find(|c| !taken(c)).unwrap_or(base) } else { base };
        }
        if a.alias.is_empty() {
            a.alias = a.id.replace('_', " ");
        }
        if let Some(old) = self.get(&a.id) {
            a.last_triggered = a.last_triggered.or(old.last_triggered);
        }
        let a = self.resolve(&a)?;
        validate(&a)?;
        self.hub.storage.set(&format!("{K_AUTO}{}", a.id), &stored_automation(&a))?;
        self.install(a.clone())?;
        Ok(a)
    }

    /// Automations and scripts as stored (blueprint instances: their inputs, not the result).
    pub fn stored(&self) -> (Vec<Automation>, Vec<Script>) {
        (self.list().iter().map(stored_automation).collect(), self.scripts().iter().map(stored_script).collect())
    }

    /// Effective automation: blueprint instances are instantiated, others returned as is.
    pub fn resolve(&self, a: &Automation) -> Result<Automation> {
        let Some(ub) = &a.use_blueprint else { return Ok(a.clone()) };
        let bp = self.blueprints.get("automation", &ub.path).ok_or_else(|| anyhow!("blueprint automation/{} not found", ub.path))?;
        super::blueprint::instantiate_automation(Some(&self.hub), &bp, a)
    }

    pub fn resolve_script(&self, s: &Script) -> Result<Script> {
        let Some(ub) = &s.use_blueprint else { return Ok(s.clone()) };
        let bp = self.blueprints.get("script", &ub.path).ok_or_else(|| anyhow!("blueprint script/{} not found", ub.path))?;
        super::blueprint::instantiate_script(Some(&self.hub), &bp, s)
    }

    /// Ids of automations (domain "automation") or scripts using a blueprint.
    pub fn blueprint_users(&self, domain: &str, path: &str) -> Vec<String> {
        let uses = |u: &Option<super::blueprint::UseBlueprint>| u.as_ref().is_some_and(|u| u.path == path);
        let mut ids: Vec<String> = match domain {
            "automation" => self.autos.lock().values().filter(|r| uses(&r.def.use_blueprint)).map(|r| r.def.id.clone()).collect(),
            _ => self.scripts.lock().values().filter(|r| uses(&r.def.use_blueprint)).map(|r| r.def.id.clone()).collect(),
        };
        ids.sort();
        ids
    }

    /// Re-instantiate every user of a blueprint after it changed. Returns per-id errors.
    pub fn reload_blueprint_users(&self, domain: &str, path: &str) -> Vec<(String, String)> {
        let mut errors = vec![];
        for id in self.blueprint_users(domain, path) {
            let r = if domain == "automation" {
                match self.get(&id) {
                    Some(a) => self.resolve(&stored_automation(&a)).and_then(|r| self.install(r)).map_err(|e| (a, e)).map(|_| ()),
                    None => Ok(()),
                }
                .map_err(|(a, e)| {
                    self.install_inert(stored_automation(&a));
                    e
                })
            } else {
                match self.scripts().into_iter().find(|s| s.id == id) {
                    Some(s) => self.resolve_script(&stored_script(&s)).map(|r| self.install_script(r)),
                    None => Ok(()),
                }
            };
            if let Err(e) = r {
                errors.push((id, format!("{e:#}")));
            }
        }
        errors
    }

    /// List an automation without running it (blueprint missing / inputs invalid).
    fn install_inert(&self, a: Automation) {
        self.uninstall(&a.id);
        let entity_id = format!("automation.{}", slugify(&a.id));
        self.hub.services.set_owner(&entity_id, Arc::new(AutoOwner(self.me.clone())));
        self.hub.registry.get_or_create_entity("automation", Some(&a.id), &entity_id, None, None);
        let mut attrs = Map::new();
        attrs.insert("friendly_name".into(), json!(a.alias));
        attrs.insert("id".into(), json!(a.id));
        self.hub.set_state(&entity_id, "unavailable", attrs, Context::new());
        self.autos.lock().insert(
            a.id.clone(),
            AutoRuntime { def: Arc::new(a), listeners: vec![], _topics: TriggerTopics::default(), runs: vec![], queue: Arc::new(tokio::sync::Mutex::new(())) },
        );
    }

    pub fn delete(&self, id: &str) -> Result<bool> {
        let existed = self.hub.storage.delete(&format!("{K_AUTO}{id}"))?;
        self.uninstall(id);
        let eid = format!("automation.{}", slugify(id));
        self.hub.states.remove(&eid, Context::new());
        self.hub.services.remove_owner(&eid);
        self.traces.lock().remove(id);
        Ok(existed)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<Automation> {
        let mut a = self.get(id).ok_or_else(|| anyhow!("automation not found"))?;
        a.enabled = enabled;
        self.save(a)
    }

    pub fn traces(&self, id: &str) -> Vec<Trace> {
        self.traces.lock().get(id).map(|q| q.iter().rev().map(|t| t.lock().clone()).collect()).unwrap_or_default()
    }

    fn install(&self, a: Automation) -> Result<()> {
        validate(&a)?;
        self.uninstall(&a.id);
        let entity_id = format!("automation.{}", slugify(&a.id));
        let owner: Arc<dyn EntityOwner> = Arc::new(AutoOwner(self.me.clone()));
        self.hub.services.set_owner(&entity_id, owner);
        self.hub.registry.get_or_create_entity("automation", Some(&a.id), &entity_id, None, None);
        self.publish_entity(&a, 0);
        let (listeners, topics) = if a.enabled { self.spawn_listeners(&a) } else { Default::default() };
        self.autos
            .lock()
            .insert(a.id.clone(), AutoRuntime { def: Arc::new(a), listeners, _topics: topics, runs: vec![], queue: Arc::new(tokio::sync::Mutex::new(())) });
        Ok(())
    }

    fn uninstall(&self, id: &str) {
        let removed = self.autos.lock().remove(id);
        if let Some(r) = removed {
            for h in r.listeners.iter().chain(r.runs.iter().map(|(h, _)| h)) {
                h.abort();
            }
            // Dropping `r` releases its MQTT trigger topics.
        }
    }

    fn publish_entity(&self, a: &Automation, running: usize) {
        let entity_id = format!("automation.{}", slugify(&a.id));
        let mut attrs = Map::new();
        attrs.insert("friendly_name".into(), json!(a.alias));
        attrs.insert("id".into(), json!(a.id));
        attrs.insert("mode".into(), serde_json::to_value(&a.mode).unwrap_or(Value::Null));
        attrs.insert("last_triggered".into(), json!(a.last_triggered));
        attrs.insert("current".into(), json!(running));
        self.hub.set_state(&entity_id, if a.enabled { "on" } else { "off" }, attrs, Context::new());
    }

    // ------------------------------------------------------------------ triggers

    fn spawn_listeners(&self, a: &Automation) -> (Vec<JoinHandle<()>>, TriggerTopics) {
        let triggers: Vec<(usize, Trigger, Value)> =
            a.triggers.iter().enumerate().filter_map(|(i, t)| parse_trigger(t).ok().map(|p| (i, p, t.clone()))).collect();
        let mut handles = vec![];
        let mut topics = TriggerTopics::default();
        let id = a.id.clone();
        let has_bus = triggers.iter().any(|(_, t, _)| {
            matches!(
                t,
                Trigger::State { .. }
                    | Trigger::NumericState { .. }
                    | Trigger::Event { .. }
                    | Trigger::Webhook { .. }
                    | Trigger::Template { .. }
                    | Trigger::Mqtt { .. }
                    | Trigger::Zone { .. }
                    | Trigger::Tag { .. }
                    | Trigger::EntityEvent { .. }
            )
        });
        if has_bus {
            let eng = self.me.clone();
            let hub = self.hub.clone();
            let trig = triggers.clone();
            let id = id.clone();
            let rx = hub.bus.subscribe();
            let tvars = Map::from_iter(
                a.trigger_variables.iter().map(|(k, v)| (k.clone(), template::render_json(&self.hub, v, &Map::new()).unwrap_or_else(|_| v.clone()))),
            );
            handles.push(tokio::spawn(async move { bus_listener(eng, hub, id, trig, tvars, rx).await }));
        }
        for (idx, t, raw) in triggers {
            let user_id = raw.get("id").cloned().unwrap_or_else(|| json!(idx.to_string()));
            let eng = self.me.clone();
            let hub = self.hub.clone();
            let id = id.clone();
            match t {
                Trigger::Time { at } => handles.push(tokio::spawn(async move { time_listener(eng, hub, id, at, user_id).await })),
                Trigger::TimePattern { hours, minutes, seconds } => {
                    handles.push(tokio::spawn(async move { pattern_listener(eng, hub, id, (hours, minutes, seconds), user_id).await }))
                }
                Trigger::Sun { event, offset } => handles.push(tokio::spawn(async move { sun_listener(eng, hub, id, event, offset, user_id).await })),
                Trigger::Calendar { entity_id, event, offset } => {
                    handles.push(tokio::spawn(async move { calendar_listener(eng, hub, id, entity_id, event, offset, user_id).await }))
                }
                Trigger::Mqtt { topic, .. } => topics.add(&topic),
                _ => {}
            }
        }
        (handles, topics)
    }

    /// Run an automation. `skip_conditions` for manual triggers.
    pub fn trigger(&self, id: &str, trigger: Value, ctx: Context, skip_conditions: bool) {
        self.trigger_with(id, trigger, ctx, skip_conditions, None, None);
    }

    /// A manual run started by a person / token: its actions are authorized as `actor`
    /// (`None`: as the hub, like [`Self::trigger`]). From away without a fresh step-up, an
    /// automation whose actions unlock / disarm / open an entry is refused up front
    /// ([`crate::auth::actor::StepUpRequired`]).
    pub fn trigger_by(&self, id: &str, trigger: Value, ctx: Context, skip_conditions: bool, actor: Option<Arc<crate::auth::Actor>>) -> Result<()> {
        if let Some(a) = &actor {
            if a.step_up.is_some() {
                let actions = self.get(id).and_then(|d| self.resolve(&d).ok()).map(|d| d.actions).unwrap_or_default();
                if let Some(action) = self.first_step_up(&actions) {
                    a.require_step_up(&action)?;
                }
            }
        }
        self.trigger_with(id, trigger, ctx, skip_conditions, None, actor);
        Ok(())
    }

    /// [`Self::trigger`]; `done` gets the run's trace when it ends (dropped
    /// unsent when the run is skipped, e.g. single mode already running).
    fn trigger_with(
        &self,
        id: &str,
        trigger: Value,
        ctx: Context,
        skip_conditions: bool,
        done: Option<tokio::sync::oneshot::Sender<SharedTrace>>,
        actor: Option<Arc<crate::auth::Actor>>,
    ) {
        let eng = self.arc();
        let mut autos = self.autos.lock();
        let Some(rt) = autos.get_mut(id) else { return };
        if !rt.def.enabled && !skip_conditions {
            return;
        }
        let (def, queue) = (rt.def.clone(), rt.queue.clone());
        rt.runs.retain(|(h, _)| !h.is_finished());
        // A run that is only waiting to retry is stale once a newer trigger
        // arrives: cancel the retry (it ends as "superseded") in every mode,
        // so single mode does not drop the new run and queued/parallel do
        // not send the old command after the new one.
        rt.runs.retain(|(_, st)| !st.supersede());
        match admit(&def.mode, def.max_runs(), &mut rt.runs, |(h, _)| h.abort()) {
            Admit::Busy => {
                tracing::debug!("automation {id} already running (single mode), skipping");
                return;
            }
            Admit::Full => {
                log_dropped(
                    def.max_exceeded.as_deref(),
                    &format!("automation {id} ({}): already running {} times (max), trigger dropped", def.alias, def.max_runs()),
                );
                return;
            }
            Admit::Run => {}
        }
        let id2 = id.to_owned();
        let st = Arc::new(RetryState::default());
        let st2 = st.clone();
        let handle = tokio::spawn(async move {
            let _guard = if def.mode == Mode::Queued { Some(queue.lock().await) } else { None };
            let trace = eng.execute(&id2, def, trigger, ctx, skip_conditions, st2, None, actor).await;
            if let Some(tx) = done {
                let _ = tx.send(trace);
            }
        });
        rt.runs.push((handle, st));
    }

    /// Conversation triggers: run every enabled automation with a sentence
    /// matching `text` and return the reply (the first
    /// `set_conversation_response`, else "Done"). `None` when nothing
    /// matches, so the caller goes on to the intent engine / AI agent.
    /// Also returns the entity ids of the automations run.
    pub async fn handle_sentence(&self, text: &str, ctx: Context, device_id: Option<&str>) -> Option<(String, Vec<String>)> {
        let matched: Vec<(String, Value)> = {
            let autos = self.autos.lock();
            let mut ids: Vec<&String> = autos.keys().collect();
            ids.sort();
            ids.into_iter()
                .filter_map(|id| {
                    let def = &autos[id].def;
                    if !def.enabled {
                        return None;
                    }
                    def.triggers.iter().enumerate().find_map(|(idx, raw)| {
                        let Ok(Trigger::Conversation { sentences }) = parse_trigger(raw) else { return None };
                        sentences.iter().find_map(|s| s.matches(text).map(|slots| (s, slots))).map(|(s, slots)| {
                            let details: Map<String, Value> = slots.iter().map(|(k, v)| (k.clone(), json!({ "name": k, "text": v, "value": v }))).collect();
                            let v = json!({
                                "platform": "conversation", "id": raw.get("id").cloned().unwrap_or_else(|| json!(idx.to_string())), "idx": idx.to_string(),
                                "sentence": text, "slots": slots, "details": details, "device_id": device_id, "matched": s.template,
                                "description": format!("sentence \"{}\"", s.template),
                            });
                            (id.clone(), v)
                        })
                    })
                })
                .collect()
        };
        if matched.is_empty() {
            return None;
        }
        let ran: Vec<String> = matched.iter().map(|(id, _)| format!("automation.{}", slugify(id))).collect();
        let waits: Vec<_> = matched
            .into_iter()
            .map(|(id, v)| {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.trigger_with(&id, v, ctx.child(), false, Some(tx), None);
                rx
            })
            .collect();
        let runs = tokio::time::timeout(SENTENCE_WAIT, futures::future::join_all(waits)).await.unwrap_or_default();
        let reply = runs.into_iter().filter_map(Result::ok).find_map(|t| t.lock().conversation_response.clone()).filter(|r| !r.is_null());
        let reply = match reply {
            Some(Value::String(s)) => s,
            Some(other) => other.to_string(),
            None => "Done".into(),
        };
        Some((reply, ran))
    }

    /// Continue a run saved before a restart, at its due time.
    fn resume(&self, def: Arc<Automation>, saved: SavedRun) {
        let eng = self.arc();
        let id = def.id.clone();
        let st = Arc::new(RetryState::default());
        let st2 = st.clone();
        let handle = tokio::spawn(async move {
            // Still waiting: keep it saved in case the hub stops again.
            let key = format!("{K_RUNS}{}", ulid::Ulid::new());
            let hub = eng.hub.clone();
            let _ = hub.storage.set(&key, &saved);
            let guard = SavedGuard::new(hub, key);
            sleep_until(saved.resume_at).await;
            guard.finish();
            let trigger = saved.trigger.clone();
            eng.execute(&def.id.clone(), def, trigger, Context::new(), true, st2, Some(saved), None).await;
        });
        if let Some(rt) = self.autos.lock().get_mut(&id) {
            rt.runs.push((handle, st));
        }
    }

    /// Saved runs → (resumed, dropped) aliases. Each saved run is used once.
    fn resume_saved(&self, now: DateTime<Utc>) -> (Vec<String>, Vec<String>) {
        let (mut resumed, mut dropped) = (vec![], vec![]);
        let saved = self.hub.storage.scan::<SavedRun>(K_RUNS).unwrap_or_default();
        for (key, run) in saved {
            let _ = self.hub.storage.delete(&key);
            let Some(def) = self.get(&run.automation) else { continue };
            let unchanged = serde_json::to_string(&def.actions).ok().as_deref() == Some(run.actions.as_str());
            let window = chrono::Duration::minutes(def.recovery.resume_within_min as i64);
            if def.enabled && unchanged && def.recovery.resume_within_min > 0 && now - run.resume_at <= window {
                resumed.push(def.alias.clone());
                self.resume(Arc::new(def), run);
            } else {
                dropped.push(def.alias.clone());
            }
        }
        (resumed, dropped)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(
        &self,
        id: &str,
        def: Arc<Automation>,
        trigger: Value,
        ctx: Context,
        skip_conditions: bool,
        retry_state: Arc<RetryState>,
        resume: Option<SavedRun>,
        actor: Option<Arc<crate::auth::Actor>>,
    ) -> SharedTrace {
        let hub = self.hub.clone();
        let trace = Arc::new(Mutex::new(Trace::new(trigger.clone())));
        if let Some(r) = resume {
            trace.lock().steps.push(super::actions::TraceStep {
                path: "resume".into(),
                at: Utc::now(),
                result: json!({ "resumed_at_action": r.index, "was_due": r.resume_at }),
                error: None,
                changed: None,
            });
            self.run_actions(id, def, trigger, ctx, retry_state, trace.clone(), r.vars, r.index, None).await;
            return trace;
        }
        let mut vars: Map<String, Value> = Map::new();
        vars.insert("trigger".into(), trigger.clone());
        vars.insert("this".into(), json!({ "entity_id": format!("automation.{}", slugify(id)), "id": id }));
        for (k, v) in def.trigger_variables.iter().chain(def.variables.iter()) {
            match template::render_json(&hub, v, &vars) {
                Ok(r) => {
                    vars.insert(k.clone(), r);
                }
                Err(e) => tracing::warn!("automation {id} variable {k}: {e:#}"),
            }
        }
        trace.lock().variables = vars.iter().filter(|(k, _)| !matches!(k.as_str(), "trigger" | "this")).map(|(k, v)| (k.clone(), v.clone())).collect();
        if !skip_conditions {
            match conditions::check_all(&hub, &def.conditions, &vars) {
                Ok(true) => {}
                Ok(false) => {
                    trace.lock().outcome = "conditions_failed".into();
                    self.store_trace(id, trace.clone(), true);
                    return trace;
                }
                Err(e) => {
                    let mut t = trace.lock();
                    t.outcome = "error".into();
                    t.error = Some(format!("condition: {e:#}"));
                    drop(t);
                    self.store_trace(id, trace.clone(), true);
                    return trace;
                }
            }
        }
        self.run_actions(id, def, trigger, ctx, retry_state, trace.clone(), vars, 0, actor).await;
        trace
    }

    /// Run the actions from `start` (0, or after a resumed delay) and record the outcome.
    #[allow(clippy::too_many_arguments)]
    async fn run_actions(
        &self,
        id: &str,
        def: Arc<Automation>,
        trigger: Value,
        ctx: Context,
        retry_state: Arc<RetryState>,
        trace: SharedTrace,
        mut vars: Map<String, Value>,
        start: usize,
        actor: Option<Arc<crate::auth::Actor>>,
    ) {
        let hub = self.hub.clone();
        // Mark triggered.
        let now = Utc::now();
        let updated = {
            let mut autos = self.autos.lock();
            autos.get_mut(id).map(|r| {
                Arc::make_mut(&mut r.def).last_triggered = Some(now);
                (r.def.clone(), r.runs.iter().filter(|(h, _)| !h.is_finished()).count())
            })
        };
        if let Some((d, running)) = updated {
            // No disk sync per trigger: the next synced commit (at most a
            // minute) or the clean shutdown writes it out.
            let _ = hub.storage.set_lazy(&format!("{K_AUTO}{id}"), &stored_automation(&d));
            self.publish_entity(&d, running.max(1));
        }
        let source =
            trigger.get("description").and_then(Value::as_str).unwrap_or_else(|| trigger.get("platform").and_then(Value::as_str).unwrap_or("")).to_owned();
        let run_ctx = ctx.child();
        hub.bus.fire(Event::new(
            EVENT_AUTOMATION_TRIGGERED,
            json!({ "name": def.alias, "entity_id": format!("automation.{}", slugify(id)), "source": source }),
            run_ctx.clone(),
        ));
        self.store_trace(id, trace.clone(), false);
        // A caught-up trigger is late: its calls yield to newer commands.
        let stale_since = trigger
            .get("catch_up")
            .and_then(Value::as_bool)
            .filter(|c| *c)
            .and_then(|_| serde_json::from_value::<DateTime<Utc>>(trigger["scheduled"].clone()).ok());
        let run_id = trace.lock().run_id.clone();
        // A caller's run is not saved for resuming: after a restart it would go on as the hub.
        let checkpoint = (def.recovery.resume_within_min > 0 && actor.is_none()).then(|| {
            let mut base = Map::new();
            base.insert("automation".into(), json!(id));
            base.insert("actions".into(), json!(serde_json::to_string(&def.actions).unwrap_or_default()));
            base.insert("trigger".into(), trigger.clone());
            Checkpoint { key: format!("{K_RUNS}{run_id}"), base }
        });
        let runner = Runner { retry: def.recovery.retry(), retry_state, stale_since, checkpoint, actor, ..Runner::new(hub.clone(), trace.clone(), run_ctx) };
        let result = runner.run_from(&def.actions, &mut vars, "action", start).await;
        {
            let mut t = trace.lock();
            t.finished = Some(Utc::now());
            match result {
                Ok(Flow::Continue) => t.outcome = "finished".into(),
                Ok(Flow::Stop) => t.outcome = "stopped".into(),
                Err(e) if e.downcast_ref::<Superseded>().is_some() => {
                    t.outcome = "superseded".into();
                    t.error = Some(format!("{e:#}"));
                }
                Err(e) => {
                    tracing::warn!("automation {} failed: {e:#}", def.alias);
                    t.outcome = "error".into();
                    t.error = Some(format!("{e:#}"));
                }
            }
        }
        if let Some(d) = self.get(id) {
            let running = self.autos.lock().get(id).map(|r| r.runs.iter().filter(|(h, _)| !h.is_finished()).count().saturating_sub(1)).unwrap_or(0);
            self.publish_entity(&d, running);
        }
    }

    fn store_trace(&self, id: &str, trace: SharedTrace, finish: bool) {
        if finish {
            trace.lock().finished = Some(Utc::now());
        }
        let mut traces = self.traces.lock();
        let q = traces.entry(id.to_owned()).or_default();
        if !q.iter().any(|t| Arc::ptr_eq(t, &trace)) {
            q.push_back(trace);
            while q.len() > MAX_TRACES {
                q.pop_front();
            }
        }
    }
}

/// Aborts the task when dropped (a plain `JoinHandle` detaches it).
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Whether a new run of an automation / script may start (HA `mode` / `max`).
#[derive(Debug, PartialEq)]
enum Admit {
    Run,
    /// Single mode, already running.
    Busy,
    /// Queued / parallel at `max`.
    Full,
}

/// Run-mode rule shared by automations and scripts. `runs` holds the runs in
/// flight (finished ones removed); restart mode stops them all via `stop`.
fn admit<T>(mode: &Mode, max: usize, runs: &mut Vec<T>, stop: impl FnMut(T)) -> Admit {
    match mode {
        Mode::Single if !runs.is_empty() => Admit::Busy,
        Mode::Restart => {
            runs.drain(..).for_each(stop);
            Admit::Run
        }
        Mode::Queued | Mode::Parallel if runs.len() >= max => Admit::Full,
        _ => Admit::Run,
    }
}

/// Log a dropped trigger / ignored call at the HA `max_exceeded` level (default warning).
fn log_dropped(level: Option<&str>, msg: &str) {
    let level = level.unwrap_or("warning").to_ascii_lowercase();
    match level.as_str() {
        "silent" => {}
        "notset" | "debug" => tracing::debug!("{msg}"),
        "info" => tracing::info!("{msg}"),
        "error" | "critical" | "fatal" => tracing::error!("{msg}"),
        _ => tracing::warn!("{msg}"),
    }
}
