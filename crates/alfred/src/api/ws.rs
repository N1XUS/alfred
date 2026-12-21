//! WebSocket API (HA-flavoured). See docs/api.md.

use super::AppState;
use crate::auth::Principal;
use crate::core::{bus::recv, Context, State, Target, EVENT_STATE_CHANGED};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State as AxState;
use axum::http::request::Parts;
use axum::response::Response;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Max live subscriptions per connection.
pub const MAX_SUBSCRIPTIONS: usize = 256;
/// Max service calls running concurrently per connection.
pub const MAX_CONCURRENT_CALLS: usize = 32;

pub async fn handler(AxState(s): AxState<AppState>, ws: WebSocketUpgrade, req: axum::extract::Request) -> Response {
    let (mut parts, _): (Parts, _) = req.into_parts();
    let relay = super::via_relay(&parts.headers);
    let pre = super::bearer(&parts).and_then(|t| s.auth.validate_request(&t, relay).ok().map(|(u, i)| (t, u, i)));
    let ip = <super::ClientIp as axum::extract::FromRequestParts<AppState>>::from_request_parts(&mut parts, &s).await.map(|c| c.0).unwrap_or_default();
    ws.max_message_size(4 * 1024 * 1024).on_upgrade(move |sock| session(s, sock, pre, relay, ip))
}

/// How often a connection re-checks its token (revoked sessions / guest links end).
const REVALIDATE_SECS: u64 = 30;

