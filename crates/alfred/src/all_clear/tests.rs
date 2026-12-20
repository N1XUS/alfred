use super::*;
use crate::auth::{NewUser, Role, Scope};
use crate::core::EntityOwner;
use crate::integrations::helpers_ext::testutil::{hub, set, virtual_entity};

fn t(min: i64) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z").unwrap().with_timezone(&Utc) + Duration::minutes(min)
}

const AWAY: Option<House> = Some(House::Quiet(Mode::Away));
const ASLEEP: Option<House> = Some(House::Quiet(Mode::Sleeping));
const HOME: Option<House> = Some(House::Home { certain: true });
const MAYBE_HOME: Option<House> = Some(House::Home { certain: false });

/// Feed readings `(minute, house)`; the minutes a check was due.
fn due(track: &mut Track, readings: &[(i64, Option<House>)]) -> Vec<(i64, Mode)> {
    readings.iter().filter_map(|(m, h)| track.step(*h, t(*m)).map(|mode| (*m, mode))).collect()
}

/// A track that has seen the house lived in.
fn lived_in() -> Track {
    let mut k = Track::default();
    assert_eq!(k.step(HOME, t(-10)), None);
    k
}

// ------------------------------------------------------------------ when

#[test]
fn one_check_per_departure_after_five_minutes() {
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, AWAY), (4, AWAY), (5, AWAY), (6, AWAY), (90, AWAY)]), [(5, Mode::Away)]);
    // Home for real, then out again: a new departure.
    assert_eq!(due(&mut k, &[(100, HOME), (110, HOME), (120, AWAY), (125, AWAY), (130, AWAY)]), [(125, Mode::Away)]);
    // The night is its own moment, also right after being away.
    assert_eq!(due(&mut k, &[(200, HOME), (210, HOME), (300, ASLEEP), (305, ASLEEP), (310, ASLEEP)]), [(305, Mode::Sleeping)]);
}

#[test]
fn coming_back_before_five_minutes_is_no_departure() {
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, AWAY), (3, HOME), (4, AWAY), (8, AWAY)]), []);
    assert_eq!(due(&mut k, &[(9, AWAY)]), [(9, Mode::Away)], "five minutes from the last time they left");
}

#[test]
fn unknown_neither_starts_nor_ends_anything() {
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, None), (10, None), (20, None)]), []);
    assert_eq!(due(&mut k, &[(30, AWAY), (35, AWAY), (40, None), (60, None), (61, AWAY), (70, AWAY)]), [(35, Mode::Away)]);
}

#[test]
fn a_short_blip_home_does_not_repeat_the_check() {
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, AWAY), (5, AWAY), (20, HOME), (21, AWAY), (30, AWAY)]), [(5, Mode::Away)]);
    assert_eq!(due(&mut k, &[(40, ASLEEP), (45, ASLEEP), (50, AWAY), (60, AWAY)]), [(45, Mode::Sleeping)], "still the same departure");
}

#[test]
fn the_first_reading_and_a_restart_while_away_send_nothing() {
    let mut k = Track::default();
    assert_eq!(due(&mut k, &[(0, AWAY), (10, AWAY)]), [], "it did not just become so");
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, AWAY), (5, AWAY)]).len(), 1);
    let mut again: Track = serde_json::from_value(json!(k)).unwrap();
    again.resume(t(30));
    assert_eq!(due(&mut again, &[(30, None), (31, AWAY), (60, AWAY)]), []);
    // Restarted before the check: it still comes, once devices had time to reconnect.
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, AWAY)]), []);
    let mut again: Track = serde_json::from_value(json!(k)).unwrap();
    again.resume(t(6));
    assert_eq!(due(&mut again, &[(6, AWAY), (10, AWAY), (11, AWAY), (20, AWAY)]), [(11, Mode::Away)]);
    // Everyone left while the hub was down.
    let mut again = lived_in();
    again.resume(t(0));
    assert_eq!(due(&mut again, &[(0, AWAY), (5, AWAY)]), [(5, Mode::Away)]);
}

