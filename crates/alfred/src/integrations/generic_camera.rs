//! Generic camera (HA `generic`): a still image URL and/or a stream URL
//! (RTSP / HTTP), basic or digest auth, optional TLS verification and a
//! framerate limit for snapshot polling. URLs are admin-configured only.
//!
//! Without a still image URL, snapshots come from go2rtc (`frame.jpeg` of the
//! registered stream). An HTTP(S) stream URL serving MJPEG is proxied as-is.

use super::camera::http::{redact_url, AuthMode, CamHttp, Credentials};
use super::camera::{self, CameraSource, Image, Upstream};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::Attributes;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct GenericSource {
    pub still: Option<String>,
    pub stream: Option<String>,
    pub http: CamHttp,
    pub creds: Option<Credentials>,
    pub interval: Duration,
    pub content_type: Option<String>,
}

/// Put credentials into a stream URL for go2rtc when the URL has none.
pub fn with_userinfo(url: &str, creds: Option<&Credentials>) -> String {
    let Some(c) = creds.filter(|c| !c.username.is_empty()) else { return url.to_owned() };
    let Some(i) = url.find("://") else { return url.to_owned() };
    let rest = &url[i + 3..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if rest[..auth_end].contains('@') {
        return url.to_owned();
    }
    let enc = |s: &str| -> String { url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20") };
    format!("{}://{}:{}@{}", &url[..i], enc(&c.username), enc(&c.password), rest)
}

#[async_trait]
impl CameraSource for GenericSource {
    async fn snapshot(&self) -> Result<Image> {
        let url = self.still.as_deref().ok_or_else(|| anyhow!("no still image URL configured"))?;
        let (ct, bytes) = self.http.get_bytes(url).await?;
        let ct = self.content_type.clone().unwrap_or(ct);
        if !ct.starts_with("image/") {
            bail!("still image URL returned {ct}, not an image");
        }
        Ok(Image { content_type: ct, bytes })
    }
    fn has_still_image(&self) -> bool {
        self.still.is_some()
    }
    async fn mjpeg(&self) -> Result<Option<Upstream>> {
        let Some(s) = self.stream.as_deref().filter(|s| s.starts_with("http://") || s.starts_with("https://")) else { return Ok(None) };
        let res = self.http.get_stream(s).await?;
        let up = Upstream::from_response(res);
        if !up.content_type.to_ascii_lowercase().starts_with("multipart/") {
            return Ok(None);
        }
        Ok(Some(up))
    }
    fn stream_source(&self) -> Option<String> {
        self.stream.as_deref().map(|s| with_userinfo(s, self.creds.as_ref()))
    }
    fn frame_interval(&self) -> Duration {
        self.interval
    }
    fn attributes(&self) -> Attributes {
        let mut a = Attributes::new();
        a.insert("brand".into(), json!("Generic"));
        a
    }
}

pub struct GenericCamera;

fn check_url(u: &str, schemes: &[&str]) -> Result<()> {
    let p = url::Url::parse(u).map_err(|_| anyhow!("invalid URL {}", redact_url(u)))?;
    if !schemes.contains(&p.scheme()) {
        bail!("URL scheme must be one of {}", schemes.join(", "));
    }
    Ok(())
}

const META: Meta = Meta::new("generic", "Generic Camera", "Any camera with a still image URL and/or an RTSP / HTTP stream URL (live view through go2rtc).");

#[async_trait]
impl Integration for GenericCamera {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "still_image_url": { "type": "string", "title": "Still image URL", "examples": ["http://192.168.1.30/cgi-bin/snapshot.cgi"] },
                "stream_source": { "type": "string", "title": "Stream URL (RTSP or HTTP)", "examples": ["rtsp://192.168.1.30:554/Streaming/Channels/101"] },
                "username": { "type": "string", "title": "Username" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "authentication": { "type": "string", "title": "HTTP authentication", "enum": ["basic", "digest"], "default": "basic" },
                "verify_ssl": { "type": "boolean", "title": "Verify TLS certificate", "default": true },
                "framerate": { "type": "number", "title": "Snapshot rate limit (frames per second)", "default": 2 },
                "content_type": { "type": "string", "title": "Override image content type", "examples": ["image/jpeg"] }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let still = ctx.opt_str("still_image_url");
        let stream = ctx.opt_str("stream_source");
        if still.is_none() && stream.is_none() {
            bail!("set a still image URL and/or a stream URL");
        }
        if let Some(s) = &still {
            check_url(s, &["http", "https"])?;
        }
        if let Some(s) = &stream {
            check_url(s, &["rtsp", "rtsps", "http", "https", "rtmp"])?;
        }
        let creds = ctx.opt_str("username").map(|u| Credentials {
            username: u,
            password: ctx.opt_str("password").unwrap_or_default(),
            mode: AuthMode::parse(ctx.opt_str("authentication").as_deref()),
        });
        let fps = ctx.opt_f64("framerate").filter(|f| *f > 0.0).unwrap_or(2.0).min(30.0);
        let src = Arc::new(GenericSource {
            http: CamHttp::new(ctx.opt_bool("verify_ssl").unwrap_or(true), creds.clone()),
            creds,
            still,
            stream,
            interval: super::camera::fps_interval(fps).unwrap_or(Duration::from_millis(500)),
            content_type: ctx.opt_str("content_type"),
        });
        let dev = Device {
            id: format!("generic_{}", ctx.entry.entry_id),
            name: name.clone(),
            manufacturer: Some("Generic".into()),
            model: Some("Camera".into()),
            identifiers: vec![format!("generic:{}", ctx.entry.entry_id)],
            ..Default::default()
        };
        camera::add_camera(ctx, "camera", &name, Some(dev), src);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtsp_credentials() {
        let c = Credentials { username: "ad min".into(), password: "p@ss".into(), mode: AuthMode::Basic };
        assert_eq!(with_userinfo("rtsp://10.0.0.5:554/s1", Some(&c)), "rtsp://ad%20min:p%40ss@10.0.0.5:554/s1");
        assert_eq!(with_userinfo("rtsp://u:p@10.0.0.5/s1", Some(&c)), "rtsp://u:p@10.0.0.5/s1");
        assert_eq!(with_userinfo("http://10.0.0.5/video.mjpg", Some(&c)), "http://ad%20min:p%40ss@10.0.0.5/video.mjpg");
        assert_eq!(with_userinfo("rtsp://10.0.0.5/s1", None), "rtsp://10.0.0.5/s1");
        assert!(check_url("file:///etc/passwd", &["http", "https"]).is_err());
        assert!(check_url("rtsp://x/y", &["rtsp"]).is_ok());
    }
}
