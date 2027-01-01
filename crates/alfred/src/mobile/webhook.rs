//! `POST /api/mobile/webhook/<webhook_id>`: the phone's encrypted channel (docs/mobile-api.md › Webhook).
//!
//! Envelope `{type, encrypted: true, data: base64(nonce ‖ ciphertext ‖ tag)}`; plaintext
//! `{counter, ts, payload}` with a strictly increasing `counter` and `ts` (Unix seconds) within
//! ±[`MAX_SKEW_S`] of the hub's clock. Success replies are encrypted the same way (hub → phone key).

use super::{crypto, tracker_attrs, Device, Mobile, EVENT_ACTION, PLATFORM};
use crate::core::{Attributes, Context, State};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Allowed clock difference for the envelope timestamp (seconds).
pub const MAX_SKEW_S: i64 = 300;
/// Location fixes may be at most this old (seconds) …
pub const MAX_FIX_AGE_S: i64 = 12 * 3600;
/// … and at most this far in the future.
pub const MAX_FIX_FUTURE_S: i64 = 300;
/// Most zones returned by `get_zones` (iOS monitors at most 20 regions per app).
pub const MAX_ZONES: usize = 20;

/// HTTP status + JSON body of a webhook call.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

fn err(status: u16, code: &str, message: &str) -> Reply {
    Reply { status, body: json!({ "error": code, "message": message }) }
}

/// A tap on an action this phone was not offered (or already answered).
#[derive(Debug)]
struct UnknownAction;

impl std::fmt::Display for UnknownAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no recent notification on this phone offered that action")
    }
}

impl std::error::Error for UnknownAction {}

/// A webhook call that passed [`precheck`]: the phone and its signed-in user.
pub struct Checked {
    found: Device,
    user: crate::auth::User,
}

/// The checks before the body is read: a known phone with a live token, home-only accounts
/// at home, and the rate limits. `client` is the caller's IP (rate limit of unknown ids, by
/// [`super::rate_key`]); `remote`: the request came through the relay / Cloudflare.
pub fn precheck(m: &Arc<Mobile>, webhook_id: &str, client: &str, remote: bool) -> std::result::Result<Checked, Reply> {
    let unknown = || {
        // Unknown ids cost the caller's IP budget (guessing); they never touch the phone lock.
        if !m.unknown_limit.allow(&super::rate_key(client)) {
            return err(429, "rate_limited", "too many requests");
        }
        err(404, "not_found", "unknown webhook")
    };
    let Some(found) = m.by_webhook(webhook_id).filter(|_| webhook_id.len() >= 32) else { return Err(unknown()) };
    // The phone's token is its life: revoked ("sign out everywhere", password reset, account
    // deleted or expired) → the webhook is dead too.
    let Some((user, _)) = m.auth().ok().and_then(|a| a.token_user(&found.token_id)).filter(|(u, _)| u.id == found.user_id) else { return Err(unknown()) };
    if remote && user.local_only {
        return Err(err(403, "local_only", "this account only works at home"));
    }
    if !m.webhook_limit.allow(&found.id) {
        return Err(err(429, "rate_limited", "too many requests"));
    }
    Ok(Checked { found, user })
}

/// Process one webhook request ([`precheck`], then the body).
pub async fn handle(m: &Arc<Mobile>, webhook_id: &str, body: &[u8], client: &str, remote: bool) -> Reply {
    match precheck(m, webhook_id, client, remote) {
        Ok(c) => handle_checked(m, webhook_id, c, body, remote).await,
        Err(r) => r,
    }
}

