//! LG webOS TV (HA `webostv`): local SSAP over WebSocket.
//!
//! - Connection: `wss://<host>:3001` (self-signed cert), fallback `ws://<host>:3000`.
//! - Pairing: when the entry has no `client_key`, setup registers with the
//!   standard manifest; the TV shows a prompt the user accepts (60 s). The
//!   key is persisted into the entry (secret: redacted for non-admins, never
//!   logged). The MAC is learned from the TV / ARP for Wake-on-LAN.
//! - Entities: `media_player` (power, volume, mute, sources = inputs + apps,
//!   channel, sound output, playback) and `remote` (pointer-socket buttons,
//!   `layout: "tv"` for the UI D-pad).
//! - Services: `webostv.command` (raw SSAP request, returns the response),
//!   `webostv.button`, `webostv.select_sound_output`, `webostv.notify` (toast).
//! - Reconnects with backoff; an unreachable TV is `off` (no log spam).

pub mod client;
pub mod ssap;
#[cfg(test)]
mod tests;

use super::tvcommon::{self, Backoff, Ws};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use client::Client;
use futures::SinkExt;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use ssap::TvState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

pub const DOMAIN: &str = "webostv";
const OWNER_PREFIX: &str = "webostv:";

pub struct WebOsTv;

struct Tv {
    hub: Arc<Hub>,
    entry_id: String,
    host: String,
    name: String,
    test_url: Option<String>,
    key: Mutex<String>,
    /// WOL MAC: option `mac` (user override or learned at pairing).
    mac: Mutex<Option<String>>,
    broadcast: Option<String>,
    state: Mutex<TvState>,
    client: Mutex<Option<Arc<Client>>>,
    pointer: tokio::sync::Mutex<Option<Ws>>,
    paused: AtomicBool,
    /// First connection attempt finished (before that the state is `unknown`).
    attempted: AtomicBool,
    wake: Notify,
    media_id: String,
    remote_id: String,
}

impl Tv {
    fn client(&self) -> Result<Arc<Client>> {
        self.client.lock().clone().filter(|c| !c.is_closed()).ok_or_else(|| anyhow!("{} is off or not connected", self.name))
    }

    fn publish(&self) {
        if !self.attempted.load(Ordering::Relaxed) {
            return;
        }
        let mut st = self.state.lock().clone();
        if st.mac.is_none() {
            st.mac = self.mac.lock().clone();
        }
        let can_on = st.mac.is_some();
        let (s, a) = ssap::media_attrs(&st, &self.name, can_on);
        self.hub.set_state(&self.media_id, &s, a, Context::new());
        let mut r = Attributes::new();
        r.insert("friendly_name".into(), json!(format!("{} Remote", self.name)));
        r.insert("layout".into(), json!("tv"));
        r.insert("platform".into(), json!(DOMAIN));
        r.insert("buttons".into(), json!(ssap::BUTTONS));
        r.insert("supported_features".into(), json!(0));
        r.insert("media_player".into(), json!(self.media_id));
        self.hub.set_state(&self.remote_id, &s, r, Context::new());
    }

    async fn request(&self, uri: &str, payload: Option<Value>) -> Result<Value> {
        self.client()?.request(uri, payload.as_ref()).await
    }

    /// Send one pointer-socket button (connects the socket on first use).
    async fn button(&self, name: &str) -> Result<()> {
        let frame = ssap::button_frame(&ssap::button_name(name)?);
        let mut guard = self.pointer.lock().await;
        for attempt in 0..2 {
            if guard.is_none() {
                let c = self.client()?;
                let p = c.request(ssap::POINTER_SOCKET, None).await?;
                let url = client::pointer_url(&p, c.tls)?;
                *guard = Some(tvcommon::ws_connect(&url, client::CONNECT_TIMEOUT).await.map_err(|e| anyhow!("pointer socket: {e}"))?);
            }
            let ws = guard.as_mut().expect("pointer socket");
            match ws.send(Message::text(frame.clone())).await {
                Ok(()) => return Ok(()),
                Err(e) if attempt == 1 => bail!("pointer socket: {e}"),
                Err(_) => *guard = None,
            }
        }
        Ok(())
    }

