//! DLNA Digital Media Renderer (HA `dlna_dmr`): any UPnP MediaRenderer
//! (TVs, AV receivers, streamers) as a `media_player`.
//!
//! - Option `location`: the device description URL (SSDP LOCATION).
//! - AVTransport + RenderingControl over SOAP; GENA event subscriptions
//!   (callback `/api/upnp/notify/<token>` on the hub) with renewal; polling
//!   every 10 s when the device refuses subscriptions, plus a slower position
//!   poll while playing.
//! - `play_media`: http(s) URLs and `media-source://` ids (local media, TTS,
//!   DLNA servers…) with DIDL-Lite metadata; `tts.speak` works through it.
//! - Unreachable device: state `off`, reconnect with backoff.

#[cfg(test)]
mod tests;

use super::tvcommon::Backoff;
use super::upnp::{self, description, didl, gena, PlayerState, Renderer};
use super::{Integration, Meta, SetupCtx};
use crate::core::features::media_player as mf;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Notify as TokioNotify};

pub const DOMAIN: &str = "dlna_dmr";

pub struct DlnaDmr;

struct Player {
    hub: Arc<Hub>,
    entry_id: String,
    name: String,
    location: String,
    callback_override: Option<String>,
    http: reqwest::Client,
    renderer: Mutex<Option<Renderer>>,
    state: Mutex<PlayerState>,
    connected: Mutex<bool>,
    has_rc: Mutex<bool>,
    entity_id: String,
    wake: TokioNotify,
}

fn features(has_rc: bool) -> u64 {
    let mut f = mf::PLAY | mf::PAUSE | mf::STOP | mf::NEXT_TRACK | mf::PREVIOUS_TRACK | mf::SEEK | mf::PLAY_MEDIA;
    if has_rc {
        f |= mf::VOLUME_SET | mf::VOLUME_MUTE | mf::VOLUME_STEP;
    }
    f
}

impl Player {
    fn renderer(&self) -> Result<Renderer> {
        self.renderer.lock().clone().ok_or_else(|| anyhow!("{} is off or not reachable", self.name))
    }

    fn publish(&self) {
        let connected = *self.connected.lock();
        let st = self.state.lock().clone();
        let mut a = if connected { st.attributes(&self.name, features(*self.has_rc.lock()), &self.location) } else { Attributes::new() };
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("supported_features".into(), json!(features(*self.has_rc.lock())));
        a.entry("playing").or_insert(json!(false));
        let state = if connected { st.ha_state() } else { "off" };
        self.hub.set_state(&self.entity_id, state, a, Context::new());
    }

    async fn poll(&self, r: &Renderer) -> Result<()> {
        let t = r.transport_state().await?;
        let pos = r.position().await.unwrap_or_default();
        let (v, m) = if r.rc_url.is_some() { (r.volume().await.ok(), r.mute().await.ok()) } else { (None, None) };
        let changed = {
            let mut st = self.state.lock();
            let mut lc = std::collections::BTreeMap::new();
            lc.insert("TransportState".to_owned(), t);
            let mut c = st.apply(&lc);
            c |= st.apply_position(&pos);
            if v.is_some() && st.volume != v {
                st.volume = v;
                c = true;
            }
            if m.is_some() && st.muted != m {
                st.muted = m;
                c = true;
            }
            c
        };
        if changed {
            self.publish();
        }
        Ok(())
    }

