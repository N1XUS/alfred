//! End-to-end: fake hub <- alfred_tunnel::run -> alfred-relay <- HTTP/WS client.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alfred_relay::{Relay, RelayConfig};
use alfred_tunnel::{TunnelConfig, TunnelStatus};
use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
use axum::extract::Query;
use axum::http::HeaderMap;
use axum::response::sse::{Event, Sse};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::{SinkExt as _, StreamExt as _};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest as _, Message};

const SECRET: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const SSE_GAP: Duration = Duration::from_millis(300);

async fn start_fake_hub() -> SocketAddr {
    let app = Router::new()
        .route(
            "/api/hello",
            get(|Query(q): Query<std::collections::HashMap<String, String>>| async move {
                Json(serde_json::json!({ "hello": q.get("name").cloned().unwrap_or_default() }))
            }),
        )
        .route(
            "/api/headers",
            get(|h: HeaderMap| async move {
                let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                Json(serde_json::json!({
                    "x-forwarded-prefix": get("x-forwarded-prefix"),
                    "x-forwarded-proto": get("x-forwarded-proto"),
                    "x-forwarded-for": get("x-forwarded-for"),
                    "x-custom": get("x-custom"),
                    "x-alfred-via": get("x-alfred-via"),
                }))
            }),
        )
        .route(
            "/api/cookie",
            get(|| async {
                (
                    axum::response::AppendHeaders([
                        ("set-cookie", "a=1; Path=/"),
                        ("set-cookie", "b=2; Domain=relay.test; Path=/"),
                        ("service-worker-allowed", "/"),
                        ("clear-site-data", "\"storage\""),
                        ("x-kept", "yes"),
                    ]),
                    "ok",
                )
            }),
        )
        .route(
            "/api/echo",
            post(|h: HeaderMap, body: axum::body::Bytes| async move {
                let ct = h.get("content-type").cloned();
                let mut res = body.into_response();
                if let Some(ct) = ct {
                    res.headers_mut().insert("content-type", ct);
                }
                res
            }),
        )
        .route(
            "/api/events",
            get(|| async {
                let s = futures::stream::unfold(0u32, |i| async move {
                    if i >= 3 {
                        return None;
                    }
                    if i > 0 {
                        tokio::time::sleep(SSE_GAP).await;
                    }
                    Some((Ok::<_, Infallible>(Event::default().data(format!("tick {i}"))), i + 1))
                });
                Sse::new(s)
            }),
        )
        .route(
            "/api/websocket",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut sock| async move {
                    while let Some(Ok(m)) = sock.recv().await {
                        let reply = match m {
                            AxMessage::Text(t) => AxMessage::Text(format!("echo: {}", t.as_str()).into()),
                            AxMessage::Binary(b) => AxMessage::Binary(b),
                            AxMessage::Close(_) => break,
                            _ => continue,
                        };
                        if sock.send(reply).await.is_err() {
                            break;
                        }
                    }
                })
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn temp_dir() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("alfred-relay-test-{}-{nanos}", std::process::id()))
}

async fn start_relay(domain: Option<&str>) -> (SocketAddr, Arc<Relay>) {
    start_relay_with(domain, |_| {}).await
}

async fn start_relay_with(domain: Option<&str>, f: impl FnOnce(&mut RelayConfig)) -> (SocketAddr, Arc<Relay>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut cfg = RelayConfig::new(format!("https://relay.test:{}", addr.port()), temp_dir());
    cfg.domain = domain.map(str::to_string);
    f(&mut cfg);
    let relay = Relay::new(cfg).unwrap();
    tokio::spawn(alfred_relay::serve(listener, relay.clone()));
    (addr, relay)
}

fn start_tunnel(
    relay: SocketAddr,
    hub: SocketAddr,
    hub_id: &str,
    secret: &str,
) -> (tokio::task::JoinHandle<()>, watch::Receiver<TunnelStatus>) {
    let (t, rx, _) = start_tunnel_full(relay, hub, hub_id, secret, None);
    (t, rx)
}

