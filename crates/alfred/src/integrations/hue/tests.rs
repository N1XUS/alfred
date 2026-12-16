use super::*;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn v2_fixture() -> Value {
    json!({"errors": [], "data": [
        {"id": "aaaa-1", "id_v1": "/lights/1", "type": "light",
         "effects": {"status": "no_effect", "status_values": ["no_effect", "candle"], "effect_values": ["no_effect", "candle", "fire"]},
         "effects_v2": {"action": {"effect_values": ["no_effect", "candle", "fire", "sparkle"]}, "status": {"effect": "no_effect"}},
         "timed_effects": {"status": "no_effect", "effect_values": ["no_effect", "sunrise", "sunset"]},
         "gradient": {"points_capable": 5, "mode": "interpolated_palette", "mode_values": ["interpolated_palette", "interpolated_palette_mirrored"],
                      "points": [{"color": {"xy": {"x": 0.6, "y": 0.32}}}, {"color": {"xy": {"x": 0.17, "y": 0.6}}}]},
         "color": {"xy": {"x": 0.3, "y": 0.3}, "gamut_type": "C",
                   "gamut": {"red": {"x": 0.6915, "y": 0.3083}, "green": {"x": 0.17, "y": 0.7}, "blue": {"x": 0.1532, "y": 0.0475}}},
         "dynamics": {"speed": 0.5, "speed_valid": true}},
        {"id": "bbbb-2", "id_v1": "/lights/2", "type": "light"},
        {"id": "bad/id", "id_v1": "/lights/9"},
        {"id": "cccc-3", "type": "light"}
    ]})
}

#[test]
fn parses_light_states() {
    let l = json!({"name": "Desk", "type": "Extended color light", "state": {"on": true, "bri": 127, "ct": 250, "colormode": "ct", "xy": [0.4, 0.4], "reachable": true, "effect": "none"},
        "capabilities": {"control": {"ct": {"min": 153, "max": 500}, "colorgamuttype": "C"}}});
    let (s, a) = light_state(&l, None);
    assert_eq!(s, "on");
    assert_eq!(a["brightness"], 128);
    assert_eq!(a["color_temp_kelvin"], 4000);
    assert_eq!(a["color_mode"], "color_temp");
    assert_eq!(a["supported_color_modes"], json!(["xy", "color_temp"]));
    assert_eq!(a["min_color_temp_kelvin"], 2000);
    assert_eq!(a["effect_list"], json!(["none", "colorloop"]));
    assert_eq!(a["effect"], "none");
    assert_eq!(a["supported_features"], json!(lf::TRANSITION | lf::FLASH | lf::EFFECT));
    let mut looping = l.clone();
    looping["state"]["effect"] = json!("colorloop");
    assert_eq!(light_state(&looping, None).1["effect"], "colorloop");

    let off = json!({"name": "Plug", "type": "On/Off plug-in unit", "state": {"on": false, "reachable": true}});
    let (s, a) = light_state(&off, None);
    assert_eq!(s, "off");
    assert_eq!(a["supported_color_modes"], json!(["onoff"]));
    assert_eq!(a["supported_features"], json!(lf::FLASH));
    assert!(!a.contains_key("brightness"));
    assert!(!a.contains_key("effect_list"));
    let dim = json!({"name": "X", "type": "Dimmable light", "state": {"on": true, "bri": 10, "reachable": false}});
    let (s, a) = light_state(&dim, None);
    assert_eq!(s, "unavailable");
    assert_eq!(a["supported_features"], json!(lf::TRANSITION | lf::FLASH));
}

