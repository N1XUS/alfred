//! Ways around the password, the roles and the limits of a link: each of these worked once.

use super::*;

const HOME: Option<&str> = Some("192.168.1.9:4000");

/// `call` from away, through the remote-access relay.
async fn away(t: &T, method: &str, uri: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let b = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-alfred-via", "relay")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"));
    let mut req = b.body(body.map_or(Body::empty(), |v| Body::from(v.to_string()))).unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:6000".parse::<SocketAddr>().unwrap()));
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn user_id(t: &T, name: &str) -> String {
    t.state.auth.users().into_iter().find(|u| u.username == name).unwrap().id
}

fn asks_password(r: &(StatusCode, Value)) -> bool {
    r.0 == StatusCode::UNAUTHORIZED && r.1["code"] == "step_up_required"
}

fn commands(t: &T) -> usize {
    t.state.integrations.entries().iter().filter(|e| e.domain == "command_line").count()
}

/// Setup flows follow the same rule as creating the entry directly: integrations that run
/// commands are for the owner, after a fresh password.
#[tokio::test]
async fn setup_flows_do_not_run_commands_for_admins() {
    let t = setup();
    let start = json!({ "handler": "command_line" });
    let (st, r) = call(&t, "POST", "/api/flows", Some(&t.admin), Some(start.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    // A flow that exists already is no way in either.
    let id = t.state.flows.start("command_line", "user", Default::default()).await.unwrap().flow_id;
    let step = json!({ "input": { "kind": "sensor", "name": "x", "command": "true" } });
    let (st, r) = call(&t, "POST", &format!("/api/flows/{id}"), Some(&t.admin), Some(step.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    make_owner(&t);
    t.state.auth.backdate_step_up(&t.admin, 600);
    assert!(asks_password(&call(&t, "POST", "/api/flows", Some(&t.admin), Some(start.clone()), HOME).await));
    assert!(asks_password(&call(&t, "POST", &format!("/api/flows/{id}"), Some(&t.admin), Some(step.clone()), HOME).await));
    assert_eq!(commands(&t), 0);
    // The owner, with a fresh password: as before.
    t.state.auth.mark_step_up(&t.admin);
    let (st, r) = call(&t, "POST", &format!("/api/flows/{id}"), Some(&t.admin), Some(step), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(commands(&t), 1);
    let eid = t.state.integrations.entries().into_iter().find(|e| e.domain == "command_line").unwrap().entry_id;
    // Entry flows name the entry, not the integration.
    let admin2 = t.state.auth.create_user("second", "password123", "Second", true).unwrap();
    let tok = t.state.auth.issue(&admin2.id, "t", TokenKind::Session).unwrap();
    t.state.auth.mark_step_up(&tok);
    for source in ["options", "reconfigure"] {
        let (st, r) = call(&t, "POST", "/api/flows", Some(&tok), Some(json!({ "source": source, "entry_id": eid })), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{source}: {r}");
    }
    // Other integrations: admins as before.
    let (st, r) = call(&t, "POST", "/api/flows", Some(&tok), Some(json!({ "handler": "mqtt" })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// A group operates its members: a lock put into one from away, through the setup form, asks
/// for the password.
#[tokio::test]
async fn setup_form_asks_before_a_lock_joins_a_group_from_away() {
    let t = setup();
    for e in ["lock.front", "switch.lamp"] {
        t.state.hub.states.set(e, "off", Default::default(), false, crate::core::Context::default());
    }
    t.state.auth.backdate_step_up(&t.admin, 600);
    let id = t.state.flows.start("group", "user", Default::default()).await.unwrap().flow_id;
    let url = format!("/api/flows/{id}");
    let form = |member: &str| Some(json!({ "input": { "group_type": "switch", "name": "Both", "entities": [member] } }));
    let groups = || t.state.integrations.entries().iter().filter(|e| e.domain == "group").count();
    assert!(asks_password(&away(&t, "POST", &url, &t.admin, form("lock.front")).await));
    assert_eq!(groups(), 0);
    let (st, r) = away(&t, "POST", &url, &t.admin, form("switch.lamp")).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(groups(), 1);
}

/// Turning the password question off, or handing the home over, asks for the password.
#[tokio::test]
async fn security_settings_and_ownership_need_a_fresh_password() {
    let t = setup();
    make_owner(&t);
    let second = t.state.auth.create_user("second", "password123", "Second", true).unwrap();
    let (_, mut sec) = call(&t, "GET", "/api/security", Some(&t.admin), None, None).await;
    sec["step_up"] = json!(false);
    let tries = [
        ("PUT", "/api/security".to_owned(), sec),
        ("PUT", "/api/auth/trusted_networks".into(), json!({ "networks": ["192.168.1.0/24"] })),
        ("POST", format!("/api/users/{}/transfer_ownership", second.id), json!({})),
    ];
    let phone = t.state.auth.issue(&user_id(&t, "admin"), "iPhone", TokenKind::Mobile).unwrap();
    t.state.auth.mark_step_up(&phone);
    t.state.auth.backdate_step_up(&t.admin, 600);
    for (m, uri, body) in &tries {
        let r = call(&t, m, uri, Some(&t.admin), Some(body.clone()), HOME).await;
        assert!(asks_password(&r), "{m} {uri}: {r:?}");
        let r = away(&t, m, uri, &t.admin, Some(body.clone())).await;
        assert!(asks_password(&r), "{m} {uri} from away: {r:?}");
        let (st, r) = call(&t, m, uri, Some(&phone), Some(body.clone()), HOME).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {uri} with a phone token: {r}");
    }
    assert!(t.state.auth.security().step_up);
    assert_eq!(t.state.auth.user(&user_id(&t, "admin")).unwrap().role, crate::auth::Role::Owner);
    t.state.auth.mark_step_up(&t.admin);
    for (m, uri, body) in &tries {
        let (st, r) = call(&t, m, uri, Some(&t.admin), Some(body.clone()), HOME).await;
        assert_eq!(st, StatusCode::OK, "{m} {uri}: {r}");
    }
}

/// From away, every way to store an unlock asks for the password, as saving the automation does.
#[tokio::test]
async fn imports_scenes_and_blueprints_from_away_need_a_fresh_password() {
    let t = setup();
    roles_home(&t);
    t.state.auth.backdate_step_up(&t.admin, 600);
    let auto = "- id: night\n  alias: Night\n  triggers:\n    - trigger: time\n      at: '03:00'\n  actions:\n    - action: lock.unlock\n      target:\n        entity_id: lock.front\n";
    let import = json!({ "automations": auto, "dry_run": false });
    let r = away(&t, "POST", "/api/import/homeassistant", &t.admin, Some(import.clone())).await;
    assert!(asks_password(&r), "{r:?}");
    let (st, r) = away(&t, "POST", "/api/import/homeassistant", &t.admin, Some(json!({ "automations": auto, "dry_run": true }))).await;
    assert_eq!(st, StatusCode::OK, "only looking is fine: {r}");

    let unlocked = json!({ "id": "evening", "name": "Evening", "entities": { "light.hall": "on", "lock.front": "unlocked" } });
    let r = away(&t, "POST", "/api/scenes", &t.admin, Some(unlocked.clone())).await;
    assert!(asks_password(&r), "{r:?}");
    let r = away(&t, "PUT", "/api/scenes/evening", &t.admin, Some(unlocked.clone())).await;
    assert!(asks_password(&r), "{r:?}");
    let (st, r) = away(&t, "POST", "/api/scenes", &t.admin, Some(json!({ "id": "dim", "name": "Dim", "entities": { "light.hall": "on" } }))).await;
    assert_eq!(st, StatusCode::OK, "{r}");

    // What a template picks is only known when it runs, with nobody there.
    for action in [
        json!({ "action": "lock.unlock", "target": { "entity_id": "{{ 'lock.front' }}" } }),
        json!({ "action": "{{ 'lock.unlock' }}", "target": { "entity_id": "lock.front" } }),
        json!({ "action": "homeassistant.turn_off", "target": { "entity_id": "{{ 'lock.front' }}" } }),
    ] {
        let a = json!({ "id": "tpl", "alias": "T", "triggers": [{ "platform": "time", "at": "03:00" }], "actions": [action] });
        let r = away(&t, "POST", "/api/automations", &t.admin, Some(a)).await;
        assert!(asks_password(&r), "{action}: {r:?}");
    }
    let light = json!({ "id": "tpl", "alias": "T", "triggers": [{ "platform": "time", "at": "03:00" }],
        "actions": [{ "action": "light.turn_on", "target": { "entity_id": "{{ 'light.hall' }}" } }, { "action": "lock.lock", "target": { "entity_id": "{{ 'lock.front' }}" } }] });
    let (st, r) = away(&t, "POST", "/api/automations", &t.admin, Some(light)).await;
    assert_eq!(st, StatusCode::OK, "{r}");

    // A blueprint automations use: replacing it replaces their steps.
    let bp =
        |steps: &str| format!("blueprint:\n  name: Door\n  domain: automation\n  author: Me\ntriggers:\n  - trigger: time\n    at: '03:00'\nactions:\n{steps}");
    let (st, r) = call(&t, "POST", "/api/blueprints/import", Some(&t.admin), Some(json!({ "yaml": bp("  - event: chime\n") })), HOME).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let uses = json!({ "id": "door", "alias": "Door", "use_blueprint": { "path": "me/door.yaml", "input": {} } });
    let (st, r) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(uses), HOME).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let evil = bp("  - action: lock.unlock\n    target:\n      entity_id: lock.front\n");
    let over = json!({ "yaml": evil, "overwrite": true });
    let r = away(&t, "POST", "/api/blueprints/import", &t.admin, Some(over.clone())).await;
    assert!(asks_password(&r), "{r:?}");
    assert!(!json!(t.state.engine.get("door")).to_string().contains("lock.unlock"));
    assert!(t.state.engine.get("night").is_none());
    assert!(t.state.engine.scenes().iter().all(|s| s.id != "evening"));
    // With the password just entered: all of it goes through.
    t.state.auth.mark_step_up(&t.admin);
    for (uri, body) in [("/api/import/homeassistant", import), ("/api/scenes", unlocked), ("/api/blueprints/import", over)] {
        let (st, r) = away(&t, "POST", uri, &t.admin, Some(body)).await;
        assert_eq!(st, StatusCode::OK, "{uri}: {r}");
    }
}

/// The chat switch of a guest link holds however the address is spelled.
#[tokio::test]
async fn a_link_without_chat_cannot_spell_its_way_to_the_assistant() {
    let t = setup();
    roles_home(&t);
    let exp = (chrono::Utc::now() + chrono::Duration::days(2)).to_rfc3339();
    let (st, r) =
        call(&t, "POST", "/api/guest_links", Some(&t.admin), Some(json!({ "name": "Sitter", "expires_at": exp, "entities": ["light.kid"] })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (_, r) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": r["code"] })), Some("192.168.1.30:5000")).await;
    let guest = r["token"].as_str().unwrap().to_owned();
    for uri in ["/api/services/ai/ask", "/api/services/%61i/ask", "/api/services/a%69/ask", "/api/services/%61%69/%61sk"] {
        let (st, r) = call(&t, "POST", uri, Some(&guest), Some(json!({ "prompt": "hi", "entity_id": "light.kid" })), HOME).await;
        assert_eq!((st, r["message"].as_str()), (StatusCode::FORBIDDEN, Some("not available with this guest link")), "{uri}: {r}");
    }
}

/// Restricted users and guests cannot turn a session into a phone that never expires.
#[tokio::test]
async fn restricted_users_cannot_pair_a_phone_themselves() {
    let t = setup();
    let kid = roles_home(&t);
    t.state.auth.mark_step_up(&kid);
    let (st, r) = call(&t, "POST", "/api/mobile/pair", Some(&kid), Some(json!({})), HOME).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    // A parent may add the child's phone.
    let (st, r) = call(&t, "POST", "/api/mobile/pair", Some(&t.admin), Some(json!({ "user_id": user_id(&t, "kid") })), HOME).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, r) = call(&t, "POST", "/api/mobile/pair", Some(&t.user), Some(json!({})), HOME).await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// The household's media is for those who see the whole home, not for a guest with one lamp.
#[tokio::test]
async fn media_sources_are_hidden_from_restricted_users() {
    let t = setup();
    let kid = roles_home(&t);
    let media = t.state.hub.config_dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::write(media.join("family.jpg"), b"x").unwrap();
    let local = "media_content_id=media-source%3A%2F%2Fmedia_source%2Flocal";
    for q in ["", "?", &format!("?{local}"), "?media_content_id=%20media-source%3A%2F%2F", &format!("?entity_id=light.kid&{local}")] {
        let (st, r) = call(&t, "GET", &format!("/api/media_source/browse{q}"), Some(&kid), None, HOME).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{q}: {r}");
    }
    let (st, r) = call(&t, "GET", &format!("/api/media_source/browse?{local}"), Some(&t.user), None, HOME).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert!(r.to_string().contains("family.jpg"), "{r}");
}

/// The media folder option cannot point at the hub's own files, and only media is served.
#[tokio::test]
async fn the_media_folder_cannot_be_the_hubs_keys() {
    use crate::integrations::media_source::{media_dir, resolve};
    let t = setup();
    let dir = t.state.hub.config_dir.clone();
    for d in ["tls", "media"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("tls/ca-key.pem"), b"secret").unwrap();
    std::fs::write(dir.join("media/notes.pem"), b"x").unwrap();
    std::fs::write(dir.join("media/song.mp3"), b"x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("tls/ca-key.pem"), dir.join("media/link.mp3")).unwrap();
    let play = |f: &str| format!("media-source://media_source/local/{f}");
    for folder in ["tls", "TLS", "./tls", "plugin_data", "voice", "media/../tls"] {
        let r = t.state.integrations.create_entry("media_source", "Media", json!({ "folder": folder }).as_object().cloned().unwrap()).await;
        // Refused, or stored but not used: never the folder asked for.
        assert!(media_dir(&t.state.hub).starts_with(dir.join("media")), "{folder}");
        assert!(resolve(&t.state.hub, &play("ca-key.pem"), None).await.is_err(), "{folder}");
        drop(r);
        for e in t.state.integrations.entries().into_iter().filter(|e| e.domain == "media_source") {
            t.state.integrations.delete_entry(&e.entry_id).await.unwrap();
        }
    }
    assert!(resolve(&t.state.hub, &play("notes.pem"), None).await.is_err(), "not media");
    #[cfg(unix)]
    assert!(resolve(&t.state.hub, &play("link.mp3"), None).await.is_err(), "leads out of the folder");
    assert!(resolve(&t.state.hub, &play("song.mp3"), None).await.is_ok());
}

/// The same listing through a player's own service.
#[tokio::test]
async fn players_do_not_list_the_homes_media_for_restricted_users() {
    use crate::auth::perm::{Permissions, Principal, Role, Scope};
    let t = setup();
    let scope = Scope { entities: vec!["media_player.tv".into()], ..Default::default() };
    let perms = Permissions::compile(Role::Restricted, &scope, Some(&t.state.hub));
    let kid = Principal::new(Some("k".into()), "Kid".into(), Role::Restricted, Arc::new(perms));
    let target = crate::core::Target::entities(["media_player.tv"]);
    t.state.hub.set_state("media_player.tv", "idle", Default::default(), crate::core::Context::new());
    let data = |id: &str| json!({ "media_content_id": id }).as_object().cloned().unwrap();
    let browse = |id: &str| kid.check_call(&t.state.hub, "media_player", "browse_media", &target, &data(id));
    assert!(browse(" media-source://media_source/local").is_err());
    assert!(browse("playlist:1").is_ok());
}

/// A device that takes a lock's place is operated by whatever operated the lock.
#[tokio::test]
async fn replacing_a_lock_from_away_needs_a_fresh_password() {
    let t = setup();
    let hub = &t.state.hub;
    hub.set_state("lock.front", "locked", Default::default(), crate::core::Context::new());
    hub.registry.get_or_create_entity("test", None, "lock.front", Some("door".into()), None);
    t.state.auth.backdate_step_up(&t.admin, 600);
    let body = json!({ "old_device_id": "door", "new_device_id": "other" });
    assert!(asks_password(&away(&t, "POST", "/api/services/device/replace", &t.admin, Some(body)).await));
}
