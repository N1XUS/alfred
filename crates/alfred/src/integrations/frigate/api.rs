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
            client: b().timeout(Duration::from_secs(15)).build().unwrap_or_default(),
            stream_client: b().build().unwrap_or_default(),
            token: Mutex::new(None),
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
    async fn login(&self) -> Result<()> {
        let Some((u, p)) = &self.creds else { bail!("Frigate requires authentication: set username and password") };
        let res = self.client.post(self.url("/api/login")).json(&json!({ "user": u, "password": p })).send().await.map_err(clean)?;
        if !res.status().is_success() {
            bail!("Frigate login failed: {}", res.status());
        }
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
        *self.token.lock() = None;
        self.login().await?;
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
