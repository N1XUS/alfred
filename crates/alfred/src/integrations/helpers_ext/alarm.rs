//! `manual` alarm panel (HA's `manual` alarm_control_panel platform).
//!
//! - States `disarmed`, `arming`, `armed_home` / `armed_away` / `armed_night` /
//!   `armed_vacation` / `armed_custom_bypass`, `pending`, `triggered`.
//! - Timings `arming_time` (exit delay), `delay_time` (entry delay before
//!   `triggered`) and `trigger_time` (how long it stays triggered; 0 = can't be
//!   triggered), globally or per state like HA's YAML
//!   (`armed_home: {arming_time: 0, delay_time: 0}`). Defaults 60 / 60 / 120 s.
//! - `code` (digits = numeric keypad), `code_arm_required`,
//!   `disarm_after_trigger`.
//! - Attributes `code_format`, `changed_by`, `code_arm_required`,
//!   `previous_state` / `next_state` while arming or pending,
//!   `supported_features`.

use super::{opt_duration, restored, sleep_until};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Notify;

pub const ARMED: [&str; 5] = ["armed_home", "armed_away", "armed_night", "armed_vacation", "armed_custom_bypass"];

pub struct ManualAlarm;

const META: Meta =
    Meta::new("manual", "Manual alarm panel", "An alarm panel with a code, exit and entry delays; automations trigger it and react to its state");

#[async_trait]
impl Integration for ManualAlarm {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "title": "Name", "default": "Home alarm" },
                "code": { "type": "string", "title": "Code", "format": "password", "description": "Digits show a numeric keypad; empty = no code" },
                "code_arm_required": { "type": "boolean", "title": "Code required to arm", "default": true },
                "arming_time": { "type": ["number", "string"], "title": "Exit delay (seconds)", "default": 60 },
                "delay_time": { "type": ["number", "string"], "title": "Entry delay (seconds)", "default": 60 },
                "trigger_time": { "type": ["number", "string"], "title": "Triggered for (seconds)", "default": 120 },
                "disarm_after_trigger": { "type": "boolean", "title": "Disarm after the trigger time" },
                "arming_states": { "type": ["array", "string"], "title": "Arm modes", "description": "Comma separated (default: all)", "examples": ["armed_home, armed_away, armed_night"] }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let secs = |ctx: &SetupCtx, k: &str, def: i64| -> Result<Duration> {
            Ok(opt_duration(ctx, k)?.unwrap_or_else(|| Duration::seconds(def)).max(Duration::zero()))
        };
        let (arm, delay, trig) = (secs(ctx, "arming_time", 60)?, secs(ctx, "delay_time", 60)?, secs(ctx, "trigger_time", 120)?);
        let mut t = Timings { arming: HashMap::new(), delay: HashMap::new(), trigger: HashMap::new() };
        for st in ARMED.iter().chain(["disarmed"].iter()) {
            let per = ctx.entry.options.get(*st).and_then(Value::as_object);
            let get = |k: &str, def: Duration| -> Result<Duration> {
                match per.and_then(|p| p.get(k)) {
                    Some(v) => Ok(crate::automation::model::signed_duration(v)?.max(Duration::zero())),
                    None => Ok(def),
                }
            };
            t.arming.insert((*st).to_owned(), get("arming_time", if *st == "disarmed" { Duration::zero() } else { arm })?);
            t.delay.insert((*st).to_owned(), get("delay_time", if *st == "disarmed" { Duration::zero() } else { delay })?);
            t.trigger.insert((*st).to_owned(), get("trigger_time", trig)?);
        }
        let mut modes = super::opt_list(ctx, "arming_states");
        if modes.is_empty() {
            modes = ARMED.iter().map(|s| (*s).to_owned()).collect();
        }
        if let Some(bad) = modes.iter().find(|m| !ARMED.contains(&m.as_str())) {
            bail!("unknown arming state '{bad}'");
        }
        let id = ctx.add_entity("alarm", "alarm_control_panel", &name, None, None, None);
        let mut state = "disarmed".to_owned();
        if let Some(r) = restored(&ctx.hub, &id) {
            state = match r.state.as_str() {
                "arming" => r.attributes.get("next_state").and_then(Value::as_str).unwrap_or("disarmed").to_owned(),
                "pending" | "triggered" => r.attributes.get("previous_state").and_then(Value::as_str).unwrap_or("disarmed").to_owned(),
                s => s.to_owned(),
            };
            if state != "disarmed" && !ARMED.contains(&state.as_str()) {
                state = "disarmed".into();
            }
        }
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            owner: format!("manual:{}", ctx.entry.entry_id),
            name,
            code: ctx.opt_str("code"),
            code_arm_required: ctx.opt_bool("code_arm_required").unwrap_or(true),
            disarm_after_trigger: ctx.opt_bool("disarm_after_trigger").unwrap_or(false),
            modes,
            t,
            inner: Mutex::new(Inner { state, previous: None, next: None, deadline: None, changed_by: None }),
            wake: Notify::new(),
        });
        ctx.hub.services.set_owner(&id, rt.clone());
        rt.publish(&Context::new());
        let task = rt.clone();
        ctx.spawn(async move { task.run().await });
        Ok(())
    }
}

