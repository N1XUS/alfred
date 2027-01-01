//! Access log, step-up from away, temporary access and security settings over HTTP.
//! "From away" is simulated the way the tunnel marks it: the `x-alfred-via` header.

use super::*;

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

fn user_id(t: &T, username: &str) -> String {
    t.state.auth.users().into_iter().find(|u| u.username == username).unwrap().id
}

fn entries(v: &Value) -> Vec<Value> {
    v["entries"].as_array().cloned().unwrap_or_default()
}

/// Every string value of the log entries except ids and times (a PIN's digits could
/// otherwise turn up in a ULID or timestamp by chance).
fn logged_text(v: &Value) -> String {
    entries(v)
        .iter()
        .flat_map(|e| e.as_object().cloned().unwrap_or_default())
        .filter(|(k, _)| k != "id" && k != "at" && k != "target_id" && k != "user_id")
        .filter_map(|(_, v)| v.as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(" | ")
}

#[tokio::test]
async fn access_log_records_sign_ins_links_tokens_and_denied_calls_without_secrets() {
    let t = setup();
    roles_home(&t);
    let bob = user_id(&t, "bob");
    let peer = Some("192.168.1.40:5000");
    let wrong_pw = "Wr0ngPasswordGuess";
    let (st, _) = call(&t, "POST", "/api/auth/login", None, Some(json!({ "username": "bob", "password": wrong_pw })), peer).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(&t, "POST", "/api/auth/login", None, Some(json!({ "username": "nobody-here", "password": wrong_pw })), peer).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, r) = call(&t, "POST", "/api/auth/login", None, Some(json!({ "username": "bob", "password": "password123" })), peer).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let session = r["token"].as_str().unwrap().to_owned();
    // Assistant access token (the value must never reach the log).
    let (st, r) = call(&t, "POST", "/api/mcp/tokens", Some(&t.admin), Some(json!({ "name": "Claude desktop", "scope": "control" })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let mcp_token = r["token"].as_str().unwrap().to_owned();
    // Guest link with a PIN; a wrong PIN, then the right one.
    let pin = "8642";
    let (st, r) = call(
        &t,
        "POST",
        "/api/guest_links",
        Some(&t.admin),
        Some(json!({ "name": "Plumber", "expires_at": (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339(), "pin": pin })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let code = r["code"].as_str().unwrap().to_owned();
    let (st, _) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code, "pin": "1111" })), peer).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, r) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code, "pin": pin })), peer).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let guest_token = r["token"].as_str().unwrap().to_owned();
    // A member's refused unlock and an admin's unlock.
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.user), Some(json!({ "entity_id": "lock.front" })), peer).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(json!({ "entity_id": "lock.front" })), peer).await;
    assert_eq!(st, StatusCode::OK);
    // Ordinary calls are not logged.
    let (st, _) = call(&t, "POST", "/api/services/light/turn_on", Some(&t.user), Some(json!({ "entity_id": "light.hall" })), peer).await;
    assert_eq!(st, StatusCode::OK);

    // Admins only.
    let (st, _) = call(&t, "GET", "/api/audit", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, all) = call(&t, "GET", "/api/audit?limit=200", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{all}");
    let list = entries(&all);
    let has = |kind: &str, outcome: &str, f: &dyn Fn(&Value) -> bool| list.iter().any(|e| e["kind"] == kind && e["outcome"] == outcome && f(e));
    assert!(has("sign_in", "failed", &|e| e["user"] == "Bob" && e["ip"] == "192.168.1.40" && e["source"] == "local"), "{all}");
    assert!(has("sign_in", "failed", &|e| e["user"].is_null()), "an unknown account name is not logged: {all}");
    assert!(has("sign_in", "ok", &|e| e["user_id"] == bob.as_str()), "{all}");
    assert!(has("token_create", "ok", &|e| e["target"] == "Claude desktop"), "{all}");
    assert!(has("guest_link_create", "ok", &|e| e["target"] == "Plumber" && e["action"].as_str().unwrap_or("").contains("PIN")), "{all}");
    assert!(has("guest_link_redeem", "failed", &|e| e["reason"] == "wrong PIN"), "{all}");
    assert!(has("guest_link_redeem", "ok", &|e| e["target"] == "Plumber"), "{all}");
    assert!(has("service_call", "denied", &|e| e["user"] == "Bob" && e["target"] == "lock.front" && e["action"] == "lock.unlock"), "{all}");
    assert!(has("service_call", "ok", &|e| e["target"] == "lock.front" && e["source"] == "local"), "{all}");
    assert!(!list.iter().any(|e| e["target"] == "light.hall"), "ordinary calls stay out of the log: {all}");
    // No secrets: passwords, tokens, the link code, the PIN.
    let text = logged_text(&all);
    let raw = all.to_string();
    for secret in [wrong_pw, "password123", session.as_str(), mcp_token.as_str(), code.as_str(), guest_token.as_str(), t.admin.as_str()] {
        assert!(!raw.contains(secret), "secret in log: {raw}");
    }
    assert!(!text.split(|c: char| !c.is_ascii_digit()).any(|w| w == pin), "PIN in log: {text}");

    // Filters and paging.
    let (_, denied) = call(&t, "GET", "/api/audit?outcome=denied", Some(&t.admin), None, None).await;
    assert!(!entries(&denied).is_empty() && entries(&denied).iter().all(|e| e["outcome"] == "denied"), "{denied}");
    let (_, mine) = call(&t, "GET", &format!("/api/audit?user_id={bob}&kind=sign_in,service_call"), Some(&t.admin), None, None).await;
    assert!(
        entries(&mine).len() >= 3 && entries(&mine).iter().all(|e| e["user_id"] == bob.as_str() && (e["kind"] == "sign_in" || e["kind"] == "service_call")),
        "{mine}"
    );
    let (_, p1) = call(&t, "GET", "/api/audit?limit=2", Some(&t.admin), None, None).await;
    let next = p1["next"].as_str().unwrap().to_owned();
    let (_, p2) = call(&t, "GET", &format!("/api/audit?limit=2&before={next}"), Some(&t.admin), None, None).await;
    let (a, b) = (entries(&p1), entries(&p2));
    assert_eq!((a.len(), b.len()), (2, 2));
    assert!(a[1]["id"].as_str() > b[0]["id"].as_str(), "newest first, pages don't overlap");
    assert_eq!(a[0]["id"], list[0]["id"]);
}