#[test]
fn parses_v2_and_merges_into_state() {
    let m = parse_v2_lights(&v2_fixture());
    assert_eq!(m.len(), 2);
    let v = &m["1"];
    assert_eq!(v.id, "aaaa-1");
    assert_eq!(v.effects, vec!["candle", "fire", "sparkle"]);
    assert_eq!(v.timed_effects, vec!["sunrise", "sunset"]);
    assert_eq!(v.effect, None);
    assert_eq!(v.gradient_points, Some(5));
    assert_eq!(v.gradient, vec![(0.6, 0.32), (0.17, 0.6)]);
    assert_eq!(v.gradient_mode.as_deref(), Some("interpolated_palette"));
    assert_eq!(v.gradient_modes, vec!["interpolated_palette", "interpolated_palette_mirrored"]);
    assert_eq!(v.gamut, Some([(0.6915, 0.3083), (0.17, 0.7), (0.1532, 0.0475)]));
    assert_eq!(v.dynamics_speed, Some(0.5));
    assert_eq!(m["2"], V2Light { id: "bbbb-2".into(), ..Default::default() });

    let l = json!({"name": "Strip", "type": "Extended color light", "state": {"on": true, "bri": 254, "colormode": "xy", "xy": [0.3, 0.3], "effect": "none"}});
    let mut v = v.clone();
    v.effect = Some("candle".into());
    let (_, a) = light_state(&l, Some(&v));
    assert_eq!(a["effect_list"], json!(["none", "colorloop", "candle", "fire", "sparkle", "sunrise", "sunset"]));
    assert_eq!(a["effect"], "candle");
    assert_eq!(a["gradient_points_capable"], 5);
    assert_eq!(a["gradient"].as_array().unwrap().len(), 2);
    assert!(a["gradient"][0][0].as_i64().unwrap() > 200, "first point is red: {}", a["gradient"]);
    assert!(a["gradient"][1][1].as_i64().unwrap() > 200, "second point is green: {}", a["gradient"]);
    assert_eq!(a["gradient_mode"], "interpolated_palette");
    assert_eq!(a["gradient_modes"], json!(["interpolated_palette", "interpolated_palette_mirrored"]));
    assert_eq!(a["dynamics_speed"], 0.5);
    // A gradient light showing one colour (no points): capability only.
    let mut single = v.clone();
    single.gradient.clear();
    let (_, a) = light_state(&l, Some(&single));
    assert_eq!(a["gradient_points_capable"], 5);
    assert!(!a.contains_key("gradient"));
    // White-ambiance light with v2 effects only: EFFECT without colorloop.
    let ww = json!({"name": "W", "type": "Color temperature light", "state": {"on": true, "bri": 1, "ct": 300, "colormode": "ct"}});
    let only = V2Light { id: "x".into(), effects: vec!["candle".into()], ..Default::default() };
    let (_, a) = light_state(&ww, Some(&only));
    assert_eq!(a["effect_list"], json!(["none", "candle"]));
    assert_eq!(a["supported_features"].as_u64().unwrap() & lf::EFFECT, lf::EFFECT);
}

#[test]
fn builds_commands() {
    let d = obj(json!({"brightness_pct": 100, "color_temp_kelvin": 2700, "transition": 1.5}));
    assert_eq!(command_body("turn_on", &d, None).unwrap(), json!({"on": true, "bri": 254, "ct": 370, "transitiontime": 15}));
    let d = obj(json!({"rgb_color": [255, 0, 0]}));
    let b = command_body("turn_on", &d, None).unwrap();
    assert!(b["xy"][0].as_f64().unwrap() > 0.6);
    assert_eq!(command_body("turn_off", &Map::new(), None).unwrap(), json!({"on": false}));
    assert_eq!(command_body("turn_on", &obj(json!({"flash": "short"})), None).unwrap(), json!({"on": true, "alert": "select"}));
    assert_eq!(command_body("turn_off", &obj(json!({"flash": "long"})), None).unwrap(), json!({"on": false, "alert": "lselect"}));
    assert!(command_body("turn_on", &obj(json!({"flash": "medium"})), None).is_err());
    assert!(command_body("toggle_party", &Map::new(), None).is_err());
    assert_eq!(api_error(&json!([{"error": {"type": 1, "description": "unauthorized user"}}])).as_deref(), Some("unauthorized user"));
}

#[test]
fn builds_commands_from_shared_light_cmd() {
    // Gained via LightCmd: kelvin / mireds, hs, xy and brightness steps.
    assert_eq!(command_body("turn_on", &obj(json!({"kelvin": 4000})), None).unwrap()["ct"], 250);
    assert_eq!(command_body("turn_on", &obj(json!({"color_temp": 250})), None).unwrap()["ct"], 250);
    assert_eq!(command_body("turn_on", &obj(json!({"xy_color": [0.5, 0.4]})), None).unwrap()["xy"], json!([0.5, 0.4]));
    assert!(command_body("turn_on", &obj(json!({"hs_color": [0, 100]})), None).unwrap()["xy"][0].as_f64().unwrap() > 0.6);
    assert_eq!(command_body("turn_on", &obj(json!({"brightness_step": -28})), Some(128)).unwrap()["bri"], 100);
    assert_eq!(command_body("turn_on", &obj(json!({"brightness_step_pct": -100})), Some(128)).unwrap(), json!({"on": false}));
}

#[test]
fn plans_effects() {
    let list: Vec<String> = ["none", "colorloop", "candle", "sunrise"].map(String::from).to_vec();
    let mut v = V2Light { id: "x".into(), effects: vec!["candle".into()], timed_effects: vec!["sunrise".into()], ..Default::default() };
    assert_eq!(effect_plan("colorloop", &list, Some(&v), "none").unwrap(), (Some("colorloop"), None));
    assert_eq!(effect_plan("candle", &list, Some(&v), "colorloop").unwrap(), (Some("none"), Some(json!({"effects": {"effect": "candle"}}))));
    assert_eq!(effect_plan("sunrise", &list, Some(&v), "none").unwrap(), (None, Some(json!({"timed_effects": {"effect": "sunrise"}}))));
    v.effect = Some("sunrise".into());
    assert_eq!(effect_plan("none", &list, Some(&v), "sunrise").unwrap(), (Some("none"), Some(json!({"timed_effects": {"effect": "no_effect"}}))));
    let e = effect_plan("disco", &list, Some(&v), "none").unwrap_err().to_string();
    assert!(e.contains("unknown effect 'disco'") && e.contains("none, colorloop, candle, sunrise"), "{e}");
    assert!(effect_plan("none", &[], None, "none").is_err());
    assert!(effect_plan("candle", &list, None, "none").is_err());
}

