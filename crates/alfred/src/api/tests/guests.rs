//! Guest links, "view as", scope edits and notification audience over HTTP.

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

fn days(n: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::days(n)).to_rfc3339()
}

#[tokio::test]
async fn guest_links_create_redeem_pin_kiosk_local_only_and_revoke() {
    let t = setup();
    roles_home(&t);
    let hall = t.state.hub.registry.areas().into_iter().find(|a| a.name == "Hall").unwrap().id;
    let body = json!({ "name": "Babysitter", "expires_at": days(3), "pin": "4321", "kiosk": true, "scope": { "areas": [hall] } });
    let (st, _) = call(&t, "POST", "/api/guest_links", Some(&t.user), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "members can't create links");
    let (st, r) = call(&t, "POST", "/api/guest_links", Some(&t.admin), Some(json!({ "name": "x", "expires_at": days(40) })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "max 30 days: {r}");
    let (st, r) = call(&t, "POST", "/api/guest_links", Some(&t.admin), Some(json!({ "name": "x" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expiry required: {r}");
    let (st, r) = call(&t, "POST", "/api/guest_links", Some(&t.admin), Some(body), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let code = r["code"].as_str().unwrap().to_owned();
    let link_id = r["link"]["id"].as_str().unwrap().to_owned();
    assert_eq!((r["link"]["has_pin"].as_bool(), r["user"]["role"].as_str()), (Some(true), Some("guest")));
    // The list never carries the code or hashes.
    let (_, list) = call(&t, "GET", "/api/guest_links", Some(&t.admin), None, None).await;
    let text = list.to_string();
    assert!(!text.contains(&code) && !text.contains("hash"), "{text}");
    // Redeem: the PIN is asked for, a wrong one refused, the right one opens a guest session.
    let peer = Some("192.168.1.30:5000");
    let (st, r) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code })), peer).await;
    assert_eq!((st, r["pin_required"].as_bool()), (StatusCode::UNAUTHORIZED, Some(true)), "{r}");
    let (st, _) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code, "pin": "0000" })), peer).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // Local-only link: refused through the relay even with the right PIN.
    let (st, _) = call_relay(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code, "pin": "4321" }))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, r) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code, "pin": "4321" })), peer).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let guest = r["token"].as_str().unwrap().to_owned();
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&guest), None, None).await;
    assert_eq!((me["role"].as_str(), me["session"]["kiosk"].as_bool(), me["session"]["chat"].as_bool()), (Some("guest"), Some(true), Some(false)), "{me}");
    // Scoped to the hall; no chat, no tokens, no pairing, no MCP; nothing through the relay.
    let (_, states) = call(&t, "GET", "/api/states", Some(&guest), None, None).await;
    let mut ids: Vec<&str> = states.as_array().unwrap().iter().map(|s| s["entity_id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, vec!["light.hall", "lock.front"]);
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&guest), Some(json!({ "entity_id": "lock.front" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "guests never unlock");
    let (st, _) = call(&t, "GET", "/api/ai/conversations", Some(&guest), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/auth/tokens", Some(&guest), Some(json!({ "name": "keep" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/remote/pair", Some(&guest), Some(json!({ "base_url": "http://hub.local" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/mcp", Some(&guest), Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "guest sessions never reach MCP");
    let (st, _) = call_relay(&t, "GET", "/api/states", Some(&guest), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // Single use by default.
    let (st, _) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code, "pin": "4321" })), peer).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (_, list) = call(&t, "GET", "/api/guest_links", Some(&t.admin), None, None).await;
    assert_eq!((list[0]["sessions"].as_u64(), list[0]["uses"].as_u64()), (Some(1), Some(1)), "{list}");
    // Revoke: the session ends at once.
    let (st, _) = call(&t, "DELETE", &format!("/api/guest_links/{link_id}"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "DELETE", &format!("/api/guest_links/{link_id}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "GET", "/api/states", Some(&guest), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn remote_guest_link_works_through_the_relay_and_chat_is_opt_in() {
    let t = setup();
    let (_, r) = call(
        &t,
        "POST",
        "/api/guest_links",
        Some(&t.admin),
        Some(json!({ "name": "Airbnb", "expires_at": days(1), "remote": true, "chat": true, "single_use": false })),
        None,
    )
    .await;
    let code = r["code"].as_str().unwrap().to_owned();
    let (st, r) = call_relay(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code }))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let guest = r["token"].as_str().unwrap().to_owned();
    let (st, _) = call_relay(&t, "GET", "/api/states", Some(&guest), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "GET", "/api/ai/conversations", Some(&guest), None, None).await;
    assert_eq!(st, StatusCode::OK, "chat allowed on this link");
    // Reusable link: a second device.
    let (st, _) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code })), Some("192.168.1.31:5000")).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn view_as_is_admin_only_read_only_and_follows_scope_edits() {
    let t = setup();
    let kid_token = roles_home(&t);
    let kid = t.state.auth.users().into_iter().find(|u| u.username == "kid").unwrap();
    let tokens_before = t.state.auth.all_tokens().len();
    let (st, _) = call(&t, "GET", &format!("/api/users/{}/view_as", kid.id), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "GET", &format!("/api/users/{}/view_as", kid.id), Some(&kid_token), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", &format!("/api/users/{}/view_as", kid.id), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["counts"]["visible"].as_u64(), v["counts"]["controllable"].as_u64(), v["counts"]["sensitive"].as_u64()), (Some(1), Some(1), Some(0)), "{v}");
    assert_eq!(v["entities"][0]["entity_id"], "light.kid");
    assert_eq!(t.state.auth.all_tokens().len(), tokens_before, "no token minted");
    // Scope edit through the API: compiled permissions rebuild at once (view-as and the kid's own reads).
    let hall = t.state.hub.registry.areas().into_iter().find(|a| a.name == "Hall").unwrap().id;
    let (st, r) = call(
        &t,
        "PUT",
        &format!("/api/users/{}", kid.id),
        Some(&t.admin),
        Some(json!({ "scope": { "areas": [hall], "view_only": ["light.hall"], "deny": ["light.kid"] } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (_, v) = call(&t, "GET", &format!("/api/users/{}/view_as", kid.id), Some(&t.admin), None, None).await;
    let seen: Vec<(&str, bool, bool)> = v["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["entity_id"].as_str().unwrap(), e["control"].as_bool().unwrap(), e["sensitive_control"].as_bool().unwrap()))
        .collect();
    assert_eq!(seen, vec![("light.hall", false, false), ("lock.front", false, false)], "{v}");
    assert_eq!(v["areas"][0]["name"], "Hall");
    let (_, states) = call(&t, "GET", "/api/states", Some(&kid_token), None, None).await;
    assert!(!states.to_string().contains("light.kid"), "deny wins: {states}");
    let (st, _) = call(&t, "POST", "/api/services/light/turn_on", Some(&kid_token), Some(json!({ "entity_id": "light.hall" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "view only");
    // Bob (member, scope all, no grants) sees the lock but can't unlock it.
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let (_, v) = call(&t, "GET", &format!("/api/users/{}/view_as", bob.id), Some(&t.admin), None, None).await;
    let lock = v["entities"].as_array().unwrap().iter().find(|e| e["entity_id"] == "lock.front").unwrap().clone();
    assert_eq!((lock["sensitive"].as_bool(), lock["sensitive_control"].as_bool()), (Some(true), Some(false)), "{lock}");
}

#[tokio::test]
async fn notification_audience_on_post() {
    let t = setup();
    let kid = roles_home(&t);
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let (st, _) = call(&t, "POST", "/api/notifications", Some(&t.user), Some(json!({ "message": "hi", "audience": "admins" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "only admins target");
    let (st, _) = call(&t, "POST", "/api/notifications", Some(&t.admin), Some(json!({ "message": "hi", "audience": { "users": [] } })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, r) = call(
        &t,
        "POST",
        "/api/notifications",
        Some(&t.admin),
        Some(json!({ "message": "for bob", "notification_id": "b", "audience": { "users": [bob.id] } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (_, r) = call(&t, "GET", "/api/notifications", Some(&t.user), None, None).await;
    assert!(r.to_string().contains("for bob"));
    let (_, r) = call(&t, "GET", "/api/notifications", Some(&kid), None, None).await;
    assert!(!r.to_string().contains("for bob"), "{r}");
}
