//! MQTT: broker connection, Home Assistant MQTT discovery (Zigbee2MQTT,
//! Tasmota, ESPHome, Shelly, Frigate...), `mqtt.publish` and automation
//! trigger topics.

pub mod discovery;

use super::{Integration, Meta, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Context, EntityOwner, Event, Hub, ServiceCall, EVENT_MQTT_MESSAGE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use discovery::{is_wildcard, parse_discovery_topic, Disc, Rt};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rumqttc::{AsyncClient, EventLoop, LastWill, MqttOptions, Packet, QoS, Transport};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::mpsc;

pub use discovery::topic_matches;

/// Fired for MQTT `device_trigger` discovery items (e.g. Zigbee2MQTT button
/// actions). Data: `{device_id, discovery_id, type, subtype, payload, topic}`.
pub const EVENT_MQTT_DEVICE_TRIGGER: &str = "mqtt_device_trigger";

/// Topic filters automations listen to → reference count.
static TRIGGERS: Lazy<Mutex<HashMap<String, usize>>> = Lazy::new(Default::default);
/// The live connection (MQTT is single instance).
static ACTIVE: Lazy<Mutex<Option<Weak<Conn>>>> = Lazy::new(Default::default);

fn active() -> Option<Arc<Conn>> {
    ACTIVE.lock().as_ref().and_then(Weak::upgrade)
}

/// Listen to `topic` (wildcards `+`/`#` allowed) and fire
/// [`EVENT_MQTT_MESSAGE`] events `{topic, payload, qos, retain}` for matching
/// messages. Works before and after the broker connection exists.
/// Reference counted: pair with [`remove_trigger_topic`].
pub fn add_trigger_topic(topic: &str) {
    if topic.is_empty() {
        return;
    }
    let new = {
        let mut t = TRIGGERS.lock();
        let c = t.entry(topic.to_owned()).or_insert(0);
        *c += 1;
        *c == 1
    };
    if new {
        if let Some(c) = active() {
            c.subscribe(vec![topic.to_owned()]);
        }
    }
}

/// Drop one reference to a trigger topic (unsubscribes when unused).
pub fn remove_trigger_topic(topic: &str) {
    let gone = {
        let mut t = TRIGGERS.lock();
        match t.get_mut(topic) {
            Some(c) if *c > 1 => {
                *c -= 1;
                false
            }
            Some(_) => {
                t.remove(topic);
                true
            }
            None => false,
        }
    };
    if gone {
        if let Some(c) = active() {
            if !c.uses_filter(topic) {
                let client = c.client.clone();
                let topic = topic.to_owned();
                spawn_detached(async move {
                    let _ = client.unsubscribe(topic).await;
                });
            }
        }
    }
}

/// Currently registered trigger topic filters.
pub fn trigger_topics() -> Vec<String> {
    TRIGGERS.lock().keys().cloned().collect()
}

/// In-process MQTT listeners (other integrations layered on MQTT, e.g.
/// Zigbee2MQTT, and discovery). Unlike trigger topics they don't go through
/// the event bus, so large payloads (`bridge/devices`) stay off it.
type ListenerTx = mpsc::UnboundedSender<MqttMessage>;
static LISTENERS: Lazy<Mutex<Vec<(u64, String, ListenerTx)>>> = Lazy::new(Default::default);
static LISTENER_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A message delivered to a [`Listener`].
#[derive(Debug, Clone, PartialEq)]
pub struct MqttMessage {
    pub topic: String,
    pub payload: String,
    pub retain: bool,
}

/// Receives messages matching a topic filter while alive; dropping it
/// unsubscribes (when nothing else uses the filter).
pub struct Listener {
    id: u64,
    filter: String,
    pub rx: mpsc::UnboundedReceiver<MqttMessage>,
}

impl Listener {
    pub fn filter(&self) -> &str {
        &self.filter
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let unused = {
            let mut l = LISTENERS.lock();
            l.retain(|(id, _, _)| *id != self.id);
            !l.iter().any(|(_, f, _)| f == &self.filter)
        };
        if unused && !TRIGGERS.lock().contains_key(&self.filter) {
            if let Some(c) = active() {
                if !c.uses_filter(&self.filter) {
                    let client = c.client.clone();
                    let topic = self.filter.clone();
                    spawn_detached(async move {
                        let _ = client.unsubscribe(topic).await;
                    });
                }
            }
        }
    }
}

/// Subscribe to `filter` (wildcards allowed). Works before the broker
/// connection exists and survives reconnects (retained messages are resent
/// on every (re)subscribe).
pub fn listen(filter: &str) -> Listener {
    let (tx, rx) = mpsc::unbounded_channel();
    let id = LISTENER_SEQ.fetch_add(1, Ordering::Relaxed);
    LISTENERS.lock().push((id, filter.to_owned(), tx));
    if let Some(c) = active() {
        c.subscribe(vec![filter.to_owned()]);
    }
    Listener { id, filter: filter.to_owned(), rx }
}

fn listener_filters() -> Vec<String> {
    LISTENERS.lock().iter().map(|(_, f, _)| f.clone()).collect()
}

fn dispatch_listeners(topic: &str, payload: &str, retain: bool) {
    let l = LISTENERS.lock();
    for (_, f, tx) in l.iter() {
        if topic_matches(f, topic) {
            let _ = tx.send(MqttMessage { topic: topic.to_owned(), payload: payload.to_owned(), retain });
        }
    }
}

/// Device triggers (`device_automation` discovery) known for a registry
/// device: `[{type, subtype, discovery_id}]`.
pub fn device_triggers(device_id: &str) -> Vec<Value> {
    let Some(c) = active() else { return vec![] };
    let inner = c.inner.lock();
    let mut v: Vec<Value> = inner
        .ents
        .values()
        .filter(|e| e.disc.component == "device_trigger" && e.device_id.as_deref() == Some(device_id))
        .map(|e| json!({ "type": e.disc.s("type"), "subtype": e.disc.s("subtype"), "discovery_id": e.disc.discovery_id() }))
        .collect();
    v.sort_by_key(|x| x["discovery_id"].as_str().unwrap_or_default().to_owned());
    v
}

fn trigger_matches(topic: &str) -> bool {
    TRIGGERS.lock().keys().any(|f| topic_matches(f, topic))
}

/// Whether an MQTT broker connection is up.
pub fn is_connected() -> bool {
    active().is_some_and(|c| c.connected.load(Ordering::Relaxed))
}

/// Publish a message through the configured broker.
pub async fn publish(topic: &str, payload: &str, qos: u8, retain: bool) -> Result<()> {
    let c = active().ok_or_else(|| anyhow!("MQTT is not configured"))?;
    c.client.publish(topic, to_qos(qos), retain, payload.as_bytes().to_vec()).await.map_err(|e| anyhow!("mqtt publish: {e}"))
}

fn to_qos(q: u8) -> QoS {
    match q {
        1 => QoS::AtLeastOnce,
        2 => QoS::ExactlyOnce,
        _ => QoS::AtMostOnce,
    }
}

fn spawn_detached<F: std::future::Future<Output = ()> + Send + 'static>(f: F) {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        h.spawn(f);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Key(&'static str),
    Avail(usize),
}

