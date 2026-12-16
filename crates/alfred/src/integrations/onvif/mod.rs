//! ONVIF cameras (HA `onvif`): device info, media profiles (one camera entity
//! per selected profile, RTSP handed to go2rtc, snapshots via the snapshot
//! URI), PTZ through the `onvif.ptz` service, PullPoint events as binary
//! sensors and WS-Discovery (explicit scan + passive Hello listener).
//!
//! No video is decoded here: the hub runs on a Raspberry Pi 2.

pub mod device;
pub mod discovery;
pub mod events;
pub mod soap;

use super::camera::http::{AuthMode, CamHttp, Credentials};
use super::camera::{self, CameraSource, Image};
use super::generic_camera::with_userinfo;
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Hub, ServiceCall, ServiceFn};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use device::{explain, OnvifDevice, Preset, Profile, PtzVector};
use futures::FutureExt;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const DOMAIN: &str = "onvif";
const MAX_CONTINUOUS: f64 = 60.0;

pub struct OnvifSource {
    pub device: Arc<OnvifDevice>,
    pub profile: Profile,
    pub stream: Option<String>,
    pub snapshot: Option<String>,
    pub http: CamHttp,
    pub creds: Option<Credentials>,
    pub presets: Vec<Preset>,
}

impl OnvifSource {
    fn ptz(&self) -> bool {
        self.profile.ptz && self.device.services.ptz.is_some()
    }
}

#[async_trait]
impl CameraSource for OnvifSource {
    async fn snapshot(&self) -> Result<Image> {
        let url = self.snapshot.as_deref().ok_or_else(|| anyhow!("camera has no snapshot URI"))?;
        let (ct, bytes) = self.http.get_bytes(url).await?;
        if ct.starts_with("image/") {
            return Ok(Image { content_type: ct, bytes });
        }
        if bytes.starts_with(&[0xff, 0xd8]) {
            return Ok(Image::jpeg(bytes));
        }
        bail!("snapshot URI returned {ct}, not an image")
    }
    fn has_still_image(&self) -> bool {
        self.snapshot.is_some()
    }
    fn stream_source(&self) -> Option<String> {
        self.stream.as_deref().map(|s| with_userinfo(s, self.creds.as_ref()))
    }
    fn attributes(&self) -> Attributes {
        let mut a = Attributes::new();
        let info = &self.device.info;
        if !info.manufacturer.is_empty() {
            a.insert("brand".into(), json!(info.manufacturer));
        }
        if !info.model.is_empty() {
            a.insert("model_name".into(), json!(info.model));
        }
        a.insert("onvif_profile".into(), json!(self.profile.token));
        a.insert("onvif_profile_name".into(), json!(self.profile.name));
        if let Some(v) = &self.profile.video {
            a.insert("video_encoding".into(), json!(v.encoding));
            if v.width > 0 {
                a.insert("resolution".into(), json!(format!("{}x{}", v.width, v.height)));
            }
        }
        if self.ptz() {
            a.insert("ptz".into(), json!(true));
            a.insert("ptz_presets".into(), json!(self.presets));
        }
        a
    }
}

// ---------------- onvif.ptz dispatch ----------------

#[derive(Clone)]
struct PtzTarget {
    device: Arc<OnvifDevice>,
    profile: String,
    ptz: bool,
    /// The [`Registration`] that owns this entry (a reload must not lose it to the old one).
    owner: u64,
}

static NEXT_REG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// (hub address, camera entity id) → PTZ target. Entries are removed when
/// their config entry unloads ([`Registration`] is dropped with its task).
static TARGETS: Lazy<Mutex<HashMap<(usize, String), PtzTarget>>> = Lazy::new(Default::default);

fn hub_key(hub: &Arc<Hub>) -> usize {
    Arc::as_ptr(hub) as usize
}

struct Registration {
    hub: Weak<Hub>,
    key: usize,
    id: u64,
    ids: Vec<String>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut t = TARGETS.lock();
        for id in &self.ids {
            let k = (self.key, id.clone());
            if t.get(&k).is_some_and(|x| x.owner == self.id) {
                t.remove(&k);
            }
        }
        let last = !t.keys().any(|(k, _)| *k == self.key);
        drop(t);
        if last {
            if let Some(hub) = self.hub.upgrade() {
                hub.services.unregister(DOMAIN, "ptz");
            }
        }
    }
}

