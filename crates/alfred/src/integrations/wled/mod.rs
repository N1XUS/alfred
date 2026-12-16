//! WLED (HA: `wled`) over its local JSON API (`/json`, `/json/state`,
//! `/presets.json`) with live state from the `/ws` WebSocket.
//!
//! Entities: main light (master on/brightness + segment 0 color/effect),
//! one extra light per further segment, preset / playlist / palette selects,
//! intensity / speed numbers, nightlight switch, firmware `update`, and
//! estimated current / Wi-Fi signal diagnostics. mDNS `_wled._tcp`.

pub mod model;
#[cfg(test)]
mod tests;

use super::tvcommon::{self, Backoff};
use super::wifi_common::{set_keep_name, Availability};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use model::{Data, Key};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const DEFAULT_KEEPALIVE: Duration = Duration::from_secs(60);
const UPDATE_CHECK: Duration = Duration::from_secs(24 * 3600);
const RELEASES: &str = "https://api.github.com/repos/wled/WLED/releases/latest";

pub struct Dev {
    host: String,
    name: String,
    client: reqwest::Client,
    data: Mutex<Data>,
    /// entity id → key, and key → entity id.
    by_id: Mutex<HashMap<String, Key>>,
    by_key: Mutex<HashMap<Key, String>>,
    avail: Availability,
}

impl Dev {
    fn new(host: &str) -> Self {
        let client = crate::integrations::http_client(
            reqwest::Client::builder().timeout(Duration::from_secs(8)).connect_timeout(Duration::from_secs(5)),
            Some(Duration::from_secs(8)),
        );
        Self {
            host: host.into(),
            name: String::new(),
            client,
            data: Mutex::new(Data::default()),
            by_id: Default::default(),
            by_key: Default::default(),
            avail: Availability::new(format!("wled {host}")),
        }
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let r = self.client.get(format!("http://{}{path}", self.host)).send().await.map_err(|e| anyhow!("{}: {}", self.host, e.without_url()))?;
        if !r.status().is_success() {
            bail!("HTTP {} for {path}", r.status());
        }
        r.json().await.map_err(|e| anyhow!("invalid JSON from {}{path}: {}", self.host, e.without_url()))
    }

    /// Full refresh: `/json` + `/presets.json` (presets are optional).
    async fn fetch(&self) -> Result<()> {
        let mut d = model::parse_json(&self.get("/json").await?)?;
        if let Ok(p) = self.get("/presets.json").await {
            (d.presets, d.playlists) = model::parse_presets(&p);
        }
        let mut cur = self.data.lock();
        d.latest = cur.latest.take();
        *cur = d;
        Ok(())
    }

    async fn post_state(&self, body: &Value) -> Result<Value> {
        let r =
            self.client.post(format!("http://{}/json/state", self.host)).json(body).send().await.map_err(|e| anyhow!("{}: {}", self.host, e.without_url()))?;
        if !r.status().is_success() {
            bail!("WLED rejected the command: HTTP {}", r.status());
        }
        r.json().await.map_err(|e| anyhow!("invalid reply: {}", e.without_url()))
    }

    /// Push every entity's state from `data`.
    fn render(&self, hub: &Arc<Hub>) {
        let d = self.data.lock().clone();
        for (key, id) in self.by_key.lock().iter() {
            if let Some((st, a)) = d.reading(*key) {
                set_keep_name(hub, id, &st, a, &format!("{}{}", self.name, key.suffix()));
            }
        }
    }

    fn ids(&self) -> Vec<String> {
        self.by_key.lock().values().cloned().collect()
    }

    /// One WebSocket session: refresh, then apply pushed states until it drops.
    /// A `{"v":true}` keepalive asks for the full state; silence = dead link.
    async fn session(&self, hub: &Arc<Hub>, backoff: &mut Backoff, keepalive: Duration) -> Result<()> {
        let mut ws = tvcommon::ws_connect(&format!("ws://{}/ws", self.host), Duration::from_secs(8)).await?;
        self.fetch().await?;
        self.avail.ok();
        backoff.reset();
        self.render(hub);
        loop {
            match tokio::time::timeout(keepalive, ws.next()).await {
                Err(_) => {
                    ws.send(Message::Text(r#"{"v":true}"#.into())).await.map_err(|e| anyhow!("ws send: {e}"))?;
                    match tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
                        Ok(Some(Ok(m))) => self.on_message(hub, m),
                        _ => bail!("no answer to keepalive"),
                    }
                }
                Ok(None) => bail!("connection closed"),
                Ok(Some(Err(e))) => bail!("ws: {e}"),
                Ok(Some(Ok(m))) => self.on_message(hub, m),
            }
        }
    }

    fn on_message(&self, hub: &Arc<Hub>, m: Message) {
        if let Message::Text(t) = m {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                self.data.lock().apply(&v);
                self.render(hub);
            }
        }
    }
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("wled:{}", self.0.host)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        for id in &call.entity_ids {
            let Some(key) = self.0.by_id.lock().get(id).copied() else { continue };
            let body = model::command(&self.0.data.lock(), key, &call.service, &call.data)?;
            let state = self.0.post_state(&body).await?;
            self.0.data.lock().apply(&state);
        }
        self.0.render(&hub);
        Ok(Value::Null)
    }
}

