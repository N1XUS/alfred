use super::mapping::{self as map, BinKind, Cmd, MKind, SensorKind};
use super::model::*;
use super::*;
use crate::core::Target;
use crate::integrations::ConfigEntry;
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const INFO: &str = include_str!("fixtures/server_info.json");
const NODES: &str = include_str!("fixtures/start_listening.json");
const EVENTS: &str = include_str!("fixtures/events.json");
const FABRIC: &str = "9C41560AB5F89806";

fn nodes() -> BTreeMap<u64, MNode> {
    let v: Value = serde_json::from_str(NODES).unwrap();
    v["result"].as_array().unwrap().iter().map(|n| MNode::from_json(n).unwrap()).map(|n| (n.node_id, n)).collect()
}

fn ev(name: &str) -> Value {
    serde_json::from_str::<Value>(EVENTS).unwrap()[name].clone()
}

fn data(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn spec(n: &MNode, domain: &str, key: &str) -> MSpec {
    map::discover(n)
        .into_iter()
        .find(|s| s.domain == domain && s.key == key)
        .unwrap_or_else(|| panic!("{domain} {key} in {:?}", map::discover(n).iter().map(|s| (&s.key, s.domain)).collect::<Vec<_>>()))
}

fn dev(cmd: &Cmd) -> (&'static str, Value) {
    match cmd {
        Cmd::Device { command, payload, .. } => (command, payload.clone()),
        other => panic!("{other:?}"),
    }
}

// ---------------- protocol

#[test]
fn framing_and_results() {
    let p = MatterProto;
    assert_eq!(p.request("3", "remove_node", args([("node_id", json!(4))])), json!({"message_id": "3", "command": "remove_node", "args": {"node_id": 4}}));
    assert_eq!(p.classify(json!({"message_id": "3", "result": null})), Incoming::Result { id: "3".into(), result: Ok(Value::Null) });
    assert_eq!(
        p.classify(json!({"message_id": "4", "error_code": 1, "details": "Commission with code failed for node 9"})),
        Incoming::Result { id: "4".into(), result: Err("commissioning failed: Commission with code failed for node 9".into()) }
    );
    assert_eq!(p.classify(json!({"message_id": "5", "error_code": 5})), Incoming::Result { id: "5".into(), result: Err("node does not exist".into()) });
    assert!(matches!(p.classify(ev("light_off")), Incoming::Event(_)));
    assert!(matches!(p.classify(serde_json::from_str(INFO).unwrap()), Incoming::Other(_)));
}

#[test]
fn server_info_versions() {
    let info: Value = serde_json::from_str(INFO).unwrap();
    assert!(check_server_info(&info).is_ok());
    assert!(check_server_info(&json!({"schema_version": 3, "min_supported_schema_version": 1})).unwrap_err().to_string().contains("too old"));
    assert!(check_server_info(&json!({"schema_version": 14, "min_supported_schema_version": 12})).unwrap_err().to_string().contains("update Alfred"));
    assert!(check_server_info(&json!({"type": "version"})).is_err());
}

#[test]
fn setup_codes() {
    assert_eq!(clean_code("3497-011-2332").unwrap(), "34970112332");
    assert_eq!(clean_code(" MT:Y.K90AFN00KA0648G00 ").unwrap(), "MT:Y.K90AFN00KA0648G00");
    assert_eq!(clean_code("749701123365521327694").unwrap().len(), 21);
    assert!(clean_code("1234").is_err());
    assert!(clean_code("MT:x").is_err());
    assert!(clean_code("3497-011-233a").is_err());
}

// ---------------- model + mapping

#[test]
fn parses_nodes() {
    let n = nodes();
    assert_eq!(n.len(), 5);
    let light = &n[&1];
    assert_eq!(light.name(), "Desk lamp");
    assert_eq!(light.vendor().as_deref(), Some("Signify"));
    assert_eq!(light.product().as_deref(), Some("Hue color lamp"));
    assert_eq!(light.device_types(1), vec![DT_EXTENDED_COLOR_LIGHT]);
    assert_eq!(light.network_type(), Some("wifi"));
    assert_eq!(n[&2].name(), "Eve Energy", "empty label → product name");
    let c = &n[&3];
    assert_eq!(c.network_type(), Some("thread"));
    assert_eq!(c.thread_role(), Some("sleepy end device"));
    assert_eq!(n[&5].bridged_root(2), Some(2));
    assert_eq!(n[&5].bridged_root(1), None);
    assert_eq!(parse_path("1/768/16394"), Some((1, 768, 16394)));
    assert_eq!(parse_path("1/2"), None);
}

#[test]
fn maps_extended_color_light() {
    let n = nodes();
    let l = &n[&1];
    let specs = map::discover(l);
    assert_eq!(specs.len(), 1, "{specs:?}");
    let s = &specs[0];
    assert_eq!((s.domain, &s.kind, s.name.as_str()), ("light", &MKind::Light, "Desk lamp"));
    let (st, a) = map::render(l, s);
    assert_eq!(st, "on");
    assert_eq!(a["brightness"], json!(128));
    assert_eq!(a["supported_color_modes"], json!(["hs", "xy", "color_temp"]));
    assert_eq!(a["color_mode"], "hs");
    assert_eq!(a["hs_color"], json!([59.5, 78.7]));
    assert_eq!((a["min_color_temp_kelvin"].clone(), a["max_color_temp_kelvin"].clone()), (json!(2000), json!(6536)));
    let on = map::command(l, s, "turn_on", &data(json!({"brightness": 255, "hs_color": [180, 50], "transition": 1}))).unwrap();
    assert_eq!(dev(&on[0]), ("MoveToHueAndSaturation", json!({"hue": 127, "saturation": 127, "transitionTime": 10, "optionsMask": 0, "optionsOverride": 0})));
    assert_eq!(dev(&on[1]), ("MoveToLevelWithOnOff", json!({"level": 254, "transitionTime": 10, "optionsMask": 0, "optionsOverride": 0})));
    let ct = map::command(l, s, "turn_on", &data(json!({"color_temp_kelvin": 2700}))).unwrap();
    assert_eq!(dev(&ct[0]).1["colorTemperatureMireds"], json!(370));
    assert_eq!(dev(&ct[1]), ("On", json!({})));
    let xy = map::command(l, s, "turn_on", &data(json!({"xy_color": [0.3, 0.3]}))).unwrap();
    assert_eq!(dev(&xy[0]).1["colorX"], json!(19661));
    assert_eq!(dev(&map::command(l, s, "turn_off", &Map::new()).unwrap()[0]), ("Off", json!({})));
    let (cmd, a) = on[0].to_request(1);
    assert_eq!(cmd, "device_command");
    assert_eq!((a["endpoint_id"].clone(), a["cluster_id"].clone(), a["command_name"].clone()), (json!(1), json!(768), json!("MoveToHueAndSaturation")));
    // XY / CT color modes render.
    let mut l2 = l.clone();
    l2.set_attr("1/768/8", json!(2));
    assert_eq!(map::render(&l2, s).1["color_temp_kelvin"], json!(2732));
    l2.set_attr("1/768/8", json!(1));
    assert_eq!(map::render(&l2, s).1["xy_color"], json!([0.4576, 0.3288]));
    l2.set_attr("1/6/0", json!(false));
    assert_eq!(map::render(&l2, s).0, "off");
}

#[test]
fn light_command_shared_parser() {
    // Gained via LightCmd: color_temp mireds, float rgb, brightness steps.
    let n = nodes();
    let l = &n[&1];
    let s = &map::discover(l)[0];
    let ct = map::command(l, s, "turn_on", &data(json!({"color_temp": 250}))).unwrap();
    assert_eq!(dev(&ct[0]).1["colorTemperatureMireds"], json!(250));
    let rgb = map::command(l, s, "turn_on", &data(json!({"rgb_color": [0.0, 255.0, 0.0]}))).unwrap();
    assert_eq!(dev(&rgb[0]).1["hue"], json!(85));
    // Current brightness 128 (+10 → 138 → level 137).
    let step = map::command(l, s, "turn_on", &data(json!({"brightness_step": 10}))).unwrap();
    assert_eq!(dev(&step[0]), ("MoveToLevelWithOnOff", json!({"level": 137, "transitionTime": 0, "optionsMask": 0, "optionsOverride": 0})));
    let off = map::command(l, s, "turn_on", &data(json!({"brightness_step_pct": -100}))).unwrap();
    assert_eq!(dev(&off[0]), ("Off", json!({})));
}

#[test]
fn maps_plug_with_energy() {
    let n = nodes();
    let p = &n[&2];
    let sw = spec(p, "switch", "1-switch");
    assert_eq!(sw.kind, MKind::Switch { outlet: true });
    let (st, a) = map::render(p, &sw);
    assert_eq!((st.as_str(), &a["device_class"]), ("off", &json!("outlet")));
    let power = spec(p, "sensor", "1-power");
    let (st, a) = map::render(p, &power);
    assert_eq!((st.as_str(), &a["unit_of_measurement"], &a["state_class"]), ("117.5", &json!("W"), &json!("measurement")));
    assert_eq!(map::render(p, &spec(p, "sensor", "1-voltage")).0, "230.1");
    assert_eq!(map::render(p, &spec(p, "sensor", "1-current")).0, "0.512");
    let energy = spec(p, "sensor", "1-energy");
    let (st, a) = map::render(p, &energy);
    assert_eq!(
        (st.as_str(), &a["device_class"], &a["unit_of_measurement"], &a["state_class"]),
        ("12.346", &json!("energy"), &json!("kWh"), &json!("total_increasing"))
    );
    assert_eq!(dev(&map::command(p, &sw, "turn_on", &Map::new()).unwrap()[0]), ("On", json!({})));
}

#[test]
fn maps_contact_sensor_and_battery() {
    let n = nodes();
    let c = &n[&3];
    let b = spec(c, "binary_sensor", "1-boolean");
    assert_eq!(b.kind, MKind::Binary(BinKind::Contact));
    assert_eq!(b.name, "Back door Contact");
    let (st, a) = map::render(c, &b);
    assert_eq!((st.as_str(), &a["device_class"]), ("off", &json!("door")), "StateValue true = closed");
    let mut c2 = c.clone();
    let e = ev("contact_open");
    c2.set_attr(e["data"][1].as_str().unwrap(), e["data"][2].clone());
    assert_eq!(map::render(&c2, &b).0, "on");
    let bat = spec(c, "sensor", "0-battery");
    assert_eq!(bat.kind, MKind::Sensor(SensorKind::Battery));
    let (st, a) = map::render(c, &bat);
    assert_eq!((st.as_str(), &a["entity_category"]), ("83", &json!("diagnostic")));
}

#[test]
fn maps_thermostat() {
    let n = nodes();
    let t = &n[&4];
    let c = spec(t, "climate", "1-climate");
    let (st, a) = map::render(t, &c);
    assert_eq!(st, "heat");
    assert_eq!(a["hvac_modes"], json!(["off", "heat", "cool", "heat_cool"]));
    assert_eq!((a["current_temperature"].clone(), a["temperature"].clone(), a["hvac_action"].clone()), (json!(20.5), json!(20.0), json!("heating")));
    assert_eq!((a["min_temp"].clone(), a["max_temp"].clone()), (json!(7.0), json!(30.0)));
    // Its humidity sensor is separate; no duplicate temperature sensor.
    assert!(map::discover(t).iter().any(|s| s.key == "1-humidity"));
    assert!(!map::discover(t).iter().any(|s| s.key == "1-temperature"));
    assert_eq!(map::render(t, &spec(t, "sensor", "1-humidity")).0, "45.1");
    let set = map::command(t, &c, "set_temperature", &data(json!({"temperature": 21.5}))).unwrap();
    assert_eq!(set, vec![Cmd::Write { path: "1/513/18".into(), value: json!(2150) }]);
    let cool = map::command(t, &c, "set_hvac_mode", &data(json!({"hvac_mode": "cool"}))).unwrap();
    assert_eq!(cool, vec![Cmd::Write { path: "1/513/28".into(), value: json!(3) }]);
    let range = map::command(t, &c, "set_temperature", &data(json!({"target_temp_low": 19, "target_temp_high": 25}))).unwrap();
    assert_eq!(range, vec![Cmd::Write { path: "1/513/18".into(), value: json!(1900) }, Cmd::Write { path: "1/513/17".into(), value: json!(2500) }]);
    assert!(map::command(t, &c, "set_hvac_mode", &data(json!({"hvac_mode": "dry"}))).is_err());
    let (cmd, a) = set[0].to_request(4);
    assert_eq!((cmd, a["attribute_path"].clone(), a["value"].clone()), ("write_attribute", json!("1/513/18"), json!(2150)));
}

#[test]
fn maps_bridged_endpoint() {
    let n = nodes();
    let b = &n[&5];
    let specs = map::discover(b);
    assert_eq!(specs.len(), 1, "{specs:?}");
    assert_eq!((specs[0].bridged, specs[0].name.as_str()), (Some(2), "Garage temperature Temperature"));
    assert_eq!(map::render(b, &specs[0]).0, "8.1");
}

fn synthetic(attrs: Value) -> MNode {
    MNode::from_json(&json!({"node_id": 9, "available": true, "attributes": attrs})).unwrap()
}

#[test]
fn maps_cover_lock_fan_occupancy_and_leak() {
    let cov = synthetic(json!({"1/29/0": [{"0": 514, "1": 1}], "1/258/0": 0, "1/258/10": 0, "1/258/14": 2500, "1/258/65532": 5}));
    let s = spec(&cov, "cover", "1-cover");
    let (st, a) = map::render(&cov, &s);
    assert_eq!((st.as_str(), &a["current_position"], &a["supported_features"]), ("open", &json!(75), &json!(15)));
    assert_eq!(
        dev(&map::command(&cov, &s, "set_cover_position", &data(json!({"position": 30}))).unwrap()[0]),
        ("GoToLiftPercentage", json!({"liftPercent100thsValue": 7000}))
    );
    assert_eq!(dev(&map::command(&cov, &s, "stop_cover", &Map::new()).unwrap()[0]).0, "StopMotion");
    let mut moving = cov.clone();
    moving.set_attr("1/258/10", json!(2));
    assert_eq!(map::render(&moving, &s).0, "closing");

    let lock = synthetic(json!({"1/29/0": [{"0": 10, "1": 1}], "1/257/0": 1, "1/257/1": 0, "1/257/2": true}));
    let l = spec(&lock, "lock", "1-lock");
    assert_eq!(map::render(&lock, &l).0, "locked");
    match &map::command(&lock, &l, "unlock", &data(json!({"code": "1234"}))).unwrap()[0] {
        Cmd::Device { command, payload, timed_ms, .. } => {
            assert_eq!((*command, timed_ms), ("UnlockDoor", &Some(1000)));
            assert_eq!(payload["pinCode"], "MTIzNA==");
        }
        o => panic!("{o:?}"),
    }

    let fan = synthetic(json!({"1/29/0": [{"0": 43, "1": 1}], "1/514/0": 2, "1/514/1": 2, "1/514/2": 66, "1/514/3": 66, "1/6/0": true}));
    let specs = map::discover(&fan);
    assert_eq!(specs.len(), 1, "OnOff on a fan endpoint is not a separate switch: {specs:?}");
    let f = &specs[0];
    let (st, a) = map::render(&fan, f);
    assert_eq!((st.as_str(), &a["percentage"]), ("on", &json!(66)));
    assert_eq!(
        map::command(&fan, f, "set_percentage", &data(json!({"percentage": 40}))).unwrap(),
        vec![Cmd::Write { path: "1/514/2".into(), value: json!(40) }]
    );
    assert_eq!(map::command(&fan, f, "turn_off", &Map::new()).unwrap(), vec![Cmd::Write { path: "1/514/0".into(), value: json!(0) }]);

    let occ = synthetic(json!({"1/29/0": [{"0": 263, "1": 1}], "1/1030/0": 1, "1/1024/0": 30001}));
    let o = spec(&occ, "binary_sensor", "1-occupancy");
    assert_eq!(map::render(&occ, &o).1["device_class"], "occupancy");
    assert_eq!(map::render(&occ, &o).0, "on");
    assert_eq!(map::render(&occ, &spec(&occ, "sensor", "1-illuminance")).0, "1000");

    let leak = synthetic(json!({"1/29/0": [{"0": 67, "1": 1}], "1/69/0": true}));
    let lk = spec(&leak, "binary_sensor", "1-boolean");
    assert_eq!(lk.kind, MKind::Binary(BinKind::Leak));
    assert_eq!((map::render(&leak, &lk).0.as_str(), map::render(&leak, &lk).1["device_class"].clone()), ("on", json!("moisture")));

    let dimplug = synthetic(json!({"1/29/0": [{"0": 267, "1": 1}], "1/6/0": true, "1/8/0": 100}));
    assert_eq!(map::discover(&dimplug)[0].domain, "switch");
    let onoff_light = synthetic(json!({"1/29/0": [{"0": 256, "1": 1}], "1/6/0": true}));
    let ol = &map::discover(&onoff_light)[0];
    assert_eq!(ol.domain, "light");
    assert_eq!(map::render(&onoff_light, ol).1["supported_color_modes"], json!(["onoff"]));
    assert_eq!(map::switch_event_name(6), Some("multi_press_complete"));
}

// ---------------- fake python-matter-server end to end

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
    fn kick(&self) {
        if let Some(tx) = self.push.lock().take() {
            let _ = tx.send(None);
        }
    }
    fn last(&self, cmd: &str) -> Value {
        self.log.lock().iter().rfind(|v| v["command"] == cmd).cloned().unwrap_or_else(|| panic!("no {cmd}"))
    }
    fn count(&self, cmd: &str) -> usize {
        self.log.lock().iter().filter(|v| v["command"] == cmd).count()
    }
}

