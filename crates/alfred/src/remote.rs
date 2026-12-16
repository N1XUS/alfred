//! Remote access through an Alfred relay (see docs/remote.md).

use crate::core::Hub;
use anyhow::{bail, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub use alfred_tunnel::TunnelStatus;

pub mod cloudflare;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteConfig {
    pub enabled: bool,
    pub relay_url: String,
    pub hub_id: String,
    #[serde(default, skip_serializing)]
    pub hub_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Stored {
    enabled: bool,
    relay_url: String,
    hub_id: String,
    hub_secret: String,
    /// Optional relay registration token (relays started with `--registration-token`).
    #[serde(default)]
    registration_token: Option<String>,
    /// Public URL advertised by `relay_url` on connect (per-hub subdomain when the relay
    /// has a domain). Cleared when the relay changes.
    #[serde(default)]
    advertised_url: Option<String>,
}

const K: &str = "remote/config";

pub struct Remote {
    hub: Arc<Hub>,
    local_base: String,
    task: Mutex<Option<JoinHandle<()>>>,
    url_task: Mutex<Option<JoinHandle<()>>>,
    status: Mutex<watch::Receiver<TunnelStatus>>,
    /// Cloudflare Tunnel (a locally installed cloudflared), independent of the relay.
    pub cloudflare: Arc<cloudflare::Cloudflared>,
}

impl Remote {
    pub fn new(hub: Arc<Hub>, local_port: u16) -> Arc<Self> {
        let (_, rx) = watch::channel(TunnelStatus::Disabled);
        let cloudflare = cloudflare::Cloudflared::new(hub.clone());
        Arc::new(Self {
            cloudflare,
            hub,
            local_base: format!("http://127.0.0.1:{local_port}"),
            task: Mutex::new(None),
            url_task: Mutex::new(None),
            status: Mutex::new(rx),
        })
    }

    fn stored(&self) -> Stored {
        let mut s: Stored = self.hub.storage.get(K).ok().flatten().unwrap_or_default();
        if s.hub_id.is_empty() {
            let (id, secret) = alfred_tunnel::generate_credentials();
            s.hub_id = id;
            s.hub_secret = secret;
            let _ = self.hub.storage.set(K, &s);
        }
        s
    }

    pub fn start(&self) {
        let s = self.stored();
        self.stop();
        if !s.enabled || s.relay_url.is_empty() {
            let (_, rx) = watch::channel(TunnelStatus::Disabled);
            *self.status.lock() = rx;
            return;
        }
        let (tx, rx) = watch::channel(TunnelStatus::Connecting);
        *self.status.lock() = rx;
        let relay_url = s.relay_url.clone();
        let cfg = alfred_tunnel::TunnelConfig {
            relay_url: s.relay_url,
            hub_id: s.hub_id,
            hub_secret: s.hub_secret,
            local_base: self.local_base.clone(),
            registration_token: s.registration_token,
        };
        let (utx, mut urx) = watch::channel(None);
        *self.task.lock() = Some(tokio::spawn(alfred_tunnel::run_with_public_url(cfg, tx, utx)));
        // Remember the relay's advertised URL so pairing works while disconnected too.
        let hub = self.hub.clone();
        *self.url_task.lock() = Some(tokio::spawn(async move {
            while urx.changed().await.is_ok() {
                let Some(u) = urx.borrow_and_update().clone() else { continue };
                let mut s: Stored = hub.storage.get(K).ok().flatten().unwrap_or_default();
                if s.relay_url == relay_url && s.advertised_url.as_deref() != Some(u.as_str()) {
                    s.advertised_url = Some(u);
                    let _ = hub.storage.set(K, &s);
                }
            }
        }));
    }

    /// Hub URL behind the relay: the relay-advertised one (own origin per hub when the
    /// relay has a domain), else the shared-origin path form.
    /// With the relay off and Cloudflare Tunnel on, the tunnel's public hostname.
    pub fn public_url(&self) -> Option<String> {
        let s = self.stored();
        if !s.enabled && self.cloudflare.enabled() {
            if let Some(u) = self.cloudflare.public_url() {
                return Some(u);
            }
        }
        if s.relay_url.is_empty() {
            return None;
        }
        Some(s.advertised_url.clone().unwrap_or_else(|| alfred_tunnel::public_url(&s.relay_url, &s.hub_id)))
    }

    pub fn info(&self) -> Value {
        let s = self.stored();
        let status = self.status.lock().borrow().clone();
        let (st, err) = match status {
            TunnelStatus::Disabled => ("disabled", None),
            TunnelStatus::Connecting => ("connecting", None),
            TunnelStatus::Connected => ("connected", None),
            TunnelStatus::Disconnected { error } => ("disconnected", Some(error)),
        };
        let shared_origin = self.public_url().is_some_and(|u| u.contains("/h/"));
        json!({ "enabled": s.enabled, "relay_url": s.relay_url, "hub_id": s.hub_id, "status": st, "public_url": self.public_url(), "shared_origin": shared_origin, "registration_token_set": s.registration_token.is_some(), "last_error": err, "cloudflare": self.cloudflare.summary() })
    }

    pub fn configure(&self, enabled: bool, relay_url: String, registration_token: Option<String>) -> Result<Value> {
        let relay_url = relay_url.trim().trim_end_matches('/').to_owned();
        if enabled {
            // Plain http would expose the hub secret; only allow it for a relay on this machine.
            let loopback = url::Url::parse(&relay_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .is_some_and(|h| h == "localhost" || h == "127.0.0.1" || h == "[::1]");
            if !(relay_url.starts_with("https://") || (relay_url.starts_with("http://") && loopback)) {
                bail!("relay URL must start with https:// (http:// is only allowed for localhost)");
            }
        }
        let mut s = self.stored();
        s.enabled = enabled;
        if s.relay_url != relay_url {
            s.advertised_url = None;
        }
        s.relay_url = relay_url;
        if let Some(t) = registration_token {
            s.registration_token = Some(t.trim().to_owned()).filter(|t| !t.is_empty());
        }
        self.hub.storage.set(K, &s)?;
        self.start();
        Ok(self.info())
    }

    pub fn stop(&self) {
        if let Some(t) = self.task.lock().take() {
            t.abort();
        }
        if let Some(t) = self.url_task.lock().take() {
            t.abort();
        }
    }
}
