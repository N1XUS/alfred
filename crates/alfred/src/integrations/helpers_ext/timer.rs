//! `timer` helper (HA-compatible): `idle` / `active` / `paused` countdown.
//!
//! - Services `timer.start` (optional `duration`), `pause`, `cancel`, `finish`,
//!   `change` (add/subtract `duration` while active).
//! - Events `timer.started`, `timer.restarted`, `timer.paused`,
//!   `timer.cancelled`, `timer.finished` (with `finished_at`), `timer.changed`.
//! - Attributes `duration`, `remaining`, `finishes_at`, `editable`, `restore`.
//! - With `restore` the running timer survives restarts (kept in kv storage on
//!   every transition); one that ran out while the hub was down finishes right
//!   after start-up.

use super::{base_attrs, fmt_hms, opt_duration, restored, sleep_until, wait_started};
use crate::core::{Context, EntityOwner, Event, Hub, ServiceCall};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Notify;

pub struct Timer;

const META: Meta = Meta::new("timer", "Timer", "A countdown you can start, pause and cancel from automations; fires timer.finished");

#[async_trait]
impl Integration for Timer {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "duration"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "duration": { "type": "string", "title": "Duration (HH:MM:SS)", "default": "00:05:00" },
                "restore": { "type": "boolean", "title": "Restore the running timer after a restart", "default": true }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let duration = opt_duration(ctx, "duration")?.unwrap_or_else(|| Duration::seconds(0));
        if duration < Duration::zero() {
            bail!("duration must be positive");
        }
        let restore = ctx.opt_bool("restore").unwrap_or(true);
        let id = ctx.add_entity("timer", "timer", &name, None, None, None);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            owner: format!("timer:{}", ctx.entry.entry_id),
            configured: duration,
            restore,
            base: base_attrs(&name, ctx.opt_str("icon")),
            inner: Mutex::new(Inner { status: Status::Idle, running: duration, remaining: None, end: None }),
            wake: Notify::new(),
        });
        ctx.hub.services.set_owner(&id, rt.clone());

        let mut overdue = false;
        if restore {
            let saved: Option<Saved> = ctx.hub.storage.get(&key(&id)).ok().flatten().or_else(|| restored(&ctx.hub, &id).and_then(|s| Saved::from_state(&s)));
            if let Some(s) = saved {
                let mut i = rt.inner.lock();
                i.running = s.running();
                match s.status.as_str() {
                    "active" => {
                        i.status = Status::Active;
                        i.end = s.end;
                        overdue = s.end.is_none_or(|e| e <= Utc::now());
                    }
                    "paused" => {
                        i.status = Status::Paused;
                        i.remaining = s.remaining_ms.map(Duration::milliseconds);
                    }
                    _ => i.running = duration,
                }
            }
        }
        rt.publish(Context::new());
        let started = overdue.then(|| wait_started(&ctx.hub));
        let task = rt.clone();
        ctx.spawn(async move {
            if let Some(w) = started {
                w.await;
            }
            task.run().await
        });
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Idle,
    Active,
    Paused,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Idle => "idle",
            Status::Active => "active",
            Status::Paused => "paused",
        }
    }
}

struct Inner {
    status: Status,
    /// Duration of the current run (`timer.start` may override the configured one).
    running: Duration,
    /// Time left while paused.
    remaining: Option<Duration>,
    end: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize, Debug)]
struct Saved {
    status: String,
    running_ms: i64,
    #[serde(default)]
    remaining_ms: Option<i64>,
    #[serde(default)]
    end: Option<DateTime<Utc>>,
}

impl Saved {
    fn running(&self) -> Duration {
        Duration::milliseconds(self.running_ms)
    }
    /// Fallback: rebuild from the restored state attributes.
    fn from_state(s: &crate::core::State) -> Option<Self> {
        let dur = |k: &str| s.attributes.get(k).and_then(|v| crate::automation::model::signed_duration(v).ok());
        Some(Self {
            status: s.state.clone(),
            running_ms: dur("duration")?.num_milliseconds(),
            remaining_ms: dur("remaining").map(|d| d.num_milliseconds()),
            end: s.attributes.get("finishes_at").and_then(Value::as_str).and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&Utc)),
        })
    }
}

fn key(id: &str) -> String {
    format!("timer/{id}")
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    configured: Duration,
    restore: bool,
    base: crate::core::Attributes,
    inner: Mutex<Inner>,
    wake: Notify,
}

