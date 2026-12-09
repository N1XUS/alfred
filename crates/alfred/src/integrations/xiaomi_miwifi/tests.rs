//! Offline tests: hand-written fixtures shaped like MiWiFi answers, and a mock
//! luci server on 127.0.0.1 (never a real router).

use super::luci::*;
use super::*;
use crate::core::Context;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::time::Instant;
use crate::core::storage::Storage;
use crate::integrations::ConfigEntry;
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State as AxState};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use axum::Json;

const FAKE_PASS: &str = "fake-password";
const IPHONE: &str = "02:00:5e:10:00:01";
const GALAXY: &str = "00:00:5e:00:53:02";

fn fx(name: &str) -> Value {
    let s = match name {
        "devicelist" => include_str!("fixtures/devicelist.json"),
        "wifi" => include_str!("fixtures/wifi_connect_devices.json"),
        "wan" => include_str!("fixtures/wan_info.json"),
        "init" => include_str!("fixtures/init_info.json"),
        _ => unreachable!(),
    };
    serde_json::from_str(s).unwrap()
}

// ------------------------------------------------------------------ protocol

#[test]
fn password_hash_matches_reference() {
    // Reference values from Python's hashlib (sha(nonce + sha(password + KEY))).
    let n = nonce("02:00:00:00:00:01", 1_700_000_000, 42);
    assert_eq!(n, "0_02:00:00:00:00:01_1700000000_42");
    assert_eq!(password_hash(Hash::Sha1, &n, FAKE_PASS), "15cd8cb27a8c3bf75a49d14d17f271dd4cb2dc61");
    assert_eq!(password_hash(Hash::Sha256, &n, FAKE_PASS), "350f5aff891b96d692608e6c35d38e1d9a24bf696d9c7b2e840e544ae6164039");
    assert_eq!(nonce("m", 1, 1234), "0_m_1_234");
    assert_eq!(Mode::parse(None), Mode::Auto);
    assert_eq!(Mode::parse(Some("SHA256")), Mode::Fixed(Hash::Sha256));
}

#[test]
fn classifies_answers() {
    assert_eq!(classify(200, &json!({"code": 0})), Ok(()));
    assert_eq!(classify(200, &json!({"code": 401, "msg": "Invalid token"})), Err(LuciError::TokenExpired));
    assert_eq!(classify(200, &json!({"code": 1, "msg": "invalid token"})), Err(LuciError::TokenExpired));
    assert_eq!(classify(403, &Value::Null), Err(LuciError::TokenExpired));
    assert!(matches!(classify(200, &json!({"code": "1523", "msg": "x"})), Err(LuciError::Api { code: 1523, .. })));
    assert!(matches!(classify(200, &json!({})), Err(LuciError::Parse(_))));
    assert!(matches!(classify(502, &json!({"code": 0})), Err(LuciError::Connection(_))));
}

#[test]
fn parses_device_list_and_signals() {
    let mut c = parse_device_list(&fx("devicelist")).unwrap();
    assert_eq!(c.len(), 5, "invalid MAC skipped");
    let ip = &c[0];
    assert_eq!((ip.mac.as_str(), ip.name.as_str(), ip.ip.as_deref(), ip.online, ip.conn), (IPHONE, "Annas-iPhone", Some("192.168.31.20"), true, Conn::Wifi5));
    assert_eq!(ip.connected_s, Some(3600));
    assert_eq!(c[1].name, "Galaxy-S23", "empty name falls back to oname");
    assert!(c[1].online, "string \"1\" accepted");
    assert_eq!(c[2].conn, Conn::Wired);
    assert!(c[3].is_ap);
    assert!(!c[4].online);
    assert_eq!(c[4].ip, None);
    merge_wifi(&mut c, &parse_wifi_clients(&fx("wifi")));
    assert_eq!(c[0].signal, Some(72));
    assert_eq!(c[1].signal, Some(41));
    assert_eq!(c[2].signal, None);
    assert_eq!(parse_wan_up(&fx("wan")), Some(true));
    assert_eq!(parse_wan_up(&json!({"info": {"link": 0}})), Some(false));
    assert_eq!(parse_init_info(&fx("init")).1.as_deref(), Some("RA80"));
    assert!(parse_device_list(&json!({"code": 0})).is_err());
}

#[test]
fn wifi_index_fills_missing_band() {
    let mut c = parse_device_list(&json!({"list": [{"mac": "00:00:5e:00:53:10", "name": "x", "online": 1}]})).unwrap();
    merge_wifi(&mut c, &[("00:00:5e:00:53:10".into(), Some(50), Some(3))]);
    assert_eq!(c[0].conn, Conn::Wifi5Game);
}

