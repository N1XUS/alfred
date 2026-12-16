//! ONVIF events over a PullPoint subscription, mapped to binary sensors
//! (created once the device first reports a topic, like HA's parsers).

use super::device::{rewrite_xaddr, OnvifDevice};
use super::soap::NS_EVENTS;
use crate::core::{Attributes, Context, Hub, STATE_UNAVAILABLE};
use crate::util::xml::Element;
use anyhow::{anyhow, Result};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const WSN_SM: &str = "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager";
const TERMINATION: Duration = Duration::from_secs(60);
const PULL_TIMEOUT: &str = "PT5S";
const MESSAGE_LIMIT: u32 = 100;

/// One `wsnt:NotificationMessage`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Notification {
    /// Topic with namespace prefixes stripped per segment (`RuleEngine/CellMotionDetector/Motion`).
    pub topic: String,
    pub operation: Option<String>,
    pub source: Vec<(String, String)>,
    pub data: Vec<(String, String)>,
}

fn strip_topic(t: &str) -> String {
    t.trim().split('/').map(|seg| seg.rsplit_once(':').map(|(_, l)| l).unwrap_or(seg)).collect::<Vec<_>>().join("/")
}

fn simple_items(e: Option<&Element>) -> Vec<(String, String)> {
    e.map(|e| e.find_all("SimpleItem").into_iter().filter_map(|i| Some((i.attr("Name")?.to_owned(), i.attr("Value").unwrap_or("").to_owned()))).collect())
        .unwrap_or_default()
}

/// Notifications in a PullMessagesResponse (or a Notify body).
pub fn parse_notifications(resp: &Element) -> Vec<Notification> {
    resp.find_all("NotificationMessage")
        .into_iter()
        .filter_map(|nm| {
            let topic = strip_topic(nm.child("Topic")?.text());
            // wsnt:Message wraps tt:Message.
            let outer = nm.child("Message")?;
            let msg = outer.child("Message").unwrap_or(outer);
            Some(Notification {
                topic,
                operation: msg.attr("PropertyOperation").map(str::to_owned),
                source: simple_items(msg.child("Source")),
                data: simple_items(msg.child("Data")),
            })
        })
        .collect()
}

/// A binary sensor reading derived from a notification.
#[derive(Debug, Clone, PartialEq)]
pub struct EventSensor {
    pub key: String,
    pub name: String,
    pub device_class: &'static str,
    pub on: bool,
}

/// (topic, `*` suffix = prefix match) → name, device class, data item.
const TOPICS: &[(&str, &str, &str, &str)] = &[
    ("VideoSource/MotionAlarm", "Motion Alarm", "motion", "State"),
    ("RuleEngine/CellMotionDetector/Motion", "Cell Motion Detection", "motion", "IsMotion"),
    ("RuleEngine/MotionRegionDetector/Motion", "Motion Region Detection", "motion", "State"),
    ("RuleEngine/FieldDetector/ObjectsInside", "Field Detection", "motion", "IsInside"),
    ("RuleEngine/TamperDetector/Tamper", "Tamper Detection", "tamper", "IsTamper"),
    ("VideoSource/GlobalSceneChange/*", "Global Scene Change", "tamper", "State"),
    ("VideoSource/ImageTooDark/*", "Image Too Dark", "problem", "State"),
    ("VideoSource/ImageTooBright/*", "Image Too Bright", "problem", "State"),
    ("VideoSource/ImageTooBlurry/*", "Image Too Blurry", "problem", "State"),
    ("RuleEngine/MyRuleDetector/PeopleDetect", "Person Detection", "occupancy", "State"),
    ("RuleEngine/MyRuleDetector/VehicleDetect", "Vehicle Detection", "occupancy", "State"),
    ("RuleEngine/MyRuleDetector/DogCatDetect", "Pet Detection", "occupancy", "State"),
    ("RuleEngine/MyRuleDetector/FaceDetect", "Face Detection", "occupancy", "State"),
    ("RuleEngine/MyRuleDetector/Visitor", "Visitor", "occupancy", "State"),
    ("RuleEngine/PeopleDetector/People", "Person Detection", "occupancy", "IsPeople"),
    ("UserAlarm/IVA/HumanShapeDetect", "Human Shape Detection", "motion", "State"),
    ("AudioAnalytics/Audio/DetectedSound", "Detected Sound", "sound", "IsSoundDetected"),
    ("Device/Trigger/DigitalInput", "Digital Input", "", "LogicalState"),
    ("Device/Trigger/Relay", "Relay Triggered", "", "LogicalState"),
    ("Device/HardwareFailure/StorageFailure", "Storage Failure", "problem", "Failed"),
];

