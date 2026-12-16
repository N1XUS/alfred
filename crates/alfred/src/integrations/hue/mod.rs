//! Philips Hue bridge.
//!
//! - **API v1** (`http://<host>/api/<user>`, always used): lights polled every
//!   5 s (`GET /lights`), commands via `PUT /lights/<id>/state` (on, bri, ct, xy,
//!   transition, `alert` for flash, `effect: colorloop|none`). Group scenes
//!   (`GET /groups` + `GET /scenes`, read at setup) become `scene.*` entities
//!   activated via `PUT /groups/<gid>/action {"scene": <sid>}`.
//! - **API v2** (`https://<host>/clip/v2`, optional, self-signed cert, header
//!   `hue-application-key`): probed once at setup; when available it is
//!   refreshed every 30 s and adds the v2 effects (candle, fire, …), timed
//!   effects (sunrise/sunset), gradients and dynamics speed. v2 lights are
//!   matched to v1 lights through their `id_v1`. If v2 is not reachable
//!   everything keeps working on v1 alone.
//! - **v2 eventstream** (`GET https://<host>/eventstream/clip/v2`, SSE): one
//!   long-lived connection when v2 is available; light `gradient` updates are
//!   applied at once (other state still comes from the 5 s v1 poll).
//!
//! Light attributes follow Home Assistant: `supported_features` (TRANSITION,
//! FLASH, EFFECT), `effect_list`, `effect`, plus from v2
//! `gradient_points_capable`, `gradient` (current colours as `[[r,g,b],…]`),
//! `gradient_mode`, `gradient_modes` and `dynamics_speed`. Service
//! `hue.set_gradient` sets gradient colours and/or mode.

use super::light::color::{kelvin_to_mired, mired_to_kelvin, rgb_to_xy, xy_to_rgb};
use super::light::LightCmd;
use super::{Integration, Meta, SetupCtx};
use crate::core::features::light as lf;
use crate::core::registry::Device;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE, STATE_UNKNOWN};
use crate::flows::{schema_with_defaults, FlowCtx, FlowResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

mod entity;
mod events;
#[cfg(test)]
mod tests;
mod v1;
mod v2;

pub use entity::*;
pub use events::*;
use v1::*;
pub use v2::*;

const POLL: Duration = Duration::from_secs(5);
/// v2 data is refreshed every this many v1 polls (30 s).
const V2_EVERY: u32 = 6;
const TIMEOUT: Duration = Duration::from_secs(5);
const V2_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// An eventstream connection is re-opened after at most this long.
const EVENTSTREAM_MAX: Duration = Duration::from_secs(3600);

pub struct Hue;

const META: Meta =
    Meta::new("hue", "Philips Hue", "Philips Hue bridge (local API). Setup asks for the bridge address, then for a press of its round link button.");

/// Why pairing with the bridge failed.
#[derive(Debug)]
enum LinkError {
    /// Bridge answered `101 link button not pressed`.
    NotPressed,
    Other(String),
}

/// `POST /api {"devicetype"}`: the bridge hands out an API username while its
/// link button was pressed in the last 30 s.
async fn register_user(host: &str) -> std::result::Result<String, LinkError> {
    let client = super::http_client(reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)), Some(std::time::Duration::from_secs(10)));
    let r = client.post(format!("http://{host}/api")).json(&json!({ "devicetype": "alfred#hub" })).send().await.map_err(|e| LinkError::Other(e.to_string()))?;
    let v: Value = r.json().await.map_err(|e| LinkError::Other(format!("unexpected answer: {e}")))?;
    let first = v.as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    if let Some(u) = first["success"]["username"].as_str().filter(|u| !u.is_empty() && !u.contains('/')) {
        return Ok(u.to_owned());
    }
    match first["error"]["type"].as_i64() {
        Some(101) => Err(LinkError::NotPressed),
        Some(_) => Err(LinkError::Other(first["error"]["description"].as_str().unwrap_or("bridge refused pairing").to_owned())),
        None => Err(LinkError::Other("unexpected answer from the bridge".into())),
    }
}

/// Does the bridge at `host` (still) accept `user`? `Ok(false)` = it answers
/// but refuses the key ("unauthorized user": pair again with the link button).
async fn key_accepted(host: &str, user: &str) -> Result<bool> {
    let (status, body) = super::rest::request("GET", &format!("http://{host}/api/{user}/lights"), &[], None, true, Some(TIMEOUT))
        .await
        .map_err(|e| anyhow!("no Hue bridge answers at {host}: {e:#}"))?;
    if status != 200 {
        bail!("{host} answered HTTP {status}; is it a Hue bridge?");
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| anyhow!("{host} is not a Hue bridge (unexpected answer)"))?;
    let unauthorized = v.as_array().is_some_and(|a| a.iter().any(|i| i["error"]["type"].as_i64() == Some(1)));
    if !unauthorized && !v.is_object() {
        bail!("{host} is not a Hue bridge (unexpected answer)");
    }
    Ok(!unauthorized)
}

