//! Process plugins: any-language child processes speaking JSON-RPC 2.0 over
//! stdio (see docs/plugins.md). Crash-isolated and supervised with backoff.

pub mod entries;
mod manifest;
pub mod registry;

/// Environment a helper process inherits from the hub: nothing but these (no API keys,
/// tokens or service settings from the hub's environment file).
const CHILD_ENV: &[&str] = &["PATH", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "TMPDIR", "SSL_CERT_FILE", "SSL_CERT_DIR"];

/// Start a helper (plugin, cloudflared, git, a command-line entity) with a clean environment
/// (`HOME` = `home`) and, on Linux, without the hub's ambient capabilities ([`drop_ambient_caps`]).
pub fn contain_child(cmd: &mut tokio::process::Command, home: &std::path::Path) {
    cmd.env_clear();
    for k in CHILD_ENV {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    cmd.env("HOME", home);
    drop_ambient_caps(cmd);
}

/// The child starts without the hub's ambient capabilities (binding low ports, see
/// deploy/hub/alfred.service): helpers never need them.
pub fn drop_ambient_caps(cmd: &mut tokio::process::Command) {
    #[cfg(target_os = "linux")]
    // SAFETY: only an async-signal-safe syscall between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            // Fails on kernels without ambient capabilities (nothing to drop there).
            libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0);
            Ok(())
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

#[cfg(test)]
mod tests_scope;
#[cfg(test)]
mod tests_v2;

pub use manifest::{parse_version, valid_card_path, Manifest, OAuth2Manifest, ENTRY_FLOWS, IOT_CLASSES, PLUGIN_API, PLUGIN_API_MIN};

use crate::core::services::entity_service_desc;
use crate::core::{bus::recv, Attributes, Context, EntityOwner, Event, Hub, ServiceCall, ServiceDesc, Target, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Context as _, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Starting,
    Stopped,
    Crashed,
    Disabled,
    /// Manifest needs a newer hub / unknown plugin API (`last_error` says why).
    Incompatible,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    pub time: DateTime<Utc>,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub homepage: String,
    pub status: Status,
    pub pid: Option<u32>,
    pub restarts: u32,
    pub entities: usize,
    pub last_error: Option<String>,
    pub config_schema: Option<Value>,
    pub options: Map<String, Value>,
    /// Plugin protocol major (1 or 2).
    pub api: u32,
    /// Domain of its config entries.
    pub domain: String,
    pub multi_entry: bool,
    pub config_flow: bool,
    pub iot_class: Option<String>,
    /// Signs in with OAuth2 (`[oauth2]`): the hub holds the tokens.
    pub oauth2: bool,
    /// Keys the default Options flow edits.
    pub option_keys: Vec<String>,
    /// Entry flows the plugin answers itself.
    pub entry_flows: Vec<String>,
    /// What it may do beyond its own entities (`plugin.toml`), shown to admins.
    pub scope: Scope,
}

/// A plugin's declared scope (#47): everything beyond writing its own entities.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Scope {
    pub call_services: Vec<String>,
    pub fire_events: Vec<String>,
    pub subscribe_events: Vec<String>,
    pub read_states: Vec<String>,
}

/// Live connection to a running plugin process.
struct Conn {
    tx: mpsc::UnboundedSender<String>,
    pending: Mutex<HashMap<i64, oneshot::Sender<Result<Value, String>>>>,
    next_id: AtomicI64,
}

impl Conn {
    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
        self.tx.send(line).map_err(|_| anyhow!("plugin not running"))?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(anyhow!(e)),
            Ok(Err(_)) => Err(anyhow!("plugin exited")),
            Err(_) => {
                self.pending.lock().remove(&id);
                Err(anyhow!("plugin did not answer {method} within {}s", timeout.as_secs()))
            }
        }
    }
    fn notify(&self, method: &str, params: Value) {
        let _ = self.tx.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string());
    }
}

struct Plugin {
    dir: PathBuf,
    manifest: Manifest,
    status: Status,
    pid: Option<u32>,
    restarts: u32,
    last_error: Option<String>,
    logs: VecDeque<LogLine>,
    entities: Vec<String>,
    conn: Option<Arc<Conn>>,
    supervisor: Option<JoinHandle<()>>,
    /// Services registered by this plugin (domain, service).
    services: Vec<(String, String)>,
}

pub struct PluginManager {
    hub: Arc<Hub>,
    dir: PathBuf,
    me: Weak<PluginManager>,
    plugins: Mutex<HashMap<String, Plugin>>,
    /// Runtime state of plugin config entries (entry_id → state).
    entry_rt: Mutex<HashMap<String, entries::EntryRt>>,
    /// Setup flows (OAuth tokens of flows in progress); attached by the flow manager.
    flows: std::sync::OnceLock<Weak<crate::flows::FlowManager>>,
    /// OAuth sessions of entries (one per entry: refreshes never race).
    sessions: Mutex<HashMap<String, Arc<crate::integrations::oauth2::Session>>>,
}

const K_OPTS: &str = "plugin_options/";
const K_DISABLED: &str = "plugin_disabled/";
const MAX_LOGS: usize = 500;