    async fn turn_on(&self) -> Result<()> {
        if self.state.lock().power.as_deref() == Some("Screen Off") && self.client().is_ok() {
            self.request(ssap::TURN_ON_SCREEN, Some(json!({"standbyMode": "active"}))).await?;
            return Ok(());
        }
        let mac = self
            .mac
            .lock()
            .clone()
            .ok_or_else(|| anyhow!("no MAC address known for {}: set one in the integration options to turn it on with Wake-on-LAN", self.name))?;
        super::wake_on_lan::send_magic_packet(&mac, self.broadcast.as_deref(), None).await?;
        // Reconnect soon instead of waiting for the backoff.
        self.wake.notify_one();
        Ok(())
    }

    async fn turn_off(&self) -> Result<()> {
        self.request(ssap::TURN_OFF, None).await?;
        Ok(())
    }

    async fn select_sound_output(&self, out: &str) -> Result<()> {
        let o = out.trim();
        if o.is_empty() || o.len() > 64 {
            bail!("sound_output is required");
        }
        self.request(ssap::CHANGE_SOUND_OUTPUT, Some(json!({ "output": o }))).await?;
        Ok(())
    }

    async fn media(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
        match service {
            "turn_on" => self.turn_on().await?,
            "turn_off" => self.turn_off().await?,
            "volume_up" => drop(self.request(ssap::VOLUME_UP, None).await?),
            "volume_down" => drop(self.request(ssap::VOLUME_DOWN, None).await?),
            "volume_set" => {
                let v = num("volume_level").ok_or_else(|| anyhow!("volume_level (0-1) is required"))?;
                self.request(ssap::SET_VOLUME, Some(json!({ "volume": (v.clamp(0.0, 1.0) * 100.0).round() as i64 }))).await?;
            }
            "volume_mute" => {
                let m = data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?;
                self.request(ssap::SET_MUTE, Some(json!({ "mute": m }))).await?;
            }
            "select_source" => {
                let src = s("source").ok_or_else(|| anyhow!("source is required"))?;
                let call = self.state.lock().source_call(&src);
                let (uri, p) = call.ok_or_else(|| anyhow!("unknown source '{src}'"))?;
                self.request(uri, Some(p)).await?;
            }
            "select_sound_mode" => self.select_sound_output(&s("sound_mode").unwrap_or_default()).await?,
            "media_play" => {
                self.request(ssap::MEDIA_PLAY, None).await?;
                self.paused.store(false, Ordering::Relaxed);
            }
            "media_pause" => {
                self.request(ssap::MEDIA_PAUSE, None).await?;
                self.paused.store(true, Ordering::Relaxed);
            }
            "media_play_pause" => {
                let paused = self.paused.load(Ordering::Relaxed);
                self.request(if paused { ssap::MEDIA_PLAY } else { ssap::MEDIA_PAUSE }, None).await?;
                self.paused.store(!paused, Ordering::Relaxed);
            }
            "media_stop" => drop(self.request(ssap::MEDIA_STOP, None).await?),
            "media_next_track" => {
                let live = self.state.lock().is_live_tv();
                self.request(if live { ssap::CHANNEL_UP } else { ssap::MEDIA_FAST_FORWARD }, None).await?;
            }
            "media_previous_track" => {
                let live = self.state.lock().is_live_tv();
                self.request(if live { ssap::CHANNEL_DOWN } else { ssap::MEDIA_REWIND }, None).await?;
            }
            "play_media" => {
                let id = s("media_content_id").ok_or_else(|| anyhow!("media_content_id is required"))?;
                match s("media_content_type").as_deref().unwrap_or("channel") {
                    "channel" => {
                        let ch = self.state.lock().find_channel(&id).map(|c| c.0.clone());
                        let ch = ch.ok_or_else(|| anyhow!("unknown channel '{id}'"))?;
                        self.request(ssap::OPEN_CHANNEL, Some(json!({ "channelId": ch }))).await?;
                    }
                    "app" => {
                        let mut p = json!({ "id": id });
                        if let Some(extra) = data.get("extra").filter(|e| e.is_object()) {
                            p["params"] = extra.clone();
                        }
                        self.request(ssap::LAUNCH, Some(p)).await?;
                    }
                    "url" => drop(self.request(ssap::OPEN_URL, Some(json!({ "target": id }))).await?),
                    // Best effort: media-source ids / media URLs open in the TV's web browser
                    // (no SSAP media-player API). The TV's DLNA renderer (dlna_dmr) is the
                    // better target for TTS and audio.
                    t if t.starts_with("audio")
                        || t.starts_with("video")
                        || t.starts_with("image")
                        || matches!(t, "music" | "movie" | "tvshow" | "episode" | "provider")
                        || id.starts_with("media-source://") =>
                    {
                        let toward = self.host.parse().ok();
                        let r = super::media_source::resolve(&self.hub, &id, toward).await?;
                        self.request(ssap::OPEN_URL, Some(json!({ "target": r.url }))).await?;
                    }
                    t => bail!("media_content_type '{t}' not supported (channel, app, url, music, video)"),
                }
            }
            "browse_media" => return Ok(self.browse(s("media_content_id").as_deref())),
            other => bail!("media_player.{other} is not supported by {}", self.name),
        }
        Ok(Value::Null)
    }

