use super::protocol::*;
use super::*;
use crate::core::{Context, Target};
use crate::integrations::ConfigEntry;
use std::sync::atomic::{AtomicUsize, Ordering};

fn d(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn cmd(s: &str, v: Value) -> LightCmd {
    LightCmd::parse(s, &d(v), None).unwrap()
}

fn rgb_type() -> BulbType {
    bulb_type(
        &json!({"mac": "a8bb5006033d", "moduleName": "ESP01_SHRGB1C_31", "fwVersion": "1.22.0"}),
        Some(&json!({"cctRange": [2200, 2700, 6500, 6500], "nowc": 1})),
        None,
    )
}

// ---------------------------------------------------------------- protocol

#[test]
fn bulb_types_from_module_names() {
    assert_eq!(class_of("ESP01_SHRGB1C_31"), Class::Rgb);
    assert_eq!(class_of("ESP20_SHRGBC_01"), Class::Rgb);
    assert_eq!(class_of("ESP56_SHTW3_01"), Class::Tw);
    assert_eq!(class_of("ESP03_SHDW1_01"), Class::Dw);
    assert_eq!(class_of("ESP10_SOCKET_06"), Class::Socket);
    assert_eq!(class_of("ESP25_SOCKET_01"), Class::Socket);
    assert_eq!(class_of("ESP03_FANDIMS_31"), Class::FanDim);
    assert_eq!(class_of(""), Class::Dw);

    let t = rgb_type();
    assert_eq!((t.class, t.min_kelvin, t.max_kelvin, t.white_channels, t.fw.as_deref()), (Class::Rgb, 2200, 6500, 1, Some("1.22.0")));
    assert_eq!(t.scenes().len(), 33);
    let c = t.caps();
    assert_eq!(c.modes, vec!["color_temp", "rgb"]);
    assert!(c.effects.contains(&"Rhythm".to_owned()));
    // No local gradient API: multi-colour scenes stand in for it (RGB only, all in effect_list).
    let multi = t.multicolor_effects();
    assert_eq!((multi.len(), multi[0], multi[15]), (16, "Ocean", "Halloween"));
    assert!(multi.iter().all(|m| c.effects.iter().any(|e| e == m)) && !multi.contains(&"Warm White"));
    // Old firmware: no getModelConfig → getUserConfig ranges; nothing → defaults.
    let tw = bulb_type(&json!({"moduleName": "ESP56_SHTW3_01"}), None, Some(&json!({"extRange": [2700, 6500], "whiteRange": [2700, 6500]})));
    assert_eq!((tw.class, tw.min_kelvin, tw.max_kelvin), (Class::Tw, 2700, 6500));
    assert_eq!(tw.caps().modes, vec!["color_temp"]);
    assert_eq!(tw.scenes().len(), 14);
    assert!(!tw.caps().effects.contains(&"Ocean".to_owned()));
    assert!(tw.multicolor_effects().is_empty());
    let dw = bulb_type(&json!({"moduleName": "ESP03_SHDW1_01"}), None, None);
    assert_eq!((dw.caps().modes, dw.scenes().len(), dw.min_kelvin), (vec!["brightness"], 8, 2700));
    let rgb_default = bulb_type(&json!({"moduleName": "ESP01_SHRGB_03"}), None, None);
    assert_eq!(rgb_default.min_kelvin, 2200);
    let fan = bulb_type(&json!({"moduleName": "ESP03_FANDIMS_31"}), Some(&json!({"fanSpeed": 6})), None);
    assert_eq!((fan.class, fan.fan_speeds, fan.scenes().len()), (Class::FanDim, 6, 0));
    let plug = bulb_type(&json!({"moduleName": "ESP25_SOCKET_01"}), None, None);
    assert!(!plug.class.is_light() && plug.scenes().is_empty());

    assert_eq!(
        system_config(&json!({"mac": "a8bb5006033d", "moduleName": "M", "fwVersion": "1.2"})),
        Some(("a8:bb:50:06:03:3d".into(), "M".into(), Some("1.2".into())))
    );
    assert_eq!((scene_id("ocean"), scene_id("Rhythm"), scene_id("nope"), scene_name(4)), (Some(1), Some(1000), None, Some("Party")));
}

#[test]
fn pilot_parsing_per_type() {
    let t = rgb_type();
    // Colour with white channel folded back.
    let p = pilot(&json!({"mac": "a8bb5006033d", "rssi": -60, "state": true, "sceneId": 0, "r": 255, "g": 0, "b": 0, "c": 0, "w": 10, "dimming": 50}));
    assert_eq!(p.rgb(), Some([255, 10, 10]));
    let a = light_attrs(&t.caps(), &p.light_state(&t));
    assert_eq!((a["color_mode"].as_str(), a["rgb_color"].clone(), a["brightness"].as_u64()), (Some("rgb"), json!([255, 10, 10]), Some(128)));
    // Colour temperature.
    let p = pilot(&json!({"state": true, "sceneId": 0, "temp": 2700, "dimming": 100}));
    let a = light_attrs(&t.caps(), &p.light_state(&t));
    assert_eq!((a["color_mode"].as_str(), a["color_temp_kelvin"].as_u64(), a["min_color_temp_kelvin"].as_u64()), (Some("color_temp"), Some(2700), Some(2200)));
    // Scene → effect.
    let p = pilot(&json!({"state": true, "sceneId": 4, "speed": 120, "dimming": 80}));
    assert_eq!(p.speed, Some(120));
    let a = light_attrs(&t.caps(), &p.light_state(&t));
    assert_eq!(a["effect"], "Party");
    // DW: brightness only; a TW-only scene is not an effect on a DW bulb.
    let dw = bulb_type(&json!({"moduleName": "ESP03_SHDW1_01"}), None, None);
    let p = pilot(&json!({"state": true, "sceneId": 4, "dimming": 30}));
    let a = light_attrs(&dw.caps(), &p.light_state(&dw));
    assert_eq!((a["color_mode"].as_str(), a["brightness"].as_u64(), a.get("effect")), (Some("brightness"), Some(77), None));
    let p = pilot(&json!({"state": false}));
    assert!(!light_attrs(&dw.caps(), &p.light_state(&dw)).contains_key("brightness"));
    // Fan fields; a push without them keeps the last known.
    let mut p = pilot(&json!({"state": true, "dimming": 50, "fanState": 1, "fanSpeed": 3, "fanMode": 2, "fanRevrs": 1}));
    assert_eq!((p.fan_on, p.fan_speed, p.fan_mode, p.fan_reverse), (Some(true), Some(3), Some(2), Some(true)));
    p.merge_push(&json!({"state": false, "dimming": 50}));
    assert_eq!((p.on, p.fan_speed), (false, Some(3)));
    // Replies and errors.
    let r = parse(br#"{"method":"getPilot","env":"pro","result":{"state":true}}"#).unwrap();
    assert_eq!((r.method.as_str(), r.body["state"].as_bool(), r.error), ("getPilot", Some(true), None));
    let r = parse(br#"{"method":"getModelConfig","env":"pro","error":{"code":-32601,"message":"Method not found"}}"#).unwrap();
    assert_eq!(r.error.as_deref(), Some("Method not found"));
    let r = parse(br#"{"method":"syncPilot","env":"pro","params":{"mac":"a8bb5006033d","state":true}}"#).unwrap();
    assert!(is_push(&r.method) && r.body["state"] == true);
    assert!(parse(b"garbage").is_none());
}

#[test]
fn set_pilot_params() {
    let t = rgb_type();
    let p = |c: LightCmd| Value::Object(light_params(&t, &c, None, None).unwrap());
    assert_eq!(p(cmd("turn_off", json!({}))), json!({"state": false}));
    assert_eq!(p(cmd("turn_on", json!({}))), json!({"state": true}));
    assert_eq!(p(cmd("turn_on", json!({"brightness_pct": 50}))), json!({"state": true, "dimming": 50}));
    assert_eq!(p(cmd("turn_on", json!({"brightness": 3})))["dimming"], 10, "WiZ minimum");
    assert_eq!(p(cmd("turn_on", json!({"color_temp_kelvin": 9000}))), json!({"state": true, "temp": 6500}));
    assert_eq!(p(cmd("turn_on", json!({"rgb_color": [255, 100, 0]}))), json!({"state": true, "r": 255, "g": 100, "b": 0, "w": 0}));
    assert_eq!(p(cmd("turn_on", json!({"rgb_color": [255, 255, 255]}))), json!({"state": true, "r": 0, "g": 0, "b": 0, "w": 255}));
    assert_eq!(p(cmd("turn_on", json!({"effect": "Ocean"}))), json!({"state": true, "sceneId": 1}));
    assert_eq!(Value::Object(light_params(&t, &cmd("turn_on", json!({"effect": "Party"})), None, Some(250)).unwrap())["speed"], 200);
    assert!(!light_params(&t, &cmd("turn_on", json!({"effect": "Rhythm"})), None, Some(50)).unwrap().contains_key("speed"));
    assert_eq!(
        Value::Object(light_params(&t, &cmd("turn_on", json!({})), Some([1, 2, 3, 4]), None).unwrap()),
        json!({"state": true, "r": 1, "g": 2, "b": 3, "w": 4})
    );
    let tw = bulb_type(&json!({"moduleName": "ESP56_SHTW3_01"}), None, None);
    assert!(light_params(&tw, &cmd("turn_on", json!({"effect": "Ocean"})), None, None).is_err());
    assert_eq!(Value::Object(light_params(&tw, &cmd("turn_on", json!({"rgb_color": [1, 2, 3]})), None, None).unwrap()), json!({"state": true}));
    // Fan.
    let fan = bulb_type(&json!({"moduleName": "ESP03_FANDIMS_31"}), None, None);
    let f = |s: &str, v: Value| Value::Object(fan_params(&fan, s, &d(v)).unwrap());
    assert_eq!(f("set_percentage", json!({"percentage": 50})), json!({"fanState": 1, "fanSpeed": 3, "fanMode": 1}));
    assert_eq!(f("set_percentage", json!({"percentage": 0})), json!({"fanState": 0}));
    assert_eq!(f("turn_on", json!({"preset_mode": "breeze"})), json!({"fanState": 1, "fanMode": 2}));
    assert_eq!(f("set_direction", json!({"direction": "reverse"})), json!({"fanRevrs": 1}));
    assert_eq!(f("turn_off", json!({})), json!({"fanState": 0}));
    assert!(fan_params(&fan, "set_preset_mode", &d(json!({"preset_mode": "turbo"}))).is_err());
    assert_eq!((pct_to_speed(1.0, 6), pct_to_speed(100.0, 6), speed_to_pct(3, 6)), (1, 6, 50));
}

// ---------------------------------------------------------------- fake device

#[derive(Clone)]
struct Fake {
    sys: Value,
    model: Option<Value>,
    pilot: Arc<Mutex<Value>>,
    power_mw: Arc<Mutex<Option<f64>>>,
    got: Arc<Mutex<Vec<Value>>>,
    /// Ignore this many incoming packets (packet loss).
    drop: Arc<AtomicUsize>,
    silent: Arc<Mutex<bool>>,
    /// `phoneIp` of the last `register: true`.
    registered: Arc<Mutex<Option<String>>>,
    sock: Arc<UdpSocket>,
    addr: SocketAddr,
}

impl Fake {
    async fn new(module: &str, mac: &str, model: Option<Value>, pilot: Value) -> Self {
        let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let addr = sock.local_addr().unwrap();
        let f = Fake {
            sys: json!({"mac": mac, "homeId": 1, "roomId": 2, "moduleName": module, "fwVersion": "1.25.0", "groupId": 0, "ping": 0}),
            model,
            pilot: Arc::new(Mutex::new(pilot)),
            power_mw: Arc::default(),
            got: Arc::default(),
            drop: Arc::default(),
            silent: Arc::default(),
            registered: Arc::default(),
            sock,
            addr,
        };
        let f2 = f.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                let Ok((n, from)) = f2.sock.recv_from(&mut buf).await else { continue };
                if *f2.silent.lock() {
                    continue;
                }
                if f2.drop.load(Ordering::SeqCst) > 0 {
                    f2.drop.fetch_sub(1, Ordering::SeqCst);
                    continue;
                }
                let m: Value = serde_json::from_slice(&buf[..n]).unwrap();
                f2.got.lock().push(m.clone());
                let method = m["method"].as_str().unwrap_or_default().to_owned();
                let ok = |r: Value| json!({"method": method, "env": "pro", "result": r});
                let reply = match method.as_str() {
                    "getSystemConfig" => ok(f2.sys.clone()),
                    "getModelConfig" => match &f2.model {
                        Some(m) => ok(m.clone()),
                        None => json!({"method": method, "env": "pro", "error": {"code": -32601, "message": "Method not found"}}),
                    },
                    "getUserConfig" => ok(json!({"fadeIn": 0, "whiteRange": [2700, 6500], "extRange": [2700, 6500]})),
                    "getPilot" => ok(f2.pilot.lock().clone()),
                    "getPower" => match *f2.power_mw.lock() {
                        Some(p) => ok(json!({"power": p})),
                        None => json!({"method": method, "env": "pro", "error": {"code": -32601, "message": "Method not found"}}),
                    },
                    "setPilot" => {
                        let mut p = f2.pilot.lock();
                        for (k, v) in m["params"].as_object().unwrap() {
                            p[k] = v.clone();
                        }
                        ok(json!({"success": true}))
                    }
                    "registration" => {
                        if m["params"]["register"] == true {
                            *f2.registered.lock() = m["params"]["phoneIp"].as_str().map(str::to_owned);
                        }
                        ok(json!({"mac": f2.sys["mac"], "success": true}))
                    }
                    _ => continue,
                };
                let _ = f2.sock.send_to(reply.to_string().as_bytes(), from).await;
            }
        });
        f
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        self.got.lock().iter().filter(|m| m["method"] == method).map(|m| m["params"].clone()).collect()
    }

    async fn push(&self, port: u16, params: Value) {
        let m = json!({"method": "syncPilot", "env": "pro", "params": params});
        self.sock.send_to(m.to_string().as_bytes(), ("127.0.0.1", port)).await.unwrap();
    }
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

use crate::testkit::hub;

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn setup(h: &Arc<Hub>, f: &Fake, extra: Value) -> u16 {
    let port = free_port();
    let mut o = d(json!({"host": f.addr.to_string(), "_push_port": port, "scan_interval": 0.2}));
    o.extend(d(extra));
    let e = ConfigEntry { entry_id: "w".into(), domain: DOMAIN.into(), title: "WiZ".into(), options: o, enabled: true };
    h.storage.set("config_entries/w", &e).unwrap();
    Wiz.setup(&mut SetupCtx::new(h.clone(), e)).await.unwrap();
    port
}

#[tokio::test]
async fn rgb_bulb_setup_commands_push_and_retry() {
    let f = Fake::new(
        "ESP01_SHRGB1C_31",
        "a8bb5006033d",
        Some(json!({"cctRange": [2200, 2700, 6500, 6500], "nowc": 1})),
        json!({"mac": "a8bb5006033d", "rssi": -60, "state": true, "sceneId": 0, "temp": 3000, "dimming": 100}),
    )
    .await;
    let (h, _d) = hub();
    let push_port = setup(&h, &f, json!({"scan_interval": 60})).await;

    let dev = h.registry.devices().into_iter().find(|d| d.manufacturer.as_deref() == Some("WiZ")).unwrap();
    assert_eq!((dev.model.as_deref(), dev.sw_version.as_deref(), dev.name.as_str()), (Some("ESP01_SHRGB1C_31"), Some("1.25.0"), "WiZ RGB Light 06033D"));
    assert!(dev.identifiers.contains(&"a8:bb:50:06:03:3d".to_owned()));
    let stored: ConfigEntry = h.storage.get("config_entries/w").unwrap().unwrap();
    assert_eq!(stored.options["mac"], "a8:bb:50:06:03:3d");
    let lights = h.states.domain("light");
    assert_eq!(lights.len(), 1);
    let id = lights[0].entity_id.clone();
    let a = &lights[0].attributes;
    assert_eq!(
        (lights[0].state.as_str(), a["color_temp_kelvin"].as_u64(), a["min_color_temp_kelvin"].as_u64(), a["max_color_temp_kelvin"].as_u64()),
        ("on", Some(3000), Some(2200), Some(6500))
    );
    assert_eq!(a["supported_color_modes"], json!(["color_temp", "rgb"]));
    assert_eq!(a["effect_list"].as_array().unwrap().len(), 33);
    assert_eq!(a["multicolor_effects"].as_array().unwrap().len(), 16);
    let speed = h.states.domain("number");
    assert_eq!(speed.len(), 1);
    assert_eq!((speed[0].attributes["min"].as_u64(), speed[0].attributes["max"].as_u64()), (Some(10), Some(200)));
    // Registered for pushes with the hub's address.
    wait_for("registration", || f.registered.lock().as_deref() == Some("127.0.0.1")).await;

    let call = |svc: &'static str, v: Value| {
        let (h, id) = (h.clone(), id.clone());
        async move { h.call_service("light", svc, Target::entities([id]), d(v), Context::new()).await }
    };
    call("turn_on", json!({"brightness_pct": 40, "rgb_color": [0, 0, 255]})).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"state": true, "dimming": 40, "r": 0, "g": 0, "b": 255, "w": 0}));
    let s = h.states.get(&id).unwrap();
    assert_eq!((s.attributes["rgb_color"].clone(), s.attributes["brightness"].as_u64()), (json!([0, 0, 255]), Some(102)));
    call("turn_on", json!({"color_temp_kelvin": 4000})).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"state": true, "temp": 4000}));
    call("turn_on", json!({"effect": "Fireplace"})).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"state": true, "sceneId": 5, "speed": 100}));
    assert_eq!(h.states.get(&id).unwrap().attributes["effect"], "Fireplace");
    // Effect speed number changes the running scene.
    h.call_service("number", "set_value", Target::entities([speed[0].entity_id.clone()]), d(json!({"value": 150})), Context::new()).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"sceneId": 5, "speed": 150}));
    assert_eq!(h.states.get(&speed[0].entity_id).unwrap().state, "150");
    call("turn_off", json!({})).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"state": false}));
    assert_eq!(h.states.get(&id).unwrap().state, "off");

    // Two dropped packets: the request is re-sent and still succeeds.
    let before = f.got.lock().len();
    f.drop.store(2, Ordering::SeqCst);
    call("turn_on", json!({})).await.unwrap();
    assert_eq!(h.states.get(&id).unwrap().state, "on");
    assert_eq!(f.got.lock().len(), before + 1, "only the third copy reached the device");

    // Push from the bulb (changed in the WiZ app).
    f.push(
        push_port,
        json!({"mac": "a8bb5006033d", "rssi": -61, "src": "udp", "state": true, "sceneId": 0, "r": 0, "g": 255, "b": 0, "c": 0, "w": 0, "dimming": 20}),
    )
    .await;
    wait_for("pushed green", || h.states.get(&id).unwrap().attributes.get("rgb_color") == Some(&json!([0, 255, 0]))).await;
    assert_eq!(h.states.get(&id).unwrap().attributes["brightness"], 51);
}

