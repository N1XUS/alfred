//! Member invites over HTTP, and restoring a backup before onboarding.

use super::*;
use crate::api::ClientIp;
use crate::core::backups;

/// `call` with extra headers (Origin, setup code …) and a raw body.
async fn call_raw(t: &T, method: &str, uri: &str, token: Option<&str>, headers: &[(&str, &str)], body: Vec<u8>, peer: &str) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::from(body)).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    let res = t.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn post_json(t: &T, uri: &str, token: Option<&str>, headers: &[(&str, &str)], body: Value, peer: &str) -> (StatusCode, Value) {
    let mut h = vec![("content-type", "application/json")];
    h.extend_from_slice(headers);
    call_raw(t, "POST", uri, token, &h, body.to_string().into_bytes(), peer).await
}

const LAN: &str = "192.168.1.60:5000";

#[tokio::test]
async fn invites_role_rules_accept_single_use_revoke_and_audit() {
    let t = setup();
    // Members can't invite; admins can't invite admins (role rule of user creation).
    let (st, _) = post_json(&t, "/api/invites", Some(&t.user), &[], json!({}), LAN).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "members can't invite");
    let (st, v) = post_json(&t, "/api/invites", Some(&t.admin), &[], json!({ "role": "admin" }), LAN).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "admin can't invite an admin: {v}");
    let (st, _) = post_json(&t, "/api/invites", Some(&t.admin), &[], json!({ "role": "guest" }), LAN).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "guests use guest links");
    let (st, _) = post_json(&t, "/api/invites", Some(&t.admin), &[], json!({ "days": 60 }), LAN).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Created: the URL carries the code in the fragment, on the admin page's origin.
    let (st, r) = post_json(&t, "/api/invites", Some(&t.admin), &[("origin", "http://192.168.1.5:8123")], json!({ "name": "Ann" }), LAN).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let code = r["code"].as_str().unwrap().to_owned();
    let id = r["invite"]["id"].as_str().unwrap().to_owned();
    assert!(code.len() >= 32 && code.chars().all(|c| c.is_ascii_hexdigit()), "≥ 128 random bits, hex");
    assert_eq!(r["url"], format!("http://192.168.1.5:8123/#invite={code}"));
    assert_eq!((r["invite"]["role"].as_str(), r["invite"]["name"].as_str()), (Some("member"), Some("Ann")));
    // The list never carries the code or its hash; members can't see it.
    let (st, list) = call(&t, "GET", "/api/invites", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let text = list.to_string();
    assert!(!text.contains(&code) && !text.contains("hash"), "{text}");
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (st, _) = call(&t, "GET", "/api/invites", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Public: the accept page reads what the invite is for.
    let (st, v) = post_json(&t, "/api/invites/check", None, &[], json!({ "code": code }), LAN).await;
    assert_eq!((st, v["role"].as_str(), v["name"].as_str()), (StatusCode::OK, Some("member"), Some("Ann")), "{v}");
    // Bad username / password: refused, the invite stays open.
    let (st, _) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "ann", "password": "short" }), LAN).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "bad name!", "password": "password123" }), LAN).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "bob", "password": "password123" }), LAN).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "username taken");
    // Accepted: signed in as a member with the language picked.
    let (st, v) =
        post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "ann", "password": "password123", "language": "uk" }), LAN).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let tok = v["token"].as_str().unwrap().to_owned();
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&tok), None, None).await;
    assert_eq!(
        (me["username"].as_str(), me["name"].as_str(), me["role"].as_str(), me["language"].as_str()),
        (Some("ann"), Some("Ann"), Some("member"), Some("uk")),
        "{me}"
    );
    // Single use.
    let (st, v) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "ann2", "password": "password123" }), LAN).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["i18n"]["message"], "invites.error.invalid");
    let (_, list) = call(&t, "GET", "/api/invites", Some(&t.admin), None, None).await;
    assert!(list.as_array().unwrap().is_empty());
    // Revoke: members can't; once revoked the code is dead.
    let (_, r) = post_json(&t, "/api/invites", Some(&t.admin), &[], json!({}), LAN).await;
    let (code2, id2) = (r["code"].as_str().unwrap().to_owned(), r["invite"]["id"].as_str().unwrap().to_owned());
    assert!(r["url"].is_null(), "no remote address, no Origin: the page builds it");
    let (st, _) = call(&t, "DELETE", &format!("/api/invites/{id2}"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "DELETE", &format!("/api/invites/{id2}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "DELETE", &format!("/api/invites/{id2}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code2, "username": "carl", "password": "password123" }), LAN).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // The owner invites an admin.
    make_owner(&t);
    let (st, r) = post_json(&t, "/api/invites", Some(&t.admin), &[], json!({ "role": "admin", "days": 1 }), LAN).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, v) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": r["code"], "username": "dana", "password": "password123" }), LAN).await;
    assert_eq!((st, v["user"]["role"].as_str()), (StatusCode::OK, Some("admin")), "{v}");
    // Access log: created / accepted / revoked / refused, never the code or a password.
    let (_, log) = call(&t, "GET", "/api/audit?limit=200", Some(&t.admin), None, None).await;
    let entries = log["entries"].as_array().cloned().unwrap_or_default();
    let has = |k: &str, o: &str, f: &dyn Fn(&Value) -> bool| entries.iter().any(|e| e["kind"] == k && e["outcome"] == o && f(e));
    assert!(
        has("invite_create", "ok", &|e| e["target"] == "Ann" && e["target_id"] == id.as_str() && e["action"].as_str().unwrap().contains("role member")),
        "{log}"
    );
    assert!(has("invite_create", "denied", &|e| e["action"] == "role admin"), "{log}");
    assert!(has("invite_accept", "ok", &|e| e["user"] == "Ann" && e["target_id"] == id.as_str()), "{log}");
    assert!(has("invite_accept", "failed", &|e| e["reason"] == "invalid, expired or revoked invite"), "{log}");
    assert!(has("invite_revoke", "ok", &|e| e["target_id"] == id2.as_str()), "{log}");
    let raw = log.to_string();
    for secret in [code.as_str(), code2.as_str(), "password123", tok.as_str()] {
        assert!(!raw.contains(secret), "secret in log: {raw}");
    }
}

