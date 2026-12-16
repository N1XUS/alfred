//! Frigate NVR (<https://frigate.video>, parity with the HA `frigate` custom
//! integration, reasonable subset).
//!
//! - Setup reads `GET /api/version` + `GET /api/config`; one device and camera
//!   entity per Frigate camera (snapshot `GET /api/<camera>/latest.jpg`).
//! - Live view: Frigate's bundled go2rtc restream WebSocket. Frigate's nginx
//!   proxies go2rtc's API root under `/live/webrtc/` (that is what Frigate's own
//!   web UI uses), so the default target is
//!   `<frigate url>/live/webrtc/api/ws?src=<stream>`. Use the unauthenticated
//!   port 5000 (or a basic-auth reverse proxy): the WebSocket proxy can only
//!   send basic auth, not Frigate 0.14+'s JWT cookie used on port 8971. The
//!   `go2rtc_url` option overrides the base (e.g. `http://frigate:1984`).
//! - `stream_source()`: `rtsp://<frigate host>:8554/<stream>` (Frigate's RTSP
//!   restream; `rtsp_url` overrides the base) for the hub's own go2rtc
//!   (recording, play_stream).
//! - MQTT (through the hub's `mqtt` integration connection): availability,
//!   motion, object counts / occupancy, detect / recordings / snapshots /
//!   motion switches, and `<prefix>/events` → hub event `frigate_event`.
//! - [`events`] / [`event_media`] back the HTTP API (`/api/frigate/events…`).
//!
//! Nothing is decoded on the hub (Raspberry Pi 2): images and clips are
//! proxied byte-for-byte.

pub mod api;
pub mod parse;
#[cfg(test)]
mod tests;

