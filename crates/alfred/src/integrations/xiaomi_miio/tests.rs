use super::devices::{self, Family, Hum, Plug};
use super::protocol::{self, decode, encode, key_iv, parse_header, parse_token, HELLO};
use super::*;
use crate::core::{Context, Target};
use crate::integrations::ConfigEntry;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::net::UdpSocket;

const TOKEN: &str = "00112233445566778899aabbccddeeff";

fn tok() -> [u8; 16] {
    parse_token(TOKEN).unwrap()
}

fn d(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

// ------------------------------------------------------------ protocol

#[test]
fn hello_packet_bytes() {
    assert_eq!(hex::encode(HELLO), format!("21310020{}", "ff".repeat(28)));
    let h = parse_header(&HELLO).unwrap();
    assert_eq!((h.length, h.unknown, h.device_id), (32, 0xffff_ffff, 0xffff_ffff));
    assert_eq!(protocol::hello_token(&h), None);
    // Un-provisioned device exposes its token in the checksum field.
    let mut r = HELLO;
    r[8..12].copy_from_slice(&0x0102_0304u32.to_be_bytes());
    r[16..32].copy_from_slice(&tok());
    assert_eq!(protocol::hello_token(&parse_header(&r).unwrap()).as_deref(), Some(TOKEN));
}

#[test]
fn key_iv_derivation_vector() {
    // python3: hashlib.md5(token); hashlib.md5(key + token)
    let (k, iv) = key_iv(&tok());
    assert_eq!(hex::encode(k), "6e8311168ee16d6aa1aa48c64145003c");
    assert_eq!(hex::encode(iv), "6f434fa9acd75da73e5fb999f641cda2");
}

#[test]
fn packet_vector_round_trip_and_tamper() {
    // Independently built with python3 hashlib + `openssl enc -aes-128-cbc`.
    let want = "2131005000000000010203040000123416e05c7b73a5ca9d484cc93ee9d158bba5516ec6151955dc2bb2d43e7c84c18352a39a7f22fd2903d282a5783c6d56ac8c9c7629130a25fac17d38175c1a7799";
    let pt = br#"{"id":1,"method":"miIO.info","params":[]}"#;
    let p = encode(&tok(), 0x0102_0304, 0x1234, pt);
    assert_eq!(hex::encode(&p), want);
    let (h, back) = decode(&tok(), &p).unwrap();
    assert_eq!((h.length, h.unknown, h.device_id, h.stamp), (80, 0, 0x0102_0304, 0x1234));
    assert_eq!(back, pt);
    assert_eq!(protocol::parse_json(&[back.as_slice(), b"\0"].concat()).unwrap()["method"], "miIO.info");
    let mut bad = p.clone();
    bad[40] ^= 1;
    assert!(decode(&tok(), &bad).unwrap_err().to_string().contains("checksum"));
    let other = parse_token("ffeeddccbbaa99887766554433221100").unwrap();
    assert!(decode(&other, &p).is_err());
    assert!(parse_header(&p[..20]).is_err());
    assert!(parse_token("abc").is_err() && parse_token(&"zz".repeat(16)).is_err());
}

// ------------------------------------------------------------ families

#[test]
fn model_detection() {
    assert_eq!(devices::detect("chuangmi.plug.m1").unwrap(), Family::Plug(Plug::Basic));
    assert_eq!(devices::detect("chuangmi.plug.v3").unwrap(), Family::Plug(Plug::V3));
    assert_eq!(devices::detect("zhimi.airpurifier.ma2").unwrap(), Family::Purifier { idle: true });
    assert_eq!(devices::detect("zhimi.airpurifier.mb3").unwrap(), Family::PurifierMiot);
    assert_eq!(devices::detect("roborock.vacuum.s5").unwrap(), Family::Vacuum { fan: 0 });
    assert_eq!(devices::detect("rockrobo.vacuum.v1").unwrap(), Family::Vacuum { fan: 1 });
    assert_eq!(devices::detect("zhimi.humidifier.cb1").unwrap(), Family::Humidifier(Hum::Cb1));
    assert!(devices::detect("yeelink.light.color1").unwrap_err().to_string().contains("Yeelight"));
    assert!(devices::detect("lumi.gateway.v3").unwrap_err().to_string().contains("supported:"));
}

fn get<'a>(r: &'a [devices::Reading], k: &str) -> &'a devices::Reading {
    r.iter().find(|x| x.key == k).unwrap_or_else(|| panic!("no {k} in {r:?}"))
}

