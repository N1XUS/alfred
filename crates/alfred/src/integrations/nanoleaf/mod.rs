//! Nanoleaf panels (Light Panels / Canvas / Shapes / Elements / Lines …) over
//! the local OpenAPI on port 16021. Pairing: with no `token`, setup asks the
//! user to hold the controller's power button and polls `POST /api/v1/new`
//! until the panels hand out an auth token, which is stored in the entry.
//! Live state and touch gestures come from the `/events` SSE stream (touch
//! gestures are fired as `nanoleaf_event`); the full state is re-read every
//! `scan_interval` seconds (default 60) as a safety net.
//!
//! Unique id: the mDNS TXT `id` when the entry came from discovery (option
//! `device_id`), else the serial number (the API exposes no MAC).

mod protocol;
#[cfg(test)]
mod tests;

use super::tvcommon::{self, Backoff};
use super::wifi_common::{light_attrs, set_keep_name, Availability, LightCmd};
use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Context, EntityOwner, Event, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use protocol::{parse_info, state_body, Info, NlState, Sse};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DOMAIN: &str = "nanoleaf";
const PORT: u16 = 16021;

static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    crate::integrations::http_client(
        reqwest::Client::builder().timeout(Duration::from_secs(5)).connect_timeout(Duration::from_secs(4)),
        Some(Duration::from_secs(5)),
    )
});
/// Long-lived event stream: no total timeout; TCP keepalive notices dead peers.
static SSE_CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    crate::integrations::http_client(reqwest::Client::builder().connect_timeout(Duration::from_secs(4)).tcp_keepalive(Duration::from_secs(30)), None)
});

/// reqwest errors without the URL (it carries the token).
fn http_err(e: reqwest::Error) -> anyhow::Error {
    if e.is_connect() {
        anyhow!("connection failed")
    } else if e.is_timeout() {
        anyhow!("timed out")
    } else {
        anyhow!("{}", e.without_url())
    }
}

fn check(status: reqwest::StatusCode) -> Result<()> {
    match status.as_u16() {
        200..=299 => Ok(()),
        401 | 403 => bail!("the Nanoleaf rejected the auth token (HTTP {}): clear the token option and pair again", status.as_u16()),
        s => bail!("HTTP {s}"),
    }
}

struct Dev {
    hub: Arc<Hub>,
    /// `http://host:port/api/v1/<token>` (never logged).
    base: String,
    host: String,
    name: String,
    device_id: String,
    entity_id: String,
    st: Mutex<NlState>,
    avail: Availability,
}

impl Dev {
    async fn fetch(&self) -> Result<Info> {
        let r = CLIENT.get(format!("{}/", self.base)).send().await.map_err(http_err)?;
        check(r.status())?;
        Ok(parse_info(&r.json::<Value>().await.map_err(http_err)?))
    }

    async fn refresh(&self) -> Result<()> {
        let info = self.fetch().await?;
        *self.st.lock() = info.state;
        self.publish();
        Ok(())
    }

    fn publish(&self) {
        let st = self.st.lock().clone();
        set_keep_name(&self.hub, &self.entity_id, if st.on { "on" } else { "off" }, light_attrs(&st.caps(), &st.light_state()), &self.name);
    }

    async fn put(&self, path: &str, body: &Value) -> Result<()> {
        let r = CLIENT.put(format!("{}/{path}", self.base)).json(body).send().await.map_err(http_err)?;
        check(r.status()).map_err(|e| anyhow!("nanoleaf {}: PUT /{path}: {e}", self.host))
    }

    /// One SSE message: update state or fire touch events. True = refetch.
    fn on_event(&self, id: u32, data: &Value) -> bool {
        if id == 4 {
            for (panel, gesture) in protocol::touch_events(data) {
                let d = json!({"device_id": self.device_id, "entity_id": self.entity_id, "name": self.name, "gesture": gesture, "type": gesture, "panel_id": panel});
                self.hub.bus.fire(Event::new("nanoleaf_event", d, Context::new()));
            }
            return false;
        }
        let refetch = self.st.lock().apply_event(id, data);
        self.publish();
        refetch
    }

