use super::ssap::*;
use super::*;
use crate::integrations::ConfigEntry;
use futures::StreamExt;
use serde_json::json;
use tokio::net::TcpListener;

// ---------------- framing ----------------

#[test]
fn register_message_has_manifest_and_optional_key() {
    let m = register_msg(None);
    assert_eq!(m["type"], "register");
    assert_eq!(m["id"], "register_0");
    assert_eq!(m["payload"]["pairingType"], "PROMPT");
    assert_eq!(m["payload"]["forcePairing"], false);
    assert!(m["payload"].get("client-key").is_none());
    let man = &m["payload"]["manifest"];
    assert_eq!(man["signed"]["appId"], "com.lge.test");
    assert_eq!(man["signatures"][0]["signatureVersion"], 1);
    let perms: Vec<&str> = man["permissions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    for p in ["CONTROL_POWER", "CONTROL_AUDIO", "WRITE_NOTIFICATION_TOAST", "READ_POWER_STATE", "CONTROL_MOUSE_AND_KEYBOARD", "READ_INSTALLED_APPS"] {
        assert!(perms.contains(&p), "{p}");
    }
    let k = register_msg(Some("abc123"));
    assert_eq!(k["payload"]["client-key"], "abc123");
    assert!(register_msg(Some(""))["payload"].get("client-key").is_none());
}

#[test]
fn request_messages() {
    let r = request_msg("request", "7", "audio/setVolume", Some(&json!({"volume": 10}))).unwrap();
    assert_eq!(r, json!({"type": "request", "id": "7", "uri": "ssap://audio/setVolume", "payload": {"volume": 10}}));
    let s = request_msg("subscribe", "sub:power", "ssap://com.webos.service.tvpower/power/getPowerState", None).unwrap();
    assert_eq!(s["uri"], "ssap://com.webos.service.tvpower/power/getPowerState");
    assert!(s.get("payload").is_none());
    assert_eq!(ssap_uri("luna://com.webos.x/y").unwrap(), "luna://com.webos.x/y");
    assert!(ssap_uri("http://evil").is_err());
    assert!(ssap_uri("a b").is_err());
    assert!(request_msg("request", "1", "x/y", Some(&json!([1]))).is_err());
}