fn strip() -> V2Light {
    parse_v2_lights(&v2_fixture()).remove("1").unwrap()
}

#[test]
fn builds_gradients() {
    let v = strip();
    let b = gradient_body(Some(&json!([[255, 0, 0], [0, 0, 255]])), None, &v).unwrap();
    let pts = b["gradient"]["points"].as_array().unwrap();
    assert_eq!(pts.len(), 2);
    assert!(pts[0]["color"]["xy"]["x"].as_f64().unwrap() > 0.6);
    assert!(b["gradient"].get("mode").is_none());
    let b = gradient_body(Some(&json!([[255, 0, 0], [0, 0, 255]])), Some("interpolated_palette_mirrored"), &v).unwrap();
    assert_eq!(b["gradient"]["mode"], "interpolated_palette_mirrored");
    assert_eq!(gradient_body(None, Some("interpolated_palette"), &v).unwrap(), json!({"gradient": {"mode": "interpolated_palette"}}));
    // This light does not list random_pixelated; a light without mode_values accepts the known ones.
    let e = gradient_body(None, Some("random_pixelated"), &v).unwrap_err().to_string();
    assert!(e.contains("valid modes: interpolated_palette, interpolated_palette_mirrored"), "{e}");
    let bare = V2Light { gradient_points: Some(3), ..Default::default() };
    assert!(gradient_body(None, Some("random_pixelated"), &bare).is_ok());
    assert!(gradient_body(None, Some("sparkle"), &bare).is_err());
    assert!(gradient_body(None, None, &v).is_err());
    assert!(gradient_body(Some(&json!([[255, 0, 0]])), None, &v).is_err());
    assert!(gradient_body(Some(&json!([[1, 2, 3], [1, 2, 3], [1, 2, 3]])), None, &V2Light { gradient_points: Some(2), ..Default::default() }).is_err());
    assert!(gradient_body(Some(&json!([[256, 0, 0], [0, 0, 0]])), None, &v).is_err());
    assert!(gradient_body(Some(&json!([[0, 0], [0, 0, 0]])), None, &v).is_err());
}

/// rgb → xy (gamut-clamped, as sent) → rgb (as read back) stays close for
/// colours inside the gamut; out-of-gamut colours land on its edge.
#[test]
fn gradient_colours_round_trip() {
    let g = strip().gamut.unwrap();
    for rgb in [[80, 200, 190], [120, 40, 255], [255, 255, 255], [255, 60, 150], [90, 220, 90]] {
        let (x, y) = clamp_to_gamut(rgb_to_xy(rgb), &g);
        let back = xy_to_rgb(x, y);
        // Read-back is at full brightness: compare normalised channels.
        let norm = |c: [i64; 3]| {
            let m = *c.iter().max().unwrap() as f64;
            c.map(|v| v as f64 / m)
        };
        let (a, b) = (norm(rgb), norm(back));
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 0.12, "{rgb:?} → ({x}, {y}) → {back:?}");
        }
    }
    // Inside: unchanged. Outside: the closest point on the triangle (pure
    // red is redder than gamut C's red corner, so it lands there).
    assert_eq!(clamp_to_gamut((0.3, 0.3), &g), (0.3, 0.3));
    assert_eq!(clamp_to_gamut(rgb_to_xy([255, 0, 0]), &g), (0.6915, 0.3083));
    let (x, y) = clamp_to_gamut((0.05, 0.9), &g);
    assert!((x - 0.17).abs() < 0.02 && (y - 0.7).abs() < 0.02, "({x}, {y})");
    let (x, y) = clamp_to_gamut((0.8, 0.1), &g);
    assert!(x <= 0.6915 && y >= 0.0475, "({x}, {y})");
}

#[test]
fn parses_the_eventstream() {
    let mut p = SseParser::default();
    assert!(p.push(": hi\n\nid: 1:0\ndata: [{\"type\":\"upd").is_empty());
    let got = p.push("ate\",\"data\":[{\"id\":\"aaaa-1\",\"type\":\"light\",\"gradient\":{\"mode\":\"random_pixelated\"}},{\"id\":\"x\",\"type\":\"grouped_light\"}]}]\r\n\r\n");
    assert_eq!(got.len(), 1);
    let ups = event_light_updates(&got[0]);
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0]["id"], "aaaa-1");
    assert!(event_light_updates("[{\"type\":\"delete\",\"data\":[{\"id\":\"a\",\"type\":\"light\"}]}]").is_empty());
    assert!(event_light_updates("not json").is_empty());

    let mut v = strip();
    assert!(!v.merge_gradient(&json!({"on": {"on": true}})));
    assert!(v.merge_gradient(&ups[0]));
    assert_eq!((v.gradient_mode.as_deref(), v.gradient.len()), (Some("random_pixelated"), 2));
    assert!(v.merge_gradient(&json!({"gradient": {"points": []}})));
    assert!(v.gradient.is_empty());
}

