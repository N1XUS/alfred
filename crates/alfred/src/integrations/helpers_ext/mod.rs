//! UI-creatable helpers and first-class domains beyond `input_*` / `counter`
//! (HA-compatible service names, attributes and option keys):
//!
//! - `timer`, `schedule`, `group`, `min_max`, `utility_meter`, `integration`
//!   (Riemann sum), `derivative`, `threshold`, `generic_thermostat`,
//!   `switch_as_x`, `statistics`, `history_stats`, `trend`, `filter` helpers;
//! - `manual` alarm panel (`alarm_control_panel`), `local_todo` (`todo`) and the
//!   hub's own `update` entity.
//!
//! Every helper is its own integration, so each gets a dedicated JSON-Schema form
//! in the UI and one config entry per helper instance.

use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context, Event, Hub, State, EVENT_STARTED, EVENT_STATE_CHANGED};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

pub mod alarm;
pub mod derivative;
pub mod filter;
pub mod history_stats;
pub mod group;
pub mod riemann;
pub mod schedule;
pub mod statistics;
pub mod switch_as_x;
pub mod thermostat;
pub mod threshold;
pub mod timer;
pub mod todo;
pub mod trend;
pub mod update;
pub mod utility_meter;

pub fn all() -> Vec<Arc<dyn Integration>> {
    vec![
        Arc::new(timer::Timer),
        Arc::new(schedule::ScheduleHelper),
        Arc::new(group::Group),
        Arc::new(group::MinMax),
        Arc::new(utility_meter::UtilityMeter),
        Arc::new(riemann::Riemann),
        Arc::new(derivative::Derivative),
        Arc::new(threshold::Threshold),
        Arc::new(thermostat::GenericThermostat),
        Arc::new(switch_as_x::SwitchAsX),
        Arc::new(statistics::Statistics),
        Arc::new(history_stats::HistoryStats),
        Arc::new(trend::Trend),
        Arc::new(filter::FilterHelper),
        Arc::new(alarm::ManualAlarm),
        Arc::new(todo::LocalTodo),
        Arc::new(update::HubUpdate),
    ]
}

/// List option: JSON array or comma separated string.
pub(crate) fn opt_list(ctx: &SetupCtx, key: &str) -> Vec<String> {
    ctx.entry.options.get(key).map(crate::core::value_to_list).unwrap_or_default()
}

/// Duration option (`"HH:MM:SS"`, seconds, or `{minutes: 5}`).
pub(crate) fn opt_duration(ctx: &SetupCtx, key: &str) -> anyhow::Result<Option<chrono::Duration>> {
    match ctx.entry.options.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(v) => Ok(Some(crate::automation::model::signed_duration(v).map_err(|e| anyhow::anyhow!("{key}: {e}"))?)),
    }
}

pub(crate) fn base_attrs(name: &str, icon: Option<String>) -> Attributes {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(name));
    if let Some(i) = icon {
        a.insert("icon".into(), json!(i));
    }
    a
}

/// Numeric state of an entity.
pub(crate) fn num(hub: &Hub, id: &str) -> Option<f64> {
    hub.states.get(id).and_then(|s| s.as_f64()).filter(|v| v.is_finite())
}

/// The state restored from the last snapshot, unless it is unavailable/unknown.
pub(crate) fn restored(hub: &Hub, id: &str) -> Option<State> {
    hub.states.get(id).filter(|s| !s.is_unavailable())
}

/// `H:MM:SS` like HA's `str(timedelta)` (hours may exceed 24).
pub(crate) fn fmt_hms(d: chrono::Duration) -> String {
    let s = d.num_seconds().max(0);
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

pub(crate) fn round_to(v: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits.clamp(0, 12));
    (v * f).round() / f
}

/// Format a float without float noise (at most `digits` decimals).
pub(crate) fn fmt_round(v: f64, digits: i32) -> String {
    super::demo::fmt_num(round_to(v, digits))
}

/// SI prefix factor (`k` → 1000).
pub(crate) fn prefix_factor(p: &str) -> f64 {
    match p {
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        _ => 1.0,
    }
}

/// Seconds per time unit (`h` → 3600).
pub(crate) fn time_factor(u: &str) -> f64 {
    match u {
        "s" => 1.0,
        "min" => 60.0,
        "d" => 86400.0,
        _ => 3600.0,
    }
}

pub(crate) fn validate_prefix_time(prefix: &str, time: &str) -> anyhow::Result<()> {
    if !matches!(prefix, "" | "none" | "k" | "M" | "G" | "T") {
        anyhow::bail!("unit_prefix must be one of k, M, G, T");
    }
    if !matches!(time, "s" | "min" | "h" | "d") {
        anyhow::bail!("unit_time must be one of s, min, h, d");
    }
    Ok(())
}

/// `(entity_id, new_state)` of a `state_changed` event for one of `ids`.
pub(crate) fn changed<'a>(ev: &'a Event, ids: &HashSet<String>) -> Option<(&'a str, Option<State>)> {
    if ev.event_type != EVENT_STATE_CHANGED {
        return None;
    }
    let id = ev.data.get("entity_id")?.as_str()?;
    if !ids.contains(id) {
        return None;
    }
    let new = ev.data.get("new_state").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value(v.clone()).ok());
    Some((id, new))
}

