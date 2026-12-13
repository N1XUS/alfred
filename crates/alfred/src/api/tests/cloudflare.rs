//! Cloudflare Tunnel over HTTP: write-only token, client IP from `CF-Connecting-IP`
//! (loopback peer only), tunnel requests count as remote, "test from outside".
//! cloudflared itself is never started here (binary path points nowhere).

use super::*;

const TOKEN: &str = "eyJhIjoiZmFrZWFjY291bnQiLCJ0IjoiZmFrZXR1bm5lbCIsInMiOiJmYWtlc2VjcmV0In0FAKE";

async fn call_cf(t: &T, method: &str, uri: &str, token: Option<&str>, cf_ip: Option<&str>, peer: &str) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(ip) = cf_ip {
        b = b.header("cf-connecting-ip", ip).header("x-forwarded-for", "198.51.100.1");
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn enable(t: &T) {
    let body = json!({ "enabled": true, "token": TOKEN, "public_url": "https://home.example.test", "binary_path": "/nonexistent/cloudflared" });
    let (st, v) = call(t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(body), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn token_is_write_only_and_admin_only() {
    let t = setup();
    let (st, _) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.user), Some(json!({ "enabled": false })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(json!({ "enabled": true })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["i18n"]["message"], "remote.cloudflare.error.token_required", "{v}");
    enable(&t).await;
    for tok in [&t.admin, &t.user] {
        let (st, v) = call(&t, "GET", "/api/remote/cloudflare", Some(tok), None, None).await;
        assert_eq!(st, StatusCode::OK);
        // Members get the summary (no token flag, paths, versions or logs).
        assert_eq!(v.get("token_set").is_some(), tok == &t.admin, "{v}");
        assert_eq!(v["status"], "not_installed");
        assert!(!v.to_string().contains(TOKEN));
        assert_eq!(v.get("logs").is_some(), tok == &t.admin, "logs for admins only");
    }
    let (_, v) = call(&t, "GET", "/api/remote", Some(&t.user), None, None).await;
    assert_eq!(v["cloudflare"]["enabled"], true);
    assert!(!v.to_string().contains(TOKEN));
    // Relay off + tunnel on: pairing and MCP use the tunnel's public URL.
    assert_eq!(t.state.remote.public_url().as_deref(), Some("https://home.example.test"));
    let req = Request::builder().uri("/api/diagnostics/hub").header("authorization", format!("Bearer {}", t.admin)).body(Body::empty()).unwrap();
    let body = t.app.clone().oneshot(req).await.unwrap().into_body().collect().await.unwrap().to_bytes();
    let diag = String::from_utf8_lossy(&body);
    assert!(diag.contains("\"cloudflare\"") && !diag.contains(TOKEN) && !diag.contains("home.example.test"), "{diag}");
    t.state.remote.cloudflare.stop();
}

#[tokio::test]
async fn cf_connecting_ip_trusted_only_from_loopback() {
    let t = setup();
    // Tunnel off: the header is ignored for the IP, but the request still counts as remote.
    let (_, v) = call_cf(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "127.0.0.1:40000").await;
    assert_ne!(v["your_ip"], "203.0.113.7", "{v}");
    assert_eq!(v["via_relay"], true);
    enable(&t).await;
    let (_, v) = call_cf(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "127.0.0.1:40000").await;
    assert_eq!(v["your_ip"], "203.0.113.7", "{v}");
    assert_eq!(v["via_relay"], true);
    assert_eq!(v["trusted_here"], false);
    // From a LAN peer the header is never trusted for the IP (and only makes it stricter).
    let (_, v) = call_cf(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "192.168.1.20:40000").await;
    assert_eq!(v["your_ip"], "192.168.1.20", "{v}");
    assert_eq!(v["via_relay"], true);
    let (_, v) = call_cf(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), None, "192.168.1.20:40000").await;
    assert_eq!(v["via_relay"], false);
    t.state.remote.cloudflare.stop();
}

#[tokio::test]
async fn onboarding_through_a_local_tunnel_is_not_local() {
    let t = setup_with(false);
    let (_, v) = call_cf(&t, "GET", "/api/onboarding", None, None, "127.0.0.1:40000").await;
    assert_eq!(v["setup_code_required"], false);
    let (_, v) = call_cf(&t, "GET", "/api/onboarding", None, Some("203.0.113.7"), "127.0.0.1:40000").await;
    assert_eq!(v["setup_code_required"], true, "cloudflared connects from loopback");
}

#[tokio::test]
async fn test_from_outside_compares_nonce() {
    let t = setup();
    let (st, v) = call(&t, "POST", "/api/remote/cloudflare/test", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["i18n"]["message"], "remote.cloudflare.error.no_public_url");
    // Fake "public host": this hub's own router on 127.0.0.1 (stands in for Cloudflare's edge).
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let app = t.app.clone();
    tokio::spawn(async move { axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(json!({ "public_url": format!("http://127.0.0.1:{port}") })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = call(&t, "POST", "/api/remote/cloudflare/test", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ok"], true, "{v}");
    // A stale / guessed nonce is not echoed.
    let (_, v) = call(&t, "GET", "/api/health?tunnel_nonce=abc", None, None, None).await;
    assert!(v.get("tunnel_nonce").is_none());
    // A different server behind the hostname: fails.
    let other = crate::testkit::serve_url(axum::Router::new().route("/api/health", axum::routing::get(|| async { axum::Json(json!({ "status": "ok" })) }))).await;
    call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(json!({ "public_url": other })), None).await;
    let (_, v) = call(&t, "POST", "/api/remote/cloudflare/test", Some(&t.admin), None, None).await;
    assert_eq!(v["ok"], false);
    assert_eq!(v["reason"], "other_server");
    let (st, _) = call(&t, "POST", "/api/remote/cloudflare/test", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // SSRF guard (#49): the public address must be public (http://localhost / loopback stays for testing).
    for lan in ["https://10.0.0.5", "https://169.254.169.254"] {
        let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(json!({ "public_url": lan })), None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let (st, v) = call(&t, "POST", "/api/remote/cloudflare/test", Some(&t.admin), None, None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{lan}: {v}");
        assert!(v["i18n"]["message"].as_str().is_some_and(|k| k.starts_with("net.error.")), "{lan}: {v}");
    }
    t.state.remote.cloudflare.stop();
}
