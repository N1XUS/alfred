use super::*;
use crate::integrations::light::color::{hs_to_rgb, rgb_to_hs, rgb_to_xy, xy_to_rgb};
use crate::testkit::hub;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[test]
fn expands_abbreviations_and_base_topic() {
    let raw = obj(json!({
        "~": "zigbee2mqtt/lamp",
        "name": "Lamp",
        "uniq_id": "0x1234_light",
        "stat_t": "~",
        "cmd_t": "~/set",
        "avty": [{"t": "zigbee2mqtt/bridge/state", "pl_avail": "up"}],
        "dev": {"ids": ["0x1234"], "mf": "IKEA", "mdl": "LED1545G12", "sw": "1.2", "name": "Lamp"},
        "unit_of_meas": "°C",
        "json_attr_t": "~/attrs"
    }));
    let c = expand_config(&raw);
    assert_eq!(c["state_topic"], "zigbee2mqtt/lamp");
    assert_eq!(c["command_topic"], "zigbee2mqtt/lamp/set");
    assert_eq!(c["json_attributes_topic"], "zigbee2mqtt/lamp/attrs");
    assert_eq!(c["unique_id"], "0x1234_light");
    assert_eq!(c["unit_of_measurement"], "°C");
    assert!(!c.contains_key("~") && !c.contains_key("stat_t"));
    assert_eq!(c["device"]["manufacturer"], "IKEA");
    assert_eq!(c["device"]["identifiers"], json!(["0x1234"]));
    assert_eq!(c["device"]["sw_version"], "1.2");
    assert_eq!(c["availability"][0]["topic"], "zigbee2mqtt/bridge/state");
    assert_eq!(c["availability"][0]["payload_available"], "up");
    // trailing ~
    let c2 = expand_config(&obj(json!({"~": "base", "stat_t": "pre/~"})));
    assert_eq!(c2["state_topic"], "pre/base");
}

#[test]
fn parses_discovery_topics() {
    assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/light/node1/lamp/config"), Some(("light".into(), Some("node1".into()), "lamp".into())));
    assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/sensor/temp/config"), Some(("sensor".into(), None, "temp".into())));
    assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/sensor/temp/state"), None);
    assert_eq!(parse_discovery_topic("homeassistant", "other/sensor/temp/config"), None);
    assert_eq!(parse_discovery_topic("homeassistant", "homeassistant/a/b/c/d/config"), None);
}

#[test]
fn wildcard_matching() {
    assert!(topic_matches("a/b/c", "a/b/c"));
    assert!(topic_matches("a/+/c", "a/x/c"));
    assert!(!topic_matches("a/+/c", "a/x/y/c"));
    assert!(topic_matches("a/#", "a/x/y/c"));
    assert!(topic_matches("a/#", "a"));
    assert!(topic_matches("#", "anything/at/all"));
    assert!(!topic_matches("#", "$SYS/broker"));
    assert!(!topic_matches("+/x", "$SYS/x"));
    assert!(topic_matches("+/+", "a/b"));
    assert!(!topic_matches("+/+", "a/b/c"));
    assert!(!topic_matches("a/b", "a/b/c"));
    assert!(!topic_matches("a/b/c", "a/b"));
    assert!(topic_matches("zigbee2mqtt/+/action", "zigbee2mqtt/button/action"));
}

#[test]
fn friendly_name_and_device() {
    let d = Disc::new("sensor", None, "x", &obj(json!({"name": "Temperature", "stat_t": "t", "dev": {"ids": "ABC 1", "name": "Kitchen Sensor"}}))).unwrap();
    assert_eq!(d.friendly_name(), "Kitchen Sensor Temperature");
    assert_eq!(d.device_key().as_deref(), Some("mqtt_abc_1"));
    let d = Disc::new("sensor", None, "x", &obj(json!({"name": null, "stat_t": "t", "dev": {"ids": ["p"], "name": "Plug"}}))).unwrap();
    assert_eq!(d.friendly_name(), "Plug");
    assert!(Disc::new("tag", None, "x", &obj(json!({"stat_t": "t"}))).is_err());
    assert!(Disc::new("sensor", None, "x", &obj(json!({}))).is_err());
}