    /// One connected period; returns when the device stops answering.
    async fn session(self: &Arc<Self>) -> Result<()> {
        let dev = description::fetch(&self.http, &self.location).await?;
        let r = Renderer::from_device(self.http.clone(), &dev)?;
        *self.has_rc.lock() = r.rc_url.is_some();
        *self.renderer.lock() = Some(r.clone());
        *self.connected.lock() = true;
        self.poll(&r).await?;
        self.publish();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut subs: Vec<gena::Sub> = vec![];
        for prefix in ["urn:schemas-upnp-org:service:AVTransport:", "urn:schemas-upnp-org:service:RenderingControl:"] {
            if let Some(s) = dev.service(prefix).filter(|s| !s.event_url.is_empty()) {
                subs.push(gena::Sub::new(&s.event_url, tx.clone())?);
            }
        }
        let host = dev.host().unwrap_or_default();
        let base = upnp::callback_base(&self.hub, &host, self.callback_override.as_deref());
        let mut evented = true;
        for s in &mut subs {
            if let Err(e) = s.keep_alive(&self.http, &base).await {
                tracing::debug!("dlna_dmr {}: no events ({e:#}); polling", self.name);
                evented = false;
            }
        }
        let mut failures = 0u32;
        let res = loop {
            let playing = self.state.lock().is_playing();
            let poll_every = if !evented {
                Duration::from_secs(10)
            } else if playing {
                Duration::from_secs(15)
            } else {
                Duration::from_secs(60)
            };
            let next_renew =
                subs.iter().map(|s| s.due()).min().map(|d| d.saturating_duration_since(std::time::Instant::now())).unwrap_or(Duration::from_secs(3600));
            tokio::select! {
                ev = rx.recv() => {
                    let Some(ev) = ev else { break Ok(()) };
                    let mut changed = false;
                    for (k, v) in &ev.properties {
                        if k == "LastChange" {
                            changed |= self.state.lock().apply(&gena::parse_last_change(v));
                        }
                    }
                    if changed { self.publish(); }
                }
                _ = tokio::time::sleep(next_renew) => {
                    for s in &mut subs {
                        if s.keep_alive(&self.http, &base).await.is_err() { evented = false; }
                    }
                }
                _ = tokio::time::sleep(poll_every) => {
                    match self.poll(&r).await {
                        Ok(()) => failures = 0,
                        Err(e) => { failures += 1; if failures >= 2 { break Err(e); } }
                    }
                }
                _ = self.wake.notified() => {
                    let _ = self.poll(&r).await;
                }
            }
        };
        for s in &mut subs {
            s.cancel(&self.http).await;
        }
        res
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = Backoff::default();
        let mut logged = false;
        loop {
            let res = self.session().await;
            let was = std::mem::replace(&mut *self.connected.lock(), false);
            *self.renderer.lock() = None;
            self.publish();
            if was {
                backoff.reset();
                logged = false;
            }
            if let Err(e) = res {
                if !logged {
                    tracing::info!("dlna_dmr {}: not reachable (off?): {e:#}", self.name);
                    logged = true;
                } else {
                    tracing::debug!("dlna_dmr {}: {e:#}", self.name);
                }
            }
            tokio::time::sleep(backoff.next_delay().min(Duration::from_secs(30))).await;
        }
    }

    async fn play_media(&self, data: &Map<String, Value>) -> Result<()> {
        let r = self.renderer()?;
        let id = data.get("media_content_id").and_then(Value::as_str).ok_or_else(|| anyhow!("media_content_id is required"))?;
        let ctype = data.get("media_content_type").and_then(Value::as_str).unwrap_or("music");
        let host: Option<std::net::IpAddr> = url::Url::parse(&self.location).ok().and_then(|u| u.host_str()?.parse().ok());
        let res = super::media_source::resolve(&self.hub, id, host).await?;
        let mime = super::media_source::mime_for(&res, ctype);
        let title =
            data.get("extra").and_then(|e| e.get("title")).and_then(Value::as_str).map(str::to_owned).or(res.title.clone()).unwrap_or_else(|| "Alfred".into());
        let meta = didl::metadata(&title, &res.url, &mime, None, res.thumbnail.as_deref());
        // Some renderers refuse a new URI while playing.
        if self.state.lock().is_playing() {
            let _ = r.stop().await;
        }
        r.set_uri(&res.url, &meta).await?;
        r.play().await?;
        Ok(())
    }

    async fn media(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        match service {
            "browse_media" => {
                let id = data.get("media_content_id").and_then(Value::as_str).unwrap_or("").trim();
                // Spelled in full: that is what access to media sources is checked by.
                if !id.is_empty() && !id.starts_with(super::media_source::PREFIX) {
                    bail!("unknown media id");
                }
                let node = super::media_source::browse_source(&self.hub, Some(id)).await?;
                return Ok(super::media_source::browse_response(&self.entity_id, &node));
            }
            "play_media" => self.play_media(data).await?,
            "media_play" => self.renderer()?.play().await?,
            "media_pause" => self.renderer()?.pause().await?,
            "media_play_pause" => {
                let r = self.renderer()?;
                if self.state.lock().is_playing() {
                    r.pause().await?
                } else {
                    r.play().await?
                }
            }
            "media_stop" => self.renderer()?.stop().await?,
            "media_next_track" => self.renderer()?.next().await?,
            "media_previous_track" => self.renderer()?.previous().await?,
            "media_seek" => self.renderer()?.seek(num("seek_position").ok_or_else(|| anyhow!("seek_position is required"))?).await?,
            "volume_set" => {
                let v = num("volume_level").ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                self.renderer()?.set_volume((v.clamp(0.0, 1.0) * 100.0).round() as u32).await?;
            }
            "volume_up" | "volume_down" => {
                let r = self.renderer()?;
                let cur = r.volume().await? as i64;
                let n = if service == "volume_up" { cur + 5 } else { cur - 5 };
                r.set_volume(n.clamp(0, 100) as u32).await?;
            }
            "volume_mute" => {
                let m = data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?;
                self.renderer()?.set_mute(m).await?;
            }
            other => bail!("media_player.{other} is not supported by {}", self.name),
        }
        self.wake.notify_one();
        Ok(Value::Null)
    }
}

