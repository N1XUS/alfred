//! Guest access links (design `docs/design/user-roles.md` §8, phase 2).
//!
//! An admin creates a link for a guest account: an expiry (required, at most
//! [`MAX_LINK_DAYS`] days), the guest's scope, an optional PIN (4–8 digits, argon2
//! like passwords), kiosk mode (dashboard only), chat allowed or not, and whether it
//! works through the remote-access relay (default: at home only). The link carries a
//! random code (256 bits) that is stored only as its sha256. Redeeming the code (and
//! the PIN) opens a session bound to the guest user that ends with the link; revoking
//! the link revokes its sessions. Redeem attempts are throttled like logins (per
//! client address and per link).

use super::{
    argon, ct_eq, forbidden, hash_token, random_token, Auth, NewUser, Role, Scope, TokenInfo, TokenKind, User, FREE_FAILURES_IP, FREE_FAILURES_PAIR, K_TOKEN,
};
use anyhow::{anyhow, bail, Result};
use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};

const K_LINK: &str = "auth/guest_links/";
/// Longest a guest link may live.
pub const MAX_LINK_DAYS: i64 = 30;
/// Most links kept at once (expired ones are swept when listing / creating).
const MAX_LINKS: usize = 100;

/// Limits a guest-link session carries (copied onto its token at redeem time).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LinkSession {
    pub link_id: String,
    /// Refused through the relay.
    #[serde(default)]
    pub local_only: bool,
    /// Dashboard-only UI.
    #[serde(default)]
    pub kiosk: bool,
    /// The assistant (chat, voice) may be used.
    #[serde(default)]
    pub chat: bool,
}

/// A stored guest link. The code and PIN hashes never leave the hub.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestLink {
    pub id: String,
    /// What the admin called it ("Babysitter", "Airbnb May").
    pub name: String,
    pub user_id: String,
    #[serde(default, skip_serializing)]
    code_hash: String,
    #[serde(default, skip_serializing)]
    pin_hash: Option<String>,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub kiosk: bool,
    #[serde(default)]
    pub chat: bool,
    /// Works through the remote-access relay too (default: at home only).
    #[serde(default)]
    pub remote: bool,
    /// Opens one session only (default); otherwise any number until it expires.
    #[serde(default)]
    pub single_use: bool,
    pub created_at: DateTime<Utc>,
    pub created_by: String,
    #[serde(default)]
    pub uses: u32,
    #[serde(default)]
    pub last_used_at: Option<DateTime<Utc>>,
}

/// Stored form (the hashes are persisted, unlike the API view).
#[derive(Serialize, Deserialize)]
struct StoredLink {
    #[serde(flatten)]
    link: GuestLink,
    code_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_hash: Option<String>,
}

impl GuestLink {
    pub fn has_pin(&self) -> bool {
        self.pin_hash.is_some()
    }
    /// API view: the link plus `has_pin`, `sessions` (open sessions) and `expired`.
    pub fn view(&self, sessions: usize) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        v["has_pin"] = serde_json::json!(self.has_pin());
        v["sessions"] = serde_json::json!(sessions);
        v["expired"] = serde_json::json!(self.expires_at <= Utc::now());
        v
    }
}

fn default_true() -> bool {
    true
}

/// A new guest link (`POST /api/guest_links`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewGuestLink {
    /// Label of the link and, for a new guest, their display name.
    #[serde(default)]
    pub name: String,
    /// An existing guest account; omitted: a new guest account is created.
    pub user_id: Option<String>,
    /// Scope of a new guest account (ignored with `user_id`).
    pub scope: Option<Scope>,
    pub expires_at: Option<DateTime<Utc>>,
    /// 4–8 digits.
    pub pin: Option<String>,
    #[serde(default)]
    pub kiosk: bool,
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub remote: bool,
    #[serde(default = "default_true")]
    pub single_use: bool,
}

/// A redeem attempt that needs the PIN (HTTP 401 with `pin_required`).
#[derive(Debug)]
pub struct PinRequired;

impl std::fmt::Display for PinRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("enter the PIN for this guest link")
    }
}

impl std::error::Error for PinRequired {}

/// A guest link opened a session.
#[derive(Debug)]
pub struct Redeemed {
    pub token: String,
    pub user: User,
    pub link: GuestLink,
}

fn valid_pin(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.chars().all(|c| c.is_ascii_digit())
}