/// Process the body of a webhook call that passed [`precheck`].
pub async fn handle_checked(m: &Arc<Mobile>, webhook_id: &str, checked: Checked, body: &[u8], remote: bool) -> Reply {
    let Checked { found, user } = checked;
    let unknown = || err(404, "not_found", "unknown webhook");
    let _g = m.lock.lock().await;
    // Fresh copy under the lock (counter); gone if revoked meanwhile.
    let Some(mut d) = m.device(&found.id) else { return unknown() };
    let Ok(env) = serde_json::from_slice::<Value>(body) else { return err(400, "invalid", "body must be JSON") };
    let ty = env.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
    if ty.is_empty() || ty.len() > 64 {
        return err(400, "invalid", "type required");
    }
    if env.get("encrypted").and_then(Value::as_bool) != Some(true) {
        return err(400, "encryption_required", "webhook bodies must be encrypted");
    }
    let Ok(keys) = m.keys(&d) else { return err(500, "error", "phone key unusable; pair again") };
    let Some(data) = env.get("data").and_then(Value::as_str) else { return err(400, "invalid", "data required") };
    let Ok(plain) = crypto::open_b64(&keys.phone_to_hub, &crypto::aad(webhook_id, &ty, false), data) else {
        return err(400, "decryption_failed", "could not decrypt (wrong key, type or corrupted data)");
    };
    let Ok(msg) = serde_json::from_slice::<Value>(&plain) else { return err(400, "invalid", "plaintext must be JSON") };
    let now = Utc::now();
    let Some(counter) = msg.get("counter").and_then(Value::as_u64) else { return err(400, "invalid", "counter required") };
    let Some(ts) = msg.get("ts").and_then(Value::as_f64) else { return err(400, "invalid", "ts required") };
    if (ts - now.timestamp() as f64).abs() > MAX_SKEW_S as f64 {
        return err(400, "stale", "ts outside the allowed window (check the phone's clock)");
    }
    if counter <= d.counter {
        return err(409, "replay", "counter must increase");
    }
    d.counter = counter;
    d.last_seen = Some(now);
    let payload = msg.get("payload").cloned().unwrap_or(json!({}));
    let result = match ty.as_str() {
        "update_location" => update_location(m, &mut d, &payload, now),
        "update_sensors" => update_sensors(m, &mut d, &payload),
        "get_zones" => Ok(get_zones(m, &d)),
        "hub_info" => hub_info(m, &d, &user, &payload, remote),
        "register_push" | "update_registration" => update_registration(m, &mut d, &payload),
        "notification_action" => notification_action(m, &mut d, &payload, now, phone_actor(m, &user, remote)),
        _ => {
            let _ = m.save_lazy(&d);
            return err(400, "unknown_type", "unknown webhook type");
        }
    };
    let _ = m.save_lazy(&d);
    match result {
        Ok(v) => {
            let enc = crypto::seal_b64(&keys.hub_to_phone, &crypto::aad(webhook_id, &ty, true), v.to_string().as_bytes());
            Reply { status: 200, body: json!({ "type": ty, "encrypted": true, "data": enc }) }
        }
        Err(e) if e.is::<UnknownAction>() => err(400, "unknown_action", &e.to_string()),
        Err(e) => err(400, "invalid", &format!("{e:#}")),
    }
}

fn num(p: &Value, k: &str) -> Option<f64> {
    p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite())
}

/// `ts` as RFC 3339 text or Unix seconds.
fn parse_ts(v: Option<&Value>) -> Option<DateTime<Utc>> {
    match v? {
        Value::String(s) => DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc)),
        Value::Number(n) => {
            let f = n.as_f64()?;
            DateTime::from_timestamp_millis((f * 1000.0) as i64)
        }
        _ => None,
    }
}

/// Zone entity for a phone's zone id (`home` or a Settings › Zones id).
fn zone_entity(m: &Mobile, zone_id: &str) -> Option<String> {
    if zone_id == "home" {
        return Some("zone.home".into());
    }
    m.hub.registry.entity_by_unique_id("zone", zone_id).map(|e| e.entity_id)
}

fn zone_id_of(z: &State) -> String {
    if z.entity_id == "zone.home" {
        "home".into()
    } else {
        z.attributes.get("id").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| z.object_id().to_owned())
    }
}

