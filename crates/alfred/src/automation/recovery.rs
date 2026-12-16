//! Outage recovery: time and sun triggers that fell while the hub was off
//! (power cut, crash, restart) are found from the heartbeat
//! (`Hub::previous_alive`) and, for automations whose `recovery.
//! catch_up_within_min` allows it, the latest one is run once on start.
//! Failed-action retries live in the action runner (`Runner::retry`).

use super::model::{parse_time, Automation, TimeAt, Trigger};
use crate::core::Hub;
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};

/// The latest occurrence of `trigger` in `(from, to]`, with its trigger data
/// (as the live listener would send it, plus `catch_up` / `scheduled`).
pub fn missed(hub: &Hub, trigger: &Trigger, tid: &Value, from: DateTime<Utc>, to: DateTime<Utc>) -> Option<(DateTime<Utc>, Value)> {
    let tz = hub.core_config().tz();
    let mut best: Option<(DateTime<Utc>, Value)> = None;
    let mut keep = |at: DateTime<Utc>, data: Value| {
        if at > from && at <= to && best.as_ref().is_none_or(|(b, _)| at > *b) {
            best = Some((at, data));
        }
    };
    match trigger {
        Trigger::Time { at } => {
            for a in at {
                let t = match a {
                    TimeAt::Fixed(t) => Some(*t),
                    // Restored state = the value the entity had before the outage.
                    TimeAt::Entity(e) => hub
                        .states
                        .get(e)
                        .and_then(|s| parse_time(&s.state).ok().or_else(|| DateTime::parse_from_rfc3339(&s.state).ok().map(|d| d.with_timezone(&tz).time()))),
                };
                let Some(t) = t else { continue };
                let label = t.format("%H:%M:%S").to_string();
                let mut date = from.with_timezone(&tz).date_naive();
                let last = to.with_timezone(&tz).date_naive();
                while date <= last {
                    if let Some(c) = tz.from_local_datetime(&date.and_time(t)).earliest() {
                        let c = c.with_timezone(&Utc);
                        keep(c, json!({ "platform": "time", "at": label, "id": tid, "description": format!("time {label} (missed while the hub was off)") }));
                    }
                    date = date.succ_opt()?;
                }
            }
        }
        Trigger::Sun { event, offset } => {
            let cfg = hub.core_config();
            let ev = if event == "sunrise" { crate::integrations::sun::SunEvent::Sunrise } else { crate::integrations::sun::SunEvent::Sunset };
            let mut base = from - *offset;
            for _ in 0..400 {
                let Some(next) = crate::integrations::sun::next_sun_event(cfg.latitude, cfg.longitude, ev, base) else { break };
                let at = next + *offset;
                if at > to {
                    break;
                }
                keep(
                    at,
                    json!({ "platform": "sun", "event": event, "offset": offset.num_seconds(), "id": tid, "description": format!("{event} (missed while the hub was off)") }),
                );
                base = next + Duration::minutes(1);
            }
        }
        _ => {}
    }
    best.map(|(at, mut d)| {
        d["catch_up"] = json!(true);
        d["scheduled"] = json!(at);
        d["now"] = json!(to);
        (at, d)
    })
}

/// What to run for `a` after an outage `(down_from, now]`: the latest missed
/// occurrence within its catch-up window that it has not already run for.
pub fn catch_up(hub: &Hub, a: &Automation, down_from: DateTime<Utc>, now: DateTime<Utc>) -> Option<Value> {
    let window = a.recovery.catch_up_within_min;
    if window == 0 || !a.enabled {
        return None;
    }
    let (at, data) = a
        .triggers
        .iter()
        .enumerate()
        .filter_map(|(i, raw)| {
            let t = super::model::parse_trigger(raw).ok()?;
            let tid = raw.get("id").cloned().unwrap_or_else(|| json!(i.to_string()));
            missed(hub, &t, &tid, down_from, now)
        })
        .max_by_key(|(at, _)| *at)?;
    // The heartbeat lags up to a minute: a run just before the cut counts.
    if a.last_triggered.is_some_and(|l| l >= at) || now - at > Duration::minutes(window as i64) {
        return None;
    }
    Some(data)
}

