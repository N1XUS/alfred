use super::*;
use crate::core::{Context, State};
use crate::integrations::helpers_ext::testutil::hub;

fn put(h: &Hub, id: &str, state: &str, attrs: Value, mins_ago: i64) {
    let t = Utc::now() - Duration::minutes(mins_ago);
    h.states.restore(vec![State {
        entity_id: id.into(),
        state: state.into(),
        attributes: attrs.as_object().cloned().unwrap_or_default(),
        last_changed: t,
        last_updated: t,
        context: Context::new(),
    }]);
}

fn ids(r: &Report) -> Vec<String> {
    r.issues.iter().map(|i| i.id.clone()).collect()
}

#[test]
fn offline_devices_are_grouped_and_debounced() {
    let (h, _d) = hub();
    let dev = h.registry.upsert_device(crate::core::registry::Device {
        id: "dev1".into(),
        name: "Hall sensor".into(),
        platform: "test".into(),
        ..Default::default()
    });
    for e in ["sensor.hall_temp", "sensor.hall_hum"] {
        h.registry.get_or_create_entity("test", Some(e), e, Some(dev.id.clone()), None);
        put(&h, e, "unavailable", json!({}), 40);
    }
    put(&h, "light.fresh", "unavailable", json!({}), 2);
    put(&h, "light.ok", "on", json!({}), 300);
    let r = collect(&h, None, None, None);
    let off: Vec<&Issue> = r.issues.iter().filter(|i| i.id.starts_with("offline:")).collect();
    assert_eq!(off.len(), 1, "{:?}", ids(&r));
    assert_eq!(off[0].title, "Hall sensor is offline");
    assert_eq!(off[0].entities.len(), 2);
    assert_eq!(off[0].fix.as_ref().unwrap()["device_id"], "dev1");
    assert!(off[0].description.contains("40 minutes ago"), "{}", off[0].description);
}

#[test]
fn low_batteries_and_backups() {
    let (h, _d) = hub();
    put(&h, "sensor.door_battery", "9", json!({"device_class": "battery", "friendly_name": "Door battery", "unit_of_measurement": "%"}), 5);
    put(&h, "sensor.ok_battery", "80", json!({"device_class": "battery"}), 5);
    put(&h, "binary_sensor.remote_battery_low", "on", json!({"device_class": "battery", "friendly_name": "Remote"}), 5);
    let r = collect(&h, None, None, None);
    let titles: Vec<&str> = r.issues.iter().map(|i| i.title.as_str()).collect();
    assert!(titles.contains(&"Door battery: battery at 9 %"), "{titles:?}");
    assert!(titles.contains(&"Remote: battery low"), "{titles:?}");
    assert!(!titles.iter().any(|t| t.contains("ok_battery")));
    // No backup configured → info nudge; most severe first.
    assert!(ids(&r).contains(&"backup:none".to_owned()));
    assert_eq!(r.issues.last().unwrap().severity, Severity::Info);
    backups::update_config(&h, &json!({"enabled": true})).unwrap();
    let r = collect(&h, None, None, None);
    assert!(!ids(&r).iter().any(|i| i.starts_with("backup:")), "{:?}", ids(&r));
}

#[test]
fn ignored_issues_return_when_they_change() {
    let (h, _d) = hub();
    put(&h, "sensor.a_battery", "10", json!({"device_class": "battery", "friendly_name": "A"}), 5);
    assert!(ignore(&h, None, None, None, "battery:sensor.a_battery").is_ok());
    let r = collect(&h, None, None, None);
    assert!(!ids(&r).contains(&"battery:sensor.a_battery".to_owned()));
    assert_eq!(r.ignored, 1);
    // The level drops further → new title → shown again.
    put(&h, "sensor.a_battery", "4", json!({"device_class": "battery", "friendly_name": "A"}), 1);
    let r = collect(&h, None, None, None);
    assert!(ids(&r).contains(&"battery:sensor.a_battery".to_owned()));
    assert_eq!(r.ignored, 0);
    assert!(ignore(&h, None, None, None, "nope").is_err());
    ignore(&h, None, None, None, "battery:sensor.a_battery").unwrap();
    unignore_all(&h).unwrap();
    assert!(ids(&collect(&h, None, None, None)).contains(&"battery:sensor.a_battery".to_owned()));
}

#[test]
fn disk_space_reads_the_config_volume() {
    let (h, _d) = hub();
    let (free, total) = disk_space(&h.config_dir).unwrap();
    assert!(total > 0 && free <= total);
}

#[test]
fn firmware_updates_are_one_grouped_issue() {
    use crate::core::firmware::{self, Firmware};
    let (h, _d) = hub();
    let r = collect(&h, None, None, None);
    assert!(!ids(&r).contains(&"firmware:updates".to_owned()));
    let fw = |i: &str, l: &str| Firmware { installed: Some(i.into()), latest: Some(l.into()), features: firmware::feat::INSTALL, ..Default::default() };
    fw("1.0", "1.1").publish(&h, "update.plug_firmware", "Plug firmware", Context::new());
    fw("2.0", "2.1").publish(&h, "update.lamp_firmware", "Lamp firmware", Context::new());
    fw("3.0", "3.0").publish(&h, "update.hall_firmware", "Hall firmware", Context::new());
    let r = collect(&h, None, None, None);
    let i = r.issues.iter().find(|i| i.id == "firmware:updates").expect("firmware issue");
    assert_eq!(i.title, "2 firmware updates are available");
    assert_eq!(i.entities.len(), 2);
    assert_eq!(i.fix.as_ref().unwrap()["href"], "#/settings/system/firmware");
    assert_eq!(i.severity, Severity::Info);
    // Skipping both makes it go away.
    for id in ["update.plug_firmware", "update.lamp_firmware"] {
        firmware::skip(&h, id, "skip", &Context::new()).unwrap();
    }
    assert!(!ids(&collect(&h, None, None, None)).contains(&"firmware:updates".to_owned()));
}

#[test]
fn heated_rooms_missing_from_the_plan_are_reported() {
    use crate::integrations::heating::config::{HouseConfig, ZoneCfg};
    let (h, _d) = hub();
    let zone = |id: &str, area: &str| ZoneCfg { id: id.into(), name: id.into(), area_id: Some(area.into()), ..Default::default() };
    let mut cfg = HouseConfig { zones: vec![zone("living", "living"), zone("kitchen", "kitchen")], ..Default::default() };
    let run = |cfg: &HouseConfig| {
        let mut v = vec![];
        heating_plan_issues(&h, cfg, &mut v);
        v
    };
    assert!(run(&cfg).is_empty(), "no plan, nothing to show it on");
    let plan = json!({"floors": [{"id": "g", "name": "Ground", "level": 0, "height_m": 2.6, "rooms": [{"id": "kitchen", "name": "Kitchen", "polygon": [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]]}]}]});
    crate::house::save(&h, serde_json::from_value(plan).unwrap(), true, Context::new()).unwrap();
    let v = run(&cfg);
    assert_eq!(v[0].title, "A heated room is not on your house plan");
    assert_eq!(v[0].entities, ["climate.heating_living"]);
    cfg.zones.remove(0);
    assert!(run(&cfg).is_empty());
}