    /// App / channel browser (HA webostv `browse_media`).
    fn browse(&self, id: Option<&str>) -> Value {
        use super::media_source::{browse_response, BrowseMedia};
        let st = self.state.lock().clone();
        let node = match id.unwrap_or("") {
            "apps" => {
                let mut apps: Vec<(&String, &String)> = st.apps.iter().collect();
                apps.sort_by_key(|(_, t)| t.to_lowercase());
                BrowseMedia::dir("Apps", "apps", "apps")
                    .with_children(apps.into_iter().map(|(id, t)| BrowseMedia::item(t.clone(), id.clone(), "app", "app")).collect())
            }
            "channels" => BrowseMedia::dir("Channels", "channels", "channels").with_children(
                st.channels.iter().map(|(id, num, n)| BrowseMedia::item(format!("{num} {n}").trim().to_owned(), id.clone(), "channel", "channel")).collect(),
            ),
            _ => {
                let mut kids = vec![BrowseMedia::dir("Apps", "apps", "apps").class("app")];
                if !st.channels.is_empty() {
                    kids.push(BrowseMedia::dir("Channels", "channels", "channels").class("channel"));
                }
                BrowseMedia::dir(self.name.clone(), "", "root").with_children(kids)
            }
        };
        browse_response(&self.media_id, &node)
    }

    async fn remote(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        match service {
            "turn_on" => self.turn_on().await?,
            "turn_off" => self.turn_off().await?,
            "send_command" => {
                let cmds = commands(data)?;
                let repeats = data.get("num_repeats").and_then(Value::as_f64).unwrap_or(1.0).clamp(1.0, 50.0) as usize;
                let delay = Duration::from_secs_f64(data.get("delay_secs").and_then(Value::as_f64).unwrap_or(0.4).clamp(0.0, 10.0));
                for i in 0..repeats {
                    for (j, c) in cmds.iter().enumerate() {
                        if i + j > 0 && !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        self.button(c).await?;
                    }
                }
            }
            other => bail!("remote.{other} is not supported by {}", self.name),
        }
        Ok(Value::Null)
    }

    async fn domain_service(&self, service: &str, data: &Map<String, Value>) -> Result<Value> {
        match service {
            "command" => {
                let uri = data.get("command").and_then(Value::as_str).ok_or_else(|| anyhow!("command (ssap uri) is required"))?;
                let payload = data.get("payload").filter(|p| !p.is_null()).cloned();
                if payload.as_ref().is_some_and(|p| !p.is_object()) {
                    bail!("payload must be an object");
                }
                self.request(uri, payload).await
            }
            "button" => {
                let b = data.get("button").and_then(Value::as_str).ok_or_else(|| anyhow!("button is required"))?;
                self.button(b).await?;
                Ok(Value::Null)
            }
            "select_sound_output" => {
                self.select_sound_output(data.get("sound_output").and_then(Value::as_str).unwrap_or_default()).await?;
                Ok(Value::Null)
            }
            "notify" => {
                let msg = data.get("message").and_then(Value::as_str).unwrap_or_default();
                let p = ssap::toast_payload(msg, data.get("data").and_then(Value::as_object))?;
                self.request(ssap::CREATE_TOAST, Some(p)).await
            }
            other => bail!("webostv.{other} is not supported"),
        }
    }

