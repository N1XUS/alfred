//! The owner's browser shell (docs/terminal.md): every refusal, the one-time ticket, what
//! ends a session, and that a flood of output stays bounded. Shells here are real
//! (`/bin/sh` in an empty directory); connections stay on 127.0.0.1.

use super::*;
use crate::auth::audit::Query as AuditQuery;
use crate::auth::{totp, Role};
use crate::terminal::{Limits, Terminal};
use futures::{SinkExt as _, StreamExt as _};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest as _, Message};

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const PW: &str = "password123";
const HOST: &str = "192.168.1.2:8123";
const PEER: &str = "192.168.1.40:5000";
const POSTS: [&str; 2] = ["/api/terminal/enable", "/api/terminal/ticket"];

/// A hub whose owner is `admin`, with these limits.
fn hub_with(limits: Limits, allowed: bool, edit: impl FnOnce(&mut App)) -> T {
    let t = setup();
    make_owner(&t);
    let s = &t.state;
    let terminal = Terminal::with(s.hub.storage.clone(), allowed, t._dir.path().canonicalize().unwrap(), Some("/bin/sh".into()), limits);
    let mut app = App {
        hub: s.hub.clone(),
        engine: s.engine.clone(),
        integrations: s.integrations.clone(),
        plugins: s.plugins.clone(),
        store: s.store.clone(),
        ai: s.ai.clone(),
        auth: s.auth.clone(),
        remote: s.remote.clone(),
        cfg: s.cfg.clone(),
        discovery: s.discovery.clone(),
        flows: s.flows.clone(),
        terminal,
    };
    edit(&mut app);
    let state = AppState(Arc::new(app));
    T { app: router(state.clone()), state, ..t }
}

fn hub() -> T {
    hub_with(Limits::default(), true, |_| {})
}

fn owner(t: &T) -> crate::auth::User {
    t.state.auth.owner().unwrap()
}

/// A hub with the terminal already turned on.
fn hub_on(limits: Limits) -> T {
    let t = hub_with(limits, true, |_| {});
    t.state.terminal.enable(&owner(&t).id).unwrap();
    t
}

/// A request as the hub's own page on the home network sends it; `edit` spoils it.
async fn send(t: &T, method: &str, uri: &str, token: &str, body: Value, edit: impl FnOnce(&mut Request<Body>)) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", HOST)
        .header("origin", format!("http://{HOST}"))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo(PEER.parse::<SocketAddr>().unwrap()));
    edit(&mut req);
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn post(t: &T, uri: &str, token: &str, body: Value) -> (StatusCode, Value) {
    send(t, "POST", uri, token, body, |_| {}).await
}

/// The WebSocket handshake as the hub's own page sends it. Good ones end in 426: there is
/// no real connection to upgrade in these tests.
async fn handshake(t: &T, uri: &str, edit: impl FnOnce(&mut Request<Body>)) -> (StatusCode, Value) {
    send(t, "GET", uri, "", Value::Null, |r| {
        let h = r.headers_mut();
        h.remove("authorization");
        h.insert("connection", "upgrade".parse().unwrap());
        h.insert("upgrade", "websocket".parse().unwrap());
        h.insert("sec-websocket-version", "13".parse().unwrap());
        h.insert("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==".parse().unwrap());
        edit(r)
    })
    .await
}

fn key(v: &Value) -> &str {
    v["i18n"]["message"].as_str().unwrap_or_default()
}

fn audit(t: &T) -> Vec<crate::auth::AccessEntry> {
    t.state.auth.audit.list(&AuditQuery { kind: Some("terminal".into()), limit: Some(200), ..Default::default() }).0
}

fn logged(t: &T, outcome: &str, action: &str, reason: &str) -> bool {
    audit(t).iter().any(|e| {
        e.outcome.as_str() == outcome && e.action.as_deref() == Some(action) && e.reason.as_deref().unwrap_or_default().contains(reason) && e.ip.is_some()
    })
}

// ------------------------------------------------------------------ live sessions

struct Live {
    addr: SocketAddr,
}