#[test]
fn parses_scenes() {
    let groups = json!({"1": {"name": "Living room", "type": "Room", "lights": ["1", "2"]}, "2": {"name": "Upstairs", "type": "Zone", "lights": ["2"]}, "0": {"name": "All", "type": "LightSource"}});
    let scenes = json!({
        "s1": {"name": "Relax", "type": "GroupScene", "group": "1", "lights": ["1", "2"]},
        "s2": {"name": "Bright", "type": "GroupScene", "group": "2"},
        "s3": {"name": "Old", "type": "LightScene", "lights": ["1"]},
        "s4": {"name": "Tmp", "type": "GroupScene", "group": "1", "recycle": true},
        "s5": {"name": "Ghost", "type": "GroupScene", "group": "7"}
    });
    let s = parse_scenes(&groups, &scenes);
    assert_eq!(s.len(), 2);
    assert_eq!(
        (s[0].name.as_str(), s[0].group_name.as_str(), s[0].group_type, s[0].lights.clone()),
        ("Relax", "Living room", "room", vec!["1".to_owned(), "2".to_owned()])
    );
    assert_eq!((s[1].id.as_str(), s[1].group_type, s[1].lights.clone()), ("s2", "zone", vec!["2".to_owned()]));
}

// ---------------- fake bridge ----------------

mod fake {
    use axum::extract::State;
    use axum::http::{Method, Uri};
    use axum::Router;
    use parking_lot::Mutex;
    use serde_json::{json, Value};
    use std::sync::Arc;

    pub type Log = Arc<Mutex<Vec<(String, String, Value)>>>;

    #[derive(Clone)]
    struct S {
        log: Log,
        v2: bool,
        /// Payloads sent to open `/eventstream/clip/v2` connections.
        events: tokio::sync::broadcast::Sender<String>,
        /// Pairing attempts (`POST /api`): the first answers "link button not pressed".
        links: Arc<std::sync::atomic::AtomicU32>,
    }

    async fn handle(State(s): State<S>, method: Method, uri: Uri, body: String) -> axum::response::Response {
        use axum::response::IntoResponse;
        if s.v2 && uri.path() == "/eventstream/clip/v2" {
            let rx = s.events.subscribe();
            let stream = futures::stream::unfold(rx, |mut rx| async move {
                let d = rx.recv().await.ok()?;
                Some((Ok::<_, std::convert::Infallible>(format!("id: 1:0\ndata: {d}\n\n")), rx))
            });
            return ([("content-type", "text/event-stream")], axum::body::Body::from_stream(stream)).into_response();
        }
        route(s, method, uri, body).await.into_response()
    }

    async fn route(s: S, method: Method, uri: Uri, body: String) -> (axum::http::StatusCode, String) {
        let path = uri.path().to_owned();
        if method == Method::POST && path == "/api" {
            s.log.lock().push((method.to_string(), path.clone(), serde_json::from_str(&body).unwrap_or(Value::Null)));
            if s.links.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return (axum::http::StatusCode::OK, json!([{"error": {"type": 101, "address": "", "description": "link button not pressed"}}]).to_string());
            }
            return (axum::http::StatusCode::OK, json!([{"success": {"username": "user1"}}]).to_string());
        }
        if method == Method::PUT {
            s.log.lock().push((method.to_string(), path.clone(), serde_json::from_str(&body).unwrap_or(Value::Null)));
            if path.starts_with("/clip/v2/") {
                return (axum::http::StatusCode::OK, json!({"data": [{"rid": "x"}], "errors": []}).to_string());
            }
            return (axum::http::StatusCode::OK, json!([{"success": {}}]).to_string());
        }
        let v = match path.as_str() {
            "/api/user1/lights" => json!({
                "1": {"name": "Strip", "type": "Extended color light", "uniqueid": "00:17:88:01:aa", "modelid": "LCX004",
                      "state": {"on": true, "bri": 200, "colormode": "xy", "xy": [0.3, 0.3], "effect": "none", "reachable": true},
                      "capabilities": {"control": {"colorgamuttype": "C", "ct": {"min": 153, "max": 500}}}},
                "2": {"name": "Bulb", "type": "Dimmable light", "uniqueid": "00:17:88:01:bb", "state": {"on": false, "bri": 10, "reachable": true}}
            }),
            "/api/user1/groups" => json!({"1": {"name": "Living room", "type": "Room", "lights": ["1", "2"]}}),
            "/api/user1/scenes" => json!({"abc123": {"name": "Relax", "type": "GroupScene", "group": "1", "lights": ["1", "2"]}}),
            "/clip/v2/resource/light" if s.v2 => super::v2_fixture(),
            "/api/user1/config" => {
                json!({"name": "Hue Bridge", "modelid": "BSB002", "bridgeid": "001788FFFE000001", "swversion": "1967054020", "apiversion": "1.67.0", "zigbeechannel": 25, "whitelist": {"user1": {"name": "alfred#hub"}}})
            }
            p if p.starts_with("/api/") && p.ends_with("/lights") => json!([{"error": {"type": 1, "address": "/lights", "description": "unauthorized user"}}]),
            _ => return (axum::http::StatusCode::NOT_FOUND, "{}".into()),
        };
        (axum::http::StatusCode::OK, v.to_string())
    }

    /// Returns (addr, request log).
    pub async fn start(v2: bool) -> (std::net::SocketAddr, Log) {
        let (addr, log, _) = start_with_events(v2).await;
        (addr, log)
    }

    /// Also returns the eventstream sender.
    pub async fn start_with_events(v2: bool) -> (std::net::SocketAddr, Log, tokio::sync::broadcast::Sender<String>) {
        let log: Log = Arc::default();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let app = Router::new().fallback(handle).with_state(S { log: log.clone(), v2, events: events.clone(), links: Arc::default() });
        let addr = crate::testkit::serve(app).await;
        (addr, log, events)
    }
}