struct Ent {
    disc: Disc,
    raw: String,
    entity_id: Option<String>,
    device_id: Option<String>,
    rt: Rt,
}

#[derive(Default)]
struct Inner {
    ents: HashMap<String, Ent>,
    by_entity: HashMap<String, String>,
    /// topic filter → (discovery id, role)
    routes: HashMap<String, Vec<(String, Role)>>,
}

struct Conn {
    hub: Arc<Hub>,
    client: AsyncClient,
    prefix: String,
    base_topic: String,
    discovery: bool,
    connected: AtomicBool,
    inner: Mutex<Inner>,
    me: Weak<Conn>,
}

impl Conn {
    /// Diagnostics: connection, discovery counts and what each discovered
    /// item became (no payloads: they may carry device secrets).
    fn diagnostics(&self) -> Value {
        let inner = self.inner.lock();
        let mut by_component: std::collections::BTreeMap<&str, usize> = Default::default();
        for did in inner.ents.keys() {
            *by_component.entry(did.split('/').next().unwrap_or_default()).or_default() += 1;
        }
        let mut items: Vec<Value> =
            inner.ents.iter().map(|(did, e)| json!({ "discovery_id": did, "entity_id": e.entity_id, "device_id": e.device_id })).collect();
        items.sort_by(|a, b| a["discovery_id"].as_str().cmp(&b["discovery_id"].as_str()));
        items.truncate(500);
        json!({
            "connected": self.connected.load(Ordering::Relaxed),
            "discovery": self.discovery,
            "discovery_prefix": self.prefix,
            "base_topic": self.base_topic,
            "subscriptions": inner.routes.len(),
            "discovered": by_component,
            "items": items,
        })
    }

    fn discovery_filters(&self) -> Vec<String> {
        if self.discovery {
            vec![format!("{}/+/+/config", self.prefix), format!("{}/+/+/+/config", self.prefix)]
        } else {
            vec![]
        }
    }

    fn uses_filter(&self, f: &str) -> bool {
        self.inner.lock().routes.contains_key(f) || self.discovery_filters().iter().any(|d| d == f) || LISTENERS.lock().iter().any(|(_, l, _)| l == f)
    }

    /// Subscribe without blocking the caller (works from sync code).
    fn subscribe(&self, filters: Vec<String>) {
        if filters.is_empty() {
            return;
        }
        let client = self.client.clone();
        spawn_detached(async move {
            for chunk in filters.chunks(32) {
                let subs = chunk.iter().map(|f| rumqttc::SubscribeFilter::new(f.clone(), QoS::AtMostOnce));
                if let Err(e) = client.subscribe_many(subs).await {
                    tracing::warn!("mqtt subscribe: {e}");
                }
            }
        });
    }

    fn all_filters(&self) -> Vec<String> {
        let mut f = self.discovery_filters();
        f.extend(self.inner.lock().routes.keys().cloned());
        f.extend(trigger_topics());
        f.extend(listener_filters());
        f.sort();
        f.dedup();
        f
    }

    fn push_state(&self, ent: &Ent) {
        let Some(id) = &ent.entity_id else { return };
        let (mut st, mut attrs) = ent.disc.hub_state(&ent.rt, self.connected.load(Ordering::Relaxed));
        if ent.disc.component == "update" {
            // update.skip survives restarts and re-announcements.
            crate::core::firmware::apply_skip(&self.hub, id, &mut st, &mut attrs);
        }
        self.hub.set_state(id, &st, attrs, Context::new());
    }

    fn push_all(&self) {
        let inner = self.inner.lock();
        for e in inner.ents.values() {
            self.push_state(e);
        }
    }

    fn on_connect(&self) {
        self.connected.store(true, Ordering::Relaxed);
        self.subscribe(self.all_filters());
        let client = self.client.clone();
        let (base, prefix) = (self.base_topic.clone(), self.prefix.clone());
        let discovery = self.discovery;
        spawn_detached(async move {
            let _ = client.publish(format!("{base}/status"), QoS::AtLeastOnce, true, "online").await;
            if discovery {
                // HA birth message: Zigbee2MQTT & co. re-announce their devices.
                let _ = client.publish(format!("{prefix}/status"), QoS::AtLeastOnce, false, "online").await;
            }
        });
        self.push_all();
    }

    fn on_disconnect(&self) {
        if self.connected.swap(false, Ordering::Relaxed) {
            self.push_all();
        }
    }

