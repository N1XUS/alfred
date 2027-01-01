//! Step-by-step setup flows (Home Assistant "config flow" style), one engine
//! for built-in integrations and process plugins (docs/plugins.md § Flows).
//!
//! A flow is a short-lived conversation: the handler answers every step with a
//! [`FlowResult`] — a form to fill, a menu, a progress spinner, an external
//! page to visit — until it either creates a config entry or aborts. Flows
//! live in memory only; they expire after [`FLOW_TTL`] without activity.
//!
//! Entry flows (`reauth`, `reconfigure`, `options`) are bound to an existing
//! entry: their `create_entry` result updates that entry's options (merged)
//! and reloads it, keeping its id, entities and devices. Handlers that do not
//! answer them get the hub's defaults: reauth = a form of the schema's secret
//! fields (or an OAuth sign-in), options = a form of the declared option keys.
//!
//! OAuth2 (plugins with `[oauth2]`, reauth of OAuth built-ins): the hub runs
//! the sign-in itself as steps `oauth_app` (application credentials, when
//! missing) and `oauth` (external step to the provider). The token stays in
//! the hub ([`FlowManager::flow_access_token`] while the flow runs, then
//! `oauth2/tokens/<entry_id>`); handlers never see refresh tokens or secrets.

use crate::core::Hub;
use crate::i18n::Msg;
use crate::integrations::oauth2::{self, Token};
use crate::integrations::{ConfigEntry, EntryStatus, Integration, IntegrationManager};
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
/// Hub-run OAuth steps (reserved step ids in flows with a sign-in).
pub const OAUTH_STEP: &str = "oauth";
pub const OAUTH_APP_STEP: &str = "oauth_app";
/// Flow sources bound to an existing entry.
pub const ENTRY_SOURCES: &[&str] = crate::plugins::ENTRY_FLOWS;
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
        /// Message keys (`{"description": key, "params": {…}}`, namespace `hub`) of `description`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        i18n: Option<Value>,
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        placeholders: Map<String, Value>,
        /// The submit button finishes the flow ("Create" instead of "Next").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_step: Option<bool>,
        /// Step title (UI header; i18n key in `i18n.title`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// How many steps the flow has in all, when the handler knows ("Step 2 of 3").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_steps: Option<u32>,
    },
    /// Pick one of `options`; the pick becomes the next `step_id`.
    Menu {
        step_id: String,
        #[serde(deserialize_with = "menu_options")]
        options: Vec<MenuOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Message keys (`{"description": key, "title": key, "options": {id: key}, "params": {…}}`, namespace `hub`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        i18n: Option<Value>,
        /// Step title (UI header; i18n key in `i18n.title`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// How many steps the flow has in all, when the handler knows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_steps: Option<u32>,
    },
    /// Working (pairing, waiting for a button press…). The hub re-runs the
    /// step with no input every [`PROGRESS_POLL`] until it returns something else.
    Progress {
        step_id: String,
        #[serde(default)]
        progress_action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Message keys (`{"description": key, "params": {…}}`, namespace `hub`) of `description`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        i18n: Option<Value>,
    },
    /// Visit `url` (OAuth consent, vendor page); submitting the step
    /// (`{}` or callback data) continues the flow.
    External {
        step_id: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Message keys (`{"description": key, "params": {…}}`, namespace `hub`) of `description`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        i18n: Option<Value>,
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
        /// Message keys (`{"description": key, "params": {…}}`, namespace `hub`) of `description`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        i18n: Option<Value>,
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

/// Menu options as a list or as an `{"id": "Label"}` object (shown sorted by id: send a list
/// to choose the order).
fn menu_options<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<MenuOption>, D::Error> {
    match Value::deserialize(d)? {
        Value::Object(o) => Ok(o.into_iter().map(|(id, l)| MenuOption { label: l.as_str().map_or_else(|| id.clone(), str::to_owned), id }).collect()),
        v => serde_json::from_value(v).map_err(serde::de::Error::custom),
    }
}

fn empty_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

/// Merge `add` into a result's `i18n` object (`params` and `errors` merged one level deep).
fn merge_i18n(slot: &mut Option<Value>, add: Value) {
    let Value::Object(add) = add else { return };
    let cur = slot.get_or_insert_with(|| json!({}));
    let Some(cur) = cur.as_object_mut() else { return };
    for (k, v) in add {
        match (cur.get_mut(&k), v) {
            (Some(Value::Object(a)), Value::Object(b)) if k == "params" || k == "errors" => a.extend(b),
            (_, v) => {
                cur.insert(k, v);
            }
        }
    }
}

/// Message keys for the labels of a built-in form (`properties.<p>.i18n`: `title`, `description`,
/// `enumNames`), from the hub catalog: `integrations.<domain>.field.<p>[_hint]` (enum options
/// `….<p>.<value>`), else a shared `flows.field.*` text. A key is used only while its English equals
/// the schema's text, so a changed label falls back to English instead of a stale translation.
pub fn schema_i18n(domain: &str, schema: &mut Value) {
    use std::collections::HashMap;
    static SHARED: std::sync::OnceLock<HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    let cat = crate::i18n::en_catalog();
    let shared = SHARED.get_or_init(|| cat.iter().filter(|(k, _)| k.starts_with("flows.field.")).map(|(k, v)| (v.as_str(), k.as_str())).collect());
    let lookup = |own: String, text: &str| -> Option<String> {
        match cat.get(&own) {
            Some(en) if en == text => Some(own),
            _ => shared.get(text).map(|k| (*k).to_owned()),
        }
    };
    let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) else { return };
    for (name, p) in props.iter_mut() {
        let Some(p) = p.as_object_mut() else { continue };
        let mut keys = Map::new();
        if let Some(k) = p.get("title").and_then(Value::as_str).and_then(|t| lookup(format!("integrations.{domain}.field.{name}"), t)) {
            keys.insert("title".into(), json!(k));
        }
        if let Some(k) = p.get("description").and_then(Value::as_str).and_then(|t| lookup(format!("integrations.{domain}.field.{name}_hint"), t)) {
            keys.insert("description".into(), json!(k));
        }
        if let (Some(vals), Some(names)) = (p.get("enum").and_then(Value::as_array), p.get("enumNames").and_then(Value::as_array)) {
            let opts: Vec<Value> = vals
                .iter()
                .zip(names)
                .map(|(v, n)| {
                    let own = format!("integrations.{domain}.field.{name}.{}", v.as_str().unwrap_or_default());
                    match (cat.get(&own), n.as_str()) {
                        (Some(en), Some(n)) if en == n && v.is_string() => json!(own),
                        _ => Value::Null,
                    }
                })
                .collect();
            if opts.iter().any(|o| !o.is_null()) {
                keys.insert("enumNames".into(), Value::Array(opts));
            }
        }
        if !keys.is_empty() {
            p.insert("i18n".into(), Value::Object(keys));
        }
    }
}

/// Abort for a plugin that cannot run a setup flow now (not running, or options-only).
fn plugin_not_ready(e: anyhow::Error) -> FlowResult {
    FlowResult::abort("plugin_not_ready").with_msg(Msg::new("flows.abort.plugin_not_ready").p("error", e.to_string()))
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl FlowResult {
    pub fn form(step_id: &str, schema: Value) -> Self {
        Self::Form {
            step_id: step_id.into(),
            schema,
            errors: Map::new(),
            description: None,
            placeholders: Map::new(),
            last_step: None,
            i18n: None,
            title: None,
            total_steps: None,
        }
    }
    /// A menu of built-in (translated) options: label = the English text, key in `i18n.options.<id>`.
    pub fn menu(step_id: &str, options: Vec<(&str, Msg)>) -> Self {
        let keys: Map<String, Value> = options.iter().map(|(id, m)| ((*id).to_owned(), json!(m.key))).collect();
        let mut params = Map::new();
        for (_, m) in &options {
            params.extend(m.params.clone());
        }
        let mut i18n = json!({ "options": keys });
        if !params.is_empty() {
            i18n["params"] = Value::Object(params);
        }
        let options = options.into_iter().map(|(id, m)| MenuOption { id: id.to_owned(), label: m.en() }).collect();
        Self::Menu { step_id: step_id.into(), options, description: None, i18n: Some(i18n), title: None, total_steps: None }
    }
    /// Step title (forms and menus).
    pub fn with_title(mut self, text: impl Into<String>) -> Self {
        if let Self::Form { title, .. } | Self::Menu { title, .. } = &mut self {
            *title = Some(text.into());
        }
        self
    }
    /// [`Self::with_title`] from the hub catalog (key in `i18n.title`).
    pub fn with_title_msg(mut self, msg: Msg) -> Self {
        self = self.with_title(msg.en());
        if let Self::Form { i18n, .. } | Self::Menu { i18n, .. } = &mut self {
            merge_i18n(i18n, crate::i18n::fields(&[("title", &msg)]));
        }
        self
    }
    /// The flow has `n` steps in all (forms and menus; "Step 2 of 3").
    pub fn steps(mut self, n: u32) -> Self {
        if let Self::Form { total_steps, .. } | Self::Menu { total_steps, .. } = &mut self {
            *total_steps = Some(n);
        }
        self
    }
    pub fn abort(reason: &str) -> Self {
        Self::Abort { reason: reason.into(), description: None, i18n: None }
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
            Self::Form { description, .. }
            | Self::Menu { description, .. }
            | Self::Progress { description, .. }
            | Self::External { description, .. }
            | Self::Abort { description, .. } => {
                *description = Some(text.into());
            }
            Self::CreateEntry { .. } => {}
        }
        self
    }
    /// [`Self::with_description`] from the hub catalog: the English text plus its message key.
    pub fn with_msg(mut self, msg: crate::i18n::Msg) -> Self {
        self = self.with_description(msg.en());
        match &mut self {
            Self::Form { i18n, .. } | Self::Menu { i18n, .. } | Self::Progress { i18n, .. } | Self::External { i18n, .. } | Self::Abort { i18n, .. } => {
                merge_i18n(i18n, crate::i18n::fields(&[("description", &msg)]));
            }
            Self::CreateEntry { .. } => {}
        }
        self
    }
    /// [`Self::with_error`] from the hub catalog: the English text in `errors`, its key in
    /// `i18n.errors.<field>` (params shared in `i18n.params`).
    pub fn with_error_msg(mut self, field: &str, msg: crate::i18n::Msg) -> Self {
        self = self.with_error(field, msg.en());
        if let Self::Form { i18n, .. } = &mut self {
            let mut add = Map::new();
            add.insert("errors".into(), json!({ field: msg.key }));
            if !msg.params.is_empty() {
                add.insert("params".into(), Value::Object(msg.params.clone()));
            }
            merge_i18n(i18n, Value::Object(add));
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
            Self::Menu { options, .. } if options.is_empty() || options.iter().any(|o| !valid_id(&o.id)) => {
                bail!("menu needs options with ids of a-z, 0-9, _ -")
            }
            Self::External { url, .. } if !(url.starts_with("https://") || url.starts_with("http://")) => bail!("external step url must be http(s)"),
            Self::CreateEntry { title, .. } if title.trim().is_empty() || title.len() > 200 => bail!("entry title must be 1-200 chars"),
            Self::Abort { reason, .. } if reason.is_empty() || reason.len() > 200 => bail!("abort reason must be 1-200 chars"),
            Self::Form { title: Some(t), .. } | Self::Menu { title: Some(t), .. } if t.len() > 200 => bail!("step title must be at most 200 chars"),
            Self::Form { total_steps: Some(n), .. } | Self::Menu { total_steps: Some(n), .. } if !(1..=50).contains(n) => bail!("total_steps must be 1-50"),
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
    /// `user` | `discovery` | `reauth` | `reconfigure` | `options`.
    pub source: String,
    /// Scratch state kept between steps (e.g. the host entered in step 1).
    pub context: Map<String, Value>,
    /// Pre-filled values (from a discovery or the caller).
    pub discovery: Map<String, Value>,
    /// Existing entries of this domain (duplicate checks; an entry flow's own
    /// entry is left out).
    pub existing: Vec<ConfigEntry>,
    /// The entry an entry flow (`reauth` / `reconfigure` / `options`) changes. A built-in
    /// `user` flow sets it to change that one of `existing` instead of adding an entry.
    pub entry: Option<ConfigEntry>,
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
    /// String option of the entry an entry flow changes.
    pub fn entry_str(&self, key: &str) -> Option<String> {
        self.entry.as_ref().and_then(|e| e.options.get(key)).and_then(Value::as_str).map(str::to_owned)
    }
}

/// `schema` restricted to `keys` (their `required` kept).
pub fn sub_schema(schema: &Value, keys: &[String]) -> Value {
    let props: Map<String, Value> = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.iter().filter(|(k, _)| keys.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let required: Vec<Value> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter(|k| k.as_str().is_some_and(|k| keys.iter().any(|x| x == k))).cloned().collect())
        .unwrap_or_default();
    json!({ "type": "object", "required": required, "properties": props })
}

/// Secret (`format: password`) properties of an options schema.
pub fn secret_props(schema: &Value) -> Vec<String> {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.iter().filter(|(_, v)| v.get("format").and_then(Value::as_str) == Some("password")).map(|(k, _)| k.clone()).collect())
        .unwrap_or_default()
}

/// How a flow's steps are answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// The integration / plugin.
    Handler,
    /// The hub's default entry flow (reauth / options form).
    Default,
    /// The hub's OAuth sign-in first, then the handler (new entries) or the
    /// entry re-link (reauth).
    OAuth,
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
    match crate::integrations::options_error(schema, &input) {
        None => Ok(FlowResult::create(ctx.ctx_str("title").unwrap_or_else(|| title.to_owned()), input)),
        Some(m) => Ok(FlowResult::form("user", schema_with_defaults(schema, &input)).last_step().with_error_msg("base", m)),
    }
}

/// A form with the values entered as its `default`s (secrets left empty).
fn with_values(mut r: FlowResult, input: &Map<String, Value>) -> FlowResult {
    if let FlowResult::Form { schema, .. } = &mut r {
        let secrets = secret_props(schema);
        let keep: Map<String, Value> = input.iter().filter(|(k, v)| !secrets.contains(k) && !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
        *schema = schema_with_defaults(schema, &keep);
    }
    r
}

/// A step shown again on Back: the values entered there, no errors.
fn refill(r: FlowResult, input: Option<&Map<String, Value>>) -> FlowResult {
    let mut r = match input {
        Some(i) => with_values(r, i),
        None => r,
    };
    if let FlowResult::Form { errors, i18n, .. } = &mut r {
        errors.clear();
        if let Some(o) = i18n.as_mut().and_then(Value::as_object_mut) {
            o.remove("errors");
        }
    }
    r
}

/// Bookkeeping after a submitted step: a new step remembers the one left (Back), the same form
/// shown again (errors) keeps the values entered.
fn advance(flow: &mut Flow, before: (FlowResult, Map<String, Value>), input: Option<Map<String, Value>>, r: FlowResult) -> FlowResult {
    let (prev, context) = before;
    if matches!((&prev, &r), (FlowResult::Form { step_id: a, .. }, FlowResult::Form { step_id: b, .. }) if a == b) {
        return match (&r, &input) {
            (FlowResult::Form { errors, .. }, Some(i)) if !errors.is_empty() => with_values(r, i),
            _ => r,
        };
    }
    if r.is_done() || matches!(r, FlowResult::Progress { .. }) {
        return r;
    }
    if matches!(prev, FlowResult::Form { .. } | FlowResult::Menu { .. }) {
        flow.history.push(Visited { result: prev, context, input });
        if flow.history.len() > MAX_HISTORY {
            flow.history.remove(0);
        }
    }
    flow.step_no += 1;
    r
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
    how: How,
    /// Entry flows: the entry being changed.
    entry: Option<ConfigEntry>,
    /// OAuth: where the provider sends the browser back (this hub's callback).
    redirect_uri: Option<String>,
    /// Steps the user can go back to (newest last).
    history: Vec<Visited>,
    /// 1-based number of the step shown (goes down on Back).
    step_no: u32,
}

/// Max remembered steps for Back.
pub const MAX_HISTORY: usize = 20;

/// A step the user left forward: shown again (with the values entered) on Back.
#[derive(Clone)]
struct Visited {
    result: FlowResult,
    context: Map<String, Value>,
    input: Option<Map<String, Value>>,
}

impl Flow {
    fn view(&self, result: FlowResult) -> FlowView {
        let live = !result.is_done();
        FlowView {
            flow_id: self.id.clone(),
            handler: self.domain.clone(),
            source: self.source.clone(),
            step: live.then_some(self.step_no),
            can_go_back: live && !self.history.is_empty() && matches!(result, FlowResult::Form { .. } | FlowResult::Menu { .. }),
            result,
            entry: None,
        }
    }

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
            how: self.how,
            entry: self.entry.clone(),
            redirect_uri: self.redirect_uri.clone(),
            history: std::mem::take(&mut self.history),
            step_no: self.step_no,
        }
    }
}