    /// One connected session; returns when the connection drops.
    async fn session(self: &Arc<Self>) -> Result<()> {
        let (mut ws, tls) = client::connect(&self.host, self.test_url.as_deref()).await?;
        let key = self.key.lock().clone();
        let host = self.host.clone();
        let new_key = client::register(&mut ws, Some(&key), client::PAIRING_TIMEOUT, || {
            tracing::warn!("webostv {host}: the TV asks to pair again; accept the prompt on the TV");
        })
        .await?;
        if new_key != key {
            *self.key.lock() = new_key.clone();
            let mut m = Map::new();
            m.insert("client_key".into(), json!(new_key));
            if let Err(e) = tvcommon::persist_options(&self.hub, &self.entry_id, m) {
                tracing::warn!("webostv {}: storing the new client key: {e:#}", self.host);
            }
        }
        let (c, mut events, io) = Client::start(ws, tls);
        *self.client.lock() = Some(c.clone());
        {
            let mut st = self.state.lock();
            *st = TvState { connected: true, mac: st.mac.clone(), model: st.model.clone(), ..Default::default() };
        }
        self.attempted.store(true, Ordering::Relaxed);
        self.publish();
        for (id, uri) in ssap::SUBSCRIPTIONS {
            c.subscribe(id, uri, None)?;
        }
        c.subscribe(ssap::SUB_CHANNELS, ssap::GET_CHANNEL_LIST, None)?;
        let me = self.clone();
        let c2 = c.clone();
        let info = tokio::spawn(async move { me.learn_info(&c2).await });
        while let Some((id, payload)) = events.recv().await {
            let (changed, live_changed, live) = {
                let mut st = self.state.lock();
                let was_live = st.is_live_tv();
                let changed = st.apply(&id, &payload);
                (changed, was_live != st.is_live_tv(), st.is_live_tv())
            };
            if live_changed {
                if live {
                    let _ = c.subscribe(ssap::SUB_CHANNEL, ssap::GET_CURRENT_CHANNEL, None);
                } else {
                    let _ = c.unsubscribe(ssap::SUB_CHANNEL, ssap::GET_CURRENT_CHANNEL);
                }
            }
            if changed {
                self.publish();
            }
        }
        info.abort();
        io.abort();
        Ok(())
    }

    /// Model + MAC (for Wake-on-LAN) from the TV, ARP as a fallback.
    async fn learn_info(&self, c: &Client) {
        let sys = c.request(ssap::SYSTEM_INFO, None).await.unwrap_or_default();
        let sw = c.request(ssap::SW_INFO, None).await.unwrap_or_default();
        let conn = c.request(ssap::CONNECTION_INFO, None).await.unwrap_or_default();
        let model = sys["modelName"].as_str().or_else(|| sw["model_name"].as_str()).map(str::to_owned);
        let mut mac = ssap::mac_from(&sw, &conn);
        if mac.is_none() {
            mac = tvcommon::arp_mac(&self.host).await;
        }
        {
            let mut st = self.state.lock();
            st.model = model;
            st.mac = mac.clone();
        }
        if let Some(m) = mac {
            let missing = self.mac.lock().is_none();
            if missing {
                *self.mac.lock() = Some(m.clone());
                let mut o = Map::new();
                o.insert("mac".into(), json!(m));
                let _ = tvcommon::persist_options(&self.hub, &self.entry_id, o);
            }
        }
        self.publish();
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = Backoff::default();
        let mut logged_down = false;
        loop {
            let res = self.session().await;
            let was_on = self.client.lock().take().is_some();
            *self.pointer.lock().await = None;
            self.state.lock().connected = false;
            self.attempted.store(true, Ordering::Relaxed);
            self.publish();
            match res {
                Ok(()) => {
                    backoff.reset();
                    tracing::info!("webostv {}: disconnected", self.host);
                    logged_down = true;
                }
                Err(e) => {
                    if was_on {
                        backoff.reset();
                    }
                    let msg = format!("{e:#}");
                    if msg.contains("pairing") || msg.contains("registration") {
                        tracing::warn!("webostv {}: {msg}", self.host);
                    } else if !logged_down {
                        tracing::info!("webostv {}: not reachable (off?): {msg}", self.host);
                        logged_down = true;
                    } else {
                        tracing::debug!("webostv {}: {msg}", self.host);
                    }
                }
            }
            if was_on {
                logged_down = false;
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff.next_delay()) => {}
                _ = self.wake.notified() => { backoff.reset(); tokio::time::sleep(Duration::from_secs(1)).await; }
            }
        }
    }
}

