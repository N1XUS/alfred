//! Spotify Web API client: bearer requests with refresh-on-401 (tokens from
//! the generic OAuth2 session), error mapping (429 Retry-After, 403
//! PREMIUM_REQUIRED, 404 NO_ACTIVE_DEVICE, 403 "Insufficient client scope" →
//! the entry is marked `reauth_required`).
//!
//! Tokens never appear in errors or logs: errors carry only the HTTP status
//! and Spotify's (truncated) error message / reason.

use crate::integrations::oauth2;
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub const ACCOUNTS_URL: &str = "https://accounts.spotify.com";
pub const API_URL: &str = "https://api.spotify.com";

#[derive(Debug, Clone, PartialEq)]
pub enum SpotifyError {
    RateLimited(Duration),
    PremiumRequired,
    NoActiveDevice,
    Unauthorized,
    /// The link lacks a scope this request needs (linked before the scope was
    /// added): the user must Reconnect to grant it.
    InsufficientScope,
    Http(u16, String),
}

impl std::fmt::Display for SpotifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited(d) => write!(f, "Spotify rate limit reached: retry in {} s", d.as_secs()),
            Self::PremiumRequired => write!(f, "Spotify Premium is required to control playback"),
            Self::NoActiveDevice => write!(f, "no active Spotify device: start Spotify on a device or pick one as source"),
            Self::Unauthorized => write!(f, "Spotify rejected the access token"),
            Self::InsufficientScope => write!(f, "this Spotify link was made before this feature existed and lacks the permission it needs: use Reconnect on the Spotify integration to grant it"),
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
        401 | 403 if msg.to_ascii_lowercase().contains("insufficient client scope") => SpotifyError::InsufficientScope,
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

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    pub api: String,
}

impl Client {
    pub fn new(api: &str) -> Self {
        let http = crate::integrations::http_client(reqwest::Client::builder().timeout(Duration::from_secs(15)).connect_timeout(Duration::from_secs(8)), Some(Duration::from_secs(15)));
        Self { http, api: api.trim_end_matches('/').to_owned() }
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

/// An authorized session: bearer tokens from the generic OAuth2 session
/// (refreshed before expiry), refreshed and retried once on 401.
pub struct Session {
    pub client: Client,
    auth: Arc<oauth2::Session>,
}

impl Session {
    pub fn new(client: Client, auth: Arc<oauth2::Session>) -> Self {
        Self { client, auth }
    }

    pub async fn request(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Option<Value>> {
        let send = |tok: String| {
            let method = method.clone();
            async move { Ok(self.client.call(&tok, method, path, body).await) }
        };
        let r = self.auth.with_retry(send, |r| matches!(r, Err(e) if spotify_error(e) == Some(&SpotifyError::Unauthorized))).await?;
        if matches!(&r, Err(e) if spotify_error(e) == Some(&SpotifyError::InsufficientScope)) {
            // Only now, when a request actually needs a newer scope: ask to Reconnect.
            self.auth.require_reauth(crate::i18n::Msg::new("notify.oauth_scope.message"));
        }
        r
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
