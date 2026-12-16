//! Member invites: an admin creates a link instead of typing a password for someone.
//!
//! An invite names the role the new account gets (member, or admin: owner only, like
//! creating an admin), an optional display name and an expiry (default
//! [`DEFAULT_DAYS`], at most [`MAX_DAYS`]). The link carries a random code (256 bits)
//! stored only as its sha256, next to the role, expiry and creator. The invited person
//! opens the link, picks a username and password (the onboarding rules) and optionally
//! the UI language, and is signed in. Codes are single-use, expire, and can be revoked.
//! Accept attempts with unknown codes are throttled per client address with the login
//! backoff. At acceptance the creator must still exist and still be allowed to create
//! that role, so a demoted or removed admin's open invites stop working.

use super::{ct_eq, forbidden, hash_token, random_token, Auth, NewUser, Role, TokenKind, User, FREE_FAILURES_IP};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

const K_INVITE: &str = "auth/invites/";
/// Expiry when the admin does not pick one.
pub const DEFAULT_DAYS: i64 = 7;
/// Longest an invite may stay open.
pub const MAX_DAYS: i64 = 30;
/// Most open invites at once.
const MAX_INVITES: usize = 50;

/// A stored invite. The code hash never leaves the hub.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invite {
    pub id: String,
    /// Display name for the new account ("" = the username they pick).
    #[serde(default)]
    pub name: String,
    pub role: Role,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    /// User id of the admin who created it.
    pub created_by: String,
    #[serde(default, skip_serializing)]
    code_hash: String,
}

/// Stored form (the hash is persisted, unlike the API view).
#[derive(Serialize, Deserialize)]
struct StoredInvite {
    #[serde(flatten)]
    invite: Invite,
    code_hash: String,
}

/// `POST /api/invites`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewInvite {
    /// `member` (default) or `admin` (owner only).
    pub role: Option<Role>,
    #[serde(default)]
    pub name: String,
    /// Days until it expires: 1 to [`MAX_DAYS`], default [`DEFAULT_DAYS`].
    pub days: Option<i64>,
}

/// `POST /api/invites/accept`.
#[derive(Debug, Clone, Deserialize)]
pub struct AcceptInvite {
    pub code: String,
    pub username: String,
    pub password: String,
    /// UI language of the new account (one of the shipped locales); omitted: follow the hub.
    pub language: Option<String>,
}

/// An accepted invite: the new account and its first session.
#[derive(Debug)]
pub struct Accepted {
    pub token: String,
    pub user: User,
    pub invite: Invite,
}

/// "invalid, expired or revoked" (one answer for all three: a stranger learns nothing).
fn invalid() -> anyhow::Error {
    crate::i18n::error(Msg::new("invites.error.invalid"))
}

impl Auth {
    fn invites_raw(&self) -> Vec<Invite> {
        self.storage.scan::<StoredInvite>(K_INVITE).unwrap_or_default().into_iter().map(|(_, s)| Invite { code_hash: s.code_hash, ..s.invite }).collect()
    }

    fn save_invite(&self, i: &Invite) -> Result<()> {
        self.storage.set(&format!("{K_INVITE}{}", i.id), &StoredInvite { code_hash: i.code_hash.clone(), invite: i.clone() })
    }

    fn delete_invite(&self, id: &str) -> Result<()> {
        self.storage.delete(&format!("{K_INVITE}{id}")).map(|_| ())
    }

    /// May `creator` (still) hand out an account with `role`?
    fn may_invite(creator: &User, role: Role) -> bool {
        !creator.expired()
            && match role {
                Role::Member => creator.role.is_admin(),
                Role::Admin => creator.role == Role::Owner,
                _ => false,
            }
    }

    /// Open invites, newest first. Expired ones are removed.
    pub fn invites(&self) -> Vec<Invite> {
        let now = Utc::now();
        let mut out = vec![];
        for i in self.invites_raw() {
            if i.expires_at <= now {
                let _ = self.delete_invite(&i.id);
                continue;
            }
            out.push(i);
        }
        out.sort_by_key(|i| std::cmp::Reverse(i.created_at));
        out
    }

