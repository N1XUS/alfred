use super::*;
use crate::integrations::upnp::testdev::{callback_server, last_change, wait_for, FakeDevice};
use crate::integrations::ConfigEntry;

const DESC: &str = include_str!("fixtures/device_description.xml");
const ZGS: &str = include_str!("fixtures/zone_group_state.xml");
const FAVS: &str = include_str!("fixtures/favorites.xml");
const KITCHEN: &str = "RINCON_000E58A0B1C201400";
const LIVING: &str = "RINCON_000E58A0B1C301400";

use crate::testkit::hub;

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<Value> {
    hub.call_service(domain, service, crate::core::Target::default(), data.as_object().cloned().unwrap(), Context::new()).await.map(|r| r.response)
}

async fn fake(uid: &str, room: &str, soundbar: bool) -> FakeDevice {
    let desc = DESC.replace(KITCHEN, uid).replace("<roomName>Kitchen</roomName>", &format!("<roomName>{room}</roomName>"));
    let d = FakeDevice::start(vec![("/xml/device_description.xml", desc)]).await;
    d.respond("GetTransportInfo", &[("CurrentTransportState", "STOPPED")]);
    d.respond("GetPositionInfo", &[("Track", "0"), ("RelTime", "0:00:00"), ("TrackDuration", "0:00:00")]);
    d.respond("GetMediaInfo", &[("CurrentURI", ""), ("CurrentURIMetaData", "")]);
    d.respond("GetVolume", &[("CurrentVolume", "20")]);
    d.respond("GetMute", &[("CurrentMute", "0")]);
    d.respond("GetBass", &[("CurrentBass", "1")]);
    d.respond("GetTreble", &[("CurrentTreble", "-1")]);
    d.respond("GetLoudness", &[("CurrentLoudness", "1")]);
    d.respond("GetTransportSettings", &[("PlayMode", "NORMAL")]);
    if soundbar {
        d.respond("GetEQ", &[("CurrentValue", "0")]);
    } else {
        d.fault("GetEQ", 402);
    }
    d
}

fn entry(id: &str, base: &str, cb: &str) -> ConfigEntry {
    ConfigEntry {
        entry_id: id.into(),
        domain: DOMAIN.into(),
        title: "Sonos".into(),
        options: json!({"host": "127.0.0.1", "_test_base": base, "_test_callback_base": cb}).as_object().cloned().unwrap(),
        enabled: true,
    }
}

#[test]
fn play_modes() {
    for (s, r) in [(false, "off"), (false, "all"), (false, "one"), (true, "off"), (true, "all"), (true, "one")] {
        assert_eq!(shuffle_repeat(play_mode(s, r)), (s, r));
    }
    let objs = didl::parse(FAVS).unwrap();
    assert_eq!(objs.len(), 2);
    assert_eq!(objs[0].title, "Jazz Radio");
    assert!(objs[0].res_md.as_deref().unwrap().contains("audioBroadcast"));
    let n = browse_node(&objs[1], "http://x:1400");
    assert!(n.can_play && n.media_class == "playlist" && n.media_content_type == "favorite_item_id");
    let pl = didl::parse(include_str!("fixtures/playlists.xml")).unwrap();
    assert!(browse_node(&pl[0], "http://x:1400").can_play);
}

