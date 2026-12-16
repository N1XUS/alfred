//! Diagnostics bundles (Download diagnostics, docs/diagnostics.md): redacted
//! JSON documents for one config entry, one device or the whole hub, meant to
//! be attached to a bug report.
//!
//! Everything goes through [`redact`] before it leaves the hub: secret-named
//! fields ([`is_sensitive_key`]), fields the integration schema marks as
//! write-only secrets (`format: "password"`), any known secret value wherever
//! it appears, credentials inside URLs, and home coordinates (rounded to
//! 0.1°, ≈ 11 km). Log lines additionally go through [`redact_text`].

use crate::api::REDACTED;
use crate::automation::Engine;
use crate::core::Hub;
use crate::integrations::{ConfigEntry, IntegrationManager};
use anyhow::{anyhow, Result};
use chrono::{Duration, Utc};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Log lines kept per bundle.
const LOG_LINES: usize = 200;

// ---------------------------------------------------------------- redaction

/// Field-name words that mark a secret on top of [`crate::api::is_secret_key`]
/// (PINs, cookies, one-time codes, sessions, passes).
const SECRET_WORDS: &[&str] =
    &["pin", "pincode", "passcode", "pass", "cookie", "cookies", "totp", "otp", "mfa", "sessionid", "passphrase", "credential", "credentials", "bearer", "jwt"];

/// Names that look secret by substring but are not ("author" contains "auth").
const NOT_SECRET: &[&str] = &["author", "authors"];

/// Coordinate fields rounded to 0.1°.
const COORD_KEYS: &[&str] = &["latitude", "longitude", "lat", "lon", "lng"];

/// `camelCase`, `snake_case`, `kebab-case` → lower-case words.
fn words(key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in key.chars() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Whether a field name holds a secret: password / token / secret / key / PIN /
/// auth / cookie / credential / one-time code / webhook id (any casing).
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if NOT_SECRET.contains(&lower.as_str()) {
        return false;
    }
    if crate::api::is_secret_key(key) {
        return true;
    }
    let w = words(key);
    w.iter().any(|x| SECRET_WORDS.contains(&x.as_str()) || x.starts_with("auth") || x.starts_with("webhook"))
        || w.last().is_some_and(|x| x == "key")
        || w.windows(2).any(|p| p[0] == "session" && p[1] == "id")
}

/// Round a coordinate to 0.1° (≈ 11 km): enough to tell the climate zone or
/// time zone, not the house.
fn round_coord(v: &mut Value) {
    if let Some(f) = v.as_f64() {
        *v = json!((f * 10.0).round() / 10.0);
    }
}

/// Redact a diagnostics document in place (recursively). `schema` is the
/// integration's options schema (its `format: "password"` properties are
/// write-only secrets wherever those keys appear); `secrets` are known secret
/// values, masked inside any string.
pub fn redact(v: &mut Value, schema: Option<&Value>, secrets: &[String]) {
    let props = schema.and_then(|s| s.get("properties")).and_then(Value::as_object);
    match v {
        Value::Object(m) => {
            for (k, c) in m.iter_mut() {
                let schema_secret = props.and_then(|p| p.get(k)).and_then(|p| p.get("format")).and_then(Value::as_str) == Some("password");
                if (schema_secret || is_sensitive_key(k)) && !matches!(c, Value::Null | Value::Bool(_) | Value::Object(_)) {
                    *c = Value::String(REDACTED.into());
                } else if COORD_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
                    round_coord(c);
                } else {
                    redact(c, schema, secrets);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|c| redact(c, schema, secrets)),
        Value::String(_) => {
            // JSON / YAML text holding secret-named fields (options textareas).
            crate::api::redact_nested(v);
            if let Value::String(s) = v {
                for sec in secrets.iter().filter(|s| s.len() >= 4) {
                    if s.contains(sec.as_str()) {
                        *s = s.replace(sec.as_str(), REDACTED);
                    }
                }
                if s.contains("://") {
                    *s = crate::integrations::camera::http::redact_url(s);
                }
            }
        }
        _ => {}
    }
}

/// Free text (log lines, error messages): bearer tokens, `key=value` secrets
/// and long hex strings.
pub fn redact_text(s: &str) -> String {
    static RE: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r#"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]+|((?:password|passwd|secret|token|api_key|apikey|key|psk|code|pin|cookie)["']?\s*[=:]\s*["']?)[^\s"',}]+|\b[0-9a-f]{32,}\b"#).expect("regex")
    });
    let out = RE.replace_all(s, |c: &regex::Captures| match (c.get(1), c.get(2)) {
        (Some(p), _) => format!("{}{REDACTED}", p.as_str()),
        (_, Some(p)) => format!("{}{REDACTED}", p.as_str()),
        _ => REDACTED.to_owned(),
    });
    if out.contains("://") {
        crate::integrations::camera::http::redact_url(&out)
    } else {
        out.into_owned()
    }
}

