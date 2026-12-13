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
    let (st, _) = call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "attacker-pass", "current_password": "nope-nope" })), peer).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, r) = call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "new-password-1", "current_password": "password123" })), peer).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    // Guessing through the endpoint hits the per-user throttle.
    let mut last = StatusCode::OK;
    for _ in 0..8 {
        last = call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "x-password", "current_password": "wrong-guess" })), peer).await.0;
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
