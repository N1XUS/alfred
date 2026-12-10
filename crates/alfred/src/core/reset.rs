//! Selective factory reset (docs/reset.md): every kind of data the hub keeps is one
//! [`Category`]; the owner ticks what to erase and keeps the rest.
//!
//! Like a restore, a reset is staged: `POST /api/reset` checks everything, makes a
//! backup first when asked, writes a [`Plan`] to `<config dir>/.reset-pending.json`
//! and restarts. On the next start [`apply_pending`] runs before the database is
//! opened by anything else:
//!
//! 1. The kept data is copied into a fresh database (`.reset-new.redb`) in one write
//!    transaction, with the reset's access-log entry as its first new entry. Any
//!    failure here leaves `alfred.redb` untouched (the repair "The reset didn't
//!    finish" explains it).
//! 2. The old database is kept as `alfred.redb.pre-reset` (a hard link, so no extra
//!    space) and the new one atomically renamed over `alfred.redb`.
//! 3. Erased folders (plugins, media, TLS, backups…) are moved to `.pre-reset-files/`.
//!
//! The pre-reset copies are deleted 24 hours after the reset, once the hub has started
//! (see [`spawn_cleanup`]). "Erase everything" (every box ticked, no account kept)
//! keeps no copy at all: the old database and folders are deleted right away.
//!
//! Never touched: `alfred.toml` (ports, logging), `update/` (staged updates) and the
//! start-up watchdog files.

use super::Hub;
use super::storage::Storage;
use anyhow::{bail, ensure, Context as _, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

/// Staged plan, applied on the next start.
pub const PENDING: &str = ".reset-pending.json";
/// Outcome of the last applied plan (repairs, cleanup).
pub const RESULT: &str = ".reset-result.json";
/// The database as it was before the last reset (kept 24 h).
pub const PRE_RESET_DB: &str = "alfred.redb.pre-reset";
/// Erased folders, kept 24 h.
pub const PRE_RESET_FILES: &str = ".pre-reset-files";
const NEW_DB: &str = ".reset-new.redb";
const DB: &str = "alfred.redb";
/// How long the pre-reset copies are kept.
pub const KEEP_COPY_HOURS: i64 = 24;
/// A failed reset's repair goes away after this many days.
const FAILURE_DAYS: i64 = 7;
const PLAN_VERSION: u32 = 1;

/// One box of the reset checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Accounts,
    Sessions,
    Ai,
    Integrations,
    Devices,
    Rooms,
    Automations,
    Dashboards,
    History,
    Energy,
    Learning,
    Chats,
    Notifications,
    AccessLog,
    Voice,
    Plugins,
    Media,
    Backups,
    Network,
    Settings,
}

use Category as C;

impl Category {
    pub const ALL: [Category; 20] = [
        C::Accounts,
        C::Sessions,
        C::Ai,
        C::Integrations,
        C::Devices,
        C::Rooms,
        C::Automations,
        C::Dashboards,
        C::History,
        C::Energy,
        C::Learning,
        C::Chats,
        C::Notifications,
        C::AccessLog,
        C::Voice,
        C::Plugins,
        C::Media,
        C::Backups,
        C::Network,
        C::Settings,
    ];