/// Without people to track, the learned state takes the garage door we close for someone at
/// home and needs half an hour to say "away" again.
#[test]
fn our_own_fix_is_not_someone_coming_home() {
    let mut k = lived_in();
    assert_eq!(due(&mut k, &[(0, AWAY), (5, AWAY)]).len(), 1);
    k.fixed_at = Some(t(6));
    assert_eq!(due(&mut k, &[(7, MAYBE_HOME), (20, MAYBE_HOME), (37, AWAY), (50, AWAY)]), []);
    // A tracked person is proof.
    k.fixed_at = Some(t(60));
    assert_eq!(due(&mut k, &[(61, HOME), (64, HOME), (70, AWAY), (75, AWAY)]), [(75, Mode::Away)]);
    // So is a "home" that lasts.
    k.fixed_at = Some(t(80));
    assert_eq!(due(&mut k, &[(81, MAYBE_HOME), (140, MAYBE_HOME), (150, AWAY), (155, AWAY)]), [(155, Mode::Away)]);
}

#[test]
fn the_house_comes_from_people_then_from_what_alfred_learned() {
    let (h, _d) = hub();
    assert_eq!(house(&h), None, "nothing to tell from");
    for (learned, want) in [("unknown", None), ("unavailable", None), ("away", AWAY), ("sleeping", ASLEEP), ("evening", MAYBE_HOME)] {
        set(&h, "sensor.learned_house_state", learned);
        assert_eq!(house(&h), want, "{learned}");
    }
    set(&h, "person.ann", "unknown");
    assert_eq!(house(&h), None, "nobody known to be home: the learned state only guesses");
    set(&h, "person.ann", "home");
    assert_eq!(house(&h), HOME);
    set(&h, "sensor.learned_house_state", "sleeping");
    assert_eq!(house(&h), ASLEEP);
    set(&h, "person.ann", "Work");
    set(&h, "sensor.learned_house_state", "home");
    assert_eq!(house(&h), AWAY, "in another zone is not home");
    set(&h, "person.bob", "unavailable");
    assert_eq!(house(&h), None, "bob may be home");
}

// ------------------------------------------------------------------ what

fn on_device(h: &Hub, entity: &str, device: &str) {
    h.registry.update_entity(entity, |e| e.device_id = Some(device.into())).unwrap();
}

/// A house with one thing of each kind wrong, next to things that are fine.
fn messy(h: &Arc<Hub>) {
    let e = |id: &str, state: &str, name: &str, mut attrs: Value| {
        attrs["friendly_name"] = json!(name);
        virtual_entity(h, id, state, attrs);
    };
    e("lock.front", "unlocked", "Front door", json!({}));
    e("lock.back", "locked", "Back door", json!({}));
    e("lock.shed", "unavailable", "Shed", json!({}));
    e("cover.garage", "open", "Garage", json!({ "device_class": "garage" }));
    e("cover.gate", "closed", "Gate", json!({ "device_class": "gate" }));
    e("cover.blind", "open", "Blind", json!({ "device_class": "blind" }));
    e("valve.water", "open", "Water", json!({ "device_class": "water" }));
    e("binary_sensor.garage", "on", "Garage contact", json!({ "device_class": "garage_door" }));
    e("binary_sensor.window", "on", "Kitchen window", json!({ "device_class": "window" }));
    e("binary_sensor.door", "off", "Balcony", json!({ "device_class": "door" }));
    e("binary_sensor.lost", "unavailable", "Attic window", json!({ "device_class": "window" }));
    e("binary_sensor.motion", "on", "Motion", json!({ "device_class": "motion" }));
    e("light.hall", "on", "Hall", json!({}));
    e("light.desk", "off", "Desk", json!({}));
    e("light.lost", "unavailable", "Porch", json!({}));
    e("light.all", "on", "All lights", json!({ "entity_id": ["light.hall", "light.desk"] }));
    e("switch.iron", "on", "Iron", json!({}));
    e("sensor.iron_power", "1800", "Iron power", json!({ "unit_of_measurement": "W" }));
    e("switch.tv", "on", "TV plug", json!({}));
    e("sensor.tv_power", "20", "TV power", json!({ "unit_of_measurement": "W" }));
    e("switch.fridge", "on", "Fridge", json!({}));
    e("sensor.fridge_power", "150", "Fridge power", json!({ "unit_of_measurement": "W" }));
    e("media_player.radio", "playing", "Radio", json!({ "supported_features": 4096 }));
    e("alarm_control_panel.home", "disarmed", "Alarm", json!({}));
    for d in ["iron", "tv", "fridge"] {
        on_device(h, &format!("switch.{d}"), d);
        on_device(h, &format!("sensor.{d}_power"), d);
    }
    on_device(h, "cover.garage", "garage");
    on_device(h, "binary_sensor.garage", "garage");
}

