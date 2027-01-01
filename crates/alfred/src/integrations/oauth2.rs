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
//! - **Device authorization** (RFC 8628, `Spec::device_authorize_url`), for
//!   providers whose public client has no usable redirect (tado°):
//!   [`device_start`] asks the provider for a user code and stores the device
//!   code under `oauth2/device/<flow_id>` (never sent to the UI); the UI shows
//!   the verification link + code and calls [`device_poll`] at the provider's
//!   interval (the hub enforces it) until the user approved, then the entry is
//!   created or re-linked like after a redirect.
//! - **Built-in public clients** (`Spec::client_id`): no application
//!   credentials to add. Refresh tokens may rotate: every refresh response is
//!   stored before the new access token is used.
//! - **Setup flows** (plugins with `[oauth2]`, reauth of built-ins):
//!   [`authorize_flow`] ties the pending request to a flow instead of an
//!   entry; the callback ([`complete_any`]) hands the token to the flow
//!   manager, which stores it for the entry the flow creates or re-links.

use super::{ConfigEntry, IntegrationManager};
use crate::core::Hub;
use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// Provider endpoints and scopes of an OAuth2 integration.
#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub authorize_url: String,
    pub token_url: String,
    pub scopes: Vec<String>,
    /// Extra authorize parameters (`access_type=offline`, `prompt=consent`).
    pub extra: Vec<(String, String)>,
    pub pkce: bool,
    /// Where to create the provider app (shown in the UI).
    pub console_url: String,
    /// RFC 8628 device authorization endpoint: sign in by opening a link and
    /// confirming a code (no redirect URI; `authorize_url` unused).
    pub device_authorize_url: Option<String>,
    /// Built-in public client id: no application credentials to add.
    pub client_id: Option<String>,
}

const K_CRED: &str = "application_credentials/";
const K_PENDING: &str = "oauth2/pending/";
const K_TOKEN: &str = "oauth2/tokens/";
const K_DEVICE: &str = "oauth2/device/";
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

