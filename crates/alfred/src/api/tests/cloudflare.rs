//! Cloudflare Tunnel over HTTP: write-only token, client IP from `CF-Connecting-IP`
//! (loopback peer only), tunnel requests count as remote, "test from outside".
//! cloudflared itself is never started here (binary path points nowhere).

use super::*;

const TOKEN: &str = "eyJhIjoiZmFrZWFjY291bnQiLCJ0IjoiZmFrZXR1bm5lbCIsInMiOiJmYWtlc2VjcmV0In0FAKE";

async fn call_cf(t: &T, method: &str, uri: &str, token: Option<&str>, cf_ip: Option<&str>, peer: &str) -> (StatusCode, Value) {
    call_on(t, t.app.clone(), method, uri, token, cf_ip, peer).await
}

/// Like [`call_cf`], on the tunnel origin listener's router (the one cloudflared reaches).
async fn call_origin(t: &T, method: &str, uri: &str, token: Option<&str>, cf_ip: Option<&str>, peer: &str) -> (StatusCode, Value) {
    call_on(t, crate::remote::cloudflare::origin_app(t.app.clone()), method, uri, token, cf_ip, peer).await
}

async fn call_on(_t: &T, app: axum::Router, method: &str, uri: &str, token: Option<&str>, cf_ip: Option<&str>, peer: &str) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(ip) = cf_ip {
        b = b.header("cf-connecting-ip", ip).header("x-forwarded-for", "198.51.100.1");
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn enable(t: &T) {
    make_owner(t);
    let body = json!({ "enabled": true, "token": TOKEN, "public_url": "https://home.example.test", "binary_path": "/nonexistent/cloudflared" });
    let (st, v) = call(t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(body), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

/// The cloudflared path is a program the hub runs: only the owner may change it.
/// Admins can still save the rest of the form (the UI sends the current path back).
#[tokio::test]
async fn binary_path_is_owner_only() {
    let t = setup();
    let set = |p: &str| json!({ "enabled": false, "binary_path": p });
    let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(set("/tmp/evil")), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "remote.cloudflare.error.binary_path_owner", "{v}");
    let (_, i) = call(&t, "GET", "/api/remote/cloudflare", Some(&t.admin), None, None).await;
    assert!(i["binary_path"].is_null(), "unchanged: {i}");
    // Unchanged path (empty = search PATH) is fine for an admin.
    let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(set("")), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    make_owner(&t);
    let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(set("/nonexistent/cloudflared")), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // Demote back to admin: sending the same path again still works, a different one doesn't.
    let mut a = t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap();
    a.role = crate::auth::Role::Admin;
    t.state.auth.save_user(&a).unwrap();
    let (st, v) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(set("/nonexistent/cloudflared")), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(set("")), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "clearing the path is a change too");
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
async fn cf_connecting_ip_trusted_only_on_the_tunnel_origin() {
    let t = setup();
    // Tunnel off: the header is ignored for the IP, but the request still counts as remote.
    let (_, v) = call_origin(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "127.0.0.1:40000").await;
    assert_ne!(v["your_ip"], "203.0.113.7", "{v}");
    assert_eq!(v["via_relay"], true);
    enable(&t).await;
    let (_, v) = call_origin(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "127.0.0.1:40000").await;
    assert_eq!(v["your_ip"], "203.0.113.7", "{v}");
    assert_eq!(v["via_relay"], true);
    assert_eq!(v["trusted_here"], false);
    let (_, i) = call(&t, "GET", "/api/remote/cloudflare", Some(&t.admin), None, None).await;
    assert_eq!(i["origin_misrouted"], false, "{i}");
    // #54: a loopback peer on the main port (local reverse proxy, plugin) cannot pick the
    // client IP; still remote (stricter), and the tunnel page warns about the origin.
    let (_, v) = call_cf(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "127.0.0.1:40000").await;
    assert_eq!(v["your_ip"], "198.51.100.1", "X-Forwarded-For of a trusted proxy, not CF-Connecting-IP: {v}");
    assert_eq!(v["via_relay"], true);
    let (_, i) = call(&t, "GET", "/api/remote/cloudflare", Some(&t.admin), None, None).await;
    assert_eq!(i["origin_misrouted"], true, "{i}");
    // From a LAN peer the header is never trusted for the IP (and only makes it stricter).
    let (_, v) = call_origin(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), Some("203.0.113.7"), "192.168.1.20:40000").await;
    assert_eq!(v["your_ip"], "192.168.1.20", "{v}");
    assert_eq!(v["via_relay"], true);
    let (_, v) = call_cf(&t, "GET", "/api/auth/trusted_networks", Some(&t.admin), None, "192.168.1.20:40000").await;
    assert_eq!(v["via_relay"], false);
    t.state.remote.cloudflare.stop();
}

/// The real origin listener on 127.0.0.1 (as main.rs runs it): cloudflared's header is trusted there only.
#[tokio::test]
async fn origin_listener_serves_the_hub() {
    let t = setup();
    enable(&t).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    t.state.remote.cloudflare.set_origin_port(addr.port());
    tokio::spawn(crate::remote::cloudflare::serve_origin(l, t.app.clone(), std::future::pending()));
    let r: Value = reqwest::Client::new()
        .get(format!("http://{addr}/api/auth/trusted_networks"))
        .bearer_auth(&t.admin)
        .header("cf-connecting-ip", "203.0.113.9")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["your_ip"], "203.0.113.9", "{r}");
    let (_, i) = call(&t, "GET", "/api/remote/cloudflare", Some(&t.admin), None, None).await;
    assert_eq!(i["origin_url"], format!("http://localhost:{}", addr.port()), "{i}");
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
    let other =
        crate::testkit::serve_url(axum::Router::new().route("/api/health", axum::routing::get(|| async { axum::Json(json!({ "status": "ok" })) }))).await;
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
