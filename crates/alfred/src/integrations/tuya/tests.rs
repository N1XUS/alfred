//! Tuya tests. Frame vectors were generated independently (Python + OpenSSL
//! libcrypto via ctypes, following tinytuya's `pack_message` layout); the
//! `REAL_7000` packet is from a real 3.5 IR blaster, re-encrypted with made-up ids.

use super::mapping::*;
use super::protocol::*;
use super::*;
use crate::core::Target;

const KEY: &[u8; 16] = b"0123456789abcdef";
const SKEY: &[u8; 16] = b"fedcba9876543210";
const CTRL: &str = r#"{"devId":"bf0123","uid":"bf0123","t":"1700000000","dps":{"1":true}}"#;
const QUERY: &str = r#"{"gwId":"bf0123","devId":"bf0123","uid":"bf0123","t":"1700000000"}"#;
const CTRL_NEW: &str = r#"{"protocol":5,"t":1700000000,"data":{"dps":{"1":true}}}"#;
const IV: &[u8; 12] = b"0123456789ab";

const V31_CONTROL: &str = "000055aa000000010000000700000087332e31633032386631633266613631333534627a34596b5834436b50395742366668302b4c726546335755316a48504d584c5170323769514b5a74546966355a46776c7476714b6d2f766b486b335530664d7749535868684776552b4354527375526f776a6d535a6a4744625953394b4d744c494747657545694379696f3de444fa700000aa55";
const V31_QUERY: &str = "000055aa000000020000000a0000004a7b2267774964223a22626630313233222c226465764964223a22626630313233222c22756964223a22626630313233222c2274223a2231373030303030303030227d532e85f30000aa55";
const V33_CONTROL: &str = "000055aa000000030000000700000067332e33000000000000000000000000cf86245f80a43fd581e9f874f8bade177594d631cf3172d0a76ee240a66d4e27f9645c25b6fa8a9bfbe41e4dd4d1f3302125e1846bd4f824d1b2e468c239926631836d84bd28cb4b20619eb84882ca2acae9cf6a0000aa55";
const V33_QUERY: &str = "000055aa000000040000000a0000005888c961f323a7583de3767fe34c87aaf2e064714545cf35869d3f50aa92d975727594d631cf3172d0a76ee240a66d4e27f9645c25b6fa8a9bfbe41e4dd4d1f3300efea48a0091daa595a3a780fe13bd0e6ff68be50000aa55";
const V33_STATUS_IN: &str = "000055aa00000000000000080000005b00000000332e33000000000000000000000000cf86245f80a43fd581e9f874f8bade1729a6794aa335cc1d4ac4a4d873d15ae1dd5ebbf5251d8294dc245620871e66c0617ecebd4e82a3886691418a946d6766f22970b90000aa55";
const V34_CONTROL: &str = "000055aa000000050000000d000000746a2f4275da435008b5b5d1f2e19bf95d9fabc506b104548101bafb6638e0886b1e4c9dd4fafe30e6932f5acf9b6f4646472563a0fe8ddb6914321529740d6ae08e7ce1dafdf623cb20c0a8df8172887a69981ee31a541a3e271a078e8b9d7a6e3b501d5c8cf162bec1f64dadfe0805170000aa55";
const V34_QUERY: &str =
    "000055aa000000060000001000000034b7dadf8fb2a094e0cb3c1f1caaf99adeaf60ff397d045f20409aa6d00f68225c7c02c6d5282a4e9210a0c5089d3c8b150000aa55";
const V35_CONTROL: &str = "000066990000000000070000000d00000062303132333435363738396162815793229b4d663c1e26091ec375accb31d593f1cfc41eff3c7f1388ff7b639708337c1c095d1b4c7068e7c46967721d48dee67c4a726d988f04a5d48670fc218b6c9af796f19488412d3a614e2c876b93acbd925d9500009966";
const V35_STATUS_IN: &str = "000066990000000000080000000800000067303132333435363738396162b279a622a863533c1e26091ec375acb013a5e1e599db0fff24324ad2bf7b2d811e203f0e035c1c4c7068e7d87b3322450b98bd73093427908f5aae859568bd77c83bc5ec8ae0dcc03e1bab69d736942cfa5dcfcb4b657d29ed702300009966";
const DISC_6667: &str = "000055aa00000000000000130000008c00000000d09766676f3369eb10b5e9f132fd802a70172896956a9e330910344d11ac363fc43651f60bcf4ad0d36b25c31657088d5c907565b323a346d0de78c22f1fdaba1ae7c613c2cae004e54a474561367714379e7d68a02456269f4616388e2aa04ea5293c3042f2fea651a0076d6c53d48f49d7c04d4bd0e855432b819cbf4452f645e7b1930000aa55";
const DISC_6666: &str = "000055aa000000000000001200000086000000007b226970223a223139322e3136382e312e3530222c2267774964223a22626630313233222c22616374697665223a322c226162696c697479223a302c226d6f6465223a302c22656e6372797074223a747275652c2270726f647563744b6579223a226b6579616263222c2276657273696f6e223a22332e31227d5ad6f5ae0000aa55";
const DISC_7000: &str = "00006699000000000000000000230000009a6162636465666768696a6b6c1cd011bd3b17d6f42719ae86081073f052c4fae7900c0c7c852729252e05fe0d7e279b7afb4bccefd744f0622c7a05b3ea5759e7bed6bf5e81088eb4ba75ba9c757d866f4058e8fce731cf61e634540a2d3899d86245cc5f3a77e621d837a51c950723b9750404a5ac6ca0096e0dc63c513717ca75fc0c11e024b392fc42da114abf9e7b32749dccc6e1f161279800009966";
/// Real reply (cmd 0x13 on UDP 7000) from a 3.5 S06 IR blaster to our probe.
const REAL_7000: &str = "0000669900000000000000000013000000f7cae38fb1844a542edb9eca9389130c8027dde82a226d229187c832b6c3f6930bf159dc57d56ab42d15afe9a5047ede29158c481a5242252e4b27c71b9ebe55284c7b01997d22152884b08fb7fa450421c609bc816a294de4281f3c95c3b1e1517d70ee5b92253cc4cd7a22657028c60ea71eba5612084da84cedf308e8e307513c05b93499d46409bbd8b17048b0166e9be34ca2b02075cd38ff99b3918af2d217bb54cf8d3b8eb523e7ec25d791c93c5484e9d9e2148787cea895bd2c73d906a5bedf2217b424fce97b699e76aa43fd6be5e0f6ca50bbc8dc3201bdea2f7bf41cfae4e420feca2eb9714498165452c37bb5c16666789200009966";

