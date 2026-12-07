//! Wi-Fi sensing: room presence from Wi-Fi CSI on ESP32 nodes (ESPHome
//! `espectre` component or MQTT/JSON firmware), fused with the hub's other
//! occupancy evidence into `binary_sensor.<area>_occupancy`; device
//! auto-placement proposals from RSSI fingerprints; AI/MCP tools
//! (`wifi_sensing.*`). See docs/wifi-sensing.md.

pub mod demo;
pub mod engine;
pub mod evidence;
pub mod placement;
pub mod runtime;
pub mod services;
#[cfg(test)]
mod tests;

use crate::integrations::{Integration, SetupCtx};
use anyhow::Result;
use async_trait::async_trait;
use runtime::Runtime;
use std::sync::{Arc, OnceLock, Weak};

pub const DOMAIN: &str = "wifi_sensing";

pub struct WifiSensing;

#[async_trait]
impl Integration for WifiSensing {
    fn domain(&self) -> &'static str {
        DOMAIN
    }
    fn name(&self) -> &'static str {
        "Wi-Fi sensing"
    }
    fn description(&self) -> &'static str {
        "Room presence from Wi-Fi motion sensing (ESP32 CSI nodes) and device placement from signal strength"
    }
    fn single_instance(&self) -> bool {
        true
    }
    fn auto_setup(&self) -> bool {
        true
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let rt = Runtime::new(ctx.hub.clone());
        set_runtime(&rt);
        services::register(ctx, &rt);
        let r = rt.clone();
        ctx.spawn(async move { run(r).await });
        Ok(())
    }
}

/// Event loop: node entity changes, MQTT nodes, a 2 s evaluation tick.
async fn run(rt: Arc<Runtime>) {
    let hub = rt.hub.clone();
    let mut rx = hub.bus.subscribe();
    let mut shutdown = hub.shutdown_signal();
    let mut csi = crate::integrations::mqtt::listen(runtime::MQTT_CSI);
    let mut rssi = crate::integrations::mqtt::listen(runtime::MQTT_RSSI);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => rt.tick(chrono::Utc::now()),
            ev = crate::core::bus::recv(&mut rx) => {
                let Some(ev) = ev else { break };
                rt.on_event(&ev);
            }
            Some(m) = csi.rx.recv() => rt.on_mqtt_csi(&m.topic, &m.payload, chrono::Utc::now()),
            Some(m) = rssi.rx.recv() => rt.on_mqtt_rssi(&m.topic, &m.payload, chrono::Utc::now()),
            _ = shutdown.wait_for(|v| *v) => break,
        }
    }
    rt.save_baselines();
}

static RUNTIME: OnceLock<parking_lot::Mutex<Weak<Runtime>>> = OnceLock::new();

fn set_runtime(rt: &Arc<Runtime>) {
    *RUNTIME.get_or_init(|| parking_lot::Mutex::new(Weak::new())).lock() = Arc::downgrade(rt);
}

/// The running Wi-Fi sensing runtime (demo feed, other modules).
pub fn runtime() -> Option<Arc<Runtime>> {
    RUNTIME.get()?.lock().upgrade()
}

/// Services that change configuration or move devices (admin-only).
pub fn is_admin_only(service: &str) -> bool {
    services::ADMIN_ONLY.contains(&service)
}

/// Agent actions that need the user's confirmation (existing confirmation flow).
pub fn needs_confirmation(service: &str) -> bool {
    service == "accept_placement"
}
