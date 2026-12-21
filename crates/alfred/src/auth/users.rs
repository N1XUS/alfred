//! User records and user management (create, edit, delete, ownership).

use super::*;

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
        if self.name.is_empty() {
            self.username.clone()
        } else {
            self.name.clone()
        }
    }
}

/// On-disk user record (includes the hash, which `User` never serializes).
/// Schema 1 had only `is_admin`; schema 2 adds `role` / `scope` / … and still writes
/// `is_admin` so an older hub can read the file after a downgrade.
#[derive(Serialize, Deserialize)]
pub(super) struct Stored {
    pub(super) id: String,
    pub(super) username: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) is_admin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) role: Option<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<Scope>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) local_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expires_at: Option<DateTime<Utc>>,
    pub(super) password_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) totp: Option<Totp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) appearance: Option<crate::themes::Appearance>,
}

impl Stored {
    /// Role of a record (schema 1: from `is_admin`).
    pub(super) fn role(&self) -> Role {
        self.role.unwrap_or(if self.is_admin { Role::Admin } else { Role::Member })
    }
}

impl From<Stored> for User {
    fn from(s: Stored) -> Self {
        let role = s.role();
        let scope = s.scope.unwrap_or_else(|| Scope::for_role(role));
        User {
            id: s.id,
            username: s.username,
            name: s.name,
            role,
            is_admin: role.is_admin(),
            scope,
            local_only: s.local_only,
            expires_at: s.expires_at,
            password_hash: s.password_hash,
            mfa: s.totp.is_some(),
            totp: s.totp,
            language: s.language,
            appearance: s.appearance,
        }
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

pub(super) fn forbidden(msg: &str) -> anyhow::Error {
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

pub(super) fn double_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl UserEdit {
    pub(super) fn role(&self) -> Option<Role> {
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

impl Auth {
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

    pub(super) fn create_user_unlocked(&self, new: &NewUser) -> Result<User> {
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

    pub(super) fn apply_edit(&self, actor: Option<&User>, id: &str, edit: &UserEdit) -> Result<User> {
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
        // Your own account: no password here (changing it needs the current one, see
        // `/api/auth/password`), and an admin cannot lift their own home-only rule or end date.
        let own = actor.is_some_and(|a| a.id == u.id);
        if own && edit.password.is_some() {
            return Err(forbidden("change your own password under Account, with your current password"));
        }
        let lifts_own_limit = edit.local_only == Some(false) && u.local_only || edit.expires_at.is_some_and(|e| e != u.expires_at && u.expires_at.is_some());
        if own && lifts_own_limit && actor.is_some_and(|a| a.role != Role::Owner) {
            return Err(forbidden("only the owner can lift your home-only rule or end date"));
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

    pub(super) fn delete(&self, actor: Option<&User>, id: &str) -> Result<()> {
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
}
