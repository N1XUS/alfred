//! Selective factory reset over HTTP: owner only, home network only, fresh step-up even
//! at home, typed hub name; staged plan contents. Applying a plan is tested in
//! `core::reset::tests`.

use super::*;
use crate::core::reset;

struct R {
    t: T,
    owner: String,
    owner_id: String,
}

fn setup_owner() -> R {
    let mut t = setup_with(false);
    let auth = t.state.auth.clone();
    let o = auth.onboard("olivia", "password123", "Olivia", None, true).unwrap();
    let a = auth.create_user("adam", "password123", "Adam", true).unwrap();
    let b = auth.create_user("bob", "password123", "Bob", false).unwrap();
    t.admin = auth.issue(&a.id, "t", TokenKind::Session).unwrap();
    t.user = auth.issue(&b.id, "t", TokenKind::Session).unwrap();
    let owner = auth.issue(&o.id, "this browser", TokenKind::Session).unwrap();
    t.state.hub.set_core_config(crate::core::CoreConfig { location_name: "Maple House".into(), ..Default::default() }).unwrap();
    R { t, owner, owner_id: o.id }
}

async fn relay(t: &T, method: &str, uri: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-alfred-via", "relay")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:6000".parse::<SocketAddr>().unwrap()));
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

const HOME: Option<&str> = Some("192.168.1.20:5000");

fn fresh_start() -> Value {
    json!({ "categories": ["integrations", "devices", "history", "accounts", "sessions"], "keep_users": [], "backup_first": false, "confirm_name": "maple house" })
}

#[tokio::test]
async fn only_the_owner_sees_or_starts_a_reset() {
    let r = setup_owner();
    for tok in [&r.t.admin, &r.t.user] {
        let (st, _) = call(&r.t, "GET", "/api/reset/plan", Some(tok), None, HOME).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = call(&r.t, "POST", "/api/reset", Some(tok), Some(fresh_start()), HOME).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, v) = call(&r.t, "GET", "/api/reset/plan", Some(&r.owner), None, HOME).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["hub_name"], "Maple House");
    assert_eq!(v["allowed_here"], true);
    assert_eq!(v["categories"].as_array().unwrap().len(), reset::Category::ALL.len());
    let users = v["users"].as_array().unwrap();
    assert_eq!(users.len(), 3);
    let me = users.iter().find(|u| u["is_you"] == true).unwrap();
    assert_eq!(me["id"], json!(r.owner_id));
    assert_eq!(me["role"], "owner");
    assert!(!v.to_string().contains("password123"));
    assert!(!reset::is_staged(&r.t.state.hub.config_dir));
}

