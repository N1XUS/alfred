//! Frigate HTTP API client: basic auth (port 5000 / reverse proxies) and the
//! Frigate 0.14+ JWT login (`POST /api/login` → `frigate_token` cookie, sent
//! back as cookie + bearer) for the authenticated port 8971.
//!
//! Errors never contain credentials or full URLs (see [`clean`], [`redact_url`]).

use crate::integrations::camera::http::{clean, redact_url};
use anyhow::{anyhow, bail, Result};
use axum::body::Bytes;
use parking_lot::Mutex;
use reqwest::header::{COOKIE, SET_COOKIE};
use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{json, Value};
use std::time::Duration;

const COOKIE_NAME: &str = "frigate_token";

pub struct Api {
    /// Base URL without credentials, query or trailing slash.
    pub base: url::Url,
    pub creds: Option<(String, String)>,
    client: Client,
    /// Long-lived responses (clips): connect timeout only.
    stream_client: Client,
    token: Mutex<Option<String>>,
    /// One login at a time: a burst of 401s (several viewers) shares one login.
    login_lock: tokio::sync::Mutex<()>,
}

impl Api {
    pub fn new(base: url::Url, creds: Option<(String, String)>, verify_ssl: bool) -> Self {
        let b = || {
            Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .danger_accept_invalid_certs(!verify_ssl)
                .redirect(reqwest::redirect::Policy::limited(3))
                .user_agent(concat!("Alfred/", env!("CARGO_PKG_VERSION")))
        };
        Self {
            base,
            creds,
            client: crate::integrations::http_client(b().timeout(Duration::from_secs(15)), Some(Duration::from_secs(15))),
            stream_client: crate::integrations::http_client(b(), None),
            token: Mutex::new(None),
            login_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// `<base><path_and_query>` (no credentials).
    pub fn url(&self, path_and_query: &str) -> String {
        format!("{}{}", self.base.as_str().trim_end_matches('/'), path_and_query)
    }

    fn request(&self, method: Method, path_and_query: &str, stream: bool) -> reqwest::RequestBuilder {
        let client = if stream { &self.stream_client } else { &self.client };
        let r = client.request(method, self.url(path_and_query));
        if let Some(t) = self.token.lock().clone() {
            return r.bearer_auth(&t).header(COOKIE, format!("{COOKIE_NAME}={t}"));
        }
        match &self.creds {
            Some((u, p)) => r.basic_auth(u, Some(p)),
            None => r,
        }
    }

    /// `POST /api/login` (Frigate 0.14+ authentication); stores the JWT.
    /// Rejected logins share the router login budget ([`crate::integrations::router_presence::LoginGate`]):
    /// a few per 15 min, so a wrong password can't hammer Frigate (or trip its lockout).
    async fn login(&self) -> Result<()> {
        use crate::integrations::router_presence as rp;
        let Some((u, p)) = &self.creds else { bail!("Frigate requires authentication: set username and password") };
        let key = format!("frigate:{}", self.base.as_str());
        rp::may_login(&key).map_err(|e| anyhow!("Frigate: {e}"))?;
        let res = self.client.post(self.url("/api/login")).json(&json!({ "user": u, "password": p })).send().await.map_err(clean)?;
        let st = res.status();
        if matches!(st, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            rp::login_done(&key, true);
        }
        if !st.is_success() {
            bail!("Frigate login failed: {st}");
        }
        rp::login_done(&key, false);
        let token = res
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .find_map(|c| c.split(';').next()?.trim().strip_prefix(&format!("{COOKIE_NAME}=")).map(str::to_owned))
            .filter(|t| !t.is_empty())
            .ok_or_else(|| anyhow!("Frigate login returned no {COOKIE_NAME} cookie"))?;
        *self.token.lock() = Some(token);
        Ok(())
    }

    /// Send a request; on 401 with credentials, log in once and retry. Status unchecked.
    pub async fn send(&self, method: Method, path_and_query: &str, stream: bool) -> Result<Response> {
        let res = self.request(method.clone(), path_and_query, stream).send().await.map_err(clean)?;
        if res.status() != StatusCode::UNAUTHORIZED || self.creds.is_none() {
            return Ok(res);
        }
        let used = self.token.lock().clone();
        {
            let _one = self.login_lock.lock().await;
            // Another request already logged in again meanwhile: just retry with its token.
            let current = self.token.lock().clone();
            if current.is_none() || current == used {
                *self.token.lock() = None;
                self.login().await?;
            }
        }
        self.request(method, path_and_query, stream).send().await.map_err(clean)
    }

    /// GET, status must be 2xx.
    pub async fn get(&self, path_and_query: &str, stream: bool) -> Result<Response> {
        let res = self.send(Method::GET, path_and_query, stream).await?;
        let st = res.status();
        if !st.is_success() {
            bail!("{st} from {}", redact_url(&self.url(strip_query(path_and_query))));
        }
        Ok(res)
    }

    pub async fn get_json(&self, path_and_query: &str) -> Result<Value> {
        self.get(path_and_query, false).await?.json().await.map_err(clean)
    }

    pub async fn get_text(&self, path_and_query: &str) -> Result<String> {
        self.get(path_and_query, false).await?.text().await.map_err(clean)
    }

    pub async fn get_bytes(&self, path_and_query: &str) -> Result<(String, Bytes)> {
        let res = self.get(path_and_query, false).await?;
        let ct = crate::integrations::camera::http::content_type(&res);
        Ok((ct, res.bytes().await.map_err(clean)?))
    }
}

fn strip_query(p: &str) -> &str {
    p.split_once('?').map(|(a, _)| a).unwrap_or(p)
}

#[cfg(test)]
mod tests {
    //! A mock Frigate on 127.0.0.1 (never a real server).
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn rejected_logins_are_rate_limited() {
        let logins = Arc::new(AtomicUsize::new(0));
        let l = logins.clone();
        let app = axum::Router::new()
            .route(
                "/api/login",
                axum::routing::post(move || {
                    l.fetch_add(1, Ordering::SeqCst);
                    async { StatusCode::UNAUTHORIZED }
                }),
            )
            .fallback(|| async { StatusCode::UNAUTHORIZED });
        let host = crate::integrations::router_presence::testkit::serve(app).await;
        let api = Api::new(url::Url::parse(&format!("http://{host}")).unwrap(), Some(("admin".into(), "fake-wrong".into())), true);
        let mut last = String::new();
        for _ in 0..10 {
            last = api.get_json("/api/stats").await.unwrap_err().to_string();
        }
        assert_eq!(logins.load(Ordering::SeqCst), crate::integrations::router_presence::LOGIN_MAX_FAILS);
        assert!(last.contains("login paused"), "{last}");
    }
}