#[tokio::test]
async fn plug_with_power_meter_and_unavailable() {
    let f = Fake::new("ESP25_SOCKET_01", "d8a011223344", None, json!({"mac": "d8a011223344", "state": true, "sceneId": 0})).await;
    *f.power_mw.lock() = Some(12_345.0);
    let (h, _d) = hub();
    setup(&h, &f, json!({"name": "Kettle"})).await;
    assert!(h.states.domain("light").is_empty() && h.states.domain("number").is_empty());
    let sw = h.states.domain("switch");
    assert_eq!((sw.len(), sw[0].state.as_str(), sw[0].attributes["friendly_name"].as_str()), (1, "on", Some("Kettle")));
    let power = h.states.domain("sensor");
    assert_eq!(
        (power.len(), power[0].state.as_str(), power[0].attributes["unit_of_measurement"].as_str(), power[0].attributes["device_class"].as_str()),
        (1, "12.3", Some("W"), Some("power"))
    );
    let (sid, pid) = (sw[0].entity_id.clone(), power[0].entity_id.clone());

    h.call_service("switch", "turn_off", Target::entities([sid.clone()]), Map::new(), Context::new()).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"state": false}));
    assert_eq!(h.states.get(&sid).unwrap().state, "off");

    // Polled power.
    *f.power_mw.lock() = Some(2000.0);
    wait_for("polled power", || h.states.get(&pid).unwrap().state == "2").await;

    // Gone → unavailable; back → values again.
    *f.silent.lock() = true;
    wait_for("unavailable", || h.states.get(&sid).unwrap().state == "unavailable" && h.states.get(&pid).unwrap().state == "unavailable").await;
    *f.silent.lock() = false;
    wait_for("back", || h.states.get(&sid).unwrap().state == "off" && h.states.get(&pid).unwrap().state == "2").await;
}

