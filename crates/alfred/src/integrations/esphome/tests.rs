use super::*;
use crate::core::Target;
use crate::integrations::ConfigEntry;
use base64::Engine;
use std::sync::atomic::AtomicUsize;
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// fake device
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeState {
    cmds: Vec<(u16, Vec<u8>)>,
    switch_on: bool,
    pongs: usize,
    /// Movement detection, a microphone and a Bluetooth proxy besides the relay, lamp and sensor.
    able: bool,
    /// A touch screen: how many of its actions it has (3: firmware from before layouts).
    panel: usize,
    /// Sent to the hub as soon as there are any.
    say: Vec<(u16, Vec<u8>)>,
    /// Alfred's own firmware: id and version. It starts without a key and takes one.
    own: Option<(&'static str, &'static str)>,
    /// The key it was given.
    key: Option<[u8; 32]>,
    /// It has the action of a small screen.
    badge: bool,
}

struct Fake {
    port: u16,
    st: Arc<Mutex<FakeState>>,
    conns: Arc<AtomicUsize>,
    kill: tokio::sync::watch::Sender<u32>,
}

impl Fake {
    fn kill_connections(&self) {
        self.kill.send_modify(|g| *g += 1);
    }
    fn cmds(&self, ty: u16) -> Vec<Vec<u8>> {
        self.st.lock().cmds.iter().filter(|(t, _)| *t == ty).map(|(_, d)| d.clone()).collect()
    }
}

const PSK: [u8; 32] = [7u8; 32];
const RGB_MODE: i32 = cap::ON_OFF | cap::BRIGHTNESS | cap::RGB;

async fn start_fake(psk: Option<[u8; 32]>) -> Fake {
    start_fake_version(psk, false).await
}

/// `modern`: ESPHome 2026.1+, which has no password step (never answers `ConnectRequest`) and
/// sends no `object_id`.
async fn start_fake_version(psk: Option<[u8; 32]>, modern: bool) -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let st = Arc::new(Mutex::new(FakeState::default()));
    let conns = Arc::new(AtomicUsize::new(0));
    let (kill, kill_rx) = tokio::sync::watch::channel(0u32);
    let (st2, conns2) = (st.clone(), conns.clone());
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            conns2.fetch_add(1, Ordering::SeqCst);
            let (st, mut kill) = (st2.clone(), kill_rx.clone());
            kill.mark_unchanged();
            tokio::spawn(async move {
                tokio::select! {
                    _ = serve_conn(s, psk, st, modern) => {}
                    _ = kill.changed() => {}
                }
            });
        }
    });
    Fake { port, st, conns, kill }
}

fn light_state(key: u32, on: bool, bri: f32, rgb: (f32, f32, f32)) -> LightStateResponse {
    LightStateResponse { key, state: on, brightness: bri, red: rgb.0, green: rgb.1, blue: rgb.2, color_mode: RGB_MODE, ..Default::default() }
}

