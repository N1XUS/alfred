use super::*;
use crate::core::registry::Device;
use crate::core::Context;
use serde_json::json;

/// Hall (ground floor): lock.front, light.hall, cover.garage (garage door, via its
/// device), sensor.hall_temp. Kid's room (first floor): light.kid, climate.kid.
/// Office: light.office, camera.office. No area: switch.pump, valve.water_main.
fn home() -> (Arc<Hub>, tempfile::TempDir, String, String, String) {
    let (hub, d) = crate::testkit::hub();
    let reg = &hub.registry;
    let hall = reg.create_area("Hall", None, Some("ground".into())).id;
    let kid = reg.create_area("Kid's room", None, Some("first".into())).id;
    let office = reg.create_area("Office", None, Some("ground".into())).id;
    reg.upsert_device(Device { id: "garage_dev".into(), name: "Garage".into(), area_id: Some(hall.clone()), ..Default::default() });
    for (eid, dev, area) in [
        ("lock.front", None, Some(&hall)),
        ("light.hall", None, Some(&hall)),
        ("cover.garage", Some("garage_dev"), None),
        ("sensor.hall_temp", None, Some(&hall)),
        ("light.kid", None, Some(&kid)),
        ("climate.kid", None, Some(&kid)),
        ("light.office", None, Some(&office)),
        ("camera.office", None, Some(&office)),
        ("switch.pump", None, None),
        ("valve.water_main", None, None),
    ] {
        let mut attrs = crate::core::Attributes::new();
        if eid == "cover.garage" {
            attrs.insert("device_class".into(), json!("garage"));
        }
        hub.states.set(eid, "off", attrs, false, Context::new());
        reg.get_or_create_entity("test", None, eid, dev.map(str::to_owned), area.cloned());
    }
    (hub, d, hall, kid, office)
}

fn principal(hub: &Hub, role: Role, scope: Scope) -> Principal {
    Principal::new(Some("u".into()), "U".into(), role, Arc::new(Permissions::compile(role, &scope, Some(hub))))
}

fn member(hub: &Hub, sensitive: &[&str]) -> Principal {
    principal(hub, Role::Member, Scope { all: true, sensitive: sensitive.iter().map(|s| s.to_string()).collect(), ..Default::default() })
}

fn call(p: &Principal, hub: &Hub, svc: &str, target: Target) -> Result<(), Deny> {
    let (d, s) = svc.split_once('.').unwrap();
    p.check_call(hub, d, s, &target, &Map::new())
}

fn area(a: &str) -> Target {
    Target { area_id: vec![a.into()], ..Default::default() }
}

#[test]
fn roles_are_ordered_and_parse() {
    assert!(Role::Owner > Role::Admin && Role::Admin > Role::Member && Role::Member > Role::Restricted && Role::Restricted > Role::Guest);
    assert!(Role::Owner.is_admin() && Role::Admin.is_admin() && !Role::Member.is_admin());
    for r in Role::ALL {
        assert_eq!(Role::parse(r.as_str()), Some(r));
        assert_eq!(serde_json::to_value(r).unwrap(), json!(r.as_str()));
    }
    assert_eq!(Role::parse("Admin "), Some(Role::Admin));
    assert_eq!(Role::parse("root"), None);
    assert!(Scope::for_role(Role::Member).all && !Scope::for_role(Role::Restricted).all && !Scope::for_role(Role::Guest).all);
}