    /// Create an invite on behalf of an admin. Returns the code (shown once; only its
    /// hash is stored) and the invite.
    pub fn create_invite(&self, actor: &User, req: &NewInvite) -> Result<(String, Invite)> {
        if !actor.role.is_admin() {
            return Err(forbidden("only an admin can invite people"));
        }
        let role = req.role.unwrap_or(Role::Member);
        match role {
            Role::Member => {}
            Role::Admin if actor.role == Role::Owner => {}
            Role::Admin => return Err(forbidden("only the owner can invite admins")),
            _ => bail!("invites are for members and admins; use a guest link for visitors"),
        }
        let days = req.days.unwrap_or(DEFAULT_DAYS);
        if !(1..=MAX_DAYS).contains(&days) {
            bail!("an invite lasts 1 to {MAX_DAYS} days");
        }
        let name = req.name.trim();
        if name.chars().count() > 100 {
            bail!("the name is too long");
        }
        if self.invites().len() >= MAX_INVITES {
            bail!("too many open invites; revoke some first");
        }
        let now = Utc::now();
        let code = random_token();
        let invite = Invite {
            id: ulid::Ulid::new().to_string().to_lowercase(),
            name: name.to_owned(),
            role,
            expires_at: now + Duration::days(days),
            created_at: now,
            created_by: actor.id.clone(),
            code_hash: hash_token(&code),
        };
        self.save_invite(&invite)?;
        tracing::info!("invite {} ({}) created by {} until {}", invite.id, role.as_str(), actor.username, invite.expires_at);
        Ok((code, invite))
    }

    /// Revoke an open invite. Returns false when unknown.
    pub fn revoke_invite(&self, actor: &User, id: &str) -> Result<Option<Invite>> {
        if !actor.role.is_admin() {
            return Err(forbidden("only an admin can revoke invites"));
        }
        let _g = self.create_lock.lock();
        let Some(i) = self.invites_raw().into_iter().find(|i| i.id == id) else { return Ok(None) };
        if i.role == Role::Admin && actor.role != Role::Owner {
            return Err(forbidden("only the owner can revoke an admin invite"));
        }
        self.delete_invite(id)?;
        tracing::info!("invite {id} revoked by {}", actor.username);
        Ok(Some(i))
    }

    /// Invites of a removed user go with them.
    pub(super) fn drop_invites_of(&self, user_id: &str) {
        for i in self.invites_raw() {
            if i.created_by == user_id {
                let _ = self.delete_invite(&i.id);
            }
        }
    }

    /// The open invite a code belongs to, throttled per client address like
    /// [`Self::accept_invite`] (the accept page shows the role and name first).
    pub fn check_invite(&self, code: &str, client: &str) -> Result<Invite> {
        let ip_key = format!("invite:{client}");
        let wait = self.wait_secs(&ip_key, FREE_FAILURES_IP);
        if wait > 0 {
            return Err(crate::i18n::error(Msg::new("invites.error.too_many").p("s", wait)));
        }
        self.find_invite(code).inspect_err(|_| self.fail(&ip_key))
    }

    /// The open invite of a code whose creator may still hand out its role.
    fn find_invite(&self, code: &str) -> Result<Invite> {
        let code = code.trim();
        if code.is_empty() || code.len() > 128 {
            return Err(invalid());
        }
        let h = hash_token(code);
        let i = self.invites_raw().into_iter().find(|i| ct_eq(i.code_hash.as_bytes(), h.as_bytes())).ok_or_else(invalid)?;
        if i.expires_at <= Utc::now() {
            return Err(invalid());
        }
        if !self.user(&i.created_by).is_some_and(|c| Self::may_invite(&c, i.role)) {
            return Err(invalid());
        }
        Ok(i)
    }

