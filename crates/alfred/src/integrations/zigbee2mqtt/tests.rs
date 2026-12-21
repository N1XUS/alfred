use super::*;
use tokio::sync::mpsc;

const INFO: &str = include_str!("fixtures/bridge_info.json");
const DEVICES: &str = include_str!("fixtures/bridge_devices.json");

use crate::testkit::hub;

/// A bridge whose requests land in a channel instead of a broker.
fn bridge(hub: &Arc<Hub>, timeout: Duration) -> (Arc<Bridge>, mpsc::UnboundedReceiver<(String, Value)>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let publisher: Publisher = Arc::new(move |topic: String, payload: String| {
        let tx = tx.clone();
        Box::pin(async move {
            tx.send((topic, serde_json::from_str(&payload).unwrap_or(Value::String(payload)))).map_err(|_| anyhow!("closed"))?;
            Ok(())
        }) as BoxFuture<'static, Result<()>>
    });
    (Bridge::new(hub.clone(), Some("zigbee2mqtt".into()), None, timeout, publisher), rx)
}

fn call(service: &str, data: Value) -> ServiceCall {
    ServiceCall {
        domain: DOMAIN.into(),
        service: service.into(),
        entity_ids: vec![],
        data: data.as_object().cloned().unwrap_or_default(),
        context: Context::new(),
        actor: None,
    }
}

fn respond(b: &Bridge, path: &str, txn: &Value, status: &str, data: Value) {
    let mut r = json!({ "data": data, "status": status, "transaction": txn });
    if status == "error" {
        r["error"] = json!("Device 'nope' does not exist");
    }
    b.handle(&format!("zigbee2mqtt/bridge/response/{path}"), &r.to_string());
}

#[tokio::test]
async fn request_response_correlation_by_transaction() {
    let (h, _d) = hub();
    let (b, mut rx) = bridge(&h, Duration::from_secs(5));
    let (b1, b2) = (b.clone(), b.clone());
    let r1 = tokio::spawn(async move { b1.request("device/rename", json!({"from": "a", "to": "b"}), None).await });
    let r2 = tokio::spawn(async move { b2.request("device/rename", json!({"from": "c", "to": "d"}), None).await });
    let (t1, p1) = rx.recv().await.unwrap();
    let (_, p2) = rx.recv().await.unwrap();
    assert_eq!(t1, "zigbee2mqtt/bridge/request/device/rename");
    let (txn1, txn2) = (p1["transaction"].clone(), p2["transaction"].clone());
    assert_ne!(txn1, txn2);
    assert_eq!(b.pending_count(), 2);
    // Unknown transaction: ignored.
    respond(&b, "device/rename", &json!("someone-else-1"), "ok", json!({}));
    assert_eq!(b.pending_count(), 2);
    // Answer out of order: each caller gets its own response.
    let (first, second) = if p1["from"] == "a" { (txn1, txn2) } else { (txn2, txn1) };
    respond(&b, "device/rename", &second, "error", json!({}));
    respond(&b, "device/rename", &first, "ok", json!({"from": "a", "to": "b"}));
    assert_eq!(r1.await.unwrap().unwrap(), json!({"from": "a", "to": "b"}));
    assert_eq!(r2.await.unwrap().unwrap_err().to_string(), "Device 'nope' does not exist");
    assert_eq!(b.pending_count(), 0);
}

