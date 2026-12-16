use super::discovery::{self as disc, Kind};
use super::inclusion::{self, Inclusion};
use super::model::*;
use super::*;
use crate::core::Target;
use crate::integrations::ConfigEntry;
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const VERSION: &str = include_str!("fixtures/version.json");
const DUMP: &str = include_str!("fixtures/state_dump.json");
const EVENTS: &str = include_str!("fixtures/events.json");
const HOME: u64 = 3245146787;

fn dump_state() -> Value {
    serde_json::from_str::<Value>(DUMP).unwrap()["result"]["state"].clone()
}

fn net() -> Network {
    Network::from_state(&dump_state())
}

fn ev(name: &str) -> Value {
    serde_json::from_str::<Value>(EVENTS).unwrap()[name]["event"].clone()
}

fn specs(n: &Node) -> Vec<(String, &'static str)> {
    disc::discover(n).into_iter().map(|s| (s.name, s.domain)).collect()
}

fn find(n: &Node, domain: &str, name_part: &str) -> disc::Spec {
    disc::discover(n).into_iter().find(|s| s.domain == domain && s.name.contains(name_part)).unwrap_or_else(|| panic!("{domain} {name_part} in {:?}", specs(n)))
}

fn data(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

// ---------------- protocol

#[test]
fn framing_and_results() {
    let p = ZwaveProto;
    let r = p.request("7", "node.ping", args([("nodeId", json!(5))]));
    assert_eq!(r, json!({ "messageId": "7", "command": "node.ping", "nodeId": 5 }));
    assert_eq!(
        p.classify(json!({"type": "result", "success": true, "messageId": "7", "result": {"responded": true}})),
        Incoming::Result { id: "7".into(), result: Ok(json!({"responded": true})) }
    );
    match p.classify(json!({"type": "result", "success": false, "messageId": "8", "errorCode": "zwave_error", "zwaveErrorCode": 202, "zwaveErrorMessage": "Node 9 is not dead"})) {
        Incoming::Result { id, result: Err(e) } => {
            assert_eq!(id, "8");
            assert_eq!(e, "zwave_error: Node 9 is not dead");
        }
        o => panic!("{o:?}"),
    }
    let dimmer = serde_json::from_str::<Value>(EVENTS).unwrap()["dimmer_on"].clone();
    assert_eq!(p.classify(dimmer), Incoming::Event(ev("dimmer_on")));
    assert!(matches!(p.classify(serde_json::from_str(VERSION).unwrap()), Incoming::Other(_)));
}

#[test]
fn schema_negotiation() {
    let v: Value = serde_json::from_str(VERSION).unwrap();
    assert_eq!(negotiate_schema(&v).unwrap(), MAX_SCHEMA);
    assert_eq!(negotiate_schema(&json!({"type": "version", "minSchemaVersion": 0, "maxSchemaVersion": 30})).unwrap(), 30);
    let old = negotiate_schema(&json!({"type": "version", "serverVersion": "1.10.0", "minSchemaVersion": 0, "maxSchemaVersion": 12})).unwrap_err().to_string();
    assert!(old.contains("update the server"), "{old}");
    assert!(negotiate_schema(&json!({"type": "version", "minSchemaVersion": 40, "maxSchemaVersion": 44})).is_err());
    assert!(negotiate_schema(&json!({"fabric_id": 1})).is_err());
}

#[test]
fn set_value_results() {
    assert!(set_value_ok(&json!({"result": {"status": 255}})).is_ok());
    assert!(set_value_ok(&json!({"result": {"status": 1}})).is_ok());
    assert!(set_value_ok(&json!({"success": true})).is_ok());
    assert!(set_value_ok(&json!({"success": false})).is_err());
    let e = set_value_ok(&json!({"result": {"status": 5, "message": "out of range"}})).unwrap_err().to_string();
    assert!(e.contains("out of range"), "{e}");
}

// ---------------- model

#[test]
fn parses_state_dump() {
    let n = net();
    assert_eq!(n.home_id, Some(HOME));
    assert_eq!(n.own_node_id, Some(1));
    assert_eq!(n.nodes.len(), 7);
    assert!(n.nodes[&1].is_controller);
    let dimmer = &n.nodes[&5];
    assert_eq!(dimmer.display_name(), "Hall dimmer");
    assert_eq!(dimmer.manufacturer, "Fibargroup");
    assert_eq!(dimmer.product_label, "FGD212");
    assert_eq!(dimmer.firmware_version, "3.5");
    assert_eq!(dimmer.security(), Some("S2 Authenticated"));
    assert_eq!(dimmer.status, NodeStatus::Alive);
    assert_eq!(n.nodes[&7].display_name(), "MultiSensor 6");
    assert_eq!(n.nodes[&7].status, NodeStatus::Asleep);
    assert_eq!(n.nodes[&7].security(), Some("S0 Legacy"));
    assert_eq!(n.nodes[&16].status, NodeStatus::Dead);
    assert_eq!(n.nodes[&14].security(), Some("None"));
    // Partial config parameter keeps its numeric property + key.
    let p = n.nodes[&5].get_key(CC_CONFIGURATION, 0, "40", "1").unwrap();
    assert_eq!(p.id.key(), "112-0-40-1");
    assert_eq!(p.id.to_json(), json!({"commandClass": 112, "endpoint": 0, "property": 40, "propertyKey": 1}));
}

#[test]
fn applies_node_events() {
    let mut n = net();
    let d = n.nodes.get_mut(&5).unwrap();
    assert_eq!(d.apply("value updated", &ev("dimmer_on")), Change::Value("38-0-currentValue".into()));
    assert_eq!(d.get(CC_MULTILEVEL_SWITCH, 0, "currentValue").unwrap().value, json!(50));
    assert_eq!(d.apply("value updated", &ev("dimmer_on")), Change::None, "same value again");
    assert_eq!(d.apply("dead", &ev("dimmer_dead")), Change::Status);
    assert_eq!(d.status, NodeStatus::Dead);
    let s = n.nodes.get_mut(&7).unwrap();
    assert_eq!(s.apply("value added", &ev("value_added")), Change::Structure);
    assert_eq!(s.get(CC_MULTILEVEL_SENSOR, 0, "Dew point").unwrap().unit(), Some("°C"));
    let mut added = Node::from_json(&ev("node_added")["node"]).unwrap();
    assert!(added.values.is_empty());
    assert_eq!(added.apply("ready", &ev("node_ready")), Change::Structure);
    assert!(added.ready);
    assert_eq!(added.display_name(), "Power Switch");
    assert_eq!(added.values.len(), 2);
}

// ---------------- entity mapping

#[test]
fn maps_dimmer_and_meters() {
    let n = net();
    let d = &n.nodes[&5];
    let s = specs(d);
    assert!(s.contains(&("Hall dimmer".into(), "light")), "{s:?}");
    let w = find(d, "sensor", "[W]");
    assert_eq!(w.kind, Kind::Sensor { device_class: Some("power"), unit: Some("W".into()), state_class: Some("measurement"), diagnostic: false });
    let kwh = find(d, "sensor", "[kWh]");
    let (st, a) = disc::render(d, &kwh);
    assert_eq!(st, "4.56");
    assert_eq!(a["device_class"], "energy");
    assert_eq!(a["state_class"], "total_increasing");
    assert_eq!(a["unit_of_measurement"], "kWh");
    // Reset button, Up/Down and config values are not entities.
    assert_eq!(s.len(), 3, "{s:?}");
    let (st, a) = disc::render(d, &find(d, "light", "Hall"));
    assert_eq!(st, "off");
    assert_eq!(a["supported_color_modes"], json!(["brightness"]));
    assert!(n.nodes[&1].values.is_empty() && disc::discover(&n.nodes[&1]).is_empty());
}

#[test]
fn maps_multisensor() {
    let n = net();
    let m = &n.nodes[&7];
    let by: Vec<(String, &str)> = specs(m);
    for want in
        ["MultiSensor 6 Air temperature", "MultiSensor 6 Humidity", "MultiSensor 6 Illuminance", "MultiSensor 6 Ultraviolet", "MultiSensor 6 Battery level"]
    {
        assert!(by.iter().any(|(n, d)| n == want && *d == "sensor"), "{want} in {by:?}");
    }
    let (st, a) = disc::render(m, &find(m, "sensor", "Air temperature"));
    assert_eq!(
        (st.as_str(), &a["device_class"], &a["unit_of_measurement"], &a["state_class"]),
        ("21.4", &json!("temperature"), &json!("°C"), &json!("measurement"))
    );
    let (_, a) = disc::render(m, &find(m, "sensor", "Illuminance"));
    assert_eq!((&a["device_class"], &a["unit_of_measurement"]), (&json!("illuminance"), &json!("lx")));
    let (_, a) = disc::render(m, &find(m, "sensor", "Humidity"));
    assert_eq!(a["device_class"], "humidity");
    let motion = find(m, "binary_sensor", "Motion");
    assert_eq!(motion.kind, Kind::Binary { device_class: Some("motion"), on: disc::OnRule::NonZero, diagnostic: false });
    assert_eq!(disc::render(m, &motion).0, "off");
    let tamper = find(m, "binary_sensor", "Cover status");
    let (st, a) = disc::render(m, &tamper);
    assert_eq!((st.as_str(), &a["device_class"], &a["entity_category"]), ("off", &json!("tamper"), &json!("diagnostic")));
    let (st, a) = disc::render(m, &find(m, "sensor", "Battery level"));
    assert_eq!((st.as_str(), &a["device_class"], &a["entity_category"]), ("87", &json!("battery"), &json!("diagnostic")));
    assert_eq!(disc::render(m, &find(m, "binary_sensor", "Low battery")).0, "off");
    // alarmType (legacy) has no states: no entity.
    assert!(!by.iter().any(|(n, _)| n.contains("Alarm Type")), "{by:?}");
    // Motion event flips it on.
    let mut m2 = m.clone();
    m2.apply("value updated", &ev("motion"));
    assert_eq!(disc::render(&m2, &motion).0, "on");
}

#[test]
fn maps_lock_and_door_state() {
    let n = net();
    let l = &n.nodes[&9];
    let lock = find(l, "lock", "Front door");
    assert_eq!(disc::render(l, &lock).0, "locked");
    let door = find(l, "binary_sensor", "Door state");
    let (st, a) = disc::render(l, &door);
    assert_eq!((st.as_str(), &a["device_class"]), ("off", &json!("door")));
    let mut l2 = l.clone();
    l2.apply("value updated", &ev("door_open"));
    assert_eq!(disc::render(&l2, &door).0, "on");
    let cmds = disc::command(l, &lock, "unlock", &Map::new()).unwrap();
    assert_eq!(cmds, vec![disc::SetValue { id: ValueId::new(CC_DOOR_LOCK, 0, "targetMode", Value::Null), value: json!(0), options: None }]);
    assert_eq!(disc::command(l, &lock, "lock", &Map::new()).unwrap()[0].value, json!(255));
}

#[test]
fn maps_thermostat() {
    let n = net();
    let t = &n.nodes[&12];
    let c = find(t, "climate", "Thermostat");
    let (st, a) = disc::render(t, &c);
    assert_eq!(st, "heat");
    assert_eq!(a["hvac_modes"], json!(["off", "heat", "cool", "heat_cool"]));
    assert_eq!(a["temperature"], json!(20.5));
    assert_eq!(a["current_temperature"], json!(19.8));
    assert_eq!(a["hvac_action"], "heating");
    assert_eq!(a["temperature_unit"], "°C");
    assert_eq!(a["preset_modes"], json!(["none", "Energy heat"]));
    assert_eq!(a["preset_mode"], "none");
    // Its air temperature is also a sensor (like HA).
    assert!(specs(t).iter().any(|(n, d)| *d == "sensor" && n.contains("Air temperature")));
    let set = disc::command(t, &c, "set_temperature", &data(json!({"temperature": 21.5}))).unwrap();
    assert_eq!(set, vec![disc::SetValue { id: ValueId::new(CC_THERMOSTAT_SETPOINT, 0, "setpoint", json!(1)), value: json!(21.5), options: None }]);
    let cool = disc::command(t, &c, "set_hvac_mode", &data(json!({"hvac_mode": "cool"}))).unwrap();
    assert_eq!((cool[0].id.key(), &cool[0].value), ("64-0-mode".into(), &json!(2)));
    let both = disc::command(t, &c, "set_temperature", &data(json!({"target_temp_low": 19, "target_temp_high": 24, "hvac_mode": "heat_cool"}))).unwrap();
    assert_eq!(
        both.iter().map(|s| (s.id.key(), s.value.clone())).collect::<Vec<_>>(),
        vec![("64-0-mode".into(), json!(3)), ("67-0-setpoint-1".into(), json!(19.0)), ("67-0-setpoint-2".into(), json!(24.0))]
    );
    assert_eq!(disc::command(t, &c, "turn_off", &Map::new()).unwrap()[0].value, json!(0));
    assert_eq!(disc::command(t, &c, "set_preset_mode", &data(json!({"preset_mode": "Energy heat"}))).unwrap()[0].value, json!(11));
    assert!(disc::command(t, &c, "set_hvac_mode", &data(json!({"hvac_mode": "dry"}))).is_err());
}

#[test]
fn fahrenheit_thermostat_keeps_device_unit() {
    let n = net();
    let mut t = n.nodes[&12].clone();
    for v in t.values.values_mut() {
        if v.id.cc == CC_THERMOSTAT_SETPOINT {
            v.metadata["unit"] = json!("°F");
            v.metadata["min"] = json!(40);
            v.metadata["max"] = json!(95);
            v.value = json!(70);
        }
    }
    let c = find(&t, "climate", "Thermostat");
    let (_, a) = disc::render(&t, &c);
    assert_eq!((&a["temperature_unit"], &a["unit_of_measurement"]), (&json!("°F"), &json!("°F")));
    assert_eq!((&a["min_temp"], &a["max_temp"]), (&json!(41.0), &json!(95.0)));
    assert_eq!(a["temperature"], json!(70.0));
    // The °C air sensor (19.8) is shown in the thermostat's unit.
    assert_eq!(a["current_temperature"], json!(67.6));
}

#[test]
fn maps_color_bulb_and_cover() {
    let n = net();
    let b = &n.nodes[&14];
    let l = find(b, "light", "Kitchen");
    assert_eq!(l.kind, Kind::Light { rgb: true, white: true });
    let (st, a) = disc::render(b, &l);
    assert_eq!(st, "on");
    assert_eq!(a["brightness"], json!(255));
    assert_eq!(a["color_mode"], "hs");
    assert_eq!(a["hs_color"], json!([0.0, 100.0]));
    assert_eq!(a["supported_color_modes"], json!(["hs", "color_temp"]));
    let on = disc::command(b, &l, "turn_on", &data(json!({"hs_color": [120, 100], "brightness": 128, "transition": 2}))).unwrap();
    assert_eq!(on[0].id.key(), "51-0-targetColor");
    assert_eq!(on[0].value, json!({"red": 0, "green": 255, "blue": 0, "warmWhite": 0, "coldWhite": 0}));
    assert_eq!(on[1].id.key(), "38-0-targetValue");
    assert_eq!(on[1].value, json!(50));
    assert_eq!(on[1].options, Some(json!({"transitionDuration": "2s"})));
    let ct = disc::command(b, &l, "turn_on", &data(json!({"color_temp_kelvin": 6500}))).unwrap();
    assert_eq!(ct[0].value, json!({"warmWhite": 0, "coldWhite": 255, "red": 0, "green": 0, "blue": 0}));
    assert_eq!(ct[1].value, json!(255), "no brightness → restore previous level");
    assert_eq!(disc::command(b, &l, "turn_on", &data(json!({"brightness_pct": 100}))).unwrap()[0].value, json!(99));
    assert_eq!(disc::command(b, &l, "turn_off", &Map::new()).unwrap()[0].value, json!(0));
    // Gained via LightCmd: brightness steps (current 255 - 51 → 204 → level 79), float rgb.
    assert_eq!(disc::command(b, &l, "turn_on", &data(json!({"brightness_step": -51}))).unwrap()[0].value, json!(79));
    assert_eq!(disc::command(b, &l, "turn_on", &data(json!({"brightness_step_pct": -100}))).unwrap()[0].value, json!(0));
    let rgb = disc::command(b, &l, "turn_on", &data(json!({"rgb_color": [255.0, 0.0, 0.0]}))).unwrap();
    assert_eq!(rgb[0].value["red"], json!(255));

    let s = &n.nodes[&16];
    let c = find(s, "cover", "Roller Shutter");
    let (st, a) = disc::render(s, &c);
    assert_eq!((st.as_str(), &a["current_position"]), ("open", &json!(42)));
    assert_eq!(disc::command(s, &c, "set_cover_position", &data(json!({"position": 100}))).unwrap()[0].value, json!(99));
    let stop = disc::command(s, &c, "stop_cover", &Map::new()).unwrap();
    assert_eq!((stop[0].id.key(), &stop[0].value), ("38-0-Open".into(), &json!(false)));
    assert_eq!(disc::command(s, &c, "close_cover", &Map::new()).unwrap()[0].value, json!(0));
}

fn synthetic(values: Value, generic: &str, specific: &str) -> Node {
    Node::from_json(&json!({"nodeId": 30, "status": 4, "deviceClass": {"generic": {"label": generic}, "specific": {"label": specific}}, "values": values}))
        .unwrap()
}

#[test]
fn maps_garage_siren_fan_switch_and_binary_sensor() {
    let g = synthetic(
        json!([{"endpoint": 0, "commandClass": 102, "property": "currentState", "metadata": {"type": "number", "readable": true, "states": {"0": "Closed", "252": "Closing", "254": "Opening", "255": "Open"}}, "value": 252},
               {"endpoint": 0, "commandClass": 102, "property": "targetState", "metadata": {"type": "number", "writeable": true}, "value": 0}]),
        "Entry Control",
        "Secure Barrier Add-on",
    );
    let c = &disc::discover(&g)[0];
    assert_eq!((c.domain, &c.kind), ("cover", &Kind::Garage));
    let (st, a) = disc::render(&g, c);
    assert_eq!((st.as_str(), &a["device_class"]), ("closing", &json!("garage")));
    assert_eq!(disc::command(&g, c, "open_cover", &Map::new()).unwrap()[0].value, json!(255));

    let s = synthetic(
        json!([{"endpoint": 0, "commandClass": 121, "property": "toneId", "metadata": {"type": "number", "readable": true, "writeable": true, "states": {"0": "off", "1": "01 Ding Dong", "2": "02 Siren", "255": "default"}}, "value": 0}]),
        "Av Control Point",
        "Sound Switch",
    );
    let sp = &disc::discover(&s)[0];
    assert_eq!(sp.domain, "siren");
    let (st, a) = disc::render(&s, sp);
    assert_eq!((st.as_str(), &a["available_tones"]), ("off", &json!(["01 Ding Dong", "02 Siren"])));
    assert_eq!(
        disc::command(&s, sp, "turn_on", &data(json!({"tone": "02 Siren", "volume_level": 0.5}))).unwrap()[0],
        disc::SetValue { id: ValueId::new(121, 0, "toneId", Value::Null), value: json!(2), options: Some(json!({"volume": 50})) }
    );

    let f = synthetic(
        json!([{"endpoint": 0, "commandClass": 38, "property": "currentValue", "metadata": {"type": "number"}, "value": 66}]),
        "Multilevel Switch",
        "Fan Switch",
    );
    let fp = &disc::discover(&f)[0];
    assert_eq!(fp.domain, "fan");
    assert_eq!(disc::render(&f, fp).1["percentage"], json!(67));
    assert_eq!(disc::command(&f, fp, "set_percentage", &data(json!({"percentage": 33}))).unwrap()[0].value, json!(33));

    let sw = synthetic(
        json!([{"endpoint": 1, "commandClass": 37, "property": "currentValue", "metadata": {"type": "boolean"}, "value": true}, {"endpoint": 2, "commandClass": 37, "property": "currentValue", "metadata": {"type": "boolean"}, "value": false}]),
        "Binary Switch",
        "Binary Power Switch",
    );
    let names: Vec<String> = disc::discover(&sw).into_iter().map(|s| s.name).collect();
    assert_eq!(names, vec!["Node 30 (1)", "Node 30 (2)"]);
    let sp = &disc::discover(&sw)[0];
    assert_eq!(disc::render(&sw, sp).0, "on");
    assert_eq!(
        disc::command(&sw, sp, "turn_off", &Map::new()).unwrap()[0],
        disc::SetValue { id: ValueId::new(37, 1, "targetValue", Value::Null), value: json!(false), options: None }
    );

    let leak = synthetic(
        json!([{"endpoint": 0, "commandClass": 113, "property": "Water Alarm", "propertyKey": "Sensor status", "propertyKeyName": "Sensor status", "metadata": {"type": "number", "readable": true, "states": {"0": "idle", "2": "Water leak detected"}}, "value": 2},
               {"endpoint": 0, "commandClass": 48, "property": "Door/Window", "metadata": {"type": "boolean", "readable": true, "label": "Sensor state (Door/Window)"}, "value": false},
               {"endpoint": 0, "commandClass": 113, "property": "Power Management", "propertyKey": "Mains status", "propertyKeyName": "Mains status", "metadata": {"type": "number", "readable": true, "label": "Mains status", "states": {"2": "AC mains disconnected", "3": "AC mains re-connected"}}, "value": 3}]),
        "Notification Sensor",
        "Notification Sensor",
    );
    let all = disc::discover(&leak);
    let w = all.iter().find(|s| s.name.contains("Sensor status")).unwrap();
    let (st, a) = disc::render(&leak, w);
    assert_eq!((st.as_str(), &a["device_class"]), ("on", &json!("moisture")));
    let dw = all.iter().find(|s| s.name.contains("Door/Window")).unwrap();
    assert_eq!(disc::render(&leak, dw).1["device_class"], "door");
    let mains = all.iter().find(|s| s.name.contains("Mains")).unwrap();
    assert_eq!(mains.kind, Kind::EnumSensor);
    assert_eq!(disc::render(&leak, mains).0, "AC mains re-connected");
}

// ---------------- inclusion state machine

#[test]
fn inclusion_s2_flow() {
    let mut i = Inclusion::Idle;
    assert!(i.on_event("inclusion started", &ev("inclusion_started")));
    assert_eq!(i, Inclusion::Including { strategy: "default".into() });
    assert!(i.is_active());
    assert!(i.on_event("node found", &ev("node_found")));
    assert_eq!(i, Inclusion::NodeFound { node_id: Some(20) });
    assert!(i.check_grant(&[0]).is_err(), "nothing requested yet");
    assert!(i.on_event("grant security classes", &ev("grant")));
    assert_eq!(i, Inclusion::GrantSecurityClasses { requested: vec![0, 1, 7], client_side_auth: false });
    assert!(i.check_grant(&[0, 1]).is_ok());
    assert!(i.check_grant(&[2]).is_err(), "access control was not requested");
    assert!(i.check_pin("12345").is_err(), "no DSK yet");
    assert!(i.on_event("validate dsk and enter pin", &ev("dsk")));
    assert_eq!(i, Inclusion::ValidateDsk { dsk: "-10945-31046-61497-24345-08154-25407-19431".into() });
    assert!(i.check_pin("1234").is_err());
    assert!(i.check_pin("12a45").is_err());
    assert!(i.check_pin("12345").is_ok());
    assert!(i.on_event("node added", &ev("node_added")));
    assert_eq!(i, Inclusion::Added { node_id: 20, low_security: false, low_security_reason: None });
    assert!(!i.is_active());
    // The controller stops inclusion after adding: the result stays visible.
    assert!(!i.on_event("inclusion stopped", &ev("inclusion_stopped")));
    assert!(matches!(i, Inclusion::Added { .. }));
    assert_eq!(serde_json::to_value(&i).unwrap()["state"], "added");
}

#[test]
fn inclusion_failures_and_exclusion() {
    let mut i = Inclusion::Idle;
    i.on_event("inclusion started", &json!({"strategy": 2}));
    assert_eq!(i, Inclusion::Including { strategy: "insecure".into() });
    assert!(i.on_event("inclusion stopped", &json!({})));
    assert_eq!(i, Inclusion::Idle);
    i.on_event("inclusion started", &json!({"strategy": 4}));
    i.on_event("inclusion failed", &json!({}));
    assert_eq!(i, Inclusion::Failed { reason: "Inclusion failed".into() });
    let mut low = Inclusion::Idle;
    low.on_event("node added", &json!({"node": {"nodeId": 21}, "result": {"lowSecurity": true, "lowSecurityReason": 5}}));
    assert_eq!(low, Inclusion::Added { node_id: 21, low_security: true, low_security_reason: Some("Wrong DSK PIN".into()) });
    let mut x = Inclusion::Idle;
    assert!(x.on_event("exclusion started", &ev("exclusion_started")));
    assert_eq!(x, Inclusion::Excluding);
    assert!(x.on_event("node removed", &ev("node_removed")));
    assert_eq!(x, Inclusion::Removed { node_id: 20 });
    assert_eq!(inclusion::strategy("s2"), Some(4));
    assert_eq!(inclusion::strategy("s0"), Some(3));
    assert_eq!(inclusion::strategy("insecure"), Some(2));
    assert_eq!(inclusion::strategy("default"), Some(0));
    assert_eq!(inclusion::strategy("bogus"), None);
}

#[test]
fn config_parameters() {
    let n = net();
    let d = &n.nodes[&5];
    let params = config_params(d);
    assert_eq!(params.len(), 3);
    let p9 = params.iter().find(|p| p["parameter"] == 9).unwrap();
    assert_eq!(p9["states"], json!([{"value": 0, "label": "Off"}, {"value": 1, "label": "Previous state"}]));
    assert_eq!(p9["writeable"], true);
    assert_eq!(config_value(d, &json!(1), None).unwrap().label(), "Minimum brightness level");
    assert_eq!(config_value(d, &json!("State after power failure"), None).unwrap().id.key(), "112-0-9");
    assert_eq!(config_value(d, &json!(40), Some(&json!("0x1"))).unwrap().id.key(), "112-0-40-1");
    assert!(config_value(d, &json!(77), None).is_err());
    let z = config_value(d, &json!(9), None).unwrap();
    assert_eq!(config_new_value(z, &json!("Off")).unwrap(), json!(0));
    assert!(config_new_value(z, &json!(5)).is_err(), "out of range");
    assert!(config_new_value(z, &json!("Maybe")).is_err());
}

// ---------------- fake zwave-js-server end to end

type Log = Arc<Mutex<Vec<Value>>>;

struct Fake {
    url: String,
    log: Log,
    push: Arc<Mutex<Option<mpsc::UnboundedSender<Option<Value>>>>>,
}

impl Fake {
    fn send(&self, v: Value) {
        if let Some(tx) = self.push.lock().as_ref() {
            let _ = tx.send(Some(v));
        }
    }
    fn send_fixture(&self, name: &str) {
        self.send(serde_json::from_str::<Value>(EVENTS).unwrap()[name].clone());
    }
    /// Drop the current connection.
    fn kick(&self) {
        if let Some(tx) = self.push.lock().take() {
            let _ = tx.send(None);
        }
    }
    fn commands(&self) -> Vec<Value> {
        self.log.lock().clone()
    }
    fn count(&self, cmd: &str) -> usize {
        self.log.lock().iter().filter(|v| v["command"] == cmd).count()
    }
}

async fn fake_server() -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", l.local_addr().unwrap());
    let log: Log = Arc::new(Mutex::new(vec![]));
    let push: Arc<Mutex<Option<mpsc::UnboundedSender<Option<Value>>>>> = Arc::new(Mutex::new(None));
    let (lg, ps) = (log.clone(), push.clone());
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { return };
            let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else { continue };
            let (tx, mut rx) = mpsc::unbounded_channel::<Option<Value>>();
            *ps.lock() = Some(tx.clone());
            let log = lg.clone();
            tokio::spawn(async move {
                ws.send(Message::text(VERSION)).await.unwrap();
                loop {
                    tokio::select! {
                        out = rx.recv() => match out {
                            Some(Some(v)) => { if ws.send(Message::text(v.to_string())).await.is_err() { return; } }
                            _ => { let _ = ws.close(None).await; return; }
                        },
                        m = ws.next() => {
                            let Some(Ok(Message::Text(t))) = m else { return };
                            let v: Value = serde_json::from_str(&t).unwrap();
                            log.lock().push(v.clone());
                            let id = v["messageId"].clone();
                            let ok = |r: Value| json!({"type": "result", "success": true, "messageId": id, "result": r});
                            let ev = |name: &str| serde_json::from_str::<Value>(EVENTS).unwrap()[name].clone();
                            let mut after: Vec<Value> = vec![];
                            let reply = match v["command"].as_str().unwrap_or("") {
                                "start_listening" => {
                                    let mut d: Value = serde_json::from_str(DUMP).unwrap();
                                    d["messageId"] = id.clone();
                                    d
                                }
                                "node.set_value" => {
                                    if v["value"] == json!(42) {
                                        json!({"type": "result", "success": false, "messageId": id, "errorCode": "zwave_error", "zwaveErrorMessage": "Value out of range"})
                                    } else {
                                        ok(json!({"result": {"status": 255}}))
                                    }
                                }
                                "node.ping" => ok(json!({"responded": true})),
                                "endpoint.invoke_cc_api" => ok(json!({"response": {"level": 99}})),
                                "controller.begin_inclusion" => {
                                    after = vec![ev("inclusion_started"), ev("node_found"), ev("grant")];
                                    ok(json!({"success": true}))
                                }
                                "controller.grant_security_classes" => {
                                    after = vec![ev("dsk")];
                                    ok(json!({}))
                                }
                                "controller.validate_dsk_and_enter_pin" => {
                                    after = vec![ev("node_added"), ev("inclusion_stopped"), ev("node_ready")];
                                    ok(json!({}))
                                }
                                "controller.begin_exclusion" => {
                                    // As on a real stick: exclusion starts, then the device's button removes it.
                                    after = vec![ev("exclusion_started"), ev("node_removed")];
                                    ok(json!({"success": true}))
                                }
                                "controller.begin_rebuilding_routes" => {
                                    after = vec![ev("rebuild_progress")];
                                    ok(json!({"success": true}))
                                }
                                "controller.remove_failed_node" => {
                                    after = vec![json!({"type": "event", "event": {"source": "controller", "event": "node removed", "node": {"nodeId": 16}, "reason": 5}})];
                                    ok(json!({}))
                                }
                                _ => ok(json!({})),
                            };
                            if ws.send(Message::text(reply.to_string())).await.is_err() { return; }
                            for a in after {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                let _ = tx.send(Some(a));
                            }
                        }
                    }
                }
            });
        }
    });
    Fake { url, log, push }
}