fn brief(v: &[Finding]) -> Vec<(Kind, &str, Option<&str>)> {
    v.iter().map(|f| (f.kind, f.entity_id.as_str(), f.fix)).collect()
}

#[test]
fn looks_at_the_decided_things_and_nothing_else() {
    let (h, _d) = hub();
    assert_eq!(look(&h, Mode::Away, &[]), []);
    messy(&h);
    let area = h.registry.create_area("Hallway", None, None).id;
    h.registry.update_entity("lock.front", |e| e.area_id = Some(area)).unwrap();
    let away = look(&h, Mode::Away, &[]);
    assert_eq!(
        brief(&away),
        [
            (Kind::Lock, "lock.front", Some("lock.lock")),
            (Kind::Cover, "cover.garage", Some("cover.close_cover")),
            (Kind::Opening, "binary_sensor.window", None),
            (Kind::Plug, "switch.iron", Some("switch.turn_off")),
            (Kind::Light, "light.hall", Some("light.turn_off")),
            (Kind::Media, "media_player.radio", Some("media_player.media_stop")),
            (Kind::Alarm, "alarm_control_panel.home", None),
            (Kind::Unavailable, "binary_sensor.lost", None),
            (Kind::Unavailable, "lock.shed", None),
        ]
    );
    assert_eq!((away[0].name.as_str(), away[0].area.as_deref()), ("Front door", Some("Hallway")));
    assert_eq!(away[3].watts, Some(1800.0));
    // Asleep: people may listen to something, and the alarm is theirs to set.
    let asleep = look(&h, Mode::Sleeping, &[]);
    assert_eq!(asleep.len(), away.len() - 2);
    assert!(asleep.iter().all(|f| !matches!(f.kind, Kind::Media | Kind::Alarm)));
    let left = look(&h, Mode::Away, &["lock.front".into(), "switch.iron".into(), "lock.shed".into()]);
    assert_eq!(left.len(), away.len() - 3);
}

#[test]
fn no_fix_ever_unlocks_opens_or_disarms() {
    let (h, _d) = hub();
    messy(&h);
    for f in look(&h, Mode::Away, &[]) {
        if let Some(x) = f.fix {
            let (_, service) = x.split_once('.').unwrap();
            assert!(!crate::auth::perm::step_up_action(&f.entity_id, service, h.states.get(&f.entity_id).as_ref()), "{x} on {}", f.entity_id);
            assert!(matches!(service, "lock" | "close_cover" | "turn_off" | "media_stop" | "media_pause"), "{x}");
        }
    }
}

// ------------------------------------------------------------------ fixing

/// Takes commands and does nothing (`Err` for `lock.broken`).
struct Deaf;

#[async_trait::async_trait]
impl EntityOwner for Deaf {
    fn owner_name(&self) -> String {
        "deaf".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        if call.entity_ids.iter().any(|e| e == "lock.broken") {
            bail!("jammed");
        }
        Ok(Value::Null)
    }
}

struct Home {
    hub: Arc<Hub>,
    auth: Arc<Auth>,
    ac: Arc<AllClear>,
    _d: tempfile::TempDir,
}