#[tokio::test]
async fn sensor_value_template() {
    let (h, _d) = hub();
    let d = Disc::new(
        "sensor",
        None,
        "t",
        &obj(json!({"name": "Temp", "stat_t": "s/t", "val_tpl": "{{ value_json.temperature | round(1) }}", "unit_of_meas": "°C", "dev_cla": "temperature"})),
    )
    .unwrap();
    let mut rt = Rt::default();
    assert!(d.apply_message(&h, "state_topic", r#"{"temperature": 21.46, "humidity": 50}"#, &mut rt).unwrap());
    let (st, a) = d.hub_state(&rt, true);
    assert_eq!(st, "21.5");
    assert_eq!(a["unit_of_measurement"], "°C");
    assert_eq!(a["device_class"], "temperature");
    // not connected → unavailable
    assert_eq!(d.hub_state(&rt, false).0, "unavailable");
    // plain value without template
    let d2 = Disc::new("sensor", None, "p", &obj(json!({"stat_t": "s/p"}))).unwrap();
    d2.apply_message(&h, "state_topic", "42", &mut rt).unwrap();
    assert_eq!(rt.state.as_deref(), Some("42"));
    // invalid json in template → error, state untouched
    assert!(d.apply_message(&h, "state_topic", "garbage", &mut rt).is_err());
    assert_eq!(rt.state.as_deref(), Some("42"));
}

/// Whoever can publish to the broker writes these templates: they see the message only.
#[tokio::test]
async fn device_templates_cannot_read_the_home() {
    let (h, _d) = hub();
    h.set_state("camera.front", "idle", obj(json!({"access_token": "t0ken"})), crate::core::Context::new());
    let leaks = [
        "{{ state_attr('camera.front', 'access_token') }}",
        "{{ states('camera.front') }}",
        "{{ states.camera.front.attributes.access_token }}",
        "{% for s in states.camera %}{{ s.entity_id }}{% endfor %}",
        "{{ expand('camera.front') }}",
        "{{ is_state('camera.front', 'idle') }}",
    ];
    for t in leaks {
        let d = Disc::new("sensor", None, "t", &obj(json!({"stat_t": "s/t", "val_tpl": t, "cmd_tpl": t}))).unwrap();
        let mut rt = Rt::default();
        let _ = d.apply_message(&h, "state_topic", "1", &mut rt);
        let st = rt.state.unwrap_or_default();
        let sent = d.cmd_template(&h, "command_template", json!(1)).unwrap_or_default();
        for out in [st, sent] {
            assert!(!out.contains("t0ken") && !out.contains("idle") && !out.contains("camera") && !out.eq_ignore_ascii_case("true"), "{t}: {out}");
        }
    }
    // The time is no secret.
    assert!(render_value(&h, "{{ now().year > 2000 }} {{ value }}", "x").unwrap().to_lowercase().starts_with("true x"));
}

/// A picture address given by a device would be fetched by everyone who looks at it.
#[tokio::test]
async fn device_pictures_stay_on_the_hub() {
    let (h, _d) = hub();
    for (pic, kept) in [("https://attacker.example/x.png", false), ("//attacker.example/x", false), ("/\\attacker.example/x", false), ("/local/a.png", true)] {
        let d = Disc::new("sensor", None, "t", &obj(json!({"stat_t": "s/t", "json_attr_t": "s/a"}))).unwrap();
        let mut rt = Rt::default();
        d.apply_message(&h, "json_attributes_topic", &json!({ "entity_picture": pic, "a": 1 }).to_string(), &mut rt).unwrap();
        let (_, a) = d.hub_state(&rt, true);
        assert_eq!((a.contains_key("entity_picture"), a["a"].as_i64()), (kept, Some(1)), "{pic}");
        let d = Disc::new("sensor", None, "t", &obj(json!({"stat_t": "s/t", "ent_pic": pic}))).unwrap();
        assert_eq!(d.hub_state(&Rt::default(), true).1.contains_key("entity_picture"), kept, "{pic}");
    }
}

#[tokio::test]
async fn json_light_state_and_commands() {
    let (h, _d) = hub();
    let d = Disc::new(
        "light",
        None,
        "lamp",
        &obj(json!({"schema": "json", "name": "Lamp", "stat_t": "z2m/lamp", "cmd_t": "z2m/lamp/set", "brightness": true, "bri_scl": 254, "sup_clrm": ["xy", "color_temp"], "min_mirs": 153, "max_mirs": 500})),
    )
    .unwrap();
    assert!(!d.optimistic());
    let mut rt = Rt::default();
    d.apply_message(&h, "state_topic", r#"{"state":"ON","brightness":127,"color_mode":"color_temp","color_temp":250,"linkquality":80}"#, &mut rt).unwrap();
    let (st, a) = d.hub_state(&rt, true);
    assert_eq!(st, "on");
    assert_eq!(a["brightness"], 128);
    assert_eq!(a["color_temp_kelvin"], 4000);
    assert_eq!(a["color_mode"], "color_temp");
    assert_eq!(a["supported_color_modes"], json!(["xy", "color_temp"]));
    assert_eq!(a["min_color_temp_kelvin"], 2000);
    assert_eq!(a["max_color_temp_kelvin"], 6536);
    assert!(!a.contains_key("linkquality"));
    // xy color
    d.apply_message(&h, "state_topic", r#"{"state":"ON","color_mode":"xy","color":{"x":0.7006,"y":0.2993}}"#, &mut rt).unwrap();
    assert_eq!(rt.attrs["color_mode"], "xy");
    let rgb = rt.attrs["rgb_color"].as_array().unwrap().clone();
    assert!(rgb[0].as_i64().unwrap() > 200 && rgb[1].as_i64().unwrap() < 60, "{rgb:?}");
    // off: brightness hidden
    d.apply_message(&h, "state_topic", r#"{"state":"OFF"}"#, &mut rt).unwrap();
    let (st, a) = d.hub_state(&rt, true);
    assert_eq!(st, "off");
    assert!(!a.contains_key("brightness"));
    // command
    let mut data = Map::new();
    data.insert("brightness_pct".into(), json!(100));
    data.insert("rgb_color".into(), json!([255, 0, 0]));
    let (msgs, opt) = d.build_commands(&h, "turn_on", &data, &rt).unwrap();
    assert!(opt.is_none());
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].0, "z2m/lamp/set");
    let p: Value = serde_json::from_str(&msgs[0].1).unwrap();
    assert_eq!(p["state"], "ON");
    assert_eq!(p["brightness"], 254);
    assert!(p["color"]["x"].as_f64().unwrap() > 0.6);
    let (msgs, _) = d.build_commands(&h, "turn_off", &Map::new(), &rt).unwrap();
    assert_eq!(msgs[0].1, r#"{"state":"OFF"}"#);
}

#[tokio::test]
async fn default_light_and_switch() {
    let (h, _d) = hub();
    let d = Disc::new(
        "light",
        None,
        "l",
        &obj(json!({"cmd_t": "l/set", "stat_t": "l/state", "bri_cmd_t": "l/bri/set", "bri_stat_t": "l/bri", "bri_scl": 100, "pl_on": "1", "pl_off": "0"})),
    )
    .unwrap();
    let mut rt = Rt::default();
    d.apply_message(&h, "state_topic", "1", &mut rt).unwrap();
    d.apply_message(&h, "brightness_state_topic", "50", &mut rt).unwrap();
    assert_eq!(rt.state.as_deref(), Some("on"));
    assert_eq!(rt.attrs["brightness"], 128);
    assert!(d.apply_message(&h, "state_topic", "weird", &mut rt).is_err());
    let mut data = Map::new();
    data.insert("brightness".into(), json!(255));
    let (msgs, _) = d.build_commands(&h, "turn_on", &data, &rt).unwrap();
    assert_eq!(msgs, vec![("l/bri/set".to_owned(), "100".to_owned()), ("l/set".to_owned(), "1".to_owned())]);

    // optimistic switch (no state topic)
    let s = Disc::new("switch", None, "s", &obj(json!({"cmd_t": "s/set"}))).unwrap();
    let (msgs, opt) = s.build_commands(&h, "turn_on", &Map::new(), &Rt::default()).unwrap();
    assert_eq!(msgs, vec![("s/set".to_owned(), "ON".to_owned())]);
    assert_eq!(opt.unwrap().state.as_deref(), Some("on"));
}

#[tokio::test]
async fn light_commands_shared_parser() {
    // Gained via LightCmd: brightness steps, kelvin / color_temp mireds and
    // hs / xy colours on the default schema.
    let (h, _d) = hub();
    let d = Disc::new(
        "light",
        None,
        "l",
        &obj(json!({"cmd_t": "l/set", "bri_cmd_t": "l/bri/set", "bri_scl": 100, "clr_temp_cmd_t": "l/ct/set", "hs_cmd_t": "l/hs/set"})),
    )
    .unwrap();
    let mut rt = Rt { state: Some("on".into()), ..Default::default() };
    rt.attrs.insert("brightness".into(), json!(128));
    let (msgs, _) = d.build_commands(&h, "turn_on", &data(json!({"brightness_step_pct": 10})), &rt).unwrap();
    assert_eq!(msgs[0], ("l/bri/set".to_owned(), "60".to_owned()));
    let (msgs, _) = d.build_commands(&h, "turn_on", &data(json!({"kelvin": 4000})), &rt).unwrap();
    assert_eq!(msgs[0], ("l/ct/set".to_owned(), "250".to_owned()));
    let (msgs, opt) = d.build_commands(&h, "turn_on", &data(json!({"hs_color": [120, 50]})), &rt).unwrap();
    assert_eq!(msgs[0], ("l/hs/set".to_owned(), "120,50".to_owned()));
    let opt = opt.unwrap();
    assert_eq!((opt.attrs["color_mode"].clone(), opt.attrs["hs_color"].clone()), (json!("hs"), json!([120.0, 50.0])));
    let j = Disc::new("light", None, "j", &obj(json!({"schema": "json", "cmd_t": "j/set", "sup_clrm": ["color_temp"]}))).unwrap();
    let p: Value = serde_json::from_str(&j.build_commands(&h, "turn_on", &data(json!({"color_temp": 250})), &Rt::default()).unwrap().0[0].1).unwrap();
    assert_eq!(p["color_temp"], 250);
}

#[tokio::test]
async fn availability_modes() {
    let (h, _d) = hub();
    let d = Disc::new(
        "binary_sensor",
        None,
        "b",
        &obj(json!({"stat_t": "b/s", "avty": [{"t": "a1"}, {"t": "a2", "pl_avail": "1", "pl_not_avail": "0"}], "avty_mode": "all"})),
    )
    .unwrap();
    let mut rt = Rt::default();
    d.apply_message(&h, "state_topic", "ON", &mut rt).unwrap();
    assert_eq!(d.hub_state(&rt, true).0, "unavailable");
    d.apply_availability(&h, 0, "online", &mut rt);
    assert_eq!(d.hub_state(&rt, true).0, "unavailable");
    d.apply_availability(&h, 1, "1", &mut rt);
    assert_eq!(d.hub_state(&rt, true).0, "on");
    d.apply_availability(&h, 1, "0", &mut rt);
    assert_eq!(d.hub_state(&rt, true).0, "unavailable");
}

#[tokio::test]
async fn cover_fan_number() {
    let (h, _d) = hub();
    let c = Disc::new("cover", None, "c", &obj(json!({"cmd_t": "c/set", "pos_t": "c/pos", "set_pos_t": "c/pos/set"}))).unwrap();
    let mut rt = Rt::default();
    c.apply_message(&h, "position_topic", "40", &mut rt).unwrap();
    assert_eq!(rt.state.as_deref(), Some("open"));
    assert_eq!(rt.attrs["current_position"], 40);
    let mut data = Map::new();
    data.insert("position".into(), json!(0));
    let (msgs, _) = c.build_commands(&h, "set_cover_position", &data, &rt).unwrap();
    assert_eq!(msgs, vec![("c/pos/set".to_owned(), "0".to_owned())]);

    let f = Disc::new(
        "fan",
        None,
        "f",
        &obj(json!({"cmd_t": "f/set", "stat_t": "f/s", "pct_stat_t": "f/p", "pct_cmd_t": "f/p/set", "spd_rng_min": 1, "spd_rng_max": 4})),
    )
    .unwrap();
    f.apply_message(&h, "percentage_state_topic", "2", &mut rt).unwrap();
    assert_eq!(rt.attrs["percentage"], 50);

    let n = Disc::new("number", None, "n", &obj(json!({"cmd_t": "n/set", "stat_t": "n/s", "min": 0, "max": 10, "cmd_tpl": "{\"v\": {{ value }}}"}))).unwrap();
    let mut d2 = Map::new();
    d2.insert("value".into(), json!(5));
    assert_eq!(n.build_commands(&h, "set_value", &d2, &Rt::default()).unwrap().0, vec![("n/set".to_owned(), "{\"v\": 5}".to_owned())]);
    d2.insert("value".into(), json!(11));
    assert!(n.build_commands(&h, "set_value", &d2, &Rt::default()).is_err());
}

fn data(v: Value) -> Map<String, Value> {
    obj(v)
}

#[tokio::test]
async fn light_capabilities() {
    use features::light as l;
    let (h, _d) = hub();
    // Default schema: effect via effect_command_topic, no flash/transition.
    let d = Disc::new(
        "light",
        None,
        "l",
        &obj(json!({"cmd_t": "l/set", "stat_t": "l/s", "bri_cmd_t": "l/b", "fx_cmd_t": "l/fx", "fx_list": ["rainbow", "blink"]})),
    )
    .unwrap();
    let a = d.static_attrs();
    assert_eq!(a["supported_features"], l::EFFECT);
    assert_eq!(a["supported_color_modes"], json!(["brightness"]));
    assert_eq!(a["color_mode"], "brightness");
    assert_eq!(a["effect_list"], json!(["rainbow", "blink"]));
    let (msgs, _) = d.build_commands(&h, "turn_on", &data(json!({"effect": "blink"})), &Rt::default()).unwrap();
    assert_eq!(msgs, vec![("l/fx".to_owned(), "blink".to_owned()), ("l/set".to_owned(), "ON".to_owned())]);
    assert!(d.build_commands(&h, "turn_on", &data(json!({"effect": "nope"})), &Rt::default()).is_err());
    // Plain on/off light: no features, fixed onoff mode, no effect list.
    let d = Disc::new("light", None, "l2", &obj(json!({"cmd_t": "l2/set", "fx_list": ["x"]}))).unwrap();
    let a = d.static_attrs();
    assert_eq!(a["supported_features"], 0);
    assert_eq!(a["color_mode"], "onoff");
    assert!(!a.contains_key("effect_list"));

    // JSON schema: flash + transition default on, effect opt-in.
    let j = Disc::new("light", None, "j", &obj(json!({"schema": "json", "cmd_t": "j/set", "stat_t": "j/s", "effect": true, "fx_list": ["colorloop"], "sup_clrm": ["hs", "color_temp"], "flsh_tsht": 1}))).unwrap();
    let a = j.static_attrs();
    assert_eq!(a["supported_features"], l::EFFECT | l::FLASH | l::TRANSITION);
    assert!(!a.contains_key("color_mode"), "multi-mode light learns color_mode from state");
    assert_eq!(a["min_color_temp_kelvin"], 2000);
    let (msgs, _) = j.build_commands(&h, "turn_on", &data(json!({"flash": "short", "transition": 2, "effect": "colorloop"})), &Rt::default()).unwrap();
    let p: Value = serde_json::from_str(&msgs[0].1).unwrap();
    assert_eq!(p["flash"], 1);
    assert_eq!(p["transition"], 2.0);
    assert_eq!(p["effect"], "colorloop");
    let (msgs, _) = j.build_commands(&h, "turn_off", &data(json!({"flash": "long"})), &Rt::default()).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&msgs[0].1).unwrap()["flash"], 10);
    let j2 = Disc::new("light", None, "j2", &obj(json!({"schema": "json", "cmd_t": "j/set", "flash": false, "transition": false}))).unwrap();
    assert_eq!(j2.static_attrs()["supported_features"], 0);
    let (msgs, _) = j2.build_commands(&h, "turn_on", &data(json!({"flash": "short"})), &Rt::default()).unwrap();
    assert!(!msgs[0].1.contains("flash"));
}

#[tokio::test]
async fn fan_capabilities_and_commands() {
    use features::fan as f;
    let (h, _d) = hub();
    let d = Disc::new(
        "fan",
        None,
        "f",
        &obj(json!({
            "cmd_t": "f/set", "stat_t": "f/s", "pct_cmd_t": "f/p/set", "spd_rng_max": 4,
            "pr_mode_cmd_t": "f/pr/set", "pr_mode_stat_t": "f/pr", "pr_modes": ["auto", "sleep"],
            "osc_cmd_t": "f/osc/set", "osc_stat_t": "f/osc",
            "dir_cmd_t": "f/dir/set"
        })),
    )
    .unwrap();
    let a = d.static_attrs();
    assert_eq!(a["supported_features"], f::TURN_ON | f::TURN_OFF | f::SET_SPEED | f::OSCILLATE | f::DIRECTION | f::PRESET_MODE);
    assert_eq!(a["preset_modes"], json!(["auto", "sleep"]));
    assert_eq!(a["percentage_step"], 25.0);
    // state topics
    let mut rt = Rt::default();
    d.apply_message(&h, "state_topic", "ON", &mut rt).unwrap();
    d.apply_message(&h, "preset_mode_state_topic", "sleep", &mut rt).unwrap();
    d.apply_message(&h, "oscillation_state_topic", "oscillate_on", &mut rt).unwrap();
    assert_eq!(rt.attrs["preset_mode"], "sleep");
    assert_eq!(rt.attrs["oscillating"], true);
    assert!(d.apply_message(&h, "preset_mode_state_topic", "turbo", &mut rt).is_err());
    d.apply_message(&h, "preset_mode_state_topic", "None", &mut rt).unwrap();
    assert_eq!(rt.attrs["preset_mode"], Value::Null);
    // commands
    let (msgs, opt) = d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "auto"})), &rt).unwrap();
    assert_eq!(msgs, vec![("f/pr/set".to_owned(), "auto".to_owned())]);
    assert!(opt.is_none(), "preset has a state topic");
    assert!(d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "turbo"})), &rt).is_err());
    let (msgs, _) = d.build_commands(&h, "oscillate", &data(json!({"oscillating": false})), &rt).unwrap();
    assert_eq!(msgs, vec![("f/osc/set".to_owned(), "oscillate_off".to_owned())]);
    // direction has no state topic → attribute-level optimistic, state untouched
    let (msgs, opt) = d.build_commands(&h, "set_direction", &data(json!({"direction": "reverse"})), &rt).unwrap();
    assert_eq!(msgs, vec![("f/dir/set".to_owned(), "reverse".to_owned())]);
    let opt = opt.unwrap();
    assert_eq!(opt.attrs["direction"], "reverse");
    assert_eq!(opt.state.as_deref(), Some("on"));
    let (msgs, _) = d.build_commands(&h, "turn_on", &data(json!({"preset_mode": "sleep"})), &rt).unwrap();
    assert_eq!(msgs, vec![("f/set".to_owned(), "ON".to_owned()), ("f/pr/set".to_owned(), "sleep".to_owned())]);
    // bare fan: on/off only
    let b = Disc::new("fan", None, "b", &obj(json!({"cmd_t": "b/set"}))).unwrap();
    assert_eq!(b.static_attrs()["supported_features"], f::TURN_ON | f::TURN_OFF);
    assert!(b.build_commands(&h, "oscillate", &data(json!({"oscillating": true})), &Rt::default()).is_err());
}

