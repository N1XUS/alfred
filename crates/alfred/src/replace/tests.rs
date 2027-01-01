use super::matching::{pair_up, Matches, Reason};
use super::*;
use crate::ai::tools::{CallOpts, Grant, Level, Outcome, Source};
use crate::core::registry::Registry;
use crate::core::storage::{HistoryPoint, Storage};
use crate::core::{EntityOwner, ServiceCall};
use crate::integrations::{Integration, Meta, SetupCtx};
use async_trait::async_trait;
use chrono::{Duration as Span, Utc};
use parking_lot::Mutex;

fn toolbox() -> (Arc<Toolbox>, tempfile::TempDir) {
    let (hub, d) = crate::testkit::hub();
    let engine = Engine::new(hub.clone());
    let t = Toolbox::new(hub, engine);
    register(&t);
    (t, d)
}

fn device(hub: &Hub, id: &str, name: &str) -> Device {
    hub.registry.upsert_device(Device { id: id.into(), name: name.into(), platform: "test".into(), ..Default::default() })
}

/// An entity `<domain>.<object>` with unique id `<device>_<key>`.
fn add(hub: &Hub, dev: &str, id: &str, key: &str, state: &str, attrs: Value) {
    hub.registry.get_or_create_entity("test", Some(&format!("{dev}_{key}")), id, Some(dev.into()), None);
    hub.set_state(id, state, attrs.as_object().cloned().unwrap(), Context::new());
}

fn motion(name: &str) -> Value {
    json!({ "device_class": "motion", "friendly_name": name })
}
fn temp(name: &str) -> Value {
    json!({ "device_class": "temperature", "unit_of_measurement": "°C", "state_class": "measurement", "friendly_name": name })
}

/// Old: motion + temperature + an illuminance only it has. New: motion + temperature + battery.
fn two_sensors(hub: &Hub) {
    let hall = hub.registry.create_area("Hall", None, None).id;
    device(hub, "0xold", "Hall sensor");
    hub.registry.update_device("0xold", |d| d.area_id = Some(hall));
    device(hub, "0xnew", "SNZB-03");
    add(hub, "0xold", "binary_sensor.hall_motion", "motion", "off", motion("Hall sensor motion"));
    add(hub, "0xold", "sensor.hall_temperature", "temperature", "20.5", temp("Hall sensor temperature"));
    add(hub, "0xold", "sensor.hall_lux", "lux", "40", json!({ "device_class": "illuminance", "unit_of_measurement": "lx" }));
    add(hub, "0xnew", "binary_sensor.snzb_motion", "motion", "on", motion("SNZB-03 motion"));
    add(hub, "0xnew", "sensor.snzb_temperature", "temperature", "21", temp("SNZB-03 temperature"));
    add(hub, "0xnew", "sensor.snzb_battery", "battery", "100", json!({ "device_class": "battery", "unit_of_measurement": "%" }));
}

fn matched(hub: &Hub, old: &str, new: &str) -> Matches {
    let ents = |d: &str| hub.registry.entities().into_iter().filter(|e| e.device_id.as_deref() == Some(d)).collect::<Vec<_>>();
    pair_up(hub, &hub.registry.device(old).unwrap(), &ents(old), &hub.registry.device(new).unwrap(), &ents(new))
}

fn ids(m: &Matches) -> Vec<(&str, &str)> {
    m.pairs.iter().map(|(a, b)| (a.entity_id.as_str(), b.entity_id.as_str())).collect()
}

fn key(e: anyhow::Error) -> &'static str {
    i18n::msg_of(&e).unwrap_or_else(|| panic!("no message key: {e:#}")).key
}

async fn run(t: &Toolbox, old: &str, new: &str) -> Value {
    replace(t, old, new, false, Some("u".into())).await.unwrap()
}

async fn undo_last(t: &Toolbox, id: &Value) -> Result<Value> {
    let im = t.ext().ok().map(|e| e.integrations.clone());
    t.undo.undo(&t.hub, &t.engine, im.as_ref(), id.as_str()).await
}

// ------------------------------------------------------------------ matching

