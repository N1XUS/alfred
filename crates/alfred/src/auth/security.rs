//! Hub security settings and the phase-3 pieces built on them (design
//! `docs/design/user-roles.md` §12 phase 3):
//!
//! - **Step-up from away**: a sensitive action (unlock, disarm, open the garage / gate /
//!   an entry door, open a valve) arriving through the remote-access relay needs a
//!   second factor entered within the last few minutes (default 5) on that session:
//!   the password, or a code from the authenticator app. Remembered per session token
//!   (as its sha256), in memory only.
//! - **Temporary grants** on a user's scope, removed by a timer when they end.
//! - **Guest cleanup**: expired guest accounts are deleted after a grace period.
//! - **History windows** per role (restricted / guest required, member optional).

use super::audit::{kind, AccessEntry, Outcome};
use super::perm::{temp_sensitive_ok, TempGrant, TempKind};
use super::{forbidden, hash_token, may_manage, Auth, Refused, Role, User, FREE_FAILURES_PAIR};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const K_SECURITY: &str = "auth/security";
/// Longest a temporary grant may run.
pub const MAX_GRANT_DAYS: i64 = 30;
/// Restricted users / guests: temporary sensitive grants end within a day.
pub const MAX_RESTRICTED_SENSITIVE_HOURS: i64 = 24;
/// Most temporary grants per user.
const MAX_GRANTS: usize = 20;

/// History / logbook look-back per role, in hours (`None`: unlimited). Owners and
/// admins are never limited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryWindows {
    #[serde(default)]
    pub member: Option<u32>,
    #[serde(default = "day")]
    pub restricted: u32,
    #[serde(default = "day")]
    pub guest: u32,
}

fn day() -> u32 {
    24
}

impl Default for HistoryWindows {
    fn default() -> Self {
        HistoryWindows { member: None, restricted: 24, guest: 24 }
    }
}

/// Per-hub security settings (Settings › Security, admins).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecuritySettings {
    /// Sensitive actions from away need a fresh password / code.
    #[serde(default = "yes")]
    pub step_up: bool,
    /// How long a step-up stays fresh (minutes).
    #[serde(default = "five")]
    pub step_up_minutes: u32,
    /// Access log retention (days).
    #[serde(default = "ninety")]
    pub audit_days: u32,
    #[serde(default)]
    pub history_hours: HistoryWindows,
    /// Expired guest accounts are deleted this many days after they ended.
    #[serde(default = "seven")]
    pub guest_cleanup_days: u32,
}

fn yes() -> bool {
    true
}
fn five() -> u32 {
    5
}
fn ninety() -> u32 {
    super::audit::DEFAULT_DAYS
}
fn seven() -> u32 {
    7
}

impl Default for SecuritySettings {
    fn default() -> Self {
        SecuritySettings { step_up: true, step_up_minutes: 5, audit_days: ninety(), history_hours: HistoryWindows::default(), guest_cleanup_days: 7 }
    }
}

impl SecuritySettings {
    fn validate(&self) -> Result<()> {
        if !(1..=60).contains(&self.step_up_minutes) {
            bail!("step-up window: 1 to 60 minutes");
        }
        if !(7..=365).contains(&self.audit_days) {
            bail!("access log retention: 7 to 365 days");
        }
        if !(1..=90).contains(&self.guest_cleanup_days) {
            bail!("guest cleanup: 1 to 90 days after the account ended");
        }
        let h = &self.history_hours;
        // Restricted users / guests always have a window (at most 30 days); members may be unlimited.
        if !(1..=720).contains(&h.restricted) || !(1..=720).contains(&h.guest) {
            bail!("history for restricted users and guests: 1 to 720 hours");
        }
        if h.member.is_some_and(|m| !(1..=8760).contains(&m)) {
            bail!("history for members: 1 to 8760 hours, or unlimited");
        }
        Ok(())
    }
}

