//! Account and credential changes: fresh step-up, phone tokens, your own account.

use super::*;

fn admin_id(t: &T) -> String {
    t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap().id
}

fn make_owner(t: &T) -> (String, String) {
    let auth = &t.state.auth;
    let mut o = auth.create_user("olga", "password123", "Olga", true).unwrap();
    o.role = crate::auth::Role::Owner;
    auth.save_user(&o).unwrap();
    let tok = auth.issue(&o.id, "t", TokenKind::Session).unwrap();
    auth.mark_step_up(&tok);
    (o.id, tok)
}

/// Creating users, invites, guest links, tokens and pairings needs the password
/// re-entered recently, at home too: a copied session token alone is not enough.
#[tokio::test]
async fn account_changes_need_a_fresh_password_at_home_too() {
    let t = setup();
    t.state.auth.backdate_step_up(&t.admin, 600);
    let home = Some("192.168.1.9:4000");
    let tries: Vec<(&str, &str, Value)> = vec![
        ("POST", "/api/users", json!({ "username": "eve", "password": "password123", "name": "Eve" })),
        ("POST", "/api/invites", json!({ "role": "member" })),
        ("POST", "/api/guest_links", json!({ "name": "Cleaner", "hours": 2 })),
        ("POST", "/api/auth/tokens", json!({ "name": "keep" })),
        ("POST", "/api/mcp/tokens", json!({ "name": "agent", "scope": "read" })),
        ("POST", "/api/remote/pair", json!({ "base_url": "http://hub.local" })),
    ];
    for (m, uri, body) in &tries {
        let (st, r) = call(&t, m, uri, Some(&t.admin), Some(body.clone()), home).await;
        assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{m} {uri}: {r}");
    }
    assert!(!t.state.auth.users().iter().any(|u| u.username == "eve"));
    // Reading is fine without it.
    let (st, _) = call(&t, "GET", "/api/users", Some(&t.admin), None, home).await;
    assert_eq!(st, StatusCode::OK);
    // After entering the password, the same request goes through.
    let (st, _) = call(&t, "POST", "/api/auth/step_up", Some(&t.admin), Some(json!({ "password": "password123" })), home).await;
    assert_eq!(st, StatusCode::OK);
    let (st, r) = call(&t, "POST", "/api/users", Some(&t.admin), Some(tries[0].2.clone()), home).await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// Signing in with the password counts as a fresh step-up.
#[tokio::test]
async fn signing_in_counts_as_a_fresh_password() {
    let t = setup();
    let (st, v) = call(&t, "POST", "/api/auth/login", None, Some(json!({ "username": "admin", "password": "password123" })), Some("192.168.1.9:4000")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let tok = v["token"].as_str().unwrap().to_owned();
    let (st, r) = call(&t, "POST", "/api/users", Some(&tok), Some(json!({ "username": "eve", "password": "password123", "name": "Eve" })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// A phone's token is revoked with the phone: it cannot create users, invites, guest
/// links, pairings, nor use MCP (where it could mint tokens).
#[tokio::test]
async fn phone_tokens_cannot_create_accounts_links_or_use_mcp() {
    let t = setup();
    let phone = t.state.auth.issue(&admin_id(&t), "iPhone", TokenKind::Mobile).unwrap();
    t.state.auth.mark_step_up(&phone);
    for (uri, body) in [
        ("/api/users", json!({ "username": "eve", "password": "password123", "name": "Eve" })),
        ("/api/invites", json!({ "role": "admin" })),
        ("/api/guest_links", json!({ "name": "x", "hours": 2 })),
        ("/api/remote/pair", json!({ "base_url": "http://hub.local" })),
    ] {
        let (st, r) = call(&t, "POST", uri, Some(&phone), Some(body), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{uri}: {r}");
    }
    let (st, _) = call(&t, "POST", "/api/mcp", Some(&phone), Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // The phone app's own reads still work.
    let (st, _) = call(&t, "GET", "/api/states", Some(&phone), None, None).await;
    assert_eq!(st, StatusCode::OK);
}

/// Your own account: password only with the current one, two-factor off only with the
/// password, and an admin cannot lift their own home-only rule or end date.
#[tokio::test]
async fn own_account_changes_need_the_proper_path() {
    let t = setup();
    let id = admin_id(&t);
    let (st, r) = call(&t, "PUT", &format!("/api/users/{id}"), Some(&t.admin), Some(json!({ "password": "new-password-1" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert!(t.state.auth.login("admin", "password123", "1.1.1.1", true).is_ok(), "password unchanged");
    let (st, r) = call(&t, "DELETE", &format!("/api/users/{id}/mfa"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    // Home-only admin cannot lift it themselves; the owner can.
    let mut a = t.state.auth.user(&id).unwrap();
    a.local_only = true;
    t.state.auth.save_user(&a).unwrap();
    let (st, r) = call(&t, "PUT", &format!("/api/users/{id}"), Some(&t.admin), Some(json!({ "local_only": false })), Some("192.168.1.9:4000")).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert!(t.state.auth.user(&id).unwrap().local_only);
    let (_, owner) = make_owner(&t);
    let (st, r) = call(&t, "PUT", &format!("/api/users/{id}"), Some(&owner), Some(json!({ "local_only": false })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert!(!t.state.auth.user(&id).unwrap().local_only);
}
