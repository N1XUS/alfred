//! Step-by-step setup flows (Home Assistant "config flow" style), one engine
//! for built-in integrations and process plugins (docs/plugins.md § Flows).
//!
//! A flow is a short-lived conversation: the handler answers every step with a
//! [`FlowResult`] — a form to fill, a menu, a progress spinner, an external
//! page to visit — until it either creates a config entry or aborts. Flows
//! live in memory only; they expire after [`FLOW_TTL`] without activity.

use crate::core::Hub;
use crate::integrations::{validate_options, ConfigEntry, EntryStatus, Integration, IntegrationManager};
use crate::plugins::PluginManager;
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// Idle flows are dropped after this long.
pub const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Max flows in progress at once (each holds a little handler state).
pub const MAX_FLOWS: usize = 32;
/// How often a `progress` step is re-run until it finishes.
pub const PROGRESS_POLL: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(1) };
/// A `progress` step that has not finished after this long aborts the flow.
pub const PROGRESS_MAX: Duration = Duration::from_secs(10 * 60);

/// One step's answer. Wire shape (plugins and API): `{"type": "form", ...}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FlowResult {
    /// Show a form (JSON Schema). `errors`: field name (or `base`) → message.
    Form {
        step_id: String,
        #[serde(default = "empty_schema")]
        schema: Value,
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        errors: Map<String, Value>,
        /// Text shown above the form (`{placeholder}`s filled from `placeholders`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        placeholders: Map<String, Value>,
        /// The submit button finishes the flow ("Create" instead of "Next").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_step: Option<bool>,
    },
    /// Pick one of `options`; the pick becomes the next `step_id`.
    Menu {
        step_id: String,
        options: Vec<MenuOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Working (pairing, waiting for a button press…). The hub re-runs the
    /// step with no input every [`PROGRESS_POLL`] until it returns something else.
    Progress {
        step_id: String,
        #[serde(default)]
        progress_action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Visit `url` (OAuth consent, vendor page); submitting the step
    /// (`{}` or callback data) continues the flow.
    External {
        step_id: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Done: create a config entry. Alfred keeps one options map per entry, so
    /// `data` and `options` are merged (`options` wins).
    CreateEntry {
        title: String,
        #[serde(default)]
        data: Map<String, Value>,
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        options: Map<String, Value>,
    },
    /// Done without an entry (`already_configured`, `no_devices_found`…).
    Abort {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MenuOption {
    pub id: String,
    pub label: String,
}

/// Menu options as `["a", "b"]`, `{"a": "Label"}` or `[{"id", "label"}]`.
impl<'de> Deserialize<'de> for MenuOption {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match v {
            Value::String(s) => Ok(Self { label: s.clone(), id: s }),
            Value::Object(o) => {
                let id = o.get("id").and_then(Value::as_str).ok_or_else(|| serde::de::Error::custom("menu option needs an id"))?.to_owned();
                let label = o.get("label").and_then(Value::as_str).map_or_else(|| id.clone(), str::to_owned);
                Ok(Self { id, label })
            }
            _ => Err(serde::de::Error::custom("menu option must be a string or {id, label}")),
        }
    }
}

fn empty_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl FlowResult {
    pub fn form(step_id: &str, schema: Value) -> Self {
        Self::Form { step_id: step_id.into(), schema, errors: Map::new(), description: None, placeholders: Map::new(), last_step: None }
    }
    pub fn abort(reason: &str) -> Self {
        Self::Abort { reason: reason.into(), description: None }
    }
    pub fn create(title: impl Into<String>, data: Map<String, Value>) -> Self {
        Self::CreateEntry { title: title.into(), data, options: Map::new() }
    }
    /// Mark a form as the final step ("Create" button).
    pub fn last_step(mut self) -> Self {
        if let Self::Form { last_step, .. } = &mut self {
            *last_step = Some(true);
        }
        self
    }
    /// Add an error to a form (no-op for other kinds).
    pub fn with_error(mut self, field: &str, message: impl Into<String>) -> Self {
        if let Self::Form { errors, .. } = &mut self {
            errors.insert(field.into(), Value::String(message.into()));
        }
        self
    }
    pub fn with_description(mut self, text: impl Into<String>) -> Self {
        match &mut self {
            Self::Form { description, .. } | Self::Menu { description, .. } | Self::Progress { description, .. } | Self::External { description, .. } | Self::Abort { description, .. } => {
                *description = Some(text.into());
            }
            Self::CreateEntry { .. } => {}
        }
        self
    }
    pub fn step_id(&self) -> Option<&str> {
        match self {
            Self::Form { step_id, .. } | Self::Menu { step_id, .. } | Self::Progress { step_id, .. } | Self::External { step_id, .. } => Some(step_id),
            _ => None,
        }
    }
    pub fn is_done(&self) -> bool {
        matches!(self, Self::CreateEntry { .. } | Self::Abort { .. })
    }

    /// Sanity checks for results coming from plugins (untrusted).
    pub fn validate(&self) -> Result<()> {
        if let Some(s) = self.step_id() {
            if !valid_id(s) {
                bail!("invalid step_id '{s}' (1-64 chars of a-z, 0-9, _ -)");
            }
        }
        match self {
            Self::Form { schema, .. } if !schema.is_object() => bail!("form schema must be a JSON object"),
            Self::Menu { options, .. } if options.is_empty() || options.iter().any(|o| !valid_id(&o.id)) => bail!("menu needs options with ids of a-z, 0-9, _ -"),
            Self::External { url, .. } if !(url.starts_with("https://") || url.starts_with("http://")) => bail!("external step url must be http(s)"),
            Self::CreateEntry { title, .. } if title.trim().is_empty() || title.len() > 200 => bail!("entry title must be 1-200 chars"),
            Self::Abort { reason, .. } if reason.is_empty() || reason.len() > 200 => bail!("abort reason must be 1-200 chars"),
            _ => Ok(()),
        }
    }
}

/// Handed to a flow handler on every step.
pub struct FlowCtx {
    pub hub: Arc<Hub>,
    pub flow_id: String,
    /// Integration / plugin domain.
    pub domain: String,
    /// `user` | `discovery` | `reauth` | `reconfigure`.
    pub source: String,
    /// Scratch state kept between steps (e.g. the host entered in step 1).
    pub context: Map<String, Value>,
    /// Pre-filled values (from a discovery or the caller).
    pub discovery: Map<String, Value>,
    /// Existing entries of this domain (duplicate checks).
    pub existing: Vec<ConfigEntry>,
}

impl FlowCtx {
    /// Context string value.
    pub fn ctx_str(&self, key: &str) -> Option<String> {
        self.context.get(key).and_then(Value::as_str).map(str::to_owned)
    }
    /// An entry with `options[key] == value` exists already.
    pub fn configured(&self, key: &str, value: &str) -> bool {
        self.existing.iter().any(|e| e.options.get(key).and_then(Value::as_str).is_some_and(|v| v.eq_ignore_ascii_case(value)))
    }
}

/// `schema` with `default`s taken from `prefill` (discovery values).
pub fn schema_with_defaults(schema: &Value, prefill: &Map<String, Value>) -> Value {
    let mut s = schema.clone();
    if let Some(props) = s.get_mut("properties").and_then(Value::as_object_mut) {
        for (k, v) in prefill {
            if let Some(p) = props.get_mut(k).and_then(Value::as_object_mut) {
                p.insert("default".into(), v.clone());
            }
        }
    }
    s
}

/// The flow every handler gets unless it brings its own: one `user` form
/// from the options schema; submitting it validates and creates the entry.
pub fn default_step(schema: &Value, title: &str, ctx: &FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
    if step_id != "user" {
        bail!("unknown step '{step_id}'");
    }
    let Some(input) = input else {
        return Ok(FlowResult::form("user", schema_with_defaults(schema, &ctx.discovery)).last_step());
    };
    match validate_options(schema, &input) {
        Ok(()) => Ok(FlowResult::create(ctx.ctx_str("title").unwrap_or_else(|| title.to_owned()), input)),
        Err(e) => Ok(FlowResult::form("user", schema_with_defaults(schema, &input)).last_step().with_error("base", e.to_string())),
    }
}

/// Who answers a flow's steps.
#[derive(Clone)]
enum Handler {
    Builtin(Arc<dyn Integration>),
    Plugin(String),
}

struct Flow {
    id: String,
    handler: Handler,
    domain: String,
    source: String,
    context: Map<String, Value>,
    discovery: Map<String, Value>,
    result: FlowResult,
    touched: Instant,
    started_progress: Option<Instant>,
}

impl Flow {
    /// Move the state out (the emptied flow is dropped by the caller).
    fn take(&mut self) -> Flow {
        Flow {
            id: self.id.clone(),
            handler: self.handler.clone(),
            domain: self.domain.clone(),
            source: self.source.clone(),
            context: std::mem::take(&mut self.context),
            discovery: std::mem::take(&mut self.discovery),
            result: self.result.clone(),
            touched: Instant::now(),
            started_progress: self.started_progress,
        }
    }
}

/// What the API returns for a flow step.
#[derive(Debug, Clone, Serialize)]
pub struct FlowView {
    pub flow_id: String,
    pub handler: String,
    pub source: String,
    #[serde(flatten)]
    pub result: FlowResult,
    /// The entry made by a `create_entry` result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<EntryStatus>,
}

/// Body of a step submit.
#[derive(Debug, Default, Deserialize)]
pub struct StepInput {
    /// Form values / external-step callback data.
    #[serde(default)]
    pub input: Option<Map<String, Value>>,
    /// Menu pick.
    #[serde(default)]
    pub next_step_id: Option<String>,
}

pub struct FlowManager {
    integrations: Arc<IntegrationManager>,
    plugins: Arc<PluginManager>,
    flows: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Flow>>>>,
    /// Flows that finished in the background (progress), until read or expired.
    finished: Mutex<HashMap<String, (FlowView, Instant)>>,
    me: Weak<FlowManager>,
}

impl FlowManager {
    pub fn new(integrations: Arc<IntegrationManager>, plugins: Arc<PluginManager>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self { integrations, plugins, flows: Mutex::new(HashMap::new()), finished: Mutex::new(HashMap::new()), me: me.clone() })
    }

    /// Options schema of a domain (redaction of returned entries).
    pub fn schema_for(&self, domain: &str) -> Option<Value> {
        match self.integrations.get(domain) {
            Some(i) => Some(i.config_schema()),
            None => self.plugins.entry_schema(domain),
        }
    }

    fn existing(&self, h: &Handler, domain: &str) -> Vec<ConfigEntry> {
        match h {
            Handler::Builtin(_) => self.integrations.entries().into_iter().filter(|e| e.domain == domain).collect(),
            Handler::Plugin(_) => self.plugins.entries_of(domain),
        }
    }

    fn sweep(&self) {
        self.flows.lock().retain(|_, f| f.try_lock().map_or(true, |f| f.touched.elapsed() < FLOW_TTL));
        self.finished.lock().retain(|_, (_, at)| at.elapsed() < FLOW_TTL);
    }

    /// Flows in progress (admin overview / tests).
    pub fn in_progress(&self) -> Vec<String> {
        self.sweep();
        self.flows.lock().keys().cloned().collect()
    }

    /// Start a flow for `domain` (built-in integration or plugin domain).
    pub async fn start(self: &Arc<Self>, domain: &str, source: &str, prefill: Map<String, Value>) -> Result<FlowView> {
        self.sweep();
        if self.flows.lock().len() >= MAX_FLOWS {
            bail!("too many setup flows in progress; finish or cancel one first");
        }
        let source = if source.is_empty() { "user" } else { source };
        if !matches!(source, "user" | "discovery" | "reauth" | "reconfigure") {
            bail!("unknown flow source '{source}'");
        }
        let handler = if let Some(i) = self.integrations.get(domain) {
            Handler::Builtin(i)
        } else if let Some(pid) = self.plugins.plugin_for_domain(domain) {
            Handler::Plugin(pid)
        } else {
            bail!("no integration or plugin '{domain}'");
        };
        let flow_id = ulid::Ulid::new().to_string().to_lowercase();
        let mut context = Map::new();
        if let Some(t) = prefill.get("title").and_then(Value::as_str) {
            context.insert("title".into(), json!(t));
        }
        let mut flow = Flow {
            id: flow_id.clone(),
            handler: handler.clone(),
            domain: domain.to_owned(),
            source: source.to_owned(),
            context,
            discovery: prefill,
            result: FlowResult::abort("not_started"),
            touched: Instant::now(),
            started_progress: None,
        };
        let pre = match &handler {
            Handler::Builtin(i) if i.single_instance() && !self.existing(&handler, domain).is_empty() => Some(FlowResult::abort("single_instance_allowed").with_description(format!("{} is already set up (one instance only).", i.name()))),
            Handler::Builtin(i) if i.oauth2().is_some() && !i.config_flow() => Some(FlowResult::abort("use_oauth_connect").with_description(format!("{} signs in with an account: use Connect.", i.name()))),
            Handler::Plugin(pid) => self.plugins.flow_precheck(pid).err().map(|e| FlowResult::abort("plugin_not_ready").with_description(e.to_string())),
            _ => None,
        };
        let first = match pre {
            Some(r) => r,
            None => self.run_step(&mut flow, "user", None, true).await,
        };
        self.finish(flow, first).await
    }

    /// Current state of a flow (UI polls this during `progress`).
    pub async fn get(&self, flow_id: &str) -> Result<FlowView> {
        if let Some((v, _)) = self.finished.lock().remove(flow_id) {
            return Ok(v);
        }
        let f = self.flows.lock().get(flow_id).cloned().ok_or_else(|| anyhow!("flow not found (finished or expired)"))?;
        let mut f = f.lock().await;
        f.touched = Instant::now();
        Ok(FlowView { flow_id: f.id.clone(), handler: f.domain.clone(), source: f.source.clone(), result: f.result.clone(), entry: None })
    }

    /// Submit the current step (form values / external done) or pick a menu option.
    pub async fn step(self: &Arc<Self>, flow_id: &str, body: StepInput) -> Result<FlowView> {
        let f = self.flows.lock().get(flow_id).cloned().ok_or_else(|| anyhow!("flow not found (finished or expired)"))?;
        let mut guard = f.lock().await;
        let (step_id, input) = match &guard.result {
            FlowResult::Menu { options, .. } => {
                let pick = body.next_step_id.ok_or_else(|| anyhow!("next_step_id required (menu)"))?;
                if !options.iter().any(|o| o.id == pick) {
                    bail!("'{pick}' is not one of the menu options");
                }
                (pick, None)
            }
            FlowResult::Form { step_id, .. } | FlowResult::External { step_id, .. } => (step_id.clone(), Some(body.input.unwrap_or_default())),
            FlowResult::Progress { .. } => {
                return Ok(FlowView { flow_id: guard.id.clone(), handler: guard.domain.clone(), source: guard.source.clone(), result: guard.result.clone(), entry: None });
            }
            FlowResult::CreateEntry { .. } | FlowResult::Abort { .. } => bail!("flow already finished"),
        };
        let r = self.run_step(&mut guard, &step_id, input, false).await;
        let flow = guard.take();
        drop(guard);
        self.flows.lock().remove(flow_id);
        self.finish(flow, r).await
    }

    /// Cancel a flow (dialog closed).
    pub async fn abort(&self, flow_id: &str) -> bool {
        let Some(f) = self.flows.lock().remove(flow_id) else { return false };
        let f = f.lock().await;
        if let Handler::Plugin(pid) = &f.handler {
            self.plugins.flow_abort(pid, flow_id);
        }
        true
    }

    /// Run one handler step; handler errors become an `abort` (flows never 500).
    async fn run_step(&self, flow: &mut Flow, step_id: &str, input: Option<Map<String, Value>>, first: bool) -> FlowResult {
        let mut ctx = FlowCtx {
            hub: self.integrations.hub().clone(),
            flow_id: flow.id.clone(),
            domain: flow.domain.clone(),
            source: flow.source.clone(),
            context: std::mem::take(&mut flow.context),
            discovery: flow.discovery.clone(),
            existing: self.existing(&flow.handler, &flow.domain),
        };
        let r = match &flow.handler {
            Handler::Builtin(i) => i.flow_step(&mut ctx, step_id, input).await,
            Handler::Plugin(pid) => self.plugins.flow_step(pid, &mut ctx, step_id, input, first).await,
        };
        flow.context = ctx.context;
        flow.touched = Instant::now();
        match r.and_then(|r| r.validate().map(|_| r)) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("setup flow {} ({}) step {step_id}: {e:#}", flow.id, flow.domain);
                FlowResult::abort("flow_error").with_description(format!("{e:#}"))
            }
        }
    }

    /// Store the new result; create the entry on `create_entry`, start the
    /// progress driver on `progress`.
    async fn finish(self: &Arc<Self>, mut flow: Flow, result: FlowResult) -> Result<FlowView> {
        let mut view = FlowView { flow_id: flow.id.clone(), handler: flow.domain.clone(), source: flow.source.clone(), result: result.clone(), entry: None };
        match &result {
            FlowResult::CreateEntry { title, data, options } => {
                let mut opts = data.clone();
                opts.extend(options.clone());
                match self.create(&flow.handler, &flow.domain, title, opts).await {
                    Ok(st) => view.entry = Some(st),
                    Err(e) => view.result = FlowResult::abort("create_failed").with_description(format!("{e:#}")),
                }
                if let Handler::Plugin(pid) = &flow.handler {
                    self.plugins.flow_abort(pid, &flow.id);
                }
            }
            FlowResult::Abort { .. } => {
                if let Handler::Plugin(pid) = &flow.handler {
                    self.plugins.flow_abort(pid, &flow.id);
                }
            }
            _ => {
                let progress = matches!(result, FlowResult::Progress { .. });
                flow.result = result;
                if progress && flow.started_progress.is_none() {
                    flow.started_progress = Some(Instant::now());
                } else if !progress {
                    flow.started_progress = None;
                }
                let id = flow.id.clone();
                self.flows.lock().insert(id.clone(), Arc::new(tokio::sync::Mutex::new(flow)));
                if progress {
                    self.drive_progress(id);
                }
            }
        }
        Ok(view)
    }

    async fn create(&self, h: &Handler, domain: &str, title: &str, opts: Map<String, Value>) -> Result<EntryStatus> {
        match h {
            Handler::Builtin(_) => {
                let id = ulid::Ulid::new().to_string().to_lowercase();
                let r = self.integrations.create_entry_with_id(&id, domain, title, opts).await;
                // A stored entry whose setup failed is still the flow's result (shown as failed, retried).
                match self.integrations.entries().into_iter().find(|e| e.entry_id == id) {
                    Some(e) => Ok(self.integrations.entry_status(&e)),
                    None => Err(r.err().unwrap_or_else(|| anyhow!("entry was not created"))),
                }
            }
            Handler::Plugin(pid) => self.plugins.create_entry(pid, title, opts).await,
        }
    }

    /// Re-run a `progress` step until it returns something else (or times out).
    fn drive_progress(&self, flow_id: String) {
        let me = self.me.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(PROGRESS_POLL).await;
                let Some(m) = me.upgrade() else { return };
                let Some(f) = m.flows.lock().get(&flow_id).cloned() else { return };
                let mut guard = f.lock().await;
                let FlowResult::Progress { step_id, .. } = guard.result.clone() else { return };
                let r = if guard.started_progress.is_some_and(|t| t.elapsed() > PROGRESS_MAX) {
                    FlowResult::abort("timeout").with_description("The step did not finish in time.")
                } else {
                    m.run_step(&mut guard, &step_id, None, false).await
                };
                if matches!(r, FlowResult::Progress { .. }) {
                    guard.result = r;
                    continue;
                }
                let flow = guard.take();
                drop(guard);
                // The old (progress) state stays visible until the outcome is
                // stored: a poll never finds the flow missing in between.
                if let Ok(view) = m.finish(flow, r).await {
                    if view.result.is_done() {
                        // Finished in the background: kept for the UI's next poll.
                        m.finished.lock().insert(flow_id.clone(), (view, Instant::now()));
                        m.flows.lock().remove(&flow_id);
                    }
                }
                return;
            }
        });
    }
}

#[cfg(test)]
mod tests;