/// What the API returns for a flow step.
#[derive(Debug, Clone, Serialize)]
pub struct FlowView {
    pub flow_id: String,
    pub handler: String,
    pub source: String,
    /// 1-based number of the step shown (flows in progress).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<u32>,
    /// A previous step can be shown again (`{"back": true}`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_go_back: bool,
    #[serde(flatten)]
    pub result: FlowResult,
    /// The entry made by a `create_entry` result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<EntryStatus>,
}

/// How to start a flow (`POST /api/flows`).
#[derive(Debug, Default, Clone, Deserialize)]
pub struct StartReq {
    /// Integration or plugin domain (entry flows: taken from the entry).
    #[serde(default)]
    pub handler: String,
    #[serde(default)]
    pub source: Option<String>,
    /// Pre-filled values (discovery).
    #[serde(default)]
    pub prefill: Map<String, Value>,
    /// Entry flows: the entry to reauthenticate / reconfigure / change options of.
    #[serde(default)]
    pub entry_id: Option<String>,
    /// OAuth sign-ins: this hub's `/api/oauth2/callback` as the browser sees it.
    #[serde(default)]
    pub redirect_uri: Option<String>,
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
    /// Show the previous step again (values entered there kept).
    #[serde(default)]
    pub back: bool,
}

pub struct FlowManager {
    integrations: Arc<IntegrationManager>,
    plugins: Arc<PluginManager>,
    flows: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Flow>>>>,
    /// Flows that finished in the background (progress), until read or expired.
    finished: Mutex<HashMap<String, (FlowView, Instant)>>,
    /// Tokens of finished OAuth steps, by flow id, until the flow creates or
    /// re-links its entry (kept outside the flow: a plugin asks for the access
    /// token while the hub awaits its step answer).
    tokens: Mutex<HashMap<String, (String, Token)>>,
    me: Weak<FlowManager>,
}

