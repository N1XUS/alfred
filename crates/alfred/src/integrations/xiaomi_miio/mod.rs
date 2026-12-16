//! Xiaomi Miio: local miIO protocol (UDP 54321, token-encrypted) for
//! chuangmi plugs, zhimi air purifiers (legacy + MiOT 3/3H/Pro H), Roborock
//! vacuums and zhimi humidifiers. Polled (default 15 s); mDNS `_miio._udp`
//! discovery plus an explicit hello-broadcast scan.

mod devices;
mod protocol;
#[cfg(test)]
mod tests;

use super::tvcommon::{clean_host, norm_mac, Backoff};
use super::wifi_common::{set_keep_name, Availability, ScanFound};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use devices::Family;
use parking_lot::Mutex;
use protocol::Miio;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

struct Dev {
    client: Miio,
    family: Family,
    status: Mutex<Map<String, Value>>,
    /// reading key → (entity id, default name)
    ents: Mutex<HashMap<&'static str, (String, String)>>,
    avail: Availability,
}

impl Dev {
    async fn poll(&self) -> Result<Map<String, Value>> {
        let mut res = vec![];
        for (m, p) in self.family.poll_requests() {
            res.push(self.client.call(m, p).await?);
        }
        self.family.parse(&res)
    }

    fn render(&self, hub: &Arc<Hub>) {
        let ents = self.ents.lock().clone();
        for r in devices::readings(self.family, &self.status.lock()) {
            if let Some((id, name)) = ents.get(r.key) {
                set_keep_name(hub, id, &r.state, r.attrs, name);
            }
        }
    }

    async fn refresh(&self, hub: &Arc<Hub>) -> Result<()> {
        match self.poll().await {
            Ok(st) => {
                *self.status.lock() = st;
                self.avail.ok();
                self.render(hub);
                Ok(())
            }
            Err(e) => {
                let ids: Vec<String> = self.ents.lock().values().map(|x| x.0.clone()).collect();
                self.avail.fail(hub, &ids, &e);
                Err(e)
            }
        }
    }
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("xiaomi_miio:{}", self.0.client.addr)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let d = &self.0;
        for id in &call.entity_ids {
            let Some(key) = d.ents.lock().iter().find(|(_, v)| &v.0 == id).map(|(k, _)| *k) else { continue };
            let st = d.status.lock().clone();
            let (calls, patch) = devices::command(d.family, key, &call.service, &call.data, &st)?;
            for (m, p) in calls {
                let r = d.client.call(&m, p).await?;
                // set_properties: per-item codes.
                if let Some(bad) = r.as_array().and_then(|a| a.iter().find(|x| x["code"].as_i64().is_some_and(|c| c != 0))) {
                    bail!("device rejected {m}: {bad}");
                }
            }
            let mut s = d.status.lock();
            for (k, v) in patch {
                s.insert(k.into(), v);
            }
        }
        d.render(&hub);
        let _ = d.refresh(&hub).await;
        Ok(Value::Null)
    }
}

/// `host` or `host:port` → socket address (default port 54321).
async fn resolve(host: &str) -> Result<SocketAddr> {
    if let Ok(a) = host.parse::<SocketAddr>() {
        return Ok(a);
    }
    let target = if host.contains(':') { host.to_owned() } else { format!("{host}:{}", protocol::PORT) };
    let found = tokio::net::lookup_host(&target).await?.find(SocketAddr::is_ipv4);
    found.ok_or_else(|| anyhow!("cannot resolve {host}"))
}

pub struct XiaomiMiio;

impl XiaomiMiio {
    /// Hello to each target, collect answers for `wait`.
    async fn scan_with(targets: &[SocketAddr], wait: Duration) -> Result<Vec<ScanFound>> {
        let sock =
            if targets.iter().all(|t| t.ip().is_loopback()) { tokio::net::UdpSocket::bind("127.0.0.1:0").await? } else { super::wifi_common::udp_socket(0)? };
        Ok(protocol::scan_with(&sock, targets, wait)
            .await
            .into_iter()
            .map(|(a, did, token)| {
                let host = if a.port() == protocol::PORT { a.ip().to_string() } else { a.to_string() };
                let mut f = ScanFound::new(format!("Xiaomi device {did}"), host).option("device_id", json!(did));
                if let Some(t) = token {
                    f = f.option("token", json!(t));
                }
                f
            })
            .collect())
    }
}

