//! Camera entity domain (HA's `camera`): shared by the `generic`, `mjpeg`,
//! `onvif`, `go2rtc` and `frigate` integrations.
//!
//! The hub never decodes or transcodes video (it runs on a Raspberry Pi 2):
//! still images and MJPEG are proxied byte-for-byte, live video goes through
//! an external go2rtc (WebRTC / MSE, signalling proxied by `/api/webrtc/…`).
//!
//! Every camera entity carries a rotating `access_token` attribute (new one
//! every 5 minutes, the previous one stays valid) and an `entity_picture`
//! `/api/camera_proxy/<id>?token=<access_token>`, like HA. Short-lived signed
//! paths (`?authSig=`, see [`sign`]) are the other way to authorize `<img>` /
//! WebSocket requests.

pub mod http;
pub mod mjpeg;
pub mod sign;

use super::SetupCtx;
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use axum::body::Bytes;
use futures::stream::BoxStream;
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub const DOMAIN: &str = "camera";
/// How often the entity access token rotates (HA: 5 minutes).
pub const TOKEN_ROTATE: Duration = Duration::from_secs(300);
/// Upper bound on any single still image.
pub const MAX_IMAGE: usize = 16 * 1024 * 1024;
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RECORD_SECS: u64 = 600;
/// How long go2rtc may take to produce the first MJPEG bytes before snapshots are re-framed instead.
const MJPEG_FIRST_CHUNK: Duration = Duration::from_secs(5);

/// HA `CameraEntityFeature`.
pub mod features {
    pub const ON_OFF: u64 = 1;
    pub const STREAM: u64 = 2;
}

#[derive(Debug, Clone)]
pub struct Image {
    pub content_type: String,
    pub bytes: Bytes,
}

impl Image {
    pub fn jpeg(bytes: impl Into<Bytes>) -> Self {
        Self { content_type: "image/jpeg".into(), bytes: bytes.into() }
    }
}

/// A byte stream passed through unchanged (MJPEG, mp4).
pub struct Upstream {
    pub content_type: String,
    pub body: BoxStream<'static, Result<Bytes>>,
}

impl Upstream {
    pub fn from_response(res: reqwest::Response) -> Self {
        let content_type = http::content_type(&res);
        Self { content_type, body: res.bytes_stream().map(|r| r.map_err(http::clean)).boxed() }
    }
}

/// A go2rtc-compatible WebSocket (`/api/ws?src=…`) serving this camera.
#[derive(Clone)]
pub struct WsTarget {
    pub url: String,
    pub basic: Option<(String, String)>,
}

impl std::fmt::Debug for WsTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsTarget").field("url", &http::redact_url(&self.url)).finish_non_exhaustive()
    }
}

/// What an integration implements for each of its cameras.
#[async_trait]
pub trait CameraSource: Send + Sync + 'static {
    /// A still image. Called at most once per `frame_interval` (cached).
    async fn snapshot(&self) -> Result<Image>;
    /// Whether [`snapshot`](Self::snapshot) works on its own; otherwise go2rtc frames are used.
    fn has_still_image(&self) -> bool {
        true
    }
    /// Native MJPEG stream, proxied unchanged.
    async fn mjpeg(&self) -> Result<Option<Upstream>> {
        Ok(None)
    }
    /// RTSP / HTTP stream URL handed to go2rtc (may embed credentials: never log it unredacted).
    fn stream_source(&self) -> Option<String> {
        None
    }
    /// A go2rtc WebSocket that already serves the stream (Frigate's restream, go2rtc's own streams).
    fn live_ws(&self) -> Option<WsTarget> {
        None
    }
    /// Minimum time between upstream snapshot fetches (framerate limit).
    fn frame_interval(&self) -> Duration {
        Duration::from_millis(500)
    }
    /// Extra state attributes (brand, model_name, ptz, …).
    fn attributes(&self) -> Attributes {
        Attributes::new()
    }
    /// Current motion detection setting, when the source knows it.
    fn motion_detection(&self) -> Option<bool> {
        None
    }
    async fn set_motion_detection(&self, _on: bool) -> Result<()> {
        bail!("this camera does not support switching motion detection")
    }
    /// Hook for turn_on / turn_off (the hub stops serving images when off).
    async fn set_on(&self, _on: bool) -> Result<()> {
        Ok(())
    }
    /// Source is reachable (false → state unavailable).
    fn available(&self) -> bool {
        true
    }
}

