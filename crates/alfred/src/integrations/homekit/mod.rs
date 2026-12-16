//! HomeKit Bridge (like HA's `homekit`): exposes hub entities to Apple Home /
//! Siri over HAP (HomeKit Accessory Protocol) on the LAN.
//!
//! - Pure-Rust HAP server on RustCrypto: SRP-6a 3072/SHA-512 pair-setup,
//!   Ed25519 + X25519 pair-verify, HKDF-SHA512, ChaCha20-Poly1305 framing,
//!   TLV8, HTTP/1.1 (`/accessories`, `/characteristics`, events, `/pairings`).
//! - `_hap._tcp` mDNS advertisement (`c#` bumps on structure changes, `sf`
//!   clears once paired).
//! - Modes: `bridge` (≤150 accessories, include/exclude by domain / entity /
//!   area) and `accessory` (one entity, required for TVs to show correctly).
//! - Pairing data (our Ed25519 key, controller keys, setup code) lives in
//!   storage under `homekit/<entry_id>`, never in the entry options and never
//!   logged; the API shows the code/QR to admins only.

pub mod advertise;
pub mod bridge;
pub mod crypto;
pub mod mapping;
pub mod model;
pub mod pairing;
pub mod server;
pub mod srp;
#[cfg(test)]
mod tests;
pub mod tlv;

use super::{Integration, Meta, SetupCtx};
use crate::core::Hub;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use bridge::Bridge;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub const DOMAIN: &str = "homekit";
pub const DEFAULT_PORT: u16 = 21064;

/// Domains offered in the include/exclude pickers.
pub const DOMAINS: &[&str] = &[
    "alarm_control_panel",
    "binary_sensor",
    "button",
    "climate",
    "cover",
    "fan",
    "input_boolean",
    "input_button",
    "light",
    "lock",
    "media_player",
    "remote",
    "scene",
    "script",
    "sensor",
    "switch",
    "valve",
];

static BRIDGES: once_cell::sync::Lazy<Mutex<HashMap<String, Arc<Bridge>>>> = once_cell::sync::Lazy::new(Default::default);

static AUTH: once_cell::sync::OnceCell<Arc<crate::auth::Auth>> = once_cell::sync::OnceCell::new();

/// Users + access log for controller writes (`act_as`, audit); set when the API starts.
pub fn attach_auth(auth: Arc<crate::auth::Auth>) {
    let _ = AUTH.set(auth);
}

fn auth() -> Option<&'static Arc<crate::auth::Auth>> {
    AUTH.get()
}

/// Running bridge of an entry.
pub fn bridge_for(entry_id: &str) -> Option<Arc<Bridge>> {
    BRIDGES.lock().get(entry_id).cloned()
}

pub struct HomeKit;

const META: Meta =
    Meta::new(DOMAIN, "HomeKit Bridge", "Expose lights, switches, sensors, climate, covers, locks, fans, alarms and TVs to Apple Home and Siri.");

#[async_trait]
impl Integration for HomeKit {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        let domains = json!({ "type": "string", "enum": DOMAINS });
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "title": "HomeKit name", "default": "Alfred Bridge", "description": "Name shown in the Home app." },
                "port": { "type": "integer", "title": "Port", "default": DEFAULT_PORT, "minimum": 1024, "maximum": 65535, "description": "TCP port of the HAP server (each bridge needs its own)." },
                "mode": { "type": "string", "title": "Mode", "enum": ["bridge", "accessory"], "default": "bridge", "description": "Bridge: many entities. Accessory: one entity (TVs need this)." },
                "entity_id": { "type": "string", "format": "entity", "title": "Entity", "x-visible": { "mode": ["accessory"] }, "description": "The entity exposed in accessory mode." },
                "include_domains": { "type": "array", "items": domains, "title": "Include domains", "x-visible": { "mode": ["bridge"] }, "description": "Empty = every supported domain." },
                "exclude_domains": { "type": "array", "items": domains, "title": "Exclude domains", "x-visible": { "mode": ["bridge"] } },
                "include_entities": { "type": "array", "format": "entities", "title": "Include entities", "x-visible": { "mode": ["bridge"] }, "description": "Locks, alarms, garage doors, gates, valves, scripts and scenes are only exposed when listed here." },
                "exclude_entities": { "type": "array", "format": "entities", "title": "Exclude entities", "x-visible": { "mode": ["bridge"] } },
                "include_areas": { "type": "array", "format": "areas", "items": { "type": "string" }, "title": "Include areas", "x-visible": { "mode": ["bridge"] } },
                "exclude_areas": { "type": "array", "format": "areas", "items": { "type": "string" }, "title": "Exclude areas", "x-visible": { "mode": ["bridge"] } },
                "act_as": { "type": "string", "format": "user", "title": "HomeKit acts as", "description": "Alfred user whose permissions apply to actions from Apple Home; they are logged as this user. Required for locks, alarms, garage doors, valves, scripts and scenes." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let port = ctx.opt_f64("port").map(|p| p as u16).unwrap_or(DEFAULT_PORT);
        let accessory = ctx.opt_str("mode").as_deref() == Some("accessory");
        let entity = if accessory { Some(ctx.opt_str("entity_id").ok_or_else(|| anyhow!("accessory mode needs an entity"))?) } else { None };
        let filter = mapping::Filter::from_options(&ctx.entry.options);
        let listener = bind(port).await?;
        let act_as = ctx.opt_str("act_as");
        let bridge = Bridge::new(ctx.hub.clone(), &ctx.entry.entry_id, &name, port, entity, filter, act_as);
        bridge.rebuild();
        bridge.notice_withheld();
        BRIDGES.lock().insert(ctx.entry.entry_id.clone(), bridge.clone());
        ctx.spawn(run(bridge, listener));
        Ok(())
    }
}