fn h(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

fn d(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

// ------------------------------------------------------------------ framing vectors

#[test]
fn encodes_known_vectors_for_every_version() {
    let enc = |v, key: &[u8; 16], seq, c, p: &str| encode_payload(v, KEY, key, seq, c, p.as_bytes(), None, IV);
    assert_eq!(hex::encode(enc(Version::V31, KEY, 1, cmd::CONTROL, CTRL)), V31_CONTROL);
    assert_eq!(hex::encode(enc(Version::V31, KEY, 2, cmd::DP_QUERY, QUERY)), V31_QUERY);
    assert_eq!(hex::encode(enc(Version::V33, KEY, 3, cmd::CONTROL, CTRL)), V33_CONTROL);
    assert_eq!(hex::encode(enc(Version::V33, KEY, 4, cmd::DP_QUERY, QUERY)), V33_QUERY);
    assert_eq!(hex::encode(enc(Version::V34, SKEY, 5, cmd::CONTROL_NEW, CTRL_NEW)), V34_CONTROL);
    assert_eq!(hex::encode(enc(Version::V34, SKEY, 6, cmd::DP_QUERY_NEW, "{}")), V34_QUERY);
    assert_eq!(hex::encode(enc(Version::V35, SKEY, 7, cmd::CONTROL_NEW, CTRL_NEW)), V35_CONTROL);
}

fn codec(v: Version, session: Option<[u8; 16]>) -> Codec {
    let mut c = Codec::new(v, *KEY);
    c.session_key = session;
    c
}

#[test]
fn decodes_known_vectors_roundtrip() {
    // Client-sent frames decode back to their plaintext (device's view).
    for (v, hexs, sess, want) in [
        (Version::V31, V31_CONTROL, None, CTRL),
        (Version::V31, V31_QUERY, None, QUERY),
        (Version::V33, V33_CONTROL, None, CTRL),
        (Version::V33, V33_QUERY, None, QUERY),
        (Version::V34, V34_CONTROL, Some(*SKEY), CTRL_NEW),
        (Version::V34, V34_QUERY, Some(*SKEY), "{}"),
        (Version::V35, V35_CONTROL, Some(*SKEY), CTRL_NEW),
    ] {
        let c = codec(v, sess);
        let bytes = h(hexs);
        let (f, used) = c.decode_frame(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        let pt = decrypt_payload(v, KEY, &c.key(), f.cmd, &f.payload).unwrap();
        assert_eq!(String::from_utf8(pt).unwrap(), want, "{v:?}");
    }
    // Device pushes with return codes and version headers.
    let c = codec(Version::V33, None);
    let (f, _) = c.decode_frame(&h(V33_STATUS_IN)).unwrap().unwrap();
    let (rc, pt) = c.decrypt(&f).unwrap();
    assert_eq!(rc, Some(0));
    assert_eq!(parse_reply(&pt), Reply::Dps(d(json!({"1": false}))));
    let c = codec(Version::V35, Some(*SKEY));
    let (f, _) = c.decode_frame(&h(V35_STATUS_IN)).unwrap().unwrap();
    let (rc, pt) = c.decrypt(&f).unwrap();
    assert_eq!((rc, f.cmd), (Some(0), cmd::STATUS));
    assert_eq!(parse_reply(&pt), Reply::Dps(d(json!({"1": false}))));
}

#[test]
fn rejects_corruption_and_handles_partial_frames() {
    let mut b = h(V33_CONTROL);
    let c = codec(Version::V33, None);
    assert!(c.decode_frame(&b[..20]).unwrap().is_none(), "partial → need more");
    // Garbage before the prefix is skipped.
    let mut g = vec![1, 2, 3];
    g.extend_from_slice(&b);
    assert_eq!(c.decode_frame(&g).unwrap().unwrap().1, g.len());
    b[30] ^= 1;
    assert!(c.decode_frame(&b).unwrap_err().to_string().contains("CRC"));
    let mut b = h(V34_CONTROL);
    b[30] ^= 1;
    assert!(codec(Version::V34, Some(*SKEY)).decode_frame(&b).unwrap_err().to_string().contains("HMAC"));
    // Wrong key for 3.4 HMAC and 3.5 GCM.
    assert!(codec(Version::V34, Some(*KEY)).decode_frame(&h(V34_CONTROL)).is_err());
    assert!(codec(Version::V35, Some(*KEY)).decode_frame(&h(V35_CONTROL)).is_err());
}

#[test]
fn session_key_derivation_matches_reference() {
    let ln = *b"0123456789abcdef";
    let rn = *b"ABCDEFGHIJKLMNOP";
    assert_eq!(hex::encode(session_key(Version::V34, KEY, &ln, &rn)), "8cfba42de6a66d943a3463c439e8641d");
    assert_eq!(hex::encode(session_key(Version::V35, KEY, &ln, &rn)), "13317c8c5f135cf672705dcaaaf089c5");
    assert_eq!(hex::encode(hmac_sha256(KEY, &ln)), "fb5b26229c20b7ed866706a2fbfae67e3f404bb6abe77ff45063a459a42924a4");
    let mut resp = rn.to_vec();
    resp.extend_from_slice(&hmac_sha256(KEY, &ln));
    assert_eq!(check_neg_resp(KEY, &ln, &resp).unwrap(), rn);
    resp[20] ^= 1;
    assert!(check_neg_resp(KEY, &ln, &resp).is_err());
}

#[test]
fn decodes_discovery_packets() {
    assert_eq!(hex::encode(udp_key()), "6c1ec8e2bb9bb59ab50b0daf649b410a");
    let a = decode_discovery(&h(DISC_6667)).unwrap().unwrap();
    assert_eq!((a.id.as_str(), a.ip.as_str(), a.version.as_str(), a.product_key.as_deref()), ("bf0123", "192.168.1.50", "3.3", Some("keyabc")));
    assert_eq!(decode_discovery(&h(DISC_6666)).unwrap().unwrap().version, "3.1");
    assert_eq!(decode_discovery(&h(DISC_7000)).unwrap().unwrap().version, "3.5");
    let real = decode_discovery(&h(REAL_7000)).unwrap().unwrap();
    assert_eq!((real.id.as_str(), real.version.as_str(), real.ip.as_str()), ("bf9876543210fedcba01x2", "3.5", "192.168.31.50"));
    assert_eq!(real.product_key.as_deref(), Some("keycmhjv873dhvsn"));
    // Our own probe (and the phone app's) is not an announcement.
    let probe = discovery_probe("192.168.31.20", IV);
    assert_eq!(&probe[..4], &[0, 0, 0x66, 0x99]);
    assert_eq!(u32::from_be_bytes(probe[10..14].try_into().unwrap()), cmd::REQ_DEVINFO);
    assert_eq!(u32::from_be_bytes(probe[14..18].try_into().unwrap()) as usize, probe.len() - 22, "len excludes header and suffix");
    assert!(decode_discovery(&probe).unwrap().is_none());
    let app = encode_6699(0, cmd::UDP_NEW, br#"{"from":"app","ip":"1.2.3.4"}"#, &udp_key(), IV);
    assert!(decode_discovery(&app).unwrap().is_none());
}

#[test]
fn reply_parsing_and_retcode_split() {
    assert_eq!(parse_reply(br#"{"protocol":4,"t":1,"data":{"dps":{"20":true}}}"#), Reply::Dps(d(json!({"20": true}))));
    assert_eq!(parse_reply(b""), Reply::Empty);
    assert_eq!(parse_reply(b"json obj data unvalid"), Reply::Text("json obj data unvalid".into()));
    let (c, v) = query_payload(Dialect::Device22, "x", 1, &["1".into(), "2".into()]);
    assert_eq!((c, v), (cmd::CONTROL_NEW, json!({"devId": "x", "uid": "x", "t": "1", "dps": {"1": null, "2": null}})));
    assert_eq!(query_payload(Dialect::New, "x", 1, &[]).0, cmd::DP_QUERY_NEW);
}

// ------------------------------------------------------------------ mapping

fn specs(dev: Value) -> Vec<Spec> {
    mapping::device_specs(&d(dev)).unwrap()
}

#[test]
fn light_brightness_scaling_and_hsv() {
    assert_eq!((to_255(10.0, 10.0, 1000.0), to_255(1000.0, 10.0, 1000.0), to_255(505.0, 10.0, 1000.0)), (1, 255, 128));
    assert_eq!((from_255(255.0, 10.0, 1000.0), from_255(128.0, 10.0, 1000.0), from_255(1.0, 25.0, 255.0)), (1000, 505, 25));
    assert_eq!(parse_color(ColorFormat::Hsv12, "007803e801f4"), Some((120.0, 1.0, 0.5)));
    assert_eq!(format_color(ColorFormat::Hsv12, 120.0, 1.0, 0.5), "007803e801f4");
    let (hh, s, v) = parse_color(ColorFormat::Rgb14, "ff00000000ffff").unwrap();
    assert_eq!((hh, s, v), (0.0, 1.0, 1.0));
    assert_eq!(format_color(ColorFormat::Rgb14, 0.0, 1.0, 1.0), "ff00000000ffff");
    assert!(parse_color(ColorFormat::Hsv12, "zz").is_none());

    let l = &specs(json!({"type": "light"}))[0];
    let (st, a) = state(l, &d(json!({"20": true, "21": "white", "22": 505, "23": 500, "24": "007803e801f4"}))).unwrap();
    assert_eq!(st, "on");
    assert_eq!((a["brightness"].clone(), a["color_mode"].clone(), a["color_temp_kelvin"].clone()), (json!(128), json!("color_temp"), json!(4600)));
    assert_eq!(a["supported_color_modes"], json!(["color_temp", "hs"]));
    let (_, a) = state(l, &d(json!({"20": true, "21": "colour", "24": "007803e801f4"}))).unwrap();
    assert_eq!((a["color_mode"].clone(), a["hs_color"].clone(), a["brightness"].clone()), (json!("hs"), json!([120.0, 100.0]), json!(128)));
    assert_eq!(a["rgb_color"], json!([0, 255, 0]));
    let (st, a) = state(l, &d(json!({"20": false, "22": 900}))).unwrap();
    assert_eq!(st, "off");
    assert!(!a.contains_key("brightness"));

    // Commands.
    let cur = d(json!({"20": true, "21": "white", "22": 505}));
    assert_eq!(command(l, "turn_on", &d(json!({"brightness": 255})), &cur).unwrap(), d(json!({"20": true, "22": 1000})));
    assert_eq!(
        command(l, "turn_on", &d(json!({"hs_color": [240, 50], "brightness": 255})), &cur).unwrap(),
        d(json!({"20": true, "21": "colour", "24": "00f001f403e8"}))
    );
    assert_eq!(
        command(l, "turn_on", &d(json!({"color_temp_kelvin": 2700, "brightness_pct": 100})), &cur).unwrap(),
        d(json!({"20": true, "21": "white", "23": 0, "22": 1000}))
    );
    let colour = d(json!({"20": true, "21": "colour", "24": "007803e801f4"}));
    assert_eq!(command(l, "turn_on", &d(json!({"brightness": 255})), &colour).unwrap(), d(json!({"20": true, "24": "007803e803e8"})));
    assert_eq!(command(l, "turn_off", &Map::new(), &cur).unwrap(), d(json!({"20": false})));
    assert_eq!(command(l, "turn_on", &d(json!({"brightness": 0})), &cur).unwrap(), d(json!({"20": false})));

    // Legacy layout 1/2/3/4/5 with 25-255 brightness.
    let lv1 = &specs(json!({"type": "light_v1"}))[0];
    let (_, a) = state(lv1, &d(json!({"1": true, "2": "white", "3": 255, "4": 0}))).unwrap();
    assert_eq!((a["brightness"].clone(), a["color_temp_kelvin"].clone()), (json!(255), json!(2700)));
    assert_eq!(command(lv1, "turn_on", &d(json!({"brightness": 1})), &d(json!({"1": true, "2": "white"}))).unwrap(), d(json!({"1": true, "3": 25})));
    // Device-level override disables color.
    let l2 = &specs(json!({"type": "light", "color": null, "brightness_max": 255, "brightness_min": 0}))[0];
    let (_, a) = state(l2, &d(json!({"20": true, "22": 255}))).unwrap();
    assert_eq!((a["supported_color_modes"].clone(), a["brightness"].clone()), (json!(["color_temp"]), json!(255)));
}

#[test]
fn light_command_shared_parser() {
    // Gained via LightCmd: kelvin / color_temp mireds, xy colour, brightness steps.
    let l = &specs(json!({"type": "light"}))[0];
    let cur = d(json!({"20": true, "21": "white", "22": 505}));
    assert_eq!(command(l, "turn_on", &d(json!({"kelvin": 6500})), &cur).unwrap(), d(json!({"20": true, "21": "white", "23": 1000})));
    assert_eq!(command(l, "turn_on", &d(json!({"color_temp": 250})), &cur).unwrap(), d(json!({"20": true, "21": "white", "23": 342})));
    assert_eq!(command(l, "turn_on", &d(json!({"brightness_step": 127})), &cur).unwrap(), d(json!({"20": true, "22": 1000})));
    assert_eq!(command(l, "turn_on", &d(json!({"brightness_step_pct": -100})), &cur).unwrap(), d(json!({"20": false})));
    let colour = d(json!({"20": true, "21": "colour", "24": "007803e801f4"}));
    assert_eq!(command(l, "turn_on", &d(json!({"brightness_step": -64})), &colour).unwrap(), d(json!({"20": true, "24": "007803e800fb"})));
    let xy = command(l, "turn_on", &d(json!({"xy_color": [0.17, 0.7]})), &cur).unwrap();
    assert_eq!(xy["21"], "colour");
}

#[test]
fn plug_cover_climate_fan_sensors() {
    let p = specs(json!({"type": "plug"}));
    assert_eq!(p.iter().map(|s| s.domain()).collect::<Vec<_>>(), vec!["switch", "sensor", "sensor", "sensor"]);
    let new_dps = d(json!({"1": true, "18": 120, "19": 1234, "20": 2301}));
    let get = |key: &str, dps: &Dps| state(p.iter().find(|s| s.key == key).unwrap(), dps).unwrap();
    assert_eq!(get("switch:1", &new_dps).0, "on");
    assert_eq!(get("power", &new_dps).0, "123.4");
    assert_eq!(get("power", &new_dps).1["unit_of_measurement"], "W");
    assert_eq!(get("voltage", &new_dps).0, "230.1");
    assert_eq!(get("current", &new_dps).0, "120");
    // Older plugs report on 4/5/6.
    assert_eq!(get("power", &d(json!({"1": false, "5": 55}))).0, "5.5");
    assert!(state(&p[1], &d(json!({"1": true}))).is_none());
    assert_eq!(command(&p[0], "turn_off", &Map::new(), &new_dps).unwrap(), d(json!({"1": false})));
    let ms = specs(json!({"type": "multi_switch", "gangs": 3}));
    assert_eq!(ms.iter().map(|s| s.key.clone()).collect::<Vec<_>>(), vec!["switch:1", "switch:2", "switch:3"]);

    let c = &specs(json!({"type": "cover"}))[0];
    let (st, a) = state(c, &d(json!({"1": "stop", "2": 40, "3": 35}))).unwrap();
    assert_eq!((st.as_str(), a["current_position"].clone()), ("open", json!(35)));
    assert_eq!(state(c, &d(json!({"1": "close", "3": 0}))).unwrap().0, "closed");
    assert_eq!(command(c, "open_cover", &Map::new(), &Map::new()).unwrap(), d(json!({"1": "open"})));
    assert_eq!(command(c, "stop_cover", &Map::new(), &Map::new()).unwrap(), d(json!({"1": "stop"})));
    assert_eq!(command(c, "set_cover_position", &d(json!({"position": 70})), &Map::new()).unwrap(), d(json!({"2": 70})));
    let ci = &specs(json!({"type": "cover", "invert_position": true}))[0];
    assert_eq!(command(ci, "set_cover_position", &d(json!({"position": 70})), &Map::new()).unwrap(), d(json!({"2": 30})));

    let t = &specs(json!({"type": "climate", "temp_scale": 0.1}))[0];
    let (st, a) = state(t, &d(json!({"1": true, "2": 215, "3": 198, "4": "hot"}))).unwrap();
    assert_eq!((st.as_str(), a["temperature"].clone(), a["current_temperature"].clone()), ("heat", json!(21.5), json!(19.8)));
    assert_eq!(state(t, &d(json!({"1": false, "2": 215}))).unwrap().0, "off");
    assert_eq!(command(t, "set_temperature", &d(json!({"temperature": 22.5})), &Map::new()).unwrap(), d(json!({"2": 225})));
    assert_eq!(command(t, "set_hvac_mode", &d(json!({"hvac_mode": "cool"})), &Map::new()).unwrap(), d(json!({"1": true, "4": "cold"})));
    assert_eq!(command(t, "set_hvac_mode", &d(json!({"hvac_mode": "off"})), &Map::new()).unwrap(), d(json!({"1": false})));
    assert!(command(t, "set_hvac_mode", &d(json!({"hvac_mode": "eco"})), &Map::new()).is_err());

    let f = &specs(json!({"type": "fan"}))[0];
    assert_eq!(state(f, &d(json!({"1": true, "3": 50}))).unwrap().1["percentage"], 50);
    assert_eq!(command(f, "set_percentage", &d(json!({"percentage": 30})), &Map::new()).unwrap(), d(json!({"1": true, "3": 30})));
    assert_eq!(command(f, "set_percentage", &d(json!({"percentage": 0})), &Map::new()).unwrap(), d(json!({"1": false})));
    let fl = &specs(json!({"type": "fan", "speed_levels": ["level_1", "level_2", "level_3", "level_4"]}))[0];
    assert_eq!(state(fl, &d(json!({"1": true, "3": "level_2"}))).unwrap().1["percentage"], 50);
    assert_eq!(command(fl, "set_percentage", &d(json!({"percentage": 51})), &Map::new()).unwrap(), d(json!({"1": true, "3": "level_3"})));

    let g = specs(json!({"type": "generic", "entities": [
        {"platform": "sensor", "dp": 25, "name": "Humidity", "unit": "%", "device_class": "humidity"},
        {"platform": "binary_sensor", "dp": 101, "on_value": "alarm", "device_class": "door"},
        {"platform": "sensor", "dp": 26, "scale": 0.01}
    ]}));
    assert_eq!(state(&g[0], &d(json!({"25": 55}))).unwrap().0, "55");
    assert_eq!(state(&g[1], &d(json!({"101": "alarm"}))).unwrap().0, "on");
    assert_eq!(state(&g[1], &d(json!({"101": "normal"}))).unwrap().0, "off");
    assert_eq!(state(&g[2], &d(json!({"26": 1234}))).unwrap().0, "12.34");
    assert!(mapping::device_specs(&d(json!({"type": "toaster"}))).is_err());
    assert!(mapping::device_specs(&d(json!({"type": "generic", "entities": [{"platform": "switch"}]}))).is_err());
}

#[test]
fn device_options_parse_and_merge() {
    let c = parse_device(&d(json!({"device_id": "abc", "local_key": "0123456789abcdef", "ip": "10.0.0.5:7000", "version": "3.4", "type": "plug"}))).unwrap();
    assert_eq!((c.ip.as_deref(), c.port, c.version), (Some("10.0.0.5"), 7000, Some(Version::V34)));
    assert!(parse_device(&d(json!({"device_id": "abc", "local_key": "short"}))).is_err());
    assert!(parse_device(&d(json!({"device_id": "abc", "local_key": "0123456789abcdef", "version": "9.9"}))).is_err());
    let yaml = json!("- device_id: a1\n  local_key: 0123456789abcdef\n  type: switch\n");
    assert_eq!(list_option(Some(&yaml)).unwrap()[0]["device_id"], "a1");
    let cloud = vec![
        d(json!({"device_id": "a1", "local_key": "k1k1k1k1k1k1k1k1", "name": "Cloud", "type": "plug"})),
        d(json!({"device_id": "sub", "local_key": "x", "sub": true})),
        d(json!({"device_id": "c2", "local_key": "k2k2k2k2k2k2k2k2"})),
    ];
    let user = vec![d(json!({"device_id": "a1", "name": "Mine", "ip": "1.2.3.4"}))];
    let m = merge_devices(&user, &cloud, true);
    assert_eq!(m.len(), 2, "sub-device skipped");
    assert_eq!((m[0]["name"].clone(), m[0]["local_key"].clone(), m[0]["ip"].clone()), (json!("Mine"), json!("k1k1k1k1k1k1k1k1"), json!("1.2.3.4")));
    assert_eq!(merge_devices(&user, &cloud, false).len(), 1);
}

// ------------------------------------------------------------------ IR

#[test]
fn ir_payloads_and_codes() {
    let legacy = ir::send_code(IrLayout::Legacy, "AAEC");
    let inner: Value = serde_json::from_str(legacy["201"].as_str().unwrap()).unwrap();
    assert_eq!(inner, json!({"control": "send_ir", "head": "", "key1": "1AAEC", "type": 0}));
    assert_eq!(ir::send_code(IrLayout::New, "1AAEC"), d(json!({"1": "study_key", "7": "AAEC", "13": 0})), "leading '1' normalised");
    assert_eq!(ir::study_start(IrLayout::Legacy), d(json!({"201": "{\"control\":\"study\"}"})));
    assert_eq!(ir::study_exit(IrLayout::New), d(json!({"1": "study_exit"})));
    assert_eq!(ir::learned_code(&d(json!({"202": "1KCOUETAC"}))).as_deref(), Some("KCOUETAC"));
    assert_eq!(ir::learned_code(&d(json!({"2": "KCOUETAC"}))).as_deref(), Some("KCOUETAC"));
    assert_eq!(ir::detect_layout(&d(json!({"201": "", "101": 250}))), Some(IrLayout::Legacy));
    assert_eq!(ir::detect_layout(&d(json!({"1": "study_exit"}))), Some(IrLayout::New));
    assert_eq!(ir::b64_to_pulses("KCOUETAC").unwrap(), vec![9000, 4500, 560]);
    assert_eq!(ir::pronto_to_pulses("0000 006D 0002 0000 0157 00AC 0015 0016").unwrap(), vec![9019, 4523, 552, 579]);
    assert_eq!(ir::resolve_code("pronto:0000 006D 0002 0000 0157 00AC 0015 0016", None).unwrap(), "OyOrESgCQwI=");
    assert_eq!(ir::resolve_code("raw:9000,-4500,560", None).unwrap(), "KCOUETAC");
    assert_eq!(ir::resolve_code("b64:1KCOUETAC", None).unwrap(), "KCOUETAC");
    let mut book = std::collections::BTreeMap::new();
    book.insert("power".to_owned(), "KCOUETAC".to_owned());
    assert_eq!(ir::resolve_code("power", Some(&book)).unwrap(), "KCOUETAC");
    assert!(ir::resolve_code("volume_up", Some(&book)).is_err());
    assert!(ir::pronto_to_pulses("0100 006D 0001 0000 0001 0002").is_err());
}

// ------------------------------------------------------------------ cloud schema

fn spec_item(dp: u64, code: &str, ty: &str, values: Value) -> Value {
    json!({"dp_id": dp, "code": code, "type": ty, "values": values.to_string()})
}

#[test]
fn schema_to_options() {
    let plug = json!({"functions": [spec_item(1, "switch_1", "Boolean", json!({}))], "status": [
        spec_item(1, "switch_1", "Boolean", json!({})),
        spec_item(18, "cur_current", "Integer", json!({"unit": "mA", "scale": 0})),
        spec_item(19, "cur_power", "Integer", json!({"unit": "W", "scale": 1})),
        spec_item(20, "cur_voltage", "Integer", json!({"unit": "V", "scale": 1}))]});
    let o = schema::options_from_schema("cz", &schema::parse(&plug)).unwrap();
    let mut dev = o.clone();
    dev.insert("device_id".into(), json!("p"));
    let sp = mapping::device_specs(&dev).unwrap();
    assert_eq!(sp.iter().map(|s| s.domain()).collect::<Vec<_>>(), vec!["switch", "sensor", "sensor", "sensor"]);
    let dps = d(json!({"1": true, "19": 1005, "20": 2300, "18": 50}));
    assert_eq!(state(&sp[2], &dps).unwrap().0, "100.5");
    assert_eq!(state(&sp[2], &dps).unwrap().1["device_class"], "power");

    let ir = json!({"functions": [spec_item(201, "ir_send", "String", json!({}))], "status": [
        spec_item(202, "ir_study_code", "String", json!({})),
        spec_item(101, "va_temperature", "Integer", json!({"unit": "℃", "scale": 1})),
        spec_item(102, "va_humidity", "Integer", json!({"unit": "%", "scale": 0}))]});
    let mut dev = schema::options_from_schema("wnykq", &schema::parse(&ir)).unwrap();
    assert_eq!((dev["type"].clone(), dev["ir_layout"].clone()), (json!("ir"), json!("legacy")));
    dev.insert("device_id".into(), json!("ir"));
    let sp = mapping::device_specs(&dev).unwrap();
    assert_eq!(sp.iter().map(|s| s.domain()).collect::<Vec<_>>(), vec!["remote", "sensor", "sensor"]);
    assert_eq!(sp[0].kind, Kind::Remote(IrLayout::Legacy));
    let (t, a) = state(&sp[1], &d(json!({"101": 235}))).unwrap();
    assert_eq!((t.as_str(), a["unit_of_measurement"].clone()), ("23.5", json!("°C")));

    let trv = json!({"functions": [spec_item(2, "mode", "Enum", json!({"range": ["auto", "manual", "holiday"]})), spec_item(4, "temp_set", "Integer", json!({"min": 50, "max": 300, "scale": 1})), spec_item(7, "child_lock", "Boolean", json!({}))],
        "status": [spec_item(5, "temp_current", "Integer", json!({"scale": 1})), spec_item(35, "battery_percentage", "Integer", json!({"unit": "%"}))]});
    let mut dev = schema::options_from_schema("wkf", &schema::parse(&trv)).unwrap();
    dev.insert("device_id".into(), json!("trv"));
    let sp = mapping::device_specs(&dev).unwrap();
    assert_eq!(sp.iter().map(|s| s.domain()).collect::<Vec<_>>(), vec!["climate", "switch", "sensor"]);
    let (st, a) = state(&sp[0], &d(json!({"2": "manual", "4": 215, "5": 201}))).unwrap();
    assert_eq!(
        (st.as_str(), a["temperature"].clone(), a["current_temperature"].clone(), a["max_temp"].clone()),
        ("heat", json!(21.5), json!(20.1), json!(30.0))
    );
    assert_eq!(command(&sp[0], "set_temperature", &d(json!({"temperature": 19})), &Map::new()).unwrap(), d(json!({"4": 190})));
    assert_eq!(command(&sp[0], "set_hvac_mode", &d(json!({"hvac_mode": "auto"})), &Map::new()).unwrap(), d(json!({"2": "auto"})));
    assert_eq!(
        (a["preset_modes"].clone(), a["preset_mode"].clone(), a["target_temp_step"].clone()),
        (json!(["auto", "manual", "holiday"]), json!("manual"), json!(0.1))
    );
    assert_eq!((a["min_temp"].clone(), a["hvac_modes"].clone()), (json!(5.0), json!(["auto", "heat"])));
    assert_eq!(command(&sp[0], "set_preset_mode", &d(json!({"preset_mode": "holiday"})), &Map::new()).unwrap(), d(json!({"2": "holiday"})));
    assert!(command(&sp[0], "set_preset_mode", &d(json!({"preset_mode": "eco"})), &Map::new()).is_err());

    let strip = json!({"functions": [spec_item(20, "switch_led", "Boolean", json!({})), spec_item(21, "work_mode", "Enum", json!({"range": ["white", "colour"]})), spec_item(22, "bright_value_v2", "Integer", json!({"min": 10, "max": 1000})), spec_item(24, "colour_data_v2", "Json", json!({}))]});
    let mut dev = schema::options_from_schema("dj", &schema::parse(&strip)).unwrap();
    dev.insert("device_id".into(), json!("led"));
    let sp = mapping::device_specs(&dev).unwrap();
    assert_eq!(sp.len(), 1);
    let Kind::Light(l) = &sp[0].kind else { panic!("light expected") };
    assert_eq!((l.color_temp.clone(), l.color.clone(), l.color_format), (None, Some("24".into()), ColorFormat::Hsv12));
    let (_, a) = state(&sp[0], &d(json!({"20": true, "21": "colour", "24": "000003e803e8"}))).unwrap();
    assert_eq!(
        (a["effect_list"].clone(), a["effect"].clone(), a["supported_color_modes"].clone()),
        (json!(["white", "colour"]), json!("colour"), json!(["hs"]))
    );
    assert_eq!(command(&sp[0], "turn_on", &d(json!({"effect": "white"})), &Map::new()).unwrap(), d(json!({"20": true, "21": "white"})));
    assert!(command(&sp[0], "turn_on", &d(json!({"effect": "disco"})), &Map::new()).is_err());
}

#[test]
fn cloud_signature_matches_reference() {
    assert_eq!(
        cloud::sign("cid", "sec", "", 1700000000000, "GET", "/v1.0/token?grant_type=1", ""),
        "0AF64305ACFB1B4FA821572257116648E4FB4F8C20FDB47A2DDEFC59B5C310DB"
    );
    let pq = cloud::path_with_query(
        "/v1.3/iot-03/devices",
        &[("source_type", "tuyaUser".into()), ("page_size", "75".into()), ("source_id", "u1".into()), ("last_row_key", String::new())],
    );
    assert_eq!(pq, "/v1.3/iot-03/devices?page_size=75&source_id=u1&source_type=tuyaUser");
    assert_eq!(cloud::sign("cid", "sec", "tok", 1700000000001, "GET", &pq, ""), "D1E6E4DF5CF0050C51DD15B6D0E3328CC998ED85AF9F4E3B2F9CCBD840B720E2");
    assert_eq!(cloud::region_url("eu").unwrap(), "https://openapi.tuyaeu.com");
    assert!(cloud::region_url("mars").is_err());
}

// ------------------------------------------------------------------ fake device

const LEARNED: &str = "KCOUETAC";

/// In-process Tuya device speaking 3.1/3.3/3.4/3.5 over TCP.
struct Fake {
    port: u16,
    dps: Arc<Mutex<Dps>>,
    sets: Arc<Mutex<Vec<Dps>>>,
    push: broadcast::Sender<Dps>,
    conns: Arc<std::sync::atomic::AtomicUsize>,
    kill: broadcast::Sender<()>,
}

impl Fake {
    async fn start(version: Version, dps: Value) -> Self {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let f = Fake {
            port,
            dps: Arc::new(Mutex::new(d(dps))),
            sets: Default::default(),
            push: broadcast::channel(16).0,
            conns: Default::default(),
            kill: broadcast::channel(4).0,
        };
        let (dps, sets, push, conns, kill) = (f.dps.clone(), f.sets.clone(), f.push.clone(), f.conns.clone(), f.kill.clone());
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                conns.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(fake_conn(s, version, dps.clone(), sets.clone(), push.subscribe(), kill.subscribe()));
            }
        });
        f
    }
}

async fn fake_conn(
    mut s: TcpStream,
    v: Version,
    dps: Arc<Mutex<Dps>>,
    sets: Arc<Mutex<Vec<Dps>>>,
    mut push: broadcast::Receiver<Dps>,
    mut kill: broadcast::Receiver<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf: Vec<u8> = vec![];
    let mut session: Option<[u8; 16]> = None;
    let mut nonces: Option<([u8; 16], [u8; 16])> = None;
    let mut seq = 100u32;
    let status_json = |m: &Dps| -> Vec<u8> {
        if v.needs_session() {
            json!({"protocol": 4, "t": 1, "data": {"dps": m}}).to_string().into_bytes()
        } else {
            json!({"devId": "dev", "dps": m, "t": 1}).to_string().into_bytes()
        }
    };
    loop {
        let key = session.unwrap_or(*KEY);
        let mut out: Vec<(u32, Vec<u8>, [u8; 16])> = vec![];
        let fk = match v {
            Version::V34 => FrameKeyOwned::Hmac(key),
            Version::V35 => FrameKeyOwned::Gcm(key),
            _ => FrameKeyOwned::Crc,
        };
        let frame = match decode_frame(&buf, fk.as_ref()) {
            Ok(Some((f, used))) => {
                buf.drain(..used);
                Some(f)
            }
            Ok(None) => None,
            Err(_) => return,
        };
        let processed = frame.is_some();
        if let Some(f) = frame {
            let pt = decrypt_payload(v, KEY, &key, f.cmd, &f.payload).unwrap_or_default();
            match f.cmd {
                cmd::SESS_KEY_NEG_START => {
                    let ln: [u8; 16] = pt[..16].try_into().unwrap();
                    let rn: [u8; 16] = rand::random();
                    nonces = Some((ln, rn));
                    let mut p = rn.to_vec();
                    p.extend_from_slice(&hmac_sha256(KEY, &ln));
                    out.push((cmd::SESS_KEY_NEG_RESP, p, *KEY));
                }
                cmd::SESS_KEY_NEG_FINISH => {
                    let (ln, rn) = nonces.unwrap();
                    assert_eq!(&pt[..32], &hmac_sha256(KEY, &rn)[..]);
                    session = Some(session_key(v, KEY, &ln, &rn));
                }
                cmd::DP_QUERY | cmd::DP_QUERY_NEW => out.push((f.cmd, status_json(&dps.lock()), key)),
                cmd::HEART_BEAT => out.push((cmd::HEART_BEAT, vec![], key)),
                cmd::CONTROL | cmd::CONTROL_NEW => {
                    let Reply::Dps(m) = parse_reply(&pt) else { return };
                    sets.lock().push(m.clone());
                    dps.lock().extend(m.clone());
                    out.push((f.cmd, vec![], key));
                    let mut changed = m.clone();
                    // IR learn: report a code on the layout's learned DP.
                    if m.get("201").and_then(Value::as_str).map(|s| s.contains("\"study\"")) == Some(true) {
                        changed = d(json!({"202": format!("1{LEARNED}")}));
                    }
                    if m.get("1") == Some(&json!("study")) {
                        changed = d(json!({"2": LEARNED}));
                    }
                    out.push((cmd::STATUS, status_json(&changed), key));
                }
                _ => {}
            }
        }
        for (c, p, k) in out {
            seq += 1;
            let iv: [u8; 12] = rand::random();
            let bytes = encode_payload(v, KEY, &k, seq, c, &p, Some(0), &iv);
            if s.write_all(&bytes).await.is_err() {
                return;
            }
        }
        if processed {
            continue;
        }
        let mut tmp = [0u8; 2048];
        tokio::select! {
            n = s.read(&mut tmp) => match n {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            },
            m = push.recv() => {
                let Ok(m) = m else { return };
                dps.lock().extend(m.clone());
                seq += 1;
                let iv: [u8; 12] = rand::random();
                let bytes = encode_payload(v, KEY, &session.unwrap_or(*KEY), seq, cmd::STATUS, &status_json(&m), Some(0), &iv);
                if s.write_all(&bytes).await.is_err() {
                    return;
                }
            }
            _ = kill.recv() => return,
        }
    }
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

use tokio::net::TcpStream;

#[tokio::test]
async fn conn_query_control_push_every_version() {
    for v in [Version::V31, Version::V33, Version::V34, Version::V35] {
        let fake = Fake::start(v, json!({"1": false, "2": 10})).await;
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", fake.port).parse().unwrap();
        let mut c = conn::Conn::connect(addr, "dev", v, *KEY).await.unwrap();
        if v.needs_session() {
            assert!(c.codec.session_key.is_some(), "{v:?}: session key negotiated");
        }
        assert_eq!(c.query(&[]).await.unwrap(), d(json!({"1": false, "2": 10})), "{v:?}");
        c.set(&d(json!({"1": true}))).await.unwrap();
        let mut got = None;
        for _ in 0..4 {
            for (_, _, r) in c.read_replies().await.unwrap() {
                if let Reply::Dps(m) = r {
                    got = Some(m);
                }
            }
            if got.is_some() {
                break;
            }
        }
        assert_eq!(got, Some(d(json!({"1": true}))), "{v:?}: status after control");
        assert_eq!(fake.sets.lock().clone(), vec![d(json!({"1": true}))]);
        c.heartbeat().await.unwrap();
        fake.push.send(d(json!({"2": 99}))).unwrap();
        let mut pushed = None;
        for _ in 0..4 {
            for (_, _, r) in c.read_replies().await.unwrap() {
                if let Reply::Dps(m) = r {
                    pushed = Some(m);
                }
            }
            if pushed.is_some() {
                break;
            }
        }
        assert_eq!(pushed, Some(d(json!({"2": 99}))), "{v:?}: unsolicited push");
    }
}

#[tokio::test]
async fn wrong_key_fails_negotiation() {
    let fake = Fake::start(Version::V34, json!({"1": true})).await;
    let addr: std::net::SocketAddr = format!("127.0.0.1:{}", fake.port).parse().unwrap();
    let e = conn::Conn::connect(addr, "dev", Version::V34, *b"ffffffffffffffff").await.err().unwrap();
    assert!(format!("{e:#}").contains("negotiation"), "{e:#}");
}

use crate::testkit::hub;

async fn setup_entry(h: &Arc<Hub>, options: Value) -> SetupCtx {
    let entry = ConfigEntry { entry_id: "e".into(), domain: "tuya".into(), title: "Tuya".into(), options: d(options), enabled: true };
    h.storage.set("config_entries/e", &entry).unwrap();
    let mut ctx = SetupCtx::new(h.clone(), entry);
    Tuya.setup(&mut ctx).await.unwrap();
    ctx
}

fn data(v: Value) -> Map<String, Value> {
    d(v)
}

#[tokio::test]
async fn hub_light_plug_push_and_unavailable() {
    let light = Fake::start(Version::V34, json!({"20": true, "21": "white", "22": 505, "23": 0, "24": "000003e803e8"})).await;
    let plug = Fake::start(Version::V33, json!({"1": false, "18": 100, "19": 250, "20": 2300})).await;
    let (h, _d) = hub();
    let _ctx = setup_entry(
        &h,
        json!({"discovery": false, "devices": [
            {"device_id": "lamp1", "local_key": "0123456789abcdef", "ip": format!("127.0.0.1:{}", light.port), "version": "3.4", "name": "Desk lamp", "type": "light"},
            {"device_id": "plug1", "local_key": "0123456789abcdef", "ip": format!("127.0.0.1:{}", plug.port), "version": "3.3", "name": "Kettle", "type": "plug"}
        ]}),
    )
    .await;
    let lid = "light.desk_lamp".to_owned();
    let sid = "switch.kettle".to_owned();
    wait_for("light on", || h.states.get(&lid).map(|s| s.state == "on").unwrap_or(false)).await;
    assert_eq!(h.states.get(&lid).unwrap().attributes["brightness"], 128);
    wait_for("plug off", || h.states.get(&sid).map(|s| s.state == "off").unwrap_or(false)).await;
    assert_eq!(h.states.get("sensor.kettle_power").unwrap().state, "25");
    assert_eq!(h.states.get("sensor.kettle_voltage").unwrap().state, "230");

    h.call_service("light", "turn_on", Target::entities([lid.clone()]), data(json!({"brightness": 255, "color_temp_kelvin": 6500})), Context::new())
        .await
        .unwrap();
    let want = d(json!({"20": true, "21": "white", "22": 1000, "23": 1000}));
    wait_for("set recorded", || light.sets.lock().last() == Some(&want)).await;
    wait_for("brightness 255", || h.states.get(&lid).unwrap().attributes.get("brightness") == Some(&json!(255))).await;
    h.call_service("switch", "toggle", Target::entities([sid.clone()]), Map::new(), Context::new()).await.unwrap();
    let want = d(json!({"1": true}));
    wait_for("set recorded", || plug.sets.lock().last() == Some(&want)).await;
    wait_for("plug on", || h.states.get(&sid).unwrap().state == "on").await;

    // Device-initiated push.
    plug.push.send(d(json!({"19": 18000}))).unwrap();
    wait_for("power push", || h.states.get("sensor.kettle_power").unwrap().state == "1800").await;

    // Raw DP write.
    h.call_service("tuya", "set_dp", Target::entities([sid.clone()]), data(json!({"dp": 9, "value": 30})), Context::new()).await.unwrap();
    let want = d(json!({"9": 30}));
    wait_for("set recorded", || plug.sets.lock().last() == Some(&want)).await;
    h.call_service("tuya", "set_dp", Target::default(), data(json!({"tuya_id": "lamp1", "dps": {"21": "scene"}})), Context::new()).await.unwrap();
    let want = d(json!({"21": "scene"}));
    wait_for("set recorded", || light.sets.lock().last() == Some(&want)).await;

    // Device drops: entities become unavailable, then recover via reconnect.
    let before = plug.conns.load(Ordering::SeqCst);
    plug.kill.send(()).unwrap();
    wait_for("unavailable", || h.states.get(&sid).unwrap().state == "unavailable").await;
    assert_eq!(h.states.get("sensor.kettle_power").unwrap().state, "unavailable");
    wait_for("reconnected", || h.states.get(&sid).unwrap().state == "on" && plug.conns.load(Ordering::SeqCst) > before).await;
}

#[tokio::test]
async fn ir_blaster_send_learn_persist_both_layouts() {
    for (version, dps, layout_dp) in
        [(Version::V35, json!({"201": "", "101": 236, "102": 41}), "201"), (Version::V33, json!({"1": "study_exit", "10": 300, "13": 0}), "1")]
    {
        let fake = Fake::start(version, dps).await;
        let (h, _d) = hub();
        let _ctx = setup_entry(&h, json!({"discovery": false, "devices": [{"device_id": "bf9876543210fedcba01x2", "local_key": "0123456789abcdef", "ip": format!("127.0.0.1:{}", fake.port), "version": version.as_str(), "name": "Smart IR", "type": "ir"}]})).await;
        let rid = "remote.smart_ir".to_owned();
        wait_for("remote on", || h.states.get(&rid).map(|s| s.state == "on").unwrap_or(false)).await;
        wait_for("layout detected", || h.states.get(&rid).unwrap().attributes["ir_layout"].is_string()).await;
        if layout_dp == "201" {
            assert_eq!(h.states.get("sensor.smart_ir_temperature").unwrap().state, "23.6");
            assert_eq!(h.states.get("sensor.smart_ir_humidity").unwrap().state, "41");
        }
        // Learn "power" for device "tv".
        let r = h
            .call_service(
                "remote",
                "learn_command",
                Target::entities([rid.clone()]),
                data(json!({"device": "tv", "command": "power", "timeout": 5})),
                Context::new(),
            )
            .await
            .unwrap();
        assert_eq!(r.response["learned"]["power"], LEARNED);
        wait_for("study exit", || fake.sets.lock().len() >= 2).await;
        let sets = fake.sets.lock().clone();
        if layout_dp == "201" {
            assert_eq!(sets[0], d(json!({"201": "{\"control\":\"study\"}"})));
            assert_eq!(sets[1], d(json!({"201": "{\"control\":\"study_exit\"}"})));
        } else {
            assert_eq!(sets[0], d(json!({"1": "study"})));
            assert_eq!(sets[1], d(json!({"1": "study_exit"})));
        }
        // Persisted in hub storage.
        let book: ir::CodeBook = h.storage.get(&ir::storage_key("bf9876543210fedcba01x2")).unwrap().unwrap();
        assert_eq!(book["tv"]["power"], LEARNED);
        let list = h.call_service("tuya", "list_ir_codes", Target::default(), Map::new(), Context::new()).await.unwrap();
        assert_eq!(list.response["bf9876543210fedcba01x2"]["codes"]["tv"]["power"], LEARNED);

        // Send the learned command twice, then a raw code.
        fake.sets.lock().clear();
        h.call_service(
            "remote",
            "send_command",
            Target::entities([rid.clone()]),
            data(json!({"device": "tv", "command": "power", "num_repeats": 2, "delay_secs": 0})),
            Context::new(),
        )
        .await
        .unwrap();
        h.call_service("remote", "send_command", Target::entities([rid.clone()]), data(json!({"command": ["raw:9000,4500,560"]})), Context::new())
            .await
            .unwrap();
        wait_for("3 sends", || fake.sets.lock().len() >= 3).await;
        let sets = fake.sets.lock().clone();
        assert_eq!(sets.len(), 3);
        if layout_dp == "201" {
            let sent: Value = serde_json::from_str(sets[0]["201"].as_str().unwrap()).unwrap();
            assert_eq!(sent["key1"], format!("1{LEARNED}"));
            assert_eq!(sent["control"], "send_ir");
        } else {
            assert_eq!(sets[0], d(json!({"1": "study_key", "7": LEARNED, "13": 0})));
        }
        assert_eq!(sets[0], sets[1]);
        assert!(h
            .call_service("remote", "send_command", Target::entities([rid.clone()]), data(json!({"device": "tv", "command": "mute"})), Context::new())
            .await
            .is_err());

        h.call_service("remote", "delete_command", Target::entities([rid.clone()]), data(json!({"device": "tv", "command": "power"})), Context::new())
            .await
            .unwrap();
        let book: ir::CodeBook = h.storage.get(&ir::storage_key("bf9876543210fedcba01x2")).unwrap().unwrap();
        assert!(book.is_empty());
    }
}

#[tokio::test]
async fn cloud_import_creates_entities_and_persists_keys() {
    use axum::extract::Path as AxPath;
    use axum::http::HeaderMap;
    use axum::routing::get;
    use axum::{Json, Router};
    let ok = |r: Value| Json(json!({"success": true, "result": r, "t": 1}));
    let check = |hm: &HeaderMap, path_q: &str, token: &str| {
        let t: u64 = hm["t"].to_str().unwrap().parse().unwrap();
        assert_eq!(hm["sign"].to_str().unwrap(), cloud::sign("cid", "sec", token, t, "GET", path_q, ""));
        assert_eq!(hm["client_id"], "cid");
    };
    let ir_spec = json!({"category": "wnykq", "functions": [spec_item(201, "ir_send", "String", json!({}))], "status": [spec_item(202, "ir_study_code", "String", json!({})), spec_item(101, "va_temperature", "Integer", json!({"scale": 1})), spec_item(102, "va_humidity", "Integer", json!({}))]});
    let plug_spec =
        json!({"functions": [spec_item(1, "switch_1", "Boolean", json!({}))], "status": [spec_item(19, "cur_power", "Integer", json!({"scale": 1}))]});
    let app = Router::new()
        .route("/v1.0/token", get(move |hm: HeaderMap| async move {
            check(&hm, "/v1.0/token?grant_type=1", "");
            ok(json!({"access_token": "tok", "uid": "x"}))
        }))
        .route("/v1.0/iot-01/associated-users/devices", get(move |hm: HeaderMap| async move {
            check(&hm, "/v1.0/iot-01/associated-users/devices?size=50", "tok");
            assert_eq!(hm["access_token"], "tok");
            ok(json!({"devices": [{"uid": "u1"}], "has_more": false}))
        }))
        .route("/v1.3/iot-03/devices", get(move |hm: HeaderMap| async move {
            check(&hm, "/v1.3/iot-03/devices?page_size=75&source_id=u1&source_type=tuyaUser", "tok");
            ok(json!({"list": [
                {"id": "bf9876543210fedcba01x2", "name": "Smart IR", "local_key": "0123456789abcdef", "category": "wnykq", "product_id": "keycmhjv873dhvsn", "product_name": "S06", "ip": "8.8.8.8", "sub": false},
                {"id": "plug9", "name": "Smart Plug", "local_key": "abcdefghijklmnop", "category": "cz", "sub": false},
                {"id": "tvremote", "name": "TV", "category": "infrared_tv", "sub": true, "node_id": "n1", "gateway_id": "bf9876543210fedcba01x2"}
            ], "has_more": false}))
        }))
        .route("/v1.1/devices/{id}/specifications", get(move |AxPath(id): AxPath<String>| {
            let (ir_spec, plug_spec) = (ir_spec.clone(), plug_spec.clone());
            async move {
                match id.as_str() {
                    "bf9876543210fedcba01x2" => ok(ir_spec),
                    "plug9" => ok(plug_spec),
                    _ => Json(json!({"success": false, "msg": "permission deny", "code": 1106})),
                }
            }
        }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    let (h, _d) = hub();
    let _ctx = setup_entry(&h, json!({"discovery": false, "cloud_client_id": "cid", "cloud_client_secret": "sec", "cloud_base_url": base, "devices": [{"device_id": "plug9", "name": "Kettle", "ip": "127.0.0.1:1"}]})).await;
    // Entities from the imported schema; sub-device skipped.
    assert!(h.states.get("remote.smart_ir").is_some());
    assert!(h.states.get("sensor.smart_ir_va_temperature").is_some(), "{:?}", h.states.entity_ids());
    assert!(h.states.get("switch.kettle_switch_1").is_some(), "{:?}", h.states.entity_ids());
    assert_eq!(h.states.get("sensor.kettle_cur_power").map(|s| s.attributes["device_class"].clone()), Some(json!("power")), "{:?}", h.states.entity_ids());
    assert!(!h.states.entity_ids().iter().any(|e| e.contains("tv")));
    // Keys persisted in the entry: nothing needs the cloud afterwards.
    let e: ConfigEntry = h.storage.get("config_entries/e").unwrap().unwrap();
    let cd = e.options["cloud_devices"].as_array().unwrap();
    assert_eq!(cd.len(), 3);
    let irdev = cd.iter().find(|d| d["device_id"] == "bf9876543210fedcba01x2").unwrap();
    assert_eq!((irdev["local_key"].clone(), irdev["type"].clone(), irdev["ir_layout"].clone()), (json!("0123456789abcdef"), json!("ir"), json!("legacy")));
    assert!(irdev["dp_schema"].is_array());
    let sub = cd.iter().find(|d| d["device_id"] == "tvremote").unwrap();
    assert_eq!((sub["parent"].clone(), sub["node_id"].clone()), (json!("bf9876543210fedcba01x2"), json!("n1")));

    // refresh_keys re-imports and reports.
    let r = h.call_service("tuya", "refresh_keys", Target::default(), Map::new(), Context::new()).await.unwrap();
    assert_eq!(r.response["devices"], 3);

    // Keys in the stored device lists never leave the API.
    let schema = Tuya.config_schema();
    let mut shown = e.options.clone();
    crate::api::redact_options(&mut shown, Some(&schema));
    assert!(!serde_json::to_string(&shown).unwrap().contains("0123456789abcdef"), "{shown:?}");
    assert!(!serde_json::to_string(&shown).unwrap().contains("abcdefghijklmnop"), "{shown:?}");
    // Saving the shown options back keeps the stored keys.
    let mut back = shown.clone();
    crate::api::keep_secrets(&mut back, &e.options, Some(&schema));
    assert_eq!(back, e.options);
}

#[tokio::test]
async fn cloud_import_ignores_base_url_from_call_data() {
    // A listener that would receive the signed request if base_url were honoured.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h2 = hits.clone();
    tokio::spawn(async move {
        while let Ok((_s, _)) = l.accept().await {
            h2.fetch_add(1, Ordering::SeqCst);
        }
    });
    let (h, _d) = hub();
    let _ctx = setup_entry(&h, json!({"discovery": false})).await;
    // Unknown region: fails before any request, so base_url was not used.
    let call = data(json!({"client_id": "cid", "client_secret": "sec", "region": "zz", "base_url": format!("http://{addr}")}));
    let e = h.call_service("tuya", "cloud_import", Target::default(), call, Context::new()).await.err().unwrap();
    assert!(format!("{e:#}").contains("unknown Tuya region"), "{e:#}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    // Cloud services are admin-only (they return local keys).
    assert!(crate::auth::perm::service_admin_only(&h, "tuya", "cloud_import"));
    assert!(crate::auth::perm::service_admin_only(&h, "tuya", "refresh_keys"));
}