impl PluginManager {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        let dir = hub.config_dir.join("plugins");
        Arc::new_cyclic(|me| Self {
            hub,
            dir,
            me: me.clone(),
            plugins: Mutex::new(HashMap::new()),
            entry_rt: Mutex::new(HashMap::new()),
            flows: Default::default(),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Called by the flow manager (first call wins).
    pub fn attach_flows(&self, flows: Weak<crate::flows::FlowManager>) {
        let _ = self.flows.set(flows);
    }

    /// A plugin's manifest.
    pub fn manifest(&self, id: &str) -> Option<Manifest> {
        self.plugins.lock().get(id).map(|p| p.manifest.clone())
    }

    /// Plugins declaring dashboard card modules: (id, name, plugin dir, module paths).
    pub fn card_modules(&self) -> Vec<(String, String, PathBuf, Vec<String>)> {
        let mut v: Vec<_> = self
            .plugins
            .lock()
            .values()
            .filter(|p| !p.manifest.cards.is_empty())
            .map(|p| (p.manifest.id.clone(), p.manifest.name.clone(), p.dir.clone(), p.manifest.cards.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// OAuth spec of a plugin domain with `[oauth2]`.
    pub fn oauth_spec(&self, domain: &str) -> Option<crate::integrations::oauth2::Spec> {
        let id = self.plugin_for_domain(domain)?;
        self.plugins.lock().get(&id).and_then(|p| p.manifest.oauth2.as_ref().map(|o| o.spec()))
    }

    /// (domain, name, console_url) of plugins that sign in with OAuth2.
    pub fn oauth_plugins(&self) -> Vec<(String, String, String)> {
        self.plugins
            .lock()
            .values()
            .filter_map(|p| p.manifest.oauth2.as_ref().map(|o| (p.manifest.domain().to_owned(), p.manifest.name.clone(), o.console_url.clone())))
            .collect()
    }

    /// Discover plugins in `<config>/plugins/*/plugin.toml` and start enabled ones.
    pub async fn start(self: &Arc<Self>) {
        let _ = std::fs::create_dir_all(&self.dir);
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if !p.join("plugin.toml").exists() {
                continue;
            }
            match Manifest::load(&p) {
                Ok(m) => self.add(p, m),
                Err(err) => tracing::error!("plugin at {}: {err:#}", p.display()),
            }
        }
        let ids: Vec<String> = self.plugins.lock().keys().cloned().collect();
        for id in ids {
            self.migrate_options(&id);
            if self.hub.storage.get::<bool>(&format!("{K_DISABLED}{id}")).ok().flatten() == Some(true) {
                if let Some(p) = self.plugins.lock().get_mut(&id) {
                    p.status = Status::Disabled;
                }
                continue;
            }
            self.start_plugin(&id);
        }
    }

    /// Register a plugin. One this hub cannot run is listed as `incompatible`
    /// (with the reason) and never started.
    pub(crate) fn add(&self, dir: PathBuf, manifest: Manifest) {
        let id = manifest.id.clone();
        let compat = manifest.check_compat(self.hub.version);
        if let Err(e) = &compat {
            tracing::error!("plugin {id}: {e:#}");
        }
        let (status, last_error) = match compat {
            Ok(()) => (Status::Stopped, None),
            Err(e) => (Status::Incompatible, Some(format!("{e:#}"))),
        };
        self.plugins.lock().insert(
            id,
            Plugin {
                dir,
                manifest,
                status,
                pid: None,
                restarts: 0,
                last_error,
                logs: VecDeque::new(),
                entities: vec![],
                conn: None,
                supervisor: None,
                services: vec![],
            },
        );
    }

    pub fn list(&self) -> Vec<PluginInfo> {
        let ids: Vec<String> = self.plugins.lock().keys().cloned().collect();
        let mut v: Vec<PluginInfo> = ids.iter().filter_map(|id| self.info(id)).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn info(&self, id: &str) -> Option<PluginInfo> {
        let opts = self.options(id);
        let ps = self.plugins.lock();
        let p = ps.get(id)?;
        Some(PluginInfo {
            id: id.to_owned(),
            name: p.manifest.name.clone(),
            version: p.manifest.version.clone(),
            description: p.manifest.description.clone(),
            author: p.manifest.author.clone(),
            homepage: p.manifest.homepage.clone(),
            status: p.status.clone(),
            pid: p.pid,
            restarts: p.restarts,
            entities: p.entities.len(),
            last_error: p.last_error.clone(),
            config_schema: p.manifest.config_schema.clone(),
            options: opts,
            api: p.manifest.api,
            domain: p.manifest.domain().to_owned(),
            multi_entry: p.manifest.multi_entry,
            config_flow: p.manifest.config_flow,
            iot_class: p.manifest.iot_class.clone(),
            oauth2: p.manifest.oauth2.is_some(),
            option_keys: p.manifest.option_keys.clone(),
            entry_flows: p.manifest.entry_flows.clone(),
            scope: Scope {
                call_services: p.manifest.call_services.clone(),
                fire_events: p.manifest.fire_events.clone(),
                subscribe_events: p.manifest.subscribe_events.clone(),
                read_states: p.manifest.read_states.clone(),
            },
        })
    }

    /// (id, name, matchers) of installed plugins that declare discovery matchers.
    pub fn discovery_matchers(&self) -> Vec<(String, String, crate::discovery::Matchers)> {
        self.plugins
            .lock()
            .iter()
            .filter(|(_, p)| !p.manifest.discovery.is_empty())
            .map(|(id, p)| (id.clone(), p.manifest.name.clone(), p.manifest.discovery.clone()))
            .collect()
    }

    pub fn logs(&self, id: &str) -> Vec<LogLine> {
        self.plugins.lock().get(id).map(|p| p.logs.iter().cloned().collect()).unwrap_or_default()
    }

    pub fn options(&self, id: &str) -> Map<String, Value> {
        self.hub.storage.get(&format!("{K_OPTS}{id}")).ok().flatten().unwrap_or_default()
    }

    /// Save options and restart the plugin so they take effect. Secrets shown
    /// redacted and sent back (or left out) keep their stored values.
    pub async fn set_options(self: &Arc<Self>, id: &str, mut opts: Map<String, Value>) -> Result<()> {
        if self.is_multi_entry(id) {
            bail!("plugin {id} uses config entries: add or edit an entry instead of plugin options");
        }
        let schema = self.plugins.lock().get(id).ok_or_else(|| anyhow!("plugin not found"))?.manifest.config_schema.clone();
        crate::api::keep_secrets(&mut opts, &self.options(id), schema.as_ref());
        if let Some(s) = &schema {
            crate::integrations::validate_options(s, &opts)?;
        }
        self.hub.storage.set(&format!("{K_OPTS}{id}"), &opts)?;
        self.restart(id).await
    }

    fn log(&self, id: &str, level: &str, message: impl Into<String>) {
        let message = message.into();
        match level {
            "error" => tracing::error!(plugin = id, "{message}"),
            "warn" | "warning" => tracing::warn!(plugin = id, "{message}"),
            "debug" => tracing::debug!(plugin = id, "{message}"),
            _ => tracing::info!(plugin = id, "{message}"),
        }
        if let Some(p) = self.plugins.lock().get_mut(id) {
            p.logs.push_back(LogLine { time: Utc::now(), level: if level == "warning" { "warn".into() } else { level.to_owned() }, message });
            while p.logs.len() > MAX_LOGS {
                p.logs.pop_front();
            }
        }
    }

    pub fn start_plugin(self: &Arc<Self>, id: &str) {
        let mut ps = self.plugins.lock();
        let Some(p) = ps.get_mut(id) else { return };
        if p.supervisor.as_ref().is_some_and(|h| !h.is_finished()) || p.status == Status::Incompatible {
            return;
        }
        p.status = Status::Starting;
        let me = self.clone();
        let id2 = id.to_owned();
        p.supervisor = Some(tokio::spawn(async move { me.supervise(id2).await }));
    }

    pub async fn stop(&self, id: &str) -> Result<()> {
        let (sup, conn) = {
            let mut ps = self.plugins.lock();
            let p = ps.get_mut(id).ok_or_else(|| anyhow!("plugin not found"))?;
            (p.supervisor.take(), p.conn.take())
        };
        if let Some(c) = conn {
            let _ = c.request("shutdown", json!({}), Duration::from_secs(5)).await;
        }
        if let Some(h) = sup {
            h.abort();
        }
        let incompatible = self.plugins.lock().get(id).is_some_and(|p| p.status == Status::Incompatible);
        self.cleanup(id, if incompatible { Status::Incompatible } else { Status::Stopped });
        Ok(())
    }

    pub async fn restart(self: &Arc<Self>, id: &str) -> Result<()> {
        self.stop(id).await?;
        if let Some(p) = self.plugins.lock().get_mut(id) {
            p.restarts = 0;
        }
        self.start_plugin(id);
        Ok(())
    }

    /// Stop the running plugins among `platforms` (a plugin process remembers the entity ids
    /// it was given); returns them for [`Self::start_plugin`].
    pub async fn suspend(&self, platforms: &[String]) -> Vec<String> {
        let running: Vec<String> = self
            .plugins
            .lock()
            .iter()
            .filter(|(id, p)| platforms.contains(id) && p.supervisor.as_ref().is_some_and(|h| !h.is_finished()))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &running {
            if let Err(e) = self.stop(id).await {
                tracing::warn!("stopping plugin {id}: {e:#}");
            }
        }
        running
    }

    /// `entity_ids` changed platform in the registry: list each under the plugin it belongs
    /// to now, so removing a plugin never deletes an entity it no longer owns.
    pub fn reassign(&self, entity_ids: &[String]) {
        let mut ps = self.plugins.lock();
        for eid in entity_ids {
            let platform = self.hub.registry.entity(eid).map(|e| e.platform).unwrap_or_default();
            for (id, p) in ps.iter_mut() {
                let listed = p.entities.contains(eid);
                if listed && *id != platform {
                    p.entities.retain(|e| e != eid);
                } else if !listed && *id == platform {
                    p.entities.push(eid.clone());
                }
            }
        }
    }

    pub async fn set_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<()> {
        self.hub.storage.set(&format!("{K_DISABLED}{id}"), &!enabled)?;
        if enabled {
            self.start_plugin(id);
        } else {
            self.stop(id).await?;
            if let Some(p) = self.plugins.lock().get_mut(id).filter(|p| p.status != Status::Incompatible) {
                p.status = Status::Disabled;
            }
        }
        Ok(())
    }

    pub async fn remove(&self, id: &str) -> Result<()> {
        self.stop(id).await?;
        let p = self.plugins.lock().remove(id).ok_or_else(|| anyhow!("plugin not found"))?;
        for e in &p.entities {
            self.hub.states.remove(e, Context::new());
            self.hub.registry.remove_entity(e);
        }
        if p.dir.starts_with(&self.dir) {
            std::fs::remove_dir_all(&p.dir).ok();
        }
        self.hub.storage.delete(&format!("{K_OPTS}{id}"))?;
        if p.manifest.multi_entry {
            for e in self.entries_of(p.manifest.domain()) {
                for ent in self.entry_entities(&e.entry_id) {
                    self.hub.states.remove(&ent, Context::new());
                    self.hub.registry.remove_entity(&ent);
                }
                self.entry_rt.lock().remove(&e.entry_id);
                self.hub.storage.delete(&format!("{}{}", entries::K_ENTRY, e.entry_id))?;
            }
        }
        Ok(())
    }

    /// Install from a git URL or local path into `<config>/plugins/<id>`.
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    pub fn plugin_dir(&self) -> &Path {
        &self.dir
    }

    pub async fn install(self: &Arc<Self>, source: &str) -> Result<PluginInfo> {
        self.install_ref(source, None).await
    }

    /// Install from a git repository, optionally at a tag/branch.
    pub async fn install_git(self: &Arc<Self>, repo: &str, git_ref: Option<&str>) -> Result<PluginInfo> {
        self.install_ref(repo, git_ref).await
    }

    async fn install_ref(self: &Arc<Self>, source: &str, git_ref: Option<&str>) -> Result<PluginInfo> {
        std::fs::create_dir_all(&self.dir)?;
        let staging = self.dir.join(format!(".install-{}", ulid::Ulid::new()));
        let is_git = source.starts_with("http://") || source.starts_with("https://") || source.starts_with("git@") || source.ends_with(".git");
        if is_git {
            if source.starts_with('-') || git_ref.is_some_and(|r| r.starts_with('-') || r.is_empty()) {
                bail!("invalid git source or ref");
            }
            let protocols = git_protocols(source)?;
            let mut cmd = Command::new("git");
            // Nothing of the hub's environment (API keys…); never asks for a password.
            contain_child(&mut cmd, &self.dir);
            // Only authenticated transports (https, ssh); plain http only to this machine.
            // No ext::/file::/git:// helpers from untrusted URLs.
            cmd.env("GIT_ALLOW_PROTOCOL", protocols).env("GIT_TERMINAL_PROMPT", "0").args(["clone", "--depth", "1"]);
            if let Some(r) = git_ref {
                cmd.args(["--branch", r]);
            }
            let out = cmd.args(["--", source]).arg(&staging).output().await.context("running git (is it installed?)")?;
            if !out.status.success() {
                bail!("git clone failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
        } else {
            let src = PathBuf::from(source);
            if !src.join("plugin.toml").exists() {
                bail!("{source}: no plugin.toml found");
            }
            copy_dir(&src, &staging)?;
        }
        let m = match Manifest::load(&staging).and_then(|m| m.check_compat(self.hub.version).map(|_| m)) {
            Ok(m) => m,
            Err(e) => {
                std::fs::remove_dir_all(&staging).ok();
                return Err(e);
            }
        };
        let dest = self.dir.join(&m.id);
        if self.plugins.lock().contains_key(&m.id) {
            self.stop(&m.id).await.ok();
        }
        if dest.exists() {
            std::fs::remove_dir_all(&dest)?;
        }
        std::fs::rename(&staging, &dest)?;
        let id = m.id.clone();
        self.add(dest, m);
        self.migrate_options(&id);
        self.start_plugin(&id);
        self.info(&id).ok_or_else(|| anyhow!("install failed"))
    }

    pub async fn shutdown(&self) {
        let ids: Vec<String> = self.plugins.lock().keys().cloned().collect();
        futures::future::join_all(ids.iter().map(|id| self.stop(id))).await;
    }

    fn cleanup(&self, id: &str, status: Status) {
        let (entities, services) = {
            let mut ps = self.plugins.lock();
            let Some(p) = ps.get_mut(id) else { return };
            p.status = status;
            p.pid = None;
            p.conn = None;
            (p.entities.clone(), std::mem::take(&mut p.services))
        };
        for e in entities {
            if let Some(s) = self.hub.states.get(&e) {
                self.hub.states.set(&e, STATE_UNAVAILABLE, s.attributes, false, Context::new());
            }
        }
        for (d, s) in services {
            self.hub.services.unregister(&d, &s);
        }
        self.entries_stopped(id);
    }

    // ------------------------------------------------------------------ process

    async fn supervise(self: Arc<Self>, id: String) {
        let mut backoff = Duration::from_secs(1);
        loop {
            let started = Instant::now();
            let res = self.run_once(&id).await;
            let msg = match &res {
                Ok(code) => format!("exited with {code}"),
                Err(e) => format!("{e:#}"),
            };
            self.log(&id, "warn", format!("plugin stopped: {msg}"));
            {
                let mut ps = self.plugins.lock();
                if let Some(p) = ps.get_mut(&id) {
                    p.last_error = Some(msg);
                    p.restarts += 1;
                }
            }
            self.cleanup(&id, Status::Crashed);
            if started.elapsed() > Duration::from_secs(60) {
                backoff = Duration::from_secs(1);
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(300));
            if let Some(p) = self.plugins.lock().get_mut(&id) {
                p.status = Status::Starting;
            }
        }
    }

    async fn run_once(self: &Arc<Self>, id: &str) -> Result<String> {
        let (dir, manifest) = {
            let ps = self.plugins.lock();
            let p = ps.get(id).ok_or_else(|| anyhow!("plugin removed"))?;
            (p.dir.clone(), p.manifest.clone())
        };
        let cmd = manifest.resolve_command(&dir);
        let data_dir = self.hub.config_dir.join("plugin_data").join(id);
        std::fs::create_dir_all(&data_dir)?;
        let mut c = Command::new(&cmd[0]);
        contain_child(&mut c, &data_dir);
        let mut child: Child = c
            .args(&cmd[1..])
            .current_dir(&dir)
            .envs(&manifest.env)
            .env("ALFRED_PLUGIN_ID", id)
            .env("ALFRED_DATA_DIR", &data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {:?}", cmd))?;
        let pid = child.id();
        let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let conn = Arc::new(Conn { tx, pending: Mutex::new(HashMap::new()), next_id: AtomicI64::new(1) });
        {
            let mut ps = self.plugins.lock();
            if let Some(p) = ps.get_mut(id) {
                p.pid = pid;
                p.conn = Some(conn.clone());
            }
        }
        // Writer.
        let writer = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.write_all(b"\n").await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        // Stderr → logs.
        let me = self.clone();
        let id2 = id.to_owned();
        let errlog = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                me.log(&id2, "info", l);
            }
        });
        // Reader.
        let me = self.clone();
        let id2 = id.to_owned();
        let conn2 = conn.clone();
        let subs: Arc<Mutex<HashMap<i64, JoinHandle<()>>>> = Arc::new(Mutex::new(HashMap::new()));
        let subs2 = subs.clone();
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&l) else {
                    me.log(&id2, "warn", format!("non-JSON stdout: {l}"));
                    continue;
                };
                if msg.get("method").is_some() {
                    // Request/notification from plugin: handle concurrently.
                    let (me, id3, conn3, subs3) = (me.clone(), id2.clone(), conn2.clone(), subs2.clone());
                    tokio::spawn(async move { me.handle_plugin_msg(&id3, &conn3, &subs3, msg).await });
                } else if let Some(rid) = msg.get("id").and_then(Value::as_i64) {
                    if let Some(tx) = conn2.pending.lock().remove(&rid) {
                        let r = match msg.get("error") {
                            Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("plugin error").to_owned()),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(r);
                    }
                }
            }
        });

        // Initialize.
        let mut opts = apply_defaults(manifest.config_schema.as_ref(), self.options(id));
        opts.remove("__dummy");
        let init = conn
            .request(
                "initialize",
                json!({ "hub_version": self.hub.version, "api": manifest.api.min(PLUGIN_API), "plugin_id": id, "config": if manifest.multi_entry { json!({}) } else { json!(opts) }, "multi_entry": manifest.multi_entry, "data_dir": data_dir, "config_dir": data_dir }),
                Duration::from_secs(30),
            )
            .await;
        match init {
            Ok(res) => {
                if let Some(svcs) = res.get("services").and_then(Value::as_array) {
                    for s in svcs {
                        if let Ok(d) = serde_json::from_value::<ServiceDesc>(s.clone()) {
                            if let Err(e) = self.register_plugin_service(id, d) {
                                self.log(id, "warn", format!("{e:#}"));
                            }
                        }
                    }
                }
                if let Some(p) = self.plugins.lock().get_mut(id) {
                    p.status = Status::Running;
                    p.last_error = None;
                }
                self.log(id, "info", format!("started (pid {})", pid.unwrap_or(0)));
                if manifest.multi_entry {
                    let (me, id2) = (self.clone(), id.to_owned());
                    tokio::spawn(async move { me.setup_all_entries(&id2).await });
                }
            }
            Err(e) => {
                self.log(id, "error", format!("initialize failed: {e:#}"));
            }
        }

        let status = child.wait().await?;
        reader.abort();
        writer.abort();
        errlog.abort();
        for (_, h) in subs.lock().drain() {
            h.abort();
        }
        for (_, tx) in conn.pending.lock().drain() {
            let _ = tx.send(Err("plugin exited".into()));
        }
        Ok(status.to_string())
    }

    fn register_plugin_service(&self, id: &str, mut d: ServiceDesc) -> Result<()> {
        // A plugin cannot declare a reserved name (`*.reload`, `shell_command.*`…)
        // below the hub's level for it.
        d.access = d.access.max(crate::core::services::unregistered_access(&d.domain, &d.service));
        // Entity-domain services are routed by ownership; registering them
        // globally would hijack every entity of that domain.
        if entity_service_desc(&d.domain, &d.service).is_some() {
            return Ok(());
        }
        // Never replace a service someone else registered (a hub service, another plugin): #47.
        let mine = self.plugins.lock().get(id).is_some_and(|p| p.services.iter().any(|(dm, sv)| *dm == d.domain && *sv == d.service));
        if !mine && self.hub.services.handler(&d.domain, &d.service).is_some() {
            bail!("register_service {}.{}: already registered by the hub or another plugin; pick your own domain (e.g. \"{id}\")", d.domain, d.service);
        }
        let me = self.me.clone();
        let pid = id.to_owned();
        let (domain, service) = (d.domain.clone(), d.service.clone());
        self.hub.services.register(
            d,
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                let pid = pid.clone();
                Box::pin(async move {
                    let m = me.upgrade().ok_or_else(|| anyhow!("plugin manager gone"))?;
                    m.forward_call(&pid, call).await
                })
            }),
        );
        if let Some(p) = self.plugins.lock().get_mut(id) {
            if !mine {
                p.services.push((domain, service));
            }
        }
        Ok(())
    }

    async fn forward_call(&self, id: &str, call: ServiceCall) -> Result<Value> {
        let conn = self.plugins.lock().get(id).and_then(|p| p.conn.clone()).ok_or_else(|| anyhow!("plugin {id} is not running"))?;
        conn.request(
            "call_service",
            json!({ "domain": call.domain, "service": call.service, "entity_ids": call.entity_ids, "data": call.data, "context": call.context }),
            Duration::from_secs(30),
        )
        .await
    }

    async fn handle_plugin_msg(self: &Arc<Self>, id: &str, conn: &Arc<Conn>, subs: &Arc<Mutex<HashMap<i64, JoinHandle<()>>>>, msg: Value) {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let rid = msg.get("id").cloned();
        let result = self.dispatch(id, conn, subs, &method, params).await;
        let Some(rid) = rid else {
            if let Err(e) = result {
                self.log(id, "warn", format!("{method}: {e:#}"));
            }
            return;
        };
        let line = match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": rid, "result": v }),
            Err(e) => {
                let code = if e.to_string().starts_with("unknown method") { -32601 } else { -32000 };
                json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": code, "message": format!("{e:#}") } })
            }
        };
        let _ = conn.tx.send(line.to_string());
    }

    async fn dispatch(self: &Arc<Self>, id: &str, conn: &Arc<Conn>, subs: &Arc<Mutex<HashMap<i64, JoinHandle<()>>>>, method: &str, p: Value) -> Result<Value> {
        let hub = &self.hub;
        let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
        let ctx = Context::new();
        match method {
            "log" => {
                self.log(id, &s("level").unwrap_or_else(|| "info".into()), s("message").unwrap_or_default());
                Ok(Value::Null)
            }
            "ping" => Ok(json!({})),
            "register_entity" => self.register_entity_v2(id, &p),
            "set_states" => self.set_states(id, &p),
            "oauth2_token" => self.oauth2_token(id, &p).await,
            "request_reauth" => self.request_reauth(id, &p),
            "set_state" => {
                let eid = s("entity_id").ok_or_else(|| anyhow!("entity_id required"))?;
                self.check_owned(id, "set_state", &eid)?;
                let attrs: Attributes = p.get("attributes").and_then(Value::as_object).cloned().unwrap_or_default();
                let merge = p.get("merge").and_then(Value::as_bool).unwrap_or(true);
                let st = if merge {
                    hub.update_state(&eid, s("state").as_deref(), attrs, ctx)
                } else {
                    hub.set_state(&eid, &s("state").unwrap_or_else(|| "unknown".into()), attrs, ctx)
                };
                Ok(serde_json::to_value(st)?)
            }
            "remove_entity" => {
                let eid = s("entity_id").ok_or_else(|| anyhow!("entity_id required"))?;
                self.check_owned(id, "remove_entity", &eid)?;
                hub.states.remove(&eid, ctx);
                hub.services.remove_owner(&eid);
                hub.registry.remove_entity(&eid);
                if let Some(pl) = self.plugins.lock().get_mut(id) {
                    pl.entities.retain(|e| e != &eid);
                }
                Ok(json!({}))
            }
            "fire_event" => {
                let et = s("event_type").ok_or_else(|| anyhow!("event_type required"))?;
                self.scope(id, |pl| pl.manifest.may_fire(&et))??;
                hub.bus.fire(Event::new(et, p.get("data").cloned().unwrap_or(json!({})), ctx));
                Ok(json!({}))
            }
            "call_service" => {
                let (domain, service) = match (s("domain"), s("service")) {
                    (Some(d), Some(sv)) if !sv.contains('.') => (d, sv),
                    (_, Some(full)) if full.contains('.') => full.split_once('.').map(|(a, b)| (a.to_owned(), b.to_owned())).unwrap_or_default(),
                    _ => bail!("domain and service required"),
                };
                // Its own services need no declaration; everything else does (#47).
                let access = hub.services.access(&domain, &service);
                self.scope(id, |pl| {
                    if pl.services.iter().any(|(d, sv)| *d == domain && *sv == service) {
                        Ok(())
                    } else {
                        pl.manifest.may_call(&domain, &service, access)
                    }
                })??;
                let target: Target = p.get("target").map(|t| serde_json::from_value(t.clone())).transpose()?.unwrap_or_default();
                let mut data = p.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
                if let Some(e) = p.get("entity_id") {
                    data.insert("entity_id".into(), e.clone());
                }
                let r = hub.call_service(&domain, &service, target, data, ctx).await?;
                Ok(serde_json::to_value(r)?)
            }
            "get_state" => {
                let eid = s("entity_id").unwrap_or_default();
                if !self.may_read(id, &eid) {
                    bail!("get_state {eid}: not readable — add \"{}\" to read_states in plugin.toml", eid.split('.').next().unwrap_or_default());
                }
                Ok(serde_json::to_value(hub.states.get(&eid))?)
            }
            "get_states" => {
                // Shared states (no copies); only the readable ones are serialized.
                let domain = s("domain");
                let all: Vec<_> = hub
                    .states
                    .snapshot()
                    .into_iter()
                    .filter(|st| domain.as_deref().is_none_or(|d| st.domain() == d) && self.may_read(id, &st.entity_id))
                    .collect();
                Ok(serde_json::to_value(all.iter().map(|st| &**st).collect::<Vec<_>>())?)
            }
            "subscribe_events" => {
                let et = s("event_type");
                self.scope(id, |pl| pl.manifest.may_subscribe(et.as_deref()))??;
                let sub_id = conn.next_id.fetch_add(1, Ordering::Relaxed);
                let mut rx = hub.bus.subscribe();
                let c = conn.clone();
                let (me, pid) = (self.me.clone(), id.to_owned());
                let h = tokio::spawn(async move {
                    while let Some(ev) = recv(&mut rx).await {
                        if et.as_deref().is_none_or(|t| t == ev.event_type) {
                            // State changes only of entities it may read (`read_states`).
                            if ev.event_type == crate::core::EVENT_STATE_CHANGED {
                                let eid = ev.data.get("entity_id").and_then(Value::as_str).unwrap_or_default();
                                if !me.upgrade().is_some_and(|m| m.may_read(&pid, eid)) {
                                    continue;
                                }
                            }
                            c.notify("event", json!({ "subscription": sub_id, "event": &*ev }));
                        }
                    }
                });
                subs.lock().insert(sub_id, h);
                Ok(json!({ "subscription": sub_id }))
            }
            "unsubscribe_events" => {
                if let Some(h) = p.get("subscription").and_then(Value::as_i64).and_then(|i| subs.lock().remove(&i)) {
                    h.abort();
                }
                Ok(json!({}))
            }
            "register_service" => {
                let d: ServiceDesc = serde_json::from_value(p).context("invalid service description")?;
                self.register_plugin_service(id, d)?;
                Ok(json!({}))
            }
            "store_get" => Ok(hub.storage.get::<Value>(&format!("plugin_store/{id}/{}", s("key").unwrap_or_default()))?.unwrap_or(Value::Null)),
            "store_set" => {
                let key = format!("plugin_store/{id}/{}", s("key").unwrap_or_default());
                match p.get("value") {
                    None | Some(Value::Null) => {
                        hub.storage.delete(&key)?;
                    }
                    Some(v) => hub.storage.set(&key, v)?,
                }
                Ok(json!({}))
            }
            other => Err(anyhow!("unknown method '{other}'")),
        }
    }
}