#[tokio::test]
async fn step_up_needed_for_unlock_from_away_not_at_home() {
    let t = setup();
    // Tokens start without a fresh step-up here (as long after signing in).
    t.state.auth.backdate_step_up(&t.admin, 600);
    t.state.auth.backdate_step_up(&t.user, 600);
    roles_home(&t);
    let unlock = json!({ "entity_id": "lock.front" });
    // At home: unchanged.
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(unlock.clone()), None).await;
    assert_eq!(st, StatusCode::OK);
    t.state.hub.states.set("lock.front", "locked", Default::default(), false, crate::core::Context::new());
    // From away: locking is fine, unlocking asks for the password first.
    let (st, _) = call_relay(&t, "POST", "/api/services/lock/lock", Some(&t.admin), Some(unlock.clone())).await;
    assert_eq!(st, StatusCode::OK);
    let (st, r) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(unlock.clone())).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{r}");
    assert_eq!(
        (r["code"].as_str(), r["step_up"]["action"].as_str(), r["step_up"]["window_minutes"].as_u64()),
        (Some("step_up_required"), Some("lock.unlock"), Some(5)),
        "{r}"
    );
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked", "nothing ran");
    // The session is still signed in.
    let (st, s) = call_relay(&t, "GET", "/api/auth/step_up", Some(&t.admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!((s["required_here"].as_bool(), s["fresh_until"].is_null()), (Some(true), true), "{s}");
    // Wrong password: 400 (not 401: the app must not sign out), still locked out.
    let (st, _) = call_relay(&t, "POST", "/api/auth/step_up", Some(&t.admin), Some(json!({ "password": "not-it" }))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(unlock.clone())).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, r) = call_relay(&t, "POST", "/api/auth/step_up", Some(&t.admin), Some(json!({ "password": "password123" }))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert!(r["fresh_until"].is_string());
    let (st, _) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(unlock.clone())).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "unlocked");
    // The window ends.
    t.state.auth.backdate_step_up(&t.admin, 6);
    let (st, _) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(unlock.clone())).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // Off in Settings › Security (itself behind the password): no step-up.
    t.state.auth.mark_step_up(&t.admin);
    let (_, mut sec) = call(&t, "GET", "/api/security", Some(&t.admin), None, None).await;
    sec["step_up"] = json!(false);
    let (st, r) = call(&t, "PUT", "/api/security", Some(&t.admin), Some(sec), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    t.state.auth.backdate_step_up(&t.admin, 600);
    let (st, _) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(unlock)).await;
    assert_eq!(st, StatusCode::OK);
    // Logged: the challenge, the failed and the good step-up, the settings change.
    let (_, log) = call(&t, "GET", "/api/audit?kind=step_up,security_settings&limit=50", Some(&t.admin), None, None).await;
    let l = entries(&log);
    for (k, o) in [("step_up", "denied"), ("step_up", "failed"), ("step_up", "ok"), ("security_settings", "ok")] {
        assert!(l.iter().any(|e| e["kind"] == k && e["outcome"] == o), "{k} {o}: {log}");
    }
    assert!(l.iter().any(|e| e["kind"] == "step_up" && e["source"] == "relay"), "{log}");
}

