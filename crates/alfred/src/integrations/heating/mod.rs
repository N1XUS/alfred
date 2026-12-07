//! Whole-house heating: thermal model, learning, cost-aware planner, live
//! control of boilers / circuits / TRVs / electric emitters, and AI tools.
//! See docs/heating.md.

pub mod config;
pub mod demo;
pub mod dhw;
pub mod learn;
pub mod model;
pub mod planner;
pub mod runtime;
pub mod services;
pub mod sim;
pub mod tariff;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_tanks;

use crate::core::{Hub, ServiceCall};
use crate::integrations::{FnOwner, Integration, SetupCtx};
use anyhow::Result;
use async_trait::async_trait;
use runtime::Runtime;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock, Weak};

pub const DOMAIN: &str = "heating";

pub struct Heating;

#[async_trait]
impl Integration for Heating {
    fn domain(&self) -> &'static str {
        DOMAIN
    }
    fn name(&self) -> &'static str {
        "Heating"
    }
    fn description(&self) -> &'static str {
        "Whole-house heating planner: learns your rooms, boilers, floors and radiators and heats ahead at the cheapest time"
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
        sync_entities(&rt);
        let mode_owner = {
            let w = Arc::downgrade(&rt);
            Arc::new(FnOwner {
                name: "heating".into(),
                f: move |_hub: Arc<Hub>, call: ServiceCall| {
                    let w = w.clone();
                    async move {
                        let rt = w.upgrade().ok_or_else(|| anyhow::anyhow!("heating stopped"))?;
                        let opt = call.data.get("option").and_then(Value::as_str).unwrap_or("");
                        let m = runtime::Mode::parse(opt).ok_or_else(|| anyhow::anyhow!("option must be home, away, vacation or off"))?;
                        rt.live.lock().persist.mode = m;
                        rt.live.lock().need_replan = true;
                        rt.save_persist();
                        rt.tick(chrono::Utc::now()).await;
                        Ok(json!({"mode": m.as_str()}))
                    }
                },
            })
        };
        let id = ctx.add_entity("mode", "select", "Heating mode", None, None, Some(mode_owner));
        if id != "select.heating_mode" {
            tracing::warn!("heating: mode entity registered as {id}");
        }
        let r = rt.clone();
        ctx.spawn(async move {
            r.tick(chrono::Utc::now()).await;
            r.run().await;
        });
        Ok(())
    }
}

static RUNTIME: OnceLock<parking_lot::Mutex<Weak<Runtime>>> = OnceLock::new();

fn set_runtime(rt: &Arc<Runtime>) {
    *RUNTIME.get_or_init(|| parking_lot::Mutex::new(Weak::new())).lock() = Arc::downgrade(rt);
}

/// The running heating runtime (for the REST API).
pub fn runtime() -> Option<Arc<Runtime>> {
    RUNTIME.get()?.lock().upgrade()
}

/// Services that change heating configuration (admin-only).
pub fn is_admin_only(service: &str) -> bool {
    services::ADMIN_ONLY.contains(&service)
}

/// Register an owner for every zone's `climate.heating_<zone>` and every cylinder's `water_heater.<id>`.
pub fn sync_entities(rt: &Arc<Runtime>) {
    let cfg = rt.config();
    for z in &cfg.zones {
        let w = Arc::downgrade(rt);
        let owner = Arc::new(FnOwner {
            name: "heating".into(),
            f: move |_hub: Arc<Hub>, call: ServiceCall| {
                let w = w.clone();
                async move {
                    let rt = w.upgrade().ok_or_else(|| anyhow::anyhow!("heating stopped"))?;
                    for e in &call.entity_ids {
                        rt.handle_climate(&call.service, e, &call.data).await?;
                    }
                    Ok(Value::Null)
                }
            },
        });
        let want = runtime::zone_entity(&z.id);
        let id = rt.hub.register_entity(DOMAIN, Some(&format!("heating:zone:{}", z.id)), "climate", &format!("heating {}", z.id), None, None, Some(owner.clone()));
        if id != want {
            rt.hub.services.set_owner(&want, owner);
        }
    }
    for d in &cfg.dhw {
        let w = Arc::downgrade(rt);
        let owner = Arc::new(FnOwner {
            name: "heating".into(),
            f: move |_hub: Arc<Hub>, call: ServiceCall| {
                let w = w.clone();
                async move {
                    let rt = w.upgrade().ok_or_else(|| anyhow::anyhow!("heating stopped"))?;
                    for e in &call.entity_ids {
                        rt.handle_water_heater(&call.service, e, &call.data).await?;
                    }
                    Ok(Value::Null)
                }
            },
        });
        let want = runtime::dhw_entity(&d.id);
        let id = rt.hub.register_entity(DOMAIN, Some(&format!("heating:dhw:{}", d.id)), "water_heater", &d.id, None, d.area_id.as_deref().filter(|a| rt.hub.registry.area(a).is_some()), Some(owner.clone()));
        if id != want {
            rt.hub.services.set_owner(&want, owner);
        }
    }
}