    fn on_message(&self, topic: &str, payload: &[u8], qos: u8, retain: bool) {
        let text = String::from_utf8_lossy(payload);
        if trigger_matches(topic) {
            self.hub.bus.fire(Event::new(EVENT_MQTT_MESSAGE, json!({ "topic": topic, "payload": text, "qos": qos, "retain": retain }), Context::new()));
        }
        dispatch_listeners(topic, &text, retain);
        if self.discovery {
            if let Some((component, node, object)) = parse_discovery_topic(&self.prefix, topic) {
                self.handle_discovery(&component, node, &object, &text);
                return;
            }
        }
        let mut inner = self.inner.lock();
        let mut targets: Vec<(String, Role)> = inner.routes.get(topic).cloned().unwrap_or_default();
        // Parsed (as JSON) at most once, however many entities share the topic.
        let msg = discovery::Payload::new(&text);
        for (f, r) in inner.routes.iter() {
            if is_wildcard(f) && topic_matches(f, topic) {
                targets.extend(r.iter().cloned());
            }
        }
        for (did, role) in targets {
            let Some(ent) = inner.ents.get_mut(&did) else { continue };
            if ent.disc.component == "device_trigger" {
                self.fire_device_trigger(ent, topic, &msg);
                continue;
            }
            let changed = match role {
                Role::Key(k @ ("image_topic" | "url_topic")) if ent.disc.component == "image" => self.apply_image(ent, k, payload, &text),
                Role::Avail(i) => ent.disc.apply_availability_payload(&self.hub, i, &msg, &mut ent.rt),
                Role::Key(k) => match ent.disc.apply_payload(&self.hub, k, &msg, &mut ent.rt) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::debug!("mqtt {did} ({topic}): {e:#}");
                        false
                    }
                },
            };
            if changed || matches!(role, Role::Key("state_topic")) && ent.disc.b("force_update").unwrap_or(false) {
                self.push_state(ent);
            }
        }
    }

    /// `image` entities: store the picture (bytes or URL) for `/api/image_proxy`.
    fn apply_image(&self, ent: &mut Ent, key: &str, payload: &[u8], text: &str) -> bool {
        let Some(id) = ent.entity_id.clone() else { return false };
        let res = if key == "image_topic" {
            ent.disc.image_payload(payload).and_then(|(ct, bytes)| crate::integrations::image::set_bytes(&id, &ct, bytes))
        } else {
            ent.disc.apply_message(&self.hub, key, text, &mut ent.rt).and_then(|_| {
                let url = ent.rt.attrs.get("url").and_then(Value::as_str).unwrap_or_default().to_owned();
                crate::integrations::image::set_url(&id, &url)
            })
        };
        match res {
            Ok(attrs) => {
                ent.rt.attrs.extend(attrs);
                ent.rt.state = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
                true
            }
            Err(e) => {
                tracing::debug!("mqtt image {id}: {e:#}");
                false
            }
        }
    }

    fn fire_device_trigger(&self, ent: &Ent, topic: &str, payload: &discovery::Payload) {
        let d = &ent.disc;
        let value = match d.render(&self.hub, Some("value_template"), payload) {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!("mqtt device_trigger template: {e:#}");
                return;
            }
        };
        if let Some(expected) = d.s("payload") {
            if value != expected {
                return;
            }
        }
        self.hub.bus.fire(Event::new(
            EVENT_MQTT_DEVICE_TRIGGER,
            json!({ "device_id": ent.device_id, "discovery_id": d.discovery_id(), "type": d.s("type"), "subtype": d.s("subtype"), "payload": value, "topic": topic }),
            Context::new(),
        ));
    }

    fn handle_discovery(&self, component: &str, node: Option<String>, object: &str, payload: &str) {
        let did = match &node {
            Some(n) => format!("{component}/{n}/{object}"),
            None => format!("{component}/{object}"),
        };
        if payload.trim().is_empty() {
            self.remove_item(&did, true);
            return;
        }
        if self.inner.lock().ents.get(&did).is_some_and(|e| e.raw == payload) {
            return;
        }
        let raw: Map<String, Value> = match serde_json::from_str(payload) {
            Ok(Value::Object(o)) => o,
            _ => {
                tracing::warn!("mqtt discovery {did}: payload is not a JSON object");
                return;
            }
        };
        let disc = match Disc::new(component, node, object, &raw) {
            Ok(d) => d,
            Err(e) => {
                tracing::debug!("mqtt discovery {did}: {e:#}");
                return;
            }
        };
        // Keep runtime state across config updates.
        let old_rt = self.remove_item(&did, false).map(|e| e.rt).unwrap_or_default();
        let hub = &self.hub;

        let device_id = disc.device_key().map(|id| {
            let d = disc.device().cloned().unwrap_or_default();
            let s = |k: &str| d.get(k).and_then(Value::as_str).map(str::to_owned);
            let area_id = s("suggested_area").map(|a| hub.registry.ensure_area(&a).id);
            let identifiers = match d.get("identifiers") {
                Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
                Some(Value::String(x)) => vec![x.clone()],
                _ => vec![],
            };
            let name = s("name").unwrap_or_else(|| id.clone());
            hub.registry
                .upsert_device(Device {
                    id,
                    name,
                    manufacturer: s("manufacturer"),
                    model: s("model"),
                    sw_version: s("sw_version"),
                    area_id,
                    platform: "mqtt".into(),
                    identifiers,
                    ..Default::default()
                })
                .id
        });

        let entity_id = if disc.component == "device_trigger" {
            None
        } else {
            let owner: Arc<dyn EntityOwner> = Arc::new(MqttOwner(self.me.clone()));
            let id = hub.register_entity("mqtt", Some(&disc.unique_id()), component, &disc.id_hint(), device_id.clone(), None, Some(owner));
            Some(id)
        };

        let mut new_filters = vec![];
        let ent = Ent { disc, raw: payload.to_owned(), entity_id: entity_id.clone(), device_id, rt: old_rt };
        {
            let mut inner = self.inner.lock();
            let mut routes: Vec<(String, Role)> = ent.disc.state_topics().into_iter().map(|(k, t)| (t, Role::Key(k))).collect();
            routes.extend(ent.disc.availability().into_iter().enumerate().map(|(i, a)| (a.topic, Role::Avail(i))));
            for (t, role) in routes {
                let list = inner.routes.entry(t.clone()).or_default();
                if list.is_empty() {
                    new_filters.push(t);
                }
                list.push((did.clone(), role));
            }
            if let Some(id) = &entity_id {
                inner.by_entity.insert(id.clone(), did.clone());
            }
            self.push_state(&ent);
            inner.ents.insert(did.clone(), ent);
        }
        tracing::debug!("mqtt discovered {did} → {}", entity_id.as_deref().unwrap_or("(trigger)"));
        // Subscribing again also makes the broker resend retained state.
        self.subscribe(new_filters);
    }

    /// Remove a discovery item. `purge` also deletes the entity.
    fn remove_item(&self, did: &str, purge: bool) -> Option<Ent> {
        let mut inner = self.inner.lock();
        let ent = inner.ents.remove(did)?;
        let mut unused = vec![];
        inner.routes.retain(|topic, list| {
            list.retain(|(d, _)| d != did);
            if list.is_empty() {
                unused.push(topic.clone());
                false
            } else {
                true
            }
        });
        if let Some(id) = &ent.entity_id {
            inner.by_entity.remove(id);
            if ent.disc.component == "image" {
                crate::integrations::image::remove(id);
            }
        }
        drop(inner);
        let triggers = trigger_topics();
        let listening = listener_filters();
        let unused: Vec<String> = unused.into_iter().filter(|t| !triggers.contains(t) && !listening.contains(t)).collect();
        if !unused.is_empty() {
            let client = self.client.clone();
            spawn_detached(async move {
                for t in unused {
                    let _ = client.unsubscribe(t).await;
                }
            });
        }
        if purge {
            if let Some(id) = &ent.entity_id {
                self.hub.services.remove_owner(id);
                self.hub.states.remove(id, Context::new());
                self.hub.registry.remove_entity(id);
                tracing::info!("mqtt: removed {id}");
            }
        }
        Some(ent)
    }
}

