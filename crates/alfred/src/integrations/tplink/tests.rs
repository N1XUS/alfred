use super::device::*;
use super::protocol::*;
use super::*;
use crate::core::Context;
use crate::integrations::ConfigEntry;
use axum::body::Bytes;
use axum::extract::{Query, State as AxState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::Router;
use chrono::Datelike;
use num_bigint::BigUint;
use serde_json::Map;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::testkit::hub;

async fn setup(h: &Arc<Hub>, opts: Value) -> Result<()> {
    let entry =
        ConfigEntry { entry_id: "e".into(), domain: "tplink".into(), title: "TP-Link".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
    let mut ctx = SetupCtx::new(h.clone(), entry);
    Tplink.setup(&mut ctx).await
}

fn d(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

async fn call(h: &Arc<Hub>, domain: &str, service: &str, id: &str, data: Value) {
    h.call_service(domain, service, crate::core::Target::entities([id.to_owned()]), d(data), Context::new()).await.unwrap();
}

async fn wait_for(f: impl Fn() -> bool) -> bool {
    for _ in 0..60 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

// ---------------------------------------------------------------- fixtures

fn hs110() -> Value {
    json!({"sw_ver": "1.5.6 Build 191125 Rel.135209", "hw_ver": "2.0", "type": "IOT.SMARTPLUGSWITCH", "model": "HS110(EU)", "mac": "50:C7:BF:00:11:22",
        "deviceId": "8006AF35494E7DB13DDE9B8F40D8F7B11B6F8A41", "alias": "Kettle", "dev_name": "Smart Wi-Fi Plug With Energy Monitoring",
        "icon_hash": "", "relay_state": 1, "on_time": 1234, "active_mode": "none", "feature": "TIM:ENE", "updating": 0, "rssi": -55, "led_off": 0, "latitude_i": 0, "longitude_i": 0})
}

fn kl130() -> Value {
    json!({"sw_ver": "1.8.11 Build 191113 Rel.105336", "hw_ver": "1.0", "model": "KL130(EU)", "description": "Smart Wi-Fi LED Bulb with Color Changing", "alias": "Lamp",
        "mic_type": "IOT.SMARTBULB", "dev_state": "normal", "mic_mac": "1C3BF3001122", "deviceId": "801200814AD69370AC59DE5501319C051AF409C3",
        "is_dimmable": 1, "is_color": 1, "is_variable_color_temp": 1,
        "light_state": {"on_off": 0, "dft_on_state": {"mode": "normal", "hue": 0, "saturation": 0, "color_temp": 2700, "brightness": 50}}, "rssi": -60})
}

fn hs300() -> Value {
    json!({"sw_ver": "1.0.19 Build 200224 Rel.090814", "hw_ver": "1.0", "model": "HS300(US)", "deviceId": "80067B24A755F99C4D6C1807455E09F91AB7B2AA", "alias": "Strip",
        "mac": "B0:BE:76:00:11:22", "feature": "TIM:ENE", "led_off": 0, "child_num": 2, "mic_type": "IOT.SMARTPLUGSWITCH",
        "children": [{"id": "80067B24A755F99C4D6C1807455E09F91AB7B2AA00", "state": 1, "alias": "TV", "on_time": 10}, {"id": "01", "state": 0, "alias": "", "on_time": 0}]})
}

fn p110() -> Value {
    json!({"device_id": "80223A1C8A49D6B8DF64CA1A2F0D3D3E21D0F2D1", "fw_ver": "1.1.3 Build 220803 Rel.164542", "hw_ver": "1.0", "type": "SMART.TAPOPLUG", "model": "P110",
        "mac": "5C-A6-E6-00-11-22", "hw_id": "x", "fw_id": "x", "oem_id": "x", "overheated": false, "ip": "192.168.0.5", "time_diff": 60, "ssid": "", "rssi": -50, "signal_level": 3,
        "latitude": 0, "longitude": 0, "lang": "en_US", "avatar": "plug", "region": "Europe/Berlin", "specs": "", "nickname": "Q29mZmVl", "has_set_location_info": false,
        "device_on": false, "on_time": 0, "default_states": {"type": "last_states", "state": {}}, "power_protection_status": "normal"})
}

fn l530(on: bool, bri: u8, hue: u32, sat: u32, ct: u32) -> Value {
    json!({"device_id": "802A", "fw_ver": "1.1.6 Build 220712 Rel.112212", "hw_ver": "2.0", "type": "SMART.TAPOBULB", "model": "L530", "mac": "AC-15-A2-00-11-22",
        "nickname": "RGVzayBsYW1w", "device_on": on, "brightness": bri, "hue": hue, "saturation": sat, "color_temp": ct, "color_temp_range": [2500, 6500],
        "dynamic_light_effect_enable": false, "default_states": {"type": "last_states"}})
}

// ---------------------------------------------------------------- protocol vectors

#[test]
fn xor_vector() {
    let enc = xor_encrypt(br#"{"system":{"get_sysinfo":{}}}"#);
    assert_eq!(hex::encode(&enc), "d0f281f88bff9af7d5ef94b6d1b4c09fec95e68fe187e8caf08bf68bf6");
    assert_eq!(xor_decrypt(&enc), br#"{"system":{"get_sysinfo":{}}}"#);
}

#[test]
fn klap_handshake_vectors() {
    // Expected values computed independently with python3 hashlib.
    let (l, r): (Vec<u8>, Vec<u8>) = ((0..16).collect(), (16..32).collect());
    let c = Creds { user: "user@example.com".into(), pass: "secret".into() };
    let a1 = klap_auth_hash(false, &c);
    assert_eq!(hex::encode(&a1), "9d6ce791ce44316e9e52fc1bc9d36496");
    assert_eq!(hex::encode(klap_hs1_hash(false, &l, &r, &a1)), "c2d456076f946c707000874d2e226a1c09e89a21e459272b8ec0f01cdaf774cf");
    assert_eq!(hex::encode(klap_hs2_payload(false, &l, &r, &a1)), "50ef3325d42cd7c999aa9e47e8cb0f8a7f6f239f1d51b39d46d581a4bb75c8c5");
    let a2 = klap_auth_hash(true, &c);
    assert_eq!(hex::encode(&a2), "b039216532fc844e9ae0cc8fe3ea911c9ba09c641bb96a3e1f776d93f7b5ae9b");
    assert_eq!(hex::encode(klap_hs1_hash(true, &l, &r, &a2)), "8ed3b905e654fbee23900d0244156a33029c025b71b03bfcc601eff33aaebb70");
    assert_eq!(hex::encode(klap_hs2_payload(true, &l, &r, &a2)), "1e590e7a4dc128da48ed17e06fe23ddb6ec646bb6da2eb00708d590f194201d7");
    assert_eq!(hex::encode(klap_auth_hash(false, &Creds::default())), "5873dd45edd01f09c1ef2e7819369e8e");
    let cands = candidates(Some("a@b.c".into()), Some("pw".into()));
    assert_eq!(cands.len(), 4);
    assert_eq!(cands[1], Creds::default());
    assert_eq!(candidates(None, None).len(), 3);
}

#[test]
fn klap_request_encryption() {
    let (l, r): (Vec<u8>, Vec<u8>) = ((0..16).collect(), (16..32).collect());
    let a2 = klap_auth_hash(true, &Creds { user: "user@example.com".into(), pass: "secret".into() });
    let mut s = KlapSession::new(&l, &r, &a2);
    assert_eq!(s.seq, -903964344);
    let (body, seq) = s.encrypt(br#"{"method":"get_device_info"}"#);
    assert_eq!(seq, -903964343);
    // openssl enc -aes-128-cbc + sha256(sig + seq + ct), computed in python3.
    assert_eq!(hex::encode(&body[32..]), "1119b459358000bec16c976ef226a249c491bf18064c9319a51d85792116a683");
    assert_eq!(hex::encode(&body[..32]), "81da24b0a1db4c9ec2fd895b347d416921d7f7a822457b501a52072e5f9acebf");
    assert!(s.verify(seq, &body));
    assert_eq!(s.decrypt(&body).unwrap(), br#"{"method":"get_device_info"}"#);
    // Device side mirrors the session and decrypts at the same seq.
    let mut dev = KlapSession::new(&l, &r, &a2);
    dev.seq = seq;
    assert_eq!(dev.decrypt(&body).unwrap(), br#"{"method":"get_device_info"}"#);
}

#[test]
fn aes_passthrough_round_trip() {
    let s = AesSession::from_key_iv(&(0..32).collect::<Vec<u8>>()).unwrap();
    let ct = s.encrypt(br#"{"method":"get_device_info"}"#);
    assert_eq!(s.decrypt(&ct).unwrap(), br#"{"method":"get_device_info"}"#);
    assert!(AesSession::from_key_iv(&[0u8; 16]).is_err());
}

#[test]
fn rsa_pkcs1_round_trip() {
    assert!(rsa::is_probable_prime(&BigUint::from(1_000_000_007u32), 8));
    assert!(!rsa::is_probable_prime(&BigUint::from(561u32), 8)); // Carmichael
    assert!(!rsa::is_probable_prime(&(BigUint::from(1_000_000_007u32) * BigUint::from(998_244_353u32)), 8));
    let k = rsa::RsaKey::generate(512);
    assert_eq!(k.n.bits(), 512);
    let pem = k.public_pem();
    assert!(pem.starts_with("-----BEGIN PUBLIC KEY-----\nMFwwDQYJKoZIhvcNAQEBBQADSwAwSAJB"), "{pem}");
    let (n, e) = rsa::parse_public_pem(&pem).unwrap();
    assert_eq!((&n, e.clone()), (&k.n, BigUint::from(65537u32)));
    let secret: Vec<u8> = (100..132).collect();
    let ct = rsa::encrypt(&n, &e, &secret);
    assert_eq!(k.decrypt(&ct).unwrap(), secret);
    assert!(k.decrypt(&ct[1..]).is_err());
}

#[test]
fn tdp_probe_header() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    let q = tdp_query("PEM");
    let body = br#"{"params":{"rsa_key":"PEM"}}"#;
    assert_eq!(&q[..4], &[2, 0, 0, 1]);
    assert_eq!(u16::from_be_bytes([q[4], q[5]]) as usize, body.len());
    assert_eq!(&q[6..8], &[0x11, 0]);
    assert_eq!(&q[16..], body);
    let mut chk = q.clone();
    chk[12..16].copy_from_slice(&0x5A6B_7C8Du32.to_be_bytes());
    assert_eq!(u32::from_be_bytes(q[12..16].try_into().unwrap()), crc32(&chk));
}

// ---------------------------------------------------------------- model parsing

#[test]
fn iot_plug_with_emeter() {
    let i = parse_iot(&hs110());
    assert_eq!((i.name.as_str(), i.model.as_str(), i.on, i.led, i.has_emeter, i.caps.is_none()), ("Kettle", "HS110(EU)", true, Some(true), true, true));
    let e = parse_iot_emeter(
        &json!({"get_realtime": {"current": 0.45, "voltage": 230.1, "power": 103.5, "total": 12.345, "err_code": 0}, "get_daystat": {"day_list": [{"year": 2026, "month": 12, "day": 5, "energy": 0.9}, {"year": 2026, "month": 12, "day": 6, "energy": 0.25}]}}),
        6,
    );
    assert_eq!(e, Emeter { power: Some(103.5), voltage: Some(230.1), current: Some(0.45), today: Some(0.25), total: Some(12.345) });
    // Newer firmware: milli-units.
    let e = parse_iot_emeter(
        &json!({"get_realtime": {"current_ma": 450, "voltage_mv": 230100, "power_mw": 103500, "total_wh": 12345}, "get_daystat": {"day_list": []}}),
        6,
    );
    assert_eq!((e.power, e.voltage, e.current, e.total, e.today), (Some(103.5), Some(230.1), Some(0.45), Some(12.345), Some(0.0)));
    let mut i = i;
    i.emeter = Some(e);
    let r = readings(&i, "Kettle");
    let keys: Vec<&str> = r.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["main", "led", "power", "today", "total", "voltage", "current"]);
    assert_eq!(r[2].state, "103.5");
    assert_eq!(r[3].attrs["state_class"], "total_increasing");
    assert!(iot_check(&json!({"system": {"set_relay_state": {"err_code": 0}}})).is_ok());
    assert!(iot_check(&json!({"system": {"set_relay_state": {"err_code": -2, "err_msg": "member not support"}}})).is_err());
}

#[test]
fn iot_bulb_and_strip() {
    let i = parse_iot(&kl130());
    assert!(!i.on);
    assert_eq!(i.mac, "1C3BF3001122");
    let caps = i.caps.clone().unwrap();
    assert_eq!((caps.modes.clone(), caps.min_kelvin, caps.max_kelvin), (vec!["color_temp", "hs"], 2500, 9000));
    assert_eq!((i.light.brightness, i.light.kelvin), (Some(128), Some(2700)));
    let r = readings(&i, "Lamp");
    assert_eq!((r[0].domain, r[0].state.as_str()), ("light", "off"));
    let mut i = i;
    let req = command(&mut i, &Target::Main, "turn_on", &d(json!({"hs_color": [120, 50], "brightness_pct": 40, "transition": 1}))).unwrap();
    assert_eq!(
        req,
        json!({"smartlife.iot.smartbulb.lightingservice": {"transition_light_state": {"on_off": 1, "brightness": 40, "hue": 120, "saturation": 50, "color_temp": 0, "ignore_default": 1, "transition_period": 1000}}})
    );
    assert_eq!((i.on, i.light.mode, i.light.hs), (true, Some("hs"), Some((120.0, 50.0))));
    let req = command(&mut i, &Target::Main, "turn_on", &d(json!({"color_temp_kelvin": 12000}))).unwrap();
    assert_eq!(req["smartlife.iot.smartbulb.lightingservice"]["transition_light_state"]["color_temp"], 9000);
    let req = command(&mut i, &Target::Main, "turn_off", &Map::new()).unwrap();
    assert_eq!(req, json!({"smartlife.iot.smartbulb.lightingservice": {"transition_light_state": {"on_off": 0}}}));
    // KL430 light strip uses its own service.
    let mut s = kl130();
    s["model"] = json!("KL430(US)");
    s["light_state"] = json!({"on_off": 1, "mode": "normal", "hue": 200, "saturation": 80, "color_temp": 0, "brightness": 100});
    let mut i = parse_iot(&s);
    assert!(i.strip);
    assert_eq!((i.light.mode, i.light.hs), (Some("hs"), Some((200.0, 80.0))));
    let req = command(&mut i, &Target::Main, "turn_on", &d(json!({"brightness": 255}))).unwrap();
    assert_eq!(req, json!({"smartlife.iot.lightStrip": {"set_light_state": {"on_off": 1, "brightness": 100, "ignore_default": 1}}}));
    // HS220 dimmer.
    let mut i = parse_iot(
        &json!({"model": "HS220(US)", "type": "IOT.SMARTPLUGSWITCH", "relay_state": 0, "brightness": 30, "mac": "AA:BB:CC:00:00:01", "alias": "Hall"}),
    );
    assert!(i.dimmer);
    let req = command(&mut i, &Target::Main, "turn_on", &d(json!({"brightness_pct": 70}))).unwrap();
    assert_eq!(req, json!({"system": {"set_relay_state": {"state": 1}}, "smartlife.iot.dimmer": {"set_brightness": {"brightness": 70}}}));
}

#[test]
fn iot_power_strip_children() {
    let mut i = parse_iot(&hs300());
    assert_eq!(i.children.len(), 2);
    assert_eq!((i.children[0].suffix.as_str(), i.children[0].name.as_str(), i.children[0].on), ("00", "TV", true));
    assert_eq!(i.children[1].id, "80067B24A755F99C4D6C1807455E09F91AB7B2AA01");
    assert_eq!(i.children[1].name, "Socket 2");
    i.children[0].emeter = Some(Emeter { power: Some(50.0), ..Default::default() });
    let keys: Vec<String> = readings(&i, "Strip").into_iter().map(|r| r.key).collect();
    assert_eq!(keys, ["led", "child_00", "child_00_power", "child_01"]);
    let id = i.children[1].id.clone();
    let req = command(&mut i, &Target::Child(id.clone()), "turn_on", &Map::new()).unwrap();
    assert_eq!(req, json!({"context": {"child_ids": [id]}, "system": {"set_relay_state": {"state": 1}}}));
    assert!(i.children[1].on);
    let req = command(&mut i, &Target::Led, "turn_off", &Map::new()).unwrap();
    assert_eq!(req, json!({"system": {"set_led_off": {"off": 1}}}));
}

#[test]
fn smart_plug_bulb_and_children() {
    let mut i = parse_smart(&p110());
    assert_eq!((i.name.as_str(), i.model.as_str(), i.on, i.caps.is_none()), ("Coffee", "P110", false, true));
    i.emeter = Some(parse_smart_energy(
        &json!({"today_runtime": 30, "month_runtime": 300, "today_energy": 120, "month_energy": 2000, "current_power": 15300}),
        Some(&json!({"current_ma": 120, "voltage_mv": 231500, "power_mw": 15400, "energy_wh": 34567})),
    ));
    assert_eq!(i.emeter, Some(Emeter { power: Some(15.4), voltage: Some(231.5), current: Some(0.12), today: Some(0.12), total: Some(34.567) }));
    assert_eq!(parse_smart_energy(&json!({"today_energy": 120, "current_power": 15300}), None).power, Some(15.3));
    let req = command(&mut i, &Target::Main, "turn_on", &Map::new()).unwrap();
    assert_eq!((req["method"].as_str(), &req["params"]), (Some("set_device_info"), &json!({"device_on": true})));
    assert!(command(&mut i, &Target::Led, "turn_on", &Map::new()).is_err());

    let mut b = parse_smart(&l530(true, 80, 0, 0, 4000));
    assert_eq!(b.name, "Desk lamp");
    assert_eq!((b.light.mode, b.light.kelvin, b.light.brightness), (Some("color_temp"), Some(4000), Some(204)));
    let caps = b.caps.clone().unwrap();
    assert_eq!((caps.modes.clone(), caps.min_kelvin, caps.max_kelvin), (vec!["color_temp", "hs"], 2500, 6500));
    let b2 = parse_smart(&l530(true, 50, 240, 100, 0));
    assert_eq!((b2.light.mode, b2.light.hs), (Some("hs"), Some((240.0, 100.0))));
    let req = command(&mut b, &Target::Main, "turn_on", &d(json!({"hs_color": [30, 90], "brightness": 128}))).unwrap();
    assert_eq!(req["params"], json!({"brightness": 50, "hue": 30, "saturation": 90, "color_temp": 0, "device_on": true}));

    let mut ps =
        parse_smart(&json!({"model": "P300", "type": "SMART.TAPOPLUG", "device_on": true, "mac": "AA-BB-CC-00-00-02", "nickname": "UG93ZXIgc3RyaXA="}));
    ps.children = parse_smart_children(
        &json!({"child_device_list": [{"device_id": "8022C0", "position": 1, "device_on": true, "nickname": "TGFtcA=="}, {"device_id": "8022C1", "position": 2, "device_on": false, "nickname": ""}], "start_index": 0, "sum": 2}),
    );
    assert_eq!((ps.children[0].name.as_str(), ps.children[1].name.as_str(), ps.children[1].suffix.as_str()), ("Lamp", "Socket 2", "02"));
    let req = command(&mut ps, &Target::Child("8022C1".into()), "turn_on", &Map::new()).unwrap();
    assert_eq!(
        (req["method"].as_str(), &req["params"]),
        (Some("control_child"), &json!({"device_id": "8022C1", "requestData": {"method": "set_device_info", "params": {"device_on": true}}}))
    );
    let keys: Vec<String> = readings(&ps, "Power strip").into_iter().map(|r| r.key).collect();
    assert_eq!(keys, ["child_01", "child_02"]);
}

// ---------------------------------------------------------------- fake XOR plug

type Log = Arc<Mutex<Vec<Value>>>;

/// HS110 over XOR/TCP: answers sysinfo, relay, LED and emeter requests.
async fn fake_xor(state: Arc<Mutex<Value>>, log: Log) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let h = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let (state, log) = (state.clone(), log.clone());
            tokio::spawn(async move {
                let Ok(n) = s.read_u32().await else { return };
                let mut b = vec![0u8; n as usize];
                s.read_exact(&mut b).await.unwrap();
                let req: Value = serde_json::from_slice(&xor_decrypt(&b)).unwrap();
                log.lock().push(req.clone());
                let mut resp = json!({});
                for (module, m) in req.as_object().unwrap() {
                    for (method, p) in m.as_object().unwrap() {
                        let st = &mut *state.lock();
                        let r = match (module.as_str(), method.as_str()) {
                            ("system", "get_sysinfo") => st["sys"].clone(),
                            ("system", "set_relay_state") => {
                                st["sys"]["relay_state"] = p["state"].clone();
                                json!({"err_code": 0})
                            }
                            ("system", "set_led_off") => {
                                st["sys"]["led_off"] = p["off"].clone();
                                json!({"err_code": 0})
                            }
                            ("emeter", "get_realtime") => st["realtime"].clone(),
                            ("emeter", "get_daystat") => {
                                json!({"day_list": [{"year": p["year"], "month": p["month"], "day": chrono::Utc::now().day(), "energy_wh": 321}], "err_code": 0})
                            }
                            _ => json!({"err_code": -1, "err_msg": "module not support"}),
                        };
                        resp[module][method] = r;
                    }
                }
                let body = xor_encrypt(resp.to_string().as_bytes());
                let _ = s.write_all(&(body.len() as u32).to_be_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    (addr, h)
}

#[tokio::test]
async fn xor_plug_end_to_end() {
    let state = Arc::new(Mutex::new(
        json!({"sys": hs110(), "realtime": {"current_ma": 450, "voltage_mv": 230100, "power_mw": 103500, "total_wh": 12345, "err_code": 0}}),
    ));
    let log: Log = Default::default();
    let (addr, server) = fake_xor(state.clone(), log.clone()).await;
    let (h, _d) = hub();
    setup(&h, json!({"host": "127.0.0.1", "port": addr.port(), "scan_interval": 0.2})).await.unwrap();
    let sw = h.states.domain("switch");
    let main = sw.iter().find(|s| s.attributes["friendly_name"] == "Kettle").unwrap().entity_id.clone();
    let led = sw.iter().find(|s| s.attributes["friendly_name"] == "Kettle LED").unwrap().entity_id.clone();
    assert_eq!(h.states.get(&main).unwrap().state, "on");
    let sensors = h.states.domain("sensor");
    let find = |dc: &str| sensors.iter().filter(|s| s.attributes["device_class"] == dc).map(|s| s.state.clone()).collect::<Vec<_>>();
    assert_eq!(find("power"), ["103.5"]);
    assert_eq!(find("voltage"), ["230.1"]);
    assert_eq!(find("current"), ["0.45"]);
    let mut energy = find("energy");
    energy.sort();
    assert_eq!(energy, ["0.321", "12.345"]);
    let dev = h.registry.devices().into_iter().find(|d| d.id == "tplink_50_c7_bf_00_11_22").expect("device");
    assert_eq!(
        (dev.model.as_deref(), dev.sw_version.as_deref(), dev.identifiers.clone()),
        (Some("HS110(EU) (hw 2.0)"), Some("1.5.6 Build 191125 Rel.135209"), vec!["50:c7:bf:00:11:22".to_string()])
    );

    call(&h, "switch", "turn_off", &main, json!({})).await;
    assert!(log.lock().iter().any(|r| r == &json!({"system": {"set_relay_state": {"state": 0}}})));
    assert_eq!(h.states.get(&main).unwrap().state, "off");
    call(&h, "switch", "turn_off", &led, json!({})).await;
    assert_eq!(state.lock()["sys"]["led_off"], 1);
    assert_eq!(h.states.get(&led).unwrap().state, "off");

    // Change on the device (button press) → picked up by the poll.
    state.lock()["sys"]["relay_state"] = json!(1);
    state.lock()["realtime"]["power_mw"] = json!(5000);
    assert!(wait_for(|| h.states.get(&main).unwrap().state == "on").await);
    assert!(wait_for(|| h.states.domain("sensor").iter().any(|s| s.state == "5")).await);

    // Device goes away → unavailable.
    server.abort();
    let _ = server.await;
    assert!(wait_for(|| h.states.get(&main).unwrap().state == "unavailable").await);
}

#[tokio::test]
async fn unreachable_fails_setup() {
    let (h, _d) = hub();
    let e = setup(&h, json!({"host": "127.0.0.1:1", "port": 1})).await.unwrap_err();
    assert!(format!("{e:#}").contains("cannot reach"), "{e:#}");
    assert!(h.states.domain("switch").is_empty());
}

// ---------------------------------------------------------------- fake KLAP Tapo bulb

#[derive(Default)]
struct KlapDev {
    auth: Vec<u8>,
    local: Vec<u8>,
    remote: Vec<u8>,
    session: Option<KlapSession>,
    bulb: Value,
    log: Vec<Value>,
    /// Some = act as a Tapo H100 hub (see `hub_reply`).
    hub: Option<Value>,
}

type Klap = Arc<Mutex<KlapDev>>;

async fn hs1(AxState(st): AxState<Klap>, body: Bytes) -> impl IntoResponse {
    let mut d = st.lock();
    d.local = body.to_vec();
    d.remote = (50..66).collect();
    let mut out = d.remote.clone();
    out.extend(klap_hs1_hash(true, &d.local, &d.remote, &d.auth));
    ([("set-cookie", "TP_SESSIONID=ABC123;TIMEOUT=86400")], out)
}

async fn hs2(AxState(st): AxState<Klap>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let mut d = st.lock();
    let ok =
        headers.get("cookie").and_then(|c| c.to_str().ok()) == Some("TP_SESSIONID=ABC123") && body[..] == klap_hs2_payload(true, &d.local, &d.remote, &d.auth);
    if ok {
        d.session = Some(KlapSession::new(&d.local, &d.remote, &d.auth));
        StatusCode::OK
    } else {
        StatusCode::FORBIDDEN
    }
}

async fn klap_req(AxState(st): AxState<Klap>, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Result<Vec<u8>, StatusCode> {
    let mut d = st.lock();
    let seq: i32 = q["seq"].parse().unwrap();
    let mut s = d.session.clone().ok_or(StatusCode::FORBIDDEN)?;
    s.seq = seq;
    if !s.verify(seq, &body) {
        return Err(StatusCode::FORBIDDEN);
    }
    let req: Value = serde_json::from_slice(&s.decrypt(&body).map_err(|_| StatusCode::BAD_REQUEST)?).unwrap();
    d.log.push(req.clone());
    if let Some(mut hub) = d.hub.take() {
        let resp = hub_reply(&mut hub, &req);
        d.hub = Some(hub);
        s.seq = seq - 1;
        return Ok(s.encrypt(resp.to_string().as_bytes()).0);
    }
    let resp = match req["method"].as_str().unwrap_or("") {
        "get_device_info" => json!({"error_code": 0, "result": d.bulb}),
        "set_device_info" => {
            for (k, v) in req["params"].as_object().unwrap() {
                d.bulb[k] = v.clone();
            }
            json!({"error_code": 0})
        }
        _ => json!({"error_code": -1}),
    };
    s.seq = seq - 1;
    Ok(s.encrypt(resp.to_string().as_bytes()).0)
}

#[tokio::test]
async fn klap_tapo_bulb_end_to_end() {
    let creds = Creds { user: "me@example.com".into(), pass: "pw".into() };
    let st: Klap = Arc::new(Mutex::new(KlapDev { auth: klap_auth_hash(true, &creds), bulb: l530(true, 80, 0, 0, 4000), ..Default::default() }));
    let app =
        Router::new().route("/app/handshake1", post(hs1)).route("/app/handshake2", post(hs2)).route("/app/request", post(klap_req)).with_state(st.clone());
    let addr = crate::testkit::serve(app).await;
    let (h, _d) = hub();
    // Wrong password → clear auth error (no fallback creds match either).
    let e = setup(&h, json!({"host": addr.to_string(), "username": "me@example.com", "password": "nope"})).await.unwrap_err();
    assert!(format!("{e:#}").contains("authentication failed"), "{e:#}");
    // Auto mode with host:port skips XOR and finds KLAP v2.
    setup(&h, json!({"host": addr.to_string(), "username": "me@example.com", "password": "pw", "scan_interval": 0.2})).await.unwrap();
    let lights = h.states.domain("light");
    assert_eq!(lights.len(), 1);
    let l0 = &lights[0];
    assert_eq!((l0.state.as_str(), l0.attributes["friendly_name"].as_str()), ("on", Some("Desk lamp")));
    assert_eq!(
        (l0.attributes["color_mode"].as_str(), l0.attributes["color_temp_kelvin"].as_u64(), l0.attributes["brightness"].as_u64()),
        (Some("color_temp"), Some(4000), Some(204))
    );
    assert_eq!(l0.attributes["min_color_temp_kelvin"], 2500);
    assert!(h.states.domain("sensor").is_empty(), "bulb has no energy meter");
    let id = l0.entity_id.clone();

    call(&h, "light", "turn_on", &id, json!({"brightness_pct": 30, "hs_color": [200, 70]})).await;
    let set = st.lock().log.iter().find(|r| r["method"] == "set_device_info").cloned().unwrap();
    assert_eq!(set["params"], json!({"brightness": 30, "hue": 200, "saturation": 70, "color_temp": 0, "device_on": true}));
    let s = h.states.get(&id).unwrap();
    assert_eq!(
        (s.attributes["color_mode"].as_str(), s.attributes["hs_color"].clone(), s.attributes["brightness"].as_u64()),
        (Some("hs"), json!([200.0, 70.0]), Some(77))
    );

    // Change from the app → poll picks it up; a lost session (device reboot) re-handshakes.
    {
        let mut d = st.lock();
        d.bulb["device_on"] = json!(false);
        d.session = None;
    }
    assert!(wait_for(|| h.states.get(&id).unwrap().state == "off").await);
    call(&h, "light", "turn_on", &id, json!({})).await;
    assert_eq!(st.lock().bulb["device_on"], true);
    assert_eq!(h.states.get(&id).unwrap().state, "on");
}

// ---------------------------------------------------------------- fake AES (securePassthrough) plug

#[derive(Default)]
struct AesDev {
    s: Option<AesSession>,
    log: Vec<String>,
    plug: Value,
}

async fn aes_app(AxState(st): AxState<Arc<Mutex<AesDev>>>, Query(q): Query<HashMap<String, String>>, body: Bytes) -> impl IntoResponse {
    let v: Value = serde_json::from_slice(&body).unwrap();
    let mut d = st.lock();
    if v["method"] == "handshake" {
        let (n, e) = rsa::parse_public_pem(v["params"]["key"].as_str().unwrap()).unwrap();
        let kiv: Vec<u8> = (1..33).collect();
        d.s = Some(AesSession::from_key_iv(&kiv).unwrap());
        let k = b64(&rsa::encrypt(&n, &e, &kiv));
        return ([("set-cookie", "TP_SESSIONID=S1;TIMEOUT=1440")], json!({"error_code": 0, "result": {"key": k}}).to_string());
    }
    let s = d.s.clone().unwrap();
    let inner: Value = serde_json::from_slice(&s.decrypt(v["params"]["request"].as_str().unwrap()).unwrap()).unwrap();
    let method = inner["method"].as_str().unwrap().to_owned();
    d.log.push(format!("{method} token={}", q.get("token").cloned().unwrap_or_default()));
    let resp = match method.as_str() {
        "login_device" if inner["params"]["password"] == b64(b"pw") && inner["params"]["username"] == b64(b"7197f75b9213873c4679bfcb982a00943fc0ffb3") => {
            json!({"error_code": 0, "result": {"token": "T0K"}})
        }
        "login_device" => json!({"error_code": -1501}),
        "get_device_info" => json!({"error_code": 0, "result": d.plug}),
        "set_device_info" => {
            d.plug["device_on"] = inner["params"]["device_on"].clone();
            json!({"error_code": 0})
        }
        _ => json!({"error_code": -1}),
    };
    ([("set-cookie", "")], json!({"error_code": 0, "result": {"response": s.encrypt(resp.to_string().as_bytes())}}).to_string())
}

#[tokio::test]
async fn aes_tapo_plug_end_to_end() {
    let mut plug = p110();
    plug["model"] = json!("P100");
    let st = Arc::new(Mutex::new(AesDev { plug, ..Default::default() }));
    let app = Router::new().route("/app", post(aes_app)).with_state(st.clone());
    let addr = crate::testkit::serve(app).await;
    let (h, _d) = hub();
    // No /app/handshake1 route → KLAP probe 404s. Anything can answer like that, and AES
    // hands over the account password: never without being told to.
    let user = "me@example.com";
    let e = setup(&h, json!({"host": addr.to_string(), "username": user, "password": "pw", "scan_interval": 60})).await.unwrap_err();
    assert!(format!("{e:#}").contains("aes"), "{e:#}");
    assert!(st.lock().s.is_none() && st.lock().log.is_empty(), "{:?}", st.lock().log);
    setup(&h, json!({"host": addr.to_string(), "username": user, "password": "pw", "scan_interval": 60, "protocol": "aes"})).await.unwrap();
    let sw = h.states.domain("switch");
    assert_eq!(sw.len(), 1);
    assert_eq!((sw[0].state.as_str(), sw[0].attributes["friendly_name"].as_str()), ("off", Some("Coffee")));
    call(&h, "switch", "turn_on", &sw[0].entity_id, json!({})).await;
    assert_eq!(st.lock().plug["device_on"], true);
    assert_eq!(h.states.get(&sw[0].entity_id).unwrap().state, "on");
    let log = st.lock().log.clone();
    assert_eq!(log[0], "login_device token=");
    assert!(log.contains(&"set_device_info token=T0K".to_string()), "{log:?}");
    // The hashed form goes first, the password itself only when the device refuses that.
    let hashed = candidates(Some(user.into()), Some("pw".into())).len();
    assert_eq!(log.iter().filter(|l| l.starts_with("login_device")).count(), hashed + 1, "{log:?}");
}

/// A scan reply is anyone's word: it cannot pick the protocol that hands over the password.
#[test]
fn a_scan_reply_cannot_choose_aes() {
    let found = |enc: &str| {
        let mut d = vec![0u8; 16];
        d.extend(json!({"result": {"device_model": "P100", "ip": "10.0.0.5", "mgt_encrypt_schm": {"encrypt_type": enc, "http_port": 80}}}).to_string().bytes());
        parse_reply("10.0.0.5:20002".parse().unwrap(), &d, true).unwrap().options.get("protocol").cloned()
    };
    assert_eq!((found("KLAP"), found("AES")), (Some(json!("klap")), None));
}

// ---------------------------------------------------------------- scan

#[tokio::test]
async fn scan_finds_local_fakes() {
    let xor = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let tdp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (xa, ta) = (xor.local_addr().unwrap(), tdp.local_addr().unwrap());
    tokio::spawn(async move {
        let mut b = [0u8; 2048];
        let (n, from) = xor.recv_from(&mut b).await.unwrap();
        assert_eq!(xor_decrypt(&b[..n]), br#"{"system":{"get_sysinfo":{}}}"#);
        let reply = json!({"system": {"get_sysinfo": hs110()}}).to_string();
        xor.send_to(&xor_encrypt(reply.as_bytes()), from).await.unwrap();
    });
    tokio::spawn(async move {
        let mut b = [0u8; 2048];
        let (n, from) = tdp.recv_from(&mut b).await.unwrap();
        assert_eq!(&b[..4], &[2, 0, 0, 1]);
        assert!(std::str::from_utf8(&b[16..n]).unwrap().contains("BEGIN PUBLIC KEY"));
        let mut reply = vec![2u8, 0, 0, 1, 0, 0, 0x11, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        reply.extend(json!({"result": {"device_id": "x", "device_type": "SMART.TAPOPLUG", "device_model": "P110(EU)", "ip": "127.0.0.1", "mac": "5C-A6-E6-00-11-22", "mgt_encrypt_schm": {"is_support_https": false, "encrypt_type": "KLAP", "http_port": 8080, "lv": 2}}, "error_code": 0}).to_string().into_bytes());
        tdp.send_to(&reply, from).await.unwrap();
    });
    let (xt, tt) = ([xa], [ta]);
    let (a, b) = tokio::join!(scan_with(&xt, &[], Duration::from_millis(400)), scan_with(&[], &tt, Duration::from_millis(400)));
    let a = a.unwrap();
    assert_eq!(a.len(), 1);
    assert_eq!(
        (a[0].name.as_str(), a[0].host.as_str(), a[0].mac.as_deref(), a[0].model.as_deref()),
        ("Kettle", "127.0.0.1", Some("50:c7:bf:00:11:22"), Some("HS110(EU)"))
    );
    assert_eq!(a[0].options["protocol"], "xor");
    let b = b.unwrap();
    assert_eq!(b.len(), 1);
    assert_eq!(
        (b[0].options["host"].as_str(), b[0].options["protocol"].as_str(), b[0].model.as_deref()),
        (Some("127.0.0.1:8080"), Some("klap"), Some("P110(EU)"))
    );
    assert_eq!(b[0].options["mac"], "5c:a6:e6:00:11:22");
}

// ---------------------------------------------------------------- Tapo hub (H100) + children

fn nick(n: &str) -> Value {
    json!(b64(n.as_bytes()))
}

fn h100() -> Value {
    json!({"device_id": "HUB0", "fw_ver": "1.5.5 Build 240105 Rel.192438", "hw_ver": "1.0", "type": "SMART.TAPOHUB", "model": "H100", "mac": "3C-52-A1-00-11-22",
        "nickname": nick("Hall hub"), "in_alarm": false, "in_alarm_source": "", "rssi": -40, "signal_level": 3, "ip": "127.0.0.1"})
}

fn child(id: &str, model: &str, name: &str, extra: Value) -> Value {
    let mut c = json!({"device_id": id, "model": model, "nickname": nick(name), "fw_ver": "1.12.0 Build 230512 Rel.103011", "hw_ver": "1.0", "status": "online",
        "at_low_battery": false, "rssi": -60, "signal_level": 2, "type": "SMART.TAPOSENSOR", "parent_device_id": "HUB0"});
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    c
}

fn hub_children() -> Vec<Value> {
    vec![
        child("C100", "T100", "Hall motion", json!({"detected": false})),
        child("C110", "T110", "Front door", json!({"open": false})),
        child("C300", "T300", "Kitchen leak", json!({"in_alarm": false, "water_leak_status": "normal"})),
        child("C315", "T315", "Bedroom climate", json!({"current_temp": 21.4, "current_humidity": 48, "temp_unit": "celsius"})),
        child("C200", "S200B", "Desk button", json!({})),
        child(
            "CE10",
            "KE100",
            "Living radiator",
            json!({"type": "SMART.KASAENERGY", "target_temp": 20.0, "current_temp": 19.5, "frost_protection_on": false, "child_protection": false,
            "trv_states": ["heating"], "min_control_temp": 5, "max_control_temp": 30, "battery_percentage": 80, "temp_unit": "celsius"}),
        ),
    ]
}

/// Fake H100 state: `info`, `children`, `logs` (child id → log list), `latest`, `alarms` (play/stop log), `page`.
fn hub_state() -> Value {
    json!({"info": h100(), "children": hub_children(), "logs": {"C200": [{"id": 2, "event": "singleClick", "eventId": "a", "timestamp": 1}]},
        "latest": {"need_to_upgrade": false, "fw_ver": "1.5.5 Build 240105 Rel.192438", "release_note": "", "type": 0}, "alarms": [], "page": 2,
        "dl": {"status": 0, "download_progress": 0}, "child_sets": []})
}

fn hub_one(st: &mut Value, method: &str, p: &Value) -> Value {
    let ok = |r: Value| json!({"error_code": 0, "result": r});
    match method {
        "get_device_info" => ok(st["info"].clone()),
        "get_child_device_list" => {
            let start = p["start_index"].as_u64().unwrap_or(0) as usize;
            let all = st["children"].as_array().unwrap().clone();
            let page = st["page"].as_u64().unwrap() as usize;
            let items: Vec<Value> = all.iter().skip(start).take(page).cloned().collect();
            ok(json!({"child_device_list": items, "start_index": start, "sum": all.len()}))
        }
        "get_support_alarm_type_list" => ok(json!({"alarm_type_list": ["Doorbell Ring 1", "Alarm 1", "Siren"]})),
        "get_latest_firmware" => ok(st["latest"].clone()),
        "get_fw_download_state" => ok(st["dl"].clone()),
        "fw_download" => {
            st["dl"] = json!({"status": 2, "download_progress": 30});
            ok(json!({}))
        }
        "play_alarm" => {
            st["info"]["in_alarm"] = json!(true);
            st["alarms"].as_array_mut().unwrap().push(json!({"play": p}));
            ok(json!({}))
        }
        "stop_alarm" => {
            st["info"]["in_alarm"] = json!(false);
            st["alarms"].as_array_mut().unwrap().push(json!("stop"));
            ok(json!({}))
        }
        "control_child" => {
            let id = p["device_id"].as_str().unwrap().to_owned();
            let rd = &p["requestData"];
            assert_eq!(rd["method"], "multipleRequest", "child requests are wrapped in multipleRequest");
            let mut out = vec![];
            for r in rd["params"]["requests"].as_array().unwrap() {
                let m = r["method"].as_str().unwrap();
                let res = match m {
                    "set_device_info" => {
                        st["child_sets"].as_array_mut().unwrap().push(json!({"id": id, "params": r["params"]}));
                        let c = st["children"].as_array_mut().unwrap().iter_mut().find(|c| c["device_id"] == id.as_str()).unwrap();
                        for (k, v) in r["params"].as_object().unwrap() {
                            c[k] = v.clone();
                        }
                        json!({})
                    }
                    "get_trigger_logs" => {
                        let mut logs = st["logs"][&id].as_array().cloned().unwrap_or_default();
                        logs.sort_by_key(|l| std::cmp::Reverse(l["id"].as_i64().unwrap()));
                        logs.truncate(r["params"]["page_size"].as_u64().unwrap() as usize);
                        json!({"start_id": 0, "logs": logs, "sum": logs.len()})
                    }
                    _ => json!(null),
                };
                out.push(json!({"method": m, "result": res, "error_code": if res.is_null() { -1 } else { 0 }}));
            }
            ok(json!({"responseData": {"error_code": 0, "result": {"responses": out}}}))
        }
        _ => json!({"error_code": -1}),
    }
}

fn hub_reply(st: &mut Value, req: &Value) -> Value {
    let method = req["method"].as_str().unwrap_or("");
    if method == "multipleRequest" {
        let resps: Vec<Value> = req["params"]["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let m = r["method"].as_str().unwrap();
                let mut x = hub_one(st, m, &r["params"]);
                x["method"] = json!(m);
                x
            })
            .collect();
        return json!({"error_code": 0, "result": {"responses": resps}});
    }
    hub_one(st, method, &req["params"])
}

#[test]
fn hub_child_parsing_and_commands() {
    let cs = hub_children();
    let kinds: Vec<hub::Kind> = cs.iter().map(hub::kind).collect();
    use hub::Kind::*;
    assert_eq!(kinds, [Motion, Contact, Leak, Climate, Button, Trv]);
    assert_eq!(hub::kind(&json!({"model": "S220", "device_on": true})), Switch);
    assert!(hub::is_hub(&h100()) && !hub::is_hub(&p110()));
    let mut out = vec![];
    for c in &cs {
        hub::child_readings(c, &mut out);
    }
    let get = |k: &str| out.iter().find(|r| r.key == k).unwrap_or_else(|| panic!("{k}"));
    assert_eq!((get("hc_C100_motion").domain, get("hc_C100_motion").attrs["device_class"].as_str()), ("binary_sensor", Some("motion")));
    assert_eq!(get("hc_C110_contact").attrs["device_class"], "door");
    assert_eq!(get("hc_C300_leak").attrs["device_class"], "moisture");
    assert_eq!((get("hc_C315_temperature").state.as_str(), get("hc_C315_humidity").state.as_str()), ("21.4", "48"));
    assert_eq!(get("hc_C200_button").domain, "event");
    let cl = get("hc_CE10_climate");
    assert_eq!(
        (cl.state.as_str(), cl.name.as_str(), cl.attrs["hvac_action"].as_str(), cl.attrs["temperature"].as_f64()),
        ("heat", "Living radiator", Some("heating"), Some(20.0))
    );
    assert_eq!(get("hc_CE10_battery").state, "80");
    assert_eq!(get("hc_C110_battery_low").attrs["entity_category"], "diagnostic");
    assert_eq!(get("hc_C100_rssi").attrs["device_class"], "signal_strength");
    // Offline child → every entity unavailable.
    let mut off = cs[0].clone();
    off["status"] = json!("offline");
    let mut o = vec![];
    hub::child_readings(&off, &mut o);
    assert!(o.iter().all(|r| r.state == "unavailable"));

    let mut h = hub::HubInfo { children: cs, siren: true, tones: vec!["Siren".into()], ..Default::default() };
    let r = hub::command(&mut h, &Target::HubChild("CE10".into(), hub::ChildCmd::Trv), "set_temperature", &d(json!({"temperature": 21.3}))).unwrap();
    assert_eq!(r["method"], "control_child");
    assert_eq!(
        r["params"],
        json!({"device_id": "CE10", "requestData": {"method": "multipleRequest", "params": {"requests": [{"method": "set_device_info", "params": {"target_temp": 21.5, "frost_protection_on": false}}]}}})
    );
    let r = hub::command(&mut h, &Target::HubChild("CE10".into(), hub::ChildCmd::Trv), "set_temperature", &d(json!({"temperature": 50}))).unwrap();
    assert_eq!(r["params"]["requestData"]["params"]["requests"][0]["params"]["target_temp"], 30.0);
    let r = hub::command(&mut h, &Target::HubChild("CE10".into(), hub::ChildCmd::Trv), "set_hvac_mode", &d(json!({"hvac_mode": "off"}))).unwrap();
    assert_eq!(r["params"]["requestData"]["params"]["requests"][0]["params"], json!({"frost_protection_on": true}));
    assert!(hub::command(&mut h, &Target::HubChild("CE10".into(), hub::ChildCmd::Trv), "set_hvac_mode", &d(json!({"hvac_mode": "cool"}))).is_err());
    let r = hub::command(&mut h, &Target::Siren, "turn_on", &d(json!({"tone": "Siren", "volume_level": 0.2, "duration": 10}))).unwrap();
    assert_eq!((r["method"].as_str(), &r["params"]), (Some("play_alarm"), &json!({"alarm_type": "Siren", "alarm_volume": "low", "alarm_duration": 10})));
    assert!(h.in_alarm);
    assert!(hub::command(&mut h, &Target::Siren, "turn_on", &d(json!({"tone": "Nope"}))).is_err());
    assert_eq!(hub::command(&mut h, &Target::Siren, "turn_off", &Map::new()).unwrap()["method"], "stop_alarm");
    h.children[0]["status"] = json!("offline");
    assert!(hub::command(&mut h, &Target::HubChild("C100".into(), hub::ChildCmd::Switch), "turn_on", &Map::new()).is_err());

    // Nested error codes are surfaced.
    assert!(hub::smart_check(
        &json!({"error_code": 0, "result": {"responseData": {"error_code": 0, "result": {"responses": [{"method": "set_device_info", "error_code": -1001}]}}}})
    )
    .is_err());
    assert!(hub::smart_check(
        &json!({"error_code": 0, "result": {"responseData": {"error_code": 0, "result": {"responses": [{"method": "set_device_info", "error_code": 0}]}}}})
    )
    .is_ok());
}

#[test]
fn button_log_dedup_and_order() {
    let wrap = |logs: Value| json!({"error_code": 0, "result": {"responseData": {"error_code": 0, "result": {"responses": [{"method": "get_trigger_logs", "error_code": 0, "result": {"logs": logs}}]}}}});
    let l = hub::parse_trigger_logs(&wrap(json!([{"id": 7, "event": "rotation", "params": {"rotate_deg": -30}}, {"id": 6, "event": "doubleClick"}, {"id": 5, "event": "singleClick"}, {"id": 4, "event": "mystery"}]))).unwrap();
    assert_eq!(l.iter().map(|e| (e.id, e.event_type)).collect::<Vec<_>>(), [(5, "single_click"), (6, "double_click"), (7, "rotate_left")]);
    assert_eq!(l[2].rotate_deg, Some(-30));
    // First look: nothing fires.
    let (n, pos) = hub::new_events(None, l.clone());
    assert!(n.is_empty());
    assert_eq!(pos, Some(7));
    let (n, pos) = hub::new_events(Some(5), l.clone());
    assert_eq!(n.iter().map(|e| e.id).collect::<Vec<_>>(), [6, 7]);
    let (n, _) = hub::new_events(pos, l.clone());
    assert!(n.is_empty(), "no duplicates");
    // Log reset (ids restart) → re-anchor, fire nothing.
    let (n, pos) = hub::new_events(Some(100), l);
    assert!(n.is_empty());
    assert_eq!(pos, Some(7));
    assert_eq!(hub::new_events(None, vec![]).1, Some(0), "empty log: later id 1 fires");
}

fn state_of(h: &Arc<Hub>, domain: &str, name: &str) -> crate::core::State {
    h.states.domain(domain).into_iter().find(|s| s.attributes["friendly_name"] == name).unwrap_or_else(|| panic!("no {domain} {name}"))
}

#[tokio::test]
async fn tapo_hub_end_to_end() {
    // Fake credentials only: never the user's real TP-Link account.
    let creds = Creds { user: "hub-test@example.invalid".into(), pass: "fake-pw".into() };
    let st: Klap = Arc::new(Mutex::new(KlapDev { auth: klap_auth_hash(true, &creds), hub: Some(hub_state()), ..Default::default() }));
    let app =
        Router::new().route("/app/handshake1", post(hs1)).route("/app/handshake2", post(hs2)).route("/app/request", post(klap_req)).with_state(st.clone());
    let addr = crate::testkit::serve(app).await;
    let (h, _d) = hub();
    let mut bus = h.bus.subscribe();
    setup(&h, json!({"host": addr.to_string(), "username": creds.user, "password": creds.pass, "scan_interval": 0.2})).await.unwrap();
    let hs = |f: &mut dyn FnMut(&mut Value)| f(st.lock().hub.as_mut().unwrap());

    // Entities of the hub and every child.
    assert!(h.states.domain("switch").iter().all(|s| s.attributes["friendly_name"] != "Hall hub"), "a hub has no on/off switch");
    assert_eq!(state_of(&h, "binary_sensor", "Hall motion Motion").state, "off");
    assert_eq!(state_of(&h, "binary_sensor", "Front door Door").state, "off");
    assert_eq!(state_of(&h, "binary_sensor", "Kitchen leak Leak").state, "off");
    assert_eq!(state_of(&h, "sensor", "Bedroom climate Temperature").state, "21.4");
    assert_eq!(state_of(&h, "sensor", "Bedroom climate Humidity").state, "48");
    assert_eq!(state_of(&h, "event", "Desk button Button").state, "unknown");
    let siren = state_of(&h, "siren", "Hall hub Siren");
    assert_eq!((siren.state.as_str(), &siren.attributes["available_tones"]), ("off", &json!(["Doorbell Ring 1", "Alarm 1", "Siren"])));
    let fw = state_of(&h, "update", "Hall hub Firmware");
    assert_eq!((fw.state.as_str(), fw.attributes["installed_version"].as_str()), ("off", Some("1.5.5 Build 240105 Rel.192438")));
    let trv = state_of(&h, "climate", "Living radiator");
    assert_eq!(
        (trv.state.as_str(), trv.attributes["current_temperature"].as_f64(), trv.attributes["hvac_action"].as_str()),
        ("heat", Some(19.5), Some("heating"))
    );

    // Registry: children are their own devices via the hub.
    let hub_dev = h.registry.device("tplink_3c_52_a1_00_11_22").expect("hub device");
    assert_eq!(hub_dev.model.as_deref(), Some("H100 (hw 1.0)"));
    let trv_dev = h.registry.device("tplink_ce10").expect("KE100 device");
    assert_eq!(
        (trv_dev.via_device.as_deref(), trv_dev.model.as_deref(), trv_dev.sw_version.as_deref(), trv_dev.name.as_str()),
        (Some(hub_dev.id.as_str()), Some("KE100 (hw 1.0)"), Some("1.12.0 Build 230512 Rel.103011"), "Living radiator")
    );
    let trv_reg = h.registry.entity(&trv.entity_id).unwrap();
    assert_eq!(trv_reg.device_id.as_deref(), Some("tplink_ce10"));
    // Heating's mapping assistant offers the KE100 as a TRV (by device model).
    let sug = crate::integrations::heating::services::suggest_mapping(&h, None);
    assert!(sug["candidates"]["trv"].as_array().unwrap().iter().any(|c| c["entity_id"] == trv.entity_id.as_str()), "{sug}");

    // Batching: polls are one multipleRequest (device info + child list page 0), plus pages 2 and 4.
    assert!(wait_for(|| st.lock().log.iter().filter(|r| r["method"] == "multipleRequest").count() >= 3).await);
    {
        let d = st.lock();
        let standalone_info = d.log.iter().filter(|r| r["method"] == "get_device_info").count();
        assert_eq!(standalone_info, 1, "only the setup detection asks get_device_info on its own");
        let mr = d.log.iter().filter(|r| r["method"] == "multipleRequest").nth(1).unwrap();
        let methods: Vec<&str> = mr["params"]["requests"].as_array().unwrap().iter().map(|r| r["method"].as_str().unwrap()).collect();
        assert_eq!(&methods[..2], ["get_device_info", "get_child_device_list"]);
        assert!(!methods.contains(&"get_support_alarm_type_list"), "tones probed once");
        let pages: Vec<u64> = d.log.iter().filter(|r| r["method"] == "get_child_device_list").filter_map(|r| r["params"]["start_index"].as_u64()).collect();
        assert!(pages.contains(&2) && pages.contains(&4), "{pages:?}");
        assert!(
            !d.log.iter().any(|r| r["method"] == "control_child" && r["params"]["requestData"]["params"]["requests"][0]["method"] == "get_device_info"),
            "no per-child state queries"
        );
    }

    // Sensor changes picked up by the poll.
    hs(&mut |s| {
        s["children"][0]["detected"] = json!(true);
        s["children"][1]["at_low_battery"] = json!(true);
        s["children"][2]["in_alarm"] = json!(true);
        s["children"][2]["water_leak_status"] = json!("water_leak");
    });
    assert!(wait_for(|| state_of(&h, "binary_sensor", "Hall motion Motion").state == "on").await);
    assert_eq!(state_of(&h, "binary_sensor", "Front door Battery low").state, "on");
    assert_eq!(state_of(&h, "binary_sensor", "Kitchen leak Leak").state, "on");

    // Siren.
    let sid = siren.entity_id.clone();
    call(&h, "siren", "turn_on", &sid, json!({"tone": "Alarm 1", "volume_level": 1.0, "duration": 5})).await;
    assert_eq!(st.lock().hub.as_ref().unwrap()["alarms"][0], json!({"play": {"alarm_type": "Alarm 1", "alarm_volume": "high", "alarm_duration": 5}}));
    assert_eq!(h.states.get(&sid).unwrap().state, "on");
    call(&h, "siren", "turn_off", &sid, json!({})).await;
    assert_eq!(st.lock().hub.as_ref().unwrap()["alarms"][1], "stop");
    assert_eq!(h.states.get(&sid).unwrap().state, "off");

    // KE100: setpoint and mode.
    let tid = trv.entity_id.clone();
    call(&h, "climate", "set_temperature", &tid, json!({"temperature": 22.5})).await;
    assert_eq!(st.lock().hub.as_ref().unwrap()["child_sets"][0], json!({"id": "CE10", "params": {"target_temp": 22.5, "frost_protection_on": false}}));
    assert_eq!(h.states.get(&tid).unwrap().attributes["temperature"], 22.5);
    call(&h, "climate", "set_hvac_mode", &tid, json!({"hvac_mode": "off"})).await;
    assert_eq!(st.lock().hub.as_ref().unwrap()["child_sets"][1]["params"], json!({"frost_protection_on": true}));
    let t = h.states.get(&tid).unwrap();
    assert_eq!((t.state.as_str(), t.attributes["hvac_action"].as_str()), ("off", Some("off")));
    call(&h, "climate", "turn_on", &tid, json!({})).await;
    assert_eq!(h.states.get(&tid).unwrap().state, "heat");
    let lock = state_of(&h, "switch", "Living radiator Child lock").entity_id;
    call(&h, "switch", "turn_on", &lock, json!({})).await;
    assert_eq!(st.lock().hub.as_ref().unwrap()["children"][5]["child_protection"], true);

    // Button: old log entry (id 2) never fires; new ones fire once each, in id order.
    let eid = state_of(&h, "event", "Desk button Button").entity_id;
    assert!(
        wait_for(|| st.lock().log.iter().filter(|r| r["params"]["requestData"]["params"]["requests"][0]["method"] == "get_trigger_logs").count() >= 2).await
    );
    while bus.try_recv().is_ok() {}
    hs(&mut |s| {
        let logs = s["logs"]["C200"].as_array_mut().unwrap();
        logs.push(json!({"id": 4, "event": "doubleClick", "eventId": "c", "timestamp": 3}));
        logs.push(json!({"id": 3, "event": "singleClick", "eventId": "b", "timestamp": 2}));
        logs.push(json!({"id": 5, "event": "rotation", "params": {"rotate_deg": 45}, "eventId": "d", "timestamp": 4}));
    });
    assert!(wait_for(|| h.states.get(&eid).unwrap().attributes.get("event_type") == Some(&json!("rotate_right"))).await);
    // A few more polls: no duplicates.
    let polls = st.lock().log.len();
    assert!(wait_for(|| st.lock().log.len() > polls + 6).await);
    let mut fired = vec![];
    while let Ok(e) = bus.try_recv() {
        if let Some(ch) = e.state_change() {
            if ch.entity_id == eid {
                fired.push(ch.new_state.as_ref().unwrap().attributes["event_type"].as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(fired, ["single_click", "double_click", "rotate_right"]);
    assert_eq!(h.states.get(&eid).unwrap().attributes["rotate_deg"], 45);

    // Child offline → its entities unavailable; back online → available.
    hs(&mut |s| s["children"][0]["status"] = json!("offline"));
    assert!(wait_for(|| state_of(&h, "binary_sensor", "Hall motion Motion").state == "unavailable").await);
    assert_eq!(state_of(&h, "binary_sensor", "Front door Door").state, "off", "other children unaffected");
    hs(&mut |s| s["children"][0]["status"] = json!("online"));
    assert!(wait_for(|| state_of(&h, "binary_sensor", "Hall motion Motion").state == "on").await);

    // A child paired later appears on the next poll; an unpaired one goes unavailable.
    hs(&mut |s| {
        s["children"].as_array_mut().unwrap().push(child(
            "C310",
            "T310",
            "Attic",
            json!({"current_temp": 12.0, "current_humidity": 70, "temp_unit": "celsius"}),
        ))
    });
    assert!(wait_for(|| h.states.domain("sensor").iter().any(|s| s.attributes["friendly_name"] == "Attic Temperature" && s.state == "12")).await);
    assert_eq!(h.registry.device("tplink_c310").unwrap().via_device.as_deref(), Some("tplink_3c_52_a1_00_11_22"));
    hs(&mut |s| {
        s["children"].as_array_mut().unwrap().retain(|c| c["device_id"] != "C110");
    });
    assert!(wait_for(|| state_of(&h, "binary_sensor", "Front door Door").state == "unavailable").await);

    // Hub unreachable → hub and children unavailable.
    st.lock().session = None;
    let saved = st.lock().auth.clone();
    st.lock().auth = vec![0; 32];
    assert!(wait_for(|| state_of(&h, "binary_sensor", "Kitchen leak Leak").state == "unavailable").await);
    assert_eq!(h.states.get(&sid).unwrap().state, "unavailable");
    st.lock().auth = saved;
    assert!(wait_for(|| state_of(&h, "binary_sensor", "Kitchen leak Leak").state == "on").await);
}

#[tokio::test]
async fn tapo_hub_firmware_update() {
    let creds = Creds { user: "hub-test@example.invalid".into(), pass: "fake-pw".into() };
    let mut s = hub_state();
    s["latest"] = json!({"need_to_upgrade": true, "fw_ver": "1.5.10 Build 241010 Rel.100000", "release_note": "Improves stability.", "type": 1});
    let st: Klap = Arc::new(Mutex::new(KlapDev { auth: klap_auth_hash(true, &creds), hub: Some(s), ..Default::default() }));
    let app =
        Router::new().route("/app/handshake1", post(hs1)).route("/app/handshake2", post(hs2)).route("/app/request", post(klap_req)).with_state(st.clone());
    let addr = crate::testkit::serve(app).await;
    let (h, _d) = hub();
    setup(&h, json!({"host": addr.to_string(), "username": creds.user, "password": creds.pass, "scan_interval": 0.2})).await.unwrap();
    let fw = state_of(&h, "update", "Hall hub Firmware");
    assert_eq!(
        (fw.state.as_str(), fw.attributes["latest_version"].as_str(), fw.attributes["release_summary"].as_str()),
        ("on", Some("1.5.10 Build 241010 Rel.100000"), Some("Improves stability."))
    );
    assert_eq!(fw.attributes["entity_category"], "config");
    call(&h, "update", "install", &fw.entity_id, json!({})).await;
    assert!(st.lock().log.iter().any(|r| r["method"] == "fw_download"));
    assert!(wait_for(|| h.states.get(&fw.entity_id).unwrap().attributes.get("update_percentage") == Some(&json!(30.0))).await);
    assert_eq!(h.states.get(&fw.entity_id).unwrap().attributes["in_progress"], true);
    // Hub reboots on the new version → installed, no longer offered.
    {
        let mut d = st.lock();
        let hb = d.hub.as_mut().unwrap();
        hb["info"]["fw_ver"] = json!("1.5.10 Build 241010 Rel.100000");
        hb["latest"] = json!({"need_to_upgrade": false, "fw_ver": "1.5.10 Build 241010 Rel.100000"});
        hb["dl"] = json!({"status": 0, "download_progress": 0});
    }
    assert!(wait_for(|| h.states.get(&fw.entity_id).unwrap().state == "off").await);
    let s = h.states.get(&fw.entity_id).unwrap();
    assert_eq!((s.attributes["installed_version"].as_str(), s.attributes["in_progress"].as_bool()), (Some("1.5.10 Build 241010 Rel.100000"), Some(false)));
    assert_eq!(h.registry.device("tplink_3c_52_a1_00_11_22").unwrap().sw_version.as_deref(), Some("1.5.10 Build 241010 Rel.100000"));
}

#[test]
fn a_huge_session_timeout_is_capped() {
    for t in [u64::MAX, u64::MAX / 2, 0] {
        assert!(expiry(Some(t)) <= std::time::Instant::now() + Duration::from_secs(86_400));
    }
}