    pub fn id(self) -> &'static str {
        match self {
            C::Accounts => "accounts",
            C::Sessions => "sessions",
            C::Ai => "ai",
            C::Integrations => "integrations",
            C::Devices => "devices",
            C::Rooms => "rooms",
            C::Automations => "automations",
            C::Dashboards => "dashboards",
            C::History => "history",
            C::Energy => "energy",
            C::Learning => "learning",
            C::Chats => "chats",
            C::Notifications => "notifications",
            C::AccessLog => "access_log",
            C::Voice => "voice",
            C::Plugins => "plugins",
            C::Media => "media",
            C::Backups => "backups",
            C::Network => "network",
            C::Settings => "settings",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            C::Accounts => "Accounts",
            C::Sessions => "Sign-ins and access tokens",
            C::Ai => "AI provider and key",
            C::Integrations => "Integrations and their passwords",
            C::Devices => "Devices and entities",
            C::Rooms => "Rooms, floors and house plan",
            C::Automations => "Automations, scripts, scenes and schedules",
            C::Dashboards => "Dashboards",
            C::History => "History and statistics",
            C::Energy => "Energy and cost data",
            C::Learning => "Heating, smart planning and learned habits",
            C::Chats => "Assistant chats",
            C::Notifications => "Notifications and daily briefs",
            C::AccessLog => "Access log",
            C::Voice => "Voice assistants",
            C::Plugins => "Plugins",
            C::Media => "Media files and speech cache",
            C::Backups => "Backups",
            C::Network => "Remote access and HTTPS",
            C::Settings => "General settings",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            C::Accounts => "People who can sign in, with their passwords and two-factor setup. Pick whose accounts to keep.",
            C::Sessions => "Signed-in browsers and phones, long-lived tokens, assistant (MCP) connections and guest links. Your current sign-in stays when you keep your account.",
            C::Ai => "The AI provider, model and API key the assistant uses.",
            C::Integrations => "Connected services and hubs (Hue, Zigbee, weather, calendars…) with the passwords, keys and sign-ins stored for them, and ignored discoveries.",
            C::Devices => "The device and entity list with your names, icons, aliases and hidden / disabled choices, and the last known states.",
            C::Rooms => "Rooms, floors, labels, the house plan and the setup interview.",
            C::Automations => "Automations, scripts, scenes, blueprints and climate schedules.",
            C::Dashboards => "Your dashboards and their cards.",
            C::History => "State history, the logbook, long-term statistics and automation run traces.",
            C::Energy => "Energy settings, savings reports, smart-move log and charging sessions.",
            C::Learning => "Heating setup, schedules and the learned thermal model, learned routines and suggestions, Wi-Fi sensing calibration, smart charging and mowing plans.",
            C::Chats => "Conversations with the assistant and its undo list.",
            C::Notifications => "Notifications in the inbox and past daily briefs.",
            C::AccessLog => "Who signed in and what sensitive actions ran; the assistant's action log; system log files.",
            C::Voice => "Voice pipelines, the preferred pipeline and generated sentence files.",
            C::Plugins => "Installed plugins, their settings and data.",
            C::Media => "Files in the media folder (camera snapshots, recordings, your own files) and cached speech.",
            C::Backups => "Backup archives on the hub and the backup schedule, encryption password and NAS / WebDAV settings.",
            C::Network => "Remote access pairing (phones must pair again), trusted networks and the local HTTPS certificate (devices must trust it again).",
            C::Settings => "Hub name, location, time zone, units, currency, language, security settings and ignored repairs.",
        }
    }
}

/// Where each settings key belongs (first match wins). `None`: hub internals,
/// erased only by "Erase everything".
const PREFIXES: &[(&str, Option<Category>)] = &[
    ("auth/users/", Some(C::Accounts)),
    ("auth/tokens/", Some(C::Sessions)),
    ("auth/guest_links/", Some(C::Sessions)),
    ("oauth/clients/", Some(C::Sessions)),
    ("auth/trusted_networks", Some(C::Network)),
    ("auth/security", Some(C::Settings)),
    ("auth/schema", None),
    ("access/audit/", Some(C::AccessLog)),
    ("ai/audit/", Some(C::AccessLog)),
    ("ai/config", Some(C::Ai)),
    ("ai/api_key", Some(C::Ai)),
    ("ai/conv/", Some(C::Chats)),
    ("ai/undo", Some(C::Chats)),
    ("config_entries/", Some(C::Integrations)),
    ("application_credentials/", Some(C::Integrations)),
    ("oauth2/", Some(C::Integrations)),
    ("discovery/", Some(C::Integrations)),
    ("voice/wyoming_info/", Some(C::Integrations)),
    ("registry/entities", Some(C::Devices)),
    ("registry/devices", Some(C::Devices)),
    ("core/states", Some(C::Devices)),
    ("registry/areas", Some(C::Rooms)),
    ("registry/floors", Some(C::Rooms)),
    ("registry/labels", Some(C::Rooms)),
    ("house/", Some(C::Rooms)),
    ("onboarding/", Some(C::Rooms)),
    ("automations/", Some(C::Automations)),
    ("scripts/", Some(C::Automations)),
    ("scenes/", Some(C::Automations)),
    ("blueprints/", Some(C::Automations)),
    ("climate_schedule/", Some(C::Automations)),
    ("automation_runs/", Some(C::History)),
    ("dashboards/", Some(C::Dashboards)),
    ("energy/", Some(C::Energy)),
    ("savings/", Some(C::Energy)),
    ("moves/", Some(C::Energy)),
    ("smart_charge/sessions", Some(C::Energy)),
    ("heating/", Some(C::Learning)),
    ("learning/", Some(C::Learning)),
    ("wifi_sensing/baselines", Some(C::Learning)),
    ("smart_charge/", Some(C::Learning)),
    ("smart_mow/", Some(C::Learning)),
    ("core/notifications", Some(C::Notifications)),
    ("brief/", Some(C::Notifications)),
    ("voice/", Some(C::Voice)),
    ("plugin_entries/", Some(C::Plugins)),
    ("plugin_entries_legacy/", Some(C::Plugins)),
    ("plugin_options/", Some(C::Plugins)),
    ("plugin_disabled/", Some(C::Plugins)),
    ("plugin_store/", Some(C::Plugins)),
    ("plugins/", Some(C::Plugins)),
    ("backups/", Some(C::Backups)),
    ("remote/", Some(C::Network)),
    ("core/config", Some(C::Settings)),
    ("repairs/", Some(C::Settings)),
    ("core/initialized", None),
    ("core/alive", None),
];

