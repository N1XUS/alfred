//! Bluetooth tests: parser fixtures (real advertisements from the BTHome spec
//! and the Bluetooth-Devices / pySwitchbot test suites), matcher + dedupe +
//! stale timeout, ESPHome proxy decoding, kernel mgmt decoding and an
//! end-to-end run with a fake ESPHome Bluetooth proxy.

use super::adv::build_ad;
use super::parsers::{self, ParseError, Update};
use super::*;
use serde_json::json;

fn h(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

/// Advertisement with one 16-bit service data entry.
fn sd(addr: &str, name: Option<&str>, uuid: u16, data: &str) -> Advertisement {
    let mut a = Advertisement::new(addr, -60, "test");
    a.name = name.map(str::to_owned);
    a.service_data.insert(uuid16(uuid), h(data));
    a
}

fn mfr(addr: &str, name: Option<&str>, id: u16, data: &str) -> Advertisement {
    let mut a = Advertisement::new(addr, -60, "test");
    a.name = name.map(str::to_owned);
    a.manufacturer_data.insert(id, h(data));
    a
}

fn v(u: &Update, key: &str) -> f64 {
    u.get_f64(key).unwrap_or_else(|| panic!("no {key} in {:?}", u.sensors))
}

fn b(u: &Update, key: &str) -> bool {
    u.get_bin(key).unwrap_or_else(|| panic!("no binary {key} in {:?}", u.binary))
}

// ---------------------------------------------------------------- BTHome

const BTHOME_KEY: &str = "231d39c1d7cc1ab1aee224cd096db932";

fn bthome(data: &str) -> Update {
    parsers::bthome::parse(&sd("A4:C1:38:8D:18:B2", Some("ATC_8D18B2"), 0xfcd2, data), None).unwrap()
}

#[test]
fn bthome_unencrypted_vectors() {
    let u = bthome("4002ca0903bf13");
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (25.06, 50.55));
    assert_eq!(u.get("temperature").unwrap().as_f64(), Some(25.06));
    assert!(!u.encrypted);

    let u = bthome("400009015d025d0903b718");
    assert_eq!(u.packet_id, Some(9));
    assert_eq!((v(&u, "battery"), v(&u, "temperature"), v(&u, "humidity")), (93.0, 23.97, 63.27));

    let u = bthome("4002ca0902cf09");
    assert_eq!((v(&u, "temperature_1"), v(&u, "temperature_2")), (25.06, 25.11));

    let u = bthome("4002ca0902cf0902cf0803b71803b717015d");
    assert_eq!((v(&u, "temperature_1"), v(&u, "temperature_2"), v(&u, "temperature_3")), (25.06, 25.11, 22.55));
    assert_eq!((v(&u, "humidity_1"), v(&u, "humidity_2"), v(&u, "battery")), (63.27, 60.71, 93.0));

    assert_eq!(v(&bthome("4004138a01"), "pressure"), 1008.83);
    assert_eq!(v(&bthome("4005138a14"), "illuminance"), 13460.67);
    assert_eq!(v(&bthome("4057ea"), "temperature"), -22.0);
    assert!(b(&bthome("400f01"), "generic"));
    assert!(!b(&bthome("401100"), "opening"));
    assert_eq!(bthome("44505d396164").get("timestamp").unwrap(), &json!("2023-05-14T19:41:17+00:00"));
    assert_eq!(bthome("44530c48656c6c6f20576f726c6421").get("text").unwrap(), &json!("Hello World!"));
    // MAC included in the payload (flag bit 1).
    assert_eq!(v(&bthome("42b2188d38c1a404138a01"), "pressure"), 1008.83);
    // Trigger-based flag → sleepy device.
    assert!(bthome("44505d396164").sleepy);
    // Version 1 / garbage is not ours.
    assert_eq!(parsers::bthome::parse(&sd("A4:C1:38:8D:18:B2", None, 0xfcd2, "02ca09"), None), Err(ParseError::Unsupported));
}

#[test]
fn bthome_events() {
    let u = bthome("40005201643a01");
    assert_eq!(u.packet_id, Some(82));
    assert_eq!(v(&u, "battery"), 100.0);
    assert_eq!((u.events[0].key.as_str(), u.events[0].event.as_str()), ("button", "press"));

    assert_eq!(bthome("403a04").events[0].event, "long_press");
    assert_eq!(bthome("403a80").events[0].event, "hold_press");
    assert_eq!(bthome("403a81").events[0].event, "hold_release");

    // Three buttons: none / press / triple_press.
    let u = bthome("403a003a013a03");
    let ev: Vec<(&str, &str)> = u.events.iter().map(|e| (e.key.as_str(), e.event.as_str())).collect();
    assert_eq!(ev, vec![("button_2", "press"), ("button_3", "triple_press")]);

    let u = bthome("403c0103");
    assert_eq!((u.events[0].key.as_str(), u.events[0].event.as_str(), &u.events[0].data["steps"]), ("dimmer", "rotate_left", &json!(3)));
    let u = bthome("403c02c8");
    assert_eq!((u.events[0].event.as_str(), &u.events[0].data["steps"]), ("rotate_right", &json!(200)));
}

#[test]
fn bthome_encrypted_vectors() {
    let key = h(BTHOME_KEY);
    let addr = "54:48:E6:8F:80:A5";
    let enc = |data: &str, key: Option<&[u8]>| parsers::bthome::parse(&sd(addr, Some("SBHT-003C"), 0xfcd2, data), key);
    let u = enc("41a47266c95f730011223378237214", Some(&key)).unwrap();
    assert!(u.encrypted);
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (25.06, 50.55));
    // MAC in payload + encrypted.
    let u = enc("43a5808fe64854f196c06ffb4900112233f08ecbde", Some(&key)).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (25.06, 50.55));
    // bthome.io/encryption example.
    let u = enc("41e445f3c9962b332211006c7c4519", Some(&key)).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (25.06, 50.55));
    // Motion sensor.
    assert!(b(&enc("4187b90011223372b0231f", Some(&key)).unwrap(), "motion"));
    // No key / wrong key.
    assert_eq!(enc("41a47266c95f730011223378237214", None), Err(ParseError::NeedsKey));
    let mut wrong = key.clone();
    wrong[0] ^= 1;
    assert_eq!(enc("41a47266c95f730011223378237214", Some(&wrong)), Err(ParseError::BadKey));
    // Shelly BLU button (only the bindkey verification is asserted upstream).
    let shelly = sd("B4:35:22:F5:3D:A4", None, 0xfcd2, "450aeb84467f85ba0100003188788c");
    assert!(parsers::bthome::parse(&shelly, Some(&h("90bffd73cb6b26ef58a7a8eba9232036"))).is_ok());
    // Round trip through our encoder.
    let mac = [0x54, 0x48, 0xe6, 0x8f, 0x80, 0xa5];
    assert_eq!(hex::encode(parsers::bthome::encrypt(&key, &mac, 0x41, &h("02ca0903bf13"), 0x0011_2233)), "41e445f3c9962b332211006c7c4519");
}

// ---------------------------------------------------------------- Xiaomi

