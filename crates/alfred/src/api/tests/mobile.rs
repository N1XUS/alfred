//! Phone app API (docs/mobile-api.md): pairing, registration, token scope, revoke, encrypted
//! webhook (replay / stale / out-of-order, location → tracker → person, sensors, zones,
//! actions), push via a fake APNs HTTP/2 server on 127.0.0.1, location privacy, retention.

use super::*;
use crate::mobile::crypto;
use crate::mobile::Mobile;
use parking_lot::Mutex;

struct Phone {
    keys: crypto::Keys,
    webhook_id: String,
    token: String,
    device_id: String,
    tracker: String,
    counter: u64,
}

const HOME: (f64, f64) = (52.37, 4.89);

async fn wait_for(f: impl Fn() -> bool) -> bool {
    for _ in 0..200 {
        if f() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    false
}

async fn pair_code(t: &T, token: &str, user_id: Option<&str>) -> (StatusCode, Value) {
    let body = match user_id {
        Some(u) => json!({ "user_id": u, "local_url": "http://alfred.local:8123" }),
        None => json!({ "local_url": "http://alfred.local:8123" }),
    };
    call(t, "POST", "/api/mobile/pair", Some(token), Some(body), None).await
}

async fn register(t: &T, code: &str, name: &str, push_token: Option<&str>) -> (StatusCode, Value, [u8; 32]) {
    let secret = [7u8; 32];
    let phone_pub = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(secret)).to_bytes();
    let body = json!({
        "pair_code": code, "device_name": name, "model": "iPhone16,2", "os": "iOS", "os_version": "18.2",
        "app_version": "1.0.0", "app_id": "app.alfred.ios", "push_platform": "apns", "push_token": push_token,
        "phone_pub": base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, phone_pub),
    });
    let (st, v) = call(t, "POST", "/api/mobile/register", None, Some(body), None).await;
    (st, v, secret)
}

/// Pair + register a phone for `user_token`'s user.
async fn add_phone(t: &T, user_token: &str, name: &str, push_token: Option<&str>) -> Phone {
    let (st, p) = pair_code(t, user_token, None).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let code = p["payload"]["pair_code"].as_str().unwrap().to_owned();
    let hub_pub = crypto::parse_pub(p["payload"]["hub_pub"].as_str().unwrap()).unwrap();
    let (st, r, secret) = register(t, &code, name, push_token).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    Phone {
        keys: crypto::derive(&secret, &hub_pub).unwrap(),
        webhook_id: r["webhook_id"].as_str().unwrap().into(),
        token: r["token"].as_str().unwrap().into(),
        device_id: r["device_id"].as_str().unwrap().into(),
        tracker: r["device_tracker"].as_str().unwrap().into(),
        counter: 0,
    }
}

fn envelope(ph: &Phone, ty: &str, counter: u64, ts: i64, payload: Value) -> Value {
    let plain = json!({ "counter": counter, "ts": ts, "payload": payload });
    json!({ "type": ty, "encrypted": true, "data": crypto::seal_b64(&ph.keys.phone_to_hub, &crypto::aad(&ph.webhook_id, ty, false), plain.to_string().as_bytes()) })
}

async fn post_hook(t: &T, ph: &Phone, body: Value) -> (StatusCode, Value) {
    call(t, "POST", &format!("/api/mobile/webhook/{}", ph.webhook_id), None, Some(body), None).await
}

/// Send an encrypted webhook call; decrypt a success reply.
async fn hook(t: &T, ph: &mut Phone, ty: &str, payload: Value) -> (StatusCode, Value) {
    ph.counter += 1;
    let (st, v) = post_hook(t, ph, envelope(ph, ty, ph.counter, Utc::now().timestamp(), payload)).await;
    if st != StatusCode::OK {
        return (st, v);
    }
    assert_eq!(v["encrypted"], true);
    let plain = crypto::open_b64(&ph.keys.hub_to_phone, &crypto::aad(&ph.webhook_id, ty, true), v["data"].as_str().unwrap()).unwrap();
    (st, serde_json::from_slice(&plain).unwrap())
}

fn fix(lat: f64, lon: f64, acc: f64, ts: chrono::DateTime<Utc>) -> Value {
    json!({ "lat": lat, "lon": lon, "accuracy_m": acc, "source": "gps", "ts": ts.to_rfc3339(), "battery": 80 })
}

use chrono::Utc;

fn mobile_setup() -> T {
    let t = setup();
    crate::integrations::zone::sync(&t.state.hub);
    t
}

fn bob_id(t: &T) -> String {
    t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap().id
}

