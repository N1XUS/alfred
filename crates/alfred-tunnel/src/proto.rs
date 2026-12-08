//! Wire format of the relay tunnel protocol (v1), see `docs/remote.md`.
//!
//! Every frame is a WebSocket text message containing one JSON object tagged by `"t"`.
//! Bodies are standard padded base64.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// Header list as transmitted: `[["name","value"], ...]` (order and duplicates preserved).
pub type Headers = Vec<(String, String)>;

/// Request header carrying the hub id on `GET /_tunnel`.
pub const HUB_ID_HEADER: &str = "x-alfred-hub-id";
/// Request header carrying the hub secret on `GET /_tunnel`.
pub const HUB_SECRET_HEADER: &str = "x-alfred-hub-secret";
/// Optional request header on `GET /_tunnel`: shared registration token, required by
/// relays started with `--registration-token` to claim a new hub id.
pub const REGISTRATION_TOKEN_HEADER: &str = "x-alfred-registration-token";
/// Response header on the `/_tunnel` upgrade: the hub's public URL as served by the
/// relay (subdomain form `https://<hub_id>.<domain>/` when the relay has a domain).
pub const PUBLIC_URL_HEADER: &str = "x-alfred-public-url";

/// Maximum tunneled request body the protocol supports (16 MiB). Relays default to a
/// lower limit (`alfred-relay --max-body`).
pub const MAX_BODY: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Frame {
    // ---- relay -> hub ----
    Req {
        id: u64,
        method: String,
        path: String,
        #[serde(default)]
        headers: Headers,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    WsOpen {
        id: u64,
        path: String,
        #[serde(default)]
        headers: Headers,
    },
    /// Abort an in-flight request / response stream (client went away).
    Cancel { id: u64 },
    Ping,

    // ---- hub -> relay ----
    Res {
        id: u64,
        status: u16,
        #[serde(default)]
        headers: Headers,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    ResStart {
        id: u64,
        status: u16,
        #[serde(default)]
        headers: Headers,
    },
    ResChunk { id: u64, body: String },
    ResEnd { id: u64 },
    Pong,

    // ---- both directions ----
    WsMsg {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bin: Option<String>,
    },
    WsClose { id: u64 },
}

impl Frame {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("frame serialization cannot fail")
    }

    pub fn from_json(s: &str) -> serde_json::Result<Frame> {
        serde_json::from_str(s)
    }
}

pub fn b64_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
    base64::engine::general_purpose::STANDARD.decode(s)
}

/// Header the hub-side tunnel sets on every request it forwards to the local hub
/// (any copy sent by the remote client is dropped), so the hub can tell relay traffic
/// from a local reverse proxy: both arrive from loopback with `X-Forwarded-For`.
pub const VIA_HEADER: &str = "x-alfred-via";
pub const VIA_RELAY: &str = "relay";

/// Hop-by-hop headers that must never cross the tunnel (either direction).
pub fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "upgrade"
            | "keep-alive"
            | "transfer-encoding"
            | "host"
            | "proxy-connection"
            | "te"
            | "trailer"
    )
}

/// Headers owned by the WebSocket handshake on each hop; regenerated locally.
pub fn is_ws_handshake(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "sec-websocket-key" | "sec-websocket-version" | "sec-websocket-extensions" | "sec-websocket-accept"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_examples_roundtrip() {
        let req = r#"{"t":"req","id":17,"method":"GET","path":"/api/states?x=1","headers":[["accept","application/json"]],"body":"aGk="}"#;
        let f = Frame::from_json(req).unwrap();
        assert_eq!(
            f,
            Frame::Req {
                id: 17,
                method: "GET".into(),
                path: "/api/states?x=1".into(),
                headers: vec![("accept".into(), "application/json".into())],
                body: Some("aGk=".into())
            }
        );
        assert_eq!(Frame::from_json(&f.to_json()).unwrap(), f);
        assert_eq!(Frame::Ping.to_json(), r#"{"t":"ping"}"#);
        assert_eq!(Frame::ResEnd { id: 3 }.to_json(), r#"{"t":"res_end","id":3}"#);
        assert_eq!(
            Frame::WsMsg { id: 18, text: Some("x".into()), bin: None }.to_json(),
            r#"{"t":"ws_msg","id":18,"text":"x"}"#
        );
    }
}
