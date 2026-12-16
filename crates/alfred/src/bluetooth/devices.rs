//! Bluetooth integrations: the `bluetooth` adapter integration and the
//! passive device integrations (one config entry per device, iBeacon: one
//! entry for all beacons). Entities are created as values first appear in
//! advertisements (HA's passive processor coordinator).

use super::parsers::{self, ParseCtx, ParseError, Update};
use super::{compact_mac, manager, normalize_mac, Advertisement, BluetoothMatcher};
use crate::core::registry::Device;
use crate::core::{slugify, Attributes, Context, Event, Hub, STATE_UNAVAILABLE};
use crate::discovery::Matchers;
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bus event for button / dimmer events of BLE devices. Data: `device_id`,
/// `address`, `domain`, `type` (e.g. "button_1"), `subtype` (e.g. "press")
/// plus event extras (`steps`, …). Device triggers
/// (`platform: device, domain: bthome|xiaomi_ble|…`) map onto it.
pub const EVENT_BLE_DEVICE: &str = "bluetooth_device_event";

/// Domains whose device triggers map onto [`EVENT_BLE_DEVICE`].
pub const TRIGGER_DOMAINS: &[&str] = &["bluetooth", "bthome", "xiaomi_ble", "switchbot", "govee_ble", "inkbird", "thermobeacon"];

/// Passive devices silent for this long become unavailable.
pub const UNAVAILABLE_AFTER: Duration = Duration::from_secs(15 * 60);
/// iBeacons silent for this long are "not_home".
pub const BEACON_AWAY_AFTER: Duration = Duration::from_secs(180);

pub fn integrations() -> Vec<Arc<dyn Integration>> {
    use BluetoothMatcher as M;
    let p = |domain, name, description, bluetooth: Vec<M>, bindkey, single: bool| -> Arc<dyn Integration> {
        let meta = Meta::new(domain, name, description);
        Arc::new(Passive { meta: if single { meta.single() } else { meta }, bluetooth, bindkey })
    };
    vec![
        Arc::new(BluetoothAdapter),
        p(
            "bthome",
            "BTHome",
            "BTHome v2 BLE sensors, buttons and dimmers (Shelly BLU, pvvx/ATC firmware, DIY), incl. encrypted",
            vec![M::service_data(0xfcd2)],
            true,
            false,
        ),
        p(
            "xiaomi_ble",
            "Xiaomi BLE",
            "Xiaomi MiBeacon sensors (LYWSD03MMC, Flower Care, motion/door sensors), incl. encrypted, and ATC/pvvx custom firmware",
            vec![M::service_data(0xfe95), M::service_data(0x181a)],
            true,
            false,
        ),
        p(
            "govee_ble",
            "Govee BLE",
            "Govee BLE thermo-hygrometers (H5072/H5074/H5075/H5101/H5102/H5177/H5179 …)",
            vec![M::manufacturer(0xec88), M::manufacturer(0x8801), M { local_name: Some("GV*".into()), manufacturer_id: Some(0x0001), ..Default::default() }],
            false,
            false,
        ),
        p(
            "switchbot",
            "SwitchBot",
            "SwitchBot Meter / Meter Plus / Outdoor Meter / Contact / Motion (passive); Bot & Curtain state (read-only)",
            vec![M::service_data(0xfd3d), M::service_data(0x0d00), M::manufacturer(0x0969)],
            false,
            false,
        ),
        p(
            "ibeacon",
            "iBeacon Tracker",
            "Presence from iBeacons: distance estimate and a device tracker per beacon",
            vec![M::manufacturer(0x004c).with_data_start(&[0x02, 0x15])],
            false,
            true,
        ),
        p("inkbird", "Inkbird", "Inkbird IBS-TH / IBS-TH2 BLE thermometers", vec![M::local_name("sps"), M::local_name("tps")], false, false),
        p(
            "thermobeacon",
            "ThermoBeacon",
            "ThermoBeacon / Brifit BLE thermo-hygrometers",
            [0x10u16, 0x11, 0x14, 0x15, 0x18, 0x1b, 0x30].iter().map(|id| M::manufacturer(*id).with_service_uuid(0xfff0)).collect(),
            false,
            false,
        ),
    ]
}

// ---------------------------------------------------------------- adapter integration