fn entry(url: &str) -> ConfigEntry {
    ConfigEntry { entry_id: "zw1".into(), domain: DOMAIN.into(), title: "Z-Wave".into(), options: data(json!({ "url": url })), enabled: true }
}

async fn hub_with(e: &ConfigEntry) -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    hub.storage.set(&format!("config_entries/{}", e.entry_id), e).unwrap();
    (hub, d)
}

async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not met");
}

fn eid(hub: &Arc<Hub>, uid: &str) -> String {
    hub.registry.entity_by_unique_id(DOMAIN, uid).unwrap_or_else(|| panic!("no entity {uid}")).entity_id
}

fn state(hub: &Arc<Hub>, id: &str) -> String {
    hub.states.get(id).map(|s| s.state).unwrap_or_default()
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, entity: Option<&str>, d: Value) -> Result<Value> {
    let t = entity.map(|e| Target::entities([e])).unwrap_or_default();
    hub.call_service(domain, service, t, data(d), Context::new()).await.map(|r| r.response)
}

#[tokio::test]
async fn end_to_end_with_fake_server() {
    let fake = fake_server().await;
    let e = entry(&fake.url);
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    ZwaveJs.setup(&mut ctx).await.unwrap();
    // First setup stored the home id.
    let stored: ConfigEntry = hub.storage.get("config_entries/zw1").unwrap().unwrap();
    assert_eq!(stored.options["home_id"], json!(HOME.to_string()));
    let light = format!("{HOME}.5.38-0-currentValue.light");
    wait_for(|| hub.registry.entity_by_unique_id(DOMAIN, &light).is_some()).await;
    let light = eid(&hub, &light);
    assert_eq!(light, "light.hall_dimmer");
    assert_eq!(state(&hub, &light), "off");
    // Negotiated schema + start_listening.
    let init = fake.commands().into_iter().find(|v| v["command"] == "initialize").unwrap();
    assert_eq!(init["schemaVersion"], json!(MAX_SCHEMA));
    assert_eq!(fake.count("start_listening"), 1);
    // Device registry.
    let dev = hub.registry.device(&format!("zwave_js_{HOME}_5")).unwrap();
    assert_eq!((dev.manufacturer.as_deref(), dev.model.as_deref(), dev.sw_version.as_deref()), (Some("Fibargroup"), Some("Dimmer 2 (FGD212)"), Some("3.5")));
    assert_eq!(hub.registry.area(dev.area_id.as_deref().unwrap()).unwrap().name, "Hallway");
    // Dead node → unavailable; asleep node stays available.
    let blind = eid(&hub, &format!("{HOME}.16.38-0-currentValue.cover"));
    assert_eq!(state(&hub, &blind), STATE_UNAVAILABLE);
    let temp = eid(&hub, &format!("{HOME}.7.49-0-Air temperature.sensor"));
    assert_eq!(state(&hub, &temp), "21.4");

    // Entity service → node.set_value.
    call(&hub, "light", "turn_on", Some(&light), json!({"brightness": 255})).await.unwrap();
    let sv = fake.commands().into_iter().rfind(|v| v["command"] == "node.set_value").unwrap();
    assert_eq!(sv["nodeId"], 5);
    assert_eq!(sv["valueId"], json!({"commandClass": 38, "endpoint": 0, "property": "targetValue"}));
    assert_eq!(sv["value"], 99);
    // Device reports back.
    fake.send_fixture("dimmer_on");
    wait_for(|| state(&hub, &light) == "on").await;
    assert_eq!(hub.states.get(&light).unwrap().attributes["brightness"], json!(129));
    fake.send_fixture("dimmer_dead");
    wait_for(|| state(&hub, &light) == STATE_UNAVAILABLE).await;
    fake.send_fixture("dimmer_alive");
    wait_for(|| state(&hub, &light) == "on").await;

    // Central scene → bus event.
    let mut rx = hub.bus.subscribe();
    fake.send_fixture("scene");
    let got = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = rx.recv().await.unwrap();
            if e.event_type == EVENT_VALUE_NOTIFICATION {
                return e.data.clone();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got["node_id"], 5);
    assert_eq!(got["property_key"], "001");
    assert_eq!(got["value"], "KeyPressed2x");
    assert_eq!(got["value_raw"], 3);
    assert_eq!(got["device_id"], format!("zwave_js_{HOME}_5"));
    fake.send_fixture("entry_control");
    let got = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = rx.recv().await.unwrap();
            if e.event_type == EVENT_NOTIFICATION {
                return e.data.clone();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!((got["node_id"].clone(), got["event_label"].clone(), got["parameters"]["userId"].clone()), (json!(9), json!("Keypad lock operation"), json!(1)));

    // New value → new entity.
    fake.send_fixture("value_added");
    wait_for(|| hub.registry.entity_by_unique_id(DOMAIN, &format!("{HOME}.7.49-0-Dew point.sensor")).is_some()).await;

    // Domain services.
    call(&hub, DOMAIN, "set_config_parameter", Some(&light), json!({"parameter": 9, "value": "Off"})).await.unwrap();
    let sv = fake.commands().into_iter().rfind(|v| v["command"] == "node.set_value").unwrap();
    assert_eq!((sv["valueId"].clone(), sv["value"].clone()), (json!({"commandClass": 112, "endpoint": 0, "property": 9}), json!(0)));
    let e = call(&hub, DOMAIN, "set_config_parameter", None, json!({"node_id": 5, "parameter": 1, "value": 42})).await.unwrap_err().to_string();
    assert!(e.contains("out of range"), "{e}");
    let pong = call(&hub, DOMAIN, "ping", None, json!({"node_id": [5, 9]})).await.unwrap();
    assert_eq!(pong, json!({"5": true, "9": true}));
    call(&hub, DOMAIN, "refresh_value", Some(&temp), json!({})).await.unwrap();
    let poll = fake.commands().into_iter().rfind(|v| v["command"] == "node.poll_value").unwrap();
    assert_eq!(poll["valueId"]["property"], "Air temperature");
    call(&hub, DOMAIN, "refresh_value", Some(&temp), json!({"refresh_all_values": true})).await.unwrap();
    assert_eq!(fake.count("node.refresh_values"), 1);
    call(&hub, DOMAIN, "set_value", None, json!({"node_id": 14, "command_class": 38, "property": "targetValue", "value": 10})).await.unwrap();
    let sv = fake.commands().into_iter().rfind(|v| v["command"] == "node.set_value").unwrap();
    assert_eq!((sv["nodeId"].clone(), sv["value"].clone()), (json!(14), json!(10)));
    let bulb = eid(&hub, &format!("{HOME}.14.38-0-currentValue.light"));
    call(
        &hub,
        DOMAIN,
        "multicast_set_value",
        None,
        json!({"entity_id": [light.clone(), bulb.clone()], "command_class": 38, "property": "targetValue", "value": 0}),
    )
    .await
    .unwrap();
    // Re-interview: values vanish while the node is not ready → entity kept (unavailable), pruned once ready.
    let node_ev = |event: &str, args: Value| json!({"type": "event", "event": {"source": "node", "event": event, "nodeId": 14, "args": args}});
    fake.send(node_ev("interview started", json!({})));
    fake.send(node_ev("value removed", json!({"commandClass": 38, "endpoint": 0, "property": "currentValue"})));
    wait_for(|| state(&hub, &bulb) == STATE_UNAVAILABLE).await;
    assert!(hub.registry.entity(&bulb).is_some());
    fake.send(node_ev("ready", json!({})));
    wait_for(|| hub.registry.entity(&bulb).is_none()).await;
    let mc = fake.commands().into_iter().rfind(|v| v["command"] == "multicast_group.set_value").unwrap();
    assert_eq!(mc["nodeIDs"], json!([5, 14]));
    call(&hub, DOMAIN, "multicast_set_value", None, json!({"broadcast": true, "command_class": 37, "property": "targetValue", "value": false})).await.unwrap();
    assert_eq!(fake.count("broadcast_node.set_value"), 1);
    let r = call(&hub, DOMAIN, "invoke_cc_api", Some(&light), json!({"command_class": 38, "method_name": "get", "parameters": []})).await.unwrap();
    assert_eq!(r, json!({"level": 99}));
    let inv = fake.commands().into_iter().rfind(|v| v["command"] == "endpoint.invoke_cc_api").unwrap();
    assert_eq!((inv["nodeId"].clone(), inv["commandClass"].clone(), inv["methodName"].clone()), (json!(5), json!(38), json!("get")));
    assert!(call(&hub, DOMAIN, "ping", Some("sun.sun"), json!({})).await.is_err());

    // Panel: overview.
    let p = panel(&hub, "zw1", "", json!({})).await.unwrap();
    assert_eq!(p["connected"], true);
    assert_eq!(p["controller"]["home_id"], format!("{HOME:08x}"));
    assert_eq!(p["server"]["schema"], MAX_SCHEMA);
    let n5 = p["nodes"].as_array().unwrap().iter().find(|n| n["node_id"] == 5).unwrap().clone();
    assert_eq!((n5["status"].clone(), n5["security"].clone(), n5["interview_stage"].clone()), (json!("alive"), json!("S2 Authenticated"), json!("Complete")));
    assert!(n5["entities"].as_array().unwrap().contains(&json!(light)));
    let cfg = panel(&hub, "zw1", "get_config", json!({"node_id": 5})).await.unwrap();
    assert_eq!(cfg["params"].as_array().unwrap().len(), 3);
    panel(&hub, "zw1", "set_config", json!({"node_id": 5, "parameter": 1, "value": 10})).await.unwrap();
    assert_eq!(fake.commands().into_iter().rfind(|v| v["command"] == "node.set_value").unwrap()["valueId"]["property"], 1);
    assert!(panel(&hub, "nope", "", json!({})).await.is_err());

    // S2 inclusion through the panel.
    let r = panel(&hub, "zw1", "begin_inclusion", json!({"strategy": "default"})).await.unwrap();
    assert_eq!(r["state"], "including");
    assert_eq!(fake.commands().into_iter().rfind(|v| v["command"] == "controller.begin_inclusion").unwrap()["options"], json!({"strategy": 0}));
    let incl = |hub: &Arc<Hub>| runtime(hub, "zw1").unwrap().inner.lock().inclusion.clone();
    wait_for(|| matches!(incl(&hub), Inclusion::GrantSecurityClasses { .. })).await;
    assert!(panel(&hub, "zw1", "grant_security_classes", json!({"security_classes": [2]})).await.is_err());
    panel(&hub, "zw1", "grant_security_classes", json!({"security_classes": [0, 1], "client_side_auth": false})).await.unwrap();
    assert_eq!(
        fake.commands().into_iter().rfind(|v| v["command"] == "controller.grant_security_classes").unwrap()["inclusionGrant"],
        json!({"securityClasses": [0, 1], "clientSideAuth": false})
    );
    wait_for(|| matches!(incl(&hub), Inclusion::ValidateDsk { .. })).await;
    assert!(panel(&hub, "zw1", "validate_dsk", json!({"pin": "123"})).await.is_err());
    panel(&hub, "zw1", "validate_dsk", json!({"pin": "10945"})).await.unwrap();
    assert_eq!(fake.commands().into_iter().rfind(|v| v["command"] == "controller.validate_dsk_and_enter_pin").unwrap()["pin"], "10945");
    wait_for(|| matches!(incl(&hub), Inclusion::Added { node_id: 20, .. })).await;
    let sw = format!("{HOME}.20.37-0-currentValue.switch");
    wait_for(|| hub.registry.entity_by_unique_id(DOMAIN, &sw).is_some()).await;
    let sw = eid(&hub, &sw);
    wait_for(|| state(&hub, &sw) == "on").await;
    assert_eq!(hub.registry.device(&format!("zwave_js_{HOME}_20")).unwrap().model.as_deref(), Some("Power Switch (ZEN15)"));
    panel(&hub, "zw1", "reset_inclusion", json!({})).await.unwrap();
    assert_eq!(incl(&hub), Inclusion::Idle);

    // Exclusion removes the node and its entities.
    panel(&hub, "zw1", "begin_exclusion", json!({})).await.unwrap();
    wait_for(|| matches!(incl(&hub), Inclusion::Removed { node_id: 20 })).await;
    wait_for(|| hub.states.get(&sw).is_none()).await;
    assert!(hub.registry.entity(&sw).is_none());

    // Route rebuild (schema ≥ 32 uses the new command names) and remove failed node.
    panel(&hub, "zw1", "heal_network", json!({})).await.unwrap();
    assert_eq!(fake.count("controller.begin_rebuilding_routes"), 1);
    wait_for(|| panel_heal(&hub).get(&5).map(String::as_str) == Some("done")).await;
    panel(&hub, "zw1", "remove_failed_node", json!({"node_id": 16})).await.unwrap();
    assert!(hub.states.get(&blind).is_none());
    assert!(panel(&hub, "zw1", "bogus", json!({})).await.is_err());

    // Server goes away → everything unavailable, then it comes back by itself.
    fake.kick();
    wait_for(|| state(&hub, &light) == STATE_UNAVAILABLE).await;
    assert_eq!(state(&hub, &temp), STATE_UNAVAILABLE);
    assert!(call(&hub, "light", "turn_off", Some(&light), json!({})).await.is_err());
    let p = panel(&hub, "zw1", "", json!({})).await.unwrap();
    assert_eq!(p["connected"], false);
    assert!(p["error"].is_string());
    panel(&hub, "zw1", "reconnect", json!({})).await.unwrap();
    for _ in 0..200 {
        if fake.count("start_listening") >= 2 && state(&hub, &light) == "off" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(fake.count("start_listening"), 2);
    wait_for(|| state(&hub, &temp) == "21.4").await;
}

fn panel_heal(hub: &Arc<Hub>) -> BTreeMap<u32, String> {
    runtime(hub, "zw1").unwrap().inner.lock().heal_progress.clone()
}

#[tokio::test]
async fn setup_requires_a_reachable_server_once() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let e = entry(&format!("ws://127.0.0.1:{port}"));
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e.clone());
    let err = ZwaveJs.setup(&mut ctx).await.unwrap_err().to_string();
    assert!(err.contains("cannot connect to zwave-js-server"), "{err}");
    // A known network loads with the server down: entities wait unavailable, no error.
    let mut e2 = e;
    e2.options.insert("home_id".into(), json!(HOME.to_string()));
    let (hub, _d) = hub_with(&e2).await;
    let mut ctx = SetupCtx::new(hub.clone(), e2);
    ZwaveJs.setup(&mut ctx).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let p = panel(&hub, "zw1", "", json!({})).await.unwrap();
    assert_eq!(p["connected"], false);
    assert!(p["error"].as_str().unwrap().contains("io"), "{p}");
    assert!(ZwaveJs.setup(&mut SetupCtx::new(hub.clone(), ConfigEntry { options: data(json!({"url": "ftp://x"})), ..entry("") })).await.is_err());
}

#[test]
fn discovery_matcher() {
    let m = ZwaveJs.discovery();
    let rec = crate::discovery::matchers::MdnsRecord {
        service_type: "_zwave-js-server._tcp.local.".into(),
        instance: "zwave-js-server".into(),
        hostname: "pi.local.".into(),
        host: "192.168.1.20".into(),
        port: 3000,
        txt: [("homeid".to_owned(), "3245146787".to_owned())].into_iter().collect(),
    };
    let owners = vec![(crate::discovery::Owner { domain: DOMAIN.into(), name: "Z-Wave".into(), kind: "builtin" }, m)];
    let found = crate::discovery::matchers::match_mdns(&owners, &rec);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].unique_id, "3245146787");
    assert_eq!(found[0].options["url"], "ws://192.168.1.20:3000");
}