#[test]
fn plug_fixtures() {
    let f = Family::Plug(Plug::V3);
    assert_eq!(f.poll_requests()[1].0, "get_power");
    let st = f.parse(&[json!([true, false, 33, "off"]), json!([1234])]).unwrap();
    let r = devices::readings(f, &st);
    assert_eq!((get(&r, "switch").state.as_str(), get(&r, "usb").state.as_str()), ("on", "off"));
    assert_eq!(get(&r, "power").state, "12.3");
    assert_eq!(get(&r, "temperature").state, "33");
    let f = Family::Plug(Plug::Basic);
    assert_eq!(f.poll_requests()[0].1, json!(["power", "temperature"]));
    let r = devices::readings(f, &f.parse(&[json!(["off", 41.5])]).unwrap());
    assert_eq!(r.len(), 2);
    assert_eq!(get(&r, "switch").state, "off");
    let (c, _) = devices::command(Family::Plug(Plug::V1), "switch", "turn_on", &Map::new(), &Map::new()).unwrap();
    assert_eq!(c, vec![("set_on".to_owned(), json!([]))]);
    let (c, _) = devices::command(f, "switch", "turn_off", &Map::new(), &Map::new()).unwrap();
    assert_eq!(c, vec![("set_power".to_owned(), json!(["off"]))]);
}

#[test]
fn purifier_legacy_fixture() {
    let f = Family::Purifier { idle: true };
    let st = f.parse(&[json!(["on", 12, 45, 245, "favorite", 8, 80])]).unwrap();
    let r = devices::readings(f, &st);
    let fan = get(&r, "fan");
    assert_eq!(fan.state, "on");
    assert_eq!(fan.attrs["preset_mode"], "Favorite");
    assert_eq!(fan.attrs["percentage"], 50);
    assert_eq!(fan.attrs["preset_modes"], json!(["Auto", "Silent", "Favorite", "Idle"]));
    assert_eq!(get(&r, "pm25").state, "12");
    assert_eq!(get(&r, "pm25").attrs["device_class"], "pm25");
    assert_eq!(get(&r, "temperature").state, "24.5");
    assert_eq!(get(&r, "humidity").state, "45");
    assert_eq!(get(&r, "filter_life").state, "80");
    let (c, p) = devices::command(f, "fan", "set_percentage", &d(json!({"percentage": 100})), &st).unwrap();
    assert_eq!(c, vec![("set_level_favorite".to_owned(), json!([16])), ("set_mode".to_owned(), json!(["favorite"]))]);
    assert_eq!(p[0], ("favorite_level", json!(16)));
    assert!(devices::command(f, "fan", "set_preset_mode", &d(json!({"preset_mode": "Turbo"})), &st).is_err());
    let (c, _) = devices::command(f, "fan", "set_percentage", &d(json!({"percentage": 0})), &st).unwrap();
    assert_eq!(c, vec![("set_power".to_owned(), json!(["off"]))]);
}

#[test]
fn miot_purifier_get_set_properties() {
    let f = Family::PurifierMiot;
    let (m, p) = &f.poll_requests()[0];
    assert_eq!(*m, "get_properties");
    assert_eq!(p[0], json!({"did": "power", "siid": 2, "piid": 2}));
    assert_eq!(p[3], json!({"did": "aqi", "siid": 3, "piid": 6}));
    let reply = json!([
        {"did": "power", "siid": 2, "piid": 2, "code": 0, "value": true},
        {"did": "mode", "siid": 2, "piid": 5, "code": 0, "value": 1},
        {"did": "humidity", "siid": 3, "piid": 7, "code": 0, "value": 38},
        {"did": "aqi", "siid": 3, "piid": 6, "code": 0, "value": 7},
        {"did": "temperature", "siid": 3, "piid": 8, "code": 0, "value": 22.6},
        {"did": "filter1_life", "siid": 4, "piid": 3, "code": 0, "value": 93},
        {"did": "favorite_level", "siid": 10, "piid": 10, "code": -4001}
    ]);
    let st = f.parse(&[reply]).unwrap();
    assert!(!st.contains_key("favorite_level"), "failed items are dropped");
    let r = devices::readings(f, &st);
    assert_eq!(get(&r, "fan").attrs["preset_mode"], "Silent");
    assert_eq!(get(&r, "temperature").state, "22.6");
    assert_eq!(get(&r, "pm25").state, "7");
    let (c, _) = devices::command(f, "fan", "set_preset_mode", &d(json!({"preset_mode": "favorite"})), &st).unwrap();
    assert_eq!(c, vec![("set_properties".to_owned(), json!([{"did": "mode", "siid": 2, "piid": 5, "value": 2}]))]);
    let (c, _) = devices::command(f, "fan", "turn_off", &Map::new(), &st).unwrap();
    assert_eq!(c[0].1, json!([{"did": "power", "siid": 2, "piid": 2, "value": false}]));
}