impl FlowManager {
    pub fn new(integrations: Arc<IntegrationManager>, plugins: Arc<PluginManager>) -> Arc<Self> {
        integrations.attach_plugins(&plugins);
        Arc::new_cyclic(|me: &Weak<FlowManager>| {
            plugins.attach_flows(me.clone());
            Self {
                integrations,
                plugins,
                flows: Mutex::new(HashMap::new()),
                finished: Mutex::new(HashMap::new()),
                tokens: Mutex::new(HashMap::new()),
                me: me.clone(),
            }
        })
    }

    /// The OAuth spec of a domain (built-in or plugin).
    pub fn oauth_spec(&self, domain: &str) -> Option<oauth2::Spec> {
        match self.integrations.get(domain) {
            Some(i) => i.oauth2(),
            None => self.plugins.oauth_spec(domain),
        }
    }

    /// Which entry flows a domain offers: `{reauth, reconfigure, options}`.
    pub fn capabilities(&self, domain: &str) -> Value {
        let h = match self.integrations.get(domain) {
            Some(i) => Handler::Builtin(i),
            None => match self.plugins.plugin_for_domain(domain) {
                Some(p) => Handler::Plugin(p),
                None => return json!({ "reauth": false, "reconfigure": false, "options": false }),
            },
        };
        json!({
            "reauth": self.how(&h, "reauth").is_some(),
            "reconfigure": self.how(&h, "reconfigure").is_some(),
            "options": self.how(&h, "options").is_some(),
        })
    }

