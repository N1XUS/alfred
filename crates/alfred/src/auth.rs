//! Users, password hashing (argon2id) and bearer tokens (stored as sha256).

use crate::core::storage::Storage;
use anyhow::{anyhow, bail, Result};
use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub name: String,
    pub is_admin: bool,
    /// Never serialized to API clients; persisted via [`Stored`].
    #[serde(default, skip_serializing)]
    pub password_hash: String,
}

/// On-disk user record (includes the hash, which `User` never serializes).
#[derive(Serialize, Deserialize)]
struct Stored {
    id: String,
    username: String,
    name: String,
    is_admin: bool,
    password_hash: String,
}

impl From<Stored> for User {
    fn from(s: Stored) -> Self {
        User { id: s.id, username: s.username, name: s.name, is_admin: s.is_admin, password_hash: s.password_hash }
    }
}

impl From<&User> for Stored {
    fn from(u: &User) -> Self {
        Stored { id: u.id.clone(), username: u.username.clone(), name: u.name.clone(), is_admin: u.is_admin, password_hash: u.password_hash.clone() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Session,
    LongLived,
    /// OAuth 2.1 access token (MCP clients); fixed expiry, only valid on `/api/mcp`.
    OauthAccess,
    /// OAuth 2.1 refresh token; never valid as a bearer token.
    OauthRefresh,
}

/// Restricted grant of a scoped token (MCP). Tokens with a grant are only accepted by
/// the MCP endpoint ([`Auth::validate_scoped`]), never by the REST/WS API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TokenGrant {
    /// `read` | `control` | `admin` (capped by the user's own role at use time).
    pub scope: String,
    /// Sensitive actions run without a confirmation step.
    #[serde(default)]
    pub allow_sensitive: bool,
    /// Entity allowlist (exact ids or `domain.*` globs); empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<String>,
    /// Area allowlist; entities in these areas are allowed too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<String>,
    /// OAuth client id (display + refresh binding).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    /// OAuth resource (audience) the token was issued for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// Tokens of one OAuth authorization (access + refresh) share a family; revoking
    /// one revokes all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenInfo {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub kind: TokenKind,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<TokenGrant>,
}

const K_USER: &str = "auth/users/";
const K_TOKEN: &str = "auth/tokens/";
const SESSION_DAYS: i64 = 30;

/// Failed logins allowed per (ip, username) before backoff starts.
const FREE_FAILURES_PAIR: u32 = 5;
/// Failed logins allowed per ip (any username) before backoff starts.
const FREE_FAILURES_IP: u32 = 20;
const BACKOFF_BASE_SECS: i64 = 30;
const BACKOFF_MAX_SECS: i64 = 3600;
/// Bound on the throttle map (entries are pruned once their backoff has expired).
const MAX_FAILURE_KEYS: usize = 10_000;

pub struct Auth {
    storage: Storage,
    /// Failed login attempts per key (`ip` or `ip|username`) → (count, last failure).
    failures: Mutex<HashMap<String, (u32, DateTime<Utc>)>>,
    /// Throttle last_used writes.
    last_touch: Mutex<HashMap<String, DateTime<Utc>>>,
    /// Serializes user creation (first-admin onboarding must happen exactly once).
    create_lock: Mutex<()>,
    /// One-time onboarding setup code (generated while no user exists).
    setup_code: Mutex<Option<String>>,
}

/// Backoff for `n` failures with `free` free attempts: none, then 30 s doubling up to 1 h.
fn backoff(n: u32, free: u32) -> Duration {
    if n < free {
        return Duration::zero();
    }
    let exp = (n - free).min(16);
    Duration::seconds((BACKOFF_BASE_SECS << exp).min(BACKOFF_MAX_SECS))
}

/// Argon2 hash verified for unknown usernames so timing doesn't reveal which exist.
static DUMMY_HASH: once_cell::sync::Lazy<String> = once_cell::sync::Lazy::new(|| {
    let salt = SaltString::generate(&mut OsRng);
    argon().hash_password(b"alfred-dummy-password", &salt).map(|h| h.to_string()).unwrap_or_default()
});

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hash_token(t: &str) -> String {
    hex::encode(Sha256::digest(t.as_bytes()))
}

pub fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Argon2 params tuned for a Raspberry Pi 2 (≈ 0.3–0.5 s, 19 MiB).
fn argon() -> Argon2<'static> {
    Argon2::default()
}

impl Auth {
    pub fn new(storage: Storage) -> Self {
        Self { storage, failures: Mutex::new(HashMap::new()), last_touch: Mutex::new(HashMap::new()), create_lock: Mutex::new(()), setup_code: Mutex::new(None) }
    }