fn hash_secret(s: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(argon().hash_password(s.as_bytes(), &salt).map_err(|e| anyhow!("hashing: {e}"))?.to_string())
}

const INVALID: &str = "this guest link is invalid, expired or was revoked";

impl Auth {
    fn links_raw(&self) -> Vec<StoredLink> {
        self.storage.scan::<StoredLink>(K_LINK).unwrap_or_default().into_iter().map(|(_, l)| l).collect()
    }

    fn save_link(&self, l: &GuestLink) -> Result<()> {
        let stored = StoredLink { code_hash: l.code_hash.clone(), pin_hash: l.pin_hash.clone(), link: l.clone() };
        self.storage.set(&format!("{K_LINK}{}", l.id), &stored)
    }

    fn load(s: StoredLink) -> GuestLink {
        GuestLink { code_hash: s.code_hash, pin_hash: s.pin_hash, ..s.link }
    }

    /// Every guest link (newest first). Links that expired more than a day ago are
    /// removed (their sessions have ended with them).
    pub fn guest_links(&self) -> Vec<GuestLink> {
        let now = Utc::now();
        let mut out = vec![];
        for l in self.links_raw().into_iter().map(Self::load) {
            if l.expires_at + Duration::days(1) < now {
                let _ = self.storage.delete(&format!("{K_LINK}{}", l.id));
                continue;
            }
            out.push(l);
        }
        out.sort_by_key(|l| std::cmp::Reverse(l.created_at));
        out
    }

    /// The link a code belongs to (for the access log), without redeeming it.
    pub fn guest_link_by_code(&self, code: &str) -> Option<GuestLink> {
        let h = hash_token(code.trim());
        self.links_raw().into_iter().map(Self::load).find(|l| ct_eq(l.code_hash.as_bytes(), h.as_bytes()))
    }

    /// Open sessions of a link.
    pub fn link_sessions(&self, link_id: &str) -> usize {
        self.tokens_raw().iter().filter(|(_, t)| t.link.as_ref().is_some_and(|l| l.link_id == link_id)).count()
    }

    /// Create a guest link on behalf of an admin. Returns the one-time code (shown
    /// once; only its hash is stored) and the link.
    pub fn create_guest_link(&self, actor: &User, req: &NewGuestLink) -> Result<(String, GuestLink)> {
        if !actor.role.is_admin() {
            return Err(forbidden("only an admin can create guest links"));
        }
        let now = Utc::now();
        let Some(expires_at) = req.expires_at else { bail!("a guest link needs an end date (expires_at)") };
        if expires_at <= now {
            bail!("the end date is in the past");
        }
        if expires_at > now + Duration::days(MAX_LINK_DAYS) + Duration::minutes(5) {
            bail!("a guest link lasts at most {MAX_LINK_DAYS} days");
        }
        let pin = req.pin.as_deref().map(str::trim).filter(|p| !p.is_empty());
        if pin.is_some_and(|p| !valid_pin(p)) {
            bail!("the PIN must be 4 to 8 digits");
        }
        if self.guest_links().len() >= MAX_LINKS {
            bail!("too many guest links; revoke some first");
        }
        let name = req.name.trim();
        let user = match &req.user_id {
            Some(id) => {
                let u = self.user(id).ok_or_else(|| anyhow!("user not found"))?;
                if u.role != Role::Guest {
                    bail!("guest links are for guest accounts");
                }
                if u.expired() {
                    bail!("this guest account has expired");
                }
                if u.expires_at.is_some_and(|e| e < expires_at) {
                    bail!("the link would outlive the guest account; end it earlier or extend the account");
                }
                u
            }
            None => {
                let scope = req.scope.clone().unwrap_or_default();
                let mut b = [0u8; 4];
                rand::thread_rng().fill_bytes(&mut b);
                let _g = self.create_lock.lock();
                self.create_user_unlocked(&NewUser {
                    username: format!("guest-{}", hex::encode(b)),
                    // Never shown: guests sign in through the link only.
                    password: random_token(),
                    name: if name.is_empty() { "Guest".into() } else { name.to_owned() },
                    role: Some(Role::Guest),
                    scope: Some(scope),
                    local_only: !req.remote,
                    expires_at: Some(expires_at),
                    ..Default::default()
                })?
            }
        };
        let code = random_token();
        let link = GuestLink {
            id: ulid::Ulid::new().to_string().to_lowercase(),
            name: if name.is_empty() { user.display_name() } else { name.to_owned() },
            user_id: user.id.clone(),
            code_hash: hash_token(&code),
            pin_hash: pin.map(hash_secret).transpose()?,
            expires_at,
            kiosk: req.kiosk,
            chat: req.chat,
            remote: req.remote,
            single_use: req.single_use,
            created_at: now,
            created_by: actor.id.clone(),
            uses: 0,
            last_used_at: None,
        };
        self.save_link(&link)?;
        tracing::info!("guest link '{}' created by {} for {} (until {})", link.name, actor.username, user.username, expires_at);
        Ok((code, link))
    }