#[tokio::test]
async fn speakers_groups_favorites_eq_and_announcements() {
    let k = fake(KITCHEN, "Kitchen", true).await;
    let l = fake(LIVING, "Living Room", false).await;
    let zgs = ZGS.replace("http://192.168.1.31:1400", &k.base).replace("http://192.168.1.32:1400", &l.base);
    for d in [&k, &l] {
        d.respond("GetZoneGroupState", &[("ZoneGroupState", &zgs)]);
        d.respond("Browse", &[("Result", FAVS), ("NumberReturned", "2"), ("TotalMatches", "2")]);
    }
    let cb = callback_server().await;
    let (hub, _d) = hub();
    for (id, d) in [("k1", &k), ("l1", &l)] {
        let e = entry(id, &d.base, &cb);
        hub.storage.set(&format!("config_entries/{id}"), &e).unwrap();
        Sonos.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap();
    }
    let (km, lm) = ("media_player.kitchen", "media_player.living_room");
    wait_for(|| hub.states.get(lm).is_some_and(|s| s.attributes.get("group_members").and_then(Value::as_array).is_some_and(|a| a.len() == 2))).await;
    let st = hub.states.get(km).unwrap();
    assert_eq!(st.state, "idle");
    assert_eq!(st.attributes["group_members"], json!([km, lm]), "coordinator first");
    assert_eq!(st.attributes["source_list"], json!(["Jazz Radio", "Morning Mix"]));
    assert_eq!(st.attributes["volume_level"], json!(0.2));
    assert_eq!(st.attributes["playing"], json!(false));
    assert_ne!(st.attributes["supported_features"].as_u64().unwrap() & mf::GROUPING, 0);
    assert_eq!(hub.states.get("number.kitchen_bass").unwrap().state, "1");
    assert_eq!(hub.states.get("switch.kitchen_loudness").unwrap().state, "on");
    assert!(hub.states.get("switch.kitchen_night_mode").is_some(), "soundbar settings");
    assert!(hub.states.get("switch.living_room_night_mode").is_none(), "not a soundbar");
    let stored: ConfigEntry = hub.storage.get("config_entries/k1").unwrap().unwrap();
    assert_eq!(stored.options["uid"], KITCHEN);

    // Events: the coordinator's transport drives both members; RC events drive EQ.
    wait_for(|| {
        k.subscribed("/MediaRenderer/AVTransport/Event") && k.subscribed("/ZoneGroupTopology/Event") && k.subscribed("/MediaRenderer/RenderingControl/Event")
    })
    .await;
    let md = didl::metadata("Blue in Green", "x-file-cifs://nas/blue.flac", "audio/flac", Some("Miles Davis"), Some("/getaa?s=1"));
    let lc =
        last_change("urn:schemas-upnp-org:metadata-1-0/AVT/", &[("TransportState", "PLAYING"), ("CurrentTrackMetaData", &md), ("CurrentPlayMode", "SHUFFLE")]);
    assert_eq!(k.notify("/MediaRenderer/AVTransport/Event", "LastChange", &lc).await, 200);
    wait_for(|| hub.states.get(lm).is_some_and(|s| s.state == "playing" && s.attributes.get("media_title") == Some(&json!("Blue in Green")))).await;
    let st = hub.states.get(km).unwrap();
    assert_eq!((st.attributes["shuffle"].clone(), st.attributes["repeat"].clone()), (json!(true), json!("all")));
    assert!(st.attributes["entity_picture"].as_str().unwrap().starts_with("/api/media_source/proxy/"));
    k.notify(
        "/MediaRenderer/RenderingControl/Event",
        "LastChange",
        &last_change("urn:schemas-upnp-org:metadata-1-0/RCS/", &[("Bass", "-4"), ("NightMode", "1"), ("Volume", "35")]),
    )
    .await;
    wait_for(|| {
        hub.states.get("number.kitchen_bass").is_some_and(|s| s.state == "-4") && hub.states.get("switch.kitchen_night_mode").is_some_and(|s| s.state == "on")
    })
    .await;
    assert_eq!(hub.states.get(km).unwrap().attributes["volume_level"], json!(0.35));
    assert_eq!(hub.states.get(lm).unwrap().attributes["volume_level"], json!(0.2), "volume stays per speaker");

    // Transport commands from a member go to the coordinator.
    k.clear();
    l.clear();
    call(&hub, "media_player", "media_pause", json!({"entity_id": lm})).await.unwrap();
    assert!(k.actions().contains(&"Pause".to_owned()) && !l.actions().contains(&"Pause".to_owned()));
    call(&hub, "media_player", "volume_set", json!({"entity_id": lm, "volume_level": 0.5})).await.unwrap();
    assert_eq!(l.last("SetVolume").unwrap()["DesiredVolume"], "50");
    call(&hub, "media_player", "repeat_set", json!({"entity_id": km, "repeat": "one"})).await.unwrap();
    assert_eq!(k.last("SetPlayMode").unwrap()["NewPlayMode"], "SHUFFLE_REPEAT_ONE");

    // EQ entities.
    call(&hub, "number", "set_value", json!({"entity_id": "number.kitchen_treble", "value": 4})).await.unwrap();
    assert_eq!(k.last("SetTreble").unwrap()["DesiredTreble"], "4");
    call(&hub, "switch", "turn_off", json!({"entity_id": "switch.kitchen_loudness"})).await.unwrap();
    assert_eq!(k.last("SetLoudness").unwrap()["DesiredLoudness"], "0");
    call(&hub, "switch", "turn_on", json!({"entity_id": "switch.kitchen_speech_enhancement"})).await.unwrap();
    let eq = k.last("SetEQ").unwrap();
    assert_eq!((eq["EQType"].as_str(), eq["DesiredValue"].as_str()), ("DialogLevel", "1"));
    assert_eq!(hub.states.get("switch.kitchen_speech_enhancement").unwrap().state, "on");

    // Grouping.
    call(&hub, "media_player", "unjoin", json!({"entity_id": lm})).await.unwrap();
    assert!(l.actions().contains(&"BecomeCoordinatorOfStandaloneGroup".to_owned()));
    call(&hub, "media_player", "join", json!({"entity_id": km, "group_members": [lm]})).await.unwrap();
    assert_eq!(l.last("SetAVTransportURI").unwrap()["CurrentURI"], format!("x-rincon:{KITCHEN}"));
    assert!(call(&hub, "media_player", "join", json!({"entity_id": km, "group_members": ["media_player.nope"]})).await.is_err());

    // Favorites: a station plays directly, a playlist favorite replaces the queue.
    k.clear();
    call(&hub, "media_player", "select_source", json!({"entity_id": km, "source": "Jazz Radio"})).await.unwrap();
    let set = k.last("SetAVTransportURI").unwrap();
    assert_eq!(set["CurrentURI"], "x-rincon-mp3radio://jazz.example/stream.mp3");
    assert!(set["CurrentURIMetaData"].contains("audioBroadcast"));
    k.clear();
    call(&hub, "media_player", "play_media", json!({"entity_id": km, "media_content_id": "FV:2/7", "media_content_type": "favorite_item_id"})).await.unwrap();
    let acts: Vec<String> = k.actions().into_iter().filter(|a| !a.starts_with("Get")).collect();
    assert_eq!(acts, ["RemoveAllTracksFromQueue", "AddURIToQueue", "SetAVTransportURI", "Play"], "polls (Get*) may interleave");
    assert_eq!(k.last("SetAVTransportURI").unwrap()["CurrentURI"], format!("x-rincon-queue:{KITCHEN}#0"));
    assert!(call(&hub, "media_player", "select_source", json!({"entity_id": km, "source": "Nope"})).await.is_err());

    // Browse: root, then favorites (Browse FV:2).
    let root = crate::integrations::media_source::browse(&hub, Some(km), None, None).await.unwrap();
    let ids: Vec<&str> = root.children.as_ref().unwrap().iter().map(|c| c.media_content_id.as_str()).collect();
    assert_eq!(ids, ["FV:2", "SQ:", "A:", "media-source://"]);
    let favs = crate::integrations::media_source::browse(&hub, Some(km), Some("FV:2"), None).await.unwrap();
    assert_eq!(favs.children.unwrap()[0].title, "Jazz Radio");

    // Announcement: snapshot (queue track 3 @ 62 s, playing) → clip → restore.
    k.respond("GetTransportInfo", &[("CurrentTransportState", "PLAYING")]);
    k.respond("GetMediaInfo", &[("CurrentURI", &format!("x-rincon-queue:{KITCHEN}#0")), ("CurrentURIMetaData", "")]);
    k.respond("GetPositionInfo", &[("Track", "3"), ("RelTime", "0:01:02"), ("TrackDuration", "0:03:45")]);
    crate::voice::Voice::get(&hub).tts_cache.put("0123abcd", b"RIFF").unwrap();
    k.clear();
    call(
        &hub,
        "media_player",
        "play_media",
        json!({"entity_id": lm, "media_content_id": "media-source://tts/0123abcd", "media_content_type": "music", "announce": true}),
    )
    .await
    .unwrap();
    wait_for(|| k.calls().iter().any(|c| c.1 == "Play")).await;
    let clip = k.last("SetAVTransportURI").unwrap();
    assert!(clip["CurrentURI"].contains("/api/tts_proxy/"), "announcement goes to the coordinator");
    tokio::time::sleep(Duration::from_millis(500)).await;
    k.respond("GetTransportInfo", &[("CurrentTransportState", "STOPPED")]);
    wait_for(|| k.calls().iter().filter(|c| c.1 == "Play").count() == 2).await;
    let acts: Vec<String> = k.actions().into_iter().filter(|a| matches!(a.as_str(), "SetAVTransportURI" | "Seek" | "Play")).collect();
    assert_eq!(acts, ["SetAVTransportURI", "Play", "SetAVTransportURI", "Seek", "Seek", "Play"]);
    let seeks: Vec<String> = k.calls().iter().filter(|c| c.1 == "Seek").map(|c| format!("{}={}", c.2["Unit"], c.2["Target"])).collect();
    assert_eq!(seeks, ["TRACK_NR=3", "REL_TIME=0:01:02"]);
    assert_eq!(k.last("SetAVTransportURI").unwrap()["CurrentURI"], format!("x-rincon-queue:{KITCHEN}#0"));
}