/// Routes entity services to MQTT command topics.
struct MqttOwner(Weak<Conn>);

#[async_trait]
impl EntityOwner for MqttOwner {
    fn owner_name(&self) -> String {
        "mqtt".into()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let conn = self.0.upgrade().ok_or_else(|| anyhow!("MQTT integration not loaded"))?;
        if !conn.connected.load(Ordering::Relaxed) {
            bail!("MQTT broker not connected");
        }
        for id in &call.entity_ids {
            let is_update = {
                let inner = conn.inner.lock();
                inner.by_entity.get(id).and_then(|d| inner.ents.get(d)).is_some_and(|e| e.disc.component == "update")
            };
            if is_update {
                if crate::core::firmware::skip(&hub, id, &call.service, &call.context)? {
                    continue;
                }
                if call.service == "install" {
                    crate::core::firmware::check_install(&hub, id, &call.data)?;
                }
            }
            let (msgs, optimistic, qos, retain) = {
                let inner = conn.inner.lock();
                let Some(ent) = inner.by_entity.get(id).and_then(|d| inner.ents.get(d)) else { continue };
                let (m, o) = ent.disc.build_commands(&hub, &call.service, &call.data, &ent.rt)?;
                (m, o, ent.disc.qos(), ent.disc.retain())
            };
            for (topic, payload) in msgs {
                conn.client.publish(topic, to_qos(qos), retain, payload.into_bytes()).await.map_err(|e| anyhow!("mqtt publish: {e}"))?;
            }
            if let Some(rt) = optimistic {
                let mut inner = conn.inner.lock();
                let did = inner.by_entity.get(id).cloned();
                if let Some(ent) = did.and_then(|d| inner.ents.get_mut(&d)) {
                    ent.rt = rt;
                    conn.push_state(ent);
                }
            }
        }
        Ok(Value::Null)
    }
}

/// Marks everything unavailable and detaches the connection when the entry
/// unloads (tasks are aborted → this is dropped).
struct Guard(Arc<Conn>);

impl Drop for Guard {
    fn drop(&mut self) {
        let c = &self.0;
        c.connected.store(false, Ordering::Relaxed);
        {
            let mut a = ACTIVE.lock();
            if a.as_ref().is_some_and(|w| w.ptr_eq(&Arc::downgrade(c))) {
                *a = None;
            }
        }
        let inner = c.inner.lock();
        for e in inner.ents.values() {
            if let Some(id) = &e.entity_id {
                c.hub.services.remove_owner(id);
                if let Some(s) = c.hub.states.get(id) {
                    c.hub.states.set(id, crate::core::STATE_UNAVAILABLE, s.attributes, false, Context::new());
                }
            }
        }
        let _ = c.client.try_disconnect();
    }
}

/// TLS client config for the broker: platform root store, ring provider (explicit, so
/// rustls never needs a process-wide default provider).
fn tls_config() -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err(anyhow!("TLS: could not load platform root certificates"));
    }
    // ring, like the rest of the hub's TLS (no aws-lc on the Pi).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow!("TLS: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

async fn run_eventloop(conn: Arc<Conn>, mut el: EventLoop, tx: mpsc::Sender<rumqttc::Publish>, host: String) {
    let mut backoff = 1u64;
    loop {
        match el.poll().await {
            Ok(rumqttc::Event::Incoming(Packet::ConnAck(_))) => {
                tracing::info!("mqtt connected to {host}");
                backoff = 1;
                conn.on_connect();
            }
            Ok(rumqttc::Event::Incoming(Packet::Publish(p))) => {
                if tx.send(p).await.is_err() {
                    return;
                }
            }
            Ok(_) => {}
            Err(e) => {
                if conn.connected.load(Ordering::Relaxed) {
                    tracing::warn!("mqtt connection to {host} lost: {e}");
                } else {
                    tracing::debug!("mqtt connect to {host} failed: {e}");
                }
                conn.on_disconnect();
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(60);
            }
        }
    }
}

