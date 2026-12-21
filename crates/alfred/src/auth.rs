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

mod login;
mod mfa;
mod onboarding;
mod passwords;
mod tokens;
mod users;

pub use login::{ip_in_networks, Blocked, Login};
use login::{Refused, FREE_FAILURES_IP, FREE_FAILURES_PAIR};
use mfa::{Challenge, MFA_CHALLENGE_SECS};
pub use onboarding::{read_setup_code, SETUP_CODE_FILE};
use passwords::{argon, ct_eq, hash_token, HashPermit, DUMMY_HASH};
pub use passwords::{random_token, HashBusy, MAX_PARALLEL_HASHES};
pub use tokens::{TokenGrant, TokenInfo, TokenKind};
pub(crate) use users::may_manage;
use users::{forbidden, Stored};
pub use users::{Forbidden, NewUser, User, UserEdit};

const K_USER: &str = "auth/users/";
const K_TOKEN: &str = "auth/tokens/";
const K_TRUSTED_NETS: &str = "auth/trusted_networks";
/// Used OAuth refresh tokens (sha256 → family, when used), to spot a stolen one replayed.
const K_USED_REFRESH: &str = "auth/used_refresh/";
const SESSION_DAYS: i64 = 30;

pub struct Auth {
    storage: Storage,
    /// Failed login attempts per key (`ip` or `ip|username`) → (count, last failure).
    failures: Mutex<HashMap<String, (u32, DateTime<Utc>)>>,
    /// Password / PIN hashing slots in use (see [`passwords::MAX_PARALLEL_HASHES`]).
    hashing: std::sync::atomic::AtomicUsize,
    /// Throttle last_used writes.
    last_touch: Mutex<HashMap<String, DateTime<Utc>>>,
    /// Serializes user creation (first-admin onboarding must happen exactly once).
    create_lock: Mutex<()>,
    /// Serializes OAuth refresh-token use (one refresh per token, see [`Auth::claim_refresh`]).
    refresh_lock: Mutex<()>,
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
    /// Signalled on every user change and token revocation ([`Auth::changes`]).
    changes: tokio::sync::watch::Sender<()>,
    /// Wakes the temporary-grant expiry timer when grants change.
    grants_changed: tokio::sync::Notify,
    /// A backup is being restored before onboarding: onboarding is refused meanwhile.
    restoring: std::sync::atomic::AtomicBool,
}

const K_SCHEMA: &str = "auth/schema";
const SCHEMA: u32 = 2;
/// Sensitive domains existing members keep after the upgrade (design decision Q2).
pub const MIGRATED_MEMBER_SENSITIVE: [&str; 8] = ["lock", "alarm_control_panel", "cover", "valve", "siren", "camera", "person", "device_tracker"];

impl Auth {
    pub fn new(storage: Storage) -> Self {
        let a = Self {
            failures: Mutex::new(HashMap::new()),
            hashing: Default::default(),
            last_touch: Mutex::new(HashMap::new()),
            create_lock: Mutex::new(()),
            refresh_lock: Mutex::new(()),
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
            changes: tokio::sync::watch::Sender::new(()),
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
        self.changes.send_replace(());
    }

    /// Wakes after every user change (password, role, deletion …) and token revocation, so
    /// what depends on a sign-in can end at once (the owner's terminal).
    pub fn changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.changes.subscribe()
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
}

#[cfg(test)]
mod tests;
