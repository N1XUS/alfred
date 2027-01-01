//! API authorization regression tests (in-process router, no network).

use super::{router, App, AppState};
use crate::auth::{Auth, TokenKind};
use crate::core::{storage::Storage, Hub};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt as _;

struct T {
    app: axum::Router,
    state: AppState,
    admin: String,
    user: String,
    _dir: tempfile::TempDir,
}

fn setup_with(users: bool) -> T {
    setup_full(users, None)
}

/// `only`: run with just these integrations (instead of the built-ins).
fn setup_full(users: bool, only: Option<Vec<Arc<dyn crate::integrations::Integration>>>) -> T {
    let (storage, dir) = Storage::temp();
    let hub = Hub::new(storage.clone(), dir.path().to_owned()).unwrap();
    let engine = crate::automation::Engine::new(hub.clone());
    let integrations = match only {
        Some(list) => crate::integrations::IntegrationManager::with_integrations(hub.clone(), list),
        None => crate::integrations::IntegrationManager::new(hub.clone()),
    };
    let plugins = crate::plugins::PluginManager::new(hub.clone());
    let store = crate::plugins::registry::Registry::new(plugins.clone());
    let ai = crate::ai::Assistant::new(hub.clone(), engine.clone());
    let auth = Arc::new(Auth::new(storage));
    let remote = crate::remote::Remote::new(hub.clone(), 0);
    let discovery = crate::discovery::Discovery::new(hub.clone(), integrations.clone(), plugins.clone(), Default::default());
    let (mut admin, mut user) = (String::new(), String::new());
    if users {
        let a = auth.create_user("admin", "password123", "Admin", true).unwrap();
        let u = auth.create_user("bob", "password123", "Bob", false).unwrap();
        admin = auth.issue(&a.id, "t", TokenKind::Session).unwrap();
        user = auth.issue(&u.id, "t", TokenKind::Session).unwrap();
        // As after a real sign-in (the password was just entered).
        auth.mark_step_up(&admin);
        auth.mark_step_up(&user);
    }
    let flows = crate::flows::FlowManager::new(integrations.clone(), plugins.clone());
    let terminal = crate::terminal::Terminal::new(hub.storage.clone(), true, dir.path());
    let state = AppState(Arc::new(App { hub, engine, integrations, plugins, store, ai, auth, remote, cfg: Default::default(), discovery, flows, terminal }));
    T { app: router(state.clone()), state, admin, user, _dir: dir }
}

fn setup() -> T {
    setup_with(true)
}

async fn call(t: &T, method: &str, uri: &str, token: Option<&str>, body: Option<Value>, peer: Option<&str>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    let mut req = match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())).unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    if let Some(p) = peer {
        req.extensions_mut().insert(ConnectInfo(p.parse::<SocketAddr>().unwrap()));
    }
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn spotify_callback_is_the_generic_oauth2_callback() {
    let t = setup();
    // Spotify apps registered before the move redirect here; no session needed.
    for path in ["/api/oauth2/callback", "/api/spotify/callback"] {
        let req = Request::builder().uri(format!("{path}?code=c&state=0123456789abcdef0123456789abcdef")).body(Body::empty()).unwrap();
        let res = t.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(body.contains("Sign-in failed: unknown or expired authorization request"), "{path}: {body}");
    }
}