fn start_tunnel_full(
    relay: SocketAddr,
    hub: SocketAddr,
    hub_id: &str,
    secret: &str,
    token: Option<&str>,
) -> (tokio::task::JoinHandle<()>, watch::Receiver<TunnelStatus>, watch::Receiver<Option<String>>) {
    let (tx, rx) = watch::channel(TunnelStatus::Disabled);
    let (utx, urx) = watch::channel(None);
    let cfg = TunnelConfig {
        relay_url: format!("http://{relay}"),
        hub_id: hub_id.to_string(),
        hub_secret: secret.to_string(),
        local_base: format!("http://{hub}"),
        registration_token: token.map(str::to_string),
    };
    (tokio::spawn(alfred_tunnel::run_with_public_url(cfg, tx, utx)), rx, urx)
}

async fn wait_status(rx: &mut watch::Receiver<TunnelStatus>, pred: impl Fn(&TunnelStatus) -> bool) -> TunnelStatus {
    tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|s| pred(s)))
        .await
        .expect("timed out waiting for tunnel status")
        .unwrap()
        .clone()
}

/// Fake hub + relay + connected tunnel. Returns relay addr and hub id.
async fn setup() -> (SocketAddr, String, tokio::task::JoinHandle<()>) {
    let hub = start_fake_hub().await;
    let (relay, _) = start_relay(None).await;
    let (hub_id, _) = alfred_tunnel::generate_credentials();
    let (task, mut rx) = start_tunnel(relay, hub, &hub_id, SECRET);
    wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;
    (relay, hub_id, task)
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

#[tokio::test]
async fn json_get_roundtrip() {
    let (relay, hub_id, _t) = setup().await;
    let res = client()
        .get(format!("http://{relay}/h/{hub_id}/api/hello?name=alfred"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "application/json");
    let v: serde_json::Value = res.json().await.unwrap();
    assert_eq!(v, serde_json::json!({ "hello": "alfred" }));
}

#[tokio::test]
async fn forwarded_headers() {
    let (relay, hub_id, _t) = setup().await;
    let v: serde_json::Value = client()
        .get(format!("http://{relay}/h/{hub_id}/api/headers"))
        .header("x-custom", "kept")
        .header("x-forwarded-prefix", "/spoofed")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["x-forwarded-prefix"], format!("/h/{hub_id}"));
    assert_eq!(v["x-forwarded-proto"], "https");
    assert_eq!(v["x-forwarded-for"], "127.0.0.1");
    assert_eq!(v["x-custom"], "kept");
}

#[tokio::test]
async fn post_body_roundtrip() {
    let (relay, hub_id, _t) = setup().await;
    let body: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let res = client()
        .post(format!("http://{relay}/h/{hub_id}/api/echo"))
        .header("content-type", "application/octet-stream")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "application/octet-stream");
    assert_eq!(res.bytes().await.unwrap().as_ref(), body.as_slice());
}

