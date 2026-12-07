use super::*;
use crate::integrations::upnp::testdev::{callback_server, last_change, wait_for, FakeDevice};
use crate::integrations::ConfigEntry;

const DESC: &str = include_str!("../upnp/fixtures/dmr_description.xml");
const AVT_NS: &str = "urn:schemas-upnp-org:metadata-1-0/AVT/";
const RCS_NS: &str = "urn:schemas-upnp-org:metadata-1-0/RCS/";

fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
}

fn entry(opts: Value) -> ConfigEntry {
    ConfigEntry { entry_id: "d1".into(), domain: DOMAIN.into(), title: "Renderer".into(), options: opts.as_object().cloned().unwrap(), enabled: true }
}

async fn call(hub: &Arc<Hub>, service: &str, data: Value) -> Result<Value> {
    hub.call_service("media_player", service, crate::core::Target::default(), data.as_object().cloned().unwrap(), Context::new()).await.map(|r| r.response)
}

fn device_fixture() -> Vec<(&'static str, String)> {
    vec![("/description.xml", DESC.to_owned())]
}

#[tokio::test]
async fn renderer_events_control_and_tts_playback() {
    let dev = FakeDevice::start(device_fixture()).await;
    dev.respond("GetTransportInfo", &[("CurrentTransportState", "STOPPED"), ("CurrentTransportStatus", "OK")]);
    dev.respond("GetPositionInfo", &[("Track", "0"), ("TrackDuration", "0:00:00"), ("RelTime", "0:00:00")]);
    dev.respond("GetVolume", &[("CurrentVolume", "12")]);
    dev.respond("GetMute", &[("CurrentMute", "0")]);
    let cb = callback_server().await;
    let (hub, _d) = hub();
    let e = entry(json!({"location": format!("{}/description.xml", dev.base), "_test_callback_base": cb}));
    hub.storage.set("config_entries/d1", &e).unwrap();
    let mut ctx = SetupCtx::new(hub.clone(), e);
    DlnaDmr.setup(&mut ctx).await.unwrap();
    let mp = "media_player.living_room_renderer";
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "idle" && s.attributes.get("volume_level").is_some())).await;
    assert_eq!(hub.states.get(mp).unwrap().attributes["volume_level"], json!(0.12));
    assert_eq!(hub.states.get(mp).unwrap().attributes["playing"], json!(false));
    // Identity persisted for offline restarts; device registered.
    let stored: ConfigEntry = hub.storage.get("config_entries/d1").unwrap().unwrap();
    assert_eq!(stored.options["udn"], "5f9ec1b3-ed59-4c4f-9a4c-0123456789ab");
    assert!(hub.registry.devices().iter().any(|d| d.manufacturer.as_deref() == Some("Acme")));

    // GENA: both services subscribed, LastChange drives the state.
    wait_for(|| dev.subscribed("/upnp/event/AVTransport1") && dev.subscribed("/upnp/event/RenderingControl1")).await;
    let md = didl::metadata("Song", "http://x/s.mp3", "audio/mpeg", Some("Band"), Some("/art.jpg"));
    let lc = last_change(AVT_NS, &[("TransportState", "PLAYING"), ("CurrentTrackMetaData", &md), ("CurrentTrackDuration", "0:03:00")]);
    assert_eq!(dev.notify("/upnp/event/AVTransport1", "LastChange", &lc).await, 200);
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "playing")).await;
    let st = hub.states.get(mp).unwrap();
    assert_eq!(st.attributes["media_title"], "Song");
    assert_eq!(st.attributes["media_artist"], "Band");
    assert_eq!(st.attributes["media_duration"], json!(180.0));
    assert_eq!(st.attributes["playing"], json!(true));
    assert!(st.attributes["entity_picture"].as_str().unwrap().starts_with("/api/media_source/proxy/"), "LAN art proxied");
    dev.notify("/upnp/event/RenderingControl1", "LastChange", &last_change(RCS_NS, &[("Volume", "40"), ("Mute", "1")])).await;
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.attributes.get("volume_level") == Some(&json!(0.4)) && s.attributes["is_volume_muted"] == json!(true))).await;

    // Control.
    call(&hub, "volume_set", json!({"entity_id": mp, "volume_level": 0.55})).await.unwrap();
    assert_eq!(dev.last("SetVolume").unwrap()["DesiredVolume"], "55");
    call(&hub, "volume_mute", json!({"entity_id": mp, "is_volume_muted": false})).await.unwrap();
    assert_eq!(dev.last("SetMute").unwrap()["DesiredMute"], "0");
    call(&hub, "media_pause", json!({"entity_id": mp})).await.unwrap();
    call(&hub, "media_seek", json!({"entity_id": mp, "seek_position": 75})).await.unwrap();
    assert_eq!(dev.last("Seek").unwrap()["Target"], "0:01:15");
    call(&hub, "media_next_track", json!({"entity_id": mp})).await.unwrap();
    for a in ["SetVolume", "SetMute", "Pause", "Seek", "Next"] {
        assert!(dev.actions().contains(&a.to_owned()), "{a}");
    }

    // play_media with a TTS cache entry (what tts.speak hands over) → URI + DIDL + Play.
    crate::voice::Voice::get(&hub).tts_cache.put("feedbeef01", b"RIFF....").unwrap();
    // Polls after commands read the fake's transport state: make it "playing" for good.
    dev.respond("GetTransportInfo", &[("CurrentTransportState", "PLAYING"), ("CurrentTransportStatus", "OK")]);
    dev.notify("/upnp/event/AVTransport1", "LastChange", &last_change(AVT_NS, &[("TransportState", "PLAYING")])).await;
    wait_for(|| hub.states.get(mp).is_some_and(|s| s.state == "playing")).await;
    dev.clear();
    call(&hub, "play_media", json!({"entity_id": mp, "media_content_id": "media-source://tts/feedbeef01", "media_content_type": "music", "announce": true, "extra": {"title": "Dinner is ready"}})).await.unwrap();
    let set = dev.last("SetAVTransportURI").unwrap();
    assert!(set["CurrentURI"].contains("/api/tts_proxy/") && set["CurrentURI"].ends_with(".wav"), "{}", set["CurrentURI"]);
    let meta = didl::parse(&set["CurrentURIMetaData"]).unwrap();
    assert_eq!(meta[0].title, "Dinner is ready");
    assert_eq!(meta[0].mime().as_deref(), Some("audio/wav"));
    let acts = dev.actions();
    assert_eq!(acts.iter().filter(|a| *a == "Stop" || *a == "SetAVTransportURI" || *a == "Play").cloned().collect::<Vec<_>>(), ["Stop", "SetAVTransportURI", "Play"], "stop while playing, then set + play");

    // Errors surface with the UPnP code.
    dev.fault("Play", 701);
    let err = call(&hub, "media_play", json!({"entity_id": mp})).await.unwrap_err().to_string();
    assert!(err.contains("701"), "{err}");
    assert!(call(&hub, "play_media", json!({"entity_id": mp, "media_content_id": "file:///etc/passwd"})).await.is_err());

    // Browsing a renderer lists the media sources.
    let b = crate::integrations::media_source::browse(&hub, Some(mp), None, None).await.unwrap();
    assert_eq!(b.media_content_id, "media-source://");
}