#[tokio::test]
async fn query_token_only_on_stream_endpoints() {
    let t = setup();
    let (st, _) = call(&t, "GET", &format!("/api/states?access_token={}", t.admin), None, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(&t, "GET", "/api/states", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn states_write_is_admin_only() {
    let t = setup();
    let body = json!({ "state": "on" });
    let (st, _) = call(&t, "POST", "/api/states/sensor.x", Some(&t.user), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/states/sensor.x", Some(&t.admin), Some(body), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "DELETE", "/api/states/sensor.x", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn sensitive_services_are_admin_only() {
    let t = setup();
    let (st, v) = call(&t, "POST", "/api/services/rest/call", Some(&t.user), Some(json!({ "url": "http://169.254.169.254/" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    let (st, _) = call(&t, "POST", "/api/services/mqtt/publish", Some(&t.user), Some(json!({ "topic": "x" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // setup interview answers and brief actions change the house / automations
    for path in [
        "/api/services/onboarding/answer",
        "/api/services/onboarding/describe",
        "/api/services/brief/undo",
        "/api/services/brief/pause",
        "/api/services/brief/set_evening",
        "/api/services/brief/send_evening",
        "/api/services/smart_charge/set",
        "/api/services/smart_charge/remove",
        "/api/services/savings/analyze",
    ] {
        let (st, v) = call(&t, "POST", path, Some(&t.user), Some(json!({})), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}: {v}");
    }
    // Ordinary services are fine (homeassistant.turn_on on nothing).
    let (st, v) = call(&t, "POST", "/api/services/homeassistant/turn_on", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn integration_secrets_redacted_for_non_admins() {
    let t = setup();
    let entry = crate::integrations::ConfigEntry {
        entry_id: "e1".into(),
        domain: "mqtt".into(),
        title: "MQTT".into(),
        options: json!({ "host": "broker", "password": "hunter2", "api_token": "tok" }).as_object().unwrap().clone(),
        enabled: false,
    };
    t.state.hub.storage.set("config_entries/e1", &entry).unwrap();
    let find = |v: &Value| v.as_array().unwrap().iter().find(|i| i["domain"] == "mqtt").unwrap()["entries"][0].clone();
    // Non-admins see that it is set up, not how (hosts, accounts…).
    let (_, v) = call(&t, "GET", "/api/integrations", Some(&t.user), None, None).await;
    let e = find(&v);
    assert_eq!(e["options"], json!({}), "{e}");
    // Admins too: secrets are write-only.
    let (_, v) = call(&t, "GET", "/api/integrations", Some(&t.admin), None, None).await;
    assert_eq!(find(&v)["options"]["password"], super::REDACTED);
}

#[test]
fn reconfigure_keeps_secrets() {
    let schema = json!({ "properties": { "password": { "format": "password" }, "authentication": { "enum": ["basic", "digest"] }, "host": {} } });
    let old = json!({ "host": "a", "password": "hunter2", "api_token": "tok", "local_key": "k", "authentication": "digest" }).as_object().unwrap().clone();
    // The form sends the placeholder back, omits another secret, clears one with null, edits the rest.
    let mut new = json!({ "host": "b", "password": super::REDACTED, "local_key": null, "authentication": "basic" }).as_object().unwrap().clone();
    super::keep_secrets(&mut new, &old, Some(&schema));
    assert_eq!(Value::Object(new), json!({ "host": "b", "password": "hunter2", "api_token": "tok", "authentication": "basic" }));
    // A new secret replaces the stored one; non-secret schema keys are never redacted.
    let mut new = json!({ "host": "b", "password": "new" }).as_object().unwrap().clone();
    super::keep_secrets(&mut new, &old, Some(&schema));
    assert_eq!(new["password"], "new");
    let mut shown = old.clone();
    super::redact_options(&mut shown, Some(&schema));
    assert_eq!(shown["authentication"], "digest");
    assert_eq!(shown["password"], super::REDACTED);
}

#[test]
fn redaction_rules() {
    let mut o = json!({ "user": "a", "pass_phrase": "x", "local_key": "k", "secret": "s", "name": "n" }).as_object().unwrap().clone();
    let schema = json!({ "properties": { "pass_phrase": { "format": "password" } } });
    super::redact_options(&mut o, Some(&schema));
    assert_eq!(o["user"], "a");
    assert_eq!(o["name"], "n");
    for k in ["pass_phrase", "local_key", "secret"] {
        assert_eq!(o[k], super::REDACTED, "{k}");
    }
}

#[tokio::test]
async fn key_returning_and_config_services_need_admin() {
    let t = setup();
    for path in ["/api/services/tuya/cloud_import", "/api/services/tuya/refresh_keys", "/api/services/zigbee2mqtt/set_options"] {
        let (st, v) = call(&t, "POST", path, Some(&t.user), Some(json!({ "base_url": "http://127.0.0.1:1" })), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}: {v}");
    }
}

#[tokio::test]
async fn firing_events_requires_admin() {
    let t = setup();
    let mut rx = t.state.hub.bus.subscribe();
    let (st, _) = call(&t, "POST", "/api/events/state_changed", Some(&t.user), Some(json!({ "entity_id": "lock.front" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/events/my_event", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/events/my_event", Some(&t.admin), Some(json!({ "x": 1 })), None).await;
    assert_eq!(st, StatusCode::OK);
    let ev = crate::core::bus::recv(&mut rx).await.unwrap();
    assert_eq!(ev.event_type, "my_event", "only the admin's event was fired");
    // Users may report a scanned tag (mobile apps).
    let (st, _) = call(&t, "POST", "/api/events/tag_scanned", Some(&t.user), Some(json!({ "tag_id": "abc" })), None).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn plugin_secrets_redacted_for_admins_and_kept_on_save() {
    let t = setup();
    let pdir = t.state.hub.config_dir.join("plugins/sec");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(pdir.join("plugin.toml"), "id = \"sec\"\nname = \"Sec\"\ncommand = [\"false\"]\n[config_schema.properties.api_key]\ntype = \"string\"\nformat = \"password\"\n[config_schema.properties.host]\ntype = \"string\"\n").unwrap();
    t.state.hub.storage.set("plugin_disabled/sec", &true).unwrap();
    t.state.hub.storage.set("plugin_options/sec", &json!({ "api_key": "s3cret", "host": "h" })).unwrap();
    t.state.plugins.start().await;
    for who in [&t.admin, &t.user] {
        let (st, v) = call(&t, "GET", "/api/plugins", Some(who), None, None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        if *who == t.admin {
            assert_eq!(v[0]["options"]["api_key"], super::REDACTED, "{v}");
            assert_eq!(v[0]["options"]["host"], "h");
        } else {
            assert_eq!(v[0]["options"], json!({}), "non-admins: no options at all: {v}");
        }
        let (_, v) = call(&t, "GET", "/api/integrations", Some(who), None, None).await;
        assert!(!v.to_string().contains("s3cret"), "{v}");
    }
    // Saving the shown form back keeps the stored secret.
    let (st, v) = call(&t, "PUT", "/api/plugins/sec/options", Some(&t.admin), Some(json!({ "api_key": super::REDACTED, "host": "h2" })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["options"]["api_key"], super::REDACTED, "{v}");
    let _ = t.state.plugins.stop("sec").await;
    assert_eq!(Value::Object(t.state.plugins.options("sec")), json!({ "api_key": "s3cret", "host": "h2" }));
}

#[test]
fn nested_secrets_redacted_and_kept() {
    let schema = json!({ "properties": { "devices": { "format": "textarea" }, "cloud_devices": {} } });
    let yaml = "- device_id: a1\n  local_key: aaaaaaaaaaaaaaaa\n  name: Lamp\n- device_id: b2\n  key: bbbbbbbbbbbbbbbb\n";
    let old = json!({
        "devices": yaml,
        "cloud_devices": [{ "device_id": "a1", "local_key": "k1", "nested": { "token": "t" } }, { "device_id": "b2", "local_key": "k2" }],
        "hosts": [{ "host": "h", "auth": { "password": "p" } }]
    })
    .as_object()
    .unwrap()
    .clone();
    let mut shown = old.clone();
    super::redact_options(&mut shown, Some(&schema));
    let text = serde_json::to_string(&shown).unwrap();
    for s in ["aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb", "k1", "k2", "\"t\"", "\"p\""] {
        assert!(!text.contains(s), "{s} leaked: {text}");
    }
    assert_eq!(shown["cloud_devices"][0]["device_id"], "a1");
    assert!(shown["devices"].as_str().unwrap().contains("Lamp"));

    // Round trip unchanged: everything restored, the YAML text verbatim.
    let mut back = shown.clone();
    super::keep_secrets(&mut back, &old, Some(&schema));
    assert_eq!(back, old);

    // Edited and reordered lists: secrets follow their device, new values win.
    let mut edited = shown.clone();
    edited["cloud_devices"] =
        json!([{ "device_id": "b2", "local_key": super::REDACTED }, { "device_id": "a1", "local_key": "new", "nested": { "token": super::REDACTED } }]);
    let devs: Value = serde_json::from_str(shown["devices"].as_str().unwrap()).unwrap();
    let mut devs = devs.as_array().unwrap().clone();
    devs[0]["name"] = json!("Desk lamp");
    edited["devices"] = json!(serde_json::to_string(&devs).unwrap());
    super::keep_secrets(&mut edited, &old, Some(&schema));
    assert_eq!(
        edited["cloud_devices"],
        json!([{ "device_id": "b2", "local_key": "k2" }, { "device_id": "a1", "local_key": "new", "nested": { "token": "t" } }])
    );
    let devs: Value = serde_json::from_str(edited["devices"].as_str().unwrap()).unwrap();
    assert_eq!(devs[0], json!({ "device_id": "a1", "local_key": "aaaaaaaaaaaaaaaa", "name": "Desk lamp" }));
    assert_eq!(devs[1]["key"], "bbbbbbbbbbbbbbbb");
}

#[tokio::test]
async fn non_admin_info_is_limited() {
    let t = setup();
    let (_, v) = call(&t, "GET", "/api/system", Some(&t.user), None, None).await;
    assert!(v.get("config_dir").is_none());
    let (_, v) = call(&t, "GET", "/api/system", Some(&t.admin), None, None).await;
    assert!(v.get("config_dir").is_some());
    let (_, v) = call(&t, "GET", "/api/ai/config", Some(&t.user), None, None).await;
    assert!(v.get("base_url").is_none() && v.get("system_prompt_extra").is_none(), "{v}");
    let (st, _) = call(&t, "POST", "/api/ai/automation", Some(&t.user), Some(json!({ "prompt": "x" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/ai/insights", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // The preview holds the owner's notes and device names.
    let (st, _) = call(&t, "GET", "/api/ai/preview", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", "/api/ai/preview", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["sent_to"].is_null() && v["chat"]["data"].is_string(), "{v}");
    let (st, _) = call(&t, "GET", "/api/ai/usage", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", "/api/ai/usage", Some(&t.admin), None, None).await;
    assert_eq!((st, v["cost"].as_f64(), v["limit_reached"].as_bool()), (StatusCode::OK, Some(0.0), Some(false)), "{v}");
}

#[tokio::test]
async fn conversations_are_private() {
    let t = setup();
    // Admin's conversation via the offline engine (no AI provider configured).
    let (st, v) = call(&t, "POST", "/api/ai/conversation", Some(&t.admin), Some(json!({ "text": "hello" })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["conversation_id"].as_str().unwrap().to_owned();
    // Bob can neither continue nor delete it.
    let (st, _) = call(&t, "POST", "/api/ai/conversation", Some(&t.user), Some(json!({ "text": "hi", "conversation_id": id })), None).await;
    assert_ne!(st, StatusCode::OK);
    let (st, _) = call(&t, "DELETE", &format!("/api/ai/conversations/{id}"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(t.state.ai.conversation(&id).is_some());
    let (st, _) = call(&t, "DELETE", &format!("/api/ai/conversations/{id}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn onboarding_needs_setup_code_unless_local() {
    let t = setup_with(false);
    let body = json!({ "username": "owner", "password": "password123" });
    // Remote (also: via a local proxy / the relay tunnel, which add X-Forwarded-For).
    let (st, _) = call(&t, "POST", "/api/onboarding", None, Some(body.clone()), Some("192.168.1.50:5000")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let req = Request::builder()
        .method("POST")
        .uri("/api/onboarding")
        .header("content-type", "application/json")
        .header("x-forwarded-for", "203.0.113.9")
        .body(Body::from(body.to_string()))
        .map(|mut r| {
            r.extensions_mut().insert(ConnectInfo("127.0.0.1:5000".parse::<SocketAddr>().unwrap()));
            r
        })
        .unwrap();
    assert_eq!(t.app.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN, "proxied requests are not local");
    let code = t.state.auth.onboarding_setup_code().unwrap();
    let mut with_code = body.clone();
    with_code["setup_code"] = json!(code);
    let (st, v) = call(&t, "POST", "/api/onboarding", None, Some(with_code), Some("192.168.1.50:5000")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = call(&t, "POST", "/api/onboarding", None, Some(body), Some("127.0.0.1:5000")).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "only once");
}

/// A request from loopback carrying a forwarding header came through a proxy on this
/// machine: it needs the setup code even when that proxy is not in `trusted_proxies`.
#[tokio::test]
async fn proxy_headers_force_the_setup_code() {
    let t = setup_with(false);
    let body = json!({ "username": "owner", "password": "password123" });
    for (h, v) in [("forwarded", "for=203.0.113.9"), ("x-real-ip", "203.0.113.9"), ("x-forwarded-for", "203.0.113.9")] {
        let req = |method: &str, body: Option<&Value>| {
            let b = Request::builder().method(method).uri("/api/onboarding").header(h, v).header("content-type", "application/json");
            let mut r = b.body(body.map_or(Body::empty(), |b| Body::from(b.to_string()))).unwrap();
            r.extensions_mut().insert(ConnectInfo("127.0.0.1:5000".parse::<SocketAddr>().unwrap()));
            r
        };
        let res = t.app.clone().oneshot(req("GET", None)).await.unwrap();
        let v2: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v2["setup_code_required"], true, "{h}");
        assert_eq!(t.app.clone().oneshot(req("POST", Some(&body))).await.unwrap().status(), StatusCode::FORBIDDEN, "{h}");
    }
    let (_, v) = call(&t, "GET", "/api/onboarding", None, None, Some("127.0.0.1:5000")).await;
    assert_eq!(v["setup_code_required"], false, "plain loopback stays local");
    assert!(v["https_port"].is_null(), "no HTTPS listener in tests: the setup page offers no secure step");
    assert!(t.state.auth.needs_onboarding());
}

#[tokio::test]
async fn onboarding_rejects_an_unknown_time_zone() {
    let t = setup_with(false);
    let body = json!({ "username": "owner", "password": "password123", "time_zone": "Mars/Olympus" });
    let (st, v) = call(&t, "POST", "/api/onboarding", None, Some(body), Some("127.0.0.1:5000")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["i18n"]["message"], "config.error.time_zone", "{v}");
    assert!(t.state.auth.needs_onboarding(), "a rejected request does not create the account");
    // Blank location: the placeholder stays and Repairs asks for it.
    let body = json!({ "username": "owner", "password": "password123", "time_zone": "Europe/Kyiv" });
    let (st, v) = call(&t, "POST", "/api/onboarding", None, Some(body), Some("127.0.0.1:5000")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_owned();
    assert_eq!(t.state.hub.core_config().time_zone, "Europe/Kyiv");
    let ids = |t: &T| crate::repairs::collect(&t.state.hub, None, None, None).issues.into_iter().map(|i| i.id).collect::<Vec<_>>();
    assert!(ids(&t).contains(&"system:location".to_owned()));
    let (st, v) = call(&t, "PATCH", "/api/config", Some(&token), Some(json!({ "time_zone": "Nowhere/Land" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["i18n"]["message"], "config.error.time_zone", "{v}");
    let (st, v) = call(&t, "PATCH", "/api/config", Some(&token), Some(json!({ "latitude": 50.45, "longitude": 30.52 })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["location_confirmed"], true);
    assert!(!ids(&t).contains(&"system:location".to_owned()), "setting the location clears the repair");
}

#[tokio::test]
async fn local_onboarding_without_code() {
    let t = setup_with(false);
    let (st, v) = call(&t, "POST", "/api/onboarding", None, Some(json!({ "username": "owner", "password": "password123" })), Some("127.0.0.1:5000")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn password_change_and_revoke_all() {
    let t = setup();
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let ll = t.state.auth.issue(&bob.id, "phone", TokenKind::LongLived).unwrap();
    let (st, _) =
        call(&t, "POST", "/api/auth/password", Some(&t.user), Some(json!({ "password": "newpassword1", "current_password": "password123" })), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(t.state.auth.validate(&t.user).is_some(), "own session kept");
    assert!(t.state.auth.validate(&ll).is_none(), "long-lived token revoked");
    let ll = t.state.auth.issue(&bob.id, "phone", TokenKind::LongLived).unwrap();
    let (st, v) = call(&t, "POST", "/api/auth/revoke_all", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["revoked"], 1);
    assert!(t.state.auth.validate(&ll).is_none());
    assert!(t.state.auth.validate(&t.user).is_some());
}

#[tokio::test]
async fn registry_refresh_is_admin_only() {
    let t = setup();
    // A registry the hub cannot reach: refreshing would record an error.
    t.state.store.set_registries(vec!["https://127.0.0.1:1/index.json".into()]).unwrap();
    let (_, v) = call(&t, "GET", "/api/plugins/registry?refresh=1", Some(&t.user), None, None).await;
    assert!(v.get("errors").is_none(), "non-admins get the cached listing: {v}");
}

#[tokio::test]
async fn entity_options_patch_and_get() {
    let t = setup();
    t.state.hub.set_state("climate.x", "heat", Default::default(), crate::core::Context::new());
    let body = json!({ "options": { "ui": { "widget": "thermostat_dial", "widget_options": { "show_schedule": true } } } });
    let (st, _) = call(&t, "PATCH", "/api/entities/climate.x", Some(&t.user), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "registry edits are admin-only");
    let (st, v) = call(&t, "PATCH", "/api/entities/climate.x", Some(&t.admin), Some(body), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["options"]["ui"]["widget"], "thermostat_dial");
    let (st, v) = call(&t, "GET", "/api/entities/climate.x", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["options"]["ui"]["widget_options"]["show_schedule"], true);
    let (_, list) = call(&t, "GET", "/api/entities", Some(&t.user), None, None).await;
    assert!(list.as_array().unwrap().iter().any(|e| e["entity_id"] == "climate.x" && e["options"]["ui"]["widget"] == "thermostat_dial"));
    assert!(!t.state.hub.states.get("climate.x").unwrap().attributes.contains_key("options"), "options never reach state");
    let big = json!({ "options": { "ui": { "blob": "x".repeat(17 * 1024) } } });
    let (st, _) = call(&t, "PATCH", "/api/entities/climate.x", Some(&t.admin), Some(big), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(&t, "PATCH", "/api/entities/climate.x", Some(&t.admin), Some(json!({ "options": { "ui": null } })), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["options"].get("ui").is_none());
    let (st, _) = call(&t, "GET", "/api/entities/climate.nope", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn discovery_inbox_is_admin_only() {
    let t = setup();
    for (m, uri) in [
        ("GET", "/api/discovery"),
        ("POST", "/api/discovery/scan"),
        ("POST", "/api/discovery/esphome:x/ignore"),
        ("DELETE", "/api/discovery/esphome:x/ignore"),
        ("POST", "/api/discovery/esphome:x/flow"),
    ] {
        let (st, _) = call(&t, m, uri, Some(&t.user), None, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {uri}");
    }
    let (st, v) = call(&t, "GET", "/api/discovery", Some(&t.admin), None, None).await;
    assert_eq!((st, v), (StatusCode::OK, json!([])));
    let (st, _) = call(&t, "POST", "/api/discovery/esphome:x/flow", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn blueprints_api() {
    let t = setup();
    let (st, list) = call(&t, "GET", "/api/blueprints?domain=automation", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(list.as_array().unwrap().iter().any(|b| b["path"] == "homeassistant/motion_light.yaml"));
    let yaml = "blueprint:\n  name: Door chime\n  domain: automation\n  author: Me\n  input:\n    door:\n      selector: { entity: { domain: binary_sensor } }\ntriggers:\n  - trigger: state\n    entity_id: !input door\n    to: 'on'\nactions:\n  - event: chime\n";
    // Admin only; pasted YAML gets an <author>/<name>.yaml path.
    let (st, _) = call(&t, "POST", "/api/blueprints/import", Some(&t.user), Some(json!({ "yaml": yaml })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, r) = call(&t, "POST", "/api/blueprints/import", Some(&t.admin), Some(json!({ "yaml": yaml })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["blueprint"]["path"], "me/door_chime.yaml");
    let (st, _) = call(&t, "POST", "/api/blueprints/import", Some(&t.admin), Some(json!({ "yaml": yaml })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no silent overwrite");
    // URL import refuses private targets and plain http.
    let (st, r) = call(&t, "POST", "/api/blueprints/import", Some(&t.admin), Some(json!({ "url": "https://127.0.0.1/x.yaml" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{r}");
    let (st, _) = call(&t, "POST", "/api/blueprints/import", Some(&t.admin), Some(json!({ "url": "http://example.com/x.yaml" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Validate endpoint reports missing inputs.
    let (_, v) =
        call(&t, "POST", "/api/blueprints/validate", Some(&t.admin), Some(json!({ "domain": "automation", "path": "me/door_chime.yaml", "input": {} })), None)
            .await;
    assert_eq!(v["valid"], false);
    let (_, v) = call(
        &t,
        "POST",
        "/api/blueprints/validate",
        Some(&t.admin),
        Some(json!({ "domain": "automation", "path": "me/door_chime.yaml", "input": { "door": "binary_sensor.front" } })),
        None,
    )
    .await;
    assert_eq!(v["valid"], true, "{v}");
    assert_eq!(v["resolved"]["triggers"][0]["entity_id"], "binary_sensor.front");
    // Saving names a door the home does not have: refused, with the reason.
    let body = json!({ "alias": "Chime", "use_blueprint": { "path": "me/door_chime.yaml", "input": { "door": "binary_sensor.front" } } });
    let (st, e) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(body), None).await;
    assert_eq!((st, e["message"].as_str()), (StatusCode::BAD_REQUEST, Some("trigger 1: there is no binary_sensor.front")));
    t.state.hub.set_state("binary_sensor.front", "off", Default::default(), crate::core::Context::new());
    // Create an automation from it, then delete is refused while in use.
    let (st, a) = call(
        &t,
        "POST",
        "/api/automations",
        Some(&t.admin),
        Some(json!({ "alias": "Chime", "use_blueprint": { "path": "me/door_chime.yaml", "input": { "door": "binary_sensor.front" } } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let (_, one) = call(&t, "GET", "/api/blueprints/automation/me/door_chime.yaml", Some(&t.user), None, None).await;
    assert_eq!(one["used_by"], json!(["chime"]));
    assert_eq!(one["inputs"][0]["key"], "door");
    let (st, _) = call(&t, "DELETE", "/api/blueprints/automation/me/door_chime.yaml", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = call(&t, "DELETE", "/api/automations/chime", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "DELETE", "/api/blueprints/automation/me/door_chime.yaml", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "DELETE", "/api/blueprints/automation/homeassistant/motion_light.yaml", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "built-ins stay");
    // HA import with blueprint files.
    let (st, r) = call(
        &t,
        "POST",
        "/api/import/homeassistant",
        Some(&t.admin),
        Some(json!({ "blueprints": { "automation/me/door_chime.yaml": yaml }, "automations": "- alias: Chime2\n  use_blueprint:\n    path: me/door_chime.yaml\n    input:\n      door: binary_sensor.back\n" })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["blueprints"]["imported"], json!(["automation/me/door_chime.yaml"]));
    assert_eq!(r["automations"]["imported"], json!(["chime2"]));
}

#[tokio::test]
async fn device_related_lists_entities_and_users() {
    let t = setup();
    let hub = &t.state.0.hub;
    hub.registry.upsert_device(crate::core::registry::Device { id: "dev1".into(), name: "Desk lamp".into(), platform: "demo".into(), ..Default::default() });
    hub.registry.get_or_create_entity("demo", Some("lamp"), "light.desk", Some("dev1".into()), None);
    hub.registry.get_or_create_entity("demo", Some("lamp2"), "light.desk_lamp", None, None);
    let (st, _) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(json!({ "alias": "Desk on", "triggers": [{ "trigger": "time", "at": "07:00" }], "actions": [{ "action": "light.turn_on", "target": { "entity_id": "light.desk" } }] })), None).await;
    assert!(st.is_success());
    let (st, _) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(json!({ "alias": "Other lamp", "triggers": [{ "trigger": "time", "at": "08:00" }], "actions": [{ "action": "light.turn_on", "target": { "entity_id": "light.desk_lamp" } }] })), None).await;
    assert!(st.is_success());

    let (st, v) = call(&t, "GET", "/api/devices/dev1/related", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["device"]["name"], "Desk lamp");
    assert_eq!(v["entities"].as_array().unwrap().len(), 1);
    assert_eq!(v["entities"][0]["entity_id"], "light.desk");
    let autos = v["automations"].as_array().unwrap();
    assert_eq!(autos.len(), 1, "{v}");
    assert_eq!(autos[0]["alias"], "Desk on");

    let (st, _) = call(&t, "GET", "/api/devices/nope/related", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn image_proxy_token_or_bearer() {
    let t = setup();
    let a = crate::integrations::image::set_bytes("image.api_test", "image/png", vec![1u8, 2, 3]).unwrap();
    let pic = a["entity_picture"].as_str().unwrap().to_owned();
    let req = |uri: &str, bearer: Option<&str>| {
        let mut b = Request::builder().uri(uri);
        if let Some(tok) = bearer {
            b = b.header("authorization", format!("Bearer {tok}"));
        }
        b.body(Body::empty()).unwrap()
    };
    let res = t.app.clone().oneshot(req(&pic, None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.into_body().collect().await.unwrap().to_bytes().as_ref(), &[1, 2, 3]);
    let res = t.app.clone().oneshot(req("/api/image_proxy/image.api_test?token=wrong", None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = t.app.clone().oneshot(req("/api/image_proxy/image.api_test", Some(&t.user))).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let res = t.app.clone().oneshot(req("/api/image_proxy/image.nope", Some(&t.user))).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    crate::integrations::image::remove("image.api_test");
}

#[tokio::test]
async fn backups_api() {
    let t = setup();
    let (st, _) = call(&t, "GET", "/api/backups", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Settings, download, upload and restore are the owner's (archives hold every
    // account's password hash): another admin is refused.
    let other = t.state.auth.create_user("admin2", "password123", "Admin 2", true).unwrap();
    let admin2 = t.state.auth.issue(&other.id, "t", TokenKind::Session).unwrap();
    for (m, p) in [
        ("PUT", "/api/backups/config"),
        ("POST", "/api/backups/x.tar.gz/restore"),
        ("GET", "/api/backups/x.tar.gz"),
        ("POST", "/api/backups/upload"),
        ("GET", "/api/backup"),
    ] {
        let (st, _) = call(&t, m, p, Some(&admin2), Some(json!({})), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {p}");
    }
    let mut owner = t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap();
    owner.role = crate::auth::Role::Owner;
    t.state.auth.save_user(&owner).unwrap();
    let (st, v) =
        call(&t, "PUT", "/api/backups/config", Some(&t.admin), Some(json!({ "enabled": true, "at": "02:15", "keep": 3, "password": "verysecret1" })), None)
            .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["config"]["encrypted"], true);
    assert!(v["config"]["next"].is_string());
    assert!(!v.to_string().contains("verysecret1"));
    let (st, v) = call(&t, "PUT", "/api/backups/config", Some(&t.admin), Some(json!({ "keep": 0 })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = call(&t, "POST", "/api/backups", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let name = v["backups"][0]["name"].as_str().unwrap().to_owned();
    assert!(name.ends_with(".tar.gz.enc"), "{name}");
    assert_eq!(v["status"]["last_name"], json!(name));
    // Wrong / missing password is rejected before anything restarts.
    let (st, v) = call(&t, "POST", &format!("/api/backups/{name}/restore"), Some(&t.admin), Some(json!({ "password": "nope-nope" })), None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["i18n"]["message"], "backups.error.wrong_password", "{v}");
    assert!(v["message"].as_str().unwrap().contains("wrong password or corrupt backup"));
    let (st, v) = call(&t, "POST", &format!("/api/backups/{name}/restore"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["i18n"]["message"], "backups.error.password_needed", "{v}");
    assert!(!t.state.hub.is_shutting_down());
    // Download streams the file; bad names never touch the filesystem.
    let req = Request::builder().uri(format!("/api/backups/{name}")).header("authorization", format!("Bearer {}", t.admin)).body(Body::empty()).unwrap();
    let res = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.into_body().collect().await.unwrap().to_bytes().starts_with(b"ALFREDENC1"));
    let (st, _) = call(&t, "GET", "/api/backups/alfred.redb", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(&t, "DELETE", &format!("/api/backups/{name}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["backups"], json!([]));
    // Upload streams (chunked body) to disk under its own name (#52); junk is refused.
    let parts: Vec<Result<Vec<u8>, std::io::Error>> = vec![Ok(vec![0x1f, 0x8b]), Ok(vec![0; 64 * 1024]), Ok(vec![1; 3])];
    let req = Request::builder()
        .method("POST")
        .uri("/api/backups/upload")
        .header("authorization", format!("Bearer {}", t.admin))
        .body(Body::from_stream(futures::stream::iter(parts)))
        .unwrap();
    let res = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let up = v["uploaded"].as_str().unwrap();
    assert_eq!(v["backups"][0]["name"], up);
    assert_eq!(v["backups"][0]["size_bytes"], 2 + 64 * 1024 + 3);
    let req = Request::builder()
        .method("POST")
        .uri("/api/backups/upload")
        .header("authorization", format!("Bearer {}", t.admin))
        .body(Body::from("not a backup"))
        .unwrap();
    assert_eq!(t.app.clone().oneshot(req).await.unwrap().status(), StatusCode::BAD_REQUEST);
    let left: Vec<_> = std::fs::read_dir(crate::core::backups::dir(&t.state.hub)).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    assert_eq!(left.len(), 1, "no temp files left: {left:?}");
}

/// #51: hub build upload / install are the owner's; uploads need a release signature unless the
/// owner allowed unsigned builds (signature checks themselves: `update::tests`).
#[tokio::test]
async fn update_upload_is_owner_only_and_signed() {
    let t = setup();
    let upload = |tok: String, body: Vec<u8>, sig: Option<&'static str>| {
        let mut b = Request::builder().method("POST").uri("/api/system/update").header("authorization", format!("Bearer {tok}"));
        if let Some(s) = sig {
            b = b.header("x-alfred-signature", s);
        }
        let req = b.body(Body::from(body)).unwrap();
        let app = t.app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let st = res.status();
            (st, serde_json::from_slice::<Value>(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
        }
    };
    let elf = {
        let mut e = vec![0u8; 256];
        e[..4].copy_from_slice(b"\x7fELF");
        e
    };
    // An admin who is not the owner: refused everywhere (admin != owner).
    for (m, p) in [("POST", "/api/system/update/install"), ("PUT", "/api/system/update/config")] {
        let (st, _) = call(&t, m, p, Some(&t.admin), Some(json!({ "allow_unsigned": true })), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {p}");
    }
    assert_eq!(upload(t.admin.clone(), elf.clone(), None).await.0, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", "/api/system/update", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["allow_unsigned"], false);
    let mut owner = t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap();
    owner.role = crate::auth::Role::Owner;
    t.state.auth.save_user(&owner).unwrap();
    // Owner, unsigned: refused before anything is staged; a junk signature too.
    let (st, v) = upload(t.admin.clone(), elf.clone(), None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["i18n"]["message"], "update.error.unsigned", "{v}");
    let (st, v) = upload(t.admin.clone(), elf.clone(), Some("AAAA")).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_ne!(v["i18n"]["message"], "update.error.unsigned", "{v}");
    assert!(!t.state.hub.config_dir.join("update/alfred").exists());
    // The owner's developer switch: unsigned builds get past the signature check.
    let (st, v) = call(&t, "PUT", "/api/system/update/config", Some(&t.admin), Some(json!({ "allow_unsigned": true })), None).await;
    assert_eq!((st, &v["allow_unsigned"]), (StatusCode::OK, &json!(true)), "{v}");
    let (_, v) = upload(t.admin.clone(), b"#!/bin/sh\n".to_vec(), None).await;
    assert_eq!(v["i18n"]["message"], "update.error.not_executable", "{v}");
    let left: Vec<_> = std::fs::read_dir(t.state.hub.config_dir.join("update")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "no temp files left: {left:?}");
}

#[tokio::test]
async fn repairs_api() {
    let t = setup();
    let (st, _) = call(&t, "GET", "/api/repairs", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    t.state.hub.set_state(
        "sensor.door_battery",
        "5",
        json!({"device_class": "battery", "friendly_name": "Door"}).as_object().cloned().unwrap(),
        crate::core::Context::new(),
    );
    let (st, v) = call(&t, "GET", "/api/repairs", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["issues"].as_array().unwrap().iter().any(|i| i["id"] == "battery:sensor.door_battery"), "{v}");
    let (st, _) = call(&t, "POST", "/api/repairs/battery:sensor.door_battery/fix", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(&t, "POST", "/api/repairs/battery:sensor.door_battery/ignore", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ignored"], 1);
    let (_, v) = call(&t, "DELETE", "/api/repairs/ignored", Some(&t.admin), None, None).await;
    assert_eq!(v["ignored"], 0);
}

#[tokio::test]
async fn notifications_api() {
    let t = setup();
    let (st, _) = call(&t, "GET", "/api/notifications", None, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let mut rx = t.state.hub.bus.subscribe();
    t.state.hub.notify("Backup failed", "Disk full");
    let (st, v) =
        call(&t, "POST", "/api/notifications", Some(&t.user), Some(json!({"message": "Washer done", "notification_id": "washer", "link": "#/energy"})), None)
            .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["notification_id"].as_str(), v["source"].as_str(), v["title"].as_str()), (Some("washer"), Some("api"), Some("Notification")));
    let (st, _) = call(&t, "POST", "/api/notifications", Some(&t.user), Some(json!({"message": " "})), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let mut types = vec![];
    while let Ok(e) = rx.try_recv() {
        types.push(e.event_type.clone());
    }
    assert!(types.iter().any(|t| t == "persistent_notifications_updated"), "{types:?}");
    let (_, v) = call(&t, "GET", "/api/notifications", Some(&t.user), None, None).await;
    assert_eq!(
        (v["unread"].as_u64(), v["notifications"][1]["title"].as_str(), v["notifications"][1]["source"].as_str()),
        (Some(2), Some("Backup failed"), Some("hub"))
    );
    let (_, v) = call(&t, "POST", "/api/notifications/washer/read", Some(&t.user), None, None).await;
    assert_eq!(v["unread"], 1);
    let (st, _) = call(&t, "POST", "/api/notifications/nope/dismiss", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, v) = call(&t, "POST", "/api/notifications/washer/dismiss", Some(&t.user), None, None).await;
    assert_eq!(v["notifications"].as_array().unwrap().len(), 1);
    let (_, v) = call(&t, "POST", "/api/notifications/read_all", Some(&t.admin), None, None).await;
    assert_eq!(v["unread"], 0);
    let (_, v) = call(&t, "POST", "/api/notifications/dismiss_all", Some(&t.admin), None, None).await;
    assert_eq!(v["notifications"], json!([]));
}

#[tokio::test]
async fn two_factor_login_over_http() {
    let t = setup();
    let (st, v) = call(&t, "POST", "/api/auth/mfa/setup", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let secret = v["secret"].as_str().unwrap().to_owned();
    let step = crate::auth::totp::step_of(chrono::Utc::now().timestamp() as u64);
    let code = format!("{:06}", crate::auth::totp::code_at(&crate::auth::totp::base32_decode(&secret).unwrap(), step));
    let (st, v) = call(&t, "POST", "/api/auth/mfa/enable", Some(&t.user), Some(json!({ "code": code })), None).await;
    assert_eq!(st, StatusCode::OK);
    let recovery = v["recovery_codes"][0].as_str().unwrap().to_owned();
    let (_, v) = call(&t, "GET", "/api/auth/me", Some(&t.user), None, None).await;
    assert_eq!(v["mfa"], true);
    assert!(v.get("totp").is_none());

    let login = json!({ "username": "bob", "password": "password123" });
    let (st, v) = call(&t, "POST", "/api/auth/login", None, Some(login), Some("192.168.1.9:4000")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["mfa_required"], true);
    assert!(v.get("token").is_none(), "no session before the second factor");
    let ch = v["mfa_token"].as_str().unwrap().to_owned();
    let (st, _) = call(&t, "POST", "/api/auth/login/mfa", None, Some(json!({ "mfa_token": ch, "code": "zzzz-zzzz" })), Some("192.168.1.9:4000")).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = call(&t, "POST", "/api/auth/login/mfa", None, Some(json!({ "mfa_token": ch, "code": recovery })), Some("192.168.1.9:4000")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(t.state.auth.validate(v["token"].as_str().unwrap()).is_some());

    // Failures are visible to admins only, and an admin can reset a user's 2FA.
    let (st, _) = call(&t, "GET", "/api/auth/blocked", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", "/api/auth/blocked", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v.as_array().unwrap().iter().any(|b| b["key"] == "192.168.1.9"));
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let (st, _) = call(&t, "DELETE", &format!("/api/users/{}/mfa", bob.id), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "DELETE", &format!("/api/users/{}/mfa", bob.id), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = call(&t, "GET", "/api/auth/mfa", Some(&t.user), None, None).await;
    assert_eq!(v["enabled"], false);
}

#[tokio::test]
async fn trusted_network_skips_second_factor_but_never_via_relay() {
    let t = setup();
    let bob = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let (secret, _) = t.state.auth.mfa_setup(&bob.id).unwrap();
    let step = crate::auth::totp::step_of(chrono::Utc::now().timestamp() as u64);
    t.state.auth.mfa_enable(&bob.id, &format!("{:06}", crate::auth::totp::code_at(&crate::auth::totp::base32_decode(&secret).unwrap(), step))).unwrap();
    let (st, _) = call(&t, "PUT", "/api/auth/trusted_networks", Some(&t.user), Some(json!({ "networks": ["192.168.1.0/24"] })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) =
        call(&t, "PUT", "/api/auth/trusted_networks", Some(&t.admin), Some(json!({ "networks": ["192.168.1.0/24"] })), Some("192.168.1.20:5000")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["trusted_here"], true);
    let login = json!({ "username": "bob", "password": "password123" });
    let (_, v) = call(&t, "POST", "/api/auth/login", None, Some(login.clone()), Some("192.168.1.9:4000")).await;
    assert!(v["token"].is_string(), "home network: password only");
    let (_, v) = call(&t, "POST", "/api/auth/login", None, Some(login.clone()), Some("192.168.2.9:4000")).await;
    assert_eq!(v["mfa_required"], true);
    // Relay traffic reports a client address, possibly a private one: never trusted.
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header("content-type", "application/json")
        .header("x-forwarded-for", "192.168.1.9")
        .header("x-alfred-via", "relay")
        .body(Body::from(login.to_string()))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:6000".parse::<SocketAddr>().unwrap()));
    let res = t.app.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["mfa_required"], true);
}

#[tokio::test]
async fn setup_flows_api() {
    let t = setup();
    // Admin only.
    let (st, _) = call(&t, "POST", "/api/flows", Some(&t.user), Some(json!({"handler": "hue"})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) =
        call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"handler": "hue", "source": "discovery", "prefill": {"host": "192.0.2.7"}})), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["type"].as_str(), v["step_id"].as_str(), v["handler"].as_str()), (Some("form"), Some("user"), Some("hue")));
    assert_eq!(v["schema"]["properties"]["host"]["default"], "192.0.2.7");
    let id = v["flow_id"].as_str().unwrap().to_owned();
    let (st, v) = call(&t, "GET", &format!("/api/flows/{id}"), Some(&t.admin), None, None).await;
    assert_eq!((st, v["step_id"].as_str()), (StatusCode::OK, Some("user")));
    // A field error re-shows the step.
    let (st, v) = call(&t, "POST", &format!("/api/flows/{id}"), Some(&t.admin), Some(json!({"input": {"host": "bad/host"}})), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["errors"]["host"].is_string(), "{v}");
    let (_, v) = call(&t, "DELETE", &format!("/api/flows/{id}"), Some(&t.admin), None, None).await;
    assert_eq!(v["aborted"], true);
    let (st, _) = call(&t, "GET", &format!("/api/flows/{id}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"handler": "no_such_thing"})), None).await;
    assert_ne!(st, StatusCode::OK);
    // The integrations list says which ones bring their own flow.
    let (_, list) = call(&t, "GET", "/api/integrations", Some(&t.admin), None, None).await;
    let hue = list.as_array().unwrap().iter().find(|i| i["domain"] == "hue").unwrap();
    assert_eq!(hue["config_flow"], true);
    // Plugin entries / diagnostics: admin only, 404 for unknown ids.
    let (st, _) = call(&t, "DELETE", "/api/plugin_entries/nope", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "DELETE", "/api/plugin_entries/nope", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&t, "GET", "/api/plugins/nope/diagnostics", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // Entry flows: capabilities in the list; they need an existing entry.
    assert_eq!(hue["flows"], json!({"reauth": true, "reconfigure": true, "options": false}));
    let (st, v) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"source": "reauth"})), None).await;
    assert!(st.is_client_error() && v.to_string().contains("entry_id"), "{st} {v}");
    let (st, _) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"source": "reconfigure", "entry_id": "nope"})), None).await;
    assert!(st.is_client_error());
}

/// Multi-step flow over the API (Shelly: address → password, Gen1 basic auth on a local mock):
/// step numbers, Back with the values typed, field error kept on the same step, entry created.
#[tokio::test]
async fn multi_step_flow_over_the_api() {
    use axum::http::HeaderMap;
    use axum::routing::get;
    let app =
        axum::Router::new().route("/shelly", get(|| async { axum::Json(json!({"type": "SHSW-1", "mac": "AABBCC00FF11", "auth": true, "fw": "1.14"})) })).route(
            "/status",
            get(|h: HeaderMap| async move {
                // Basic admin:pw
                if h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Basic YWRtaW46cHc=") {
                    (StatusCode::OK, axum::Json(json!({"relays": [{"ison": true}]})))
                } else {
                    (StatusCode::UNAUTHORIZED, axum::Json(json!({})))
                }
            }),
        );
    let host = crate::testkit::serve(app).await.to_string();
    let t = setup();
    let (st, v) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"handler": "shelly"})), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["step_id"].as_str(), v["step"].as_u64(), v.get("can_go_back")), (Some("user"), Some(1), None));
    assert_eq!(v["i18n"]["title"], "flows.step.address");
    let id = v["flow_id"].as_str().unwrap().to_owned();
    let url = format!("/api/flows/{id}");
    let (_, v) = call(&t, "POST", &url, Some(&t.admin), Some(json!({"input": {"host": host, "name": "Porch"}})), None).await;
    assert_eq!(
        (v["step_id"].as_str(), v["step"].as_u64(), v["can_go_back"].as_bool(), v["last_step"].as_bool()),
        (Some("credentials"), Some(2), Some(true), Some(true)),
        "{v}"
    );
    assert_eq!(v["schema"]["properties"]["username"]["default"], "admin", "Gen1 asks for a user name");
    // Back: the address form again, with what was typed.
    let (st, v) = call(&t, "POST", &url, Some(&t.admin), Some(json!({"back": true})), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["step_id"].as_str(), v["step"].as_u64()), (Some("user"), Some(1)));
    assert_eq!(
        (v["schema"]["properties"]["host"]["default"].as_str(), v["schema"]["properties"]["name"]["default"].as_str()),
        (Some(host.as_str()), Some("Porch"))
    );
    let (st, _) = call(&t, "POST", &url, Some(&t.admin), Some(json!({"back": true})), None).await;
    assert!(st.is_client_error(), "first step: nothing to go back to");
    call(&t, "POST", &url, Some(&t.admin), Some(json!({"input": {"host": host, "name": "Porch"}})), None).await;
    // Wrong password: same step, error on the field.
    let (_, v) = call(&t, "POST", &url, Some(&t.admin), Some(json!({"input": {"username": "admin", "password": "nope"}})), None).await;
    assert_eq!(
        (v["step_id"].as_str(), v["step"].as_u64(), v["i18n"]["errors"]["password"].as_str()),
        (Some("credentials"), Some(2), Some("flows.shelly.auth_failed")),
        "{v}"
    );
    let (_, v) = call(&t, "POST", &url, Some(&t.admin), Some(json!({"input": {"username": "admin", "password": "pw"}})), None).await;
    assert_eq!(v["type"], "create_entry", "{v}");
    assert!(v.get("step").is_none());
    assert_eq!((v["entry"]["title"].as_str(), v["entry"]["options"]["host"].as_str()), (Some("Porch"), Some(host.as_str())));
    assert_ne!(v["entry"]["options"]["password"], "pw", "secrets redacted");
    assert_eq!(v["entry"]["state"], "loaded", "{v}");
    // The same device again: aborted.
    let (_, v) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"handler": "shelly"})), None).await;
    let (_, v) =
        call(&t, "POST", &format!("/api/flows/{}", v["flow_id"].as_str().unwrap()), Some(&t.admin), Some(json!({"input": {"host": host}})), None).await;
    assert_eq!((v["type"].as_str(), v["reason"].as_str()), (Some("abort"), Some("already_configured")));
}

#[tokio::test]
async fn entry_diagnostics_are_redacted() {
    let t = setup();
    // Broker on a closed local port: the entry exists, never connects.
    let opts = json!({"host": "127.0.0.1", "port": 1, "username": "u", "password": "hunter2"}).as_object().cloned().unwrap();
    let e = t.state.integrations.create_entry_with_id("m1", "mqtt", "Broker", opts).await;
    assert!(e.is_ok() || t.state.integrations.entry("m1").is_some());
    let (st, _) = call(&t, "GET", "/api/integrations/entries/m1/diagnostics", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", "/api/integrations/entries/m1/diagnostics", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["integration"]["domain"].as_str(), v["entry"]["entry_id"].as_str()), (Some("mqtt"), Some("m1")), "{v}");
    assert_eq!(v["entry"]["options"]["password"], crate::api::REDACTED);
    assert_eq!(v["data"]["discovery_prefix"], "homeassistant", "{v}");
    assert!(!v.to_string().contains("hunter2"));
    let (st, _) = call(&t, "GET", "/api/integrations/entries/nope/diagnostics", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// Raw response: status, headers, body as JSON.
async fn call_raw(t: &T, uri: &str, token: &str) -> (StatusCode, axum::http::HeaderMap, Value) {
    let req = Request::builder().method("GET").uri(uri).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
    let res = t.app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn diagnostics_downloads_are_admin_only_attachments() {
    let t = setup();
    let opts = json!({"host": "127.0.0.1", "port": 1, "username": "u", "password": "hunter2"}).as_object().cloned().unwrap();
    let _ = t.state.integrations.create_entry_with_id("m1", "mqtt", "Broker", opts).await;
    let hub = &t.state.hub;
    hub.registry.upsert_device(crate::core::registry::Device { id: "d1".into(), name: "Plug".into(), platform: "mqtt".into(), ..Default::default() });
    hub.register_entity("mqtt", Some("m1:plug"), "switch", "Plug", Some("d1".into()), None, None);
    for uri in ["/api/diagnostics/hub", "/api/diagnostics/config_entry/m1", "/api/diagnostics/device/d1"] {
        let (st, _) = call(&t, "GET", uri, Some(&t.user), None, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{uri}");
        let (st, _) = call(&t, "GET", uri, None, None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{uri}");
        let (st, h, v) = call_raw(&t, uri, &t.admin).await;
        assert_eq!(st, StatusCode::OK, "{uri} {v}");
        let cd = h.get("content-disposition").unwrap().to_str().unwrap();
        assert!(cd.starts_with("attachment; filename=\"alfred-diagnostics-") && cd.ends_with(".json\""), "{cd}");
        assert!(!v.to_string().contains("hunter2"), "{uri}");
    }
    let (_, h, v) = call_raw(&t, "/api/diagnostics/device/d1", &t.admin).await;
    assert!(h["content-disposition"].to_str().unwrap().contains("-device-d1-"));
    assert_eq!(v["config_entry"]["entry_id"], "m1");
    assert_eq!(v["entities"].as_array().map(Vec::len), Some(1));
    let (_, _, v) = call_raw(&t, "/api/diagnostics/config_entry/m1", &t.admin).await;
    assert_eq!(v["entry"]["options"]["password"], crate::api::REDACTED);
    let (_, _, v) = call_raw(&t, "/api/diagnostics/hub", &t.admin).await;
    assert_eq!(v["kind"], "hub");
    assert!(v["config"]["file"]["http"].is_object(), "{v}");
    for uri in ["/api/diagnostics/config_entry/nope", "/api/diagnostics/device/nope"] {
        let (st, _) = call(&t, "GET", uri, Some(&t.admin), None, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
    }
}

// ------------------------------------------------ OAuth2 reauth (Reconnect)

type Forms = Arc<parking_lot::Mutex<Vec<std::collections::HashMap<String, String>>>>;

/// Token endpoint of the fake provider: code `good` → a grant (records the form).
async fn fake_token_endpoint(
    axum::extract::State(forms): axum::extract::State<Forms>,
    axum::Form(f): axum::Form<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let n = {
        let mut v = forms.lock();
        v.push(f.clone());
        v.len()
    };
    let ok = f.get("grant_type").map(String::as_str) == Some("authorization_code")
        && f.get("code").map(String::as_str) == Some("good")
        && f.get("client_id").map(String::as_str) == Some("cid");
    if !ok {
        return (StatusCode::BAD_REQUEST, axum::Json(json!({"error": "invalid_grant"}))).into_response();
    }
    axum::Json(json!({"access_token": format!("fresh-{n}"), "refresh_token": "r1", "expires_in": 3600, "token_type": "Bearer"})).into_response()
}

/// OAuth built-in (like Spotify): its setup needs a valid token.
struct CloudSvc(String);
const CLOUD_SVC: crate::integrations::Meta = crate::integrations::Meta::new("cloudy", "Cloudy", "oauth test");

#[async_trait::async_trait]
impl crate::integrations::Integration for CloudSvc {
    fn meta(&self) -> &crate::integrations::Meta {
        &CLOUD_SVC
    }
    fn oauth2(&self) -> Option<crate::integrations::oauth2::Spec> {
        Some(crate::integrations::oauth2::Spec {
            authorize_url: "https://auth.example/authorize".into(),
            token_url: format!("{}/token", self.0),
            pkce: true,
            ..Default::default()
        })
    }
    async fn setup(&self, ctx: &mut crate::integrations::SetupCtx) -> anyhow::Result<()> {
        let s = crate::integrations::oauth2::Session::for_entry(&ctx.hub, &ctx.entry, self.oauth2().unwrap())?;
        s.access_token().await?;
        ctx.add_entity("status", "sensor", "Cloudy", None, None, None);
        Ok(())
    }
}

async fn get_html(t: &T, uri: &str) -> String {
    let res = t.app.clone().oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

fn entry_state(list: &Value, domain: &str, entry_id: &str) -> String {
    let i = list.as_array().unwrap().iter().find(|i| i["domain"] == domain).unwrap();
    i["entries"].as_array().unwrap().iter().find(|e| e["entry_id"] == entry_id).unwrap()["state"].as_str().unwrap().to_owned()
}

fn url_state(url: &Value) -> String {
    url::Url::parse(url.as_str().unwrap()).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned()
}

/// Reconnect of a built-in OAuth entry runs the reauth flow end to end over
/// the API: `reauth_required` → consent page → provider redirect to the
/// legacy Spotify callback (or the pasted URL) → same entry `loaded`.
#[tokio::test]
async fn reauth_flow_relinks_through_legacy_and_pasted_callbacks() {
    use crate::integrations::oauth2;
    let forms: Forms = Default::default();
    let base = crate::testkit::serve_url(axum::Router::new().route("/token", axum::routing::post(fake_token_endpoint)).with_state(forms.clone())).await;
    let t = setup_full(true, Some(vec![Arc::new(CloudSvc(base))]));
    let hub = t.state.hub.clone();
    oauth2::set_credential(&hub, "cloudy", &oauth2::AppCredential { client_id: "cid".into(), client_secret: "sec".into() }).unwrap();
    oauth2::store_token(&hub, "c1", &oauth2::Token { access_token: "old".into(), reauth: true, ..Default::default() }).unwrap();
    let _ = t.state.integrations.create_entry_with_id("c1", "cloudy", "Cloudy", Default::default()).await;

    let (_, list) = call(&t, "GET", "/api/integrations", Some(&t.admin), None, None).await;
    assert_eq!(entry_state(&list, "cloudy", "c1"), "reauth_required");
    let cloudy = list.as_array().unwrap().iter().find(|i| i["domain"] == "cloudy").unwrap();
    assert_eq!(cloudy["flows"]["reauth"], true, "the UI's Reconnect starts the reauth flow");

    // Existing Spotify apps are registered with the legacy callback: the flow keeps it.
    let legacy = "http://127.0.0.1:8125/api/spotify/callback";
    let start = json!({"source": "reauth", "entry_id": "c1", "redirect_uri": legacy});
    let (st, _) = call(&t, "POST", "/api/flows", Some(&t.user), Some(start.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "admin only");
    let (st, v) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(start), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["type"].as_str(), v["step_id"].as_str(), v["source"].as_str()), (Some("external"), Some("oauth"), Some("reauth")), "{v}");
    let flow_id = v["flow_id"].as_str().unwrap().to_owned();
    let q: std::collections::HashMap<String, String> = url::Url::parse(v["url"].as_str().unwrap()).unwrap().query_pairs().into_owned().collect();
    assert_eq!(q["redirect_uri"], legacy);

    // "Continue" before signing in: still waiting (with a fresh consent URL).
    let (_, w) = call(&t, "POST", &format!("/api/flows/{flow_id}"), Some(&t.admin), Some(json!({"input": {}})), None).await;
    assert_eq!(w["type"], "external", "{w}");
    let state = url_state(&w["url"]);

    // The provider redirects to the legacy callback (no session: the state is the credential).
    let body = get_html(&t, &format!("/api/spotify/callback?code=good&state={state}")).await;
    assert!(body.contains("Signed in"), "{body}");
    assert_eq!(forms.lock().last().unwrap()["redirect_uri"], legacy, "code exchanged with the registered redirect URI");
    let (st, done) = call(&t, "GET", &format!("/api/flows/{flow_id}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(done["type"], "create_entry", "{done}");
    assert_eq!((done["entry"]["entry_id"].as_str(), done["entry"]["state"].as_str()), (Some("c1"), Some("loaded")), "{done}");
    let (_, list) = call(&t, "GET", "/api/integrations", Some(&t.admin), None, None).await;
    assert_eq!(entry_state(&list, "cloudy", "c1"), "loaded");
    assert_eq!(oauth2::link_state(&hub, "c1"), "linked");
    assert_eq!(t.state.integrations.entries().len(), 1, "same entry, no duplicate");
    // Single use.
    let body = get_html(&t, &format!("/api/spotify/callback?code=good&state={state}")).await;
    assert!(body.contains("unknown or expired"), "{body}");

    // Revoked again; this time the browser can't reach the hub: the pasted URL finishes the flow.
    let mut tok = oauth2::token(&hub, "c1").unwrap();
    tok.reauth = true;
    oauth2::store_token(&hub, "c1", &tok).unwrap();
    let _ = t.state.integrations.update_entry("c1", None, None, None).await;
    let (_, list) = call(&t, "GET", "/api/integrations", Some(&t.admin), None, None).await;
    assert_eq!(entry_state(&list, "cloudy", "c1"), "reauth_required");
    let (_, v) = call(
        &t,
        "POST",
        "/api/flows",
        Some(&t.admin),
        Some(json!({"source": "reauth", "entry_id": "c1", "redirect_uri": "https://hub.example/api/oauth2/callback"})),
        None,
    )
    .await;
    let flow_id = v["flow_id"].as_str().unwrap().to_owned();
    let pasted = format!("https://hub.example/api/oauth2/callback?state={}&code=good", url_state(&v["url"]));
    let (st, r) = call(&t, "POST", "/api/oauth2/complete", Some(&t.admin), Some(json!({ "url": pasted })), None).await;
    assert_eq!((st, r["flow"].as_bool()), (StatusCode::OK, Some(true)), "{r}");
    let (_, done) = call(&t, "GET", &format!("/api/flows/{flow_id}"), Some(&t.admin), None, None).await;
    assert_eq!((done["type"].as_str(), done["entry"]["state"].as_str()), (Some("create_entry"), Some("loaded")), "{done}");
    assert_eq!(oauth2::token(&hub, "c1").unwrap().refresh_token.as_deref(), Some("r1"));
}

/// Lock + lights with real handlers; returns a token for "kid" (restricted, light.kid only).
/// bob (t.user) is a member without sensitive grants.
fn roles_home(t: &T) -> String {
    let hub = &t.state.hub;
    // Entity-owner routing (an explicitly registered service handler counts as cross-domain).
    let owner = crate::integrations::demo::virtual_owner("test");
    for (dom, name, st, area) in [("light", "Hall", "off", Some("Hall")), ("lock", "Front", "locked", Some("Hall")), ("light", "Kid", "off", None)] {
        let id = hub.register_entity("test", Some(name), dom, name, None, area, Some(owner.clone()));
        hub.states.set(&id, st, Default::default(), false, crate::core::Context::new());
    }
    let kid = t.state.auth.create_user("kid", "password123", "Kid", false).unwrap();
    let mut k = kid.clone();
    k.role = crate::auth::Role::Restricted;
    k.scope = crate::auth::Scope { entities: vec!["light.kid".into()], ..Default::default() };
    t.state.auth.save_user(&k).unwrap();
    t.state.auth.issue(&kid.id, "t", TokenKind::Session).unwrap()
}

#[tokio::test]
async fn rest_enforces_roles_and_scopes() {
    let t = setup();
    let kid = roles_home(&t);
    let hall = t.state.hub.registry.areas().into_iter().find(|a| a.name == "Hall").unwrap().id;
    // Member without the lock grant: 403, nothing ran.
    let (st, r) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.user), Some(json!({ "entity_id": "lock.front" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked");
    // light.turn_on on the hall (which holds the lock) acts on the light only: allowed.
    let (st, r) = call(&t, "POST", "/api/services/light/turn_on", Some(&t.user), Some(json!({ "area_id": hall })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(t.state.hub.states.get("light.hall").unwrap().state, "on");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked");
    // homeassistant.turn_on on the hall would touch the lock: rejected as a whole.
    let (st, _) = call(&t, "POST", "/api/services/homeassistant/turn_on", Some(&t.user), Some(json!({ "area_id": hall })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Restricted: 403 on the lock and on a light outside scope.
    for (svc, id) in [("lock/unlock", "lock.front"), ("light/turn_on", "light.hall")] {
        let (st, _) = call(&t, "POST", &format!("/api/services/{svc}"), Some(&kid), Some(json!({ "entity_id": id })), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{svc}");
    }
    let (st, _) = call(&t, "POST", "/api/services/light/turn_on", Some(&kid), Some(json!({ "entity_id": "light.kid" })), None).await;
    assert_eq!(st, StatusCode::OK);
    // Admin may.
    let (st, _) = call(&t, "POST", "/api/services/lock/unlock", Some(&t.admin), Some(json!({ "entity_id": "lock.front" })), None).await;
    assert_eq!(st, StatusCode::OK);
    // Filtered reads.
    let (_, states) = call(&t, "GET", "/api/states", Some(&kid), None, None).await;
    let ids: Vec<&str> = states.as_array().unwrap().iter().map(|s| s["entity_id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["light.kid"]);
    let (st, _) = call(&t, "GET", "/api/states/lock.front", Some(&kid), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, h) = call(&t, "GET", "/api/history?entity_id=lock.front,light.kid", Some(&kid), None, None).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    assert!(!h.to_string().contains("lock.front"), "{h}");
    let (_, r) = call(&t, "POST", "/api/template", Some(&kid), Some(json!({ "template": "{{ states('lock.front') }}/{{ states('light.kid') }}" })), None).await;
    assert_eq!(r["result"], "unknown/on", "{r}");
    let (_, r) = call(&t, "POST", "/api/template", Some(&t.admin), Some(json!({ "template": "{{ states('lock.front') }}" })), None).await;
    assert_eq!(r["result"], "unlocked", "{r}");
    // /api/auth/me reports role and capabilities; is_admin kept for old clients.
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&kid), None, None).await;
    assert_eq!(
        (me["role"].as_str(), me["is_admin"].as_bool(), me["capabilities"]["configure"].as_bool()),
        (Some("restricted"), Some(false), Some(false)),
        "{me}"
    );
    // Settings stay admin-only.
    let (st, _) = call(&t, "GET", "/api/users", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn ws_enforces_roles_and_hides_call_service_events() {
    use futures::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::Message;
    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
    async fn open(addr: SocketAddr, tok: &str) -> Ws {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/websocket")).await.unwrap();
        ws.next().await.unwrap().unwrap(); // auth_required
        ws.send(Message::Text(json!({ "type": "auth", "access_token": tok }).to_string().into())).await.unwrap();
        let ok: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(ok["type"], "auth_ok");
        ws
    }
    async fn ask(ws: &mut Ws, v: Value) -> Value {
        let id = v["id"].clone();
        ws.send(Message::Text(v.to_string().into())).await.unwrap();
        loop {
            let m: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            if m["id"] == id && m["type"] == "result" {
                return m;
            }
        }
    }
    let t = setup();
    let kid = roles_home(&t);
    let addr = crate::testkit::serve(t.app.clone()).await;
    let mut bob = open(addr, &t.user).await;
    // Template limit errors (#45) carry their hub message.
    let r = ask(&mut bob, json!({ "id": 90, "type": "render_template", "template": "{% for i in range(10**9) %}{% endfor %}" })).await;
    assert_eq!((r["success"].as_bool(), r["error"]["i18n"]["message"].as_str()), (Some(false), Some("template.limit.items")), "{r}");
    let r = ask(&mut bob, json!({ "id": 1, "type": "call_service", "domain": "lock", "service": "unlock", "target": { "entity_id": "lock.front" } })).await;
    assert_eq!((r["success"].as_bool(), r["error"]["code"].as_str()), (Some(false), Some("unauthorized")), "{r}");
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked");
    let r = ask(&mut bob, json!({ "id": 2, "type": "subscribe_events", "event_type": "call_service" })).await;
    assert_eq!(r["success"], false, "{r}");
    // All-events subscription: state changes arrive, call_service events don't.
    let r = ask(&mut bob, json!({ "id": 3, "type": "subscribe_events" })).await;
    assert_eq!(r["success"], true);
    let mut kidws = open(addr, &kid).await;
    let r = ask(&mut kidws, json!({ "id": 1, "type": "get_states" })).await;
    let ids: Vec<&str> = r["result"].as_array().unwrap().iter().map(|s| s["entity_id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["light.kid"]);
    let r = ask(&mut kidws, json!({ "id": 2, "type": "call_service", "domain": "lock", "service": "unlock", "target": { "entity_id": "lock.front" } })).await;
    assert_eq!(r["success"], false, "{r}");
    let r = ask(&mut kidws, json!({ "id": 3, "type": "call_service", "domain": "light", "service": "turn_on", "service_data": { "entity_id": "light.kid" } }))
        .await;
    assert_eq!(r["success"], true, "{r}");
    let mut seen = vec![];
    while let Ok(Some(Ok(m))) = tokio::time::timeout(std::time::Duration::from_millis(500), bob.next()).await {
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["type"] == "event" {
            seen.push(v["event"]["event_type"].as_str().unwrap().to_owned());
        }
    }
    assert!(seen.iter().any(|e| e == "state_changed"), "{seen:?}");
    assert!(!seen.iter().any(|e| e == "call_service"), "{seen:?}");
}

#[tokio::test]
async fn ownership_transfer_and_role_picker_endpoints() {
    let t = setup();
    let users = t.state.auth.users();
    let admin = users.iter().find(|u| u.username == "admin").unwrap().clone();
    let bob = users.iter().find(|u| u.username == "bob").unwrap().clone();
    // Make "admin" the owner (this setup skips onboarding).
    let mut o = admin.clone();
    o.role = crate::auth::Role::Owner;
    t.state.auth.save_user(&o).unwrap();
    let partner = t.state.auth.create_user("partner", "password123", "Partner", true).unwrap();
    let (st, _) = call(&t, "POST", &format!("/api/users/{}/transfer_ownership", partner.id), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", &format!("/api/users/{}/transfer_ownership", bob.id), Some(&t.admin), None, None).await;
    assert!(st.is_client_error(), "members can't receive ownership");
    let (st, _) = call(&t, "DELETE", &format!("/api/users/{}", admin.id), Some(&t.admin), None, None).await;
    assert!(st.is_client_error(), "owner undeletable");
    // Role picker: bob → restricted; is_admin still reported.
    let (st, r) = call(&t, "PUT", &format!("/api/users/{}", bob.id), Some(&t.admin), Some(json!({ "role": "restricted" })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!((r["role"].as_str(), r["is_admin"].as_bool()), (Some("restricted"), Some(false)));
    let (st, r) = call(&t, "POST", &format!("/api/users/{}/transfer_ownership", partner.id), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(t.state.auth.user(&partner.id).unwrap().role, crate::auth::Role::Owner);
    assert_eq!(t.state.auth.user(&admin.id).unwrap().role, crate::auth::Role::Admin);
}

#[tokio::test]
async fn members_only_dismiss_their_own_view_of_notifications() {
    let t = setup();
    use crate::core::notifications::{Audience, NewNotification};
    let mk = |id: &str, audience| NewNotification {
        id: Some(id.into()),
        title: "t".into(),
        message: "m".into(),
        source: "test".into(),
        link: None,
        audience,
        i18n: None,
    };
    t.state.hub.notify_with(mk("shared", Audience::All));
    t.state.hub.notify_with(mk("admins", Audience::Admins));
    let (_, r) = call(&t, "GET", "/api/notifications", Some(&t.user), None, None).await;
    assert_eq!(r["notifications"].as_array().unwrap().len(), 1, "{r}");
    let (st, _) = call(&t, "POST", "/api/notifications/admins/dismiss", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "can't dismiss what you can't see");
    let (st, _) = call(&t, "POST", "/api/notifications/shared/dismiss", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, r) = call(&t, "GET", "/api/notifications", Some(&t.admin), None, None).await;
    assert_eq!(r["notifications"].as_array().unwrap().len(), 2, "still there for the admin: {r}");
    // The global service is admin-only.
    let (st, _) = call(&t, "POST", "/api/services/persistent_notification/dismiss_all", Some(&t.user), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

/// User-roles phase 2: guest links, view as, scope edits, notification audience.
mod calendar;
/// Cloudflare Tunnel: token, client IP, self-test.
/// Promote the fixture's `admin` user to owner (owner-only endpoints).
fn make_owner(t: &T) {
    let mut owner = t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap();
    owner.role = crate::auth::Role::Owner;
    t.state.auth.save_user(&owner).unwrap();
}

/// Installing plugin code and choosing where it comes from runs code on the hub: owner only.
#[tokio::test]
async fn plugin_install_and_registries_are_owner_only() {
    let t = setup();
    for (m, p, b) in [
        ("POST", "/api/plugins/install", json!({ "source": "/nonexistent/plugin" })),
        ("POST", "/api/plugins/registry/install", json!({ "id": "nope" })),
        ("PUT", "/api/plugins/registry", json!({ "registries": [] })),
    ] {
        let (st, v) = call(&t, m, p, Some(&t.admin), Some(b.clone()), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "admin {m} {p}: {v}");
        let (st, _) = call(&t, m, p, Some(&t.user), Some(b), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "member {m} {p}");
    }
    make_owner(&t);
    let (st, v) = call(&t, "PUT", "/api/plugins/registry", Some(&t.admin), Some(json!({ "registries": [] })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = call(&t, "POST", "/api/plugins/install", Some(&t.admin), Some(json!({ "source": "/nonexistent/plugin" })), None).await;
    assert_ne!(st, StatusCode::FORBIDDEN, "owner may try to install");
}

mod access_gaps;
/// Account and credential changes (fresh step-up, phone tokens, own account).
mod accounts;
/// Scripts / scenes / manual automation runs act with the caller's rights (#44).
mod caller_runs;
mod cloudflare;
mod guests;
/// Security / permission revision: regressions for each finding.
mod hardening;
/// Languages and hub message keys.
mod i18n;
/// Member invites; restoring a backup before onboarding.
mod invites;
/// Setup journey ("Next step").
mod journey;
/// Phone app: pairing, webhook, push, location privacy.
mod mobile;
/// Owner actions that run code or move the whole home; command-line integrations.
mod owner_code;
/// Away from home: one fail-closed decision per request.
mod remote_detect;
mod reset;
/// Dashboard resources (custom cards).
mod resources;
mod security;
/// The owner's browser shell.
mod terminal;
/// UI themes: per-user appearance, admin-only theme management.
mod themes;
/// Automation webhook triggers (#46).
mod webhooks;
/// Zones API, home radius and map tile settings.
mod zones;

#[tokio::test]
async fn statistics_period_param() {
    use chrono::{Duration, SecondsFormat, Utc};
    let t = setup();
    let hub = &t.state.hub;
    hub.set_state(
        "sensor.temp",
        "20",
        json!({"state_class": "measurement", "unit_of_measurement": "°C"}).as_object().cloned().unwrap(),
        crate::core::Context::new(),
    );
    let now = Utc::now();
    let t0 = crate::core::statistics::floor_hour(now) - Duration::hours(1);
    for i in 0..12 {
        let p =
            crate::core::storage::HistoryPoint { state: (20 + i).to_string(), attributes: Default::default(), last_changed: t0 + Duration::minutes(i * 5 + 1) };
        hub.storage.history_append(&[("sensor.temp".into(), p)]).unwrap();
    }
    crate::core::statistics::compile_pending(hub, now).unwrap();
    crate::core::statistics::compile_short_pending(hub, now, &mut crate::core::statistics::ShortTerm::new(10)).unwrap();
    let start = t0.to_rfc3339_opts(SecondsFormat::Secs, true);
    let end = (t0 + Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let q = |p: &str| format!("/api/statistics?entity_id=sensor.temp&start={start}&end={end}&period={p}");
    let (st, v) = call(&t, "GET", &q("5minute"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let rows = v["sensor.temp"].as_array().unwrap();
    assert_eq!(rows.len(), 12, "{v}");
    assert_eq!(rows[1]["min"], 20.0);
    assert_eq!(rows[1]["max"], 21.0);
    let (st, v) = call(&t, "GET", &q("hour"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["sensor.temp"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["sensor.temp"][0]["max"], 31.0);
    let (st, v) = call(&t, "GET", &q("minute"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v.to_string().contains("5minute"), "{v}");
}

#[tokio::test]
async fn template_help_and_error_position() {
    let t = setup();
    // Any signed-in user gets the reference; anonymous does not.
    let (st, _) = call(&t, "GET", "/api/template/help", None, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, h) = call(&t, "GET", "/api/template/help", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    let entries = h["entries"].as_array().unwrap();
    let e = entries.iter().find(|e| e["name"] == "is_state").expect("is_state");
    assert_eq!((e["kind"].as_str(), e["i18n"]["description"].as_str()), (Some("function"), Some("template.fn.is_state")));
    assert!(entries.iter().any(|e| e["kind"] == "filter" && e["name"] == "float"));
    // Render errors carry where they happened.
    let (st, r) = call(&t, "POST", "/api/template", Some(&t.admin), Some(json!({ "template": "a\n{{ 1 + }}" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{r}");
    assert_eq!(r["line"], 2, "{r}");
    assert!(r["start"].as_u64().is_some() && r["message"].as_str().unwrap().starts_with("template syntax"), "{r}");
    // Limit errors (#45) name a translatable message, also over the WebSocket.
    let (st, r) = call(&t, "POST", "/api/template", Some(&t.user), Some(json!({ "template": "{% set n = 10 %}{{ 'x' * n ** 9 }}" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{r}");
    assert_eq!(r["i18n"]["message"], "template.limit.value", "{r}");
    assert_eq!(r["i18n"]["params"]["kib"], 1024, "{r}");
    assert!(r["message"].as_str().unwrap().contains("too large"), "{r}");
}

/// Turning voice commands on or off is for admins, and recorded.
#[tokio::test]
async fn voice_commands_are_admin_only_and_audited() {
    let t = setup();
    for (m, p, b) in [
        ("GET", "/api/voice/engine", None),
        ("POST", "/api/voice/engine/enable", Some(json!({ "language": "uk" }))),
        ("POST", "/api/voice/engine/cancel", Some(json!({}))),
        ("POST", "/api/voice/engine/disable", Some(json!({ "remove": true }))),
    ] {
        let (st, _) = call(&t, m, p, Some(&t.user), b, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {p}");
    }
    let (st, s) = call(&t, "GET", "/api/voice/engine", Some(&t.admin), None, None).await;
    assert_eq!((st, &s["phase"]), (StatusCode::OK, &json!("off")));
    // The test build has no helper: a clear answer, with a message key for the UI.
    let (st, r) = call(&t, "POST", "/api/voice/engine/enable", Some(&t.admin), Some(json!({ "language": "uk" })), None).await;
    assert!(st == StatusCode::BAD_REQUEST && r["message"].as_str().unwrap().contains("not available on this device"), "{r}");
    let (st, _) = call(&t, "POST", "/api/voice/engine/disable", Some(&t.admin), Some(json!({})), None).await;
    assert_eq!(st, StatusCode::OK);
    t.state.auth.audit.flush();
    let (_, log) = call(&t, "GET", "/api/audit", Some(&t.admin), None, None).await;
    assert!(log.to_string().contains("voice commands: turn off"), "{log}");
}

/// "Both" without a language uses the one voice commands are turned on for.
#[tokio::test]
async fn voice_setup_uses_the_language_of_the_commands() {
    use crate::voice::{Provider, ProviderKind, Voice};
    let t = setup();
    let both = || call(&t, "POST", "/api/voice/setup", Some(&t.admin), Some(json!({ "preset": "both" })), None);
    let (st, r) = both().await;
    assert!(st == StatusCode::BAD_REQUEST && r["message"].as_str().unwrap().contains("turn them on first"), "{r}");
    t.state.hub.storage.set("voice/engine", &json!({ "language": "uk", "previous": null })).unwrap();
    for (id, closed, languages) in [("stt.alfred_voice", true, vec!["uk".to_owned()]), ("stt.whisper", false, vec![])] {
        Voice::get(&t.state.hub).register_provider(Provider {
            entity_id: id.into(),
            kind: ProviderKind::Stt,
            name: id.into(),
            program: String::new(),
            host: String::new(),
            port: 0,
            entry_id: id.into(),
            available: true,
            closed_vocabulary: closed,
            languages,
            models: vec![],
            voices: vec![],
            generation: 0,
        });
    }
    let (st, p) = both().await;
    assert_eq!((st, &p["language"], &p["stt_engines"]), (StatusCode::OK, &json!("uk"), &json!(["stt.alfred_voice", "stt.whisper"])), "{p}");
}

/// Offline chat: a command for something the hub does not have names it instead of
/// "didn't understand" (a fresh hub with no lights yet).
#[tokio::test]
async fn offline_chat_names_a_missing_device() {
    let t = setup();
    let (st, v) = call(&t, "POST", "/api/ai/conversation", Some(&t.admin), Some(json!({ "text": "turn on the garden fountain" })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let s = v.to_string();
    assert!(s.contains("garden fountain") && !s.contains("didn't understand"), "{s}");
}

/// A scanned tag runs its automations as the person who reported it; restricted users
/// and guests cannot report tags; tag ids are masked for non-admins.
#[tokio::test]
async fn tag_scans_run_as_the_reporter() {
    let t = setup();
    let kid = roles_home(&t);
    let a = json!({ "id": "door_tag", "alias": "Door tag", "triggers": [{ "platform": "tag", "tag_id": "secret-tag-1" }],
        "actions": [{ "service": "lock.unlock", "target": { "entity_id": "lock.front" } }] });
    let (st, v) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(a), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = call(&t, "POST", "/api/events/tag_scanned", Some(&kid), Some(json!({ "tag_id": "secret-tag-1" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "restricted users cannot report tags");
    // A member without the lock grant: the run is theirs, the unlock is refused.
    let (st, _) = call(&t, "POST", "/api/events/tag_scanned", Some(&t.user), Some(json!({ "tag_id": "secret-tag-1" })), None).await;
    assert_eq!(st, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(t.state.hub.states.get("lock.front").unwrap().state, "locked");
    // The member does not see the tag id in the automation.
    let (st, v) = call(&t, "GET", "/api/automations/door_tag", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(!v.to_string().contains("secret-tag-1"), "{v}");
}

/// Callers without a whole-home scope see the heating as not running and only the
/// devices they can see on the house plan.
#[tokio::test]
async fn heating_and_house_plan_need_a_whole_home_scope() {
    let t = setup();
    let kid = roles_home(&t);
    let plan = json!({ "plan": { "floors": [{ "id": "g", "name": "Ground", "rooms": [] }],
        "placements": [{ "entity_id": "light.kid", "floor_id": "g", "x": 1.0, "y": 1.0 }, { "entity_id": "lock.front", "floor_id": "g", "x": 2.0, "y": 1.0 }] }, "create_areas": false });
    let (st, r) = call(&t, "PUT", "/api/house", Some(&t.admin), Some(plan), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (_, v) = call(&t, "GET", "/api/house", Some(&kid), None, None).await;
    let s = v.to_string();
    assert!(s.contains("light.kid") && !s.contains("lock.front"), "{s}");
    let (_, v) = call(&t, "GET", "/api/house", Some(&t.user), None, None).await;
    assert!(v.to_string().contains("lock.front"), "members see the whole plan");
    let (st, v) = call(&t, "GET", "/api/heating", Some(&kid), None, None).await;
    assert_eq!((st, v["configured"].as_bool()), (StatusCode::OK, Some(false)), "{v}");
}
