//! Request limits on every route (the hub runs on a 1 GiB Raspberry Pi 2):
//!
//! - bodies: [`MAX_BODY_BYTES`] unless a route sets its own limit (assistant attachments,
//!   imports, dashboards: [`LARGE_BODY_BYTES`]; streamed uploads have their own caps);
//! - the request body must arrive within [`BODY_READ_TIMEOUT`] (not for the upload routes in
//!   [`SLOW_UPLOADS`], which stream large files to disk);
//! - an answer must start within [`REQUEST_TIMEOUT`] (else 503), and at most
//!   [`MAX_IN_FLIGHT`] requests run at once (else 503 with `Retry-After`). Long-lived routes
//!   ([`LONG_LIVED`]: WebSockets, event streams, MCP, terminal, camera / media streams,
//!   backups, updates, the assistant) have neither limit.
//!
//! Slow request headers and connection counts are limited by the accept loop (`crate::serve`).

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::StreamExt as _;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Default largest request body (bytes).
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Largest body on the routes that carry big JSON (assistant attachments, imports, dashboards).
pub const LARGE_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Time for the whole request body to arrive.
pub const BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Time for a handler to start its answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Requests handled at the same time (long-lived routes not counted).
pub const MAX_IN_FLIGHT: usize = 128;

/// Path prefixes of long-lived or long-running routes: no answer timeout, not counted in flight.
pub const LONG_LIVED: &[&str] = &[
    "/api/websocket",
    "/api/terminal",
    "/api/mcp",
    "/api/ai/conversation",
    "/api/camera_proxy_stream/",
    "/api/media_source/",
    "/api/tts_proxy/",
    "/api/frigate/",
    "/api/backups",
    "/api/onboarding/restore",
    "/api/system/update",
    "/api/plugins",
    "/api/voice",
    "/api/import/",
    "/api/heating/live",
];

/// Upload routes that stream big files to disk: no body-read deadline (their own size caps apply).
pub const SLOW_UPLOADS: &[&str] = &["/api/backups", "/api/onboarding/restore", "/api/system/update", "/api/house/import"];

fn under(path: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| path.starts_with(p))
}

/// Limits of [`enforce`] (tests use small ones).
#[derive(Clone)]
pub struct Limits {
    pub body_read: Duration,
    pub request: Duration,
    in_flight: Arc<tokio::sync::Semaphore>,
}

impl Limits {
    pub fn new(body_read: Duration, request: Duration, max_in_flight: usize) -> Self {
        Limits { body_read, request, in_flight: Arc::new(tokio::sync::Semaphore::new(max_in_flight)) }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(BODY_READ_TIMEOUT, REQUEST_TIMEOUT, MAX_IN_FLIGHT)
    }
}

fn refused(status: StatusCode, code: &str, message: &str) -> Response {
    let mut r = (status, Json(json!({ "error": code, "message": message }))).into_response();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        r.headers_mut().insert(header::RETRY_AFTER, 1.into());
    }
    r
}

/// Middleware: body-read deadline, answer timeout and in-flight cap (see the module docs).
pub async fn enforce(State(l): State<Limits>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    let req = if under(&path, SLOW_UPLOADS) { req } else { with_body_deadline(req, l.body_read) };
    if under(&path, LONG_LIVED) {
        return next.run(req).await;
    }
    let Ok(_slot) = l.in_flight.clone().try_acquire_owned() else {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "busy", "the hub is busy; try again in a moment");
    };
    match tokio::time::timeout(l.request, next.run(req)).await {
        Ok(r) => r,
        Err(_) => {
            tracing::warn!("{path}: no answer within {} s", l.request.as_secs());
            refused(StatusCode::SERVICE_UNAVAILABLE, "timeout", "the hub took too long to answer")
        }
    }
}

/// The request with a body that fails once `limit` has passed since now (a client
/// trickling its body cannot hold a handler for long). Bodies already complete are kept.
fn with_body_deadline(req: Request, limit: Duration) -> Request {
    use axum::body::HttpBody as _;
    if req.body().is_end_stream() {
        return req;
    }
    let (parts, body) = req.into_parts();
    let deadline = tokio::time::Instant::now() + limit;
    let stream = futures::stream::unfold(Some(body.into_data_stream()), move |state| async move {
        let mut inner = state?;
        match tokio::time::timeout_at(deadline, inner.next()).await {
            Ok(Some(Ok(chunk))) => Some((Ok(chunk), Some(inner))),
            Ok(Some(Err(e))) => Some((Err(std::io::Error::other(e)), None)),
            Ok(None) => None,
            Err(_) => Some((Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "request body too slow")), None)),
        }
    });
    Request::from_parts(parts, Body::from_stream(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt as _;

    fn app(l: Limits) -> Router {
        Router::new()
            .route("/api/echo", post(|b: axum::body::Bytes| async move { b.len().to_string() }))
            .route("/api/slow", get(|| async { tokio::time::sleep(Duration::from_secs(5)).await }))
            .route("/api/websocket", get(|| async { tokio::time::sleep(Duration::from_millis(300)).await }))
            .route("/api/backups/upload", post(|b: axum::body::Bytes| async move { b.len().to_string() }))
            .layer(axum::middleware::from_fn_with_state(l, enforce))
    }

    /// A body that sends one chunk, then stalls for `stall`, then sends another.
    fn trickle(stall: Duration) -> Body {
        let s = futures::stream::iter([0u8, 1]).then(move |i| async move {
            if i == 1 {
                tokio::time::sleep(stall).await;
            }
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"abc"))
        });
        Body::from_stream(s)
    }

    #[tokio::test]
    async fn a_trickling_body_is_cut_off() {
        let l = Limits::new(Duration::from_millis(200), Duration::from_secs(10), 8);
        let req = Request::post("/api/echo").body(trickle(Duration::from_secs(5))).unwrap();
        let started = std::time::Instant::now();
        let r = app(l.clone()).oneshot(req).await.unwrap();
        assert_ne!(r.status(), StatusCode::OK);
        assert!(started.elapsed() < Duration::from_secs(3), "waited for the slow body");
        // A body that arrives in time is fine; upload routes have no deadline.
        let r = app(l.clone()).oneshot(Request::post("/api/echo").body(trickle(Duration::from_millis(10))).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let r = app(l).oneshot(Request::post("/api/backups/upload").body(trickle(Duration::from_millis(400))).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn slow_answers_time_out_except_on_long_lived_routes() {
        let l = Limits::new(Duration::from_secs(10), Duration::from_millis(100), 8);
        let r = app(l.clone()).oneshot(Request::get("/api/slow").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        let r = app(l).oneshot(Request::get("/api/websocket").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "long-lived routes are not timed out");
    }

    #[tokio::test]
    async fn requests_over_the_in_flight_cap_are_refused() {
        let l = Limits::new(Duration::from_secs(10), Duration::from_secs(10), 2);
        let a = app(l.clone());
        let busy: Vec<_> = (0..2).map(|_| tokio::spawn(a.clone().oneshot(Request::get("/api/slow").body(Body::empty()).unwrap()))).collect();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = a.clone().oneshot(Request::post("/api/echo").body(Body::from("x")).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(r.headers()[header::RETRY_AFTER], "1");
        // Long-lived routes do not count against (or wait for) the cap.
        let r = a.clone().oneshot(Request::get("/api/websocket").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        for b in busy {
            b.abort();
        }
    }
}