/// The OAuth client of a spec: its built-in public client, else the stored
/// application credentials.
pub fn client(hub: &Hub, domain: &str, spec: &Spec) -> Option<AppCredential> {
    match spec.client_id.as_deref().filter(|c| !c.is_empty()) {
        Some(id) => Some(AppCredential { client_id: id.to_owned(), client_secret: String::new() }),
        None => credential(hub, domain),
    }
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
    /// The public client the token was issued to, when it is not the
    /// domain's application credentials (links migrated from an
    /// integration's own flow). Refreshes use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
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
    if let Ok(all) = hub.storage.scan::<DevicePending>(K_DEVICE) {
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

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

fn http() -> &'static reqwest::Client {
    crate::integrations::public_http()
}

/// Error of a token request: `invalid_grant` means the grant is dead.
#[derive(Debug)]
pub struct TokenError {
    pub invalid_grant: bool,
    /// The OAuth `error` code (`authorization_pending`, `slow_down` …).
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TokenError {}

async fn token_request(token_url: &str, cred: &AppCredential, form: &[(&str, &str)]) -> Result<TokenResponse> {
    let mut f: Vec<(&str, &str)> = form.to_vec();
    f.push(("client_id", &cred.client_id));
    if !cred.client_secret.is_empty() {
        f.push(("client_secret", &cred.client_secret));
    }
    let r = http().post(token_url).timeout(HTTP_TIMEOUT).header("Accept", "application/json").form(&f).send().await.context("token endpoint unreachable")?;
    let status = r.status();
    let body = r.bytes().await.unwrap_or_default();
    if !status.is_success() {
        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
        let code = v["error"].as_str().unwrap_or("").to_owned();
        let desc = v["error_description"].as_str().unwrap_or("").chars().take(200).collect::<String>();
        return Err(TokenError {
            invalid_grant: code == "invalid_grant",
            code: code.clone(),
            message: format!(
                "token request refused ({status}{}{})",
                if code.is_empty() { String::new() } else { format!(", {code}") },
                if desc.is_empty() { String::new() } else { format!(": {desc}") }
            ),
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
        expires_at: t.expires_in.filter(|s| *s > 0).map(|s| now().saturating_add(s)).unwrap_or(0),
        scope: t.scope,
        reauth: false,
        client_id: None,
    }
}

// ------------------------------------------------------------------ PKCE

const UNRESERVED: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

/// 64-character PKCE code verifier from the unreserved alphabet (RFC 7636).
pub fn new_verifier() -> String {
    use rand::Rng;
    let mut r = rand::thread_rng();
    (0..64).map(|_| UNRESERVED[r.gen_range(0..UNRESERVED.len())] as char).collect()
}

/// S256 code challenge: BASE64URL-NOPAD(SHA256(verifier)).
pub fn challenge(verifier: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// 128-bit random state (32 lowercase hex chars).
pub fn new_state() -> String {
    use rand::Rng;
    let b: [u8; 16] = rand::thread_rng().gen();
    hex::encode(b)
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
    /// The setup flow waiting for this sign-in (token goes to the flow).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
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
pub fn authorize(
    hub: &Hub,
    domain: &str,
    spec: &Spec,
    entry_id: Option<String>,
    title: String,
    options: Map<String, Value>,
    redirect_uri: &str,
) -> Result<(String, String)> {
    authorize_inner(hub, domain, spec, entry_id, title, options, redirect_uri, None)
}

/// The consent URL for a setup flow's sign-in step: the callback gives the
/// token to the flow (`flow_id`), not to an entry. Returns `(url, state)`.
pub fn authorize_flow(hub: &Hub, domain: &str, spec: &Spec, flow_id: &str, redirect_uri: &str) -> Result<(String, String)> {
    authorize_inner(hub, domain, spec, None, String::new(), Map::new(), redirect_uri, Some(flow_id.to_owned()))
}

#[allow(clippy::too_many_arguments)]
fn authorize_inner(
    hub: &Hub,
    domain: &str,
    spec: &Spec,
    entry_id: Option<String>,
    title: String,
    options: Map<String, Value>,
    redirect_uri: &str,
    flow_id: Option<String>,
) -> Result<(String, String)> {
    if spec.authorize_url.is_empty() {
        bail!("{domain} signs in with a device code, not a redirect");
    }
    let cred = client(hub, domain, spec).ok_or_else(|| anyhow!("add the application credentials (client id / secret) for {domain} first"))?;
    let redirect_uri = check_redirect_uri(redirect_uri)?;
    let t = now();
    // Prune expired requests.
    for (k, p) in hub.storage.scan::<Pending>(K_PENDING).unwrap_or_default() {
        if t - p.created > PENDING_TTL_SECS {
            let _ = hub.storage.delete(&k);
        }
    }
    let state = new_state();
    let verifier = new_verifier();
    let mut u = url::Url::parse(&spec.authorize_url).map_err(|_| anyhow!("bad authorize URL"))?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &cred.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("state", &state);
        if !spec.scopes.is_empty() {
            q.append_pair("scope", &spec.scopes.join(" "));
        }
        if spec.pkce {
            q.append_pair("code_challenge_method", "S256").append_pair("code_challenge", &challenge(&verifier));
        }
        for (k, v) in &spec.extra {
            q.append_pair(k, v);
        }
    }
    let p = Pending { domain: domain.to_owned(), entry_id, title, options, verifier, redirect_uri, created: t, flow_id };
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

/// Take (single use) the pending authorization of a redirect's `state`.
pub fn take_pending(hub: &Hub, state: &str) -> Result<Pending> {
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
    let im = integrations.clone();
    match complete_any(integrations, state, code, move |d| im.get(d).and_then(|i| i.oauth2())).await? {
        Completed::Entry(e) => Ok(e),
        Completed::Flow { .. } => bail!("this sign-in belongs to a setup flow"),
    }
}

/// What a redirect completed.
#[derive(Debug)]
pub enum Completed {
    /// An entry was created or re-linked (Connect / Reconnect).
    Entry(ConfigEntry),
    /// A setup flow's sign-in: the flow manager takes the token.
    Flow { flow_id: String, domain: String, token: Token },
}

/// Exchange the code of a redirect. Entry requests are linked here; flow
/// requests return the token for the flow. `spec_of` resolves a domain's
/// OAuth spec (built-ins and plugins).
pub async fn complete_any(integrations: &Arc<IntegrationManager>, state: &str, code: &str, spec_of: impl Fn(&str) -> Option<Spec>) -> Result<Completed> {
    if code.is_empty() || code.len() > 4096 {
        bail!("invalid authorization code");
    }
    let hub = integrations.hub().clone();
    let p = take_pending(&hub, state)?;
    let spec = spec_of(&p.domain).ok_or_else(|| anyhow!("{} does not use OAuth2", p.domain))?;
    let t = exchange_code(&hub, &p, &spec, code).await?;
    match p.flow_id {
        Some(flow_id) => Ok(Completed::Flow { flow_id, domain: p.domain, token: t }),
        None => Ok(Completed::Entry(link(integrations, &p.domain, p.entry_id.as_deref(), &p.title, p.options, t).await?)),
    }
}

/// `authorization_code` grant for a pending request.
pub async fn exchange_code(hub: &Hub, p: &Pending, spec: &Spec, code: &str) -> Result<Token> {
    let cred = client(hub, &p.domain, spec).ok_or_else(|| anyhow!("the application credentials for {} were removed", p.domain))?;
    let mut form = vec![("grant_type", "authorization_code"), ("code", code), ("redirect_uri", p.redirect_uri.as_str())];
    if spec.pkce {
        form.push(("code_verifier", p.verifier.as_str()));
    }
    Ok(to_token(token_request(&spec.token_url, &cred, &form).await?, None))
}

/// Store a fresh token and create (`entry_id: None`) or reload the entry.
async fn link(
    integrations: &Arc<IntegrationManager>,
    domain: &str,
    entry_id: Option<&str>,
    title: &str,
    options: Map<String, Value>,
    t: Token,
) -> Result<ConfigEntry> {
    let hub = integrations.hub().clone();
    let i = integrations.get(domain).ok_or_else(|| anyhow!("unknown integration {domain}"))?;
    if t.refresh_token.is_none() {
        tracing::warn!("oauth2 {domain}: provider returned no refresh token; the link lasts until the access token expires");
    }
    match entry_id {
        Some(id) => {
            let entry: ConfigEntry = hub.storage.get(&format!("config_entries/{id}"))?.ok_or_else(|| anyhow!("the entry was deleted"))?;
            if entry.domain != domain {
                bail!("entry belongs to another integration");
            }
            store_token(&hub, id, &t)?;
            tracing::info!("oauth2 {domain}: entry {id} re-linked");
            integrations.update_entry(id, None, None, None).await
        }
        None => {
            let id = ulid::Ulid::new().to_string().to_lowercase();
            store_token(&hub, &id, &t)?;
            let title = if title.trim().is_empty() { i.name().to_owned() } else { title.to_owned() };
            let r = integrations.create_entry_with_id(&id, domain, &title, options).await;
            if r.is_err() && hub.storage.get::<ConfigEntry>(&format!("config_entries/{id}")).ok().flatten().is_none() {
                let _ = hub.storage.delete(&format!("{K_TOKEN}{id}"));
            }
            tracing::info!("oauth2 {domain}: entry {id} linked");
            r
        }
    }
}

// ------------------------------------------------------------------ device flow

/// A device authorization in progress (`oauth2/device/<flow_id>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DevicePending {
    pub domain: String,
    #[serde(default)]
    pub entry_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub options: Map<String, Value>,
    /// The provider's device code: the credential of the poll, never sent to the UI.
    pub device_code: String,
    pub token_url: String,
    /// Built-in client id (else the stored application credentials).
    #[serde(default)]
    pub client_id: Option<String>,
    /// Seconds between polls (grows on `slow_down`).
    pub interval: i64,
    /// Unix seconds: no token request before this.
    pub next_poll: i64,
    /// Unix seconds: the user code expires.
    pub expires: i64,
}

/// What the UI shows: open `verification_uri` and confirm `user_code`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DeviceStart {
    pub flow_id: String,
    pub user_code: String,
    pub verification_uri: String,
    /// The link with the code filled in, when the provider gives one.
    pub verification_uri_complete: Option<String>,
    pub interval: i64,
    pub expires_in: i64,
}

#[derive(Debug)]
pub enum DevicePoll {
    /// Not approved yet: poll again after `interval` seconds.
    Pending {
        interval: i64,
    },
    Done(ConfigEntry),
}

fn check_link(s: &str) -> Result<String> {
    let u = url::Url::parse(s.trim()).map_err(|_| anyhow!("the provider returned an invalid verification link"))?;
    if !matches!(u.scheme(), "https" | "http") || u.host_str().is_none() {
        bail!("the provider returned an invalid verification link");
    }
    Ok(u.to_string())
}

/// Ask the provider for a user code (RFC 8628 §3.1–3.2).
pub async fn device_start(hub: &Hub, domain: &str, spec: &Spec, entry_id: Option<String>, title: String, options: Map<String, Value>) -> Result<DeviceStart> {
    let url = spec.device_authorize_url.as_deref().ok_or_else(|| anyhow!("{domain} does not sign in with a device code"))?;
    let cred = client(hub, domain, spec).ok_or_else(|| anyhow!("add the application credentials (client id / secret) for {domain} first"))?;
    let t = now();
    for (k, p) in hub.storage.scan::<DevicePending>(K_DEVICE).unwrap_or_default() {
        if p.expires < t {
            let _ = hub.storage.delete(&k);
        }
    }
    let scope = spec.scopes.join(" ");
    let mut form: Vec<(&str, &str)> = vec![("client_id", &cred.client_id)];
    if !scope.is_empty() {
        form.push(("scope", &scope));
    }
    if !cred.client_secret.is_empty() {
        form.push(("client_secret", &cred.client_secret));
    }
    let r = http()
        .post(url)
        .timeout(HTTP_TIMEOUT)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await
        .context("device authorization endpoint unreachable")?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    if !status.is_success() {
        bail!(
            "device authorization refused ({status}{})",
            v["error"].as_str().map(|e| format!(", {}", e.chars().take(80).collect::<String>())).unwrap_or_default()
        );
    }
    let (Some(device_code), Some(user_code), Some(verify)) = (v["device_code"].as_str(), v["user_code"].as_str(), v["verification_uri"].as_str()) else {
        bail!("device authorization returned an unexpected response");
    };
    if device_code.is_empty() || device_code.len() > 4096 || user_code.is_empty() || user_code.len() > 64 {
        bail!("device authorization returned an unexpected response");
    }
    let verification_uri = check_link(verify)?;
    let interval = v["interval"].as_i64().unwrap_or(5).clamp(1, 60);
    let expires_in = v["expires_in"].as_i64().unwrap_or(600).clamp(30, 3600);
    let flow_id = new_state();
    let p = DevicePending {
        domain: domain.to_owned(),
        entry_id,
        title,
        options,
        device_code: device_code.to_owned(),
        token_url: spec.token_url.clone(),
        client_id: spec.client_id.clone(),
        interval,
        next_poll: t + interval,
        expires: t + expires_in,
    };
    hub.storage.set(&format!("{K_DEVICE}{flow_id}"), &p)?;
    Ok(DeviceStart {
        flow_id,
        user_code: user_code.to_owned(),
        verification_uri,
        verification_uri_complete: v["verification_uri_complete"].as_str().and_then(|u| check_link(u).ok()),
        interval,
        expires_in,
    })
}

/// One poll of a device authorization (RFC 8628 §3.4–3.5). Called sooner than
/// the interval, it answers `Pending` without asking the provider.
pub async fn device_poll(integrations: &Arc<IntegrationManager>, flow_id: &str) -> Result<DevicePoll> {
    let gone = || anyhow!("unknown or expired sign-in: start again");
    if !valid_state(flow_id) {
        return Err(gone());
    }
    let hub = integrations.hub().clone();
    let key = format!("{K_DEVICE}{flow_id}");
    let mut p: DevicePending = hub.storage.get(&key)?.ok_or_else(gone)?;
    let t = now();
    if p.expires < t {
        hub.storage.delete(&key)?;
        bail!("the code expired before it was confirmed: start again");
    }
    if t < p.next_poll {
        return Ok(DevicePoll::Pending { interval: p.next_poll - t });
    }
    let cred = match &p.client_id {
        Some(id) => AppCredential { client_id: id.clone(), client_secret: String::new() },
        None => credential(&hub, &p.domain).ok_or_else(|| anyhow!("the application credentials for {} were removed", p.domain))?,
    };
    let form = [("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", p.device_code.as_str())];
    match token_request(&p.token_url, &cred, &form).await {
        Ok(r) => {
            hub.storage.delete(&key)?;
            let entry = link(integrations, &p.domain, p.entry_id.as_deref(), &p.title, p.options, to_token(r, None)).await?;
            Ok(DevicePoll::Done(entry))
        }
        Err(e) => {
            let code = e.downcast_ref::<TokenError>().map(|te| te.code.clone()).unwrap_or_default();
            match code.as_str() {
                "authorization_pending" | "slow_down" => {
                    if code == "slow_down" {
                        p.interval = (p.interval + 5).min(60);
                    }
                    p.next_poll = t + p.interval;
                    hub.storage.set(&key, &p)?;
                    Ok(DevicePoll::Pending { interval: p.interval })
                }
                "access_denied" => {
                    hub.storage.delete(&key)?;
                    bail!("the sign-in was declined")
                }
                "expired_token" | "invalid_grant" => {
                    hub.storage.delete(&key)?;
                    bail!("the code expired before it was confirmed: start again")
                }
                // Transient (network, 5xx): keep the flow, try again later.
                _ => {
                    p.next_poll = t + p.interval;
                    hub.storage.set(&key, &p)?;
                    Err(e)
                }
            }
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

    /// One authenticated request: `send(token)` performs it; when `refused`
    /// holds for its answer the token is refreshed and the request sent once
    /// more, whose answer is returned whatever it is.
    pub async fn with_retry<T, F, Fut>(&self, mut send: F, refused: impl Fn(&T) -> bool) -> Result<T>
    where
        F: FnMut(String) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        let r = send(self.access_token().await?).await?;
        if !refused(&r) {
            return Ok(r);
        }
        send(self.refresh().await?).await
    }

    async fn refresh_locked(&self, t: Token) -> Result<Token> {
        let Some(refresh) = t.refresh_token.clone() else {
            self.mark_reauth(t);
            bail!("the access token expired and there is no refresh token: use Reconnect");
        };
        let cred = match (client(&self.hub, &self.domain, &self.spec), &t.client_id) {
            (Some(c), Some(id)) if c.client_id != *id => AppCredential { client_id: id.clone(), client_secret: String::new() },
            (None, Some(id)) => AppCredential { client_id: id.clone(), client_secret: String::new() },
            (Some(c), _) => c,
            (None, None) => bail!("application credentials for {} are missing", self.domain),
        };
        match token_request(&self.spec.token_url, &cred, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await {
            Ok(r) => {
                // Rotating refresh tokens: the old one is dead now, so the
                // new one is stored before anything uses the access token.
                let mut n = to_token(r, Some(refresh));
                n.client_id = t.client_id.clone();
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

    /// Ask the user to Reconnect although the token still works (e.g. the
    /// provider refused a request for a scope the link was not granted):
    /// marks the entry `reauth_required` once and posts `message` (a `hub` key).
    pub fn require_reauth(&self, message: crate::i18n::Msg) {
        if let Some(t) = token(&self.hub, &self.entry_id).filter(|t| !t.reauth) {
            self.mark_reauth_with(t, message);
        }
    }

    fn mark_reauth(&self, t: Token) {
        self.mark_reauth_with(t, crate::i18n::Msg::new("notify.oauth_expired.message"));
    }

    fn mark_reauth_with(&self, mut t: Token, message: crate::i18n::Msg) {
        t.reauth = true;
        let _ = store_token(&self.hub, &self.entry_id, &t);
        let stored = |prefix: &str| self.hub.storage.get::<ConfigEntry>(&format!("{prefix}{}", self.entry_id)).ok().flatten();
        let title = stored("config_entries/").or_else(|| stored("plugin_entries/")).map(|e| e.title).unwrap_or_else(|| self.domain.clone());
        tracing::warn!("oauth2 {}: entry {} needs reauthorization", self.domain, self.entry_id);
        self.hub.notify_msg(crate::i18n::Msg::new("notify.reauth.title").p("title", title), message);
    }
}

#[cfg(test)]
mod tests;
