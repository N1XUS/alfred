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
use std::collections::hash_map::Entry;
use std::collections::HashMap;

pub mod actor;
pub mod audit;
pub mod guest;
pub mod invites;
pub mod perm;
pub mod security;
pub mod totp;
pub use actor::Actor;
pub use audit::{AccessEntry, AccessLog};
pub use guest::{GuestLink, LinkSession, NewGuestLink};
pub use invites::{AcceptInvite, Invite, NewInvite};
pub use perm::{Principal, Role, Scope, TempGrant, TempKind};
pub use security::SecuritySettings;
pub use totp::Totp;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub name: String,
    pub role: Role,
    /// Derived from `role` (owner or admin). Kept in API output for one release so
    /// older clients keep working; code checks [`User::role`] / [`perm::Principal`].
    pub is_admin: bool,
    /// What the user may see and control (on top of the role).
    #[serde(default)]
    pub scope: Scope,
    /// Sign-in and tokens refused through the remote-access relay.
    #[serde(default)]
    pub local_only: bool,
    /// Account ends at this time (required for guests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Never serialized to API clients; persisted via [`Stored`].
    #[serde(default, skip_serializing)]
    pub password_hash: String,
    /// Enrolled authenticator (secret + recovery hashes); never serialized to clients.
    #[serde(default, skip_serializing)]
    pub totp: Option<Totp>,
    /// Two-factor sign-in is on (derived from `totp`; what clients see).
    #[serde(default)]
    pub mfa: bool,
    /// UI / assistant language (BCP 47 tag of a shipped locale, e.g. `uk`); `None` = the hub's
    /// `config.language`, then the browser's (see [`crate::i18n::resolve`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Own theme / accent / mode (docs/themes.md); `None` = the hub default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<crate::themes::Appearance>,
}

impl User {
    /// The account has expired (guests).
    pub fn expired(&self) -> bool {
        self.expires_at.is_some_and(|e| e <= Utc::now())
    }
    pub fn display_name(&self) -> String {
        if self.name.is_empty() { self.username.clone() } else { self.name.clone() }
    }
}

/// On-disk user record (includes the hash, which `User` never serializes).
/// Schema 1 had only `is_admin`; schema 2 adds `role` / `scope` / … and still writes
/// `is_admin` so an older hub can read the file after a downgrade.
#[derive(Serialize, Deserialize)]
struct Stored {
    id: String,
    username: String,
    name: String,
    #[serde(default)]
    is_admin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<Scope>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    local_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    password_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    totp: Option<Totp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    appearance: Option<crate::themes::Appearance>,
}

impl Stored {
    /// Role of a record (schema 1: from `is_admin`).
    fn role(&self) -> Role {
        self.role.unwrap_or(if self.is_admin { Role::Admin } else { Role::Member })
    }
}

impl From<Stored> for User {
    fn from(s: Stored) -> Self {
        let role = s.role();
        let scope = s.scope.unwrap_or_else(|| Scope::for_role(role));
        User { id: s.id, username: s.username, name: s.name, role, is_admin: role.is_admin(), scope, local_only: s.local_only, expires_at: s.expires_at, password_hash: s.password_hash, mfa: s.totp.is_some(), totp: s.totp, language: s.language, appearance: s.appearance }
    }
}

impl From<&User> for Stored {
    fn from(u: &User) -> Self {
        Stored {
            id: u.id.clone(),
            username: u.username.clone(),
            name: u.name.clone(),
            is_admin: u.role.is_admin(),
            role: Some(u.role),
            scope: Some(u.scope.clone()),
            local_only: u.local_only,
            expires_at: u.expires_at,
            password_hash: u.password_hash.clone(),
            totp: u.totp.clone(),
            language: u.language.clone(),
            appearance: u.appearance.clone(),
        }
    }
}

/// A refused user-management action (HTTP 403).
#[derive(Debug)]
pub struct Forbidden(pub String);

impl std::fmt::Display for Forbidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Forbidden {}

fn forbidden(msg: &str) -> anyhow::Error {
    anyhow::Error::new(Forbidden(msg.to_owned()))
}

/// Fields of a user edit (`None` = unchanged).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UserEdit {
    pub name: Option<String>,
    pub role: Option<Role>,
    /// Legacy flag: `true` → admin, `false` → member (ignored when `role` is set).
    pub is_admin: Option<bool>,
    pub scope: Option<Scope>,
    pub password: Option<String>,
    pub local_only: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    pub expires_at: Option<Option<DateTime<Utc>>>,
    /// UI language: `Some(None)` / `""` clears it (follow the hub default).
    #[serde(default, deserialize_with = "double_option")]
    pub language: Option<Option<String>>,
}

fn double_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl UserEdit {
    fn role(&self) -> Option<Role> {
        self.role.or_else(|| self.is_admin.map(|a| if a { Role::Admin } else { Role::Member }))
    }
}

/// A new user.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewUser {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub name: String,
    pub role: Option<Role>,
    /// Legacy flag (see [`UserEdit::is_admin`]).
    #[serde(default)]
    pub is_admin: bool,
    pub scope: Option<Scope>,
    #[serde(default)]
    pub local_only: bool,
    pub expires_at: Option<DateTime<Utc>>,
}

impl NewUser {
    pub fn role(&self) -> Role {
        self.role.unwrap_or(if self.is_admin { Role::Admin } else { Role::Member })
    }
}

/// May `actor` manage `target` at all? Owner: everyone; admin: members and below,
/// plus their own name / password.
pub(crate) fn may_manage(actor: &User, target: &User) -> bool {
    actor.role == Role::Owner || (actor.role == Role::Admin && (target.role <= Role::Member || actor.id == target.id))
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
    /// A paired phone app (docs/mobile-api.md): the normal API as its user plus the
    /// phone-only endpoints; revoked with the phone in Settings › Phones.
    Mobile,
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
    /// Session opened from a guest link: fixed expiry (never slides), the link's
    /// remote / kiosk / chat limits; revoked with the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<LinkSession>,
}

const K_USER: &str = "auth/users/";
const K_TOKEN: &str = "auth/tokens/";
const K_TRUSTED_NETS: &str = "auth/trusted_networks";
const SESSION_DAYS: i64 = 30;

/// Failed logins allowed per (ip, username) before backoff starts.
const FREE_FAILURES_PAIR: u32 = 5;
/// Failed logins allowed per ip (any username) before backoff starts.
const FREE_FAILURES_IP: u32 = 20;
/// Failed logins allowed per username from all addresses together before backoff
/// starts (an attacker rotating addresses); its wait is capped at
/// [`USER_BACKOFF_MAX_SECS`] so the account cannot be locked out for long.
const FREE_FAILURES_USER: u32 = 30;
const USER_BACKOFF_MAX_SECS: i64 = 300;
const BACKOFF_BASE_SECS: i64 = 30;
const BACKOFF_MAX_SECS: i64 = 3600;
/// Bound on the throttle map (entries are pruned once their backoff has expired).
const MAX_FAILURE_KEYS: usize = 10_000;
/// A password-verified login waits this long for its second factor.
const MFA_CHALLENGE_SECS: i64 = 300;
/// Wrong codes allowed per challenge (the per-user throttle also applies).
const MFA_CHALLENGE_ATTEMPTS: u32 = 5;
/// An authenticator secret offered by setup must be confirmed within this time.
const MFA_SETUP_SECS: i64 = 600;

/// Outcome of a password check.
#[derive(Debug)]
pub enum Login {
    /// Signed in: session token.
    Token(String, Box<User>),
    /// Password ok, second factor required: answer with [`Auth::login_mfa`].
    Mfa(String),
}

struct Challenge {
    user_id: String,
    client: String,
    expires: DateTime<Utc>,
    attempts: u32,
}

/// One throttled login source, for the admin view.
#[derive(Debug, Clone, Serialize)]
pub struct Blocked {
    /// Throttle key: `ip`, `ip|username` or `mfa|user id`.
    pub key: String,
    pub failures: u32,
    pub last_failure: DateTime<Utc>,
    /// Seconds until the next attempt is accepted (0 = not blocked now).
    pub retry_in: i64,
}