#[tokio::test]
async fn step_up_with_an_authenticator_code() {
    let t = setup();
    roles_home(&t);
    let (_, v) = call(&t, "POST", "/api/auth/mfa/setup", Some(&t.admin), None, None).await;
    let key = crate::auth::totp::base32_decode(v["secret"].as_str().unwrap()).unwrap();
    let now = || crate::auth::totp::step_of(chrono::Utc::now().timestamp() as u64);
    let (st, _) =
        call(&t, "POST", "/api/auth/mfa/enable", Some(&t.admin), Some(json!({ "code": format!("{:06}", crate::auth::totp::code_at(&key, now())) })), None)
            .await;
    assert_eq!(st, StatusCode::OK);
    // Later (the sign-in's step-up has gone stale):
    t.state.auth.backdate_step_up(&t.admin, 600);
    let (_, r) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(json!({ "entity_id": "lock.front" }))).await;
    assert_eq!(r["step_up"]["methods"], json!(["password", "totp"]), "{r}");
    // A code from the next time step (the enable code was used up).
    let code = format!("{:06}", crate::auth::totp::code_at(&key, now() + 1));
    let (st, r) = call_relay(&t, "POST", "/api/auth/step_up", Some(&t.admin), Some(json!({ "code": code }))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, _) = call_relay(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(json!({ "entity_id": "lock.front" }))).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn assistant_actions_from_away_wait_for_an_in_app_approval_with_step_up() {
    use crate::ai::tools::{CallOpts, Outcome};
    let t = setup();
    // Long after signing in: no fresh step-up.
    t.state.auth.backdate_step_up(&t.admin, 600);
    roles_home(&t);
    let (admin, info) = t.state.auth.validate_request(&t.admin, true).unwrap();
    let args = json!({ "domain": "lock", "service": "unlock", "entity_id": "lock.front" });
    // An MCP token that may act without confirmation, used from away: still held.
    let mut grant = crate::mcp::grant_for(&admin, Some(t.state.principal(&admin).with_remote(true)), &info, None);
    grant.allow_sensitive = true;
    let p = match t.state.ai.toolbox.call(&grant, "call_service", args.clone(), CallOpts { confirmed: false, progress: None }).await {
        Outcome::Confirm(p) => p,
        o => panic!("expected a held action, got {:?}", o.into_result()),
    };
    assert!(p.app_only);
    assert!(p.result().get("confirm_token").is_none(), "no echo token from away");
    assert!(t.state.ai.toolbox.confirmations.take_by_id(&p.id, &grant.principal).is_err(), "no MCP elicitation either");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked");
    // Approving in the app from away: step-up first; the item stays pending.
    let url = format!("/api/mcp/confirmations/{}/approve", p.id);
    let (st, r) = call_relay(&t, "POST", &url, Some(&t.admin), None).await;
    assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{r}");
    let (st, _) = call_relay(&t, "POST", "/api/auth/step_up", Some(&t.admin), Some(json!({ "password": "password123" }))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, r) = call_relay(&t, "POST", &url, Some(&t.admin), None).await;
    assert_eq!((st, r["ok"].as_bool()), (StatusCode::OK, Some(true)), "{r}");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "unlocked");
    let (_, log) = call(&t, "GET", "/api/audit?kind=approval,service_call", Some(&t.admin), None, None).await;
    assert!(entries(&log).iter().any(|e| e["kind"] == "approval" && e["outcome"] == "ok"), "{log}");
    assert!(
        entries(&log).iter().any(|e| e["kind"] == "service_call" && e["surface"] == "mcp" && e["target"] == "lock.front" && e["source"] == "relay"),
        "{log}"
    );
    // At home the same token still waits for a person (unlocking never runs on the
    // model's word alone), but the app approval needs no step-up there.
    t.state.hub.states.set("lock.front", "locked", Default::default(), false, crate::core::Context::new());
    let mut home = crate::mcp::grant_for(&admin, Some(t.state.principal(&admin)), &info, None);
    home.allow_sensitive = true;
    let o = t.state.ai.toolbox.call(&home, "call_service", args, CallOpts { confirmed: false, progress: None }).await;
    let p = match o {
        Outcome::Confirm(p) => p,
        o => panic!("expected a held action, got {:?}", o.into_result()),
    };
    assert!(p.human_only && !p.app_only, "{p:?}");
    assert!(p.result().get("confirm_token").is_none());
    let (st, r) = call(&t, "POST", &format!("/api/mcp/confirmations/{}/approve", p.id), Some(&t.admin), None, None).await;
    assert_eq!((st, r["ok"].as_bool()), (StatusCode::OK, Some(true)), "{r}");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "unlocked");
}

