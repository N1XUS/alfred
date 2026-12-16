//! Camera endpoints (see `integrations/camera`).
//!
//! - `GET /api/camera_proxy/{entity_id}`: current still image.
//! - `GET /api/camera_proxy_stream/{entity_id}?fps=`: MJPEG
//!   (`multipart/x-mixed-replace`), never transcoded.
//! - `GET /api/webrtc/{entity_id}` (WebSocket): byte-for-byte proxy to the
//!   camera's go2rtc `/api/ws?src=…` (WebRTC signalling and MSE segments).
//! - `GET /api/frigate/events/{id}/{thumbnail.jpg|snapshot.jpg|clip.mp4}`.
//! - `GET /api/image_proxy/{entity_id}`: current picture of an `image` entity.
//! - `POST /api/camera/sign_path {path, expires?}` → `{path: "…?authSig=…"}`.
//!
//! The media endpoints accept a Bearer header, the entity's rotating
//! `?token=` (camera endpoints only) or a signed `?authSig=` bound to the
//! exact path and the user. Response content types are forced to image /
//! multipart / video: a camera can never make the hub serve HTML.

use super::{not_found, ApiError, ApiResult, AppState, CurrentUser, ReqCtx};
use crate::auth::audit::{kind, Outcome};
use crate::integrations::camera::{self, sign, Camera, Upstream};
use axum::body::Body;
use axum::extract::ws::{Message as AxMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as TMsg};

/// Path prefixes `camera/sign_path` will sign.
const SIGNABLE: &[&str] = &["/api/image_proxy/", "/api/camera_proxy/", "/api/camera_proxy_stream/", "/api/webrtc/", "/api/frigate/events/"];
const UPSTREAM_CONNECT: Duration = Duration::from_secs(10);
/// Largest single WebSocket message relayed (go2rtc MSE segments are far smaller).
const MAX_WS_MESSAGE: usize = 8 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/camera_proxy/{entity_id}", get(proxy))
        .route("/api/camera_proxy_stream/{entity_id}", get(proxy_stream))
        .route("/api/image_proxy/{entity_id}", get(image_proxy))
        .route("/api/webrtc/{entity_id}", get(webrtc))
        .route("/api/camera/sign_path", post(sign_path))
        .route("/api/frigate/events/{id}/{file}", get(frigate_media))
}

// ---------------------------------------------------------------- auth

fn query_param(uri: &Uri, key: &str) -> Option<String> {
    uri.query().and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned()))
}

fn unauthorized() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "unauthorized".into())
}

/// Bearer header, signed path, or (when `cam` is given) the camera's access token.
/// Returns the user (`None`: the camera's own rotating token, which only someone who
/// can see the camera's state holds).
fn authorize(s: &AppState, headers: &HeaderMap, uri: &Uri, cam: Option<&Camera>) -> ApiResult<Option<crate::auth::User>> {
    // Home-only accounts and links are refused from away, as on every other endpoint.
    let relay = crate::api::via_relay(headers);
    if let Some(h) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let t = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")).ok_or_else(unauthorized)?;
        return s.auth.validate_request(t.trim(), relay).map(|(u, _)| Some(u)).map_err(|_| unauthorized());
    }
    if let Some(sig) = query_param(uri, "authSig") {
        let user = sign::verify(uri.path(), &sig).ok_or_else(unauthorized)?;
        // Signatures die with the user.
        return s.auth.user(&user).filter(|u| !u.expired() && !(relay && u.local_only)).map(Some).ok_or_else(unauthorized);
    }
    if let (Some(t), Some(c)) = (query_param(uri, "token"), cam) {
        if c.token_valid(&t) {
            return Ok(None);
        }
    }
    Err(unauthorized())
}

/// Auth is checked before the 404 so entity ids cannot be probed anonymously. A
/// signed-in user also needs to see the camera (cameras are private: members need
/// a grant). Views are logged (`what`: snapshot / stream / live), at most once per
/// user and camera every 10 minutes; refusals once a minute.
fn authorized_camera(s: &AppState, headers: &HeaderMap, uri: &Uri, req: &ReqCtx, entity_id: &str, what: &str) -> ApiResult<Arc<Camera>> {
    let cam = camera::get(&s.hub, entity_id);
    let user = authorize(s, headers, uri, cam.as_deref())?;
    let cam = cam.ok_or_else(|| not_found("camera"))?;
    let entry = |o: Outcome| req.entry(kind::CAMERA, o).surface("camera").target(entity_id).action(what);
    match &user {
        Some(u) if !s.principal(u).can_view(entity_id) => {
            s.auth.audit.record_limited(&format!("{}|cam|{entity_id}", u.id), entry(Outcome::Denied).user(u).reason("no access to this camera"));
            return Err(not_found("camera"));
        }
        Some(u) => s.auth.audit.record_limited_for(&format!("{}|cam|{entity_id}|{what}", u.id), 600, entry(Outcome::Ok).user(u)),
        None => s.auth.audit.record_limited_for(&format!("-|cam|{entity_id}|{what}"), 600, entry(Outcome::Ok).reason("camera access token")),
    }
    Ok(cam)
}