/// `(from, to)` of an outage.
pub type Window = (DateTime<Utc>, DateTime<Utc>);

/// Outage to recover from: `(from, now)` when the previous run's heartbeat is
/// more than two minutes old. A clock behind the heartbeat (no time sync yet
/// after a power cut, no RTC on a Raspberry Pi) yields `Err` with the gap.
pub fn outage(previous_alive: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Result<Option<Window>, Duration> {
    let Some(p) = previous_alive else { return Ok(None) };
    if now < p {
        return Err(p - now);
    }
    Ok((now - p > Duration::minutes(2)).then_some((p, now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    fn auto(v: Value) -> Automation {
        serde_json::from_value(v).unwrap()
    }

    #[tokio::test]
    async fn finds_missed_time_triggers() {
        let (h, _d) = hub();
        let tz = h.core_config().tz();
        let local = |s: &str| tz.from_local_datetime(&chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()).unwrap().with_timezone(&Utc);
        let (cut, back) = (local("2026-12-08 11:55"), local("2026-12-08 13:00"));
        let a = auto(
            json!({"id": "noon", "alias": "Noon", "triggers": [{"trigger": "time", "at": "12:00"}, {"trigger": "time", "at": "18:00", "id": "evening"}], "actions": [], "recovery": {"catch_up_within_min": 90}}),
        );
        let d = catch_up(&h, &a, cut, back).expect("12:00 missed");
        assert_eq!(d["at"], "12:00:00");
        assert_eq!(d["catch_up"], true);
        assert_eq!(d["scheduled"], json!(local("2026-12-08 12:00")));
        assert_eq!(d["id"], "0");

        // Back too late for the window.
        assert!(catch_up(&h, &a, cut, local("2026-12-08 13:31")).is_none());
        // Off by default.
        let off = auto(json!({"id": "x", "triggers": [{"trigger": "time", "at": "12:00"}], "actions": []}));
        assert!(off.recovery.is_off());
        assert!(catch_up(&h, &off, cut, back).is_none());
        // Already ran (cut just after the trigger, heartbeat older).
        let mut ran = a.clone();
        ran.last_triggered = Some(local("2026-12-08 12:00") + Duration::seconds(1));
        assert!(catch_up(&h, &ran, cut, back).is_none());
        // Overnight outage: only the latest occurrence runs.
        let d = catch_up(
            &h,
            &auto(json!({"id": "y", "triggers": [{"trigger": "time", "at": "12:00"}], "actions": [], "recovery": {"catch_up_within_min": 1440}})),
            local("2026-12-06 08:00"),
            back,
        )
        .unwrap();
        assert_eq!(d["scheduled"], json!(local("2026-12-08 12:00")));
        // Nothing due inside the outage.
        assert!(catch_up(&h, &a, local("2026-12-08 12:30"), back).is_none());
    }

    #[test]
    fn outage_window_and_clock() {
        let t = Utc::now();
        assert_eq!(outage(None, t), Ok(None), "first boot");
        assert_eq!(outage(Some(t - Duration::seconds(70)), t), Ok(None), "plain restart");
        assert_eq!(outage(Some(t - Duration::hours(1)), t), Ok(Some((t - Duration::hours(1), t))));
        assert_eq!(outage(Some(t + Duration::hours(3)), t), Err(Duration::hours(3)), "clock behind");
    }

    #[test]
    fn retry_settings() {
        let r: super::super::model::Recovery = serde_json::from_value(json!({"retry_attempts": 3, "retry_interval_s": 7200})).unwrap();
        assert_eq!(r.retry(), Some((3, std::time::Duration::from_secs(7200))), "interval may exceed any window");
        let r: super::super::model::Recovery = serde_json::from_value(json!({"retry_attempts": 5})).unwrap();
        assert_eq!(r.retry(), Some((5, std::time::Duration::from_secs(60))), "default interval");
        assert_eq!(super::super::model::Recovery::default().retry(), None);
    }
}

#[cfg(test)]
mod engine_tests {
    use crate::automation::Engine;
    use crate::core::storage::Storage;
    use crate::core::{Context, EntityOwner, Hub, ServiceCall};
    use crate::integrations::demo::virtual_owner;
    use chrono::{Duration, Utc};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    async fn until(cond: impl Fn() -> bool) -> bool {
        for _ in 0..250 {
            if cond() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn catches_up_after_outage_and_reports() {
        let (s, d) = Storage::temp();
        let now = Utc::now();
        s.set("core/alive", &(now - Duration::hours(2))).unwrap();
        let at = (now - Duration::hours(1)).with_timezone(&chrono_tz::UTC).format("%H:%M:%S").to_string();
        // Hub time zone defaults to UTC in tests unless configured.
        for (id, rec) in [("on_time", json!({"catch_up_within_min": 120})), ("strict", json!({}))] {
            let a = json!({"id": id, "alias": id, "triggers": [{"trigger": "time", "at": at}], "actions": [{"action": "light.turn_on", "target": {"entity_id": format!("light.{id}")}}], "recovery": rec});
            s.set(&format!("automations/{id}"), &a).unwrap();
        }
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        assert!(h.previous_alive.is_some());
        for id in ["light.on_time", "light.strict"] {
            h.services.set_owner(id, virtual_owner("t"));
            h.set_state(id, "off", Default::default(), Context::new());
        }
        let mut rx = h.bus.subscribe();
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        assert!(until(|| h.states.is_state("light.on_time", "on")).await, "{:?}", eng.traces("on_time"));
        assert_eq!(eng.traces("on_time")[0].trigger["catch_up"], true);
        assert!(h.states.is_state("light.strict", "off"), "catch-up off by default");
        let mut note = None;
        while let Ok(ev) = rx.try_recv() {
            if ev.event_type == crate::core::EVENT_NOTIFICATION {
                note = Some(ev.data.clone());
            }
        }
        let msg = note.expect("outage notification")["message"].as_str().unwrap().to_owned();
        assert!(msg.contains("Ran missed automations: on_time") && msg.contains("not run") && msg.contains("strict"), "{msg}");
        let n = h.notifications.list().into_iter().find(|n| n.message == msg).expect("stored");
        let i18n = n.i18n.expect("message keys");
        assert_eq!(i18n["title"], "smart.notify.outage.title");
        assert_eq!(i18n["message"], "smart.notify.outage.message");
        assert_eq!(i18n["params"]["has_ran"], "yes");
        assert_eq!(i18n["params"]["ran"], "on_time");
        assert!(chrono::DateTime::parse_from_rfc3339(i18n["params"]["from"].as_str().unwrap()).is_ok());
        // The heartbeat never moves backwards past a later previous run.
        h.snapshot_states();
        assert!(h.storage.get::<chrono::DateTime<Utc>>("core/alive").unwrap().unwrap() >= now);
    }

    /// Fails the first `n` calls, like a device that is still reconnecting.
    struct Flaky(AtomicU32, u32);

    #[async_trait::async_trait]
    impl EntityOwner for Flaky {
        fn owner_name(&self) -> String {
            "flaky".into()
        }
        async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> anyhow::Result<Value> {
            if self.0.fetch_add(1, Ordering::SeqCst) < self.1 {
                anyhow::bail!("device offline");
            }
            for id in &call.entity_ids {
                hub.set_state(id, "on", Default::default(), Context::new());
            }
            Ok(Value::Null)
        }
    }

    #[tokio::test]
    async fn retries_failed_actions() {
        let (s, d) = Storage::temp();
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        let flaky = Arc::new(Flaky(AtomicU32::new(0), 2));
        h.services.set_owner("switch.pump", flaky.clone());
        h.set_state("switch.pump", "off", Default::default(), Context::new());
        h.services.set_owner("switch.fan", Arc::new(Flaky(AtomicU32::new(0), 1)));
        h.set_state("switch.fan", "off", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        let mk = |id: &str, ent: &str, rec: Value| {
            serde_json::from_value(json!({"id": id, "alias": id, "triggers": [{"trigger": "event", "event_type": "go"}], "actions": [{"action": "switch.turn_on", "target": {"entity_id": ent}}], "recovery": rec})).unwrap()
        };
        eng.save(mk("pump", "switch.pump", json!({"retry_attempts": 2, "retry_interval_s": 1}))).unwrap();
        eng.save(mk("fan", "switch.fan", json!({}))).unwrap();
        h.bus.fire(crate::core::Event::new("go", json!({}), Context::new()));
        assert!(until(|| h.states.is_state("switch.pump", "on")).await, "{:?}", eng.traces("pump"));
        assert_eq!(flaky.0.load(Ordering::SeqCst), 3, "two failures, then success");
        let t = eng.traces("pump")[0].clone();
        assert_eq!(t.steps.iter().filter(|s| s.error.as_deref() == Some("device offline")).count(), 2, "{:?}", t.steps);
        assert!(until(|| eng.traces("fan").first().is_some_and(|t| t.outcome == "error")).await);
        assert!(h.states.is_state("switch.fan", "off"), "no retry without recovery settings");

        // Out of retries: one retry, still offline → the run fails after 2 attempts.
        let dead = Arc::new(Flaky(AtomicU32::new(0), 10));
        h.services.set_owner("switch.heater", dead.clone());
        h.set_state("switch.heater", "off", Default::default(), Context::new());
        eng.save(mk("heater", "switch.heater", json!({"retry_attempts": 1, "retry_interval_s": 1}))).unwrap();
        h.bus.fire(crate::core::Event::new("go", json!({}), Context::new()));
        assert!(until(|| eng.traces("heater").first().is_some_and(|t| t.outcome == "error")).await, "{:?}", eng.traces("heater"));
        assert_eq!(dead.0.load(Ordering::SeqCst), 2);
        assert!(eng.traces("heater")[0].error.as_deref().unwrap_or("").contains("gave up after 2 attempts"), "{:?}", eng.traces("heater")[0].error);
    }
}

#[cfg(test)]
mod conflict_tests {
    use crate::automation::Engine;
    use crate::core::storage::Storage;
    use crate::core::{Context, EntityOwner, Hub, ServiceCall, Target};
    use chrono::{Duration, Utc};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
    use std::sync::Arc;

    async fn until(cond: impl Fn() -> bool) -> bool {
        for _ in 0..250 {
            if cond() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }

    /// A switch whose commands fail while `down`.
    #[derive(Default)]
    struct Switch {
        down: AtomicBool,
        calls: AtomicU32,
    }

    #[async_trait::async_trait]
    impl EntityOwner for Switch {
        fn owner_name(&self) -> String {
            "switch".into()
        }
        async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> anyhow::Result<Value> {
            self.calls.fetch_add(1, SeqCst);
            if self.down.load(SeqCst) {
                anyhow::bail!("device offline");
            }
            for id in &call.entity_ids {
                hub.set_state(id, if call.service == "turn_on" { "on" } else { "off" }, Default::default(), Context::new());
            }
            Ok(Value::Null)
        }
    }

    fn rig(s: Storage, d: &tempfile::TempDir) -> (Arc<Hub>, Arc<Switch>) {
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        let sw = Arc::new(Switch::default());
        h.services.set_owner("switch.heater", sw.clone());
        h.set_state("switch.heater", "off", Default::default(), Context::new());
        (h, sw)
    }

    fn auto(id: &str, trigger: Value, service: &str, rec: Value) -> crate::automation::Automation {
        serde_json::from_value(
            json!({"id": id, "alias": id, "triggers": [trigger], "actions": [{"action": service, "target": {"entity_id": "switch.heater"}}], "recovery": rec}),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn new_trigger_replaces_pending_retry() {
        let (s, d) = Storage::temp();
        let (h, sw) = rig(s, &d);
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        // Single mode, long retry interval: without the fix the second trigger is dropped.
        eng.save(auto("heat", json!({"trigger": "event", "event_type": "go"}), "switch.turn_on", json!({"retry_attempts": 5, "retry_interval_s": 3600})))
            .unwrap();
        sw.down.store(true, SeqCst);
        h.bus.fire(crate::core::Event::new("go", json!({}), Context::new()));
        assert!(until(|| sw.calls.load(SeqCst) == 1).await);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        sw.down.store(false, SeqCst);
        h.bus.fire(crate::core::Event::new("go", json!({}), Context::new()));
        assert!(until(|| h.states.is_state("switch.heater", "on")).await, "{:?}", eng.traces("heat"));
        assert!(until(|| eng.traces("heat").iter().any(|t| t.outcome == "superseded")).await, "{:?}", eng.traces("heat"));
        assert_eq!(sw.calls.load(SeqCst), 2, "old retry never sent");
    }

    #[tokio::test]
    async fn retry_yields_to_a_newer_command() {
        let (s, d) = Storage::temp();
        let (h, sw) = rig(s, &d);
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        eng.save(auto("heat", json!({"trigger": "event", "event_type": "go"}), "switch.turn_on", json!({"retry_attempts": 3, "retry_interval_s": 1}))).unwrap();
        sw.down.store(true, SeqCst);
        h.bus.fire(crate::core::Event::new("go", json!({}), Context::new()));
        assert!(until(|| sw.calls.load(SeqCst) == 1).await);
        // Device back; the user turns the heater off before the retry.
        sw.down.store(false, SeqCst);
        h.call_service("switch", "turn_off", Target::entities(["switch.heater"]), Default::default(), Context::user("u1")).await.unwrap();
        assert!(until(|| eng.traces("heat").first().is_some_and(|t| t.outcome == "finished")).await, "{:?}", eng.traces("heat"));
        assert!(h.states.is_state("switch.heater", "off"), "late retry must not undo the user");
        let t = eng.traces("heat")[0].clone();
        let skip = t.steps.iter().find_map(|s| s.result.get("skipped").and_then(Value::as_str)).unwrap_or_default().to_owned();
        assert!(skip.contains("switch.turn_off") && skip.contains("a user"), "{skip}");
        assert_eq!(sw.calls.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn caught_up_triggers_keep_the_latest_intent() {
        let (s, d) = Storage::temp();
        let now = Utc::now();
        s.set("core/alive", &(now - Duration::hours(2))).unwrap();
        let at = |m: i64| (now - Duration::minutes(m)).format("%H:%M:%S").to_string();
        // Saved in reverse order of their times, so load order does not help.
        let catch = json!({"catch_up_within_min": 180});
        s.set("automations/off_later", &auto("off_later", json!({"trigger": "time", "at": at(30)}), "switch.turn_off", catch.clone())).unwrap();
        s.set("automations/on_earlier", &auto("on_earlier", json!({"trigger": "time", "at": at(90)}), "switch.turn_on", catch)).unwrap();
        let (h, _sw) = rig(s, &d);
        h.set_state("switch.heater", "on", Default::default(), Context::new());
        let eng = Engine::new(h.clone());
        eng.start().await.unwrap();
        assert!(until(|| ["on_earlier", "off_later"].iter().all(|id| eng.traces(id).first().is_some_and(|t| t.outcome == "finished"))).await);
        assert!(h.states.is_state("switch.heater", "off"), "the later missed trigger wins: {:?} {:?}", eng.traces("on_earlier"), eng.traces("off_later"));
    }
}

#[cfg(test)]
mod resume_tests {
    use crate::automation::actions::SavedRun;
    use crate::automation::Engine;
    use crate::core::storage::Storage;
    use crate::core::{Context, Hub};
    use crate::integrations::demo::virtual_owner;
    use chrono::{Duration, Utc};
    use serde_json::json;
    use std::sync::Arc;

    async fn until(cond: impl Fn() -> bool) -> bool {
        for _ in 0..250 {
            if cond() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }

    fn hub(s: &Storage, d: &tempfile::TempDir) -> Arc<Hub> {
        let h = Hub::new(s.clone(), d.path().to_owned()).unwrap();
        h.services.set_owner("light.porch", virtual_owner("t"));
        h.set_state("light.porch", "on", Default::default(), Context::new());
        h
    }

    fn saved(s: &Storage) -> Vec<(String, SavedRun)> {
        s.scan::<SavedRun>("automation_runs/").unwrap()
    }

    /// Porch light off 40 min after the event.
    fn porch(mode: &str, window: u32) -> crate::automation::Automation {
        serde_json::from_value(json!({"id": "porch", "alias": "Porch off later", "mode": mode, "triggers": [{"trigger": "event", "event_type": "home"}],
            "actions": [{"delay": "00:40:00"}, {"action": "light.turn_off", "target": {"entity_id": "light.porch"}}], "recovery": {"resume_within_min": window}})).unwrap()
    }

    #[tokio::test]
    async fn interrupted_delay_continues_after_restart() {
        let (s, d) = Storage::temp();
        let h1 = hub(&s, &d);
        let e1 = Engine::new(h1.clone());
        e1.start().await.unwrap();
        e1.save(porch("single", 30)).unwrap();
        h1.bus.fire(crate::core::Event::new("home", json!({}), Context::new()));
        assert!(until(|| saved(&s).len() == 1).await, "saved at the delay");
        let (key, mut run) = saved(&s).remove(0);
        assert_eq!(run.index, 1);
        assert!(run.resume_at > Utc::now() + Duration::minutes(39));
        // Power cut / restart: the saved run survives shutdown.
        h1.trigger_shutdown();
        drop(e1);
        // The hub was off past the end of the delay (10 min ago, within 30).
        run.resume_at = Utc::now() - Duration::minutes(10);
        s.set(&key, &run).unwrap();

        let h2 = hub(&s, &d);
        let e2 = Engine::new(h2.clone());
        e2.start().await.unwrap();
        assert!(until(|| h2.states.is_state("light.porch", "off")).await, "{:?}", e2.traces("porch"));
        let t = e2.traces("porch")[0].clone();
        assert_eq!(t.steps[0].path, "resume");
        assert_eq!(t.outcome, "finished");
        assert!(until(|| saved(&s).is_empty()).await, "used once");
    }

    #[tokio::test]
    async fn too_late_or_cancelled_runs_are_dropped() {
        let (s, d) = Storage::temp();
        let h1 = hub(&s, &d);
        let e1 = Engine::new(h1.clone());
        e1.start().await.unwrap();
        e1.save(porch("restart", 30)).unwrap();
        h1.bus.fire(crate::core::Event::new("home", json!({}), Context::new()));
        assert!(until(|| saved(&s).len() == 1).await);
        let first = saved(&s)[0].0.clone();
        // Restart mode: a new trigger cancels the waiting run; its save goes too.
        h1.bus.fire(crate::core::Event::new("home", json!({}), Context::new()));
        assert!(until(|| saved(&s).len() == 1 && saved(&s)[0].0 != first).await, "{:?}", saved(&s).iter().map(|x| &x.0).collect::<Vec<_>>());
        h1.trigger_shutdown();
        drop(e1);
        // Back 2 h after the delay ended: outside the 30 min window.
        let (key, mut run) = saved(&s).remove(0);
        run.resume_at = Utc::now() - Duration::hours(2);
        s.set(&key, &run).unwrap();

        let h2 = hub(&s, &d);
        let mut rx = h2.bus.subscribe();
        let e2 = Engine::new(h2.clone());
        e2.start().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(h2.states.is_state("light.porch", "on"), "not continued");
        assert!(saved(&s).is_empty());
        let mut msgs = vec![];
        while let Ok(ev) = rx.try_recv() {
            if ev.event_type == crate::core::EVENT_NOTIFICATION {
                msgs.push(ev.data["message"].as_str().unwrap_or_default().to_owned());
            }
        }
        assert!(msgs.iter().any(|m| m.contains("Porch off later") && m.contains("not continued")), "{msgs:?}");
    }
}