fn xiaomi(addr: &str, data: &str, key: Option<&str>) -> Result<Update, ParseError> {
    let k = key.map(h);
    parsers::xiaomi::parse(&sd(addr, None, 0xfe95, data), k.as_deref())
}

#[test]
fn xiaomi_unencrypted() {
    let u = xiaomi("58:2D:34:3B:2E:BF", "5020aa01a3bf2e3b342d580d1004b40095020a10013b", None).unwrap();
    assert_eq!(u.model.as_deref(), Some("LYWSDCGQ"));
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery"), v(&u, "voltage")), (18.0, 66.1, 59.0, 1.272));

    let u = xiaomi("A4:C1:38:B4:94:4C", "50305b05034c94b438c1a40d10041001ea01", None).unwrap();
    assert_eq!(u.model.as_deref(), Some("LYWSD03MMC"));
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (27.2, 49.0));
    let u = xiaomi("A4:C1:38:B4:94:4C", "50308703034c94b438c1a40d10041001ea01", None).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "humidity")), (Some("MHO-C401"), 49.0));

    assert_eq!(v(&xiaomi("C4:7C:8D:6B:4F:F3", "7120980012f34f6b8d7cc40d041002c400", None).unwrap(), "temperature"), 19.6);
    // Flower care: one value per advertisement.
    let a = "C4:7C:8D:6A:3E:7A";
    assert_eq!(v(&xiaomi(a, "71209800667a3e6a8d7cc40d071003000000", None).unwrap(), "illuminance"), 0.0);
    assert_eq!(v(&xiaomi(a, "71209800687a3e6a8d7cc40d0910025702", None).unwrap(), "conductivity"), 599.0);
    assert_eq!(v(&xiaomi(a, "71209800477a3e6a8d7cc40d08100140", None).unwrap(), "moisture"), 64.0);
    let u = xiaomi(a, "71209800697a3e6a8d7cc40d041002f400", None).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "temperature")), (Some("HHCCJCY01"), 24.4));
}

#[test]
fn xiaomi_encrypted_v4_v5() {
    let u = xiaomi("A4:C1:38:02:83:F4", "58585b0550f4830238c1a495ef58763c26000097e2abb5", Some("e9ea895fac7cca6d30532432a516f3a8")).unwrap();
    assert!(u.encrypted);
    assert_eq!((u.model.as_deref(), v(&u, "humidity")), (Some("LYWSD03MMC"), 46.0));
    assert_eq!(xiaomi("A4:C1:38:02:83:F4", "58585b0550f4830238c1a495ef58763c26000097e2abb5", None), Err(ParseError::NeedsKey));
    assert_eq!(
        xiaomi("A4:C1:38:02:83:F4", "58585b0550f4830238c1a495ef58763c26000097e2abb5", Some("f9ea895fac7cca6d30532432a516f3a8")),
        Err(ParseError::BadKey)
    );

    let u = xiaomi("5A:58:2D:34:12:5F", "5858480b685f12342d585a0b1841e2aa000e00a4964fb5", Some("814aac74c4f17b6c1581e1ab87816b99")).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "humidity")), (Some("CGG1-ENCRYPTED"), 59.6));
    let u = xiaomi("A4:C1:38:56:53:84", "5858e4162c84535638c1a42b6ef2e91200006c884d9e", Some("a115210eed7a88e50ad52662e732a9fb")).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "humidity")), (Some("LYWSD02MMC"), 58.0));
    // v4 without MAC in the frame.
    let u = xiaomi("2C:11:65:25:70:04", "48590312a41b776e7c96add7000000f2bf545b", Some("b2cf9a553d53571b5657defd582d676e")).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "humidity")), (Some("XMWSDJ04MMC"), 45.0));
    let u = xiaomi("A4:C1:38:80:15:07", "4859b5553a8699bda053448f1200005b046d6a", Some("4d8f1373fb4d3bab557d0ebd1c78f8c4")).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "temperature")), (Some("MJWSD06MMC"), 25.2));
}

#[test]
fn xiaomi_motion_and_door() {
    let key = Some("4960bb9f8711b4ffd7df1756d11427ae");
    let u = xiaomi("18:C2:3C:20:8E:77", "58598d0a8c778e203cc2185a273628ec32060000c4264015", key).unwrap();
    assert_eq!(u.model.as_deref(), Some("RTCGQ02LM"));
    assert!(b(&u, "motion") && b(&u, "light"));
    let u = xiaomi("18:C2:3C:20:8E:77", "48598d0a927953750fed0f990600005cad2c29", key).unwrap();
    assert!(!b(&u, "motion"));

    let u = xiaomi("E4:AA:EC:81:21:AE", "58588b09a3ae2181ecaae40e2c553c040000d28a500c", Some("017e52d2684779298709b117c0a75a7b")).unwrap();
    assert_eq!(u.model.as_deref(), Some("MCCGQ02HL"));
    assert!(b(&u, "opening") && b(&u, "door_left_open"));
}

#[test]
fn xiaomi_legacy_encrypted_dimmer() {
    let key = Some("b853075158487ca39a5b5ea9");
    let u = xiaomi("F8:24:41:C5:98:8B", "5830b603d28b98c54124f8c3491476757e00000099", key).unwrap();
    assert_eq!((u.events[0].key.as_str(), u.events[0].event.as_str(), &u.events[0].data["number_of_presses"]), ("dimmer", "press", &json!(1)));
    let u = xiaomi("F8:24:41:C5:98:8B", "5830b603368b98c54124f88bb8f2661351000000d6", key).unwrap();
    assert_eq!((u.events[0].event.as_str(), &u.events[0].data["steps"]), ("rotate_left", &json!(1)));
    // Legacy frames have no verifiable tag: a wrong key is caught by the object parser.
    assert_eq!(xiaomi("F8:24:41:C5:98:8B", "5830b603d28b98c54124f8c3491476757e00000099", Some("b853075158487aa39a5b5ea9")), Err(ParseError::BadKey));
}

#[test]
fn atc_pvvx_custom_firmware() {
    let a = "A4:C1:38:8D:18:B2";
    let p = |d: &str, k: Option<&str>| parsers::atc::parse(&sd(a, Some("ATC_8D18B2"), 0x181a, d), k.map(h).as_deref());
    let u = p("a4c1388d18b201122f640ca025", None).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery"), v(&u, "voltage")), (27.4, 47.0, 100.0, 3.232));
    let u = p("b2188d38c1a4590aad13b6091f1e05", None).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery"), v(&u, "voltage")), (26.49, 50.37, 31.0, 2.486));
    let key = Some("b9ea895fac7eea6d30532432a516f3a3");
    let u = p("11d603fbfa7b6dfb1e26fd", key).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (23.45, 41.73, 61.0));
    let u = p("58e9e6556581b3f9", key).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (26.5, 47.0, 100.0));
    assert_eq!(p("58e9e6556581b3f9", None), Err(ParseError::NeedsKey));
    // Routed through the xiaomi_ble domain.
    let r = parsers::parse("xiaomi_ble", &sd(a, None, 0x181a, "a4c1388d18b201122f640ca025"), &Default::default()).unwrap().unwrap();
    assert_eq!(v(&r[0], "temperature"), 27.4);
}

