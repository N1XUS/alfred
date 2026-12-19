//! Access audit log (design `docs/design/user-roles.md` §11, phase 3): who did what for
//! security-relevant events — sign-ins, tokens, guest links, user / role / scope
//! changes, ownership, temporary grants, sensitive device actions and refused requests.
//!
//! Cheap on a Raspberry Pi 2 with an SD card: entries are buffered in memory and written
//! in batches (one transaction, no disk sync of its own; it reaches the disk with the
//! next synced commit, at most a minute later). Retention: entries older than the
//! configured number of days (default 90) are pruned, and at most [`MAX_ENTRIES`] are
//! kept. Refusals are rate-limited per (user, kind, action) so a misbehaving dashboard
//! cannot flood the card.
//!
//! Never log secrets: entries carry names, ids, entity ids, service names and our own
//! reason strings — never passwords, tokens, codes or PINs ([`clean`] also strips
//! anything that looks like a long token).

use crate::core::storage::Storage;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

const K_ACCESS: &str = "access/audit/";
/// Hard cap on stored entries (≈ 300 bytes each: a few MB at most).
pub const MAX_ENTRIES: usize = 20_000;
/// Default retention in days.
pub const DEFAULT_DAYS: u32 = 90;
/// Buffered entries that trigger a write (otherwise the background flush writes them).
const FLUSH_AT: usize = 64;
/// Longest string kept per field.
const MAX_STR: usize = 200;

/// Kinds of access events (`kind`).
pub mod kind {
    pub const SIGN_IN: &str = "sign_in";
    pub const SIGN_OUT: &str = "sign_out";
    pub const TOKEN_CREATE: &str = "token_create";
    pub const TOKEN_REVOKE: &str = "token_revoke";
    pub const PASSWORD_CHANGE: &str = "password_change";
    pub const MFA_CHANGE: &str = "mfa_change";
    pub const LINK_CREATE: &str = "guest_link_create";
    pub const LINK_REDEEM: &str = "guest_link_redeem";
    pub const LINK_REVOKE: &str = "guest_link_revoke";
    pub const INVITE_CREATE: &str = "invite_create";
    pub const INVITE_ACCEPT: &str = "invite_accept";
    pub const INVITE_REVOKE: &str = "invite_revoke";
    pub const USER_CREATE: &str = "user_create";
    pub const USER_UPDATE: &str = "user_update";
    pub const USER_DELETE: &str = "user_delete";
    pub const GUEST_CLEANUP: &str = "guest_cleanup";
    pub const OWNERSHIP: &str = "ownership_transfer";
    pub const GRANT_ADD: &str = "grant_add";
    pub const GRANT_REMOVE: &str = "grant_remove";
    pub const GRANT_EXPIRED: &str = "grant_expired";
    pub const SERVICE: &str = "service_call";
    pub const APPROVAL: &str = "approval";
    pub const CAMERA: &str = "camera_view";
    pub const STEP_UP: &str = "step_up";
    pub const DENIED: &str = "access_denied";
    pub const SETTINGS: &str = "security_settings";
    /// Selective factory reset (written as the first entry after the erase).
    pub const RESET: &str = "factory_reset";
    /// The owner's browser shell: turned on / off, opened, closed, refused (never what was typed).
    pub const TERMINAL: &str = "terminal";

    pub const ALL: &[&str] = &[
        SIGN_IN,
        SIGN_OUT,
        TOKEN_CREATE,
        TOKEN_REVOKE,
        PASSWORD_CHANGE,
        MFA_CHANGE,
        LINK_CREATE,
        LINK_REDEEM,
        LINK_REVOKE,
        USER_CREATE,
        USER_UPDATE,
        USER_DELETE,
        GUEST_CLEANUP,
        OWNERSHIP,
        GRANT_ADD,
        GRANT_REMOVE,
        GRANT_EXPIRED,
        SERVICE,
        APPROVAL,
        CAMERA,
        STEP_UP,
        DENIED,
        SETTINGS,
        RESET,
        INVITE_CREATE,
        INVITE_ACCEPT,
        INVITE_REVOKE,
        TERMINAL,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// Refused by a permission / policy check (403, step-up required…).
    Denied,
    /// Wrong password / code / PIN, or the action itself failed.
    Failed,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Denied => "denied",
            Outcome::Failed => "failed",
        }
    }
}

