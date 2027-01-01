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
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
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
        .route("/api/medium", get(|| async { vec![b'x'; MEDIUM] }))
        .route("/api/big", get(|| async { vec![b'x'; 64 * 1024 * 1024] }))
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
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("alfred-relay-test-{}-{nanos}-{seq}", std::process::id()))
}

async fn start_relay(domain: Option<&str>) -> (SocketAddr, Arc<Relay>) {
    start_relay_with(domain, |_| {}).await
}

async fn start_relay_with(domain: Option<&str>, f: impl FnOnce(&mut RelayConfig)) -> (SocketAddr, Arc<Relay>) {
    // Accepted connections inherit it. Linux otherwise grows the buffer to megabytes, and an
    // answer nobody reads would count as sent.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_send_buffer_size(64 * 1024).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1024).unwrap();
    let addr = listener.local_addr().unwrap();
    let mut cfg = RelayConfig::new(format!("https://relay.test:{}", addr.port()), temp_dir());
    cfg.domain = domain.map(str::to_string);
    f(&mut cfg);
    let relay = Relay::new(cfg).unwrap();
    tokio::spawn(alfred_relay::serve(listener, relay.clone()));
    (addr, relay)
}

fn start_tunnel(relay: SocketAddr, hub: SocketAddr, hub_id: &str, secret: &str) -> (tokio::task::JoinHandle<()>, watch::Receiver<TunnelStatus>) {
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
    tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|s| pred(s))).await.expect("timed out waiting for tunnel status").unwrap().clone()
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
    let res = client().get(format!("http://{relay}/h/{hub_id}/api/hello?name=alfred")).send().await.unwrap();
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
    let res = client().get(format!("http://{relay}/h/{hub_id}/api/events")).send().await.unwrap();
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
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{relay}/h/{hub_id}/api/websocket")).await.unwrap();
    ws.send(Message::text("hi")).await.unwrap();
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(m, Message::text("echo: hi"));
    ws.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(m, Message::binary(vec![1u8, 2, 3]));
    ws.close(None).await.unwrap();
}

#[tokio::test]
async fn an_oversized_websocket_message_closes_only_its_own_socket() {
    let (relay, ids) = setup_with(1, |_| {}).await;
    let url = format!("ws://{relay}/h/{}/api/websocket", ids[0]);
    let (mut other, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    // The largest allowed message passes.
    ws.send(Message::binary(vec![7u8; 4 * 1024 * 1024])).await.unwrap();
    assert_eq!(ws.next().await.unwrap().unwrap().into_data().len(), 4 * 1024 * 1024);
    // May already fail while sending: the relay hangs up.
    let _ = ws.send(Message::binary(vec![7u8; 5 * 1024 * 1024])).await;
    let end = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("still open");
    assert!(!matches!(end, Some(Ok(Message::Binary(_)))), "delivered");
    other.send(Message::text("hi")).await.unwrap();
    assert_eq!(other.next().await.unwrap().unwrap().into_text().unwrap().as_str(), "echo: hi", "the tunnel stays up");
}

#[tokio::test]
async fn a_slow_reader_does_not_keep_the_hubs_slot() {
    let (relay, ids) = setup_with(1, |c| c.max_concurrent_requests = 1).await;
    // Asks for a streamed answer and never reads it.
    let mut slow = TcpStream::connect(relay).await.unwrap();
    let head = format!("GET /h/{}/api/big HTTP/1.1\r\nhost: relay.test\r\nx-forwarded-for: 192.0.2.1\r\n\r\n", ids[0]);
    slow.write_all(head.as_bytes()).await.unwrap();
    assert_eq!(status_line(&mut slow).await, "HTTP/1.1 200");
    let free = async {
        while hello_from(relay, &ids[0], "192.0.2.2").await != 200 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), free).await.expect("the slot is still taken");
}