// ---------------------------------------------------------------- Govee

#[test]
fn govee_vectors() {
    let g = |name: &str, id: u16, d: &str| parsers::govee::parse(&mfr("A4:C1:38:00:00:01", Some(name), id, d)).unwrap();
    let u = g("GVH5075_2762", 0xec88, "000341c264004c000215494e54454c4c495f524f434b535f48575075f2ff0c");
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (Some("H5075"), 21.3, 44.2, 100.0));
    let u = g("GVH5075_DBF8", 0xec88, "00034db26400");
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (21.6, 49.8, 100.0));
    let u = g("GVH5075_DBF8", 0xec88, "00030fc93500");
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (20.0, 64.9, 53.0));
    // Out-of-range value: only battery is reported.
    let u = g("GVH5075_DBF8", 0xec88, "00bc00043e27");
    assert!(u.get("temperature").is_none());
    assert_eq!(v(&u, "battery"), 62.0);
    let u = g("GVH5072_ABCD", 0xec88, "00034db26400");
    assert_eq!((u.model.as_deref(), v(&u, "temperature")), (Some("H5072"), 21.6));
    let u = g("Govee_H5074_5FF4", 0xec88, "00e609bc126402");
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (Some("H5074"), 25.34, 47.96, 100.0));
    let u = g("GVH5100_7738", 1, "010103465464");
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (Some("H5100"), 21.4, 61.2, 100.0));
    let u = g("GVH5177_2EC8", 1, "0101033626644c000215494e54454c4c495f524f434b535f48575177f2ffc2");
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity")), (Some("H5177"), 21.0, 47.0));
    let u = g("Govee_H5179_3CD5", 0x8801, "ec0001010a0aa40664");
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (Some("H5179"), 25.7, 17.0, 100.0));
    let u = g("GV5179_6319", 1, "010103b31464");
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (24.2, 45.2));
    // H5101/H5102 use the same 0x0001 format.
    let u = g("GVH5101_1234", 1, "010103465464");
    assert_eq!((u.model.as_deref(), v(&u, "temperature")), (Some("H5101"), 21.4));
    // Negative temperature (sign bit of the packed value): -3.5 °C, 44.5 %.
    let u = g("GVH5075_2762", 0xec88, "00808a756400");
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (-3.5, 44.5));
}

// ---------------------------------------------------------------- SwitchBot

fn switchbot(svc: &str, m: Option<&str>) -> Update {
    let mut a = sd("C0:11:22:33:44:55", None, 0xfd3d, svc);
    if let Some(m) = m {
        a.manufacturer_data.insert(2409, h(m));
    }
    parsers::switchbot::parse(&a).unwrap()
}

#[test]
fn switchbot_vectors() {
    let u = switchbot("5400e4069835", Some("d7c17d5deb43de03069835"));
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (Some("Meter"), 24.6, 53.0, 100.0));
    let u = switchbot("5400e4069835", None);
    assert_eq!((v(&u, "temperature"), v(&u, "humidity")), (24.6, 53.0));
    let u = switchbot("7700e4", Some("aabbccddeeffe00f06983500"));
    assert_eq!((u.model.as_deref(), v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (Some("Outdoor Meter"), 24.6, 53.0, 100.0));

    let u = switchbot("6440da020017005144", Some("cb39cdc43d46849c0017005144"));
    assert_eq!(u.model.as_deref(), Some("Contact Sensor"));
    assert!(b(&u, "contact") && b(&u, "motion") && !b(&u, "light"));
    assert_eq!((v(&u, "battery"), v(&u, "button_count")), (90.0, 4.0));
    let u = switchbot("6400da040046018fc4", None);
    assert!(b(&u, "contact") && !b(&u, "motion"));

    let u = switchbot("7340e2003801", Some("c0219ae8bc49695c0038"));
    assert_eq!(u.model.as_deref(), Some("Motion Sensor"));
    assert!(b(&u, "motion") && !b(&u, "light"));
    assert_eq!(v(&u, "battery"), 98.0);
    assert!(!b(&switchbot("7300e2006601", Some("c0219ae8bc496a1c0066")), "motion"));

    let mut a = sd("C0:11:22:33:44:56", None, 0x0d00, "4810e1");
    a.manufacturer_data.insert(89, h("d82eadcd0d85"));
    let u = parsers::switchbot::parse(&a).unwrap();
    assert_eq!((u.model.as_deref(), v(&u, "battery")), (Some("Bot"), 97.0));
    assert!(u.get_bin("switch").is_none(), "press mode: no on/off state");

    let u = switchbot("63c058001104", Some("e7ab46ac8f927c0f001104"));
    assert_eq!((u.model.as_deref(), v(&u, "position"), v(&u, "battery"), v(&u, "light_level")), (Some("Curtain"), 100.0, 88.0, 1.0));
    assert!(!b(&u, "moving") && b(&u, "calibrated"));
    let u = switchbot("7bc049001104", Some("aabbccddeefff7070011040049"));
    assert_eq!((u.model.as_deref(), v(&u, "position"), v(&u, "battery")), (Some("Curtain 3"), 100.0, 73.0));
}

// ---------------------------------------------------------------- iBeacon / Inkbird / ThermoBeacon

#[test]
fn ibeacon_vector_and_distance() {
    let mut a = mfr("AA:BB:CC:DD:EE:01", None, 76, "0215426c7565436861726d426561636f6e730efe1355c5");
    a.rssi = -60;
    let u = parsers::ibeacon::parse(&a).unwrap();
    assert_eq!(u.device_key, "426c7565-4368-6172-6d42-6561636f6e73_3838_4949");
    assert_eq!((v(&u, "power"), v(&u, "major"), v(&u, "minor")), (-59.0, 3838.0, 4949.0));
    assert_eq!(v(&u, "estimated_distance").round(), 1.0);
    assert_eq!(parsers::ibeacon::distance(-59, -70).map(f64::round), Some(3.0));
    assert!((parsers::ibeacon::distance(-59, -60).unwrap() - 1.135_236_299_036_289_9).abs() < 1e-9);
    assert!((parsers::ibeacon::distance(-3, -3).unwrap() - 1.01076).abs() < 1e-9);
    assert!((parsers::ibeacon::distance(-4, -3).unwrap() - 0.056_313_514_709_472_656).abs() < 1e-9);
    assert_eq!(parsers::ibeacon::distance(12, -80), Some(400.0));
    // Tilt hydrometer UUID is not a presence beacon.
    let tilt = mfr("AA:BB:CC:DD:EE:02", None, 76, "0215a495bb10c5b14b44b5121370f02d74de00010002c5");
    assert_eq!(parsers::ibeacon::parse(&tilt), Err(ParseError::Unsupported));
}