/// One access event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccessEntry {
    pub id: String,
    pub at: DateTime<Utc>,
    pub kind: String,
    pub outcome: Outcome,
    /// Who acted (absent: unknown user, e.g. a failed sign-in for a name that doesn't exist, or the hub itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// Their display name at the time (or the username typed at a failed sign-in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// `local` | `relay` | `system`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    /// `rest` | `ws` | `assistant` | `mcp` | `app` | `link` | `hub`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    /// What was acted on: entity id, user name, link name, token name…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    /// Short description: `lock.unlock`, `role member → restricted`, `password`…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Why it was refused / failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Truncate and drop anything that looks like a secret: long hex / base64-ish runs
/// (tokens, hashes) are replaced. Our own fields never hold passwords, codes or PINs;
/// this is a second line of defence for reason strings built from error messages.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_STR));
    for word in s.split_inclusive(char::is_whitespace) {
        let core = word.trim_end();
        let secretish = core.len() >= 24 && core.chars().all(|c| c.is_ascii_alphanumeric() || "-_=+/".contains(c)) && core.chars().any(|c| c.is_ascii_digit());
        if secretish {
            out.push_str("[redacted]");
            out.push_str(&word[core.len()..]);
        } else {
            out.push_str(word);
        }
    }
    if out.chars().count() > MAX_STR {
        out = out.chars().take(MAX_STR).collect::<String>() + "…";
    }
    out
}

impl AccessEntry {
    pub fn new(kind: &str, outcome: Outcome) -> Self {
        AccessEntry {
            id: String::new(),
            at: Utc::now(),
            kind: kind.into(),
            outcome,
            user_id: None,
            user: None,
            source: None,
            ip: None,
            surface: None,
            target: None,
            target_id: None,
            action: None,
            reason: None,
        }
    }
    pub fn user(mut self, u: &super::User) -> Self {
        self.user_id = Some(u.id.clone());
        self.user = Some(u.display_name());
        self
    }
    pub fn who(mut self, id: Option<&str>, name: Option<&str>) -> Self {
        self.user_id = id.map(str::to_owned);
        self.user = name.map(clean);
        self
    }
    /// Request origin: `relay` / `local` and the client address.
    pub fn from(mut self, relay: bool, ip: Option<&str>) -> Self {
        self.source = Some(if relay { "relay" } else { "local" }.into());
        self.ip = ip.filter(|i| !i.is_empty() && *i != "unknown").map(clean);
        self
    }
    pub fn system(mut self) -> Self {
        self.source = Some("system".into());
        self.surface = Some("hub".into());
        self
    }
    pub fn surface(mut self, s: &str) -> Self {
        self.surface = Some(s.into());
        self
    }
    pub fn target(mut self, name: impl AsRef<str>) -> Self {
        self.target = Some(clean(name.as_ref()));
        self
    }
    /// Our own ids (users, links, grants): kept as they are (only truncated).
    pub fn target_id(mut self, id: impl AsRef<str>) -> Self {
        self.target_id = Some(id.as_ref().chars().take(64).collect());
        self
    }
    pub fn action(mut self, a: impl AsRef<str>) -> Self {
        self.action = Some(clean(a.as_ref()));
        self
    }
    pub fn reason(mut self, r: impl AsRef<str>) -> Self {
        self.reason = Some(clean(r.as_ref()));
        self
    }
}

/// Filters for [`AccessLog::list`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Query {
    pub user_id: Option<String>,
    /// One kind or a comma-separated list.
    pub kind: Option<String>,
    pub outcome: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    /// Page size (default 50, at most 200).
    pub limit: Option<usize>,
    /// Cursor: entries older than this id (the previous page's `next`).
    pub before: Option<String>,
}

pub struct AccessLog {
    storage: Storage,
    pending: Mutex<Vec<AccessEntry>>,
    /// Rate limiter for refusals / camera views: key → when the last entry was recorded (unix s).
    limited: Mutex<HashMap<String, i64>>,
    days: AtomicU32,
    ids: Mutex<ulid::Generator>,
}