#[tokio::test]
async fn offline_renderer_and_polling_fallback() {
    let (hub, _d) = hub();
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let loc = format!("http://127.0.0.1:{port}/description.xml");
    // Never reached, no stored identity → clear error.
    let err = DlnaDmr.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"location": loc})))).await.unwrap_err().to_string();
    assert!(err.contains("cannot reach"), "{err}");
    // Known identity → loads offline, shows off.
    DlnaDmr.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"location": loc, "udn": "u1", "device_name": "Bedroom TV"})))).await.unwrap();
    wait_for(|| hub.states.get("media_player.bedroom_tv").is_some_and(|s| s.state == "off")).await;
    assert!(call(&hub, "media_play", json!({"entity_id": "media_player.bedroom_tv"})).await.unwrap_err().to_string().contains("not reachable"));
    assert!(DlnaDmr.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"location": "ftp://x"})))).await.is_err());

    // Device that refuses SUBSCRIBE (no event URLs) is polled.
    let desc = DESC.replace("<eventSubURL>/upnp/event/AVTransport1</eventSubURL>", "<eventSubURL></eventSubURL>").replace("<eventSubURL>/upnp/event/RenderingControl1</eventSubURL>", "<eventSubURL></eventSubURL>");
    let dev = FakeDevice::start(vec![("/d.xml", desc)]).await;
    dev.respond("GetTransportInfo", &[("CurrentTransportState", "PAUSED_PLAYBACK")]);
    dev.respond("GetPositionInfo", &[("Track", "1"), ("TrackDuration", "0:02:00"), ("RelTime", "0:00:30")]);
    dev.respond("GetVolume", &[("CurrentVolume", "5")]);
    let (hub, _d) = self::hub();
    DlnaDmr.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"location": format!("{}/d.xml", dev.base), "name": "Polled"})))).await.unwrap();
    wait_for(|| hub.states.get("media_player.polled").is_some_and(|s| s.state == "paused")).await;
    let st = hub.states.get("media_player.polled").unwrap();
    assert_eq!(st.attributes["media_position"], json!(30.0));
    assert!(!dev.subscribed("/upnp/event/AVTransport1"));
}

#[test]
fn discovery_matcher() {
    use crate::discovery::matchers::{match_ssdp, Owner, SsdpRecord};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "DLNA".into(), kind: "builtin" }, DlnaDmr.discovery())];
    let mut rec = SsdpRecord { host: "192.168.1.50".into(), ..Default::default() };
    rec.headers.insert("nt".into(), "urn:schemas-upnp-org:device:MediaRenderer:1".into());
    rec.headers.insert("usn".into(), "uuid:abc::urn:schemas-upnp-org:device:MediaRenderer:1".into());
    rec.headers.insert("location".into(), "http://192.168.1.50:49152/description.xml".into());
    let f = match_ssdp(&owners, &rec, Duration::from_secs(60));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].unique_id, "abc");
    assert_eq!(f[0].options["location"], "http://192.168.1.50:49152/description.xml");
}
