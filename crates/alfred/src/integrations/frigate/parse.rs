//! Pure parsing for Frigate: `/api/config`, events (API and MQTT shapes) and
//! MQTT payloads. No I/O here (unit tested in `tests.rs`).

use serde_json::{json, Value};

/// Switchable per-camera features: (MQTT topic segment, config section, display name).
pub const FEATURES: &[(&str, &str, &str)] =
    &[("detect", "detect", "Detect"), ("recordings", "record", "Recordings"), ("snapshots", "snapshots", "Snapshots"), ("motion", "motion", "Motion")];

/// One camera from `/api/config`.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraConfig {
    pub name: String,
    /// Tracked object labels (`objects.track`, camera-level, else global).
    pub labels: Vec<String>,
    /// go2rtc stream used for live view / RTSP restream.
    pub live_stream: String,
    /// Whether the stream is (or may be) restreamed by Frigate's go2rtc.
    pub restreamed: bool,
    /// Initial state per feature in [`FEATURES`] order (detect, recordings, snapshots, motion).
    pub features: [bool; 4],
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FrigateConfig {
    pub cameras: Vec<CameraConfig>,
    /// `mqtt.topic_prefix` as configured in Frigate.
    pub topic_prefix: Option<String>,
}

/// Names used in URLs and MQTT topics: `[A-Za-z0-9._-]`, 1..=128 chars.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Same rule for event ids (`1700000000.123456-abc123`).
pub fn valid_event_id(s: &str) -> bool {
    valid_name(s)
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn enabled(v: &Value, default: bool) -> bool {
    v.get("enabled").and_then(Value::as_bool).unwrap_or(default)
}

/// Parse `GET /api/config`. Disabled cameras and unusable names are skipped.
pub fn parse_config(v: &Value) -> FrigateConfig {
    let global_labels = str_list(&v["objects"]["track"]);
    let go2rtc_streams = match v.get("go2rtc") {
        None | Some(Value::Null) => None,
        Some(g) => Some(g["streams"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()),
    };
    let mut cameras: Vec<CameraConfig> = v["cameras"]
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(name, c)| valid_name(name) && enabled(c, true))
                .map(|(name, c)| {
                    let mut labels = str_list(&c["objects"]["track"]);
                    if labels.is_empty() {
                        labels = global_labels.clone();
                    }
                    if labels.is_empty() {
                        labels.push("person".into());
                    }
                    labels.retain(|l| valid_name(l));
                    labels.dedup();
                    let live_stream = c["live"]["stream_name"]
                        .as_str()
                        .or_else(|| c["live"]["streams"].as_object().and_then(|s| s.values().find_map(Value::as_str)))
                        .filter(|s| valid_name(s))
                        .unwrap_or(name)
                        .to_owned();
                    let restreamed = go2rtc_streams.as_ref().is_none_or(|s| s.contains(&live_stream));
                    let mut features = [true; 4];
                    for (i, (_, section, _)) in FEATURES.iter().enumerate() {
                        features[i] = enabled(&c[*section], matches!(*section, "detect" | "motion"));
                    }
                    CameraConfig { name: name.clone(), labels, live_stream, restreamed, features }
                })
                .collect()
        })
        .unwrap_or_default();
    cameras.sort_by(|a, b| a.name.cmp(&b.name));
    let topic_prefix = v["mqtt"]["topic_prefix"].as_str().filter(|p| valid_prefix(p)).map(str::to_owned);
    FrigateConfig { cameras, topic_prefix }
}

