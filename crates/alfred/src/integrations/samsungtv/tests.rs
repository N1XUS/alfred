use super::proto::*;
use super::*;
use crate::integrations::ConfigEntry;
use serde_json::json;
use tokio::net::TcpListener;

// ---------------- protocol ----------------

#[test]
fn urls_and_messages() {
    assert_eq!(ws_url("10.0.0.5", true, None), "wss://10.0.0.5:8002/api/v2/channels/samsung.remote.control?name=QWxmcmVk");
    assert_eq!(ws_url("10.0.0.5", true, Some("12345678")), "wss://10.0.0.5:8002/api/v2/channels/samsung.remote.control?name=QWxmcmVk&token=12345678");
    assert_eq!(ws_url("10.0.0.5", false, Some("a&b")), "ws://10.0.0.5:8001/api/v2/channels/samsung.remote.control?name=QWxmcmVk");
    assert_eq!(
        key_msg("KEY_VOLUP", "Click"),
        json!({"method": "ms.remote.control", "params": {"Cmd": "Click", "DataOfCmd": "KEY_VOLUP", "Option": "false", "TypeOfRemote": "SendRemoteKey"}})
    );
    assert_eq!(installed_apps_msg()["params"]["event"], "ed.installedApp.get");
    assert_eq!(launch_msg("111299001912", Some(2))["params"]["data"]["action_type"], "DEEP_LINK");
    assert_eq!(launch_msg("3201907018807", Some(4))["params"]["data"]["action_type"], "NATIVE_LAUNCH");
}