/// The category of a settings key. Keys of no known area are per-integration data
/// (`<domain>/<entry id>/…`: caches, helper state, pairing), so they follow
/// integrations.
pub fn category_of(key: &str) -> Option<Category> {
    PREFIXES.iter().find(|(p, _)| key.starts_with(p)).map_or(Some(C::Integrations), |(_, c)| *c)
}

/// Folders (and files) of the config dir and their category.
pub const FILES: &[(&str, Category)] = &[
    ("tls", C::Network),
    (".backups", C::Backups),
    ("plugins", C::Plugins),
    ("plugin_data", C::Plugins),
    ("media", C::Media),
    ("tts_cache", C::Media),
    ("voice", C::Voice),
    ("blueprints", C::Automations),
    ("logs", C::AccessLog),
];

/// Who asked for the reset (for its access-log entry).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Actor {
    pub id: String,
    pub name: String,
}

/// A staged reset (`.reset-pending.json`). Holds no secrets: ids only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub version: u32,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub by: Option<Actor>,
    #[serde(default)]
    pub ip: Option<String>,
    /// Categories to erase; everything else is kept.
    pub erase: BTreeSet<Category>,
    /// Accounts kept although `accounts` is erased (must include the owner when not empty).
    #[serde(default)]
    pub keep_users: Vec<String>,
    /// Token ids kept although `sessions` is erased (the owner's current sign-in).
    #[serde(default)]
    pub keep_tokens: Vec<String>,
    /// The backup made just before (archive name).
    #[serde(default)]
    pub backup: Option<String>,
    /// Database step finished (a start that stopped half-way only redoes the files).
    #[serde(default)]
    pub db_done: bool,
}

impl Plan {
    pub fn new(erase: BTreeSet<Category>) -> Self {
        Plan { version: PLAN_VERSION, created_at: Utc::now(), by: None, ip: None, erase, keep_users: vec![], keep_tokens: vec![], backup: None, db_done: false }
    }

    pub fn erases(&self, c: Category) -> bool {
        self.erase.contains(&c)
    }

    /// Every box ticked and no account kept: back to a brand-new hub, no copy kept.
    pub fn everything(&self) -> bool {
        Category::ALL.iter().all(|c| self.erase.contains(c)) && self.keep_users.is_empty()
    }

    /// Keep `alfred.redb.pre-reset` / `.pre-reset-files` for a day.
    pub fn keep_copy(&self) -> bool {
        !self.everything()
    }

    /// No account survives: the hub starts in first-time setup.
    pub fn onboarding(&self) -> bool {
        self.erases(C::Accounts) && self.keep_users.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(self.version == PLAN_VERSION, "unknown reset plan version {}", self.version);
        ensure!(!self.erase.is_empty(), "nothing to erase");
        ensure!(self.keep_users.is_empty() || self.erases(C::Accounts), "keep_users needs accounts to be erased");
        Ok(())
    }

    /// One line for the access log: what was erased (ids, never values).
    pub fn summary(&self) -> String {
        if self.everything() {
            return "erased everything".into();
        }
        let parts: Vec<String> = self
            .erase
            .iter()
            .map(|c| if *c == C::Accounts && !self.keep_users.is_empty() { format!("accounts (kept {})", self.keep_users.len()) } else { c.id().to_owned() })
            .collect();
        format!("erased {}", parts.join(", "))
    }
}

fn write_json_atomic(path: &Path, v: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    super::storage::restrict(&tmp, 0o600);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Stage `plan` for the next start (replaces an older result).
pub fn stage(config_dir: &Path, plan: &Plan) -> Result<()> {
    plan.validate()?;
    let _ = std::fs::remove_file(config_dir.join(RESULT));
    write_json_atomic(&config_dir.join(PENDING), plan)
}

pub fn is_staged(config_dir: &Path) -> bool {
    config_dir.join(PENDING).exists()
}

/// What the last applied plan did (`.reset-result.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    pub at: DateTime<Utc>,
    #[serde(default)]
    pub erased: Vec<Category>,
    #[serde(default)]
    pub error: Option<String>,
    /// Folders that could not be removed (the database part succeeded).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// `alfred.redb.pre-reset` / `.pre-reset-files` kept until this time.
    #[serde(default)]
    pub copy_until: Option<DateTime<Utc>>,
}

