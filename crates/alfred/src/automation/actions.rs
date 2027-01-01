//! Action sequence runner (shared by automations and scripts).

use super::conditions;
use super::model::parse_duration;
use crate::core::{bus::recv, Context, Hub, Target, EVENT_STATE_CHANGED};
use crate::template;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct TraceStep {
    pub path: String,
    pub at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub result: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Variables this step set or changed (new values), for the trace timeline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Trace {
    pub run_id: String,
    pub started: DateTime<Utc>,
    pub finished: Option<DateTime<Utc>>,
    pub trigger: Value,
    pub steps: Vec<TraceStep>,
    pub error: Option<String>,
    /// "finished" | "conditions_failed" | "stopped" | "error" | "aborted" | "running"
    pub outcome: String,
    /// Variables the run started with (script fields, automation `variables`; not `trigger` / `this`).
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub variables: Map<String, Value>,
    /// Reply set by `set_conversation_response` (conversation triggers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_response: Option<Value>,
}

impl Trace {
    pub fn new(trigger: Value) -> Self {
        Self {
            run_id: ulid::Ulid::new().to_string(),
            started: Utc::now(),
            finished: None,
            trigger,
            steps: vec![],
            error: None,
            outcome: "running".into(),
            variables: Map::new(),
            conversation_response: None,
        }
    }
}

pub type SharedTrace = Arc<Mutex<Trace>>;

#[derive(Debug, PartialEq)]
pub enum Flow {
    Continue,
    Stop,
}

pub struct Runner {
    pub hub: Arc<Hub>,
    pub trace: SharedTrace,
    pub context: Context,
    /// Retry failing service calls (retries, interval): the automation's
    /// `recovery` settings. `None` = fail at once.
    pub retry: Option<(u32, Duration)>,
    /// Shared with the engine: a newer trigger cancels a pending retry.
    pub retry_state: Arc<RetryState>,
    /// Late run (caught-up trigger): when it was due. A call is skipped if its
    /// target got a command from elsewhere after this.
    pub stale_since: Option<DateTime<Utc>>,
    /// Context ids of this run's own calls (their commands are not "newer").
    pub own: Mutex<std::collections::HashSet<String>>,
    /// Save the run at top-level delays so it can continue after a restart.
    pub checkpoint: Option<Checkpoint>,
    /// Who started the run (a person / token): every step is authorized as them,
    /// nested scripts and scenes inherit it. `None`: the hub (triggers, schedules).
    pub actor: Option<Arc<crate::auth::Actor>>,
}

/// Where a resumable run is saved (`storage key`) and what identifies it.
pub struct Checkpoint {
    pub key: String,
    pub base: Map<String, Value>,
}

/// Saved state of a run sleeping in a top-level delay.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct SavedRun {
    pub automation: String,
    /// The automation's actions when saved: a changed automation is not resumed.
    pub actions: String,
    pub trigger: Value,
    /// Index of the action after the delay.
    pub index: usize,
    pub resume_at: DateTime<Utc>,
    pub vars: Map<String, Value>,
}

/// Deletes the saved run when the delay ends ([`SavedGuard::finish`]) or the
/// run is cancelled, but keeps it when the run is dropped mid-delay because the
/// hub is shutting down (that is what it is for).
pub struct SavedGuard {
    hub: Arc<Hub>,
    key: String,
    finished: bool,
}

impl SavedGuard {
    pub fn new(hub: Arc<Hub>, key: String) -> Self {
        Self { hub, key, finished: false }
    }

    /// The delay completed: the checkpoint is spent, even during shutdown
    /// (otherwise the steps after it would run again after the restart).
    pub fn finish(mut self) {
        self.finished = true;
    }
}

impl Drop for SavedGuard {
    fn drop(&mut self) {
        if self.finished || !self.hub.is_shutting_down() {
            let _ = self.hub.storage.delete(&self.key);
        }
    }
}

/// Delays shorter than this are not worth a write (SD card).
const CHECKPOINT_MIN: Duration = Duration::from_secs(30);

impl Runner {
    pub fn new(hub: Arc<Hub>, trace: SharedTrace, context: Context) -> Self {
        Self { hub, trace, context, retry: None, retry_state: Default::default(), stale_since: None, own: Default::default(), checkpoint: None, actor: None }
    }
}