/// Data items understood on any topic (TP-Link / Reolink smart events, vendor rules).
const ITEMS: &[(&str, &str, &str)] = &[
    ("IsMotion", "Motion", "motion"),
    ("IsTamper", "Tamper", "tamper"),
    ("IsPeople", "Person Detection", "occupancy"),
    ("IsPerson", "Person Detection", "occupancy"),
    ("IsVehicle", "Vehicle Detection", "occupancy"),
    ("IsPet", "Pet Detection", "occupancy"),
];

fn truthy(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "active" | "on")
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

fn topic_matches(pattern: &str, topic: &str) -> bool {
    match pattern.strip_suffix("/*") {
        Some(prefix) => topic.starts_with(prefix) && topic[prefix.len()..].starts_with('/'),
        None => pattern == topic,
    }
}

/// Map a notification to binary sensor readings (empty if not understood).
pub fn map_event(n: &Notification) -> Vec<EventSensor> {
    let source_key: Vec<&str> = n.source.iter().map(|(_, v)| v.as_str()).collect();
    let key_for = |extra: &str| slug(&format!("{}_{}_{}", n.topic, source_key.join("_"), extra));
    let data = |name: &str| n.data.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    if let Some((_, name, class, item)) = TOPICS.iter().find(|(t, ..)| topic_matches(t, &n.topic)) {
        if let Some(v) = data(item) {
            return vec![EventSensor { key: key_for(""), name: (*name).into(), device_class: class, on: truthy(v) }];
        }
    }
    ITEMS
        .iter()
        .filter_map(|(item, name, class)| data(item).map(|v| EventSensor { key: key_for(item), name: (*name).into(), device_class: class, on: truthy(v) }))
        .collect()
}

/// Publishes event binary sensors; marks them unavailable when dropped (entry unloaded).
pub struct EventSink {
    pub hub: Weak<Hub>,
    pub entry_id: String,
    pub device_id: String,
    pub device_name: String,
    /// Event key → entity id.
    pub known: HashMap<String, String>,
    generation: u64,
}

/// Latest sink per (hub, entry): a sink dropped after its entry was reloaded leaves the states alone.
static CURRENT: Lazy<Mutex<HashMap<(usize, String), u64>>> = Lazy::new(Default::default);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

impl EventSink {
    pub fn new(hub: &Arc<Hub>, entry_id: String, device_id: String, device_name: String, known: HashMap<String, String>) -> Self {
        let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        CURRENT.lock().insert((Arc::as_ptr(hub) as usize, entry_id.clone()), generation);
        Self { hub: Arc::downgrade(hub), entry_id, device_id, device_name, known, generation }
    }
}

pub const PLATFORM: &str = "onvif";

pub fn unique_id(entry_id: &str, key: &str) -> String {
    format!("{entry_id}:event_{key}")
}

impl EventSink {
    pub fn handle(&mut self, n: &Notification) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        for ev in map_event(n) {
            let entity_id = match self.known.get(&ev.key) {
                Some(id) => id.clone(),
                None => {
                    let name = format!("{} {}", self.device_name, ev.name);
                    let uid = unique_id(&self.entry_id, &ev.key);
                    let id = hub.register_entity(PLATFORM, Some(&uid), "binary_sensor", &name, Some(self.device_id.clone()), None, None);
                    tracing::info!("onvif: new event sensor {id} ({})", n.topic);
                    self.known.insert(ev.key.clone(), id.clone());
                    id
                }
            };
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} {}", self.device_name, ev.name)));
            if !ev.device_class.is_empty() {
                a.insert("device_class".into(), json!(ev.device_class));
            }
            a.insert("onvif_topic".into(), json!(n.topic));
            hub.set_state(&entity_id, if ev.on { "on" } else { "off" }, a, Context::new());
        }
    }
}

impl Drop for EventSink {
    fn drop(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        {
            let mut cur = CURRENT.lock();
            let k = (Arc::as_ptr(&hub) as usize, self.entry_id.clone());
            if cur.get(&k) != Some(&self.generation) {
                return;
            }
            cur.remove(&k);
        }
        for id in self.known.values() {
            if let Some(s) = hub.states.get(id) {
                hub.states.set(id, STATE_UNAVAILABLE, s.attributes, false, Context::new());
            }
        }
    }
}

