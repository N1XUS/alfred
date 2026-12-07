//! Apple TV (HA `apple_tv`): discovery and device registration only.
//!
//! Controlling an Apple TV (tvOS 15+) needs HAP-style pairing (SRP-6a PIN
//! pair-setup, Ed25519 / X25519 pair-verify, ChaCha20-Poly1305 sessions) and
//! then either the Companion link protocol (OPACK messages over
//! `_companion-link._tcp`) for apps / keys / power, or MRP protobuf messages
//! tunnelled through an encrypted AirPlay 2 RTSP session for now-playing
//! metadata and playback control. None of that is implemented yet, so:
//!
//! - Discovery: `_airplay._tcp` / `_companion-link._tcp` records whose model
//!   TXT (`model` / `rpMd`) is a known Apple TV model (exact match; the
//!   matchers have no prefix match), and `_mediaremotetv._tcp` (legacy MRP,
//!   tvOS ≤ 14, only Apple TVs advertise it). All three use the device name
//!   as unique id so they merge into one discovery.
//! - Setup: validates the options (host, model must be an Apple TV) without
//!   any network traffic, registers the device and a `media_player` that is
//!   `unavailable` with an `unsupported_reason` attribute and no features.
//!   The entry loads (rather than failing) so the device, its entity id and
//!   identity (AirPlay device id / MAC) are stable for when control lands,
//!   and the reason is visible where users look (the entity), instead of an
//!   entry error that reads like a network fault and invites retries.
//!   Service calls fail with the same explanation. Nothing is ever sent.
//! - Groundwork (unit tested, not used): [`opack`] codec, [`companion`]
//!   framing and the pair-setup M1 message.

pub mod companion;
pub mod opack;
#[cfg(test)]
mod tests;

use super::tvcommon;
use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub const DOMAIN: &str = "apple_tv";

/// `model` TXT values of Apple TVs (AirPlay `model`, Companion `rpMd`).
pub const MODELS: &[(&str, &str)] = &[
    ("AppleTV2,1", "Apple TV (2nd generation)"),
    ("AppleTV3,1", "Apple TV (3rd generation)"),
    ("AppleTV3,2", "Apple TV (3rd generation)"),
    ("AppleTV5,3", "Apple TV HD"),
    ("AppleTV6,2", "Apple TV 4K"),
    ("AppleTV11,1", "Apple TV 4K (2nd generation)"),
    ("AppleTV14,1", "Apple TV 4K (3rd generation)"),
];

pub const UNSUPPORTED_REASON: &str = "Apple TV control is not supported yet: it requires pairing with a PIN (HAP pair-setup / pair-verify) and the encrypted Companion / AirPlay (MRP) protocols, which Alfred does not implement yet. The device is registered so it keeps its identity once control is added.";

pub struct AppleTv;

pub fn model_name(model: &str) -> Option<&'static str> {
    MODELS.iter().find(|(m, _)| m.eq_ignore_ascii_case(model.trim())).map(|(_, n)| *n)
}

struct Owner(String);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("{DOMAIN}:{}", self.0)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        bail!("{}.{}: {UNSUPPORTED_REASON}", call.domain, call.service)
    }
}

#[async_trait]
impl Integration for AppleTv {
    fn domain(&self) -> &'static str {
        DOMAIN
    }
    fn name(&self) -> &'static str {
        "Apple TV"
    }
    fn description(&self) -> &'static str {
        "Apple TV discovery and device registration. Control (pairing, playback, remote) is not supported yet."
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::MdnsMatcher;
        let pre = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let mut mdns = vec![];
        for (model, _) in MODELS {
            mdns.push(MdnsMatcher {
                service_type: "_airplay._tcp".into(),
                txt: [("model".to_owned(), (*model).to_owned())].into_iter().collect(),
                unique_id: Some("{name}".into()),
                title: Some("{name}".into()),
                prefill: pre(&[("host", "{host}"), ("name", "{name}"), ("model", "{txt:model}"), ("device_id", "{txt:deviceid}")]),
                ..Default::default()
            });
            mdns.push(MdnsMatcher {
                service_type: "_companion-link._tcp".into(),
                txt: [("rpmd".to_owned(), (*model).to_owned())].into_iter().collect(),
                unique_id: Some("{name}".into()),
                title: Some("{name}".into()),
                prefill: pre(&[("host", "{host}"), ("name", "{name}"), ("model", "{txt:rpmd}")]),
                ..Default::default()
            });
        }
        mdns.push(MdnsMatcher {
            service_type: "_mediaremotetv._tcp".into(),
            unique_id: Some("{name}".into()),
            title: Some("{txt:name|name}".into()),
            prefill: pre(&[("host", "{host}"), ("name", "{txt:name|name}"), ("device_id", "{txt:macaddress}")]),
            ..Default::default()
        });
        crate::discovery::Matchers { mdns, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.70"] },
                "name": { "type": "string", "title": "Name (default: entry title)" },
                "model": { "type": "string", "title": "Model identifier", "description": "From discovery, e.g. AppleTV11,1", "examples": ["AppleTV11,1"] },
                "device_id": { "type": "string", "title": "AirPlay device id / MAC", "description": "From discovery." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = tvcommon::clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?)?;
        let model = ctx.opt_str("model");
        let model_label = match model.as_deref() {
            None => None,
            Some(m) => match model_name(m) {
                Some(n) => Some(n.to_owned()),
                None if m.to_ascii_lowercase().starts_with("appletv") => Some(format!("Apple TV ({m})")),
                None => bail!("'{m}' is not an Apple TV (HomePods, Macs and iOS devices are not handled by this integration)"),
            },
        };
        let device_id = match ctx.opt_str("device_id") {
            Some(d) => Some(tvcommon::norm_mac(&d).ok_or_else(|| anyhow!("invalid device_id '{d}' (expected a MAC-style AirPlay device id)"))?),
            None => None,
        };
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let ident = device_id.clone().unwrap_or_else(|| host.clone());
        let mut device = super::webostv::device_for(DOMAIN, &name, "Apple", model_label.clone().or_else(|| Some("Apple TV".into())), &ident);
        if let Some(m) = &device_id {
            device.identifiers.push(format!("mac:{m}"));
        }
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(ctx.entry.entry_id.clone()));
        let id = ctx.add_entity("media_player", "media_player", &name, Some(device), None, Some(owner));
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(name));
        a.insert("supported_features".into(), json!(0));
        a.insert("unsupported_reason".into(), json!(UNSUPPORTED_REASON));
        a.insert("host".into(), json!(host));
        a.insert("platform".into(), json!(DOMAIN));
        if let Some(m) = model {
            a.insert("model".into(), json!(m));
        }
        if let Some(l) = model_label {
            a.insert("model_name".into(), json!(l));
        }
        ctx.hub.set_state(&id, STATE_UNAVAILABLE, a, Context::new());
        Ok(())
    }
}
