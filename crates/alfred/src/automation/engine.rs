//! Automation engine: trigger listeners, run modes, traces, scripts & scenes.

use super::actions::{Checkpoint, Flow, RetryState, Runner, SavedGuard, SavedRun, SharedTrace, Superseded, Trace};
use super::blueprint::BlueprintStore;
use super::conditions;
use super::model::*;
use crate::core::bus::recv;
use crate::core::{slugify, Context, EntityOwner, Event, Hub, ServiceCall, State, Target, EVENT_AUTOMATION_TRIGGERED, EVENT_MQTT_MESSAGE, EVENT_STATE_CHANGED, EVENT_WEBHOOK};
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
                    self.hub.notify_msg(Msg::new("smart.notify.script_error.title"), Msg::new("smart.notify.error.message").p("id", s.id.clone()).p("error", format!("{e:#}")));
                    self.install_script(s);
                }
            }
        }
        let autos: Vec<Automation> = self.hub.storage.scan::<Automation>(K_AUTO)?.into_iter().map(|(_, a)| a).collect();
        for a in autos {
            let id = a.id.clone();
            if let Err(e) = self.resolve(&a).and_then(|r| self.install(r)) {
                tracing::error!("automation {id}: {e:#}");
                self.hub.notify_msg(Msg::new("smart.notify.automation_error.title"), Msg::new("smart.notify.error.message").p("id", id.clone()).p("error", format!("{e:#}")));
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
            } else if a.triggers.iter().filter_map(|t| parse_trigger(t).ok()).any(|t| super::recovery::missed(hub, &t, &Value::Null, from, now).is_some_and(|(at, _)| a.last_triggered.is_none_or(|l| l < at))) {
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
            msg.push_str(&format!(" Missed and not run (catch-up off or too late): {}. Turn on \"Run missed triggers\" in an automation's Recovery settings to change that.", skipped.join(", ")));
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
        self.autos.lock().insert(a.id.clone(), AutoRuntime { def: Arc::new(a), listeners: vec![], _topics: TriggerTopics::default(), runs: vec![], queue: Arc::new(tokio::sync::Mutex::new(())) });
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
        self.autos.lock().insert(a.id.clone(), AutoRuntime { def: Arc::new(a), listeners, _topics: topics, runs: vec![], queue: Arc::new(tokio::sync::Mutex::new(())) });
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
        let triggers: Vec<(usize, Trigger, Value)> = a.triggers.iter().enumerate().filter_map(|(i, t)| parse_trigger(t).ok().map(|p| (i, p, t.clone()))).collect();
        let mut handles = vec![];
        let mut topics = TriggerTopics::default();
        let id = a.id.clone();
        let has_bus = triggers.iter().any(|(_, t, _)| matches!(t, Trigger::State { .. } | Trigger::NumericState { .. } | Trigger::Event { .. } | Trigger::Webhook { .. } | Trigger::Template { .. } | Trigger::Mqtt { .. } | Trigger::Zone { .. } | Trigger::Tag { .. } | Trigger::EntityEvent { .. }));
        if has_bus {
            let eng = self.me.clone();
            let hub = self.hub.clone();
            let trig = triggers.clone();
            let id = id.clone();
            let rx = hub.bus.subscribe();
            let tvars = Map::from_iter(a.trigger_variables.iter().map(|(k, v)| (k.clone(), template::render_json(&self.hub, v, &Map::new()).unwrap_or_else(|_| v.clone()))));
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
                Trigger::Calendar { entity_id, event, offset } => handles.push(tokio::spawn(async move { calendar_listener(eng, hub, id, entity_id, event, offset, user_id).await })),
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
    fn trigger_with(&self, id: &str, trigger: Value, ctx: Context, skip_conditions: bool, done: Option<tokio::sync::oneshot::Sender<SharedTrace>>, actor: Option<Arc<crate::auth::Actor>>) {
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
                log_dropped(def.max_exceeded.as_deref(), &format!("automation {id} ({}): already running {} times (max), trigger dropped", def.alias, def.max_runs()));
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
    async fn execute(&self, id: &str, def: Arc<Automation>, trigger: Value, ctx: Context, skip_conditions: bool, retry_state: Arc<RetryState>, resume: Option<SavedRun>, actor: Option<Arc<crate::auth::Actor>>) -> SharedTrace {
        let hub = self.hub.clone();
        let trace = Arc::new(Mutex::new(Trace::new(trigger.clone())));
        if let Some(r) = resume {
            trace.lock().steps.push(super::actions::TraceStep { path: "resume".into(), at: Utc::now(), result: json!({ "resumed_at_action": r.index, "was_due": r.resume_at }), error: None, changed: None });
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
    async fn run_actions(&self, id: &str, def: Arc<Automation>, trigger: Value, ctx: Context, retry_state: Arc<RetryState>, trace: SharedTrace, mut vars: Map<String, Value>, start: usize, actor: Option<Arc<crate::auth::Actor>>) {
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
        let source = trigger.get("description").and_then(Value::as_str).unwrap_or_else(|| trigger.get("platform").and_then(Value::as_str).unwrap_or("")).to_owned();
        let run_ctx = ctx.child();
        hub.bus.fire(Event::new(
            EVENT_AUTOMATION_TRIGGERED,
            json!({ "name": def.alias, "entity_id": format!("automation.{}", slugify(id)), "source": source }),
            run_ctx.clone(),
        ));
        self.store_trace(id, trace.clone(), false);
        // A caught-up trigger is late: its calls yield to newer commands.
        let stale_since = trigger.get("catch_up").and_then(Value::as_bool).filter(|c| *c).and_then(|_| serde_json::from_value::<DateTime<Utc>>(trigger["scheduled"].clone()).ok());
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

    // ------------------------------------------------------------------ scripts

    pub fn scripts(&self) -> Vec<Script> {
        let mut v: Vec<Script> = self.scripts.lock().values().map(|r| r.def.clone()).collect();
        v.sort_by(|a, b| a.alias.cmp(&b.alias));
        v
    }

    pub fn save_script(&self, mut s: Script) -> Result<Script> {
        if s.id.is_empty() {
            s.id = slugify(if s.alias.is_empty() { "script" } else { &s.alias });
        }
        s.id = slugify(&s.id);
        if s.alias.is_empty() {
            s.alias = s.id.replace('_', " ");
        }
        let s = self.resolve_script(&s)?;
        validate_run_limits(s.max, s.max_exceeded.as_deref())?;
        validate_actions(&s.sequence, "step")?;
        self.hub.storage.set(&format!("{K_SCRIPT}{}", s.id), &stored_script(&s))?;
        self.install_script(s.clone());
        Ok(s)
    }

    pub fn delete_script(&self, id: &str) -> Result<bool> {
        let existed = self.hub.storage.delete(&format!("{K_SCRIPT}{id}"))?;
        if let Some(mut rt) = self.scripts.lock().remove(id) {
            rt.stop();
        }
        self.hub.services.unregister("script", id);
        self.hub.states.remove(&format!("script.{id}"), Context::new());
        Ok(existed)
    }

    fn install_script(&self, s: Script) {
        let entity_id = format!("script.{}", s.id);
        self.hub.services.set_owner(&entity_id, Arc::new(ScriptOwner(self.me.clone())));
        self.hub.registry.get_or_create_entity("script", Some(&s.id), &entity_id, None, None);
        let mut attrs = Map::new();
        attrs.insert("friendly_name".into(), json!(s.alias));
        if let Some(i) = &s.icon {
            attrs.insert("icon".into(), json!(i));
        }
        attrs.insert("fields".into(), Value::Object(s.fields.clone()));
        self.hub.set_state(&entity_id, "off", attrs, Context::new());
        // `script.<id>` service with fields as variables.
        let me = self.me.clone();
        let sid = s.id.clone();
        self.hub.services.register(
            // Scripts are member-callable (their steps' targets are checked); one named
            // `reload` keeps that name's configure level.
            crate::core::ServiceDesc { domain: "script".into(), service: s.id.clone(), name: s.alias.clone(), description: s.description.clone(), fields: s.fields.clone(), access: crate::core::services::unregistered_access("script", &s.id) },
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                let sid = sid.clone();
                Box::pin(async move {
                    let eng = me.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
                    eng.run_script_by(&sid, call.data, call.context, true, call.actor).await
                })
            }),
        );
        let mut scripts = self.scripts.lock();
        if let Some(mut rt) = scripts.remove(&s.id) {
            rt.stop();
        }
        scripts.insert(s.id.clone(), ScriptRuntime { def: s, runs: vec![], queue: Arc::default(), active: Arc::default() });
    }

    /// Run a script. `wait` = await completion (service call) vs fire-and-forget (turn_on).
    /// Follows the script's `mode` / `max` like automations: a call ignored by
    /// single mode or `max` is logged (at `max_exceeded`) and returns null; a run
    /// stopped by restart mode or `script.turn_off` returns null to a waiting caller.
    pub async fn run_script(&self, id: &str, vars_in: Map<String, Value>, ctx: Context, wait: bool) -> Result<Value> {
        self.run_script_by(id, vars_in, ctx, wait, None).await
    }

    /// [`Self::run_script`] started by a person / token: every step is authorized as
    /// `actor` (nested scripts and scenes too); a refused step stops the run with its
    /// error. From away without a fresh step-up, a script that unlocks / disarms / opens
    /// an entry is refused before it starts.
    pub async fn run_script_by(&self, id: &str, vars_in: Map<String, Value>, ctx: Context, wait: bool, actor: Option<Arc<crate::auth::Actor>>) -> Result<Value> {
        if let Some(a) = actor.as_ref().filter(|a| a.step_up.is_some()) {
            let seq = self.scripts.lock().get(id).map(|r| r.def.clone()).and_then(|d| self.resolve_script(&d).ok()).map(|d| d.sequence).unwrap_or_default();
            if let Some(action) = self.first_step_up(&seq) {
                a.require_step_up(&action)?;
            }
        }
        let eng = self.arc();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = {
            let mut scripts = self.scripts.lock();
            let rt = scripts.get_mut(id).ok_or_else(|| anyhow!("script {id} not found"))?;
            rt.runs.retain(|h| !h.is_finished());
            let s = rt.def.clone();
            match admit(&s.mode, s.max_runs(), &mut rt.runs, |h| h.abort()) {
                Admit::Busy => {
                    log_dropped(s.max_exceeded.as_deref(), &format!("script {id} ({}): already running (single mode), call ignored", s.alias));
                    return Ok(Value::Null);
                }
                Admit::Full => {
                    log_dropped(s.max_exceeded.as_deref(), &format!("script {id} ({}): already running {} times (max), call ignored", s.alias, s.max_runs()));
                    return Ok(Value::Null);
                }
                Admit::Run => {}
            }
            let (queue, active) = (rt.queue.clone(), rt.active.clone());
            let id2 = id.to_owned();
            let h = tokio::spawn(async move {
                let _turn = if s.mode == Mode::Queued { Some(queue.lock().await) } else { None };
                let r = eng.execute_script(&id2, s, vars_in, ctx, active, actor).await;
                if !wait {
                    if let Err(e) = &r {
                        tracing::warn!("script {id2} failed: {e:#}");
                    }
                }
                let _ = tx.send(r);
            });
            rt.runs.push(h.abort_handle());
            h
        };
        if !wait {
            return Ok(Value::Null);
        }
        // A caller that stops waiting (its own run was stopped) stops this run too.
        let _stop = AbortOnDrop(handle);
        rx.await.unwrap_or(Ok(Value::Null))
    }

    /// One script run (past its queue turn).
    async fn execute_script(&self, id: &str, s: Script, vars_in: Map<String, Value>, ctx: Context, active: Arc<AtomicUsize>, actor: Option<Arc<crate::auth::Actor>>) -> Result<Value> {
        let hub = self.hub.clone();
        let entity_id = format!("script.{id}");
        let _running = ScriptRunning::start(hub.clone(), entity_id.clone(), ctx.clone(), active);
        let trace = Arc::new(Mutex::new(Trace::new(json!({ "platform": "script" }))));
        self.store_trace(&entity_id, trace.clone(), false);
        trace.lock().variables = vars_in.clone();
        let mut vars = vars_in;
        let runner = Runner { actor, ..Runner::new(hub, trace.clone(), ctx.child()) };
        let r = runner.run(&s.sequence, &mut vars, "sequence").await;
        {
            let mut t = trace.lock();
            t.finished = Some(Utc::now());
            t.outcome = if r.is_ok() { "finished".into() } else { "error".into() };
            if let Err(e) = &r {
                t.error = Some(format!("{e:#}"));
            }
        }
        r.map(|_| vars.get("response").cloned().unwrap_or(Value::Null))
    }

    // ------------------------------------------------------------------ scenes

    pub fn scenes(&self) -> Vec<Scene> {
        let mut v: Vec<Scene> = self.scenes.lock().values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn save_scene(&self, mut s: Scene) -> Result<Scene> {
        if s.id.is_empty() {
            s.id = slugify(&s.name);
        }
        s.id = slugify(&s.id);
        self.hub.storage.set(&format!("{K_SCENE}{}", s.id), &s)?;
        self.install_scene(s.clone());
        Ok(s)
    }

    pub fn delete_scene(&self, id: &str) -> Result<bool> {
        let existed = self.hub.storage.delete(&format!("{K_SCENE}{id}"))?;
        self.scenes.lock().remove(id);
        self.hub.states.remove(&format!("scene.{id}"), Context::new());
        Ok(existed)
    }

    fn install_scene(&self, s: Scene) {
        let entity_id = format!("scene.{}", s.id);
        self.hub.services.set_owner(&entity_id, Arc::new(SceneOwner(self.me.clone())));
        self.hub.registry.get_or_create_entity("scene", Some(&s.id), &entity_id, None, None);
        let prev = self.hub.states.get(&entity_id).map(|st| st.state).unwrap_or_else(|| "unknown".into());
        let mut attrs = Map::new();
        attrs.insert("friendly_name".into(), json!(s.name));
        attrs.insert("entity_id".into(), json!(s.entities.keys().collect::<Vec<_>>()));
        if let Some(i) = &s.icon {
            attrs.insert("icon".into(), json!(i));
        }
        self.hub.set_state(&entity_id, &prev, attrs, Context::new());
        self.scenes.lock().insert(s.id.clone(), s);
    }

    pub async fn activate_scene(&self, id: &str, ctx: Context) -> Result<()> {
        self.activate_scene_by(id, ctx, None).await
    }

    /// [`Self::activate_scene`] for a caller: the whole scene is checked first (every
    /// entity's call, step-up from away), so a refused entity applies nothing.
    pub async fn activate_scene_by(&self, id: &str, ctx: Context, actor: Option<Arc<crate::auth::Actor>>) -> Result<()> {
        let s = self.scenes.lock().get(id).cloned().ok_or_else(|| anyhow!("scene {id} not found"))?;
        if let Some(a) = &actor {
            check_scene_calls(&self.hub, &s.entities, a)?;
        }
        apply_scene_states_by(&self.hub, &s.entities, ctx.clone(), actor).await;
        let eid = format!("scene.{id}");
        if let Some(st) = self.hub.states.get(&eid) {
            self.hub.set_state(&eid, &Utc::now().to_rfc3339(), st.attributes, ctx);
        }
        Ok(())
    }

    /// Snapshot current states of `entity_ids` into a new/updated scene.
    pub fn snapshot_scene(&self, id: &str, name: &str, entity_ids: &[String]) -> Result<Scene> {
        let mut entities = Map::new();
        for e in entity_ids {
            if let Some(s) = self.hub.states.get(e) {
                let mut v = Map::new();
                v.insert("state".into(), json!(s.state));
                for k in ["brightness", "color_temp_kelvin", "rgb_color", "percentage", "current_position", "temperature", "hvac_mode", "volume_level", "gradient", "gradient_mode"] {
                    if let Some(a) = s.attributes.get(k) {
                        v.insert(k.into(), a.clone());
                    }
                }
                entities.insert(e.clone(), Value::Object(v));
            }
        }
        self.save_scene(Scene { id: id.to_owned(), name: name.to_owned(), icon: None, entities })
    }

    fn register_services(&self) {
        let me = self.me.clone();
        // Snapshots any entity's state into a scene anyone may later apply: sensitive.
        self.hub.register_service_access(
            crate::core::Access::Sensitive,
            "scene",
            "create",
            "Create scene",
            "Snapshot entities into a scene",
            json!({"scene_id": {"required": true}, "snapshot_entities": {"description": "entity ids"}}),
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                Box::pin(async move {
                    let eng = me.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
                    let id = call.get_str("scene_id").ok_or_else(|| anyhow!("scene_id required"))?.to_owned();
                    let ents = crate::core::value_to_list(call.data.get("snapshot_entities").unwrap_or(&Value::Null));
                    let s = eng.snapshot_scene(&id, &id.replace('_', " "), &ents)?;
                    Ok(json!({ "scene": s.id }))
                })
            }),
        );
        let me = self.me.clone();
        self.hub.register_service(
            "scene",
            "apply",
            "Apply states",
            "Apply entity states without saving a scene",
            json!({"entities": {"required": true}}),
            Arc::new(move |hub, call: ServiceCall| {
                let _ = &me;
                Box::pin(async move {
                    let ents = call.data.get("entities").and_then(Value::as_object).cloned().ok_or_else(|| anyhow!("entities required"))?;
                    if let Some(a) = &call.actor {
                        check_scene_calls(&hub, &ents, a)?;
                    }
                    apply_scene_states_by(&hub, &ents, call.context, call.actor).await;
                    Ok(Value::Null)
                })
            }),
        );
    }
}

/// One service call of a scene: `(domain, service, entity, data)`.
pub type SceneCall = (String, String, String, Map<String, Value>);

/// The service calls that bring `eid` to `desired` (a state string / bool, or
/// `{state, ...attributes}`), in order. Empty: nothing to do for it.
pub fn scene_entity_calls(hub: &Hub, eid: &str, desired: &Value) -> Vec<SceneCall> {
    let (state, mut data) = match desired {
        Value::Object(o) => {
            let mut d = o.clone();
            let st = d.remove("state").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()));
            (st, d)
        }
        Value::String(s) => (Some(s.clone()), Map::new()),
        Value::Bool(b) => (Some(if *b { "on" } else { "off" }.into()), Map::new()),
        other => (Some(other.to_string()), Map::new()),
    };
    let Some((domain, _)) = crate::core::split_entity_id(eid) else { return vec![] };
    let call = |service: &str, d: Map<String, Value>| (domain.to_owned(), service.to_owned(), eid.to_owned(), d);
    let st = state.unwrap_or_default();
    if domain == "media_player" && st == "playing" && data.get("media_content_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
        return media_scene_calls(eid, &data);
    }
    let svc: Option<(&str, Map<String, Value>)> = match (domain, st.as_str()) {
        ("cover", "open") if data.contains_key("current_position") => {
            let mut d = Map::new();
            d.insert("position".into(), data.remove("current_position").unwrap_or(json!(100)));
            Some(("set_cover_position", d))
        }
        ("cover", "open") => Some(("open_cover", Map::new())),
        ("cover", "closed") => Some(("close_cover", Map::new())),
        ("lock", "locked") => Some(("lock", Map::new())),
        ("lock", "unlocked") => Some(("unlock", Map::new())),
        ("climate", mode) => {
            let mut d = Map::new();
            d.insert("hvac_mode".into(), json!(mode));
            if let Some(t) = data.remove("temperature") {
                d.insert("temperature".into(), t);
                Some(("set_temperature", d))
            } else {
                Some(("set_hvac_mode", d))
            }
        }
        ("input_number" | "number", v) => Some(("set_value", Map::from_iter([("value".to_owned(), json!(v.parse::<f64>().unwrap_or(0.0)))]))),
        ("input_select" | "select", v) => Some(("select_option", Map::from_iter([("option".to_owned(), json!(v))]))),
        ("input_text", v) => Some(("set_value", Map::from_iter([("value".to_owned(), json!(v))]))),
        ("media_player", "playing") => Some(("media_play", data.clone())),
        ("media_player", "paused") => Some(("media_pause", Map::new())),
        ("light", "on") if gradient_capable(hub, eid) && data.get("gradient").and_then(Value::as_array).is_some_and(|g| g.len() >= 2) => {
            return gradient_scene_calls(hub, eid, data);
        }
        (_, "on") => {
            data.retain(|k, _| matches!(k.as_str(), "brightness" | "color_temp_kelvin" | "rgb_color" | "percentage" | "brightness_pct" | "transition" | "effect"));
            Some(("turn_on", data))
        }
        (_, "off") => Some(("turn_off", Map::new())),
        _ => None,
    };
    svc.map(|(service, d)| vec![call(service, d)]).unwrap_or_default()
}

/// Every call a scene makes ([`scene_entity_calls`] per entity).
pub fn scene_calls(hub: &Hub, entities: &Map<String, Value>) -> Vec<SceneCall> {
    entities.iter().flat_map(|(eid, desired)| scene_entity_calls(hub, eid, desired)).collect()
}

/// Translate desired states into service calls (as the hub).
pub async fn apply_scene_states(hub: &Arc<Hub>, entities: &Map<String, Value>, ctx: Context) {
    apply_scene_states_by(hub, entities, ctx, None).await
}

/// [`apply_scene_states`] for a caller: every call is authorized as `actor`
/// (callers check the whole scene first with [`check_scene_calls`], so nothing applies
/// partly). Entities run concurrently, an entity's calls in order; failures are logged.
pub async fn apply_scene_states_by(hub: &Arc<Hub>, entities: &Map<String, Value>, ctx: Context, actor: Option<Arc<crate::auth::Actor>>) {
    let futs = entities.iter().map(|(eid, desired)| {
        let (hub, ctx, actor) = (hub.clone(), ctx.clone(), actor.clone());
        let calls = scene_entity_calls(&hub, eid, desired);
        async move {
            for (domain, service, eid, d) in calls {
                if let Err(e) = hub.call_service_by(actor.as_ref(), &domain, &service, Target::entities([eid.clone()]), d, ctx.clone()).await {
                    tracing::warn!("scene: {eid} → {domain}.{service}: {e:#}");
                }
            }
        }
    });
    futures::future::join_all(futs).await;
}

/// May `actor` apply every call of this scene? The first refusal / step-up need.
pub fn check_scene_calls(hub: &Hub, entities: &Map<String, Value>, actor: &crate::auth::Actor) -> Result<()> {
    for (domain, service, eid, d) in scene_calls(hub, entities) {
        actor.authorize(hub, &domain, &service, &Target::entities([eid]), &d)?;
    }
    Ok(())
}

/// Light that can show a gradient (Hue gradient strips: `gradient_points_capable` ≥ 2
/// and the `hue.set_gradient` service). Other lights ignore a scene's `gradient`.
fn gradient_capable(hub: &Hub, eid: &str) -> bool {
    hub.services.has("hue", "set_gradient") && hub.states.get(eid).and_then(|s| s.attributes.get("gradient_points_capable").and_then(Value::as_u64)).is_some_and(|n| n >= 2)
}

/// A scene's gradient light: `light.turn_on` (brightness, transition; no single
/// colour, which the gradient replaces), then `hue.set_gradient` with its colours
/// (trimmed to what the light can show) and mode.
fn gradient_scene_calls(hub: &Hub, eid: &str, mut data: Map<String, Value>) -> Vec<SceneCall> {
    let mut colors = data.remove("gradient").and_then(|g| g.as_array().cloned()).unwrap_or_default();
    let cap = hub.states.get(eid).and_then(|s| s.attributes.get("gradient_points_capable").and_then(Value::as_u64)).unwrap_or(0) as usize;
    colors.truncate(cap.max(2));
    let mode = data.remove("gradient_mode").filter(Value::is_string);
    data.retain(|k, _| matches!(k.as_str(), "brightness" | "brightness_pct" | "transition"));
    let mut d = Map::from_iter([("colors".to_owned(), Value::Array(colors))]);
    if let Some(m) = mode {
        d.insert("mode".into(), m);
    }
    vec![("light".into(), "turn_on".into(), eid.to_owned(), data), ("hue".into(), "set_gradient".into(), eid.to_owned(), d)]
}

/// A scene's playing media player with `media_content_id`: source (e.g. the
/// Spotify Connect speaker), then volume, then play_media; so a mood scene
/// starts its music on the right speaker at a low volume.
fn media_scene_calls(eid: &str, data: &Map<String, Value>) -> Vec<SceneCall> {
    let one = |k: &str, v: &Value| Map::from_iter([(k.to_owned(), v.clone())]);
    let mut steps: Vec<(&str, Map<String, Value>)> = vec![];
    if let Some(src) = data.get("source").filter(|v| v.is_string()) {
        steps.push(("select_source", one("source", src)));
    }
    if let Some(v) = data.get("volume_level").filter(|v| v.is_number()) {
        steps.push(("volume_set", one("volume_level", v)));
    }
    let mut play = one("media_content_id", &data["media_content_id"]);
    play.insert("media_content_type".into(), data.get("media_content_type").cloned().unwrap_or_else(|| json!("music")));
    steps.push(("play_media", play));
    steps.into_iter().map(|(service, d)| ("media_player".to_owned(), service.to_owned(), eid.to_owned(), d)).collect()
}

// ------------------------------------------------------------------ owners

struct AutoOwner(Weak<Engine>);

#[async_trait]
impl EntityOwner for AutoOwner {
    fn owner_name(&self) -> String {
        "automation".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let eng = self.0.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
        for eid in &call.entity_ids {
            let id = eng.autos.lock().values().find(|r| format!("automation.{}", slugify(&r.def.id)) == *eid).map(|r| r.def.id.clone());
            let Some(id) = id else { continue };
            match call.service.as_str() {
                "turn_on" => {
                    eng.set_enabled(&id, true)?;
                }
                "turn_off" => {
                    eng.set_enabled(&id, false)?;
                }
                "trigger" => {
                    let skip = !call.data.get("skip_condition").and_then(Value::as_bool).unwrap_or(true);
                    eng.trigger_by(&id, json!({ "platform": null, "description": "manual" }), call.context.clone(), !skip, call.actor.clone())?;
                }
                other => bail!("automation.{other} not supported"),
            }
        }
        Ok(Value::Null)
    }
}

struct ScriptOwner(Weak<Engine>);

#[async_trait]
impl EntityOwner for ScriptOwner {
    fn owner_name(&self) -> String {
        "script".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let eng = self.0.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
        for eid in &call.entity_ids {
            let id = eid.trim_start_matches("script.");
            match call.service.as_str() {
                "turn_on" => {
                    let vars = call.data.get("variables").and_then(Value::as_object).cloned().unwrap_or_default();
                    eng.run_script_by(id, vars, call.context.clone(), false, call.actor.clone()).await?;
                }
                "turn_off" => {
                    if let Some(rt) = eng.scripts.lock().get_mut(id) {
                        rt.stop();
                    }
                    if let Some(st) = eng.hub.states.get(eid) {
                        eng.hub.set_state(eid, "off", st.attributes, call.context.clone());
                    }
                }
                other => bail!("script.{other} not supported"),
            }
        }
        Ok(Value::Null)
    }
}

struct SceneOwner(Weak<Engine>);

#[async_trait]
impl EntityOwner for SceneOwner {
    fn owner_name(&self) -> String {
        "scene".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let eng = self.0.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
        if call.service != "turn_on" {
            bail!("scene.{} not supported", call.service);
        }
        for eid in &call.entity_ids {
            eng.activate_scene_by(eid.trim_start_matches("scene."), call.context.clone(), call.actor.clone()).await?;
        }
        Ok(Value::Null)
    }
}

// ------------------------------------------------------------------ listeners

/// Match one bus event against an event-driven trigger, ignoring `for:`.
/// Used by the `wait_for_trigger` action. `tmpl_last` tracks template edges;
/// `refs` ([`trigger_entities`], computed once per wait) are the entities a
/// template reads: other state changes are skipped without rendering.
pub(crate) fn match_wait_trigger(hub: &Arc<Hub>, t: &Trigger, refs: Option<&std::collections::HashSet<String>>, ev: &crate::core::Event, tmpl_last: &mut bool) -> Option<Value> {
    if let (Some(r), Some(eid)) = (refs, ev.changed_entity_id()) {
        if !r.contains(eid) {
            return None;
        }
    }
    match t {
        Trigger::State { entity_ids, from, to, attribute, .. } if ev.event_type == EVENT_STATE_CHANGED => {
            let ch = ev.state_change()?;
            if !entity_ids.contains(&ch.entity_id) {
                return None;
            }
            let new = ch.new_state.as_ref()?;
            let val = |s: &State| match attribute {
                Some(a) => s.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
                None => Some(s.state.clone()),
            };
            let (oldv, newv) = (ch.old_state.as_deref().and_then(val), val(new));
            (oldv != newv && list_match(from, oldv.as_deref()) && list_match(to, newv.as_deref()))
                .then(|| json!({ "platform": "state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()) }))
        }
        Trigger::NumericState { entity_ids, attribute, above, below, value_template, .. } if ev.event_type == EVENT_STATE_CHANGED => {
            let ch = ev.state_change()?;
            if !entity_ids.contains(&ch.entity_id) {
                return None;
            }
            let nv = numeric_value(hub, ch.new_state.as_ref()?, attribute, value_template)?;
            let was = ch.old_state.as_ref().and_then(|o| numeric_value(hub, o, attribute, value_template)).is_some_and(|ov| in_range(hub, ov, above, below));
            (!was && in_range(hub, nv, above, below)).then(|| json!({ "platform": "numeric_state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()) }))
        }
        Trigger::Event { event_type, event_data } => {
            (event_type.iter().any(|t| t == &ev.event_type || t == "*") && event_data.iter().all(|(k, v)| ev.data.get(k) == Some(v)))
                .then(|| json!({ "platform": "event", "event": { "event_type": ev.event_type, "data": ev.data } }))
        }
        Trigger::Webhook { webhook_id, allowed_methods, local_only } if ev.event_type == EVENT_WEBHOOK => {
            super::webhook::matches(&ev.data, webhook_id, allowed_methods, *local_only).then(|| {
                let mut v = ev.data.to_value();
                v["platform"] = json!("webhook");
                v
            })
        }
        Trigger::Mqtt { topic, payload } if ev.event_type == EVENT_MQTT_MESSAGE => {
            let tp = ev.data.get("topic").and_then(Value::as_str).unwrap_or("");
            let pl = ev.data.get("payload").and_then(Value::as_str).unwrap_or("");
            (mqtt_match(topic, tp) && payload.as_deref().is_none_or(|p| p == pl)).then(|| {
                let mut v = ev.data.to_value();
                v["platform"] = json!("mqtt");
                v
            })
        }
        Trigger::Zone { entity_ids, zone, event } if ev.event_type == EVENT_STATE_CHANGED => zone_match(hub, entity_ids, zone, event, ev),
        Trigger::Tag { tag_ids, device_ids } if ev.event_type == EVENT_TAG_SCANNED => tag_match(tag_ids, device_ids, ev),
        Trigger::EntityEvent { entity_id, event_types } if ev.event_type == EVENT_STATE_CHANGED => entity_event_match(entity_id, event_types, ev),
        Trigger::Template { value_template, .. } if ev.event_type == EVENT_STATE_CHANGED => {
            let now = template::render_bool(hub, value_template, &Map::new()).unwrap_or(false);
            let fire = now && !*tmpl_last;
            *tmpl_last = now;
            fire.then(|| json!({ "platform": "template" }))
        }
        _ => None,
    }
}

/// Zone trigger: `entity_ids` crossing into (`enter`) or out of (`leave`) `zone`.
fn zone_match(hub: &Arc<Hub>, entity_ids: &[String], zone: &str, event: &str, ev: &Event) -> Option<Value> {
    let ch = ev.state_change()?;
    if !entity_ids.contains(&ch.entity_id) {
        return None;
    }
    let (old, new) = (ch.old_state.as_ref()?, ch.new_state.as_ref()?);
    let z = hub.states.get(zone)?;
    let (was, is) = (crate::integrations::zone::in_zone(old, &z), crate::integrations::zone::in_zone(new, &z));
    let fire = if event == "leave" { was && !is } else { !was && is };
    fire.then(|| {
        json!({
            "platform": "zone", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()),
            "zone": serde_json::to_value(&z).unwrap_or(Value::Null), "event": event,
            "description": format!("{} {} {}", ch.entity_id, if event == "leave" { "leaving" } else { "entering" }, z.name()),
        })
    })
}

/// Tag trigger: a `tag_scanned` event for one of `tag_ids` (from one of `device_ids`).
/// A new event on an `event.*` entity (its state is the event's time, so
/// every press changes it) whose `event_type` is wanted.
fn entity_event_match(entity_id: &str, event_types: &[String], ev: &Event) -> Option<Value> {
    let ch = ev.state_change()?;
    if ch.entity_id != entity_id {
        return None;
    }
    let new = ch.new_state.as_ref()?;
    if matches!(new.state.as_str(), "unavailable" | "unknown") || ch.old_state.as_ref().is_some_and(|o| o.state == new.state) {
        return None;
    }
    let et = new.attributes.get("event_type").and_then(Value::as_str).unwrap_or_default();
    if !event_types.is_empty() && !event_types.iter().any(|t| t == et) {
        return None;
    }
    Some(json!({ "platform": "device", "entity_id": entity_id, "event_type": et, "to_state": state_json(ch.new_state.as_deref()), "description": format!("{entity_id} {et}") }))
}

fn tag_match(tag_ids: &[String], device_ids: &Option<Vec<String>>, ev: &Event) -> Option<Value> {
    let tag = ev.data.get("tag_id").and_then(Value::as_str)?;
    let dev = ev.data.get("device_id").and_then(Value::as_str);
    (tag_ids.iter().any(|t| t == tag) && device_ids.as_ref().is_none_or(|d| dev.is_some_and(|dev| d.iter().any(|x| x == dev))))
        .then(|| json!({ "platform": "tag", "tag_id": tag, "device_id": dev, "event": { "event_type": ev.event_type, "data": ev.data }, "description": format!("tag {tag} scanned") }))
}

fn state_json(s: Option<&State>) -> Value {
    s.map(|s| serde_json::to_value(s).unwrap_or(Value::Null)).unwrap_or(Value::Null)
}

fn list_match(list: &Option<Vec<String>>, v: Option<&str>) -> bool {
    match list {
        None => true,
        Some(l) => v.is_some_and(|v| l.iter().any(|x| x == v)),
    }
}

fn in_range(hub: &Arc<Hub>, v: f64, above: &Option<NumRef>, below: &Option<NumRef>) -> bool {
    let r = |n: &NumRef| match n {
        NumRef::Num(x) => Some(*x),
        NumRef::Entity(e) => hub.states.get(e).and_then(|s| s.as_f64()),
    };
    above.as_ref().is_none_or(|a| r(a).is_some_and(|a| v > a)) && below.as_ref().is_none_or(|b| r(b).is_some_and(|b| v < b))
}

fn numeric_value(hub: &Arc<Hub>, s: &State, attribute: &Option<String>, tmpl: &Option<String>) -> Option<f64> {
    if let Some(t) = tmpl {
        let mut vars = Map::new();
        vars.insert("state".into(), serde_json::to_value(s).ok()?);
        return template::render(hub, t, &vars).ok()?.trim().parse().ok();
    }
    match attribute {
        Some(a) => s.attr_f64(a),
        None => s.as_f64(),
    }
}

/// Aborts the task when dropped (a plain `JoinHandle` detaches it).
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl ScriptRuntime {
    /// Stop every run (running or queued).
    fn stop(&mut self) {
        for h in self.runs.drain(..) {
            h.abort();
        }
    }
}

/// A script run past its queue turn: the entity is "on" from the first such run
/// until the last one ends (finished or stopped).
struct ScriptRunning {
    hub: Arc<Hub>,
    entity_id: String,
    ctx: Context,
    active: Arc<AtomicUsize>,
}

impl ScriptRunning {
    fn start(hub: Arc<Hub>, entity_id: String, ctx: Context, active: Arc<AtomicUsize>) -> Self {
        if active.fetch_add(1, Ordering::SeqCst) == 0 {
            if let Some(st) = hub.states.get(&entity_id) {
                hub.set_state(&entity_id, "on", st.attributes, ctx.clone());
            }
        }
        Self { hub, entity_id, ctx, active }
    }
}

impl Drop for ScriptRunning {
    fn drop(&mut self) {
        if self.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            if let Some(st) = self.hub.states.get(&self.entity_id) {
                self.hub.set_state(&self.entity_id, "off", st.attributes, self.ctx.clone());
            }
        }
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

/// Entities whose `state_changed` events can matter to `t`: `Some(set)`, or
/// `None` for any entity (and for triggers that never look at state changes).
pub(crate) fn trigger_entities(t: &Trigger) -> Option<std::collections::HashSet<String>> {
    match t {
        Trigger::State { entity_ids, .. } | Trigger::NumericState { entity_ids, .. } | Trigger::Zone { entity_ids, .. } => Some(entity_ids.iter().cloned().collect()),
        Trigger::EntityEvent { entity_id, .. } => Some([entity_id.clone()].into()),
        Trigger::Template { value_template, .. } => Some(template::referenced_entities(value_template).into_iter().collect::<std::collections::HashSet<_>>()).filter(|r| !r.is_empty()),
        _ => None,
    }
}

/// Does a `state_changed` event matter to some trigger? `None`: some trigger wants every entity.
fn state_filter(triggers: &[(usize, Trigger, Value)]) -> Option<std::collections::HashSet<String>> {
    let mut all = std::collections::HashSet::new();
    for (_, t, _) in triggers {
        match t {
            Trigger::State { .. } | Trigger::NumericState { .. } | Trigger::Zone { .. } | Trigger::EntityEvent { .. } | Trigger::Template { .. } => all.extend(trigger_entities(t)?),
            Trigger::Event { event_type, .. } if event_type.iter().any(|e| e == EVENT_STATE_CHANGED || e == "*") => return None,
            _ => {}
        }
    }
    Some(all)
}

async fn bus_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, triggers: Vec<(usize, Trigger, Value)>, tvars: Map<String, Value>, mut rx: tokio::sync::broadcast::Receiver<std::sync::Arc<crate::core::Event>>) {
    // template trigger last values
    let mut tmpl_last: HashMap<usize, bool> = HashMap::new();
    for (i, t, _) in &triggers {
        if let Trigger::Template { value_template, .. } = t {
            tmpl_last.insert(*i, template::render_bool(&hub, value_template, &tvars).unwrap_or(false));
        }
    }
    // Per trigger, computed once: its `id` / `idx` and (templates) the entities it reads.
    let ids: Vec<(Value, Value)> = triggers.iter().map(|(idx, _, raw)| (raw.get("id").cloned().unwrap_or_else(|| json!(idx.to_string())), json!(idx.to_string()))).collect();
    let tmpl_refs: Vec<Option<std::collections::HashSet<String>>> = triggers.iter().map(|(_, t, _)| if matches!(t, Trigger::Template { .. }) { trigger_entities(t) } else { None }).collect();
    // State changes of entities no trigger reads are dropped before any work.
    let wanted = state_filter(&triggers);
    // `for:` timers die with this listener (automation edited, disabled or
    // deleted) and when replaced: dropping an `AbortOnDrop` aborts the task.
    let mut pending_for: HashMap<(usize, String), AbortOnDrop> = HashMap::new();
    while let Some(ev) = recv(&mut rx).await {
        if let (Some(w), Some(eid)) = (&wanted, ev.changed_entity_id()) {
            if !w.contains(eid) {
                continue;
            }
        }
        let Some(engine) = eng.upgrade() else { return };
        for (n, (idx, t, _)) in triggers.iter().enumerate() {
            let (tid, idx_v) = &ids[n];
            let fire = |vars: Value, ctx: &Context| {
                let mut v = vars;
                v["id"] = tid.clone();
                v["idx"] = idx_v.clone();
                match &ev.actor {
                    // An event fired by a caller's action (a phone's notification answer):
                    // the run acts as them, step-up from away checked up front (#44).
                    Some(a) => {
                        if let Err(e) = engine.trigger_by(&id, v, ctx.child(), false, Some(a.clone())) {
                            tracing::warn!("automation {id}: not run as {}: {e:#}", a.who.name);
                        }
                    }
                    None => engine.trigger(&id, v, ctx.child(), false),
                }
            };
            match t {
                Trigger::State { entity_ids, from, to, attribute, r#for } if ev.event_type == EVENT_STATE_CHANGED => {
                    let Some(ch) = ev.state_change() else { continue };
                    if !entity_ids.contains(&ch.entity_id) {
                        continue;
                    }
                    let Some(new) = &ch.new_state else { continue };
                    let (oldv, newv) = match attribute {
                        Some(a) => (
                            ch.old_state.as_ref().and_then(|s| s.attributes.get(a)).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
                            new.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
                        ),
                        None => (ch.old_state.as_ref().map(|s| s.state.clone()), Some(new.state.clone())),
                    };
                    if oldv == newv {
                        continue;
                    }
                    let key = (*idx, ch.entity_id.clone());
                    pending_for.remove(&key);
                    if !list_match(from, oldv.as_deref()) || !list_match(to, newv.as_deref()) {
                        continue;
                    }
                    // Ignore transitions out of/into unavailable unless explicitly asked.
                    if to.is_none() && from.is_none() && (newv.as_deref() == Some("unavailable") || oldv.as_deref() == Some("unavailable")) {
                        continue;
                    }
                    let vars = json!({ "platform": "state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()), "description": format!("state of {}", ch.entity_id) });
                    match r#for {
                        None => fire(vars, &ev.context),
                        Some(d) => {
                            let (d, eng2, hub2, id2, eid, changed, tid2, ctx) = (*d, eng.clone(), hub.clone(), id.clone(), ch.entity_id.clone(), new.last_updated, tid.clone(), ev.context.clone());
                            let attr = attribute.clone();
                            let want = newv.clone();
                            let h = tokio::spawn(async move {
                                tokio::time::sleep(d).await;
                                let still = hub2.states.get(&eid).is_some_and(|s| match &attr {
                                    Some(a) => s.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())) == want,
                                    None => Some(s.state.clone()) == want && s.last_changed <= changed,
                                });
                                if still {
                                    if let Some(e) = eng2.upgrade() {
                                        let mut v = vars;
                                        v["id"] = tid2;
                                        v["for"] = json!(d.as_secs());
                                        e.trigger(&id2, v, ctx.child(), false);
                                    }
                                }
                            });
                            pending_for.insert(key, AbortOnDrop(h));
                        }
                    }
                }
                Trigger::NumericState { entity_ids, attribute, above, below, value_template, r#for } if ev.event_type == EVENT_STATE_CHANGED => {
                    let Some(ch) = ev.state_change() else { continue };
                    if !entity_ids.contains(&ch.entity_id) {
                        continue;
                    }
                    let Some(new) = &ch.new_state else { continue };
                    let Some(nv) = numeric_value(&hub, new, attribute, value_template) else { continue };
                    let was = ch.old_state.as_ref().and_then(|o| numeric_value(&hub, o, attribute, value_template)).is_some_and(|ov| in_range(&hub, ov, above, below));
                    let key = (*idx, ch.entity_id.clone());
                    let now_in = in_range(&hub, nv, above, below);
                    if !now_in {
                        pending_for.remove(&key);
                        continue;
                    }
                    if was {
                        continue;
                    }
                    let vars = json!({ "platform": "numeric_state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()), "description": format!("numeric state of {}", ch.entity_id) });
                    match r#for {
                        None => fire(vars, &ev.context),
                        Some(d) => {
                            let (d, eng2, hub2, id2, eid, tid2, ctx) = (*d, eng.clone(), hub.clone(), id.clone(), ch.entity_id.clone(), tid.clone(), ev.context.clone());
                            let (attr, ab, be, vt) = (attribute.clone(), above.clone(), below.clone(), value_template.clone());
                            let h = tokio::spawn(async move {
                                tokio::time::sleep(d).await;
                                let still = hub2.states.get(&eid).and_then(|s| numeric_value(&hub2, &s, &attr, &vt)).is_some_and(|v| in_range(&hub2, v, &ab, &be));
                                if still {
                                    if let Some(e) = eng2.upgrade() {
                                        let mut v = vars;
                                        v["id"] = tid2;
                                        e.trigger(&id2, v, ctx.child(), false);
                                    }
                                }
                            });
                            pending_for.insert(key, AbortOnDrop(h));
                        }
                    }
                }
                Trigger::Event { event_type, event_data } => {
                    if !event_type.iter().any(|t| t == &ev.event_type || t == "*") {
                        continue;
                    }
                    if !event_data.iter().all(|(k, v)| ev.data.get(k) == Some(v)) {
                        continue;
                    }
                    fire(json!({ "platform": "event", "event": serde_json::to_value(&*ev).unwrap_or_default(), "description": format!("event {}", ev.event_type) }), &ev.context);
                }
                Trigger::Webhook { webhook_id, allowed_methods, local_only } if ev.event_type == EVENT_WEBHOOK => {
                    if !super::webhook::matches(&ev.data, webhook_id, allowed_methods, *local_only) {
                        continue;
                    }
                    let mut v = ev.data.to_value();
                    v["platform"] = json!("webhook");
                    v["description"] = json!(format!("webhook {webhook_id}"));
                    fire(v, &ev.context);
                }
                Trigger::Mqtt { topic, payload } if ev.event_type == EVENT_MQTT_MESSAGE => {
                    let t = ev.data.get("topic").and_then(Value::as_str).unwrap_or("");
                    if !mqtt_match(topic, t) {
                        continue;
                    }
                    let p = ev.data.get("payload").and_then(Value::as_str).unwrap_or("");
                    if payload.as_deref().is_some_and(|want| want != p) {
                        continue;
                    }
                    let payload_json: Value = serde_json::from_str(p).unwrap_or(Value::Null);
                    fire(json!({ "platform": "mqtt", "topic": t, "payload": p, "payload_json": payload_json, "description": format!("mqtt {t}") }), &ev.context);
                }
                Trigger::Zone { entity_ids, zone, event } if ev.event_type == EVENT_STATE_CHANGED => {
                    if let Some(v) = zone_match(&hub, entity_ids, zone, event, &ev) {
                        fire(v, &ev.context);
                    }
                }
                Trigger::EntityEvent { entity_id, event_types } if ev.event_type == EVENT_STATE_CHANGED => {
                    if let Some(v) = entity_event_match(entity_id, event_types, &ev) {
                        fire(v, &ev.context);
                    }
                }
                Trigger::Tag { tag_ids, device_ids } if ev.event_type == EVENT_TAG_SCANNED => {
                    if let Some(v) = tag_match(tag_ids, device_ids, &ev) {
                        fire(v, &ev.context);
                    }
                }
                Trigger::Template { value_template, r#for } if ev.event_type == EVENT_STATE_CHANGED => {
                    let changed = ev.changed_entity_id().unwrap_or("");
                    if tmpl_refs[n].as_ref().is_some_and(|r| !r.contains(changed)) {
                        continue;
                    }
                    let now = template::render_bool(&hub, value_template, &tvars).unwrap_or(false);
                    let before = tmpl_last.insert(*idx, now).unwrap_or(false);
                    let key = (*idx, String::new());
                    if !now {
                        pending_for.remove(&key);
                    }
                    if now && !before {
                        let vars = json!({ "platform": "template", "entity_id": changed, "description": "template" });
                        match r#for {
                            None => fire(vars, &ev.context),
                            Some(d) => {
                                let (d, eng2, hub2, id2, vt, tid2, ctx, tv) = (*d, eng.clone(), hub.clone(), id.clone(), value_template.clone(), tid.clone(), ev.context.clone(), tvars.clone());
                                pending_for.insert(
                                    key,
                                    AbortOnDrop(tokio::spawn(async move {
                                        tokio::time::sleep(d).await;
                                        if template::render_bool(&hub2, &vt, &tv).unwrap_or(false) {
                                            if let Some(e) = eng2.upgrade() {
                                                let mut v = vars;
                                                v["id"] = tid2;
                                                e.trigger(&id2, v, ctx.child(), false);
                                            }
                                        }
                                    })),
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// MQTT topic filter match with `+` and `#`.
pub fn mqtt_match(filter: &str, topic: &str) -> bool {
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

async fn sleep_until(at: DateTime<Utc>) {
    let d = (at - Utc::now()).to_std().unwrap_or(Duration::ZERO);
    tokio::time::sleep(d).await;
}

/// `local` in `tz` as an instant: the earlier one when the clock goes back, and
/// the first valid instant after the gap when `local` is skipped (spring forward:
/// 02:30 on a 02:00 → 03:00 night is 03:00).
fn local_instant(tz: chrono_tz::Tz, local: chrono::NaiveDateTime) -> Option<DateTime<Utc>> {
    if let Some(t) = tz.from_local_datetime(&local).earliest() {
        return Some(t.with_timezone(&Utc));
    }
    // In a gap: gaps start and end on whole minutes; step to the first valid one.
    let mut m = local.with_second(0)?.with_nanosecond(0)?;
    for _ in 0..(26 * 60) {
        m += chrono::Duration::minutes(1);
        if let Some(t) = tz.from_local_datetime(&m).earliest() {
            return Some(t.with_timezone(&Utc));
        }
    }
    None
}

/// Next instant strictly after `after` (and after `fired`, the last one fired) at
/// local time `t` in `tz`: today's or tomorrow's.
fn next_time_at(t: chrono::NaiveTime, tz: chrono_tz::Tz, after: DateTime<Utc>, fired: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    let after = fired.map_or(after, |f| f.max(after));
    let today = after.with_timezone(&tz).date_naive();
    (0..3).find_map(|day| local_instant(tz, (today + chrono::Duration::days(day)).and_time(t)).filter(|c| *c > after))
}

async fn time_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, at: Vec<TimeAt>, tid: Value) {
    // Last instant fired: never fired again (no double fire when the wall
    // clock and the timer disagree by a few ms, or the clock steps back).
    let mut fired: Option<DateTime<Utc>> = None;
    loop {
        let tz = hub.core_config().tz();
        // Next occurrence among all `at` values.
        let mut next: Option<(DateTime<Utc>, String)> = None;
        for a in &at {
            let t = match a {
                TimeAt::Fixed(t) => Some(*t),
                TimeAt::Entity(e) => hub.states.get(e).and_then(|s| {
                    parse_time(&s.state).ok().or_else(|| chrono::DateTime::parse_from_rfc3339(&s.state).ok().map(|d| d.with_timezone(&tz).time()))
                }),
            };
            let Some(t) = t else { continue };
            if let Some(cand) = next_time_at(t, tz, Utc::now(), fired) {
                if next.as_ref().is_none_or(|(n, _)| cand < *n) {
                    next = Some((cand, t.format("%H:%M:%S").to_string()));
                }
            }
        }
        let Some((when, label)) = next else {
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        };
        // Wake at least every 5 min to pick up entity/timezone changes.
        let cap = Utc::now() + chrono::Duration::minutes(5);
        if when > cap {
            sleep_until(cap).await;
            continue;
        }
        sleep_until(when).await;
        // Clock stepped back while sleeping: not due yet.
        if Utc::now() + chrono::Duration::seconds(1) < when {
            continue;
        }
        let Some(e) = eng.upgrade() else { return };
        fired = Some(when);
        e.trigger(&id, json!({ "platform": "time", "now": Utc::now(), "at": label, "id": tid, "description": format!("time {label}") }), Context::new(), false);
    }
}

/// Longest single sleep of the clock-driven listeners: a wall-clock target is
/// rechecked at least this often, so clock steps (NTP) and slew are followed.
const CLOCK_RECHECK: Duration = Duration::from_secs(5 * 60);

/// First whole second strictly after `after` matching the pattern (local time
/// in `tz`), searching up to 25 h ahead.
fn next_pattern_match((h, m, s): (&Pattern, &Pattern, &Pattern), tz: chrono_tz::Tz, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let after = after.with_timezone(&tz);
    let mut cand = after.with_nanosecond(0).unwrap_or(after) + chrono::Duration::seconds(1);
    let limit = after + chrono::Duration::hours(25);
    while cand < limit && !(h.matches(cand.hour()) && m.matches(cand.minute()) && s.matches(cand.second())) {
        // Skip fast when the hour/minute doesn't match.
        if !h.matches(cand.hour()) {
            cand = (cand + chrono::Duration::hours(1)).with_minute(0).and_then(|c| c.with_second(0)).unwrap_or(cand + chrono::Duration::hours(1));
        } else if !m.matches(cand.minute()) {
            cand = (cand + chrono::Duration::minutes(1)).with_second(0).unwrap_or(cand + chrono::Duration::minutes(1));
        } else {
            cand += chrono::Duration::seconds(1);
        }
    }
    (cand < limit).then(|| cand.with_timezone(&Utc))
}

async fn pattern_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, (h, m, s): (Pattern, Pattern, Pattern), tid: Value) {
    // Last second fired: never fire it (or an earlier one) again, even if the
    // wall clock is slewed or stepped back.
    let mut fired: Option<DateTime<Utc>> = None;
    loop {
        let tz = hub.core_config().tz();
        let now = Utc::now();
        let from = fired.map_or(now, |f| f.max(now));
        let Some(next) = next_pattern_match((&h, &m, &s), tz, from) else {
            tokio::time::sleep(CLOCK_RECHECK).await;
            continue;
        };
        // Sleep in bounded steps and recompute: the target is wall time.
        if (next - now).to_std().is_ok_and(|d| d > CLOCK_RECHECK) {
            tokio::time::sleep(CLOCK_RECHECK).await;
            continue;
        }
        sleep_until(next).await;
        // Clock stepped back while sleeping: not due yet.
        if Utc::now() + chrono::Duration::seconds(1) < next {
            continue;
        }
        let Some(e) = eng.upgrade() else { return };
        fired = Some(next);
        e.trigger(&id, json!({ "platform": "time_pattern", "now": Utc::now(), "id": tid, "description": "time pattern" }), Context::new(), false);
    }
}

async fn sun_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, event: String, offset: chrono::Duration, tid: Value) {
    // Last instant fired. Recomputing right after firing can yield the same
    // event again (a few ms later), so search past it: sunrises / sunsets are
    // ~24 h apart, an hour after the last one is well clear of it.
    let mut fired: Option<DateTime<Utc>> = None;
    loop {
        let cfg = hub.core_config();
        let ev = if event == "sunrise" { crate::integrations::sun::SunEvent::Sunrise } else { crate::integrations::sun::SunEvent::Sunset };
        let from = fired.map_or(Utc::now(), |f| (f + chrono::Duration::hours(1)).max(Utc::now()));
        // Search from (now - offset) so negative offsets still find today's event.
        // Offsets are bounded at parse time; checked anyway (a panic kills the hub).
        let at = from.checked_sub_signed(offset).and_then(|base| crate::integrations::sun::next_sun_event(cfg.latitude, cfg.longitude, ev, base)).and_then(|n| n.checked_add_signed(offset));
        let Some(at) = at else {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            continue;
        };
        let cap = Utc::now() + chrono::Duration::minutes(10);
        if at > cap {
            sleep_until(cap).await;
            continue;
        }
        sleep_until(at).await;
        if Utc::now() + chrono::Duration::seconds(1) < at {
            continue;
        }
        let Some(e) = eng.upgrade() else { return };
        fired = Some(at);
        e.trigger(&id, json!({ "platform": "sun", "event": event, "offset": offset.num_seconds(), "id": tid, "description": event }), Context::new(), false);
    }
}

/// Event instances of a calendar overlapping [from, to) via `calendar.get_events`.
async fn calendar_events(hub: &Arc<Hub>, entity_id: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Value>> {
    let data = json!({ "entity_id": entity_id, "start_date_time": from.to_rfc3339(), "end_date_time": to.to_rfc3339() });
    let r = hub.call_service("calendar", "get_events", Default::default(), data.as_object().cloned().unwrap_or_default(), Context::new()).await?;
    Ok(r.response.get(entity_id).and_then(|v| v.get("events")).and_then(Value::as_array).cloned().unwrap_or_default())
}

fn event_time(v: &Value, tz: chrono_tz::Tz) -> Option<DateTime<Utc>> {
    let s = v.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).ok().or_else(|| {
        let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
        Some(crate::integrations::calendar::ics::local_to_utc(tz, d.and_hms_opt(0, 0, 0)?))
    })
}

/// HA `calendar` trigger: fires at each event's start (or end) + offset. Events
/// whose moment passed before the automation was loaded do not fire.
async fn calendar_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, entity_id: String, event: String, offset: chrono::Duration, tid: Value) {
    // Instances fired, with their moment: one is due only while its moment is
    // after `since - 1 s`, so older entries can never fire again and are dropped.
    let mut fired: HashMap<(String, String), DateTime<Utc>> = HashMap::new();
    let mut since = Utc::now();
    loop {
        let now = Utc::now();
        let tz = hub.core_config().tz();
        // Instances whose start/end lies in [now - offset - 1 day, now - offset + 1 day].
        let base = now - offset;
        // The calendar may not be loaded yet (hub start): retry soon.
        let (events, mut next) = match calendar_events(&hub, &entity_id, base - chrono::Duration::days(1), base + chrono::Duration::days(1)).await {
            Ok(e) => (e, now + chrono::Duration::minutes(5)),
            Err(_) => (vec![], now + chrono::Duration::seconds(30)),
        };
        let mut due = vec![];
        for ev in &events {
            let Some(t) = event_time(&ev[event.as_str()], tz).map(|t| t + offset) else { continue };
            let key = (ev["uid"].as_str().unwrap_or_default().to_owned(), ev["start"].to_string());
            if t <= now && t > since - chrono::Duration::seconds(1) && !fired.contains_key(&key) {
                due.push((key, t, ev.clone()));
            } else if t > now && t < next {
                next = t;
            }
        }
        for (key, t, ev) in due {
            fired.insert(key, t);
            let Some(e) = eng.upgrade() else { return };
            let all_day = ev["start"].as_str().is_some_and(|s| s.len() == 10);
            let mut cal = ev.clone();
            cal["all_day"] = json!(all_day);
            let trig = json!({ "platform": "calendar", "event": event, "offset": offset.num_seconds(), "entity_id": entity_id, "calendar_event": cal, "id": tid, "description": format!("calendar event {}", ev["summary"].as_str().unwrap_or_default()) });
            e.trigger(&id, trig, Context::new(), false);
        }
        since = now;
        fired.retain(|_, t| *t > since - chrono::Duration::seconds(1));
        sleep_until(next).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    
    use crate::integrations::demo::virtual_owner;

    use crate::testkit::hub;

    #[test]
    fn mqtt_wildcards() {
        assert!(mqtt_match("zigbee/+/action", "zigbee/btn/action"));
        assert!(mqtt_match("zigbee/#", "zigbee/a/b/c"));
        assert!(!mqtt_match("zigbee/+", "zigbee/a/b"));
        assert!(!mqtt_match("a/b", "a/c"));
    }

    async fn wait_for(cond: impl Fn() -> bool) -> bool {
        for _ in 0..100 {
            if cond() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn blueprint_automation_runs_and_follows_blueprint_updates() {
        let (h, _d) = hub();
        h.services.set_owner("light.l", virtual_owner("t"));
        h.set_state("light.l", "off", Default::default(), Context::new());
        h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        // Built-in HA-compatible motion light, short wait.
        let a: Automation = serde_json::from_value(json!({
            "alias": "BP light",
            "use_blueprint": { "path": "homeassistant/motion_light.yaml", "input": {
                "motion_entity": "binary_sensor.m", "light_target": { "entity_id": "light.l" }, "no_motion_wait": 0 } }
        }))
        .unwrap();
        let saved = eng.save(a).unwrap();
        assert_eq!(saved.mode, Mode::Restart);
        assert_eq!(eng.blueprint_users("automation", "homeassistant/motion_light.yaml"), vec!["bp_light"]);
        h.set_state("binary_sensor.m", "on", Default::default(), Context::new());
        assert!(wait_for(|| h.states.is_state("light.l", "on")).await, "{:?}", eng.traces("bp_light"));
        h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
        assert!(wait_for(|| h.states.is_state("light.l", "off")).await, "{:?}", eng.traces("bp_light"));

        // Missing required input → save fails with a readable error.
        let bad: Automation = serde_json::from_value(json!({ "alias": "Bad", "use_blueprint": { "path": "homeassistant/motion_light.yaml", "input": {} } })).unwrap();
        assert!(eng.save(bad).unwrap_err().to_string().contains("required"));

        // Override the blueprint (new required input): the user becomes inert but stays listed.
        let y = super::super::blueprint::BlueprintStore::is_builtin("automation", "homeassistant/motion_light.yaml");
        assert!(y);
        let v2 = "blueprint:\n  name: v2\n  domain: automation\n  input:\n    motion_entity: {}\n    light_target: {}\n    no_motion_wait: {default: 1}\n    extra: {}\ntriggers:\n  - trigger: state\n    entity_id: !input motion_entity\nactions:\n  - action: light.toggle\n    target: !input light_target\n  - delay: !input no_motion_wait\n  - event: !input extra\n";
        let bp = super::super::blueprint::parse(v2, "homeassistant/motion_light.yaml").unwrap();
        eng.blueprints.save(&bp, true).unwrap();
        let errs = eng.reload_blueprint_users("automation", "homeassistant/motion_light.yaml");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(eng.get("bp_light").is_some(), "still listed");
        assert_eq!(h.states.get("automation.bp_light").unwrap().state, "unavailable");
        // Reverting to the shipped version heals it.
        eng.blueprints.delete("automation", "homeassistant/motion_light.yaml").unwrap();
        assert!(eng.reload_blueprint_users("automation", "homeassistant/motion_light.yaml").is_empty());
        assert_eq!(h.states.get("automation.bp_light").unwrap().state, "on");
    }

    #[tokio::test]
    async fn device_trigger_condition_and_action_run() {
        let (h, _d) = hub();
        for e in ["light.lamp", "light.night"] {
            h.services.set_owner(e, virtual_owner("t"));
            h.set_state(e, "off", Default::default(), Context::new());
        }
        let motion = json!({"device_class": "motion"}).as_object().cloned().unwrap();
        h.set_state("binary_sensor.hall", "off", motion.clone(), Context::new());
        h.set_state("event.remote", "unknown", json!({"event_types": ["press", "hold"]}).as_object().cloned().unwrap(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let a: Automation = serde_json::from_value(json!({
            "alias": "Hall motion",
            "triggers": [{"trigger": "device", "device_id": "d1", "domain": "binary_sensor", "entity_id": "binary_sensor.hall", "type": "motion"}],
            "conditions": [{"condition": "device", "device_id": "d2", "domain": "light", "entity_id": "light.night", "type": "is_off"}],
            "actions": [{"device_id": "d2", "domain": "light", "entity_id": "light.lamp", "type": "turn_on", "brightness_pct": 30}]
        }))
        .unwrap();
        eng.save(a).unwrap();
        let b: Automation = serde_json::from_value(json!({
            "alias": "Remote press",
            "triggers": [{"trigger": "device", "device_id": "d3", "domain": "event", "entity_id": "event.remote", "type": "event", "subtype": "press"}],
            "actions": [{"device_id": "d2", "domain": "light", "entity_id": "light.night", "type": "toggle"}]
        }))
        .unwrap();
        eng.save(b).unwrap();
        h.set_state("binary_sensor.hall", "on", motion, Context::new());
        assert!(wait_for(|| h.states.is_state("light.lamp", "on")).await, "{:?}", eng.traces("hall_motion"));
        // A "hold" does not fire the press trigger; each new press does, even the same type twice.
        let ev = |t: &str, at: &str| json!({"event_types": ["press", "hold"], "event_type": t, "ts": at}).as_object().cloned().unwrap();
        h.set_state("event.remote", "2026-12-09T10:00:00Z", ev("hold", "1"), Context::new());
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(h.states.is_state("light.night", "off"));
        h.set_state("event.remote", "2026-12-09T10:00:01Z", ev("press", "2"), Context::new());
        assert!(wait_for(|| h.states.is_state("light.night", "on")).await);
        h.set_state("event.remote", "2026-12-09T10:00:02Z", ev("press", "3"), Context::new());
        assert!(wait_for(|| h.states.is_state("light.night", "off")).await);
        // Invalid device steps are refused on save.
        let bad: Automation = serde_json::from_value(json!({"alias": "Bad", "triggers": [{"trigger": "device", "device_id": "d1", "domain": "binary_sensor", "entity_id": "binary_sensor.hall", "type": "explodes"}], "actions": []})).unwrap();
        assert!(eng.save(bad).is_err());
    }

    #[tokio::test]
    async fn calendar_trigger_fires_with_offset() {
        let (h, _d) = hub();
        h.services.set_owner("light.l", virtual_owner("t"));
        h.set_state("light.l", "off", Default::default(), Context::new());
        let mut ctx = crate::integrations::SetupCtx::new(h.clone(), crate::integrations::ConfigEntry { entry_id: "c".into(), domain: "local_calendar".into(), title: "Home".into(), options: json!({"name": "Home"}).as_object().cloned().unwrap(), enabled: true });
        use crate::integrations::Integration as _;
        crate::integrations::calendar::local::LocalCalendar.setup(&mut ctx).await.unwrap();
        // Event starts in 3 s; the trigger fires 2 s before (offset -2 s).
        let start = Utc::now() + chrono::Duration::seconds(3);
        let data = json!({"entity_id": "calendar.home", "summary": "Guests", "start_date_time": start.to_rfc3339(), "end_date_time": (start + chrono::Duration::hours(1)).to_rfc3339()});
        h.call_service("calendar", "create_event", Default::default(), data.as_object().cloned().unwrap(), Context::new()).await.unwrap();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let a: Automation = serde_json::from_value(json!({
            "alias": "Before guests",
            "triggers": [{"trigger": "calendar", "entity_id": "calendar.home", "event": "start", "offset": "-00:00:02"}],
            "actions": [{"action": "light.turn_on", "target": {"entity_id": "light.l"}, "data": {"brightness": "{{ trigger.calendar_event.summary | length }}"}}]
        }))
        .unwrap();
        eng.save(a).unwrap();
        assert!(!h.states.is_state("light.l", "on"));
        assert!(wait_for(|| h.states.is_state("light.l", "on")).await, "calendar trigger should fire: {:?}", eng.traces("before_guests"));
        assert!(Utc::now() < start, "fired before the start (offset)");
        assert_eq!(h.states.get("light.l").unwrap().attributes["brightness"], json!(6));
        drop(ctx);
    }

    #[tokio::test]
    async fn state_trigger_runs_actions_and_records_trace() {
        let (h, _d) = hub();
        h.services.set_owner("light.l", virtual_owner("t"));
        h.set_state("light.l", "off", Default::default(), Context::new());
        h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let a: Automation = serde_json::from_value(json!({
            "alias": "Motion light",
            "trigger": [{"platform": "state", "entity_id": "binary_sensor.m", "to": "on"}],
            "condition": [{"condition": "state", "entity_id": "light.l", "state": "off"}],
            "action": [
                {"service": "light.turn_on", "target": {"entity_id": "light.l"}, "data": {"brightness": "{{ 40 + 60 }}"}},
                {"choose": [{"conditions": ["{{ trigger.to_state.state == 'on' }}"], "sequence": [{"event": "chosen"}]}]}
            ]
        }))
        .unwrap();
        let saved = eng.save(a).unwrap();
        assert_eq!(saved.id, "motion_light");
        assert!(h.states.get("automation.motion_light").is_some());
        h.set_state("binary_sensor.m", "on", Default::default(), Context::new());
        assert!(wait_for(|| h.states.is_state("light.l", "on")).await, "light should turn on: {:?}", eng.traces("motion_light"));
        assert_eq!(h.states.get("light.l").unwrap().attributes["brightness"], json!(100));
        assert!(wait_for(|| eng.traces("motion_light").first().is_some_and(|t| t.outcome == "finished")).await);
        let t = &eng.traces("motion_light")[0];
        assert!(t.steps.iter().any(|s| s.path == "action/1" && s.result["choice"] == json!(0)), "choose branch recorded: {:?}", t.steps);
        // Condition now false (light on) → no second run.
        h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
        h.set_state("binary_sensor.m", "on", Default::default(), Context::new());
        assert!(wait_for(|| eng.traces("motion_light").first().is_some_and(|t| t.outcome == "conditions_failed")).await);
    }

    #[tokio::test]
    async fn numeric_state_fires_on_crossing_only() {
        let (h, _d) = hub();
        h.set_state("sensor.t", "20", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save(serde_json::from_value(json!({
            "id": "hot", "mode": "parallel",
            "trigger": {"platform": "numeric_state", "entity_id": "sensor.t", "above": 25},
            "action": {"service": "counter_test.inc"}
        })).unwrap())
        .unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h2 = hits.clone();
        h.register_service("counter_test", "inc", "", "", json!({}), Arc::new(move |_h, _c| {
            let h2 = h2.clone();
            Box::pin(async move {
                h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Value::Null)
            })
        }));
        for v in ["26", "27", "24", "30"] {
            h.set_state("sensor.t", v, Default::default(), Context::new());
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(wait_for(|| hits.load(std::sync::atomic::Ordering::SeqCst) == 2).await, "got {}", hits.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn scene_apply_and_script_run() {
        let (h, _d) = hub();
        for e in ["light.a", "switch.b"] {
            h.services.set_owner(e, virtual_owner("t"));
            h.set_state(e, "off", Default::default(), Context::new());
        }
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save_scene(serde_json::from_value(json!({"name": "Movie", "entities": {"light.a": {"state": "on", "brightness": 50}, "switch.b": "on"}})).unwrap()).unwrap();
        eng.save_script(serde_json::from_value(json!({"alias": "Movie time", "sequence": [{"scene": "scene.movie"}, {"variables": {"response": "{{ 'ok' }}"}}]})).unwrap()).unwrap();
        let r = h.call_service("script", "movie_time", Target::default(), Map::new(), Context::new()).await.unwrap();
        assert_eq!(r.response, json!("ok"));
        assert!(h.states.is_state("light.a", "on") && h.states.is_state("switch.b", "on"));
        assert_eq!(h.states.get("light.a").unwrap().attributes["brightness"], json!(50));
    }

    #[tokio::test]
    async fn trace_records_inputs_and_changed_variables() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save_script(
            serde_json::from_value(json!({"alias": "Echo", "fields": {"minutes": {"selector": {"number": {}}}}, "sequence": [
                {"variables": {"double": "{{ minutes * 2 }}"}},
                {"if": [{"condition": "template", "value_template": "{{ true }}"}], "then": [{"variables": {"inner": "x"}}]}
            ]}))
            .unwrap(),
        )
        .unwrap();
        let mut data = Map::new();
        data.insert("minutes".into(), json!(5));
        h.call_service("script", "echo", Target::default(), data, Context::new()).await.unwrap();
        let t = &eng.traces("script.echo")[0];
        assert_eq!(t.variables["minutes"], json!(5));
        let changed = |path: &str| t.steps.iter().find(|s| s.path == path).and_then(|s| s.changed.clone());
        assert_eq!(changed("sequence/0").unwrap()["double"], json!(10));
        assert_eq!(changed("sequence/1/then/0").unwrap()["inner"], json!("x"));
        assert!(changed("sequence/1").is_none(), "blocks leave changes to their children");
    }

    #[tokio::test]
    async fn stop_returns_response_variable() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save_script(
            serde_json::from_value(json!({"alias": "Answer", "sequence": [
                {"variables": {"result": {"value": "{{ 6 * 7 }}"}}},
                {"if": [{"condition": "template", "value_template": "{{ true }}"}], "then": [{"stop": "done", "response_variable": "result"}]},
                {"variables": {"result": "never"}}
            ]}))
            .unwrap(),
        )
        .unwrap();
        let r = h.call_service("script", "answer", Target::default(), Map::new(), Context::new()).await.unwrap();
        assert_eq!(r.response["value"], json!(42));
    }

    #[tokio::test]
    async fn single_mode_skips_while_running_restart_replaces() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save(serde_json::from_value(json!({"id": "slow", "trigger": {"platform": "event", "event_type": "go"}, "action": [{"delay": 0.2}]})).unwrap()).unwrap();
        h.bus.fire(Event::new("go", json!({}), Context::new()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.bus.fire(Event::new("go", json!({}), Context::new()));
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(eng.traces("slow").len(), 1, "single mode must drop the overlapping run");
    }

    #[tokio::test]
    async fn editing_an_automation_cancels_its_pending_for_timer() {
        let (h, _d) = hub();
        h.set_state("binary_sensor.door", "off", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let def = |entity: &str| -> Automation {
            serde_json::from_value(json!({"id": "open_long", "trigger": {"platform": "state", "entity_id": entity, "to": "on", "for": 0.3}, "action": [{"event": "open_long_fired"}]})).unwrap()
        };
        eng.save(def("binary_sensor.door")).unwrap();
        let mut rx = h.bus.subscribe();
        h.set_state("binary_sensor.door", "on", Default::default(), Context::new());
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Edited while the 0.3 s `for:` is pending: the old timer must not fire it.
        eng.save(def("binary_sensor.window")).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(eng.traces("open_long").is_empty(), "old for: timer triggered the edited automation");
        assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|e| e.event_type == "open_long_fired"));
        // Still works for the new trigger.
        h.set_state("binary_sensor.window", "on", Default::default(), Context::new());
        assert!(wait_for(|| eng.traces("open_long").len() == 1).await);
    }

    #[tokio::test]
    async fn queued_and_parallel_runs_are_capped_by_max() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save(serde_json::from_value(json!({"id": "par", "mode": "parallel", "max": 2, "max_exceeded": "silent", "trigger": {"platform": "event", "event_type": "go"}, "action": [{"delay": 0.3}]})).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({"id": "q", "mode": "queued", "max": 3, "trigger": {"platform": "event", "event_type": "go"}, "action": [{"delay": 0.05}]})).unwrap()).unwrap();
        for _ in 0..6 {
            h.bus.fire(Event::new("go", json!({}), Context::new()));
        }
        assert!(wait_for(|| eng.traces("q").len() == 3 && eng.traces("q").iter().all(|t| t.outcome == "finished")).await, "queued: {}", eng.traces("q").len());
        assert!(wait_for(|| eng.traces("par").len() == 2 && eng.traces("par").iter().all(|t| t.outcome == "finished")).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(eng.traces("par").len(), 2, "parallel max 2");
        assert_eq!(eng.traces("q").len(), 3, "queued max 3 (running + waiting)");
        // Default max (10) and HA YAML round trip.
        let a: Automation = serde_json::from_value(json!({"mode": "queued", "trigger": {"platform": "event", "event_type": "x"}})).unwrap();
        assert_eq!(a.max_runs(), DEFAULT_MAX_RUNS as usize);
        assert!(serde_json::to_value(&a).unwrap().get("max").is_none());
        let mut bad = a.clone();
        bad.max = Some(0);
        assert!(validate(&bad).is_err());
        bad.max = Some(1);
        bad.max_exceeded = Some("loud".into());
        assert!(validate(&bad).is_err());
    }

    /// Log lines written while `f` runs on this thread.
    #[derive(Clone, Default)]
    struct LogBuf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl LogBuf {
        fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let w = self.clone();
            tracing::subscriber::set_default(tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::DEBUG).with_writer(move || w.clone()).finish())
        }
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock()).into_owned()
        }
    }

    fn script(eng: &Engine, v: Value) {
        eng.save_script(serde_json::from_value(v).unwrap()).unwrap();
    }

    fn var(n: i64) -> Map<String, Value> {
        Map::from_iter([("n".to_owned(), json!(n))])
    }

    #[tokio::test]
    async fn script_single_mode_ignores_and_logs_second_call() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        script(&eng, json!({"id": "one", "alias": "One", "sequence": [{"delay": 0.2}]}));
        let logs = LogBuf::default();
        let _g = logs.capture();
        eng.run_script("one", var(1), Context::new(), false).await.unwrap();
        assert!(wait_for(|| h.states.is_state("script.one", "on")).await);
        // Second call while running: ignored (returns at once), logged at warning.
        let r = h.call_service("script", "one", Target::default(), Map::new(), Context::new()).await.unwrap();
        assert!(r.response.is_null());
        assert!(logs.text().contains("WARN") && logs.text().contains("script one (One): already running (single mode), call ignored"), "{}", logs.text());
        assert!(wait_for(|| h.states.is_state("script.one", "off")).await);
        let t = eng.traces("script.one");
        assert_eq!(t.len(), 1, "only the first call ran");
        assert_eq!(t[0].variables["n"], json!(1));
        // max_exceeded: silent → not logged.
        script(&eng, json!({"id": "quiet", "max_exceeded": "silent", "sequence": [{"delay": 0.2}]}));
        eng.run_script("quiet", Map::new(), Context::new(), false).await.unwrap();
        eng.run_script("quiet", Map::new(), Context::new(), false).await.unwrap();
        assert!(!logs.text().contains("script quiet"), "{}", logs.text());
    }

    #[tokio::test]
    async fn script_restart_mode_stops_the_running_call() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        script(&eng, json!({"id": "re", "mode": "restart", "sequence": [{"delay": 0.3}, {"variables": {"response": "{{ n }}"}}]}));
        let e2 = eng.clone();
        let first = tokio::spawn(async move { e2.run_script("re", var(1), Context::new(), true).await });
        assert!(wait_for(|| h.states.is_state("script.re", "on")).await);
        let second = eng.run_script("re", var(2), Context::new(), true).await.unwrap();
        assert_eq!(second, json!(2));
        assert_eq!(first.await.unwrap().unwrap(), Value::Null, "restarted caller gets null");
        let t = eng.traces("script.re");
        assert_eq!(t.len(), 2);
        assert!(t[0].finished.is_some() && t[0].variables["n"] == json!(2));
        assert!(t[1].finished.is_none(), "first run was stopped");
        assert!(wait_for(|| h.states.is_state("script.re", "off")).await);
    }

    #[tokio::test]
    async fn script_queued_mode_runs_in_order_up_to_max() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        script(&eng, json!({"id": "q", "mode": "queued", "max": 3, "sequence": [{"delay": 0.05}]}));
        let logs = LogBuf::default();
        let _g = logs.capture();
        for n in 1..=5 {
            eng.run_script("q", var(n), Context::new(), false).await.unwrap();
        }
        assert!(logs.text().contains("script q (q): already running 3 times (max), call ignored"), "{}", logs.text());
        assert!(wait_for(|| eng.traces("script.q").len() == 3 && eng.traces("script.q").iter().all(|t| t.finished.is_some())).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut order: Vec<Value> = eng.traces("script.q").into_iter().map(|t| t.variables["n"].clone()).collect();
        order.reverse();
        assert_eq!(order, vec![json!(1), json!(2), json!(3)], "one at a time, in call order; 4 and 5 dropped");
        // Each run started after the previous one finished.
        let t = eng.traces("script.q");
        assert!(t.windows(2).all(|w| w[0].started >= w[1].finished.unwrap()), "queued runs overlap");
        assert!(h.states.is_state("script.q", "off"));
    }

    #[tokio::test]
    async fn script_parallel_mode_caps_runs_and_turn_off_stops_them() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        script(&eng, json!({"id": "par", "mode": "parallel", "max": 2, "sequence": [{"delay": 0.2}]}));
        for n in 1..=4 {
            eng.run_script("par", var(n), Context::new(), false).await.unwrap();
        }
        assert!(wait_for(|| eng.traces("script.par").len() == 2 && eng.traces("script.par").iter().all(|t| t.finished.is_some())).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(eng.traces("script.par").len(), 2, "parallel max 2");
        assert!(h.states.is_state("script.par", "off"), "off once the last parallel run ends");
        // Default max (10) for parallel; script.turn_off stops every run (running and queued).
        script(&eng, json!({"id": "long", "mode": "queued", "sequence": [{"delay": 5}]}));
        for n in 1..=3 {
            eng.run_script("long", var(n), Context::new(), false).await.unwrap();
        }
        assert!(wait_for(|| h.states.is_state("script.long", "on")).await);
        h.call_service("script", "turn_off", Target::entities(["script.long".to_owned()]), Map::new(), Context::new()).await.unwrap();
        assert!(h.states.is_state("script.long", "off"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(eng.traces("script.long").len(), 1, "queued runs were dropped too");
        assert!(eng.traces("script.long")[0].finished.is_none());
        // Max validation is shared with automations.
        assert!(eng.save_script(serde_json::from_value(json!({"id": "bad", "max": 0, "sequence": []})).unwrap()).is_err());
        assert!(eng.save_script(serde_json::from_value(json!({"id": "bad", "max_exceeded": "loud", "sequence": []})).unwrap()).is_err());
        let sc: Script = serde_json::from_value(json!({"mode": "queued"})).unwrap();
        assert_eq!(sc.max_runs(), DEFAULT_MAX_RUNS as usize);
    }

    #[test]
    fn admit_follows_run_modes() {
        let mut stopped = vec![];
        let mut runs = vec![1, 2];
        assert_eq!(admit(&Mode::Single, 10, &mut runs, |r| stopped.push(r)), Admit::Busy);
        assert_eq!(admit(&Mode::Single, 10, &mut Vec::<i32>::new(), |_| {}), Admit::Run);
        assert_eq!(admit(&Mode::Parallel, 2, &mut runs, |_| {}), Admit::Full);
        assert_eq!(admit(&Mode::Queued, 3, &mut runs, |_| {}), Admit::Run);
        assert_eq!(admit(&Mode::Restart, 1, &mut runs, |r| stopped.push(r)), Admit::Run);
        assert!(runs.is_empty());
        assert_eq!(stopped, vec![1, 2]);
    }

    #[test]
    fn time_pattern_never_repeats_the_second_it_fired() {
        let tz = chrono_tz::UTC;
        let (h, m, s) = (Pattern::Any, Pattern::Every(5), Pattern::Exact(0));
        let p = (&h, &m, &s);
        let at = |hh: u32, mm: u32, ss: u32, ms: u32| Utc.with_ymd_and_hms(2026, 12, 9, hh, mm, ss).unwrap() + chrono::Duration::milliseconds(ms as i64);
        assert_eq!(next_pattern_match(p, tz, at(12, 0, 0, 0)), Some(at(12, 5, 0, 0)));
        // Woken a little early by clock slew (wall clock still at 11:59:59.9):
        // searching from the fired second instead of `now` cannot return it again.
        let fired = at(12, 0, 0, 0);
        let now = at(11, 59, 59, 900);
        assert_eq!(next_pattern_match(p, tz, now), Some(fired), "naive search repeats");
        assert_eq!(next_pattern_match(p, tz, fired.max(now)), Some(at(12, 5, 0, 0)));
        // Nothing within 25 h.
        assert_eq!(next_pattern_match((&Pattern::Exact(30), &m, &s), tz, now), None);
    }

    #[test]
    fn time_trigger_in_the_spring_forward_gap_fires_after_it() {
        let tz: chrono_tz::Tz = "Europe/Berlin".parse().unwrap();
        let t = |h: u32, m: u32| chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap();
        let utc = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        // 2026-03-29: 02:00 → 03:00 local. 02:30 does not exist: fire at 03:00 (01:00 UTC).
        let gap = chrono::NaiveDate::from_ymd_opt(2026, 3, 29).unwrap().and_time(t(2, 30));
        assert_eq!(local_instant(tz, gap), Some(utc("2026-03-29T01:00:00Z")));
        assert_eq!(next_time_at(t(2, 30), tz, utc("2026-03-28T12:00:00Z"), None), Some(utc("2026-03-29T01:00:00Z")), "the day is not skipped");
        // …and the next day at 02:30 again.
        assert_eq!(next_time_at(t(2, 30), tz, utc("2026-03-29T01:00:00Z"), Some(utc("2026-03-29T01:00:00Z"))), Some(utc("2026-03-30T00:30:00Z")));
        // 2026-10-25: 03:00 → 02:00 local. 02:30 happens twice: the first one.
        assert_eq!(next_time_at(t(2, 30), tz, utc("2026-10-24T12:00:00Z"), None), Some(utc("2026-10-25T00:30:00Z")));
        // Woken a few ms early (wall clock behind the timer): the instant fired is not returned again.
        let fired = utc("2026-12-09T07:00:00Z");
        let early = fired - chrono::Duration::milliseconds(3);
        assert_eq!(next_time_at(t(8, 0), tz, early, None), Some(fired), "naive search repeats");
        assert_eq!(next_time_at(t(8, 0), tz, early, Some(fired)), Some(utc("2026-12-10T07:00:00Z")));
    }

    #[tokio::test]
    async fn mqtt_trigger_topics_are_released_on_edit_disable_delete_and_abort() {
        use crate::integrations::mqtt::trigger_topics;
        let has = |t: &str| trigger_topics().iter().any(|x| x == t);
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let auto = |topic: &str, enabled: bool| -> Automation {
            serde_json::from_value(json!({"id": "mq_topics", "alias": "MQ", "enabled": enabled, "triggers": [{"trigger": "mqtt", "topic": topic}], "actions": []})).unwrap()
        };
        eng.save(auto("test/release/a", true)).unwrap();
        assert!(has("test/release/a"));
        // Edit to another topic: the old one goes.
        eng.save(auto("test/release/b", true)).unwrap();
        assert!(!has("test/release/a") && has("test/release/b"));
        // Saving the same one again keeps exactly one subscription (released on delete below).
        eng.save(auto("test/release/b", true)).unwrap();
        eng.set_enabled("mq_topics", false).unwrap();
        assert!(!has("test/release/b"), "disabled");
        eng.set_enabled("mq_topics", true).unwrap();
        assert!(has("test/release/b"));
        eng.delete("mq_topics").unwrap();
        assert!(!has("test/release/b"), "deleted");

        // A run aborted inside wait_for_trigger releases its topic too.
        let a: Automation = serde_json::from_value(json!({"id": "mq_wait", "alias": "Wait", "triggers": [{"trigger": "event", "event_type": "go_wait"}],
            "actions": [{"wait_for_trigger": [{"trigger": "mqtt", "topic": "test/release/wait"}]}]})).unwrap();
        eng.save(a).unwrap();
        eng.trigger("mq_wait", json!({}), Context::new(), false);
        assert!(wait_for(|| has("test/release/wait")).await);
        eng.delete("mq_wait").unwrap();
        assert!(wait_for(|| !has("test/release/wait")).await, "aborted wait leaks its topic");
    }

    #[tokio::test]
    async fn nested_action_shapes_run() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let mut rx = h.bus.subscribe();
        eng.save(serde_json::from_value(json!({
            "id": "shapes", "trigger": {"platform": "event", "event_type": "go"},
            "action": [
                {"if": [{"condition": "template", "value_template": "{{ false }}"}], "then": [{"event": "then"}], "else": [{"event": "else"}]},
                {"parallel": [{"event": "p1"}, {"sequence": [{"delay": {"milliseconds": 20}}, {"event": "p2"}]}]},
                {"repeat": {"count": 2, "sequence": [{"event": "rep"}]}},
                {"choose": [{"conditions": ["{{ false }}"], "sequence": [{"event": "nope"}]}], "default": [{"event": "dflt"}]},
                {"variables": {"x": "{{ 2 * 3 }}"}},
                {"event": "var", "event_data": {"x": "{{ x }}"}},
                {"stop": "done"},
                {"event": "never"}
            ]
        })).unwrap())
        .unwrap();
        eng.trigger("shapes", json!({}), Context::new(), false);
        assert!(wait_for(|| eng.traces("shapes").first().is_some_and(|t| t.outcome != "running" && !t.outcome.is_empty())).await);
        let t = &eng.traces("shapes")[0];
        assert_eq!(t.outcome, "stopped", "{:?}", t.error);
        let mut seen = vec![];
        let mut var_data = Value::Null;
        while let Ok(ev) = rx.try_recv() {
            if ev.event_type == "var" {
                var_data = ev.data.to_value();
            }
            seen.push(ev.event_type.clone());
        }
        assert_eq!(var_data["x"], json!(6), "variables rendered into event data");
        for want in ["else", "p1", "p2", "rep", "dflt", "var"] {
            assert!(seen.iter().any(|e| e == want), "missing {want} in {seen:?}");
        }
        assert_eq!(seen.iter().filter(|e| *e == "rep").count(), 2);
        assert!(!seen.iter().any(|e| e == "then" || e == "nope" || e == "never"), "{seen:?}");
        // Validation recurses into nested branches.
        let bad: Automation = serde_json::from_value(json!({"id": "bad", "trigger": {"platform": "event", "event_type": "x"}, "action": [{"if": [], "then": [{"bogus": 1}]}]})).unwrap();
        assert!(eng.save(bad).is_err());
    }

    #[tokio::test]
    async fn wait_for_trigger_waits_and_times_out() {
        let (h, _d) = hub();
        h.set_state("binary_sensor.door", "off", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let mut rx = h.bus.subscribe();
        eng.save(serde_json::from_value(json!({
            "id": "w", "mode": "parallel", "trigger": {"platform": "event", "event_type": "go"},
            "action": [
                {"wait_for_trigger": [{"platform": "state", "entity_id": "binary_sensor.door", "to": "on"}], "timeout": 2},
                {"event": "after", "event_data": {"to": "{{ wait.trigger.to_state.state if wait.trigger else 'timeout' }}"}}
            ]
        })).unwrap())
        .unwrap();
        eng.trigger("w", json!({}), Context::new(), false);
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.set_state("binary_sensor.door", "on", Default::default(), Context::new());
        let got = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let ev = rx.recv().await.unwrap();
                if ev.event_type == "after" {
                    return ev.data["to"].clone();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(got, json!("on"));
        // Timeout path.
        eng.save(serde_json::from_value(json!({
            "id": "w2", "trigger": {"platform": "event", "event_type": "go"},
            "action": [{"wait_for_trigger": {"platform": "event", "event_type": "never"}, "timeout": {"milliseconds": 100}, "continue_on_timeout": false}, {"event": "unreachable"}]
        })).unwrap())
        .unwrap();
        eng.trigger("w2", json!({}), Context::new(), false);
        assert!(wait_for(|| eng.traces("w2").first().is_some_and(|t| t.outcome == "stopped")).await);
    }

    async fn next_event(rx: &mut tokio::sync::broadcast::Receiver<Arc<Event>>, kind: &str) -> Option<Value> {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let ev = rx.recv().await.ok()?;
                if ev.event_type == kind {
                    return Some(ev.data.to_value());
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    fn attrs(v: Value) -> crate::core::Attributes {
        v.as_object().cloned().unwrap_or_default()
    }

    #[tokio::test]
    async fn zone_trigger_enter_leave_by_state_and_gps() {
        let (h, _d) = hub();
        h.set_state("zone.home", "0", attrs(json!({"friendly_name": "Home", "latitude": 52.0, "longitude": 4.0, "radius": 100})), Context::new());
        h.set_state("zone.work", "0", attrs(json!({"friendly_name": "Work", "latitude": 52.1, "longitude": 4.1, "radius": 200})), Context::new());
        h.set_state("person.anna", "not_home", Default::default(), Context::new());
        h.set_state("device_tracker.phone", "not_home", attrs(json!({"latitude": 52.2, "longitude": 4.2, "gps_accuracy": 10})), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let hit = json!({"event": "hit", "event_data": {"who": "{{ trigger.entity_id }}", "ev": "{{ trigger.event }}", "zone": "{{ trigger.zone.entity_id }}"}});
        eng.save(serde_json::from_value(json!({"id": "home_enter", "mode": "parallel", "trigger": {"trigger": "zone", "entity_id": ["person.anna"], "zone": "zone.home", "event": "enter"}, "action": [hit]})).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({"id": "home_leave", "mode": "parallel", "trigger": {"trigger": "zone", "entity_id": "person.anna", "zone": "zone.home", "event": "leave"}, "action": [hit]})).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({"id": "work_enter", "mode": "parallel", "trigger": {"platform": "zone", "entity_id": "device_tracker.phone", "zone": "zone.work"}, "action": [hit]})).unwrap()).unwrap();
        let mut rx = h.bus.subscribe();
        // No GPS: the state names the zone.
        h.set_state("person.anna", "home", Default::default(), Context::new());
        assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"who": "person.anna", "ev": "enter", "zone": "zone.home"})));
        h.set_state("person.anna", "Work", Default::default(), Context::new());
        assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"who": "person.anna", "ev": "leave", "zone": "zone.home"})));
        // GPS: ~50 m from the work zone centre, state not updated yet.
        h.set_state("device_tracker.phone", "not_home", attrs(json!({"latitude": 52.1004, "longitude": 4.1, "gps_accuracy": 10})), Context::new());
        assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"who": "device_tracker.phone", "ev": "enter", "zone": "zone.work"})));
        // Moving inside the zone does not fire again.
        h.set_state("device_tracker.phone", "Work", attrs(json!({"latitude": 52.1001, "longitude": 4.1, "gps_accuracy": 10})), Context::new());
        assert_eq!(next_event(&mut rx, "hit").await, None);
        assert!(parse_trigger(&json!({"trigger": "zone", "entity_id": "person.a", "zone": "home"})).is_err());
        assert!(parse_trigger(&json!({"trigger": "zone", "entity_id": "person.a", "zone": "zone.home", "event": "arrive"})).is_err());
    }

    #[tokio::test]
    async fn tag_trigger_matches_tag_and_device() {
        let (h, _d) = hub();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save(serde_json::from_value(json!({"id": "tag_any", "mode": "parallel", "trigger": {"trigger": "tag", "tag_id": ["abc", "def"]}, "action": {"event": "hit", "event_data": {"t": "{{ trigger.tag_id }}", "d": "{{ trigger.device_id }}"}}})).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({"id": "tag_dev", "mode": "parallel", "trigger": {"trigger": "tag", "tag_id": "xyz", "device_id": "phone1"}, "action": {"event": "hit_dev"}})).unwrap()).unwrap();
        let mut rx = h.bus.subscribe();
        let scan = |tag: &str, dev: &str| h.bus.fire(Event::new(EVENT_TAG_SCANNED, json!({"tag_id": tag, "device_id": dev}), Context::new()));
        scan("nope", "phone1");
        scan("def", "phone2");
        assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"t": "def", "d": "phone2"})));
        let mut rx = h.bus.subscribe();
        scan("xyz", "phone2");
        assert_eq!(next_event(&mut rx, "hit_dev").await, None, "other device");
        scan("xyz", "phone1");
        assert!(next_event(&mut rx, "hit_dev").await.is_some());
        assert!(parse_trigger(&json!({"trigger": "tag"})).is_err());
    }

    #[tokio::test]
    async fn conversation_trigger_runs_and_answers() {
        let (h, _d) = hub();
        h.services.set_owner("light.party", virtual_owner("t"));
        h.set_state("light.party", "off", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save(serde_json::from_value(json!({
            "id": "party", "trigger": {"trigger": "conversation", "command": ["turn on the party", "[it's ]party time"]},
            "action": [{"action": "light.turn_on", "target": {"entity_id": "light.party"}}, {"set_conversation_response": "Let's party, {{ trigger.sentence | lower }}"}]
        })).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({
            "id": "music", "trigger": {"trigger": "conversation", "command": "play {album} by {artist}"},
            "action": [{"set_conversation_response": "Playing {{ trigger.slots.album }} by {{ trigger.slots.artist }}"}]
        })).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({"id": "quiet", "trigger": {"trigger": "conversation", "command": "(be|stay) quiet"}, "action": [{"event": "shh"}]})).unwrap()).unwrap();
        eng.save(serde_json::from_value(json!({"id": "off", "enabled": false, "trigger": {"trigger": "conversation", "command": "disabled one"}, "action": [{"set_conversation_response": "no"}]})).unwrap()).unwrap();

        let (reply, ran) = eng.handle_sentence("It's party time!", Context::new(), None).await.unwrap();
        assert_eq!(reply, "Let's party, it's party time!");
        assert_eq!(ran, vec!["automation.party"]);
        assert!(h.states.is_state("light.party", "on"));
        assert_eq!(eng.traces("party")[0].conversation_response, Some(json!("Let's party, it's party time!")));
        let (reply, _) = eng.handle_sentence("play Abbey Road by The Beatles", Context::new(), None).await.unwrap();
        assert_eq!(reply, "Playing Abbey Road by The Beatles");
        // No set_conversation_response → "Done".
        assert_eq!(eng.handle_sentence("stay quiet", Context::new(), None).await.unwrap().0, "Done");
        assert!(eng.handle_sentence("disabled one", Context::new(), None).await.is_none(), "disabled automations do not answer");
        assert!(eng.handle_sentence("what's the weather", Context::new(), None).await.is_none());
        let bad: Automation = serde_json::from_value(json!({"alias": "bad", "trigger": {"trigger": "conversation", "command": "(a|b"}, "action": {"event": "x"}})).unwrap();
        assert!(eng.save(bad).unwrap_err().to_string().contains("sentence"));
    }
}