impl Rt {
    fn publish(&self, ctx: Context) {
        let (status, attrs, saved) = {
            let i = self.inner.lock();
            let mut a = self.base.clone();
            a.insert("duration".into(), json!(fmt_hms(i.running)));
            a.insert("editable".into(), json!(true));
            a.insert("restore".into(), json!(self.restore));
            match i.status {
                Status::Active => {
                    if let Some(e) = i.end {
                        a.insert("remaining".into(), json!(fmt_hms(e - Utc::now())));
                        a.insert("finishes_at".into(), json!(e.to_rfc3339()));
                    }
                }
                Status::Paused => {
                    a.insert("remaining".into(), json!(fmt_hms(i.remaining.unwrap_or(i.running))));
                }
                Status::Idle => {}
            }
            let saved = Saved {
                status: i.status.as_str().into(),
                running_ms: i.running.num_milliseconds(),
                remaining_ms: i.remaining.map(|r| r.num_milliseconds()),
                end: i.end,
            };
            (i.status, a, saved)
        };
        if self.restore {
            if let Err(e) = self.hub.storage.set(&key(&self.id), &saved) {
                tracing::warn!("timer {}: saving: {e:#}", self.id);
            }
        }
        self.hub.set_state(&self.id, status.as_str(), attrs, ctx);
    }

    fn fire(&self, event: &str, extra: Value, ctx: &Context) {
        let mut data = json!({ "entity_id": self.id });
        if let (Some(d), Some(e)) = (data.as_object_mut(), extra.as_object()) {
            d.extend(e.clone());
        }
        self.hub.bus.fire(Event::new(event, data, ctx.clone()));
    }

    async fn run(self: Arc<Self>) {
        loop {
            let end = {
                let i = self.inner.lock();
                (i.status == Status::Active).then_some(i.end).flatten()
            };
            match end {
                Some(e) => {
                    tokio::select! {
                        _ = sleep_until(e) => {
                            let due = { let i = self.inner.lock(); i.status == Status::Active && i.end.is_some_and(|e| e <= Utc::now()) };
                            if due {
                                self.finish(&Context::new());
                            }
                        }
                        _ = self.wake.notified() => {}
                    }
                }
                None => self.wake.notified().await,
            }
        }
    }

    fn finish(&self, ctx: &Context) {
        {
            let mut i = self.inner.lock();
            if i.status == Status::Idle {
                return;
            }
            *i = Inner { status: Status::Idle, running: self.configured, remaining: None, end: None };
        }
        self.publish(ctx.clone());
        self.fire("timer.finished", json!({ "finished_at": Utc::now().to_rfc3339() }), ctx);
        self.wake.notify_one();
    }

    fn handle(&self, call: &ServiceCall) -> Result<()> {
        let ctx = &call.context;
        let duration = match call.data.get("duration") {
            None | Some(Value::Null) => None,
            Some(v) => Some(crate::automation::model::signed_duration(v)?),
        };
        match call.service.as_str() {
            "start" => {
                let event = {
                    let mut i = self.inner.lock();
                    let event = if i.status == Status::Idle { "timer.started" } else { "timer.restarted" };
                    let left = match duration {
                        Some(d) => {
                            if d <= Duration::zero() {
                                bail!("duration must be positive");
                            }
                            i.running = d;
                            d
                        }
                        None if i.status == Status::Paused => i.remaining.unwrap_or(i.running),
                        None => i.running,
                    };
                    i.status = Status::Active;
                    i.remaining = None;
                    i.end = Some(Utc::now() + left);
                    event
                };
                self.publish(ctx.clone());
                self.fire(event, json!({}), ctx);
            }
            "pause" => {
                {
                    let mut i = self.inner.lock();
                    if i.status != Status::Active {
                        return Ok(());
                    }
                    i.remaining = i.end.map(|e| (e - Utc::now()).max(Duration::zero()));
                    i.end = None;
                    i.status = Status::Paused;
                }
                self.publish(ctx.clone());
                self.fire("timer.paused", json!({}), ctx);
            }
            "cancel" => {
                {
                    let mut i = self.inner.lock();
                    if i.status == Status::Idle {
                        return Ok(());
                    }
                    *i = Inner { status: Status::Idle, running: self.configured, remaining: None, end: None };
                }
                self.publish(ctx.clone());
                self.fire("timer.cancelled", json!({}), ctx);
            }
            "finish" => self.finish(ctx),
            "change" => {
                let Some(d) = duration else { bail!("duration is required") };
                {
                    let mut i = self.inner.lock();
                    if i.status != Status::Active {
                        bail!("timer {} is not running, only active timers can be changed", self.id);
                    }
                    let now = Utc::now();
                    let end = i.end.unwrap_or(now) + d;
                    if end - now > i.running {
                        bail!("not possible to change timer {} beyond its duration", self.id);
                    }
                    i.end = Some(end.max(now));
                }
                self.publish(ctx.clone());
                self.fire("timer.changed", json!({}), ctx);
            }
            "reload" => {}
            other => bail!("timer.{other} is not supported"),
        }
        self.wake.notify_one();
        Ok(())
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        self.handle(&call)?;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn events(h: &Hub) -> Arc<Mutex<Vec<String>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut rx = h.bus.subscribe();
        let s = seen.clone();
        tokio::spawn(async move {
            while let Some(ev) = crate::core::bus::recv(&mut rx).await {
                if ev.event_type.starts_with("timer.") {
                    s.lock().push(format!("{} {}", ev.event_type, ev.data["entity_id"].as_str().unwrap_or("")));
                }
            }
        });
        seen
    }

