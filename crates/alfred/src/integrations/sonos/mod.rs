//! Sonos (HA `sonos`): local UPnP/SOAP on port 1400.
//!
//! - One entry per speaker (option `host`). Identity (RINCON uid, room,
//!   model) comes from `/xml/device_description.xml` and is persisted so the
//!   entry loads while the speaker is offline.
//! - Services: AVTransport (playback, queue, grouping), RenderingControl
//!   (volume, mute, bass, treble, loudness, night mode, speech enhancement),
//!   ZoneGroupTopology (groups), ContentDirectory (favorites, Sonos playlists,
//!   music library).
//! - GENA subscriptions to AVTransport, RenderingControl and
//!   ZoneGroupTopology (callback `/api/upnp/notify/<token>`), renewed at half
//!   the granted timeout; polling every 10 s when events don't arrive.
//! - Entities: `media_player` (+ `playing` flag, `group_members`, favorites as
//!   `source_list`), `number` bass / treble, `switch` loudness and, on
//!   soundbars, night mode + speech enhancement.
//! - Groups: `media_player.join` / `unjoin`; transport commands go to the
//!   group coordinator.
//! - Announcements: `play_media` with `announce: true` (what `tts.speak`
//!   sends) snapshots the coordinator (URI, metadata, queue track, position,
//!   play state), plays the clip and restores afterwards.

#[cfg(test)]
mod tests;
mod topology;

use super::media_source::{self, BrowseMedia};
use super::tvcommon::Backoff;
use super::upnp::{self, didl, gena, soap, PlayerState, Renderer};
use super::{Integration, Meta, SetupCtx};
use crate::core::features::media_player as mf;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNKNOWN};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify as TokioNotify};
pub use topology::Group;

pub const DOMAIN: &str = "sonos";
const PORT: u16 = 1400;
const ANNOUNCE_MAX: Duration = Duration::from_secs(300);

/// Speakers by RINCON uid (grouping, coordinator lookup).
static SPEAKERS: Lazy<Mutex<HashMap<String, Weak<Speaker>>>> = Lazy::new(Default::default);

fn speaker(uid: &str) -> Option<Arc<Speaker>> {
    SPEAKERS.lock().get(uid).and_then(Weak::upgrade)
}

fn speaker_by_entity(hub: &Arc<Hub>, entity_id: &str) -> Option<Arc<Speaker>> {
    SPEAKERS.lock().values().filter_map(Weak::upgrade).find(|s| s.media_id == entity_id && Arc::ptr_eq(&s.hub, hub))
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Eq {
    bass: Option<i64>,
    treble: Option<i64>,
    loudness: Option<bool>,
    night: Option<bool>,
    speech: Option<bool>,
}

impl Eq {
    fn apply(&mut self, lc: &BTreeMap<String, String>) -> bool {
        let before = self.clone();
        let b = |v: &String| v == "1";
        if let Some(v) = lc.get("Bass").and_then(|v| v.parse().ok()) {
            self.bass = Some(v);
        }
        if let Some(v) = lc.get("Treble").and_then(|v| v.parse().ok()) {
            self.treble = Some(v);
        }
        if let Some(v) = lc.get("Loudness") {
            self.loudness = Some(b(v));
        }
        if let Some(v) = lc.get("NightMode") {
            self.night = Some(b(v));
        }
        if let Some(v) = lc.get("DialogLevel") {
            self.speech = Some(b(v));
        }
        *self != before
    }
}

struct Ids {
    bass: String,
    treble: String,
    loudness: String,
    night: Option<String>,
    speech: Option<String>,
}

pub struct Speaker {
    hub: Arc<Hub>,
    entry_id: String,
    uid: String,
    name: String,
    model: String,
    base: String,
    callback_override: Option<String>,
    http: reqwest::Client,
    renderer: Renderer,
    state: Mutex<PlayerState>,
    play_mode: Mutex<String>,
    eq: Mutex<Eq>,
    group: Mutex<Group>,
    favorites: Mutex<Vec<didl::Object>>,
    connected: Mutex<bool>,
    media_id: String,
    ids: Ids,
    announcing: tokio::sync::Mutex<()>,
    wake: TokioNotify,
}

fn features() -> u64 {
    mf::PLAY
        | mf::PAUSE
        | mf::STOP
        | mf::NEXT_TRACK
        | mf::PREVIOUS_TRACK
        | mf::SEEK
        | mf::VOLUME_SET
        | mf::VOLUME_MUTE
        | mf::VOLUME_STEP
        | mf::PLAY_MEDIA
        | mf::BROWSE_MEDIA
        | mf::SELECT_SOURCE
        | mf::GROUPING
        | mf::CLEAR_PLAYLIST
        | mf::SHUFFLE_SET
        | mf::REPEAT_SET
}

fn renderer_for(http: &reqwest::Client, base: &str) -> Renderer {
    Renderer {
        http: http.clone(),
        avt_url: format!("{base}/MediaRenderer/AVTransport/Control"),
        avt_type: upnp::AVT.into(),
        rc_url: Some(format!("{base}/MediaRenderer/RenderingControl/Control")),
        rc_type: upnp::RC.into(),
    }
}

/// Play mode ↔ (shuffle, repeat).
pub fn play_mode(shuffle: bool, repeat: &str) -> &'static str {
    match (shuffle, repeat) {
        (false, "all") => "REPEAT_ALL",
        (false, "one") => "REPEAT_ONE",
        (false, _) => "NORMAL",
        (true, "all") => "SHUFFLE",
        (true, "one") => "SHUFFLE_REPEAT_ONE",
        (true, _) => "SHUFFLE_NOREPEAT",
    }
}