    async fn run(self: Arc<Self>, interval: Duration) {
        let mut backoff = Backoff::default();
        loop {
            match self.refresh().await {
                Ok(()) => self.avail.ok(),
                Err(e) => {
                    self.avail.fail(&self.hub, [&self.entity_id], &e);
                    tokio::time::sleep(backoff.next_delay()).await;
                    continue;
                }
            }
            let url = format!("{}/events?id={}", self.base, protocol::EVENT_IDS);
            match SSE_CLIENT.get(url).header("Accept", "text/event-stream").send().await.map_err(http_err).and_then(|r| check(r.status()).map(|_| r)) {
                Err(e) => tracing::debug!("nanoleaf {}: event stream: {e:#}", self.host),
                Ok(mut resp) => {
                    backoff.reset();
                    let mut sse = Sse::default();
                    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
                    loop {
                        tokio::select! {
                            c = resp.chunk() => match c {
                                Ok(Some(b)) => {
                                    let mut refetch = false;
                                    for (id, data) in sse.feed(&b) {
                                        refetch |= self.on_event(id, &data);
                                    }
                                    if refetch {
                                        let _ = self.refresh().await;
                                    }
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    tracing::debug!("nanoleaf {}: event stream: {:#}", self.host, http_err(e));
                                    break;
                                }
                            },
                            _ = tick.tick() => match self.refresh().await {
                                Ok(()) => self.avail.ok(),
                                Err(e) => {
                                    self.avail.fail(&self.hub, [&self.entity_id], &e);
                                    break;
                                }
                            },
                        }
                    }
                }
            }
            tokio::time::sleep(backoff.next_delay()).await;
        }
    }
}

struct Owner(Arc<Dev>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("nanoleaf {}", self.0.host)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let d = &self.0;
        let st = d.st.lock().clone();
        let cmd = LightCmd::parse(&call.service, &call.data, st.light_state().brightness)?;
        if let Some(e) = &cmd.effect {
            if !st.effects.iter().any(|x| x == e) {
                bail!("unknown Nanoleaf effect '{e}'");
            }
            d.put("effects", &json!({"select": e})).await?;
        }
        let effect_only = cmd.on && cmd.effect.is_some() && cmd.brightness.is_none() && cmd.hs.is_none() && cmd.kelvin.is_none();
        if !effect_only {
            d.put("state", &state_body(&cmd, (st.ct_min, st.ct_max))).await?;
        }
        d.st.lock().apply_cmd(&cmd);
        d.publish();
        Ok(Value::Null)
    }
}

/// `POST /api/v1/new` until the controller is in pairing mode (403 before).
async fn pair(hub: &Arc<Hub>, root: &str, host: &str, timeout: Duration, every: Duration) -> Result<String> {
    let url = format!("{root}/new");
    let deadline = Instant::now() + timeout;
    let mut first = true;
    loop {
        match CLIENT.post(&url).send().await {
            Ok(r) if r.status().is_success() => {
                let v: Value = r.json().await.map_err(http_err)?;
                if let Some(t) = v["auth_token"].as_str().filter(|t| !t.is_empty()) {
                    return Ok(t.to_owned());
                }
                bail!("Nanoleaf at {host} answered pairing without an auth token");
            }
            Ok(r) if first => {
                tracing::info!("nanoleaf {host}: pairing: hold the power button for 5-7 s (HTTP {})", r.status().as_u16());
                hub.notify_msg(
                    crate::i18n::Msg::new("integrations.nanoleaf.pairing.title"),
                    crate::i18n::Msg::new("integrations.nanoleaf.pairing.message").p("host", host).p("seconds", timeout.as_secs()),
                );
            }
            Ok(_) => {}
            Err(e) if first => bail!("cannot reach Nanoleaf at {host}: {:#}", http_err(e)),
            Err(_) => {}
        }
        first = false;
        if Instant::now() + every > deadline {
            bail!("Nanoleaf at {host} did not enter pairing mode within {} s: hold the controller's power button for 5-7 s until the LEDs flash, then press Add within 30 s", timeout.as_secs());
        }
        tokio::time::sleep(every).await;
    }
}

