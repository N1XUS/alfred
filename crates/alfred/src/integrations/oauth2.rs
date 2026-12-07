//! Generic OAuth2 Authorization Code flow (with PKCE) for cloud integrations.
//!
//! - **Application credentials** (`application_credentials/<domain>`): the
//!   client id / secret of the user's own app at the provider (Google Cloud
//!   console, Netatmo dev portal …). Admin API only; the secret is never
//!   returned.
//! - **Authorize** (`POST /api/oauth2/<domain>/authorize`): stores a pending
//!   request under `oauth2/pending/<state>` (domain, entry to re-link or the
//!   new entry's title + options, PKCE verifier, redirect URI) and returns the
//!   provider's consent URL. The random `state` is the credential of the
//!   redirect: single use, 15 minutes.
//! - **Complete**: the provider redirects to `GET /api/oauth2/callback`; when
//!   the hub can't be reached at the redirect URI (Google only allows https or
//!   loopback), the admin pastes the final URL into
//!   `POST /api/oauth2/complete`. The code is exchanged, the token stored under
//!   `oauth2/tokens/<entry_id>` (never in entry options, never logged), and the
//!   entry created or reloaded.
//! - **Session**: integrations get a bearer token with [`Session::access_token`];
//!   it refreshes a minute before expiry. A refused refresh (`invalid_grant`)
//!   marks the entry `reauth_required` and posts a notification; the UI then
//!   offers Reconnect.

use super::{ConfigEntry, IntegrationManager};
use crate::core::Hub;
use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// Provider endpoints and scopes of an OAuth2 integration.
#[derive(Debug, Clone)]
pub struct Spec {
    pub authorize_url: String,
    pub token_url: String,
    pub scopes: Vec<String>,
    /// Extra authorize parameters (`access_type=offline`, `prompt=consent`).
    pub extra: Vec<(String, String)>,
    pub pkce: bool,
    /// Where to create the provider app (shown in the UI).
    pub console_url: &'static str,
}

const K_CRED: &str = "application_credentials/";
const K_PENDING: &str = "oauth2/pending/";
const K_TOKEN: &str = "oauth2/tokens/";
const PENDING_TTL_SECS: i64 = 15 * 60;
/// Refresh this long before the access token expires.
const REFRESH_MARGIN_SECS: i64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppCredential {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
}

pub fn credential(hub: &Hub, domain: &str) -> Option<AppCredential> {
    hub.storage.get::<AppCredential>(&format!("{K_CRED}{domain}")).ok().flatten().filter(|c| !c.client_id.is_empty())
}

pub fn set_credential(hub: &Hub, domain: &str, c: &AppCredential) -> Result<()> {
    if c.client_id.trim().is_empty() || c.client_id.len() > 512 || c.client_secret.len() > 512 {
        bail!("client_id is required (at most 512 characters)");
    }
    hub.storage.set(&format!("{K_CRED}{domain}"), &AppCredential { client_id: c.client_id.trim().to_owned(), client_secret: c.client_secret.trim().to_owned() })
}

pub fn delete_credential(hub: &Hub, domain: &str) -> Result<()> {
    hub.storage.delete(&format!("{K_CRED}{domain}")).map(|_| ())
}

/// Domains with stored credentials.
pub fn credential_domains(hub: &Hub) -> Vec<String> {
    hub.storage.scan::<AppCredential>(K_CRED).unwrap_or_default().into_iter().map(|(k, _)| k.trim_start_matches(K_CRED).to_owned()).collect()
}

// ------------------------------------------------------------------ tokens

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Token {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Unix seconds; 0 = unknown (treated as valid until a 401).
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub scope: Option<String>,
    /// The provider refused the refresh token: the user must connect again.
    #[serde(default)]
    pub reauth: bool,
}

pub fn token(hub: &Hub, entry_id: &str) -> Option<Token> {
    hub.storage.get::<Token>(&format!("{K_TOKEN}{entry_id}")).ok().flatten()
}

pub fn store_token(hub: &Hub, entry_id: &str, t: &Token) -> Result<()> {
    hub.storage.set(&format!("{K_TOKEN}{entry_id}"), t)
}