#[tokio::test]
async fn temporary_access_api() {
    let t = setup();
    roles_home(&t);
    let bob = user_id(&t, "bob");
    let unlock = json!({ "entity_id": "lock.front" });
    let grant = json!({ "kind": "sensitive", "value": "lock.front", "hours": 2, "note": "plumber" });
    let (st, _) = call(&t, "POST", &format!("/api/users/{bob}/grants"), Some(&t.user), Some(grant.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "admins only");
    let (st, r) = call(
        &t,
        "POST",
        &format!("/api/users/{bob}/grants"),
        Some(&t.admin),
        Some(json!({ "kind": "sensitive", "value": "lock.front", "hours": 24 * 40 })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "at most 30 days: {r}");
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.user), Some(unlock.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, r) = call(&t, "POST", &format!("/api/users/{bob}/grants"), Some(&t.admin), Some(grant), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let gid = r["grant"]["id"].as_str().unwrap().to_owned();
    assert_eq!(r["user"]["scope"]["temporary"][0]["value"], "lock.front", "{r}");
    let (st, r) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.user), Some(unlock.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "the grant applies at once: {r}");
    // A scope edit keeps the grant.
    let (st, r) = call(&t, "PUT", &format!("/api/users/{bob}"), Some(&t.admin), Some(json!({ "scope": { "sensitive": [] } })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(t.state.auth.user(&bob).unwrap().scope.temporary.len(), 1);
    let (st, _) = call(&t, "DELETE", &format!("/api/users/{bob}/grants/{gid}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.user), Some(unlock), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (_, log) = call(&t, "GET", "/api/audit?kind=grant_add,grant_remove", Some(&t.admin), None, None).await;
    let l = entries(&log);
    assert!(l.iter().any(|e| e["kind"] == "grant_add" && e["target_id"] == bob.as_str()), "{log}");
    assert!(l.iter().any(|e| e["kind"] == "grant_remove"), "{log}");
}

#[tokio::test]
async fn security_settings_admin_only_validated_and_history_window_applies() {
    let t = setup();
    let kid = roles_home(&t);
    let (st, _) = call(&t, "GET", "/api/security", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, sec) = call(&t, "GET", "/api/security", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        (sec["step_up"].as_bool(), sec["step_up_minutes"].as_u64(), sec["audit_days"].as_u64(), sec["guest_cleanup_days"].as_u64()),
        (Some(true), Some(5), Some(90), Some(7)),
        "{sec}"
    );
    assert_eq!((sec["history_hours"]["restricted"].as_u64(), sec["history_hours"]["member"].is_null()), (Some(24), true));
    let mut bad = sec.clone();
    bad["audit_days"] = json!(2);
    let (st, _) = call(&t, "PUT", "/api/security", Some(&t.admin), Some(bad), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let mut new = sec.clone();
    new["history_hours"] = json!({ "member": 48, "restricted": 2, "guest": 1 });
    let (st, r) = call(&t, "PUT", "/api/security", Some(&t.admin), Some(new), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let h = |r| t.state.auth.history_window(r).map(|d: chrono::Duration| d.num_hours());
    use crate::auth::Role;
    assert_eq!((h(Role::Admin), h(Role::Member), h(Role::Restricted), h(Role::Guest)), (None, Some(48), Some(2), Some(1)));
    // The kid's history starts at the 2 h window (the state then is reported at the
    // window's start), whatever was asked; an admin's goes back 30 h as asked.
    use crate::core::storage::HistoryPoint;
    for (state, hours) in [("five_hours_ago", 5), ("one_hour_ago", 1)] {
        let p = HistoryPoint { state: state.into(), attributes: Default::default(), last_changed: chrono::Utc::now() - chrono::Duration::hours(hours) };
        t.state.hub.storage.history_append(&[("light.kid".into(), p)]).unwrap();
    }
    let start: String = url::form_urlencoded::byte_serialize((chrono::Utc::now() - chrono::Duration::hours(30)).to_rfc3339().as_bytes()).collect();
    let uri = format!("/api/history?entity_id=light.kid&start={start}");
    let earliest = |h: &Value| {
        h["light.kid"].as_array().unwrap().iter().map(|p| p["last_changed"].as_str().unwrap().parse::<chrono::DateTime<chrono::Utc>>().unwrap()).min().unwrap()
    };
    let (st, h) = call(&t, "GET", &uri, Some(&kid), None, None).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    assert!(earliest(&h) > chrono::Utc::now() - chrono::Duration::minutes(121), "{h}");
    let (_, h) = call(&t, "GET", &uri, Some(&t.admin), None, None).await;
    assert!(earliest(&h) < chrono::Utc::now() - chrono::Duration::hours(4), "{h}");
}

/// Typed voice commands that reach the AI from away carry the away flag: an unlock the
/// model asks for waits for an in-app approval with step-up (not the at-home card).
/// The AI provider is a fake OpenAI-compatible server on 127.0.0.1.
#[tokio::test]
async fn voice_text_from_away_reaches_the_ai_as_away() {
    use axum::{routing::post, Json, Router};
    use std::sync::Arc;
    let t = setup();
    roles_home(&t);
    t.state.hub.states.set("lock.front", "locked", Default::default(), false, crate::core::Context::new());
    // Fake provider: first turn asks to unlock, later turns answer with text. Bodies kept.
    let seen: Arc<parking_lot::Mutex<Vec<Value>>> = Default::default();
    let log = seen.clone();
    let fake = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let log = log.clone();
            async move {
                let first = log.lock().is_empty();
                log.lock().push(body);
                let msg = if first {
                    json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "c1", "type": "function", "function": {
                        "name": "call_service", "arguments": json!({ "domain": "lock", "service": "unlock", "entity_id": "lock.front" }).to_string() } }] })
                } else {
                    json!({ "role": "assistant", "content": "Waiting for your approval." })
                };
                Json(json!({ "choices": [{ "message": msg }] }))
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, fake).await });
    let mut c = t.state.ai.config();
    c.provider = "ollama".into();
    c.model = "test".into();
    c.base_url = format!("http://127.0.0.1:{port}/v1");
    c.allow_local = true;
    c.allow_control = true;
    t.state.ai.set_config(c, None).unwrap();

    let (st, r) = call_relay(&t, "POST", "/api/voice/run", Some(&t.admin), Some(json!({ "text": "unlock the front door" }))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked");
    let bodies = seen.lock().clone();
    assert!(bodies.len() >= 2, "the model was asked: {bodies:?}");
    let tool_result = bodies[1].to_string();
    assert!(tool_result.contains("requested from away"), "held as away (app approval with step-up): {tool_result}");
    assert!(!tool_result.contains("confirm_token"), "{tool_result}");
}

/// From away, saving an automation or script that unlocks asks for the password first
/// (a later trigger would unlock with nobody there); other saves and saves at home do not.
#[tokio::test]
async fn saving_unlock_steps_from_away_needs_a_fresh_password() {
    let t = setup();
    roles_home(&t);
    t.state.auth.backdate_step_up(&t.admin, 60);
    let unlock_at_night = json!({ "id": "night", "alias": "Night", "triggers": [{ "platform": "time", "at": "03:00" }],
        "actions": [{ "service": "lock.unlock", "target": { "entity_id": "lock.front" } }] });
    let (st, r) = call_relay(&t, "POST", "/api/automations", Some(&t.admin), Some(unlock_at_night.clone())).await;
    assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{r}");
    assert!(t.state.engine.get("night").is_none(), "nothing saved");
    let (st, r) = call_relay(
        &t,
        "PUT",
        "/api/scripts/open_up",
        Some(&t.admin),
        Some(json!({ "sequence": [{ "service": "lock.unlock", "target": { "entity_id": "lock.front" } }] })),
    )
    .await;
    assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{r}");
    // Locking from away, or unlocking at home: saved.
    let lock_at_night = json!({ "id": "lock_night", "alias": "Lock", "triggers": [{ "platform": "time", "at": "03:00" }],
        "actions": [{ "service": "lock.lock", "target": { "entity_id": "lock.front" } }] });
    let (st, r) = call_relay(&t, "POST", "/api/automations", Some(&t.admin), Some(lock_at_night)).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, r) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(unlock_at_night), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
}