// ---------------------------------------------------------------- responses

fn unavailable(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::SERVICE_UNAVAILABLE, format!("{e:#}"))
}

fn media_headers(content_type: &str) -> [(header::HeaderName, HeaderValue); 3] {
    [
        (header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap_or(HeaderValue::from_static("application/octet-stream"))),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
    ]
}

/// Only image types are passed through; anything else is labelled JPEG.
fn image_type(ct: &str) -> &str {
    let base = ct.split(';').next().unwrap_or("").trim();
    if base.starts_with("image/") && base != "image/svg+xml" {
        ct
    } else {
        "image/jpeg"
    }
}

fn stream_response(up: Upstream, forced_type: Option<&str>) -> Response {
    let ct = forced_type.map(str::to_owned).unwrap_or(up.content_type);
    (media_headers(&ct), Body::from_stream(up.body)).into_response()
}

// ---------------------------------------------------------------- handlers

async fn proxy(State(s): State<AppState>, req: ReqCtx, Path(entity_id): Path<String>, headers: HeaderMap, uri: Uri) -> ApiResult<Response> {
    let cam = authorized_camera(&s, &headers, &uri, &req, &entity_id, "snapshot")?;
    let img = cam.image().await.map_err(unavailable)?;
    Ok((media_headers(image_type(&img.content_type)), img.bytes).into_response())
}

async fn image_proxy(State(s): State<AppState>, Path(entity_id): Path<String>, headers: HeaderMap, uri: Uri) -> ApiResult<Response> {
    use crate::integrations::image;
    let by_token = query_param(&uri, "token").is_some_and(|t| image::token_valid(&entity_id, &t));
    if !by_token {
        // A signed-in user must be able to see the image entity (doorbell snapshots…).
        if let Some(u) = authorize(&s, &headers, &uri, None)? {
            if !s.principal(&u).can_view(&entity_id) {
                return Err(not_found("image"));
            }
        }
    }
    if !image::exists(&entity_id) {
        return Err(not_found("image"));
    }
    let (ct, bytes) = image::fetch(&entity_id).await.map_err(unavailable)?;
    Ok((media_headers(image_type(&ct)), bytes).into_response())
}

async fn proxy_stream(State(s): State<AppState>, req: ReqCtx, Path(entity_id): Path<String>, headers: HeaderMap, uri: Uri) -> ApiResult<Response> {
    let cam = authorized_camera(&s, &headers, &uri, &req, &entity_id, "stream")?;
    let fps = query_param(&uri, "fps").and_then(|f| f.parse::<f64>().ok());
    let up = cam.mjpeg(fps).await.map_err(unavailable)?;
    let ct = if up.content_type.to_ascii_lowercase().starts_with("multipart/x-mixed-replace") {
        up.content_type.clone()
    } else {
        format!("multipart/x-mixed-replace; boundary={}", camera::mjpeg::OUT_BOUNDARY)
    };
    // The viewer guard lives as long as the body (state `streaming`).
    let guard = cam.viewer();
    let body = up
        .body
        .map(move |chunk| {
            let _ = &guard;
            chunk
        })
        // Endless: end it when the hub stops so graceful shutdown is not held open.
        .take_until(s.hub.shutdown_wait());
    Ok((media_headers(&ct), Body::from_stream(body)).into_response())
}