    /// Who answers a source's steps, or `None` when the domain has no such flow.
    fn how(&self, h: &Handler, source: &str) -> Option<How> {
        let (own, options, oauth, schema) = match h {
            Handler::Builtin(i) => (
                i.entry_flows().contains(&source),
                !i.option_keys().is_empty(),
                // Device-code sign-ins (no redirect) keep their own Reconnect.
                i.oauth2().is_some_and(|s| !s.authorize_url.is_empty()),
                i.config_schema(),
            ),
            Handler::Plugin(pid) => {
                let m = self.plugins.manifest(pid)?;
                (m.entry_flows.iter().any(|f| f == source), !m.option_keys.is_empty(), m.oauth2.is_some(), m.config_schema.clone().unwrap_or_else(empty_schema))
            }
        };
        match source {
            // Built-in OAuth integrations create entries through Connect.
            "user" | "discovery" if oauth && matches!(h, Handler::Plugin(_)) => Some(How::OAuth),
            "user" | "discovery" => Some(How::Handler),
            "reauth" if oauth => Some(How::OAuth),
            "reauth" if own => Some(How::Handler),
            "reauth" if !secret_props(&schema).is_empty() => Some(How::Default),
            "reconfigure" if own => Some(How::Handler),
            "options" if own => Some(How::Handler),
            "options" if options => Some(How::Default),
            _ => None,
        }
    }

