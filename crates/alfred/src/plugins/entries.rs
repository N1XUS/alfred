//! SDK v2 for process plugins: config entries (many instances per plugin),
//! setup flows, batched states, entity v2 fields and diagnostics.

use super::{apply_defaults, PluginManager, PluginOwner, Status, K_OPTS};
use crate::core::{registry::Device, slugify, Attributes, Context, EntityOwner, STATE_UNAVAILABLE};
use crate::flows::{default_step, FlowCtx, FlowResult};
use crate::integrations::{entry_state, needs_user, oauth2, validate_options, ConfigEntry, EntryStatus, RETRY_SECS};
use anyhow::{anyhow, bail, Context as _, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub(super) const K_ENTRY: &str = "plugin_entries/";
/// Entries migrated from v1 options: entities registered before keep their ids.
const K_LEGACY: &str = "plugin_entries_legacy/";
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
const FLOW_TIMEOUT: Duration = Duration::from_secs(60);
/// Max states in one `set_states` call.
pub const MAX_BATCH: usize = 1000;

/// Runtime state of one plugin config entry.
#[derive(Debug, Default, Clone)]
pub(super) struct EntryRt {
    pub plugin: String,
    pub state: &'static str,
    pub error: Option<String>,
    pub attempts: u32,
    /// Entities registered with this `entry_id`.
    pub entities: Vec<String>,
}

/// `register_entity` v2 fields copied into state attributes (where the core
/// keeps them; UI cards, statistics, energy and the assistant read them there).
pub const ENTITY_V2_ATTRS: &[&str] = &[
    "device_class",
    "unit_of_measurement",
    "state_class",
    "entity_category",
    "translation_key",
    "supported_features",
    "suggested_display_precision",
    "options",
];

/// Device v2 (`register_entity.device`).
#[derive(Debug, Default, Deserialize)]
struct DeviceV2 {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    manufacturer: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    sw_version: Option<String>,
    #[serde(default)]
    hw_version: Option<String>,
    #[serde(default, alias = "serial")]
    serial_number: Option<String>,
    #[serde(default)]
    identifiers: Vec<String>,
    /// `[["mac", "aa:bb:…"], …]`.
    #[serde(default)]
    connections: Vec<(String, String)>,
    #[serde(default)]
    via_device: Option<String>,
    #[serde(default)]
    suggested_area: Option<String>,
    #[serde(default)]
    configuration_url: Option<String>,
}

impl PluginManager {
    // ------------------------------------------------------------------ entries

    pub(super) fn is_multi_entry(&self, id: &str) -> bool {
        self.plugins.lock().get(id).is_some_and(|p| p.manifest.multi_entry)
    }

    /// Running, compatible multi-entry plugin owning `domain` (or with id `domain`).
    pub fn plugin_for_domain(&self, domain: &str) -> Option<String> {
        self.plugins
            .lock()
            .iter()
            .find(|(id, p)| p.manifest.multi_entry && p.status != Status::Incompatible && (p.manifest.domain() == domain || id.as_str() == domain))
            .map(|(id, _)| id.clone())
    }

    /// Options schema of a plugin domain's entries.
    pub fn entry_schema(&self, domain: &str) -> Option<Value> {
        let id = self.plugin_for_domain(domain)?;
        self.plugins.lock().get(&id).and_then(|p| p.manifest.config_schema.clone())
    }

    /// All plugin config entries.
    pub fn all_entries(&self) -> Vec<ConfigEntry> {
        let mut v: Vec<ConfigEntry> = self.hub.storage.scan::<ConfigEntry>(K_ENTRY).map(|v| v.into_iter().map(|(_, e)| e).collect()).unwrap_or_default();
        v.sort_by(|a, b| a.title.cmp(&b.title));
        v
    }

    /// Entries of a plugin domain.
    pub fn entries_of(&self, domain: &str) -> Vec<ConfigEntry> {
        self.all_entries().into_iter().filter(|e| e.domain == domain).collect()
    }

    pub fn entry(&self, entry_id: &str) -> Option<ConfigEntry> {
        self.hub.storage.get::<ConfigEntry>(&format!("{K_ENTRY}{entry_id}")).ok().flatten()
    }

    fn plugin_of_entry(&self, e: &ConfigEntry) -> Option<String> {
        self.plugin_for_domain(&e.domain)
    }

    pub fn entry_status(&self, e: &ConfigEntry) -> EntryStatus {
        let rt = self.entry_rt.lock().get(&e.entry_id).cloned().unwrap_or_default();
        // A revoked OAuth sign-in waits for the user like rejected credentials.
        let revoked = self.oauth_spec(&e.domain).is_some() && oauth2::link_state(&self.hub, &e.entry_id) == "reauth_required";
        let state = entry_state(e.enabled, rt.state == "loaded", rt.error.as_deref(), revoked);
        EntryStatus { entry: e.clone(), state, error: rt.error }
    }

    /// Set up a failed entry again now (repairs "Try again"). True when loaded.
    pub async fn retry_entry(self: &Arc<Self>, entry_id: &str) -> bool {
        let Some(e) = self.entry(entry_id).filter(|e| e.enabled) else { return false };
        let Some(pid) = self.plugin_of_entry(&e) else { return false };
        if self.entry_rt.lock().get(entry_id).is_some_and(|r| r.state == "loaded") {
            return true;
        }
        self.setup_entry(&pid, &e).await;
        self.entry_rt.lock().get(entry_id).is_some_and(|r| r.state == "loaded")
    }

    /// Plugin → hub `oauth2_token {entry_id | flow_id, force_refresh?}`: a
    /// fresh access token of the plugin's own entry (or of its setup flow
    /// after the sign-in step). Never the refresh token or client secret.
    pub(super) async fn oauth2_token(&self, plugin_id: &str, p: &Value) -> Result<Value> {
        let (domain, spec) = {
            let ps = self.plugins.lock();
            let m = &ps.get(plugin_id).ok_or_else(|| anyhow!("plugin not found"))?.manifest;
            (m.domain().to_owned(), m.oauth2.as_ref().map(|o| o.spec()).ok_or_else(|| anyhow!("plugin.toml has no [oauth2]"))?)
        };
        if let Some(fid) = p.get("flow_id").and_then(Value::as_str) {
            let fm = self.flows.get().and_then(Weak::upgrade).ok_or_else(|| anyhow!("no setup flows"))?;
            let t = fm.flow_access_token(fid, &domain).ok_or_else(|| anyhow!("flow {fid} has no sign-in (yet)"))?;
            return Ok(json!({ "access_token": t, "token_type": "Bearer" }));
        }
        let eid = p.get("entry_id").and_then(Value::as_str).ok_or_else(|| anyhow!("entry_id or flow_id required"))?;
        let e = self.entry(eid).filter(|e| e.domain == domain).ok_or_else(|| anyhow!("entry {eid} does not belong to this plugin"))?;
        let session = {
            let cached = self.sessions.lock().get(eid).cloned();
            match cached {
                Some(s) => s,
                None => {
                    let s = oauth2::Session::for_entry(&self.hub, &e, spec)?;
                    self.sessions.lock().insert(eid.to_owned(), s.clone());
                    s
                }
            }
        };
        let force = p.get("force_refresh").and_then(Value::as_bool) == Some(true);
        let access = if force { session.refresh().await } else { session.access_token().await };
        let access = match access {
            Ok(a) => a,
            Err(err) => {
                if oauth2::link_state(&self.hub, eid) == "reauth_required" {
                    self.log(plugin_id, "warn", format!("entry {} needs a new sign-in: {err:#}", e.title));
                }
                return Err(err);
            }
        };
        let expires_at = oauth2::token(&self.hub, eid).map(|t| t.expires_at).unwrap_or(0);
        Ok(json!({ "access_token": access, "token_type": "Bearer", "expires_at": expires_at }))
    }

    /// Plugin → hub `request_reauth {entry_id, message?}`: the credentials of
    /// a running entry stopped working; it waits for the user's Reconnect.
    pub(super) fn request_reauth(&self, plugin_id: &str, p: &Value) -> Result<Value> {
        let eid = p.get("entry_id").and_then(Value::as_str).ok_or_else(|| anyhow!("entry_id required"))?;
        let e = self.entry(eid).ok_or_else(|| anyhow!("unknown entry_id {eid}"))?;
        if self.plugin_of_entry(&e).as_deref() != Some(plugin_id) {
            bail!("entry {eid} does not belong to this plugin");
        }
        let msg = p.get("message").and_then(Value::as_str).unwrap_or("credentials rejected").chars().take(300).collect::<String>();
        let first = {
            let mut rt = self.entry_rt.lock();
            let s = rt.entry(eid.to_owned()).or_default();
            let first = !s.error.as_deref().is_some_and(needs_user);
            s.error = Some(format!("reauth required: {msg}"));
            first
        };
        if first {
            self.hub.notify_msg(crate::i18n::Msg::new("notify.reauth.title").p("title", e.title.clone()), crate::i18n::Msg::new("notify.reauth.message"));
        }
        Ok(json!({}))
    }

    /// Entity ids created by an entry.
    pub fn entry_entities(&self, entry_id: &str) -> Vec<String> {
        self.entry_rt.lock().get(entry_id).map(|r| r.entities.clone()).unwrap_or_default()
    }

    /// Store a new entry for `plugin_id` and set it up if the plugin runs.
    pub async fn create_entry(self: &Arc<Self>, plugin_id: &str, title: &str, options: Map<String, Value>) -> Result<EntryStatus> {
        self.create_entry_with_id(plugin_id, &ulid::Ulid::new().to_string().to_lowercase(), title, options).await
    }

    /// [`Self::create_entry`] with a chosen id (OAuth: the token is stored first).
    pub async fn create_entry_with_id(self: &Arc<Self>, plugin_id: &str, entry_id: &str, title: &str, options: Map<String, Value>) -> Result<EntryStatus> {
        let (domain, schema) = {
            let ps = self.plugins.lock();
            let p = ps.get(plugin_id).ok_or_else(|| anyhow!("plugin not found"))?;
            if !p.manifest.multi_entry {
                bail!("plugin {plugin_id} has one options form, not config entries");
            }
            (p.manifest.domain().to_owned(), p.manifest.config_schema.clone())
        };
        if let Some(s) = &schema {
            validate_options(s, &options)?;
        }
        if self.entry(entry_id).is_some() {
            bail!("entry {entry_id} exists already");
        }
        let e = ConfigEntry { entry_id: entry_id.to_owned(), domain, title: title.to_owned(), options, enabled: true };
        self.hub.storage.set(&format!("{K_ENTRY}{}", e.entry_id), &e)?;
        self.setup_entry(plugin_id, &e).await;
        Ok(self.entry_status(&e))
    }

    /// Change title / options / enabled; the entry is unloaded and set up again.
    /// Secrets shown redacted (or left out) keep their stored values.
    pub async fn update_entry(
        self: &Arc<Self>,
        entry_id: &str,
        title: Option<String>,
        options: Option<Map<String, Value>>,
        enabled: Option<bool>,
    ) -> Result<EntryStatus> {
        let mut e = self.entry(entry_id).ok_or_else(|| anyhow!("entry not found"))?;
        let pid = self.plugin_of_entry(&e).ok_or_else(|| anyhow!("plugin for {} is not installed", e.domain))?;
        let schema = self.plugins.lock().get(&pid).and_then(|p| p.manifest.config_schema.clone());
        if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
            e.title = t;
        }
        if let Some(mut o) = options {
            crate::api::keep_secrets(&mut o, &e.options, schema.as_ref());
            if let Some(s) = &schema {
                validate_options(s, &o)?;
            }
            e.options = o;
        }
        if let Some(en) = enabled {
            e.enabled = en;
        }
        self.hub.storage.set(&format!("{K_ENTRY}{entry_id}"), &e)?;
        self.unload_entry(&pid, entry_id, false).await;
        if e.enabled {
            self.setup_entry(&pid, &e).await;
        }
        Ok(self.entry_status(&e))
    }

    /// Unload and delete an entry with its entities.
    pub async fn delete_entry(&self, entry_id: &str) -> Result<()> {
        let e = self.entry(entry_id).ok_or_else(|| anyhow!("entry not found"))?;
        if let Some(pid) = self.plugin_of_entry(&e) {
            self.unload_entry(&pid, entry_id, true).await;
        }
        self.entry_rt.lock().remove(entry_id);
        self.sessions.lock().remove(entry_id);
        self.hub.storage.delete(&format!("{K_ENTRY}{entry_id}"))?;
        self.hub.storage.delete(&format!("{K_LEGACY}{entry_id}"))?;
        oauth2::remove_entry(&self.hub, entry_id);
        Ok(())
    }

    /// v1 → v2 migration: a multi-entry plugin without entries whose old
    /// single-instance options exist gets them as its first entry.
    pub(super) fn migrate_options(&self, id: &str) {
        let (domain, name) = match self.plugins.lock().get(id) {
            Some(p) if p.manifest.multi_entry => (p.manifest.domain().to_owned(), p.manifest.name.clone()),
            _ => return,
        };
        let key = format!("{K_OPTS}{id}");
        let Ok(Some(opts)) = self.hub.storage.get::<Map<String, Value>>(&key) else { return };
        if !self.entries_of(&domain).is_empty() {
            return;
        }
        let e = ConfigEntry { entry_id: ulid::Ulid::new().to_string().to_lowercase(), domain, title: name, options: opts, enabled: true };
        match self.hub.storage.set(&format!("{K_ENTRY}{}", e.entry_id), &e).and_then(|_| self.hub.storage.delete(&key).map(|_| ())) {
            Ok(()) => {
                // Its entities keep their ids: adopted on first registration.
                let _ = self.hub.storage.set(&format!("{K_LEGACY}{}", e.entry_id), &true);
                self.log(id, "info", format!("migrated plugin options to config entry {}", e.entry_id));
            }
            Err(err) => self.log(id, "error", format!("migrating plugin options: {err:#}")),
        }
    }

    /// Send `setup_entry` (when the plugin runs); failures retry with back-off
    /// unless they need the user (bad credentials).
    pub(super) fn setup_entry<'a>(
        self: &'a Arc<Self>,
        plugin_id: &'a str,
        e: &'a ConfigEntry,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(self.setup_entry_inner(plugin_id, e))
    }

    async fn setup_entry_inner(self: &Arc<Self>, plugin_id: &str, e: &ConfigEntry) {
        if !e.enabled {
            return;
        }
        let (conn, schema) = {
            let ps = self.plugins.lock();
            let Some(p) = ps.get(plugin_id) else { return };
            (p.conn.clone().filter(|_| p.status == Status::Running), p.manifest.config_schema.clone())
        };
        let Some(conn) = conn else {
            // Set up when the plugin (re)starts.
            self.entry_rt.lock().entry(e.entry_id.clone()).or_default().plugin = plugin_id.to_owned();
            return;
        };
        let opts = apply_defaults(schema.as_ref(), e.options.clone());
        let r = conn.request("setup_entry", json!({ "entry_id": e.entry_id, "title": e.title, "options": opts }), SETUP_TIMEOUT).await;
        let retry = {
            let mut rt = self.entry_rt.lock();
            let s = rt.entry(e.entry_id.clone()).or_default();
            s.plugin = plugin_id.to_owned();
            match r {
                Ok(_) => {
                    s.state = "loaded";
                    s.error = None;
                    s.attempts = 0;
                    None
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    if needs_user(&msg) && !s.error.as_deref().is_some_and(needs_user) {
                        self.hub.notify_msg(
                            crate::i18n::Msg::new("notify.reauth.title").p("title", e.title.clone()),
                            crate::i18n::Msg::new("notify.reauth.message"),
                        );
                    }
                    s.state = "failed";
                    s.attempts += 1;
                    let wait = (!needs_user(&msg)).then(|| RETRY_SECS[(s.attempts as usize - 1).min(RETRY_SECS.len() - 1)]);
                    s.error = Some(msg);
                    wait
                }
            }
        };
        if let Some(secs) = retry {
            self.log(plugin_id, "warn", format!("entry {} failed to set up; retrying in {secs} s", e.title));
            let me = Arc::downgrade(self);
            let (pid, eid) = (plugin_id.to_owned(), e.entry_id.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                let Some(m) = me.upgrade() else { return };
                let still_failed = m.entry_rt.lock().get(&eid).is_some_and(|r| r.state == "failed");
                if let (true, Some(e)) = (still_failed, m.entry(&eid)) {
                    m.setup_entry(&pid, &e).await;
                }
            });
        }
    }

    /// Send `unload_entry`; mark its entities unavailable, or remove them.
    pub(super) async fn unload_entry(&self, plugin_id: &str, entry_id: &str, remove: bool) {
        let conn = self.plugins.lock().get(plugin_id).and_then(|p| p.conn.clone());
        let loaded = self.entry_rt.lock().get(entry_id).is_some_and(|r| r.state == "loaded");
        if let (Some(c), true) = (conn, loaded) {
            if let Err(e) = c.request("unload_entry", json!({ "entry_id": entry_id }), Duration::from_secs(10)).await {
                self.log(plugin_id, "warn", format!("unload_entry {entry_id}: {e:#}"));
            }
        }
        let ents = {
            let mut rt = self.entry_rt.lock();
            let s = rt.entry(entry_id.to_owned()).or_default();
            s.state = "";
            s.error = None;
            std::mem::take(&mut s.entities)
        };
        if let Some(p) = self.plugins.lock().get_mut(plugin_id) {
            p.entities.retain(|e| !ents.contains(e));
        }
        for id in ents {
            self.hub.services.remove_owner(&id);
            if remove {
                self.hub.states.remove(&id, Context::new());
                self.hub.registry.remove_entity(&id);
            } else if let Some(s) = self.hub.states.get(&id) {
                self.hub.states.set(&id, STATE_UNAVAILABLE, s.attributes, false, Context::new());
            }
        }
    }

    /// After `initialize`: set up every enabled entry of the plugin.
    pub(super) async fn setup_all_entries(self: &Arc<Self>, plugin_id: &str) {
        let domain = match self.plugins.lock().get(plugin_id) {
            Some(p) if p.manifest.multi_entry => p.manifest.domain().to_owned(),
            _ => return,
        };
        for e in self.entries_of(&domain) {
            self.setup_entry(plugin_id, &e).await;
        }
    }

    /// Process gone: its entries are no longer loaded (entities already unavailable).
    pub(super) fn entries_stopped(&self, plugin_id: &str) {
        for s in self.entry_rt.lock().values_mut().filter(|s| s.plugin == plugin_id) {
            if s.state == "loaded" {
                s.state = "";
            }
            s.entities.clear();
        }
    }

    // ------------------------------------------------------------------ flows

    /// Can a flow start for this plugin?
    pub fn flow_precheck(&self, plugin_id: &str) -> Result<()> {
        let ps = self.plugins.lock();
        let p = ps.get(plugin_id).ok_or_else(|| anyhow!("plugin not found"))?;
        if !p.manifest.multi_entry {
            bail!("{} has one options form (Plugins tab), not setup flows", p.manifest.name);
        }
        if p.manifest.config_flow && (p.status != Status::Running || p.conn.is_none()) {
            bail!("{} is not running ({:?}); start it first", p.manifest.name, p.status);
        }
        Ok(())
    }

    /// One flow step: `flow_start` / `flow_step` to a `config_flow` plugin,
    /// else the default one-form flow from `config_schema`.
    pub async fn flow_step(&self, plugin_id: &str, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>, first: bool) -> Result<FlowResult> {
        let (conn, manifest) = {
            let ps = self.plugins.lock();
            let p = ps.get(plugin_id).ok_or_else(|| anyhow!("plugin not found"))?;
            (p.conn.clone(), p.manifest.clone())
        };
        if !manifest.config_flow {
            let schema = manifest.config_schema.clone().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            return default_step(&schema, &manifest.name, ctx, step_id, input);
        }
        let conn = conn.ok_or_else(|| anyhow!("{} is not running", manifest.name))?;
        let entries: Vec<Value> = ctx.existing.iter().map(|e| json!({ "entry_id": e.entry_id, "title": e.title, "options": e.options })).collect();
        let entry = ctx.entry.as_ref().map(|e| json!({ "entry_id": e.entry_id, "title": e.title, "options": e.options }));
        let r = if first {
            conn.request("flow_start", json!({ "flow_id": ctx.flow_id, "source": ctx.source, "step_id": step_id, "entry": entry, "context": ctx.context, "discovery": ctx.discovery, "entries": entries }), FLOW_TIMEOUT).await?
        } else {
            conn.request("flow_step", json!({ "flow_id": ctx.flow_id, "step_id": step_id, "input": input, "entries": entries }), FLOW_TIMEOUT).await?
        };
        serde_json::from_value(r).context("invalid flow result from plugin")
    }

    /// Tell a `config_flow` plugin a flow ended (it may drop per-flow state).
    pub fn flow_abort(&self, plugin_id: &str, flow_id: &str) {
        let conn = self.plugins.lock().get(plugin_id).filter(|p| p.manifest.config_flow).and_then(|p| p.conn.clone());
        if let Some(c) = conn {
            c.notify("flow_abort", json!({ "flow_id": flow_id }));
        }
    }

    // ------------------------------------------------------------------ diagnostics

    /// Redacted diagnostics: plugin info, entries, recent logs and the plugin's
    /// own `diagnostics` answer (api 2). Secrets are redacted by the hub
    /// whatever the plugin returns.
    pub async fn diagnostics(&self, plugin_id: &str, entry_id: Option<&str>) -> Result<Value> {
        let info = self.info(plugin_id).ok_or_else(|| anyhow!("plugin not found"))?;
        let (api, domain, conn, running) = {
            let ps = self.plugins.lock();
            let p = ps.get(plugin_id).ok_or_else(|| anyhow!("plugin not found"))?;
            (p.manifest.api, p.manifest.domain().to_owned(), p.conn.clone(), p.status == Status::Running)
        };
        let schema = info.config_schema.clone();
        let entries: Vec<ConfigEntry> = if self.is_multi_entry(plugin_id) { self.entries_of(&domain) } else { vec![] };
        if let Some(eid) = entry_id {
            if !entries.iter().any(|e| e.entry_id == eid) {
                bail!("entry {eid} does not belong to plugin {plugin_id}");
            }
        }
        // Every secret value the hub knows for this plugin, to mask wherever it shows up.
        let mut secrets: Vec<String> = Vec::new();
        let mut collect = |opts: &Map<String, Value>| {
            for (k, v) in opts {
                if crate::api::is_secret_option(k, schema.as_ref()) || crate::api::is_secret_key(k) {
                    if let Some(s) = v.as_str().filter(|s| s.len() >= 4) {
                        secrets.push(s.to_owned());
                    }
                }
            }
        };
        collect(&info.options);
        entries.iter().for_each(|e| collect(&e.options));

        let data = match (api >= 2, conn, running) {
            (true, Some(c), true) => match c.request("diagnostics", json!({ "entry_id": entry_id }), Duration::from_secs(30)).await {
                Ok(v) => v,
                Err(e) => json!({ "error": format!("{e:#}") }),
            },
            (true, _, _) => json!({ "error": "plugin is not running" }),
            _ => json!({ "error": "plugin API 1 has no diagnostics hook" }),
        };
        let shown_entries: Vec<Value> = entries.iter().filter(|e| entry_id.is_none_or(|id| id == e.entry_id)).map(|e| json!(self.entry_status(e))).collect();
        let mut info_v = json!(info);
        let logs: Vec<Value> = self.logs(plugin_id).into_iter().rev().take(200).rev().map(|l| json!(l)).collect();
        let mut out = json!({
            "generated_at": chrono::Utc::now(),
            "hub_version": self.hub.version,
            "plugin": info_v.take(),
            "entries": shown_entries,
            "data": data,
            "logs": logs,
        });
        redact_diagnostics(&mut out, schema.as_ref(), &secrets);
        Ok(out)
    }

    // ------------------------------------------------------------------ entities v2

    /// `register_entity` (v1 and v2 fields).
    pub(super) fn register_entity_v2(self: &Arc<Self>, id: &str, p: &Value) -> Result<Value> {
        let hub = &self.hub;
        let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
        let unique_id = s("unique_id").ok_or_else(|| anyhow!("unique_id required"))?;
        let domain =
            s("domain").or_else(|| s("entity_id").and_then(|e| e.split_once('.').map(|x| x.0.to_owned()))).ok_or_else(|| anyhow!("domain required"))?;
        let name = s("name").unwrap_or_else(|| unique_id.clone());
        let entry_id = s("entry_id");
        if let Some(eid) = &entry_id {
            let e = self.entry(eid).ok_or_else(|| anyhow!("unknown entry_id {eid}"))?;
            if self.plugin_of_entry(&e).as_deref() != Some(id) {
                bail!("entry {eid} does not belong to this plugin");
            }
        }
        let mut device_name = None;
        let device_id = match p.get("device") {
            Some(d) if d.is_object() => {
                let d: DeviceV2 = serde_json::from_value(d.clone()).context("invalid device")?;
                device_name = Some(d.name.clone()).filter(|n| !n.is_empty());
                Some(self.upsert_plugin_device(id, d)?)
            }
            _ => None,
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(PluginOwner { mgr: self.me.clone(), id: id.to_owned() });
        // Entry entities are keyed per entry, like built-in integrations.
        let uid = match &entry_id {
            Some(e) => format!("{e}:{unique_id}"),
            None => unique_id.clone(),
        };
        let mut is_new = hub.registry.entity_by_unique_id(id, &uid).is_none();
        if let (true, Some(eid)) = (is_new, &entry_id) {
            // Migrated entry: take over the entity this plugin registered under
            // the bare unique_id before it had entries (automations keep working).
            if hub.storage.get::<bool>(&format!("{K_LEGACY}{eid}")).ok().flatten() == Some(true) {
                if let Some(old) = hub.registry.entity_by_unique_id(id, &unique_id) {
                    hub.registry.update_entity(&old.entity_id, |e| e.unique_id = Some(uid.clone()));
                    is_new = false;
                }
            }
        }
        let suggested = match (s("entity_id"), s("suggested_object_id")) {
            (Some(eid), _) => eid,
            (None, Some(obj)) => format!("{domain}.{}", slugify(&obj)),
            (None, None) => format!(
                "{domain}.{}",
                slugify(
                    if p.get("has_entity_name").and_then(Value::as_bool) == Some(true) {
                        device_name.as_deref().map_or(name.clone(), |d| format!("{d} {name}"))
                    } else {
                        name.clone()
                    }
                    .as_str()
                )
            ),
        };
        // A new entity never takes over one that exists outside the registry (YAML,
        // other integrations): the hub picks a free id instead (#47).
        let suggested = if is_new { free_entity_id(hub, suggested) } else { suggested };
        let area_id = s("area").map(|a| hub.registry.ensure_area(&a).id);
        let entry = hub.registry.get_or_create_entity(id, Some(&uid), &suggested, device_id, area_id);
        let entity_id = entry.entity_id;
        hub.services.set_owner(&entity_id, owner);
        if is_new && p.get("disabled_by_default").and_then(Value::as_bool) == Some(true) {
            hub.registry.update_entity(&entity_id, |e| e.disabled = true);
        }

        let mut attrs: Attributes = p.get("attributes").and_then(Value::as_object).cloned().unwrap_or_default();
        for k in ENTITY_V2_ATTRS {
            if let Some(v) = p.get(*k).filter(|v| !v.is_null()) {
                attrs.insert((*k).into(), v.clone());
            }
        }
        check_entity_attrs(&attrs)?;
        let friendly = match (p.get("has_entity_name").and_then(Value::as_bool), &device_name) {
            (Some(true), Some(d)) if name.is_empty() || name == *d => d.clone(),
            (Some(true), Some(d)) => format!("{d} {name}"),
            _ => name.clone(),
        };
        attrs.entry("friendly_name").or_insert(json!(friendly));
        if let Some(i) = s("icon") {
            attrs.insert("icon".into(), json!(i));
        }
        let cur = hub.states.get(&entity_id);
        let state = s("state").or_else(|| cur.as_ref().filter(|c| !c.is_unavailable()).map(|c| c.state.clone())).unwrap_or_else(|| "unknown".into());
        let mut merged = cur.map(|c| c.attributes).unwrap_or_default();
        merged.extend(attrs);
        hub.set_state(&entity_id, &state, merged, Context::new());
        if let Some(pl) = self.plugins.lock().get_mut(id) {
            if !pl.entities.contains(&entity_id) {
                pl.entities.push(entity_id.clone());
            }
        }
        if let Some(eid) = entry_id {
            let mut rt = self.entry_rt.lock();
            let r = rt.entry(eid).or_default();
            r.plugin = id.to_owned();
            if !r.entities.contains(&entity_id) {
                r.entities.push(entity_id.clone());
            }
        }
        Ok(json!({ "entity_id": entity_id }))
    }

    fn upsert_plugin_device(&self, plugin_id: &str, d: DeviceV2) -> Result<String> {
        if d.id.is_empty() {
            bail!("device.id required");
        }
        if let Some(u) = &d.configuration_url {
            if !(u.starts_with("http://") || u.starts_with("https://")) {
                bail!("device.configuration_url must be http(s)");
            }
        }
        let id = format!("{plugin_id}_{}", d.id);
        let mut identifiers = d.identifiers;
        identifiers.extend(d.connections.iter().map(|(k, v)| format!("{}:{}", k.to_lowercase(), v.to_lowercase())));
        let area_id = match (&d.suggested_area, self.hub.registry.device(&id).and_then(|x| x.area_id)) {
            (_, Some(a)) => Some(a),
            (Some(name), None) if !name.trim().is_empty() => Some(self.hub.registry.ensure_area(name.trim()).id),
            _ => None,
        };
        let dev = Device {
            id,
            name: if d.name.is_empty() { d.id.clone() } else { d.name },
            name_by_user: None,
            manufacturer: d.manufacturer,
            model: d.model,
            sw_version: d.sw_version,
            area_id,
            platform: plugin_id.to_owned(),
            identifiers,
            via_device: d.via_device.map(|v| format!("{plugin_id}_{v}")),
            configuration_url: d.configuration_url,
            hw_version: d.hw_version,
            serial_number: d.serial_number,
        };
        Ok(self.hub.registry.upsert_device(dev).id)
    }

    /// `set_states`: many states in one call (only the plugin's own entities).
    pub(super) fn set_states(&self, id: &str, p: &Value) -> Result<Value> {
        let items = p.get("states").and_then(Value::as_array).ok_or_else(|| anyhow!("states (array) required"))?;
        if items.len() > MAX_BATCH {
            bail!("at most {MAX_BATCH} states per set_states call");
        }
        let owned: std::collections::HashSet<String> = self.plugins.lock().get(id).map(|p| p.entities.iter().cloned().collect()).unwrap_or_default();
        let ctx = Context::new();
        let mut errors = Vec::new();
        let mut count = 0usize;
        for it in items {
            let Some(eid) = it.get("entity_id").and_then(Value::as_str) else {
                errors.push(json!({ "entity_id": null, "error": "entity_id required" }));
                continue;
            };
            if !owned.contains(eid) {
                errors.push(json!({ "entity_id": eid, "error": "not registered by this plugin" }));
                continue;
            }
            let attrs: Attributes = it.get("attributes").and_then(Value::as_object).cloned().unwrap_or_default();
            let state = it.get("state").and_then(Value::as_str);
            let r = if it.get("merge").and_then(Value::as_bool).unwrap_or(true) {
                self.hub.update_state(eid, state, attrs, ctx.clone())
            } else {
                self.hub.set_state(eid, state.unwrap_or("unknown"), attrs, ctx.clone())
            };
            if r.is_some() {
                count += 1;
            }
        }
        Ok(json!({ "count": count, "errors": errors }))
    }
}

