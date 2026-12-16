use super::bridge::Bridge;
use super::crypto::{hkdf, open, seal, Cipher};
use super::mapping::{self, Filter};
use super::model::{ch, Bind};
use super::pairing::{self, Persist};
use super::srp;
use super::tlv::{self, Tlv};
use crate::core::storage::Storage;
use crate::core::{Context, Hub, State};
use ed25519_dalek::{Signer, SigningKey};
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn hexb(s: &str) -> Vec<u8> {
    hex::decode(s.replace([' ', '\n'], "")).unwrap()
}

fn big(s: &str) -> BigUint {
    BigUint::from_bytes_be(&hexb(s))
}

// ------------------------------------------------------------------ TLV8

#[test]
fn tlv_roundtrip_fragments_and_separators() {
    let long: Vec<u8> = (0..600u32).map(|i| i as u8).collect();
    let enc = tlv::encode(&[(tlv::STATE, &[1]), (tlv::PUBLIC_KEY, &long), (tlv::SEPARATOR, &[]), (tlv::IDENTIFIER, b"abc")]);
    // 600 bytes → fragments of 255 + 255 + 90.
    assert_eq!(enc.len(), 3 + (2 + 255) * 2 + 2 + 90 + 2 + 5);
    assert_eq!(&enc[3..5], &[tlv::PUBLIC_KEY, 255]);
    let t = Tlv::parse(&enc).unwrap();
    assert_eq!(t.byte(tlv::STATE), Some(1));
    assert_eq!(t.get(tlv::PUBLIC_KEY).unwrap(), &long[..]);
    assert_eq!(t.0.len(), 4);
    assert_eq!(t.0[2], (tlv::SEPARATOR, vec![]));
    assert_eq!(t.get(tlv::IDENTIFIER), Some(&b"abc"[..]));
    // Exactly 255 bytes followed by a different type stays separate.
    let x = vec![7u8; 255];
    let t = Tlv::parse(&tlv::encode(&[(tlv::SALT, &x), (tlv::PROOF, &[1])])).unwrap();
    assert_eq!(t.get(tlv::SALT).unwrap().len(), 255);
    assert!(Tlv::parse(&[6, 5, 1]).is_err());
}

// ------------------------------------------------------------------ SRP

#[test]
fn srp_rfc5054_test_vectors() {
    // RFC 5054 Appendix B (SHA-1, 1024-bit group).
    let grp = srp::Group::from_hex(
        "EEAF0AB9ADB38DD69C33F80AFA8FC5E86072618775FF3C0B9EA2314C9C256576D674DF7496EA81D3383B4813D692C6E0E0D5D8E250B98BE48E495C1D6089DAD15DC7D7B46154D6B6CE8EF4AD69B15D4982559B297BCF1885C529F566660E57EC68EDBC3C05726CC02FD4CBF4976EAA9AFD5138FE8376435B9FC61D2FC0EB06E3",
        2,
    );
    let salt = hexb("BEB25379D1A8581EB5A727673A2441EE");
    assert_eq!(srp::k::<sha1::Sha1>(&grp), big("7556AA045AEF2CDD07ABAF0F665C3E818913186F"));
    assert_eq!(srp::x::<sha1::Sha1>(&salt, "alice", "password123"), big("94B7555AABE9127CC58CCF4993DB6CF84D16C124"));
    let v = srp::verifier::<sha1::Sha1>(&grp, &salt, "alice", "password123");
    assert_eq!(
        v,
        big("7E273DE8696FFC4F4E337D05B4B375BEB0DDE1569E8FA00A9886D8129BADA1F1822223CA1A605B530E379BA4729FDC59F105B4787E5186F5C671085A1447B52A48CF1970B4FB6F8400BBF4CEBFBB168152E08AB5EA53D15C1AFF87B2B9DA6E04E058AD51CC72BFC9033B564E26480D78E955A5E29E7AB245DB2BE315E2099AFB")
    );
    let a = hexb("60975527035CF2AD1989806F0407210BC81EDC04E2762A56AFD529DDDA2D4393");
    let b = hexb("E487CB59D31AC550471E81F00F6928E01DDA08E974A004F49E61F5D105284D20");
    let client = srp::Client::<sha1::Sha1>::new(grp.clone(), &a);
    assert_eq!(
        client.a_pub,
        big("61D5E490F6F1B79547B0704C436F523DD0E560F0C64115BB72557EC44352E8903211C04692272D8B2D1A5358A2CF1B6E0BFCF99F921530EC8E39356179EAE45E42BA92AEACED825171E1E8B9AF6D9C03E1327F44BE087EF06530E69F66615261EEF54073CA11CF5858F0EDFDFE15EFEAB349EF5D76988A3672FAC47B0769447B")
    );
    let server = srp::Server::<sha1::Sha1>::new(grp.clone(), "alice", "password123", &salt, &b);
    assert_eq!(
        server.b_pub,
        big("BD0C61512C692C0CB6D041FA01BB152D4916A1E77AF46AE105393011BAF38964DC46A0670DD125B95A981652236F99D9B681CBF87837EC996C6DA04453728610D0C6DDB58B318885D7D82C7F8DEB75CE7BD4FBAA37089E6F9C6059F388838E7A00030B331EB76840910440B1B27AAEAEEB4012B7D7665238A8E3FB004B117B58")
    );
    assert_eq!(srp::u::<sha1::Sha1>(&grp, &client.a_pub, &server.b_pub), big("CE38B9593487DA98554ED47D70A7AE5F462EF019"));
    let premaster = big("B0DC82BABCF30674AE450C0287745E7990A3381F63B387AAF271A10D233861E359B48220F7C4693C9AE12B0A6F67809F0876E2D013800D6C41BB59B6D5979B5C00A172B4A2A5903A0BDCAF8A709585EB2AFAFA8F3499B200210DCC1F10EB33943CD67FC88A2F39A4BE5BEC4EC0A3212DC346D7E474B29EDE8A469FFECA686E5A");
    assert_eq!(server.premaster(&client.a_pub).unwrap(), premaster);
    assert_eq!(client.premaster(&salt, "alice", "password123", &server.b_pub), premaster);
}

#[test]
fn srp_hap_vector_matches_aiohomekit() {
    // Generated with aiohomekit 4.0.1 (crypto/srp.py SrpClient) for these inputs.
    let salt: Vec<u8> = (1..=16).collect();
    let (a, b) = ([0x11u8; 32], [0x22u8; 32]);
    let mut server = srp::Server::<sha2::Sha512>::new(srp::Group::hap(), "Pair-Setup", "111-22-333", &salt, &b);
    assert!(hex::encode(server.public_key()).starts_with("7cdd337e1519817c82664f356ecbb552dc3f6e2105a600ddb0d667955a8ec921"));
    let client = srp::Client::<sha2::Sha512>::new(srp::Group::hap(), &a);
    let (m1, m2, k) = client.proof(&salt, "Pair-Setup", "111-22-333", &server.public_key());
    assert_eq!(
        hex::encode(&m1),
        "6baa72476143b27c4413e008cc74e103c45d4301538c4159d4ffc54649e1259bfab7b331ddf673e657acdf05634d2149dc935d00a565cf59d24662ede5e3dc6a"
    );
    assert_eq!(
        hex::encode(&m2),
        "5ebeed939d94a1c560c77693627f907f829d0549b349bdab97dc1bf26ef02c3105ba2edc8f18839d43a3ed943e1205d9a05b8daef5ca38625aecb6722c6db2c2"
    );
    assert_eq!(
        hex::encode(&k),
        "fe570e0ff6042b173c67b9a292ffe337425f265e298c043c0dd5baeed4cf10d2860b338888f6132f3005f941adfd68c6b7d286fb2793eb623bdd3aeb0ef35ee9"
    );
    assert_eq!(server.verify(&client.public_key(), &m1).as_deref(), Some(&m2[..]));
    assert_eq!(server.session_key(), Some(&k[..]));
    // Wrong password → proof mismatch.
    let (bad, _, _) = client.proof(&salt, "Pair-Setup", "111-22-334", &server.public_key());
    let mut server2 = srp::Server::<sha2::Sha512>::new(srp::Group::hap(), "Pair-Setup", "111-22-333", &salt, &b);
    assert!(server2.verify(&client.public_key(), &bad).is_none());
    // A = 0 is rejected.
    assert!(server2.verify(&[0u8; 384], &m1).is_none());
}