#[tokio::test]
async fn sse_chunks_arrive_incrementally() {
    let (relay, hub_id, _t) = setup().await;
    let started = Instant::now();
    let res = client()
        .get(format!("http://{relay}/h/{hub_id}/api/events"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let mut stream = res.bytes_stream();
    let mut text = String::new();
    let mut first_at = None;
    while let Some(chunk) = stream.next().await {
        text.push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
        if first_at.is_none() && text.contains("data: tick 0") {
            first_at = Some(started.elapsed());
        }
    }
    for i in 0..3 {
        assert!(text.contains(&format!("data: tick {i}\n")), "missing tick {i} in {text:?}");
    }
    // First event must arrive before the hub has produced the rest (i.e. not buffered).
    assert!(first_at.unwrap() < SSE_GAP, "first SSE event took {:?}", first_at.unwrap());
}

#[tokio::test]
async fn websocket_echo() {
    let (relay, hub_id, _t) = setup().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{relay}/h/{hub_id}/api/websocket"))
        .await
        .unwrap();
    ws.send(Message::text("hi")).await.unwrap();
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(m, Message::text("echo: hi"));
    ws.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(m, Message::binary(vec![1u8, 2, 3]));
    ws.close(None).await.unwrap();
}

#[tokio::test]
async fn wrong_secret_rejected() {
    let (relay, hub_id, _t) = setup().await;

    // Raw registration attempt with the right id but a different secret.
    let mut req = format!("ws://{relay}/_tunnel").into_client_request().unwrap();
    req.headers_mut().insert("x-alfred-hub-id", hub_id.parse().unwrap());
    req.headers_mut().insert("x-alfred-hub-secret", "f".repeat(64).parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Err(tungstenite::Error::Http(resp)) => assert_eq!(resp.status(), 403),
        other => panic!("expected HTTP 403, got {:?}", other.map(|_| ())),
    }

    // The tunnel client reports it as an error.
    let hub = start_fake_hub().await;
    let (_t2, mut rx) = start_tunnel(relay, hub, &hub_id, &"f".repeat(64));
    let st = wait_status(&mut rx, |s| matches!(s, TunnelStatus::Disconnected { .. })).await;
    let TunnelStatus::Disconnected { error } = st else { unreachable!() };
    assert!(error.contains("403"), "{error}");

    // The legitimate tunnel still serves traffic.
    let res = client().get(format!("http://{relay}/h/{hub_id}/api/hello")).send().await.unwrap();
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn redirect_offline_and_subdomain() {
    let hub = start_fake_hub().await;
    let (relay, _) = start_relay(Some("relay.test")).await;
    let (hub_id, _) = alfred_tunnel::generate_credentials();

    // Offline hub -> 502.
    let res = client().get(format!("http://{relay}/api/hello")).header("host", format!("{hub_id}.relay.test")).send().await.unwrap();
    assert_eq!(res.status(), 502);

    let (_t, mut rx, mut url) = start_tunnel_full(relay, hub, &hub_id, SECRET, None);
    wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;
    // The relay advertises the per-hub origin to the hub.
    let advertised = tokio::time::timeout(Duration::from_secs(5), url.wait_for(Option::is_some)).await.unwrap().unwrap().clone();
    assert_eq!(advertised.as_deref(), Some(format!("https://{hub_id}.relay.test:{}/", relay.port()).as_str()));

    // Path mode on a relay with a domain redirects to the hub's own origin.
    let res = client().get(format!("http://{relay}/h/{hub_id}/api/hello?a=1")).send().await.unwrap();
    assert_eq!(res.status(), 308);
    assert_eq!(res.headers()["location"], format!("https://{hub_id}.relay.test:{}/api/hello?a=1", relay.port()));

    // Subdomain mode: Host <hub_id>.relay.test, no prefix.
    let v: serde_json::Value = client()
        .get(format!("http://{relay}/api/hello?name=sub"))
        .header("host", format!("{hub_id}.relay.test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["hello"], "sub");

    // Relay's own pages.
    assert_eq!(client().get(format!("http://{relay}/healthz")).send().await.unwrap().text().await.unwrap(), "ok");
    let page = client().get(format!("http://{relay}/")).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("Hubs connected: <b>1</b>"), "{page}");
}

#[tokio::test]
async fn path_mode_redirects_to_trailing_slash() {
    let (relay, hub_id, _t) = setup().await;
    let res = client().get(format!("http://{relay}/h/{hub_id}?a=1")).send().await.unwrap();
    assert_eq!(res.status(), 308);
    assert_eq!(res.headers()["location"], format!("/h/{hub_id}/?a=1"));
}

#[tokio::test]
async fn path_mode_is_single_tenant_by_default() {
    let (relay, _first, _t) = setup().await;
    let hub = start_fake_hub().await;
    let (other, _) = alfred_tunnel::generate_credentials();
    let (_t2, mut rx) = start_tunnel(relay, hub, &other, SECRET);
    let st = wait_status(&mut rx, |s| matches!(s, TunnelStatus::Disconnected { .. })).await;
    let TunnelStatus::Disconnected { error } = st else { unreachable!() };
    assert!(error.contains("403") && error.contains("single-tenant"), "{error}");
}

#[tokio::test]
async fn multi_hub_path_mode_requires_flag_at_startup() {
    let dir = temp_dir();
    {
        let mut cfg = RelayConfig::new("https://relay.test", &dir);
        cfg.allow_path_mode = true;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let relay = Relay::new(cfg).unwrap();
        tokio::spawn(alfred_relay::serve(listener, relay.clone()));
        let hub = start_fake_hub().await;
        for _ in 0..2 {
            let (id, _) = alfred_tunnel::generate_credentials();
            let (_t, mut rx) = start_tunnel(addr, hub, &id, SECRET);
            wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;
        }
        relay.flush().await.unwrap();
    }
    let err = Relay::new(RelayConfig::new("https://relay.test", &dir)).err().expect("must refuse");
    assert!(err.to_string().contains("--allow-path-mode"), "{err}");
}

#[tokio::test]
async fn shared_origin_headers_stripped() {
    // Path mode (shared origin): no cookies, no widened SW scope, no Clear-Site-Data.
    let (relay, hub_id, _t) = setup().await;
    let res = client().get(format!("http://{relay}/h/{hub_id}/api/cookie")).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers().get("set-cookie").is_none());
    assert!(res.headers().get("service-worker-allowed").is_none());
    assert!(res.headers().get("clear-site-data").is_none());
    assert_eq!(res.headers()["x-kept"], "yes");

    // Subdomain mode: host-only cookies pass, Domain= cookies (reaching sibling hubs) don't.
    let hub = start_fake_hub().await;
    let (relay, _) = start_relay(Some("relay.test")).await;
    let (id, _) = alfred_tunnel::generate_credentials();
    let (_t2, mut rx) = start_tunnel(relay, hub, &id, SECRET);
    wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;
    let res = client().get(format!("http://{relay}/api/cookie")).header("host", format!("{id}.relay.test")).send().await.unwrap();
    let cookies: Vec<_> = res.headers().get_all("set-cookie").iter().map(|v| v.to_str().unwrap().to_string()).collect();
    assert_eq!(cookies, vec!["a=1; Path=/".to_string()]);
}

#[tokio::test]
async fn spoofed_forwarded_for_ignored_unless_trusted_proxy() {
    let (relay, hub_id, _t) = setup().await;
    let v: serde_json::Value = client()
        .get(format!("http://{relay}/h/{hub_id}/api/headers"))
        .header("x-forwarded-for", "10.9.9.9")
        .header("x-alfred-via", "lan")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["x-forwarded-for"], "127.0.0.1");
    assert_eq!(v["x-alfred-via"], "relay", "the tunnel marks relay traffic and drops a client's copy");

    let hub = start_fake_hub().await;
    let (relay, _) = start_relay_with(None, |c| c.trusted_proxies = vec!["127.0.0.1".parse().unwrap()]).await;
    let (id, _) = alfred_tunnel::generate_credentials();
    let (_t2, mut rx) = start_tunnel(relay, hub, &id, SECRET);
    wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;
    let v: serde_json::Value = client()
        .get(format!("http://{relay}/h/{id}/api/headers"))
        .header("x-forwarded-for", "1.1.1.1, 203.0.113.7")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["x-forwarded-for"], "203.0.113.7");
}

#[tokio::test]
async fn registration_token_required_for_new_hubs() {
    let hub = start_fake_hub().await;
    let (relay, _) = start_relay_with(None, |c| c.registration_token = Some("let-me-in-please".into())).await;
    let (id, _) = alfred_tunnel::generate_credentials();
    let (_t, mut rx) = start_tunnel(relay, hub, &id, SECRET);
    let st = wait_status(&mut rx, |s| matches!(s, TunnelStatus::Disconnected { .. })).await;
    assert!(format!("{st:?}").contains("registration token"), "{st:?}");
    let (_t2, mut rx2, _) = start_tunnel_full(relay, hub, &id, SECRET, Some("let-me-in-please"));
    wait_status(&mut rx2, |s| *s == TunnelStatus::Connected).await;
}

#[tokio::test]
async fn per_ip_stream_limit_and_body_limit() {
    let hub = start_fake_hub().await;
    let (relay, _) = start_relay_with(None, |c| {
        c.max_streams_per_ip = 1;
        c.max_body = 1024;
    })
    .await;
    let (id, _) = alfred_tunnel::generate_credentials();
    let (_t, mut rx) = start_tunnel(relay, hub, &id, SECRET);
    wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;

    let res = client().post(format!("http://{relay}/h/{id}/api/echo")).body(vec![0u8; 4096]).send().await.unwrap();
    assert_eq!(res.status(), 413);

    // An open SSE stream holds the client's only slot.
    let sse = client().get(format!("http://{relay}/h/{id}/api/events")).send().await.unwrap();
    assert_eq!(sse.status(), 200);
    let res = client().get(format!("http://{relay}/h/{id}/api/hello")).send().await.unwrap();
    assert_eq!(res.status(), 429);
    drop(sse);
    let mut ok = false;
    for _ in 0..50 {
        if client().get(format!("http://{relay}/h/{id}/api/hello")).send().await.unwrap().status() == 200 {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ok, "slot released after stream ends");
}
