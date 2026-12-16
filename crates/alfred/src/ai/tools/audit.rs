//! Audit log of every agent tool call (assistant + MCP) and a per-principal rate limiter.

use super::{Grant, Outcome, Source, Status};
use crate::core::storage::Storage;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

const K_AUDIT: &str = "ai/audit/";
/// Retention: entries older than this are pruned …
const KEEP_DAYS: i64 = 30;
/// … and at most this many are kept.
const KEEP_MAX: usize = 5000;
const MAX_STR: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: String,
    pub at: DateTime<Utc>,
    /// `assistant` | `mcp` | `ui`
    pub source: String,
    pub user_id: Option<String>,
    pub user: Option<String>,
    pub token_id: Option<String>,
    pub token_name: Option<String>,
    pub client: Option<String>,
    pub tool: String,
    /// Arguments with secrets redacted and long strings truncated.
    pub args: Value,
    pub status: Status,
    pub error: Option<String>,
    pub duration_ms: u64,
}

pub struct AuditLog {
    storage: Storage,
    writes: AtomicUsize,
}

/// Redact secret-looking keys and truncate long strings (recursive).
pub fn redact(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let v = if (crate::api::is_secret_key(k) || matches!(k.to_ascii_lowercase().as_str(), "code" | "pin" | "passcode")) && !v.is_null() {
                        Value::String(crate::api::REDACTED.into())
                    } else {
                        redact(v)
                    };
                    (k.clone(), v)
                })
                .collect::<Map<_, _>>(),
        ),
        Value::Array(a) => Value::Array(a.iter().take(50).map(redact).collect()),
        Value::String(s) if s.chars().count() > MAX_STR => Value::String(s.chars().take(MAX_STR).collect::<String>() + "…"),
        _ => v.clone(),
    }
}

impl AuditLog {
    pub fn new(storage: Storage) -> Self {
        Self { storage, writes: AtomicUsize::new(0) }
    }

    pub fn record(&self, grant: &Grant, tool: &str, args: &Value, out: &Outcome, took: std::time::Duration) {
        let (token_id, token_name, client) = match &grant.source {
            Source::Mcp { token_id, token_name, client } => (token_id.clone(), token_name.clone(), client.clone()),
            _ => (None, None, None),
        };
        let error = match out {
            Outcome::Failed(_, e) | Outcome::Unknown(e) => Some(e.chars().take(300).collect()),
            _ => None,
        };
        let e = AuditEntry {
            id: ulid::Ulid::new().to_string(),
            at: Utc::now(),
            source: grant.source.name().into(),
            user_id: grant.user_id.clone(),
            user: grant.user_name.clone(),
            token_id,
            token_name,
            client,
            tool: tool.into(),
            args: redact(args),
            status: out.status(),
            error,
            duration_ms: took.as_millis() as u64,
        };
        if let Err(err) = self.storage.set(&format!("{K_AUDIT}{}", e.id), &e) {
            tracing::warn!("audit write failed: {err:#}");
        }
        if self.writes.fetch_add(1, Ordering::Relaxed) % 100 == 99 {
            self.prune();
        }
    }

    /// Newest first.
    pub fn list(&self, limit: usize, user_id: Option<&str>, tool: Option<&str>, status: Option<&str>) -> Vec<AuditEntry> {
        let mut v: Vec<AuditEntry> = self.storage.scan::<AuditEntry>(K_AUDIT).unwrap_or_default().into_iter().map(|(_, e)| e).collect();
        v.reverse();
        v.into_iter()
            .filter(|e| user_id.is_none_or(|u| e.user_id.as_deref() == Some(u)))
            .filter(|e| tool.is_none_or(|t| e.tool.contains(t)))
            .filter(|e| status.is_none_or(|s| serde_json::to_value(e.status).ok().and_then(|x| x.as_str().map(str::to_owned)).as_deref() == Some(s)))
            .take(limit)
            .collect()
    }

    /// Apply retention (age + count).
    pub fn prune(&self) -> usize {
        let keys: Vec<(String, AuditEntry)> = self.storage.scan(K_AUDIT).unwrap_or_default();
        let cutoff = Utc::now() - Duration::days(KEEP_DAYS);
        let excess = keys.len().saturating_sub(KEEP_MAX);
        let mut n = 0;
        for (i, (k, e)) in keys.iter().enumerate() {
            if i < excess || e.at < cutoff {
                let _ = self.storage.delete(k);
                n += 1;
            }
        }
        n
    }
}

/// Fixed-window limiter: `per_min` calls per principal per minute.
pub struct RateLimiter {
    per_min: u32,
    windows: Mutex<HashMap<String, (i64, u32)>>,
}

impl RateLimiter {
    pub fn new(per_min: u32) -> Self {
        Self { per_min, windows: Mutex::new(HashMap::new()) }
    }

    pub fn allow(&self, key: &str) -> bool {
        let minute = Utc::now().timestamp() / 60;
        let mut w = self.windows.lock();
        if w.len() > 10_000 {
            w.retain(|_, (m, _)| *m == minute);
        }
        let e = w.entry(key.to_owned()).or_insert((minute, 0));
        if e.0 != minute {
            *e = (minute, 0);
        }
        e.1 += 1;
        e.1 <= self.per_min
    }
}