/// Forget an entry's token (entry deleted).
pub fn remove_entry(hub: &Hub, entry_id: &str) {
    let _ = hub.storage.delete(&format!("{K_TOKEN}{entry_id}"));
    if let Ok(all) = hub.storage.scan::<Pending>(K_PENDING) {
        for (k, p) in all {
            if p.entry_id.as_deref() == Some(entry_id) {
                let _ = hub.storage.delete(&k);
            }
        }
    }
}

/// Link status of an entry for the UI: `linked`, `reauth_required` or `not_linked`.
pub fn link_state(hub: &Hub, entry_id: &str) -> &'static str {
    match token(hub, entry_id) {
        Some(t) if t.reauth => "reauth_required",
        Some(_) => "linked",
        None => "not_linked",
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(20)).connect_timeout(Duration::from_secs(8)).build().unwrap_or_default()
}

/// Error of a token request: `invalid_grant` means the grant is dead.
#[derive(Debug)]
pub struct TokenError {
    pub invalid_grant: bool,
    pub message: String,
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TokenError {}

async fn token_request(spec: &Spec, cred: &AppCredential, form: &[(&str, &str)]) -> Result<TokenResponse> {
    let mut f: Vec<(&str, &str)> = form.to_vec();
    f.push(("client_id", &cred.client_id));
    if !cred.client_secret.is_empty() {
        f.push(("client_secret", &cred.client_secret));
    }
    let r = http().post(&spec.token_url).header("Accept", "application/json").form(&f).send().await.context("token endpoint unreachable")?;
    let status = r.status();
    let body = r.bytes().await.unwrap_or_default();
    if !status.is_success() {
        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
        let code = v["error"].as_str().unwrap_or("").to_owned();
        let desc = v["error_description"].as_str().unwrap_or("").chars().take(200).collect::<String>();
        return Err(TokenError {
            invalid_grant: code == "invalid_grant",
            message: format!("token request refused ({status}{}{})", if code.is_empty() { String::new() } else { format!(", {code}") }, if desc.is_empty() { String::new() } else { format!(": {desc}") }),
        }
        .into());
    }
    let t: TokenResponse = serde_json::from_slice(&body).map_err(|_| anyhow!("token endpoint returned an unexpected response"))?;
    if t.access_token.is_empty() {
        bail!("token endpoint returned no access token");
    }
    Ok(t)
}

fn to_token(t: TokenResponse, old_refresh: Option<String>) -> Token {
    Token {
        access_token: t.access_token,
        refresh_token: t.refresh_token.filter(|r| !r.is_empty()).or(old_refresh),
        expires_at: t.expires_in.filter(|s| *s > 0).map(|s| now() + s).unwrap_or(0),
        scope: t.scope,
        reauth: false,
    }
}

// ------------------------------------------------------------------ flow

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    pub domain: String,
    /// Re-link this entry; `None` creates a new one with `title` + `options`.
    #[serde(default)]
    pub entry_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub options: Map<String, Value>,
    pub verifier: String,
    pub redirect_uri: String,
    pub created: i64,
}

