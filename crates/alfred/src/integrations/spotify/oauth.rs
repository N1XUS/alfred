//! Spotify OAuth2 Authorization Code flow with PKCE (RFC 7636, S256).
//!
//! Pending authorizations live in hub storage under `spotify/pending/<state>`
//! (entry id, PKCE verifier, redirect URI, creation time). The random `state`
//! is the credential of the redirect: it is single-use and expires after 15
//! minutes. Verifiers and codes are never logged.

use crate::core::Hub;
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const SCOPES: &[&str] = &[
    "user-read-playback-state",
    "user-modify-playback-state",
    "user-read-currently-playing",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-library-read",
    "user-read-recently-played",
    "user-top-read",
    "user-read-private",
];
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8123/api/spotify/callback";
/// Pending authorizations expire after this many seconds.
pub const PENDING_TTL_SECS: i64 = 15 * 60;
/// A pending authorization is reused (same link) while younger than this.
const REUSE_SECS: i64 = 10 * 60;
const K_PENDING: &str = "spotify/pending/";

const UNRESERVED: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

/// 64-character PKCE code verifier from the unreserved alphabet.
pub fn new_verifier() -> String {
    let mut r = rand::thread_rng();
    (0..64).map(|_| UNRESERVED[r.gen_range(0..UNRESERVED.len())] as char).collect()
}

/// S256 code challenge: BASE64URL-NOPAD(SHA256(verifier)).
pub fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// 128-bit random state (32 lowercase hex chars).
pub fn new_state() -> String {
    let b: [u8; 16] = rand::thread_rng().gen();
    hex::encode(b)
}

fn valid_state(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub fn authorize_url(accounts: &str, client_id: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    let mut u = url::Url::parse(&format!("{}/authorize", accounts.trim_end_matches('/'))).expect("accounts base url");
    u.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", challenge)
        .append_pair("state", state)
        .append_pair("scope", &SCOPES.join(" "));
    u.to_string()
}

/// Spotify only accepts `https://` redirect URIs or plain-HTTP loopback IPs
/// (`localhost` is rejected since 2025).
pub fn check_redirect_uri(s: &str) -> Result<String> {
    let u = url::Url::parse(s.trim()).map_err(|_| anyhow!("redirect_uri is not a valid URL"))?;
    let loopback = matches!(u.host_str(), Some("127.0.0.1") | Some("[::1]"));
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => bail!("redirect_uri must use https:// or a loopback address (http://127.0.0.1:<port>/api/spotify/callback): Spotify rejects other redirect URIs"),
    }
    if u.fragment().is_some() {
        bail!("redirect_uri must not contain a fragment");
    }
    Ok(u.to_string())
}

/// Extract `(code, state)` from a pasted redirect URL (or its query string).
pub fn parse_authorization_response(s: &str) -> Result<(String, String)> {
    let s = s.trim();
    let query = match url::Url::parse(s) {
        Ok(u) => u.query().unwrap_or_default().to_owned(),
        Err(_) => s.trim_start_matches('?').to_owned(),
    };
    let mut code = None;
    let mut state = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => bail!("Spotify authorization was refused ({})", v.chars().take(80).collect::<String>()),
            _ => {}
        }
    }
    match (code.filter(|c| !c.is_empty()), state.filter(|s| !s.is_empty())) {
        (Some(c), Some(st)) => Ok((c, st)),
        _ => bail!("authorization_response must be the full URL Spotify redirected to (with code and state)"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    pub entry_id: String,
    pub verifier: String,
    pub redirect_uri: String,
    /// Unix seconds.
    pub created: i64,
}

impl Pending {
    pub fn expired(&self, now: i64) -> bool {
        now - self.created > PENDING_TTL_SECS || now < self.created - 60
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Drop expired pending authorizations.
fn prune(hub: &Arc<Hub>, now: i64) -> Vec<(String, Pending)> {
    let all = hub.storage.scan::<Pending>(K_PENDING).unwrap_or_default();
    let mut live = vec![];
    for (k, p) in all {
        if p.expired(now) {
            let _ = hub.storage.delete(&k);
        } else {
            live.push((k.trim_start_matches(K_PENDING).to_owned(), p));
        }
    }
    live
}

/// The pending authorization of an entry (reused while fresh and for the
/// same redirect URI), or a new one. Returns `(state, pending)`.
pub fn pending_for_entry(hub: &Arc<Hub>, entry_id: &str, redirect_uri: &str) -> Result<(String, Pending)> {
    let t = now();
    let live = prune(hub, t);
    if let Some((s, p)) = live.into_iter().filter(|(_, p)| p.entry_id == entry_id && p.redirect_uri == redirect_uri && t - p.created < REUSE_SECS).max_by_key(|(_, p)| p.created) {
        return Ok((s, p));
    }
    let state = new_state();
    let p = Pending { entry_id: entry_id.to_owned(), verifier: new_verifier(), redirect_uri: redirect_uri.to_owned(), created: t };
    hub.storage.set(&format!("{K_PENDING}{state}"), &p)?;
    Ok((state, p))
}

/// Consume a pending authorization (single use).
pub fn take_pending(hub: &Arc<Hub>, state: &str) -> Result<Pending> {
    let gone = || anyhow!("unknown or expired authorization request: open the newest Spotify link (reload the Spotify entry to get a new one)");
    if !valid_state(state) {
        return Err(gone());
    }
    let key = format!("{K_PENDING}{state}");
    let p: Pending = hub.storage.get(&key)?.ok_or_else(gone)?;
    hub.storage.delete(&key)?;
    if p.expired(now()) {
        return Err(gone());
    }
    Ok(p)
}

/// Remove all pending authorizations of an entry (after linking).
pub fn clear_entry(hub: &Arc<Hub>, entry_id: &str) {
    for (s, p) in prune(hub, now()) {
        if p.entry_id == entry_id {
            let _ = hub.storage.delete(&format!("{K_PENDING}{s}"));
        }
    }
}

#[cfg(test)]
pub(super) fn insert_pending(hub: &Arc<Hub>, state: &str, p: &Pending) {
    hub.storage.set(&format!("{K_PENDING}{state}"), p).unwrap();
}