const META: Meta = Meta::new(
    "xiaomi_miio",
    "Xiaomi Miio",
    "Xiaomi Mi Home plugs, air purifiers, Roborock vacuums and humidifiers over the local miIO protocol (needs the device token)",
)
.scan();

#[async_trait]
impl Integration for XiaomiMiio {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        crate::discovery::Matchers { mdns: vec![mdns("_miio._udp").unique_id("{name}").title("{name}")], ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host", "token"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP (fixed IP recommended)", "examples": ["192.168.1.60"] },
                "token": { "type": "string", "title": "Device token (32 hex characters)", "format": "password" },
                "name": { "type": "string", "title": "Device name (default: from the model)" },
                "model": { "type": "string", "title": "Model override (default: read from the device)", "examples": ["zhimi.airpurifier.m1"] },
                "scan_interval": { "type": "number", "title": "Poll interval (seconds)", "default": 15, "minimum": 5 }
            }
        })
    }
    async fn scan(&self) -> Result<Vec<ScanFound>> {
        Self::scan_with(&super::wifi_common::broadcast_targets(protocol::PORT), Duration::from_secs(3)).await
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let token =
            protocol::parse_token(&ctx.opt_str("token").ok_or_else(|| anyhow!("token is required (32 hex characters; see the docs on how to extract it)"))?)?;
        let addr = resolve(&host).await?;
        let timeout = Duration::from_millis(ctx.opt_f64("timeout_ms").unwrap_or(2000.0).clamp(50.0, 10_000.0) as u64);
        let interval = ctx.opt_secs("scan_interval", 15.0, 0.05, 86_400.0);
        let client = Miio::new(addr, token, timeout);
        let override_model = ctx.opt_str("model");
        let info = match client.call("miIO.info", json!([])).await {
            Ok(i) => i,
            Err(e) if override_model.is_some() => {
                tracing::debug!("xiaomi_miio {host}: miIO.info failed ({e:#}); using the configured model");
                Value::Null
            }
            Err(e) => bail!("cannot talk to the Xiaomi device at {host}: {e:#}"),
        };
        let model = override_model
            .or_else(|| info["model"].as_str().map(str::to_owned))
            .ok_or_else(|| anyhow!("device did not report its model; set the model option"))?;
        let family = devices::detect(&model)?;
        let dev = Arc::new(Dev {
            client,
            family,
            status: Mutex::new(Map::new()),
            ents: Mutex::new(HashMap::new()),
            avail: Availability::new(format!("xiaomi_miio {host}")),
        });
        let st = dev.poll().await.map_err(|e| anyhow!("reading {model} status from {host}: {e:#}"))?;
        *dev.status.lock() = st;
        let did = dev.client.device_id().await;
        let mac = info["mac"].as_str().and_then(norm_mac);
        let uid = mac.clone().or_else(|| did.map(|d| format!("did{d}"))).unwrap_or_else(|| host.clone());
        let dev_name = ctx.opt_str("name").unwrap_or_else(|| format!("Xiaomi {}", family.label()));
        let fw = info["fw_ver"].as_str().map(|f| match info["hw_ver"].as_str() {
            Some(hw) if !hw.is_empty() => format!("{f} ({hw})"),
            _ => f.to_owned(),
        });
        let mut identifiers = vec![uid.clone()];
        identifiers.extend(did.map(|d| format!("miio:{d}")));
        let device = Device {
            id: format!("xiaomi_miio_{}", crate::core::slugify(&uid)),
            name: dev_name.clone(),
            manufacturer: Some("Xiaomi".into()),
            model: Some(model.clone()),
            sw_version: fw,
            identifiers,
            ..Default::default()
        };
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(dev.clone()));
        let readings = devices::readings(family, &dev.status.lock());
        for r in &readings {
            let name = if r.name.is_empty() { dev_name.clone() } else { format!("{dev_name} {}", r.name) };
            let id = ctx.add_entity(&format!("{uid}-{}", r.key), r.domain, &name, Some(device.clone()), None, (r.domain != "sensor").then(|| owner.clone()));
            dev.ents.lock().insert(r.key, (id, name));
        }
        dev.render(&ctx.hub);
        tracing::info!("xiaomi_miio {host}: {model} ({}), {} entities", family.label(), readings.len());
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let mut backoff = Backoff::default();
            let mut delay = interval;
            loop {
                tokio::time::sleep(delay).await;
                delay = match dev.refresh(&hub).await {
                    Ok(()) => {
                        backoff.reset();
                        interval
                    }
                    Err(_) => backoff.next_delay().max(interval),
                };
            }
        });
        Ok(())
    }
}