    /// Accept an invite from `client`: create the account (username / password rules of
    /// onboarding), set its language, consume the invite and open a session. Unknown
    /// codes are throttled per client address; a bad username / password leaves the
    /// invite open so the person can fix it.
    pub fn accept_invite(&self, req: &AcceptInvite, client: &str) -> Result<Accepted> {
        let ip_key = format!("invite:{client}");
        let wait = self.wait_secs(&ip_key, FREE_FAILURES_IP);
        if wait > 0 {
            return Err(crate::i18n::error(Msg::new("invites.error.too_many").p("s", wait)));
        }
        let language = crate::i18n::normalize_opt(req.language.as_deref())?;
        if req.password.len() > 1024 {
            bail!("the password is too long");
        }
        // One lock with user creation: two tabs accepting the same code create one account.
        let _g = self.create_lock.lock();
        let invite = self.find_invite(&req.code).inspect_err(|_| self.fail(&ip_key))?;
        let mut user = self.create_user_unlocked(&NewUser {
            username: req.username.clone(),
            password: req.password.clone(),
            name: if invite.name.is_empty() { req.username.trim().to_owned() } else { invite.name.clone() },
            role: Some(invite.role),
            ..Default::default()
        })?;
        // Consumed before the session exists: a failure below leaves an account the admins
        // can see, never a reusable code.
        self.delete_invite(&invite.id)?;
        if language.is_some() {
            user.language = language;
            self.save_user(&user)?;
        }
        let token = self.issue(&user.id, "Invite", TokenKind::Session).map_err(|e| anyhow!("signing in: {e}"))?;
        tracing::info!("invite {} accepted by {} ({}) from {client}", invite.id, user.username, invite.role.as_str());
        Ok(Accepted { token, user, invite })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    fn auth() -> (Auth, User, User, tempfile::TempDir) {
        let (storage, dir) = Storage::temp();
        let a = Auth::new(storage);
        let owner = a
            .create_user_unlocked(&NewUser { username: "owner".into(), password: "password123".into(), role: Some(Role::Owner), ..Default::default() })
            .unwrap();
        let admin = a.create_user("admin", "password123", "Admin", true).unwrap();
        (a, owner, admin, dir)
    }

    fn accept(code: &str, username: &str) -> AcceptInvite {
        AcceptInvite { code: code.into(), username: username.into(), password: "password123".into(), language: None }
    }

    #[test]
    fn create_follows_role_rules_and_stores_only_a_hash() {
        let (a, owner, admin, _d) = auth();
        let member = a.create_user("bob", "password123", "Bob", false).unwrap();
        let req = |role| NewInvite { role: Some(role), name: "Ann".into(), days: None };
        let e = a.create_invite(&member, &req(Role::Member)).unwrap_err();
        assert!(e.downcast_ref::<crate::auth::Forbidden>().is_some(), "members can't invite: {e}");
        let e = a.create_invite(&admin, &req(Role::Admin)).unwrap_err();
        assert!(e.downcast_ref::<crate::auth::Forbidden>().is_some(), "admins can't invite admins: {e}");
        for r in [Role::Owner, Role::Guest, Role::Restricted] {
            assert!(a.create_invite(&owner, &req(r)).is_err(), "{r:?}");
        }
        assert!(a.create_invite(&admin, &NewInvite { days: Some(0), ..req(Role::Member) }).is_err());
        assert!(a.create_invite(&admin, &NewInvite { days: Some(31), ..req(Role::Member) }).is_err());
        let (code, inv) = a.create_invite(&admin, &req(Role::Member)).unwrap();
        assert!(code.len() >= 32, "≥ 128 bits");
        assert!((inv.expires_at - Utc::now() - Duration::days(DEFAULT_DAYS)).num_seconds().abs() < 5, "default 7 days");
        let (_, inv2) = a.create_invite(&owner, &req(Role::Admin)).unwrap();
        assert_eq!(inv2.role, Role::Admin);
        let raw = serde_json::to_string(&a.storage.get::<serde_json::Value>(&format!("{K_INVITE}{}", inv.id)).unwrap().unwrap()).unwrap();
        assert!(!raw.contains(&code) && raw.contains(&hash_token(&code)), "{raw}");
        let view = serde_json::to_string(&inv).unwrap();
        assert!(!view.contains("code_hash") && !view.contains(&hash_token(&code)), "{view}");
        assert_eq!(a.invites().len(), 2);
    }

    #[test]
    fn accept_creates_the_account_once_with_language() {
        let (a, _owner, admin, _d) = auth();
        let (code, inv) = a.create_invite(&admin, &NewInvite { name: "Ann".into(), ..Default::default() }).unwrap();
        // Bad input keeps the invite open.
        assert!(a.accept_invite(&AcceptInvite { password: "short".into(), ..accept(&code, "ann") }, "10.0.0.2").is_err());
        assert!(a.accept_invite(&accept(&code, "owner"), "10.0.0.2").unwrap_err().to_string().contains("taken"));
        assert!(a.accept_invite(&AcceptInvite { language: Some("xx-nope".into()), ..accept(&code, "ann") }, "10.0.0.2").is_err());
        let r = a.accept_invite(&AcceptInvite { language: Some("uk".into()), ..accept(&code, "Ann") }, "10.0.0.2").unwrap();
        assert_eq!((r.user.username.as_str(), r.user.name.as_str(), r.user.role, r.user.language.as_deref()), ("ann", "Ann", Role::Member, Some("uk")));
        assert_eq!(r.invite.id, inv.id);
        assert!(a.validate(&r.token).is_some(), "signed in");
        assert!(a.user(&r.user.id).unwrap().scope.all, "members see everything by default");
        // Single use.
        let e = a.accept_invite(&accept(&code, "ann2"), "10.0.0.2").unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).unwrap().key, "invites.error.invalid");
        assert!(a.invites().is_empty());
    }

    #[test]
    fn expired_revoked_and_orphaned_invites_fail() {
        let (a, owner, admin, _d) = auth();
        let (code, inv) = a.create_invite(&admin, &NewInvite::default()).unwrap();
        let mut i = a.invites_raw().into_iter().find(|x| x.id == inv.id).unwrap();
        i.expires_at = Utc::now() - Duration::seconds(1);
        a.save_invite(&i).unwrap();
        assert!(a.accept_invite(&accept(&code, "late"), "10.0.0.3").is_err(), "expired");
        assert!(a.invites().is_empty(), "expired ones are swept");
        // Revoke.
        let (code, inv) = a.create_invite(&admin, &NewInvite::default()).unwrap();
        let member = a.create_user("bob", "password123", "Bob", false).unwrap();
        assert!(a.revoke_invite(&member, &inv.id).is_err());
        assert!(a.revoke_invite(&admin, &inv.id).unwrap().is_some());
        assert!(a.revoke_invite(&admin, &inv.id).unwrap().is_none());
        assert!(a.accept_invite(&accept(&code, "nope"), "10.0.0.3").is_err(), "revoked");
        // Admin invites: only the owner revokes them; they die when the creator is no longer the owner.
        let (code, inv) = a.create_invite(&owner, &NewInvite { role: Some(Role::Admin), ..Default::default() }).unwrap();
        assert!(a.revoke_invite(&admin, &inv.id).is_err());
        a.transfer_ownership(&owner, &admin.id).unwrap();
        assert!(a.check_invite(&code, "10.0.0.4").is_err(), "creator demoted");
        // Member invites of a removed admin go with them.
        let (code, _) = a.create_invite(&admin, &NewInvite::default()).unwrap();
        assert!(a.check_invite(&code, "10.0.0.4").is_ok());
        let new_owner = a.user(&admin.id).unwrap();
        let old = a.user(&owner.id).unwrap();
        let (code2, _) = a.create_invite(&old, &NewInvite::default()).unwrap();
        a.delete_user_as(&new_owner, &old.id).unwrap();
        assert!(a.check_invite(&code2, "10.0.0.4").is_err(), "creator removed");
        assert!(a.invites().iter().all(|i| i.created_by != old.id));
    }

    #[test]
    fn unknown_codes_are_throttled_per_address() {
        let (a, _owner, admin, _d) = auth();
        let (code, _) = a.create_invite(&admin, &NewInvite::default()).unwrap();
        for _ in 0..FREE_FAILURES_IP {
            assert!(a.accept_invite(&accept(&random_token(), "x"), "10.9.9.9").is_err());
        }
        let e = a.accept_invite(&accept(&code, "late"), "10.9.9.9").unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).unwrap().key, "invites.error.too_many");
        assert!(e.to_string().contains("too many") || e.to_string().to_lowercase().contains("too many"), "{e}");
        let e = a.check_invite(&code, "10.9.9.9").unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).unwrap().key, "invites.error.too_many");
        // Another address is not affected, and the right code still works there.
        assert!(a.accept_invite(&accept(&code, "ann"), "10.9.9.10").is_ok());
    }
}
