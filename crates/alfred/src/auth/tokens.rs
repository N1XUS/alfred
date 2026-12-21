//! Bearer tokens: issue, list, revoke, validate and touch (stored as sha256).

use super::*;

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

impl TokenInfo {
    /// A person signed in with their password in a browser.
    pub fn interactive(&self) -> bool {
        self.kind == TokenKind::Session && self.link.is_none() && self.grant.is_none()
    }
}

/// How often a token's `last_used_at` / sliding expiry is written.
pub(super) const TOUCH_EVERY: Duration = Duration::hours(1);
/// `last_touch` size above which stale entries are pruned.
pub(super) const TOUCH_PRUNE_AT: usize = 64;

impl Auth {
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
        self.changes.send_replace(());
        Ok(n)
    }

    pub fn issue(&self, user_id: &str, name: &str, kind: TokenKind) -> Result<String> {
        let expires = (kind == TokenKind::Session).then(|| Utc::now() + Duration::days(SESSION_DAYS));
        Ok(self.issue_with(user_id, name, kind, None, expires)?.0)
    }

    /// Issue a token with an optional restricted grant and explicit expiry.
    pub fn issue_with(
        &self,
        user_id: &str,
        name: &str,
        kind: TokenKind,
        grant: Option<TokenGrant>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(String, TokenInfo)> {
        let token = random_token();
        let info = TokenInfo {
            id: ulid::Ulid::new().to_string().to_lowercase(),
            user_id: user_id.into(),
            name: name.into(),
            expires_at,
            kind,
            created_at: Utc::now(),
            last_used_at: None,
            grant,
            link: None,
        };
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
        self.changes.send_replace(());
        Ok(true)
    }

    /// Use an OAuth refresh token once. `Ok(Some(info))`: it was valid and is now spent
    /// (remembered for 90 days). `Ok(None)`: unknown. A token that was already spent is
    /// a replay (a copy in someone else's hands, or two refreshes racing): its whole
    /// family is revoked and an error returned, so both holders must sign in again.
    pub fn claim_refresh(&self, token: &str) -> Result<Option<TokenInfo>> {
        let _g = self.refresh_lock.lock();
        let h = hash_token(token);
        let used_key = format!("{}{h}", super::K_USED_REFRESH);
        if let Some((family, _)) = self.storage.get::<(String, DateTime<Utc>)>(&used_key)? {
            let n = self.revoke_family(&family)?;
            self.changes.send_replace(());
            tracing::warn!("auth: an OAuth refresh token was used twice; signed out its client ({n} tokens)");
            bail!("refresh token already used; the client was signed out");
        }
        let Some(info) = self.token_info(token).filter(|i| i.kind == TokenKind::OauthRefresh) else { return Ok(None) };
        if let Some(family) = info.grant.as_ref().and_then(|g| g.family.clone()) {
            let now = Utc::now();
            for (k, (_, at)) in self.storage.scan::<(String, DateTime<Utc>)>(super::K_USED_REFRESH).unwrap_or_default() {
                if now - at > chrono::Duration::days(90) {
                    let _ = self.storage.delete(&k);
                }
            }
            self.storage.set(&used_key, &(family, now))?;
        }
        self.revoke_raw(token)?;
        Ok(Some(info))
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

    pub(super) fn tokens_raw(&self) -> Vec<(String, TokenInfo)> {
        self.storage.scan::<TokenInfo>(K_TOKEN).unwrap_or_default()
    }

    pub fn tokens(&self, user_id: &str) -> Vec<TokenInfo> {
        let mut v: Vec<TokenInfo> = self
            .tokens_raw()
            .into_iter()
            .map(|(_, t)| t)
            .filter(|t| t.user_id == user_id && !matches!(t.kind, TokenKind::OauthRefresh | TokenKind::Mobile))
            .collect();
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
        self.changes.send_replace(());
        Ok(())
    }

    /// The owner's own interactive sign-in behind `token`: a session from the sign-in page.
    /// Never long-lived, MCP / OAuth or phone tokens, nor guest-link sessions.
    pub fn owner_session(&self, token: &str) -> Option<User> {
        let (u, t) = self.validate_scoped(token)?;
        (u.role == Role::Owner && t.interactive()).then_some(u)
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
