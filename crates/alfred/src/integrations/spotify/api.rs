//! Spotify Web API client: token endpoint (code exchange, refresh with
//! rotation), bearer requests with refresh-on-401, error mapping (429
//! Retry-After, 403 PREMIUM_REQUIRED, 404 NO_ACTIVE_DEVICE).
//!
//! Tokens never appear in errors or logs: errors carry only the HTTP status
//! and Spotify's (truncated) error message / reason.

use crate::core::Hub;
use anyhow::{anyhow, Result};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const ACCOUNTS_URL: &str = "https://accounts.spotify.com";
pub const API_URL: &str = "https://api.spotify.com";
/// Refresh this long before the access token expires.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub enum SpotifyError {
    /// The refresh token was revoked / is invalid: the account must be linked again.
    AuthRevoked(String),
    /// Token endpoint error (other than a revoked grant).
    Token(String),
    RateLimited(Duration),
    PremiumRequired,
    NoActiveDevice,
    Unauthorized,
    Http(u16, String),
}

impl std::fmt::Display for SpotifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthRevoked(d) => write!(f, "Spotify authorization is no longer valid ({d}): link the account again"),
            Self::Token(d) => write!(f, "Spotify token request failed: {d}"),
            Self::RateLimited(d) => write!(f, "Spotify rate limit reached: retry in {} s", d.as_secs()),
            Self::PremiumRequired => write!(f, "Spotify Premium is required to control playback"),
            Self::NoActiveDevice => write!(f, "no active Spotify device: start Spotify on a device or pick one as source"),
            Self::Unauthorized => write!(f, "Spotify rejected the access token"),
            Self::Http(s, m) => write!(f, "Spotify API error {s}: {m}"),
        }
    }
}

impl std::error::Error for SpotifyError {}

pub fn spotify_error(e: &anyhow::Error) -> Option<&SpotifyError> {
    e.downcast_ref::<SpotifyError>()
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(160).collect()
}

/// Map a non-2xx Web API response.
pub fn map_api_error(status: u16, retry_after: Option<&str>, body: &str) -> SpotifyError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let err = &v["error"];
    let reason = err["reason"].as_str().unwrap_or_default();
    let msg = err["message"].as_str().or_else(|| err.as_str()).unwrap_or_default();
    match status {
        429 => SpotifyError::RateLimited(Duration::from_secs(retry_after.and_then(|r| r.trim().parse::<u64>().ok()).unwrap_or(5).clamp(1, 3600))),
        401 => SpotifyError::Unauthorized,
        403 if reason == "PREMIUM_REQUIRED" || msg.to_ascii_lowercase().contains("premium required") => SpotifyError::PremiumRequired,
        404 if reason == "NO_ACTIVE_DEVICE" => SpotifyError::NoActiveDevice,
        _ => {
            let m = match (msg, reason) {
                ("", "") => "request failed".to_owned(),
                (m, "") => clip(m),
                ("", r) => clip(r),
                (m, r) => format!("{} ({})", clip(m), clip(r)),
            };
            SpotifyError::Http(status, m)
        }
    }
}

/// Map a token endpoint error (`{"error": "...", "error_description": "..."}`).
pub fn map_token_error(status: u16, body: &str) -> SpotifyError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let code = v["error"].as_str().unwrap_or_default();
    let desc = v["error_description"].as_str().unwrap_or(code);
    match code {
        "invalid_grant" => SpotifyError::AuthRevoked(clip(desc)),
        "" => SpotifyError::Token(format!("HTTP {status}")),
        "invalid_client" => SpotifyError::Token(format!("invalid_client: check client_id / client_secret and that the redirect URI is registered in your Spotify app ({})", clip(desc))),
        c => SpotifyError::Token(format!("{}: {}", clip(c), clip(desc))),
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default = "default_expiry")]
    pub expires_in: u64,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

fn default_expiry() -> u64 {
    3600
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    pub accounts: String,
    pub api: String,
    pub client_id: String,
    client_secret: Option<String>,
}

impl Client {
    pub fn new(accounts: &str, api: &str, client_id: &str, client_secret: Option<String>) -> Self {
        let http = crate::integrations::http_client(reqwest::Client::builder().timeout(Duration::from_secs(15)).connect_timeout(Duration::from_secs(8)), Some(Duration::from_secs(15)));
        Self { http, accounts: accounts.trim_end_matches('/').to_owned(), api: api.trim_end_matches('/').to_owned(), client_id: client_id.to_owned(), client_secret: client_secret.filter(|s| !s.is_empty()) }
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenSet> {
        let body = {
            let mut b = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in form {
                b.append_pair(k, v);
            }
            // PKCE public client: client_id in the body; with a secret, Basic auth as well.
            b.append_pair("client_id", &self.client_id);
            b.finish()
        };
        let mut req = self.http.post(format!("{}/api/token", self.accounts)).header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(body);
        if let Some(sec) = &self.client_secret {
            let basic = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", self.client_id, sec));
            req = req.header(reqwest::header::AUTHORIZATION, format!("Basic {basic}"));
        }
        let resp = req.send().await.map_err(|e| anyhow!("Spotify token request failed: {}", net_kind(&e)))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(map_token_error(status, &text).into());
        }
        let t: TokenSet = serde_json::from_str(&text).map_err(|_| anyhow!("Spotify token response could not be parsed"))?;
        if t.access_token.is_empty() {
            return Err(anyhow!("Spotify token response has no access token"));
        }
        Ok(t)
    }

