//! Crypto round trip and the published test vectors (docs/mobile-api.md › Test vectors);
//! payload building; `hub_info` (the hub's proof of identity). The HTTP flows are in `api/tests/mobile.rs`.

use super::crypto::*;
use super::push::*;
use serde_json::{json, Map, Value};

/// Fixed inputs of the published vectors.
pub const HUB_SECRET: [u8; 32] = [0x11; 32];
pub const PHONE_SECRET: [u8; 32] = [0x22; 32];
pub const NONCE: [u8; 12] = [0x33; 12];

fn public(secret: [u8; 32]) -> [u8; 32] {
    x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(secret)).to_bytes()
}

#[test]
fn both_sides_derive_the_same_keys_and_round_trip() {
    let hub = HubKey::from_bytes(HUB_SECRET);
    let phone_keys = derive(&PHONE_SECRET, &hub.public()).unwrap();
    let hub_keys = hub.keys_for(&public(PHONE_SECRET)).unwrap();
    assert_eq!(phone_keys, hub_keys);
    assert_ne!(hub_keys.phone_to_hub, hub_keys.hub_to_phone);
    let aad = aad("wh", "update_location", false);
    let sealed = seal_b64(&phone_keys.phone_to_hub, &aad, b"{\"x\":1}");
    assert_eq!(open_b64(&hub_keys.phone_to_hub, &aad, &sealed).unwrap(), b"{\"x\":1}");
    // Wrong AAD (type swapped), wrong key, tampered data: refused.
    assert!(open_b64(&hub_keys.phone_to_hub, &super::crypto::aad("wh", "get_zones", false), &sealed).is_err());
    assert!(open_b64(&hub_keys.hub_to_phone, &aad, &sealed).is_err());
    let mut raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &sealed).unwrap();
    raw[14] ^= 1;
    assert!(open(&hub_keys.phone_to_hub, &aad, &raw).is_err());
    // Low-order public key: refused.
    assert!(derive(&HUB_SECRET, &[0u8; 32]).is_err());
}

#[test]
fn pub_keys_parse_in_both_base64_forms() {
    let p = public(PHONE_SECRET);
    let url = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, p);
    let std = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, p);
    assert_eq!(parse_pub(&url).unwrap(), p);
    assert_eq!(parse_pub(&std).unwrap(), p);
    assert!(parse_pub("abc").is_err());
}

/// The vectors published in docs/mobile-api.md: change both together.
#[test]
fn published_test_vectors() {
    let hub = HubKey::from_bytes(HUB_SECRET);
    let k = hub.keys_for(&public(PHONE_SECRET)).unwrap();
    let shared = x25519_dalek::StaticSecret::from(HUB_SECRET).diffie_hellman(&x25519_dalek::PublicKey::from(public(PHONE_SECRET))).to_bytes();
    let plaintext = br#"{"counter":1,"ts":1765000000,"payload":{}}"#;
    let sealed = seal_with_nonce(&k.phone_to_hub, &NONCE, &aad("WEBHOOKID", "get_zones", false), plaintext);
    let got = json!({
        "hub_pub": hex::encode(hub.public()),
        "hub_pub_b64url": hub.public_b64(),
        "phone_pub": hex::encode(public(PHONE_SECRET)),
        "shared": hex::encode(shared),
        "phone_to_hub": hex::encode(k.phone_to_hub),
        "hub_to_phone": hex::encode(k.hub_to_phone),
        "push": hex::encode(k.push),
        "sealed_b64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &sealed),
    });
    assert_eq!(got, serde_json::from_str::<Value>(VECTORS).unwrap());
    // The hub opens what the phone sealed with these inputs.
    assert_eq!(open(&k.phone_to_hub, &aad("WEBHOOKID", "get_zones", false), &sealed).unwrap(), plaintext);
}

