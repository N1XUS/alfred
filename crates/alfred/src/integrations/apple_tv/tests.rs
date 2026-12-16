use super::companion::*;
use super::opack::*;
use super::*;
use crate::discovery::matchers::{match_mdns, MdnsRecord, Owner as DOwner};
use crate::integrations::IntegrationManager;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn owners() -> Vec<(DOwner, crate::discovery::Matchers)> {
    vec![(DOwner { domain: DOMAIN.into(), name: "Apple TV".into(), kind: "builtin" }, AppleTv.discovery())]
}

fn rec(ty: &str, instance: &str, txt: &[(&str, &str)]) -> MdnsRecord {
    MdnsRecord {
        service_type: ty.into(),
        instance: instance.into(),
        hostname: "Living-Room.local.".into(),
        host: "192.168.1.70".into(),
        port: 7000,
        txt: txt.iter().map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_owned())).collect::<BTreeMap<_, _>>(),
    }
}

// ---------------------------------------------------------------- discovery

#[test]
fn discovers_apple_tvs_over_airplay() {
    let f = match_mdns(
        &owners(),
        &rec("_airplay._tcp.local.", "Living Room", &[("model", "AppleTV11,1"), ("deviceid", "AA:BB:CC:DD:EE:FF"), ("features", "0x4A7FDFD5,0xBC157FDE")]),
    );
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].domain, "apple_tv");
    assert_eq!(f[0].unique_id, "living_room");
    assert_eq!(f[0].name, "Living Room");
    assert_eq!(f[0].options["host"], "192.168.1.70");
    assert_eq!(f[0].options["model"], "AppleTV11,1");
    assert_eq!(f[0].options["device_id"], "AA:BB:CC:DD:EE:FF");
    // Case-insensitive TXT value match.
    assert_eq!(match_mdns(&owners(), &rec("_airplay._tcp", "Bedroom", &[("model", "appletv6,2")])).len(), 1);
}

#[test]
fn ignores_other_airplay_and_companion_devices() {
    for model in ["AudioAccessory5,1", "MacBookPro18,3", "iPhone15,2", "AppleTV", ""] {
        assert!(match_mdns(&owners(), &rec("_airplay._tcp", "X", &[("model", model)])).is_empty(), "{model}");
        assert!(match_mdns(&owners(), &rec("_companion-link._tcp", "X", &[("rpMd", model)])).is_empty(), "{model}");
    }
    assert!(match_mdns(&owners(), &rec("_airplay._tcp", "LG TV", &[("manufacturer", "LG Electronics")])).is_empty());
    assert!(match_mdns(&owners(), &rec("_raop._tcp", "AABBCC@Living Room", &[("am", "AppleTV11,1")])).is_empty());
}

#[test]
fn companion_and_mrp_records_merge_with_airplay() {
    let c = match_mdns(&owners(), &rec("_companion-link._tcp", "Living Room", &[("rpMd", "AppleTV14,1"), ("rpFl", "0xB6782"), ("rpHN", "abc")]));
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].unique_id, "living_room");
    assert_eq!(c[0].options["model"], "AppleTV14,1");
    let m = match_mdns(
        &owners(),
        &rec(
            "_mediaremotetv._tcp",
            "Living Room",
            &[("Name", "Living Room"), ("ModelName", "Apple TV"), ("MACAddress", "aa:bb:cc:dd:ee:ff"), ("UniqueIdentifier", "1234-5678")],
        ),
    );
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].unique_id, "living_room");
    assert_eq!(m[0].options["device_id"], "aa:bb:cc:dd:ee:ff");
    assert_eq!(m[0].options["name"], "Living Room");
}

// ---------------------------------------------------------------- setup