/// Retry bookkeeping of one run, shared with the engine.
#[derive(Default)]
pub struct RetryState {
    waiting: std::sync::atomic::AtomicBool,
    cancel: tokio::sync::Notify,
}

impl RetryState {
    /// Cancel a pending retry wait (a newer trigger replaces it). `true` if the
    /// run was waiting to retry.
    pub fn supersede(&self) -> bool {
        let waiting = self.waiting.load(std::sync::atomic::Ordering::SeqCst);
        if waiting {
            self.cancel.notify_one();
        }
        waiting
    }
}

/// A run whose pending retry was cancelled by a newer trigger.
#[derive(Debug)]
pub struct Superseded;

impl std::fmt::Display for Superseded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("retry cancelled: a newer trigger started this automation again")
    }
}

impl std::error::Error for Superseded {}

const MAX_STEPS: usize = 500;

/// HA device actions (`device_id` + `domain` + `type`, as used by blueprints) mapped to
/// service calls: `notify` → the device's `notify.mobile_app_<name>` (else `notify.notify`),
/// `turn_on` / `turn_off` / `toggle` → the entity's (or the device's) service.
fn device_action(
    hub: &Arc<Hub>,
    o: &Map<String, Value>,
    kind: &str,
    dev_id: &str,
    vars: &Map<String, Value>,
) -> Result<(String, String, Target, Map<String, Value>)> {
    let mut data = Map::new();
    match kind {
        "notify" => {
            for k in ["message", "title", "data"] {
                if let Some(v) = o.get(k) {
                    data.insert(k.into(), template::render_json(hub, v, vars)?);
                }
            }
            let svc = hub
                .registry
                .device(dev_id)
                .map(|d| format!("mobile_app_{}", crate::core::slugify(&d.name)))
                .filter(|s| hub.services.has("notify", s))
                .unwrap_or_else(|| "notify".into());
            Ok(("notify".into(), svc, Target::default(), data))
        }
        _ if o.contains_key("entity_id") => {
            let rendered = template::render_json(hub, &Value::Object(o.clone()), vars)?;
            let (domain, service, entity_id, data) = super::device::action(rendered.as_object().unwrap_or(o))?;
            Ok((domain, service, Target { entity_id: vec![entity_id], ..Default::default() }, data))
        }
        "turn_on" | "turn_off" | "toggle" => {
            let entity = o.get("entity_id").map(|e| template::render_json(hub, e, vars)).transpose()?;
            let ids = entity.as_ref().map(crate::core::value_to_list).unwrap_or_default();
            let domain = ids.first().and_then(|e| e.split_once('.')).map(|(d, _)| d.to_owned()).unwrap_or_else(|| "homeassistant".into());
            let target = if ids.is_empty() {
                Target { device_id: vec![dev_id.to_owned()], ..Default::default() }
            } else {
                Target { entity_id: ids, ..Default::default() }
            };
            Ok((domain, kind.to_owned(), target, data))
        }
        other => bail!("device action type '{other}' is not supported"),
    }
}

impl Runner {
    /// A service call, retried per `self.retry` while it fails (device
    /// offline, network down). Each failed attempt is a trace step.
    /// `Ok(None)`: skipped because someone else has acted on the target since
    /// (a retry or a late run must not undo a newer command).
    async fn call(&self, p: &str, domain: &str, service: &str, target: Target, data: Map<String, Value>) -> Result<Option<crate::core::CallResult>> {
        let mut attempt = 1u32;
        let cutoff = self.stale_since.unwrap_or_else(Utc::now);
        let ids = {
            let mut t = target.clone();
            if let Some(v) = data.get("entity_id") {
                t.entity_id.extend(crate::core::value_to_list(v));
            }
            self.hub.resolve_target(&t)
        };
        loop {
            if attempt > 1 || self.stale_since.is_some() {
                if let Some((id, c)) = self.newer_command(&ids, cutoff) {
                    let who = if c.context.user_id.is_some() { "a user" } else { "another automation, script or schedule" };
                    let at = c.at.with_timezone(&self.hub.core_config().tz()).format("%H:%M:%S");
                    let why = format!("skipped: {id} got a newer command ({}) from {who} at {at}", c.service);
                    self.step(p, json!({ "skipped": why, "service": format!("{domain}.{service}") }), None);
                    return Ok(None);
                }
            }
            let ctx = self.context.child();
            self.own.lock().insert(ctx.id.clone());
            match self.hub.call_service_by(self.actor.as_ref(), domain, service, target.clone(), data.clone(), ctx.clone()).await {
                Ok(r) => {
                    if let Some(due) = self.stale_since {
                        for id in &ids {
                            self.hub.backdate_command(id, &ctx.id, due);
                        }
                    }
                    return Ok(Some(r));
                }
                // Not allowed for this caller: retrying will not change that.
                Err(e) if crate::auth::actor::deny_of(&e).is_some() || crate::auth::actor::step_up_of(&e).is_some() => return Err(e),
                Err(e) => {
                    let Some((retries, every)) = self.retry else { return Err(e) };
                    if attempt > retries {
                        return Err(e.context(format!("gave up after {attempt} attempts")));
                    }
                    self.step(p, json!({ "retry_in_s": every.as_secs(), "attempt": attempt }), Some(format!("{e:#}")));
                    let st = &self.retry_state;
                    st.waiting.store(true, std::sync::atomic::Ordering::SeqCst);
                    let cancelled = tokio::select! {
                        _ = tokio::time::sleep(every) => false,
                        _ = st.cancel.notified() => true,
                    };
                    st.waiting.store(false, std::sync::atomic::Ordering::SeqCst);
                    if cancelled {
                        return Err(Superseded.into());
                    }
                    attempt += 1;
                }
            }
        }
    }

