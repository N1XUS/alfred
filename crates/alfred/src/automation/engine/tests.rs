use super::*;

use crate::integrations::demo::virtual_owner;

use crate::testkit::hub;

#[test]
fn mqtt_wildcards() {
    assert!(mqtt_match("zigbee/+/action", "zigbee/btn/action"));
    assert!(mqtt_match("zigbee/#", "zigbee/a/b/c"));
    assert!(!mqtt_match("zigbee/+", "zigbee/a/b"));
    assert!(!mqtt_match("a/b", "a/c"));
}

async fn wait_for(cond: impl Fn() -> bool) -> bool {
    for _ in 0..100 {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn blueprint_automation_runs_and_follows_blueprint_updates() {
    let (h, _d) = hub();
    h.services.set_owner("light.l", virtual_owner("t"));
    h.set_state("light.l", "off", Default::default(), Context::new());
    h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    // Built-in HA-compatible motion light, short wait.
    let a: Automation = serde_json::from_value(json!({
        "alias": "BP light",
        "use_blueprint": { "path": "homeassistant/motion_light.yaml", "input": {
            "motion_entity": "binary_sensor.m", "light_target": { "entity_id": "light.l" }, "no_motion_wait": 0 } }
    }))
    .unwrap();
    let saved = eng.save(a).unwrap();
    assert_eq!(saved.mode, Mode::Restart);
    assert_eq!(eng.blueprint_users("automation", "homeassistant/motion_light.yaml"), vec!["bp_light"]);
    h.set_state("binary_sensor.m", "on", Default::default(), Context::new());
    assert!(wait_for(|| h.states.is_state("light.l", "on")).await, "{:?}", eng.traces("bp_light"));
    h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
    assert!(wait_for(|| h.states.is_state("light.l", "off")).await, "{:?}", eng.traces("bp_light"));

    // Missing required input → save fails with a readable error.
    let bad: Automation =
        serde_json::from_value(json!({ "alias": "Bad", "use_blueprint": { "path": "homeassistant/motion_light.yaml", "input": {} } })).unwrap();
    assert!(eng.save(bad).unwrap_err().to_string().contains("required"));

    // Override the blueprint (new required input): the user becomes inert but stays listed.
    let y = super::super::blueprint::BlueprintStore::is_builtin("automation", "homeassistant/motion_light.yaml");
    assert!(y);
    let v2 = "blueprint:\n  name: v2\n  domain: automation\n  input:\n    motion_entity: {}\n    light_target: {}\n    no_motion_wait: {default: 1}\n    extra: {}\ntriggers:\n  - trigger: state\n    entity_id: !input motion_entity\nactions:\n  - action: light.toggle\n    target: !input light_target\n  - delay: !input no_motion_wait\n  - event: !input extra\n";
    let bp = super::super::blueprint::parse(v2, "homeassistant/motion_light.yaml").unwrap();
    eng.blueprints.save(&bp, true).unwrap();
    let errs = eng.reload_blueprint_users("automation", "homeassistant/motion_light.yaml");
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(eng.get("bp_light").is_some(), "still listed");
    assert_eq!(h.states.get("automation.bp_light").unwrap().state, "unavailable");
    // Reverting to the shipped version heals it.
    eng.blueprints.delete("automation", "homeassistant/motion_light.yaml").unwrap();
    assert!(eng.reload_blueprint_users("automation", "homeassistant/motion_light.yaml").is_empty());
    assert_eq!(h.states.get("automation.bp_light").unwrap().state, "on");
}

#[tokio::test]
async fn device_trigger_condition_and_action_run() {
    let (h, _d) = hub();
    for e in ["light.lamp", "light.night"] {
        h.services.set_owner(e, virtual_owner("t"));
        h.set_state(e, "off", Default::default(), Context::new());
    }
    let motion = json!({"device_class": "motion"}).as_object().cloned().unwrap();
    h.set_state("binary_sensor.hall", "off", motion.clone(), Context::new());
    h.set_state("event.remote", "unknown", json!({"event_types": ["press", "hold"]}).as_object().cloned().unwrap(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let a: Automation = serde_json::from_value(json!({
        "alias": "Hall motion",
        "triggers": [{"trigger": "device", "device_id": "d1", "domain": "binary_sensor", "entity_id": "binary_sensor.hall", "type": "motion"}],
        "conditions": [{"condition": "device", "device_id": "d2", "domain": "light", "entity_id": "light.night", "type": "is_off"}],
        "actions": [{"device_id": "d2", "domain": "light", "entity_id": "light.lamp", "type": "turn_on", "brightness_pct": 30}]
    }))
    .unwrap();
    eng.save(a).unwrap();
    let b: Automation = serde_json::from_value(json!({
        "alias": "Remote press",
        "triggers": [{"trigger": "device", "device_id": "d3", "domain": "event", "entity_id": "event.remote", "type": "event", "subtype": "press"}],
        "actions": [{"device_id": "d2", "domain": "light", "entity_id": "light.night", "type": "toggle"}]
    }))
    .unwrap();
    eng.save(b).unwrap();
    h.set_state("binary_sensor.hall", "on", motion, Context::new());
    assert!(wait_for(|| h.states.is_state("light.lamp", "on")).await, "{:?}", eng.traces("hall_motion"));
    // A "hold" does not fire the press trigger; each new press does, even the same type twice.
    let ev = |t: &str, at: &str| json!({"event_types": ["press", "hold"], "event_type": t, "ts": at}).as_object().cloned().unwrap();
    h.set_state("event.remote", "2026-12-09T10:00:00Z", ev("hold", "1"), Context::new());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(h.states.is_state("light.night", "off"));
    h.set_state("event.remote", "2026-12-09T10:00:01Z", ev("press", "2"), Context::new());
    assert!(wait_for(|| h.states.is_state("light.night", "on")).await);
    h.set_state("event.remote", "2026-12-09T10:00:02Z", ev("press", "3"), Context::new());
    assert!(wait_for(|| h.states.is_state("light.night", "off")).await);
    // Invalid device steps are refused on save.
    let bad: Automation = serde_json::from_value(json!({"alias": "Bad", "triggers": [{"trigger": "device", "device_id": "d1", "domain": "binary_sensor", "entity_id": "binary_sensor.hall", "type": "explodes"}], "actions": []})).unwrap();
    assert!(eng.save(bad).is_err());
}

#[tokio::test]
async fn calendar_trigger_fires_with_offset() {
    let (h, _d) = hub();
    h.services.set_owner("light.l", virtual_owner("t"));
    h.set_state("light.l", "off", Default::default(), Context::new());
    let mut ctx = crate::integrations::SetupCtx::new(
        h.clone(),
        crate::integrations::ConfigEntry {
            entry_id: "c".into(),
            domain: "local_calendar".into(),
            title: "Home".into(),
            options: json!({"name": "Home"}).as_object().cloned().unwrap(),
            enabled: true,
        },
    );
    use crate::integrations::Integration as _;
    crate::integrations::calendar::local::LocalCalendar.setup(&mut ctx).await.unwrap();
    // Event starts in 3 s; the trigger fires 2 s before (offset -2 s).
    let start = Utc::now() + chrono::Duration::seconds(3);
    let data = json!({"entity_id": "calendar.home", "summary": "Guests", "start_date_time": start.to_rfc3339(), "end_date_time": (start + chrono::Duration::hours(1)).to_rfc3339()});
    h.call_service("calendar", "create_event", Default::default(), data.as_object().cloned().unwrap(), Context::new()).await.unwrap();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let a: Automation = serde_json::from_value(json!({
        "alias": "Before guests",
        "triggers": [{"trigger": "calendar", "entity_id": "calendar.home", "event": "start", "offset": "-00:00:02"}],
        "actions": [{"action": "light.turn_on", "target": {"entity_id": "light.l"}, "data": {"brightness": "{{ trigger.calendar_event.summary | length }}"}}]
    }))
    .unwrap();
    eng.save(a).unwrap();
    assert!(!h.states.is_state("light.l", "on"));
    assert!(wait_for(|| h.states.is_state("light.l", "on")).await, "calendar trigger should fire: {:?}", eng.traces("before_guests"));
    assert!(Utc::now() < start, "fired before the start (offset)");
    assert_eq!(h.states.get("light.l").unwrap().attributes["brightness"], json!(6));
    drop(ctx);
}

#[tokio::test]
async fn state_trigger_runs_actions_and_records_trace() {
    let (h, _d) = hub();
    h.services.set_owner("light.l", virtual_owner("t"));
    h.set_state("light.l", "off", Default::default(), Context::new());
    h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let a: Automation = serde_json::from_value(json!({
        "alias": "Motion light",
        "trigger": [{"platform": "state", "entity_id": "binary_sensor.m", "to": "on"}],
        "condition": [{"condition": "state", "entity_id": "light.l", "state": "off"}],
        "action": [
            {"service": "light.turn_on", "target": {"entity_id": "light.l"}, "data": {"brightness": "{{ 40 + 60 }}"}},
            {"choose": [{"conditions": ["{{ trigger.to_state.state == 'on' }}"], "sequence": [{"event": "chosen"}]}]}
        ]
    }))
    .unwrap();
    let saved = eng.save(a).unwrap();
    assert_eq!(saved.id, "motion_light");
    assert!(h.states.get("automation.motion_light").is_some());
    h.set_state("binary_sensor.m", "on", Default::default(), Context::new());
    assert!(wait_for(|| h.states.is_state("light.l", "on")).await, "light should turn on: {:?}", eng.traces("motion_light"));
    assert_eq!(h.states.get("light.l").unwrap().attributes["brightness"], json!(100));
    assert!(wait_for(|| eng.traces("motion_light").first().is_some_and(|t| t.outcome == "finished")).await);
    let t = &eng.traces("motion_light")[0];
    assert!(t.steps.iter().any(|s| s.path == "action/1" && s.result["choice"] == json!(0)), "choose branch recorded: {:?}", t.steps);
    // Condition now false (light on) → no second run.
    h.set_state("binary_sensor.m", "off", Default::default(), Context::new());
    h.set_state("binary_sensor.m", "on", Default::default(), Context::new());
    assert!(wait_for(|| eng.traces("motion_light").first().is_some_and(|t| t.outcome == "conditions_failed")).await);
}

#[tokio::test]
async fn numeric_state_fires_on_crossing_only() {
    let (h, _d) = hub();
    h.set_state("sensor.t", "20", Default::default(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save(
        serde_json::from_value(json!({
            "id": "hot", "mode": "parallel",
            "trigger": {"platform": "numeric_state", "entity_id": "sensor.t", "above": 25},
            "action": {"service": "counter_test.inc"}
        }))
        .unwrap(),
    )
    .unwrap();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h2 = hits.clone();
    h.register_service(
        "counter_test",
        "inc",
        "",
        "",
        json!({}),
        Arc::new(move |_h, _c| {
            let h2 = h2.clone();
            Box::pin(async move {
                h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Value::Null)
            })
        }),
    );
    for v in ["26", "27", "24", "30"] {
        h.set_state("sensor.t", v, Default::default(), Context::new());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(wait_for(|| hits.load(std::sync::atomic::Ordering::SeqCst) == 2).await, "got {}", hits.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn scene_apply_and_script_run() {
    let (h, _d) = hub();
    for e in ["light.a", "switch.b"] {
        h.services.set_owner(e, virtual_owner("t"));
        h.set_state(e, "off", Default::default(), Context::new());
    }
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save_scene(serde_json::from_value(json!({"name": "Movie", "entities": {"light.a": {"state": "on", "brightness": 50}, "switch.b": "on"}})).unwrap())
        .unwrap();
    eng.save_script(
        serde_json::from_value(json!({"alias": "Movie time", "sequence": [{"scene": "scene.movie"}, {"variables": {"response": "{{ 'ok' }}"}}]})).unwrap(),
    )
    .unwrap();
    let r = h.call_service("script", "movie_time", Target::default(), Map::new(), Context::new()).await.unwrap();
    assert_eq!(r.response, json!("ok"));
    assert!(h.states.is_state("light.a", "on") && h.states.is_state("switch.b", "on"));
    assert_eq!(h.states.get("light.a").unwrap().attributes["brightness"], json!(50));
}

#[tokio::test]
async fn trace_records_inputs_and_changed_variables() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save_script(
        serde_json::from_value(json!({"alias": "Echo", "fields": {"minutes": {"selector": {"number": {}}}}, "sequence": [
            {"variables": {"double": "{{ minutes * 2 }}"}},
            {"if": [{"condition": "template", "value_template": "{{ true }}"}], "then": [{"variables": {"inner": "x"}}]}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let mut data = Map::new();
    data.insert("minutes".into(), json!(5));
    h.call_service("script", "echo", Target::default(), data, Context::new()).await.unwrap();
    let t = &eng.traces("script.echo")[0];
    assert_eq!(t.variables["minutes"], json!(5));
    let changed = |path: &str| t.steps.iter().find(|s| s.path == path).and_then(|s| s.changed.clone());
    assert_eq!(changed("sequence/0").unwrap()["double"], json!(10));
    assert_eq!(changed("sequence/1/then/0").unwrap()["inner"], json!("x"));
    assert!(changed("sequence/1").is_none(), "blocks leave changes to their children");
}

#[tokio::test]
async fn stop_returns_response_variable() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save_script(
        serde_json::from_value(json!({"alias": "Answer", "sequence": [
            {"variables": {"result": {"value": "{{ 6 * 7 }}"}}},
            {"if": [{"condition": "template", "value_template": "{{ true }}"}], "then": [{"stop": "done", "response_variable": "result"}]},
            {"variables": {"result": "never"}}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let r = h.call_service("script", "answer", Target::default(), Map::new(), Context::new()).await.unwrap();
    assert_eq!(r.response["value"], json!(42));
}

#[tokio::test]
async fn single_mode_skips_while_running_restart_replaces() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save(serde_json::from_value(json!({"id": "slow", "trigger": {"platform": "event", "event_type": "go"}, "action": [{"delay": 0.2}]})).unwrap()).unwrap();
    h.bus.fire(Event::new("go", json!({}), Context::new()));
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.bus.fire(Event::new("go", json!({}), Context::new()));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(eng.traces("slow").len(), 1, "single mode must drop the overlapping run");
}

#[tokio::test]
async fn editing_an_automation_cancels_its_pending_for_timer() {
    let (h, _d) = hub();
    h.set_state("binary_sensor.door", "off", Default::default(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let def = |entity: &str| -> Automation {
        serde_json::from_value(
            json!({"id": "open_long", "trigger": {"platform": "state", "entity_id": entity, "to": "on", "for": 0.3}, "action": [{"event": "open_long_fired"}]}),
        )
        .unwrap()
    };
    eng.save(def("binary_sensor.door")).unwrap();
    let mut rx = h.bus.subscribe();
    h.set_state("binary_sensor.door", "on", Default::default(), Context::new());
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Edited while the 0.3 s `for:` is pending: the old timer must not fire it.
    eng.save(def("binary_sensor.window")).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(eng.traces("open_long").is_empty(), "old for: timer triggered the edited automation");
    assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|e| e.event_type == "open_long_fired"));
    // Still works for the new trigger.
    h.set_state("binary_sensor.window", "on", Default::default(), Context::new());
    assert!(wait_for(|| eng.traces("open_long").len() == 1).await);
}

#[tokio::test]
async fn queued_and_parallel_runs_are_capped_by_max() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save(serde_json::from_value(json!({"id": "par", "mode": "parallel", "max": 2, "max_exceeded": "silent", "trigger": {"platform": "event", "event_type": "go"}, "action": [{"delay": 0.3}]})).unwrap()).unwrap();
    eng.save(
        serde_json::from_value(
            json!({"id": "q", "mode": "queued", "max": 3, "trigger": {"platform": "event", "event_type": "go"}, "action": [{"delay": 0.05}]}),
        )
        .unwrap(),
    )
    .unwrap();
    for _ in 0..6 {
        h.bus.fire(Event::new("go", json!({}), Context::new()));
    }
    assert!(wait_for(|| eng.traces("q").len() == 3 && eng.traces("q").iter().all(|t| t.outcome == "finished")).await, "queued: {}", eng.traces("q").len());
    assert!(wait_for(|| eng.traces("par").len() == 2 && eng.traces("par").iter().all(|t| t.outcome == "finished")).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(eng.traces("par").len(), 2, "parallel max 2");
    assert_eq!(eng.traces("q").len(), 3, "queued max 3 (running + waiting)");
    // Default max (10) and HA YAML round trip.
    let a: Automation = serde_json::from_value(json!({"mode": "queued", "trigger": {"platform": "event", "event_type": "x"}})).unwrap();
    assert_eq!(a.max_runs(), DEFAULT_MAX_RUNS as usize);
    assert!(serde_json::to_value(&a).unwrap().get("max").is_none());
    let mut bad = a.clone();
    bad.max = Some(0);
    assert!(validate(&bad).is_err());
    bad.max = Some(1);
    bad.max_exceeded = Some("loud".into());
    assert!(validate(&bad).is_err());
}

/// Log lines written while `f` runs on this thread.
#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuf {
    fn capture(&self) -> tracing::subscriber::DefaultGuard {
        let w = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::DEBUG).with_writer(move || w.clone()).finish(),
        )
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock()).into_owned()
    }
}

fn script(eng: &Engine, v: Value) {
    eng.save_script(serde_json::from_value(v).unwrap()).unwrap();
}

fn var(n: i64) -> Map<String, Value> {
    Map::from_iter([("n".to_owned(), json!(n))])
}

#[tokio::test]
async fn script_single_mode_ignores_and_logs_second_call() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    script(&eng, json!({"id": "one", "alias": "One", "sequence": [{"delay": 0.2}]}));
    let logs = LogBuf::default();
    let _g = logs.capture();
    eng.run_script("one", var(1), Context::new(), false).await.unwrap();
    assert!(wait_for(|| h.states.is_state("script.one", "on")).await);
    // Second call while running: ignored (returns at once), logged at warning.
    let r = h.call_service("script", "one", Target::default(), Map::new(), Context::new()).await.unwrap();
    assert!(r.response.is_null());
    assert!(logs.text().contains("WARN") && logs.text().contains("script one (One): already running (single mode), call ignored"), "{}", logs.text());
    assert!(wait_for(|| h.states.is_state("script.one", "off")).await);
    let t = eng.traces("script.one");
    assert_eq!(t.len(), 1, "only the first call ran");
    assert_eq!(t[0].variables["n"], json!(1));
    // max_exceeded: silent → not logged.
    script(&eng, json!({"id": "quiet", "max_exceeded": "silent", "sequence": [{"delay": 0.2}]}));
    eng.run_script("quiet", Map::new(), Context::new(), false).await.unwrap();
    eng.run_script("quiet", Map::new(), Context::new(), false).await.unwrap();
    assert!(!logs.text().contains("script quiet"), "{}", logs.text());
}

#[tokio::test]
async fn script_restart_mode_stops_the_running_call() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    script(&eng, json!({"id": "re", "mode": "restart", "sequence": [{"delay": 0.3}, {"variables": {"response": "{{ n }}"}}]}));
    let e2 = eng.clone();
    let first = tokio::spawn(async move { e2.run_script("re", var(1), Context::new(), true).await });
    assert!(wait_for(|| h.states.is_state("script.re", "on")).await);
    let second = eng.run_script("re", var(2), Context::new(), true).await.unwrap();
    assert_eq!(second, json!(2));
    assert_eq!(first.await.unwrap().unwrap(), Value::Null, "restarted caller gets null");
    let t = eng.traces("script.re");
    assert_eq!(t.len(), 2);
    assert!(t[0].finished.is_some() && t[0].variables["n"] == json!(2));
    assert!(t[1].finished.is_none(), "first run was stopped");
    assert!(wait_for(|| h.states.is_state("script.re", "off")).await);
}

#[tokio::test]
async fn script_queued_mode_runs_in_order_up_to_max() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    script(&eng, json!({"id": "q", "mode": "queued", "max": 3, "sequence": [{"delay": 0.05}]}));
    let logs = LogBuf::default();
    let _g = logs.capture();
    for n in 1..=5 {
        eng.run_script("q", var(n), Context::new(), false).await.unwrap();
    }
    assert!(logs.text().contains("script q (q): already running 3 times (max), call ignored"), "{}", logs.text());
    assert!(wait_for(|| eng.traces("script.q").len() == 3 && eng.traces("script.q").iter().all(|t| t.finished.is_some())).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut order: Vec<Value> = eng.traces("script.q").into_iter().map(|t| t.variables["n"].clone()).collect();
    order.reverse();
    assert_eq!(order, vec![json!(1), json!(2), json!(3)], "one at a time, in call order; 4 and 5 dropped");
    // Each run started after the previous one finished.
    let t = eng.traces("script.q");
    assert!(t.windows(2).all(|w| w[0].started >= w[1].finished.unwrap()), "queued runs overlap");
    assert!(h.states.is_state("script.q", "off"));
}

#[tokio::test]
async fn script_parallel_mode_caps_runs_and_turn_off_stops_them() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    script(&eng, json!({"id": "par", "mode": "parallel", "max": 2, "sequence": [{"delay": 0.2}]}));
    for n in 1..=4 {
        eng.run_script("par", var(n), Context::new(), false).await.unwrap();
    }
    assert!(wait_for(|| eng.traces("script.par").len() == 2 && eng.traces("script.par").iter().all(|t| t.finished.is_some())).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(eng.traces("script.par").len(), 2, "parallel max 2");
    assert!(h.states.is_state("script.par", "off"), "off once the last parallel run ends");
    // Default max (10) for parallel; script.turn_off stops every run (running and queued).
    script(&eng, json!({"id": "long", "mode": "queued", "sequence": [{"delay": 5}]}));
    for n in 1..=3 {
        eng.run_script("long", var(n), Context::new(), false).await.unwrap();
    }
    assert!(wait_for(|| h.states.is_state("script.long", "on")).await);
    h.call_service("script", "turn_off", Target::entities(["script.long".to_owned()]), Map::new(), Context::new()).await.unwrap();
    assert!(h.states.is_state("script.long", "off"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(eng.traces("script.long").len(), 1, "queued runs were dropped too");
    assert!(eng.traces("script.long")[0].finished.is_none());
    // Max validation is shared with automations.
    assert!(eng.save_script(serde_json::from_value(json!({"id": "bad", "max": 0, "sequence": []})).unwrap()).is_err());
    assert!(eng.save_script(serde_json::from_value(json!({"id": "bad", "max_exceeded": "loud", "sequence": []})).unwrap()).is_err());
    let sc: Script = serde_json::from_value(json!({"mode": "queued"})).unwrap();
    assert_eq!(sc.max_runs(), DEFAULT_MAX_RUNS as usize);
}

#[test]
fn admit_follows_run_modes() {
    let mut stopped = vec![];
    let mut runs = vec![1, 2];
    assert_eq!(admit(&Mode::Single, 10, &mut runs, |r| stopped.push(r)), Admit::Busy);
    assert_eq!(admit(&Mode::Single, 10, &mut Vec::<i32>::new(), |_| {}), Admit::Run);
    assert_eq!(admit(&Mode::Parallel, 2, &mut runs, |_| {}), Admit::Full);
    assert_eq!(admit(&Mode::Queued, 3, &mut runs, |_| {}), Admit::Run);
    assert_eq!(admit(&Mode::Restart, 1, &mut runs, |r| stopped.push(r)), Admit::Run);
    assert!(runs.is_empty());
    assert_eq!(stopped, vec![1, 2]);
}

#[test]
fn time_pattern_never_repeats_the_second_it_fired() {
    let tz = chrono_tz::UTC;
    let (h, m, s) = (Pattern::Any, Pattern::Every(5), Pattern::Exact(0));
    let p = (&h, &m, &s);
    let at = |hh: u32, mm: u32, ss: u32, ms: u32| Utc.with_ymd_and_hms(2026, 12, 9, hh, mm, ss).unwrap() + chrono::Duration::milliseconds(ms as i64);
    assert_eq!(next_pattern_match(p, tz, at(12, 0, 0, 0)), Some(at(12, 5, 0, 0)));
    // Woken a little early by clock slew (wall clock still at 11:59:59.9):
    // searching from the fired second instead of `now` cannot return it again.
    let fired = at(12, 0, 0, 0);
    let now = at(11, 59, 59, 900);
    assert_eq!(next_pattern_match(p, tz, now), Some(fired), "naive search repeats");
    assert_eq!(next_pattern_match(p, tz, fired.max(now)), Some(at(12, 5, 0, 0)));
    // Nothing within 25 h.
    assert_eq!(next_pattern_match((&Pattern::Exact(30), &m, &s), tz, now), None);
}

#[test]
fn time_trigger_in_the_spring_forward_gap_fires_after_it() {
    let tz: chrono_tz::Tz = "Europe/Berlin".parse().unwrap();
    let t = |h: u32, m: u32| chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap();
    let utc = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
    // 2026-03-29: 02:00 → 03:00 local. 02:30 does not exist: fire at 03:00 (01:00 UTC).
    let gap = chrono::NaiveDate::from_ymd_opt(2026, 3, 29).unwrap().and_time(t(2, 30));
    assert_eq!(local_instant(tz, gap), Some(utc("2026-03-29T01:00:00Z")));
    assert_eq!(next_time_at(t(2, 30), tz, utc("2026-03-28T12:00:00Z"), None), Some(utc("2026-03-29T01:00:00Z")), "the day is not skipped");
    // …and the next day at 02:30 again.
    assert_eq!(next_time_at(t(2, 30), tz, utc("2026-03-29T01:00:00Z"), Some(utc("2026-03-29T01:00:00Z"))), Some(utc("2026-03-30T00:30:00Z")));
    // 2026-10-25: 03:00 → 02:00 local. 02:30 happens twice: the first one.
    assert_eq!(next_time_at(t(2, 30), tz, utc("2026-10-24T12:00:00Z"), None), Some(utc("2026-10-25T00:30:00Z")));
    // Woken a few ms early (wall clock behind the timer): the instant fired is not returned again.
    let fired = utc("2026-12-09T07:00:00Z");
    let early = fired - chrono::Duration::milliseconds(3);
    assert_eq!(next_time_at(t(8, 0), tz, early, None), Some(fired), "naive search repeats");
    assert_eq!(next_time_at(t(8, 0), tz, early, Some(fired)), Some(utc("2026-12-10T07:00:00Z")));
}

#[tokio::test]
async fn mqtt_trigger_topics_are_released_on_edit_disable_delete_and_abort() {
    use crate::integrations::mqtt::trigger_topics;
    let has = |t: &str| trigger_topics().iter().any(|x| x == t);
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let auto = |topic: &str, enabled: bool| -> Automation {
        serde_json::from_value(json!({"id": "mq_topics", "alias": "MQ", "enabled": enabled, "triggers": [{"trigger": "mqtt", "topic": topic}], "actions": []}))
            .unwrap()
    };
    eng.save(auto("test/release/a", true)).unwrap();
    assert!(has("test/release/a"));
    // Edit to another topic: the old one goes.
    eng.save(auto("test/release/b", true)).unwrap();
    assert!(!has("test/release/a") && has("test/release/b"));
    // Saving the same one again keeps exactly one subscription (released on delete below).
    eng.save(auto("test/release/b", true)).unwrap();
    eng.set_enabled("mq_topics", false).unwrap();
    assert!(!has("test/release/b"), "disabled");
    eng.set_enabled("mq_topics", true).unwrap();
    assert!(has("test/release/b"));
    eng.delete("mq_topics").unwrap();
    assert!(!has("test/release/b"), "deleted");

    // A run aborted inside wait_for_trigger releases its topic too.
    let a: Automation = serde_json::from_value(json!({"id": "mq_wait", "alias": "Wait", "triggers": [{"trigger": "event", "event_type": "go_wait"}],
        "actions": [{"wait_for_trigger": [{"trigger": "mqtt", "topic": "test/release/wait"}]}]}))
    .unwrap();
    eng.save(a).unwrap();
    eng.trigger("mq_wait", json!({}), Context::new(), false);
    assert!(wait_for(|| has("test/release/wait")).await);
    eng.delete("mq_wait").unwrap();
    assert!(wait_for(|| !has("test/release/wait")).await, "aborted wait leaks its topic");
}

#[tokio::test]
async fn nested_action_shapes_run() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let mut rx = h.bus.subscribe();
    eng.save(
        serde_json::from_value(json!({
            "id": "shapes", "trigger": {"platform": "event", "event_type": "go"},
            "action": [
                {"if": [{"condition": "template", "value_template": "{{ false }}"}], "then": [{"event": "then"}], "else": [{"event": "else"}]},
                {"parallel": [{"event": "p1"}, {"sequence": [{"delay": {"milliseconds": 20}}, {"event": "p2"}]}]},
                {"repeat": {"count": 2, "sequence": [{"event": "rep"}]}},
                {"choose": [{"conditions": ["{{ false }}"], "sequence": [{"event": "nope"}]}], "default": [{"event": "dflt"}]},
                {"variables": {"x": "{{ 2 * 3 }}"}},
                {"event": "var", "event_data": {"x": "{{ x }}"}},
                {"stop": "done"},
                {"event": "never"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    eng.trigger("shapes", json!({}), Context::new(), false);
    assert!(wait_for(|| eng.traces("shapes").first().is_some_and(|t| t.outcome != "running" && !t.outcome.is_empty())).await);
    let t = &eng.traces("shapes")[0];
    assert_eq!(t.outcome, "stopped", "{:?}", t.error);
    let mut seen = vec![];
    let mut var_data = Value::Null;
    while let Ok(ev) = rx.try_recv() {
        if ev.event_type == "var" {
            var_data = ev.data.to_value();
        }
        seen.push(ev.event_type.clone());
    }
    assert_eq!(var_data["x"], json!(6), "variables rendered into event data");
    for want in ["else", "p1", "p2", "rep", "dflt", "var"] {
        assert!(seen.iter().any(|e| e == want), "missing {want} in {seen:?}");
    }
    assert_eq!(seen.iter().filter(|e| *e == "rep").count(), 2);
    assert!(!seen.iter().any(|e| e == "then" || e == "nope" || e == "never"), "{seen:?}");
    // Validation recurses into nested branches.
    let bad: Automation =
        serde_json::from_value(json!({"id": "bad", "trigger": {"platform": "event", "event_type": "x"}, "action": [{"if": [], "then": [{"bogus": 1}]}]}))
            .unwrap();
    assert!(eng.save(bad).is_err());
}

#[tokio::test]
async fn wait_for_trigger_waits_and_times_out() {
    let (h, _d) = hub();
    h.set_state("binary_sensor.door", "off", Default::default(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let mut rx = h.bus.subscribe();
    eng.save(
        serde_json::from_value(json!({
            "id": "w", "mode": "parallel", "trigger": {"platform": "event", "event_type": "go"},
            "action": [
                {"wait_for_trigger": [{"platform": "state", "entity_id": "binary_sensor.door", "to": "on"}], "timeout": 2},
                {"event": "after", "event_data": {"to": "{{ wait.trigger.to_state.state if wait.trigger else 'timeout' }}"}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    eng.trigger("w", json!({}), Context::new(), false);
    tokio::time::sleep(Duration::from_millis(100)).await;
    h.set_state("binary_sensor.door", "on", Default::default(), Context::new());
    let got = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let ev = rx.recv().await.unwrap();
            if ev.event_type == "after" {
                return ev.data["to"].clone();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got, json!("on"));
    // Timeout path.
    eng.save(serde_json::from_value(json!({
        "id": "w2", "trigger": {"platform": "event", "event_type": "go"},
        "action": [{"wait_for_trigger": {"platform": "event", "event_type": "never"}, "timeout": {"milliseconds": 100}, "continue_on_timeout": false}, {"event": "unreachable"}]
    })).unwrap())
    .unwrap();
    eng.trigger("w2", json!({}), Context::new(), false);
    assert!(wait_for(|| eng.traces("w2").first().is_some_and(|t| t.outcome == "stopped")).await);
}

async fn next_event(rx: &mut tokio::sync::broadcast::Receiver<Arc<Event>>, kind: &str) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let ev = rx.recv().await.ok()?;
            if ev.event_type == kind {
                return Some(ev.data.to_value());
            }
        }
    })
    .await
    .ok()
    .flatten()
}

fn attrs(v: Value) -> crate::core::Attributes {
    v.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn zone_trigger_enter_leave_by_state_and_gps() {
    let (h, _d) = hub();
    h.set_state("zone.home", "0", attrs(json!({"friendly_name": "Home", "latitude": 52.0, "longitude": 4.0, "radius": 100})), Context::new());
    h.set_state("zone.work", "0", attrs(json!({"friendly_name": "Work", "latitude": 52.1, "longitude": 4.1, "radius": 200})), Context::new());
    h.set_state("person.anna", "not_home", Default::default(), Context::new());
    h.set_state("device_tracker.phone", "not_home", attrs(json!({"latitude": 52.2, "longitude": 4.2, "gps_accuracy": 10})), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    let hit = json!({"event": "hit", "event_data": {"who": "{{ trigger.entity_id }}", "ev": "{{ trigger.event }}", "zone": "{{ trigger.zone.entity_id }}"}});
    eng.save(serde_json::from_value(json!({"id": "home_enter", "mode": "parallel", "trigger": {"trigger": "zone", "entity_id": ["person.anna"], "zone": "zone.home", "event": "enter"}, "action": [hit]})).unwrap()).unwrap();
    eng.save(serde_json::from_value(json!({"id": "home_leave", "mode": "parallel", "trigger": {"trigger": "zone", "entity_id": "person.anna", "zone": "zone.home", "event": "leave"}, "action": [hit]})).unwrap()).unwrap();
    eng.save(serde_json::from_value(json!({"id": "work_enter", "mode": "parallel", "trigger": {"platform": "zone", "entity_id": "device_tracker.phone", "zone": "zone.work"}, "action": [hit]})).unwrap()).unwrap();
    let mut rx = h.bus.subscribe();
    // No GPS: the state names the zone.
    h.set_state("person.anna", "home", Default::default(), Context::new());
    assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"who": "person.anna", "ev": "enter", "zone": "zone.home"})));
    h.set_state("person.anna", "Work", Default::default(), Context::new());
    assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"who": "person.anna", "ev": "leave", "zone": "zone.home"})));
    // GPS: ~50 m from the work zone centre, state not updated yet.
    h.set_state("device_tracker.phone", "not_home", attrs(json!({"latitude": 52.1004, "longitude": 4.1, "gps_accuracy": 10})), Context::new());
    assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"who": "device_tracker.phone", "ev": "enter", "zone": "zone.work"})));
    // Moving inside the zone does not fire again.
    h.set_state("device_tracker.phone", "Work", attrs(json!({"latitude": 52.1001, "longitude": 4.1, "gps_accuracy": 10})), Context::new());
    assert_eq!(next_event(&mut rx, "hit").await, None);
    assert!(parse_trigger(&json!({"trigger": "zone", "entity_id": "person.a", "zone": "home"})).is_err());
    assert!(parse_trigger(&json!({"trigger": "zone", "entity_id": "person.a", "zone": "zone.home", "event": "arrive"})).is_err());
}

#[tokio::test]
async fn tag_trigger_matches_tag_and_device() {
    let (h, _d) = hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save(serde_json::from_value(json!({"id": "tag_any", "mode": "parallel", "trigger": {"trigger": "tag", "tag_id": ["abc", "def"]}, "action": {"event": "hit", "event_data": {"t": "{{ trigger.tag_id }}", "d": "{{ trigger.device_id }}"}}})).unwrap()).unwrap();
    eng.save(
        serde_json::from_value(
            json!({"id": "tag_dev", "mode": "parallel", "trigger": {"trigger": "tag", "tag_id": "xyz", "device_id": "phone1"}, "action": {"event": "hit_dev"}}),
        )
        .unwrap(),
    )
    .unwrap();
    let mut rx = h.bus.subscribe();
    let scan = |tag: &str, dev: &str| h.bus.fire(Event::new(EVENT_TAG_SCANNED, json!({"tag_id": tag, "device_id": dev}), Context::new()));
    scan("nope", "phone1");
    scan("def", "phone2");
    assert_eq!(next_event(&mut rx, "hit").await, Some(json!({"t": "def", "d": "phone2"})));
    let mut rx = h.bus.subscribe();
    scan("xyz", "phone2");
    assert_eq!(next_event(&mut rx, "hit_dev").await, None, "other device");
    scan("xyz", "phone1");
    assert!(next_event(&mut rx, "hit_dev").await.is_some());
    assert!(parse_trigger(&json!({"trigger": "tag"})).is_err());
}

#[tokio::test]
async fn conversation_trigger_runs_and_answers() {
    let (h, _d) = hub();
    h.services.set_owner("light.party", virtual_owner("t"));
    h.set_state("light.party", "off", Default::default(), Context::new());
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    eng.save(serde_json::from_value(json!({
        "id": "party", "trigger": {"trigger": "conversation", "command": ["turn on the party", "[it's ]party time"]},
        "action": [{"action": "light.turn_on", "target": {"entity_id": "light.party"}}, {"set_conversation_response": "Let's party, {{ trigger.sentence | lower }}"}]
    })).unwrap()).unwrap();
    eng.save(
        serde_json::from_value(json!({
            "id": "music", "trigger": {"trigger": "conversation", "command": "play {album} by {artist}"},
            "action": [{"set_conversation_response": "Playing {{ trigger.slots.album }} by {{ trigger.slots.artist }}"}]
        }))
        .unwrap(),
    )
    .unwrap();
    eng.save(
        serde_json::from_value(json!({"id": "quiet", "trigger": {"trigger": "conversation", "command": "(be|stay) quiet"}, "action": [{"event": "shh"}]}))
            .unwrap(),
    )
    .unwrap();
    eng.save(serde_json::from_value(json!({"id": "off", "enabled": false, "trigger": {"trigger": "conversation", "command": "disabled one"}, "action": [{"set_conversation_response": "no"}]})).unwrap()).unwrap();

    let (reply, ran) = eng.handle_sentence("It's party time!", Context::new(), None).await.unwrap();
    assert_eq!(reply, "Let's party, it's party time!");
    assert_eq!(ran, vec!["automation.party"]);
    assert!(h.states.is_state("light.party", "on"));
    assert_eq!(eng.traces("party")[0].conversation_response, Some(json!("Let's party, it's party time!")));
    let (reply, _) = eng.handle_sentence("play Abbey Road by The Beatles", Context::new(), None).await.unwrap();
    assert_eq!(reply, "Playing Abbey Road by The Beatles");
    // No set_conversation_response → "Done".
    assert_eq!(eng.handle_sentence("stay quiet", Context::new(), None).await.unwrap().0, "Done");
    assert!(eng.handle_sentence("disabled one", Context::new(), None).await.is_none(), "disabled automations do not answer");
    assert!(eng.handle_sentence("what's the weather", Context::new(), None).await.is_none());
    let bad: Automation =
        serde_json::from_value(json!({"alias": "bad", "trigger": {"trigger": "conversation", "command": "(a|b"}, "action": {"event": "x"}})).unwrap();
    assert!(eng.save(bad).unwrap_err().to_string().contains("sentence"));
}