/// An active PullPoint subscription; unsubscribes (best effort) when dropped.
pub struct Subscription {
    pub device: Arc<OnvifDevice>,
    pub address: String,
    renewed: Instant,
}

impl Subscription {
    pub async fn create(device: &Arc<OnvifDevice>) -> Result<Self> {
        let url = device.services.events.clone().ok_or_else(|| anyhow!("no event service"))?;
        let action = format!("{NS_EVENTS}/EventPortType/CreatePullPointSubscriptionRequest");
        let with_time = format!(
            "<tev:CreatePullPointSubscription><tev:InitialTerminationTime>PT{}S</tev:InitialTerminationTime></tev:CreatePullPointSubscription>",
            TERMINATION.as_secs()
        );
        let resp = match device.soap.call_wsa(&url, &action, &with_time, Duration::from_secs(10)).await {
            Ok(r) => r,
            // Some devices reject a relative InitialTerminationTime.
            Err(_) => device.soap.call_wsa(&url, &action, "<tev:CreatePullPointSubscription/>", Duration::from_secs(10)).await?,
        };
        let address = parse_subscription_address(&resp).ok_or_else(|| anyhow!("no subscription address"))?;
        let base = url::Url::parse(&url)?;
        Ok(Self { device: device.clone(), address: rewrite_xaddr(&address, &base), renewed: Instant::now() })
    }

    pub async fn pull(&self) -> Result<Vec<Notification>> {
        let body =
            format!("<tev:PullMessages><tev:Timeout>{PULL_TIMEOUT}</tev:Timeout><tev:MessageLimit>{MESSAGE_LIMIT}</tev:MessageLimit></tev:PullMessages>");
        let r =
            self.device.soap.call_wsa(&self.address, &format!("{NS_EVENTS}/PullPointSubscription/PullMessagesRequest"), &body, Duration::from_secs(20)).await?;
        Ok(parse_notifications(&r))
    }

    pub fn renew_due(&self) -> bool {
        self.renewed.elapsed() >= TERMINATION.mul_f32(0.6)
    }

    pub async fn renew(&mut self) -> Result<()> {
        let body = format!("<wsnt:Renew><wsnt:TerminationTime>PT{}S</wsnt:TerminationTime></wsnt:Renew>", TERMINATION.as_secs());
        self.device.soap.call_wsa(&self.address, &format!("{WSN_SM}/RenewRequest"), &body, Duration::from_secs(10)).await?;
        self.renewed = Instant::now();
        Ok(())
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let device = self.device.clone();
        let address = std::mem::take(&mut self.address);
        rt.spawn(async move {
            let _ = device.soap.call_wsa(&address, &format!("{WSN_SM}/UnsubscribeRequest"), "<wsnt:Unsubscribe/>", Duration::from_secs(5)).await;
        });
    }
}

pub fn parse_subscription_address(resp: &Element) -> Option<String> {
    resp.find("SubscriptionReference").and_then(|r| r.find_text("Address"))
}

/// Pull events forever, re-subscribing with backoff on failure.
pub async fn run(device: Arc<OnvifDevice>, mut sink: EventSink) {
    let mut backoff = Duration::from_secs(5);
    loop {
        let mut sub = match Subscription::create(&device).await {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!("onvif {}: event subscription: {e:#}", sink.device_name);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
                continue;
            }
        };
        tracing::debug!("onvif {}: subscribed to events", sink.device_name);
        loop {
            if sub.renew_due() {
                if let Err(e) = sub.renew().await {
                    tracing::debug!("onvif {}: renew: {e:#}", sink.device_name);
                    break;
                }
            }
            let started = Instant::now();
            match sub.pull().await {
                Ok(msgs) => {
                    backoff = Duration::from_secs(5);
                    for m in &msgs {
                        sink.handle(m);
                    }
                    // Devices that ignore the pull timeout must not make this spin.
                    if msgs.is_empty() && started.elapsed() < Duration::from_secs(1) {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                Err(e) => {
                    tracing::debug!("onvif {}: pull: {e:#}", sink.device_name);
                    break;
                }
            }
        }
        drop(sub);
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(300));
    }
}