#[test]
fn global_capabilities_per_role() {
    let (hub, _d, ..) = home();
    for role in Role::ALL {
        let p = principal(&hub, role, Scope::for_role(role));
        let admin = role.is_admin();
        assert_eq!(p.has(Cap::Configure), admin, "{role:?} configure");
        assert_eq!(p.has(Cap::Admin), admin, "{role:?} admin");
        assert_eq!(p.has(Cap::Approve), admin, "{role:?} approve");
        assert_eq!(p.has(Cap::Owner), role == Role::Owner, "{role:?} owner");
        assert_eq!(p.has(Cap::Sensitive), admin, "{role:?} sensitive (no grant)");
        assert!(p.has(Cap::View) && p.has(Cap::Control));
        // Entity capabilities on a plain light / a lock.
        let full = role >= Role::Member;
        assert_eq!(p.can(&hub, Cap::View, "light.hall"), full, "{role:?} view light");
        assert_eq!(p.can(&hub, Cap::Control, "light.hall"), full, "{role:?} control light");
        assert_eq!(p.can(&hub, Cap::Control, "lock.front"), admin, "{role:?} control lock");
        assert_eq!(p.can(&hub, Cap::View, "camera.office"), admin, "{role:?} view camera");
    }
    assert!(member(&hub, &["lock"]).has(Cap::Sensitive));
}

#[test]
fn member_scope_deny_wins_and_view_only() {
    let (hub, _d, hall, ..) = home();
    let p = principal(
        &hub,
        Role::Member,
        Scope {
            all: true,
            deny: vec!["light.kid".into(), "switch.*".into()],
            view_only: vec!["climate.kid".into()],
            sensitive: vec!["lock".into()],
            ..Default::default()
        },
    );
    assert!(p.can_view("light.hall") && p.can_control(&hub, "light.hall", "turn_on"));
    assert!(!p.can_view("light.kid"), "deny wins over all");
    assert!(!p.can_view("switch.pump"), "domain deny");
    assert!(p.can_view("climate.kid") && !p.can_control(&hub, "climate.kid", "set_temperature"), "view only");
    assert!(p.can_control(&hub, "lock.front", "unlock"), "granted sensitive domain");
    // Deny wins over the sensitive grant and explicit allows too.
    let q = principal(
        &hub,
        Role::Member,
        Scope { all: true, entities: vec!["lock.front".into()], deny: vec!["lock.front".into()], sensitive: vec!["lock".into()], ..Default::default() },
    );
    assert!(!q.can_view("lock.front") && !q.can_control(&hub, "lock.front", "lock"));
    let states = p.filter_states(hub.states.all());
    assert!(states.iter().all(|s| s.entity_id != "light.kid" && s.entity_id != "camera.office"));
    assert!(states.iter().any(|s| s.entity_id == "sensor.hall_temp"));
    assert!(p.all_scope());
    let _ = hall;
}

#[test]
fn restricted_scope_areas_floors_entities_never_sensitive() {
    let (hub, _d, hall, kid, _office) = home();
    let k = principal(
        &hub,
        Role::Restricted,
        Scope { areas: vec![kid.clone()], entities: vec!["light.hall".into()], sensitive: vec!["lock".into()], all: true, ..Default::default() },
    );
    assert!(!k.all_scope(), "restricted never holds all");
    assert!(k.can_view("light.kid") && k.can_control(&hub, "climate.kid", "set_temperature"));
    assert!(k.can_view("light.hall"), "explicit entity");
    assert!(!k.can_view("sensor.hall_temp"), "rest of the hall is outside");
    assert!(!k.can_view("switch.pump"), "no area: only with all / explicit");
    assert!(!k.can_control(&hub, "lock.front", "unlock"), "never sensitive");
    // Explicitly listed lock: visible, still not controllable.
    let k2 = principal(
        &hub,
        Role::Restricted,
        Scope { entities: vec!["lock.front".into(), "camera.*".into()], sensitive: vec!["lock".into()], ..Default::default() },
    );
    assert!(k2.can_view("lock.front") && !k2.can_control(&hub, "lock.front", "lock"));
    assert!(k2.can_view("camera.office"), "cameras only when listed");
    // Floors expand to their areas (hall + office on the ground floor; the garage cover via its device's area).
    let g = principal(&hub, Role::Guest, Scope { floors: vec!["ground".into()], ..Default::default() });
    assert!(g.can_view("light.hall") && g.can_view("light.office") && g.can_view("cover.garage"));
    assert!(!g.can_view("light.kid"));
    assert!(!g.can_view("camera.office"), "cameras need an explicit listing");
    assert!(g.can_control(&hub, "cover.garage", "close_cover"), "closing is not sensitive");
    assert!(!g.can_control(&hub, "cover.garage", "open_cover"), "opening a garage is");
    // Areas by name work too.
    let n = principal(&hub, Role::Restricted, Scope { areas: vec!["Kid's room".into()], ..Default::default() });
    assert!(n.can_view("light.kid"));
    let _ = hall;
}