fn update_location(m: &Mobile, d: &mut Device, p: &Value, now: DateTime<Utc>) -> Result<Value> {
    let (Some(lat), Some(lon)) = (num(p, "lat"), num(p, "lon")) else { bail!("lat and lon required") };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        bail!("lat / lon out of range");
    }
    let accuracy = num(p, "accuracy_m").filter(|a| *a >= 0.0).ok_or_else(|| anyhow!("accuracy_m required"))?;
    let source = p.get("source").and_then(Value::as_str).unwrap_or("gps");
    if !matches!(source, "gps" | "significant_change" | "region" | "visit") {
        bail!("source must be gps, significant_change, region or visit");
    }
    let ts = parse_ts(p.get("ts")).ok_or_else(|| anyhow!("ts required (RFC 3339 or Unix seconds)"))?;
    if (ts - now).num_seconds() > MAX_FIX_FUTURE_S {
        return Ok(json!({ "result": "rejected", "reason": "future" }));
    }
    if (now - ts).num_seconds() > MAX_FIX_AGE_S {
        return Ok(json!({ "result": "rejected", "reason": "too_old" }));
    }
    let ts_ms = ts.timestamp_millis();
    if d.last_fix_ms.is_some_and(|last| ts_ms <= last) {
        return Ok(json!({ "result": "ignored", "reason": "out_of_order" }));
    }
    let zone_event = p.get("zone_event").filter(|v| !v.is_null()).map(|z| -> Result<(String, bool)> {
        let id = z.get("zone_id").and_then(Value::as_str).ok_or_else(|| anyhow!("zone_event.zone_id required"))?.to_owned();
        let enter = match z.get("event").and_then(Value::as_str) {
            Some("enter") => true,
            Some("exit") => false,
            _ => bail!("zone_event.event must be enter or exit"),
        };
        Ok((id, enter))
    });
    let zone_event = zone_event.transpose()?;
    let settings = m.settings();
    if accuracy > settings.min_accuracy_m && zone_event.is_none() {
        return Ok(json!({ "result": "ignored", "reason": "inaccurate" }));
    }
    let zones = m.hub.states.domain("zone");
    let mut state = match &zone_event {
        Some((zid, true)) => match zone_entity(m, zid).and_then(|e| m.hub.states.get(&e)) {
            Some(z) if z.entity_id == "zone.home" => "home".to_owned(),
            Some(z) => z.name(),
            None => crate::integrations::zone::zone_for(&zones, lat, lon, accuracy),
        },
        Some((zid, false)) => {
            let left = zone_entity(m, zid);
            let others: Vec<State> = zones.iter().filter(|z| Some(&z.entity_id) != left.as_ref()).cloned().collect();
            crate::integrations::zone::zone_for(&others, lat, lon, accuracy)
        }
        None => crate::integrations::zone::zone_for(&zones, lat, lon, accuracy),
    };
    // Connected to the home Wi-Fi: a coarse fix just outside the home radius is still home.
    if d.home_wifi && state == "not_home" && zone_event.as_ref().is_none_or(|(z, enter)| *enter || z != "home") {
        state = "home".into();
    }
    let prev = m.hub.states.get(&d.tracker).map(|s| s.state).unwrap_or_default();
    if state != prev && state != "not_home" {
        let entered = zones.iter().find(|z| (z.entity_id == "zone.home" && state == "home") || (z.entity_id != "zone.home" && z.name() == state));
        if let Some(z) = entered {
            *d.zone_hits.entry(zone_id_of(z)).or_insert(0) += 1;
        }
    }
    let mut a = tracker_attrs(d);
    a.insert("source_type".into(), json!("gps"));
    a.insert("latitude".into(), json!(lat));
    a.insert("longitude".into(), json!(lon));
    a.insert("gps_accuracy".into(), json!(accuracy));
    for (k, attr) in [("altitude", "altitude"), ("speed", "speed"), ("course", "course"), ("vertical_accuracy", "vertical_accuracy")] {
        if let Some(v) = num(p, k) {
            a.insert(attr.into(), json!(v));
        }
    }
    if let Some(b) = num(p, "battery").filter(|b| (0.0..=100.0).contains(b)) {
        d.battery = Some(b);
        set_sensor(m, d, "battery_level", &format_num(b), battery_attrs());
    }
    if let Some(b) = d.battery {
        a.insert("battery_level".into(), json!(b));
    }
    a.insert("location_source".into(), json!(source));
    a.insert("in_home_wifi".into(), json!(d.home_wifi));
    a.insert("last_fix".into(), json!(ts.to_rfc3339()));
    m.hub.set_state(&d.tracker, &state, a, Context::user(d.user_id.clone()));
    d.last_fix_ms = Some(ts_ms);
    d.last_lat = Some(lat);
    d.last_lon = Some(lon);
    d.last_accuracy = Some(accuracy);
    Ok(json!({ "result": "updated", "state": state }))
}