    fn option_keys(&self, h: &Handler) -> Vec<String> {
        match h {
            Handler::Builtin(i) => i.option_keys().iter().map(|k| (*k).to_owned()).collect(),
            Handler::Plugin(pid) => self.plugins.manifest(pid).map(|m| m.option_keys).unwrap_or_default(),
        }
    }

    fn handler_schema(&self, h: &Handler) -> Value {
        match h {
            Handler::Builtin(i) => i.config_schema(),
            Handler::Plugin(pid) => self.plugins.manifest(pid).and_then(|m| m.config_schema).unwrap_or_else(empty_schema),
        }
    }

    fn handler_name(&self, h: &Handler) -> String {
        match h {
            Handler::Builtin(i) => i.name().to_owned(),
            Handler::Plugin(pid) => self.plugins.manifest(pid).map_or_else(|| pid.clone(), |m| m.name),
        }
    }

    /// The access token a flow's OAuth step obtained (plugins verify the
    /// account while their flow runs). Only for the flow's own domain.
    pub fn flow_access_token(&self, flow_id: &str, domain: &str) -> Option<String> {
        self.tokens.lock().get(flow_id).filter(|(d, _)| d == domain).map(|(_, t)| t.access_token.clone())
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
        let live: std::collections::HashSet<String> = self.flows.lock().keys().cloned().collect();
        self.tokens.lock().retain(|id, _| live.contains(id));
    }

    /// The stored entry `entry_id` (built-in or plugin).
    fn find_entry(&self, entry_id: &str) -> Option<ConfigEntry> {
        self.integrations.entry(entry_id).or_else(|| self.plugins.entry(entry_id))
    }

    /// The integration / plugin domain of an entry.
    pub fn entry_domain(&self, entry_id: &str) -> Option<String> {
        self.find_entry(entry_id).map(|e| e.domain)
    }

    /// The integration / plugin domain a flow in progress sets up.
    pub async fn flow_domain(&self, flow_id: &str) -> Option<String> {
        let f = self.flows.lock().get(flow_id).cloned()?;
        let f = f.lock().await;
        Some(f.domain.clone())
    }

    /// Options now of the entry a flow in progress changes (none: it makes a new one).
    pub async fn flow_entry_options(&self, flow_id: &str) -> Option<Map<String, Value>> {
        let f = self.flows.lock().get(flow_id).cloned()?;
        let f = f.lock().await;
        f.entry.as_ref().map(|e| e.options.clone())
    }

    /// Flows in progress (admin overview / tests).
    pub fn in_progress(&self) -> Vec<String> {
        self.sweep();
        self.flows.lock().keys().cloned().collect()
    }

    /// Start a flow for `domain` (built-in integration or plugin domain).
    pub async fn start(self: &Arc<Self>, domain: &str, source: &str, prefill: Map<String, Value>) -> Result<FlowView> {
        self.start_with(StartReq { handler: domain.to_owned(), source: Some(source.to_owned()), prefill, ..Default::default() }).await
    }

    /// Start an entry flow (`reauth` / `reconfigure` / `options`) for an entry.
    pub async fn start_entry(self: &Arc<Self>, entry_id: &str, source: &str, redirect_uri: Option<String>) -> Result<FlowView> {
        self.start_with(StartReq { source: Some(source.to_owned()), entry_id: Some(entry_id.to_owned()), redirect_uri, ..Default::default() }).await
    }

    pub async fn start_with(self: &Arc<Self>, req: StartReq) -> Result<FlowView> {
        self.sweep();
        if self.flows.lock().len() >= MAX_FLOWS {
            bail!("too many setup flows in progress; finish or cancel one first");
        }
        let source = req.source.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("user").to_owned();
        let is_entry_flow = ENTRY_SOURCES.contains(&source.as_str());
        if !is_entry_flow && !matches!(source.as_str(), "user" | "discovery") {
            bail!("unknown flow source '{source}'");
        }
        let entry = match (&req.entry_id, is_entry_flow) {
            (Some(id), true) => Some(self.find_entry(id).ok_or_else(|| anyhow!("entry not found"))?),
            (None, true) => bail!("a {source} flow needs entry_id"),
            (_, false) => None,
        };
        let domain = entry.as_ref().map_or_else(|| req.handler.trim().to_owned(), |e| e.domain.clone());
        let handler = if let Some(i) = self.integrations.get(&domain) {
            Handler::Builtin(i)
        } else if let Some(pid) = self.plugins.plugin_for_domain(&domain) {
            Handler::Plugin(pid)
        } else {
            bail!("no integration or plugin '{domain}'");
        };
        let how = self.how(&handler, &source).ok_or_else(|| anyhow!("{} has no {source} flow", self.handler_name(&handler)))?;
        let redirect_uri = match req.redirect_uri.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            Some(r) => Some(oauth2::check_redirect_uri(r)?),
            None => None,
        };
        let flow_id = ulid::Ulid::new().to_string().to_lowercase();
        let mut context = Map::new();
        if let Some(t) = req.prefill.get("title").and_then(Value::as_str) {
            context.insert("title".into(), json!(t));
        }
        let mut flow = Flow {
            id: flow_id.clone(),
            handler: handler.clone(),
            domain: domain.clone(),
            source: source.clone(),
            context,
            discovery: req.prefill,
            result: FlowResult::abort("not_started"),
            touched: Instant::now(),
            started_progress: None,
            how,
            entry,
            redirect_uri,
            history: Vec::new(),
            step_no: 1,
        };
        let pre = match &handler {
            _ if is_entry_flow => match &handler {
                Handler::Plugin(pid) if how == How::Handler => self.plugins.flow_precheck(pid).err().map(plugin_not_ready),
                _ => None,
            },
            Handler::Builtin(i) if i.single_instance() && !self.existing(&handler, &domain).is_empty() => {
                Some(FlowResult::abort("single_instance_allowed").with_msg(Msg::new("flows.abort.single_instance_allowed")))
            }
            Handler::Builtin(i) if i.oauth2().is_some() && !i.config_flow() => {
                Some(FlowResult::abort("use_oauth_connect").with_msg(Msg::new("flows.abort.use_oauth_connect").p("name", i.name())))
            }
            Handler::Plugin(pid) => self.plugins.flow_precheck(pid).err().map(plugin_not_ready),
            _ => None,
        };
        let first_step = match how {
            How::OAuth => OAUTH_STEP.to_owned(),
            _ if is_entry_flow => source.clone(),
            _ => "user".to_owned(),
        };
        let first = match pre {
            Some(r) => r,
            None => self.run_step(&mut flow, &first_step, None, true).await,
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
        Ok(f.view(f.result.clone()))
    }