#[test]
fn sensitive_table() {
    let (hub, _d, ..) = home();
    let garage = hub.states.get("cover.garage");
    assert!(sensitive("lock.front", "lock", None));
    assert!(sensitive("alarm_control_panel.home", "alarm_arm_away", None));
    assert!(sensitive("camera.office", "snapshot", None));
    assert!(sensitive("person.anna", "x", None));
    assert!(sensitive("cover.garage", "open_cover", garage.as_ref()));
    assert!(sensitive("cover.garage", "toggle", garage.as_ref()), "toggle may open");
    assert!(!sensitive("cover.garage", "close_cover", garage.as_ref()));
    assert!(!sensitive("cover.blinds", "open_cover", None), "blinds are not an entry");
    assert!(sensitive("valve.water_main", "open_valve", None));
    assert!(!sensitive("valve.water_main", "close_valve", None));
    assert!(!sensitive("light.hall", "turn_on", None));
    // Services nobody registered (routed to their targets): configuration and reserved names stay admin.
    let (hub, _d, ..) = home();
    for (d, s) in [("shell_command", "x"), ("automation", "turn_off"), ("script", "reload"), ("scene", "apply"), ("homeassistant", "restart")] {
        assert!(service_admin_only(&hub, d, s), "{d}.{s}");
    }
    assert_eq!(service_access(&hub, "homeassistant", "restart"), Access::Sensitive);
    hub.set_state("automation.x", "on", Default::default(), crate::core::Context::new());
    for (d, s) in [("automation", "trigger"), ("homeassistant", "turn_on"), ("light", "turn_on")] {
        assert!(!service_admin_only(&hub, d, s), "{d}.{s}");
    }
    // Nothing could handle it (no handler, no entity of the domain): deny by default.
    assert!(service_admin_only(&hub, "onboarding", "answer"));
}