#[test]
fn setup_uri_and_identity() {
    let mut p = Persist::generate();
    assert_eq!(p.pairing_id.len(), 17);
    assert!(p.setup_code.len() == 10 && p.setup_code.chars().filter(|c| *c == '-').count() == 2);
    p.setup_code = "518-08-582".into();
    p.setup_id = "1QJ8".into();
    let uri = p.setup_uri(2);
    assert!(uri.starts_with("X-HM://") && uri.ends_with("1QJ8"));
    // Decode the base-36 payload back: category, IP flag, code.
    let payload = u64::from_str_radix(&uri[7..16], 36).unwrap();
    assert_eq!(payload >> 31, 2);
    assert_eq!((payload >> 27) & 0xF, 2, "flags = IP");
    assert_eq!(payload & 0x7FF_FFFF, 51808582);
    let before = p.pairing_id.clone();
    p.pairings.insert("x".into(), pairing::Controller { ltpk: "00".into(), admin: true });
    p.reset();
    assert!(p.pairings.is_empty() && p.pairing_id != before);
}

// ------------------------------------------------------------------ in-test controller

struct Controller {
    id: String,
    sk: SigningKey,
}

impl Controller {
    fn new(id: &str, seed: u8) -> Self {
        Self { id: id.into(), sk: SigningKey::from_bytes(&[seed; 32]) }
    }
}

/// Minimal HAP HTTP client (plain until pair-verify, then encrypted).
struct Client {
    stream: TcpStream,
    enc: Option<(Cipher, Cipher)>,
    buf: Vec<u8>,
    raw: Vec<u8>,
}

impl Client {
    async fn connect(port: u16) -> Self {
        Self { stream: TcpStream::connect(("127.0.0.1", port)).await.unwrap(), enc: None, buf: vec![], raw: vec![] }
    }

    async fn fill(&mut self) {
        let mut tmp = [0u8; 4096];
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), self.stream.read(&mut tmp)).await.expect("read timeout").unwrap();
        assert!(n > 0, "connection closed");
        match self.enc.as_mut() {
            Some((_, rd)) => {
                // Frames may straddle reads: undecoded bytes stay in `raw`.
                self.raw.extend_from_slice(&tmp[..n]);
                let plain = rd.decrypt(&mut self.raw).unwrap();
                self.buf.extend(plain);
            }
            None => self.buf.extend_from_slice(&tmp[..n]),
        }
    }

    /// Read one HTTP-ish message: (status line, body).
    async fn message(&mut self) -> (String, Vec<u8>) {
        loop {
            if let Some(end) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&self.buf[..end]).to_string();
                let len =
                    head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                if self.buf.len() >= end + 4 + len {
                    let body = self.buf[end + 4..end + 4 + len].to_vec();
                    self.buf.drain(..end + 4 + len);
                    return (head.lines().next().unwrap().to_owned(), body);
                }
            }
            self.fill().await;
        }
    }

    async fn request(&mut self, method: &str, path: &str, ct: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut msg = format!("{method} {path} HTTP/1.1\r\nHost: test\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        msg.extend_from_slice(body);
        let out = match self.enc.as_mut() {
            Some((wr, _)) => wr.encrypt(&msg),
            None => msg,
        };
        self.stream.write_all(&out).await.unwrap();
        loop {
            let (line, body) = self.message().await;
            if line.starts_with("EVENT/") {
                continue;
            }
            return (line.split(' ').nth(1).unwrap().parse().unwrap(), body);
        }
    }

    async fn tlv(&mut self, path: &str, items: &[(u8, &[u8])]) -> Tlv {
        let (status, body) = self.request("POST", path, "application/pairing+tlv8", &tlv::encode(items)).await;
        assert_eq!(status, 200);
        Tlv::parse(&body).unwrap()
    }

    async fn json(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let b = body.map(|v| v.to_string().into_bytes()).unwrap_or_default();
        let (status, body) = self.request(method, path, "application/hap+json", &b).await;
        (status, if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() })
    }

    async fn pair_setup(&mut self, code: &str, c: &Controller) -> Result<Vec<u8>, u8> {
        let m2 = self.tlv("/pair-setup", &[(tlv::STATE, &[1]), (tlv::METHOD, &[0])]).await;
        if let Some(e) = m2.byte(tlv::ERROR) {
            return Err(e);
        }
        let salt = m2.get(tlv::SALT).unwrap().to_vec();
        let b = m2.get(tlv::PUBLIC_KEY).unwrap().to_vec();
        let srp_c = srp::Client::<sha2::Sha512>::new(srp::Group::hap(), &[0x42; 32]);
        let (m1, m2_expect, k) = srp_c.proof(&salt, "Pair-Setup", code, &b);
        let m4 = self.tlv("/pair-setup", &[(tlv::STATE, &[3]), (tlv::PUBLIC_KEY, &srp_c.public_key()), (tlv::PROOF, &m1)]).await;
        if let Some(e) = m4.byte(tlv::ERROR) {
            return Err(e);
        }
        assert_eq!(m4.get(tlv::PROOF).unwrap(), &m2_expect[..]);
        let enc_key = hkdf(&k, b"Pair-Setup-Encrypt-Salt", b"Pair-Setup-Encrypt-Info");
        let x = hkdf(&k, b"Pair-Setup-Controller-Sign-Salt", b"Pair-Setup-Controller-Sign-Info");
        let ltpk = c.sk.verifying_key().to_bytes();
        let sig = c.sk.sign(&[&x[..], c.id.as_bytes(), &ltpk].concat()).to_bytes();
        let sub = tlv::encode(&[(tlv::IDENTIFIER, c.id.as_bytes()), (tlv::PUBLIC_KEY, &ltpk), (tlv::SIGNATURE, &sig)]);
        let m6 = self.tlv("/pair-setup", &[(tlv::STATE, &[5]), (tlv::ENCRYPTED_DATA, &seal(&enc_key, b"PS-Msg05", &sub))]).await;
        assert_eq!(m6.byte(tlv::STATE), Some(6));
        let plain = open(&enc_key, b"PS-Msg06", m6.get(tlv::ENCRYPTED_DATA).unwrap()).expect("M6 decrypts");
        let sub = Tlv::parse(&plain).unwrap();
        let acc_ltpk = sub.get(tlv::PUBLIC_KEY).unwrap().to_vec();
        let acc_id = sub.get(tlv::IDENTIFIER).unwrap();
        let ax = hkdf(&k, b"Pair-Setup-Accessory-Sign-Salt", b"Pair-Setup-Accessory-Sign-Info");
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&acc_ltpk.clone().try_into().unwrap()).unwrap();
        let sig = ed25519_dalek::Signature::from_bytes(&sub.get(tlv::SIGNATURE).unwrap().try_into().unwrap());
        vk.verify_strict(&[&ax[..], acc_id, &acc_ltpk].concat(), &sig).expect("accessory signature");
        Ok(acc_ltpk)
    }

    async fn pair_verify(&mut self, c: &Controller, acc_ltpk: &[u8]) -> Result<(), u8> {
        let eph = x25519_dalek::StaticSecret::from([0x33u8; 32]);
        let our_pub = x25519_dalek::PublicKey::from(&eph).to_bytes();
        let m2 = self.tlv("/pair-verify", &[(tlv::STATE, &[1]), (tlv::PUBLIC_KEY, &our_pub)]).await;
        let their: [u8; 32] = m2.get(tlv::PUBLIC_KEY).unwrap().try_into().unwrap();
        let shared = eph.diffie_hellman(&x25519_dalek::PublicKey::from(their)).to_bytes();
        let key = hkdf(&shared, b"Pair-Verify-Encrypt-Salt", b"Pair-Verify-Encrypt-Info");
        let sub = Tlv::parse(&open(&key, b"PV-Msg02", m2.get(tlv::ENCRYPTED_DATA).unwrap()).unwrap()).unwrap();
        let acc_id = sub.get(tlv::IDENTIFIER).unwrap();
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&acc_ltpk.try_into().unwrap()).unwrap();
        let sig = ed25519_dalek::Signature::from_bytes(&sub.get(tlv::SIGNATURE).unwrap().try_into().unwrap());
        vk.verify_strict(&[&their[..], acc_id, &our_pub].concat(), &sig).expect("accessory verify signature");
        let sig = c.sk.sign(&[&our_pub[..], c.id.as_bytes(), &their].concat()).to_bytes();
        let sub = tlv::encode(&[(tlv::IDENTIFIER, c.id.as_bytes()), (tlv::SIGNATURE, &sig)]);
        let m4 = self.tlv("/pair-verify", &[(tlv::STATE, &[3]), (tlv::ENCRYPTED_DATA, &seal(&key, b"PV-Msg03", &sub))]).await;
        if let Some(e) = m4.byte(tlv::ERROR) {
            return Err(e);
        }
        let write = hkdf(&shared, b"Control-Salt", b"Control-Write-Encryption-Key");
        let read = hkdf(&shared, b"Control-Salt", b"Control-Read-Encryption-Key");
        self.enc = Some((Cipher::new(write), Cipher::new(read)));
        Ok(())
    }
}

