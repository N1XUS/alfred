use super::*;
use crate::integrations::upnp::testdev::wait_for;
use crate::integrations::ConfigEntry;

use crate::testkit::hub;

fn entry(opts: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "c1".into(), domain: DOMAIN.into(), title: "Living Room TV".into(), options: opts.as_object().cloned().unwrap(), enabled: true }
}

async fn call(hub: &Arc<Hub>, service: &str, data: Value) -> Result<Value> {
    hub.call_service("media_player", service, crate::core::Target::default(), data.as_object().cloned().unwrap(), Context::new()).await.map(|r| r.response)
}

/// Fake Cast device state.
#[derive(Default)]
struct DevState {
    volume: f64,
    muted: bool,
    app: Option<(String, String)>,
    media: Option<Value>,
    player_state: String,
    received: Vec<(String, String, Value)>,
    push: Option<mpsc::UnboundedSender<CastMessage>>,
}

struct FakeCast {
    port: u16,
    st: Arc<Mutex<DevState>>,
}

impl FakeCast {
    async fn start() -> Self {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cert = rustls::pki_types::CertificateDer::from(include_bytes!("fixtures/test_cert.der").to_vec());
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(include_bytes!("fixtures/test_key.der").to_vec().into());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let st = Arc::new(Mutex::new(DevState { volume: 0.3, player_state: "IDLE".into(), ..Default::default() }));
        let st2 = st.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = l.accept().await {
                let Ok(tls) = acceptor.accept(tcp).await else { continue };
                let st = st2.clone();
                tokio::spawn(async move {
                    let (mut rd, mut wr) = tokio::io::split(tls);
                    let (tx, mut rx) = mpsc::unbounded_channel::<CastMessage>();
                    st.lock().push = Some(tx.clone());
                    tokio::spawn(async move {
                        while let Some(m) = rx.recv().await {
                            if wr.write_all(&encode(&m)).await.is_err() {
                                break;
                            }
                        }
                    });
                    while let Ok(m) = read_frame(&mut rd).await {
                        let p = m.payload();
                        let replies = handle(&st, &m.destination_id, &m.namespace, &p);
                        for (src, ns, r) in replies {
                            let _ = tx.send(CastMessage::json(&src, &m.source_id, &ns, &r));
                        }
                    }
                });
            }
        });
        Self { port, st }
    }
    fn received(&self, ns: &str, ty: &str) -> Vec<Value> {
        self.st.lock().received.iter().filter(|(_, n, p)| n == ns && p["type"] == ty).map(|(_, _, p)| p.clone()).collect()
    }
    /// Unsolicited status (another sender changed something).
    fn push(&self, src: &str, ns: &str, p: Value) {
        let tx = self.st.lock().push.clone().unwrap();
        tx.send(CastMessage::json(src, "*", ns, &p)).unwrap();
    }
}

fn receiver_status(s: &DevState, rid: u64) -> Value {
    let apps = match &s.app {
        Some((id, name)) => {
            json!([{"appId": id, "displayName": name, "sessionId": "sess-1", "transportId": "web-5", "statusText": name, "namespaces": [{"name": NS_MEDIA}]}])
        }
        None => json!([]),
    };
    json!({"type": "RECEIVER_STATUS", "requestId": rid, "status": {"applications": apps, "volume": {"level": s.volume, "muted": s.muted}}})
}

fn media_status(s: &DevState, rid: u64) -> Value {
    let mut st = json!({"mediaSessionId": 7, "playerState": s.player_state, "currentTime": 3.0});
    if let Some(m) = &s.media {
        st["media"] = m.clone();
    }
    json!({"type": "MEDIA_STATUS", "requestId": rid, "status": if s.media.is_some() { json!([st]) } else { json!([]) }})
}