#[test]
fn check_call_expands_targets_and_rejects_the_whole_call() {
    let (hub, _d, hall, kid, _) = home();
    let m = member(&hub, &[]);
    // A light service on a room with a lock acts only on the lights: allowed.
    assert!(call(&m, &hub, "light.turn_on", area(&hall)).is_ok());
    // The generic service acts on the lock too: rejected as a whole.
    let e = call(&m, &hub, "homeassistant.turn_on", area(&hall)).unwrap_err();
    assert!(e.0.contains("lock.front"), "{e}");
    assert!(call(&m, &hub, "lock.unlock", area(&hall)).is_err());
    // Explicit ids count as listed.
    assert!(call(&m, &hub, "light.turn_on", Target::entities(["light.hall", "lock.front"])).is_err());
    assert!(call(&m, &hub, "lock.unlock", Target::entities(["lock.front"])).is_err());
    // Device targets expand too (garage door through its device), opening only.
    let dev = Target { device_id: vec!["garage_dev".into()], ..Default::default() };
    assert!(call(&m, &hub, "cover.open_cover", dev.clone()).is_err());
    assert!(call(&m, &hub, "cover.close_cover", dev.clone()).is_ok());
    // With the grant (migrated members), all of it works.
    let g = member(&hub, &["lock", "cover"]);
    assert!(call(&g, &hub, "homeassistant.turn_on", area(&hall)).is_ok());
    assert!(call(&g, &hub, "lock.unlock", Target::entities(["lock.front"])).is_ok());
    assert!(call(&g, &hub, "cover.open_cover", dev).is_ok());
    // Members (scope all) may call untargeted services; admin-only services stay admin-only.
    hub.register_service_access(Access::Control, "notify", "notify", "", "", json!({}), noop_service());
    assert!(call(&m, &hub, "notify.notify", Target::default()).is_ok());
    assert!(call(&m, &hub, "shell_command.x", Target::default()).unwrap_err().0.contains("requires an admin"));
    assert!(call(&m, &hub, "automation.turn_off", Target::entities(["automation.x"])).is_err(), "configure");

    // Restricted: area partly outside scope → the whole call is refused; no untargeted / `all` calls.
    let k = principal(&hub, Role::Restricted, Scope { areas: vec![kid.clone()], ..Default::default() });
    assert!(call(&k, &hub, "light.turn_on", area(&kid)).is_ok());
    let both = Target { area_id: vec![kid.clone(), hall.clone()], ..Default::default() };
    let e = call(&k, &hub, "light.turn_on", both).unwrap_err();
    assert!(!e.0.contains("light.hall") && e.0.contains("1 entity"), "names only what the caller sees: {e}");
    assert!(call(&k, &hub, "light.turn_off", Target::entities(["all"])).is_err());
    assert!(call(&k, &hub, "notify.notify", Target::default()).is_err());
    // A script's fields naming entities count as targets.
    hub.states.set("script.bedtime", "off", Default::default(), false, Context::new());
    let ks = principal(&hub, Role::Restricted, Scope { areas: vec![kid], entities: vec!["script.bedtime".into()], ..Default::default() });
    let mut data = Map::new();
    data.insert("light".into(), json!("light.kid"));
    assert!(ks.check_call(&hub, "script", "turn_on", &Target::entities(["script.bedtime"]), &data).is_ok());
    data.insert("door".into(), json!("lock.front"));
    assert!(ks.check_call(&hub, "script", "turn_on", &Target::entities(["script.bedtime"]), &data).is_err());
    // Owner / admin / system short-circuit.
    assert!(call(&Principal::system("automation"), &hub, "lock.unlock", area(&hall)).is_ok());
    assert!(call(&principal(&hub, Role::Admin, Scope::default()), &hub, "shell_command.x", Target::default()).is_ok());
}

#[test]
fn acted_on_keeps_explicit_and_filters_expansions() {
    let (hub, _d, hall, ..) = home();
    let expanded = hub.resolve_target(&area(&hall));
    let mut l = acted_on(&hub, "light", "turn_on", &[], &expanded);
    l.sort();
    assert_eq!(l, vec!["light.hall"]);
    assert_eq!(acted_on(&hub, "light", "turn_on", &["lock.front".into()], &expanded).len(), 2, "explicit counted");
    assert_eq!(acted_on(&hub, "homeassistant", "turn_on", &[], &expanded).len(), expanded.len());
    assert_eq!(acted_on(&hub, "scene", "turn_on", &[], &expanded).len(), expanded.len());
}

#[test]
fn permissions_recompile_on_registry_and_user_changes() {
    let (hub, _d, hall, kid, _) = home();
    let (storage, _d2) = crate::core::storage::Storage::temp();
    let auth = crate::auth::Auth::new(storage);
    let u = auth.create_user("kid", "password123", "Kid", false).unwrap();
    let u = auth
        .update_user_as(
            &crate::auth::User { role: Role::Owner, id: "owner".into(), ..u.clone() },
            &u.id,
            &crate::auth::UserEdit {
                role: Some(Role::Restricted),
                scope: Some(Scope { areas: vec![kid.clone()], ..Default::default() }),
                ..Default::default()
            },
        )
        .unwrap();
    let p = auth.principal(&u, &hub);
    assert!(p.can_view("light.kid") && !p.can_view("light.hall"));
    // Move the hall light into the kid's room: the next principal sees it.
    hub.registry.update_entity("light.hall", |e| e.area_id = Some(kid.clone()));
    assert!(auth.principal(&u, &hub).can_view("light.hall"));
    // Scope change of the user.
    let u2 = crate::auth::User { scope: Scope { areas: vec![hall.clone()], ..Default::default() }, ..u.clone() };
    let p2 = auth.principal(&u2, &hub);
    assert!(p2.can_view("sensor.hall_temp") && !p2.can_view("light.kid"));
    // Cached while nothing changes (same compiled sets).
    let a = auth.principal(&u2, &hub);
    let b = auth.principal(&u2, &hub);
    assert!(Arc::ptr_eq(&a.perms, &b.perms));
}