#[test]
fn events() {
    assert_eq!(parse_event(r#"{"event":"ms.channel.connect","data":{"id":"x","token":"98765432"}}"#), Event::Connect { token: Some("98765432".into()) });
    assert_eq!(parse_event(r#"{"event":"ms.channel.connect","data":{"token":98765432}}"#), Event::Connect { token: Some("98765432".into()) });
    assert_eq!(parse_event(r#"{"event":"ms.channel.connect","data":{}}"#), Event::Connect { token: None });
    assert_eq!(parse_event(r#"{"event":"ms.channel.unauthorized"}"#), Event::Unauthorized);
    assert_eq!(parse_event(r#"{"event":"ms.channel.timeOut"}"#), Event::Timeout);
    let apps = parse_event(
        r#"{"event":"ed.installedApp.get","from":"host","data":{"data":[{"appId":"111299001912","app_type":2,"name":"YouTube"},{"appId":"3201907018807","app_type":4,"name":"Netflix"}]}}"#,
    );
    assert_eq!(
        apps,
        Event::Apps(vec![
            App { id: "111299001912".into(), name: "YouTube".into(), app_type: Some(2) },
            App { id: "3201907018807".into(), name: "Netflix".into(), app_type: Some(4) }
        ])
    );
    assert_eq!(parse_event("nope"), Event::Other);
}

#[test]
fn key_mapping() {
    for (i, o) in [
        ("KEY_VOLUP", "KEY_VOLUP"),
        ("volume_up", "KEY_VOLUP"),
        ("ok", "KEY_ENTER"),
        ("back", "KEY_RETURN"),
        ("up", "KEY_UP"),
        ("5", "KEY_5"),
        ("blue", "KEY_CYAN"),
        ("channel_down", "KEY_CHDOWN"),
        ("hdmi1", "KEY_HDMI1"),
        ("power", "KEY_POWER"),
    ] {
        assert_eq!(key_name(i).unwrap(), o, "{i}");
    }
    assert!(key_name("KEY_\"x").is_err());
    assert!(key_name("").is_err());
    assert_eq!(channel_keys("12").unwrap(), ["KEY_1", "KEY_2", "KEY_ENTER"]);
    assert!(channel_keys("abc").is_err());
    assert_eq!(source_key("hdmi2"), Some("KEY_HDMI2"));
    assert_eq!(source_key("Netflix"), None);
}

/// Shape of `GET :8001/api/v2/` on a 2021 Tizen TV (values made up).
fn info_fixture(power: &str) -> Value {
    json!({
        "device": {
            "FrameTVSupport": "false", "GamePadSupport": "true", "OS": "Tizen", "PowerState": power, "TokenAuthSupport": "true",
            "VoiceSupport": "true", "WallScreenRatio": "0", "countryCode": "DE", "description": "Samsung DTV RCR",
            "developerIP": "0.0.0.0", "developerMode": "0", "duid": "uuid:0f1e2d3c-0000-1111-2222-333344445555",
            "firmwareVersion": "Unknown", "id": "uuid:0f1e2d3c-0000-1111-2222-333344445555", "ip": "192.168.1.61",
            "model": "21_KANTSU2E_UHD_BASIC", "modelName": "UE55AU7172UXXN", "name": "[TV] Samsung AU7172 55 TV",
            "networkType": "wireless", "resolution": "3840x2160", "type": "Samsung SmartTV", "udn": "uuid:0f1e2d3c-0000-1111-2222-333344445555",
            "wifiMac": "84:A4:66:01:02:03"
        },
        "id": "uuid:0f1e2d3c-0000-1111-2222-333344445555", "isSupport": "{}", "name": "[TV] Samsung AU7172 55 TV",
        "remote": "1.0", "type": "Samsung SmartTV", "uri": "http://192.168.1.61:8001/api/v2/", "version": "2.0.25"
    })
}

#[test]
fn rest_parsing() {
    let i = parse_info(&info_fixture("on"));
    assert_eq!(i.power_state.as_deref(), Some("on"));
    assert!(i.is_on());
    assert_eq!(i.mac.as_deref(), Some("84:a4:66:01:02:03"));
    assert_eq!(i.model.as_deref(), Some("UE55AU7172UXXN"));
    assert_eq!(i.name.as_deref(), Some("Samsung AU7172 55 TV"));
    assert_eq!(i.uuid.as_deref(), Some("0f1e2d3c-0000-1111-2222-333344445555"));
    assert!(i.token_auth);
    assert_eq!(i.firmware, None);
    assert!(!parse_info(&info_fixture("standby")).is_on());
    // Older TVs: no PowerState → reachable means on.
    assert!(parse_info(&json!({"device": {"modelName": "UE40"}})).is_on());
    assert!(app_visible(&json!({"id": "x", "running": true, "visible": true})));
    assert!(!app_visible(&json!({"running": true, "visible": false})));
    assert!(safe_app_id("111299001912") && safe_app_id("org.tizen.browser") && !safe_app_id("../x"));
}

#[test]
fn upnp_soap() {
    let b = soap_envelope("SetVolume", &[("Channel", "Master".into()), ("DesiredVolume", "30".into())]);
    assert!(b.contains("<u:SetVolume xmlns:u=\"urn:schemas-upnp-org:service:RenderingControl:1\"><InstanceID>0</InstanceID><Channel>Master</Channel><DesiredVolume>30</DesiredVolume></u:SetVolume>"));
    assert_eq!(soap_action_header("GetVolume"), "\"urn:schemas-upnp-org:service:RenderingControl:1#GetVolume\"");
    let resp = r#"<?xml version="1.0"?><s:Envelope><s:Body><u:GetVolumeResponse xmlns:u="urn:schemas-upnp-org:service:RenderingControl:1"><CurrentVolume>17</CurrentVolume></u:GetVolumeResponse></s:Body></s:Envelope>"#;
    assert_eq!(xml_text(resp, "CurrentVolume").as_deref(), Some("17"));
    assert_eq!(xml_text(resp, "Nope"), None);
    let desc = r#"<root><device><serviceList>
        <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>/upnp/control/ConnectionManager1</controlURL></service>
        <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><SCPDURL>/rc.xml</SCPDURL><controlURL>/upnp/control/RenderingControl1</controlURL></service>
        </serviceList></device></root>"#;
    assert_eq!(rendering_control_url(desc, "http://10.0.0.5:9197").as_deref(), Some("http://10.0.0.5:9197/upnp/control/RenderingControl1"));
    assert_eq!(rendering_control_url("<root/>", "http://x"), None);
}

#[test]
fn state_mapping() {
    let mut st = TvState { reachable: true, info: parse_info(&info_fixture("on")), ..Default::default() };
    st.apps = vec![App { id: "3201907018807".into(), name: "Netflix".into(), app_type: Some(4) }];
    st.volume = Some(25.0);
    st.muted = Some(true);
    st.source = Some("Netflix".into());
    let (s, a) = media_attrs(&st, "Samsung", Some("84:a4:66:01:02:03"));
    assert_eq!(s, "on");
    assert_eq!(a["volume_level"], json!(0.25));
    assert_eq!(a["is_volume_muted"], json!(true));
    assert_eq!(a["source"], "Netflix");
    assert_eq!(a["source_list"], json!(["TV", "HDMI", "HDMI1", "HDMI2", "HDMI3", "HDMI4", "Netflix"]));
    let f = a["supported_features"].as_u64().unwrap();
    use crate::core::features::media_player as mf;
    assert!(f & mf::VOLUME_SET != 0 && f & mf::TURN_ON != 0);
    st.volume = None;
    let f = media_attrs(&st, "Samsung", None).1["supported_features"].as_u64().unwrap();
    assert!(f & mf::VOLUME_SET == 0 && f & mf::TURN_ON == 0);
    st.info.power_state = Some("standby".into());
    assert_eq!(media_attrs(&st, "Samsung", None).0, "off");
    st.reachable = false;
    st.info.power_state = None;
    assert_eq!(media_attrs(&st, "Samsung", None).0, "off");
}

// ---------------- fake TV ----------------

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone)]
struct Fake {
    log: Log,
    power: Arc<Mutex<String>>,
}

/// REST (+ UPnP) on one port, remote-control WebSocket on another.
/// `accept`: answer the pairing prompt with a token (else unauthorized).
async fn fake_tv(accept: bool) -> (String, String, Fake) {
    use axum::routing::{get, post};
    let fake = Fake { log: Arc::new(Mutex::new(vec![])), power: Arc::new(Mutex::new("on".into())) };
    let f2 = fake.clone();
    let f3 = fake.clone();
    let f4 = fake.clone();
    let app = axum::Router::new()
        .route("/api/v2/", get(move || {
            let f = f2.clone();
            async move { axum::Json(info_fixture(&f.power.lock().clone())) }
        }))
        .route("/api/v2/applications/{id}", get(|| async { axum::Json(json!({"running": true, "visible": true})) }).post(move |axum::extract::Path(id): axum::extract::Path<String>| {
            let f = f3.clone();
            async move {
                f.log.lock().push(format!("rest launch {id}"));
                "ok"
            }
        }))
        .route("/dmr", get(|| async { "<root><service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/upnp/control/RenderingControl1</controlURL></service></root>" }))
        .route("/upnp/control/RenderingControl1", post(move |headers: axum::http::HeaderMap, body: String| {
            let f = f4.clone();
            async move {
                let action = headers.get("soapaction").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
                f.log.lock().push(format!("soap {action} {body}"));
                if action.contains("GetVolume") {
                    "<r><CurrentVolume>17</CurrentVolume></r>".to_owned()
                } else if action.contains("GetMute") {
                    "<r><CurrentMute>0</CurrentMute></r>".to_owned()
                } else {
                    "<r/>".to_owned()
                }
            }
        }));
    let rest_addr = crate::testkit::serve(app).await;

    let wsl = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = wsl.local_addr().unwrap();
    let log = fake.log.clone();
    tokio::spawn(async move {
        let paired = Arc::new(AtomicBool::new(false));
        loop {
            let Ok((s, _)) = wsl.accept().await else { return };
            let log = log.clone();
            let paired = paired.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else { return };
                if !paired.load(Ordering::Relaxed) {
                    // Prompt on screen: the user takes a moment.
                    tokio::time::sleep(Duration::from_millis(1800)).await;
                    if !accept {
                        let _ = ws.send(Message::text(json!({"event": "ms.channel.unauthorized"}).to_string())).await;
                        return;
                    }
                    paired.store(true, Ordering::Relaxed);
                }
                ws.send(Message::text(json!({"event": "ms.channel.connect", "data": {"id": "c1", "token": "11223344"}}).to_string())).await.unwrap();
                while let Some(Ok(m)) = ws.next().await {
                    let Message::Text(t) = m else { continue };
                    log.lock().push(t.to_string());
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["params"]["event"] == "ed.installedApp.get" {
                        let apps = json!({"event": "ed.installedApp.get", "from": "host", "data": {"data": [{"appId": "3201907018807", "app_type": 4, "name": "Netflix"}, {"appId": "111299001912", "app_type": 2, "name": "YouTube"}]}});
                        ws.send(Message::text(apps.to_string())).await.unwrap();
                    }
                }
            });
        }
    });
    (format!("http://{rest_addr}"), format!("ws://{ws_addr}/api/v2/channels/samsung.remote.control"), fake)
}

fn entry(options: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "s1".into(), domain: DOMAIN.into(), title: "Bedroom TV".into(), options: options.as_object().unwrap().clone(), enabled: true }
}

async fn hub_with(e: &ConfigEntry) -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    hub.storage.set(&format!("config_entries/{}", e.entry_id), e).unwrap();
    (hub, d)
}

async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..150 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not met");
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<Value> {
    hub.call_service(domain, service, crate::core::Target::default(), data.as_object().unwrap().clone(), Context::new()).await.map(|r| r.response)
}

fn keys(log: &Log) -> Vec<String> {
    log.lock().iter().filter_map(|t| serde_json::from_str::<Value>(t).ok()).filter_map(|v| v["params"]["DataOfCmd"].as_str().map(str::to_owned)).collect()
}

#[tokio::test]
async fn pairing_then_control_against_fake_tv() {
    let (rest, ws, fake) = fake_tv(true).await;
    let e = entry(json!({"host": "127.0.0.1", "_test_rest": rest, "_test_ws_url": ws}));
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    SamsungTv.setup(&mut ctx).await.unwrap();
    let stored: ConfigEntry = hub.storage.get("config_entries/s1").unwrap().unwrap();
    assert_eq!(stored.options["token"], "11223344");
    assert_eq!(stored.options["paired"], true);
    assert_eq!(stored.options["mac"], "84:a4:66:01:02:03");

    let mp = "media_player.bedroom_tv";
    wait_for(|| {
        hub.states.get(mp).is_some_and(|s| {
            s.state == "on" && s.attributes.get("volume_level").is_some() && s.attributes["app_list"].as_array().is_some_and(|a| !a.is_empty())
        })
    })
    .await;
    let st = hub.states.get(mp).unwrap();
    assert_eq!(st.attributes["volume_level"], json!(0.17));
    assert_eq!(st.attributes["is_volume_muted"], json!(false));
    assert!(st.attributes["source_list"].as_array().unwrap().contains(&json!("YouTube")));
    assert_eq!(hub.states.get("remote.bedroom_tv_remote").unwrap().attributes["layout"], "tv");

    call(&hub, "media_player", "volume_up", json!({"entity_id": mp})).await.unwrap();
    call(&hub, "media_player", "select_source", json!({"entity_id": mp, "source": "HDMI2"})).await.unwrap();
    call(&hub, "remote", "send_command", json!({"entity_id": "remote.bedroom_tv_remote", "command": ["up", "KEY_ENTER"], "delay_secs": 0})).await.unwrap();
    call(&hub, "samsungtv", "send_key", json!({"entity_id": mp, "key": "KEY_HOME"})).await.unwrap();
    wait_for(|| keys(&fake.log).len() >= 5).await;
    assert_eq!(keys(&fake.log), ["KEY_VOLUP", "KEY_HDMI2", "KEY_UP", "KEY_ENTER", "KEY_HOME"]);

    call(&hub, "media_player", "select_source", json!({"entity_id": mp, "source": "YouTube"})).await.unwrap();
    wait_for(|| fake.log.lock().iter().any(|t| t.contains("ed.apps.launch") && t.contains("111299001912") && t.contains("DEEP_LINK"))).await;

    call(&hub, "media_player", "volume_set", json!({"entity_id": mp, "volume_level": 0.3})).await.unwrap();
    assert!(fake
        .log
        .lock()
        .iter()
        .any(|t| t.starts_with("soap \"urn:schemas-upnp-org:service:RenderingControl:1#SetVolume\"") && t.contains("<DesiredVolume>30</DesiredVolume>")));
    call(&hub, "media_player", "volume_mute", json!({"entity_id": mp, "is_volume_muted": true})).await.unwrap();
    assert!(fake.log.lock().iter().any(|t| t.contains("<DesiredMute>1</DesiredMute>")));

    // turn_off sends KEY_POWER once (known on), then nothing while off.
    call(&hub, "media_player", "turn_off", json!({"entity_id": mp})).await.unwrap();
    wait_for(|| keys(&fake.log).iter().filter(|k| *k == "KEY_POWER").count() == 1).await;
    assert_eq!(hub.states.get(mp).unwrap().state, "off");
    *fake.power.lock() = "standby".into();
    call(&hub, "media_player", "turn_off", json!({"entity_id": mp})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(keys(&fake.log).iter().filter(|k| *k == "KEY_POWER").count(), 1);
    // KEY_POWER through the remote is refused while off.
    assert!(call(&hub, "remote", "send_command", json!({"entity_id": "remote.bedroom_tv_remote", "command": "power"}))
        .await
        .unwrap_err()
        .to_string()
        .contains("off"));
}

#[tokio::test]
async fn pairing_denied_fails_setup() {
    let (rest, ws, _fake) = fake_tv(false).await;
    let e = entry(json!({"host": "127.0.0.1", "_test_rest": rest, "_test_ws_url": ws}));
    let (hub, _d) = hub_with(&e).await;
    let err = SamsungTv.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap_err().to_string();
    assert!(err.contains("rejected"), "{err}");
    let stored: ConfigEntry = hub.storage.get("config_entries/s1").unwrap().unwrap();
    assert!(stored.options.get("token").is_none());
}

#[tokio::test]
async fn config_flow_without_a_tv() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let rest = format!("http://127.0.0.1:{port}");
    let e = entry(json!({"host": "127.0.0.1", "_test_rest": rest, "_test_ws_url": format!("ws://127.0.0.1:{port}/")}));
    let (hub, _d) = hub_with(&e).await;
    let err = SamsungTv.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap_err().to_string();
    assert!(err.contains("cannot reach"), "{err}");

    // Already paired: setup works offline and the TV is off.
    let e = entry(json!({"host": "127.0.0.1", "token": "T", "_test_rest": rest, "_test_ws_url": format!("ws://127.0.0.1:{port}/")}));
    let (hub, _d) = hub_with(&e).await;
    SamsungTv.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap();
    wait_for(|| hub.states.get("media_player.bedroom_tv").is_some_and(|s| s.state == "off")).await;
    // No MAC known → turn_on explains instead of failing silently.
    let err = call(&hub, "media_player", "turn_on", json!({"entity_id": "media_player.bedroom_tv"})).await.unwrap_err().to_string();
    assert!(err.contains("MAC"), "{err}");
    let schema = SamsungTv.config_schema();
    let mut o = Map::new();
    o.insert("token".into(), json!("secret"));
    crate::api::redact_options(&mut o, Some(&schema));
    assert_ne!(o["token"], "secret");
}

#[test]
fn discovery_matchers() {
    use crate::discovery::matchers::{match_mdns, match_ssdp, MdnsRecord, Owner, SsdpRecord};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "Samsung".into(), kind: "builtin" }, SamsungTv.discovery())];
    let mut rec = SsdpRecord { host: "192.168.1.61".into(), ..Default::default() };
    rec.headers.insert("st".into(), "urn:samsung.com:device:RemoteControlReceiver:1".into());
    rec.headers.insert("usn".into(), "uuid:0f1e2d3c::urn:samsung.com:device:RemoteControlReceiver:1".into());
    let f = match_ssdp(&owners, &rec, Duration::from_secs(60));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].unique_id, "0f1e2d3c");
    assert_eq!(f[0].options["host"], "192.168.1.61");
    let mut m = MdnsRecord {
        service_type: "_airplay._tcp.local.".into(),
        instance: "Samsung AU7172 55 TV".into(),
        host: "192.168.1.61".into(),
        port: 7000,
        ..Default::default()
    };
    m.txt.insert("manufacturer".into(), "Samsung".into());
    m.txt.insert("deviceid".into(), "84:A4:66:01:02:03".into());
    let f = match_mdns(&owners, &m);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].name, "Samsung AU7172 55 TV");
    m.txt.insert("manufacturer".into(), "Apple Inc.".into());
    assert!(match_mdns(&owners, &m).is_empty());
}