#[tokio::test]
async fn snapshot_restore_of_a_stream_and_offline_setup() {
    let d = fake(KITCHEN, "Kitchen", false).await;
    d.respond("GetTransportInfo", &[("CurrentTransportState", "PAUSED_PLAYBACK")]);
    d.respond("GetMediaInfo", &[("CurrentURI", "x-rincon-mp3radio://radio"), ("CurrentURIMetaData", "<DIDL-Lite/>")]);
    let r = renderer_for(&upnp::http(), &d.base);
    let s = Speaker::snapshot(&r).await.unwrap();
    assert!(!s.was_playing && !s.is_queue());
    d.clear();
    Speaker::restore(&r, &s).await.unwrap();
    assert_eq!(d.actions().into_iter().filter(|a| !a.starts_with("Get")).collect::<Vec<_>>(), ["SetAVTransportURI"], "paused stream: no seek, no play");
    assert_eq!(d.last("SetAVTransportURI").unwrap()["CurrentURIMetaData"], "<DIDL-Lite/>");

    // Offline: no stored uid → clear error; stored uid → loads, shows off.
    let (hub, _d) = hub();
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let err = Sonos.setup(&mut SetupCtx::new(hub.clone(), entry("x", &base, ""))).await.unwrap_err().to_string();
    assert!(err.contains("cannot reach"), "{err}");
    let mut e = entry("x", &base, "");
    e.options.insert("uid".into(), json!("RINCON_OFF01400"));
    e.options.insert("room".into(), json!("Garage"));
    Sonos.setup(&mut SetupCtx::new(hub.clone(), e)).await.unwrap();
    wait_for(|| hub.states.get("media_player.garage").is_some_and(|s| s.state == "off")).await;
    assert_eq!(hub.states.get("number.garage_bass").unwrap().state, "unavailable");
    assert!(call(&hub, "media_player", "media_play", json!({"entity_id": "media_player.garage"})).await.unwrap_err().to_string().contains("not reachable"));
}

#[test]
fn discovery_matchers() {
    use crate::discovery::matchers::{match_mdns, match_ssdp, MdnsRecord, Owner, SsdpRecord};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "Sonos".into(), kind: "builtin" }, Sonos.discovery())];
    let mut rec = SsdpRecord { host: "192.168.1.31".into(), ..Default::default() };
    rec.headers.insert("st".into(), "urn:schemas-upnp-org:device:ZonePlayer:1".into());
    rec.headers.insert("usn".into(), format!("uuid:{KITCHEN}::urn:schemas-upnp-org:device:ZonePlayer:1"));
    let f = match_ssdp(&owners, &rec, Duration::from_secs(60));
    assert_eq!((f[0].unique_id.to_ascii_uppercase(), f[0].options["host"].as_str()), (KITCHEN.to_owned(), Some("192.168.1.31")));
    let m =
        MdnsRecord { service_type: "_sonos._tcp".into(), instance: "Sonos-000E58A0B1C2".into(), host: "192.168.1.31".into(), port: 1443, ..Default::default() };
    let f = match_mdns(&owners, &m);
    assert_eq!(f[0].options["host"], "192.168.1.31");
}