use super::camera::http::{redact_url, split_userinfo};
use super::camera::{self, Camera, CameraSource, Image, Upstream, WsTarget};
use super::{FnOwner, Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Event, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use parse::{map_event, parse_config, parse_mqtt, title, valid_event_id, valid_name, valid_prefix, CameraConfig, Msg, FEATURES};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const DOMAIN: &str = "frigate";
/// Hub event fired for every `<prefix>/events` message.
pub const EVENT_FRIGATE: &str = "frigate_event";
const MAX_EVENTS: usize = 500;

/// Loaded instances (one per config entry); kept alive by their MQTT task.
static ACTIVE: Lazy<Mutex<Vec<Weak<Instance>>>> = Lazy::new(Default::default);

fn instances() -> Vec<Arc<Instance>> {
    let mut a = ACTIVE.lock();
    a.retain(|w| w.strong_count() > 0);
    a.iter().filter_map(Weak::upgrade).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Occupancy(String, String),
    Count(String, String),
    Motion(String),
    Switch(String, String),
}

struct Ent {
    entity_id: String,
    attrs: Attributes,
    state: String,
}

pub struct Instance {
    entry_id: String,
    api: api::Api,
    prefix: String,
    cameras: Vec<CameraConfig>,
    /// go2rtc API root serving the restream (http(s), no credentials, no trailing slash).
    ws_base: String,
    ws_basic: Option<(String, String)>,
    ws_override: bool,
    /// RTSP restream base (may embed credentials: never log unredacted).
    rtsp_base: String,
    rtsp_override: bool,
    snapshot_height: Option<u32>,
    frame_interval: Duration,
    hub: Weak<Hub>,
    available: AtomicBool,
    ents: Mutex<HashMap<Key, Ent>>,
    /// Frigate camera → (camera entity id, camera).
    cams: Mutex<HashMap<String, (String, Weak<Camera>)>>,
}

impl Instance {
    fn is_camera(&self, name: &str) -> bool {
        self.cameras.iter().any(|c| c.name == name)
    }

    fn camera_entity(&self, name: &str) -> Option<String> {
        self.cams.lock().get(name).map(|(id, _)| id.clone())
    }

    fn switch_on(&self, cam: &str, feature: &str) -> Option<bool> {
        self.ents.lock().get(&Key::Switch(cam.into(), feature.into())).map(|e| e.state == "on")
    }

    fn ws_url(&self, stream: &str) -> String {
        let http = format!("{}/api/ws?src={}", self.ws_base, camera::urlenc(stream));
        match http.strip_prefix("https://") {
            Some(rest) => format!("wss://{rest}"),
            None => format!("ws://{}", http.trim_start_matches("http://")),
        }
    }

    fn write(&self, hub: &Hub, e: &Ent) {
        let st = if self.available.load(Ordering::Relaxed) { e.state.as_str() } else { STATE_UNAVAILABLE };
        hub.set_state(&e.entity_id, st, e.attrs.clone(), Context::new());
    }

    /// Update an entity's state (ignored for entities that were not created).
    fn set(&self, key: &Key, state: &str) {
        let Some(hub) = self.hub.upgrade() else { return };
        let mut ents = self.ents.lock();
        if let Some(e) = ents.get_mut(key) {
            if e.state != state {
                e.state = state.to_owned();
                self.write(&hub, e);
            }
        }
    }

    fn publish_camera(&self, cam: &str) {
        if let Some(c) = self.cams.lock().get(cam).and_then(|(_, w)| w.upgrade()) {
            c.publish();
        }
    }

    fn set_available(&self, on: bool) {
        if self.available.swap(on, Ordering::Relaxed) == on {
            return;
        }
        tracing::info!("frigate: server {}", if on { "online" } else { "offline" });
        if let Some(hub) = self.hub.upgrade() {
            for e in self.ents.lock().values() {
                self.write(&hub, e);
            }
        }
        let cams: Vec<Arc<Camera>> = self.cams.lock().values().filter_map(|(_, w)| w.upgrade()).collect();
        for c in cams {
            c.publish();
        }
    }

    fn handle_mqtt(&self, topic: &str, payload: &str) {
        let Some(msg) = parse_mqtt(&self.prefix, topic, payload, &|c| self.is_camera(c)) else { return };
        match msg {
            Msg::Available(on) => self.set_available(on),
            Msg::Motion { camera, on } => self.set(&Key::Motion(camera), if on { "on" } else { "off" }),
            Msg::Count { camera, label, count } => {
                self.set(&Key::Count(camera.clone(), label.clone()), &count.to_string());
                self.set(&Key::Occupancy(camera, label), if count > 0 { "on" } else { "off" });
            }
            Msg::Switch { camera, feature, on } => {
                self.set(&Key::Switch(camera.clone(), feature.clone()), if on { "on" } else { "off" });
                if feature == "motion" {
                    self.publish_camera(&camera);
                }
            }
            Msg::Event { kind, event } => {
                let cam = event["camera"].as_str().unwrap_or_default();
                if !self.is_camera(cam) {
                    return;
                }
                let Some(mut data) = map_event(&event, self.camera_entity(cam).as_deref()) else { return };
                data["type"] = json!(kind);
                if let Some(hub) = self.hub.upgrade() {
                    hub.bus.fire(Event::new(EVENT_FRIGATE, data, Context::new()));
                }
            }
        }
    }

    async fn publish_switch(&self, cam: &str, feature: &str, on: bool) -> Result<()> {
        let topic = format!("{}/{cam}/{feature}/set", self.prefix);
        crate::integrations::mqtt::publish(&topic, if on { "ON" } else { "OFF" }, 1, false).await
    }

    async fn fetch_events(&self, camera: Option<&str>, label: Option<&str>, limit: usize) -> Result<Vec<Value>> {
        let mut q = format!("/api/events?limit={limit}&include_thumbnails=0");
        if let Some(c) = camera {
            q.push_str(&format!("&cameras={}", camera::urlenc(c)));
        }
        if let Some(l) = label {
            q.push_str(&format!("&labels={}", camera::urlenc(l)));
        }
        let v = self.api.get_json(&q).await?;
        let items = v.as_array().ok_or_else(|| anyhow!("Frigate returned an unexpected events response"))?;
        Ok(items.iter().filter_map(|e| map_event(e, e["camera"].as_str().and_then(|c| self.camera_entity(c)).as_deref())).collect())
    }
}

// ---------------- public API (used by api/camera.rs) ----------------

/// Recent events across loaded Frigate instances, newest first, already in the API shape.
pub async fn events(camera: Option<&str>, label: Option<&str>, limit: usize) -> anyhow::Result<Vec<serde_json::Value>> {
    let camera = camera.map(str::trim).filter(|c| !c.is_empty());
    let label = label.map(str::trim).filter(|l| !l.is_empty() && *l != "all");
    if camera.is_some_and(|c| !valid_name(c)) {
        bail!("invalid camera name");
    }
    if label.is_some_and(|l| !valid_name(l)) {
        bail!("invalid label");
    }
    let limit = limit.clamp(1, MAX_EVENTS);
    let insts: Vec<Arc<Instance>> = instances().into_iter().filter(|i| camera.is_none_or(|c| i.is_camera(c))).collect();
    let results = futures::future::join_all(insts.iter().map(|i| i.fetch_events(camera, label, limit))).await;
    let mut out = Vec::new();
    let mut last_err = None;
    let mut any_ok = false;
    for r in results {
        match r {
            Ok(v) => {
                any_ok = true;
                out.extend(v);
            }
            Err(e) => {
                tracing::warn!("frigate: events: {e:#}");
                last_err = Some(e);
            }
        }
    }
    if let (false, Some(e)) = (any_ok, last_err) {
        return Err(e.context("fetching Frigate events"));
    }
    out.sort_by(|a, b| b["start_time"].as_f64().unwrap_or(0.0).total_cmp(&a["start_time"].as_f64().unwrap_or(0.0)));
    out.truncate(limit);
    Ok(out)
}

/// The camera entity an event belongs to (None: unknown event or camera).
pub async fn event_camera_entity(event_id: &str) -> Option<String> {
    if !valid_event_id(event_id) {
        return None;
    }
    for inst in instances() {
        if let Ok(v) = inst.api.get_json(&format!("/api/events/{event_id}")).await {
            if let Some(c) = v["camera"].as_str() {
                return inst.camera_entity(c);
            }
        }
    }
    None
}

/// Event media: file is "thumbnail.jpg" | "snapshot.jpg" | "clip.mp4"; bail!("... not found") on unknown id/file.
pub async fn event_media(event_id: &str, file: &str) -> anyhow::Result<crate::integrations::camera::Upstream> {
    if !valid_event_id(event_id) {
        bail!("Frigate event not found");
    }
    if !matches!(file, "thumbnail.jpg" | "snapshot.jpg" | "clip.mp4") {
        bail!("Frigate event file not found");
    }
    let path = format!("/api/events/{event_id}/{file}");
    for inst in instances() {
        match inst.api.send(Method::GET, &path, file == "clip.mp4").await {
            Ok(res) if res.status().is_success() => return Ok(Upstream::from_response(res)),
            Ok(res) => tracing::debug!("frigate: {path}: {}", res.status()),
            Err(e) => tracing::debug!("frigate: {path}: {e:#}"),
        }
    }
    bail!("Frigate event {event_id} {file} not found")
}

// ---------------- camera ----------------

struct FrigateCamera {
    inst: Arc<Instance>,
    cfg: CameraConfig,
}

#[async_trait]
impl CameraSource for FrigateCamera {
    async fn snapshot(&self) -> Result<Image> {
        let name = camera::urlenc(&self.cfg.name);
        let q = match self.inst.snapshot_height {
            Some(h) => format!("/api/{name}/latest.jpg?h={h}"),
            None => format!("/api/{name}/latest.jpg"),
        };
        let (ct, bytes) = self.inst.api.get_bytes(&q).await?;
        if ct.starts_with("image/") {
            return Ok(Image { content_type: ct, bytes });
        }
        if bytes.starts_with(&[0xff, 0xd8]) {
            return Ok(Image::jpeg(bytes));
        }
        bail!("Frigate returned {ct}, not an image")
    }
    fn stream_source(&self) -> Option<String> {
        (self.cfg.restreamed || self.inst.rtsp_override).then(|| format!("{}/{}", self.inst.rtsp_base, self.cfg.live_stream))
    }
    fn live_ws(&self) -> Option<WsTarget> {
        (self.cfg.restreamed || self.inst.ws_override).then(|| WsTarget { url: self.inst.ws_url(&self.cfg.live_stream), basic: self.inst.ws_basic.clone() })
    }
    fn frame_interval(&self) -> Duration {
        self.inst.frame_interval
    }
    fn attributes(&self) -> Attributes {
        let mut a = Attributes::new();
        a.insert("brand".into(), json!("Frigate"));
        a.insert("model_name".into(), json!("Frigate NVR"));
        a.insert("frigate_camera".into(), json!(self.cfg.name));
        a.insert("frigate_live_stream".into(), json!(self.cfg.live_stream));
        a
    }
    fn motion_detection(&self) -> Option<bool> {
        self.inst.switch_on(&self.cfg.name, "motion")
    }
    async fn set_motion_detection(&self, on: bool) -> Result<()> {
        self.inst.publish_switch(&self.cfg.name, "motion", on).await
    }
    fn available(&self) -> bool {
        self.inst.available.load(Ordering::Relaxed)
    }
}

// ---------------- integration ----------------

fn switch_owner(inst: &Arc<Instance>, cam: &str, feature: &str) -> Arc<dyn EntityOwner> {
    let weak = Arc::downgrade(inst);
    let (cam, feature) = (cam.to_owned(), feature.to_owned());
    Arc::new(FnOwner {
        name: format!("frigate:{}:switch_{feature}_{cam}", inst.entry_id),
        f: move |_hub: Arc<Hub>, call: ServiceCall| {
            let (weak, cam, feature) = (weak.clone(), cam.clone(), feature.clone());
            async move {
                let inst = weak.upgrade().ok_or_else(|| anyhow!("the Frigate entry is not loaded"))?;
                let on = match call.service.as_str() {
                    "turn_on" => true,
                    "turn_off" => false,
                    "toggle" => !inst.switch_on(&cam, &feature).unwrap_or(false),
                    other => bail!("switch.{other} is not supported"),
                };
                inst.publish_switch(&cam, &feature, on).await?;
                Ok(Value::Null)
            }
        },
    })
}

/// http(s) base URL: credentials split off, no query / fragment / trailing slash.
fn base_url(raw: &str) -> Result<(url::Url, Option<(String, String)>)> {
    let (mut u, creds) = split_userinfo(raw.trim())?;
    if u.host_str().is_none() {
        bail!("invalid URL {}", redact_url(raw));
    }
    u.set_query(None);
    u.set_fragment(None);
    let path = u.path().trim_end_matches('/').to_owned();
    u.set_path(&path);
    Ok((u, creds.map(|c| (c.username, c.password))))
}

fn trim_base(u: &url::Url) -> String {
    u.as_str().trim_end_matches('/').to_owned()
}

pub struct Frigate;

const META: Meta = Meta::new(DOMAIN, "Frigate", "Frigate NVR: cameras (live view through Frigate's go2rtc restream), detection events, object occupancy / counts, motion and detect / record / snapshot switches over MQTT.");

#[async_trait]
impl Integration for Frigate {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": { "type": "string", "title": "Frigate URL", "default": "http://frigate.local:5000", "examples": ["http://192.168.1.20:5000"] },
                "username": { "type": "string", "title": "Username (Frigate 0.14+ authentication / reverse proxy)" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "verify_ssl": { "type": "boolean", "title": "Verify TLS certificate", "default": true },
                "topic_prefix": { "type": "string", "title": "MQTT topic prefix (default: Frigate's mqtt.topic_prefix, else frigate)" },
                "go2rtc_url": { "type": "string", "title": "go2rtc API URL for live view (default: <Frigate URL>/live/webrtc)", "examples": ["http://192.168.1.20:1984"] },
                "rtsp_url": { "type": "string", "title": "RTSP restream base (default: rtsp://<Frigate host>:8554)", "examples": ["rtsp://user:pass@192.168.1.20:8554"] },
                "snapshot_height": { "type": "integer", "title": "Snapshot height in pixels (Frigate scales; default: full size)" },
                "framerate": { "type": "number", "title": "Snapshot rate limit (frames per second)", "default": 1 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let raw = ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?;
        let shown = redact_url(&raw);
        let (base, url_creds) = base_url(&raw)?;
        let creds = match ctx.opt_str("username") {
            Some(u) => Some((u, ctx.opt_str("password").unwrap_or_default())),
            None => url_creds,
        };
        let api = api::Api::new(base.clone(), creds.clone(), ctx.opt_bool("verify_ssl").unwrap_or(true));
        let unreachable = |e: anyhow::Error| anyhow!("cannot reach Frigate at {shown}: {e:#}");
        let version = api.get_text("/api/version").await.map_err(unreachable)?.trim().trim_matches('"').to_owned();
        let config = parse_config(&api.get_json("/api/config").await.map_err(unreachable)?);
        if config.cameras.is_empty() {
            tracing::warn!("frigate at {shown}: no enabled cameras");
        }
        let prefix =
            ctx.opt_str("topic_prefix").map(|p| p.trim().trim_matches('/').to_owned()).or(config.topic_prefix.clone()).unwrap_or_else(|| "frigate".into());
        if !valid_prefix(&prefix) {
            bail!("invalid MQTT topic prefix {prefix}");
        }
        let (ws_base, ws_basic, ws_override) = match ctx.opt_str("go2rtc_url") {
            Some(g) => {
                let (u, c) = base_url(&g)?;
                (trim_base(&u), c, true)
            }
            None => (format!("{}/live/webrtc", trim_base(&base)), creds.clone(), false),
        };
        let (rtsp_base, rtsp_override) = match ctx.opt_str("rtsp_url") {
            Some(r) => {
                let r = r.trim().trim_end_matches('/').to_owned();
                if !(r.starts_with("rtsp://") || r.starts_with("rtsps://")) {
                    bail!("rtsp_url must start with rtsp:// or rtsps://");
                }
                (r, true)
            }
            None => (format!("rtsp://{}:8554", base.host_str().unwrap_or_default()), false),
        };
        let fps = ctx.opt_f64("framerate").filter(|f| *f > 0.0).unwrap_or(1.0).min(10.0);
        let entry_id = ctx.entry.entry_id.clone();
        let inst = Arc::new(Instance {
            entry_id: entry_id.clone(),
            api,
            prefix,
            cameras: config.cameras.clone(),
            ws_base,
            ws_basic,
            ws_override,
            rtsp_base,
            rtsp_override,
            snapshot_height: ctx.opt_f64("snapshot_height").filter(|h| *h >= 1.0 && *h <= 4320.0).map(|h| h as u32),
            frame_interval: crate::integrations::camera::fps_interval(fps).unwrap_or(Duration::from_secs(1)),
            hub: Arc::downgrade(&ctx.hub),
            available: AtomicBool::new(true),
            ents: Mutex::new(HashMap::new()),
            cams: Mutex::new(HashMap::new()),
        });

        // Server device (the registry has no via_device link; cameras share the identifier prefix).
        let server_name = Some(ctx.entry.title.trim().to_owned()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Frigate".into());
        ctx.hub.registry.upsert_device(Device {
            id: format!("frigate_{entry_id}"),
            name: server_name,
            manufacturer: Some("Frigate".into()),
            model: Some("Frigate NVR".into()),
            sw_version: Some(version.clone()).filter(|v| !v.is_empty()),
            platform: DOMAIN.into(),
            identifiers: vec![format!("frigate:{entry_id}")],
            ..Default::default()
        });

        for cfg in &config.cameras {
            let cam = cfg.name.as_str();
            let t = title(cam);
            let dev = Device {
                id: format!("frigate_{entry_id}_{cam}"),
                name: t.clone(),
                manufacturer: Some("Frigate".into()),
                model: Some("Camera".into()),
                sw_version: Some(version.clone()).filter(|v| !v.is_empty()),
                identifiers: vec![format!("frigate:{entry_id}:{cam}")],
                ..Default::default()
            };
            let src = Arc::new(FrigateCamera { inst: inst.clone(), cfg: cfg.clone() });
            let c = camera::add_camera(ctx, &format!("camera_{cam}"), &t, Some(dev.clone()), src);
            inst.cams.lock().insert(cam.to_owned(), (c.entity_id.clone(), Arc::downgrade(&c)));

            let base_attrs = |name: &str| {
                let mut a = Attributes::new();
                a.insert("friendly_name".into(), json!(name));
                a.insert("frigate_camera".into(), json!(cam));
                a
            };
            let mut new_ents: Vec<(Key, Ent)> = Vec::new();

            let name = format!("{t} Motion");
            let id = ctx.add_entity(&format!("motion_{cam}"), "binary_sensor", &name, Some(dev.clone()), None, None);
            let mut a = base_attrs(&name);
            a.insert("device_class".into(), json!("motion"));
            new_ents.push((Key::Motion(cam.into()), Ent { entity_id: id, attrs: a, state: "off".into() }));

            let mut labels = cfg.labels.clone();
            labels.push("all".into());
            for label in &labels {
                let lt = title(label);
                let name = format!("{t} {lt} Occupancy");
                let id = ctx.add_entity(&format!("occupancy_{cam}_{label}"), "binary_sensor", &name, Some(dev.clone()), None, None);
                let mut a = base_attrs(&name);
                a.insert("device_class".into(), json!("occupancy"));
                a.insert("frigate_label".into(), json!(label));
                new_ents.push((Key::Occupancy(cam.into(), label.clone()), Ent { entity_id: id, attrs: a, state: "off".into() }));

                let name = format!("{t} {lt} Count");
                let id = ctx.add_entity(&format!("count_{cam}_{label}"), "sensor", &name, Some(dev.clone()), None, None);
                let mut a = base_attrs(&name);
                a.insert("unit_of_measurement".into(), json!("objects"));
                a.insert("state_class".into(), json!("measurement"));
                a.insert("frigate_label".into(), json!(label));
                new_ents.push((Key::Count(cam.into(), label.clone()), Ent { entity_id: id, attrs: a, state: "0".into() }));
            }

            for (i, (feature, _, fname)) in FEATURES.iter().enumerate() {
                let name = format!("{t} {fname}");
                let owner = switch_owner(&inst, cam, feature);
                let id = ctx.add_entity(&format!("switch_{feature}_{cam}"), "switch", &name, Some(dev.clone()), None, Some(owner));
                let a = base_attrs(&name);
                new_ents.push((
                    Key::Switch(cam.into(), (*feature).into()),
                    Ent { entity_id: id, attrs: a, state: if cfg.features[i] { "on" } else { "off" }.into() },
                ));
            }

            let mut ents = inst.ents.lock();
            for (k, e) in new_ents {
                inst.write(&ctx.hub, &e);
                ents.insert(k, e);
            }
            drop(ents);
            c.publish();
        }

        if !crate::integrations::mqtt::is_connected() {
            tracing::info!("frigate: MQTT is not connected yet; sensors and switches update once the mqtt integration connects");
        }
        let p = inst.prefix.clone();
        let task_inst = inst.clone();
        ctx.spawn(async move {
            let mqtt = crate::integrations::mqtt::listen;
            // Narrow filters: `<prefix>/<camera>/<label>/snapshot` carries JPEGs we never need.
            let (mut avail, mut evs, mut two, mut state) =
                (mqtt(&format!("{p}/available")), mqtt(&format!("{p}/events")), mqtt(&format!("{p}/+/+")), mqtt(&format!("{p}/+/+/state")));
            loop {
                let m = tokio::select! {
                    Some(m) = avail.rx.recv() => m,
                    Some(m) = evs.rx.recv() => m,
                    Some(m) = two.rx.recv() => m,
                    Some(m) = state.rx.recv() => m,
                    else => break,
                };
                task_inst.handle_mqtt(&m.topic, &m.payload);
            }
        });
        ACTIVE.lock().push(Arc::downgrade(&inst));
        tracing::info!("frigate {version} at {shown}: {} cameras, MQTT prefix {}", config.cameras.len(), inst.prefix);
        Ok(())
    }
}

// ---------------- `frigate.get_events` service ----------------

/// `frigate.get_events`: recent detections for the assistant (no events page in the UI).
pub fn register_global_services(hub: &Arc<crate::core::Hub>) {
    use futures::FutureExt;
    let f: crate::core::ServiceFn = Arc::new(|hub, call| {
        async move {
            let label = call.get_str("label").map(str::to_owned);
            let limit = call.get_f64("limit").filter(|v| v.is_finite()).unwrap_or(20.0).clamp(1.0, 100.0) as usize;
            // A camera entity id is accepted too (its `frigate_camera` attribute).
            let camera = match call.get_str("camera").map(str::to_owned).or_else(|| call.entity_ids.first().cloned()) {
                Some(c) if c.starts_with("camera.") => Some(
                    hub.states
                        .get(&c)
                        .and_then(|s| s.attributes.get("frigate_camera").and_then(serde_json::Value::as_str).map(str::to_owned))
                        .ok_or_else(|| anyhow::anyhow!("{c} is not a Frigate camera"))?,
                ),
                other => other,
            };
            let events = events(camera.as_deref(), label.as_deref(), limit).await?;
            Ok(serde_json::json!({ "events": events }))
        }
        .boxed()
    });
    hub.register_service(
        "frigate",
        "get_events",
        "Get Frigate events",
        "Recent Frigate detections (newest first): label, sub_label, score, zones, start/end time and signed-path-ready thumbnail/snapshot/clip paths.",
        serde_json::json!({
            "camera": { "description": "Frigate camera name or camera entity id", "selector": { "text": {} } },
            "label": { "description": "Object label (person, car, …)", "selector": { "text": {} } },
            "limit": { "description": "Maximum events", "default": 20, "selector": { "number": { "min": 1, "max": 100 } } }
        }),
        f,
    );
}