    /// Revoke a link and every session it opened. Returns false when unknown.
    pub fn revoke_guest_link(&self, actor: &User, id: &str) -> Result<bool> {
        if !actor.role.is_admin() {
            return Err(forbidden("only an admin can revoke guest links"));
        }
        let key = format!("{K_LINK}{id}");
        if self.storage.get::<StoredLink>(&key)?.is_none() {
            return Ok(false);
        }
        self.storage.delete(&key)?;
        let n = self.revoke_link_sessions(id)?;
        tracing::info!("guest link {id} revoked by {} ({n} session(s) ended)", actor.username);
        Ok(true)
    }

    fn revoke_link_sessions(&self, link_id: &str) -> Result<usize> {
        let mut n = 0;
        for (k, t) in self.tokens_raw() {
            if t.link.as_ref().is_some_and(|l| l.link_id == link_id) {
                self.storage.delete(&k)?;
                self.last_touch.lock().remove(&k);
                n += 1;
            }
        }
        Ok(n)
    }

    /// Links of a deleted user go with it.
    pub(super) fn drop_links_of(&self, user_id: &str) {
        for l in self.links_raw() {
            if l.link.user_id == user_id {
                let _ = self.storage.delete(&format!("{K_LINK}{}", l.link.id));
            }
        }
    }

    /// Redeem a link code (and PIN) from `client` → a session for the guest that ends
    /// with the link. Throttled per client address and per link like logins; a link
    /// without `remote` refuses relay traffic.
    pub fn redeem_guest_link(&self, code: &str, pin: Option<&str>, client: &str, via_relay: bool) -> Result<Redeemed> {
        let ip_key = format!("guest:{client}");
        let wait = self.wait_secs(&ip_key, FREE_FAILURES_IP);
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let h = hash_token(code.trim());
        let found = self.links_raw().into_iter().map(Self::load).find(|l| ct_eq(l.code_hash.as_bytes(), h.as_bytes()));
        let Some(mut link) = found else {
            self.fail(&ip_key);
            bail!(INVALID);
        };
        let now = Utc::now();
        if link.expires_at <= now {
            bail!(INVALID);
        }
        if via_relay && !link.remote {
            bail!("this guest link only works at home (on the home network)");
        }
        if link.single_use && link.uses > 0 {
            bail!("this guest link was already used; ask for a new one");
        }
        let user = self.user(&link.user_id).filter(|u| !u.expired()).ok_or_else(|| anyhow!(INVALID))?;
        if let Some(ph) = &link.pin_hash {
            let link_key = format!("guest-link|{}", link.id);
            let wait = self.wait_secs(&link_key, FREE_FAILURES_PAIR);
            if wait > 0 {
                bail!("too many failed attempts, try again in {wait} s");
            }
            let Some(pin) = pin.map(str::trim).filter(|p| !p.is_empty()) else { return Err(anyhow::Error::new(PinRequired)) };
            let ok = valid_pin(pin) && PasswordHash::new(ph).map(|h| argon().verify_password(pin.as_bytes(), &h).is_ok()).unwrap_or(false);
            if !ok {
                self.fail(&link_key);
                self.fail(&ip_key);
                tracing::warn!("wrong PIN for guest link {} from {client}", link.id);
                bail!("wrong PIN");
            }
            self.failures.lock().remove(&link_key);
        }
        let expires = user.expires_at.map_or(link.expires_at, |e| e.min(link.expires_at));
        let session = LinkSession { link_id: link.id.clone(), local_only: !link.remote, kiosk: link.kiosk, chat: link.chat };
        let token = random_token();
        let info = TokenInfo {
            id: ulid::Ulid::new().to_string().to_lowercase(),
            user_id: user.id.clone(),
            name: format!("Guest link: {}", link.name),
            kind: TokenKind::Session,
            created_at: now,
            last_used_at: None,
            expires_at: Some(expires),
            grant: None,
            link: Some(session),
        };
        self.storage.set(&format!("{K_TOKEN}{}", hash_token(&token)), &info)?;
        link.uses += 1;
        link.last_used_at = Some(now);
        self.save_link(&link)?;
        tracing::info!("guest link '{}' opened a session for {} from {client}", link.name, user.username);
        Ok(Redeemed { token, user, link })
    }

