//! Setup journey (`/api/journey`, docs/journey.md): steps derived from state, snooze / dismiss / restore,
//! audience (admins all, members only `phone`, guests none) and the offline chat's `setup` card.

use super::*;
use crate::auth::Role;
use crate::journey::Facts;

fn ids(v: &Value) -> Vec<String> {
    v["steps"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect()
}

fn done(v: &Value, id: &str) -> bool {
    v["steps"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()["done"].as_bool().unwrap()
}

fn user_with_role(t: &T, name: &str, role: Role) -> String {
    let mut u = t.state.auth.create_user(name, "password123", name, false).unwrap();
    u.role = role;
    if role == Role::Guest {
        u.expires_at = Some(chrono::Utc::now() + chrono::Duration::days(1));
    }
    t.state.auth.save_user(&u).unwrap();
    t.state.auth.issue(&u.id, "t", TokenKind::Session).unwrap()
}

fn uid(t: &T, token: &str) -> String {
    t.state.auth.validate(token).unwrap().id
}

#[tokio::test]
async fn each_step_is_derived_from_state() {
    let t = setup();
    let hub = &t.state.hub;
    let admin = uid(&t, &t.admin);
    let f = |secure: bool| Facts::gather_with(hub, &admin, t.state.ai.setup_ok(), secure, true);
    assert_eq!(f(false), Facts::default(), "fresh hub: nothing done");

    hub.storage.set(crate::house::K_PLAN, &crate::house::demo::plan()).unwrap();
    assert!(f(false).house);

    let mut c = hub.core_config();
    c.latitude = 50.45;
    c.longitude = 30.52;
    c.location_confirmed = true;
    hub.set_core_config(c).unwrap();
    assert!(f(false).home_location);

    assert!(!f(false).zones);
    crate::integrations::zone::create(hub, serde_json::from_value(json!({ "name": "Work", "latitude": 50.4, "longitude": 30.5 })).unwrap()).unwrap();
    assert!(f(false).zones);

    let ai = crate::ai::AiConfig { provider: "anthropic".into(), ..Default::default() };
    t.state.ai.set_config(ai, Some("sk-ant-api03-test".into())).unwrap();
    assert!(f(false).ai, "configured, never checked");
    hub.storage.set("ai/check", &json!({ "ok": false, "at": chrono::Utc::now() })).unwrap();
    assert!(!f(false).ai, "last check failed");
    // Changing the key makes it untested again.
    t.state.ai.set_config(t.state.ai.config(), Some("sk-ant-api03-other".into())).unwrap();
    assert!(f(false).ai);

    assert!(!f(false).secure, "the hub serves HTTPS and this page is plain http");
    assert!(f(true).secure, "client on a secure page");
    assert!(Facts::gather_with(hub, &admin, true, false, false).secure, "no HTTPS on the hub: nothing to switch to");

    assert!(!f(false).phone);
    let other = crate::mobile::Device { id: "p1".into(), user_id: uid(&t, &t.user), created_at: chrono::Utc::now(), ..Default::default() };
    crate::mobile::Mobile::of(hub).save(&other).unwrap();
    assert!(!f(false).phone, "someone else's phone does not count");
    crate::mobile::Mobile::of(hub).save(&crate::mobile::Device { id: "p2".into(), user_id: admin.clone(), ..other }).unwrap();
    assert!(f(false).phone);

    // The API reports the same.
    let (st, v) = call(&t, "GET", "/api/journey?secure=1", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(ids(&v).iter().all(|id| done(&v, id)), "{v}");
    assert!(v["next"].is_null());
}

#[tokio::test]
async fn snooze_dismiss_restore_over_the_api() {
    let t = setup();
    let (st, v) = call(&t, "GET", "/api/journey", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["next"]["id"], "house");
    assert_eq!(ids(&v), ["house", "home_location", "zones", "ai", "secure_connection", "phone"]);

    let (st, v) = call(&t, "POST", "/api/journey/house/snooze", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let snoozed = v["steps"][0]["snoozed_until"].as_str().unwrap();
    let until = chrono::DateTime::parse_from_rfc3339(snoozed).unwrap().with_timezone(&chrono::Utc);
    assert!(until > chrono::Utc::now() + chrono::Duration::days(2) && until <= chrono::Utc::now() + chrono::Duration::days(3));
    // Snoozed the shown step: nothing new today.
    let (_, v) = call(&t, "GET", "/api/journey", Some(&t.admin), None, None).await;
    assert!(v["next"].is_null(), "{v}");

    let (st, v) = call(&t, "POST", "/api/journey/zones/dismiss", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["steps"][2]["dismissed"], true);
    let (st, v) = call(&t, "POST", "/api/journey/zones/restore", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["steps"][2]["dismissed"], false);

    let (st, _) = call(&t, "POST", "/api/journey/nope/dismiss", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&t, "GET", "/api/journey", None, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn members_see_only_their_phone_guests_nothing() {
    let t = setup();
    let (st, v) = call(&t, "GET", "/api/journey", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), ["phone"]);
    assert_eq!(v["next"]["id"], "phone");
    let (st, _) = call(&t, "POST", "/api/journey/ai/dismiss", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/journey/phone/snooze", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);

    for (name, role) in [("gus", Role::Guest), ("kid", Role::Restricted)] {
        let tok = user_with_role(&t, name, role);
        let (st, v) = call(&t, "GET", "/api/journey", Some(&tok), None, None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert!(ids(&v).is_empty() && v["next"].is_null(), "{name}: {v}");
        let (st, _) = call(&t, "POST", "/api/journey/phone/snooze", Some(&tok), None, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{name}");
    }
}

#[tokio::test]
async fn offline_chat_offers_the_ai_setup_card_to_admins_only() {
    let t = setup();
    let body = json!({ "text": "write me a poem about autumn" });
    let (st, v) = call(&t, "POST", "/api/ai/conversation", Some(&t.admin), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["local"], true);
    assert_eq!(v["hints"], json!([{ "kind": "setup", "step": "ai" }]), "{v}");
    // Stored with the message, so the card is there when the chat is opened again.
    let (_, c) = call(&t, "GET", &format!("/api/ai/conversations/{}", v["conversation_id"].as_str().unwrap()), Some(&t.admin), None, None).await;
    assert_eq!(c["messages"][1]["hints"][0]["kind"], "setup", "{c}");

    let (st, v) = call(&t, "POST", "/api/ai/conversation", Some(&t.user), Some(body), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.get("hints").is_none(), "members can't set up the assistant: {v}");
    assert!(v["reply"].as_str().unwrap().contains("Settings"), "the text pointer stays");
}