#[test]
fn inkbird_and_thermobeacon() {
    let u = parsers::inkbird::parse(&mfr("49:22:01:00:00:01", Some("sps"), 2044, "c71200c83d5606")).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (20.44, 48.07, 86.0));
    let u = parsers::inkbird::parse(&mfr("49:22:01:00:00:01", Some("sps"), 2248, "84140088996406")).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "battery")), (22.48, 52.52, 100.0));

    let mut a = mfr("38:1F:8D:00:00:01", Some("ThermoBeacon"), 16, "0000b002000047a4e20c8001b6024a000000");
    a.service_uuids.push(uuid16(0xfff0));
    let u = parsers::thermobeacon::parse(&a).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "voltage"), v(&u, "battery")), (24.0, 43.38, 3.3, 100.0));
    assert!(!b(&u, "button"));
    let mut a = mfr("38:1F:8D:00:00:02", None, 48, "00008b0100005d44d60b5901590344000c00");
    a.service_uuids.push(uuid16(0xfff0));
    let u = parsers::thermobeacon::parse(&a).unwrap();
    assert_eq!((v(&u, "temperature"), v(&u, "humidity"), v(&u, "voltage"), v(&u, "battery")), (21.56, 53.56, 3.03, 100.0));
}

// ---------------------------------------------------------------- AD parsing, matchers, table

#[test]
fn ad_structures_round_trip() {
    let raw = build_ad(Some("ATC_8D18B2"), &[(0xfcd2, &h("4002ca0903bf13"))], &[(0x0969, &[1, 2, 3])]);
    let a = Advertisement::from_raw("a4:c1:38:8d:18:b2", 0, -70, &raw, "x");
    assert_eq!(a.address, "A4:C1:38:8D:18:B2");
    assert_eq!(a.name.as_deref(), Some("ATC_8D18B2"));
    assert_eq!(a.service_data16(0xfcd2), Some(&h("4002ca0903bf13")[..]));
    assert_eq!(a.manufacturer_data[&0x0969], vec![1, 2, 3]);
    // 16-bit and 128-bit service UUID lists, tx power; truncated element stops parsing.
    let mut a = Advertisement::default();
    adv::parse_ad(&h("0303f0ff110700112233445566778899aabbccddeeff020af4"), &mut a);
    assert_eq!(a.service_uuids, vec![uuid16(0xfff0), "ffeeddcc-bbaa-9988-7766-554433221100".to_owned()]);
    assert_eq!(a.tx_power, Some(-12));
    let mut a = Advertisement::default();
    adv::parse_ad(&h("05ff4c00"), &mut a);
    assert!(a.manufacturer_data.is_empty());
    assert_eq!(normalize_uuid("FCD2"), uuid16(0xfcd2));
    assert_eq!(normalize_uuid("0xFCD2"), uuid16(0xfcd2));
    assert_eq!(adv::short_uuid(&uuid16(0x181a)), Some(0x181a));
    assert_eq!(mac_from_u64(0xA4C1_388D_18B2), "A4:C1:38:8D:18:B2");
}

#[test]
fn matchers() {
    let a = sd("A4:C1:38:8D:18:B2", Some("GVH5075_1234"), 0xfcd2, "40");
    assert!(BluetoothMatcher::service_data(0xfcd2).matches(&a));
    assert!(!BluetoothMatcher::service_data(0xfe95).matches(&a));
    assert!(BluetoothMatcher::local_name("GVH5*").matches(&a));
    assert!(!BluetoothMatcher::local_name("GVH5").matches(&a));
    let m = mfr("AA:BB:CC:DD:EE:01", None, 76, "0215aa");
    assert!(BluetoothMatcher::manufacturer(76).with_data_start(&[2, 0x15]).matches(&m));
    assert!(!BluetoothMatcher::manufacturer(76).with_data_start(&[0x10]).matches(&m));
    // All given fields must match.
    let both = BluetoothMatcher { local_name: Some("GV*".into()), manufacturer_id: Some(1), ..Default::default() };
    assert!(!both.matches(&a));
    assert!(!BluetoothMatcher::default().matches(&a), "an empty matcher matches nothing");
    // Matchers from plugin manifests (JSON).
    let j: BluetoothMatcher = serde_json::from_value(json!({"service_data_uuid": "fcd2"})).unwrap();
    assert!(j.matches(&a));
}

#[test]
fn table_dedupe_best_source_and_stale() {
    let mut t = Table::default();
    let t0 = Instant::now();
    let at = Utc::now();
    let mut a = sd("A4:C1:38:8D:18:B2", Some("x"), 0xfcd2, "4002ca0903bf13");
    a.source = "proxy1".into();
    a.rssi = -80;
    assert!(t.ingest(&a, t0, at), "first sighting dispatched");
    // Same advertisement through a second proxy, slightly louder: recorded, not dispatched.
    let mut b2 = a.clone();
    b2.source = "proxy2".into();
    b2.rssi = -70;
    assert!(!t.ingest(&b2, t0 + Duration::from_secs(1), at));
    let d = &t.devices["A4:C1:38:8D:18:B2"];
    assert_eq!((d.best.as_str(), d.rssi(), d.sources.len()), ("proxy1", -80, 2));
    // Much louder (> threshold): switch.
    b2.rssi = -60;
    assert!(t.ingest(&b2, t0 + Duration::from_secs(2), at));
    assert_eq!(t.devices["A4:C1:38:8D:18:B2"].best, "proxy2");
    // Preferred source goes stale: the other one takes over.
    assert!(!t.ingest(&a, t0 + Duration::from_secs(3), at));
    assert!(t.ingest(&a, t0 + Duration::from_secs(2) + SOURCE_STALE + Duration::from_secs(1), at));
    assert_eq!(t.devices["A4:C1:38:8D:18:B2"].best, "proxy1");
    // Merged payload keeps the name; history is capped.
    for i in 0..30 {
        t.ingest(&a, t0 + Duration::from_secs(100 + i), at);
    }
    assert_eq!(t.devices["A4:C1:38:8D:18:B2"].history.len(), 20);
    assert_eq!(t.devices["A4:C1:38:8D:18:B2"].adv.name.as_deref(), Some("x"));
    // Stale timeout: proxy2 drops out first, then the device.
    let now = t0 + Duration::from_secs(2) + DEVICE_TIMEOUT + Duration::from_secs(1);
    assert!(t.expire(now, DEVICE_TIMEOUT).is_empty());
    assert_eq!(t.devices["A4:C1:38:8D:18:B2"].sources.len(), 1);
    let gone = t.expire(t0 + Duration::from_secs(200) + DEVICE_TIMEOUT, DEVICE_TIMEOUT);
    assert_eq!(gone, vec!["A4:C1:38:8D:18:B2".to_owned()]);
    assert!(t.devices.is_empty());
}

