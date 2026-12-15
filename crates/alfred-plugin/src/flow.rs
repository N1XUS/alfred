//! Config entries and config flows.

use crate::*;

/// A config entry (v2 multi-entry plugins), passed to [`Plugin::on_setup_entry`].
#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    /// Entry id (stable).
    pub entry_id: String,
    /// User-visible title.
    #[serde(default)]
    pub title: String,
    /// Options (schema defaults applied by the hub).
    #[serde(default)]
    pub options: Map<String, Value>,
}

impl Entry {
    /// Typed option.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.options.get(key).and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

/// One setup-flow step (v2, [`Plugin::on_flow`]).
///
/// `user` / `discovery` flows start at step `user`. Entry flows (`reauth`,
/// `reconfigure`, `options`; declared in `plugin.toml` `entry_flows`) start at
/// the step named like the source and carry [`Flow::entry`]; their
/// `create_entry` result is merged into that entry's options (same id).
#[derive(Debug, Clone)]
pub struct Flow {
    /// Flow id.
    pub flow_id: String,
    /// `user`, `discovery`, `reauth`, `reconfigure`, `options`.
    pub source: String,
    /// Step to run (`user` first; entry flows: the source).
    pub step_id: String,
    /// `None` when the step is shown, the submitted values when submitted.
    pub input: Option<Map<String, Value>>,
    /// Pre-filled values (discovery).
    pub discovery: Map<String, Value>,
    /// Existing entries of this plugin: `[{entry_id, title, options}]`.
    pub entries: Vec<Value>,
    /// Scratch state kept between the steps of this flow.
    pub context: Arc<Mutex<Map<String, Value>>>,
    /// Entry flows: the entry being changed.
    pub entry: Option<Entry>,
}

/// Error for rejected credentials: the hub marks the entry
/// `reauth_required` (no retries) and asks the user to Reconnect.
pub fn auth_failed(message: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("reauth required: {message}")
}

pub(crate) fn token_of(v: Value) -> anyhow::Result<String> {
    v.get("access_token").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| anyhow::anyhow!("hub returned no access_token"))
}

impl Flow {
    /// An existing entry has `options[key] == value`.
    pub fn configured(&self, key: &str, value: &Value) -> bool {
        self.entries.iter().any(|e| e["options"].get(key) == Some(value))
    }
}

/// Answer to a flow step (wire shape `{"type": "form", ...}`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FlowResult {
    /// Show a JSON-Schema form; `errors`: field (or `base`) → message.
    Form {
        /// Step id.
        step_id: String,
        /// JSON Schema.
        schema: Value,
        /// Field errors.
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        errors: Map<String, Value>,
        /// Text above the form.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Submitting finishes the flow (button "Add" instead of "Next").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_step: Option<bool>,
        /// Step title (UI header).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Steps in all, when known ("Step 2 of 3").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_steps: Option<u32>,
    },
    /// Pick one option; its id becomes the next `step_id` (the hub calls that step with no input).
    Menu {
        /// Step id.
        step_id: String,
        /// Options (`"id"` or `{id, label}`).
        options: Vec<MenuOption>,
        /// Text above the options.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Step title (UI header).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Steps in all, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_steps: Option<u32>,
    },
    /// Working; the hub re-runs the step (no input) about every second.
    Progress {
        /// Step id.
        step_id: String,
        /// What is happening (`pairing`, …).
        progress_action: String,
    },
    /// Visit `url`; submitting continues the flow.
    External {
        /// Step id.
        step_id: String,
        /// http(s) URL.
        url: String,
    },
    /// Create the config entry.
    CreateEntry {
        /// Entry title.
        title: String,
        /// Entry options.
        data: Map<String, Value>,
    },
    /// End without an entry.
    Abort {
        /// `already_configured`, `no_devices_found`, …
        reason: String,
    },
}

/// One menu choice (wire: `{"id", "label"}`; a plain `"id"` is accepted too).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(from = "MenuOptionWire")]
pub struct MenuOption {
    /// Next step id (a-z, 0-9, `_`, `-`).
    pub id: String,
    /// Shown text.
    pub label: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum MenuOptionWire {
    Id(String),
    Full { id: String, label: Option<String> },
}

impl From<MenuOptionWire> for MenuOption {
    fn from(w: MenuOptionWire) -> Self {
        match w {
            MenuOptionWire::Id(id) => Self { label: id.clone(), id },
            MenuOptionWire::Full { id, label } => Self { label: label.unwrap_or_else(|| id.clone()), id },
        }
    }
}

impl From<&str> for MenuOption {
    fn from(id: &str) -> Self {
        Self { id: id.into(), label: id.into() }
    }
}

impl From<String> for MenuOption {
    fn from(id: String) -> Self {
        Self { label: id.clone(), id }
    }
}

impl From<(&str, &str)> for MenuOption {
    fn from((id, label): (&str, &str)) -> Self {
        Self { id: id.into(), label: label.into() }
    }
}

impl FlowResult {
    /// A form step.
    pub fn form(step_id: impl Into<String>, schema: Value) -> Self {
        Self::Form { step_id: step_id.into(), schema, errors: Map::new(), description: None, last_step: None, title: None, total_steps: None }
    }
    /// A menu step: `[("id", "Label")]`, `["id"]`…; the pick becomes the next step id.
    pub fn menu<O: Into<MenuOption>>(step_id: impl Into<String>, options: impl IntoIterator<Item = O>) -> Self {
        Self::Menu { step_id: step_id.into(), options: options.into_iter().map(Into::into).collect(), description: None, title: None, total_steps: None }
    }
    /// Mark a form as the final step.
    pub fn last_step(mut self) -> Self {
        if let Self::Form { last_step, .. } = &mut self {
            *last_step = Some(true);
        }
        self
    }
    /// Step title (forms and menus).
    pub fn title(mut self, text: impl Into<String>) -> Self {
        if let Self::Form { title, .. } | Self::Menu { title, .. } = &mut self {
            *title = Some(text.into());
        }
        self
    }
    /// Steps in all (forms and menus; "Step 2 of 3").
    pub fn total_steps(mut self, n: u32) -> Self {
        if let Self::Form { total_steps, .. } | Self::Menu { total_steps, .. } = &mut self {
            *total_steps = Some(n);
        }
        self
    }
    /// Add a field error (`base` for the whole form).
    pub fn error(mut self, field: &str, message: impl Into<String>) -> Self {
        if let Self::Form { errors, .. } = &mut self {
            errors.insert(field.into(), Value::String(message.into()));
        }
        self
    }
    /// Text above a form or menu.
    pub fn describe(mut self, text: impl Into<String>) -> Self {
        if let Self::Form { description, .. } | Self::Menu { description, .. } = &mut self {
            *description = Some(text.into());
        }
        self
    }
    /// Create the entry.
    pub fn create(title: impl Into<String>, data: Value) -> Self {
        Self::CreateEntry { title: title.into(), data: data.as_object().cloned().unwrap_or_default() }
    }
    /// Abort.
    pub fn abort(reason: impl Into<String>) -> Self {
        Self::Abort { reason: reason.into() }
    }
}