fn valid_state(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub fn check_redirect_uri(s: &str) -> Result<String> {
    let u = url::Url::parse(s.trim()).map_err(|_| anyhow!("redirect_uri is not a valid URL"))?;
    if !matches!(u.scheme(), "https" | "http") || u.fragment().is_some() || u.host_str().is_none() {
        bail!("redirect_uri must be an http(s) URL without a fragment");
    }
    Ok(u.to_string())
}

/// The consent URL for a new authorization. Returns `(url, state)`.
pub fn authorize(hub: &Hub, domain: &str, spec: &Spec, entry_id: Option<String>, title: String, options: Map<String, Value>, redirect_uri: &str) -> Result<(String, String)> {
    let cred = credential(hub, domain).ok_or_else(|| anyhow!("add the application credentials (client id / secret) for {domain} first"))?;
    let redirect_uri = check_redirect_uri(redirect_uri)?;
    let t = now();
    // Prune expired requests.
    for (k, p) in hub.storage.scan::<Pending>(K_PENDING).unwrap_or_default() {
        if t - p.created > PENDING_TTL_SECS {
            let _ = hub.storage.delete(&k);
        }
    }
    let state = super::spotify::oauth::new_state();
    let verifier = super::spotify::oauth::new_verifier();
    let mut u = url::Url::parse(&spec.authorize_url).map_err(|_| anyhow!("bad authorize URL"))?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("response_type", "code").append_pair("client_id", &cred.client_id).append_pair("redirect_uri", &redirect_uri).append_pair("state", &state);
        if !spec.scopes.is_empty() {
            q.append_pair("scope", &spec.scopes.join(" "));
        }
        if spec.pkce {
            q.append_pair("code_challenge_method", "S256").append_pair("code_challenge", &super::spotify::oauth::challenge(&verifier));
        }
        for (k, v) in &spec.extra {
            q.append_pair(k, v);
        }
    }
    let p = Pending { domain: domain.to_owned(), entry_id, title, options, verifier, redirect_uri, created: t };
    hub.storage.set(&format!("{K_PENDING}{state}"), &p)?;
    Ok((u.to_string(), state))
}

/// `(code, state)` from a pasted redirect URL (or its query string).
pub fn parse_redirect(s: &str) -> Result<(String, String)> {
    let s = s.trim();
    let query = match url::Url::parse(s) {
        Ok(u) => u.query().unwrap_or_default().to_owned(),
        Err(_) => s.trim_start_matches('?').to_owned(),
    };
    let (mut code, mut state) = (None, None);
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => bail!("authorization was refused ({})", v.chars().take(80).collect::<String>()),
            _ => {}
        }
    }
    match (code.filter(|c| !c.is_empty()), state.filter(|s| !s.is_empty())) {
        (Some(c), Some(st)) => Ok((c, st)),
        _ => bail!("paste the full URL the browser was sent to (it contains code= and state=)"),
    }
}

fn take_pending(hub: &Hub, state: &str) -> Result<Pending> {
    let gone = || anyhow!("unknown or expired authorization request: start Connect again");
    if !valid_state(state) {
        return Err(gone());
    }
    let key = format!("{K_PENDING}{state}");
    let p: Pending = hub.storage.get(&key)?.ok_or_else(gone)?;
    hub.storage.delete(&key)?;
    if now() - p.created > PENDING_TTL_SECS {
        return Err(gone());
    }
    Ok(p)
}

/// Exchange the code of a redirect, store the token and create or reload the
/// entry. Returns the entry.
pub async fn complete(integrations: &Arc<IntegrationManager>, state: &str, code: &str) -> Result<ConfigEntry> {
    if code.is_empty() || code.len() > 4096 {
        bail!("invalid authorization code");
    }
    let hub = integrations.hub().clone();
    let p = take_pending(&hub, state)?;
    let i = integrations.get(&p.domain).ok_or_else(|| anyhow!("unknown integration {}", p.domain))?;
    let spec = i.oauth2().ok_or_else(|| anyhow!("{} does not use OAuth2", p.domain))?;
    let cred = credential(&hub, &p.domain).ok_or_else(|| anyhow!("the application credentials for {} were removed", p.domain))?;
    let mut form = vec![("grant_type", "authorization_code"), ("code", code), ("redirect_uri", p.redirect_uri.as_str())];
    if spec.pkce {
        form.push(("code_verifier", p.verifier.as_str()));
    }
    let t = to_token(token_request(&spec, &cred, &form).await?, None);
    if t.refresh_token.is_none() {
        tracing::warn!("oauth2 {}: provider returned no refresh token; the link lasts until the access token expires", p.domain);
    }
    match &p.entry_id {
        Some(id) => {
            let entry: ConfigEntry = hub.storage.get(&format!("config_entries/{id}"))?.ok_or_else(|| anyhow!("the entry was deleted"))?;
            if entry.domain != p.domain {
                bail!("entry belongs to another integration");
            }
            store_token(&hub, id, &t)?;
            tracing::info!("oauth2 {}: entry {id} re-linked", p.domain);
            integrations.update_entry(id, None, None, None).await
        }
        None => {
            let id = ulid::Ulid::new().to_string().to_lowercase();
            store_token(&hub, &id, &t)?;
            let title = if p.title.trim().is_empty() { i.name().to_owned() } else { p.title.clone() };
            let r = integrations.create_entry_with_id(&id, &p.domain, &title, p.options.clone()).await;
            if r.is_err() && hub.storage.get::<ConfigEntry>(&format!("config_entries/{id}")).ok().flatten().is_none() {
                let _ = hub.storage.delete(&format!("{K_TOKEN}{id}"));
            }
            tracing::info!("oauth2 {}: entry {id} linked", p.domain);
            r
        }
    }
}