async fn session(s: AppState, sock: WebSocket, pre: Option<(String, crate::auth::User, crate::auth::TokenInfo)>, relay: bool, ip: String) {
    let (mut sink, mut stream) = sock.split();
    let (tx, mut rx) = mpsc::channel::<String>(1024);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(Message::Text(m.into())).await.is_err() {
                break;
            }
        }
    });
    let send = |v: Value| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(v.to_string()).await;
        }
    };

    // ---- auth phase
    let (token, mut user, info) = match pre {
        Some(p) => {
            send(json!({ "type": "auth_ok", "version": s.hub.version })).await;
            p
        }
        None => {
            // No version before sign-in (it follows in auth_ok).
            send(json!({ "type": "auth_required" })).await;
            let msg = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await;
            let token = match msg {
                Ok(Some(Ok(Message::Text(t)))) => {
                    serde_json::from_str::<Value>(&t).ok().and_then(|v| v.get("access_token").and_then(Value::as_str).map(str::to_owned))
                }
                _ => None,
            };
            match token.map(|t| s.auth.validate_request(&t, relay).map(|(u, i)| (t, u, i))) {
                Some(Ok(p)) => {
                    send(json!({ "type": "auth_ok", "version": s.hub.version })).await;
                    p
                }
                other => {
                    let message = match other {
                        Some(Err(m)) => m,
                        _ => "invalid token",
                    };
                    send(json!({ "type": "auth_invalid", "message": message })).await;
                    drop(tx);
                    let _ = writer.await;
                    return;
                }
            }
        }
    };

    let mut subs: HashMap<i64, JoinHandle<()>> = HashMap::new();
    let calls = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CALLS));
    // Voice runs (assist_pipeline/*) and their binary audio frames.
    let mut voice = crate::voice::ws::WsVoice::default();
    // A guest-link session without chat may not use the assistant (voice runs, ai.*).
    let chat = info.link.as_ref().is_none_or(|l| l.chat);
    let mut recheck = tokio::time::interval(std::time::Duration::from_secs(REVALIDATE_SECS));
    recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    recheck.tick().await;
    let req = super::ReqCtx { relay, ip, token: Some(token.clone()) };
    let mut epoch = s.auth.epoch();
    loop {
        // A user edit (role, scope, temporary grant) applies to the next command.
        if s.auth.epoch() != epoch {
            epoch = s.auth.epoch();
            match s.auth.user(&user.id) {
                Some(u) => user = u,
                None => break,
            }
        }
        let msg = tokio::select! {
            m = stream.next() => m,
            _ = recheck.tick() => {
                if s.auth.validate_request(&token, relay).is_err() {
                    send(json!({ "type": "auth_invalid", "message": "session ended" })).await;
                    break;
                }
                continue;
            }
        };
        let Some(Ok(msg)) = msg else { break };
        // Finished subscription tasks don't count against the cap.
        if subs.len() >= MAX_SUBSCRIPTIONS {
            subs.retain(|_, h| !h.is_finished());
        }
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => break,
            Message::Binary(b) => {
                voice.binary(&b);
                continue;
            }
            _ => continue,
        };
        let Ok(cmd) = serde_json::from_str::<Value>(&text) else { continue };
        let id = cmd.get("id").and_then(Value::as_i64).unwrap_or(0);
        let ty = cmd.get("type").and_then(Value::as_str).unwrap_or("");
        let ok = |result: Value| json!({ "id": id, "type": "result", "success": true, "result": result });
        let err = |code: &str, message: String| json!({ "id": id, "type": "result", "success": false, "error": { "code": code, "message": message } });
        match ty {
            "ping" => send(json!({ "id": id, "type": "pong" })).await,
            "get_states" => {
                let p = s.principal(&user);
                send(ok(json!(s.hub.location_privacy.redact_all(&p, p.filter_states(s.hub.states.all()))))).await
            }
            "get_config" => send(ok(json!(s.hub.core_config()))).await,
            "get_services" => send(ok(json!(s.hub.describe_services()))).await,
            "subscribe_events" | "subscribe_entities" if !subs.contains_key(&id) && subs.len() >= MAX_SUBSCRIPTIONS => {
                send(err("too_many_subscriptions", format!("at most {MAX_SUBSCRIPTIONS} subscriptions per connection"))).await
            }
            "subscribe_events" => {
                let et = cmd.get("event_type").and_then(Value::as_str).map(str::to_owned);
                if !user.role.is_admin() && et.as_deref().is_some_and(|t| !USER_EVENT_TYPES.contains(&t)) {
                    send(err("unauthorized", format!("subscribing to {} requires an admin", et.unwrap_or_default()))).await;
                    continue;
                }
                let mut brx = s.hub.bus.subscribe();
                let tx2 = tx.clone();
                let hub = s.hub.clone();
                let mut viewer = Viewer::new(&s, &user);
                send(ok(Value::Null)).await;
                insert_sub(
                    &mut subs,
                    id,
                    tokio::spawn(async move {
                        while let Some(ev) = recv(&mut brx).await {
                            if et.as_deref().is_none_or(|t| t == ev.event_type) {
                                if !may_see(&ev, viewer.get()) {
                                    continue;
                                }
                                let m = event_message(id, &ev, &hub, viewer.get());
                                // Drop events for clients that can't keep up instead of buffering unbounded.
                                if tx2.try_send(m).is_err() && tx2.is_closed() {
                                    break;
                                }
                            }
                        }
                    }),
                );
            }
            "subscribe_entities" => {
                let mut brx = s.hub.bus.subscribe();
                let mut viewer = Viewer::new(&s, &user);
                let vp = viewer.get().clone();
                let initial: Map<String, Value> = s
                    .hub
                    .location_privacy
                    .redact_all(&vp, vp.filter_states(s.hub.states.all()))
                    .into_iter()
                    .map(|st| (st.entity_id.clone(), json!(st)))
                    .collect();
                let hub = s.hub.clone();
                send(ok(Value::Null)).await;
                send(json!({ "id": id, "type": "event", "event": { "a": initial } })).await;
                let tx2 = tx.clone();
                insert_sub(
                    &mut subs,
                    id,
                    tokio::spawn(async move {
                        // Coalesce bursts: flush at most every 100 ms.
                        let mut changed: Map<String, Value> = Map::new();
                        let mut removed: HashSet<String> = HashSet::new();
                        let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
                        loop {
                            tokio::select! {
                                ev = recv(&mut brx) => {
                                    let Some(ev) = ev else { break };
                                    if ev.event_type != EVENT_STATE_CHANGED { continue }
                                    let Some(ch) = ev.state_change() else { continue };
                                    if !viewer.get().can_view(&ch.entity_id) { continue }
                                    match ch.new_state.as_deref() {
                                        Some(n) => {
                                            let v = if hub.location_privacy.allowed(Some(viewer.get()), &n.entity_id) {
                                                json!(n)
                                            } else {
                                                let mut n = n.clone();
                                                hub.location_privacy.redact(viewer.get(), &mut n);
                                                json!(n)
                                            };
                                            removed.remove(&ch.entity_id);
                                            changed.insert(ch.entity_id.clone(), v);
                                        }
                                        None => { changed.remove(&ch.entity_id); removed.insert(ch.entity_id.clone()); }
                                    }
                                }
                                _ = tick.tick() => {
                                    if changed.is_empty() && removed.is_empty() { continue }
                                    let mut e = Map::new();
                                    if !changed.is_empty() { e.insert("c".into(), Value::Object(std::mem::take(&mut changed))); }
                                    if !removed.is_empty() { e.insert("r".into(), json!(std::mem::take(&mut removed))); }
                                    if tx2.send(json!({ "id": id, "type": "event", "event": e }).to_string()).await.is_err() { break }
                                }
                            }
                        }
                    }),
                );
            }
            "unsubscribe_events" | "unsubscribe" => {
                let sub = cmd.get("subscription").and_then(Value::as_i64).unwrap_or(-1);
                match subs.remove(&sub) {
                    Some(h) => {
                        h.abort();
                        send(ok(Value::Null)).await
                    }
                    None => send(err("not_found", "subscription not found".into())).await,
                }
            }
            "call_service" => {
                let domain = cmd.get("domain").and_then(Value::as_str).unwrap_or("").to_owned();
                let service = cmd.get("service").and_then(Value::as_str).unwrap_or("").to_owned();
                let data = cmd.get("service_data").and_then(Value::as_object).cloned().unwrap_or_default();
                let target: Target = cmd.get("target").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default();
                if !chat && domain == "ai" {
                    send(err("unauthorized", "not available with this guest link".into())).await;
                    continue;
                }
                let who = s.principal(&user).with_remote(relay);
                let (mut target, mut data) = (target, data);
                crate::core::hub::take_target(&mut target, &mut data);
                let audited = match super::security::gate_call(&s, &who, &user, &req, "ws", &domain, &service, &target, &data) {
                    Ok(a) => a,
                    Err(g) => {
                        let code = if matches!(g, super::security::Gate::StepUp { .. }) { "step_up_required" } else { "unauthorized" };
                        let mut e = err(code, g.message());
                        if let Some(c) = g.challenge() {
                            e["error"]["step_up"] = c;
                        }
                        send(e).await;
                        continue;
                    }
                };
                let Ok(permit) = calls.clone().try_acquire_owned() else {
                    send(err("too_many_calls", format!("at most {MAX_CONCURRENT_CALLS} service calls in flight per connection"))).await;
                    continue;
                };
                let app = s.clone();
                let tx2 = tx.clone();
                let (u2, req2) = (user.clone(), req.clone());
                // Scripts / scenes / automations it starts run their steps as this caller.
                let actor = super::security::actor(&s, &who, &user, &req);
                // Don't block the read loop on slow services.
                tokio::spawn(async move {
                    let _permit = permit;
                    let r = app.hub.call_service_by(Some(&actor), &domain, &service, target, data, Context::user(u2.id.clone())).await;
                    let failed = r.as_ref().err().map(|e| format!("{e:#}"));
                    super::security::audit_call(&app, &u2, &req2, "ws", &domain, &service, &audited, failed.as_deref());
                    let m = match r {
                        Ok(r) => {
                            json!({ "id": id, "type": "result", "success": true, "result": { "changed_states": r.changed_states, "response": r.response } })
                        }
                        Err(e) => {
                            let mut m =
                                json!({ "id": id, "type": "result", "success": false, "error": { "code": "service_error", "message": format!("{e:#}") } });
                            if let Some(su) = crate::auth::actor::step_up_of(&e) {
                                m["error"]["code"] = json!("step_up_required");
                                m["error"]["step_up"] = json!({ "action": su.action, "window_minutes": su.minutes, "methods": su.methods });
                            } else if crate::auth::actor::deny_of(&e).is_some() {
                                m["error"]["code"] = json!("unauthorized");
                            }
                            if let Some(msg) = crate::i18n::msg_of(&e) {
                                m["error"]["i18n"] = crate::i18n::fields(&[("message", msg)]);
                            }
                            m
                        }
                    };
                    let _ = tx2.send(m.to_string()).await;
                });
            }
            "fire_event" => {
                let et = cmd.get("event_type").and_then(Value::as_str).unwrap_or("").to_owned();
                if let Err(e) = super::check_fire_allowed(&user, &et) {
                    send(err("unauthorized", e.1)).await;
                    continue;
                }
                s.hub.bus.fire(super::api_event(&s, &user, &req, et, cmd.get("event_data").cloned().unwrap_or(json!({}))));
                send(ok(Value::Null)).await
            }
            "render_template" => {
                let t = cmd.get("template").and_then(Value::as_str).unwrap_or("").to_owned();
                match crate::template::render_untrusted(
                    &s.hub,
                    t,
                    cmd.get("variables").and_then(Value::as_object).cloned().unwrap_or_default(),
                    Some(s.principal(&user)),
                )
                .await
                {
                    Ok(r) => send(ok(json!(r))).await,
                    Err(e) => {
                        let mut m = err("template_error", format!("{e:#}"));
                        if let (Some(te), Some(o)) = (e.downcast_ref::<crate::template::TemplateError>(), m["error"].as_object_mut()) {
                            if let Value::Object(pos) = te.position() {
                                o.extend(pos);
                            }
                            if let Some(i) = te.i18n() {
                                o.insert("i18n".into(), i);
                            }
                        }
                        send(m).await
                    }
                }
            }
            "get_state" => {
                let eid = cmd.get("entity_id").and_then(Value::as_str).unwrap_or("");
                let p = s.principal(&user);
                let st: Option<State> = s.hub.states.get(eid).filter(|_| p.can_view(eid)).map(|mut st| {
                    s.hub.location_privacy.redact(&p, &mut st);
                    st
                });
                send(ok(json!(st))).await
            }
            t if crate::voice::ws::is_command(t) && !chat => send(err("unauthorized", "not available with this guest link".into())).await,
            t if crate::voice::ws::is_command(t) => voice.command(&s.hub, &s.ai, &s.principal(&user).with_remote(relay), id, &cmd, &tx).await,
            other => send(err("unknown_command", format!("unknown command '{other}'"))).await,
        }
    }
    for (_, h) in subs {
        h.abort();
    }
    drop(tx);
    let _ = writer.await;
}