#[test]
fn discovery_items_for_advertisements() {
    let (storage, dir) = crate::core::storage::Storage::temp();
    let i = crate::integrations::IntegrationManager::new(Hub::new(storage, dir.path().to_owned()).unwrap());
    let owners: Vec<_> = i
        .list()
        .iter()
        .map(|i| (crate::discovery::Owner { domain: i.domain().into(), name: i.name().into(), kind: "builtin" }, i.discovery()))
        .filter(|(_, m)| !m.is_empty())
        .collect();

    let f = discover(&owners, &sd("A4:C1:38:8D:18:B2", Some("ATC_8D18B2"), 0xfcd2, "4002ca0903bf13"));
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].key().as_str(), f[0].name.as_str(), f[0].source), ("bthome:a4c1388d18b2", "ATC_8D18B2", crate::discovery::Source::Bluetooth));
    assert_eq!(f[0].options["address"], "A4:C1:38:8D:18:B2");
    assert!(!f[0].properties.contains_key("encrypted"));

    let f = discover(&owners, &sd("A4:C1:38:02:83:F4", None, 0xfe95, "58585b0550f4830238c1a495ef58763c26000097e2abb5"));
    assert_eq!(f[0].key(), "xiaomi_ble:a4c1380283f4");
    assert_eq!(f[0].properties["encrypted"], "yes");
    assert_eq!(f[0].properties["model"], "LYWSD03MMC");
    assert_eq!(f[0].name, "LYWSD03MMC 83F4");

    // Matched by the matcher but rejected by the parser (not a sensor frame).
    assert!(discover(&owners, &sd("A4:C1:38:02:83:F5", None, 0xfe95, "0000")).is_empty());
    let f = discover(&owners, &mfr("AA:BB:CC:DD:EE:01", None, 76, "0215426c7565436861726d426561636f6e730efe1355c5"));
    assert_eq!(f[0].key(), "ibeacon:ibeacon");
    // An Apple non-iBeacon frame matches nothing.
    assert!(discover(&owners, &mfr("AA:BB:CC:DD:EE:01", None, 76, "1005")).is_empty());
    assert_eq!(matched_domains(&owners, &sd("C0:11:22:33:44:55", None, 0xfd3d, "5400e4069835")), vec!["switchbot".to_owned()]);
}

// ---------------------------------------------------------------- kernel mgmt

#[test]
fn mgmt_encoding() {
    assert_eq!(mgmt::command(mgmt::OP_START_DISCOVERY, 0, &[mgmt::ADDR_TYPE_LE]), vec![0x23, 0x00, 0x00, 0x00, 0x01, 0x00, 0x06]);
    // Device Found: addr (LE), type, rssi, flags, eir len, eir.
    let eir = build_ad(None, &[(0xfcd2, &h("4002ca0903bf13"))], &[]);
    let mut ev = vec![0x12, 0x00, 0x00, 0x00];
    let mut p = vec![0xb2, 0x18, 0x8d, 0x38, 0xc1, 0xa4, 0x01, 0xc4, 0, 0, 0, 0];
    p.extend_from_slice(&(eir.len() as u16).to_le_bytes());
    p.extend_from_slice(&eir);
    ev.extend_from_slice(&(p.len() as u16).to_le_bytes());
    ev.extend_from_slice(&p);
    let (idx, e) = mgmt::parse_event(&ev).unwrap();
    assert_eq!(idx, 0);
    let mgmt::Event::DeviceFound(f) = e else { panic!("{e:?}") };
    let a = f.to_advertisement("hci0");
    assert_eq!((a.address.as_str(), a.rssi, a.connectable), ("A4:C1:38:8D:18:B2", -60, true));
    assert_eq!(a.service_data16(0xfcd2), Some(&h("4002ca0903bf13")[..]));
    // Adv Monitor Device Found = handle + same layout.
    let mut ev2 = vec![0x2f, 0x00, 0x00, 0x00];
    let mut p2 = vec![0x01, 0x00];
    p2.extend_from_slice(&p);
    ev2.extend_from_slice(&(p2.len() as u16).to_le_bytes());
    ev2.extend_from_slice(&p2);
    assert!(matches!(mgmt::parse_event(&ev2), Some((0, mgmt::Event::DeviceFound(_)))));
    // Command complete.
    assert_eq!(mgmt::parse_event(&[1, 0, 0, 0, 3, 0, 0x23, 0, 0x0a]), Some((0, mgmt::Event::CmdComplete { op: 0x23, status: 0x0a, params: vec![] })));
    // Patterns from the built-in matchers.
    let ms: Vec<BluetoothMatcher> = devices::integrations().iter().flat_map(|i| i.discovery().bluetooth).collect();
    let pats = mgmt::patterns(&ms);
    assert!(pats.contains(&(0x16, 0, vec![0xd2, 0xfc])));
    assert!(pats.contains(&(0xff, 0, vec![0x4c, 0x00, 0x02, 0x15])));
    assert!(pats.contains(&(0x09, 0, b"sps".to_vec())));
    let params = mgmt::monitor_params(&pats[..1]);
    assert_eq!(params.len(), 1 + 3 + 31);
    assert_eq!(&params[..6], &[1, 0x16, 0, 2, 0xd2, 0xfc]);
    // Controller info: address + settings.
    let mut info = vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x09, 0x02, 0x00];
    info.extend_from_slice(&0xffffu32.to_le_bytes());
    info.extend_from_slice(&(mgmt::SETTING_POWERED | mgmt::SETTING_LE).to_le_bytes());
    info.extend_from_slice(&[0, 0, 0]);
    info.extend_from_slice(b"pi\0");
    assert_eq!(mgmt::parse_info(&info), Some(("06:05:04:03:02:01".into(), mgmt::SETTING_POWERED | mgmt::SETTING_LE, "pi".into())));
}

// ---------------------------------------------------------------- ESPHome proxy decoding

#[test]
fn esphome_proxy_message_decode() {
    use crate::integrations::esphome::ble_proxy::*;
    use prost::Message;
    let legacy = BluetoothLeAdvertisementResponse {
        address: 0xA4C1_388D_18B2,
        name: b"ATC_8D18B2".to_vec(),
        rssi: -71,
        service_uuids: vec!["0x181A".into()],
        service_data: vec![BluetoothServiceData { uuid: "0xFCD2".into(), legacy_data: vec![], data: h("4002ca0903bf13") }],
        manufacturer_data: vec![BluetoothServiceData { uuid: "0x0969".into(), legacy_data: vec![1, 2], data: vec![] }],
        address_type: 0,
    };
    let decoded = BluetoothLeAdvertisementResponse::decode(&legacy.encode_to_vec()[..]).unwrap();
    let a = from_legacy(&decoded, "esphome:x", true);
    assert_eq!((a.address.as_str(), a.name.as_deref(), a.rssi, a.connectable), ("A4:C1:38:8D:18:B2", Some("ATC_8D18B2"), -71, true));
    assert_eq!(a.service_data16(0xfcd2), Some(&h("4002ca0903bf13")[..]));
    assert_eq!(a.manufacturer_data[&0x0969], vec![1, 2], "pre-1.7 legacy_data");
    assert!(a.has_service_uuid16(0x181a));

    let raw = BluetoothLeRawAdvertisementsResponse {
        advertisements: vec![
            BluetoothLeRawAdvertisement {
                address: 0xA4C1_388D_18B2,
                rssi: -50,
                address_type: 0,
                data: build_ad(Some("ATC_8D18B2"), &[(0xfcd2, &h("4002ca0903bf13"))], &[]),
            },
            BluetoothLeRawAdvertisement { address: 0x0102_0304_0506, rssi: -90, address_type: 1, data: build_ad(None, &[], &[(76, &h("1005"))]) },
        ],
    };
    // Wire format: field 1 repeated message; inner sint32 rssi is zigzag.
    let bytes = raw.encode_to_vec();
    assert_eq!(bytes[0], 0x0a);
    let v = from_raw(&BluetoothLeRawAdvertisementsResponse::decode(&bytes[..]).unwrap(), "esphome:x", false);
    assert_eq!(v.len(), 2);
    assert_eq!((v[0].name.as_deref(), v[0].rssi, v[1].address.as_str(), v[1].address_type), (Some("ATC_8D18B2"), -50, "01:02:03:04:05:06", 1));
    assert!(v[0].raw.is_some());
    let slots =
        BluetoothConnectionsFreeResponse::decode(&BluetoothConnectionsFreeResponse { free: 2, limit: 3, allocated: vec![1] }.encode_to_vec()[..]).unwrap();
    assert_eq!((slots.free, slots.limit), (2, 3));
    assert_eq!(feature_names(feature::PASSIVE_SCAN | feature::RAW_ADVERTISEMENTS), vec!["passive_scan", "raw_advertisements"]);
}