/// Setup flow: address, link button (first press missed), entry created
/// with the username the bridge handed out; a second flow for the same
/// bridge aborts.
#[tokio::test]
async fn setup_flow_pairs_with_the_link_button() {
    use crate::flows::{FlowManager, FlowResult, StepInput};
    let (addr, log) = fake::start(false).await;
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let im = crate::integrations::IntegrationManager::new(hub.clone());
    let fm = FlowManager::new(im.clone(), crate::plugins::PluginManager::new(hub.clone()));
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };

    let v = fm.start("hue", "discovery", obj(json!({"host": addr.to_string()}))).await.unwrap();
    let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!((step_id.as_str(), &schema["properties"]["host"]["default"]), ("user", &json!(addr.to_string())), "discovered host pre-filled");
    let bad = fm.step(&v.flow_id, input(json!({"host": "a/b"}))).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors.contains_key("host")), "{bad:?}");

    let link = fm.step(&v.flow_id, input(json!({"host": addr.to_string()}))).await.unwrap();
    assert!(matches!(&link.result, FlowResult::Form { step_id, .. } if step_id == "link"), "{link:?}");
    let missed = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    let FlowResult::Form { step_id, errors, .. } = &missed.result else { panic!("{missed:?}") };
    assert_eq!(step_id, "link");
    assert!(errors["base"].as_str().unwrap().contains("not pressed"));

    let done = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    assert!(matches!(&done.result, FlowResult::CreateEntry { .. }), "{done:?}");
    let entry = done.entry.unwrap();
    assert_eq!((entry.entry.domain.as_str(), entry.entry.options["username"].as_str()), ("hue", Some("user1")));
    assert_eq!(entry.entry.options["host"], json!(addr.to_string()));
    assert_eq!(log.lock().iter().filter(|(m, p, b)| m == "POST" && p == "/api" && b["devicetype"] == "alfred#hub").count(), 2);
    assert!(fm.get(&v.flow_id).await.is_err(), "finished flows are gone");

    let again = fm.start("hue", "user", Map::new()).await.unwrap();
    let dup = fm.step(&again.flow_id, input(json!({"host": addr.to_string()}))).await.unwrap();
    assert!(matches!(&dup.result, FlowResult::Abort { reason, .. } if reason == "already_configured"), "{dup:?}");
}