#[tokio::test]
async fn reset_needs_a_fresh_password_even_at_home_and_the_hub_name() {
    let r = setup_owner();
    let t = &r.t;
    // No step-up yet: challenged (the same 401 the app answers with its password dialog).
    let (st, v) = call(t, "POST", "/api/reset", Some(&r.owner), Some(fresh_start()), HOME).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["code"], "step_up_required");
    assert_eq!(v["step_up"]["action"], "system.factory_reset");
    assert!(!reset::is_staged(&t.state.hub.config_dir));
    let (st, _) = call(t, "POST", "/api/auth/step_up", Some(&r.owner), Some(json!({ "password": "wrong-one" })), HOME).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(t, "POST", "/api/reset", Some(&r.owner), Some(fresh_start()), HOME).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = call(t, "POST", "/api/auth/step_up", Some(&r.owner), Some(json!({ "password": "password123" })), HOME).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // Wrong name, unknown box, a backup that would be erased, keeping others without yourself.
    let mut b = fresh_start();
    b["confirm_name"] = json!("Home");
    let (st, v) = call(t, "POST", "/api/reset", Some(&r.owner), Some(b), HOME).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["message"], "Type the hub's name, Maple House, to confirm.", "{v}");
    assert_eq!((v["i18n"]["message"].as_str(), v["i18n"]["params"]["name"].as_str()), (Some("reset.error.confirm_name"), Some("Maple House")));
    let mut b = fresh_start();
    b["categories"] = json!(["everything"]);
    assert_eq!(call(t, "POST", "/api/reset", Some(&r.owner), Some(b), HOME).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    let mut b = fresh_start();
    b["categories"] = json!(["backups"]);
    b["backup_first"] = json!(true);
    let (st, v) = call(t, "POST", "/api/reset", Some(&r.owner), Some(b), HOME).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["i18n"]["message"], "reset.error.backup_erased", "{v}");
    assert!(v["message"].as_str().unwrap().contains("untick Backups"));
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap().id;
    let mut b = fresh_start();
    b["keep_users"] = json!([bob]);
    assert_eq!(call(t, "POST", "/api/reset", Some(&r.owner), Some(b), HOME).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!reset::is_staged(&t.state.hub.config_dir));

    // Keep my account and AI keys, start fresh otherwise; backup first.
    let erase: Vec<&str> = reset::Category::ALL.iter().map(|c| c.id()).filter(|c| *c != "ai" && *c != "backups").collect();
    let body = json!({ "categories": erase, "keep_users": [r.owner_id], "backup_first": true, "confirm_name": "Maple House" });
    let (st, v) = call(t, "POST", "/api/reset", Some(&r.owner), Some(body.clone()), HOME).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["restarting"], true);
    assert_eq!(v["signed_in"], true);
    assert_eq!(v["onboarding"], false);
    let backup = v["backup"].as_str().unwrap().to_owned();
    assert!(crate::core::backups::list(&t.state.hub).iter().any(|b| b.name == backup));
    let plan: reset::Plan = serde_json::from_slice(&std::fs::read(t.state.hub.config_dir.join(reset::PENDING)).unwrap()).unwrap();
    assert_eq!(plan.keep_users, vec![r.owner_id.clone()]);
    // The current sign-in survives (by id; the plan never holds a token).
    assert_eq!(plan.keep_tokens, vec![t.state.auth.token_info(&r.owner).unwrap().id]);
    assert!(!plan.erases(reset::Category::Ai) && plan.erases(reset::Category::Sessions));
    assert_eq!(plan.by.as_ref().unwrap().id, r.owner_id);
    let raw = std::fs::read_to_string(t.state.hub.config_dir.join(reset::PENDING)).unwrap();
    assert!(!raw.contains(&r.owner) && !raw.contains("password123"));
    // A second request while one is staged is refused; the hub restarts.
    let (st, _) = call(t, "POST", "/api/reset", Some(&r.owner), Some(body), HOME).await;
    assert_eq!(st, StatusCode::CONFLICT);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(t.state.hub.is_shutting_down());
}

#[tokio::test]
async fn reset_is_refused_through_remote_access_even_after_step_up() {
    let r = setup_owner();
    let t = &r.t;
    let (st, v) = relay(t, "POST", "/api/auth/step_up", &r.owner, Some(json!({ "password": "password123" }))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = relay(t, "POST", "/api/reset", &r.owner, Some(fresh_start())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!((v["error"].as_str(), v["i18n"]["message"].as_str()), (Some("forbidden"), Some("reset.error.remote")));
    assert_eq!(v["message"], "Resetting works only from your home network, not through remote access.");
    assert!(!reset::is_staged(&t.state.hub.config_dir));
    // The checklist can be looked at from away, but says it only works at home.
    let (st, v) = relay(t, "GET", "/api/reset/plan", &r.owner, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["allowed_here"], false);
    t.state.auth.audit.flush();
    let (entries, _) = t.state.auth.audit.list(&crate::auth::audit::Query { kind: Some("factory_reset".into()), ..Default::default() });
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].source.as_deref(), Some("relay"));
    assert!(!t.state.hub.is_shutting_down());
}

#[tokio::test]
async fn erasing_my_account_does_not_keep_my_sign_in() {
    let r = setup_owner();
    let t = &r.t;
    call(t, "POST", "/api/auth/step_up", Some(&r.owner), Some(json!({ "password": "password123" })), HOME).await;
    let (st, v) = call(t, "POST", "/api/reset", Some(&r.owner), Some(fresh_start()), HOME).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["onboarding"], true);
    assert_eq!(v["signed_in"], false);
    let plan: reset::Plan = serde_json::from_slice(&std::fs::read(t.state.hub.config_dir.join(reset::PENDING)).unwrap()).unwrap();
    assert!(plan.keep_tokens.is_empty() && plan.keep_users.is_empty() && plan.backup.is_none());
}