const VECTORS: &str = r#"{
    "hub_pub": "7b4e909bbe7ffe44c465a220037d608ee35897d31ef972f07f74892cb0f73f13",
    "hub_pub_b64url": "e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM",
    "phone_pub": "0faa684ed28867b97f4a6a2dee5df8ce974e76b7018e3f22a1c4cf2678570f20",
    "shared": "9e004098efc091d4ec2663b4e9f5cfd4d7064571690b4bea97ab146ab9f35056",
    "phone_to_hub": "f8075789f622f2351d177fbba02b2a0b977ece6e8590a4a0a759e81cb17e7fc5",
    "hub_to_phone": "5e60b062a80386b3d53f65b57893aca9db74caed2e38960424e07f1946e23a16",
    "push": "8c59504ef54a4a899cdcea916c452b81786daedbb7af83c61e84976e32f9cb3f",
    "sealed_b64": "MzMzMzMzMzMzMzMzCaBPb852sUMJ4dKvzyMKlofUtfkldBadtO+eMVqs9ZT1ssFlFZS3Ljw0uOsSt6neoS/SDEsU6sMXZQ=="
}"#;

fn note() -> Note {
    let mut data = Map::new();
    data.insert("message".into(), json!("Front door open"));
    data.insert("title".into(), json!("Door"));
    data.insert(
        "data".into(),
        json!({ "url": "#/entity/lock.front", "actions": [{ "id": "LOCK", "title": "Lock" }], "tag": "door", "thread_id": "doors", "room": "hall" }),
    );
    Note::from_call(&data).unwrap()
}

#[test]
fn notes_from_service_data() {
    let n = note();
    assert_eq!((n.url.as_deref(), n.tag.as_deref(), n.thread_id.as_deref()), (Some("#/entity/lock.front"), Some("door"), Some("doors")));
    assert_eq!(n.actions, vec![Action { id: "LOCK".into(), title: "Lock".into(), destructive: false, auth_required: false }]);
    assert_eq!(n.data.get("room"), Some(&json!("hall")));
    let bad = |d: Value| {
        let mut m = Map::new();
        m.insert("message".into(), json!("x"));
        m.insert("data".into(), d);
        Note::from_call(&m).is_err()
    };
    assert!(bad(json!({ "image": "https://evil.example/x.png" })), "external images refused");
    assert!(bad(json!({ "image": "//evil.example/x.png" })));
    assert!(bad(json!({ "url": "https://example.com" })));
    assert!(bad(json!({ "actions": [{ "id": "", "title": "x" }] })));
    assert!(!bad(json!({ "image": "/api/camera_proxy/camera.door" })));
    // The app fetches the image with its token: stay under /api/ on this hub.
    for p in ["/api/../auth/x", "/api/..%2fx", "/api\\..\\x", "/api/x?y=../z", "/api/x y", "/api/x\ny"] {
        assert!(bad(json!({ "image": p })), "{p}");
    }
    assert!(Note::from_call(&Map::new()).is_err(), "message required");
}

#[test]
fn plain_and_critical_payloads() {
    let mut n = note();
    let p = n.apns_plain();
    assert_eq!(p["aps"]["alert"], json!({ "title": "Door", "body": "Front door open" }));
    assert_eq!(p["aps"]["category"], ACTION_CATEGORY);
    assert_eq!(p["aps"]["thread-id"], "doors");
    assert!(p["aps"].get("interruption-level").is_none());
    assert_eq!(p["alfred"]["actions"][0]["id"], "LOCK");
    n.critical = true;
    let p = n.apns_plain();
    assert_eq!(p["aps"]["interruption-level"], "critical");
    assert_eq!(p["aps"]["sound"]["critical"], 1);
}