#[tokio::test]
async fn invite_url_prefers_the_remote_address() {
    let t = setup();
    make_owner(&t);
    let tunnel = json!({ "enabled": true, "token": "eyJhIjoiZmFrZWFjY291bnQiLCJ0IjoiZmFrZXR1bm5lbCIsInMiOiJmYWtlc2VjcmV0In0FAKE", "public_url": "https://home.example.test/", "binary_path": "/nonexistent/cloudflared" });
    let (st, cf) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(tunnel), None).await;
    assert_eq!(st, StatusCode::OK, "{cf}");
    let (_, r) = post_json(&t, "/api/invites", Some(&t.admin), &[("origin", "http://192.168.1.5:8123")], json!({}), LAN).await;
    let code = r["code"].as_str().unwrap();
    assert_eq!(r["url"], format!("https://home.example.test/#invite={code}"), "{r}");
}

/// The accept page is public: unknown codes are throttled per address, odd input never
/// becomes markup or a link the hub hands out.
#[tokio::test]
async fn accept_is_rate_limited_and_route_safe() {
    let t = setup();
    let (_, r) =
        post_json(&t, "/api/invites", Some(&t.admin), &[("origin", "javascript:alert(1)")], json!({ "name": "<img src=x onerror=alert(1)>" }), LAN).await;
    let code = r["code"].as_str().unwrap().to_owned();
    assert!(r["url"].is_null(), "a non-http origin is never used: {r}");
    // Names come back as JSON data, untouched; the page renders them as text.
    let req = Request::builder()
        .method("POST")
        .uri("/api/invites/check")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "code": code }).to_string()))
        .unwrap();
    let res = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["name"], "<img src=x onerror=alert(1)>");
    // Junk codes (too long, empty, path-like) are just unknown.
    for junk in ["", "../../etc/passwd", "%00", &"a".repeat(5000)] {
        let (st, _) = post_json(&t, "/api/invites/check", None, &[], json!({ "code": junk }), "10.1.1.1:5000").await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{junk:.20}");
    }
    let (st, _) = post_json(&t, "/api/invites/check", None, &[], json!({ "code": 5 }), "10.1.1.1:5000").await;
    assert!(st.is_client_error());
    // Guessing from one address: 429 after the free attempts, even with the right code then.
    let attacker = "10.2.2.2:5000";
    let mut last = StatusCode::OK;
    for i in 0..25 {
        let (st, _) =
            post_json(&t, "/api/invites/accept", None, &[], json!({ "code": format!("{i:064x}"), "username": "x", "password": "password123" }), attacker).await;
        last = st;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    let (st, v) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "eve", "password": "password123" }), attacker).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["i18n"]["message"], "invites.error.too_many");
    let (st, _) = post_json(&t, "/api/invites/check", None, &[], json!({ "code": code }), attacker).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    // Another address is unaffected.
    let (st, v) = post_json(&t, "/api/invites/accept", None, &[], json!({ "code": code, "username": "zoe", "password": "password123" }), "10.3.3.3:5000").await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