#[test]
fn templates_see_only_the_viewers_entities() {
    let (hub, _d, _, kid, _) = home();
    hub.states.set("lock.front", "locked", Default::default(), false, Context::new());
    let k = Arc::new(principal(&hub, Role::Restricted, Scope { areas: vec![kid.clone()], ..Default::default() }));
    let v = Map::new();
    let r = |t: &str, p: Option<Arc<Principal>>| crate::template::render_as(&hub, t, &v, p).unwrap();
    assert_eq!(r("{{ states('lock.front') }}", None), "locked");
    assert_eq!(r("{{ states('lock.front') }}", Some(k.clone())), "unknown");
    assert_eq!(r("{{ 'yes' if states.lock.front is defined else 'no' }}", Some(k.clone())), "no");
    assert_eq!(r("{{ 'y' if is_state('lock.front', 'locked') else 'n' }}", Some(k.clone())), "n");
    assert_eq!(r("{{ state_attr('lock.front', 'friendly_name') }}", Some(k.clone())), "None");
    assert_eq!(r("{{ states.light | list | length }}", Some(k.clone())), "1");
    assert_eq!(r("{{ expand('lock.front', 'light.kid') | length }}", Some(k.clone())), "1");
    assert_eq!(r(&format!("{{{{ area_entities('{kid}') | length }}}}"), Some(k.clone())), "2");
    assert_eq!(r("{{ area_entities('Hall') | length }}", Some(k)), "0");
}

fn noop_service() -> crate::core::ServiceFn {
    Arc::new(|_h, _c| Box::pin(async { Ok(Value::Null) }))
}

/// #1 / #6: a registered service that declares nothing is admin-only (deny by
/// default), for members, restricted users and agents alike.
#[test]
fn registered_services_are_admin_only_unless_declared() {
    let (hub, _d, ..) = home();
    for svc in ["remove", "permit_join", "ota_update", "restart", "group_remove", "rename", "bind", "unbind", "device_options"] {
        hub.register_service("zigbee2mqtt", svc, "", "", json!({}), noop_service());
    }
    hub.register_service_access(Access::Control, "notify", "notify", "", "", json!({}), noop_service());
    let m = member(&hub, &[]);
    let admin = principal(&hub, Role::Admin, Scope::for_role(Role::Admin));
    for svc in ["remove", "permit_join", "ota_update", "restart", "group_remove", "rename", "bind", "unbind", "device_options"] {
        let e = call(&m, &hub, &format!("zigbee2mqtt.{svc}"), Target::default()).unwrap_err();
        assert!(e.0.contains("requires an admin"), "{svc}: {e}");
        assert!(call(&admin, &hub, &format!("zigbee2mqtt.{svc}"), Target::default()).is_ok());
        assert!(service_admin_only(&hub, "zigbee2mqtt", svc));
    }
    // Declared member services stay open; entity services without a handler act on their targets.
    assert!(call(&m, &hub, "notify.notify", Target::default()).is_ok());
    assert!(call(&m, &hub, "light.turn_on", Target::entities(["light.hall".to_string()])).is_ok());
    assert_eq!(service_access(&hub, "light", "turn_on"), Access::Control);
    // Reserved names are sensitive before anything registers them; the registration's
    // declaration is the level afterwards (no table on top).
    assert_eq!(service_access(&hub, "mqtt", "publish"), Access::Sensitive);
    hub.register_service_access(Access::Sensitive, "mqtt", "publish", "", "", json!({}), noop_service());
    assert_eq!(service_access(&hub, "mqtt", "publish"), Access::Sensitive);
    assert!(call(&m, &hub, "mqtt.publish", Target::default()).is_err());
    hub.register_service("p", "reload", "", "", json!({}), noop_service());
    assert_eq!(service_access(&hub, "p", "reload"), Access::Admin);
    // ai.ask runs the assistant as the caller.
    hub.register_service_access(Access::Control, "ai", "ask", "", "", json!({}), noop_service());
    assert_eq!(service_access(&hub, "ai", "ask"), Access::Control);
}