    /// Submit the current step (form values / external done) or pick a menu option.
    pub async fn step(self: &Arc<Self>, flow_id: &str, body: StepInput) -> Result<FlowView> {
        let Some(f) = self.flows.lock().get(flow_id).cloned() else {
            // Finished in the background meanwhile (OAuth callback, progress).
            return self.finished.lock().remove(flow_id).map(|(v, _)| v).ok_or_else(|| anyhow!("flow not found (finished or expired)"));
        };
        let mut guard = f.lock().await;
        if body.back {
            if !matches!(guard.result, FlowResult::Form { .. } | FlowResult::Menu { .. }) {
                bail!("this step cannot go back");
            }
            let prev = guard.history.pop().ok_or_else(|| anyhow!("no previous step to go back to"))?;
            guard.context = prev.context;
            guard.result = refill(prev.result, prev.input.as_ref());
            guard.step_no = guard.step_no.saturating_sub(1).max(1);
            guard.touched = Instant::now();
            return Ok(guard.view(guard.result.clone()));
        }
        let before = (guard.result.clone(), guard.context.clone());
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
                return Ok(guard.view(guard.result.clone()));
            }
            FlowResult::CreateEntry { .. } | FlowResult::Abort { .. } => bail!("flow already finished"),
        };
        let mut r = self.run_step(&mut guard, &step_id, input.clone(), false).await;
        r = advance(&mut guard, before, input, r);
        let flow = guard.take();
        drop(guard);
        self.flows.lock().remove(flow_id);
        self.finish(flow, r).await
    }

    /// Cancel a flow (dialog closed).
    pub async fn abort(&self, flow_id: &str) -> bool {
        self.tokens.lock().remove(flow_id);
        let Some(f) = self.flows.lock().remove(flow_id) else { return false };
        let f = f.lock().await;
        if let Handler::Plugin(pid) = &f.handler {
            self.plugins.flow_abort(pid, flow_id);
        }
        true
    }

    /// The OAuth callback finished a flow's sign-in: keep the token and move
    /// the flow on (the UI, polling the external step, picks up the result).
    pub async fn oauth_done(self: &Arc<Self>, flow_id: &str, domain: &str, token: Token) -> Result<FlowView> {
        let f = self.flows.lock().get(flow_id).cloned().ok_or_else(|| anyhow!("the setup flow expired: start again"))?;
        let mut g = f.lock().await;
        if g.domain != domain {
            bail!("sign-in does not belong to this flow");
        }
        self.tokens.lock().insert(flow_id.to_owned(), (domain.to_owned(), token));
        let waiting =
            matches!(&g.result, FlowResult::External { step_id, .. } | FlowResult::Form { step_id, .. } if step_id == OAUTH_STEP || step_id == OAUTH_APP_STEP);
        if !waiting {
            return Ok(g.view(g.result.clone()));
        }
        let r = self.run_step(&mut g, OAUTH_STEP, None, false).await;
        // A sign-in has side effects: no way back past it.
        g.history.clear();
        g.step_no += 1;
        let flow = g.take();
        drop(g);
        self.flows.lock().remove(flow_id);
        let view = self.finish(flow, r).await?;
        if view.result.is_done() {
            self.finished.lock().insert(flow_id.to_owned(), (view.clone(), Instant::now()));
        }
        Ok(view)
    }

    /// Run one step; handler errors become an `abort` (flows never 500).
    async fn run_step(&self, flow: &mut Flow, step_id: &str, input: Option<Map<String, Value>>, first: bool) -> FlowResult {
        let r = if flow.how == How::OAuth && (step_id == OAUTH_STEP || step_id == OAUTH_APP_STEP) {
            self.oauth_step(flow, step_id, input).await
        } else if flow.how == How::Default {
            self.default_entry_step(flow, step_id, input)
        } else {
            self.delegate(flow, step_id, input, first).await
        };
        flow.touched = Instant::now();
        match r.and_then(|r| r.validate().map(|_| r)) {
            Ok(mut r) => {
                // Field labels of built-in forms (incl. the hub's default / OAuth forms) and of the hub's OAuth
                // app form; plugins' own texts stay as sent.
                if let FlowResult::Form { step_id: sid, schema, .. } = &mut r {
                    if matches!(flow.handler, Handler::Builtin(_)) || sid == OAUTH_APP_STEP {
                        schema_i18n(&flow.domain, schema);
                    }
                }
                r
            }
            Err(e) => {
                tracing::warn!("setup flow {} ({}) step {step_id}: {e:#}", flow.id, flow.domain);
                FlowResult::abort("flow_error").with_msg(Msg::new("flows.abort.flow_error_detail").p("error", format!("{e:#}")))
            }
        }
    }

    /// One step answered by the integration / plugin.
    async fn delegate(&self, flow: &mut Flow, step_id: &str, input: Option<Map<String, Value>>, first: bool) -> Result<FlowResult> {
        let own = flow.entry.as_ref().map(|e| e.entry_id.clone());
        let mut ctx = FlowCtx {
            hub: self.integrations.hub().clone(),
            flow_id: flow.id.clone(),
            domain: flow.domain.clone(),
            source: flow.source.clone(),
            context: std::mem::take(&mut flow.context),
            discovery: flow.discovery.clone(),
            existing: self.existing(&flow.handler, &flow.domain).into_iter().filter(|e| Some(&e.entry_id) != own.as_ref()).collect(),
            entry: flow.entry.clone(),
        };
        let r = match &flow.handler {
            Handler::Builtin(i) => i.flow_step(&mut ctx, step_id, input).await,
            Handler::Plugin(pid) => self.plugins.flow_step(pid, &mut ctx, step_id, input, first).await,
        };
        flow.context = ctx.context;
        // A built-in "add" flow may end up changing an entry it found instead of adding one.
        if matches!(flow.handler, Handler::Builtin(_)) {
            flow.entry = ctx.entry;
        }
        r
    }

    /// The hub's default reauth (secret fields) / options (option keys) form.
    fn default_entry_step(&self, flow: &Flow, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        let entry = flow.entry.as_ref().ok_or_else(|| anyhow!("no entry"))?;
        if step_id != flow.source {
            bail!("unknown step '{step_id}'");
        }
        let schema = self.handler_schema(&flow.handler);
        let reauth = flow.source == "reauth";
        let keys = if reauth { secret_props(&schema) } else { self.option_keys(&flow.handler) };
        let sub = sub_schema(&schema, &keys);
        let Some(input) = input else {
            // Options start from the current values (secrets redacted); reauth from empty fields.
            let mut cur: Map<String, Value> =
                if reauth { Map::new() } else { entry.options.iter().filter(|(k, _)| keys.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect() };
            crate::api::redact_options(&mut cur, Some(&schema));
            let text = crate::i18n::Msg::new(if reauth { "flows.reauth.description" } else { "flows.options.description" }).p("title", entry.title.clone());
            return Ok(FlowResult::form(&flow.source, schema_with_defaults(&sub, &cur)).last_step().with_msg(text));
        };
        let mut check = input.clone();
        if !reauth {
            // Options: a redacted secret shown in the form keeps its value. Reauth needs new ones.
            crate::api::keep_secrets(&mut check, &entry.options, Some(&schema));
        }
        match crate::integrations::options_error(&sub, &check) {
            None => Ok(FlowResult::create(entry.title.clone(), input)),
            Some(m) => Ok(FlowResult::form(&flow.source, schema_with_defaults(&sub, &input)).last_step().with_error_msg("base", m)),
        }
    }

    /// The hub's OAuth steps: application credentials (when missing), then the
    /// provider's consent page; once the callback brought a token, go on.
    async fn oauth_step(&self, flow: &mut Flow, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        let hub = self.integrations.hub().clone();
        let spec = self.oauth_spec(&flow.domain).ok_or_else(|| anyhow!("{} does not sign in with OAuth2", flow.domain))?;
        let name = self.handler_name(&flow.handler);
        let redirect = flow.redirect_uri.clone().unwrap_or_default();
        let app_form = || {
            let console = if spec.console_url.is_empty() { "none".to_owned() } else { spec.console_url.clone() };
            let text = crate::i18n::Msg::new("flows.oauth_app.description").p("name", name.clone()).p("redirect", redirect.clone()).p("console", console);
            FlowResult::form(
                OAUTH_APP_STEP,
                json!({ "type": "object", "required": ["client_id"], "properties": {
                    "client_id": { "type": "string", "title": "Client ID" },
                    "client_secret": { "type": "string", "title": "Client secret", "format": "password" } } }),
            )
            .with_msg(text)
        };
        if step_id == OAUTH_APP_STEP {
            let Some(input) = input.as_ref() else { return Ok(app_form()) };
            let get = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            if let Err(e) =
                oauth2::set_credential(&hub, &flow.domain, &oauth2::AppCredential { client_id: get("client_id"), client_secret: get("client_secret") })
            {
                return Ok(app_form().with_error("base", format!("{e:#}")));
            }
        }
        if self.tokens.lock().contains_key(&flow.id) {
            return self.after_oauth(flow).await;
        }
        if oauth2::client(&hub, &flow.domain, &spec).is_none() {
            return Ok(app_form());
        }
        if redirect.is_empty() {
            bail!("the sign-in needs this hub's callback address (redirect_uri)");
        }
        let (url, _) = oauth2::authorize_flow(&hub, &flow.domain, &spec, &flow.id, &redirect)?;
        let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
        let text = if step_id == OAUTH_STEP && input.is_some() {
            crate::i18n::Msg::new("flows.oauth.retry")
        } else {
            crate::i18n::Msg::new("flows.oauth.description")
        }
        .p("host", host)
        .p("name", name.clone());
        Ok(FlowResult::External { step_id: OAUTH_STEP.into(), url, description: None, i18n: None }.with_msg(text))
    }

    /// After the sign-in: reauth re-links the entry; a new entry continues
    /// with the handler's own flow (or its options form, or is created).
    async fn after_oauth(&self, flow: &mut Flow) -> Result<FlowResult> {
        if let Some(e) = &flow.entry {
            return Ok(FlowResult::create(e.title.clone(), Map::new()));
        }
        let (config_flow, name) = match &flow.handler {
            Handler::Builtin(i) => (i.config_flow(), i.name().to_owned()),
            Handler::Plugin(pid) => self.plugins.manifest(pid).map(|m| (m.config_flow, m.name)).ok_or_else(|| anyhow!("plugin removed"))?,
        };
        let no_fields = self.handler_schema(&flow.handler).get("properties").and_then(Value::as_object).is_none_or(Map::is_empty);
        if !config_flow && no_fields {
            return Ok(FlowResult::create(flow.context.get("title").and_then(Value::as_str).map_or(name, str::to_owned), Map::new()));
        }
        self.delegate(flow, "user", None, true).await
    }

    /// Store the new result; create the entry on `create_entry`, start the
    /// progress driver on `progress`.
    async fn finish(self: &Arc<Self>, mut flow: Flow, result: FlowResult) -> Result<FlowView> {
        let mut view = flow.view(result.clone());
        match &result {
            FlowResult::CreateEntry { title, data, options } => {
                let mut opts = data.clone();
                opts.extend(options.clone());
                let token = self.tokens.lock().remove(&flow.id).map(|(_, t)| t);
                let r = match &flow.entry {
                    Some(e) => self.update_existing(&flow.handler, e, opts, token).await.map_err(|e| ("update_failed", "flows.abort.update_failed", e)),
                    None => self.create(&flow.handler, &flow.domain, title, opts, token).await.map_err(|e| ("create_failed", "flows.abort.create_failed", e)),
                };
                match r {
                    Ok(st) => view.entry = Some(st),
                    Err((reason, key, e)) => view.result = FlowResult::abort(reason).with_msg(Msg::new(key).p("error", format!("{e:#}"))),
                }
                if let Handler::Plugin(pid) = &flow.handler {
                    self.plugins.flow_abort(pid, &flow.id);
                }
            }
            FlowResult::Abort { .. } => {
                self.tokens.lock().remove(&flow.id);
                if let Handler::Plugin(pid) = &flow.handler {
                    self.plugins.flow_abort(pid, &flow.id);
                }
            }
            _ => {
                let progress = matches!(result, FlowResult::Progress { .. });
                if !matches!(result, FlowResult::Form { .. } | FlowResult::Menu { .. }) {
                    // Progress / external steps have side effects (pairing, sign-in): no way back past them.
                    flow.history.clear();
                }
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

    async fn create(&self, h: &Handler, domain: &str, title: &str, opts: Map<String, Value>, token: Option<Token>) -> Result<EntryStatus> {
        let hub = self.integrations.hub();
        let id = ulid::Ulid::new().to_string().to_lowercase();
        // The token is in place before the entry's first setup asks for it.
        if let Some(t) = &token {
            oauth2::store_token(hub, &id, t)?;
        }
        let r = match h {
            Handler::Builtin(_) => {
                let r = self.integrations.create_entry_with_id(&id, domain, title, opts).await;
                // A stored entry whose setup failed is still the flow's result (shown as failed, retried).
                match self.integrations.entry(&id) {
                    Some(e) => Ok(self.integrations.entry_status(&e)),
                    None => Err(r.err().unwrap_or_else(|| anyhow!("entry was not created"))),
                }
            }
            Handler::Plugin(pid) => self.plugins.create_entry_with_id(pid, &id, title, opts).await,
        };
        if r.is_err() && token.is_some() {
            oauth2::remove_entry(hub, &id);
        }
        r
    }

    /// Entry flows: merge the result into the entry's options (`null`
    /// removes a key, a redacted secret keeps it), store a new token, reload.
    async fn update_existing(&self, h: &Handler, e: &ConfigEntry, data: Map<String, Value>, token: Option<Token>) -> Result<EntryStatus> {
        let current = self.find_entry(&e.entry_id).ok_or_else(|| anyhow!("the entry was deleted"))?;
        let mut opts = current.options.clone();
        for (k, v) in data {
            if v.is_null() {
                opts.remove(&k);
            } else if v.as_str() != Some(crate::api::REDACTED) {
                opts.insert(k, v);
            }
        }
        if let Some(t) = &token {
            oauth2::store_token(self.integrations.hub(), &e.entry_id, t)?;
        }
        match h {
            Handler::Builtin(_) => {
                let e = self.integrations.update_entry(&e.entry_id, None, Some(opts), None).await?;
                Ok(self.integrations.entry_status(&e))
            }
            Handler::Plugin(_) => self.plugins.update_entry(&e.entry_id, None, Some(opts), None).await,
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
                    FlowResult::abort("timeout").with_msg(crate::i18n::Msg::new("flows.timeout.description"))
                } else {
                    m.run_step(&mut guard, &step_id, None, false).await
                };
                if matches!(r, FlowResult::Progress { .. }) {
                    guard.result = r;
                    continue;
                }
                if !r.is_done() {
                    guard.step_no += 1;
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
