//! Zones, persons and device trackers.
//!
//! - `zone` (auto): `zone.home` from the core config (radius `home_radius`), the
//!   zones added in Settings › Zones (stored `zones/<id>`, REST `/api/zones`, docs/map.md)
//!   and `device_tracker.see` (mobile apps report GPS / location names).
//! - `person` (entries): `person.<name>` following one or more device trackers.

use super::{Integration, Meta, SetupCtx};
use crate::core::{slugify, value_to_list, Attributes, Context, Hub, State};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

const HOME_RADIUS: f64 = 100.0;
/// Zone radius bounds in metres (home and added zones).
pub const MIN_RADIUS: f64 = 1.0;
pub const MAX_RADIUS: f64 = 100_000.0;
const K_ZONES: &str = "zones/";

/// A zone added in Settings › Zones (`zone.<slug>`; HA's storage zones).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneCfg {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default = "default_radius")]
    pub radius: f64,
    #[serde(default)]
    pub icon: Option<String>,
    /// Passive zones never become a tracker's state (only automations use them).
    #[serde(default)]
    pub passive: bool,
}

fn default_radius() -> f64 {
    HOME_RADIUS
}

impl ZoneCfg {
    /// Trim and check: a name, coordinates in range, radius within bounds.
    pub fn validate(&mut self) -> Result<()> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() || self.name.chars().count() > 100 {
            bail!("zone name required (at most 100 characters)");
        }
        if !self.latitude.is_finite() || !self.longitude.is_finite() || !(-90.0..=90.0).contains(&self.latitude) || !(-180.0..=180.0).contains(&self.longitude)
        {
            bail!("latitude / longitude out of range");
        }
        if !(MIN_RADIUS..=MAX_RADIUS).contains(&self.radius) {
            bail!("radius must be {MIN_RADIUS}–{MAX_RADIUS} m");
        }
        self.icon = self.icon.take().map(|i| i.trim().to_owned()).filter(|i| !i.is_empty() && i.len() <= 64);
        Ok(())
    }
}

/// Stored zones, by name.
pub fn list(hub: &Hub) -> Result<Vec<ZoneCfg>> {
    let mut v: Vec<ZoneCfg> = hub.storage.scan::<ZoneCfg>(K_ZONES)?.into_iter().map(|(_, z)| z).collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    Ok(v)
}

/// Save a new zone (id from its name, made unique) and publish its state.
pub fn create(hub: &Hub, mut z: ZoneCfg) -> Result<ZoneCfg> {
    z.validate()?;
    let base = match slugify(&z.name) {
        s if s.is_empty() || s == "home" => "zone".to_owned(),
        s => s,
    };
    let mut id = base.clone();
    let mut n = 2;
    while hub.storage.get::<ZoneCfg>(&format!("{K_ZONES}{id}"))?.is_some() {
        id = format!("{base}_{n}");
        n += 1;
    }
    z.id = id;
    hub.storage.set(&format!("{K_ZONES}{}", z.id), &z)?;
    sync(hub);
    Ok(z)
}

/// Replace a stored zone (`None` when there is none with this id).
pub fn update(hub: &Hub, id: &str, mut z: ZoneCfg) -> Result<Option<ZoneCfg>> {
    let key = format!("{K_ZONES}{id}");
    if hub.storage.get::<ZoneCfg>(&key)?.is_none() {
        return Ok(None);
    }
    z.validate()?;
    z.id = id.to_owned();
    hub.storage.set(&key, &z)?;
    sync(hub);
    Ok(Some(z))
}

/// Delete a stored zone and its entity.
pub fn delete(hub: &Hub, id: &str) -> Result<bool> {
    let key = format!("{K_ZONES}{id}");
    if hub.storage.get::<ZoneCfg>(&key)?.is_none() {
        return Ok(false);
    }
    hub.storage.delete(&key)?;
    if let Some(e) = hub.registry.entity_by_unique_id("zone", id) {
        hub.states.remove(&e.entity_id, Context::new());
        hub.registry.remove_entity(&e.entity_id);
    }
    sync(hub);
    Ok(true)
}

fn zone_attrs(z: &ZoneCfg) -> Attributes {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(z.name));
    a.insert("latitude".into(), json!(z.latitude));
    a.insert("longitude".into(), json!(z.longitude));
    a.insert("radius".into(), json!(z.radius));
    a.insert("passive".into(), json!(z.passive));
    a.insert("icon".into(), json!(z.icon.clone().unwrap_or_else(|| "map-marker-radius".into())));
    a.insert("editable".into(), json!(true));
    a.insert("id".into(), json!(z.id));
    a
}