/// Reauth (the bridge forgot the key → link button again) and reconfigure
/// (new address; a bridge that does not know the key → link button) keep
/// the entry id and its entities.
#[tokio::test]
async fn reauth_and_reconfigure_keep_the_entry() {
    use crate::flows::{FlowManager, FlowResult, StepInput};
    let (addr, _log) = fake::start(false).await;
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let im = crate::integrations::IntegrationManager::new(hub.clone());
    let fm = FlowManager::new(im.clone(), crate::plugins::PluginManager::new(hub.clone()));
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };
    assert_eq!(fm.capabilities("hue"), json!({"reauth": true, "reconfigure": true, "options": false}));

    // The bridge does not know this key: setup waits for the user.
    let opts = obj(json!({"host": addr.to_string(), "username": "forgotten", "_test_v2_base": format!("http://{addr}/clip/v2")}));
    assert!(im.create_entry_with_id("e1", "hue", "Hue", opts).await.is_err());
    assert_eq!(im.entry_status(&im.entry("e1").unwrap()).state, "reauth_required");

    let v = fm.start_entry("e1", "reauth", None).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Form { step_id, description: Some(d), .. } if step_id == "link" && d.contains("no longer accepts")), "{v:?}");
    let missed = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    assert!(matches!(&missed.result, FlowResult::Form { errors, .. } if errors.contains_key("base")), "{missed:?}");
    let done = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    let st = done.entry.unwrap_or_else(|| panic!("{:?}", done.result));
    assert_eq!((st.entry.entry_id.as_str(), st.state, st.entry.title.as_str()), ("e1", "loaded", "Hue"));
    assert_eq!(st.entry.options["username"], "user1");
    assert_eq!(im.entries().len(), 1, "no second entry");
    let strip = hub.registry.entity("light.strip").expect("entities created on reload");

    // Reconfigure: unreachable → field error; a second bridge that knows the key → address updated.
    let v = fm.start_entry("e1", "reconfigure", None).await.unwrap();
    let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!((step_id.as_str(), &schema["properties"]["host"]["default"]), ("reconfigure", &json!(addr.to_string())));
    let bad = fm.step(&v.flow_id, input(json!({"host": "127.0.0.1:1"}))).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors["host"].as_str().unwrap().contains("no Hue bridge")), "{bad:?}");
    let (addr2, _log2) = fake::start(false).await;
    let moved = fm.step(&v.flow_id, input(json!({"host": addr2.to_string()}))).await.unwrap();
    let st = moved.entry.unwrap_or_else(|| panic!("{:?}", moved.result));
    assert_eq!((st.entry.entry_id.as_str(), st.state), ("e1", "loaded"));
    assert_eq!((st.entry.options["host"].as_str(), st.entry.options["username"].as_str()), (Some(addr2.to_string().as_str()), Some("user1")));
    assert_eq!(hub.registry.entity("light.strip").unwrap().unique_id, strip.unique_id, "same entity");
    assert!(fm.start_entry("e1", "options", None).await.unwrap_err().to_string().contains("no options flow"));

    // Diagnostics: bridge identity; the key never shows.
    let diag = im.diagnostics("e1").await.unwrap();
    assert_eq!(diag["data"]["bridge"]["bridgeid"], "001788FFFE000001", "{diag}");
    assert_eq!(diag["data"]["bridge"]["key_accepted"], true);
    assert_eq!(diag["entry"]["options"]["username"], crate::api::REDACTED);
    assert!(diag["entities"].as_array().unwrap().iter().any(|e| e["entity_id"] == "light.strip"));
    assert!(!diag["devices"].as_array().unwrap().is_empty());
    assert!(!diag.to_string().contains("user1\""), "{diag}");
}

async fn setup_hub(v2: bool) -> (Arc<Hub>, fake::Log, tempfile::TempDir) {
    let (hub, log, _, d) = setup_hub_events(v2).await;
    (hub, log, d)
}

async fn setup_hub_events(v2: bool) -> (Arc<Hub>, fake::Log, tokio::sync::broadcast::Sender<String>, tempfile::TempDir) {
    let (addr, log, events) = fake::start_with_events(v2).await;
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let entry = super::super::ConfigEntry {
        entry_id: "e1".into(),
        domain: "hue".into(),
        title: "Hue".into(),
        options: obj(json!({"host": addr.to_string(), "username": "user1", "_test_v2_base": format!("http://{addr}/clip/v2")})),
        enabled: true,
    };
    let mut ctx = SetupCtx::new(hub.clone(), entry);
    Hue.setup(&mut ctx).await.unwrap();
    (hub, log, events, d)
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, data: Value) -> Result<()> {
    hub.call_service(domain, service, crate::core::Target::default(), obj(data), Context::new()).await.map(|_| ())
}

fn last(log: &fake::Log) -> (String, Value) {
    let l = log.lock();
    let (_, p, b) = l.last().cloned().unwrap();
    (p, b)
}