/// Secret option values of an entry (to mask wherever they show up).
pub fn secret_values(options: &Map<String, Value>, schema: Option<&Value>) -> Vec<String> {
    options
        .iter()
        .filter(|(k, _)| crate::api::is_secret_option(k, schema) || is_sensitive_key(k))
        .filter_map(|(_, v)| v.as_str().filter(|s| s.len() >= 4).map(str::to_owned))
        .collect()
}

// ---------------------------------------------------------------- pieces

/// Recent hub log lines (oldest first) matching `keep`, messages redacted.
pub fn log_lines(keep: impl Fn(&crate::logbuf::Line) -> bool, limit: usize) -> Vec<Value> {
    let mut v: Vec<Value> = crate::logbuf::tail(2000)
        .into_iter()
        .filter(|l| keep(l))
        .take(limit)
        .map(|l| json!({ "time": l.time, "level": l.level, "target": l.target, "message": redact_text(&l.message) }))
        .collect();
    v.reverse();
    v
}

/// Log lines about one integration entry: its module, its domain, title or id.
fn entry_logs(e: &ConfigEntry) -> Vec<Value> {
    let module = format!("::{}", e.domain);
    let title = e.title.to_lowercase();
    log_lines(
        |l| {
            let m = l.message.to_lowercase();
            l.target.contains(&module) || m.contains(&e.domain) || m.contains(&e.entry_id) || (title.len() >= 3 && m.contains(&title))
        },
        LOG_LINES,
    )
}

/// Entry summary for device / hub bundles (no options).
fn entry_summary(st: &crate::integrations::EntryStatus, kind: &str) -> Value {
    json!({ "entry_id": st.entry.entry_id, "domain": st.entry.domain, "title": st.entry.title, "kind": kind, "enabled": st.entry.enabled, "state": st.state, "error": st.error.as_deref().map(redact_text) })
}

/// One entity: registry entry + current state + attributes.
fn entity_detail(hub: &Hub, id: &str) -> Value {
    let reg = hub.registry.entity(id);
    let mut st = hub.states.get(id);
    // A person's whereabouts are not needed in a bug report (bundles get shared).
    if let Some(s) = st.as_mut().filter(|_| hub.location_privacy.rule(id).is_some()) {
        crate::core::privacy::strip(&mut s.attributes);
    }
    json!({
        "entity_id": id,
        "platform": reg.as_ref().map(|r| r.platform.clone()),
        "unique_id": reg.as_ref().and_then(|r| r.unique_id.clone()),
        "device_id": reg.as_ref().and_then(|r| r.device_id.clone()),
        "disabled": reg.as_ref().is_some_and(|r| r.disabled),
        "hidden": reg.as_ref().is_some_and(|r| r.hidden),
        "state": st.as_ref().map(|s| s.state.clone()),
        "attributes": st.as_ref().map(|s| Value::Object(s.attributes.clone())),
        "last_changed": st.as_ref().map(|s| s.last_changed),
        "last_updated": st.as_ref().map(|s| s.last_updated),
    })
}

