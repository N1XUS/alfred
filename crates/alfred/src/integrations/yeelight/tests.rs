use super::protocol::*;
use super::*;
use crate::core::{Context, Target};
use crate::integrations::ConfigEntry;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::broadcast;

// Real-shaped NOTIFY (Yeelight WiFi Light Inter-Operation Specification).
const NOTIFY: &str = "NOTIFY * HTTP/1.1\r\nHost: 239.255.255.250:1982\r\nCache-Control: max-age=3600\r\nLocation: yeelight://192.168.1.239:55443\r\nNTS: ssdp:alive\r\nServer: POSIX, UPnP/1.0 YGLC/1\r\nid: 0x000000000015243f\r\nmodel: color\r\nfw_ver: 18\r\nsupport: get_prop set_default set_power toggle set_bright start_cf stop_cf set_scene cron_add cron_get cron_del set_ct_abx set_rgb\r\npower: on\r\nbright: 100\r\ncolor_mode: 2\r\nct: 4000\r\nrgb: 16711680\r\nhue: 100\r\nsat: 35\r\nname: my_bulb\r\n";

#[test]
fn json_lines() {
    let l = encode(1, "set_power", &[json!("on"), json!("smooth"), json!(500)]);
    assert!(l.ends_with("\r\n"));
    let v: Value = serde_json::from_str(l.trim()).unwrap();
    assert_eq!(v, json!({"id": 1, "method": "set_power", "params": ["on", "smooth", 500]}));
    assert_eq!(decode("{\"id\":1, \"result\":[\"ok\"]}\r\n"), Some(Msg::Reply { id: 1, result: Ok(vec![json!("ok")]) }));
    assert_eq!(
        decode("{\"id\":2, \"error\":{\"code\":-1, \"message\":\"unsupported method\"}}"),
        Some(Msg::Reply { id: 2, result: Err("unsupported method".into()) })
    );
    let Some(Msg::Props(p)) = decode("{\"method\":\"props\",\"params\":{\"main_power\":\"on\",\"bright\":10,\"ct\":\"4000\"}}") else { panic!() };
    assert_eq!((p["power"].as_str(), p["bright"].as_str(), p["ct"].as_str()), ("on", "10", "4000"));
    assert_eq!(decode("garbage"), None);
    let p = props_from_result(&["power", "bright", "bg_power"], &[json!("on"), json!("50"), json!("")]);
    assert_eq!(p.len(), 2);
}

#[test]
fn adverts() {
    let a = parse_advert(NOTIFY).unwrap();
    assert_eq!(
        (a.id.as_str(), a.host.as_str(), a.port, a.model.as_str(), a.fw_ver.as_str(), a.name.as_str()),
        ("0x000000000015243f", "192.168.1.239", 55443, "color", "18", "my_bulb")
    );
    assert_eq!(a.max_age, Some(3600));
    assert!(a.support.contains(&"set_ct_abx".to_owned()));
    let reply = NOTIFY.replace("NOTIFY * HTTP/1.1", "HTTP/1.1 200 OK").replace("55443", "1234");
    let r = parse_advert(&reply).unwrap();
    assert_eq!((r.port, host_opt(&r)), (1234, "192.168.1.239:1234".into()));
    assert!(parse_advert("M-SEARCH * HTTP/1.1\r\nST: wifi_bulb\r\n").is_none());
    assert!(parse_advert("NOTIFY * HTTP/1.1\r\nLocation: http://x/\r\nid: 0x1\r\n").is_none());
    let f = found(&a);
    assert_eq!((f.domain.as_str(), f.unique_id.as_str(), f.name.as_str(), f.source), ("yeelight", "0x000000000015243f", "my_bulb", Source::Ssdp));
    assert_eq!((f.options["host"].clone(), f.options["model"].clone()), (json!("192.168.1.239"), json!("color")));
    assert_eq!(f.ttl, Some(Duration::from_secs(7200)));
}