/// Admin Ann, member Bob (no lock grant, may not see the bedroom lamp), guest-like Kim (one lamp only).
fn home() -> Home {
    let (hub, d) = hub();
    let auth = Arc::new(Auth::new(hub.storage.clone()));
    let ann = auth.create_user("ann", "password123", "Ann", true).unwrap();
    let new = |name: &str, role: Role, scope: Scope| {
        let v = json!({ "username": name, "password": "password123", "name": name, "role": role, "scope": scope });
        auth.create_user_as(&ann, &serde_json::from_value::<NewUser>(v).unwrap()).unwrap();
    };
    new("bob", Role::Member, Scope { all: true, deny: vec!["light.bedroom".into()], ..Default::default() });
    new("kim", Role::Restricted, Scope { entities: vec!["light.hall".into()], ..Default::default() });
    let ac = AllClear::new(hub.clone(), auth.clone());
    Home { hub, auth, ac, _d: d }
}

impl Home {
    fn id(&self, user: &str) -> String {
        self.auth.users().into_iter().find(|u| u.username == user).unwrap().id
    }
    async fn call(&self, user: &str, service: &str, data: Value) -> Result<Value> {
        let id = self.id(user);
        let actor = Arc::new(Actor::new(self.auth.principal_of(&id, &self.hub).unwrap()));
        let data = data.as_object().cloned().unwrap();
        Ok(self.hub.call_service_by(Some(&actor), "house", service, Target::default(), data, Context::user(id)).await?.response)
    }
    fn state(&self, id: &str) -> String {
        self.hub.states.get(id).unwrap().state
    }
    fn inbox(&self, user: &str) -> Vec<crate::core::notifications::Notification> {
        let id = self.id(user);
        let r = crate::core::notifications::Reader { user_id: &id, admin: user == "ann" };
        self.hub.notifications.list().into_iter().filter(|n| n.visible_to(r)).collect()
    }
    fn deaf(&self, id: &str, state: &str, name: &str) {
        virtual_entity(&self.hub, id, state, json!({ "friendly_name": name }));
        self.hub.services.set_owner(id, Arc::new(Deaf));
    }
}

