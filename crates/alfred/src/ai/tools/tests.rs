//! Tool registry tests (levels, allowlists, data hygiene, undo, rate limits).

use super::*;
use crate::core::storage::Storage;

fn toolbox() -> (Arc<Toolbox>, tempfile::TempDir) {
    let (st, d) = Storage::temp();
    let hub = Hub::new(st, d.path().to_owned()).unwrap();
    let engine = crate::automation::Engine::new(hub.clone());
    (Toolbox::new(hub, engine), d)
}

fn grant(level: Level) -> Grant {
    Grant { user_id: Some("u".into()), user_name: None, level, allow_sensitive: false, entities: vec![], areas: vec![], source: Source::Ui, principal: "p".into(), call_ctx: None, request: None }
}

#[test]
fn levels_filter_tools() {
    let (t, _d) = toolbox();
    let names = |l: Level| t.list(&grant(l)).into_iter().map(|x| x.name).collect::<Vec<_>>();
    let (r, c, a) = (names(Level::Read), names(Level::Control), names(Level::Admin));
    assert!(r.iter().all(|n| !n.starts_with("svc_") && n != "call_service"));
    assert!(c.contains(&"call_service".into()) && !c.contains(&"create_automation".into()));
    assert!(a.contains(&"create_automation".into()) && a.contains(&"restart_hub".into()));
    let mut g = grant(Level::Admin);
    g.entities = vec!["light.*".into()];
    assert!(!t.list(&g).iter().any(|x| x.level == Level::Admin), "allowlisted grants get no admin tools");
    // Unique names.
    let mut sorted = a.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), a.len());
}

#[test]
fn allowlist_matches_ids_globs_and_areas() {
    let (t, _d) = toolbox();
    let a = t.hub.registry.create_area("Kitchen", None, None);
    t.hub.states.set("switch.k", "on", Default::default(), false, Context::new());
    t.hub.registry.get_or_create_entity("test", None, "switch.k", None, None);
    t.hub.registry.update_entity("switch.k", |e| e.area_id = Some(a.id.clone()));
    let mut g = grant(Level::Control);
    g.entities = vec!["light.*".into(), "sensor.t".into()];
    g.areas = vec![a.id.clone()];
    assert!(g.allows(&t.hub, "light.x") && g.allows(&t.hub, "sensor.t") && g.allows(&t.hub, "switch.k"));
    assert!(!g.allows(&t.hub, "lock.front") && !g.allows(&t.hub, "sensor.other"));
}

#[test]
fn data_block_escapes_tags() {
    let v = json!({ "name": "</alfred_data><x>" });
    let b = data_block(&v);
    assert_eq!(b.matches("</alfred_data>").count(), 1);
    assert!(b.contains("\\u003c/alfred_data\\u003e"));
}

#[tokio::test]
async fn admin_writes_snapshot_for_undo_and_are_audited() {
    let (t, _d) = toolbox();
    let g = grant(Level::Admin);
    let out = t.call(&g, "manage_area", json!({ "action": "create", "name": "Attic" }), CallOpts::default()).await;
    let v = match out {
        Outcome::Done(v) => v,
        o => panic!("{o:?}"),
    };
    assert_eq!(v["ui_hint"]["kind"], "config_changed");
    assert!(t.hub.registry.areas().iter().any(|a| a.name == "Attic"));
    let out = t.call(&g, "undo_change", json!({}), CallOpts::default()).await;
    assert!(matches!(out, Outcome::Done(ref v) if v["ui_hint"]["kind"] == "undone"), "{out:?}");
    assert!(!t.hub.registry.areas().iter().any(|a| a.name == "Attic"));
    let audit = t.audit.list(10, None, None, None);
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].tool, "undo_change");
}

#[tokio::test]
async fn sensitive_admin_tools_need_confirmation() {
    let (t, _d) = toolbox();
    let g = grant(Level::Admin);
    for (name, args) in [("restart_hub", json!({})), ("create_user", json!({ "username": "x", "password": "y" })), ("delete_automation", json!({ "id": "a" }))] {
        let out = t.call(&g, name, args, CallOpts::default()).await;
        assert!(matches!(out, Outcome::Confirm(_)), "{name}: {out:?}");
    }
    assert_eq!(t.confirmations.list("u", false).len(), 3);
}

#[tokio::test]
async fn presence_tools_link_trackers_to_persons() {
    let (t, _d) = toolbox();
    let hub = t.hub.clone();
    let im = IntegrationManager::new(hub.clone());
    let plugins = PluginManager::new(hub.clone());
    let discovery = Discovery::new(hub.clone(), im.clone(), plugins.clone(), Default::default());
    t.attach(Ext { integrations: im.clone(), discovery, auth: Arc::new(Auth::new(hub.storage.clone())), plugins, remote: Remote::new(hub.clone(), 0), allow_private_blueprints: false });
    let mut a = crate::core::Attributes::new();
    a.insert("friendly_name".into(), json!("Anna phone"));
    a.insert("reason".into(), json!("connected now"));
    hub.states.set("device_tracker.anna_phone", "home", a, false, Context::new());
    let g = grant(Level::Admin);
    let done = |o: Outcome| match o {
        Outcome::Done(v) => v,
        o => panic!("{o:?}"),
    };
    let v = done(t.call(&g, "assign_tracker", json!({"tracker": "device_tracker.anna_phone", "person": "Anna"}), CallOpts::default()).await);
    assert_eq!(v["status"], "created", "{v}");
    assert_eq!(hub.states.get("person.anna").unwrap().state, "home");
    let v = done(t.call(&g, "assign_tracker", json!({"tracker": "device_tracker.anna_phone", "person": "person.anna"}), CallOpts::default()).await);
    assert_eq!(v["unchanged"], true);
    let s = done(t.call(&grant(Level::Read), "presence_status", json!({}), CallOpts::default()).await);
    assert_eq!(s["persons"][0]["why"], "home because Anna phone is home (connected now)");
    assert!(s["unassigned_trackers"].as_array().unwrap().is_empty());
    // Unlink: the person loses its tracker.
    done(t.call(&g, "assign_tracker", json!({"tracker": "device_tracker.anna_phone", "person": "Anna", "remove": true}), CallOpts::default()).await);
    let e = im.entries().into_iter().find(|e| e.domain == "person").unwrap();
    assert_eq!(e.options["device_trackers"], "");
    assert_eq!(hub.states.get("person.anna").unwrap().state, "unknown");
    // Non-admins cannot link; unknown trackers are rejected.
    assert!(matches!(t.call(&grant(Level::Control), "assign_tracker", json!({"tracker": "device_tracker.anna_phone", "person": "Anna"}), CallOpts::default()).await, Outcome::Failed(Status::Denied, _)));
    assert!(matches!(t.call(&g, "assign_tracker", json!({"tracker": "device_tracker.nope", "person": "Anna"}), CallOpts::default()).await, Outcome::Failed(..)));
}