#[tokio::test]
async fn an_unread_answer_counts_for_its_address_until_the_connection_is_closed() {
    let (relay, ids) = setup_with(1, |c| {
        c.max_streams_per_ip = 1;
        c.write_timeout = Duration::from_millis(500);
    })
    .await;
    // Below the size from which the hub streams; more than the sockets in between hold.
    let mut slow = socket_with_small_buffer(relay).await;
    let head = format!("GET /h/{}/api/medium HTTP/1.1\r\nhost: relay.test\r\nx-forwarded-for: 192.0.2.1\r\n\r\n", ids[0]);
    slow.write_all(head.as_bytes()).await.unwrap();
    assert_eq!(status_line(&mut slow).await, "HTTP/1.1 200");
    assert_eq!(hello_from(relay, &ids[0], "192.0.2.1").await, 429, "still unread");
    let free = async {
        while hello_from(relay, &ids[0], "192.0.2.1").await != 200 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), free).await.expect("the connection is still open");
    // Read normally, it arrives whole.
    let url = format!("http://{relay}/h/{}/api/medium", ids[0]);
    assert_eq!(client().get(url).send().await.unwrap().bytes().await.unwrap().len(), MEDIUM);
}

const MEDIUM: usize = 1000 * 1024;

async fn socket_with_small_buffer(to: SocketAddr) -> TcpStream {
    let s = tokio::net::TcpSocket::new_v4().unwrap();
    s.set_recv_buffer_size(4096).unwrap();
    s.connect(to).await.unwrap()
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
    let v: serde_json::Value =
        client().get(format!("http://{relay}/api/hello?name=sub")).header("host", format!("{hub_id}.relay.test")).send().await.unwrap().json().await.unwrap();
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

/// Connects `n` hubs to a relay with `f` applied. Returns the relay address and hub ids.
async fn setup_with(n: usize, f: impl FnOnce(&mut RelayConfig)) -> (SocketAddr, Vec<String>) {
    let hub = start_fake_hub().await;
    let (relay, _) = start_relay_with(None, |c| {
        c.allow_path_mode = true;
        c.trusted_proxies = vec!["127.0.0.1".parse().unwrap()];
        f(c);
    })
    .await;
    let mut ids = vec![];
    for _ in 0..n {
        let (id, _) = alfred_tunnel::generate_credentials();
        let (_t, mut rx) = start_tunnel(relay, hub, &id, SECRET);
        wait_status(&mut rx, |s| *s == TunnelStatus::Connected).await;
        ids.push(id);
    }
    (relay, ids)
}

/// Starts an upload from `ip` declaring `declared` bytes, sending only `sent` of them.
async fn stalled_upload(relay: SocketAddr, hub_id: &str, ip: &str, declared: usize, sent: usize) -> TcpStream {
    let mut s = TcpStream::connect(relay).await.unwrap();
    let head = format!("POST /h/{hub_id}/api/echo HTTP/1.1\r\nhost: relay.test\r\nx-forwarded-for: {ip}\r\ncontent-length: {declared}\r\n\r\n");
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(&vec![b'x'; sent]).await.unwrap();
    s
}

async fn status_line(s: &mut TcpStream) -> String {
    let mut buf = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf)).await.expect("no answer from the relay").unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

async fn hello_from(relay: SocketAddr, hub_id: &str, ip: &str) -> u16 {
    client().get(format!("http://{relay}/h/{hub_id}/api/hello")).header("x-forwarded-for", ip).send().await.unwrap().status().as_u16()
}

async fn upload_from(relay: SocketAddr, hub_id: &str, ip: &str, len: usize) -> u16 {
    let req = client().post(format!("http://{relay}/h/{hub_id}/api/echo")).header("x-forwarded-for", ip).body(vec![0u8; len]);
    req.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn slow_body_times_out_but_progressing_upload_passes() {
    let (relay, ids) = setup_with(1, |c| c.body_timeout = Duration::from_millis(600)).await;
    let mut stalled = stalled_upload(relay, &ids[0], "192.0.2.1", 10, 1).await;
    let mut slow = stalled_upload(relay, &ids[0], "192.0.2.1", 4, 1).await;
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        slow.write_all(b"x").await.unwrap();
    }
    assert_eq!(status_line(&mut slow).await, "HTTP/1.1 200");
    assert_eq!(status_line(&mut stalled).await, "HTTP/1.1 408");
}

