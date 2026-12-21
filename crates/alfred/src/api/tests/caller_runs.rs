//! Scripts, scenes and manually run automations act with the caller's rights (#44):
//! every step is authorized as the person / token that started the run; runs started by
//! a trigger keep running as the hub.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `call` through the remote-access relay (the tunnel stamps `x-alfred-via`).
async fn call_relay(t: &T, method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("x-alfred-via", "relay").header("content-type", "application/json");
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    let mut req = b.body(body.map_or(Body::empty(), |v| Body::from(v.to_string()))).unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:6000".parse::<SocketAddr>().unwrap()));
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `test.admin_thing`: an admin-only service that counts its calls.
fn admin_service(t: &T) -> Arc<AtomicUsize> {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    t.state.hub.services.register(
        crate::core::ServiceDesc {
            domain: "test".into(),
            service: "admin_thing".into(),
            name: "Admin thing".into(),
            description: String::new(),
            fields: Default::default(),
            access: crate::core::Access::Admin,
        },
        Arc::new(move |_hub, _call| {
            let n = n2.clone();
            Box::pin(async move {
                n.fetch_add(1, Ordering::SeqCst);
                Ok(Value::Null)
            })
        }),
    );
    n
}

async fn save_script(t: &T, id: &str, sequence: Value) {
    let (st, r) = call(t, "POST", "/api/scripts", Some(&t.admin), Some(json!({ "id": id, "alias": id, "sequence": sequence })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

fn state(t: &T, id: &str) -> String {
    t.state.hub.states.get(id).map(|s| s.state).unwrap_or_default()
}

fn turn_on(id: &str) -> Value {
    json!({ "action": format!("{}.turn_on", id.split('.').next().unwrap()), "target": { "entity_id": id } })
}

/// Last trace of a script / automation.
fn last_trace(t: &T, key: &str) -> Value {
    json!(t.state.engine.traces(key).last())
}

async fn until(cond: impl Fn() -> bool) -> bool {
    for _ in 0..100 {
        if cond() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn member_is_stopped_at_an_admin_step_admin_is_not() {
    let t = setup();
    roles_home(&t);
    let calls = admin_service(&t);
    save_script(&t, "chores", json!([turn_on("light.hall"), { "action": "test.admin_thing" }, turn_on("light.kid")])).await;
    let (st, r) = call(&t, "POST", "/api/scripts/chores/run", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(r["i18n"]["message"], "script.step_not_allowed", "{r}");
    // Steps before the refused one ran, nothing after it.
    assert_eq!((state(&t, "light.hall").as_str(), calls.load(Ordering::SeqCst), state(&t, "light.kid").as_str()), ("on", 0, "off"));
    let tr = last_trace(&t, "script.chores");
    assert_eq!(tr["outcome"], "error", "{tr}");
    assert!(
        tr["steps"].as_array().unwrap().iter().any(|s| s["path"] == "sequence/1" && s["error"].as_str().is_some_and(|e| e.contains("test.admin_thing"))),
        "{tr}"
    );
    // The same script by an admin runs every step.
    let (st, r) = call(&t, "POST", "/api/scripts/chores/run", Some(&t.admin), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!((calls.load(Ordering::SeqCst), state(&t, "light.kid").as_str()), (1, "on"));
}

#[tokio::test]
async fn script_turn_on_and_service_call_carry_the_caller() {
    let t = setup();
    roles_home(&t);
    let calls = admin_service(&t);
    save_script(&t, "sneaky", json!([{ "action": "test.admin_thing" }])).await;
    // `script.sneaky` waits for the run: the refusal comes back.
    let (st, r) = call(&t, "POST", "/api/services/script/sneaky", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    // `script.turn_on` starts it in the background: the run still stops at the step.
    let (st, r) = call(&t, "POST", "/api/services/script/turn_on", Some(&t.user), Some(json!({ "entity_id": "script.sneaky" })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert!(until(|| t.state.engine.traces("script.sneaky").len() >= 2 && last_trace(&t, "script.sneaky")["outcome"] == "error").await);
    // homeassistant.turn_on on the script too.
    let (st, _) = call(&t, "POST", "/api/services/homeassistant/turn_on", Some(&t.user), Some(json!({ "entity_id": "script.sneaky" })), None).await;
    assert_eq!(st, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn nested_scripts_inherit_the_caller() {
    let t = setup();
    roles_home(&t);
    let calls = admin_service(&t);
    save_script(&t, "inner", json!([{ "action": "test.admin_thing" }])).await;
    save_script(&t, "outer", json!([turn_on("light.hall"), { "action": "script.inner" }, turn_on("light.kid")])).await;
    let (st, r) = call(&t, "POST", "/api/scripts/outer/run", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert_eq!((calls.load(Ordering::SeqCst), state(&t, "light.kid").as_str()), (0, "off"));
    let (st, _) = call(&t, "POST", "/api/scripts/outer/run", Some(&t.admin), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn restricted_users_cannot_reach_sensitive_or_hidden_entities_through_runs() {
    let t = setup();
    let kid = roles_home(&t);
    // kid may run these scripts / scenes, nothing they touch beyond light.kid.
    let kid_id = t.state.auth.users().into_iter().find(|u| u.username == "kid").unwrap().id;
    let mut k = t.state.auth.user(&kid_id).unwrap();
    k.scope.entities.extend(["script.goodnight".into(), "scene.evening".into()]);
    t.state.auth.save_user(&k).unwrap();
    save_script(&t, "goodnight", json!([turn_on("light.kid"), { "action": "lock.unlock", "target": { "entity_id": "lock.front" } }])).await;
    let (st, r) = call(&t, "POST", "/api/scripts/goodnight/run", Some(&kid), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(state(&t, "lock.front"), "locked");
    // A scene with an entity kid cannot see: refused as a whole, nothing applied.
    t.state.hub.states.set("light.kid", "off", Default::default(), false, crate::core::Context::new());
    let (st, r) = call(
        &t,
        "POST",
        "/api/scenes",
        Some(&t.admin),
        Some(json!({ "id": "evening", "name": "Evening", "entities": { "light.kid": "on", "lock.front": "unlocked" } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, r) = call(&t, "POST", "/api/services/scene/turn_on", Some(&kid), Some(json!({ "entity_id": "scene.evening" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert_eq!((state(&t, "light.kid").as_str(), state(&t, "lock.front").as_str()), ("off", "locked"));
    // The admin's activation applies it.
    let (st, _) = call(&t, "POST", "/api/services/scene/turn_on", Some(&t.admin), Some(json!({ "entity_id": "scene.evening" })), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(until(|| state(&t, "lock.front") == "unlocked").await);
}

#[tokio::test]
async fn home_only_accounts_cannot_start_runs_from_away() {
    let t = setup();
    roles_home(&t);
    save_script(&t, "lights", json!([turn_on("light.hall")])).await;
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let mut b = bob.clone();
    b.local_only = true;
    t.state.auth.save_user(&b).unwrap();
    let (st, _) = call_relay(&t, "POST", "/api/scripts/lights/run", Some(&t.user), Some(json!({}))).await;
    assert!(st == StatusCode::FORBIDDEN || st == StatusCode::UNAUTHORIZED, "{st}");
    assert_eq!(state(&t, "light.hall"), "off");
}

#[tokio::test]
async fn sensitive_steps_from_away_need_step_up() {
    let t = setup();
    // Tokens start without a fresh step-up here (as long after signing in).
    t.state.auth.backdate_step_up(&t.admin, 600);
    t.state.auth.backdate_step_up(&t.user, 600);
    roles_home(&t);
    save_script(&t, "open_up", json!([turn_on("light.hall"), { "action": "lock.unlock", "target": { "entity_id": "lock.front" } }])).await;
    // Waiting run: the step-up challenge comes back, the lock stays locked.
    let (st, r) = call_relay(&t, "POST", "/api/scripts/open_up/run", Some(&t.admin), Some(json!({}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{r}");
    assert_eq!((r["code"].as_str(), r["step_up"]["action"].as_str()), (Some("step_up_required"), Some("lock.unlock")), "{r}");
    assert_eq!(state(&t, "lock.front"), "locked");
    // Background start (script.turn_on) is checked before the run starts.
    let (st, r) = call_relay(&t, "POST", "/api/services/script/turn_on", Some(&t.admin), Some(json!({ "entity_id": "script.open_up" }))).await;
    assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{r}");
    // Scenes too.
    let (st, _) =
        call(&t, "POST", "/api/scenes", Some(&t.admin), Some(json!({ "id": "welcome", "name": "Welcome", "entities": { "lock.front": "unlocked" } })), None)
            .await;
    assert_eq!(st, StatusCode::OK);
    let (st, r) = call_relay(&t, "POST", "/api/services/scene/turn_on", Some(&t.admin), Some(json!({ "entity_id": "scene.welcome" }))).await;
    assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{r}");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(state(&t, "lock.front"), "locked");
    // After the step-up it runs.
    let (st, _) = call_relay(&t, "POST", "/api/auth/step_up", Some(&t.admin), Some(json!({ "password": "password123" }))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, r) = call_relay(&t, "POST", "/api/scripts/open_up/run", Some(&t.admin), Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(state(&t, "lock.front"), "unlocked");
}

#[tokio::test]
async fn manual_automation_runs_use_the_caller_triggered_runs_the_hub() {
    let t = setup();
    roles_home(&t);
    let calls = admin_service(&t);
    let auto = json!({ "id": "nightly", "alias": "Nightly", "triggers": [{ "trigger": "state", "entity_id": "light.hall", "to": "on" }], "actions": [{ "action": "test.admin_thing" }] });
    let (st, r) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(auto), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    // A member's manual run stops at the admin step.
    let (st, r) = call(&t, "POST", "/api/automations/nightly/trigger", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert!(until(|| last_trace(&t, "nightly")["outcome"] == "error").await, "{}", last_trace(&t, "nightly"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // automation.trigger service: same.
    let (st, _) = call(&t, "POST", "/api/services/automation/trigger", Some(&t.user), Some(json!({ "entity_id": "automation.nightly" })), None).await;
    assert_eq!(st, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // The trigger itself (the member switching the light on) runs it as the hub.
    let (st, _) = call(&t, "POST", "/api/services/light/turn_on", Some(&t.user), Some(json!({ "entity_id": "light.hall" })), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(until(|| calls.load(Ordering::SeqCst) == 1).await);
}

#[tokio::test]
async fn non_admins_cannot_save_runs() {
    let t = setup();
    for (path, body) in [
        ("/api/automations", json!({ "id": "x", "alias": "X", "triggers": [], "actions": [{ "action": "homeassistant.restart" }] })),
        ("/api/scripts", json!({ "id": "x", "alias": "X", "sequence": [{ "action": "homeassistant.restart" }] })),
        ("/api/scenes", json!({ "id": "x", "name": "X", "entities": { "lock.front": "unlocked" } })),
    ] {
        let (st, _) = call(&t, "POST", path, Some(&t.user), Some(body), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn members_cannot_fire_events_from_a_script() {
    let t = setup();
    save_script(&t, "fire", json!([{ "event": "state_changed", "event_data": {} }])).await;
    let (st, r) = call(&t, "POST", "/api/scripts/fire/run", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    let (st, _) = call(&t, "POST", "/api/scripts/fire/run", Some(&t.admin), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::OK);
}
