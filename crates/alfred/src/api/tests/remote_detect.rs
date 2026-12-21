//! Away from home is decided once per request, and anything unclear counts as away:
//! the relay or Cloudflare markers, the tunnel origin listener, a public client address,
//! or forwarded headers the hub cannot vouch for. A home-only account shows the result:
//! its token works at home and is refused from away.

use super::*;

async fn status_with(t: &T, app: axum::Router, token: &str, peer: &str, headers: &[(&str, &str)]) -> StatusCode {
    let mut b = Request::builder().method("GET").uri("/api/auth/me").header("authorization", format!("Bearer {token}"));
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    let _ = t;
    app.oneshot(req).await.unwrap().status()
}

async fn status(t: &T, peer: &str, headers: &[(&str, &str)]) -> StatusCode {
    status_with(t, t.app.clone(), &t.user, peer, headers).await
}

fn home_only_bob(t: &T) {
    let mut b = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    b.local_only = true;
    t.state.auth.save_user(&b).unwrap();
}

#[tokio::test]
async fn home_addresses_count_as_home() {
    let t = setup();
    home_only_bob(&t);
    for peer in ["192.168.1.20:4000", "10.0.0.7:4000", "127.0.0.1:4000", "[fd00::7]:4000", "[fe80::1]:4000"] {
        assert_eq!(status(&t, peer, &[]).await, StatusCode::OK, "{peer}");
    }
}

/// Port forwarding, public IPv6 or a cloud proxy without forwarded headers: the peer
/// itself is on the internet.
#[tokio::test]
async fn a_public_client_address_is_away() {
    let t = setup();
    home_only_bob(&t);
    for peer in ["203.0.113.5:4000", "[2001:db8::5]:4000", "8.8.8.8:4000"] {
        assert_eq!(status(&t, peer, &[]).await, StatusCode::UNAUTHORIZED, "{peer}");
    }
}

/// A reverse proxy on the hub (Caddy, nginx, Tailscale Funnel) forwards the real client:
/// an internet client is away even though the proxy connects from loopback.
#[tokio::test]
async fn a_trusted_proxy_forwarding_an_internet_client_is_away() {
    let t = setup();
    home_only_bob(&t);
    assert_eq!(status(&t, "127.0.0.1:4000", &[("x-forwarded-for", "203.0.113.9")]).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(&t, "127.0.0.1:4000", &[("x-forwarded-for", "203.0.113.9, 192.168.1.30")]).await, StatusCode::OK, "last hop is the client the proxy saw");
    assert_eq!(status(&t, "127.0.0.1:4000", &[("x-forwarded-for", "192.168.1.30")]).await, StatusCode::OK);
    assert_eq!(status(&t, "127.0.0.1:4000", &[("x-real-ip", "203.0.113.9")]).await, StatusCode::UNAUTHORIZED);
    // A forwarded request the hub cannot read the client of: away.
    assert_eq!(status(&t, "127.0.0.1:4000", &[("forwarded", "for=192.168.1.30")]).await, StatusCode::UNAUTHORIZED);
}

/// A proxy on the LAN that is not listed in `http.trusted_proxies` may be forwarding
/// anyone; browsers never send these headers themselves.
#[tokio::test]
async fn forwarded_headers_from_an_unlisted_proxy_are_away() {
    let t = setup();
    home_only_bob(&t);
    assert_eq!(status(&t, "192.168.1.2:4000", &[("x-forwarded-for", "192.168.1.30")]).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(&t, "192.168.1.2:4000", &[("x-real-ip", "192.168.1.30")]).await, StatusCode::UNAUTHORIZED);
}

/// Everything on the tunnel origin listener came through Cloudflare, also when the
/// edge's `CF-Connecting-IP` is missing (a Managed Transform or Worker can remove it).
#[tokio::test]
async fn the_tunnel_origin_listener_is_always_away() {
    let t = setup();
    home_only_bob(&t);
    let origin = crate::remote::cloudflare::origin_app(t.app.clone());
    assert_eq!(status_with(&t, origin.clone(), &t.user, "127.0.0.1:4000", &[]).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status_with(&t, origin, &t.user, "127.0.0.1:4000", &[("cf-connecting-ip", "192.168.1.30")]).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn relay_and_cloudflare_markers_stay_away() {
    let t = setup();
    home_only_bob(&t);
    assert_eq!(status(&t, "127.0.0.1:4000", &[(alfred_tunnel::proto::VIA_HEADER, "relay")]).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(&t, "192.168.1.20:4000", &[("cf-connecting-ip", "192.168.1.20")]).await, StatusCode::UNAUTHORIZED);
}

/// The hub's own marker cannot be sent by a client to look local.
#[tokio::test]
async fn the_internal_marker_cannot_be_forged() {
    let t = setup();
    home_only_bob(&t);
    for v in ["0", "", "home"] {
        assert_eq!(status(&t, "203.0.113.5:4000", &[(crate::api::REMOTE_HEADER, v)]).await, StatusCode::UNAUTHORIZED, "{v:?}");
    }
    // Sent from home it only adds strictness at worst; here it is dropped and recomputed.
    assert_eq!(status(&t, "192.168.1.20:4000", &[(crate::api::REMOTE_HEADER, "1")]).await, StatusCode::OK);
}

/// The admin page that shows "your address / trusted here" reports the same decision.
#[tokio::test]
async fn trusted_networks_view_reports_away() {
    let t = setup();
    let get = |peer: &'static str, h: Vec<(&'static str, &'static str)>| {
        let t = &t;
        async move {
            let mut b = Request::builder().uri("/api/auth/trusted_networks").header("authorization", format!("Bearer {}", t.admin));
            for (k, v) in h {
                b = b.header(k, v);
            }
            let mut req = b.body(Body::empty()).unwrap();
            req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            let res = t.app.clone().oneshot(req).await.unwrap();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    assert_eq!(get("192.168.1.20:4000", vec![]).await["via_relay"], false);
    assert_eq!(get("203.0.113.5:4000", vec![]).await["via_relay"], true);
    assert_eq!(get("127.0.0.1:4000", vec![("x-forwarded-for", "203.0.113.9")]).await["via_relay"], true);
}