#[test]
fn device_trigger_maps_to_bluetooth_event() {
    let t = crate::automation::model::parse_trigger(
        &json!({"platform": "device", "domain": "bthome", "device_id": "bthome_a4c1388d18b2", "type": "button", "subtype": "press"}),
    )
    .unwrap();
    let crate::automation::model::Trigger::Event { event_type, event_data } = t else { panic!() };
    assert_eq!(event_type, vec![devices::EVENT_BLE_DEVICE]);
    assert_eq!(serde_json::Value::Object(event_data), json!({"device_id": "bthome_a4c1388d18b2", "type": "button", "subtype": "press"}));
}

// ---------------------------------------------------------------- end to end (fake ESPHome proxy)

pub mod fake {
    //! A fake ESPHome device with the Bluetooth proxy component, streaming
    //! recorded advertisements (raw batches, or legacy decoded messages).
    use super::*;
    use crate::integrations::esphome::ble_proxy::{
        self, feature, BluetoothConnectionsFreeResponse, BluetoothLeRawAdvertisement, BluetoothLeRawAdvertisementsResponse,
    };
    use crate::integrations::esphome::frame::{Codec, FrameReader, FrameWriter};
    use crate::integrations::esphome::proto::{self, enc, id};
    use prost::Message;
    use tokio::net::TcpListener;

    /// (address, raw AD bytes, rssi) recorded advertisements.
    pub fn recording() -> Vec<(u64, Vec<u8>, i32)> {
        let key = h(BTHOME_KEY);
        let enc_bthome = parsers::bthome::encrypt(&key, &[0x54, 0x48, 0xe6, 0x8f, 0x80, 0xa5], 0x41, &h("02ca0903bf13"), 0x0011_2233);
        vec![
            // BTHome thermometer (pvvx firmware in BTHome mode).
            (0xA4C1_388D_18B2, build_ad(Some("ATC_8D18B2"), &[(0xfcd2, &h("400009015d025d0903b718"))], &[]), -62),
            // BTHome encrypted thermometer.
            (0x5448_E68F_80A5, build_ad(Some("SBHT-003C"), &[(0xfcd2, &enc_bthome)], &[]), -70),
            // BTHome button (Shelly BLU style), packet 82, press.
            (0x3C2E_F5B1_0001, build_ad(Some("SBBT-002C"), &[(0xfcd2, &h("40005201643a01"))], &[]), -75),
            // Xiaomi LYWSD03MMC stock firmware (encrypted MiBeacon v5).
            (0xA4C1_3802_83F4, build_ad(None, &[(0xfe95, &h("58585b0550f4830238c1a495ef58763c26000097e2abb5"))], &[]), -66),
            // Govee H5075.
            (0xA4C1_3800_7762, build_ad(Some("GVH5075_2762"), &[], &[(0xec88, &h("000341c26400"))]), -80),
            // SwitchBot Meter.
            (0xC011_2233_4455, build_ad(None, &[(0xfd3d, &h("5400e4069835"))], &[(2409, &h("d7c17d5deb43de03069835"))]), -58),
            // iBeacon.
            (0xAABB_CCDD_EE01, build_ad(None, &[], &[(76, &h("0215426c7565436861726d426561636f6e730efe1355c5"))]), -60),
            // Unmatched device (Apple Continuity).
            (0x7A11_2233_4466, build_ad(None, &[], &[(76, &h("10050b1c3a5f22"))]), -88),
        ]
    }

    pub struct FakeProxy {
        pub port: u16,
        pub subscribe_flags: Arc<Mutex<Option<u32>>>,
    }