/// Spawn a task calling `f` whenever one of `ids` changes state.
pub(crate) fn watch<F>(ctx: &mut SetupCtx, ids: HashSet<String>, f: F)
where
    F: Fn(&str, Option<State>, &Context) + Send + 'static,
{
    let mut rx = ctx.hub.bus.subscribe();
    ctx.spawn(async move {
        while let Some(ev) = crate::core::bus::recv(&mut rx).await {
            if let Some((id, new)) = changed(&ev, &ids) {
                f(id, new, &ev.context);
            }
        }
    });
}

/// Resolves once the hub fired `homeassistant_started` (so automations see events
/// fired by restored helpers); immediately on a hub that runs for a while. Subscribes
/// right away, so the event can't be missed between this call and the first poll.
pub(crate) fn wait_started(hub: &Hub) -> impl std::future::Future<Output = ()> + Send + 'static {
    const MAX: Duration = Duration::from_secs(30);
    let elapsed = hub.started_at.elapsed();
    let rx = (elapsed < MAX).then(|| hub.bus.subscribe());
    async move {
        let Some(mut rx) = rx else { return };
        let _ = tokio::time::timeout(MAX - elapsed, async {
            while let Some(ev) = crate::core::bus::recv(&mut rx).await {
                if ev.event_type == EVENT_STARTED {
                    return;
                }
            }
        })
        .await;
    }
}

/// Sleep until `t` (immediately when in the past).
pub(crate) async fn sleep_until(t: DateTime<Utc>) {
    let d = (t - Utc::now()).to_std().unwrap_or_default();
    tokio::time::sleep(d).await;
}

/// Register a hub-wide service once (shared by all entries of a helper type)
/// that forwards each target entity to its owner, e.g. `utility_meter.reset`
/// targeting `sensor.*` entities owned by a meter.
pub(crate) fn register_forwarding_service(hub: &Arc<Hub>, domain: &str, service: &str, name: &str, description: &str, fields: Value) {
    if hub.services.handler(domain, service).is_some() {
        return;
    }
    hub.register_service(
        domain,
        service,
        name,
        description,
        fields,
        crate::service_fn!(|hub, call| {
            let mut out = Value::Null;
            for id in &call.entity_ids {
                let Some(owner) = hub.services.owner(id) else { anyhow::bail!("{id} does not support {}.{}", call.domain, call.service) };
                let c = crate::core::ServiceCall { entity_ids: vec![id.clone()], ..call.clone() };
                out = owner.handle_service(hub.clone(), c).await?;
            }
            Ok(out)
        }),
    );
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use crate::core::storage::Storage;
    use crate::integrations::ConfigEntry;

    pub fn hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        (Hub::new(s, d.path().to_owned()).unwrap(), d)
    }

    pub fn entry(domain: &str, id: &str, opts: Value) -> ConfigEntry {
        ConfigEntry { entry_id: id.into(), domain: domain.into(), title: id.into(), options: opts.as_object().cloned().unwrap_or_default(), enabled: true }
    }

    /// Set up an integration entry; the returned ctx owns the spawned tasks (keep it alive).
    pub async fn setup(h: &Arc<Hub>, i: &dyn Integration, domain: &str, id: &str, opts: Value) -> anyhow::Result<SetupCtx> {
        let mut ctx = SetupCtx::new(h.clone(), entry(domain, id, opts));
        i.setup(&mut ctx).await?;
        Ok(ctx)
    }

    /// A virtual entity (switch, light …) handled by the generic virtual owner.
    pub fn virtual_entity(h: &Arc<Hub>, entity_id: &str, state: &str, attrs: Value) {
        let (d, o) = crate::core::split_entity_id(entity_id).unwrap();
        let id = h.register_entity("test", Some(entity_id), d, o, None, None, Some(crate::integrations::demo::virtual_owner("test_virtual")));
        assert_eq!(id, entity_id);
        h.set_state(entity_id, state, attrs.as_object().cloned().unwrap_or_default(), Context::new());
    }

    pub fn set(h: &Hub, id: &str, state: &str) {
        let attrs = h.states.get(id).map(|s| s.attributes).unwrap_or_default();
        h.states.set(id, state, attrs, false, Context::new());
    }

    /// Abort an entry's tasks (like unloading it, but keeping its states).
    pub fn stop(ctx: SetupCtx) {
        for t in ctx.tasks {
            t.abort();
        }
    }

    pub async fn wait_for(mut f: impl FnMut() -> bool, what: &str) {
        for _ in 0..300 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    pub fn state(h: &Hub, id: &str) -> String {
        h.states.get(id).map(|s| s.state).unwrap_or_else(|| "<none>".into())
    }

    pub fn attr(h: &Hub, id: &str, k: &str) -> Value {
        h.states.get(id).and_then(|s| s.attributes.get(k).cloned()).unwrap_or(Value::Null)
    }

    pub async fn call(h: &Arc<Hub>, domain: &str, service: &str, data: Value) -> anyhow::Result<crate::core::CallResult> {
        h.call_service(domain, service, Default::default(), data.as_object().cloned().unwrap_or_default(), Context::new()).await
    }
}
