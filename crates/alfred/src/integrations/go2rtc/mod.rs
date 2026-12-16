//! go2rtc (<https://github.com/AlexxIT/go2rtc>): an external streaming server
//! (default API port 1984) that does every heavy video job for the hub.
//!
//! - Cameras with a stream source are registered in it on demand
//!   (`PUT /api/streams?name=alfred_<object_id>&src=<url>`).
//! - Browser live view (WebRTC / MSE) uses its WebSocket API `/api/ws?src=`;
//!   the hub proxies that socket at `/api/webrtc/<entity_id>` so browsers never
//!   need go2rtc's address or credentials.
//! - Snapshots / MJPEG for stream-only cameras: `/api/frame.jpeg`, `/api/stream.mjpeg`.
//! - `camera.record`: `/api/stream.mp4?src=…&duration=N`, written to the media folder.
//! - Optionally its own configured streams become camera entities.

#[cfg(test)]
mod tests;

use super::camera::http::{clean, redact_url, AuthMode, CamHttp, Credentials};
use super::camera::{self, CameraSource, Image, Upstream, WsTarget};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::Attributes;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const DOMAIN: &str = "go2rtc";
/// Prefix of streams the hub registers (not imported back as cameras).
pub const OWN_PREFIX: &str = "alfred_";

static ACTIVE: Lazy<Mutex<Option<Weak<Go2rtc>>>> = Lazy::new(Default::default);

/// The loaded go2rtc server (single instance).
pub fn active() -> Option<Arc<Go2rtc>> {
    ACTIVE.lock().as_ref().and_then(Weak::upgrade)
}

pub struct Go2rtc {
    /// API base without credentials, no trailing slash.
    base: url::Url,
    creds: Option<(String, String)>,
    http: CamHttp,
    /// Optional base URL handed to media players (play_stream); defaults to `base`.
    public_base: Option<String>,
    /// name → source registered by us (avoid re-PUTting on every request).
    registered: Mutex<HashMap<String, String>>,
}

/// One stream from `GET /api/streams`.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamInfo {
    pub name: String,
    pub producers: Vec<String>,
    pub consumers: usize,
}