    /// Start a fake proxy on `port` (0 = any). `raw`: announce raw advertisements.
    pub async fn start(port: u16, raw: bool) -> FakeProxy {
        let l = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let flags = Arc::new(Mutex::new(None));
        let f2 = flags.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let f = f2.clone();
                tokio::spawn(async move {
                    let _ = serve(s, raw, f).await;
                });
            }
        });
        FakeProxy { port, subscribe_flags: flags }
    }

    fn legacy_of(addr: u64, raw: &[u8], rssi: i32) -> ble_proxy::BluetoothLeAdvertisementResponse {
        let a = Advertisement::from_raw(&mac_from_u64(addr), 0, rssi as i16, raw, "x");
        ble_proxy::BluetoothLeAdvertisementResponse {
            address: addr,
            name: a.name.clone().unwrap_or_default().into_bytes(),
            rssi,
            service_uuids: a.service_uuids.clone(),
            service_data: a
                .service_data
                .iter()
                .map(|(u, d)| ble_proxy::BluetoothServiceData { uuid: u.clone(), legacy_data: vec![], data: d.clone() })
                .collect(),
            manufacturer_data: a
                .manufacturer_data
                .iter()
                .map(|(id, d)| ble_proxy::BluetoothServiceData { uuid: format!("0x{id:04X}"), legacy_data: vec![], data: d.clone() })
                .collect(),
            address_type: 0,
        }
    }

    async fn serve(s: tokio::net::TcpStream, raw: bool, flags: Arc<Mutex<Option<u32>>>) -> anyhow::Result<()> {
        let (rh, wh) = s.into_split();
        let mut r = FrameReader::new(rh, Codec::Plain);
        let w = Arc::new(tokio::sync::Mutex::new(FrameWriter::new(wh, Codec::Plain)));
        let mut streamer: Option<tokio::task::JoinHandle<()>> = None;
        let res = async {
            loop {
                let (t, d) = r.recv().await?;
                let mut w2 = w.lock().await;
                match t {
                    id::HELLO_REQUEST => {
                        w2.send(
                            id::HELLO_RESPONSE,
                            &enc(&proto::HelloResponse { api_version_major: 1, api_version_minor: 10, server_info: "fake".into(), name: "ble-proxy".into() }),
                        )
                        .await?
                    }
                    id::CONNECT_REQUEST => w2.send(id::CONNECT_RESPONSE, &enc(&proto::ConnectResponse { invalid_password: false })).await?,
                    id::DEVICE_INFO_REQUEST => {
                        let mut f = feature::PASSIVE_SCAN | feature::ACTIVE_CONNECTIONS;
                        if raw {
                            f |= feature::RAW_ADVERTISEMENTS;
                        }
                        let dev = proto::DeviceInfoResponse {
                            name: "ble-proxy".into(),
                            friendly_name: "Living room proxy".into(),
                            mac_address: "AA:BB:CC:00:11:22".into(),
                            bluetooth_mac_address: "AA:BB:CC:00:11:24".into(),
                            esphome_version: "2025.6.0".into(),
                            model: "esp32dev".into(),
                            bluetooth_proxy_feature_flags: f,
                            ..Default::default()
                        };
                        w2.send(id::DEVICE_INFO_RESPONSE, &enc(&dev)).await?;
                    }
                    id::LIST_ENTITIES_REQUEST => w2.send(id::LIST_DONE, &[]).await?,
                    id::PING_REQUEST => w2.send(id::PING_RESPONSE, &[]).await?,
                    ble_proxy::id::SUBSCRIBE_CONNECTIONS_FREE => {
                        w2.send(ble_proxy::id::CONNECTIONS_FREE, &enc(&BluetoothConnectionsFreeResponse { free: 2, limit: 3, allocated: vec![] })).await?
                    }
                    ble_proxy::id::SUBSCRIBE_LE_ADVERTISEMENTS => {
                        let m = ble_proxy::SubscribeBluetoothLeAdvertisementsRequest::decode(&d[..])?;
                        *flags.lock() = Some(m.flags);
                        let w3 = w.clone();
                        let use_raw = m.flags & ble_proxy::SUBSCRIBE_RAW != 0;
                        streamer = Some(tokio::spawn(async move {
                            loop {
                                let rec = recording();
                                let mut w = w3.lock().await;
                                let ok = if use_raw {
                                    let batch = BluetoothLeRawAdvertisementsResponse {
                                        advertisements: rec
                                            .iter()
                                            .map(|(a, d, rssi)| BluetoothLeRawAdvertisement { address: *a, rssi: *rssi, address_type: 0, data: d.clone() })
                                            .collect(),
                                    };
                                    w.send(ble_proxy::id::LE_RAW_ADVERTISEMENTS, &batch.encode_to_vec()).await.is_ok()
                                } else {
                                    let mut ok = true;
                                    for (a, d, rssi) in &rec {
                                        ok &= w.send(ble_proxy::id::LE_ADVERTISEMENT, &legacy_of(*a, d, *rssi).encode_to_vec()).await.is_ok();
                                    }
                                    ok
                                };
                                drop(w);
                                if !ok {
                                    return;
                                }
                                tokio::time::sleep(Duration::from_millis(100)).await;
                            }
                        }));
                    }
                    _ => {}
                }
            }
        }
        .await;
        if let Some(s) = streamer {
            s.abort();
        }
        res
    }
}

async fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..300 {
        if let Some(x) = f() {
            return x;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout waiting for {what}");
}

async fn e2e(raw: bool) {
    use crate::discovery::{Discovery, DiscoveryConfig};
    use crate::integrations::IntegrationManager;
    use crate::plugins::PluginManager;
    let proxy = fake::start(0, raw).await;
    let (storage, dir) = crate::core::storage::Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let im = IntegrationManager::new(hub.clone());
    let cfg = DiscoveryConfig { mdns: false, ssdp: false, tuya: false, ..Default::default() };
    let disc = Discovery::new(hub.clone(), im.clone(), PluginManager::new(hub.clone()), cfg);
    disc.start();
    let mut bus = hub.bus.subscribe();

    im.create_entry("esphome", "Living room proxy", json!({"host": "127.0.0.1", "port": proxy.port}).as_object().cloned().unwrap()).await.unwrap();
    let mgr = manager(&hub);
    let sc = wait_for("scanner", || mgr.scanner("esphome:aa:bb:cc:00:11:24").filter(|s| s.state == "scanning" && s.slots.is_some())).await;
    assert_eq!((sc.kind, sc.name.as_str(), sc.slots.as_ref().map(|s| (s.free, s.limit))), ("esphome_proxy", "Living room proxy", Some((2, 3))));
    assert_eq!(*proxy.subscribe_flags.lock(), Some(u32::from(raw)));
    assert_eq!(sc.features.contains(&"raw_advertisements"), raw);
    wait_for("devices", || (mgr.devices().len() == 8).then_some(())).await;
    assert!(sc.advertisements > 0 || mgr.scanner("esphome:aa:bb:cc:00:11:24").unwrap().advertisements > 0);

    // Inbox: every supported device, nothing for the unmatched one.
    let inbox = wait_for("inbox", || {
        let l = disc.list();
        (l.len() >= 7).then_some(l)
    })
    .await;
    let ids: Vec<&str> = inbox.iter().map(|x| x["id"].as_str().unwrap()).collect();
    for want in [
        "bthome:a4c1388d18b2",
        "bthome:5448e68f80a5",
        "bthome:3c2ef5b10001",
        "xiaomi_ble:a4c1380283f4",
        "govee_ble:a4c138007762",
        "switchbot:c01122334455",
        "ibeacon:ibeacon",
    ] {
        assert!(ids.contains(&want), "{want} missing from {ids:?}");
    }
    assert_eq!(inbox.len(), 7, "{ids:?}");
    let xi = inbox.iter().find(|x| x["id"] == "xiaomi_ble:a4c1380283f4").unwrap();
    assert_eq!((xi["sources"].clone(), xi["properties"]["encrypted"].clone()), (json!(["bluetooth"]), json!("yes")));
    // The pre-filled flow carries the address.
    let flow = disc.flow("bthome:a4c1388d18b2").unwrap();
    assert_eq!((flow.domain.as_str(), flow.options["address"].clone()), ("bthome", json!("A4:C1:38:8D:18:B2")));

    // Set up devices from their flows.
    let add = |domain: &str, opts: serde_json::Value| {
        let im = im.clone();
        let domain = domain.to_owned();
        async move { im.create_entry(&domain, opts["name"].as_str().unwrap_or("x"), opts.as_object().cloned().unwrap()).await.unwrap() }
    };
    add("bthome", json!({"address": "A4:C1:38:8D:18:B2", "name": "Kitchen"})).await;
    add("bthome", json!({"address": "54:48:E6:8F:80:A5", "name": "Office", "bindkey": BTHOME_KEY})).await;
    add("bthome", json!({"address": "3C:2E:F5:B1:00:01", "name": "Hall button"})).await;
    add("xiaomi_ble", json!({"address": "A4:C1:38:02:83:F4", "name": "Bedroom", "bindkey": "e9ea895fac7cca6d30532432a516f3a8"})).await;
    add("govee_ble", json!({"address": "A4:C1:38:00:77:62", "name": "Garage"})).await;
    add("switchbot", json!({"address": "C0:11:22:33:44:55", "name": "Meter"})).await;
    add("ibeacon", json!({"name": "iBeacon Tracker"})).await;

    let st = |id: &str| hub.states.get(id).map(|s| s.state);
    let expect = [
        ("sensor.kitchen_temperature", "23.97"),
        ("sensor.kitchen_humidity", "63.27"),
        ("sensor.kitchen_battery", "93"),
        ("sensor.office_temperature", "25.06"),
        ("sensor.bedroom_humidity", "46"),
        ("sensor.garage_temperature", "21.3"),
        ("sensor.garage_humidity", "44.2"),
        ("sensor.meter_temperature", "24.6"),
        ("sensor.meter_humidity", "53"),
        ("sensor.hall_button_battery", "100"),
    ];
    for (id, want) in expect {
        wait_for(id, || (st(id).as_deref() == Some(want)).then_some(())).await;
    }
    let t = hub.states.get("sensor.kitchen_temperature").unwrap();
    assert_eq!(
        (t.attributes["device_class"].clone(), t.attributes["unit_of_measurement"].clone(), t.attributes["state_class"].clone()),
        (json!("temperature"), json!("°C"), json!("measurement"))
    );
    let b = hub.states.get("sensor.kitchen_battery").unwrap();
    assert_eq!((b.attributes["device_class"].clone(), b.attributes["entity_category"].clone()), (json!("battery"), json!("diagnostic")));
    let rssi = wait_for("rssi", || hub.states.get("sensor.kitchen_signal_strength")).await;
    assert_eq!((rssi.state.as_str(), rssi.attributes["unit_of_measurement"].clone()), ("-62", json!("dBm")));
    let dev = hub.registry.device("bthome_a4c1388d18b2").expect("device registered");
    assert_eq!((dev.name.as_str(), dev.identifiers.clone()), ("Kitchen", vec!["A4:C1:38:8D:18:B2".to_owned()]));
    // iBeacon: tracker + distance.
    let tr = wait_for("beacon tracker", || hub.states.all().into_iter().find(|s| s.entity_id.starts_with("device_tracker."))).await;
    assert_eq!(tr.state, "home");
    assert!(hub.states.all().iter().any(|s| s.entity_id.ends_with("_estimated_distance")));

    // Button press reached the bus as a device-trigger event.
    let ev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let e = crate::core::bus::recv(&mut bus).await.unwrap();
            if e.event_type == devices::EVENT_BLE_DEVICE {
                return e;
            }
        }
    })
    .await
    .expect("button event");
    assert_eq!(
        (ev.data["device_id"].clone(), ev.data["type"].clone(), ev.data["subtype"].clone()),
        (json!("bthome_3c2ef5b10001"), json!("button"), json!("press"))
    );

    // Configured devices leave the inbox.
    let left = disc.list();
    assert!(left.is_empty(), "{left:?}");

    // Proxy goes away: scanner shows disconnected.
    let entries = im.entries();
    let esp = entries.iter().find(|e| e.domain == "esphome").unwrap();
    im.update_entry(&esp.entry_id, None, None, Some(false)).await.unwrap();
    wait_for("scanner removed", || mgr.scanner("esphome:aa:bb:cc:00:11:24").is_none().then_some(())).await;
    disc.shutdown();
    drop(dir);
}

