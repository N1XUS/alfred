//! MJPEG IP camera (HA `mjpeg`): an MJPEG stream URL proxied unchanged, and
//! a still image URL (or, without one, the first frame cut out of the stream).

use super::camera::http::{redact_url, AuthMode, CamHttp, Credentials};
use super::camera::mjpeg::{boundary_of, MjpegParser};
use super::camera::{self, CameraSource, Image, Upstream};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::Attributes;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct MjpegSource {
    pub mjpeg_url: String,
    pub still: Option<String>,
    pub http: CamHttp,
    pub interval: Duration,
}

/// First complete JPEG frame of an MJPEG stream.
pub async fn first_frame(up: Upstream) -> Result<Image> {
    let boundary = boundary_of(&up.content_type).ok_or_else(|| anyhow!("not an MJPEG stream ({})", up.content_type))?;
    let mut p = MjpegParser::new(&boundary);
    let mut body = up.body;
    let fut = async {
        while let Some(chunk) = body.next().await {
            if let Some(f) = p.push(&chunk?).into_iter().find(|f| !f.is_empty()) {
                return Ok(Image::jpeg(f));
            }
        }
        bail!("MJPEG stream ended before a frame")
    };
    tokio::time::timeout(Duration::from_secs(10), fut).await.map_err(|_| anyhow!("no frame within 10 s"))?
}

#[async_trait]
impl CameraSource for MjpegSource {
    async fn snapshot(&self) -> Result<Image> {
        match &self.still {
            Some(url) => {
                let (ct, bytes) = self.http.get_bytes(url).await?;
                Ok(Image { content_type: if ct.starts_with("image/") { ct } else { "image/jpeg".into() }, bytes })
            }
            None => first_frame(Upstream::from_response(self.http.get_stream(&self.mjpeg_url).await?)).await,
        }
    }
    async fn mjpeg(&self) -> Result<Option<Upstream>> {
        Ok(Some(Upstream::from_response(self.http.get_stream(&self.mjpeg_url).await?)))
    }
    fn stream_source(&self) -> Option<String> {
        // go2rtc can restream MJPEG over HTTP; credentials go in the URL for it.
        Some(super::generic_camera::with_userinfo(&self.mjpeg_url, self.http.creds.as_ref()))
    }
    fn frame_interval(&self) -> Duration {
        self.interval
    }
    fn attributes(&self) -> Attributes {
        let mut a = Attributes::new();
        a.insert("brand".into(), json!("MJPEG"));
        a
    }
}

pub struct MjpegCamera;

const META: Meta = Meta::new("mjpeg", "MJPEG IP Camera", "Camera serving a Motion JPEG stream over HTTP (proxied without re-encoding).");

#[async_trait]
impl Integration for MjpegCamera {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "mjpeg_url"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "mjpeg_url": { "type": "string", "title": "MJPEG URL", "examples": ["http://192.168.1.31:8080/video"] },
                "still_image_url": { "type": "string", "title": "Still image URL (default: first frame of the stream)" },
                "username": { "type": "string", "title": "Username" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "authentication": { "type": "string", "title": "HTTP authentication", "enum": ["basic", "digest"], "default": "basic" },
                "verify_ssl": { "type": "boolean", "title": "Verify TLS certificate", "default": true },
                "framerate": { "type": "number", "title": "Snapshot rate limit (frames per second)", "default": 2 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let mjpeg_url = ctx.opt_str("mjpeg_url").ok_or_else(|| anyhow!("mjpeg_url is required"))?;
        for u in std::iter::once(&mjpeg_url).chain(ctx.opt_str("still_image_url").as_ref()) {
            let p = url::Url::parse(u).map_err(|_| anyhow!("invalid URL {}", redact_url(u)))?;
            if !matches!(p.scheme(), "http" | "https") {
                bail!("URLs must be http or https");
            }
        }
        let creds = ctx.opt_str("username").map(|u| Credentials {
            username: u,
            password: ctx.opt_str("password").unwrap_or_default(),
            mode: AuthMode::parse(ctx.opt_str("authentication").as_deref()),
        });
        let fps = ctx.opt_f64("framerate").filter(|f| *f > 0.0).unwrap_or(2.0).min(30.0);
        let src = Arc::new(MjpegSource {
            mjpeg_url,
            still: ctx.opt_str("still_image_url"),
            http: CamHttp::new(ctx.opt_bool("verify_ssl").unwrap_or(true), creds),
            interval: super::camera::fps_interval(fps).unwrap_or(Duration::from_millis(500)),
        });
        let dev = Device {
            id: format!("mjpeg_{}", ctx.entry.entry_id),
            name: name.clone(),
            manufacturer: Some("MJPEG".into()),
            model: Some("IP camera".into()),
            identifiers: vec![format!("mjpeg:{}", ctx.entry.entry_id)],
            ..Default::default()
        };
        camera::add_camera(ctx, "camera", &name, Some(dev), src);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;

    #[tokio::test]
    async fn first_frame_of_stream() {
        let chunks: Vec<Result<Bytes>> = vec![
            Ok(Bytes::from_static(b"--bnd\r\nContent-Type: image/jpeg\r\nContent-Len")),
            Ok(Bytes::from_static(b"gth: 4\r\n\r\n\xff\xd8\xff\xd9\r\n--bnd\r\n")),
        ];
        let up = Upstream { content_type: "multipart/x-mixed-replace;boundary=bnd".into(), body: futures::stream::iter(chunks).boxed() };
        let img = first_frame(up).await.unwrap();
        assert_eq!(&img.bytes[..], b"\xff\xd8\xff\xd9");
        let up = Upstream { content_type: "image/jpeg".into(), body: futures::stream::empty().boxed() };
        assert!(first_frame(up).await.is_err());
    }
}