#[test]
fn same_kind_pairs_and_the_rest_is_listed() {
    let (hub, _d) = crate::testkit::hub();
    two_sensors(&hub);
    let m = matched(&hub, "0xold", "0xnew");
    assert_eq!(ids(&m), [("binary_sensor.hall_motion", "binary_sensor.snzb_motion"), ("sensor.hall_temperature", "sensor.snzb_temperature")]);
    assert_eq!(m.old.iter().map(|u| (u.entity_id.as_str(), u.reason)).collect::<Vec<_>>(), [("sensor.hall_lux", Reason::NoMatch)]);
    assert_eq!(m.new.iter().map(|u| (u.entity_id.as_str(), u.reason)).collect::<Vec<_>>(), [("sensor.snzb_battery", Reason::NoMatch)]);
}

#[test]
fn several_of_a_kind_go_by_similarity() {
    let (hub, _d) = crate::testkit::hub();
    device(&hub, "a1", "Old wall");
    device(&hub, "b2", "New wall");
    // Registration order crossed on purpose.
    add(&hub, "a1", "switch.old_left", "switch_left", "on", json!({ "friendly_name": "Old wall left" }));
    add(&hub, "a1", "switch.old_right", "switch_right", "on", json!({ "friendly_name": "Old wall right" }));
    add(&hub, "b2", "switch.new_a", "switch_right", "on", json!({ "friendly_name": "New wall right" }));
    add(&hub, "b2", "switch.new_b", "switch_left", "on", json!({ "friendly_name": "New wall left" }));
    // Same kind of domain, another category: never a candidate for the relays.
    add(&hub, "b2", "switch.new_lock", "child_lock", "off", json!({ "friendly_name": "New wall child lock", "entity_category": "config" }));
    let m = matched(&hub, "a1", "b2");
    assert_eq!(ids(&m), [("switch.old_left", "switch.new_b"), ("switch.old_right", "switch.new_a")]);
    assert_eq!(m.new[0].entity_id, "switch.new_lock");
}

#[test]
fn unclear_and_unidentified_entities_are_reported_not_guessed() {
    let (hub, _d) = crate::testkit::hub();
    device(&hub, "a1", "Old");
    device(&hub, "b2", "New");
    add(&hub, "a1", "switch.old_left", "left", "on", json!({ "friendly_name": "Old left" }));
    add(&hub, "a1", "switch.old_right", "right", "on", json!({ "friendly_name": "Old right" }));
    add(&hub, "b2", "switch.new_1", "1", "on", json!({ "friendly_name": "New 1" }));
    add(&hub, "b2", "switch.new_2", "2", "on", json!({ "friendly_name": "New 2" }));
    // Different units are different kinds.
    add(&hub, "a1", "sensor.old_t", "t", "20", temp("Old t"));
    add(&hub, "b2", "sensor.new_t", "t", "68", json!({ "device_class": "temperature", "unit_of_measurement": "°F" }));
    hub.registry.get_or_create_entity("api", None, "light.old", Some("a1".into()), None);
    hub.set_state("light.old", "on", Default::default(), Context::new());
    let m = matched(&hub, "a1", "b2");
    assert!(m.pairs.is_empty(), "{:?}", ids(&m));
    let of = |id: &str| m.old.iter().chain(&m.new).find(|u| u.entity_id == id).unwrap();
    assert_eq!(of("switch.old_left").reason, Reason::Ambiguous);
    assert_eq!(of("switch.old_left").candidates, ["switch.new_1", "switch.new_2"]);
    assert_eq!(of("switch.new_2").candidates, ["switch.old_left", "switch.old_right"]);
    assert_eq!(of("sensor.old_t").reason, Reason::NoMatch);
    assert_eq!(of("light.old").reason, Reason::NoUniqueId);
}

#[test]
fn a_disabled_entity_pairs_only_by_the_same_unique_id_part() {
    let (hub, _d) = crate::testkit::hub();
    two_sensors(&hub);
    for (d, id) in [("0xold", "sensor.hall_lqi"), ("0xnew", "sensor.snzb_lqi")] {
        hub.registry.get_or_create_entity("test", Some(&format!("{d}_linkquality")), id, Some(d.into()), None);
    }
    hub.registry.get_or_create_entity("test", Some("0xnew_other"), "sensor.snzb_other", Some("0xnew".into()), None);
    let m = matched(&hub, "0xold", "0xnew");
    assert!(ids(&m).contains(&("sensor.hall_lqi", "sensor.snzb_lqi")), "{:?}", ids(&m));
    assert!(m.new.iter().any(|u| u.entity_id == "sensor.snzb_other"));
}