#[test]
fn vacuum_fixture_and_states() {
    let f = Family::Vacuum { fan: 0 };
    let raw = json!([{"msg_ver": 2, "msg_seq": 52, "state": 8, "battery": 100, "clean_time": 1176, "clean_area": 20965000, "error_code": 0, "map_present": 1, "in_cleaning": 0, "in_returning": 0, "in_fresh_state": 1, "lab_status": 1, "water_box_status": 0, "fan_power": 102, "dnd_enabled": 0, "map_status": 3, "lock_status": 0}]);
    let st = f.parse(&[raw]).unwrap();
    let r = devices::readings(f, &st);
    let v = get(&r, "vacuum");
    assert_eq!(v.state, "docked");
    assert_eq!((v.attrs["battery_level"].clone(), v.attrs["fan_speed"].clone(), v.attrs["status"].clone()), (json!(100), json!("Standard"), json!("Charging")));
    assert_eq!(v.attrs["cleaned_area"], 21.0);
    assert_eq!(v.attrs["cleaning_time"], 20);
    assert_eq!(get(&r, "battery").state, "100");
    for (code, want) in [
        (5, "cleaning"),
        (6, "returning"),
        (8, "docked"),
        (10, "paused"),
        (2, "idle"),
        (3, "idle"),
        (12, "error"),
        (100, "docked"),
        (11, "cleaning"),
        (17, "cleaning"),
        (18, "cleaning"),
        (15, "returning"),
    ] {
        assert_eq!(devices::vacuum_state(code).1, want, "state {code}");
    }
    assert_eq!(devices::fan_speed_name(devices::FAN_TABLES[1], 77), "Medium");
    assert_eq!(devices::fan_speed_name(devices::FAN_TABLES[0], 108), "108");
    let (c, _) = devices::command(f, "vacuum", "return_to_base", &Map::new(), &st).unwrap();
    assert_eq!(c.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["app_stop", "app_charge"]);
    let (c, _) = devices::command(f, "vacuum", "set_fan_speed", &d(json!({"fan_speed": "105"})), &st).unwrap();
    assert_eq!(c[0].1, json!([105]));
    assert!(devices::command(f, "vacuum", "set_fan_speed", &d(json!({"fan_speed": "Ludicrous"})), &st).is_err());
}

#[test]
fn humidifier_fixture() {
    let f = Family::Humidifier(Hum::Ca1);
    assert_eq!(f.poll_requests()[0].1, json!(["power", "humidity", "temp_dec", "mode", "limit_hum", "depth"]));
    let st = f.parse(&[json!(["on", 42, 225, "auto", 50, 60])]).unwrap();
    let r = devices::readings(f, &st);
    let h = get(&r, "humidifier");
    assert_eq!(h.state, "on");
    assert_eq!((h.attrs["humidity"].clone(), h.attrs["current_humidity"].clone(), h.attrs["mode"].clone()), (json!(50), json!(42), json!("Auto")));
    assert_eq!(h.attrs["available_modes"], json!(["Silent", "Medium", "High", "Auto"]));
    assert_eq!(get(&r, "water_level").state, "50");
    assert_eq!(get(&r, "temperature").state, "22.5");
    let (c, _) = devices::command(f, "humidifier", "set_humidity", &d(json!({"humidity": 65})), &st).unwrap();
    assert_eq!(c, vec![("set_limit_hum".to_owned(), json!([65]))]);
    assert!(devices::command(f, "humidifier", "set_humidity", &d(json!({"humidity": 95})), &st).is_err());
    let (c, _) = devices::command(f, "humidifier", "set_mode", &d(json!({"mode": "High"})), &st).unwrap();
    assert_eq!(c, vec![("set_mode".to_owned(), json!(["high"]))]);
    let v1 = Family::Humidifier(Hum::V1);
    assert!(devices::command(v1, "humidifier", "set_mode", &d(json!({"mode": "Auto"})), &st).is_err());
    let r = devices::readings(f, &f.parse(&[json!(["off", 42, 225, "auto", 50, 127])]).unwrap());
    assert!(r.iter().all(|x| x.key != "water_level"), "127 = tank removed");
}