#[tokio::test]
async fn request_timeout_and_legacy_response_without_transaction() {
    let (h, _d) = hub();
    let (b, mut rx) = bridge(&h, Duration::from_millis(50));
    let e = b.request("health_check", json!({}), None).await.unwrap_err();
    assert!(e.to_string().contains("did not answer health_check"), "{e}");
    assert_eq!(b.pending_count(), 0, "timed-out request cleaned up");
    let _ = rx.recv().await;
    // Z2M without transaction echo: oldest request on the same path.
    let (b, mut rx) = bridge(&h, Duration::from_secs(5));
    let b1 = b.clone();
    let r = tokio::spawn(async move { b1.request("health_check", Value::Null, None).await });
    let _ = rx.recv().await.unwrap();
    b.handle("zigbee2mqtt/bridge/response/health_check", r#"{"data":{"healthy":true},"status":"ok"}"#);
    assert_eq!(r.await.unwrap().unwrap(), json!({"healthy": true}));
}

#[tokio::test]
async fn services_build_bridge_requests() {
    let (h, _d) = hub();
    let (b, mut rx) = bridge(&h, Duration::from_secs(5));
    let cases = [
        (
            "rename",
            json!({"device": "0x00158d0001a2b3c4", "name": "Hall motion"}),
            "device/rename",
            json!({"from": "0x00158d0001a2b3c4", "to": "Hall motion", "homeassistant_rename": true}),
        ),
        ("remove", json!({"device": "Desk plug", "force": true}), "device/remove", json!({"id": "Desk plug", "force": true, "block": false})),
        ("reconfigure", json!({"device": "Desk plug"}), "device/configure", json!({"id": "Desk plug"})),
        ("interview", json!({"device": "Desk plug"}), "device/interview", json!({"id": "Desk plug"})),
        ("ota_check", json!({"device": "Living room bulb"}), "device/ota_update/check", json!({"id": "Living room bulb"})),
        (
            "set_options",
            json!({"options": "{\"advanced\": {\"last_seen\": \"ISO_8601\"}}"}),
            "options",
            json!({"options": {"advanced": {"last_seen": "ISO_8601"}}}),
        ),
        (
            "device_options",
            json!({"device": "Desk plug", "options": {"transition": 1}}),
            "device/options",
            json!({"id": "Desk plug", "options": {"transition": 1}}),
        ),
        (
            "bind",
            json!({"from": "Hue dimmer", "to": "Living room bulb", "clusters": ["genOnOff"]}),
            "device/bind",
            json!({"from": "Hue dimmer", "to": "Living room bulb", "clusters": ["genOnOff"]}),
        ),
        ("unbind", json!({"from": "Hue dimmer", "to": "Living room bulb"}), "device/unbind", json!({"from": "Hue dimmer", "to": "Living room bulb"})),
        ("group_add", json!({"group": "Kitchen", "id": 5}), "group/add", json!({"friendly_name": "Kitchen", "id": 5})),
        ("group_remove", json!({"group": "Kitchen"}), "group/remove", json!({"id": "Kitchen", "force": false})),
        (
            "group_add_member",
            json!({"group": "Kitchen", "device": "Living room bulb", "endpoint": 1}),
            "group/members/add",
            json!({"group": "Kitchen", "device": "Living room bulb", "endpoint": 1}),
        ),
        (
            "group_remove_member",
            json!({"group": "Kitchen", "device": "Living room bulb"}),
            "group/members/remove",
            json!({"group": "Kitchen", "device": "Living room bulb"}),
        ),
        ("health_check", json!({}), "health_check", json!({})),
        ("permit_join", json!({"duration": 120, "device": "Desk plug"}), "permit_join", json!({"time": 120, "device": "Desk plug"})),
    ];
    for (svc, data, path, expect) in cases {
        let b1 = b.clone();
        let c = call(svc, data);
        let task = tokio::spawn(async move { run_service(&b1, svc, &c).await });
        let (topic, mut payload) = rx.recv().await.unwrap();
        assert_eq!(topic, format!("zigbee2mqtt/bridge/request/{path}"), "{svc}");
        let txn = payload.as_object_mut().unwrap().remove("transaction").expect("transaction id");
        assert_eq!(payload, expect, "{svc}");
        respond(&b, path, &txn, "ok", json!({"ok": svc}));
        assert_eq!(task.await.unwrap().unwrap(), json!({"ok": svc}));
    }
    assert!(run_service(&b, "rename", &call("rename", json!({"device": "x"}))).await.is_err(), "name required");
    assert!(run_service(&b, "remove", &call("remove", json!({}))).await.is_err(), "device required");
    // OTA update doesn't wait for the (minutes-long) response.
    let r = run_service(&b, "ota_update", &call("ota_update", json!({"device": "Living room bulb"}))).await.unwrap();
    assert_eq!(r, json!({"started": true}));
    let (topic, payload) = rx.recv().await.unwrap();
    assert_eq!((topic.as_str(), &payload["id"]), ("zigbee2mqtt/bridge/request/device/ota_update/update", &json!("Living room bulb")));
}

#[tokio::test]
async fn permit_join_payload_depends_on_version() {
    let (h, _d) = hub();
    let (b, mut rx) = bridge(&h, Duration::from_millis(20));
    b.handle("zigbee2mqtt/bridge/info", &json!({"version": "1.42.0", "permit_join": false}).to_string());
    let _ = b.permit_join(60, None).await;
    let (_, p) = rx.recv().await.unwrap();
    assert_eq!((p["value"].clone(), p["time"].clone()), (json!(true), json!(60)));
    b.handle("zigbee2mqtt/bridge/info", INFO);
    let _ = b.permit_join(999, None).await;
    let (_, p) = rx.recv().await.unwrap();
    assert_eq!(p["time"], 254);
    assert!(p.get("value").is_none(), "Z2M 2.x has no 'value'");
}

#[tokio::test]
async fn bridge_entities_devices_and_registry() {
    let (h, _d) = hub();
    let (b, _rx) = bridge(&h, Duration::from_secs(1));
    b.set_entities(BridgeEntities {
        state: Some("sensor.zigbee2mqtt_bridge_state".into()),
        coordinator: Some("sensor.zigbee2mqtt_coordinator".into()),
        version: Some("sensor.zigbee2mqtt_version".into()),
        permit_join: Some("switch.zigbee2mqtt_permit_join".into()),
    });
    assert_eq!(h.states.get("switch.zigbee2mqtt_permit_join").unwrap().state, "unknown");
    b.handle("zigbee2mqtt/bridge/state", r#"{"state":"online"}"#);
    b.handle("zigbee2mqtt/bridge/info", INFO);
    b.handle("zigbee2mqtt/bridge/devices", DEVICES);
    // messages for other base topics are ignored
    b.handle("other/bridge/state", r#"{"state":"offline"}"#);
    let s = |id: &str| h.states.get(id).unwrap();
    assert_eq!(s("sensor.zigbee2mqtt_bridge_state").state, "online");
    let c = s("sensor.zigbee2mqtt_coordinator");
    assert_eq!((c.state.as_str(), c.attributes["revision"].as_str(), c.attributes["channel"].clone()), ("EmberZNet", Some("7.4.1 [GA]"), json!(15)));
    assert_eq!(s("sensor.zigbee2mqtt_version").state, "2.1.3");
    assert_eq!(s("switch.zigbee2mqtt_permit_join").state, "off");
    let diag = b.diagnostics();
    assert_eq!(diag["bridge"]["version"], "2.1.3");
    let n = diag["devices"].as_array().unwrap().len();
    assert!(n > 0 && diag["summary"]["devices"] == json!(n), "{}", diag["summary"]);
    assert_eq!(diag["summary"]["pending_requests"], 0);

    // permit join with countdown end (2.x: permit_join_end)
    let end = Utc::now().timestamp_millis() + 200_000;
    let mut info: Value = serde_json::from_str(INFO).unwrap();
    info["permit_join"] = json!(true);
    info["permit_join_end"] = json!(end);
    b.handle("zigbee2mqtt/bridge/info", &info.to_string());
    let p = s("switch.zigbee2mqtt_permit_join");
    assert_eq!((p.state.as_str(), p.attributes["permit_join_end"].clone()), ("on", json!(end)));
    assert!(p.attributes["ends_at"].as_str().is_some());

    // device state messages feed the panel
    b.handle("zigbee2mqtt/Hallway motion", r#"{"battery":91,"linkquality":87,"occupancy":true,"last_seen":"2026-12-06T10:15:00.000Z"}"#);
    b.handle("zigbee2mqtt/Hallway motion/availability", r#"{"state":"online"}"#);
    b.handle(
        "zigbee2mqtt/Living room bulb",
        r#"{"state":"ON","linkquality":120,"update":{"state":"available","installed_version":587757111,"latest_version":587765297}}"#,
    );
    b.handle("zigbee2mqtt/Not a device", r#"{"linkquality":1}"#);
    let snap = b.snapshot();
    assert_eq!(snap["bridge"]["coordinator"]["ieee_address"], "0x00124b0024c2d5b1");
    assert_eq!(snap["bridge"]["permit_join_end"], json!(end));
    assert_eq!(snap["bridge"]["frontend_url"], "http://192.168.1.20:8080", "from bridge/info config.frontend.url");
    let devs = snap["devices"].as_array().unwrap();
    assert_eq!(devs.len(), 5, "coordinator excluded");
    let by = |n: &str| devs.iter().find(|d| d["friendly_name"] == n).unwrap().clone();
    let m = by("Hallway motion");
    assert_eq!((m["lqi"].clone(), m["battery"].clone(), m["availability"].clone()), (json!(87), json!(91), json!("online")));
    assert_eq!((m["model"].as_str(), m["vendor"].as_str(), m["power_source"].as_str()), (Some("RTCGQ11LM"), Some("Aqara"), Some("Battery")));
    assert_eq!(m["interview_state"], "SUCCESSFUL");
    assert_eq!(m["frontend_url"], "http://192.168.1.20:8080/#/device/0x00158d0001a2b3c4/info");
    assert_eq!(by("Living room bulb")["update"]["state"], "available");
    // A frontend address reported over MQTT that is not http(s) is never passed to the UI.
    for bad in ["javascript:alert(document.cookie)", "data:text/html,<script>alert(1)</script>", "file:///etc/passwd"] {
        let mut evil: Value = serde_json::from_str(INFO).unwrap();
        evil["config"]["frontend"]["url"] = json!(bad);
        b.handle("zigbee2mqtt/bridge/info", &evil.to_string());
        let snap = b.snapshot();
        assert!(snap["bridge"]["frontend_url"].is_null(), "{bad}: {}", snap["bridge"]["frontend_url"]);
        let dev = snap["devices"].as_array().unwrap().iter().find(|d| d["friendly_name"] == "Hallway motion").unwrap().clone();
        assert!(dev["frontend_url"].is_null(), "{bad}");
    }
    b.handle("zigbee2mqtt/bridge/info", INFO);
    assert_eq!(by("Hue dimmer")["interview_state"], "IN_PROGRESS");
    assert_eq!(by("Front door")["lqi"], Value::Null);

    // registry: devices created with manufacturer / model / firmware
    let dev = h.registry.device("mqtt_zigbee2mqtt_0x00158d0001a2b3c4").unwrap();
    assert_eq!(
        (dev.name.as_str(), dev.manufacturer.as_deref(), dev.model.as_deref(), dev.sw_version.as_deref()),
        ("Hallway motion", Some("Aqara"), Some("RTCGQ11LM"), Some("3000-0001"))
    );
    assert_eq!(m["device_id"], "mqtt_zigbee2mqtt_0x00158d0001a2b3c4");
    assert!(h.registry.device("mqtt_zigbee2mqtt_0x00124b0024c2d5b1").is_none(), "no registry device for the coordinator");
}

#[tokio::test]
async fn pairing_events_are_fired_and_kept() {
    let (h, _d) = hub();
    let (b, _rx) = bridge(&h, Duration::from_secs(1));
    let mut rx = h.bus.subscribe();
    b.handle("zigbee2mqtt/bridge/event", r#"{"type":"device_joined","data":{"friendly_name":"0x0017880104e45999","ieee_address":"0x0017880104e45999"}}"#);
    b.handle("zigbee2mqtt/bridge/event", r#"{"type":"device_interview","data":{"friendly_name":"0x0017880104e45999","ieee_address":"0x0017880104e45999","status":"successful","supported":true,"definition":{"model":"9290012573A","vendor":"Philips","description":"Hue white and color ambiance E26/E27/E14"}}}"#);
    let mut seen = vec![];
    while let Ok(e) = rx.try_recv() {
        if e.event_type == EVENT_Z2M_EVENT {
            seen.push(e.data["type"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(seen, vec!["device_joined", "device_interview"]);
    let snap = b.snapshot();
    assert_eq!(snap["events"][0]["data"]["status"], "successful", "newest first");
    assert_eq!(snap["events"].as_array().unwrap().len(), 2);
    for i in 0..60 {
        b.handle("zigbee2mqtt/bridge/event", &json!({"type": "device_announce", "data": {"i": i}}).to_string());
    }
    assert_eq!(b.snapshot()["events"].as_array().unwrap().len(), MAX_EVENTS);
}

#[test]
fn discovery_matcher_proposes_bridge() {
    use crate::discovery::{matchers::match_mqtt, Owner};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "Zigbee2MQTT".into(), kind: "builtin" }, Zigbee2Mqtt.discovery())];
    let f = match_mqtt(&owners, "zigbee2mqtt/bridge/info", INFO);
    assert_eq!(f.len(), 1);
    let f = &f[0];
    assert_eq!((f.domain.as_str(), f.unique_id.as_str(), f.name.as_str()), (DOMAIN, "zigbee2mqtt", "Zigbee2MQTT (zigbee2mqtt)"));
    assert_eq!(f.options.get("base_topic"), Some(&json!("zigbee2mqtt")));
    assert_eq!(f.properties.get("version").map(String::as_str), Some("2.1.3"));
    assert_eq!(f.properties.get("coordinator").map(String::as_str), Some("EmberZNet"));
    assert_eq!(f.source, crate::discovery::Source::Mqtt);
    // A custom base topic is found too; unrelated topics are not.
    assert_eq!(match_mqtt(&owners, "z2m-garage/bridge/info", "{}")[0].options.get("base_topic"), Some(&json!("z2m-garage")));
    assert!(match_mqtt(&owners, "zigbee2mqtt/bridge/state", "{}").is_empty());
    // Already configured with that base topic → hidden by the inbox.
    let mut tokens = std::collections::BTreeSet::new();
    let opts: Map<String, Value> = serde_json::from_value(json!({"base_topic": "zigbee2mqtt"})).unwrap();
    crate::discovery::option_tokens(&opts, &mut tokens);
    assert!(crate::discovery::is_configured(f, &tokens));
}
