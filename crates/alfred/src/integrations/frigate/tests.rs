use super::parse::*;
use serde_json::json;

fn config() -> serde_json::Value {
    json!({
        "mqtt": { "enabled": true, "topic_prefix": "nvr" },
        "objects": { "track": ["person", "dog"] },
        "go2rtc": { "streams": { "front_door": ["rtsp://***@10.0.0.5/main"], "garage_hd": ["rtsp://10.0.0.6"] } },
        "cameras": {
            "front_door": {
                "name": "front_door",
                "enabled": true,
                "detect": { "enabled": true },
                "record": { "enabled": true },
                "snapshots": { "enabled": false },
                "motion": { "threshold": 30 },
                "objects": { "track": ["person", "car"] },
                "live": { "stream_name": "front_door" }
            },
            "garage": {
                "detect": { "enabled": false },
                "objects": { "track": [] },
                "live": { "streams": { "HD": "garage_hd" } }
            },
            "back": { "live": {} },
            "disabled_cam": { "enabled": false },
            "bad/name": {}
        }
    })
}

#[test]
fn parses_config_cameras_and_objects() {
    let c = parse_config(&config());
    assert_eq!(c.topic_prefix.as_deref(), Some("nvr"));
    let names: Vec<&str> = c.cameras.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["back", "front_door", "garage"]);

    let front = &c.cameras[1];
    assert_eq!(front.labels, ["person", "car"]);
    assert_eq!(front.live_stream, "front_door");
    assert!(front.restreamed);
    // detect, recordings, snapshots, motion (motion.enabled defaults to true)
    assert_eq!(front.features, [true, true, false, true]);

    let garage = &c.cameras[2];
    assert_eq!(garage.labels, ["person", "dog"], "falls back to global objects.track");
    assert_eq!(garage.live_stream, "garage_hd", "0.15 live.streams map");
    assert!(garage.restreamed);
    assert_eq!(garage.features, [false, false, false, true]);

    let back = &c.cameras[0];
    assert_eq!(back.live_stream, "back");
    assert!(!back.restreamed, "not in go2rtc.streams");
}

#[test]
fn config_without_go2rtc_assumes_restream() {
    let c = parse_config(&json!({ "cameras": { "cam1": {} } }));
    assert_eq!(c.cameras.len(), 1);
    assert!(c.cameras[0].restreamed);
    assert_eq!(c.cameras[0].labels, ["person"]);
    assert_eq!(c.topic_prefix, None);
}

#[test]
fn maps_event_012_shape() {
    let ev = json!({
        "id": "1700000000.123456-abc123",
        "camera": "front_door",
        "label": "person",
        "sub_label": null,
        "score": 0.71,
        "top_score": 0.84,
        "start_time": 1700000000.12,
        "end_time": null,
        "zones": ["porch"],
        "has_snapshot": true,
        "has_clip": false,
        "thumbnail": "base64..."
    });
    let m = map_event(&ev, Some("camera.front_door")).unwrap();
    assert_eq!(
        m,
        json!({
            "id": "1700000000.123456-abc123",
            "camera": "front_door",
            "label": "person",
            "sub_label": null,
            "score": 0.71,
            "top_score": 0.84,
            "start_time": 1700000000.12,
            "end_time": null,
            "zones": ["porch"],
            "has_snapshot": true,
            "has_clip": false,
            "thumbnail_path": "/api/frigate/events/1700000000.123456-abc123/thumbnail.jpg",
            "snapshot_path": "/api/frigate/events/1700000000.123456-abc123/snapshot.jpg",
            "clip_path": "/api/frigate/events/1700000000.123456-abc123/clip.mp4",
            "entity_id": "camera.front_door"
        })
    );
}

#[test]
fn maps_event_014_shape() {
    let ev = json!({
        "id": "1712345678.5-xyz",
        "camera": "garage",
        "label": "car",
        "sub_label": ["ABC123", 0.92],
        "start_time": 1712345678.5,
        "end_time": 1712345690.0,
        "zones": [],
        "has_snapshot": false,
        "has_clip": true,
        "data": { "score": 0.66, "top_score": 0.9, "type": "object", "box": [0.1, 0.2, 0.3, 0.4] }
    });
    let m = map_event(&ev, None).unwrap();
    assert_eq!(m["sub_label"], "ABC123");
    assert_eq!(m["score"], 0.66);
    assert_eq!(m["top_score"], 0.9);
    assert_eq!(m["end_time"], 1712345690.0);
    assert_eq!(m["zones"], json!([]));
    assert_eq!(m["has_clip"], true);
    assert_eq!(m["entity_id"], serde_json::Value::Null);
}