/// The live part of a camera entity, shared by the proxy endpoints.
pub struct Camera {
    pub entity_id: String,
    pub name: String,
    pub source: Arc<dyn CameraSource>,
    hub: Weak<Hub>,
    tokens: Mutex<(String, String)>,
    on: AtomicBool,
    motion: AtomicBool,
    viewers: AtomicUsize,
    recordings: AtomicUsize,
    cache: tokio::sync::Mutex<Option<(Instant, Image)>>,
}

/// The entity owner registered for a camera (one per camera: owners are grouped by name).
pub struct CameraEntity(pub Arc<Camera>);

#[async_trait]
impl EntityOwner for CameraEntity {
    fn owner_name(&self) -> String {
        format!("camera:{}", self.0.entity_id)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        self.0.clone().service(hub, call).await
    }
    fn as_any(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        Some(self)
    }
}

/// The camera behind an entity id (None when it is not a loaded camera).
pub fn get(hub: &Hub, entity_id: &str) -> Option<Arc<Camera>> {
    if !entity_id.starts_with("camera.") {
        return None;
    }
    let owner = hub.services.owner(entity_id)?;
    owner.as_any()?.downcast_ref::<CameraEntity>().map(|c| c.0.clone())
}

/// All loaded cameras.
pub fn all(hub: &Hub) -> Vec<Arc<Camera>> {
    hub.states.entity_ids().into_iter().filter(|id| id.starts_with("camera.")).filter_map(|id| get(hub, &id)).collect()
}

/// Re-publish every camera's state (e.g. after go2rtc became available).
pub fn refresh_all(hub: &Hub) {
    for c in all(hub) {
        c.publish();
    }
}

fn new_token() -> String {
    crate::auth::random_token()
}

/// Register a camera entity owned by the entry being set up.
pub fn add_camera(ctx: &mut SetupCtx, unique_id: &str, name: &str, device: Option<Device>, source: Arc<dyn CameraSource>) -> Arc<Camera> {
    let entity_id = ctx.add_entity(unique_id, DOMAIN, name, device, None, None);
    let cam = Arc::new(Camera {
        entity_id: entity_id.clone(),
        name: name.to_owned(),
        motion: AtomicBool::new(source.motion_detection().unwrap_or(false)),
        source,
        hub: Arc::downgrade(&ctx.hub),
        tokens: Mutex::new((new_token(), new_token())),
        on: AtomicBool::new(true),
        viewers: AtomicUsize::new(0),
        recordings: AtomicUsize::new(0),
        cache: tokio::sync::Mutex::new(None),
    });
    ctx.hub.services.set_owner(&entity_id, Arc::new(CameraEntity(cam.clone())));
    cam.publish();
    let weak = Arc::downgrade(&cam);
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(TOKEN_ROTATE).await;
            let Some(c) = weak.upgrade() else { return };
            c.rotate_token();
        }
    });
    cam
}

impl Camera {
    pub fn object_id(&self) -> &str {
        self.entity_id.split_once('.').map(|(_, o)| o).unwrap_or(&self.entity_id)
    }

    /// Stream name used when registering this camera in go2rtc.
    pub fn go2rtc_name(&self) -> String {
        format!("alfred_{}", self.object_id())
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    pub fn access_token(&self) -> String {
        self.tokens.lock().0.clone()
    }

    /// Current or previous entity access token (constant-time compare).
    pub fn token_valid(&self, t: &str) -> bool {
        let (a, b) = self.tokens.lock().clone();
        let eq = |x: &str| x.len() == t.len() && x.bytes().zip(t.bytes()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0;
        !t.is_empty() && (eq(&a) | eq(&b))
    }

    pub fn rotate_token(&self) {
        {
            let mut t = self.tokens.lock();
            t.1 = std::mem::replace(&mut t.0, new_token());
        }
        self.publish();
    }

    /// Live view available (WebRTC / MSE through go2rtc).
    pub fn has_live(&self) -> bool {
        self.source.live_ws().is_some() || (self.source.stream_source().is_some() && super::go2rtc::active().is_some())
    }

    pub fn state_str(&self) -> &'static str {
        if !self.source.available() {
            STATE_UNAVAILABLE
        } else if !self.is_on() {
            "off"
        } else if self.recordings.load(Ordering::Relaxed) > 0 {
            "recording"
        } else if self.viewers.load(Ordering::Relaxed) > 0 {
            "streaming"
        } else {
            "idle"
        }
    }

    pub fn attributes(&self) -> Attributes {
        let token = self.access_token();
        let live = self.has_live();
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("access_token".into(), json!(token));
        a.insert("entity_picture".into(), json!(format!("/api/camera_proxy/{}?token={token}", self.entity_id)));
        a.insert("supported_features".into(), json!(features::ON_OFF | if live { features::STREAM } else { 0 }));
        let mut types = vec![];
        if live {
            a.insert("frontend_stream_type".into(), json!("web_rtc"));
            types.extend(["web_rtc", "mse"]);
        }
        types.push("mjpeg");
        a.insert("stream_types".into(), json!(types));
        let motion = self.source.motion_detection().unwrap_or(self.motion.load(Ordering::Relaxed));
        a.insert("motion_detection".into(), json!(motion));
        a.insert("frame_interval".into(), json!(self.source.frame_interval().as_secs_f64()));
        for (k, v) in self.source.attributes() {
            a.insert(k, v);
        }
        a
    }

    /// Write the entity state.
    pub fn publish(&self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.set_state(&self.entity_id, self.state_str(), self.attributes(), Context::new());
        }
    }