fn format_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v:.1}")
    }
}

fn battery_attrs() -> Attributes {
    let mut a = Attributes::new();
    a.insert("device_class".into(), json!("battery"));
    a.insert("unit_of_measurement".into(), json!("%"));
    a.insert("state_class".into(), json!("measurement"));
    a
}

const SENSORS: &[(&str, &str, &str)] = &[
    ("battery_level", "sensor", "Battery level"),
    ("battery_state", "sensor", "Battery state"),
    ("wifi_ssid", "sensor", "Wi-Fi network"),
    ("next_alarm", "sensor", "Next alarm"),
    ("activity", "sensor", "Activity"),
    ("tracking_paused", "binary_sensor", "Location tracking paused"),
];

/// Create (first time) and set a per-phone sensor (`sensor.<slug>_<key>`).
fn set_sensor(m: &Mobile, d: &Device, key: &str, state: &str, mut attrs: Attributes) {
    let Some((_, domain, label)) = SENSORS.iter().find(|(k, _, _)| *k == key) else { return };
    let id = m.hub.register_entity(PLATFORM, Some(&format!("{}_{key}", d.id)), domain, &format!("{} {key}", d.slug), Some(d.device_registry_id()), None, None);
    attrs.insert("friendly_name".into(), json!(format!("{} {label}", d.name)));
    m.hub.set_state(&id, state, attrs, Context::user(d.user_id.clone()));
}

const BATTERY_STATES: &[&str] = &["charging", "full", "unplugged", "unknown"];
const ACTIVITIES: &[&str] = &["stationary", "walking", "running", "cycling", "automotive", "unknown"];

fn enum_attrs(options: &[&str], icon: &str) -> Attributes {
    let mut a = Attributes::new();
    a.insert("device_class".into(), json!("enum"));
    a.insert("options".into(), json!(options));
    a.insert("icon".into(), json!(icon));
    a
}