#[test]
fn rejects_unsafe_event_ids() {
    let ev = json!({ "id": "../../api/config", "camera": "c", "label": "person" });
    assert!(map_event(&ev, None).is_none());
    assert!(map_event(&json!({ "id": "1.2-a", "label": "person" }), None).is_none());
    assert!(valid_event_id("1700000000.123456-abc_123"));
    assert!(!valid_event_id("a/b"));
    assert!(!valid_event_id("a?b"));
    assert!(!valid_event_id(""));
}

fn cams(c: &str) -> bool {
    matches!(c, "front_door" | "garage")
}

#[test]
fn parses_mqtt_events() {
    for kind in ["new", "update", "end"] {
        let payload = json!({
            "type": kind,
            "before": { "id": "1.0-a", "camera": "garage", "label": "car" },
            "after": { "id": "1.0-a", "camera": "garage", "label": "car", "score": 0.8, "top_score": 0.85, "start_time": 1.0,
                       "end_time": if kind == "end" { json!(9.0) } else { json!(null) },
                       "entered_zones": ["driveway"], "current_zones": [], "has_snapshot": true, "has_clip": kind == "end" }
        })
        .to_string();
        let Some(Msg::Event { kind: k, event }) = parse_mqtt("frigate", "frigate/events", &payload, &cams) else { panic!("{kind}") };
        assert_eq!(k, kind);
        let m = map_event(&event, Some("camera.garage")).unwrap();
        assert_eq!(m["zones"], json!(["driveway"]));
        assert_eq!(m["top_score"], 0.85);
        assert_eq!(m["end_time"].is_null(), kind != "end");
    }
    assert_eq!(parse_mqtt("frigate", "frigate/events", "not json", &cams), None);
}

#[test]
fn parses_mqtt_counts_and_switches() {
    let p = |t: &str, pl: &str| parse_mqtt("frigate", t, pl, &cams);
    assert_eq!(p("frigate/front_door/person", "2"), Some(Msg::Count { camera: "front_door".into(), label: "person".into(), count: 2 }));
    assert_eq!(p("frigate/front_door/all", "0"), Some(Msg::Count { camera: "front_door".into(), label: "all".into(), count: 0 }));
    // zones are not cameras
    assert_eq!(p("frigate/porch/person", "1"), None);
    assert_eq!(p("frigate/garage/motion", "ON"), Some(Msg::Motion { camera: "garage".into(), on: true }));
    assert_eq!(p("frigate/garage/motion", "OFF"), Some(Msg::Motion { camera: "garage".into(), on: false }));
    assert_eq!(p("frigate/garage/detect/state", "OFF"), Some(Msg::Switch { camera: "garage".into(), feature: "detect".into(), on: false }));
    assert_eq!(p("frigate/garage/recordings/state", "ON"), Some(Msg::Switch { camera: "garage".into(), feature: "recordings".into(), on: true }));
    assert_eq!(p("frigate/garage/motion/state", "ON"), Some(Msg::Switch { camera: "garage".into(), feature: "motion".into(), on: true }));
    assert_eq!(p("frigate/garage/improve_contrast/state", "ON"), None);
    assert_eq!(p("frigate/garage/review_status", "DETECTION"), None);
    assert_eq!(p("frigate/available", "online"), Some(Msg::Available(true)));
    assert_eq!(p("frigate/available", "offline"), Some(Msg::Available(false)));
    assert_eq!(p("frigate/available", "?"), None);
    assert_eq!(p("other/available", "online"), None);
    assert_eq!(parse_mqtt("home/nvr", "home/nvr/garage/car", "1", &cams), Some(Msg::Count { camera: "garage".into(), label: "car".into(), count: 1 }));
}

#[test]
fn misc_helpers() {
    assert_eq!(title("front_door"), "Front Door");
    assert_eq!(title("license_plate"), "License Plate");
    assert!(valid_prefix("frigate") && valid_prefix("home/frigate"));
    assert!(!valid_prefix("frigate/#") && !valid_prefix("") && !valid_prefix("/x"));
    assert_eq!(on_off("on"), Some(true));
    assert_eq!(on_off("nope"), None);
}

#[test]
fn base_url_strips_credentials() {
    let (u, c) = super::base_url("http://admin:s3cret@frigate.local:5000/?x=1").unwrap();
    assert_eq!(u.as_str(), "http://frigate.local:5000/");
    assert_eq!(super::trim_base(&u), "http://frigate.local:5000");
    assert_eq!(c, Some(("admin".into(), "s3cret".into())));
    let (u, _) = super::base_url("https://nvr.example/frigate/").unwrap();
    assert_eq!(super::trim_base(&u), "https://nvr.example/frigate");
}