struct BluetoothAdapter;

const BLUETOOTH_ADAPTER_META: Meta = Meta::new(
    "bluetooth",
    "Bluetooth",
    "Local Bluetooth LE adapter (Linux, kernel mgmt API: works with or without BlueZ). ESPHome Bluetooth proxies need no entry here.",
)
.single();

#[async_trait]
impl Integration for BluetoothAdapter {
    fn meta(&self) -> &Meta {
        &BLUETOOTH_ADAPTER_META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "adapter": { "type": "string", "title": "Adapter", "default": "hci0", "examples": ["hci0", "hci1"] },
                "mode": { "type": "string", "title": "Scanning mode", "enum": ["auto", "passive", "active"], "default": "auto",
                          "description": "auto: passive (advertisement monitor) when the kernel supports it, else active discovery" }
            }
        })
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let adapter = ctx.opt_str("adapter").unwrap_or_else(|| "hci0".into());
        let mode = ctx.opt_str("mode").unwrap_or_else(|| "auto".into());
        if !matches!(mode.as_str(), "auto" | "passive" | "active") {
            anyhow::bail!("mode must be auto, passive or active");
        }
        super::local::setup(ctx, &adapter, &mode)
    }
}

// ---------------------------------------------------------------- passive device integrations

struct Passive {
    meta: Meta,
    bluetooth: Vec<BluetoothMatcher>,
    bindkey: bool,
}

#[async_trait]
impl Integration for Passive {
    fn meta(&self) -> &Meta {
        &self.meta
    }
    fn discovery(&self) -> Matchers {
        Matchers { bluetooth: self.bluetooth.clone(), ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        if self.meta.single_instance {
            return json!({ "type": "object", "properties": {} });
        }
        let mut props = json!({
            "address": { "type": "string", "title": "Bluetooth address", "examples": ["A4:C1:38:8D:18:B2"] },
            "name": { "type": "string", "title": "Name" }
        });
        if self.bindkey {
            props["bindkey"] = json!({ "type": "string", "title": "Bindkey (encryption key, hex)", "format": "password",
                "description": "Only for encrypted devices: 32 hex characters (24 for legacy Xiaomi v2/v3 devices). See docs/bluetooth.md for how to get it." });
        }
        json!({ "type": "object", "required": ["address"], "properties": props })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let address = if self.meta.single_instance {
            None
        } else {
            let a = ctx.opt_str("address").ok_or_else(|| anyhow!("address is required"))?;
            Some(normalize_mac(&a).ok_or_else(|| anyhow!("invalid Bluetooth address '{a}'"))?)
        };
        let bindkey = ctx.opt_str("bindkey").filter(|s| !s.trim().is_empty()).map(|k| parsers::parse_bindkey(&k)).transpose()?;
        let title = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        // Entities created by earlier runs belong to this entry too (unload / delete).
        let prefix = address.as_deref().map(|a| format!("{}-", compact_mac(a))).unwrap_or_default();
        for e in ctx.hub.registry.entities() {
            if e.platform == self.meta.domain && e.unique_id.as_deref().is_some_and(|u| u.starts_with(&prefix)) {
                ctx.track_entity(&e.entity_id);
            }
        }
        let rt = Arc::new(Runtime {
            hub: ctx.hub.clone(),
            domain: self.meta.domain,
            address,
            title,
            parse: ParseCtx { bindkey },
            st: Mutex::new(RtState::default()),
        });
        let mgr = manager(&ctx.hub);
        // The device may already be in the table (seen before setup).
        if let Some(a) = rt.address.as_deref().and_then(|a| mgr.last_advertisement(a)) {
            rt.process(&a);
        }
        let mut rx = mgr.subscribe();
        let r2 = rt.clone();
        let guard = Guard(rt.clone());
        ctx.spawn(async move {
            let _g = guard;
            loop {
                match rx.recv().await {
                    Ok(a) => r2.process(&a),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                }
            }
        });
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                rt.sweep(Instant::now());
            }
        });
        Ok(())
    }
}

#[derive(Default)]
struct RtState {
    /// unique id → (device key, entity id)
    ents: HashMap<String, (String, String)>,
    devices: HashMap<String, DevState>,
    warned: Option<ParseError>,
}