    /// One-time setup code required by `POST /api/onboarding` from non-loopback clients.
    /// Generated on first use while the hub has no users; printed to the log at boot.
    pub fn onboarding_setup_code(&self) -> Option<String> {
        if !self.needs_onboarding() {
            *self.setup_code.lock() = None;
            return None;
        }
        let mut c = self.setup_code.lock();
        if c.is_none() {
            let mut b = [0u8; 6];
            rand::thread_rng().fill_bytes(&mut b);
            let h = hex::encode(b);
            *c = Some(format!("{}-{}-{}", &h[0..4], &h[4..8], &h[8..12]));
        }
        c.clone()
    }

    fn setup_code_ok(&self, code: &str) -> bool {
        let norm = |s: &str| s.trim().to_ascii_lowercase().replace([' ', '-'], "");
        self.setup_code.lock().as_deref().is_some_and(|c| ct_eq(norm(c).as_bytes(), norm(code).as_bytes()))
    }

    /// Create the first (admin) user. Atomic: concurrent calls create at most one user.
    /// `setup_code` is required unless `trusted_local` (request from this machine).
    pub fn onboard(&self, username: &str, password: &str, name: &str, setup_code: Option<&str>, trusted_local: bool) -> Result<User> {
        let _g = self.create_lock.lock();
        if !self.needs_onboarding() {
            bail!("already onboarded");
        }
        if !trusted_local {
            // Ensure a code exists (and is logged) even if boot didn't generate one.
            if self.setup_code.lock().is_none() {
                let c = self.onboarding_setup_code();
                tracing::warn!("onboarding setup code: {}", c.unwrap_or_default());
            }
            if !setup_code.is_some_and(|c| self.setup_code_ok(c)) {
                bail!("invalid setup code (printed in the hub's log on startup)");
            }
        }
        let u = self.create_user_unlocked(username, password, name, true)?;
        *self.setup_code.lock() = None;
        Ok(u)
    }

    pub fn users(&self) -> Vec<User> {
        self.storage.scan::<Stored>(K_USER).unwrap_or_default().into_iter().map(|(_, u)| u.into()).collect()
    }

    /// Persist a user (keeps the password hash).
    pub fn save_user(&self, u: &User) -> Result<()> {
        self.storage.set(&format!("{K_USER}{}", u.id), &Stored::from(u))
    }

    pub fn needs_onboarding(&self) -> bool {
        self.users().is_empty()
    }

    pub fn user(&self, id: &str) -> Option<User> {
        self.storage.get::<Stored>(&format!("{K_USER}{id}")).ok().flatten().map(Into::into)
    }

    pub fn create_user(&self, username: &str, password: &str, name: &str, is_admin: bool) -> Result<User> {
        let _g = self.create_lock.lock();
        self.create_user_unlocked(username, password, name, is_admin)
    }