fn attrs(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap()
}

async fn test_hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    hub.set_state("light.desk", "off", attrs(json!({"friendly_name": "Desk", "brightness": 0, "supported_color_modes": ["hs", "color_temp"], "min_color_temp_kelvin": 2000, "max_color_temp_kelvin": 6500})), Context::new());
    hub.set_state("sensor.temp", "21.5", attrs(json!({"friendly_name": "Temp", "device_class": "temperature", "unit_of_measurement": "°C"})), Context::new());
    hub.set_state("sensor.power", "100", attrs(json!({"friendly_name": "Power", "device_class": "power"})), Context::new());
    hub.set_state("media_player.tv", "on", attrs(json!({"friendly_name": "TV", "device_class": "tv", "source_list": ["HDMI 1", "Netflix"], "source": "Netflix", "supported_features": 4 | 8 | 128 | 256 | 1024 | 2048})), Context::new());
    (hub, d)
}

async fn start(hub: &Arc<Hub>, entry: &str, entity: Option<String>) -> (Arc<Bridge>, u16, tokio::task::JoinHandle<()>) {
    let bridge = Bridge::new(hub.clone(), entry, "Test Bridge", 0, entity, Filter::default(), None);
    bridge.rebuild();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let h = tokio::spawn(super::server::serve(bridge.clone(), listener));
    (bridge, port, h)
}

