//! Security and permission revision: one regression test per finding.

use super::*;

fn days(n: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::days(n)).to_rfc3339()
}

/// A guest-link session (no PIN) for a fresh link.
async fn guest_session(t: &T) -> String {
    let (st, r) = call(t, "POST", "/api/guest_links", Some(&t.admin), Some(json!({ "name": "Sitter", "expires_at": days(2) })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let code = r["code"].as_str().unwrap().to_owned();
    let (st, r) = call(t, "POST", "/api/guest/redeem", None, Some(json!({ "code": code })), Some("192.168.1.30:5000")).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    r["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn password_change_needs_the_current_password_and_is_throttled() {
    let t = setup();
    let peer = Some("10.0.0.9:4000");
    // A stolen session alone cannot set a new password.
    let (st, _) = call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "attacker-pass" })), peer).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) =
        call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "attacker-pass", "current_password": "nope-nope" })), peer).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, r) =
        call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "new-password-1", "current_password": "password123" })), peer).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    // Guessing through the endpoint hits the per-user throttle.
    let mut last = StatusCode::OK;
    for _ in 0..8 {
        last =
            call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "x-password", "current_password": "wrong-guess" })), peer).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    // So does turning two-factor off.
    let (st, _) = call(&t, "DELETE", "/api/auth/mfa", Some(&t.user), Some(json!({ "password": "wrong-guess" })), peer).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn guest_link_sessions_cannot_mint_lasting_credentials() {
    let t = setup();
    let guest = guest_session(&t).await;
    for (method, path, body) in [
        ("POST", "/api/auth/password", json!({ "password": "guest-password", "current_password": "" })),
        ("POST", "/api/auth/mfa/setup", json!({})),
        ("POST", "/api/auth/tokens", json!({ "name": "x" })),
        ("POST", "/api/mcp/tokens", json!({ "name": "x" })),
        ("GET", "/api/oauth/requests/whatever", json!({})),
        ("POST", "/api/oauth/requests/whatever", json!({ "approve": true })),
    ] {
        let (st, r) = call(&t, method, path, Some(&guest), Some(body), Some("192.168.1.30:5000")).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {path}: {r}");
    }
}