pub fn shuffle_repeat(mode: &str) -> (bool, &'static str) {
    match mode {
        "REPEAT_ALL" => (false, "all"),
        "REPEAT_ONE" => (false, "one"),
        "SHUFFLE" => (true, "all"),
        "SHUFFLE_REPEAT_ONE" => (true, "one"),
        "SHUFFLE_NOREPEAT" => (true, "off"),
        _ => (false, "off"),
    }
}

/// What to restore after an announcement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub uri: String,
    pub meta: String,
    pub was_playing: bool,
    pub track: Option<u32>,
    pub position: Option<f64>,
}

impl Snapshot {
    pub fn is_queue(&self) -> bool {
        self.uri.starts_with("x-rincon-queue:")
    }
}

impl Speaker {
    fn cd_url(&self) -> String {
        format!("{}/MediaServer/ContentDirectory/Control", self.base)
    }
    fn zgt_url(&self) -> String {
        format!("{}/ZoneGroupTopology/Control", self.base)
    }

    fn check(&self) -> Result<()> {
        if !*self.connected.lock() {
            bail!("{} is not reachable", self.name);
        }
        Ok(())
    }

    /// The group coordinator (self when standalone or unknown).
    fn coordinator(self: &Arc<Self>) -> Arc<Speaker> {
        let c = self.group.lock().coordinator.clone();
        if c.is_empty() || c == self.uid {
            return self.clone();
        }
        speaker(&c).unwrap_or_else(|| self.clone())
    }

    /// Renderer of the coordinator (by its base URL even when it is not configured here).
    fn coord_renderer(self: &Arc<Self>) -> Renderer {
        let (c, base) = {
            let g = self.group.lock();
            (g.coordinator.clone(), g.member(&g.coordinator).map(|m| m.base.clone()))
        };
        if c.is_empty() || c == self.uid {
            return self.renderer.clone();
        }
        if let Some(s) = speaker(&c) {
            return s.renderer.clone();
        }
        base.filter(|b| !b.is_empty()).map(|b| renderer_for(&self.http, &b)).unwrap_or_else(|| self.renderer.clone())
    }

    fn coord_uid(&self) -> String {
        let g = self.group.lock();
        if g.coordinator.is_empty() {
            self.uid.clone()
        } else {
            g.coordinator.clone()
        }
    }

    fn publish(self: &Arc<Self>) {
        let connected = *self.connected.lock();
        let coord = self.coordinator();
        let mut media = coord.state.lock().clone();
        {
            let own = self.state.lock();
            media.volume = own.volume;
            media.muted = own.muted;
        }
        let mut a = if connected { media.attributes(&self.name, features(), &coord.base) } else { Attributes::new() };
        a.insert("friendly_name".into(), json!(self.name));
        a.insert("supported_features".into(), json!(features()));
        a.insert("device_class".into(), json!("speaker"));
        a.entry("playing").or_insert(json!(false));
        if connected {
            let favs = self.favorites.lock().clone();
            a.insert("source_list".into(), json!(favs.iter().map(|f| f.title.clone()).collect::<Vec<_>>()));
            if let Some(f) = favs.iter().find(|f| f.url().is_some() && f.url() == media.uri.as_deref()) {
                a.insert("source".into(), json!(f.title));
            } else if media.uri.as_deref().is_some_and(|u| u.starts_with("x-sonos-htastream:")) {
                a.insert("source".into(), json!("TV"));
            } else if media.uri.as_deref().is_some_and(|u| u.starts_with("x-rincon-stream:")) {
                a.insert("source".into(), json!("Line-in"));
            }
            let members: Vec<String> = {
                let g = self.group.lock();
                g.members.iter().filter_map(|m| speaker(&m.uid).filter(|s| Arc::ptr_eq(&s.hub, &self.hub)).map(|s| s.media_id.clone())).collect()
            };
            if !members.is_empty() {
                a.insert("group_members".into(), json!(members));
            }
            let (shuffle, repeat) = shuffle_repeat(&coord.play_mode.lock().clone());
            a.insert("shuffle".into(), json!(shuffle));
            a.insert("repeat".into(), json!(repeat));
            a.insert("sonos_uid".into(), json!(self.uid));
            a.insert("model".into(), json!(self.model));
        }
        let state = if connected { media.ha_state() } else { "off" };
        self.hub.set_state(&self.media_id, state, a, Context::new());
        self.publish_eq(connected);
    }