fn new_node(id: u64) -> Value {
    json!({"node_id": id, "available": true, "is_bridge": false, "date_commissioned": "2026-12-06T10:00:00", "last_interview": "2026-12-06T10:00:00",
        "attributes": {"0/40/1": "Nanoleaf", "0/40/3": "Essentials Bulb", "0/40/5": "", "0/40/10": "4.1.3", "0/29/0": [{"0": 22, "1": 1}], "1/29/0": [{"0": 257, "1": 1}], "1/6/0": false, "1/8/0": 200}})
}

async fn fake_server() -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", l.local_addr().unwrap());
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
                ws.send(Message::text(INFO)).await.unwrap();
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
                            let id = v["message_id"].clone();
                            let ok = |r: Value| json!({"message_id": id, "result": r});
                            let mut after = vec![];
                            let reply = match v["command"].as_str().unwrap_or("") {
                                "start_listening" => {
                                    let mut d: Value = serde_json::from_str(NODES).unwrap();
                                    d["message_id"] = id.clone();
                                    d
                                }
                                "commission_with_code" => {
                                    if v["args"]["code"] == "00000000000" {
                                        json!({"message_id": id, "error_code": 1, "details": "Commission with code failed"})
                                    } else {
                                        after.push(json!({"event": "node_added", "data": new_node(6)}));
                                        ok(new_node(6))
                                    }
                                }
                                "open_commissioning_window" => ok(serde_json::from_str::<Value>(EVENTS).unwrap()["share"].clone()),
                                "remove_node" => {
                                    after.push(json!({"event": "node_removed", "data": v["args"]["node_id"]}));
                                    ok(Value::Null)
                                }
                                "ping_node" => ok(json!({"fe80::1": true})),
                                _ => ok(Value::Null),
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
    ConfigEntry { entry_id: "mt1".into(), domain: DOMAIN.into(), title: "Matter".into(), options: data(json!({ "url": url })), enabled: true }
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

fn eid(hub: &Arc<Hub>, key: &str) -> String {
    let uid = format!("{FABRIC}-{key}");
    hub.registry.entity_by_unique_id(DOMAIN, &uid).unwrap_or_else(|| panic!("no entity {uid}")).entity_id
}

fn state(hub: &Arc<Hub>, id: &str) -> String {
    hub.states.get(id).map(|s| s.state).unwrap_or_default()
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, entity: &str, d: Value) -> Result<Value> {
    hub.call_service(domain, service, Target::entities([entity]), data(d), Context::new()).await.map(|r| r.response)
}

#[tokio::test]
async fn end_to_end_with_fake_server() {
    let fake = fake_server().await;
    let e = entry(&fake.url);
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    Matter.setup(&mut ctx).await.unwrap();
    wait_for(|| hub.registry.entity_by_unique_id(DOMAIN, &format!("{FABRIC}-0000000000000001-1-light")).is_some()).await;
    let light = eid(&hub, "0000000000000001-1-light");
    assert_eq!(light, "light.desk_lamp");
    assert_eq!(state(&hub, &light), "on");
    let stored: ConfigEntry = hub.storage.get("config_entries/mt1").unwrap().unwrap();
    assert_eq!(stored.options["fabric_id"], FABRIC);
    let d = hub.registry.device(&device_id(FABRIC, 1, None)).unwrap();
    assert_eq!((d.manufacturer.as_deref(), d.model.as_deref(), d.sw_version.as_deref()), (Some("Signify"), Some("Hue color lamp"), Some("1.116.3")));
    let bridged = hub.registry.device(&device_id(FABRIC, 5, Some(2))).unwrap();
    assert_eq!((bridged.name.as_str(), bridged.model.as_deref()), ("Garage temperature", Some("Temp probe")));
    let contact = eid(&hub, "0000000000000003-1-boolean");
    assert_eq!(state(&hub, &contact), "off");

    // Services → device_command / write_attribute.
    call(&hub, "light", "turn_on", &light, json!({"brightness_pct": 50})).await.unwrap();
    let c = fake.last("device_command");
    assert_eq!(
        c["args"],
        json!({"node_id": 1, "endpoint_id": 1, "cluster_id": 8, "command_name": "MoveToLevelWithOnOff", "payload": {"level": 127, "transitionTime": 0, "optionsMask": 0, "optionsOverride": 0}})
    );
    let clim = eid(&hub, "0000000000000004-1-climate");
    call(&hub, "climate", "set_temperature", &clim, json!({"temperature": 22})).await.unwrap();
    assert_eq!(fake.last("write_attribute")["args"], json!({"node_id": 4, "attribute_path": "1/513/18", "value": 2200}));
    call(&hub, DOMAIN, "device_command", &light, json!({"cluster_id": 6, "command_name": "Toggle"})).await.unwrap();
    assert_eq!(fake.last("device_command")["args"]["command_name"], "Toggle");
    assert!(call(&hub, DOMAIN, "device_command", &light, json!({"cluster_id": 6, "command_name": "Bad name!"})).await.is_err());

    // Attribute updates.
    fake.send(ev("light_off"));
    wait_for(|| state(&hub, &light) == "off").await;
    fake.send(ev("contact_open"));
    wait_for(|| state(&hub, &contact) == "on").await;

    // Switch event → bus.
    let mut rx = hub.bus.subscribe();
    fake.send(ev("switch_press"));
    let got = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = rx.recv().await.unwrap();
            if e.event_type == EVENT_MATTER {
                return e.data.clone();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (got["event_type"].clone(), got["node_id"].clone(), got["data"]["totalNumberOfPressesCounted"].clone()),
        (json!("multi_press_complete"), json!(1), json!(2))
    );

    // Node unavailable.
    let plug = eid(&hub, "0000000000000002-1-switch");
    assert_eq!(state(&hub, &plug), "off");
    fake.send(ev("plug_unavailable"));
    wait_for(|| state(&hub, &plug) == STATE_UNAVAILABLE).await;
    assert!(call(&hub, "switch", "turn_on", &plug, json!({})).await.is_err());

    // Panel.
    let p = panel(&hub, "mt1", "", json!({})).await.unwrap();
    assert_eq!(p["connected"], true);
    assert_eq!(p["server"]["compressed_fabric_id"], FABRIC);
    assert_eq!(p["thread"]["credentials_set"], true);
    let nets = p["thread"]["networks"].as_array().unwrap();
    assert_eq!(nets.len(), 1);
    assert_eq!(
        (nets[0]["network_name"].clone(), nets[0]["channel"].clone(), nets[0]["pan_id"].clone(), nets[0]["nodes"].clone()),
        (json!("MyHome"), json!(15.0), json!("1234"), json!([3]))
    );
    let n3 = p["nodes"].as_array().unwrap().iter().find(|n| n["node_id"] == 3).unwrap().clone();
    assert_eq!(
        (n3["network_type"].clone(), n3["device_types"].clone(), n3["thread"]["role"].clone()),
        (json!("thread"), json!(["Contact sensor"]), json!("sleepy end device"))
    );
    let n5 = p["nodes"].as_array().unwrap().iter().find(|n| n["node_id"] == 5).unwrap().clone();
    assert_eq!(n5["bridged"], json!([{"endpoint": 2, "name": "Garage temperature", "reachable": true}]));

    // Commission with a code.
    let e = panel(&hub, "mt1", "commission", json!({"code": "0000-000-0000"})).await.unwrap_err().to_string();
    assert!(e.contains("commissioning failed"), "{e}");
    assert!(panel(&hub, "mt1", "commission", json!({"code": "12"})).await.is_err());
    let r = panel(&hub, "mt1", "commission", json!({"code": "3497-011-2332"})).await.unwrap();
    assert_eq!(r["node_id"], 6);
    assert_eq!(fake.last("commission_with_code")["args"], json!({"code": "34970112332", "network_only": true}));
    let bulb = eid(&hub, "0000000000000006-1-light");
    assert_eq!(state(&hub, &bulb), "off");

    // Share with another ecosystem.
    let s = panel(&hub, "mt1", "open_commissioning_window", json!({"node_id": 1})).await.unwrap();
    assert_eq!((s["setup_manual_code"].clone(), s["setup_qr_code"].clone()), (json!("34970112332"), json!("MT:Y.K90AFN00KA0648G00")));
    assert_eq!(panel(&hub, "mt1", "", json!({})).await.unwrap()["last_share"]["node_id"], 1);

    // Thread dataset validation, ping, remove node.
    assert!(panel(&hub, "mt1", "set_thread_dataset", json!({"dataset": "zz"})).await.is_err());
    panel(&hub, "mt1", "set_thread_dataset", json!({"dataset": "0e080000000000010000000300000f35060004001fffe0"})).await.unwrap();
    assert_eq!(fake.count("set_thread_dataset"), 1);
    assert_eq!(panel(&hub, "mt1", "ping_node", json!({"node_id": 1})).await.unwrap(), json!({"fe80::1": true}));
    panel(&hub, "mt1", "remove_node", json!({"node_id": 6})).await.unwrap();
    assert!(hub.states.get(&bulb).is_none());
    assert!(hub.registry.entity(&bulb).is_none());

    // Server down → unavailable; recovers.
    fake.kick();
    wait_for(|| state(&hub, &contact) == STATE_UNAVAILABLE).await;
    assert_eq!(panel(&hub, "mt1", "", json!({})).await.unwrap()["connected"], false);
    panel(&hub, "mt1", "reconnect", json!({})).await.unwrap();
    wait_for(|| fake.count("start_listening") >= 2 && state(&hub, &contact) == "off").await;
    assert_eq!(state(&hub, &light), "on", "fresh dump");
}

#[tokio::test]
async fn setup_checks_server_once() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let e = entry(&format!("ws://127.0.0.1:{port}/ws"));
    let (hub, _d) = hub_with(&e).await;
    let err = Matter.setup(&mut SetupCtx::new(hub.clone(), e.clone())).await.unwrap_err().to_string();
    assert!(err.contains("cannot connect to python-matter-server"), "{err}");
    let mut e2 = e;
    e2.options.insert("fabric_id".into(), json!(FABRIC));
    let (hub, _d) = hub_with(&e2).await;
    let mut ctx = SetupCtx::new(hub.clone(), e2);
    Matter.setup(&mut ctx).await.unwrap();
    assert_eq!(panel(&hub, "mt1", "", json!({})).await.unwrap()["connected"], false);
    assert!(Matter.discovery().is_empty(), "no mDNS for python-matter-server");
}