fn handle(st: &Mutex<DevState>, dst: &str, ns: &str, p: &Value) -> Vec<(String, String, Value)> {
    let mut s = st.lock();
    s.received.push((dst.to_owned(), ns.to_owned(), p.clone()));
    let rid = p["requestId"].as_u64().unwrap_or(0);
    let ty = p["type"].as_str().unwrap_or("");
    let rcv = |s: &DevState| vec![(RECEIVER.to_owned(), NS_RECEIVER.to_owned(), receiver_status(s, rid))];
    match (ns, ty) {
        (NS_HEARTBEAT, "PING") => vec![(dst.to_owned(), NS_HEARTBEAT.to_owned(), json!({"type": "PONG"}))],
        (NS_RECEIVER, "GET_STATUS") => rcv(&s),
        (NS_RECEIVER, "LAUNCH") => {
            let id = p["appId"].as_str().unwrap_or("").to_owned();
            if id == "BAD" {
                return vec![(RECEIVER.into(), NS_RECEIVER.into(), json!({"type": "LAUNCH_ERROR", "requestId": rid, "reason": "NOT_FOUND"}))];
            }
            let name = if id == DEFAULT_MEDIA_RECEIVER { "Default Media Receiver".to_owned() } else { format!("App {id}") };
            s.app = Some((id, name));
            s.media = None;
            rcv(&s)
        }
        (NS_RECEIVER, "STOP") => {
            s.app = None;
            s.media = None;
            rcv(&s)
        }
        (NS_RECEIVER, "SET_VOLUME") => {
            if let Some(l) = p["volume"]["level"].as_f64() {
                s.volume = l;
            }
            if let Some(m) = p["volume"]["muted"].as_bool() {
                s.muted = m;
            }
            rcv(&s)
        }
        (NS_MEDIA, t) => {
            match t {
                "LOAD" => {
                    s.media = Some(p["media"].clone());
                    s.player_state = "PLAYING".into();
                }
                "PAUSE" => s.player_state = "PAUSED".into(),
                "PLAY" => s.player_state = "PLAYING".into(),
                "STOP" => s.player_state = "IDLE".into(),
                _ => {}
            }
            vec![("web-5".into(), NS_MEDIA.into(), media_status(&s, rid))]
        }
        _ => vec![],
    }
}

#[tokio::test]
async fn cast_device_states_control_and_tts() {
    let dev = FakeCast::start().await;
    let (hub, _d) = hub();
    Cast.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "port": dev.port, "uuid": "abc", "model": "Chromecast"})))).await.unwrap();
    let mp = "media_player.living_room_tv";
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "off")).await;
    let st = hub.states.get(mp).unwrap();
    assert_eq!(st.attributes["volume_level"], json!(0.3));
    assert_eq!(st.attributes["playing"], json!(false));
    assert_eq!(st.attributes["cast_type"], "cast");
    assert!(hub.registry.devices().iter().any(|d| d.manufacturer.as_deref() == Some("Google")));
    assert_eq!(dev.received(NS_CONNECTION, "CONNECT").len(), 1);

    // Volume.
    call(&hub, "volume_set", json!({"entity_id": mp, "volume_level": 0.6})).await.unwrap();
    assert_eq!(dev.received(NS_RECEIVER, "SET_VOLUME")[0]["volume"]["level"], json!(0.6));
    call(&hub, "volume_mute", json!({"entity_id": mp, "is_volume_muted": true})).await.unwrap();
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.attributes["is_volume_muted"] == json!(true) && s.attributes["volume_level"] == json!(0.6))).await;

    // Nothing playing → transport commands fail cleanly.
    assert!(call(&hub, "media_pause", json!({"entity_id": mp})).await.unwrap_err().to_string().contains("nothing is playing"));

    // TTS: play_media of a tts media source launches the DMR, connects the transport and LOADs the LAN URL.
    crate::voice::Voice::get(&hub).tts_cache.put("feedbeef02", b"RIFF....").unwrap();
    call(
        &hub,
        "play_media",
        json!({"entity_id": mp, "media_content_id": "media-source://tts/feedbeef02", "media_content_type": "music", "extra": {"title": "Dinner is ready"}}),
    )
    .await
    .unwrap();
    assert_eq!(dev.received(NS_RECEIVER, "LAUNCH")[0]["appId"], DEFAULT_MEDIA_RECEIVER);
    let load = dev.received(NS_MEDIA, "LOAD").pop().unwrap();
    assert_eq!(load["sessionId"], "sess-1");
    assert!(load["media"]["contentId"].as_str().unwrap().contains("/api/tts_proxy/"), "{load}");
    assert_eq!(load["media"]["contentType"], "audio/wav");
    assert_eq!(load["media"]["metadata"]["title"], "Dinner is ready");
    assert!(dev.st.lock().received.iter().any(|(d, n, p)| d == "web-5" && n == NS_CONNECTION && p["type"] == "CONNECT"), "transport connected");
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "playing")).await;
    let st = hub.states.get(mp).unwrap();
    assert_eq!(st.attributes["playing"], json!(true));
    assert_eq!(st.attributes["app_id"], DEFAULT_MEDIA_RECEIVER);
    assert_eq!(st.attributes["app_name"], "Default Media Receiver");
    assert_eq!(st.attributes["media_title"], "Dinner is ready");
    assert_eq!(st.attributes["media_content_type"], "music");

    // Transport.
    call(&hub, "media_pause", json!({"entity_id": mp})).await.unwrap();
    assert_eq!(dev.received(NS_MEDIA, "PAUSE")[0]["mediaSessionId"], 7);
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "paused" && s.attributes["playing"] == json!(false))).await;
    call(&hub, "media_seek", json!({"entity_id": mp, "seek_position": 42})).await.unwrap();
    assert_eq!(dev.received(NS_MEDIA, "SEEK")[0]["currentTime"], json!(42.0));
    call(&hub, "media_next_track", json!({"entity_id": mp})).await.unwrap();
    assert_eq!(dev.received(NS_MEDIA, "QUEUE_UPDATE")[0]["jump"], 1);

    // Unsolicited status from another sender (artwork / metadata).
    dev.push("web-5", NS_MEDIA, json!({"type": "MEDIA_STATUS", "requestId": 0, "status": [{"mediaSessionId": 7, "playerState": "PLAYING", "currentTime": 10.0, "media": {"contentId": "x", "contentType": "video/mp4", "duration": 596.0, "metadata": {"metadataType": 1, "title": "Big Buck Bunny", "images": [{"url": "https://example.com/bbb.jpg"}]}}}]}));
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.attributes.get("media_title") == Some(&json!("Big Buck Bunny")))).await;
    let st = hub.states.get(mp).unwrap();
    assert_eq!(st.attributes["entity_picture"], "https://example.com/bbb.jpg");
    assert_eq!(st.attributes["media_content_type"], "movie");
    assert_eq!(st.attributes["media_duration"], json!(596.0));

    // App launch / errors / quit.
    call(&hub, "play_media", json!({"entity_id": mp, "media_content_id": "233637DE", "media_content_type": "app"})).await.unwrap();
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.attributes.get("app_id") == Some(&json!("233637DE")))).await;
    let err = call(&hub, "play_media", json!({"entity_id": mp, "media_content_id": "BAD", "media_content_type": "app"})).await.unwrap_err().to_string();
    assert!(err.contains("LAUNCH_ERROR"), "{err}");
    call(&hub, "turn_off", json!({"entity_id": mp})).await.unwrap();
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "off" && s.attributes.get("app_id").is_none())).await;
    assert!(call(&hub, "play_media", json!({"entity_id": mp, "media_content_id": "file:///etc/passwd"})).await.is_err());
}