/// HA-style direction names → factor.
fn direction(call: &ServiceCall, key: &str, pos: &str, neg: &str) -> Result<Option<f64>> {
    match call.get_str(key).map(str::to_ascii_uppercase) {
        None => Ok(None),
        Some(s) if s.is_empty() => Ok(None),
        Some(s) if s == pos => Ok(Some(1.0)),
        Some(s) if s == neg => Ok(Some(-1.0)),
        Some(s) => bail!("{key} must be {pos} or {neg}, got {s}"),
    }
}

fn unit(call: &ServiceCall, key: &str, default: f64) -> f64 {
    call.get_f64(key).filter(|v| v.is_finite()).unwrap_or(default).clamp(0.0, 1.0)
}

async fn handle_ptz(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    if call.entity_ids.is_empty() {
        bail!("entity_id is required");
    }
    let pan = direction(&call, "pan", "RIGHT", "LEFT")?;
    let tilt = direction(&call, "tilt", "UP", "DOWN")?;
    let zoom = direction(&call, "zoom", "ZOOM_IN", "ZOOM_OUT")?;
    let distance = unit(&call, "distance", 0.1);
    let speed = unit(&call, "speed", 0.5);
    let duration = call.get_f64("continuous_duration").filter(|v| v.is_finite()).unwrap_or(0.5).clamp(0.0, MAX_CONTINUOUS);
    let mode = call.get_str("move_mode").unwrap_or("RelativeMove").to_owned();
    let scaled = PtzVector { pan: pan.map(|v| v * distance), tilt: tilt.map(|v| v * distance), zoom: zoom.map(|v| v * distance) };
    let speed_v = PtzVector {
        pan: (pan.is_some() || tilt.is_some()).then_some(speed),
        tilt: (pan.is_some() || tilt.is_some()).then_some(speed),
        zoom: zoom.map(|_| speed),
    };
    // HA uses `distance` as the ContinuousMove velocity; callers that only send
    // `speed` (hold-to-move UIs) get that instead.
    let vel = if call.get_f64("distance").is_none() && call.get_f64("speed").is_some() { speed } else { distance };
    let velocity = PtzVector { pan: pan.map(|v| v * vel), tilt: tilt.map(|v| v * vel), zoom: zoom.map(|v| v * vel) };
    let key = hub_key(&hub);
    for id in &call.entity_ids {
        let t = TARGETS.lock().get(&(key, id.clone())).cloned().ok_or_else(|| anyhow!("{id} is not an ONVIF camera"))?;
        if !t.ptz {
            bail!("{id} does not support PTZ");
        }
        let d = &t.device;
        let res = match mode.as_str() {
            "ContinuousMove" => match d.continuous_move(&t.profile, velocity).await {
                Ok(gen) => {
                    if duration > 0.0 {
                        d.stop_later(t.profile.clone(), gen, Duration::from_secs_f64(duration));
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            },
            "RelativeMove" => d.relative_move(&t.profile, scaled, speed_v).await,
            "AbsoluteMove" => d.absolute_move(&t.profile, scaled, speed_v).await,
            "GotoPreset" => {
                let preset = call.get_str("preset").filter(|p| !p.is_empty()).ok_or_else(|| anyhow!("preset is required for GotoPreset"))?;
                d.goto_preset(&t.profile, preset, PtzVector { pan: Some(speed), tilt: Some(speed), zoom: Some(speed) }).await
            }
            "Stop" => d.stop(&t.profile, true, true).await,
            other => bail!("unknown move_mode {other}"),
        };
        res.map_err(|e| anyhow!("{id}: PTZ {mode}: {:#}", explain(e)))?;
    }
    Ok(Value::Null)
}

fn ptz_fields() -> Value {
    json!({
        "entity_id": { "description": "ONVIF camera entity", "required": true, "selector": { "entity": { "domain": "camera", "integration": "onvif" } } },
        "pan": { "description": "Pan direction", "selector": { "select": { "options": ["LEFT", "RIGHT"] } } },
        "tilt": { "description": "Tilt direction", "selector": { "select": { "options": ["UP", "DOWN"] } } },
        "zoom": { "description": "Zoom", "selector": { "select": { "options": ["ZOOM_IN", "ZOOM_OUT"] } } },
        "distance": { "description": "Distance coefficient (also the ContinuousMove velocity)", "default": 0.1, "selector": { "number": { "min": 0, "max": 1, "step": 0.01 } } },
        "speed": { "description": "Speed coefficient", "default": 0.5, "selector": { "number": { "min": 0, "max": 1, "step": 0.01 } } },
        "continuous_duration": { "description": "Seconds before a ContinuousMove is stopped (0: until a Stop call)", "default": 0.5, "selector": { "number": { "min": 0, "max": 60, "step": 0.1 } } },
        "preset": { "description": "PTZ preset token (GotoPreset)", "selector": { "text": {} } },
        "move_mode": { "description": "PTZ moving mode", "default": "RelativeMove", "selector": { "select": { "options": ["ContinuousMove", "RelativeMove", "AbsoluteMove", "GotoPreset", "Stop"] } } }
    })
}

fn register_ptz_service(hub: &Arc<Hub>) {
    let f: ServiceFn = Arc::new(|hub, call| handle_ptz(hub, call).boxed());
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "ptz",
        "PTZ",
        "Pan / tilt / zoom an ONVIF camera, or move it to a preset",
        ptz_fields(),
        f,
    );
}

// ---------------- discovery (integration scan + `onvif.scan` service) ----------------

/// Active WS-Discovery probe merged with passively heard Hello messages.
pub async fn discover() -> Result<Vec<discovery::DiscoveredDevice>> {
    discovery::start_hello_listener();
    let mut found = discovery::scan(Duration::from_secs(3)).await?;
    for d in discovery::seen() {
        if !found.iter().any(|f| f.endpoint == d.endpoint) {
            found.push(d);
        }
    }
    Ok(found)
}

/// `onvif.scan`: registered at startup so the assistant can find cameras before any entry exists.
pub fn register_global_services(hub: &Arc<Hub>) {
    let f: ServiceFn = Arc::new(|_hub, _call| {
        async move {
            let devices = discover().await?;
            Ok(json!({ "devices": devices }))
        }
        .boxed()
    });
    hub.register_service(DOMAIN, "scan", "Scan for ONVIF cameras", "Probe the LAN for ONVIF cameras (about 3 seconds). Returns host, port, name and hardware of each; add one with the onvif integration (host, port, username, password).", json!({}), f);
}

// ---------------- integration ----------------

/// `http://host:port/` from the options (an explicit `http(s)://` host is kept).
pub fn base_url(host: &str, port: u16) -> Result<url::Url> {
    let host = host.trim().trim_end_matches('/');
    let raw = if host.contains("://") {
        host.to_owned()
    } else if host.contains(':') && !host.starts_with('[') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    };
    let u = url::Url::parse(&raw).map_err(|_| anyhow!("invalid host {host}"))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        bail!("invalid host {host}");
    }
    if !u.username().is_empty() || u.password().is_some() {
        bail!("put credentials in username / password, not in the host");
    }
    Ok(u)
}