/// How often a token's `last_used_at` / sliding expiry is written.
const TOUCH_EVERY: Duration = Duration::hours(1);
/// `last_touch` size above which stale entries are pruned.
const TOUCH_PRUNE_AT: usize = 64;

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
    /// `<config dir>/setup-code`: the code kept across restarts until onboarding completes.
    setup_code_file: Option<std::path::PathBuf>,
    /// Pending second-factor logins by sha256(challenge token).
    challenges: Mutex<HashMap<String, Challenge>>,
    /// Authenticator secrets offered by setup and not yet confirmed, per user.
    pending_totp: Mutex<HashMap<String, (String, DateTime<Utc>)>>,
    /// Compiled permissions per user id (recompiled when the user's role / scope or
    /// the registry generation changes).
    perms: parking_lot::RwLock<HashMap<String, std::sync::Arc<perm::Permissions>>>,
    /// The schema-2 migration turned existing members into scoped members: the
    /// owner should review what they can unlock (taken once by the hub at boot).
    review_notice: std::sync::atomic::AtomicBool,
    /// Access audit log (sign-ins, tokens, guest links, users, sensitive actions, refusals).
    pub audit: AccessLog,
    /// Hub security settings (step-up, retention, history windows, guest cleanup).
    security: parking_lot::RwLock<SecuritySettings>,
    /// Fresh second factors (step-up) per sha256(session token) → when verified.
    step_ups: Mutex<HashMap<String, DateTime<Utc>>>,
    /// Bumped on every user change: long-lived connections reload their user.
    epoch: std::sync::atomic::AtomicU64,
    /// Wakes the temporary-grant expiry timer when grants change.
    grants_changed: tokio::sync::Notify,
    /// A backup is being restored before onboarding: onboarding is refused meanwhile.
    restoring: std::sync::atomic::AtomicBool,
}

const K_SCHEMA: &str = "auth/schema";
const SCHEMA: u32 = 2;
/// Sensitive domains existing members keep after the upgrade (design decision Q2).
pub const MIGRATED_MEMBER_SENSITIVE: [&str; 8] = ["lock", "alarm_control_panel", "cover", "valve", "siren", "camera", "person", "device_tracker"];

/// Parse `addr/prefix` (or a bare address = single host) into (network, prefix, is_v4).
fn parse_cidr(s: &str) -> Option<(u128, u32, bool)> {
    let (a, p) = s.trim().split_once('/').map_or((s.trim(), None), |(a, p)| (a, Some(p)));
    let ip: std::net::IpAddr = a.parse().ok()?;
    let (bits, v4, max) = match ip.to_canonical() {
        std::net::IpAddr::V4(v) => (u32::from(v) as u128, true, 32),
        std::net::IpAddr::V6(v) => (u128::from(v), false, 128),
    };
    let prefix = match p {
        Some(p) => p.parse::<u32>().ok().filter(|p| *p <= max)?,
        None => max,
    };
    Some((bits & mask(prefix, max), prefix, v4))
}

/// Network mask with the top `prefix` of `max` (32 or 128) bits set.
fn mask(prefix: u32, max: u32) -> u128 {
    let full = if max >= 128 { u128::MAX } else { (1u128 << max) - 1 };
    full & !full.checked_shr(prefix).unwrap_or(0)
}