#[tokio::test]
async fn unreachable_device_and_group() {
    let (hub, _d) = hub();
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    Cast.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "port": port, "name": "Kitchen group", "model": "Google Cast Group"}))))
        .await
        .unwrap();
    let mp = "media_player.kitchen_group";
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == STATE_UNAVAILABLE)).await;
    assert_eq!(hub.states.get(mp).unwrap().attributes["cast_type"], "group");
    assert!(call(&hub, "volume_set", json!({"entity_id": mp, "volume_level": 0.2})).await.unwrap_err().to_string().contains("not connected"));
    assert!(Cast.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "port": 70000})))).await.is_err());

    // Group members via multizone.
    let dev = FakeCast::start().await;
    let (hub, _d) = self::hub();
    Cast.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"host": "127.0.0.1", "port": dev.port, "name": "Downstairs", "model": "Google Cast Group"}))))
        .await
        .unwrap();
    let mp = "media_player.downstairs";
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "off")).await;
    assert_eq!(dev.received(NS_MULTIZONE, "GET_STATUS").len(), 1);
    dev.push(RECEIVER, NS_MULTIZONE, json!({"type": "MULTIZONE_STATUS", "status": {"devices": [{"name": "Kitchen"}, {"name": "Office"}]}}));
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.attributes.get("cast_group_members") == Some(&json!(["Kitchen", "Office"])))).await;
}

#[test]
fn discovery_matcher() {
    use crate::discovery::matchers::{match_mdns, MdnsRecord, Owner};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "Google Cast".into(), kind: "builtin" }, Cast.discovery())];
    let mut rec = MdnsRecord {
        service_type: "_googlecast._tcp.local.".into(),
        instance: "Chromecast-abc".into(),
        host: "192.168.1.70".into(),
        port: 8009,
        ..Default::default()
    };
    for (k, v) in [("id", "abc123"), ("fn", "Living Room TV"), ("md", "Chromecast")] {
        rec.txt.insert(k.into(), v.into());
    }
    let f = match_mdns(&owners, &rec);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].unique_id, "abc123");
    assert_eq!(f[0].name, "Living Room TV");
    assert_eq!(f[0].options["host"], "192.168.1.70");
    assert_eq!(f[0].options["port"], json!(8009));
    assert_eq!(f[0].options["model"], "Chromecast");
}