/// Event types a non-admin may subscribe to: HA's subscribe allowlist plus
/// Alfred's UI refresh events. Others (mqtt_message_received, webhook bodies,
/// device / AI internals) are admin-only.
/// `call_service` is not here: it tells who did what, with service data and targets
/// outside the subscriber's scope (members follow state diffs instead).
pub const USER_EVENT_TYPES: &[&str] = &[
    "state_changed",
    "automation_triggered",
    "automation_reloaded",
    "script_started",
    "scene_reloaded",
    "component_loaded",
    "core_config_updated",
    "service_registered",
    "service_removed",
    "themes_updated",
    "panels_updated",
    "lovelace_updated",
    "area_registry_updated",
    "device_registry_updated",
    "entity_registry_updated",
    "floor_registry_updated",
    "label_registry_updated",
    "category_registry_updated",
    "persistent_notifications_updated",
    "repairs_issue_registry_updated",
    "homeassistant_started",
    "homeassistant_stop",
    "house_updated",
    "heating_updated",
    "mcp_confirmation_created",
    "mcp_confirmation_resolved",
];

/// Event types about one entity (`data.entity_id`): shown only when it is visible.
const ENTITY_EVENT_TYPES: &[&str] = &["state_changed", "automation_triggered", "script_started"];

/// The event as a subscriber sees it: admins get everything; others only
/// [`USER_EVENT_TYPES`], and entity events only for entities they may view.
#[cfg(test)]
pub fn visible_event(ev: &crate::core::Event, who: &Principal) -> Option<Value> {
    may_see(ev, who).then(|| json!(ev))
}