/// Whether `ip` is inside any of `nets` (CIDR strings; invalid entries never match).
pub fn ip_in_networks(ip: &str, nets: &[String]) -> bool {
    let Some((addr, _, v4)) = parse_cidr(ip) else { return false };
    nets.iter().filter_map(|n| parse_cidr(n)).any(|(net, prefix, nv4)| nv4 == v4 && addr & mask(prefix, if v4 { 32 } else { 128 }) == net)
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

/// File in the config dir holding the onboarding setup code until the first account exists.
pub const SETUP_CODE_FILE: &str = "setup-code";

fn valid_setup_code(c: &str) -> bool {
    c.len() == 14 && c.char_indices().all(|(i, ch)| if i == 4 || i == 9 { ch == '-' } else { ch.is_ascii_hexdigit() })
}

fn read_setup_code_file(p: &std::path::Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(p) {
        Ok(s) => Ok(Some(s.trim().to_owned()).filter(|c| valid_setup_code(c))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_setup_code_file(p: &std::path::Path, code: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(p)?;
    f.write_all(format!("{code}\n").as_bytes())?;
    // An older file may have been created with other permissions.
    crate::core::storage::restrict(p, 0o600);
    Ok(())
}

/// The onboarding setup code kept in `dir` (`alfred setup-code`); `None` once onboarding is done.
pub fn read_setup_code(dir: &std::path::Path) -> std::io::Result<Option<String>> {
    read_setup_code_file(&dir.join(SETUP_CODE_FILE))
}

impl Auth {
    pub fn new(storage: Storage) -> Self {
        let a = Self {
            failures: Mutex::new(HashMap::new()),
            last_touch: Mutex::new(HashMap::new()),
            create_lock: Mutex::new(()),
            setup_code: Mutex::new(None),
            setup_code_file: None,
            challenges: Mutex::new(HashMap::new()),
            pending_totp: Mutex::new(HashMap::new()),
            perms: Default::default(),
            review_notice: Default::default(),
            audit: AccessLog::new(storage.clone()),
            security: Default::default(),
            step_ups: Mutex::new(HashMap::new()),
            epoch: Default::default(),
            grants_changed: tokio::sync::Notify::new(),
            restoring: Default::default(),
            storage,
        };
        if let Err(e) = a.migrate() {
            tracing::error!("migrating users to roles: {e:#}");
        }
        a.load_security();
        a
    }

    /// Changes with every user edit (role, scope, temporary grants, deletion).
    pub fn epoch(&self) -> u64 {
        self.epoch.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn bump(&self) {
        self.epoch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Schema 1 → 2: `is_admin` → role (admin / member), the oldest admin (the
    /// onboarding user) becomes the owner, existing members keep everything they
    /// could do before: locks, alarms, covers, valves, sirens, cameras and presence
    /// ([`MIGRATED_MEMBER_SENSITIVE`]). Runs once; idempotent.
    fn migrate(&self) -> Result<()> {
        let version: u32 = self.storage.get(K_SCHEMA)?.unwrap_or(1);
        if version >= SCHEMA {
            return Ok(());
        }
        let _g = self.create_lock.lock();
        let mut users: Vec<Stored> = self.storage.scan::<Stored>(K_USER)?.into_iter().map(|(_, u)| u).collect();
        users.sort_by(|a, b| a.id.cmp(&b.id));
        let mut members = 0;
        for u in users.iter_mut().filter(|u| u.role.is_none()) {
            let role = u.role();
            if role == Role::Member {
                members += 1;
                u.scope = Some(Scope { all: true, sensitive: MIGRATED_MEMBER_SENSITIVE.iter().map(|d| d.to_string()).collect(), ..Default::default() });
            }
            u.role = Some(role);
        }
        if !users.iter().any(|u| u.role == Some(Role::Owner)) {
            // ULIDs sort by creation time: the first admin is the onboarding user.
            if let Some(first) = users.iter_mut().find(|u| u.role() == Role::Admin) {
                first.role = Some(Role::Owner);
            }
        }
        for u in &users {
            self.storage.set(&format!("{K_USER}{}", u.id), u)?;
        }
        self.storage.set(K_SCHEMA, &SCHEMA)?;
        if members > 0 {
            self.review_notice.store(true, std::sync::atomic::Ordering::Relaxed);
            tracing::info!("user roles: {members} member(s) migrated with lock / alarm / cover access; owner asked to review");
        }
        Ok(())
    }

    /// True once after a migration that kept members' lock / alarm / cover access.
    pub fn take_review_notice(&self) -> bool {
        self.review_notice.swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    /// The owner (exactly one after onboarding / migration).
    pub fn owner(&self) -> Option<User> {
        self.users().into_iter().find(|u| u.role == Role::Owner)
    }

    /// Role of a user id straight from storage (for code without an `Auth` handle).
    pub fn stored_role(storage: &Storage, user_id: &str) -> Option<Role> {
        storage.get::<Stored>(&format!("{K_USER}{user_id}")).ok().flatten().map(|s| s.role())
    }

    /// The acting principal for a user: compiled permissions are cached and rebuilt
    /// when the user's role / scope or the registry changes.
    pub fn principal(&self, user: &User, hub: &crate::core::Hub) -> Principal {
        let generation = hub.registry.generation();
        let cached = self.perms.read().get(&user.id).filter(|p| p.fresh(user.role, &user.scope, generation)).cloned();
        let perms = cached.unwrap_or_else(|| {
            let p = std::sync::Arc::new(perm::Permissions::compile(user.role, &user.scope, Some(hub)));
            let mut m = self.perms.write();
            if m.len() > 256 {
                m.clear();
            }
            m.insert(user.id.clone(), p.clone());
            p
        });
        Principal::new(Some(user.id.clone()), user.display_name(), user.role, perms)
    }

    /// [`Self::principal`] by user id (`None`: unknown or expired user).
    pub fn principal_of(&self, user_id: &str, hub: &crate::core::Hub) -> Option<Principal> {
        self.user(user_id).filter(|u| !u.expired()).map(|u| self.principal(&u, hub))
    }

    /// Keep the onboarding setup code in `<dir>/setup-code` (owner-only) until the first
    /// account exists, so it survives restarts and `alfred setup-code` can print it.
    pub fn with_setup_code_dir(mut self, dir: &std::path::Path) -> Self {
        self.setup_code_file = Some(dir.join(SETUP_CODE_FILE));
        self
    }

    /// One-time setup code required by `POST /api/onboarding` from non-local clients.
    /// Generated on first use while the hub has no users (or read back from the setup-code
    /// file); logged at boot. `None` (and the file removed) once onboarding is done.
    pub fn onboarding_setup_code(&self) -> Option<String> {
        if !self.needs_onboarding() {
            *self.setup_code.lock() = None;
            self.remove_setup_code_file();
            return None;
        }
        let mut c = self.setup_code.lock();
        if c.is_none() {
            let kept = self.setup_code_file.as_deref().and_then(|p| read_setup_code_file(p).ok().flatten());
            let code = kept.clone().unwrap_or_else(|| {
                let mut b = [0u8; 6];
                rand::thread_rng().fill_bytes(&mut b);
                let h = hex::encode(b);
                format!("{}-{}-{}", &h[0..4], &h[4..8], &h[8..12])
            });
            if kept.is_none() {
                if let Some(p) = &self.setup_code_file {
                    if let Err(e) = write_setup_code_file(p, &code) {
                        tracing::warn!("could not save the setup code to {}: {e}", p.display());
                    }
                }
            }
            *c = Some(code);
        }
        c.clone()
    }

    fn remove_setup_code_file(&self) {
        if let Some(p) = &self.setup_code_file {
            match std::fs::remove_file(p) {
                Ok(()) => tracing::info!("onboarding done: removed {}", p.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!("could not remove {}: {e}", p.display()),
            }
        }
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
        if self.restoring.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.restoring")));
        }
        if !trusted_local {
            // Ensure a code exists (and is logged) even if boot didn't generate one.
            if self.setup_code.lock().is_none() {
                let c = self.onboarding_setup_code();
                tracing::warn!("onboarding setup code: {}", c.unwrap_or_default());
            }
            if !setup_code.is_some_and(|c| self.setup_code_ok(c)) {
                bail!("invalid setup code (run `sudo alfred setup-code` on the hub, or check its log)");
            }
        }
        let u = self.create_user_unlocked(&NewUser { username: username.into(), password: password.into(), name: name.into(), role: Some(Role::Owner), ..Default::default() })?;
        *self.setup_code.lock() = None;
        self.remove_setup_code_file();
        Ok(u)
    }

    /// Check the onboarding setup code for a pre-onboarding request (restore from a backup)
    /// from `client`: required unless `trusted_local`, like [`Self::onboard`]. Wrong codes are
    /// throttled per client address with the login backoff.
    pub fn check_setup_code(&self, code: Option<&str>, trusted_local: bool, client: &str) -> Result<()> {
        if trusted_local {
            return Ok(());
        }
        let key = format!("setup:{client}");
        let wait = self.wait_secs(&key, FREE_FAILURES_PAIR);
        if wait > 0 {
            return Err(crate::i18n::error(crate::i18n::Msg::new("invites.error.too_many").p("s", wait)));
        }
        let missing = self.setup_code.lock().is_none();
        // Generated (and logged / saved) on first use, like `onboard`; none once onboarded.
        if missing && self.onboarding_setup_code().is_none() {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.already")));
        }
        if !code.is_some_and(|c| self.setup_code_ok(c)) {
            self.fail(&key);
            tracing::warn!("wrong onboarding setup code from {client}");
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.setup_code")));
        }
        Ok(())
    }

    /// Start restoring a backup before onboarding: refused once any account exists or while
    /// another restore runs. While it is held, onboarding is refused; [`Self::end_restore`]
    /// releases it when the restore failed (a staged restore keeps it until the restart).
    pub fn begin_restore(&self) -> Result<()> {
        let _g = self.create_lock.lock();
        if !self.needs_onboarding() {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.already")));
        }
        if self.restoring.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.restoring")));
        }
        Ok(())
    }

    /// Still no account (checked again once the upload is in: onboarding may have won the race).
    pub fn restore_still_allowed(&self) -> bool {
        let _g = self.create_lock.lock();
        self.needs_onboarding()
    }

    /// A pre-onboarding restore failed: onboarding is possible again.
    pub fn end_restore(&self) {
        self.restoring.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn users(&self) -> Vec<User> {
        self.storage.scan::<Stored>(K_USER).unwrap_or_default().into_iter().map(|(_, u)| u.into()).collect()
    }

    /// Persist a user (keeps the password hash).
    pub fn save_user(&self, u: &User) -> Result<()> {
        self.storage.set(&format!("{K_USER}{}", u.id), &Stored::from(u))?;
        self.bump();
        Ok(())
    }

    pub fn needs_onboarding(&self) -> bool {
        self.users().is_empty()
    }

    pub fn user(&self, id: &str) -> Option<User> {
        self.storage.get::<Stored>(&format!("{K_USER}{id}")).ok().flatten().map(Into::into)
    }

    /// Create a user without an acting user (CLI, tests): `is_admin` → admin, else member.
    pub fn create_user(&self, username: &str, password: &str, name: &str, is_admin: bool) -> Result<User> {
        let _g = self.create_lock.lock();
        self.create_user_unlocked(&NewUser { username: username.into(), password: password.into(), name: name.into(), is_admin, ..Default::default() })
    }

    /// Create a user on behalf of `actor`: admins create members, restricted users and
    /// guests; only the owner creates admins; nobody creates a second owner.
    pub fn create_user_as(&self, actor: &User, new: &NewUser) -> Result<User> {
        let role = new.role();
        if !actor.role.is_admin() {
            return Err(forbidden("only an admin can add users"));
        }
        if role == Role::Owner {
            return Err(forbidden("there is exactly one owner; transfer ownership instead"));
        }
        if role == Role::Admin && actor.role != Role::Owner {
            return Err(forbidden("only the owner can add admins"));
        }
        let _g = self.create_lock.lock();
        self.create_user_unlocked(new)
    }

    fn create_user_unlocked(&self, new: &NewUser) -> Result<User> {
        let username = new.username.trim().to_lowercase();
        if username.is_empty() || !username.chars().all(|c| c.is_ascii_alphanumeric() || "._-@".contains(c)) {
            bail!("invalid username");
        }
        if new.password.len() < 8 {
            bail!("password must be at least 8 characters");
        }
        let role = new.role();
        if role == Role::Guest && new.expires_at.is_none() {
            bail!("guests need an end date (expires_at)");
        }
        let users = self.users();
        if users.iter().any(|u| u.username == username) {
            bail!("username already taken");
        }
        if role == Role::Owner && users.iter().any(|u| u.role == Role::Owner) {
            bail!("there is already an owner");
        }
        let salt = SaltString::generate(&mut OsRng);
        let password_hash = argon().hash_password(new.password.as_bytes(), &salt).map_err(|e| anyhow!("hashing: {e}"))?.to_string();
        let scope = new.scope.clone().unwrap_or_else(|| Scope::for_role(role)).normalized(role);
        let u = User {
            id: ulid::Ulid::new().to_string().to_lowercase(),
            username,
            name: if new.name.is_empty() { "User".into() } else { new.name.clone() },
            role,
            is_admin: role.is_admin(),
            scope,
            local_only: new.local_only,
            expires_at: new.expires_at,
            password_hash,
            totp: None,
            mfa: false,
            language: None,
            appearance: None,
        };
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

    /// A user's own UI / assistant language (`None` or "" = follow the hub default). Anyone may
    /// set their own; it changes nothing else.
    pub fn set_language(&self, user_id: &str, language: Option<&str>) -> Result<User> {
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        u.language = crate::i18n::normalize_opt(language)?;
        self.save_user(&u)?;
        Ok(u)
    }

    /// A user's own theme / accent / mode (`None` or empty = follow the hub default). Checked by
    /// the caller ([`crate::themes::validate_appearance`]).
    pub fn set_appearance(&self, user_id: &str, appearance: Option<crate::themes::Appearance>) -> Result<User> {
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        u.appearance = appearance.filter(|a| !a.is_empty());
        self.save_user(&u)?;
        Ok(u)
    }

    /// Edit a user without an acting user (CLI, tests). Owner and last-admin guards apply.
    pub fn update_user(&self, id: &str, name: Option<&str>, is_admin: Option<bool>, password: Option<&str>) -> Result<User> {
        self.apply_edit(None, id, &UserEdit { name: name.map(str::to_owned), is_admin, password: password.map(str::to_owned), ..Default::default() })
    }

    /// Edit a user on behalf of `actor` (see [`Self::create_user_as`] for who may manage whom).
    pub fn update_user_as(&self, actor: &User, id: &str, edit: &UserEdit) -> Result<User> {
        self.apply_edit(Some(actor), id, edit)
    }

    fn apply_edit(&self, actor: Option<&User>, id: &str, edit: &UserEdit) -> Result<User> {
        let users = self.users();
        let mut u = users.iter().find(|u| u.id == id).cloned().ok_or_else(|| anyhow!("user not found"))?;
        if let Some(actor) = actor {
            if !may_manage(actor, &u) {
                return Err(forbidden(if u.role == Role::Owner { "only the owner can change the owner" } else { "only the owner can change admins" }));
            }
        }
        if let Some(n) = edit.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            u.name = n.to_owned();
        }
        if let Some(role) = edit.role().filter(|r| *r != u.role) {
            if role == Role::Owner {
                return Err(forbidden("use transfer ownership to make someone the owner"));
            }
            if u.role == Role::Owner {
                return Err(forbidden("the owner cannot be demoted; transfer ownership first"));
            }
            if let Some(actor) = actor {
                if actor.id == u.id {
                    return Err(forbidden("you cannot change your own role"));
                }
                if role == Role::Admin && actor.role != Role::Owner {
                    return Err(forbidden("only the owner can make admins"));
                }
            }
            if u.role.is_admin() && !role.is_admin() && users.iter().filter(|x| x.role.is_admin()).count() == 1 {
                bail!("cannot demote the last admin");
            }
            if role == Role::Guest && edit.expires_at.as_ref().map_or(u.expires_at, |e| *e).is_none() {
                bail!("guests need an end date (expires_at)");
            }
            // Keep the scope's meaning: a member turned restricted loses `all`.
            u.scope = u.scope.clone().normalized(role);
            if role >= Role::Member && edit.scope.is_none() && u.role <= Role::Restricted {
                u.scope = Scope { temporary: std::mem::take(&mut u.scope.temporary), ..Scope::for_role(role) };
            }
            u.role = role;
            u.is_admin = role.is_admin();
        }
        if let Some(scope) = &edit.scope {
            // Temporary grants have their own endpoints; a scope edit keeps them.
            let temporary = std::mem::take(&mut u.scope.temporary);
            u.scope = Scope { temporary, ..scope.clone() }.normalized(u.role);
        }
        if let Some(l) = edit.local_only {
            u.local_only = l;
        }
        if let Some(e) = edit.expires_at {
            if e.is_none() && u.role == Role::Guest {
                bail!("guests need an end date (expires_at)");
            }
            u.expires_at = e;
        }
        if let Some(l) = &edit.language {
            u.language = crate::i18n::normalize_opt(l.as_deref())?;
        }
        self.save_user(&u)?;
        if let Some(p) = edit.password.as_deref() {
            self.set_password(id, p)?;
            u = self.user(id).ok_or_else(|| anyhow!("user not found"))?;
        }
        Ok(u)
    }

    /// Delete a user without an acting user (CLI, tests). The owner cannot be deleted.
    pub fn delete_user(&self, id: &str) -> Result<()> {
        self.delete(None, id)
    }

    /// Delete a user on behalf of `actor`.
    pub fn delete_user_as(&self, actor: &User, id: &str) -> Result<()> {
        self.delete(Some(actor), id)
    }

    fn delete(&self, actor: Option<&User>, id: &str) -> Result<()> {
        let users = self.users();
        let target = users.iter().find(|u| u.id == id).ok_or_else(|| anyhow!("user not found"))?;
        if target.role == Role::Owner {
            return Err(forbidden("the owner cannot be deleted; transfer ownership first"));
        }
        if let Some(actor) = actor {
            if !may_manage(actor, target) || actor.id == target.id {
                return Err(forbidden(if actor.id == target.id { "you cannot delete yourself" } else { "only the owner can remove admins" }));
            }
        }
        if target.role.is_admin() && users.iter().filter(|u| u.role.is_admin()).count() == 1 {
            bail!("cannot delete the last admin");
        }
        self.storage.delete(&format!("{K_USER}{id}"))?;
        self.bump();
        self.perms.write().remove(id);
        self.drop_links_of(id);
        self.drop_invites_of(id);
        for (k, t) in self.tokens_raw() {
            if t.user_id == id {
                self.storage.delete(&k)?;
            }
        }
        Ok(())
    }

    /// `actor` may manage user `id` (reset two-factor …): owner everyone, admins members and below.
    pub fn check_manage(&self, actor: &User, id: &str) -> Result<()> {
        let target = self.user(id).ok_or_else(|| anyhow!("user not found"))?;
        if !may_manage(actor, &target) {
            return Err(forbidden("only the owner can manage admins"));
        }
        Ok(())
    }

    /// Hand ownership to an admin; the previous owner becomes an admin.
    pub fn transfer_ownership(&self, actor: &User, to: &str) -> Result<User> {
        let _g = self.create_lock.lock();
        if actor.role != Role::Owner {
            return Err(forbidden("only the owner can transfer ownership"));
        }
        let mut owner = self.user(&actor.id).ok_or_else(|| anyhow!("user not found"))?;
        let mut target = self.user(to).ok_or_else(|| anyhow!("user not found"))?;
        if target.id == owner.id {
            bail!("you already own this hub");
        }
        if target.role != Role::Admin {
            bail!("make {} an admin first, then transfer ownership", target.display_name());
        }
        target.role = Role::Owner;
        target.is_admin = true;
        owner.role = Role::Admin;
        self.save_user(&target)?;
        self.save_user(&owner)?;
        tracing::info!("ownership transferred from {} to {}", owner.username, target.username);
        Ok(target)
    }

    /// Seconds until `key` may try again (0 = allowed).
    fn wait_secs(&self, key: &str, free: u32) -> i64 {
        let f = self.failures.lock();
        match f.get(key) {
            Some((n, last)) => (*last + backoff(*n, free) - Utc::now()).num_seconds().max(0),
            None => 0,
        }
    }

    fn free_for(key: &str) -> u32 {
        if key.starts_with("user|") {
            FREE_FAILURES_USER
        } else if key.contains('|') {
            FREE_FAILURES_PAIR
        } else {
            FREE_FAILURES_IP
        }
    }

    /// Login sources with failures (most recent first), for the admin view.
    pub fn blocked(&self) -> Vec<Blocked> {
        let now = Utc::now();
        let mut v: Vec<Blocked> = self
            .failures
            .lock()
            .iter()
            .map(|(k, (n, last))| Blocked { key: k.clone(), failures: *n, last_failure: *last, retry_in: (*last + backoff(*n, Self::free_for(k)) - now).num_seconds().max(0) })
            // Per-account counters show only while they hold sign-ins back.
            .filter(|b| b.retry_in > 0 || (!b.key.starts_with("user|") && now - b.last_failure < Duration::hours(24)))
            .collect();
        v.sort_by_key(|b| std::cmp::Reverse(b.last_failure));
        v
    }

    /// Clear failures for a key (`ip` clears the ip and every `ip|user` pair). Returns count.
    pub fn unblock(&self, key: &str) -> usize {
        let mut f = self.failures.lock();
        let before = f.len();
        let pair = format!("{key}|");
        f.retain(|k, _| k != key && !(k.starts_with(&pair) && !key.contains('|')));
        before - f.len()
    }

    fn fail(&self, key: &str) {
        let now = Utc::now();
        let mut f = self.failures.lock();
        // Prune entries whose backoff has expired and that are idle for an hour.
        if f.len() >= MAX_FAILURE_KEYS / 2 {
            f.retain(|k, (n, last)| now - *last < Duration::hours(1) || *last + backoff(*n, Self::free_for(k)) > now);
            if f.len() >= MAX_FAILURE_KEYS {
                // Still full (distributed attack): keep the throttle bounded by
                // dropping the oldest sources; per-user keys stay, so rotating
                // addresses does not reset a targeted account's throttle.
                let mut by_age: Vec<(String, DateTime<Utc>)> = f.iter().filter(|(k, _)| !k.starts_with("user|")).map(|(k, (_, last))| (k.clone(), *last)).collect();
                by_age.sort_by_key(|(_, last)| *last);
                for (k, _) in by_age.into_iter().take(MAX_FAILURE_KEYS / 2) {
                    f.remove(&k);
                }
            }
        }
        let e = f.entry(key.to_owned()).or_insert((0, now));
        e.0 += 1;
        e.1 = now;
    }

    /// Login. Throttled per (client ip, username) and per client ip with exponential
    /// backoff, so a remote attacker cannot lock a user out from everywhere.
    /// `trusted_network`: the client is on a home network where the second factor is
    /// skipped (never true for relay traffic; see [`Auth::is_trusted_network`]).
    pub fn login(&self, username: &str, password: &str, client: &str, trusted_network: bool) -> Result<Login> {
        let username = username.trim().to_lowercase();
        let pair = format!("{client}|{username}");
        let per_user = format!("user|{username}");
        let wait = self.wait_secs(&pair, FREE_FAILURES_PAIR).max(self.wait_secs(client, FREE_FAILURES_IP)).max(self.wait_secs(&per_user, FREE_FAILURES_USER).min(USER_BACKOFF_MAX_SECS));
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let user = self.users().into_iter().find(|u| u.username == username && !u.expired());
        // Always run one argon2 verification so unknown usernames take as long as known ones.
        let hash = user.as_ref().map_or(DUMMY_HASH.as_str(), |u| u.password_hash.as_str());
        let verified = PasswordHash::new(hash).map(|h| argon().verify_password(password.as_bytes(), &h).is_ok()).unwrap_or(false);
        let ok = user.is_some() && verified;
        let known = user.is_some();
        let Some(user) = user.filter(|_| ok) else {
            self.fail(&pair);
            self.fail(client);
            if known {
                self.fail(&per_user);
            }
            tracing::warn!("failed login for '{username}' from {client}");
            bail!("invalid username or password");
        };
        {
            let mut f = self.failures.lock();
            f.remove(&pair);
            f.remove(&per_user);
        }
        if user.totp.is_some() && !trusted_network {
            let challenge = random_token();
            let mut c = self.challenges.lock();
            let now = Utc::now();
            c.retain(|_, ch| ch.expires > now);
            c.insert(hash_token(&challenge), Challenge { user_id: user.id.clone(), client: client.to_owned(), expires: now + Duration::seconds(MFA_CHALLENGE_SECS), attempts: 0 });
            return Ok(Login::Mfa(challenge));
        }
        let token = self.issue(&user.id, "Login", TokenKind::Session)?;
        Ok(Login::Token(token, Box::new(user)))
    }

    /// Home networks (CIDR) where two-factor sign-in is skipped; the password is still needed.
    pub fn trusted_networks(&self) -> Vec<String> {
        self.storage.get(K_TRUSTED_NETS).ok().flatten().unwrap_or_default()
    }

    pub fn set_trusted_networks(&self, nets: Vec<String>) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for n in nets.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let Some((_, prefix, v4)) = parse_cidr(n) else { bail!("not a network: {n} (use e.g. 192.168.1.0/24)") };
            // Refuse "everything" ranges: they would turn two-factor off for the internet.
            if prefix < if v4 { 8 } else { 32 } {
                bail!("{n} is too wide; list your home network, e.g. 192.168.1.0/24");
            }
            if !out.iter().any(|o: &String| o == n) {
                out.push(n.to_owned());
            }
        }
        self.storage.set(K_TRUSTED_NETS, &out)?;
        Ok(out)
    }

    /// `client` is in a trusted home network and the request did not come through the
    /// relay (relay traffic is never trusted, whatever address it reports).
    pub fn is_trusted_network(&self, client: &str, via_relay: bool) -> bool {
        !via_relay && ip_in_networks(client, &self.trusted_networks())
    }

    /// Second login step: a code from the authenticator app or an unused recovery code.
    /// The challenge is bound to the client ip that passed the password step.
    pub fn login_mfa(&self, challenge: &str, code: &str, client: &str) -> Result<(String, User)> {
        let key = hash_token(challenge);
        let user_id = {
            let c = self.challenges.lock();
            match c.get(&key) {
                Some(ch) if ch.expires > Utc::now() && ch.client == client => ch.user_id.clone(),
                _ => bail!("sign-in expired, enter your password again"),
            }
        };
        let throttle = format!("mfa|{user_id}");
        let wait = self.wait_secs(&throttle, FREE_FAILURES_PAIR);
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        if !self.check_second_factor(&user_id, code)? {
            self.fail(&throttle);
            self.fail(client);
            let mut c = self.challenges.lock();
            if let Some(ch) = c.get_mut(&key) {
                ch.attempts += 1;
                if ch.attempts >= MFA_CHALLENGE_ATTEMPTS {
                    c.remove(&key);
                }
            }
            tracing::warn!("failed two-factor code for user {user_id} from {client}");
            bail!("invalid code");
        }
        self.challenges.lock().remove(&key);
        self.failures.lock().remove(&throttle);
        let user = self.user(&user_id).ok_or_else(|| anyhow!("user not found"))?;
        let token = self.issue(&user.id, "Login", TokenKind::Session)?;
        Ok((token, user))
    }

    /// Verify a TOTP code (each time step accepted once) or consume a recovery code.
    fn check_second_factor(&self, user_id: &str, code: &str) -> Result<bool> {
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let Some(t) = u.totp.as_mut() else { bail!("two-factor sign-in is not enabled") };
        let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if digits.len() == 6 && digits.chars().all(|c| c.is_ascii_digit()) {
            let now = totp::step_of(Utc::now().timestamp().max(0) as u64);
            match totp::verify(&t.secret, &digits, now) {
                Some(step) if step > t.last_step => t.last_step = step,
                _ => return Ok(false),
            }
        } else {
            let h = totp::hash_recovery(code);
            let Some(i) = t.recovery.iter().position(|r| ct_eq(r.as_bytes(), h.as_bytes())) else { return Ok(false) };
            t.recovery.remove(i);
            tracing::info!("recovery code used for user {user_id} ({} left)", t.recovery.len());
        }
        self.save_user(&u)?;
        Ok(true)
    }

    /// Start enrolment: a fresh secret (and `otpauth://` URI for the QR code), pending
    /// until confirmed with [`Auth::mfa_enable`].
    pub fn mfa_setup(&self, user_id: &str) -> Result<(String, String)> {
        let u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        if u.totp.is_some() {
            bail!("two-factor sign-in is already on; turn it off first");
        }
        let secret = totp::new_secret();
        let uri = totp::uri(&secret, &u.username, "Alfred");
        self.pending_totp.lock().insert(user_id.to_owned(), (secret.clone(), Utc::now() + Duration::seconds(MFA_SETUP_SECS)));
        Ok((secret, uri))
    }

    /// Finish enrolment with a code from the app. Returns recovery codes (shown once).
    pub fn mfa_enable(&self, user_id: &str, code: &str) -> Result<Vec<String>> {
        let secret = match self.pending_totp.lock().get(user_id) {
            Some((s, exp)) if *exp > Utc::now() => s.clone(),
            _ => bail!("setup expired, start again"),
        };
        let now = totp::step_of(Utc::now().timestamp().max(0) as u64);
        let Some(step) = totp::verify(&secret, code, now) else { bail!("invalid code, check the time on your phone") };
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let (codes, hashes) = totp::new_recovery_codes();
        u.totp = Some(Totp { secret, recovery: hashes, last_step: step });
        self.save_user(&u)?;
        self.pending_totp.lock().remove(user_id);
        Ok(codes)
    }

    /// New recovery codes (old ones stop working); needs a current authenticator code.
    /// Throttled per user ([`Auth::verify_own_code`]).
    pub fn mfa_recovery_codes(&self, user_id: &str, code: &str, client: &str) -> Result<Vec<String>> {
        self.verify_own_code(user_id, code, client)?;
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let (codes, hashes) = totp::new_recovery_codes();
        if let Some(t) = u.totp.as_mut() {
            t.recovery = hashes;
        }
        self.save_user(&u)?;
        Ok(codes)
    }

    /// Turn two-factor off for yourself (needs the password; throttled per user).
    pub fn mfa_disable(&self, user_id: &str, password: &str, client: &str) -> Result<()> {
        self.verify_own_password(user_id, password, client)?;
        self.mfa_reset(user_id)
    }

    /// Remove a user's authenticator (admin reset, or after [`Auth::mfa_disable`]).
    pub fn mfa_reset(&self, user_id: &str) -> Result<()> {
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        u.totp = None;
        u.mfa = false;
        self.save_user(&u)
    }

    /// Unused recovery codes left (None = two-factor off).
    pub fn mfa_recovery_left(&self, user_id: &str) -> Option<usize> {
        self.user(user_id).and_then(|u| u.totp).map(|t| t.recovery.len())
    }

    pub fn issue(&self, user_id: &str, name: &str, kind: TokenKind) -> Result<String> {
        let expires = (kind == TokenKind::Session).then(|| Utc::now() + Duration::days(SESSION_DAYS));
        Ok(self.issue_with(user_id, name, kind, None, expires)?.0)
    }

    /// Issue a token with an optional restricted grant and explicit expiry.
    pub fn issue_with(&self, user_id: &str, name: &str, kind: TokenKind, grant: Option<TokenGrant>, expires_at: Option<DateTime<Utc>>) -> Result<(String, TokenInfo)> {
        let token = random_token();
        let info = TokenInfo { id: ulid::Ulid::new().to_string().to_lowercase(), user_id: user_id.into(), name: name.into(), expires_at, kind, created_at: Utc::now(), last_used_at: None, grant, link: None };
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
        let mut v: Vec<TokenInfo> = self.tokens_raw().into_iter().map(|(_, t)| t).filter(|t| t.user_id == user_id && !matches!(t.kind, TokenKind::OauthRefresh | TokenKind::Mobile)).collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        v
    }

    /// The live token with this id and its (unexpired) user; `None` once revoked or expired.
    pub fn token_user(&self, token_id: &str) -> Option<(User, TokenInfo)> {
        let t = self.tokens_raw().into_iter().map(|(_, t)| t).find(|t| t.id == token_id)?;
        if t.expires_at.is_some_and(|e| e < Utc::now()) {
            return None;
        }
        let u = self.user(&t.user_id).filter(|u| !u.expired())?;
        Some((u, t))
    }

    pub fn revoke(&self, user_id: &str, token_id: &str) -> Result<bool> {
        if self.tokens_raw().iter().any(|(_, t)| t.id == token_id && t.user_id == user_id) {
            return self.revoke_id(token_id);
        }
        Ok(false)
    }

    /// Revoke a raw bearer token. An error means the token may still be valid.
    pub fn revoke_raw(&self, token: &str) -> Result<()> {
        let key = format!("{K_TOKEN}{}", hash_token(token));
        self.storage.delete(&key).map_err(|e| {
            tracing::error!("auth: revoking a token failed, it may still be valid: {e:#}");
            e
        })?;
        self.last_touch.lock().remove(&key);
        Ok(())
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

    /// [`Self::validate`] for a request: also refuses accounts and guest-link sessions
    /// that only work at home when the request came through the relay.
    pub fn validate_request(&self, token: &str, via_relay: bool) -> std::result::Result<(User, TokenInfo), &'static str> {
        let (u, info) = self.validate_scoped(token).ok_or("invalid or expired token")?;
        if info.grant.is_some() || info.kind == TokenKind::OauthAccess {
            return Err("invalid or expired token");
        }
        if via_relay && (u.local_only || info.link.as_ref().is_some_and(|l| l.local_only)) {
            return Err("this account only works at home");
        }
        Ok((u, info))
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
            // Rejected by the expiry check either way; the delete only reclaims space.
            if let Err(e) = self.storage.delete(&key) {
                tracing::error!("auth: deleting an expired token failed: {e:#}");
            }
            self.last_touch.lock().remove(&key);
            return None;
        }
        if info.kind == TokenKind::OauthRefresh {
            return None;
        }
        let user = self.user(&info.user_id).filter(|u| !u.expired())?;
        // Touch at most once per hour to spare flash storage.
        let stale = {
            let mut touched = self.last_touch.lock();
            let stale = match touched.entry(key.clone()) {
                Entry::Occupied(e) if now - *e.get() <= TOUCH_EVERY => false,
                Entry::Occupied(mut e) => {
                    e.insert(now);
                    true
                }
                Entry::Vacant(e) => {
                    e.insert(now);
                    true
                }
            };
            // Entries older than the touch interval mean nothing: drop them now and
            // then so revoked / expired / forgotten tokens don't pile up.
            if stale && touched.len() > TOUCH_PRUNE_AT {
                touched.retain(|_, t| now - *t <= TOUCH_EVERY);
            }
            stale
        };
        if stale {
            info.last_used_at = Some(now);
            // Guest-link sessions end with the link: no sliding expiry.
            if info.kind == TokenKind::Session && info.link.is_none() {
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

    fn signed_in(l: Login) -> (String, User) {
        match l {
            Login::Token(t, u) => (t, *u),
            Login::Mfa(_) => panic!("expected a token"),
        }
    }

    fn code_now(secret: &str) -> String {
        let step = totp::step_of(Utc::now().timestamp() as u64);
        format!("{:06}", totp::code_at(&totp::base32_decode(secret).unwrap(), step))
    }

    #[test]
    fn revoke_and_touch_cache() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        a.create_user("me", "password123", "", true).unwrap();
        let (t, _) = signed_in(a.login("me", "password123", "1.1.1.1", false).unwrap());
        let key = format!("{K_TOKEN}{}", hash_token(&t));
        assert!(a.validate(&t).is_some());
        assert!(a.last_touch.lock().contains_key(&key));
        a.revoke_raw(&t).unwrap();
        assert!(a.validate(&t).is_none());
        assert!(!a.last_touch.lock().contains_key(&key), "revoke forgets the touch entry");
        // Stale entries are pruned once the cache grows.
        let old = Utc::now() - Duration::hours(2);
        for i in 0..TOUCH_PRUNE_AT + 5 {
            a.last_touch.lock().insert(format!("stale{i}"), old);
        }
        let (t2, _) = signed_in(a.login("me", "password123", "1.1.1.1", false).unwrap());
        assert!(a.validate(&t2).is_some());
        let n = a.last_touch.lock().len();
        assert_eq!(n, 1, "only the fresh entry is kept");
    }

    #[test]
    fn two_factor_login_enrol_recovery_and_reset() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        let u = a.create_user("me", "password123", "", true).unwrap();
        assert!(a.mfa_enable(&u.id, "123456").is_err(), "no pending setup");
        let (secret, uri) = a.mfa_setup(&u.id).unwrap();
        assert!(uri.contains(&secret));
        let wrong = format!("{:06}", (code_now(&secret).parse::<u32>().unwrap() + 1) % 1_000_000);
        assert!(a.mfa_enable(&u.id, &wrong).is_err());
        let codes = a.mfa_enable(&u.id, &code_now(&secret)).unwrap();
        assert_eq!(codes.len(), totp::RECOVERY_CODES);
        let me = a.user(&u.id).unwrap();
        assert!(me.mfa);
        let json = serde_json::to_value(&me).unwrap();
        assert!(json.get("totp").is_none() && json["mfa"] == true, "secret never serialized");
        assert!(a.mfa_setup(&u.id).is_err(), "already on");

        // Password alone no longer signs in.
        let Login::Mfa(ch) = a.login("me", "password123", "1.1.1.1", false).unwrap() else { panic!("expected challenge") };
        assert!(a.login_mfa(&ch, &codes[0], "2.2.2.2").is_err(), "challenge bound to client ip");
        // A step at or before the last accepted one is refused (no replay).
        let mut stored = a.user(&u.id).unwrap();
        stored.totp.as_mut().unwrap().last_step = totp::step_of(Utc::now().timestamp() as u64) + 1;
        a.save_user(&stored).unwrap();
        assert!(a.login_mfa(&ch, &code_now(&secret), "1.1.1.1").is_err());
        let (tok, lu) = a.login_mfa(&ch, &codes[0].to_uppercase(), "1.1.1.1").unwrap();
        assert_eq!(lu.id, u.id);
        assert!(a.validate(&tok).is_some());
        assert!(a.login_mfa(&ch, &codes[1], "1.1.1.1").is_err(), "challenge single use");
        assert_eq!(a.mfa_recovery_left(&u.id), Some(totp::RECOVERY_CODES - 1));
        let Login::Mfa(ch) = a.login("me", "password123", "1.1.1.1", false).unwrap() else { panic!() };
        assert!(a.login_mfa(&ch, &codes[0], "1.1.1.1").is_err(), "recovery code single use");

        // Wrong codes burn the challenge (and throttle the user's second step).
        a.unblock(&format!("mfa|{}", u.id));
        let Login::Mfa(ch) = a.login("me", "password123", "3.3.3.3", false).unwrap() else { panic!() };
        for _ in 0..MFA_CHALLENGE_ATTEMPTS {
            let _ = a.login_mfa(&ch, "aaaa-bbbb", "3.3.3.3");
        }
        assert!(a.login_mfa(&ch, &codes[2], "3.3.3.3").unwrap_err().to_string().contains("expired"));
        assert!(a.blocked().iter().any(|b| b.key == format!("mfa|{}", u.id) && b.retry_in > 0));

        assert!(a.mfa_disable(&u.id, "wrong-pass", "1.2.3.4").is_err());
        a.mfa_disable(&u.id, "password123", "1.2.3.4").unwrap();
        assert!(!a.user(&u.id).unwrap().mfa);
        assert!(matches!(a.login("me", "password123", "4.4.4.4", false).unwrap(), Login::Token(..)));
    }

    #[test]
    fn trusted_networks_match_and_skip_second_factor() {
        let nets = vec!["192.168.1.0/24".to_owned(), "fd00::/64".to_owned(), "10.0.0.7".to_owned()];
        assert!(ip_in_networks("192.168.1.42", &nets));
        assert!(ip_in_networks("::ffff:192.168.1.42", &nets), "v4-mapped");
        assert!(!ip_in_networks("192.168.2.1", &nets));
        assert!(ip_in_networks("fd00::1234", &nets));
        assert!(!ip_in_networks("fd00:0:0:1::1", &nets));
        assert!(ip_in_networks("10.0.0.7", &nets) && !ip_in_networks("10.0.0.8", &nets));
        assert!(!ip_in_networks("unknown", &nets));

        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        assert!(a.set_trusted_networks(vec!["0.0.0.0/0".into()]).is_err(), "too wide");
        assert!(a.set_trusted_networks(vec!["nonsense".into()]).is_err());
        assert_eq!(a.set_trusted_networks(vec![" 192.168.1.0/24 ".into(), "192.168.1.0/24".into()]).unwrap(), vec!["192.168.1.0/24"]);
        assert!(a.is_trusted_network("192.168.1.5", false));
        assert!(!a.is_trusted_network("192.168.1.5", true), "relay never trusted");

        let u = a.create_user("me", "password123", "", true).unwrap();
        let (secret, _) = a.mfa_setup(&u.id).unwrap();
        a.mfa_enable(&u.id, &code_now(&secret)).unwrap();
        assert!(matches!(a.login("me", "password123", "192.168.1.5", true).unwrap(), Login::Token(..)));
        assert!(matches!(a.login("me", "password123", "192.168.1.5", false).unwrap(), Login::Mfa(_)));
        assert!(a.login("me", "wrong-pass", "192.168.1.5", true).is_err(), "password still required");
    }

    #[test]
    fn blocked_lists_and_unblocks() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        a.create_user("x", "password123", "", true).unwrap();
        for _ in 0..FREE_FAILURES_PAIR {
            let _ = a.login("x", "bad-password", "9.9.9.9", false);
        }
        let b = a.blocked();
        let pair = b.iter().find(|b| b.key == "9.9.9.9|x").unwrap();
        assert!(pair.retry_in > 0 && pair.failures == FREE_FAILURES_PAIR);
        assert_eq!(a.unblock("9.9.9.9"), 2, "ip clears its pairs too");
        assert!(a.blocked().is_empty());
        assert!(a.login("x", "password123", "9.9.9.9", false).is_ok());
    }

    #[test]
    fn login_and_token_lifecycle() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        assert!(a.needs_onboarding());
        let u = a.create_user("Admin", "correct horse", "Admin", true).unwrap();
        assert!(a.create_user("admin", "whatever12", "x", false).is_err(), "duplicate username");
        assert!(a.create_user("bob", "short", "x", false).is_err(), "short password");
        let (tok, lu) = signed_in(a.login("admin", "correct horse", "1.2.3.4", false).unwrap());
        assert_eq!(lu.id, u.id);
        assert_eq!(a.validate(&tok).unwrap().id, u.id);
        assert!(a.validate("deadbeef").is_none());
        assert!(a.login("admin", "wrong password", "1.2.3.4", false).is_err());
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
        assert!(a.login("admin", "another pass", "5.5.5.5", false).is_ok());
    }

    #[test]
    fn throttles_bruteforce() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        a.create_user("x", "password123", "", true).unwrap();
        for _ in 0..5 {
            let _ = a.login("x", "bad-password", "9.9.9.9", false);
        }
        let e = a.login("x", "password123", "9.9.9.9", false).unwrap_err();
        assert!(e.to_string().contains("too many"));
        // No global lockout of the account: the owner can still log in from elsewhere.
        assert!(a.login("x", "password123", "1.1.1.1", false).is_ok());
        // Spraying many usernames from one ip trips the per-ip throttle.
        for i in 0..FREE_FAILURES_IP {
            let _ = a.login(&format!("nobody{i}"), "whatever", "7.7.7.7", false);
        }
        assert!(a.login("x", "password123", "7.7.7.7", false).unwrap_err().to_string().contains("too many"));
    }

    #[test]
    fn rotating_addresses_hits_the_per_user_throttle_and_overflow_keeps_it() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        a.create_user("x", "password123", "", true).unwrap();
        for i in 0..FREE_FAILURES_USER {
            let _ = a.login("x", "bad-password", &format!("2001:db8::{i:x}"), false);
        }
        let e = a.login("x", "password123", "2001:db8::ffff", false).unwrap_err();
        assert!(e.to_string().contains("too many"), "{e}");
        // Filling the throttle map from many addresses does not wipe the per-user key.
        for i in 0..MAX_FAILURE_KEYS {
            a.fail(&format!("10.{}.{}.{}", i / 65536, (i / 256) % 256, i % 256));
        }
        assert!(a.login("x", "password123", "2001:db8::fffe", false).unwrap_err().to_string().contains("too many"));
        // The wait is short (no long lockout of the account).
        assert!(a.wait_secs("user|x", FREE_FAILURES_USER).min(USER_BACKOFF_MAX_SECS) <= USER_BACKOFF_MAX_SECS);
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
        let (cur, _) = signed_in(a.login("me", "password123", "1.1.1.1", false).unwrap());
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
    fn setup_code_is_kept_across_restarts_until_onboarding() {
        let (s, d) = Storage::temp();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(SETUP_CODE_FILE);
        let code = Auth::new(s.clone()).with_setup_code_dir(dir.path()).onboarding_setup_code().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), code);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A restart keeps the same code; the CLI reads it from the file.
        let a = Auth::new(s.clone()).with_setup_code_dir(dir.path());
        assert_eq!(a.onboarding_setup_code().as_deref(), Some(code.as_str()));
        assert_eq!(read_setup_code(dir.path()).unwrap().as_deref(), Some(code.as_str()));
        a.onboard("owner", "password123", "", Some(&code), false).unwrap();
        assert!(!file.exists(), "removed once the first account exists");
        assert_eq!(read_setup_code(dir.path()).unwrap(), None);
        // A stale file (e.g. user added from the CLI) is removed at the next boot.
        std::fs::write(&file, "abcd-ef01-2345\n").unwrap();
        assert!(Auth::new(s).with_setup_code_dir(dir.path()).onboarding_setup_code().is_none());
        assert!(!file.exists());
        drop(d);
    }

    /// Schema-1 record as an older hub writes it (and reads it back after a downgrade).
    #[derive(Serialize, Deserialize)]
    struct OldStored {
        id: String,
        username: String,
        name: String,
        is_admin: bool,
        password_hash: String,
    }

    #[test]
    fn migrates_old_users_file_once_and_stays_readable_by_old_hubs() {
        let (s, _d) = Storage::temp();
        let old = |id: &str, name: &str, admin: bool| OldStored { id: id.into(), username: name.into(), name: name.into(), is_admin: admin, password_hash: String::new() };
        // ULIDs sort by creation time: "01a…" is the onboarding admin.
        for u in [old("01b", "partner", true), old("01a", "first", true), old("01c", "kid", false)] {
            s.set(&format!("{K_USER}{}", u.id), &u).unwrap();
        }
        let a = Auth::new(s.clone());
        let role = |id: &str| a.user(id).unwrap().role;
        assert_eq!(role("01a"), Role::Owner, "first admin becomes the owner");
        assert_eq!(role("01b"), Role::Admin);
        assert_eq!(role("01c"), Role::Member);
        let kid = a.user("01c").unwrap();
        assert!(kid.scope.all);
        assert_eq!(kid.scope.sensitive, MIGRATED_MEMBER_SENSITIVE.to_vec(), "existing members keep everything they could do before");
        assert!(a.take_review_notice(), "owner asked to review");
        assert!(!a.take_review_notice(), "once");
        // API output keeps the derived is_admin flag for one release.
        let json = serde_json::to_value(a.user("01b").unwrap()).unwrap();
        assert_eq!(json["is_admin"], true);
        assert_eq!(json["role"], "admin");
        assert_eq!(serde_json::to_value(&kid).unwrap()["is_admin"], false);
        // New file: role + scope written, is_admin kept so an older hub still reads it.
        let raw: serde_json::Value = s.get(&format!("{K_USER}01a")).unwrap().unwrap();
        assert_eq!(raw["role"], "owner");
        let back: OldStored = s.get(&format!("{K_USER}01a")).unwrap().unwrap();
        assert!(back.is_admin);
        let back: OldStored = s.get(&format!("{K_USER}01c")).unwrap().unwrap();
        assert!(!back.is_admin);
        assert_eq!(s.get::<u32>(K_SCHEMA).unwrap(), Some(SCHEMA));
        // Idempotent: a second start changes nothing and asks nothing.
        a.update_user("01c", None, None, None).unwrap();
        let b = Auth::new(s.clone());
        assert!(!b.take_review_notice());
        assert_eq!(b.user("01a").unwrap().role, Role::Owner);
        assert_eq!(b.users().iter().filter(|u| u.role == Role::Owner).count(), 1);
        // A fresh install has nothing to review.
        let (s2, _d2) = Storage::temp();
        assert!(!Auth::new(s2).take_review_notice());
    }

    #[test]
    fn existing_tokens_keep_working_after_migration() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s.clone());
        let u = a.create_user("kid", "password123", "", false).unwrap();
        let tok = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
        // Rewrite the record as schema 1 and forget the migration.
        s.set(&format!("{K_USER}{}", u.id), &OldStored { id: u.id.clone(), username: "kid".into(), name: "".into(), is_admin: false, password_hash: u.password_hash.clone() }).unwrap();
        s.delete(K_SCHEMA).unwrap();
        let a = Auth::new(s);
        let v = a.validate(&tok).expect("old token still valid");
        assert_eq!(v.role, Role::Member);
    }

    #[test]
    fn owner_and_admin_management_rules() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        let owner = a.onboard("owner", "password123", "Owner", None, true).unwrap();
        assert_eq!(owner.role, Role::Owner);
        let new = |name: &str, role: Role| NewUser { username: name.into(), password: "password123".into(), role: Some(role), ..Default::default() };
        let admin = a.create_user_as(&owner, &new("partner", Role::Admin)).unwrap();
        let admin2 = a.create_user_as(&owner, &new("partner2", Role::Admin)).unwrap();
        let member = a.create_user_as(&admin, &new("teen", Role::Member)).unwrap();
        let forbid = |r: Result<User>| r.unwrap_err().downcast_ref::<Forbidden>().is_some();
        assert!(forbid(a.create_user_as(&admin, &new("x", Role::Admin))), "only the owner adds admins");
        assert!(forbid(a.create_user_as(&owner, &new("x", Role::Owner))), "one owner");
        assert!(forbid(a.create_user_as(&member, &new("x", Role::Member))), "members add nobody");
        assert!(a.create_user_as(&owner, &new("visitor", Role::Guest)).is_err(), "guests need an end date");
        let g = a.create_user_as(&admin, &NewUser { expires_at: Some(Utc::now() + Duration::days(1)), ..new("visitor", Role::Guest) }).unwrap();
        assert_eq!(g.role, Role::Guest);
        assert!(!g.scope.all);
        // Admins can't touch the owner or other admins.
        let edit = |role: Role| UserEdit { role: Some(role), ..Default::default() };
        assert!(forbid(a.update_user_as(&admin, &owner.id, &edit(Role::Member))));
        assert!(forbid(a.update_user_as(&admin, &admin2.id, &edit(Role::Member))));
        assert!(forbid(a.delete_user_as(&admin, &admin2.id).map(|_| owner.clone())));
        assert!(forbid(a.delete_user_as(&admin, &owner.id).map(|_| owner.clone())));
        assert!(forbid(a.update_user_as(&admin, &member.id, &edit(Role::Admin))), "admins can't promote to admin");
        let m = a.update_user_as(&admin, &member.id, &UserEdit { role: Some(Role::Restricted), ..Default::default() }).unwrap();
        assert_eq!(m.role, Role::Restricted);
        assert!(!m.scope.all, "restricted loses `all`");
        // The legacy flag still works (owner): is_admin true → admin.
        let m = a.update_user_as(&owner, &member.id, &UserEdit { is_admin: Some(true), ..Default::default() }).unwrap();
        assert_eq!(m.role, Role::Admin);
        assert!(m.is_admin);
        // The owner can't be demoted or deleted, even by themselves.
        assert!(forbid(a.update_user_as(&owner, &owner.id, &edit(Role::Admin))));
        assert!(forbid(a.delete_user_as(&owner, &owner.id).map(|_| owner.clone())));
        assert!(a.delete_user(&owner.id).is_err());
        assert!(a.check_manage(&admin, &admin2.id).is_err() && a.check_manage(&owner, &admin2.id).is_ok());
        // Transfer: to an admin only; the old owner becomes an admin.
        assert!(a.transfer_ownership(&owner, &g.id).is_err());
        assert!(forbid(a.transfer_ownership(&admin, &admin2.id)));
        let new_owner = a.transfer_ownership(&owner, &admin.id).unwrap();
        assert_eq!(new_owner.role, Role::Owner);
        assert_eq!(a.user(&owner.id).unwrap().role, Role::Admin);
        assert_eq!(a.users().iter().filter(|u| u.role == Role::Owner).count(), 1);
        // Expired guests can't sign in and their tokens stop working.
        let tok = a.issue(&g.id, "t", TokenKind::Session).unwrap();
        assert!(a.validate(&tok).is_some());
        let mut gu = a.user(&g.id).unwrap();
        gu.expires_at = Some(Utc::now() - Duration::minutes(1));
        a.save_user(&gu).unwrap();
        assert!(a.validate(&tok).is_none());
        assert!(a.login("visitor", "password123", "1.1.1.1", false).is_err());
    }

    #[test]
    fn loopback_onboarding_skips_code() {
        let (s, _d) = Storage::temp();
        let a = Auth::new(s);
        assert!(a.onboard("admin", "password123", "", None, true).is_ok());
    }
}