// ---------------------------------------------------------------- restore before onboarding

/// A minimal archive the restore accepts: a tar.gz holding `alfred.redb`.
fn archive() -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let data = b"not really a database";
    let mut h = tar::Header::new_gnu();
    h.set_size(data.len() as u64);
    h.set_mode(0o600);
    h.set_cksum();
    tar.append_data(&mut h, "alfred.redb", &data[..]).unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

fn pending(t: &T) -> std::path::PathBuf {
    t.state.hub.config_dir.join(backups::PENDING)
}

const RESTORE: &str = "/api/onboarding/restore";
const OCTET: (&str, &str) = ("content-type", "application/octet-stream");

#[tokio::test]
async fn restore_before_onboarding_is_refused_once_anyone_exists() {
    let t = setup();
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET], archive(), "127.0.0.1:5000").await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "onboarding.error.already");
    // An admin token does not help: this endpoint is for empty hubs only.
    let (st, _) = call_raw(&t, "POST", RESTORE, Some(&t.admin), &[OCTET], archive(), "127.0.0.1:5000").await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(!pending(&t).exists());
}

#[tokio::test]
async fn restore_before_onboarding_needs_the_setup_code_exactly_when_onboarding_does() {
    let t = setup_with(false);
    // Remote without / with a wrong code.
    let (st, _) = call_raw(&t, "POST", RESTORE, None, &[OCTET], archive(), LAN).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET, ("x-alfred-setup-code", "0000-0000-0000")], archive(), LAN).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("onboarding.error.setup_code")), "{v}");
    // A proxy / tunnel on this machine is remote too.
    for (h, val) in [
        ("x-forwarded-for", "203.0.113.9"),
        ("forwarded", "for=203.0.113.9"),
        ("x-real-ip", "203.0.113.9"),
        ("x-alfred-via", "relay"),
        ("cf-connecting-ip", "203.0.113.9"),
    ] {
        let (st, _) = call_raw(&t, "POST", RESTORE, None, &[OCTET, (h, val)], archive(), "127.0.0.1:5000").await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{h}");
    }
    assert!(!pending(&t).exists());
    // The right code from the LAN: staged; the hub restarts into it.
    let code = t.state.auth.onboarding_setup_code().unwrap();
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET, ("x-alfred-setup-code", &code)], archive(), LAN).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(pending(&t).exists(), "staged for the restart");
    // Meanwhile nobody can onboard (or start a second restore).
    let (st, v) = call(&t, "POST", "/api/onboarding", None, Some(json!({ "username": "owner", "password": "password123" })), Some("127.0.0.1:5000")).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let (st, _) = call_raw(&t, "POST", RESTORE, None, &[OCTET], archive(), "127.0.0.1:5000").await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(t.state.auth.needs_onboarding());
}

