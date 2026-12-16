//! CASTV2: protobuf `CastMessage`, 4-byte length framing, namespaces and the
//! receiver / media status model.

use anyhow::{anyhow, bail, Result};
use prost::Message;
use serde_json::{json, Value};

pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
pub const NS_MULTIZONE: &str = "urn:x-cast:com.google.cast.multizone";
pub const SENDER: &str = "sender-0";
pub const RECEIVER: &str = "receiver-0";
/// Default Media Receiver.
pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
/// Backdrop / idle screen apps.
pub const IDLE_APPS: &[&str] = &["E8C28D3C", "00000000-0000-0000-0000-000000000000"];
pub const MAX_FRAME: usize = 64 * 1024;

/// cast_channel.proto `CastMessage` (proto2: required fields are always encoded).
#[derive(Clone, PartialEq, Message)]
pub struct CastMessage {
    /// CASTV2_1_0 = 0.
    #[prost(int32, required, tag = "1")]
    pub protocol_version: i32,
    #[prost(string, required, tag = "2")]
    pub source_id: String,
    #[prost(string, required, tag = "3")]
    pub destination_id: String,
    #[prost(string, required, tag = "4")]
    pub namespace: String,
    /// STRING = 0, BINARY = 1.
    #[prost(int32, required, tag = "5")]
    pub payload_type: i32,
    #[prost(string, optional, tag = "6")]
    pub payload_utf8: Option<String>,
    #[prost(bytes = "vec", optional, tag = "7")]
    pub payload_binary: Option<Vec<u8>>,
}

impl CastMessage {
    pub fn json(src: &str, dst: &str, ns: &str, payload: &Value) -> Self {
        Self {
            protocol_version: 0,
            source_id: src.into(),
            destination_id: dst.into(),
            namespace: ns.into(),
            payload_type: 0,
            payload_utf8: Some(payload.to_string()),
            payload_binary: None,
        }
    }
    pub fn payload(&self) -> Value {
        self.payload_utf8.as_deref().and_then(|p| serde_json::from_str(p).ok()).unwrap_or(Value::Null)
    }
}