async fn webrtc(
    State(s): State<AppState>,
    req: ReqCtx,
    Path(entity_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let cam = authorized_camera(&s, &headers, &uri, &req, &entity_id, "live view")?;
    if !cam.is_on() {
        return Err(unavailable(anyhow::anyhow!("camera is off")));
    }
    let target = cam.live_target().await.map_err(unavailable)?;
    let mut req = target.url.as_str().into_client_request().map_err(|e| unavailable(anyhow::anyhow!("bad live stream URL: {e}")))?;
    if let Some((u, p)) = &target.basic {
        use base64::Engine;
        let v = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}")));
        req.headers_mut().insert(header::AUTHORIZATION, HeaderValue::from_str(&v).map_err(|_| unavailable(anyhow::anyhow!("bad go2rtc credentials")))?);
    }
    let cfg = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MAX_WS_MESSAGE)).max_frame_size(Some(MAX_WS_MESSAGE));
    let (upstream, _) = tokio::time::timeout(UPSTREAM_CONNECT, tokio_tungstenite::connect_async_with_config(req, Some(cfg), false))
        .await
        .map_err(|_| unavailable(anyhow::anyhow!("timed out connecting to go2rtc")))?
        .map_err(|e| unavailable(anyhow::anyhow!("connecting to go2rtc: {}", camera::http::redact_url(&e.to_string()))))?;
    let guard = cam.viewer();
    Ok(ws.max_message_size(MAX_WS_MESSAGE).on_upgrade(move |client| async move {
        relay(client, upstream).await;
        drop(guard);
    }))
}

async fn relay(client: WebSocket, upstream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) {
    let (mut c_tx, mut c_rx) = client.split();
    let (mut u_tx, mut u_rx) = upstream.split();
    let up = async {
        while let Some(Ok(m)) = c_rx.next().await {
            let out = match m {
                AxMsg::Text(t) => TMsg::text(t.as_str()),
                AxMsg::Binary(b) => TMsg::binary(b),
                AxMsg::Close(_) => break,
                AxMsg::Ping(_) | AxMsg::Pong(_) => continue,
            };
            if u_tx.send(out).await.is_err() {
                break;
            }
        }
        let _ = u_tx.close().await;
    };
    let down = async {
        while let Some(Ok(m)) = u_rx.next().await {
            let out = match m {
                TMsg::Text(t) => AxMsg::Text(t.as_str().into()),
                TMsg::Binary(b) => AxMsg::Binary(b),
                TMsg::Close(_) => break,
                TMsg::Ping(_) | TMsg::Pong(_) | TMsg::Frame(_) => continue,
            };
            if c_tx.send(out).await.is_err() {
                break;
            }
        }
        let _ = c_tx.close().await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

#[derive(Deserialize)]
struct SignReq {
    path: String,
    expires: Option<i64>,
}

async fn sign_path(CurrentUser(u): CurrentUser, Json(r): Json<SignReq>) -> ApiResult<Json<Value>> {
    let base = r.path.split('?').next().unwrap_or("");
    let ok = SIGNABLE.iter().any(|p| base.starts_with(p) && base.len() > p.len()) && !base.contains("..") && !base.contains("//");
    if !ok {
        return Err(ApiError(StatusCode::BAD_REQUEST, "path not allowed".into()));
    }
    let path = sign::sign_path(&r.path, &u.id, r.expires.unwrap_or(sign::DEFAULT_TTL));
    Ok(Json(json!({ "path": path })))
}

async fn frigate_media(State(s): State<AppState>, Path((id, file)): Path<(String, String)>, headers: HeaderMap, uri: Uri) -> ApiResult<Response> {
    let user = authorize(&s, &headers, &uri, None)?;
    // Event media shows a camera: the caller must be able to see that camera.
    if let Some(u) = user.filter(|u| !u.role.is_admin()) {
        let cam = crate::integrations::frigate::event_camera_entity(&id).await;
        if !cam.is_some_and(|c| s.principal(&u).can_view(&c)) {
            return Err(not_found("file"));
        }
    }
    let ct = match file.as_str() {
        "thumbnail.jpg" | "snapshot.jpg" => "image/jpeg",
        "clip.mp4" => "video/mp4",
        _ => return Err(not_found("file")),
    };
    let up = crate::integrations::frigate::event_media(&id, &file).await?;
    let mut res = stream_response(up, Some(ct));
    if ct == "image/jpeg" {
        // Event images never change once written.
        res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_types_are_forced() {
        assert_eq!(image_type("image/png"), "image/png");
        assert_eq!(image_type("text/html"), "image/jpeg");
        assert_eq!(image_type("image/svg+xml"), "image/jpeg");
        assert_eq!(image_type(""), "image/jpeg");
    }

    #[test]
    fn query_params() {
        let u: Uri = "/api/camera_proxy/camera.x?token=a%2Bb&authSig=1.u.f".parse().unwrap();
        assert_eq!(query_param(&u, "token").as_deref(), Some("a+b"));
        assert_eq!(query_param(&u, "authSig").as_deref(), Some("1.u.f"));
        assert_eq!(query_param(&u, "nope"), None);
    }
}