/// `command` as a string or list of strings.
pub fn commands(data: &Map<String, Value>) -> Result<Vec<String>> {
    let v: Vec<String> = match data.get("command") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => vec![],
    };
    if v.is_empty() {
        bail!("command is required");
    }
    if v.len() > 50 {
        bail!("at most 50 commands per call");
    }
    Ok(v)
}

struct Owner(Arc<Tv>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{OWNER_PREFIX}{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "media_player" => self.0.media(&call.service, &call.data).await,
            "remote" => self.0.remote(&call.service, &call.data).await,
            DOMAIN => self.0.domain_service(&call.service, &call.data).await,
            d => bail!("{d}.{} not supported", call.service),
        }
    }
}

/// Domain services route to the owning TV entry of each target entity.
async fn route_domain(hub: Arc<Hub>, call: ServiceCall, prefix: &str) -> Result<Value> {
    if call.entity_ids.is_empty() {
        bail!("entity_id is required");
    }
    let mut out = Map::new();
    for id in &call.entity_ids {
        let owner = hub
            .services
            .owner(id)
            .filter(|o| o.owner_name().starts_with(prefix))
            .ok_or_else(|| anyhow!("{id} is not a {} entity", prefix.trim_end_matches(':')))?;
        let r = owner.handle_service(hub.clone(), ServiceCall { entity_ids: vec![id.clone()], ..call.clone() }).await?;
        out.insert(id.clone(), r);
    }
    Ok(if out.len() == 1 { out.into_iter().next().map(|(_, v)| v).unwrap_or(Value::Null) } else { Value::Object(out) })
}