#[test]
fn encrypted_payload_hides_the_text() {
    let n = note();
    let k = HubKey::from_bytes(HUB_SECRET).keys_for(&public(PHONE_SECRET)).unwrap();
    let p = n.apns_encrypted(&k.push, "dev1", "Alfred", "New notification");
    let s = p.to_string();
    assert!(!s.contains("Front door") && !s.contains("lock.front"), "{s}");
    assert_eq!(p["aps"]["mutable-content"], 1);
    assert_eq!(p["aps"]["alert"]["body"], "New notification");
    // The phone's Notification Service Extension: same push key, AAD "push:<device_id>".
    let phone = derive(&PHONE_SECRET, &HubKey::from_bytes(HUB_SECRET).public()).unwrap();
    let inner: Value = serde_json::from_slice(&open_b64(&phone.push, &push_aad("dev1"), p["alfred_enc"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(inner["title"], "Door");
    assert_eq!(inner["body"], "Front door open");
    assert_eq!(inner["data"]["url"], "#/entity/lock.front");
    assert!(open_b64(&phone.push, &push_aad("dev2"), p["alfred_enc"].as_str().unwrap()).is_err(), "bound to the device");
}

/// A fresh P-256 key as a `.p8` PEM + its public key (tests only; never a real Apple key).
pub fn test_p8() -> (String, Vec<u8>) {
    use ring::signature::KeyPair;
    let rng = ring::rand::SystemRandom::new();
    let der = ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let kp = ring::signature::EcdsaKeyPair::from_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, der.as_ref(), &rng).unwrap();
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der.as_ref());
    let lines: Vec<String> = b64.as_bytes().chunks(64).map(|c| String::from_utf8(c.to_vec()).unwrap()).collect();
    (format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", lines.join("\n")), kp.public_key().as_ref().to_vec())
}

/// Verify an ES256 provider token → (header, claims).
pub fn verify_jwt(jwt: &str, public: &[u8]) -> (Value, Value) {
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let dec = |s: &str| base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, s).unwrap();
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, public)
        .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &dec(parts[2]))
        .expect("valid ES256 signature");
    (serde_json::from_slice(&dec(parts[0])).unwrap(), serde_json::from_slice(&dec(parts[1])).unwrap())
}

#[test]
fn provider_token_is_es256_and_cached() {
    let (pem, public) = test_p8();
    let cfg = ApnsConfig { key_id: "KEY123".into(), team_id: "TEAM456".into(), bundle_id: "app.alfred".into(), environment: "sandbox".into(), key_p8: pem };
    check_key(&cfg.key_p8).unwrap();
    assert!(check_key("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----").is_err());
    let a = Apns::new(cfg.clone(), None);
    let t1 = a.token().unwrap();
    assert_eq!(a.token().unwrap(), t1, "cached");
    let (h, c) = verify_jwt(&t1, &public);
    assert_eq!(h, json!({ "alg": "ES256", "kid": "KEY123" }));
    assert_eq!(c["iss"], "TEAM456");
    assert!((c["iat"].as_i64().unwrap() - chrono::Utc::now().timestamp()).abs() < 5);
    assert_eq!(cfg.base_url(), APNS_SANDBOX);
}

/// Rate-limit tables keyed by attacker-chosen ids / addresses stay bounded within a minute,
/// and a flood of new keys does not lock out a newcomer (the least recently used go).
#[test]
fn limiter_table_is_bounded_and_evicts_the_oldest() {
    let l = super::Limiter::new(5);
    for _ in 0..6 {
        l.allow("hot");
    }
    for i in 0..(super::LIMITER_KEYS + 500) {
        l.allow(&format!("k{i}"));
        if i % 64 == 0 {
            // Kept in use during the flood: never the least recently used.
            assert!(!l.allow("hot"), "over its budget");
        }
    }
    assert!(l.len() <= super::LIMITER_KEYS);
    assert!(l.allow("brand-new"), "full table: a new key still gets its budget");
    assert!(!l.allow("hot"), "a key in use keeps its count");
}

#[test]
fn rate_keys_group_ipv6_by_network() {
    use super::rate_key;
    assert_eq!(rate_key("2001:db8:1:2:aaaa::1"), rate_key("2001:db8:1:2:ffff:ffff:ffff:ffff"));
    assert_ne!(rate_key("2001:db8:1:2::1"), rate_key("2001:db8:1:3::1"));
    assert_eq!(rate_key("::ffff:192.168.1.5"), "192.168.1.5");
    assert_eq!(rate_key("10.0.0.1"), "10.0.0.1");
    assert_eq!(rate_key("unknown"), "unknown");
}

// ------------------------------------------------------------ short codes