    pub async fn exchange_code(&self, code: &str, verifier: &str, redirect_uri: &str) -> Result<TokenSet> {
        self.token_request(&[("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect_uri), ("code_verifier", verifier)]).await
    }

    pub async fn refresh(&self, refresh_token: &str) -> Result<TokenSet> {
        self.token_request(&[("grant_type", "refresh_token"), ("refresh_token", refresh_token)]).await
    }

    /// One Web API request. `path` starts with `/v1/` and may carry a query.
    /// 204 / empty bodies are `None`.
    pub async fn call(&self, access: &str, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Option<Value>> {
        let mut req = self.http.request(method.clone(), format!("{}{}", self.api, path)).bearer_auth(access);
        match body {
            Some(b) => req = req.json(b),
            None if method != reqwest::Method::GET => req = req.header(reqwest::header::CONTENT_LENGTH, "0"),
            None => {}
        }
        let resp = req.send().await.map_err(|e| anyhow!("Spotify request failed: {}", net_kind(&e)))?;
        let status = resp.status().as_u16();
        let retry = resp.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let text = resp.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(map_api_error(status, retry.as_deref(), &text).into());
        }
        if status == 204 || text.trim().is_empty() {
            return Ok(None);
        }
        // Some command endpoints answer 200 with a non-JSON snapshot id.
        Ok(Some(serde_json::from_str(&text).unwrap_or(Value::Null)))
    }
}

fn net_kind(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "connection failed"
    } else {
        "network error"
    }
}

struct Tokens {
    access: String,
    expires: Instant,
    refresh: String,
}

/// An authorized session: refreshes the access token before expiry and on
/// 401, and persists rotated refresh tokens into the entry options.
pub struct Session {
    pub client: Client,
    hub: Arc<Hub>,
    entry_id: String,
    tokens: tokio::sync::Mutex<Tokens>,
}

impl Session {
    pub fn new(client: Client, hub: Arc<Hub>, entry_id: &str, refresh_token: &str) -> Self {
        Self { client, hub, entry_id: entry_id.to_owned(), tokens: tokio::sync::Mutex::new(Tokens { access: String::new(), expires: Instant::now(), refresh: refresh_token.to_owned() }) }
    }

    /// Seed with a fresh token set (right after the code exchange).
    pub async fn seed(&self, t: &TokenSet) {
        let mut g = self.tokens.lock().await;
        g.access = t.access_token.clone();
        g.expires = Instant::now() + Duration::from_secs(t.expires_in);
        if let Some(r) = t.refresh_token.as_ref().filter(|r| !r.is_empty()) {
            g.refresh = r.clone();
        }
    }

    async fn access(&self, force: bool) -> Result<String> {
        let mut g = self.tokens.lock().await;
        if !force && !g.access.is_empty() && Instant::now() + EXPIRY_MARGIN < g.expires {
            return Ok(g.access.clone());
        }
        let t = self.client.refresh(&g.refresh).await?;
        g.access = t.access_token.clone();
        g.expires = Instant::now() + Duration::from_secs(t.expires_in);
        if let Some(r) = t.refresh_token.filter(|r| !r.is_empty() && *r != g.refresh) {
            g.refresh = r.clone();
            let mut o = Map::new();
            o.insert("refresh_token".into(), Value::String(r));
            if let Err(e) = super::super::tvcommon::persist_options(&self.hub, &self.entry_id, o) {
                tracing::warn!("spotify: storing the rotated refresh token: {e:#}");
            }
        }
        Ok(g.access.clone())
    }

    /// Bearer request; refreshes and retries once on 401.
    pub async fn request(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Option<Value>> {
        let tok = self.access(false).await?;
        match self.client.call(&tok, method.clone(), path, body).await {
            Err(e) if spotify_error(&e) == Some(&SpotifyError::Unauthorized) => {
                let tok = self.access(true).await?;
                self.client.call(&tok, method, path, body).await
            }
            r => r,
        }
    }

    pub async fn get(&self, path: &str) -> Result<Option<Value>> {
        self.request(reqwest::Method::GET, path, None).await
    }
}

/// `path?k=v&…` with proper encoding.
pub fn with_query(path: &str, q: &[(&str, &str)]) -> String {
    if q.is_empty() {
        return path.to_owned();
    }
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in q {
        s.append_pair(k, v);
    }
    format!("{path}?{}", s.finish())
}