/// A new temporary grant (`POST /api/users/{id}/grants`).
#[derive(Debug, Clone, Deserialize)]
pub struct NewGrant {
    pub kind: TempKind,
    pub value: String,
    /// End time; or `hours` from now.
    pub expires_at: Option<DateTime<Utc>>,
    pub hours: Option<f64>,
    #[serde(default)]
    pub note: String,
}

/// Why a step-up attempt failed.
#[derive(Debug)]
pub struct StepUpFailed(pub String);

impl std::fmt::Display for StepUpFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StepUpFailed {}

/// Why [`Auth::reauthenticate`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reauth {
    /// Too many wrong attempts; seconds to wait.
    Throttled(i64),
    /// Password or (with two-factor on) code missing.
    Incomplete,
    /// Wrong password or code (which one is not said).
    Mismatch,
}

impl Auth {
    pub(super) fn load_security(&self) {
        let s: SecuritySettings = self.storage.get(K_SECURITY).ok().flatten().unwrap_or_default();
        self.audit.set_retention_days(s.audit_days);
        *self.security.write() = s;
    }

    pub fn security(&self) -> SecuritySettings {
        self.security.read().clone()
    }

    pub fn set_security(&self, s: SecuritySettings) -> Result<SecuritySettings> {
        s.validate()?;
        self.storage.set(K_SECURITY, &s)?;
        self.audit.set_retention_days(s.audit_days);
        *self.security.write() = s.clone();
        Ok(s)
    }

    /// How far back `role` may read history / logbook (`None`: unlimited).
    pub fn history_window(&self, role: Role) -> Option<Duration> {
        let h = self.security.read().history_hours.clone();
        let hours = match role {
            Role::Owner | Role::Admin => None,
            Role::Member => h.member,
            Role::Restricted => Some(h.restricted),
            Role::Guest => Some(h.guest),
        };
        hours.map(|h| Duration::hours(h as i64))
    }

    // ------------------------------------------------------------ step-up

    /// Until when the step-up of this session is fresh (`None`: not verified / stale).
    pub fn step_up_until(&self, token: &str) -> Option<DateTime<Utc>> {
        let window = Duration::minutes(self.security.read().step_up_minutes as i64);
        let at = *self.step_ups.lock().get(&hash_token(token))?;
        let until = at + window;
        (until > Utc::now()).then_some(until)
    }

    /// The session has a fresh step-up.
    pub fn step_up_fresh(&self, token: &str) -> bool {
        self.step_up_until(token).is_some()
    }

    /// The user behind `challenge` (a pending two-factor sign-in), for the access log.
    pub fn challenge_user(&self, challenge: &str) -> Option<String> {
        self.challenges.lock().get(&hash_token(challenge)).map(|c| c.user_id.clone())
    }

    /// Verify a second factor for the session `token` of `user_id`: the account
    /// password, or (two-factor on) a current authenticator code. Throttled per user
    /// like sign-in. Returns until when it stays fresh.
    pub fn step_up(&self, user_id: &str, token: &str, password: Option<&str>, code: Option<&str>, client: &str) -> Result<DateTime<Utc>> {
        let throttle = format!("stepup|{user_id}");
        let wait = self.wait_secs(&throttle, FREE_FAILURES_PAIR);
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let ok = match (password.filter(|p| !p.is_empty()), code.map(str::trim).filter(|c| !c.is_empty())) {
            (Some(p), _) => {
                let attempt = self.begin_attempt(&[&throttle, client], true).map_err(Refused::into_error)?;
                let ok = attempt.verify(&u.password_hash, p);
                if ok {
                    attempt.succeeded(&[&throttle]);
                }
                ok
            }
            (None, Some(c)) => {
                if u.totp.is_none() {
                    bail!("two-factor sign-in is off for this account: enter your password");
                }
                let attempt = self.begin_attempt(&[&throttle, client], false).map_err(Refused::into_error)?;
                // Six-digit app codes only (recovery codes are for signing in without the phone).
                let ok = c.len() == 6 && c.chars().all(|d| d.is_ascii_digit()) && self.check_second_factor(user_id, c)?;
                if ok {
                    attempt.succeeded(&[&throttle]);
                }
                ok
            }
            (None, None) => bail!("enter your password or a code from your authenticator app"),
        };
        if !ok {
            return Err(anyhow::Error::new(StepUpFailed("that didn't match; try again".into())));
        }
        let now = Utc::now();
        let mut m = self.step_ups.lock();
        if m.len() > 1000 {
            m.retain(|_, at| now - *at < Duration::hours(1));
        }
        m.insert(hash_token(token), now);
        Ok(now + Duration::minutes(self.security.read().step_up_minutes as i64))
    }

