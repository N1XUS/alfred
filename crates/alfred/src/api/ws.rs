//! WebSocket API (HA-flavoured). See docs/api.md.

use super::AppState;
use crate::core::{bus::recv, Context, State, Target, EVENT_STATE_CHANGED};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State as AxState;
use axum::http::request::Parts;
use axum::response::Response;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Max live subscriptions per connection.
pub const MAX_SUBSCRIPTIONS: usize = 256;
/// Max service calls running concurrently per connection.
pub const MAX_CONCURRENT_CALLS: usize = 32;

pub async fn handler(AxState(s): AxState<AppState>, ws: WebSocketUpgrade, req: axum::extract::Request) -> Response {
    let (parts, _): (Parts, _) = req.into_parts();
    let pre_user = super::bearer(&parts).and_then(|t| s.auth.validate(&t));
    ws.max_message_size(4 * 1024 * 1024).on_upgrade(move |sock| session(s, sock, pre_user))
}

async fn session(s: AppState, sock: WebSocket, pre_user: Option<crate::auth::User>) {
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
    let user = match pre_user {
        Some(u) => {
            send(json!({ "type": "auth_ok", "version": s.hub.version })).await;
            u
        }
        None => {
            send(json!({ "type": "auth_required", "version": s.hub.version })).await;
            let msg = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await;
            let token = match msg {
                Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Value>(&t).ok().and_then(|v| v.get("access_token").and_then(Value::as_str).map(str::to_owned)),
                _ => None,
            };
            match token.and_then(|t| s.auth.validate(&t)) {
                Some(u) => {
                    send(json!({ "type": "auth_ok", "version": s.hub.version })).await;
                    u
                }
                None => {
                    send(json!({ "type": "auth_invalid", "message": "invalid token" })).await;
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
    while let Some(Ok(msg)) = stream.next().await {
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
            "get_states" => send(ok(json!(s.hub.states.all()))).await,
            "get_config" => send(ok(json!(s.hub.core_config()))).await,
            "get_services" => send(ok(json!(s.hub.describe_services()))).await,
            "subscribe_events" | "subscribe_entities" if !subs.contains_key(&id) && subs.len() >= MAX_SUBSCRIPTIONS => {
                send(err("too_many_subscriptions", format!("at most {MAX_SUBSCRIPTIONS} subscriptions per connection"))).await
            }
            "subscribe_events" => {
                let et = cmd.get("event_type").and_then(Value::as_str).map(str::to_owned);
                let mut brx = s.hub.bus.subscribe();
                let tx2 = tx.clone();
                send(ok(Value::Null)).await;
                insert_sub(
                    &mut subs,
                    id,
                    tokio::spawn(async move {
                        while let Some(ev) = recv(&mut brx).await {
                            if et.as_deref().is_none_or(|t| t == ev.event_type) {
                                let m = json!({ "id": id, "type": "event", "event": &*ev }).to_string();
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
                let initial: Map<String, Value> = s.hub.states.all().into_iter().map(|st| (st.entity_id.clone(), json!(st))).collect();
                send(ok(Value::Null)).await;
                send(json!({ "id": id, "type": "event", "event": { "a": initial } })).await;
                let tx2 = tx.clone();
                insert_sub(
                    &mut subs,
                    id,
                    tokio::spawn(async move {
                        // Coalesce bursts: flush at most every 100 ms.
                        let mut changed: Map<String, Value> = Map::new();
                        let mut removed: Vec<String> = vec![];
                        let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
                        loop {
                            tokio::select! {
                                ev = recv(&mut brx) => {
                                    let Some(ev) = ev else { break };
                                    if ev.event_type != EVENT_STATE_CHANGED { continue }
                                    let Some(ch) = ev.state_change() else { continue };
                                    match ch.new_state {
                                        Some(n) => { removed.retain(|r| r != &ch.entity_id); changed.insert(ch.entity_id, json!(n)); }
                                        None => { changed.remove(&ch.entity_id); removed.push(ch.entity_id); }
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
                if let Err(e) = super::check_service_allowed(&user, &domain, &service) {
                    send(err("unauthorized", e.1)).await;
                    continue;
                }
                let Ok(permit) = calls.clone().try_acquire_owned() else {
                    send(err("too_many_calls", format!("at most {MAX_CONCURRENT_CALLS} service calls in flight per connection"))).await;
                    continue;
                };
                let hub = s.hub.clone();
                let tx2 = tx.clone();
                let uid = user.id.clone();
                // Don't block the read loop on slow services.
                tokio::spawn(async move {
                    let _permit = permit;
                    let r = hub.call_service(&domain, &service, target, data, Context::user(uid)).await;
                    let m = match r {
                        Ok(r) => json!({ "id": id, "type": "result", "success": true, "result": { "changed_states": r.changed_states, "response": r.response } }),
                        Err(e) => json!({ "id": id, "type": "result", "success": false, "error": { "code": "service_error", "message": format!("{e:#}") } }),
                    };
                    let _ = tx2.send(m.to_string()).await;
                });
            }
            "fire_event" => {
                let et = cmd.get("event_type").and_then(Value::as_str).unwrap_or("").to_owned();
                s.hub.bus.fire(crate::core::Event::new(et, cmd.get("event_data").cloned().unwrap_or(json!({})), Context::user(user.id.clone())));
                send(ok(Value::Null)).await
            }
            "render_template" => {
                let t = cmd.get("template").and_then(Value::as_str).unwrap_or("").to_owned();
                match crate::template::render_untrusted(&s.hub, t, cmd.get("variables").and_then(Value::as_object).cloned().unwrap_or_default()).await {
                    Ok(r) => send(ok(json!(r))).await,
                    Err(e) => send(err("template_error", format!("{e:#}"))).await,
                }
            }
            "get_state" => {
                let eid = cmd.get("entity_id").and_then(Value::as_str).unwrap_or("");
                let st: Option<State> = s.hub.states.get(eid);
                send(ok(json!(st))).await
            }
            t if crate::voice::ws::is_command(t) => voice.command(&s.hub, &s.ai, &user, id, &cmd, &tx).await,
            other => send(err("unknown_command", format!("unknown command '{other}'"))).await,
        }
    }
    for (_, h) in subs {
        h.abort();
    }
    drop(tx);
    let _ = writer.await;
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