#[tokio::test]
async fn pair_setup_max_tries_and_stalled_setup_released() {
    let (hub, _d) = test_hub().await;
    let (bridge, port, server) = start(&hub, "e_tries", None).await;
    let code = bridge.persist.lock().setup_code.clone();
    let ios = Controller::new("11111111-2222-3333-4444-555555555555", 7);
    // Wrong codes are counted and persisted.
    let mut c = Client::connect(port).await;
    assert_eq!(c.pair_setup("000-11-222", &ios).await, Err(tlv::ERR_AUTHENTICATION));
    assert_eq!(bridge.persist.lock().failed_setups, 1);
    let stored: Persist = hub.storage.get(&super::bridge::storage_key("e_tries")).unwrap().unwrap();
    assert_eq!(stored.failed_setups, 1);
    // At the limit even the right code gets MaxTries, until a reset.
    bridge.persist.lock().failed_setups = pairing::MAX_SETUP_TRIES - 1;
    assert_eq!(c.pair_setup("000-11-222", &ios).await, Err(tlv::ERR_AUTHENTICATION));
    assert_eq!(c.pair_setup(&code, &ios).await, Err(tlv::ERR_MAX_TRIES));
    bridge.reset_pairing();
    let code = bridge.persist.lock().setup_code.clone();
    assert_eq!(bridge.persist.lock().failed_setups, 0);

    // A client stalling after M1 holds pair-setup only until the idle limit.
    // Only `stall` gets the short limit: a connection takes the limit when it starts, and
    // the honest clients below need the real one, since the SRP math between their
    // messages can outlast a short limit on a slow machine without being a stall.
    use std::sync::atomic::Ordering::Relaxed;
    bridge.idle_before_verify_ms.store(1000, Relaxed);
    let mut stall = Client::connect(port).await;
    let m2 = stall.tlv("/pair-setup", &[(tlv::STATE, &[1]), (tlv::METHOD, &[0])]).await;
    assert!(m2.byte(tlv::ERROR).is_none());
    // M2 came back, so the server has started `stall` and read its limit.
    bridge.idle_before_verify_ms.store(super::server::IDLE_BEFORE_VERIFY.as_millis() as u64, Relaxed);
    let mut other = Client::connect(port).await;
    assert_eq!(other.pair_setup(&code, &ios).await, Err(tlv::ERR_BUSY));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while bridge.setup_owner.lock().is_some() {
        assert!(tokio::time::Instant::now() < deadline, "stalled setup not released within 10s");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let mut again = Client::connect(port).await;
    assert!(again.pair_setup(&code, &ios).await.is_ok());
    server.abort();
}

#[tokio::test]
async fn full_pair_setup_verify_session_and_events() {
    let (hub, _d) = test_hub().await;
    let (bridge, port, server) = start(&hub, "e1", None).await;
    let code = bridge.persist.lock().setup_code.clone();
    let ios = Controller::new("11111111-2222-3333-4444-555555555555", 7);

    // Protected endpoints need a session.
    let mut c = Client::connect(port).await;
    let (st, _) = c.json("GET", "/accessories", None).await;
    assert_eq!(st, 470);

    // Wrong code → Authentication error, nothing stored.
    assert_eq!(c.pair_setup("000-11-222", &ios).await, Err(tlv::ERR_AUTHENTICATION));
    assert!(!bridge.persist.lock().is_paired());

    let ltpk = c.pair_setup(&code, &ios).await.unwrap();
    assert!(bridge.persist.lock().pairings.get(&ios.id).is_some_and(|p| p.admin));
    // Persisted to storage (survives restart).
    let stored: Persist = hub.storage.get(&super::bridge::storage_key("e1")).unwrap().unwrap();
    assert!(stored.pairings.contains_key(&ios.id));
    // Second pair-setup once paired → Unavailable.
    let mut c2 = Client::connect(port).await;
    assert_eq!(c2.pair_setup(&code, &ios).await, Err(tlv::ERR_UNAVAILABLE));

    // Unknown controller cannot verify.
    let stranger = Controller::new("99999999-0000-0000-0000-000000000000", 9);
    assert_eq!(c2.pair_verify(&stranger, &ltpk).await, Err(tlv::ERR_AUTHENTICATION));

    let mut s = Client::connect(port).await;
    s.pair_verify(&ios, &ltpk).await.unwrap();
    let (st, accs) = s.json("GET", "/accessories", None).await;
    assert_eq!(st, 200);
    let list = accs["accessories"].as_array().unwrap();
    assert_eq!(list[0]["aid"], 1, "bridge accessory first");
    // TV needs accessory mode; power sensor unsupported → light + temp.
    assert_eq!(list.len(), 3);
    let db = bridge.db.read().clone();
    assert_eq!(db.needs_accessory_mode, vec!["media_player.tv".to_string()]);
    let light = db.accessories.iter().find(|a| a.entity_id.as_deref() == Some("light.desk")).unwrap().clone();
    let on = light.chars().find(|c| c.ty == ch::ON).unwrap().iid;
    let bri = light.chars().find(|c| c.ty == ch::BRIGHTNESS).unwrap().iid;

    // GET with metadata.
    let (st, v) = s.json("GET", &format!("/characteristics?id={0}.{on},{0}.{bri}&meta=1&perms=1&type=1&ev=1", light.aid), None).await;
    assert_eq!(st, 200);
    assert_eq!(v["characteristics"][0]["value"], json!(false));
    assert_eq!(v["characteristics"][0]["ev"], json!(false));
    assert_eq!(v["characteristics"][1]["unit"], json!("percentage"));
    // Unknown iid → 207 with status.
    let (st, v) = s.json("GET", &format!("/characteristics?id={}.999", light.aid), None).await;
    assert_eq!(st, 207);
    assert_eq!(v["characteristics"][0]["status"], json!(-70409));

    // Subscribe, then a hub state change arrives as an EVENT.
    let (st, _) = s
        .json(
            "PUT",
            "/characteristics",
            Some(json!({"characteristics": [{"aid": light.aid, "iid": on, "ev": true}, {"aid": light.aid, "iid": bri, "ev": true}]})),
        )
        .await;
    assert_eq!(st, 204);
    let ns = hub.set_state("light.desk", "on", attrs(json!({"friendly_name": "Desk", "brightness": 128, "supported_color_modes": ["hs", "color_temp"], "min_color_temp_kelvin": 2000, "max_color_temp_kelvin": 6500})), Context::new()).unwrap();
    assert!(!bridge.on_state(&ns));
    let (line, body) = s.message().await;
    assert!(line.starts_with("EVENT/1.0 200 OK"));
    let ev: Value = serde_json::from_slice(&body).unwrap();
    let vals: Vec<(u64, Value)> = ev["characteristics"].as_array().unwrap().iter().map(|c| (c["iid"].as_u64().unwrap(), c["value"].clone())).collect();
    assert!(vals.contains(&(on, json!(true))));
    assert!(vals.contains(&(bri, json!(50))));

    // Write: read-only characteristic rejected; valid write accepted (204).
    let temp = db.accessories.iter().find(|a| a.entity_id.as_deref() == Some("sensor.temp")).unwrap();
    let t_iid = temp.chars().find(|c| c.ty == ch::CURRENT_TEMPERATURE).unwrap().iid;
    let (st, v) = s.json("PUT", "/characteristics", Some(json!({"characteristics": [{"aid": temp.aid, "iid": t_iid, "value": 5}]}))).await;
    assert_eq!(st, 207);
    assert_eq!(v["characteristics"][0]["status"], json!(-70404));
    let (st, _) = s.json("PUT", "/characteristics", Some(json!({"characteristics": [{"aid": light.aid, "iid": on, "value": false}]}))).await;
    assert_eq!(st, 204);

    // /pairings: list, add a second (non-admin) controller, remove it.
    let lst = s.tlv("/pairings", &[(tlv::STATE, &[1]), (tlv::METHOD, &[5])]).await;
    assert_eq!(lst.get(tlv::IDENTIFIER), Some(ios.id.as_bytes()));
    let guest = Controller::new("guest", 3);
    let r = s
        .tlv(
            "/pairings",
            &[
                (tlv::STATE, &[1]),
                (tlv::METHOD, &[3]),
                (tlv::IDENTIFIER, guest.id.as_bytes()),
                (tlv::PUBLIC_KEY, &guest.sk.verifying_key().to_bytes()),
                (tlv::PERMISSIONS, &[0]),
            ],
        )
        .await;
    assert_eq!(r.byte(tlv::ERROR), None);
    let lst = s.tlv("/pairings", &[(tlv::STATE, &[1]), (tlv::METHOD, &[5])]).await;
    assert_eq!(lst.0.iter().filter(|(t, _)| *t == tlv::SEPARATOR).count(), 1);

    // The guest can verify but not manage pairings.
    let mut g = Client::connect(port).await;
    g.pair_verify(&guest, &ltpk).await.unwrap();
    let r = g.tlv("/pairings", &[(tlv::STATE, &[1]), (tlv::METHOD, &[5])]).await;
    assert_eq!(r.byte(tlv::ERROR), Some(tlv::ERR_AUTHENTICATION));
    let r = s.tlv("/pairings", &[(tlv::STATE, &[1]), (tlv::METHOD, &[4]), (tlv::IDENTIFIER, guest.id.as_bytes())]).await;
    assert_eq!(r.byte(tlv::ERROR), None);
    // Removed controller's session is closed.
    let mut tmp = [0u8; 16];
    let n = tokio::time::timeout(std::time::Duration::from_secs(3), g.stream.read(&mut tmp)).await.unwrap().unwrap_or(0);
    assert_eq!(n, 0, "guest session closed");

    // Removing the last admin unpairs the accessory.
    let r = s.tlv("/pairings", &[(tlv::STATE, &[1]), (tlv::METHOD, &[4]), (tlv::IDENTIFIER, ios.id.as_bytes())]).await;
    assert_eq!(r.byte(tlv::ERROR), None);
    assert!(!bridge.persist.lock().is_paired());
    server.abort();
}

#[tokio::test]
async fn accessory_mode_tv_with_inputs_and_remote_keys() {
    let (hub, _d) = test_hub().await;
    let (bridge, _port, server) = start(&hub, "tv", Some("media_player.tv".into())).await;
    let db = bridge.db.read().clone();
    assert_eq!(db.accessories.len(), 1);
    let tv = &db.accessories[0];
    assert_eq!((tv.aid, tv.kind, tv.category), (1, "tv", 31));
    assert_eq!(bridge.category(), 31);
    let inputs: Vec<_> = tv.services.iter().filter(|s| s.ty == super::model::svc::INPUT_SOURCE).collect();
    assert_eq!(inputs.len(), 2);
    let tvs = tv.services.iter().find(|s| s.ty == super::model::svc::TELEVISION).unwrap();
    assert_eq!(tvs.links.len(), 3, "2 inputs + speaker linked");
    let active_id = tv.chars().find(|c| c.ty == ch::ACTIVE_IDENTIFIER).unwrap();
    assert_eq!(bridge.value(tv, active_id), json!(2));
    let st = hub.states.get("media_player.tv").unwrap();
    let calls = mapping::write(tv, &st, &[("active_identifier", json!(1))], &|_| None);
    assert_eq!(calls[0].service, "select_source");
    assert_eq!(calls[0].data["source"], json!("HDMI 1"));
    let calls = mapping::write(tv, &st, &[("remote_key", json!(11))], &|_| None);
    assert_eq!(calls[0].service, "media_play_pause");
    let calls = mapping::write(tv, &st, &[("volume_selector", json!(1))], &|_| None);
    assert_eq!(calls[0].service, "volume_down");
    // No remote on the device → arrow keys have no target.
    assert!(mapping::write(tv, &st, &[("remote_key", json!(4))], &|_| None).is_empty());
    let mut with_remote = tv.clone();
    with_remote.remote = Some("remote.tv".into());
    let calls = mapping::write(&with_remote, &st, &[("remote_key", json!(4))], &|_| None);
    assert_eq!((calls[0].domain.as_str(), calls[0].service.as_str(), calls[0].entity_id.as_str()), ("remote", "send_command", "remote.tv"));
    assert_eq!(calls[0].data["command"], json!(["UP"]));
    server.abort();
}

#[tokio::test]
async fn stable_aids_and_config_number() {
    let (hub, _d) = test_hub().await;
    let bridge = Bridge::new(hub.clone(), "e2", "B", 0, None, Filter::default(), None);
    bridge.rebuild();
    let c1 = bridge.persist.lock().config_num;
    let aid_light = bridge.persist.lock().aids["light.desk"];
    assert!(!bridge.rebuild(), "same structure → same c#");
    hub.set_state("switch.fan", "off", attrs(json!({"friendly_name": "Fan switch"})), Context::new());
    assert!(bridge.rebuild());
    assert_eq!(bridge.persist.lock().config_num, c1 + 1);
    // Reload from storage: same AIDs.
    let again = Bridge::new(hub.clone(), "e2", "B", 0, None, Filter::default(), None);
    again.rebuild();
    assert_eq!(again.persist.lock().aids["light.desk"], aid_light);
    assert!(again.persist.lock().aids.contains_key("switch.fan"));
    hub.states.remove("switch.fan", Context::new());
    assert!(again.rebuild());
    // Freed entity keeps its AID reserved.
    assert!(again.persist.lock().aids.contains_key("switch.fan"));
}

#[tokio::test]
async fn bridge_limit_is_150_accessories() {
    let (hub, _d) = test_hub().await;
    for i in 0..160 {
        hub.set_state(&format!("switch.s{i:03}"), "off", attrs(json!({})), Context::new());
    }
    let bridge = Bridge::new(hub.clone(), "big", "B", 0, None, Filter::default(), None);
    bridge.rebuild();
    let db = bridge.db.read().clone();
    assert_eq!(db.accessories.len(), 150);
    assert_eq!(db.truncated.len(), 162 - 149);
}

// ------------------------------------------------------------------ mapping

fn state(id: &str, st: &str, a: Value) -> State {
    let now = chrono::Utc::now();
    State { entity_id: id.into(), state: st.into(), attributes: attrs(a), last_changed: now, last_updated: now, context: Context::new() }
}

fn values(acc: &super::model::Accessory, s: &State) -> std::collections::HashMap<&'static str, Value> {
    acc.chars()
        .filter_map(|c| match c.bind {
            Bind::Role(r) if c.readable() => Some((r, c.coerce(&mapping::read(acc, r, s)))),
            _ => None,
        })
        .collect()
}