/// Publish `zone.home` and every stored zone; the state is the number of persons inside.
pub fn sync(hub: &Hub) {
    let persons = hub.states.domain("person");
    let home = home_zone_attrs(hub);
    hub.set_state("zone.home", &persons.iter().filter(|p| p.state == "home").count().to_string(), home, Context::new());
    for z in list(hub).unwrap_or_default() {
        let entity_id = hub.register_entity("zone", Some(&z.id), "zone", &z.name, None, None, None);
        let attrs = zone_attrs(&z);
        let probe = State {
            entity_id: entity_id.clone(),
            state: String::new(),
            attributes: attrs.clone(),
            last_changed: chrono::Utc::now(),
            last_updated: chrono::Utc::now(),
            context: Context::new(),
        };
        let inside = persons.iter().filter(|p| in_zone(p, &probe)).count();
        let cur = hub.states.get(&entity_id);
        let state = inside.to_string();
        if cur.is_some_and(|c| c.state == state && c.attributes == attrs) {
            continue;
        }
        hub.set_state(&entity_id, &state, attrs, Context::new());
    }
}

/// Great-circle distance in meters.
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().min(1.0).asin()
}

/// Zone state for a GPS fix: `home`, another zone's name, or `not_home`.
/// The smallest matching zone wins.
pub fn zone_for(zones: &[State], lat: f64, lon: f64, accuracy: f64) -> String {
    let mut best: Option<(f64, String)> = None;
    for z in zones {
        if z.attributes.get("passive").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let (Some(zl), Some(zo)) = (z.attr_f64("latitude"), z.attr_f64("longitude")) else { continue };
        let radius = z.attr_f64("radius").unwrap_or(HOME_RADIUS);
        if distance_m(lat, lon, zl, zo) - accuracy.max(0.0) <= radius && best.as_ref().is_none_or(|(r, _)| radius < *r) {
            let name = if z.entity_id == "zone.home" { "home".to_owned() } else { z.name() };
            best = Some((radius, name));
        }
    }
    best.map(|(_, n)| n).unwrap_or_else(|| "not_home".into())
}

/// Is a person / device_tracker state inside `zone`? GPS attributes
/// (latitude/longitude, minus gps_accuracy) are checked against the zone's
/// radius; without GPS the state names the zone (`home` for `zone.home`).
pub fn in_zone(s: &State, zone: &State) -> bool {
    if let (Some(lat), Some(lon), Some(zl), Some(zo)) = (s.attr_f64("latitude"), s.attr_f64("longitude"), zone.attr_f64("latitude"), zone.attr_f64("longitude"))
    {
        let radius = zone.attr_f64("radius").unwrap_or(HOME_RADIUS);
        return distance_m(lat, lon, zl, zo) - s.attr_f64("gps_accuracy").unwrap_or(0.0).max(0.0) <= radius;
    }
    let st = s.state.as_str();
    if zone.entity_id == "zone.home" {
        return st == "home";
    }
    st.eq_ignore_ascii_case(&zone.name()) || slugify(st) == zone.object_id()
}

fn home_zone_attrs(hub: &Hub) -> Attributes {
    let c = hub.core_config();
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(c.location_name));
    a.insert("latitude".into(), json!(c.latitude));
    a.insert("longitude".into(), json!(c.longitude));
    a.insert("radius".into(), json!(if c.home_radius.is_finite() && c.home_radius > 0.0 { c.home_radius } else { HOME_RADIUS }));
    a.insert("passive".into(), json!(false));
    a.insert("icon".into(), json!("home"));
    a
}