#[tokio::test]
async fn fan_with_light() {
    let f = Fake::new(
        "ESP03_FANDIMS_31",
        "a8bb50aabbcc",
        Some(json!({"fanSpeed": 6})),
        json!({"state": true, "dimming": 60, "fanState": 0, "fanSpeed": 1, "fanMode": 1, "fanRevrs": 0}),
    )
    .await;
    let (h, _d) = hub();
    setup(&h, &f, json!({})).await;
    let fan = h.states.domain("fan");
    assert_eq!((fan.len(), fan[0].state.as_str(), fan[0].attributes["percentage"].as_u64()), (1, "off", Some(0)));
    let light = h.states.domain("light");
    assert_eq!(light[0].attributes["supported_color_modes"], json!(["brightness"]));
    let fid = fan[0].entity_id.clone();
    h.call_service("fan", "set_percentage", Target::entities([fid.clone()]), d(json!({"percentage": 100})), Context::new()).await.unwrap();
    assert_eq!(f.sent("setPilot").last().unwrap(), &json!({"fanState": 1, "fanSpeed": 6, "fanMode": 1}));
    let s = h.states.get(&fid).unwrap();
    assert_eq!((s.state.as_str(), s.attributes["percentage"].as_u64()), ("on", Some(100)));
    h.call_service("fan", "set_preset_mode", Target::entities([fid.clone()]), d(json!({"preset_mode": "breeze"})), Context::new()).await.unwrap();
    assert_eq!(h.states.get(&fid).unwrap().attributes["preset_mode"], "breeze");
}