#[tokio::test]
async fn fake_bridge_v1_and_v2() {
    let (hub, log, _d) = setup_hub(true).await;
    let s = hub.states.get("light.strip").unwrap();
    assert_eq!(s.state, "on");
    assert_eq!(s.attributes["effect_list"], json!(["none", "colorloop", "candle", "fire", "sparkle", "sunrise", "sunset"]));
    assert_eq!(s.attributes["effect"], "none");
    assert_eq!(s.attributes["supported_features"], json!(lf::TRANSITION | lf::FLASH | lf::EFFECT));
    assert_eq!(s.attributes["gradient_points_capable"], 5);
    let bulb = hub.states.get("light.bulb").unwrap();
    assert_eq!(bulb.attributes["supported_features"], json!(lf::TRANSITION | lf::FLASH));
    assert!(!bulb.attributes.contains_key("effect_list"));

    call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "colorloop"})).await.unwrap();
    assert_eq!(last(&log), ("/api/user1/lights/1/state".into(), json!({"on": true, "effect": "colorloop"})));
    assert_eq!(hub.states.get("light.strip").unwrap().attributes["effect"], "colorloop");

    call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "candle"})).await.unwrap();
    {
        let l = log.lock();
        let n = l.len();
        assert_eq!((l[n - 2].1.as_str(), &l[n - 2].2), ("/api/user1/lights/1/state", &json!({"on": true, "effect": "none"})));
    }
    assert_eq!(last(&log), ("/clip/v2/resource/light/aaaa-1".into(), json!({"effects": {"effect": "candle"}})));
    assert_eq!(hub.states.get("light.strip").unwrap().attributes["effect"], "candle");

    call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "flash": "long", "rgb_color": [0, 0, 255]})).await.unwrap();
    let (p, b) = last(&log);
    assert_eq!((p.as_str(), &b["alert"], &b["on"]), ("/api/user1/lights/1/state", &json!("lselect"), &json!(true)));
    let a = hub.states.get("light.strip").unwrap().attributes;
    assert_eq!(a["color_mode"], "xy");
    assert_eq!(a["rgb_color"][2], 255);

    let n = log.lock().len();
    let e = call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "disco"})).await.unwrap_err().to_string();
    assert!(e.contains("unknown effect 'disco'") && e.contains("candle"), "{e}");
    let e = call(&hub, "light", "turn_on", json!({"entity_id": "light.bulb", "effect": "colorloop"})).await.unwrap_err().to_string();
    assert!(e.contains("does not support effects"), "{e}");
    assert_eq!(log.lock().len(), n, "invalid effects must not hit the bridge");

    // Scenes
    let sc = hub.states.get("scene.living_room_relax").unwrap();
    assert_eq!(sc.state, "unknown");
    assert_eq!(sc.attributes["friendly_name"], "Living room Relax");
    assert_eq!(sc.attributes["hue_group"], "Living room");
    assert_eq!(sc.attributes["hue_scene_id"], "abc123");
    assert_eq!(sc.attributes["hue_type"], "room");
    let mut members: Vec<String> = serde_json::from_value(sc.attributes["entity_id"].clone()).unwrap();
    members.sort();
    assert_eq!(members, vec!["light.bulb", "light.strip"]);
    call(&hub, "scene", "turn_on", json!({"entity_id": "scene.living_room_relax", "transition": 2})).await.unwrap();
    assert_eq!(last(&log), ("/api/user1/groups/1/action".into(), json!({"scene": "abc123", "transitiontime": 20})));
    assert!(chrono::DateTime::parse_from_rfc3339(&hub.states.get("scene.living_room_relax").unwrap().state).is_ok());

    // Gradient
    call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[255, 0, 0], [0, 255, 0], [0, 0, 255]]})).await.unwrap();
    let (p, b) = last(&log);
    assert_eq!(p, "/clip/v2/resource/light/aaaa-1");
    assert_eq!(b["gradient"]["points"].as_array().unwrap().len(), 3);
    assert!(b["gradient"]["points"][0]["color"]["xy"]["x"].is_f64());
    let e = call(&hub, "hue", "set_gradient", json!({"entity_id": "light.bulb", "colors": [[1, 2, 3], [4, 5, 6]]})).await.unwrap_err().to_string();
    assert!(e.contains("not found in Hue API v2") || e.contains("not gradient capable"), "{e}");
    assert!(call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[1, 2, 3]]})).await.is_err());
}