pub fn last_outcome(config_dir: &Path) -> Option<Outcome> {
    std::fs::read(config_dir.join(RESULT)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// Apply a staged plan (call at start, before the database is opened). Returns what
/// happened, or `None` when nothing was staged. Never leaves a half-written database:
/// on failure `alfred.redb` is as it was and the outcome says why.
pub fn apply_pending(config_dir: &Path) -> Option<Outcome> {
    let path = config_dir.join(PENDING);
    if !path.exists() {
        return None;
    }
    let res = std::fs::read(&path)
        .context("reading the reset plan")
        .and_then(|b| serde_json::from_slice::<Plan>(&b).context("the reset plan is not valid"))
        .and_then(|p| {
            p.validate()?;
            Ok(p)
        })
        .and_then(|mut p| apply(config_dir, &mut p).map(|w| (p, w)));
    let now = Utc::now();
    let outcome = match res {
        Ok((p, warnings)) => {
            tracing::warn!("reset applied: {}", p.summary());
            Outcome { ok: true, at: now, erased: p.erase.iter().copied().collect(), error: None, warnings, copy_until: p.keep_copy().then(|| now + Duration::hours(KEEP_COPY_HOURS)) }
        }
        Err(e) => {
            tracing::error!("reset failed, starting with the current data: {e:#}");
            let _ = std::fs::remove_file(config_dir.join(NEW_DB));
            Outcome { ok: false, at: now, erased: vec![], error: Some(format!("{e:#}")), warnings: vec![], copy_until: None }
        }
    };
    if let Err(e) = write_json_atomic(&config_dir.join(RESULT), &outcome) {
        tracing::warn!("writing the reset result: {e:#}");
    }
    let _ = std::fs::remove_file(&path);
    Some(outcome)
}

/// The reset proper. Returns warnings (folders that could not be removed).
fn apply(dir: &Path, plan: &mut Plan) -> Result<Vec<String>> {
    let db = dir.join(DB);
    if !plan.db_done {
        if db.exists() {
            let new = dir.join(NEW_DB);
            let _ = std::fs::remove_file(&new);
            let built = (|| -> Result<()> {
                let old = Storage::open(&db).context("opening the database")?;
                let dest = Storage::open(&new).context("creating the new database")?;
                erase_db(&old, &dest, plan)?;
                record(&dest, plan);
                dest.sync()?;
                Ok(())
            })();
            if let Err(e) = built {
                let _ = std::fs::remove_file(&new);
                return Err(e);
            }
            let pre = dir.join(PRE_RESET_DB);
            let _ = std::fs::remove_file(&pre);
            if plan.keep_copy() {
                // Same inode, no extra space; the rename below swaps alfred.redb atomically.
                if std::fs::hard_link(&db, &pre).is_err() {
                    std::fs::copy(&db, &pre).context("keeping the pre-reset copy")?;
                }
                super::storage::restrict(&pre, 0o600);
            }
            std::fs::rename(&new, &db).context("replacing the database")?;
        }
        plan.db_done = true;
        let _ = write_json_atomic(&dir.join(PENDING), &*plan);
    }
    let mut warnings = vec![];
    let keep = dir.join(PRE_RESET_FILES);
    if plan.keep_copy() {
        let _ = std::fs::remove_dir_all(&keep);
    }
    for (name, cat) in FILES {
        if !plan.erases(*cat) {
            continue;
        }
        let p = dir.join(name);
        if std::fs::symlink_metadata(&p).is_err() {
            continue;
        }
        if let Err(e) = remove_item(&p, plan.keep_copy().then_some(keep.as_path())) {
            tracing::warn!("reset: {name}: {e:#}");
            warnings.push(format!("{name}: {e}"));
        }
    }
    if plan.everything() {
        // Older copies hold the data being erased too.
        for name in [PRE_RESET_DB, "alfred.redb.pre-restore", PRE_RESET_FILES] {
            let p = dir.join(name);
            let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            if let Err(e) = r.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
                warnings.push(format!("{name}: {e}"));
            }
        }
    }
    Ok(warnings)
}

/// Move `p` into `keep` (when given) or delete it. Symlinks are moved / removed, never
/// followed. A folder that cannot be moved (a mount point) is emptied instead.
fn remove_item(p: &Path, keep: Option<&Path>) -> Result<()> {
    let name = p.file_name().context("no file name")?;
    if let Some(k) = keep {
        std::fs::create_dir_all(k)?;
        super::storage::restrict(k, 0o700);
        if std::fs::rename(p, k.join(name)).is_ok() {
            return Ok(());
        }
    }
    let meta = std::fs::symlink_metadata(p)?;
    if meta.is_dir() {
        if std::fs::remove_dir_all(p).is_err() {
            for e in std::fs::read_dir(p)? {
                let e = e?;
                if e.file_type()?.is_dir() {
                    std::fs::remove_dir_all(e.path())?;
                } else {
                    std::fs::remove_file(e.path())?;
                }
            }
        }
    } else {
        std::fs::remove_file(p)?;
    }
    Ok(())
}

/// Copy what the plan keeps from `old` into `dest`.
fn erase_db(old: &Storage, dest: &Storage, plan: &Plan) -> Result<()> {
    let everything = plan.everything();
    let users: Vec<String> = old.keys("auth/users/")?.into_iter().map(|k| k["auth/users/".len()..].to_owned()).collect();
    let kept_users: HashSet<String> = if plan.erases(C::Accounts) { plan.keep_users.iter().filter(|u| users.contains(u)).cloned().collect() } else { users.into_iter().collect() };
    let keep_tokens: HashSet<&str> = plan.keep_tokens.iter().map(String::as_str).collect();
    let strip_areas = plan.erases(C::Rooms) && !plan.erases(C::Devices);
    let user_of = |v: &[u8]| serde_json::from_slice::<Value>(v).ok().and_then(|j| j.get("user_id").and_then(Value::as_str).map(str::to_owned));
    old.copy_filtered_into(dest, !plan.erases(C::History), |k, v| {
        if everything {
            return None;
        }
        let Some(cat) = category_of(k) else { return Some(v.to_vec()) };
        let erased = plan.erases(cat);
        match cat {
            C::Accounts => kept_users.contains(&k["auth/users/".len()..]).then(|| v.to_vec()),
            // A token outlives its sessions box only when its account stays; erased: just the listed ones.
            C::Sessions if k.starts_with("auth/tokens/") => {
                let j: Value = serde_json::from_slice(v).ok()?;
                let owner_kept = j.get("user_id").and_then(Value::as_str).is_some_and(|u| kept_users.contains(u));
                let listed = j.get("id").and_then(Value::as_str).is_some_and(|id| keep_tokens.contains(id));
                (owner_kept && (!erased || listed)).then(|| v.to_vec())
            }
            _ if erased => None,
            // Chats of erased accounts go with the account.
            C::Chats if k.starts_with("ai/conv/") => user_of(v).is_none_or(|u| kept_users.contains(&u)).then(|| v.to_vec()),
            C::Devices if strip_areas && (k == "registry/entities" || k == "registry/devices") => Some(strip_area_ids(v)),
            _ => Some(v.to_vec()),
        }
    })?;
    Ok(())
}

/// Registry map with every `area_id` cleared (rooms erased, devices kept).
fn strip_area_ids(v: &[u8]) -> Vec<u8> {
    let Ok(mut j) = serde_json::from_slice::<Value>(v) else { return v.to_vec() };
    if let Some(m) = j.as_object_mut() {
        for e in m.values_mut() {
            if let Some(o) = e.as_object_mut() {
                if o.contains_key("area_id") {
                    o.insert("area_id".into(), Value::Null);
                }
            }
        }
    }
    serde_json::to_vec(&j).unwrap_or_else(|_| v.to_vec())
}

/// The reset's own access-log entry: written after the erase, so it is the first
/// entry of a new log when the log was erased. Lists categories, never values.
fn record(dest: &Storage, plan: &Plan) {
    use crate::auth::audit::{kind, AccessEntry, AccessLog, Outcome as O};
    let log = AccessLog::new(dest.clone());
    let mut e = AccessEntry::new(kind::RESET, O::Ok).from(false, plan.ip.as_deref()).surface("rest").action(plan.summary());
    if let Some(a) = &plan.by {
        e = e.who(Some(&a.id), Some(&a.name));
    }
    e = e.reason(match &plan.backup {
        Some(b) => format!("backup {b} made first"),
        None => "no backup made first".into(),
    });
    log.record(e);
    log.flush();
}

// ------------------------------------------------------------------ cleanup

/// Delete the pre-reset copies once they are [`KEEP_COPY_HOURS`] old (checked while
/// the hub runs, so a hub that never started properly keeps them), and forget an old
/// failure.
pub fn cleanup(config_dir: &Path, now: DateTime<Utc>) -> bool {
    let Some(o) = last_outcome(config_dir) else { return false };
    if !o.ok {
        if now - o.at > Duration::days(FAILURE_DAYS) {
            let _ = std::fs::remove_file(config_dir.join(RESULT));
            return true;
        }
        return false;
    }
    let due = o.copy_until.unwrap_or(o.at);
    if now < due {
        return false;
    }
    let _ = std::fs::remove_file(config_dir.join(PRE_RESET_DB));
    let _ = std::fs::remove_dir_all(config_dir.join(PRE_RESET_FILES));
    let _ = std::fs::remove_file(config_dir.join(RESULT));
    tracing::info!("reset: removed the copy of the data from before the reset");
    true
}

/// Background: [`cleanup`] hourly.
pub fn spawn_cleanup(hub: Arc<Hub>) {
    let mut shutdown = hub.shutdown_signal();
    tokio::spawn(async move {
        loop {
            let d = hub.config_dir.clone();
            let _ = tokio::task::spawn_blocking(move || cleanup(&d, Utc::now())).await;
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {}
                _ = shutdown.changed() => break,
            }
        }
    });
}