#[tokio::test]
async fn silent_device_fails_setup() {
    let f = Fake::new("ESP01_SHRGB1C_31", "a8bb5006033d", None, json!({})).await;
    *f.silent.lock() = true;
    let (h, _d) = hub();
    let e = ConfigEntry {
        entry_id: "w".into(),
        domain: DOMAIN.into(),
        title: "WiZ".into(),
        options: d(json!({"host": f.addr.to_string(), "_push_port": free_port()})),
        enabled: true,
    };
    let err = Wiz.setup(&mut SetupCtx::new(h.clone(), e)).await.unwrap_err();
    assert!(format!("{err:#}").contains("cannot reach the WiZ device"), "{err:#}");
    assert_eq!(f.got.lock().len(), 0);
    assert!(h.states.domain("light").is_empty());
}

#[tokio::test]
async fn discovery_reply_parsing() {
    let a = Fake::new("ESP56_SHTW3_01", "a8bb50000001", None, json!({})).await;
    let b = Fake::new("ESP25_SOCKET_01", "a8bb50000002", None, json!({})).await;
    // b is on the same IP: dedup by IP keeps the first, so probe b alone too.
    let found = scan_with(&[a.addr], Duration::from_millis(200), Duration::from_millis(20)).await.unwrap();
    assert_eq!(found.len(), 1);
    let s = &found[0];
    assert_eq!(
        (s.name.as_str(), s.host.clone(), s.model.as_deref(), s.mac.as_deref()),
        ("WiZ Tunable White 000001", a.addr.to_string(), Some("ESP56_SHTW3_01"), Some("a8:bb:50:00:00:01"))
    );
    assert_eq!(s.options["mac"], "a8:bb:50:00:00:01");
    let probe = a.got.lock()[0].clone();
    assert_eq!((probe["method"].as_str(), probe["params"]["register"].as_bool()), (Some("registration"), Some(false)));
    let found = scan_with(&[b.addr], Duration::from_millis(200), Duration::from_millis(20)).await.unwrap();
    assert_eq!(found[0].name, "WiZ Smart Plug 000002");
    assert!(scan_with(&[], Duration::from_millis(10), Duration::from_millis(10)).await.unwrap().is_empty());
    assert!(Wiz.can_scan());
}

