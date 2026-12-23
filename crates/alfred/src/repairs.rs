//! Repairs: things about the hub that need the user's attention, each with a
//! plain-language explanation and, where possible, a one-tap fix. Computed on
//! demand from live state (nothing to keep in sync); the user can ignore an
//! issue until it changes.

use crate::auth::Auth;
use crate::automation::Engine;
use crate::core::backups;
use crate::core::Hub;
use crate::i18n::Msg;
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
    /// Message keys of `title` / `description` + params (namespace `hub`, docs/i18n.md).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub i18n: Option<Value>,
}

impl Issue {
    fn new(id: impl Into<String>, severity: Severity, title: impl Into<String>, description: impl Into<String>) -> Self {
        Self { id: id.into(), severity, title: title.into(), description: description.into(), entities: vec![], fix: None, i18n: None }
    }
    /// An issue whose texts come from the hub catalog (English fields + keys for the UI).
    fn msg(id: impl Into<String>, severity: Severity, title: Msg, description: Msg) -> Self {
        let mut i = Self::new(id, severity, title.en(), description.en());
        i.i18n = Some(crate::i18n::fields(&[("title", &title), ("description", &description)]));
        i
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

/// A fix button: `{kind, label, i18n: {label: key}, …extra}`.
fn fix_btn(kind: &str, label: Msg, extra: Value) -> Value {
    let mut v = json!({ "kind": kind, "label": label.en(), "i18n": crate::i18n::fields(&[("label", &label)]) });
    if let (Some(o), Value::Object(x)) = (v.as_object_mut(), extra) {
        o.extend(x);
    }
    v
}

fn link(href: &str, label: &'static str) -> Value {
    fix_btn("link", Msg::new(label), json!({ "href": href }))
}

fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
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
                let desc = Msg::new("repairs.reauth.description")
                    .p("rejected", if st.error.is_some() { "yes" } else { "no" })
                    .p("error", st.error.clone().unwrap_or_default());
                out.push(
                    Issue::msg(format!("integration:{}", e.entry_id), Severity::Error, Msg::new("repairs.reauth.title").p("title", title.clone()), desc)
                        .fix(link(&format!("#/integrations?reauth={}", e.entry_id), "repairs.fix.reconnect")),
                );
            }
            "failed" => {
                let mut desc = Msg::new("repairs.failed.description")
                    .p("error", st.error.clone().unwrap_or_default())
                    .p("retry", if retry.is_some() { "yes" } else { "no" });
                if let Some((n, s)) = retry {
                    desc = desc.p("unit", if s < 90 { "s" } else { "min" }).p("wait", if s < 90 { s } else { s / 60 }).p("attempt", n + 1);
                }
                out.push(
                    Issue::msg(format!("integration:{}", e.entry_id), Severity::Error, Msg::new("repairs.failed.title").p("title", title.clone()), desc)
                        .fix(fix_btn("retry", Msg::new("repairs.fix.retry"), json!({ "entry_id": e.entry_id }))),
                );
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
        let name = device.as_deref().and_then(|d| hub.registry.device(d)).map(|d| d.name).unwrap_or_else(|| {
            hub.states
                .get(&entities[0])
                .and_then(|s| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| entities[0].clone())
        });
        let desc = Msg::new("repairs.offline.description").p("since", iso(since)).p("count", entities.len());
        let mut i = Issue::msg(format!("offline:{key}"), Severity::Warning, Msg::new("repairs.offline.title").p("name", name), desc);
        i.fix = Some(match &device {
            Some(d) => fix_btn("device", Msg::new("repairs.fix.open_device"), json!({ "device_id": d })),
            None => fix_btn("entity", Msg::new("repairs.fix.open"), json!({ "entity_id": entities[0] })),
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
        let name = device
            .as_deref()
            .and_then(|d| hub.registry.device(d))
            .map(|d| d.name)
            .or_else(|| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| s.entity_id.clone());
        let level: Value = if level.is_nan() { "low".into() } else { json!(level.round() as i64) };
        let mut i = Issue::msg(
            format!("battery:{}", s.entity_id),
            Severity::Warning,
            Msg::new("repairs.battery.title").p("name", name).p("level", level),
            Msg::new("repairs.battery.description"),
        );
        i.entities = vec![s.entity_id.clone()];
        i.fix = Some(match device {
            Some(d) => fix_btn("device", Msg::new("repairs.fix.open_device"), json!({ "device_id": d })),
            None => fix_btn("entity", Msg::new("repairs.fix.open"), json!({ "entity_id": s.entity_id })),
        });
        out.push(i);
    }
}

fn backup_issues(hub: &Hub, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    let c = backups::config(hub);
    let st = backups::status(hub);
    let fix = link("#/settings/system/backups", "repairs.fix.backup_settings");
    let failed = st.last_error.is_some() && st.last_attempt.is_some_and(|a| st.last_ok.is_none_or(|ok| a > ok));
    if failed {
        out.push(
            Issue::msg(
                "backup:failed",
                Severity::Error,
                Msg::new("repairs.backup_failed.title"),
                Msg::new("repairs.backup_failed.description").p("error", st.last_error.clone().unwrap_or_default()),
            )
            .fix(fix.clone()),
        );
        return;
    }
    if !st.warnings.is_empty() {
        out.push(
            Issue::msg(
                "backup:copy",
                Severity::Warning,
                Msg::new("repairs.backup_copy.title"),
                Msg::new("repairs.backup_copy.description").p("warnings", st.warnings.join("; ")),
            )
            .fix(fix.clone()),
        );
    }
    let max_age = match (c.enabled, &c.every) {
        (true, backups::Every::Daily) => Duration::days(2),
        (true, backups::Every::Weekly) => Duration::days(8),
        (false, _) => Duration::days(30),
    };
    match st.last_ok {
        None if !c.enabled => out.push(
            Issue::msg("backup:none", Severity::Info, Msg::new("repairs.backup_none.title"), Msg::new("repairs.backup_none.description")).fix(fix.clone()),
        ),
        Some(t) if now - t > max_age && c.enabled => out.push(
            Issue::msg(
                "backup:stale",
                Severity::Warning,
                Msg::new("repairs.backup_overdue.title"),
                Msg::new("repairs.backup_overdue.description").p("at", iso(t)),
            )
            .fix(fix.clone()),
        ),
        Some(t) if now - t > max_age => out.push(
            Issue::msg("backup:stale", Severity::Info, Msg::new("repairs.backup_old.title"), Msg::new("repairs.backup_old.description").p("at", iso(t)))
                .fix(fix.clone()),
        ),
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
        out.push(
            Issue::msg(
                "system:safe_mode",
                Severity::Error,
                Msg::new("repairs.safe_mode.title"),
                Msg::new("system.safe_mode.repair").p("forced", if sm.forced { "yes" } else { "no" }).p("n", sm.failed_starts),
            )
            .fix(link("#/settings/system", "repairs.fix.open")),
        );
    }
    if let Some(o) = crate::core::reset::last_outcome(&hub.config_dir) {
        if !o.ok {
            out.push(
                Issue::msg(
                    "system:reset",
                    Severity::Error,
                    Msg::new("repairs.reset_failed.title"),
                    Msg::new("repairs.reset_failed.description").p("reason", o.error.unwrap_or_default()),
                )
                .fix(link("#/settings/system/reset", "repairs.fix.try_again")),
            );
        } else if !o.warnings.is_empty() {
            out.push(Issue::msg(
                "system:reset",
                Severity::Warning,
                Msg::new("repairs.reset_leftovers.title"),
                Msg::new("repairs.reset_leftovers.description").p("files", o.warnings.join("; ")),
            ));
        } else if let Some(until) = o.copy_until {
            out.push(Issue::msg(
                "system:reset",
                Severity::Info,
                Msg::new("repairs.reset_copy.title"),
                Msg::new("repairs.reset_copy.description").p("until", until.to_rfc3339()).p("file", crate::core::reset::PRE_RESET_DB),
            ));
        }
    }
    if hub.core_config().location_unset() {
        out.push(
            Issue::msg("system:location", Severity::Warning, Msg::new("repairs.location.title"), Msg::new("repairs.location.description"))
                .fix(link("#/settings/general", "repairs.fix.set_location")),
        );
    }
    if let Some(error) = crate::discovery::mdns::unavailable() {
        out.push(Issue::msg("discovery:mdns", Severity::Warning, Msg::new("repairs.mdns.title"), Msg::new("repairs.mdns.description").p("error", error)));
    }
    if now.year() < 2025 {
        out.push(Issue::msg(
            "system:clock",
            Severity::Error,
            Msg::new("repairs.clock.title"),
            Msg::new("repairs.clock.description").p("now", now.format("%Y-%m-%d %H:%M").to_string()),
        ));
    }
    if let Some((free, total)) = disk_space(&hub.config_dir) {
        let gb = |b: u64| (b as f64 / 1e8).round() / 10.0;
        let pct = free as f64 * 100.0 / total.max(1) as f64;
        let desc = Msg::new("repairs.disk.description").p("free", gb(free)).p("total", gb(total)).p("pct", pct.round());
        if free < 200_000_000 || pct < 3.0 {
            out.push(
                Issue::msg("system:disk", Severity::Error, Msg::new("repairs.disk_full.title"), desc)
                    .fix(link("#/settings/system/backups", "repairs.fix.backups")),
            );
        } else if free < 1_000_000_000 || pct < 10.0 {
            out.push(
                Issue::msg("system:disk", Severity::Warning, Msg::new("repairs.disk_filling.title"), desc)
                    .fix(link("#/settings/system/backups", "repairs.fix.backups")),
            );
        }
    }
}

/// A newer signed release (found by the daily feed check).
fn update_issues(out: &mut Vec<Issue>) {
    if let Some(a) = crate::update::available() {
        out.push(
            Issue::msg(
                format!("system:update:{}", a.version),
                Severity::Info,
                Msg::new("repairs.update.title").p("version", a.version.clone()),
                Msg::new("repairs.update.description").p("current", crate::update::VERSION),
            )
            .fix(link("#/settings/system/update", "repairs.fix.update")),
        );
    }
}

/// Device firmware updates on offer (one grouped issue; nothing installs by itself).
fn firmware_issues(hub: &Hub, out: &mut Vec<Issue>) {
    let offered: Vec<Value> = crate::core::firmware::list(hub, &|_| true).into_iter().filter(|u| u["available"] == json!(true)).collect();
    if offered.is_empty() {
        return;
    }
    let names: Vec<String> = offered.iter().map(|u| u["device"].as_str().or(u["name"].as_str()).unwrap_or_default().to_owned()).collect();
    let mut i = Issue::msg(
        "firmware:updates",
        Severity::Info,
        Msg::new("repairs.firmware.title").p("count", offered.len()),
        Msg::new("repairs.firmware.description").p("count", offered.len()).p("names", names.join(", ")),
    )
    .fix(link("#/settings/system/firmware", "repairs.fix.firmware"));
    i.entities = offered.iter().filter_map(|u| u["entity_id"].as_str().map(str::to_owned)).collect();
    out.push(i);
}

fn automation_issues(engine: &Engine, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    for a in engine.list() {
        let Some(t) = engine.traces(&a.id).into_iter().next() else { continue };
        if t.outcome != "error" || now - t.started > Duration::hours(24) {
            continue;
        }
        let name = if a.alias.is_empty() { a.id.clone() } else { a.alias.clone() };
        let desc = Msg::new("repairs.automation.description")
            .p("at", iso(t.started))
            .p("has_error", if t.error.is_some() { "yes" } else { "no" })
            .p("error", t.error.unwrap_or_default());
        out.push(
            Issue::msg(format!("automation:{}", a.id), Severity::Warning, Msg::new("repairs.automation.title").p("name", name), desc)
                .fix(link(&format!("#/automations/edit/{}", a.id), "repairs.fix.open_automation")),
        );
    }
}

/// Login sources currently backed off after repeated failed sign-ins.
fn login_issues(auth: &Auth, out: &mut Vec<Issue>) {
    let blocked: Vec<_> = auth.blocked().into_iter().filter(|b| b.retry_in > 0).collect();
    // Two-factor code attempts are named by the message ("two-factor codes"); the rest by address.
    let mfa = blocked.iter().any(|b| b.key.starts_with("mfa|"));
    let mut ips: Vec<String> = blocked.iter().filter(|b| !b.key.starts_with("mfa|")).map(|b| b.key.split('|').next().unwrap_or_default().to_owned()).collect();
    ips.sort();
    ips.dedup();
    if ips.is_empty() && !mfa {
        return;
    }
    let mut sources = ips.clone();
    if mfa {
        sources.push("two-factor codes".into());
    }
    let desc = Msg::new("auth.logins.description")
        .p("ips", ips.join(", "))
        .p("has_ips", if ips.is_empty() { "no" } else { "yes" })
        .p("mfa", if mfa { "yes" } else { "no" });
    out.push(
        Issue::msg(format!("security:logins:{}", sources.join(",")), Severity::Warning, Msg::new("repairs.logins.title"), desc)
            .fix(link("#/settings/security", "repairs.fix.review")),
    );
}

/// Cloudflare Tunnel enabled but not connected for a while.
fn tunnel_issues(hub: &Hub, now: DateTime<Utc>, out: &mut Vec<Issue>) {
    let Some((status, err, since)) = crate::remote::cloudflare::down_for_long(hub, now) else { return };
    let desc = Msg::new("repairs.tunnel.description")
        .p("status", status.clone())
        .p("since", iso(since))
        .p("has_error", if err.is_some() { "yes" } else { "no" })
        .p("error", err.unwrap_or_default());
    let mut i = Issue::msg(format!("remote:cloudflare:{status}"), Severity::Warning, Msg::new("repairs.tunnel.title"), desc)
        .fix(link("#/settings/remote", "repairs.fix.remote_settings"));
    i.entities = vec![crate::remote::cloudflare::ENTITY.to_owned()];
    out.push(i);
}

/// Every current issue (most severe first), minus the ignored ones.
/// Voice commands are turned on but the speech engine gave up or its files are gone.
fn voice_issues(hub: &Hub, out: &mut Vec<Issue>) {
    if let Some(why) = crate::voice::Voice::existing(hub).and_then(|v| v.engine.problem()) {
        out.push(Issue::msg("voice:engine", Severity::Warning, Msg::new("repairs.voice.title"), why).fix(link("#/settings/voice", "repairs.fix.open")));
    }
}

/// Heating zones no room of the house plan shows (they heat, the house view stays still).
fn heating_plan_issues(hub: &Hub, cfg: &crate::integrations::heating::config::HouseConfig, out: &mut Vec<Issue>) {
    let Some(plan) = crate::house::load(hub) else { return };
    let zones = crate::integrations::heating::plan_match::off_plan(hub, cfg, &plan);
    if zones.is_empty() {
        return;
    }
    let names: Vec<&str> = zones.iter().map(|z| z.name.as_str()).collect();
    let mut i = Issue::msg(
        "heating:plan",
        Severity::Info,
        Msg::new("repairs.heating_plan.title").p("count", zones.len()),
        Msg::new("repairs.heating_plan.description").p("names", names.join(", ")).p("demo", if zones.iter().all(|z| z.demo) { "yes" } else { "no" }),
    )
    .fix(link("#/heating?match=1", "repairs.fix.match_rooms"));
    i.entities = zones.iter().map(|z| crate::integrations::heating::runtime::zone_entity(&z.id)).collect();
    out.push(i);
}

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
    tunnel_issues(hub, now, &mut v);
    update_issues(&mut v);
    voice_issues(hub, &mut v);
    firmware_issues(hub, &mut v);
    if let Some(rt) = crate::integrations::heating::runtime().filter(|rt| std::ptr::eq(Arc::as_ptr(&rt.hub), hub)) {
        heating_plan_issues(hub, &rt.config(), &mut v);
    }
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