#[test]
fn login_gate_limits_failed_attempts() {
    let mut g = LoginGate::new(3, Duration::from_secs(900));
    let t0 = Instant::now();
    for i in 0..3 {
        let t = t0 + Duration::from_secs(10 * i);
        assert!(g.try_attempt(t).is_ok());
        g.failed(t);
    }
    let wait = g.try_attempt(t0 + Duration::from_secs(60)).unwrap_err();
    assert_eq!(wait, Duration::from_secs(840), "until the oldest failure leaves the window");
    assert!(g.try_attempt(t0 + Duration::from_secs(901)).is_ok(), "oldest failure left the window");
    g.failed(t0 + Duration::from_secs(901));
    assert!(g.try_attempt(t0 + Duration::from_secs(905)).is_err());
    g.succeeded();
    assert!(g.try_attempt(t0 + Duration::from_secs(906)).is_ok(), "success resets the budget");
}

#[test]
fn phone_heuristics() {
    let c = parse_device_list(&fx("devicelist")).unwrap();
    let (s, why) = phone_hint(&c[0]);
    assert_eq!(s, 3);
    assert!(why.unwrap().contains("iPhone"));
    assert_eq!(phone_hint(&c[1]).0, 2, "Galaxy by name, global MAC");
    assert_eq!(phone_hint(&c[2]).0, 0, "wired TV");
    assert_eq!(phone_hint(&c[3]).0, 0, "mesh node");
    assert!(is_private_mac(IPHONE));
    assert!(!is_private_mac(GALAXY));
    let tv = Client { mac: "02:00:00:00:00:09".into(), name: "Samsung TV".into(), ip: None, online: true, conn: Conn::Wifi5, signal: None, connected_s: None, is_ap: false, seen_at: None };
    assert_eq!(phone_hint(&tv).0, 0);
}

#[test]
fn track_option_parsing() {
    let v = json!("02:00:5E:10:00:01=Anna, 00-00-5e-00-53-02 , junk");
    assert_eq!(parse_track_option(Some(&v)), vec![(IPHONE.to_owned(), Some("Anna".to_owned())), (GALAXY.to_owned(), None)]);
    assert!(parse_track_option(None).is_empty());
}

#[test]
fn admin_only_services() {
    assert!(crate::api::is_admin_only_service(DOMAIN, "list_clients"));
    assert!(crate::api::is_admin_only_service(DOMAIN, "track"));
}

// ---------------------------------------------------------------- mock router

struct MockState {
    hash: Hash,
    token: Option<String>,
    logins: Vec<bool>,
    gets: Vec<String>,
    devices: Value,
    seq: u32,
    /// Last accepted nonce time (the real router rejects older/equal ones with 1582).
    last_nonce: i64,
    /// `newEncryptMode` announced by the unauthenticated init_info (None = not announced).
    announce: Option<i64>,
}

type Mock = Arc<Mutex<MockState>>;

fn mock(hash: Hash) -> Mock {
    Arc::new(Mutex::new(MockState { hash, token: None, logins: vec![], gets: vec![], devices: fx("devicelist"), seq: 0, last_nonce: 0, announce: None }))
}

async fn handle(AxState(m): AxState<Mock>, req: Request) -> Response {
    let path = req.uri().path().to_owned();
    if req.method() == Method::POST && path == "/cgi-bin/luci/api/xqsystem/login" {
        let body = to_bytes(req.into_body(), 64 * 1024).await.unwrap();
        let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
        let mut s = m.lock();
        let t: i64 = form.get("nonce").and_then(|n| n.split('_').nth(2)).and_then(|t| t.parse().ok()).unwrap_or(0);
        if t <= s.last_nonce {
            return Json(json!({"code": 1582, "msg": "Invalid nonce"})).into_response();
        }
        s.last_nonce = t;
        let ok = form.get("username").map(String::as_str) == Some("admin")
            && form.get("logtype").map(String::as_str) == Some("2")
            && form.get("nonce").is_some_and(|n| n.starts_with("0_") && n.split('_').count() == 4)
            && form.get("password") == Some(&password_hash(s.hash, &form["nonce"], FAKE_PASS));
        s.logins.push(ok);
        if !ok {
            return Json(json!({"code": 401, "msg": "Not authorized"})).into_response();
        }
        s.seq += 1;
        let t = format!("tok{}abc", s.seq);
        s.token = Some(t.clone());
        return Json(json!({"code": 0, "token": t, "url": format!("/cgi-bin/luci/;stok={t}/web/home")})).into_response();
    }
    if path == "/cgi-bin/luci/api/xqsystem/init_info" {
        let mut v = fx("init");
        if let Some(a) = m.lock().announce {
            v["newEncryptMode"] = json!(a);
        }
        return Json(v).into_response();
    }
    let Some(rest) = path.strip_prefix("/cgi-bin/luci/;stok=") else { return (axum::http::StatusCode::NOT_FOUND, Body::empty()).into_response() };
    let (tok, api) = rest.split_once("/api/").unwrap_or((rest, ""));
    let mut s = m.lock();
    s.gets.push(api.to_owned());
    if s.token.as_deref() != Some(tok) {
        return Json(json!({"code": 401, "msg": "Invalid token"})).into_response();
    }
    Json(match api {
        "misystem/devicelist" => s.devices.clone(),
        "xqnetwork/wifi_connect_devices" => fx("wifi"),
        "xqnetwork/wan_info" => fx("wan"),
        "xqsystem/init_info" => fx("init"),
        _ => json!({"code": 1523, "msg": "unknown"}),
    })
    .into_response()
}