async fn serve_conn(mut s: TcpStream, psk: Option<[u8; 32]>, st: Arc<Mutex<FakeState>>, modern: bool) -> Result<()> {
    let oid = |s: &str| if modern { String::new() } else { s.to_owned() };
    // Real firmware answers a client that speaks the other protocol before it hangs up.
    let mut first = [0u8; 1];
    s.peek(&mut first).await?;
    let (own, given) = {
        let g = st.lock();
        (g.own, g.key)
    };
    // Without a key it talks plainly, or encrypted with the all-zeros key.
    let psk = if own.is_some() { given.or((first[0] == 1).then_some([0; 32])) } else { psk };
    if (first[0] == 1) != psk.is_some() {
        let text = b"Bad indicator byte";
        let mut reply = if psk.is_some() { vec![1, 0, text.len() as u8 + 1, 1] } else { vec![0] };
        reply.extend(text);
        tokio::io::AsyncReadExt::read(&mut s, &mut [0u8; 1024]).await?;
        tokio::io::AsyncWriteExt::write_all(&mut s, &reply).await?;
        return Ok(());
    }
    let codec = match psk {
        Some(k) => Codec::Noise(Arc::new(frame::server_handshake(&mut s, &k, "kitchen-node").await?)),
        None => Codec::Plain,
    };
    let (rh, wh) = s.into_split();
    let mut r = FrameReader::new(rh, codec.clone());
    let mut w = FrameWriter::new(wh, codec);
    loop {
        let (t, d) = loop {
            tokio::select! {
                m = r.recv() => break m?,
                () = tokio::time::sleep(Duration::from_millis(20)) => {
                    let say = std::mem::take(&mut st.lock().say);
                    for (t, d) in say {
                        w.send(t, &d).await?;
                    }
                }
            }
        };
        match t {
            id::HELLO_REQUEST => {
                let h: HelloRequest = decode(&d)?;
                assert_eq!(h.client_info, "Alfred");
                w.send(
                    id::HELLO_RESPONSE,
                    &enc(&HelloResponse { api_version_major: 1, api_version_minor: 10, server_info: "fake".into(), name: "kitchen-node".into() }),
                )
                .await?;
            }
            id::CONNECT_REQUEST if modern => {}
            id::CONNECT_REQUEST => {
                let c: ConnectRequest = decode(&d)?;
                w.send(id::CONNECT_RESPONSE, &enc(&ConnectResponse { invalid_password: c.password != "pw" })).await?;
            }
            id::DEVICE_INFO_REQUEST => {
                // A ping in the middle of setup must be answered.
                w.send(id::PING_REQUEST, &[]).await?;
                // Real boards ask for the time as soon as they are connected.
                w.send(id::GET_TIME_REQUEST, &[]).await?;
                let able = st.lock().able;
                let dev = DeviceInfoResponse {
                    voice_assistant_feature_flags: if able { proto::va_feature::VOICE_ASSISTANT | proto::va_feature::API_AUDIO } else { 0 },
                    bluetooth_proxy_feature_flags: if able { ble_proxy::feature::PASSIVE_SCAN } else { 0 },
                    name: "kitchen-node".into(),
                    friendly_name: "Kitchen Node".into(),
                    mac_address: "AA:BB:CC:DD:EE:FF".into(),
                    esphome_version: "2024.6.0".into(),
                    model: "esp32dev".into(),
                    suggested_area: if own.is_some() { String::new() } else { "Kitchen".into() },
                    project_name: own.map(|(id, _)| format!("alfred.{id}")).unwrap_or_default(),
                    project_version: own.map(|(_, v)| v.to_owned()).unwrap_or_default(),
                    takes_key: own.is_some() && given.is_none(),
                    ..Default::default()
                };
                w.send(id::DEVICE_INFO_RESPONSE, &enc(&dev)).await?;
            }
            id::LIST_ENTITIES_REQUEST => {
                w.send(id::GET_TIME_REQUEST, &[]).await?;
                w.send(id::LIST_SWITCH, &enc(&ListEntitiesSwitchResponse { object_id: oid("relay"), key: 1, name: "Relay".into(), ..Default::default() }))
                    .await?;
                let light = ListEntitiesLightResponse {
                    object_id: oid("lamp"),
                    key: 2,
                    name: "Lamp".into(),
                    supported_color_modes: vec![RGB_MODE],
                    effects: vec!["None".into(), "Rainbow".into()],
                    ..Default::default()
                };
                w.send(id::LIST_LIGHT, &enc(&light)).await?;
                let sensor = ListEntitiesSensorResponse {
                    object_id: oid("temp"),
                    key: 3,
                    name: "Temperature".into(),
                    unit_of_measurement: "°C".into(),
                    accuracy_decimals: 1,
                    device_class: "temperature".into(),
                    state_class: 1,
                    ..Default::default()
                };
                w.send(id::LIST_SENSOR, &enc(&sensor)).await?;
                if st.lock().able {
                    let score = ListEntitiesSensorResponse { object_id: oid("movement"), key: 4, name: "Movement".into(), ..Default::default() };
                    w.send(id::LIST_SENSOR, &enc(&score)).await?;
                    let motion = ListEntitiesBinarySensorResponse { object_id: oid("motion"), key: 5, name: "Motion".into(), ..Default::default() };
                    w.send(id::LIST_BINARY_SENSOR, &enc(&motion)).await?;
                }
                if st.lock().badge {
                    let args = ["name", "inside", "outside"].map(|n| ListEntitiesServicesArgument { name: n.into(), r#type: 0 }).to_vec();
                    w.send(id::LIST_SERVICES, &enc(&ListEntitiesServicesResponse { name: "alfred_badge".into(), key: 90, args })).await?;
                }
                let has = st.lock().panel;
                if has > 0 {
                    for (i, (name, args)) in panel::DECLARED.iter().take(has).enumerate() {
                        let args = args.iter().map(|a| ListEntitiesServicesArgument { name: (*a).into(), r#type: 0 }).collect();
                        w.send(id::LIST_SERVICES, &enc(&ListEntitiesServicesResponse { name: (*name).into(), key: 100 + i as u32, args })).await?;
                    }
                }
                // Unsupported entity type (camera) is ignored.
                w.send(43, b"\x0a\x03cam").await?;
                w.send(id::LIST_DONE, &[]).await?;
            }
            id::SUBSCRIBE_STATES_REQUEST => {
                let on = st.lock().switch_on;
                w.send(id::SWITCH_STATE, &enc(&SwitchStateResponse { key: 1, state: on })).await?;
                w.send(id::LIGHT_STATE, &enc(&light_state(2, false, 1.0, (1.0, 1.0, 1.0)))).await?;
                w.send(id::SENSOR_STATE, &enc(&SensorStateResponse { key: 3, state: 21.54, missing_state: false })).await?;
            }
            id::SWITCH_COMMAND => {
                st.lock().cmds.push((t, d.clone()));
                let c: SwitchCommandRequest = decode(&d)?;
                st.lock().switch_on = c.state;
                w.send(id::SWITCH_STATE, &enc(&SwitchStateResponse { key: c.key, state: c.state })).await?;
            }
            id::LIGHT_COMMAND => {
                st.lock().cmds.push((t, d.clone()));
                let c: LightCommandRequest = decode(&d)?;
                w.send(id::LIGHT_STATE, &enc(&light_state(c.key, c.state, c.brightness, (c.red, c.green, c.blue)))).await?;
            }
            id::SET_KEY_REQUEST => {
                assert!(psk.is_some(), "a key must not travel in the clear");
                let k: SetKeyRequest = decode(&d)?;
                st.lock().key = Some(frame::parse_psk(std::str::from_utf8(&k.key)?)?);
                w.send(id::SET_KEY_RESPONSE, &enc(&SetKeyResponse { success: true })).await?;
                return Ok(());
            }
            id::PING_RESPONSE => st.lock().pongs += 1,
            id::PING_REQUEST => w.send(id::PING_RESPONSE, &[]).await?,
            _ => st.lock().cmds.push((t, d)),
        }
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

use crate::testkit::hub;

async fn setup(h: &Arc<Hub>, opts: Value) -> SetupCtx {
    let entry =
        ConfigEntry { entry_id: "e".into(), domain: "esphome".into(), title: "ESPHome".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
    let mut ctx = SetupCtx::new(h.clone(), entry);
    Esphome.setup(&mut ctx).await.unwrap();
    ctx
}

async fn wait_for(h: &Arc<Hub>, id: &str, f: impl Fn(&State) -> bool) -> State {
    for _ in 0..250 {
        if let Some(s) = h.states.get(id).filter(|s| f(s)) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout waiting for {id}: {:?}", h.states.get(id));
}

const SWITCH: &str = "switch.kitchen_node_relay";
const LIGHT: &str = "light.kitchen_node_lamp";
const SENSOR: &str = "sensor.kitchen_node_temperature";

async fn full_flow(encrypted: bool, modern: bool) {
    let fake = start_fake_version(encrypted.then_some(PSK), modern).await;
    let (h, _d) = hub();
    let mut opts = json!({"host": "127.0.0.1", "port": fake.port, "password": "pw"});
    if encrypted {
        opts["encryption_key"] = json!(base64::engine::general_purpose::STANDARD.encode(PSK));
    }
    let ctx = setup(&h, opts).await;

    // Handshake + list entities + initial states.
    let s = wait_for(&h, SENSOR, |s| s.state == "21.5").await;
    assert_eq!(s.attributes["unit_of_measurement"], "°C");
    assert_eq!(s.attributes["state_class"], "measurement");
    assert_eq!(s.attributes["friendly_name"], "Kitchen Node Temperature");
    wait_for(&h, SWITCH, |s| s.state == "off").await;
    let l = wait_for(&h, LIGHT, |s| s.state == "off").await;
    assert_eq!(l.attributes["supported_color_modes"], json!(["rgb"]));
    assert_eq!(l.attributes["effect_list"], json!(["None", "Rainbow"]));
    assert!(h.states.all().iter().all(|s| !s.entity_id.contains("cam")));
    assert_eq!(fake.st.lock().pongs, 1, "ping sent during setup must be answered");
    let times = fake.cmds(id::GET_TIME_RESPONSE);
    assert_eq!(times.len(), 2, "the time asked for during setup must be answered");
    assert!(decode::<GetTimeResponse>(&times[0]).unwrap().epoch_seconds > 1_700_000_000);

    // Device registry.
    let dev = h.registry.device("esphome_aa_bb_cc_dd_ee_ff").expect("device registered");
    assert_eq!(dev.name, "Kitchen Node");
    assert_eq!(dev.manufacturer.as_deref(), Some("Espressif"));
    assert_eq!(dev.model.as_deref(), Some("esp32dev"));
    assert_eq!(dev.sw_version.as_deref(), Some("ESPHome 2024.6.0"));
    assert_eq!(dev.identifiers, vec!["aa:bb:cc:dd:ee:ff".to_owned()]);
    assert_eq!(dev.area_id, h.registry.area_by_name("Kitchen").map(|a| a.id));
    assert!(h.registry.entities_of_device(&dev.id).contains(&SWITCH.to_owned()));

    // Switch command round trip.
    h.call_service("switch", "turn_on", Target::entities([SWITCH]), Default::default(), Context::new()).await.unwrap();
    wait_for(&h, SWITCH, |s| s.state == "on").await;
    let c: SwitchCommandRequest = decode(&fake.cmds(id::SWITCH_COMMAND)[0]).unwrap();
    assert_eq!(c, SwitchCommandRequest { key: 1, state: true });

    // Light command round trip.
    let data = json!({"brightness": 51, "rgb_color": [255, 0, 0]}).as_object().cloned().unwrap();
    h.call_service("light", "turn_on", Target::entities([LIGHT]), data, Context::new()).await.unwrap();
    let l = wait_for(&h, LIGHT, |s| s.state == "on").await;
    assert_eq!(l.attributes["brightness"], 51);
    assert_eq!(l.attributes["rgb_color"], json!([255, 0, 0]));
    assert_eq!(l.attributes["color_mode"], "rgb");
    let c: LightCommandRequest = decode(&fake.cmds(id::LIGHT_COMMAND)[0]).unwrap();
    assert!(c.has_state && c.state && c.has_brightness && c.has_rgb && !c.has_color_temperature);
    assert!((c.brightness - 0.2).abs() < 1e-6);
    assert_eq!((c.red, c.green, c.blue), (1.0, 0.0, 0.0));

    // Connection drop → unavailable → reconnect (1 s backoff) → states back.
    fake.kill_connections();
    wait_for(&h, SWITCH, |s| s.state == STATE_UNAVAILABLE).await;
    assert_eq!(h.states.get(SENSOR).unwrap().state, STATE_UNAVAILABLE);
    assert_eq!(h.states.get(SENSOR).unwrap().attributes["unit_of_measurement"], "°C");
    let err = h.call_service("switch", "turn_off", Target::entities([SWITCH]), Default::default(), Context::new()).await;
    assert!(err.is_err(), "commands fail while disconnected");
    wait_for(&h, SWITCH, |s| s.state == "on").await;
    wait_for(&h, SENSOR, |s| s.state == "21.5").await;
    assert_eq!(fake.conns.load(Ordering::SeqCst), 2);

    // Unloading the entry marks entities unavailable.
    for t in ctx.tasks {
        t.abort();
        let _ = t.await;
    }
    assert_eq!(h.states.get(SWITCH).unwrap().state, STATE_UNAVAILABLE);
    let _ = h.call_service("switch", "turn_on", Target::entities([SWITCH]), Default::default(), Context::new()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fake.cmds(id::SWITCH_COMMAND).len(), 1, "no commands after unload");
}

#[tokio::test]
async fn plaintext_device_full_flow() {
    full_flow(false, false).await;
}

#[tokio::test]
async fn noise_device_full_flow() {
    full_flow(true, false).await;
}

#[tokio::test]
async fn device_without_password_step_full_flow() {
    full_flow(true, true).await;
}

#[tokio::test]
async fn wrong_password_or_key_registers_nothing() {
    let fake = start_fake(None).await;
    let (h, _d) = hub();
    let _ctx = setup(&h, json!({"host": "127.0.0.1", "port": fake.port, "password": "nope"})).await;
    let fake2 = start_fake(Some(PSK)).await;
    let _ctx2 =
        setup(&h, json!({"host": "127.0.0.1", "port": fake2.port, "encryption_key": base64::engine::general_purpose::STANDARD.encode([1u8; 32])})).await;
    for _ in 0..50 {
        if fake.conns.load(Ordering::SeqCst) >= 1 && fake2.conns.load(Ordering::SeqCst) >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.states.get(SWITCH).is_none());
    assert!(h.registry.devices().iter().all(|d| d.platform != "esphome"));
}

#[tokio::test]
async fn setup_validates_config() {
    let (h, _d) = hub();
    let entry =
        |o: Value| ConfigEntry { entry_id: "e".into(), domain: "esphome".into(), title: "x".into(), options: o.as_object().cloned().unwrap(), enabled: true };
    assert!(Esphome.setup(&mut SetupCtx::new(h.clone(), entry(json!({})))).await.is_err());
    assert!(Esphome.setup(&mut SetupCtx::new(h.clone(), entry(json!({"host": "a", "encryption_key": "short"})))).await.is_err());
    // Unreachable device: setup still succeeds (reconnects in background).
    let mut ctx = SetupCtx::new(h.clone(), entry(json!({"host": "127.0.0.1", "port": 1})));
    assert!(Esphome.setup(&mut ctx).await.is_ok());
    for t in ctx.tasks {
        t.abort();
    }
}

// ---------------------------------------------------------------------------
// adding a board
// ---------------------------------------------------------------------------

const SATELLITE: &str = "assist_satellite.kitchen_node_assist_satellite";
const MOVEMENT: &str = "sensor.kitchen_node_movement";
const DEVICE: &str = "esphome_aa_bb_cc_dd_ee_ff";

fn key(k: [u8; 32]) -> String {
    base64::engine::general_purpose::STANDARD.encode(k)
}

fn flow_ctx(h: &Arc<Hub>, source: &str, existing: Vec<ConfigEntry>, entry: Option<ConfigEntry>) -> FlowCtx {
    FlowCtx {
        hub: h.clone(),
        flow_id: "f".into(),
        domain: "esphome".into(),
        source: source.into(),
        context: Map::new(),
        discovery: Map::new(),
        existing,
        entry,
    }
}

fn form(r: FlowResult) -> (String, Value, Map<String, Value>, Value) {
    match r {
        FlowResult::Form { step_id, schema, errors, i18n, .. } => (step_id, schema["properties"].clone(), errors, i18n.unwrap_or_default()),
        other => panic!("not a form: {other:?}"),
    }
}

async fn able_board() -> Fake {
    let fake = start_fake_version(Some(PSK), true).await;
    fake.st.lock().able = true;
    fake
}

fn stop(ctx: SetupCtx) {
    ctx.tasks.into_iter().for_each(|t| t.abort());
}

#[tokio::test]
async fn adding_a_board_offers_what_it_can_do() {
    let fake = able_board().await;
    let (h, _d) = hub();
    let hall = h.registry.create_area("Hall", None, None).id;
    let hall2 = h.registry.create_area("Hall", None, None).id;
    assert_ne!(hall, hall2);
    let mut ctx = flow_ctx(&h, "user", vec![], None);
    let address = data(json!({"host": "127.0.0.1", "port": fake.port, "encryption_key": key(PSK)}));

    let (step, props, errors, _) = form(Esphome.flow_step(&mut ctx, "user", Some(address.clone())).await.unwrap());
    assert_eq!((step.as_str(), errors.len()), ("features", 0));
    let on = |k: &str| props[k]["default"].as_bool();
    assert_eq!((on("presence"), on("bluetooth"), on("entities")), (Some(true), Some(true), Some(true)));
    assert_eq!(on("voice"), Some(false), "a microphone is off until asked for");
    assert_eq!((&props["area"]["default"], &props["area"]["enum"]), (&json!("new:Kitchen"), &json!(["new:Kitchen", hall, hall2])));
    assert_eq!(props["area"]["enumNames"], json!(["Kitchen", "Hall", "Hall"]));
    assert!(h.registry.area_by_name("Kitchen").is_none());
    assert!(h.registry.devices().iter().all(|d| d.platform != "esphome"), "nothing is added by looking");

    let picked = data(json!({"presence": true, "voice": false, "bluetooth": true, "entities": true, "area": hall2}));
    let FlowResult::CreateEntry { title, data: opts, .. } = Esphome.flow_step(&mut ctx, "features", Some(picked)).await.unwrap() else { panic!() };
    assert_eq!(title, "Kitchen Node");
    assert_eq!((&opts["mac"], &opts["voice"], &opts["area"]), (&json!("aa:bb:cc:dd:ee:ff"), &json!(false), &json!(hall2)));
    assert_eq!(opts["encryption_key"], address["encryption_key"]);

    let run = setup(&h, Value::Object(opts.clone())).await;
    wait_for(&h, SENSOR, |s| s.state == "21.5").await;
    assert_eq!(h.registry.device(DEVICE).unwrap().area_id, Some(hall2));
    assert!(h.registry.area_by_name("Kitchen").is_none(), "the room named in the firmware is not created");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.states.get(SATELLITE).is_none());
    assert!(fake.cmds(id::SUBSCRIBE_VOICE_ASSISTANT_REQUEST).is_empty(), "the microphone is never asked for");
    stop(run);

    // The same board again, at any address.
    let added =
        ConfigEntry { entry_id: "e".into(), domain: "esphome".into(), title, options: data(json!({"host": "10.0.0.9", "mac": opts["mac"]})), enabled: true };
    let mut again = flow_ctx(&h, "user", vec![added], None);
    let r = Esphome.flow_step(&mut again, "user", Some(address)).await.unwrap();
    assert!(matches!(r, FlowResult::Abort { ref reason, .. } if reason == "already_configured"), "{r:?}");
}

#[tokio::test]
async fn a_failed_test_says_what_is_wrong() {
    let (locked, open, old) = (start_fake_version(Some(PSK), true).await, start_fake_version(None, true).await, start_fake(None).await);
    let (h, _d) = hub();
    let dead = { std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() };
    for (port, k, field, msg) in [
        (locked.port, key([1; 32]), "encryption_key", "key_wrong"),
        (locked.port, String::new(), "encryption_key", "key_needed"),
        (locked.port, "short".into(), "encryption_key", "key_format"),
        (open.port, key(PSK), "encryption_key", "key_not_used"),
        (old.port, String::new(), "password", "password_wrong"),
        (dead, String::new(), "host", "unreachable"),
    ] {
        let mut ctx = flow_ctx(&h, "user", vec![], None);
        let input = data(json!({"host": "127.0.0.1", "port": port, "encryption_key": k}));
        let (step, props, _, i18n) = form(Esphome.flow_step(&mut ctx, "user", Some(input)).await.unwrap());
        assert_eq!((step.as_str(), &i18n["errors"][field]), ("user", &json!(format!("flows.esphome.{msg}"))), "{i18n}");
        assert_eq!(props.get("password").is_some(), field == "password", "the old password is asked for only when needed");
    }
}

#[tokio::test]
async fn options_switch_abilities_and_room_of_an_added_board() {
    let fake = able_board().await;
    let (h, _d) = hub();
    // Added before the switches existed: everything is on.
    let opts = json!({"host": "127.0.0.1", "port": fake.port, "encryption_key": key(PSK)});
    let run = setup(&h, opts.clone()).await;
    wait_for(&h, SATELLITE, |s| s.state == "idle").await;
    let entry = run.entry.clone();
    let mut ctx = flow_ctx(&h, "options", vec![], Some(entry));
    let (step, props, _, _) = form(Esphome.flow_step(&mut ctx, "options", None).await.unwrap());
    assert_eq!((step.as_str(), &props["voice"]["default"], &props["area"]["default"]), ("options", &json!(true), &json!("kitchen")));

    // Movement only, no room.
    let picked = data(json!({"presence": true, "voice": false, "bluetooth": false, "entities": false}));
    let FlowResult::CreateEntry { data: changed, .. } = Esphome.flow_step(&mut ctx, "options", Some(picked)).await.unwrap() else { panic!() };
    stop(run);
    let mut all = data(opts);
    all.extend(changed);
    let run = setup(&h, Value::Object(all)).await;
    for _ in 0..250 {
        if h.states.get(SWITCH).is_none() && h.states.get(SATELLITE).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut left = h.registry.entities_of_device(DEVICE);
    left.sort();
    assert_eq!(left, ["binary_sensor.kitchen_node_motion", MOVEMENT]);
    assert!(h.registry.device(DEVICE).unwrap().area_id.is_none(), "stays without a room after reconnecting");
    stop(run);
}

// ---------------------------------------------------------------------------
// touch panel
// ---------------------------------------------------------------------------

/// Tiles as last sent: slot → (rev, name, look, value).
fn tiles(fake: &Fake) -> std::collections::BTreeMap<i32, (i32, String, i32, f32)> {
    let all = fake.cmds(id::EXECUTE_SERVICE).into_iter().map(|b| decode::<ExecuteServiceRequest>(&b).unwrap());
    all.filter(|c| c.key == 101).map(|c| (c.args[1].int_, (c.args[0].int_, c.args[3].string_.clone(), c.args[4].int_, c.args[6].float_))).collect()
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..250 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout: {what}");
}

fn touch(fake: &Fake, service: &str, is_event: bool, rev: i32, slot: i32, what: &str, value: &str) {
    let kv = |k: &str, v: String| HomeassistantServiceMap { key: k.into(), value: v };
    let data = vec![kv("rev", rev.to_string()), kv("slot", slot.to_string()), kv("do", what.into()), kv("value", value.into())];
    fake.st.lock().say.push((id::HOMEASSISTANT_ACTION, enc(&HomeassistantActionRequest { service: service.into(), data, is_event })));
}

#[tokio::test]
async fn a_panel_shows_and_controls_its_room_only() {
    const EV: &str = "esphome.alfred_panel";
    let fake = able_board().await;
    fake.st.lock().panel = 3;
    let (h, _d) = hub();
    let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    struct Lamp(Arc<Mutex<Vec<(String, Value)>>>);
    #[async_trait]
    impl EntityOwner for Lamp {
        fn owner_name(&self) -> String {
            "lamp".into()
        }
        async fn handle_service(&self, hub: Arc<Hub>, c: ServiceCall) -> Result<Value> {
            self.0.lock().push((format!("{} {}", c.service, c.entity_ids.join(",")), json!(c.data)));
            for e in &c.entity_ids {
                let mut a = hub.states.get(e).unwrap().attributes;
                if let Some(p) = c.data.get("brightness_pct").and_then(Value::as_f64) {
                    a.insert("brightness".into(), json!((p * 2.55).round()));
                }
                hub.set_state(e, "on", a, Context::new());
            }
            Ok(Value::Null)
        }
    }
    let owner: Arc<dyn EntityOwner> = Arc::new(Lamp(calls.clone()));
    let add = |name: &str, domain: &str, room: &str| {
        let e = h.register_entity("test", Some(&format!("{domain}{name}")), domain, name, None, Some(room), Some(owner.clone()));
        let room = h.registry.ensure_area(room).id;
        h.registry.update_entity(&e, |x| x.area_id = Some(room));
        let a = json!({"friendly_name": name, "supported_color_modes": ["brightness"], "device_class": "garage"});
        h.set_state(&e, "off", data(a).into_iter().collect(), Context::new());
        e
    };
    let lamp = add("Kitchen Lamp", "light", "Kitchen");
    let garage = add("Door", "cover", "Kitchen");
    let lock = add("Lock", "lock", "Kitchen");
    let other = add("Bed Lamp", "light", "Bedroom");

    let opts = json!({"host": "127.0.0.1", "port": fake.port, "encryption_key": key(PSK)});
    let run = setup(&h, opts.clone()).await;
    until("tiles", || !tiles(&fake).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Not: the board's own lamp and relay, the garage door, the lock, the other room.
    let t = tiles(&fake);
    assert_eq!(t.values().map(|x| (x.1.as_str(), x.2)).collect::<Vec<_>>(), [("Lamp", 0)]);
    let rev = t[&0].0;

    touch(&fake, EV, true, rev, 0, "set", "40");
    until("the lamp at 40 %", || tiles(&fake)[&0].3 == 40.0).await;
    assert_eq!(*calls.lock(), [(format!("turn_on {lamp}"), json!({"brightness_pct": 40.0}))]);

    // Another version of the tiles, a slot that is not there, not our event, a service call.
    touch(&fake, EV, true, rev + 2, 0, "tap", "");
    touch(&fake, EV, true, rev, 7, "tap", "");
    touch(&fake, "esphome.other", true, rev, 0, "tap", "");
    touch(&fake, "light.turn_off", false, rev, 0, "tap", "");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(calls.lock().len(), 1);

    // The lamp moves to another room: the tile goes, and a tap that was on its way does nothing.
    let bedroom = h.registry.area_by_name("Bedroom").map(|a| a.id);
    h.registry.update_entity(&lamp, |x| x.area_id = bedroom.clone());
    touch(&fake, EV, true, rev, 0, "tap", "");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(calls.lock().len(), 1);

    // Choosing devices from elsewhere is refused with their names.
    let mut ctx = flow_ctx(&h, "options", vec![], Some(run.entry.clone()));
    let (_, props, _, _) = form(Esphome.flow_step(&mut ctx, "options", None).await.unwrap());
    assert_eq!((&props["screen"]["default"], &props["tiles"]["default"]), (&json!(true), &json!([])));
    let kitchen = h.registry.area_by_name("Kitchen").unwrap().id;
    let pick = |ids: Vec<&String>| data(json!({"screen": true, "entities": true, "area": kitchen, "tiles": ids}));
    let (_, props, errors, i18n) = form(Esphome.flow_step(&mut ctx, "options", Some(pick(vec![&other, &garage, &lock]))).await.unwrap());
    assert_eq!((&i18n["errors"]["tiles"], errors.len()), (&json!("flows.esphome.tiles_room"), 1));
    assert_eq!((&i18n["params"]["names"], &i18n["params"]["name"]), (&json!("Bed Lamp, Door, Lock"), &json!("Kitchen Node")));
    assert_eq!(props["tiles"]["default"], json!([other, garage, lock]));
    h.registry.update_entity(&lamp, |x| x.area_id = Some(kitchen.clone()));
    let FlowResult::CreateEntry { data: d, .. } = Esphome.flow_step(&mut ctx, "options", Some(pick(vec![&lamp]))).await.unwrap() else { panic!() };
    assert_eq!((&d["screen"], &d["tiles"], &d["screen_wake"]), (&json!(true), &json!([lamp]), &json!(false)));
    stop(run);

    // Switched off: nothing is sent.
    let before = fake.cmds(id::EXECUTE_SERVICE).len();
    let mut off = data(opts);
    off.insert("screen".into(), json!(false));
    let run = setup(&h, Value::Object(off)).await;
    wait_for(&h, SENSOR, |s| s.state == "21.5").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.cmds(id::EXECUTE_SERVICE).len(), before);
    stop(run);
}

/// Arguments of the last call of the action `DECLARED[n]`.
fn last(fake: &Fake, n: u32) -> Option<Vec<ExecuteServiceArgument>> {
    let all = fake.cmds(id::EXECUTE_SERVICE).into_iter().map(|b| decode::<ExecuteServiceRequest>(&b).unwrap());
    all.rev().find(|c| c.key == 100 + n).map(|c| c.args)
}

#[tokio::test]
async fn a_screen_is_arranged_in_its_settings() {
    let fake = able_board().await;
    fake.st.lock().panel = panel::DECLARED.len();
    let (h, _d) = hub();
    let kitchen = h.registry.ensure_area("Kitchen").id;
    let add = |name: &str, domain: &str, st: &str, a: Value| {
        let e = h.register_entity("test", Some(&format!("{domain}{name}")), domain, name, None, Some("Kitchen"), None);
        h.registry.update_entity(&e, |x| x.area_id = Some(kitchen.clone()));
        h.set_state(&e, st, data(a).into_iter().collect(), Context::new());
        e
    };
    let lamp = add("Lamp", "light", "on", json!({"friendly_name": "Lamp", "supported_color_modes": ["brightness"], "brightness": 128}));
    let blinds = add("Blinds", "cover", "open", json!({"friendly_name": "Blinds", "current_position": 60, "device_class": "blind"}));
    let relay = add("Relay", "switch", "on", json!({"friendly_name": "Relay"}));
    add("Thermometer", "sensor", "21.4", json!({"friendly_name": "Thermometer", "device_class": "temperature"}));

    let opts = json!({"host": "127.0.0.1", "port": fake.port, "encryption_key": key(PSK)});
    let run = setup(&h, opts.clone()).await;
    // Nobody arranged it: what the room has, and a curve once its thermometer has been read.
    until("a layout", || last(&fake, 3).is_some_and(|a| a[0].string_.contains(";0t0,3,2,2,2;"))).await;
    assert_eq!(last(&fake, 4).unwrap().iter().map(|a| a.int_).collect::<Vec<_>>(), [60, 6, 0]);
    until("the curve", || last(&fake, 3).unwrap()[0].string_.contains("3g0,2,4,3,-1") && last(&fake, 6).is_some()).await;

    let mut ctx = flow_ctx(&h, "options", vec![], Some(run.entry.clone()));
    let (_, props, _, _) = form(Esphome.flow_step(&mut ctx, "options", None).await.unwrap());
    assert!(props.get("tiles").is_none());
    assert_eq!((&props["layout"]["default"], &props["layout"]["x-automatic"]["pages"][0][1]["entity"]), (&Value::Null, &json!(lamp)));
    assert_eq!((&props["dim_after"]["default"], &props["off_after"]["default"]), (&json!(1), &json!(0)));

    let block = |kind: &str, y: u8, e: Option<&str>| json!({"kind": kind, "x": 0, "y": y, "w": 4, "h": 1, "entity": e});
    let input = |blocks: Vec<Value>, dim: f64, off: f64| {
        data(
            json!({"screen": true, "entities": true, "area": kitchen, "layout": {"pages": [blocks], "rest": [block("clock", 0, None)]}, "dim_after": dim, "dim_level": 20, "off_after": off}),
        )
    };
    // What cannot be: no device, a slider for a relay, one block over another, off before dim.
    for (i, field, msg) in [
        (input(vec![block("tile", 0, None)], 1.0, 0.0), "layout", "flows.esphome.layout_device"),
        (input(vec![block("slider", 0, Some(&relay))], 1.0, 0.0), "layout", "flows.esphome.layout_slider"),
        (input(vec![block("clock", 0, None), block("mic", 0, None)], 1.0, 0.0), "layout", "flows.esphome.layout_wrong"),
        (input(vec![block("tile", 0, Some("light.elsewhere"))], 1.0, 0.0), "layout", "flows.esphome.tiles_room"),
        (input(vec![], 2.0, 2.0), "off_after", "flows.esphome.off_before_dim"),
        (input(vec![], 2.0, 1.0), "off_after", "flows.esphome.off_before_dim"),
    ] {
        let typed = i["layout"].clone();
        let (_, props, errors, i18n) = form(Esphome.flow_step(&mut ctx, "options", Some(i)).await.unwrap());
        assert_eq!((&i18n["errors"][field], errors.len()), (&json!(msg), 1));
        assert_eq!(props["layout"]["default"], typed, "what was arranged stays in the form");
    }
    let good = input(vec![block("slider", 0, Some(&lamp)), block("slider", 1, Some(&blinds)), block("tile", 2, Some(&lamp))], 0.5, 10.0);
    let FlowResult::CreateEntry { data: d, .. } = Esphome.flow_step(&mut ctx, "options", Some(good)).await.unwrap() else { panic!() };
    stop(run);

    let mut arranged = data(opts);
    arranged.extend(d);
    let run = setup(&h, Value::Object(arranged)).await;
    until("the new layout", || last(&fake, 3).unwrap()[0].string_ == "0s0,0,4,1,0;0s0,1,4,1,1;0t0,2,4,1,0;3c0,0,4,1,-1").await;
    assert_eq!(last(&fake, 4).unwrap().iter().map(|a| a.int_).collect::<Vec<_>>(), [30, 20, 600]);
    until("the blinds", || tiles(&fake).get(&1).is_some_and(|t| (t.1.as_str(), t.3) == ("Blinds", 60.0))).await;
    stop(run);
}

// ---------------------------------------------------------------------------
// pure mapping
// ---------------------------------------------------------------------------

fn data(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn cmd<M: Message + Default>(info: &Info, svc: &str, d: Value, want_ty: u16) -> M {
    let (ty, b) = build_command(info, svc, &data(d), None).unwrap();
    assert_eq!(ty, want_ty);
    decode(&b).unwrap()
}

#[test]
fn sensor_rendering() {
    let info = Info::Sensor(ListEntitiesSensorResponse { key: 1, accuracy_decimals: 2, state_class: 2, ..Default::default() });
    let r = |v: f32, missing: bool| render_state(&info, &StateMsg::Sensor(SensorStateResponse { key: 1, state: v, missing_state: missing }), "S").unwrap();
    assert_eq!(r(1.0 / 3.0, false).0, "0.33");
    assert_eq!(r(-0.001, false).0, "0.00");
    assert_eq!(r(-1.5, false).0, "-1.50");
    assert_eq!(r(f32::NAN, false).0, STATE_UNKNOWN);
    assert_eq!(r(1.0, true).0, STATE_UNKNOWN);
    assert_eq!(r(1.0, false).1["state_class"], "total_increasing");
    let zero = Info::Sensor(ListEntitiesSensorResponse { key: 1, ..Default::default() });
    assert_eq!(render_state(&zero, &StateMsg::Sensor(SensorStateResponse { key: 1, state: -0.2, missing_state: false }), "S").unwrap().0, "0");
    // Wrong message type for the entity.
    assert!(render_state(&info, &StateMsg::Switch(SwitchStateResponse { key: 1, state: true }), "S").is_none());
}

#[test]
fn light_modes_and_color_temp() {
    assert_eq!(light_mode_name(cap::ON_OFF), "onoff");
    assert_eq!(light_mode_name(cap::ON_OFF | cap::BRIGHTNESS), "brightness");
    assert_eq!(light_mode_name(cap::ON_OFF | cap::BRIGHTNESS | cap::WHITE), "white");
    assert_eq!(light_mode_name(cap::ON_OFF | cap::BRIGHTNESS | cap::COLOR_TEMPERATURE), "color_temp");
    assert_eq!(light_mode_name(cap::ON_OFF | cap::BRIGHTNESS | cap::COLD_WARM_WHITE), "color_temp");
    assert_eq!(light_mode_name(RGB_MODE | cap::WHITE), "rgbw");
    assert_eq!(light_mode_name(RGB_MODE | cap::COLD_WARM_WHITE), "rgbww");
    let ct = cap::ON_OFF | cap::BRIGHTNESS | cap::COLOR_TEMPERATURE;
    let info = Info::Light(ListEntitiesLightResponse {
        key: 2,
        supported_color_modes: vec![ct, cap::ON_OFF | cap::BRIGHTNESS],
        min_mireds: 153.0,
        max_mireds: 500.0,
        ..Default::default()
    });
    let a = info.static_attrs("L");
    assert_eq!(a["supported_color_modes"], json!(["color_temp", "brightness"]));
    assert_eq!(a["min_color_temp_kelvin"], 2000);
    assert_eq!(a["max_color_temp_kelvin"], 6536);
    assert_eq!(a["supported_features"], features::light::TRANSITION);
    assert!(!a.contains_key("color_mode"), "multi-mode light learns color_mode from state");
    let fx = Info::Light(ListEntitiesLightResponse { supported_color_modes: vec![RGB_MODE], effects: vec!["Rainbow".into()], ..Default::default() });
    let a = fx.static_attrs("L");
    assert_eq!(a["supported_features"], features::light::TRANSITION | features::light::EFFECT);
    assert_eq!(a["color_mode"], "rgb");
    assert_eq!(a["effect_list"], json!(["Rainbow"]));
    let onoff = Info::Light(ListEntitiesLightResponse { supported_color_modes: vec![cap::ON_OFF], ..Default::default() });
    assert_eq!(onoff.static_attrs("L")["supported_features"], 0);
    let st = LightStateResponse { key: 2, state: true, brightness: 0.5, color_temperature: 250.0, color_mode: ct, ..Default::default() };
    let (s, a) = render_state(&info, &StateMsg::Light(st), "L").unwrap();
    assert_eq!(s, "on");
    assert_eq!(a["brightness"], 128);
    assert_eq!(a["color_temp_kelvin"], 4000);
    assert!(!a.contains_key("rgb_color"));
    // Legacy flags.
    let legacy = Info::Light(ListEntitiesLightResponse { legacy_supports_brightness: true, ..Default::default() });
    assert_eq!(legacy.static_attrs("L")["supported_color_modes"], json!(["brightness"]));

    let c: LightCommandRequest = cmd(&info, "turn_on", json!({"color_temp_kelvin": 4000, "transition": 1.5, "brightness_pct": 50}), id::LIGHT_COMMAND);
    assert!(c.has_color_temperature && (c.color_temperature - 250.0).abs() < 1e-3);
    assert!(c.has_transition_length && c.transition_length == 1500);
    assert!(c.has_brightness && (c.brightness - 0.5).abs() < 1e-6);
    let c: LightCommandRequest = cmd(&info, "turn_on", json!({"brightness": 0}), id::LIGHT_COMMAND);
    assert!(c.has_state && !c.state);
    let c: LightCommandRequest = cmd(&info, "turn_off", json!({}), id::LIGHT_COMMAND);
    assert!(c.has_state && !c.state && !c.has_transition_length);
    let c: LightCommandRequest = cmd(&info, "turn_on", json!({"effect": "Rainbow"}), id::LIGHT_COMMAND);
    assert!(c.has_effect && c.effect == "Rainbow" && !c.has_brightness);
}

#[test]
fn light_command_shared_parser() {
    // Gained via LightCmd: kelvin / mireds, hs / xy colours, brightness steps.
    let info = Info::Light(ListEntitiesLightResponse { key: 2, ..Default::default() });
    let c: LightCommandRequest = cmd(&info, "turn_on", json!({"color_temp": 250}), id::LIGHT_COMMAND);
    assert!(c.has_color_temperature && (c.color_temperature - 250.0).abs() < 1e-3);
    let c: LightCommandRequest = cmd(&info, "turn_on", json!({"kelvin": 2000}), id::LIGHT_COMMAND);
    assert!(c.has_color_temperature && (c.color_temperature - 500.0).abs() < 1e-3);
    let c: LightCommandRequest = cmd(&info, "turn_on", json!({"hs_color": [120, 100]}), id::LIGHT_COMMAND);
    assert!(c.has_rgb && c.red == 0.0 && c.green == 1.0 && c.blue == 0.0);
    let now = chrono::Utc::now();
    let cur = State {
        entity_id: "light.l".into(),
        state: "on".into(),
        attributes: data(json!({"brightness": 100})),
        last_changed: now,
        last_updated: now,
        context: Context::new(),
    };
    let (_, b) = build_command(&info, "turn_on", &data(json!({"brightness_step": 2})), Some(&cur)).unwrap();
    let c = decode::<LightCommandRequest>(&b).unwrap();
    assert!(c.has_brightness && (c.brightness - 102.0 / 255.0).abs() < 1e-6);
}

#[test]
fn fan_mapping() {
    let info = Info::Fan(ListEntitiesFanResponse {
        key: 4,
        supports_speed: true,
        supported_speed_count: 3,
        supports_oscillation: true,
        supports_direction: true,
        ..Default::default()
    });
    {
        use features::fan as f;
        assert_eq!(info.static_attrs("F")["supported_features"], f::TURN_ON | f::TURN_OFF | f::SET_SPEED | f::OSCILLATE | f::DIRECTION);
        let bare = Info::Fan(ListEntitiesFanResponse { key: 4, ..Default::default() });
        let a = bare.static_attrs("F");
        assert_eq!(a["supported_features"], f::TURN_ON | f::TURN_OFF);
        assert!(!a.contains_key("percentage_step"));
        let (_, a) =
            render_state(&info, &StateMsg::Fan(FanStateResponse { key: 4, state: true, preset_mode: "Sleep".into(), ..Default::default() }), "F").unwrap();
        assert_eq!(a["preset_mode"], "Sleep");
    }
    let (s, a) = render_state(
        &info,
        &StateMsg::Fan(FanStateResponse { key: 4, state: true, speed_level: 2, oscillating: true, direction: 1, ..Default::default() }),
        "F",
    )
    .unwrap();
    assert_eq!((s.as_str(), &a["percentage"], &a["oscillating"], &a["direction"]), ("on", &json!(67), &json!(true), &json!("reverse")));
    let (_, a) = render_state(&info, &StateMsg::Fan(FanStateResponse { key: 4, state: false, speed_level: 2, ..Default::default() }), "F").unwrap();
    assert_eq!(a["percentage"], 0);
    let c: FanCommandRequest = cmd(&info, "set_percentage", json!({"percentage": 50}), id::FAN_COMMAND);
    assert!(c.has_state && c.state && c.has_speed_level && c.speed_level == 2);
    let c: FanCommandRequest = cmd(&info, "set_percentage", json!({"percentage": 0}), id::FAN_COMMAND);
    assert!(c.has_state && !c.state && !c.has_speed_level);
    let c: FanCommandRequest = cmd(&info, "turn_on", json!({}), id::FAN_COMMAND);
    assert!(c.has_state && c.state && !c.has_speed_level);
    let c: FanCommandRequest = cmd(&info, "turn_off", json!({}), id::FAN_COMMAND);
    assert!(c.has_state && !c.state);
    let c: FanCommandRequest = cmd(&info, "oscillate", json!({"oscillating": true}), id::FAN_COMMAND);
    assert!(c.has_oscillating && c.oscillating && !c.has_state);
    let c: FanCommandRequest = cmd(&info, "set_direction", json!({"direction": "reverse"}), id::FAN_COMMAND);
    assert!(c.has_direction && c.direction == 1);
    assert!(build_command(&info, "set_direction", &data(json!({"direction": "up"})), None).is_err());
}

#[test]
fn cover_mapping() {
    let info =
        Info::Cover(ListEntitiesCoverResponse { key: 5, supports_position: true, supports_tilt: true, device_class: "blind".into(), ..Default::default() });
    {
        use features::cover as f;
        let a = info.static_attrs("C");
        assert_eq!(a["supported_features"], f::OPEN | f::CLOSE | f::SET_POSITION | f::OPEN_TILT | f::CLOSE_TILT | f::SET_TILT_POSITION);
        assert_eq!(a["device_class"], "blind");
        let stop = Info::Cover(ListEntitiesCoverResponse { supports_stop: true, supports_tilt: true, ..Default::default() });
        assert_eq!(stop.supported_features(), f::OPEN | f::CLOSE | f::STOP | f::OPEN_TILT | f::CLOSE_TILT | f::SET_TILT_POSITION | f::STOP_TILT);
    }
    let r = |pos: f32, op: i32| {
        render_state(&info, &StateMsg::Cover(CoverStateResponse { key: 5, position: pos, tilt: 0.25, current_operation: op, ..Default::default() }), "C")
            .unwrap()
    };
    assert_eq!(r(0.0, 0).0, "closed");
    assert_eq!(r(0.4, 0).0, "open");
    assert_eq!(r(0.4, 1).0, "opening");
    assert_eq!(r(0.4, 2).0, "closing");
    assert_eq!(r(0.4, 0).1["current_position"], 40);
    assert_eq!(r(0.4, 0).1["current_tilt_position"], 25);
    let c: CoverCommandRequest = cmd(&info, "open_cover", json!({}), id::COVER_COMMAND);
    assert!(c.has_position && c.position == 1.0 && !c.stop);
    let c: CoverCommandRequest = cmd(&info, "close_cover", json!({}), id::COVER_COMMAND);
    assert!(c.has_position && c.position == 0.0);
    let c: CoverCommandRequest = cmd(&info, "stop_cover", json!({}), id::COVER_COMMAND);
    assert!(c.stop && !c.has_position);
    let c: CoverCommandRequest = cmd(&info, "set_cover_position", json!({"position": 30}), id::COVER_COMMAND);
    assert!(c.has_position && (c.position - 0.3).abs() < 1e-6);
    let c: CoverCommandRequest = cmd(&info, "set_cover_tilt_position", json!({"tilt_position": 80}), id::COVER_COMMAND);
    assert!(c.has_tilt && (c.tilt - 0.8).abs() < 1e-6 && !c.has_position);
    let c: CoverCommandRequest = cmd(&info, "open_cover_tilt", json!({}), id::COVER_COMMAND);
    assert!(c.has_tilt && c.tilt == 1.0);
    assert!(build_command(&info, "set_cover_position", &data(json!({})), None).is_err());
}

#[test]
fn climate_mapping() {
    let info = Info::Climate(ListEntitiesClimateResponse {
        key: 6,
        supports_current_temperature: true,
        supports_action: true,
        supported_modes: vec![0, 3, 2],
        visual_min_temperature: 7.0,
        visual_max_temperature: 30.0,
        visual_target_temperature_step: 0.1,
        ..Default::default()
    });
    let a = info.static_attrs("T");
    assert_eq!(a["hvac_modes"], json!(["off", "heat", "cool"]));
    assert_eq!(a["target_temp_step"], 0.1);
    {
        use features::climate as f;
        assert_eq!(a["supported_features"], f::TARGET_TEMPERATURE | f::TURN_ON | f::TURN_OFF);
        let range = Info::Climate(ListEntitiesClimateResponse { supports_two_point_target_temperature: true, supported_modes: vec![1], ..Default::default() });
        assert_eq!(range.supported_features(), f::TARGET_TEMPERATURE_RANGE | f::TURN_ON);
        let c: ClimateCommandRequest = cmd(&range, "set_temperature", json!({"target_temp_low": 18, "target_temp_high": 24}), id::CLIMATE_COMMAND);
        assert!(c.has_target_temperature_low && c.target_temperature_low == 18.0 && c.has_target_temperature_high && c.target_temperature_high == 24.0);
    }
    let st = ClimateStateResponse { key: 6, mode: 3, current_temperature: 20.1, target_temperature: 21.5, action: 3, ..Default::default() };
    let (s, a) = render_state(&info, &StateMsg::Climate(st), "T").unwrap();
    assert_eq!(s, "heat");
    assert_eq!(a["current_temperature"], 20.1);
    assert_eq!(a["temperature"], 21.5);
    assert_eq!(a["hvac_action"], "heating");

    let c: ClimateCommandRequest = cmd(&info, "set_hvac_mode", json!({"hvac_mode": "cool"}), id::CLIMATE_COMMAND);
    assert!(c.has_mode && c.mode == 2 && !c.has_target_temperature);
    assert!(build_command(&info, "set_hvac_mode", &data(json!({"hvac_mode": "warp"})), None).is_err());
    let c: ClimateCommandRequest = cmd(&info, "set_temperature", json!({"temperature": 22.5}), id::CLIMATE_COMMAND);
    assert!(c.has_target_temperature && c.target_temperature == 22.5 && !c.has_mode);
    assert!(build_command(&info, "set_temperature", &data(json!({})), None).is_err());
    let c: ClimateCommandRequest = cmd(&info, "turn_off", json!({}), id::CLIMATE_COMMAND);
    assert!(c.has_mode && c.mode == 0);
    // turn_on: last active mode if known, else first preferred supported mode.
    let c: ClimateCommandRequest = cmd(&info, "turn_on", json!({}), id::CLIMATE_COMMAND);
    assert_eq!(c.mode, 3);
    let now = chrono::Utc::now();
    let cur = State {
        entity_id: "climate.t".into(),
        state: "off".into(),
        attributes: data(json!({"last_hvac_mode": "cool"})),
        last_changed: now,
        last_updated: now,
        context: Context::new(),
    };
    let (_, b) = build_command(&info, "turn_on", &Map::new(), Some(&cur)).unwrap();
    assert_eq!(decode::<ClimateCommandRequest>(&b).unwrap().mode, 2);
}

#[test]
fn lock_number_select_button() {
    let lock = Info::Lock(ListEntitiesLockResponse { key: 7, supports_open: false, ..Default::default() });
    for (v, want) in [(1, "locked"), (2, "unlocked"), (3, "jammed"), (4, "locking"), (5, "unlocking"), (0, STATE_UNKNOWN)] {
        assert_eq!(render_state(&lock, &StateMsg::Lock(LockStateResponse { key: 7, state: v }), "L").unwrap().0, want);
    }
    let c: LockCommandRequest = cmd(&lock, "lock", json!({}), id::LOCK_COMMAND);
    assert_eq!(c, LockCommandRequest { key: 7, command: 1, has_code: false, code: String::new() });
    let c: LockCommandRequest = cmd(&lock, "unlock", json!({"code": 1234}), id::LOCK_COMMAND);
    assert_eq!(c, LockCommandRequest { key: 7, command: 0, has_code: true, code: "1234".into() });
    assert!(build_command(&lock, "open", &Map::new(), None).is_err());

    let num = Info::Number(ListEntitiesNumberResponse { key: 8, min_value: 0.0, max_value: 10.0, step: 0.5, ..Default::default() });
    let c: NumberCommandRequest = cmd(&num, "set_value", json!({"value": "2.5"}), id::NUMBER_COMMAND);
    assert_eq!(c.state, 2.5);
    assert!(build_command(&num, "set_value", &data(json!({"value": 11})), None).is_err());
    assert_eq!(render_state(&num, &StateMsg::Number(NumberStateResponse { key: 8, state: 0.1, missing_state: false }), "N").unwrap().0, "0.1");
    assert_eq!(num.static_attrs("N")["step"], 0.5);

    let sel = Info::Select(ListEntitiesSelectResponse { key: 9, options: vec!["a".into(), "b".into()], ..Default::default() });
    let c: SelectCommandRequest = cmd(&sel, "select_option", json!({"option": "b"}), id::SELECT_COMMAND);
    assert_eq!(c.state, "b");
    assert!(build_command(&sel, "select_option", &data(json!({"option": "z"})), None).is_err());

    let btn = Info::Button(ListEntitiesButtonResponse { key: 10, ..Default::default() });
    let c: ButtonCommandRequest = cmd(&btn, "press", json!({}), id::BUTTON_COMMAND);
    assert_eq!(c.key, 10);
    assert!(build_command(&btn, "turn_on", &Map::new(), None).is_err());
}

#[test]
fn decode_list_and_state_dispatch() {
    let b = enc(&ListEntitiesSwitchResponse { key: 3, object_id: "x".into(), ..Default::default() });
    assert!(matches!(decode_list(id::LIST_SWITCH, &b), Some(Ok(Info::Switch(ref s))) if s.key == 3));
    assert!(decode_list(43, &b).is_none());
    assert!(matches!(decode_list(id::LIST_SWITCH, &[0xff, 0xff]), Some(Err(_))));
    let b = enc(&SelectStateResponse { key: 4, state: "a".into(), missing_state: false });
    assert_eq!(decode_state(id::SELECT_STATE, &b).unwrap().unwrap().key(), 4);
    assert!(decode_state(id::PING_REQUEST, &[]).is_none());
}

#[tokio::test]
async fn register_maps_project_disabled_and_button_state() {
    let (h, _d) = hub();
    let cfg = Config {
        host: "10.0.0.9".into(),
        port: 6053,
        password: None,
        psk: None,
        name: Some("Porch".into()),
        area: None,
        panel: Default::default(),
        uses: Default::default(),
    };
    let sh = Arc::new_cyclic(|me| Shared {
        entry_id: "e".into(),
        hub: h.clone(),
        cfg,
        inner: Mutex::new(Inner::default()),
        writer: tokio::sync::Mutex::new(None),
        connected: AtomicBool::new(false),
        me: me.clone(),
        satellite: Mutex::new(None),
        panel: Mutex::new(None),
        sounds: Default::default(),
        ble_scanner: Mutex::new(None),
        firmware: Mutex::default(),
        ota_port: 0,
    });
    let dev = DeviceInfoResponse {
        name: "porch".into(),
        mac_address: "01:02:03:04:05:06".into(),
        esphome_version: "2024.6.0".into(),
        project_name: "acme.doorbell".into(),
        project_version: "1.2".into(),
        ..Default::default()
    };
    let list = || {
        vec![
            Info::Button(ListEntitiesButtonResponse { key: 1, object_id: "ring".into(), name: "Ring".into(), ..Default::default() }),
            Info::Sensor(ListEntitiesSensorResponse { key: 3, object_id: "uptime".into(), name: "Uptime".into(), entity_category: 2, ..Default::default() }),
            Info::Sensor(ListEntitiesSensorResponse { key: 2, object_id: "rssi".into(), name: "RSSI".into(), disabled_by_default: true, ..Default::default() }),
        ]
    };
    sh.register(&dev, list());
    let d = h.registry.device("esphome_01_02_03_04_05_06").unwrap();
    assert_eq!((d.name.as_str(), d.manufacturer.as_deref(), d.model.as_deref()), ("Porch", Some("acme"), Some("doorbell")));
    assert_eq!(d.sw_version.as_deref(), Some("1.2 (ESPHome 2024.6.0)"));
    assert!(h.registry.entity("sensor.porch_rssi").unwrap().disabled);
    assert!(!h.registry.entity("button.porch_ring").unwrap().disabled);
    assert!(h.states.get("sensor.porch_rssi").is_none(), "disabled entities get no state");
    assert_eq!(h.states.get("sensor.porch_uptime").unwrap().attributes["entity_category"], "diagnostic");
    // A button keeps its last-pressed timestamp across reconnects; others reset to unknown.
    h.set_state("button.porch_ring", "2026-01-01T00:00:00+00:00", Attributes::new(), Context::new());
    h.set_state("sensor.porch_uptime", "60", Attributes::new(), Context::new());
    sh.register(&dev, list());
    assert_eq!(h.states.get("button.porch_ring").unwrap().state, "2026-01-01T00:00:00+00:00");
    assert_eq!(h.states.get("sensor.porch_uptime").unwrap().state, STATE_UNKNOWN);
    // Entity removed from the firmware → unavailable.
    sh.register(&dev, list().into_iter().take(1).collect());
    assert_eq!(h.states.get("sensor.porch_uptime").unwrap().state, STATE_UNAVAILABLE);
}

#[tokio::test]
async fn entities_without_object_id_stay_apart() {
    let (h, _d) = hub();
    let cfg = Config {
        host: "10.0.0.9".into(),
        port: 6053,
        password: None,
        psk: None,
        name: Some("Porch".into()),
        area: None,
        panel: Default::default(),
        uses: Default::default(),
    };
    let sh = Arc::new_cyclic(|me| Shared {
        entry_id: "e".into(),
        hub: h.clone(),
        cfg,
        inner: Mutex::new(Inner::default()),
        writer: tokio::sync::Mutex::new(None),
        connected: AtomicBool::new(false),
        me: me.clone(),
        satellite: Mutex::new(None),
        panel: Mutex::new(None),
        sounds: Default::default(),
        ble_scanner: Mutex::new(None),
        firmware: Mutex::default(),
        ota_port: 0,
    });
    let dev = DeviceInfoResponse {
        name: "porch".into(),
        friendly_name: "Front Porch".into(),
        mac_address: "01:02:03:04:05:06".into(),
        esphome_version: "2026.12.3".into(),
        ..Default::default()
    };
    let sensor = |key, object_id: &str, name: &str| {
        Info::Sensor(ListEntitiesSensorResponse { key, object_id: object_id.into(), name: name.into(), ..Default::default() })
    };
    let id = |object_id: &str| h.registry.entity_by_unique_id("esphome", &format!("01:02:03:04:05:06-sensor-{object_id}")).map(|e| e.entity_id);

    // Old firmware sends ids; after an update to one that does not, the entities stay the same.
    sh.register(&dev, vec![sensor(1, "wi-fi_signal__db_", "Wi-Fi Signal (dB)"), sensor(2, "front_porch", "")]);
    let (wifi, unnamed) = (id("wi-fi_signal__db_").unwrap(), id("front_porch").unwrap());
    sh.register(&dev, vec![sensor(11, "", "Wi-Fi Signal (dB)"), sensor(12, "", ""), sensor(13, "", "Рух"), sensor(14, "", "Газ")]);
    assert_eq!((id("wi-fi_signal__db_").unwrap(), id("front_porch").unwrap()), (wifi, unnamed));

    // Names that reduce to the same id ("Рух", "Газ" → "___") are still two entities.
    let inner = sh.inner.lock();
    assert_eq!(inner.by_entity.len(), 4, "{:?}", inner.by_entity);
}

#[tokio::test]
async fn update_entity_state_install_and_skip() {
    use crate::core::firmware::feat;
    let (h, _d) = hub();
    let cfg = Config {
        host: "10.0.0.9".into(),
        port: 6053,
        password: None,
        psk: None,
        name: Some("Porch".into()),
        area: None,
        panel: Default::default(),
        uses: Default::default(),
    };
    let sh = Arc::new_cyclic(|me| Shared {
        entry_id: "e".into(),
        hub: h.clone(),
        cfg,
        inner: Mutex::new(Inner::default()),
        writer: tokio::sync::Mutex::new(None),
        connected: AtomicBool::new(false),
        me: me.clone(),
        satellite: Mutex::new(None),
        panel: Mutex::new(None),
        sounds: Default::default(),
        ble_scanner: Mutex::new(None),
        firmware: Mutex::default(),
        ota_port: 0,
    });
    let dev = DeviceInfoResponse { name: "porch".into(), mac_address: "01:02:03:04:05:07".into(), esphome_version: "2024.6.0".into(), ..Default::default() };
    let info =
        Info::Update(ListEntitiesUpdateResponse { key: 9, object_id: "firmware".into(), name: "Firmware".into(), entity_category: 1, ..Default::default() });
    let b = enc(&ListEntitiesUpdateResponse { key: 9, object_id: "firmware".into(), name: "Firmware".into(), ..Default::default() });
    assert!(matches!(decode_list(id::LIST_UPDATE, &b), Some(Ok(Info::Update(_)))));
    sh.register(&dev, vec![info.clone()]);
    let id = "update.porch_firmware";
    let st = |v: UpdateStateResponse| enc(&UpdateStateResponse { key: 9, ..v });
    sh.handle_state(
        id::UPDATE_STATE,
        &st(UpdateStateResponse {
            current_version: "1.0.0".into(),
            latest_version: "1.1.0".into(),
            title: "Porch firmware".into(),
            release_summary: "Fixes".into(),
            release_url: "https://example.invalid/r".into(),
            ..Default::default()
        }),
    );
    let u = h.states.get(id).unwrap();
    assert_eq!(u.state, "on");
    assert_eq!(u.attributes["installed_version"], "1.0.0");
    assert_eq!(u.attributes["latest_version"], "1.1.0");
    assert_eq!(u.attributes["title"], "Porch firmware");
    assert_eq!(u.attributes["release_summary"], "Fixes");
    assert_eq!(u.attributes["device_class"], "firmware");
    assert_eq!(u.attributes["entity_category"], "config");
    assert_eq!(u.attributes["supported_features"], feat::INSTALL | feat::PROGRESS | feat::RELEASE_NOTES);
    // Install → UpdateCommandRequest(command = 1).
    let (ty, bytes) = build_command(&info, "install", &Map::new(), None).unwrap();
    assert_eq!(ty, id::UPDATE_COMMAND);
    assert_eq!(decode::<UpdateCommandRequest>(&bytes).unwrap(), UpdateCommandRequest { key: 9, command: 1 });
    let err = h.call_service("update", "install", Target::entities([id]), Default::default(), Context::new()).await.unwrap_err();
    assert!(err.to_string().contains("not connected"), "{err}");
    // Progress.
    sh.handle_state(
        id::UPDATE_STATE,
        &st(UpdateStateResponse {
            current_version: "1.0.0".into(),
            latest_version: "1.1.0".into(),
            in_progress: true,
            has_progress: true,
            progress: 37.5,
            ..Default::default()
        }),
    );
    let u = h.states.get(id).unwrap();
    assert_eq!((u.attributes["in_progress"].clone(), u.attributes["update_percentage"].clone()), (json!(true), json!(37.5)));
    // Skip is persisted and survives the next state message.
    sh.handle_state(id::UPDATE_STATE, &st(UpdateStateResponse { current_version: "1.0.0".into(), latest_version: "1.1.0".into(), ..Default::default() }));
    h.call_service("update", "skip", Target::entities([id]), Default::default(), Context::new()).await.unwrap();
    sh.handle_state(id::UPDATE_STATE, &st(UpdateStateResponse { current_version: "1.0.0".into(), latest_version: "1.1.0".into(), ..Default::default() }));
    let u = h.states.get(id).unwrap();
    assert_eq!((u.state.as_str(), u.attributes["skipped_version"].clone()), ("off", json!("1.1.0")));
    h.call_service("update", "clear_skipped", Target::entities([id]), Default::default(), Context::new()).await.unwrap();
    assert_eq!(h.states.get(id).unwrap().state, "on");
    sh.handle_state(id::UPDATE_STATE, &st(UpdateStateResponse { missing_state: true, ..Default::default() }));
    assert_eq!(h.states.get(id).unwrap().state, STATE_UNKNOWN);
}

// ---------------------------------------------------------------------------
// Alfred's own firmware: pairing, updates
// ---------------------------------------------------------------------------

/// Put firmware `version` for board `b` into the hub's own folder.
fn offer(h: &Hub, version: &str, image: &[u8]) {
    use sha2::Digest as _;
    let dir = h.config_dir.join("firmware");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("b.bin"), image).unwrap();
    let a = json!({ "file": "b.bin", "sha256": hex::encode(sha2::Sha256::digest(image)), "size": image.len() });
    std::fs::write(dir.join("firmware.json"), json!({ "b": { "version": version, "chip": "esp32", "ota": a, "factory": a } }).to_string()).unwrap();
}

#[tokio::test]
async fn a_board_without_a_key_gets_one() {
    let fake = start_fake_version(None, true).await;
    fake.st.lock().own = Some(("b", "1"));
    fake.st.lock().badge = true;
    let (h, _d) = hub();
    let room = h.registry.ensure_area("Hall");
    let address = json!({ "host": "127.0.0.1", "port": fake.port }).as_object().cloned().unwrap();

    let mut ctx = flow_ctx(&h, "user", vec![], None);
    let (step, props, ..) = form(Esphome.flow_step(&mut ctx, "user", Some(address.clone())).await.unwrap());
    assert_eq!((step.as_str(), props["name"].is_object()), ("features", true));
    assert!(fake.st.lock().key.is_none(), "looking at a board changes nothing on it");
    let picked = json!({ "name": "Door", "entities": true, "area": room.id }).as_object().cloned().unwrap();
    let FlowResult::CreateEntry { title, data, .. } = Esphome.flow_step(&mut ctx, "features", Some(picked)).await.unwrap() else { panic!() };
    let key = fake.st.lock().key.expect("it got a key");
    assert_eq!((title.as_str(), data["name"].as_str()), ("Door", Some("Door")));
    assert_eq!(frame::parse_psk(data["encryption_key"].as_str().unwrap()).unwrap(), key);
    assert_ne!(key, [0; 32]);

    // It works with it, and shows the room.
    h.set_state("weather.home", "sunny", json!({ "temperature": -3.4 }).as_object().cloned().unwrap(), Context::new());
    let run = setup(&h, Value::Object(data)).await;
    wait_for(&h, "switch.door_relay", |s| s.state == "off").await;
    for _ in 0..100 {
        if !fake.cmds(id::EXECUTE_SERVICE).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let shown: ExecuteServiceRequest = decode(&fake.cmds(id::EXECUTE_SERVICE)[0]).unwrap();
    assert_eq!((shown.key, shown.args[0].string_.as_str(), shown.args[2].string_.as_str()), (90, "Hall", "−3°"));
    drop(run);

    // Removed and added again: Alfred still has the key.
    let mut again = flow_ctx(&h, "user", vec![], None);
    let (step, ..) = form(Esphome.flow_step(&mut again, "user", Some(address.clone())).await.unwrap());
    assert_eq!(step, "features");
    assert_eq!(again.context["connection"]["encryption_key"], json!(base64::engine::general_purpose::STANDARD.encode(key)));
    // Erased, removed and added again: a key it once had is not sent, it gets a new one.
    fake.st.lock().key = None;
    let mut fresh = flow_ctx(&h, "user", vec![], None);
    form(Esphome.flow_step(&mut fresh, "user", Some(address.clone())).await.unwrap());
    Esphome.flow_step(&mut fresh, "features", Some(Map::new())).await.unwrap();
    assert!(fake.st.lock().key.is_some_and(|k| k != key));
    // Erased and installed again while its entry is still there: asks first, then a new key
    // for the same entry.
    fake.st.lock().key = None;
    let old = base64::engine::general_purpose::STANDARD.encode(PSK);
    let entry = |port: u16| {
        let options = json!({ "host": "127.0.0.1", "port": port, "mac": "aa:bb:cc:dd:ee:ff", "encryption_key": old, "name": "Door" });
        ConfigEntry { entry_id: "e".into(), domain: "esphome".into(), title: title.clone(), options: options.as_object().cloned().unwrap(), enabled: true }
    };
    let mut erased = flow_ctx(&h, "user", vec![entry(1)], None);
    let (step, _, _, i18n) = form(Esphome.flow_step(&mut erased, "user", Some(address.clone())).await.unwrap());
    assert_eq!((step.as_str(), &i18n["description"]), ("repair", &json!("flows.esphome.repair")));
    assert!(fake.st.lock().key.is_none(), "nothing sent before the answer");
    let FlowResult::CreateEntry { data, .. } = Esphome.flow_step(&mut erased, "repair", Some(Map::new())).await.unwrap() else { panic!() };
    let given = fake.st.lock().key.unwrap();
    assert_ne!(given, PSK);
    assert_eq!(frame::parse_psk(data["encryption_key"].as_str().unwrap()).unwrap(), given);
    assert_eq!((data["port"].as_u64(), data.get("name")), (Some(u64::from(fake.port)), None));
    assert_eq!(erased.entry.as_ref().map(|e| e.entry_id.as_str()), Some("e"));
    // The board of that entry still answers with its key: this one only claims to be it.
    fake.st.lock().key = None;
    let real = start_fake_version(Some(PSK), true).await;
    let mut posing = flow_ctx(&h, "user", vec![entry(real.port)], None);
    let FlowResult::Abort { reason, i18n, .. } = Esphome.flow_step(&mut posing, "user", Some(address.clone())).await.unwrap() else { panic!() };
    assert_eq!((reason.as_str(), &i18n.unwrap()["description"]), ("already_configured", &json!("flows.esphome.impostor")));
    assert!(fake.st.lock().key.is_none());
    // A stranger's key: the usual question for it.
    fake.st.lock().key = Some([5; 32]);
    let mut other = flow_ctx(&h, "user", vec![], None);
    let (step, _, _, i18n) = form(Esphome.flow_step(&mut other, "user", Some(address)).await.unwrap());
    assert_eq!((step.as_str(), &i18n["errors"]["encryption_key"]), ("user", &json!("flows.esphome.key_needed")));
}

#[tokio::test]
async fn updates_a_board_over_wifi() {
    let fake = start_fake_version(None, true).await;
    fake.st.lock().own = Some(("b", "1"));
    fake.st.lock().key = Some(PSK);
    let (h, _d) = hub();
    let image: Vec<u8> = (0..20_000).map(|i| (i % 253) as u8).collect();
    offer(&h, "2", &image);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ota_port = l.local_addr().unwrap().port();
    let opts = json!({ "host": "127.0.0.1", "port": fake.port, "ota_port": ota_port, "name": "Door",
        "encryption_key": base64::engine::general_purpose::STANDARD.encode(PSK) });
    let _run = setup(&h, opts).await;
    let id = "update.door_firmware";
    let s = wait_for(&h, id, |s| s.state == "on").await;
    assert_eq!((&s.attributes["installed_version"], &s.attributes["latest_version"]), (&json!("1"), &json!("2")));

    let install = || async { h.call_service("update", "install", Target::entities([id]), Default::default(), Context::new()).await };
    // The new firmware works: the board comes back with it.
    install().await.unwrap();
    assert!(install().await.is_err(), "one at a time");
    let (s, _) = l.accept().await.unwrap();
    assert_eq!(ota::tests::board(s, &PSK, None).await.unwrap(), image);
    fake.st.lock().own = Some(("b", "2"));
    fake.kill_connections();
    let s = wait_for(&h, id, |s| s.state == "off").await;
    assert_eq!((&s.attributes["installed_version"], &s.attributes["in_progress"]), (&json!("2"), &json!(false)));
    assert!(h.notifications.list().is_empty());

    // The next one does not: it comes back with the old one, and the user hears of it.
    offer(&h, "3", &image);
    fake.kill_connections();
    wait_for(&h, id, |s| s.state == "on").await;
    install().await.unwrap();
    let (s, _) = l.accept().await.unwrap();
    ota::tests::board(s, &PSK, None).await.unwrap();
    fake.kill_connections();
    wait_for(&h, id, |s| s.attributes["in_progress"] == false && s.state == "on").await;
    assert_eq!(h.notifications.list().len(), 1);

    // Refused by the board: said so, nothing hangs.
    install().await.unwrap();
    let (s, _) = l.accept().await.unwrap();
    assert!(ota::tests::board(s, &PSK, Some(0x89)).await.is_err());
    wait_for(&h, id, |s| s.attributes["in_progress"] == false).await;
    assert_eq!(h.notifications.list().len(), 2);
}