fn update_sensors(m: &Mobile, d: &mut Device, p: &Value) -> Result<Value> {
    let o = p.as_object().ok_or_else(|| anyhow!("payload must be an object"))?;
    if let Some(k) = o.keys().find(|k| !SENSORS.iter().any(|(s, _, _)| s == k)) {
        bail!("unknown sensor '{k}'");
    }
    let mut updated = vec![];
    if let Some(v) = o.get("battery_level").filter(|v| !v.is_null()) {
        let b = v.as_f64().filter(|b| (0.0..=100.0).contains(b)).ok_or_else(|| anyhow!("battery_level must be 0–100"))?;
        d.battery = Some(b);
        set_sensor(m, d, "battery_level", &format_num(b), battery_attrs());
        if let Some(s) = m.hub.states.get(&d.tracker) {
            let mut a = s.attributes.clone();
            a.insert("battery_level".into(), json!(b));
            m.hub.set_state(&d.tracker, &s.state, a, Context::user(d.user_id.clone()));
        }
        updated.push("battery_level");
    }
    if let Some(v) = o.get("battery_state").filter(|v| !v.is_null()) {
        let s = v.as_str().filter(|s| BATTERY_STATES.contains(s)).ok_or_else(|| anyhow!("battery_state must be one of {BATTERY_STATES:?}"))?;
        set_sensor(m, d, "battery_state", s, enum_attrs(BATTERY_STATES, if s == "charging" { "battery-charging" } else { "battery" }));
        updated.push("battery_state");
    }
    if let Some(v) = o.get("wifi_ssid") {
        let ssid = match v {
            Value::Null => None,
            Value::String(s) if s.trim().is_empty() => None,
            Value::String(s) if s.len() <= 32 => Some(s.trim().to_owned()),
            _ => bail!("wifi_ssid must be a network name (≤ 32 bytes) or null"),
        };
        let mut a = Attributes::new();
        a.insert("icon".into(), json!(if ssid.is_some() { "wifi" } else { "wifi-off" }));
        set_sensor(m, d, "wifi_ssid", ssid.as_deref().unwrap_or("not_connected"), a);
        let home = ssid.as_ref().is_some_and(|s| m.settings().home_ssids.iter().any(|h| h == s));
        if home != d.home_wifi {
            d.home_wifi = home;
            home_wifi_hint(m, d);
        }
        updated.push("wifi_ssid");
    }
    if let Some(v) = o.get("next_alarm") {
        let state = match v {
            Value::Null => crate::core::STATE_UNKNOWN.to_owned(),
            Value::String(s) => DateTime::parse_from_rfc3339(s)
                .map_err(|_| anyhow!("next_alarm must be an ISO 8601 time"))?
                .with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            _ => bail!("next_alarm must be an ISO 8601 time or null"),
        };
        let mut a = Attributes::new();
        a.insert("device_class".into(), json!("timestamp"));
        a.insert("icon".into(), json!("alarm"));
        set_sensor(m, d, "next_alarm", &state, a);
        updated.push("next_alarm");
    }
    if let Some(v) = o.get("activity").filter(|v| !v.is_null()) {
        let s = v.as_str().filter(|s| ACTIVITIES.contains(s)).ok_or_else(|| anyhow!("activity must be one of {ACTIVITIES:?}"))?;
        set_sensor(m, d, "activity", s, enum_attrs(ACTIVITIES, if s == "automotive" { "car" } else { "walk" }));
        updated.push("activity");
    }
    if let Some(v) = o.get("tracking_paused").filter(|v| !v.is_null()) {
        let on = v.as_bool().ok_or_else(|| anyhow!("tracking_paused must be true or false"))?;
        let mut a = Attributes::new();
        a.insert("icon".into(), json!(if on { "map-marker-off" } else { "map-marker" }));
        set_sensor(m, d, "tracking_paused", if on { "on" } else { "off" }, a);
        updated.push("tracking_paused");
    }
    Ok(json!({ "result": "updated", "sensors": updated }))
}

/// Home Wi-Fi joined → the tracker is home; left → back to what the last fix says.
fn home_wifi_hint(m: &Mobile, d: &Device) {
    let cur = m.hub.states.get(&d.tracker);
    let mut a = cur.as_ref().map(|s| s.attributes.clone()).unwrap_or_else(|| tracker_attrs(d));
    a.insert("in_home_wifi".into(), json!(d.home_wifi));
    let state = if d.home_wifi {
        "home".to_owned()
    } else {
        match (d.last_lat, d.last_lon) {
            (Some(lat), Some(lon)) => crate::integrations::zone::zone_for(&m.hub.states.domain("zone"), lat, lon, d.last_accuracy.unwrap_or(0.0)),
            _ => cur.map(|s| s.state).unwrap_or_else(|| crate::core::STATE_UNKNOWN.into()),
        }
    };
    m.hub.set_state(&d.tracker, &state, a, Context::user(d.user_id.clone()));
}