impl AccessLog {
    pub fn new(storage: Storage) -> Self {
        AccessLog {
            storage,
            pending: Mutex::new(vec![]),
            limited: Mutex::new(HashMap::new()),
            days: AtomicU32::new(DEFAULT_DAYS),
            ids: Mutex::new(ulid::Generator::new()),
        }
    }

    pub fn set_retention_days(&self, days: u32) {
        self.days.store(days.clamp(1, 3650), Ordering::Relaxed);
    }

    pub fn retention_days(&self) -> u32 {
        self.days.load(Ordering::Relaxed)
    }

    /// Record an event (buffered; written in batches).
    pub fn record(&self, mut e: AccessEntry) {
        // Monotonic ULIDs: keys sort in recording order even within one millisecond.
        e.id = self.ids.lock().generate().map(|u| u.to_string()).unwrap_or_else(|_| ulid::Ulid::new().to_string());
        let full = {
            let mut p = self.pending.lock();
            p.push(e);
            p.len() >= FLUSH_AT
        };
        if full {
            self.flush();
        }
    }

    /// Record at most one event per `key` per minute (refusals).
    pub fn record_limited(&self, key: &str, e: AccessEntry) {
        self.record_limited_for(key, 60, e);
    }

    /// Record at most one event per `key` per `secs` (camera views: a snapshot tile
    /// refreshes every few seconds).
    pub fn record_limited_for(&self, key: &str, secs: i64, e: AccessEntry) {
        let now = Utc::now().timestamp();
        {
            let mut l = self.limited.lock();
            if l.len() > 10_000 {
                l.retain(|_, t| now - *t < 3600);
            }
            if l.get(key).is_some_and(|t| now - *t < secs) {
                return;
            }
            l.insert(key.to_owned(), now);
        }
        self.record(e);
    }

    /// Write buffered entries (one transaction, no own disk sync).
    pub fn flush(&self) {
        let batch: Vec<AccessEntry> = std::mem::take(&mut *self.pending.lock());
        if batch.is_empty() {
            return;
        }
        let items: Vec<(String, &AccessEntry)> = batch.iter().map(|e| (format!("{K_ACCESS}{}", e.id), e)).collect();
        if let Err(err) = self.storage.set_many_lazy(&items) {
            tracing::warn!("access log write failed: {err:#}");
        }
    }

    /// Apply retention: older than the configured days, then the oldest beyond [`MAX_ENTRIES`].
    pub fn prune(&self) -> usize {
        self.prune_at(Utc::now())
    }

    pub fn prune_at(&self, now: DateTime<Utc>) -> usize {
        self.flush();
        let keys = self.storage.keys(K_ACCESS).unwrap_or_default();
        let cutoff = now - Duration::days(self.retention_days() as i64);
        let cutoff_key = format!("{K_ACCESS}{}", ulid::Ulid::from_parts(cutoff.timestamp_millis().max(0) as u64, 0));
        let old = keys.partition_point(|k| k.as_str() < cutoff_key.as_str());
        let excess = keys.len().saturating_sub(MAX_ENTRIES);
        let n = old.max(excess);
        if n == 0 {
            return 0;
        }
        match self.storage.delete_many_lazy(&keys[..n]) {
            Ok(d) => d,
            Err(err) => {
                tracing::warn!("access log prune failed: {err:#}");
                0
            }
        }
    }

    /// Newest first, filtered; returns the page and the cursor of the next page.
    pub fn list(&self, q: &Query) -> (Vec<AccessEntry>, Option<String>) {
        self.flush();
        let limit = q.limit.unwrap_or(50).clamp(1, 200);
        let kinds: Option<Vec<&str>> = q.kind.as_deref().filter(|k| !k.is_empty()).map(|k| k.split(',').map(str::trim).collect());
        let before = q.before.as_deref().map(|b| format!("{K_ACCESS}{b}"));
        let mut out = vec![];
        let mut more = false;
        let _ = self.storage.scan_rev::<AccessEntry>(K_ACCESS, before.as_deref(), |_, e| {
            if q.since.is_some_and(|s| e.at < s) {
                return false;
            }
            if q.until.is_some_and(|u| e.at > u) {
                return true;
            }
            let keep = q.user_id.as_deref().is_none_or(|u| e.user_id.as_deref() == Some(u))
                && kinds.as_ref().is_none_or(|k| k.contains(&e.kind.as_str()))
                && q.outcome.as_deref().is_none_or(|o| e.outcome.as_str() == o);
            if !keep {
                return true;
            }
            if out.len() == limit {
                more = true;
                return false;
            }
            out.push(e);
            true
        });
        let next = if more { out.last().map(|e| e.id.clone()) } else { None };
        (out, next)
    }