#[tokio::test]
async fn pairing_codes_are_single_use_expire_and_bind_the_user() {
    let t = mobile_setup();
    let bob = bob_id(&t);
    let admin_id = t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap().id;
    // A member pairs only their own phone.
    let (st, v) = pair_code(&t, &t.user, Some(&admin_id)).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "mobile.pair.others_admin_only");
    let (st, p) = pair_code(&t, &t.user, None).await;
    assert_eq!(st, StatusCode::OK);
    let qr: Value = serde_json::from_str(p["qr"].as_str().unwrap()).unwrap();
    assert_eq!(qr["v"], 1);
    assert_eq!(qr["local_url"], "http://alfred.local:8123");
    assert_eq!(crypto::parse_pub(qr["hub_pub"].as_str().unwrap()).unwrap().len(), 32);
    assert!(qr["hub_id"].as_str().is_some_and(|h| !h.is_empty()));
    assert!(qr.get("remote_url").is_none(), "no remote access configured");
    let code = qr["pair_code"].as_str().unwrap().to_owned();

    // Unknown code.
    let (st, v, _) = register(&t, "nope", "Bob's iPhone", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "mobile.pair.invalid");
    // Bad input does not use up the code.
    let (st, _) = call(&t, "POST", "/api/mobile/register", None, Some(json!({ "pair_code": code, "device_name": "x", "phone_pub": "short" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, r, _) = register(&t, &code, "Bob's iPhone", None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["user"]["id"], bob);
    assert!(r["webhook_id"].as_str().unwrap().len() >= 43, "32+ random bytes");
    // Used.
    let (st, v, _) = register(&t, &code, "Again", None).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.pair.invalid")));

    // Expired.
    let (_, p) = pair_code(&t, &t.user, None).await;
    Mobile::of(&t.state.hub).expire_pairs();
    let (st, v, _) = register(&t, p["payload"]["pair_code"].as_str().unwrap(), "Late", None).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.pair.expired")));

    // An admin's code for Bob registers Bob's phone, not the admin's.
    let (st, p) = pair_code(&t, &t.admin, Some(&bob)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, r, _) = register(&t, p["payload"]["pair_code"].as_str().unwrap(), "Bob's iPad", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["user"]["id"], bob);
    let m = Mobile::of(&t.state.hub);
    assert!(m.devices().iter().all(|d| d.user_id == bob));
}

#[tokio::test]
async fn phone_token_scope_list_rename_revoke() {
    let t = mobile_setup();
    let ph = add_phone(&t, &t.user, "Bob's iPhone", Some("aa11")).await;
    let mine = add_phone(&t, &t.admin, "Admin phone", None).await;
    // The phone token works on the normal API as Bob …
    let (st, _) = call(&t, "GET", "/api/states", Some(&ph.token), None, None).await;
    assert_eq!(st, StatusCode::OK);
    // … and on the phone-only endpoint; a browser session does not.
    let (st, v) = call(&t, "GET", "/api/mobile/registration", Some(&ph.token), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["id"], ph.device_id);
    assert!(v.get("webhook_id").is_none() && v.get("phone_pub").is_none() && v.get("push_token").is_none(), "no secrets: {v}");
    assert!(v["remote_url"].is_null(), "no remote access yet: {v}");
    // Remote access set up after pairing: the phone learns the address from its registration.
    let tunnel = json!({ "enabled": true, "token": "eyJhIjoiZmFrZWFjY291bnQiLCJ0IjoiZmFrZXR1bm5lbCIsInMiOiJmYWtlc2VjcmV0In0FAKE", "public_url": "https://home.example.test/", "binary_path": "/nonexistent/cloudflared" });
    make_owner(&t);
    let (st, cf) = call(&t, "PUT", "/api/remote/cloudflare", Some(&t.admin), Some(tunnel), None).await;
    assert_eq!(st, StatusCode::OK, "{cf}");
    let (_, v) = call(&t, "GET", "/api/mobile/registration", Some(&ph.token), None, None).await;
    assert_eq!(v["remote_url"], "https://home.example.test", "{v}");
    let (st, _) = call(&t, "GET", "/api/mobile/registration", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Not listed among Bob's access tokens (managed in Settings › Phones).
    let (_, toks) = call(&t, "GET", "/api/auth/tokens", Some(&t.user), None, None).await;
    assert!(!toks.to_string().contains("Phone: "), "{toks}");

    // Users see their own phones, admins all.
    let (_, l) = call(&t, "GET", "/api/mobile/devices", Some(&t.user), None, None).await;
    assert_eq!(l.as_array().unwrap().len(), 1);
    assert_eq!(l[0]["model"], "iPhone16,2");
    assert_eq!(l[0]["push"], true);
    let (_, l) = call(&t, "GET", "/api/mobile/devices", Some(&t.admin), None, None).await;
    assert_eq!(l.as_array().unwrap().len(), 2);
    let (st, _) = call(&t, "DELETE", &format!("/api/mobile/devices/{}", mine.device_id), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "Bob can't revoke the admin's phone");

    // Rename.
    let (st, v) = call(&t, "PATCH", &format!("/api/mobile/devices/{}", ph.device_id), Some(&t.user), Some(json!({ "name": "Work phone" })), None).await;
    assert_eq!((st, v["name"].as_str()), (StatusCode::OK, Some("Work phone")));
    assert_eq!(t.state.hub.states.get(&ph.tracker).unwrap().attributes["friendly_name"], "Work phone");
    let svc = format!("mobile_{}", Mobile::of(&t.state.hub).device(&ph.device_id).unwrap().slug);
    assert!(t.state.hub.services.handler("notify", &svc).is_some());

    // Revoke: token dead, webhook gone, push token deleted, tracker unavailable, service removed.
    let (st, _) = call(&t, "DELETE", &format!("/api/mobile/devices/{}", ph.device_id), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "GET", "/api/states", Some(&ph.token), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let mut ph = ph;
    let (st, _) = hook(&t, &mut ph, "get_zones", json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(Mobile::of(&t.state.hub).device(&ph.device_id).is_none());
    assert_eq!(t.state.hub.states.get(&ph.tracker).unwrap().state, "unavailable");
    assert!(t.state.hub.services.handler("notify", &svc).is_none());
}

#[tokio::test]
async fn webhook_requires_encryption_and_refuses_replays() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    // Plain body.
    let (st, v) = post_hook(&t, &ph, json!({ "type": "get_zones", "data": {} })).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("encryption_required")));
    // Sealed for another type (AAD) or with the wrong key.
    let mut e = envelope(&ph, "get_zones", 1, Utc::now().timestamp(), json!({}));
    e["type"] = json!("update_sensors");
    let (st, v) = post_hook(&t, &ph, e).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("decryption_failed")));
    // Stale or far-future envelope time.
    let (st, v) = post_hook(&t, &ph, envelope(&ph, "get_zones", 1, Utc::now().timestamp() - 600, json!({}))).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("stale")));
    let (st, _) = post_hook(&t, &ph, envelope(&ph, "get_zones", 1, Utc::now().timestamp() + 600, json!({}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Works once; the same message again is a replay.
    let e = envelope(&ph, "get_zones", 5, Utc::now().timestamp(), json!({}));
    let (st, _) = post_hook(&t, &ph, e.clone()).await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = post_hook(&t, &ph, e).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::CONFLICT, Some("replay")));
    ph.counter = 5;
    let (st, v) = hook(&t, &mut ph, "nonsense", json!({})).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("unknown_type")));
    // Unknown webhook ids: 404, then rate limited per IP.
    let fake = Phone { webhook_id: "x".repeat(43), ..ph };
    let mut last = StatusCode::OK;
    for _ in 0..40 {
        last = post_hook(&t, &fake, json!({})).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn location_updates_tracker_and_person() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let hub = t.state.hub.clone();
    // Linked to a new person "Bob" with the user id.
    assert!(wait_for(|| hub.states.get("person.bob").is_some()).await);
    let entry = t.state.integrations.entries().into_iter().find(|e| e.domain == "person").unwrap();
    assert_eq!(entry.options["user_id"], bob_id(&t));
    assert!(entry.options["device_trackers"].as_str().unwrap().contains(&ph.tracker));

    let now = Utc::now();
    let (st, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.0003, HOME.1, 15.0, now - chrono::Duration::seconds(30))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "result": "updated", "state": "home" }));
    let tr = hub.states.get(&ph.tracker).unwrap();
    assert_eq!(tr.state, "home");
    assert_eq!(
        (tr.attributes["gps_accuracy"].as_f64(), tr.attributes["battery_level"].as_f64(), tr.attributes["source_type"].as_str()),
        (Some(15.0), Some(80.0), Some("gps"))
    );
    assert!(wait_for(|| hub.states.get("person.bob").is_some_and(|p| p.state == "home")).await);
    assert!(hub.states.get("sensor.bob_s_iphone_battery_level").is_some_and(|s| s.state == "80" && s.attributes["device_class"] == "battery"));

    // Out of order (older than the last applied fix): dropped.
    let (_, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 10.0, now - chrono::Duration::seconds(60))).await;
    assert_eq!(v["reason"], "out_of_order");
    // Too inaccurate: ignored; old or future fixes: rejected.
    let (_, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 900.0, now)).await;
    assert_eq!(v["reason"], "inaccurate");
    let (_, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 10.0, now - chrono::Duration::hours(13))).await;
    assert_eq!(v["reason"], "too_old");
    let (_, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 10.0, now + chrono::Duration::hours(1))).await;
    assert_eq!(v["reason"], "future");
    assert_eq!(hub.states.get(&ph.tracker).unwrap().state, "home");

    // Leaves: away; enters a zone by region event even with a coarse fix.
    let (_, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 20.0, now)).await;
    assert_eq!(v["state"], "not_home");
    assert!(wait_for(|| hub.states.get("person.bob").is_some_and(|p| p.state == "not_home")).await);
    crate::integrations::zone::create(&hub, serde_json::from_value(json!({ "name": "Work", "latitude": 52.0, "longitude": 4.0, "radius": 200 })).unwrap())
        .unwrap();
    let mut p = fix(52.004, 4.0, 1500.0, now + chrono::Duration::seconds(1));
    p["zone_event"] = json!({ "zone_id": "work", "event": "enter" });
    p["source"] = json!("region");
    let (_, v) = hook(&t, &mut ph, "update_location", p).await;
    assert_eq!(v["state"], "Work");
    let mut p = fix(52.0, 4.0, 1500.0, now + chrono::Duration::seconds(2));
    p["zone_event"] = json!({ "zone_id": "work", "event": "exit" });
    let (_, v) = hook(&t, &mut ph, "update_location", p).await;
    assert_eq!(v["state"], "not_home", "exit wins over a fix still inside the radius");
    assert_eq!(Mobile::of(&hub).device(&ph.device_id).unwrap().zone_hits.get("work"), Some(&1));
}

