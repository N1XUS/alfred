//! HTTP access to cameras: basic / digest auth, optional TLS verification,
//! credential-free error messages and URL redaction.

use crate::integrations::digest::DigestChallenge;
use anyhow::{anyhow, bail, Result};
use axum::body::Bytes;
use reqwest::header::{HeaderValue, AUTHORIZATION, WWW_AUTHENTICATE};
use reqwest::{Client, Method, Response, StatusCode};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMode {
    #[default]
    Basic,
    Digest,
}

impl AuthMode {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::to_ascii_lowercase).as_deref() {
            Some("digest") => AuthMode::Digest,
            _ => AuthMode::Basic,
        }
    }
}

#[derive(Clone, Default)]
pub struct Credentials {
    pub username: String,
    pub password: String,
    pub mode: AuthMode,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("username", &self.username).field("password", &"***").field("mode", &self.mode).finish()
    }
}

/// HTTP client for one camera (admin-configured URLs only).
#[derive(Clone)]
pub struct CamHttp {
    client: Client,
    /// Long-lived streams (no overall timeout, only connect timeout).
    stream_client: Client,
    pub creds: Option<Credentials>,
}

impl CamHttp {
    pub fn new(verify_ssl: bool, creds: Option<Credentials>) -> Self {
        let b = || {
            Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .danger_accept_invalid_certs(!verify_ssl)
                .redirect(reqwest::redirect::Policy::limited(3))
                .user_agent(concat!("Alfred/", env!("CARGO_PKG_VERSION")))
        };
        Self {
            client: crate::integrations::http_client(b().timeout(Duration::from_secs(10)), Some(Duration::from_secs(10))),
            stream_client: crate::integrations::http_client(b(), None),
            creds: creds.filter(|c| !c.username.is_empty() || !c.password.is_empty()),
        }
    }

    /// GET a still image / document. Status must be 2xx.
    pub async fn get_bytes(&self, url: &str) -> Result<(String, Bytes)> {
        let res = self.send(Method::GET, url, false).await?;
        let ct = content_type(&res);
        let body = res.bytes().await.map_err(clean)?;
        Ok((ct, body))
    }

    /// GET a long-running response (MJPEG, mp4 recording).
    pub async fn get_stream(&self, url: &str) -> Result<Response> {
        self.send(Method::GET, url, true).await
    }

    async fn send(&self, method: Method, url: &str, stream: bool) -> Result<Response> {
        let (url, url_creds) = split_userinfo(url)?;
        let creds = self.creds.clone().or(url_creds);
        let client = if stream { &self.stream_client } else { &self.client };
        let mut req = client.request(method.clone(), url.clone());
        if let Some(c) = creds.as_ref().filter(|c| c.mode == AuthMode::Basic) {
            req = req.basic_auth(&c.username, Some(&c.password));
        }
        let res = req.send().await.map_err(clean)?;
        if res.status() == StatusCode::UNAUTHORIZED {
            if let Some(c) = creds.as_ref() {
                let challenge = res.headers().get_all(WWW_AUTHENTICATE).iter().filter_map(|h| h.to_str().ok()).find_map(DigestChallenge::parse);
                if let Some(ch) = challenge {
                    let path = path_and_query(&url);
                    let header = ch.respond(method.as_str(), &path, &c.username, &c.password, 1, &crate::integrations::digest::cnonce());
                    let res = client
                        .request(method, url.clone())
                        .header(AUTHORIZATION, HeaderValue::from_str(&header).map_err(|_| anyhow!("bad digest header"))?)
                        .send()
                        .await
                        .map_err(clean)?;
                    return check(res, &url);
                }
            }
        }
        check(res, &url)
    }
}

fn check(res: Response, url: &url::Url) -> Result<Response> {
    let st = res.status();
    if !st.is_success() {
        bail!("{} from {}", st, redact_url(url.as_str()));
    }
    Ok(res)
}

pub fn content_type(res: &Response) -> String {
    res.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_owned()
}

/// reqwest errors embed the full URL (with credentials and query); drop it.
pub fn clean(e: reqwest::Error) -> anyhow::Error {
    anyhow!("{}", e.without_url())
}

/// Split `user:pass@` out of an http(s) URL.
pub fn split_userinfo(raw: &str) -> Result<(url::Url, Option<Credentials>)> {
    let mut u = url::Url::parse(raw).map_err(|_| anyhow!("invalid URL {}", redact_url(raw)))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("unsupported URL scheme {}", u.scheme());
    }
    let creds = if !u.username().is_empty() || u.password().is_some() {
        let dec = |s: &str| url::form_urlencoded::parse(format!("x={s}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default();
        Some(Credentials { username: dec(u.username()), password: dec(u.password().unwrap_or("")), mode: AuthMode::Basic })
    } else {
        None
    };
    let _ = u.set_username("");
    let _ = u.set_password(None);
    Ok((u, creds))
}

fn path_and_query(u: &url::Url) -> String {
    match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().to_owned(),
    }
}

/// Replace the `user:pass@` part of any URL (rtsp, http, …) with `***@`.
/// Also masks common credential query parameters.
pub fn redact_url(s: &str) -> String {
    let mut out = s.to_owned();
    if let Some(scheme_end) = out.find("://") {
        let rest = &out[scheme_end + 3..];
        let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        if let Some(at) = rest[..auth_end].rfind('@') {
            out = format!("{}***@{}", &out[..scheme_end + 3], &rest[at + 1..]);
        }
    }
    for key in ["password=", "pwd=", "pass=", "user=", "username=", "token=", "authSig=", "api_key="] {
        let mut from = 0;
        while let Some(i) = out[from..].to_ascii_lowercase().find(&key.to_ascii_lowercase()) {
            let start = from + i + key.len();
            let before = if from + i == 0 { '?' } else { out.as_bytes()[from + i - 1] as char };
            if !matches!(before, '?' | '&' | ';') {
                from = start;
                continue;
            }
            let end = out[start..].find(['&', '#', ' ']).map(|e| start + e).unwrap_or(out.len());
            out.replace_range(start..end, "***");
            from = start + 3;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials() {
        assert_eq!(redact_url("rtsp://admin:s3cr3t@192.168.1.5:554/Streaming/Channels/101"), "rtsp://***@192.168.1.5:554/Streaming/Channels/101");
        assert_eq!(redact_url("http://cam/snap.cgi?user=admin&pwd=x&chn=1"), "http://cam/snap.cgi?user=***&pwd=***&chn=1");
        assert_eq!(redact_url("http://cam/a@b"), "http://cam/a@b");
        assert_eq!(redact_url("http://u@cam/x"), "http://***@cam/x");
        assert_eq!(redact_url("no url"), "no url");
    }

    #[test]
    fn splits_userinfo() {
        let (u, c) = split_userinfo("http://ad%40min:p%3Ass@cam.local/snap.jpg").unwrap();
        assert_eq!(u.as_str(), "http://cam.local/snap.jpg");
        let c = c.unwrap();
        assert_eq!((c.username.as_str(), c.password.as_str()), ("ad@min", "p:ss"));
        assert!(split_userinfo("file:///etc/passwd").is_err());
        assert!(format!("{c:?}").contains("***") && !format!("{c:?}").contains("p:ss"));
    }
}