/// Plugins declare the level in their service description; undeclared = admin.
#[test]
fn plugin_service_descriptions_default_to_admin() {
    let d: crate::core::ServiceDesc = serde_json::from_value(json!({ "domain": "p", "service": "s" })).unwrap();
    assert_eq!(d.access, Access::Admin);
    let d: crate::core::ServiceDesc = serde_json::from_value(json!({ "domain": "p", "service": "s", "access": "control" })).unwrap();
    assert_eq!(d.access, Access::Control);
}

/// #1: the Zigbee "permit join" switch and firmware updates are admin-only entities.
#[test]
fn admin_only_entities_refuse_non_admins() {
    let (hub, _d, ..) = home();
    struct Sw;
    #[async_trait::async_trait]
    impl crate::core::EntityOwner for Sw {
        fn owner_name(&self) -> String {
            "zigbee2mqtt".into()
        }
        async fn handle_service(&self, _h: Arc<Hub>, _c: crate::core::ServiceCall) -> anyhow::Result<Value> {
            Ok(Value::Null)
        }
    }
    hub.states.set("switch.zigbee2mqtt_permit_join", "off", Default::default(), false, Context::new());
    hub.services.set_owner("switch.zigbee2mqtt_permit_join", Arc::new(crate::core::services::AdminOnlyOwner(Arc::new(Sw))));
    hub.states.set("update.bulb_firmware", "on", Default::default(), false, Context::new());
    let m = member(&hub, &[]);
    let admin = principal(&hub, Role::Admin, Scope::for_role(Role::Admin));
    for (svc, id) in [
        ("switch.turn_on", "switch.zigbee2mqtt_permit_join"),
        ("homeassistant.turn_on", "switch.zigbee2mqtt_permit_join"),
        ("update.install", "update.bulb_firmware"),
    ] {
        assert!(call(&m, &hub, svc, Target::entities([id.to_string()])).is_err(), "{svc} {id}");
        assert!(call(&admin, &hub, svc, Target::entities([id.to_string()])).is_ok());
        assert!(m.can_view(id), "still visible");
    }
    // Area targets expand to the entity too.
    assert!(!m.can_control(&hub, "switch.zigbee2mqtt_permit_join", "turn_on"));
    assert!(m.can_control(&hub, "switch.pump", "turn_on"));
}

/// A room-scoped user cannot reach home-wide services (heating plan, briefs,
/// household notifications) by naming a device they control as the target, and
/// entities named in a call's fields count as its targets.
#[test]
fn a_controllable_target_does_not_open_home_wide_services() {
    let (hub, _d, _hall, kid, _office) = home();
    hub.register_service_access(Access::Home, "heating", "set_mode", "", "", json!({}), noop_service());
    hub.register_service_access(Access::Control, "tts", "speak", "", "", json!({}), noop_service());
    let k = principal(&hub, Role::Restricted, Scope { areas: vec![kid], ..Default::default() });
    let mine = Target::entities(["light.kid"]);
    let e = k.check_call(&hub, "heating", "set_mode", &mine, &Map::new()).unwrap_err();
    assert!(e.0.contains("whole home"), "{e}");
    // Speaking on a speaker outside the room via a field.
    let mut data = Map::new();
    data.insert("media_player_entity_id".into(), json!("light.office"));
    assert!(k.check_call(&hub, "tts", "speak", &mine, &data).is_err());
    data.insert("media_player_entity_id".into(), json!("climate.kid"));
    assert!(k.check_call(&hub, "tts", "speak", &mine, &data).is_ok());
    // Members (whole home) keep both.
    let m = member(&hub, &[]);
    assert!(m.check_call(&hub, "heating", "set_mode", &Target::default(), &Map::new()).is_ok());
}