/// Read-back at setup, set_gradient with a mode (body + optimistic
/// attributes), then an eventstream update changes the attributes at once.
#[tokio::test]
async fn gradient_read_back_set_and_eventstream() {
    let (hub, log, events, _d) = setup_hub_events(true).await;
    let a = hub.states.get("light.strip").unwrap().attributes;
    assert_eq!(a["gradient"].as_array().unwrap().len(), 2);
    assert_eq!(a["gradient_mode"], "interpolated_palette");
    assert!(!hub.states.get("light.bulb").unwrap().attributes.contains_key("gradient"));

    call(
        &hub,
        "hue",
        "set_gradient",
        json!({"entity_id": "light.strip", "colors": [[255, 0, 0], [255, 160, 0], [0, 0, 255]], "mode": "interpolated_palette_mirrored"}),
    )
    .await
    .unwrap();
    let (p, b) = last(&log);
    assert_eq!(p, "/clip/v2/resource/light/aaaa-1");
    assert_eq!(b["gradient"]["mode"], "interpolated_palette_mirrored");
    assert_eq!(b["gradient"]["points"].as_array().unwrap().len(), 3);
    let a = hub.states.get("light.strip").unwrap().attributes;
    assert_eq!(a["gradient_mode"], "interpolated_palette_mirrored");
    let g = a["gradient"].as_array().unwrap();
    assert_eq!(g.len(), 3);
    assert!(g[0][0].as_i64().unwrap() > 200 && g[2][2].as_i64().unwrap() > 200, "{g:?}");
    // Mode alone.
    call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "mode": "interpolated_palette"})).await.unwrap();
    assert_eq!(last(&log).1, json!({"gradient": {"mode": "interpolated_palette"}}));
    let e = call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "mode": "disco"})).await.unwrap_err().to_string();
    assert!(e.contains("unknown gradient mode"), "{e}");

    // Eventstream: wait for the hub to connect, then push an update.
    for _ in 0..100 {
        if events.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(events.receiver_count() > 0, "hub opened the eventstream");
    let upd = json!([{"type": "update", "id": "e1", "data": [{"id": "aaaa-1", "id_v1": "/lights/1", "type": "light",
        "gradient": {"mode": "interpolated_palette", "points": [{"color": {"xy": {"x": 0.17, "y": 0.6}}}, {"color": {"xy": {"x": 0.16, "y": 0.06}}}]}}]}]);
    events.send(upd.to_string()).unwrap();
    let mut ok = false;
    for _ in 0..100 {
        let a = hub.states.get("light.strip").unwrap().attributes;
        if a["gradient_mode"] == "interpolated_palette" && a["gradient"].as_array().is_some_and(|g| g.len() == 2) {
            assert!(a["gradient"][0][1].as_i64().unwrap() > 200 && a["gradient"][1][2].as_i64().unwrap() > 200, "{}", a["gradient"]);
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ok, "eventstream update applied");
}

/// A scene captures the strip's gradient (+ mode) and replays it with
/// hue.set_gradient after light.turn_on; on a plain light the field is ignored.
#[tokio::test]
async fn scene_captures_and_replays_gradients() {
    let (hub, log, _d) = setup_hub(true).await;
    let eng = crate::automation::engine::Engine::new(hub.clone());
    let sc = eng.snapshot_scene("mood", "Mood", &["light.strip".into(), "light.bulb".into()]).unwrap();
    let strip = &sc.entities["light.strip"];
    assert_eq!(strip["gradient"].as_array().unwrap().len(), 2);
    assert_eq!(strip["gradient_mode"], "interpolated_palette");
    assert!(sc.entities["light.bulb"].get("gradient").is_none());

    let ents: Map<String, Value> = serde_json::from_value(json!({
        "light.strip": {"state": "on", "brightness": 128, "rgb_color": [1, 2, 3], "gradient": [[255, 0, 0], [0, 0, 255], [0, 255, 0]], "gradient_mode": "interpolated_palette_mirrored"},
        "light.bulb": {"state": "on", "brightness": 100, "gradient": [[255, 0, 0], [0, 0, 255]]}
    }))
    .unwrap();
    let n = log.lock().len();
    crate::automation::engine::apply_scene_states(&hub, &ents, Context::new()).await;
    let l: Vec<(String, Value)> = log.lock()[n..].iter().map(|(_, p, b)| (p.clone(), b.clone())).collect();
    let strip_v1 = l.iter().position(|(p, _)| p == "/api/user1/lights/1/state").expect("strip turned on");
    assert_eq!(l[strip_v1].1, json!({"on": true, "bri": 127}), "single colour dropped when a gradient follows");
    let grad = l.iter().position(|(p, _)| p == "/clip/v2/resource/light/aaaa-1").expect("gradient sent");
    assert!(grad > strip_v1, "gradient after turn_on");
    assert_eq!(l[grad].1["gradient"]["points"].as_array().unwrap().len(), 3);
    assert_eq!(l[grad].1["gradient"]["mode"], "interpolated_palette_mirrored");
    let bulb = l.iter().find(|(p, _)| p == "/api/user1/lights/2/state").expect("bulb turned on");
    assert_eq!(bulb.1["on"], true);
    assert_eq!(l.iter().filter(|(p, _)| p.starts_with("/clip/v2/")).count(), 1, "no gradient for the plain bulb");
}

#[tokio::test]
async fn fake_bridge_v1_only() {
    let (hub, log, _d) = setup_hub(false).await;
    let a = hub.states.get("light.strip").unwrap().attributes;
    assert_eq!(a["effect_list"], json!(["none", "colorloop"]));
    assert!(!a.contains_key("gradient_points_capable"));
    let e = call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "candle"})).await.unwrap_err().to_string();
    assert!(e.contains("valid effects: none, colorloop"), "{e}");
    let e = call(&hub, "hue", "set_gradient", json!({"entity_id": "light.strip", "colors": [[1, 2, 3], [4, 5, 6]]})).await.unwrap_err().to_string();
    assert!(e.contains("API v2"), "{e}");
    call(&hub, "light", "turn_on", json!({"entity_id": "light.strip", "effect": "none", "transition": 0.5})).await.unwrap();
    assert_eq!(last(&log), ("/api/user1/lights/1/state".into(), json!({"on": true, "effect": "none", "transitiontime": 5})));
}
