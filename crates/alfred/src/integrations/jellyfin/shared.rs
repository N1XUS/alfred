//! Small helpers shared by the media-server integrations (`jellyfin`, `plex`,
//! `kodi`): HTTP client + secret-free error text, a playback position tracker
//! (no state churn while playing), a proxy-URL cache for artwork, a "log once
//! when unreachable" helper and tracking of entities created after setup
//! (session players, library sensors), which are marked unavailable and lose
//! their owner when the entry unloads (the guard lives in the entry's task).

use crate::core::registry::Device;
use crate::core::{Context, EntityOwner, Hub, STATE_UNAVAILABLE};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// HTTP client with short timeouts. `insecure`: accept any TLS certificate
/// (Plex with a self-signed / plex.direct certificate on a LAN IP).
pub fn http_client(insecure: bool) -> reqwest::Client {
    crate::integrations::http_client(
        reqwest::Client::builder().timeout(Duration::from_secs(15)).connect_timeout(Duration::from_secs(5)).danger_accept_invalid_certs(insecure),
        Some(Duration::from_secs(15)),
    )
}

/// Error text without the request URL (which may carry a token).
pub fn http_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        "connection failed".into()
    } else if let Some(s) = e.status() {
        format!("HTTP {}", s.as_u16())
    } else if e.is_decode() {
        "invalid response".into()
    } else {
        "request failed".into()
    }
}

/// Playback position bookkeeping: keeps the previous `media_position` /
/// `media_position_updated_at` while the reported position matches the
/// extrapolated one, so polling doesn't rewrite the state every few seconds.
#[derive(Debug, Default, Clone)]
pub struct Position {
    pos: Option<f64>,
    at: Option<DateTime<Utc>>,
    playing: bool,
}

impl Position {
    /// Returns (media_position, media_position_updated_at as RFC 3339).
    pub fn update(&mut self, pos: Option<f64>, playing: bool) -> (Option<f64>, Option<String>) {
        let now = Utc::now();
        let Some(p) = pos else {
            *self = Self::default();
            return (None, None);
        };
        let keep = match (self.pos, self.at) {
            (Some(old), Some(at)) if self.playing == playing => {
                let expected = if playing { old + (now - at).num_milliseconds() as f64 / 1000.0 } else { old };
                (p - expected).abs() < 3.0
            }
            _ => false,
        };
        if !keep {
            self.pos = Some((p * 10.0).round() / 10.0);
            self.at = Some(now);
            self.playing = playing;
        }
        (self.pos, self.at.map(|t| t.to_rfc3339()))
    }
}

/// Upstream URL → hub proxy URL (`/api/media_source/proxy/<token>`), re-issued
/// hourly (tokens expire after 6 h) so artwork of long sessions keeps working.
#[derive(Default)]
pub struct ProxyCache(Mutex<HashMap<String, (String, Instant)>>);

impl ProxyCache {
    /// Proxy path for the configured server's own `url` (sent with `headers`).
    pub fn get(&self, url: &str, headers: impl FnOnce() -> Vec<(String, String)>) -> Option<String> {
        self.get_with(url, || crate::integrations::media_source::proxy_url(url, headers()))
    }

    /// Cached proxy path, made by `make` on a miss.
    pub fn get_with(&self, url: &str, make: impl FnOnce() -> Option<String>) -> Option<String> {
        let mut m = self.0.lock();
        if let Some((p, at)) = m.get(url) {
            if at.elapsed() < Duration::from_secs(3600) {
                return Some(p.clone());
            }
        }
        let p = make()?;
        if m.len() >= 256 {
            m.clear();
        }
        m.insert(url.to_owned(), (p.clone(), Instant::now()));
        Some(p)
    }
}

/// "Not reachable" logged once at info, then at debug until it recovers.
#[derive(Default)]
pub struct DownLog(bool);

impl DownLog {
    pub fn fail(&mut self, what: &str, msg: &str) {
        if self.0 {
            tracing::debug!("{what}: {msg}");
        } else {
            tracing::info!("{what}: not reachable: {msg}");
            self.0 = true;
        }
    }
    pub fn ok(&mut self, what: &str) {
        if self.0 {
            tracing::info!("{what}: reachable again");
        }
        self.0 = false;
    }
}

/// Entities registered after setup (they come and go with sessions).
pub struct Tracked {
    hub: Arc<Hub>,
    platform: String,
    ids: Mutex<Vec<String>>,
}

impl Tracked {
    pub fn new(hub: Arc<Hub>, platform: &str) -> Arc<Self> {
        Arc::new(Self { hub, platform: platform.to_owned(), ids: Mutex::new(vec![]) })
    }

    /// Register (or re-attach) an entity; returns its entity id.
    pub fn register(&self, unique_id: &str, domain: &str, name: &str, device: Option<Device>, owner: Option<Arc<dyn EntityOwner>>) -> String {
        let device_id = device.map(|d| self.hub.registry.upsert_device(Device { platform: self.platform.clone(), ..d }).id);
        let id = self.hub.register_entity(&self.platform, Some(unique_id), domain, name, device_id, None, owner);
        let mut ids = self.ids.lock();
        if !ids.contains(&id) {
            ids.push(id.clone());
        }
        id
    }

    pub fn ids(&self) -> Vec<String> {
        self.ids.lock().clone()
    }

    /// Mark one entity unavailable (keeps its attributes).
    pub fn set_unavailable(&self, id: &str) {
        set_unavailable(&self.hub, id);
    }
}

pub fn set_unavailable(hub: &Arc<Hub>, id: &str) {
    if let Some(s) = hub.states.get(id) {
        if s.state != STATE_UNAVAILABLE {
            hub.states.set(id, STATE_UNAVAILABLE, s.attributes, false, Context::new());
        }
    }
}

/// Move into the entry's task: when the entry unloads (task aborted) the
/// tracked entities become unavailable and their owners are removed.
pub struct TrackedGuard(pub Arc<Tracked>);

impl Drop for TrackedGuard {
    fn drop(&mut self) {
        for id in self.0.ids() {
            self.0.hub.services.remove_owner(&id);
            set_unavailable(&self.0.hub, &id);
        }
    }
}

/// Normalise a server URL option: http(s) only, no trailing slash / query.
pub fn clean_url(u: &str) -> anyhow::Result<String> {
    let u = u.trim().trim_end_matches('/');
    let p = url::Url::parse(u).map_err(|_| anyhow::anyhow!("url must look like http://192.168.1.10:8096"))?;
    if !matches!(p.scheme(), "http" | "https") || p.host_str().is_none() || p.query().is_some() || !p.username().is_empty() {
        anyhow::bail!("url must be an http(s) URL without credentials or query");
    }
    Ok(u.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_keeps_timestamp_while_on_track() {
        let mut p = Position::default();
        let (a, t1) = p.update(Some(10.0), true);
        assert_eq!(a, Some(10.0));
        let (b, t2) = p.update(Some(10.5), true);
        assert_eq!((b, &t2), (Some(10.0), &t1));
        let (c, _) = p.update(Some(100.0), true);
        assert_eq!(c, Some(100.0));
        let (d, _) = p.update(Some(100.0), false);
        assert_eq!(d, Some(100.0));
        assert_eq!(p.update(None, false), (None, None));
    }

    #[test]
    fn urls() {
        assert_eq!(clean_url(" http://10.0.0.2:8096/ ").unwrap(), "http://10.0.0.2:8096");
        assert!(clean_url("ftp://x").is_err());
        assert!(clean_url("http://u:p@x").is_err());
        assert!(clean_url("nope").is_err());
    }
}