/// May `who` receive `ev` at all ([`visible_event`] without serializing it)?
pub fn may_see(ev: &crate::core::Event, who: &Principal) -> bool {
    if who.is_admin() {
        return true;
    }
    if !USER_EVENT_TYPES.contains(&ev.event_type.as_str()) {
        return false;
    }
    if ENTITY_EVENT_TYPES.contains(&ev.event_type.as_str()) {
        let id = ev.changed_entity_id().or_else(|| ev.data.get("entity_id").and_then(Value::as_str));
        return id.is_some_and(|id| who.can_view(id));
    }
    true
}

/// The `{"id", "type": "event", "event"}` message for a subscriber allowed to see
/// `ev`. The event is serialized once and shared by every subscriber; only a viewer
/// whose location privacy strips something gets a copy of their own.
fn event_message(id: i64, ev: &crate::core::Event, hub: &crate::core::Hub, who: &Principal) -> String {
    let own = ev.changed_entity_id().is_some_and(|eid| !hub.location_privacy.allowed(Some(who), eid));
    if own {
        let mut event = json!(ev);
        if let Some(d) = event.get_mut("data") {
            hub.location_privacy.redact_event_data(who, d);
        }
        return json!({ "id": id, "type": "event", "event": event }).to_string();
    }
    // Same bytes as `json!({ "id", "type", "event" }).to_string()` (keys sorted).
    let body = ev.to_json();
    let mut m = String::with_capacity(body.len() + 40);
    m.push_str("{\"event\":");
    m.push_str(&body);
    m.push_str(",\"id\":");
    m.push_str(&id.to_string());
    m.push_str(",\"type\":\"event\"}");
    m
}