// ------------------------------------------------------------------ swap + undo

#[tokio::test]
async fn swap_moves_the_hardware_and_undo_restores_everything() {
    let (t, _d) = toolbox();
    let hub = &t.hub;
    two_sensors(hub);
    hub.registry.update_entity("binary_sensor.hall_motion", |e| {
        e.aliases = vec!["hallway".into()];
        e.options.insert("labels".into(), json!({ "ids": ["security"] }));
    });
    hub.registry.update_entity("sensor.hall_temperature", |e| e.name = Some("Hall °C".into()));
    let before = (hub.registry.entities(), hub.registry.devices());

    let dry = replace(&t, "0xold", "0xnew", true, None).await.unwrap();
    assert_eq!(dry["pairs"].as_array().unwrap().len(), 2);
    assert_eq!(dry["not_matched"]["old"][0]["entity_id"], "sensor.hall_lux");
    assert_eq!((hub.registry.entities(), hub.registry.devices()), before, "a dry run changes nothing");
    assert!(t.undo.list().is_empty() && dry.get("undo_id").is_none());

    let v = run(&t, "0xold", "0xnew").await;
    let e = hub.registry.entity("binary_sensor.hall_motion").unwrap();
    assert_eq!((e.unique_id.as_deref(), e.device_id.as_deref()), (Some("0xnew_motion"), Some("0xnew")));
    assert_eq!((e.aliases, e.options["labels"]["ids"][0].clone()), (vec!["hallway".to_owned()], json!("security")));
    assert_eq!(e.name.as_deref(), Some("Hall sensor motion"), "the displayed name stays");
    assert_eq!(hub.registry.entity("sensor.hall_temperature").unwrap().name.as_deref(), Some("Hall °C"));
    assert_eq!(hub.registry.entity("binary_sensor.snzb_motion").unwrap().device_id.as_deref(), Some("0xold"));
    assert_eq!(hub.registry.entity("sensor.hall_lux").unwrap().device_id.as_deref(), Some("0xold"), "unmatched: stays");
    let (old, new) = (hub.registry.device("0xold").unwrap(), hub.registry.device("0xnew").unwrap());
    assert_eq!((new.name.as_str(), new.area_id.as_deref()), ("Hall sensor", Some("hall")));
    assert_eq!((old.name.as_str(), old.area_id.as_deref()), ("SNZB-03", None));
    // Neither id keeps a stale reading.
    for id in ["binary_sensor.hall_motion", "binary_sensor.snzb_motion"] {
        assert_eq!(hub.states.get(id).unwrap().state, STATE_UNAVAILABLE);
    }
    assert!(hub.storage.get::<Value>(K_PENDING).unwrap().is_none());
    // On disk too.
    let disk = Registry::load(hub.storage.clone()).unwrap();
    assert_eq!((disk.entities(), disk.devices()), (hub.registry.entities(), hub.registry.devices()));
    // The integration registers the device again: the name and room given here stay.
    device(hub, "0xnew", "SNZB-03");
    assert_eq!(hub.registry.device("0xnew").unwrap(), new);

    let u = undo_last(&t, &v["undo_id"]).await.unwrap();
    assert_eq!(u["summary"], "Replaced \"Hall sensor\" with \"SNZB-03\"");
    assert_eq!((hub.registry.entities(), hub.registry.devices()), before);
    assert_eq!(hub.states.get("binary_sensor.snzb_motion").unwrap().name(), "SNZB-03 motion");
    assert!(t.undo.list().is_empty());
    assert!(undo_last(&t, &v["undo_id"]).await.is_err(), "only once");
}