#[tokio::test]
async fn e2e_fake_esphome_proxy_raw() {
    e2e(true).await;
}

#[tokio::test]
async fn e2e_fake_esphome_proxy_legacy() {
    e2e(false).await;
}

#[tokio::test]
async fn local_adapter_is_unsupported_off_linux() {
    let (storage, dir) = crate::core::storage::Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let im = crate::integrations::IntegrationManager::new(hub.clone());
    im.create_entry("bluetooth", "Bluetooth", serde_json::Map::new()).await.unwrap();
    let s = manager(&hub).scanner("hci0").expect("scanner registered");
    assert_eq!(s.kind, "local");
    if cfg!(target_os = "linux") {
        assert_ne!(s.state, "unsupported");
    } else {
        assert_eq!((s.state, s.error.as_deref()), ("unsupported", Some(local::UNSUPPORTED)));
    }
    assert!(im.create_entry("bluetooth", "x", serde_json::Map::new()).await.is_err(), "single instance");
    drop(dir);
}

/// Manual end-to-end helper: a fake proxy for a real hub binary.
/// `BLE_FAKE_PORT=18561 BLE_FAKE_SECS=120 cargo test -p alfred fake_proxy_server -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn fake_proxy_server() {
    let port: u16 = std::env::var("BLE_FAKE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(18561);
    let secs: u64 = std::env::var("BLE_FAKE_SECS").ok().and_then(|p| p.parse().ok()).unwrap_or(120);
    let p = fake::start(port, true).await;
    println!("fake ESPHome Bluetooth proxy on 127.0.0.1:{}", p.port);
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// Anyone in radio range can send any bytes: no parser may panic on them.
#[test]
fn no_parser_panics_on_short_or_odd_data() {
    let domains = ["bthome", "xiaomi_ble", "govee_ble", "switchbot", "ibeacon", "inkbird", "thermobeacon"];
    let uuids = [0xfe95u16, 0xfcd2, 0x181a, 0xfd3d, 0x0d00];
    let mfrs = [0x0001u16, 0x8801, 0xec88, 0x004c, 0x0969, 0x0010, 0x0011, 0x0015, 0x0018, 0x001b];
    let keys = [None, Some(vec![7u8; 16]), Some(vec![7u8; 12])];
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as u8
    };
    let try_all = |data: &[u8]| {
        let mut a = Advertisement::new("A4:C1:38:8D:18:B2", -60, "test");
        for u in uuids {
            a.service_data.insert(uuid16(u), data.to_vec());
        }
        for m in mfrs {
            a.manufacturer_data.insert(m, data.to_vec());
        }
        for d in domains {
            for k in &keys {
                let _ = parsers::parse(d, &a, &parsers::ParseCtx { bindkey: k.clone() });
            }
            let _ = parsers::describe(d, &a);
        }
        // The atc format is only tried without the Xiaomi one.
        a.service_data.remove(&uuid16(0xfe95));
        let _ = parsers::describe("xiaomi_ble", &a);
    };
    // Every pair of first bytes (the flags) at every short length.
    for len in 0..=20usize {
        for lo in 0..=255u8 {
            for hi in [0x00u8, 0x10, 0x20, 0x30, 0x40, 0x50, 0x58, 0xff] {
                let mut data: Vec<u8> = (0..len).map(|_| next()).collect();
                for (i, v) in [lo, hi].into_iter().enumerate() {
                    if let Some(x) = data.get_mut(i) {
                        *x = v;
                    }
                }
                try_all(&data);
            }
        }
    }
    // The two packets from the review.
    try_all(&h("10505b0501"));
    try_all(&h("60505b050120"));
}

#[test]
fn a_malformed_uuid_is_kept_as_it_is() {
    let bad = format!("1234567\u{e9}{}", "a".repeat(23));
    assert_eq!(bad.len(), 32);
    assert_eq!(adv::normalize_uuid(&bad), bad);
    assert_eq!(adv::normalize_uuid("0000FE95"), uuid16(0xfe95));
}