/// Zones for region monitoring: home first, then the most entered, then the nearest; at most 20,
/// `priority` 1 = most important.
pub fn get_zones(m: &Mobile, d: &Device) -> Value {
    let mut zones: Vec<(State, u32, f64)> = m
        .hub
        .states
        .domain("zone")
        .into_iter()
        .filter(|z| z.attributes.get("passive").and_then(Value::as_bool) != Some(true))
        .filter(|z| z.attr_f64("latitude").is_some() && z.attr_f64("longitude").is_some())
        .map(|z| {
            let hits = d.zone_hits.get(&zone_id_of(&z)).copied().unwrap_or(0);
            let dist = match (d.last_lat, d.last_lon) {
                (Some(la), Some(lo)) => {
                    crate::integrations::zone::distance_m(la, lo, z.attr_f64("latitude").unwrap_or(0.0), z.attr_f64("longitude").unwrap_or(0.0))
                }
                _ => f64::MAX,
            };
            (z, hits, dist)
        })
        .collect();
    zones.sort_by(|a, b| {
        (b.0.entity_id == "zone.home")
            .cmp(&(a.0.entity_id == "zone.home"))
            .then(b.1.cmp(&a.1))
            .then(a.2.total_cmp(&b.2))
            .then(a.0.entity_id.cmp(&b.0.entity_id))
    });
    let total = zones.len();
    let list: Vec<Value> = zones
        .into_iter()
        .take(MAX_ZONES)
        .enumerate()
        .map(|(i, (z, _, _))| {
            json!({
                "id": zone_id_of(&z),
                "name": z.name(),
                "lat": z.attr_f64("latitude"),
                "lon": z.attr_f64("longitude"),
                "radius": z.attr_f64("radius").unwrap_or(100.0),
                "priority": i + 1,
            })
        })
        .collect();
    json!({ "zones": list, "total": total })
}

/// Proof of identity for the app, asked before it uses an address (bearer token, web UI): only
/// the paired hub can seal this reply, and the echoed random `nonce` ties it to this request (a
/// recorded reply fails). `remote`: how the request reached the hub, so the app notices that a
/// "home" address was really forwarded through remote access. `registration` is what
/// `GET /api/mobile/registration` returns: the app takes `remote_url` from here only.
fn hub_info(m: &Mobile, d: &Device, user: &crate::auth::User, p: &Value, remote: bool) -> Result<Value> {
    let nonce =
        p.get("nonce").and_then(Value::as_str).filter(|n| (16..=128).contains(&n.len())).ok_or_else(|| anyhow!("nonce required (16–128 characters)"))?;
    let mut reg = d.public(Some(user.display_name()));
    reg["hub_id"] = json!(m.hub_id);
    reg["settings"] = json!({ "min_accuracy_m": m.settings().min_accuracy_m });
    reg["remote_url"] = json!(remote_url(m));
    Ok(json!({ "nonce": nonce, "remote": remote, "registration": reg }))
}

/// The hub's current remote address without the trailing `/` (same rule as
/// `Remote::public_url`, read from its stored settings: the phone service has no handle on it).
fn remote_url(m: &Mobile) -> Option<String> {
    let stored = |k: &str| m.hub.storage.get::<Value>(k).ok().flatten().unwrap_or_default();
    let on = |v: &Value| v["enabled"].as_bool().unwrap_or(false);
    let (relay, tunnel) = (stored("remote/config"), stored("remote/cloudflare"));
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let url = match text(&tunnel["public_url"]).filter(|_| !on(&relay) && on(&tunnel)) {
        Some(u) => u,
        None => {
            let base = text(&relay["relay_url"])?;
            text(&relay["advertised_url"]).unwrap_or_else(|| alfred_tunnel::public_url(&base, relay["hub_id"].as_str().unwrap_or("")))
        }
    };
    Some(url.trim_end_matches('/').to_owned())
}

