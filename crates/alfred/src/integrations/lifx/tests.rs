use super::*;
use crate::core::{Context, Target};
use crate::integrations::ConfigEntry;

const MAC: [u8; 6] = [0xd0, 0x73, 0xd5, 0x01, 0x02, 0x03];

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
}

#[test]
fn header_vectors() {
    // GetService broadcast: size 36, protocol 1024 | addressable | tagged, type 2.
    let p = packet(&Header { tagged: true, typ: GET_SERVICE, ..Default::default() }, &[]);
    assert_eq!(p, hex("24 00 00 34 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 02 00 00 00"));
    // LIFX LAN docs example: SetColor green (hue 120°), full sat/brightness, 3500 K over 1024 ms.
    let c = Hsbk { hue: hue_u16(120.0), sat: sat_u16(100.0), bri: bri_u16(255), kelvin: 3500 };
    let p = packet(&Header { tagged: true, typ: SET_COLOR, ..Default::default() }, &set_color(&c, 1024));
    assert_eq!(p, hex("31 00 00 34 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 66 00 00 00 00 55 55 FF FF FF FF AC 0D 00 04 00 00"));
    let h = Header { tagged: false, source: 0xdeadbeef, target: MAC, ack: true, res: false, seq: 7, typ: LIGHT_SET_POWER };
    let p = packet(&h, &light_set_power(true, 500));
    assert_eq!(&p[..4], &hex("2a 00 00 14")[..]);
    assert_eq!(&p[8..14], &MAC);
    assert_eq!(p[22], 2);
    let (h2, payload) = parse(&p).unwrap();
    assert_eq!(h2, h);
    assert_eq!(payload, &hex("ff ff f4 01 00 00")[..]);
    assert!(parse(&p[..30]).is_none());
    assert!(parse(b"not a lifx packet at all, sorry......").is_none());
}

#[test]
fn hsbk_and_payloads() {
    let c = Hsbk { hue: 21845, sat: 32768, bri: 65535, kelvin: 3500 };
    assert_eq!(c.hs(), (120.0, 50.0));
    assert_eq!(c.bri255(), 255);
    assert_eq!((hue_u16(360.0), hue_u16(240.0), sat_u16(150.0), bri_u16(128)), (0, 43690, 65535, 32896));
    assert_eq!(Hsbk::read(&c.bytes()), Some(c));
    // SetWaveform: reserved, transient, HSBK, period, cycles f32, skew i16, waveform.
    let w = set_waveform(true, &c, 1000, 3.0, 0, WAVE_PULSE);
    assert_eq!(w.len(), 21);
    assert_eq!(&w[..2], &[0, 1]);
    assert_eq!(&w[10..14], &1000u32.to_le_bytes());
    assert_eq!(&w[14..18], &hex("00 00 40 40")[..]);
    assert_eq!(&w[18..], &[0, 0, 4]);
    // LightState fixture (52 bytes): red-ish, power on, label "Kitchen".
    let mut st = hex("00 00 ff ff ff 7f ac 0d 00 00 ff ff");
    let mut lbl = b"Kitchen".to_vec();
    lbl.resize(32, 0);
    st.extend(lbl);
    st.extend([0u8; 8]);
    let m = light_state(&st).unwrap();
    assert_eq!((m.color, m.power, m.label.as_str()), (Hsbk { hue: 0, sat: 65535, bri: 32767, kelvin: 3500 }, 65535, "Kitchen"));
    let mut fw = vec![0u8; 16];
    fw.extend(hex("4d 00 03 00"));
    assert_eq!(firmware(&fw).as_deref(), Some("3.77"));
    assert_eq!(state_service(&hex("01 7c dd 00 00")), Some((1, 56700)));
    assert_eq!(zone_count(STATE_MULTI_ZONE, &[16, 0]), Some(16));
    assert_eq!(zone_count(STATE_EXTENDED_ZONES, &[82, 0]), Some(82));
    let p = product(31);
    assert!(p.multizone && p.color);
    assert!(!product(50).color);
    assert_eq!(product(9999).max_k, 9000);
}