fn ids(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|f| f["entity_id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_member_sees_and_fixes_only_what_is_theirs() {
    let t = home();
    messy(&t.hub);
    virtual_entity(&t.hub, "light.bedroom", "on", json!({ "friendly_name": "Bedroom lamp" }));
    let v = t.call("bob", "check", json!({ "mode": "sleeping" })).await.unwrap();
    assert_eq!(v["all_clear"], false);
    assert!(!v.to_string().contains("edroom"), "{v}");
    assert!(v.get("settings").is_none());
    let lock = v["findings"].as_array().unwrap().iter().find(|f| f["entity_id"] == "lock.front").unwrap();
    assert!(lock.get("fix").is_none(), "seen, but not his to lock: {lock}");

    let r = t.call("bob", "fix", json!({ "entities": ["lock.front", "light.bedroom", "light.hall", "cover.garage"], "mode": "sleeping" })).await.unwrap();
    assert_eq!(ids(&r["fixed"]), ["cover.garage", "light.hall"]);
    assert_eq!(r["skipped"], json!(["lock.front", "light.bedroom"]));
    assert_eq!((t.state("lock.front").as_str(), t.state("light.bedroom").as_str()), ("unlocked", "on"));
    assert_eq!((t.state("cover.garage").as_str(), t.state("light.hall").as_str()), ("closed", "off"));
    assert_eq!(t.state("switch.iron"), "on", "only what was named");

    // Someone scoped to a room gets neither (the check is about the whole home).
    assert!(t.call("kim", "check", json!({})).await.is_err());
    assert!(t.call("bob", "check_settings", json!({ "auto_fix": ["lock"] })).await.is_err(), "admins only");

    assert!(ids(&r["left"]).contains(&"binary_sensor.garage"), "a contact that still says open is told, whatever the cover says");
    set(&t.hub, "binary_sensor.garage", "off");

    // The admin: everything fixable; what has no fix stays.
    let r = t.call("ann", "fix", json!({ "mode": "away" })).await.unwrap();
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(t.state("lock.front"), "locked");
    assert_eq!(ids(&r["left"]), ["binary_sensor.window", "alarm_control_panel.home", "binary_sensor.lost", "lock.shed"]);
    assert_eq!(t.state("alarm_control_panel.home"), "disarmed");
}

#[tokio::test(start_paused = true)]
async fn a_fix_that_did_not_take_effect_is_reported() {
    let t = home();
    t.deaf("lock.deaf", "unlocked", "Side door");
    t.deaf("lock.broken", "unlocked", "Cellar");
    virtual_entity(&t.hub, "light.hall", "on", json!({ "friendly_name": "Hall" }));
    let r = t.call("ann", "fix", json!({})).await.unwrap();
    assert_eq!(r["ok"], false);
    assert_eq!(ids(&r["fixed"]), ["light.hall"]);
    let failed: Vec<(&str, &str)> = r["failed"].as_array().unwrap().iter().map(|f| (f["entity_id"].as_str().unwrap(), f["reason"].as_str().unwrap())).collect();
    assert_eq!(failed, [("lock.broken", "error"), ("lock.deaf", "no_effect")]);
    assert!(r["failed"][0]["error"].as_str().unwrap().contains("jammed"));
    assert_eq!(ids(&r["left"]).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_slow_device_gets_its_time() {
    let t = home();
    t.deaf("lock.slow", "unlocked", "Slow");
    let h = t.hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        set(&h, "lock.slow", "locked");
    });
    let r = t.call("ann", "fix", json!({})).await.unwrap();
    assert_eq!((r["ok"].as_bool(), ids(&r["fixed"])), (Some(true), vec!["lock.slow"]));
}

// ------------------------------------------------------------------ by itself

#[tokio::test]
async fn nothing_found_means_silence() {
    let t = home();
    virtual_entity(&t.hub, "lock.front", "locked", json!({}));
    t.ac.run(Mode::Away, &Settings::default()).await;
    assert!(t.hub.notifications.list().is_empty());
}

#[tokio::test]
async fn each_person_is_told_what_they_may_see() {
    let t = home();
    let mut bus = t.hub.bus.subscribe();
    virtual_entity(&t.hub, "lock.front", "unlocked", json!({ "friendly_name": "Front door" }));
    virtual_entity(&t.hub, "light.bedroom", "on", json!({ "friendly_name": "Bedroom lamp" }));
    virtual_entity(&t.hub, "light.hall", "on", json!({ "friendly_name": "Hall" }));
    t.ac.run(Mode::Away, &Settings::default()).await;
    let n = t.inbox("ann");
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].title, "Everyone left: 3 things to check");
    assert_eq!(n[0].message, "Not locked: Front door. Lights on: Bedroom lamp and Hall.");
    let i18n = n[0].i18n.as_ref().unwrap();
    assert_eq!((&i18n["title"], &i18n["params"]["n"]), (&json!("allclear.title.away"), &json!(3)));
    assert_eq!(i18n["message"]["parts"][0]["key"], "allclear.found.lock");
    let n = t.inbox("bob");
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].message, "Not locked: Front door. Lights on: Hall.");
    assert!(t.inbox("kim").is_empty(), "a guest is not told that the house is empty");
    while let Ok(ev) = bus.try_recv() {
        assert_ne!(ev.event_type, crate::core::EVENT_NOTIFICATION, "the bus shows everyone everything");
    }
    // In order at the next departure: the old notice goes too.
    for (e, s) in [("lock.front", "locked"), ("light.bedroom", "off"), ("light.hall", "off")] {
        set(&t.hub, e, s);
    }
    t.ac.run(Mode::Away, &Settings::default()).await;
    assert!(t.hub.notifications.list().is_empty());
}

#[tokio::test]
async fn outside_services_learn_neither_the_names_nor_that_the_house_is_empty() {
    let (h, _d) = crate::testkit::hub();
    messy(&h);
    let left = look(&h, Mode::Away, &[]);
    assert!(left.iter().any(|f| f.kind == Kind::Lock), "{left:?}");
    let m = super::outside(&left).unwrap();
    let said = format!("{} {}", m.title.unwrap(), m.message);
    assert_eq!(said, format!("House check {} things to check. Details are in Alfred.", left.len()));
    assert!(left.iter().all(|f| !said.contains(&f.name)));
    assert!(m.data.is_empty());
    assert!(super::outside(&[]).is_none(), "all put right: nothing to send out");
}