    /// The guest-link limits of a session token (None: an ordinary session / token).
    pub fn link_session(&self, token: &str) -> Option<LinkSession> {
        self.token_info(token).and_then(|t| t.link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    fn auth() -> (Auth, User, tempfile::TempDir) {
        let (storage, dir) = Storage::temp();
        let a = Auth::new(storage);
        let admin = a.create_user("admin", "password123", "Admin", true).unwrap();
        (a, admin, dir)
    }

    fn req(days: i64) -> NewGuestLink {
        NewGuestLink {
            name: "Babysitter".into(),
            expires_at: Some(Utc::now() + Duration::days(days)),
            single_use: true,
            scope: Some(Scope { areas: vec!["kids".into()], all: true, ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn create_validates_expiry_pin_and_actor() {
        let (a, admin, _d) = auth();
        let member = a.create_user("bob", "password123", "Bob", false).unwrap();
        assert!(a.create_guest_link(&member, &req(1)).is_err(), "members can't");
        assert!(a.create_guest_link(&admin, &NewGuestLink { expires_at: None, ..req(1) }).is_err(), "expiry required");
        assert!(a.create_guest_link(&admin, &req(31)).is_err(), "max 30 days");
        assert!(a.create_guest_link(&admin, &req(-1)).is_err(), "past");
        for bad in ["123", "123456789", "12a4"] {
            assert!(a.create_guest_link(&admin, &NewGuestLink { pin: Some(bad.into()), ..req(1) }).is_err(), "{bad}");
        }
        let (code, link) = a.create_guest_link(&admin, &NewGuestLink { pin: Some("2468".into()), ..req(1) }).unwrap();
        assert!(code.len() >= 32, "≥128 bits");
        // Only hashes are stored: neither the code nor the PIN appear in the record or the view.
        let raw = serde_json::to_string(&a.storage.get::<serde_json::Value>(&format!("{K_LINK}{}", link.id)).unwrap().unwrap()).unwrap();
        assert!(!raw.contains(&code) && !raw.contains("\"2468\""), "{raw}");
        let view = link.view(0).to_string();
        assert!(!view.contains("code_hash") && !view.contains("pin_hash") && view.contains("\"has_pin\":true"), "{view}");
        // A new guest account: guest role, scope normalized (no `all`), local only, expiring with the link.
        let g = a.user(&link.user_id).unwrap();
        assert_eq!((g.role, g.scope.all, g.local_only, g.expires_at), (Role::Guest, false, true, Some(link.expires_at)));
    }

    #[test]
    fn redeem_with_pin_throttle_single_use_and_revoke() {
        let (a, admin, _d) = auth();
        let (code, link) = a.create_guest_link(&admin, &NewGuestLink { pin: Some("2468".into()), kiosk: true, ..req(2) }).unwrap();
        assert!(a.redeem_guest_link("nope", None, "10.0.0.5", false).is_err());
        let e = a.redeem_guest_link(&code, None, "10.0.0.5", false).unwrap_err();
        assert!(e.downcast_ref::<PinRequired>().is_some(), "{e}");
        assert!(a.redeem_guest_link(&code, Some("1111"), "10.0.0.5", false).is_err());
        let r = a.redeem_guest_link(&code, Some("2468"), "10.0.0.5", false).unwrap();
        assert_eq!(r.user.id, link.user_id);
        let info = a.token_info(&r.token).unwrap();
        assert_eq!(info.expires_at, Some(link.expires_at), "session ends with the link");
        let s = info.link.clone().unwrap();
        assert!(s.kiosk && s.local_only && !s.chat);
        assert!(a.validate(&r.token).is_some());
        // Local-only: refused through the relay.
        assert_eq!(a.validate_request(&r.token, true).unwrap_err(), "this account only works at home");
        assert!(a.validate_request(&r.token, false).is_ok());
        // Single use.
        assert!(a.redeem_guest_link(&code, Some("2468"), "10.0.0.5", false).is_err());
        // Revoke ends the session.
        assert!(a.revoke_guest_link(&admin, &link.id).unwrap());
        assert!(a.validate(&r.token).is_none());
        assert!(a.redeem_guest_link(&code, Some("2468"), "10.0.0.5", false).is_err());
    }

    #[test]
    fn wrong_pins_are_throttled_per_link() {
        let (a, admin, _d) = auth();
        let (code, _) = a.create_guest_link(&admin, &NewGuestLink { pin: Some("2468".into()), single_use: false, ..req(1) }).unwrap();
        for i in 0..FREE_FAILURES_PAIR {
            // Different addresses: the per-link counter still adds up.
            let e = a.redeem_guest_link(&code, Some("0000"), &format!("10.0.1.{i}"), false).unwrap_err();
            assert_eq!(e.to_string(), "wrong PIN");
        }
        let e = a.redeem_guest_link(&code, Some("2468"), "10.0.2.1", false).unwrap_err();
        assert!(e.to_string().contains("too many"), "{e}");
    }

    #[test]
    fn unknown_codes_are_throttled_per_address() {
        let (a, _admin, _d) = auth();
        for _ in 0..FREE_FAILURES_IP {
            let _ = a.redeem_guest_link(&random_token(), None, "10.9.9.9", false);
        }
        let e = a.redeem_guest_link(&random_token(), None, "10.9.9.9", false).unwrap_err();
        assert!(e.to_string().contains("too many"), "{e}");
    }

    #[test]
    fn expiry_remote_and_reuse() {
        let (a, admin, _d) = auth();
        let (code, link) = a.create_guest_link(&admin, &NewGuestLink { remote: true, single_use: false, ..req(1) }).unwrap();
        // Remote allowed: works through the relay, twice.
        let r1 = a.redeem_guest_link(&code, None, "1.2.3.4", true).unwrap();
        let r2 = a.redeem_guest_link(&code, None, "1.2.3.4", true).unwrap();
        assert!(a.validate_request(&r1.token, true).is_ok());
        assert_eq!(a.link_sessions(&link.id), 2);
        // A local-only link refuses relay redeems.
        let (code2, _) = a.create_guest_link(&admin, &req(1)).unwrap();
        assert!(a.redeem_guest_link(&code2, None, "1.2.3.4", true).unwrap_err().to_string().contains("only works at home"));
        // Expired link: the session stops and the code no longer works.
        let mut l = a.guest_links().into_iter().find(|x| x.id == link.id).unwrap();
        l.expires_at = Utc::now() - Duration::seconds(1);
        a.save_link(&l).unwrap();
        let mut t = a.token_info(&r2.token).unwrap();
        t.expires_at = Some(Utc::now() - Duration::seconds(1));
        a.storage.set(&format!("{K_TOKEN}{}", hash_token(&r2.token)), &t).unwrap();
        assert!(a.validate(&r2.token).is_none());
        assert!(a.redeem_guest_link(&code, None, "1.2.3.4", false).is_err());
        // Sessions don't slide past the link: validate never extends a link session.
        let info = a.token_info(&r1.token).unwrap();
        assert!(info.expires_at <= Some(link.expires_at));
    }

    #[test]
    fn link_for_existing_guest_must_not_outlive_it() {
        let (a, admin, _d) = auth();
        let g = a
            .create_user_as(
                &admin,
                &NewUser {
                    username: "nanny".into(),
                    password: "password123".into(),
                    role: Some(Role::Guest),
                    expires_at: Some(Utc::now() + Duration::days(2)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(a.create_guest_link(&admin, &NewGuestLink { user_id: Some(g.id.clone()), ..req(5) }).is_err());
        let (_, l) = a.create_guest_link(&admin, &NewGuestLink { user_id: Some(g.id.clone()), ..req(1) }).unwrap();
        assert_eq!(l.user_id, g.id);
        let m = a.create_user("bob", "password123", "Bob", false).unwrap();
        assert!(a.create_guest_link(&admin, &NewGuestLink { user_id: Some(m.id), ..req(1) }).is_err(), "members are not guests");
        // Deleting the guest drops their links.
        a.delete_user(&g.id).unwrap();
        assert!(a.guest_links().iter().all(|x| x.user_id != g.id));
    }
}