/// A subscription's principal, recompiled when the registry or a user changes (two
/// atomic loads per event): role / scope edits and temporary grants apply to open
/// subscriptions; a grant ending is caught by the hub's expiry timer, which edits the user.
struct Viewer {
    app: AppState,
    user: crate::auth::User,
    generation: u64,
    epoch: u64,
    p: Principal,
}

impl Viewer {
    fn new(app: &AppState, user: &crate::auth::User) -> Self {
        Viewer { app: app.clone(), user: user.clone(), generation: app.hub.registry.generation(), epoch: app.auth.epoch(), p: app.principal(user) }
    }
    fn get(&mut self) -> &Principal {
        let g = self.app.hub.registry.generation();
        let e = self.app.auth.epoch();
        if g != self.generation || e != self.epoch {
            self.generation = g;
            if e != self.epoch {
                self.epoch = e;
                if let Some(u) = self.app.auth.user(&self.user.id) {
                    self.user = u;
                }
            }
            self.p = self.app.principal(&self.user);
        }
        &self.p
    }
}

/// Register a subscription; a reused id replaces (and stops) the previous task.
fn insert_sub(subs: &mut HashMap<i64, JoinHandle<()>>, id: i64, h: JoinHandle<()>) {
    if let Some(old) = subs.insert(id, h) {
        old.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(role: crate::auth::Role, scope: crate::auth::Scope) -> Principal {
        let perms = std::sync::Arc::new(crate::auth::perm::Permissions::compile(role, &scope, None));
        Principal::new(Some("u".into()), "U".into(), role, perms)
    }

    #[test]
    fn events_are_filtered_by_role_and_scope() {
        use crate::auth::{Role, Scope};
        let admin = who(Role::Admin, Scope::default());
        let member = who(Role::Member, Scope::for_role(Role::Member));
        let kid = who(Role::Restricted, Scope { entities: vec!["light.kid".into()], ..Default::default() });
        let call = crate::core::Event::new(
            crate::core::EVENT_CALL_SERVICE,
            json!({ "domain": "alarm_control_panel", "service": "alarm_disarm", "service_data": { "code": "1234", "entity_id": "alarm_control_panel.home" } }),
            Context::user("someone"),
        );
        // call_service tells who did what: admins only, raw.
        assert_eq!(visible_event(&call, &admin).unwrap()["data"]["service_data"]["code"], "1234");
        assert!(visible_event(&call, &member).is_none());
        assert!(!USER_EVENT_TYPES.contains(&"call_service"));
        // Raw MQTT / webhook bodies are admin-only.
        for et in ["mqtt_message_received", "webhook", "agent_action"] {
            let ev = crate::core::Event::new(et, json!({ "payload": "secret" }), Context::new());
            assert!(visible_event(&ev, &member).is_none(), "{et}");
            assert!(visible_event(&ev, &admin).is_some(), "{et}");
        }
        let st = |id: &str| crate::core::Event::new(EVENT_STATE_CHANGED, json!({ "entity_id": id }), Context::new());
        assert!(visible_event(&st("light.a"), &member).is_some());
        assert!(visible_event(&st("light.a"), &kid).is_none(), "outside the kid's scope");
        assert!(visible_event(&st("light.kid"), &kid).is_some());
        assert!(visible_event(&st("camera.door"), &member).is_none(), "cameras need a grant");
        let trig = crate::core::Event::new("automation_triggered", json!({ "entity_id": "automation.x" }), Context::new());
        assert!(visible_event(&trig, &kid).is_none());
        assert!(visible_event(&trig, &member).is_some());
        // Registry refresh events carry ids only: they pass.
        let reg = crate::core::Event::new("entity_registry_updated", json!({}), Context::new());
        assert!(visible_event(&reg, &kid).is_some());
    }

    #[test]
    fn shared_event_message_matches_per_subscriber_json() {
        use crate::auth::{Role, Scope};
        let (hub, _d) = crate::testkit::hub();
        let admin = who(Role::Admin, Scope::default());
        let mut attrs = crate::core::Attributes::new();
        attrs.insert("latitude".into(), json!(52.1));
        attrs.insert("friendly_name".into(), json!("Ann \"phone\" é"));
        let mut rx = hub.bus.subscribe();
        hub.states.set("device_tracker.ann", "home", attrs.clone(), false, Context::new());
        hub.states.set("device_tracker.ann", "away", attrs, false, Context::new());
        let custom = crate::core::Event::new("custom", json!({ "n": 1.5, "s": "x\ny", "list": [null, true] }), Context::user("u"));
        let evs: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).chain([std::sync::Arc::new(custom)]).collect();
        assert_eq!(evs.len(), 3);
        for ev in &evs {
            for id in [1, -7, 123456789] {
                let legacy = json!({ "id": id, "type": "event", "event": visible_event(ev, &admin).unwrap() }).to_string();
                assert_eq!(event_message(id, ev, &hub, &admin), legacy);
            }
        }
        // Someone else's private location: redacted copy, shared copy untouched.
        hub.location_privacy.set_rules(HashMap::from([(
            "device_tracker.ann".to_owned(),
            crate::core::privacy::Rule { owner: "ann".into(), visibility: crate::core::privacy::Visibility::OnlyMe },
        )]));
        let m: Value = serde_json::from_str(&event_message(1, &evs[1], &hub, &admin)).unwrap();
        assert!(m["event"]["data"]["new_state"]["attributes"].get("latitude").is_none());
        assert!(m["event"]["data"]["old_state"]["attributes"].get("latitude").is_none());
        assert!(evs[1].to_json().contains("latitude"));
    }

    #[tokio::test]
    async fn duplicate_subscription_id_aborts_old_task() {
        let mut subs = HashMap::new();
        let first = tokio::spawn(std::future::pending::<()>());
        let first_abort = first.abort_handle();
        insert_sub(&mut subs, 1, first);
        insert_sub(&mut subs, 1, tokio::spawn(std::future::pending::<()>()));
        tokio::task::yield_now().await;
        assert!(first_abort.is_finished(), "replaced subscription must be stopped");
        assert_eq!(subs.len(), 1);
        for (_, h) in subs {
            h.abort();
        }
    }
}