    /// Re-check the signed-in user's own password before an account change
    /// (password, two-factor off). Throttled per user like step-up, so a stolen
    /// session cannot be used to guess the password.
    pub fn verify_own_password(&self, user_id: &str, password: &str, client: &str) -> Result<()> {
        let throttle = format!("stepup|{user_id}");
        let wait = self.wait_secs(&throttle, FREE_FAILURES_PAIR);
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let attempt = self.begin_attempt(&[&throttle, client], true).map_err(Refused::into_error)?;
        if !attempt.verify(&u.password_hash, password) {
            bail!("wrong password");
        }
        attempt.succeeded(&[&throttle]);
        Ok(())
    }

    /// Full re-entry before the owner's terminal is turned on or opened: the password and,
    /// with two-factor on, also a current authenticator code. An earlier step-up does not
    /// count. Same throttle as step-up; it is cleared only when everything matched, so a
    /// known password does not buy free guesses at the code.
    pub fn reauthenticate(&self, user_id: &str, password: &str, code: &str, client: &str) -> std::result::Result<(), Reauth> {
        let throttle = format!("stepup|{user_id}");
        let wait = self.wait_secs(&throttle, FREE_FAILURES_PAIR);
        if wait > 0 {
            return Err(Reauth::Throttled(wait));
        }
        let u = self.user(user_id).ok_or(Reauth::Mismatch)?;
        let code = code.trim();
        if password.is_empty() || (u.totp.is_some() && code.is_empty()) {
            return Err(Reauth::Incomplete);
        }
        let attempt = self.begin_attempt(&[&throttle, client], true).map_err(|r| match r {
            // Every password-hashing slot is in use: answered like a short wait.
            Refused::Busy => Reauth::Throttled(1),
            Refused::Wait(w) => Reauth::Throttled(w),
        })?;
        let password_ok = attempt.verify(&u.password_hash, password);
        // Six-digit app codes only, each accepted once; not used up by a wrong password.
        let ok = password_ok
            && (u.totp.is_none() || (code.len() == 6 && code.bytes().all(|d| d.is_ascii_digit()) && self.check_second_factor(user_id, code).unwrap_or(false)));
        if !ok {
            return Err(Reauth::Mismatch);
        }
        attempt.succeeded(&[&throttle]);
        Ok(())
    }

    /// Re-check a current authenticator code (new recovery codes), throttled per user.
    pub fn verify_own_code(&self, user_id: &str, code: &str, client: &str) -> Result<()> {
        let throttle = format!("stepup|{user_id}");
        let wait = self.wait_secs(&throttle, FREE_FAILURES_PAIR);
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let digits = code.trim();
        let attempt = self.begin_attempt(&[&throttle, client], false).map_err(Refused::into_error)?;
        if digits.len() != 6 || !self.check_second_factor(user_id, digits)? {
            bail!("invalid code");
        }
        attempt.succeeded(&[&throttle]);
        Ok(())
    }

    /// A session that just proved the password (sign-in) starts with a fresh step-up.
    pub(crate) fn mark_step_up(&self, token: &str) {
        let now = Utc::now();
        let mut m = self.step_ups.lock();
        if m.len() > 1000 {
            m.retain(|_, at| now - *at < Duration::hours(1));
        }
        m.insert(hash_token(token), now);
    }