    fn publish_eq(&self, connected: bool) {
        let eq = self.eq.lock().clone();
        let num = |id: &str, label: &str, v: Option<i64>| {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} {label}", self.name)));
            for (k, x) in [("min", json!(-10)), ("max", json!(10)), ("step", json!(1)), ("mode", json!("slider"))] {
                a.insert(k.into(), x);
            }
            let s = match (connected, v) {
                (true, Some(v)) => v.to_string(),
                (true, None) => STATE_UNKNOWN.into(),
                _ => crate::core::STATE_UNAVAILABLE.into(),
            };
            self.hub.set_state(id, &s, a, Context::new());
        };
        num(&self.ids.bass, "Bass", eq.bass);
        num(&self.ids.treble, "Treble", eq.treble);
        let sw = |id: &Option<String>, label: &str, v: Option<bool>| {
            let Some(id) = id else { return };
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} {label}", self.name)));
            let s = match (connected, v) {
                (true, Some(true)) => "on",
                (true, Some(false)) => "off",
                (true, None) => STATE_UNKNOWN,
                _ => crate::core::STATE_UNAVAILABLE,
            };
            self.hub.set_state(id, s, a, Context::new());
        };
        sw(&Some(self.ids.loudness.clone()), "Loudness", eq.loudness);
        sw(&self.ids.night, "Night mode", eq.night);
        sw(&self.ids.speech, "Speech enhancement", eq.speech);
    }

    /// Republish every configured member of this speaker's group (media follows the coordinator).
    fn publish_group(self: &Arc<Self>) {
        self.publish();
        let uids: Vec<String> = self.group.lock().members.iter().map(|m| m.uid.clone()).collect();
        for u in uids.into_iter().filter(|u| *u != self.uid) {
            if let Some(s) = speaker(&u) {
                s.publish();
            }
        }
    }

    async fn rc_get(&self, action: &str, args: &[(&str, String)], out: &str) -> Option<String> {
        self.renderer.rc(action, args).await.ok()?.remove(out)
    }

    async fn poll(self: &Arc<Self>) -> Result<()> {
        let r = &self.renderer;
        let t = r.transport_state().await?;
        let pos = r.position().await.unwrap_or_default();
        let (uri, _) = r.media_info().await.unwrap_or_default();
        let v = r.volume().await.ok();
        let m = r.mute().await.ok();
        let mode = r.avt("GetTransportSettings", &[]).await.ok().and_then(|mut x| x.remove("PlayMode"));
        let mut lc = BTreeMap::new();
        lc.insert("TransportState".to_owned(), t);
        if !uri.is_empty() {
            lc.insert("AVTransportURI".to_owned(), uri);
        }
        let mut eq = Eq::default();
        let master = || vec![("Channel", "Master".to_owned())];
        eq.bass = self.rc_get("GetBass", &[], "CurrentBass").await.and_then(|v| v.parse().ok());
        eq.treble = self.rc_get("GetTreble", &[], "CurrentTreble").await.and_then(|v| v.parse().ok());
        eq.loudness = self.rc_get("GetLoudness", &master(), "CurrentLoudness").await.map(|v| v == "1");
        if self.ids.night.is_some() {
            eq.night = self.rc_get("GetEQ", &[("EQType", "NightMode".into())], "CurrentValue").await.map(|v| v == "1");
            eq.speech = self.rc_get("GetEQ", &[("EQType", "DialogLevel".into())], "CurrentValue").await.map(|v| v == "1");
        }
        {
            let mut st = self.state.lock();
            st.apply(&lc);
            st.apply_position(&pos);
            st.volume = v.or(st.volume);
            st.muted = m.or(st.muted);
        }
        if let Some(m) = mode {
            *self.play_mode.lock() = m;
        }
        *self.eq.lock() = eq;
        Ok(())
    }

    async fn refresh_topology(self: &Arc<Self>) -> Result<()> {
        let r = soap::call(&self.http, &self.zgt_url(), upnp::ZGT, "GetZoneGroupState", &[]).await?;
        self.apply_topology(r.get("ZoneGroupState").map(String::as_str).unwrap_or(""));
        Ok(())
    }

    fn apply_topology(self: &Arc<Self>, xml_text: &str) {
        let groups = topology::parse(xml_text);
        let old_members: Vec<String> = self.group.lock().members.iter().map(|m| m.uid.clone()).collect();
        // Every configured speaker learns its group from any topology event.
        let all: Vec<Arc<Speaker>> = SPEAKERS.lock().values().filter_map(Weak::upgrade).filter(|s| Arc::ptr_eq(&s.hub, &self.hub)).collect();
        for s in &all {
            if let Some(g) = topology::group_of(&groups, &s.uid) {
                *s.group.lock() = g;
            }
        }
        self.publish_group();
        for u in old_members {
            if let Some(s) = speaker(&u) {
                s.publish();
            }
        }
    }

    async fn browse_cd(&self, object: &str, children: bool) -> Result<Vec<didl::Object>> {
        let flag = if children { "BrowseDirectChildren" } else { "BrowseMetadata" };
        let r = soap::call(
            &self.http,
            &self.cd_url(),
            upnp::CD,
            "Browse",
            &[
                ("ObjectID", object.into()),
                ("BrowseFlag", flag.into()),
                ("Filter", "*".into()),
                ("StartingIndex", "0".into()),
                ("RequestedCount", media_source::MAX_CHILDREN.to_string()),
                ("SortCriteria", String::new()),
            ],
        )
        .await?;
        didl::parse(r.get("Result").map(String::as_str).unwrap_or(""))
    }

    async fn refresh_favorites(&self) {
        if let Ok(f) = self.browse_cd("FV:2", true).await {
            *self.favorites.lock() = f;
        }
    }

    async fn session(self: &Arc<Self>) -> Result<()> {
        self.poll().await?;
        *self.connected.lock() = true;
        let _ = self.refresh_topology().await;
        self.refresh_favorites().await;
        self.publish_group();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut subs = vec![];
        for path in ["/MediaRenderer/AVTransport/Event", "/MediaRenderer/RenderingControl/Event", "/ZoneGroupTopology/Event"] {
            subs.push(gena::Sub::new(&format!("{}{path}", self.base), tx.clone())?);
        }
        let host = url::Url::parse(&self.base).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
        let cb = upnp::callback_base(&self.hub, &host, self.callback_override.as_deref());
        let mut evented = true;
        for s in &mut subs {
            if let Err(e) = s.keep_alive(&self.http, &cb).await {
                tracing::debug!("sonos {}: no events ({e:#}); polling", self.name);
                evented = false;
            }
        }
        let (avt_token, rc_token) = (subs[0].token().to_owned(), subs[1].token().to_owned());
        let mut failures = 0;
        let mut fav_at = Instant::now();
        let res = loop {
            let playing = self.coordinator().state.lock().is_playing();
            let poll_every = if !evented {
                Duration::from_secs(10)
            } else if playing {
                Duration::from_secs(30)
            } else {
                Duration::from_secs(120)
            };
            let renew_in = subs.iter().map(|s| s.due()).min().map(|d| d.saturating_duration_since(Instant::now())).unwrap_or(Duration::from_secs(3600));
            tokio::select! {
                ev = rx.recv() => {
                    let Some(ev) = ev else { break Ok(()) };
                    for (k, v) in &ev.properties {
                        match k.as_str() {
                            "LastChange" => {
                                let lc = gena::parse_last_change(v);
                                if ev.token == avt_token {
                                    if let Some(m) = lc.get("CurrentPlayMode") { *self.play_mode.lock() = m.clone(); }
                                    self.state.lock().apply(&lc);
                                } else if ev.token == rc_token {
                                    self.state.lock().apply(&lc);
                                    self.eq.lock().apply(&lc);
                                }
                                self.publish_group();
                            }
                            "ZoneGroupState" => self.apply_topology(v),
                            _ => {}
                        }
                    }
                }
                _ = tokio::time::sleep(renew_in) => {
                    for s in &mut subs {
                        if s.keep_alive(&self.http, &cb).await.is_err() { evented = false; }
                    }
                }
                _ = tokio::time::sleep(poll_every) => {
                    match self.poll().await {
                        Ok(()) => { failures = 0; self.publish_group(); }
                        Err(e) => { failures += 1; if failures >= 2 { break Err(e); } }
                    }
                    if fav_at.elapsed() > Duration::from_secs(600) {
                        fav_at = Instant::now();
                        self.refresh_favorites().await;
                    }
                }
                _ = self.wake.notified() => {
                    if self.poll().await.is_ok() { self.publish_group(); }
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
            self.publish();
            if was {
                backoff.reset();
                logged = false;
            }
            if let Err(e) = res {
                if !logged {
                    tracing::info!("sonos {}: not reachable: {e:#}", self.name);
                    logged = true;
                } else {
                    tracing::debug!("sonos {}: {e:#}", self.name);
                }
            }
            tokio::time::sleep(backoff.next_delay()).await;
        }
    }

    // ------------------------------------------------------------ playback

    /// Replace the coordinator's queue with `uri` (container) and play it.
    async fn play_queue(self: &Arc<Self>, uri: &str, meta: &str) -> Result<()> {
        let r = self.coord_renderer();
        r.avt("RemoveAllTracksFromQueue", &[]).await?;
        r.avt(
            "AddURIToQueue",
            &[
                ("EnqueuedURI", uri.into()),
                ("EnqueuedURIMetaData", meta.into()),
                ("DesiredFirstTrackNumberEnqueued", "0".into()),
                ("EnqueueAsNext", "0".into()),
            ],
        )
        .await?;
        r.set_uri(&format!("x-rincon-queue:{}#0", self.coord_uid()), "").await?;
        r.play().await
    }

    async fn play_object(self: &Arc<Self>, o: &didl::Object) -> Result<()> {
        let uri = o.url().map(str::to_owned);
        let meta = o.res_md.clone().unwrap_or_default();
        let container = o.is_container
            || uri.as_deref().is_some_and(|u| u.starts_with("x-rincon-cpcontainer:"))
            || didl::parse(&meta).ok().and_then(|v| v.into_iter().next()).is_some_and(|x| x.is_container || x.class.contains("container"));
        match uri {
            Some(u) if container => self.play_queue(&u, &meta).await,
            None if o.is_container => self.play_queue(&format!("x-rincon-playlist:{}#{}", self.coord_uid(), o.id), "").await,
            Some(u) => {
                let r = self.coord_renderer();
                r.set_uri(&u, &meta).await?;
                r.play().await
            }
            None => bail!("'{}' cannot be played", o.title),
        }
    }

    async fn favorite(&self, q: &str) -> Result<didl::Object> {
        let find = |favs: &[didl::Object]| favs.iter().find(|f| f.id == q || f.title == q).cloned();
        if let Some(f) = find(&self.favorites.lock()) {
            return Ok(f);
        }
        self.refresh_favorites().await;
        find(&self.favorites.lock()).ok_or_else(|| anyhow!("unknown Sonos favorite '{q}'"))
    }

    async fn select_source(self: &Arc<Self>, src: &str) -> Result<()> {
        match src {
            "TV" => {
                let r = self.coord_renderer();
                r.set_uri(&format!("x-sonos-htastream:{}:spdif", self.uid), "").await?;
                r.play().await
            }
            "Line-in" => {
                let r = self.coord_renderer();
                r.set_uri(&format!("x-rincon-stream:{}", self.uid), "").await?;
                r.play().await
            }
            _ => {
                let f = self.favorite(src).await?;
                self.play_object(&f).await
            }
        }
    }

    pub async fn snapshot(r: &Renderer) -> Result<Snapshot> {
        let state = r.transport_state().await?;
        let (uri, meta) = r.media_info().await?;
        let pos = r.position().await.unwrap_or_default();
        Ok(Snapshot { uri, meta, was_playing: matches!(state.as_str(), "PLAYING" | "TRANSITIONING"), track: pos.track, position: pos.position })
    }

    pub async fn restore(r: &Renderer, s: &Snapshot) -> Result<()> {
        if s.uri.is_empty() {
            return Ok(());
        }
        r.set_uri(&s.uri, &s.meta).await?;
        if s.is_queue() {
            if let Some(t) = s.track.filter(|t| *t > 0) {
                r.seek_track(t).await?;
            }
            if let Some(p) = s.position.filter(|p| *p > 0.0) {
                let _ = r.seek(p).await;
            }
        }
        if s.was_playing {
            r.play().await?;
        }
        Ok(())
    }

    /// Play a clip, then put back what was playing. Runs in the background.
    async fn announce(self: Arc<Self>, url: String, meta: String, volume: Option<f64>) -> Result<()> {
        let _busy = self.announcing.lock().await;
        let r = self.coord_renderer();
        let snap = Self::snapshot(&r).await?;
        let old_volume = match volume {
            Some(v) => {
                let old = self.renderer.volume().await.ok();
                self.renderer.set_volume((v.clamp(0.0, 1.0) * 100.0).round() as u32).await?;
                old
            }
            None => None,
        };
        r.set_uri(&url, &meta).await?;
        r.play().await?;
        let started = Instant::now();
        let mut seen_playing = false;
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let st = r.transport_state().await.unwrap_or_default();
            let playing = matches!(st.as_str(), "PLAYING" | "TRANSITIONING");
            seen_playing |= playing;
            if (seen_playing && !playing) || (!seen_playing && started.elapsed() > Duration::from_secs(8)) || started.elapsed() > ANNOUNCE_MAX {
                break;
            }
        }
        if let Some(v) = old_volume {
            let _ = self.renderer.set_volume(v).await;
        }
        Self::restore(&r, &snap).await?;
        self.wake.notify_one();
        Ok(())
    }

    async fn play_media(self: &Arc<Self>, data: &Map<String, Value>) -> Result<()> {
        let id = data.get("media_content_id").and_then(Value::as_str).ok_or_else(|| anyhow!("media_content_id is required"))?.trim();
        let ctype = data.get("media_content_type").and_then(Value::as_str).unwrap_or("music");
        if ctype == "favorite_item_id" || id.starts_with("FV:2/") {
            let f = self.favorite(id).await?;
            return self.play_object(&f).await;
        }
        if id.starts_with("SQ:") || id.starts_with("A:") || id.starts_with("S:") {
            let o = self.browse_cd(id, false).await?.into_iter().next().ok_or_else(|| anyhow!("'{id}' not found"))?;
            return self.play_object(&o).await;
        }
        let host: Option<std::net::IpAddr> = url::Url::parse(&self.base).ok().and_then(|u| u.host_str()?.parse().ok());
        let res = media_source::resolve(&self.hub, id, host).await?;
        let mime = media_source::mime_for(&res, ctype);
        let title =
            data.get("extra").and_then(|e| e.get("title")).and_then(Value::as_str).map(str::to_owned).or(res.title.clone()).unwrap_or_else(|| "Alfred".into());
        let meta = didl::metadata(&title, &res.url, &mime, None, None);
        if data.get("announce").and_then(Value::as_bool) == Some(true) {
            let vol = data.get("extra").and_then(|e| e.get("volume")).and_then(Value::as_f64);
            let me = self.coordinator();
            let name = self.name.clone();
            tokio::spawn(async move {
                if let Err(e) = me.announce(res.url, meta, vol).await {
                    tracing::warn!("sonos {name}: announcement: {e:#}");
                }
            });
            return Ok(());
        }
        let r = self.coord_renderer();
        r.set_uri(&res.url, &meta).await?;
        r.play().await
    }

    async fn join(self: &Arc<Self>, data: &Map<String, Value>) -> Result<()> {
        let members = crate::core::value_to_list(data.get("group_members").unwrap_or(&Value::Null));
        if members.is_empty() {
            bail!("group_members is required");
        }
        let master = self.coord_uid();
        for m in members.iter().filter(|m| **m != self.media_id) {
            let s = speaker_by_entity(&self.hub, m).ok_or_else(|| anyhow!("{m} is not a Sonos speaker"))?;
            s.renderer.set_uri(&format!("x-rincon:{master}"), "").await?;
        }
        Ok(())
    }

    async fn browse(self: &Arc<Self>, data: &Map<String, Value>) -> Result<Value> {
        let id = data.get("media_content_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let node = match id {
            None => BrowseMedia::dir(self.name.clone(), "", "sonos").with_children(vec![
                BrowseMedia::dir("Favorites", "FV:2", "favorites"),
                BrowseMedia::dir("Sonos playlists", "SQ:", "playlists").class("playlist"),
                BrowseMedia::dir("Music library", "A:", "library"),
            ]),
            Some(id) => {
                let objs = self.browse_cd(id, true).await?;
                let title = match id {
                    "FV:2" => "Favorites".to_owned(),
                    "SQ:" => "Sonos playlists".to_owned(),
                    "A:" => "Music library".to_owned(),
                    _ => self.browse_cd(id, false).await.ok().and_then(|v| v.into_iter().next()).map(|o| o.title).unwrap_or_else(|| id.to_owned()),
                };
                let kids = objs.iter().map(|o| browse_node(o, &self.base)).collect();
                BrowseMedia::dir(title, id, "sonos").with_children(kids)
            }
        };
        Ok(media_source::browse_response(&self.media_id, &node))
    }

    async fn media(self: &Arc<Self>, service: &str, data: &Map<String, Value>) -> Result<Value> {
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        if service == "browse_media" {
            self.check()?;
            return self.browse(data).await;
        }
        self.check()?;
        match service {
            "play_media" => self.play_media(data).await?,
            "media_play" => self.coord_renderer().play().await?,
            "media_pause" => self.coord_renderer().pause().await?,
            "media_play_pause" => {
                let r = self.coord_renderer();
                if self.coordinator().state.lock().is_playing() {
                    r.pause().await?
                } else {
                    r.play().await?
                }
            }
            "media_stop" => self.coord_renderer().stop().await?,
            "media_next_track" => self.coord_renderer().next().await?,
            "media_previous_track" => self.coord_renderer().previous().await?,
            "media_seek" => self.coord_renderer().seek(num("seek_position").ok_or_else(|| anyhow!("seek_position is required"))?).await?,
            "volume_set" => {
                self.renderer
                    .set_volume((num("volume_level").ok_or_else(|| anyhow!("volume_level is required"))?.clamp(0.0, 1.0) * 100.0).round() as u32)
                    .await?
            }
            "volume_up" | "volume_down" => {
                let delta = if service == "volume_up" { 2 } else { -2 };
                self.renderer.rc("SetRelativeVolume", &[("Channel", "Master".into()), ("Adjustment", delta.to_string())]).await?;
            }
            "volume_mute" => {
                self.renderer.set_mute(data.get("is_volume_muted").and_then(Value::as_bool).ok_or_else(|| anyhow!("is_volume_muted is required"))?).await?
            }
            "select_source" => self.select_source(data.get("source").and_then(Value::as_str).ok_or_else(|| anyhow!("source is required"))?).await?,
            "shuffle_set" | "repeat_set" => {
                let coord = self.coordinator();
                let (mut shuffle, mut repeat) = shuffle_repeat(&coord.play_mode.lock().clone());
                if service == "shuffle_set" {
                    shuffle = data.get("shuffle").and_then(Value::as_bool).ok_or_else(|| anyhow!("shuffle is required"))?;
                } else {
                    repeat = match data.get("repeat").and_then(Value::as_str) {
                        Some("all") => "all",
                        Some("one") => "one",
                        Some("off") => "off",
                        _ => bail!("repeat must be off, all or one"),
                    };
                }
                self.coord_renderer().avt("SetPlayMode", &[("NewPlayMode", play_mode(shuffle, repeat).into())]).await?;
            }
            "clear_playlist" => drop(self.coord_renderer().avt("RemoveAllTracksFromQueue", &[]).await?),
            "join" => self.join(data).await?,
            "unjoin" => drop(self.renderer.avt("BecomeCoordinatorOfStandaloneGroup", &[]).await?),
            other => bail!("media_player.{other} is not supported by {}", self.name),
        }
        self.wake.notify_one();
        Ok(Value::Null)
    }

    async fn set_eq(&self, entity_id: &str, service: &str, data: &Map<String, Value>) -> Result<Value> {
        self.check()?;
        let on = match service {
            "turn_on" => Some(true),
            "turn_off" => Some(false),
            "toggle" => None,
            _ => None,
        };
        let flag = |cur: Option<bool>| if on.is_some() { on } else { Some(!cur.unwrap_or(false)) };
        let v = |b: bool| if b { "1" } else { "0" }.to_owned();
        let ids = &self.ids;
        let eq = self.eq.lock().clone();
        if entity_id == ids.bass || entity_id == ids.treble {
            if service != "set_value" {
                bail!("number.{service} is not supported");
            }
            let n = data
                .get("value")
                .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
                .ok_or_else(|| anyhow!("value is required"))?
                .round()
                .clamp(-10.0, 10.0) as i64;
            if entity_id == ids.bass {
                self.renderer.rc("SetBass", &[("DesiredBass", n.to_string())]).await?;
                self.eq.lock().bass = Some(n);
            } else {
                self.renderer.rc("SetTreble", &[("DesiredTreble", n.to_string())]).await?;
                self.eq.lock().treble = Some(n);
            }
        } else if entity_id == ids.loudness {
            let b = flag(eq.loudness).unwrap_or(true);
            self.renderer.rc("SetLoudness", &[("Channel", "Master".into()), ("DesiredLoudness", v(b))]).await?;
            self.eq.lock().loudness = Some(b);
        } else if Some(entity_id) == ids.night.as_deref() {
            let b = flag(eq.night).unwrap_or(true);
            self.renderer.rc("SetEQ", &[("EQType", "NightMode".into()), ("DesiredValue", v(b))]).await?;
            self.eq.lock().night = Some(b);
        } else if Some(entity_id) == ids.speech.as_deref() {
            let b = flag(eq.speech).unwrap_or(true);
            self.renderer.rc("SetEQ", &[("EQType", "DialogLevel".into()), ("DesiredValue", v(b))]).await?;
            self.eq.lock().speech = Some(b);
        } else {
            bail!("{entity_id} is not a Sonos setting");
        }
        self.publish_eq(true);
        Ok(Value::Null)
    }
}