    /// A still image, rate-limited by the source's frame interval (single flight).
    pub async fn image(&self) -> Result<Image> {
        if !self.is_on() {
            bail!("camera is off");
        }
        let mut cache = self.cache.lock().await;
        if let Some((at, img)) = cache.as_ref() {
            if at.elapsed() < self.source.frame_interval() {
                return Ok(img.clone());
            }
        }
        let fut = async {
            if self.source.has_still_image() {
                self.source.snapshot().await
            } else if let Some((g, name)) = self.go2rtc_stream().await? {
                g.frame(&name).await
            } else {
                self.source.snapshot().await
            }
        };
        let img = tokio::time::timeout(SNAPSHOT_TIMEOUT, fut).await.map_err(|_| anyhow!("timed out fetching the camera image"))??;
        if img.bytes.len() > MAX_IMAGE {
            bail!("camera image too large");
        }
        *cache = Some((Instant::now(), img.clone()));
        Ok(img)
    }

    /// The go2rtc server and stream name for this camera, registering the
    /// stream source when needed.
    pub async fn go2rtc_stream(&self) -> Result<Option<(Arc<super::go2rtc::Go2rtc>, String)>> {
        let Some(g) = super::go2rtc::active() else { return Ok(None) };
        if let Some(name) = self.source.attributes().get("go2rtc_stream").and_then(Value::as_str) {
            return Ok(Some((g, name.to_owned())));
        }
        let Some(src) = self.source.stream_source() else { return Ok(None) };
        let name = self.go2rtc_name();
        g.ensure_stream(&name, &src).await?;
        Ok(Some((g, name)))
    }

    /// The WebSocket to proxy browser live view to.
    pub async fn live_target(&self) -> Result<WsTarget> {
        if let Some(t) = self.source.live_ws() {
            return Ok(t);
        }
        match self.go2rtc_stream().await? {
            Some((g, name)) => Ok(g.ws_target(&name)),
            None => bail!("no live stream: configure a stream source and the go2rtc integration"),
        }
    }

    /// Track a viewer for the `streaming` state; dropping the guard ends it.
    pub fn viewer(self: &Arc<Self>) -> ViewerGuard {
        if self.viewers.fetch_add(1, Ordering::Relaxed) == 0 {
            self.publish();
        }
        ViewerGuard(self.clone())
    }

