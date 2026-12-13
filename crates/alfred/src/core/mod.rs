pub mod bus;
pub mod backups;
pub mod climate_schedule;
pub mod dashboards;
pub mod features;
pub mod firmware;
pub mod hub;
pub mod notifications;
pub mod privacy;
pub mod recorder;
pub mod registry;
pub mod reset;
pub mod services;
pub mod statistics;
pub mod states;
pub mod storage;
pub mod types;

pub use hub::{CallResult, Command, CoreConfig, Hub, MapTiles};
pub use services::{EntityOwner, ServiceFn};
pub use types::*;

/// Build a `ServiceFn` from an async closure.
#[macro_export]
macro_rules! service_fn {
    (|$hub:ident, $call:ident| $body:expr) => {
        std::sync::Arc::new(move |$hub: std::sync::Arc<$crate::core::Hub>, $call: $crate::core::ServiceCall| {
            Box::pin(async move { $body }) as futures::future::BoxFuture<'static, anyhow::Result<serde_json::Value>>
        }) as $crate::core::ServiceFn
    };
}