#[test]
fn light_roundtrip() {
    let s =
        state("light.l", "on", json!({"brightness": 255, "hs_color": [120.0, 50.0], "color_temp_kelvin": 4000, "supported_color_modes": ["hs", "color_temp"]}));
    let acc = mapping::build(2, &s, None, "1").unwrap();
    assert_eq!(acc.services[0].iid, 1, "accessory information first");
    let v = values(&acc, &s);
    assert_eq!(v["on"], json!(true));
    assert_eq!(v["brightness"], json!(100));
    assert_eq!(v["hue"], json!(120.0));
    assert_eq!(v["saturation"], json!(50.0));
    assert_eq!(v["color_temp"], json!(250));
    let calls = mapping::write(&acc, &s, &[("brightness", json!(40))], &|_| None);
    assert_eq!(
        calls,
        vec![mapping::Call { domain: "light".into(), service: "turn_on".into(), entity_id: "light.l".into(), data: attrs(json!({"brightness_pct": 40.0})) }]
    );
    // Hue alone pairs with the last known saturation.
    let calls = mapping::write(&acc, &s, &[("hue", json!(200.0))], &|r| (r == "saturation").then(|| json!(80.0)));
    assert_eq!(calls[0].data["hs_color"], json!([200.0, 80.0]));
    let calls = mapping::write(&acc, &s, &[("color_temp", json!(500))], &|_| None);
    assert_eq!(calls[0].data["color_temp_kelvin"], json!(2000.0));
    let calls = mapping::write(&acc, &s, &[("on", json!(0))], &|_| None);
    assert_eq!(calls[0].service, "turn_off");
    // RGB-only state reads as hue/saturation.
    let s = state("light.l", "on", json!({"rgb_color": [255, 0, 0], "supported_color_modes": ["rgb"]}));
    let acc = mapping::build(2, &s, None, "1").unwrap();
    let v = values(&acc, &s);
    assert_eq!((v["hue"].clone(), v["saturation"].clone()), (json!(0.0), json!(100.0)));
    // On/off only light: no brightness.
    let s = state("light.o", "off", json!({"supported_color_modes": ["onoff"]}));
    assert!(mapping::build(2, &s, None, "1").unwrap().chars().all(|c| c.ty != ch::BRIGHTNESS));
}

