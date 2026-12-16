//! Shared UPnP / DLNA plumbing for `sonos`, `dlna_dmr` and `dlna_dms`:
//! XML, SOAP, device descriptions, DIDL-Lite, GENA events and an
//! AVTransport + RenderingControl client ([`Renderer`]).

pub mod description;
pub mod didl;
pub mod gena;
pub mod soap;
#[cfg(test)]
pub mod testdev;

use anyhow::{anyhow, Result};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

pub const AVT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
pub const RC: &str = "urn:schemas-upnp-org:service:RenderingControl:1";
pub const CD: &str = "urn:schemas-upnp-org:service:ContentDirectory:1";
pub const ZGT: &str = "urn:schemas-upnp-org:service:ZoneGroupTopology:1";

/// HTTP client for LAN devices: short timeouts, no redirects, no proxy.
pub fn http() -> reqwest::Client {
    crate::integrations::http_client(
        reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .connect_timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy(),
        Some(Duration::from_secs(8)),
    )
}

/// Short error kind (no URL: they may carry tokens).
pub fn http_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        "connection refused or host unreachable".into()
    } else if let Some(s) = e.status() {
        format!("HTTP {s}")
    } else {
        "request failed".into()
    }
}

/// Body as text, refusing more than `max` bytes.
pub async fn read_limited(mut res: reqwest::Response, max: usize) -> Result<String> {
    if res.content_length().is_some_and(|l| l as usize > max) {
        return Err(anyhow!("response too large"));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| anyhow!("{}", http_error(&e)))? {
        if buf.len() + chunk.len() > max {
            return Err(anyhow!("response too large"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Base URL the device can send GENA events to (override for tests).
pub fn callback_base(hub: &Arc<crate::core::Hub>, device_host: &str, override_base: Option<&str>) -> String {
    if let Some(b) = override_base.filter(|b| !b.is_empty()) {
        return b.trim_end_matches('/').to_owned();
    }
    let ip: Option<IpAddr> = device_host.parse().ok();
    super::media_source::base_url(hub, ip)
}

/// AVTransport + RenderingControl client (instance 0).
#[derive(Clone)]
pub struct Renderer {
    pub http: reqwest::Client,
    pub avt_url: String,
    pub avt_type: String,
    pub rc_url: Option<String>,
    pub rc_type: String,
}

/// Transport + position snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Position {
    pub track: Option<u32>,
    pub duration: Option<f64>,
    pub position: Option<f64>,
    pub track_uri: Option<String>,
    pub metadata: Option<String>,
}

impl Renderer {
    pub fn from_device(http: reqwest::Client, d: &description::Device) -> Result<Self> {
        let avt = d.service("urn:schemas-upnp-org:service:AVTransport:").ok_or_else(|| anyhow!("device has no AVTransport service"))?;
        let rc = d.service("urn:schemas-upnp-org:service:RenderingControl:");
        Ok(Self {
            http,
            avt_url: avt.control_url.clone(),
            avt_type: avt.service_type.clone(),
            rc_url: rc.map(|r| r.control_url.clone()),
            rc_type: rc.map(|r| r.service_type.clone()).unwrap_or_else(|| RC.into()),
        })
    }

    pub async fn avt(&self, action: &str, args: &[(&str, String)]) -> Result<BTreeMap<String, String>> {
        let mut a: Vec<(&str, String)> = vec![("InstanceID", "0".into())];
        a.extend(args.iter().cloned());
        soap::call(&self.http, &self.avt_url, &self.avt_type, action, &a).await
    }

    pub async fn rc(&self, action: &str, args: &[(&str, String)]) -> Result<BTreeMap<String, String>> {
        let url = self.rc_url.as_deref().ok_or_else(|| anyhow!("device has no RenderingControl service"))?;
        let mut a: Vec<(&str, String)> = vec![("InstanceID", "0".into())];
        a.extend(args.iter().cloned());
        soap::call(&self.http, url, &self.rc_type, action, &a).await
    }

    pub async fn set_uri(&self, uri: &str, meta: &str) -> Result<()> {
        self.avt("SetAVTransportURI", &[("CurrentURI", uri.into()), ("CurrentURIMetaData", meta.into())]).await.map(drop)
    }
    pub async fn play(&self) -> Result<()> {
        self.avt("Play", &[("Speed", "1".into())]).await.map(drop)
    }
    pub async fn pause(&self) -> Result<()> {
        self.avt("Pause", &[]).await.map(drop)
    }
    pub async fn stop(&self) -> Result<()> {
        self.avt("Stop", &[]).await.map(drop)
    }
    pub async fn next(&self) -> Result<()> {
        self.avt("Next", &[]).await.map(drop)
    }
    pub async fn previous(&self) -> Result<()> {
        self.avt("Previous", &[]).await.map(drop)
    }
    pub async fn seek(&self, secs: f64) -> Result<()> {
        self.avt("Seek", &[("Unit", "REL_TIME".into()), ("Target", didl::fmt_hms(secs))]).await.map(drop)
    }
    pub async fn seek_track(&self, n: u32) -> Result<()> {
        self.avt("Seek", &[("Unit", "TRACK_NR".into()), ("Target", n.to_string())]).await.map(drop)
    }
    /// CurrentTransportState (PLAYING, PAUSED_PLAYBACK, STOPPED, TRANSITIONING, NO_MEDIA_PRESENT).
    pub async fn transport_state(&self) -> Result<String> {
        Ok(self.avt("GetTransportInfo", &[]).await?.remove("CurrentTransportState").unwrap_or_default())
    }
    pub async fn position(&self) -> Result<Position> {
        let r = self.avt("GetPositionInfo", &[]).await?;
        Ok(Position {
            track: r.get("Track").and_then(|t| t.parse().ok()),
            duration: r.get("TrackDuration").and_then(|t| didl::parse_hms(t)),
            position: r.get("RelTime").and_then(|t| didl::parse_hms(t)),
            track_uri: r.get("TrackURI").filter(|s| !s.is_empty()).cloned(),
            metadata: r.get("TrackMetaData").filter(|s| !s.is_empty() && *s != "NOT_IMPLEMENTED").cloned(),
        })
    }
    /// (CurrentURI, CurrentURIMetaData).
    pub async fn media_info(&self) -> Result<(String, String)> {
        let mut r = self.avt("GetMediaInfo", &[]).await?;
        Ok((r.remove("CurrentURI").unwrap_or_default(), r.remove("CurrentURIMetaData").unwrap_or_default()))
    }
    pub async fn volume(&self) -> Result<u32> {
        let r = self.rc("GetVolume", &[("Channel", "Master".into())]).await?;
        r.get("CurrentVolume").and_then(|v| v.parse().ok()).ok_or_else(|| anyhow!("GetVolume: no value"))
    }
    pub async fn set_volume(&self, v: u32) -> Result<()> {
        self.rc("SetVolume", &[("Channel", "Master".into()), ("DesiredVolume", v.min(100).to_string())]).await.map(drop)
    }
    pub async fn mute(&self) -> Result<bool> {
        let r = self.rc("GetMute", &[("Channel", "Master".into())]).await?;
        Ok(r.get("CurrentMute").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")))
    }
    pub async fn set_mute(&self, m: bool) -> Result<()> {
        self.rc("SetMute", &[("Channel", "Master".into()), ("DesiredMute", if m { "1" } else { "0" }.into())]).await.map(drop)
    }
}

/// Media state of a UPnP renderer (DLNA DMR, Sonos), fed by GENA LastChange
/// events and polling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerState {
    pub transport: String,
    pub volume: Option<u32>,
    pub muted: Option<bool>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub art: Option<String>,
    pub duration: Option<f64>,
    pub position: Option<f64>,
    pub position_at: Option<chrono::DateTime<chrono::Utc>>,
    pub uri: Option<String>,
    pub mime: Option<String>,
    pub track: Option<u32>,
}

impl PlayerState {
    /// Apply AVTransport / RenderingControl LastChange values. Returns whether anything changed.
    pub fn apply(&mut self, lc: &BTreeMap<String, String>) -> bool {
        let before = self.clone();
        if let Some(t) = lc.get("TransportState") {
            if t != &self.transport && (t == "PLAYING" || self.transport == "PLAYING") {
                self.position_at = Some(chrono::Utc::now());
            }
            self.transport = t.clone();
        }
        if let Some(v) = lc.get("Volume").and_then(|v| v.parse().ok()) {
            self.volume = Some(v);
        }
        if let Some(m) = lc.get("Mute") {
            self.muted = Some(m == "1" || m.eq_ignore_ascii_case("true"));
        }
        if let Some(d) = lc.get("CurrentTrackDuration") {
            self.duration = didl::parse_hms(d);
        }
        if let Some(t) = lc.get("CurrentTrack").and_then(|v| v.parse().ok()) {
            self.track = Some(t);
        }
        if let Some(u) = lc.get("CurrentTrackURI").or_else(|| lc.get("AVTransportURI")) {
            self.uri = Some(u.clone()).filter(|u| !u.is_empty());
        }
        if let Some(p) = lc.get("RelativeTimePosition").and_then(|p| didl::parse_hms(p)) {
            self.position = Some(p);
            self.position_at = Some(chrono::Utc::now());
        }
        if let Some(md) = lc.get("CurrentTrackMetaData") {
            self.set_metadata(md);
        }
        *self != before
    }

    pub fn set_metadata(&mut self, md: &str) {
        let o = didl::parse(md).ok().and_then(|v| v.into_iter().next());
        self.title = o.as_ref().map(|o| o.title.clone()).filter(|t| !t.is_empty());
        self.artist = o.as_ref().and_then(|o| o.artist.clone());
        self.album = o.as_ref().and_then(|o| o.album.clone());
        self.art = o.as_ref().and_then(|o| o.album_art.clone());
        if let Some(m) = o.as_ref().and_then(|o| o.mime()) {
            self.mime = Some(m);
        }
    }

    /// Apply a polled position (only bumps the timestamp when it moved).
    pub fn apply_position(&mut self, p: &Position) -> bool {
        let before = self.clone();
        if p.duration.is_some() {
            self.duration = p.duration;
        }
        if p.track.is_some() {
            self.track = p.track;
        }
        if let Some(u) = &p.track_uri {
            self.uri = Some(u.clone());
        }
        if let Some(md) = &p.metadata {
            self.set_metadata(md);
        }
        if p.position != self.position {
            self.position = p.position;
            self.position_at = Some(chrono::Utc::now());
        }
        *self != before
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.transport.as_str(), "PLAYING" | "TRANSITIONING")
    }

    /// HA attributes. `art_base`: base URL for relative album art.
    pub fn attributes(&self, name: &str, features: u64, art_base: &str) -> crate::core::Attributes {
        use serde_json::json;
        let mut a = crate::core::Attributes::new();
        a.insert("friendly_name".into(), json!(name));
        a.insert("supported_features".into(), json!(features));
        a.insert("device_class".into(), json!("speaker"));
        // Live render flag for the home view.
        a.insert("playing".into(), json!(self.is_playing()));
        if let Some(v) = self.volume {
            a.insert("volume_level".into(), json!(v as f64 / 100.0));
        }
        if let Some(m) = self.muted {
            a.insert("is_volume_muted".into(), json!(m));
        }
        let mut put = |k: &str, v: &Option<String>| {
            if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
                a.insert(k.into(), json!(v));
            }
        };
        put("media_title", &self.title);
        put("media_artist", &self.artist);
        put("media_album_name", &self.album);
        put("media_content_id", &self.uri);
        if let Some(art) = &self.art {
            let abs = absolute(art_base, art);
            // LAN art goes through the hub so remote UIs can load it.
            let pic = if abs.starts_with("http://") { super::media_source::proxy_url(&abs, vec![]).unwrap_or(abs) } else { abs };
            a.insert("entity_picture".into(), json!(pic));
        }
        if self.title.is_some() {
            let ct = if self.mime.as_deref().is_some_and(|m| m.starts_with("video/")) { "video" } else { "music" };
            a.insert("media_content_type".into(), json!(ct));
        }
        if let Some(d) = self.duration.filter(|d| *d > 0.0) {
            a.insert("media_duration".into(), json!(d));
        }
        if let (Some(p), Some(at)) = (self.position, self.position_at) {
            a.insert("media_position".into(), json!(p));
            a.insert("media_position_updated_at".into(), json!(at.to_rfc3339()));
        }
        a
    }

    pub fn ha_state(&self) -> &'static str {
        ha_state(&self.transport)
    }
}

/// UPnP transport state → HA media_player state.
pub fn ha_state(transport: &str) -> &'static str {
    match transport {
        "PLAYING" | "TRANSITIONING" => "playing",
        "PAUSED_PLAYBACK" | "PAUSED_RECORDING" => "paused",
        _ => "idle",
    }
}

/// Resolve a possibly relative album-art URL against the device's base.
pub fn absolute(base: &str, u: &str) -> String {
    if u.starts_with("http://") || u.starts_with("https://") {
        return u.to_owned();
    }
    url::Url::parse(base).and_then(|b| b.join(u)).map(|x| x.to_string()).unwrap_or_else(|_| u.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_and_urls() {
        assert_eq!(ha_state("PLAYING"), "playing");
        assert_eq!(ha_state("PAUSED_PLAYBACK"), "paused");
        assert_eq!(ha_state("STOPPED"), "idle");
        assert_eq!(ha_state("NO_MEDIA_PRESENT"), "idle");
        assert_eq!(absolute("http://10.0.0.5:1400/", "/getaa?s=1&u=x"), "http://10.0.0.5:1400/getaa?s=1&u=x");
        assert_eq!(absolute("http://10.0.0.5:1400/", "https://cdn/x.jpg"), "https://cdn/x.jpg");
    }
}