    /// MJPEG for the stream proxy: native pass-through, go2rtc's MJPEG, or
    /// snapshots re-framed at the frame interval (`fps` can only slow it down).
    pub async fn mjpeg(self: &Arc<Self>, fps: Option<f64>) -> Result<Upstream> {
        if !self.is_on() {
            bail!("camera is off");
        }
        // go2rtc only serves MJPEG for MJPEG (or ffmpeg-transcoded) sources; for
        // H264 it answers an empty 200. Every upstream must produce its first
        // bytes in time, else snapshots are re-framed (go2rtc frame.jpeg works).
        match self.source.mjpeg().await {
            Ok(Some(up)) => match first_chunk(up).await {
                Some(up) => return Ok(up),
                None => tracing::debug!("{}: no MJPEG from the source, re-framing snapshots", self.entity_id),
            },
            Ok(None) => {}
            Err(e) => tracing::debug!("{}: source mjpeg: {e:#}", self.entity_id),
        }
        if !self.source.has_still_image() {
            if let Some((g, name)) = self.go2rtc_stream().await? {
                match g.mjpeg(&name).await {
                    Ok(up) => match first_chunk(up).await {
                        Some(up) => return Ok(up),
                        None => tracing::debug!("{}: go2rtc has no MJPEG for this stream, re-framing snapshots", self.entity_id),
                    },
                    Err(e) => tracing::debug!("{}: go2rtc mjpeg: {e:#}", self.entity_id),
                }
            }
        }
        let min = self.source.frame_interval();
        let interval = fps.and_then(fps_interval).unwrap_or(min).max(min).max(Duration::from_millis(100));
        let cam = self.clone();
        let body = async_stream::stream! {
            loop {
                let started = Instant::now();
                match cam.image().await {
                    Ok(img) => yield Ok(Bytes::from(mjpeg::part(&img.content_type, &img.bytes))),
                    Err(e) => {
                        if !cam.is_on() {
                            break;
                        }
                        tracing::debug!("{}: mjpeg frame: {e:#}", cam.entity_id);
                    }
                }
                tokio::time::sleep(interval.saturating_sub(started.elapsed())).await;
            }
        };
        Ok(Upstream { content_type: format!("multipart/x-mixed-replace; boundary={}", mjpeg::OUT_BOUNDARY), body: body.boxed() })
    }

    async fn service(self: Arc<Self>, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.service.as_str() {
            "turn_on" | "turn_off" => {
                let on = call.service == "turn_on";
                self.source.set_on(on).await?;
                self.on.store(on, Ordering::Relaxed);
                *self.cache.lock().await = None;
                self.publish();
                Ok(Value::Null)
            }
            "enable_motion_detection" | "disable_motion_detection" => {
                let on = call.service.starts_with("enable");
                self.source.set_motion_detection(on).await?;
                self.motion.store(on, Ordering::Relaxed);
                self.publish();
                Ok(Value::Null)
            }
            "snapshot" => {
                let filename = call.data.get("filename").and_then(Value::as_str).ok_or_else(|| anyhow!("filename is required"))?;
                let path = media_path(&hub, filename, &self.entity_id)?;
                let img = self.image().await?;
                tokio::fs::write(&path, &img.bytes).await.map_err(|e| anyhow!("writing snapshot: {e}"))?;
                Ok(json!({ "filename": path.display().to_string() }))
            }
            "record" => {
                let filename = call.data.get("filename").and_then(Value::as_str).ok_or_else(|| anyhow!("filename is required"))?;
                let duration =
                    call.data.get("duration").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(30.0).clamp(1.0, MAX_RECORD_SECS as f64)
                        as u64;
                let path = media_path(&hub, filename, &self.entity_id)?;
                let (g, name) = self.go2rtc_stream().await?.ok_or_else(|| anyhow!("recording needs the go2rtc integration and a stream source"))?;
                let up = g.record(&name, duration).await?;
                self.recordings.fetch_add(1, Ordering::Relaxed);
                self.publish();
                let cam = self.clone();
                let out = path.clone();
                tokio::spawn(async move {
                    let res = tokio::time::timeout(Duration::from_secs(duration + 30), write_stream(&out, up)).await;
                    match res {
                        Ok(Ok(n)) => tracing::info!("{}: recorded {n} bytes to {}", cam.entity_id, out.display()),
                        Ok(Err(e)) => tracing::warn!("{}: recording failed: {e:#}", cam.entity_id),
                        Err(_) => tracing::warn!("{}: recording timed out", cam.entity_id),
                    }
                    cam.recordings.fetch_sub(1, Ordering::Relaxed);
                    cam.publish();
                });
                Ok(json!({ "filename": path.display().to_string(), "duration": duration }))
            }
            "play_stream" => {
                let players = crate::core::value_to_list(call.data.get("media_player").ok_or_else(|| anyhow!("media_player is required"))?);
                if players.is_empty() {
                    bail!("media_player is required");
                }
                let format = call.data.get("format").and_then(Value::as_str).unwrap_or("hls");
                let (g, name) = self.go2rtc_stream().await?.ok_or_else(|| anyhow!("play_stream needs the go2rtc integration and a stream source"))?;
                let (url, ctype) = match format {
                    "hls" => (g.public_url(&format!("/api/stream.m3u8?src={}", urlenc(&name))), "application/vnd.apple.mpegurl"),
                    "mp4" => (g.public_url(&format!("/api/stream.mp4?src={}", urlenc(&name))), "video/mp4"),
                    other => bail!("unsupported format {other} (hls or mp4)"),
                };
                let mut data = serde_json::Map::new();
                data.insert("media_content_id".into(), json!(url));
                data.insert("media_content_type".into(), json!(ctype));
                hub.call_service("media_player", "play_media", crate::core::Target::entities(players), data, call.context.child()).await?;
                Ok(Value::Null)
            }
            other => bail!("camera.{other} is not supported"),
        }
    }
}