#[tokio::test]
async fn undo_keeps_later_edits_and_refuses_when_the_hardware_is_gone() {
    let (t, _d) = toolbox();
    let hub = &t.hub;
    two_sensors(hub);
    let v = run(&t, "0xold", "0xnew").await;
    hub.registry.update_entity("binary_sensor.hall_motion", |e| e.name = Some("Corridor".into()));
    hub.registry.update_device("0xnew", |d| d.rename("Corridor sensor"));
    undo_last(&t, &v["undo_id"]).await.unwrap();
    assert_eq!(hub.registry.entity("binary_sensor.hall_motion").unwrap().name.as_deref(), Some("Corridor"));
    assert_eq!(hub.registry.device("0xnew").unwrap().name, "Corridor sensor");
    assert_eq!(hub.registry.device("0xold").unwrap().name, "Hall sensor");

    let v = run(&t, "0xold", "0xnew").await;
    hub.registry.remove_entity("binary_sensor.snzb_motion");
    let now = hub.registry.entities();
    assert_eq!(key(undo_last(&t, &v["undo_id"]).await.unwrap_err()), "replace.error.changed");
    assert_eq!(hub.registry.entities(), now, "all or nothing");
    assert_eq!(t.undo.list().len(), 1, "the change is not lost");
}

#[tokio::test]
async fn older_entity_undo_does_not_bring_old_hardware_back() {
    let (t, _d) = toolbox();
    two_sensors(&t.hub);
    let before = t.hub.registry.entity("binary_sensor.hall_motion");
    let id = t.undo.push(None, "update_entity", "x".into(), Snapshot::Entity { id: "binary_sensor.hall_motion".into(), before });
    t.hub.registry.update_entity("binary_sensor.hall_motion", |e| e.icon = Some("run".into()));
    run(&t, "0xold", "0xnew").await;
    undo_last(&t, &json!(id)).await.unwrap();
    let e = t.hub.registry.entity("binary_sensor.hall_motion").unwrap();
    assert_eq!((e.icon, e.unique_id.as_deref()), (None, Some("0xnew_motion")));
}

#[tokio::test]
async fn interrupted_replacement_is_finished_at_the_next_start() {
    let (t, _d) = toolbox();
    let hub = &t.hub;
    two_sensors(hub);
    t.engine
        .save(
            serde_json::from_value(
                json!({ "id": "a", "triggers": [{ "platform": "device", "domain": "mqtt", "device_id": "0xold", "type": "action", "subtype": "single" }] }),
            )
            .unwrap(),
        )
        .unwrap();
    let plan = plan(hub, &t.engine, "0xold", "0xnew").unwrap();
    let change = Change::new(None, "device.replace", "s".into(), Snapshot::Replace(Box::new(plan.record.clone())));
    let journal = json!(Pending { undo: false, record: plan.record.clone(), change });
    // Power cut right after the registry write.
    hub.registry.edit_atomic(&[(K_PENDING, journal.clone())], |e, d| plan.record.edit(false, e, d)).unwrap();
    for _ in 0..2 {
        finish_pending(&t);
        assert_eq!(t.engine.get("a").unwrap().triggers[0]["device_id"], "0xnew");
        assert_eq!(t.undo.list().len(), 1, "repeating changes nothing");
        assert!(hub.storage.get::<Value>(K_PENDING).unwrap().is_none());
        hub.storage.set(K_PENDING, &journal).unwrap();
    }
    undo_last(&t, &json!(null)).await.unwrap();
    assert_eq!(hub.registry.entity("binary_sensor.hall_motion").unwrap().device_id.as_deref(), Some("0xold"));
    assert_eq!(t.engine.get("a").unwrap().triggers[0]["device_id"], "0xold");
}

#[test]
fn a_failed_registry_edit_changes_nothing() {
    let (s, _d) = Storage::temp();
    let r = Registry::load(s.clone()).unwrap();
    r.get_or_create_entity("test", Some("u"), "light.a", None, None);
    let res = r.edit_atomic(&[("x/journal", json!(1))], |e, _| {
        e.clear();
        bail!("no")
    });
    assert!(res.is_err());
    assert!(r.entity("light.a").is_some() && s.get::<Value>("x/journal").unwrap().is_none());
}

// ------------------------------------------------------------------ references