// ---------------------------------------------------------------- fake bulb

#[derive(Default)]
struct Bulb {
    color: Hsbk,
    power: u16,
    silent: bool,
    product: u32,
    got: Vec<(u16, Vec<u8>)>,
}

fn state_payload(b: &Bulb) -> Vec<u8> {
    let mut p = b.color.bytes().to_vec();
    p.extend([0, 0]);
    p.extend(b.power.to_le_bytes());
    let mut l = b"Lamp".to_vec();
    l.resize(32, 0);
    p.extend(l);
    p.extend([0u8; 8]);
    p
}

async fn fake(init: Bulb) -> (SocketAddr, Arc<Mutex<Bulb>>) {
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    let b = Arc::new(Mutex::new(init));
    let b2 = b.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else { break };
            let Some((h, p)) = parse(&buf[..n]) else { continue };
            let replies: Vec<(u16, Vec<u8>)> = {
                let mut b = b2.lock();
                if b.silent {
                    continue;
                }
                b.got.push((h.typ, p.to_vec()));
                let mut r = match h.typ {
                    GET_SERVICE => vec![(STATE_SERVICE, [vec![1u8], (addr.port() as u32).to_le_bytes().to_vec()].concat())],
                    GET_HOST_FIRMWARE => vec![(STATE_HOST_FIRMWARE, [vec![0u8; 16], hex("4d 00 03 00")].concat())],
                    GET_LABEL => vec![(STATE_LABEL, {
                        let mut l = b"Lamp".to_vec();
                        l.resize(32, 0);
                        l
                    })],
                    GET_VERSION => vec![(STATE_VERSION, [1u32.to_le_bytes(), b.product.to_le_bytes(), 0u32.to_le_bytes()].concat())],
                    LIGHT_GET => vec![(LIGHT_STATE, state_payload(&b))],
                    GET_COLOR_ZONES => vec![(STATE_MULTI_ZONE, [vec![16u8, 0], vec![0u8; 64]].concat())],
                    SET_COLOR => {
                        b.color = Hsbk::read(&p[1..]).unwrap();
                        vec![]
                    }
                    LIGHT_SET_POWER => {
                        b.power = u16::from_le_bytes([p[0], p[1]]);
                        vec![]
                    }
                    _ => vec![],
                };
                if h.ack {
                    r.push((ACK, vec![]));
                }
                r
            };
            for (typ, payload) in replies {
                let rh = Header { source: h.source, target: MAC, seq: h.seq, typ, ..Default::default() };
                let _ = sock.send_to(&packet(&rh, &payload), from).await;
            }
        }
    });
    (addr, b)
}

use crate::testkit::hub;

async fn setup(h: &Arc<Hub>, host: &str, interval: f64) -> Result<()> {
    let entry = ConfigEntry {
        entry_id: "e".into(),
        domain: "lifx".into(),
        title: "LIFX".into(),
        options: json!({"host": host, "scan_interval": interval}).as_object().cloned().unwrap(),
        enabled: true,
    };
    Lifx.setup(&mut SetupCtx::new(h.clone(), entry)).await
}