struct DevState {
    device_id: String,
    name: String,
    sw: Option<String>,
    last: Instant,
    last_packet: Option<u64>,
    sleepy: bool,
    away: bool,
}

pub(crate) struct Runtime {
    hub: Arc<Hub>,
    domain: &'static str,
    address: Option<String>,
    title: String,
    parse: ParseCtx,
    st: Mutex<RtState>,
}

fn fmt_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => crate::core::STATE_UNKNOWN.into(),
        v => v.to_string(),
    }
}

/// "temperature_2" → "Temperature 2".
fn entity_name(base: &str, key: &str) -> String {
    match key.rsplit_once('_') {
        Some((_, n)) if n.chars().all(|c| c.is_ascii_digit()) => format!("{base} {n}"),
        _ => base.to_owned(),
    }
}

impl Runtime {
    pub(crate) fn process(&self, a: &Advertisement) {
        if self.address.as_ref().is_some_and(|x| *x != a.address) {
            return;
        }
        let updates = match parsers::parse(self.domain, a, &self.parse) {
            Some(Ok(u)) => u,
            Some(Err(ParseError::Unsupported)) | None => return,
            Some(Err(e)) => {
                let mut st = self.st.lock();
                if st.warned.as_ref() != Some(&e) {
                    tracing::warn!("{} {}: {e}", self.domain, a.address);
                    st.warned = Some(e);
                }
                return;
            }
        };
        for u in updates {
            self.apply(a, u);
        }
    }

