//! Repairs: things about the hub that need the user's attention, each with a
//! plain-language explanation and, where possible, a one-tap fix. Computed on
//! demand from live state (nothing to keep in sync); the user can ignore an
//! issue until it changes.

use crate::auth::Auth;
use crate::automation::Engine;
use crate::core::backups;
use crate::core::Hub;
use crate::integrations::IntegrationManager;
use anyhow::{ensure, Result};
use chrono::{DateTime, Datelike, Duration, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const K_IGNORED: &str = "repairs/ignored";
/// An entity must be unavailable this long before it is reported (restarts, short Wi-Fi drops).
const OFFLINE_AFTER_MIN: i64 = 15;
const BATTERY_LOW: f64 = 15.0;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub id: String,
    pub severity: Severity,
    pub title: String,
    pub description: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<String>,
    /// `{kind:"retry", entry_id}` (POST /api/repairs/{id}/fix), `{kind:"link", href, label}`,
    /// `{kind:"device", device_id}`, `{kind:"entity", entity_id}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Value>,
}

impl Issue {
    fn new(id: impl Into<String>, severity: Severity, title: impl Into<String>, description: impl Into<String>) -> Self {
        Self { id: id.into(), severity, title: title.into(), description: description.into(), entities: vec![], fix: None }
    }
    fn fix(mut self, v: Value) -> Self {
        self.fix = Some(v);
        self
    }
    /// Changes when the issue meaningfully changes, so an ignored issue comes back.
    fn fingerprint(&self) -> String {
        format!("{}|{}", self.title, self.entities.join(","))
    }
}

pub struct Report {
    pub issues: Vec<Issue>,
    pub ignored: usize,
}

fn link(href: &str, label: &str) -> Value {
    json!({ "kind": "link", "href": href, "label": label })
}

fn ago(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let m = (now - t).num_minutes().max(0);
    match m {
        0..=1 => "just now".into(),
        2..=89 => format!("{m} minutes ago"),
        90..=2879 => format!("{} hours ago", (m + 30) / 60),
        _ => format!("{} days ago", (m + 720) / 1440),
    }
}

fn integrations_issues(im: &IntegrationManager, out: &mut Vec<Issue>) {
    // (status, integration name, automatic retry (attempt, seconds))
    type Row = (crate::integrations::EntryStatus, String, Option<(u32, u64)>);
    let mut rows: Vec<Row> = im
        .entries()
        .iter()
        .map(|e| (im.entry_status(e), im.get(&e.domain).map(|i| i.name().to_owned()).unwrap_or_else(|| e.domain.clone()), im.retry_info(&e.entry_id)))
        .collect();
    if let Some(pm) = im.plugins() {
        let names: HashMap<String, String> = pm.list().into_iter().map(|p| (p.domain, p.name)).collect();
        rows.extend(pm.all_entries().iter().map(|e| (pm.entry_status(e), names.get(&e.domain).cloned().unwrap_or_else(|| e.domain.clone()), None)));
    }
    for (st, name, retry) in rows {
        let e = &st.entry;
        let title = if e.title.is_empty() || e.title == name { name.clone() } else { format!("{} ({name})", e.title) };
        match st.state {
            // Reconnect opens the entry's reauth flow (same id, entities and devices kept).
            "reauth_required" => {
                let why = st.error.as_deref().map(|err| format!("The login was rejected: {err}.")).unwrap_or_else(|| "The sign-in expired or was revoked.".to_owned());
                out.push(Issue::new(format!("integration:{}", e.entry_id), Severity::Error, format!("{title} needs you to sign in again"), format!("{why} Reconnect to bring it back; its devices and automations stay as they are.")).fix(link(&format!("#/integrations?reauth={}", e.entry_id), "Reconnect")));
            }
            "failed" => {
                let err = st.error.clone().unwrap_or_default();
                let retry = retry.map(|(n, s)| format!(" Retrying automatically in {} (attempt {}).", if s < 90 { format!("{s} s") } else { format!("{} min", s / 60) }, n + 1)).unwrap_or_default();
                out.push(Issue::new(format!("integration:{}", e.entry_id), Severity::Error, format!("{title} can't connect"), format!("{err}.{retry}")).fix(json!({ "kind": "retry", "entry_id": e.entry_id, "label": "Try again now" })));
            }
            _ => {}
        }
    }
}