pub(crate) fn register_domain_services(hub: &Arc<Hub>, domain: &'static str, specs: &[(&'static str, &'static str, &'static str, Value)]) {
    for (svc, name, desc, fields) in specs {
        if hub.services.handler(domain, svc).is_some() {
            continue;
        }
        let prefix = format!("{domain}:");
        hub.register_service_access(
            crate::core::Access::Control,
            domain,
            svc,
            name,
            desc,
            fields.clone(),
            Arc::new(move |hub: Arc<Hub>, call: ServiceCall| {
                let prefix = prefix.clone();
                Box::pin(async move { route_domain(hub, call, &prefix).await }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
    }
}

pub(crate) fn register_services(hub: &Arc<Hub>) {
    let target = json!({ "description": "LG webOS TV media player or remote", "example": "media_player.lg_tv", "required": true });
    register_domain_services(
        hub,
        DOMAIN,
        &[
            (
                "command",
                "Send SSAP command",
                "Send a raw SSAP request to an LG webOS TV and return its response",
                json!({ "entity_id": target, "command": { "description": "SSAP uri", "example": "system.launcher/open", "required": true }, "payload": { "description": "Request payload (object)", "example": {"target": "https://www.example.com"} } }),
            ),
            (
                "button",
                "Press button",
                "Press a remote button (pointer socket)",
                json!({ "entity_id": target, "button": { "description": "Button name", "example": "HOME", "required": true } }),
            ),
            (
                "select_sound_output",
                "Select sound output",
                "Switch the sound output of an LG webOS TV",
                json!({ "entity_id": target, "sound_output": { "description": "Sound output", "example": "external_arc", "required": true } }),
            ),
            (
                "notify",
                "Show toast",
                "Show a toast notification on an LG webOS TV",
                json!({ "entity_id": target, "message": { "description": "Message", "example": "Dinner is ready", "required": true } }),
            ),
        ],
    );
}

pub fn device_for(platform_id: &str, name: &str, manufacturer: &str, model: Option<String>, ident: &str) -> Device {
    Device {
        id: format!("{platform_id}_{}", crate::core::slugify(ident)),
        name: name.to_owned(),
        manufacturer: Some(manufacturer.to_owned()),
        model,
        identifiers: vec![ident.to_owned()],
        ..Default::default()
    }
}

/// Pair with the TV (prompt on screen): returns (client key, model, mac).
async fn pair(hub: &Arc<Hub>, host: &str, test_url: Option<&str>) -> Result<(String, Option<String>, Option<String>)> {
    let (mut ws, tls) = client::connect(host, test_url).await.map_err(|e| {
        anyhow!(
            "cannot reach the LG TV at {host} ({e}). Turn the TV on, enable \"LG Connect Apps\" / \"Turn on via Wi-Fi\" in its network settings and try again"
        )
    })?;
    let h = host.to_owned();
    let hub2 = hub.clone();
    let key = client::register(&mut ws, None, client::PAIRING_TIMEOUT, move || {
        tracing::info!("webostv {h}: pairing: accept the connection request on the TV (60 s)");
        hub2.notify_msg(
            crate::i18n::Msg::new("integrations.webostv.pairing.title"),
            crate::i18n::Msg::new("integrations.webostv.pairing.message").p("host", h.clone()),
        );
    })
    .await?;
    let (c, _ev, io) = Client::start(ws, tls);
    let sys = c.request(ssap::SYSTEM_INFO, None).await.unwrap_or_default();
    let sw = c.request(ssap::SW_INFO, None).await.unwrap_or_default();
    let conn = c.request(ssap::CONNECTION_INFO, None).await.unwrap_or_default();
    io.abort();
    let model = sys["modelName"].as_str().or_else(|| sw["model_name"].as_str()).map(str::to_owned);
    let mut mac = ssap::mac_from(&sw, &conn);
    if mac.is_none() {
        mac = tvcommon::arp_mac(host).await;
    }
    Ok((key, model, mac))
}

const META: Meta = Meta::new(
    DOMAIN,
    "LG webOS TV",
    "LG webOS smart TVs on the local network (SSAP). After you press Add, accept the connection request on the TV within 60 seconds.",
);

#[async_trait]
impl Integration for WebOsTv {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::{MdnsMatcher, SsdpMatcher};
        let st = "urn:lge-com:service:webos-second-screen:1";
        let prefill = |k: &str, v: &str| [(k.to_owned(), v.to_owned())].into_iter().collect();
        let mut host_uuid: std::collections::BTreeMap<String, String> = prefill("host", "{host}");
        host_uuid.insert("device_uuid".into(), "{uuid}".into());
        let ssdp = vec![
            SsdpMatcher {
                st: Some(st.into()),
                manufacturer: Some("LG Electronics".into()),
                unique_id: Some("{uuid}".into()),
                title: Some("{friendly_name|model}".into()),
                prefill: host_uuid.clone(),
                ..Default::default()
            },
            SsdpMatcher {
                st: Some(st.into()),
                unique_id: Some("{uuid}".into()),
                title: Some("LG webOS TV ({host})".into()),
                prefill: host_uuid,
                ..Default::default()
            },
        ];
        let mdns = ["LG Electronics", "LG"]
            .iter()
            .map(|m| MdnsMatcher {
                service_type: "_airplay._tcp".into(),
                txt: [("manufacturer".to_owned(), (*m).to_owned())].into_iter().collect(),
                unique_id: Some("{txt:deviceid|name}".into()),
                title: Some("{name}".into()),
                prefill: {
                    let mut p = prefill("host", "{host}");
                    p.insert("mac".into(), "{txt:deviceid}".into());
                    p
                },
                ..Default::default()
            })
            .collect();
        crate::discovery::Matchers { ssdp, mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.60"], "description": "The TV must be on. After Add, accept the connection request on the TV (60 s)." },
                "name": { "type": "string", "title": "Name (default: entry title)" },
                "mac": { "type": "string", "title": "Wake-on-LAN MAC", "description": "Learned at pairing; set to override.", "examples": ["a8:23:fe:01:02:03"] },
                "broadcast_address": { "type": "string", "title": "Wake-on-LAN broadcast address", "default": "255.255.255.255" },
                "client_key": { "type": "string", "title": "Client key", "format": "password", "description": "Filled in by pairing. Clear it to pair again." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        #[cfg(test)]
        let test_url = ctx.opt_str("_test_ws_url");
        #[cfg(not(test))]
        let test_url: Option<String> = None;
        let mut mac = match ctx.opt_str("mac") {
            Some(m) => Some(tvcommon::norm_mac(&m).ok_or_else(|| anyhow!("invalid MAC address '{m}'"))?),
            None => None,
        };
        let broadcast = ctx.opt_str("broadcast_address");
        let mut model = None;
        let key = match ctx.opt_str("client_key") {
            Some(k) => k,
            None => {
                let (k, m, learned) = pair(&ctx.hub, &host, test_url.as_deref()).await?;
                model = m;
                let mut o = Map::new();
                o.insert("client_key".into(), json!(k));
                if mac.is_none() {
                    if let Some(l) = learned {
                        o.insert("mac".into(), json!(l));
                        mac = Some(l);
                    }
                }
                tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o)?;
                tracing::info!("webostv {host}: paired");
                k
            }
        };
        register_services(&ctx.hub);
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let ident = mac.clone().or_else(|| ctx.opt_str("device_uuid")).unwrap_or_else(|| host.clone());
        let device = device_for(DOMAIN, &name, "LG Electronics", model, &ident);
        let media_id = ctx.add_entity("media_player", "media_player", &name, Some(device.clone()), None, None);
        let remote_id = ctx.add_entity("remote", "remote", &format!("{name} Remote"), Some(device), None, None);
        let tv = Arc::new(Tv {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            host,
            name,
            test_url,
            key: Mutex::new(key),
            mac: Mutex::new(mac),
            broadcast,
            state: Mutex::new(TvState::default()),
            client: Mutex::new(None),
            pointer: tokio::sync::Mutex::new(None),
            paused: AtomicBool::new(false),
            attempted: AtomicBool::new(false),
            wake: Notify::new(),
            media_id: media_id.clone(),
            remote_id: remote_id.clone(),
        });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(tv.clone()));
        for id in [&media_id, &remote_id] {
            ctx.hub.services.set_owner(id, owner.clone());
            if ctx.hub.states.get(id).is_none() {
                let mut a = Attributes::new();
                a.insert("friendly_name".into(), json!(if *id == media_id { tv.name.clone() } else { format!("{} Remote", tv.name) }));
                ctx.hub.set_state(id, STATE_UNKNOWN, a, Context::new());
            }
        }
        // `notify.<tv>` (HA webostv notify platform): toast on the screen.
        let weak = Arc::downgrade(&tv);
        let svc = crate::core::slugify(&tv.name);
        ctx.add_service_access(
            crate::core::Access::Control,
            "notify",
            &svc,
            &format!("Notify {}", tv.name),
            "Show a toast notification on the TV",
            json!({ "message": { "description": "Message", "example": "Dinner is ready", "required": true }, "title": { "description": "Ignored (webOS toasts have no title)" }, "data": { "description": "icon (URL) and other toast options" } }),
            Arc::new(move |_hub: Arc<Hub>, call: ServiceCall| {
                let tv = weak.upgrade();
                Box::pin(async move {
                    let tv = tv.ok_or_else(|| anyhow!("TV not loaded"))?;
                    let msg = call.data.get("message").and_then(Value::as_str).unwrap_or_default();
                    let p = ssap::toast_payload(msg, call.data.get("data").and_then(Value::as_object))?;
                    tv.request(ssap::CREATE_TOAST, Some(p)).await
                }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
        ctx.spawn(tv.run());
        Ok(())
    }
}