pub struct Wled;

const META: Meta = Meta::new("wled", "WLED", "WLED LED controllers over the local JSON API with live WebSocket updates (segments, effects, palettes, presets)");

#[async_trait]
impl Integration for Wled {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        crate::discovery::Matchers { mdns: vec![mdns("_wled._tcp").unique_id("{txt:mac|name}")], ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.60"] },
                "name": { "type": "string", "title": "Device name (default: from the device)" },
                "update_check": { "type": "boolean", "title": "Check GitHub for new WLED releases", "default": true },
                "keepalive": { "type": "number", "title": "Keepalive / refresh interval (s)", "default": 60 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let mut dev = Dev::new(&host);
        dev.fetch().await.map_err(|e| anyhow!("cannot reach WLED at {host}: {e:#}"))?;
        let d = dev.data.lock().clone();
        let mac = d.mac().unwrap_or_else(|| host.clone());
        dev.name = ctx.opt_str("name").or_else(|| d.info["name"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)).unwrap_or_else(|| "WLED".into());
        let device = Device {
            id: format!("wled_{}", crate::core::slugify(&mac)),
            name: dev.name.clone(),
            manufacturer: Some(d.info["brand"].as_str().unwrap_or("WLED").into()),
            model: Some(
                d.info["product"]
                    .as_str()
                    .filter(|p| !p.is_empty() && *p != "FOSS")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("DIY light ({})", d.info["arch"].as_str().unwrap_or("esp"))),
            ),
            sw_version: Some(d.version()),
            identifiers: vec![mac.clone()],
            ..Default::default()
        };
        let dev = Arc::new(dev);
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(dev.clone()));
        for key in d.keys() {
            let controllable = !matches!(key, Key::Update | Key::Current | Key::Signal);
            let id = ctx.add_entity(
                &format!("{mac}-{}", key.uid()),
                key.domain(),
                &format!("{}{}", dev.name, key.suffix()),
                Some(device.clone()),
                None,
                controllable.then(|| owner.clone()),
            );
            dev.by_id.lock().insert(id.clone(), key);
            dev.by_key.lock().insert(key, id);
        }
        let hub = ctx.hub.clone();
        dev.render(&hub);
        tracing::info!("wled {host}: {} v{}, {} segment(s)", dev.name, d.version(), d.segment_ids().len());

        let keepalive = ctx.opt_f64("keepalive").filter(|s| *s > 0.0).map(|s| super::secs_clamped(s, 0.0, 86_400.0)).unwrap_or(DEFAULT_KEEPALIVE);
        let (d2, h2) = (dev.clone(), hub.clone());
        ctx.spawn(async move {
            let mut backoff = Backoff::default();
            loop {
                if let Err(e) = d2.session(&h2, &mut backoff, keepalive).await {
                    d2.avail.fail(&h2, &d2.ids(), &e);
                }
                tokio::time::sleep(backoff.next_delay()).await;
            }
        });
        if ctx.opt_bool("update_check").unwrap_or(true) {
            let (d3, h3) = (dev.clone(), hub);
            ctx.spawn(async move {
                loop {
                    match latest_release(&d3.client).await {
                        Ok(v) => {
                            d3.data.lock().latest = Some(v);
                            d3.render(&h3);
                        }
                        Err(e) => tracing::debug!("wled: release check: {e:#}"),
                    }
                    tokio::time::sleep(UPDATE_CHECK).await;
                }
            });
        }
        Ok(())
    }
}

/// Latest stable WLED release tag (without the leading `v`).
async fn latest_release(client: &reqwest::Client) -> Result<String> {
    let v: Value = client.get(RELEASES).header("User-Agent", "alfred-hub").send().await?.error_for_status()?.json().await?;
    v["tag_name"].as_str().map(|t| t.trim_start_matches('v').to_owned()).ok_or_else(|| anyhow!("no tag_name"))
}