#[tokio::test]
async fn stalled_uploads_block_nobody_else() {
    let (relay, ids) = setup_with(2, |c| {
        c.max_body = 4096;
        c.inflight_body_budget = 8192;
        c.max_concurrent_requests = 2;
    })
    .await;
    let mut held = vec![];
    for ip in ["192.0.2.1", "192.0.2.2"] {
        held.push(stalled_upload(relay, &ids[0], ip, 4096, 0).await);
    }
    // Let the relay take both requests.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(hello_from(relay, &ids[1], "192.0.2.3").await, 200, "another hub");
    assert_eq!(upload_from(relay, &ids[1], "192.0.2.3", 4096).await, 200, "another hub's upload");
    assert_eq!(hello_from(relay, &ids[0], "192.0.2.3").await, 200, "the same hub");
}

#[tokio::test]
async fn one_address_or_hub_cannot_use_the_whole_body_budget() {
    // One hub: a quarter of 64 KiB; one address: a quarter of that.
    let (relay, ids) = setup_with(2, |c| {
        c.max_body = 4096;
        c.inflight_body_budget = 64 * 1024;
    })
    .await;
    let _held = stalled_upload(relay, &ids[0], "192.0.2.1", 4096, 3072).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(upload_from(relay, &ids[1], "192.0.2.1", 2048).await, 503, "same address, other hub");
    assert_eq!(upload_from(relay, &ids[0], "192.0.2.2", 2048).await, 200, "same hub, other address");
    let mut more = vec![];
    for ip in ["192.0.2.3", "192.0.2.4", "192.0.2.5", "192.0.2.6"] {
        more.push(stalled_upload(relay, &ids[0], ip, 4096, 3072).await);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(upload_from(relay, &ids[0], "192.0.2.2", 2048).await, 503, "the hub's share is used up");
    assert_eq!(upload_from(relay, &ids[1], "192.0.2.2", 4096).await, 200, "other address and hub");
    assert_eq!(hello_from(relay, &ids[0], "192.0.2.1").await, 200, "requests without a body need no budget");
}

#[tokio::test]
async fn ipv6_clients_are_counted_by_64() {
    let (relay, ids) = setup_with(1, |c| c.max_streams_per_ip = 1).await;
    let _held = stalled_upload(relay, &ids[0], "2001:db8:1:2::a", 10, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(hello_from(relay, &ids[0], "2001:db8:1:2:ffff::b").await, 429);
    assert_eq!(hello_from(relay, &ids[0], "2001:db8:1:3::a").await, 200);
}

#[tokio::test]
async fn slow_request_headers_are_cut_off() {
    let (relay, ids) = setup_with(1, |c| c.header_timeout = Duration::from_millis(300)).await;
    // Opened before, used after the timeout: upgraded connections are not affected.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{relay}/h/{}/api/websocket", ids[0])).await.unwrap();

    // A client that never sends a byte, and one that keeps sending headers slowly.
    let mut silent = TcpStream::connect(relay).await.unwrap();
    let mut slow = TcpStream::connect(relay).await.unwrap();
    slow.write_all(b"GET /healthz HTTP/1.1\r\nhost: relay.test\r\n").await.unwrap();
    let (mut from_relay, mut to_relay) = slow.split();
    let mut out = vec![];
    let drip = async {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = to_relay.write_all(b"x-a: b\r\n").await;
        }
    };
    let closed = async {
        tokio::select! {
            r = from_relay.read_to_end(&mut out) => drop(r),
            _ = drip => {}
        }
    };
    tokio::time::timeout(Duration::from_secs(5), closed).await.expect("slow connection still open");
    assert!(!String::from_utf8_lossy(&out).contains("200 OK"));
    let _ = tokio::time::timeout(Duration::from_secs(5), silent.read(&mut [0u8; 64])).await.expect("silent connection still open");

    ws.send(Message::text("hi")).await.unwrap();
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(m, Message::text("echo: hi"));
    // An answer longer than the timeout is not cut either (the event stream takes 600 ms).
    let sse = client().get(format!("http://{relay}/h/{}/api/events", ids[0])).send().await.unwrap();
    assert!(sse.text().await.unwrap().contains("tick 2"));
}