/// ContentDirectory object → browse node (ids are Sonos object ids).
fn browse_node(o: &didl::Object, base: &str) -> BrowseMedia {
    let (class, ctype) = if o.id.starts_with("FV:2/") { ("directory", "favorite_item_id") } else { didl::media_class(&o.class, o.is_container) };
    let art =
        o.album_art.as_deref().map(|a| upnp::absolute(base, a)).map(
            |a| {
                if a.starts_with("http://") {
                    media_source::proxy_device_url(&a).unwrap_or(a)
                } else {
                    a
                }
            },
        );
    let favorite = o.id.starts_with("FV:2/");
    let playable = favorite || o.url().is_some() || o.id.starts_with("SQ:") || (o.is_container && o.id.starts_with("A:") && o.id != "A:");
    let class = if favorite {
        if o.res_md.as_deref().is_some_and(|m| m.contains("container")) {
            "playlist"
        } else {
            "track"
        }
    } else {
        class
    };
    BrowseMedia {
        title: o.title.clone(),
        media_class: class.into(),
        media_content_id: o.id.clone(),
        media_content_type: ctype.into(),
        can_play: playable,
        can_expand: o.is_container,
        thumbnail: art,
        ..Default::default()
    }
}

struct Owner(Arc<Speaker>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{DOMAIN}:{}", self.0.entry_id)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "media_player" => self.0.media(&call.service, &call.data).await,
            "number" | "switch" => {
                for id in &call.entity_ids {
                    self.0.set_eq(id, &call.service, &call.data).await?;
                }
                Ok(Value::Null)
            }
            d => bail!("{d}.{} not supported", call.service),
        }
    }
}