/// `want`, or `want_2`, `want_3`… when a state or an owner already uses it.
fn free_entity_id(hub: &crate::core::Hub, want: String) -> String {
    let taken = |e: &str| hub.states.get(e).is_some() || hub.services.owner(e).is_some();
    if !taken(&want) {
        return want;
    }
    (2..).map(|n| format!("{want}_{n}")).find(|e| !taken(e)).unwrap_or(want)
}

/// Reject malformed v2 entity metadata early (it drives statistics / energy).
fn check_entity_attrs(a: &Attributes) -> Result<()> {
    if let Some(c) = a.get("entity_category").filter(|v| !v.is_null()) {
        if !matches!(c.as_str(), Some("config" | "diagnostic")) {
            bail!("entity_category must be 'config' or 'diagnostic'");
        }
    }
    if let Some(c) = a.get("state_class").filter(|v| !v.is_null()) {
        if !matches!(c.as_str(), Some("measurement" | "total" | "total_increasing")) {
            bail!("state_class must be measurement, total or total_increasing");
        }
    }
    for k in ["device_class", "translation_key"] {
        if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
            if !v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')) {
                bail!("{k} must be a lower_snake_case string");
            }
        }
    }
    if let Some(v) = a.get("supported_features").filter(|v| !v.is_null()) {
        if !v.is_u64() {
            bail!("supported_features must be a non-negative integer bitmask");
        }
    }
    Ok(())
}

/// Hub-side redaction of a diagnostics document: secret-named keys, schema
/// `format: password` keys, and any known secret value wherever it appears
/// (see [`crate::diagnostics::redact`]).
pub fn redact_diagnostics(v: &mut Value, schema: Option<&Value>, secrets: &[String]) {
    crate::diagnostics::redact(v, schema, secrets);
}