// ------------------------------------------------------------------ plan view

/// A conflict between a kept and an erased box ("12 automations use devices you're
/// erasing"). `erase` = `*`: any erased box. Warnings never block a reset.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Dependency {
    pub id: &'static str,
    pub keep: &'static str,
    pub erase: &'static str,
    pub count: usize,
    pub message: String,
}

/// The dependencies that apply to a selection.
pub fn warnings_for<'a>(deps: &'a [Dependency], erase: &BTreeSet<Category>) -> Vec<&'a Dependency> {
    let erased = |id: &str| Category::parse(id).is_some_and(|c| erase.contains(&c));
    deps.iter().filter(|d| !erased(d.keep) && (if d.erase == "*" { !erase.is_empty() } else { erased(d.erase) })).collect()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Every string in a JSON value.
fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

fn refers(v: &Value, ids: &HashSet<String>) -> bool {
    let mut s = vec![];
    strings(v, &mut s);
    s.iter().any(|x| ids.contains(*x))
}

/// Files and bytes under `p` (symlinks not followed).
fn dir_size(p: &Path) -> (u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(p) else { return (0, 0) };
    if !meta.is_dir() {
        return (1, meta.len());
    }
    let mut stack = vec![p.to_path_buf()];
    let (mut files, mut bytes) = (0, 0);
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if e.file_type().is_ok_and(|t| t.is_symlink()) {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path());
            } else {
                files += 1;
                bytes += m.len();
            }
        }
        if files > 200_000 {
            break;
        }
    }
    (files, bytes)
}

