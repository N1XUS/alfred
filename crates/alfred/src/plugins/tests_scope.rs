//! Plugin JSON-RPC scope (#47): a plugin only writes its own entities and only
//! calls / fires / subscribes / reads what its `plugin.toml` declares.

use super::*;
use crate::core::storage::Storage;
use crate::core::Access;

const BASE: &str = "id = \"scoped\"\nname = \"Scoped\"\ncommand = [\"true\"]\n";

struct Rig {
    hub: Arc<Hub>,
    mgr: Arc<PluginManager>,
    conn: Arc<Conn>,
    rx: mpsc::UnboundedReceiver<String>,
    subs: Arc<Mutex<HashMap<i64, JoinHandle<()>>>>,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new(extra: &str) -> Self {
        let (s, d) = Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let mgr = PluginManager::new(hub.clone());
        let m: Manifest = toml::from_str(&format!("{BASE}{extra}")).unwrap();
        m.validate().unwrap();
        mgr.add(d.path().join("plugins/scoped"), m);
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = Arc::new(Conn { tx, pending: Mutex::new(HashMap::new()), next_id: AtomicI64::new(1) });
        for (svc, access) in [("open", Access::Control), ("wipe", Access::Admin), ("fetch", Access::Sensitive)] {
            hub.services.register(
                ServiceDesc { domain: "test".into(), service: svc.into(), name: String::new(), description: String::new(), fields: Map::new(), access },
                Arc::new(|_hub, _call| Box::pin(async { Ok(json!({})) })),
            );
        }
        hub.set_state("lock.front_door", "locked", Map::new(), Context::new());
        hub.set_state("sensor.outside", "3", Map::new(), Context::new());
        Self { hub, mgr, conn, rx, subs: Arc::new(Mutex::new(HashMap::new())), _dir: d }
    }

    async fn call(&self, method: &str, p: Value) -> Result<Value> {
        self.mgr.dispatch("scoped", &self.conn, &self.subs, method, p).await
    }

    async fn err(&self, method: &str, p: Value) -> String {
        format!("{:#}", self.call(method, p).await.expect_err(method))
    }
}

#[tokio::test]
async fn plugin_writes_only_its_own_entities() {
    let r = Rig::new("");
    let own = r.call("register_entity", json!({ "domain": "sensor", "unique_id": "t", "name": "Scoped temp" })).await.unwrap();
    let own = own["entity_id"].as_str().unwrap().to_owned();
    r.call("set_state", json!({ "entity_id": own, "state": "21" })).await.unwrap();
    assert!(r.hub.states.is_state(&own, "21"));

    let e = r.err("set_state", json!({ "entity_id": "lock.front_door", "state": "unlocked" })).await;
    assert!(e.contains("not registered by plugin"), "{e}");
    assert!(r.hub.states.is_state("lock.front_door", "locked"), "foreign state untouched");
    let e = r.err("set_state", json!({ "entity_id": "sensor.brand_new", "state": "1" })).await;
    assert!(e.contains("register_entity"), "{e}");
    assert!(r.hub.states.get("sensor.brand_new").is_none());

    let e = r.err("remove_entity", json!({ "entity_id": "lock.front_door" })).await;
    assert!(e.contains("not registered by plugin"), "{e}");
    assert!(r.hub.states.get("lock.front_door").is_some());
    r.call("remove_entity", json!({ "entity_id": own })).await.unwrap();
    assert!(r.hub.states.get(&own).is_none());
}

#[tokio::test]
async fn register_entity_cannot_take_over_a_foreign_entity() {
    let r = Rig::new("");
    let res = r.call("register_entity", json!({ "entity_id": "lock.front_door", "unique_id": "x", "domain": "lock", "name": "Door" })).await.unwrap();
    let got = res["entity_id"].as_str().unwrap();
    assert_ne!(got, "lock.front_door", "hub picks a free id instead of hijacking");
    assert!(r.hub.states.is_state("lock.front_door", "locked"));
    assert!(r.hub.services.owner_name("lock.front_door").is_none());
}

#[tokio::test]
async fn call_service_needs_a_declaration() {
    let r = Rig::new("");
    let e = r.err("call_service", json!({ "domain": "test", "service": "open" })).await;
    assert!(e.contains("call_services") && e.contains("test.open"), "{e}");
    let e = r.err("call_service", json!({ "service": "lock.unlock", "entity_id": "lock.front_door" })).await;
    assert!(e.contains("call_services"), "{e}");

    let r = Rig::new("call_services = [\"test.*\", \"test.fetch\"]\n");
    r.call("call_service", json!({ "domain": "test", "service": "open" })).await.unwrap();
    r.call("call_service", json!({ "domain": "test", "service": "fetch" })).await.unwrap();
    let e = r.err("call_service", json!({ "domain": "test", "service": "wipe" })).await;
    assert!(e.contains("admin") && e.contains("test.wipe"), "a wildcard does not cover admin services: {e}");
}

#[tokio::test]
async fn plugin_may_call_its_own_services() {
    let r = Rig::new("");
    r.call("register_service", json!({ "domain": "scoped", "service": "refresh" })).await.unwrap();
    let e = r.err("call_service", json!({ "domain": "scoped", "service": "refresh" })).await;
    assert!(!e.contains("call_services"), "own service is not scope-checked: {e}");
    r.call("register_service", json!({ "domain": "scoped", "service": "refresh" })).await.unwrap();
    let e = r.err("register_service", json!({ "domain": "test", "service": "wipe" })).await;
    assert!(e.contains("already registered"), "a hub service is never replaced: {e}");
    assert_eq!(r.hub.services.access("test", "wipe"), Access::Admin);
}

