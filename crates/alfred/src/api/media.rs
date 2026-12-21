//! Media browser + media endpoints (see `integrations/media_source.rs`).
//!
//! - `GET /api/media_source/browse?entity_id=&media_content_id=&media_content_type=`
//!   (any user): HA-shaped BrowseMedia tree.
//! - `GET /api/media_source/local_file/<token>/<name>` (token = credential,
//!   random + expiring; media players fetch it): local media files, Range.
//! - `GET /api/media_source/proxy/<token>`: thumbnails fetched by the hub
//!   (credentials for Jellyfin / Plex never reach the browser).
//! - `NOTIFY /api/upnp/notify/<token>`: UPnP GENA event callbacks (Sonos,
//!   DLNA). The token is per subscription, the SID header must match.

use super::{ApiResult, AppState, CurrentUser};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/media_source/browse", get(browse))
        .route("/api/media_source/local_file/{token}/{name}", get(local_file))
        .route("/api/media_source/proxy/{token}", get(proxy))
        .route("/api/upnp/notify/{token}", any(upnp_notify))
}

#[derive(Deserialize)]
struct BrowseQuery {
    entity_id: Option<String>,
    media_content_id: Option<String>,
    media_content_type: Option<String>,
}

async fn browse(State(s): State<AppState>, CurrentUser(u): CurrentUser, Query(q): Query<BrowseQuery>) -> ApiResult<Json<Value>> {
    // Browsing a player's library needs to see the player.
    if let Some(e) = q.entity_id.as_deref().filter(|e| !e.is_empty()) {
        if !s.principal(&u).can_view(e) {
            return Err(super::not_found("media player"));
        }
    }
    let node =
        crate::integrations::media_source::browse(&s.hub, q.entity_id.as_deref(), q.media_content_id.as_deref(), q.media_content_type.as_deref()).await?;
    Ok(Json(node.to_value()))
}

/// Media types served as-is; anything else (HTML, SVG, scripts…) is a download, so a
/// file or upstream answer can never run as a page on the hub's origin.
fn passive_media(ct: &str) -> bool {
    let base = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    (base.starts_with("image/") && base != "image/svg+xml") || base.starts_with("audio/") || base.starts_with("video/")
}

/// Headers for media served from the hub's origin: no sniffing, no scripts.
fn media_safety(resp: &mut Response, ct: &str) {
    let h = resp.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    h.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static("sandbox; default-src 'none'"));
    if !passive_media(ct) {
        h.insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/octet-stream"));
        h.insert(header::CONTENT_DISPOSITION, header::HeaderValue::from_static("attachment"));
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "not found").into_response()
}

/// Parse a single `bytes=a-b` range against `len`.
pub fn parse_range(h: Option<&str>, len: u64) -> Option<(u64, u64)> {
    let r = h?.strip_prefix("bytes=")?;
    let (a, b) = r.split_once('-')?;
    let last = len.checked_sub(1)?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => (len.saturating_sub(n.parse().ok()?), last),
        (a, "") => (a.parse().ok()?, last),
        (a, b) => (a.parse().ok()?, b.parse::<u64>().ok()?.min(last)),
    };
    (start <= end && end < len).then_some((start, end))
}

async fn local_file(Path((token, _name)): Path<(String, String)>, headers: HeaderMap) -> Response {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let Some(path) = crate::integrations::media_source::token_file(&token) else { return not_found() };
    let Ok(mut f) = tokio::fs::File::open(&path).await else { return not_found() };
    let Ok(meta) = f.metadata().await else { return not_found() };
    let len = meta.len();
    let mime = mime_guess::from_path(&path).first_or_octet_stream().essence_str().to_owned();
    let common = [(header::CONTENT_TYPE, mime), (header::ACCEPT_RANGES, "bytes".to_owned()), (header::CACHE_CONTROL, "private, max-age=300".to_owned())];
    let range = parse_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()), len);
    let (start, end, status) = match range {
        Some((a, b)) => (a, b, StatusCode::PARTIAL_CONTENT),
        None => (0, len.saturating_sub(1), StatusCode::OK),
    };
    if len > 0 && f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return not_found();
    }
    let take = if len == 0 { 0 } else { end - start + 1 };
    let stream = tokio_util_stream(f.take(take));
    let body = axum::body::Body::from_stream(stream);
    let ct = common[0].1.clone();
    let mut resp = (status, common, body).into_response();
    media_safety(&mut resp, &ct);
    resp.headers_mut().insert(header::CONTENT_LENGTH, take.into());
    if status == StatusCode::PARTIAL_CONTENT {
        if let Ok(v) = format!("bytes {start}-{end}/{len}").parse() {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    resp
}

/// Stream a reader in 64 KiB chunks (no tokio-util dependency).
fn tokio_util_stream<R: tokio::io::AsyncRead + Unpin + Send + 'static>(mut r: R) -> impl futures::Stream<Item = std::io::Result<Bytes>> + Send {
    async_stream::try_stream! {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = r.read(&mut buf).await?;
            if n == 0 { break; }
            yield Bytes::copy_from_slice(&buf[..n]);
        }
    }
}