    /// Stored entry count (Settings › Security shows it).
    pub fn count(&self) -> usize {
        self.flush();
        self.storage.keys(K_ACCESS).map(|k| k.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_in_batches_lists_newest_first_and_pages() {
        let (s, _d) = Storage::temp();
        let log = AccessLog::new(s.clone());
        for i in 0..5 {
            log.record(
                AccessEntry::new(kind::SIGN_IN, if i % 2 == 0 { Outcome::Ok } else { Outcome::Failed }).who(Some("u1"), Some("Bob")).target(format!("t{i}")),
            );
        }
        assert!(s.keys(K_ACCESS).unwrap().is_empty(), "buffered, not written per event");
        let (page, next) = log.list(&Query { limit: Some(2), ..Default::default() });
        assert_eq!(page.iter().map(|e| e.target.clone().unwrap()).collect::<Vec<_>>(), ["t4", "t3"]);
        let (page2, _) = log.list(&Query { limit: Some(2), before: next, ..Default::default() });
        assert_eq!(page2.iter().map(|e| e.target.clone().unwrap()).collect::<Vec<_>>(), ["t2", "t1"]);
        let (failed, _) = log.list(&Query { outcome: Some("failed".into()), ..Default::default() });
        assert_eq!(failed.len(), 2);
        let (none, _) = log.list(&Query { user_id: Some("u2".into()), ..Default::default() });
        assert!(none.is_empty());
        let (k, _) = log.list(&Query { kind: Some("token_create,sign_in".into()), ..Default::default() });
        assert_eq!(k.len(), 5);
        assert_eq!(log.count(), 5);
    }

    #[test]
    fn retention_prunes_old_and_excess() {
        let (s, _d) = Storage::temp();
        let log = AccessLog::new(s.clone());
        log.set_retention_days(90);
        // An entry from 100 days ago (key time = its ULID time).
        let old = Utc::now() - Duration::days(100);
        let mut e = AccessEntry::new(kind::SIGN_IN, Outcome::Ok);
        e.at = old;
        e.id = ulid::Ulid::from_parts(old.timestamp_millis() as u64, 1).to_string();
        s.set(&format!("{K_ACCESS}{}", e.id), &e).unwrap();
        log.record(AccessEntry::new(kind::SIGN_IN, Outcome::Ok));
        assert_eq!(log.prune(), 1);
        assert_eq!(log.count(), 1);
        // Shorter retention later prunes the rest once they are old enough.
        log.set_retention_days(1);
        assert_eq!(log.prune_at(Utc::now() + Duration::days(2)), 1);
        assert_eq!(log.count(), 0);
    }

    #[test]
    fn refusals_are_rate_limited_per_key() {
        let (s, _d) = Storage::temp();
        let log = AccessLog::new(s);
        for _ in 0..10 {
            log.record_limited("u1|denied|lock.unlock", AccessEntry::new(kind::DENIED, Outcome::Denied));
        }
        log.record_limited("u1|denied|cover.open_cover", AccessEntry::new(kind::DENIED, Outcome::Denied));
        assert_eq!(log.count(), 2);
    }

    #[test]
    fn clean_truncates_and_redacts_token_like_words() {
        let tok = "a".repeat(10) + &"1".repeat(30);
        assert_eq!(clean(&format!("bad token {tok} here")), "bad token [redacted] here");
        assert!(clean(&"x".repeat(500)).chars().count() <= MAX_STR + 1);
        assert_eq!(clean("lock.front_door"), "lock.front_door");
    }
}