async fn wait_state(h: &Arc<Hub>, id: &str, secs: u64, f: impl Fn(&crate::core::State) -> bool) -> crate::core::State {
    for _ in 0..secs * 50 {
        if let Some(s) = h.states.get(id).filter(|s| f(s)) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout waiting for {id}: {:?}", h.states.get(id));
}

#[tokio::test]
async fn bulb_end_to_end() {
    let (addr, b) = fake(Bulb { color: Hsbk { hue: 0, sat: 0, bri: 65535, kelvin: 2700 }, power: 0, product: 27, ..Default::default() }).await;
    let (h, _d) = hub();
    setup(&h, &addr.to_string(), 0.2).await.unwrap();
    let s = wait_state(&h, "light.lamp", 1, |_| true).await;
    assert_eq!(s.state, "off");
    assert_eq!(s.attributes["supported_color_modes"], json!(["color_temp", "hs"]));
    assert_eq!(s.attributes["effect_list"], json!(["Pulse", "Breathe", "Stop"]));
    let dev = h.registry.devices().into_iter().find(|d| d.platform == "lifx").unwrap();
    assert_eq!(
        (dev.model.as_deref(), dev.sw_version.as_deref(), dev.identifiers.clone()),
        (Some("LIFX A19"), Some("3.77"), vec!["d0:73:d5:01:02:03".to_owned()])
    );
    assert!(h.states.get("light.lamp").is_some());

    b.lock().got.clear();
    h.call_service(
        "light",
        "turn_on",
        Target::entities(["light.lamp"]),
        json!({"hs_color": [240, 50], "brightness": 128, "transition": 0.5}).as_object().cloned().unwrap(),
        Context::new(),
    )
    .await
    .unwrap();
    {
        let bl = b.lock();
        let sets: Vec<_> = bl.got.iter().filter(|g| g.0 != LIGHT_GET).cloned().collect();
        // Off → color first (no fade), then power on with the transition.
        assert_eq!(sets[0], (SET_COLOR, set_color(&Hsbk { hue: 43690, sat: 32768, bri: 32896, kelvin: 2700 }, 0)));
        assert_eq!(sets[1], (LIGHT_SET_POWER, light_set_power(true, 500)));
        assert_eq!(bl.power, 65535);
    }
    let s = h.states.get("light.lamp").unwrap();
    assert_eq!((s.state.as_str(), s.attributes["hs_color"].clone(), s.attributes["brightness"].clone()), ("on", json!([240.0, 50.0]), json!(128)));

    h.call_service("light", "turn_on", Target::entities(["light.lamp"]), json!({"effect": "Breathe"}).as_object().cloned().unwrap(), Context::new())
        .await
        .unwrap();
    let w = b.lock().got.iter().rev().find(|g| g.0 == SET_WAVEFORM).cloned().unwrap();
    assert_eq!((w.1[1], w.1[20]), (1, WAVE_SINE));

    // Changed on the device (app / switch) → picked up by the poll.
    b.lock().power = 0;
    wait_state(&h, "light.lamp", 2, |s| s.state == "off").await;
    b.lock().silent = true;
    wait_state(&h, "light.lamp", 6, |s| s.state == "unavailable").await;
    b.lock().silent = false;
    wait_state(&h, "light.lamp", 6, |s| s.state == "off").await;
}

#[tokio::test]
async fn multizone_white_and_unreachable() {
    let (addr, _b) = fake(Bulb { color: Hsbk { bri: 65535, kelvin: 4000, ..Default::default() }, power: 65535, product: 31, ..Default::default() }).await;
    let (h, _d) = hub();
    setup(&h, &addr.to_string(), 3600.0).await.unwrap();
    let s = h.states.get("light.lamp").unwrap();
    assert_eq!(
        (s.attributes["zones"].clone(), s.attributes["color_mode"].clone(), s.attributes["color_temp_kelvin"].clone()),
        (json!(16), json!("color_temp"), json!(4000))
    );

    let (addr, b) = fake(Bulb { silent: true, ..Default::default() }).await;
    let (h, _d) = hub();
    let e = setup(&h, &addr.to_string(), 1.0).await.unwrap_err();
    assert!(format!("{e:#}").contains("cannot reach LIFX"), "{e:#}");
    assert!(b.lock().got.is_empty());
}

#[tokio::test]
async fn scan_local_responder() {
    let (addr, _b) = fake(Bulb { product: 49, ..Default::default() }).await;
    let r = scan_with(&[addr], Duration::from_millis(300)).await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(
        (r[0].name.as_str(), r[0].host.as_str(), r[0].model.as_deref(), r[0].mac.as_deref()),
        ("Lamp", "127.0.0.1", Some("LIFX Mini Color"), Some("d0:73:d5:01:02:03"))
    );
    assert_eq!(r[0].options["host"], json!(addr.to_string()));
    assert_eq!(r[0].options["mac"], json!("d0:73:d5:01:02:03"));
}