/// A usable MQTT topic prefix (no wildcards, not empty).
pub fn valid_prefix(p: &str) -> bool {
    !p.is_empty() && !p.contains(['+', '#', '\0']) && !p.starts_with('/') && !p.ends_with('/')
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

/// Map a Frigate event (API `/api/events` item, any version, or MQTT
/// `after`/`before`) to the UI's `FrigateEvent` shape. None when id /
/// camera / label are missing or the id has unsafe characters.
pub fn map_event(v: &Value, entity_id: Option<&str>) -> Option<Value> {
    let id = v["id"].as_str().filter(|s| valid_event_id(s))?;
    let camera = v["camera"].as_str()?;
    let label = v["label"].as_str()?;
    let sub_label = match &v["sub_label"] {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Array(a) => a.first().and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
        _ => None,
    };
    // 0.13+: score / top_score live in `data` (API); MQTT and 0.12 put them at top level.
    let data = &v["data"];
    let score = num(&v["score"]).or_else(|| num(&data["score"])).unwrap_or(0.0);
    let top_score = num(&v["top_score"]).or_else(|| num(&data["top_score"])).unwrap_or(score);
    let zones = [&v["zones"], &v["entered_zones"], &v["current_zones"]].into_iter().map(str_list).find(|z| !z.is_empty()).unwrap_or_default();
    let p = |f: &str| format!("/api/frigate/events/{id}/{f}");
    Some(json!({
        "id": id,
        "camera": camera,
        "label": label,
        "sub_label": sub_label,
        "score": score,
        "top_score": top_score,
        "start_time": num(&v["start_time"]).unwrap_or(0.0),
        "end_time": num(&v["end_time"]),
        "zones": zones,
        "has_snapshot": v["has_snapshot"].as_bool().unwrap_or(false),
        "has_clip": v["has_clip"].as_bool().unwrap_or(false),
        "thumbnail_path": p("thumbnail.jpg"),
        "snapshot_path": p("snapshot.jpg"),
        "clip_path": p("clip.mp4"),
        "entity_id": entity_id,
    }))
}

/// A decoded Frigate MQTT message.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// `<prefix>/available`: online / offline.
    Available(bool),
    /// `<prefix>/events`: type (new / update / end) and the `after` object (or `before`).
    Event { kind: String, event: Value },
    /// `<prefix>/<camera>/<label>`: object count.
    Count { camera: String, label: String, count: u64 },
    /// `<prefix>/<camera>/motion`: motion detected.
    Motion { camera: String, on: bool },
    /// `<prefix>/<camera>/<feature>/state`: switch state.
    Switch { camera: String, feature: String, on: bool },
}

pub fn on_off(p: &str) -> Option<bool> {
    match p.trim().to_ascii_uppercase().as_str() {
        "ON" | "TRUE" | "1" => Some(true),
        "OFF" | "FALSE" | "0" => Some(false),
        _ => None,
    }
}

/// Decode a message on `topic`; `is_camera` tells camera names apart from zones.
pub fn parse_mqtt(prefix: &str, topic: &str, payload: &str, is_camera: &dyn Fn(&str) -> bool) -> Option<Msg> {
    let rest = topic.strip_prefix(prefix)?.strip_prefix('/')?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["available"] => match payload.trim() {
            "online" => Some(Msg::Available(true)),
            "offline" => Some(Msg::Available(false)),
            _ => None,
        },
        ["events"] => {
            let v: Value = serde_json::from_str(payload).ok()?;
            let kind = v["type"].as_str().unwrap_or("update").to_owned();
            let event = if v["after"].is_object() { v["after"].clone() } else { v["before"].clone() };
            event.is_object().then_some(Msg::Event { kind, event })
        }
        [cam, "motion"] if is_camera(cam) => Some(Msg::Motion { camera: (*cam).into(), on: on_off(payload)? }),
        [cam, label] if is_camera(cam) => Some(Msg::Count { camera: (*cam).into(), label: (*label).into(), count: payload.trim().parse().ok()? }),
        [cam, feature, "state"] if is_camera(cam) && FEATURES.iter().any(|(f, ..)| f == feature) => {
            Some(Msg::Switch { camera: (*cam).into(), feature: (*feature).into(), on: on_off(payload)? })
        }
        _ => None,
    }
}

/// `front_door` → `Front Door`.
pub fn title(s: &str) -> String {
    s.split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}