#[test]
fn thermostat_roundtrip_with_fahrenheit() {
    let s = state(
        "climate.t",
        "heat_cool",
        json!({"current_temperature": 68.0, "target_temp_low": 64.4, "target_temp_high": 75.2, "hvac_modes": ["off", "heat", "cool", "heat_cool"], "hvac_action": "cooling", "min_temp": 45, "max_temp": 95, "unit_of_measurement": "°F", "supported_features": 2 | 1, "current_humidity": 40}),
    );
    let acc = mapping::build(2, &s, None, "1").unwrap();
    let v = values(&acc, &s);
    assert_eq!(v["hc_current"], json!(2));
    assert_eq!(v["hc_target"], json!(3));
    assert_eq!(v["current_temp"], json!(20.0));
    assert_eq!(v["temp_low"], json!(18.0));
    assert_eq!(v["temp_high"], json!(24.0));
    assert_eq!(v["units"], json!(1));
    assert_eq!(v["humidity"], json!(40.0));
    let target = acc.chars().find(|c| c.ty == ch::TARGET_HC).unwrap();
    assert_eq!(target.valid, Some(vec![0, 1, 2, 3]));
    assert!(target.accept(&json!(4)).is_none());
    let calls = mapping::write(&acc, &s, &[("hc_target", json!(3)), ("temp_low", json!(20.0))], &|r| (r == "temp_high").then(|| json!(25.0)));
    assert_eq!(calls[0].data["hvac_mode"], json!("heat_cool"));
    assert_eq!(calls[1].data["target_temp_low"], json!(68.0));
    assert_eq!(calls[1].data["target_temp_high"], json!(77.0));
}

#[test]
fn thermostat_honours_temperature_unit_only() {
    // A °F thermostat exposing only `temperature_unit` (older Z-Wave JS mapping).
    let s = state(
        "climate.f",
        "heat",
        json!({"current_temperature": 68.0, "temperature": 70.0, "hvac_modes": ["off", "heat"], "min_temp": 45, "max_temp": 90, "temperature_unit": "°F", "supported_features": 1}),
    );
    let acc = mapping::build(2, &s, None, "1").unwrap();
    let v = values(&acc, &s);
    assert_eq!(v["current_temp"], json!(20.0));
    assert_eq!(v["units"], json!(1));
    let calls = mapping::write(&acc, &s, &[("target_temp", json!(21.0))], &|_| None);
    assert_eq!(calls[0].data["temperature"], json!(69.8));
}

#[test]
fn absurd_color_temp_limits_do_not_panic() {
    let s = state(
        "light.k",
        "on",
        json!({"supported_color_modes": ["color_temp"], "color_temp_kelvin": 3000, "min_color_temp_kelvin": 1e7, "max_color_temp_kelvin": 1e3}),
    );
    let acc = mapping::build(2, &s, None, "1").unwrap();
    let _ = values(&acc, &s);
}

#[test]
fn covers_locks_fans_alarm_valve_and_sensors() {
    let garage = state("cover.g", "opening", json!({"device_class": "garage"}));
    let acc = mapping::build(2, &garage, None, "1").unwrap();
    let v = values(&acc, &garage);
    assert_eq!((v["door_current"].clone(), v["door_target"].clone()), (json!(2), json!(0)));
    assert_eq!(mapping::write(&acc, &garage, &[("door_target", json!(1))], &|_| None)[0].service, "close_cover");

    let blind = state("cover.b", "open", json!({"current_position": 30, "supported_features": 4}));
    let acc = mapping::build(2, &blind, None, "1").unwrap();
    assert_eq!(values(&acc, &blind)["position"], json!(30));
    let c = &mapping::write(&acc, &blind, &[("target_position", json!(70))], &|_| None)[0];
    assert_eq!((c.service.as_str(), c.data["position"].clone()), ("set_cover_position", json!(70.0)));

    let lock = state("lock.l", "locking", json!({}));
    let acc = mapping::build(2, &lock, None, "1").unwrap();
    let v = values(&acc, &lock);
    assert_eq!((v["lock_current"].clone(), v["lock_target"].clone()), (json!(0), json!(1)));
    assert_eq!(mapping::write(&acc, &lock, &[("lock_target", json!(0))], &|_| None)[0].service, "unlock");

    let fan =
        state("fan.f", "on", json!({"percentage": 50, "percentage_step": 25, "direction": "reverse", "oscillating": true, "supported_features": 1 | 2 | 4}));
    let acc = mapping::build(2, &fan, None, "1").unwrap();
    let v = values(&acc, &fan);
    assert_eq!((v["speed"].clone(), v["direction"].clone(), v["oscillate"].clone()), (json!(50.0), json!(1), json!(1)));
    let calls = mapping::write(&acc, &fan, &[("speed", json!(75)), ("oscillate", json!(0))], &|_| None);
    assert_eq!(calls[0].data["percentage"], json!(75.0));
    assert_eq!(calls[1].data["oscillating"], json!(false));
    assert_eq!(mapping::write(&acc, &fan, &[("active", json!(0))], &|_| None)[0].service, "turn_off");

    let alarm = state("alarm_control_panel.a", "armed_night", json!({}));
    let acc = mapping::build(2, &alarm, None, "1").unwrap();
    assert_eq!(values(&acc, &alarm)["alarm_current"], json!(2));
    assert_eq!(mapping::write(&acc, &alarm, &[("alarm_target", json!(3))], &|_| None)[0].service, "alarm_disarm");

    let valve = state("valve.v", "open", json!({}));
    let acc = mapping::build(2, &valve, None, "1").unwrap();
    assert_eq!(values(&acc, &valve)["active"], json!(1));
    assert_eq!(mapping::write(&acc, &valve, &[("active", json!(0))], &|_| None)[0].service, "close_valve");

    let scene = state("scene.s", "unknown", json!({}));
    let acc = mapping::build(2, &scene, None, "1").unwrap();
    assert_eq!(values(&acc, &scene)["on"], json!(false));
    assert_eq!(mapping::write(&acc, &scene, &[("on", json!(true))], &|_| None)[0].service, "turn_on");
    let button = state("button.b", "unknown", json!({}));
    let acc = mapping::build(2, &button, None, "1").unwrap();
    assert_eq!(mapping::write(&acc, &button, &[("on", json!(true))], &|_| None)[0].service, "press");

    let door = state("binary_sensor.d", "on", json!({"device_class": "door"}));
    let acc = mapping::build(2, &door, None, "1").unwrap();
    assert!(acc.services.iter().any(|s| s.ty == super::model::svc::CONTACT));
    assert_eq!(values(&acc, &door)["on_u8"], json!(1));
    let motion = state("binary_sensor.m", "on", json!({"device_class": "motion"}));
    assert_eq!(values(&mapping::build(2, &motion, None, "1").unwrap(), &motion)["on"], json!(true));

    let tf = state("sensor.t", "212", json!({"device_class": "temperature", "unit_of_measurement": "°F"}));
    assert_eq!(values(&mapping::build(2, &tf, None, "1").unwrap(), &tf)["state_temp"], json!(100.0));
    let co2 = state("sensor.c", "1200", json!({"device_class": "carbon_dioxide"}));
    assert_eq!(values(&mapping::build(2, &co2, None, "1").unwrap(), &co2)["co2_detected"], json!(1));
    let pm = state("sensor.p", "40", json!({"device_class": "pm25"}));
    assert_eq!(values(&mapping::build(2, &pm, None, "1").unwrap(), &pm)["air_quality"], json!(3));
    let bat = state("sensor.b", "15", json!({"device_class": "battery"}));
    assert_eq!(values(&mapping::build(2, &bat, None, "1").unwrap(), &bat)["low_battery"], json!(1));
    let lux = state("sensor.l", "0", json!({"device_class": "illuminance"}));
    assert_eq!(values(&mapping::build(2, &lux, None, "1").unwrap(), &lux)["lux"], json!(0.0001));
    assert!(mapping::build(2, &state("sensor.e", "1", json!({"device_class": "energy"})), None, "1").is_none());
    assert!(mapping::build(2, &state("camera.c", "idle", json!({})), None, "1").is_none());
}