/// #6: a plugin's declared level never drops below the hub's level for a reserved name.
#[tokio::test]
async fn plugin_access_keeps_the_floor_of_reserved_names() {
    let r = Rig::new("");
    r.call("register_service", json!({ "domain": "scoped", "service": "reload", "access": "control" })).await.unwrap();
    assert_eq!(r.hub.services.access("scoped", "reload"), Access::Configure);
    r.call("register_service", json!({ "domain": "shell_command", "service": "run", "access": "control" })).await.unwrap();
    assert_eq!(r.hub.services.access("shell_command", "run"), Access::Sensitive);
    r.call("register_service", json!({ "domain": "scoped", "service": "refresh", "access": "control" })).await.unwrap();
    assert_eq!(r.hub.services.access("scoped", "refresh"), Access::Control);
}

#[tokio::test]
async fn fire_event_needs_a_declaration_and_never_core_types() {
    let r = Rig::new("fire_events = [\"scoped_pressed\"]\n");
    r.call("fire_event", json!({ "event_type": "scoped_pressed", "data": {} })).await.unwrap();
    let e = r.err("fire_event", json!({ "event_type": "other_event" })).await;
    assert!(e.contains("fire_events"), "{e}");
    let e = r.err("fire_event", json!({ "event_type": "state_changed" })).await;
    assert!(e.contains("fire_events"), "{e}");
    for core in ["state_changed", "call_service", "mobile_notification_action", "*"] {
        let m: Manifest = toml::from_str(&format!("{BASE}fire_events = [\"{core}\"]\n")).unwrap();
        assert!(m.validate().is_err(), "{core} must be refused in plugin.toml");
    }
}

#[tokio::test]
async fn reads_and_subscriptions_are_scoped() {
    let r = Rig::new("");
    let e = r.err("get_state", json!({ "entity_id": "lock.front_door" })).await;
    assert!(e.contains("read_states"), "{e}");
    assert_eq!(r.call("get_states", json!({})).await.unwrap(), json!([]));
    let e = r.err("subscribe_events", json!({ "event_type": "state_changed" })).await;
    assert!(e.contains("subscribe_events"), "{e}");
    let e = r.err("subscribe_events", json!({})).await;
    assert!(e.contains("subscribe_events"), "{e}");

    // Own entities are always readable.
    let own =
        r.call("register_entity", json!({ "domain": "sensor", "unique_id": "t", "name": "Mine" })).await.unwrap()["entity_id"].as_str().unwrap().to_owned();
    assert!(r.call("get_state", json!({ "entity_id": own })).await.unwrap().is_object());

    let mut r2 = Rig::new("read_states = [\"sensor\"]\nsubscribe_events = [\"state_changed\"]\n");
    assert!(r2.call("get_state", json!({ "entity_id": "sensor.outside" })).await.unwrap().is_object());
    assert!(r2.call("get_state", json!({ "entity_id": "lock.front_door" })).await.is_err());
    let all = r2.call("get_states", json!({})).await.unwrap();
    assert!(all.as_array().unwrap().iter().all(|s| s["entity_id"].as_str().unwrap().starts_with("sensor.")), "{all}");
    r2.call("subscribe_events", json!({ "event_type": "state_changed" })).await.unwrap();
    tokio::task::yield_now().await;
    r2.hub.set_state("lock.front_door", "unlocked", Map::new(), Context::new());
    r2.hub.set_state("sensor.outside", "4", Map::new(), Context::new());
    let line = tokio::time::timeout(Duration::from_secs(2), r2.rx.recv()).await.unwrap().unwrap();
    assert!(line.contains("sensor.outside") && !line.contains("lock.front_door"), "lock change filtered out: {line}");
}

#[test]
fn manifest_declarations_are_validated() {
    for bad in
        ["call_services = [\"*\"]", "call_services = [\"*.*\"]", "call_services = [\"light\"]", "read_states = [\"Lock\"]", "subscribe_events = [\"Bad Type\"]"]
    {
        let m: Manifest = toml::from_str(&format!("{BASE}{bad}\n")).unwrap();
        assert!(m.validate().is_err(), "{bad}");
    }
    let m: Manifest = toml::from_str(&format!(
        "{BASE}call_services = [\"light.turn_on\", \"switch.*\"]\nread_states = [\"*\"]\nsubscribe_events = [\"*\"]\nfire_events = [\"scoped_event\"]\n"
    ))
    .unwrap();
    m.validate().unwrap();
}

/// Every hub event constant (`pub const EVENT_…: &str = "…"`) must be reserved,
/// so a new hub event can't be spoofed by plugins.
#[test]
fn reserved_events_cover_hub_event_constants() {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                for line in std::fs::read_to_string(&p).unwrap().lines() {
                    let l = line.trim();
                    if let Some(rest) = l.strip_prefix("pub const EVENT_").or_else(|| l.strip_prefix("const EVENT_")) {
                        if let Some(v) = rest.split_once(": &str = \"").and_then(|(_, v)| v.split_once('"')).map(|x| x.0) {
                            if valid_event(v) {
                                out.push(v.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    fn valid_event(v: &str) -> bool {
        !v.is_empty() && v.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }
    let mut found = vec![];
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    assert!(found.len() > 10, "{found:?}");
    let missing: Vec<_> = found.iter().filter(|e| !manifest::RESERVED_EVENTS.contains(&e.as_str())).collect();
    assert!(missing.is_empty(), "add to RESERVED_EVENTS in plugins/manifest.rs: {missing:?}");
    let fake = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/testing/fake_hub.py")).unwrap();
    let unsynced: Vec<_> = manifest::RESERVED_EVENTS.iter().filter(|e| !fake.contains(&format!("\"{e}\""))).collect();
    assert!(unsynced.is_empty(), "add to RESERVED_EVENTS in sdk/testing/fake_hub.py: {unsynced:?}");
}