#[tokio::test]
async fn cover_capabilities_and_tilt() {
    use features::cover as c;
    let (h, _d) = hub();
    let d = Disc::new(
        "cover",
        None,
        "c",
        &obj(json!({"cmd_t": "c/set", "stat_t": "c/s", "pos_t": "c/pos", "set_pos_t": "c/pos/set", "tilt_cmd_t": "c/tilt/set", "tilt_status_t": "c/tilt", "tilt_min": 0, "tilt_max": 180, "dev_cla": "blind"})),
    )
    .unwrap();
    let a = d.static_attrs();
    assert_eq!(a["supported_features"], c::OPEN | c::CLOSE | c::STOP | c::SET_POSITION | c::OPEN_TILT | c::CLOSE_TILT | c::STOP_TILT | c::SET_TILT_POSITION);
    assert_eq!(a["device_class"], "blind");
    let mut rt = Rt::default();
    d.apply_message(&h, "tilt_status_topic", "90", &mut rt).unwrap();
    assert_eq!(rt.attrs["current_tilt_position"], 50);
    let (msgs, opt) = d.build_commands(&h, "set_cover_tilt_position", &data(json!({"tilt_position": 100})), &rt).unwrap();
    assert_eq!(msgs, vec![("c/tilt/set".to_owned(), "180".to_owned())]);
    assert!(opt.is_none());
    let (msgs, _) = d.build_commands(&h, "open_cover_tilt", &Map::new(), &rt).unwrap();
    assert_eq!(msgs, vec![("c/tilt/set".to_owned(), "100".to_owned())]);
    let (msgs, _) = d.build_commands(&h, "stop_cover_tilt", &Map::new(), &rt).unwrap();
    assert_eq!(msgs, vec![("c/set".to_owned(), "STOP".to_owned())]);
    // tilt without status topic → optimistic tilt only
    let o = Disc::new("cover", None, "o", &obj(json!({"cmd_t": "o/set", "stat_t": "o/s", "tilt_cmd_t": "o/t", "pl_stop": null}))).unwrap();
    assert_eq!(o.static_attrs()["supported_features"], c::OPEN | c::CLOSE | c::OPEN_TILT | c::CLOSE_TILT | c::SET_TILT_POSITION);
    let (_, opt) = o.build_commands(&h, "close_cover_tilt", &Map::new(), &Rt::default()).unwrap();
    assert_eq!(opt.unwrap().attrs["current_tilt_position"], 0);
    // position-only cover (no command topic)
    let p = Disc::new("cover", None, "p", &obj(json!({"stat_t": "p/s", "pos_t": "p/pos", "set_pos_t": "p/set"}))).unwrap();
    assert_eq!(p.static_attrs()["supported_features"], c::SET_POSITION);
}