    /// Test hook: pretend the session's step-up happened `mins` minutes earlier.
    #[cfg(test)]
    pub fn backdate_step_up(&self, token: &str, mins: i64) {
        if let Some(at) = self.step_ups.lock().get_mut(&hash_token(token)) {
            *at -= Duration::minutes(mins);
        }
    }

    // ------------------------------------------------------------ temporary grants

    /// Give `user_id` a temporary grant on behalf of an admin.
    pub fn add_grant(&self, actor: &User, user_id: &str, req: &NewGrant) -> Result<(User, TempGrant)> {
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        if !actor.role.is_admin() || !may_manage(actor, &u) {
            return Err(forbidden("only an admin can give temporary access"));
        }
        if u.role.is_admin() {
            bail!("{} is an admin and can already do everything", u.display_name());
        }
        if u.expired() {
            bail!("this account has ended");
        }
        let now = Utc::now();
        let expires_at = match (req.expires_at, req.hours) {
            (Some(e), _) => e,
            (None, Some(h)) if h > 0.0 => now + Duration::minutes((h * 60.0).round() as i64),
            _ => bail!("choose when the access ends (expires_at or hours)"),
        };
        if expires_at <= now {
            bail!("the end time is in the past");
        }
        if expires_at > now + Duration::days(MAX_GRANT_DAYS) + Duration::minutes(5) {
            bail!("temporary access lasts at most {MAX_GRANT_DAYS} days");
        }
        let value = req.value.trim().to_owned();
        if value.is_empty() {
            bail!("choose a room or device");
        }
        match req.kind {
            TempKind::Area => {
                if !value.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c)) {
                    bail!("not a room id: {value}");
                }
            }
            TempKind::Entity => {
                if crate::core::split_entity_id(&value).is_none() {
                    bail!("not a device id: {value} (use e.g. light.kitchen or light.*)");
                }
            }
            TempKind::Sensitive => {
                if !temp_sensitive_ok(u.role, &value) {
                    bail!("restricted users and guests can only get sensitive access to one device (e.g. cover.garage)");
                }
                if u.role <= Role::Restricted && expires_at > now + Duration::hours(MAX_RESTRICTED_SENSITIVE_HOURS) + Duration::minutes(5) {
                    bail!("for restricted users and guests, unlock / open access lasts at most {MAX_RESTRICTED_SENSITIVE_HOURS} hours");
                }
            }
        }
        if let Some(e) = u.expires_at.filter(|e| *e < expires_at) {
            bail!("the access would outlast the account (ends {})", e.format("%Y-%m-%d %H:%M UTC"));
        }
        u.scope.temporary.retain(|g| g.active_at(now));
        if u.scope.temporary.len() >= MAX_GRANTS {
            bail!("at most {MAX_GRANTS} temporary grants per person; remove some first");
        }
        let g = TempGrant {
            id: ulid::Ulid::new().to_string().to_lowercase(),
            kind: req.kind,
            value,
            expires_at,
            note: req.note.trim().chars().take(120).collect(),
            created_by: Some(actor.id.clone()),
            created_at: Some(now),
        };
        u.scope.temporary.push(g.clone());
        self.save_user(&u)?;
        self.grants_changed.notify_one();
        Ok((u, g))
    }

    /// Remove a temporary grant early. Returns the user and the removed grant.
    pub fn remove_grant(&self, actor: &User, user_id: &str, grant_id: &str) -> Result<(User, TempGrant)> {
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        if !actor.role.is_admin() || !may_manage(actor, &u) {
            return Err(forbidden("only an admin can change temporary access"));
        }
        let i = u.scope.temporary.iter().position(|g| g.id == grant_id).ok_or_else(|| anyhow!("grant not found"))?;
        let g = u.scope.temporary.remove(i);
        self.save_user(&u)?;
        self.grants_changed.notify_one();
        Ok((u, g))
    }

    /// Remove grants that ended by `now` from every user (audited). Returns how many.
    pub fn expire_grants(&self, now: DateTime<Utc>) -> usize {
        let _g = self.create_lock.lock();
        let mut n = 0;
        for mut u in self.users() {
            if !u.scope.temporary.iter().any(|g| !g.active_at(now)) {
                continue;
            }
            let (ended, kept): (Vec<TempGrant>, Vec<TempGrant>) = u.scope.temporary.drain(..).partition(|g| !g.active_at(now));
            u.scope.temporary = kept;
            if let Err(e) = self.save_user(&u) {
                tracing::warn!("removing ended temporary access of {}: {e:#}", u.username);
                continue;
            }
            for g in ended {
                n += 1;
                self.audit
                    .record(AccessEntry::new(kind::GRANT_EXPIRED, Outcome::Ok).system().target(u.display_name()).target_id(&u.id).action(grant_label(&g)));
            }
        }
        n
    }

    /// When the next temporary grant ends (any user).
    pub fn next_grant_end(&self) -> Option<DateTime<Utc>> {
        self.users().iter().flat_map(|u| u.scope.temporary.iter().map(|g| g.expires_at)).min()
    }

    // ------------------------------------------------------------ guest cleanup

    /// Delete guest accounts that ended more than the grace period ago, with their
    /// links and sessions (audited). Returns how many.
    pub fn cleanup_guests(&self, now: DateTime<Utc>) -> usize {
        let grace = Duration::days(self.security.read().guest_cleanup_days as i64);
        let mut n = 0;
        for u in self.users() {
            if u.role != Role::Guest || u.expires_at.is_none_or(|e| e + grace > now) {
                continue;
            }
            match self.delete_user(&u.id) {
                Ok(()) => {
                    n += 1;
                    self.audit.record(
                        AccessEntry::new(kind::GUEST_CLEANUP, Outcome::Ok)
                            .system()
                            .target(u.display_name())
                            .target_id(&u.id)
                            .action(format!("ended {}", u.expires_at.map(|e| e.format("%Y-%m-%d").to_string()).unwrap_or_default())),
                    );
                    tracing::info!("guest account {} removed ({} days after it ended)", u.username, grace.num_days());
                }
                Err(e) => tracing::warn!("removing expired guest {}: {e:#}", u.username),
            }
        }
        n
    }

    // ------------------------------------------------------------ background

    /// Background work: write the access log in batches (every 15 s), prune it and
    /// remove expired guests (hourly), and end temporary grants on time (a timer that
    /// sleeps until the next end, woken when grants change).
    pub fn start(self: &Arc<Self>) {
        let a = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
            let mut n: u32 = 0;
            loop {
                tick.tick().await;
                if n % 240 == 0 {
                    let a2 = a.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        a2.audit.prune();
                        a2.cleanup_guests(Utc::now());
                    })
                    .await;
                }
                n = n.wrapping_add(1);
                let a2 = a.clone();
                let _ = tokio::task::spawn_blocking(move || a2.audit.flush()).await;
            }
        });
        let a = self.clone();
        tokio::spawn(async move {
            loop {
                let a2 = a.clone();
                let next = tokio::task::spawn_blocking(move || {
                    a2.expire_grants(Utc::now());
                    a2.next_grant_end()
                })
                .await
                .ok()
                .flatten();
                // Sleep until the next end (at most an hour: clock changes), or until grants change.
                let wait = next
                    .map_or(std::time::Duration::from_secs(3600), |t| (t - Utc::now()).to_std().unwrap_or_default().min(std::time::Duration::from_secs(3600)));
                tokio::select! {
                    _ = tokio::time::sleep(wait + std::time::Duration::from_millis(50)) => {}
                    _ = a.grants_changed.notified() => {}
                }
            }
        });
    }
}

/// Short description of a grant for the log: `sensitive lock.front`, `area kitchen`.
pub fn grant_label(g: &TempGrant) -> String {
    let k = match g.kind {
        TempKind::Area => "room",
        TempKind::Entity => "device",
        TempKind::Sensitive => "unlock/open",
    };
    format!("{k} {} until {}", g.value, g.expires_at.format("%Y-%m-%dT%H:%MZ"))
}

#[cfg(test)]
mod tests;
