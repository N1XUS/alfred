use super::protocol::*;
use super::*;
use crate::core::{Context, Target};
use crate::integrations::ConfigEntry;

fn d(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn j(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

/// Real-shaped replies (govee-local-api fixtures / Govee LAN API doc).
fn scan_reply(ip: &str) -> Value {
    json!({"msg": {"cmd": "scan", "data": {"ip": ip, "device": "1F:80:C5:32:32:36:72:4E", "sku": "H618A", "bleVersionHard": "3.01.01", "bleVersionSoft": "1.03.01", "wifiVersionHard": "1.00.10", "wifiVersionSoft": "1.02.03"}}})
}

#[test]
fn encode_commands() {
    assert_eq!(j(&scan()), json!({"msg": {"cmd": "scan", "data": {"account_topic": "reserve"}}}));
    assert_eq!(j(&dev_status()), json!({"msg": {"cmd": "devStatus", "data": {}}}));
    assert_eq!(j(&turn(true)), json!({"msg": {"cmd": "turn", "data": {"value": 1}}}));
    assert_eq!(j(&turn(false)), json!({"msg": {"cmd": "turn", "data": {"value": 0}}}));
    assert_eq!(j(&brightness(50)), json!({"msg": {"cmd": "brightness", "data": {"value": 50}}}));
    assert_eq!(j(&brightness(0))["msg"]["data"]["value"], 1);
    assert_eq!(j(&color_rgb([255, 0, 0])), json!({"msg": {"cmd": "colorwc", "data": {"color": {"r": 255, "g": 0, "b": 0}, "colorTemInKelvin": 0}}}));
    assert_eq!(j(&color_kelvin(12000)), json!({"msg": {"cmd": "colorwc", "data": {"color": {"r": 0, "g": 0, "b": 0}, "colorTemInKelvin": 9000}}}));
}

#[test]
fn decode_replies_and_mapping() {
    let (cmd, data) = parse(scan_reply("192.168.1.23").to_string().as_bytes()).unwrap();
    assert_eq!(cmd, "scan");
    let i = scan_info(&data).unwrap();
    assert_eq!((i.ip.as_str(), i.sku.as_str(), i.wifi_soft.as_str()), ("192.168.1.23", "H618A", "1.02.03"));
    assert_eq!(mac_of(&i.device).as_deref(), Some("c5:32:32:36:72:4e"));
    assert!(parse(b"not json").is_none());
    let (cmd, data) =
        parse(br#"{"msg":{"cmd":"devStatus","data":{"onOff":1,"brightness":100,"color":{"r":255,"g":0,"b":0},"colorTemInKelvin":7200}}}"#).unwrap();
    assert_eq!(cmd, "devStatus");
    let s = status(&data);
    assert_eq!(s, Status { on: true, brightness: 100, rgb: [255, 0, 0], kelvin: 7200 });
    let a = light_attrs(&caps(), &s.light_state());
    assert_eq!((a["color_mode"].as_str(), a["color_temp_kelvin"].as_u64(), a["brightness"].as_u64()), (Some("color_temp"), Some(7200), Some(255)));
    let s = status(&json!({"onOff": 1, "brightness": 50, "color": {"r": 0, "g": 0, "b": 255}, "colorTemInKelvin": 0}));
    let a = light_attrs(&caps(), &s.light_state());
    assert_eq!((a["color_mode"].as_str(), a["rgb_color"].clone(), a["brightness"].as_u64()), (Some("rgb"), json!([0, 0, 255]), Some(128)));
    assert_eq!(a["min_color_temp_kelvin"], 2000);

    let c = |s: &str, v: Value| LightCmd::parse(s, &d(v), None).unwrap();
    let cmds = |c: &LightCmd, on| commands(c, on).iter().map(|p| j(p)["msg"].clone()).collect::<Vec<_>>();
    assert_eq!(cmds(&c("turn_off", json!({})), true), vec![json!({"cmd": "turn", "data": {"value": 0}})]);
    assert_eq!(cmds(&c("turn_on", json!({})), true), vec![json!({"cmd": "turn", "data": {"value": 1}})]);
    let v = cmds(&c("turn_on", json!({"brightness_pct": 40, "rgb_color": [0, 255, 0]})), false);
    assert_eq!(v.iter().map(|m| m["cmd"].as_str().unwrap()).collect::<Vec<_>>(), ["turn", "brightness", "colorwc"]);
    assert_eq!(v[1]["data"]["value"], 40);
    let v = cmds(&c("turn_on", json!({"color_temp_kelvin": 3000})), true);
    assert_eq!(v, vec![json!({"cmd": "colorwc", "data": {"color": {"r": 0, "g": 0, "b": 0}, "colorTemInKelvin": 3000}})]);
    let mut s = Status::default();
    s.apply(&c("turn_on", json!({"color_temp_kelvin": 3000, "brightness": 255})));
    assert_eq!(s, Status { on: true, brightness: 100, rgb: [0, 0, 0], kelvin: 3000 });
}

// ---------------------------------------------------------------- fake device

#[derive(Clone, Default)]
struct Fake {
    state: Arc<Mutex<Value>>,
    got: Arc<Mutex<Vec<Value>>>,
    silent: Arc<Mutex<bool>>,
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A Govee device on 127.0.0.1 answering on `reply_port` (like port 4002).
async fn fake(reply_port: u16) -> (Fake, SocketAddr) {
    let f = Fake {
        state: Arc::new(Mutex::new(json!({"onOff": 1, "brightness": 100, "color": {"r": 255, "g": 0, "b": 0}, "colorTemInKelvin": 0}))),
        ..Default::default()
    };
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    let f2 = f.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        loop {
            let (n, from) = sock.recv_from(&mut buf).await.unwrap();
            if *f2.silent.lock() {
                continue;
            }
            let m: Value = serde_json::from_slice(&buf[..n]).unwrap();
            let (cmd, data) = (m["msg"]["cmd"].as_str().unwrap().to_owned(), m["msg"]["data"].clone());
            f2.got.lock().push(m["msg"].clone());
            let to = SocketAddr::new(from.ip(), reply_port);
            let reply = match cmd.as_str() {
                "scan" => Some(scan_reply("127.0.0.1")),
                "devStatus" => Some(json!({"msg": {"cmd": "devStatus", "data": f2.state.lock().clone()}})),
                "turn" => {
                    f2.state.lock()["onOff"] = data["value"].clone();
                    None
                }
                "brightness" => {
                    f2.state.lock()["brightness"] = data["value"].clone();
                    None
                }
                "colorwc" => {
                    let mut s = f2.state.lock();
                    s["color"] = data["color"].clone();
                    s["colorTemInKelvin"] = data["colorTemInKelvin"].clone();
                    None
                }
                _ => None,
            };
            if let Some(r) = reply {
                sock.send_to(r.to_string().as_bytes(), to).await.unwrap();
                if cmd == "scan" {
                    sock.send_to(r.to_string().as_bytes(), to).await.unwrap();
                }
            }
        }
    });
    (f, addr)
}

use crate::testkit::hub;

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..150 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn setup_control_poll_and_unavailable() {
    let port = free_port();
    let (f, addr) = fake(port).await;
    let (h, _d) = hub();
    let e = ConfigEntry {
        entry_id: "g".into(),
        domain: DOMAIN.into(),
        title: "Govee lights (LAN)".into(),
        options: d(json!({"host": addr.to_string(), "_listen_port": port, "scan_interval": 0.1})),
        enabled: true,
    };
    h.storage.set("config_entries/g", &e).unwrap();
    GoveeLightLocal.setup(&mut SetupCtx::new(h.clone(), e)).await.unwrap();

    // Identity learned from the unicast scan, persisted.
    let stored: ConfigEntry = h.storage.get("config_entries/g").unwrap().unwrap();
    assert_eq!((stored.options["device_id"].as_str(), stored.options["model"].as_str()), (Some("1F:80:C5:32:32:36:72:4E"), Some("H618A")));
    let dev = h.registry.devices().into_iter().find(|d| d.manufacturer.as_deref() == Some("Govee")).unwrap();
    assert_eq!((dev.model.as_deref(), dev.sw_version.as_deref(), dev.name.as_str()), (Some("H618A"), Some("1.02.03"), "Govee H618A"));
    assert!(dev.identifiers.contains(&"c5:32:32:36:72:4e".to_owned()));
    let lights = h.states.domain("light");
    assert_eq!(lights.len(), 1);
    let id = lights[0].entity_id.clone();
    assert_eq!((lights[0].state.as_str(), lights[0].attributes["rgb_color"].clone()), ("on", json!([255, 0, 0])));

    // turn_on brightness + rgb → brightness + colorwc (already on: no turn).
    f.got.lock().clear();
    h.call_service("light", "turn_on", Target::entities([id.clone()]), d(json!({"brightness_pct": 50, "rgb_color": [0, 0, 255]})), Context::new())
        .await
        .unwrap();
    wait_for("blue at half brightness", || {
        let a = h.states.get(&id).unwrap().attributes;
        a["brightness"] == 128 && a["rgb_color"] == json!([0, 0, 255])
    })
    .await;
    wait_for("commands at the device", || f.got.lock().iter().any(|m| m["cmd"] == "colorwc")).await;
    let got: Vec<Value> = f.got.lock().iter().filter(|m| m["cmd"] != "devStatus").cloned().collect();
    assert_eq!(
        got,
        vec![
            json!({"cmd": "brightness", "data": {"value": 50}}),
            json!({"cmd": "colorwc", "data": {"color": {"r": 0, "g": 0, "b": 255}, "colorTemInKelvin": 0}})
        ]
    );

    // The device changes by itself → next poll picks it up.
    *f.state.lock() = json!({"onOff": 0, "brightness": 20, "color": {"r": 0, "g": 0, "b": 0}, "colorTemInKelvin": 3000});
    wait_for("polled off", || h.states.get(&id).unwrap().state == "off").await;
    h.call_service("light", "turn_on", Target::entities([id.clone()]), d(json!({"color_temp_kelvin": 4000})), Context::new()).await.unwrap();
    wait_for("on with ct", || h.states.get(&id).unwrap().attributes["color_temp_kelvin"] == 4000 && h.states.get(&id).unwrap().state == "on").await;
    wait_for("turn on sent", || f.got.lock().iter().any(|m| *m == json!({"cmd": "turn", "data": {"value": 1}}))).await;

    // Silent device → unavailable after 3 missed polls, back when it answers.
    *f.silent.lock() = true;
    wait_for("unavailable", || h.states.get(&id).unwrap().state == "unavailable").await;
    *f.silent.lock() = false;
    wait_for("available again", || h.states.get(&id).unwrap().state == "on").await;
}

#[tokio::test]
async fn silent_device_fails_setup() {
    let port = free_port();
    let (f, addr) = fake(port).await;
    *f.silent.lock() = true;
    let (h, _d) = hub();
    let e = ConfigEntry {
        entry_id: "g".into(),
        domain: DOMAIN.into(),
        title: "x".into(),
        options: d(json!({"host": addr.to_string(), "_listen_port": port, "scan_interval": 0.1, "device_id": "AA:BB:CC:DD:EE:FF:00:11"})),
        enabled: true,
    };
    let err = GoveeLightLocal.setup(&mut SetupCtx::new(h.clone(), e)).await.unwrap_err();
    assert!(format!("{err:#}").contains("LAN Control"), "{err:#}");
    assert!(h.states.domain("light").is_empty());
}

#[tokio::test]
async fn scan_local_responder() {
    let port = free_port();
    let (_f, addr) = fake(port).await;
    let found = scan_with(addr, port, Duration::from_millis(300)).await.unwrap();
    assert_eq!(found.len(), 1, "duplicate replies deduplicated");
    let s = &found[0];
    assert_eq!(
        (s.name.as_str(), s.host.as_str(), s.model.as_deref(), s.mac.as_deref()),
        ("Govee H618A", "127.0.0.1", Some("H618A"), Some("c5:32:32:36:72:4e"))
    );
    assert_eq!(s.options["host"], "127.0.0.1");
    assert_eq!(s.options["device_id"], "1F:80:C5:32:32:36:72:4E");
    assert!(GoveeLightLocal.can_scan());
}