#[test]
fn flows_and_models() {
    assert_eq!(flow_expr(&[(1000, 2, 2700, 100), (500, 1, 255, 10), (5000, 7, 0, 0)]), "1000,2,2700,100,500,1,255,10,5000,7,0,0");
    let [count, action, expr] = effect_params("police").unwrap();
    assert_eq!((count, action, expr), (json!(0), json!(0), json!("300,1,16711680,100,300,1,255,100")));
    let [count, action, _] = effect_params("Sunset").unwrap();
    assert_eq!((count, action), (json!(3), json!(2)));
    assert!(effect_params("Nope").is_none());
    let all = effect_list(true);
    assert!(all.len() >= 12 && all.last().unwrap() == "Stop");
    let white = effect_list(false);
    assert!(white.contains(&"Candle Flicker".to_owned()) && !white.contains(&"Disco".to_owned()));
    assert_eq!(flash_params(true)[0], json!(6));
    let c = model_caps("color4");
    assert!(c.color && c.ct && !c.nightlight && c.min_k == 1700);
    assert!(model_caps("stripe").color && model_caps("bslamp2").color);
    let c = model_caps("ceiling4");
    assert!(!c.color && c.ct && c.nightlight && c.min_k == 2700);
    assert!(!model_caps("mono1").ct);
    let p: Props = [("ct".to_owned(), "3000".to_owned())].into();
    assert_eq!(guess_model(&p), "ct_bulb");
}

// ---------------------------------------------------------------- fake bulb

struct Fake {
    props: Mutex<Props>,
    calls: Mutex<Vec<(String, Vec<Value>)>>,
    push: broadcast::Sender<String>,
}

impl Fake {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().iter().filter(|c| c.0 != "get_prop").map(|(m, p)| format!("{m} {}", Value::Array(p.clone()))).collect()
    }
}

async fn fake(props: &[(&str, &str)]) -> (String, Arc<Fake>) {
    let f = Arc::new(Fake {
        props: Mutex::new(props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()),
        calls: Default::default(),
        push: broadcast::channel(16).0,
    });
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let f2 = f.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let f = f2.clone();
            tokio::spawn(async move {
                let (r, mut w) = s.into_split();
                let mut lines = BufReader::new(r).lines();
                let mut rx = f.push.subscribe();
                loop {
                    tokio::select! {
                        l = lines.next_line() => {
                            let Ok(Some(l)) = l else { break };
                            let v: Value = serde_json::from_str(&l).unwrap();
                            let m = v["method"].as_str().unwrap().to_owned();
                            let params = v["params"].as_array().cloned().unwrap_or_default();
                            let result: Vec<Value> = if m == "get_prop" {
                                let p = f.props.lock();
                                params.iter().map(|k| json!(p.get(k.as_str().unwrap()).cloned().unwrap_or_default())).collect()
                            } else {
                                vec![json!("ok")]
                            };
                            f.calls.lock().push((m, params));
                            let _ = w.write_all(format!("{}\r\n", json!({"id": v["id"], "result": result})).as_bytes()).await;
                        }
                        m = rx.recv() => {
                            let Ok(m) = m else { break };
                            if m == "close" { break }
                            let _ = w.write_all(m.as_bytes()).await;
                        }
                    }
                }
            });
        }
    });
    (addr, f)
}

use crate::testkit::hub;

