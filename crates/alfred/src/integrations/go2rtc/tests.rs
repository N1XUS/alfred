use super::*;

/// `GET /api/streams` as returned by go2rtc 1.9 (one idle, one active stream).
const STREAMS: &str = r#"{
  "alfred_door": null,
  "test": {
    "producers": [
      { "id": 3, "format_name": "rtsp", "protocol": "rtsp+tcp", "url": "rtsp://admin:pw@192.168.1.5:554/stream1",
        "medias": ["video, recvonly, H264"], "receivers": [{"id": 4, "codec": {"codec_name": "h264"}}] }
    ],
    "consumers": [
      { "id": 5, "format_name": "webrtc/json", "protocol": "ws", "remote_addr": "127.0.0.1:50000 host" }
    ]
  },
  "garden": { "producers": [{ "url": "ffmpeg:virtual?video#video=h264" }] }
}"#;

#[test]
fn parses_streams_and_redacts() {
    let v: Value = serde_json::from_str(STREAMS).unwrap();
    let s = parse_streams(&v);
    assert_eq!(s.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["alfred_door", "garden", "test"]);
    let t = s.iter().find(|x| x.name == "test").unwrap();
    assert_eq!(t.producers, vec!["rtsp://***@192.168.1.5:554/stream1".to_owned()]);
    assert_eq!(t.consumers, 1);
    assert!(s[0].producers.is_empty());
    assert!(parse_streams(&json!([])).is_empty());
}

#[test]
fn urls_and_credentials() {
    let g = Go2rtc::new("http://user:pa%40ss@10.0.0.2:1984/", None, None, None).unwrap();
    assert_eq!(g.url("/api/streams"), "http://10.0.0.2:1984/api/streams");
    assert_eq!(g.ws_url("my cam"), "ws://10.0.0.2:1984/api/ws?src=my+cam");
    let t = g.ws_target("x");
    assert_eq!(t.basic, Some(("user".into(), "pa@ss".into())));
    assert!(!format!("{t:?}").contains("pa@ss"));
    let g = Go2rtc::new("https://g.example/go2rtc", Some("a".into()), Some("b".into()), Some("http://lan:1984".into())).unwrap();
    assert_eq!(g.ws_url("c"), "wss://g.example/go2rtc/api/ws?src=c");
    assert_eq!(g.public_url("/api/stream.m3u8?src=c"), "http://lan:1984/api/stream.m3u8?src=c");
    assert!(Go2rtc::new("ftp://x", None, None, None).is_err());
}