#[tokio::test]
async fn device_references_follow_and_come_back() {
    let (t, _d) = toolbox();
    let (hub, engine) = (&t.hub, &t.engine);
    two_sensors(hub);
    let cond =
        |domain: &str, e: &str, kind: &str| json!({ "condition": "device", "device_id": "0xold", "domain": domain, "entity_id": e, "type": kind, "above": 5 });
    engine
        .save(
            serde_json::from_value(json!({
                "id": "button", "alias": "0xold",
                "triggers": [{ "platform": "device", "domain": "mqtt", "device_id": "0xold", "type": "action", "subtype": "single" }],
                "conditions": [cond("binary_sensor", "binary_sensor.hall_motion", "is_motion"), cond("sensor", "sensor.hall_lux", "is_illuminance")],
                "actions": [
                    { "service": "light.turn_on", "target": { "device_id": ["0xold", "0xnew"] } },
                    { "service": "notify.notify", "data": { "message": "{{ device_attr('0xold', 'name') }} 0xoldest" } },
                ],
            }))
            .unwrap(),
        )
        .unwrap();
    engine
        .save(serde_json::from_value(json!({ "id": "other", "triggers": [{ "platform": "state", "entity_id": "binary_sensor.hall_motion" }] })).unwrap())
        .unwrap();
    engine
        .save(serde_json::from_value(json!({ "id": "on_new", "triggers": [{ "platform": "state", "entity_id": "binary_sensor.snzb_motion" }] })).unwrap())
        .unwrap();
    engine
        .save_script(
            serde_json::from_value(json!({ "id": "s", "alias": "S", "sequence": [{ "service": "light.turn_on", "target": { "device_id": "0xold" } }] }))
                .unwrap(),
        )
        .unwrap();
    let dash = json!({ "id": "home", "title": "Home", "views": [{ "cards": [{ "type": "logbook", "target": { "device_id": "0xold" } }] }] });
    hub.storage.set("dashboards/home", &dash).unwrap();
    let before = (engine.get("button").unwrap(), engine.scripts());

    let v = run(&t, "0xold", "0xnew").await;
    assert_eq!(
        v["references"],
        json!({ "automations": [{ "id": "button", "name": "0xold" }], "scripts": [{ "id": "s", "name": "S" }], "dashboards": [{ "id": "home", "name": "Home" }] })
    );
    assert_eq!(v["new_in_use"], json!([{ "kind": "automation", "id": "on_new", "name": "on new" }]));
    assert_eq!(v["failed"], json!([]));
    let a = engine.get("button").unwrap();
    assert_eq!(a.alias, "0xold", "texts are left alone");
    assert_eq!(a.triggers[0]["device_id"], "0xnew");
    assert_eq!(a.actions[0]["target"]["device_id"], json!(["0xnew", "0xnew"]));
    assert_eq!(a.actions[1]["data"]["message"], "{{ device_attr('0xnew', 'name') }} 0xoldest");
    assert_eq!(a.conditions[0]["device_id"], "0xnew");
    assert_eq!(a.conditions[1]["device_id"], "0xold", "its entity stayed on the old device");
    assert_eq!(engine.scripts()[0].sequence[0]["target"]["device_id"], "0xnew");
    let d: Value = hub.storage.get("dashboards/home").unwrap().unwrap();
    assert_eq!(d["views"][0]["cards"][0]["target"]["device_id"], "0xnew");

    // Edited meanwhile: only the device goes back; untouched ones return exactly.
    let mut d = d;
    d["views"][0]["title"] = json!("Mine");
    hub.storage.set("dashboards/home", &d).unwrap();
    undo_last(&t, &v["undo_id"]).await.unwrap();
    assert_eq!((engine.get("button").unwrap(), engine.scripts()), before);
    let d: Value = hub.storage.get("dashboards/home").unwrap().unwrap();
    assert_eq!((d["views"][0]["title"].clone(), d["views"][0]["cards"][0]["target"]["device_id"].clone()), (json!("Mine"), json!("0xold")));
}

// ------------------------------------------------------------------ refusals + access