    #[tokio::test]
    async fn start_pause_resume_finish() {
        let (h, _d) = hub();
        let seen = events(&h);
        let _ctx = setup(&h, &Timer, "timer", "t1", json!({"name": "Tea", "duration": "00:01:00"})).await.unwrap();
        assert_eq!(state(&h, "timer.tea"), "idle");
        assert_eq!(attr(&h, "timer.tea", "duration"), json!("0:01:00"));
        call(&h, "timer", "start", json!({"entity_id": "timer.tea"})).await.unwrap();
        assert_eq!(state(&h, "timer.tea"), "active");
        assert!(attr(&h, "timer.tea", "finishes_at").is_string());
        call(&h, "timer", "pause", json!({"entity_id": "timer.tea"})).await.unwrap();
        assert_eq!(state(&h, "timer.tea"), "paused");
        assert_eq!(attr(&h, "timer.tea", "remaining"), json!("0:00:59"));
        // Resume with the remaining time, then shorten it so it runs out.
        call(&h, "timer", "start", json!({"entity_id": "timer.tea"})).await.unwrap();
        assert!(call(&h, "timer", "change", json!({"entity_id": "timer.tea", "duration": 30})).await.is_err(), "beyond duration");
        call(&h, "timer", "change", json!({"entity_id": "timer.tea", "duration": "-00:00:59.8"})).await.unwrap();
        wait_for(|| state(&h, "timer.tea") == "idle", "finished").await;
        wait_for(|| seen.lock().iter().any(|e| e == "timer.finished timer.tea"), "finished event").await;
        let ev = seen.lock().clone();
        assert_eq!(&ev[..4], ["timer.started timer.tea", "timer.paused timer.tea", "timer.restarted timer.tea", "timer.changed timer.tea"]);
        // cancel is a no-op when idle, finish too.
        call(&h, "timer", "cancel", json!({"entity_id": "timer.tea"})).await.unwrap();
        call(&h, "timer", "start", json!({"entity_id": "timer.tea", "duration": "00:00:00.2"})).await.unwrap();
        assert_eq!(attr(&h, "timer.tea", "duration"), json!("0:00:00"));
        wait_for(|| state(&h, "timer.tea") == "idle", "custom duration").await;
        // After finishing, the configured duration is back.
        assert_eq!(attr(&h, "timer.tea", "duration"), json!("0:01:00"));
        call(&h, "timer", "start", json!({"entity_id": "timer.tea"})).await.unwrap();
        call(&h, "timer", "cancel", json!({"entity_id": "timer.tea"})).await.unwrap();
        assert_eq!(state(&h, "timer.tea"), "idle");
        wait_for(|| seen.lock().iter().any(|e| e == "timer.cancelled timer.tea"), "cancelled event").await;
    }

    #[tokio::test]
    async fn restores_running_and_overdue_timers() {
        let (h, _d) = hub();
        let ctx = setup(&h, &Timer, "timer", "t1", json!({"name": "Long", "duration": 3600})).await.unwrap();
        let ctx2 = setup(&h, &Timer, "timer", "t2", json!({"name": "Short", "duration": 0.3})).await.unwrap();
        let ctx3 = setup(&h, &Timer, "timer", "t3", json!({"name": "Paused", "duration": 100})).await.unwrap();
        call(&h, "timer", "start", json!({"entity_id": ["timer.long", "timer.short", "timer.paused"]})).await.unwrap();
        call(&h, "timer", "pause", json!({"entity_id": "timer.paused"})).await.unwrap();
        let end = attr(&h, "timer.long", "finishes_at");
        for c in [ctx, ctx2, ctx3] {
            stop(c);
        }
        let seen = events(&h);
        // "Restart": new setup reads the saved runtime.
        let _a = setup(&h, &Timer, "timer", "t1", json!({"name": "Long", "duration": 3600})).await.unwrap();
        assert_eq!(state(&h, "timer.long"), "active");
        assert_eq!(attr(&h, "timer.long", "finishes_at"), end);
        let _c = setup(&h, &Timer, "timer", "t3", json!({"name": "Paused", "duration": 100})).await.unwrap();
        assert_eq!(state(&h, "timer.paused"), "paused");
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let _b = setup(&h, &Timer, "timer", "t2", json!({"name": "Short", "duration": 0.3})).await.unwrap();
        // Overdue: waits for homeassistant_started, then finishes.
        h.bus.fire(Event::new(crate::core::EVENT_STARTED, json!({}), Context::new()));
        wait_for(|| state(&h, "timer.short") == "idle", "overdue timer finished").await;
        wait_for(|| seen.lock().iter().any(|e| e == "timer.finished timer.short"), "finished event").await;
        // Without restore a timer comes back idle.
        let _n = setup(&h, &Timer, "timer", "t1", json!({"name": "Long", "duration": 3600, "restore": false})).await.unwrap();
        assert_eq!(state(&h, "timer.long"), "idle");
    }
}