// ------------------------------------------------------------------ session

/// Bearer tokens for one entry, refreshed on demand.
pub struct Session {
    hub: Arc<Hub>,
    domain: String,
    entry_id: String,
    spec: Spec,
    lock: tokio::sync::Mutex<()>,
}

impl Session {
    /// The entry's session; fails when the entry was never linked or needs
    /// reauthorization (the setup error tells the user to Connect).
    pub fn for_entry(hub: &Arc<Hub>, entry: &ConfigEntry, spec: Spec) -> Result<Arc<Self>> {
        match token(hub, &entry.entry_id) {
            None => bail!("not connected: use Connect to sign in"),
            Some(t) if t.reauth => bail!("the sign-in expired or was revoked: use Reconnect"),
            Some(_) => {}
        }
        Ok(Arc::new(Self { hub: hub.clone(), domain: entry.domain.clone(), entry_id: entry.entry_id.clone(), spec, lock: tokio::sync::Mutex::new(()) }))
    }

    /// A valid access token (refreshed when it expires within a minute).
    pub async fn access_token(&self) -> Result<String> {
        let _g = self.lock.lock().await;
        let t = token(&self.hub, &self.entry_id).ok_or_else(|| anyhow!("not connected: use Connect to sign in"))?;
        if t.reauth {
            bail!("the sign-in expired or was revoked: use Reconnect");
        }
        if t.expires_at == 0 || t.expires_at - REFRESH_MARGIN_SECS > now() {
            return Ok(t.access_token);
        }
        Ok(self.refresh_locked(t).await?.access_token)
    }

    /// Force a refresh (after a 401 with a token that should still be valid).
    pub async fn refresh(&self) -> Result<String> {
        let _g = self.lock.lock().await;
        let t = token(&self.hub, &self.entry_id).ok_or_else(|| anyhow!("not connected"))?;
        Ok(self.refresh_locked(t).await?.access_token)
    }

    async fn refresh_locked(&self, t: Token) -> Result<Token> {
        let Some(refresh) = t.refresh_token.clone() else {
            self.mark_reauth(t);
            bail!("the access token expired and there is no refresh token: use Reconnect");
        };
        let cred = credential(&self.hub, &self.domain).ok_or_else(|| anyhow!("application credentials for {} are missing", self.domain))?;
        match token_request(&self.spec, &cred, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await {
            Ok(r) => {
                let n = to_token(r, Some(refresh));
                store_token(&self.hub, &self.entry_id, &n)?;
                Ok(n)
            }
            Err(e) => {
                if e.downcast_ref::<TokenError>().is_some_and(|te| te.invalid_grant) {
                    self.mark_reauth(t);
                    return Err(e.context("the sign-in was revoked or expired: use Reconnect"));
                }
                Err(e)
            }
        }
    }

    fn mark_reauth(&self, mut t: Token) {
        t.reauth = true;
        let _ = store_token(&self.hub, &self.entry_id, &t);
        let title = self.hub.storage.get::<ConfigEntry>(&format!("config_entries/{}", self.entry_id)).ok().flatten().map(|e| e.title).unwrap_or_else(|| self.domain.clone());
        tracing::warn!("oauth2 {}: entry {} needs reauthorization", self.domain, self.entry_id);
        self.hub.notify(&format!("{title}: sign in again"), "The connection was revoked or expired. Open Settings → Integrations and press Reconnect.");
    }
}

#[cfg(test)]
mod tests;