pub struct Mqtt;

const META: Meta = Meta::new(
    "mqtt",
    "MQTT",
    "Connect to an MQTT broker. Devices using Home Assistant MQTT discovery (Zigbee2MQTT, Tasmota, ESPHome, Shelly, Frigate) appear automatically.",
)
.single();

#[async_trait]
impl Integration for Mqtt {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host"],
            "properties": {
                "host": { "type": "string", "title": "Broker host", "examples": ["192.168.1.10"] },
                "port": { "type": "integer", "title": "Port", "default": 1883 },
                "username": { "type": "string", "title": "Username" },
                "password": { "type": "string", "title": "Password", "format": "password" },
                "client_id": { "type": "string", "title": "Client ID (empty = generated)" },
                "tls": { "type": "boolean", "title": "Use TLS", "default": false },
                "discovery": { "type": "boolean", "title": "Enable discovery", "default": true },
                "discovery_prefix": { "type": "string", "title": "Discovery prefix", "default": "homeassistant" },
                "base_topic": { "type": "string", "title": "Alfred base topic (status messages)", "default": "alfred" }
            }
        })
    }

    async fn diagnostics(&self, _hub: &Arc<Hub>, _entry: &super::ConfigEntry) -> Result<Value> {
        Ok(active().map_or_else(|| json!({ "connected": false, "loaded": false }), |c| c.diagnostics()))
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let tls = ctx.opt_bool("tls").unwrap_or(false);
        let port = ctx.opt_f64("port").map(|p| p as u16).filter(|p| *p > 0).unwrap_or(if tls { 8883 } else { 1883 });
        let client_id = ctx.opt_str("client_id").unwrap_or_else(|| format!("alfred-{:08x}", rand::random::<u32>()));
        let prefix = ctx.opt_str("discovery_prefix").unwrap_or_else(|| "homeassistant".into()).trim_end_matches('/').to_owned();
        let base_topic = ctx.opt_str("base_topic").unwrap_or_else(|| "alfred".into()).trim_end_matches('/').to_owned();
        let discovery = ctx.opt_bool("discovery").unwrap_or(true);

        let mut opts = MqttOptions::new(client_id, host.clone(), port);
        opts.set_keep_alive(Duration::from_secs(30));
        opts.set_clean_session(true);
        opts.set_max_packet_size(512 * 1024, 256 * 1024);
        opts.set_last_will(LastWill::new(format!("{base_topic}/status"), "offline", QoS::AtLeastOnce, true));
        if let Some(u) = ctx.opt_str("username") {
            opts.set_credentials(u, ctx.opt_str("password").unwrap_or_default());
        }
        if tls {
            opts.set_transport(Transport::tls_with_config(tls_config()?.into()));
        }
        let (client, eventloop) = AsyncClient::new(opts, 64);
        let conn = Arc::new_cyclic(|me| Conn {
            hub: ctx.hub.clone(),
            client,
            prefix,
            base_topic,
            discovery,
            connected: AtomicBool::new(false),
            inner: Mutex::new(Inner::default()),
            me: me.clone(),
        });
        *ACTIVE.lock() = Some(Arc::downgrade(&conn));

        let (tx, mut rx) = mpsc::channel::<rumqttc::Publish>(512);
        ctx.spawn(run_eventloop(conn.clone(), eventloop, tx, format!("{host}:{port}")));
        let guard = Guard(conn);
        ctx.spawn(async move {
            while let Some(p) = rx.recv().await {
                let qos = p.qos as u8;
                guard.0.on_message(&p.topic, &p.payload, qos, p.retain);
            }
        });

        // Raw MQTT reaches every device on the broker, past entity permissions: sensitive.
        ctx.add_service_access(
            crate::core::Access::Sensitive,
            "mqtt",
            "publish",
            "Publish",
            "Publish a message to an MQTT topic",
            json!({
                "topic": { "description": "Topic", "example": "home/light/set", "required": true },
                "payload": { "description": "Payload (objects are sent as JSON)", "example": "ON" },
                "qos": { "description": "QoS 0-2", "example": 0 },
                "retain": { "description": "Retain flag", "example": false }
            }),
            crate::service_fn!(|_hub, call| {
                let topic = call.get_str("topic").filter(|t| !t.is_empty() && !is_wildcard(t)).ok_or_else(|| anyhow!("valid topic required"))?.to_owned();
                let payload = match call.data.get("payload") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                };
                let qos = call.get_f64("qos").unwrap_or(0.0).clamp(0.0, 2.0) as u8;
                let retain = call.data.get("retain").and_then(Value::as_bool).unwrap_or(false);
                publish(&topic, &payload, qos, retain).await?;
                Ok(Value::Null)
            }),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_conn() -> (Arc<Conn>, Arc<Hub>, tempfile::TempDir, EventLoop) {
        let (s, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let (client, el) = AsyncClient::new(MqttOptions::new("t", "127.0.0.1", 1), 1024);
        let conn = Arc::new_cyclic(|me| Conn {
            hub: hub.clone(),
            client,
            prefix: "homeassistant".into(),
            base_topic: "alfred".into(),
            discovery: true,
            connected: AtomicBool::new(true),
            inner: Mutex::new(Inner::default()),
            me: me.clone(),
        });
        (conn, hub, d, el)
    }

    #[test]
    fn tls_config_builds_without_global_provider() {
        // No process-wide rustls provider is installed here: building must not panic,
        // and fails only with a clear error when the platform has no CA store.
        match tls_config() {
            Ok(cfg) => assert!(cfg.alpn_protocols.is_empty()),
            Err(e) => assert!(e.to_string().contains("root certificates"), "{e}"),
        }
    }

    #[tokio::test]
    async fn discovery_pipeline() {
        let (conn, hub, _d, _el) = test_conn();
        let cfg = r#"{"name":"Temperature","uniq_id":"0xabc_temperature","stat_t":"zigbee2mqtt/kitchen","val_tpl":"{{ value_json.temperature }}","unit_of_meas":"°C","dev_cla":"temperature",
            "avty_t":"zigbee2mqtt/bridge/state","dev":{"ids":["zigbee2mqtt_0xabc"],"name":"Kitchen Sensor","mf":"Aqara","mdl":"WSDCGQ11LM","sa":"Kitchen"}}"#;
        conn.on_message("homeassistant/sensor/0xabc/temperature/config", cfg.as_bytes(), 0, true);
        let id = "sensor.kitchen_sensor_temperature";
        assert_eq!(hub.states.get(id).unwrap().state, "unavailable");
        conn.on_message("zigbee2mqtt/bridge/state", b"online", 0, true);
        assert_eq!(hub.states.get(id).unwrap().state, "unknown");
        conn.on_message("zigbee2mqtt/kitchen", br#"{"temperature":19.5,"humidity":40}"#, 0, false);
        let st = hub.states.get(id).unwrap();
        assert_eq!(st.state, "19.5");
        assert_eq!(st.attributes["friendly_name"], "Kitchen Sensor Temperature");
        let dev = hub.registry.device("mqtt_zigbee2mqtt_0xabc").unwrap();
        assert_eq!(dev.manufacturer.as_deref(), Some("Aqara"));
        let diag = conn.diagnostics();
        assert_eq!((diag["connected"].clone(), diag["discovered"].clone()), (json!(true), json!({"sensor": 1})));
        assert_eq!(diag["items"][0], json!({"discovery_id": "sensor/0xabc/temperature", "entity_id": id, "device_id": "mqtt_zigbee2mqtt_0xabc"}));
        assert!(diag["subscriptions"].as_u64().unwrap() >= 2, "{diag}");
        assert_eq!(hub.registry.entity_area(id).as_deref(), Some("kitchen"));
        assert!(hub.services.owner(id).is_some());
        // disconnect → unavailable, reconnect → value back
        conn.on_disconnect();
        assert_eq!(hub.states.get(id).unwrap().state, "unavailable");
        conn.connected.store(true, Ordering::Relaxed);
        conn.push_all();
        assert_eq!(hub.states.get(id).unwrap().state, "19.5");
        // removal on empty payload
        conn.on_message("homeassistant/sensor/0xabc/temperature/config", b"", 0, true);
        assert!(hub.states.get(id).is_none());
        assert!(hub.registry.entity(id).is_none());
        assert!(conn.inner.lock().routes.is_empty());
    }

    #[tokio::test]
    async fn trigger_and_device_trigger_events() {
        let (conn, hub, _d, _el) = test_conn();
        let mut rx = hub.bus.subscribe();
        add_trigger_topic("test/pipeline/+/action");
        conn.on_message("test/pipeline/btn/action", b"single", 1, false);
        conn.on_message("test/other", b"x", 0, false);
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev.event_type, EVENT_MQTT_MESSAGE);
        assert_eq!(ev.data, json!({"topic": "test/pipeline/btn/action", "payload": "single", "qos": 1, "retain": false}));
        assert!(rx.try_recv().is_err());
        remove_trigger_topic("test/pipeline/+/action");

        let cfg = r#"{"atype":"trigger","t":"z2m/btn/action","type":"action","stype":"single","pl":"single","dev":{"ids":["btn1"],"name":"Button"}}"#;
        conn.on_message("homeassistant/device_trigger/btn1/action_single/config", cfg.as_bytes(), 0, true);
        while rx.try_recv().is_ok() {}
        conn.on_message("z2m/btn/action", b"double", 0, false);
        conn.on_message("z2m/btn/action", b"single", 0, false);
        let ev = loop {
            let e = rx.try_recv().unwrap();
            if e.event_type == EVENT_MQTT_DEVICE_TRIGGER {
                break e;
            }
        };
        assert_eq!(ev.data["subtype"], "single");
        assert_eq!(ev.data["device_id"], "mqtt_btn1");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn trigger_registry_refcounts() {
        add_trigger_topic("test/refcount/+");
        add_trigger_topic("test/refcount/+");
        assert!(trigger_matches("test/refcount/x"));
        remove_trigger_topic("test/refcount/+");
        assert!(trigger_matches("test/refcount/x"));
        remove_trigger_topic("test/refcount/+");
        assert!(!trigger_matches("test/refcount/x"));
    }

    // ---------------------------------------------------------- Zigbee2MQTT fixtures

    /// Feed a fixture (discovery configs, then state messages) copied from
    /// real Zigbee2MQTT 2.x output.
    fn feed(conn: &Conn, fixture: &str) {
        let v: Value = serde_json::from_str(fixture).unwrap();
        for part in ["discovery", "state"] {
            for m in v[part].as_array().unwrap() {
                let payload = match &m["payload"] {
                    Value::String(s) => s.clone(),
                    o => o.to_string(),
                };
                conn.on_message(m["topic"].as_str().unwrap(), payload.as_bytes(), 0, part == "discovery");
            }
        }
    }

    fn send(conn: &Conn, topic: &str, payload: Value) {
        conn.on_message(topic, payload.to_string().as_bytes(), 0, false);
    }

    fn cmds(conn: &Conn, hub: &Arc<Hub>, entity_id: &str, service: &str, data: Value) -> Vec<(String, String)> {
        let inner = conn.inner.lock();
        let ent = inner.by_entity.get(entity_id).and_then(|d| inner.ents.get(d)).unwrap_or_else(|| panic!("{entity_id} not discovered"));
        ent.disc.build_commands(hub, service, data.as_object().unwrap(), &ent.rt).unwrap().0
    }

    fn st(hub: &Hub, id: &str) -> crate::core::State {
        hub.states.get(id).unwrap_or_else(|| panic!("{id} missing"))
    }

    const IKEA_BULB: &str = include_str!("../zigbee2mqtt/fixtures/ikea_bulb.json");
    const AQARA_MOTION: &str = include_str!("../zigbee2mqtt/fixtures/aqara_motion.json");
    const AQARA_CONTACT: &str = include_str!("../zigbee2mqtt/fixtures/aqara_contact.json");
    const TUYA_PLUG: &str = include_str!("../zigbee2mqtt/fixtures/tuya_plug.json");
    const HUE_DIMMER: &str = include_str!("../zigbee2mqtt/fixtures/hue_dimmer.json");

    #[tokio::test]
    async fn z2m_ikea_bulb_json_light() {
        let (conn, hub, _d, _el) = test_conn();
        feed(&conn, IKEA_BULB);
        let l = st(&hub, "light.living_room_bulb");
        assert_eq!(l.state, "on");
        assert_eq!(l.attributes["friendly_name"], "Living room bulb");
        assert_eq!(l.attributes["brightness"], 201);
        assert_eq!(l.attributes["color_mode"], "color_temp");
        assert_eq!(l.attributes["color_temp_kelvin"], 2703);
        assert_eq!(l.attributes["supported_color_modes"], json!(["color_temp"]));
        assert_eq!((l.attributes["min_color_temp_kelvin"].clone(), l.attributes["max_color_temp_kelvin"].clone()), (json!(2203), json!(4000)));
        assert_eq!(l.attributes["effect_list"][1], "breathe");
        let feat = l.attributes["supported_features"].as_u64().unwrap();
        assert_ne!(feat & crate::core::features::light::TRANSITION, 0);
        assert_ne!(feat & crate::core::features::light::EFFECT, 0);
        let c = cmds(
            &conn,
            &hub,
            "light.living_room_bulb",
            "turn_on",
            json!({"brightness_pct": 50, "color_temp_kelvin": 3000, "transition": 2, "effect": "breathe"}),
        );
        assert_eq!(c[0].0, "zigbee2mqtt/Living room bulb/set");
        let p: Value = serde_json::from_str(&c[0].1).unwrap();
        assert_eq!(p, json!({"state": "ON", "brightness": 127, "color_temp": 333, "transition": 2.0, "effect": "breathe"}));
        // device registry from the discovery device block
        let dev = hub.registry.device("mqtt_zigbee2mqtt_0x000b57fffec6a5b2").unwrap();
        assert_eq!((dev.manufacturer.as_deref(), dev.sw_version.as_deref()), (Some("IKEA"), Some("2.3.087")));
        // per-device availability (mode all)
        send(&conn, "zigbee2mqtt/Living room bulb/availability", json!({"state": "offline"}));
        assert_eq!(st(&hub, "light.living_room_bulb").state, "unavailable");
    }

    #[tokio::test]
    async fn z2m_ota_update_entity() {
        let (conn, hub, _d, _el) = test_conn();
        feed(&conn, IKEA_BULB);
        let u = st(&hub, "update.living_room_bulb");
        assert_eq!(u.state, "on", "{u:?}");
        assert_eq!(u.attributes["installed_version"], "587757111");
        assert_eq!(u.attributes["latest_version"], "587765297");
        assert_eq!(u.attributes["in_progress"], false);
        assert_eq!(u.attributes["device_class"], "firmware");
        let c = cmds(&conn, &hub, "update.living_room_bulb", "install", json!({}));
        assert_eq!(c, vec![("zigbee2mqtt/bridge/request/device/ota_update/update".to_owned(), r#"{"id": "0x000b57fffec6a5b2"}"#.to_owned())]);
        send(
            &conn,
            "zigbee2mqtt/Living room bulb",
            json!({"state": "ON", "update": {"state": "updating", "progress": 40.5, "remaining": 300, "installed_version": 587757111, "latest_version": 587765297}}),
        );
        let u = st(&hub, "update.living_room_bulb");
        assert_eq!((u.attributes["in_progress"].clone(), u.attributes["update_percentage"].clone()), (json!(true), json!(40.5)));
        send(
            &conn,
            "zigbee2mqtt/Living room bulb",
            json!({"state": "ON", "update": {"state": "idle", "installed_version": 587765297, "latest_version": 587765297}}),
        );
        let u = st(&hub, "update.living_room_bulb");
        assert_eq!(u.state, "off");
        assert_eq!(u.attributes["in_progress"], false);
    }

    #[tokio::test]
    async fn z2m_ota_skip_is_persisted() {
        let (conn, hub, _d, _el) = test_conn();
        feed(&conn, IKEA_BULB);
        let id = "update.living_room_bulb";
        let target = || crate::core::Target::entities([id.to_owned()]);
        hub.call_service("update", "skip", target(), Default::default(), Context::new()).await.unwrap();
        let u = st(&hub, id);
        assert_eq!((u.state.as_str(), u.attributes["skipped_version"].clone()), ("off", json!("587765297")));
        assert_eq!(crate::core::firmware::skipped(&hub, id).as_deref(), Some("587765297"));
        // Z2M re-publishes the device state (and after a restart the runtime is fresh): still skipped.
        send(
            &conn,
            "zigbee2mqtt/Living room bulb",
            json!({"state": "ON", "update": {"state": "available", "installed_version": 587757111, "latest_version": 587765297}}),
        );
        assert_eq!(st(&hub, id).state, "off");
        hub.call_service("update", "clear_skipped", target(), Default::default(), Context::new()).await.unwrap();
        assert_eq!(st(&hub, id).state, "on");
        send(
            &conn,
            "zigbee2mqtt/Living room bulb",
            json!({"state": "ON", "update": {"state": "idle", "installed_version": 587765297, "latest_version": 587765297}}),
        );
        assert!(hub.call_service("update", "install", target(), Default::default(), Context::new()).await.is_err(), "nothing to install");
    }

    #[tokio::test]
    async fn z2m_aqara_motion_and_contact_bool_payloads() {
        let (conn, hub, _d, _el) = test_conn();
        feed(&conn, AQARA_MOTION);
        feed(&conn, AQARA_CONTACT);
        let occ = st(&hub, "binary_sensor.hallway_motion_occupancy");
        assert_eq!(occ.state, "on", "payload_on: true vs rendered 'true'");
        assert_eq!(occ.attributes["device_class"], "occupancy");
        assert_eq!(st(&hub, "sensor.hallway_motion_illuminance").state, "43");
        assert_eq!(st(&hub, "sensor.hallway_motion_battery").state, "91");
        send(&conn, "zigbee2mqtt/Hallway motion", json!({"occupancy": false, "battery": 90}));
        assert_eq!(st(&hub, "binary_sensor.hallway_motion_occupancy").state, "off");
        // contact: false = open (payload_on false)
        let door = st(&hub, "binary_sensor.front_door_contact");
        assert_eq!(door.state, "on");
        assert_eq!(door.attributes["device_class"], "door");
        send(&conn, "zigbee2mqtt/Front door", json!({"contact": true}));
        assert_eq!(st(&hub, "binary_sensor.front_door_contact").state, "off");
        assert_eq!(st(&hub, "sensor.front_door_battery").state, "17");
    }

    #[tokio::test]
    async fn z2m_tuya_plug_with_power() {
        let (conn, hub, _d, _el) = test_conn();
        feed(&conn, TUYA_PLUG);
        assert_eq!(st(&hub, "switch.desk_plug").state, "on");
        let p = st(&hub, "sensor.desk_plug_power");
        assert_eq!((p.state.as_str(), p.attributes["unit_of_measurement"].as_str()), ("42.5", Some("W")));
        assert_eq!(st(&hub, "sensor.desk_plug_energy").attributes["state_class"], "total_increasing");
        let sel = st(&hub, "select.desk_plug_power_outage_memory");
        assert_eq!(sel.state, "restore");
        assert_eq!(sel.attributes["options"], json!(["on", "off", "restore"]));
        assert_eq!(cmds(&conn, &hub, "switch.desk_plug", "turn_off", json!({})), vec![("zigbee2mqtt/Desk plug/set".to_owned(), "OFF".to_owned())]);
        assert_eq!(
            cmds(&conn, &hub, "select.desk_plug_power_outage_memory", "select_option", json!({"option": "off"})),
            vec![("zigbee2mqtt/Desk plug/set/power_outage_memory".to_owned(), "off".to_owned())]
        );
        send(&conn, "zigbee2mqtt/Desk plug", json!({"state": "OFF", "power": 0}));
        assert_eq!(st(&hub, "switch.desk_plug").state, "off");
        assert_eq!(st(&hub, "sensor.desk_plug_power").state, "0");
    }

    #[tokio::test]
    async fn z2m_hue_dimmer_device_automation_and_event() {
        let (conn, hub, _d, _el) = test_conn();
        let mut rx = hub.bus.subscribe();
        feed(&conn, HUE_DIMMER);
        let dev = "mqtt_zigbee2mqtt_0x0017880104e45724";
        // `homeassistant/device_automation/...` topics are device triggers.
        let mut trig = device_triggers_of(&conn, dev);
        trig.sort();
        assert_eq!(trig, vec!["down_hold", "off_press_release", "on_press_release", "up_press"]);
        let ev = st(&hub, "event.hue_dimmer_action");
        assert_eq!(ev.state, "unknown", "state message with empty action is not an event");
        assert_eq!(ev.attributes["event_types"].as_array().unwrap().len(), 16);
        while rx.try_recv().is_ok() {}
        conn.on_message("zigbee2mqtt/Hue dimmer/action", b"on_press_release", 0, false);
        send(&conn, "zigbee2mqtt/Hue dimmer", json!({"action": "on_press_release", "battery": 100}));
        let fired = loop {
            let e = rx.try_recv().expect("device trigger event");
            if e.event_type == EVENT_MQTT_DEVICE_TRIGGER {
                break e;
            }
        };
        assert_eq!(fired.data["device_id"], dev);
        assert_eq!((fired.data["type"].as_str(), fired.data["subtype"].as_str()), (Some("action"), Some("on_press_release")));
        // automation `platform: device` trigger matches that event
        let t = crate::automation::model::parse_trigger(
            &json!({"platform": "device", "domain": "mqtt", "device_id": dev, "type": "action", "subtype": "on_press_release"}),
        )
        .unwrap();
        let crate::automation::model::Trigger::Event { event_data, .. } = t else { panic!() };
        assert!(event_data.iter().all(|(k, v)| fired.data.get(k) == Some(v)));
        let ev = st(&hub, "event.hue_dimmer_action");
        assert_eq!(ev.attributes["event_type"], "on_press_release");
        assert!(ev.state.starts_with("20"), "{}", ev.state);
        // an action outside event_types is rejected, the state stays
        send(&conn, "zigbee2mqtt/Hue dimmer", json!({"action": "bogus"}));
        assert_eq!(st(&hub, "event.hue_dimmer_action").attributes["event_type"], "on_press_release");
    }

    fn device_triggers_of(conn: &Conn, device_id: &str) -> Vec<String> {
        let inner = conn.inner.lock();
        inner
            .ents
            .values()
            .filter(|e| e.disc.component == "device_trigger" && e.device_id.as_deref() == Some(device_id))
            .filter_map(|e| e.disc.s("subtype"))
            .collect()
    }

    #[tokio::test]
    async fn listeners_receive_matching_messages() {
        let (conn, _hub, _d, _el) = test_conn();
        let mut l = listen("test-listen/+/info");
        assert!(conn.uses_filter("test-listen/+/info"));
        conn.on_message("test-listen/z2m/info", b"{}", 0, true);
        conn.on_message("test-listen/z2m/other", b"x", 0, false);
        assert_eq!(l.rx.try_recv().unwrap(), MqttMessage { topic: "test-listen/z2m/info".into(), payload: "{}".into(), retain: true });
        assert!(l.rx.try_recv().is_err());
        drop(l);
        assert!(!listener_filters().contains(&"test-listen/+/info".to_owned()));
    }
}