/// Parse `gps` as `[lat, lon]`, `"lat,lon"` or `{latitude, longitude}`.
pub fn parse_gps(v: &Value) -> Option<(f64, f64)> {
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    let (lat, lon) = match v {
        Value::Array(a) if a.len() == 2 => (num(&a[0])?, num(&a[1])?),
        Value::String(s) => {
            let (a, b) = s.split_once(',')?;
            (a.trim().parse().ok()?, b.trim().parse().ok()?)
        }
        Value::Object(o) => (num(o.get("latitude")?)?, num(o.get("longitude")?)?),
        _ => return None,
    };
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

async fn see(hub: Arc<Hub>, call: crate::core::ServiceCall) -> Result<Value> {
    let dev_id = slugify(call.get_str("dev_id").or_else(|| call.get_str("mac")).ok_or_else(|| anyhow!("dev_id required"))?);
    let entity_id = hub.register_entity("device_tracker", Some(&dev_id), "device_tracker", &dev_id, None, None, None);
    let cur = hub.states.get(&entity_id);
    let mut a = cur.as_ref().map(|s| s.attributes.clone()).unwrap_or_default();
    let name = call
        .get_str("host_name")
        .map(str::to_owned)
        .or_else(|| a.get("friendly_name").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| dev_id.replace('_', " "));
    a.insert("friendly_name".into(), json!(name));
    let gps = call.data.get("gps").and_then(parse_gps);
    if call.data.contains_key("gps") && gps.is_none() {
        bail!("gps must be [latitude, longitude]");
    }
    let accuracy = call.get_f64("gps_accuracy").unwrap_or(0.0);
    if let Some((lat, lon)) = gps {
        a.insert("latitude".into(), json!(lat));
        a.insert("longitude".into(), json!(lon));
        a.insert("gps_accuracy".into(), json!(accuracy));
        a.insert("source_type".into(), json!("gps"));
    } else {
        a.insert("source_type".into(), json!(call.get_str("source_type").unwrap_or("router")));
    }
    if let Some(b) = call.get_f64("battery") {
        a.insert("battery_level".into(), json!(b));
    }
    let state = match (call.get_str("location_name").filter(|s| !s.is_empty()), gps) {
        (Some(l), _) => l.to_owned(),
        (None, Some((lat, lon))) => zone_for(&hub.states.domain("zone"), lat, lon, accuracy),
        (None, None) => cur.map(|s| s.state).unwrap_or_else(|| crate::core::STATE_UNKNOWN.into()),
    };
    hub.set_state(&entity_id, &state, a, call.context.clone());
    Ok(json!({ "entity_id": entity_id, "state": state }))
}

pub struct Zone;

const ZONE_META: Meta = Meta::new("zone", "Zones", "Home zone from the core location, and device_tracker.see for presence reporting").single().auto_setup();

#[async_trait]
impl Integration for Zone {
    fn meta(&self) -> &Meta {
        &ZONE_META
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let hub = ctx.hub.clone();
        ctx.add_entity("home", "zone", "home", None, None, None);
        let update = {
            let hub = hub.clone();
            move || sync(&hub)
        };
        update();
        let mut rx = hub.bus.subscribe();
        ctx.spawn(async move {
            while let Some(ev) = crate::core::bus::recv(&mut rx).await {
                let relevant = ev.event_type == "core_config_updated"
                    || (ev.event_type == crate::core::EVENT_STATE_CHANGED
                        && ev.data.get("entity_id").and_then(Value::as_str).is_some_and(|e| e.starts_with("person.")));
                if relevant {
                    update();
                }
            }
        });
        ctx.add_service(
            "device_tracker",
            "see",
            "See device",
            "Report the location of a device (e.g. from a phone)",
            json!({
                "dev_id": { "description": "Device id", "example": "phone_anna", "required": true },
                "host_name": { "description": "Friendly name", "example": "Anna's phone" },
                "location_name": { "description": "Zone/location name (overrides GPS)", "example": "home" },
                "gps": { "description": "[latitude, longitude]", "example": [52.37, 4.89] },
                "gps_accuracy": { "description": "Accuracy in meters", "example": 20 },
                "battery": { "description": "Battery %", "example": 80 }
            }),
            crate::service_fn!(|hub, call| see(hub, call).await),
        );
        Ok(())
    }
}

/// Person state from its trackers: `home` if any tracker is home, else the
/// most recently updated available tracker's state.
pub fn person_state(trackers: &[State]) -> Option<&State> {
    let avail: Vec<&State> = trackers.iter().filter(|s| !s.is_unavailable()).collect();
    avail.iter().find(|s| s.state == "home").copied().or_else(|| avail.iter().max_by_key(|s| s.last_updated).copied())
}

pub struct Person;

const PERSON_META: Meta = Meta::new("person", "Person", "A person whose presence follows one or more device trackers");

#[async_trait]
impl Integration for Person {
    fn meta(&self) -> &Meta {
        &PERSON_META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "device_trackers": { "type": "string", "title": "Device trackers (comma separated entity ids)", "examples": ["device_tracker.phone_anna"] },
                "picture": { "type": "string", "title": "Picture URL" },
                "user_id": { "type": "string", "title": "User account (phone app, location privacy)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let trackers: Vec<String> = ctx.entry.options.get("device_trackers").map(value_to_list).unwrap_or_default();
        if let Some(bad) = trackers.iter().find(|t| !t.starts_with("device_tracker.") && !t.starts_with("person.") && !t.starts_with("binary_sensor.")) {
            bail!("'{bad}' is not a device tracker");
        }
        let picture = ctx.opt_str("picture");
        let id = ctx.add_entity("person", "person", &name, None, None, None);
        let hub = ctx.hub.clone();
        let update = {
            let (hub, trackers) = (hub.clone(), trackers.clone());
            move || {
                let states: Vec<State> = trackers.iter().filter_map(|t| hub.states.get(t)).collect();
                let mut a = Attributes::new();
                a.insert("friendly_name".into(), json!(name));
                a.insert("icon".into(), json!("account"));
                a.insert("device_trackers".into(), json!(trackers));
                if let Some(p) = &picture {
                    a.insert("entity_picture".into(), json!(p));
                }
                let st = match person_state(&states) {
                    Some(src) => {
                        a.insert("source".into(), json!(src.entity_id));
                        for k in ["latitude", "longitude", "gps_accuracy"] {
                            if let Some(v) = src.attributes.get(k) {
                                a.insert(k.into(), v.clone());
                            }
                        }
                        // binary_sensor presence: on → home.
                        match (src.domain(), src.state.as_str()) {
                            ("binary_sensor", "on") => "home".to_owned(),
                            ("binary_sensor", _) => "not_home".to_owned(),
                            _ => src.state.clone(),
                        }
                    }
                    None => crate::core::STATE_UNKNOWN.to_owned(),
                };
                hub.set_state(&id, &st, a, Context::new());
            }
        };
        update();
        let mut rx = hub.bus.subscribe();
        ctx.spawn(async move {
            while let Some(ev) = crate::core::bus::recv(&mut rx).await {
                if ev.event_type == crate::core::EVENT_STATE_CHANGED
                    && ev.data.get("entity_id").and_then(Value::as_str).is_some_and(|e| trackers.iter().any(|t| t == e))
                {
                    update();
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::integrations::ConfigEntry;
    use serde_json::Map;

    use crate::testkit::hub;

    fn entry(domain: &str, opts: Value) -> ConfigEntry {
        ConfigEntry {
            entry_id: format!("{domain}1"),
            domain: domain.into(),
            title: domain.into(),
            options: opts.as_object().cloned().unwrap_or_default(),
            enabled: true,
        }
    }

    #[test]
    fn distance_and_gps() {
        // Amsterdam Centraal → Dam square ≈ 850 m
        let d = distance_m(52.3791, 4.9003, 52.3731, 4.8926);
        assert!((d - 850.0).abs() < 150.0, "{d}");
        assert_eq!(parse_gps(&json!([1.5, "2"])), Some((1.5, 2.0)));
        assert_eq!(parse_gps(&json!("52.1, 4.2")), Some((52.1, 4.2)));
        assert_eq!(parse_gps(&json!([100, 0])), None);
    }

    #[test]
    fn person_prefers_home_then_latest() {
        let st = |id: &str, s: &str, secs: i64| State {
            entity_id: id.into(),
            state: s.into(),
            attributes: Default::default(),
            last_changed: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
            last_updated: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
            context: Context::new(),
        };
        let a = [st("device_tracker.router", "home", 100), st("device_tracker.gps", "not_home", 200)];
        assert_eq!(person_state(&a).unwrap().entity_id, "device_tracker.router");
        let b = [st("device_tracker.router", "not_home", 100), st("device_tracker.gps", "Work", 200), st("device_tracker.x", "unavailable", 300)];
        assert_eq!(person_state(&b).unwrap().state, "Work");
        assert!(person_state(&[]).is_none());
    }

    #[tokio::test]
    async fn see_and_person_follow_zones() {
        let (h, _d) = hub();
        let mut zctx = SetupCtx::new(h.clone(), entry("zone", json!({})));
        Zone.setup(&mut zctx).await.unwrap();
        let home = h.states.get("zone.home").unwrap();
        assert_eq!(home.state, "0");
        assert_eq!(home.attributes["radius"], 100.0);

        let mut pctx = SetupCtx::new(h.clone(), entry("person", json!({"name": "Anna", "device_trackers": "device_tracker.phone_anna"})));
        Person.setup(&mut pctx).await.unwrap();
        assert_eq!(h.states.get("person.anna").unwrap().state, "unknown");

        let (lat, lon) = (h.core_config().latitude, h.core_config().longitude);
        let mut data = Map::new();
        data.insert("dev_id".into(), json!("phone_anna"));
        data.insert("gps".into(), json!([lat + 0.0005, lon]));
        data.insert("gps_accuracy".into(), json!(10));
        let r = h.call_service("device_tracker", "see", Default::default(), data.clone(), Context::new()).await.unwrap();
        assert_eq!(r.response["state"], "home");
        let wait = |want: &'static str, id: &'static str| {
            let h = h.clone();
            async move {
                for _ in 0..100 {
                    if h.states.get(id).is_some_and(|s| s.state == want) {
                        return true;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                false
            }
        };
        assert!(wait("home", "person.anna").await);
        assert!(wait("1", "zone.home").await);
        data.insert("gps".into(), json!([lat + 0.05, lon]));
        let r = h.call_service("device_tracker", "see", Default::default(), data, Context::new()).await.unwrap();
        assert_eq!(r.response["state"], "not_home");
        assert!(wait("not_home", "person.anna").await);
        assert!(wait("0", "zone.home").await);
        assert_eq!(h.states.get("person.anna").unwrap().attributes["source"], "device_tracker.phone_anna");
    }
}