#[tokio::test]
async fn climate_capabilities_and_commands() {
    use features::climate as cf;
    let (h, _d) = hub();
    let d = Disc::new(
        "climate",
        None,
        "hvac",
        &obj(json!({
            "mode_cmd_t": "h/mode/set", "mode_stat_t": "h/mode", "modes": ["off", "heat_cool", "heat"],
            "temp_cmd_t": "h/t/set", "temp_stat_t": "h/t",
            "temp_lo_cmd_t": "h/lo/set", "temp_lo_stat_t": "h/lo", "temp_hi_cmd_t": "h/hi/set",
            "fan_mode_cmd_t": "h/fan/set", "fan_mode_stat_t": "h/fan", "fan_modes": ["low", "high"],
            "swing_mode_cmd_t": "h/swing/set",
            "pr_mode_cmd_t": "h/pr/set", "pr_modes": ["eco", "away"],
            "hum_cmd_t": "h/hum/set", "hum_stat_t": "h/hum", "min_hum": 20,
            "curr_hum_t": "h/curhum", "act_t": "h/act",
            "temp_lo_stat_tpl": "{{ value_json.lo }}"
        })),
    )
    .unwrap();
    let a = d.static_attrs();
    assert_eq!(
        a["supported_features"],
        cf::TARGET_TEMPERATURE
            | cf::TARGET_TEMPERATURE_RANGE
            | cf::TARGET_HUMIDITY
            | cf::FAN_MODE
            | cf::SWING_MODE
            | cf::PRESET_MODE
            | cf::TURN_ON
            | cf::TURN_OFF
    );
    assert_eq!(a["fan_modes"], json!(["low", "high"]));
    assert_eq!(a["swing_modes"], json!(["on", "off"]));
    assert_eq!(a["preset_modes"], json!(["eco", "away"]));
    assert_eq!(a["min_humidity"], 20.0);
    assert_eq!(a["max_humidity"], 99.0);
    assert!(a["target_temp_low"].is_null());
    assert_eq!(a["hvac_modes"], json!(["off", "heat_cool", "heat"]));
    // incoming
    let mut rt = Rt::default();
    d.apply_message(&h, "mode_state_topic", "heat_cool", &mut rt).unwrap();
    d.apply_message(&h, "temperature_low_state_topic", r#"{"lo": 18.5}"#, &mut rt).unwrap();
    d.apply_message(&h, "fan_mode_state_topic", "high", &mut rt).unwrap();
    d.apply_message(&h, "target_humidity_state_topic", "45", &mut rt).unwrap();
    d.apply_message(&h, "current_humidity_topic", "51", &mut rt).unwrap();
    d.apply_message(&h, "action_topic", "heating", &mut rt).unwrap();
    assert!(d.apply_message(&h, "fan_mode_state_topic", "turbo", &mut rt).is_err());
    let (_, a) = d.hub_state(&rt, true);
    assert_eq!(a["target_temp_low"], 18.5);
    assert_eq!(a["fan_mode"], "high");
    assert_eq!(a["humidity"], 45.0);
    assert_eq!(a["current_humidity"], 51.0);
    assert_eq!(a["hvac_action"], "heating");
    // range set_temperature; high has no state topic → attribute-optimistic
    let (msgs, opt) = d.build_commands(&h, "set_temperature", &data(json!({"target_temp_low": 19, "target_temp_high": 24})), &rt).unwrap();
    assert_eq!(msgs, vec![("h/lo/set".to_owned(), "19.0".to_owned()), ("h/hi/set".to_owned(), "24.0".to_owned())]);
    let opt = opt.unwrap();
    assert_eq!(opt.attrs["target_temp_high"], 24.0);
    assert_eq!(opt.state.as_deref(), Some("heat_cool"));
    let (msgs, opt) = d.build_commands(&h, "set_temperature", &data(json!({"temperature": 21.5})), &rt).unwrap();
    assert_eq!(msgs, vec![("h/t/set".to_owned(), "21.5".to_owned())]);
    assert!(opt.is_none());
    assert!(d.build_commands(&h, "set_temperature", &Map::new(), &rt).is_err());
    // modes
    assert_eq!(d.build_commands(&h, "set_fan_mode", &data(json!({"fan_mode": "low"})), &rt).unwrap().0, vec![("h/fan/set".to_owned(), "low".to_owned())]);
    assert!(d.build_commands(&h, "set_fan_mode", &data(json!({"fan_mode": "auto"})), &rt).is_err());
    let (msgs, opt) = d.build_commands(&h, "set_swing_mode", &data(json!({"swing_mode": "on"})), &rt).unwrap();
    assert_eq!(msgs, vec![("h/swing/set".to_owned(), "on".to_owned())]);
    assert_eq!(opt.unwrap().attrs["swing_mode"], "on");
    let (msgs, opt) = d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "eco"})), &rt).unwrap();
    assert_eq!(msgs, vec![("h/pr/set".to_owned(), "eco".to_owned())]);
    assert_eq!(opt.unwrap().attrs["preset_mode"], "eco");
    assert!(d.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "boost"})), &rt).is_err());
    assert_eq!(d.build_commands(&h, "set_humidity", &data(json!({"humidity": 40})), &rt).unwrap().0, vec![("h/hum/set".to_owned(), "40".to_owned())]);
    assert!(d.build_commands(&h, "set_humidity", &data(json!({"humidity": 10})), &rt).is_err());

    // Minimal climate: mode only → just turn on/off.
    let m = Disc::new("climate", None, "m", &obj(json!({"mode_cmd_t": "m/set"}))).unwrap();
    let a = m.static_attrs();
    assert_eq!(a["supported_features"], cf::TURN_ON | cf::TURN_OFF);
    assert!(!a.contains_key("fan_modes") && !a.contains_key("preset_modes") && !a.contains_key("min_humidity"));
    assert!(m.build_commands(&h, "set_preset_mode", &data(json!({"preset_mode": "eco"})), &Rt::default()).is_err());
}