/// A user as the reset checklist shows it.
#[derive(Debug, Clone, Serialize)]
pub struct PlanUser {
    pub id: String,
    pub name: String,
    pub username: String,
    pub role: String,
    pub is_you: bool,
}

/// `GET /api/reset/plan`: every box with what it holds (count, summary, bytes), the
/// accounts, and the dependencies between boxes.
pub fn plan_view(hub: &Hub, users: &[PlanUser], me: &str) -> Result<Value> {
    let st = &hub.storage;
    let kv = st.kv_sizes()?;
    let mut bytes: BTreeMap<Category, u64> = BTreeMap::new();
    let mut keys: BTreeMap<Category, usize> = BTreeMap::new();
    let mut kv_total = 0u64;
    let prefix_count = |p: &str| kv.iter().filter(|(k, _)| k.starts_with(p)).count();
    for (k, n) in &kv {
        kv_total += *n as u64;
        if let Some(c) = category_of(k) {
            *bytes.entry(c).or_default() += *n as u64;
            *keys.entry(c).or_default() += 1;
        }
    }
    let (hist, logb, stats) = st.bulk_counts()?;
    *bytes.entry(C::History).or_default() += st.size_bytes().saturating_sub(kv_total);
    let mut files: BTreeMap<Category, u64> = BTreeMap::new();
    for (name, cat) in FILES {
        let (f, b) = dir_size(&hub.config_dir.join(name));
        *files.entry(*cat).or_default() += f;
        *bytes.entry(*cat).or_default() += b;
    }

    let get = |k: &str| st.get::<Value>(k).ok().flatten();
    let map_len = |k: &str| get(k).and_then(|v| v.as_object().map(|o| o.len()).or_else(|| v.as_array().map(Vec::len))).unwrap_or(0);
    let entities: BTreeMap<String, Value> = get("registry/entities").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let devices: BTreeMap<String, Value> = get("registry/devices").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let areas = map_len("registry/areas");
    let entries: Vec<Value> = st.scan::<Value>("config_entries/")?.into_iter().map(|(_, v)| v).collect();
    let automations = prefix_count("automations/");
    let scripts = prefix_count("scripts/");
    let scenes = prefix_count("scenes/");
    let blueprints = prefix_count("blueprints/");
    let schedules = prefix_count("climate_schedule/");
    let dashboards: Vec<Value> = st.scan::<Value>("dashboards/")?.into_iter().map(|(_, v)| v).collect();
    let pipelines: Vec<Value> = st.scan::<Value>("voice/pipelines/")?.into_iter().map(|(_, v)| v).collect();
    let chats = prefix_count("ai/conv/");
    let tokens = prefix_count("auth/tokens/");
    let links = prefix_count("auth/guest_links/");
    let clients = prefix_count("oauth/clients/");
    let audit = prefix_count("access/audit/");
    let notifications = map_len("core/notifications");
    let plugin_entries = prefix_count("plugin_entries/");
    let ai: Option<Value> = get("ai/config");
    let ai_provider = ai.as_ref().and_then(|v| v["provider"].as_str()).filter(|p| !p.is_empty() && *p != "none").map(str::to_owned);
    let backups = super::backups::list(hub).len();
    let remote = get("remote/config").is_some_and(|v| v.get("enabled").and_then(Value::as_bool).unwrap_or(false) || v.get("registration_token").is_some_and(|t| !t.is_null()));
    let tls = hub.config_dir.join("tls").exists();
    let learning_keys = keys.get(&C::Learning).copied().unwrap_or(0);
    let energy_cfg = get("energy/config").is_some();
    let name = hub.core_config().location_name;

    let summary = |c: Category| -> (usize, String) {
        let k = keys.get(&c).copied().unwrap_or(0);
        let f = files.get(&c).copied().unwrap_or(0) as usize;
        match c {
            C::Accounts => (users.len(), plural(users.len(), "person", "people")),
            C::Sessions => {
                let mut parts = vec![plural(tokens, "sign-in or token", "sign-ins and tokens")];
                if links > 0 {
                    parts.push(plural(links, "guest link", "guest links"));
                }
                if clients > 0 {
                    parts.push(plural(clients, "assistant app", "assistant apps"));
                }
                (tokens + links + clients, parts.join(", "))
            }
            C::Ai => (usize::from(ai_provider.is_some()), ai_provider.clone().map_or("Not set up".into(), |p| format!("Set up ({p})"))),
            C::Integrations => (entries.len(), plural(entries.len(), "integration", "integrations")),
            C::Devices => (devices.len() + entities.len(), format!("{}, {}", plural(devices.len(), "device", "devices"), plural(entities.len(), "entity", "entities"))),
            C::Rooms => (areas, format!("{}{}", plural(areas, "room", "rooms"), if get("house/plan").is_some() { ", house plan" } else { "" })),
            C::Automations => {
                let mut parts = vec![plural(automations, "automation", "automations"), plural(scripts, "script", "scripts"), plural(scenes, "scene", "scenes")];
                if blueprints > 0 {
                    parts.push(plural(blueprints, "blueprint", "blueprints"));
                }
                if schedules > 0 {
                    parts.push(plural(schedules, "schedule", "schedules"));
                }
                (automations + scripts + scenes + blueprints + schedules, parts.join(", "))
            }
            C::Dashboards => (dashboards.len(), plural(dashboards.len(), "dashboard", "dashboards")),
            C::History => {
                let n = (hist + logb + stats) as usize;
                (n, format!("{} history points, {} logbook entries, {} statistics rows", hist, logb, stats))
            }
            C::Energy => (k, if k == 0 { "Nothing saved".into() } else if energy_cfg { "Energy settings and reports".into() } else { "Reports and logs".into() }),
            C::Learning => (k, if k == 0 { "Nothing learned yet".into() } else { plural(k, "saved model or plan", "saved models and plans") }),
            C::Chats => (chats, plural(chats, "conversation", "conversations")),
            C::Notifications => (notifications, plural(notifications, "notification", "notifications")),
            C::AccessLog => (audit, plural(audit, "entry", "entries")),
            C::Voice => (pipelines.len(), plural(pipelines.len(), "pipeline", "pipelines")),
            C::Plugins => {
                let installed = std::fs::read_dir(hub.config_dir.join("plugins")).map(|r| r.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0);
                (installed + plugin_entries, format!("{}, {}", plural(installed, "installed plugin", "installed plugins"), plural(plugin_entries, "plugin setup", "plugin setups")))
            }
            C::Media => (f, plural(f, "file", "files")),
            C::Backups => (backups, plural(backups, "backup", "backups")),
            C::Network => (usize::from(remote) + usize::from(tls), match (remote, tls) {
                (true, true) => "Remote access paired, HTTPS certificate".into(),
                (true, false) => "Remote access paired".into(),
                (false, true) => "HTTPS certificate".into(),
                (false, false) => "Not set up".into(),
            }),
            C::Settings => (1, format!("\"{name}\"")),
        }
    };

    // Dependencies between boxes.
    let mut dev_ids: HashSet<String> = entities.keys().cloned().collect();
    dev_ids.extend(devices.keys().cloned());
    let area_ids: HashSet<String> = get("registry/areas").and_then(|v| v.as_object().map(|o| o.keys().cloned().collect())).unwrap_or_default();
    let configs: Vec<Value> = ["automations/", "scripts/", "scenes/"].iter().flat_map(|p| st.scan::<Value>(p).unwrap_or_default().into_iter().map(|(_, v)| v)).collect();
    let auto_dev = configs.iter().filter(|v| refers(v, &dev_ids)).count();
    let auto_area = configs.iter().filter(|v| refers(v, &area_ids)).count();
    let dash_dev = dashboards.iter().filter(|v| refers(v, &dev_ids)).count();
    let entry_domains: HashSet<String> = entries.iter().filter_map(|e| e["domain"].as_str().map(str::to_owned)).collect();
    let dev_from_int = devices.values().filter(|d| d["platform"].as_str().is_some_and(|p| entry_domains.contains(p))).count();
    let in_rooms = devices.values().chain(entities.values()).filter(|d| d["area_id"].as_str().is_some_and(|a| !a.is_empty())).count();
    let voice_int = pipelines.iter().filter(|p| p["stt_engines"].as_array().is_some_and(|a| !a.is_empty()) || p["tts_engine"].as_str().is_some_and(|t| !t.is_empty())).count();
    let voice_ai = pipelines.iter().filter(|p| p["conversation_engine"].as_str() == Some(crate::voice::AGENT_ASSISTANT)).count();
    let not_mine = |p: &str| st.scan::<Value>(p).unwrap_or_default().into_iter().filter(|(_, v)| v["user_id"].as_str().is_some_and(|u| u != me)).count();
    let (others_tokens, others_chats) = (not_mine("auth/tokens/"), not_mine("ai/conv/"));

    let mut deps = vec![];
    let mut dep = |id: &'static str, keep: Category, erase: &'static str, count: usize, message: String| {
        if count > 0 {
            deps.push(Dependency { id, keep: keep.id(), erase, count, message });
        }
    };
    dep("automations_devices", C::Automations, "devices", auto_dev, format!("{} {} devices you're erasing; they'll show as unavailable until those devices are added again.", plural(auto_dev, "automation, script or scene", "automations, scripts and scenes"), if auto_dev == 1 { "uses" } else { "use" }));
    dep("automations_rooms", C::Automations, "rooms", auto_area, format!("{} rooms you're erasing; those steps will do nothing.", plural(auto_area, "automation, script or scene refers to", "automations, scripts and scenes refer to")));
    dep("dashboards_devices", C::Dashboards, "devices", dash_dev, format!("{} devices you're erasing; those cards will show as unavailable.", plural(dash_dev, "dashboard shows", "dashboards show")));
    dep("devices_integrations", C::Devices, "integrations", dev_from_int, format!("{} from integrations you're erasing; they'll stay listed as unavailable until you remove them or set the integrations up again.", plural(dev_from_int, "device comes", "devices come")));
    dep("integrations_devices", C::Integrations, "devices", entries.len(), format!("Your {} will add {} devices again after the restart, with default names and no rooms.", plural(entries.len(), "integration", "integrations"), if entries.len() == 1 { "its" } else { "their" }));
    dep("devices_rooms", C::Devices, "rooms", in_rooms, format!("{} will lose {} room.", plural(in_rooms, "device or entity", "devices and entities"), if in_rooms == 1 { "its" } else { "their" }));
    dep("energy_history", C::Energy, "history", usize::from(energy_cfg) * stats as usize, "Energy and cost charts are built from statistics; past numbers will be gone.".into());
    dep("voice_integrations", C::Voice, "integrations", voice_int, format!("{} speech services set up as integrations; set them up again or pick others.", plural(voice_int, "voice pipeline uses", "voice pipelines use")));
    dep("voice_ai", C::Voice, "ai", voice_ai, format!("{} the AI assistant; they'll fall back to built-in commands until an AI provider is set up again.", plural(voice_ai, "voice pipeline talks to", "voice pipelines talk to")));
    dep("learning_devices", C::Learning, "devices", if dev_ids.is_empty() { 0 } else { learning_keys }, "Heating plans and learned habits refer to devices you're erasing; they'll relearn once the devices are back.".into());
    dep("sessions_accounts", C::Sessions, "accounts", others_tokens, "Sign-ins and tokens of erased accounts are removed with the account.".into());
    dep("chats_accounts", C::Chats, "accounts", others_chats, "Chats of erased accounts are removed with the account.".into());
    dep("backups_any", C::Backups, "*", backups, format!("{} still {} the data you're erasing; restoring one brings it back.", plural(backups, "kept backup", "kept backups"), if backups == 1 { "holds" } else { "hold" }));

    let categories: Vec<Value> = Category::ALL
        .iter()
        .map(|c| {
            let (count, text) = summary(*c);
            json!({ "id": c.id(), "label": c.label(), "description": c.description(), "count": count, "summary": text, "bytes": bytes.get(c).copied().unwrap_or(0) })
        })
        .collect();
    Ok(json!({
        "hub_name": name,
        "categories": categories,
        "users": users,
        "dependencies": deps,
        "staged": is_staged(&hub.config_dir),
        "last": last_outcome(&hub.config_dir),
    }))
}

/// Check a requested reset against the hub before staging it. `owner` = the user asking.
pub fn check_request(erase: &BTreeSet<Category>, keep_users: &[String], all_users: &[String], owner: &str, backup_first: bool) -> Result<()> {
    ensure!(!erase.is_empty(), "tick at least one thing to erase");
    if backup_first && erase.contains(&C::Backups) {
        bail!("a backup made now would be erased with the other backups: untick Backups or don't make one");
    }
    if !erase.contains(&C::Accounts) {
        return Ok(());
    }
    for u in keep_users {
        ensure!(all_users.contains(u), "no account with id {u}");
    }
    if !keep_users.is_empty() && !keep_users.iter().any(|u| u == owner) {
        bail!("to keep other people's accounts, keep yours too (a hub always has an owner)");
    }
    Ok(())
}

/// Parse category ids (unknown ids are an error).
pub fn parse_categories(ids: &[String]) -> Result<BTreeSet<Category>> {
    ids.iter().map(|s| Category::parse(s).ok_or_else(|| anyhow::anyhow!("unknown category '{s}'"))).collect()
}

#[cfg(test)]
mod tests;