async fn serve(m: Mock) -> String {
    let app = axum::Router::new().fallback(handle).with_state(m);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    addr.to_string()
}

fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
}

fn ctx(h: &Arc<Hub>, opts: Value) -> SetupCtx {
    let entry = ConfigEntry { entry_id: "r1".into(), domain: DOMAIN.into(), title: "Xiaomi router".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
    let _ = h.storage.set("config_entries/r1", &entry);
    SetupCtx::new(h.clone(), entry)
}

use std::collections::HashMap;

#[tokio::test]
async fn auto_login_tracks_presence_and_relogs_in() {
    let m = mock(Hash::Sha256);
    let host = serve(m.clone()).await;
    let (h, _d) = hub();
    let mut c = ctx(&h, json!({"host": host, "password": FAKE_PASS, "track": format!("{IPHONE}=Anna's phone"), "consider_home": 0}));
    let rt = setup_router(&mut c).await.unwrap();
    // Auto mode: SHA-1 rejected, SHA-256 accepted and remembered.
    assert_eq!(m.lock().logins, vec![false, true]);
    assert_eq!(rt.source.luci.hash(), Some(Hash::Sha256));
    assert_eq!(h.storage.get::<Hash>("xiaomi_miwifi/r1/hash").unwrap(), Some(Hash::Sha256));
    assert_eq!(rt.info.lock().hardware.as_deref(), Some("RA80"));

    let id = "device_tracker.anna_s_phone";
    assert_eq!(h.states.get(id).unwrap().state, "not_home", "not seen yet");
    rt.poll().await.unwrap();
    let st = h.states.get(id).unwrap();
    assert_eq!(st.state, "home");
    assert_eq!(st.attributes["mac"], IPHONE);
    assert_eq!(st.attributes["ip"], "192.168.31.20");
    assert_eq!(st.attributes["connection"], "5 GHz");
    assert_eq!(st.attributes["signal"], 72);
    assert_eq!(st.attributes["source_type"], "router");
    assert!(st.attributes["last_seen"].is_string());
    assert_eq!(h.states.get("sensor.router_connected_clients").unwrap().state, "3", "online, mesh node excluded");
    assert_eq!(h.states.get("binary_sensor.router_internet").unwrap().state, "on");

    // Session expires on the router: one relogin, then the call succeeds.
    m.lock().token = Some("rotated".into());
    // The phone leaves (consider_home 0 → not_home on the next poll).
    m.lock().devices["list"].as_array_mut().unwrap().remove(0);
    rt.poll().await.unwrap();
    assert_eq!(m.lock().logins, vec![false, true, true], "remembered hash: no SHA-1 retry");
    assert_eq!(h.states.get(id).unwrap().state, "not_home");
    assert!(h.states.get(id).unwrap().attributes["reason"].as_str().unwrap().contains("not seen"));

    // Secrets never appear in debug output or the status.
    let dbg = format!("{:?} {}", rt.source.luci, rt.status());
    assert!(!dbg.contains(FAKE_PASS) && !dbg.contains("tok"), "{dbg}");
}

#[tokio::test]
async fn grace_period_keeps_device_home() {
    let m = mock(Hash::Sha1);
    let host = serve(m.clone()).await;
    let (h, _d) = hub();
    let mut c = ctx(&h, json!({"host": host, "password": FAKE_PASS, "encryption": "sha1", "router_sensors": false}));
    let rt = setup_router(&mut c).await.unwrap();
    assert_eq!(m.lock().logins, vec![true]);
    rt.poll().await.unwrap();
    assert!(!m.lock().gets.iter().any(|g| g == "xqnetwork/wan_info"), "no router sensors → no WAN call");
    let r = rt.track(GALAXY, Some("Bob"), None).unwrap();
    let id = r["entity_id"].as_str().unwrap().to_owned();
    assert_eq!(h.states.get(&id).unwrap().state, "home", "online in the last poll");
    let seen = h.states.get(&id).unwrap().attributes["last_seen"].clone();
    m.lock().devices["list"].as_array_mut().unwrap().remove(1);
    rt.poll().await.unwrap();
    let st = h.states.get(&id).unwrap();
    assert_eq!(st.state, "home", "inside the 180 s grace period");
    assert_eq!(st.attributes["last_seen"], seen, "gone from the list: last_seen does not move");
    assert_eq!(st.attributes["consider_home"], 180);
    assert_eq!(h.storage.get::<BTreeMap<String, TrackCfg>>("xiaomi_miwifi/r1/tracked").unwrap().unwrap()[GALAXY].name, "Bob");
}

#[tokio::test]
async fn services_list_track_untrack() {
    let m = mock(Hash::Sha1);
    let host = serve(m.clone()).await;
    let (h, _d) = hub();
    let mut c = ctx(&h, json!({"host": host, "password": FAKE_PASS, "track": format!("{GALAXY}=Bob")}));
    let _rt = setup_router(&mut c).await.unwrap();
    let call = |svc: &'static str, data: Value| {
        let h = h.clone();
        async move { h.call_service(DOMAIN, svc, Default::default(), data.as_object().cloned().unwrap(), Context::new()).await }
    };
    let r = call("list_clients", json!({"filter": "phones"})).await.unwrap().response;
    let clients = r["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 2);
    assert_eq!(clients[0]["mac"], IPHONE, "best phone guess first");
    assert_eq!(clients[1]["tracked"], true);
    assert_eq!(r["suggested_to_track"].as_array().unwrap().len(), 1, "tracked ones are not suggested");
    assert_eq!(r["router"]["password_hash"], "sha1");
    assert!(!r.to_string().contains(FAKE_PASS));

    let r = call("track", json!({"mac": "Annas-iPhone", "name": "Anna"})).await.unwrap().response;
    assert_eq!(r["entity_id"], "device_tracker.anna");
    assert_eq!(h.states.get("device_tracker.anna").unwrap().state, "home");
    let all = call("list_clients", json!({"filter": "untracked"})).await.unwrap().response;
    assert_eq!(all["clients"].as_array().unwrap().len(), 3);

    // Untracking an option-defined device also removes it from the entry options.
    let tracker = h.states.domain("device_tracker").into_iter().find(|s| s.attributes["mac"] == GALAXY).unwrap().entity_id;
    call("untrack", json!({"entity_id": tracker})).await.unwrap();
    assert!(h.states.get(&tracker).is_none());
    let e: ConfigEntry = h.storage.get("config_entries/r1").unwrap().unwrap();
    assert_eq!(e.options["track"], "");
    assert!(call("untrack", json!({"mac": GALAXY})).await.is_err());
    let r = call("track", json!({"mac": "00:00:5e:00:53:99"})).await.unwrap().response;
    assert!(r["warning"].is_string(), "unknown MAC is flagged");
}

#[tokio::test]
async fn wrong_password_fails_setup_and_is_rate_limited() {
    let m = mock(Hash::Sha256);
    let host = serve(m.clone()).await;
    let (h, _d) = hub();
    let bad = |h: &Arc<Hub>| ctx(h, json!({"host": host, "password": "wrong-fake"}));
    let e = setup_router(&mut bad(&h)).await.err().unwrap().to_string();
    assert!(e.contains("rejected the admin password"), "{e}");
    assert!(!e.contains("wrong-fake"));
    let e = setup_router(&mut bad(&h)).await.err().unwrap().to_string();
    // Budget: 3 failures per 15 min across reloads → the 4th attempt is never sent.
    assert!(e.contains("login paused"), "{e}");
    assert_eq!(m.lock().logins, vec![false, false, false]);
}

#[tokio::test]
async fn unreachable_router_still_sets_up() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (h, _d) = hub();
    let mut c = ctx(&h, json!({"host": format!("127.0.0.1:{port}"), "password": FAKE_PASS, "track": IPHONE, "timeout": 1}));
    let rt = setup_router(&mut c).await.unwrap();
    let err = rt.poll().await.unwrap_err();
    assert!(matches!(err, FetchError::Unreachable(_)), "{err:?}");
    let id = h.states.domain("device_tracker")[0].entity_id.clone();
    assert_ne!(h.states.get(&id).unwrap().state, "unavailable", "short outage keeps the state");
    assert!(rt.status()["last_error"].as_str().unwrap().contains("unreachable"));
}