/// 24 h history of one entity in a few numbers: changes, distinct states,
/// unavailable count, numeric min / max / last.
fn history_summary(hub: &Hub, id: &str, hours: i64) -> Value {
    let now = Utc::now();
    let pts = hub.storage.history(id, now - Duration::hours(hours), now, 5000).unwrap_or_default();
    let mut distinct: Vec<&str> = pts.iter().map(|p| p.state.as_str()).collect();
    distinct.sort_unstable();
    distinct.dedup();
    let nums: Vec<f64> = pts.iter().filter_map(|p| p.state.parse::<f64>().ok()).filter(|f| f.is_finite()).collect();
    let mut v = json!({
        "changes": pts.len(),
        "unavailable": pts.iter().filter(|p| p.state == crate::core::STATE_UNAVAILABLE).count(),
        "first": pts.first().map(|p| p.last_changed),
        "last": pts.last().map(|p| p.last_changed),
    });
    if !nums.is_empty() {
        v["min"] = json!(nums.iter().copied().fold(f64::INFINITY, f64::min));
        v["max"] = json!(nums.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    } else {
        v["states"] = json!(distinct.iter().take(20).collect::<Vec<_>>());
    }
    v
}

/// Statuses of every config entry (built-in and plugin), with their kind.
fn all_entries(im: &IntegrationManager) -> Vec<(crate::integrations::EntryStatus, &'static str)> {
    let mut v: Vec<_> = im.entries().iter().map(|e| (im.entry_status(e), "builtin")).collect();
    if let Some(pm) = im.plugins() {
        v.extend(pm.all_entries().iter().map(|e| (pm.entry_status(e), "plugin")));
    }
    v
}

// ---------------------------------------------------------------- bundles

/// One config entry (built-in or plugin): the integration's own diagnostics
/// plus the entry's devices / entities and recent log lines about it.
pub async fn config_entry(im: &IntegrationManager, entry_id: &str) -> Result<Value> {
    if let Some(e) = im.entry(entry_id) {
        let schema = im.get(&e.domain).map(|i| i.config_schema());
        let mut out = im.diagnostics(entry_id).await?;
        out["kind"] = json!("config_entry");
        out["logs"] = json!(entry_logs(&e));
        let secrets = secret_values(&e.options, schema.as_ref());
        redact(&mut out, schema.as_ref(), &secrets);
        return Ok(out);
    }
    let pm = im.plugins().ok_or_else(|| anyhow!("entry not found"))?;
    let e = pm.entry(entry_id).ok_or_else(|| anyhow!("entry not found"))?;
    let pid = pm.plugin_for_domain(&e.domain).ok_or_else(|| anyhow!("plugin for {} is not installed", e.domain))?;
    let schema = pm.entry_schema(&e.domain);
    let mut out = pm.diagnostics(&pid, Some(entry_id)).await?;
    let ents = pm.entry_entities(entry_id);
    let shared = crate::integrations::diagnostics_bundle(im.hub(), Value::Null, Value::Null, &ents, Value::Null);
    out["kind"] = json!("config_entry");
    out["entry"] = json!(pm.entry_status(&e));
    out["devices"] = shared["devices"].clone();
    out["entities"] = shared["entities"].clone();
    out["hub_logs"] = json!(entry_logs(&e));
    let secrets = secret_values(&e.options, schema.as_ref());
    redact(&mut out, schema.as_ref(), &secrets);
    Ok(out)
}

/// The config entry a device belongs to: the entry that created one of its
/// entities (loaded entries, then `<entry_id>:` unique-id prefixes).
fn owning_entry(im: &IntegrationManager, entity_ids: &[String]) -> Option<(crate::integrations::EntryStatus, &'static str)> {
    let hub = im.hub();
    for e in im.entries() {
        if im.entry_entities(&e).iter().any(|id| entity_ids.contains(id)) {
            return Some((im.entry_status(&e), "builtin"));
        }
    }
    if let Some(pm) = im.plugins() {
        for e in pm.all_entries() {
            if pm.entry_entities(&e.entry_id).iter().any(|id| entity_ids.contains(id)) {
                return Some((pm.entry_status(&e), "plugin"));
            }
        }
    }
    for id in entity_ids {
        let Some(uid) = hub.registry.entity(id).and_then(|r| r.unique_id) else { continue };
        let Some((prefix, _)) = uid.split_once(':') else { continue };
        if let Some(e) = im.entry(prefix) {
            return Some((im.entry_status(&e), "builtin"));
        }
    }
    None
}

/// One device: registry entry, its entities with states / attributes and a
/// 24 h history summary, what uses it (the device page data) and its entry.
pub fn device(hub: &Hub, engine: &Engine, im: &IntegrationManager, device_id: &str) -> Option<Value> {
    let overview = crate::automation::related::device_overview(hub, engine, device_id, &|_| true, 24)?;
    let dev = hub.registry.device(device_id)?;
    let mut ids = hub.registry.entities_of_device(device_id);
    ids.sort();
    let entities: Vec<Value> = ids
        .iter()
        .map(|id| {
            let mut v = entity_detail(hub, id);
            v["history_24h"] = history_summary(hub, id, 24);
            v
        })
        .collect();
    let owner = owning_entry(im, &ids);
    let (schema, secrets) = match &owner {
        Some((st, "builtin")) => {
            let schema = im.get(&st.entry.domain).map(|i| i.config_schema());
            let secrets = secret_values(&st.entry.options, schema.as_ref());
            (schema, secrets)
        }
        Some((st, _)) => {
            let schema = im.plugins().and_then(|pm| pm.entry_schema(&st.entry.domain));
            let secrets = secret_values(&st.entry.options, schema.as_ref());
            (schema, secrets)
        }
        None => (None, vec![]),
    };
    let name = dev.name.to_lowercase();
    let logs = log_lines(
        |l| {
            let m = l.message.to_lowercase();
            m.contains(device_id) || (name.len() >= 3 && m.contains(&name)) || ids.iter().any(|id| m.contains(id.as_str()))
        },
        LOG_LINES,
    );
    let mut out = json!({
        "kind": "device",
        "generated_at": Utc::now(),
        "hub_version": hub.version,
        "device": dev,
        "area": overview["area"],
        "config_entry": owner.as_ref().map(|(st, kind)| entry_summary(st, kind)),
        "entities": entities,
        "used_by": { "automations": overview["automations"], "scripts": overview["scripts"], "scenes": overview["scenes"] },
        "logbook_24h": overview["logbook"],
        "logs": logs,
    });
    redact(&mut out, schema.as_ref(), &secrets);
    Some(out)
}

/// Hub-wide pieces outside the core (unavailable to the agent tool registry).
#[derive(Default)]
pub struct HubExtras {
    /// `alfred.toml` (redacted).
    pub file_config: Option<Value>,
    /// Remote access state (relay status; no URLs or ids).
    pub remote: Option<Value>,
    pub auth: Option<Arc<crate::auth::Auth>>,
}

/// The whole hub: version, uptime, platform, memory / disk, safe mode, system
/// health + open repairs, integrations with status, counts, recent warnings /
/// errors and configuration. Coordinates rounded; no location name.
pub fn hub(hub: &Hub, engine: &Engine, im: &IntegrationManager, extras: HubExtras) -> Value {
    let states = hub.states.all();
    let unavailable: Vec<&str> = states.iter().filter(|s| s.state == crate::core::STATE_UNAVAILABLE).map(|s| s.entity_id.as_str()).take(100).collect();
    let mut by_domain: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for s in &states {
        *by_domain.entry(s.domain()).or_default() += 1;
    }
    let repairs = crate::repairs::collect(hub, Some(engine), Some(im), extras.auth.as_deref());
    let disk = crate::repairs::disk_space(&hub.config_dir).map(|(free, total)| json!({ "free_bytes": free, "total_bytes": total }));
    let rss_kb = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()));
    let mem_total_kb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("MemTotal:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()));
    let entries: Vec<Value> = all_entries(im).iter().map(|(st, kind)| entry_summary(st, kind)).collect();
    let plugins: Vec<Value> = im.plugins().map(|pm| pm.list().iter().map(|p| json!({ "id": p.id, "name": p.name, "version": p.version, "api": p.api, "status": p.status, "restarts": p.restarts, "entities": p.entities, "last_error": p.last_error.as_deref().map(redact_text) })).collect()).unwrap_or_default();
    let mut core = serde_json::to_value(hub.core_config()).unwrap_or_default();
    if let Some(o) = core.as_object_mut() {
        o.remove("location_name");
        o.remove("elevation");
    }
    let keepalive = crate::keepalive::status();
    let safe_mode = crate::keepalive::safe_mode().map(|s| json!({ "reason": s.reason, "failed_starts": s.failed_starts, "forced": s.forced, "crash": s.crash.as_deref().map(|c| c.lines().map(redact_text).collect::<Vec<_>>().join("\n")) }));
    let mut out = json!({
        "kind": "hub",
        "generated_at": Utc::now(),
        "hub_version": hub.version,
        "system": {
            "version": hub.version,
            "uptime_s": hub.started_at.elapsed().as_secs(),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cpu_count": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            "memory_rss_kb": rss_kb,
            "memory_total_kb": mem_total_kb,
            "disk": disk,
            "db_size_bytes": hub.storage.size_bytes(),
            "disk_writes": hub.storage.writes(),
            "safe_mode": safe_mode,
            "watchdog": keepalive["watchdog"],
            "stalled": keepalive["stalled"],
        },
        "health": {
            "entities": states.len(),
            "unavailable_count": unavailable.len(),
            "unavailable": unavailable,
            "failed_integrations": entries.iter().filter(|e| matches!(e["state"].as_str(), Some("failed" | "reauth_required"))).cloned().collect::<Vec<_>>(),
        },
        "repairs": crate::repairs::to_json(&repairs),
        "counts": {
            "entities": states.len(),
            "entities_by_domain": by_domain,
            "devices": hub.registry.devices().len(),
            "areas": hub.registry.areas().len(),
            "automations": engine.list().len(),
            "scripts": engine.scripts().len(),
            "scenes": engine.scenes().len(),
            "config_entries": entries.len(),
            "plugins": plugins.len(),
        },
        "integrations": entries,
        "plugins": plugins,
        "config": { "core": core, "file": extras.file_config },
        "remote": extras.remote,
        "logs": log_lines(|l| matches!(l.level.as_str(), "ERROR" | "WARN"), LOG_LINES),
    });
    redact(&mut out, None, &[]);
    out
}

/// `alfred-diagnostics-<kind>-<id>-<YYYYMMDD-HHMM>.json` (id sanitised).
pub fn filename(kind: &str, id: &str) -> String {
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(64).collect();
    let id = if id.is_empty() { String::new() } else { format!("-{id}") };
    format!("alfred-diagnostics-{kind}{id}-{}.json", Utc::now().format("%Y%m%d-%H%M"))
}

/// Remote access state without the relay URL, public URLs, hub id or tunnel token.
pub fn remote_summary(info: &Value) -> Value {
    let cf = &info["cloudflare"];
    let cloudflare = cf.is_object().then(|| json!({ "enabled": cf["enabled"], "status": cf["status"], "connections": cf["connections"], "installed": cf["installed"], "last_error": cf["last_error"].as_str().map(redact_text) }));
    json!({ "enabled": info["enabled"], "status": info["status"], "shared_origin": info["shared_origin"], "last_error": info["last_error"].as_str().map(redact_text), "cloudflare": cloudflare })
}

#[cfg(test)]
mod tests;