fn flow_ctx(h: &Arc<Hub>, existing: Vec<ConfigEntry>) -> FlowCtx {
    FlowCtx {
        hub: h.clone(),
        flow_id: "f".into(),
        domain: DOMAIN.into(),
        source: "user".into(),
        context: Map::new(),
        discovery: Map::new(),
        existing,
        entry: None,
    }
}

#[tokio::test]
async fn config_flow_by_address_and_by_discovery() {
    let f = Fake::new("ESP01_SHRGB1C_31", "a8bb5006033d", None, json!({})).await;
    let (h, _d) = hub();
    let mut ctx = flow_ctx(&h, vec![]);
    let r = Wiz.flow_step(&mut ctx, "user", None).await.unwrap();
    assert_eq!(r.step_id(), Some("user"));
    // By address.
    let r = Wiz.flow_step(&mut ctx, "user", Some(d(json!({"host": f.addr.to_string()})))).await.unwrap();
    match r {
        FlowResult::CreateEntry { title, data, .. } => {
            assert_eq!(title, "WiZ RGB Light 06033D");
            assert_eq!(data, d(json!({"host": f.addr.to_string(), "mac": "a8:bb:50:06:03:3d"})));
        }
        other => panic!("{other:?}"),
    }
    // Already set up (same MAC).
    let e = ConfigEntry {
        entry_id: "x".into(),
        domain: DOMAIN.into(),
        title: "x".into(),
        options: d(json!({"host": "10.0.0.9", "mac": "a8:bb:50:06:03:3d"})),
        enabled: true,
    };
    let mut ctx2 = flow_ctx(&h, vec![e.clone()]);
    let r = Wiz.flow_step(&mut ctx2, "user", Some(d(json!({"host": f.addr.to_string()})))).await.unwrap();
    assert!(matches!(r, FlowResult::Abort { ref reason, .. } if reason == "already_configured"), "{r:?}");
    // Nothing answers → error on the host field.
    let dead = free_port();
    let r = Wiz.flow_step(&mut ctx, "user", Some(d(json!({"host": format!("127.0.0.1:{dead}")})))).await.unwrap();
    match r {
        FlowResult::Form { errors, i18n, .. } => {
            assert!(errors.contains_key("host"));
            assert_eq!(i18n.unwrap()["errors"]["host"], "flows.wiz.unreachable");
        }
        other => panic!("{other:?}"),
    }

    // Empty address → discovery (test targets only) → pick → entry.
    *TEST_TARGETS.lock() = vec![f.addr];
    let r = Wiz.flow_step(&mut ctx, "user", Some(d(json!({"host": ""})))).await.unwrap();
    assert_eq!(r.step_id(), Some("pick_device"), "{r:?}");
    let r = Wiz.flow_step(&mut ctx, "pick_device", Some(d(json!({"device": "a8:bb:50:06:03:3d"})))).await.unwrap();
    match r {
        FlowResult::CreateEntry { data, .. } => assert_eq!(data["host"], f.addr.to_string()),
        other => panic!("{other:?}"),
    }
    // Discovery that finds only configured devices → error, stay on the address form.
    let r = Wiz.flow_step(&mut ctx2, "user", Some(d(json!({})))).await.unwrap();
    TEST_TARGETS.lock().clear();
    match r {
        FlowResult::Form { step_id, i18n, .. } => {
            assert_eq!(step_id, "user");
            assert_eq!(i18n.unwrap()["errors"]["base"], "flows.wiz.none_found");
        }
        other => panic!("{other:?}"),
    }
}
