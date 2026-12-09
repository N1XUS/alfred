//! Xiaomi MiWiFi router presence (stock firmware, e.g. AX3000 / RA80,
//! AX3000T / RD03): reads the router's connected-client list over its local
//! luci HTTP API (see [`luci`]). Tracking, sensors and services are shared
//! with the other routers in [`super::router_presence`].
//!
//! Setup: host (default 192.168.31.1) + router admin password. Docs: docs/presence.md.

pub mod luci;
#[cfg(test)]
mod tests;

use super::router_presence::{self as rp, Brand, Client, FetchError, Info, Router, Source};
use super::tvcommon::clean_host;
use super::{Integration, SetupCtx};
use crate::core::Hub;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use luci::{Hash, Luci, LuciError, Mode};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

pub use rp::{is_private_mac, parse_track_option, phone_hint, TrackCfg};

pub const DOMAIN: &str = "xiaomi_miwifi";
pub const DEFAULT_HOST: &str = "192.168.31.1";

const BRAND: Brand = Brand { domain: DOMAIN, label: "Xiaomi router", manufacturer: "Xiaomi", note: "" };

/// Every `xiaomi_miwifi.*` service reveals or changes LAN client data: admin only.
pub fn is_admin_only(_service: &str) -> bool {
    true
}

fn k_hash(entry_id: &str) -> String {
    format!("{DOMAIN}/{entry_id}/hash")
}
const K_NONCE_MAC: &str = "xiaomi_miwifi/nonce_mac";

/// Stable random locally-administered MAC for the login nonce (the web UI
/// uses the browser's MAC; the router does not check it).
fn nonce_mac(hub: &Hub) -> String {
    if let Ok(Some(m)) = hub.storage.get::<String>(K_NONCE_MAC) {
        return m;
    }
    let mut b: [u8; 6] = rand::random();
    b[0] = (b[0] & 0xfc) | 0x02;
    let m = b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(":");
    let _ = hub.storage.set(K_NONCE_MAC, &m);
    m
}

impl From<LuciError> for FetchError {
    fn from(e: LuciError) -> Self {
        match e {
            LuciError::Auth => FetchError::Auth(e.to_string()),
            LuciError::RateLimited(s) => FetchError::RateLimited(s),
            LuciError::Connection(m) => FetchError::Unreachable(m),
            other => FetchError::Other(other.to_string()),
        }
    }
}

/// The MiWiFi luci API as a client-list source.
pub struct Miwifi {
    pub luci: Luci,
    hub: Arc<Hub>,
    entry_id: String,
    host: String,
}

#[async_trait]
impl Source for Miwifi {
    async fn clients(&self) -> Result<Vec<Client>, FetchError> {
        let had_hash = self.luci.hash();
        let r = self.fetch().await;
        // Remember the login hash the router accepted (auto mode).
        if self.luci.hash() != had_hash {
            if let Some(h) = self.luci.hash() {
                let _ = self.hub.storage.set(&k_hash(&self.entry_id), &h);
            }
        }
        r.map_err(FetchError::from)
    }

    async fn wan_up(&self) -> Option<bool> {
        match self.luci.get(luci::P_WAN_INFO).await {
            Ok(v) => luci::parse_wan_up(&v),
            Err(e) => {
                tracing::debug!("xiaomi_miwifi {}: wan_info: {e}", self.host);
                None
            }
        }
    }

    fn has_wan(&self) -> bool {
        true
    }

    fn status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("login".into(), json!(if self.luci.logged_in() { "ok" } else { "logged_out" }));
        m.insert("password_hash".into(), json!(self.luci.hash().map(Hash::as_str)));
        m
    }
}