struct Timings {
    arming: HashMap<String, Duration>,
    delay: HashMap<String, Duration>,
    trigger: HashMap<String, Duration>,
}

struct Inner {
    /// Displayed state.
    state: String,
    previous: Option<String>,
    next: Option<String>,
    /// When `arming` / `pending` / `triggered` ends.
    deadline: Option<DateTime<Utc>>,
    changed_by: Option<String>,
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    name: String,
    code: Option<String>,
    code_arm_required: bool,
    disarm_after_trigger: bool,
    modes: Vec<String>,
    t: Timings,
    inner: Mutex<Inner>,
    wake: Notify,
}

fn feature(mode: &str) -> u32 {
    match mode {
        "armed_home" => 1,
        "armed_away" => 2,
        "armed_night" => 4,
        "armed_custom_bypass" => 16,
        "armed_vacation" => 32,
        _ => 0,
    }
}

impl Rt {
    fn dur(map: &HashMap<String, Duration>, st: &str) -> Duration {
        map.get(st).copied().unwrap_or_else(Duration::zero)
    }

    fn publish(&self, ctx: &Context) {
        let i = self.inner.lock();
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.name));
        a.insert(
            "code_format".into(),
            match &self.code {
                None => Value::Null,
                Some(c) if c.chars().all(|c| c.is_ascii_digit()) => json!("number"),
                Some(_) => json!("text"),
            },
        );
        a.insert("changed_by".into(), json!(i.changed_by));
        a.insert("code_arm_required".into(), json!(self.code.is_some() && self.code_arm_required));
        // arm modes + TRIGGER (8)
        a.insert("supported_features".into(), json!(self.modes.iter().map(|m| feature(m)).fold(8, |x, y| x | y)));
        if let Some(p) = &i.previous {
            a.insert("previous_state".into(), json!(p));
        }
        if let Some(n) = &i.next {
            a.insert("next_state".into(), json!(n));
        }
        if let Some(d) = i.deadline {
            // Not an HA attribute: lets the UI show a countdown.
            a.insert("delay_until".into(), json!(d.to_rfc3339()));
        }
        self.hub.set_state(&self.id, &i.state, a, ctx.clone());
    }

    fn check_code(&self, code: Option<&str>, arming: bool) -> Result<()> {
        let Some(expected) = &self.code else { return Ok(()) };
        if arming && !self.code_arm_required {
            return Ok(());
        }
        if code != Some(expected.as_str()) {
            bail!("invalid alarm code");
        }
        Ok(())
    }

    /// The armed (or disarmed) state behind `arming` / `pending` / `triggered`.
    fn settled(i: &Inner) -> String {
        match i.state.as_str() {
            "arming" => i.next.clone().unwrap_or_else(|| "disarmed".into()),
            "pending" | "triggered" => i.previous.clone().unwrap_or_else(|| "disarmed".into()),
            s => s.to_owned(),
        }
    }

    fn arm(&self, mode: &str, code: Option<&str>) -> Result<()> {
        if !self.modes.iter().any(|m| m == mode) {
            bail!("{} does not support {mode}", self.id);
        }
        self.check_code(code, true)?;
        let mut i = self.inner.lock();
        let wait = Self::dur(&self.t.arming, mode);
        let from = Self::settled(&i);
        if wait > Duration::zero() {
            *i = Inner {
                state: "arming".into(),
                previous: Some(from),
                next: Some(mode.into()),
                deadline: Some(Utc::now() + wait),
                changed_by: i.changed_by.take(),
            };
        } else {
            *i = Inner { state: mode.into(), previous: None, next: None, deadline: None, changed_by: i.changed_by.take() };
        }
        Ok(())
    }

    fn trigger(&self) {
        let mut i = self.inner.lock();
        if i.state == "pending" || i.state == "triggered" {
            return;
        }
        // While arming, the panel counts as the mode it's arming into.
        let base = Self::settled(&i);
        let trig = Self::dur(&self.t.trigger, &base);
        if trig <= Duration::zero() {
            return;
        }
        let delay = Self::dur(&self.t.delay, &base);
        let now = Utc::now();
        let changed_by = i.changed_by.take();
        *i = if delay > Duration::zero() {
            Inner { state: "pending".into(), previous: Some(base), next: Some("triggered".into()), deadline: Some(now + delay), changed_by }
        } else {
            Inner { state: "triggered".into(), previous: Some(base), next: None, deadline: Some(now + trig), changed_by }
        };
    }

    /// A deadline passed: arming → armed, pending → triggered, triggered → back.
    fn advance(&self) {
        let mut i = self.inner.lock();
        if i.deadline.is_none_or(|d| d > Utc::now()) {
            return;
        }
        let changed_by = i.changed_by.take();
        *i = match i.state.as_str() {
            "arming" => Inner { state: i.next.clone().unwrap_or_else(|| "disarmed".into()), previous: None, next: None, deadline: None, changed_by },
            "pending" => {
                let base = i.previous.clone().unwrap_or_else(|| "disarmed".into());
                let trig = Self::dur(&self.t.trigger, &base);
                Inner { state: "triggered".into(), previous: Some(base), next: None, deadline: Some(Utc::now() + trig), changed_by }
            }
            "triggered" => {
                let back = if self.disarm_after_trigger { "disarmed".into() } else { i.previous.clone().unwrap_or_else(|| "disarmed".into()) };
                Inner { state: back, previous: None, next: None, deadline: None, changed_by }
            }
            _ => Inner { state: i.state.clone(), previous: None, next: None, deadline: None, changed_by },
        };
    }

    async fn run(self: Arc<Self>) {
        loop {
            let d = self.inner.lock().deadline;
            match d {
                Some(d) => {
                    tokio::select! {
                        _ = sleep_until(d) => {
                            self.advance();
                            self.publish(&Context::new());
                        }
                        _ = self.wake.notified() => {}
                    }
                }
                None => self.wake.notified().await,
            }
        }
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let code = call.data.get("code").map(|c| match c {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
        let code = code.as_deref();
        match call.service.as_str() {
            "alarm_disarm" => {
                self.check_code(code, false)?;
                let mut i = self.inner.lock();
                *i = Inner { state: "disarmed".into(), previous: None, next: None, deadline: None, changed_by: None };
            }
            "alarm_trigger" => self.trigger(),
            s => match s.strip_prefix("alarm_arm_") {
                Some(mode) => self.arm(&format!("armed_{mode}"), code)?,
                None => bail!("alarm_control_panel.{s} is not supported"),
            },
        }
        self.inner.lock().changed_by = call.context.user_id.clone();
        self.publish(&call.context);
        self.wake.notify_one();
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn arm_trigger_disarm_cycle() {
        let (h, _d) = hub();
        let opts = json!({"name": "House", "code": "1234", "arming_time": 0.15, "delay_time": 0.15, "trigger_time": 0.15, "armed_home": {"arming_time": 0, "delay_time": 0}});
        let _c = setup(&h, &ManualAlarm, "manual", "a1", opts).await.unwrap();
        let id = "alarm_control_panel.house";
        assert_eq!(state(&h, id), "disarmed");
        assert_eq!(attr(&h, id, "code_format"), json!("number"));
        assert_eq!(attr(&h, id, "supported_features"), json!(63));
        assert!(call(&h, "alarm_control_panel", "alarm_arm_away", json!({"entity_id": id, "code": "0000"})).await.is_err());
        call(&h, "alarm_control_panel", "alarm_arm_away", json!({"entity_id": id, "code": 1234})).await.unwrap();
        assert_eq!(state(&h, id), "arming");
        assert_eq!(attr(&h, id, "next_state"), json!("armed_away"));
        wait_for(|| state(&h, id) == "armed_away", "armed").await;
        call(&h, "alarm_control_panel", "alarm_trigger", json!({"entity_id": id})).await.unwrap();
        assert_eq!(state(&h, id), "pending");
        wait_for(|| state(&h, id) == "triggered", "triggered after entry delay").await;
        wait_for(|| state(&h, id) == "armed_away", "back to armed after trigger time").await;
        call(&h, "alarm_control_panel", "alarm_disarm", json!({"entity_id": id, "code": "1234"})).await.unwrap();
        assert_eq!(state(&h, id), "disarmed");
        // armed_home: no exit or entry delay.
        call(&h, "alarm_control_panel", "alarm_arm_home", json!({"entity_id": id, "code": "1234"})).await.unwrap();
        assert_eq!(state(&h, id), "armed_home");
        call(&h, "alarm_control_panel", "alarm_trigger", json!({"entity_id": id})).await.unwrap();
        assert_eq!(state(&h, id), "triggered");
        assert_eq!(attr(&h, id, "previous_state"), json!("armed_home"));
        assert!(call(&h, "alarm_control_panel", "alarm_disarm", json!({"entity_id": id})).await.is_err(), "code needed to disarm");
        call(&h, "alarm_control_panel", "alarm_disarm", json!({"entity_id": id, "code": "1234"})).await.unwrap();
        assert_eq!(state(&h, id), "disarmed");
    }

    #[tokio::test]
    async fn no_code_disarm_after_trigger_and_restore() {
        let (h, _d) = hub();
        let opts = json!({"name": "Shed", "arming_time": 0, "delay_time": 0, "trigger_time": 0.1, "disarm_after_trigger": true, "arming_states": "armed_away, armed_night"});
        let c = setup(&h, &ManualAlarm, "manual", "a1", opts.clone()).await.unwrap();
        let id = "alarm_control_panel.shed";
        assert_eq!(attr(&h, id, "code_format"), Value::Null);
        assert_eq!(attr(&h, id, "supported_features"), json!(14));
        assert!(call(&h, "alarm_control_panel", "alarm_arm_home", json!({"entity_id": id})).await.is_err(), "mode not enabled");
        call(&h, "alarm_control_panel", "alarm_arm_night", json!({"entity_id": id})).await.unwrap();
        assert_eq!(state(&h, id), "armed_night");
        call(&h, "alarm_control_panel", "alarm_trigger", json!({"entity_id": id})).await.unwrap();
        assert_eq!(state(&h, id), "triggered");
        // Restart while triggered: comes back armed.
        stop(c);
        let c = setup(&h, &ManualAlarm, "manual", "a1", opts.clone()).await.unwrap();
        assert_eq!(state(&h, id), "armed_night");
        call(&h, "alarm_control_panel", "alarm_trigger", json!({"entity_id": id})).await.unwrap();
        wait_for(|| state(&h, id) == "disarmed", "disarm_after_trigger").await;
        stop(c);
    }
}
