use super::*;
use crate::api::REDACTED;
use crate::core::{storage::Storage, Context};

#[test]
fn sensitive_key_names() {
    for k in [
        "password",
        "api_key",
        "apiKey",
        "localKey",
        "local_key",
        "token",
        "access_token",
        "refreshToken",
        "client_secret",
        "pin",
        "pin_code",
        "alarmPin",
        "cookie",
        "set-cookie",
        "auth",
        "authorization",
        "credentials",
        "totp_secret",
        "otp",
        "webhook_id",
        "webhookId",
        "session_id",
        "passphrase",
        "key",
        "psk",
    ] {
        assert!(is_sensitive_key(k), "{k} should be secret");
    }
    for k in ["author", "host", "port", "ping", "spin", "keyboard", "monkey_count", "entity_id", "name", "mac", "ip_address", "passive", "bypass"] {
        assert!(!is_sensitive_key(k), "{k} should not be secret");
    }
}

#[test]
fn redact_masks_keys_schema_values_urls_and_coordinates() {
    let schema = json!({"properties": {"code": {"type": "string", "format": "password"}, "host": {"type": "string"}}});
    let mut v = json!({
        "host": "192.168.1.20",
        "code": "1234",
        "nested": {"alarmPin": 4321, "list": ["has SECRETVAL inside"], "token_set": true, "oauth2": {"linked": true, "access_token": "abc"}},
        "stream": "rtsp://admin:hunter2@10.0.0.5:554/live",
        "yaml": "devices:\n  - host: a\n    password: pw1\n",
        "attributes": {"latitude": 52.520008, "longitude": 13.404954, "friendly_name": "Home"},
        "author": "Jane",
        "none": null,
    });
    redact(&mut v, Some(&schema), &["SECRETVAL".to_owned()]);
    assert_eq!(v["host"], "192.168.1.20");
    assert_eq!(v["code"], REDACTED);
    assert_eq!(v["nested"]["alarmPin"], REDACTED);
    assert_eq!(v["nested"]["list"][0], format!("has {REDACTED} inside"));
    assert_eq!(v["nested"]["token_set"], true, "booleans carry no secret");
    assert_eq!(v["nested"]["oauth2"]["linked"], true, "objects are walked, not blanked");
    assert_eq!(v["nested"]["oauth2"]["access_token"], REDACTED);
    assert_eq!(v["stream"], "rtsp://***@10.0.0.5:554/live");
    assert!(!v["yaml"].as_str().unwrap().contains("pw1"), "{v}");
    assert_eq!(v["attributes"]["latitude"], 52.5);
    assert_eq!(v["attributes"]["longitude"], 13.4);
    assert_eq!(v["author"], "Jane");
    assert!(v["none"].is_null());
}

#[test]
fn redact_text_masks_log_secrets() {
    let s = redact_text("auth with Bearer abcdef123 token=xyz pin: 9876 id 0123456789abcdef0123456789abcdef at http://u:p@cam/x ok");
    for leak in ["abcdef123", "xyz", "9876", "0123456789abcdef0123456789abcdef", "u:p@"] {
        assert!(!s.contains(leak), "{leak} in {s}");
    }
    assert!(s.contains("ok") && s.contains("cam/x"), "{s}");
}

#[test]
fn filename_shape() {
    let n = filename("device", "abc/../x");
    assert!(n.starts_with("alfred-diagnostics-device-abcx-") && n.ends_with(".json"), "{n}");
    assert!(filename("hub", "").starts_with("alfred-diagnostics-hub-2"));
}

#[tokio::test]
async fn device_and_hub_bundles_are_redacted() {
    let (storage, dir) = Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let engine = crate::automation::Engine::new(hub.clone());
    let im = IntegrationManager::new(hub.clone());
    let mut cfg = hub.core_config();
    (cfg.latitude, cfg.longitude, cfg.location_name) = (48.858370, 2.294481, "12 Secret Street".into());
    hub.set_core_config(cfg).unwrap();
    // Broker on a closed local port: the entry exists, never connects.
    let opts = json!({"host": "127.0.0.1", "port": 1, "username": "u", "password": "hunter22"}).as_object().cloned().unwrap();
    let _ = im.create_entry_with_id("m1", "mqtt", "Broker", opts).await;
    assert!(im.entry("m1").is_some());
    let dev = hub.registry.upsert_device(crate::core::registry::Device {
        id: "dev1".into(),
        name: "Porch sensor".into(),
        platform: "mqtt".into(),
        ..Default::default()
    });
    let eid = hub.register_entity("mqtt", Some("m1:porch"), "sensor", "Porch temperature", Some(dev.id.clone()), None, None);
    let attrs = json!({"unit_of_measurement": "°C", "access_token": "tok123456", "latitude": 48.85837, "note": "pw is hunter22"}).as_object().cloned().unwrap();
    hub.states.set(&eid, "21.5", attrs, false, Context::new());

    let v = device(&hub, &engine, &im, "dev1").expect("device bundle");
    assert_eq!(v["kind"], "device");
    assert_eq!(v["device"]["name"], "Porch sensor");
    assert_eq!(v["config_entry"]["entry_id"], "m1", "{v}");
    assert_eq!(v["config_entry"]["domain"], "mqtt");
    let e = &v["entities"][0];
    assert_eq!(e["entity_id"], eid);
    assert_eq!(e["state"], "21.5");
    assert_eq!(e["attributes"]["access_token"], REDACTED);
    assert_eq!(e["attributes"]["latitude"], 48.9);
    assert!(e["history_24h"].is_object(), "{e}");
    // Someone's whereabouts (a phone tracker / person with a privacy rule) leave no coordinates at all.
    hub.location_privacy.set_rules(
        [(eid.clone(), crate::core::privacy::Rule { owner: "u1".into(), visibility: crate::core::privacy::Visibility::OnlyMe })].into_iter().collect(),
    );
    let v = device(&hub, &engine, &im, "dev1").expect("device bundle");
    assert!(v["entities"][0]["attributes"].get("latitude").is_none(), "{v}");
    hub.location_privacy.set_rules(Default::default());
    let s = v.to_string();
    assert!(!s.contains("hunter22") && !s.contains("tok123456"), "{s}");
    assert!(device(&hub, &engine, &im, "nope").is_none());

    let h = super::hub(&hub, &engine, &im, HubExtras::default());
    assert_eq!(h["kind"], "hub");
    assert_eq!(h["system"]["version"], hub.version);
    assert_eq!(h["counts"]["devices"], 1);
    assert_eq!(h["config"]["core"]["latitude"], 48.9);
    assert_eq!(h["config"]["core"]["longitude"], 2.3);
    assert!(h["integrations"].as_array().unwrap().iter().any(|e| e["entry_id"] == "m1"), "{h}");
    assert!(h["repairs"]["issues"].is_array());
    let s = h.to_string();
    assert!(!s.contains("Secret Street") && !s.contains("hunter22") && !s.contains("48.858"), "{s}");

    let c = config_entry(&im, "m1").await.unwrap();
    assert_eq!(c["kind"], "config_entry");
    assert_eq!(c["entry"]["options"]["password"], REDACTED);
    assert!(c["logs"].is_array());
    assert!(!c.to_string().contains("hunter22"));
    assert!(config_entry(&im, "nope").await.is_err());
}