#[tokio::test]
async fn refusals() {
    let (t, _d) = toolbox();
    let hub = &t.hub;
    two_sensors(hub);
    device(hub, "empty", "Empty");
    for (id, via) in [("bridge", None), ("mid", Some("bridge")), ("leaf", Some("mid"))] {
        hub.registry.upsert_device(Device { id: id.into(), name: id.into(), via_device: via.map(str::to_owned), ..Default::default() });
    }
    hub.registry.upsert_device(Device { id: "phone".into(), name: "Phone".into(), platform: "mobile_app".into(), ..Default::default() });
    let before = (hub.registry.entities(), hub.registry.devices());
    for (old, new, want) in [
        ("0xold", "0xold", "replace.error.same"),
        ("0xold", "nope", "replace.error.unknown"),
        ("nope", "0xnew", "replace.error.unknown"),
        ("0xold", "empty", "replace.error.no_match"),
        ("leaf", "bridge", "replace.error.parent"),
        ("bridge", "leaf", "replace.error.parent"),
        ("0xold", "phone", "replace.error.phone"),
        ("phone", "0xnew", "replace.error.phone"),
    ] {
        for dry in [true, false] {
            assert_eq!(key(replace(&t, old, new, dry, None).await.unwrap_err()), want, "{old} -> {new}");
        }
    }
    assert_eq!((hub.registry.entities(), hub.registry.devices()), before);
}

#[tokio::test]
async fn the_service_is_for_admins_and_reaches_agents() {
    let (t, _d) = toolbox();
    two_sensors(&t.hub);
    assert_eq!(t.hub.services.access("device", "replace"), Access::Admin);
    let grant = |level| Grant {
        user_id: Some("u".into()),
        user_name: None,
        level,
        allow_sensitive: false,
        entities: vec![],
        areas: vec![],
        source: Source::Ui,
        principal: "p".into(),
        call_ctx: None,
        request: None,
        who: None,
        step_up_ok: false,
    };
    let args = |dry: Value| json!({ "domain": "device", "service": "replace", "data": { "old_device_id": "0xold", "new_device_id": "0xnew", "dry_run": dry } });
    let out = t.call(&grant(Level::Control), "call_service", args(json!(false)), CallOpts::default()).await;
    assert!(matches!(out, Outcome::Failed(..)), "{out:?}");
    let out = t.call(&grant(Level::Admin), "call_service", args(json!("yes")), CallOpts::default()).await;
    assert!(matches!(out, Outcome::Failed(..)), "never a real run by mistake: {out:?}");
    assert_eq!(t.hub.registry.entity("binary_sensor.hall_motion").unwrap().device_id.as_deref(), Some("0xold"));
    let out = t.call(&grant(Level::Admin), "call_service", args(json!(false)), CallOpts::default()).await;
    assert!(matches!(out, Outcome::Done(_)), "{out:?}");
    assert_eq!(t.hub.registry.entity("binary_sensor.hall_motion").unwrap().device_id.as_deref(), Some("0xnew"));
    assert_eq!(t.undo.list()[0].user_id.as_deref(), Some("u"));
}

// ------------------------------------------------------------------ integrations

const META: Meta = Meta::new("fake", "Fake", "");

/// One device per entry. Like real ones it remembers the entity id it was given and keeps
/// writing to it; `late` registers from a task, so the entry does not know its entity.
struct Fake {
    set_ups: Arc<Mutex<Vec<String>>>,
}

struct FakeOwner(String);

#[async_trait]
impl EntityOwner for FakeOwner {
    fn owner_name(&self) -> String {
        self.0.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, _call: ServiceCall) -> Result<Value> {
        Ok(Value::Null)
    }
}