/// Length-prefixed frame.
pub fn encode(m: &CastMessage) -> Vec<u8> {
    let body = m.encode_to_vec();
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// Decode one frame body (without the length prefix).
pub fn decode(body: &[u8]) -> Result<CastMessage> {
    CastMessage::decode(body).map_err(|e| anyhow!("bad cast message: {e}"))
}

/// Read one frame from a stream.
pub async fn read_frame<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> Result<CastMessage> {
    use tokio::io::AsyncReadExt;
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        bail!("cast frame too large ({n} bytes)");
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await?;
    decode(&buf)
}

// ---------------------------------------------------------------- status model

#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    pub app_id: String,
    pub display_name: String,
    pub session_id: String,
    pub transport_id: String,
    pub status_text: String,
    pub namespaces: Vec<String>,
    pub idle_screen: bool,
    pub icon_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Receiver {
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    pub app: Option<App>,
}

pub fn parse_receiver(p: &Value) -> Receiver {
    let s = &p["status"];
    let app = s["applications"].as_array().and_then(|a| a.first()).map(|a| App {
        app_id: a["appId"].as_str().unwrap_or("").into(),
        display_name: a["displayName"].as_str().unwrap_or("").into(),
        session_id: a["sessionId"].as_str().unwrap_or("").into(),
        transport_id: a["transportId"].as_str().unwrap_or("").into(),
        status_text: a["statusText"].as_str().unwrap_or("").into(),
        namespaces: a["namespaces"].as_array().map(|n| n.iter().filter_map(|x| x["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        idle_screen: a["isIdleScreen"].as_bool().unwrap_or(false) || IDLE_APPS.contains(&a["appId"].as_str().unwrap_or("")),
        icon_url: a["iconUrl"].as_str().map(str::to_owned),
    });
    Receiver { volume: s["volume"]["level"].as_f64(), muted: s["volume"]["muted"].as_bool(), app }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Media {
    pub session_id: Option<i64>,
    /// PLAYING, PAUSED, BUFFERING, IDLE.
    pub player_state: String,
    pub current_time: Option<f64>,
    pub content_id: Option<String>,
    pub content_type: Option<String>,
    pub duration: Option<f64>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub series_title: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub image: Option<String>,
    /// metadataType: 0 generic, 1 movie, 2 tv show, 3 music, 4 photo.
    pub metadata_type: i64,
}

/// First entry of a MEDIA_STATUS. Missing `media` keeps what we knew (the
/// device only sends it when it changes).
pub fn apply_media_status(prev: &Media, p: &Value) -> Option<Media> {
    let s = p["status"].as_array()?.first()?;
    let mut m = prev.clone();
    m.session_id = s["mediaSessionId"].as_i64().or(m.session_id);
    m.player_state = s["playerState"].as_str().unwrap_or("IDLE").into();
    m.current_time = s["currentTime"].as_f64().or(m.current_time);
    if let Some(md) = s.get("media").filter(|v| v.is_object()) {
        let meta = &md["metadata"];
        m.content_id = md["contentId"].as_str().map(str::to_owned);
        m.content_type = md["contentType"].as_str().map(str::to_owned);
        m.duration = md["duration"].as_f64();
        m.title = meta["title"].as_str().map(str::to_owned);
        m.artist = meta["artist"].as_str().or_else(|| meta["albumArtist"].as_str()).or_else(|| meta["subtitle"].as_str()).map(str::to_owned);
        m.album = meta["albumName"].as_str().map(str::to_owned);
        m.series_title = meta["seriesTitle"].as_str().map(str::to_owned);
        m.season = meta["season"].as_i64();
        m.episode = meta["episode"].as_i64();
        m.image = meta["images"].as_array().and_then(|i| i.first()).and_then(|i| i["url"].as_str()).map(str::to_owned);
        m.metadata_type = meta["metadataType"].as_i64().unwrap_or(0);
    }
    if m.player_state == "IDLE" && s["idleReason"].is_string() {
        m.current_time = None;
    }
    Some(m)
}

/// `LOAD` for the Default Media Receiver.
pub fn load(request_id: u64, session_id: &str, url: &str, content_type: &str, title: Option<&str>, image: Option<&str>) -> Value {
    let mut meta = json!({ "metadataType": if content_type.starts_with("audio/") { 3 } else { 0 } });
    if let Some(t) = title {
        meta["title"] = json!(t);
    }
    if let Some(i) = image {
        meta["images"] = json!([{ "url": i }]);
    }
    json!({
        "type": "LOAD",
        "requestId": request_id,
        "sessionId": session_id,
        "media": { "contentId": url, "contentUrl": url, "streamType": "BUFFERED", "contentType": content_type, "metadata": meta },
        "autoplay": true,
        "currentTime": 0
    })
}

/// Multizone (cast group) members' names.
pub fn parse_multizone(p: &Value) -> Vec<String> {
    p["status"]["devices"].as_array().map(|d| d.iter().filter_map(|x| x["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_wire_format() {
        let m = CastMessage::json(SENDER, RECEIVER, NS_HEARTBEAT, &json!({"type": "PING"}));
        let f = encode(&m);
        assert_eq!(u32::from_be_bytes([f[0], f[1], f[2], f[3]]) as usize, f.len() - 4);
        // proto2 required fields with default values are still on the wire.
        assert_eq!(&f[4..6], &[0x08, 0x00], "protocol_version = 0 encoded");
        assert!(f.windows(2).any(|w| w == [0x28, 0x00]), "payload_type = 0 encoded");
        let d = decode(&f[4..]).unwrap();
        assert_eq!(d, m);
        assert_eq!(d.payload()["type"], "PING");
        // Fixture: a CONNECT frame captured as hex.
        let hex = include_str!("fixtures/connect_frame.hex").trim();
        let bytes = hex::decode(hex).unwrap();
        let c = decode(&bytes[4..]).unwrap();
        assert_eq!((c.source_id.as_str(), c.destination_id.as_str(), c.namespace.as_str()), (SENDER, RECEIVER, NS_CONNECTION));
        assert_eq!(c.payload()["type"], "CONNECT");
        assert!(decode(&[0xff, 0xff]).is_err());
    }

    #[test]
    fn status_parsing() {
        let r = parse_receiver(&serde_json::from_str(include_str!("fixtures/receiver_status.json")).unwrap());
        assert_eq!(r.volume, Some(0.35));
        assert_eq!(r.muted, Some(false));
        let app = r.app.unwrap();
        assert_eq!((app.app_id.as_str(), app.display_name.as_str(), app.transport_id.as_str()), ("CC1AD845", "Default Media Receiver", "web-5"));
        assert!(app.namespaces.contains(&NS_MEDIA.to_owned()));
        assert!(!app.idle_screen);
        let idle = parse_receiver(&json!({"status": {"applications": [{"appId": "E8C28D3C", "isIdleScreen": true}], "volume": {"level": 1.0}}}));
        assert!(idle.app.unwrap().idle_screen);

        let m = apply_media_status(&Media::default(), &serde_json::from_str(include_str!("fixtures/media_status.json")).unwrap()).unwrap();
        assert_eq!(m.player_state, "PLAYING");
        assert_eq!(m.session_id, Some(1));
        assert_eq!(m.title.as_deref(), Some("Big Buck Bunny"));
        assert_eq!(m.artist.as_deref(), Some("Blender Foundation"));
        assert_eq!(m.duration, Some(596.47));
        assert_eq!(m.image.as_deref(), Some("https://example.com/bbb.jpg"));
        // A later status without `media` keeps the metadata.
        let m2 =
            apply_media_status(&m, &json!({"type": "MEDIA_STATUS", "status": [{"mediaSessionId": 1, "playerState": "PAUSED", "currentTime": 42.0}]})).unwrap();
        assert_eq!((m2.player_state.as_str(), m2.title.as_deref(), m2.current_time), ("PAUSED", Some("Big Buck Bunny"), Some(42.0)));
        assert!(apply_media_status(&m, &json!({"status": []})).is_none());

        let l = load(7, "sess", "http://h/a.wav", "audio/wav", Some("Hi"), None);
        assert_eq!(l["media"]["streamType"], "BUFFERED");
        assert_eq!(l["media"]["metadata"]["metadataType"], 3);
        assert_eq!(l["sessionId"], "sess");
        assert_eq!(parse_multizone(&json!({"status": {"devices": [{"name": "Kitchen"}, {"name": "Office"}]}})), ["Kitchen", "Office"]);
    }
}