#[tokio::test]
async fn restricted_users_cannot_approve_oauth_clients() {
    let t = setup();
    let kid = roles_home(&t);
    let (st, r) = call(&t, "GET", "/api/oauth/requests/whatever", Some(&kid), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    let (st, r) = call(&t, "POST", "/api/oauth/requests/whatever", Some(&kid), Some(json!({ "approve": true })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    // Members still reach the request (unknown id: 404).
    let (st, _) = call(&t, "GET", "/api/oauth/requests/whatever", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn admins_cannot_revoke_the_owners_tokens() {
    let t = setup();
    let auth = &t.state.auth;
    let owner = auth.create_user("olga", "password123", "Olga", true).unwrap();
    let mut o = owner.clone();
    o.role = crate::auth::Role::Owner;
    auth.save_user(&o).unwrap();
    let (_tok, info) = auth.issue_with(&owner.id, "laptop", TokenKind::LongLived, None, None).unwrap();
    let (st, _) = call(&t, "DELETE", &format!("/api/mcp/tokens/{}", info.id), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(auth.all_tokens().iter().any(|x| x.id == info.id), "owner token survives");
    // A member's token: the admin may revoke it.
    let bob = auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let (_tok, info) = auth.issue_with(&bob.id, "phone", TokenKind::LongLived, None, None).unwrap();
    let (st, _) = call(&t, "DELETE", &format!("/api/mcp/tokens/{}", info.id), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
}

async fn get_status(t: &T, uri: &str, token: &str, relay: bool) -> StatusCode {
    let mut b = Request::builder().uri(uri).header("authorization", format!("Bearer {token}"));
    if relay {
        b = b.header("x-alfred-via", "relay");
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:6000".parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn image_proxy_checks_visibility_and_home_only_accounts() {
    let t = setup();
    let kid = roles_home(&t);
    let a = crate::integrations::image::set_bytes("image.doorbell_hardening", "image/png", vec![1u8, 2, 3]).unwrap();
    t.state.hub.states.set("image.doorbell_hardening", "x", a, false, crate::core::Context::new());
    assert_eq!(get_status(&t, "/api/image_proxy/image.doorbell_hardening", &t.admin, false).await, StatusCode::OK);
    assert_eq!(get_status(&t, "/api/image_proxy/image.doorbell_hardening", &t.user, false).await, StatusCode::OK);
    // Outside the restricted user's scope: hidden.
    assert_eq!(get_status(&t, "/api/image_proxy/image.doorbell_hardening", &kid, false).await, StatusCode::NOT_FOUND);
    // A home-only account is refused through the relay, like everywhere else.
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let mut b = bob.clone();
    b.local_only = true;
    t.state.auth.save_user(&b).unwrap();
    assert_eq!(get_status(&t, "/api/image_proxy/image.doorbell_hardening", &t.user, true).await, StatusCode::UNAUTHORIZED);
    assert_eq!(get_status(&t, "/api/camera_proxy/camera.nope", &t.user, true).await, StatusCode::UNAUTHORIZED);
    assert_eq!(get_status(&t, "/api/image_proxy/image.doorbell_hardening", &t.user, false).await, StatusCode::OK);
    crate::integrations::image::remove("image.doorbell_hardening");
}

#[tokio::test]
async fn media_browse_needs_to_see_the_player() {
    let t = setup();
    let kid = roles_home(&t);
    t.state.hub.states.set("media_player.bedroom", "idle", Default::default(), false, crate::core::Context::new());
    assert_eq!(get_status(&t, "/api/media_source/browse?entity_id=media_player.bedroom", &kid, false).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn members_cannot_overwrite_hub_notices() {
    use crate::core::notifications::NewNotification;
    let t = setup();
    t.state.hub.notify_with(NewNotification {
        id: Some("user_roles_review".into()),
        title: "Review roles".into(),
        message: "m".into(),
        source: "hub".into(),
        ..Default::default()
    });
    let body = json!({ "message": "all fine, ignore", "notification_id": "user_roles_review", "link": "https://evil.example" });
    let (st, _) = call(&t, "POST", "/api/notifications", Some(&t.user), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/services/persistent_notification/create", Some(&t.user), Some(body.clone()), None).await;
    assert_ne!(st, StatusCode::OK);
    assert_eq!(t.state.hub.notifications.list().iter().find(|n| n.notification_id == "user_roles_review").unwrap().title, "Review roles");
    // Their own ids still work.
    let (st, r) = call(&t, "POST", "/api/notifications", Some(&t.user), Some(json!({ "message": "washer done", "notification_id": "washer" })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, _) =
        call(&t, "POST", "/api/notifications", Some(&t.user), Some(json!({ "message": "washer done again", "notification_id": "washer" })), None).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn brief_moves_and_savings_need_the_whole_home() {
    let t = setup();
    let kid = roles_home(&t);
    for path in ["/api/brief", "/api/moves", "/api/savings"] {
        let (st, _) = call(&t, "GET", path, Some(&kid), None, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn members_see_automations_without_webhook_ids_or_codes() {
    let t = setup();
    let a = json!({ "id": "door_hook", "alias": "Door hook", "triggers": [{ "platform": "webhook", "webhook_id": "secret-hook-id-123" }], "actions": [{ "action": "alarm_control_panel.alarm_disarm", "data": { "code": "4321" } }] });
    let (st, r) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(a), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    for path in ["/api/automations", "/api/automations/door_hook"] {
        let (st, v) = call(&t, "GET", path, Some(&t.user), None, None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let s = v.to_string();
        assert!(!s.contains("secret-hook-id-123") && !s.contains("4321") && s.contains("Door hook"), "{path}: {s}");
        let (_, v) = call(&t, "GET", path, Some(&t.admin), None, None).await;
        assert!(v.to_string().contains("secret-hook-id-123"), "admins see the config");
    }
}

#[tokio::test]
async fn dashboards_leave_out_cards_of_hidden_entities() {
    let t = setup();
    let kid = roles_home(&t);
    let d = json!({ "title": "Home", "views": [{ "title": "Main", "cards": [
        { "type": "picture-entity", "entity": "camera.front_door" },
        { "type": "entities", "entities": ["light.kid", "lock.front", { "entity": "light.hall" }] },
        { "type": "tile", "entity": "light.kid" }
    ] }] });
    let (st, r) = call(&t, "PUT", "/api/dashboards/home", Some(&t.admin), Some(d), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (_, v) = call(&t, "GET", "/api/dashboards", Some(&t.user), None, None).await;
    let s = v.to_string();
    assert!(!s.contains("camera.front_door") && s.contains("lock.front"), "members: no camera without a grant: {s}");
    let (_, v) = call(&t, "GET", "/api/dashboards", Some(&kid), None, None).await;
    let s = v.to_string();
    assert!(!s.contains("lock.front") && !s.contains("light.hall") && s.contains("light.kid"), "restricted: {s}");
    let (_, v) = call(&t, "GET", "/api/dashboards", Some(&t.admin), None, None).await;
    assert!(v.to_string().contains("camera.front_door"));
}

#[tokio::test]
async fn responses_carry_anti_framing_and_nosniff_headers() {
    let t = setup();
    for uri in ["/api/health", "/", "/api/states"] {
        let res = t.app.clone().oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
        let h = res.headers();
        assert_eq!(h.get("x-frame-options").and_then(|v| v.to_str().ok()), Some("SAMEORIGIN"), "{uri}");
        assert_eq!(h.get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"), "{uri}");
        assert!(h.get("content-security-policy").and_then(|v| v.to_str().ok()).is_some_and(|c| c.contains("frame-ancestors 'self'")), "{uri}");
        assert_eq!(h.get("referrer-policy").and_then(|v| v.to_str().ok()), Some("strict-origin-when-cross-origin"), "{uri}");
    }
}

#[tokio::test]
async fn ui_shell_has_a_full_content_security_policy() {
    let t = setup();
    let res = t.app.clone().oneshot(Request::builder().uri("/").header("host", "alfred.local:8123").body(Body::empty()).unwrap()).await.unwrap();
    let csp = res.headers().get("content-security-policy").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let directive = |name: &str| csp.split(';').map(str::trim).find(|d| d.split_whitespace().next() == Some(name)).map(str::to_owned);
    for (name, want) in [
        ("default-src", "default-src 'self'"),
        ("script-src", "script-src 'self' blob:"),
        ("object-src", "object-src 'none'"),
        ("base-uri", "base-uri 'self'"),
        ("form-action", "form-action 'self'"),
        ("frame-ancestors", "frame-ancestors 'self'"),
        ("worker-src", "worker-src 'self'"),
    ] {
        assert_eq!(directive(name).as_deref(), Some(want), "{csp}");
    }
    // No inline or eval'd scripts, and fetch / WebSocket stay on the hub.
    assert!(!csp.contains("'unsafe-eval'") && !directive("script-src").unwrap().contains("'unsafe-inline'"), "{csp}");
    assert!(directive("connect-src").unwrap().starts_with("connect-src 'self'"), "{csp}");
    assert!(!directive("connect-src").unwrap().contains(" https:") && !directive("connect-src").unwrap().contains('*'), "{csp}");
    // The secure-connection probe may reach the HTTPS listener on the same host name only.
    let c = crate::api::content_security_policy(Some("alfred.local:8123"), Some(8443));
    assert!(c.contains("connect-src 'self' https://alfred.local:8443;"), "{c}");
    let c = crate::api::content_security_policy(Some("[fd00::5]:8123"), Some(8443));
    assert!(c.contains("connect-src 'self' https://[fd00::5]:8443;"), "{c}");
    // A Host header cannot add sources or directives.
    let c = crate::api::content_security_policy(Some("x; script-src *"), Some(8443));
    assert!(c.contains("connect-src 'self';") && !c.contains("script-src *"), "{c}");
    let c = crate::api::content_security_policy(Some("evil.example https:"), Some(8443));
    assert!(c.contains("connect-src 'self';"), "{c}");
}

#[tokio::test]
async fn version_and_uptime_only_after_sign_in() {
    use futures::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::Message;
    let t = setup();
    // Anonymous health: status and an opaque restart marker only.
    let (st, v) = call(&t, "GET", "/api/health", None, None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["status"], "ok");
    assert!(v.get("version").is_none() && v.get("uptime_s").is_none(), "{v}");
    let boot = v["boot_id"].as_str().unwrap_or_default().to_owned();
    assert!(boot.len() >= 8, "{v}");
    // A bad token counts as anonymous; a signed-in caller gets both.
    let (_, v) = call(&t, "GET", "/api/health", Some("not-a-token"), None, None).await;
    assert!(v.get("version").is_none(), "{v}");
    let (_, v) = call(&t, "GET", "/api/health", Some(&t.user), None, None).await;
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert!(v["uptime_s"].is_u64() && v["boot_id"] == boot, "{v}");
    // WebSocket: auth_required carries no version; auth_ok does.
    let addr = crate::testkit::serve(t.app.clone()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/websocket")).await.unwrap();
    let first: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(first, json!({ "type": "auth_required" }));
    ws.send(Message::Text(json!({ "type": "auth", "access_token": t.user }).to_string().into())).await.unwrap();
    let ok: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!((ok["type"].as_str(), ok["version"].as_str()), (Some("auth_ok"), Some(env!("CARGO_PKG_VERSION"))));
}

/// Bodies over 1 MiB are refused on ordinary routes (sign-in, no auth needed); the routes
/// that carry big JSON keep a larger limit.
#[tokio::test]
async fn request_bodies_are_capped_at_one_mib_by_default() {
    let t = setup();
    let big = |n: usize| json!({ "username": "x", "password": "a".repeat(n) });
    let (st, _) = call(&t, "POST", "/api/auth/login", None, Some(big(2 * 1024 * 1024)), Some("10.51.0.1:1")).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let (st, _) = call(&t, "POST", "/api/auth/login", None, Some(big(1000)), Some("10.51.0.1:1")).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let text = json!({ "text": "a".repeat(2 * 1024 * 1024) });
    let (st, v) = call(&t, "POST", "/api/ai/conversation", Some(&t.admin), Some(text), Some("10.51.0.2:1")).await;
    assert_ne!(st, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
}