/// Entry flows end by updating the entry (same id, entities kept).
fn link_done(ctx: &FlowCtx, host: String, username: Option<String>) -> FlowResult {
    let title = match &ctx.entry {
        Some(e) => e.title.clone(),
        None => ctx.ctx_str("title").unwrap_or_else(|| format!("Philips Hue ({host})")),
    };
    let mut data = Map::new();
    data.insert("host".into(), json!(host));
    if let Some(u) = username {
        data.insert("username".into(), json!(u));
    }
    FlowResult::create(title, data)
}

fn link_form() -> FlowResult {
    FlowResult::form("link", json!({ "type": "object", "properties": {} })).last_step().with_msg(crate::i18n::Msg::new("flows.hue.link"))
}

#[async_trait]
impl Integration for Hue {
    fn meta(&self) -> &Meta {
        &META
    }
    /// Bridges answer zeroconf (`_hue._tcp`) and SSDP (`hue-bridgeid` header).
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        let ssdp = crate::discovery::SsdpMatcher {
            headers: [("hue-bridgeid".to_owned(), "*".to_owned())].into(),
            unique_id: Some("{header:hue-bridgeid}".into()),
            title: Some("Philips Hue Bridge".into()),
            ..Default::default()
        };
        crate::discovery::Matchers {
            mdns: vec![mdns("_hue._tcp").unique_id("{txt:bridgeid|name}").title("{name}").prefill("host", "{host}")],
            ssdp: vec![ssdp],
            ..Default::default()
        }
    }

    /// Address, then link button, then entry (no curl for the API username).
    fn config_flow(&self) -> bool {
        true
    }

    /// Reauth = press the link button again (the bridge forgot Alfred's key);
    /// reconfigure = a new bridge address (DHCP moved it, or a replacement bridge).
    fn entry_flows(&self) -> &'static [&'static str] {
        &["reauth", "reconfigure"]
    }

    /// Bridge identity and firmware (one request; the API key is masked by the hub).
    async fn diagnostics(&self, _hub: &Arc<Hub>, entry: &super::ConfigEntry) -> Result<Value> {
        let opt = |k: &str| entry.options.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let (host, user) = (opt("host"), opt("username"));
        if host.contains('/') || user.contains('/') {
            bail!("invalid host / username");
        }
        let (status, body) = super::rest::request("GET", &format!("http://{host}/api/{user}/config"), &[], None, true, Some(TIMEOUT)).await?;
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let pick = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
        Ok(json!({
            "http_status": status,
            "bridge": {
                "name": pick("name"), "modelid": pick("modelid"), "bridgeid": pick("bridgeid"), "swversion": pick("swversion"),
                "apiversion": pick("apiversion"), "datastoreversion": pick("datastoreversion"), "zigbeechannel": pick("zigbeechannel"),
                // Only answered with a valid key: the bridge still knows Alfred.
                "key_accepted": v.get("whitelist").is_some(),
            },
            "api_error": api_error(&v),
        }))
    }

    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        let host_schema = json!({
            "type": "object",
            "required": ["host"],
            "properties": { "host": { "type": "string", "title": "Bridge host / IP", "examples": ["192.168.1.30"] } }
        });
        match step_id {
            "reauth" => {
                let host = ctx.entry_str("host").ok_or_else(|| anyhow!("the entry has no bridge address"))?;
                ctx.context.insert("host".into(), json!(host));
                Ok(link_form().with_msg(crate::i18n::Msg::new("flows.hue.key_rejected").p("host", host.clone())))
            }
            "reconfigure" => {
                let Some(input) = input else {
                    let cur = ctx.entry.as_ref().map(|e| e.options.clone()).unwrap_or_default();
                    return Ok(FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &cur))
                        .last_step()
                        .with_msg(crate::i18n::Msg::new("flows.hue.reconfigure")));
                };
                let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                let form =
                    |msg: crate::i18n::Msg| FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &input)).last_step().with_error_msg("host", msg);
                if host.is_empty() || host.contains('/') || host.contains(' ') {
                    return Ok(form(crate::i18n::Msg::new("flows.hue.host_invalid")));
                }
                if ctx.configured("host", &host) {
                    return Ok(form(crate::i18n::Msg::new("flows.hue.host_in_use").p("host", host.clone())));
                }
                let user = ctx.entry_str("username").unwrap_or_default();
                match key_accepted(&host, &user).await {
                    Ok(true) => Ok(link_done(ctx, host, None)),
                    // A different (replacement) bridge: pair with it.
                    Ok(false) => {
                        ctx.context.insert("host".into(), json!(host));
                        Ok(link_form().with_msg(crate::i18n::Msg::new("flows.hue.unknown_app").p("host", host.clone())))
                    }
                    Err(e) => Ok(FlowResult::form("reconfigure", schema_with_defaults(&host_schema, &input)).last_step().with_error("host", format!("{e:#}"))),
                }
            }
            "user" => {
                let Some(input) = input else {
                    return Ok(FlowResult::form("user", schema_with_defaults(&host_schema, &ctx.discovery)).with_msg(crate::i18n::Msg::new("flows.hue.user")));
                };
                let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                if host.is_empty() || host.contains('/') || host.contains(' ') {
                    return Ok(FlowResult::form("user", schema_with_defaults(&host_schema, &input))
                        .with_error_msg("host", crate::i18n::Msg::new("flows.hue.host_invalid")));
                }
                if ctx.configured("host", &host) {
                    return Ok(FlowResult::abort("already_configured").with_msg(crate::i18n::Msg::new("flows.hue.already_configured").p("host", host.clone())));
                }
                ctx.context.insert("host".into(), json!(host));
                Ok(link_form())
            }
            "link" => {
                let host = ctx.ctx_str("host").ok_or_else(|| anyhow!("no bridge address yet"))?;
                if input.is_none() {
                    return Ok(link_form());
                }
                match register_user(&host).await {
                    Ok(username) => Ok(link_done(ctx, host, Some(username))),
                    Err(LinkError::NotPressed) => Ok(link_form().with_error_msg("base", crate::i18n::Msg::new("flows.hue.not_pressed"))),
                    Err(LinkError::Other(e)) => {
                        Ok(link_form().with_error_msg("base", crate::i18n::Msg::new("flows.hue.pair_failed").p("host", host.clone()).p("error", e)))
                    }
                }
            }
            other => bail!("unknown step '{other}'"),
        }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host", "username"],
            "properties": {
                "host": { "type": "string", "title": "Bridge host / IP", "examples": ["192.168.1.30"] },
                "username": { "type": "string", "title": "API username (key)", "format": "password", "description": "Filled in by setup (link button)." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let user = ctx.opt_str("username").ok_or_else(|| anyhow!("username is required (see description for the link procedure)"))?;
        if host.contains('/') || user.contains('/') {
            bail!("host and username must not contain '/'");
        }
        #[cfg(not(test))]
        let v2_base = format!("https://{host}/clip/v2");
        // Tests point v2 at a plain-http fake; never configurable in real builds.
        #[cfg(test)]
        let v2_base = ctx.opt_str("_test_v2_base").unwrap_or_else(|| format!("https://{host}/clip/v2"));
        let bridge = Arc::new(Bridge {
            base: format!("http://{host}/api/{user}"),
            v2_base,
            key: user.clone(),
            lights: Mutex::new(HashMap::new()),
            v2: Mutex::new(None),
            scenes: Mutex::new(HashMap::new()),
        });
        let lights = bridge.get_lights().await.map_err(|e| anyhow!("cannot reach Hue bridge at {host}: {e:#}"))?;
        match bridge.get_v2_lights(V2_PROBE_TIMEOUT).await {
            Ok(m) => *bridge.v2.lock() = Some(m),
            Err(e) => tracing::info!("hue: API v2 not available at {host} ({e:#}); using v1 only"),
        }
        let owner: Arc<dyn EntityOwner> = Arc::new(HueOwner(bridge.clone()));
        let hub = ctx.hub.clone();
        let mut by_lid: HashMap<String, String> = HashMap::new();
        for (lid, l) in &lights {
            let uid = l["uniqueid"].as_str().map(str::to_owned).unwrap_or_else(|| format!("{host}-{lid}"));
            let name = l["name"].as_str().unwrap_or("Hue light").to_owned();
            let s = |k: &str| l[k].as_str().map(str::to_owned);
            let device = Device {
                id: format!("hue_{}", crate::core::slugify(&uid)),
                name: name.clone(),
                manufacturer: s("manufacturername").or_else(|| Some("Signify".into())),
                model: s("productname").or_else(|| s("modelid")),
                sw_version: s("swversion"),
                identifiers: vec![uid.clone()],
                ..Default::default()
            };
            let id = ctx.add_entity(&uid, "light", &name, Some(device), None, Some(owner.clone()));
            let (st, a) = light_state(l, bridge.v2_light(lid).as_ref());
            hub.set_state(&id, &st, a, Context::new());
            bridge.lights.lock().insert(id.clone(), lid.clone());
            by_lid.insert(lid.clone(), id);
        }

        // Group scenes (rooms/zones); failures here don't fail the entry.
        let scenes = match (bridge.get_v1("groups").await, bridge.get_v1("scenes").await) {
            (Ok(g), Ok(s)) => parse_scenes(&g, &s),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!("hue: cannot read scenes from {host}: {e:#}");
                vec![]
            }
        };
        for sc in scenes {
            let name = format!("{} {}", sc.group_name, sc.name);
            let id = ctx.add_entity(&format!("scene_{}", sc.id), "scene", &name, None, None, Some(owner.clone()));
            let members: Vec<&String> = sc.lights.iter().filter_map(|l| by_lid.get(l)).collect();
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            a.insert("hue_group".into(), json!(sc.group_name));
            a.insert("hue_scene_id".into(), json!(sc.id));
            a.insert("hue_type".into(), json!(sc.group_type));
            a.insert("entity_id".into(), json!(members));
            // Keep a restored "last activated" timestamp.
            let st = hub.states.get(&id).map(|s| s.state).filter(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok()).unwrap_or_else(|| STATE_UNKNOWN.into());
            hub.set_state(&id, &st, a, Context::new());
            bridge.scenes.lock().insert(id, sc);
        }

        ctx.add_service_access(
            crate::core::Access::Control,
            "hue",
            "set_gradient",
            "Set gradient",
            "Set several colours along a Hue gradient light (lightstrip, Play gradient, Festavia); only lights with a gradient_points_capable attribute (needs Hue API v2)",
            json!({
                "entity_id": { "description": "Gradient-capable Hue light(s)", "example": "light.gradient_strip", "required": true },
                "colors": { "description": "2..gradient_points_capable colours as [r, g, b] (0-255), in strip order", "example": [[255, 0, 0], [0, 0, 255]] },
                "mode": { "description": "interpolated_palette (blend), interpolated_palette_mirrored (mirrored from the centre) or random_pixelated (see gradient_modes)", "example": "interpolated_palette" }
            }),
            crate::service_fn!(|hub, call| set_gradient(hub, call).await),
        );

        if bridge.v2.lock().is_some() {
            let (b, h) = (bridge.clone(), hub.clone());
            ctx.spawn(async move {
                let mut wait = Duration::from_secs(5);
                loop {
                    match b.eventstream(&h).await {
                        Ok(()) => wait = Duration::from_secs(5),
                        Err(e) => {
                            tracing::debug!("hue: eventstream: {e:#}");
                            wait = (wait * 2).min(Duration::from_secs(120));
                        }
                    }
                    tokio::time::sleep(wait).await;
                }
            });
        }

        ctx.spawn(async move {
            let mut failing = false;
            let mut n: u32 = 0;
            loop {
                tokio::time::sleep(POLL).await;
                n = n.wrapping_add(1);
                if n % V2_EVERY == 0 && bridge.v2.lock().is_some() {
                    match bridge.get_v2_lights(TIMEOUT).await {
                        Ok(m) => *bridge.v2.lock() = Some(m),
                        Err(e) => tracing::debug!("hue: v2 refresh: {e:#}"),
                    }
                }
                match bridge.get_lights().await {
                    Ok(lights) => {
                        failing = false;
                        let map = bridge.lights.lock().clone();
                        for (eid, lid) in map {
                            let (st, a) = match lights.get(&lid) {
                                Some(l) => light_state(l, bridge.v2_light(&lid).as_ref()),
                                None => (STATE_UNAVAILABLE.into(), hub.states.get(&eid).map(|s| s.attributes).unwrap_or_default()),
                            };
                            hub.set_state(&eid, &st, a, Context::new());
                        }
                    }
                    Err(e) => {
                        if !failing {
                            tracing::warn!("hue: {e:#}");
                            failing = true;
                            for eid in bridge.lights.lock().keys() {
                                if let Some(s) = hub.states.get(eid) {
                                    hub.set_state(eid, STATE_UNAVAILABLE, s.attributes, Context::new());
                                }
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }
}