// ------------------------------------------------------------ fake device

type Calls = Arc<Mutex<Vec<(String, Value)>>>;
type Handler = Box<dyn Fn(&str, &Value) -> Value + Send>;

struct Fake {
    addr: SocketAddr,
    calls: Calls,
    silent: Arc<AtomicBool>,
}

/// miIO device on 127.0.0.1: hello + encrypted request/response with `token`;
/// packets with a bad checksum are dropped (like real devices).
async fn fake(token: [u8; 16], did: u32, handler: Handler) -> Fake {
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    let calls: Calls = Default::default();
    let silent = Arc::new(AtomicBool::new(false));
    let (c2, s2) = (calls.clone(), silent.clone());
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        let stamp = 5000u32;
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else { return };
            if s2.load(Ordering::Relaxed) {
                continue;
            }
            let pkt = &buf[..n];
            if pkt == HELLO {
                let mut r = HELLO;
                r[4..8].copy_from_slice(&[0; 4]);
                r[8..12].copy_from_slice(&did.to_be_bytes());
                r[12..16].copy_from_slice(&stamp.to_be_bytes());
                let _ = sock.send_to(&r, from).await;
                continue;
            }
            let Ok((h, pt)) = decode(&token, pkt) else { continue };
            assert_eq!(h.device_id, did);
            assert!(h.stamp > stamp);
            let req = protocol::parse_json(&pt).unwrap();
            let method = req["method"].as_str().unwrap_or_default().to_owned();
            c2.lock().push((method.clone(), req["params"].clone()));
            let result = handler(&method, &req["params"]);
            let body = json!({"id": req["id"], "result": result}).to_string();
            let _ = sock.send_to(&encode(&token, did, stamp + 1, body.as_bytes()), from).await;
        }
    });
    Fake { addr, calls, silent }
}

use crate::testkit::hub;

async fn setup(h: &Arc<Hub>, opts: Value) -> Result<()> {
    let mut o = d(json!({"token": TOKEN, "timeout_ms": 150, "scan_interval": 0.2}));
    o.extend(d(opts));
    let entry = ConfigEntry { entry_id: "e".into(), domain: "xiaomi_miio".into(), title: "Xiaomi".into(), options: o, enabled: true };
    let mut ctx = SetupCtx::new(h.clone(), entry);
    let r = XiaomiMiio.setup(&mut ctx).await;
    r
}

fn info(model: &str) -> Value {
    json!({"model": model, "fw_ver": "1.4.3_9103", "hw_ver": "esp32", "mac": "78:11:DC:AA:BB:CC", "token": TOKEN, "life": 1000})
}