impl PluginManager {
    /// Run `f` on the plugin (its manifest = its declared scope).
    fn scope<T>(&self, id: &str, f: impl FnOnce(&Plugin) -> T) -> Result<T> {
        self.plugins.lock().get(id).map(f).ok_or_else(|| anyhow!("plugin {id} not found"))
    }

    /// Entity registered by this plugin (`register_entity`).
    fn owns(&self, id: &str, entity_id: &str) -> bool {
        self.plugins.lock().get(id).is_some_and(|p| p.entities.iter().any(|e| e == entity_id))
    }

    fn check_owned(&self, id: &str, method: &str, entity_id: &str) -> Result<()> {
        if !self.owns(id, entity_id) {
            bail!("{method} {entity_id}: not registered by plugin {id} (plugins write only their own entities; call register_entity first)");
        }
        Ok(())
    }

    /// Own entities, or a domain listed in `read_states`.
    fn may_read(&self, id: &str, entity_id: &str) -> bool {
        let domain = entity_id.split_once('.').map_or("", |x| x.0);
        self.plugins.lock().get(id).is_some_and(|p| p.manifest.may_read_domain(domain) || p.entities.iter().any(|e| e == entity_id))
    }
}

struct PluginOwner {
    mgr: Weak<PluginManager>,
    id: String,
}