async fn serve(t: &T) -> Live {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = t.app.clone();
    tokio::spawn(async move { axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    Live { addr }
}

impl Live {
    async fn connect(&self) -> Ws {
        let mut req = format!("ws://{}/api/terminal/ws", self.addr).into_client_request().unwrap();
        req.headers_mut().insert("origin", format!("http://{}", self.addr).parse().unwrap());
        tokio_tungstenite::connect_async(req).await.unwrap().0
    }

    async fn hello(&self, token: &str, ticket: &str) -> Ws {
        let mut ws = self.connect().await;
        let m = json!({ "type": "open", "access_token": token, "ticket": ticket, "cols": 90, "rows": 25 });
        ws.send(Message::Text(m.to_string().into())).await.unwrap();
        ws
    }

    /// An open shell.
    async fn open(&self, t: &T) -> Ws {
        let ticket = new_ticket(t).await;
        let mut ws = self.hello(&t.admin, &ticket).await;
        assert_eq!(control(&mut ws).await["type"], "ready");
        ws
    }
}

async fn new_ticket(t: &T) -> String {
    let (st, v) = post(t, "/api/terminal/ticket", &t.admin, json!({ "password": PW })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["ticket"].as_str().unwrap().to_owned()
}

async fn next(ws: &mut Ws) -> Option<Message> {
    tokio::time::timeout(Duration::from_secs(15), ws.next()).await.expect("the hub went silent")?.ok()
}

/// The next control message (output is skipped); null once closed.
async fn control(ws: &mut Ws) -> Value {
    let started = Instant::now();
    while let Some(m) = next(ws).await {
        assert!(started.elapsed() < Duration::from_secs(20), "only output, no control message");
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
    Value::Null
}

async fn type_in(ws: &mut Ws, s: &str) {
    ws.send(Message::Binary(s.as_bytes().to_vec().into())).await.unwrap();
}

async fn ack(ws: &mut Ws, n: usize) {
    ws.send(Message::Text(json!({ "type": "ack", "bytes": n }).to_string().into())).await.unwrap();
}

/// Output (acknowledged) up to and including `until`.
async fn read_until(ws: &mut Ws, until: &str) -> String {
    let mut out = String::new();
    let started = Instant::now();
    while !out.contains(until) {
        assert!(started.elapsed() < Duration::from_secs(20), "no {until:?}: {out:?}");
        match next(ws).await {
            Some(Message::Binary(b)) => {
                ack(ws, b.len()).await;
                out.push_str(&String::from_utf8_lossy(&b));
            }
            Some(Message::Ping(_) | Message::Pong(_)) => {}
            m => panic!("{m:?} before {until:?}: {out}"),
        }
    }
    out
}

/// Start a background job and return (shell pid, job pid).
async fn pids(ws: &mut Ws) -> (i32, i32) {
    // Split so that the echoed command line does not match.
    type_in(ws, "sleep 900 & j=$!\necho \"p\"id=$$,$j,\n").await;
    let out = read_until(ws, "pid=").await + &read_rest(ws).await;
    let nums: Vec<i32> = out.rsplit_once("pid=").unwrap().1.split(',').take(2).map(|n| n.trim().parse().unwrap()).collect();
    assert!(alive(nums[0]) && alive(nums[1]), "{out}");
    (nums[0], nums[1])
}

async fn read_rest(ws: &mut Ws) -> String {
    type_in(ws, "echo do\"\"ne\n").await;
    read_until(ws, "done").await
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Shell and job are gone (the hub reaped the shell; init reaps the job a moment later).
async fn assert_gone(t: &T, (shell, job): (i32, i32), why: &str) {
    let until = Instant::now() + Duration::from_secs(8);
    while alive(shell) || alive(job) || t.state.terminal.active().is_some() {
        assert!(Instant::now() < until, "{why}: shell {} job {} active {:?}", alive(shell), alive(job), t.state.terminal.active());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ------------------------------------------------------------------ turning it on

#[tokio::test]
async fn off_by_default_and_only_a_fresh_password_turns_it_on() {
    let t = hub();
    let (st, v) = send(&t, "GET", "/api/terminal", &t.admin, Value::Null, |_| {}).await;
    assert_eq!((st, &v["enabled"], &v["blocked"]), (StatusCode::OK, &json!(false), &Value::Null), "{v}");
    assert_eq!((&v["idle_secs"], &v["max_secs"]), (&json!(600), &json!(3600)));
    let (st, v) = post(&t, "/api/terminal/ticket", &t.admin, json!({ "password": PW })).await;
    assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.disabled"), "{v}");

    // A step-up a moment ago is not a fresh entry.
    let (st, _) = post(&t, "/api/auth/step_up", &t.admin, json!({ "password": PW })).await;
    assert_eq!(st, StatusCode::OK);
    for body in [json!({}), json!({ "password": "" })] {
        let (st, v) = post(&t, "/api/terminal/enable", &t.admin, body).await;
        assert_eq!((st, key(&v)), (StatusCode::BAD_REQUEST, "terminal.error.incomplete"), "{v}");
    }
    let (st, v) = post(&t, "/api/terminal/enable", &t.admin, json!({ "password": "wrong-password" })).await;
    assert_eq!((st, key(&v)), (StatusCode::BAD_REQUEST, "terminal.error.mismatch"), "{v}");
    assert!(!t.state.terminal.enabled_for(&owner(&t).id));
    let (st, v) = post(&t, "/api/terminal/enable", &t.admin, json!({ "password": PW })).await;
    assert_eq!((st, &v["enabled"]), (StatusCode::OK, &json!(true)), "{v}");

    // Every opening asks again.
    let (st, v) = post(&t, "/api/terminal/ticket", &t.admin, json!({})).await;
    assert_eq!((st, key(&v)), (StatusCode::BAD_REQUEST, "terminal.error.incomplete"), "{v}");
    new_ticket(&t).await;
    let (st, v) = post(&t, "/api/terminal/disable", &t.admin, json!({})).await;
    assert_eq!((st, &v["enabled"]), (StatusCode::OK, &json!(false)), "{v}");
    for (outcome, action, reason) in [("ok", "enable", ""), ("ok", "disable", ""), ("failed", "enable", "wrong password"), ("denied", "open", "turned off")] {
        assert!(logged(&t, outcome, action, reason), "{outcome} {action}: {:?}", audit(&t));
    }
    assert!(audit(&t).iter().all(|e| e.user_id.as_deref() == Some(owner(&t).id.as_str()) && e.ip.as_deref() == Some("192.168.1.40")));
}

#[tokio::test]
async fn second_factor_is_needed_too_and_wrong_codes_are_throttled() {
    let t = hub();
    let o = owner(&t);
    let (secret, _) = t.state.auth.mfa_setup(&o.id).unwrap();
    let code = || format!("{:06}", totp::code_at(&totp::base32_decode(&secret).unwrap(), totp::step_of(chrono::Utc::now().timestamp() as u64)));
    let recovery = t.state.auth.mfa_enable(&o.id, &code()).unwrap();
    // Enrolling used up this code; let the next check accept it again.
    let again = || {
        let mut u = owner(&t);
        u.totp.as_mut().unwrap().last_step = 0;
        t.state.auth.save_user(&u).unwrap();
    };
    again();
    let (_, v) = send(&t, "GET", "/api/terminal", &t.admin, Value::Null, |_| {}).await;
    assert_eq!(v["code_required"], true);
    let (st, v) = post(&t, "/api/terminal/enable", &t.admin, json!({ "password": PW })).await;
    assert_eq!((st, key(&v)), (StatusCode::BAD_REQUEST, "terminal.error.incomplete"), "password alone: {v}");
    let (st, v) = post(&t, "/api/terminal/enable", &t.admin, json!({ "code": code() })).await;
    assert_eq!((st, key(&v)), (StatusCode::BAD_REQUEST, "terminal.error.incomplete"), "code alone: {v}");
    let (st, _) = post(&t, "/api/terminal/enable", &t.admin, json!({ "password": PW, "code": recovery[0] })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "recovery codes are for signing in");
    let used = code();
    let (st, v) = post(&t, "/api/terminal/enable", &t.admin, json!({ "password": PW, "code": used })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = post(&t, "/api/terminal/ticket", &t.admin, json!({ "password": PW, "code": used })).await;
    assert_eq!((st, key(&v)), (StatusCode::BAD_REQUEST, "terminal.error.mismatch"), "a code works once: {v}");

    // The right password does not reset the counter for wrong codes.
    again();
    let mut last = StatusCode::OK;
    for _ in 0..6 {
        last = post(&t, "/api/terminal/ticket", &t.admin, json!({ "password": PW, "code": "000000" })).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    let (st, v) = post(&t, "/api/terminal/ticket", &t.admin, json!({ "password": PW, "code": code() })).await;
    assert_eq!((st, key(&v)), (StatusCode::TOO_MANY_REQUESTS, "terminal.error.throttled"), "{v}");
    // One budget with the other password prompts.
    let (st, _) = post(&t, "/api/auth/step_up", &t.admin, json!({ "password": PW })).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn configuration_rules_it_out_whatever_was_stored() {
    let t = hub_with(Limits::default(), false, |_| {});
    t.state.terminal.enable(&owner(&t).id).unwrap();
    let (_, v) = send(&t, "GET", "/api/terminal", &t.admin, Value::Null, |_| {}).await;
    assert_eq!((&v["enabled"], &v["blocked"]), (&json!(false), &json!("config")), "{v}");
    for uri in POSTS {
        let (st, v) = post(&t, uri, &t.admin, json!({ "password": PW })).await;
        assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.config"), "{uri}: {v}");
    }
    let (st, v) = handshake(&t, "/api/terminal/ws", |_| {}).await;
    assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.config"), "{v}");
}

#[tokio::test]
async fn a_new_owner_starts_with_it_off() {
    let t = hub_on(Limits::default());
    let old = owner(&t);
    let new = t.state.auth.create_user("eve", PW, "Eve", true).unwrap();
    t.state.auth.transfer_ownership(&old, &new.id).unwrap();
    assert!(!t.state.terminal.enabled_for(&new.id));
    let tok = t.state.auth.issue(&new.id, "t", TokenKind::Session).unwrap();
    let (st, v) = post(&t, "/api/terminal/ticket", &tok, json!({ "password": PW })).await;
    assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.disabled"), "{v}");
}

// ------------------------------------------------------------------ who

#[tokio::test]
async fn only_the_owners_own_browser_session_gets_in() {
    let t = hub_on(Limits::default());
    let live = serve(&t).await;
    let auth = &t.state.auth;
    let own = owner(&t);
    let admin = auth.create_user("ann", PW, "Ann", true).unwrap();
    let mut guest = auth.create_user("gus", PW, "Gus", false).unwrap();
    guest.role = Role::Guest;
    guest.expires_at = Some(chrono::Utc::now() + chrono::Duration::days(1));
    auth.save_user(&guest).unwrap();
    let grant = crate::auth::TokenGrant { scope: "admin".into(), allow_sensitive: true, ..Default::default() };
    let soon = Some(chrono::Utc::now() + chrono::Duration::hours(1));
    let tokens = [
        ("member", "owner", t.user.clone()),
        ("admin", "owner", auth.issue(&admin.id, "t", TokenKind::Session).unwrap()),
        ("guest", "owner", auth.issue(&guest.id, "t", TokenKind::Session).unwrap()),
        ("long-lived", "session", auth.issue(&own.id, "script", TokenKind::LongLived).unwrap()),
        ("phone", "session", auth.issue(&own.id, "phone", TokenKind::Mobile).unwrap()),
        ("mcp", "session", auth.issue_with(&own.id, "mcp", TokenKind::LongLived, Some(grant.clone()), None).unwrap().0),
        ("oauth", "session", auth.issue_with(&own.id, "oauth", TokenKind::OauthAccess, Some(grant), soon).unwrap().0),
    ];
    for (who, code, token) in &tokens {
        for uri in ["/api/terminal/enable", "/api/terminal/ticket", "/api/terminal/disable"] {
            let (st, v) = post(&t, uri, token, json!({ "password": PW })).await;
            assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, format!("terminal.error.{code}").as_str()), "{who} {uri}: {v}");
        }
        // Reading the status is for the owner; assistants and apps with a grant get nothing.
        let (st, _) = send(&t, "GET", "/api/terminal", token, Value::Null, |_| {}).await;
        assert_eq!(st == StatusCode::OK, ["long-lived", "phone"].contains(who), "{who}");
        let (st, _) = send(&t, "DELETE", "/api/terminal/session", token, Value::Null, |_| {}).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{who}");
        // Even with a good ticket of the owner, which this spends.
        let ticket = new_ticket(&t).await;
        let mut ws = live.hello(token, &ticket).await;
        let v = control(&mut ws).await;
        assert_eq!((&v["reason"], key(&v)), (&json!("refused"), format!("terminal.error.{code}").as_str()), "{who}: {v}");
        assert!(t.state.terminal.active().is_none());
    }
    assert!(t.state.terminal.enabled_for(&own.id), "nobody turned it off either");
    let log = audit(&t);
    for u in [&admin.id, &guest.id, &own.id] {
        assert!(log.iter().any(|e| e.user_id.as_ref() == Some(u) && e.outcome.as_str() == "denied" && e.ip.is_some()), "{log:?}");
    }
    let (st, _) = post(&t, "/api/terminal/ticket", "nonsense-token-nonsense-token-nonsense", json!({ "password": PW })).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn no_service_or_tool_offers_it() {
    let t = hub_on(Limits::default());
    for d in t.state.hub.describe_services() {
        let s = json!(d).to_string().to_lowercase();
        assert!(!s.contains("\"domain\":\"terminal\"") && !s.contains("\"shell\""), "{s}");
    }
    for (name, _, desc, _) in crate::ai::tools::Toolbox::catalog() {
        assert!(!name.contains("terminal") && !name.contains("shell") && !desc.to_lowercase().contains("terminal"), "{name}: {desc}");
    }
}

// ------------------------------------------------------------------ from where

#[tokio::test]
async fn only_direct_requests_from_the_home_network() {
    let t = hub_on(Limits::default());
    let header = |k: &'static str, v: &'static str| {
        move |r: &mut Request<Body>| {
            r.headers_mut().insert(k, v.parse().unwrap());
        }
    };
    type Edit = Box<dyn Fn(&mut Request<Body>)>;
    let peer = |p: &'static str| -> Edit {
        Box::new(move |r| {
            r.extensions_mut().insert(ConnectInfo(p.parse::<SocketAddr>().unwrap()));
        })
    };
    let host = |h: &'static str| -> Edit {
        Box::new(move |r| {
            r.headers_mut().insert("host", h.parse().unwrap());
            r.headers_mut().insert("origin", format!("http://{h}").parse().unwrap());
        })
    };
    let bad: Vec<(&str, Edit)> = vec![
        (
            "tunnel port",
            Box::new(|r| {
                r.extensions_mut().insert(crate::remote::cloudflare::TunnelOrigin);
            }),
        ),
        ("relay", Box::new(header(alfred_tunnel::proto::VIA_HEADER, "relay"))),
        ("cloudflare", Box::new(header("cf-connecting-ip", "192.168.1.9"))),
        ("cloudflare ray", Box::new(header("cf-ray", "1"))),
        ("x-forwarded-for", Box::new(header("x-forwarded-for", "192.168.1.9"))),
        ("x-forwarded-proto", Box::new(header("x-forwarded-proto", "https"))),
        ("forwarded", Box::new(header("forwarded", "for=192.168.1.9"))),
        ("x-real-ip", Box::new(header("x-real-ip", "192.168.1.9"))),
        ("via", Box::new(header("via", "1.1 proxy"))),
        ("public address", peer("203.0.113.7:5000")),
        ("public ipv6", peer("[2001:db8::1]:5000")),
        ("shared address space", peer("100.64.0.9:5000")),
        ("link-local", peer("169.254.1.1:5000")),
        (
            "unknown address",
            Box::new(|r| {
                r.extensions_mut().remove::<ConnectInfo<SocketAddr>>();
            }),
        ),
        ("public name", host("home.example.com")),
        ("public address as host", host("203.0.113.7:8123")),
        ("no host", Box::new(|r| drop(r.headers_mut().remove("host")))),
        (
            "two hosts",
            Box::new(|r| {
                r.headers_mut().append("host", HOST.parse().unwrap());
            }),
        ),
    ];
    for (what, edit) in &bad {
        for uri in POSTS {
            let (st, v) = send(&t, "POST", uri, &t.admin, json!({ "password": PW }), edit).await;
            assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.away"), "{what} {uri}: {v}");
        }
        let (st, v) = handshake(&t, "/api/terminal/ws", edit).await;
        assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.away"), "{what}: {v}");
        let (st, v) = send(&t, "GET", "/api/terminal", &t.admin, Value::Null, edit).await;
        assert_eq!((st, &v["blocked"]), (StatusCode::OK, &json!("away")), "{what}: {v}");
    }
    // The real tunnel listener, with nothing in the headers.
    let origin = T {
        app: crate::remote::cloudflare::origin_app(t.app.clone()),
        state: t.state.clone(),
        admin: t.admin.clone(),
        user: t.user.clone(),
        _dir: tempfile::tempdir().unwrap(),
    };
    let (st, v) = post(&origin, "/api/terminal/ticket", &t.admin, json!({ "password": PW })).await;
    assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.away"), "{v}");
    let (st, _) = handshake(&origin, "/api/terminal/ws", |_| {}).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Turning it off works from anywhere.
    let (st, v) = send(&t, "POST", "/api/terminal/disable", &t.admin, json!({}), header("cf-connecting-ip", "203.0.113.7")).await;
    assert_eq!((st, &v["enabled"]), (StatusCode::OK, &json!(false)), "{v}");

    // Fine: home addresses and names.
    t.state.terminal.enable(&owner(&t).id).unwrap();
    for good in [
        peer("127.0.0.1:5000"),
        peer("[::1]:5000"),
        peer("10.0.0.5:5000"),
        peer("[fd00::5]:5000"),
        peer("[::ffff:192.168.1.4]:5000"),
        host("alfred.local:8123"),
        host("hub"),
        host("[fd00::2]:8123"),
    ] {
        let (st, v) = send(&t, "POST", "/api/terminal/ticket", &t.admin, json!({ "password": PW }), &good).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let (st, _) = handshake(&t, "/api/terminal/ws", &good).await;
        assert_eq!(st, StatusCode::UPGRADE_REQUIRED);
    }
    for (why, ip) in [("tunnel port", "192.168.1.40"), ("remote access", "127.0.0.1"), ("proxy", "192.168.1.40"), ("not a home network address", "203.0.113.7")]
    {
        assert!(
            audit(&t).iter().any(|e| e.reason.as_deref().unwrap_or("").contains(why) && (ip == "127.0.0.1" || e.ip.as_deref() == Some(ip))),
            "{why}: {:?}",
            audit(&t)
        );
    }
}

#[tokio::test]
async fn a_known_proxy_on_the_network_is_not_the_person() {
    let t = hub_with(Limits::default(), true, |a| a.cfg.http.trusted_proxies.push("192.168.1.40".into()));
    let (st, v) = post(&t, "/api/terminal/enable", &t.admin, json!({ "password": PW })).await;
    assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.away"), "{v}");
}

#[tokio::test]
async fn only_the_hubs_own_page_may_ask() {
    // An extra CORS origin is trusted for the API, not for this.
    let t = hub_with(Limits::default(), true, |a| a.cfg.http.cors_origins.push("http://ui.lan".into()));
    t.state.terminal.enable(&owner(&t).id).unwrap();
    for origin in [
        "http://ui.lan",
        "https://evil.example",
        "null",
        "http://192.168.1.2",
        "http://192.168.1.2:9999",
        "https://192.168.1.2:8123",
        "http://192.168.1.2:8123.evil.example",
        "file://",
        "",
        "-",
    ] {
        let set = |r: &mut Request<Body>| match origin {
            "-" => drop(r.headers_mut().remove("origin")),
            o => drop(r.headers_mut().insert("origin", o.parse().unwrap())),
        };
        let (st, v) = handshake(&t, "/api/terminal/ws", set).await;
        assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.origin"), "{origin}: {v}");
        for uri in POSTS {
            let (st, v) = send(&t, "POST", uri, &t.admin, json!({ "password": PW }), set).await;
            assert_eq!((st, key(&v)), (StatusCode::FORBIDDEN, "terminal.error.origin"), "{origin} {uri}: {v}");
        }
    }
    // Over the hub's own HTTPS the page is https.
    let tls = |r: &mut Request<Body>| {
        r.extensions_mut().insert(ConnectInfo(crate::tls::TlsPeer(PEER.parse().unwrap())));
        r.headers_mut().insert("origin", format!("https://{HOST}").parse().unwrap());
    };
    assert_eq!(handshake(&t, "/api/terminal/ws", tls).await.0, StatusCode::UPGRADE_REQUIRED);
    assert!(logged(&t, "denied", "open", "another page"));
}

// ------------------------------------------------------------------ tickets

#[tokio::test]
async fn a_ticket_works_once_soon_and_for_its_own_session() {
    let t = hub_on(Limits { ticket: Duration::from_millis(1500), hello: Duration::from_millis(500), ..Default::default() });
    let live = serve(&t).await;
    let refused = |v: Value, what: &str| assert_eq!((&v["reason"], key(&v)), (&json!("refused"), "terminal.error.ticket"), "{what}: {v}");

    let ticket = new_ticket(&t).await;
    let mut ws = live.hello(&t.admin, &ticket).await;
    assert_eq!(control(&mut ws).await["type"], "ready");
    ws.close(None).await.unwrap();
    while t.state.terminal.active().is_some() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    refused(control(&mut live.hello(&t.admin, &ticket).await).await, "used");

    // Another sign-in of the same owner; the attempt spends it.
    let other = t.state.auth.issue(&owner(&t).id, "t", TokenKind::Session).unwrap();
    let ticket = new_ticket(&t).await;
    refused(control(&mut live.hello(&other, &ticket).await).await, "another session");
    refused(control(&mut live.hello(&t.admin, &ticket).await).await, "spent by it");

    let ticket = new_ticket(&t).await;
    tokio::time::sleep(Duration::from_millis(1600)).await;
    refused(control(&mut live.hello(&t.admin, &ticket).await).await, "expired");

    let old = new_ticket(&t).await;
    let _new = new_ticket(&t).await;
    refused(control(&mut live.hello(&t.admin, &old).await).await, "replaced");
    refused(control(&mut live.hello(&t.admin, "guess").await).await, "made up");

    // Turned off and on again meanwhile.
    let ticket = new_ticket(&t).await;
    t.state.terminal.disable().unwrap();
    t.state.terminal.enable(&owner(&t).id).unwrap();
    refused(control(&mut live.hello(&t.admin, &ticket).await).await, "turned off meanwhile");

    // The password changed meanwhile (this sign-in stays).
    let ticket = new_ticket(&t).await;
    t.state.auth.set_password_keep(&owner(&t).id, "another-password", Some(&t.admin)).unwrap();
    refused(control(&mut live.hello(&t.admin, &ticket).await).await, "password changed");

    // Nothing, or something else, as the first message.
    let mut ws = live.connect().await;
    refused(control(&mut ws).await, "silent");
    let mut ws = live.connect().await;
    type_in(&mut ws, "id\n").await;
    refused(control(&mut ws).await, "typing first");
    assert!(logged(&t, "denied", "open", "ticket"));
    assert!(t.state.terminal.active().is_none());
}

#[tokio::test]
async fn secrets_in_the_address_are_refused() {
    let t = hub_on(Limits::default());
    let ticket = new_ticket(&t).await;
    for q in [format!("ticket={ticket}"), format!("access_token={}", t.admin), "x".into()] {
        let (st, _) = handshake(&t, &format!("/api/terminal/ws?{q}"), |_| {}).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let req = Request::builder().uri(format!("/api/terminal?access_token={}", t.admin)).body(Body::empty()).unwrap();
    assert_eq!(t.app.clone().oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

// ------------------------------------------------------------------ sessions

#[tokio::test]
async fn a_session_works_is_single_and_leaves_only_a_trace_of_itself() {
    let t = hub_on(Limits::default());
    let live = serve(&t).await;
    let mut ws = live.open(&t).await;
    assert_eq!(t.state.terminal.active().unwrap().ip, "127.0.0.1");

    type_in(&mut ws, "stty size; echo HO\"\"ME=$HOME; env | grep -c CARGO; echo s3cret-typed\n").await;
    let out = read_until(&mut ws, "HOME=").await + &read_rest(&mut ws).await;
    assert!(out.contains("25 90"), "{out}");
    assert!(out.contains(t._dir.path().canonicalize().unwrap().to_str().unwrap()), "{out}");
    assert!(out.lines().any(|l| l.trim() == "0"), "no CARGO variables: {out}");
    ws.send(Message::Text(json!({ "type": "resize", "cols": 120, "rows": 41 }).to_string().into())).await.unwrap();
    type_in(&mut ws, "stty size\n").await;
    read_until(&mut ws, "41 120").await;

    // One at a time.
    let (st, v) = post(&t, "/api/terminal/ticket", &t.admin, json!({ "password": PW })).await;
    assert_eq!((st, key(&v)), (StatusCode::CONFLICT, "terminal.error.busy"), "{v}");
    let ticket = t.state.terminal.issue(&owner(&t), &t.admin);
    let v = control(&mut live.hello(&t.admin, &ticket).await).await;
    assert_eq!(key(&v), "terminal.error.busy", "{v}");

    // The owner is told.
    let o = owner(&t);
    let note = t.state.hub.notifications.list().into_iter().find(|n| n.notification_id == "terminal_opened").expect("notification");
    assert_eq!(note.audience, crate::core::notifications::Audience::Users(vec![o.id.clone()]));
    assert!(note.message.contains("127.0.0.1"), "{note:?}");

    type_in(&mut ws, "exit\n").await;
    assert_eq!(control(&mut ws).await, json!({ "type": "exit", "reason": "exited" }));
    assert!(t.state.terminal.active().is_none());

    let log = audit(&t);
    for (action, outcome) in [("open", "ok"), ("close", "ok"), ("open", "denied")] {
        let e = log.iter().find(|e| e.action.as_deref() == Some(action) && e.outcome.as_str() == outcome).expect(action);
        assert_eq!((e.user_id.as_ref(), e.ip.is_some()), (Some(&o.id), true), "{e:?}");
    }
    let all = serde_json::to_string(&t.state.auth.audit.list(&AuditQuery { limit: Some(200), ..Default::default() }).0).unwrap();
    for secret in ["s3cret", "stty", PW, &t.admin, &ticket] {
        assert!(!all.contains(secret), "{secret} in the log");
    }
}

#[tokio::test]
async fn whatever_ends_the_session_kills_every_process() {
    let t = hub_on(Limits::default());
    let live = serve(&t).await;
    let auth = t.state.auth.clone();
    let id = owner(&t).id;

    // Closed tab, and a connection that just breaks.
    let mut ws = live.open(&t).await;
    let p = pids(&mut ws).await;
    ws.close(None).await.unwrap();
    assert_gone(&t, p, "closed").await;
    let mut ws = live.open(&t).await;
    let p = pids(&mut ws).await;
    drop(ws);
    assert_gone(&t, p, "dropped").await;

    // From another window.
    let mut ws = live.open(&t).await;
    let p = pids(&mut ws).await;
    let (st, v) = send(&t, "DELETE", "/api/terminal/session", &t.admin, Value::Null, |_| {}).await;
    assert_eq!((st, &v["ended"]), (StatusCode::OK, &json!(true)));
    assert_eq!(control(&mut ws).await["reason"], "closed");
    assert_gone(&t, p, "ended").await;

    // Turned off.
    let mut ws = live.open(&t).await;
    let p = pids(&mut ws).await;
    let (st, _) = post(&t, "/api/terminal/disable", &t.admin, json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(control(&mut ws).await["reason"], "disabled");
    assert_gone(&t, p, "disabled").await;
    t.state.terminal.enable(&id).unwrap();

    // Password changed through the API: the sign-in that did it stays, the shell does not.
    let mut ws = live.open(&t).await;
    let p = pids(&mut ws).await;
    let (st, v) = post(&t, "/api/auth/password", &t.admin, json!({ "password": "new-password-1", "current_password": PW })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(control(&mut ws).await["reason"], "signed_out");
    assert_gone(&t, p, "password").await;
    assert!(auth.owner_session(&t.admin).is_some());
    auth.set_password_keep(&id, PW, Some(&t.admin)).unwrap();

    // Signed out / revoked, each with a sign-in of its own.
    type End = fn(&T, &str);
    let ends: [(&str, End); 4] = [
        ("sign-out", |t, tok| t.state.auth.revoke_raw(tok).unwrap()),
        ("revoked", |t, tok| assert!(t.state.auth.revoke_id(&t.state.auth.token_info(tok).unwrap().id).unwrap())),
        ("sign out everywhere", |t, _| assert!(t.state.auth.revoke_all(&owner(t).id, Some(&t.admin)).unwrap() > 0)),
        ("no longer the owner", |t, _| {
            let next = t.state.auth.create_user("eve", PW, "Eve", true).unwrap();
            drop(t.state.auth.transfer_ownership(&owner(t), &next.id).unwrap());
        }),
    ];
    for (what, end) in ends {
        let tok = auth.issue(&id, "t", TokenKind::Session).unwrap();
        let (_, v) = post(&t, "/api/terminal/ticket", &tok, json!({ "password": PW })).await;
        let mut ws = live.hello(&tok, v["ticket"].as_str().unwrap()).await;
        assert_eq!(control(&mut ws).await["type"], "ready");
        let p = pids(&mut ws).await;
        let at = Instant::now();
        end(&t, &tok);
        assert_eq!(control(&mut ws).await["reason"], "signed_out", "{what}");
        assert!(at.elapsed() < Duration::from_secs(3), "{what}: at once, not at the next check");
        assert_gone(&t, p, what).await;
    }
}

/// Closing a connection with unread data in it resets it, and a reset can overtake the last
/// message: the browser then shows a broken connection instead of the reason.
#[tokio::test]
async fn the_hub_hangs_up_only_after_the_browser_heard_the_reason() {
    let t = hub_on(Limits::default());
    let live = serve(&t).await;
    let still_talking = |mut ws: Ws| async move {
        for i in 0..6 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let m = json!({ "type": "ack", "bytes": 1 }).to_string();
            assert!(ws.send(Message::Text(m.into())).await.is_ok(), "hung up on message {i}");
        }
        let at = Instant::now();
        while next(&mut ws).await.is_some() {}
        assert!(at.elapsed() < Duration::from_secs(1), "gone as soon as the browser closes too");
    };
    let mut ws = live.open(&t).await;
    let (st, _) = send(&t, "DELETE", "/api/terminal/session", &t.admin, Value::Null, |_| {}).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(control(&mut ws).await["reason"], "closed");
    still_talking(ws).await;
    // Refused at the door.
    let mut ws = live.hello(&t.admin, "no such ticket").await;
    assert_eq!(control(&mut ws).await["reason"], "refused");
    still_talking(ws).await;
}

#[tokio::test]
async fn hub_shutdown_waits_until_the_shell_is_gone() {
    let t = hub_on(Limits::default());
    let live = serve(&t).await;
    let mut ws = live.open(&t).await;
    let p = pids(&mut ws).await;
    t.state.terminal.shutdown().await;
    assert!(!alive(p.0), "reaped before shutdown returns");
    assert_eq!(control(&mut ws).await["reason"], "shutdown");
    let ticket = t.state.terminal.issue(&owner(&t), &t.admin);
    assert_eq!(control(&mut live.hello(&t.admin, &ticket).await).await["reason"], "refused", "no new one while stopping");

    // The signal alone ends it too.
    let t = hub_on(Limits::default());
    let mut ws = serve(&t).await.open(&t).await;
    let p = pids(&mut ws).await;
    t.state.hub.trigger_shutdown();
    assert_eq!(control(&mut ws).await["reason"], "shutdown");
    assert_gone(&t, p, "signal").await;
}

#[tokio::test]
async fn idle_and_long_sessions_end() {
    // Output alone does not keep a session open.
    let t = hub_on(Limits { idle: Duration::from_millis(1500), ..Default::default() });
    let mut ws = serve(&t).await.open(&t).await;
    let p = pids(&mut ws).await;
    type_in(&mut ws, "while :; do echo busy; sleep 0.1; done\n").await;
    let at = Instant::now();
    assert_eq!(control(&mut ws).await["reason"], "idle");
    assert!(at.elapsed() >= Duration::from_millis(1400), "{:?}", at.elapsed());
    assert_gone(&t, p, "idle").await;

    // Typing does not extend the longest session.
    let t = hub_on(Limits { max: Duration::from_millis(1500), ..Default::default() });
    let mut ws = serve(&t).await.open(&t).await;
    let p = pids(&mut ws).await;
    type_in(&mut ws, "echo still here\n").await;
    assert_eq!(control(&mut ws).await["reason"], "max_time");
    assert_gone(&t, p, "max").await;
}

#[tokio::test]
async fn a_browser_that_stops_answering_is_gone() {
    let t = hub_on(Limits { ping: Duration::from_millis(200), ..Default::default() });
    let mut ws = serve(&t).await.open(&t).await;
    let p = pids(&mut ws).await;
    // Reading the socket answers pings: this one is fine for longer than three of them.
    let _ = tokio::time::timeout(Duration::from_millis(1000), ws.next()).await;
    read_rest(&mut ws).await;
    assert!(t.state.terminal.active().is_some());
    // Not reading: the connection is open, but nobody is there.
    assert_gone(&t, p, "silent").await;
    drop(ws);
}

#[tokio::test]
async fn a_flood_of_output_stays_bounded() {
    let window = 64 * 1024;
    let t = hub_on(Limits { window, ..Default::default() });
    let live = serve(&t).await;
    let mut ws = live.open(&t).await;
    type_in(&mut ws, "cat /dev/zero\n").await;
    // Read everything the hub sends, but never say it was drawn.
    let mut got = 0;
    while let Ok(m) = tokio::time::timeout(Duration::from_millis(700), ws.next()).await {
        if let Message::Binary(b) = m.unwrap().unwrap() {
            got += b.len();
        }
        assert!(got <= window + 16 * 1024, "{got} bytes without an acknowledgement");
    }
    assert!(got >= window, "{got}");
    // Acknowledging lets it go on.
    ack(&mut ws, got).await;
    assert!(matches!(next(&mut ws).await, Some(Message::Binary(_))));
    // Ctrl-C still gets through, and so does turning it off in mid-flood.
    type_in(&mut ws, "\x03").await;
    ack(&mut ws, usize::MAX).await;
    read_rest(&mut ws).await;
    let p = pids(&mut ws).await;
    type_in(&mut ws, "yes\n").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    t.state.terminal.disable().unwrap();
    assert_gone(&t, p, "flood").await;
}

/// A hub started in the background (`alfred run &` in a script) has Ctrl-C ignored, and ignored
/// signals are inherited: programs in the terminal could then not be interrupted.
#[tokio::test]
async fn signals_the_hub_ignores_work_in_the_shell() {
    // SAFETY: plain call; nothing in the hub or its tests uses SIGQUIT.
    unsafe { libc::signal(libc::SIGQUIT, libc::SIG_IGN) };
    let t = hub_on(Limits::default());
    let mut ws = serve(&t).await.open(&t).await;
    type_in(&mut ws, "/bin/sh -c 'kill -QUIT $$; echo surv\"\"ived'\n").await;
    let out = read_rest(&mut ws).await;
    assert!(!out.contains("survived"), "{out}");
}

#[tokio::test]
async fn unread_input_does_not_pile_up() {
    let t = hub_on(Limits::default());
    let mut ws = serve(&t).await.open(&t).await;
    let p = pids(&mut ws).await;
    type_in(&mut ws, "stty raw -echo; echo ra\"\"w; sleep 500\n").await;
    read_until(&mut ws, "raw").await;
    // Nobody reads it: the hub stops taking it, so the sender gets stuck on the socket.
    let chunk = vec![b'x'; 32 * 1024];
    let mut sent = 0usize;
    while let Ok(r) = tokio::time::timeout(Duration::from_millis(700), ws.send(Message::Binary(chunk.clone().into()))).await {
        r.unwrap();
        sent += chunk.len();
        assert!(sent < 64 * 1024 * 1024, "the hub takes everything");
    }
    t.state.terminal.disable().unwrap();
    assert_gone(&t, p, "stuck input").await;
}
