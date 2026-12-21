//! Webhook triggers (#46): GET is opt-in, `local_only` refuses relay / public callers,
//! per-id / per-address rate limit, the assistant generates long random ids.

use super::*;

/// Call `/api/webhook/<id>` from `peer`, optionally through the relay.
async fn hook(t: &T, method: &str, id: &str, peer: &str, relay: bool) -> StatusCode {
    let mut b = Request::builder().method(method).uri(format!("/api/webhook/{id}"));
    if relay {
        b = b.header(alfred_tunnel::proto::VIA_HEADER, "1");
    }
    let mut req = b.body(Body::from("{\"x\":1}")).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap().status()
}

/// Save an automation whose webhook trigger fires the event `hooked_<id>`.
async fn auto(t: &T, id: &str, extra: Value) {
    let mut trig = json!({ "platform": "webhook", "webhook_id": id });
    trig.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let a = json!({ "id": format!("a_{id}"), "alias": id, "triggers": [trig], "actions": [{ "event": format!("hooked_{id}") }] });
    let (st, v) = call(t, "POST", "/api/automations", Some(&t.admin), Some(a), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

/// Did the automation run within a short wait?
async fn ran(rx: &mut tokio::sync::broadcast::Receiver<crate::core::SharedEvent>, id: &str) -> bool {
    let want = format!("hooked_{id}");
    tokio::time::timeout(std::time::Duration::from_millis(300), async {
        while let Some(ev) = crate::core::bus::recv(rx).await {
            if ev.event_type == want {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

#[tokio::test]
async fn get_is_opt_in_and_post_put_fire() {
    let t = setup();
    let mut rx = t.state.hub.bus.subscribe();
    auto(&t, "hook_post", json!({})).await;
    assert_eq!(hook(&t, "GET", "hook_post", "192.168.1.20:5000", false).await, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(hook(&t, "HEAD", "hook_post", "192.168.1.20:5000", false).await, StatusCode::METHOD_NOT_ALLOWED);
    assert!(!ran(&mut rx, "hook_post").await, "GET must not fire a POST-only trigger");
    assert_eq!(hook(&t, "POST", "hook_post", "192.168.1.20:5000", false).await, StatusCode::OK);
    assert!(ran(&mut rx, "hook_post").await);
    assert_eq!(hook(&t, "PUT", "hook_post", "192.168.1.20:5000", false).await, StatusCode::OK);
    assert!(ran(&mut rx, "hook_post").await);
    // Unknown id: GET 405 too (no enumeration), POST 200.
    assert_eq!(hook(&t, "GET", "nope", "192.168.1.20:5000", false).await, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(hook(&t, "POST", "nope", "192.168.1.20:5000", false).await, StatusCode::OK);
    // Opted in.
    auto(&t, "hook_get", json!({ "allowed_methods": ["get"] })).await;
    assert_eq!(hook(&t, "GET", "hook_get", "192.168.1.20:5000", false).await, StatusCode::OK);
    assert!(ran(&mut rx, "hook_get").await);
    assert_eq!(hook(&t, "POST", "hook_get", "192.168.1.20:5000", false).await, StatusCode::OK);
    assert!(!ran(&mut rx, "hook_get").await, "only the listed methods fire");
    // Bad method refused on save.
    let a = json!({ "alias": "bad", "triggers": [{ "platform": "webhook", "webhook_id": "x", "allowed_methods": ["DELETE"] }], "actions": [] });
    let (st, _) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(a), None).await;
    assert_ne!(st, StatusCode::OK);
}

#[tokio::test]
async fn local_only_refuses_relay_and_public_callers() {
    let t = setup();
    let mut rx = t.state.hub.bus.subscribe();
    auto(&t, "hook_local", json!({ "local_only": true })).await;
    assert_eq!(hook(&t, "POST", "hook_local", "192.168.1.20:5000", true).await, StatusCode::OK, "same answer, nothing fires");
    assert!(!ran(&mut rx, "hook_local").await, "relay caller");
    assert_eq!(hook(&t, "POST", "hook_local", "203.0.113.9:5000", false).await, StatusCode::OK);
    assert!(!ran(&mut rx, "hook_local").await, "public address (port forward)");
    assert_eq!(hook(&t, "POST", "hook_local", "192.168.1.20:5000", false).await, StatusCode::OK);
    assert!(ran(&mut rx, "hook_local").await, "home network");
    // Older configs (no local_only) keep working remotely.
    auto(&t, "hook_legacy", json!({})).await;
    assert_eq!(hook(&t, "POST", "hook_legacy", "192.168.1.20:5000", true).await, StatusCode::OK);
    assert!(ran(&mut rx, "hook_legacy").await);
}

#[tokio::test]
async fn rate_limited_per_id_and_per_address() {
    use crate::automation::webhook::{PER_ID_PER_MIN, PER_IP_PER_MIN};
    let t = setup();
    // Per id: from many addresses (unique to this test; the limiter is process-wide).
    let id = format!("rl_{}", crate::automation::webhook::new_id());
    for i in 0..PER_ID_PER_MIN {
        assert_eq!(hook(&t, "POST", &id, &format!("10.46.0.{}:1", i % 250), false).await, StatusCode::OK);
    }
    assert_eq!(hook(&t, "POST", &id, "10.46.1.1:1", false).await, StatusCode::TOO_MANY_REQUESTS);
    // Per address: many ids.
    for i in 0..PER_IP_PER_MIN {
        assert_eq!(hook(&t, "POST", &format!("rl_ip_{i}"), "10.46.2.2:1", false).await, StatusCode::OK);
    }
    assert_eq!(hook(&t, "POST", "rl_ip_more", "10.46.2.2:1", false).await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(hook(&t, "POST", "rl_ip_more", "10.46.2.3:1", false).await, StatusCode::OK);
}

#[tokio::test]
async fn assistant_generates_long_local_only_ids() {
    let t = setup();
    let a: crate::automation::Automation =
        serde_json::from_value(json!({ "id": "old", "alias": "old", "triggers": [{ "platform": "webhook", "webhook_id": "short" }], "actions": [] })).unwrap();
    t.state.engine.save(a).unwrap();
    let mut a: crate::automation::Automation = serde_json::from_value(json!({ "alias": "x", "triggers": [
        { "platform": "webhook" },
        { "platform": "webhook", "webhook_id": "" },
        { "platform": "webhook", "webhook_id": "short" },
        { "platform": "webhook", "webhook_id": "brand_new", "local_only": false },
        { "platform": "state", "entity_id": "light.x" },
    ], "actions": [] }))
    .unwrap();
    crate::automation::webhook::fill_new(&t.state.engine, &mut a);
    let tr = &a.triggers;
    for i in 0..2 {
        assert_eq!(tr[i]["webhook_id"].as_str().unwrap().len(), crate::automation::webhook::STRONG_LEN, "{tr:?}");
        assert_eq!(tr[i]["local_only"], true);
    }
    assert_ne!(tr[0]["webhook_id"], tr[1]["webhook_id"]);
    assert!(tr[2].get("local_only").is_none(), "existing id keeps its behaviour");
    assert_eq!(tr[3]["local_only"], false, "explicit choice kept");
    assert!(tr[4].get("webhook_id").is_none());
}

/// A request body that records whether anything read it.
fn tripwire(bytes: Vec<u8>) -> (Body, Arc<std::sync::atomic::AtomicBool>) {
    let read = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let r = read.clone();
    let stream = futures::stream::once(async move {
        r.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok::<_, std::io::Error>(axum::body::Bytes::from(bytes))
    });
    (Body::from_stream(stream), read)
}

async fn hook_body(t: &T, uri: &str, method: &str, peer: &str, body: Body) -> StatusCode {
    let mut req = Request::builder().method(method).uri(uri).body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn unknown_ids_fire_nothing_and_their_body_is_not_read() {
    let t = setup();
    let mut rx = t.state.hub.bus.subscribe();
    let (body, read) = tripwire(b"{\"x\":1}".to_vec());
    assert_eq!(hook_body(&t, "/api/webhook/nobody_uses_this_id", "POST", "10.47.0.1:1", body).await, StatusCode::OK, "same answer as a real id");
    assert!(!read.load(std::sync::atomic::Ordering::SeqCst), "body read for an unknown id");
    let fired = tokio::time::timeout(std::time::Duration::from_millis(300), async {
        while let Some(ev) = crate::core::bus::recv(&mut rx).await {
            if ev.event_type == crate::core::EVENT_WEBHOOK {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(!fired, "an unknown id fired a webhook event");
}

#[tokio::test]
async fn the_rate_limit_is_checked_before_the_body_is_read() {
    let t = setup();
    auto(&t, "hook_rl_body", json!({})).await;
    // Fill this id's budget (a minute boundary may reset it: keep going until refused).
    for i in 0..200 {
        let (body, read) = tripwire(b"{}".to_vec());
        let st = hook_body(&t, "/api/webhook/hook_rl_body", "POST", &format!("10.48.0.{}:1", i % 250), body).await;
        if st == StatusCode::TOO_MANY_REQUESTS {
            assert!(!read.load(std::sync::atomic::Ordering::SeqCst), "body read before the rate limit");
            return;
        }
        assert_eq!(st, StatusCode::OK);
    }
    panic!("never rate limited");
}

#[tokio::test]
async fn webhook_bodies_are_capped_at_64_kib() {
    let t = setup();
    auto(&t, "hook_big", json!({})).await;
    let max = crate::automation::webhook::MAX_BODY_BYTES;
    assert_eq!(max, 64 * 1024);
    assert_eq!(hook_body(&t, "/api/webhook/hook_big", "POST", "10.49.0.1:1", Body::from(vec![b'a'; max])).await, StatusCode::OK);
    assert_eq!(hook_body(&t, "/api/webhook/hook_big", "POST", "10.49.0.1:1", Body::from(vec![b'a'; max + 1])).await, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn upnp_events_for_unknown_callbacks_are_not_read() {
    let t = setup();
    let (body, read) = tripwire(b"<e:propertyset/>".to_vec());
    assert_eq!(hook_body(&t, "/api/upnp/notify/not-a-token", "NOTIFY", "192.168.1.30:1", body).await, StatusCode::PRECONDITION_FAILED);
    assert!(!read.load(std::sync::atomic::Ordering::SeqCst), "body read for an unknown callback");
}

#[tokio::test]
async fn phone_webhooks_with_unknown_ids_are_not_read() {
    let t = setup();
    let (body, read) = tripwire(b"{}".to_vec());
    let st = hook_body(&t, &format!("/api/mobile/webhook/{}", "x".repeat(43)), "POST", "10.50.0.1:1", body).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(!read.load(std::sync::atomic::Ordering::SeqCst), "body read for an unknown phone");
}