/// Unregister a speaker when the entry unloads (task abort drops this).
struct Registration(String);

impl Drop for Registration {
    fn drop(&mut self) {
        SPEAKERS.lock().remove(&self.0);
    }
}

pub struct Sonos;

const META: Meta = Meta::new(
    DOMAIN,
    "Sonos",
    "Sonos speakers on the local network: playback, volume, grouping, favorites and playlists, EQ settings and announcements with resume.",
);

#[async_trait]
impl Integration for Sonos {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::{MdnsMatcher, SsdpMatcher};
        let host = |k: &str| [(k.to_owned(), "{host}".to_owned())].into_iter().collect::<BTreeMap<_, _>>();
        let ssdp = vec![SsdpMatcher {
            st: Some("urn:schemas-upnp-org:device:ZonePlayer:1".into()),
            unique_id: Some("{uuid}".into()),
            title: Some("Sonos ({host})".into()),
            prefill: host("host"),
            ..Default::default()
        }];
        let mdns = vec![MdnsMatcher {
            service_type: "_sonos._tcp".into(),
            unique_id: Some("{name}".into()),
            title: Some("Sonos ({host})".into()),
            prefill: host("host"),
            ..Default::default()
        }];
        crate::discovery::Matchers { ssdp, mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.31"], "description": "One entry per speaker (port 1400)." },
                "name": { "type": "string", "title": "Name (default: room name)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = super::tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        #[cfg(test)]
        let (base, callback_override) = (ctx.opt_str("_test_base").unwrap_or_else(|| format!("http://{host}:{PORT}")), ctx.opt_str("_test_callback_base"));
        #[cfg(not(test))]
        let (base, callback_override): (String, Option<String>) = (format!("http://{host}:{PORT}"), None);
        let http = upnp::http();
        let renderer = renderer_for(&http, &base);
        let (uid, room, model, soundbar) = match upnp::description::fetch(&http, &format!("{base}/xml/device_description.xml")).await {
            Ok(d) => {
                if !d.manufacturer.to_ascii_lowercase().contains("sonos") {
                    bail!("{host} is not a Sonos speaker");
                }
                let soundbar = renderer.rc("GetEQ", &[("EQType", "NightMode".into())]).await.is_ok();
                let room = d.room_name.clone().unwrap_or_else(|| d.friendly_name.clone());
                let mut o = Map::new();
                o.insert("uid".into(), json!(d.udn));
                o.insert("room".into(), json!(room));
                o.insert("model".into(), json!(d.model_name));
                o.insert("soundbar".into(), json!(soundbar));
                let _ = super::tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o);
                (d.udn, room, d.model_name, soundbar)
            }
            Err(e) => match ctx.opt_str("uid") {
                Some(u) => (
                    u,
                    ctx.opt_str("room").unwrap_or_else(|| ctx.entry.title.clone()),
                    ctx.opt_str("model").unwrap_or_default(),
                    ctx.opt_bool("soundbar").unwrap_or(false),
                ),
                None => bail!("cannot reach the Sonos speaker at {host}: {e:#}"),
            },
        };
        let name = ctx.opt_str("name").unwrap_or(room);
        let device = super::webostv::device_for(DOMAIN, &name, "Sonos", Some(model.clone()).filter(|m| !m.is_empty()), &uid);
        let media_id = ctx.add_entity("media_player", "media_player", &name, Some(device.clone()), None, None);
        let mut ent = |key: &str, domain: &str, label: &str| ctx.add_entity(key, domain, &format!("{name} {label}"), Some(device.clone()), None, None);
        let ids = Ids {
            bass: ent("bass", "number", "Bass"),
            treble: ent("treble", "number", "Treble"),
            loudness: ent("loudness", "switch", "Loudness"),
            night: soundbar.then(|| ent("night_mode", "switch", "Night mode")),
            speech: soundbar.then(|| ent("speech_enhancement", "switch", "Speech enhancement")),
        };
        let all_ids: Vec<String> =
            [Some(media_id.clone()), Some(ids.bass.clone()), Some(ids.treble.clone()), Some(ids.loudness.clone()), ids.night.clone(), ids.speech.clone()]
                .into_iter()
                .flatten()
                .collect();
        let s = Arc::new(Speaker {
            hub: ctx.hub.clone(),
            entry_id: ctx.entry.entry_id.clone(),
            uid: uid.clone(),
            name: name.clone(),
            model,
            base,
            callback_override,
            http,
            renderer,
            state: Mutex::new(PlayerState::default()),
            play_mode: Mutex::new("NORMAL".into()),
            eq: Mutex::new(Eq::default()),
            group: Mutex::new(Group::default()),
            favorites: Mutex::new(vec![]),
            connected: Mutex::new(false),
            media_id: media_id.clone(),
            ids,
            announcing: tokio::sync::Mutex::new(()),
            wake: TokioNotify::new(),
        });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(s.clone()));
        for id in &all_ids {
            ctx.hub.services.set_owner(id, owner.clone());
            if ctx.hub.states.get(id).is_none() {
                ctx.hub.set_state(id, STATE_UNKNOWN, Attributes::new(), Context::new());
            }
        }
        SPEAKERS.lock().insert(uid.clone(), Arc::downgrade(&s));
        let reg = Registration(uid);
        ctx.spawn(async move {
            let _reg = reg;
            s.run().await;
        });
        Ok(())
    }
}