fn offline_issues(hub: &Hub, im: Option<&IntegrationManager>, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    // device id (or entity id when it has none) → (entities, offline since, device id)
    type Group = (Vec<String>, DateTime<Utc>, Option<String>);
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for s in hub.states.all() {
        if s.state != "unavailable" || now - s.last_changed < Duration::minutes(OFFLINE_AFTER_MIN) {
            continue;
        }
        let reg = hub.registry.entity(&s.entity_id);
        if reg.as_ref().is_some_and(|r| r.disabled) {
            continue;
        }
        // Entities of a failed integration are covered by its own issue.
        if let Some(im) = im {
            if im.entry_of_entity(&s.entity_id).is_none() && reg.as_ref().is_some_and(|r| im.get(&r.platform).is_some()) {
                continue;
            }
        }
        let device = reg.and_then(|r| r.device_id);
        let key = device.clone().unwrap_or_else(|| s.entity_id.clone());
        let g = groups.entry(key).or_insert_with(|| (vec![], s.last_changed, device));
        g.0.push(s.entity_id.clone());
        g.1 = g.1.min(s.last_changed);
    }
    for (key, (entities, since, device)) in groups {
        let name = device.as_deref().and_then(|d| hub.registry.device(d)).map(|d| d.name).unwrap_or_else(|| hub.states.get(&entities[0]).and_then(|s| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(|| entities[0].clone()));
        let what = if entities.len() == 1 { String::new() } else { format!(" ({} entities)", entities.len()) };
        let mut i = Issue::new(format!("offline:{key}"), Severity::Warning, format!("{name} is offline"), format!("Not responding since {}{what}. Check its power and network; automations using it may not work.", ago(since, now)));
        i.fix = Some(match &device {
            Some(d) => json!({ "kind": "device", "device_id": d, "label": "Open device" }),
            None => json!({ "kind": "entity", "entity_id": entities[0], "label": "Open" }),
        });
        i.entities = entities;
        out.push(i);
    }
}

fn battery_issues(hub: &Hub, out: &mut Vec<Issue>) {
    for s in hub.states.all() {
        let dc = s.attributes.get("device_class").and_then(Value::as_str);
        if dc != Some("battery") {
            continue;
        }
        let low = match s.entity_id.split('.').next() {
            Some("sensor") => s.state.parse::<f64>().ok().filter(|v| *v <= BATTERY_LOW),
            Some("binary_sensor") if s.state == "on" => Some(f64::NAN),
            _ => None,
        };
        let Some(level) = low else { continue };
        let device = hub.registry.entity(&s.entity_id).and_then(|r| r.device_id);
        let name = device.as_deref().and_then(|d| hub.registry.device(d)).map(|d| d.name).or_else(|| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(|| s.entity_id.clone());
        let pct = if level.is_nan() { "low".to_owned() } else { format!("at {level:.0} %") };
        let mut i = Issue::new(format!("battery:{}", s.entity_id), Severity::Warning, format!("{name}: battery {pct}"), "Replace or charge the battery soon; the device stops reporting when it runs out.");
        i.entities = vec![s.entity_id.clone()];
        i.fix = Some(match device {
            Some(d) => json!({ "kind": "device", "device_id": d, "label": "Open device" }),
            None => json!({ "kind": "entity", "entity_id": s.entity_id, "label": "Open" }),
        });
        out.push(i);
    }
}

fn backup_issues(hub: &Hub, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    let c = backups::config(hub);
    let st = backups::status(hub);
    let fix = link("#/settings/system", "Backup settings");
    let failed = st.last_error.is_some() && st.last_attempt.is_some_and(|a| st.last_ok.is_none_or(|ok| a > ok));
    if failed {
        out.push(Issue::new("backup:failed", Severity::Error, "The last backup failed", st.last_error.clone().unwrap_or_default()).fix(fix.clone()));
        return;
    }
    if !st.warnings.is_empty() {
        out.push(Issue::new("backup:copy", Severity::Warning, "The last backup was not copied off the hub", format!("{} If the hub's storage fails, this backup is lost with it.", st.warnings.join("; "))).fix(fix.clone()));
    }
    let max_age = match (c.enabled, &c.every) {
        (true, backups::Every::Daily) => Duration::days(2),
        (true, backups::Every::Weekly) => Duration::days(8),
        (false, _) => Duration::days(30),
    };
    match st.last_ok {
        None if !c.enabled => out.push(Issue::new("backup:none", Severity::Info, "No backups yet", "Turn on automatic backups so the hub can be restored after an SD card failure.").fix(fix.clone())),
        Some(t) if now - t > max_age && c.enabled => out.push(Issue::new("backup:stale", Severity::Warning, "Backups are overdue", format!("The last good backup was {}.", ago(t, now))).fix(fix.clone())),
        Some(t) if now - t > max_age => out.push(Issue::new("backup:stale", Severity::Info, "No recent backup", format!("The last backup was {} and automatic backups are off.", ago(t, now))).fix(fix.clone())),
        _ => {}
    }
}

/// (free bytes, total bytes) of the file system holding `path`.
#[cfg(unix)]
pub fn disk_space(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `s` a writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    Some((s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64))
}

#[cfg(not(unix))]
pub fn disk_space(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

fn system_issues(hub: &Hub, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    if let Some(sm) = crate::keepalive::safe_mode() {
        out.push(Issue::new("system:safe_mode", Severity::Error, "Alfred is in safe mode", format!("{} Devices, automations and plugins are off until then.", sm.reason)).fix(link("#/settings/system", "Open")));
    }
    if let Some(o) = crate::core::reset::last_outcome(&hub.config_dir) {
        if !o.ok {
            out.push(
                Issue::new("system:reset", Severity::Error, "The reset didn't finish", format!("Nothing was erased; your data is as it was. Reason: {}", o.error.unwrap_or_default()))
                    .fix(link("#/settings/system", "Try again")),
            );
        } else if !o.warnings.is_empty() {
            out.push(Issue::new("system:reset", Severity::Warning, "Some files were left after the reset", format!("The reset finished, but these could not be removed: {}.", o.warnings.join("; "))));
        } else if let Some(until) = o.copy_until {
            out.push(Issue::new(
                "system:reset",
                Severity::Info,
                "A copy of the data from before the reset is kept",
                format!("Alfred keeps it on the hub until {} ({}), then deletes it. To undo the reset before then, see the reset guide.", until.format("%Y-%m-%d %H:%M UTC"), crate::core::reset::PRE_RESET_DB),
            ));
        }
    }
    if now.year() < 2025 {
        out.push(Issue::new("system:clock", Severity::Error, "The clock is not set", format!("The hub thinks it is {}. Schedules, sun times and history are wrong until it syncs time (check the network / NTP).", now.format("%Y-%m-%d %H:%M"))));
    }
    if let Some((free, total)) = disk_space(&hub.config_dir) {
        let gb = |b: u64| format!("{:.1} GB", b as f64 / 1e9);
        let pct = free as f64 * 100.0 / total.max(1) as f64;
        let desc = format!("{} free of {} ({pct:.0} %). When it fills up the database stops saving; remove old backups or move them to a NAS.", gb(free), gb(total));
        if free < 200_000_000 || pct < 3.0 {
            out.push(Issue::new("system:disk", Severity::Error, "Storage is almost full", desc).fix(link("#/settings/system", "Backups")));
        } else if free < 1_000_000_000 || pct < 10.0 {
            out.push(Issue::new("system:disk", Severity::Warning, "Storage is getting full", desc).fix(link("#/settings/system", "Backups")));
        }
    }
}

/// A newer signed release (found by the daily feed check).
fn update_issues(out: &mut Vec<Issue>) {
    if let Some(a) = crate::update::available() {
        out.push(
            Issue::new(format!("system:update:{}", a.version), Severity::Info, format!("Alfred {} is available", a.version), format!("This hub runs {}. The update is signed and checked before it installs; a build that does not start is rolled back.", crate::update::VERSION))
                .fix(link("#/settings/system", "Update")),
        );
    }
}

fn automation_issues(engine: &Engine, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    for a in engine.list() {
        let Some(t) = engine.traces(&a.id).into_iter().next() else { continue };
        if t.outcome != "error" || now - t.started > Duration::hours(24) {
            continue;
        }
        let name = if a.alias.is_empty() { a.id.clone() } else { a.alias.clone() };
        out.push(Issue::new(format!("automation:{}", a.id), Severity::Warning, format!("Automation \"{name}\" failed"), format!("Last run {}: {}", ago(t.started, now), t.error.unwrap_or_else(|| "an action failed".into()))).fix(link(&format!("#/automations/edit/{}", a.id), "Open automation")));
    }
}

/// Login sources currently backed off after repeated failed sign-ins.
fn login_issues(auth: &Auth, out: &mut Vec<Issue>) {
    let mut sources: Vec<String> = auth.blocked().into_iter().filter(|b| b.retry_in > 0).map(|b| if b.key.starts_with("mfa|") { "two-factor codes".to_owned() } else { b.key.split('|').next().unwrap_or_default().to_owned() }).collect();
    sources.sort();
    sources.dedup();
    if sources.is_empty() {
        return;
    }
    let desc = format!(
        "Repeated failed sign-ins from {}. Alfred is slowing these attempts down. If it wasn't you, check that your passwords are strong and turn on two-factor sign-in. You can clear the block in Settings → Security.",
        sources.join(", ")
    );
    out.push(Issue::new(format!("security:logins:{}", sources.join(",")), Severity::Warning, "Failed sign-in attempts", desc).fix(link("#/settings/security", "Review")));
}

/// Every current issue (most severe first), minus the ignored ones.
pub fn collect(hub: &Hub, engine: Option<&Engine>, im: Option<&IntegrationManager>, auth: Option<&Auth>) -> Report {
    let now = Utc::now();
    let mut v = Vec::new();
    if let Some(a) = auth {
        login_issues(a, &mut v);
    }
    if let Some(im) = im {
        integrations_issues(im, &mut v);
    }
    offline_issues(hub, im, now, &mut v);
    battery_issues(hub, &mut v);
    backup_issues(hub, now, &mut v);
    system_issues(hub, now, &mut v);
    update_issues(&mut v);
    if let Some(e) = engine {
        automation_issues(e, now, &mut v);
    }
    let rank = |s: &Severity| match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    };
    v.sort_by(|a, b| rank(&a.severity).cmp(&rank(&b.severity)).then(a.title.cmp(&b.title)));
    // Ignored issues stay hidden while unchanged; forget ignores for resolved issues.
    let mut ignored: HashMap<String, String> = hub.storage.get(K_IGNORED).ok().flatten().unwrap_or_default();
    let before = ignored.len();
    ignored.retain(|id, fp| v.iter().any(|i| &i.id == id && &i.fingerprint() == fp));
    if ignored.len() != before {
        let _ = hub.storage.set(K_IGNORED, &ignored);
    }
    let n = ignored.len();
    v.retain(|i| !ignored.contains_key(&i.id));
    Report { issues: v, ignored: n }
}

pub fn ignore(hub: &Hub, engine: Option<&Engine>, im: Option<&IntegrationManager>, auth: Option<&Auth>, id: &str) -> Result<()> {
    let r = collect(hub, engine, im, auth);
    let Some(i) = r.issues.iter().find(|i| i.id == id) else { anyhow::bail!("issue not found") };
    ensure!(i.severity != Severity::Error || !(id.starts_with("system:clock") || id == "system:safe_mode"), "this issue cannot be ignored");
    let mut ignored: HashMap<String, String> = hub.storage.get(K_IGNORED)?.unwrap_or_default();
    ignored.insert(i.id.clone(), i.fingerprint());
    hub.storage.set(K_IGNORED, &ignored)?;
    Ok(())
}

pub fn unignore_all(hub: &Hub) -> Result<()> {
    hub.storage.delete(K_IGNORED)?;
    Ok(())
}

/// Run an issue's automatic fix (today: retry a failed integration). Returns whether it is resolved.
pub async fn fix(hub: &Hub, engine: Option<&Engine>, im: &Arc<IntegrationManager>, id: &str) -> Result<bool> {
    let r = collect(hub, engine, Some(im), None);
    let Some(i) = r.issues.into_iter().find(|i| i.id == id) else { anyhow::bail!("issue not found") };
    match i.fix.as_ref().and_then(|f| f.get("kind")).and_then(Value::as_str) {
        Some("retry") => {
            let entry = i.fix.as_ref().and_then(|f| f["entry_id"].as_str()).unwrap_or_default().to_owned();
            if im.entry(&entry).is_none() {
                if let Some(pm) = im.plugins() {
                    return Ok(pm.retry_entry(&entry).await);
                }
            }
            Ok(im.retry_entry(&entry).await)
        }
        _ => anyhow::bail!("this issue has no automatic fix"),
    }
}

/// Compact form for the AI / health summaries.
pub fn to_json(r: &Report) -> Value {
    json!({ "issues": r.issues, "ignored": r.ignored })
}

#[cfg(test)]
mod tests;