#[test]
fn entity_filter_semantics() {
    let f = Filter::default();
    assert!(f.matches("light.a", &[]));
    let f = Filter::from_options(&attrs(json!({"include_domains": ["light"], "exclude_entities": ["light.b"], "include_entities": ["switch.x"]})));
    assert!(f.matches("light.a", &[]));
    assert!(!f.matches("light.b", &[]));
    assert!(f.matches("switch.x", &[]));
    assert!(!f.matches("switch.y", &[]));
    let f = Filter::from_options(&attrs(json!({"include_areas": "Kitchen, Office", "exclude_domains": ["sensor"]})));
    assert!(f.matches("light.a", &["kitchen".into(), "Kitchen".into()]));
    assert!(!f.matches("light.a", &["garage".into()]));
    assert!(!f.matches("sensor.t", &["kitchen".into()]));
    let f = Filter::from_options(&attrs(json!({"exclude_areas": ["Garage"]})));
    assert!(!f.matches("light.g", &["garage_id".into(), "Garage".into()]));
    assert!(f.matches("light.k", &[]));
}

#[test]
fn session_framing_splits_and_detects_tampering() {
    let key = [9u8; 32];
    let (mut tx, mut rx) = (Cipher::new(key), Cipher::new(key));
    let msg: Vec<u8> = (0..2500u32).map(|i| i as u8).collect();
    let mut wire = tx.encrypt(&msg);
    assert_eq!(wire.len(), 2500 + 3 * (2 + 16));
    // Partial delivery: nothing decoded until a frame is complete.
    let mut part: Vec<u8> = wire.drain(..100).collect();
    assert!(rx.decrypt(&mut part).unwrap().is_empty());
    part.extend(wire);
    assert_eq!(rx.decrypt(&mut part).unwrap(), msg);
    assert!(part.is_empty());
    let mut bad = tx.encrypt(b"hello");
    bad[4] ^= 1;
    assert!(rx.decrypt(&mut bad).is_err());
}

#[test]
fn remotes_need_activity_support() {
    assert!(mapping::kind(&state("remote.ir", "on", json!({"supported_features": 1})), None).is_none());
    assert_eq!(mapping::kind(&state("remote.hub", "on", json!({"supported_features": 4, "activity_list": ["Watch TV"]})), None), Some("remote_tv"));
}

#[tokio::test]
async fn status_redacts_secrets_for_non_admins() {
    let (hub, _d) = test_hub().await;
    let bridge = Bridge::new(hub.clone(), "redact", "B", 0, None, Filter::default(), None);
    bridge.rebuild();
    super::BRIDGES.lock().insert("redact".into(), bridge.clone());
    let admin = super::status("redact", true).unwrap();
    let user = super::status("redact", false).unwrap();
    super::BRIDGES.lock().remove("redact");
    let code = bridge.persist.lock().setup_code.clone();
    assert_eq!(admin["setup_code"], json!(code));
    assert!(admin["setup_uri"].as_str().unwrap().starts_with("X-HM://"));
    for k in ["setup_code", "setup_uri", "controllers"] {
        assert!(user.get(k).is_none(), "{k} leaked to a non-admin");
    }
    assert!(!user.to_string().contains(&code));
    // Pairing secrets never appear in any status.
    let ltsk = bridge.persist.lock().ltsk.clone();
    assert!(!admin.to_string().contains(&ltsk));
}

// ------------------------------------------------------------------ security (#48)

/// Hub with sensitive and ordinary entities; `area.garage` holds the garage door.
async fn security_hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (hub, d) = test_hub().await;
    for (id, st, a) in [
        ("lock.front", "locked", json!({"friendly_name": "Front door"})),
        ("alarm_control_panel.home", "armed_away", json!({"friendly_name": "Alarm"})),
        ("cover.garage", "closed", json!({"friendly_name": "Garage", "device_class": "garage"})),
        ("cover.gate", "closed", json!({"friendly_name": "Gate", "device_class": "gate"})),
        ("cover.door", "closed", json!({"friendly_name": "Door", "device_class": "door"})),
        ("cover.blind", "open", json!({"friendly_name": "Blind", "device_class": "blind"})),
        ("valve.main", "closed", json!({"friendly_name": "Water main"})),
        ("script.open_up", "off", json!({"friendly_name": "Open up"})),
        ("scene.leave", "unknown", json!({"friendly_name": "Leave"})),
        ("switch.fan", "off", json!({"friendly_name": "Fan"})),
    ] {
        hub.set_state(id, st, attrs(a), Context::new());
    }
    (hub, d)
}

fn exposed(b: &Bridge) -> Vec<String> {
    let mut v: Vec<String> = b.db.read().accessories.iter().filter_map(|a| a.entity_id.clone()).collect();
    v.sort();
    v
}

const SENSITIVE: &[&str] =
    &["alarm_control_panel.home", "cover.door", "cover.garage", "cover.gate", "lock.front", "scene.leave", "script.open_up", "valve.main"];

#[tokio::test]
async fn sensitive_accessories_need_explicit_opt_in() {
    let (hub, _d) = security_hub().await;
    // Default (no includes): ordinary entities only; the sensitive ones are withheld.
    let b = Bridge::new(hub.clone(), "s1", "B", 0, None, Filter::default(), None);
    b.rebuild();
    assert_eq!(exposed(&b), ["cover.blind", "light.desk", "sensor.temp", "switch.fan"]);
    let mut withheld = b.db.read().withheld.clone();
    withheld.sort();
    assert_eq!(withheld, SENSITIVE);
    for id in SENSITIVE {
        assert!(mapping::sensitive(&hub.states.get(id).unwrap()), "{id} is sensitive");
    }
    assert!(!mapping::sensitive(&hub.states.get("cover.blind").unwrap()));

    // An area or the `cover` domain is not an opt-in for garage doors in it.
    let f = Filter::from_options(&attrs(json!({"include_domains": ["cover"], "include_areas": ["Garage"]})));
    let b = Bridge::new(hub.clone(), "s2", "B", 0, None, f, None);
    b.rebuild();
    assert_eq!(exposed(&b), ["cover.blind"]);

    // Opt-in: the entity itself, or a wholly sensitive domain chosen by name (existing setups that listed `lock`).
    let f = Filter::from_options(&attrs(json!({"include_entities": ["cover.garage", "script.open_up"], "include_domains": ["lock", "light"]})));
    let b = Bridge::new(hub.clone(), "s3", "B", 0, None, f, None);
    b.rebuild();
    assert_eq!(exposed(&b), ["cover.garage", "light.desk", "lock.front", "script.open_up"]);
    // Accessory mode names its single entity: explicit.
    let b = Bridge::new(hub.clone(), "s4", "B", 0, Some("lock.front".into()), Filter::default(), None);
    b.rebuild();
    assert_eq!(exposed(&b), ["lock.front"]);

    // Status marks sensitive accessories; withheld ids and the acting user only for admins.
    let f = Filter::from_options(&attrs(json!({"include_entities": ["lock.front"], "include_domains": ["light"]})));
    let b = Bridge::new(hub.clone(), "s5", "B", 0, None, f, None);
    b.rebuild();
    super::BRIDGES.lock().insert("s5".into(), b.clone());
    let admin = super::status("s5", true).unwrap();
    let user = super::status("s5", false).unwrap();
    super::BRIDGES.lock().remove("s5");
    let lock = admin["accessories"].as_array().unwrap().iter().find(|a| a["entity_id"] == "lock.front").unwrap().clone();
    assert_eq!(lock["sensitive"], json!(true));
    assert_eq!(admin["act_as"], Value::Null);
    assert!(admin["withheld"].as_array().is_some());
    assert!(user.get("withheld").is_none() && user.get("act_as").is_none());
}