/// Bind the HAP port, retrying briefly while a reloading entry releases it.
async fn bind(port: u16) -> Result<tokio::net::TcpListener> {
    let mut last = None;
    for _ in 0..20 {
        let sock = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
        sock.set_reuse_address(true)?;
        sock.set_nonblocking(true)?;
        let addr: std::net::SocketAddr = ([0, 0, 0, 0], port).into();
        match sock.bind(&addr.into()).and_then(|_| sock.listen(64)) {
            Ok(()) => return Ok(tokio::net::TcpListener::from_std(sock.into())?),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    bail!("port {port} is in use: {}", last.map(|e| e.to_string()).unwrap_or_default())
}

/// Removes the bridge from the registry + mDNS when the entry's task ends.
struct Guard(Arc<Bridge>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.stop_advertising();
        let mut all = BRIDGES.lock();
        if all.get(&self.0.entry_id).is_some_and(|b| Arc::ptr_eq(b, &self.0)) {
            all.remove(&self.0.entry_id);
        }
    }
}

async fn run(bridge: Arc<Bridge>, listener: tokio::net::TcpListener) {
    let _guard = Guard(bridge.clone());
    bridge.advertise();
    {
        let p = bridge.persist.lock();
        let what = if bridge.entity.is_some() { "accessory" } else { "bridge" };
        tracing::info!(
            "homekit: {what} “{}” on port {} ({} accessories, paired: {})",
            bridge.name,
            bridge.port,
            bridge.db.read().accessories.len(),
            p.is_paired()
        );
        if !p.is_paired() {
            // Never the code itself: notifications are readable by every user.
            bridge.hub.notify_msg(
                crate::i18n::Msg::new("integrations.homekit.setup_code.title"),
                crate::i18n::Msg::new("integrations.homekit.setup_code.message").p("name", bridge.name.clone()),
            );
        }
    }
    let server = tokio::spawn(server::serve(bridge.clone(), listener));
    let _abort = AbortOnDrop(server);
    watch_states(bridge).await;
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Follow state changes: refresh values / emit events, rebuild (debounced)
/// when exposed entities appear, disappear or change structure.
async fn watch_states(bridge: Arc<Bridge>) {
    let mut rx = bridge.hub.bus.subscribe();
    let mut rebuild_at: Option<tokio::time::Instant> = None;
    loop {
        let sleep = async {
            match rebuild_at {
                Some(t) => tokio::time::sleep_until(t).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            ev = crate::core::bus::recv(&mut rx) => {
                let Some(ev) = ev else { break };
                let Some(ch) = ev.state_change() else { continue };
                let db = bridge.db.read().clone();
                let known = db.by_entity.contains_key(&ch.entity_id);
                let structural = match (&ch.new_state, known) {
                    (None, true) => true,
                    (Some(s), true) => bridge.on_state(s),
                    (Some(s), false) => {
                        !db.needs_accessory_mode.contains(&ch.entity_id) && !db.truncated.contains(&ch.entity_id) && !s.is_unavailable() && bridge.wants(s)
                    }
                    (None, false) => false,
                };
                if structural {
                    tracing::debug!("homekit {}: {} changed the accessory structure", bridge.name, ch.entity_id);
                }
                if structural && rebuild_at.is_none() {
                    rebuild_at = Some(tokio::time::Instant::now() + Duration::from_secs(3));
                }
            }
            _ = sleep => {
                rebuild_at = None;
                if bridge.rebuild() {
                    tracing::info!("homekit {}: accessories changed (c# {})", bridge.name, bridge.persist.lock().config_num);
                    bridge.advertise();
                }
            }
        }
    }
}

/// Status for the UI. Secrets (setup code / QR payload, controller ids) only for admins.
pub fn status(entry_id: &str, admin: bool) -> Option<Value> {
    let b = bridge_for(entry_id)?;
    let db = b.db.read().clone();
    let p = b.persist.lock().clone();
    let accessories: Vec<Value> = db
        .accessories
        .iter()
        .filter_map(|a| {
            let e = a.entity_id.as_ref()?;
            let name = b.hub.states.get(e).map(|s| s.name()).unwrap_or_else(|| e.clone());
            let sensitive = b.hub.states.get(e).is_some_and(|s| mapping::sensitive(&s));
            Some(json!({ "aid": a.aid, "entity_id": e, "name": name, "kind": a.kind, "sensitive": sensitive }))
        })
        .collect();
    let mut v = json!({
        "entry_id": entry_id,
        "name": b.name,
        "port": b.port,
        "mode": if b.entity.is_some() { "accessory" } else { "bridge" },
        "entity_id": b.entity,
        "paired": p.is_paired(),
        "pairing_id": p.pairing_id,
        "config_num": p.config_num,
        "category": b.category(),
        "connections": b.sessions.lock().len(),
        "accessories": accessories,
        "needs_accessory_mode": db.needs_accessory_mode.iter().filter(|e| !has_accessory_entry(e)).collect::<Vec<_>>(),
        "truncated": db.truncated.len(),
    });
    if admin {
        v["setup_code"] = json!(p.setup_code);
        v["setup_uri"] = json!(p.setup_uri(b.category()));
        v["controllers"] = json!(p.pairings.iter().map(|(id, c)| json!({ "id": id, "admin": c.admin })).collect::<Vec<_>>());
        v["withheld"] = json!(db.withheld);
        v["act_as"] = match &b.act_as {
            Some(id) => {
                let user = b.auth().and_then(|a| a.user(id)).filter(|u| !u.expired());
                json!({ "id": id, "name": user.as_ref().map(|u| u.display_name()), "found": user.is_some() })
            }
            None => Value::Null,
        };
    }
    Some(v)
}

/// An accessory-mode bridge already exposes this entity.
fn has_accessory_entry(entity_id: &str) -> bool {
    BRIDGES.lock().values().any(|b| b.entity.as_deref() == Some(entity_id))
}

/// Reset pairing of a running bridge (new identity + setup code).
pub fn reset(entry_id: &str) -> Result<()> {
    let b = bridge_for(entry_id).ok_or_else(|| anyhow!("homekit bridge not found (is the entry loaded?)"))?;
    b.reset_pairing();
    tracing::info!("homekit {}: pairing reset", b.name);
    b.hub.notify_msg(
        crate::i18n::Msg::new("integrations.homekit.setup_code.title"),
        crate::i18n::Msg::new("integrations.homekit.reset.message").p("name", b.name.clone()),
    );
    Ok(())
}

/// Options for a new accessory-mode entry (TVs): first free port after the
/// ones already used by homekit entries.
pub fn accessory_entry_options(hub: &Hub, used_ports: &[u16], entity_id: &str) -> Result<(String, serde_json::Map<String, Value>)> {
    let s = hub.states.get(entity_id).ok_or_else(|| anyhow!("entity {entity_id} not found"))?;
    if mapping::kind(&s, Some(hub)).is_none() {
        bail!("{entity_id} cannot be exposed to HomeKit");
    }
    let mut port = DEFAULT_PORT + 1;
    while used_ports.contains(&port) {
        port += 1;
    }
    let name = s.name();
    let opts = json!({ "name": name, "port": port, "mode": "accessory", "entity_id": entity_id });
    Ok((name, opts.as_object().cloned().unwrap_or_default()))
}