fn update_registration(m: &Mobile, d: &mut Device, p: &Value) -> Result<Value> {
    let o = p.as_object().cloned().unwrap_or_default();
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).map(str::to_owned);
    if let Some(pl) = s("push_platform") {
        if !matches!(pl.as_str(), "apns" | "fcm" | "none") {
            bail!("push_platform must be apns, fcm or none");
        }
        d.push_platform = pl;
    }
    if o.contains_key("push_token") {
        d.push_token = super::clean_push_token(o.get("push_token").and_then(Value::as_str))?;
    }
    for (k, field) in [("app_version", &mut d.app_version), ("os_version", &mut d.os_version), ("model", &mut d.model)] {
        if let Some(v) = o.get(k).and_then(Value::as_str) {
            if v.len() > 128 {
                bail!("{k} too long");
            }
            *field = v.trim().to_owned();
        }
    }
    if let Some(b) = o.get("push_e2e").and_then(Value::as_bool) {
        d.push_e2e = b;
    }
    // Device registry: firmware / model shown on the device page.
    m.hub.registry.update_device(&d.device_registry_id(), |x| {
        x.sw_version = Some(format!("{} {}", d.os, d.os_version).trim().to_owned());
        if !d.model.is_empty() {
            x.model = Some(d.model.clone());
        }
    });
    m.save(d)?;
    Ok(json!({ "result": "updated", "push": d.push_token.is_some(), "push_e2e": d.push_e2e }))
}

/// The phone's user as the actor of what its answers start (#44): their own rights, and from
/// away step-up actions are refused (a webhook carries no step-up). `None` only when pairing
/// is unavailable (no auth): then nothing is started for the phone either.
fn phone_actor(m: &Mobile, user: &crate::auth::User, remote: bool) -> Option<Arc<crate::auth::Actor>> {
    let auth = m.auth().ok()?;
    let who = auth.principal(user, &m.hub).with_remote(remote);
    let need = (remote && auth.security().step_up).then(|| crate::auth::actor::StepUpNeed {
        minutes: auth.security().step_up_minutes,
        methods: if user.mfa { vec!["password", "totp"] } else { vec!["password"] },
    });
    Some(Arc::new(crate::auth::Actor::new(who).with_step_up(need)))
}

fn notification_action(m: &Mobile, d: &mut Device, p: &Value, now: DateTime<Utc>, actor: Option<Arc<crate::auth::Actor>>) -> Result<Value> {
    let action = p.get("action").and_then(Value::as_str).map(str::trim).filter(|a| !a.is_empty() && a.len() <= 64).ok_or_else(|| anyhow!("action required"))?;
    if !super::take_pending_action(d, action, now) {
        return Err(anyhow::Error::new(UnknownAction));
    }
    let mut data = Map::new();
    data.insert("action".into(), json!(action));
    data.insert("device_id".into(), json!(d.id));
    data.insert("user_id".into(), json!(d.user_id));
    data.insert("tag".into(), p.get("tag").cloned().unwrap_or(Value::Null));
    data.insert("data".into(), p.get("data").cloned().unwrap_or(json!({})));
    if let Some(t) = p.get("reply_text").and_then(Value::as_str) {
        data.insert("reply_text".into(), json!(t.chars().take(1000).collect::<String>()));
    }
    // Automations it triggers run as the phone's user, with that user's checks (#44).
    let actor = actor.ok_or_else(|| anyhow!("phone pairing is not available"))?;
    m.hub.bus.fire(crate::core::Event::new(EVENT_ACTION, Value::Object(data), Context::user(d.user_id.clone())).with_actor(Some(actor)));
    Ok(json!({ "result": "fired" }))
}