#[test]
fn incoming_classification() {
    assert_eq!(
        parse_incoming(r#"{"type":"response","id":3,"payload":{"returnValue":true}}"#),
        Some(Incoming::Response { id: "3".into(), payload: json!({"returnValue": true}) })
    );
    assert_eq!(parse_incoming(r#"{"type":"registered","id":"register_0","payload":{"client-key":"K"}}"#), Some(Incoming::Registered { key: Some("K".into()) }));
    match parse_incoming(r#"{"type":"error","id":"register_0","error":"403 User denied access","payload":{}}"#) {
        Some(Incoming::Error { id, error, .. }) => {
            assert_eq!(id, "register_0");
            assert!(error.contains("denied"));
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(parse_incoming(r#"{"type":"hello","payload":{}}"#), Some(Incoming::Other));
    assert_eq!(parse_incoming("garbage"), None);
    assert_eq!(payload_error(&json!({"returnValue": false, "errorText": "no"})), Some("no".into()));
    assert_eq!(payload_error(&json!({"returnValue": true})), None);
}

#[test]
fn button_mapping() {
    assert_eq!(button_frame("UP"), "type:button\nname:UP\n\n");
    for (i, o) in [
        ("ok", "ENTER"),
        ("up", "UP"),
        ("volume_up", "VOLUMEUP"),
        ("KEY_VOLDOWN", "VOLUMEDOWN"),
        ("back", "BACK"),
        ("return", "BACK"),
        ("channel_up", "CHANNELUP"),
        ("5", "5"),
        ("num_7", "7"),
        ("blue", "BLUE"),
        ("home", "HOME"),
        ("fast forward", "FASTFORWARD"),
    ] {
        assert_eq!(button_name(i).unwrap(), o, "{i}");
    }
    assert!(button_name("UP\nname:X").is_err());
    assert!(button_name("").is_err());
}

#[test]
fn pointer_url_upgrades_with_tls() {
    let p = json!({"socketPath": "ws://192.168.1.5:3000/resources/abc/netinput.pointer.sock"});
    assert_eq!(client::pointer_url(&p, false).unwrap(), "ws://192.168.1.5:3000/resources/abc/netinput.pointer.sock");
    assert_eq!(client::pointer_url(&p, true).unwrap(), "wss://192.168.1.5:3001/resources/abc/netinput.pointer.sock");
    assert!(client::pointer_url(&json!({"socketPath": "file:///x"}), false).is_err());
}

fn fixtures() -> TvState {
    let mut st = TvState { connected: true, ..Default::default() };
    st.apply("sub:power", &json!({"state": "Active", "returnValue": true}));
    st.apply("sub:app", &json!({"appId": "com.webos.app.hdmi1", "returnValue": true}));
    st.apply("sub:volume", &json!({"volumeStatus": {"volume": 23, "muteStatus": false, "soundOutput": "tv_speaker"}}));
    st.apply("sub:inputs", &json!({"devices": [{"id": "HDMI_1", "label": "PlayStation", "appId": "com.webos.app.hdmi1"}, {"id": "HDMI_2", "label": "HDMI 2", "appId": "com.webos.app.hdmi2"}]}));
    st.apply("sub:apps", &json!({"launchPoints": [{"id": "netflix", "title": "Netflix"}, {"id": "youtube.leanback.v4", "title": "YouTube"}, {"id": "com.webos.app.hdmi1", "title": "HDMI1"}, {"id": LIVE_TV_APP, "title": "Live TV"}]}));
    st.apply(SUB_CHANNELS, &json!({"channelList": [{"channelId": "1_2_3", "channelNumber": "7", "channelName": "BBC One"}]}));
    st
}

#[test]
fn state_mapping() {
    let mut st = fixtures();
    assert!(st.is_on());
    assert_eq!(st.source_list(), ["PlayStation", "HDMI 2", "Live TV", "Netflix", "YouTube"]);
    assert_eq!(st.source().as_deref(), Some("PlayStation"));
    assert_eq!(st.source_call("HDMI 2"), Some((SWITCH_INPUT, json!({"inputId": "HDMI_2"}))));
    assert_eq!(st.source_call("Netflix"), Some((LAUNCH, json!({"id": "netflix"}))));
    assert_eq!(st.source_call("nope"), None);
    let (s, a) = media_attrs(&st, "LG", true);
    assert_eq!(s, "on");
    assert_eq!(a["volume_level"], json!(0.23));
    assert_eq!(a["is_volume_muted"], json!(false));
    assert_eq!(a["sound_output"], "tv_speaker");
    assert_eq!(a["source"], "PlayStation");
    assert_eq!(a["device_class"], "tv");
    let f = a["supported_features"].as_u64().unwrap();
    assert!(f & mf_turn_on() != 0);
    assert_eq!(media_attrs(&st, "LG", false).1["supported_features"].as_u64().unwrap() & mf_turn_on(), 0);

    // Live TV: channel shows up; leaving it clears the channel.
    st.apply("sub:app", &json!({"appId": LIVE_TV_APP}));
    assert!(st.is_live_tv());
    st.apply(SUB_CHANNEL, &json!({"channelId": "1_2_3", "channelNumber": "7", "channelName": "BBC One"}));
    let (_, a) = media_attrs(&st, "LG", true);
    assert_eq!(a["media_title"], "7 BBC One");
    assert_eq!(a["channel"]["number"], "7");
    assert_eq!(st.find_channel("7").unwrap().0, "1_2_3");
    assert_eq!(st.find_channel("bbc one").unwrap().0, "1_2_3");
    st.apply("sub:app", &json!({"appId": "netflix"}));
    assert_eq!(st.channel, None);
    assert_eq!(st.source().as_deref(), Some("Netflix"));

    // Old firmware volume format + app removal.
    assert!(st.apply("sub:volume", &json!({"volume": 5, "muted": true})));
    assert_eq!(st.muted, Some(true));
    st.apply("sub:apps", &json!({"change": "removed", "id": "netflix"}));
    assert!(!st.apps.contains_key("netflix"));
    assert!(!st.apply("sub:unknown", &json!({})));

    // Standby / disconnected → off, without volume attributes.
    st.apply("sub:power", &json!({"state": "Active Standby"}));
    let (s, a) = media_attrs(&st, "LG", true);
    assert_eq!(s, "off");
    assert!(a.get("volume_level").is_none());
    st.apply("sub:power", &json!({"state": "Screen Off"}));
    assert!(st.is_on());
    st.connected = false;
    assert!(!st.is_on());
}

fn mf_turn_on() -> u64 {
    crate::core::features::media_player::TURN_ON
}

#[test]
fn mac_and_toast() {
    let conn = json!({"wiredInfo": {"macAddress": "a8:23:fe:00:00:01"}, "wifiInfo": {"macAddress": "a8:23:fe:00:00:02"}});
    assert_eq!(mac_from(&json!({}), &conn).as_deref(), Some("a8:23:fe:00:00:01"));
    let wifi = json!({"wiredInfo": {"macAddress": "a8:23:fe:00:00:01", "state": "disconnected"}, "wifiInfo": {"macAddress": "a8:23:fe:00:00:02", "state": "connected"}});
    assert_eq!(mac_from(&json!({}), &wifi).as_deref(), Some("a8:23:fe:00:00:02"));
    assert_eq!(mac_from(&json!({"device_id": "A8:23:FE:00:00:03"}), &json!({})).as_deref(), Some("a8:23:fe:00:00:03"));
    assert_eq!(mac_from(&json!({}), &json!({})), None);
    assert_eq!(toast_payload("hi", None).unwrap(), json!({"message": "hi"}));
    assert!(toast_payload(" ", None).is_err());
    let mut d = Map::new();
    d.insert("command".into(), json!(["UP", "ENTER"]));
    assert_eq!(commands(&d).unwrap(), ["UP", "ENTER"]);
    d.insert("command".into(), json!("HOME"));
    assert_eq!(commands(&d).unwrap(), ["HOME"]);
    d.remove("command");
    assert!(commands(&d).is_err());
}

// ---------------- fake TV ----------------

#[derive(Clone, Copy, PartialEq)]
enum Pairing {
    Accept,
    Deny,
}

type Log = Arc<Mutex<Vec<Value>>>;

/// A fake webOS TV on ws://127.0.0.1:<port>. Main socket at `/`, pointer socket at `/pointer`.
async fn fake_tv(pairing: Pairing) -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log: Log = Arc::new(Mutex::new(vec![]));
    let lg = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { return };
            let log = lg.clone();
            tokio::spawn(async move {
                let path = Arc::new(Mutex::new(String::new()));
                let p2 = path.clone();
                #[allow(clippy::result_large_err)]
                let cb = move |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
                    *p2.lock() = req.uri().path().to_owned();
                    Ok(resp)
                };
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(s, cb).await else { return };
                let pointer = path.lock().as_str() == "/pointer";
                while let Some(Ok(m)) = ws.next().await {
                    let Message::Text(t) = m else { continue };
                    if pointer {
                        log.lock().push(json!({"pointer": t.to_string()}));
                        continue;
                    }
                    let v: Value = serde_json::from_str(&t).unwrap();
                    log.lock().push(v.clone());
                    let id = v["id"].clone();
                    let reply = |payload: Value| json!({"type": "response", "id": id, "payload": payload}).to_string();
                    let send = |s: String| Message::text(s);
                    match v["type"].as_str().unwrap_or("") {
                        "register" => {
                            if v["payload"]["client-key"].is_string() {
                                ws.send(send(json!({"type": "registered", "id": id, "payload": {"client-key": v["payload"]["client-key"]}}).to_string()))
                                    .await
                                    .unwrap();
                                continue;
                            }
                            ws.send(send(reply(json!({"pairingType": "PROMPT", "returnValue": true})))).await.unwrap();
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            let m = match pairing {
                                Pairing::Accept => json!({"type": "registered", "id": id, "payload": {"client-key": "KEY123"}}),
                                Pairing::Deny => json!({"type": "error", "id": id, "error": "403 User denied access", "payload": {}}),
                            };
                            ws.send(send(m.to_string())).await.unwrap();
                        }
                        "subscribe" => {
                            let p = match v["uri"].as_str().unwrap().trim_start_matches("ssap://") {
                                GET_POWER_STATE => json!({"state": "Active"}),
                                GET_FOREGROUND_APP => json!({"appId": LIVE_TV_APP}),
                                GET_VOLUME => json!({"volumeStatus": {"volume": 12, "muteStatus": false}}),
                                GET_SOUND_OUTPUT => json!({"soundOutput": "tv_speaker"}),
                                LIST_LAUNCH_POINTS => json!({"launchPoints": [{"id": "netflix", "title": "Netflix"}]}),
                                GET_INPUTS => json!({"devices": [{"id": "HDMI_1", "label": "HDMI 1", "appId": "com.webos.app.hdmi1"}]}),
                                GET_CHANNEL_LIST => json!({"channelList": [{"channelId": "c7", "channelNumber": "7", "channelName": "Seven"}]}),
                                GET_CURRENT_CHANNEL => json!({"channelId": "c7", "channelNumber": "7", "channelName": "Seven"}),
                                _ => json!({"returnValue": false, "errorText": "unknown"}),
                            };
                            ws.send(send(reply(p))).await.unwrap();
                        }
                        "request" => {
                            let p = match v["uri"].as_str().unwrap().trim_start_matches("ssap://") {
                                SYSTEM_INFO => json!({"modelName": "OLED55C1", "returnValue": true}),
                                SW_INFO => json!({"device_id": "a8:23:fe:11:22:33", "returnValue": true}),
                                POINTER_SOCKET => json!({"socketPath": format!("ws://{addr}/pointer"), "returnValue": true}),
                                "system/fail" => json!({"returnValue": false, "errorText": "nope"}),
                                _ => json!({"returnValue": true}),
                            };
                            ws.send(send(reply(p))).await.unwrap();
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (format!("ws://{addr}/"), log)
}

fn entry(options: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "e1".into(), domain: DOMAIN.into(), title: "Living TV".into(), options: options.as_object().unwrap().clone(), enabled: true }
}

async fn hub_with(e: &ConfigEntry) -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    hub.storage.set(&format!("config_entries/{}", e.entry_id), e).unwrap();
    (hub, d)
}

async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not met");
}

fn uris(log: &Log) -> Vec<String> {
    log.lock().iter().filter_map(|v| v["uri"].as_str().map(|s| s.trim_start_matches("ssap://").to_owned())).collect()
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<Value> {
    hub.call_service(domain, service, crate::core::Target::default(), data.as_object().unwrap().clone(), Context::new()).await.map(|r| r.response)
}

#[tokio::test]
async fn pairing_then_control_against_fake_tv() {
    let (url, log) = fake_tv(Pairing::Accept).await;
    let e = entry(json!({"host": "127.0.0.1", "_test_ws_url": url}));
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    WebOsTv.setup(&mut ctx).await.unwrap();

    // Pairing stored the key and the MAC learned from the TV.
    let stored: ConfigEntry = hub.storage.get("config_entries/e1").unwrap().unwrap();
    assert_eq!(stored.options["client_key"], "KEY123");
    assert_eq!(stored.options["mac"], "a8:23:fe:11:22:33");

    let mp = "media_player.living_tv";
    wait_for(|| {
        hub.states.get(mp).is_some_and(|s| {
            s.state == "on" && s.attributes.get("media_title").is_some() && s.attributes.get("volume_level").is_some() && s.attributes.get("mac").is_some()
        })
    })
    .await;
    let st = hub.states.get(mp).unwrap();
    assert_eq!(st.attributes["volume_level"], json!(0.12));
    assert_eq!(st.attributes["source"], "Live TV");
    assert_eq!(st.attributes["media_title"], "7 Seven");
    assert_eq!(st.attributes["mac"], "a8:23:fe:11:22:33");
    let remote = hub.states.get("remote.living_tv_remote").unwrap();
    assert_eq!(remote.state, "on");
    assert_eq!(remote.attributes["layout"], "tv");

    // The reconnect after pairing used the stored key.
    assert!(log.lock().iter().filter(|v| v["type"] == "register").any(|v| v["payload"]["client-key"] == "KEY123"));

    call(&hub, "media_player", "volume_set", json!({"entity_id": mp, "volume_level": 0.3})).await.unwrap();
    assert!(log.lock().iter().any(|v| v["uri"] == "ssap://audio/setVolume" && v["payload"]["volume"] == 30));
    call(&hub, "media_player", "select_source", json!({"entity_id": mp, "source": "HDMI 1"})).await.unwrap();
    assert!(log.lock().iter().any(|v| v["uri"] == "ssap://tv/switchInput" && v["payload"]["inputId"] == "HDMI_1"));
    call(&hub, "media_player", "media_next_track", json!({"entity_id": mp})).await.unwrap();
    assert!(uris(&log).contains(&CHANNEL_UP.to_owned()), "live TV: next = channel up");
    call(&hub, "media_player", "play_media", json!({"entity_id": mp, "media_content_id": "7", "media_content_type": "channel"})).await.unwrap();
    assert!(log.lock().iter().any(|v| v["uri"] == "ssap://tv/openChannel" && v["payload"]["channelId"] == "c7"));
    call(&hub, "webostv", "select_sound_output", json!({"entity_id": mp, "sound_output": "external_arc"})).await.unwrap();
    assert!(log.lock().iter().any(|v| v["payload"]["output"] == "external_arc"));
    call(&hub, "webostv", "notify", json!({"entity_id": mp, "message": "Hello"})).await.unwrap();
    assert!(log.lock().iter().any(|v| v["uri"] == "ssap://system.notifications/createToast" && v["payload"]["message"] == "Hello"));
    // notify.<tv> (HA notify platform) → toast.
    call(&hub, "notify", "living_tv", json!({"message": "Dinner"})).await.unwrap();
    assert!(log.lock().iter().any(|v| v["uri"] == "ssap://system.notifications/createToast" && v["payload"]["message"] == "Dinner"));
    // App / channel browser.
    let root = crate::integrations::media_source::browse(&hub, Some(mp), None, None).await.unwrap();
    let kids: Vec<String> = root.children.iter().flatten().map(|c| c.title.clone()).collect();
    assert!(kids.contains(&"Apps".to_owned()) && kids.contains(&"Channels".to_owned()), "{kids:?}");
    let apps = crate::integrations::media_source::browse(&hub, Some(mp), Some("apps"), None).await.unwrap();
    let netflix = apps.children.iter().flatten().find(|c| c.title == "Netflix").unwrap();
    assert_eq!((netflix.media_content_id.as_str(), netflix.media_content_type.as_str(), netflix.can_play), ("netflix", "app", true));
    let chans = crate::integrations::media_source::browse(&hub, Some(mp), Some("channels"), None).await.unwrap();
    assert_eq!(chans.children.iter().flatten().next().unwrap().title, "7 Seven");
    // Media URLs / media sources open in the TV browser (best effort).
    call(&hub, "media_player", "play_media", json!({"entity_id": mp, "media_content_id": "http://192.168.1.5/a.mp4", "media_content_type": "video"}))
        .await
        .unwrap();
    assert!(log.lock().iter().any(|v| v["uri"] == "ssap://system.launcher/open" && v["payload"]["target"] == "http://192.168.1.5/a.mp4"));
    let r = call(&hub, "webostv", "command", json!({"entity_id": mp, "command": "system/getSystemInfo"})).await.unwrap();
    assert_eq!(r["modelName"], "OLED55C1");
    let err = call(&hub, "webostv", "command", json!({"entity_id": mp, "command": "system/fail"})).await.unwrap_err();
    assert!(err.to_string().contains("nope"));

    call(&hub, "remote", "send_command", json!({"entity_id": "remote.living_tv_remote", "command": ["up", "ok"], "delay_secs": 0})).await.unwrap();
    call(&hub, "webostv", "button", json!({"entity_id": "remote.living_tv_remote", "button": "HOME"})).await.unwrap();
    wait_for(|| log.lock().iter().filter(|v| v.get("pointer").is_some()).count() >= 3).await;
    let frames: Vec<String> = log.lock().iter().filter_map(|v| v["pointer"].as_str().map(str::to_owned)).collect();
    assert_eq!(frames, [button_frame("UP"), button_frame("ENTER"), button_frame("HOME")]);

    call(&hub, "media_player", "turn_off", json!({"entity_id": mp})).await.unwrap();
    assert!(uris(&log).contains(&TURN_OFF.to_owned()));
    // Non-TV entity for a domain service is refused.
    assert!(call(&hub, "webostv", "button", json!({"entity_id": "light.x", "button": "UP"})).await.is_err());
}

#[tokio::test]
async fn pairing_denied_fails_setup() {
    let (url, _log) = fake_tv(Pairing::Deny).await;
    let e = entry(json!({"host": "127.0.0.1", "_test_ws_url": url}));
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    let err = WebOsTv.setup(&mut ctx).await.unwrap_err().to_string();
    assert!(err.contains("rejected"), "{err}");
    let stored: ConfigEntry = hub.storage.get("config_entries/e1").unwrap().unwrap();
    assert!(stored.options.get("client_key").is_none());
}

#[tokio::test]
async fn config_flow_without_a_tv() {
    // Free port, nothing listening: pairing reports the TV as unreachable.
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let e = entry(json!({"host": "127.0.0.1", "_test_ws_url": format!("ws://127.0.0.1:{port}/")}));
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    let err = WebOsTv.setup(&mut ctx).await.unwrap_err().to_string();
    assert!(err.contains("cannot reach"), "{err}");

    // With a stored key setup succeeds offline: entities exist, the TV shows as off.
    let e = entry(json!({"host": "127.0.0.1", "client_key": "K", "mac": "aa:bb:cc:dd:ee:ff", "_test_ws_url": format!("ws://127.0.0.1:{port}/")}));
    let (hub, _d) = hub_with(&e).await;
    let mut ctx = SetupCtx::new(hub.clone(), e);
    WebOsTv.setup(&mut ctx).await.unwrap();
    wait_for(|| hub.states.get("media_player.living_tv").is_some_and(|s| s.state == "off")).await;
    let st = hub.states.get("media_player.living_tv").unwrap();
    assert!(st.attributes["supported_features"].as_u64().unwrap() & mf_turn_on() != 0);
    assert!(call(&hub, "media_player", "volume_up", json!({"entity_id": "media_player.living_tv"})).await.unwrap_err().to_string().contains("not connected"));

    // Schema: secret marked as password, host required; bad options rejected.
    let schema = WebOsTv.config_schema();
    assert_eq!(schema["properties"]["client_key"]["format"], "password");
    let mut o = Map::new();
    o.insert("client_key".into(), json!("secret"));
    crate::api::redact_options(&mut o, Some(&schema));
    assert_ne!(o["client_key"], "secret");
    let e = entry(json!({"host": "http://x/y"}));
    let (hub, _d) = hub_with(&e).await;
    assert!(WebOsTv.setup(&mut SetupCtx::new(hub, e)).await.is_err());
}

#[test]
fn discovery_matchers() {
    use crate::discovery::matchers::{match_ssdp, Owner, SsdpRecord};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "LG".into(), kind: "builtin" }, WebOsTv.discovery())];
    let mut rec = SsdpRecord { host: "192.168.1.60".into(), ..Default::default() };
    rec.headers.insert("st".into(), "urn:lge-com:service:webos-second-screen:1".into());
    rec.headers.insert("usn".into(), "uuid:abc-123::urn:lge-com:service:webos-second-screen:1".into());
    let f = match_ssdp(&owners, &rec, Duration::from_secs(60));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].unique_id, "abc-123");
    assert_eq!(f[0].options["host"], "192.168.1.60");
    rec.description.insert("manufacturer".into(), "LG Electronics".into());
    rec.description.insert("friendlyname".into(), "[LG] webOS TV OLED55C1".into());
    let f = match_ssdp(&owners, &rec, Duration::from_secs(60));
    assert_eq!(f[0].name, "[LG] webOS TV OLED55C1");
}