async fn proxy(Path(token): Path<String>) -> Response {
    let Some((url, hdrs)) = crate::integrations::media_source::token_proxy(&token) else { return not_found() };
    static HTTP: once_cell::sync::Lazy<reqwest::Client> = once_cell::sync::Lazy::new(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .unwrap_or_default()
    });
    let mut req = HTTP.get(&url);
    for (k, v) in hdrs {
        req = req.header(k, v);
    }
    let Ok(res) = req.send().await else { return (StatusCode::BAD_GATEWAY, "upstream unreachable").into_response() };
    if !res.status().is_success() {
        return (StatusCode::BAD_GATEWAY, "upstream error").into_response();
    }
    let ct = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_owned();
    if !(passive_media(&ct) || ct == "application/octet-stream") {
        return (StatusCode::BAD_GATEWAY, "not media").into_response();
    }
    if res.content_length().is_some_and(|l| l > 16 << 20) {
        return (StatusCode::BAD_GATEWAY, "too large").into_response();
    }
    match res.bytes().await {
        Ok(b) if b.len() <= 16 << 20 => {
            let mut resp =
                (StatusCode::OK, [(header::CONTENT_TYPE, ct.clone()), (header::CACHE_CONTROL, "private, max-age=3600".to_owned())], b).into_response();
            media_safety(&mut resp, &ct);
            resp
        }
        _ => (StatusCode::BAD_GATEWAY, "upstream error").into_response(),
    }
}

/// Largest UPnP event body read (bytes); larger → 413.
pub const UPNP_NOTIFY_MAX_BYTES: usize = 256 * 1024;

/// The callback token is checked before the body (at most [`UPNP_NOTIFY_MAX_BYTES`]) is read.
async fn upnp_notify(method: Method, Path(token): Path<String>, headers: HeaderMap, body: axum::body::Body) -> Response {
    if method.as_str() != "NOTIFY" {
        return (StatusCode::METHOD_NOT_ALLOWED, "").into_response();
    }
    if !crate::integrations::upnp::gena::known(&token) {
        return (StatusCode::PRECONDITION_FAILED, "").into_response();
    }
    let Ok(body) = axum::body::to_bytes(body, UPNP_NOTIFY_MAX_BYTES).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "").into_response();
    };
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let seq = h("seq").parse::<u64>().ok();
    let status = crate::integrations::upnp::gena::dispatch(&token, &h("sid"), seq, &String::from_utf8_lossy(&body));
    (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), "").into_response()
}

#[cfg(test)]
mod tests {
    use super::{parse_range, passive_media};

    #[test]
    fn only_passive_media_is_served_inline() {
        for ok in ["image/png", "image/jpeg", "audio/mpeg", "video/mp4; codecs=x"] {
            assert!(passive_media(ok), "{ok}");
        }
        for bad in ["text/html", "image/svg+xml", "IMAGE/SVG+XML", "application/javascript", "application/xhtml+xml", "application/octet-stream", ""] {
            assert!(!passive_media(bad), "{bad}");
        }
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(Some("bytes=0-9"), 100), Some((0, 9)));
        assert_eq!(parse_range(Some("bytes=90-"), 100), Some((90, 99)));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Some((90, 99)));
        assert_eq!(parse_range(Some("bytes=50-500"), 100), Some((50, 99)));
        assert_eq!(parse_range(Some("bytes=200-"), 100), None);
        assert_eq!(parse_range(Some("bytes=0-1"), 0), None);
        assert_eq!(parse_range(None, 100), None);
    }
}