async fn wait_for(h: &Arc<Hub>, id: &str, want: &str) {
    for _ in 0..50 {
        if h.states.get(id).is_some_and(|s| s.state == want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{id} never became {want}: {:?}", h.states.get(id).map(|s| s.state));
}

fn find(h: &Arc<Hub>, domain: &str, class: Option<&str>) -> String {
    h.states.domain(domain).into_iter().find(|s| class.is_none_or(|c| s.attributes.get("device_class") == Some(&json!(c)))).unwrap().entity_id
}

#[tokio::test]
async fn e2e_air_purifier() {
    let st = Arc::new(Mutex::new(json!({"power": "on", "aqi": 12, "humidity": 45, "temp_dec": 245, "mode": "auto", "favorite_level": 8, "filter1_life": 80})));
    let s2 = st.clone();
    let f = fake(
        tok(),
        0x0a0b_0c0d,
        Box::new(move |m, p| {
            let mut s = s2.lock();
            match m {
                "miIO.info" => info("zhimi.airpurifier.ma2"),
                "get_prop" => Value::Array(p.as_array().unwrap().iter().map(|k| s[k.as_str().unwrap()].clone()).collect()),
                "set_mode" => {
                    s["mode"] = p[0].clone();
                    json!(["ok"])
                }
                "set_power" => {
                    s["power"] = p[0].clone();
                    json!(["ok"])
                }
                _ => json!(["ok"]),
            }
        }),
    )
    .await;
    let (h, _d) = hub();
    setup(&h, json!({"host": f.addr.to_string()})).await.unwrap();
    let fan = find(&h, "fan", None);
    let s = h.states.get(&fan).unwrap();
    assert_eq!(
        (s.state.as_str(), s.attributes["preset_mode"].clone(), s.attributes["friendly_name"].clone()),
        ("on", json!("Auto"), json!("Xiaomi Air Purifier"))
    );
    let pm = find(&h, "sensor", Some("pm25"));
    assert_eq!(h.states.get(&pm).unwrap().state, "12");
    assert_eq!(h.states.get(&find(&h, "sensor", Some("temperature"))).unwrap().state, "24.5");
    assert_eq!(h.states.domain("sensor").len(), 4);
    let dev = h.registry.devices().into_iter().find(|d| d.platform == "xiaomi_miio").unwrap();
    assert_eq!(
        (dev.model.as_deref(), dev.sw_version.as_deref(), dev.identifiers.clone()),
        (Some("zhimi.airpurifier.ma2"), Some("1.4.3_9103 (esp32)"), vec!["78:11:dc:aa:bb:cc".to_owned(), format!("miio:{}", 0x0a0b_0c0du32)])
    );

    h.call_service("fan", "set_preset_mode", Target::entities([fan.clone()]), d(json!({"preset_mode": "Silent"})), Context::new()).await.unwrap();
    assert!(f.calls.lock().iter().any(|c| c.0 == "set_mode" && c.1 == json!(["silent"])));
    assert_eq!(h.states.get(&fan).unwrap().attributes["preset_mode"], "Silent");
    h.call_service("fan", "turn_off", Target::entities([fan.clone()]), Map::new(), Context::new()).await.unwrap();
    assert!(f.calls.lock().iter().any(|c| c.0 == "set_power" && c.1 == json!(["off"])));
    assert_eq!(h.states.get(&fan).unwrap().state, "off");

    // Device-side change → picked up by polling.
    st.lock()["aqi"] = json!(77);
    wait_for(&h, &pm, "77").await;

    // Silent device → unavailable.
    f.silent.store(true, Ordering::Relaxed);
    wait_for(&h, &pm, "unavailable").await;
    assert_eq!(h.states.get(&fan).unwrap().state, "unavailable");
    f.silent.store(false, Ordering::Relaxed);
}

#[tokio::test]
async fn e2e_vacuum() {
    let st = Arc::new(Mutex::new(json!({"state": 8, "battery": 97, "fan_power": 102, "error_code": 0, "clean_time": 0, "in_cleaning": 0})));
    let s2 = st.clone();
    let f = fake(
        tok(),
        77,
        Box::new(move |m, p| {
            let mut s = s2.lock();
            match m {
                "miIO.info" => info("roborock.vacuum.s5"),
                "get_status" => json!([s.clone()]),
                "app_start" => {
                    s["state"] = json!(5);
                    json!(["ok"])
                }
                "set_custom_mode" => {
                    s["fan_power"] = p[0].clone();
                    json!(["ok"])
                }
                _ => json!(["ok"]),
            }
        }),
    )
    .await;
    let (h, _d) = hub();
    setup(&h, json!({"host": f.addr.to_string(), "name": "Robo", "scan_interval": 60})).await.unwrap();
    let vac = find(&h, "vacuum", None);
    let s = h.states.get(&vac).unwrap();
    assert_eq!((s.state.as_str(), s.attributes["battery_level"].clone(), s.attributes["fan_speed"].clone()), ("docked", json!(97), json!("Standard")));
    assert_eq!(h.states.get(&find(&h, "sensor", Some("battery"))).unwrap().state, "97");
    h.call_service("vacuum", "start", Target::entities([vac.clone()]), Map::new(), Context::new()).await.unwrap();
    assert_eq!(h.states.get(&vac).unwrap().state, "cleaning");
    h.call_service("vacuum", "set_fan_speed", Target::entities([vac.clone()]), d(json!({"fan_speed": "Turbo"})), Context::new()).await.unwrap();
    assert_eq!(h.states.get(&vac).unwrap().attributes["fan_speed"], "Turbo");
    h.call_service("vacuum", "locate", Target::entities([vac.clone()]), Map::new(), Context::new()).await.unwrap();
    let calls: Vec<(String, Value)> = f.calls.lock().iter().filter(|c| !c.0.starts_with("get_") && c.0 != "miIO.info").cloned().collect();
    assert_eq!(calls, vec![("app_start".into(), json!([])), ("set_custom_mode".into(), json!([104])), ("find_me".into(), json!([""]))]);
}

#[tokio::test]
async fn wrong_token_is_a_clear_setup_error() {
    let f = fake(tok(), 1, Box::new(|_, _| json!(info("chuangmi.plug.m1")))).await;
    let (h, _d) = hub();
    let e = setup(&h, json!({"host": f.addr.to_string(), "token": "ffeeddccbbaa99887766554433221100"})).await.unwrap_err();
    assert!(format!("{e:#}").contains("token is probably wrong"), "{e:#}");
    assert!(f.calls.lock().is_empty());
    let e = setup(&h, json!({"host": f.addr.to_string(), "token": "1234"})).await.unwrap_err();
    assert!(e.to_string().contains("32 hexadecimal"));
}

#[tokio::test]
async fn silent_device_and_unsupported_model() {
    let f = fake(tok(), 1, Box::new(|m, _| if m == "miIO.info" { info("yeelink.light.ceiling1") } else { json!(["ok"]) })).await;
    let (h, _d) = hub();
    let e = setup(&h, json!({"host": f.addr.to_string()})).await.unwrap_err();
    assert!(e.to_string().contains("Yeelight"), "{e:#}");
    f.silent.store(true, Ordering::Relaxed);
    let e = setup(&h, json!({"host": f.addr.to_string()})).await.unwrap_err();
    assert!(format!("{e:#}").contains("no reply to miIO hello"), "{e:#}");
}

#[tokio::test]
async fn plug_with_model_override() {
    let st = Arc::new(Mutex::new(json!({"power": "on", "temperature": 40})));
    let s2 = st.clone();
    let f = fake(
        tok(),
        9,
        Box::new(move |m, p| {
            let mut s = s2.lock();
            match m {
                "get_prop" => Value::Array(p.as_array().unwrap().iter().map(|k| s[k.as_str().unwrap()].clone()).collect()),
                "set_power" => {
                    s["power"] = p[0].clone();
                    json!(["ok"])
                }
                _ => json!({"code": -1}),
            }
        }),
    )
    .await;
    let (h, _d) = hub();
    setup(&h, json!({"host": f.addr.to_string(), "model": "chuangmi.plug.m1"})).await.unwrap();
    let sw = find(&h, "switch", None);
    assert_eq!(h.states.get(&sw).unwrap().state, "on");
    h.call_service("switch", "turn_off", Target::entities([sw.clone()]), Map::new(), Context::new()).await.unwrap();
    assert_eq!(h.states.get(&sw).unwrap().state, "off");
    assert_eq!(st.lock()["power"], "off");
}

#[tokio::test]
async fn scan_with_fake_responders() {
    let a = fake(tok(), 111, Box::new(|_, _| json!(null))).await;
    let b = fake(tok(), 222, Box::new(|_, _| json!(null))).await;
    let dead: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let mut found = XiaomiMiio::scan_with(&[a.addr, b.addr, dead], Duration::from_millis(300)).await.unwrap();
    found.sort_by(|x, y| x.name.cmp(&y.name));
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].name, "Xiaomi device 111");
    assert_eq!(found[0].host, a.addr.to_string());
    assert_eq!(found[0].options["device_id"], 111);
    assert_eq!(found[1].options["host"], json!(b.addr.to_string()));
    assert!(!found[0].options.contains_key("token"));
}

#[test]
fn discovery_matcher() {
    let m = XiaomiMiio.discovery();
    assert_eq!(m.mdns.len(), 1);
    assert_eq!(m.mdns[0].service_type, "_miio._udp");
    assert!(XiaomiMiio.can_scan());
}