async fn setup(h: &Arc<Hub>, opts: Value) -> Result<()> {
    let entry =
        ConfigEntry { entry_id: "e".into(), domain: "yeelight".into(), title: "Yeelight".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
    Yeelight.setup(&mut SetupCtx::new(h.clone(), entry)).await
}

async fn wait_state(h: &Arc<Hub>, id: &str, secs: u64, f: impl Fn(&crate::core::State) -> bool) -> crate::core::State {
    for _ in 0..secs * 50 {
        if let Some(s) = h.states.get(id) {
            if f(&s) {
                return s;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout waiting for {id}: {:?}", h.states.get(id));
}

async fn call(h: &Arc<Hub>, domain: &str, svc: &str, id: &str, data: Value) {
    h.call_service(domain, svc, Target::entities([id.to_owned()]), data.as_object().cloned().unwrap(), Context::new()).await.unwrap();
}

#[tokio::test]
async fn color_bulb_end_to_end() {
    let (addr, f) = fake(&[
        ("power", "on"),
        ("bright", "50"),
        ("ct", "4000"),
        ("rgb", "16711680"),
        ("hue", "0"),
        ("sat", "100"),
        ("color_mode", "2"),
        ("flowing", "0"),
        ("name", "Desk"),
    ])
    .await;
    let (h, _d) = hub();
    setup(&h, json!({"host": addr, "model": "color4", "device_id": "0x000000000015243F", "fw_ver": "26", "scan_interval": 3600})).await.unwrap();
    let lights = h.states.domain("light");
    assert_eq!(lights.len(), 1);
    assert!(h.states.domain("switch").is_empty());
    let id = lights[0].entity_id.clone();
    let s = &lights[0];
    assert_eq!((s.state.as_str(), s.attributes["friendly_name"].clone()), ("on", json!("Desk")));
    assert_eq!(
        (s.attributes["color_mode"].clone(), s.attributes["color_temp_kelvin"].clone(), s.attributes["brightness"].clone()),
        (json!("color_temp"), json!(4000), json!(128))
    );
    assert!(s.attributes["effect_list"].as_array().unwrap().contains(&json!("Disco")));
    assert_eq!(s.attributes["min_color_temp_kelvin"], 1700);
    let dev = h.registry.devices().into_iter().find(|d| d.platform == "yeelight").unwrap();
    assert_eq!((dev.model.as_deref(), dev.sw_version.as_deref(), dev.identifiers.clone()), (Some("color4"), Some("26"), vec!["0x000000000015243f".to_owned()]));

    call(&h, "light", "turn_on", &id, json!({"brightness_pct": 30, "hs_color": [120, 50], "transition": 1})).await;
    assert_eq!(f.calls(), vec!["set_hsv [120,50,\"smooth\",1000]", "set_bright [30,\"smooth\",1000]"]);
    let s = h.states.get(&id).unwrap();
    assert_eq!(
        (s.attributes["color_mode"].clone(), s.attributes["hs_color"].clone(), s.attributes["brightness"].clone()),
        (json!("hs"), json!([120.0, 50.0]), json!(77))
    );

    // Bulb pushes a change (e.g. the wall app turned it off).
    f.push.send("{\"method\":\"props\",\"params\":{\"power\":\"off\"}}\r\n".into()).unwrap();
    wait_state(&h, &id, 2, |s| s.state == "off").await;

    f.calls.lock().clear();
    call(&h, "light", "turn_on", &id, json!({"effect": "Police"})).await;
    assert_eq!(f.calls(), vec!["set_power [\"on\",\"smooth\",300]", "start_cf [0,0,\"300,1,16711680,100,300,1,255,100\"]"]);
    assert_eq!(h.states.get(&id).unwrap().attributes["effect"], "Police");
    f.calls.lock().clear();
    call(&h, "light", "turn_off", &id, json!({"transition": 0})).await;
    assert_eq!(f.calls(), vec!["set_power [\"off\",\"sudden\",0]"]);

    // Connection drop: unavailable, then back after the reconnect (2 s backoff).
    f.props.lock().insert("power".into(), "on".into());
    f.push.send("close".into()).unwrap();
    wait_state(&h, &id, 2, |s| s.state == "unavailable").await;
    wait_state(&h, &id, 6, |s| s.state == "on").await;
}

#[tokio::test]
async fn ceiling_with_ambilight_and_nightlight() {
    let (addr, f) = fake(&[
        ("power", "on"),
        ("bright", "80"),
        ("ct", "3000"),
        ("color_mode", "2"),
        ("nl_br", "10"),
        ("active_mode", "1"),
        ("bg_power", "on"),
        ("bg_bright", "40"),
        ("bg_rgb", "255"),
        ("bg_lmode", "1"),
    ])
    .await;
    let (h, _d) = hub();
    setup(&h, json!({"host": addr, "name": "Ceiling", "scan_interval": 3600})).await.unwrap();
    let main = wait_state(&h, "light.ceiling", 1, |_| true).await;
    assert_eq!((main.attributes["brightness"].clone(), main.attributes["supported_color_modes"].clone()), (json!(26), json!(["color_temp"])));
    let bg = h.states.get("light.ceiling_ambilight").unwrap();
    assert_eq!((bg.state.as_str(), bg.attributes["rgb_color"].clone(), bg.attributes["brightness"].clone()), ("on", json!([0, 0, 255]), json!(102)));
    assert_eq!(h.states.get("switch.ceiling_nightlight").unwrap().state, "on");
    let dev = h.registry.devices().into_iter().find(|d| d.platform == "yeelight").unwrap();
    assert_eq!(dev.model.as_deref(), Some("ceiling"));

    call(&h, "switch", "turn_off", "switch.ceiling_nightlight", json!({})).await;
    call(&h, "light", "turn_on", "light.ceiling_ambilight", json!({"rgb_color": [255, 0, 0]})).await;
    call(&h, "light", "turn_on", "light.ceiling", json!({"color_temp_kelvin": 9000})).await;
    assert_eq!(f.calls(), vec!["set_power [\"on\",\"smooth\",500,1]", "bg_set_rgb [16711680,\"smooth\",300]", "set_ct_abx [6500,\"smooth\",300]"]);
    assert_eq!(h.states.get("switch.ceiling_nightlight").unwrap().state, "off");
    assert_eq!(h.states.get("light.ceiling_ambilight").unwrap().attributes["rgb_color"], json!([255, 0, 0]));
    assert_eq!(h.states.get("light.ceiling").unwrap().attributes["brightness"], json!(204));
}

#[tokio::test]
async fn unreachable_setup_fails() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    drop(l);
    let (h, _d) = hub();
    let e = setup(&h, json!({"host": addr})).await.unwrap_err();
    assert!(format!("{e:#}").contains("LAN Control"), "{e:#}");
}

#[tokio::test]
async fn scan_local_responder() {
    let dev = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = dev.local_addr().unwrap();
    tokio::spawn(async move {
        let mut b = [0u8; 512];
        let (n, from) = dev.recv_from(&mut b).await.unwrap();
        assert!(String::from_utf8_lossy(&b[..n]).contains("ST: wifi_bulb"));
        let reply = NOTIFY.replace("NOTIFY * HTTP/1.1", "HTTP/1.1 200 OK").replace("192.168.1.239", "127.0.0.1");
        dev.send_to(reply.as_bytes(), from).await.unwrap();
        dev.send_to(reply.as_bytes(), from).await.unwrap();
    });
    let r = scan_with(&[target], Duration::from_millis(300)).await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].name.as_str(), r[0].host.as_str(), r[0].model.as_deref()), ("my_bulb", "127.0.0.1", Some("color")));
    assert_eq!((r[0].options["host"].clone(), r[0].options["device_id"].clone()), (json!("127.0.0.1"), json!("0x000000000015243f")));
}

#[test]
fn a_huge_advert_lifetime_is_capped() {
    for age in ["18446744073709551615", "9223372036854775807"] {
        let a = parse_advert(&NOTIFY.replace("max-age=3600", &format!("max-age={age}"))).unwrap();
        assert!(found(&a).ttl.unwrap() <= Duration::from_secs(2 * 86_400), "{age}");
    }
}