fn opts(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[tokio::test]
async fn setup_registers_an_unavailable_unsupported_player() {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = crate::core::Hub::new(s, d.path().to_owned()).unwrap();
    let mgr = IntegrationManager::new(hub.clone());
    mgr.create_entry(DOMAIN, "Living Room", opts(json!({"host": "192.168.1.70", "model": "AppleTV11,1", "device_id": "AA:BB:CC:DD:EE:FF"}))).await.unwrap();
    let st = hub.states.get("media_player.living_room").expect("entity");
    assert_eq!(st.state, "unavailable");
    assert_eq!(st.attributes["supported_features"], 0);
    assert!(st.attributes["unsupported_reason"].as_str().unwrap().contains("pairing"));
    assert_eq!(st.attributes["model_name"], "Apple TV 4K (2nd generation)");
    let dev = hub.registry.devices().into_iter().find(|d| d.platform == DOMAIN).expect("device");
    assert_eq!(dev.manufacturer.as_deref(), Some("Apple"));
    assert_eq!(dev.model.as_deref(), Some("Apple TV 4K (2nd generation)"));
    assert!(dev.identifiers.contains(&"mac:aa:bb:cc:dd:ee:ff".to_owned()));
    let owner = hub.services.owner("media_player.living_room").expect("owner");
    let call = ServiceCall {
        domain: "media_player".into(),
        service: "media_play".into(),
        entity_ids: vec!["media_player.living_room".into()],
        data: Map::new(),
        context: Context::new(),
        actor: None,
    };
    assert!(owner.handle_service(hub.clone(), call).await.unwrap_err().to_string().contains("not supported yet"));
}

#[tokio::test]
async fn setup_validates_options() {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = crate::core::Hub::new(s, d.path().to_owned()).unwrap();
    let mgr = IntegrationManager::new(hub.clone());
    assert!(mgr.create_entry(DOMAIN, "x", opts(json!({}))).await.is_err());
    assert!(mgr.create_entry(DOMAIN, "x", opts(json!({"host": "http://a/b"}))).await.is_err());
    assert!(mgr
        .create_entry(DOMAIN, "HomePod", opts(json!({"host": "10.0.0.2", "model": "AudioAccessory5,1"})))
        .await
        .unwrap_err()
        .to_string()
        .contains("not an Apple TV"));
    assert!(mgr.create_entry(DOMAIN, "x", opts(json!({"host": "10.0.0.2", "device_id": "zz"}))).await.is_err());
    // Unknown future model and no model at all are accepted.
    mgr.create_entry(DOMAIN, "Den", opts(json!({"host": "10.0.0.3", "model": "AppleTV19,1"}))).await.unwrap();
    assert_eq!(hub.states.get("media_player.den").unwrap().attributes["model_name"], "Apple TV (AppleTV19,1)");
    mgr.create_entry(DOMAIN, "Office", opts(json!({"host": "10.0.0.4"}))).await.unwrap();
    assert_eq!(hub.states.get("media_player.office").unwrap().state, "unavailable");
}

// ---------------------------------------------------------------- OPACK

#[test]
fn opack_known_encodings() {
    assert_eq!(encode(&Opack::Bool(true)), [0x01]);
    assert_eq!(encode(&Opack::Bool(false)), [0x02]);
    assert_eq!(encode(&Opack::Null), [0x04]);
    assert_eq!(encode(&Opack::Int(0)), [0x08]);
    assert_eq!(encode(&Opack::Int(0x27)), [0x2F]);
    assert_eq!(encode(&Opack::Int(0x28)), [0x30, 0x28]);
    assert_eq!(encode(&Opack::Int(0x1FF)), [0x31, 0xFF, 0x01]);
    assert_eq!(encode(&Opack::Int(0x1_0000)), [0x32, 0x00, 0x00, 0x01, 0x00]);
    assert_eq!(encode(&Opack::Int(1 << 40)), [0x33, 0, 0, 0, 0, 0, 1, 0, 0]);
    assert_eq!(encode(&Opack::Float(1.0)), [0x36, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F]);
    assert_eq!(encode(&Opack::str("a")), [0x41, b'a']);
    assert_eq!(encode(&Opack::str("")), [0x40]);
    assert_eq!(encode(&Opack::Data(vec![0xAC])), [0x71, 0xAC]);
    assert_eq!(encode(&Opack::Array(vec![Opack::Int(1), Opack::str("test"), Opack::Bool(false)])), [0xD3, 0x09, 0x44, b't', b'e', b's', b't', 0x02]);
    assert_eq!(encode(&Opack::Dict(vec![(Opack::str("a"), Opack::str("b"))])), [0xE1, 0x41, b'a', 0x41, b'b']);
    let s33 = "x".repeat(33);
    assert_eq!(&encode(&Opack::str(&s33))[..2], [0x61, 33]);
    let s300 = "x".repeat(300);
    assert_eq!(&encode(&Opack::str(&s300))[..3], [0x62, 0x2C, 0x01]);
    assert_eq!(&encode(&Opack::Data(vec![0; 33]))[..2], [0x91, 33]);
    let long: Vec<Opack> = (0..15).map(Opack::Int).collect();
    let e = encode(&Opack::Array(long.clone()));
    assert_eq!((e[0], *e.last().unwrap()), (0xDF, 0x03));
    assert_eq!(decode(&e).unwrap(), Opack::Array(long));
}

#[test]
fn opack_round_trips() {
    let v = Opack::Dict(vec![
        (Opack::str("_i"), Opack::str("_systemInfo")),
        (Opack::str("_t"), Opack::Int(2)),
        (Opack::str("_x"), Opack::Int(0xDEAD_BEEF)),
        (
            Opack::str("_c"),
            Opack::Dict(vec![
                (Opack::str("_pubID"), Opack::Data(vec![1, 2, 3])),
                (Opack::str("_idsID"), Opack::Uuid([7; 16])),
                (Opack::str("f"), Opack::Float(0.5)),
                (Opack::str("n"), Opack::Null),
            ]),
        ),
        (Opack::str("list"), Opack::Array((0..20).map(|i| Opack::Str(format!("s{i}"))).collect())),
        (Opack::str("big"), Opack::Data(vec![9; 70_000])),
    ]);
    let d = decode(&encode(&v)).unwrap();
    assert_eq!(d, v);
    assert_eq!(d.get("_i"), Some(&Opack::str("_systemInfo")));
    assert_eq!(d.get("nope"), None);
    let many: Vec<(Opack, Opack)> = (0..16).map(|i| (Opack::Str(format!("k{i}")), Opack::Int(i))).collect();
    assert_eq!(decode(&encode(&Opack::Dict(many.clone()))).unwrap(), Opack::Dict(many));
}

#[test]
fn opack_decodes_back_references_and_rejects_garbage() {
    // ["ab", ref 0 → "ab", 5]
    assert_eq!(decode(&[0xD3, 0x42, b'a', b'b', 0xA0, 0x0D]).unwrap(), Opack::Array(vec![Opack::str("ab"), Opack::str("ab"), Opack::Int(5)]));
    // {"k": 300, "j": ref 1} → objects: "k"(2 bytes), 300, "j"
    assert_eq!(
        decode(&[0xE2, 0x41, b'k', 0x31, 0x2C, 0x01, 0x41, b'j', 0xA1]).unwrap(),
        Opack::Dict(vec![(Opack::str("k"), Opack::Int(300)), (Opack::str("j"), Opack::Int(300))])
    );
    assert_eq!(decode(&[0x35, 0, 0, 0x80, 0x3F]).unwrap(), Opack::Float(1.0));
    for bad in
        [&[][..], &[0x03], &[0xA0], &[0x44, b'a'], &[0xD2, 0x08], &[0xD1, 0x03], &[0xFF], &[0x08, 0x08], &[0x42, 0xFF, 0xFE], &[0x91, 0xFF], &[0xDF, 0x08]]
    {
        assert!(decode(bad).is_err(), "{bad:02x?}");
    }
    let deep: Vec<u8> = std::iter::repeat_n(0xD1, 100).chain([0x08]).collect();
    assert!(decode(&deep).unwrap_err().to_string().contains("deep"));
}

// ---------------------------------------------------------------- Companion framing

#[test]
fn companion_frames() {
    let f = encode_frame(FrameType::UnencryptedOpack, &[1, 2, 3]).unwrap();
    assert_eq!(f, [0x07, 0, 0, 3, 1, 2, 3]);
    assert_eq!(parse_header(&f), Some((0x07, 3)));
    assert_eq!(parse_header(&[0x08, 0x01, 0x00]), None);
    assert!(encode_frame(FrameType::NoOp, &vec![0; MAX_PAYLOAD + 1]).is_err());

    let mut r = FrameReader::default();
    let two = [f.clone(), encode_frame(FrameType::NoOp, &[]).unwrap()].concat();
    r.push(&two[..5]);
    assert_eq!(r.next_frame().unwrap(), None, "partial");
    r.push(&two[5..]);
    assert_eq!(r.next_frame().unwrap(), Some((FrameType::UnencryptedOpack, vec![1, 2, 3])));
    assert_eq!(r.next_frame().unwrap(), Some((FrameType::NoOp, vec![])));
    assert_eq!(r.next_frame().unwrap(), None);
    let mut bad = FrameReader::default();
    bad.push(&[0x7E, 0, 0, 0]);
    assert!(bad.next_frame().is_err());
    let mut huge = FrameReader::default();
    huge.push(&[0x07, 0xFF, 0xFF, 0xFF]);
    assert!(huge.next_frame().is_err());
}

#[test]
fn pair_setup_m1_message() {
    let f = pair_setup_m1();
    assert_eq!(f[0], FrameType::PairSetupStart as u8);
    let (_, n) = parse_header(&f).unwrap();
    assert_eq!(n, f.len() - HEADER_LEN);
    let body = decode(&f[HEADER_LEN..]).unwrap();
    assert_eq!(body.get("_pd"), Some(&Opack::Data(vec![0x00, 0x01, 0x00, 0x06, 0x01, 0x01])));
    assert_eq!(body.get("_pwTy"), Some(&Opack::Int(1)));
}