#[tokio::test(start_paused = true)]
async fn only_the_picked_kinds_are_fixed_without_asking() {
    let t = home();
    messy(&t.hub);
    t.deaf("light.deaf", "on", "Deaf lamp");
    let s = Settings { auto_fix: vec![Kind::Light], ..Default::default() };
    t.ac.run(Mode::Sleeping, &s).await;
    assert_eq!((t.state("light.hall").as_str(), t.state("lock.front").as_str(), t.state("cover.garage").as_str()), ("off", "unlocked", "open"));
    let n = t.inbox("ann");
    assert_eq!(n.len(), 1, "one notification");
    assert_eq!(n[0].title, "Good night: 7 things to check");
    assert!(n[0].message.starts_with("Did not work: Deaf lamp. Not locked: Front door."), "{}", n[0].message);
    assert!(n[0].message.ends_with("Done: Hall."), "{}", n[0].message);
    assert!(t.ac.track.lock().fixed_at.is_some(), "known as our own doing");
}

#[tokio::test]
async fn the_timer_sends_once_and_respects_the_switches() {
    let t = home();
    virtual_entity(&t.hub, "light.hall", "on", json!({}));
    virtual_entity(&t.hub, "person.ann", "home", json!({}));
    let now = Utc::now();
    let at = |m: i64| now + Duration::minutes(m);
    t.ac.tick(at(0)).await;
    set(&t.hub, "person.ann", "not_home");
    for m in 1..=5 {
        t.ac.tick(at(m)).await;
    }
    assert!(t.inbox("ann").is_empty(), "not yet five minutes");
    t.ac.tick(at(6)).await;
    assert_eq!(t.inbox("ann").len(), 1);
    t.hub.notifications.dismiss_all();
    // A restart in the middle of it.
    let again = AllClear::new(t.hub.clone(), t.auth.clone());
    for m in 7..20 {
        again.tick(at(m)).await;
    }
    assert!(t.inbox("ann").is_empty(), "not again");

    // Switched off for "away": the departure passes without a word, also when switched on later.
    set(&t.hub, "person.ann", "home");
    for m in 20..24 {
        again.tick(at(m)).await;
    }
    t.call("ann", "check_settings", json!({ "away": false })).await.unwrap();
    set(&t.hub, "person.ann", "not_home");
    for m in 24..30 {
        again.tick(at(m)).await;
    }
    t.call("ann", "check_settings", json!({ "away": true })).await.unwrap();
    again.tick(at(31)).await;
    assert!(t.inbox("ann").is_empty());
}

#[tokio::test]
async fn settings_take_only_valid_values() {
    let t = home();
    let s = t.call("ann", "check_settings", json!({})).await.unwrap();
    assert_eq!(s, json!({ "away": true, "sleeping": true, "exclude": [], "auto_fix": [] }), "nothing is fixed without being asked to");
    let s = t
        .call("ann", "check_settings", json!({ "sleeping": false, "exclude": ["light.b", "light.a", "light.a"], "auto_fix": ["light", "lock"] }))
        .await
        .unwrap();
    assert_eq!(s, json!({ "away": true, "sleeping": false, "exclude": ["light.a", "light.b"], "auto_fix": ["lock", "light"] }));
    for bad in [json!({ "auto_fix": ["alarm"] }), json!({ "auto_fix": ["opening"] }), json!({ "exclude": ["nonsense"] }), json!({ "away": "maybe" })] {
        assert!(t.call("ann", "check_settings", bad.clone()).await.is_err(), "{bad}");
    }
    assert_eq!(settings(&t.hub).auto_fix, [Kind::Lock, Kind::Light]);
    assert!(crate::ai::ai_sensitive_action("house", "fix", &[]) && crate::ai::ai_sensitive_action("house", "check_settings", &[]));
    assert!(!crate::ai::ai_sensitive_action("house", "check", &[]));
}