pub struct Nanoleaf;

const META: Meta = Meta::new(DOMAIN, "Nanoleaf", "Nanoleaf panels and lines over the local API, with live updates and touch gestures. Without a token: hold the controller's power button 5-7 s until the LEDs flash, then press Add within 30 s.");

#[async_trait]
impl Integration for Nanoleaf {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        let m = |t: &str| mdns(t).unique_id("{txt:id|name}").title("{name}").prefill("host", "{host}").prefill("device_id", "{txt:id}");
        crate::discovery::Matchers { mdns: vec![m("_nanoleafapi._tcp"), m("_nanoleafms._tcp")], ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.70"], "description": "Port 16021 unless given as host:port." },
                "name": { "type": "string", "title": "Name (default: from the device)" },
                "token": { "type": "string", "title": "Auth token", "format": "password", "description": "Filled in by pairing: leave empty, hold the power button 5-7 s until the LEDs flash, then press Add. Clear it to pair again." },
                "scan_interval": { "type": "number", "title": "Full refresh interval (s)", "default": 60, "minimum": 5 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let hostport = if host.contains(':') { host.clone() } else { format!("{host}:{PORT}") };
        let root = format!("http://{hostport}/api/v1");
        let interval = ctx.opt_secs("scan_interval", 60.0, 0.05, 86_400.0);
        let token = match ctx.opt_str("token") {
            Some(t) => t,
            None => {
                let (timeout, every) = (ctx.opt_f64("_pair_timeout").unwrap_or(30.0), ctx.opt_f64("_pair_interval").unwrap_or(2.0));
                let t = pair(&ctx.hub, &root, &host, super::secs_clamped(timeout, 0.0, 600.0), super::secs_clamped(every, 0.01, 60.0)).await?;
                let mut o = Map::new();
                o.insert("token".into(), json!(t));
                tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o)?;
                tracing::info!("nanoleaf {host}: paired");
                t
            }
        };
        if token.contains('/') || token.contains('?') {
            bail!("invalid Nanoleaf token");
        }
        let mut dev = Dev {
            hub: ctx.hub.clone(),
            base: format!("{root}/{token}"),
            host: host.clone(),
            name: String::new(),
            device_id: String::new(),
            entity_id: String::new(),
            st: Mutex::new(NlState::default()),
            avail: Availability::new(format!("nanoleaf {host}")),
        };
        let info = dev.fetch().await.map_err(|e| anyhow!("cannot read Nanoleaf at {host}: {e:#}"))?;
        let uid = ctx.opt_str("device_id").or_else(|| Some(info.serial.clone()).filter(|s| !s.is_empty())).unwrap_or_else(|| host.clone());
        dev.name = ctx.opt_str("name").or_else(|| Some(info.name.clone()).filter(|s| !s.is_empty())).unwrap_or_else(|| ctx.entry.title.clone());
        let mut identifiers = vec![uid.clone()];
        if !info.serial.is_empty() && info.serial != uid {
            identifiers.push(info.serial.clone());
        }
        let device = Device {
            id: format!("nanoleaf_{}", crate::core::slugify(&uid)),
            name: dev.name.clone(),
            manufacturer: Some(Some(info.manufacturer.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Nanoleaf".into())),
            model: Some(protocol::model_name(&info.model)).filter(|s| !s.is_empty()),
            sw_version: Some(info.firmware.clone()).filter(|s| !s.is_empty()),
            identifiers,
            ..Default::default()
        };
        dev.device_id = device.id.clone();
        dev.entity_id = ctx.add_entity(&uid, "light", &dev.name, Some(device), None, None);
        *dev.st.lock() = info.state;
        let dev = Arc::new(dev);
        ctx.hub.services.set_owner(&dev.entity_id, Arc::new(Owner(dev.clone())));
        dev.publish();
        tracing::info!("nanoleaf {host}: {} ({})", dev.name, info.model);
        ctx.spawn(dev.run(interval));
        Ok(())
    }
}