#[test]
fn short_codes_use_the_unambiguous_alphabet_and_format() {
    use super::short_code::*;
    assert_eq!(ALPHABET.len(), 30);
    for b in b"ILOU01" {
        assert!(!ALPHABET.contains(b), "{}", *b as char);
    }
    let mut seen = std::collections::HashSet::new();
    for _ in 0..2000 {
        let c = generate();
        assert_eq!(c.len(), LEN);
        assert!(c.bytes().all(|b| ALPHABET.contains(&b)), "{c}");
        seen.insert(c);
    }
    assert!(seen.len() > 1990, "codes are random");
    assert_eq!(display("K7QM2XRP"), "K7QM-2XRP");
    for typed in ["K7QM2XRP", "k7qm-2xrp", " K7QM 2XRP\n", "K7QM–2XRP", "k7-qm-2x-rp"] {
        assert_eq!(normalize(typed).as_deref(), Some("K7QM2XRP"), "{typed:?}");
    }
    for bad in ["", "K7QM2XR", "K7QM2XRPP", "K7QM2XR0", "K7QM2XRI", "K7QM2XRO", "K7QM2XRL", "K7QM2XRU", "K7QM2XR1", "K7QM2XRé"] {
        assert_eq!(normalize(bad), None, "{bad:?}");
    }
    assert!(ct_eq(b"abc", b"abc"));
    assert!(!ct_eq(b"abc", b"abd"));
    assert!(!ct_eq(b"abc", b"ab"));
}

/// docs/mobile-api.md › Short code › Test vector (the app's tests use the same values).
#[test]
fn short_code_published_vectors() {
    use super::short_code::*;
    let hub_pub = public(HUB_SECRET);
    assert_eq!(hex::encode(lookup_id("K7QM2XRP")), SHORT_LOOKUP_VECTOR);
    assert_eq!(check_code(&hub_pub, "K7QM2XRP"), SHORT_CHECK_VECTOR);
    assert_eq!(check_code(&hub_pub, "K7QM2XRP").len(), 6);
    // Another key → (almost surely) another check code.
    assert_ne!(check_code(&public(PHONE_SECRET), "K7QM2XRP"), SHORT_CHECK_VECTOR);
}

pub const SHORT_LOOKUP_VECTOR: &str = "50e6766da9f353635298aa54b07efeca3158cd2c2322f4372ea046c6b8b56ddc";
pub const SHORT_CHECK_VECTOR: &str = "179186";

/// A paired phone on a fresh hub: the service, its webhook id and the phone's keys.
async fn paired_phone() -> (std::sync::Arc<crate::core::Hub>, std::sync::Arc<super::Mobile>, String, Keys, tempfile::TempDir) {
    let (storage, dir) = crate::core::storage::Storage::temp();
    let hub = crate::core::Hub::new(storage.clone(), dir.path().to_owned()).unwrap();
    let auth = std::sync::Arc::new(crate::auth::Auth::new(storage));
    let m = super::Mobile::init(&hub, crate::integrations::IntegrationManager::with_integrations(hub.clone(), vec![]), auth.clone());
    let u = auth.create_user("anna", &crate::auth::random_token(), "Anna", true).unwrap();
    let pair = m.create_pair(&u, &u, "http://alfred.local:8123", None).unwrap();
    let phone_pub = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, public(PHONE_SECRET));
    let req = json!({ "pair_code": pair["payload"]["pair_code"], "device_name": "Anna's iPhone", "phone_pub": phone_pub });
    let r = m.register(serde_json::from_value(req).unwrap()).await.unwrap();
    let keys = derive(&PHONE_SECRET, &parse_pub(r["hub_pub"].as_str().unwrap()).unwrap()).unwrap();
    let id = r["webhook_id"].as_str().unwrap().to_owned();
    (hub, m, id, keys, dir)
}