/// Parse `GET /api/streams`: `{name: {producers: [{url,…}], consumers: [...]}}`
/// (null values for streams without activity).
pub fn parse_streams(v: &Value) -> Vec<StreamInfo> {
    let Some(o) = v.as_object() else { return vec![] };
    let mut out: Vec<StreamInfo> = o
        .iter()
        .map(|(name, s)| StreamInfo {
            name: name.clone(),
            producers: s["producers"].as_array().map(|a| a.iter().filter_map(|p| p["url"].as_str().map(redact_url)).collect()).unwrap_or_default(),
            consumers: s["consumers"].as_array().map(Vec::len).unwrap_or(0),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

impl Go2rtc {
    pub fn new(base_url: &str, username: Option<String>, password: Option<String>, public_base: Option<String>) -> Result<Self> {
        let (mut base, url_creds) = camera::http::split_userinfo(base_url.trim())?;
        base.set_query(None);
        let path = base.path().trim_end_matches('/').to_owned();
        base.set_path(&path);
        let creds = match (username.filter(|u| !u.is_empty()), password) {
            (Some(u), p) => Some((u, p.unwrap_or_default())),
            _ => url_creds.map(|c| (c.username, c.password)),
        };
        let http = CamHttp::new(true, creds.as_ref().map(|(u, p)| Credentials { username: u.clone(), password: p.clone(), mode: AuthMode::Basic }));
        Ok(Self { base, creds, http, public_base: public_base.filter(|s| !s.is_empty()), registered: Mutex::new(HashMap::new()) })
    }

    pub fn url(&self, path_and_query: &str) -> String {
        format!("{}{}", self.base.as_str().trim_end_matches('/'), path_and_query)
    }

    /// URL for clients outside the hub (media players): no credentials.
    pub fn public_url(&self, path_and_query: &str) -> String {
        match &self.public_base {
            Some(b) => format!("{}{}", b.trim_end_matches('/'), path_and_query),
            None => self.url(path_and_query),
        }
    }

    fn client(&self) -> reqwest::Client {
        crate::integrations::http_client(
            reqwest::Client::builder().timeout(Duration::from_secs(10)).connect_timeout(Duration::from_secs(5)),
            Some(Duration::from_secs(10)),
        )
    }

    fn req(&self, method: reqwest::Method, path_and_query: &str) -> reqwest::RequestBuilder {
        let r = self.client().request(method, self.url(path_and_query));
        match &self.creds {
            Some((u, p)) => r.basic_auth(u, Some(p)),
            None => r,
        }
    }

    pub async fn streams(&self) -> Result<Value> {
        let res = self.req(reqwest::Method::GET, "/api/streams").send().await.map_err(clean)?;
        if !res.status().is_success() {
            bail!("go2rtc: {}", res.status());
        }
        res.json().await.map_err(clean)
    }

    /// go2rtc version info (`/api`).
    pub async fn info(&self) -> Result<Value> {
        let res = self.req(reqwest::Method::GET, "/api").send().await.map_err(clean)?;
        if !res.status().is_success() {
            bail!("go2rtc: {}", res.status());
        }
        res.json().await.map_err(clean)
    }

    /// Create (or update) stream `name` with source `src`. Idempotent and cached.
    pub async fn ensure_stream(&self, name: &str, src: &str) -> Result<()> {
        if self.registered.lock().get(name).is_some_and(|s| s == src) {
            return Ok(());
        }
        let q = format!("/api/streams?name={}&src={}", camera::urlenc(name), camera::urlenc(src));
        let res = self.req(reqwest::Method::PUT, &q).send().await.map_err(clean)?;
        if !res.status().is_success() {
            let res2 = self.req(reqwest::Method::PATCH, &q).send().await.map_err(clean)?;
            if !res2.status().is_success() {
                bail!("go2rtc refused stream {name}: {}", res.status());
            }
        }
        tracing::info!("go2rtc: registered stream {name} ({})", redact_url(src));
        self.registered.lock().insert(name.to_owned(), src.to_owned());
        Ok(())
    }

    pub fn ws_url(&self, name: &str) -> String {
        let http = self.url(&format!("/api/ws?src={}", camera::urlenc(name)));
        if let Some(rest) = http.strip_prefix("https://") {
            format!("wss://{rest}")
        } else {
            format!("ws://{}", http.trim_start_matches("http://"))
        }
    }

    pub fn ws_target(&self, name: &str) -> WsTarget {
        WsTarget { url: self.ws_url(name), basic: self.creds.clone() }
    }

    pub async fn frame(&self, name: &str) -> Result<Image> {
        let (ct, bytes) = self.http.get_bytes(&self.url(&format!("/api/frame.jpeg?src={}", camera::urlenc(name)))).await?;
        if bytes.is_empty() {
            bail!("go2rtc returned an empty frame");
        }
        Ok(Image { content_type: if ct.starts_with("image/") { ct } else { "image/jpeg".into() }, bytes })
    }

    pub async fn mjpeg(&self, name: &str) -> Result<Upstream> {
        let res = self.http.get_stream(&self.url(&format!("/api/stream.mjpeg?src={}", camera::urlenc(name)))).await?;
        Ok(Upstream::from_response(res))
    }

    /// An mp4 of `duration` seconds (go2rtc remuxes; nothing is decoded on the hub).
    pub async fn record(&self, name: &str, duration: u64) -> Result<Upstream> {
        let res = self.http.get_stream(&self.url(&format!("/api/stream.mp4?src={}&duration={duration}", camera::urlenc(name)))).await?;
        Ok(Upstream::from_response(res))
    }
}

/// A stream configured in go2rtc itself, exposed as a camera.
struct StreamCamera {
    g: Arc<Go2rtc>,
    name: String,
    interval: Duration,
}

#[async_trait]
impl CameraSource for StreamCamera {
    async fn snapshot(&self) -> Result<Image> {
        self.g.frame(&self.name).await
    }
    async fn mjpeg(&self) -> Result<Option<Upstream>> {
        Ok(Some(self.g.mjpeg(&self.name).await?))
    }
    fn live_ws(&self) -> Option<WsTarget> {
        Some(self.g.ws_target(&self.name))
    }
    fn frame_interval(&self) -> Duration {
        self.interval
    }
    fn attributes(&self) -> Attributes {
        let mut a = Attributes::new();
        a.insert("brand".into(), json!("go2rtc"));
        a.insert("go2rtc_stream".into(), json!(self.name));
        a
    }
}

pub struct Go2rtcIntegration;

const META: Meta = Meta::new(
    DOMAIN,
    "go2rtc",
    "External go2rtc streaming server: browser live view (WebRTC/MSE), RTSP restream, recording. Runs next to the hub or on another host.",
)
.single();

#[async_trait]
impl Integration for Go2rtcIntegration {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": { "type": "string", "title": "go2rtc API URL", "default": "http://127.0.0.1:1984", "examples": ["http://192.168.1.20:1984"] },
                "username": { "type": "string", "title": "API username (if go2rtc api.username is set)" },
                "password": { "type": "string", "title": "API password", "format": "password" },
                "import_streams": { "type": "boolean", "title": "Create cameras for streams configured in go2rtc", "default": true },
                "public_url": { "type": "string", "title": "go2rtc URL reachable by media players (play_stream); default: API URL" },
                "framerate": { "type": "number", "title": "Snapshot rate limit (frames per second)", "default": 2 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let url = ctx.opt_str("url").unwrap_or_else(|| "http://127.0.0.1:1984".into());
        let g = Arc::new(Go2rtc::new(&url, ctx.opt_str("username"), ctx.opt_str("password"), ctx.opt_str("public_url"))?);
        let info = g.info().await.map_err(|e| anyhow!("cannot reach go2rtc at {}: {e:#}", redact_url(&url)))?;
        let version = info["version"].as_str().map(str::to_owned);
        *ACTIVE.lock() = Some(Arc::downgrade(&g));
        let fps = ctx.opt_f64("framerate").filter(|f| *f > 0.0).unwrap_or(2.0).min(30.0);
        if ctx.opt_bool("import_streams").unwrap_or(true) {
            let streams = parse_streams(&g.streams().await?);
            for s in streams.into_iter().filter(|s| !s.name.starts_with(OWN_PREFIX)) {
                let dev = Device {
                    name: format!("go2rtc {}", s.name),
                    manufacturer: Some("go2rtc".into()),
                    model: Some("Stream".into()),
                    sw_version: version.clone(),
                    identifiers: vec![format!("go2rtc:{}", s.name)],
                    ..Default::default()
                };
                let src = Arc::new(StreamCamera {
                    g: g.clone(),
                    name: s.name.clone(),
                    interval: crate::integrations::camera::fps_interval(fps).unwrap_or(Duration::from_millis(500)),
                });
                camera::add_camera(ctx, &format!("stream:{}", s.name), &s.name, Some(dev), src);
            }
        }
        // Keep the server alive for as long as the entry is loaded; cameras of
        // other integrations pick it up through `active()`.
        let keep = g.clone();
        let hub = ctx.hub.clone();
        camera::refresh_all(&hub);
        ctx.spawn(async move {
            let _keep = keep;
            futures::future::pending::<()>().await;
        });
        tracing::info!("go2rtc {} at {}", version.as_deref().unwrap_or("?"), redact_url(&url));
        Ok(())
    }
}