struct Owner(Arc<Player>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{DOMAIN}:{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "media_player" => self.0.media(&call.service, &call.data).await,
            d => bail!("{d}.{} not supported", call.service),
        }
    }
}

pub fn clean_location(l: &str) -> Result<String> {
    let u = url::Url::parse(l.trim()).map_err(|_| anyhow!("location must be the device description URL (http://…)"))?;
    if u.scheme() != "http" && u.scheme() != "https" {
        bail!("location must be an http URL");
    }
    Ok(u.to_string())
}

const META: Meta = Meta::new(
    DOMAIN,
    "DLNA Digital Media Renderer",
    "UPnP / DLNA media renderers (TVs, receivers, streamers) as media players: playback control, volume, play URLs and media sources, text-to-speech.",
);

#[async_trait]
impl Integration for DlnaDmr {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::SsdpMatcher;
        let mut p = std::collections::BTreeMap::new();
        p.insert("location".to_owned(), "{header:location}".to_owned());
        let ssdp = vec![SsdpMatcher {
            st: Some("urn:schemas-upnp-org:device:MediaRenderer:1".into()),
            unique_id: Some("{uuid}".into()),
            title: Some("{friendly_name|header:server}".into()),
            prefill: p,
            ..Default::default()
        }];
        crate::discovery::Matchers { ssdp, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["location"],
            "properties": {
                "location": { "type": "string", "title": "Device description URL", "examples": ["http://192.168.1.50:49152/description.xml"], "description": "Filled in by discovery (SSDP LOCATION)." },
                "name": { "type": "string", "title": "Name (default: device name)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let location = clean_location(&ctx.opt_str("location").ok_or_else(|| anyhow!("location is required"))?)?;
        #[cfg(test)]
        let callback_override = ctx.opt_str("_test_callback_base");
        #[cfg(not(test))]
        let callback_override: Option<String> = None;
        let http = upnp::http();
        // Identify once: name / model / UDN (kept for offline restarts).
        let (udn, dev_name, model, manufacturer) = match description::fetch(&http, &location).await {
            Ok(d) => {
                if d.service("urn:schemas-upnp-org:service:AVTransport:").is_none() {
                    bail!("{} is not a media renderer (no AVTransport service)", d.friendly_name);
                }
                let mut o = Map::new();
                o.insert("udn".into(), json!(d.udn));
                o.insert("device_name".into(), json!(d.friendly_name));
                o.insert("model".into(), json!(d.model_name));
                o.insert("manufacturer".into(), json!(d.manufacturer));
                let _ = super::tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o);
                (d.udn, d.friendly_name, d.model_name, d.manufacturer)
            }
            Err(e) => match ctx.opt_str("udn") {
                Some(u) => (
                    u,
                    ctx.opt_str("device_name").unwrap_or_default(),
                    ctx.opt_str("model").unwrap_or_default(),
                    ctx.opt_str("manufacturer").unwrap_or_default(),
                ),
                None => bail!("cannot reach the renderer at {location}: {e:#}"),
            },
        };
        let name =
            ctx.opt_str("name").filter(|n| !n.is_empty()).or_else(|| Some(dev_name).filter(|n| !n.is_empty())).unwrap_or_else(|| ctx.entry.title.clone());
        let device = super::webostv::device_for(
            DOMAIN,
            &name,
            if manufacturer.is_empty() { "DLNA" } else { &manufacturer },
            Some(model).filter(|m| !m.is_empty()),
            &udn,
        );
        let entity_id = ctx.add_entity("media_player", "media_player", &name, Some(device), None, None);
        let p = Arc::new(Player {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            name: name.clone(),
            location,
            callback_override,
            http,
            renderer: Mutex::new(None),
            state: Mutex::new(PlayerState::default()),
            connected: Mutex::new(false),
            has_rc: Mutex::new(false),
            entity_id: entity_id.clone(),
            wake: TokioNotify::new(),
        });
        ctx.hub.services.set_owner(&entity_id, Arc::new(Owner(p.clone())));
        if ctx.hub.states.get(&entity_id).is_none() {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            ctx.hub.set_state(&entity_id, STATE_UNKNOWN, a, Context::new());
        }
        ctx.spawn(p.run());
        Ok(())
    }
}