/// One `hub_info` call → HTTP status and the decrypted reply (or the plain error body).
async fn hub_info(m: &std::sync::Arc<super::Mobile>, id: &str, keys: &Keys, counter: u64, payload: Value, remote: bool) -> (u16, Value) {
    let plain = json!({ "counter": counter, "ts": chrono::Utc::now().timestamp(), "payload": payload }).to_string();
    let body = json!({ "type": "hub_info", "encrypted": true, "data": seal_b64(&keys.phone_to_hub, &aad(id, "hub_info", false), plain.as_bytes()) });
    let r = super::handle_webhook(m, id, body.to_string().as_bytes(), "192.168.1.20", remote).await;
    if r.status != 200 {
        return (r.status, r.body);
    }
    let open = open_b64(&keys.hub_to_phone, &aad(id, "hub_info", true), r.body["data"].as_str().unwrap()).unwrap();
    (200, serde_json::from_slice(&open).unwrap())
}

#[tokio::test]
async fn hub_info_echoes_the_nonce_and_says_how_it_was_reached() {
    let (_hub, m, id, keys, _dir) = paired_phone().await;
    let nonce = "q83vEjRWeJCrze8SNFZ4kA";
    let (st, v) = hub_info(&m, &id, &keys, 1, json!({ "nonce": nonce }), false).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((&v["nonce"], &v["remote"]), (&json!(nonce), &json!(false)));
    let reg = &v["registration"];
    assert_eq!((&reg["hub_id"], &reg["name"], &reg["user_name"]), (&json!(m.hub_id), &json!("Anna's iPhone"), &json!("Anna")));
    assert_eq!(reg["settings"]["min_accuracy_m"], 200.0);
    assert!(reg.as_object().unwrap().contains_key("remote_url") && reg["remote_url"].is_null(), "null = no remote access: {v}");
    assert!(reg.get("webhook_id").is_none() && reg.get("phone_pub").is_none() && reg.get("push_token").is_none(), "no secrets: {v}");
    let (_, v) = hub_info(&m, &id, &keys, 2, json!({ "nonce": nonce }), true).await;
    assert_eq!(v["remote"], true, "came through remote access");
    // Without a usable nonce there is nothing to bind the reply to.
    for (i, bad) in [json!({}), json!({ "nonce": "short" }), json!({ "nonce": "x".repeat(129) }), json!({ "nonce": 7 })].into_iter().enumerate() {
        let (st, v) = hub_info(&m, &id, &keys, 3 + i as u64, bad, false).await;
        assert_eq!((st, v["error"].as_str()), (400, Some("invalid")));
    }
}

/// `hub_info` reads the stored remote settings itself: it must agree with `Remote::public_url`.
#[tokio::test]
async fn hub_info_remote_url_matches_remote_access() {
    let (hub, m, id, keys, _dir) = paired_phone().await;
    let relay = |on: bool, adv: Option<&str>| json!({ "enabled": on, "relay_url": "https://relay.example.test/", "hub_id": "ab12", "hub_secret": "s", "advertised_url": adv });
    let tunnel = |on: bool| json!({ "enabled": on, "public_url": "https://home.example.test" });
    let none = json!({ "enabled": false, "relay_url": "", "hub_id": "ab12", "hub_secret": "s" });
    let cases = [
        (none.clone(), tunnel(true), Some("https://home.example.test")),
        (none, tunnel(false), None),
        (relay(true, None), tunnel(true), Some("https://relay.example.test/h/ab12")),
        (relay(true, Some("https://ab12.relay.example.test/")), tunnel(true), Some("https://ab12.relay.example.test")),
        (relay(false, None), tunnel(true), Some("https://home.example.test")),
    ];
    for (i, (r, t, want)) in cases.into_iter().enumerate() {
        hub.storage.set("remote/config", &r).unwrap();
        hub.storage.set("remote/cloudflare", &t).unwrap();
        let (_, v) = hub_info(&m, &id, &keys, 1 + i as u64, json!({ "nonce": "q83vEjRWeJCrze8SNFZ4kA" }), false).await;
        assert_eq!(v["registration"]["remote_url"].as_str(), want, "case {i}");
        let public = crate::remote::Remote::new(hub.clone(), 0).public_url();
        assert_eq!(public.as_deref().map(|u| u.trim_end_matches('/')), want, "case {i}: Remote::public_url");
    }
}