    fn apply(&self, a: &Advertisement, mut u: Update) {
        let hub = &self.hub;
        let ident = if u.device_key.is_empty() { a.address.clone() } else { u.device_key.clone() };
        let now = Instant::now();
        // Device registry + dedupe of repeated packets.
        let (device_id, dev_name) = {
            let mut st = self.st.lock();
            st.warned = None;
            let id_slug = if u.device_key.is_empty() { compact_mac(&a.address) } else { slugify(&u.device_key) };
            let device_id = format!("{}_{id_slug}", self.domain);
            let existing = st.devices.get(&ident).map(|d| (d.last_packet, d.sw.clone(), d.away));
            if let (Some((last, _, _)), Some(p)) = (&existing, u.packet_id) {
                if *last == Some(p) {
                    // Same packet again (re-sent or heard by another proxy): only refresh last-seen.
                    if let Some(d) = st.devices.get_mut(&ident) {
                        d.last = now;
                    }
                    return;
                }
            }
            let name = if self.address.is_some() { self.title.clone() } else { u.name.clone().unwrap_or_else(|| ident.clone()) };
            let need_upsert = existing.as_ref().is_none_or(|(_, sw, _)| *sw != u.sw_version);
            if need_upsert {
                hub.registry.upsert_device(Device {
                    id: device_id.clone(),
                    name: name.clone(),
                    manufacturer: u.manufacturer.map(str::to_owned),
                    model: u.model.clone(),
                    sw_version: u.sw_version.clone(),
                    area_id: hub.registry.device(&device_id).and_then(|d| d.area_id),
                    platform: self.domain.into(),
                    identifiers: vec![ident.clone()],
                    ..Default::default()
                });
            }
            let d = st.devices.entry(ident.clone()).or_insert(DevState {
                device_id: device_id.clone(),
                name: name.clone(),
                sw: None,
                last: now,
                last_packet: None,
                sleepy: false,
                away: false,
            });
            d.last = now;
            d.sw.clone_from(&u.sw_version);
            d.last_packet = u.packet_id;
            d.sleepy |= u.sleepy;
            d.away = false;
            (device_id, name)
        };
        let uid_base = if u.device_key.is_empty() { compact_mac(&a.address) } else { slugify(&u.device_key) };
        u.sensor("signal_strength", parsers::kind::SIGNAL, f64::from(a.rssi), 0);
        for r in &u.sensors {
            let mut attrs = Attributes::new();
            let friendly = format!("{dev_name} {}", entity_name(r.kind.name, &r.key));
            attrs.insert("friendly_name".into(), json!(friendly));
            if let Some(dc) = r.kind.device_class {
                attrs.insert("device_class".into(), json!(dc));
            }
            if let Some(un) = r.kind.unit {
                attrs.insert("unit_of_measurement".into(), json!(un));
            }
            if let Some(sc) = r.kind.state_class {
                if r.value.is_number() {
                    attrs.insert("state_class".into(), json!(sc));
                }
            }
            if r.kind.diagnostic {
                attrs.insert("entity_category".into(), json!("diagnostic"));
            }
            self.set(&ident, &format!("{uid_base}-{}", r.key), "sensor", &friendly, &device_id, &fmt_value(&r.value), attrs);
        }
        for b in &u.binary {
            let mut attrs = Attributes::new();
            let friendly = format!("{dev_name} {}", entity_name(b.name, &b.key));
            attrs.insert("friendly_name".into(), json!(friendly));
            if let Some(dc) = b.device_class {
                attrs.insert("device_class".into(), json!(dc));
            }
            self.set(&ident, &format!("{uid_base}-{}", b.key), "binary_sensor", &friendly, &device_id, if b.on { "on" } else { "off" }, attrs);
        }
        if self.domain == "ibeacon" {
            let mut attrs = Attributes::new();
            attrs.insert("friendly_name".into(), json!(dev_name));
            attrs.insert("source_type".into(), json!("bluetooth_le"));
            if let Some(d) = u.get_f64("estimated_distance") {
                attrs.insert("distance".into(), json!(d));
            }
            attrs.insert("address".into(), json!(a.address));
            self.set(&ident, &format!("{uid_base}-tracker"), "device_tracker", &dev_name, &device_id, "home", attrs);
        }
        for e in u.events {
            let mut data = Map::new();
            data.insert("device_id".into(), json!(device_id));
            data.insert("address".into(), json!(a.address));
            data.insert("domain".into(), json!(self.domain));
            data.insert("type".into(), json!(e.key));
            data.insert("subtype".into(), json!(e.event));
            for (k, v) in e.data {
                data.entry(k).or_insert(v);
            }
            hub.bus.fire(Event::new(EVENT_BLE_DEVICE, Value::Object(data), Context::new()));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn set(&self, ident: &str, uid: &str, domain: &str, friendly: &str, device_id: &str, state: &str, attrs: Attributes) {
        let entity_id = {
            let mut st = self.st.lock();
            match st.ents.get(uid) {
                Some((_, id)) => id.clone(),
                None => {
                    let id = self.hub.register_entity(self.domain, Some(uid), domain, friendly, Some(device_id.to_owned()), None, None);
                    st.ents.insert(uid.to_owned(), (ident.to_owned(), id.clone()));
                    id
                }
            }
        };
        self.hub.set_state(&entity_id, state, attrs, Context::new());
    }

    /// Mark silent devices unavailable (iBeacons: not_home).
    pub(crate) fn sweep(&self, now: Instant) {
        let mut todo: Vec<(String, bool)> = vec![];
        {
            let mut st = self.st.lock();
            let beacon = self.domain == "ibeacon";
            let after = if beacon { BEACON_AWAY_AFTER } else { UNAVAILABLE_AFTER };
            let mut gone: HashSet<String> = HashSet::new();
            for (k, d) in st.devices.iter_mut() {
                if !d.away && !d.sleepy && now.saturating_duration_since(d.last) > after {
                    d.away = true;
                    gone.insert(k.clone());
                    tracing::debug!("{} {} ({}): not seen for {}s", self.domain, d.name, d.device_id, after.as_secs());
                }
            }
            for (key, id) in st.ents.values() {
                if gone.contains(key) {
                    todo.push((id.clone(), beacon));
                }
            }
        }
        for (id, beacon) in todo {
            if let Some(s) = self.hub.states.get(&id) {
                let st = if beacon && id.starts_with("device_tracker.") { "not_home" } else { STATE_UNAVAILABLE };
                self.hub.set_state(&id, st, s.attributes, Context::new());
            }
        }
    }
}

struct Guard(Arc<Runtime>);

impl Drop for Guard {
    fn drop(&mut self) {
        let ids: Vec<String> = self.0.st.lock().ents.values().map(|(_, id)| id.clone()).collect();
        for id in ids {
            if let Some(s) = self.0.hub.states.get(&id) {
                self.0.hub.set_state(&id, STATE_UNAVAILABLE, s.attributes, Context::new());
            }
        }
    }
}
