//! SDK for writing [Alfred](../../docs/plugins.md) process plugins in Rust.
//!
//! A plugin is a child process of the hub speaking JSON-RPC 2.0 over stdio,
//! one JSON object per line. This crate hides the protocol: register entities,
//! publish states, handle service calls, call hub services, subscribe to
//! events — everything is `async` and concurrent in both directions.
//!
//! ```no_run
//! use alfred_plugin::{EntityConfig, Plugin};
//! use serde_json::json;
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let plugin = Plugin::new();
//!
//!     // Service handlers are registered before `run` so they can be announced in `initialize`.
//!     plugin.on_service("switch", "turn_on", {
//!         let p = plugin.clone();
//!         move |call| {
//!             let p = p.clone();
//!             async move {
//!                 for id in &call.entity_ids {
//!                     p.set_state(id, "on", json!({})).await?;
//!                 }
//!                 Ok(json!({}))
//!             }
//!         }
//!     });
//!
//!     plugin
//!         .run(|p, config| async move {
//!             p.info(format!("started with {config}"));
//!             let sw = p
//!                 .register_entity(EntityConfig::new("switch", "demo", "Demo switch").state("off"))
//!                 .await?;
//!             sw.set("off", json!({ "icon": "toggle-switch" })).await?;
//!             p.call_service("notify.notify", json!({ "message": "hello from Rust" })).await?;
//!             Ok(())
//!         })
//!         .await
//! }
//! ```
//!
//! Scope: the hub lets a plugin write only entities it registered. Everything
//! else must be declared in `plugin.toml` (`call_services`, `fire_events`,
//! `subscribe_events`, `read_states`); undeclared requests fail with an error
//! naming the missing entry. The example above needs
//! `call_services = ["notify.notify"]`. See docs/plugins.md.
//!
//! stdout carries the protocol only — use `eprintln!` (captured into the
//! plugin log by the hub) or [`Plugin::info`] & friends for logging. Never
//! `println!`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io::BufRead;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, watch};

pub use serde_json;

/// Plugin protocol major this SDK speaks (manifest `api = "2"`).
pub const API_VERSION: u32 = 2;

/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC "invalid params".
pub const INVALID_PARAMS: i64 = -32602;
/// Generic server error used by the hub protocol.
pub const SERVER_ERROR: i64 = -32000;

/// Domains whose services are routed to the owning plugin automatically.
/// [`Plugin::on_service`] does not announce services in these domains.
pub const ENTITY_DOMAINS: &[&str] = &[
    "light",
    "switch",
    "fan",
    "cover",
    "climate",
    "lock",
    "media_player",
    "sensor",
    "binary_sensor",
    "button",
    "number",
    "select",
    "input_boolean",
    "scene",
    "script",
    "automation",
    "camera",
    "weather",
    "sun",
    "person",
    "device_tracker",
    "siren",
    "vacuum",
    "water_heater",
    "humidifier",
    "text",
];

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type ServiceFn = Arc<dyn Fn(ServiceCall) -> BoxFut<anyhow::Result<Value>> + Send + Sync>;
type EventFn = Arc<dyn Fn(Value) -> BoxFut<()> + Send + Sync>;
type ConfigFn = Arc<dyn Fn(Value) -> BoxFut<()> + Send + Sync>;
type HookFn = Arc<dyn Fn() -> BoxFut<()> + Send + Sync>;
type EntryFn = Arc<dyn Fn(Entry) -> BoxFut<anyhow::Result<()>> + Send + Sync>;
type FlowFn = Arc<dyn Fn(Flow) -> BoxFut<anyhow::Result<FlowResult>> + Send + Sync>;
/// Per-flow (source, discovery, context).
type FlowState = (String, Map<String, Value>, Arc<Mutex<Map<String, Value>>>, Option<Entry>);
type DiagFn = Arc<dyn Fn(Option<Entry>) -> BoxFut<anyhow::Result<Value>> + Send + Sync>;
type ResultHook = Box<dyn FnOnce(&Value) + Send>;

mod entity;
mod flow;
mod plugin;
mod rpc;
mod runtime;
mod service;
#[cfg(test)]
mod tests;

pub use entity::{Device, Entity, EntityConfig, StateUpdate, ENTITY_V2_FIELDS};
pub use flow::{auth_failed, Entry, Flow, FlowResult, MenuOption};
pub use plugin::{Level, Plugin};
pub use rpc::RpcError;
pub use service::{ServiceCall, ServiceDesc};
use flow::token_of;
use plugin::{Out, Pending};
use runtime::sub_id;