#[tokio::test]
async fn restore_before_onboarding_from_this_machine_needs_no_code() {
    let t = setup_with(false);
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET], archive(), "127.0.0.1:5000").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(pending(&t).exists());
}

#[tokio::test]
async fn wrong_setup_codes_are_throttled() {
    let t = setup_with(false);
    let _ = t.state.auth.onboarding_setup_code();
    let mut last = StatusCode::OK;
    for _ in 0..8 {
        let (st, _) = call_raw(&t, "POST", RESTORE, None, &[OCTET, ("x-alfred-setup-code", "dead-beef-0000")], archive(), "10.4.4.4:5000").await;
        last = st;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    // Onboarding shares the throttle.
    let (st, _) =
        call(&t, "POST", "/api/onboarding", None, Some(json!({ "username": "o", "password": "password123", "setup_code": "x" })), Some("10.4.4.4:5000")).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert!(t.state.auth.needs_onboarding());
}

#[tokio::test]
async fn restore_before_onboarding_caps_the_size_and_checks_the_archive() {
    let t = setup_with(false);
    let local = "127.0.0.1:5000";
    // Declared too large: refused before reading anything.
    let too_big = (backups::MAX_UPLOAD + 1).to_string();
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET, ("content-length", &too_big)], vec![0; 16], local).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(v["i18n"]["message"], "backups.error.too_large");
    // Streamed past the cap (no length given): 413, nothing left on disk, the restore can be tried again.
    let chunks = futures::stream::iter((0..4).map(|_| Ok::<_, std::io::Error>(vec![0u8; 1024])));
    let ip = ClientIp("127.0.0.1".into());
    let e = crate::api::backups::restore_before_onboarding(&t.state, &ip, &axum::http::HeaderMap::new(), Body::from_stream(chunks), 2048).await.err().unwrap();
    assert_eq!(e.0, StatusCode::PAYLOAD_TOO_LARGE);
    let leftovers: Vec<_> = std::fs::read_dir(backups::dir(&t.state.hub)).map(|d| d.filter_map(|e| e.ok()).collect()).unwrap_or_default();
    assert!(leftovers.is_empty(), "temp upload removed: {leftovers:?}");
    // Not an Alfred archive: 422, nothing staged.
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET], b"hello, not a backup".to_vec(), local).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert!(!pending(&t).exists());
    // Encrypted: the password is needed (sent percent-encoded: any UTF-8 works).
    let mut enc = Vec::new();
    backups::encrypt(archive().as_slice(), &mut enc, "pässwörd 1").unwrap();
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET], enc.clone(), local).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("backups.error.password_needed")), "{v}");
    let (st, _) = call_raw(&t, "POST", RESTORE, None, &[OCTET, ("x-alfred-backup-password", "wrong")], enc.clone(), local).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, v) = call_raw(&t, "POST", RESTORE, None, &[OCTET, ("x-alfred-backup-password", "p%C3%A4ssw%C3%B6rd%201")], enc, local).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(pending(&t).exists());
}

#[tokio::test]
async fn onboarding_language_becomes_the_owners_and_the_hubs() {
    let t = setup_with(false);
    let local = Some("127.0.0.1:5000");
    let (st, _) =
        call(&t, "POST", "/api/onboarding", None, Some(json!({ "username": "owner", "password": "password123", "language": "klingon" })), local).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(t.state.auth.needs_onboarding(), "a rejected request does not create the account");
    let (st, v) = call(&t, "POST", "/api/onboarding", None, Some(json!({ "username": "owner", "password": "password123", "language": "he" })), local).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["user"]["language"], "he");
    assert_eq!(t.state.hub.core_config().language.as_deref(), Some("he"));
    let (_, me) = call(&t, "GET", "/api/auth/me", v["token"].as_str(), None, None).await;
    assert_eq!(me["locale"], "he", "{me}");
}