#[async_trait]
impl EntityOwner for PluginOwner {
    fn owner_name(&self) -> String {
        format!("plugin:{}", self.id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let m = self.mgr.upgrade().ok_or_else(|| anyhow!("plugin manager gone"))?;
        m.forward_call(&self.id, call).await
    }
}

/// Fill in JSON-schema `default`s for missing options.
pub fn apply_defaults(schema: Option<&Value>, mut opts: Map<String, Value>) -> Map<String, Value> {
    if let Some(props) = schema.and_then(|s| s.get("properties")).and_then(Value::as_object) {
        for (k, p) in props {
            if let Some(d) = p.get("default") {
                opts.entry(k.clone()).or_insert_with(|| d.clone());
            }
        }
    }
    opts
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        if name == "target" || name == "node_modules" || name == ".git" {
            continue;
        }
        let ty = e.file_type()?;
        if ty.is_dir() {
            copy_dir(&e.path(), &dst.join(&name))?;
        } else if ty.is_file() {
            std::fs::copy(e.path(), dst.join(&name))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    /// End-to-end: run the example Python plugin SDK hello-world style plugin.
    #[tokio::test]
    async fn python_plugin_roundtrip() {
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (s, d) = Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let pdir = d.path().join("plugins/echo");
        std::fs::create_dir_all(&pdir).unwrap();
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/python/alfred_plugin.py");
        std::fs::copy(sdk, pdir.join("alfred_plugin.py")).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            "id = \"echo\"\nname = \"Echo\"\ncommand = [\"python3\", \"main.py\"]\n[config_schema.properties.greeting]\ntype = \"string\"\ndefault = \"hi\"\n",
        )
        .unwrap();
        std::fs::write(
            pdir.join("main.py"),
            r#"
from alfred_plugin import Plugin
p = Plugin()
state = {}
@p.on_init
async def init(config):
    state['light'] = await p.entity(domain="switch", unique_id="s1", name="Echo Switch", state="off")
    state['greeting'] = config.get('greeting')
@p.service("switch", "turn_on")
async def on(call):
    await state['light'].set("on")
@p.service("echo", "say", register=True)
async def say(call):
    return {"said": state['greeting'] + " " + call.data.get("name", "")}
p.run()
"#,
        )
        .unwrap();
        let mgr = PluginManager::new(hub.clone());
        mgr.start().await;
        let mut ok = false;
        for _ in 0..100 {
            if hub.states.get("switch.echo_switch").is_some() && hub.services.has("echo", "say") {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(ok, "plugin did not register: {:?}", mgr.logs("echo"));
        hub.call_service("switch", "turn_on", Target::entities(["switch.echo_switch"]), Map::new(), Context::new()).await.unwrap();
        assert!(hub.states.is_state("switch.echo_switch", "on"));
        let mut data = Map::new();
        data.insert("name".into(), json!("Bob"));
        let r = hub.call_service("echo", "say", Target::default(), data, Context::new()).await.unwrap();
        assert_eq!(r.response, json!({"said": "hi Bob"}));
        mgr.stop("echo").await.unwrap();
        assert!(hub.states.is_state("switch.echo_switch", STATE_UNAVAILABLE));
    }
}

/// Allowed git transports for cloning `source`: `https:ssh`, plus `http` only when the
/// source itself is plain http to this machine. Other `http://` sources are refused.
pub fn git_protocols(source: &str) -> Result<&'static str> {
    if source.starts_with("http://") {
        let local = url::Url::parse(source)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .is_some_and(|h| matches!(h.as_str(), "localhost" | "127.0.0.1" | "[::1]"));
        if !local {
            bail!("plain http:// plugin sources are not allowed (use https://)");
        }
        return Ok("https:ssh:http");
    }
    Ok("https:ssh")
}

#[cfg(test)]
mod source_tests {
    #[test]
    fn git_sources_require_https() {
        assert!(super::git_protocols("http://example.com/p.git").is_err());
        assert_eq!(super::git_protocols("http://127.0.0.1:9/p.git").unwrap(), "https:ssh:http");
        assert_eq!(super::git_protocols("https://github.com/x/y").unwrap(), "https:ssh");
        assert!(!super::git_protocols("git@github.com:x/y.git").unwrap().contains("http:"));
    }
}

#[cfg(all(test, unix))]
mod contain_tests {
    /// Plugins and cloudflared start without the hub's environment (API keys, tokens).
    #[tokio::test]
    async fn helpers_do_not_inherit_the_hubs_environment() {
        // Cargo sets this for test runs: a stand-in for a secret in the hub's environment.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let home = tempfile::tempdir().unwrap();
        let mut c = tokio::process::Command::new("/usr/bin/env");
        super::contain_child(&mut c, home.path());
        let out = String::from_utf8(c.output().await.unwrap().stdout).unwrap();
        assert!(!out.contains("CARGO_MANIFEST_DIR"), "{out}");
        assert!(out.contains(&format!("HOME={}", home.path().display())), "{out}");
        assert!(out.lines().any(|l| l.starts_with("PATH=")), "{out}");
    }
}