    /// A command on one of `ids` after `cutoff` that this run did not send.
    fn newer_command(&self, ids: &[String], cutoff: DateTime<Utc>) -> Option<(String, crate::core::Command)> {
        let own = self.own.lock();
        let mine =
            |c: &Context| c.id == self.context.id || own.contains(&c.id) || c.parent_id.as_ref().is_some_and(|p| *p == self.context.id || own.contains(p));
        ids.iter().find_map(|id| self.hub.last_command(id).filter(|c| c.at > cutoff && !mine(&c.context)).map(|c| (id.clone(), c)))
    }

    fn step(&self, path: &str, result: Value, error: Option<String>) {
        let mut t = self.trace.lock();
        if t.steps.len() < MAX_STEPS {
            t.steps.push(TraceStep { path: path.to_owned(), at: Utc::now(), result, error, changed: None });
        }
    }

    /// Attach the variables an action changed to its own step (only when that step is the
    /// latest one, i.e. a leaf action; blocks like `if` / `choose` leave it to their children).
    fn note_changes(&self, path: &str, before: &Map<String, Value>, after: &Map<String, Value>) {
        let changed: Map<String, Value> =
            after.iter().filter(|(k, v)| k.as_str() != "repeat" && before.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
        if changed.is_empty() {
            return;
        }
        let mut t = self.trace.lock();
        if let Some(last) = t.steps.last_mut().filter(|s| s.path == path) {
            last.changed = Some(changed);
        }
    }

    pub fn run<'a>(&'a self, actions: &'a [Value], vars: &'a mut Map<String, Value>, path: &'a str) -> BoxFuture<'a, Result<Flow>> {
        self.run_from(actions, vars, path, 0)
    }

    /// Run `actions[start..]` (resuming a saved run).
    pub fn run_from<'a>(&'a self, actions: &'a [Value], vars: &'a mut Map<String, Value>, path: &'a str, start: usize) -> BoxFuture<'a, Result<Flow>> {
        Box::pin(async move {
            for (i, a) in actions.iter().enumerate().skip(start) {
                let p = format!("{path}/{i}");
                let enabled = a.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                if !enabled {
                    continue;
                }
                let continue_on_error = a.get("continue_on_error").and_then(Value::as_bool).unwrap_or(false);
                let before = vars.clone();
                let r = self.one(a, vars, &p).await;
                self.note_changes(&p, &before, vars);
                match r {
                    Ok(Flow::Continue) => {}
                    Ok(Flow::Stop) => return Ok(Flow::Stop),
                    Err(e) if continue_on_error => self.step(&p, Value::Null, Some(format!("{e:#} (continued)"))),
                    Err(e) => {
                        self.step(&p, Value::Null, Some(format!("{e:#}")));
                        return Err(e);
                    }
                }
            }
            Ok(Flow::Continue)
        })
    }

    async fn one(&self, a: &Value, vars: &mut Map<String, Value>, p: &str) -> Result<Flow> {
        let o = a.as_object().ok_or_else(|| anyhow!("action must be an object"))?;
        let hub = &self.hub;

        if let Some(svc) = o.get("service").or_else(|| o.get("action")).and_then(Value::as_str) {
            let svc = template::render(hub, svc, vars)?;
            let (domain, service) = svc.split_once('.').ok_or_else(|| anyhow!("service must be 'domain.service', got '{svc}'"))?;
            let target: Target = match o.get("target") {
                Some(t) => serde_json::from_value(template::render_json(hub, t, vars)?)?,
                None => Target::default(),
            };
            let data = match o.get("data").or_else(|| o.get("data_template")) {
                Some(d) => template::render_json(hub, d, vars)?.as_object().cloned().unwrap_or_default(),
                None => Map::new(),
            };
            let mut data = data;
            if let Some(e) = o.get("entity_id") {
                data.insert("entity_id".into(), template::render_json(hub, e, vars)?);
            }
            let Some(res) = self.call(p, domain, service, target, data).await? else { return Ok(Flow::Continue) };
            if let Some(var) = o.get("response_variable").and_then(Value::as_str) {
                vars.insert(var.to_owned(), res.response.clone());
            }
            self.step(
                p,
                json!({ "service": svc, "changed": res.changed_states.iter().map(|s| format!("{}={}", s.entity_id, s.state)).collect::<Vec<_>>() }),
                None,
            );
            return Ok(Flow::Continue);
        }

        if let (Some(dev), Some(kind)) = (o.get("device_id"), o.get("type").and_then(Value::as_str)) {
            let dev = template::render_json(hub, dev, vars)?;
            let dev_id = dev.as_str().unwrap_or_default().to_owned();
            let (domain, service, target, data) = device_action(hub, o, kind, &dev_id, vars)?;
            let Some(res) = self.call(p, &domain, &service, target, data).await? else { return Ok(Flow::Continue) };
            self.step(p, json!({ "service": format!("{domain}.{service}"), "device_id": dev_id, "changed": res.changed_states.iter().map(|s| format!("{}={}", s.entity_id, s.state)).collect::<Vec<_>>() }), None);
            return Ok(Flow::Continue);
        }

        if let Some(d) = o.get("delay") {
            let d = match d {
                Value::String(s) if s.contains("{{") => parse_duration(&Value::String(template::render(hub, s, vars)?))?,
                other => parse_duration(other)?,
            };
            self.step(p, json!({ "delay_s": d.as_secs_f64() }), None);
            // Top-level delay of a resumable run: save where to continue.
            let top = p.strip_prefix("action/").and_then(|i| i.parse::<usize>().ok());
            let saved = match (&self.checkpoint, top) {
                (Some(c), Some(i)) if d >= CHECKPOINT_MIN => {
                    let mut v = c.base.clone();
                    v.insert("index".into(), json!(i + 1));
                    let resume_at = chrono::Duration::from_std(d).ok().and_then(|d| Utc::now().checked_add_signed(d)).unwrap_or(DateTime::<Utc>::MAX_UTC);
                    v.insert("resume_at".into(), json!(resume_at));
                    v.insert("vars".into(), Value::Object(vars.clone()));
                    match hub.storage.set(&c.key, &Value::Object(v)) {
                        Ok(()) => Some(SavedGuard::new(hub.clone(), c.key.clone())),
                        Err(e) => {
                            tracing::warn!("saving run for resume: {e:#}");
                            None
                        }
                    }
                }
                _ => None,
            };
            tokio::time::sleep(d).await;
            if let Some(g) = saved {
                g.finish();
            }
            return Ok(Flow::Continue);
        }

        if let Some(t) = o.get("wait_template").and_then(Value::as_str) {
            let timeout = o.get("timeout").map(parse_duration).transpose()?;
            let completed = self.wait_template(t, vars, timeout).await?;
            vars.insert("wait".into(), json!({ "completed": completed }));
            self.step(p, json!({ "completed": completed }), None);
            let cont = o.get("continue_on_timeout").and_then(Value::as_bool).unwrap_or(true);
            return Ok(if completed || cont { Flow::Continue } else { Flow::Stop });
        }

        if let Some(trigs) = o.get("wait_for_trigger") {
            let timeout = o.get("timeout").map(parse_duration).transpose()?;
            let (fired, remaining) = self.wait_for_trigger(trigs, timeout).await?;
            let completed = !fired.is_null();
            vars.insert("wait".into(), json!({ "trigger": fired, "remaining": remaining, "completed": completed }));
            self.step(p, json!({ "trigger": fired }), None);
            let cont = o.get("continue_on_timeout").and_then(Value::as_bool).unwrap_or(true);
            return Ok(if completed || cont { Flow::Continue } else { Flow::Stop });
        }

        if o.contains_key("condition") {
            let ok = conditions::check(hub, a, vars)?;
            self.step(p, json!({ "result": ok }), None);
            return Ok(if ok { Flow::Continue } else { Flow::Stop });
        }

        if let Some(ev) = o.get("event").and_then(Value::as_str) {
            if let Some(a) = &self.actor {
                a.may_fire(ev)?;
            }
            let data = match o.get("event_data") {
                Some(d) => template::render_json(hub, d, vars)?,
                None => json!({}),
            };
            // Automations listening for it run as this caller too.
            hub.bus.fire(crate::core::Event::new(ev, data, self.context.child()).with_actor(self.actor.clone()));
            self.step(p, json!({ "event": ev }), None);
            return Ok(Flow::Continue);
        }

        if let Some(opts) = o.get("choose") {
            let opts: Vec<Value> = match opts {
                Value::Array(a) => a.clone(),
                other => vec![other.clone()],
            };
            for (i, opt) in opts.iter().enumerate() {
                let conds = as_list(opt.get("conditions"));
                if conditions::check_all(hub, &conds, vars)? {
                    self.step(p, json!({ "choice": i }), None);
                    let seq = as_list(opt.get("sequence"));
                    return self.run(&seq, vars, &format!("{p}/choose/{i}")).await;
                }
            }
            if let Some(def) = o.get("default") {
                self.step(p, json!({ "choice": "default" }), None);
                let seq = as_list(Some(def));
                return self.run(&seq, vars, &format!("{p}/default")).await;
            }
            self.step(p, json!({ "choice": null }), None);
            return Ok(Flow::Continue);
        }

        if let Some(cond) = o.get("if") {
            let conds = as_list(Some(cond));
            let ok = conditions::check_all(hub, &conds, vars)?;
            self.step(p, json!({ "if": ok }), None);
            let branch = if ok { o.get("then") } else { o.get("else") };
            if let Some(b) = branch {
                let seq = as_list(Some(b));
                return self.run(&seq, vars, &format!("{p}/{}", if ok { "then" } else { "else" })).await;
            }
            return Ok(Flow::Continue);
        }

        if let Some(r) = o.get("repeat") {
            return self.repeat(r, vars, p).await;
        }

        if let Some(par) = o.get("parallel").and_then(Value::as_array) {
            let futs = par.iter().enumerate().map(|(i, branch)| {
                let seq = as_list(Some(branch));
                let mut v = vars.clone();
                let path = format!("{p}/parallel/{i}");
                async move { self.run(&seq, &mut v, &path).await }
            });
            for r in futures::future::join_all(futs).await {
                r?;
            }
            return Ok(Flow::Continue);
        }

        // HA `sequence` action: run a nested list in order (common inside `parallel`).
        if let Some(seq) = o.get("sequence") {
            let seq = as_list(Some(seq));
            return self.run(&seq, vars, &format!("{p}/sequence")).await;
        }

        if let Some(scene) = o.get("scene").and_then(Value::as_str) {
            hub.call_service_by(self.actor.as_ref(), "scene", "turn_on", Target::entities([scene]), Map::new(), self.context.child()).await?;
            self.step(p, json!({ "scene": scene }), None);
            return Ok(Flow::Continue);
        }

        if let Some(msg) = o.get("notify") {
            let message = template::render(hub, msg.as_str().unwrap_or(&msg.to_string()), vars)?;
            let title = o.get("title").and_then(Value::as_str).map(|t| template::render(hub, t, vars)).transpose()?;
            let mut data = Map::new();
            data.insert("message".into(), json!(message));
            if let Some(t) = &title {
                data.insert("title".into(), json!(t));
            }
            let target = o.get("target").and_then(Value::as_str).unwrap_or("notify");
            if hub.services.has("notify", target) {
                hub.call_service_by(self.actor.as_ref(), "notify", target, Target::default(), data, self.context.child()).await?;
            } else {
                hub.notify(title.as_deref().unwrap_or("Alfred"), &message);
            }
            self.step(p, json!({ "message": message }), None);
            return Ok(Flow::Continue);
        }

        if let Some(prompt) = o.get("ai").and_then(Value::as_str) {
            let prompt = template::render(hub, prompt, vars)?;
            if !hub.services.has("ai", "ask") {
                bail!("AI is not configured");
            }
            let mut data = Map::new();
            data.insert("prompt".into(), json!(prompt));
            let res = hub.call_service_by(self.actor.as_ref(), "ai", "ask", Target::default(), data, self.context.child()).await?;
            vars.insert("ai_response".into(), res.response.clone());
            self.step(p, res.response, None);
            return Ok(Flow::Continue);
        }

        if let Some(v) = o.get("variables").and_then(Value::as_object) {
            for (k, val) in v {
                let r = template::render_json(hub, val, vars)?;
                vars.insert(k.clone(), r);
            }
            self.step(p, json!({ "variables": v.keys().collect::<Vec<_>>() }), None);
            return Ok(Flow::Continue);
        }

        if let Some(v) = o.get("set_conversation_response") {
            let r = template::render_json(hub, v, vars)?;
            self.step(p, json!({ "conversation_response": r }), None);
            self.trace.lock().conversation_response = Some(r);
            return Ok(Flow::Continue);
        }

        if let Some(reason) = o.get("stop") {
            let error = o.get("error").and_then(Value::as_bool).unwrap_or(false);
            // `response_variable`: the script returns that variable (HA `stop` + response).
            if let Some(var) = o.get("response_variable").and_then(Value::as_str) {
                let v = vars.get(var).cloned().ok_or_else(|| anyhow::anyhow!("stop: response variable '{var}' is not set"))?;
                vars.insert("response".into(), v);
            }
            self.step(p, json!({ "stop": reason }), None);
            if error {
                bail!("stopped: {}", reason.as_str().unwrap_or("error"));
            }
            return Ok(Flow::Stop);
        }

        bail!("unknown action: {}", Value::Object(o.clone()))
    }

    async fn repeat(&self, r: &Value, vars: &mut Map<String, Value>, p: &str) -> Result<Flow> {
        let seq = as_list(r.get("sequence"));
        let max_iter = 10_000usize;
        let hub = &self.hub;
        let set_index = |vars: &mut Map<String, Value>, i: usize, item: Option<&Value>| {
            let mut rep = json!({ "index": i + 1, "first": i == 0 });
            if let Some(item) = item {
                rep["item"] = item.clone();
            }
            vars.insert("repeat".into(), rep);
        };
        if let Some(count) = r.get("count") {
            let n = match count {
                Value::String(s) => template::render(hub, s, vars)?.trim().parse::<f64>()? as usize,
                other => other.as_f64().unwrap_or(0.0) as usize,
            };
            for i in 0..n.min(max_iter) {
                set_index(vars, i, None);
                if self.run(&seq, vars, &format!("{p}/repeat/{i}")).await? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
        } else if let Some(items) = r.get("for_each") {
            let items = match template::render_json(hub, items, vars)? {
                Value::Array(a) => a,
                other => vec![other],
            };
            for (i, item) in items.iter().enumerate().take(max_iter) {
                set_index(vars, i, Some(item));
                if self.run(&seq, vars, &format!("{p}/repeat/{i}")).await? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
        } else if let Some(w) = r.get("while") {
            let conds = as_list(Some(w));
            for i in 0..max_iter {
                set_index(vars, i, None);
                if !conditions::check_all(hub, &conds, vars)? {
                    break;
                }
                if self.run(&seq, vars, &format!("{p}/repeat/{i}")).await? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
        } else if let Some(u) = r.get("until") {
            let conds = as_list(Some(u));
            for i in 0..max_iter {
                set_index(vars, i, None);
                if self.run(&seq, vars, &format!("{p}/repeat/{i}")).await? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
                if conditions::check_all(hub, &conds, vars)? {
                    break;
                }
            }
        } else {
            bail!("repeat needs count, for_each, while or until");
        }
        Ok(Flow::Continue)
    }

    /// Wait until one of `trigs` fires (event-driven triggers only). Returns the
    /// trigger variables (Null on timeout) and seconds remaining.
    async fn wait_for_trigger(&self, trigs: &Value, timeout: Option<Duration>) -> Result<(Value, Option<f64>)> {
        let hub = &self.hub;
        let parsed: Vec<super::model::Trigger> = as_list(Some(trigs)).iter().map(super::model::parse_trigger).collect::<Result<_>>()?;
        // Released on every exit, the run being aborted (script stopped) included.
        let mut topics = super::engine::TriggerTopics::default();
        for t in &parsed {
            match t {
                super::model::Trigger::Time { .. }
                | super::model::Trigger::TimePattern { .. }
                | super::model::Trigger::Sun { .. }
                | super::model::Trigger::Calendar { .. }
                | super::model::Trigger::Start => bail!("wait_for_trigger supports state, numeric_state, event, webhook, mqtt and template triggers"),
                super::model::Trigger::Mqtt { topic, .. } => topics.add(topic),
                _ => {}
            }
        }
        // Entities each trigger reads (state changes of others are skipped early).
        let refs: Vec<_> = parsed.iter().map(super::engine::trigger_entities).collect();
        let mut last: Vec<bool> = parsed
            .iter()
            .map(|t| match t {
                super::model::Trigger::Template { value_template, .. } => template::render_bool(hub, value_template, &Map::new()).unwrap_or(false),
                _ => false,
            })
            .collect();
        let mut rx = hub.bus.subscribe();
        let start = std::time::Instant::now();
        let wait = async {
            while let Some(ev) = recv(&mut rx).await {
                for (i, t) in parsed.iter().enumerate() {
                    if let Some(v) = super::engine::match_wait_trigger(hub, t, refs[i].as_ref(), &ev, &mut last[i]) {
                        // `for:` — the entity must keep that state for the duration.
                        let hold = match t {
                            super::model::Trigger::State { r#for: Some(d), .. } | super::model::Trigger::NumericState { r#for: Some(d), .. } => Some(*d),
                            _ => None,
                        };
                        let Some(d) = hold else { return v };
                        let eid = v["entity_id"].as_str().unwrap_or("").to_owned();
                        let mut rx2 = hub.bus.subscribe();
                        let changed = tokio::time::timeout(d, async {
                            while let Some(e) = recv(&mut rx2).await {
                                if e.state_change()
                                    .is_some_and(|c| c.entity_id == eid && c.old_state.as_ref().map(|s| &s.state) != c.new_state.as_ref().map(|s| &s.state))
                                {
                                    return;
                                }
                            }
                        })
                        .await;
                        if changed.is_err() {
                            return v;
                        }
                    }
                }
            }
            Value::Null
        };
        let fired = match timeout {
            Some(d) => tokio::time::timeout(d, wait).await.unwrap_or(Value::Null),
            None => wait.await,
        };
        drop(topics);
        let remaining = timeout.map(|d| d.saturating_sub(start.elapsed()).as_secs_f64());
        Ok((fired, remaining))
    }

    async fn wait_template(&self, t: &str, vars: &Map<String, Value>, timeout: Option<Duration>) -> Result<bool> {
        let hub = &self.hub;
        if template::render_bool(hub, t, vars)? {
            return Ok(true);
        }
        let mut rx = hub.bus.subscribe();
        let wait = async {
            while let Some(ev) = recv(&mut rx).await {
                if ev.event_type == EVENT_STATE_CHANGED && template::render_bool(hub, t, vars).unwrap_or(false) {
                    return true;
                }
            }
            false
        };
        Ok(match timeout {
            Some(d) => tokio::time::timeout(d, wait).await.unwrap_or(false),
            None => wait.await,
        })
    }
}

pub fn as_list(v: Option<&Value>) -> Vec<Value> {
    match v {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    #[test]
    fn checkpoint_is_kept_only_when_the_delay_is_interrupted_by_shutdown() {
        let (s, d) = Storage::temp();
        let hub = Hub::new(s.clone(), d.path().to_owned()).unwrap();
        s.set("automation_runs/a", &1).unwrap();
        s.set("automation_runs/b", &1).unwrap();
        hub.trigger_shutdown();
        // Delay finished just as shutdown began: the steps after it ran (or are
        // running), so the checkpoint must go or they run again after restart.
        SavedGuard::new(hub.clone(), "automation_runs/a".into()).finish();
        assert_eq!(s.get::<i32>("automation_runs/a").unwrap(), None);
        // Dropped mid-delay by the shutdown: kept for resume.
        drop(SavedGuard::new(hub.clone(), "automation_runs/b".into()));
        assert_eq!(s.get::<i32>("automation_runs/b").unwrap(), Some(1));
    }
}