fn is_h264(p: &Profile) -> bool {
    p.video.as_ref().is_some_and(|v| v.encoding.eq_ignore_ascii_case("h264"))
}

/// Profiles to expose: by token/name option, all video profiles, or the first H264 one.
pub fn select_profiles(profiles: &[Profile], wanted: Option<&str>, all: bool) -> Result<Vec<Profile>> {
    let video: Vec<&Profile> = profiles.iter().filter(|p| p.video.is_some()).collect();
    if let Some(w) = wanted {
        let p = profiles
            .iter()
            .find(|p| p.token == w)
            .or_else(|| profiles.iter().find(|p| p.name.eq_ignore_ascii_case(w)))
            .ok_or_else(|| anyhow!("profile {w} not found"))?;
        return Ok(vec![p.clone()]);
    }
    if video.is_empty() {
        bail!("the device has no video profiles");
    }
    if all {
        return Ok(video.into_iter().cloned().collect());
    }
    Ok(vec![video.iter().find(|p| is_h264(p)).copied().unwrap_or(video[0]).clone()])
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

pub struct Onvif;

const META: Meta = Meta::new(DOMAIN, "ONVIF", "ONVIF IP cameras: live view (via go2rtc), snapshots, PTZ and motion / tamper / person events.").scan();

#[async_trait]
impl Integration for Onvif {
    fn meta(&self) -> &Meta {
        &META
    }
    async fn scan(&self) -> Result<Vec<super::wifi_common::ScanFound>> {
        Ok(discover()
            .await?
            .into_iter()
            .map(|d| {
                let mut f = super::wifi_common::ScanFound::new(d.name.clone().unwrap_or_else(|| d.host.clone()), d.host.clone()).model(d.hardware.clone());
                f.options.insert("port".into(), json!(d.port));
                f
            })
            .collect())
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host", "examples": ["192.168.1.64"] },
                "port": { "type": "integer", "title": "ONVIF port", "default": 80 },
                "username": { "type": "string", "title": "Username" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "profile": { "type": "string", "title": "Profile (token or name; default: first H264 profile)" },
                "all_profiles": { "type": "boolean", "title": "One camera per video profile", "default": false }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let port = ctx.opt_f64("port").filter(|p| *p >= 1.0 && *p <= 65535.0).map(|p| p as u16).unwrap_or(80);
        let base = base_url(&host, port)?;
        let username = ctx.opt_str("username").unwrap_or_default();
        let password = ctx.opt_str("password").unwrap_or_default();
        let dev = OnvifDevice::connect(&base, &username, &password).await.map_err(explain)?;
        let profiles = dev.profiles().await.map_err(explain)?;
        let selected = select_profiles(&profiles, ctx.opt_str("profile").as_deref(), ctx.opt_bool("all_profiles").unwrap_or(false))?;

        let info = dev.info.clone();
        let ident =
            if !info.serial.is_empty() { info.serial.clone() } else { dev.mac().await.unwrap_or_else(|| format!("{}:{port}", base.host_str().unwrap_or(""))) };
        let dev_name = Some(ctx.entry.title.trim().to_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("{} {}", info.manufacturer, info.model).trim().to_owned());
        let dev_name = if dev_name.is_empty() { "ONVIF camera".to_owned() } else { dev_name };
        let device = Device {
            id: format!("onvif_{}", slug(&ident)),
            name: dev_name.clone(),
            manufacturer: Some(info.manufacturer.clone()).filter(|s| !s.is_empty()),
            model: Some(info.model.clone()).filter(|s| !s.is_empty()),
            sw_version: Some(info.firmware.clone()).filter(|s| !s.is_empty()),
            identifiers: vec![format!("onvif:{ident}")],
            ..Default::default()
        };

        let creds = (!username.is_empty()).then(|| Credentials { username: username.clone(), password: password.clone(), mode: AuthMode::Basic });
        let http = CamHttp::new(false, creds.clone());
        let mut reg = Registration {
            hub: Arc::downgrade(&ctx.hub),
            key: hub_key(&ctx.hub),
            id: NEXT_REG.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ids: vec![],
        };
        for (i, p) in selected.iter().enumerate() {
            let stream = match dev.stream_uri(&p.token).await {
                Ok(u) => Some(u),
                Err(e) => {
                    tracing::warn!("onvif {dev_name}: GetStreamUri({}): {:#}", p.token, e);
                    None
                }
            };
            let snapshot = dev.snapshot_uri(&p.token).await.ok().map(|u| if u.starts_with("http") { device::rewrite_xaddr(&u, &base) } else { u });
            let ptz = p.ptz && dev.services.ptz.is_some();
            let presets = if ptz { dev.presets(&p.token).await.unwrap_or_default() } else { vec![] };
            if stream.is_none() && snapshot.is_none() {
                tracing::warn!("onvif {dev_name}: profile {} has neither stream nor snapshot URI", p.token);
            }
            let name = if i == 0 { dev_name.clone() } else { format!("{dev_name} {}", p.name) };
            let uid = format!("camera_{}", slug(&p.token));
            let src = Arc::new(OnvifSource { device: dev.clone(), profile: p.clone(), stream, snapshot, http: http.clone(), creds: creds.clone(), presets });
            let cam = camera::add_camera(ctx, &uid, &name, Some(device.clone()), src);
            TARGETS.lock().insert((reg.key, cam.entity_id.clone()), PtzTarget { device: dev.clone(), profile: p.token.clone(), ptz, owner: reg.id });
            reg.ids.push(cam.entity_id.clone());
        }
        register_ptz_service(&ctx.hub);
        ctx.spawn(async move {
            let _reg = reg;
            std::future::pending::<()>().await;
        });

        // Event sensors seen in earlier runs belong to this entry (removed with it).
        let prefix = events::unique_id(&ctx.entry.entry_id, "");
        let mut known = HashMap::new();
        for e in ctx.hub.registry.entities() {
            if e.platform != events::PLATFORM {
                continue;
            }
            if let Some(key) = e.unique_id.as_deref().and_then(|u| u.strip_prefix(&prefix)) {
                known.insert(key.to_owned(), e.entity_id.clone());
                ctx.track_entity(&e.entity_id);
            }
        }
        if dev.services.events.is_some() {
            let sink = events::EventSink::new(&ctx.hub, ctx.entry.entry_id.clone(), device.id.clone(), dev_name, known);
            ctx.spawn(events::run(dev.clone(), sink));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