#[tokio::test]
async fn sensors_and_home_wifi_hint() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let hub = t.state.hub.clone();
    let (st, _) = call(&t, "PUT", "/api/mobile/settings", Some(&t.user), Some(json!({ "home_ssids": ["HomeNet"] })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "admin only");
    let (st, v) = call(
        &t,
        "PUT",
        "/api/mobile/settings",
        Some(&t.admin),
        Some(json!({ "home_ssids": ["HomeNet", " "], "min_accuracy_m": 150, "location_retention_days": 30 })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["home_ssids"], json!(["HomeNet"]));

    // Away by GPS first.
    let (_, v) = hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 20.0, Utc::now())).await;
    assert_eq!(v["state"], "not_home");
    let (st, v) = hook(&t, &mut ph, "update_sensors", json!({ "battery_level": 55, "battery_state": "charging", "wifi_ssid": "HomeNet", "next_alarm": "2026-12-14T06:30:00+01:00", "activity": "stationary", "tracking_paused": false })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["sensors"].as_array().unwrap().len(), 6);
    let s = |id: &str| hub.states.get(id).unwrap_or_else(|| panic!("{id}"));
    assert_eq!(s("sensor.bob_s_iphone_battery_level").state, "55");
    assert_eq!(s("sensor.bob_s_iphone_battery_state").attributes["device_class"], "enum");
    assert_eq!(s("sensor.bob_s_iphone_wifi_ssid").state, "HomeNet");
    let alarm = s("sensor.bob_s_iphone_next_alarm");
    assert_eq!((alarm.state.as_str(), alarm.attributes["device_class"].as_str()), ("2026-12-14T05:30:00Z", Some("timestamp")));
    assert_eq!(s("sensor.bob_s_iphone_activity").state, "stationary");
    assert_eq!(s("binary_sensor.bob_s_iphone_tracking_paused").state, "off");
    // Home Wi-Fi: home; leaving it falls back to the last fix.
    assert_eq!(s(&ph.tracker).state, "home");
    assert_eq!(s(&ph.tracker).attributes["in_home_wifi"], true);
    hook(&t, &mut ph, "update_sensors", json!({ "wifi_ssid": null })).await;
    assert_eq!(s(&ph.tracker).state, "not_home");
    assert_eq!(s("sensor.bob_s_iphone_wifi_ssid").state, "not_connected");
    let (st, _) = hook(&t, &mut ph, "update_sensors", json!({ "battery_level": 120 })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = hook(&t, &mut ph, "update_sensors", json!({ "steps": 3 })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn zones_for_region_monitoring_are_prioritised() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let hub = t.state.hub.clone();
    for i in 0..24 {
        crate::integrations::zone::create(
            &hub,
            serde_json::from_value(json!({ "name": format!("Z{i:02}"), "latitude": 50.0 + i as f64 * 0.1, "longitude": 4.0, "radius": 100 })).unwrap(),
        )
        .unwrap();
    }
    crate::integrations::zone::create(&hub, serde_json::from_value(json!({ "name": "Quiet", "latitude": 50.0, "longitude": 4.0, "passive": true })).unwrap())
        .unwrap();
    // Last fix near Z10; Z20 visited most.
    let (_, v) = hook(&t, &mut ph, "update_location", fix(50.9995, 4.0, 10.0, Utc::now())).await;
    assert_eq!(v["state"], "Z10");
    {
        let m = Mobile::of(&hub);
        let mut d = m.device(&ph.device_id).unwrap();
        d.zone_hits.insert("z20".into(), 9);
        m.save(&d).unwrap();
    }
    let (st, v) = hook(&t, &mut ph, "get_zones", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let z = v["zones"].as_array().unwrap();
    assert_eq!(z.len(), 20);
    assert_eq!(v["total"], 25, "home + 24, passive left out");
    assert_eq!((z[0]["id"].as_str(), z[0]["priority"].as_u64()), (Some("home"), Some(1)));
    assert_eq!(z[1]["id"], "z20", "most entered");
    assert_eq!(z[2]["id"], "z10", "entered once, nearest");
    assert_eq!(z[3]["id"], "z09", "then by distance");
    assert!(z[0]["lat"].is_number() && z[0]["radius"].is_number());
}

#[tokio::test]
async fn registration_update_and_action_event() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let (_, v) = hook(&t, &mut ph, "register_push", json!({ "push_token": "abcdef0123", "app_version": "1.1.0" })).await;
    assert_eq!(v["push"], true);
    let d = Mobile::of(&t.state.hub).device(&ph.device_id).unwrap();
    assert_eq!((d.push_token.as_deref(), d.app_version.as_str()), (Some("abcdef0123"), "1.1.0"));
    let (st, _) = hook(&t, &mut ph, "update_registration", json!({ "push_token": "bad token!" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    push_actions(&t, &ph, json!([{ "id": "LOCK", "title": "Lock" }])).await;
    let mut rx = t.state.hub.bus.subscribe();
    let (_, v) = hook(&t, &mut ph, "notification_action", json!({ "action": "LOCK", "tag": "front_door", "data": { "entity_id": "lock.front" } })).await;
    assert_eq!(v["result"], "fired");
    let ev = loop {
        let ev = crate::core::bus::recv(&mut rx).await.unwrap();
        if ev.event_type == crate::mobile::EVENT_ACTION {
            break ev;
        }
    };
    assert_eq!(ev.data["action"], "LOCK");
    assert_eq!(ev.data["device_id"], ph.device_id);
    assert_eq!(ev.data["tag"], "front_door");
    assert_eq!(ev.data["data"]["entity_id"], "lock.front");
    assert_eq!(ev.context.user_id.as_deref(), Some(bob_id(&t).as_str()));
}

/// The documented automation example: "door left open → Lock action → lock.lock".
#[tokio::test]
async fn action_event_triggers_an_automation() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", Some("aa11")).await;
    let hub = t.state.hub.clone();
    hub.set_state("input_boolean.locked", "off", Default::default(), crate::core::Context::new());
    t.state.engine.start().await.unwrap();
    let auto = json!({
        "id": "lock_from_phone", "alias": "Lock from phone",
        "triggers": [{ "trigger": "event", "event_type": "mobile_notification_action", "event_data": { "action": "LOCK" } }],
        "actions": [{ "action": "input_boolean.turn_on", "target": { "entity_id": "input_boolean.locked" } }],
    });
    let calls = Arc::new(Mutex::new(0));
    let c2 = calls.clone();
    hub.register_service(
        "input_boolean",
        "turn_on",
        "x",
        "x",
        json!({}),
        Arc::new(move |_h, _c| {
            let c = c2.clone();
            Box::pin(async move {
                *c.lock() += 1;
                Ok(Value::Null)
            })
        }),
    );
    let (st, v) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(auto), None).await;
    assert!(st.is_success(), "{v}");
    push_actions(&t, &ph, json!([{ "id": "OTHER", "title": "Other" }])).await;
    push_actions(&t, &ph, json!([{ "id": "LOCK", "title": "Lock" }])).await;
    hook(&t, &mut ph, "notification_action", json!({ "action": "OTHER" })).await;
    hook(&t, &mut ph, "notification_action", json!({ "action": "LOCK", "tag": "door" })).await;
    assert!(wait_for(|| *calls.lock() == 1).await, "the LOCK action ran the automation once");
}

/// Fake APNs: records (path, headers, body) and answers 410 for tokens starting with `dead`.
async fn fake_apns() -> (String, Arc<Mutex<Vec<(String, axum::http::HeaderMap, Value)>>>) {
    let seen: Arc<Mutex<Vec<(String, axum::http::HeaderMap, Value)>>> = Default::default();
    let s2 = seen.clone();
    let app = axum::Router::new().route(
        "/3/device/{token}",
        axum::routing::post(move |axum::extract::Path(tok): axum::extract::Path<String>, req: axum::extract::Request| {
            let seen = s2.clone();
            async move {
                assert_eq!(req.version(), axum::http::Version::HTTP_2, "APNs is HTTP/2 only");
                let (parts, body) = req.into_parts();
                let bytes = body.collect().await.unwrap().to_bytes();
                seen.lock().push((tok.clone(), parts.headers, serde_json::from_slice(&bytes).unwrap()));
                if tok.starts_with("dead") {
                    (StatusCode::GONE, axum::Json(json!({ "reason": "Unregistered", "timestamp": 0 })))
                } else {
                    (StatusCode::OK, axum::Json(json!({})))
                }
            }
        }),
    );
    (crate::testkit::serve_url(app).await, seen)
}

#[tokio::test]
async fn push_via_apns_plain_encrypted_and_dead_tokens() {
    let t = mobile_setup();
    let (base, seen) = fake_apns().await;
    let m = Mobile::of(&t.state.hub);
    m.set_apns_base_for_tests(Some(base));
    let ph = add_phone(&t, &t.user, "Bob's iPhone", Some("aa11bb22")).await;
    let dead = add_phone(&t, &t.admin, "Old phone", Some("dead0001")).await;
    let svc = format!("mobile_{}", m.device(&ph.device_id).unwrap().slug);
    let data = |v: Value| v.as_object().cloned().unwrap();
    // Not set up yet.
    let r = t.state.hub.call_service("notify", &svc, Default::default(), data(json!({ "message": "hi" })), crate::core::Context::new()).await;
    assert!(r.unwrap_err().to_string().contains("not set up"));

    let (pem, public) = crate::mobile::tests::test_p8();
    let (st, v) = call(
        &t,
        "PUT",
        "/api/mobile/settings",
        Some(&t.admin),
        Some(json!({ "apns": { "key_id": "K1", "team_id": "T1", "bundle_id": "app.alfred.ios", "environment": "sandbox", "key_p8": pem } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["apns"]["key_set"], true);
    assert!(!v.to_string().contains("PRIVATE KEY"), "write-only");
    let (_, g) = call(&t, "GET", "/api/mobile/settings", Some(&t.admin), None, None).await;
    assert!(g.get("apns").and_then(|a| a.get("key_p8")).is_none());
    // Saving again without the key keeps it.
    let (_, v) = call(
        &t,
        "PUT",
        "/api/mobile/settings",
        Some(&t.admin),
        Some(json!({ "apns": { "key_id": "K1", "team_id": "T1", "bundle_id": "app.alfred.ios", "environment": "sandbox" } })),
        None,
    )
    .await;
    assert_eq!(v["apns"]["configured"], true);

    // Encrypted (default).
    let msg = json!({ "message": "Front door left open", "title": "Door", "data": { "url": "#/entity/lock.front", "actions": [{ "id": "LOCK", "title": "Lock" }], "tag": "front_door", "critical": true } });
    t.state.hub.call_service("notify", &svc, Default::default(), data(msg.clone()), crate::core::Context::new()).await.unwrap();
    let (tok, h, body) = seen.lock().last().cloned().unwrap();
    assert_eq!(tok, "aa11bb22");
    assert_eq!(h["apns-topic"], "app.alfred.ios");
    assert_eq!(h["apns-push-type"], "alert");
    assert_eq!(h["apns-collapse-id"], "front_door");
    let jwt = h["authorization"].to_str().unwrap().strip_prefix("bearer ").unwrap().to_owned();
    let (hdr, claims) = crate::mobile::tests::verify_jwt(&jwt, &public);
    assert_eq!((hdr["alg"].as_str(), hdr["kid"].as_str(), claims["iss"].as_str()), (Some("ES256"), Some("K1"), Some("T1")));
    assert!(!body.to_string().contains("Front door"), "{body}");
    assert_eq!(body["aps"]["mutable-content"], 1);
    assert_eq!(body["aps"]["interruption-level"], "critical");
    assert_eq!(body["aps"]["category"], "ALFRED_ACTIONS");
    let inner: Value =
        serde_json::from_slice(&crypto::open_b64(&ph.keys.push, &crypto::push_aad(&ph.device_id), body["alfred_enc"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!((inner["title"].as_str(), inner["body"].as_str()), (Some("Door"), Some("Front door left open")));
    assert_eq!(inner["data"]["actions"][0]["id"], "LOCK");

    // Plain mode per phone.
    let (st, _) = call(&t, "PATCH", &format!("/api/mobile/devices/{}", ph.device_id), Some(&t.user), Some(json!({ "push_e2e": false })), None).await;
    assert_eq!(st, StatusCode::OK);
    t.state.hub.call_service("notify", &svc, Default::default(), data(msg), crate::core::Context::new()).await.unwrap();
    let (_, h2, body) = seen.lock().last().cloned().unwrap();
    assert_eq!(body["aps"]["alert"]["body"], "Front door left open");
    assert_eq!(h2["authorization"], h["authorization"], "provider token cached");

    // 410 Unregistered drops the token; notify.mobile_all reports it.
    let r = t.state.hub.call_service("notify", "mobile_all", Default::default(), data(json!({ "message": "All" })), crate::core::Context::new()).await.unwrap();
    assert_eq!(r.response["sent"], 1, "{}", r.response);
    assert_eq!(r.response["errors"].as_array().unwrap().len(), 1);
    assert!(m.device(&dead.device_id).unwrap().push_token.is_none());
    assert!(m.device(&ph.device_id).unwrap().push_token.is_some());
    // Test push from Settings.
    let (st, v) = call(&t, "POST", &format!("/api/mobile/devices/{}/test", ph.device_id), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn location_visibility_strips_coordinates() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let hub = t.state.hub.clone();
    hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 20.0, Utc::now())).await;
    assert!(wait_for(|| hub.states.get("person.bob").is_some_and(|p| p.attributes.contains_key("latitude"))).await);
    let get = |id: String| {
        let t = &t;
        async move { call(t, "GET", &format!("/api/states/{id}"), Some(&t.admin), None, None).await.1 }
    };
    assert!(get("person.bob".into()).await["attributes"]["latitude"].is_number(), "default: everyone");
    for (vis, shown) in [("only_me", false), ("admins", true), ("only_me", false)] {
        let (st, _) = call(&t, "PUT", "/api/mobile/privacy", Some(&t.user), Some(json!({ "visibility": vis })), None).await;
        assert_eq!(st, StatusCode::OK);
        for id in ["person.bob".to_owned(), ph.tracker.clone()] {
            let v = get(id.clone()).await;
            assert_eq!(v["attributes"]["latitude"].is_number(), shown, "{vis} {id}: {v}");
            assert_eq!(v["state"], "not_home", "state stays visible");
        }
    }
    let (_, v) = call(&t, "GET", "/api/mobile/privacy", Some(&t.user), None, None).await;
    assert_eq!(v["visibility"], "only_me");
    let (_, all) = call(&t, "GET", "/api/states", Some(&t.admin), None, None).await;
    let p = all.as_array().unwrap().iter().find(|s| s["entity_id"] == "person.bob").unwrap();
    assert!(p["attributes"].get("latitude").is_none() && p["attributes"].get("gps_accuracy").is_none());
    // The owner's phone token still sees its own coordinates (owner; tracker listed).
    let mut st = hub.states.get(&ph.tracker).unwrap();
    let bob = t.state.auth.user(&bob_id(&t)).unwrap();
    assert!(!hub.location_privacy.redact(&t.state.principal(&bob), &mut st));
    // History and the assistant tool are stripped too.
    hub.storage
        .history_append(&[(
            ph.tracker.clone(),
            crate::core::storage::HistoryPoint {
                state: "not_home".into(),
                attributes: hub.states.get(&ph.tracker).unwrap().attributes,
                last_changed: Utc::now(),
            },
        )])
        .unwrap();
    let (_, h) = call(&t, "GET", &format!("/api/history?entity_id={}", ph.tracker), Some(&t.admin), None, None).await;
    let pts = h[&ph.tracker].as_array().unwrap();
    assert!(!pts.is_empty() && pts.iter().all(|p| p["attributes"].get("latitude").is_none()), "{h}");
    let admin = t.state.auth.users().into_iter().find(|u| u.username == "admin").unwrap();
    let mut grant = crate::ai::tools::Grant::assistant(
        &crate::ai::Caller { who: Some(t.state.principal(&admin)), user_id: Some(admin.id.clone()), ..Default::default() },
        &Default::default(),
    );
    grant.level = crate::ai::tools::Level::Read;
    let out = t.state.ai.toolbox.call(&grant, "get_state", json!({ "entity_id": "person.bob" }), Default::default()).await.into_result().unwrap();
    assert!(out["attributes"].get("latitude").is_none(), "{out}");
    let out = t.state.ai.toolbox.call(&grant, "list_phones", json!({}), Default::default()).await.into_result().unwrap();
    assert_eq!(out["count"], 1);
    assert!(!out.to_string().contains(&ph.webhook_id) && !out.to_string().contains("token\":\""), "{out}");
}

#[tokio::test]
async fn retention_purge_drops_old_tracker_points_and_strips_persons() {
    let t = mobile_setup();
    let ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let hub = t.state.hub.clone();
    assert!(wait_for(|| hub.states.get("person.bob").is_some()).await);
    let point = |days: i64| crate::core::storage::HistoryPoint {
        state: "not_home".into(),
        attributes: json!({ "latitude": 1.0, "longitude": 2.0, "gps_accuracy": 5.0, "source": "x" }).as_object().cloned().unwrap(),
        last_changed: Utc::now() - chrono::Duration::days(days),
    };
    hub.storage
        .history_append(&[(ph.tracker.clone(), point(40)), (ph.tracker.clone(), point(2)), ("person.bob".into(), point(40)), ("person.bob".into(), point(2))])
        .unwrap();
    let n = Mobile::of(&hub).purge_locations(Utc::now()).unwrap();
    assert_eq!(n, 2);
    let since = Utc::now() - chrono::Duration::days(100);
    let tr = hub.storage.history(&ph.tracker, since, Utc::now(), 100).unwrap();
    assert_eq!(tr.len(), 1, "old tracker point deleted");
    let p = hub.storage.history("person.bob", since, Utc::now(), 100).unwrap();
    assert_eq!(p.len(), 2, "person history kept (home / away) …");
    assert!(p[0].attributes.get("latitude").is_none() && p[0].attributes["source"] == "x", "… without old coordinates");
    assert!(p[1].attributes.get("latitude").is_some());
}

// ------------------------------------------------------------------ security review 2026-12-13

fn owner(t: &T) -> (crate::auth::User, String) {
    let auth = &t.state.auth;
    let mut o = auth.create_user("olga", "password123", "Olga", true).unwrap();
    o.role = crate::auth::Role::Owner;
    auth.save_user(&o).unwrap();
    let tok = auth.issue(&o.id, "t", TokenKind::Session).unwrap();
    auth.mark_step_up(&tok);
    (o, tok)
}

/// A phone token acts as its user: an admin must not mint one for the owner (or manage the owner's phones).
#[tokio::test]
async fn admins_cannot_pair_or_manage_the_owners_phones() {
    let t = mobile_setup();
    let (o, otok) = owner(&t);
    let (st, v) = pair_code(&t, &t.admin, Some(&o.id)).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "mobile.pair.not_manageable");
    let ph = add_phone(&t, &otok, "Olga's iPhone", None).await;
    let (_, l) = call(&t, "GET", "/api/mobile/devices", Some(&t.admin), None, None).await;
    assert!(!l.to_string().contains(&ph.device_id), "admin does not list the owner's phone: {l}");
    for (m, uri, body) in [
        ("DELETE", format!("/api/mobile/devices/{}", ph.device_id), None),
        ("PATCH", format!("/api/mobile/devices/{}", ph.device_id), Some(json!({ "name": "x" }))),
    ] {
        let (st, _) = call(&t, m, &uri, Some(&t.admin), body, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{m}");
    }
    assert!(Mobile::of(&t.state.hub).device(&ph.device_id).is_some());
    // The owner manages everyone's phones; admins still pair members' phones.
    let bobs = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let (_, l) = call(&t, "GET", "/api/mobile/devices", Some(&otok), None, None).await;
    assert_eq!(l.as_array().unwrap().len(), 2);
    let (st, _) = call(&t, "DELETE", &format!("/api/mobile/devices/{}", bobs.device_id), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
}

/// One member cannot use up the hub-wide cap of open pair codes.
#[tokio::test]
async fn open_pair_codes_are_capped_per_user() {
    let t = mobile_setup();
    for _ in 0..5 {
        assert_eq!(pair_code(&t, &t.user, None).await.0, StatusCode::OK);
    }
    assert_eq!(pair_code(&t, &t.user, None).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(pair_code(&t, &t.admin, None).await.0, StatusCode::OK, "others still pair");
}

/// "Sign out everywhere", a deleted account: the phone's token is gone, so is its webhook.
#[tokio::test]
async fn webhook_dies_with_the_phone_token() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let (st, _) = hook(&t, &mut ph, "get_zones", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "POST", "/api/auth/revoke_all", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&t, "GET", "/api/states", Some(&ph.token), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = hook(&t, &mut ph, "notification_action", json!({ "action": "UNLOCK" })).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    let (st, _) = hook(&t, &mut ph, "update_location", fix(HOME.0, HOME.1, 10.0, Utc::now())).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// Phone tokens and guest-link sessions cannot mint credentials that outlive them.
#[tokio::test]
async fn phone_tokens_and_guest_links_cannot_mint_credentials() {
    let t = mobile_setup();
    let ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let (st, _) = call(&t, "POST", "/api/auth/tokens", Some(&ph.token), Some(json!({ "name": "keep" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "a stolen phone must not mint a token that survives revoking it");
    let (st, _) = pair_code(&t, &ph.token, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "POST", "/api/auth/revoke_all", Some(&ph.token), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // The normal API still works.
    let (st, _) = call(&t, "GET", "/api/states", Some(&ph.token), None, None).await;
    assert_eq!(st, StatusCode::OK);

    let exp = (Utc::now() + chrono::Duration::days(2)).to_rfc3339();
    let (st, r) = call(&t, "POST", "/api/guest_links", Some(&t.admin), Some(json!({ "name": "Sitter", "expires_at": exp })), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, r) = call(&t, "POST", "/api/guest/redeem", None, Some(json!({ "code": r["code"] })), Some("192.168.1.30:5000")).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, _) = pair_code(&t, r["token"].as_str().unwrap(), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "a guest link must not turn into a phone that outlives it");
}

/// Configure the fake APNs and push `actions` to `ph` through its notify service.
async fn push_actions(t: &T, ph: &Phone, actions: Value) {
    let m = Mobile::of(&t.state.hub);
    let (base, _seen) = fake_apns().await;
    m.set_apns_base_for_tests(Some(base));
    let (pem, _) = crate::mobile::tests::test_p8();
    let (st, v) = call(
        t,
        "PUT",
        "/api/mobile/settings",
        Some(&t.admin),
        Some(json!({ "apns": { "key_id": "K1", "team_id": "T1", "bundle_id": "app.alfred.ios", "environment": "sandbox", "key_p8": pem } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let svc = format!("mobile_{}", m.device(&ph.device_id).unwrap().slug);
    let data = json!({ "message": "Front door open", "data": { "actions": actions, "tag": "door" } }).as_object().cloned().unwrap();
    t.state.hub.call_service("notify", &svc, Default::default(), data, crate::core::Context::new()).await.unwrap();
}

/// Members cannot fire arbitrary events; a phone may only answer actions of notifications it got.
#[tokio::test]
async fn notification_actions_must_answer_a_sent_notification() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", Some("aa11bb22")).await;
    let (st, v) = hook(&t, &mut ph, "notification_action", json!({ "action": "UNLOCK" })).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("unknown_action")), "{v}");
    push_actions(&t, &ph, json!([{ "id": "LOCK", "title": "Lock" }, { "id": "IGNORE", "title": "Ignore" }])).await;
    let (st, v) = hook(&t, &mut ph, "notification_action", json!({ "action": "UNLOCK" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "not offered: {v}");
    let (st, v) = hook(&t, &mut ph, "notification_action", json!({ "action": "LOCK", "tag": "door" })).await;
    assert_eq!((st, v["result"].as_str()), (StatusCode::OK, Some("fired")), "{v}");
    let (st, _) = hook(&t, &mut ph, "notification_action", json!({ "action": "IGNORE" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "one answer per notification");
    // Another phone cannot answer Bob's notification.
    let mut other = add_phone(&t, &t.admin, "Admin phone", Some("cc33")).await;
    let (st, _) = hook(&t, &mut other, "notification_action", json!({ "action": "LOCK" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

/// Templates are a read path too: coordinates of someone who chose "only me" stay hidden.
#[tokio::test]
async fn templates_respect_location_privacy() {
    let t = mobile_setup();
    let mut ph = add_phone(&t, &t.user, "Bob's iPhone", None).await;
    let hub = t.state.hub.clone();
    hook(&t, &mut ph, "update_location", fix(HOME.0 + 0.05, HOME.1, 20.0, Utc::now())).await;
    assert!(wait_for(|| hub.states.get("person.bob").is_some_and(|p| p.attributes.contains_key("latitude"))).await);
    let tpl = format!(
        "{{{{ state_attr('person.bob', 'latitude') }}}}|{{{{ states.person.bob.attributes.latitude }}}}|{{{{ expand('{0}') | map(attribute='attributes') | map(attribute='longitude') | list }}}}|{{{{ states.device_tracker | map(attribute='attributes') | map(attribute='gps_accuracy') | select('defined') | list }}}}|{{{{ is_state_attr('{0}', 'gps_accuracy', 20.0) }}}}",
        ph.tracker
    );
    let render = || {
        let (t, tpl) = (&t, tpl.clone());
        async move {
            let (st, v) = call(t, "POST", "/api/template", Some(&t.admin), Some(json!({ "template": tpl })), None).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            v["result"].as_str().unwrap().to_owned()
        }
    };
    let out = render().await;
    assert!(out.contains("52.4") && out.contains("4.89") && out.contains("20.0") && out.ends_with("True"), "default (everyone): {out}");
    let (st, _) = call(&t, "PUT", "/api/mobile/privacy", Some(&t.user), Some(json!({ "visibility": "only_me" })), None).await;
    assert_eq!(st, StatusCode::OK);
    let out = render().await;
    assert!(!out.contains("52.4") && !out.contains("4.89") && !out.contains("20.0") && out.ends_with("False"), "only me: {out}");
    // Automations (the hub itself) still see everything.
    let all = crate::template::render(&hub, &format!("{{{{ state_attr('{}', 'latitude') }}}}", ph.tracker), &Default::default()).unwrap();
    assert!(all.starts_with("52.4"), "{all}");
}

#[tokio::test]
async fn cloudflare_status_for_non_admins_is_a_summary() {
    let t = mobile_setup();
    let (_, v) = call(&t, "GET", "/api/remote/cloudflare", Some(&t.user), None, None).await;
    for k in ["binary", "binary_path", "arch", "version", "restarts", "logs"] {
        assert!(v.get(k).is_none(), "{k}: {v}");
    }
    assert!(v.get("status").is_some());
    let (_, v) = call(&t, "GET", "/api/remote/cloudflare", Some(&t.admin), None, None).await;
    assert!(v.get("arch").is_some() && v.get("logs").is_some());
}

// ------------------------------------------------------------ short codes

fn lookup_hex(short: &str) -> String {
    hex::encode(crate::mobile::short_code::lookup_id(&crate::mobile::short_code::normalize(short).unwrap()))
}

/// `POST /api/mobile/pair/lookup` with the status, `Retry-After` and body.
async fn lookup(t: &T, short: &str) -> (StatusCode, Option<String>, Value) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/mobile/pair/lookup")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "lookup": lookup_hex(short) }).to_string()))
        .unwrap();
    let res = t.app.clone().oneshot(req).await.unwrap();
    let (st, ra) = (res.status(), res.headers().get("retry-after").map(|v| v.to_str().unwrap().to_owned()));
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, ra, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn short_code_lookup_returns_the_qr_payload_once() {
    let t = mobile_setup();
    let (st, p) = pair_code(&t, &t.user, None).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let short = p["short_code"].as_str().unwrap().to_owned();
    assert!(short.len() == 9 && short.as_bytes()[4] == b'-', "{short}");
    assert_eq!(p["short_locked_until"], Value::Null);
    let hub_pub = crypto::parse_pub(p["payload"]["hub_pub"].as_str().unwrap()).unwrap();
    let canon = crate::mobile::short_code::normalize(&short).unwrap();
    assert_eq!(p["check_code"].as_str().unwrap(), crate::mobile::short_code::check_code(&hub_pub, &canon));

    // Typed in lower case without the dash: same lookup id.
    let (st, _, v) = lookup(&t, &short.to_lowercase().replace('-', "")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // Exactly what the QR holds: no short code, check code or other secrets.
    assert_eq!(v, p["payload"]);
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    let mut keys = keys;
    keys.sort();
    assert_eq!(keys, ["hub_id", "hub_pub", "local_url", "name", "pair_code", "v"]);
    // The short code is used up; the session's pair code still registers.
    let (st, _, v2) = lookup(&t, &short).await;
    assert_eq!((st, v2["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.pair.short_invalid")));
    let (st, r, _) = register(&t, v["pair_code"].as_str().unwrap(), "Bob's iPhone", None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    // Garbage input: the same generic answer.
    let (st, v) = call(&t, "POST", "/api/mobile/pair/lookup", None, Some(json!({ "lookup": "zz" })), None).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.pair.short_invalid")));
}

#[tokio::test]
async fn short_code_dies_with_its_session_and_expires() {
    let t = mobile_setup();
    // Registered by QR first: the short code of that session is gone too.
    let (_, p) = pair_code(&t, &t.user, None).await;
    let (st, _, _) = register(&t, p["payload"]["pair_code"].as_str().unwrap(), "QR phone", None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, v) = lookup(&t, p["short_code"].as_str().unwrap()).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.pair.short_invalid")));
    // Expired: the same answer as unknown (nothing tells them apart).
    let (_, p) = pair_code(&t, &t.user, None).await;
    Mobile::of(&t.state.hub).expire_pairs();
    let (st, _, v) = lookup(&t, p["short_code"].as_str().unwrap()).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.pair.short_invalid")));
}

#[tokio::test]
async fn short_code_failures_are_limited_per_address_with_retry_after() {
    use crate::mobile::{LookupError, SHORT_IP_FAILS, SHORT_WINDOW_S};
    let t = mobile_setup();
    let (_, p) = pair_code(&t, &t.user, None).await;
    let good = lookup_hex(p["short_code"].as_str().unwrap());
    for _ in 0..SHORT_IP_FAILS {
        let (st, ra, _) = lookup(&t, "2222-2222").await;
        assert_eq!((st, ra), (StatusCode::FORBIDDEN, None));
    }
    let (st, ra, v) = lookup(&t, "2222-2222").await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["i18n"]["message"], "mobile.pair.short_wait");
    assert!(v["i18n"]["params"]["seconds"].as_i64().is_some_and(|s| s > 0), "{v}");
    let secs: i64 = ra.unwrap().parse().unwrap();
    assert!(secs > 0 && secs <= SHORT_WINDOW_S, "{secs}");
    // Blocked even with the right code (no oracle for a blocked address) …
    let (st, _, _) = lookup(&t, p["short_code"].as_str().unwrap()).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    // … other addresses are not; after the window this one is back.
    let m = Mobile::of(&t.state.hub);
    let now = Utc::now();
    assert_eq!(m.lookup_short("00", "10.0.0.9", now), Err(LookupError::Invalid));
    assert!(m.lookup_short(&good, "10.0.0.9", now).is_ok());
}

#[tokio::test]
async fn short_code_global_failure_budget_invalidates_open_codes() {
    use crate::mobile::{LookupError, SHORT_GLOBAL_FAILS, SHORT_LOCK_S};
    let t = mobile_setup();
    let m = Mobile::of(&t.state.hub);
    let (_, p) = pair_code(&t, &t.user, None).await;
    let good = lookup_hex(p["short_code"].as_str().unwrap());
    assert_eq!(m.open_short_codes(), 1);
    let now = Utc::now();
    // Many addresses, one guess each: per-address limits never trigger, the hub-wide budget does.
    for i in 0..SHORT_GLOBAL_FAILS - 1 {
        assert_eq!(m.lookup_short("00", &format!("10.1.0.{i}"), now), Err(LookupError::Invalid));
    }
    assert_eq!(m.lookup_short("00", "10.2.0.1", now), Err(LookupError::Locked(SHORT_LOCK_S)));
    // Locked: even the right code, from a fresh address, is refused (429 + Retry-After over HTTP).
    assert!(matches!(m.lookup_short(&good, "10.3.0.1", now), Err(LookupError::Locked(_))));
    let (st, ra, v) = lookup(&t, p["short_code"].as_str().unwrap()).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert!(ra.unwrap().parse::<i64>().unwrap() > 0);
    // The dialog learns about it; new pairings get a QR only.
    let (st, s) = call(&t, "GET", "/api/mobile/pair/status", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(s["short_locked_until"].is_string(), "{s}");
    let (st, p2) = pair_code(&t, &t.user, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!((p2["short_code"].clone(), p2["check_code"].clone()), (Value::Null, Value::Null));
    assert!(p2["short_locked_until"].is_string());
    // The open short code was invalidated; its QR still works.
    assert_eq!(m.open_short_codes(), 0);
    let (st, _, _) = register(&t, p["payload"]["pair_code"].as_str().unwrap(), "QR still fine", None).await;
    assert_eq!(st, StatusCode::OK);
    // The lock ends by itself.
    let later = now + chrono::Duration::seconds(SHORT_LOCK_S + 1);
    assert_eq!(m.short_locked_until(later), None);
    assert_eq!(m.lookup_short(&good, "10.3.0.1", later), Err(LookupError::Invalid));
}

/// #53: members may push to their own phones and (not critical) to all phones;
/// critical alerts and other people's phones need an admin, or an automation.
#[tokio::test]
async fn members_push_only_own_phones_and_never_critical() {
    let t = mobile_setup();
    let (base, seen) = fake_apns().await;
    let m = Mobile::of(&t.state.hub);
    m.set_apns_base_for_tests(Some(base));
    let (pem, _) = crate::mobile::tests::test_p8();
    let (st, v) = call(
        &t,
        "PUT",
        "/api/mobile/settings",
        Some(&t.admin),
        Some(json!({ "apns": { "key_id": "K1", "team_id": "T1", "bundle_id": "app.alfred.ios", "environment": "sandbox", "key_p8": pem } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let bob = add_phone(&t, &t.user, "Bob's iPhone", Some("b0b0")).await;
    let anna = add_phone(&t, &t.admin, "Admin's iPhone", Some("ad01")).await;
    let svc = |ph: &Phone| format!("/api/services/notify/mobile_{}", m.device(&ph.device_id).unwrap().slug);
    let plain = json!({ "message": "hi" });
    let critical = json!({ "message": "Tap to unlock", "data": { "critical": true } });
    let sent = || seen.lock().len();

    // Member: own phone yes, critical no, someone else's phone no.
    let (st, v) = call(&t, "POST", &svc(&bob), Some(&t.user), Some(plain.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(sent(), 1);
    let (st, v) = call(&t, "POST", &svc(&bob), Some(&t.user), Some(critical.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "mobile.notify.critical_admin_only", "{v}");
    let (st, v) = call(&t, "POST", &svc(&anna), Some(&t.user), Some(plain.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "mobile.notify.not_your_phone", "{v}");
    // mobile_all: not critical yes (every phone), critical no.
    let (st, v) = call(&t, "POST", "/api/services/notify/mobile_all", Some(&t.user), Some(critical.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(sent(), 1, "nothing pushed");
    let (st, v) = call(&t, "POST", "/api/services/notify/mobile_all", Some(&t.user), Some(plain.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(sent(), 3);

    // Buttons on everyone's phones would be answered with each person's own rights.
    let button = json!({ "message": "Dinner?", "data": { "actions": [{ "id": "UNLOCK", "title": "OK" }] } });
    let (st, v) = call(&t, "POST", "/api/services/notify/mobile_all", Some(&t.user), Some(button.clone()), None).await;
    assert_eq!((st, v["i18n"]["message"].as_str()), (StatusCode::FORBIDDEN, Some("mobile.notify.actions_admin_only")), "{v}");
    assert_eq!(sent(), 3);
    assert!(crate::mobile::sender_check(&t.state.hub, Some("x"), "notify", "mobile_all", button.as_object().unwrap()).is_err());

    // Admin: anything.
    let (st, v) = call(&t, "POST", &svc(&bob), Some(&t.admin), Some(critical.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = call(&t, "POST", "/api/services/notify/mobile_all", Some(&t.admin), Some(critical.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // Hub / automations (no user in the context): anything.
    let data = critical.as_object().cloned().unwrap();
    let svc_name = format!("mobile_{}", m.device(&anna.device_id).unwrap().slug);
    t.state.hub.call_service("notify", &svc_name, Default::default(), data, crate::core::Context::new()).await.unwrap();
    assert_eq!(sent(), 7);
    // An automation started by a member's tag scan runs as that member: the critical
    // alert (not theirs to send) does not go out; the same automation run by the hub does.
    let a = json!({ "id": "crit", "alias": "crit", "triggers": [{ "platform": "tag", "tag_id": "panic" }],
        "actions": [{ "service": format!("notify.{svc_name}"), "data": { "message": "Panic button", "data": { "critical": true } } }] });
    let (st, v) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(a), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = call(&t, "POST", "/api/events/tag_scanned", Some(&t.user), Some(json!({ "tag_id": "panic" })), None).await;
    assert_eq!(st, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(sent(), 7, "the member's run may not send a critical alert");
    t.state.hub.bus.fire(crate::core::Event::new("tag_scanned", json!({ "tag_id": "panic" }), crate::core::Context::new()));
    assert!(wait_for(|| seen.lock().len() == 8).await, "a hub run pushed the critical alert");
    assert_eq!(seen.lock().last().unwrap().0, "ad01");
    // Same rule at the gate the assistant / MCP / voice use.
    let bob_user = t.state.auth.users().into_iter().find(|u| u.username == "bob").unwrap();
    let p = t.state.principal(&bob_user);
    let crit = critical.as_object().cloned().unwrap();
    assert!(p.check_call(&t.state.hub, "notify", "mobile_all", &Default::default(), &crit).is_err());
    assert!(p.check_call(&t.state.hub, "notify", &svc_name, &Default::default(), plain.as_object().unwrap()).is_err());
    assert!(p.check_call(&t.state.hub, "notify", "mobile_all", &Default::default(), plain.as_object().unwrap()).is_ok());
}

/// Send an encrypted webhook call through the remote-access relay (from away).
async fn hook_relay(t: &T, ph: &mut Phone, ty: &str, payload: Value) -> StatusCode {
    ph.counter += 1;
    let body = envelope(ph, ty, ph.counter, Utc::now().timestamp(), payload);
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/mobile/webhook/{}", ph.webhook_id))
        .header("content-type", "application/json")
        .header(alfred_tunnel::proto::VIA_HEADER, "relay")
        .body(Body::from(body.to_string()))
        .unwrap();
    t.app.clone().oneshot(req).await.unwrap().status()
}

/// A notification answer starts its automation as the phone's user (#44): the user's own
/// rights apply to every step, and from away unlocking / disarming / opening an entry is
/// refused (a phone webhook has no step-up).
#[tokio::test]
async fn notification_actions_run_as_the_phones_user() {
    let t = mobile_setup();
    roles_home(&t);
    let hub = t.state.hub.clone();
    t.state.engine.start().await.unwrap();
    let lock = |hub: &Arc<crate::core::Hub>| hub.states.get("lock.front").unwrap().state;
    let auto = json!({
        "id": "unlock_from_phone", "alias": "Unlock from phone", "mode": "queued",
        "triggers": [{ "trigger": "event", "event_type": "mobile_notification_action", "event_data": { "action": "UNLOCK" } }],
        "actions": [{ "action": "light.turn_on", "target": { "entity_id": "light.hall" } }, { "action": "lock.unlock", "target": { "entity_id": "lock.front" } }],
    });
    let (st, v) = call(&t, "POST", "/api/automations", Some(&t.admin), Some(auto), None).await;
    assert!(st.is_success(), "{v}");

    // Bob (member, no lock grant): the automation stops at the unlock step.
    let mut bob = add_phone(&t, &t.user, "Bob's iPhone", Some("b0b1")).await;
    push_actions(&t, &bob, json!([{ "id": "UNLOCK", "title": "Unlock" }])).await;
    let (st, v) = hook(&t, &mut bob, "notification_action", json!({ "action": "UNLOCK" })).await;
    assert_eq!((st, v["result"].as_str()), (StatusCode::OK, Some("fired")), "wire protocol unchanged: {v}");
    assert!(wait_for(|| hub.states.get("light.hall").unwrap().state == "on").await, "allowed step ran");
    assert!(wait_for(|| t.state.engine.traces("unlock_from_phone").last().is_some_and(|tr| json!(tr)["outcome"] == "error")).await);
    assert_eq!(lock(&hub), "locked", "a member's phone cannot unlock through an automation");

    // The admin's phone from away: refused before the first step (no step-up on a webhook).
    hub.states.set("light.hall", "off", Default::default(), false, crate::core::Context::new());
    let mut anna = add_phone(&t, &t.admin, "Admin's iPhone", Some("ad02")).await;
    push_actions(&t, &anna, json!([{ "id": "UNLOCK", "title": "Unlock" }])).await;
    assert_eq!(hook_relay(&t, &mut anna, "notification_action", json!({ "action": "UNLOCK" })).await, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!((lock(&hub).as_str(), hub.states.get("light.hall").unwrap().state.as_str()), ("locked", "off"), "nothing ran from away");

    // The admin's phone at home: runs.
    push_actions(&t, &anna, json!([{ "id": "UNLOCK", "title": "Unlock" }])).await;
    let (st, _) = hook(&t, &mut anna, "notification_action", json!({ "action": "UNLOCK" })).await;
    assert_eq!(st, StatusCode::OK);
    assert!(wait_for(|| lock(&hub) == "unlocked").await, "admin at home unlocks");
}

/// All clear (docs/all-clear.md): a phone gets what its user may see, buttons for what they may
/// control; a tap fixes as that user, only what the notice was about, and reports back.
#[tokio::test]
async fn all_clear_buttons_fix_as_the_phones_user() {
    use crate::all_clear::{AllClear, Mode, Settings};
    use crate::integrations::helpers_ext::testutil::{set, virtual_entity};
    let t = mobile_setup();
    let hub = t.state.hub.clone();
    for (id, state, name) in [("lock.front", "unlocked", "Front door"), ("light.hall", "on", "Hall"), ("light.attic", "off", "Attic")] {
        virtual_entity(&hub, id, state, json!({ "friendly_name": name }));
    }
    let mut bob = add_phone(&t, &t.user, "Bob's iPhone", Some("b0b1")).await;
    let anna = add_phone(&t, &t.admin, "Admin's iPhone", Some("ad02")).await;
    push_actions(&t, &bob, json!([])).await;
    let (base, seen) = fake_apns().await;
    Mobile::of(&hub).set_apns_base_for_tests(Some(base));
    for p in [&bob, &anna] {
        Mobile::of(&hub).set_push_e2e(&p.device_id, false).await.unwrap();
    }
    let last = |token: &str| seen.lock().iter().rev().find(|x| x.0 == token).map(|x| x.2.clone());
    let actions = |v: &Value| v["alfred"]["actions"].as_array().cloned().unwrap_or_default();

    let ac = AllClear::start(hub.clone(), t.state.auth.clone());
    ac.run(Mode::Away, &Settings::default()).await;
    let a = last("ad02").unwrap();
    assert_eq!(a["aps"]["alert"]["title"], "Everyone left: 2 things to check");
    let titles: Vec<Value> = actions(&a).iter().map(|x| x["title"].clone()).collect();
    assert_eq!(titles, ["Lock Front door", "Turn off Hall"]);
    let b = last("b0b1").unwrap();
    assert_eq!(b["aps"]["alert"]["body"], "Not locked: Front door. Lights on: Hall.");
    assert_eq!(actions(&b).len(), 1, "a member without the lock grant gets no lock button: {b}");
    assert_eq!(seen.lock().len(), 2, "one each");

    // Someone came home and lit the attic: the button is not about that.
    set(&hub, "light.attic", "on");
    let id = actions(&b)[0]["id"].as_str().unwrap().to_owned();
    // An event fired by hand carries no phone user.
    hub.bus.fire(crate::core::Event::new(
        crate::mobile::EVENT_ACTION,
        json!({ "action": id.replace(":light", ":lock"), "device_id": bob.device_id }),
        crate::core::Context::new(),
    ));
    let (st, v) = hook(&t, &mut bob, "notification_action", json!({ "action": id })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(wait_for(|| seen.lock().len() == 3).await);
    let b = last("b0b1").unwrap();
    assert_eq!(b["aps"]["alert"]["body"], "Not locked: Front door. Done: Hall.");
    let state = |e: &str| hub.states.get(e).unwrap().state;
    assert_eq!((state("light.hall").as_str(), state("light.attic").as_str(), state("lock.front").as_str()), ("off", "on", "unlocked"));
}