impl Miwifi {
    async fn fetch(&self) -> Result<Vec<Client>, LuciError> {
        let list = self.luci.get(luci::P_DEVICE_LIST).await?;
        let mut clients = luci::parse_device_list(&list)?;
        // Signal strength is a nice-to-have: older firmware may lack the call.
        match self.luci.get(luci::P_WIFI_CLIENTS).await {
            Ok(w) => luci::merge_wifi(&mut clients, &luci::parse_wifi_clients(&w)),
            Err(e @ (LuciError::Auth | LuciError::RateLimited(_))) => return Err(e),
            Err(e) => tracing::debug!("xiaomi_miwifi {}: wifi clients: {e}", self.host),
        }
        Ok(clients)
    }
}

pub struct XiaomiMiwifi;

#[async_trait]
impl Integration for XiaomiMiwifi {
    fn domain(&self) -> &'static str {
        DOMAIN
    }
    fn name(&self) -> &'static str {
        "Xiaomi router (presence)"
    }
    fn description(&self) -> &'static str {
        "Home/away from a Xiaomi MiWiFi router's connected-device list (AX3000, AX3000T, AX3600, … stock firmware). Needs the router admin password."
    }
    fn single_instance(&self) -> bool {
        true
    }
    fn config_schema(&self) -> Value {
        let mut props = Map::new();
        props.insert("host".into(), json!({ "type": "string", "title": "Router address", "default": DEFAULT_HOST, "examples": [DEFAULT_HOST] }));
        props.insert("password".into(), json!({ "type": "string", "title": "Router admin password (the one for the router's web page)", "format": "password" }));
        rp::common_schema(&mut props);
        props.insert("encryption".into(), json!({ "type": "string", "title": "Login hash (auto works for old and new firmware)", "enum": ["auto", "sha1", "sha256"], "default": "auto" }));
        json!({ "type": "object", "required": ["password"], "properties": props })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let r = setup_router(ctx).await?;
        rp::spawn_poll_loop(ctx, r);
        Ok(())
    }
}

/// Everything but the poll loop (tests drive [`Router::poll`] themselves).
pub(crate) async fn setup_router(ctx: &mut SetupCtx) -> Result<Arc<Router<Miwifi>>> {
    let host = clean_host(&ctx.opt_str("host").unwrap_or_else(|| DEFAULT_HOST.to_owned()))?;
    let password = ctx.opt_str("password").ok_or_else(|| anyhow!("the router admin password is required"))?;
    let hub = ctx.hub.clone();
    let entry_id = ctx.entry.entry_id.clone();
    let mode = Mode::parse(ctx.opt_str("encryption").as_deref());
    let known: Option<Hash> = hub.storage.get(&k_hash(&entry_id)).ok().flatten();
    let timeout = Duration::from_secs_f64(ctx.opt_f64("timeout").unwrap_or(10.0).clamp(1.0, 30.0));
    let luci = Luci::new(&host, &password, mode, known, &nonce_mac(&hub), timeout);

    // First contact: a wrong password fails setup right away (no retry loop);
    // an unreachable router is retried in the background.
    let mut info = Info::default();
    match luci.login().await {
        Ok(h) => {
            let _ = hub.storage.set(&k_hash(&entry_id), &h);
            match luci.get(luci::P_INIT_INFO).await {
                Ok(v) => {
                    let (model, hardware, firmware) = luci::parse_init_info(&v);
                    info = Info { model, hardware, firmware };
                }
                Err(e) => tracing::debug!("xiaomi_miwifi {host}: init_info: {e}"),
            }
        }
        Err(e @ (LuciError::Auth | LuciError::RateLimited(_))) => bail!("{e}. Check the password you use on the router's web page (http://{host})."),
        Err(e) => tracing::warn!("xiaomi_miwifi {host}: {e}; retrying in the background"),
    }
    tracing::info!("xiaomi_miwifi {host}: {} {}", info.hardware.as_deref().or(info.model.as_deref()).unwrap_or("router"), luci.hash().map(Hash::as_str).unwrap_or("login pending"));
    let source = Miwifi { luci, hub, entry_id, host: host.clone() };
    Ok(rp::build(ctx, BRAND, host, source, info))
}