#[async_trait]
impl Integration for Fake {
    fn meta(&self) -> &Meta {
        &META
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let (hub, entry) = (ctx.hub.clone(), ctx.entry.entry_id.clone());
        self.set_ups.lock().push(entry.clone());
        let value = ctx.opt_str("value").unwrap_or_default();
        let dev = Device { id: format!("dev_{entry}"), name: format!("Plug {entry}"), ..Default::default() };
        let attrs = json!({ "device_class": "energy", "unit_of_measurement": "kWh", "state_class": "total_increasing", "friendly_name": format!("Plug {entry} energy") });
        let attrs = attrs.as_object().cloned().unwrap();
        let owner = Arc::new(FakeOwner(entry.clone()));
        if ctx.opt_bool("late") == Some(true) {
            ctx.spawn(async move {
                let dev = hub.registry.upsert_device(Device { platform: "fake".into(), ..dev }).id;
                let id = hub.register_entity("fake", Some(&format!("{entry}-energy")), "sensor", &format!("Plug {entry} energy"), Some(dev), None, Some(owner));
                loop {
                    hub.set_state(&id, &value, attrs.clone(), Context::new());
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
        } else {
            let id = ctx.add_entity("energy", "sensor", &format!("Plug {entry} energy"), Some(dev), None, Some(owner));
            ctx.spawn(async move {
                loop {
                    hub.set_state(&id, &value, attrs.clone(), Context::new());
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
        }
        Ok(())
    }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out: {what}");
}

async fn plugs(late: bool) {
    let (t, _d) = toolbox();
    let hub = t.hub.clone();
    let set_ups = Arc::new(Mutex::new(vec![]));
    let im = IntegrationManager::with_integrations(hub.clone(), vec![Arc::new(Fake { set_ups: set_ups.clone() })]);
    for (id, v) in [("a", 100), ("b", 500), ("c", 7)] {
        im.create_entry_with_id(id, "fake", id, json!({ "value": v.to_string(), "late": late }).as_object().cloned().unwrap()).await.unwrap();
    }
    let plugins = crate::plugins::PluginManager::new(hub.clone());
    im.attach_plugins(&plugins);
    t.attach(crate::ai::tools::Ext {
        integrations: im.clone(),
        discovery: crate::discovery::Discovery::new(hub.clone(), im.clone(), plugins.clone(), Default::default()),
        auth: Arc::new(crate::auth::Auth::new(hub.storage.clone())),
        plugins,
        remote: crate::remote::Remote::new(hub.clone(), 0),
        allow_private_blueprints: false,
    });
    let is = |id: &'static str, v: &'static str| {
        let hub = hub.clone();
        move || hub.states.get(id).is_some_and(|s| s.state == v)
    };
    let (a, b) = ("sensor.plug_a_energy", "sensor.plug_b_energy");
    until("plugs report", || is(a, "100")() && is(b, "500")() && is("sensor.plug_c_energy", "7")()).await;
    let hour = crate::core::statistics::floor_hour(Utc::now());
    hub.storage
        .history_append(&[(a.into(), HistoryPoint { state: "90".into(), attributes: Default::default(), last_changed: hour - Span::hours(3) })])
        .unwrap();
    set_ups.lock().clear();

    let v = run(&t, "dev_a", "dev_b").await;
    until("the new plug reports under the old id", is(a, "500")).await;
    until("the old plug under the other", is(b, "100")).await;
    assert_eq!(hub.states.get(a).unwrap().name(), "Plug a energy");
    assert_eq!(hub.services.owner_name(a).as_deref(), Some("b"), "commands go to the new hardware");
    let mut again = set_ups.lock().clone();
    again.sort();
    // Only the two entries when it is known whose entities they are.
    assert_eq!(again, if late { vec!["a", "b", "c"] } else { vec!["a", "b"] });
    assert_eq!(hub.registry.entities().iter().filter(|e| e.platform == "fake").count(), 3, "no new entities");
    // History is whole: the old plug's points and the marker under the same id.
    let h = hub.storage.history(a, hour - Span::hours(4), Utc::now(), 100).unwrap();
    assert!(h.iter().any(|p| p.state == "90") && h.iter().any(|p| p.attributes.contains_key("meter_replaced")), "{h:?}");

    // Removing the old plug now takes its own entity along, not the one in use.
    undo_last(&t, &v["undo_id"]).await.unwrap();
    until("back", || is(a, "100")() && is(b, "500")()).await;
    assert_eq!(hub.registry.device("dev_a").unwrap().name, "Plug a");
    if !late {
        run(&t, "dev_a", "dev_b").await;
        until("again", is(a, "500")).await;
        im.delete_entry("a").await.unwrap();
        assert!(hub.registry.entity(b).is_none() && hub.registry.entity(a).is_some());
    }
    im.shutdown();
}

#[tokio::test]
async fn set_up_again_lands_on_the_old_ids() {
    plugs(false).await;
}

#[tokio::test]
async fn integrations_that_register_at_run_time_too() {
    plugs(true).await;
}