#[tokio::test]
async fn new_components_text_siren_valve_scene() {
    let (h, _d) = hub();
    let mut rt = Rt::default();
    let t = Disc::new("text", None, "t", &obj(json!({"cmd_t": "t/set", "stat_t": "t/s", "max": 5, "ptrn": "[a-z]+"}))).unwrap();
    t.apply_message(&h, "state_topic", "abc", &mut rt).unwrap();
    assert_eq!(rt.state.as_deref(), Some("abc"));
    assert_eq!(t.static_attrs()["pattern"], "[a-z]+");
    assert_eq!(t.build_commands(&h, "set_value", &data(json!({"value": "xyz"})), &rt).unwrap().0, vec![("t/set".to_owned(), "xyz".to_owned())]);
    assert!(t.build_commands(&h, "set_value", &data(json!({"value": "toolong"})), &rt).is_err());
    assert!(t.build_commands(&h, "set_value", &data(json!({"value": "ABC"})), &rt).is_err());

    let sr = Disc::new("siren", None, "s", &obj(json!({"cmd_t": "s/set", "stat_t": "s/s", "av_tones": ["fire", "burglar"], "cmd_tpl": "{\"warning\": {\"mode\": \"{{ tone | default('emergency') }}\", \"duration\": {{ duration | default(10) }}}}", "cmd_off_tpl": "{\"warning\": {\"mode\": \"stop\"}}"}))).unwrap();
    let feat = sr.supported_features();
    assert_eq!(feat & 0b111, 0b111, "on/off/tones");
    assert_eq!(sr.static_attrs()["available_tones"], json!(["fire", "burglar"]));
    let (m, _) = sr.build_commands(&h, "turn_on", &data(json!({"tone": "fire", "duration": 5})), &rt).unwrap();
    assert_eq!(m[0].1, r#"{"warning": {"mode": "fire", "duration": 5}}"#);
    assert!(sr.build_commands(&h, "turn_on", &data(json!({"tone": "nope"})), &rt).is_err());
    assert_eq!(sr.build_commands(&h, "turn_off", &data(json!({})), &rt).unwrap().0[0].1, r#"{"warning": {"mode": "stop"}}"#);
    let mut srt = Rt::default();
    sr.apply_message(&h, "state_topic", "ON", &mut srt).unwrap();
    assert_eq!(srt.state.as_deref(), Some("on"));

    // valve with position (JSON state) and a plain one
    let v = Disc::new("valve", None, "v", &obj(json!({"cmd_t": "v/set", "stat_t": "v/s", "pos": true, "pos_clsd": 0, "pos_open": 255}))).unwrap();
    let mut vrt = Rt::default();
    v.apply_message(&h, "state_topic", r#"{"state": "opening", "position": 51}"#, &mut vrt).unwrap();
    assert_eq!((vrt.state.as_deref(), vrt.attrs["current_position"].clone()), (Some("opening"), json!(20)));
    assert_ne!(v.supported_features() & feat::VALVE_SET_POSITION, 0);
    assert_eq!(v.build_commands(&h, "set_valve_position", &data(json!({"position": 50})), &vrt).unwrap().0[0].1, "128");
    let pv = Disc::new("valve", None, "pv", &obj(json!({"cmd_t": "pv/set", "stat_t": "pv/s"}))).unwrap();
    let mut prt = Rt::default();
    pv.apply_message(&h, "state_topic", "closed", &mut prt).unwrap();
    assert_eq!(prt.state.as_deref(), Some("closed"));
    assert_eq!(pv.build_commands(&h, "toggle", &data(json!({})), &prt).unwrap().0[0].1, "OPEN");
    assert!(pv.build_commands(&h, "set_valve_position", &data(json!({"position": 5})), &prt).is_err());

    let sc = Disc::new("scene", None, "sc", &obj(json!({"cmd_t": "z2m/Kitchen/set", "pl_on": "{\"scene_recall\": 1}"}))).unwrap();
    let (m, opt) = sc.build_commands(&h, "turn_on", &data(json!({})), &Rt::default()).unwrap();
    assert_eq!(m, vec![("z2m/Kitchen/set".to_owned(), "{\"scene_recall\": 1}".to_owned())]);
    assert!(opt.is_some_and(|r| r.state.is_some()));
}

#[tokio::test]
async fn device_automation_topic_and_z2m_templates() {
    let (h, _d) = hub();
    assert_eq!(
        parse_discovery_topic("homeassistant", "homeassistant/device_automation/0x1/action_single/config"),
        Some(("device_automation".into(), Some("0x1".into()), "action_single".into()))
    );
    let d = Disc::new(
        "device_automation",
        Some("0x1".into()),
        "action_single",
        &obj(json!({"atype": "trigger", "t": "z2m/b/action", "type": "action", "stype": "single", "pl": "single"})),
    )
    .unwrap();
    assert_eq!(d.component, "device_trigger");
    assert!(Disc::new("image", None, "x", &obj(json!({"stat_t": "a"}))).is_err());

    // Z2M cover: set_position_template uses `position`
    let c = Disc::new("cover", None, "c", &obj(json!({"cmd_t": "z/c/set", "pos_t": "z/c", "pos_tpl": "{{ value_json.position }}", "set_pos_t": "z/c/set", "set_pos_tpl": "{ \"position\": {{ position }} }"}))).unwrap();
    let mut rt = Rt::default();
    c.apply_message(&h, "position_topic", r#"{"position": 30}"#, &mut rt).unwrap();
    assert_eq!(rt.attrs["current_position"], 30);
    assert_eq!(c.build_commands(&h, "set_cover_position", &data(json!({"position": 70})), &rt).unwrap().0[0].1, "{ \"position\": 70 }");

    // Z2M fan: dict-literal templates
    let f = Disc::new(
        "fan",
        None,
        "f",
        &obj(json!({"cmd_t": "z/f/set/fan_state", "stat_t": "z/f", "stat_val_tpl": "{{ value_json.fan_state }}", "pct_cmd_t": "z/f/set/fan_mode",
            "pct_cmd_tpl": "{{ {0:'off',1:'low',2:'medium',3:'high',4:'on'}[value] | default('') }}", "pct_stat_t": "z/f",
            "pct_val_tpl": "{{ {'off':0,'low':1,'medium':2,'high':3,'on':4}[value_json.fan_mode] | default('None') }}",
            "pr_mode_cmd_t": "z/f/set/fan_mode", "pr_mode_stat_t": "z/f", "pr_mode_val_tpl": "{{ value_json.fan_mode if value_json.fan_mode in ['smart'] else 'None' | default('None') }}",
            "pr_modes": ["smart"], "spd_rng_min": 1, "spd_rng_max": 4})),
    )
    .unwrap();
    let mut frt = Rt::default();
    let msg = r#"{"fan_state": "ON", "fan_mode": "medium"}"#;
    for k in ["state_topic", "percentage_state_topic", "preset_mode_state_topic"] {
        f.apply_message(&h, k, msg, &mut frt).unwrap();
    }
    assert_eq!((frt.state.as_deref(), frt.attrs["percentage"].clone(), frt.attrs["preset_mode"].clone()), (Some("on"), json!(50), Value::Null));
    assert_eq!(
        f.build_commands(&h, "set_percentage", &data(json!({"percentage": 75})), &frt).unwrap().0,
        vec![("z/f/set/fan_mode".to_owned(), "high".to_owned())]
    );

    // Z2M climate: action template with a None key, swing_horizontal
    let cl = Disc::new("climate", None, "cl", &obj(json!({"mode_cmd_t": "z/t/set/system_mode", "mode_stat_t": "z/t", "mode_stat_tpl": "{{ value_json.system_mode }}", "modes": ["off", "heat"],
        "act_t": "z/t", "act_tpl": "{% set values = {None:None,'idle':'idle','heat':'heating'} %}{{ values[value_json.running_state] }}",
        "swing_h_mode_cmd_t": "z/t/set/swing_h", "swing_h_mode_stat_t": "z/t", "swing_h_mode_stat_tpl": "{{ value_json.swing_h }}", "swing_h_modes": ["left", "right"]}))).unwrap();
    let mut crt = Rt::default();
    let m = r#"{"system_mode": "heat", "running_state": "heat", "swing_h": "left"}"#;
    for k in ["mode_state_topic", "action_topic", "swing_horizontal_mode_state_topic"] {
        cl.apply_message(&h, k, m, &mut crt).unwrap();
    }
    assert_eq!(
        (crt.state.as_deref(), crt.attrs["hvac_action"].clone(), crt.attrs["swing_horizontal_mode"].clone()),
        (Some("heat"), json!("heating"), json!("left"))
    );
    assert_eq!(cl.static_attrs()["swing_horizontal_modes"], json!(["left", "right"]));

    // JSON light xy / hs arguments
    let l = Disc::new(
        "light",
        None,
        "l",
        &obj(json!({"schema": "json", "cmd_t": "z/l/set", "stat_t": "z/l", "sup_clrm": ["xy", "color_temp"], "brightness": true})),
    )
    .unwrap();
    let p: Value = serde_json::from_str(&l.build_commands(&h, "turn_on", &data(json!({"xy_color": [0.3, 0.4]})), &Rt::default()).unwrap().0[0].1).unwrap();
    assert_eq!(p["color"], json!({"x": 0.3, "y": 0.4}));
    let p: Value = serde_json::from_str(&l.build_commands(&h, "turn_on", &data(json!({"hs_color": [0.0, 100.0]})), &Rt::default()).unwrap().0[0].1).unwrap();
    assert!(p["color"]["x"].as_f64().unwrap() > 0.6, "red as xy: {p}");
}

#[test]
fn color_conversions_roundtrip() {
    let (x, y) = rgb_to_xy([255, 0, 0]);
    let back = xy_to_rgb(x, y);
    assert!(back[0] == 255 && back[1] < 30 && back[2] < 30, "{back:?}");
    assert_eq!(hs_to_rgb(120.0, 100.0), [0, 255, 0]);
    assert_eq!(rgb_to_hs([0, 0, 255]), (240.0, 100.0));
}

#[tokio::test]
async fn vacuum_state_schema() {
    let (h, _d) = hub();
    // Valetudo-style discovery payload (abbreviated).
    let v = Disc::new(
        "vacuum",
        None,
        "robo",
        &obj(json!({"cmd_t": "valetudo/robo/cmd", "stat_t": "valetudo/robo/state", "set_fan_spd_t": "valetudo/robo/fan/set", "fanspd_lst": ["low", "medium", "max"], "send_cmd_t": "valetudo/robo/custom", "sup_feat": ["start", "pause", "stop", "return_home", "battery", "status", "locate", "fan_speed", "send_command"], "pl_ret": "HOME"})),
    )
    .unwrap();
    let mut rt = Rt::default();
    assert!(v.apply_message(&h, "state_topic", r#"{"state": "cleaning", "battery_level": 61.4, "fan_speed": "max"}"#, &mut rt).unwrap());
    let (st, a) = v.hub_state(&rt, true);
    assert_eq!(st, "cleaning");
    assert_eq!(a["battery_level"], json!(61));
    assert_eq!(a["fan_speed"], json!("max"));
    assert_eq!(a["fan_speed_list"], json!(["low", "medium", "max"]));
    let sf = a["supported_features"].as_u64().unwrap();
    assert!(sf & features::vacuum::FAN_SPEED != 0 && sf & features::vacuum::CLEAN_SPOT == 0);
    assert!(v.apply_message(&h, "state_topic", r#"{"state": "flying"}"#, &mut rt).is_err());

    let (msgs, opt) = v.build_commands(&h, "return_to_base", &Map::new(), &rt).unwrap();
    assert_eq!(msgs, vec![("valetudo/robo/cmd".to_owned(), "HOME".to_owned())]);
    assert!(opt.is_none(), "state comes back on the state topic");
    let (msgs, _) = v.build_commands(&h, "start_pause", &Map::new(), &rt).unwrap();
    assert_eq!(msgs[0].1, "pause", "cleaning → pause");
    let (msgs, _) = v.build_commands(&h, "set_fan_speed", &obj(json!({"fan_speed": "low"})), &rt).unwrap();
    assert_eq!(msgs, vec![("valetudo/robo/fan/set".to_owned(), "low".to_owned())]);
    assert!(v.build_commands(&h, "set_fan_speed", &obj(json!({"fan_speed": "turbo"})), &rt).is_err());
    assert!(v.build_commands(&h, "clean_spot", &Map::new(), &rt).is_err(), "not in supported_features");
    let (msgs, _) = v.build_commands(&h, "send_command", &obj(json!({"command": "zone", "params": {"id": 3}})), &rt).unwrap();
    assert_eq!(msgs[0].0, "valetudo/robo/custom");
    assert_eq!(serde_json::from_str::<Value>(&msgs[0].1).unwrap(), json!({"command": "zone", "id": 3}));
}

#[tokio::test]
async fn humidifier_water_heater_lawn_mower() {
    let (h, _d) = hub();
    let hu = Disc::new(
        "humidifier",
        None,
        "hu",
        &obj(json!({"cmd_t": "hu/set", "stat_t": "hu/state", "hum_cmd_t": "hu/hum/set", "hum_stat_t": "hu/hum", "mode_cmd_t": "hu/mode/set", "mode_stat_t": "hu/mode", "modes": ["normal", "eco"], "curr_hum_t": "hu/cur", "act_t": "hu/act", "min_hum": 30, "max_hum": 80, "dev_cla": "dehumidifier"})),
    )
    .unwrap();
    let a = hu.static_attrs();
    assert_eq!(
        (a["device_class"].clone(), a["min_humidity"].clone(), a["available_modes"].clone()),
        (json!("dehumidifier"), json!(30.0), json!(["normal", "eco"]))
    );
    assert_eq!(a["supported_features"], json!(features::humidifier::MODES));
    let mut rt = Rt::default();
    for (k, m) in [
        ("state_topic", "ON"),
        ("target_humidity_state_topic", "55"),
        ("mode_state_topic", "eco"),
        ("current_humidity_topic", "61.5"),
        ("action_topic", "drying"),
    ] {
        hu.apply_message(&h, k, m, &mut rt).unwrap();
    }
    let (st, a) = hu.hub_state(&rt, true);
    assert_eq!(
        (st.as_str(), a["humidity"].clone(), a["mode"].clone(), a["current_humidity"].clone(), a["action"].clone()),
        ("on", json!(55.0), json!("eco"), json!(61.5), json!("drying"))
    );
    assert!(hu.apply_message(&h, "mode_state_topic", "turbo", &mut rt).is_err());
    assert_eq!(hu.build_commands(&h, "set_humidity", &obj(json!({"humidity": 45})), &rt).unwrap().0, vec![("hu/hum/set".to_owned(), "45".to_owned())]);
    assert!(hu.build_commands(&h, "set_humidity", &obj(json!({"humidity": 90})), &rt).is_err());
    assert_eq!(hu.build_commands(&h, "set_mode", &obj(json!({"mode": "normal"})), &rt).unwrap().0[0].1, "normal");
    assert_eq!(hu.build_commands(&h, "turn_off", &Map::new(), &rt).unwrap().0, vec![("hu/set".to_owned(), "OFF".to_owned())]);

    let wh = Disc::new("water_heater", None, "wh", &obj(json!({"mode_cmd_t": "wh/mode/set", "mode_stat_t": "wh/mode", "temp_cmd_t": "wh/t/set", "temp_stat_t": "wh/t", "curr_temp_t": "wh/cur", "pow_cmd_t": "wh/power", "modes": ["off", "eco", "electric"]}))).unwrap();
    let a = wh.static_attrs();
    use features::water_heater as w;
    assert_eq!(a["supported_features"], json!(w::TARGET_TEMPERATURE | w::OPERATION_MODE | w::ON_OFF));
    assert_eq!((a["min_temp"].clone(), a["max_temp"].clone(), a["operation_list"].clone()), (json!(43.3), json!(60.0), json!(["off", "eco", "electric"])));
    let mut rt = Rt::default();
    for (k, m) in [("mode_state_topic", "eco"), ("temperature_state_topic", "55"), ("current_temperature_topic", "48.5")] {
        wh.apply_message(&h, k, m, &mut rt).unwrap();
    }
    let (st, a) = wh.hub_state(&rt, true);
    assert_eq!((st.as_str(), a["temperature"].clone(), a["current_temperature"].clone()), ("eco", json!(55.0), json!(48.5)));
    let (msgs, _) = wh.build_commands(&h, "set_temperature", &obj(json!({"temperature": 50, "operation_mode": "electric"})), &rt).unwrap();
    assert_eq!(msgs, vec![("wh/t/set".to_owned(), "50".to_owned()), ("wh/mode/set".to_owned(), "electric".to_owned())]);
    assert!(wh.build_commands(&h, "set_temperature", &obj(json!({"temperature": 90})), &rt).is_err());
    assert!(wh.build_commands(&h, "set_operation_mode", &obj(json!({"operation_mode": "gas"})), &rt).is_err(), "not in modes");
    assert_eq!(wh.build_commands(&h, "turn_on", &Map::new(), &rt).unwrap().0, vec![("wh/power".to_owned(), "ON".to_owned())]);

    let lm = Disc::new(
        "lawn_mower",
        None,
        "lm",
        &obj(json!({"act_stat_t": "lm/act", "strt_mow_cmd_t": "lm/start", "dock_cmd_t": "lm/dock", "dock_cmd_tpl": "{\"cmd\": \"{{ value }}\"}"})),
    )
    .unwrap();
    use features::lawn_mower as m;
    assert_eq!(lm.static_attrs()["supported_features"], json!(m::START_MOWING | m::DOCK));
    let mut rt = Rt::default();
    lm.apply_message(&h, "activity_state_topic", "mowing", &mut rt).unwrap();
    assert_eq!(lm.hub_state(&rt, true).0, "mowing");
    assert!(lm.apply_message(&h, "activity_state_topic", "flying", &mut rt).is_err());
    let (msgs, opt) = lm.build_commands(&h, "dock", &Map::new(), &rt).unwrap();
    assert_eq!(msgs, vec![("lm/dock".to_owned(), r#"{"cmd": "dock"}"#.to_owned())]);
    assert!(opt.is_none(), "activity comes back on its topic");
    assert!(lm.build_commands(&h, "pause", &Map::new(), &rt).is_err(), "no pause topic");
    let opt_lm = Disc::new("lawn_mower", None, "lm2", &obj(json!({"strt_mow_cmd_t": "lm2/start"}))).unwrap();
    assert_eq!(opt_lm.build_commands(&h, "start_mowing", &Map::new(), &Rt::default()).unwrap().1.unwrap().state.as_deref(), Some("mowing"), "optimistic");
}

#[test]
fn image_payloads() {
    assert!(Disc::new("image", None, "i", &obj(json!({"name": "x"}))).is_err());
    let raw = Disc::new("image", None, "i", &obj(json!({"img_t": "cam/snap", "cont_type": "image/png"}))).unwrap();
    assert_eq!(raw.image_payload(&[0x89, b'P', b'N', b'G']).unwrap(), ("image/png".to_owned(), vec![0x89, b'P', b'N', b'G']));
    let b64 = Disc::new("image", None, "j", &obj(json!({"img_t": "cam/snap", "img_e": "b64"}))).unwrap();
    assert_eq!(b64.image_payload(b"AQID").unwrap(), ("image/jpeg".to_owned(), vec![1, 2, 3]));
    assert!(b64.image_payload(b"!!").is_err());
    assert!(raw.image_payload(b"").is_err());
    assert!(!raw.optimistic());
    assert_eq!(raw.state_topics().iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec!["image_topic"]);
}

#[tokio::test]
async fn one_payload_feeds_every_entity_on_the_topic() {
    let (h, _d) = hub();
    let temp = Disc::new("sensor", None, "t", &obj(json!({"stat_t": "z/dev", "val_tpl": "{{ value_json.temperature }}"}))).unwrap();
    let hum = Disc::new("sensor", None, "h", &obj(json!({"stat_t": "z/dev", "val_tpl": "{{ value_json.humidity }}"}))).unwrap();
    let msg = Payload::new(r#"{"temperature": 21.5, "humidity": 50}"#);
    let (mut a, mut b) = (Rt::default(), Rt::default());
    assert!(temp.apply_payload(&h, "state_topic", &msg, &mut a).unwrap());
    assert!(hum.apply_payload(&h, "state_topic", &msg, &mut b).unwrap());
    assert_eq!((a.state.as_deref(), b.state.as_deref()), (Some("21.5"), Some("50")));
    assert_eq!(msg.json().unwrap()["humidity"], 50);
    assert!(Payload::new("ON").json().is_none());
    assert_eq!(&*Payload::new("ON"), "ON");
    assert_eq!(render_value(&h, "{{ value }}/{{ value_json.a }}", r#"{"a": 1}"#).unwrap(), r#"{"a": 1}/1"#);
}