/// The upstream with its first non-empty chunk put back, or None when it ends,
/// fails or stays silent for [`MJPEG_FIRST_CHUNK`].
async fn first_chunk(mut up: Upstream) -> Option<Upstream> {
    let first = tokio::time::timeout(MJPEG_FIRST_CHUNK, async {
        loop {
            match up.body.next().await {
                Some(Ok(b)) if b.is_empty() => continue,
                other => break other,
            }
        }
    })
    .await;
    match first {
        Ok(Some(Ok(b))) => {
            up.body = futures::stream::once(async move { Ok(b) }).chain(up.body).boxed();
            Some(up)
        }
        _ => None,
    }
}

pub struct ViewerGuard(Arc<Camera>);

impl Drop for ViewerGuard {
    fn drop(&mut self) {
        if self.0.viewers.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.0.publish();
        }
    }
}

pub fn urlenc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

async fn write_stream(path: &Path, mut up: Upstream) -> Result<u64> {
    use tokio::io::AsyncWriteExt;
    let tmp = path.with_extension("part");
    let mut f = tokio::fs::File::create(&tmp).await?;
    let mut n = 0u64;
    while let Some(chunk) = up.body.next().await {
        let chunk = chunk?;
        n += chunk.len() as u64;
        f.write_all(&chunk).await?;
    }
    f.flush().await?;
    drop(f);
    tokio::fs::rename(&tmp, path).await?;
    Ok(n)
}

/// The allowlisted folder camera files are written to: `<config dir>/media`.
pub fn media_dir(hub: &Hub) -> PathBuf {
    hub.config_dir.join("media")
}

/// Resolve a service `filename` inside [`media_dir`]: placeholders
/// `{entity_id}`, `{object_id}`, `{timestamp}`; relative paths are relative to
/// the media folder; absolute paths must already point inside it; `..` and
/// symlinks out of it are refused. Parent folders are created.
pub fn media_path(hub: &Hub, filename: &str, entity_id: &str) -> Result<PathBuf> {
    resolve_media_path(&media_dir(hub), filename, entity_id)
}

pub fn resolve_media_path(root: &Path, filename: &str, entity_id: &str) -> Result<PathBuf> {
    let object_id = entity_id.split_once('.').map(|(_, o)| o).unwrap_or(entity_id);
    let ts = chrono::Utc::now().format("%Y%m%d_%H%M%S").to_string();
    let name = filename.trim().replace("{entity_id}", entity_id).replace("{object_id}", object_id).replace("{timestamp}", &ts);
    if name.is_empty() || name.contains('\0') {
        bail!("invalid filename");
    }
    std::fs::create_dir_all(root).map_err(|e| anyhow!("creating media folder: {e}"))?;
    let root = root.canonicalize()?;
    let p = Path::new(&name);
    let rel: PathBuf = if p.is_absolute() {
        let stripped = p.strip_prefix(&root).ok().map(Path::to_path_buf);
        stripped.ok_or_else(|| anyhow!("filename must be inside the media folder {}", root.display()))?
    } else {
        p.to_path_buf()
    };
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) || rel.as_os_str().is_empty() {
        bail!("filename must be inside the media folder");
    }
    let full = root.join(&rel);
    let parent = full.parent().ok_or_else(|| anyhow!("invalid filename"))?;
    std::fs::create_dir_all(parent).map_err(|e| anyhow!("creating folder: {e}"))?;
    if !parent.canonicalize()?.starts_with(&root) {
        bail!("filename must be inside the media folder");
    }
    if full.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("refusing to overwrite a symlink");
    }
    Ok(full)
}

/// Frame interval for a user-supplied frame rate, clamped to 0.1–30 fps so a
/// tiny, huge or non-finite value can never overflow `Duration`. `None` for
/// zero, negative or NaN (caller falls back to its default).
pub fn fps_interval(fps: f64) -> Option<Duration> {
    (fps > 0.0).then(|| Duration::from_secs_f64(1.0 / fps.clamp(0.1, 30.0)))
}

#[cfg(test)]
mod tests;