    fn create_user_unlocked(&self, username: &str, password: &str, name: &str, is_admin: bool) -> Result<User> {
        let username = username.trim().to_lowercase();
        if username.is_empty() || !username.chars().all(|c| c.is_ascii_alphanumeric() || "._-@".contains(c)) {
            bail!("invalid username");
        }
        if password.len() < 8 {
            bail!("password must be at least 8 characters");
        }
        if self.users().iter().any(|u| u.username == username) {
            bail!("username already taken");
        }
        let salt = SaltString::generate(&mut OsRng);
        let password_hash = argon().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("hashing: {e}"))?.to_string();
        let u = User { id: ulid::Ulid::new().to_string().to_lowercase(), username, name: if name.is_empty() { "User".into() } else { name.into() }, is_admin, password_hash };
        self.save_user(&u)?;
        Ok(u)
    }

    /// Set a password and revoke every token of the user (sessions and long-lived).
    pub fn set_password(&self, user_id: &str, password: &str) -> Result<()> {
        self.set_password_keep(user_id, password, None)
    }

    /// Set a password and revoke every token of the user except `keep` (the caller's
    /// own current token, for a self-service change).
    pub fn set_password_keep(&self, user_id: &str, password: &str, keep: Option<&str>) -> Result<()> {
        if password.len() < 8 {
            bail!("password must be at least 8 characters");
        }
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let salt = SaltString::generate(&mut OsRng);
        u.password_hash = argon().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("hashing: {e}"))?.to_string();
        self.save_user(&u)?;
        self.revoke_all(user_id, keep)?;
        Ok(())
    }

    /// Revoke all tokens (sessions and long-lived) of a user except `keep`. Returns count.
    pub fn revoke_all(&self, user_id: &str, keep: Option<&str>) -> Result<usize> {
        let keep_key = keep.map(|t| format!("{K_TOKEN}{}", hash_token(t)));
        let mut n = 0;
        for (k, t) in self.tokens_raw() {
            if t.user_id == user_id && keep_key.as_deref() != Some(k.as_str()) {
                self.storage.delete(&k)?;
                self.last_touch.lock().remove(&k);
                n += 1;
            }
        }
        Ok(n)
    }

    /// Edit a user's display name, admin flag and/or password.
    pub fn update_user(&self, id: &str, name: Option<&str>, is_admin: Option<bool>, password: Option<&str>) -> Result<User> {
        let users = self.users();
        let mut u = users.iter().find(|u| u.id == id).cloned().ok_or_else(|| anyhow!("user not found"))?;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            u.name = n.to_owned();
        }
        if let Some(a) = is_admin {
            if u.is_admin && !a && users.iter().filter(|x| x.is_admin).count() == 1 {
                bail!("cannot demote the last admin");
            }
            u.is_admin = a;
        }
        self.save_user(&u)?;
        if let Some(p) = password {
            self.set_password(id, p)?;
            u = self.user(id).ok_or_else(|| anyhow!("user not found"))?;
        }
        Ok(u)
    }

    pub fn delete_user(&self, id: &str) -> Result<()> {
        let users = self.users();
        let target = users.iter().find(|u| u.id == id).ok_or_else(|| anyhow!("user not found"))?;
        if target.is_admin && users.iter().filter(|u| u.is_admin).count() == 1 {
            bail!("cannot delete the last admin");
        }
        self.storage.delete(&format!("{K_USER}{id}"))?;
        for (k, t) in self.tokens_raw() {
            if t.user_id == id {
                self.storage.delete(&k)?;
            }
        }
        Ok(())
    }

    /// Seconds until `key` may try again (0 = allowed).
    fn wait_secs(&self, key: &str, free: u32) -> i64 {
        let f = self.failures.lock();
        match f.get(key) {
            Some((n, last)) => (*last + backoff(*n, free) - Utc::now()).num_seconds().max(0),
            None => 0,
        }
    }

    fn fail(&self, key: &str) {
        let now = Utc::now();
        let mut f = self.failures.lock();
        // Prune entries whose backoff has expired and that are idle for an hour.
        if f.len() >= MAX_FAILURE_KEYS / 2 {
            f.retain(|k, (n, last)| {
                let free = if k.contains('|') { FREE_FAILURES_PAIR } else { FREE_FAILURES_IP };
                now - *last < Duration::hours(1) || *last + backoff(*n, free) > now
            });
            if f.len() >= MAX_FAILURE_KEYS {
                // Still full (distributed attack): keep the throttle bounded.
                f.clear();
            }
        }
        let e = f.entry(key.to_owned()).or_insert((0, now));
        e.0 += 1;
        e.1 = now;
    }

    /// Login. Throttled per (client ip, username) and per client ip with exponential
    /// backoff, so a remote attacker cannot lock a user out from everywhere.
    pub fn login(&self, username: &str, password: &str, client: &str) -> Result<(String, User)> {
        let username = username.trim().to_lowercase();
        let pair = format!("{client}|{username}");
        let wait = self.wait_secs(&pair, FREE_FAILURES_PAIR).max(self.wait_secs(client, FREE_FAILURES_IP));
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let user = self.users().into_iter().find(|u| u.username == username);
        // Always run one argon2 verification so unknown usernames take as long as known ones.
        let hash = user.as_ref().map_or(DUMMY_HASH.as_str(), |u| u.password_hash.as_str());
        let verified = PasswordHash::new(hash).map(|h| argon().verify_password(password.as_bytes(), &h).is_ok()).unwrap_or(false);
        let ok = user.is_some() && verified;
        let Some(user) = user.filter(|_| ok) else {
            self.fail(&pair);
            self.fail(client);
            tracing::warn!("failed login for '{username}' from {client}");
            bail!("invalid username or password");
        };
        self.failures.lock().remove(&pair);
        let token = self.issue(&user.id, "Login", TokenKind::Session)?;
        Ok((token, user))
    }

    pub fn issue(&self, user_id: &str, name: &str, kind: TokenKind) -> Result<String> {
        let expires = (kind == TokenKind::Session).then(|| Utc::now() + Duration::days(SESSION_DAYS));
        Ok(self.issue_with(user_id, name, kind, None, expires)?.0)
    }

    /// Issue a token with an optional restricted grant and explicit expiry.
    pub fn issue_with(&self, user_id: &str, name: &str, kind: TokenKind, grant: Option<TokenGrant>, expires_at: Option<DateTime<Utc>>) -> Result<(String, TokenInfo)> {
        let token = random_token();
        let info = TokenInfo { id: ulid::Ulid::new().to_string().to_lowercase(), user_id: user_id.into(), name: name.into(), expires_at, kind, created_at: Utc::now(), last_used_at: None, grant };
        self.storage.set(&format!("{K_TOKEN}{}", hash_token(&token)), &info)?;
        Ok((token, info))
    }

    /// Every token of every user (admin listings).
    pub fn all_tokens(&self) -> Vec<TokenInfo> {
        self.tokens_raw().into_iter().map(|(_, t)| t).collect()
    }

    /// Look up a raw token without validating or touching it.
    pub fn token_info(&self, token: &str) -> Option<TokenInfo> {
        self.storage.get(&format!("{K_TOKEN}{}", hash_token(token))).ok().flatten()
    }

    /// Revoke a token by id regardless of owner (admins); also revokes its OAuth family.
    pub fn revoke_id(&self, token_id: &str) -> Result<bool> {
        let all = self.tokens_raw();
        let Some((_, t)) = all.iter().find(|(_, t)| t.id == token_id) else { return Ok(false) };
        let family = t.grant.as_ref().and_then(|g| g.family.clone());
        for (k, x) in &all {
            if x.id == token_id || (family.is_some() && x.grant.as_ref().and_then(|g| g.family.as_ref()) == family.as_ref()) {
                self.storage.delete(k)?;
                self.last_touch.lock().remove(k);
            }
        }
        Ok(true)
    }

    /// Revoke every token of an OAuth family (refresh-token reuse, client revocation).
    pub fn revoke_family(&self, family: &str) -> Result<usize> {
        let mut n = 0;
        for (k, t) in self.tokens_raw() {
            if t.grant.as_ref().and_then(|g| g.family.as_deref()) == Some(family) {
                self.storage.delete(&k)?;
                n += 1;
            }
        }
        Ok(n)
    }

    fn tokens_raw(&self) -> Vec<(String, TokenInfo)> {
        self.storage.scan::<TokenInfo>(K_TOKEN).unwrap_or_default()
    }

    pub fn tokens(&self, user_id: &str) -> Vec<TokenInfo> {
        let mut v: Vec<TokenInfo> = self.tokens_raw().into_iter().map(|(_, t)| t).filter(|t| t.user_id == user_id && t.kind != TokenKind::OauthRefresh).collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        v
    }

    pub fn revoke(&self, user_id: &str, token_id: &str) -> Result<bool> {
        if self.tokens_raw().iter().any(|(_, t)| t.id == token_id && t.user_id == user_id) {
            return self.revoke_id(token_id);
        }
        Ok(false)
    }

    pub fn revoke_raw(&self, token: &str) {
        let _ = self.storage.delete(&format!("{K_TOKEN}{}", hash_token(token)));
    }

    /// Validate a bearer token → user. Sessions slide their expiry. Scoped (MCP / OAuth)
    /// tokens are rejected here: they only work on the MCP endpoint.
    pub fn validate(&self, token: &str) -> Option<User> {
        let (u, info) = self.validate_scoped(token)?;
        if info.grant.is_some() || info.kind == TokenKind::OauthAccess {
            return None;
        }
        Some(u)
    }

    /// Validate any bearer token (including scoped MCP / OAuth access tokens, never
    /// refresh tokens) → user + token record.
    pub fn validate_scoped(&self, token: &str) -> Option<(User, TokenInfo)> {
        if token.len() < 32 {
            return None;
        }
        let key = format!("{K_TOKEN}{}", hash_token(token));
        let mut info: TokenInfo = self.storage.get(&key).ok().flatten()?;
        let now = Utc::now();
        if info.expires_at.is_some_and(|e| e < now) {
            let _ = self.storage.delete(&key);
            return None;
        }
        if info.kind == TokenKind::OauthRefresh {
            return None;
        }
        let user = self.user(&info.user_id)?;
        // Touch at most once per hour to spare flash storage.
        let stale = self.last_touch.lock().get(&key).is_none_or(|t| now - *t > Duration::hours(1));
        if stale {
            self.last_touch.lock().insert(key.clone(), now);
            info.last_used_at = Some(now);
            if info.kind == TokenKind::Session {
                info.expires_at = Some(now + Duration::days(SESSION_DAYS));
            }
            let _ = self.storage.set(&key, &info);
        }
        Some((user, info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_and_token_lifecycle() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        assert!(a.needs_onboarding());
        let u = a.create_user("Admin", "correct horse", "Admin", true).unwrap();
        assert!(a.create_user("admin", "whatever12", "x", false).is_err(), "duplicate username");
        assert!(a.create_user("bob", "short", "x", false).is_err(), "short password");
        let (tok, lu) = a.login("admin", "correct horse", "1.2.3.4").unwrap();
        assert_eq!(lu.id, u.id);
        assert_eq!(a.validate(&tok).unwrap().id, u.id);
        assert!(a.validate("deadbeef").is_none());
        assert!(a.login("admin", "wrong password", "1.2.3.4").is_err());
        let ll = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
        let id = a.tokens(&u.id).into_iter().find(|t| t.name == "phone").unwrap().id;
        assert!(a.revoke(&u.id, &id).unwrap());
        assert!(a.validate(&ll).is_none());
        let ll2 = a.issue(&u.id, "tablet", TokenKind::LongLived).unwrap();
        a.set_password(&u.id, "new password!").unwrap();
        assert!(a.validate(&tok).is_none(), "password change kills sessions");
        assert!(a.validate(&ll2).is_none(), "password change kills long-lived tokens too");
        assert!(a.delete_user(&u.id).is_err(), "last admin protected");
        assert!(a.update_user(&u.id, None, Some(false), None).is_err(), "last admin cannot be demoted");
        let e = a.update_user(&u.id, Some("Boss"), None, Some("another pass")).unwrap();
        assert_eq!(e.name, "Boss");
        assert!(a.login("admin", "another pass", "5.5.5.5").is_ok());
    }

    #[test]
    fn throttles_bruteforce() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        a.create_user("x", "password123", "", true).unwrap();
        for _ in 0..5 {
            let _ = a.login("x", "bad-password", "9.9.9.9");
        }
        let e = a.login("x", "password123", "9.9.9.9").unwrap_err();
        assert!(e.to_string().contains("too many"));
        // No global lockout of the account: the owner can still log in from elsewhere.
        assert!(a.login("x", "password123", "1.1.1.1").is_ok());
        // Spraying many usernames from one ip trips the per-ip throttle.
        for i in 0..FREE_FAILURES_IP {
            let _ = a.login(&format!("nobody{i}"), "whatever", "7.7.7.7");
        }
        assert!(a.login("x", "password123", "7.7.7.7").unwrap_err().to_string().contains("too many"));
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(4, 5), Duration::zero());
        assert_eq!(backoff(5, 5), Duration::seconds(30));
        assert_eq!(backoff(6, 5), Duration::seconds(60));
        assert_eq!(backoff(40, 5), Duration::seconds(BACKOFF_MAX_SECS));
    }

    #[test]
    fn self_password_change_keeps_current_token_and_revoke_all() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        let u = a.create_user("me", "password123", "", true).unwrap();
        let (cur, _) = a.login("me", "password123", "1.1.1.1").unwrap();
        let other = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
        a.set_password_keep(&u.id, "password456", Some(&cur)).unwrap();
        assert!(a.validate(&cur).is_some());
        assert!(a.validate(&other).is_none());
        let other = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
        assert_eq!(a.revoke_all(&u.id, Some(&cur)).unwrap(), 1);
        assert!(a.validate(&other).is_none() && a.validate(&cur).is_some());
    }

    #[test]
    fn onboarding_is_atomic_and_needs_setup_code() {
        let (s, _d) = Storage::temp();
        let a = std::sync::Arc::new(Auth::new(s));
        let code = a.onboarding_setup_code().unwrap();
        assert!(a.onboard("admin", "password123", "", None, false).is_err(), "remote onboarding needs the code");
        assert!(a.onboard("admin", "password123", "", Some("nope"), false).is_err());
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let a = a.clone();
                let code = code.clone();
                std::thread::spawn(move || a.onboard(&format!("admin{i}"), "password123", "", Some(&code), false).is_ok())
            })
            .collect();
        let ok = handles.into_iter().map(|h| h.join().unwrap()).filter(|x| *x).count();
        assert_eq!(ok, 1, "exactly one concurrent onboarding wins");
        assert_eq!(a.users().len(), 1);
        assert!(a.onboarding_setup_code().is_none());
        assert!(a.onboard("late", "password123", "", None, true).is_err(), "even loopback cannot re-onboard");
    }

    #[test]
    fn loopback_onboarding_skips_code() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        assert!(a.onboard("admin", "password123", "", None, true).is_ok());
    }
}