async fn gated_bridge(hub: &Arc<Hub>, act_as: Option<String>, auth: &Arc<crate::auth::Auth>) -> Arc<Bridge> {
    let f = Filter::from_options(&attrs(json!({"include_entities": ["lock.front", "light.desk"]})));
    let b = Bridge::new(hub.clone(), "g", "B", 0, None, f, act_as);
    let _ = b.auth.set(auth.clone());
    b.rebuild();
    b
}

fn char_of(b: &Bridge, entity: &str, ty: &str) -> (u64, u64) {
    let db = b.db.read().clone();
    let acc = db.accessories.iter().find(|a| a.entity_id.as_deref() == Some(entity)).unwrap();
    let r = (acc.aid, acc.chars().find(|c| c.ty == ty).unwrap().iid);
    r
}

#[tokio::test]
async fn writes_act_as_a_user_and_are_audited() {
    use crate::auth::audit::{kind, Outcome, Query};
    use crate::auth::{Auth, NewUser, Role, Scope};
    let (hub, _d) = security_hub().await;
    let calls = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    for (d, s) in [("lock", "unlock"), ("lock", "lock"), ("light", "turn_on"), ("light", "turn_off")] {
        let calls = calls.clone();
        hub.register_service(
            d,
            s,
            s,
            "test",
            json!({}),
            Arc::new(move |_h, c| {
                calls.lock().push(format!("{}.{} {}", c.domain, c.service, c.entity_ids.join(",")));
                Box::pin(async { Ok(Value::Null) })
            }),
        );
    }
    let auth = Arc::new(Auth::new(hub.storage.clone()));
    let owner = auth.onboard("owner", "password123", "Owner", None, true).unwrap();
    let member = |name: &str, sensitive: &[&str]| {
        let scope = Scope { all: true, sensitive: sensitive.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        auth.create_user_as(
            &owner,
            &NewUser {
                username: name.into(),
                password: "password123".into(),
                name: name.into(),
                role: Some(Role::Member),
                scope: Some(scope),
                ..Default::default()
            },
        )
        .unwrap()
    };
    let plain = member("plain", &[]);
    let keyholder = member("keyholder", &["lock"]);
    let settle = || tokio::time::sleep(std::time::Duration::from_millis(150));
    let entries = |auth: &Auth| auth.audit.list(&Query { kind: Some(kind::SERVICE.into()), ..Default::default() }).0;

    // No acting user: ordinary accessories keep working, the opted-in lock is refused and logged.
    let b = gated_bridge(&hub, None, &auth).await;
    let (la, li) = char_of(&b, "lock.front", ch::LOCK_TARGET);
    let (ga, gi) = char_of(&b, "light.desk", ch::ON);
    assert!(b.write(1, vec![(ga, gi, json!(true))]).is_empty());
    assert_eq!(b.write(1, vec![(la, li, json!(0))]), vec![(la, li)]);
    settle().await;
    assert_eq!(*calls.lock(), ["light.turn_on light.desk"]);
    let e = entries(&auth);
    assert_eq!(e.len(), 1);
    assert_eq!(
        (e[0].outcome, e[0].surface.as_deref(), e[0].source.as_deref(), e[0].target.as_deref()),
        (Outcome::Denied, Some("homekit"), Some("homekit"), Some("lock.front"))
    );
    // A refused write is not echoed as the new value.
    let lock = b.db.read().get(la).unwrap().clone();
    assert_eq!(b.value(&lock, lock.char(li).unwrap()), json!(1));

    // Acting user without a lock grant: refused.
    calls.lock().clear();
    let b = gated_bridge(&hub, Some(plain.id.clone()), &auth).await;
    assert_eq!(b.write(1, vec![(la, li, json!(0))]), vec![(la, li)]);
    assert!(b.write(1, vec![(ga, gi, json!(false))]).is_empty());
    settle().await;
    assert_eq!(*calls.lock(), ["light.turn_off light.desk"]);

    // Acting user with the grant: allowed, attributed to them in the access log.
    calls.lock().clear();
    let b = gated_bridge(&hub, Some(keyholder.id.clone()), &auth).await;
    assert!(b.write(1, vec![(la, li, json!(0))]).is_empty());
    settle().await;
    assert_eq!(*calls.lock(), ["lock.unlock lock.front"]);
    let e = entries(&auth);
    let ok = e.iter().find(|e| e.outcome == Outcome::Ok).expect("unlock logged");
    assert_eq!(
        (ok.user_id.as_deref(), ok.surface.as_deref(), ok.action.as_deref(), ok.target.as_deref()),
        (Some(keyholder.id.as_str()), Some("homekit"), Some("lock.unlock"), Some("lock.front"))
    );

    // Acting user gone: fail closed for every accessory.
    calls.lock().clear();
    let b = gated_bridge(&hub, Some("no-such-user".into()), &auth).await;
    assert_eq!(b.write(1, vec![(ga, gi, json!(true))]), vec![(ga, gi)]);
    settle().await;
    assert!(calls.lock().is_empty());
}

#[tokio::test]
async fn upgrade_notice_once_for_previously_exposed_sensitive_accessories() {
    let (hub, _d) = security_hub().await;
    // Before the opt-in rule: the lock had an accessory id (it was exposed).
    let mut p = Persist::generate();
    p.aids.insert("lock.front".into(), 7);
    hub.storage.set(&super::bridge::storage_key("up"), &p).unwrap();
    let notices = |hub: &Hub| hub.notifications.list().into_iter().filter(|n| n.notification_id == "homekit_withheld_up").count();
    let b = Bridge::new(hub.clone(), "up", "B", 0, None, Filter::default(), None);
    b.rebuild();
    b.notice_withheld();
    assert_eq!(notices(&hub), 1);
    assert!(b.persist.lock().withheld_notice);
    // Opting back in keeps the old accessory id (Apple Home rooms / scenes survive).
    let f = Filter::from_options(&attrs(json!({"include_entities": ["lock.front"], "include_domains": ["light"]})));
    let again = Bridge::new(hub.clone(), "up", "B", 0, None, f, None);
    again.rebuild();
    assert_eq!(again.db.read().get(7).and_then(|a| a.entity_id.clone()).as_deref(), Some("lock.front"));
    // A fresh bridge (no earlier ids) gets no notice.
    let fresh = Bridge::new(hub.clone(), "up2", "B", 0, None, Filter::default(), None);
    fresh.rebuild();
    fresh.notice_withheld();
    assert!(!fresh.persist.lock().withheld_notice);
}
