//! Owner actions that run code or move the whole home: fresh step-up, no phone tokens;
//! integrations that run commands: owner only.

use super::*;

fn owner(t: &T) -> (String, String) {
    let auth = &t.state.auth;
    let mut o = auth.create_user("olga", "password123", "Olga", true).unwrap();
    o.role = crate::auth::Role::Owner;
    auth.save_user(&o).unwrap();
    let tok = auth.issue(&o.id, "t", TokenKind::Session).unwrap();
    (o.id, tok)
}

const NAME: &str = "alfred-backup-20261208-033000.tar.gz";

/// Without a fresh password (at home too) these are refused with step_up_required;
/// a phone token is refused outright.
#[tokio::test]
async fn installing_restoring_and_downloading_need_a_fresh_password() {
    let t = setup();
    let (oid, tok) = owner(&t);
    let tries: Vec<(&str, String, Option<Value>)> = vec![
        ("GET", format!("/api/backups/{NAME}"), None),
        ("GET", "/api/backup".into(), None),
        ("POST", "/api/dashboard_resources".into(), Some(json!({ "name": "Card", "content": "export {};" }))),
        ("PUT", "/api/dashboard_resources/settings".into(), Some(json!({ "disabled": false }))),
        ("PUT", "/api/dashboard_resources/none".into(), Some(json!({ "enabled": true }))),
        ("POST", format!("/api/backups/{NAME}/restore"), Some(json!({}))),
        ("PUT", "/api/backups/config".into(), Some(json!({ "keep": 3 }))),
        ("POST", "/api/system/update/install".into(), None),
        ("PUT", "/api/system/update/config".into(), Some(json!({ "allow_unsigned": true }))),
        ("POST", "/api/plugins/install".into(), Some(json!({ "source": "/nonexistent/plugin" }))),
        ("PUT", "/api/plugins/registry".into(), Some(json!({ "registries": [] }))),
    ];
    for (m, uri, body) in &tries {
        let (st, r) = call(&t, m, uri, Some(&tok), body.clone(), Some("192.168.1.9:4000")).await;
        assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{m} {uri}: {r}");
    }
    assert!(!crate::update::allow_unsigned(&t.state.hub.storage), "nothing changed");
    let phone = t.state.auth.issue(&oid, "iPhone", TokenKind::Mobile).unwrap();
    t.state.auth.mark_step_up(&phone);
    for (m, uri, body) in &tries {
        let (st, r) = call(&t, m, uri, Some(&phone), body.clone(), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {uri}: {r}");
    }
    // After the password: past the gate (the handlers' own answers).
    let (st, _) = call(&t, "POST", "/api/auth/step_up", Some(&tok), Some(json!({ "password": "password123" })), None).await;
    assert_eq!(st, StatusCode::OK);
    for (m, uri, body) in &tries {
        let (st, r) = call(&t, m, uri, Some(&tok), body.clone(), None).await;
        assert_ne!(st, StatusCode::UNAUTHORIZED, "{m} {uri}: {r}");
    }
}

/// Integrations that run shell commands: owner only, with a fresh password.
#[tokio::test]
async fn command_line_integrations_are_owner_only() {
    let t = setup();
    let body = json!({ "title": "Uptime", "options": { "kind": "sensor", "name": "Uptime", "command": "true" } });
    let (st, r) = call(&t, "POST", "/api/integrations/command_line/entries", Some(&t.admin), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "admin: {r}");
    let (_, tok) = owner(&t);
    let (st, r) = call(&t, "POST", "/api/integrations/command_line/entries", Some(&tok), Some(body.clone()), None).await;
    assert_eq!((st, r["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")), "{r}");
    t.state.auth.mark_step_up(&tok);
    let (st, r) = call(&t, "POST", "/api/integrations/command_line/entries", Some(&tok), Some(body), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let id = t.state.integrations.entries().into_iter().find(|e| e.domain == "command_line").expect("created").entry_id;
    // Editing: the admin is refused too.
    let (st, _) = call(&t, "PUT", &format!("/api/integrations/entries/{id}"), Some(&t.admin), Some(json!({ "options": { "command": "id" } })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Other integrations: admins as before.
    let (st, r) = call(&t, "POST", "/api/integrations/template/entries", Some(&t.admin), Some(json!({ "title": "x", "options": {} })), None).await;
    assert_ne!(st, StatusCode::FORBIDDEN, "{r}");
}
